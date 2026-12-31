//! Both comparison commands publish a complete set. Never truncate a destination
//! or follow a final link, even when the caller opted into replacement.
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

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
pub(crate) fn stat_file(f: &File) -> std::io::Result<FileStat> {
    f.metadata().map(|m| stat_from_meta(&m))
}

#[cfg(unix)]
pub(crate) fn stat_path(path: &Path) -> std::io::Result<FileStat> {
    fs::metadata(path).map(|m| stat_from_meta(&m))
}

#[cfg(unix)]
pub(crate) fn lstat_path(path: &Path) -> std::io::Result<FileStat> {
    fs::symlink_metadata(path).map(|m| stat_from_meta(&m))
}

#[cfg(windows)]
fn stat_raw_handle(handle: windows_sys::Win32::Foundation::HANDLE) -> std::io::Result<FileStat> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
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
pub(crate) fn stat_file(f: &File) -> std::io::Result<FileStat> {
    use std::os::windows::io::AsRawHandle;
    stat_raw_handle(f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE)
}

#[cfg(windows)]
fn stat_path_inner(path: &Path, follow_links: bool) -> std::io::Result<FileStat> {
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
        return Err(std::io::Error::last_os_error());
    }
    let res = stat_raw_handle(handle);
    unsafe { CloseHandle(handle) };
    res
}

#[cfg(windows)]
pub(crate) fn stat_path(path: &Path) -> std::io::Result<FileStat> {
    stat_path_inner(path, true)
}

#[cfg(windows)]
pub(crate) fn lstat_path(path: &Path) -> std::io::Result<FileStat> {
    stat_path_inner(path, false)
}

pub(crate) fn open_read_nonblock(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NONBLOCK);
    opts.open(path)
}

pub fn expand(s: &str) -> PathBuf {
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

fn err(path: &Path, message: impl std::fmt::Display) -> String {
    format!("{}: {message}", path.display())
}

pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    if is_dir_like_path(&path.to_string_lossy()) || !path.is_file() {
        return Err(err(path, "expected an existing regular input file"));
    }
    let mut f = open_read_nonblock(path).map_err(|e| err(path, e))?;
    let meta = f.metadata().map_err(|e| err(path, e))?;
    if !meta.is_file() {
        return Err(err(path, "not a regular file"));
    }
    let before = stat_file(&f).map_err(|e| err(path, e))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve(meta.len() as usize)
        .map_err(|e| err(path, e))?;
    f.read_to_end(&mut bytes).map_err(|e| err(path, e))?;
    let after = stat_file(&f).map_err(|e| err(path, e))?;
    if meta.len() != bytes.len() as u64
        || before.size != after.size
        || before.mtime != after.mtime
        || before.ctime != after.ctime
    {
        return Err(err(path, "input changed while reading"));
    }
    Ok(bytes)
}

fn existing(path: &Path) -> Result<Option<(fs::Metadata, FileStat)>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            let st = lstat_path(path).map_err(|e| err(path, e))?;
            Ok(Some((m, st)))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(path, e)),
    }
}

pub struct Outputs {
    dir: PathBuf,
    original_dir: Option<Id>,
    files: Vec<(String, Option<Id>)>,
    temp: TempDir,
}
impl Outputs {
    pub fn new(
        dir: &Path,
        names: &[&str],
        inputs: &[PathBuf],
        overwrite: bool,
    ) -> Result<Self, String> {
        if dir.as_os_str().is_empty() {
            return Err("Empty output directory".into());
        }
        // POSIX lstat follows a directory link if the path ends in "/".
        // Rebuild from components to drop trailing separators but preserve
        // "..": removing it lexically could change the meaning after a link.
        let absolute: PathBuf = std::path::absolute(dir)
            .map_err(|e| err(dir, e))?
            .components()
            .collect();
        let leaf = absolute
            .file_name()
            .ok_or("Missing output directory name")?;
        let parent = absolute.parent().ok_or("Output needs a parent directory")?;
        // Never synthesize a missing directory just to walk back out of it.
        // Existing "../" paths are valid, including through a parent alias.
        if let Some(up) = parent.ancestors().find(|p| p.ends_with("..")) {
            up.canonicalize().map_err(|e| err(up, e))?;
        }
        let original_dir = existing(&absolute)?
            .map(|(m, st)| {
                if m.is_dir() {
                    Ok(st.id)
                } else {
                    Err(err(dir, "output must be a directory, not a file or link"))
                }
            })
            .transpose()?;
        let dir = absolute.as_path();
        // Both modes own overlay.png. Replacing it under a report from the
        // other mode would silently associate a new image with an old result.
        let other = if names.contains(&"report.json") {
            "differences.json"
        } else {
            "report.json"
        };
        if names.contains(&"overlay.png") && existing(&dir.join(other))?.is_some() {
            return Err(err(
                dir,
                "already contains another comparison report; use a separate output directory",
            ));
        }
        let mut protected = HashSet::new();
        for p in inputs {
            let m = fs::metadata(p).map_err(|e| err(p, e))?;
            if !m.is_file() {
                return Err(err(p, "expected a regular input file"));
            }
            let st = stat_path(p).map_err(|e| err(p, e))?;
            protected.insert(st.id);
        }
        let mut files = Vec::new();
        for name in names {
            if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name))
                || files.iter().any(|(n, _)| n == name)
            {
                return Err(format!("Invalid or duplicate output name: {name}"));
            }
            let p = dir.join(name);
            let id = if let Some((m, st)) = existing(&p)? {
                if !m.is_file() || protected.contains(&st.id) || st.nlink > 1 {
                    return Err(err(
                        &p,
                        "output conflicts with an input, link, or non-regular file",
                    ));
                }
                if !overwrite {
                    return Err(err(&p, "output already exists"));
                }
                Some(st.id)
            } else {
                None
            };
            files.push((name.to_string(), id));
        }
        // All output names and inputs are checked before changing any directory.
        fs::create_dir_all(parent).map_err(|e| err(parent, e))?;
        let dir = parent
            .canonicalize()
            .map_err(|e| err(parent, e))?
            .join(leaf);
        if existing(&dir)?.map(|(_, st)| st.id) != original_dir {
            return Err(err(&dir, "directory changed before staging"));
        }
        let volume = if original_dir.is_some() {
            dir.as_path()
        } else {
            parent
        };
        let temp = tempfile::Builder::new()
            .prefix(".ac-compare-")
            .tempdir_in(volume)
            .map_err(|e| err(volume, e))?;
        Ok(Self {
            dir,
            original_dir,
            files,
            temp,
        })
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn stage(&self) -> &Path {
        self.temp.path()
    }
    pub fn commit(self) -> Result<(), String> {
        for (n, _) in &self.files {
            let p = self.stage().join(n);
            if !existing(&p)?.is_some_and(|(m, _)| m.is_file() && m.len() > 0) {
                return Err(err(&p, "missing or empty staged artifact"));
            }
        }
        if existing(&self.dir)?.map(|(_, st)| st.id) != self.original_dir {
            return Err(err(&self.dir, "directory changed before publication"));
        }
        if self.original_dir.is_none() {
            return rename_new(self.stage(), &self.dir).map_err(|e| err(&self.dir, e));
        }
        let mut saved = Vec::new();
        let mut created = Vec::new();
        let result = (|| {
            for (n, old) in &self.files {
                let dst = self.dir.join(n);
                let current = existing(&dst)?;
                if current.as_ref().map(|(_, st)| st.id) != *old
                    || current
                        .as_ref()
                        .is_some_and(|(m, st)| !m.is_file() || st.nlink != 1)
                {
                    return Err(err(&dst, "destination changed during publication"));
                }
                if old.is_some() {
                    let bak = self.stage().join(format!(".old-{n}"));
                    fs::rename(&dst, &bak).map_err(|e| err(&dst, e))?;
                    saved.push((dst.clone(), bak));
                }
                rename_new(&self.stage().join(n), &dst).map_err(|e| err(&dst, e))?;
                created.push(dst);
            }
            Ok(())
        })();
        if let Err(e) = result {
            let mut failed = false;
            for p in created.iter().rev() {
                failed |= fs::remove_file(p).is_err();
            }
            for (p, bak) in saved.iter().rev() {
                failed |= rename_new(bak, p).is_err();
            }
            if failed {
                return Err(format!(
                    "{e}. Recovery files retained at {}",
                    self.temp.keep().display()
                ));
            }
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn rename_new(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(src.as_os_str().as_bytes())?;
    let b = CString::new(dst.as_os_str().as_bytes())?;
    // Both paths are on the destination volume. RENAME_EXCL also handles directories.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
fn rename_new(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_file() {
        return fs::hard_link(src, dst);
    }
    if dst.symlink_metadata().is_ok() {
        return Err(ErrorKind::AlreadyExists.into());
    }
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn invalid_directory_paths_never_stage_or_create_parents() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let target = dir.join("target");
        fs::create_dir(&target).unwrap();
        symlink(&target, dir.join("link")).unwrap();
        symlink("missing", dir.join("dangling")).unwrap();
        fs::write(dir.join("file"), b"keep").unwrap();
        // Force a distinct timestamp even on filesystems with coarse granularity.
        fs::File::open(&target)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
            .unwrap();
        let before = fs::metadata(&target).unwrap().modified().unwrap();
        let names = ["overlay.png", "differences.json"];
        for name in [
            "link/",
            "link/.",
            "link///",
            "dangling/",
            "ghost/nested/..",
            "ghost/nested/../out",
            "file/dir",
        ] {
            assert!(
                Outputs::new(&dir.join(name), &names, &[], true).is_err(),
                "{name}"
            );
        }
        assert_eq!(before, fs::metadata(&target).unwrap().modified().unwrap());
        assert!(Outputs::new(
            &dir.join("ghost/nested/out"),
            &names,
            &[dir.join("missing")],
            true
        )
        .is_err());
        assert!(!dir.join("ghost").exists());
        assert!(!dir.join("missing").exists());
        let output = Outputs::new(&dir.join("target/../ok/"), &names, &[], false).unwrap();
        assert_eq!(output.dir(), dir.canonicalize().unwrap().join("ok"));
    }

    #[test]
    fn distinct_report_sets_cannot_share_an_overlay() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("overlay.png"), b"original").unwrap();
        for (one, other) in [
            ("report.json", "differences.json"),
            ("differences.json", "report.json"),
        ] {
            fs::write(dir.join(one), b"{}").unwrap();
            assert!(Outputs::new(dir, &["overlay.png", other], &[], true).is_err());
            assert_eq!(fs::read(dir.join("overlay.png")).unwrap(), b"original");
            fs::remove_file(dir.join(one)).unwrap();
        }
    }
    #[test]
    fn a_late_conflict_restores_prior_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("overlay.png"), b"old").unwrap();
        let names = ["overlay.png", "differences.json"];
        let batch = Outputs::new(dir, &names, &[], true).unwrap();
        for n in names {
            fs::write(batch.stage().join(n), b"new").unwrap();
        }
        fs::write(dir.join("differences.json"), b"other").unwrap();
        assert!(batch.commit().is_err());
        assert_eq!(fs::read(dir.join("overlay.png")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("differences.json")).unwrap(), b"other");
    }
}
