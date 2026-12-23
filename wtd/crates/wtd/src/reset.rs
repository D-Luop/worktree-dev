//! `wtd reset-worktree [--yes]`: empty a scratch worktree (`worktrees/scratch/<name>`) for the next
//! experiment. Without `--yes` it only lists what would go. Commits, the plan, CLAUDE.md, skills and
//! ignored files stay, and so does a repo cloned inside it. Refuses everywhere else.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::gitx::{self, s};
use crate::paths;

#[derive(Debug, Default, PartialEq)]
struct Found {
    revert: Vec<String>,
    delete: Vec<String>,
    previews: Vec<PathBuf>,
    /// Repos cloned inside the worktree: git leaves them alone, and so do we.
    kept: Vec<String>,
}

fn has_head(root: &str) -> bool {
    gitx::ok(&["-C", root, "rev-parse", "--verify", "--quiet", "HEAD"])
}

/// The current scratch worktree, or an error saying why this isn't one.
fn scratch_root(dev: &Path, cwd: &Path) -> Result<PathBuf> {
    let r = paths::resolve_worktree(dev, cwd).context("not inside a worktree")?;
    if r.id.split('/').next() != Some(paths::SCRATCH) {
        bail!("{} isn't a scratch worktree (worktrees/{}/…), so nothing was touched", r.id, paths::SCRATCH);
    }
    if crate::linked::is_linked(dev, &r.id) {
        bail!("{} belongs to another install; reset it there", r.id);
    }
    // its own repo, so git can't be working on a repo further up
    if !r.root.join(".git").is_dir() {
        bail!("{} isn't its own git repo, so nothing was touched", r.root.display());
    }
    Ok(r.root)
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    v.sort();
    v
}

fn scan(dev: &Path, root: &Path) -> Result<Found> {
    let r = s(root);
    let lines = |a: &[&str]| -> Result<Vec<String>> { Ok(gitx::out(&[&["-C", r.as_str(), "-c", "core.quotePath=false"], a].concat())?.lines().map(String::from).collect()) };
    let mut f = Found::default();
    if has_head(&r) {
        f.revert = lines(&["diff", "--name-only", "HEAD"])?;
    } else {
        f.delete = lines(&["ls-files"])?; // staged, never committed
    }
    for l in lines(&["clean", "-nd"])? {
        if let Some(p) = l.strip_prefix("Would remove ") {
            f.delete.push(p.into());
        } else if let Some(p) = l.strip_prefix("Would skip repository ") {
            f.kept.push(p.into());
        } else if !l.trim().is_empty() {
            f.delete.push(l); // a translated git: show the line as it is rather than hide a deletion
        }
    }
    // git doesn't mention a repo right in an untracked spot, only one deeper down
    for p in lines(&["ls-files", "--others", "--directory", "--exclude-standard"])? {
        if root.join(&p).join(".git").exists() && !f.kept.contains(&p) && !f.delete.contains(&p) {
            f.kept.push(p);
        }
    }
    let own = root.join(".claude").join("previews");
    f.previews = [files_in(&own), files_in(&own.join("hidden")), files_in(&staged(dev, root))].concat();
    Ok(f)
}

/// Where `wtd preview` stages this worktree's mockups.
fn staged(dev: &Path, root: &Path) -> PathBuf {
    let id = paths::resolve_worktree(dev, root).map(|r| r.id).unwrap_or_default();
    id.split('/').fold(crate::wt::state(dev, "previews"), |p, c| p.join(c))
}

fn apply(root: &Path, f: &Found) -> Result<()> {
    let r = s(root);
    if has_head(&r) {
        gitx::out(&["-C", &r, "reset", "--quiet", "--hard", "HEAD"])?;
    } else {
        gitx::out(&["-C", &r, "rm", "-r", "-f", "--quiet", "--cached", "--ignore-unmatch", "."])?;
    }
    gitx::out(&["-C", &r, "clean", "-fdq"])?;
    for p in &f.previews {
        std::fs::remove_file(p).with_context(|| format!("deleting {}", p.display()))?;
    }
    Ok(())
}

fn show(root: &Path, f: &Found) {
    let print = |title: &str, v: &[String]| {
        if !v.is_empty() {
            println!("{title}:");
            v.iter().for_each(|l| println!("  {l}"));
        }
    };
    let previews: Vec<String> = f.previews.iter().map(|p| s(p.strip_prefix(root).unwrap_or(p))).collect();
    print("undo changes to", &f.revert);
    print("delete", &f.delete);
    print("delete previews", &previews);
    print("keep (a repo of its own; delete it yourself if you want it gone)", &f.kept);
}

pub fn main(args: &[String]) -> Result<i32> {
    let yes = match args {
        [] => false,
        [a] if a == "--yes" || a == "-y" => true,
        _ => bail!("usage: wtd reset-worktree [--yes]"),
    };
    let dev = paths::dev_root()?;
    let root = scratch_root(&dev, &std::env::current_dir()?)?;
    let f = scan(&dev, &root)?;
    if f.revert.is_empty() && f.delete.is_empty() && f.previews.is_empty() {
        println!("already clean: {}", root.display());
        return Ok(0);
    }
    show(&root, &f);
    if !yes {
        println!("\nnothing deleted yet; this can't be undone. To go ahead: wtd reset-worktree --yes");
        return Ok(0);
    }
    apply(&root, &f)?;
    println!("\nreset {}", root.display());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wtd-reset-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for w in ["scratch/try", "app/feat/x"] {
            let p = d.join("worktrees").join(w);
            std::fs::create_dir_all(p.join(".claude/previews")).unwrap();
            gitx::run(&["-C", &s(&p), "init", "-q"]).unwrap();
            std::fs::write(p.join(".git/info/exclude"), "CLAUDE.md\n.claude/previews/\n").unwrap();
            std::fs::write(p.join("CLAUDE.md"), "x").unwrap();
            std::fs::write(p.join("junk.txt"), "x").unwrap();
        }
        d
    }

    #[test]
    fn refuses_outside_scratch() {
        let d = dev("refuse");
        assert!(scratch_root(&d, &d.join("worktrees/app/feat/x")).unwrap_err().to_string().contains("isn't a scratch worktree"));
        assert!(scratch_root(&d, &d).is_err());
        assert!(scratch_root(&d, &std::env::temp_dir()).is_err());
        assert_eq!(scratch_root(&d, &d.join("worktrees/scratch/try/.claude")).unwrap(), d.join("worktrees/scratch/try"));
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn lists_then_deletes_only_what_it_listed() {
        let d = dev("apply");
        let root = d.join("worktrees/scratch/try");
        let git = |a: &[&str]| gitx::run(&[&["-C", root.to_str().unwrap(), "-c", "user.name=t", "-c", "user.email=t@t"], a].concat()).unwrap();
        // staged but never committed
        git(&["add", "junk.txt"]);
        assert_eq!(scan(&d, &root).unwrap().delete, ["junk.txt"]);
        git(&["commit", "-q", "-m", "keep"]);
        std::fs::write(root.join("junk.txt"), "changed").unwrap();
        std::fs::write(root.join("new file.txt"), "x").unwrap();
        std::fs::write(root.join(".claude/previews/note.md"), "x").unwrap();
        gitx::run(&["init", "-q", &s(&root.join("clone"))]).unwrap();
        std::fs::write(root.join("clone/a"), "x").unwrap();
        let f = scan(&d, &root).unwrap();
        assert_eq!((f.revert.len(), f.delete.len(), f.previews.len(), f.kept.len()), (1, 1, 1, 1), "{f:?}");
        assert!(root.join("new file.txt").exists());
        apply(&root, &f).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("junk.txt")).unwrap(), "x");
        assert!(!root.join("new file.txt").exists() && !root.join(".claude/previews/note.md").exists());
        assert!(root.join("CLAUDE.md").exists() && root.join("clone/a").exists());
        assert!(d.join("worktrees/app/feat/x/junk.txt").exists());
        std::fs::remove_dir_all(d).ok();
    }
}
