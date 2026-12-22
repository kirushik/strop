//! What we believe the file on disk holds, and the one write that is allowed
//! to replace it.
//!
//! The `.strop` path is shared ground: a sync client, a backup restore, a
//! second machine, another Strop can all write there between two of our
//! saves. A save that never looks buries their work and reports success. So
//! every write of the open document goes through `DiskCopy::write`, which
//! replaces only bytes we have already seen — read at open, or written by
//! us — and refuses with `ChangedOnDisk` for anything else.
//!
//! The usual save costs one `stat`. Only when that disagrees is the file
//! read and compared by content, so a touch, or a sync client laying the
//! very same bytes back down, is not mistaken for a change.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The refusal: the file holds something this process has never seen.
#[derive(Debug)]
pub struct ChangedOnDisk;

impl std::fmt::Display for ChangedOnDisk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the file was changed outside this window")
    }
}

impl std::error::Error for ChangedOnDisk {}

/// Did this save fail because someone else wrote the file?
pub fn is_changed_on_disk(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<ChangedOnDisk>())
}

/// Cheap identity of a file version. Equal stamps mean "nobody wrote since";
/// unequal ones mean only "look closer".
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    inode: u64,
}

impl Stamp {
    /// `None` where the filesystem reports no mtime: such a file is compared
    /// by content every time.
    fn of(meta: &fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self { len: meta.len(), modified: meta.modified().ok()?, inode })
    }
}

/// The version of the file this process has seen. `Default` is "no file".
#[derive(Debug, Default)]
pub(crate) struct DiskCopy {
    seen: Option<u64>,
    stamp: Option<Stamp>,
    /// Bytes of a write that reported failure. It may have failed AFTER the
    /// replace (the directory fsync), so finding them there is not news.
    attempted: Option<u64>,
}

impl DiskCopy {
    pub(crate) fn read(path: &Path) -> io::Result<(Self, Vec<u8>)> {
        // Stat first: a write landing between the two leaves a stale stamp,
        // and a stale stamp only costs the next save a closer look.
        let stamp = Stamp::of(&fs::metadata(path)?);
        let bytes = fs::read(path)?;
        let copy = Self { seen: Some(fingerprint(&bytes)), stamp, attempted: None };
        Ok((copy, bytes))
    }

    pub(crate) fn exists(&self) -> bool {
        self.seen.is_some()
    }

    /// Replace the file, unless it holds something we have never seen.
    pub(crate) fn write(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.check(path)?;
        let ours = fingerprint(bytes);
        self.attempted = Some(ours);
        atomic_write(path, bytes)?;
        *self = Self {
            seen: Some(ours),
            stamp: fs::metadata(path).ok().as_ref().and_then(Stamp::of),
            attempted: None,
        };
        Ok(())
    }

    fn check(&mut self, path: &Path) -> io::Result<()> {
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            // Nothing there, nothing to bury.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let stamp = Stamp::of(&meta);
        if stamp.is_some() && stamp == self.stamp {
            return Ok(());
        }
        let found = Some(fingerprint(&fs::read(path)?));
        if found == self.seen || found == self.attempted {
            self.stamp = stamp;
            return Ok(());
        }
        Err(io::Error::other(ChangedOnDisk))
    }

    /// Copy whatever the file holds now into `dir`, and only then count it
    /// as seen — so the next save may replace it. `None`: nothing was there.
    pub(crate) fn set_aside(
        &mut self,
        path: &Path,
        dir: &Path,
        label: &str,
    ) -> io::Result<Option<PathBuf>> {
        let (seen, bytes) = match Self::read(path) {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                *self = Self::default();
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let aside = write_beside(path, dir, label, &bytes)?;
        *self = seen;
        Ok(Some(aside))
    }
}

/// Write `bytes` into `dir` as "name (label).ext", numbering past any file
/// already there. Never replaces anything.
pub(crate) fn write_beside(
    path: &Path,
    dir: &Path,
    label: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut n = 1u32;
    loop {
        let name = match n {
            1 => format!("{stem} ({label}){ext}"),
            n => format!("{stem} ({label} {n}){ext}"),
        };
        let candidate = dir.join(name);
        match fs::File::options().write(true).create_new(true).open(&candidate) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| file.sync_all());
                if let Err(e) = written {
                    drop(file);
                    let _ = fs::remove_file(&candidate); // ours, and half-made
                    return Err(e);
                }
                fsync_dir(dir)?;
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Content fingerprint (not cryptographic — it only ever compares bytes this
/// process read or wrote itself).
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Temp file, fsync, rename, directory fsync: the path holds the old bytes
/// or the new ones, never a torn mixture.
///
/// A symlink is followed first — renaming over it would replace the LINK and
/// strand the document it points at — and the existing file's permissions
/// carry over, so a private manuscript stays private.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::store::backup_boundary("save")?;
    let target = follow_link(path);
    let tmp = sidecar_path(&target, ".tmp");
    let mut file = fs::File::create(&tmp)?;
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(&target) {
        // Best effort: some mounts (FAT, FUSE) have no modes to keep.
        let _ = file.set_permissions(meta.permissions());
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    atomic_replace(&tmp, &target)?;
    if let Some(dir) = target.parent() {
        fsync_dir(dir)?;
    }
    Ok(())
}

fn follow_link(path: &Path) -> PathBuf {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return path.to_owned();
    }
    fs::canonicalize(path).unwrap_or_else(|_| {
        // Dangling: the write should bring its target into being.
        fs::read_link(path)
            .map(|to| path.parent().unwrap_or(Path::new("")).join(to))
            .unwrap_or_else(|_| path.to_owned())
    })
}

pub(crate) fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Directory fsync, the `atomic_write` convention: on Unix the directory
/// entry must reach disk before a new file's existence is durable. Windows
/// cannot open a directory as a file and NTFS exposes no equivalent — the
/// file's own sync_all is the strongest guarantee available there, and a
/// hard error here would block saving for every Windows user.
pub(crate) fn fsync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        // A bare relative file name has the empty path for a parent.
        let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(not(windows))]
fn atomic_replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn atomic_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both buffers are live, NUL-terminated UTF-16 paths; the temp is
    // in the destination directory and therefore on the same volume.
    let ok = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
