//! Side-by-side installs: `wtd setup --isolated <name> --dev-root <dir>` makes a dev root that shares
//! nothing with another install on this machine. `<dev>/.wtd/isolated` holds its name, which gives it
//! its own daemon endpoint; its commands live in `<dev>/.wtd/commands` and its Claude hooks are passed
//! to each session, so `~/.local/bin`, `~/.claude/settings.json` and the dev-root pin stay untouched.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::{paths, setup::merge, setup::shell};

pub fn marker(dev: &Path) -> PathBuf {
    dev.join(".wtd").join("isolated")
}

pub fn commands_dir(dev: &Path) -> PathBuf {
    dev.join(".wtd").join("commands")
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 24 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// The install's name, if `dev` is an isolated one.
pub fn name(dev: &Path) -> Option<String> {
    let n = std::fs::read_to_string(marker(dev)).ok()?.trim().to_string();
    valid_name(&n).then_some(n)
}

/// Extra `claude` flags for a session of an isolated install (empty otherwise): the user's settings with
/// this install's hooks in place of the global ones, and its MCP server. They must come before another
/// flag, since `--mcp-config` takes every following word.
pub fn claude_args(dev: &Path, config_dir: &Path) -> Result<Vec<String>> {
    if name(dev).is_none() {
        return Ok(vec![]);
    }
    let user = match std::fs::read_to_string(config_dir.join("settings.json")) {
        Ok(t) => merge::parse_object(&t).with_context(|| format!("{}/settings.json", config_dir.display()))?,
        Err(_) => json!({}),
    };
    let template = std::fs::read_to_string(paths::asset_in(dev, "templates/claude-hooks.json")).context("templates/claude-hooks.json")?;
    let hooks = paths::asset_in(dev, "hooks");
    let exe = dev.join(".wtd").join("bin").join(paths::EXE).to_string_lossy().to_string();
    let settings = session_settings(user, &template, dev, &hooks, &exe)?;

    let dir = paths::state_dir(dev).join("claude");
    std::fs::create_dir_all(&dir)?;
    let account = config_dir.file_name().map(|n| n.to_string_lossy().trim_start_matches('.').to_string()).unwrap_or_default();
    let (s, m) = (dir.join(format!("{account}.settings.json")), dir.join("mcp.json"));
    write_private(&s, &merge::to_text(&settings, 2))?;
    write_private(&m, &merge::to_text(&json!({ "mcpServers": { "wtd": { "command": exe, "args": ["mcp"] } } }), 2))?;
    let f = |p: &Path| p.to_string_lossy().to_string();
    Ok(vec!["--setting-sources".into(), "project,local".into(), "--mcp-config".into(), f(&m), "--settings".into(), f(&s)])
}

fn session_settings(mut user: Value, template: &str, dev: &Path, hooks: &Path, exe: &str) -> Result<Value> {
    let s = |p: &Path| p.to_string_lossy().to_string();
    if let Some(o) = user.as_object_mut() {
        o.shift_remove("hooks");
    }
    merge::merge_hooks(&mut user, &merge::render_hooks(template, &s(dev), &s(hooks), exe)?);
    user["hooks"]["SessionStart"] = json!([{ "hooks": [{ "type": "command", "command": format!("{} hook session-start", merge::shell_path(exe)) }] }]);
    merge::set_attribution(&mut user);
    merge::grant_refs(&mut user, &s(&dev.join("refs")));
    Ok(user)
}

/// The user's settings can hold tokens in `env`.
fn write_private(p: &Path, text: &str) -> Result<()> {
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, p).with_context(|| format!("writing {}", p.display()))
}

/// SessionStart: our commands first on the PATH of the agent's shell. A shell profile that prepends
/// `~/.local/bin` would otherwise make `agent` mean the other install's.
pub fn session_start(dev: &Path) -> Result<()> {
    let (Some(_), Some(f)) = (name(dev), std::env::var_os("CLAUDE_ENV_FILE")) else { return Ok(()) };
    use std::io::Write;
    let line = format!("export PATH={}:\"$PATH\"\n", shell::msys(&commands_dir(dev)));
    Ok(std::fs::OpenOptions::new().create(true).append(true).open(f)?.write_all(line.as_bytes())?)
}

/// The checkout this exe was built in, whose `.wtd` supplies the program files.
pub fn source() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().map(|d| d.join(".wtd")).find(|w| w.join("templates").is_dir())
}

/// Folders an install's program files live in, under `.wtd`.
pub const PROGRAM_DIRS: [&str; 6] = ["templates", "hooks", "scripts", "completions", "expert/.claude", "reviews/.claude"];

/// Program files from `src` (a checkout's `.wtd`, or a release payload) into `dev`, and the marker. Only shipped folders are
/// copied, never the checkout's own config, state or customizations.
pub fn create(src: &Path, dev: &Path, name: &str) -> Result<()> {
    if !valid_name(name) {
        bail!("'{name}': an isolated install's name is lowercase letters and digits");
    }
    let wtd = dev.join(".wtd");
    match self::name(dev) {
        Some(n) if n != name => bail!("{} is already the isolated install '{n}'", dev.display()),
        None if wtd.exists() => bail!("{} already holds a regular install; pick another --dev-root", dev.display()),
        _ => {}
    }
    if src != wtd {
        // mirrored, so a skill that no longer ships stops being handed out (the user's own are in custom/)
        let _ = std::fs::remove_dir_all(wtd.join("templates").join(".claude").join("skills"));
        for d in PROGRAM_DIRS {
            copy_program(&src.join(d), &wtd.join(d))?;
        }
    }
    let tsv = wtd.join("repos.tsv");
    if !tsv.exists() {
        std::fs::write(&tsv, "# slug\tgit url\n")?;
    }
    Ok(std::fs::write(marker(dev), format!("{name}\n"))?)
}

fn copy_program(from: &Path, to: &Path) -> Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (p, n) = (e.path(), e.file_name());
        let ns = n.to_string_lossy();
        if ns == "__pycache__" || ns.ends_with(".vsix") || ns.contains(".bak") {
            continue;
        }
        if p.is_dir() {
            copy_program(&p, &to.join(&n))?;
        } else {
            std::fs::copy(&p, to.join(&n)).with_context(|| format!("copying {}", p.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_settings_swap_the_hooks_and_keep_the_rest() {
        let user = json!({
            "model": "opus",
            "permissions": { "allow": ["Bash(ls:*)"] },
            "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "/other/install/hook.sh" }] }] }
        });
        let v = session_settings(user, include_str!("../../../../.wtd/templates/claude-hooks.json"), Path::new("/n"), Path::new("/n/.wtd/hooks"), "/n/.wtd/bin/wtd").unwrap();
        assert!(!v.to_string().contains("/other/install"), "another install's hooks must not run here");
        assert_eq!(v["model"], "opus");
        assert_eq!(v["permissions"]["allow"][0], "Bash(ls:*)");
        assert_eq!(v.pointer("/hooks/Stop/0/hooks/0/command").unwrap(), "/n/.wtd/bin/wtd hook stop");
        assert_eq!(v.pointer("/hooks/SessionStart/0/hooks/0/command").unwrap(), "/n/.wtd/bin/wtd hook session-start");
    }

    #[test]
    fn creates_only_where_no_other_install_lives() {
        let t = std::env::temp_dir().join(format!("wtd-iso-{}", std::process::id()));
        let (src, new, live) = (t.join("src/.wtd"), t.join("new"), t.join("live"));
        std::fs::create_dir_all(src.join("templates")).unwrap();
        std::fs::create_dir_all(src.join("custom")).unwrap();
        std::fs::write(src.join("templates/CLAUDE.md"), "x").unwrap();
        std::fs::write(src.join("config.json"), "{}").unwrap();
        std::fs::create_dir_all(live.join(".wtd")).unwrap();
        create(&src, &new, "next").unwrap();
        let old = new.join(".wtd/templates/.claude/skills/old");
        std::fs::create_dir_all(&old).unwrap();
        create(&src, &new, "next").unwrap();
        assert!(!old.exists(), "a skill that no longer ships goes on update");
        assert_eq!(name(&new).as_deref(), Some("next"));
        assert!(new.join(".wtd/templates/CLAUDE.md").is_file());
        assert!(!new.join(".wtd/config.json").exists() && !new.join(".wtd/custom").exists());
        assert!(create(&src, &new, "other").is_err());
        assert!(create(&src, &live, "next").is_err());
        assert!(create(&src, &t.join("x"), "../x").is_err());
        assert_eq!(name(&live), None);
        std::fs::remove_dir_all(&t).ok();
    }
}
