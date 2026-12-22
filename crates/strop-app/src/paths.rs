//! Cross-platform user-directory resolution. The one place that knows where
//! Strop keeps its files on each OS, so the rest of the app never reads
//! `$HOME` / `$XDG_*` directly — those are Unix conventions, and the old
//! `HOME.expect("HOME not set")` calls panicked outright on Windows.
//!
//! Backed by the `directories` crate: XDG base dirs on Linux,
//! `~/Library/Application Support` on macOS, the Known Folders on Windows.
//! The reverse-DNS id is `cc.pimenov.strop` (the pimenov.cc domain), which
//! gives macOS a tidy bundle-style folder. Linux normalizes the *application*
//! component to `strop`, so `~/.config/strop`, `~/.local/state/strop`,
//! `~/.local/share/strop` are byte-for-byte what Strop has always used —
//! existing Linux installs need no migration.
//!
//! Every lookup is recomputed (never memoized) so the env-repointing tests in
//! `files.rs` / `config.rs` keep isolating: `directories` reads the XDG/HOME
//! variables at construction, and these are not hot paths.

use std::path::{Path, PathBuf};

use directories::{BaseDirs, ProjectDirs, UserDirs};

fn project() -> Option<ProjectDirs> {
    ProjectDirs::from("cc", "pimenov", "strop")
}

/// Last-resort base when the platform reports no home directory at all (should
/// never happen on a real desktop). Keeps every lookup below total instead of
/// panicking the way the old `HOME.expect()` did.
fn fallback_root() -> PathBuf {
    std::env::temp_dir().join("strop")
}

/// Per-user configuration directory.
/// Lin `~/.config/strop` · mac `~/Library/Application Support/cc.pimenov.strop`
/// · win `%APPDATA%\pimenov\strop\config`.
pub fn config_dir() -> PathBuf {
    project()
        .map(|p| p.config_dir().to_path_buf())
        .unwrap_or_else(|| fallback_root().join("config"))
}

/// Per-user state directory for small, machine-local, non-essential state
/// (recents, window bounds, palette frequencies, intents). Lin
/// `~/.local/state/strop` (XDG_STATE_HOME). macOS and Windows have no distinct
/// state location, so it falls back to the data directory there.
pub fn state_dir() -> PathBuf {
    // A test must never reach the developer's own recents and carets, nor
    // those of a test on another thread.
    #[cfg(test)]
    return std::env::temp_dir()
        .join(format!("strop-state-{}", std::process::id()))
        .join(format!("{:?}", std::thread::current().id()));
    #[cfg(not(test))]
    match project() {
        Some(p) => p.state_dir().unwrap_or_else(|| p.data_dir()).to_path_buf(),
        None => fallback_root().join("state"),
    }
}

/// Undo stacks waiting for their documents (strop-core's store/undo.rs).
pub fn undo_dir() -> PathBuf {
    state_dir().join("undo")
}

/// Per-user data directory. The legacy hidden scratch lived here.
/// Lin `~/.local/share/strop`.
pub fn data_dir() -> PathBuf {
    project()
        .map(|p| p.data_dir().to_path_buf())
        .unwrap_or_else(|| fallback_root().join("data"))
}

/// Durable, content-addressed originals captured before migration or
/// compaction changes a document's on-disk bytes.
pub fn migration_backups_dir() -> PathBuf {
    data_dir().join("migration-backups")
}

/// The Strop subfolder inside the user's Documents folder — where new
/// documents are born visible (see `files.rs`). Lin honors `XDG_DOCUMENTS_DIR`
/// via xdg-user-dirs (falling back to `~/Documents`); macOS and Windows use
/// the OS Documents folder.
pub fn documents_dir() -> PathBuf {
    let base = UserDirs::new()
        .and_then(|u| u.document_dir().map(Path::to_path_buf))
        .unwrap_or_else(|| home_dir().join("Documents"));
    base.join("Strop")
}

/// Ephemeral rendezvous directory for the single-instance socket. Lin
/// `$XDG_RUNTIME_DIR/strop` (tmpfs, cleared on logout); macOS and Windows have
/// no runtime dir, so the OS temp dir stands in. On Windows the path is only a
/// source for the named-pipe name and the lock file beside it.
///
/// Older Flatpaks give every instance a runtime dir of its own, where two
/// windows of one document would never meet. `app/$FLATPAK_ID` is the one folder
/// under it that Flatpak shares between instances of the same app.
pub fn runtime_dir() -> PathBuf {
    // One test redirects XDG_RUNTIME_DIR for the whole process. Two claims
    // on one document must not look for each other in different folders.
    #[cfg(test)]
    return std::env::temp_dir().join(format!("strop-runtime-{}", std::process::id()));
    #[cfg(not(test))]
    runtime_dir_of_the_session()
}

#[cfg_attr(test, allow(dead_code))]
fn runtime_dir_of_the_session() -> PathBuf {
    if let (Some(base), Some(id)) =
        (std::env::var_os("XDG_RUNTIME_DIR"), std::env::var_os("FLATPAK_ID"))
    {
        return PathBuf::from(base).join("app").join(id);
    }
    project()
        .and_then(|p| p.runtime_dir().map(Path::to_path_buf))
        .unwrap_or_else(std::env::temp_dir)
}

/// The user's home directory, non-panicking. Used only to expand a leading
/// `~/` in user-supplied corpus globs and to tilde-compress displayed paths
/// (`editor.rs`).
pub fn home_dir() -> PathBuf {
    BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .unwrap_or_else(std::env::temp_dir)
}

/// Locate a runtime asset data file (the cold read's hyphenation
/// dictionaries and book fonts, plus the paper-noise tile). These ship as
/// LOOSE files — never `include_bytes!` — because hyph-ru is LPPL 1.2+ and
/// the URW fonts are AGPL-3.0-with-exception: the mere-aggregation posture
/// wants each an intact independent work on disk (impl 05 §2.4/§3.1).
/// Search order: `$STROP_ASSETS` override → the executable's own `assets/`
/// sibling → `../share/strop/assets/` (Linux FHS) →
/// `../Resources/assets/` (macOS bundle) → the repo's `assets/` (dev builds;
/// the compile-time manifest path) → the per-user data dir. Missing
/// everywhere → `None`; callers degrade honestly and log.
pub fn asset_file(rel: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(root) = std::env::var("STROP_ASSETS") {
        candidates.push(PathBuf::from(root).join(rel));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("assets").join(rel));
        candidates.push(dir.join("../share/strop/assets").join(rel));
        candidates.push(dir.join("../Resources/assets").join(rel));
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets").join(rel));
    candidates.push(data_dir().join("assets").join(rel));
    candidates.into_iter().find(|p| p.is_file())
}
