//! The prose canvas: a multi-paragraph editable text element built directly
//! on GPUI's IME-capable input plumbing (`EntityInputHandler`).
//!
//! Cursor positions at soft-wrap boundaries are ambiguous (end of the upper
//! visual line vs start of the lower); we resolve them with an explicit
//! affinity bit, set by the motion that produced the position.
//!
//! This file holds the `Editor` itself, the way text gets in, and the frame
//! that composes the window. Everything else is a child module named for what
//! the writer would call it; a child sees the editor's private state, and
//! `pub(super)` is what it lets the rest of the editor see.

use std::ops::Range;
use std::time::{Duration, Instant};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{
    Animation, AnimationExt,
    AnyView, App, Bounds, BoxShadow, ClipboardEntry, ClipboardItem, Context, Corners, CursorStyle,
    Decorations, DragMoveEvent, Element, ElementId, ElementInputHandler, ExternalPaths,
    Hitbox, HitboxBehavior, Hsla, RenderImage,
    Entity, EntityInputHandler, FocusHandle, Focusable, FontStyle, FontWeight, GlobalElementId,
    KeyBinding, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, PathBuilder,
    Pixels, Point, ResizeEdge, ScrollHandle, ScrollWheelEvent, SharedString, StrikethroughStyle,
    Style, TextAlign, TextRun, Tiling, UTF16Selection, UnderlineStyle, Window, WindowControlArea,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, rgb, rgba, size,
};
use strop_core::document::{
    Annotation, Annotations, BlockKind, BlockMap, ClipboardBlock, Document, InlineAttr, NoteKind,
    NoteStatus, RichPaste, Span, SpanSet, line_text_end_bytes,
};
use strop_core::disk::{DiskCopy, is_changed_on_disk};
use strop_core::store::Joined;
use strop_core::{SaveCompletion, SaveGeneration, SaveWorker, Store, typograph};
use serde::{Deserialize, Serialize};

use crate::bookpage::shaped_list_paragraphs;
use crate::config::{Config, Language};
use crate::draw_guard::{DrawGuard, EntityUpdateExt as _, capture_canvas};
use crate::icons::{self, icon};
use crate::strip::{self, Strip, StripBake};
use crate::text_field::{
    FieldBackspace, FieldBackspaceWord, FieldCancel, FieldCommit, FieldPaste, FieldTab, TextField,
    TextFieldEvent,
};
use unicode_segmentation::UnicodeSegmentation;

mod ai_settings;
mod chrome;
mod clipboard;
mod cold_read;
mod files_menu;
mod format;
mod history;
mod margin;
mod moving;
mod omni;
mod page;
mod pictures;
mod review;
mod rig;
mod saving;
mod scraps;
mod time_strip;
#[cfg(test)]
mod safety_tests;
#[cfg(test)]
mod tests;

use self::ai_settings::*;
use self::chrome::*;
use self::clipboard::*;
use self::cold_read::*;
use self::format::*;
use self::history::*;
use self::margin::*;
use self::moving::*;
use self::omni::*;
use self::page::*;
use self::pictures::*;
use self::review::*;
use self::saving::*;
use self::scraps::*;
use self::time_strip::*;
pub(crate) use self::margin::{CARD_LINE_H, COMPOSER_INNER_W};

// The semantic color language lives in `theme`; everything below is layout.
pub use crate::theme::{BG_COLOR, TEXT_COLOR};
use crate::theme::{
    ACTIVE_BORDER, AI_ACCENT, ARRIVAL_FLASH, CARD_BG, CODE_BG_COLOR,
    DIAGNOSIS_CARD_BG, DIAGNOSIS_TINT_ACTIVE, ERROR, FIND_MATCH_BG, HIGHLIGHT_COLOR, LINK_COLOR,
    MUTED_COLOR, NOTE_CARD_BG, NOTE_TINT, NOTE_TINT_ACTIVE, RULE_COLOR, SAGE_COLOR, SCRAP_WASH,
    SELECTION_COLOR, STALE_BG,
};

const DOC_MIN_WIDTH: f32 = 400.;
const CODE_FONT: &str = "PT Mono";

/// The document viewport ends at the strip's top border while it is open.
fn document_viewport_height(height: Pixels, strip_open: bool) -> Pixels {
    (height - if strip_open { px(strip::STRIP_H) } else { px(0.) }).max(px(1.))
}

fn alpha_ink(color: u32, alpha: u8) -> u32 {
    color << 8 | u32::from(alpha)
}

/// LAW 2 (papercuts-2026-07 §3): a bare focus-out (a keyboard-layout switch,
/// app deactivation, window churn) is not a departure. A blurred field commits
/// only if focus has NOT returned within this grace; a real gesture (a click, a
/// chord, an invoked command) resolves the field at once, never through here.
const FIELD_BLUR_GRACE_MS: u64 = 100;

actions!(
    editor,
    [
        Backspace, Delete, DeleteWordLeft, DeleteWordRight, Left, Right, Up, Down, WordLeft,
        WordRight, ParagraphUp, ParagraphDown, SelectLeft, SelectRight, SelectUp, SelectDown,
        SelectWordLeft, SelectWordRight, SelectParagraphUp, SelectParagraphDown, SelectAll, Home,
        End, SelectToHome, SelectToEnd, DocStart, DocEnd, SelectToDocStart, SelectToDocEnd,
        PageUp, PageDown, SelectPageUp, SelectPageDown, Newline, Copy, Cut, Paste, PastePlain,
        Undo, Redo,
        ToggleStrong, ToggleEmphasis, ToggleUnderline, ToggleStrikethrough, ToggleHighlight,
        ToggleCode, Heading1, Heading2, Heading3, ToggleQuoteBlock, ToggleCodeBlock,
        ToggleBulletList, ToggleOrderedList, AddCheckpoint, ExportMarkdown, InsertFootnote,
        OpenFile, SaveCopyAs, AddNote, RunDiagnosis, RunBelieving, Find, Replace, EscapeMode,
        ToggleHistory, ToggleStrip, TogglePalette, TogglePopover, PaletteUp, PaletteDown, NewDocument,
        RenameDocument, RevealInFiles, CopyDocumentPath, OpenAiConfig, TestAiConnection,
        CancelAiRun, ShowShortcuts, OpenWelcome, OpenAiSettings, SettingsUp, SettingsDown,
        SaveAiSettings,
        ScrapsTravel, SetSessionGoal, ToggleReview, SetAside, SendToGraveyard,
        MoveToManuscript, PutBackScrap, ToggleGraveyard, ReadItCold, CrRefuse, CrNoop,
        CrCopy, CrEscape, CrNextPage, CrPrevPage, CrFirstPage, CrLastPage,
        StripFineLeft, StripFineRight,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("Editor");
    // Commands (anything a menu would list) bind from the registry, so the
    // palette and the keymap can never disagree about a chord.
    let editor_ctx: std::rc::Rc<gpui::KeyBindingContextPredicate> =
        gpui::KeyBindingContextPredicate::parse("Editor").unwrap().into();
    // App-global commands (Command::global) bind to the root "App" context so
    // their chords fire from any focus — palette, note field, settings — not
    // just when the document is focused. Document mutations keep "Editor", so
    // e.g. ctrl-b typed into a field can't bold the document behind it. The
    // matching handlers live on both the root and the editor column (render);
    // the deeper one wins when the document is focused, so neither double-fires.
    let app_ctx: std::rc::Rc<gpui::KeyBindingContextPredicate> =
        gpui::KeyBindingContextPredicate::parse("App").unwrap().into();
    cx.bind_keys(crate::commands::all().iter().filter_map(|cmd| {
        let keys = cmd.keys?;
        let predicate = if cmd.global() {
            app_ctx.clone()
        } else {
            editor_ctx.clone()
        };
        Some(
            KeyBinding::load(
                keys,
                (cmd.make)(),
                Some(predicate),
                false,
                None,
                &gpui::DummyKeyboardMapper,
            )
            .expect("bad chord in command registry"),
        )
    }));
    cx.bind_keys(crate::aux_window::bindings());
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        // GTK binds this too, "to help with mis-typing" during shift-selection.
        KeyBinding::new("shift-backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("ctrl-delete", DeleteWordRight, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("ctrl-left", WordLeft, ctx),
        KeyBinding::new("ctrl-right", WordRight, ctx),
        KeyBinding::new("ctrl-up", ParagraphUp, ctx),
        KeyBinding::new("ctrl-down", ParagraphDown, ctx),
        KeyBinding::new("ctrl-shift-up", SelectParagraphUp, ctx),
        KeyBinding::new("ctrl-shift-down", SelectParagraphDown, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        // Parked in the past, plain arrows step stations; alt-arrows are the
        // fine lane — one work-px per press (§3a). At now they do nothing,
        // so no prose gesture is stolen.
        KeyBinding::new("alt-left", StripFineLeft, ctx),
        KeyBinding::new("alt-right", StripFineRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, ctx),
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectToHome, ctx),
        KeyBinding::new("shift-end", SelectToEnd, ctx),
        KeyBinding::new("ctrl-home", DocStart, ctx),
        KeyBinding::new("ctrl-end", DocEnd, ctx),
        KeyBinding::new("ctrl-shift-home", SelectToDocStart, ctx),
        KeyBinding::new("ctrl-shift-end", SelectToDocEnd, ctx),
        KeyBinding::new("pageup", PageUp, ctx),
        KeyBinding::new("pagedown", PageDown, ctx),
        KeyBinding::new("shift-pageup", SelectPageUp, ctx),
        KeyBinding::new("shift-pagedown", SelectPageDown, ctx),
        KeyBinding::new("enter", Newline, ctx),
        KeyBinding::new("shift-enter", Newline, ctx),
        KeyBinding::new("ctrl-c", Copy, ctx),
        KeyBinding::new("ctrl-x", Cut, ctx),
        KeyBinding::new("ctrl-v", Paste, ctx),
        // CUA legacy, still alive in every Linux toolkit.
        KeyBinding::new("ctrl-insert", Copy, ctx),
        KeyBinding::new("shift-delete", Cut, ctx),
        KeyBinding::new("shift-insert", Paste, ctx),
        // Redo's CUA alias; the primary chord comes from the registry.
        KeyBinding::new("ctrl-y", Redo, ctx),
        // Silent legacy heading aliases (DESIGN §2-toolbar): ctrl-1..3 is
        // the promoted chord; these keep working but the UI never shows them.
        KeyBinding::new("ctrl-alt-1", Heading1, ctx),
        KeyBinding::new("ctrl-alt-2", Heading2, ctx),
        KeyBinding::new("ctrl-alt-3", Heading3, ctx),
        KeyBinding::new("escape", EscapeMode, ctx),
        KeyBinding::new("escape", EscapeMode, Some("QuitGuard")),
        // GNOME's menu key opens the palette — it IS the menu.
        KeyBinding::new("f10", TogglePalette, ctx),
        KeyBinding::new("enter", FieldCommit, Some("NoteInput")),
        KeyBinding::new("escape", FieldCancel, Some("NoteInput")),
        KeyBinding::new("backspace", FieldBackspace, Some("NoteInput")),
        KeyBinding::new("ctrl-backspace", FieldBackspaceWord, Some("NoteInput")),
        KeyBinding::new("tab", FieldTab, Some("NoteInput")),
        // DESIGN §0.6 law 1: the focused field owns the paste chord. The
        // deeper context outranks "Editor", so ctrl-v can no longer fall
        // through a field into the document behind it.
        KeyBinding::new("ctrl-v", FieldPaste, Some("NoteInput")),
        KeyBinding::new("shift-insert", FieldPaste, Some("NoteInput")),
        // The multi-line note composer: Enter commits (the fast jot gesture),
        // shift/ctrl-enter add a line break, up/down walk caret rows. The base
        // chords match NoteInput; the extras are bound below via the helper.
        KeyBinding::new("enter", FieldCommit, Some("NoteComposer")),
        KeyBinding::new("escape", FieldCancel, Some("NoteComposer")),
        KeyBinding::new("backspace", FieldBackspace, Some("NoteComposer")),
        KeyBinding::new("ctrl-backspace", FieldBackspaceWord, Some("NoteComposer")),
        KeyBinding::new("tab", FieldTab, Some("NoteComposer")),
        KeyBinding::new("ctrl-v", FieldPaste, Some("NoteComposer")),
        KeyBinding::new("shift-insert", FieldPaste, Some("NoteComposer")),
        // The palette's query field: same editing actions, plus row motion.
        KeyBinding::new("enter", FieldCommit, Some("PaletteInput")),
        KeyBinding::new("escape", FieldCancel, Some("PaletteInput")),
        KeyBinding::new("backspace", FieldBackspace, Some("PaletteInput")),
        KeyBinding::new("ctrl-backspace", FieldBackspaceWord, Some("PaletteInput")),
        KeyBinding::new("ctrl-v", FieldPaste, Some("PaletteInput")),
        KeyBinding::new("shift-insert", FieldPaste, Some("PaletteInput")),
        KeyBinding::new("up", PaletteUp, Some("PaletteInput")),
        KeyBinding::new("down", PaletteDown, Some("PaletteInput")),
        // Find mode: tab hops to the replace field, ctrl-h summons it. Both
        // bubble to the root's on_action handlers (the omnibox lives outside
        // the Editor key context, like the bottom strips it replaced).
        KeyBinding::new("tab", FieldTab, Some("PaletteInput")),
        KeyBinding::new("ctrl-h", Replace, Some("PaletteInput")),
        // The AI settings panel's fields (F4): tab cycles, enter commits
        // (test, or pick from the model list), up/down walk the list,
        // ctrl-enter saves, escape closes.
        KeyBinding::new("enter", FieldCommit, Some("SettingsInput")),
        KeyBinding::new("escape", FieldCancel, Some("SettingsInput")),
        KeyBinding::new("backspace", FieldBackspace, Some("SettingsInput")),
        KeyBinding::new("ctrl-backspace", FieldBackspaceWord, Some("SettingsInput")),
        KeyBinding::new("ctrl-v", FieldPaste, Some("SettingsInput")),
        KeyBinding::new("shift-insert", FieldPaste, Some("SettingsInput")),
        KeyBinding::new("tab", FieldTab, Some("SettingsInput")),
        KeyBinding::new("up", SettingsUp, Some("SettingsInput")),
        KeyBinding::new("down", SettingsDown, Some("SettingsInput")),
        KeyBinding::new("ctrl-enter", SaveAiSettings, Some("SettingsInput")),
    ]);
    // Universal text-field editing (Kirill's rule — universal gestures stay
    // universal): caret movement, selection, delete-forward, copy/cut, applied
    // to EVERY field at once. Palette/Settings keep up/down for list-nav, so
    // only the multi-line composer gets vertical caret rows + line breaks.
    for ctx in ["NoteInput", "NoteComposer", "PaletteInput", "SettingsInput"] {
        cx.bind_keys(crate::text_field::field_editing_bindings(ctx));
    }
    cx.bind_keys(crate::text_field::composer_only_bindings("NoteComposer"));

    // The cold read's own key context (impl 05 §1; adjudications Scopes 1).
    // ColdRead OWNS the reader navigation set; everything else that is bound
    // anywhere binds HERE to the one refusal action, so a guarded chord can
    // never fall through to an App-context binding underneath (unbound =
    // silent swallow = banned). up/down are inert without a pulse.
    let cr = Some("ColdRead");
    cx.bind_keys([
        KeyBinding::new("escape", CrEscape, cr),
        KeyBinding::new("right", CrNextPage, cr),
        KeyBinding::new("left", CrPrevPage, cr),
        KeyBinding::new("space", CrNextPage, cr),
        KeyBinding::new("shift-space", CrPrevPage, cr),
        KeyBinding::new("pagedown", CrNextPage, cr),
        KeyBinding::new("pageup", CrPrevPage, cr),
        KeyBinding::new("home", CrFirstPage, cr),
        KeyBinding::new("end", CrLastPage, cr),
        KeyBinding::new("ctrl-home", CrFirstPage, cr),
        KeyBinding::new("ctrl-end", CrLastPage, cr),
        KeyBinding::new("up", CrNoop, cr),
        KeyBinding::new("down", CrNoop, cr),
        // F5: copy is source-honest and alive — both CUA entrances.
        KeyBinding::new("ctrl-c", CrCopy, cr),
        KeyBinding::new("ctrl-insert", CrCopy, cr),
    ]);
    // F4 belt 1: registry-driven refusal. Every command chord binds to
    // `CrRefuse` in the ColdRead context UNLESS the ratified allow-list names
    // it (Scopes 1: f2 rename, ctrl-n, ctrl-o pierce; ctrl-shift-l is the
    // toggle-exit and must reach the App-context ReadItCold binding; ctrl-q
    // is bound outside the registry and stays live). A future command added
    // to the registry is guarded by default.
    const CR_PIERCE: &[&str] = &["Rename Document…", "New Document", "Open Document…", "Read it cold"];
    cx.bind_keys(crate::commands::all().iter().filter_map(|cmd| {
        let keys = cmd.keys?;
        if CR_PIERCE.contains(&cmd.label) {
            return None;
        }
        Some(KeyBinding::new(keys, CrRefuse, cr))
    }));
    // …and the raw Editor-context chords that aren't registry commands: every
    // one the ColdRead rows above don't own binds to the refusal too.
    cx.bind_keys(
        [
            "backspace", "shift-backspace", "delete", "ctrl-backspace", "ctrl-delete",
            "ctrl-left", "ctrl-right", "ctrl-up", "ctrl-down", "ctrl-shift-up",
            "ctrl-shift-down", "shift-left", "shift-right", "shift-up", "shift-down",
            "ctrl-shift-left", "ctrl-shift-right", "ctrl-a", "shift-home", "shift-end",
            "ctrl-shift-home", "ctrl-shift-end", "shift-pageup", "shift-pagedown", "enter",
            "shift-enter", "ctrl-x", "ctrl-v", "shift-delete", "shift-insert", "ctrl-y",
            "ctrl-alt-1", "ctrl-alt-2", "ctrl-alt-3", "f10",
        ]
        .into_iter()
        .map(|chord| KeyBinding::new(chord, CrRefuse, cr)),
    );
}

#[derive(Clone, Copy)]
enum AuxSlot {
    Keymap,
    About,
}

pub struct Editor {
    focus_handle: FocusHandle,
    /// The raised flank's own keyboard focus (A1, the ctrl-. deliberate path):
    /// focus lands here so arrows navigate cells and Enter fires. Passive raise
    /// never touches it — it claims no focus and reroutes no keystroke.
    flank_focus_handle: FocusHandle,
    /// Is focus currently INSIDE the flank (ctrl-. entered)? Drives the cell
    /// focus ring and the on-key navigation; Escape (`exit_flank`) clears it.
    flank_focused: bool,
    /// The focused cell index within the flank grid's flat cell order
    /// (`flank_cells`) while `flank_focused`.
    flank_focus_cell: usize,
    quit_focus: FocusHandle,
    /// Text + formatting with unified transaction history. Marks persist
    /// via Store::save_with_marks at save time.
    doc: Document,
    /// Sticky caret formatting: toggles made with an empty selection apply
    /// to the next typed text. (attr, on) overrides what the position would
    /// inherit; cleared by any caret motion.
    caret_attrs: Vec<(InlineAttr, bool)>,
    /// Selection in UTF-8 byte offsets; the cursor is `end` unless reversed.
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// When the cursor offset sits exactly on a soft-wrap boundary: false =
    /// end of the upper visual line, true = start of the lower one.
    cursor_affinity_down: bool,
    /// Preferred x for consecutive vertical moves. Cleared by any other motion.
    goal_x: Option<Pixels>,
    marked_range: Option<Range<usize>>,
    is_selecting: bool,
    /// Drag-selection granularity, set by click count (GTK SELECT_* modes).
    select_granularity: SelectGranularity,
    /// The unit selected by the initiating double/triple click; drag unions
    /// the unit under the pointer with this.
    selection_origin: Option<Range<usize>>,
    /// Document-space offset of the viewport top. Clamped at prepaint.
    scroll_top: Pixels,
    /// When set, the next prepaint scrolls the cursor into view. Set by any
    /// cursor-moving input; never by wheel scrolling (scroll never steals
    /// the caret, the caret never blocks scrolling).
    autoscroll_request: bool,
    /// Last pointer position during a drag, for edge autoscrolling.
    drag_point: Option<Point<Pixels>>,
    autoscroll_active: bool,
    /// Pointer-owned space-rail state. The offset keeps a thumb press under
    /// the hand; a track press uses half the thumb and therefore warps and
    /// grabs in the same synchronous gesture.
    space_drag_offset: Option<f32>,
    space_hover: bool,
    space_hover_mark: Option<usize>,
    space_readout_fade: Option<u64>,
    space_readout_seq: u64,
    cursor_visible: bool,
    last_input: Instant,
    /// Durable layer; edits mirror into it, a background task saves when idle.
    store: Option<Store>,
    /// Lazy birth (a .md opened without a sibling .strop): the imported
    /// state, held here instead of seeded into the store, so glancing at a
    /// Markdown file creates NOTHING on disk. The first persistent mutation
    /// takes it (`materialize_store`), seeds the store and seals "Started"
    /// with this state — the journal-era birth checkpoint. While this is
    /// `Some`, `save_now` refuses to touch the filesystem.
    pending_birth: Option<(String, SpanSet, BlockMap)>,
    store_dirty: bool,
    /// Loro export stays on this thread; only immutable bytes cross into the
    /// ordered filesystem worker.
    save_worker: Option<SaveWorker>,
    save_revision: SaveRevision,
    latest_save: LatestSave<PendingSave>,
    /// A failed autosave stays dirty but backs off instead of synchronously
    /// reserializing the document every one-second heartbeat.
    save_retry_at: Option<Instant>,
    save_retry_delay: Duration,
    /// Visible durability warning; stderr is often invisible for a desktop
    /// launch and must never be the only sign that edits are not landing.
    save_error: Option<String>,
    /// A close request is a small state machine, not an irrevocable event:
    /// the window remains alive until the newest generation reaches disk.
    quit_guard: QuitGuard,
    /// Someone else's bytes stand in our file (`ChangedOnDisk`): the next
    /// quiet moment merges them (`merge_changed_file`).
    file_changed: bool,
    file_news: Option<FileNews>,
    /// The document got a new name outside a gesture that holds a window.
    retitle: bool,
    /// This window has nothing more to say to its file: the quit that
    /// follows must neither write it nor salvage a copy.
    file_released: bool,
    /// Our claim on the document (single_instance.rs) — moved along when
    /// the document is renamed.
    instance: Option<crate::single_instance::InstanceGuard>,
    /// Where the last Markdown export went, and what it left there.
    last_export: Option<(std::path::PathBuf, DiskCopy)>,
    /// The "Saving before closing" veil earns its pixels only when the
    /// final save is still pending after `QUIT_VEIL_DELAY` — most closes
    /// finish first and never flash a frame of chrome. Armed by a timer,
    /// never by `request_quit` itself.
    quit_veil: bool,
    /// History mode (rewind v2): list + read-only diff preview.
    history_view: Option<HistoryView>,
    history_preview: Option<PreviewDoc>,
    /// Compare's immutable A state. B remains `history_preview`, preserving
    /// the established incremental scrub path and its frozen bake.
    compare_preview: Option<PreviewDoc>,
    compare_show_b: bool,
    compare_active_b: bool,
    compare_scroll_a: ScrollHandle,
    compare_scroll_b: ScrollHandle,
    /// (A's pin ms, B's scrub ms, baked marks) — a cache slot the draw
    /// pass shares, not an API type worth an alias.
    #[allow(clippy::type_complexity)]
    compare_alignment: std::rc::Rc<std::cell::RefCell<Option<(
        i64, i64, Vec<strop_core::diff::ParagraphMark>)>>>,
    compare_hover_mark: Option<usize>,
    /// Quotable-past selection in the reading room: side B?, byte range.
    compare_selection: Option<(bool, Range<usize>)>,
    /// A legacy-checkpoint backfill is in flight (one at a time; the result
    /// persists, so it can never need to run twice for the same file).
    history_backfill_running: bool,
    /// Edits since the last checkpoint — idle-gap session sealing.
    dirty_since_checkpoint: bool,
    /// Encoded image assets by id; Arc<gpui::Image> handles feed GPUI's
    /// decode-once cache via use_render_image.
    image_assets: HashMap<String, Arc<gpui::Image>>,
    /// User settings (config.toml), loaded at startup.
    pub config: Config,
    /// The writer's current engagement with the margin: nothing, a selected
    /// card, or a note open in the composer. One field for what used to be
    /// `active_note` + `composing_note` + `note_input`, so they cannot drift
    /// out of sync (see `CardFocus`).
    focus: CardFocus,
    /// AI pass lifecycle. Running state lives on the editor control/menu;
    /// only setup and actionable failures render outside that anchor in 0.2.
    ai_status: Option<AiStatus>,
    /// The last valid empty result. Its button marker remains until the
    /// attached menu closes; the menu's quiet data row remains until the next
    /// read supersedes it. "Acknowledged" is interaction, never gaze tracking.
    ai_empty_result: Option<AiEmptyResult>,
    /// Whole-manuscript language resolution is provider-independent and shared
    /// by every selection until either the document or [ai].language changes.
    ai_language_cache: Option<AiLanguageCache>,
    /// Bumped on every run and on cancel: an in-flight response from an
    /// older generation is silently dropped.
    ai_generation: u64,
    /// The blocking ureq worker outlives UI cancellation. Keep its slot until
    /// it really returns so cancel/re-ask cannot stack background requests.
    ai_worker_active: bool,
    /// At most one replacement read waits for that unabortable worker.
    queued_ai_pass: Option<PassKind>,
    /// Monotonic review-pass counter; each successful diagnosis pass bumps it
    /// and stamps its new cards' `pass_id`, so a later pass can rest older ones.
    diagnosis_pass: u64,
    /// What the last pass was, so an error card's Retry can repeat it exactly
    /// (believing / doubting / a diagnosis at its pinned depth).
    last_pass: PassKind,
    /// A pass the writer asked for before a provider existed. Finishing setup —
    /// the panel's Save, or the one-click local-model path — consumes it and
    /// runs THIS pass, so the request that *triggered* setup is the request
    /// that gets answered (no "now press ctrl-shift-d again" dead end). Carries
    /// the full `PassKind`, so a doubting/menu request survives the detour.
    pending_pass: Option<PassKind>,
    /// A completed pass whose results arrived MID-TYPING-BURST: integrating
    /// would pop squiggles into the very sentence being typed and re-pack the
    /// lane — an involuntary peripheral onset (attention-motion.md §2). Held
    /// un-anchored (raw `Diagnosis` quotes, so anchoring runs against the
    /// text as it stands at reveal, not at arrival) until the burst ends
    /// (`TYPING_LULL`) or the writer turns away (scroll, door). This is the
    /// WHOLE reveal clock: one rule, no gaze tracking, no idle timers.
    deferred_pass: Option<DeferredPass>,
    /// When the prose text last changed (set at the `sync_mutations`
    /// chokepoint — real buffer ops only, not caret moves or card clicks).
    /// `deferred_pass` reads it to tell a live typing burst from a lull.
    last_text_edit: Option<Instant>,
    /// Cards from the pass that JUST landed (`integrate_pass`), still inside
    /// their entrance fade (`CARD_APPEAR`). Cleared by a timer right after the
    /// fade completes, so a later scroll-out/in can never replay the entrance.
    /// Writer notes never enter here — your own keystroke is instant.
    appearing: std::collections::HashSet<u64>,
    /// Ghosts of just-resolved cards, mid exit-fade (`CARD_RESOLVE`): the
    /// rendered snapshot + when it started. Painted UNDER the live lane,
    /// non-interactive, dropped by a timer (and by any scroll — the snapshot
    /// is viewport-frozen). The note itself resolved instantly; this is
    /// presentation only, so nothing here can leak back into the model.
    departing: Vec<(MarginCard, Instant)>,
    /// Re-pack moves in flight, card id → its slide (`CardMove`). Fed by
    /// `update_lane_motion` (the render pre-pass that diffs the lane between
    /// frames); read by `render_margin`, which offsets each moving card from
    /// its CURRENT target. Presentation only — the packer's output is always
    /// the truth; this is just how the eye is walked from the old truth to
    /// the new one. Cleared wholesale on any snap frame (scroll, composer
    /// growth, typing burst): motion yields to the writer's own movement.
    moving: std::collections::HashMap<u64, CardMove>,
    /// Each visible card's last settled CONTENT-SPACE top (viewport top +
    /// scroll) — what `update_lane_motion` diffs the current pack against to
    /// tell a discrete re-pack (tween it) from scroll (already 1:1).
    lane_tops: std::collections::HashMap<u64, f32>,
    /// The scroll offset `lane_tops` was recorded at; a change marks the
    /// frame as a scroll frame (snap, never tween).
    lane_scroll: f32,
    /// The viewport size ditto: a resize drag reflows the prose and re-clamps
    /// the lane continuously — snap through it, never chase it with tweens.
    lane_viewport: (f32, f32),
    /// Session-monotonic count of re-pack slides ever started — the rig
    /// asserts "a resolve moved the survivors" against this instead of racing
    /// the 200ms window with a live `moving` snapshot (a cold first launch
    /// made that dump miss the flight and flake).
    moves_started: u64,
    /// The door (DESIGN §4.4; core-loop research: separate GENERATE from
    /// EVALUATE). `true` = drafting, door closed: the editorial margin goes
    /// quiet so a writing burst is never pulled into evaluation by its own
    /// earlier diagnoses (King's "door closed"; Elbow — premature editing
    /// "damps out the voice"). `false` = reviewing, door open: diagnosis
    /// cards surface. Default closed; a document opens to write. Running a
    /// pass, reaching for an anchor, or the rail opens it. The writer's own
    /// ctrl-m notes are NEVER hidden — the door quiets the editor, not the
    /// writer's marginalia. In-memory (per session), no stored mode.
    drafting: bool,
    /// The omnibox (DESIGN §2-omnibox, PLAN.md E1): one summoned-not-mounted
    /// top-centre field that finds (plain), runs commands (`>`) or jumps to
    /// headings (`@`). `palette_*` is its backing state across all modes.
    palette_input: Option<Entity<TextField>>,
    /// The strip's inline "Name this version" composer (§3c).
    strip_name_input: Option<Entity<TextField>>,
    /// `Some(timestamp)` while the composer RENAMES the writer-named version
    /// parked under the playhead (§3c): commit renames, an emptied commit
    /// demotes. `None` = the create mode.
    strip_name_target: Option<i64>,
    palette_selected: usize,
    /// The omni-list's scroll state (`render_omni`'s "omni-list" div),
    /// persisted across frames so it survives the per-frame rebuild. Mouse
    /// wheel scrolling drives it directly (GPUI's normal `track_scroll`
    /// wiring); keyboard navigation additionally nudges it via
    /// `omni_scroll_into_view` so the selected row can't wander past the
    /// visible window — a `scroll_to_item` request is a no-op when the row
    /// is already on-screen, so it never fights a manual wheel scroll.
    omni_scroll: ScrollHandle,
    /// Mirror of the palette query (debug_cursor has no `cx` to read the
    /// input entity); maintained by the palette's observe hook.
    palette_query: String,
    /// The selection the omnibar opened on (06 §1, critique S3/P13): the
    /// find preview walks `selected_range` across matches as you type, so
    /// Esc must walk it home — cancel restores this, Enter-executed jumps
    /// don't (travel was the point), and click-away doesn't either (the
    /// click placed a new caret on purpose).
    omni_return: Option<Range<usize>>,
    /// Per-command execution counts (DESIGN §3.3, hit-frequency
    /// ordering): loaded from disk at palette open, written through on
    /// every palette execution — the palette becomes *your* instrument.
    palette_freq: HashMap<String, u32>,
    /// In-titlebar document rename (PLAN.md E2).
    doc_rename_input: Option<Entity<TextField>>,
    /// A refused rename stays witnessed beside the still-open field.
    doc_rename_error: Option<&'static str>,
    /// The one modeless keyboard-reference window (impl/18, ctrl-?).
    keymap_window: Option<gpui::WindowHandle<crate::keymap_window::KeymapWindow>>,
    /// The one modeless colophon window, owned beside the keyboard map so
    /// palette dispatch stays in the editor window's action tree.
    about_window: Option<gpui::WindowHandle<crate::about::AboutWindow>>,
    /// The AI settings panel (DESIGN §2-ai, F4): form + async test +
    /// /models picker; saves write through toml_edit.
    ai_settings: Option<AiSettings>,
    /// Bumped on every panel-spawned request and on close, so a stale
    /// test/list response from a closed panel is dropped silently.
    ai_settings_generation: u64,
    /// Replace field (ctrl-h adds it under the omnibox query): Enter on it
    /// replaces the current match; the All button replaces every match (one
    /// undo). The current-match index is `palette_selected` (find mode).
    replace_input: Option<Entity<TextField>>,
    /// Replace All's result data, kept in the initiating omnibar until the
    /// query/replacement changes or the surface closes.
    replace_result: Option<String>,
    /// Rename-in-place for a history row: (entry index, composer).
    rename_input: Option<(usize, Entity<TextField>)>,
    /// Alt-text composer for an image block: (block index, composer).
    alt_input: Option<(usize, Entity<TextField>)>,
    /// The picture-selected state (inline-images §4/§5, plan R3) — staged
    /// exile IS this state reached through a door, not a second state.
    /// Always read through `image_sel_live` / `resolve_image_sel` (the
    /// revision guard lives there, nowhere else).
    image_sel: Option<ImageSel>,
    /// §5's freshness law (R5): the staging key ("backspace"/"delete")
    /// whose key-up has NOT yet been observed since the stage. While set,
    /// presses of that key are the staging press's own autorepeat and are
    /// refused — key autorepeat never crosses the stage. Cleared by the
    /// capture-phase key-up listener on the editor column; the platform's
    /// own repeat flag (`is_held`) is never trusted — it lies on X11.
    image_stage_hold: Option<&'static str>,
    /// §7's drag-over layer: while an external file drag is over the
    /// window, the gap between blocks nearest the pointer — (gap index,
    /// the insertion rule's doc-space y). Painted as the quiet rule ("it
    /// will land here", P6), gated on `cx.has_active_drag()` so a drag
    /// that Exited never leaves a stale rule; the LANDING law never reads
    /// this — the drop's own position aims it (§7: unconditional).
    drop_gap: Option<(usize, Pixels)>,
    /// The writer's caret/selection saved at composer-open (LAW 2 / C4 split
    /// exit): `(range, reversed)`. A keyboard commit or a dead-zone click-away
    /// restores it so the exit lands where thought left off; a click INTO the
    /// prose overrides it with the caret at the click point.
    composer_return: Option<(Range<usize>, bool)>,
    /// Self-baseline from the [voice] corpus (None until >=3 docs load).
    pub voice_baseline: Option<strop_core::voice::Baseline>,
    /// Narrow-window notes drawer (DESIGN §narrow-margin): below ~932px even
    /// a left-shifted column can't host the 248px lane, so the cards would
    /// vanish. Instead a top-right pill shows the count (never silent) and
    /// this toggles the drop-down panel that lists them.
    narrow_notes_open: bool,
    /// The editor button's dropdown (impl 04 §0): the subsystem's single home,
    /// glued flush under the titlebar control. A bool-toggled overlay, light-
    /// dismissed like the narrow-notes panel it borrows its anchoring from.
    editor_menu_open: bool,
    /// LAW 1 (papercuts-2026-07 §1): flank visibility is a DERIVED predicate
    /// (`flanks_visible`), never a mouse-up-only flag. These three facts feed it:
    ///
    /// `flank_risen` — the settle latch: true once a non-empty selection has sat
    /// still for one `FLANK_SETTLE_MS` beat (`arm_flank_settle`). Sticky: it
    /// gates only the FIRST rise, so once up the flanks track growth without
    /// re-gating; it drops only when the selection collapses to empty.
    flank_risen: bool,
    /// The LATCH: set by focus-/text-moving verbs (annotate, aside, exile) and by
    /// Escape/collapse; cleared ONLY when the selection genuinely CHANGES (an
    /// unchanged restored selection keeps it — no post-commit re-offer). Style
    /// toggles never set it, so the flanks stay up over a styled selection.
    flank_latched: bool,
    /// The pending settle beat: `Some(t)` while a fresh non-empty selection is
    /// waiting out its 250 ms. Only the timer whose captured `t` still matches
    /// flips `flank_risen`, so a later extension's beat supersedes a stale one.
    flank_settle: Option<Instant>,
    /// The selection range last seen by the flank logic — the change detector for
    /// the latch (a restore to the identical range is not a change).
    flank_sel: Range<usize>,
    /// The left flank's link argument-field (docs/impl/03-flanks.md §0.1,
    /// review B2 + findings 59/88): the URL editor opened from the grid's link
    /// cell. It CAPTURES the target CHAR range at open — never a re-read of
    /// `selected_range` at commit, which could have drifted (Link is
    /// non-expanding, `expands()` == false). While it is `Some` the field owns
    /// the flank and keyboard focus, so "typing dismisses" (an EDITOR-focus rule)
    /// can't fire over the URL; commit applies `doc.set_link`, an empty commit
    /// removes the link.
    link_input: Option<(Range<usize>, Entity<TextField>)>,
    /// Titlebar word count, recomputed on mutation — never per frame.
    word_count: usize,
    /// The excursion latch (08 §2; scopes-search 1): `Some((home_caret,
    /// home_scroll))` = the tail was entered by TRAVEL this excursion (the
    /// Scraps chip, ctrl-shift-o, or an omnibar find/@ jump landing below the
    /// seam), so Esc returns exactly home. `None` = a caret the writer walked
    /// in herself (scroll-and-click) — the pile is plain text, Esc inert.
    /// Home is captured at travel time. Clicks, selection, cuts and typing
    /// INSIDE the latched tail never clear it (the find→cut→Esc→paste dance
    /// stays whole); the caret entering the manuscript by the writer's own
    /// act ends the excursion (see `set_cursor`).
    excursion: Option<(usize, f32)>,
    /// Where the last pile visit stopped (session-scoped, outlives the
    /// latch): the chip's next press resumes here, so an iterated
    /// scrap-vs-passage hunt never restarts a 3,000-word pile. The first
    /// press of a session (None) lands at the seam. Cleared when the pile
    /// evaporates — the next seam is a new object.
    pile_end: Option<usize>,
    /// One-shot ring pulse of the Scraps chip on an arrival while the seam is
    /// off-screen (the destination receipt's chip half; XOR with the landed
    /// block flash by the chip-hiding law). reduce_motion swaps the ring for
    /// the 420ms ARRIVAL_FLASH background blink (luminance, not travel).
    chip_pulse: Option<Instant>,
    /// Bumps per pulse — keys the ring's element animation so each arrival
    /// gets a fresh run instead of resuming a stale clock.
    chip_pulse_seq: usize,
    /// The caret-block's provenance rest: (record id, when the caret came to
    /// rest inside that record). The one-liner shows after PROV_REST_DELAY
    /// and hides instantly on leave (surfaces-attention 5); a 150ms departing
    /// ghost carries the light out.
    prov_rest: Option<(u64, Instant)>,
    /// The provenance row visible on the last motion-diffed frame (its lane
    /// id) — an appear/disappear/anchor change is caret travel, and the lane
    /// SNAPS around it (never slides against the writer's own movement).
    lane_prov_last: Option<u64>,
    /// Whether the fixed recovery surface owned the top of the lane on the
    /// last motion-diffed frame. Its arrival/departure changes the lane floor;
    /// cards snap around that ownership hand-off so they never travel through
    /// the recovery surface while re-packing.
    lane_recovery_last: bool,
    /// The park receipt's origin ghost, `None` at rest (see `ParkGhost`).
    park_ghost: Option<(ParkGhost, Instant)>,
    /// The graveyard tail section (docs/impl/02-asides.md §4, Bug B): entries
    /// the writer clicked to expand out of their one-line receded form. The
    /// newest entry is always full; older ones recede until expanded. The old
    /// drop-up overlay + `graveyard_open` toggle are gone — the record now lives
    /// in the scroll flow at the document tail. Session-only.
    grave_expanded: Vec<u64>,
    /// The last caret byte offset while it was in the MANUSCRIPT — so Esc from
    /// a compost-rail caret returns exactly there (review B3; asides.md §2.1).
    last_manuscript_caret: usize,
    /// One-shot blink on a Scraps arrival (park / jot / orphan migration):
    /// the landed block's ARRIVAL_FLASH when the seam is on screen, and the
    /// footer chip's reduce_motion blink — one "something arrived over
    /// there" grammar with the graveyard's exile blink. `None` at rest.
    arrival_flash: Option<Instant>,
    /// One-shot blink of the graveyard bar on an exile (a fresh cut filed).
    grave_flash: Option<Instant>,
    /// One-shot pulse of the parked history banner's moment label (Bug B): an
    /// edit attempt while previewing the past does NOTHING to the text and
    /// flashes this instead — the mockup's `.pulseme.hot` (seltint, ~900ms
    /// fade-out). The read-only mode is visible and its refusal is legible
    /// (P2/P4). `None` at rest; the fade alpha is a pure function of elapsed.
    strip_pulse: Option<Instant>,
    /// Continuation waiting behind the exit law's real-present-frame beat.
    strip_departure: Option<(StripDeparture, Instant, i64)>,
    /// One-shot blink of a manuscript paragraph (the `originflash` idiom): the
    /// block containing this char offset tints briefly. Set by "show origin"
    /// (reveal where a cut came from) and by Put back (the passage returned).
    /// Painted LIVE (read in `paint`), so it clears on the next frame without a
    /// layout rebuild. `None` at rest.
    para_flash: Option<(usize, Instant)>,
    /// store_dirty was set at least once this session — a plain "did the writer
    /// touch this document" flag (the rig's `edits=` tag). Re-entry via the
    /// intent question was retired (impl 04 §1); this now only reports activity.
    session_had_edits: bool,
    /// Session word goal (DESIGN §4.2): (target, word_count at set time).
    /// Session-only — per-session progress, never lifetime totals.
    session_goal: Option<(usize, usize)>,
    /// The "Set Session Goal…" composer (bottom strip).
    goal_input: Option<Entity<TextField>>,
    /// Painted bounds of each footnote-zone row's text area (captured by a
    /// canvas child at paint time), so a click on the mirror maps to the
    /// same offset in the def line (DESIGN §2-footnotes, the Word
    /// notes-pane behavior).
    /// Written by the zone rows' bounds-capture canvas during prepaint.
    /// MUST be an Rc<RefCell>, not entity state: mutating the Editor
    /// entity from inside a draw pass (handle.update in a canvas closure)
    /// re-dirties the window mid-frame, and under Wayland's frame-callback
    /// scheduling that tore the renderer's per-frame sprite bookkeeping —
    /// the cross-surface glyph corruption of 2026-06-12.
    zone_row_bounds: std::rc::Rc<std::cell::RefCell<HashMap<usize, Bounds<Pixels>>>>,
    /// Measured margin-card heights, keyed by content hash (see
    /// `refresh_card_heights`). A diagnosis's content is immutable and a note's
    /// changes only at a composer commit, so a card's real shaped height is
    /// measured once at the lane width and cached — replacing the char-count
    /// estimate that under-sized tall cards and let them overlap. Read by
    /// `margin_cards`; refreshed in `render`, where the text system is in hand.
    card_heights: HashMap<u64, f32>,
    /// The actively-composed note's live height — its composer text changes
    /// every keystroke, so it can't ride the content-hash cache. Measured each
    /// frame in `refresh_card_heights`; `None` when no note is composing.
    active_card_height: Option<f32>,
    last_frame: Option<TextFrame>,
    /// The history strip (P1 — docs/impl/01-history-strip.md): the bottom
    /// seek-bar surface. `strip.open` gates its overlay; `strip.parked` drives
    /// the read-only preview + the Restore/Now controls. The immutable bake
    /// and the mutable scrub state live apart inside it (the stability law).
    strip: Strip,
    /// The strip's painted rail geometry (WINDOW coords), captured every paint
    /// so the scrub mouse handlers map a pointer x → working px → pos_ms
    /// against the SAME bounds the fabric drew — CSD-inset-safe without any
    /// re-derivation. `Rc<RefCell>`, never entity state: it is written from
    /// inside the draw pass (the 2026-06-12 corruption rule, like
    /// `zone_row_bounds`).
    strip_rail: std::rc::Rc<std::cell::RefCell<Option<StripGeom>>>,
    /// The Now chip's shaped label width — a constant per session, so it
    /// is measured once instead of on every open-strip render (review
    /// finding). Whoever localizes the label owns invalidating this.
    strip_now_w: std::cell::Cell<Option<f32>>,
    /// Painted date-control bounds and sitting targets, from strip prepaint.
    strip_date_hits: std::rc::Rc<std::cell::RefCell<Vec<StripDateHit>>>,
    /// Painted station label/tick targets, resolved before dates and lanes.
    strip_station_hits: std::rc::Rc<std::cell::RefCell<Vec<StripStationHit>>>,
    /// Plain wide-well datum hover bounds (never click targets).
    strip_well_hits: std::rc::Rc<std::cell::RefCell<Vec<StripWellHit>>>,
    /// Painted thread-segment targets (§1e: threads answer the hand).
    strip_thread_hits: std::rc::Rc<std::cell::RefCell<Vec<StripThreadHit>>>,
    strip_hover_thread: Option<u64>,
    past_card_focus: Option<(u64, Instant)>,
    /// Rig witness: "Now" stamps the parked margin actually BUILT this
    /// render — counted at the element, not recomputed from the model, so
    /// deleting the stamp fails the gate while the skeleton flag survives.
    past_stamps: std::cell::Cell<usize>,
    /// One-shot: reveal this PREVIEW byte once the parked layout exists.
    /// Computing a y against `last_frame` at click time reads the PREVIOUS
    /// moment's geometry — the reveal must wait for its own frame.
    strip_reveal_byte: Option<usize>,
    /// Did the current lane gesture actually DRAG? A click reveals the
    /// moment's edit site (§3a); a drag never yanks the eye — the writer
    /// parked it on a passage to watch it change.
    strip_drag_moved: bool,
    /// Window-space origin of a rail gesture. Motion under 3px remains a
    /// click; in particular, releasing a scrub over the desk must not turn
    /// the desk's discrete return gesture into a drag exit.
    strip_drag_origin: Option<Point<Pixels>>,
    /// The cold read (impl 05 Wave B): the writer-invoked, read-only, paged
    /// takeover — the reading room. `Some` while the room is up; beside
    /// `history_preview` per the state-on-Editor + render-switch precedent.
    cold_read: Option<ColdRead>,
    /// The book page's painted bounds (WINDOW coords), captured every
    /// prepaint so the flip/selection mouse handlers map pointer positions
    /// against the SAME bounds the page drew — CSD-inset-safe. `Rc<RefCell>`,
    /// never entity state (the 2026-06-12 rule, like `zone_row_bounds`).
    cr_page_bounds: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
}

/// 1234 -> "1,234" for the titlebar count.
fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Wall clock in unix seconds (matching checkpoints and card raise-times).
fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Whitespace-delimited word count over text chunks (rope chunks may split
/// mid-word, so track the in-word state across them).
fn count_words<'a>(chunks: impl Iterator<Item = &'a str>) -> usize {
    let mut words = 0;
    let mut in_word = false;
    for chunk in chunks {
        for c in chunk.chars() {
            if c.is_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
        }
    }
    words
}

/// STROP_TEST_STILL (the visual rig, scripts/wflip.sh): freeze every clock so
/// captures byte-compare across runs. Read ONCE into a static (V13b) — the env
/// var can't change mid-process, so the per-card, per-frame `env::var` lookups
/// this replaces were pure overhead.
fn test_still() -> bool {
    static STILL: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("STROP_TEST_STILL").is_some());
    *STILL
}

impl Editor {
    pub fn new(cx: &mut Context<Self>, text: &str, spans: SpanSet, blocks: BlockMap) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            flank_focus_handle: cx.focus_handle(),
            flank_focused: false,
            flank_focus_cell: 0,
            quit_focus: cx.focus_handle(),
            word_count: count_words([text].into_iter()),
            doc: Document::new(text, spans, blocks),
            caret_attrs: Vec::new(),
            selected_range: 0..0,
            selection_reversed: false,
            cursor_affinity_down: false,
            goal_x: None,
            marked_range: None,
            is_selecting: false,
            select_granularity: SelectGranularity::Char,
            selection_origin: None,
            scroll_top: px(0.),
            autoscroll_request: false,
            drag_point: None,
            autoscroll_active: false,
            space_drag_offset: None,
            space_hover: false,
            space_hover_mark: None,
            space_readout_fade: None,
            space_readout_seq: 0,
            cursor_visible: true,
            last_input: Instant::now(),
            store: None,
            pending_birth: None,
            store_dirty: false,
            save_worker: None,
            save_revision: SaveRevision(0),
            latest_save: LatestSave::default(),
            save_retry_at: None,
            save_retry_delay: Duration::from_secs(1),
            save_error: None,
            quit_guard: QuitGuard::Idle,
            file_changed: false,
            file_news: None,
            retitle: false,
            file_released: false,
            instance: None,
            last_export: None,
            quit_veil: false,
            history_view: None,
            history_preview: None,
            compare_preview: None,
            compare_show_b: false,
            compare_active_b: false,
            compare_scroll_a: ScrollHandle::new(),
            compare_scroll_b: ScrollHandle::new(),
            compare_alignment: std::rc::Rc::new(std::cell::RefCell::new(None)),
            compare_hover_mark: None,
            compare_selection: None,
            history_backfill_running: false,
            dirty_since_checkpoint: false,
            image_assets: HashMap::new(),
            config: Config::default(),
            focus: CardFocus::Idle,
            ai_status: None,
            ai_empty_result: None,
            ai_language_cache: None,
            pending_pass: None,
            deferred_pass: None,
            last_text_edit: None,
            appearing: std::collections::HashSet::new(),
            departing: Vec::new(),
            moving: std::collections::HashMap::new(),
            lane_tops: std::collections::HashMap::new(),
            lane_scroll: 0.,
            lane_viewport: (0., 0.),
            moves_started: 0,
            // Door closed by default: every document opens to write, not to
            // be judged (protects re-entry — the warm-up re-read that slides
            // into line-editing). The tutorial opens it (main.rs); so does a
            // pass.
            drafting: true,
            ai_generation: 0,
            ai_worker_active: false,
            queued_ai_pass: None,
            diagnosis_pass: 0,
            // Never read before the first pass sets it (Retry only exists after
            // a pass ran); a plain line diagnosis is the sensible default.
            last_pass: PassKind::Diagnostic("line".to_owned()),
            palette_input: None,
            strip_name_input: None,
            strip_name_target: None,
            palette_selected: 0,
            omni_scroll: ScrollHandle::new(),
            palette_query: String::new(),
            omni_return: None,
            palette_freq: HashMap::new(),
            doc_rename_input: None,
            doc_rename_error: None,
            keymap_window: None,
            about_window: None,
            ai_settings: None,
            ai_settings_generation: 0,
            replace_input: None,
            replace_result: None,
            rename_input: None,
            alt_input: None,
            image_sel: None,
            image_stage_hold: None,
            drop_gap: None,
            composer_return: None,
            voice_baseline: None,
            card_heights: HashMap::new(),
            active_card_height: None,
            narrow_notes_open: false,
            editor_menu_open: false,
            flank_risen: false,
            flank_latched: false,
            flank_settle: None,
            flank_sel: 0..0,
            link_input: None,
            excursion: None,
            pile_end: None,
            chip_pulse: None,
            chip_pulse_seq: 0,
            prov_rest: None,
            lane_prov_last: None,
            lane_recovery_last: false,
            park_ghost: None,
            grave_expanded: Vec::new(),
            last_manuscript_caret: 0,
            arrival_flash: None,
            grave_flash: None,
            strip_pulse: None,
            strip_departure: None,
            para_flash: None,
            session_had_edits: false,
            session_goal: None,
            goal_input: None,
            zone_row_bounds: std::rc::Rc::default(),
            last_frame: None,
            strip: Strip::default(),
            strip_rail: std::rc::Rc::default(),
            strip_now_w: std::cell::Cell::new(None),
            strip_date_hits: std::rc::Rc::default(),
            strip_station_hits: std::rc::Rc::default(),
            strip_well_hits: std::rc::Rc::default(),
            strip_thread_hits: std::rc::Rc::default(),
            strip_hover_thread: None,
            past_card_focus: None,
            past_stamps: std::cell::Cell::new(0),
            strip_reveal_byte: None,
            strip_drag_moved: false,
            strip_drag_origin: None,
            cold_read: None,
            cr_page_bounds: std::rc::Rc::default(),
        }
    }

    /// Fan buffer changes out to every offset-tracking consumer (formatting
    /// spans, durable store). Must run after every mutation.
    /// Words in the MANUSCRIPT only — the compost rail is excluded (asides.md
    /// §1: "the accounting does not bleed"). Slicing by char range avoids
    /// cloning the text; `manuscript_char_range` is the whole doc when there is
    /// no rail.
    fn manuscript_word_count(&self) -> usize {
        count_words(self.doc.rope().slice(self.doc.manuscript_char_range()).chunks())
    }

    /// Words in the Scraps pile — the seam row's live count, the footer
    /// chip's count, and the caret-scoped count control ("scraps · N").
    /// 0 with no seam (and for a textless pile held by the retype guard).
    fn scraps_word_count(&self) -> usize {
        match self.doc.scraps_char_range() {
            Some(r) => count_words(self.doc.rope().slice(r).chunks()),
            None => 0,
        }
    }

    fn sync_mutations(&mut self) {
        let ops = self.doc.take_ops();
        if ops.is_empty() {
            return;
        }
        // Real buffer ops only — this stamp is what tells a live typing burst
        // from a lull (deferred_pass), so caret moves must never touch it.
        self.last_text_edit = Some(Instant::now());
        self.word_count = self.manuscript_word_count();
        // Lazy birth ends HERE, before the mirror: these ops are positioned
        // against the imported text, so the seed must land under them first
        // (applying an op at char N to an unseeded empty doc would panic).
        self.materialize_store();
        // Apply to the store before releasing the borrow, so the dirty-flag
        // chokepoint (mark_dirty) can take &mut self.
        match &self.store {
            Some(store) => store.apply(&ops),
            None => return,
        }
        self.mark_dirty();
        self.dirty_since_checkpoint = true;
        self.session_had_edits = true;
    }

    /// Load the [voice] corpus and build the self-baseline. Synchronous —
    /// essays are small; runs once at startup.
    pub fn load_voice_corpus(&mut self) {
        if self.config.voice.corpus.is_empty() {
            return;
        }
        let mut texts: Vec<String> = Vec::new();
        for pattern in &self.config.voice.corpus {
            let expanded = if let Some(rest) = pattern.strip_prefix("~/") {
                crate::paths::home_dir().join(rest).to_string_lossy().into_owned()
            } else {
                pattern.clone()
            };
            let Ok(paths) = glob::glob(&expanded) else {
                eprintln!("strop: bad corpus glob: {pattern}");
                continue;
            };
            for path in paths.flatten() {
                let text = match path.extension().and_then(|e| e.to_str()) {
                    Some("md") => std::fs::read_to_string(&path)
                        .ok()
                        .map(|md| strop_core::markdown::from_markdown(&md).0),
                    Some("strop") => Store::open_with_backup_destination(
                        &path,
                        Some(&crate::paths::migration_backups_dir()),
                    )
                        .ok()
                        .and_then(|(_, loaded)| loaded.map(|l| l.text)),
                    _ => std::fs::read_to_string(&path).ok(),
                };
                if let Some(text) = text
                    && text.split_whitespace().count() >= 200
                {
                    texts.push(text);
                }
            }
        }
        let lang = match self.config.language {
            Language::Ru => typograph::Lang::Ru,
            Language::En => typograph::Lang::En,
            Language::Auto => typograph::detect_lang(texts.join(" ").chars().take(4000)),
        };
        let n = texts.len();
        self.voice_baseline = strop_core::voice::baseline(&texts, lang);
        if self.voice_baseline.is_some() {
            eprintln!("strop: voice baseline from {n} corpus texts");
        } else if n > 0 {
            eprintln!("strop: voice corpus has {n} usable texts; need 3+");
        }
    }

    /// Restore persisted cross-session undo/redo.
    pub fn restore_history(&mut self, history: strop_core::document::History) {
        self.doc.import_history(history);
    }

    pub fn restore_annotations(&mut self, annotations: Annotations) {
        // The pass counter is transient but pass_id values persist on cards:
        // without re-seeding, a new session's pass 1 would collide with a
        // loaded card's pass_id and rest the wrong cards behind the rail.
        let max_pass = annotations.notes().iter().map(|n| n.pass_id).max();
        self.diagnosis_pass = self.diagnosis_pass.max(max_pass.unwrap_or(0));
        self.doc.set_notes(annotations);
    }

    /// Install the persisted edit-run journal at load.
    pub fn restore_journal(&mut self, journal: strop_core::journal::Journal) {
        self.doc.set_journal(journal);
    }

    /// Install the persisted provenance records at load.
    pub fn restore_provenance(&mut self, provenance: strop_core::document::Provenance) {
        self.doc.set_provenance(provenance);
    }

    /// Wire click-away-commits for a single-line field: the instant it loses
    /// focus, emit `Commit` so the field's own subscriber saves and tears it
    /// down — it becomes a label immediately, not at some later stray click
    /// (the low-latency rule; matches the doc-rename field). `still` re-fetches
    /// the live field, so a blur that races an Enter/Escape (already gone) is a
    /// no-op. NOT for end-session, whose Commit quits — blur there must not.
    fn commit_field_on_blur(
        &self,
        input: &Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
        still: impl Fn(&Editor) -> Option<Entity<TextField>> + 'static,
    ) {
        let handle = input.read(cx).focus_handle.clone();
        let weak = cx.entity().downgrade();
        // LAW 2 / D2: a bare focus-out is not a departure. A GENERATION counter
        // (V7b) — bumped by every focus-out AND every focus-in — supersedes the
        // old shared AtomicBool: each blur captures its own generation and its
        // timer commits only if the count is still current. A keyboard-layout
        // switch or alt-tab that returns focus bumps the count (focus-in), so
        // the pending commit is stale; and a blur/focus/blur BOUNCE can no
        // longer let the first blur's timer commit on the second blur's behalf
        // before that blur's own grace has elapsed (the AtomicBool did).
        let generation = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        {
            let generation = generation.clone();
            window
                .on_focus_in(&handle, cx, move |_window, _cx| {
                    generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                })
                .detach();
        }
        let still = std::rc::Rc::new(still);
        window
            .on_focus_out(&handle, cx, move |_, window, cx| {
                let Some(editor) = weak.upgrade() else { return };
                let my_gen = generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let generation = generation.clone();
                let still = still.clone();
                let weak = editor.downgrade();
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(FIELD_BLUR_GRACE_MS))
                            .await;
                        cx.update(|window, app| {
                            if generation.load(std::sync::atomic::Ordering::Relaxed) != my_gen
                                || !window.is_window_active()
                            {
                                return; // superseded, or app deactivation — not a departure
                            }
                            let Some(editor) = weak.upgrade() else { return };
                            editor.update_checked(app, |editor, cx| {
                                if let Some(field) = still(editor) {
                                    let text = field.read(cx).content.clone();
                                    field.update_checked(cx, |_, fcx| {
                                        fcx.emit(TextFieldEvent::Commit(text))
                                    });
                                }
                            });
                        })
                        .ok();
                    })
                    .detach();
            })
            .detach();
    }

    /// Commit every open single-line transient field on a writer GESTURE (LAW 2:
    /// a click resolves the field family at once, not on the delayed blur). Each
    /// field's own Commit subscription closes it — the durable write rides that
    /// path. A no-op when nothing is open.
    pub(crate) fn commit_transient_fields_on_gesture(&mut self, cx: &mut Context<Self>) {
        let fields = [
            self.doc_rename_input.clone(),
            self.goal_input.clone(),
            self.rename_input.as_ref().map(|(_, f)| f.clone()),
            self.alt_input.as_ref().map(|(_, f)| f.clone()),
        ];
        for field in fields.into_iter().flatten() {
            let text = field.read(cx).content.clone();
            field.update_checked(cx, |_, fcx| fcx.emit(TextFieldEvent::Commit(text)));
        }
    }

    /// Quit is the one resolution boundary broader than writer gestures: every
    /// durable transient field must reach the document before `save_now`.
    pub(crate) fn commit_transient_fields_on_quit(&mut self, cx: &mut Context<Self>) {
        self.commit_transient_fields_on_gesture(cx);
        if let Some(field) = self.link_input.as_ref().map(|(_, field)| field.clone()) {
            let text = field.read(cx).content.clone();
            field.update_checked(cx, |_, fcx| fcx.emit(TextFieldEvent::Commit(text)));
        }
        self.cr_commit_input_inner(cx);
    }

    /// The single selection-change hook feeding LAW 1 (called from the caret
    /// funnels `set_cursor`/`extend_cursor` and the other genuine selection
    /// verbs). Clears the latch on a real change, drops the flanks when the
    /// selection collapses, and arms the settle beat for a fresh non-empty
    /// selection — while a risen flank tracks growth untouched.
    fn on_selection_moved(&mut self, cx: &mut Context<Self>) {
        if self.selected_range == self.flank_sel {
            return; // a restored/identical selection keeps the latch (LAW 1)
        }
        // A selection move leaves the ctrl-. flank navigation (the cells no
        // longer describe the same extent); focus returns to the prose naturally.
        self.flank_focused = false;
        self.flank_sel = self.selected_range.clone();
        self.flank_latched = false; // a genuine selection change clears the latch
        if self.selected_range.is_empty() {
            // Collapse lowers the flanks as a consequence (they are never their
            // own layer) — the empty selection alone suffices for the predicate.
            self.flank_risen = false;
            self.flank_settle = None;
            return;
        }
        if self.flank_risen {
            return; // growth: stay up, never re-gate mid-extension (no strobe)
        }
        // A mouse DRAG extends the selection on every mousemove — arming here
        // would spawn a settle timer per move (V8b). Mouse-up re-arms once the
        // drag settles; only keyboard selections (is_selecting == false) arm here.
        if !self.is_selecting {
            self.arm_flank_settle(cx);
        }
    }

    /// Start the cursor-blink heartbeat. GNOME-style: solid while typing,
    /// blinking when idle, solid again (and quiet — no repaints) after 10s.
    ///
    /// STROP_TEST_STILL (the visual harness, scripts/wflip.sh) suppresses
    /// the heartbeat entirely: captures are byte-compared, and a blinking
    /// cursor is nondeterminism. `cursor_visible` starts true and nothing
    /// ever toggles it, so the caret stays solid in every frame.
    pub fn start_blink(&self, cx: &mut Context<Self>) {
        if test_still() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let alive = this.update(cx, |editor: &mut Editor, cx| {
                    let idle = editor.last_input.elapsed();
                    let visible = if idle < Duration::from_millis(530)
                        || idle > Duration::from_secs(10)
                    {
                        true
                    } else {
                        !editor.cursor_visible
                    };
                    if visible != editor.cursor_visible {
                        editor.cursor_visible = visible;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Any cursor-affecting input: reset blink and schedule scroll-to-cursor.
    fn bump_activity(&mut self) {
        self.last_input = Instant::now();
        self.cursor_visible = true;
        self.autoscroll_request = true;
    }

    // -- Actions -------------------------------------------------------------

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        // The picture walls come first (inline-images §5): complete a staged
        // exile, stage at a door, refuse at a wall — before the legacy
        // strip-the-kind arm below can drain an Image kind (§0's bug).
        if self.image_delete_gate("backspace", false, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            // The boundary line is removed only via the aside machinery:
            // backspace at manuscript start is a no-op, like backspace at 0.
            if self.at_manuscript_start(self.cursor_offset()) {
                return;
            }
            // At the start of a styled block, the first backspace strips
            // the block kind instead of merging (Notion/Docs convention).
            let cursor = self.cursor_offset();
            let (par_start, _) = self.paragraph_bounds(cursor);
            if cursor == par_start {
                let block = self.doc.block_of_byte(cursor);
                if *self.doc.blocks().kind(block) != BlockKind::Paragraph {
                    self.doc.set_block_kind(block, BlockKind::Paragraph);
                    self.mark_dirty();
                    self.bump_activity();
                    cx.notify();
                    return;
                }
            }
            let prev = self.previous_boundary(cursor);
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
        self.migrate_orphaned_writer_notes(window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        // The picture walls (inline-images §5): see backspace.
        if self.image_delete_gate("delete", true, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            // Forward-delete at the compost tail must not merge the boundary.
            if self.at_compost_tail(self.cursor_offset())
                || self.at_separator_start(self.cursor_offset())
            {
                return;
            }
            let next = self.next_boundary(self.cursor_offset());
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
        self.migrate_orphaned_writer_notes(window, cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        // The picture walls (§5) — the word form shares the doors: the word
        // boundary only crosses a block edge from the edge itself, exactly
        // where the gate stands.
        if self.image_delete_gate("backspace", false, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            if self.at_manuscript_start(self.cursor_offset()) {
                return;
            }
            let cursor = self.cursor_offset();
            let block = self.doc.block_of_byte(cursor);
            let (par_start, _) = self.paragraph_bounds(cursor);
            let prev = image_word_left_boundary(
                self.doc.blocks().kinds(),
                block,
                par_start,
                self.previous_word_boundary(cursor),
            );
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
        self.migrate_orphaned_writer_notes(window, cx);
    }

    fn delete_word_right(
        &mut self,
        _: &DeleteWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        // The picture walls (§5) — see delete_word_left.
        if self.image_delete_gate("delete", true, cx) {
            return;
        }
        if self.selected_range.is_empty() {
            if self.at_compost_tail(self.cursor_offset())
                || self.at_separator_start(self.cursor_offset())
            {
                return;
            }
            let next = self.next_word_boundary(self.cursor_offset());
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
        self.migrate_orphaned_writer_notes(window, cx);
    }

    /// DESIGN §0.6 law 2: Esc dismisses exactly the TOPMOST layer, one per
    /// press, regardless of where keyboard focus sits. This is the Editor-
    /// context half; a focused field's own Esc goes through FieldCancel,
    /// which closes the same layer. Order: AI settings → palette →
    /// shortcuts → selection popover → find/replace → history takeover.
    fn escape_mode(&mut self, _: &EscapeMode, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.quit_guard, QuitGuard::Failed(_)) {
            self.cancel_quit(window, cx);
            return;
        }
        // The cold read's belt for focus loss (F4): its own key context owns
        // Esc while focused; this branch catches an Esc that reached the
        // editor context while the takeover is somehow up.
        if self.cold_read.is_some() {
            self.cr_escape_impl(window, cx);
            return;
        }
        if self.ai_settings.is_some() {
            self.close_ai_settings(window, cx);
            return;
        }
        if self.palette_input.is_some() {
            // The known bug: palette open + focus on the editor + Esc
            // previously fell through to the (empty) fallback.
            self.close_palette(window, cx);
            return;
        }
        if self.editor_menu_open {
            self.editor_menu_open = false;
            cx.notify();
            return;
        }
        // The link argument-field is the innermost flank layer (finding 59's
        // two-level Esc): its own FieldCancel handles Esc while it holds focus;
        // this covers the edge case where the editor has focus with a field open.
        if self.link_input.is_some() {
            self.cancel_link(window, cx);
            return;
        }
        // A selected picture is its own dismissable layer (inline-images
        // §4/§5 decay): Esc deselects and returns the caret exactly whence
        // the state was entered — the door caret when keyboard-born, the
        // caption start when click-born. The parked `selected_range` IS
        // that caret (enter_image_sel), so dropping the state reveals it;
        // cancellation relocating the locus is itself harm.
        if self.resolve_image_sel().is_some() {
            self.decay_image_sel();
            self.bump_activity(); // the caret returns: blink solid, scroll to it
            cx.notify();
            return;
        }
        // The travel-home and history/strip layers run BEFORE the
        // collapse-selection fallback (finding 5): a find/@/chip jump often
        // leaves the matched text SELECTED under a latched excursion, and the
        // documented contract ("Esc closes find, Esc travels home", ~4947) must
        // cost two presses, not three. Field-cancel still comes first (spec §1
        // A1 — the field layers above already returned).
        //
        // Esc-home ends a LATCHED excursion (08 §2; scopes-search 1): only a
        // tail entered by travel — chip, ctrl-shift-o, a find/@ jump — travels
        // back; a caret the writer walked in herself (scroll-and-click) makes
        // the pile plain text and Esc falls through. Both caret and scroll
        // return to their travel-time values; `pile_end` is written by the
        // pile-leaving transition in `set_cursor`, so the next chip press
        // resumes exactly here.
        if self.caret_in_scraps() && let Some((home, home_scroll)) = self.excursion {
            let target = home.min(self.doc.len_bytes());
            self.move_to(target, cx);
            // Force-drop the latch even when "home" itself sits in the pile
            // (a find opened from a pile caret): the excursion is over either
            // way, and Esc must fall through on the next press.
            self.excursion = None;
            self.scroll_top = px(home_scroll);
            self.autoscroll_request = false;
            cx.notify();
            return;
        }
        // (No second palette check here: the one at the top of this fn already
        // returned — the duplicate was unreachable, extraction audit #24.)
        // The strip: parked → return to now (drop the preview); already at now →
        // close it (spec §2 / review mid — restores the app-wide Esc-closes rule).
        if self.strip.open {
            if self.strip.parked {
                if self.strip.pin_ms.is_some() {
                    self.strip_done_comparing(cx);
                } else {
                    self.strip_return_to_now(cx);
                }
            } else {
                self.close_strip(cx);
            }
            return;
        }
        if self.history_view.is_some() {
            self.exit_history(cx);
            return;
        }
        let glanced = self.focus.active_id().is_some_and(|id| {
            self.doc.notes().get(id).is_some_and(|n| n.kind == NoteKind::Diagnosis)
        });
        match door_escape_step(self.drafting, glanced, self.resting_diagnoses() > 0) {
            DoorEscape::Glance => {
                self.focus = CardFocus::Idle;
                cx.notify();
                return;
            }
            DoorEscape::Fan => {
                self.toggle_door(cx);
                return;
            }
            DoorEscape::None => {}
        }
        // The flanks are NEVER their own Escape layer (LAW 1): with nothing
        // bigger to dismiss, Escape collapses a live selection to a caret, which
        // lowers the flanks as a consequence. Latch so a restore can't re-raise
        // them. Last, so a match-selection never shadows travel-home above.
        if !self.selected_range.is_empty() {
            let caret = self.cursor_offset();
            self.set_cursor(caret, self.cursor_affinity_down, cx);
            self.flank_latched = true;
        }
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_view.is_some() {
            self.restore_selected(cx);
            return;
        }
        // §4: Enter on a selected picture makes room on the side the
        // insertion point faces — a selected object faces past itself, so
        // a fresh paragraph opens BELOW and takes the caret; the picture
        // stays (Enter makes room, a key that makes room must not destroy
        // furniture — §12). The split runs at the caption's end, so the
        // model's split law births the tail a Paragraph on its own (R6).
        // (image_sel_live is None under every read-only takeover, so this
        // arm cannot fire where edits are refused.)
        if let Some(sel) = self.resolve_image_sel() {
            self.decay_image_sel();
            let (_, end) = self.image_block_bounds(sel.block);
            self.doc.edit_bytes(end..end, "\n");
            let caret = end + 1;
            self.selected_range = caret..caret;
            self.selection_reversed = false;
            self.cursor_affinity_down = false;
            self.goal_x = None;
            self.marked_range = None;
            self.caret_attrs.clear();
            self.sync_mutations();
            self.bump_activity();
            cx.notify();
            return;
        }
        // §6: Enter at the start of a NON-EMPTY caption opens room ABOVE —
        // picture and caption stay together, the caret stays at the caption
        // start (a caret at text start faces before it; without this the
        // split law would strand the caption below a captionless picture).
        // Mid/end/empty fall through to the ordinary split below, where the
        // model's split law makes the tail a Paragraph (R6: no kind stamps;
        // the empty-caption collision resolves to below — §6).
        let cursor = self.cursor_offset();
        // Plain read-only checks, not cr_guard: this branch edits the
        // document directly, but a refused Enter must pulse exactly once —
        // the fallthrough's apply_replace owns that refusal.
        if self.cold_read.is_none()
            && !self.strip.is_parked()
            && self.selected_range.is_empty()
        {
            let block = self.doc.block_of_byte(cursor.min(self.doc.len_bytes()));
            if let BlockKind::Image { src, alt } = self.doc.blocks().kind(block).clone() {
                let (par_start, par_end) = self.paragraph_bounds(cursor);
                if caption_enter_opens_above(cursor == par_start, par_start == par_end) {
                    if par_start > 0 {
                        // Split the block ABOVE at its end: the flowing
                        // split law births the fresh line between prose and
                        // picture; the image block is never the split
                        // source, so nothing here can clone it (§2). The
                        // fragment clones its source's kind (flowing law) —
                        // demote non-paragraph residue in the same tx, the
                        // Enter-at-heading-end convention.
                        let above = previous_line_end_in(&self.doc, par_start);
                        self.doc.edit_bytes(above..above, "\n");
                        if *self.doc.blocks().kind(block) != BlockKind::Paragraph {
                            self.doc
                                .set_block_kind_in_current_tx(block, BlockKind::Paragraph);
                        }
                    } else {
                        // Document-leading image: the split source IS the
                        // image block, whose FIRST fragment keeps the
                        // furniture kind (§2) — pointing the wrong way for
                        // room-above. Correct both fragments inside the same
                        // transaction (one undo restores everything): the
                        // deliberate, narrow exception to R6's no-stamping,
                        // where the model's law cannot express "room above
                        // at the document's head".
                        self.doc.edit_bytes(0..0, "\n");
                        self.doc
                            .set_block_kind_in_current_tx(0, BlockKind::Paragraph);
                        self.doc
                            .set_block_kind_in_current_tx(1, BlockKind::Image { src, alt });
                    }
                    let caret = par_start + 1; // the caption start, shifted past the fresh line
                    self.selected_range = caret..caret;
                    self.selection_reversed = false;
                    self.cursor_affinity_down = false;
                    self.goal_x = None;
                    self.marked_range = None;
                    self.caret_attrs.clear();
                    self.sync_mutations();
                    self.bump_activity();
                    cx.notify();
                    return;
                }
            }
        }
        // Enter at the end of a heading/divider starts a paragraph, not
        // another heading (the split otherwise inherits the block kind).
        let cursor = self.cursor_offset();
        let (_, par_end) = self.paragraph_bounds(cursor);
        let block = self.doc.block_of_byte(cursor.min(self.doc.len_bytes()));
        let demote = self.selected_range.is_empty()
            && cursor == par_end
            && matches!(
                self.doc.blocks().kind(block),
                BlockKind::Heading(_) | BlockKind::Divider
            );
        // Inline momentum dies at the paragraph seam (papercuts §A2): a new
        // paragraph starts with clean inline state, exactly as it starts with a
        // clean block kind. The span-side seam (SpanSet stops right-edge
        // expansion across a newline) covers marks the caret sits at the edge
        // of; clearing the sticky caret arm here means the freshly opened
        // paragraph is not still-armed. But `replace_text_in_range` may REFUSE
        // the edit (cold read, parked past): clear only AFTER the seam actually
        // opened (V5a), gauged by the revision bump — a refused Enter keeps the
        // writer's unspent arm intact.
        let rev = self.doc.revision();
        self.replace_text_in_range(None, "\n", window, cx);
        if self.doc.revision() == rev {
            return; // the edit was refused — arm and block kind untouched
        }
        self.caret_attrs.clear();
        if demote {
            let new_block = self.doc.block_of_byte(self.cursor_offset());
            self.doc
                .set_block_kind_in_current_tx(new_block, BlockKind::Paragraph);
            cx.notify();
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        if let Some(cursor_char) = self.doc.undo() {
            if let Some(cursor_char) = cursor_char {
                let cursor = self.doc.char_to_byte(cursor_char);
                self.selected_range = cursor..cursor;
            }
            self.selection_reversed = false;
            self.cursor_affinity_down = false;
            self.goal_x = None;
            self.marked_range = None;
            self.caret_attrs.clear();
            self.sync_mutations();
            self.bump_activity();
            cx.notify();
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        if let Some(cursor_char) = self.doc.redo() {
            if let Some(cursor_char) = cursor_char {
                let cursor = self.doc.char_to_byte(cursor_char);
                self.selected_range = cursor..cursor;
            }
            self.selection_reversed = false;
            self.cursor_affinity_down = false;
            self.goal_x = None;
            self.marked_range = None;
            self.caret_attrs.clear();
            self.sync_mutations();
            self.bump_activity();
            cx.notify();
        }
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.doc.byte_to_utf16(range.start)..self.doc.byte_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.doc.utf16_to_byte(range.start)..self.doc.utf16_to_byte(range.end)
    }

    /// Core text replacement; optionally runs the typograph on the result.
    fn apply_replace(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        typograph: bool,
        machine: bool,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        // §4: typing never destroys furniture. A printable key on a selected
        // picture deselects INTO text first — keyboard-born restores the
        // door caret; click-born puts the caret at the caption's END (the
        // captioning gesture: click the picture, type the caption) — and
        // the insert then proceeds as ordinary typing at that caret. The
        // replace-on-type contract survives only for range selections (P7),
        // which never coexist with ImageSel (entering collapsed them).
        if !new_text.is_empty()
            && let Some(sel) = self.resolve_image_sel()
        {
            let caret = sel
                .door_caret
                .unwrap_or_else(|| self.image_block_bounds(sel.block).1);
            self.decay_image_sel();
            self.selected_range = caret..caret;
            self.selection_reversed = false;
        }
        // Typing replaces the selection with a caret; the empty selection alone
        // lowers the flanks (LAW 1's predicate), so no explicit dismissal here.
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        // A seam-spanning selection (legalized by seam-mechanics 2): ONE
        // transaction, TWO edits — above and below the separator, the seam
        // between the remnants, the replacement landing manuscript-side.
        // A spanning REMOVAL files up to two region-honest graveyard
        // entries, threshold per side (graveyard-interplay 6) — type-over
        // included (§4's amendment); only the IME commit, which replaces
        // its own preedit and never manuscript, files nothing. Only the
        // tail era has live spanning input (top-era docs migrate at open;
        // the past is preview-only).
        if !range.is_empty()
            && matches!(
                self.doc.boundary(),
                Some((strop_core::document::BoundaryEra::Tail, _))
            )
            && self.selection_spans_seam(&range)
        {
            let m = self.doc.manuscript_char_range();
            let s = self.doc.scraps_char_range().unwrap_or(m.clone());
            let m_end = self.doc.char_to_byte(m.end);
            let s_start = self.doc.char_to_byte(s.start);
            let above = range.start.min(m_end)..m_end.min(range.end).max(range.start.min(m_end));
            let below = s_start.max(range.start)..range.end.max(s_start.max(range.start));
            let quote = self.origin_quote_before(above.start);
            let caret_char = self.doc.delete_spanning_seam(
                above,
                below,
                new_text,
                self.marked_range.is_none(),
                AUTO_CUT_MIN_CHARS,
                quote,
                now_unix(),
            );
            let caret = self
                .doc
                .char_to_byte(caret_char.min(self.doc.rope().len_chars()))
                + new_text.len();
            let caret = caret.min(self.doc.len_bytes());
            self.selected_range = caret..caret;
            self.selection_reversed = false;
            self.marked_range = None;
            // Re-arm the settle gate (finding 8 / LAW 1): this collapse bypasses
            // the caret funnel, so the next selection must wait its full beat.
            self.flank_risen = false;
            self.flank_settle = None;
            self.sync_mutations();
            self.bump_activity();
            cx.notify();
            // Collapsed anchors inside either fragment reconcile exactly as
            // any structural removal's do (Bug C).
            self.reconcile_dead_anchors(cx);
            return;
        }

        // The auto-cut trigger (docs/impl/02-asides.md §4): a SINGLE
        // selection-removal op ≥ AUTO_CUT_MIN_CHARS files itself in the
        // graveyard — with or without replacement text ("anything big that
        // leaves in one stroke, survives"), on either side of the seam (one
        // capture law, graveyard-interplay 5). A backspace run is many
        // one-char ops, none reaching the threshold (H24 + H43); an IME
        // commit only replaces its own preedit, never manuscript, so a live
        // marked range exempts the op; typograph substitutions are tiny
        // direct edits that never pass through here. See
        // `auto_cut_qualifies` for the pure predicate.
        let auto_cut = !range.is_empty() && self.marked_range.is_none() && {
            let start_char = self.doc.rope().byte_to_char(range.start);
            let end_char = self.doc.rope().byte_to_char(range.end);
            auto_cut_qualifies(end_char - start_char)
        };
        if auto_cut && new_text.is_empty() {
            // The auto path never collapses the seam itself: the caret
            // ends inside the emptied pile, and the retype-race guard
            // (seam-mechanics 6) owns the evaporation moment. Plain delete
            // stays exact-bytes — only the exile verb interprets blocks.
            self.file_cut(range, false, false, cx);
            return;
        }

        // A machine-performed insertion (paste) re-anchors spans verbatim: no
        // right-edge expansion dresses it in a neighbour's mark (papercuts §A3
        // machine-insertion law). The typing hand still extends via the
        // coalescing path. A qualifying type-over files the removed text and
        // lands the replacement in ONE transaction (undo restores both and
        // drops the entry — the cut law's parity).
        if auto_cut {
            let quote = self.origin_quote_before(range.start);
            self.doc
                .replace_to_graveyard(range.clone(), new_text, machine, quote, now_unix());
            self.grave_flash = Some(Instant::now());
            self.schedule_flash_clear(cx);
        } else if machine {
            self.doc.edit_bytes_verbatim(range.clone(), new_text);
        } else {
            self.doc.edit_bytes_coalescing(range.clone(), new_text);
        }
        let mut cursor = range.start + new_text.len();
        let mut block_shortcut_fired = false;

        // `# `..`### ` at block start converts to a heading; the hash
        // prefix is removed in the same transaction, so one undo restores
        // the literal hashes and the paragraph kind together.
        if typograph && new_text == " " {
            let (par_start, _) = self.paragraph_bounds(cursor);
            let head = self.doc.slice_bytes(par_start..cursor);
            let hashes = head.strip_suffix(' ').unwrap_or("");
            if !hashes.is_empty() && hashes.len() <= 3 && hashes.bytes().all(|b| b == b'#') {
                let level = hashes.len() as u8;
                let block = self.doc.block_of_byte(par_start);
                self.doc.edit_bytes(par_start..cursor, "");
                self.doc
                    .set_block_kind_in_current_tx(block, BlockKind::Heading(level));
                cursor = par_start;
                block_shortcut_fired = true;
            }
        }

        if typograph && !block_shortcut_fired {
            let (par_start, _) = self.paragraph_bounds(cursor);
            let prefix = self.doc.slice_bytes(par_start..cursor);
            let lang = match self.config.language {
                Language::Ru => typograph::Lang::Ru,
                Language::En => typograph::Lang::En,
                Language::Auto => typograph::detect_lang(self.doc.rope().chars()),
            };
            let next = self.doc.rope().byte_to_char(cursor);
            let next = (next < self.doc.rope().len_chars())
                .then(|| self.doc.rope().char(next));
            if let Some(sub) = typograph::process(&prefix, next, lang) {
                // The substitution is its own transaction: one undo reverts
                // it alone, restoring the literally-typed characters — and
                // since rules fire only on the typed char, the restored text
                // never re-fires (the Birman override contract).
                let start = cursor - sub.span;
                self.doc.edit_bytes(start..cursor, &sub.text);
                cursor = start + sub.text.len();
            }
        }

        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.cursor_affinity_down = false;
        self.goal_x = None;
        self.marked_range = None;
        // A type-over collapses the selection outside the caret funnel, so
        // `on_selection_moved` never runs — re-arm the settle gate by hand
        // (finding 8 / LAW 1) so the writer's NEXT selection waits the full
        // 250ms beat instead of inheriting this stale risen state.
        self.flank_risen = false;
        self.flank_settle = None;
        self.sync_mutations();

        // Sticky caret formatting applies to what was just inserted (after
        // sync, so it layers over the spans' own expansion behavior).
        if !new_text.is_empty() && !self.caret_attrs.is_empty() {
            let char_range = {
                let rope = self.doc.rope();
                rope.byte_to_char(range.start)..rope.byte_to_char(cursor)
            };
            if char_range.start < char_range.end {
                for (attr, on) in self.caret_attrs.clone() {
                    self.doc.format_in_current_tx(char_range.clone(), attr, on);
                }
            }
        }

        self.bump_activity();
        cx.notify();
        // A filed type-over may have carried a margin note / diagnosis on the
        // removed text — the same anchor tidy-up `file_cut` performs (Bug C).
        if auto_cut {
            self.reconcile_dead_anchors(cx);
        }
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.doc.slice_bytes(range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Typograph only single typed characters — multi-char inserts are
        // IME commits or programmatic and arrive already authored.
        let typograph = new_text.chars().count() == 1;
        self.apply_replace(range_utf16, new_text, typograph, false, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        // §4's typing law holds for IME composition too: the preedit lands
        // as text at the deselected caret, never over the furniture.
        if !new_text.is_empty()
            && let Some(sel) = self.resolve_image_sel()
        {
            let caret = sel
                .door_caret
                .unwrap_or_else(|| self.image_block_bounds(sel.block).1);
            self.decay_image_sel();
            self.selected_range = caret..caret;
            self.selection_reversed = false;
        }
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.doc.edit_bytes(range.clone(), new_text);
        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .map(|r| range.start + r.start..range.start + r.end)
            .unwrap_or_else(|| {
                let cursor = range.start + new_text.len();
                cursor..cursor
            });
        self.selection_reversed = false;
        self.cursor_affinity_down = false;
        self.goal_x = None;
        self.sync_mutations();
        self.bump_activity();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let frame = self.last_frame.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let pos = frame.position_of(range.start, self.cursor_affinity_down)?;
        Some(Bounds::new(
            frame.bounds.origin + pos - point(px(0.), frame.scroll_top),
            size(px(2.), frame.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (byte_ix, _) = self.index_for_mouse(point);
        Some(self.doc.byte_to_utf16(byte_ix))
    }
}

// -- Element ------------------------------------------------------------------

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.retitle)
            && let Some(stem) = self.store.as_ref().and_then(|s| s.path().file_stem())
        {
            window.set_window_title(&format!("{} — Strop", stem.to_string_lossy()));
        }
        // Measure-and-cache margin-card heights up front (the window's text
        // system is in hand here) so margin_cards places on real extents.
        self.refresh_card_heights(window, cx);
        // Then diff the packed lane against last frame: a discrete re-pack
        // starts the card slides; scroll/composer/burst frames snap instead.
        self.update_lane_motion(cx);
        // The flank geometry, computed ONCE per frame (finding 9b) and shared by
        // both selection-flank renders below. It also drives the focus-couples-
        // to-paint guard (finding 3): keyboard focus must not outlive the painted
        // grid. If focus is inside the flank but the grid stopped painting — the
        // offer latched (light_dismiss / dismiss_flanks), the selection scrolled
        // off-screen (layout None), or the window narrowed to the horizontal
        // fallback (gate.left != Grid) — hand focus back to the prose. This one
        // per-frame check covers all three hide-while-focused paths at once.
        let flank_layout = self.flank_layout(window);
        if self.flank_focused
            && flank_layout
                .as_ref()
                .is_none_or(|l| l.gate.left != FlankLeft::Grid)
        {
            self.exit_flank(window, cx);
        }
        // The picture selection couples to focus the same way (inline-images
        // §4: focus change is plain decay) — with ONE exception: its own alt
        // strip may hold focus while the state stands (§8, the strip IS the
        // control). Checked per frame, like the flank guard above, so every
        // focus-stealing overlay (palette, fields, panels) decays it without
        // each needing to know.
        if self.image_sel.is_some()
            && self.alt_input.is_none()
            && !self.focus_handle.is_focused(window)
        {
            self.decay_image_sel();
        }
        // History mode pushes the document aside (DESIGN §2-history: push,
        // not overlay — single-document app, reflow is cheap). The column
        // re-centers and re-wraps in the remaining width.
        let hist_panel_w = self.history_panel_width(window);
        let in_history = self.history_view.is_some();
        // The column's left inset and width — a pure function of viewport width
        // (column_frame): the no-jump invariant. Used only outside history.
        let (col_x, col_w) = self.column_frame(window);
        // Client-side decorations (H2 / window-decorations-csd.md): when the
        // compositor leaves us our own chrome (GNOME/sway Wayland always do),
        // we draw both the resize border AND the shadow gutter (below).
        // set_client_inset tells the platform how far the content is inset so
        // hit-testing and overlay geometry stay correct.
        let decorations = window.window_decorations();
        let tiling = match decorations {
            Decorations::Client { tiling } => tiling,
            Decorations::Server => Tiling::default(),
        };
        let client = matches!(decorations, Decorations::Client { .. });
        window.set_client_inset(px(if client { CSD_GUTTER } else { 0. }));
        let content = div()
            .size_full()
            .relative()
            .bg(rgb(BG_COLOR))
            .flex()
            .flex_col()
            // The whole window sits under one "App" key context so the
            // app-global commands (every menu verb that isn't a text
            // mutation — palette, find, file ops, AI, history, session) fire
            // from ANY focus, not only when the document holds it. bind_keys
            // binds those to "App" and the document-mutating ones to the inner
            // "Editor" context. Their handlers live here on the root so they
            // stay reachable when a field overlay (palette, note, settings)
            // has focus and the "Editor" subtree is off the dispatch path; the
            // editor column carries the same handlers, and the deeper one wins
            // when the document is focused, so these duplicates never
            // double-fire.
            .key_context("App")
            // Field overlays mount on this root, outside the column's listener
            // stack, so their actions bubble here: tab between fields, replace
            // (ctrl-h), and the palette row motion PaletteInput's up/down emit.
            .on_action(cx.listener(Self::note_tab))
            .on_action(cx.listener(Self::replace))
            .on_action(cx.listener(Self::palette_up))
            .on_action(cx.listener(Self::palette_down))
            // App-global command handlers, mirrored from the editor column so
            // they fire while a field overlay holds focus (see "App" above).
            .on_action(cx.listener(Self::new_document))
            .on_action(cx.listener(Self::open_file))
            .on_action(cx.listener(Self::rename_document))
            .on_action(cx.listener(Self::reveal_in_files))
            .on_action(cx.listener(Self::copy_document_path))
            .on_action(cx.listener(Self::save_copy_as))
            .on_action(cx.listener(Self::export_markdown))
            .on_action(cx.listener(Self::find))
            .on_action(cx.listener(Self::scraps_travel))
            .on_action(cx.listener(Self::toggle_graveyard))
            .on_action(cx.listener(Self::run_diagnosis))
            .on_action(cx.listener(Self::run_believing))
            .on_action(cx.listener(Self::toggle_review))
            .on_action(cx.listener(Self::open_ai_config))
            .on_action(cx.listener(Self::open_ai_settings))
            .on_action(cx.listener(Self::test_ai_connection))
            .on_action(cx.listener(Self::cancel_ai_run))
            .on_action(cx.listener(Self::toggle_history))
            .on_action(cx.listener(Self::toggle_strip))
            .on_action(cx.listener(Self::add_checkpoint))
            .on_action(cx.listener(Self::set_session_goal))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(Self::show_shortcuts))
            .on_action(cx.listener(Self::show_about))
            .on_action(cx.listener(Self::check_for_updates))
            .on_action(cx.listener(Self::open_welcome))
            .on_action(cx.listener(Self::read_it_cold))
            .on_action(cx.listener(Self::request_quit))
            // §0.6 law 3 (click-outside) lives on the root so the whole
            // window counts as "outside", gutters and titlebar included.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                    editor.light_dismiss(window, cx);
                }),
            )
            // One scroll handler for the WHOLE document surface (issue: scroll
            // only worked over the prose). "Everything that isn't a panel is one
            // scrollable document": prose, both gutters, the margin lane and the
            // whitespace beyond it all live under this root, so a wheel anywhere
            // bubbles here and scrolls. Panels (omnibox/settings/shortcuts/narrow
            // notes) stop_propagation on their own wheel — and on_scroll_wheel
            // early-returns while one is open — so they stay unaffected.
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .child(self.render_titlebar(window, cx))
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .overflow_hidden()
                    .map(|d| {
                        if in_history {
                            // History keeps the legacy push-and-recentre layout.
                            d.justify_center()
                                .when(hist_panel_w > 0., |d| d.pr(px(hist_panel_w)))
                        } else {
                            // Left-anchored column at a width-only x; the
                            // outline overlays the reserved left margin (it no
                            // longer pushes, so toggling it can't move prose).
                            d.justify_start().pl(px(col_x))
                        }
                    })
                    .child(
                        div()
                            .key_context("Editor")
                    .track_focus(&self.focus_handle)
                    .cursor(CursorStyle::IBeam)
                    .on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(Self::delete))
                    .on_action(cx.listener(Self::delete_word_left))
                    .on_action(cx.listener(Self::delete_word_right))
                    .on_action(cx.listener(Self::left))
                    .on_action(cx.listener(Self::right))
                    .on_action(cx.listener(|editor, _: &StripFineLeft, _, cx| {
                        editor.strip_fine_step(-1., cx);
                    }))
                    .on_action(cx.listener(|editor, _: &StripFineRight, _, cx| {
                        editor.strip_fine_step(1., cx);
                    }))
                    .on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::word_left))
                    .on_action(cx.listener(Self::word_right))
                    .on_action(cx.listener(Self::paragraph_up))
                    .on_action(cx.listener(Self::paragraph_down))
                    .on_action(cx.listener(Self::select_paragraph_up))
                    .on_action(cx.listener(Self::select_paragraph_down))
                    .on_action(cx.listener(Self::select_left))
                    .on_action(cx.listener(Self::select_right))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_action(cx.listener(Self::select_word_left))
                    .on_action(cx.listener(Self::select_word_right))
                    .on_action(cx.listener(Self::select_all))
                    .on_action(cx.listener(Self::home))
                    .on_action(cx.listener(Self::end))
                    .on_action(cx.listener(Self::select_to_home))
                    .on_action(cx.listener(Self::select_to_end))
                    .on_action(cx.listener(Self::doc_start))
                    .on_action(cx.listener(Self::doc_end))
                    .on_action(cx.listener(Self::select_to_doc_start))
                    .on_action(cx.listener(Self::select_to_doc_end))
                    .on_action(cx.listener(Self::page_up))
                    .on_action(cx.listener(Self::page_down))
                    .on_action(cx.listener(Self::select_page_up))
                    .on_action(cx.listener(Self::select_page_down))
                    .on_action(cx.listener(Self::newline))
                    .on_action(cx.listener(Self::copy))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::paste_plain))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    .on_action(cx.listener(Self::toggle_strong))
                    .on_action(cx.listener(Self::toggle_emphasis))
                    .on_action(cx.listener(Self::toggle_underline))
                    .on_action(cx.listener(Self::toggle_strikethrough))
                    .on_action(cx.listener(Self::toggle_highlight))
                    .on_action(cx.listener(Self::toggle_code))
                    .on_action(cx.listener(Self::heading1))
                    .on_action(cx.listener(Self::heading2))
                    .on_action(cx.listener(Self::heading3))
                    .on_action(cx.listener(Self::toggle_quote_block))
                    .on_action(cx.listener(Self::toggle_code_block))
                    .on_action(cx.listener(Self::toggle_bullet_list))
                    .on_action(cx.listener(Self::toggle_ordered_list))
                    .on_action(cx.listener(Self::add_checkpoint))
                    .on_action(cx.listener(Self::export_markdown))
                    .on_action(cx.listener(Self::insert_footnote))
                    .on_action(cx.listener(Self::add_note))
                    .on_action(cx.listener(Self::run_diagnosis))
                    .on_action(cx.listener(Self::run_believing))
                    .on_action(cx.listener(Self::toggle_review))
                    .on_action(cx.listener(Self::find))
                    .on_action(cx.listener(Self::replace))
                    .on_action(cx.listener(Self::note_tab))
                    .on_action(cx.listener(Self::escape_mode))
                    .on_action(cx.listener(Self::toggle_history))
                    .on_action(cx.listener(Self::toggle_strip))
                    .on_action(cx.listener(Self::open_file))
                    .on_action(cx.listener(Self::save_copy_as))
                    .on_action(cx.listener(Self::toggle_palette))
                    .on_action(cx.listener(Self::toggle_popover))
                    .on_action(cx.listener(Self::palette_up))
                    .on_action(cx.listener(Self::palette_down))
                    .on_action(cx.listener(Self::new_document))
                    .on_action(cx.listener(Self::rename_document))
                    .on_action(cx.listener(Self::reveal_in_files))
                    .on_action(cx.listener(Self::copy_document_path))
                    .on_action(cx.listener(Self::open_ai_config))
                    .on_action(cx.listener(Self::open_ai_settings))
                    .on_action(cx.listener(Self::test_ai_connection))
                    .on_action(cx.listener(Self::cancel_ai_run))
                    .on_action(cx.listener(Self::show_shortcuts))
                    .on_action(cx.listener(Self::show_about))
                    .on_action(cx.listener(Self::check_for_updates))
                    .on_action(cx.listener(Self::open_welcome))
                    .on_action(cx.listener(Self::read_it_cold))
                    .on_action(cx.listener(Self::scraps_travel))
                    .on_action(cx.listener(Self::set_session_goal))
                    .on_action(cx.listener(Self::set_aside))
                    .on_action(cx.listener(Self::send_to_graveyard))
                    .on_action(cx.listener(Self::move_to_manuscript))
                    .on_action(cx.listener(Self::put_back_scrap))
                    // R5's freshness bookkeeping, capture phase: the staging
                    // key's RELEASE must be seen even when a child element
                    // swallows the bubble, or the staged exile could never
                    // re-arm. One Option compare per key-up — free for prose.
                    // (`is_held` is never consulted; it lies on X11.)
                    .capture_key_up(cx.listener(|editor, ev: &gpui::KeyUpEvent, _, _| {
                        if editor
                            .image_stage_hold
                            .is_some_and(|k| k == ev.keystroke.key)
                        {
                            editor.image_stage_hold = None;
                        }
                    }))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle_click))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    // Scroll lives on the root `content` (one handler for the
                    // whole document surface — see below); not here, or it would
                    // double-fire as the event bubbles up.
                    .on_drop(cx.listener(Self::on_file_drop))
                    // §7's drag-over layer: Pending positions (synthesized
                    // MouseMove while ExternalPaths ride active_drag) park
                    // the insertion rule at the nearest gap. Capture-phase,
                    // no hover gate — it also carries the input-modality
                    // nudge that keeps the on_drop above alive after
                    // typing (see on_external_drag_move).
                    .on_drag_move(cx.listener(Self::on_external_drag_move))
                            // History recentres/rewraps in the remaining width;
                            // otherwise the column takes its width-only measure.
                            .map(|d| {
                                if in_history {
                                    d.w_full().max_w(px(COL_MAX_WIDTH))
                                } else {
                                    d.w(px(col_w))
                                }
                            })
                            .h_full()
                            .pt(px(56.))
                            .pb(px(28.))
                            .px(px(28.))
                            .font_family("PT Serif")
                            .text_size(px(
                                self.config.font_size.unwrap_or(20.).clamp(12., 40.)
                            ))
                            .line_height(px({
                                let fs = self.config.font_size.unwrap_or(20.).clamp(12., 40.);
                                ((fs * 1.4) / 2.).round() * 2.
                            }))
                            .text_color(rgb(TEXT_COLOR))
                            .child(EditorElement { editor: cx.entity() }),
                    ),
            )
            // Overlays AFTER the canvas: GPUI paints siblings in tree
            // order, so anything mounted before it ends up UNDER the text
            // (the bug Kirill caught from the first screenshot).
            .when(self.history_view.is_some(), |d| {
                d.child(self.render_history_banner(hist_panel_w, cx))
                    .child(self.render_history_panel(hist_panel_w, cx))
            })
            .map(|d| {
                // The footnote zone keys off live-doc offsets; in history
                // the canvas shows the merged diff, so it stands down —
                // and it sleeps under the reading room's desk.
                let (footnotes, hidden) = if self.history_view.is_some() || self.cold_read.is_some()
                {
                    (Vec::new(), 0)
                } else {
                    self.visible_footnotes()
                };
                d.when(!footnotes.is_empty(), |d| {
                    d.child(self.render_footnote_zone(footnotes, hidden, cx))
                })
            })
            .map(|d| {
                // The panel displaces the margin lane while open (DESIGN
                // §2-history) — and the AI recovery surface that rides it. The strip
                // hides the lane + rail only while PREVIEWING the past (parked):
                // cards anchored to the live document must not float over past
                // text (review H36). At now, with the strip open, the live doc
                // and its cards stay. The cold read is the ONE shared
                // suppression block for margin + rail + render_ai_status
                // (S10; F7: machine states sleep, Error/NeedsSetup survive
                // to exit by construction) — and the lane/margin
                // mutual-exclusion switch (N6).
                if self.strip.is_parked() {
                    return match self.render_past_margin(window, cx) {
                        Some(margin) => d.child(margin),
                        None => d,
                    };
                }
                if self.history_view.is_some() || self.cold_read.is_some() {
                    return d;
                }
                let d = match self.render_margin(window, cx) {
                    Some(margin) => d.child(margin),
                    None => d,
                };
                let d = match self.render_margin_rail(window, cx) {
                    Some(rail) => d.child(rail),
                    None => d,
                };
                match self.render_ai_status(window, cx) {
                    Some(status) => d.child(status),
                    None => d,
                }
            })
            // The standing space rail owns its reserved column and paints
            // after the opaque footnote zone and margin furniture.
            .map(|d| match self.render_space_rail(window, cx) {
                Some(rail) => d.child(rail),
                None => d,
            })
            .map(|d| {
                if !self.margin_fits(window) && self.cold_read.is_none() {
                    match self.render_composer_strip() {
                        Some(strip) => d.child(strip),
                        None => d,
                    }
                } else {
                    d
                }
            })
            .map(|d| match self.render_alt_strip(cx) {
                Some(strip) => d.child(strip),
                None => d,
            })
            // The history strip (P1): a bottom-strip overlay in the machine-room
            // dark, above the other bottom bands but below palette/shortcuts.
            .map(|d| match self.render_strip(window, cx) {
                Some(strip) => d.child(strip),
                None => d,
            })
            // The parked-mode banner (Bug B): a top overlay under the titlebar,
            // over the past preview — the text area's mode indicator.
            .map(|d| match self.render_strip_banner(cx) {
                Some(banner) => d.child(banner),
                None => d,
            })
            .map(|d| match self.render_compare_room(window, cx) {
                Some(room) => d.child(room),
                None => d,
            })
            // The cold read (impl 05 Wave B): the reading-room takeover —
            // banner + desk + page + lane, one subtree, painted over every
            // suppressed surface. The strip's parked STATE survives beneath
            // a Past read untouched (Time 7); only its pixels yield.
            .map(|d| match self.render_cold_read(window, cx) {
                Some(room) => d.child(room),
                None => d,
            })
            // The two rhymed footer chips (08 §2): warm Scraps + drained
            // Graveyard, each a navigator that hides while its own section is
            // on screen. The sections themselves are painted in the scroll
            // flow by the EditorElement — no overlay panels.
            .map(|d| match self.render_footer_chips(cx) {
                Some(chips) => d.child(chips),
                None => d,
            })
            // The park receipt's origin ghost: a brief viewport-frozen echo
            // of the departed block over the closed-up prose (08 §2 — the
            // receipt is an arrival, and the departure must be seen too).
            .map(|d| match self.render_park_ghost() {
                Some(ghost) => d.child(ghost),
                None => d,
            })
            // Narrow-window notes: the count pill (low — just feedback) and,
            // when toggled, the drop-down panel (high — an explicit overlay).
            .map(|d| match self.render_narrow_notes_pill(window, cx) {
                Some(pill) => d.child(pill),
                None => d,
            })
            // The two selection flanks rise together (docs/impl/03-flanks.md).
            // The RIGHT verb menu paints AFTER render_margin (above), so it
            // OCCLUDES the cards at its y (review B8); the LEFT formatting flank
            // lives in the opposite gutter. The geometry is computed ONCE here
            // (finding 9b) and shared by both, instead of each recomputing it.
            .map(|d| match flank_layout.as_ref() {
                Some(layout) => match self.render_selection_menu(layout, cx) {
                    Some(menu) => d.child(menu),
                    None => d,
                },
                None => d,
            })
            .map(|d| match flank_layout.as_ref() {
                Some(layout) => match self.render_selection_popover(layout, cx) {
                    Some(popover) => d.child(popover),
                    None => d,
                },
                None => d,
            })
            .map(|d| match self.render_narrow_notes_panel(window, cx) {
                Some(panel) => d.child(panel),
                None => d,
            })
            // The editor button's dropdown, glued under its titlebar control.
            .map(|d| match self.render_editor_menu(window, cx) {
                Some(menu) => d.child(menu),
                None => d,
            })
            // Last children = topmost: the omnibox and AI settings panel
            // cover everything below. The keyboard map owns another window.
            .when(self.palette_input.is_some(), |d| {
                d.child(self.render_omni(window, cx))
            })
            .when(self.ai_settings.is_some(), |d| {
                d.child(self.render_ai_settings(cx))
            })
            .when_some(self.render_quit_guard(cx), |d, guard| d.child(guard));

        // CSD chrome (window-decorations-csd.md): the content sits in an inner
        // surface inset by the shadow gutter on each untiled edge, with a soft
        // drop shadow, rounded corners and a hairline border — the visible
        // window boundary GNOME/sway Wayland never draw. Server decorations
        // (macOS/Windows/X11) get none of it; the OS draws the shadow. Resize
        // handles ride the OUTER backdrop so the border stays grabbable
        // through the gutter (an OS gesture, topmost even under a modal).
        let inset = |t: bool| px(if client && !t { CSD_GUTTER } else { 0. });
        let floating = client && !tiling.top && !tiling.bottom && !tiling.left && !tiling.right;
        // Round only the corners whose BOTH edges are free (a snapped edge is
        // square — GTK/libadwaita behaviour). Applied to the shadow node AND the
        // content node so the content's own background clips to the same radius
        // and no square corner pokes through the rounded border.
        let round = move |d: gpui::Div| {
            d.when(!tiling.top && !tiling.left, |d| d.rounded_tl(px(CSD_ROUNDING)))
                .when(!tiling.top && !tiling.right, |d| d.rounded_tr(px(CSD_ROUNDING)))
                .when(!tiling.bottom && !tiling.left, |d| d.rounded_bl(px(CSD_ROUNDING)))
                .when(!tiling.bottom && !tiling.right, |d| {
                    d.rounded_br(px(CSD_ROUNDING))
                })
        };
        div()
            .size_full()
            .relative()
            .bg(rgba(0x00000000))
            .child(
                div()
                    .absolute()
                    .top(inset(tiling.top))
                    .bottom(inset(tiling.bottom))
                    .left(inset(tiling.left))
                    .right(inset(tiling.right))
                    .overflow_hidden()
                    .when(client, |d| {
                        let d = d
                            .border_color(rgb(RULE_COLOR))
                            .when(!tiling.top, |d| d.border_t_1())
                            .when(!tiling.bottom, |d| d.border_b_1())
                            .when(!tiling.left, |d| d.border_l_1())
                            .when(!tiling.right, |d| d.border_r_1());
                        // Layered, downward-biased shadow — contact + cast +
                        // ambient. Low alphas that sum softer than the old single
                        // 0.35 slab; the soft layer reaches 6+14=20px down, inside
                        // the 22px gutter, so nothing clips. Only on a fully
                        // floating window; a snapped edge gets no shadow.
                        round(d).when(floating, |d| {
                            let s = |y: f32, blur: f32, a: f32| {
                                BoxShadow::new(px(0.), px(y), Hsla { h: 0., s: 0., l: 0., a })
                                    .blur_radius(px(blur))
                            };
                            d.shadow(vec![s(1., 2., 0.14), s(3., 8., 0.10), s(6., 14., 0.07)])
                        })
                    })
                    .child(round(content)),
            )
            .when(client, |d| d.children(resize_handles(tiling)))
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

// Word-motion boundaries as free functions over `&Document` (no GPUI context),
// so they are unit-testable and — crucially — *iterative*. The previous
// recursive form added one stack frame per consecutive blank line, so a paste
// of tens of thousands of empty lines could overflow the stack (an uncatchable
// abort). The loop is byte-for-byte equivalent for every input.

// ---- The picture's doors (inline-images §5), as pure decisions ------------

// ---- The history strip: painting & the floor ------------------------------

/// An rgb constant with an explicit alpha — the strip's translucent fabric
/// marks (flecks fuse by alpha; veils are faint).
fn tint(c: u32, a: f32) -> gpui::Rgba {
    let mut x = rgb(c);
    x.a = a;
    x
}

// ---- The cold read (impl 05 Wave B: the reading room) ----------------------
//
// Spec: docs/impl/05-cold-read.md §§1, 3.2, 4–5; rulings:
// docs/impl/cold-read/adjudications.md (cited per site as F/S/N/Regions/
// Time/Scopes). The engine is bookpage.rs (Wave A); this is the surface:
// state, entry/exit, the banner, the page element, guards, reactions, and
// the history ("read this version") variant.

impl Editor {
    /// THE gate: every verb that changes the document asks here first, and
    /// does nothing at all when the answer is yes.
    ///
    /// Two surfaces show text that is not the live document. The reading
    /// room outranks the rest (Time 13). The past — a parked strip, the
    /// history panel, any preview — is READ-ONLY (Bug B): an edit gesture
    /// must never silently commit a restore (P2), and its offsets belong to
    /// the previewed text, so applied to the live one they would cut words
    /// the writer never pointed at. Restore is the explicit chip; Esc
    /// returns to now. Each refusal pulses its own banner.
    ///
    /// One function because the check used to be spelled out verb by verb,
    /// and the verbs that forgot a third of it edited the present from the
    /// past. `safety_tests` sweeps every editing command through it.
    fn read_only(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cr_guard(cx) {
            return true;
        }
        if self.strip.is_parked() {
            self.pulse_strip(cx);
            return true;
        }
        self.history_view.is_some() || self.history_preview.is_some()
    }
}
