---
name: repo-review
description: >
  Audit a whole repo, not a diff, for duplication, security issues and bugs, then triage the findings. Use
  ONLY when the user asks for it: "audit this repo", "review the whole repo", or /repo-review.
allowed-tools: Read, Grep, Glob, Bash, Edit, Write
---

# Audit a whole repo

**Only when the user asks in their current message.** It is long and expensive. For this branch's changes, the
command is `/wt-review`.

1. **Run it in the background** (`run_in_background: true`; it takes many minutes) and wait for the notification:

   ```
   wtd review --repo                      # this worktree
   wtd review --repo <repo>[@<branch>]    # a fresh read-only checkout
   ```

   `--no-verify` skips the second, sceptical pass. The last line says where the report is.
2. **Read all of it**, including `## Adversarial pass`.
3. **Triage every finding** against the code itself: open each cited `file:line`. **Fix** is for real problems.
   **Ignore** needs a concrete reason: refuted, deliberate, or not worth it.
4. **Write the triage at the top of the report**, in the format of `/wt-review` step 4. In this worktree's
   report it replaces the "Pending" placeholder.
5. Give the counts in chat and ask whether to apply the Fix list. **Change no code until they say so.**
