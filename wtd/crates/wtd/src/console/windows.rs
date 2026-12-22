use windows_sys::Win32::Foundation::{FALSE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{
    GetConsoleCP, GetConsoleMode, GetConsoleOutputCP, GetConsoleScreenBufferInfo, GetStdHandle, SetConsoleCP, SetConsoleMode,
    SetConsoleOutputCP, CONSOLE_SCREEN_BUFFER_INFO, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WRAP_AT_EOL_OUTPUT, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};

fn std_handle(id: u32) -> Option<HANDLE> {
    let h = unsafe { GetStdHandle(id) };
    (!h.is_null() && h != INVALID_HANDLE_VALUE).then_some(h)
}

pub fn size() -> Option<(u16, u16)> {
    let out = std_handle(STD_OUTPUT_HANDLE)?;
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    if unsafe { GetConsoleScreenBufferInfo(out, &mut info) } == FALSE {
        return None;
    }
    let w = info.srWindow;
    Some(((w.Right - w.Left + 1).max(20) as u16, (w.Bottom - w.Top + 1).max(5) as u16))
}

/// Raw VT console for the relay's lifetime; the original modes and code pages come back on drop.
pub struct Raw {
    input: Option<(HANDLE, u32)>,
    output: Option<(HANDLE, u32)>,
    cp: (u32, u32),
}

impl Raw {
    pub fn enter() -> Raw {
        unsafe {
            let cp = (GetConsoleCP(), GetConsoleOutputCP());
            SetConsoleCP(65001);
            SetConsoleOutputCP(65001);
            let mut input = None;
            if let Some(h) = std_handle(STD_INPUT_HANDLE) {
                let mut m = 0;
                if GetConsoleMode(h, &mut m) != FALSE {
                    // no line editing / echo / Ctrl+C processing: keys arrive as VT bytes (Ctrl+C = 0x03)
                    SetConsoleMode(h, ENABLE_VIRTUAL_TERMINAL_INPUT);
                    input = Some((h, m));
                }
            }
            let mut output = None;
            if let Some(h) = std_handle(STD_OUTPUT_HANDLE) {
                let mut m = 0;
                if GetConsoleMode(h, &mut m) != FALSE {
                    SetConsoleMode(h, ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN);
                    output = Some((h, m));
                }
            }
            Raw { input, output, cp }
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            if let Some((h, m)) = self.input {
                SetConsoleMode(h, m);
            }
            if let Some((h, m)) = self.output {
                SetConsoleMode(h, m);
            }
            SetConsoleCP(self.cp.0);
            SetConsoleOutputCP(self.cp.1);
        }
    }
}

/// Byte-exact console write (Rust's stdout rejects UTF-8 sequences split across chunks).
pub fn write(data: &[u8]) {
    let Some(h) = std_handle(STD_OUTPUT_HANDLE) else { return };
    let mut off = 0;
    while off < data.len() {
        let mut n = 0u32;
        if unsafe { WriteFile(h, data[off..].as_ptr(), (data.len() - off) as u32, &mut n, std::ptr::null_mut()) } == FALSE || n == 0 {
            return;
        }
        off += n as usize;
    }
}

/// Blocking read of whatever was typed; 0 at end of input.
pub fn read(buf: &mut [u8]) -> usize {
    let Some(h) = std_handle(STD_INPUT_HANDLE) else { return 0 };
    let mut n = 0u32;
    if unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) } == FALSE {
        return 0;
    }
    n as usize
}
