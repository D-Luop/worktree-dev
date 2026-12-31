//! A process hosted in a pseudo-terminal the daemon owns.
//!
//! Unlike ConPTY, a Unix pty keeps no screen: it only passes bytes along. So the daemon runs its own
//! terminal emulator on the output, which gives a re-attaching terminal its screen and scrollback back,
//! and answers the agent's terminal queries while no terminal is attached to do it.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::sys;

const SCROLLBACK: usize = 2000;

type Emit = Box<dyn Fn(&[u8]) -> bool + Send + Sync>;

pub struct Pty {
    master: File,
    input: mpsc::Sender<Vec<u8>>,
    pub job_name: String,
    pub pid: u32,
    size: Mutex<(u16, u16)>,
    term: Mutex<vt100::Parser<Extra>>,
    emit: Emit,
    ended: AtomicBool,
}

/// What the emulator doesn't model: modes to restore on re-attach, and queries waiting for an answer.
#[derive(Default)]
struct Extra {
    modes: BTreeMap<u16, bool>,
    /// Kitty keyboard flags, as pushed.
    keys: Vec<u16>,
    modify_other_keys: Option<u16>,
    replies: Vec<u8>,
}

impl vt100::Callbacks for Extra {
    fn unhandled_csi(&mut self, screen: &mut vt100::Screen, i1: Option<u8>, _i2: Option<u8>, params: &[&[u16]], c: char) {
        let p = |i: usize| params.get(i).and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c) {
            (Some(b'?'), 'h' | 'l') => {
                for m in params.iter().filter_map(|p| p.first()).filter(|m| [1004, 2031].contains(*m)) {
                    self.modes.insert(*m, c == 'h');
                }
            }
            (Some(b'>'), 'u') => self.keys.push(p(0)),
            (Some(b'<'), 'u') => {
                let n = self.keys.len().saturating_sub(p(0).max(1) as usize);
                self.keys.truncate(n);
            }
            (Some(b'>'), 'm') if p(0) == 4 => self.modify_other_keys = Some(p(1)),
            (Some(b'?'), 'u') => self.replies.extend(format!("\x1b[?{}u", self.keys.last().unwrap_or(&0)).bytes()),
            (None, 'n') if p(0) == 6 => {
                let (r, col) = screen.cursor_position();
                self.replies.extend(format!("\x1b[{};{}R", r + 1, col + 1).bytes());
            }
            (None, 'n') if p(0) == 5 => self.replies.extend(b"\x1b[0n"),
            (None, 'c') => self.replies.extend(b"\x1b[?62;22c"),
            _ => {}
        }
    }
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

fn new_term(cols: u16, rows: u16) -> vt100::Parser<Extra> {
    vt100::Parser::new_with_callbacks(nz(rows), nz(cols), SCROLLBACK, Extra::default())
}

/// The bytes that turn a blank terminal into `term`: scrollback, screen, input modes.
fn replay(term: &mut vt100::Parser<Extra>) -> Vec<u8> {
    let mut out = b"\x1b[2J\x1b[3J\x1b[H".to_vec();
    let (rows, cols) = term.screen().size();
    if term.screen().alternate_screen() {
        out.extend(b"\x1b[?1049h");
    } else {
        for back in (1..=term.screen().scrollback_len()).rev() {
            term.screen_mut().set_scrollback(back);
            let row = term.screen().rows_formatted(0, cols.get()).next().unwrap_or_default();
            out.extend(row.as_bytes());
            out.extend(b"\x1b[0m\r\n");
        }
        term.screen_mut().set_scrollback(0);
        // push the history out of view, or drawing the screen would overwrite its last page
        if out.len() > 11 {
            out.extend(std::iter::repeat_n(b'\n', rows.get() as usize));
        }
    }
    out.extend(term.screen().state_formatted().as_bytes());
    let x = term.callbacks();
    for (m, on) in &x.modes {
        out.extend(format!("\x1b[?{m}{}", if *on { 'h' } else { 'l' }).bytes());
    }
    if let Some(k) = x.keys.last() {
        out.extend(format!("\x1b[>{k}u").bytes());
    }
    if let Some(m) = x.modify_other_keys {
        out.extend(format!("\x1b[>4;{m}m").bytes());
    }
    out
}

/// `❯ 1. Yes` (Codex: `› 1. Yes`): a pointer at a numbered choice (a prompt being written has no number after the pointer).
fn is_menu(screen: &str) -> bool {
    screen.lines().any(|l| {
        let l = l.trim_start_matches([' ', '│']);
        l.strip_prefix(['❯', '›']).map(str::trim_start).and_then(|r| r.split_once('.')).is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }
}

impl Pty {
    /// Start `exe args…` on a new terminal of `cols`×`rows`. `on_output` gets every chunk it writes and
    /// says whether a terminal is attached to see it; `on_exit` runs once with the exit code after the
    /// process (and its output) ends.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        exe: &Path,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        cols: u16,
        rows: u16,
        tag: &str,
        on_output: impl Fn(&[u8]) -> bool + Send + Sync + 'static,
        on_exit: impl FnOnce(i32) + Send + 'static,
    ) -> Result<Arc<Pty>> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let (cols, rows) = (cols.max(20), rows.max(5));
        let (mut m, mut s) = (-1, -1);
        let ws = winsize(cols, rows);
        if unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &ws) } != 0 {
            return Err(std::io::Error::last_os_error()).context("openpty");
        }
        let (master, slave) = unsafe { (File::from_raw_fd(m), File::from_raw_fd(s)) };
        // openpty's descriptors are inheritable; other children of the daemon must not hold them open
        for f in [&master, &slave] {
            unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        }

        // unique across daemon restarts too, so an old session's leftovers never count as this one's
        let job_name = sys::job_name(&format!("host-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let mut cmd = Command::new(exe);
        cmd.args(args).current_dir(cwd).env_clear();
        cmd.envs(env.iter().filter(|(k, _)| !k.is_empty() && !k.contains('=') && !crate::session_env::is_session_var(k)).map(|(k, v)| (k, v)));
        if !env.iter().any(|(k, v)| k == "TERM" && !v.is_empty() && v != "dumb") {
            cmd.env("TERM", "xterm-256color");
        }
        cmd.env(sys::JOB_VAR, &job_name);
        if let Ok(dev) = crate::paths::dev_root() {
            cmd.env(sys::HOST_VAR, dev);
        }
        cmd.stdin(Stdio::from(slave.try_clone()?)).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                // own session with this pty as its controlling terminal, and default signal handling
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                Ok(())
            })
        };
        let mut child = cmd.spawn().with_context(|| format!("starting {}", exe.display()))?;
        drop(cmd); // closes our copies of the slave end, so the reader sees the last writer go

        let (input, rx) = mpsc::channel::<Vec<u8>>();
        let mut writer = master.try_clone()?;
        let mut reader = master.try_clone()?;
        let pty = Arc::new(Pty {
            master,
            input,
            job_name,
            pid: child.id(),
            size: Mutex::new((cols, rows)),
            term: Mutex::new(new_term(cols, rows)),
            emit: Box::new(on_output),
            ended: AtomicBool::new(false),
        });

        // a busy agent stops reading its input; only this thread waits for it
        std::thread::Builder::new().name(format!("pty-in-{tag}")).spawn(move || {
            for b in rx {
                if writer.write_all(&b).is_err() {
                    break;
                }
            }
        })?;
        let (done_tx, done) = mpsc::channel::<()>();
        let r = Arc::downgrade(&pty);
        std::thread::Builder::new().name(format!("pty-out-{tag}")).spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(n) if n > 0 => match r.upgrade() {
                        Some(p) => p.output(&buf[..n]),
                        None => break,
                    },
                    _ => break, // EIO: the last process on the terminal is gone
                }
            }
            let _ = done_tx.send(());
        })?;
        let w = pty.clone();
        std::thread::Builder::new().name(format!("pty-wait-{tag}")).spawn(move || {
            let code = child.wait().map(|s| s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0))).unwrap_or(1);
            w.ended.store(true, Ordering::Relaxed);
            // like a Windows job closing: what the agent left running ends with it
            let _ = sys::terminate_job(&w.job_name);
            let _ = done.recv_timeout(Duration::from_secs(2));
            on_exit(code);
        })?;
        Ok(pty)
    }

    /// Update the emulator and pass the bytes on, in one step so a replay can't interleave.
    fn output(&self, data: &[u8]) {
        let mut term = self.term.lock().unwrap_or_else(|p| p.into_inner());
        term.process(data);
        let replies = std::mem::take(&mut term.callbacks_mut().replies);
        let seen = (self.emit)(data);
        if !seen && !replies.is_empty() {
            let _ = self.input.send(replies);
        }
    }

    pub fn write(&self, data: &[u8]) -> std::io::Result<()> {
        if self.ended.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        self.input.send(data.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe.into())
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let (c, r) = (cols.max(20), rows.max(5));
        let mut size = self.size.lock().unwrap_or_else(|p| p.into_inner());
        if *size != (cols, rows) {
            *size = (cols, rows);
            self.term.lock().unwrap_or_else(|p| p.into_inner()).set_size(nz(r), nz(c));
            unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize(c, r)) };
        }
    }

    /// Redraw attached terminals from the emulator: a newly attached one starts blank.
    pub fn repaint(&self, cols: u16, rows: u16) {
        self.resize(cols, rows);
        let mut term = self.term.lock().unwrap_or_else(|p| p.into_inner());
        let screen = replay(&mut term);
        (self.emit)(&screen);
    }

    /// A list of choices is waiting for an answer.
    pub fn menu_open(&self) -> bool {
        is_menu(&self.term.lock().unwrap_or_else(|p| p.into_inner()).screen().contents())
    }

    /// It asked for mouse reports in the numbered form.
    pub fn numbered_mouse(&self) -> bool {
        self.term.lock().unwrap_or_else(|p| p.into_inner()).screen().mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Sgr
    }

    pub fn size(&self) -> (u16, u16) {
        *self.size.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Kill the whole process tree.
    pub fn kill(&self) {
        let job = self.job_name.clone();
        std::thread::spawn(move || sys::terminate_job(&job)); // it waits for a clean exit first
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn text(t: &vt100::Parser<Extra>) -> String {
        t.screen().contents()
    }

    #[test]
    fn knows_a_menu_from_a_prompt() {
        assert!(is_menu("Allow?\n│ ❯ 1. Yes\n│   2. No"));
        assert!(is_menu("› 1. Yes, proceed (y)\n  2. No"));
        assert!(!is_menu("❯ \n  ? for shortcuts") && !is_menu("❯ fix 1. and 2.") && !is_menu("1. a\n2. b"));
    }

    #[test]
    fn replay_restores_screen_scrollback_and_modes() {
        let mut a = new_term(40, 6);
        for i in 0..20 {
            a.process(format!("line {i}\r\n").as_bytes());
        }
        a.process(b"\x1b[31mred\x1b[0m\x1b[?2004h\x1b[?1004h\x1b[>1u\x1b[>4;2m\x1b[?1003h\x1b[?1006h");
        let bytes = replay(&mut a);
        let mut b = new_term(40, 6);
        b.process(&bytes);
        assert_eq!(text(&a), text(&b));
        assert!(b.screen().bracketed_paste() && b.screen().mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Sgr);
        assert_eq!((b.callbacks().modes.get(&1004), &b.callbacks().keys[..], b.callbacks().modify_other_keys), (Some(&true), &[1u16][..], Some(2)));
        b.screen_mut().set_scrollback(usize::MAX);
        assert!(text(&b).starts_with("line 0\n"), "{}", text(&b));

        a.process(b"\x1b[?1049h\x1b[Hfull screen");
        let mut c = new_term(40, 6);
        c.process(&replay(&mut a));
        assert!(c.screen().alternate_screen() && text(&c).starts_with("full screen"));
    }

    #[test]
    fn hosts_a_shell_and_answers_queries_while_detached() {
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let sink = out.clone();
        let (tx, rx) = mpsc::channel();
        let env = vec![("PATH".to_string(), std::env::var("PATH").unwrap()), ("CLAUDECODE".to_string(), "1".to_string())];
        // asks for the cursor position, then reports what it was told, its size and its environment
        let script = r#"stty raw -echo; printf 'ab\033[6n'; IFS= read -r -d R p; stty sane; printf '\r\npos%s size %s claude=[%s] term=%s\r\n' "${p#??}" "$(stty size)" "$CLAUDECODE" "$TERM"; sleep 60 & exit 7"#;
        let p = Pty::spawn(Path::new("bash"), &["-c".into(), script.into()], Path::new("/"), &env, 90, 25, "t", move |b| {
            sink.lock().unwrap().extend_from_slice(b);
            false
        }, move |code| { let _ = tx.send(code); })
        .unwrap();
        let start = Instant::now();
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), 7);
        assert!(start.elapsed() < Duration::from_secs(8));
        let s = String::from_utf8_lossy(&out.lock().unwrap()).to_string();
        assert!(s.contains("pos1;3 size 25 90 claude=[] term=xterm-256color"), "{s:?}");
        assert!(sys::job_sample(&p.job_name).is_none(), "the background sleep ended with its session");
        assert!(p.write(b"x").is_err());
    }
}
