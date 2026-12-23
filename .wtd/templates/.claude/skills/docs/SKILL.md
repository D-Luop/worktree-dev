---
name: docs
description: >
  Write a document, proposal, report, write-up or tracker as a page on the user's local docs site, with
  collapsible sections and tables they can edit in the browser. Use when the user asks for a document,
  proposal, report, brief or comparison to keep, or for something to track (status list, checklist,
  rollout), or invokes /docs. Not for a repo's own docs, which belong in that repo.
allowed-tools: Bash, Read, Write, Edit
---

# Write a document on the local docs site

1. **Create it:** `wtd docs new <slug> "Title" "One-line description"`. It prints the file and its address.
   `<group>/<slug>` puts it in a group. Check `wtd docs ls` first: the user may want an existing one changed.
2. **Edit the file.** It starts as a template showing the main building blocks: keep what fits, delete the
   rest. Companion pages go in the same folder (`brief.html` is served at `<slug>/brief`).
3. **Give the user the address** (`wtd docs url <slug>`). It is served on this machine only: don't copy
   the document anywhere else or publish it unless they ask.

If it says docs aren't being served, tell the user to start or restart the daemon; don't restart it yourself.

Lead with a short summary; put detail in collapsed sections and rows. Use the shared classes, not your own
`<style>` or `<script>`:

| Want | Markup |
|---|---|
| Section | `<details class="sec"><summary><h2>…</h2></summary>…</details>` (`open` to start open); subsection: `details.sec.sub` with an `h3` |
| Table | inside `div.table-wrap`; `td.wrap` for text that should wrap |
| Expandable row | `tr.expandable[tabindex=0]` followed by `tr.detail[hidden]`; `button.expand-all` in the `.table-wrap` |
| Filter buttons | `div.filter-bar > button[data-filter="x"]` before a table whose rows have `data-tags="x y"` (`data-filter=""` = all) |
| Labels | `.op-add`, `.op-change`, `.op-remove`, `.not-yet`; `tr.high` marks a high-priority row |
| Callout, note | `p.callout`, `p.note` |
| Code | `<pre><code>`: YAML, SQL and PromQL are highlighted |
| List of pages | `table.links` with the columns Page and What it's for |

**Anything the user will update is tracked data**, not text in the page:

- Fixed rows: `table[data-collection=x]`, `tr[data-id=y]`, `td[data-field=z][data-edit=select|text|textarea|date]`.
  Choices: `data-options="To do|Doing:change|Done:add|Blocked:remove"`. The cell's text is the default.
- Rows the user adds: `table[data-collection=x][data-dynamic]` with a `<template>` row, a `button[data-add=x]`
  and a `button[data-delete]` in the row.

Values are saved in the document's `data/<collection>.json`. Read that file for the current state. The user
may be editing, so change records through the API instead of the file:

```
curl -X PATCH -H 'Content-Type: application/json' -d '{"status":"Done"}' "$(wtd docs url <slug>)_api/<collection>/<id>"
```
