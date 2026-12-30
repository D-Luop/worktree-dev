//! `wtd issues …`: what New Session offers to work on for a repo, from its configured issue source
//! (Settings → Repositories): GitHub repo issues, or the items of a GitHub Project board.
//!
//!   wtd issues ls <slug>                 → { source, items: [Item] }   (mine first)
//!   wtd issues show <repo> <number>      → { number, title, url, body, labels }
//!   wtd issues start <slug> <item-id>    → move a Project card to the configured "on start" column

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::paths;
use crate::settings::{gh_json, load_config, out};

#[derive(Serialize)]
struct Item {
    kind: &'static str, // "issue" | "draft"
    number: Option<u64>,
    title: String,
    url: Option<String>,
    repo: Option<String>,
    labels: Vec<String>,
    assignees: Vec<String>,
    status: Option<String>,
    mine: bool,
    /// Project item id (to move the card on start).
    item_id: Option<String>,
}

fn strs(v: Option<&Value>, key: &str) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from).or_else(|| x.get(key).and_then(Value::as_str).map(String::from))).collect())
        .unwrap_or_default()
}

fn my_login(owner: Option<&str>) -> String {
    crate::settings::gh_json_as(owner, &["api", "user"]).ok().and_then(|u| u.get("login").and_then(Value::as_str).map(String::from)).unwrap_or_default()
}

/// A Project's open items, in board order. GitHub leaves the closed ones out: on a long-lived board they
/// outnumber the rest, and new items come last, so reading "the first 1000" misses exactly those.
/// (`gh project item-list` can only filter from gh 2.8x on.)
pub(crate) fn open_items(owner: &str, number: &str, field: &str) -> Result<Vec<Value>> {
    const WHO: &str = "number title url assignees(first:10){nodes{login}}";
    let query = format!(
        "query($owner:String!,$number:Int!,$field:String!,$after:String){{repositoryOwner(login:$owner){{... on ProjectV2Owner{{projectV2(number:$number){{\
         items(first:100,after:$after,query:\"is:open\"){{pageInfo{{hasNextPage endCursor}} nodes{{id \
         fieldValueByName(name:$field){{... on ProjectV2ItemFieldSingleSelectValue{{name}}}} \
         content{{type:__typename ... on Issue{{{WHO} repository{{nameWithOwner}} labels(first:20){{nodes{{name}}}}}} \
         ... on DraftIssue{{title assignees(first:10){{nodes{{login}}}}}}}}}}}}}}}}}}}}"
    );
    let (query, owner, number, field) = (format!("query={query}"), format!("owner={owner}"), format!("number={number}"), format!("field={field}"));
    let (mut all, mut after) = (vec![], None::<String>);
    loop {
        let mut args = vec!["api", "graphql", "-f", &query, "-f", &owner, "-F", &number, "-f", &field];
        if let Some(a) = &after {
            args.extend(["-f", a]);
        }
        let v = gh_json(&args)?;
        let items = v.pointer("/data/repositoryOwner/projectV2/items").filter(|i| i.is_object()).context("GitHub has no such project, or this login can't see it")?;
        all.extend(items["nodes"].as_array().cloned().unwrap_or_default());
        match items.pointer("/pageInfo/endCursor").and_then(Value::as_str) {
            Some(c) if items.pointer("/pageInfo/hasNextPage") == Some(&json!(true)) => after = Some(format!("after={c}")),
            _ => return Ok(all),
        }
    }
}

pub(crate) fn status_of(item: &Value) -> Option<String> {
    item.pointer("/fieldValueByName/name").and_then(Value::as_str).map(String::from)
}

/// The repo's issue source; unconfigured = the linked (or detected) GitHub repo's issues.
fn source_for(slug: &str) -> Result<Value> {
    let dev = paths::dev_root()?;
    crate::repos::find(&dev, slug).with_context(|| format!("no repo '{slug}'"))?;
    let gh = load_config(&dev).pointer(&format!("/repos/{slug}/github")).cloned().unwrap_or(Value::Null);
    if let Some(src) = gh.get("issueSource").filter(|v| v.is_object()) {
        return Ok(src.clone());
    }
    if let Some(crate::boards::Board::Project(owner, number)) = crate::boards::of(&dev, slug) {
        return Ok(json!({ "kind": "project", "owner": owner, "number": number, "hide": ["done", "won't do"] }));
    }
    let repo = crate::repos::github_repo(&dev, slug);
    match repo {
        Some(r) => Ok(json!({ "kind": "repo", "repo": r, "labels": [], "assignee": "" })),
        None => bail!("'{slug}' isn't linked to GitHub — set it up in Settings → Repositories"),
    }
}

/// The board's columns, in its order (none when GitHub won't say: the order is a nicety).
fn columns(src: &Value) -> Vec<String> {
    let field = src.get("statusField").and_then(Value::as_str).unwrap_or("Status");
    const OPTIONS: &str = "field(name:$field){... on ProjectV2SingleSelectField{options{name}}}";
    let found = match src.get("repo").and_then(Value::as_str).and_then(|r| r.split_once('/')) {
        Some((owner, name)) => gh_json(&["api", "graphql", "-f", &format!("query=query($owner:String!,$name:String!,$field:String!){{repository(owner:$owner,name:$name){{projectsV2(first:10){{nodes{{{OPTIONS}}}}}}}}}"),
            "-f", &format!("owner={owner}"), "-f", &format!("name={name}"), "-f", &format!("field={field}")]),
        None => {
            let (Some(owner), Some(number)) = (src.get("owner").and_then(Value::as_str), src.get("number").and_then(Value::as_u64)) else { return vec![] };
            gh_json(&["api", "graphql", "-f", &format!("query=query($owner:String!,$number:Int!,$field:String!){{repositoryOwner(login:$owner){{... on ProjectV2Owner{{projectV2(number:$number){{{OPTIONS}}}}}}}}}"),
                "-f", &format!("owner={owner}"), "-F", &format!("number={number}"), "-f", &format!("field={field}")])
        }
    };
    found.map(|v| option_names(&v)).unwrap_or_default()
}

fn option_names(v: &Value) -> Vec<String> {
    let boards = v.pointer("/data/repository/projectsV2/nodes").and_then(Value::as_array).cloned()
        .unwrap_or_else(|| v.pointer("/data/repositoryOwner/projectV2").cloned().into_iter().collect());
    let mut out: Vec<String> = vec![];
    for name in boards.iter().flat_map(|b| strs(b.pointer("/field/options"), "name")) {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

pub(crate) fn list(slug: &str) -> Result<Value> {
    let src = source_for(slug)?;
    let me = my_login(src.get("owner").and_then(Value::as_str).or_else(|| src.get("repo")?.as_str()?.split('/').next()));
    let mut items = match src.get("kind").and_then(Value::as_str) {
        Some("repo") => {
            let repo = src.get("repo").and_then(Value::as_str).context("issue source has no repo")?;
            const FIELDS: &str = "number,title,url,labels,assignees";
            const WITH_STATUS: &str = "number,title,url,labels,assignees,projectItems";
            let mut args = vec!["issue", "list", "-R", repo, "--state", "open", "--limit", "500"];
            let a = src.get("assignee").and_then(Value::as_str).unwrap_or("");
            if !a.is_empty() {
                args.extend(["--assignee", a]);
            }
            let labels = strs(src.get("labels"), "name").join(",");
            if !labels.is_empty() {
                args.extend(["--label", &labels]);
            }
            // the boards need a permission of their own: without it, the issues come without a status
            let with_status = [&args[..], &["--json", WITH_STATUS]].concat();
            let found = gh_json(&with_status).or_else(|_| gh_json(&[&args[..], &["--json", FIELDS]].concat()))?;
            found
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|i| {
                    let assignees = strs(i.get("assignees"), "login");
                    Item {
                        kind: "issue",
                        number: i.get("number").and_then(Value::as_u64),
                        title: i.get("title").and_then(Value::as_str).unwrap_or("").into(),
                        url: i.get("url").and_then(Value::as_str).map(String::from),
                        repo: Some(repo.to_string()),
                        labels: strs(i.get("labels"), "name"),
                        mine: !me.is_empty() && assignees.iter().any(|a| a == &me),
                        assignees,
                        status: i.get("projectItems").and_then(Value::as_array).into_iter().flatten().find_map(|p| p.pointer("/status/name")?.as_str().filter(|s| !s.is_empty()).map(String::from)),
                        item_id: None,
                    }
                })
                .collect::<Vec<_>>()
        }
        Some("project") => {
            let owner = src.get("owner").and_then(Value::as_str).context("project source has no owner")?;
            let num = src.get("number").and_then(Value::as_u64).context("project source has no number")?.to_string();
            let field = src.get("statusField").and_then(Value::as_str).unwrap_or("Status");
            let offer: Vec<String> = strs(src.get("offer"), "name").iter().map(|s| s.to_lowercase()).collect();
            let hide = strs(src.get("hide"), "name");
            open_items(owner, &num, field)?
                .into_iter()
                .filter_map(|it| {
                    let content = it.get("content").cloned().unwrap_or(Value::Null);
                    let kind = content.get("type").and_then(Value::as_str).unwrap_or("");
                    if !matches!(kind, "Issue" | "DraftIssue") {
                        return None;
                    }
                    let status = status_of(&it);
                    if !offer.is_empty() && !status.as_ref().is_some_and(|s| offer.contains(&s.to_lowercase())) {
                        return None;
                    }
                    if status.as_ref().is_some_and(|s| hide.contains(&s.to_lowercase())) {
                        return None;
                    }
                    let assignees = strs(content.pointer("/assignees/nodes"), "login");
                    Some(Item {
                        kind: if kind == "Issue" { "issue" } else { "draft" },
                        number: content.get("number").and_then(Value::as_u64),
                        title: content.get("title").and_then(Value::as_str).unwrap_or("").into(),
                        url: content.get("url").and_then(Value::as_str).map(String::from),
                        repo: content.pointer("/repository/nameWithOwner").and_then(Value::as_str).map(String::from),
                        labels: strs(content.pointer("/labels/nodes"), "name"),
                        mine: !me.is_empty() && assignees.iter().any(|a| a == &me),
                        assignees,
                        status,
                        item_id: it.get("id").and_then(Value::as_str).map(String::from),
                    })
                })
                .collect()
        }
        k => bail!("unknown issue source kind {k:?}"),
    };
    items.sort_by_key(|i| !i.mine); // stable: assigned-to-me first, gh's order otherwise
    let columns = if items.iter().any(|i| i.status.is_some()) { columns(&src) } else { vec![] };
    Ok(json!({ "source": src, "items": items, "columns": columns }))
}

pub(crate) fn show(repo: &str, number: &str) -> Result<Value> {
    let v = gh_json(&["issue", "view", number, "-R", repo, "--json", "number,title,body,url,labels"])?;
    Ok(json!({
        "number": v.get("number"), "title": v.get("title"), "url": v.get("url"),
        "body": v.get("body"), "labels": strs(v.get("labels"), "name"),
    }))
}

/// Move a Project card to the source's `onStart` column (no-op when none is configured).
pub(crate) fn start(slug: &str, item_id: &str) -> Result<Value> {
    let src = source_for(slug)?;
    if src.get("kind").and_then(Value::as_str) != Some("project") {
        return Ok(json!({ "moved": false, "reason": "not a project source" }));
    }
    let target = src.get("onStart").and_then(Value::as_str).unwrap_or("");
    if target.is_empty() {
        return Ok(json!({ "moved": false, "reason": "no on-start column configured" }));
    }
    let owner = src.get("owner").and_then(Value::as_str).context("no owner")?;
    let num = src.get("number").and_then(Value::as_u64).context("no number")?.to_string();
    let field_name = src.get("statusField").and_then(Value::as_str).unwrap_or("Status");
    let project = gh_json(&["project", "view", &num, "--owner", owner, "--format", "json"])?;
    let pid = project.get("id").and_then(Value::as_str).context("project id not found")?.to_string();
    let fields = gh_json(&["project", "field-list", &num, "--owner", owner, "--format", "json"])?;
    let field = fields
        .get("fields")
        .and_then(Value::as_array)
        .and_then(|fs| fs.iter().find(|f| f.get("name").and_then(Value::as_str) == Some(field_name)))
        .with_context(|| format!("field '{field_name}' not found on the project"))?;
    let fid = field.get("id").and_then(Value::as_str).context("field id")?;
    let oid = field
        .get("options")
        .and_then(Value::as_array)
        .and_then(|os| os.iter().find(|o| o.get("name").and_then(Value::as_str) == Some(target)))
        .and_then(|o| o.get("id").and_then(Value::as_str))
        .with_context(|| format!("column '{target}' not found in '{field_name}'"))?;
    gh_json(&["project", "item-edit", "--id", item_id, "--project-id", &pid, "--field-id", fid, "--single-select-option-id", oid, "--format", "json"])?;
    Ok(json!({ "moved": true, "to": target }))
}

pub fn main(args: &[String]) -> Result<i32> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    out(match a.as_slice() {
        ["ls", slug] => list(slug)?,
        ["show", repo, number] => show(repo, number)?,
        ["start", slug, item] => start(slug, item)?,
        _ => bail!("usage: wtd issues ls <slug> | show <owner/repo> <number> | start <slug> <project-item-id>"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_columns_of_either_kind_of_source() {
        let field = |n: &[&str]| json!({ "field": { "options": n.iter().map(|n| json!({ "name": n })).collect::<Vec<_>>() } });
        let repo = json!({ "data": { "repository": { "projectsV2": { "nodes": [field(&["Todo", "Done"]), { "field": null }, field(&["Done", "Later"])] } } } });
        assert_eq!(option_names(&repo), ["Todo", "Done", "Later"]);
        assert_eq!(option_names(&json!({ "data": { "repositoryOwner": { "projectV2": field(&["A"]) } } })), ["A"]);
    }
}
