---
name: hold
description: >
  Put a worktree ON HOLD: end its session and list it under Held in the sidebar. Use when the user says
  to hold / park / pause / shelve this worktree, says it's blocked on something, or invokes /hold.
  Does not commit or push.
allowed-tools: Read, Edit, Bash
---

# Put a worktree on hold

1. If `.claude/plans/active-plan.md` exists, add one line on where it stopped and what it waits for.
2. Tell the user it's going on hold **before** the next step: that step ends this session.
3. `agent hold` (or `agent hold <repo> <name>` for another worktree). Opening the worktree again
   resumes the conversation and takes it off hold.
