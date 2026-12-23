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
//! The usual save costs an open and a `stat`. Only when that disagrees
//! (on Windows, always: see `Stamp::of`) is the file read and compared by
//! content, so a touch, or a sync client laying the very same bytes back
//! down, is not mistaken for a change.
//!
//! No system offers "rename, if the target is still what I saw". The last
//! look comes when only the rename is left, so what remains open is the
//! instant between those two calls.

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
#[cfg_attr(not(unix), allow(dead_code))]
struct Stamp {
    len: u64,
    modified: SystemTime,
    inode: u64,
    /// The inode's own change time. Restoring an mtime moves it, so a tool
    /// that rewrites in place and puts the old date back is still seen.
    changed: (i64, i64),
}

impl Stamp {
    /// `None` where the filesystem reports no mtime: such a file is compared
    /// by content every time.
    #[cfg(unix)]
    fn of(meta: &fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    /// Windows tells us only length and date, and a tool can put both back.
    /// The save thread reads the file instead.
    #[cfg(not(unix))]
    fn of(_: &fs::Metadata) -> Option<Self> {
        None
    }

    /// A rename leaves everything but the change time.
    fn same_file(&self, other: &Self) -> bool {
        (self.len, self.modified, self.inode) == (other.len, other.modified, other.inode)
    }
}

/// The version of the file this process has seen. `Default` is "no file".
#[derive(Debug, Default)]
pub struct DiskCopy {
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

    /// A file we have just written ourselves, known by the bytes we gave it:
    /// reading it back would take someone else's quick rewrite for our own.
    pub(crate) fn written(bytes: &[u8]) -> Self {
        Self { seen: Some(fingerprint(bytes)), stamp: None, attempted: None }
    }

    /// The file as it stands right now, or its absence: the starting point
    /// when the writer has just agreed to replace whatever is there.
    pub fn current(path: &Path) -> io::Result<Self> {
        match Self::read(path) {
            Ok((copy, _)) => Ok(copy),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub(crate) fn exists(&self) -> bool {
        self.seen.is_some()
    }

    /// Nothing of ours is on disk, not even from a write that failed late.
    pub(crate) fn untouched(&self) -> bool {
        self.seen.is_none() && self.attempted.is_none()
    }

    /// Replace the file, unless it holds something we have never seen.
    pub fn write(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.check(path)?;
        let ours = fingerprint(bytes);
        self.attempted = Some(ours);
        // Writing and syncing the new bytes takes a while on a slow disk, so
        // look again when they are ready and only the rename is left.
        let wrote = write_then(path, bytes, || self.check(path))?;
        // What stands there by now may be someone else's already. Only the
        // file we made ourselves lends its stamp; for any other, the next
        // save reads before it believes.
        let stamp = fs::metadata(path).ok().as_ref().and_then(Stamp::of);
        *self = Self {
            seen: Some(ours),
            stamp: stamp.filter(|now| wrote.is_some_and(|wrote| now.same_file(&wrote))),
            attempted: None,
        };
        Ok(())
    }

    /// The refusal alone, for a caller with other files to write first.
    pub fn check(&mut self, path: &Path) -> io::Result<()> {
        // Of the opened file: a network mount may answer a plain stat from
        // memory, for up to a minute, but asks the server on open.
        let meta = match fs::File::open(path).and_then(|file| file.metadata()) {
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
}

/// "name (label).ext", and from the second on "name (label 2).ext".
fn name_beside(path: &Path, label: &str, n: u32) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    match n {
        1 => format!("{stem} ({label}){ext}"),
        n => format!("{stem} ({label} {n}){ext}"),
    }
}

/// Write `bytes` into `dir` as "name (label).ext", numbering past any file
/// already there and any name that is not `free`. Never replaces anything.
pub(crate) fn write_beside(
    path: &Path,
    dir: &Path,
    label: &str,
    bytes: &[u8],
    mut free: impl FnMut(&Path) -> bool,
) -> io::Result<PathBuf> {
    let mut n = 1u32;
    loop {
        let candidate = dir.join(name_beside(path, label, n));
        if candidate.exists() || !free(&candidate) {
            n += 1;
            continue;
        }
        match fs::File::options().write(true).create_new(true).open(&candidate) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| sync_file(&file));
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
    write_then(path, bytes, || Ok(())).map(|_| ())
}

/// `atomic_write` with a last word: `ready` runs when only the rename is
/// left, and its refusal leaves the target as it was. Returns the stamp of
/// the file it made, taken before anyone else could reach it.
fn write_then(
    path: &Path,
    bytes: &[u8],
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<Option<Stamp>> {
    crate::store::backup_boundary("save")?;
    let target = follow_link(path);
    // A name of its own for every save: with a shared one, two computers
    // saving into one folder put each other's half-written file in place.
    let tmp = sidecar_path(&target, &format!(".{:016x}.tmp", chance()));
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    let standing = fs::metadata(&target).ok().map(|meta| meta.permissions());
    #[cfg(unix)]
    if let Some(standing) = &standing {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Never more open than the file it replaces, not even while empty.
        options.mode(standing.mode() & 0o777);
    }
    let mut file = options.open(&tmp)?;
    #[cfg(unix)]
    if let Some(standing) = standing {
        // Best effort: some mounts (FAT, FUSE) have no modes to keep.
        let _ = file.set_permissions(standing);
    }
    let written = file.write_all(bytes).and_then(|()| sync_file(&file));
    let made = file.metadata().ok().as_ref().and_then(Stamp::of);
    drop(file);
    // On a full disk, half a copy left behind would only make things worse.
    if let Err(e) = written.and_then(|()| ready()).and_then(|()| atomic_replace(&tmp, &target)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Some(dir) = target.parent() {
        fsync_dir(dir)?;
    }
    Ok(made)
}

/// Copy to a name nobody has, no more open to others than the original.
pub(crate) fn copy_to_free(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    let standing = source.metadata()?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(standing.mode() & 0o777);
    }
    let mut copy = options.open(to)?;
    // Best effort: some mounts (FAT, FUSE) have no modes to keep.
    #[cfg(unix)]
    let _ = copy.set_permissions(standing);
    if let Err(e) = io::copy(&mut source, &mut copy).and_then(|_| sync_file(&copy)) {
        drop(copy);
        let _ = fs::remove_file(to); // ours, and half-made
        return Err(e);
    }
    Ok(())
}

/// A number nobody else is using: every `RandomState` has keys of its own.
fn chance() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish()
}

/// See to what saves cut short by a crash left beside the document. What is
/// `spare` goes; whole words the document does not have get a name that
/// people see and Strop opens. A day old at least: a younger one may be
/// another computer's save under way. With no document there, the words may
/// be nowhere else, and a minute is long enough.
pub(crate) fn settle_half_written(path: &Path, spare: impl Fn(&[u8]) -> bool) {
    const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    const MINUTE: std::time::Duration = std::time::Duration::from_secs(60);
    let target = follow_link(path);
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else { return };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let name = name.to_string_lossy();
    let missing = !target.exists();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let file = file.to_string_lossy();
        // "essay.strop.tmp" is what Strop up to 0.3.2 left.
        let ours = file.strip_prefix(&*name).and_then(|rest| rest.strip_suffix(".tmp"))
            .is_some_and(|id| id.is_empty() || id.strip_prefix('.').is_some_and(|id| {
                id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
            }));
        let older = |than| entry.metadata().and_then(|meta| meta.modified())
            .is_ok_and(|date| date.elapsed().is_ok_and(|age| age > than));
        if !ours || !older(if missing { MINUTE } else { DAY }) {
            continue;
        }
        let left = entry.path();
        let Ok(bytes) = fs::read(&left) else { continue };
        if spare(&bytes) {
            if older(DAY) {
                let _ = fs::remove_file(left);
            }
            continue;
        }
        let kept = (1..100).map(|n| dir.join(name_beside(&target, "recovered", n)))
            .find_map(|to| match rename_to_free(&left, &to) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                done => Some(done.map(|()| to)),
            });
        match kept {
            Some(Ok(to)) => eprintln!("strop: an interrupted save is now {}", to.display()),
            Some(Err(e)) => eprintln!("strop: an interrupted save stays {}: {e}", left.display()),
            None => {}
        }
    }
}

/// Where a write to `path` lands: a link is followed, even one whose target
/// is yet to be written.
pub fn follow_link(path: &Path) -> PathBuf {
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

/// Temp files of `path`'s saves, finished or not.
#[cfg(test)]
pub(crate) fn half_written(path: &Path) -> Vec<PathBuf> {
    let name = format!("{}.", path.file_name().unwrap().to_string_lossy());
    fs::read_dir(path.parent().unwrap()).into_iter().flatten().map(|e| e.unwrap().path()).filter(|p| {
        let file = p.file_name().unwrap().to_string_lossy();
        file.starts_with(&name) && file.ends_with(".tmp")
    }).collect()
}

pub(crate) fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// `File::sync_all`, for every place a document may live. On a Mac that asks
/// the drive itself to empty its cache, which a network share cannot do and
/// refuses; there an ordinary fsync is the whole of what is on offer.
pub fn sync_file(file: &fs::File) -> io::Result<()> {
    match file.sync_all() {
        #[cfg(target_os = "macos")]
        Err(e) if matches!(
            e.raw_os_error(),
            Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL)
        ) => {
            use std::os::fd::AsRawFd;
            // SAFETY: the descriptor is open for as long as `file` is borrowed.
            match unsafe { libc::fsync(file.as_raw_fd()) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        }
        result => result,
    }
}

/// Directory fsync, the `atomic_write` convention: on Unix the directory
/// entry must reach disk before a new file's existence is durable. Windows
/// cannot open a directory as a file and NTFS exposes no equivalent — the
/// file's own sync_all is the strongest guarantee available there, and a
/// hard error here would block saving for every Windows user.
pub fn fsync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        // A bare relative file name has the empty path for a parent.
        let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        match sync_file(&fs::File::open(dir)?) {
            // Some shared folders (VirtualBox, old 9p) have no such call for
            // a directory. The file is already in place and synced; calling
            // the save failed would be the lie.
            Err(e) if matches!(
                e.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported) => {}
            result => result?,
        }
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
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    // The temp is in the destination directory, so on the same volume.
    move_file(from, to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
}

#[cfg(windows)]
fn move_file(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both buffers are live, NUL-terminated UTF-16 paths.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Give a file a new name, never one that is taken. Asking first and then
/// renaming would leave a gap in which a sync client can put a file there,
/// and a plain rename buries it.
pub fn rename_to_free(from: &Path, to: &Path) -> io::Result<()> {
    // Windows' own rename refuses, everywhere. Its other errors (someone has
    // the file open) would only leave a hard link behind.
    #[cfg(windows)]
    {
        rename_if_free(from, to)
    }
    // On Linux the link goes first: over SMB the kernel looks for the name
    // and then tells the server to replace it, while a link is refused by
    // the server itself. A Mac's rename is the better of its two.
    #[cfg(not(windows))]
    {
        let [first, second] = if cfg!(target_os = "macos") {
            [rename_if_free, rename_by_link]
        } else {
            [rename_by_link, rename_if_free]
        };
        for way in [first, second] {
            match way(from, to) {
                Err(e) if !matches!(
                    e.kind(),
                    io::ErrorKind::AlreadyExists
                        | io::ErrorKind::NotFound
                        | io::ErrorKind::CrossesDevices
                ) => {}
                done => return done,
            }
        }
        rename_without_links(from, to)
    }
}

/// A second name for the same file is refused when the name is taken. FAT
/// and some FUSE mounts have none.
#[cfg(not(windows))]
fn rename_by_link(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from).inspect_err(|_| {
        // Two names for one document would be two documents later.
        let _ = fs::remove_file(to);
    })
}

/// The system's own rename that refuses a taken name. Any error but a taken
/// name, a missing file or another disk means only "try something else".
#[cfg(target_os = "linux")]
fn rename_if_free(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // By number: the C library's own wrapper is younger than some we run on.
    // SAFETY: both are live, NUL-terminated paths.
    let failed = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if failed == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn rename_if_free(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both are live, NUL-terminated paths.
    let failed = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if failed == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(windows)]
fn rename_if_free(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH;
    move_file(from, to, MOVEFILE_WRITE_THROUGH)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_if_free(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::CString::new(path.as_os_str().as_bytes())?)
}

/// The name is claimed with an empty file, which is refused in one step when
/// the name is taken; the rename then replaces only that.
#[cfg(any(not(windows), test))]
fn rename_without_links(from: &Path, to: &Path) -> io::Result<()> {
    fs::File::options().write(true).create_new(true).open(to)?;
    take_claimed(from, to)
}

/// A claim with something in it is no longer ours. What stays open is the
/// moment between this look and the rename, and only on a disk that has
/// neither of the better ways.
#[cfg(any(not(windows), test))]
fn take_claimed(from: &Path, to: &Path) -> io::Result<()> {
    if fs::metadata(to).is_ok_and(|claim| claim.len() > 0) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to).inspect_err(|_| {
        if fs::metadata(to).is_ok_and(|claim| claim.len() == 0) {
            let _ = fs::remove_file(to);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("strop-disk-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Moving to another disk is a copy, and a private document stays one.
    #[cfg(unix)]
    #[test]
    fn a_copy_to_another_disk_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir("copy-private");
        let (from, to) = (dir.join("from"), dir.join("to"));
        fs::write(&from, "words").unwrap();
        fs::set_permissions(&from, fs::Permissions::from_mode(0o600)).unwrap();
        copy_to_free(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"words");
        assert_eq!(fs::metadata(&to).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&to, "someone's").unwrap();
        assert!(copy_to_free(&from, &to).is_err());
        assert_eq!(fs::read(&to).unwrap(), b"someone's");
    }

    #[test]
    fn a_file_that_changes_while_we_write_is_not_replaced() {
        let path = dir("race").join("a.strop");
        fs::write(&path, "seen").unwrap();
        let (mut disk, _) = DiskCopy::read(&path).unwrap();
        // Between the first look and the rename.
        let result = write_then(&path, b"ours", || {
            fs::write(&path, "theirs").unwrap();
            disk.check(&path)
        });
        assert!(is_changed_on_disk(&result.unwrap_err()));
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        assert!(!sidecar_path(&path, ".tmp").exists());
    }

    /// Another writer lands right behind our rename. The next save must
    /// not take that file for its own. (Windows refuses the other rename
    /// while ours is under way, so the race cannot be staged there.)
    #[cfg(unix)]
    #[test]
    fn a_file_replaced_right_after_our_save_is_not_ours() {
        let dir = dir("behind");
        let path = dir.join("a.strop");
        let mut disk = DiskCopy::default();
        let mut refused = 0;
        for round in 0..200 {
            let _ = fs::remove_file(&path);
            let theirs = dir.join("theirs");
            fs::write(&theirs, format!("theirs {round}")).unwrap();
            let target = path.clone();
            let other = std::thread::spawn(move || {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !target.exists() && std::time::Instant::now() < until {
                    std::hint::spin_loop();
                }
                fs::rename(theirs, target).unwrap();
            });
            disk.write(&path, b"ours").unwrap();
            other.join().unwrap();
            refused += usize::from(disk.write(&path, b"ours again").is_err());
        }
        assert_eq!(refused, 200, "saves that buried the other file: {}", 200 - refused);
    }

    /// Two computers saving into one shared folder. Whoever is last wins,
    /// but what stands there is always one of the two, whole.
    #[test]
    fn two_saves_at_once_never_mix() {
        let path = dir("two-saves").join("a.strop");
        let whole = [vec![b'a'; 300_000], vec![b'b'; 200_000]];
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for bytes in &whole {
                scope.spawn(|| {
                    start.wait();
                    for _ in 0..60 {
                        // Windows may refuse a rename while the other's is
                        // under way. Refused is fine; torn is not.
                        let wrote = atomic_write(&path, bytes);
                        assert!(cfg!(windows) || wrote.is_ok(), "{wrote:?}");
                        if let Ok(found) = fs::read(&path) {
                            assert!(whole.contains(&found), "torn: {} bytes", found.len());
                        }
                    }
                });
            }
        });
        assert!(half_written(&path).is_empty());
    }

    /// A crash leaves its temp file. Opening the document a day later
    /// clears it; one that may still be in use, and a file of the writer's
    /// own, stay.
    #[test]
    fn what_a_crash_left_is_cleared_a_day_later() {
        let dir = dir("leftovers");
        let path = dir.join("a.strop");
        let old = SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        let put = |name: &str, date: Option<SystemTime>| {
            let file = fs::File::create(dir.join(name)).unwrap();
            if let Some(date) = date {
                file.set_modified(date).unwrap();
            }
        };
        put("a.strop.tmp", Some(old));
        put("a.strop.0123456789abcdef.tmp", Some(old));
        put("a.strop.fedcba9876543210.tmp", None);
        put("a.strop.my notes.tmp", Some(old));
        put("b.strop.0123456789abcdef.tmp", Some(old));
        settle_half_written(&path, |_| true);
        let mut left: Vec<_> = fs::read_dir(&dir).unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, [
            "a.strop.fedcba9876543210.tmp", "a.strop.my notes.tmp", "b.strop.0123456789abcdef.tmp",
        ]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_where_the_temp_file_goes_is_not_written_through() {
        let dir = dir("tmp-link");
        let other = dir.join("other.txt");
        fs::write(&other, "someone's").unwrap();
        let path = dir.join("a.strop");
        std::os::unix::fs::symlink(&other, dir.join("a.strop.tmp")).unwrap();
        atomic_write(&path, b"ours").unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"someone's");
        assert_eq!(fs::read(&path).unwrap(), b"ours");
    }

    #[test]
    fn a_rewrite_that_puts_the_date_back_is_seen() {
        let path = dir("mtime").join("a.strop");
        fs::write(&path, "seen").unwrap();
        let (mut disk, _) = DiskCopy::read(&path).unwrap();
        let date = fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, "news").unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(date).unwrap();
        assert!(is_changed_on_disk(&disk.write(&path, b"ours").unwrap_err()));
    }

    #[test]
    fn renaming_never_buries_a_file() {
        let dir = dir("rename");
        let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert_eq!(rename_to_free(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((fs::read(&a).unwrap(), fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()));
        rename_to_free(&a, &c).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read(&c).unwrap(), b"a");
        assert_eq!(rename_to_free(&a, &a).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    /// The claim is an empty file. A sync client that replaced it since has
    /// the name.
    #[test]
    fn a_claim_someone_wrote_over_is_theirs() {
        let dir = dir("claimed");
        let (from, to) = (dir.join("from"), dir.join("to"));
        fs::write(&from, "ours").unwrap();
        fs::write(&to, "theirs").unwrap();
        assert_eq!(take_claimed(&from, &to).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&from).unwrap(), b"ours");
        assert_eq!(fs::read(&to).unwrap(), b"theirs");
    }

    /// Two files after one name, on a disk that has no hard links (a FAT
    /// stick): one gets it, and the other is still where it was.
    #[test]
    fn a_name_is_taken_once_even_without_hard_links() {
        let dir = dir("no-links");
        let to = dir.join("to");
        let mut buried = 0;
        for _ in 0..300 {
            let start = std::sync::Barrier::new(2);
            let won = std::thread::scope(|scope| {
                ["a", "b"].map(|name| {
                    let (start, to, from) = (&start, &to, dir.join(name));
                    fs::write(&from, name).unwrap();
                    scope.spawn(move || {
                        start.wait();
                        rename_without_links(&from, to).is_ok()
                    })
                }).map(|side| side.join().unwrap())
            });
            buried += usize::from(won == [true, true]);
            assert!(won[0] || won[1]);
            let _ = fs::remove_file(&to);
        }
        assert_eq!(buried, 0, "renames that buried the other file");
        // Nothing to rename: no empty file is left under the name.
        let gone = rename_without_links(&dir.join("gone"), &to).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
        assert!(!to.exists());
    }
}
