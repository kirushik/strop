//! The margin: which cards show, where they stand, how they move, and the
//! composer that writes the writer's own.

use super::*;

/// Where the margin's cards stand and how they are moving.
pub(super) struct Lane {
    /// Cards from the pass that JUST landed (`integrate_pass`), still inside
    /// their entrance fade (`CARD_APPEAR`). Cleared by a timer right after the
    /// fade completes, so a later scroll-out/in can never replay the entrance.
    /// Writer notes never enter here — your own keystroke is instant.
    pub(super) appearing: std::collections::HashSet<u64>,
    /// Ghosts of just-resolved cards, mid exit-fade (`CARD_RESOLVE`): the
    /// rendered snapshot + when it started. Painted UNDER the live lane,
    /// non-interactive, dropped by a timer (and by any scroll — the snapshot
    /// is viewport-frozen). The note itself resolved instantly; this is
    /// presentation only, so nothing here can leak back into the model.
    pub(super) departing: Vec<(MarginCard, Instant)>,
    /// Re-pack moves in flight, card id → its slide (`CardMove`). Fed by
    /// `update_lane_motion` (the render pre-pass that diffs the lane between
    /// frames); read by `render_margin`, which offsets each moving card from
    /// its CURRENT target. Presentation only — the packer's output is always
    /// the truth; this is just how the eye is walked from the old truth to
    /// the new one. Cleared wholesale on any snap frame (scroll, composer
    /// growth, typing burst): motion yields to the writer's own movement.
    pub(super) moving: std::collections::HashMap<u64, CardMove>,
    /// Each visible card's last settled CONTENT-SPACE top (viewport top +
    /// scroll) — what `update_lane_motion` diffs the current pack against to
    /// tell a discrete re-pack (tween it) from scroll (already 1:1).
    pub(super) tops: std::collections::HashMap<u64, f32>,
    /// The scroll offset `lane.tops` was recorded at; a change marks the
    /// frame as a scroll frame (snap, never tween).
    pub(super) scroll: f32,
    /// The viewport size ditto: a resize drag reflows the prose and re-clamps
    /// the lane continuously — snap through it, never chase it with tweens.
    pub(super) viewport: (f32, f32),
    /// Session-monotonic count of re-pack slides ever started — the rig
    /// asserts "a resolve moved the survivors" against this instead of racing
    /// the 200ms window with a live `moving` snapshot (a cold first launch
    /// made that dump miss the flight and flake).
    pub(super) moves_started: u64,
    /// The provenance row visible on the last motion-diffed frame (its lane
    /// id) — an appear/disappear/anchor change is caret travel, and the lane
    /// SNAPS around it (never slides against the writer's own movement).
    pub(super) prov_last: Option<u64>,
    /// Whether the fixed recovery surface owned the top of the lane on the
    /// last motion-diffed frame. Its arrival/departure changes the lane floor;
    /// cards snap around that ownership hand-off so they never travel through
    /// the recovery surface while re-packing.
    pub(super) recovery_last: bool,
    /// Measured margin-card heights, keyed by content hash (see
    /// `refresh_card_heights`). A diagnosis's content is immutable and a note's
    /// changes only at a composer commit, so a card's real shaped height is
    /// measured once at the lane width and cached — replacing the char-count
    /// estimate that under-sized tall cards and let them overlap. Read by
    /// `margin_cards`; refreshed in `render`, where the text system is in hand.
    pub(super) card_heights: HashMap<u64, f32>,
    /// The actively-composed note's live height — its composer text changes
    /// every keystroke, so it can't ride the content-hash cache. Measured each
    /// frame in `refresh_card_heights`; `None` when no note is composing.
    pub(super) active_card_height: Option<f32>,
}

impl Lane {
    pub(super) fn new() -> Self {
        Self {
            appearing: std::collections::HashSet::new(),
            departing: Vec::new(),
            moving: std::collections::HashMap::new(),
            tops: std::collections::HashMap::new(),
            scroll: 0.,
            viewport: (0., 0.),
            moves_started: 0,
            prov_last: None,
            recovery_last: false,
            card_heights: HashMap::new(),
            active_card_height: None,
        }
    }
}

pub(super) const MARGIN_WIDTH: f32 = 248.;
pub(super) const MARGIN_GAP: f32 = 16.;

/// Margin-card box metrics, shared by the height MEASUREMENT
/// (`refresh_card_heights`) and the RENDER (`render_margin`) so a card's packed
/// extent equals its painted one. Text wraps at the card's inner width; the
/// line-height is pinned so one shaped row equals one painted row.
pub(crate) const CARD_LINE_H: f32 = 18.;
pub(super) const CARD_CHROME_H: f32 = 36.; // vertical padding (16) + border (2) + header row (18)
pub(super) const CARD_INNER_W: f32 = MARGIN_WIDTH - 8. - 16.; // card width (MARGIN_WIDTH−8) − p(8) both sides
/// The composer's text wraps slightly narrower than committed body text: the
/// in-card input box adds its own horizontal padding (6 each side) + border
/// (1 each side). Measuring the live card at this width keeps the reserved
/// extent equal to what the wrapped composer actually paints (no clipping, no
/// overlap with the next card).
pub(crate) const COMPOSER_INNER_W: f32 = CARD_INNER_W - 14.;
/// The composer box's own vertical chrome: py(2) top+bottom + border(1) both.
pub(super) const COMPOSER_BOX_CHROME: f32 = 6.;
/// Band kept around the viewport when culling cards to it: a card whose anchor
/// sits within this many px of a visible edge still renders.
pub(super) const CARD_OVERSCAN: f32 = 120.;
/// Gap kept below the selected card when it is clamped to fit the viewport, so
/// it never sits flush against (or past) the bottom edge.
pub(super) const CARD_BOTTOM_MARGIN: f32 = 8.;
/// How far inside the near edge `reveal_offscreen` lands a revealed anchor —
/// enough to show the card, small enough that the pill reveals "one more card",
/// not a whole page (the pagination-feel fix). See `reveal_scroll`.
pub(super) const REVEAL_INSET: f32 = 120.;

/// A freshly-landed card's entrance: one opacity fade, decelerating (the
/// "enter" easing token, attention-motion.md §3) — the AI voice arrives
/// gently instead of popping. Opacity ONLY (no slide/scale/spring), which is
/// also exactly the prefers-reduced-motion-safe form, and only for cards that
/// are genuinely NEW — a card scrolled back into view is old content and must
/// never re-announce itself (motion = information, or it's noise).
pub(super) const CARD_APPEAR: Duration = Duration::from_millis(250);
/// A resolved card's exit: a brief accelerating fade of its ghost (the model
/// commits instantly; only the light lingers). Short and ease-in — leaving
/// asks less attention than arriving (attention-motion.md §3, "exit" token).
pub(super) const CARD_RESOLVE: Duration = Duration::from_millis(150);
/// A surviving card's slide when a re-pack moves it (a card resolves in a
/// crowded lane, a pass lands, a selection expands): the "standard" in-place
/// token — 200ms, cubic in-out (attention-motion.md §3). This is the ONE place
/// motion buys object constancy: an instant jump makes the eye re-find every
/// card; a short slide keeps each one the same object (Heer & Robertson).
pub(super) const CARD_MOVE: Duration = Duration::from_millis(200);
/// Stagger between cards that start a shared re-pack move — staggering lowers
/// tracking error vs. everything moving at once (attention-motion.md §3).
/// Capped (`MOVE_STAGGER_CAP`) so a long train never turns into a slow wave.
pub(super) const MOVE_STAGGER: Duration = Duration::from_millis(40);
pub(super) const MOVE_STAGGER_CAP: u32 = 4;

/// One card's re-pack move in flight (see `Editor::moving` and
/// `update_lane_motion`). Offsets are CONTENT-SPACE (viewport top + scroll):
/// the render applies `delta` to the CURRENT frame's target, so a scroll
/// mid-tween moves the card 1:1 with the text — the slide never fights the
/// writer's own navigation.
#[derive(Clone)]
pub(super) struct CardMove {
    /// Where the card came from, relative to where it is going: at t=0 the
    /// card renders at `to + delta`, at t=1 at `to`.
    pub(super) delta: f32,
    /// The content-space top this move heads to. A further re-pack mid-flight
    /// compares against this and re-targets from the currently-displayed spot
    /// (never a snap back to the start).
    pub(super) to: f32,
    pub(super) start: Instant,
    /// This card's stagger share within its re-pack round.
    pub(super) delay: Duration,
    /// Bumped on re-target: keys the element animation, so a new target gets
    /// a fresh animation run instead of resuming the old one's clock.
    pub(super) generation: u32,
    /// reduce_motion only: a snapshot of the card at its OLD slot, cross-faded
    /// out while the live card fades in at the new one — travel becomes a fade
    /// of the same duration, never a teleport ("reduced motion is not no
    /// motion"; attention-motion.md §4). None in the sliding mode.
    pub(super) ghost: Option<MarginCard>,
}

impl CardMove {
    pub(super) fn total(&self) -> Duration {
        self.delay + CARD_MOVE
    }

    /// Progress through the ease at `elapsed`, delay honoured (0 before it).
    pub(super) fn eased(&self, elapsed: Duration) -> f32 {
        let total = self.total().as_secs_f32();
        let d = self.delay.as_secs_f32() / total;
        staggered_ease((elapsed.as_secs_f32() / total).min(1.), d)
    }
}

/// Fixed height of a receded (collapsed) diagnosis card: one 11px title row
/// plus padding and border. The render forces exactly this height so the
/// packer's no-overlap math and the painted card can never disagree.
pub(super) const COLLAPSED_CARD_H: f32 = 24.;

/// The prose column's capped width — everything else (centering, the note
/// lane, the narrow-width left-shift) is measured against it.
pub(super) const COL_MAX_WIDTH: f32 = 660.;
/// Horizontal room the note lane needs to the right of the column: the gap,
/// the lane itself, and the card's 8px inset. The lane is reserved on the
/// right at all times (see `column_frame`) so a note appearing never moves the
/// column; the margin renders inline while this much space exists past it.
pub(super) const NOTE_LANE_TOTAL: f32 = MARGIN_GAP + MARGIN_WIDTH + 16.;
/// The column is CENTRED at rest (it rhymes with the centred omnibox), and
/// stays centred as long as the right margin can still host the note lane.
/// Only when narrowing past that does it shift left — continuously, no
/// breakpoint — to keep the lane, until it hits this minimum margin and the
/// notes fall back to the pill. With no notes it is always centred. The column
/// x is otherwise a pure function of width: panels overlay, they never push it.
pub(super) const COL_LEFT_MIN: f32 = 24.;

/// The editor button's cooking-dot breathing cycle (item: the pulse). Slow —
/// attention-motion's calm band (~2.5–3.5 s) — so the periphery reads "still
/// at work", never a blink. One full opacity breath per cycle.
/// The provenance one-liner's id namespace in the margin lane (a packer
/// citizen beside real note cards — the flag keeps record ids and note ids
/// from ever colliding in the motion/appearing maps).
pub(super) const PROV_ID_FLAG: u64 = 1 << 63;
/// The provenance one-liner's fixed height: one quiet row (quote · date ·
/// Put back), truncated — deterministic for the packer.
pub(super) const PROV_CARD_H: f32 = 22.;
/// The rest delay before the caret-block's provenance shows (~one caret
/// blink): traversing a 60-scrap pile must not strobe the margin
/// (surfaces-attention 5). Hide on leave is instant.
pub(super) const PROV_REST_DELAY: Duration = Duration::from_millis(1000);

/// How the writer is engaging the margin right now. There is one keyboard
/// focus and one composer, so a card can be in exactly one of these states at
/// a time — and only ONE card can be selected or composed at once. Encoding
/// that as a single enum (instead of the old `active_note` +
/// `composing_note` + `note_input` trio) makes the desync states that caused
/// real, persisted bugs **unrepresentable**:
///
/// - a composer floating on a card that is no longer selected,
/// - a committed note rendering blank (composer gone, body still suppressed),
/// - a draft leaking onto whatever card was clicked instead of the one being
///   edited.
///
/// Every one of those was two booleans that drifted apart. Here they cannot:
/// the composer's identity and its `NoteInput` live in the same variant, and
/// the SINGLE exit from `Composing` (`resolve_composer_draft`) resolves the
/// draft on the note it actually belongs to. New interaction states force every
/// `match` below to be updated (exhaustiveness), so this class can't silently
/// regrow. See `card_body` for the render-side counterpart.
pub(super) enum CardFocus {
    /// No card selected.
    Idle,
    /// A card is highlighted and raised to the top, but not editable. AI
    /// diagnoses only ever reach this (their bodies are immutable); a note
    /// lands here after its composer resolves.
    Selected(u64),
    /// A note's body is open in the composer. The draft mirror and the
    /// composer render read the target id from here, so neither can ever
    /// address a different card.
    /// `before` is what the note said when the composer opened; `None` is a
    /// note made with it. (One left blank by a crash is not new again.)
    Composing { id: u64, before: Option<String>, input: Entity<TextField> },
}

impl CardFocus {
    /// The selected/composed card, if any — what gets the highlight and the
    /// top z-order. (`active_note` of old.)
    pub(super) fn active_id(&self) -> Option<u64> {
        match self {
            CardFocus::Idle => None,
            CardFocus::Selected(id) | CardFocus::Composing { id, .. } => Some(*id),
        }
    }

    /// The note whose composer is open, if one is. (`composing_note` of old.)
    pub(super) fn composing_id(&self) -> Option<u64> {
        match self {
            CardFocus::Composing { id, .. } => Some(*id),
            _ => None,
        }
    }

    /// The open composer's input entity, if composing. (`note_input` of old.)
    pub(super) fn input(&self) -> Option<&Entity<TextField>> {
        match self {
            CardFocus::Composing { input, .. } => Some(input),
            _ => None,
        }
    }
}

/// What a card paints in its body region: exactly one of a composer or the
/// note's text — never both (the "double" bug), never neither (the "blank
/// committed card" bug). A two-variant enum makes "exactly one" structural,
/// where the old code used two independent `.when()` conditions that could
/// both fire or both stay silent. Pure and total: see `card_body`.
pub(super) enum CardBody {
    /// The note is being composed here — paint the input.
    Composer,
    /// Paint the committed text (or the empty-note placeholder for a blank
    /// writer's note; diagnoses are never blank-placeheld).
    Text,
}

/// Decide a single card's body region from whether its own composer is open.
/// Trivial by construction — that is the point: the bug existed because the
/// choice was spread across two booleans that could disagree. One input, one
/// of two outputs, no way to render both or neither.
pub(super) fn card_body(composing_here: bool) -> CardBody {
    if composing_here {
        CardBody::Composer
    } else {
        CardBody::Text
    }
}

impl Editor {
    /// Mirror the open note composer's draft onto the note so the idle-save
    /// heartbeat persists it like any other keystroke. No-op (and no dirty
    /// flag) while the body is unchanged, so an idle composer doesn't force a
    /// save every tick; undo boundaries stay on the Enter-commit path.
    pub(super) fn sync_active_note_draft(&mut self, cx: &mut Context<Self>) {
        // Mirror the live composer onto the note IT edits — the id and the
        // input come from the same `Composing` variant, so the draft can never
        // follow a clicked AI card or another note's anchor (that once leaked
        // the note's text onto AI cards and persisted it).
        let CardFocus::Composing { id, before, input } = &self.focus else {
            return;
        };
        let (id, body) = (*id, input.read(cx).content.clone());
        // Emptied is a decision for the exit, not for a crash.
        if body.trim().is_empty() && before.is_some() {
            return;
        }
        if self.doc.note_body(id).is_some_and(|cur| cur != body.as_str()) {
            self.doc.set_note_body_draft(id, body);
            self.mark_dirty();
        }
    }

    /// ctrl-m: note on the selection (or the word at the caret), then
    /// open the composer for its body.
    pub(super) fn add_note(&mut self, _: &AddNote, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let range = if self.selected_range.is_empty() {
            self.word_range_at(self.cursor_offset())
        } else {
            self.selected_range.clone()
        };
        if range.is_empty() {
            return;
        }
        let rope = self.doc.rope();
        let char_range = rope.byte_to_char(range.start)..rope.byte_to_char(range.end);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let id = self.doc.add_note(char_range, String::new(), now);
        self.mark_dirty();
        let saved = (self.selected_range.clone(), self.selection_reversed);
        self.open_composer(id, None, window, cx);
        // Save the writer's selection so the composer's exit lands where thought
        // left off (LAW 2 split-exit; the keyboard/dead-zone exits restore it).
        // AFTER open_composer, whose internal resolve of any prior composer would
        // otherwise clear it.
        self.composer_return = Some(saved);
        // A focus-moving verb LATCHES the flanks down (LAW 1 / C2): the selection
        // persists but the offer withdraws, so the composer is never overpainted
        // and no re-offer fires when the composer commits and the selection
        // returns unchanged.
        self.flanks.latched = true;
        self.bump_activity();
        cx.notify();
    }

    /// The shared resolve (V15a): apply an open composer's draft to the doc —
    /// empty trimmed body → C4 empty-DISCARD (no blank card manufactured), else
    /// commit — and settle CardFocus accordingly. Focus and notify are the
    /// callers' to own; returns whether a composer was actually open.
    pub(super) fn resolve_composer_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let (id, before, body) = match &self.focus {
            CardFocus::Composing { id, before, input } => {
                (*id, before.clone(), input.read(cx).content.clone())
            }
            _ => return false,
        };
        self.composer_return = None;
        if body.trim().is_empty() && before.is_none() {
            // Undo-aligned cancel: drops the add's paired empty undo step when
            // still topmost, else scrubs history so no undo/redo resurrects a
            // blank card (review finding 4).
            self.doc.cancel_provisional_note(id);
            self.focus = CardFocus::Idle;
        } else {
            let emptied = body.trim().is_empty();
            self.doc.finish_note(id, before.as_deref(), body);
            self.focus = if emptied { CardFocus::Idle } else { CardFocus::Selected(id) };
        }
        self.mark_dirty();
        true
    }

    /// Commit (or C4 empty-DISCARD) the open composer WITHOUT moving focus — the
    /// LAW 2 blur path, where focus has already genuinely left the field, so
    /// stealing it back to the document would be wrong. A no-op unless a
    /// composer is open.
    pub(crate) fn commit_composer_no_focus(&mut self, cx: &mut Context<Self>) {
        if self.resolve_composer_draft(cx) {
            cx.notify();
        }
    }

    /// Commit (or C4 empty-discard) the open composer and hand focus back to the
    /// prose — the LAW 2 GESTURE path (a click resolves the field at once). Does
    /// NOT restore the saved caret; the caller decides (a prose click places the
    /// caret at the click point; a dead-zone click restores). `true` if a
    /// composer was open.
    pub(super) fn commit_or_discard_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.resolve_composer_draft(cx) {
            window.focus(&self.focus_handle, cx);
            true
        } else {
            false
        }
    }

    /// Restore the caret/selection saved at composer-open (LAW 2 / C4 split
    /// exit): the keyboard-commit and dead-zone-click exits land where thought
    /// left off. The restored selection is unchanged, so it keeps the flank latch.
    pub(super) fn apply_composer_return(&mut self, ret: Option<(Range<usize>, bool)>, cx: &mut Context<Self>) {
        let Some((range, reversed)) = ret else { return };
        let len = self.doc.len_bytes();
        self.selected_range = range.start.min(len)..range.end.min(len);
        self.selection_reversed = reversed;
        self.flanks.sel = self.selected_range.clone();
        self.flanks.latched = true;
        cx.notify();
    }

    /// Leave the composer by KEYBOARD (Enter/Escape). The draft is already the
    /// note's text; the exit restores the writer's saved caret (LAW 2).
    pub(super) fn finish_composing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ret = self.composer_return.take();
        if self.resolve_composer_draft(cx) {
            window.focus(&self.focus_handle, cx);
        }
        self.apply_composer_return(ret, cx);
        cx.notify();
    }

    /// Highlight a card without editing it (AI diagnoses; a note clicked via
    /// its anchor). Resolves any open composer first so the previous note's
    /// draft is saved and its composer never lingers.
    pub(super) fn select_card(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.resolve_composer_draft(cx) {
            window.focus(&self.focus_handle, cx);
        }
        self.focus = CardFocus::Selected(id);
    }

    /// Drop all card selection (a click that hits no anchor). Resolves any
    /// open composer first.
    pub(super) fn deselect_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resolve_composer_draft(cx) {
            window.focus(&self.focus_handle, cx);
        }
        self.focus = CardFocus::Idle;
    }

    pub(super) fn open_composer(
        &mut self,
        id: u64,
        before: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Switching composers: commit the one we're leaving before opening this.
        if self.resolve_composer_draft(cx) {
            window.focus(&self.focus_handle, cx);
        }
        let body = before.clone().unwrap_or_default();
        let input = cx.new(|cx| TextField::multiline(cx, body));
        cx.subscribe_in(
            &input,
            window,
            // Enter and Escape both end composing through the one exit; the live
            // text is already the note's body, so the event payload is moot.
            move |editor, _, _event: &TextFieldEvent, window, cx| {
                editor.finish_composing(window, cx);
            },
        )
        .detach();
        // Click-away commits — but only on a real DEPARTURE (LAW 2 / D2): a
        // transient focus-out (keyboard-layout switch, app deactivation) is
        // never a commit. Each blur owns a generation, so a blur/focus/blur
        // bounce cannot let the first timer commit on the second blur's behalf.
        // Empty ⇒ discard (C4). Guarded on THIS composer still being open so a
        // switch/click that already resolved it can't double-commit.
        let handle = input.read(cx).focus_handle.clone();
        let weak = cx.entity().downgrade();
        let generation = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        {
            let generation = generation.clone();
            window
                .on_focus_in(&handle, cx, move |_window, _cx| {
                    generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                })
                .detach();
        }
        window
            .on_focus_out(&handle, cx, move |_, window, cx| {
                let my_gen = generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let generation = generation.clone();
                let weak = weak.clone();
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(FIELD_BLUR_GRACE_MS))
                            .await;
                        cx.update(|window, app| {
                            if generation.load(std::sync::atomic::Ordering::Relaxed) != my_gen
                                || !window.is_window_active()
                            {
                                return;
                            }
                            let Some(editor) = weak.upgrade() else { return };
                            editor.update_checked(app, |editor, cx| {
                                if editor.focus.composing_id() == Some(id) {
                                    editor.commit_composer_no_focus(cx);
                                }
                            });
                        })
                        .ok();
                    })
                    .detach();
            })
            .detach();
        let input_focus = input.read(cx).focus_handle.clone();
        window.focus(&input_focus, cx);
        self.focus = CardFocus::Composing { id, before, input };
    }

    pub(super) fn set_note_status(
        &mut self,
        id: u64,
        status: NoteStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Commit any open draft first (the click may be on this card's own
        // done/×, or on another card while this one composes).
        if self.resolve_composer_draft(cx) {
            window.focus(&self.focus_handle, cx);
        }
        // A resolved card leaves with a brief exit fade rather than blinking
        // out: snapshot its rendered slot BEFORE the model change (afterwards
        // it has no card to snapshot). The model itself commits immediately —
        // only the light lingers (departing), never the data.
        if matches!(status, NoteStatus::Done | NoteStatus::Dismissed)
            && let Some(card) = {
                let layout = self.margin_cards(true);
                layout.cards.into_iter().chain(layout.glance).find(|c| c.id == id)
            }
        {
            self.lane.departing.push((card, Instant::now()));
            self.schedule_departing_clear(cx);
        }
        self.doc.set_note_status(id, status);
        // Thread terminals on the strip: when a card left and by which door.
        if matches!(status, NoteStatus::Done | NoteStatus::Dismissed) {
            self.doc
                .journal_mut()
                .record_event(strop_core::journal::JournalEvent::CardClosed {
                    t: strop_core::journal::now_ms(),
                    id,
                    resolved: status == NoteStatus::Done,
                });
        }
        if self.focus.active_id() == Some(id) {
            self.focus = CardFocus::Idle;
        }
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// Retire the departing exit-fade ghosts once their light is spent —
    /// shared by every writer-initiated departure (a resolved card, a parked
    /// passage's retiring diagnosis, the provenance row's leave).
    pub(super) fn schedule_departing_clear(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(CARD_RESOLVE + Duration::from_millis(50))
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                editor
                    .lane.departing
                    .retain(|(_, since)| since.elapsed() < CARD_RESOLVE);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Tab hops between the omnibox query field and the replace field (the
    /// action bubbles up from the PaletteInput/NoteInput context to here),
    /// and cycles the AI settings panel's fields.
    pub(super) fn note_tab(&mut self, _: &FieldTab, window: &mut Window, cx: &mut Context<Self>) {
        // AI settings panel: tab cycles base URL → key → model → base URL.
        if let Some(panel) = &self.ai_settings {
            let fields = [&panel.base_url, &panel.api_key, &panel.model];
            let focused = fields
                .iter()
                .position(|f| f.read(cx).focus_handle.is_focused(window))
                .unwrap_or(2);
            let next = fields[(focused + 1) % fields.len()].read(cx).focus_handle.clone();
            window.focus(&next, cx);
            cx.notify();
            return;
        }
        let (Some(omni), Some(rep)) = (self.omni.input.clone(), self.omni.replace_input.clone())
        else {
            return;
        };
        if omni.read(cx).focus_handle.is_focused(window) {
            let h = rep.read(cx).focus_handle.clone();
            window.focus(&h, cx);
        } else {
            let h = omni.read(cx).focus_handle.clone();
            window.focus(&h, cx);
        }
        cx.notify();
    }

    /// Has this WRITER note lost its anchor? Either `Annotations::reanchor`
    /// flagged it `orphaned` on a restore, or an ordinary edit collapsed the
    /// anchor to a zero-width point. Diagnoses never qualify — machine cards
    /// are not writer material and stay in the card lifecycle.
    pub(super) fn note_is_doomed(&self, id: u64) -> bool {
        self.doc.notes().get(id).is_some_and(|n| {
            n.kind == NoteKind::Note
                && n.status == NoteStatus::Open
                && (n.orphaned || n.range.start == n.range.end)
        })
    }

    /// The ordinary-edit path (spec §3): after a deletion, migrate any writer
    /// note whose anchor collapsed. Has a Window, so an active doomed card is
    /// resolved-and-deselected properly first (review B5).
    pub(super) fn migrate_orphaned_writer_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.active_id().is_some_and(|id| self.note_is_doomed(id)) {
            self.deselect_card(window, cx);
        }
        self.perform_orphan_migrations(cx);
    }

    /// The restore path (spec §3): `reanchor` set `orphaned`. No Window here
    /// (history mode has no live composer), so a stray active card is simply
    /// cleared — there is no in-progress draft to commit.
    pub(super) fn migrate_orphans_after_restore(&mut self, cx: &mut Context<Self>) {
        if self.focus.active_id().is_some_and(|id| self.note_is_doomed(id)) {
            self.focus = CardFocus::Idle;
        }
        self.perform_orphan_migrations(cx);
    }

    /// Move every doomed writer note's text to the compost tail. The caller has
    /// already resolved focus for any active doomed card.
    pub(super) fn perform_orphan_migrations(&mut self, cx: &mut Context<Self>) {
        let doomed: Vec<u64> = self
            .doc
            .notes()
            .notes()
            .iter()
            .filter(|n| self.note_is_doomed(n.id))
            .map(|n| n.id)
            .collect();
        if doomed.is_empty() {
            return;
        }
        let mut migrated = false;
        for id in doomed {
            let anchor = self
                .doc
                .notes()
                .get(id)
                .map(|n| self.doc.char_to_byte(n.range.start.min(self.doc.rope().len_chars())))
                .unwrap_or(0);
            let quote = self.origin_quote_before(anchor);
            if self.doc.migrate_note_to_compost(id, &quote) {
                self.arrival_flash = Some(Instant::now());
                migrated = true;
            }
        }
        // The arrival receipt (the rail's first-birth auto-open died with
        // it): the landed block flashes when the seam is on screen; the
        // Scraps chip pulses when it is not.
        if migrated {
            self.pulse_chip(cx);
        }
        self.sync_mutations();
        self.schedule_flash_clear(cx);
        cx.notify();
    }

    /// After a structural removal — a graveyard cut or a set-aside — reconcile
    /// the margin with the anchors that just died (Bug C). Both paths bypassed
    /// this before, so a cut annotated paragraph left the writer's own margin
    /// note floating, anchored to nothing.
    ///
    /// A WRITER note whose anchor is gone migrates to the compost tail wearing
    /// its anchor quote (spec §3, the designed provenance — the note simply
    /// changed address). A DIAGNOSIS whose anchor is gone is CLOSED instead — a
    /// machine card is never writer material and must not linger pointing at
    /// nothing: it is dismissed and the strip records its `CardClosed` terminal
    /// (the existing close idiom). Windowless, so it also serves the IME
    /// auto-cut path; it mirrors `migrate_orphans_after_restore`'s no-composer
    /// discipline (a cut is not a composer interaction — clear focus directly,
    /// commit no draft).
    pub(super) fn reconcile_dead_anchors(&mut self, cx: &mut Context<Self>) {
        // Preserve the caret across any migration: an orphan-note migration
        // inserts at the compost tail, shifting every manuscript byte by the
        // same delta, so the caret's DISTANCE FROM THE DOCUMENT END is
        // invariant. The writer cut/parked a thought — she must not travel (P2).
        let len_before = self.doc.len_bytes();
        let tail = len_before.saturating_sub(self.cursor_offset().min(len_before));

        let doomed_diagnoses: Vec<u64> = self
            .doc
            .notes()
            .notes()
            .iter()
            .filter(|n| {
                n.kind == NoteKind::Diagnosis
                    && n.status == NoteStatus::Open
                    && (n.orphaned || n.range.start == n.range.end)
            })
            .map(|n| n.id)
            .collect();
        for id in &doomed_diagnoses {
            self.doc.set_note_status(*id, NoteStatus::Dismissed);
            self.doc
                .journal_mut()
                .record_event(strop_core::journal::JournalEvent::CardClosed {
                    t: strop_core::journal::now_ms(),
                    id: *id,
                    resolved: false,
                });
            if self.focus.active_id() == Some(*id) {
                self.focus = CardFocus::Idle;
            }
        }
        if !doomed_diagnoses.is_empty() {
            self.mark_dirty();
            self.bump_activity();
            cx.notify();
        }

        // Then the writer notes — their text migrates to the compost tail.
        if self.focus.active_id().is_some_and(|id| self.note_is_doomed(id)) {
            self.focus = CardFocus::Idle;
        }
        self.perform_orphan_migrations(cx);

        if self.doc.len_bytes() != len_before {
            let caret = self.doc.len_bytes().saturating_sub(tail);
            self.set_cursor(caret, false, cx);
        }
    }

    /// Clicking an off-screen pill ("N above" / "N below") reveals the NEAREST
    /// hidden card in that direction. It reads the SAME `MarginLayout` the pill
    /// counted — one source of truth, so the count and what the click can reach
    /// can never diverge (the bug class that left pills dead, or scrolling to a
    /// door-suppressed non-card). Two reveals, per how the card hid: an anchor
    /// that scrolled off-screen → scroll JUST enough to bring it to the near edge
    /// (one more card into view, never a full page); a card packing pushed out
    /// while its anchor stays on-screen → SELECT it, so the packer's Pass 3
    /// forces it fully into the lane (scrolling can't help — its anchor already
    /// shows). Either way, the pill always does something.
    pub(super) fn reveal_offscreen(&mut self, below: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let vp_h = f32::from(frame.viewport_height);
        let max_scroll = f32::from(frame.max_scroll());
        let layout = self.margin_cards(true);
        let refs = if below { layout.below } else { layout.above };
        // Nearest in the direction: smallest anchor_y for "below" (closest to the
        // bottom edge), largest for "above" (closest to the top edge).
        let target = if below {
            refs.into_iter().min_by(|a, b| a.anchor_y.total_cmp(&b.anchor_y))
        } else {
            refs.into_iter().max_by(|a, b| a.anchor_y.total_cmp(&b.anchor_y))
        };
        let Some(target) = target else { return };
        if target.anchor_culled {
            let t = px(reveal_scroll(target.anchor_y, vp_h, max_scroll, below));
            if t != self.scroll_top {
                self.scroll_top = t;
                cx.notify();
            }
        } else {
            // Anchor on-screen but packed off: select it so Pass 3 brings the
            // (now active) card fully into the lane next frame.
            self.select_card(target.id, window, cx);
            cx.notify();
        }
    }
}

pub(super) struct MarginLayout {
    /// Cards to render — packed and at least partly in view.
    pub(super) cards: Vec<MarginCard>,
    /// Open cards hidden above / below the viewport — the SINGLE source of truth
    /// for both the edge-count pills AND `reveal_offscreen` (so a pill can never
    /// read "1 below" yet do nothing: the count is `below.len()` and clicking it
    /// navigates to `below`'s nearest entry). Each carries enough to navigate
    /// there. A card never vanishes without a trace (DESIGN principle 2).
    /// Door-held cards are NOT here; the rail (render_margin_rail) owns those.
    pub(super) above: Vec<OffscreenRef>,
    pub(super) below: Vec<OffscreenRef>,
    /// A closed-fan diagnosis selected through its prose mark. It is painted
    /// by the live card renderer but never enters placement or edge counts.
    pub(super) glance: Option<MarginCard>,
}

/// An open card hidden past a viewport edge — enough to NAVIGATE to it, not just
/// tally it. `anchor_y` is the anchor's content-space y. `anchor_culled`
/// distinguishes the two ways a card hides, which need different reveals:
/// `true` = the anchor itself scrolled off-screen → reveal by SCROLLING to it;
/// `false` = the anchor is on-screen but packing pushed the card out → reveal by
/// SELECTING it (the packer's Pass 3 then forces the active card into view).
/// Deriving both pills and reveal from these kills the "count vs. reach computed
/// from different filters" bug class (the dead-pill + wrong-target findings).
#[derive(Clone, Copy)]
pub(super) struct OffscreenRef {
    pub(super) id: u64,
    pub(super) anchor_y: f32,
    pub(super) anchor_culled: bool,
}

#[derive(Clone)]
pub(super) struct MarginCard {
    pub(super) id: u64,
    pub(super) top: f32,
    /// The anchor's content-space y (scroll-independent) — kept so a card the
    /// packer later pushes off-screen can still be navigated to by reveal.
    pub(super) anchor_y: f32,
    pub(super) height: f32,
    pub(super) body: String,
    pub(super) active: bool,
    pub(super) kind: NoteKind,
    pub(super) title: String,
    pub(super) level: String,
    /// Anchor lost in a checkpoint restore (see `Annotation::orphaned`): the
    /// label gains a quiet "· detached" so a card sitting at a best-effort
    /// offset never reads as confidently anchored.
    pub(super) orphaned: bool,
    /// A diagnosis whose flagged text was edited since it was raised — greyed
    /// as "unverified" (Annotation::unverified). Always false for writer notes.
    pub(super) unverified: bool,
    /// Which AI pass raised it (0 for writer notes) — the recency the full-size
    /// budget sorts by when a crowded lane recedes older passes.
    pub(super) pass_id: u64,
    /// Over the lane's full-size budget: render as a one-line card at the
    /// anchor (title only, muted) instead of the full card. Never true for
    /// writer notes or the selected card; `height` is COLLAPSED_CARD_H.
    pub(super) collapsed: bool,
    /// `Some(record_id)` = this is the caret-block's provenance one-liner
    /// (08 §2): muted machine bookkeeping, no card fill, carrying the quiet
    /// Put back verb. `body` holds the one-liner text.
    pub(super) provenance: Option<u64>,
    /// When the note was created, UNIX seconds (`Annotation::created_unix`) — the
    /// writer-note caption's data (C3, messenger grammar). 0 for provenance rows.
    pub(super) created_unix: i64,
}

/// A writer note's creation MOMENT, messenger-style (C3, papercuts §3): a
/// timezone-free elapsed label while fresh, then the strip's quiet relative
/// date for older ones ("Yesterday", "Tue 1 Jul"). Pure over its inputs so the
/// caption formatter is unit-testable headlessly. Review finding 8: local civil
/// time is deferred until the project accepts a time dependency.
pub(super) fn note_moment_label(created_unix: i64, now_secs: i64) -> String {
    let elapsed = now_secs.saturating_sub(created_unix).max(0);
    if elapsed < 60 {
        "now".into()
    } else if elapsed < 3600 {
        format!("{} min", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("{} h", elapsed / 3600)
    } else {
        strip::date_label(created_unix, now_secs)
    }
}

/// A note card's header caption. A DIAGNOSIS keeps its level word (that *is*
/// data); a WRITER NOTE shows its creation moment (C3 — the category noun
/// "Note" told the writer nothing her warm card and own words didn't). A lost
/// anchor adds the quiet "· detached" either way.
pub(super) fn note_card_label(
    is_diagnosis: bool,
    level: &str,
    orphaned: bool,
    created_unix: i64,
    now_secs: i64,
) -> String {
    let base = if is_diagnosis {
        if level.is_empty() {
            "Diagnosis".to_owned()
        } else {
            level.to_owned()
        }
    } else {
        note_moment_label(created_unix, now_secs)
    };
    if orphaned {
        format!("{base} · detached")
    } else {
        base
    }
}

/// UI boundary for the visual rig's frozen clock; the label grammar above
/// remains pure, while still screenshots keep their constant caption.
pub(super) fn note_card_label_for_ui(
    is_diagnosis: bool,
    level: &str,
    orphaned: bool,
    created_unix: i64,
    now_secs: i64,
) -> String {
    if !is_diagnosis && test_still() {
        if orphaned {
            "00:00 · detached".into()
        } else {
            "00:00".into()
        }
    } else {
        note_card_label(is_diagnosis, level, orphaned, created_unix, now_secs)
    }
}

/// Hash a card's identity-for-height: kind + title + body. Immutable for a
/// diagnosis; for a note it changes only at a composer commit — so a cache hit
/// means the stored measured height is still exact.
pub(super) fn card_height_key(kind: NoteKind, title: &str, body: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    matches!(kind, NoteKind::Diagnosis).hash(&mut h);
    title.hash(&mut h);
    body.hash(&mut h);
    h.finish()
}

/// A margin card's placement inputs: its anchor target (viewport-space top it
/// wants), measured height, whether it's a hard PIN (a writer note or the
/// active card — holds its anchor) and whether it's the ACTIVE/selected card.
#[derive(Clone, Copy, Debug)]
pub(super) struct PlaceItem {
    pub(super) anchor: f32,
    pub(super) height: f32,
    pub(super) pin: bool,
    pub(super) active: bool,
}

/// Place margin cards in ONE pass and return each card's top (viewport-space),
/// in input order. Items come in document/anchor order. Three guarantees,
/// pinned down by the packer proptests:
///
/// 1. no two cards EVER overlap (the writer's never-overlap rule, no excuses);
/// 2. every card sits at/below `floor` (never under the titlebar) — EXCEPT a
///    card the active card displaced upward off the top edge, which the caller
///    culls into the `above` count (so it is never painted under the titlebar);
/// 3. the ACTIVE card lies fully within `[floor, viewport_bottom]` whenever
///    its height fits there — UNCONDITIONALLY, even when a pinned writer note
///    competes for the slack above it: the focused card wins the lane.
///
/// Mechanics: writer notes (Layer A) and the active card hold their anchors;
/// inactive diagnoses (Layer B) yield around them. The active card's anchor is
/// first clamped UP so the whole card fits the viewport (the "selected card ran
/// off the bottom edge" bug). A floor+downward sweep gives the non-overlap
/// guarantee; a pull-up then slides the rigid run of movable cards above each
/// pin up into existing slack only. Pass 3 then re-clamps the active card into
/// view if a competing pin pushed it below, and shoves the run above it UP to
/// stay clear — displacing (and honestly counting) rather than overlapping.
pub(super) fn place_margin_cards(items: &[PlaceItem], floor: f32, viewport_bottom: f32, gap: f32) -> Vec<f32> {
    let n = items.len();
    // Anchor targets (floored); the active card is clamped up to fit the lane.
    let anchor: Vec<f32> = items
        .iter()
        .map(|it| {
            let a = it.anchor.max(floor);
            if it.active {
                (viewport_bottom - it.height - CARD_BOTTOM_MARGIN).min(a).max(floor)
            } else {
                a
            }
        })
        .collect();
    // Pass 1 — floor + downward no-overlap sweep.
    let mut top = vec![floor; n];
    let mut bottom = floor;
    for i in 0..n {
        top[i] = anchor[i].max(bottom);
        bottom = top[i] + items[i].height + gap;
    }
    // Pass 2 — raise each pin toward its anchor, COMPRESSING the movable run
    // directly above it into its internal slack (not a rigid slide — that left
    // loose gaps between spread-out cards unused and stranded the selected card
    // off the bottom edge). A pin never rises past the floor or a pinned note
    // above it. Bottom-up so a lower pin makes room before a higher one runs.
    for i in (0..n).rev() {
        if !items[i].pin || top[i] <= anchor[i] {
            continue;
        }
        // The movable run directly above pin i is [k, i); `base` is the floor or
        // the bottom of the nearest pin above (which holds its own anchor).
        let mut k = i;
        while k > 0 && !items[k - 1].pin {
            k -= 1;
        }
        let base = if k > 0 {
            top[k - 1] + items[k - 1].height + gap
        } else {
            floor
        };
        let need: f32 = items[k..i].iter().map(|it| it.height + gap).sum();
        // Highest pin i may sit: its anchor, unless the run above needs the room
        // (then it sits just low enough that the run still clears the floor).
        top[i] = anchor[i].max(base + need).min(top[i]);
        // Pack the run beneath it: keep each card where it is when there's slack,
        // push it up only as far as avoiding overlap demands.
        let mut limit = top[i];
        for j in (k..i).rev() {
            let cap = limit - items[j].height - gap;
            if top[j] > cap {
                top[j] = cap;
            }
            limit = top[j];
        }
    }
    // Pass 3 — the active card MUST be fully in view: it is what the writer is
    // looking at right now. Passes 1-2 can still strand it below the fold when a
    // pinned writer note above eats the slack (the old guarantee-3 carve-out).
    // The focused card wins WITHOUT overlapping anything (the never-overlap rule
    // holds): re-clamp its top up into [floor, viewport_bottom - height], then
    // shove the run directly above it UP to stay clear. A card shoved past the
    // floor is off the top edge — the caller culls it into the honest `above`
    // count (it becomes "N above", never overlapped, never over the titlebar).
    if let Some(a) = items.iter().position(|it| it.active) {
        let ceil = (viewport_bottom - items[a].height - CARD_BOTTOM_MARGIN).max(floor);
        if top[a] > ceil {
            top[a] = ceil;
        }
        // Cascade upward: each card above keeps clear of the one below it, the
        // active card being the fixed lower bound. Cards run off the top as
        // needed (they get culled + counted, not clipped or overlapped).
        let mut limit = top[a];
        for i in (0..a).rev() {
            let cap = limit - items[i].height - gap;
            if top[i] > cap {
                top[i] = cap;
            }
            limit = top[i];
        }
    }
    top
}

/// Where a packed card sits relative to the viewport: rendered (`Shown`), or
/// rolled into the above/below edge count. PURE GEOMETRY — a card shows iff at
/// least one line of it overlaps the viewport. No `active` special case: the
/// packer (Pass 3) guarantees the active card is in view, so it shows by
/// geometry like everything else; and if it somehow can't fit (taller than the
/// lane) this counts it honestly instead of lying "Shown" while it's off-screen.
/// That honesty is what keeps the "N above / N below" counts trustworthy
/// (nothing vanishes) and what reveal_offscreen relies on to find a card.
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub(super) enum CardSlot {
    Shown,
    Above,
    Below,
}

pub(super) fn card_slot(top: f32, height: f32, vp_top: f32, vp_bottom: f32) -> CardSlot {
    if top + height > vp_top + CARD_LINE_H && top < vp_bottom - CARD_LINE_H {
        CardSlot::Shown
    } else if top + height <= vp_top + CARD_LINE_H {
        CardSlot::Above
    } else {
        CardSlot::Below
    }
}

/// The scroll offset that brings a card anchored at content-y `anchor_y` to the
/// NEAR edge of the viewport — just into view, not a page. `below` reveals it at
/// the bottom edge (anchor lands `REVEAL_INSET` above the bottom, leaving room
/// for the card), `above` at the top edge. Clamped to the scrollable range.
/// Pure, so the "pill reveals one more card, never paginates" property is unit-
/// testable: after a `below` reveal the anchor sits near the BOTTOM, not the top.
pub(super) fn reveal_scroll(anchor_y: f32, vp_h: f32, max_scroll: f32, below: bool) -> f32 {
    let target = if below {
        anchor_y - vp_h + REVEAL_INSET
    } else {
        anchor_y - REVEAL_INSET
    };
    target.clamp(0., max_scroll)
}

/// A freshly-landed card's entrance: one decelerating opacity fade over
/// CARD_APPEAR (cubic ease-out ≈ the "enter" token, attention-motion.md §3).
/// `is_new` holds only while the landing pass is inside its fade window
/// (Editor::appearing), so a card scrolled out and back re-mounts WITHOUT
/// replaying the entrance — old content never re-announces itself.
pub(super) fn appear_fade<E: Styled + IntoElement + 'static>(el: E, id: u64, is_new: bool) -> gpui::AnyElement {
    if !is_new {
        return el.into_any_element();
    }
    el.with_animation(
        ("card-appear", id as usize),
        Animation::new(CARD_APPEAR).with_easing(|t| 1. - (1. - t).powi(3)),
        |el, t| el.opacity(t),
    )
    .into_any_element()
}

/// One card's share of a staggered re-pack round: flat 0 through its delay
/// (`delay_frac` of the whole run), then a cubic ease-in-out over the rest —
/// the "standard" in-place token. Pure, so the timing contract (still during
/// the delay, settled at 1, monotone between) is a unit test.
pub(super) fn staggered_ease(t: f32, delay_frac: f32) -> f32 {
    if t <= delay_frac {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    let t = (t - delay_frac) / (1. - delay_frac);
    if t < 0.5 {
        4. * t * t * t
    } else {
        1. - (-2. * t + 2.).powi(3) / 2.
    }
}

/// Diff the lane between two frames: which cards MOVED — present in both with
/// a changed content-space top. `snap` (a scroll frame, a live composer, a
/// typing burst — continuous causes, not discrete re-packs) reports nothing:
/// those frames track 1:1 and must never animate. Newly-appeared ids are not
/// moves (they get the entrance fade); departed ids just drop. Pure, so the
/// tween-vs-snap policy is a unit test, not a feel regression.
pub(super) fn plan_lane_moves(
    prev: &std::collections::HashMap<u64, f32>,
    now: &[(u64, f32)],
    snap: bool,
) -> Vec<(u64, f32, f32)> {
    if snap {
        return Vec::new();
    }
    now.iter()
        .filter_map(|&(id, top)| {
            let from = *prev.get(&id)?;
            ((from - top).abs() > 0.5).then_some((id, from, top))
        })
        .collect()
}

/// Wrap a mid-move card: the sliding mode animates its `top` from the old
/// slot to the CURRENT target (so scroll under a live tween stays 1:1); the
/// reduce_motion mode keeps the card AT the target and fades it in over the
/// same duration instead (its old-slot ghost fades out in render_margin) —
/// travel becomes a cross-fade, never a teleport. The animation is keyed by
/// (id, generation) so a mid-flight re-target restarts the run; note ids stay
/// far below 2^48, so the packed key can't collide.
pub(super) fn move_slide<E: Styled + IntoElement + 'static>(
    el: E,
    id: u64,
    mv: &CardMove,
    target_top: f32,
    reduce_motion: bool,
) -> gpui::AnyElement {
    let key = ("card-move", (id as usize) | ((mv.generation as usize) << 48));
    let total = mv.total();
    let delay_frac = mv.delay.as_secs_f32() / total.as_secs_f32();
    let delta = mv.delta;
    let anim = Animation::new(total).with_easing(move |t| staggered_ease(t, delay_frac));
    if reduce_motion {
        el.with_animation(key, anim, |el, t| el.opacity(t)).into_any_element()
    } else {
        el.with_animation(key, anim, move |el, t| {
            el.top(px((target_top + delta * (1. - t)).max(4.)))
        })
        .into_any_element()
    }
}

/// A card's non-interactive ghost (no id, no listeners — a click lands on
/// whatever is really there): the shared body for the exit fade (departing)
/// and the reduce_motion cross-fade. Mirrors the live card's look — the
/// receded one-liner included — so the fading light reads as the same object,
/// and a collapsed card's ghost never sprawls over its neighbours.
pub(super) fn ghost_card(card: &MarginCard) -> gpui::Div {
    // The provenance one-liner's ghost: the same quiet row, no card fill —
    // its leave is instant in the model, this echo is the 150ms light.
    if card.provenance.is_some() {
        return div()
            .absolute()
            .top(px(card.top.max(4.)))
            .left(px(8.))
            .w(px(MARGIN_WIDTH - 8.))
            .h(px(PROV_CARD_H))
            .flex()
            .items_center()
            .font_family("PT Sans")
            .text_size(px(10.5))
            .text_color(rgb(MUTED_COLOR))
            .child(div().min_w(px(0.)).truncate().child(card.body.clone()));
    }
    let is_diagnosis = card.kind == NoteKind::Diagnosis;
    let base = div()
        .absolute()
        .top(px(card.top.max(4.)))
        .left(px(8.))
        .w(px(MARGIN_WIDTH - 8.))
        .overflow_hidden()
        .rounded(px(if is_diagnosis { 3. } else { 9. }))
        .bg(rgb(if card.unverified {
            STALE_BG
        } else if is_diagnosis {
            DIAGNOSIS_CARD_BG
        } else {
            NOTE_CARD_BG
        }))
        .border_1()
        .border_color(rgb(RULE_COLOR))
        .font_family("PT Serif")
        .text_color(rgb(MUTED_COLOR));
    if card.collapsed {
        return base
            .h(px(COLLAPSED_CARD_H))
            .px(px(8.))
            .py(px(3.))
            .text_size(px(11.))
            .line_height(px(COLLAPSED_CARD_H - 8.))
            .child(div().truncate().child(if card.title.is_empty() {
                card.level.clone()
            } else {
                card.title.clone()
            }));
    }
    // AI fields are untrusted generated plain text. Keep them as direct text
    // children: no Markdown/linkification, HTML interpretation, or action
    // extraction may be introduced here without a new security review.
    base.p(px(8.))
        .text_size(px(13.))
        .line_height(px(CARD_LINE_H))
        .when(is_diagnosis && !card.title.is_empty(), |d| {
            d.child(div().font_weight(FontWeight::BOLD).child(card.title.clone()))
        })
        .child(div().child(card.body.clone()))
}

/// Which open annotation a click at char index `c` activates, given each open
/// note's `(id, start, end)` (anchor covers `[start, end)`). A click snaps to
/// the nearest caret boundary, so a click on the trailing half of the last glyph
/// lands at `c == end` — still on the painted mark. So: prefer the anchor that
/// strictly CONTAINS `c`; failing that, accept one that ENDS exactly at `c`. The
/// containment check runs first, so a back-to-back `[..,c)[c,..)` pair resolves
/// to the second (it contains `c`) and the trailing fallback never double-claims.
/// Pure, so the half-glyph trailing-edge dead-zone is a unit test, not a surprise.
pub(super) fn note_at_char(ranges: &[(u64, usize, usize)], c: usize) -> Option<u64> {
    ranges
        .iter()
        .find(|(_, s, e)| *s <= c && c < *e)
        .or_else(|| ranges.iter().find(|(_, _, e)| *e == c))
        .map(|(id, _, _)| *id)
}

impl Editor {
    /// Shape `text` at the card's inner width and return its REAL wrapped
    /// height (the measurement that replaced the `chars/30` estimate). Embedded
    /// newlines and multi-row wraps are summed; empty text is zero.
    pub(super) fn shape_text_height(window: &Window, text: &str) -> f32 {
        Self::shape_text_height_w(window, text, CARD_INNER_W, false)
    }

    /// Wrapped height of `text` at a given inner width, in PT Serif 13 / one
    /// shaped row per painted row. Committed body text wraps at `CARD_INNER_W`;
    /// the live composer wraps at the narrower `COMPOSER_INNER_W` (its box has
    /// padding), so its reservation matches what it paints. `bold` MUST match the
    /// paint weight: a diagnosis title is painted bold, and bold advances are
    /// wider, so measuring it normal-weight under-reserves a row at the wrap
    /// boundary and the next card overlaps it — measure exactly what we paint.
    pub(super) fn shape_text_height_w(window: &Window, text: &str, width: f32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        let s = SharedString::from(text.to_owned());
        let mut font = gpui::font("PT Serif");
        if bold {
            font.weight = FontWeight::BOLD;
        }
        let run = TextRun {
            len: s.len(),
            font,
            color: rgb(TEXT_COLOR).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        match window
            .text_system()
            .shape_text(s, px(13.), &[run], Some(px(width)), None)
        {
            Ok(lines) => lines
                .iter()
                .map(|l| f32::from(l.size(px(CARD_LINE_H)).height))
                .sum(),
            Err(_) => CARD_LINE_H,
        }
    }

    /// A card's painted height: chrome + a wrapped title (diagnoses only) + a
    /// wrapped body, with at least `min_body_rows` of body/composer room.
    pub(super) fn measure_card_height(window: &Window, title: &str, body: &str, min_body_rows: f32) -> f32 {
        let body_h = Self::shape_text_height(window, body).max(min_body_rows * CARD_LINE_H);
        // The title is painted BOLD (diagnoses only) — measure it bold to match.
        let title_h = Self::shape_text_height_w(window, title, CARD_INNER_W, true);
        CARD_CHROME_H + title_h + body_h
    }

    /// Measure-and-cache every open card's height while the window's text system
    /// is in hand (called from `render`), so `margin_cards`'s placement runs on
    /// real extents, not estimates. Committed/immutable content is cached by
    /// hash; the one actively-composed note is measured live each frame from its
    /// composer (its text changes every keystroke, so it can't be cached).
    pub(super) fn refresh_card_heights(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The live card is the one being COMPOSED (not merely selected): its id
        // and its draft text come from the same `Composing` variant, so the
        // live height can't be measured against the wrong card.
        let composing_id = self.focus.composing_id();
        let live = self.focus.input().map(|i| i.read(cx).content.clone());
        // Collect specs first: can't hold a `doc` borrow while mutating the cache.
        let specs: Vec<(u64, NoteKind, String, String)> = self
            .doc
            .notes()
            .open()
            .map(|n| (n.id, n.kind, n.title.clone(), n.body.clone()))
            .collect();
        self.lane.active_card_height = None;
        for (id, kind, title, body) in specs {
            let is_diag = kind == NoteKind::Diagnosis;
            if Some(id) == composing_id && !is_diag {
                // The live composer wraps at its (narrower) box width and adds
                // the box's own vertical chrome; reserve exactly that so the
                // growing field never clips or overlaps the card below.
                let body = live.as_deref().unwrap_or("");
                let body_h = Self::shape_text_height_w(window, body, COMPOSER_INNER_W, false)
                    .max(2. * CARD_LINE_H);
                self.lane.active_card_height = Some(CARD_CHROME_H + body_h + COMPOSER_BOX_CHROME);
                continue;
            }
            let key = card_height_key(kind, &title, &body);
            self.lane.card_heights.entry(key).or_insert_with(|| {
                let (t, min_rows) = if is_diag { (title.as_str(), 0.) } else { ("", 1.) };
                Self::measure_card_height(window, t, &body, min_rows)
            });
        }
    }

    /// Build the margin cards: door-filter the open notes, measure + place them
    /// (`place_margin_cards`), and — when `cull` is set (the wide lane) — drop
    /// those whose anchor is off-screen or that packing pushed out of view,
    /// reporting their counts as honest `above`/`below` edges so nothing
    /// vanishes silently. `cull = false` (the narrow drawer) returns every open
    /// card with no edge counts; the drawer ignores positions.
    pub(super) fn margin_cards(&self, cull: bool) -> MarginLayout {
        let Some(frame) = self.last_frame.as_ref() else {
            return MarginLayout {
                cards: Vec::new(),
                above: Vec::new(),
                below: Vec::new(),
                glance: None,
            };
        };
        let rope = self.doc.rope();
        let len = self.doc.len_bytes();
        let mut cards: Vec<MarginCard> = Vec::new();
        // Open cards hidden above / below the viewport — surfaced as edge pills
        // AND navigated by reveal_offscreen (one source of truth).
        let mut above: Vec<OffscreenRef> = Vec::new();
        let mut below: Vec<OffscreenRef> = Vec::new();
        let mut glance = None;
        // The door (DESIGN §4.4): drafting hides the editor's cards (the
        // writer's own notes stay); reviewing shows them, but suppresses
        // copy-level cards while a developmental one is still open (the
        // mandatory altitude order). Either way the held-back count surfaces
        // in the rail (render_margin_rail) — nothing vanishes silently.
        let drafting = self.drafting;
        let has_dev = !drafting
            && self
                .doc
                .notes()
                .open()
                .any(|n| n.kind == NoteKind::Diagnosis && n.level == "developmental");
        for n in self.doc.notes().open() {
            // The SELECTED card is exempt from the door: clicking a diagnosis is
            // an explicit attention act that overrides the altitude-order hold
            // (and mirrors the anchor-cull exemption below) — otherwise the click
            // would light the anchor while the card stayed suppressed, a
            // highlight with no card (the reported "click shows no card" bug).
            let active = self.focus.active_id() == Some(n.id);
            if !active && !note_surfaces(n.kind, &n.level, drafting, has_dev) {
                continue;
            }
            let byte = rope.char_to_byte(n.range.start.min(rope.len_chars())).min(len);
            let Some(pos) = frame.position_of(byte, false) else {
                continue;
            };
            let desired =
                f32::from(frame.bounds.origin.y) + f32::from(pos.y) - f32::from(frame.scroll_top);
            let is_diag = n.kind == NoteKind::Diagnosis;
            // Cull to the viewport: a card whose ANCHOR is off-screen doesn't
            // belong in the lane — it would pile at the floor (the scroll-pileup
            // bug) and attribute to nothing visible. The active card is exempt:
            // you're working it, so it stays even if its anchor scrolled away.
            let vp_top = f32::from(frame.bounds.origin.y);
            let vp_bot = vp_top + f32::from(frame.viewport_height);
            if cull
                && !active
                && (desired < vp_top - CARD_OVERSCAN || desired > vp_bot + CARD_OVERSCAN)
            {
                // Anchor itself off-screen → reveal by scrolling to anchor_y.
                let r = OffscreenRef {
                    id: n.id,
                    anchor_y: f32::from(pos.y),
                    anchor_culled: true,
                };
                if desired < vp_top {
                    above.push(r);
                } else {
                    below.push(r);
                }
                continue;
            }
            // Real MEASURED height (refresh_card_heights), never an estimate.
            // The active composer rides a live field; every other card reads the
            // content-hash cache, with a one-frame char-count fallback for a
            // brand-new card the refresh hasn't measured yet.
            let height = if self.focus.composing_id() == Some(n.id) {
                self.lane.active_card_height
                    .unwrap_or(CARD_CHROME_H + 2. * CARD_LINE_H)
            } else {
                let key = card_height_key(n.kind, &n.title, &n.body);
                self.lane.card_heights.get(&key).copied().unwrap_or_else(|| {
                    let body_rows = (n.body.chars().count() as f32 / 30.)
                        .ceil()
                        .max(if is_diag { 0. } else { 1. });
                    let title_rows = if is_diag && !n.title.is_empty() {
                        (n.title.chars().count() as f32 / 30.).ceil()
                    } else {
                        0.
                    };
                    CARD_CHROME_H + (title_rows + body_rows) * CARD_LINE_H
                })
            };
            let card = MarginCard {
                id: n.id,
                top: desired,
                anchor_y: f32::from(pos.y),
                height,
                body: n.body.clone(),
                active,
                kind: n.kind,
                title: n.title.clone(),
                level: n.level.clone(),
                orphaned: n.orphaned,
                unverified: n.unverified,
                pass_id: n.pass_id,
                collapsed: false,
                provenance: None,
                created_unix: n.created_unix,
            };
            if drafting && active && is_diag {
                glance = Some(card);
            } else {
                cards.push(card);
            }
        }
        // The caret-block's provenance one-liner (08 §2; surfaces-attention
        // 5): a packer citizen beside the real cards, shown only after the
        // caret has RESTED inside a parked block one caret-blink. Muted
        // machine bookkeeping — no card fill — carrying the quiet Put back.
        // Anchor order is kept so the placement pass stacks it honestly.
        if let Some((rec_id, since)) = self.prov_rest
            && since.elapsed() >= PROV_REST_DELAY
            && let Some(rec) = self
                .doc
                .provenance()
                .records()
                .iter()
                .find(|r| r.id == rec_id)
        {
            let byte = rope.char_to_byte(rec.range.start.min(rope.len_chars())).min(len);
            if let Some(pos) = frame.position_of(byte, false) {
                let desired = f32::from(frame.bounds.origin.y) + f32::from(pos.y)
                    - f32::from(frame.scroll_top);
                let date = strip::date_label(
                    rec.parked_unix,
                    strop_core::journal::now_ms() / 1000,
                );
                // The quote is a TRAILING fragment: keep its tail so the
                // one-liner's date and verb survive the lane's width.
                let quote: String = {
                    let tail: Vec<char> = rec.origin_quote.chars().rev().take(24).collect();
                    tail.into_iter().rev().collect()
                };
                cards.push(MarginCard {
                    id: PROV_ID_FLAG | rec_id,
                    top: desired,
                    anchor_y: f32::from(pos.y),
                    height: PROV_CARD_H,
                    body: format!("from \u{201C}\u{2026}{quote}\u{201D} · {date}"),
                    active: false,
                    kind: NoteKind::Note,
                    title: String::new(),
                    level: String::new(),
                    orphaned: false,
                    unverified: false,
                    pass_id: 0,
                    collapsed: false,
                    provenance: Some(rec_id),
                    created_unix: 0,
                });
                cards.sort_by(|a, b| a.top.total_cmp(&b.top));
            }
        }
        // The full-size budget (FULL_DIAGNOSIS_CAP): among the diagnoses that
        // made it into THIS lane, the newest few render full and older passes
        // RECEDE to a one-line card at their anchor — present, clickable,
        // smaller. Counted lane-local (after the anchor cull) so a crowded page
        // elsewhere never shrinks this one, and never hidden: every flagged
        // passage in view keeps a visible card (the honesty invariant; a
        // squiggle with no card reads as a bug, and was reported as one). The
        // selected card is exempt, so clicking a receded card expands it. Lane
        // presentation only — the narrow drawer (cull=false) lists all cards.
        if cull {
            let surfaced: Vec<(u64, u64)> = cards
                .iter()
                .filter(|c| c.kind == NoteKind::Diagnosis && !c.active)
                .map(|c| (c.id, c.pass_id))
                .collect();
            let receded = oldest_beyond_cap(&surfaced, FULL_DIAGNOSIS_CAP);
            for card in &mut cards {
                if receded.contains(&card.id) {
                    card.collapsed = true;
                    card.height = COLLAPSED_CARD_H;
                }
            }
        }
        // Place them in one pass (see `place_margin_cards`): writer notes and
        // the active card hold their anchors, inactive diagnoses yield around
        // them, the selected card is kept fully in view, and no two overlap.
        // `top` currently holds each card's anchor target.
        let floor = self.margin_card_floor();
        let viewport_bottom = f32::from(frame.bounds.origin.y + frame.viewport_height);
        let items: Vec<PlaceItem> = cards
            .iter()
            .map(|c| PlaceItem {
                anchor: c.top,
                height: c.height,
                pin: c.kind == NoteKind::Note || c.active,
                active: c.active,
            })
            .collect();
        for (card, top) in cards
            .iter_mut()
            .zip(place_margin_cards(&items, floor, viewport_bottom, MARGIN_GAP))
        {
            card.top = top;
        }
        if !cull {
            return MarginLayout { cards, above, below, glance };
        }
        // Packing can shove an on-screen-anchored card off an edge (the active
        // card wins the bottom slot and displaces the run above it up; or a run
        // below an active card overflows the bottom). Record those, never clip
        // them silently: keep only cards with a real slice in view, capture the
        // rest as off-screen refs (anchor_culled = false → reveal by selecting,
        // since their anchor is on-screen and scrolling won't help).
        let vp_top = f32::from(frame.bounds.origin.y);
        let vp_bottom = f32::from(frame.bounds.origin.y + frame.viewport_height);
        let mut visible = Vec::with_capacity(cards.len());
        for card in cards {
            let packed_off = OffscreenRef {
                id: card.id,
                anchor_y: card.anchor_y,
                anchor_culled: false,
            };
            // A card Pass 3 pushed above the floor (to clear the active card) is
            // off the TOP — count it, don't paint it over the titlebar. (Pass 3
            // only moves cards up, so `top < floor` uniquely marks the displaced.)
            if card.top < floor - 0.5 {
                above.push(packed_off);
                continue;
            }
            match card_slot(card.top, card.height, vp_top, vp_bottom) {
                CardSlot::Shown => visible.push(card),
                CardSlot::Above => above.push(packed_off),
                CardSlot::Below => below.push(packed_off),
            }
        }
        MarginLayout {
            cards: visible,
            above,
            below,
            glance,
        }
    }

    /// Render pre-pass (once per frame, before `render_margin`): diff the
    /// packed lane against the previous frame and start, re-target, or expire
    /// the re-pack slides (`moving`). One rule decides tween vs. snap: a
    /// DISCRETE re-pack in a still lane slides (a card resolved, a pass
    /// landed, a selection expanded — object constancy pays); any CONTINUOUS
    /// cause — scroll, a live composer growing, a typing burst reflowing
    /// anchors — tracks 1:1 and clears all motion (never animate against the
    /// writer's own movement, never mid-burst; attention-motion.md §2-3).
    pub(super) fn update_lane_motion(&mut self, cx: &mut Context<Self>) {
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let scroll = f32::from(frame.scroll_top);
        let scrolled = (scroll - self.lane.scroll).abs() > 0.5;
        self.lane.scroll = scroll;
        let viewport = (
            f32::from(frame.bounds.size.width),
            f32::from(frame.viewport_height),
        );
        let resized = (viewport.0 - self.lane.viewport.0).abs() > 0.5
            || (viewport.1 - self.lane.viewport.1).abs() > 0.5;
        self.lane.viewport = viewport;
        let layout = self.margin_cards(true);
        // Content-space tops (scroll added back), so a pure scroll diffs to
        // zero and only real re-packs register.
        let now_tops: Vec<(u64, f32)> =
            layout.cards.iter().map(|c| (c.id, c.top + scroll)).collect();
        // Finished slides settle; a card that left the lane drops its motion
        // state (so a later return can never replay a stale move).
        let present: std::collections::HashSet<u64> =
            now_tops.iter().map(|&(id, _)| id).collect();
        self.lane.moving
            .retain(|id, mv| present.contains(id) && mv.start.elapsed() < mv.total());
        self.lane.tops.retain(|id, _| present.contains(id));
        // A lane diff caused by CARET TRAVEL — the provenance row appearing,
        // leaving, or re-anchoring to another scrap — snaps: never animate
        // against the writer's own continuous movement (surfaces-attention 5).
        let prov_now = layout
            .cards
            .iter()
            .find_map(|c| c.provenance.map(|_| c.id));
        let prov_changed = prov_now != self.lane.prov_last;
        self.lane.prov_last = prov_now;
        let recovery_now = self.ai_recovery_visible();
        let recovery_changed = recovery_now != self.lane.recovery_last;
        self.lane.recovery_last = recovery_now;
        let snap = scrolled
            || resized
            || prov_changed
            || recovery_changed
            || self.focus.composing_id().is_some()
            || self.typing_burst_live()
            // The margin is hidden under the reading room: keep its tops
            // current but never start motion — `lane.moves_started` stays
            // unchanged across open→react→escape (N6; S11 transient rule).
            || self.cold_read.is_some();
        if snap {
            self.lane.moving.clear();
            self.lane.tops = now_tops.into_iter().collect();
            return;
        }
        let mut moves = plan_lane_moves(&self.lane.tops, &now_tops, false);
        // Stagger top-down by destination, capped so a long train stays one
        // brisk gesture, not a slow wave.
        moves.sort_by(|a, b| a.2.total_cmp(&b.2));
        let reduce = self.config.reduces_motion();
        let mut started = false;
        for (i, &(id, from, to)) in moves.iter().enumerate() {
            // The provenance one-liner only FADES, never slides — a re-pack
            // that would move it just re-places it (surfaces-attention 5).
            if id & PROV_ID_FLAG != 0 {
                continue;
            }
            started = true;
            if let Some(mv) = self.lane.moving.get_mut(&id) {
                // Mid-flight and the pack moved again: head for the new
                // target from the currently-DISPLAYED spot (no snap-back),
                // on a fresh animation run. The old-slot ghost (reduce
                // mode) is dropped — a churning lane earns less light.
                let displayed = mv.to + mv.delta * (1. - mv.eased(mv.start.elapsed()));
                mv.delta = displayed - to;
                mv.to = to;
                mv.start = Instant::now();
                mv.delay = Duration::ZERO;
                mv.generation += 1;
                mv.ghost = None;
                continue;
            }
            // reduce_motion: travel becomes a cross-fade — snapshot the card
            // at its old slot (content-space top; render re-anchors it to the
            // live scroll) to fade out under the live card fading in.
            let ghost = reduce
                .then(|| {
                    layout.cards.iter().find(|c| c.id == id).map(|c| {
                        let mut g = c.clone();
                        g.top = from;
                        g
                    })
                })
                .flatten();
            self.lane.moves_started += 1;
            self.lane.moving.insert(
                id,
                CardMove {
                    delta: from - to,
                    to,
                    start: Instant::now(),
                    delay: MOVE_STAGGER * (i as u32).min(MOVE_STAGGER_CAP),
                    generation: 0,
                    ghost,
                },
            );
        }
        for (id, top) in now_tops {
            self.lane.tops.insert(id, top);
        }
        // One nudge after the longest slide lands: with_animation stops
        // requesting frames at t=1, so without this a finished entry would
        // linger until the next natural frame (and could replay if its card
        // re-mounts after a door toggle).
        if started {
            let wait = self.lane.moving.values().map(CardMove::total).max().unwrap_or(CARD_MOVE)
                + Duration::from_millis(60);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |editor: &mut Editor, cx| {
                    editor
                        .lane.moving
                        .retain(|_, mv| mv.start.elapsed() < mv.total());
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Width the column and note lane actually have to live in: the viewport
    /// MINUS the CSD shadow gutter on each untiled edge. Client decorations
    /// inset the content by `CSD_GUTTER` a side, so the raw viewport overcounts
    /// by ~44px on a floating window — the bug that let the lane overrun the
    /// content's right edge and clip the cards. Tiled/server windows have no
    /// gutter, so this is just the viewport there (why the tiled rig missed it).
    pub(super) fn content_width(&self, window: &Window) -> f32 {
        let vw = f32::from(window.viewport_size().width);
        match window.window_decorations() {
            Decorations::Client { tiling } => {
                let l = if tiling.left { 0. } else { CSD_GUTTER };
                let r = if tiling.right { 0. } else { CSD_GUTTER };
                vw - l - r
            }
            Decorations::Server => vw,
        }
    }

    pub(super) fn margin_fits(&self, window: &Window) -> bool {
        if self.history_view.is_some() {
            return false; // history displaces the lane wholesale
        }
        let cw = self.content_width(window);
        let (left, w) = self.column_frame(window);
        cw - (left + w) >= NOTE_LANE_TOTAL
    }

    /// The door rail's count, when it has something to hold: drafting hides the
    /// editor's diagnoses ("N resting"); reviewing holds copy-level cards under
    /// an open developmental one ("N copy-level"). The DOOR is the only thing
    /// the rail counts — the full-size budget never hides a card (over-budget
    /// ones recede to one-line cards, still in the lane), so it owes the rail
    /// nothing. `None` means the rail stands down — a quiet margin.
    pub(super) fn margin_rail_count(&self) -> Option<usize> {
        self.door_chip_count().map(|(n, _)| n)
    }

    /// Cheap emptiness predicate for `lane_has_content`: would ANY open note
    /// surface as a margin card right now? Mirrors `margin_cards`'s door filter
    /// (drafting hides diagnoses; an open developmental card suppresses copy
    /// ones) but skips positioning and height-estimating every card — work
    /// `column_frame` (several calls per render) never needed just to test
    /// whether the lane is occupied.
    pub(super) fn has_margin_cards(&self) -> bool {
        if self.last_frame.is_none() {
            return false;
        }
        let drafting = self.drafting;
        let has_dev = !drafting
            && self
                .doc
                .notes()
                .open()
                .any(|n| n.kind == NoteKind::Diagnosis && n.level == "developmental");
        self.doc
            .notes()
            .open()
            .any(|n| note_surfaces(n.kind, &n.level, drafting, has_dev))
    }

    /// Does anything want the right-hand note lane right now? An empty lane
    /// never pulls the column off-centre — the column only shifts in the
    /// service of cards that would otherwise have nowhere to go.
    pub(super) fn lane_has_content(&self) -> bool {
        self.has_margin_cards()
            || self.margin_rail_count().is_some()
            || self.ai_recovery_visible()
    }

    /// Shared top ownership for every object in the wide margin lane.
    pub(super) fn margin_floor(&self) -> f32 {
        BAR_HEIGHT
            + 8.
            + if self.ai_recovery_visible() {
                AI_RECOVERY_WIDE_H + AI_RECOVERY_GAP
            } else {
                0.
            }
    }

    pub(super) fn margin_card_floor(&self) -> f32 {
        self.margin_floor()
            + if self.margin_rail_count().is_some() { 30. } else { 0. }
    }

    /// The prose column's geometry — (left inset, width) — as a function of
    /// viewport width. This is the no-jump invariant in code: at rest the
    /// column is CENTRED (rhyming with the centred omnibox), and it stays
    /// centred while the right margin can host the note lane. The outline never
    /// enters this — it overlays, so toggling it can't move the column — and
    /// resizing slides everything continuously with no breakpoint snap.
    ///
    /// - No notes (or history): centred at every width.
    /// - Notes, WIDE: still centred — the lane lives in the right margin.
    /// - Notes, NARROWING: once centring would push the lane off the right
    ///   edge, the column shifts left exactly enough to keep the lane (the two
    ///   formulas meet at the crossover, so no jump), down to COL_LEFT_MIN.
    /// - Notes, NARROW: below that the lane can't fit; notes go to the pill and
    ///   the column stays stuck left (continuous with the shift above).
    pub(super) fn column_frame(&self, window: &Window) -> (f32, f32) {
        // Measured in CONTENT space (the column lives inside the inset content),
        // so centring here lands the column centred in the *visible* window.
        let cw = self.content_width(window);
        let w = COL_MAX_WIDTH.min((cw - 2. * COL_LEFT_MIN).max(DOC_MIN_WIDTH.min(cw)));
        let centred = ((cw - w) / 2.).max(COL_LEFT_MIN);
        if self.history_view.is_some() || !self.lane_has_content() {
            return (centred, w);
        }
        // Keep the lane in the right margin: cap the left inset so the right
        // margin is never smaller than the lane. `shifted` ≤ `centred` exactly
        // when centring's right margin < lane, so `min` gives a seamless
        // centred→shifted handoff; the floor parks it left for the pill.
        let shifted = cw - w - NOTE_LANE_TOTAL;
        (shifted.min(centred).max(COL_LEFT_MIN), w)
    }

    /// The column's right edge in CONTENT space — where the note lane begins.
    /// Derived from `column_frame` (the SAME basis the column is laid out with),
    /// NOT from last frame's `frame.bounds`. That's the fix for two things: the
    /// lane no longer lags the column by a frame during a resize (the jitter —
    /// column + lane now slide as one slab, since the column's width is constant
    /// so nothing reflows), and there's no gutter-offset drift between the fit
    /// check and the actual placement.
    pub(super) fn column_right(&self, window: &Window) -> f32 {
        let (left, w) = self.column_frame(window);
        left + w
    }

    /// Narrow-window composer: the margin (and its in-card composer) is
    /// hidden, so the note body is edited in a bottom strip instead.
    pub(super) fn render_composer_strip(&self) -> Option<impl IntoElement> {
        let input = self.focus.input().cloned()?;
        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .bg(rgb(0xF4F1EA))
                .border_t_1()
                .border_color(rgb(RULE_COLOR))
                // The strip IS the composer's surface: its clicks must never
                // bubble to the root's no-dead-zones resolver (C4) and commit
                // the very field the writer is clicking into.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .px(px(28.))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .font_family("PT Serif")
                .text_size(px(13.))
                .child(div().text_color(rgb(MUTED_COLOR)).child("Note:"))
                .child(div().flex_1().child(input)),
        )
    }

    pub(super) fn render_margin(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.margin_fits(window) {
            return None;
        }
        let col_right = self.column_right(window);
        let MarginLayout {
            mut cards,
            above,
            below,
            glance,
        } = self.margin_cards(true);
        if let Some(glance) = glance {
            cards.push(glance);
        }
        if cards.is_empty() && above.is_empty() && below.is_empty() && self.lane.departing.is_empty() {
            return None;
        }
        // Ghosts of just-resolved cards (departing), painted FIRST so the live
        // lane sits over them: a brief exit fade where the card was, non-
        // interactive (no id, no listeners — a click lands on whatever is
        // really there). In the common uncrowded lane nothing else moves, so
        // the whole gesture is just the card taking its leave.
        let ghosts: Vec<gpui::AnyElement> = self
            .lane.departing
            .iter()
            .map(|(card, _)| {
                ghost_card(card)
                    .with_animation(
                        ("card-depart", card.id as usize),
                        Animation::new(CARD_RESOLVE).with_easing(|t| t * t * t),
                        |el, t| el.opacity(1. - t),
                    )
                    .into_any_element()
            })
            .collect();
        // reduce_motion cross-fades: a moving card's old-slot snapshot fades
        // out under the live card fading in at its new slot — the same "the
        // card went from here to there" information as the slide, with no
        // travel. Snapshots carry CONTENT-SPACE tops; re-anchor to this
        // frame's scroll so even the fading light tracks the text 1:1.
        let scroll_now = self
            .last_frame
            .as_ref()
            .map(|f| f32::from(f.scroll_top))
            .unwrap_or(0.);
        let crossfades: Vec<gpui::AnyElement> = self
            .lane.moving
            .iter()
            .filter_map(|(&id, mv)| {
                let snapshot = mv.ghost.as_ref()?;
                let mut old = snapshot.clone();
                old.top = snapshot.top - scroll_now;
                let key =
                    ("card-move-out", (id as usize) | ((mv.generation as usize) << 48));
                let delay_frac = mv.delay.as_secs_f32() / mv.total().as_secs_f32();
                Some(
                    ghost_card(&old)
                        .with_animation(
                            key,
                            Animation::new(mv.total())
                                .with_easing(move |t| staggered_ease(t, delay_frac)),
                            |el, t| el.opacity(1. - t),
                        )
                        .into_any_element(),
                )
            })
            .collect();
        let (above_n, below_n) = (above.len(), below.len());
        // The margin-chrome law (2026-07-17 arrangement round, amended same
        // day): ONE pill family in TWO fixed rows, sharing the door chip's
        // geometry (18px, full radius, PT Sans 10.5). The above/below count
        // pills CENTER on the cards' column — the pair reads as one
        // vertical axis, top and bottom rhyming (operator adjudication over
        // the right-align draft; the door chip alone holds the corner).
        // Top row rides the padding band — never overlapping a card.
        // Warm fill on the count pills (they count the writer's notes
        // too), cool on the chip — provenance in one glance.
        let chrome_row = self.margin_floor();
        let edge_chip = move |label: String, at_bottom: bool| {
            let pill = div()
                .h(px(18.))
                .flex()
                .items_center()
                .px(px(8.))
                .rounded_full()
                .bg(rgb(CARD_BG))
                .border_1()
                .border_color(rgb(RULE_COLOR))
                .text_size(px(10.5))
                .text_color(rgb(MUTED_COLOR))
                .font_family("PT Sans")
                .child(label);
            let row = div()
                .absolute()
                .left_0()
                .w(px(MARGIN_WIDTH - 8.))
                .flex()
                .justify_center()
                .child(pill);
            if at_bottom {
                row.bottom(px(6.))
            } else {
                row.top(px(chrome_row))
            }
        };
        // Paint the active card LAST so it sits ON TOP of any neighbour it
        // overlaps (GPUI paints siblings in tree order). Tops are unchanged —
        // this is purely z-order: "the selected annotation is always on top."
        if let Some(i) = cards.iter().position(|c| c.active) {
            let active = cards.remove(i);
            cards.push(active);
        }
        // The off-screen-count pills are clickable (issue 2): a click pages the
        // document toward the nearest hidden card that way. Built before the
        // container so each `cx.listener` borrow is its own statement.
        let above_chip = (above_n > 0).then(|| {
            edge_chip(format!("{above_n} above"), false)
                .cursor(CursorStyle::PointingHand)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        editor.reveal_offscreen(false, window, cx);
                    }),
                )
        });
        let below_chip = (below_n > 0).then(|| {
            edge_chip(format!("{below_n} below"), true)
                .cursor(CursorStyle::PointingHand)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        editor.reveal_offscreen(true, window, cx);
                    }),
                )
        });
        let reduce_motion = self.config.reduces_motion();
        let lane_left = col_right + MARGIN_GAP;
        // The wall-clock second, read ONCE for the whole lane (V13c) — every
        // card's caption dates against the same "now", instead of each card
        // re-reading the clock per frame.
        let now_secs = strop_core::journal::now_ms() / 1000;
        Some(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(lane_left))
                .w(px(MARGIN_WIDTH))
                // Scroll is handled once at the document root (see `render`): a
                // wheel anywhere over the document surface — prose, gutters, this
                // lane, the whitespace beyond it — scrolls the one document. No
                // per-element wheel handler here (it would double-fire via bubble).
                .children(ghosts)
                .children(crossfades)
                .children(cards.into_iter().map(|card| {
                    let MarginCard {
                        id,
                        top,
                        body,
                        active,
                        kind,
                        title,
                        level,
                        orphaned,
                        unverified,
                        collapsed,
                        provenance,
                        created_unix,
                        ..
                    } = card;
                    // Inside its entrance fade? (One fade per landed pass;
                    // never replayed — see appear_fade.)
                    let is_new = self.lane.appearing.contains(&id);
                    // The provenance one-liner (08 §2; the mockup's .prov):
                    // muted machine bookkeeping, NO card fill, carrying the
                    // quiet Put back in its one dress — muted ink, dotted
                    // underline (token audit A5). Enters by the appear fade,
                    // leaves by the departing ghost, never slides.
                    if let Some(rec_id) = provenance {
                        let row = div()
                            .id(("prov-line", rec_id as usize))
                            .absolute()
                            .top(px(top.max(4.)))
                            .left(px(8.))
                            .w(px(MARGIN_WIDTH - 8.))
                            .h(px(PROV_CARD_H))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .font_family("PT Sans")
                            .text_size(px(10.5))
                            .text_color(rgb(MUTED_COLOR))
                            .child(div().min_w(px(0.)).truncate().child(body.clone()))
                            .child(
                                div()
                                    .id(("prov-putback", rec_id as usize))
                                    .flex_shrink_0()
                                    .cursor(CursorStyle::PointingHand)
                                    .border_b_1()
                                    .border_dashed()
                                    .border_color(rgb(MUTED_COLOR))
                                    .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |editor, _: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                editor.put_back_scrap_record(rec_id, cx);
                                            },
                                        ),
                                    )
                                    .child("Put back"),
                            );
                        return appear_fade(row, id, is_new);
                    }
                    // Receded (over the full-size budget): one muted title line
                    // at the anchor — present and clickable, just smaller, the
                    // way dense marginalia shrink on paper. Clicking selects it,
                    // and the selected card is budget-exempt, so it expands in
                    // place. Height is FORCED to COLLAPSED_CARD_H so the packer
                    // and the paint can never disagree (the overlap bug class).
                    if collapsed {
                        let compact = div()
                            .id(("note-card", id as usize))
                            .absolute()
                            .top(px(top.max(4.)))
                            .left(px(8.))
                            .w(px(MARGIN_WIDTH - 8.))
                            .h(px(COLLAPSED_CARD_H))
                            .px(px(8.))
                            .py(px(3.))
                            .overflow_hidden()
                            .rounded(px(3.))
                            .bg(rgb(if unverified { STALE_BG } else { DIAGNOSIS_CARD_BG }))
                            .border_1()
                            .border_color(rgb(RULE_COLOR))
                            .cursor(CursorStyle::PointingHand)
                            .font_family("PT Serif")
                            .text_size(px(11.))
                            .line_height(px(COLLAPSED_CARD_H - 8.))
                            .text_color(rgb(MUTED_COLOR))
                            .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    if editor.focus.active_id() != Some(id) {
                                        editor.select_card(id, window, cx);
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(div().truncate().child({
                                let line = if title.is_empty() {
                                    level.clone()
                                } else {
                                    title.clone()
                                };
                                // The detached marker survives receding — an
                                // orphaned card at a best-effort anchor must
                                // never read as confidently anchored, however
                                // small it renders (the count-grammar rule:
                                // detached outranks every other treatment).
                                if orphaned {
                                    format!("{line} · detached")
                                } else {
                                    line
                                }
                            }));
                        if let Some(mv) = self.lane.moving.get(&id) {
                            return move_slide(compact, id, mv, top, reduce_motion);
                        }
                        return appear_fade(compact, id, is_new);
                    }
                    // The composer renders only on the note it is actually
                    // editing — never on a clicked AI card (the id comes from
                    // the same `Composing` variant as the input).
                    let composing_here = self.focus.composing_id() == Some(id);
                    let composer = composing_here
                        .then(|| self.focus.input().cloned())
                        .flatten();
                    let is_diagnosis = kind == NoteKind::Diagnosis;
                    let label = note_card_label_for_ui(
                        is_diagnosis,
                        &level,
                        orphaned,
                        created_unix,
                        now_secs,
                    );
                    // The caption's hover expands the moment to the full timestamp
                    // (P9 — hover only completes what is shown); writer notes only.
                    // The stamp itself builds lazily, in the tooltip closure — a
                    // card only pays for `format_unix` when actually hovered (V13c).
                    let moment_full = !is_diagnosis;
                    let card = div()
                        .id(("note-card", id as usize))
                        .absolute()
                        .top(px(top.max(4.)))
                        .left(px(if active { 0. } else { 8. }))
                        .w(px(MARGIN_WIDTH - 8.))
                        .p(px(8.))
                        .overflow_hidden()
                        // Two kinds of object, two shapes (no text tag, no
                        // colour wash): the writer's own notes are softly
                        // rounded (personal marginalia); AI diagnoses are
                        // crisper-cornered (formal editorial), reinforcing the
                        // bold-title cue. AI provenance, felt not labelled.
                        .rounded(px(if is_diagnosis { 3. } else { 9. }))
                        // Paper-tint differentiation (theme color language): a
                        // warm cream wash for the writer's own note (ink on the
                        // page), a cool blue wash for a live AI diagnosis (the
                        // machine voice, over the page). An unverified diagnosis
                        // DRAINS to neutral — doubt = desaturation, fading back
                        // into the page (never red; that's reserved for errors).
                        .bg(rgb(if unverified {
                            STALE_BG
                        } else if is_diagnosis {
                            DIAGNOSIS_CARD_BG
                        } else {
                            NOTE_CARD_BG
                        }))
                        .border_1()
                        .border_color(if active {
                            rgb(ACTIVE_BORDER)
                        } else {
                            rgb(RULE_COLOR)
                        })
                        .cursor(CursorStyle::PointingHand)
                        .font_family("PT Serif")
                        .text_size(px(13.))
                        .line_height(px(CARD_LINE_H))
                        // Unverified (flagged text edited since): greyed — the
                        // claim may no longer hold, so it recedes until the
                        // writer judges it. Never auto-dismissed.
                        .text_color(rgb(if unverified { MUTED_COLOR } else { TEXT_COLOR }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let note = editor.doc.notes().get(id);
                                let is_note = note.is_some_and(|n| n.kind == NoteKind::Note);
                                let body = note.map(|n| n.body.clone()).unwrap_or_default();
                                if is_note {
                                    // Clicking a note opens (or re-opens) its
                                    // composer; clicking the one already being
                                    // composed is a no-op so the caret doesn't jump.
                                    if editor.focus.composing_id() != Some(id) {
                                        editor.open_composer(id, Some(body), window, cx);
                                        cx.notify();
                                    }
                                } else if editor.focus.active_id() != Some(id) {
                                    // A diagnosis only ever gets selected.
                                    editor.select_card(id, window, cx);
                                    cx.notify();
                                }
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED_COLOR))
                                .child(
                                    div()
                                        .id(("note-moment", id as usize))
                                        .when(moment_full, |d| {
                                            // Build the full timestamp only when
                                            // the caption is actually hovered
                                            // (V13c) — resting cards pay nothing.
                                            d.tooltip(move |_window, cx| {
                                                cx.new(|_| Tip {
                                                    label: format_unix(created_unix).into(),
                                                    chord: None,
                                                })
                                                .into()
                                            })
                                        })
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.))
                                        .items_center()
                                        .child(
                                            // A clickable WORD wears the house dress
                                            // (C1, P8): the dashed underline that
                                            // says "this text is clickable", like
                                            // Put back and the door's inactive pole.
                                            div()
                                                .id(("note-done", id as usize))
                                                .cursor(CursorStyle::PointingHand)
                                                .border_b_1()
                                                .border_dashed()
                                                .border_color(rgb(MUTED_COLOR))
                                                .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        move |editor,
                                                              _: &MouseDownEvent,
                                                              window,
                                                              cx| {
                                                            cx.stop_propagation();
                                                            editor.set_note_status(
                                                                id,
                                                                NoteStatus::Done,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ),
                                                )
                                                .child("done"),
                                        )
                                        .child(
                                            // A clickable GLYPH is an icon button
                                            // with the titlebar's hover plate (C1):
                                            // the plate IS the hit region, ≥ the
                                            // titlebar icons' target (no sub-Fitts
                                            // card control), and the mark says
                                            // "control", never "letter".
                                            div()
                                                .id(("note-dismiss", id as usize))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .px(px(4.))
                                                .py(px(2.))
                                                .rounded(px(5.))
                                                .cursor(CursorStyle::PointingHand)
                                                // The svg's ink is its own (no
                                                // text-color cascade), so the
                                                // hover ink-brighten rides a group
                                                // — matching the titlebar dress
                                                // fully (V16a).
                                                .group("note-dismiss")
                                                .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                                                .tooltip(tip("Dismiss", None))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        move |editor,
                                                              _: &MouseDownEvent,
                                                              window,
                                                              cx| {
                                                            cx.stop_propagation();
                                                            editor.set_note_status(
                                                                id,
                                                                NoteStatus::Dismissed,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ),
                                                )
                                                .child(
                                                    icon(icons::DISMISS, 11., MUTED_COLOR)
                                                        .group_hover("note-dismiss", |s| {
                                                            s.text_color(rgb(TEXT_COLOR))
                                                        }),
                                                ),
                                        ),
                                ),
                        )
                        .when(is_diagnosis && !title.is_empty(), |d| {
                            d.child(div().font_weight(FontWeight::BOLD).child(title.clone()))
                        })
                        // The body region is EXACTLY ONE of composer-or-text —
                        // a single match, never both (the "double" bug) and
                        // never neither (the "blank committed card" bug). The
                        // old two-`when` form let those conditions disagree.
                        .child(match card_body(composing_here) {
                            CardBody::Composer => composer
                                .map(|input| div().child(input))
                                .unwrap_or_else(div),
                            CardBody::Text if body.is_empty() && !is_diagnosis => {
                                div().text_color(rgb(MUTED_COLOR)).child("(empty note)")
                            }
                            CardBody::Text => div().child(body.clone()),
                        });
                    // A mid-move card slides (or cross-fades) to its new slot;
                    // entrance fades are for genuinely new cards only — the
                    // two never overlap (a new card has no old slot to leave).
                    if let Some(mv) = self.lane.moving.get(&id) {
                        return move_slide(card, id, mv, top, reduce_motion);
                    }
                    appear_fade(card, id, is_new)
                }))
                .children(above_chip)
                .children(below_chip),
        )
    }

    /// The document-global diagnosis chip: fixed at the lane top, wordless,
    /// present in both fan states, and absent when it has no referent.
    pub(super) fn render_margin_rail(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.margin_fits(window) {
            return None;
        }
        let col_right = self.column_right(window);
        let lane_left = col_right + MARGIN_GAP + 8.;
        let top = self.margin_floor();
        let drafting = self.drafting;
        // The rail's readout owns this band while the hand is on the rail
        // (impl/15 §4): the chip yields rather than overprint.
        if self.space.drag_offset.is_some() || self.space.readout_fade.is_some() {
            return None;
        }
        let (n, drained) = self.door_chip_count()?;
        let ready = self.ai.deferred.is_some();
        let styled = |d: gpui::Div| {
            d.absolute()
                .top(px(top))
                .left(px(lane_left + MARGIN_WIDTH - 54.))
                .w(px(46.))
                .h(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded_full()
                .border_1()
                // A waiting read is the machine's state — the ready ring is
                // cool (color-language: warm never marks machinery).
                .border_color(rgb(if ready { AI_ACCENT } else { RULE_COLOR }))
                .bg(rgb(DIAGNOSIS_CARD_BG))
                .font_family("PT Sans")
                .text_size(px(10.5))
                .text_color(rgb(MUTED_COLOR))
                .when(drained, |d| d.opacity(0.55))
                // The anchor's own mark, drawn — the same horizontal
                // squiggle the prose wears (one mark family, every place
                // the editor's notes are counted).
                .child(icon(icons::SQUIGGLE, 13., MUTED_COLOR))
                .child(format!("{n}"))
        };
        let chip = styled(div())
                .id("margin-door-chip")
                .cursor(CursorStyle::PointingHand)
                .when(!drafting, |d| d.bg(rgba(0x1A1A1812u32)))
                .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                .tooltip(tip(if drafting {
                    "Show the editor's notes"
                } else {
                    "Put the editor's notes away"
                }, Some("ctrl-shift-r")))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let opening = editor.drafting;
                        editor.toggle_door(cx);
                        if opening {
                            editor.reveal_after_open(window, cx);
                        }
                    }),
                );
        let animate_ready = ready && !self.config.reduces_motion();
        Some(chip.with_animation(
            ("door-chip", n ^ if ready { self.ai.generation as usize } else { 0 }),
            Animation::new(Duration::from_millis(550)),
            move |el, t| {
                let beat = if t < 0.28 { t / 0.28 } else { (1. - t) / 0.72 };
                let count_fade = (t / (120. / 550.)).min(1.);
                el.opacity(if animate_ready {
                    0.82 + 0.18 * beat.max(0.)
                } else {
                    0.45 + 0.55 * count_fade
                })
            },
        ).into_any_element())
    }

    /// How many lane items the narrow drawer should advertise: the visible
    /// cards in reviewing, the door's held-back count in drafting.
    pub(super) fn narrow_notes_count(&self, cards: &[MarginCard]) -> usize {
        if cards.is_empty() {
            self.margin_rail_count().unwrap_or(0)
        } else {
            cards.len()
        }
    }

    /// The always-visible feedback that notes EXIST when the window is too
    /// narrow for the lane (DESIGN §narrow-margin): a count pill in the
    /// column's empty top-padding band — never over prose. Clicking it
    /// toggles the panel. Below ~932px this is the only thing standing
    /// between the writer and "where did my diagnoses go?".
    pub(super) fn render_narrow_notes_pill(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // Parked = previewing the past: the pill counts cards anchored to the
        // LIVE document, and its panel would float them over past text — the
        // same law that hides the wide margin while parked (H36). The cold
        // read suppresses it with the rest of the margin (spec §4.4).
        if self.margin_fits(window)
            || self.history_view.is_some()
            || self.strip.is_parked()
            || self.cold_read.is_some()
        {
            return None;
        }
        let count = self.narrow_notes_count(&self.margin_cards(false).cards);
        if count == 0 {
            return None;
        }
        let open = self.narrow_notes_open;
        Some(
            div()
                .id("narrow-notes-pill")
                .absolute()
                .top(px(BAR_HEIGHT + 6.))
                .right(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(if open { rgb(ACTIVE_BORDER) } else { rgb(RULE_COLOR) })
                .bg(rgb(0xF7F5EF))
                .cursor(CursorStyle::PointingHand)
                .hover(|d| d.bg(rgb(0xEFEBE0)))
                .font_family("PT Sans")
                .text_size(px(11.))
                .text_color(rgb(MUTED_COLOR))
                .tooltip(tip("Window too narrow for the margin — show notes", None))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        editor.narrow_notes_open = !editor.narrow_notes_open;
                        cx.notify();
                    }),
                )
                // The note-card mark, so the pill rhymes with what it holds.
                .child(icon(icons::NOTE, 13., MUTED_COLOR))
                // The mark is the noun (impl/14 §6: no count+word in any
                // language); the icon beside the numeral carries "of what".
                .child(format!("{count}"))
                .into_any_element(),
        )
    }

    /// The narrow drawer's panel: the cards the lane can't show, stacked and
    /// scrollable, dropped under the pill. Viewing only — editing a note still
    /// lands in the bottom composer strip (render_composer_strip); clicking a
    /// writer's note here opens that composer. In drafting the door is closed,
    /// so the panel offers to open it instead of listing hidden diagnoses.
    pub(super) fn render_narrow_notes_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.narrow_notes_open
            || self.margin_fits(window)
            || self.history_view.is_some()
            || self.strip.is_parked()
            || self.cold_read.is_some()
        {
            return None;
        }
        let cards = self.margin_cards(false).cards;
        if self.narrow_notes_count(&cards) == 0 {
            return None;
        }
        let vw = f32::from(window.viewport_size().width);
        let vh = f32::from(window.viewport_size().height);
        let panel_w = (vw - 24.).min(340.);
        // Match the wide lane's V13c discipline: every card in this drawer
        // renders against one clock sample.
        let now_secs = strop_core::journal::now_ms() / 1000;
        let mut list = div()
            .id("narrow-notes-list")
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .max_h(px((vh * 0.6).max(120.)))
            .overflow_y_scroll();
        if cards.is_empty() {
            // Drafting: the door holds the diagnoses back. Offer to open it,
            // mirroring the wide-window rail (render_margin_rail).
            let n = self.margin_rail_count().unwrap_or(0);
            list = list.child(
                div()
                    .id("narrow-open-door")
                    .cursor(CursorStyle::PointingHand)
                    .px(px(6.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(RULE_COLOR))
                    .bg(rgb(0xF7F5EF))
                    .font_family("PT Sans")
                    .text_size(px(12.))
                    .text_color(rgb(MUTED_COLOR))
                    .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                    .tooltip(tip("Show the editor's notes", Some("ctrl-shift-r")))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            editor.flush_deferred_pass(cx);
                            editor.drafting = false;
                            cx.notify();
                        }),
                    )
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon(icons::SQUIGGLE, 12., MUTED_COLOR))
                    .child(format!("{n}")),
            );
        } else {
            for card in &cards {
                list = list.child(self.narrow_note_card(card, now_secs, cx));
            }
        }
        Some(
            div()
                .absolute()
                .top(px(BAR_HEIGHT + 34.))
                .right(px(12.))
                .w(px(panel_w))
                .bg(rgb(0xFCFAF4))
                .border_1()
                .border_color(rgb(RULE_COLOR))
                .rounded(px(8.))
                .shadow_lg()
                .text_color(rgb(TEXT_COLOR))
                // Contained like the palette: clicks/scroll stay inside.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(list)
                .into_any_element(),
        )
    }

    /// One card in the narrow drawer: the same content the margin shows, in a
    /// stacked (non-absolute) box. No inline composer — a writer's note opens
    /// the bottom strip on click; diagnoses are read-only here as everywhere.
    pub(super) fn narrow_note_card(
        &self,
        card: &MarginCard,
        now_secs: i64,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // The caret-block's provenance rides the narrow drawer exactly as
        // cards do (surfaces-attention 6) — same quiet row, same Put back.
        if let Some(rec_id) = card.provenance {
            return div()
                .id(("narrow-prov", rec_id as usize))
                .px(px(8.))
                .py(px(4.))
                .flex()
                .items_center()
                .gap(px(8.))
                .font_family("PT Sans")
                .text_size(px(10.5))
                .text_color(rgb(MUTED_COLOR))
                .child(div().min_w(px(0.)).truncate().child(card.body.clone()))
                .child(
                    div()
                        .id(("narrow-prov-putback", rec_id as usize))
                        .flex_shrink_0()
                        .cursor(CursorStyle::PointingHand)
                        .border_b_1()
                        .border_dashed()
                        .border_color(rgb(MUTED_COLOR))
                        .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                editor.put_back_scrap_record(rec_id, cx);
                            }),
                        )
                        .child("Put back"),
                )
                .into_any_element();
        }
        let MarginCard { id, body, kind, title, level, orphaned, created_unix, .. } = card;
        let (id, kind) = (*id, *kind);
        let is_diagnosis = kind == NoteKind::Diagnosis;
        let label = note_card_label_for_ui(
            is_diagnosis,
            level,
            *orphaned,
            *created_unix,
            now_secs,
        );
        let body = body.clone();
        let title = title.clone();
        div()
            .id(("narrow-note", id as usize))
            .p(px(8.))
            .rounded(px(6.))
            .bg(rgb(CARD_BG))
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .cursor(CursorStyle::PointingHand)
            .font_family("PT Serif")
            .text_size(px(13.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let note = editor.doc.notes().get(id);
                    if note.is_some_and(|n| n.kind == NoteKind::Note) {
                        let body = note.map(|n| n.body.clone()).unwrap_or_default();
                        editor.open_composer(id, Some(body), window, cx);
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED_COLOR))
                    .child(label)
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id(("narrow-done", id as usize))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            editor.set_note_status(id, NoteStatus::Done, window, cx);
                                        }),
                                    )
                                    .child("done"),
                            )
                            .child(
                                div()
                                    .id(("narrow-dismiss", id as usize))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            editor.set_note_status(id, NoteStatus::Dismissed, window, cx);
                                        }),
                                    )
                                    .child("×"),
                            ),
                    ),
            )
            .when(is_diagnosis && !title.is_empty(), |d| {
                d.child(div().font_weight(FontWeight::BOLD).child(title.clone()))
            })
            .child(if body.is_empty() && !is_diagnosis {
                div().text_color(rgb(MUTED_COLOR)).child("(empty note)")
            } else {
                div().child(body.clone())
            })
            .into_any_element()
    }
}
