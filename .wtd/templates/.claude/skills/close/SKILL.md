---
name: close
description: >
  End THIS worktree's session and keep the worktree. Use when the user says close / stop / "end this
  session", or invokes /close. Does not remove the worktree or its branch.
allowed-tools: Bash
---

# Close this session

Say it's closing first: the command ends this session, so nothing you write afterwards is seen.

```
close
```

The worktree, branch and uncommitted changes stay, and opening it again resumes the conversation. Don't use
`agent rm`; that deletes the worktree.
