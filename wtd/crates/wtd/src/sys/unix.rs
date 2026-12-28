//! Linux: a "job" is every process carrying `WTD_JOB=<name>` in its environment. Children inherit it
//! even after `setsid`/double-forking, so it covers what process groups miss (agents start their tool
//! shells in new sessions). `spawn_detached` drops the marker, like leaving a Windows job.

use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use super::{DirEntry, JobSample, ProcSample};

pub const JOB_VAR: &str = "WTD_JOB";
/// The dev root whose daemon hosts the session.
pub const HOST_VAR: &str = "WTD_HOST";
/// How long a job's processes get to exit on SIGTERM before SIGKILL.
const TERM_GRACE: Duration = Duration::from_millis(1500);

pub fn job_name(tag: &str) -> String {
    format!("wtd-job-{tag}")
}

/// A job by name. Dropping it doesn't end the members; the session's owner calls `terminate_*`.
pub struct Handle(String);

/// Mark this process so everything it starts from now on belongs to the job.
pub fn enter_new_job(name: &str) -> std::io::Result<Handle> {
    std::env::set_var(JOB_VAR, name);
    Ok(Handle(name.to_string()))
}

fn all_pids() -> Vec<u32> {
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
}

/// Live members (zombies have an empty environment, so they don't count).
pub fn job_pids(name: &str) -> Vec<u32> {
    let want = format!("{JOB_VAR}={name}");
    all_pids()
        .into_iter()
        .filter(|p| std::fs::read(format!("/proc/{p}/environ")).is_ok_and(|e| e.split(|b| *b == 0).any(|v| v == want.as_bytes())))
        .collect()
}

/// A `claude` process working in `dir` that the daemon of `dev` doesn't host (another install's, or one
/// in a plain terminal).
pub fn foreign_session_in(dev: &Path, dir: &Path) -> Option<u32> {
    let dir = std::fs::canonicalize(dir).ok()?;
    let (job, host) = (format!("{JOB_VAR}="), format!("{HOST_VAR}="));
    let ours = |env: &[u8]| {
        let var = |k: &str| env.split(|b| *b == 0).find_map(|v| v.strip_prefix(k.as_bytes()));
        var(&job).is_some() && var(&host).is_none_or(|h| h == dev.as_os_str().as_encoded_bytes())
    };
    all_pids().into_iter().find(|p| {
        std::fs::read_to_string(format!("/proc/{p}/comm")).is_ok_and(|c| c.trim() == "claude")
            && std::fs::read_link(format!("/proc/{p}/cwd")).is_ok_and(|c| c == dir)
            && std::fs::read(format!("/proc/{p}/environ")).is_ok_and(|e| !ours(&e))
    })
}

/// Is this process part of an agent session: one we host, or any `claude` / `codex` further up?
pub fn in_session() -> bool {
    if std::env::var_os(JOB_VAR).is_some() {
        return true;
    }
    let mut pid = std::process::id();
    while let Some((name, f)) = stat(pid) {
        if matches!(name.as_str(), "claude" | "codex") {
            return true;
        }
        pid = match f.first() { Some(p) if *p > 1 => *p as u32, _ => return false };
    }
    false
}

fn signal(pids: &[u32], sig: i32) {
    for p in pids {
        unsafe { libc::kill(*p as i32, sig) };
    }
}

/// SIGTERM, a short grace, then SIGKILL for whatever is left (or was started meanwhile).
fn end(name: &str) -> bool {
    let me = std::process::id();
    let members = || job_pids(name).into_iter().filter(|p| *p != me).collect::<Vec<_>>();
    let first = members();
    if first.is_empty() {
        return false;
    }
    signal(&first, libc::SIGTERM);
    let start = Instant::now();
    while start.elapsed() < TERM_GRACE {
        std::thread::sleep(Duration::from_millis(50));
        if members().is_empty() {
            return true;
        }
    }
    for _ in 0..5 {
        let left = members();
        if left.is_empty() {
            break;
        }
        signal(&left, libc::SIGKILL);
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Kill every process in a job by name. `Ok(false)` if it has none.
pub fn terminate_job(name: &str) -> std::io::Result<bool> {
    Ok(end(name))
}

pub fn terminate_own_job(job: &Handle) {
    end(&job.0);
}

/// Fields of `/proc/<pid>/stat` after the parenthesised name (which may itself contain spaces).
fn stat(pid: u32) -> Option<(String, Vec<i64>)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (open, close) = (text.find('(')?, text.rfind(')')?);
    Some((text[open + 1..close].to_string(), text[close + 1..].split_whitespace().skip(1).map(|f| f.parse().unwrap_or(0)).collect()))
}

/// Clock ticks → 100ns units.
fn ticks(t: i64) -> u64 {
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    t.max(0) as u64 * (10_000_000 / hz)
}

pub fn job_sample(name: &str) -> Option<JobSample> {
    let pids = job_pids(name);
    if pids.is_empty() {
        return None;
    }
    let mut s = JobSample::default();
    for p in &pids {
        if let Some((_, f)) = stat(*p) {
            // own time + reaped children's, so finished commands keep counting through their parent
            s.cpu += (10..14).filter_map(|i| f.get(i)).map(|t| ticks(*t)).sum::<u64>();
        }
        for l in std::fs::read_to_string(format!("/proc/{p}/io")).unwrap_or_default().lines() {
            match l.split_once(": ") {
                Some(("read_bytes", v)) => s.read_bytes += v.parse::<u64>().unwrap_or(0),
                Some(("write_bytes", v)) => s.write_bytes += v.parse::<u64>().unwrap_or(0),
                _ => {}
            }
        }
    }
    s.pids = pids;
    Some(s)
}

/// Every process on the machine: name, CPU time, memory.
pub fn processes() -> Vec<ProcSample> {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    all_pids()
        .into_iter()
        .filter_map(|pid| {
            let (name, f) = stat(pid)?;
            let mem: Vec<u64> = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?.split_whitespace().map(|v| v.parse().unwrap_or(0)).collect();
            let (rss, shared) = (mem.get(1).copied().unwrap_or(0), mem.get(2).copied().unwrap_or(0));
            Some(ProcSample {
                pid,
                name,
                created: f.get(18).copied().unwrap_or(0),
                cpu: ticks(f.get(10).copied().unwrap_or(0) + f.get(11).copied().unwrap_or(0)),
                working_set: rss * page,
                private: rss.saturating_sub(shared) * page,
            })
        })
        .collect()
}

/// (idle, busy) machine time summed over all cores, 100ns units.
pub fn system_times() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/stat").unwrap_or_default();
    let f: Vec<i64> = text.lines().next().unwrap_or("").split_whitespace().skip(1).take(8).map(|v| v.parse().unwrap_or(0)).collect();
    if f.len() < 5 {
        return (0, 0);
    }
    let idle = f[3] + f[4]; // idle + iowait
    (ticks(idle), ticks(f.iter().sum::<i64>() - idle))
}

/// A directory's entries with inode numbers and allocated sizes. Empty if it can't be read.
pub fn list_dir(dir: &Path) -> Vec<DirEntry> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?; // doesn't follow links
            Some(DirEntry {
                name: e.file_name().to_string_lossy().into(),
                dir: m.is_dir(),
                reparse: m.file_type().is_symlink(),
                file_id: m.ino() as i64,
                allocated: if m.is_dir() { 0 } else { m.blocks() * 512 },
            })
        })
        .collect()
}

/// (free, total) bytes on the volume holding `path`.
#[allow(clippy::unnecessary_cast)]
pub fn disk_space(path: &Path) -> (u64, u64) {
    let Ok(p) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else { return (0, 0) };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(p.as_ptr(), &mut s) } != 0 {
        return (0, 0);
    }
    (s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64)
}

/// (total MB, used MB)
pub fn system_shutting_down() -> bool {
    false
}

/// Unix seconds the machine started.
pub fn boot_time() -> i64 {
    let up = std::fs::read_to_string("/proc/uptime").ok().and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0);
    crate::daemon::now() - up as i64
}

/// This process's resident anonymous memory, in bytes.
pub fn own_private_bytes() -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines().find_map(|l| l.strip_prefix("RssAnon:")?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
}

pub fn system_memory_mb() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0);
    let (total, free) = (kb("MemTotal:") / 1024, kb("MemAvailable:") / 1024);
    (total, total.saturating_sub(free))
}

extern "C" fn swallow(_: i32) {}

/// Keep Ctrl+C meant for the child (claude) from killing the wrapper. A handler, not SIG_IGN: handlers
/// reset on exec, so the child still sees Ctrl+C normally.
pub fn ignore_ctrl_c_in_this_process() {
    unsafe { libc::signal(libc::SIGINT, swallow as *const () as libc::sighandler_t) };
}

/// Start a process in its own session and outside the caller's job, so it outlives the terminal or
/// agent session it was started from.
pub fn spawn_detached(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    cmd.env_remove(JOB_VAR);
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
    cmd.spawn()
}

/// Windows opens a console per helper process unless told not to; nothing to do here.
pub fn no_window(cmd: &mut Command) -> &mut Command {
    cmd
}

pub fn code_command() -> Command {
    Command::new("code")
}

/// Seconds the local clock is ahead of UTC.
pub fn local_offset() -> i64 {
    local_offset_at(unsafe { libc::time(std::ptr::null_mut()) } as i64)
}

/// The same at another moment (unix seconds): daylight saving may have differed.
pub fn local_offset_at(t: i64) -> i64 {
    unsafe {
        let now = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff as i64
    }
}

/// Ring the bell of the terminal this process runs in (its stdout may be captured).
pub fn ring_terminal_bell() {
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = std::io::Write::write_all(&mut tty, b"\x07");
    }
}

pub fn link_dir(link: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Remove a folder link, not what it points at.
pub fn unlink_dir(link: &Path) -> std::io::Result<()> {
    std::fs::remove_file(link)
}

/// Only Windows refuses to move or delete a folder some process is working in, so the user's own
/// shells are left alone here.
pub fn kill_processes_in(_dir: &Path) -> Vec<u32> {
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(5), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_job_holds_children_that_left_the_process_group() {
        let name = job_name(&format!("test-{}", std::process::id()));
        // the grandchild runs in its own session and ignores SIGTERM
        let mut c = Command::new("sh")
            .args(["-c", "setsid sh -c 'trap \"\" TERM; while :; do sleep 0.1; done' & wait"])
            .env(JOB_VAR, &name)
            .spawn()
            .unwrap();
        wait("members", || job_pids(&name).len() >= 2);
        assert!(job_sample(&name).unwrap().pids.contains(&c.id()));
        assert!(terminate_job(&name).unwrap());
        c.wait().unwrap();
        wait("all gone", || job_pids(&name).is_empty());
        assert!(!terminate_job(&name).unwrap());
        assert!(job_sample(&name).is_none());
    }

    #[test]
    fn detached_children_leave_the_job() {
        let name = job_name(&format!("detach-{}", std::process::id()));
        let mut c = spawn_detached(Command::new("sleep").arg("5").env(JOB_VAR, &name)).unwrap();
        assert!(job_pids(&name).is_empty());
        c.kill().unwrap();
        c.wait().unwrap();
    }

    #[test]
    fn process_snapshot_finds_this_process() {
        let me = processes().into_iter().find(|p| p.pid == std::process::id()).expect("own pid in the snapshot");
        assert!(me.working_set > 1 << 20 && me.private > 0 && me.created > 0);
        let (idle, busy) = system_times();
        assert!(idle > 0 && busy > 0);
        let (free, total) = disk_space(Path::new("/"));
        assert!(total > free && free > 0);
        let (total, used) = system_memory_mb();
        assert!(total > used && used > 0);
    }

    #[test]
    fn finds_a_claude_session_hosted_elsewhere() {
        let t = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("wtd-foreign-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        // a link, not a copy: running a file just written fails if another test forks meanwhile
        std::os::unix::fs::symlink("/bin/sh", t.join("claude")).unwrap();
        let dev = Path::new("/ours");
        let run = |env: &[(&str, &str)]| {
            let mut c = Command::new(t.join("claude"));
            c.args(["-c", "read x"]).stdin(std::process::Stdio::piped()).current_dir(&t).env_remove(JOB_VAR).env_remove(HOST_VAR).envs(env.iter().copied());
            let mut p = c.spawn().unwrap();
            std::thread::sleep(Duration::from_millis(100));
            let found = foreign_session_in(dev, &t) == Some(p.id());
            let _ = (p.kill(), p.wait());
            found
        };
        assert!(run(&[]), "a plain terminal");
        assert!(run(&[(JOB_VAR, "x"), (HOST_VAR, "/theirs")]), "another install");
        assert!(!run(&[(JOB_VAR, "x"), (HOST_VAR, "/ours")]));
        std::fs::remove_dir_all(&t).ok();
    }
}
