//! Wire protocol between `wtd daemon` and its clients (extension, CLI, hook, tray, MCP, `wtd run`).
//!
//! Transport: a per-user named pipe carrying newline-delimited JSON objects.
//! - Client → daemon: a [`Request`]. With an `id` it gets exactly one [`Response`]; without one it is a
//!   fire-and-forget notification (used by `wtd hook`).
//! - Daemon → client: [`Response`]s, plus [`Push`] events after `subscribe`: one `snapshot`, then
//!   `upsert` / `remove` / `metrics` as state changes. Every push carries the state `rev` it produced.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Account, Group, Message, Metrics, PeerInfo, Snapshot, Worktree};

pub const PROTOCOL_VERSION: u32 = 1;

/// `\\.\pipe\wtd-<user>`: one daemon per Windows user.
pub fn pipe_name(user: &str) -> String {
    let safe: String = user.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!(r"\\.\pipe\wtd-{safe}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Push {
    Snapshot { rev: u64, snapshot: Snapshot },
    Upsert { rev: u64, worktree: Worktree },
    Remove { rev: u64, id: String },
    Accounts { rev: u64, accounts: Vec<Account> },
    Metrics { rev: u64, metrics: Metrics },
    /// The full group list (order matters) after any group change.
    Groups { rev: u64, groups: Vec<Group> },
    /// Undelivered messages (pending approval or queued) after any message change.
    Messages { rev: u64, messages: Vec<Message> },
    /// A worktree is about to be archived or removed: clients close anything holding it open
    /// (terminals cwd'd in it, editors, file watches) before the daemon moves/deletes the folder.
    Release { id: String },
    /// A session (`by`) started another worktree's session in the background: tell the user.
    Started { id: String, by: String },
    /// The updater's state changed (see `wtd update status`): available / downloading / staged /
    /// applied, plus the update settings.
    Update { update: Value },
    /// The other daemons this one shows worktrees of (only sent when some are configured).
    Peers { rev: u64, peers: Vec<PeerInfo> },
    /// The daemon is shutting down (clients should show "stopped").
    Shutdown,
    /// Sent to a `wtd run` connection: end your session (terminate its job).
    Terminate,
}

/// Any line the daemon writes: a response or a push.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerLine {
    Response(Response),
    Push(Push),
}

pub mod method {
    /// `{client, protocol}` → `{protocol, version, dev_root, pid, docs: {url} | null}`.
    /// Also `{platform, distro, machine, instance}`. A client that says `client: "peer"` is another
    /// daemon: it isn't sent worktrees that come from this daemon's own peers.
    pub const HELLO: &str = "hello";
    /// `{metrics?: bool}` → `{}` then pushes on this connection.
    pub const SUBSCRIBE: &str = "subscribe";
    /// `{on: bool}` → `{}`: start/stop `metrics` pushes on this connection. The daemon samples
    /// resources only while at least one connection has them on.
    pub const METRICS_WATCH: &str = "metrics.watch";
    /// `{}` → `{}`: rescan disk usage now (the result arrives in the next `metrics` push).
    pub const RESOURCES_DISK_REFRESH: &str = "resources.disk_refresh";
    /// Notification from `wtd hook` after it applied a status change: [`super::HookParams`].
    pub const HOOK: &str = "hook";
    /// From `wtd run`, held for the session's lifetime: [`super::SessionParams`] → `{}`.
    /// The daemon may later push `{"event":"terminate"}` on that connection.
    pub const SESSION_REGISTER: &str = "session.register";
    /// `{id}` → `{}`: terminate a live session (kills its job → whole process tree).
    pub const SESSION_STOP: &str = "session.stop";
    /// `{}` → `[Worktree]`.
    pub const FLEET_LIST: &str = "fleet.list";
    /// `{id}` → `Worktree`.
    pub const FLEET_GET: &str = "fleet.get";
    /// `{id?}` → `{}`: rescan worktrees and re-check git (one, or all).
    pub const REFRESH: &str = "refresh";
    /// `{}` → `{}`, then the daemon exits.
    pub const SHUTDOWN: &str = "shutdown";

    // --- hosted sessions (Phase 3) ---
    /// `{dir, kind, account, program, exe, args, env, cols, rows}` → `{session, worktree, created}`;
    /// attaches to the worktree's hosted session if one is running, else starts it. The connection
    /// then carries binary frames (see daemon/host.rs). `started_by: <id>` announces a new one (`started`).
    pub const SESSION_SPAWN: &str = "session.spawn";
    /// `{id, by}` → `{}`: announce a session started on a peer (its own daemon doesn't know `by`).
    pub const SESSION_STARTED: &str = "session.started";
    /// `{worktree | dir, cols, rows}` → same, attach only.
    pub const SESSION_ATTACH: &str = "session.attach";

    // --- worktree lifecycle (Phase 4: the daemon owns these while it runs) ---
    /// `{id, force?, branch?}` → `{log: [..]}`: stop its session, release its watch, remove it.
    pub const WORKTREE_REMOVE: &str = "worktree.remove";
    /// `{id}` → `{path}`: stop its session, release its watch, move it under archive/.
    pub const WORKTREE_ARCHIVE: &str = "worktree.archive";

    // --- scheduled jobs (Phase 4: e.g. a review retried after a usage-limit reset) ---
    /// `{kind, args, at, key}` → `{id}`: run `wtd <kind> <args…>` at unix time `at` (one per kind+key).
    pub const JOB_SCHEDULE: &str = "job.schedule";
    /// `{}` → `{}`: the `automation` switches changed: re-read them, and check for merged PRs now.
    pub const AUTOMATION_REFRESH: &str = "automation.refresh";
    /// `{kind, key}` → `{}`: drop a scheduled job.
    pub const JOB_CANCEL: &str = "job.cancel";

    // --- groups (Phase 2) ---
    /// `{name}` → `{id}`
    pub const GROUP_CREATE: &str = "group.create";
    /// `{id, name?, collapsed?}` → `{}`
    pub const GROUP_UPDATE: &str = "group.update";
    /// `{id}` → `{}`: members return to Ungrouped
    pub const GROUP_DELETE: &str = "group.delete";
    /// `{ids: [..]}` → `{}`: new order
    pub const GROUP_REORDER: &str = "group.reorder";
    /// `{worktree, group: id|null}` → `{}`
    pub const GROUP_ASSIGN: &str = "group.assign";
    /// `{worktree, parent: delegate-id|null}` → `{}`: nest a worktree under the delegator that started it
    pub const WORKTREE_PARENT: &str = "worktree.parent";

    // --- agent messaging (Phase 2) ---
    /// `{from_dir, to, body}` → `{id, state}`: created `pending`, only the user releases it.
    /// `{from_user: true, to, body}` → `{id, state, live}`: from the user's own terminal, no approval.
    pub const MESSAGE_SEND: &str = "message.send";
    /// `{id, approve: bool, body?}` or `{ids: [..], approve: bool}` (bulk; non-pending ids skipped)
    /// → `{decided: [ids]}` (from the UI, on the user's decision)
    pub const MESSAGE_DECIDE: &str = "message.decide";
    /// `{worktree?}` → `[Message]` (sent and received, most recent first)
    pub const MESSAGE_LIST: &str = "message.list";

    // --- updates (installed builds) ---
    /// `{}` → the update status (also pushed to subscribers as `{"event":"update"}`).
    pub const UPDATE_STATUS: &str = "update.status";
    /// `{wait?: bool}` → the update status: check now (and download anything newer). With `wait`,
    /// answers once the check and download finish.
    pub const UPDATE_CHECK: &str = "update.check";
    /// `{force?: bool}` → `{}`: apply the staged update now (restarts the daemon). Without `force`,
    /// refused while hosted sessions are live.
    pub const UPDATE_APPLY: &str = "update.apply";

    // --- peers (another daemon's worktrees shown here, see docs/design/peers.md) ---
    // A worktree id of a peer (`app@windows/feat/x`) works in `session.stop`, `worktree.remove`,
    // `worktree.archive`, `worktree.parent`, `refresh`, `fleet.describe` and `fleet.read_file`: the
    // request is passed on. Attaching isn't: a client opens its own bridge for that.
    /// `{}` → `[PeerInfo]`.
    pub const PEER_LIST: &str = "peer.list";
    /// `{name?}` → `{}`: re-read the configured peers and reconnect the ones that are down, now.
    pub const PEER_RETRY: &str = "peer.retry";
    /// `{args: [..], issue?: md}` → `{code, stdout, stderr}`: run one of this side's own fleet commands
    /// (`wtd agent …`, `wtd archive …`), for a peer that has no other way to run them.
    pub const CLI_RUN: &str = "cli.run";
    /// `{from, to, body, instance, key}` → `{}`: a message the user already approved on the sending side.
    pub const MESSAGE_RELAY: &str = "message.relay";
    /// `{id}` → text: what `fleet_get` shows.
    pub const FLEET_DESCRIBE: &str = "fleet.describe";
    /// `{id, path}` → text: a file inside the worktree.
    pub const FLEET_READ_FILE: &str = "fleet.read_file";

    // --- platforms ---
    /// `{refresh?: bool}` → `[PlatformInfo]` (`wtd platforms`): windows plus each WSL distro and its
    /// tools. Cached for 60s; `refresh` re-detects.
    pub const PLATFORMS_LIST: &str = "platforms.list";
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookParams {
    /// Worktree root the hook resolved (absolute).
    pub dir: String,
    /// The event word (`tool`, `stop`, …).
    pub event: String,
    /// The status after applying the event.
    pub status: crate::status::Status,
    /// Whether the event changed the persisted state.
    pub changed: bool,
    /// While `limited`: unix seconds the limit resets (0 = unknown).
    #[serde(default)]
    pub resets_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionParams {
    /// Worktree root (absolute).
    pub dir: String,
    /// `agent` | `assistant` | `review` | `ask`.
    pub kind: String,
    /// Account name, if not the default.
    pub account: Option<String>,
    /// Named Job Object holding the session's process tree.
    pub job: String,
    /// Pid of the launched program (claude).
    pub pid: u32,
    /// Program name (`claude` | `codex`), for the roster.
    #[serde(default)]
    pub program: Option<String>,
}
