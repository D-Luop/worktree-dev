---
name: spawn
description: >
  Start another worktree with its own agent in the background, or check on and message the ones running. Use
  when the user asks to start / spin up / open another worktree, agent or branch, to hand something off or do
  it in parallel, asks what the other agents are doing, or invokes /spawn.
allowed-tools: Bash, Read, Write
---

# Start another worktree

Only when the user asks for it or agrees to it. Never to offload the task you were given here.

```
agent <repo> <branch> --detach --prompt "<instructions>"
agent <repo> <branch> --detach --prompt-file <file>        # longer ones
```

- `wtd repo ls` lists the repos. Name the branch the way that repo does (`feat/…`, `fix/…`).
- The other agent sees only your instructions and its repo. Include the goal, the files involved, the
  constraints and what "done" means.
- `--from <ref>` starts a new branch from something other than the default; `--account <a>` picks a login.

It gets its own row in the sidebar, and VS Code offers to open it. It works on its own and doesn't report back.
Tell the user what you started, where, and what it was asked to do.

If that worktree already has a conversation, your prompt becomes a message to it, which the user approves in
VS Code first.

# The other agents

```
agent list [--repo <repo>] [--status working|input|pr|done|…]
agent show <repo> <branch>          its branch, changes, ticket, plan and next step
agent tail <repo> <branch> [n]      the last n messages of its conversation
agent send <repo> <branch> "<text>" instructions for it (--file <path> for long ones)
```

Read `tail` before you `send`: it may be past that already. Show the user the exact message first. It is
delivered only after they approve it in VS Code, when that agent's turn ends. Never edit another worktree
yourself.
