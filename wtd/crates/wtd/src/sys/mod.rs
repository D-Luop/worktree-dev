//! Everything that asks the operating system about processes, memory, disks and detached children.
//! `windows.rs` and `unix.rs` export the same functions; callers never check the platform.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

/// A job's lifetime totals (including processes that already exited) and its current members.
#[derive(Debug, Clone, Default)]
pub struct JobSample {
    /// User + kernel time, 100ns units.
    pub cpu: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub pids: Vec<u32>,
}

/// One running process, from a single system-wide snapshot.
#[derive(Debug, Clone, Default)]
pub struct ProcSample {
    pub pid: u32,
    pub name: String,
    /// Creation time (opaque units); with `pid` it identifies a process across samples.
    pub created: i64,
    /// User + kernel time, 100ns units.
    pub cpu: u64,
    pub working_set: u64,
    pub private: u64,
}

pub struct DirEntry {
    pub name: String,
    pub dir: bool,
    /// Symlink / junction / other reparse point.
    pub reparse: bool,
    /// Same for every hard link to one file (within a volume).
    pub file_id: i64,
    /// Size on disk.
    pub allocated: u64,
}
