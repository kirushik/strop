//! The durable layer: a Loro document mirroring the hot-path buffer.
//!
//! Architecture rule (docs/DECISIONS.md D3): Loro is never on the keystroke
//! path. The rope edits first; committed ops are mirrored here, and the
//! `.strop` file is a Loro snapshot — full edit history plus current state.
//! That history is what later buys checkpoints, time travel, the author's
//! own voice corpus, and (eventually) sync.

use std::fs;
use std::io::{self, BufRead, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use loro::{
    ExpandType, ExportMode, Frontiers, LoroDoc, LoroValue, StyleConfig, StyleConfigMap, TextDelta,
};
use serde::{Deserialize, Serialize};

use crate::buffer::TextOp;
use crate::disk::{DiskCopy, atomic_write, fsync_dir, sidecar_path, sync_file, write_beside};
use crate::document::{
    Annotations, BlockKind, BlockMap, Graveyard, History, InlineAttr, Provenance, SpanSet,
};
use crate::journal::{EditRun, Journal, JournalEvent};

mod merge;
mod undo;
pub use merge::{Joined, MERGED, MERGED_ELSEWHERE, MERGED_HERE, Merged};

const TEXT_CONTAINER: &str = "content";
const BLOCKS_CONTAINER: &str = "blocks";
const SESSION_CONTAINER: &str = "session";
const ANNOTATIONS_CONTAINER: &str = "annotations";
const CHECKPOINTS_CONTAINER: &str = "checkpoints";
const ASSETS_CONTAINER: &str = "assets";
const META_CONTAINER: &str = "meta";
const SCHEMA_VERSION_KEY: &str = "schema_version";
/// The two compatibility gates, reserved now so a FUTURE breaking change can
/// be refused by builds that predate it — the one thing a version number can
/// never do retroactively. Absent (every file written before this build) reads
/// as zero: "any build may read, any build may write", which is exactly the
/// promise those files were written under.
///
/// The pairing is EBML's `DocTypeVersion`/`DocTypeReadVersion` (RFC 8794) and
/// SQLite's read-version/write-version bytes at header offsets 18-19, split for
/// the reason both formats split them: `schema_version` says what the WRITER
/// used, these two say what a READER must have. An additive change raises the
/// first and leaves these alone, so old builds keep working — instead of every
/// release becoming a wall, which is how a version gate stops being obeyed.
const MIN_READER_KEY: &str = "min_reader";
const MIN_WRITER_KEY: &str = "min_writer";
/// Version of the durable container/schema contract, independent of the app
/// release number. Files without a marker are legacy v0 and migrate through
/// the same reader paths that have always used serde defaults/fallbacks.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;
/// Raise this ONLY when an older build would render the document WRONG —
/// text missing, blocks lost, a container it must understand to be honest
/// about what it is showing. Not when the new data is merely invisible to it.
pub const CURRENT_MIN_READER: u32 = 1;
/// Raise this ONLY when an older build's SAVE would drop data it cannot see.
/// This is the sharper of the two for Strop: a full `ExportMode::Snapshot`
/// carries unknown containers along untouched, but `compact_on_open`
/// re-exports a SHALLOW snapshot, and a shallow export is the one write path
/// that can quietly discard what this build never learned to read.
pub const CURRENT_MIN_WRITER: u32 = 1;

/// This build's verdict on a file it just imported.
enum Compat {
    ReadWrite,
    /// Readable, but saving would lose what this build cannot see.
    ReadOnly(String),
}
// The graveyard (docs/impl/02-asides.md §4/§5) rides its own map + fingerprint
// channel, exactly like annotations (review B12): an unguarded blob of verbatim
// cut text rewriting per idle save is the 4.8 MB class.
const GRAVEYARD_CONTAINER: &str = "graveyard";
// Parked blocks' provenance records (the Scraps build, seam-mechanics 7):
// same lifecycle and same bloat discipline as the graveyard.
const PROVENANCE_CONTAINER: &str = "provenance";
// The journal persists as LISTS, not as re-inserted JSON blobs: a blob that
// changes every edit misses its fingerprint on every save and rewrites into
// the append-only oplog forever (the 4.8 MB class). List pushes append only
// the new items — and a list's current value survives shallow compaction as
// state, exactly like checkpoints do.
const JOURNAL_RUNS_CONTAINER: &str = "journal.runs";
const JOURNAL_EVENTS_CONTAINER: &str = "journal.events";

/// One `meta` version number. Absent is zero — the honest reading of a file
/// written before the key existed, not an error.
fn meta_version(doc: &LoroDoc, key: &str) -> io::Result<u32> {
    let invalid =
        || io::Error::new(io::ErrorKind::InvalidData, format!("invalid .strop {key}"));
    let Some(value) = doc.get_map(META_CONTAINER).get(key) else {
        return Ok(0);
    };
    match value.into_value() {
        Ok(LoroValue::I64(version)) => u32::try_from(version).map_err(|_| invalid()),
        Ok(LoroValue::String(version)) => version.parse::<u32>().map_err(|_| invalid()),
        _ => Err(invalid()),
    }
}

fn schema_version_of(doc: &LoroDoc) -> io::Result<u32> {
    meta_version(doc, SCHEMA_VERSION_KEY)
}

/// One explicit gate for every future durable migration. Version zero is the
/// unmarked 0.1-era format; its compatibility readers already live in
/// `read_state_of` and the serde defaults on the side structures.
///
/// Three outcomes, and only three: open it, open it read-only, or refuse it
/// out loud. There is deliberately no fourth — "open something else and call
/// it this document" is the outcome that cost a writer their morning
/// (docs/file-compatibility.md).
fn migrate_schema(doc: &LoroDoc) -> io::Result<Compat> {
    let version = schema_version_of(doc)?;
    let min_reader = meta_version(doc, MIN_READER_KEY)?;
    let min_writer = meta_version(doc, MIN_WRITER_KEY)?;
    // The READ gate. A file naming a minimum reader newer than this build is
    // refused whole — not opened, not compacted, not written. Git's stated
    // reason for MUST NOT proceed applies exactly: proceeding "risks not only
    // producing wrong results, but actually losing data".
    if min_reader > CURRENT_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "this .strop file needs a build that understands schema {min_reader}; this one understands up to {CURRENT_SCHEMA_VERSION}"
            ),
        ));
    }
    // A file carrying NO gates predates the reservation, so the original,
    // stricter rule stands: an unknown schema is refused outright, because
    // nobody ever promised it would be readable. Files that DO carry gates
    // have already had their say above — that is what writing them is for.
    if min_reader == 0 && version > CURRENT_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "this .strop file uses schema {version}, but this build supports up to {CURRENT_SCHEMA_VERSION}"
            ),
        ));
    }
    // The WRITE gate. Readable, but this build's save would drop what it
    // cannot see — SQLite's write-version rule, and the reason the two
    // numbers are separate at all. Show the writer their document; refuse
    // to be the build that rewrites it.
    if min_writer > CURRENT_SCHEMA_VERSION {
        return Ok(Compat::ReadOnly(format!(
            "saving refused: this document was written by a newer Strop (needs schema {min_writer} to write; this build has {CURRENT_SCHEMA_VERSION}). Upgrade Strop to edit it."
        )));
    }
    match version {
        0 | CURRENT_SCHEMA_VERSION => Ok(Compat::ReadWrite),
        // Vouched for by the gates above: this file's own writer declared
        // this build new enough to read AND write it. What we don't parse
        // rides along untouched — a Loro snapshot preserves containers no
        // reader here has ever heard of (verified: full and shallow alike).
        v if v > CURRENT_SCHEMA_VERSION => Ok(Compat::ReadWrite),
        // Kept explicit: adding v2 means adding a v1 arm here rather than
        // accidentally treating a new durable shape as the current one.
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("no migration path from .strop schema {version}"),
        )),
    }
}

fn stamp_schema_version(doc: &LoroDoc) -> io::Result<()> {
    let meta = doc.get_map(META_CONTAINER);
    let mut touched = false;
    for (key, value) in [
        (SCHEMA_VERSION_KEY, CURRENT_SCHEMA_VERSION),
        (MIN_READER_KEY, CURRENT_MIN_READER),
        (MIN_WRITER_KEY, CURRENT_MIN_WRITER),
    ] {
        if meta_version(doc, key)? != value {
            meta.insert(key, value as i64).map_err(io::Error::other)?;
            touched = true;
        }
    }
    if touched {
        doc.commit();
    }
    Ok(())
}

/// Loro's own compatibility verdict, in the vocabulary the startup dialog
/// speaks. Loro states its policy in one line — "backward compatible but not
/// forward compatible" — and an older build meeting a newer encode mode gets
/// `IncompatibleFutureEncodingError`. The writer needs to hear "upgrade
/// Strop", not "the file is damaged"; every other decode failure genuinely
/// IS damage, and saying so points at the backup rather than the download.
fn import_failure(error: loro::LoroError) -> io::Error {
    let kind = match &error {
        loro::LoroError::IncompatibleFutureEncodingError(_) => io::ErrorKind::Unsupported,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, error.to_string())
}

/// Is this an unfinished file, or one with nothing `doc` does not have?
fn adds_nothing(doc: &LoroDoc, bytes: &[u8]) -> bool {
    let left = LoroDoc::new();
    left.config_text_style(style_config());
    match left.import(bytes) {
        Ok(_) => left.oplog_vv() <= doc.oplog_vv(),
        Err(e) => import_failure(e).kind() == io::ErrorKind::InvalidData,
    }
}

/// Everything a reopened document restores.
pub struct Loaded {
    pub text: String,
    pub spans: SpanSet,
    pub blocks: BlockMap,
    /// Undo as Strop up to 0.3.2 kept it, inside the document. `None` in a
    /// file this version saved: ask `Store::keep_undo_in`.
    pub history: Option<History>,
    pub annotations: Annotations,
    pub journal: Journal,
    pub graveyard: Graveyard,
    pub provenance: Provenance,
}

/// A named version snapshot. Lives inside the .strop file — Google-Docs
/// version history, local-first and self-contained.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub name: String,
    pub created_unix: i64,
    /// Exact journal-axis timestamp for checkpoints written by current
    /// builds. Older files only have `created_unix`; `timestamp_ms` provides
    /// the backward-compatible seconds fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_ms: Option<i64>,
    pub frontiers: Vec<u8>,
    /// Named-by-the-author (vs automatic session markers).
    #[serde(default)]
    pub manual: bool,
    /// The checkpoint's document state, MATERIALIZED at creation — when it is
    /// one cheap read of the live doc. Rewind, previews, and asset GC read
    /// this instead of time-travelling (`state_at`): a Loro historical
    /// checkout replays the whole oplog and cost 5–7 s PER CHECKPOINT on a
    /// long-lived file — the history-sidebar hang. `None` only on checkpoints
    /// recorded by older builds; those are backfilled once, in the
    /// background, and persisted (see `set_checkpoint_state`). Self-contained
    /// states are also what make shallow-snapshot compaction safe: the
    /// rewind feature no longer needs any oplog history at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<CheckpointState>,
    /// From a timeline a merge did not continue (store/merge.rs): a version
    /// to look at and restore, never one to replay this journal from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aside: bool,
}

impl Checkpoint {
    pub fn timestamp_ms(&self) -> i64 {
        self.created_ms
            .unwrap_or_else(|| self.created_unix.saturating_mul(1000))
    }
}

/// A checkpoint's frozen document state (see `Checkpoint::state`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointState {
    pub text: String,
    pub spans: SpanSet,
    pub blocks: BlockMap,
}

/// Legacy reader for the pre-JSON newline-joined token format. Kept so old
/// `.strop` files (and older Loro frontiers reached by `state_at`) still load;
/// new saves write JSON (see `save_with_state`). One token per block.
fn kind_from_token(token: &str) -> BlockKind {
    match token {
        "p" => BlockKind::Paragraph,
        "quote" => BlockKind::Blockquote,
        "div" => BlockKind::Divider,
        t if t.starts_with('h') => t[1..]
            .parse::<u8>()
            .map(BlockKind::Heading)
            .unwrap_or_default(),
        t if t.starts_with("li:") => {
            let mut parts = t.splitn(3, ':').skip(1);
            let ordered = parts.next() == Some("o");
            let depth = parts.next().and_then(|d| d.parse().ok()).unwrap_or(0);
            BlockKind::ListItem { ordered, depth }
        }
        t if t.starts_with("code:") => BlockKind::CodeBlock {
            info: t[5..].into(),
        },
        t if t.starts_with("fn:") => BlockKind::FootnoteDef { id: t[3..].into() },
        t if t.starts_with("img:") => BlockKind::Image {
            src: t[4..].into(),
            alt: String::new(),
        },
        _ => BlockKind::Paragraph,
    }
}

/// All style keys we ever write; unmarked wholesale before each rebuild.
const STYLE_KEYS: [&str; 8] = [
    "strong",
    "emphasis",
    "underline",
    "strikethrough",
    "highlight",
    "code",
    "link",
    "footnote",
];

/// Text + formatting + block kinds at `doc`'s current version. Free of
/// `Store` so the backfill can read a private background-thread doc.
fn read_state_of(doc: &LoroDoc) -> (String, SpanSet, BlockMap) {
    let text = doc.get_text(TEXT_CONTAINER);
    let text_string = text.to_string();
    // Formatting: the spans JSON when present (one map read), else derive it
    // from the legacy Peritext marks. The marks path is `to_delta()`, and on
    // a file that lived through months of unmark-everything/remark-everything
    // save cycles the text state carries THOUSANDS of dead style anchors —
    // measured 4.7 s for a 5.7 KB text, the dominant cost of open, of every
    // historical checkout, and of sealing a checkpoint. Spans persist as
    // JSON now (save_with_state); marks are read-only legacy.
    let mut spans = match doc.get_map(BLOCKS_CONTAINER).get("spans") {
        Some(v) => match v.into_value() {
            Ok(LoroValue::String(s)) => serde_json::from_str(&s).unwrap_or_default(),
            _ => SpanSet::default(),
        },
        None => {
            let mut spans = SpanSet::default();
            let mut pos = 0usize;
            for delta in text.to_delta() {
                if let TextDelta::Insert { insert, attributes } = delta {
                    let len = insert.chars().count();
                    for (key, value) in attributes.iter().flatten() {
                        if let Some(attr) = attr_from(key, value) {
                            spans.add(pos..pos + len, attr);
                        }
                    }
                    pos += len;
                }
            }
            spans
        }
    };
    let mut blocks = match doc.get_map(BLOCKS_CONTAINER).get("kinds") {
        Some(v) => match v.into_value() {
            // JSON first; fall back to the legacy newline-joined token
            // format so pre-existing .strop files and older Loro frontiers
            // (read by state_at) still load.
            Ok(LoroValue::String(s)) => match serde_json::from_str::<Vec<BlockKind>>(&s) {
                Ok(kinds) => BlockMap::from_kinds(kinds),
                Err(_) => BlockMap::from_kinds(s.lines().map(kind_from_token).collect()),
            },
            _ => BlockMap::default(),
        },
        None => BlockMap::default(),
    };
    // The boundary rides the SAME versioned map, so a checkpoint state
    // (materialized through this reader) reproduces the geometry of ITS
    // moment. Without this, restoring any version silently merged the pile
    // into the manuscript — exported, counted, and sent to the AI (wave-1
    // review, correctness/high) — and the next save persisted the loss.
    // ERA (adjudications, "the foundation"): the tail boundary persists
    // under its OWN key (`scrap_line`) beside the legacy `boundary` key,
    // which migrated saves write as null — a top-era build reading a
    // tail-era file degrades to no-boundary, never misreads; and this
    // reader interprets each state per the field it actually carries.
    if let Some(v) = doc.get_map(BLOCKS_CONTAINER).get("boundary")
        && let Ok(LoroValue::String(s)) = v.into_value()
        && let Ok(boundary) = serde_json::from_str::<Option<usize>>(&s)
    {
        blocks.set_aside_boundary(boundary);
    }
    if let Some(v) = doc.get_map(BLOCKS_CONTAINER).get("scrap_line")
        && let Ok(LoroValue::String(s)) = v.into_value()
        && let Ok(boundary) = serde_json::from_str::<Option<usize>>(&s)
        && boundary.is_some()
    {
        blocks.set_scrap_line(boundary);
    }
    spans.normalize(text_string.chars().count());
    (text_string, spans, blocks)
}

/// Compaction only makes sense once the oplog dwarfs the state; below this
/// a file is healthy and the extra open-time work buys nothing.
const COMPACT_MIN_BYTES: usize = 512 * 1024;

#[derive(Serialize, Deserialize)]
struct BackupLedgerEntry {
    when: String,
    source_path: String,
    source_schema: u32,
    blake3: String,
    backup_file: String,
    kind: String,
}

#[cfg(test)]
thread_local! {
    static BACKUP_FAULT: std::cell::Cell<Option<&'static str>> = const {
        std::cell::Cell::new(None)
    };
}

pub(crate) fn backup_boundary(name: &'static str) -> io::Result<()> {
    #[cfg(test)]
    if BACKUP_FAULT.with(|fault| fault.get() == Some(name)) {
        return Err(io::Error::other(format!("injected failure after {name}")));
    }
    #[cfg(not(test))]
    let _ = name;
    Ok(())
}

fn rfc3339_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days conversion, with Unix epoch offset.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3_600,
        day_seconds / 60 % 60,
        day_seconds % 60
    )
}

/// Sync a file written earlier. Windows flushes only a handle that may write.
fn sync_written(path: &Path) -> io::Result<()> {
    sync_file(&fs::OpenOptions::new().write(true).open(path)?)
}

fn durable_backup(
    destination: &Path,
    source_path: &Path,
    source_schema: u32,
    bytes: &[u8],
    kind: &str,
) -> io::Result<PathBuf> {
    fs::create_dir_all(destination)?;
    let hash = blake3::hash(bytes).to_hex().to_string();
    let backup_file = format!("{hash}.strop");
    let backup_path = destination.join(&backup_file);
    let ledger_path = destination.join("ledger.jsonl");

    if backup_path.exists() && ledger_path.exists() {
        let ledger = fs::File::open(&ledger_path)?;
        for line in io::BufReader::new(ledger).lines() {
            let Ok(entry) = serde_json::from_str::<BackupLedgerEntry>(&line?) else {
                continue;
            };
            if entry.blake3 == hash
                && entry.backup_file == backup_file
                && entry.kind == kind
                && fs::read(&backup_path)? == bytes
            {
                sync_written(&backup_path)?;
                sync_written(&ledger_path)?;
                fsync_dir(destination)?;
                return Ok(backup_path);
            }
        }
    }

    if !backup_path.exists() || fs::read(&backup_path)? != bytes {
        let mut backup = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&backup_path)?;
        backup_boundary("backup-write")?;
        backup.write_all(bytes)?;
    }
    backup_boundary("backup-fsync")?;
    sync_written(&backup_path)?;

    let entry = BackupLedgerEntry {
        when: rfc3339_now(),
        source_path: source_path.to_string_lossy().into_owned(),
        source_schema,
        blake3: hash,
        backup_file,
        kind: kind.into(),
    };
    // A crash mid-append can leave a partial record with no trailing
    // newline; appending straight after it would weld the new record onto
    // the malformed tail and lose both. Start on a fresh line instead —
    // readers already skip the one torn line.
    let torn_tail = fs::metadata(&ledger_path).is_ok_and(|m| m.len() > 0) && {
        let mut reader = fs::File::open(&ledger_path)?;
        reader.seek(io::SeekFrom::End(-1))?;
        let mut tail = [0u8; 1];
        reader.read_exact(&mut tail)?;
        tail[0] != b'\n'
    };
    let mut ledger = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ledger_path)?;
    backup_boundary("ledger-append")?;
    if torn_tail {
        ledger.write_all(b"\n")?;
    }
    serde_json::to_writer(&mut ledger, &entry).map_err(io::Error::other)?;
    ledger.write_all(b"\n")?;
    backup_boundary("ledger-fsync")?;
    sync_file(&ledger)?;
    backup_boundary("dir-fsync")?;
    fsync_dir(destination)?;
    Ok(backup_path)
}

/// Opportunistic oplog compaction, at open. A long-lived file accretes
/// history the app no longer reads: with checkpoint states materialized
/// (`Checkpoint::state`), NOTHING needs Loro time-travel — rewind, previews,
/// restore, asset GC and the undo stacks are all plain state. The oplog was
/// still making open take seconds and every rewrite permanent. So: when the
/// file is big, every checkpoint is self-contained, and a shallow snapshot
/// (current state + truncated history) is at least twice smaller, adopt it —
/// after round-tripping it through a fresh doc and comparing the text, and
/// after writing a one-time `*.pre-compact.bak` of the original bytes.
/// Every failure path keeps the original doc: compaction is strictly
/// opportunistic, never load-bearing.
fn compact_on_open(
    doc: LoroDoc,
    original: &[u8],
    path: &Path,
    disk: &mut DiskCopy,
    backup_destination: Option<&Path>,
) -> LoroDoc {
    if original.len() < COMPACT_MIN_BYTES
        || !checkpoints_of(&doc).iter().all(|cp| cp.state.is_some())
    {
        return doc;
    }
    let frontiers = doc.oplog_frontiers();
    let Ok(shallow) =
        doc.export(ExportMode::ShallowSnapshot(std::borrow::Cow::Borrowed(&frontiers)))
    else {
        return doc;
    };
    if shallow.len().saturating_mul(2) > original.len() {
        return doc;
    }
    // The shallow bytes must stand on their own before they touch disk.
    let fresh = LoroDoc::new();
    fresh.config_text_style(style_config());
    if fresh.import(&shallow).is_err()
        || fresh.get_text(TEXT_CONTAINER).to_string() != doc.get_text(TEXT_CONTAINER).to_string()
    {
        return doc;
    }
    let backup = if let Some(destination) = backup_destination {
        match durable_backup(
            destination,
            path,
            schema_version_of(&doc).unwrap_or(0),
            original,
            "pre-compact",
        ) {
            Ok(path) => path,
            Err(_) => return doc,
        }
    } else {
        let bak = sidecar_path(path, ".pre-compact.bak");
        if !bak.exists() && fs::write(&bak, original).is_err() {
            return doc;
        }
        bak
    };
    if disk.write(path, &shallow).is_err() {
        return doc;
    }
    eprintln!(
        "strop: compacted {} → {} bytes (original kept once at {})",
        original.len(),
        shallow.len(),
        backup.display()
    );
    fresh
}

/// Open-time caption migration (docs/inline-images.md §10). The runtime
/// enum dropped `Image.caption` — the block's own line IS the caption —
/// so a surviving non-empty stored caption on a block whose line is still
/// empty moves INTO the line, here, before the `Document` exists: one-way,
/// never undoable, never journaled — an open-time normalization of the
/// LIVE doc only, placed like `compact_on_open`. Checkpoint and history
/// states are read-only past and are never rewritten (build plan,
/// adjudicated pushback 3): a pre-migration checkpoint's preview simply
/// shows the picture without its legacy caption, the recorded cost.
///
/// Positions are resolved at APPLY time, one insertion at a time — an
/// earlier caption shifts every later line, so nothing captured up front
/// can be trusted (the index-drift trap). Line-break characters in a
/// legacy caption flatten to spaces: any of ropey's break set would split
/// the image block and desync the whole map, and the Markdown boundary
/// flattens caption breaks to spaces anyway. Every in-memory anchor
/// family shifts through its own `apply_op`; the caller zeroes the save
/// guards so the shifted JSON actually reaches disk, and drops the
/// persisted undo stacks (their positions predate the inserted text —
/// the History arity guard set the one-time-loss precedent).
#[allow(clippy::too_many_arguments)]
fn migrate_image_captions(
    doc: &LoroDoc,
    text: &mut String,
    spans: &mut SpanSet,
    blocks: &BlockMap,
    annotations: &mut Annotations,
    graveyard: &mut Graveyard,
    provenance: &mut Provenance,
) -> bool {
    // Captions live only in the raw kinds JSON — the runtime deserializer
    // drops the field — so read the wire itself. Token-format files carry
    // no captions and fail this parse: nothing to migrate.
    let Some(v) = doc.get_map(BLOCKS_CONTAINER).get("kinds") else {
        return false;
    };
    let Ok(LoroValue::String(raw)) = v.into_value() else {
        return false;
    };
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
        return false;
    };
    let legacy: Vec<(usize, String)> = entries
        .iter()
        .enumerate()
        .filter_map(|(ix, e)| {
            let cap = e.get("Image")?.get("caption")?.as_str()?;
            (!cap.is_empty()).then(|| (ix, cap.to_owned()))
        })
        .collect();
    if legacy.is_empty() {
        return false;
    }
    // (byte, char) offsets of `line`'s start in `text`, None past the end —
    // resolved by ropey, the SAME break metric the block indices were
    // minted under (CR/CRLF/VT/FF/NEL/U+2028/2029 all split; see
    // pre_edit_info's doc comment). A hand-rolled '\n' counter drifted one
    // line per earlier non-LF break, so a legacy classic-Mac/PDF paste
    // above the picture migrated the caption onto the WRONG block — and
    // the one-way clear below made the misplacement permanent.
    let line_start = |text: &str, line: usize| -> Option<(usize, usize)> {
        let rope = ropey::Rope::from_str(text);
        (line < rope.len_lines()).then(|| (rope.line_to_byte(line), rope.line_to_char(line)))
    };
    // Any of the rope's break set ends an empty line (the line's own
    // terminator is its first char exactly when it holds no words).
    let ltext = doc.get_text(TEXT_CONTAINER);
    let mut migrated = false;
    for (block, caption) in legacy {
        let Some((byte, chars)) = line_start(text, block) else {
            continue; // a desynced map: never guess, never touch text
        };
        match text[byte..].chars().next() {
            None => {}
            Some(c) if crate::lines::is_break(c) => {}
            _ => continue, // the line already has words — spec: empty lines only
        }
        let flat: String = caption
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if crate::lines::is_break(c) { ' ' } else { c })
            .collect();
        if ltext.insert(chars, &flat).is_err() {
            continue;
        }
        text.insert_str(byte, &flat);
        let op = TextOp { pos: chars, delete: 0, insert: flat };
        spans.apply_op_verbatim(&op);
        annotations.apply_op(&op);
        graveyard.apply_op(&op);
        provenance.apply_op(&op);
        migrated = true;
    }
    if migrated {
        // Clear the vestigial stored values (the new serializer emits the
        // key as "" — wire compat holds), so a caption line the writer
        // later empties can never resurrect its legacy text on a reopen.
        match serde_json::to_string(blocks.kinds()) {
            Ok(kinds) => {
                if let Err(e) = doc.get_map(BLOCKS_CONTAINER).insert("kinds", kinds) {
                    eprintln!("strop: migrate captions: {e}");
                }
            }
            Err(e) => eprintln!("strop: encode migrated kinds: {e}"),
        }
        doc.commit();
    }
    migrated
}

/// The checkpoint list of `doc` (see `Store::checkpoints`).
fn checkpoints_of(doc: &LoroDoc) -> Vec<Checkpoint> {
    let list = doc.get_list(CHECKPOINTS_CONTAINER);
    (0..list.len())
        .filter_map(|i| list.get(i))
        .filter_map(|v| match v.into_value() {
            Ok(LoroValue::String(json)) => serde_json::from_str(&json).ok(),
            _ => None,
        })
        .map(|mut cp: Checkpoint| {
            if let Some(state) = &mut cp.state {
                state.spans.normalize(state.text.chars().count());
            }
            cp
        })
        .collect()
}

/// The persisted journal of `doc`: two append-only lists, one JSON item per
/// settled run/event. Damaged items are skipped, never trusted into a panic.
fn journal_of(doc: &LoroDoc) -> Journal {
    let parse_list = |name: &str| -> Vec<String> {
        let list = doc.get_list(name);
        (0..list.len())
            .filter_map(|i| list.get(i))
            .filter_map(|v| match v.into_value() {
                Ok(LoroValue::String(json)) => Some(json.to_string()),
                _ => None,
            })
            .collect()
    };
    let runs: Vec<EditRun> = parse_list(JOURNAL_RUNS_CONTAINER)
        .iter()
        .filter_map(|json| serde_json::from_str(json).ok())
        .collect();
    let events: Vec<JournalEvent> = parse_list(JOURNAL_EVENTS_CONTAINER)
        .iter()
        .filter_map(|json| serde_json::from_str(json).ok())
        .collect();
    Journal::from_parts(runs, events)
}

/// Legacy-marks reader (spans persist as JSON now; see `read_state_of`).
fn attr_from(key: &str, value: &LoroValue) -> Option<InlineAttr> {
    if matches!(value, LoroValue::Null | LoroValue::Bool(false)) {
        return None;
    }
    let string = || match value {
        LoroValue::String(s) => s.to_string(),
        _ => String::new(),
    };
    match key {
        "strong" => Some(InlineAttr::Strong),
        "emphasis" => Some(InlineAttr::Emphasis),
        "underline" => Some(InlineAttr::Underline),
        "strikethrough" => Some(InlineAttr::Strikethrough),
        "highlight" => Some(InlineAttr::Highlight),
        "code" => Some(InlineAttr::Code),
        "link" => Some(InlineAttr::Link(string())),
        "footnote" => Some(InlineAttr::FootnoteRef(string())),
        _ => None,
    }
}

/// Expand config mirroring `InlineAttr::expands` — kept in lockstep so any
/// live Loro state between save-time rebuilds behaves like the SpanSet.
fn style_config() -> StyleConfigMap {
    let mut map = StyleConfigMap::new();
    for key in STYLE_KEYS {
        let expand = match key {
            "code" | "link" | "footnote" => ExpandType::None,
            _ => ExpandType::After,
        };
        map.insert(key.into(), StyleConfig { expand });
    }
    map
}

pub struct Store {
    doc: LoroDoc,
    path: PathBuf,
    /// The version of the file we last saw, shared with every save in
    /// flight: the worker checks and advances it as each one lands.
    disk: Arc<Mutex<DiskCopy>>,
    /// Fingerprints of what the last save actually wrote (or what the file
    /// held at open). `save_with_state` used to rewrite the annotations,
    /// blocks and undo-history JSON — and unmark+remark every formatting
    /// span — on EVERY idle save, unchanged or not; in an append-only CRDT
    /// every rewrite is new oplog forever (the reporter's 4.8 MB file held
    /// 5.7 KB of prose). Now each piece writes only when its content
    /// actually changed.
    saved: std::cell::RefCell<SavedHashes>,
    /// Journal items already pushed to the list containers (runs, events):
    /// a save appends only the tail past these counts. Seeded from the file
    /// at open; a fresh document starts at zero.
    journal_saved: std::cell::RefCell<(usize, usize)>,
    /// The doc's frontiers as of open / the last prepared save — the quit
    /// guard's clean predicate (`needs_save`). The editor's `store_dirty`
    /// flag only knows about edits routed through its dirty chokepoint;
    /// open-time session seals, idle-gap "Session" checkpoints and the
    /// cold-read seal mutate the doc directly, and a close must still
    /// flush them (papercuts LAW 2: never exit with unflushed bytes).
    saved_frontiers: std::cell::RefCell<Frontiers>,
    /// A pristine old-schema file may not be replaced until its backup and
    /// ledger entry are both durable. Open still succeeds so the writer can
    /// read and recover their work; every save reports this exact failure.
    save_blocked: Option<String>,
    /// Where undo waits between sessions (store/undo.rs).
    undo: Option<Arc<undo::UndoShelf>>,
}

/// See `Store::saved`. Zeroes mean "unknown" — the next save writes.
#[derive(Default)]
struct SavedHashes {
    annotations: u64,
    blocks: u64,
    spans: u64,
    /// The graveyard's own fingerprint channel (review B12). The `blocks`
    /// channel also covers the out-of-band boundary indexes, since they move
    /// only when block structure does (both driven by `BlockMap::on_edit`) and
    /// are a few bytes — so their JSON is folded into the blocks fingerprint.
    graveyard: u64,
    /// The provenance records' channel (same discipline as the graveyard).
    provenance: u64,
}

/// Content fingerprint for the save guards (not cryptographic — this only
/// ever compares a process's own serializations with each other).
fn fingerprint(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// The blocks channel's fingerprint over the kinds JSON and BOTH boundary
/// indexes, so a boundary-only change (a seam born or evaporated without
/// touching kinds) still triggers exactly one write of all three keys. An
/// old file that never uses asides fingerprints `kinds` + `null` + `null`,
/// matching a save that stays `None`, so nothing is written.
fn blocks_fingerprint(blocks: &BlockMap) -> u64 {
    let kinds = serde_json::to_string(blocks.kinds()).unwrap_or_default();
    let boundary = serde_json::to_string(&blocks.aside_boundary()).unwrap_or_default();
    let scrap_line = serde_json::to_string(&blocks.scrap_line()).unwrap_or_default();
    fingerprint(&format!("{kinds}\u{1}{boundary}\u{1}{scrap_line}"))
}

/// A panicked save thread must not take the disk record down with it: every
/// state `DiskCopy` can be left in is safe to check against.
fn lock(disk: &Mutex<DiskCopy>) -> std::sync::MutexGuard<'_, DiskCopy> {
    disk.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// An immutable Loro snapshot which is safe to move to a filesystem thread.
/// `LoroDoc` itself remains confined to the UI thread; after export, the
/// worker owns only bytes and a path.
pub struct PreparedSave {
    path: PathBuf,
    bytes: Vec<u8>,
    /// `Some` for the open document itself, whose file is only replaced
    /// while it still holds what we last saw. `None` for a copy the writer
    /// just named in a save dialog, which already asked about replacing.
    disk: Option<Arc<Mutex<DiskCopy>>>,
    undo: Option<undo::UndoSave>,
}

impl PreparedSave {
    pub fn write(self) -> io::Result<()> {
        match &self.disk {
            Some(disk) => lock(disk).write(&self.path, &self.bytes)?,
            None => atomic_write(&self.path, &self.bytes)?,
        }
        if let Some(undo) = self.undo {
            undo.write();
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SaveGeneration(u64);

pub struct SaveCompletion {
    pub generation: SaveGeneration,
    pub result: io::Result<()>,
}

/// A single-consumer queue proves generation N reaches replacement before
/// N+1, so an older snapshot can never overwrite a newer one.
pub struct SaveWorker {
    /// `None` only inside `Drop`: closing the queue is what ends the
    /// thread's `recv`, so the sender must go before the join.
    requests: Option<mpsc::Sender<(SaveGeneration, PreparedSave)>>,
    completions: mpsc::Receiver<SaveCompletion>,
    /// Taken by `Drop`; `None` never occurs while the worker is in use.
    thread: Option<std::thread::JoinHandle<()>>,
    next_generation: u64,
}

impl SaveWorker {
    pub fn new() -> Self {
        Self::with_notify(|| {})
    }

    /// A worker whose thread calls `notify` after posting each completion.
    /// The hook is how a save's arrival WAKES the owning thread (the editor
    /// parks a waker behind it) instead of the completion sitting in the
    /// channel until the next 1s heartbeat — the quit guard's "a fast final
    /// write closes the window in milliseconds, not a second" requirement.
    pub fn with_notify(notify: impl Fn() + Send + 'static) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<(SaveGeneration, PreparedSave)>();
        let (completion_tx, completion_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("strop-save".into())
            .spawn(move || {
                while let Ok((generation, save)) = request_rx.recv() {
                    let result = save.write();
                    if completion_tx
                        .send(SaveCompletion { generation, result })
                        .is_err()
                    {
                        break;
                    }
                    notify();
                }
            })
            .expect("spawn filesystem save worker");
        Self {
            requests: Some(request_tx),
            completions: completion_rx,
            thread: Some(thread),
            next_generation: 0,
        }
    }

    pub fn request(&mut self, save: PreparedSave) -> SaveGeneration {
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .expect("save generation overflow");
        let generation = SaveGeneration(self.next_generation);
        self.requests
            .as_ref()
            .expect("save worker queue closed")
            .send((generation, save))
            .expect("save worker unexpectedly stopped");
        generation
    }

    pub fn try_completion(&self) -> Option<SaveCompletion> {
        self.completions.try_recv().ok()
    }

    pub fn wait_for(&self, generation: SaveGeneration) -> SaveCompletion {
        loop {
            let completion = self
                .completions
                .recv()
                .expect("save worker unexpectedly stopped");
            if completion.generation == generation {
                return completion;
            }
        }
    }
}

/// The worker never outlives its owner. An orphaned thread still holds a
/// path it is about to write and a `notify` hook aimed at whoever spawned
/// it — so it can land a file, or ring a doorbell, after the editor that
/// asked for it is gone. Closing the queue ends `recv`, and the join turns
/// "the worker is dropped" into "everything it still had in it has
/// happened".
///
/// So the drop WAITS, and the wait is honest about its size: a closed
/// sender discards nothing, so it covers every request still queued, and
/// the filesystem is its only bound — a wedged mount blocks here the way
/// it blocks anywhere. At quit that costs nothing: LAW 2's flush
/// (`Editor::flush_saves`, from the app-quit observer) has already waited
/// for the newest generation, so the queue is empty by the time the editor
/// is dropped. Anywhere else — a test teardown, or a re-`attach_store` if
/// one is ever written — the wait is the same one that flush would have
/// made, and it is what makes shutdown hermetic.
///
/// One ordering here is load-bearing and easy to tidy away: `completions`
/// must still be ALIVE while the join runs, and it is, only because
/// `Drop::drop` precedes the field drops. Release the receiver first and
/// the worker's `send` fails, it breaks out without notifying, and any
/// `wait_for` parked on that generation meets a dead channel.
///
/// Nothing here can deadlock. The completion channel is unbounded, so
/// `send` never waits; the notify hook posts a runnable to the platform's
/// run loop and never waits on it either; so the thread's only blocking
/// points are the closed queue and the write itself.
impl Drop for SaveWorker {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(thread) = self.thread.take() {
            // A worker that died of its own panic already surfaced through
            // `request`; a dying editor is not the place to re-raise it.
            let _ = thread.join();
        }
    }
}

impl Default for SaveWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    /// Deterministic fixture seam. A release-corpus writer calls this before
    /// its first operation; production documents keep Loro's random peer id.
    #[doc(hidden)]
    pub fn debug_set_peer_id(&self, peer: u64) {
        self.doc.set_peer_id(peer).expect("unused fixture peer id");
    }

    /// Rename/move the on-disk file; subsequent saves follow. Refuses to
    /// overwrite — renaming is never allowed to destroy another document.
    pub fn rename_file(&mut self, new_path: impl Into<PathBuf>) -> io::Result<()> {
        self.rename_file_after(new_path.into(), || ())
    }

    /// `gap` runs when the last look is over, where a test puts what a sync
    /// client might do before the rename.
    fn rename_file_after(&mut self, new_path: PathBuf, gap: impl FnOnce()) -> io::Result<()> {
        if new_path == self.path {
            return Ok(());
        }
        if new_path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", new_path.display()),
            ));
        }
        if let Some(dir) = new_path.parent() {
            fs::create_dir_all(dir)?;
        }
        // Never on disk, there is nothing to move, whatever is there by now.
        if lock(&self.disk).untouched() {
            gap();
            self.path = new_path;
            return Ok(());
        }
        // A file under our name that we neither read nor wrote is not ours to
        // carry along. No save of ours known, we just take the new name;
        // otherwise the caller merges first.
        let ours = lock(&self.disk).check(&self.path);
        match ours {
            Err(e) if crate::disk::is_changed_on_disk(&e) && !lock(&self.disk).exists() => {
                self.path = new_path;
                return Ok(());
            }
            checked => checked?,
        }
        gap();
        // The file may not exist yet (brand-new doc before first save) —
        // that's fine, the path is still just where saves will land.
        match crate::disk::rename_to_free(&self.path, &new_path) {
            // A file can replace ours after that look. Whatever moved is
            // looked at once more, and a stranger's goes back.
            Ok(()) => match lock(&self.disk).check(&new_path) {
                Err(e) if crate::disk::is_changed_on_disk(&e) => {
                    if let Err(e) = crate::disk::rename_to_free(&new_path, &self.path) {
                        eprintln!("strop: another program's file stays renamed: {e}");
                    }
                    return Err(e);
                }
                _ => {}
            },
            // Unborn — or born and then deleted under us, and then the words
            // live only in this window until the next save writes them.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if lock(&self.disk).exists() {
                    *self.saved_frontiers.borrow_mut() = Frontiers::default();
                }
            }
            // Escaping a portal mount crosses filesystems (FUSE → host);
            // rename can't, copy-then-remove can. If the remove fails,
            // keep both files — two copies beat zero.
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                crate::disk::copy_to_free(&self.path, &new_path)?;
                let mut disk = lock(&self.disk);
                if let Err(e) = disk.check(&new_path) {
                    let _ = fs::remove_file(&new_path); // our own copy
                    return Err(e);
                }
                if let Err(e) = disk.check(&self.path).and_then(|_| fs::remove_file(&self.path)) {
                    eprintln!("strop: rename left the old file behind: {e}");
                }
            }
            Err(e) => return Err(e),
        }
        self.path = new_path;
        Ok(())
    }

    /// Open a `.strop` file. Returns the store and, when the file already
    /// existed, its text, formatting, and block kinds (None = brand-new).
    pub fn open(path: impl Into<PathBuf>) -> io::Result<(Self, Option<Loaded>)> {
        Self::open_with_backup_destination(path, None)
    }

    pub fn open_with_backup_destination(
        path: impl Into<PathBuf>,
        backup_destination: Option<&Path>,
    ) -> io::Result<(Self, Option<Loaded>)> {
        let path = path.into();
        let doc = LoroDoc::new();
        doc.config_text_style(style_config());
        match DiskCopy::read(&path) {
            Ok((mut disk, bytes)) => {
                doc.import(&bytes).map_err(import_failure)?;
                let source_schema = schema_version_of(&doc)?;
                // The compatibility verdict comes FIRST, before anything can
                // touch the disk. A refusal that has already written a backup
                // and a ledger line is not a refusal — and the two gates are
                // independent, so a file can name a min_reader we cannot meet
                // while its schema_version still looks old enough to migrate.
                // (Sol review, PR #40: the old order backed up, then refused.)
                let write_gate = match migrate_schema(&doc)? {
                    Compat::ReadWrite => None,
                    Compat::ReadOnly(reason) => Some(reason),
                };
                if write_gate.is_none() {
                    crate::disk::settle_half_written(&path, |left| adds_nothing(&doc, left));
                }
                let save_blocked = if source_schema < CURRENT_SCHEMA_VERSION {
                    backup_destination.and_then(|destination| {
                        durable_backup(
                            destination,
                            &path,
                            source_schema,
                            &bytes,
                            "pre-migration",
                        )
                        .err()
                        .map(|e| format!(
                            "saving refused: migration backup for {} failed: {e}",
                            path.display()
                        ))
                    })
                } else {
                    None
                };
                // The write gate joins the backup gate in the same channel,
                // and the same `save_blocked.is_none()` below already keeps
                // compaction away from a file we may not rewrite — which is
                // the case that matters, since compaction is the one path
                // that re-exports SHALLOW and so can drop the unread.
                let save_blocked = save_blocked.or(write_gate);
                let doc = if save_blocked.is_none() {
                    compact_on_open(doc, &bytes, &path, &mut disk, backup_destination)
                } else {
                    doc
                };
                let store = Self {
                    doc,
                    path,
                    disk: Arc::new(Mutex::new(disk)),
                    saved: Default::default(),
                    journal_saved: Default::default(),
                    saved_frontiers: Default::default(),
                    save_blocked,
                    undo: None,
                };
                // The aside boundary persists as its OWN key beside "kinds"
                // (review B13/H42): an older build reads only "kinds" and so
                // ignores it — compost folds into the manuscript, nothing
                // resets. `read_state_of` applies it, HERE and for every
                // materialized checkpoint state alike.
                let (mut text, mut spans, blocks) = store.read_state();
                let journal = journal_of(&store.doc);
                *store.journal_saved.borrow_mut() =
                    (journal.runs.len(), journal.events.len());
                let mut graveyard = match store.doc.get_map(GRAVEYARD_CONTAINER).get("list") {
                    Some(v) => match v.into_value() {
                        Ok(LoroValue::String(json)) => {
                            serde_json::from_str(&json).unwrap_or_default()
                        }
                        _ => Graveyard::default(),
                    },
                    None => Graveyard::default(),
                };
                let mut provenance = match store.doc.get_map(PROVENANCE_CONTAINER).get("list") {
                    Some(v) => match v.into_value() {
                        Ok(LoroValue::String(json)) => {
                            serde_json::from_str(&json).unwrap_or_default()
                        }
                        _ => Provenance::default(),
                    },
                    None => Provenance::default(),
                };
                let history = match store.doc.get_map(SESSION_CONTAINER).get("history") {
                    Some(v) => match v.into_value() {
                        Ok(LoroValue::String(json)) => serde_json::from_str(&json).ok(),
                        _ => None,
                    },
                    None => None,
                };
                let mut annotations = match store.doc.get_map(ANNOTATIONS_CONTAINER).get("list") {
                    Some(v) => match v.into_value() {
                        Ok(LoroValue::String(json)) => {
                            serde_json::from_str(&json).unwrap_or_default()
                        }
                        _ => Annotations::default(),
                    },
                    None => Annotations::default(),
                };
                // Open-time caption migration (docs/inline-images.md §10):
                // a legacy non-empty caption moves into the block's line.
                // The persisted undo stacks predate the inserted text and
                // their positions cannot be trusted across it, so a
                // migrating open drops them — the one-time loss the
                // History arity guard already set precedent for.
                let migrated = migrate_image_captions(
                    &store.doc,
                    &mut text,
                    &mut spans,
                    &blocks,
                    &mut annotations,
                    &mut graveyard,
                    &mut provenance,
                );
                let history = if migrated { None } else { history };
                // Repair untrusted side state against the text it describes —
                // AFTER the migration, whose caption insert is the last thing
                // to move the text and the offsets that index it.
                let len_chars = text.chars().count();
                annotations.normalize(len_chars);
                graveyard.normalize(len_chars);
                provenance.normalize(len_chars);
                // Seed the save guards with what the file already holds, so
                // the session's first unchanged save rewrites nothing.
                *store.saved.borrow_mut() = SavedHashes {
                    annotations: fingerprint(
                        &serde_json::to_string(&annotations).unwrap_or_default(),
                    ),
                    blocks: blocks_fingerprint(&blocks),
                    graveyard: fingerprint(
                        &serde_json::to_string(&graveyard).unwrap_or_default(),
                    ),
                    provenance: fingerprint(
                        &serde_json::to_string(&provenance).unwrap_or_default(),
                    ),
                    // Seed from the file's spans JSON when it has one. A
                    // legacy MARKS file seeds 0 ("unknown") instead — its
                    // loaded spans would re-serialize to the very hash we'd
                    // seed, and the upgrade write must not be skipped.
                    spans: if store.doc.get_map(BLOCKS_CONTAINER).get("spans").is_some() {
                        fingerprint(&serde_json::to_string(&spans).unwrap_or_default())
                    } else {
                        0
                    },
                };
                if migrated {
                    // The file still holds the PRE-shift anchors: zero every
                    // guard (0 = "unknown, next save writes") so the shifted
                    // spans/notes/graveyard/provenance and the emptied
                    // history all reach disk — except blocks, whose cleared
                    // kinds the migration already wrote itself.
                    let blocks_hash = store.saved.borrow().blocks;
                    *store.saved.borrow_mut() = SavedHashes {
                        blocks: blocks_hash,
                        ..Default::default()
                    };
                }
                // The clean-close baseline is the doc AS OPENED — after the
                // open-time normalizations above (schema/caption migration,
                // compaction). A read-only session therefore closes without
                // a write; a legacy file's migrations simply re-run at the
                // next open (deterministic) and persist with the first real
                // save, instead of every glance rewriting the file.
                *store.saved_frontiers.borrow_mut() = store.doc.oplog_frontiers();
                Ok((
                    store,
                    Some(Loaded {
                        text,
                        spans,
                        blocks,
                        history,
                        annotations,
                        journal,
                        graveyard,
                        provenance,
                    }),
                ))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // The first save of all may have been the one cut short.
                crate::disk::settle_half_written(&path, |left| adds_nothing(&doc, left));
                Ok((
                    Self {
                        doc,
                        path,
                        disk: Default::default(),
                        saved: Default::default(),
                        journal_saved: Default::default(),
                        // An empty doc over a missing file: the default (empty)
                        // frontiers already say "nothing to flush".
                        saved_frontiers: Default::default(),
                        save_blocked: None,
                        undo: None,
                    },
                    None,
                ))
            }
            Err(e) => Err(e),
        }
    }

    /// Text + formatting + block kinds at the doc's *current* version
    /// (which `state_at` temporarily moves).
    fn read_state(&self) -> (String, SpanSet, BlockMap) {
        read_state_of(&self.doc)
    }

    /// Store an image asset in-file; returns its id for Image{src}.
    /// Content-addressed (blake3) — identical pastes dedupe; the document
    /// stays a single portable file.
    pub fn put_asset(&self, bytes: Vec<u8>, ext: &str) -> String {
        let id = format!("asset:{}.{ext}", blake3::hash(&bytes).to_hex());
        let assets = self.doc.get_map(ASSETS_CONTAINER);
        if assets.get(&id).is_none() {
            if let Err(e) = assets.insert(&id, bytes) {
                eprintln!("strop: store asset: {e}");
            }
            self.doc.commit();
        }
        id
    }

    pub fn get_asset(&self, id: &str) -> Option<Vec<u8>> {
        self.with_asset(id, <[u8]>::to_vec)
    }

    /// Look at an asset's bytes where they lie — for a reader of headers,
    /// a book's worth of pictures is a lot to copy.
    pub fn with_asset<R>(&self, id: &str, read: impl FnOnce(&[u8]) -> R) -> Option<R> {
        match self.doc.get_map(ASSETS_CONTAINER).get(id)?.into_value() {
            Ok(LoroValue::Binary(b)) => Some(read(&b)),
            _ => None,
        }
    }

    /// Does `id` resolve in THIS document's store? The §9 paste precedence
    /// asks existence only — no byte copy out of Loro for a yes/no.
    pub fn has_asset(&self, id: &str) -> bool {
        self.doc.get_map(ASSETS_CONTAINER).get(id).is_some()
    }

    /// Record a named checkpoint at the current version. The state is
    /// materialized NOW — one cheap read of the live doc — so nothing ever
    /// has to time-travel back here (Checkpoint::state).
    pub fn add_checkpoint(&self, name: &str, manual: bool) {
        let state = self.read_state();
        self.add_checkpoint_with_state(name, manual, state);
    }

    /// Name a caller-reconstructed moment without checking out or mutating
    /// the live document. Names are intentionally not unique.
    pub fn add_checkpoint_at(
        &self,
        name: &str,
        timestamp_ms: i64,
        state: CheckpointState,
    ) {
        self.doc.commit();
        let checkpoint = Checkpoint {
            name: name.to_owned(),
            created_unix: timestamp_ms / 1000,
            created_ms: Some(timestamp_ms),
            frontiers: self.doc.oplog_frontiers().encode(),
            manual: true,
            state: Some(state),
            aside: false,
        };
        match serde_json::to_string(&checkpoint) {
            Ok(json) => {
                let list = self.doc.get_list(CHECKPOINTS_CONTAINER);
                if let Err(e) = list.push(json) {
                    eprintln!("strop: record checkpoint: {e}");
                }
                self.doc.commit();
            }
            Err(e) => eprintln!("strop: encode checkpoint: {e}"),
        }
    }

    /// `add_checkpoint` with the state supplied by a caller that already
    /// holds it — skips re-deriving it from the doc, which has the words but
    /// not yet the formatting of anything done since the last save.
    pub fn add_checkpoint_with_state(
        &self,
        name: &str,
        manual: bool,
        (text, spans, blocks): (String, SpanSet, BlockMap),
    ) {
        self.doc.commit();
        let created_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let checkpoint = Checkpoint {
            name: name.to_owned(),
            created_unix: created_ms / 1000,
            created_ms: Some(created_ms),
            frontiers: self.doc.oplog_frontiers().encode(),
            manual,
            state: Some(CheckpointState { text, spans, blocks }),
            aside: false,
        };
        match serde_json::to_string(&checkpoint) {
            Ok(json) => {
                let list = self.doc.get_list(CHECKPOINTS_CONTAINER);
                if let Err(e) = list.push(json) {
                    eprintln!("strop: record checkpoint: {e}");
                }
                self.doc.commit();
            }
            Err(e) => eprintln!("strop: encode checkpoint: {e}"),
        }
    }

    /// Rig hook (`seed:legacy`): push a checkpoint at an EXPLICIT past
    /// timestamp with a materialized state — synthesizes a legacy file's
    /// history (checkpoints only, empty journal) without a fortnight of real
    /// editing. The public API always stamps `now`; only this test seam can
    /// backdate. Never called outside the smoke rig.
    pub fn debug_push_checkpoint(
        &self,
        name: &str,
        created_unix: i64,
        manual: bool,
        state: CheckpointState,
    ) {
        self.doc.commit();
        let checkpoint = Checkpoint {
            name: name.to_owned(),
            created_unix,
            created_ms: None,
            frontiers: self.doc.oplog_frontiers().encode(),
            manual,
            state: Some(state),
            aside: false,
        };
        match serde_json::to_string(&checkpoint) {
            Ok(json) => {
                let list = self.doc.get_list(CHECKPOINTS_CONTAINER);
                if let Err(e) = list.push(json) {
                    eprintln!("strop: seed checkpoint: {e}");
                }
                self.doc.commit();
            }
            Err(e) => eprintln!("strop: encode seed checkpoint: {e}"),
        }
    }

    /// Rename a checkpoint; renaming an automatic entry makes it named
    /// (manual), per the rewind research. An EMPTY name is the inverse verb
    /// — demotion: the version keeps its recorded state (nothing is lost)
    /// and returns to an unnamed station, off the strip's label lane.
    pub fn rename_checkpoint(&self, ix: usize, name: &str) {
        let list = self.doc.get_list(CHECKPOINTS_CONTAINER);
        let Some(v) = list.get(ix) else { return };
        let Ok(LoroValue::String(json)) = v.into_value() else {
            return;
        };
        let Ok(mut cp) = serde_json::from_str::<Checkpoint>(&json) else {
            return;
        };
        cp.name = name.to_owned();
        cp.manual = !name.is_empty();
        match serde_json::to_string(&cp) {
            Ok(json) => {
                // Insert-before-delete (see `set_checkpoint_state`): a failed
                // insert must not drop the checkpoint being renamed.
                if let Err(e) = list.insert(ix, json) {
                    eprintln!("strop: rename checkpoint: {e}");
                    return;
                }
                let _ = list.delete(ix + 1, 1);
                self.doc.commit();
            }
            Err(e) => eprintln!("strop: encode checkpoint: {e}"),
        }
    }

    /// Add a checkpoint only if the document state actually differs from
    /// the most recent checkpoint — empty sessions never clutter the rail
    /// (the research's top Docs complaint).
    pub fn add_checkpoint_if_changed(&self, name: &str, manual: bool) {
        let current = self.read_state();
        self.seal_session_with(name, manual, current);
    }

    /// Open-time session sealing with the state `open` already produced —
    /// no re-derivation. While the file is MID-MIGRATION (its last
    /// checkpoint has no materialized state yet), sealing defers to the
    /// next launch: the comparison would need a multi-second historical
    /// checkout, and the background backfill is about to make it free.
    pub fn seal_session_with(
        &self,
        name: &str,
        manual: bool,
        current: (String, SpanSet, BlockMap),
    ) {
        if let Some(last) = self.checkpoints().last() {
            let Some(state) = &last.state else {
                return; // legacy checkpoint mid-migration — seal next launch
            };
            // Full (text, spans, blocks) comparison: a session that only
            // bolded or restructured headings still deserves a rewind
            // point — text-only comparison made such work unreachable.
            if (&state.text, &state.spans, &state.blocks)
                == (&current.0, &current.1, &current.2)
            {
                return;
            }
        }
        self.add_checkpoint_with_state(name, manual, current);
    }

    /// A checkpoint's document state: the materialized copy when it has one
    /// (instant), else the legacy time-travel read (`state_at`, seconds on a
    /// long oplog — exists only until the background backfill lands).
    pub fn checkpoint_state(&self, cp: &Checkpoint) -> Option<(String, SpanSet, BlockMap)> {
        match &cp.state {
            Some(s) => Some((s.text.clone(), s.spans.clone(), s.blocks.clone())),
            None => self.state_at(&cp.frontiers),
        }
    }

    /// Do all checkpoints carry a materialized state? (True for every file
    /// this build has checkpointed; false until a legacy file's backfill.)
    pub fn checkpoints_materialized(&self) -> bool {
        self.checkpoints().iter().all(|cp| cp.state.is_some())
    }

    /// Attach a materialized state to a legacy checkpoint (the backfill's
    /// write-back). Refuses to overwrite an existing state — states are
    /// immutable once recorded. The checkpoint is found again by what it is:
    /// a merge may have reordered the list since the backfill read it.
    pub fn set_checkpoint_state(&self, of: &Checkpoint, state: CheckpointState) {
        let list = self.doc.get_list(CHECKPOINTS_CONTAINER);
        let Some(ix) = self.checkpoints().iter().position(|cp| {
            cp.state.is_none() && cp.frontiers == of.frontiers && cp.name == of.name
        }) else {
            return;
        };
        let Some(v) = list.get(ix) else { return };
        let Ok(LoroValue::String(json)) = v.into_value() else {
            return;
        };
        let Ok(mut cp) = serde_json::from_str::<Checkpoint>(&json) else {
            return;
        };
        if cp.state.is_some() {
            return;
        }
        cp.state = Some(state);
        match serde_json::to_string(&cp) {
            Ok(json) => {
                // Insert the updated copy BEFORE removing the old one: a failed
                // insert then leaves the original intact at `ix` and commits
                // nothing, so the checkpoint can never be lost outright.
                if let Err(e) = list.insert(ix, json) {
                    eprintln!("strop: backfill checkpoint state: {e}");
                    return;
                }
                let _ = list.delete(ix + 1, 1);
                self.doc.commit();
            }
            Err(e) => eprintln!("strop: encode checkpoint: {e}"),
        }
    }

    /// Current full snapshot as bytes — the input `materialize_checkpoint_states`
    /// chews through on a background thread (the live doc never blocks).
    pub fn export_bytes(&self) -> io::Result<Vec<u8>> {
        self.doc.export(ExportMode::Snapshot).map_err(io::Error::other)
    }

    /// Materialize the states of every checkpoint that lacks one, from a
    /// snapshot's BYTES — self-contained (its own private LoroDoc), so it can
    /// run on a background thread while the app keeps editing. Walks the
    /// checkpoints oldest→newest WITHOUT returning to the latest version
    /// between reads: each step is a short hop, where round-tripping from the
    /// tip cost 5–7 s per checkpoint on a long-lived file (the hang).
    /// Returns `(checkpoint, state)` pairs for `set_checkpoint_state`.
    pub fn materialize_checkpoint_states(bytes: &[u8]) -> Vec<(Checkpoint, CheckpointState)> {
        let doc = LoroDoc::new();
        doc.config_text_style(style_config());
        if doc.import(bytes).is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for cp in checkpoints_of(&doc) {
            if cp.state.is_some() {
                continue;
            }
            let Ok(frontiers) = Frontiers::decode(&cp.frontiers) else {
                continue;
            };
            if doc.checkout(&frontiers).is_err() {
                continue;
            }
            let (text, spans, blocks) = read_state_of(&doc);
            out.push((cp, CheckpointState { text, spans, blocks }));
        }
        out
    }

    pub fn checkpoints(&self) -> Vec<Checkpoint> {
        checkpoints_of(&self.doc)
    }

    /// Document state as of a checkpoint: time-travel there, read, return
    /// to the present. Restoring is the caller's ordinary (undoable) edit —
    /// history is append-only, never rewritten.
    pub fn state_at(&self, frontiers: &[u8]) -> Option<(String, SpanSet, BlockMap)> {
        let frontiers = Frontiers::decode(frontiers).ok()?;
        self.doc.checkout(&frontiers).ok()?;
        let state = self.read_state();
        // Returning can only fail on an op log the state rejects (a
        // forged import) or an open manual transaction — neither is
        // ours. Left detached, every later edit would be refused, so
        // this keeps the panic of loro's deprecated `checkout_to_latest`.
        self.doc
            .try_checkout_to_latest()
            .expect("return to the present after a checkpoint read");
        Some(state)
    }

    /// Rebuild Peritext marks + block kinds from the authoritative state,
    /// then snapshot. Durability only matters at the disk boundary, so
    /// neither is mirrored per-edit — this avoids expand-rule drift. Every
    /// channel is guarded by its `SavedHashes` fingerprint: an unchanged
    /// piece writes NOTHING, because in an append-only CRDT each rewrite is
    /// permanent oplog growth (the 4.8 MB-file bug class).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_save_with_state(
        &self,
        spans: &SpanSet,
        blocks: &BlockMap,
        history: &History,
        annotations: &Annotations,
        journal: &Journal,
        graveyard: &Graveyard,
        provenance: &Provenance,
    ) -> io::Result<PreparedSave> {
        // Journal: push only the tail past what the file already holds.
        // Callers settle the journal before saving, so every pushed item is
        // final — the containers stay strictly append-only (no rewrites, no
        // fingerprint needed).
        {
            let mut jsaved = self.journal_saved.borrow_mut();
            let runs = self.doc.get_list(JOURNAL_RUNS_CONTAINER);
            for run in &journal.runs[jsaved.0.min(journal.runs.len())..] {
                match serde_json::to_string(run) {
                    Ok(json) => {
                        if let Err(e) = runs.push(json) {
                            eprintln!("strop: persist journal run: {e}");
                        }
                    }
                    Err(e) => eprintln!("strop: encode journal run: {e}"),
                }
            }
            let events = self.doc.get_list(JOURNAL_EVENTS_CONTAINER);
            for ev in &journal.events[jsaved.1.min(journal.events.len())..] {
                match serde_json::to_string(ev) {
                    Ok(json) => {
                        if let Err(e) = events.push(json) {
                            eprintln!("strop: persist journal event: {e}");
                        }
                    }
                    Err(e) => eprintln!("strop: encode journal event: {e}"),
                }
            }
            *jsaved = (journal.runs.len(), journal.events.len());
        }
        let mut saved = self.saved.borrow_mut();
        match serde_json::to_string(annotations) {
            Ok(json) => {
                let h = fingerprint(&json);
                if h != saved.annotations {
                    if let Err(e) = self.doc.get_map(ANNOTATIONS_CONTAINER).insert("list", json) {
                        eprintln!("strop: persist annotations: {e}");
                    } else {
                        saved.annotations = h;
                    }
                }
            }
            Err(e) => eprintln!("strop: encode annotations: {e}"),
        }
        // Formatting persists as spans JSON. It used to persist as Peritext
        // marks, rebuilt by unmark-everything/remark-everything on every
        // save: each cycle left dead style anchors in the text state forever,
        // until reading the marks back (to_delta) cost 4.7 s on 5.7 KB of
        // prose — the slow-open/slow-checkout disease. Marks are now
        // read-only legacy (read_state_of falls back to them once, for files
        // saved before this).
        match serde_json::to_string(spans) {
            Ok(json) => {
                let h = fingerprint(&json);
                if h != saved.spans {
                    if let Err(e) = self.doc.get_map(BLOCKS_CONTAINER).insert("spans", json) {
                        eprintln!("strop: persist spans: {e}");
                    } else {
                        saved.spans = h;
                    }
                }
            }
            Err(e) => eprintln!("strop: encode spans: {e}"),
        }
        // Block kinds persist as JSON (like history/annotations/checkpoints in
        // this file), not a newline-joined token stream: a '\n' or '\r' inside
        // a CodeBlock.info / Image.src (reachable via .md import of an
        // entity-encoded URL) used to desync the token count and silently
        // collapse the whole BlockMap on reopen. JSON also carries Image
        // alt/caption, which the token format dropped.
        // Block kinds AND the out-of-band aside boundary share one fingerprint
        // channel (see `blocks_fingerprint`): the boundary is a separate key so
        // an older build that reads only "kinds" ignores it (compost folds into
        // the manuscript — text preserved, boundary dropped, documented).
        let h = blocks_fingerprint(blocks);
        if h != saved.blocks {
            let bmap = self.doc.get_map(BLOCKS_CONTAINER);
            let kinds = serde_json::to_string(blocks.kinds());
            let boundary = serde_json::to_string(&blocks.aside_boundary());
            let scrap_line = serde_json::to_string(&blocks.scrap_line());
            match (kinds, boundary, scrap_line) {
                (Ok(kinds), Ok(boundary), Ok(scrap_line)) => {
                    // A tail-era save writes the legacy `boundary` key as
                    // null (a top-era build then degrades to no-boundary,
                    // the documented safe path — never a misread) and the
                    // seam under its own `scrap_line` key.
                    if let Err(e) = bmap.insert("kinds", kinds) {
                        eprintln!("strop: persist blocks: {e}");
                    } else if let Err(e) = bmap.insert("boundary", boundary) {
                        eprintln!("strop: persist aside boundary: {e}");
                    } else if let Err(e) = bmap.insert("scrap_line", scrap_line) {
                        eprintln!("strop: persist scrap line: {e}");
                    } else {
                        saved.blocks = h;
                    }
                }
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                    eprintln!("strop: encode blocks: {e}")
                }
            }
        }
        match serde_json::to_string(graveyard) {
            Ok(json) => {
                let h = fingerprint(&json);
                if h != saved.graveyard {
                    if let Err(e) = self.doc.get_map(GRAVEYARD_CONTAINER).insert("list", json) {
                        eprintln!("strop: persist graveyard: {e}");
                    } else {
                        saved.graveyard = h;
                    }
                }
            }
            Err(e) => eprintln!("strop: encode graveyard: {e}"),
        }
        match serde_json::to_string(provenance) {
            Ok(json) => {
                let h = fingerprint(&json);
                if h != saved.provenance {
                    if let Err(e) = self.doc.get_map(PROVENANCE_CONTAINER).insert("list", json) {
                        eprintln!("strop: persist provenance: {e}");
                    } else {
                        saved.provenance = h;
                    }
                }
            }
            Err(e) => eprintln!("strop: encode provenance: {e}"),
        }
        // Undo no longer lives here (store/undo.rs); an older Strop's stack
        // leaves with the first save. The key stays read at open for them.
        let session = self.doc.get_map(SESSION_CONTAINER);
        if session.get("history").is_some()
            && let Err(e) = session.delete("history")
        {
            eprintln!("strop: drop the embedded undo: {e}");
        }
        drop(saved);
        self.collect_unreachable_assets(blocks, history, graveyard);
        self.doc.commit();
        let mut save = self.prepare_save()?;
        save.undo = self.prepare_undo(history);
        Ok(save)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_with_state(
        &self,
        spans: &SpanSet,
        blocks: &BlockMap,
        history: &History,
        annotations: &Annotations,
        journal: &Journal,
        graveyard: &Graveyard,
        provenance: &Provenance,
    ) -> io::Result<()> {
        self.prepare_save_with_state(
            spans,
            blocks,
            history,
            annotations,
            journal,
            graveyard,
            provenance,
        )?
        .write()
    }

    /// Save-time asset GC: an asset survives if the current document, the
    /// live graveyard (Put back can re-stamp an Image block —
    /// graveyard-interplay 9), any persisted undo/redo state (its BlockMap
    /// AND its Graveyard element), or any checkpoint's document still
    /// references it. (Deleting an image block orphans its bytes only once
    /// every survivor path has rotated away.)
    fn collect_unreachable_assets(
        &self,
        blocks: &BlockMap,
        history: &History,
        graveyard: &Graveyard,
    ) {
        let assets = self.doc.get_map(ASSETS_CONTAINER);
        if assets.is_empty() {
            return;
        }
        let mut reachable: std::collections::HashSet<String> = blocks
            .asset_refs()
            .chain(history.asset_refs())
            .chain(graveyard.asset_refs())
            .map(str::to_owned)
            .collect();
        let stored: Vec<String> = assets.keys().map(|k| k.to_string()).collect();
        // Cheap gate — the fix for multi-second idle-save stalls. If every stored
        // asset is already referenced by the LIVE doc or undo history, nothing can
        // be orphaned, so the delete loop below would delete nothing regardless of
        // what the checkpoints reference. Skip the per-checkpoint historical
        // checkout (`state_at`) — it costs ~1s each on a large oplog and was
        // running on EVERY save just to re-confirm "still referenced". Only when a
        // stored asset is MISSING from the live set (an image was deleted) do we
        // pay to check whether some checkpoint still needs it before reclaiming.
        if stored.iter().all(|id| reachable.contains(id)) {
            return;
        }
        // Materialized checkpoint states read instantly; only a legacy
        // checkpoint (pre-backfill) still pays the historical checkout.
        for cp in self.checkpoints() {
            if let Some((_, _, cp_blocks)) = self.checkpoint_state(&cp) {
                reachable.extend(cp_blocks.asset_refs().map(str::to_owned));
            }
        }
        for id in stored {
            if !reachable.contains(&id) {
                if let Err(e) = assets.delete(&id) {
                    eprintln!("strop: gc asset {id}: {e}");
                } else {
                    eprintln!("strop: gc'd unreferenced asset {id}");
                }
            }
        }
    }

    /// Seed a freshly created document with initial text.
    pub fn seed(&self, text: &str) {
        if !text.is_empty() {
            self.doc
                .get_text(TEXT_CONTAINER)
                .insert(0, text)
                .expect("seeding an empty Loro text cannot fail");
            self.doc.commit();
        }
    }

    /// Mirror buffer ops, in application order. Positions are char-indexed
    /// on both sides (ropey chars == Loro unicode positions); a mismatch is
    /// a programming error and panics loudly.
    pub fn apply(&self, ops: &[TextOp]) {
        let text = self.doc.get_text(TEXT_CONTAINER);
        for op in ops {
            if op.delete > 0 {
                text.delete(op.pos, op.delete).expect("mirrored delete");
            }
            if !op.insert.is_empty() {
                text.insert(op.pos, &op.insert).expect("mirrored insert");
            }
        }
        self.doc.commit();
    }

    pub fn text(&self) -> String {
        self.doc.get_text(TEXT_CONTAINER).to_string()
    }

    /// Atomic snapshot save: full history + state, temp file + rename.
    pub fn save(&self) -> io::Result<()> {
        self.prepare_save()?.write()
    }

    pub fn prepare_save(&self) -> io::Result<PreparedSave> {
        if let Some(reason) = &self.save_blocked {
            return Err(io::Error::other(reason.clone()));
        }
        stamp_schema_version(&self.doc)?;
        let bytes = self
            .doc
            .export(ExportMode::Snapshot)
            .map_err(io::Error::other)?;
        // These bytes ARE the doc at this frontier; once they land, disk
        // matches. Optimistic on write failure — but a failed write also
        // raises `save_error`, which every quit path checks before the
        // clean-close shortcut, so the LAW holds regardless.
        *self.saved_frontiers.borrow_mut() = self.doc.oplog_frontiers();
        Ok(PreparedSave {
            path: self.path.clone(),
            bytes,
            disk: Some(self.disk.clone()),
            undo: None,
        })
    }

    /// Has anything moved past the last PREPARED save (or the open read)?
    /// The frontiers baseline advances in `prepare_save`, before the bytes
    /// land — deliberately optimistic: a failed write raises `save_error`,
    /// and every quit path consults that alongside this predicate, so a
    /// lost write can never look clean (see `prepare_save`'s comment).
    /// Doc ops via the frontiers baseline; the journal's unpersisted tail by
    /// count (its items live editor-side until a save pushes them). The
    /// quit guard's clean predicate: false means a close may skip the final
    /// save entirely — nothing would be lost.
    pub fn needs_save(&self, journal: &Journal) -> bool {
        if *self.journal_saved.borrow() != (journal.runs.len(), journal.events.len()) {
            return true;
        }
        self.doc.oplog_frontiers() != *self.saved_frontiers.borrow()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Write a snapshot copy (full history) to another path; the open
    /// document keeps saving to its own.
    pub fn save_copy_to(&self, path: &Path) -> io::Result<()> {
        self.prepare_copy_to(path)?.write()
    }

    /// Prepare a full snapshot for another path without moving the open
    /// document. Export stays with the Loro owner; the immutable result may
    /// be written by a filesystem worker.
    pub fn prepare_copy_to(&self, path: &Path) -> io::Result<PreparedSave> {
        // A blocked document still lets a copy out: the block protects the
        // file it was opened from, and the copy is how the writer's new
        // words survive it. It keeps the version gates it was read with —
        // stamping ours on a newer Strop's file would lower them.
        if self.save_blocked.is_none() {
            stamp_schema_version(&self.doc)?;
        }
        let bytes = self.doc.export(ExportMode::Snapshot).map_err(io::Error::other)?;
        // "Copying" onto the open document, under any of its names, is an
        // ordinary save of it, and is refused like one.
        let itself = path == self.path
            || fs::canonicalize(path).is_ok_and(|to| {
                fs::canonicalize(&self.path).is_ok_and(|ours| to == ours)
            });
        if itself && let Some(reason) = &self.save_blocked {
            return Err(io::Error::other(reason.clone()));
        }
        let disk = itself.then(|| self.disk.clone());
        if let Some(shelf) = &self.undo {
            shelf.keep_for_a_copy();
        }
        Ok(PreparedSave { path: path.to_owned(), bytes, disk, undo: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::GraveRegion;
    use crate::Buffer;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("strop-test-{}-{tag}.strop", std::process::id()))
    }

    #[test]
    fn atomic_save_replaces_an_existing_file() {
        let path = temp_path("atomic-replace");
        fs::write(&path, b"old").unwrap();
        atomic_write(&path, b"new snapshot").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new snapshot");
        assert!(crate::disk::half_written(&path).is_empty());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rename_survives_a_filesystem_boundary() {
        // temp_dir is usually tmpfs while target/ sits on the repo's disk —
        // when they differ this exercises the CrossesDevices copy fallback
        // (the portal-mount escape); when they don't, plain rename covers
        // the same contract. Either way: content moves, old path empties.
        let old = temp_path("rename-across");
        let _ = fs::remove_file(&old);
        let (mut store, loaded) = Store::open(&old).unwrap();
        assert!(loaded.is_none());
        store.seed("the manuscript");
        store.save().unwrap();
        let written = fs::read(&old).unwrap();
        let far_dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/strop-test-rename");
        fs::create_dir_all(&far_dir).unwrap();
        let new = far_dir.join(format!("moved-{}.strop", std::process::id()));
        let _ = fs::remove_file(&new);

        store.rename_file(&new).unwrap();
        assert_eq!(store.path(), new);
        assert_eq!(fs::read(&new).unwrap(), written);
        assert!(!old.exists());
        let _ = fs::remove_file(&new);
    }

    /// A file that lands under our name between the look and the rename is
    /// not ours to move: not when we never saved, nor when it replaced what
    /// we did save, on this disk or on the way to another.
    #[test]
    fn a_rename_leaves_a_file_that_arrived_meanwhile() {
        let unsaved = born("rename-gap-unsaved", "whatever");
        fs::remove_file(&unsaved).unwrap();
        let (mut store, _) = Store::open(&unsaved).unwrap();
        let to = unsaved.with_file_name("new.strop");
        store.rename_file_after(to.clone(), || fs::write(&unsaved, "theirs").unwrap()).unwrap();
        assert_eq!(fs::read(&unsaved).unwrap(), b"theirs");
        assert!(!to.exists());
        assert_eq!(store.path(), to);

        let far = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/strop-test-rename");
        fs::create_dir_all(&far).unwrap();
        let far = far.join(format!("gap-{}.strop", std::process::id()));
        let _ = fs::remove_file(&far);
        let saved = born("rename-gap-saved", "ours");
        let (mut store, _) = Store::open(&saved).unwrap();
        for to in [to.with_file_name("other.strop"), far] {
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            let before = fs::read(&saved).unwrap();
            let gap = || fs::write(&saved, "theirs").unwrap();
            let refused = store.rename_file_after(to.clone(), gap).unwrap_err();
            assert!(crate::disk::is_changed_on_disk(&refused));
            assert_eq!(fs::read(&saved).unwrap(), b"theirs");
            assert!(!to.exists());
            assert_eq!(store.path(), saved);
            fs::write(&saved, before).unwrap();
        }
    }

    /// A private directory with one saved document in it.
    fn born(tag: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("strop-disk-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("essay.strop");
        let (store, _) = Store::open(&path).unwrap();
        store.seed(text);
        store.save().unwrap();
        path
    }

    fn type_at_start(store: &Store, text: &str) {
        store.apply(&[TextOp { pos: 0, delete: 0, insert: text.into() }]);
    }

    fn text_on_disk(path: &Path) -> String {
        Store::open(path).unwrap().1.unwrap().text
    }

    /// Syncthing, Dropbox, a second Strop: whoever wrote the file after we
    /// last looked, their work outranks our autosave until the writer says
    /// otherwise.
    #[test]
    fn a_save_refuses_to_bury_someone_elses_write() {
        let path = born("theirs", "base");
        let (ours, _) = Store::open(&path).unwrap();
        let (theirs, _) = Store::open(&path).unwrap();
        type_at_start(&theirs, "two hours of work ");
        theirs.save().unwrap();

        type_at_start(&ours, "x");
        assert!(ours.save().is_err(), "the save must refuse");
        assert_eq!(text_on_disk(&path), "two hours of work base");
        assert!(ours.save().is_err(), "and keep refusing on retry");
        assert_eq!(text_on_disk(&path), "two hours of work base");
    }

    /// The power goes when the new version is whole and not yet in place.
    #[test]
    fn a_save_cut_short_keeps_words_the_document_never_got() {
        let path = born("cut-short", "base");
        let old_bytes = fs::read(&path).unwrap();
        let (store, _) = Store::open(&path).unwrap();
        type_at_start(&store, "the last hour ");
        store.save().unwrap();
        let newer = fs::read(&path).unwrap();
        let date = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        let leave = |id: &str, bytes: &[u8]| {
            let file = path.with_file_name(format!("essay.strop.{id}.tmp"));
            fs::write(&file, bytes).unwrap();
            fs::File::options().write(true).open(&file).unwrap().set_modified(date).unwrap();
        };
        fs::write(&path, &old_bytes).unwrap();
        leave("0123456789abcdef", &newer);
        leave("1123456789abcdef", &newer[..newer.len() / 2]);
        leave("2123456789abcdef", &old_bytes);
        assert_eq!(text_on_disk(&path), "base");
        assert!(crate::disk::half_written(&path).is_empty());
        let kept = path.with_file_name("essay (recovered).strop");
        assert_eq!(text_on_disk(&kept), "the last hour base");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
    }

    /// The first save of all: there is no document to hold the words.
    #[test]
    fn a_first_save_cut_short_keeps_its_words() {
        let path = born("first-cut-short", "all there is");
        let whole = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let leave = |id: &str, bytes: &[u8], age: u64| {
            let file = path.with_file_name(format!("essay.strop.{id}.tmp"));
            fs::write(&file, bytes).unwrap();
            let date = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            fs::File::options().write(true).open(&file).unwrap().set_modified(date).unwrap();
        };
        leave("0123456789abcdef", &whole, 0);
        Store::open(&path).unwrap();
        assert_eq!(crate::disk::half_written(&path).len(), 1, "it may be under way");
        leave("0123456789abcdef", &whole, 300);
        leave("1123456789abcdef", &whole[..whole.len() / 2], 300);
        assert!(Store::open(&path).unwrap().1.is_none());
        assert_eq!(text_on_disk(&path.with_file_name("essay (recovered).strop")), "all there is");
        assert_eq!(crate::disk::half_written(&path).len(), 1, "half a file waits its day");
    }

    /// Two windows born on the same not-yet-existing path.
    #[test]
    fn an_unborn_document_refuses_to_bury_a_file_that_appeared() {
        let path = born("appeared", "whatever");
        fs::remove_file(&path).unwrap();
        let (ours, _) = Store::open(&path).unwrap();
        let (theirs, _) = Store::open(&path).unwrap();
        theirs.seed("their first draft");
        theirs.save().unwrap();
        ours.seed("x");
        assert!(ours.save().is_err());
        assert_eq!(text_on_disk(&path), "their first draft");
    }

    /// A backup tool that touches the file, or a sync client that rewrites
    /// the very same bytes, has changed nothing worth stopping for.
    #[test]
    fn a_rewrite_of_the_same_bytes_is_not_a_conflict() {
        let path = born("same", "base");
        let (store, _) = Store::open(&path).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, bytes).unwrap();
        type_at_start(&store, "x");
        store.save().unwrap();
        assert_eq!(text_on_disk(&path), "xbase");
    }

    /// A vanished file buries nothing: the save simply puts it back.
    #[test]
    fn a_save_recreates_a_deleted_file() {
        let path = born("deleted", "base");
        let (store, _) = Store::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        type_at_start(&store, "x");
        store.save().unwrap();
        type_at_start(&store, "y");
        store.save().unwrap();
        assert_eq!(text_on_disk(&path), "yxbase");
    }

    #[test]
    fn renaming_a_deleted_file_still_owes_the_disk_a_save() {
        let path = born("rename-gone", "base");
        let (mut store, loaded) = Store::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        store.rename_file(path.with_file_name("new.strop")).unwrap();
        assert!(store.needs_save(&loaded.unwrap().journal));
    }

    #[cfg(unix)]
    #[test]
    fn a_save_follows_the_symlink_and_keeps_the_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let real = born("symlink", "base");
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        let link = real.with_file_name("link.strop");
        symlink("essay.strop", &link).unwrap();
        let (store, _) = Store::open(&link).unwrap();
        type_at_start(&store, "x");
        store.save().unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(text_on_disk(&real), "xbase");
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
    }

    /// A file we may not rewrite is exactly the file whose rescue copy
    /// matters most.
    #[test]
    fn a_blocked_save_still_lets_a_copy_out() {
        let path = born("blocked", "unused");
        let legacy = LoroDoc::new();
        legacy.get_text(TEXT_CONTAINER).insert(0, "legacy").unwrap();
        legacy.commit();
        fs::write(&path, legacy.export(ExportMode::Snapshot).unwrap()).unwrap();
        let not_a_dir = path.with_file_name("backups");
        fs::write(&not_a_dir, b"in the way").unwrap();
        let (store, _) =
            Store::open_with_backup_destination(&path, Some(&not_a_dir)).unwrap();
        type_at_start(&store, "new prose, ");
        assert!(store.save().is_err());
        let copy = path.with_file_name("recovery.strop");
        store.save_copy_to(&copy).unwrap();
        assert_eq!(text_on_disk(&copy), "new prose, legacy");
        // Onto the protected file itself is no copy, whatever the name.
        let before = fs::read(store.path()).unwrap();
        assert!(store.save_copy_to(store.path()).is_err());
        #[cfg(unix)]
        {
            let alias = store.path().with_extension("alias");
            let _ = fs::remove_file(&alias);
            std::os::unix::fs::symlink(store.path(), &alias).unwrap();
            assert!(store.save_copy_to(&alias).is_err());
            fs::remove_file(&alias).unwrap();
        }
        assert_eq!(fs::read(store.path()).unwrap(), before);
    }

    #[test]
    fn sidecars_append_to_extensionless_dotted_names() {
        let path = Path::new("my-notes v0.2");
        assert_eq!(
            sidecar_path(path, ".tmp"),
            PathBuf::from("my-notes v0.2.tmp")
        );
        assert_eq!(
            sidecar_path(path, ".pre-compact.bak"),
            PathBuf::from("my-notes v0.2.pre-compact.bak")
        );
        assert_eq!(
            sidecar_path(Path::new("doc.strop"), ".tmp"),
            PathBuf::from("doc.strop.tmp")
        );
    }

    #[test]
    fn atomic_save_does_not_recreate_a_vanished_parent() {
        let dir = temp_path("vanished-parent");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("document.strop");
        fs::remove_dir(&dir).unwrap();

        assert!(atomic_write(&path, b"snapshot").is_err());
        assert!(!dir.exists());
        assert!(!path.exists());
        assert!(crate::disk::half_written(&path).is_empty());
    }

    #[test]
    fn save_worker_preserves_request_order() {
        let path = temp_path("worker-order");
        let mut worker = SaveWorker::new();
        let first = worker.request(PreparedSave {
            path: path.clone(),
            bytes: b"older".to_vec(),
            disk: None,
            undo: None,
        });
        let latest = worker.request(PreparedSave {
            path: path.clone(),
            bytes: b"newer".to_vec(),
            disk: None,
            undo: None,
        });
        assert!(first < latest);
        worker.wait_for(latest).result.unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"newer");
        let _ = fs::remove_file(path);
    }

    /// Dropping the worker is a boundary, not an abandonment: the thread is
    /// joined, so everything it still had in it — the write, and the ring
    /// that trails the completion — has already happened by the time the
    /// owner is gone. Nothing of the worker can reach a torn-down app.
    #[test]
    fn dropping_the_worker_joins_its_thread() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        let path = temp_path("worker-drop");
        let notified = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = notified.clone();
        // The hook announces itself and then HOLDS, until this test lets go
        // of it. No sleep is a proof: a sleeping hook only leaves a window,
        // and a test thread descheduled past it would read a finished count
        // and call a join-less drop correct.
        let (started, worker_started) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let mut worker = SaveWorker::with_notify(move || {
            let _ = started.send(());
            let _ = held.recv();
            seen.fetch_add(1, Ordering::SeqCst);
        });
        worker.request(PreparedSave {
            path: path.clone(),
            bytes: b"landed".to_vec(),
            disk: None,
            undo: None,
        });
        worker_started.recv().expect("the worker reached its notify hook");

        // Drop from a second thread, so the block itself is observable: the
        // drop cannot return while the hook is held, and THAT is the join.
        let (entering, entered) = mpsc::channel();
        let (dropped, drop_returned) = mpsc::channel();
        let dropper = std::thread::spawn(move || {
            let _ = entering.send(());
            drop(worker);
            let _ = dropped.send(());
        });
        entered.recv().expect("the dropping thread started");
        assert!(
            drop_returned.recv_timeout(Duration::from_millis(200)).is_err(),
            "the drop returned while the worker was still inside its hook"
        );
        assert_eq!(notified.load(Ordering::SeqCst), 0, "the hook is still held");

        // Let go, and the drop completes — with the hook run to its end.
        drop(release);
        drop_returned
            .recv_timeout(Duration::from_secs(10))
            .expect("the drop returned once the worker was free");
        dropper.join().expect("the dropping thread finished");
        assert_eq!(
            notified.load(Ordering::SeqCst),
            1,
            "the whole hook ran before the drop returned — no ring can follow"
        );
        assert_eq!(fs::read(&path).unwrap(), b"landed", "and the queued write landed");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn failed_write_does_not_stop_later_generations() {
        let blocker = temp_path("worker-fault-parent");
        fs::write(&blocker, b"not a directory").unwrap();
        let good = temp_path("worker-after-fault");
        let mut worker = SaveWorker::new();
        let bad_generation = worker.request(PreparedSave {
            path: blocker.join("document.strop"),
            bytes: b"cannot land".to_vec(),
            disk: None,
            undo: None,
        });
        let good_generation = worker.request(PreparedSave {
            path: good.clone(),
            bytes: b"survived".to_vec(),
            disk: None,
            undo: None,
        });
        let bad = worker.completions.recv().unwrap();
        assert_eq!(bad.generation, bad_generation);
        assert!(bad.result.is_err());
        worker.wait_for(good_generation).result.unwrap();
        assert_eq!(fs::read(&good).unwrap(), b"survived");
        let _ = fs::remove_file(blocker);
        let _ = fs::remove_file(good);
    }

    #[cfg(windows)]
    #[test]
    fn windows_atomic_replace_accepts_unicode_paths() {
        let path = temp_path("atomic-作品");
        fs::write(&path, b"before").unwrap();
        atomic_write(&path, b"after").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"after");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn checkpoint_millisecond_timestamp_round_trips_with_legacy_fallback() {
        let legacy: Checkpoint = serde_json::from_str(
            r#"{"name":"old","created_unix":7,"frontiers":[],"manual":false}"#,
        )
        .unwrap();
        assert_eq!(legacy.timestamp_ms(), 7_000);

        let exact = Checkpoint {
            name: "new".into(),
            created_unix: 7,
            created_ms: Some(7_654),
            frontiers: Vec::new(),
            manual: false,
            state: None,
            aside: false,
        };
        let back: Checkpoint = serde_json::from_str(&serde_json::to_string(&exact).unwrap()).unwrap();
        assert_eq!(back.timestamp_ms(), 7_654);
    }

    #[test]
    fn saves_stamp_the_schema_and_future_versions_fail_closed() {
        let path = temp_path("schema-version");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("versioned");
        store.save().unwrap();
        let (reopened, loaded) = Store::open(&path).unwrap();
        assert_eq!(loaded.unwrap().text, "versioned");
        assert_eq!(schema_version_of(&reopened.doc).unwrap(), CURRENT_SCHEMA_VERSION);

        let future = LoroDoc::new();
        future
            .get_map(META_CONTAINER)
            .insert(SCHEMA_VERSION_KEY, CURRENT_SCHEMA_VERSION as i64 + 1)
            .unwrap();
        future.commit();
        fs::write(&path, future.export(ExportMode::Snapshot).unwrap()).unwrap();
        let err = Store::open(&path).err().expect("future schema is refused");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(err.to_string().contains("uses schema"));
        let _ = fs::remove_file(path);
    }

    /// A file from a hypothetical future Strop: real prose, a schema this
    /// build has never seen, and the two gates its writer chose to declare.
    fn gated_future_bytes(text: &str, min_reader: u32, min_writer: u32) -> Vec<u8> {
        let doc = LoroDoc::new();
        doc.config_text_style(style_config());
        doc.get_text(TEXT_CONTAINER).insert(0, text).unwrap();
        let meta = doc.get_map(META_CONTAINER);
        meta.insert(SCHEMA_VERSION_KEY, CURRENT_SCHEMA_VERSION as i64 + 1).unwrap();
        meta.insert(MIN_READER_KEY, min_reader as i64).unwrap();
        meta.insert(MIN_WRITER_KEY, min_writer as i64).unwrap();
        // The v2-only feature this build knows nothing about.
        doc.get_map("footnotes").insert("list", "[{\"id\":7}]").unwrap();
        doc.commit();
        doc.export(ExportMode::Snapshot).unwrap()
    }

    /// The read gate: refused whole, out loud — and the bytes on disk are
    /// exactly the bytes we found. A refusal that edits the file is not a
    /// refusal. THE law: a document with data in it never opens blank.
    #[test]
    fn a_file_past_the_read_gate_is_refused_without_touching_it() {
        let path = temp_path("read-gate");
        let _ = fs::remove_file(&path);
        let original = gated_future_bytes("a manuscript from the future", 2, 2);
        fs::write(&path, &original).unwrap();

        let err = Store::open(&path).err().expect("read gate refuses");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(err.to_string().contains("understands schema 2"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), original, "a refused open rewrote the file");
        let _ = fs::remove_file(path);
    }

    /// The gates run before anything touches the disk. A file whose
    /// `schema_version` still looks migratable but whose `min_reader` we
    /// cannot meet used to get a backup and a ledger line written, and only
    /// THEN be refused (Sol review, PR #40). A refusal that has already
    /// written is not a refusal.
    #[test]
    fn a_refusal_never_reaches_the_backup_directory() {
        let dir = temp_path("refusal-backups");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.strop");
        let backups = dir.join("migration-backups");

        // schema_version 0 — old enough that the pre-migration backup path
        // fires — but a min_reader this build cannot meet.
        let doc = LoroDoc::new();
        doc.config_text_style(style_config());
        doc.get_text(TEXT_CONTAINER).insert(0, "prose behind a gate we fail").unwrap();
        let meta = doc.get_map(META_CONTAINER);
        meta.insert(SCHEMA_VERSION_KEY, 0_i64).unwrap();
        meta.insert(MIN_READER_KEY, CURRENT_SCHEMA_VERSION as i64 + 1).unwrap();
        doc.commit();
        let original = doc.export(ExportMode::Snapshot).unwrap();
        fs::write(&path, &original).unwrap();

        let err = Store::open_with_backup_destination(&path, Some(&backups))
            .err()
            .expect("the read gate refuses");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert_eq!(fs::read(&path).unwrap(), original, "a refused open rewrote the file");
        assert!(!backups.exists(), "a refused open wrote into the backup directory");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The write gate: readable, so the writer sees their words — and
    /// unwritable, so this build cannot be the one that drops what it never
    /// read. SQLite's write-version rule, and no compaction either.
    #[test]
    fn a_file_past_only_the_write_gate_opens_read_only() {
        let path = temp_path("write-gate");
        let _ = fs::remove_file(&path);
        let original = gated_future_bytes("still perfectly readable", 1, 2);
        fs::write(&path, &original).unwrap();

        let (store, loaded) = Store::open(&path).expect("read gate lets this through");
        assert_eq!(loaded.expect("a document, not a blank page").text, "still perfectly readable");
        let err = store.save().expect_err("the write gate holds");
        assert!(err.to_string().contains("Upgrade Strop"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), original, "a read-only open rewrote the file");
        let _ = fs::remove_file(path);
    }

    /// The whole point of splitting the two numbers: a purely ADDITIVE
    /// future file opens read-write in an older build, and the feature that
    /// build cannot see survives its save untouched.
    #[test]
    fn an_additive_future_file_opens_read_write_and_preserves_what_it_cannot_read() {
        let path = temp_path("additive-future");
        let _ = fs::remove_file(&path);
        fs::write(&path, gated_future_bytes("edited by an older build", 1, 1)).unwrap();

        let (store, loaded) = Store::open(&path).expect("additive files stay open");
        assert_eq!(loaded.expect("not a blank page").text, "edited by an older build");
        store.save().expect("and stay writable");

        let (reopened, _) = Store::open(&path).unwrap();
        assert!(
            reopened.doc.get_map("footnotes").get("list").is_some(),
            "an older build's save dropped a container it could not read",
        );
        let _ = fs::remove_file(path);
    }

    fn schema_zero_bytes(text: &str) -> Vec<u8> {
        let doc = LoroDoc::new();
        doc.config_text_style(style_config());
        doc.get_text(TEXT_CONTAINER).insert(0, text).unwrap();
        doc.get_map(META_CONTAINER)
            .insert(SCHEMA_VERSION_KEY, 0_i64)
            .unwrap();
        doc.commit();
        doc.export(ExportMode::Snapshot).unwrap()
    }

    #[test]
    fn migration_backup_transaction_blocks_save_at_every_boundary() {
        for boundary in [
            "backup-write",
            "backup-fsync",
            "ledger-append",
            "ledger-fsync",
            "dir-fsync",
        ] {
            let root = temp_path(boundary);
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let path = root.join("draft.strop");
            let backups = root.join("backups");
            let pristine = schema_zero_bytes("sacred draft");
            fs::write(&path, &pristine).unwrap();

            BACKUP_FAULT.with(|fault| fault.set(Some(boundary)));
            let (blocked, loaded) =
                Store::open_with_backup_destination(&path, Some(&backups)).unwrap();
            BACKUP_FAULT.with(|fault| fault.set(None));
            assert_eq!(loaded.unwrap().text, "sacred draft");
            let error = blocked.prepare_save().err().expect("save stays blocked");
            assert!(error.to_string().contains(boundary));
            assert_eq!(fs::read(&path).unwrap(), pristine);

            let (ready, _) =
                Store::open_with_backup_destination(&path, Some(&backups)).unwrap();
            ready.save().unwrap();
            let hash = blake3::hash(&pristine).to_hex().to_string();
            assert_eq!(fs::read(backups.join(format!("{hash}.strop"))).unwrap(), pristine);
            let ledger = fs::read_to_string(backups.join("ledger.jsonl")).unwrap();
            assert!(ledger.lines().any(|line| {
                let entry: BackupLedgerEntry = serde_json::from_str(line).unwrap();
                entry.blake3 == hash
                    && entry.source_schema == 0
                    && entry.kind == "pre-migration"
            }));
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn torn_ledger_tail_cannot_swallow_the_next_record() {
        let root = temp_path("torn-ledger-tail");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("draft.strop");
        let backups = root.join("backups");
        let pristine = schema_zero_bytes("survives a torn tail");
        fs::write(&path, &pristine).unwrap();
        // A crash mid-append leaves a partial record with no newline — the
        // next append must start on a fresh line, not weld onto the wreck.
        fs::create_dir_all(&backups).unwrap();
        fs::write(
            backups.join("ledger.jsonl"),
            br#"{"when":"2026-07-21T00:00:00Z","source_"#,
        )
        .unwrap();
        let (_store, loaded) =
            Store::open_with_backup_destination(&path, Some(&backups)).unwrap();
        assert_eq!(loaded.unwrap().text, "survives a torn tail");
        let hash = blake3::hash(&pristine).to_hex().to_string();
        let ledger = fs::read_to_string(backups.join("ledger.jsonl")).unwrap();
        assert!(ledger.lines().any(|line| {
            serde_json::from_str::<BackupLedgerEntry>(line)
                .is_ok_and(|entry| entry.blake3 == hash && entry.kind == "pre-migration")
        }));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn migrated_save_failure_keeps_the_pristine_backup() {
        let root = temp_path("migration-save-fault");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("draft.strop");
        let backups = root.join("backups");
        let pristine = schema_zero_bytes("before migration");
        fs::write(&path, &pristine).unwrap();
        let (store, _) =
            Store::open_with_backup_destination(&path, Some(&backups)).unwrap();

        BACKUP_FAULT.with(|fault| fault.set(Some("save")));
        assert!(store.save().is_err());
        BACKUP_FAULT.with(|fault| fault.set(None));
        assert_eq!(fs::read(&path).unwrap(), pristine);
        let hash = blake3::hash(&pristine).to_hex().to_string();
        assert_eq!(fs::read(backups.join(format!("{hash}.strop"))).unwrap(), pristine);
        store.save().unwrap();
        assert_ne!(fs::read(&path).unwrap(), pristine);
        let _ = fs::remove_dir_all(root);
    }

    /// Simulate a LEGACY file: strip the materialized state off every
    /// checkpoint record, leaving frontier-only checkpoints (what older
    /// builds wrote). Test-only — production states are immutable.
    fn strip_checkpoint_states(store: &Store) {
        let list = store.doc.get_list(CHECKPOINTS_CONTAINER);
        for ix in 0..list.len() {
            let Some(v) = list.get(ix) else { continue };
            let Ok(LoroValue::String(json)) = v.into_value() else {
                continue;
            };
            let Ok(mut cp) = serde_json::from_str::<Checkpoint>(&json) else {
                continue;
            };
            cp.state = None;
            let _ = list.delete(ix, 1);
            let _ = list.insert(ix, serde_json::to_string(&cp).unwrap());
        }
        store.doc.commit();
    }

    /// The oplog-bloat class: a save whose annotations/blocks/history/marks
    /// did not change must append NOTHING (in an append-only CRDT every
    /// rewrite is permanent growth — the 4.8 MB-file bug). And the guards
    /// must seed from the OPENED file, so a fresh session's first unchanged
    /// save is also a no-op. A real change still writes.
    #[test]
    fn unchanged_saves_append_nothing() {
        let path = temp_path("save-guard");
        let _ = fs::remove_file(&path);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("текст с примечанием");
        let spans = SpanSet::default();
        let blocks = BlockMap::from_kinds(vec![BlockKind::Paragraph]);
        let history = History::default();
        let mut notes = Annotations::default();
        notes.add(0..5, "заметка".into(), 0);

        store.save_with_state(&spans, &blocks, &history, &notes, &Journal::default(), &Graveyard::default(), &Provenance::default()).unwrap();
        let first = fs::metadata(&path).unwrap().len();
        for _ in 0..5 {
            store.save_with_state(&spans, &blocks, &history, &notes, &Journal::default(), &Graveyard::default(), &Provenance::default()).unwrap();
        }
        let after_idle = fs::metadata(&path).unwrap().len();
        assert_eq!(after_idle, first, "unchanged saves must not grow the file");

        // Guards persist across a reopen: the next session's first
        // unchanged save is also a no-op.
        drop(store);
        let (store, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        store
            .save_with_state(
                &loaded.spans,
                &loaded.blocks,
                &loaded.history.clone().unwrap_or_default(),
                &loaded.annotations,
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            after_idle,
            "reopened session's unchanged save must not grow the file"
        );

        // A real change still writes (and is readable after reopen).
        let mut notes2 = loaded.annotations.clone();
        notes2.add(6..7, "ещё".into(), 1);
        store
            .save_with_state(
                &loaded.spans,
                &loaded.blocks,
                &loaded.history.unwrap_or_default(),
                &notes2,
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        let (_, reloaded) = Store::open(&path).unwrap();
        assert_eq!(reloaded.unwrap().annotations.open().count(), 2);

        let _ = fs::remove_file(&path);
    }

    /// The journal roundtrips: settled runs and events survive reopen in
    /// order, an unchanged journal appends nothing (the containers are
    /// strictly append-only — same bloat class as the guards above), and a
    /// new tail appends only itself.
    #[test]
    fn journal_persists_appends_only_the_tail() {
        use crate::journal::{EditRun, JournalEvent};
        let path = temp_path("journal");
        let _ = fs::remove_file(&path);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("ночной паром");
        let spans = SpanSet::default();
        let blocks = BlockMap::from_kinds(vec![BlockKind::Paragraph]);
        let history = History::default();
        let notes = Annotations::default();

        let mut journal = Journal::default();
        journal.record(
            &TextOp {
                pos: 0,
                delete: 0,
                insert: "паром".into(),
            },
            1_000,
        );
        journal.settle();
        journal.record_event(JournalEvent::Pass {
            t: 2_000,
            mode: "developmental".into(),
            cards: 3,
        });
        store
            .save_with_state(&spans, &blocks, &history, &notes, &journal, &Graveyard::default(), &Provenance::default())
            .unwrap();
        let first = fs::metadata(&path).unwrap().len();

        // Unchanged journal: append nothing.
        for _ in 0..4 {
            store
                .save_with_state(&spans, &blocks, &history, &notes, &journal, &Graveyard::default(), &Provenance::default())
                .unwrap();
        }
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            first,
            "an unchanged journal must not grow the file"
        );

        // Reopen: the journal survives, in order, tail closed.
        drop(store);
        let (store, loaded) = Store::open(&path).unwrap();
        let mut journal = loaded.unwrap().journal;
        assert_eq!(journal.runs.len(), 1);
        assert_eq!(journal.runs[0].ins, "паром");
        assert_eq!(journal.events.len(), 1);

        // A new tail appends only itself (counters seeded from the file).
        journal.runs.push(EditRun {
            t0: 3_000,
            t1: 3_100,
            pos: 5,
            del_chars: 0,
            del_words: None,
            ins: " идёт".into(),
        });
        store
            .save_with_state(&spans, &blocks, &history, &notes, &journal, &Graveyard::default(), &Provenance::default())
            .unwrap();
        let (_, reloaded) = Store::open(&path).unwrap();
        let journal = reloaded.unwrap().journal;
        assert_eq!(journal.runs.len(), 2, "the tail landed once, not twice");
        assert_eq!(journal.runs[1].ins, " идёт");

        let _ = fs::remove_file(&path);
    }

    /// The wave-1 review's biggest catch: checkpoint states are materialized
    /// through `read_state_of`, which used to build boundary-None BlockMaps —
    /// so ANY restore silently merged the compost into the manuscript
    /// (exported, counted, AI-scoped) and the next save persisted the loss.
    /// The boundary must ride every materialized state.
    #[test]
    fn checkpoint_states_carry_the_aside_boundary() {
        let path = temp_path("boundary-cp");
        let _ = fs::remove_file(&path);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("compost line

manuscript opens here");
        let spans = SpanSet::default();
        let mut blocks =
            BlockMap::from_kinds(vec![BlockKind::Paragraph; 3]);
        blocks.set_aside_boundary(Some(1));
        store
            .save_with_state(
                &spans,
                &blocks,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();

        store.add_checkpoint("with rail", true);
        let cp = store.checkpoints().pop().unwrap();
        let (_, _, cp_blocks) = store.checkpoint_state(&cp).unwrap();
        assert_eq!(
            cp_blocks.aside_boundary(),
            Some(1),
            "a restored version must reproduce its rail"
        );

        let _ = fs::remove_file(&path);
    }

    /// The NAMED regression fixture (08 §2; adjudications "the foundation"):
    /// a legacy top-boundary file with a sealed old checkpoint. After the
    /// migration flips the live doc, (a) the live state reads back TAIL-era,
    /// (b) the legacy `boundary` key is written as null so a top-era build
    /// degrades to no-boundary instead of misreading, and (c) the sealed old
    /// checkpoint keeps its OWN era — states are immutable once recorded,
    /// and restoring one goes through normalization, never a misread.
    #[test]
    fn legacy_top_boundary_file_migrates_and_old_checkpoint_keeps_its_era() {
        use crate::document::{BoundaryEra, Document};
        let path = temp_path("era-migration");
        let _ = fs::remove_file(&path);

        // The legacy file: compost at the TOP, one sealed checkpoint.
        let (store, _) = Store::open(&path).unwrap();
        store.seed("pile line\n\nmanuscript body");
        let mut top = BlockMap::from_kinds(vec![BlockKind::Paragraph; 3]);
        top.set_aside_boundary(Some(1));
        store
            .save_with_state(
                &SpanSet::default(),
                &top,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        store.add_checkpoint("sealed old", true);
        store.save().unwrap();
        drop(store);

        // Reopen: the file decodes top-era; the migration flips the live doc
        // (the editor drives this at open; here the same mechanics run bare).
        let (store, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.blocks.boundary(), Some((BoundaryEra::Top, 1)));
        let mut doc = Document::new(&loaded.text, loaded.spans.clone(), loaded.blocks.clone());
        assert!(doc.migrate_top_to_tail());
        store.apply(&doc.take_ops());
        let mut journal = doc.journal().clone();
        journal.settle();
        store
            .save_with_state(
                doc.spans(),
                doc.blocks(),
                &doc.export_history(100),
                doc.notes(),
                &journal,
                doc.graveyard(),
                doc.provenance(),
            )
            .unwrap();

        // (a) The live doc reads back tail-era, text flipped.
        let (store2, reloaded) = Store::open(&path).unwrap();
        let reloaded = reloaded.unwrap();
        assert_eq!(reloaded.text, "manuscript body\n\npile line");
        assert_eq!(
            reloaded.blocks.boundary().map(|(e, _)| e),
            Some(BoundaryEra::Tail)
        );
        // (b) The legacy key holds null: a top-era build reads no boundary —
        // the documented degrade path, never an inverted region.
        let legacy = store2
            .doc
            .get_map(BLOCKS_CONTAINER)
            .get("boundary")
            .and_then(|v| v.into_value().ok());
        assert!(
            matches!(legacy, Some(LoroValue::String(ref s)) if s.as_str() == "null"),
            "migrated saves write boundary: null, got {legacy:?}"
        );
        // (c) The sealed checkpoint keeps its own era, byte-identical.
        let cp = &store2.checkpoints()[0];
        assert_eq!(cp.name, "sealed old");
        let (cp_text, _, cp_blocks) = store2.checkpoint_state(cp).unwrap();
        assert_eq!(cp_text, "pile line\n\nmanuscript body");
        assert_eq!(
            cp_blocks.boundary(),
            Some((BoundaryEra::Top, 1)),
            "historical checkpoints keep their own era"
        );

        let _ = fs::remove_file(&path);
    }

    /// The compaction class: a bloated oplog shrinks at open once every
    /// checkpoint is self-contained — and nothing readable is lost: text,
    /// annotations, checkpoint states and the block kinds survive, and a
    /// one-time .bak keeps the original bytes.
    #[test]
    fn bloated_file_compacts_at_open_without_losing_state() {
        let path = temp_path("compact");
        let managed_path = temp_path("compact-managed");
        let managed_backups = temp_path("compact-backups");
        let bak = sidecar_path(&path, ".pre-compact.bak");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&managed_path);
        let _ = fs::remove_dir_all(&managed_backups);
        let _ = fs::remove_file(&bak);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("текст, который переживёт уплотнение");
        store.add_checkpoint("v1", true);
        // Inflate the oplog the way real sessions did — a fat JSON value
        // rewritten with different content each save. Hash-chained hex so
        // Loro's compression can't flatten the fixture.
        let spans = SpanSet::default();
        let blocks = BlockMap::from_kinds(vec![BlockKind::Paragraph]);
        let history = History::default();
        for i in 0..24u8 {
            let mut body = String::new();
            let mut h = blake3::hash(&[i]);
            for _ in 0..600 {
                body.push_str(&h.to_hex());
                h = blake3::hash(h.as_bytes());
            }
            let mut notes = Annotations::default();
            notes.add(0..5, body, 0);
            store.save_with_state(&spans, &blocks, &history, &notes, &Journal::default(), &Graveyard::default(), &Provenance::default()).unwrap();
        }
        let mut notes = Annotations::default();
        notes.add(0..5, "финальная заметка".into(), 0);
        store.save_with_state(&spans, &blocks, &history, &notes, &Journal::default(), &Graveyard::default(), &Provenance::default()).unwrap();
        let bloated = fs::metadata(&path).unwrap().len() as usize;
        assert!(bloated > COMPACT_MIN_BYTES, "fixture must be bloated (got {bloated})");
        drop(store);
        fs::copy(&path, &managed_path).unwrap();

        let (store2, loaded) = Store::open(&path).unwrap();
        let compacted = fs::metadata(&path).unwrap().len() as usize;
        assert!(
            compacted * 2 < bloated,
            "open should compact ({bloated} → {compacted})"
        );
        assert!(bak.exists(), "original bytes kept once");
        let loaded = loaded.unwrap();
        assert_eq!(loaded.text, "текст, который переживёт уплотнение");
        assert_eq!(loaded.annotations.open().count(), 1);
        assert!(store2.checkpoints_materialized());
        assert_eq!(
            store2
                .checkpoint_state(&store2.checkpoints()[0])
                .unwrap()
                .0,
            "текст, который переживёт уплотнение"
        );

        let managed_original = fs::read(&managed_path).unwrap();
        let (managed, loaded) = Store::open_with_backup_destination(
            &managed_path,
            Some(&managed_backups),
        )
        .unwrap();
        assert_eq!(loaded.unwrap().text, "текст, который переживёт уплотнение");
        assert!(managed.checkpoints_materialized());
        assert!(!sidecar_path(&managed_path, ".pre-compact.bak").exists());
        let hash = blake3::hash(&managed_original).to_hex().to_string();
        assert_eq!(
            fs::read(managed_backups.join(format!("{hash}.strop"))).unwrap(),
            managed_original
        );
        let ledger = fs::read_to_string(managed_backups.join("ledger.jsonl")).unwrap();
        assert!(ledger.contains("\"kind\":\"pre-compact\""));

        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&bak);
        let _ = fs::remove_file(&managed_path);
        let _ = fs::remove_dir_all(&managed_backups);
    }

    /// The history-sidebar hang class: checkpoints must be readable WITHOUT
    /// per-checkpoint historical checkouts. New checkpoints materialize their
    /// state at creation; a legacy (stripped) file backfills from snapshot
    /// bytes — off the live doc — and the write-back persists across reopen.
    #[test]
    fn checkpoint_states_materialize_and_backfill() {
        let path = temp_path("materialize");
        let _ = fs::remove_file(&path);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("первая версия");
        store.add_checkpoint("v1", true);
        store.apply(&[crate::buffer::TextOp {
            pos: 0,
            delete: 0,
            insert: "правка: ".into(),
        }]);
        store.add_checkpoint("v2", true);

        // New checkpoints carry their state from birth.
        assert!(store.checkpoints_materialized());
        let cps = store.checkpoints();
        assert_eq!(cps[0].state.as_ref().unwrap().text, "первая версия");
        assert_eq!(cps[1].state.as_ref().unwrap().text, "правка: первая версия");

        // A legacy file (no states) backfills from snapshot bytes alone…
        strip_checkpoint_states(&store);
        assert!(!store.checkpoints_materialized());
        let bytes = store.export_bytes().unwrap();
        let states = Store::materialize_checkpoint_states(&bytes);
        assert_eq!(states.len(), 2);
        for (cp, state) in states {
            store.set_checkpoint_state(&cp, state);
        }
        assert!(store.checkpoints_materialized());
        let cps = store.checkpoints();
        assert_eq!(cps[0].state.as_ref().unwrap().text, "первая версия");
        assert_eq!(cps[1].state.as_ref().unwrap().text, "правка: первая версия");

        // …and the write-back persists: reopening still needs no checkout.
        store.save().unwrap();
        let (store2, _) = Store::open(&path).unwrap();
        assert!(store2.checkpoints_materialized());
        assert_eq!(
            store2
                .checkpoint_state(&store2.checkpoints()[0])
                .unwrap()
                .0,
            "первая версия"
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn mirrors_buffer_and_roundtrips() {
        let path = temp_path("roundtrip");
        let _ = fs::remove_file(&path);

        let (store, existing) = Store::open(&path).unwrap();
        assert!(existing.is_none());
        store.seed("привет");

        let mut buf = Buffer::new("привет");
        buf.take_ops(); // initial text is seeded, not mirrored
        buf.edit(6..6, ", мир");
        buf.edit(0..1, "П");
        buf.undo(); // undo is mirrored as an ordinary op
        let ops: Vec<TextOp> = buf.take_ops().into_iter().map(|(op, _)| op).collect();
        store.apply(&ops);
        assert_eq!(store.text(), buf.text());
        assert_eq!(buf.text(), "привет, мир");

        store.save().unwrap();
        let (_store2, existing) = Store::open(&path).unwrap();
        assert_eq!(
            existing.map(|l| l.text).as_deref(),
            Some("привет, мир")
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn formatting_only_change_still_seals_a_checkpoint() {
        let path = temp_path("fmt-checkpoint");
        let _ = fs::remove_file(&path);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("слово и слово");
        store.add_checkpoint("base", false);

        // Identical call with nothing changed: skipped.
        store.add_checkpoint_if_changed("noop", false);
        assert_eq!(store.checkpoints().len(), 1);

        // Bold a word without touching the text.
        let mut spans = SpanSet::default();
        spans.add(0..5, crate::document::InlineAttr::Strong);
        store
            .save_with_state(
                &spans,
                &BlockMap::from_kinds(vec![crate::document::BlockKind::Paragraph]),
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        store.add_checkpoint_if_changed("bolded", false);
        assert_eq!(
            store.checkpoints().len(),
            2,
            "formatting-only work must be reachable by rewind"
        );

        // And again with no further change: skipped.
        store.add_checkpoint_if_changed("noop2", false);
        assert_eq!(store.checkpoints().len(), 2);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn edit_history_survives_reopen() {
        // The CRDT contract: ExportMode::Snapshot carries the full op log,
        // so keystroke-level history accumulates across sessions.
        let path = temp_path("history");
        let _ = fs::remove_file(&path);

        let (store, _) = Store::open(&path).unwrap();
        store.seed("ab");
        store.apply(&[TextOp {
            pos: 2,
            delete: 0,
            insert: "c".into(),
        }]);
        store.save().unwrap();

        // Second session: history is present, and grows further.
        let (store2, existing) = Store::open(&path).unwrap();
        assert_eq!(existing.as_ref().unwrap().text, "abc");
        let ops_after_first = store2.doc.len_ops();
        assert!(ops_after_first >= 2, "history lost on reopen");
        store2.apply(&[TextOp {
            pos: 3,
            delete: 0,
            insert: "d".into(),
        }]);
        store2.save().unwrap();

        // Third session: both sessions' ops are in the file.
        let (store3, existing) = Store::open(&path).unwrap();
        assert_eq!(existing.unwrap().text, "abcd");
        assert!(store3.doc.len_ops() > ops_after_first);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn assets_roundtrip_and_dedupe() {
        let path = temp_path("assets");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        let bytes = vec![1u8, 2, 3, 4, 5];
        let id = store.put_asset(bytes.clone(), "png");
        let id2 = store.put_asset(bytes.clone(), "png");
        assert_eq!(id, id2); // dedupe by content
        assert!(id.ends_with(".png"));
        store.save().unwrap();
        let (store2, _) = Store::open(&path).unwrap();
        assert_eq!(store2.get_asset(&id), Some(bytes));
        assert_eq!(store2.get_asset("asset:missing"), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn asset_gc_keeps_reachable_drops_orphans() {
        use crate::document::BlockKind;
        let path = temp_path("gc");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("картинка\n");
        let kept_id = store.put_asset(vec![1, 2, 3], "png");
        let orphan_id = store.put_asset(vec![9, 9, 9], "png");
        let blocks = BlockMap::from_kinds(vec![
            BlockKind::Image {
                src: kept_id.clone(),
                alt: String::new(),
            },
            BlockKind::Paragraph,
        ]);
        store
            .save_with_state(
                &SpanSet::default(),
                &blocks,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        assert!(store.get_asset(&kept_id).is_some(), "referenced asset kept");
        assert!(store.get_asset(&orphan_id).is_none(), "orphan collected");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn asset_gc_gate_keeps_checkpoint_referenced_asset() {
        use crate::document::BlockKind;
        // The save-time GC gate short-circuits (skips the costly per-checkpoint
        // `state_at` scan) only while EVERY stored asset is still referenced by
        // the live doc or undo history. The data-loss regression it must never
        // cause: once an image is deleted from the live doc, the gate has to fall
        // THROUGH to the checkpoint scan and KEEP an asset some checkpoint still
        // references (deleting it would corrupt that rewind) — while still
        // dropping a genuine orphan referenced by nothing. This guards both arms
        // of the fall-through, the half the keeps-reachable test never reaches.
        let path = temp_path("gc-gate");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("картинка\n");
        let cp_only = store.put_asset(vec![1, 2, 3], "png");
        // Save with the image live, then checkpoint THAT state (so the only thing
        // referencing the asset, after the next edit, is this checkpoint).
        let live = BlockMap::from_kinds(vec![
            BlockKind::Image {
                src: cp_only.clone(),
                alt: String::new(),
            },
            BlockKind::Paragraph,
        ]);
        store
            .save_with_state(
                &SpanSet::default(),
                &live,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        store.add_checkpoint("with image", true);
        // Delete the image from the LIVE doc and add a brand-new orphan; save with
        // EMPTY history, so `cp_only` is reachable ONLY via the checkpoint. The
        // gate must NOT short-circuit (an asset is missing from the live set), so
        // it scans the checkpoint, keeps `cp_only`, and reclaims `orphan`.
        let orphan = store.put_asset(vec![9, 9, 9], "png");
        let no_image = BlockMap::from_kinds(vec![BlockKind::Paragraph, BlockKind::Paragraph]);
        store
            .save_with_state(
                &SpanSet::default(),
                &no_image,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        assert!(
            store.get_asset(&cp_only).is_some(),
            "checkpoint-referenced asset must survive the live delete (rewind integrity)"
        );
        assert!(
            store.get_asset(&orphan).is_none(),
            "a true orphan is still collected through the gate's fall-through"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn block_kind_metadata_with_newline_survives_roundtrip() {
        use crate::document::BlockKind;
        // A '\n' inside CodeBlock.info used to become a token boundary,
        // desyncing the kind count and collapsing the BlockMap on reopen.
        let path = temp_path("kind-newline");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("first\nsecond"); // two rope lines => two blocks
        let blocks = BlockMap::from_kinds(vec![
            BlockKind::CodeBlock { info: "ru\nst".into() },
            BlockKind::Heading(2),
        ]);
        store
            .save_with_state(
                &SpanSet::default(),
                &blocks,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        let (_s2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.blocks.len(), 2, "kind count must match rope lines");
        assert_eq!(
            loaded.blocks.kinds()[0],
            BlockKind::CodeBlock { info: "ru\nst".into() },
            "metadata field must round-trip intact"
        );
        assert_eq!(loaded.blocks.kinds()[1], BlockKind::Heading(2));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn image_alt_survives_roundtrip() {
        use crate::document::BlockKind;
        // The token format dropped alt; JSON persistence keeps the
        // author-entered alt (a shipped editor writes it). The caption is
        // the block's own LINE now (docs/inline-images.md §10) — its
        // persistence is the text container's, not the kind's.
        let path = temp_path("img-alt");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("img");
        let blocks = BlockMap::from_kinds(vec![BlockKind::Image {
            src: "asset:abc.png".into(),
            alt: "a kitten on a mat".into(),
        }]);
        store
            .save_with_state(
                &SpanSet::default(),
                &blocks,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        let (_s2, loaded) = Store::open(&path).unwrap();
        assert_eq!(
            loaded.unwrap().blocks.kinds()[0],
            BlockKind::Image {
                src: "asset:abc.png".into(),
                alt: "a kitten on a mat".into(),
            }
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn legacy_token_block_kinds_still_load() {
        use crate::document::BlockKind;
        // Backward compat: the legacy newline-joined token format must still
        // parse via the read_state fallback.
        assert_eq!(kind_from_token("p"), BlockKind::Paragraph);
        assert_eq!(kind_from_token("h2"), BlockKind::Heading(2));
        assert_eq!(
            kind_from_token("img:asset:abc.png"),
            BlockKind::Image {
                src: "asset:abc.png".into(),
                alt: String::new(),
            }
        );
        assert_eq!(
            kind_from_token("code:rust"),
            BlockKind::CodeBlock { info: "rust".into() }
        );
        // Unknown tokens degrade to Paragraph (never panic).
        assert_eq!(kind_from_token("???"), BlockKind::Paragraph);
    }

    /// A pre-migration file, exactly as a released build saved it: raw
    /// old-shape kinds JSON in the blocks container (the runtime enum can
    /// no longer express a non-empty caption, which is the point).
    fn write_legacy_kinds(store: &Store, kinds_json: &str) {
        store
            .doc
            .get_map(BLOCKS_CONTAINER)
            .insert("kinds", kinds_json)
            .unwrap();
        store.doc.commit();
        store.save().unwrap();
    }

    #[test]
    fn legacy_caption_migrates_into_the_line_once() {
        use crate::document::BlockKind;
        // docs/inline-images.md §10: a non-empty stored caption on a block
        // whose line is empty moves INTO the line at open — one-way, and
        // the vestigial wire value is cleared so an emptied caption line
        // can never resurrect it on a later open.
        let path = temp_path("cap-mig");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("before\n\nafter");
        // Persist a history so the migration's drop-the-stacks rule shows.
        store
            .save_with_state(
                &SpanSet::default(),
                &BlockMap::new(3),
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        write_legacy_kinds(
            &store,
            r#"["Paragraph",{"Image":{"src":"asset:x.png","alt":"","caption":"fig 1"}},"Paragraph"]"#,
        );
        let (s2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.text, "before\nfig 1\nafter", "the caption is the line now");
        assert_eq!(
            loaded.blocks.kinds()[1],
            BlockKind::Image { src: "asset:x.png".into(), alt: String::new() }
        );
        assert!(
            loaded.history.is_none(),
            "persisted undo stacks predate the inserted text — dropped"
        );
        // Persist the migrated state, reopen: once means once.
        s2.save_with_state(
            &loaded.spans,
            &loaded.blocks,
            &History::default(),
            &Annotations::default(),
            &loaded.journal,
            &loaded.graveyard,
            &loaded.provenance,
        )
        .unwrap();
        let (s3, reloaded) = Store::open(&path).unwrap();
        assert_eq!(reloaded.unwrap().text, "before\nfig 1\nafter", "no double insert");
        let raw = match s3.doc.get_map(BLOCKS_CONTAINER).get("kinds").unwrap().into_value() {
            Ok(LoroValue::String(j)) => j.to_string(),
            _ => panic!("kinds must be a string"),
        };
        assert!(
            !raw.contains("fig 1") && raw.contains(r#""caption":"""#),
            "the wire keeps the key but the migrated value is cleared: {raw}"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn caption_migration_survives_brackets_quotes_newlines() {
        // The store.rs metadata-robustness precedent, extended: the exact
        // shapes the token format used to corrupt must migrate intact —
        // except line breaks, which flatten to spaces (any of ropey's
        // break set would split the image block and desync the map).
        let path = temp_path("cap-torture");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("before\n\nafter");
        let cap = "fig ]1 \"q\" *s*\r\nsecond\nthird\u{2028}soft";
        let legacy = serde_json::json!([
            "Paragraph",
            {"Image": {"src": "asset:x.png", "alt": "a]b", "caption": cap}},
            "Paragraph"
        ])
        .to_string();
        write_legacy_kinds(&store, &legacy);
        let (_s2, loaded) = Store::open(&path).unwrap();
        assert_eq!(
            loaded.unwrap().text,
            "before\nfig ]1 \"q\" *s* second third soft\nafter"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn caption_migration_shifts_spans_and_notes_past_the_insertion() {
        use crate::document::InlineAttr;
        // The inserted caption is a real text edit: every persisted anchor
        // family after it must shift, or formatting and margin notes land
        // on the wrong words (and would persist wrong on the next save).
        let path = temp_path("cap-shift");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("before\n\nafter");
        let mut spans = SpanSet::default();
        spans.add(8..13, InlineAttr::Strong); // "after"
        store
            .doc
            .get_map(BLOCKS_CONTAINER)
            .insert("spans", serde_json::to_string(&spans).unwrap())
            .unwrap();
        let mut notes = Annotations::default();
        notes.add(8..13, "on after".into(), 0);
        store
            .doc
            .get_map(ANNOTATIONS_CONTAINER)
            .insert("list", serde_json::to_string(&notes).unwrap())
            .unwrap();
        write_legacy_kinds(
            &store,
            r#"["Paragraph",{"Image":{"src":"asset:x.png","alt":"","caption":"fig 1"}},"Paragraph"]"#,
        );
        let (_s2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.text, "before\nfig 1\nafter");
        assert!(
            loaded.spans.covers(13..18, &InlineAttr::Strong),
            "the span still covers \"after\": {:?}",
            loaded.spans.spans()
        );
        assert_eq!(loaded.annotations.notes()[0].range, 13..18);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn caption_migration_resolves_blocks_by_the_rope_metric_not_lf_count() {
        use crate::document::BlockKind;
        // Block indices are ropey lines — CR/VT/FF/NEL/U+2028/2029 all
        // split (pre_edit_info's own doc comment) — so a legacy file with
        // any non-LF separator ABOVE the picture must still land the
        // caption on the picture's own line. The hand-rolled '\n' counter
        // drifted one line down per earlier non-LF break: onto a full line
        // (silent skip, the caption never migrates) or onto the empty
        // paragraph BELOW the picture (permanent misplacement — the
        // one-way migration clears the wire value).
        let path = temp_path("cap-u2028");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("be\u{2028}fore\n\nafter");
        write_legacy_kinds(
            &store,
            r#"["Paragraph","Paragraph",{"Image":{"src":"asset:x.png","alt":"","caption":"fig 1"}},"Paragraph"]"#,
        );
        let (_s2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(
            loaded.text, "be\u{2028}fore\nfig 1\nafter",
            "the caption lands on the picture's own line"
        );
        assert_eq!(
            loaded.blocks.kinds()[2],
            BlockKind::Image { src: "asset:x.png".into(), alt: String::new() }
        );
        let _ = fs::remove_file(&path);
        // The classic-Mac paste shape: a lone CR above, and TWO empty
        // lines — the drifted counter used to pass the empty-line guard on
        // the wrong one and caption the paragraph below the picture.
        let path = temp_path("cap-cr");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("A\rB\n\n\nafter");
        write_legacy_kinds(
            &store,
            r#"["Paragraph","Paragraph",{"Image":{"src":"asset:x.png","alt":"","caption":"fig 1"}},"Paragraph","Paragraph"]"#,
        );
        let (_s2, loaded) = Store::open(&path).unwrap();
        assert_eq!(
            loaded.unwrap().text,
            "A\rB\nfig 1\n\nafter",
            "the caption must not slide onto the paragraph below"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn caption_migration_skips_a_line_that_already_has_words() {
        use crate::document::BlockKind;
        // Spec: only "a non-empty stored caption with an empty block line"
        // migrates. Words already on the line (a wrecked file) win — the
        // migration never overwrites or appends to the writer's text.
        let path = temp_path("cap-skip");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("before\nwords here\nafter");
        write_legacy_kinds(
            &store,
            r#"["Paragraph",{"Image":{"src":"asset:x.png","alt":"","caption":"fig 1"}},"Paragraph"]"#,
        );
        let (_s2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.text, "before\nwords here\nafter", "text untouched");
        assert_eq!(
            loaded.blocks.kinds()[1],
            BlockKind::Image { src: "asset:x.png".into(), alt: String::new() }
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn caption_migration_never_touches_checkpoint_states() {
        // Build plan, adjudicated pushback 3: checkpoint states are
        // read-only past. The live doc migrates; the stored state's text
        // gains nothing and its raw JSON keeps the legacy value verbatim.
        let path = temp_path("cap-ckpt");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("before\n\nafter");
        let cp = serde_json::json!({
            "name": "old", "created_unix": 5, "frontiers": [], "manual": true,
            "state": {
                "text": "x\n\ny",
                "spans": {"spans": []},
                "blocks": {"kinds": [
                    "Paragraph",
                    {"Image": {"src": "asset:c.png", "alt": "", "caption": "old cap"}},
                    "Paragraph"
                ]}
            }
        })
        .to_string();
        store.doc.get_list(CHECKPOINTS_CONTAINER).push(cp).unwrap();
        write_legacy_kinds(
            &store,
            r#"["Paragraph",{"Image":{"src":"asset:x.png","alt":"","caption":"live cap"}},"Paragraph"]"#,
        );
        let (s2, loaded) = Store::open(&path).unwrap();
        assert_eq!(loaded.unwrap().text, "before\nlive cap\nafter", "the live doc migrates");
        let cps = s2.checkpoints();
        assert_eq!(cps[0].state.as_ref().unwrap().text, "x\n\ny", "no injection into the past");
        let raw = match s2.doc.get_list(CHECKPOINTS_CONTAINER).get(0).unwrap().into_value() {
            Ok(LoroValue::String(j)) => j.to_string(),
            _ => panic!("checkpoint must be a string"),
        };
        assert!(raw.contains("old cap"), "the stored state keeps its legacy value verbatim");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn marks_roundtrip() {
        let path = temp_path("marks");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("жирный и код");

        let mut spans = SpanSet::default();
        spans.add(0..6, InlineAttr::Strong);
        spans.add(9..12, InlineAttr::Code);
        spans.add(2..4, InlineAttr::Link("https://e.x".into()));
        store
            .save_with_state(&spans, &BlockMap::new(1), &History::default(), &Annotations::default(), &Journal::default(), &Graveyard::default(), &Provenance::default())
            .unwrap();

        let (_s2, existing) = Store::open(&path).unwrap();
        let loaded = existing.unwrap();
        assert_eq!(loaded.text, "жирный и код");
        assert!(loaded.spans.covers(0..6, &InlineAttr::Strong));
        assert!(loaded.spans.covers(9..12, &InlineAttr::Code));
        assert!(
            loaded
                .spans
                .covers(2..4, &InlineAttr::Link("https://e.x".into()))
        );
        assert!(!loaded.spans.covers(6..9, &InlineAttr::Strong));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_history_and_checkpoints_roundtrip() {
        use crate::document::Document;
        let path = temp_path("undo-roundtrip");
        let _ = fs::remove_file(&path);
        let shelf = temp_path("undo-shelf");
        let (mut store, _) = Store::open(&path).unwrap();
        assert!(store.keep_undo_in(&shelf).is_none());

        // Session 1: type, format, checkpoint, note, type more, save.
        let mut doc = Document::new("", SpanSet::default(), BlockMap::default());
        doc.edit_bytes_coalescing(0..0, "v1");
        doc.add_note(0..2, "заметка".into(), 7);
        store.apply(&doc.take_ops());
        store.add_checkpoint("first draft", true);
        doc.edit_bytes(2..2, " v2");
        doc.toggle_format(0..2, InlineAttr::Strong);
        store.apply(&doc.take_ops());
        store
            .save_with_state(
                doc.spans(),
                doc.blocks(),
                &doc.export_history(200),
                doc.notes(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();

        // Session 2: undo works across the restart, typing AND formatting.
        let (mut store2, loaded) = Store::open(&path).unwrap();
        let history = store2.keep_undo_in(&shelf);
        let loaded = loaded.unwrap();
        assert_eq!(loaded.text, "v1 v2");
        assert_eq!(loaded.annotations.notes().len(), 1);
        assert_eq!(loaded.annotations.notes()[0].body, "заметка");
        let mut doc2 = Document::new(&loaded.text, loaded.spans, loaded.blocks);
        doc2.set_notes(loaded.annotations.clone());
        doc2.import_history(history.unwrap());
        assert_eq!(doc2.undo(), Some(None)); // the format toggle
        assert!(doc2.spans().spans().is_empty());
        doc2.undo().unwrap(); // " v2"
        assert_eq!(doc2.text(), "v1");
        doc2.redo().unwrap();
        assert_eq!(doc2.text(), "v1 v2");

        // Checkpoint rewind: state as of "first draft".
        let cps = store2.checkpoints();
        assert_eq!(cps.len(), 1);
        assert_eq!(cps[0].name, "first draft");
        let (text_then, _, _) = store2.state_at(&cps[0].frontiers).unwrap();
        assert_eq!(text_then, "v1");
        // And the present is untouched after time travel.
        assert_eq!(store2.text(), "v1 v2");

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(&shelf);
    }

    #[test]
    fn note_draft_persists_without_commit_and_skips_undo() {
        use crate::document::Document;
        // The keystroke-durability fix: an open composer's draft is mirrored
        // onto the note (set_note_body_draft) by the idle heartbeat, with no
        // Enter-commit. It must reach disk, and it must NOT push its own undo
        // state (or every keystroke would become a ctrl-z stop).
        let path = temp_path("note-draft");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();

        let mut doc = Document::new("", SpanSet::default(), BlockMap::default());
        doc.edit_bytes_coalescing(0..0, "body");
        let id = doc.add_note(0..4, String::new(), 0);
        store.apply(&doc.take_ops());
        doc.set_note_body_draft(id, "half-typed thought".into());
        store
            .save_with_state(doc.spans(), doc.blocks(), &doc.export_history(200), doc.notes(), &Journal::default(), &Graveyard::default(), &Provenance::default())
            .unwrap();

        // The uncommitted draft is on disk after reload.
        let (_store2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.annotations.notes().len(), 1);
        assert_eq!(loaded.annotations.notes()[0].body, "half-typed thought");

        // The draft pushed no undo state: undoing once reverts the add_note
        // (removing the note), not a body edit that would leave it behind.
        let mut d = Document::new("", SpanSet::default(), BlockMap::default());
        let nid = d.add_note(0..0, String::new(), 0);
        d.set_note_body_draft(nid, "draft".into());
        d.undo().unwrap();
        assert!(
            d.notes().notes().is_empty(),
            "the draft path must not push its own undo state"
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn typing_and_substitutions_mirror_exactly() {
        let path = temp_path("typograph");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();

        let mut buf = Buffer::new("");
        for (i, ch) in "so...".chars().enumerate() {
            buf.edit_bytes_coalescing(i..i, &ch.to_string());
        }
        buf.edit_bytes(2..5, "…"); // typograph substitution
        let ops: Vec<TextOp> = buf.take_ops().into_iter().map(|(op, _)| op).collect();
        store.apply(&ops);
        assert_eq!(store.text(), "so…");
        assert_eq!(store.text(), buf.text());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn graveyard_and_boundary_persist_and_unchanged_asides_save_appends_nothing() {
        let path = temp_path("asides");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("comp\n\nmanuscript"); // 3 rope lines
        let mut blocks = BlockMap::from_kinds(vec![
            BlockKind::Paragraph,
            BlockKind::Paragraph,
            BlockKind::Paragraph,
        ]);
        blocks.set_aside_boundary(Some(1));
        let spans = SpanSet::default();
        let history = History::default();
        let notes = Annotations::default();
        let mut graveyard = Graveyard::default();
        graveyard.file("a cut sentence".into(), "origin".into(), 6, 111, SpanSet::default(), Vec::new(), GraveRegion::Manuscript, false, false, (false, false));

        store
            .save_with_state(&spans, &blocks, &history, &notes, &Journal::default(), &graveyard, &Provenance::default())
            .unwrap();
        let first = fs::metadata(&path).unwrap().len();
        for _ in 0..4 {
            store
                .save_with_state(&spans, &blocks, &history, &notes, &Journal::default(), &graveyard, &Provenance::default())
                .unwrap();
        }
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            first,
            "unchanged asides save must not grow the file"
        );

        // Reopen: the boundary and the graveyard both survive.
        drop(store);
        let (store2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.blocks.aside_boundary(), Some(1));
        assert_eq!(loaded.graveyard.len(), 1);
        assert_eq!(loaded.graveyard.entries()[0].text, "a cut sentence");
        assert_eq!(loaded.graveyard.entries()[0].origin_pos, 6);

        // The reopened session's first unchanged save is also a no-op (both
        // the graveyard channel and the blocks+boundary channel seeded).
        store2
            .save_with_state(
                &loaded.spans,
                &loaded.blocks,
                &loaded.history.clone().unwrap_or_default(),
                &loaded.annotations,
                &Journal::default(),
                &loaded.graveyard,
                &loaded.provenance,
            )
            .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            first,
            "reopened unchanged asides save must not grow the file"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn legacy_file_without_boundary_key_loads_with_no_rail() {
        // An older build never wrote the out-of-band "boundary" key; it reads
        // only "kinds". Such a file must load with text and kinds intact and no
        // rail (review B13/H42) — compost simply folds into the manuscript.
        let path = temp_path("legacy-boundary");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("head\n\nbody");
        let mut blocks = BlockMap::from_kinds(vec![
            BlockKind::Heading(1),
            BlockKind::Paragraph,
            BlockKind::Paragraph,
        ]);
        blocks.set_aside_boundary(Some(1));
        store
            .save_with_state(
                &SpanSet::default(),
                &blocks,
                &History::default(),
                &Annotations::default(),
                &Journal::default(),
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        // Drop the boundary key to mimic a file an older build produced.
        let _ = store.doc.get_map(BLOCKS_CONTAINER).delete("boundary");
        store.doc.commit();
        store.save().unwrap();
        drop(store);

        let (_s2, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.text, "head\n\nbody");
        assert_eq!(
            loaded.blocks.aside_boundary(),
            None,
            "a missing boundary key degrades to no rail"
        );
        assert_eq!(loaded.blocks.kinds()[0], BlockKind::Heading(1), "kinds still load");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn names_an_arbitrary_moment_without_moving_the_live_document() {
        let path = temp_path("named-arbitrary-moment");
        let _ = fs::remove_file(&path);
        let (store, _) = Store::open(&path).unwrap();
        store.seed("live");
        let state = CheckpointState {
            text: "past".into(),
            spans: SpanSet::default(),
            blocks: BlockMap::new(1),
        };
        store.add_checkpoint_at("Draft", 1_234_567, state.clone());
        store.add_checkpoint_at("Draft", 1_234_567, state);
        assert_eq!(store.read_state().0, "live");
        let checkpoints = store.checkpoints();
        assert_eq!(checkpoints.len(), 2, "duplicate names are allowed");
        assert!(checkpoints.iter().all(|c| c.manual && c.created_ms == Some(1_234_567)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn needs_save_sees_seals_and_journal_tail_but_not_a_clean_open() {
        let path = temp_path("needs-save");
        let _ = fs::remove_file(&path);
        let (store, existing) = Store::open(&path).unwrap();
        assert!(existing.is_none());
        let empty = Journal::default();
        assert!(!store.needs_save(&empty), "an empty doc over a missing file has nothing to flush");
        store.seed("imported prose");
        assert!(store.needs_save(&empty), "seeding moved the doc past the baseline");
        store
            .save_with_state(
                &SpanSet::default(),
                &BlockMap::default(),
                &History::default(),
                &Annotations::default(),
                &empty,
                &Graveyard::default(),
                &Provenance::default(),
            )
            .unwrap();
        assert!(!store.needs_save(&empty), "a save re-baselines the frontiers");
        // A checkpoint seal never routes through the editor's dirty flag —
        // the frontier baseline is what keeps LAW 2 honest about it.
        store.add_checkpoint("Session start", false);
        assert!(store.needs_save(&empty), "a seal must reach disk before a close");
        drop(store);

        let (store, loaded) = Store::open(&path).unwrap();
        let loaded = loaded.unwrap();
        assert!(
            !store.needs_save(&loaded.journal),
            "a read-only reopen starts clean — glancing at a file must not rewrite it"
        );
        let tail = Journal::from_parts(
            vec![EditRun { t0: 1, t1: 2, pos: 0, del_chars: 0, del_words: None, ins: "x".into() }],
            Vec::new(),
        );
        assert!(store.needs_save(&tail), "an unpersisted journal tail counts as dirty");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_worker_wakes_its_owner_on_completion() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let path = temp_path("worker-notify");
        let notified = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = notified.clone();
        let mut worker = SaveWorker::with_notify(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        let generation = worker.request(PreparedSave {
            path: path.clone(),
            bytes: b"woken".to_vec(),
            disk: None,
            undo: None,
        });
        worker.wait_for(generation).result.unwrap();
        // The completion send happens-before the notify on the worker
        // thread, but `wait_for` returns on the send — give the trailing
        // notify a bounded moment rather than assert a race.
        let deadline = Instant::now() + Duration::from_secs(5);
        while notified.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "completion never notified");
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = fs::remove_file(&path);
    }
}
