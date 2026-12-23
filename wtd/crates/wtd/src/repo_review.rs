//! `wtd review --repo …`: audit a whole repo rather than a diff, for duplication, security issues and
//! bugs. Same machinery as [`crate::review`]: two headless read-only passes from `.wtd/reviews`, on the
//! repo's review account.
//!
//!   review --repo                       the worktree you're in
//!   review --repo <slug> <name>         that worktree
//!   review --repo <slug>[@<branch>]     a fresh read-only checkout of the branch (default: the repo's base)
//!   [--no-verify] skip the second pass · [--model <m>] · [--account <a>]
//!
//! A worktree's report goes to its `.claude/reviews/<ts>/review.md`; a repo's to
//! `.wtd/state/repo-reviews/<slug>/<ts>/review.md`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::review::{self, Host, Login, Reviewing};
use crate::{gitx, paths, wsl_backend, wt};

const USAGE: &str = "usage: review --repo [<slug>[@<branch>] | <slug> <name>] [--no-verify] [--model <m>] [--account <a>]";

#[derive(Debug, Default, PartialEq)]
struct Opts {
    pos: Vec<String>,
    model: String,
    account: Option<String>,
    verify: bool,
}

fn parse(args: &[String]) -> Result<Opts> {
    let mut o = Opts { model: "opus".into(), verify: true, ..Default::default() };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--repo" => {}
            "--no-verify" => o.verify = false,
            "--model" => o.model = it.next().context(USAGE)?.clone(),
            "--account" => o.account = Some(it.next().context(USAGE)?.clone()),
            f if f.starts_with('-') => bail!("unknown option '{f}'\n{USAGE}"),
            p => o.pos.push(p.into()),
        }
    }
    Ok(o)
}

/// What to audit.
struct Target {
    slug: String,
    /// Shown in the report: `<slug>/<name>` or `<slug>@<branch>`.
    label: String,
    /// The worktree's id, unless it's a reference checkout.
    worktree: Option<String>,
    root: PathBuf,
    reports: PathBuf,
}

fn target(dev: &Path, pos: &[String]) -> Result<Target> {
    let id = match pos {
        [] => paths::resolve_worktree(dev, &std::env::current_dir()?).filter(|r| r.id.contains('/')).with_context(|| format!("not inside a worktree. {USAGE}"))?.id,
        [id] if id.contains('/') && !id.contains('@') => id.clone(),
        [slug, name] => format!("{slug}/{}", wt::resolve_name(dev, slug, name)?),
        [token] => {
            let (slug, branch) = match token.split_once('@') {
                Some((s, b)) => (s.to_string(), b.to_string()),
                None => (token.clone(), crate::repos::base(dev, token).unwrap_or_else(|| gitx::parse_ref_token(dev, token).1)),
            };
            let root = gitx::ensure_ref(dev, &slug, &branch)?;
            let reports = wt::state(dev, "repo-reviews").join(&slug);
            return Ok(Target { label: format!("{slug}@{branch}"), slug, worktree: None, root, reports });
        }
        _ => bail!("{USAGE}"),
    };
    let root = paths::worktree_root(dev, &id);
    if !root.is_dir() {
        bail!("no worktree '{id}'");
    }
    let reports = root.join(".claude").join("reviews");
    Ok(Target { slug: id.split('/').next().unwrap_or("").into(), label: id.clone(), worktree: Some(id), root, reports })
}

fn audit_prompt(repo: &str, label: &str, report: &str, context: &str) -> String {
    format!(
"Audit the ENTIRE repository at {repo} (READ-ONLY, already granted). This is not a diff review: judge the
code as it stands, whoever wrote it and whenever.
{context}
Explore it yourself (Read, Grep, Glob, `git -C '{repo}' …`). Start with its README and docs, so you know what
is intended. Cover every top-level module, not only the first ones you open. Look for exactly three things:

1. Excessive duplication: repeated logic, near-identical functions, copy-paste that belongs in one shared
   helper. Give the file:line of every copy, and name an existing helper when there is one.
2. Security: missing or wrong authentication and authorization, injection, unvalidated input that reaches
   something dangerous, secrets in code, weak crypto, path traversal, SSRF, unsafe defaults.
3. Bugs: crashes, unhandled errors, races, resource leaks, wrong logic, mishandled edge cases.

Rules:
- Cite file:line for every finding and give a concrete failure: these inputs or this state, that wrong result.
  No \"could be improved\".
- Tag each BLOCKER, MAJOR, MINOR or NIT. No praise.
- Skip generated and vendored files.
- If a category has nothing real, say so. Don't invent findings to fill it.

Write the report to {report}: a '# Repo audit — {label}' title, a one-paragraph verdict with counts per
category, which parts of the repo you read and which you didn't, then '## Duplication', '## Security' and
'## Bugs', most severe first. Then print the verdict and counts.")
}

fn verify_prompt(repo: &str, label: &str, report: &str) -> String {
    format!(
"A first-pass audit of the repository {label} is at {report}; read it first. The repo is at {repo} (READ-ONLY).
Re-check it as a skeptic. Open the code behind EACH finding and either CONFIRM it (file:line and a concrete
failure) or REFUTE it (say why it isn't a problem); if you can't show the failure, refute it. Then look for what
the first pass missed in the same three categories: excessive duplication, security, bugs. Only real,
high-confidence issues, cited and severity-tagged.
EDIT {report}: append '## Adversarial pass' with '### Confirmed', '### Refuted' and '### New'. Change nothing
else in it. Then print the three counts.")
}

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let o = parse(args)?;
    let t = target(&dev, &o.pos)?;
    let host = match t.worktree.as_deref().and_then(|id| wsl_backend::find(&dev, id)) {
        Some(e) => Host::Wsl { distro: e.distro, wsl_path: e.wsl_path },
        None => Host::Local,
    };
    let Login { config_dir, usage_dir, refs_root } = review::login(&dev, &paths::home_dir()?, &t.slug, o.account.clone(), &host)?;

    let dest = review::report_dir(&t.reports);
    let revdir = dev.join(".wtd").join("reviews");
    let scratch = revdir.join(".scratch").join(format!("repo-{}-{}", t.label.replace(['/', '@'], "-"), dest.file_name().unwrap().to_string_lossy()));
    std::fs::create_dir_all(&scratch)?;
    let staged = scratch.join("review.md");
    let (repo, report) = (host.path(&t.root), host.path(&staged));
    let deny = review::deny_rules(&repo, &refs_root);
    let context = crate::linked::local(&dev, &format!("review-context/{}.md", t.slug));
    let context = if context.is_file() {
        std::fs::copy(&context, scratch.join("repo-context.md"))?;
        format!("Read {} first: it explains the repo's layout and conventions.\n", host.path(&scratch.join("repo-context.md")))
    } else {
        String::new()
    };

    println!("auditing all of {}  (model: {})\n  report: {}\n", t.label, o.model, dest.join("review.md").display());
    let _reviewing = t.worktree.clone().and_then(|id| Reviewing::start(&dev, paths::WtRef { id, root: t.root.clone() }));
    let retry_key = PathBuf::from(format!("repo:{}", t.label));
    let stream = scratch.join("activity.jsonl");
    let pass = |label: &str, prompt: &str| review::run_pass(&host, config_dir.as_deref(), label, &o.model, "", prompt, &[repo.clone()], &deny, &revdir, &stream);

    let mut usage = vec![];
    let p1 = pass("audit", &audit_prompt(&repo, &t.label, &report, &context))?;
    println!("\n{}\n", p1.text);
    usage.push(("audit".to_string(), o.model.clone(), p1.usage));
    if !staged.is_file() {
        if p1.limit_hit {
            println!("the review account is out of usage");
            // the retry runs elsewhere, so it names what to audit
            let mut again: Vec<String> = vec!["--repo".into()];
            again.extend(match &t.worktree { Some(id) => id.split_once('/').map(|(s, n)| vec![s.to_string(), n.to_string()]).unwrap_or_default(), None => vec![t.label.clone()] });
            again.extend(["--model".into(), o.model.clone()]);
            again.extend(o.account.iter().flat_map(|a| ["--account".to_string(), a.clone()]));
            again.extend((!o.verify).then(|| "--no-verify".to_string()));
            review::schedule_retry(&again, &retry_key, p1.reset_epoch.or_else(|| review::reset_epoch(&usage_dir)).map(|e| e + 120));
            let _ = crate::settings::remove_tree(&scratch);
            return Ok(75);
        }
        bail!("the audit wrote no report (its activity log: {})", stream.display());
    }
    if o.verify {
        let p2 = pass("verify", &verify_prompt(&repo, &t.label, &report))?;
        println!("\n{}\n", p2.text);
        usage.push(("verify".into(), o.model.clone(), p2.usage));
    }

    let body = std::fs::read_to_string(&staged)?;
    let head = if t.worktree.is_some() { review::triage_header(&t.label) } else { String::new() };
    std::fs::create_dir_all(&dest)?;
    std::fs::write(dest.join("review.md"), format!("{head}{body}{}", review::usage_table(&usage)))?;
    review::cancel_retry(&retry_key);
    let _ = crate::settings::remove_tree(&scratch);
    println!("\nreport: {}", dest.join("review.md").display());
    review::open_reports(&[dest.join("review.md")]);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flags_anywhere() {
        let p = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = p(&["app", "--repo", "feat/x", "--no-verify", "--model", "sonnet"]).unwrap();
        assert_eq!((o.pos, o.model.as_str(), o.verify), (vec!["app".to_string(), "feat/x".into()], "sonnet", false));
        assert!(p(&["--repo"]).unwrap().pos.is_empty());
        assert!(p(&["--repo", "--deep"]).is_err());
    }
}
