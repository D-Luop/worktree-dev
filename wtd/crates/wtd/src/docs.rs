//! `wtd docs`: a local site for documents, proposals and trackers. The daemon serves it on 127.0.0.1;
//! `wtd docs serve` does the same in the foreground.
//!
//! A document is `<dev>/docs/<slug>/index.html`, or `<dev>/docs/<group>/<slug>/index.html`:
//!
//!   /                              every document
//!   /<doc>/…                       its files; a page works without `.html`
//!   /<doc>/_assets/…               the shared stylesheet and script (built in)
//!   /daylog/                       the daily log, written on each load (see daylog.rs)
//!   /<doc>/_api/<coll>             GET the records · PATCH /<id> merges fields · DELETE /<id>
//!
//! Records live in `<doc>/data/<coll>.json`, and every change is appended to `<coll>.log.jsonl`.
//!
//! config.json → `docs: { "enabled": true, "port": 8091, "dir": "docs" }` (all optional).

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::{client::Client, paths, review::stamp, settings, sys};
use http::{Body, Request};
pub(crate) use http::Response;

mod http;

const CSS: &str = include_str!("../../../../.wtd/templates/docsite/docsite.css");
const JS: &str = include_str!("../../../../.wtd/templates/docsite/docsite.js");
const TEMPLATE: &str = include_str!("../../../../.wtd/templates/docsite/template.html");

const DEFAULT_PORT: u16 = 8091;
/// How many ports to try when the first is taken (another install, or something else).
const PORT_TRIES: u16 = 10;
const MAX_STRING: usize = 10_000;
const MAX_USER: usize = 64;

const USAGE: &str = "usage: wtd docs new <slug> [\"Title\"] [\"Description\"] [--json]
       wtd docs ls [--json]
       wtd docs open [<slug>] [--no-open]
       wtd docs url [<slug>]
       wtd docs serve [port]";

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let (flags, words): (Vec<&str>, Vec<&str>) = args.iter().map(String::as_str).partition(|a| a.starts_with("--"));
    let as_json = flags.contains(&"--json");
    if let Some(f) = flags.iter().find(|f| !["--json", "--no-open"].contains(f)) {
        bail!("unknown option {f}\n{USAGE}");
    }
    match words.as_slice() {
        ["new", slug] => new(&dev, slug, slug, "", as_json),
        ["new", slug, title] => new(&dev, slug, title, "", as_json),
        ["new", slug, title, desc] => new(&dev, slug, title, desc, as_json),
        [] | ["ls"] => ls(&dev, as_json),
        ["url", slug @ ..] if slug.len() < 2 => {
            println!("{}", doc_url(&dev, slug.first().copied())?);
            Ok(0)
        }
        ["open", slug @ ..] if slug.len() < 2 => {
            let url = doc_url(&dev, slug.first().copied())?;
            println!("{url}");
            if !flags.contains(&"--no-open") && !open_browser(&url) {
                eprintln!("couldn't start a browser; open the address above");
            }
            Ok(0)
        }
        ["serve"] => serve_foreground(&dev, None),
        ["serve", port] => serve_foreground(&dev, Some(port.parse().ok().filter(|p| *p > 0).context("the port is a number from 1 to 65535")?)),
        _ => bail!("{USAGE}"),
    }
}

// --- settings and address ---------------------------------------------------------------------------

fn docs_dir(dev: &Path) -> PathBuf {
    let cfg = settings::load_config(dev);
    match cfg.pointer("/docs/dir").and_then(Value::as_str).map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => match d.strip_prefix("~/").zip(paths::home_dir().ok()) {
            Some((rest, home)) => home.join(rest),
            None => dev.join(paths::normalize(d)),
        },
        None => dev.join("docs"),
    }
}

fn port(cfg: &Value) -> u16 {
    cfg.pointer("/docs/port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0).unwrap_or(DEFAULT_PORT)
}

pub fn base_url(port: u16) -> String {
    format!("http://localhost:{port}/")
}

/// Serve the site from the daemon. Returns the port, or `None` when it's off or no port was free:
/// the daemon runs on either way.
pub async fn start(dev: &Path) -> Option<u16> {
    let cfg = settings::load_config(dev);
    if cfg.pointer("/docs/enabled").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let first = port(&cfg);
    let bound = http::bind(first, PORT_TRIES).await.and_then(|l| Ok((l.local_addr()?.port(), l)));
    match bound {
        Ok((port, listener)) => {
            eprintln!("[{}] docs at {}", crate::daemon::now(), base_url(port));
            tokio::spawn(http::serve(listener, handler(dev, port)));
            Some(port)
        }
        Err(e) => {
            eprintln!("[{}] docs not served: no free port from {first}: {e}", crate::daemon::now());
            None
        }
    }
}

fn handler(dev: &Path, port: u16) -> http::Handler {
    let site = Site { dev: dev.to_path_buf(), port };
    Arc::new(move |r| site.handle(r))
}

fn serve_foreground(dev: &Path, fixed: Option<u16>) -> Result<i32> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        // a port asked for by name is that one or nothing
        let (first, tries) = fixed.map_or_else(|| (port(&settings::load_config(dev)), PORT_TRIES), |p| (p, 1));
        let l = http::bind(first, tries).await.with_context(|| format!("port {first}"))?;
        let port = l.local_addr()?.port();
        println!("serving {} at {}  (Ctrl+C to stop)", docs_dir(dev).display(), base_url(port));
        http::serve(l, handler(dev, port)).await;
        Ok(0)
    })
}

/// Where this install's daemon serves the docs, if it does.
fn served_at(dev: &Path) -> Option<String> {
    let h = Client::connect().ok()??.hello("cli").ok()?;
    let theirs = Path::new(h["dev_root"].as_str()?).canonicalize().ok()?;
    (theirs == dev.canonicalize().ok()?).then(|| h.pointer("/docs/url")?.as_str().map(String::from)).flatten()
}

fn doc_url(dev: &Path, slug: Option<&str>) -> Result<String> {
    if let Some(s) = slug {
        if s != "daylog" && doc_dir(&docs_dir(dev), &s.split('/').collect::<Vec<_>>()).is_none() {
            bail!("no document '{s}' (wtd docs ls lists them)");
        }
    }
    let base = served_at(dev).context("the daemon isn't serving docs: `wtd daemon start` (or restart it), or run `wtd docs serve`")?;
    Ok(slug.map_or(base.clone(), |s| format!("{base}{s}/")))
}

fn open_browser(url: &str) -> bool {
    let candidates: &[(&str, &[&str])] = match crate::custom::platform() {
        "windows" => &[("rundll32", &["url.dll,FileProtocolHandler"])],
        "wsl" => &[("wslview", &[]), ("rundll32.exe", &["url.dll,FileProtocolHandler"]), ("xdg-open", &[])],
        "mac" => &[("open", &[])],
        _ => &[("xdg-open", &[])],
    };
    candidates.iter().any(|(prog, args)| {
        settings::which(prog).is_some_and(|p| {
            Command::new(p).args(*args).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
        })
    })
}

// --- documents --------------------------------------------------------------------------------------

#[derive(Debug)]
struct Doc {
    slug: String,
    title: String,
    description: String,
    /// Unix seconds of the last change to any of its files.
    updated: i64,
    /// Documents one folder down.
    children: Vec<Doc>,
}

fn name_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=64).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(c))
}

fn id_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=128).contains(&b.len()) && b[0].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(c))
}

fn field_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=64).contains(&b.len()) && b[0].is_ascii_alphabetic() && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Never served: dotfiles, change logs and half-written files. On Windows also names that would mean
/// another file there (`a\b`, `file:stream`, a trailing dot).
fn hidden(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with('.') || n.ends_with(".tmp") || n.ends_with(".log.jsonl") || (cfg!(windows) && (n.contains(['\\', ':']) || n.ends_with(['.', ' '])))
}

/// The real path of a served file or folder: under `root` once links are followed, and not hidden.
fn resolve<S: AsRef<str>>(root: &Path, segs: &[S]) -> Option<PathBuf> {
    if segs.iter().any(|s| s.as_ref().is_empty() || s.as_ref().contains(['/', '\0']) || hidden(s.as_ref())) {
        return None;
    }
    let real = segs.iter().fold(root.to_path_buf(), |p, s| p.join(s.as_ref())).canonicalize().ok()?;
    let base = root.canonicalize().ok()?;
    let inside = real.strip_prefix(&base).ok()?;
    inside.components().all(|c| matches!(c, Component::Normal(n) if !hidden(&n.to_string_lossy()))).then_some(real)
}

/// The folder of `<doc>` or `<group>/<doc>`, if it is a document.
fn doc_dir<S: AsRef<str>>(root: &Path, doc: &[S]) -> Option<PathBuf> {
    if !(1..=2).contains(&doc.len()) || !doc.iter().all(|s| name_ok(s.as_ref())) {
        return None;
    }
    let dir = resolve(root, doc)?;
    let index: Vec<&str> = doc.iter().map(AsRef::as_ref).chain(["index.html"]).collect();
    resolve(root, &index).filter(|p| p.is_file()).map(|_| dir)
}

fn docs(root: &Path) -> Vec<Doc> {
    let mut all = vec![];
    for top in subfolders(root) {
        let children: Vec<Doc> = subfolders(&root.join(&top)).iter().filter_map(|c| read_doc(root, &[&top, c])).collect();
        match read_doc(root, &[&top]) {
            Some(d) => all.push(Doc { children, ..d }),
            None => all.extend(children), // a group without a page of its own
        }
    }
    all.sort_by_key(|d| d.title.to_lowercase());
    all
}

fn subfolders(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| name_ok(n) && dir.join(n).is_dir())
        .collect();
    v.sort();
    v
}

fn read_doc(root: &Path, doc: &[&str]) -> Option<Doc> {
    let dir = doc_dir(root, doc)?;
    let mut head = vec![];
    File::open(dir.join("index.html")).ok()?.take(64 << 10).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let slug = doc.join("/");
    let title = between(&head, "<title>", "</title>").filter(|t| !t.is_empty()).unwrap_or_else(|| slug.clone());
    let description = between(&head, "name=\"description\" content=\"", "\"").unwrap_or_default();
    Some(Doc { slug, title, description, updated: last_change(&dir), children: vec![] })
}

/// The text between two markers (any case), with HTML entities decoded.
fn between(html: &str, open: &str, close: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase(); // same byte offsets
    let a = lower.find(open)? + open.len();
    let b = a + lower[a..].find(close)?;
    let mut s = html[a..b].split_whitespace().collect::<Vec<_>>().join(" ");
    for (k, v) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#34;", "\""), ("&#39;", "'"), ("&#x27;", "'"), ("&amp;", "&")] {
        s = s.replace(k, v);
    }
    Some(s)
}

fn last_change(dir: &Path) -> i64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let m = e.metadata().ok()?; // not through links, so no loops
        if m.is_dir() {
            return Some(last_change(&e.path()));
        }
        m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs() as i64)
    }).max().unwrap_or(0)
}

fn day(secs: i64) -> String {
    stamp(secs + sys::local_offset(), "%Y-%m-%d")
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn index_page(root: &Path) -> String {
    let row = |d: &Doc, sub: bool| {
        let link = format!("<a href=\"{}/\">{}</a>", d.slug, esc(&d.title));
        let (class, link) = if sub { (" class=\"sub\"", format!("&nbsp;&nbsp;↳ {link}")) } else { ("", format!("<strong>{link}</strong>")) };
        format!("<tr{class}><td class=\"wrap\">{link}</td><td class=\"wrap\">{}</td><td>{}</td></tr>\n", esc(&d.description), day(d.updated))
    };
    let mut rows = String::new();
    for d in docs(root) {
        rows += &row(&d, false);
        d.children.iter().for_each(|c| rows += &row(c, true));
    }
    let body = if rows.is_empty() {
        "<p class=\"callout\">No documents yet. Create one with <code>wtd docs new my-doc \"My doc\"</code>.</p>".to_string()
    } else {
        format!("<div class=\"table-wrap\"><table class=\"links\">\n<thead><tr><th>Document</th><th>What it's for</th><th>Updated</th></tr></thead><tbody>\n{rows}</tbody></table></div>")
    };
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Documents</title><link rel=\"stylesheet\" href=\"_/_assets/docsite.css\"></head>\n<body><main>\n\
         <header><h1>Documents</h1><p class=\"subtitle\">{}</p></header>\n<p><a href=\"daylog/\">Daily log</a>: what got done, day by day</p>\n{body}\n</main></body></html>\n",
        esc(&root.to_string_lossy())
    )
}

fn new(dev: &Path, slug: &str, title: &str, desc: &str, as_json: bool) -> Result<i32> {
    let author = Command::new("git").args(["config", "user.name"]).stderr(Stdio::null()).output().ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let file = create(&docs_dir(dev), slug, title, desc, &author)?;
    let url = served_at(dev).map(|b| format!("{b}{slug}/"));
    if as_json {
        return settings::out(json!({ "slug": slug, "path": file.to_string_lossy(), "url": url }));
    }
    println!("{}", file.display());
    println!("{}", url.unwrap_or_else(|| "not served yet: `wtd daemon start` (or restart it), or `wtd docs serve`".into()));
    Ok(0)
}

fn create(root: &Path, slug: &str, title: &str, desc: &str, author: &str) -> Result<PathBuf> {
    let parts: Vec<&str> = slug.split('/').collect();
    if parts.len() > 2 || !parts.iter().all(|p| name_ok(p)) {
        bail!("'{slug}': a slug is lowercase letters, digits, - and _ (or <group>/<slug>)");
    }
    let dir = parts.iter().fold(root.to_path_buf(), |p, s| p.join(s));
    let file = dir.join("index.html");
    if file.exists() {
        bail!("already exists: {}", file.display());
    }
    std::fs::create_dir_all(&dir)?;
    let mut html = TEMPLATE.to_string();
    for (k, v) in [("{{TITLE}}", title), ("{{DESCRIPTION}}", desc), ("{{AUTHOR}}", author), ("{{DATE}}", &day(crate::daemon::now()))] {
        html = html.replace(k, &esc(v));
    }
    std::fs::write(&file, html).with_context(|| format!("writing {}", file.display()))?;
    Ok(file)
}

fn ls(dev: &Path, as_json: bool) -> Result<i32> {
    let root = docs_dir(dev);
    let base = served_at(dev);
    let all: Vec<Doc> = docs(&root).into_iter().flat_map(|mut d| {
        let children = std::mem::take(&mut d.children);
        std::iter::once(d).chain(children)
    }).collect();
    if as_json {
        return settings::out(json!(all.iter().map(|d| json!({
            "slug": d.slug, "title": d.title, "description": d.description, "updated": d.updated,
            "path": root.join(&d.slug).join("index.html").to_string_lossy(),
            "url": base.as_ref().map(|b| format!("{b}{}/", d.slug)),
        })).collect::<Vec<_>>()));
    }
    for d in &all {
        println!("{:<32} {}  {}", d.slug, day(d.updated), d.title);
    }
    if all.is_empty() {
        println!("no documents in {} (wtd docs new <slug> creates one)", root.display());
    }
    println!("{}", base.unwrap_or_else(|| "not served: the daemon is stopped, or docs are off".into()));
    Ok(0)
}

// --- requests ---------------------------------------------------------------------------------------

struct Site {
    dev: PathBuf,
    port: u16,
}

type Record = BTreeMap<String, Value>;

fn fail(status: u16, msg: impl AsRef<str>) -> Response {
    api_json(status, &json!({ "error": msg.as_ref() }))
}

fn api_json(status: u16, v: &Value) -> Response {
    Response::new(status, "application/json", format!("{v}\n")).with("Cache-Control", "no-store")
}

/// Decoded path segments, and whether the path ends in a slash.
fn split_path(target: &str) -> Option<(Vec<String>, bool)> {
    let path = target.split(['?', '#']).next()?.strip_prefix('/')?;
    let (path, slash) = path.strip_suffix('/').map_or((path, false), |p| (p, true));
    if path.is_empty() {
        return (!slash).then_some((vec![], true));
    }
    path.split('/').map(percent_decode).collect::<Option<Vec<_>>>().map(|v| (v, slash))
}

/// One segment; `None` if it's malformed or hides a separator.
pub(crate) fn percent_decode(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: u8| (c as char).to_digit(16);
            out.push((hex(*b.get(i + 1)?)? * 16 + hex(*b.get(i + 2)?)?) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.is_empty() && !s.contains(['/', '\0']))
}

pub(crate) fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

impl Site {
    fn handle(&self, r: &Request) -> Response {
        if let Some(refused) = self.refuse(r) {
            return refused;
        }
        let Some((segs, slash)) = split_path(&r.target) else { return Response::text(400, "bad path") };
        let root = docs_dir(&self.dev); // read each time, so a changed setting needs no restart
        let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
        for i in 1..=2 {
            match segs.get(i) {
                Some(&"_api") => return self.api(r, &root, &segs[..i], &segs[i + 1..]),
                Some(&"_assets") if r.method == "GET" || r.method == "HEAD" => return asset(&segs[i + 1..]),
                _ => {}
            }
        }
        if r.method != "GET" && r.method != "HEAD" {
            return Response::text(405, "method not allowed").with("Allow", "GET, HEAD");
        }
        if segs == ["daylog"] && doc_dir(&root, &segs).is_none() {
            return if slash { crate::daylog::page(&self.dev, &r.target) } else { Response::text(302, "moved").with("Location", "/daylog/").with("Cache-Control", "no-cache") };
        }
        file(&root, &segs, slash, r)
    }

    /// Any website the user visits can send requests to localhost. The Host check stops a domain that was
    /// re-pointed at 127.0.0.1 from reading the docs; the Origin and Content-Type checks stop other sites
    /// from writing (JSON needs a CORS preflight, which is never granted).
    fn refuse(&self, r: &Request) -> Option<Response> {
        if r.count("Host") != 1 || !r.header("Host").is_some_and(|h| self.own_authority(h)) {
            return Some(Response::text(403, "this address isn't served here"));
        }
        if r.method == "GET" || r.method == "HEAD" {
            return None;
        }
        if r.headers.iter().any(|(n, v)| n.eq_ignore_ascii_case("Origin") && !v.strip_prefix("http://").is_some_and(|o| self.own_authority(o))) {
            return Some(fail(403, "cross-origin request refused"));
        }
        let ct = r.header("Content-Type").unwrap_or("").split(';').next().unwrap_or("").trim();
        (!ct.eq_ignore_ascii_case("application/json")).then(|| fail(415, "Content-Type must be application/json"))
    }

    fn own_authority(&self, a: &str) -> bool {
        let a = a.to_ascii_lowercase();
        ["localhost", "127.0.0.1"].iter().any(|h| a == format!("{h}:{}", self.port) || (self.port == 80 && a == *h))
    }

    fn api(&self, r: &Request, root: &Path, doc: &[&str], rest: &[&str]) -> Response {
        let Some(dir) = doc_dir(root, doc) else { return fail(404, "unknown document") };
        let (coll, id) = match rest {
            [c] => (*c, None),
            [c, i] => (*c, Some(*i)),
            _ => return fail(404, "not found"),
        };
        if !name_ok(coll) {
            return fail(400, "invalid collection name");
        }
        if id.is_some_and(|i| !id_ok(i)) {
            return fail(400, "invalid record id");
        }
        let files = Files { root: root.to_path_buf(), data: dir.join("data").join(format!("{coll}.json")), log: dir.join("data").join(format!("{coll}.log.jsonl")) };
        let done = match (r.method.as_str(), id) {
            ("GET" | "HEAD", None) => files.load().map(|items| api_json(200, &json!({ "items": items }))),
            ("PATCH", Some(id)) => match fields(&r.body) {
                Ok(f) => self.locked(|| patch(&files, id, f, &editor(r))),
                Err(e) => return fail(400, e),
            },
            ("DELETE", Some(id)) => self.locked(|| delete(&files, id, &editor(r))),
            _ => return fail(405, "method not allowed").with("Allow", if id.is_some() { "PATCH, DELETE" } else { "GET, HEAD" }),
        };
        done.unwrap_or_else(|e| fail(500, format!("{e:#}")))
    }

    /// One writer at a time, across this process and a `wtd docs serve` on the same folder.
    fn locked(&self, f: impl FnOnce() -> Result<Response>) -> Result<Response> {
        static WRITER: Mutex<()> = Mutex::new(());
        let _here = WRITER.lock().unwrap_or_else(|p| p.into_inner());
        let state = paths::state_dir(&self.dev);
        std::fs::create_dir_all(&state)?;
        let lock = OpenOptions::new().create(true).append(true).open(state.join("docs.lock"))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Err(TryLockError::WouldBlock) = lock.try_lock() {
            if Instant::now() > deadline {
                return Ok(fail(503, "another process is writing; try again"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f()
    }
}

fn asset(rest: &[&str]) -> Response {
    let (ct, body) = match rest {
        ["docsite.css"] => ("text/css; charset=utf-8", CSS),
        ["docsite.js"] => ("text/javascript; charset=utf-8", JS),
        _ => return Response::text(404, "not found"),
    };
    Response::new(200, ct, body).with("Cache-Control", "no-cache")
}

fn file(root: &Path, segs: &[&str], slash: bool, r: &Request) -> Response {
    const HTML: &str = "text/html; charset=utf-8";
    if segs.is_empty() {
        return Response::new(200, HTML, index_page(root)).with("Cache-Control", "no-cache");
    }
    let found = resolve(root, segs);
    if found.as_ref().is_some_and(|p| p.is_dir()) {
        let index: Vec<&str> = segs.iter().copied().chain(["index.html"]).collect();
        if let Some(p) = resolve(root, &index).filter(|p| p.is_file()) {
            if slash {
                return send(&p);
            }
            let query = r.target.split_once('?').map(|(_, q)| format!("?{q}")).unwrap_or_default();
            let path: String = segs.iter().map(|s| format!("/{}", percent_encode(s))).collect();
            return Response::text(302, "moved").with("Location", format!("{path}/{query}")).with("Cache-Control", "no-cache");
        }
    }
    if !slash {
        if let Some(p) = found.filter(|p| p.is_file()) {
            return send(&p);
        }
        if let Some((last, dirs)) = segs.split_last().filter(|(l, _)| !l.contains('.')) {
            let page = format!("{last}.html");
            let with_ext: Vec<&str> = dirs.iter().copied().chain([page.as_str()]).collect();
            if let Some(p) = resolve(root, &with_ext).filter(|p| p.is_file()) {
                return send(&p);
            }
        }
    }
    Response::text(404, "not found")
}

fn send(p: &Path) -> Response {
    match File::open(p).and_then(|f| f.metadata().map(|m| (f, m.len()))) {
        Ok((f, len)) => Response { status: 200, headers: vec![("Content-Type", content_type(p).into()), ("Cache-Control", "no-cache".into())], body: Body::File(f, len) },
        Err(_) => Response::text(404, "not found"),
    }
}

fn content_type(p: &Path) -> &'static str {
    match p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" | "md" | "csv" | "log" | "sql" | "yaml" | "yml" | "toml" | "diff" | "patch" | "sh" | "py" | "rs" | "go" | "ts" => "text/plain; charset=utf-8",
        "xml" => "text/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

// --- tracked data -----------------------------------------------------------------------------------

struct Files {
    root: PathBuf,
    data: PathBuf,
    log: PathBuf,
}

impl Files {
    /// Refuse a data folder or file that links out of the docs folder.
    fn check(&self) -> Result<()> {
        let base = self.root.canonicalize()?;
        for p in [self.data.parent().unwrap_or(&self.root), &self.data, &self.log] {
            if p.symlink_metadata().is_ok() && !p.canonicalize().is_ok_and(|r| r.starts_with(&base)) {
                bail!("{} is outside the docs folder", p.file_name().unwrap_or_default().to_string_lossy());
            }
        }
        Ok(())
    }

    fn load(&self) -> Result<BTreeMap<String, Value>> {
        self.check()?;
        match std::fs::read_to_string(&self.data) {
            Ok(t) => serde_json::from_str(&t).with_context(|| format!("corrupt {}", self.data.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e).with_context(|| format!("reading {}", self.data.display())),
        }
    }

    fn save(&self, items: &BTreeMap<String, Value>) -> Result<()> {
        if let Some(d) = self.data.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.data.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp); // left by a crash
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all((serde_json::to_string_pretty(items)? + "\n").as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &self.data).with_context(|| format!("writing {}", self.data.display()))
    }

    fn append_log(&self, entry: Value) {
        let done = OpenOptions::new().create(true).append(true).open(&self.log).and_then(|mut f| f.write_all(format!("{entry}\n").as_bytes()));
        if let Err(e) = done {
            eprintln!("[{}] {}: {e}", crate::daemon::now(), self.log.display());
        }
    }
}

/// Who made the change: optional, sent by the page.
fn editor(r: &Request) -> String {
    r.header("X-Docsite-User").unwrap_or("").trim().chars().take(MAX_USER).collect()
}

fn fields(body: &[u8]) -> Result<Record, String> {
    let f: Record = serde_json::from_slice(body).map_err(|_| "body must be a JSON object")?;
    if f.is_empty() {
        return Err("no fields".into());
    }
    for (k, v) in &f {
        if !field_ok(k) {
            return Err(format!("invalid field name {k:?}"));
        }
        match v {
            Value::String(s) if s.len() > MAX_STRING => return Err(format!("field {k:?} is too long")),
            Value::Array(_) | Value::Object(_) => return Err(format!("field {k:?} must be a string, number, boolean or null")),
            _ => {}
        }
    }
    Ok(f)
}

fn utc_now() -> String {
    stamp(crate::daemon::now(), "%Y-%m-%dT%H:%M:%SZ")
}

fn patch(files: &Files, id: &str, fields: Record, by: &str) -> Result<Response> {
    let now = utc_now();
    let mut items = files.load()?;
    let mut rec: Record = items.get(id).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_else(|| Record::from([("_created".into(), json!(now))]));
    for (k, v) in &fields {
        if v.is_null() {
            rec.remove(k);
        } else {
            rec.insert(k.clone(), v.clone());
        }
    }
    rec.insert("_updated".into(), json!(now));
    rec.insert("_by".into(), json!(by));
    items.insert(id.into(), json!(rec));
    files.save(&items)?;
    files.append_log(json!({ "by": by, "fields": fields, "id": id, "op": "patch", "ts": now }));
    Ok(api_json(200, &json!({ "id": id, "record": rec })))
}

fn delete(files: &Files, id: &str, by: &str) -> Result<Response> {
    let mut items = files.load()?;
    let Some(old) = items.remove(id) else { return Ok(fail(404, "no such record")) };
    files.save(&items)?;
    files.append_log(json!({ "by": by, "id": id, "old": old, "op": "delete", "ts": utc_now() }));
    Ok(Response { status: 204, headers: vec![("Cache-Control", "no-store".into())], body: Body::Bytes(vec![]) })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(Site);

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0.dev).ok();
        }
    }

    /// A dev root with the documents `plan`, `team` and `team/tasks`, and a file outside the docs folder.
    fn fixture(tag: &str) -> Fixture {
        let dev = std::env::temp_dir().join(format!("wtd-docs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dev);
        std::fs::create_dir_all(dev.join(".wtd")).unwrap();
        let root = dev.join("docs");
        create(&root, "plan", "The <Plan>", "What & why", "A").unwrap();
        create(&root, "team", "Team", "", "").unwrap();
        create(&root, "team/tasks", "Tasks", "", "").unwrap();
        for (f, t) in [("docs/plan/brief.html", "<p>brief"), ("docs/plan/pic one.svg", "<svg/>"), ("docs/plan/.secret", "s"), ("docs/plan/data/x.log.jsonl", "l"), ("docs/plan/data/x.json.tmp", "t"), ("outside.txt", "outside")] {
            std::fs::create_dir_all(dev.join(f).parent().unwrap()).unwrap();
            std::fs::write(dev.join(f), t).unwrap();
        }
        Fixture(Site { dev, port: 8091 })
    }

    fn req(method: &str, target: &str, headers: &[(&str, &str)], body: &str) -> Request {
        let headers = [("Host", "localhost:8091")].iter().chain(headers).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Request { method: method.into(), target: target.into(), headers, body: body.into() }
    }

    fn header<'a>(r: &'a Response, name: &str) -> Option<&'a str> {
        r.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    fn body(r: Response) -> String {
        match r.body {
            Body::Bytes(b) => String::from_utf8(b).unwrap(),
            Body::File(mut f, _) => {
                let mut s = String::new();
                f.read_to_string(&mut s).unwrap();
                s
            }
        }
    }

    impl Fixture {
        fn get(&self, target: &str) -> Response {
            self.0.handle(&req("GET", target, &[], ""))
        }

        fn write(&self, method: &str, target: &str, b: &str) -> (u16, Value) {
            let r = self.0.handle(&req(method, target, &[("Content-Type", "application/json"), ("X-Docsite-User", " Ann ")], b));
            (r.status, serde_json::from_str(&body(r)).unwrap_or(Value::Null))
        }
    }

    #[test]
    fn the_daily_log_needs_no_document_but_gives_way_to_one() {
        let f = fixture("daylog");
        assert_eq!(header(&f.get("/daylog"), "Location"), Some("/daylog/"));
        assert!(body(f.get("/daylog/?owner=me")).contains("Nothing recorded"));
        assert_eq!(f.get("/daylog/_assets/docsite.css").status, 200);
        create(&f.0.dev.join("docs"), "daylog", "My own", "", "").unwrap();
        assert!(body(f.get("/daylog/")).contains("My own"));
    }

    #[test]
    fn serves_documents_pages_and_assets() {
        let f = fixture("serve");
        for (path, ct, has) in [
            ("/plan/", "text/html; charset=utf-8", "The &lt;Plan&gt;"),
            ("/plan/?q=1", "text/html; charset=utf-8", "_assets/docsite.js"),
            ("/plan/brief", "text/html; charset=utf-8", "<p>brief"),
            ("/plan/brief.html", "text/html; charset=utf-8", "<p>brief"),
            ("/plan/pic%20one.svg", "image/svg+xml", "<svg/>"),
            ("/team/tasks/", "text/html; charset=utf-8", "Tasks"),
            ("/plan/_assets/docsite.css", "text/css; charset=utf-8", ".callout"),
            ("/team/tasks/_assets/docsite.js", "text/javascript; charset=utf-8", "window.docsite = api"),
        ] {
            let r = f.get(path);
            assert_eq!((r.status, header(&r, "Content-Type")), (200, Some(ct)), "{path}");
            assert!(body(r).contains(has), "{path}");
        }
        let r = f.get("/team/tasks?a=b");
        assert_eq!((r.status, header(&r, "Location")), (302, Some("/team/tasks/?a=b")));
        for missing in ["/nope/", "/plan/data/", "/plan/_assets/other.js", "/plan/nope", "/plan/brief/"] {
            assert_eq!(f.get(missing).status, 404, "{missing}");
        }
        assert_eq!(f.write("PUT", "/plan/", "{}").0, 405);
    }

    #[test]
    fn serves_nothing_outside_or_hidden() {
        let f = fixture("escape");
        for p in [
            "/../outside.txt", "/plan/../../outside.txt", "/%2e%2e/outside.txt", "/plan/%2e%2e%2f%2e%2e%2foutside.txt", "/plan/..%5c..%5coutside.txt", "//outside.txt", "/plan//brief", "/plan/%00", "/plan/%zz", "/plan/%", "/plan/%ff",
            "/plan/.secret", "/plan/%2esecret", "/.wtd", "/plan/data/x.log.jsonl", "/plan/data/x.LOG.JSONL", "/plan/data/x.json.tmp", "/plan/./brief", "/../docs/plan/",
        ] {
            let s = f.get(p).status;
            assert!(s == 404 || s == 400, "{p}: {s}");
        }
        for p in ["/%2e%2e/_api/x", "/../_api/x", "/plan/_api/..%2fx", "/plan/_api/../x", "/plan/_api/X", "/nope/_api/x"] {
            assert!(matches!(f.get(p).status, 400 | 404), "{p}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_docs_folder_are_refused() {
        use std::os::unix::fs::symlink;
        let f = fixture("links");
        let root = f.0.dev.join("docs");
        std::fs::create_dir_all(f.0.dev.join("else/data")).unwrap();
        std::fs::write(f.0.dev.join("else/index.html"), "x").unwrap();
        symlink(f.0.dev.join("outside.txt"), root.join("plan/out.txt")).unwrap();
        symlink(root.join("plan/.secret"), root.join("plan/peek.txt")).unwrap();
        symlink(root.join("plan/brief.html"), root.join("plan/same.html")).unwrap();
        symlink(f.0.dev.join("else"), root.join("linked")).unwrap();
        symlink(f.0.dev.join("else/data"), root.join("team/data")).unwrap();
        assert_eq!(f.get("/plan/out.txt").status, 404);
        assert_eq!(f.get("/plan/peek.txt").status, 404);
        assert_eq!(f.get("/linked/").status, 404);
        assert_eq!(f.get("/plan/same").status, 200);
        assert_eq!(f.write("PATCH", "/team/_api/x/1", r#"{"a":1}"#).0, 500);
        assert!(!f.0.dev.join("else/data/x.json").exists());
        assert!(!docs(&root).iter().any(|d| d.slug == "linked"));
    }

    #[test]
    fn only_our_own_pages_get_in() {
        let f = fixture("origin");
        let host = |h: &[&str]| f.0.handle(&Request { method: "GET".into(), target: "/plan/".into(), headers: h.iter().map(|h| ("Host".into(), h.to_string())).collect(), body: vec![] }).status;
        assert_eq!((host(&["localhost:8091"]), host(&["127.0.0.1:8091"]), host(&["LocalHost:8091"])), (200, 200, 200));
        for bad in [&["evil.example:8091"][..], &["localhost"], &["localhost:80"], &["localhost:8091.evil.example"], &[""], &[], &["localhost:8091", "evil.example"]] {
            assert_eq!(host(bad), 403, "{bad:?}");
        }
        let patch = |headers: &[(&str, &str)]| f.0.handle(&req("PATCH", "/plan/_api/x/1", headers, r#"{"a":1}"#)).status;
        let json = ("Content-Type", "application/json");
        for bad in ["https://evil.example", "null", "http://localhost:3000", "https://localhost:8091", "http://localhost:8091.evil.example"] {
            assert_eq!(patch(&[json, ("Origin", bad)]), 403, "{bad}");
        }
        assert_eq!(patch(&[]), 415);
        assert_eq!(patch(&[("Content-Type", "text/plain")]), 415);
        assert_eq!(f.0.handle(&req("DELETE", "/plan/_api/x/1", &[], "")).status, 415);
        assert_eq!(f.0.handle(&req("OPTIONS", "/plan/_api/x/1", &[json], "")).status, 405);
        assert!(!f.0.dev.join("docs/plan/data/x.json").exists());
        assert_eq!(patch(&[json]), 200);
        assert_eq!(patch(&[("Content-Type", "application/json; charset=utf-8"), ("Origin", "http://127.0.0.1:8091")]), 200);
    }

    #[test]
    fn patches_deletes_and_logs_records() {
        let f = fixture("data");
        assert_eq!(body(f.get("/team/tasks/_api/items")), "{\"items\":{}}\n");
        let (s, v) = f.write("PATCH", "/team/tasks/_api/items/T-1", r#"{"status":"Open","n":2,"done":false}"#);
        assert_eq!((s, &v["id"], &v["record"]["status"], &v["record"]["_by"]), (200, &json!("T-1"), &json!("Open"), &json!("Ann")));
        assert_eq!(v["record"]["_created"], v["record"]["_updated"]);
        let (_, v) = f.write("PATCH", "/team/tasks/_api/items/T-1", r#"{"status":"Done","n":null}"#);
        assert_eq!((&v["record"]["status"], v["record"].get("n"), &v["record"]["done"]), (&json!("Done"), None, &json!(false)));

        let data = f.0.dev.join("docs/team/tasks/data");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(data.join("items.json")).unwrap()).unwrap();
        assert_eq!(saved["T-1"], v["record"]);
        assert!(!data.join("items.json.tmp").exists());

        assert_eq!(f.write("DELETE", "/team/tasks/_api/items/T-2", "").0, 404);
        assert_eq!(f.write("DELETE", "/team/tasks/_api/items/T-1", "").0, 204);
        assert_eq!(body(f.get("/team/tasks/_api/items")), "{\"items\":{}}\n");
        let log: Vec<Value> = std::fs::read_to_string(data.join("items.log.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(log.iter().map(|l| l["op"].as_str().unwrap()).collect::<Vec<_>>(), ["patch", "patch", "delete"]);
        assert_eq!((&log[1]["fields"]["n"], &log[2]["old"]["status"], &log[2]["by"]), (&Value::Null, &json!("Done"), &json!("Ann")));

        let long = json!({ "a": "x".repeat(MAX_STRING + 1) }).to_string();
        for bad in ["", "[]", "{}", r#"{"_by":"x"}"#, r#"{"a b":1}"#, r#"{"a":[1]}"#, r#"{"a":{}}"#, &long] {
            assert_eq!(f.write("PATCH", "/plan/_api/x/1", bad).0, 400, "{:.20}", bad);
        }
        assert_eq!(f.write("PATCH", "/plan/_api/x/.hid", r#"{"a":1}"#).0, 400);
        assert_eq!(f.write("PATCH", "/plan/_api/x", r#"{"a":1}"#).0, 405);

        std::fs::write(data.join("items.json"), "{broken").unwrap();
        assert_eq!(f.write("PATCH", "/team/tasks/_api/items/T-1", r#"{"a":1}"#).0, 500);
        assert_eq!(std::fs::read_to_string(data.join("items.json")).unwrap(), "{broken", "a file we can't read is never replaced");
    }

    #[test]
    fn concurrent_writes_all_land() {
        let f = fixture("lock");
        std::thread::scope(|s| {
            for i in 0..8 {
                let f = &f;
                s.spawn(move || assert_eq!(f.write("PATCH", &format!("/plan/_api/x/{i}"), r#"{"a":1}"#).0, 200));
            }
        });
        let v: Value = serde_json::from_str(&body(f.get("/plan/_api/x"))).unwrap();
        assert_eq!(v["items"].as_object().unwrap().len(), 8);
    }

    #[test]
    fn lists_documents_and_groups() {
        let f = fixture("list");
        let root = f.0.dev.join("docs");
        create(&root, "loose/one", "One", "", "").unwrap(); // a group with no page of its own
        std::fs::create_dir_all(root.join("notadoc")).unwrap();
        let all = docs(&root);
        assert_eq!(all.iter().map(|d| (d.slug.as_str(), d.children.len())).collect::<Vec<_>>(), [("loose/one", 0), ("team", 1), ("plan", 0)]);
        assert_eq!((all[2].title.as_str(), all[2].description.as_str()), ("The <Plan>", "What & why"));
        assert!(all[2].updated > 1_600_000_000);
        let page = body(f.get("/"));
        for has in ["<a href=\"team/tasks/\">Tasks</a>", "The &lt;Plan&gt;", "What &amp; why", "loose/one/"] {
            assert!(page.contains(has), "{has}");
        }
        assert!(!page.contains("notadoc") && !page.contains("<Plan>"));
    }

    #[test]
    fn creates_once_and_only_with_a_clean_slug() {
        let f = fixture("new");
        let root = f.0.dev.join("docs");
        assert!(create(&root, "plan", "x", "", "").is_err());
        for bad in ["", "Plan", "../x", "a/b/c", "a/", "/a", "-a", "a b", "a.b"] {
            assert!(create(&root, bad, "x", "", "").is_err(), "{bad}");
        }
        let html = std::fs::read_to_string(root.join("plan/index.html")).unwrap();
        assert!(!html.contains("{{"));
    }

    #[test]
    fn settings_choose_the_folder_and_port() {
        let f = fixture("cfg");
        let dev = &f.0.dev;
        assert_eq!((docs_dir(dev), port(&settings::load_config(dev))), (dev.join("docs"), DEFAULT_PORT));
        settings::save_config(dev, &json!({ "docs": { "dir": "notes", "port": 9100 } })).unwrap();
        assert_eq!((docs_dir(dev), port(&settings::load_config(dev))), (dev.join("notes"), 9100));
        assert_eq!(f.get("/plan/").status, 404, "the running site follows the setting");
        settings::save_config(dev, &json!({ "docs": { "dir": "~/x", "port": 70000 } })).unwrap();
        assert_eq!((docs_dir(dev), port(&settings::load_config(dev))), (paths::home_dir().unwrap().join("x"), DEFAULT_PORT));
    }
}
