---
name: reset-worktree
description: >
  Empty this scratch worktree for the next experiment: undo uncommitted edits, delete untracked files and
  previews. Only for worktrees under worktrees/scratch/. Use when the user asks to reset, wipe or clean out
  the scratch worktree, or invokes /reset-worktree.
allowed-tools: Bash
---

# Reset a scratch worktree

1. `wtd reset-worktree` lists what would go and deletes nothing. If it refuses, tell the user why and stop:
   never do the same by hand with `rm` or `git clean`.
2. Show the user the list and ask. It can't be undone.
3. On a yes: `wtd reset-worktree --yes`, then say in one line what was removed.

Commits, the plan, CLAUDE.md, git-ignored files and repos cloned inside it stay.
