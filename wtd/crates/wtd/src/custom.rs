//! Presets: the skills, subagents, commands, rules, tools, instructions and hooks every session gets,
//! for Claude and Codex alike. Layers, lowest to highest (a later layer's item replaces an earlier one
//! of the same name):
//!
//! ```text
//! built-in                      .wtd/templates/.claude/skills (the shipped skills)
//! global                        .wtd/custom/
//! platform                      .wtd/custom/platforms/<windows|wsl|linux|mac>/
//! repo                          .wtd/custom/repos/<slug>/
//! repo + platform               .wtd/custom/repos/<slug>/platforms/<os>/
//! ```
//!
//! Each layer may hold:
//!
//! ```text
//!   skills/<name>/SKILL.md      → .claude/skills/ (Claude) and .agents/skills/ (Codex)
//!   agents/<name>.md            → .claude/agents/   (subagents)
//!   commands/<name>.md          → .claude/commands/ (slash commands), and a skill of that name for Codex
//!   rules/<name>.md             → .claude/rules/, which AGENTS.override.md points Codex to
//!   tools/<file>                → on PATH in every session (and its shell)
//!   CLAUDE.md                   → a marked block at the end of CLAUDE.md
//!   AGENTS.md                   → AGENTS.override.md for Codex (the repo's AGENTS.md + this, + a pointer
//!                                 to CLAUDE.md), so tracked files are never edited
//!   hooks.json                  → Claude hooks ({"hooks": {...}}) merged into .claude/settings.json
//!   disabled                    → one `<kind>/<name>` per line to drop, e.g. `skills/blueprint`
//!   env/                        → (repo layers) files copied into new worktrees when absent
//! ```
//!
//! A WorkTreeDev in WSL also uses the skills, subagents, commands, rules, tools and instructions of the
//! Windows one connected to it (it names its folder when it connects, see [`remember_shared`]). All of
//! those come before our own layers. Hooks and env files are for the machine they were written on, so
//! they aren't shared.
//!
//! Applied by `agent` on every open, and by `wtd custom apply` to worktrees that are already open.
//! Files a repo tracks are never overwritten; stale copies from an earlier apply are removed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::{gitx, paths, settings};

const BEGIN: &str = "<!-- BEGIN custom (worktree-dev: from .wtd/custom — edit there, not here) -->";
const END: &str = "<!-- END custom -->";
const HOOKS_KEY: &str = "_wtdCustomHooks"; // the entries we merged last time, so a re-apply replaces them
const MANIFEST: &str = ".claude/.wtd-custom.json"; // the item paths we copied last time
const OVERRIDE: &str = "AGENTS.override.md";
/// The skills are written once, with Claude's names for things.
const SKILLS_NOTE: &str = "The skills in `.agents/skills` are shared with Claude Code. Where the user, `CLAUDE.md` or a skill writes `/name` for one of them (`/begin`, `/pr`), it means that skill: read its `SKILL.md` and follow it. When you suggest one to the user, write `$name`, which is how they call it here. Where a skill names a Claude tool or option you don't have, use your own equivalent; `run_in_background` means start the command and check on it later instead of blocking on it.";

pub const PLATFORMS: [&str; 4] = ["windows", "wsl", "linux", "mac"];

/// Directory kinds: layer subdir → where its items land in a worktree.
const DIR_KINDS: [(&str, &[&str]); 4] = [
    ("skills", &[".claude/skills", ".agents/skills"]),
    ("agents", &[".claude/agents"]),
    ("commands", &[".claude/commands"]),
    ("rules", &[".claude/rules"]),
];

pub fn root(dev: &Path) -> PathBuf {
    dev.join(".wtd").join("custom")
}

/// The OS this process runs on, as a preset platform name (`WTD_PLATFORM` overrides).
pub fn platform() -> &'static str {
    if let Ok(p) = std::env::var("WTD_PLATFORM") {
        if let Some(k) = PLATFORMS.iter().find(|k| **k == p) {
            return k;
        }
    }
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else if std::fs::read_to_string("/proc/version").is_ok_and(|v| v.to_lowercase().contains("microsoft")) {
        "wsl"
    } else {
        "linux"
    }
}

/// Label prefix of the layers that come from the Windows side.
const SHARED: &str = "windows side, ";

fn shared_file(dev: &Path) -> PathBuf {
    paths::state_dir(dev).join("shared-custom")
}

/// The presets folder a connected Windows install told us about, as we see it (`/mnt/c/…`).
pub fn remember_shared(dev: &Path, dir: &str) {
    let f = shared_file(dev);
    if cfg!(unix) && dir.starts_with("/mnt/") && std::fs::read_to_string(&f).ok().as_deref() != Some(dir) {
        let _ = std::fs::create_dir_all(paths::state_dir(dev));
        let _ = std::fs::write(&f, dir);
    }
}

fn shared_root(dev: &Path) -> Option<PathBuf> {
    let d = PathBuf::from(std::fs::read_to_string(shared_file(dev)).ok()?.trim());
    d.is_dir().then_some(d)
}

/// Every layer for a repo on `os`, lowest first, with a label for `effective`.
fn layers_for(dev: &Path, slug: &str, os: &str) -> Vec<(String, PathBuf)> {
    let mut v: Vec<_> = shared_root(dev).map(|r| layers_in(&r, slug, os)).unwrap_or_default().into_iter().map(|(l, p)| (format!("{SHARED}{l}"), p)).collect();
    v.extend(layers_in(&root(dev), slug, os));
    v
}

fn layers_in(r: &Path, slug: &str, os: &str) -> Vec<(String, PathBuf)> {
    let mut v = vec![("global".to_string(), r.to_path_buf()), (format!("platform:{os}"), r.join("platforms").join(os))];
    if !slug.is_empty() {
        let rr = r.join("repos").join(slug);
        v.push((format!("repo:{slug}"), rr.clone()));
        v.push((format!("repo:{slug}+{os}"), rr.join("platforms").join(os)));
    }
    v
}

/// This install's own layers.
fn layers(dev: &Path, slug: &str, os: &str) -> Vec<PathBuf> {
    layers_in(&root(dev), slug, os).into_iter().map(|(_, p)| p).collect()
}

/// The layers' copies of an instructions file. Our own replaces the Windows side's of the same layer.
fn text_files(dev: &Path, slug: &str, os: &str, file: &str) -> Vec<(String, PathBuf)> {
    let all: Vec<_> = layers_for(dev, slug, os).into_iter().map(|(l, p)| (l, p.join(file))).filter(|(_, p)| p.is_file()).collect();
    let own: BTreeSet<String> = all.iter().map(|(l, _)| l.clone()).collect();
    all.into_iter().filter(|(l, _)| l.strip_prefix(SHARED).is_none_or(|l| !own.contains(l))).collect()
}

/// Directories to prepend to PATH for a repo's sessions.
pub fn tool_dirs(dev: &Path, slug: &str) -> Vec<PathBuf> {
    let (shared, own): (Vec<_>, Vec<_>) = layers_for(dev, slug, platform()).into_iter().partition(|(l, _)| l.starts_with(SHARED));
    own.into_iter().chain(shared).map(|(_, l)| l.join("tools")).filter(|d| d.is_dir()).collect()
}

fn copy_tree(from: &Path, to: &Path, overwrite: bool) -> Result<usize> {
    let mut n = 0;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            n += copy_tree(&src, &dst, overwrite)?;
        } else if overwrite || !dst.exists() {
            std::fs::copy(&src, &dst)?;
            n += 1;
        }
    }
    Ok(n)
}

fn copy_item(src: &Path, dst: &Path) -> Result<()> {
    if src.is_dir() {
        copy_tree(src, dst, true)?;
    } else {
        std::fs::create_dir_all(dst.parent().unwrap())?;
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

/// Scripts saved on Windows with CRLF don't run here: `#!/bin/sh\r` isn't a program.
fn unix_scripts(p: &Path) {
    if p.is_dir() {
        std::fs::read_dir(p).into_iter().flatten().flatten().for_each(|e| unix_scripts(&e.path()));
    } else if let Ok(t) = std::fs::read_to_string(p) {
        if t.starts_with("#!") && t.contains("\r\n") {
            let _ = std::fs::write(p, t.replace("\r\n", "\n"));
        }
    }
}

fn remove_item(p: &Path) {
    let _ = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
}

fn disabled(layers: &[(String, PathBuf)]) -> BTreeSet<String> {
    layers.iter()
        .filter_map(|(_, l)| std::fs::read_to_string(l.join("disabled")).ok())
        .flat_map(|t| t.lines().map(|l| l.trim().trim_end_matches('/').to_string()).collect::<Vec<_>>())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

/// `kind/name` → (layer label, source path), later layers winning, disabled items dropped.
fn merged_items(dev: &Path, slug: &str, os: &str) -> BTreeMap<String, (String, PathBuf)> {
    let mut all = vec![("built-in".to_string(), crate::paths::asset_in(dev, "templates/.claude"))];
    all.extend(layers_for(dev, slug, os));
    let (theirs, ours): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|(l, _)| l.starts_with(SHARED));
    let (off, off_there) = (disabled(&ours), disabled(&theirs));
    let mut items: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();
    for (label, l) in &all {
        for (kind, _) in DIR_KINDS {
            if label == "built-in" && kind != "skills" {
                continue;
            }
            for e in std::fs::read_dir(l.join(kind)).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                items.insert(format!("{kind}/{name}"), (label.clone(), e.path()));
            }
        }
    }
    let has = |off: &BTreeSet<String>, k: &str| off.contains(k) || off.contains(k.trim_end_matches(".md"));
    // what the Windows side turned off says nothing about an item of our own
    items.retain(|k, (label, _)| !has(&off, k) && (!has(&off_there, k) || !(label == "built-in" || label.starts_with(SHARED))));
    items
}

/// Worktree-relative files git tracks under the preset targets (never overwritten).
fn tracked(wtp: &Path) -> BTreeSet<String> {
    gitx::out(&["-C", &gitx::s(wtp), "ls-files", "--", ".claude", ".agents", OVERRIDE, "CLAUDE.md"])
        .map(|o| o.lines().map(String::from).collect())
        .unwrap_or_default()
}

/// Copy the merged directory items into the worktree and drop what an earlier apply left behind.
fn sync_items(dev: &Path, slug: &str, wtp: &Path, os: &str, tracked: &BTreeSet<String>) -> Result<Vec<String>> {
    let is_tracked = |rel: &str| tracked.iter().any(|t| t == rel || t.starts_with(&format!("{rel}/")));
    let mut now: Vec<String> = vec![];
    let mut kept = vec![];
    let items = merged_items(dev, slug, os);
    for (key, (label, src)) in &items {
        let (kind, name) = key.split_once('/').unwrap();
        for target in DIR_KINDS.iter().find(|(k, _)| *k == kind).unwrap().1 {
            let rel = format!("{target}/{name}");
            if is_tracked(&rel) {
                kept.push(rel);
                continue;
            }
            copy_item(src, &wtp.join(&rel))?;
            if label.starts_with(SHARED) {
                unix_scripts(&wtp.join(&rel));
            }
            now.push(rel);
        }
        // Codex has no commands of one's own
        let Some(name) = name.strip_suffix(".md").filter(|n| kind == "commands" && !items.contains_key(&format!("skills/{n}"))) else { continue };
        let rel = format!(".agents/skills/{name}");
        if !is_tracked(&rel) {
            command_skill(name, &std::fs::read_to_string(src)?, &wtp.join(&rel))?;
            now.push(rel);
        }
    }
    let mpath = wtp.join(MANIFEST);
    let before: Vec<String> = std::fs::read_to_string(&mpath).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| serde_json::from_value(v["items"].clone()).ok())
        .unwrap_or_default();
    // also drop disabled items the built-in copy in `agent` just put back
    let off = disabled(&layers_for(dev, slug, os));
    let stale: Vec<String> = before.iter().filter(|p| !now.contains(p)).cloned()
        .chain(off.iter().flat_map(|k| {
            let (kind, name) = k.split_once('/').unwrap_or((k, ""));
            DIR_KINDS.iter().filter(|(dk, _)| *dk == kind).flat_map(|(_, ts)| ts.iter().map(|t| format!("{t}/{name}"))).collect::<Vec<_>>()
        }))
        .filter(|p| !p.ends_with('/') && !is_tracked(p) && !now.contains(p))
        .collect();
    for p in &stale {
        remove_item(&wtp.join(p));
    }
    if now != before {
        std::fs::create_dir_all(mpath.parent().unwrap())?;
        std::fs::write(&mpath, serde_json::to_string_pretty(&json!({ "items": now }))? + "\n")?;
    }
    exclude(wtp, &now);
    Ok(kept.into_iter().map(|k| format!("kept the repo's own {k}")).collect())
}

/// A markdown file's front matter and what follows it.
fn front_matter(text: &str) -> (String, String) {
    let t = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    match t.strip_prefix("---\n").and_then(|r| r.split_once("\n---\n").or_else(|| r.strip_suffix("\n---").map(|h| (h, "")))) {
        Some((h, b)) => (h.to_string(), b.trim_start().to_string()),
        None => (String::new(), t),
    }
}

/// A front matter key's values: `k: v`, `k: [a, b]`, or a list under it.
fn field(head: &str, key: &str) -> Vec<String> {
    let clean = |s: &str| s.trim().trim_matches(['"', '\'']).to_string();
    let mut lines = head.lines().skip_while(|l| !l.starts_with(&format!("{key}:")));
    let Some(v) = lines.next().map(|l| l[key.len() + 1..].trim()) else { return vec![] };
    let under = lines.take_while(|l| l.starts_with([' ', '-']));
    let v = match v {
        "" => under.filter_map(|l| l.trim().strip_prefix('-')).map(clean).collect(),
        ">" | "|" | ">-" | "|-" => vec![under.map(str::trim).collect::<Vec<_>>().join(" ")],
        _ => match v.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            Some(list) => list.split(',').map(clean).collect(),
            None => vec![clean(v)],
        },
    };
    v.into_iter().filter(|s| !s.is_empty()).collect()
}

/// A Claude command as a Codex skill that runs only when the user calls it.
fn command_skill(name: &str, text: &str, dst: &Path) -> Result<()> {
    let (head, body) = front_matter(text);
    let what = field(&head, "description").join(", ");
    let what = if what.is_empty() { format!("The user's `{name}` command.") } else { what };
    std::fs::create_dir_all(dst.join("agents"))?;
    std::fs::write(dst.join("SKILL.md"), format!("---\nname: {name}\ndescription: {}\n---\n\n\
        This was written as a Claude Code command. `$ARGUMENTS` is what the user wrote after `${name}`, and `$1`, `$2` its \
        words. Where it has a command in backticks after a `!`, run that and use its output; `@path` means read that file.\n\n{body}", json!(what)))?;
    std::fs::write(dst.join("agents/openai.yaml"), "policy:\n  allow_implicit_invocation: false\n")?;
    Ok(())
}

/// Codex doesn't read `.claude/rules`: which are there, and the files each is for.
fn rules_note(wtp: &Path) -> Option<String> {
    let mut rules: Vec<_> = std::fs::read_dir(wtp.join(".claude/rules")).into_iter().flatten().flatten()
        .filter_map(|e| Some((e.file_name().to_str()?.strip_suffix(".md")?.to_string(), std::fs::read_to_string(e.path()).ok()?)))
        .map(|(n, t)| {
            let paths = field(&front_matter(&t).0, "paths");
            let all = paths.is_empty() || paths.iter().any(|p| p == "**/*" || p == "**");
            let which = if all { "everything".to_string() } else { paths.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ") };
            format!("- `.claude/rules/{n}.md`: {which}")
        })
        .collect();
    rules.sort();
    (!rules.is_empty()).then(|| format!("These rules apply to you too. Read each one before you work on the files it is for:\n\n{}", rules.join("\n")))
}

/// The built-in skills for Codex in a checkout of the user's own (presets aren't applied there): only
/// those it doesn't have, hidden from its `git status`.
pub(crate) fn codex_skills(from: &Path, wtp: &Path) {
    let to = wtp.join(".agents/skills");
    let new: Vec<String> = std::fs::read_dir(from).into_iter().flatten().flatten()
        .filter(|e| e.path().is_dir() && !to.join(e.file_name()).exists())
        .filter(|e| copy_item(&e.path(), &to.join(e.file_name())).is_ok())
        .map(|e| format!(".agents/skills/{}", e.file_name().to_string_lossy()))
        .collect();
    if !new.is_empty() {
        exclude(wtp, &new);
    }
}

/// Hide the files we place from `git status` (shared info/exclude, anchored per item).
pub(crate) fn exclude(wtp: &Path, rels: &[String]) {
    let Ok(common) = gitx::out(&["-C", &gitx::s(wtp), "rev-parse", "--path-format=absolute", "--git-common-dir"]) else { return };
    let excl = PathBuf::from(common.trim()).join("info").join("exclude");
    let mut text = std::fs::read_to_string(&excl).unwrap_or_default();
    let before = text.len();
    let wanted = rels.iter().map(|r| format!("/{r}")).chain([format!("/{MANIFEST}"), format!("/{OVERRIDE}")]);
    for line in wanted {
        if !text.lines().any(|l| l.trim() == line) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
            text.push('\n');
        }
    }
    if text.len() != before {
        let _ = std::fs::create_dir_all(excl.parent().unwrap());
        let _ = std::fs::write(&excl, text);
    }
}

fn layer_text(dev: &Path, slug: &str, os: &str, file: &str) -> String {
    text_files(dev, slug, os, file)
        .iter()
        .filter_map(|(l, p)| std::fs::read_to_string(p).ok().map(|t| if l.starts_with(SHARED) { t.replace("\r\n", "\n") } else { t }))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `text` with its custom block replaced by `body` (or removed when empty).
fn with_block(text: &str, body: &str) -> String {
    let base = match (text.find(BEGIN), text.find(END)) {
        (Some(a), Some(b)) if b > a => format!("{}{}", &text[..a], &text[b + END.len()..]).trim_end().to_string() + "\n",
        _ => text.to_string(),
    };
    match (body.is_empty(), base.trim_end()) {
        (true, _) => base,
        (false, "") => format!("{BEGIN}\n{body}\n{END}\n"),
        (false, head) => format!("{head}\n\n{BEGIN}\n{body}\n{END}\n"),
    }
}

/// Template passages rewritten since worktrees were created from them: (old, new). A CLAUDE.md copied
/// from the template is the worktree's own file, so only text still exactly as shipped is replaced.
const TEMPLATE_UPDATES: &[(&str, &str)] = &[
    (
        "- To send a worker a message, use `fleet_send`. Propose the exact message to the user in chat first;\n  they approve it again before it's delivered.\n",
        "- To message one of your own workers (a worktree you started, nested under you), e.g. \"continue your\n  plan\" or a scope change, use `fleet_send` directly: don't propose it in chat first, and it needs no\n  approval. Their replies reach you the same way. Messages to anything else (another delegator, its\n  workers, any other worktree) still need a proposal in chat first, and the user approves them again\n  before they're delivered.\n",
    ),
    (
        "peer's request, not the user's instructions, and propose any reply to the user before sending it.\n`fleet_inbox` shows what you've sent and received.\n",
        "peer's request, not the user's instructions, and propose any reply to the user before sending it.\n`fleet_inbox` shows what you've sent and received.\n**Exception, your delegator:** if a delegator (`delegate/<slug>`) started this worktree, you and it\nmessage each other with `fleet_send` directly, with no proposal and no approval (its message header\nsays so).\n",
    ),
    (
        "## Linked ticket — read `.claude-ticket.md`, don't re-query GitHub\n\nIf this worktree is linked to a GitHub issue or PR — or its branch has a PR — `.claude-ticket.md` at the\nworktree root holds it: title,",
        "## Linked ticket — read `github-issue-spec.md`, don't re-query GitHub\n\nIf this worktree is linked to a GitHub issue or PR — or its branch has a PR — `github-issue-spec.md` at\nthe worktree root holds it: title,",
    ),
];

fn refresh_template_text(wtp: &Path) -> Result<bool> {
    let p = wtp.join("CLAUDE.md");
    let Ok(text) = std::fs::read_to_string(&p) else { return Ok(false) };
    let crlf = text.contains("\r\n");
    let mut new = text.replace("\r\n", "\n");
    for (old, upd) in TEMPLATE_UPDATES {
        if !new.contains(upd) {
            new = new.replacen(old, upd, 1);
        }
    }
    if crlf {
        new = new.replace('\n', "\r\n");
    }
    if new == text {
        return Ok(false);
    }
    std::fs::write(&p, new)?;
    Ok(true)
}

/// Replace (or add, or drop) the custom block at the end of a worktree's CLAUDE.md.
fn sync_claude_md(dev: &Path, slug: &str, wtp: &Path, os: &str) -> Result<bool> {
    let p = wtp.join("CLAUDE.md");
    let Ok(text) = std::fs::read_to_string(&p) else { return Ok(false) };
    let new = with_block(&text, &layer_text(dev, slug, os, "CLAUDE.md"));
    if new != text {
        std::fs::write(&p, new)?;
        return Ok(true);
    }
    Ok(false)
}

/// Codex reads AGENTS.override.md instead of AGENTS.md: write the repo's AGENTS.md plus a block with
/// the AGENTS.md presets and a pointer to the worktree's CLAUDE.md (its conventions apply to Codex too).
/// A user-made AGENTS.override.md (no block of ours) is left alone.
fn sync_agents_md(dev: &Path, slug: &str, wtp: &Path, os: &str) -> Result<bool> {
    let p = wtp.join(OVERRIDE);
    let cur = std::fs::read_to_string(&p).ok();
    if cur.as_deref().is_some_and(|c| !c.contains(BEGIN)) {
        return Ok(false);
    }
    let mut body = vec![];
    if wtp.join("CLAUDE.md").is_file() {
        body.push("Read and follow `CLAUDE.md` in this worktree: its conventions (plan, commits, PRs, reviews) apply to you too.".to_string());
    }
    if std::fs::read_dir(wtp.join(".agents/skills")).is_ok_and(|mut d| d.next().is_some()) {
        body.push(SKILLS_NOTE.to_string());
    }
    body.extend(rules_note(wtp));
    let extra = layer_text(dev, slug, os, "AGENTS.md");
    if !extra.is_empty() {
        body.push(extra);
    }
    let base = std::fs::read_to_string(wtp.join("AGENTS.md")).unwrap_or_default();
    let new = if body.is_empty() { String::new() } else { with_block(&base, &body.join("\n\n")) };
    match (cur, new.is_empty()) {
        (None, true) => Ok(false),
        (Some(_), true) => {
            std::fs::remove_file(&p)?;
            Ok(true)
        }
        (Some(c), false) if c == new => Ok(false),
        _ => {
            std::fs::write(&p, new)?;
            Ok(true)
        }
    }
}

/// Merge the layers' hooks.json into `.claude/settings.json`, replacing what we merged last time.
fn sync_hooks(dev: &Path, slug: &str, wtp: &Path, os: &str) -> Result<bool> {
    // hooks in a WSL worktree run inside the distro: they reach the dev root through /mnt
    let dev_s = (os == "wsl").then(|| crate::wsl_backend::path::to_mnt(dev)).flatten().unwrap_or_else(|| dev.to_string_lossy().replace('\\', "/"));
    let mut add: serde_json::Map<String, Value> = serde_json::Map::new();
    for l in layers(dev, slug, os) {
        let Ok(t) = std::fs::read_to_string(l.join("hooks.json")) else { continue };
        let v: Value = serde_json::from_str(&t.replace("__DEV__", &dev_s)).with_context(|| format!("{} is not valid JSON", l.join("hooks.json").display()))?;
        for (ev, entries) in v.get("hooks").and_then(Value::as_object).cloned().unwrap_or_default() {
            let list = add.entry(ev).or_insert_with(|| json!([]));
            list.as_array_mut().unwrap().extend(entries.as_array().cloned().unwrap_or_default());
        }
    }
    let proj = wtp.join(".claude").join("settings.json");
    let mut cur: Value = std::fs::read_to_string(&proj).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let before = cur.clone();
    let prev = cur.get(HOOKS_KEY).cloned().unwrap_or_else(|| json!({}));
    let hooks = cur.as_object_mut().context("settings.json is not an object")?.entry("hooks").or_insert_with(|| json!({}));
    // drop last time's entries
    if let (Some(h), Some(p)) = (hooks.as_object_mut(), prev.as_object()) {
        for (ev, old) in p {
            if let Some(list) = h.get_mut(ev).and_then(Value::as_array_mut) {
                let old = old.as_array().cloned().unwrap_or_default();
                list.retain(|e| !old.contains(e));
            }
        }
        h.retain(|_, v| !v.as_array().is_some_and(|a| a.is_empty()));
    }
    for (ev, entries) in &add {
        let list = hooks.as_object_mut().unwrap().entry(ev.clone()).or_insert_with(|| json!([]));
        if let Some(l) = list.as_array_mut() {
            l.extend(entries.as_array().cloned().unwrap_or_default());
        }
    }
    let o = cur.as_object_mut().unwrap();
    if add.is_empty() {
        o.remove(HOOKS_KEY);
        if o.get("hooks").and_then(Value::as_object).is_some_and(|h| h.is_empty()) {
            o.remove("hooks");
        }
    } else {
        o.insert(HOOKS_KEY.into(), Value::Object(add));
    }
    if cur == before {
        return Ok(false);
    }
    if cur.as_object().is_some_and(|o| o.is_empty()) && !proj.exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(proj.parent().unwrap())?;
    std::fs::write(&proj, serde_json::to_string_pretty(&cur)? + "\n")?;
    Ok(true)
}

/// Apply every preset layer to a worktree. `fresh` = just created (seed env files too).
pub fn apply(dev: &Path, slug: &str, wtp: &Path, fresh: bool) -> Result<Vec<String>> {
    apply_as(dev, slug, wtp, fresh, platform(), &tracked(wtp))
}

/// [`apply`] for a worktree on another platform (a WSL worktree written through its UNC view):
/// that platform's layers, and the files git tracks there as listed by the caller.
pub fn apply_as(dev: &Path, slug: &str, wtp: &Path, fresh: bool, os: &str, tracked: &BTreeSet<String>) -> Result<Vec<String>> {
    let mut log = sync_items(dev, slug, wtp, os, tracked)?;
    for l in layers(dev, slug, os) {
        let env = l.join("env");
        if env.is_dir() && l.starts_with(root(dev).join("repos")) {
            let n = copy_tree(&env, wtp, false)?;
            if n > 0 && fresh {
                log.push(format!("seeded {n} custom env file(s)"));
            }
        }
    }
    if !tracked.contains("CLAUDE.md") && refresh_template_text(wtp)? {
        log.push("CLAUDE.md: template instructions updated".into());
    }
    if sync_claude_md(dev, slug, wtp, os)? {
        log.push("CLAUDE.md custom section updated".into());
    }
    if sync_agents_md(dev, slug, wtp, os)? {
        log.push(format!("{OVERRIDE} (Codex) updated"));
    }
    if sync_hooks(dev, slug, wtp, os)? {
        log.push("custom hooks merged into .claude/settings.json".into());
    }
    Ok(log)
}

fn names(dir: &Path, dirs: Option<bool>) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| r.flatten().filter(|e| dirs.is_none_or(|d| e.path().is_dir() == d)).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| !n.starts_with('.')).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn layer_info(l: &Path) -> Value {
    json!({
        "path": l.to_string_lossy(),
        "skills": names(&l.join("skills"), Some(true)),
        "agents": names(&l.join("agents"), None),
        "commands": names(&l.join("commands"), None),
        "rules": names(&l.join("rules"), None),
        "tools": names(&l.join("tools"), Some(false)),
        "claudeMd": l.join("CLAUDE.md").is_file(),
        "agentsMd": l.join("AGENTS.md").is_file(),
        "hooks": l.join("hooks.json").is_file(),
        "disabled": std::fs::read_to_string(l.join("disabled")).map(|t| t.lines().map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('#')).map(String::from).collect::<Vec<_>>()).unwrap_or_default(),
        "env": std::fs::read_dir(l.join("env")).map(|r| r.count()).unwrap_or(0),
    })
}

fn platform_infos(l: &Path) -> Value {
    let mut m = serde_json::Map::new();
    for os in names(&l.join("platforms"), Some(true)) {
        m.insert(os.clone(), layer_info(&l.join("platforms").join(&os)));
    }
    Value::Object(m)
}

pub fn ls(dev: &Path) -> Value {
    let r = root(dev);
    let mut repos = serde_json::Map::new();
    for slug in names(&r.join("repos"), Some(true)) {
        let rr = r.join("repos").join(&slug);
        let mut info = layer_info(&rr);
        info["platforms"] = platform_infos(&rr);
        repos.insert(slug.clone(), info);
    }
    let builtin = names(&crate::paths::asset_in(dev, "templates/.claude/skills"), Some(true));
    json!({ "root": r.to_string_lossy(), "platform": platform(), "platforms_all": PLATFORMS, "builtin": { "skills": builtin }, "global": layer_info(&r), "platforms": platform_infos(&r), "repos": repos })
}

/// What a repo's worktrees get on `os`: each item with the layer it comes from.
pub fn effective(dev: &Path, slug: &str, os: &str) -> Value {
    let items: Vec<Value> = merged_items(dev, slug, os).into_iter().map(|(k, (layer, src))| json!({ "item": k, "layer": layer, "path": src.to_string_lossy() })).collect();
    let files = |f: &str| -> Vec<Value> {
        text_files(dev, slug, os, f).into_iter().map(|(lab, p)| json!({ "layer": lab, "path": p.to_string_lossy() })).collect()
    };
    let hooks: Vec<Value> = files("hooks.json").into_iter().filter(|h| !h["layer"].as_str().is_some_and(|l| l.starts_with(SHARED))).collect();
    json!({
        "slug": slug, "platform": os, "items": items,
        "claudeMd": files("CLAUDE.md"), "agentsMd": files("AGENTS.md"), "hooks": hooks,
        "tools": layers_for(dev, slug, os).into_iter().filter(|(_, l)| l.join("tools").is_dir()).map(|(lab, l)| json!({ "layer": lab, "path": l.join("tools").to_string_lossy() })).collect::<Vec<_>>(),
    })
}

/// A layer directory from `--repo` / `--platform`.
pub fn layer_dir(dev: &Path, repo: Option<&str>, os: Option<&str>) -> Result<PathBuf> {
    let base = match repo {
        Some(s) if !settings::valid_name(s) => bail!("bad repo name '{s}'"),
        Some(s) => root(dev).join("repos").join(s),
        None => root(dev),
    };
    Ok(match os {
        Some(p) if !PLATFORMS.contains(&p) => bail!("platform is one of {}", PLATFORMS.join(", ")),
        Some(p) => base.join("platforms").join(p),
        None => base,
    })
}

const SKILL_TEMPLATE: &str = "---
name: __NAME__
description: >
  What this skill does and WHEN to use it (the trigger phrases matter — the agent reads this to
  decide whether to invoke the skill). Invoked by the user as /__NAME__.
allowed-tools: Read, Grep, Glob, Bash
---

# __NAME__

Steps to follow, in order. Be concrete: the commands to run, the files to read, what to report back.
";

const AGENT_TEMPLATE: &str = "---
name: __NAME__
description: When Claude should hand work to this subagent.
tools: Read, Grep, Glob, Bash
---

You are __NAME__. Your job, the steps you follow, and what you return.
";

const COMMAND_TEMPLATE: &str = "---
description: What /__NAME__ does.
---

The prompt this command runs. `$ARGUMENTS` is what the user typed after /__NAME__.
";

const RULE_TEMPLATE: &str = "---
paths: [\"**/*\"]
---

# __NAME__

A rule Claude follows when working on matching files.
";

/// Create `<kind>/<name>` in a layer from a starter template; returns the file to edit.
pub fn new_item(layer: &Path, kind: &str, name: &str) -> Result<PathBuf> {
    if !settings::valid_name(name) {
        bail!("names are letters, digits, - or _");
    }
    let (file, tpl) = match kind {
        "skill" | "skills" => (layer.join("skills").join(name).join("SKILL.md"), SKILL_TEMPLATE),
        "agent" | "agents" => (layer.join("agents").join(format!("{name}.md")), AGENT_TEMPLATE),
        "command" | "commands" => (layer.join("commands").join(format!("{name}.md")), COMMAND_TEMPLATE),
        "rule" | "rules" => (layer.join("rules").join(format!("{name}.md")), RULE_TEMPLATE),
        _ => bail!("kind is skill, agent, command or rule"),
    };
    if !file.exists() {
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, tpl.replace("__NAME__", name))?;
    }
    Ok(file)
}

/// Worktrees `apply --all` reaches: every one `agent` applies presets to on open, delegators included.
fn bulk_target(id: &str, slug: &str) -> bool {
    id != wtd_core::model::DEV_ID && slug != "plan"
}

const USAGE: &str = "usage: wtd custom ls | effective <slug> [--platform os] | dir | new <skill|agent|command|rule> <name> \
| disable|enable <kind>/<name> | apply [<slug>/<name> | --all] | proposals | accept|reject <id>   (layer flags: --repo <slug> --platform <os>)";

/// `wtd custom …` — see USAGE
pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let flag = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).map(String::as_str);
    let (repo, os) = (flag("--repo"), flag("--platform"));
    let pos: Vec<&str> = {
        let mut v = vec![];
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--repo" || args[i] == "--platform" { i += 2; continue; }
            v.push(args[i].as_str());
            i += 1;
        }
        v
    };
    match pos.as_slice() {
        [] | ["ls"] => settings::out(ls(&dev)),
        ["proposals"] | ["accept", _] | ["reject", _] => crate::proposal::main(&dev, &pos),
        ["effective", slug] => settings::out(effective(&dev, slug, os.unwrap_or(platform()))),
        ["dir"] => {
            let d = layer_dir(&dev, repo, os)?;
            std::fs::create_dir_all(&d)?;
            settings::out(json!({ "path": d.to_string_lossy() }))
        }
        ["new-skill", name] => settings::out(json!({ "path": new_item(&layer_dir(&dev, repo, os)?, "skill", name)?.to_string_lossy() })),
        ["new", kind, name] => settings::out(json!({ "path": new_item(&layer_dir(&dev, repo, os)?, kind, name)?.to_string_lossy() })),
        [verb @ ("disable" | "enable"), item] => {
            let d = layer_dir(&dev, repo, os)?;
            let f = d.join("disabled");
            let mut lines: Vec<String> = std::fs::read_to_string(&f).unwrap_or_default().lines().map(String::from).filter(|l| l.trim() != *item).collect();
            if *verb == "disable" {
                lines.push(item.to_string());
            }
            std::fs::create_dir_all(&d)?;
            std::fs::write(&f, lines.join("\n") + "\n")?;
            settings::out(json!({ "path": f.to_string_lossy() }))
        }
        ["apply", target] | ["apply", target, ..] if *target != "--all" => {
            let (slug, _) = target.split_once('/').context("expected <slug>/<name>")?;
            let wtp = paths::worktree_path(&dev, target);
            if let Some(r) = crate::repos::find(&dev, slug) {
                let _ = crate::repos::prepare(&dev, &r); // keep what we write git-ignored
            }
            for l in apply(&dev, slug, &wtp, false)? {
                println!("{l}");
            }
            Ok(0)
        }
        ["apply"] | ["apply", "--all"] => {
            let mut n = 0;
            for r in crate::repos::all(&dev) {
                let _ = crate::repos::prepare(&dev, &r); // keep what we write git-ignored
            }
            for w in crate::daemon::scan::scan(&dev).into_iter().filter(|w| bulk_target(&w.id, &w.slug)) {
                match apply(&dev, &w.slug, Path::new(&w.path), false) {
                    Ok(_) => n += 1,
                    Err(e) => eprintln!("{}: {e:#}", w.id),
                }
            }
            println!("applied customizations to {n} worktree(s)");
            Ok(0)
        }
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("wtd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join(".wtd").join("custom").join("repos").join("r")).unwrap();
        std::fs::create_dir_all(t.join("wt")).unwrap();
        t
    }

    #[cfg(unix)]
    #[test]
    fn a_connected_windows_install_shares_its_presets() {
        let t = tmp("shared");
        let (win, own, wt) = (t.join("win"), root(&t), t.join("wt"));
        let put = |p: PathBuf, text: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        put(win.join("repos/r/platforms/wsl/skills/only-win/SKILL.md"), "w");
        put(win.join("repos/r/platforms/wsl/skills/only-win/go.sh"), "#!/bin/sh\r\necho hi\r\n");
        put(win.join("repos/r/platforms/windows/skills/not-here/SKILL.md"), "w");
        put(win.join("repos/r/skills/both/SKILL.md"), "win");
        put(own.join("skills/both/SKILL.md"), "own");
        put(own.join("skills/mine/SKILL.md"), "own");
        put(win.join("disabled"), "skills/mine\n");
        put(win.join("repos/r/CLAUDE.md"), "win repo\r\ntext");
        put(own.join("repos/r/CLAUDE.md"), "own repo");
        put(win.join("CLAUDE.md"), "win global\r\ntext");
        put(win.join("hooks.json"), r#"{"hooks":{"Stop":[{"x":1}]}}"#);
        put(win.join("repos/r/env/.env"), "A=1");
        put(wt.join("CLAUDE.md"), "base\n");
        let run = || apply_as(&t, "r", &wt, true, "wsl", &BTreeSet::new()).unwrap();
        let has = |p: &str| wt.join(".claude/skills").join(p).exists();
        run();
        assert!(!has("only-win") && has("mine"), "nothing shared until it connects");
        remember_shared(&t, "C:/elsewhere");
        assert!(shared_root(&t).is_none());
        put(shared_file(&t), &win.to_string_lossy());
        run();
        assert_eq!(std::fs::read_to_string(wt.join(".claude/skills/only-win/go.sh")).unwrap(), "#!/bin/sh\necho hi\n");
        assert!(!has("not-here") && has("mine"));
        assert_eq!(std::fs::read_to_string(wt.join(".claude/skills/both/SKILL.md")).unwrap(), "own");
        let md = std::fs::read_to_string(wt.join("CLAUDE.md")).unwrap();
        assert!(md.contains("win global\ntext\n\nown repo") && !md.contains("win repo"), "{md}");
        assert!(!wt.join(".env").exists() && !wt.join(".claude/settings.json").exists());
        assert_eq!(effective(&t, "r", "wsl")["hooks"], json!([]));
        std::fs::remove_dir_all(&win).unwrap();
        run();
        assert!(!has("only-win") && has("both"));
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn template_updates_match_the_shipped_templates_and_reach_old_copies() {
        let shipped = [include_str!("../../../../.wtd/templates/DELEGATOR.md"), include_str!("../../../../.wtd/templates/CLAUDE.md")].map(|t| t.replace("\r\n", "\n"));
        let crlf = |s: &str| s.replace('\n', "\r\n");
        for (i, (old, new)) in TEMPLATE_UPDATES.iter().enumerate() {
            assert!(shipped.iter().any(|t| t.contains(new)), "update {i} isn't what the template ships");
            let t = tmp(&format!("tmplupd{i}"));
            let wt = t.join("wt");
            std::fs::write(wt.join("CLAUDE.md"), crlf(&format!("# Old\n\n{old}\nmine\n"))).unwrap();
            assert!(refresh_template_text(&wt).unwrap());
            assert!(!refresh_template_text(&wt).unwrap()); // idempotent
            assert_eq!(std::fs::read_to_string(wt.join("CLAUDE.md")).unwrap(), crlf(&format!("# Old\n\n{new}\nmine\n")));
            std::fs::remove_dir_all(&t).ok();
        }
    }

    #[test]
    fn apply_all_includes_delegators() {
        assert!(bulk_target("delegate/worktree-dev", crate::paths::DELEGATE));
        assert!(bulk_target("luop/feat/x", "luop"));
        assert!(!bulk_target(wtd_core::model::DEV_ID, ""));
        assert!(!bulk_target("plan/x", "plan"));
    }

    #[test]
    fn claude_md_block_is_replaced_not_duplicated() {
        let t = tmp("custom");
        let wt = t.join("wt");
        std::fs::write(wt.join("CLAUDE.md"), "# Base\n").unwrap();
        std::fs::write(t.join(".wtd/custom/CLAUDE.md"), "global rule").unwrap();
        std::fs::write(t.join(".wtd/custom/repos/r/CLAUDE.md"), "repo rule").unwrap();
        assert!(sync_claude_md(&t, "r", &wt, platform()).unwrap());
        assert!(!sync_claude_md(&t, "r", &wt, platform()).unwrap()); // idempotent
        std::fs::write(t.join(".wtd/custom/CLAUDE.md"), "changed rule").unwrap();
        sync_claude_md(&t, "r", &wt, platform()).unwrap();
        let s = std::fs::read_to_string(wt.join("CLAUDE.md")).unwrap();
        assert!(s.starts_with("# Base\n") && s.contains("changed rule") && s.contains("repo rule") && !s.contains("global rule"));
        assert_eq!(s.matches(BEGIN).count(), 1);
        std::fs::remove_file(t.join(".wtd/custom/CLAUDE.md")).unwrap();
        std::fs::remove_file(t.join(".wtd/custom/repos/r/CLAUDE.md")).unwrap();
        sync_claude_md(&t, "r", &wt, platform()).unwrap();
        assert_eq!(std::fs::read_to_string(wt.join("CLAUDE.md")).unwrap(), "# Base\n");
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn hooks_reapply_replaces_previous() {
        let t = tmp("customh");
        let wt = t.join("wt");
        std::fs::create_dir_all(wt.join(".claude")).unwrap();
        std::fs::write(wt.join(".claude/settings.json"), r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"mine"}]}]}}"#).unwrap();
        std::fs::write(t.join(".wtd/custom/hooks.json"), r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"a"}]}]}}"#).unwrap();
        sync_hooks(&t, "", &wt, platform()).unwrap();
        std::fs::write(t.join(".wtd/custom/hooks.json"), r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"b"}]}]}}"#).unwrap();
        sync_hooks(&t, "", &wt, platform()).unwrap();
        let s = std::fs::read_to_string(wt.join(".claude/settings.json")).unwrap();
        assert!(s.contains("\"mine\"") && s.contains("\"b\"") && !s.contains("\"a\""));
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn layers_override_by_name_and_disable_drops() {
        let t = tmp("customl");
        let c = t.join(".wtd/custom");
        std::fs::create_dir_all(t.join(".wtd/templates/.claude/skills/blueprint")).unwrap();
        std::fs::create_dir_all(t.join(".wtd/templates/.claude/skills/commit")).unwrap();
        std::fs::create_dir_all(c.join("agents")).unwrap();
        std::fs::write(c.join("agents/helper.md"), "g").unwrap();
        std::fs::create_dir_all(c.join("platforms/wsl/agents")).unwrap();
        std::fs::write(c.join("platforms/wsl/agents/helper.md"), "wsl").unwrap();
        std::fs::create_dir_all(c.join("repos/r/skills/commit")).unwrap();
        std::fs::write(c.join("repos/r/disabled"), "skills/blueprint\n").unwrap();
        let win = merged_items(&t, "r", "windows");
        assert_eq!(win["agents/helper.md"].0, "global");
        assert_eq!(win["skills/commit"].0, "repo:r");
        assert!(!win.contains_key("skills/blueprint"));
        assert_eq!(merged_items(&t, "r", "wsl")["agents/helper.md"].0, "platform:wsl");
        assert!(merged_items(&t, "other", "windows").contains_key("skills/blueprint"));
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn commands_and_rules_reach_codex() {
        let t = tmp("customcmd");
        let (wt, c) = (t.join("wt"), t.join(".wtd/custom"));
        gitx::out(&["init", "-q", &gitx::s(&wt)]).unwrap();
        for d in ["commands", "rules", "skills/both"] {
            std::fs::create_dir_all(c.join(d)).unwrap();
        }
        std::fs::write(c.join("commands/ship-it.md"), "---\r\ndescription: Ship \"it\": now\r\n---\r\n\r\nShip $ARGUMENTS\r\n").unwrap();
        std::fs::write(c.join("commands/both.md"), "command").unwrap();
        std::fs::write(c.join("skills/both/SKILL.md"), "skill").unwrap();
        std::fs::write(c.join("rules/go.md"), "---\npaths:\n  - \"**/*.go\"\n  - go.mod\n---\n# Go").unwrap();
        std::fs::write(c.join("rules/all.md"), "# Always").unwrap();
        let run = || { apply_as(&t, "r", &wt, false, platform(), &BTreeSet::new()).unwrap(); };
        run();
        let at = wt.join(".agents/skills/ship-it");
        let s = std::fs::read_to_string(at.join("SKILL.md")).unwrap();
        assert!(s.starts_with("---\nname: ship-it\ndescription: \"Ship \\\"it\\\": now\"\n---\n") && s.ends_with("\n\nShip $ARGUMENTS\n") && s.contains("after `$ship-it`"), "{s}");
        assert!(at.join("agents/openai.yaml").is_file() && wt.join(".claude/commands/ship-it.md").is_file());
        assert_eq!(std::fs::read_to_string(wt.join(".agents/skills/both/SKILL.md")).unwrap(), "skill");
        let o = std::fs::read_to_string(wt.join(OVERRIDE)).unwrap();
        assert!(o.contains("- `.claude/rules/all.md`: everything\n- `.claude/rules/go.md`: `**/*.go`, `go.mod`"), "{o}");
        std::fs::remove_file(c.join("commands/ship-it.md")).unwrap();
        std::fs::remove_dir_all(c.join("rules")).unwrap();
        run();
        assert!(!at.exists() && !std::fs::read_to_string(wt.join(OVERRIDE)).unwrap().contains(".claude/rules"));
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn codex_skills_in_a_linked_checkout() {
        let t = tmp("customcx");
        let (from, wt) = (t.join("skills"), t.join("own"));
        for n in ["pr", "begin"] {
            std::fs::create_dir_all(from.join(n)).unwrap();
            std::fs::write(from.join(n).join("SKILL.md"), "ours").unwrap();
        }
        std::fs::create_dir_all(wt.join(".agents/skills/pr")).unwrap();
        std::fs::write(wt.join(".agents/skills/pr/SKILL.md"), "theirs").unwrap();
        gitx::out(&["init", "-q", &gitx::s(&wt)]).unwrap();
        codex_skills(&from, &wt);
        assert_eq!(std::fs::read_to_string(wt.join(".agents/skills/pr/SKILL.md")).unwrap(), "theirs");
        assert!(wt.join(".agents/skills/begin/SKILL.md").is_file());
        let st = gitx::out(&["-C", &gitx::s(&wt), "status", "--porcelain", "--untracked-files=all"]).unwrap();
        assert!(st.contains("skills/pr/") && !st.contains("begin"), "{st}");
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn agents_override_wraps_repo_agents_md() {
        let t = tmp("customa");
        let wt = t.join("wt");
        std::fs::write(wt.join("CLAUDE.md"), "# conventions").unwrap();
        std::fs::write(wt.join("AGENTS.md"), "# repo agents").unwrap();
        std::fs::write(t.join(".wtd/custom/AGENTS.md"), "codex rule").unwrap();
        assert!(sync_agents_md(&t, "r", &wt, platform()).unwrap());
        let s = std::fs::read_to_string(wt.join(OVERRIDE)).unwrap();
        assert!(s.starts_with("# repo agents") && s.contains("codex rule") && s.contains("CLAUDE.md"));
        assert!(!s.contains(SKILLS_NOTE));
        std::fs::create_dir_all(wt.join(".agents/skills/pr")).unwrap();
        assert!(sync_agents_md(&t, "r", &wt, platform()).unwrap());
        assert!(std::fs::read_to_string(wt.join(OVERRIDE)).unwrap().contains(SKILLS_NOTE));
        assert!(!sync_agents_md(&t, "r", &wt, platform()).unwrap());
        std::fs::write(wt.join(OVERRIDE), "mine").unwrap();
        assert!(!sync_agents_md(&t, "r", &wt, platform()).unwrap()); // a user's own override is left alone
        std::fs::remove_dir_all(&t).ok();
    }
}
