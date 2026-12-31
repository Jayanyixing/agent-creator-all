//! Cross-platform file identity, non-blocking regular open, and path helpers
//! shared across ac-tools, cad-dxf-rs, photoshop-mcp-rs, and sketchup-mcp-rs.
#![allow(dead_code)]

use std::fs::{self, File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(crate) type Id = (u64, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStat {
    pub id: Id,
    pub nlink: u64,
    pub size: u64,
    pub mtime: (i64, u32),
    pub ctime: (i64, u32),
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(h));
    }
    #[cfg(windows)]
    if let Some(h) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(h));
    }
    None
}

/// Writable temporary directory that also respects `TMPDIR` on Windows (preventing
/// `GetTempPathW` from falling back to unwritable `C:\Windows` when `TMP`/`TEMP` are unset).
pub(crate) fn temp_dir() -> PathBuf {
    #[cfg(windows)]
    {
        for key in ["TMP", "TEMP", "TMPDIR"] {
            if let Some(val) = std::env::var_os(key).filter(|v| !v.is_empty()) {
                let p = PathBuf::from(val);
                if p.is_dir() {
                    return p;
                }
            }
        }
    }
    std::env::temp_dir()
}

pub(crate) fn expand_home(s: &str) -> PathBuf {
    if s == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    } else if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(s)
}

pub(crate) fn is_dir_like_path(raw: &str) -> bool {
    raw.is_empty()
        || raw.ends_with('/')
        || raw.ends_with("/.")
        || raw.ends_with("/..")
        || raw.ends_with('\\')
        || raw.ends_with("\\.")
        || raw.ends_with("\\..")
        || matches!(raw, "." | "..")
}

pub(crate) fn open_read_nonblock(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NONBLOCK);
    opts.open(path)
}

#[cfg(unix)]
pub(crate) fn stat_from_meta(m: &fs::Metadata) -> FileStat {
    FileStat {
        id: (m.dev(), m.ino()),
        nlink: m.nlink(),
        size: m.size(),
        mtime: (m.mtime(), m.mtime_nsec() as u32),
        ctime: (m.ctime(), m.ctime_nsec() as u32),
    }
}

#[cfg(unix)]
pub(crate) fn stat_file(f: &File) -> io::Result<FileStat> {
    f.metadata().map(|m| stat_from_meta(&m))
}

#[cfg(unix)]
pub(crate) fn stat_path(path: &Path) -> io::Result<FileStat> {
    fs::metadata(path).map(|m| stat_from_meta(&m))
}

#[cfg(unix)]
pub(crate) fn lstat_path(path: &Path) -> io::Result<FileStat> {
    fs::symlink_metadata(path).map(|m| stat_from_meta(&m))
}

#[cfg(windows)]
fn stat_raw_handle(handle: windows_sys::Win32::Foundation::HANDLE) -> io::Result<FileStat> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let ino = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    let size = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
    let ft_to_i64 = |ft: FILETIME| -> i64 {
        (((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)) as i64
    };
    Ok(FileStat {
        id: (info.dwVolumeSerialNumber as u64, ino),
        nlink: info.nNumberOfLinks as u64,
        size,
        mtime: (ft_to_i64(info.ftLastWriteTime), 0),
        ctime: (ft_to_i64(info.ftCreationTime), 0),
    })
}

#[cfg(windows)]
pub(crate) fn stat_file(f: &File) -> io::Result<FileStat> {
    use std::os::windows::io::AsRawHandle;
    stat_raw_handle(f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE)
}

#[cfg(windows)]
fn stat_path_inner(path: &Path, follow_links: bool) -> io::Result<FileStat> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if !follow_links {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let res = stat_raw_handle(handle);
    unsafe { CloseHandle(handle) };
    res
}

#[cfg(windows)]
pub(crate) fn stat_path(path: &Path) -> io::Result<FileStat> {
    stat_path_inner(path, true)
}

#[cfg(windows)]
pub(crate) fn lstat_path(path: &Path) -> io::Result<FileStat> {
    stat_path_inner(path, false)
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        true
    }
}
