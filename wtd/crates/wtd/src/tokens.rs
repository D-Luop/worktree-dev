//! `wtd tokens [filter] [--since <date>] [--sort in|out|cacheR|cacheW|total|cost] [--all] [--json]`: what each
//! worktree's Claude sessions used, subagents included, and what that would cost at API list prices.
//!
//! Read from Claude Code's transcripts, which write a reply once per content block and copy history into a
//! resumed session: a reply counts once, by its message id. What was read is kept in [`CACHE`], so a later
//! run reads only what was added, and a worktree keeps its total when its transcripts are cleaned up.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{paths, statusfile};

const CACHE: &str = "state/tokens.json";
const CACHE_VERSION: u32 = 1;
const DAY: i64 = 86400;

/// USD per million tokens. https://platform.claude.com/docs/en/about-claude/pricing (December 2026)
#[derive(Clone, Copy, Debug, PartialEq)]
struct Price {
    input: f64,
    output: f64,
    cache_read: f64,
}

/// None: a model we have no price for. `prompt`: all its input tokens.
fn price(model: &str, prompt: u64) -> Option<Price> {
    let m = model.to_lowercase();
    let is = |s: &str| m.contains(s);
    let p = |input, output, read| Some(Price { input, output, cache_read: input * read });
    if is("fable") || is("mythos") {
        return if is("-5-2") { p(8.0, 40.0, 0.025) } else if is("-5-1") { p(10.0, 50.0, 0.025) } else { p(10.0, 50.0, 0.1) };
    }
    if is("opus") {
        return if is("opus-5-5") || is("opus-5-6") {
            p(4.0, 20.0, 0.05)
        } else if is("opus-4-1") || is("opus-4-2025") || m.ends_with("opus-4") {
            p(15.0, 75.0, 0.1)
        } else {
            p(5.0, 25.0, 0.1)
        };
    }
    if is("sonnet") {
        return if is("sonnet-5-5") || is("sonnet-5-6") { p(2.0, 10.0, 0.05) } else if is("sonnet-5") { p(2.0, 10.0, 0.1) } else { p(3.0, 15.0, 0.1) };
    }
    if is("haiku") {
        return match (is("haiku-4"), prompt > 100_000) {
            (true, _) => p(1.0, 5.0, 0.1),
            (_, true) => p(0.5, 2.5, 0.1),
            _ => p(0.1, 0.5, 0.1),
        };
    }
    None
}

/// One reply.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Reply {
    id: u64,
    ts: i64,
    model: String,
    input: u64,
    output: u64,
    write_5m: u64,
    write_1h: u64,
    read: u64,
    searches: u64,
    /// fast mode and US-only inference cost more
    times: f64,
}

impl Reply {
    fn parse(line: &str) -> Option<Reply> {
        let o: Value = serde_json::from_str(line).ok()?;
        let u = o.pointer("/message/usage").filter(|u| u.is_object())?;
        let model = o.pointer("/message/model").and_then(Value::as_str).filter(|m| *m != "<synthetic>")?;
        let id = o.pointer("/message/id").or_else(|| o.get("uuid")).and_then(Value::as_str)?;
        let n = |p: &str| u.pointer(p).and_then(Value::as_u64).unwrap_or(0);
        let (writes, write_1h) = (n("/cache_creation_input_tokens"), n("/cache_creation/ephemeral_1h_input_tokens"));
        let is = |k: &str, v: &str| u.get(k).and_then(Value::as_str) == Some(v);
        Some(Reply {
            id: u64::from_be_bytes(Sha256::digest(id)[..8].try_into().ok()?) >> 11, // fits a JSON number everywhere
            ts: o.get("timestamp").and_then(Value::as_str).and_then(crate::daemon::usage_parse_date).unwrap_or(0),
            model: model.into(),
            input: n("/input_tokens"),
            output: n("/output_tokens"),
            write_5m: writes.saturating_sub(write_1h),
            write_1h,
            read: n("/cache_read_input_tokens"),
            searches: n("/server_tool_use/web_search_requests"),
            times: if is("speed", "fast") { 2.0 } else { 1.0 } * if is("inference_geo", "us") { 1.1 } else { 1.0 },
        })
    }

    fn cost(&self) -> Option<f64> {
        let p = price(&self.model, self.input + self.write_5m + self.write_1h + self.read)?;
        let tokens = self.input as f64 * p.input + self.write_5m as f64 * p.input * 1.25 + self.write_1h as f64 * p.input * 2.0
            + self.read as f64 * p.cache_read + self.output as f64 * p.output;
        Some(tokens * self.times / 1e6 + self.searches as f64 * 0.01)
    }
}

/// One transcript, as far as it has been read.
#[derive(Serialize, Deserialize, Default, Clone)]
struct Transcript {
    /// Its folder under `projects/`: the worktree's path, encoded.
    project: String,
    subagent: bool,
    size: u64,
    mtime: u64,
    read_to: u64,
    replies: Vec<Reply>,
}

impl Transcript {
    /// Reads what was added since last time; from the start when the file was rewritten shorter.
    fn update(&mut self, file: &Path, size: u64, mtime: u64) -> std::io::Result<()> {
        if size < self.read_to {
            (self.read_to, self.replies) = (0, vec![]);
        }
        let mut f = std::fs::File::open(file)?;
        f.seek(SeekFrom::Start(self.read_to))?;
        let (mut r, mut line) = (BufReader::with_capacity(1 << 18, f), vec![]);
        let mut at: HashMap<u64, usize> = self.replies.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
        loop {
            line.clear();
            let n = r.read_until(b'\n', &mut line)?;
            if n == 0 || line.last() != Some(&b'\n') {
                break; // a line still being written is read next time
            }
            self.read_to += n as u64;
            let Some(reply) = std::str::from_utf8(&line).ok().filter(|l| l.contains("\"usage\"")).and_then(Reply::parse) else { continue };
            match at.get(&reply.id) {
                Some(&i) => {
                    if reply.output >= self.replies[i].output {
                        self.replies[i] = Reply { ts: self.replies[i].ts, ..reply };
                    }
                }
                None => {
                    at.insert(reply.id, self.replies.len());
                    self.replies.push(reply);
                }
            }
        }
        (self.size, self.mtime) = (size, mtime);
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    version: u32,
    files: BTreeMap<String, Transcript>,
}

fn encode(p: &Path) -> String {
    p.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn jsonl(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => jsonl(&e.path(), out),
            Ok(_) if e.path().extension().is_some_and(|x| x == "jsonl") => out.push(e.path()),
            _ => {}
        }
    }
}

/// Brings the cache up to date for the project folders `wanted` picks.
fn refresh(roots: &[PathBuf], wanted: &dyn Fn(&str) -> bool, cache: &mut Cache) -> bool {
    let mut stale: Vec<(PathBuf, u64, u64, Transcript)> = vec![];
    for root in roots {
        for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let project = d.file_name().to_string_lossy().to_string();
            if !wanted(&project) {
                continue;
            }
            let mut files = vec![];
            jsonl(&d.path(), &mut files);
            for f in files {
                let Ok(meta) = f.metadata() else { continue };
                let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |t| t.as_millis() as u64);
                let old = cache.files.get(&*f.to_string_lossy());
                if old.is_some_and(|o| o.size == meta.len() && o.mtime == mtime) {
                    continue;
                }
                let t = old.cloned().unwrap_or_else(|| Transcript {
                    project: project.clone(),
                    subagent: f.parent() != Some(&d.path()),
                    ..Default::default()
                });
                stale.push((f, meta.len(), mtime, t));
            }
        }
    }
    let changed = !stale.is_empty();
    stale.sort_by_key(|(_, size, _, t)| std::cmp::Reverse(size.saturating_sub(t.read_to)));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
    let queue = std::sync::Mutex::new(stale.into_iter());
    let done = std::sync::Mutex::new(vec![]);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let Some((f, size, mtime, mut t)) = queue.lock().unwrap().next() else { break };
                if t.update(&f, size, mtime).is_ok() {
                    done.lock().unwrap().push((f.to_string_lossy().to_string(), t));
                }
            });
        }
    });
    cache.files.extend(done.into_inner().unwrap());
    changed
}

#[derive(Serialize, Default, Clone)]
struct Sum {
    cost: f64,
    input: u64,
    cache_write: u64,
    cache_read: u64,
    output: u64,
    replies: u64,
}

impl Sum {
    fn add(&mut self, r: &Reply) {
        self.cost += r.cost().unwrap_or(0.0);
        self.input += r.input;
        self.cache_write += r.write_5m + r.write_1h;
        self.cache_read += r.read;
        self.output += r.output;
        self.replies += 1;
    }

    fn merge(&mut self, o: &Sum) {
        self.cost += o.cost;
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
        self.replies += o.replies;
    }
}

#[derive(Serialize, Default, Clone)]
struct Row {
    id: String,
    status: String,
    /// Its folder is no longer among the worktrees.
    removed: bool,
    #[serde(flatten)]
    sum: Sum,
    today: f64,
    week: f64,
    /// Part of `cost`.
    subagents: f64,
    last: i64,
    models: BTreeMap<String, Sum>,
    /// Models without a price: their tokens are counted, their cost isn't.
    unpriced: Vec<String>,
}

/// `known`: project folder → (id, status). `midnight`: when today began here.
fn rows(cache: &Cache, known: &HashMap<String, (String, String)>, gone: &dyn Fn(&str) -> Option<String>, since: Option<i64>, now: i64, midnight: i64) -> Vec<Row> {
    let mut out: BTreeMap<String, Row> = BTreeMap::new();
    let mut seen = HashSet::new();
    for t in cache.files.values() {
        let (id, status, removed) = match known.get(&t.project) {
            Some((id, st)) => (id.clone(), st.clone(), false),
            None => match gone(&t.project) {
                Some(id) => (id, "none".into(), true),
                None => continue,
            },
        };
        for r in &t.replies {
            if !seen.insert(r.id) || since.is_some_and(|s| r.ts < s) {
                continue;
            }
            let row = out.entry(id.clone()).or_insert_with(|| Row { id: id.clone(), status: status.clone(), removed, ..Default::default() });
            row.sum.add(r);
            row.models.entry(r.model.clone()).or_default().add(r);
            row.last = row.last.max(r.ts);
            match r.cost() {
                Some(c) => {
                    row.today += if r.ts >= midnight { c } else { 0.0 };
                    row.week += if r.ts >= now - 7 * DAY { c } else { 0.0 };
                    row.subagents += if t.subagent { c } else { 0.0 };
                }
                None if !row.unpriced.contains(&r.model) => row.unpriced.push(r.model.clone()),
                None => {}
            }
        }
    }
    out.into_values().collect()
}

fn human(n: u64) -> String {
    let mut f = n as f64;
    for u in ["", "K", "M", "B"] {
        if f < 1000.0 {
            return if u.is_empty() { format!("{f:.0}") } else { format!("{f:.1}{u}") };
        }
        f /= 1000.0;
    }
    format!("{f:.1}T")
}

const W: usize = 38;

fn line(label: &str, s: &Sum) {
    println!("{label:<W$}{:>8}{:>9}{:>9}{:>8}{:>7}{:>12}", human(s.input), human(s.cache_write), human(s.cache_read), human(s.output), s.replies, format!("${:.2}", s.cost));
}

fn print(rows: &[Row], sort: &str) {
    let key = |r: &Row| match sort {
        "in" => r.sum.input as f64,
        "cacheR" => r.sum.cache_read as f64,
        "cacheW" => r.sum.cache_write as f64,
        "total" => (r.sum.input + r.sum.output + r.sum.cache_read + r.sum.cache_write) as f64,
        "out" => r.sum.output as f64,
        _ => r.sum.cost,
    };
    println!("{:<W$}{:>8}{:>9}{:>9}{:>8}{:>7}{:>12}", "repo / worktree", "in", "cacheW", "cacheR", "out", "msgs", "est $");
    let rule = "-".repeat(W + 53);
    println!("{rule}");
    let groups = [("working", "● working"), ("input", "● input (your turn)"), ("limited", "⚠ limited (waiting for reset)"), ("reviewing", "⋯ reviewing"), ("pr", "◆ pr (PR-ready)"), ("done", "✓ done"), ("merged", "✓ merged"), ("stopped", "○ stopped"), ("none", "· not running")];
    let mut total = Sum::default();
    for (st, title) in groups {
        let mut g: Vec<&Row> = rows.iter().filter(|r| r.status == st || (st == "none" && !groups.iter().any(|(s, _)| *s == r.status))).collect();
        if g.is_empty() {
            continue;
        }
        g.sort_by(|a, b| key(b).total_cmp(&key(a)));
        println!("{title}");
        let mut sub = Sum::default();
        for r in g {
            line(&format!("  {}", r.id.chars().take(W - 2).collect::<String>()), &r.sum);
            sub.merge(&r.sum);
        }
        line("  └ subtotal", &sub);
        println!("{rule}");
        total.merge(&sub);
    }
    line("TOTAL", &total);
    println!("\nest $ = these tokens at API list prices. A Claude subscription isn't billed per token.");
    let mut unpriced: Vec<&str> = rows.iter().flat_map(|r| &r.unpriced).map(String::as_str).collect();
    unpriced.sort();
    unpriced.dedup();
    if !unpriced.is_empty() {
        println!("No price known for {}: left out of est $.", unpriced.join(", "));
    }
}

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let home = paths::home_dir()?;
    let (mut filter, mut since, mut sort, mut all, mut as_json) = (None::<String>, None, "cost".to_string(), false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--since" => since = it.next().and_then(|d| crate::daemon::usage_parse_date(d)),
            "--sort" => sort = it.next().cloned().unwrap_or(sort),
            "--all" => all = true,
            "--json" => as_json = true,
            a => filter = Some(a.to_string()),
        }
    }
    let mut known: HashMap<String, (String, String)> = HashMap::new();
    for w in crate::daemon::scan::scan(&dev).into_iter().filter(|w| w.id != wtd_core::model::DEV_ID) {
        let st = statusfile::read(Path::new(&w.path)).status.as_str().to_string();
        known.insert(encode(Path::new(&w.path)), (w.id.clone(), if st.is_empty() { "none".into() } else { st }));
    }
    let base = format!("{}-worktrees-", encode(&dev));
    let slugs: Vec<String> = crate::repos::all(&dev).into_iter().map(|r| r.slug).collect();
    let gone = |project: &str| {
        let rest = project.strip_prefix(&base)?;
        // a slug's own dashes are ambiguous here: the longest that fits
        let slug = slugs.iter().filter(|s| rest.strip_prefix(&encode(Path::new(s))).is_some_and(|r| r.starts_with('-'))).max_by_key(|s| s.len())?;
        Some(format!("{slug}/{}", &rest[slug.len() + 1..]))
    };
    // every account's transcripts count: usage bills to whichever login a session ran under
    let mut roots = vec![home.join(".claude").join("projects")];
    roots.extend(std::fs::read_dir(home.join(".claude-accounts")).into_iter().flatten().flatten().map(|e| e.path().join("projects")).filter(|p| p.is_dir()));

    let file = dev.join(".wtd").join(CACHE);
    let mut cache: Cache = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(|c: &Cache| c.version == CACHE_VERSION).unwrap_or_default();
    cache.version = CACHE_VERSION;
    if refresh(&roots, &|p| known.contains_key(p) || p.starts_with(&base), &mut cache) {
        // two runs can overlap: each writes its own file, and the last one wins
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, serde_json::to_vec(&cache)?).and_then(|_| std::fs::rename(&tmp, &file)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let offset = crate::daemon::local_offset();
    let midnight = (now + offset).div_euclid(DAY) * DAY - offset;
    let mut rows = rows(&cache, &known, &|p| if all { gone(p) } else { None }, since, now, midnight);
    rows.retain(|r| filter.as_ref().is_none_or(|f| r.id.contains(f.as_str())));
    if as_json {
        println!("{}", json!({ "ts": now, "worktrees": rows }));
    } else {
        print(&rows, &sort);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(id: &str, model: &str, usage: Value) -> String {
        json!({ "timestamp": "2026-12-30T10:00:00Z", "message": { "id": id, "model": model, "usage": usage } }).to_string() + "\n"
    }

    #[test]
    fn costs_what_the_price_list_says() {
        let cost = |model: &str, u: Value| Reply::parse(&reply("a", model, u)).unwrap().cost();
        let near = |a: Option<f64>, b: f64| assert!((a.unwrap() - b).abs() < 1e-9, "{a:?} {b}");
        // the pricing page's worked example, without the session's runtime
        near(cost("claude-opus-5-6", json!({ "input_tokens": 10000, "cache_read_input_tokens": 40000, "output_tokens": 15000 })), 0.348);
        near(cost("claude-opus-5-6", json!({ "cache_creation_input_tokens": 3_000_000, "cache_creation": { "ephemeral_1h_input_tokens": 1_000_000 } })), 18.0);
        near(cost("claude-opus-5-5", json!({ "output_tokens": 1_000_000, "speed": "fast" })), 40.0);
        near(cost("claude-haiku-5-5", json!({ "input_tokens": 1000, "server_tool_use": { "web_search_requests": 2 } })), 0.0201);
        near(cost("claude-haiku-5-5", json!({ "input_tokens": 200_000 })), 0.1);
        assert_eq!(cost("some-other-model", json!({ "input_tokens": 5 })), None);
        for (m, want) in [("claude-opus-4-8", 5.0), ("claude-opus-4-1-20250805", 15.0), ("claude-opus-4-20250514", 15.0), ("claude-opus-5", 5.0), ("claude-sonnet-5", 2.0),
            ("claude-sonnet-4-6", 3.0), ("claude-haiku-4-5-20251001", 1.0), ("claude-fable-5-2", 8.0), ("claude-fable-5", 10.0)] {
            assert_eq!(price(m, 0).unwrap().input, want, "{m}");
        }
        assert!(Reply::parse(&reply("a", "<synthetic>", json!({ "input_tokens": 0 }))).is_none());
    }

    #[test]
    fn counts_a_reply_once_and_reads_only_what_was_added() {
        let tmp = std::env::temp_dir().join(format!("wtd-tokens-{}", std::process::id()));
        let p = tmp.join("-dev-worktrees-r-feat-x");
        std::fs::create_dir_all(p.join("s1").join("subagents")).unwrap();
        let m = "claude-opus-5-6";
        let one = reply("m1", m, json!({ "output_tokens": 1_000_000 }));
        std::fs::write(p.join("s1.jsonl"), format!("{one}{one}{{\"half\":")).unwrap();
        std::fs::write(p.join("s2.jsonl"), &one).unwrap(); // a resumed session starts with a copy
        std::fs::write(p.join("s1").join("subagents").join("a.jsonl"), reply("m2", "claude-sonnet-5-6", json!({ "output_tokens": 1_000_000 }))).unwrap();
        let mut cache = Cache::default();
        let roots = [tmp.clone()];
        assert!(refresh(&roots, &|_| true, &mut cache));
        assert!(!refresh(&roots, &|_| true, &mut cache));
        let known = HashMap::from([("-dev-worktrees-r-feat-x".to_string(), ("r/feat/x".to_string(), "working".to_string()))]);
        let now = crate::daemon::usage_parse_date("2026-12-31T00:00:00Z").unwrap();
        let get = |c: &Cache| rows(c, &known, &|_| None, None, now, now).remove(0);
        let r = get(&cache);
        assert_eq!((r.sum.replies, r.sum.cost, r.subagents, r.today, r.week), (2, 30.0, 10.0, 0.0, 30.0));

        let read_to = cache.files.values().map(|t| t.read_to).max().unwrap();
        std::fs::write(p.join("s1.jsonl"), format!("{one}{one}{{\"half\":1}}\n{}", reply("m3", "new-model", json!({ "output_tokens": 7 })))).unwrap();
        assert!(refresh(&roots, &|_| true, &mut cache));
        assert!(cache.files.values().any(|t| t.read_to > read_to));
        let r = get(&cache);
        assert_eq!((r.sum.replies, r.sum.cost, r.unpriced), (3, 30.0, vec!["new-model".to_string()]));

        std::fs::remove_dir_all(&tmp).unwrap(); // cleaned up: the total stays
        refresh(&roots, &|_| true, &mut cache);
        assert_eq!(get(&cache).sum.replies, 3);
    }
}
