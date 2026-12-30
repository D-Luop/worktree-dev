# Peers: one place to manage Windows and WSL sessions

Each side keeps its own daemon, worktrees, logins and hooks. A **peer** is another daemon that this one connects to and shows beside its own.

```
VS Code / wtd ── local daemon ── supervised child: `wtd.exe bridge` ── the peer's daemon
         └────── attach: its own `wtd.exe bridge` ────────────────────┘
```

- `wtd bridge [--start]` copies bytes between stdin/stdout and the local daemon: the same newline JSON, then the binary frames of an attached session. Errors go to stderr. `--start` starts the daemon unless the user stopped it.
- `.wtd/config.json`: `"peers": [{ "name": "windows", "command": ["/mnt/c/…/wtd.exe", "bridge", "--start"] }]`. `WTD_PEERS` (the same list as JSON) overrides it. The daemon re-reads it, so no restart.
- `daemon/peer.rs` keeps one child per peer: hello, subscribe, a ping after 15 s of silence, given up at 35 s, then retries from 1 s up to 60 s apart. A peer that can't work (wrong protocol, itself, a copy of another peer, garbage) is reported in `wtd peer ls` and Settings.

## Names

`app/feat/x` on the peer `windows` is `app@windows/feat/x`. A slug can't hold `@`, and everything that parses an id splits on the first `/`, so existing code reads it as a repo called `app@windows`. The row also has `peer`, `peer_path` (the folder as that side names it) and the peer's `platform`.

A daemon tells a peer only about its own worktrees, so two that list each other don't loop.

## What works across

| | |
|---|---|
| Open, attach, stop, hold, archive, remove, status, refresh | Yes. The peer does the work. |
| New session | Yes, with that side's repos and logins. An issue file or prompt is sent as text. |
| `agent list`, `show`, `tail`, `send`, `fresh` | Yes. |
| Groups | Yes, kept on the side where you made them. |
| Parents | A delegator here can own a peer's worktree; the peer doesn't hear of it. |
| Messages | Approved on the sending side, then handed over. To answer, the other side must list this one too. |
| Changes, ticket, plan, previews | When the folder can be reached (`/mnt/c/…`, `\\wsl.localhost\…`). Otherwise the panel says why. |
| Done on merge, resume after a limit, daily log, git identities | Each daemon does its own worktrees, by its own settings. |
| Review, preflight | No: run them on that side. |
| Account usage | Both sides, one entry per login; the other side's is asked for once a minute (`wtd peer accounts`). |
| CPU and memory, boards, the ticket and preview icons in the list | This side only. |

## Choices

- **An unreachable peer's rows stay, marked.** Removing them would drop them from groups and close the context you were working in, and hide the reason. After 5 s they are marked and no longer count as live. No dialogs; opening one says what is wrong and offers *Connect*.
- **Nothing local waits for a peer.** The link has its own threads. Slow requests (create, archive, remove) use a connection of their own.
- **A stopped distro is not booted in the background**, only by *Connect*, `wtd peer retry` or starting the daemon here. While connected, the link does keep the distro running.
- **WSL follows Windows.** An install reached with `wsl.exe … bridge --start` stops and restarts with the Windows daemon, and the link starts it. While the Windows daemon is stopped, no Windows command starts it. Not the other way round.
- **A daemon you stopped on its own side stays stopped.** Start it there. This side notices within a minute, or at once with *Connect*.
- **Attaching goes through the client's own bridge**, not through the local daemon, so typing doesn't share a pipe with anything and a local daemon restart doesn't end it.

## Security

Nothing listens on the network. Only the configured command is ever run here. Over the link, a peer can ask for a fixed list of fleet commands (`remote.rs`, `runnable`). Both sides run as you: a peer you add can do what you can.

## Still to check on real Windows

Only Linux to Linux has been run. The Windows code is type-checked. With an install on both sides:

1. **Detect.** In WSL, `wtd peer detect` lists the Windows install; in PowerShell it lists each running distro that has one. Add each, then `wtd peer test <name>` says ok.
2. **Interop.** Close every WSL terminal, open VS Code in WSL again, wait a minute. `wtd peer ls` still says connected (the daemon outlives the terminal whose interop socket it began with).
3. **Raw bytes, both ways.** Open a peer session, type accented letters and emoji, paste 200 lines, resize, use `Ctrl+C` and Shift+Enter. Nothing doubled, lost or turned into `\r\n`.
4. **Same name.** Create `test/one` in the same repo on both sides. Two rows, two terminals, and stopping one leaves the other.
5. **New Session** on the other side, from both sides: right account list, right folder, and the agent finds `git` and `claude` (the daemon's PATH when a bridge started it).
6. **Shells.** The bottom shell of a Windows worktree opened from WSL is PowerShell in that folder; the other way round it is the distro's shell.
7. **Changes** for a peer's worktree, both ways: files, diffs, commits. From WSL it runs `git.exe`; from Windows it reads `\\wsl.localhost\…`.
8. **Archive and remove** a Windows worktree from WSL while VS Code on Windows has a file of it open. It should let go, not fail with "in use".
9. **Stopped distro.** `wsl --terminate <distro>`: rows are marked within seconds, and `wsl -l -v` still says Stopped after five minutes. *Connect* boots it.
10. **Kill.** End `wtd.exe` in Task Manager: rows come back by themselves. After `wtd peer rm`, no `wsl.exe` or `wtd.exe bridge` is left.
11. **Update** one side while connected. The bridge must not keep `wtd.exe` locked, and the link returns.
12. **Tray and quick view** on Windows: peer sessions are listed, clicks open them, counts are right.
13. **The older WSL backend.** Worktrees made with `--platform wsl:<distro>` still open and archive. They belong to Windows, so WSL sees them as the Windows peer's.
