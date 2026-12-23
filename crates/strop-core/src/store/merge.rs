//! Two versions of one document, made into one (design-principles.md P15:
//! the writer is never asked which of their words survive).
//!
//! When the file turns out to hold something this window has never seen,
//! both versions are usually forks of one document: a laptop and a desktop
//! over a sync service. Loro has the whole causal story of the TEXT, so its
//! merge is exact: an edit made on one side only is simply kept. Everything
//! else in a `.strop` is JSON in a map, which Loro would settle by keeping
//! one side's blob and dropping the other's. That is merged here instead,
//! three-way, against the state the two sides last had in common.
//!
//! Two rules decide every doubtful case:
//! - what either side ADDED stays, and only what one side removed and the
//!   other left alone is gone;
//! - if a structure cannot be merged honestly, nothing is merged at all and
//!   the two documents stay two (`Joined::Apart`).

use std::collections::HashSet;
use std::ops::Range;

use loro::event::Diff;
use loro::{ContainerTrait, VersionVector};
use ropey::Rope;

use super::*;
use crate::document::{
    Annotation, BoundaryEra, Document, GraveEntry, NoteStatus, ProvenanceRecord, Span,
};
use crate::journal::now_ms;
use crate::lines::is_break;

/// How History names the version whose timeline did not become the merged
/// document's own. It stands there whole.
pub const MERGED_HERE: &str = "This window, before merging";
pub const MERGED_ELSEWHERE: &str = "The other version, before merging";
/// The anchor right after a merge (drawn nowhere, like a session seal).
pub const MERGED: &str = "Merged";

pub enum Joined {
    /// The store now descends from both versions, and may replace the file.
    /// The document must take this before its next edit.
    Merged(Box<Merged>),
    /// No honest merge exists; the reason is for the log.
    Apart(String),
    /// The file does not read as a document. Half of one looks like that
    /// too, while a program that writes in place is at work: ask again in a
    /// moment before calling them two documents.
    Unreadable(String),
    /// The file is gone, or ours again: just save.
    Unchanged,
}

/// What the live document has to become (`Document::adopt`).
pub struct Merged {
    /// From this window's text to the merged one, in order.
    pub ops: Vec<TextOp>,
    /// Each version had something of its own; the one whose timeline does
    /// not carry on stands whole in History.
    pub both: bool,
    /// The merge brought this window something: words, marks, notes.
    pub changed: bool,
    pub(crate) spans: SpanSet,
    pub(crate) blocks: BlockMap,
    pub(crate) notes: Annotations,
    pub(crate) graveyard: Graveyard,
    pub(crate) provenance: Provenance,
    pub(crate) journal: Journal,
}

impl Merged {
    /// Where a caret at `char` belongs after the merge. Text that arrives
    /// exactly there goes after it, so the caret stays with the words the
    /// writer was typing.
    pub fn follow(&self, char: usize) -> usize {
        self.ops.iter().fold(char, |at, op| {
            let at = if at >= op.pos + op.delete { at - op.delete } else { at.min(op.pos) };
            if at > op.pos { at + op.insert.chars().count() } else { at }
        })
    }
}

/// One version of the document, as plain state.
struct Side {
    rope: Rope,
    spans: SpanSet,
    blocks: BlockMap,
    notes: Annotations,
    graveyard: Graveyard,
    provenance: Provenance,
    journal: Journal,
    checkpoints: Vec<Checkpoint>,
}

impl Side {
    /// `Err` when a list is there and does not read. Taken for an empty one,
    /// it would say that its side had deleted everything.
    fn of_file(doc: &LoroDoc) -> Result<Self, String> {
        fn list<T>(doc: &LoroDoc, map: &str) -> Result<T, String>
        where
            T: Default + serde::de::DeserializeOwned,
        {
            list_at(doc, map, "list")
        }
        fn list_at<T>(doc: &LoroDoc, map: &str, key: &str) -> Result<T, String>
        where
            T: Default + serde::de::DeserializeOwned,
        {
            match doc.get_map(map).get(key).map(|v| v.into_value()) {
                Some(Ok(LoroValue::String(json))) => {
                    serde_json::from_str(&json).map_err(|e| format!("the {map} {key} cannot be read: {e}"))
                }
                Some(_) => Err(format!("the {map} {key} is no list")),
                None => Ok(T::default()),
            }
        }
        // Read leniently at open; here a guess would undo someone's marks.
        let _: SpanSet = list_at(doc, BLOCKS_CONTAINER, "spans")?;
        if doc.get_map(BLOCKS_CONTAINER).get("kinds").is_some_and(|v| {
            !matches!(v.into_value(), Ok(LoroValue::String(_)))
        }) {
            return Err("the kinds of its lines cannot be read".into());
        }
        let (text, spans, blocks) = read_state_of(doc);
        let len = text.chars().count();
        let mut side = Self {
            rope: Rope::from_str(&text),
            spans,
            blocks,
            notes: list(doc, ANNOTATIONS_CONTAINER)?,
            graveyard: list(doc, GRAVEYARD_CONTAINER)?,
            provenance: list(doc, PROVENANCE_CONTAINER)?,
            journal: journal_of(doc),
            checkpoints: checkpoints_of(doc),
        };
        side.notes.normalize(len);
        side.graveyard.normalize(len);
        side.provenance.normalize(len);
        Ok(side)
    }

    fn of_window(document: &Document, doc: &LoroDoc) -> Self {
        Self {
            rope: document.rope().clone(),
            spans: document.spans().clone(),
            blocks: document.blocks().clone(),
            notes: document.notes().clone(),
            graveyard: document.graveyard().clone(),
            provenance: document.provenance().clone(),
            journal: document.journal().clone(),
            checkpoints: checkpoints_of(doc),
        }
    }

    fn shows(&self, text: &Rope, spans: &SpanSet, blocks: &BlockMap) -> bool {
        self.rope == *text && self.spans == *spans && self.blocks == *blocks
    }

    fn state(&self) -> CheckpointState {
        CheckpointState {
            text: self.rope.to_string(),
            spans: self.spans.clone(),
            blocks: self.blocks.clone(),
        }
    }
}

/// For every merged char, where it stood in one version (`None`: not there).
type Origins = Vec<Option<usize>>;

/// Ask Loro where the chars of `version` went.
fn origins(
    doc: &LoroDoc,
    version: &Frontiers,
    merged: &Frontiers,
    before: &Rope,
    after: &Rope,
) -> Option<Origins> {
    let batch = doc.diff(version, merged).ok()?;
    let text_id = doc.get_text(TEXT_CONTAINER).id();
    let mut from = Vec::with_capacity(after.len_chars());
    let mut old = 0usize;
    for (id, diff) in batch.iter() {
        let (true, Diff::Text(steps)) = (*id == text_id, diff) else { continue };
        for step in steps {
            match step {
                TextDelta::Retain { retain, .. } => {
                    from.extend((old..old + retain).map(Some));
                    old += retain;
                }
                TextDelta::Insert { insert, .. } => {
                    from.extend(std::iter::repeat_n(None, insert.chars().count()));
                }
                TextDelta::Delete { delete } => old += delete,
            }
        }
    }
    from.extend((old..before.len_chars()).map(Some));
    (from.len() == after.len_chars()).then_some(from)
}

/// The edits that lead from one version to the merged text. `None` when
/// they do not lead there: nothing is taken on trust with someone's words.
fn edits(from: &[Option<usize>], before: &Rope, after: &Rope) -> Option<Vec<TextOp>> {
    let mut ops = Vec::new();
    let mut check = before.clone();
    let mut step = |op: TextOp| {
        if op.pos + op.delete > check.len_chars() {
            return None;
        }
        check.remove(op.pos..op.pos + op.delete);
        check.insert(op.pos, &op.insert);
        ops.push(op);
        Some(())
    };
    let (mut old, mut new) = (0usize, 0usize);
    while new < from.len() {
        match from[new] {
            Some(at) => {
                let gone = at.checked_sub(old)?;
                if gone > 0 {
                    step(TextOp { pos: new, delete: gone, insert: String::new() })?;
                }
                old = at + 1;
                new += 1;
            }
            None => {
                let end = from[new..].iter().position(Option::is_some)
                    .map_or(from.len(), |len| new + len);
                step(TextOp { pos: new, delete: 0, insert: after.slice(new..end).to_string() })?;
                new = end;
            }
        }
    }
    let gone = before.len_chars().checked_sub(old)?;
    if gone > 0 {
        step(TextOp { pos: new, delete: gone, insert: String::new() })?;
    }
    (check == *after).then_some(ops)
}

/// Both sides wrote at one and the same spot (very often: the end). To Loro
/// either order is as good, but not to a reader: a sentence carried on here
/// must not land behind the new paragraph added there, nor a new last
/// paragraph among the Scraps. Moves the text in `doc`, and `from` with it.
///
/// To Loro a move is new characters in place of the old, and whoever still
/// works on the old ones works on words that are gone: what they delete
/// stays, what they mark is not marked. So only this window's own text ever
/// moves. The other version's is in the file, and its writer may be at it
/// right now.
fn settle_order(
    doc: &LoroDoc,
    after: &mut Rope,
    [ours, theirs]: [&Side; 2],
    from: &mut [Origins; 3],
) -> Result<(), loro::LoroError> {
    let text = doc.get_text(TEXT_CONTAINER);
    let len = after.len_chars();
    let only = |from: &[Origins; 3], i: usize| match (from[0][i], from[1][i]) {
        (Some(_), None) => Some(true),
        (None, Some(_)) => Some(false),
        _ => None,
    };
    let mut i = 0;
    while i < len {
        let Some(first) = only(from, i) else { i += 1; continue };
        let run = |from: &[Origins; 3], at: usize, side: bool| {
            (at..len).find(|j| only(from, *j) != Some(side)).unwrap_or(len)
        };
        let middle = run(from, i, first);
        let end = run(from, middle, !first);
        // Two runs, back to back, with common ground on both sides.
        let start = std::mem::replace(&mut i, end);
        if middle == end || (end < len && only(from, end).is_some()) {
            continue;
        }
        let private = |range: Range<usize>, here: bool| {
            let (side, from) = if here { (ours, &from[0]) } else { (theirs, &from[1]) };
            from[range].iter().flatten().any(|at| {
                line_of(&side.blocks, side.rope.char_to_line(*at)).1 != Region::Piece
            })
        };
        let (a, b) = (start..middle, middle..end);
        let breaks = |r: &Range<usize>| {
            let slice = after.slice(r.clone());
            (slice.chars().any(is_break), is_break(after.char(r.start)),
                is_break(after.char(r.end - 1)))
        };
        let swap = match (private(a.clone(), first), private(b.clone(), !first)) {
            (true, false) => true,
            (false, true) => false,
            _ => match (breaks(&a), breaks(&b)) {
                // New lines, then words that carry on the line before them.
                ((true, true, _), (false, ..)) => true,
                // Words that lead into the line after, then new lines.
                ((false, ..), (true, false, true)) => true,
                _ => false,
            },
        };
        if swap {
            let own = if first { a.clone() } else { b.clone() };
            let to = if first { a.start + b.len() } else { a.start };
            let moved = after.slice(own.clone()).to_string();
            text.delete(own.start, own.len())?;
            text.insert(to, &moved)?;
            after.remove(own);
            after.insert(to, &moved);
            for origins in from.iter_mut() {
                origins[start..end].rotate_left(a.len());
            }
        }
    }
    Ok(())
}

/// Take the side that moved; `ours` when both did.
fn three_way<T: PartialEq>(ours: T, theirs: T, base: Option<T>) -> T {
    if Some(&ours) == base.as_ref() { theirs } else { ours }
}

fn merge_spans(
    after: &Rope,
    [ours, theirs, base]: [&SpanSet; 3],
    [from_ours, from_theirs, from_base]: [&[Option<usize>]; 3],
) -> SpanSet {
    let covered = |set: &SpanSet, attr: &InlineAttr, from: &[Option<usize>]| -> Vec<bool> {
        let len = from.iter().flatten().max().map_or(0, |m| m + 1);
        let mut on = vec![false; len];
        for span in set.spans().iter().filter(|s| s.attr == *attr) {
            on[span.range.start.min(len)..span.range.end.min(len)].fill(true);
        }
        from.iter().map(|at| at.is_some_and(|at| on[at])).collect()
    };
    let mut attrs: Vec<&InlineAttr> =
        ours.spans().iter().chain(theirs.spans()).map(|s| &s.attr).collect();
    attrs.sort();
    attrs.dedup();
    let len = after.len_chars();
    let mut merged: Vec<Span> = Vec::new();
    for attr in attrs {
        let on_ours = covered(ours, attr, from_ours);
        let on_theirs = covered(theirs, attr, from_theirs);
        let on_base = covered(base, attr, from_base);
        let mut start = None;
        for i in 0..=len {
            let on = i < len
                && match (from_ours[i], from_theirs[i]) {
                    (Some(_), Some(_)) => three_way(on_ours[i], on_theirs[i], Some(on_base[i])),
                    (Some(_), None) => on_ours[i],
                    _ => on_theirs[i],
                };
            match (on, start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    merged.push(Span { range: s..i, attr: attr.clone() });
                    start = None;
                }
                _ => {}
            }
        }
    }
    merged.sort_by_key(|s| s.range.start);
    SpanSet::from_sorted(merged)
}

#[derive(Clone, Copy, PartialEq)]
enum Region {
    Piece,
    Seam,
    Scraps,
}

/// A line's kind and region as one version has them.
fn line_of(blocks: &BlockMap, line: usize) -> (BlockKind, Region) {
    let region = match blocks.scrap_line() {
        Some(seam) if line == seam => Region::Seam,
        Some(seam) if line > seam => Region::Scraps,
        _ => Region::Piece,
    };
    (blocks.kind(line).clone(), region)
}

/// Every merged line keeps the kind and region it has where it was written.
/// The flag: some line became two different things, and only ours stands.
/// `Err` says what could not be reconciled.
fn merge_blocks(
    after: &Rope,
    [ours, theirs, base]: [(&Rope, &BlockMap); 3],
    [from_ours, from_theirs, from_base]: [&[Option<usize>]; 3],
) -> Result<(BlockMap, bool), String> {
    let mut contested = false;
    let sides = [(ours, from_ours), (theirs, from_theirs), (base, from_base)];
    let piled = ours.1.scrap_line().is_some() || theirs.1.scrap_line().is_some();
    let mut kinds = Vec::with_capacity(after.len_lines());
    let mut regions = Vec::with_capacity(after.len_lines());
    for (ix, line) in after.lines().enumerate() {
        let start = after.line_to_char(ix);
        let end = start + line.len_chars();
        let words = start + line.chars().take_while(|c| !is_break(*c)).count();
        // Which char speaks for the line: a word both sides know, else any
        // word, else the break that ends it, else the one that opened it.
        let shared = |i: &usize| from_ours[*i].is_some() && from_theirs[*i].is_some();
        let (speaker, opened) = match (start..words).find(shared) {
            Some(i) => (i, 0),
            None if start < end => (start, 0),
            None if start > 0 => (start - 1, 1),
            None => {
                // An empty document has one line and no chars at all.
                let (o, t, b) = (ours.1.kind(0), theirs.1.kind(0), base.1.kind(0));
                contested |= o != t && o != b && t != b;
                let kind = three_way(o, t, Some(b));
                kinds.push(kind.clone());
                regions.push(Region::Piece);
                continue;
            }
        };
        let [here, there, before] = sides.map(|((rope, blocks), from)| {
            from[speaker].map(|at| line_of(blocks, rope.char_to_line(at) + opened))
        });
        let (kind, region) = match (here, there) {
            (Some(o), Some(t)) => {
                let (base_kind, base_region) = before.unzip();
                contested |= o.0 != t.0
                    && base_kind.as_ref().is_none_or(|b| *b != o.0 && *b != t.0);
                (three_way(o.0, t.0, base_kind), three_way(o.1, t.1, base_region))
            }
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => return Err("a line of unknown origin".into()),
        };
        // Words that were private wherever they were written stay private,
        // whatever the rest of their line says.
        if region != Region::Scraps && piled {
            let private = |at: Option<usize>, side: usize| {
                let (rope, blocks) = sides[side].0;
                at.map(|at| line_of(blocks, rope.char_to_line(at)).1 == Region::Scraps)
            };
            let leaks = (start..words).any(|i| {
                let (o, t) = (private(from_ours[i], 0), private(from_theirs[i], 1));
                match (o, t) {
                    (Some(o), Some(t)) => three_way(o, t, private(from_base[i], 2)),
                    (one, other) => one.or(other).unwrap_or(false),
                }
            });
            if leaks {
                return Err("words from the Scraps would surface in the piece".into());
            }
        }
        // A rule is a line with nothing on it.
        let kind = if matches!(kind, BlockKind::Divider) && words > start {
            BlockKind::Paragraph
        } else {
            kind
        };
        kinds.push(kind);
        regions.push(region);
    }
    // The piece, one seam, the Scraps — in that order, or not at all: a
    // private scrap must never surface inside the piece. (Two seams born
    // apart are fine: the second is just a blank line among the Scraps.)
    let mut blocks = BlockMap::from_kinds(kinds);
    let seam = regions.iter().position(|r| *r != Region::Piece);
    if let Some(seam) = seam {
        if regions[seam] != Region::Seam || regions[seam..].contains(&Region::Piece) {
            return Err("the Scraps piles do not line up".into());
        }
        blocks.set_scrap_line(Some(seam));
    }
    // No picture may fall between two lines.
    let pictures = |map: &BlockMap| -> HashSet<String> {
        map.asset_refs().map(str::to_owned).collect()
    };
    let (o, t, b) = (pictures(ours.1), pictures(theirs.1), pictures(base.1));
    let kept = pictures(&blocks);
    if o.union(&t).any(|p| {
        let removed = b.contains(p) && !(o.contains(p) && t.contains(p));
        !removed && !kept.contains(p)
    }) {
        return Err("a picture would be lost".into());
    }
    Ok((blocks, contested))
}

/// The three record lists (notes, graveyard, provenance) merge alike.
trait Record: Clone {
    fn id(&self) -> u64;
    fn with_id(self, id: u64) -> Self;
    /// What the writer would call "the same", wherever it is anchored.
    fn same(&self, other: &Self) -> bool;
    /// Both sides rewrote it: do two texts have to be kept?
    fn both_needed(&self, _: &Self) -> bool {
        false
    }
    /// Made separately and alike to the second: is it still two things?
    fn elsewhere(&self, _: &Self) -> bool {
        false
    }
}

impl Record for Annotation {
    fn id(&self) -> u64 { self.id }
    fn with_id(self, id: u64) -> Self { Self { id, ..self } }
    fn same(&self, o: &Self) -> bool {
        (&self.body, self.status, self.kind, &self.title, &self.level, self.created_unix)
            == (&o.body, o.status, o.kind, &o.title, &o.level, o.created_unix)
    }
    fn both_needed(&self, o: &Self) -> bool {
        (&self.body, &self.title, self.kind) != (&o.body, &o.title, o.kind)
    }
    fn elsewhere(&self, o: &Self) -> bool { self.range != o.range }
}

impl Record for GraveEntry {
    fn id(&self) -> u64 { self.id }
    fn with_id(self, id: u64) -> Self { Self { id, ..self } }
    fn same(&self, o: &Self) -> bool {
        // Pictures without captions have no text to tell them apart.
        self.text == o.text && self.cut_unix == o.cut_unix && self.kinds == o.kinds
    }
    fn both_needed(&self, o: &Self) -> bool { self.text != o.text || self.kinds != o.kinds }
    fn elsewhere(&self, o: &Self) -> bool {
        (self.origin_pos, self.region) != (o.origin_pos, o.region)
    }
}

impl Record for ProvenanceRecord {
    fn id(&self) -> u64 { self.id }
    fn with_id(self, id: u64) -> Self { Self { id, ..self } }
    fn same(&self, o: &Self) -> bool {
        self.origin_quote == o.origin_quote && self.parked_unix == o.parked_unix
    }
    fn elsewhere(&self, o: &Self) -> bool { self.range != o.range }
}

/// `ours` and `theirs` come as (as it was, moved to the merged text). Our
/// ids stand, since this window's open card points at one; theirs change
/// when taken. Returns the records and (their old id, new id).
fn merge_records<R: Record>(
    ours: &[(R, R)],
    theirs: &[(R, R)],
    base: &[R],
) -> (Vec<R>, Vec<(u64, u64)>) {
    let find = |list: &[(R, R)], id| list.iter().find(|(was, _)| was.id() == id).cloned();
    let before = |id| base.iter().find(|r| r.id() == id);
    let mut merged = Vec::new();
    for (was, now) in ours {
        let other = find(theirs, was.id());
        match (before(was.id()), other) {
            (Some(b), Some((t, t_now))) if was.same(b) && !t.same(b) => merged.push(t_now),
            // Removed there, untouched here.
            (Some(b), None) if was.same(b) => {}
            _ => merged.push(now.clone()),
        }
    }
    let mut next = ours.iter().chain(theirs).map(|(was, _)| was.id())
        .chain(base.iter().map(Record::id)).max().unwrap_or(0);
    let mut renamed = Vec::new();
    for (was, now) in theirs {
        let id = was.id();
        let mine = find(ours, id);
        let add = match (before(id), &mine) {
            // Rewritten on both sides: two texts, two records.
            (Some(b), Some((o, _))) => !was.same(b) && !o.same(b) && was.both_needed(o),
            // Removed here; it stays only if it was rewritten there.
            (Some(b), None) => !was.same(b),
            // Made on each side separately, under one number.
            (None, Some((o, o_now))) => !was.same(o) || now.elsewhere(o_now),
            (None, None) => true,
        };
        if add {
            let new = if mine.is_some() { next += 1; next } else { id };
            if new != id {
                renamed.push((id, new));
            }
            merged.push(now.clone().with_id(new));
        }
    }
    (merged, renamed)
}

/// Runs and events past what both versions share, or `None` when `side`
/// does not continue `base`.
fn tail<'a>(side: &'a Journal, base: &Journal) -> Option<(&'a [EditRun], &'a [JournalEvent])> {
    let runs = side.runs.strip_prefix(base.runs.as_slice())?;
    let events = side.events.strip_prefix(base.events.as_slice())?;
    Some((runs, events))
}

fn work(side: &Journal, base: &Journal) -> usize {
    tail(side, base).map_or(0, |(runs, _)| {
        runs.iter().map(|r| r.ins.chars().count() + r.del_chars).sum()
    })
}

fn renumber(event: &mut JournalEvent, renamed: &[(u64, u64)]) {
    let fix = |id: &mut u64| {
        if let Some((_, new)) = renamed.iter().find(|(old, _)| old == id) {
            *id = *new;
        }
    };
    match event {
        JournalEvent::CardRaised { id, .. }
        | JournalEvent::CardEdited { id, .. }
        | JournalEvent::CardClosed { id, .. } => fix(id),
        JournalEvent::CardsRebased { entries, .. } => {
            entries.iter_mut().for_each(|e| fix(&mut e.id));
        }
        _ => {}
    }
}

/// Both lists of versions, in order of time. A version from the timeline
/// that was not continued is marked `aside`: it can be looked at and
/// restored, but this journal does not lead on from it.
fn merge_checkpoints(kept: &Side, other: &Side, base: &Side) -> Vec<Checkpoint> {
    let same = |a: &Checkpoint, b: &Checkpoint| {
        a.timestamp_ms() == b.timestamp_ms()
            && match (&a.state, &b.state) {
                (Some(a), Some(b)) => a == b,
                _ => a.frontiers == b.frontiers,
            }
    };
    let mut merged = kept.checkpoints.clone();
    for cp in &other.checkpoints {
        let before = base.checkpoints.iter().find(|b| same(b, cp));
        match merged.iter_mut().find(|m| same(m, cp)) {
            // Named on one side only: the name stays.
            Some(mine) => {
                if before.is_some_and(|b| b.name == mine.name) {
                    mine.name = cp.name.clone();
                    mine.manual = cp.manual;
                }
            }
            None => merged.push(Checkpoint { aside: before.is_none() || cp.aside, ..cp.clone() }),
        }
    }
    merged.sort_by_key(Checkpoint::timestamp_ms);
    merged
}

fn replace_list(doc: &LoroDoc, name: &str, items: &[Checkpoint]) -> io::Result<()> {
    let list = doc.get_list(name);
    list.delete(0, list.len()).map_err(io::Error::other)?;
    for item in items {
        list.push(serde_json::to_string(item).map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
    }
    Ok(())
}

impl Store {
    /// The file holds a version this window has never seen: make one
    /// document of the two. `document` is what the window shows, already
    /// mirrored here. Neither the file nor, unless the answer is `Merged`,
    /// this store is changed.
    ///
    /// No save may be in flight: this counts the file's version as seen, and
    /// a save prepared before that would then be free to bury it.
    pub fn merge_changed_file(&mut self, document: &Document) -> io::Result<Joined> {
        let (seen, bytes) = match DiskCopy::read(&self.path) {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Joined::Unchanged),
            Err(e) => return Err(e),
        };
        if lock(&self.disk).check(&self.path).is_ok() {
            return Ok(Joined::Unchanged);
        }
        if let Err(e) = LoroDoc::new().import(&bytes) {
            return Ok(Joined::Unreadable(format!("the file cannot be read: {e}")));
        }
        match self.join(document, &bytes) {
            Ok((doc, merged)) => {
                self.doc = doc;
                self.saved = Default::default(); // "unknown": the next save writes all
                self.journal_saved = Default::default();
                *lock(&self.disk) = seen;
                Ok(Joined::Merged(Box::new(merged)))
            }
            Err(why) => Ok(Joined::Apart(why)),
        }
    }

    fn join(&self, document: &Document, bytes: &[u8]) -> Result<(LoroDoc, Merged), String> {
        let because = |what: &'static str| move |e: loro::LoroError| format!("{what}: {e}");
        let their_doc = LoroDoc::new();
        their_doc.config_text_style(style_config());
        their_doc.import(bytes).map_err(because("the file cannot be read"))?;
        // Only our own dialect merges: an older file migrates at open, and a
        // newer one may say things this build would drop.
        if schema_version_of(&their_doc).ok() != Some(CURRENT_SCHEMA_VERSION)
            || !matches!(migrate_schema(&their_doc), Ok(Compat::ReadWrite))
        {
            return Err("the file was written by a different version of Strop".into());
        }
        self.doc.commit();
        if self.text() != document.text() {
            return Err("the window is ahead of its store".into());
        }
        let (our_vv, their_vv) = (self.doc.oplog_vv(), their_doc.oplog_vv());
        let common: VersionVector = our_vv.intersection(&their_vv);
        if common.iter().all(|(_, counter)| *counter == 0) {
            return Err("the two files share no history".into());
        }

        // Worked out on a fork: a merge that fails half-way never happened.
        let doc = self.doc.fork();
        doc.config_text_style(style_config());
        let status = doc.import(bytes).map_err(because("their history does not attach"))?;
        if status.pending.is_some() {
            return Err("their history starts after ours was compacted".into());
        }
        let [at_ours, at_theirs, at_base] =
            [&our_vv, &their_vv, &common].map(|vv| doc.vv_to_frontiers(vv));
        // For a version from before a compaction Loro answers with the cut
        // itself. Everything since would look like something they removed.
        for (at, vv) in [(&at_ours, &our_vv), (&at_theirs, &their_vv), (&at_base, &common)] {
            if doc.frontiers_to_vv(at).as_ref() != Some(vv) {
                return Err("their common past was compacted away".into());
            }
        }
        let at_merged = doc.oplog_frontiers();
        doc.checkout(&at_base).map_err(because("their common past is gone"))?;
        let base = Side::of_file(&doc)?;
        doc.try_checkout_to_latest().map_err(because("the way back"))?;
        let ours = Side::of_window(document, &self.doc);
        let theirs = Side::of_file(&their_doc)?;
        if [&ours, &theirs, &base].iter().any(|side| {
            matches!(side.blocks.boundary(), Some((BoundaryEra::Top, _)))
                || side.blocks.len() != side.rope.len_lines()
        }) {
            return Err("a block structure that needs repair first".into());
        }

        let mut after = Rope::from_str(&doc.get_text(TEXT_CONTAINER).to_string());
        let nonsense = || "the text does not add up".to_owned();
        let mut from = [
            origins(&doc, &at_ours, &at_merged, &ours.rope, &after).ok_or_else(nonsense)?,
            origins(&doc, &at_theirs, &at_merged, &theirs.rope, &after).ok_or_else(nonsense)?,
            origins(&doc, &at_base, &at_merged, &base.rope, &after).ok_or_else(nonsense)?,
        ];
        settle_order(&doc, &mut after, [&ours, &theirs], &mut from)
            .map_err(because("the order of the text"))?;
        let from = [&from[0][..], &from[1][..], &from[2][..]];
        let our_ops = edits(from[0], &ours.rope, &after).ok_or_else(nonsense)?;
        let their_ops = edits(from[1], &theirs.rope, &after).ok_or_else(nonsense)?;
        let spans = merge_spans(&after, [&ours.spans, &theirs.spans, &base.spans], from);
        let (blocks, contested) = merge_blocks(
            &after,
            [&ours, &theirs, &base].map(|side| (&side.rope, &side.blocks)),
            from,
        )?;

        // Records follow their words into the merged text, then merge by id.
        let moved = |ops: &[TextOp], side: &Side| {
            let (mut n, mut g, mut p) =
                (side.notes.clone(), side.graveyard.clone(), side.provenance.clone());
            for op in ops {
                n.apply_op(op);
                g.apply_op(op);
                p.apply_op(op);
            }
            (n, g, p)
        };
        fn pairs<R: Record>(was: &[R], now: &[R]) -> Vec<(R, R)> {
            // By id, not by place: moving re-sorts. A record that died on
            // the way (its text is gone) has no pair.
            was.iter()
                .filter_map(|w| Some((w.clone(), now.iter().find(|n| n.id() == w.id())?.clone())))
                .collect()
        }
        let (on, og, op) = moved(&our_ops, &ours);
        let (tn, tg, tp) = moved(&their_ops, &theirs);
        let (notes, renamed) = merge_records(
            &pairs(ours.notes.notes(), on.notes()),
            &pairs(theirs.notes.notes(), tn.notes()),
            base.notes.notes(),
        );
        let (graves, _) = merge_records(
            &pairs(ours.graveyard.entries(), og.entries()),
            &pairs(theirs.graveyard.entries(), tg.entries()),
            base.graveyard.entries(),
        );
        let (origins, _) = merge_records(
            &pairs(ours.provenance.records(), op.records()),
            &pairs(theirs.provenance.records(), tp.records()),
            base.provenance.records(),
        );
        let notes = Annotations::from_records(notes);

        // One timeline carries on, since a journal is a chain of positions
        // and two cannot be interleaved. It is the one that already arrives
        // at the merged text, or else the one with more work on it.
        let theirs_leads = tail(&theirs.journal, &base.journal).is_some()
            && !ours.shows(&after, &spans, &blocks)
            && (theirs.shows(&after, &spans, &blocks)
                || work(&theirs.journal, &base.journal) > work(&ours.journal, &base.journal));
        let (kept, other, other_name) = if theirs_leads {
            (&theirs, &ours, MERGED_HERE)
        } else {
            (&ours, &theirs, MERGED_ELSEWHERE)
        };
        let mut journal = kept.journal.clone();
        if theirs_leads {
            for event in &mut journal.events[base.journal.events.len()..] {
                renumber(event, &renamed);
            }
        }
        let mut checkpoints = merge_checkpoints(kept, other, &base);
        let last = checkpoints.last().map_or(0, Checkpoint::timestamp_ms);
        let t = now_ms().max(journal.last_ms() + 1).max(last + 1);
        let id = |id: u64| match renamed.iter().find(|(old, _)| theirs_leads && *old == id) {
            Some((_, new)) => *new,
            None => id,
        };
        // Neither version is simply the merged one: both end here.
        let joined = !kept.shows(&after, &spans, &blocks);
        fn margin(notes: &Annotations, id: impl Fn(u64) -> u64) -> HashSet<(u64, bool, &str)> {
            notes.notes().iter()
                .map(|n| (id(n.id), n.status == NoteStatus::Open, n.body.as_str()))
                .collect()
        }
        if joined || margin(&kept.notes, id) != margin(&notes, |id| id) {
            journal.record_merge(t + 1, &kept.notes, &notes, id);
        }
        let both = (joined || contested) && !other.shows(&after, &spans, &blocks);
        if joined || both {
            let version = |name: &str, t: i64, state: CheckpointState, aside| Checkpoint {
                name: name.to_owned(),
                created_unix: t / 1000,
                created_ms: Some(t),
                frontiers: doc.oplog_frontiers().encode(),
                manual: false,
                state: Some(state),
                aside,
            };
            if both {
                checkpoints.push(version(other_name, t, other.state(), true));
            }
            if joined {
                let state = CheckpointState {
                    text: after.to_string(),
                    spans: spans.clone(),
                    blocks: blocks.clone(),
                };
                checkpoints.push(version(MERGED, t + 1, state, false));
            }
        }
        let write = |e: io::Error| format!("the merged history cannot be written: {e}");
        replace_list(&doc, CHECKPOINTS_CONTAINER, &checkpoints).map_err(write)?;
        for name in [JOURNAL_RUNS_CONTAINER, JOURNAL_EVENTS_CONTAINER] {
            // The next save writes the merged journal from its beginning.
            replace_list(&doc, name, &[]).map_err(write)?;
        }
        // A picture one side dropped may still be needed by the other.
        let assets = doc.get_map(ASSETS_CONTAINER);
        for source in [&self.doc, &their_doc] {
            let stored = source.get_map(ASSETS_CONTAINER);
            for id in stored.keys() {
                if assets.get(&id).is_none()
                    && let Some(Ok(LoroValue::Binary(bytes))) =
                        stored.get(&id).map(|v| v.into_value())
                {
                    assets.insert(&id, bytes.to_vec()).map_err(because("a picture"))?;
                }
            }
        }
        doc.commit();
        let graveyard = Graveyard::from_records(graves);
        let changed = !ours.shows(&after, &spans, &blocks)
            || ours.notes.notes() != notes.notes()
            || ours.graveyard.entries() != graveyard.entries();
        Ok((doc, Merged {
            ops: our_ops,
            both,
            changed,
            spans,
            blocks,
            notes,
            graveyard,
            provenance: Provenance::from_records(origins),
            journal,
        }))
    }

    /// No honest merge: leave the file to whoever wrote it, and carry on as
    /// "name (label)" beside it. The caller saves next, and says with `free`
    /// which names no other window has.
    pub fn continue_beside(
        &mut self,
        dir: &Path,
        label: &str,
        free: impl FnMut(&Path) -> bool,
    ) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let bytes = self.prepare_copy_to(dir)?.bytes;
        let path = write_beside(&self.path, dir, label, &bytes, free)?;
        let copy = DiskCopy::written(&bytes);
        // A fresh record, not the shared one: nothing prepared for the old
        // path may take this for permission.
        self.disk = Arc::new(Mutex::new(copy));
        self.path = path.clone();
        Ok(path)
    }
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
