fn window(fd: i32) -> Option<(u16, u16)> {
    let mut w: libc::winsize = unsafe { std::mem::zeroed() };
    (unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut w) } == 0 && w.ws_col > 0).then(|| (w.ws_col.max(20), w.ws_row.max(5)))
}

pub fn size() -> Option<(u16, u16)> {
    [libc::STDOUT_FILENO, libc::STDIN_FILENO, libc::STDERR_FILENO].into_iter().find_map(window)
}

/// Undo what a full-screen agent may have switched on, in case it ended without cleaning up: kitty
/// keys, mouse, focus and paste reporting, the alternate screen, a hidden cursor, colors.
const RESET: &[u8] = b"\x1b[<u\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?1049l\x1b[?25h\x1b[0m";

/// Raw terminal for the relay's lifetime; the original mode comes back on drop.
pub struct Raw(Option<libc::termios>);

impl Raw {
    pub fn enter() -> Raw {
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut t) != 0 {
                return Raw(None);
            }
            let mut raw = t;
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw);
            Raw(Some(t))
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(t) = &self.0 {
            write(RESET);
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSADRAIN, t) };
        }
    }
}

pub fn write(data: &[u8]) {
    let mut off = 0;
    while off < data.len() {
        let n = unsafe { libc::write(libc::STDOUT_FILENO, data[off..].as_ptr().cast(), data.len() - off) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if n <= 0 {
            return;
        }
        off += n as usize;
    }
}

/// Blocking read of whatever was typed; 0 at end of input.
pub fn read(buf: &mut [u8]) -> usize {
    loop {
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return n.max(0) as usize;
    }
}
