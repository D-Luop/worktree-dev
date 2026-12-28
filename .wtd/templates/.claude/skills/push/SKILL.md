---
name: push
description: >
  Push this worktree branch's commits to origin, or to your fork when you can't push there. Use when the user says "push", "push it", "push to
  remote", or invokes /push. Just pushes committed work to the remote branch — it does not commit,
  review, or build.
allowed-tools: Bash
---

# Push this branch to its remote

1. Confirm you're on a branch (not detached): `git branch --show-current`. If empty (detached HEAD),
   stop and tell the user — there's nothing to push to.
2. Push the current branch, setting upstream on the first push (idempotent afterwards):
   ```
   wtd push
   ```
   It pushes to origin when you have write access. Otherwise it forks origin under your account once (the
   `fork` remote; origin stays upstream) and pushes there. It prints where it pushed. If it's rejected because the remote has newer commits, say so and offer to merge them. Never force-push
   unless the user asks for it.
3. Report the result concisely: the branch name and that it's pushed (or "everything up to date").
   - If `git status --porcelain` shows **uncommitted** changes, note that they were NOT pushed (only
     committed work is) — don't auto-commit.
   - If they want a pull request next: `/pr` prepares it.

That's it — just the push. Don't run a review or build unless the user asks.
