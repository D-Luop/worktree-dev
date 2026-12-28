---
name: ir
description: >
  Mark a worktree IN REVIEW. Use when the user says its PR is up for review / submitted / "in review",
  or invokes /ir. Pushes committed work and runs `agent ir` (🟨, between PR-ready and done). Does NOT
  open a PR or run a review.
allowed-tools: Read, Bash
---

# Mark a worktree in review

The milestone after `/pr` (ready) and before `/done` (merged). Run the steps in order.

1. `git status --short`: if there are uncommitted changes, name them and ask whether to commit them first.
2. `wtd push` (origin, or your fork when you can't push to origin). Never force-push; if it fails, report the error and carry on.
3. `agent ir`. It sticks until you edit source again, or `agent wip`.
4. Report in one line: marked, and what was pushed.
