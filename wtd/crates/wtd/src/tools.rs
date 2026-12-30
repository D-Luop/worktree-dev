//! Smaller commands ported from bash: `ask`, `preview`, `ship`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use crate::{gitx, paths};

// --- ask: grounded per-repo expert ------------------------------------------------------------------

pub fn ask_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let Some(token) = args.first() else {
        println!("usage: ask <slug>[@<branch>] [question]   (no question = interactive expert session)");
        return Ok(1);
    };
    let (slug, branch) = gitx::parse_ref_token(&dev, token);
    eprintln!("preparing a read-only checkout of {slug}@{branch} …");
    let r = gitx::ensure_ref(&dev, &slug, &branch)?;
    let base = format!(
        "You are the expert on the '{slug}' repository, checked out READ-ONLY at: {} (branch {branch}). Answer strictly from that checkout's real code and docs — read them first, cite file:line, verify before you finalize, and never guess. If you can't confirm something, say so.",
        r.display()
    );
    let claude = crate::run::command_for("claude");
    let mut c = Command::new(&claude.0);
    let cfg = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).map_or_else(|| paths::home_dir().map(|h| h.join(".claude")), Ok)?;
    c.args(&claude.1).args(crate::isolated::claude_args(&dev, &cfg)?);
    c.current_dir(dev.join(".wtd").join("expert"));
    let question = args[1..].join(" ");
    if question.trim().is_empty() {
        c.arg(format!("{base}\n\nAsk me anything about this repo — I'll ground every answer in it."));
    } else {
        c.args(["-p", &format!("{base}\n\nQuestion: {question}"), "--permission-mode", "acceptEdits"]);
    }
    c.args(["--agent", "expert", "--model", "opus", "--add-dir"]).arg(&r).args(["--allowedTools", "Read", "Grep", "Glob", "Bash", "--disallowedTools", "Write(**)", "Edit(**)"]);
    let st = c.status().context("starting claude")?;
    Ok(st.code().unwrap_or(1))
}

// --- preview: stage an HTML mockup as a tab of the Changes panel (markdown needs no staging: .claude/previews/*.md)

pub fn preview_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let Some(src) = args.first() else { bail!("usage: preview <file.html> [label]") };
    let src = paths::normalize(src);
    if !src.is_file() {
        bail!("no such file: {}", src.display());
    }
    if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
        bail!("markdown isn't staged: write it to .claude/previews/<name>.md in the worktree and it shows as a tab");
    }
    let label = args.get(1).cloned().unwrap_or_else(|| src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
    let label: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect();
    let label = if label.is_empty() { "preview".to_string() } else { label };
    if label == "plan" {
        bail!("the Plan tab shows .claude/plans/active-plan.md; pick another label");
    }
    let cwd = std::env::current_dir()?;
    let r = paths::resolve_worktree(&dev, &cwd).filter(|r| r.id != wtd_core::model::DEV_ID).context("not inside a worktree")?;
    let dest = r.id.split('/').fold(paths::state_dir(&dev).join("previews"), |p, c| p.join(c)).join(format!("{label}.html"));
    std::fs::create_dir_all(dest.parent().unwrap())?;
    std::fs::copy(&src, &dest)?;
    println!("preview '{label}' staged for {} → click 🖼 on its roster row (the Changes panel's '{label}' tab)", r.id);
    Ok(0)
}

// --- ship: package the engine for a teammate (no worktrees, clones, state or secrets) -------------

pub(crate) fn copy_filtered(src: &Path, dst: &Path, skip: &dyn Fn(&Path) -> bool) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)?.flatten() {
        let p = e.path();
        if skip(&p) {
            continue;
        }
        let to = dst.join(e.file_name());
        if p.is_dir() {
            copy_filtered(&p, &to, skip)?;
        } else {
            std::fs::copy(&p, &to)?;
        }
    }
    Ok(())
}

pub fn ship_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let home = paths::home_dir()?;
    let out = args.first().map(|a| paths::normalize(a)).unwrap_or_else(|| home.join(format!("worktree-dev-{}.tgz", crate::review::local_stamp("%Y%m%d"))));
    let stage_root = std::env::temp_dir().join(format!("wtd-ship-{}", std::process::id()));
    let stage = stage_root.join("worktree-dev");
    let _ = crate::settings::remove_tree(&stage_root);
    let newest_vsix = std::fs::read_dir(dev.join(".wtd/templates/vscode-claude-status")).ok()
        .and_then(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".vsix")).max());
    let skip = |p: &Path| -> bool {
        let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let s = p.to_string_lossy().replace('\\', "/");
        s.ends_with("/.wtd/env") || s.ends_with("/.wtd/state") || s.ends_with("/.wtd/bin") || s.ends_with("/wtd/target") || s.contains("/.wtd/reviews/.scratch")
            || n.ends_with(".bak") || n == ".env" || n.ends_with(".env") || n == "config.json" && s.contains("/.wtd/")
            || (n.ends_with(".vsix") && Some(&n) != newest_vsix.as_ref())
    };
    // docs/ also holds the user's own documents (`wtd docs`): only the design notes are ours
    for part in [".wtd", "wtd", ".vscode", "docs/design"] {
        if dev.join(part).is_dir() {
            copy_filtered(&dev.join(part), &stage.join(part), &skip)?;
        }
    }
    for f in ["Makefile", "README.md", "LICENSE", ".gitignore", ".gitattributes"] {
        if dev.join(f).is_file() {
            std::fs::copy(dev.join(f), stage.join(f))?;
        }
    }
    // never ship credentials
    let mut hits = vec![];
    fn scan(p: &Path, hits: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                let q = e.path();
                if q.is_dir() {
                    scan(&q, hits);
                } else if let Ok(t) = std::fs::read_to_string(&q) {
                    let re = ["PASSWORD=", "SECRET=", "_PW=", "API_KEY=", "API-KEY=", "TOKEN="];
                    if re.iter().any(|k| t.contains(k)) && !q.ends_with("tools.rs") && !q.ends_with("ship.sh") {
                        hits.push(q);
                    }
                }
            }
        }
    }
    scan(&stage, &mut hits);
    if !hits.is_empty() {
        let _ = crate::settings::remove_tree(&stage_root);
        bail!("ABORT: possible credentials in the package:\n  {}", hits.iter().map(|h| h.display().to_string()).collect::<Vec<_>>().join("\n  "));
    }
    let st = Command::new("tar").arg("-czf").arg(&out).arg("-C").arg(&stage_root).arg("worktree-dev").stdin(Stdio::null()).status().context("running tar")?;
    let _ = crate::settings::remove_tree(&stage_root);
    if !st.success() {
        bail!("tar failed");
    }
    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("shipped: {} ({:.1} MB)\n\nOn the other machine (Git Bash):\n  mkdir -p ~/dev && tar xzf {} -C ~/dev --strip-components=1\n  ~/dev/.wtd/scripts/install.sh",
        out.display(), size as f64 / 1e6, out.file_name().unwrap().to_string_lossy());
    Ok(0)
}
