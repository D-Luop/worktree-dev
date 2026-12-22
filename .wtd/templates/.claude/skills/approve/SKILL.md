---
name: approve
description: >
  The user approved the plan: implement every remaining step without pausing between them. Use ONLY when
  the user invokes /approve or says "approved, go" / "implement the whole plan". Never on your own judgment.
allowed-tools: Read, Grep, Glob, Bash, Edit, Write
---

# Approve: implement the whole plan

For this run, this replaces the plan's "commit, push, then ask" after each step:

- **Don't pause between steps.** Finish one, update the plan, start the next.
- **Don't commit, stage or push**, unless the user's own instructions say to. They review the
  result as uncommitted changes in the Changes panel.
- Don't mark the worktree (`/pr`, `/done`), start a review, or deploy.

No plan, or nothing left unticked: say so (suggest `/begin`) and stop.

## For each unticked step

1. Read the step, the plan's Decisions and the docs it names. Implement it.
2. Check it: build, and run the tests it adds or affects.
3. In the plan: tick the box, add a Progress Log line, overwrite Handoff. Re-read the file first, since the
   user can tick boxes too.

Do the fixed tail steps too (tests, green build, comments, no stray helpers).

## Stop early only when

- going on would break a documented rule or one of the plan's Decisions;
- only the user can make a product decision that came up;
- the next action is destructive, or visible to others;
- the same problem has survived three different fixes.

Log it in the plan, then ask one clear question. Carry on after the answer; no new `/approve` needed.
Failing tests and compile errors are yours to fix.

## Finish

Summarise briefly: what was done, the test results, anything skipped and why, and failures that were there
before. Say whether the changes are uncommitted. Then stop.
