---
name: preview
description: >
  Show the user content as a tab in the Worktree Changes panel: a markdown file under .claude/previews/,
  rendered, with a button that copies its source. Use when the user says "preview", invokes /preview, or
  asks for something to read or copy out (a ticket body, a PR comment, a summary, notes to hand off)
  rather than an answer in chat. HTML only when they ask for a visual mockup.
allowed-tools: Bash, Read, Write, Edit
---

# Preview

1. Write **`.claude/previews/<name>.md`** in the worktree root. The file name is the tab's label, so keep it
   short: `pr-comment.md`, `ticket.md`. One file per thing the user will copy.
2. Tell the user which tab to open: "It's in the `pr-comment` tab of the Changes panel."
3. To change it, edit the same file; the open tab follows. There is no command to run.

The user can hide a preview; that moves it to `.claude/previews/hidden/`. Don't put it back or delete it.

## Content

- **Only what they asked for.** The Copy button takes the whole file, so no preamble, no notes to the user,
  no "here is…". Those go in chat.
- **Terse.** Lead with the point, short bullets, one idea each. Cut anything the reader already knows.
- Plain markdown: headings, lists, checkboxes, tables, fenced code, quotes, links. Raw HTML shows as text,
  images as links, and mermaid as its source.
- Write code as `path/to/file.ext:12`; it becomes a link that opens the file.
- One line per paragraph or bullet; don't hard-wrap, since the text gets pasted elsewhere.

## Visual mockups (only when the user asks for one)

For a page, component or theme they want to *see*, write `.claude/previews/<name>.html` instead. It runs in a
sandbox with no network: inline the CSS and JS, use `data:` images, and attach events with
`addEventListener` (inline `onclick="…"` doesn't run). For a file elsewhere, `preview <file.html> [label]`
stages it from inside the worktree.
