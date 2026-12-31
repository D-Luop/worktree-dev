---
name: begin
description: >
  Start work in this worktree: read the linked ticket and the repo's own docs, check the ticket's claims
  against the code, raise anything that conflicts, then write the plan. Use when the user says "begin",
  "start this ticket", "pick this up", or invokes /begin. Planning only: it writes no code.
allowed-tools: Read, Grep, Glob, Bash, Edit, Write
---

# Begin: ticket, docs, plan

Finish with a plan in `.claude/plans/active-plan.md` that the user can approve. **Don't edit source, commit
or push.** If a plan with unticked steps is already there, ask whether to refine or replace it.

## 1. The task

Read `github-issue-spec.md`: description, comments, linked PRs, review comments. Without that file, use CLAUDE.md
"Context / scope". Nothing there either: ask the user what the task is, and wait.

Note the acceptance criteria and anything ambiguous.

## 2. The rules

Read the repo's README, the README nearest the code you'll touch, and every doc that covers this kind of
change. Then read one existing example of the same kind of thing. Where they disagree, the doc wins.

## 3. Check the ticket

A bug report or a review comment is a claim, not a fact. For each one, read the code path and, where it's
cheap, reproduce it (existing tests, or a throwaway test you delete). Give each a verdict: confirmed, partly,
not reproduced, or can't tell and why.

## 4. Raise conflicts, and wait

Show the user one table, and get a decision on each row before planning:

| # | Ticket or code says | Doc or evidence says (`file:line`) | Recommendation |
|---|---|---|---|

Include unconfirmed claims, requests that go against a documented rule, and docs that contradict each other.
If there are none, say so in one line, name what you checked, and go on.

Then ask what's still open, one question at a time, each with your recommended answer. Never ask what the code
or docs can answer.

## 5. The plan

Write it as `/blueprint` STEP 3 describes, from `.claude/skills/blueprint/references/plan-template.md`. Put the
docs you read under Context, and each decision the user made under Decisions. A step that fixes a confirmed
problem says how you confirmed it, so the fix can be checked the same way.

## 6. Hand over

In a few lines: what the plan does, how many steps, what you couldn't confirm. Say it's in the **Plan** tab, and
that `/approve` implements all of it. Then stop.
