//! Self-update — the frozen contract (docs/releasing.md §4).
//!
//! This module is the surface the rest of the app sees: `main()` hooks
//! `startup_apply_if_staged()` before any rendezvous socket is claimed, and
//! About renders `status()`. The machinery — manifest fetch + minisign
//! verification, staging, the installation update lock, the journaled
//! swap — lives in this directory's submodules behind these types.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

mod fetch;
mod manifest;
// The recovery table's consumers are the cfg-gated Windows/macOS apply
// paths; a Linux build carries the module (and its tests) target-dead.
#[cfg_attr(any(target_os = "linux", target_os = "freebsd"), allow(dead_code))]
mod recovery;
mod sha256;
mod storage;

const MAX_ARTIFACT_SIZE: u64 = 256 * 1024 * 1024;
const MANIFEST_LIMIT: u64 = 1024 * 1024;

/// Updater wire-protocol version. Bound into the signed manifest and
/// compared for exact equality before anything is downloaded — a manifest
/// for a future protocol is not "newer", it is *not ours*.
pub const UPDATER_PROTOCOL: u32 = 1;

/// How this binary reached the user's disk. Baked at package time via
/// `STROP_DIST_CHANNEL`; a local `cargo build` carries none and stays
/// `Dev`, where the updater is fully inert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    GithubWin,
    GithubMac,
    GithubWinPortable,
    GithubLinux,
    Flathub,
    Deb,
    Rpm,
    Nix,
    Dev,
}

pub fn channel() -> Channel {
    match option_env!("STROP_DIST_CHANNEL") {
        Some("github-win") => Channel::GithubWin,
        Some("github-mac") => Channel::GithubMac,
        Some("github-win-portable") => Channel::GithubWinPortable,
        Some("github-linux") => Channel::GithubLinux,
        Some("flathub") => Channel::Flathub,
        Some("deb") => Channel::Deb,
        Some("rpm") => Channel::Rpm,
        Some("nix") => Channel::Nix,
        _ => Channel::Dev,
    }
}

impl Channel {
    /// The two channels that swap their own binary (§4). Everything else
    /// belongs to a package manager, or to nobody.
    pub fn self_updates(self) -> bool {
        matches!(self, Channel::GithubWin | Channel::GithubMac)
    }

    /// Channels that only ever *mention* a new version in About — the
    /// passive "0.3.2 is out" line, nothing more.
    pub fn passive_notify(self) -> bool {
        matches!(self, Channel::GithubWinPortable | Channel::GithubLinux |
            Channel::Deb | Channel::Rpm | Channel::Flathub | Channel::Nix)
    }
}

/// Every state About can show — the updater's one surface (§5: all states,
/// one calm place; the control is the indicator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// Dev build or store-managed channel: there is nothing to say.
    Inert,
    /// `[update] check = false`: the writer turned even the check off.
    Disabled,
    Idle { last_check: Option<SystemTime> },
    Checking,
    /// A newer version exists. Passive channels stop here.
    Available { version: String },
    /// Verified and staged: "0.3.1 downloaded — next launch gets it."
    Staged { version: String },
    /// This launch swapped binaries: "updated 0.3.0 → 0.3.1 · what changed."
    AppliedThisLaunch { from: String, to: String, notes_url: String },
    /// "couldn't apply 0.3.1 — kept 0.3.0." Never a dialog.
    Failed { attempted: Option<String>, kept: String, reason: String },
}

static STATE: Mutex<UpdateState> = Mutex::new(UpdateState::Inert);
static CHECKS_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn status() -> UpdateState {
    STATE.lock().expect("update state poisoned").clone()
}

#[allow(dead_code)] // the machinery lands behind this
pub(crate) fn set_status(s: UpdateState) {
    *STATE.lock().expect("update state poisoned") = s;
}

/// Called at the very top of `main()`, before document resolution and
/// before any rendezvous socket exists (§4 "Apply — strictly before
/// rendezvous"): if a verified update is staged, take the installation
/// update lock, swap, re-exec. No-op until the machinery lands, and forever
/// a no-op on channels that don't self-update.
pub fn startup_apply_if_staged() {
    if !channel().self_updates() || manifest::baked_keys().is_empty() { return; }
    if std::env::args_os().any(|arg| arg == "--rollback") {
        rollback();
        return;
    }
    let Some(_lock) = storage::try_lock().ok().flatten() else { return; };
    if let Err(reason) = recover_if_needed() {
        fail(reason, None, None);
        return;
    }
    let mut state = storage::load_state();
    if let (Some(from), Some(to), Some(notes_url)) = (state.applied_from.take(),
        state.applied_to.take(), state.applied_notes_url.take())
    {
        let _ = storage::save_state(&state);
        set_status(UpdateState::AppliedThisLaunch { from, to, notes_url });
        return;
    }
    let staged = storage::find_ready().ok().flatten();
    let Some((artifact, ready, notes_url)) = newer_stage(staged, env!("CARGO_PKG_VERSION")) else {
        if let Some(reason) = state.failed_reason {
            set_status(UpdateState::Failed { attempted: state.failed_attempted,
                kept: env!("CARGO_PKG_VERSION").to_owned(), reason });
        }
        return;
    };
    if let Err(reason) = storage::verify_ready(&artifact, &ready) {
        fail(reason, Some(ready.version.clone()), Some(&artifact));
        return;
    }
    if let Err(reason) = apply(&artifact, &ready, &notes_url) {
        fail(reason, Some(ready.version.clone()), Some(&artifact));
    }
}

type Stage = (std::path::PathBuf, storage::Ready, String);

/// A stage waits for the next launch, and the writer may install a newer
/// Strop by hand meanwhile. Only a stage newer than the running build is
/// worth applying; anything else would take Strop backwards, so it goes.
fn newer_stage(staged: Option<Stage>, running: &str) -> Option<Stage> {
    staged.filter(|(artifact, ready, _)| {
        let newer = supersedes(&ready.version, running);
        if !newer { let _ = storage::remove_stage_for(artifact); }
        newer
    })
}

fn supersedes(staged: &str, running: &str) -> bool {
    match (semver::Version::parse(staged), semver::Version::parse(running)) {
        (Ok(staged), Ok(running)) => staged > running,
        _ => false,
    }
}

/// Background check/download loop (launch + every 8 h). Spawned once the
/// first window is up; respects `[update] check` and the channel gate.
pub fn spawn_checks(config: &crate::config::Config) {
    if !active_channel() { set_status(UpdateState::Inert); return; }
    if !config.update.check {
        CHECKS_ENABLED.store(false, Ordering::Release);
        set_status(UpdateState::Disabled);
        return;
    }
    CHECKS_ENABLED.store(true, Ordering::Release);
    let _ = std::thread::Builder::new().name("strop-update-check".into()).spawn(|| loop {
        check_cycle(&fetch::NetworkFetcher);
        std::thread::sleep(Duration::from_secs(8 * 60 * 60));
    });
}

/// About's "check now" button (§5): one immediate check + download,
/// driving `status()` through the same states as the background loop.
/// Honors the same gates; a no-op wherever the loop would be.
pub fn check_now() {
    if !CHECKS_ENABLED.load(Ordering::Acquire) || !active_channel() { return; }
    let _ = std::thread::Builder::new().name("strop-update-now".into())
        .spawn(|| check_cycle(&fetch::NetworkFetcher));
}

pub(crate) fn active_channel() -> bool {
    !manifest::baked_keys().is_empty() && (channel().self_updates() || channel().passive_notify())
}

#[cfg(test)]
mod channel_tests {
    use super::Channel;

    #[test]
    fn passive_notify_is_exactly_the_six_display_only_channels() {
        for channel in [Channel::GithubWinPortable, Channel::GithubLinux,
            Channel::Deb, Channel::Rpm, Channel::Flathub, Channel::Nix]
        {
            assert!(!channel.self_updates(), "{channel:?}");
            assert!(channel.passive_notify(), "{channel:?}");
        }
        for channel in [Channel::GithubWin, Channel::GithubMac, Channel::Dev] {
            assert!(!channel.passive_notify(), "{channel:?}");
        }
    }

    #[test]
    fn dev_channel_stays_fully_inert() {
        assert!(!Channel::Dev.self_updates());
        assert!(!Channel::Dev.passive_notify());
    }
}

/// The current manifest, once a trusted key vouches for it. Each signature
/// file stands alone (§4 "The key"): `.minisig` carries the key 0.3.x
/// trusts, `.minisig2` its post-quantum successor, and either may be missing,
/// late or of a kind this build can't read. The first that verifies ends the search.
fn signed_manifest(fetcher: &dyn fetch::Fetcher, keys: &[minisign_verify::PublicKey])
    -> Result<Vec<u8>, String>
{
    let bytes = fetch::fetch_following(fetcher, fetch::LATEST_URL, MANIFEST_LIMIT)?;
    let mut refusals = Vec::new();
    for suffix in [".minisig", ".minisig2"] {
        match fetch::fetch_following(fetcher, &format!("{}{suffix}", fetch::LATEST_URL), MANIFEST_LIMIT)
            .and_then(|signature| manifest::verify_signed(&bytes, &[signature], keys))
        {
            Ok(()) => return Ok(bytes),
            Err(reason) => refusals.push(format!("{suffix}: {reason}")),
        }
    }
    Err(refusals.join("; "))
}

/// Single-flight: one check/download cycle at a time, process-wide. The
/// background loop and every "Check now" click share this gate — repeated
/// clicks while checking must never stack concurrent 256 MiB downloads.
static CHECK_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn check_cycle(fetcher: &dyn fetch::Fetcher) {
    if CHECK_IN_FLIGHT.swap(true, Ordering::AcqRel) { return; }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) { CHECK_IN_FLIGHT.store(false, Ordering::Release); }
    }
    let _done = Done;
    set_status(UpdateState::Checking);
    let result = (|| {
        let bytes = signed_manifest(fetcher, &manifest::baked_keys())?;
        let mut state = storage::load_state();
        let highest = state.highest_seen.as_deref().and_then(|s| semver::Version::parse(s).ok());
        let Some((manifest, target, version)) =
            manifest::parse_and_validate(&bytes, channel(), highest.as_ref())?
        else {
            // The healthy everyday outcome: verified, and nothing newer.
            state.failed_reason = None;
            storage::save_state(&state)?;
            set_status(UpdateState::Idle { last_check: Some(SystemTime::now()) });
            return Ok(());
        };
        state.highest_seen = Some(version.to_string());
        state.failed_reason = None;
        storage::save_state(&state)?;
        if channel().passive_notify() {
            set_status(UpdateState::Available { version: version.to_string() });
            return Ok(());
        }
        // Self-update channels past this point; the validator guarantees
        // them a resolved target.
        let Some(target) = target else {
            return Err("this channel has no update target".into());
        };
        set_status(UpdateState::Available { version: version.to_string() });
        // Already staged and intact? Spend zero bytes — a healthy client
        // that hasn't relaunched yet must not re-download the artifact
        // every cycle until it does.
        if let Some((staged_artifact, ready, _)) = storage::find_ready().ok().flatten()
            && ready.version == version.to_string()
            && ready.sha256.eq_ignore_ascii_case(&target.sha256)
            && storage::verify_ready(&staged_artifact, &ready).is_ok()
        {
            set_status(UpdateState::Staged { version: version.to_string() });
            return Ok(());
        }
        // The failure memo: a release whose bytes already failed
        // verification is never fetched again until the publisher ships
        // different bytes. One download per broken release per client —
        // never one per cycle.
        if state.failed_target_sha.as_deref()
            .is_some_and(|sha| sha.eq_ignore_ascii_case(&target.sha256))
        {
            return Err("published update previously failed verification; waiting for a corrected release".into());
        }
        // The fetch budget is the size the SIGNED manifest declares, not the
        // global ceiling — a 5 MiB update can never cost 256 MiB.
        let artifact = match fetch::fetch_following(fetcher, &target.url, target.size) {
            Ok(bytes) => bytes,
            Err(reason) => {
                // Bytes past the declared size are the publisher's defect,
                // not the network's: memoize like a sha mismatch, or this
                // broken-release class re-downloads its cap every cycle.
                if reason == fetch::OVERSIZE {
                    let mut state = storage::load_state();
                    state.failed_target_sha = Some(target.sha256.clone());
                    let _ = storage::save_state(&state);
                }
                return Err(reason);
            }
        };
        let (hash, size) = sha256::reader(&artifact[..]).map_err(|e| e.to_string())?;
        if size != target.size || !hash.eq_ignore_ascii_case(&target.sha256) {
            let mut state = storage::load_state();
            state.failed_target_sha = Some(target.sha256.clone());
            let _ = storage::save_state(&state);
            return Err("downloaded artifact failed size or SHA-256 verification".into());
        }
        storage::stage(&version, &manifest.notes_url, &target, &artifact)?;
        set_status(UpdateState::Staged { version: version.to_string() });
        Ok::<_, String>(())
    })();
    if let Err(reason) = result { fail(reason, None, None); }
}

fn fail(reason: String, attempted: Option<String>, artifact: Option<&std::path::Path>) {
    if let Some(path) = artifact { let _ = storage::remove_stage_for(path); }
    let mut state = storage::load_state();
    state.failed_reason = Some(reason.clone());
    state.failed_attempted = attempted.clone();
    let _ = storage::save_state(&state);
    set_status(UpdateState::Failed {
        attempted, kept: env!("CARGO_PKG_VERSION").to_owned(), reason,
    });
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Journal { phase: recovery::Phase, from: String, to: String,
    notes_url: String }

#[cfg(windows)]
fn apply(artifact: &std::path::Path, ready: &storage::Ready, notes_url: &str) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let previous = current.with_file_name("strop-prev.exe");
    let from = env!("CARGO_PKG_VERSION");
    storage::save_journal(&Journal { phase: recovery::Phase::Prepared,
        from: from.into(), to: ready.version.clone(), notes_url: notes_url.into() })?;
    std::fs::copy(&current, &previous).map_err(|e| format!("couldn't preserve previous binary: {e}"))?;
    self_replace::self_replace(artifact).map_err(|e| format!("couldn't replace executable: {e}"))?;
    storage::save_journal(&Journal { phase: recovery::Phase::PreviousSaved,
        from: from.into(), to: ready.version.clone(), notes_url: notes_url.into() })?;
    rewrite_display_version(&ready.version);
    record_applied_and_respawn(from, &ready.version, notes_url, &current, artifact)
}

#[cfg(target_os = "macos")]
fn apply(artifact: &std::path::Path, ready: &storage::Ready, notes_url: &str) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let macos = current.parent().filter(|p| p.file_name().is_some_and(|n| n == "MacOS"))
        .ok_or_else(|| "current executable is not inside Contents/MacOS".to_owned())?;
    let contents = macos.parent().filter(|p| p.file_name().is_some_and(|n| n == "Contents"))
        .ok_or_else(|| "current executable is not inside Contents/MacOS".to_owned())?;
    let bundle = contents.parent().ok_or_else(|| "application bundle has no root".to_owned())?;
    let parent = bundle.parent().ok_or_else(|| "application bundle has no writable parent".to_owned())?;
    let staged = parent.join("Strop.app.staged");
    let previous = parent.join("Strop.app.previous");
    let unpacked = storage::unpacked_bundle(artifact)?;
    if staged.exists() { std::fs::remove_dir_all(&staged).map_err(|e| e.to_string())?; }
    copy_tree(&unpacked, &staged)?;
    storage::verify_content_manifest(artifact, &staged)?;
    let journal = Journal { phase: recovery::Phase::Copied,
        from: env!("CARGO_PKG_VERSION").into(), to: ready.version.clone(),
        notes_url: notes_url.into() };
    storage::save_journal(&journal)?;
    let old = std::ffi::CString::new(bundle.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let new = std::ffi::CString::new(staged.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    const RENAME_SWAP: u32 = 0x00000002;
    unsafe extern "C" { fn renamex_np(old: *const i8, new: *const i8, flags: u32) -> i32; }
    if unsafe { renamex_np(old.as_ptr(), new.as_ptr(), RENAME_SWAP) } != 0 {
        return Err(format!("atomic bundle exchange failed: {}", std::io::Error::last_os_error()));
    }
    storage::save_journal(&Journal { phase: recovery::Phase::Swapped, ..journal })?;
    if previous.exists() { std::fs::remove_dir_all(&previous).map_err(|e| e.to_string())?; }
    std::fs::rename(&staged, &previous).map_err(|e| e.to_string())?;
    storage::save_journal(&Journal { phase: recovery::Phase::PreviousSaved,
        from: env!("CARGO_PKG_VERSION").into(), to: ready.version.clone(),
        notes_url: notes_url.into() })?;
    let new_exe = bundle.join("Contents/MacOS").join(current.file_name().unwrap());
    record_applied_and_respawn(env!("CARGO_PKG_VERSION"), &ready.version,
        notes_url, &new_exe, artifact)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn apply(_artifact: &std::path::Path, _ready: &storage::Ready, _notes_url: &str) -> Result<(), String> {
    Err("self-update target does not match this operating system".into())
}

#[cfg(any(windows, target_os = "macos"))]
fn record_applied_and_respawn(from: &str, to: &str, notes_url: &str,
    current: &std::path::Path, artifact: &std::path::Path) -> Result<(), String> {
    let mut state = storage::load_state();
    state.applied_from = Some(from.to_owned()); state.applied_to = Some(to.to_owned());
    state.applied_notes_url = Some(notes_url.to_owned());
    storage::save_state(&state)?;
    storage::remove_stage_for(artifact)?;
    storage::clear_journal()?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    std::process::Command::new(current).args(args).spawn().map_err(|e| e.to_string())?;
    std::process::exit(0)
}

#[cfg(target_os = "macos")]
fn copy_tree(source: &std::path::Path, destination: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir(destination).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(source).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let to = destination.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn rewrite_display_version(version: &str) {
    use windows_sys::Win32::System::Registry::*;
    // Inno registers the uninstall entry under "{AppId}_is1" — the braced
    // GUID must match packaging/windows/strop.iss AppId (which spells it
    // {{...} per Inno's brace escaping). A portable/bare install has no
    // such key and the open below fails silently, which is correct.
    let path: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\\
                          {A2CD8091-B899-48DB-B96E-FEA4A18F256F}_is1\0"
        .encode_utf16().collect();
    let name: Vec<u16> = "DisplayVersion\0".encode_utf16().collect();
    let value: Vec<u16> = format!("{version}\0").encode_utf16().collect();
    unsafe {
        let mut key = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_SET_VALUE, &mut key) == 0 {
            let _ = RegSetValueExW(key, name.as_ptr(), 0, REG_SZ,
                value.as_ptr().cast(), (value.len() * 2) as u32);
            let _ = RegCloseKey(key);
        }
    }
}

fn recover_if_needed() -> Result<(), String> {
    let Some(journal) = storage::load_journal::<Journal>()? else { return Ok(()); };
    // Another running Strop may have staged a later version since: that one
    // is not this journal's to judge or consume.
    #[cfg(any(windows, target_os = "macos"))]
    let stage = storage::find_ready()?.filter(|(_, ready, _)| ready.version == journal.to);
    #[cfg(windows)]
    {
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let previous = current.with_file_name("strop-prev.exe");
        let action = recovery::classify(journal.phase, recovery::Observed {
            current: current.exists(), staged: stage.is_some(),
            previous: previous.exists(),
        });
        match action {
            recovery::Action::RestorePrevious => self_replace::self_replace(previous).map_err(|e| e.to_string())?,
            recovery::Action::Finish | recovery::Action::DiscardStaged => storage::clear_journal()?,
            recovery::Action::ResumeSwap => {
                // Prepared spans three crash positions; whether the swap
                // already happened is decided by content, not guesswork —
                // the staged artifact IS the executable we would become.
                let Some((artifact, ready, _)) = stage else {
                    return Err("recovery expected a staged update".into());
                };
                let swapped = storage::verify_ready(&current, &ready).is_ok();
                if swapped {
                    // The swap completed but its journal record didn't:
                    // finish the interrupted bookkeeping. The binary on disk
                    // is already the new version — consume the stage, or the
                    // next launch re-applies it and copies the NEW executable
                    // over strop-prev.exe, destroying the rollback.
                    rewrite_display_version(&journal.to);
                    let mut state = storage::load_state();
                    state.applied_from = Some(journal.from); state.applied_to = Some(journal.to);
                    state.applied_notes_url = Some(journal.notes_url); storage::save_state(&state)?;
                    storage::remove_stage_for(&artifact)?;
                }
                // Otherwise the swap never happened: current is still the old
                // binary, so clearing the journal and letting the normal
                // startup path re-verify and re-apply from scratch is correct
                // (re-copying old-current to strop-prev.exe loses nothing).
                storage::clear_journal()?;
            }
            recovery::Action::RespawnCurrent => {
                // The journal proves the previous binary was saved, but the
                // stage must still be consumed here — same rollback-erasing
                // re-apply as ResumeSwap otherwise — and the display version
                // rewritten (the crash may have preceded it).
                rewrite_display_version(&journal.to);
                let mut state = storage::load_state();
                state.applied_from = Some(journal.from); state.applied_to = Some(journal.to);
                state.applied_notes_url = Some(journal.notes_url); storage::save_state(&state)?;
                if let Some((artifact, _, _)) = stage {
                    storage::remove_stage_for(&artifact)?;
                }
                storage::clear_journal()?;
            }
            recovery::Action::Fail => return Err("update recovery found no valid executable".into()),
            // Mac-shaped action; Windows never journals the Swapped phase.
            recovery::Action::SavePrevious => storage::clear_journal()?,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let bundle = current.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
            .ok_or_else(|| "couldn't derive bundle during recovery".to_owned())?;
        let parent = bundle.parent().ok_or_else(|| "bundle has no parent".to_owned())?;
        let staged = parent.join("Strop.app.staged");
        let previous = parent.join("Strop.app.previous");
        // The exchange may have happened without its journal record: then the
        // bundle in place already is the update, and the one it replaced
        // still waits beside it to be kept as the previous version.
        let phase = match (&stage, journal.phase) {
            (Some((artifact, _, _)), recovery::Phase::Copied)
                if storage::verify_content_manifest(artifact, bundle).is_ok() => recovery::Phase::Swapped,
            (_, phase) => phase,
        };
        let action = recovery::classify(phase, recovery::Observed {
            current: bundle.exists(), staged: staged.exists(), previous: previous.exists(),
        });
        match action {
            recovery::Action::DiscardStaged => { if staged.exists() { std::fs::remove_dir_all(staged).map_err(|e| e.to_string())?; } }
            recovery::Action::SavePrevious => { if previous.exists() { std::fs::remove_dir_all(&previous).map_err(|e| e.to_string())?; } std::fs::rename(staged, previous).map_err(|e| e.to_string())?; }
            // A rollback cut short leaves a whole bundle in place either way,
            // the exchange being atomic: there is nothing left to restore,
            // and refusing here would refuse every later update too.
            recovery::Action::RestorePrevious if bundle.exists() => {}
            recovery::Action::RestorePrevious => { return Err("current application bundle is missing".into()); }
            recovery::Action::Fail => return Err("update recovery found no valid application bundle".into()),
            _ => {}
        }
        if matches!(action, recovery::Action::SavePrevious |
            recovery::Action::RespawnCurrent | recovery::Action::Finish)
            && !matches!(journal.phase, recovery::Phase::RollbackPrepared |
                recovery::Phase::RolledBack)
        {
            let mut state = storage::load_state();
            state.applied_from = Some(journal.from.clone());
            state.applied_to = Some(journal.to.clone());
            state.applied_notes_url = Some(journal.notes_url.clone());
            storage::save_state(&state)?;
            if let Some((artifact, _, _)) = stage {
                storage::remove_stage_for(&artifact)?;
            }
        }
        storage::clear_journal()?;
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    { let _ = journal; storage::clear_journal()?; }
    Ok(())
}

fn rollback() {
    #[cfg(windows)]
    let result = (|| {
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let previous = current.with_file_name("strop-prev.exe");
        if !previous.is_file() { return Err("no previous Strop binary is available".to_owned()); }
        self_replace::self_replace(&previous).map_err(|e| e.to_string())?;
        let args: Vec<_> = std::env::args_os().skip(1).filter(|a| a != "--rollback").collect();
        std::process::Command::new(current).args(args).spawn().map_err(|e| e.to_string())?;
        Ok::<_, String>(())
    })();
    #[cfg(target_os = "macos")]
    let result = (|| {
        use std::os::unix::ffi::OsStrExt;
        let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bundle = current_exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
            .filter(|p| p.file_name().is_some_and(|n| n == "Strop.app"))
            .ok_or_else(|| "current executable is not inside Strop.app/Contents/MacOS".to_owned())?;
        let previous = bundle.parent().unwrap().join("Strop.app.previous");
        if !previous.is_dir() { return Err("no previous Strop application is available".to_owned()); }
        storage::save_journal(&Journal { phase: recovery::Phase::RollbackPrepared,
            from: env!("CARGO_PKG_VERSION").into(), to: "previous".into(), notes_url: String::new() })?;
        let old = std::ffi::CString::new(bundle.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        let new = std::ffi::CString::new(previous.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        const RENAME_SWAP: u32 = 0x00000002;
        unsafe extern "C" { fn renamex_np(old: *const i8, new: *const i8, flags: u32) -> i32; }
        if unsafe { renamex_np(old.as_ptr(), new.as_ptr(), RENAME_SWAP) } != 0 {
            return Err(format!("atomic rollback exchange failed: {}", std::io::Error::last_os_error()));
        }
        storage::clear_journal()?;
        let exe = bundle.join("Contents/MacOS").join(current_exe.file_name().unwrap());
        let args: Vec<_> = std::env::args_os().skip(1).filter(|a| a != "--rollback").collect();
        std::process::Command::new(exe).args(args).spawn().map_err(|e| e.to_string())?;
        Ok::<_, String>(())
    })();
    #[cfg(not(any(windows, target_os = "macos")))]
    let result: Result<(), String> = Err("no previous Strop application is available".into());
    if let Err(reason) = result { eprintln!("strop: rollback failed: {reason}"); std::process::exit(1); }
    std::process::exit(0);
}

#[cfg(test)]
mod rotation_tests {
    use std::io::Cursor;
    use std::slice::from_ref;
    use minisign::{KeyAlgorithm, KeyPair, sign};
    use minisign_verify::PublicKey;
    use super::*;

    const MANIFEST: &[u8] = b"a manifest";

    /// GitHub as the updater sees it: these files exist, the rest are 404.
    struct Release(Vec<(&'static str, Vec<u8>)>);
    impl fetch::Fetcher for Release {
        fn get(&self, url: &str, _limit: u64) -> Result<fetch::Response, String> {
            let found = self.0.iter().find(|(suffix, _)|
                url.strip_prefix(fetch::LATEST_URL) == Some(*suffix));
            Ok(fetch::Response { status: if found.is_some() { 200 } else { 404 },
                headers: Default::default(),
                body: found.map(|(_, body)| body.clone()).unwrap_or_default() })
        }
    }

    fn signature(pair: &KeyPair) -> Vec<u8> {
        sign(None, &pair.sk, Cursor::new(MANIFEST), None, None).unwrap().into_string().into_bytes()
    }
    fn public(pair: &KeyPair) -> PublicKey {
        PublicKey::from_base64(&pair.pk.to_base64()).unwrap()
    }

    #[test]
    fn either_signature_file_is_enough_when_its_key_is_trusted() {
        let old = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let new = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::SlhDsa).unwrap();
        let first = (".minisig", signature(&old));
        let second = (".minisig2", signature(&new));
        let accepts = |files: &[&(&'static str, Vec<u8>)], keys: &[PublicKey]| {
            let mut release = vec![("", MANIFEST.to_vec())];
            release.extend(files.iter().map(|f| (*f).clone()));
            signed_manifest(&Release(release), keys).as_deref() == Ok(MANIFEST)
        };
        let (old, new) = (public(&old), public(&new));
        // Before, during and after a rotation, against a dual-signed release.
        assert!(accepts(&[&first, &second], from_ref(&old)));
        assert!(accepts(&[&first, &second], &[old.clone(), new.clone()]));
        assert!(accepts(&[&first, &second], from_ref(&new)));
        // One file missing: what is left decides.
        assert!(accepts(&[&first], &[old.clone(), new.clone()]));
        assert!(accepts(&[&second], &[old.clone(), new.clone()]));
        assert!(accepts(&[&second], from_ref(&new)));
        assert!(!accepts(&[&first], from_ref(&new)));
        assert!(!accepts(&[&second], from_ref(&old)));
        assert!(!accepts(&[], &[old, new]));
    }

    #[test]
    fn a_staged_update_never_takes_strop_backwards() {
        assert!(supersedes("0.4.1", "0.4.0"));
        assert!(supersedes("0.10.0", "0.9.0"));
        assert!(!supersedes("0.4.0", "0.4.0"));
        assert!(!supersedes("0.3.9", "0.4.0"));
        assert!(!supersedes("not a version", "0.4.0"));

        let dir = std::env::temp_dir().join(format!("strop-stage-{}", std::process::id()));
        for (version, kept) in [("0.4.1", true), ("0.4.0", false), ("0.3.9", false)] {
            let artifact = dir.join(format!("stage-{version}")).join("strop.exe");
            std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
            std::fs::write(&artifact, "an update").unwrap();
            let ready = storage::Ready { version: version.into(), sha256: String::new(),
                artifact: "strop.exe".into() };
            let stage = newer_stage(Some((artifact.clone(), ready, String::new())), "0.4.0");
            assert_eq!((stage.is_some(), artifact.exists()), (kept, kept), "{version}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
