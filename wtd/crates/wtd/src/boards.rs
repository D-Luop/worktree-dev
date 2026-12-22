//! Which board a repo's worktrees are grouped by in the panel (`config.json` → `boards`):
//! `project:<owner>/<number>` mirrors a GitHub project's Status columns, `a,b,c` is a list of your own
//! columns. A folder of clones under the repos folder can have one too, and its repos inherit it. The
//! project item a worktree is linked to is in `<worktree>/.claude-project-item`.
//!
//!   wtd board ls | set <repo> <project:owner/n | col,col,…> | set <repo> --clear

use std::path::Path;

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::{paths, settings};

pub const ITEM: &str = ".claude-project-item";

#[derive(Debug, PartialEq, Eq)]
pub enum Board {
    Project(String, u64),
    Columns(Vec<String>),
}

pub fn parse(v: &str) -> Option<Board> {
    if let Some(p) = v.trim().strip_prefix("project:") {
        let (o, n) = p.split_once('/')?;
        return (!o.is_empty() && o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(())
            .and_then(|_| n.parse().ok()).map(|n| Board::Project(o.into(), n));
    }
    let c: Vec<String> = v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    (!c.is_empty()).then_some(Board::Columns(c))
}

/// The repo's own board, else its container folder's.
pub fn of(dev: &Path, slug: &str) -> Option<Board> {
    let cfg = settings::load_config(dev);
    let get = |k: &str| cfg.get("boards")?.get(k).and_then(Value::as_str).and_then(parse);
    get(slug).or_else(|| {
        let r = crate::repos::find(dev, slug).filter(|r| r.is_folder())?;
        let parent = r.path.parent().filter(|p| crate::repos::repos_dir(dev).as_deref() != Some(*p))?;
        get(&parent.file_name()?.to_string_lossy())
    })
}

/// A worktree started from another one's session joins its ticket when both repos share a project.
pub fn inherit(dev: &Path, from: &str, to: &str) -> Result<bool> {
    let slug = |id: &str| id.split('/').next().unwrap_or("").to_string();
    let (a, b) = (of(dev, &slug(from)), of(dev, &slug(to)));
    let (src, dst) = (paths::worktree_path(dev, from).join(ITEM), paths::worktree_path(dev, to).join(ITEM));
    if from == to || !matches!(a, Some(Board::Project(..))) || a != b || !src.is_file() || dst.exists() {
        return Ok(false);
    }
    std::fs::copy(src, dst)?;
    if let Some(l) = crate::ticket::link_of(dev, from) {
        crate::ticket::link(dev, to, l["repo"].as_str().unwrap_or(""), l["number"].as_u64().unwrap_or(0))?;
    }
    Ok(true)
}

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["ls"] => settings::out(settings::load_config(&dev).get("boards").cloned().unwrap_or(json!({}))).map(|_| ())?,
        ["set", slug, v] => {
            if *v != "--clear" && parse(v).is_none() {
                bail!("expected project:<owner>/<number>, or a comma-separated list of columns");
            }
            settings::update_config(&dev, |cfg| {
                if *v == "--clear" {
                    if let Some(b) = cfg.get_mut("boards").and_then(Value::as_object_mut) {
                        b.shift_remove(*slug);
                    }
                } else {
                    cfg["boards"][*slug] = json!(v.trim());
                }
            })?;
            settings::out(json!({ "ok": true }))?;
        }
        _ => bail!("usage: wtd board ls | set <repo> <project:owner/n | col,col,… | --clear>"),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_boards() {
        assert_eq!(parse("project:acme/12"), Some(Board::Project("acme".into(), 12)));
        assert_eq!(parse("todo, in progress ,"), Some(Board::Columns(vec!["todo".into(), "in progress".into()])));
        for bad in ["", " , ", "project:acme", "project:acme/x", "project:a\"b/1"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_container_folders_board_covers_its_repos() {
        let t = std::env::temp_dir().join(format!("wtd-boards-{}", std::process::id()));
        for r in ["src/group/api", "src/solo"] {
            std::fs::create_dir_all(t.join(r).join(".git")).unwrap();
        }
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        settings::save_config(&t, &json!({ "reposDir": t.join("src").to_string_lossy(), "boards": { "group": "project:acme/1" } })).unwrap();
        assert_eq!(of(&t, "api"), Some(Board::Project("acme".into(), 1)));
        assert_eq!(of(&t, "solo"), None);
        std::fs::remove_dir_all(&t).ok();
    }
}
