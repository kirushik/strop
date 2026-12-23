//! The history strip: scrubbing, stations, pins, and drawing the rail.

use super::*;

/// The strip's hands and eyes: hit areas from the last paint, the drag under
/// way, the station being named. Where in time it stands is `strip::Strip`'s.
pub(super) struct StripUi {
    /// The strip's inline "Name this version" composer (§3c).
    pub(super) name_input: Option<Entity<TextField>>,
    /// `Some(timestamp)` while the composer RENAMES the writer-named version
    /// parked under the playhead (§3c): commit renames, an emptied commit
    /// demotes. `None` = the create mode.
    pub(super) name_target: Option<i64>,
    /// One-shot pulse of the parked history banner's moment label (Bug B): an
    /// edit attempt while previewing the past does NOTHING to the text and
    /// flashes this instead — the mockup's `.pulseme.hot` (seltint, ~900ms
    /// fade-out). The read-only mode is visible and its refusal is legible
    /// (P2/P4). `None` at rest; the fade alpha is a pure function of elapsed.
    pub(super) pulse: Option<Instant>,
    /// Continuation waiting behind the exit law's real-present-frame beat.
    pub(super) departure: Option<(StripDeparture, Instant, i64)>,
    /// The strip's painted rail geometry (WINDOW coords), captured every paint
    /// so the scrub mouse handlers map a pointer x → working px → pos_ms
    /// against the SAME bounds the fabric drew — CSD-inset-safe without any
    /// re-derivation. `Rc<RefCell>`, never entity state: it is written from
    /// inside the draw pass (the 2026-06-12 corruption rule, like
    /// `zone_row_bounds`).
    pub(super) rail: std::rc::Rc<std::cell::RefCell<Option<StripGeom>>>,
    /// The Now chip's shaped label width — a constant per session, so it
    /// is measured once instead of on every open-strip render (review
    /// finding). Whoever localizes the label owns invalidating this.
    pub(super) now_w: std::cell::Cell<Option<f32>>,
    /// Painted date-control bounds and sitting targets, from strip prepaint.
    pub(super) date_hits: std::rc::Rc<std::cell::RefCell<Vec<StripDateHit>>>,
    /// Painted station label/tick targets, resolved before dates and lanes.
    pub(super) station_hits: std::rc::Rc<std::cell::RefCell<Vec<StripStationHit>>>,
    /// Plain wide-well datum hover bounds (never click targets).
    pub(super) well_hits: std::rc::Rc<std::cell::RefCell<Vec<StripWellHit>>>,
    /// Painted thread-segment targets (§1e: threads answer the hand).
    pub(super) thread_hits: std::rc::Rc<std::cell::RefCell<Vec<StripThreadHit>>>,
    pub(super) hover_thread: Option<u64>,
    /// One-shot: reveal this PREVIEW byte once the parked layout exists.
    /// Computing a y against `last_frame` at click time reads the PREVIOUS
    /// moment's geometry — the reveal must wait for its own frame.
    pub(super) reveal_byte: Option<usize>,
    /// Did the current lane gesture actually DRAG? A click reveals the
    /// moment's edit site (§3a); a drag never yanks the eye — the writer
    /// parked it on a passage to watch it change.
    pub(super) drag_moved: bool,
    /// Window-space origin of a rail gesture. Motion under 3px remains a
    /// click; in particular, releasing a scrub over the desk must not turn
    /// the desk's discrete return gesture into a drag exit.
    pub(super) drag_origin: Option<Point<Pixels>>,
}

impl StripUi {
    pub(super) fn new() -> Self {
        Self {
            name_input: None,
            name_target: None,
            pulse: None,
            departure: None,
            rail: std::rc::Rc::default(),
            now_w: std::cell::Cell::new(None),
            date_hits: std::rc::Rc::default(),
            station_hits: std::rc::Rc::default(),
            well_hits: std::rc::Rc::default(),
            thread_hits: std::rc::Rc::default(),
            hover_thread: None,
            reveal_byte: None,
            drag_moved: false,
            drag_origin: None,
        }
    }
}

/// The parked-banner refusal pulse (Bug B): the moment label flashes seltint
/// and fades out over this window (the mockup's `.pulseme.hot`, ~900ms). A
/// handful of re-notify frames make the decay visible without a render loop.
pub(super) const STRIP_PULSE_MS: u64 = 900;
pub(super) const STRIP_PULSE_FRAMES: u64 = 9;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StripCenterMode {
    Naming,
    Parked,
    Comparing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripDeparture {
    StayOpen,
    Close,
    Panel,
}

pub(super) const STRIP_DEPARTURE_MS: u64 = 180;

pub(super) fn strip_center_mode(parked: bool, pinned: bool) -> StripCenterMode {
    match (parked, pinned) {
        (true, true) => StripCenterMode::Comparing,
        (true, false) => StripCenterMode::Parked,
        (false, _) => StripCenterMode::Naming,
    }
}

impl Editor {
    pub(super) fn past_cards_at(&self, at_ms: i64) -> Vec<PastMarginCard> {
        let Some(bake) = self.strip.bake.as_ref() else { return Vec::new() };
        let mut cards: Vec<PastMarginCard> = self.strip.past_margin_at(at_ms).into_iter()
            .map(|card| PastMarginCard {
                id: card.id, kind: card.kind, title: card.body.title.clone(),
                body: card.body.body.clone(), anchor: card.anchor.cloned(),
                orphaned: card.body.orphaned, unverified: card.body.unverified,
                skeleton: false,
            }).collect();
        let work = bake.timeline.work_at(at_ms);
        for thread in bake.threads.iter().filter(|thread| !thread.origin_proven) {
            let relation = strip::legacy_card_at(thread, work);
            if relation == strip::LegacyCardAt::Absent { continue; }
            let Some(note) = self.doc.notes().notes().iter()
                .find(|note| note.id == thread.card_id) else { continue };
            cards.push(PastMarginCard {
                id: note.id, kind: note.kind, title: note.title.clone(),
                body: note.body.clone(),
                anchor: match relation {
                    strip::LegacyCardAt::ProvenAnchor(at) => Some(at..at),
                    strip::LegacyCardAt::Detached => None,
                    strip::LegacyCardAt::Absent => unreachable!(),
                },
                orphaned: relation == strip::LegacyCardAt::Detached,
                unverified: true, skeleton: true,
            });
        }
        cards
    }

    pub(super) fn open_strip_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.strip_ui.name_input.is_some() {
            return;
        }
        if self.strip.saved_sel.is_none() {
            self.strip.saved_sel = Some(self.selected_range.clone());
        }
        // Parked ON a writer-named version, the verb is Rename (§3c): the
        // composer opens holding the current name, selected — the
        // prefilled-datum idiom: typing replaces it, erasing it erases the
        // datum (an emptied commit demotes).
        let seed = self
            .strip
            .parked
            .then(|| self.strip_named_station_at(self.strip.pos_ms))
            .flatten();
        self.strip_ui.name_target = seed.as_ref().map(|_| self.strip.pos_ms);
        let input = cx.new(|cx| match &seed {
            Some(name) => TextField::single_selected(cx, name.clone()),
            None => TextField::single(cx, String::new()),
        });
        cx.subscribe_in(
            &input,
            window,
            |editor, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Commit(name) => editor.commit_strip_name(name, window, cx),
                TextFieldEvent::Cancel => editor.cancel_strip_name(window, cx),
            },
        )
        .detach();
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        let focus = input.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        self.strip_ui.name_input = Some(input);
        cx.notify();
    }

    pub(super) fn cancel_strip_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.strip_ui.name_input.take().is_none() {
            return;
        }
        self.strip_ui.name_target = None;
        if !self.strip.parked && let Some(selection) = self.strip.saved_sel.take() {
            self.selected_range = selection;
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// The universal blur law reaches the naming composer (corridor report,
    /// 2026-07-16: it was the ONE field in Strop that dropped its draft on
    /// focus loss). A click-away commits a non-empty draft and quietly
    /// dismisses an empty one; Esc remains the deliberate cancel. Safe to
    /// commit because naming now has its inverse — a version's name can be
    /// removed in the history panel (P13).
    pub(super) fn resolve_strip_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.strip_ui.name_input.as_ref() else {
            return;
        };
        let draft = input.read(cx).content.clone();
        // Create mode: an empty draft dismisses quietly. Rename mode: an
        // emptied field IS the demotion — the writer deleted the datum,
        // and blur commits what the field holds (§3c).
        if draft.trim().is_empty() && self.strip_ui.name_target.is_none() {
            self.cancel_strip_name(window, cx);
        } else {
            self.commit_strip_name(&draft, window, cx);
        }
    }

    pub(super) fn commit_strip_name(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.commit_strip_name_core(name, cx) {
            if !self.strip.parked && let Some(selection) = self.strip.saved_sel.take() {
                self.selected_range = selection;
            }
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// The windowless half of the blur law: a close or departure cannot
    /// reach `window.focus`, but a typed name still commits on the way out —
    /// leaving must not shred the draft. (Focus and selection are the
    /// leaving path's own business.)
    pub(super) fn resolve_strip_name_draft(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.strip_ui.name_input.take() else {
            return;
        };
        let draft = input.read(cx).content.clone();
        if !draft.trim().is_empty() || self.strip_ui.name_target.is_some() {
            self.commit_strip_name_core(&draft, cx);
        }
        self.strip_ui.name_target = None;
    }

    /// Look up the writer-named station standing exactly at `pos_ms` in the
    /// current bake — the rename verb's precondition (§3c).
    pub(super) fn strip_named_station_at(&self, pos_ms: i64) -> Option<String> {
        self.strip.bake.as_ref()?.stations.iter()
            .find(|s| s.at_ms == pos_ms && s.writer_named())
            .map(|s| s.label.clone())
    }

    /// Store + re-bake for a named version; true when it was actually
    /// stored. Window-free so the departure/close paths can share it.
    pub(super) fn commit_strip_name_core(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        let name = name.trim();
        // Rename mode (§3c): the composer opened over an existing named
        // version. A non-empty commit renames it; an emptied one demotes it
        // to an unnamed station — the naming verb's inverse (P13). The
        // recorded state is never removed.
        if let Some(ts) = self.strip_ui.name_target.take() {
            let Some(store) = &self.store else { return false };
            let Some(ix) = store
                .checkpoints()
                .iter()
                .rposition(|cp| cp.manual && cp.timestamp_ms() == ts)
            else {
                return false;
            };
            store.rename_checkpoint(ix, name);
            let now = self.strip.bake.as_ref().map_or(ts, |b| b.now_ms);
            self.strip_bake(now);
            self.strip_rebuild_parked();
            self.strip_ui.name_input = None;
            self.mark_dirty();
            cx.notify();
            return true;
        }
        if name.is_empty() {
            return false;
        }
        // Naming a version is a deliberate act of record: an unborn import
        // materializes first, so the checkpoint lands on a seeded store
        // (and after the "Started" seal, keeping the birth first).
        self.materialize_store();
        let Some(store) = &self.store else { return false };
        let before = store.checkpoints().len();
        let timestamp_ms = if self.strip.parked {
            self.strip.pos_ms
        } else {
            strop_core::journal::now_ms()
        };
        let state = if self.strip.parked {
            let Some(scratch) = self.strip.scratch.as_ref() else { return false };
            strop_core::store::CheckpointState {
                text: scratch.replay.text(),
                spans: scratch.replay.spans.clone(),
                blocks: scratch.replay.blocks.clone(),
            }
        } else {
            strop_core::store::CheckpointState {
                text: self.doc.text(),
                spans: self.doc.spans().clone(),
                blocks: self.doc.blocks().clone(),
            }
        };
        store.add_checkpoint_at(name, timestamp_ms, state);
        if store.checkpoints().len() == before {
            return false;
        }
        let now = self.strip.bake.as_ref().map_or(timestamp_ms, |b| b.now_ms);
        self.strip_bake(now);
        self.strip_rebuild_parked();
        self.strip_ui.name_input = None;
        self.dirty_since_checkpoint = false;
        self.mark_dirty();
        cx.notify();
        true
    }

    // -- The history strip (P1 — docs/impl/01-history-strip.md) ---------------

    /// ctrl-alt-h / the titlebar clock: toggle the strip (the new first history
    /// surface). The right-side panel stays reachable via the palette ("History
    /// panel"); the two never open together (spec §0).
    pub(super) fn toggle_strip(&mut self, _: &ToggleStrip, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if self.strip.open {
            self.close_strip(cx);
        } else {
            self.open_strip(window, cx);
        }
    }

    pub(super) fn open_strip(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.strip.open {
            return;
        }
        // History freezes committed card bodies. Resolve an open composer
        // before baking so the record and its projection share one boundary.
        self.resolve_composer_draft(cx);
        // Strip and panel never coexist (spec §0): the panel yields.
        if self.history_view.is_some() {
            self.exit_history(cx);
        }
        let now = strop_core::journal::now_ms();
        self.strip.open = true;
        self.strip.saved_scroll = Some(f32::from(self.scroll_top));
        self.strip.parked = false;
        self.strip.pin_ms = None;
        self.compare.preview = None;
        self.compare.selection = None;
        self.strip.pos_ms = now;
        // Pin the view to the TAIL: the strip opens where the writer just was
        // (v1 opened on the oldest screenful, playhead off-screen right). The
        // sentinel resolves against the rail width at paint — the geometry Rc
        // is only written then.
        self.strip.view_offset = f32::MAX;
        self.strip_bake(now);
        cx.notify();
    }

    pub(super) fn close_strip(&mut self, cx: &mut Context<Self>) {
        if self.strip.parked || self.strip.pin_ms.is_some() {
            self.begin_strip_departure(StripDeparture::Close, cx);
        } else {
            self.close_strip_now(cx);
        }
    }

    pub(super) fn close_strip_now(&mut self, cx: &mut Context<Self>) {
        self.resolve_strip_name_draft(cx);
        self.strip_ui.departure = None;
        self.strip.open = false;
        self.strip.parked = false;
        self.strip.scrubbing = false;
        self.strip.pin_ms = None;
        self.compare.preview = None;
        self.compare.selection = None;
        self.strip.scratch = None;
        self.strip.bake = None;
        self.strip_ui.pulse = None;
        // Closing from a park is a return too: the live selection comes back.
        let returning_locus = if let Some(s) = self.strip.saved_sel.take() {
            self.selected_range = s;
            true
        } else {
            false
        };
        if returning_locus {
            self.restore_strip_scroll();
        } else {
            self.strip.saved_scroll = None;
        }
        // Drop any preview so the live document returns; a reveal the
        // preview never painted dies with it.
        self.history_preview = None;
        self.strip_ui.reveal_byte = None;
        *self.strip_ui.rail.borrow_mut() = None;
        cx.notify();
    }

    pub(super) fn restore_strip_scroll(&mut self) {
        let Some(saved) = self.strip.saved_scroll.take() else { return };
        let max = self.last_frame.as_ref().map_or(px(saved), TextFrame::max_scroll);
        self.scroll_top = px(saved).clamp(px(0.), max);
        self.autoscroll_request = false;
    }

    /// Build the immutable bake from `(journal, checkpoints, cards)` and bump
    /// the session-monotonic `bakes` counter (the stability-law assertion —
    /// only open and Restore ever call this; scrubbing never does). Snapshots
    /// the checkpoint metadata so the strip never re-reads the store mid-scrub.
    pub(super) fn strip_bake(&mut self, now_ms: i64) {
        let stations = self.strip_stations();
        let cards = self.strip_cards();
        let seed_len = self.strip_seed_len();
        let bake = StripBake::build(self.doc.journal(), &stations, &cards, seed_len, now_ms);
        self.strip.bake = Some(bake);
        self.strip.bakes += 1;
        self.strip.scratch = None; // re-anchor against the new bake
    }

    /// A bake lets go of the version on the page, and Restore needs it.
    fn strip_rebuild_parked(&mut self) {
        if self.strip.parked {
            self.strip_reconstruct(self.strip.pos_ms);
        }
    }

    /// Checkpoints reduced to draw/anchor metadata (`timestamp_ms`; legacy
    /// second-resolution entries fall back inside that accessor). Word/char
    /// counts come from the ALREADY
    /// materialized state (a cheap in-memory read — no time-travel; a stateless
    /// legacy checkpoint reports 0/0 and sizes no span, per Bug A).
    pub(super) fn strip_stations(&self) -> Vec<strip::StationSnap> {
        let Some(store) = &self.store else {
            return Vec::new();
        };
        store
            .checkpoints()
            .into_iter()
            .map(|cp| {
                let (words, chars) = cp
                    .state
                    .as_ref()
                    .map(|s| {
                        // Each station's count rebases against ITS OWN
                        // boundary (scopes-search 6) — accounting is
                        // manuscript-only in every era.
                        let rope = ropey::Rope::from_str(&s.text);
                        let m = strop_core::document::manuscript_range_of(&rope, &s.blocks);
                        (count_words(rope.slice(m).chunks()), s.text.chars().count())
                    })
                    .unwrap_or((0, 0));
                strip::StationSnap {
                    created_ms: cp.timestamp_ms(),
                    name: cp.name,
                    manual: cp.manual,
                    has_state: cp.state.is_some(),
                    aside: cp.aside,
                    words,
                    chars,
                }
            })
            .collect()
    }

    /// Each margin card's lifespan for its thread: raise time (the note's
    /// `created_unix` SECONDS ×1000) → its `CardClosed` event, else open to now.
    pub(super) fn strip_cards(&self) -> Vec<strip::CardSnap> {
        use strop_core::journal::JournalEvent;
        let closes: HashMap<u64, (i64, bool)> = self
            .doc
            .journal()
            .events
            .iter()
            .filter_map(|e| match e {
                JournalEvent::CardClosed { t, id, resolved } => Some((*id, (*t, *resolved))),
                _ => None,
            })
            .collect();
        self.doc
            .notes()
            .notes()
            .iter()
            .map(|n| {
                let closed = closes.get(&n.id);
                strip::CardSnap {
                    id: n.id,
                    raised_ms: n.created_unix * 1000,
                    closed_ms: closed.map(|(t, _)| *t),
                    anchor: n.range.start,
                    resolved: closed.map_or(n.status == NoteStatus::Done, |(_, r)| *r),
                    kind: n.kind,
                }
            })
            .collect()
    }

    /// The document's char length at journal start (the earliest materialized
    /// checkpoint ≤ the first run), so the envelope is seeded for a doc that
    /// already held content when journaling began (else 0 — born empty).
    pub(super) fn strip_seed_len(&self) -> usize {
        let Some(store) = &self.store else {
            return 0;
        };
        let Some(first) = self.doc.journal().runs.first().map(|r| r.t0) else {
            return 0;
        };
        store
            .checkpoints()
            .iter()
            .rfind(|cp| cp.timestamp_ms() <= first && cp.state.is_some())
            .and_then(|cp| cp.state.as_ref())
            .map(|s| s.text.chars().count())
            .unwrap_or(0)
    }

    /// A materialized checkpoint's state, found by its ms anchor time. Called
    /// only on re-anchor (a scrub crossing a checkpoint), never per frame.
    pub(super) fn checkpoint_state_at_ms(&self, ms: i64) -> Option<(String, SpanSet, BlockMap)> {
        let store = self.store.as_ref()?;
        let cps = store.checkpoints();
        // .rev(): same-second neighbors exist by design — "Before restore"
        // and "Restored" are written moments apart, and the LATER one is the
        // truthful anchor (wave-1 review: anchoring on the earlier twin
        // rebuilt the pre-restore text right after a restore).
        let cp = cps
            .iter()
            .rev()
            .find(|cp| cp.timestamp_ms() == ms && cp.state.is_some())?;
        store.checkpoint_state(cp)
    }

    /// Park the playhead at a rail x (window coords) and begin a continuous
    /// scrub; `pin` (shift-click) drops/clears the Compare playhead instead.
    /// Is there any PAST to view? False for a document with no journal and no
    /// checkpoints beyond the present (a zero-width axis) — parking there would
    /// preview "now" and needlessly enter read-only mode (P13: no view without
    /// content). Any journaled run IS a past, however brief (the pre-floor
    /// behavior — a flat px floor also blocked real sub-minute edits, review:
    /// five-lens pass); without runs, the 1.5px floor covers the seconds-old
    /// birth checkpoint an import writes: a document born moments ago has a
    /// birth record, not a past (a legacy checkpoint era clears it at
    /// CKPT_MIN_PX per span).
    pub(super) fn strip_has_past(&self) -> bool {
        let has_runs = !self.doc.journal().runs.is_empty();
        self.strip.bake.as_ref().is_some_and(|b| {
            let w = b.timeline.total_work;
            if has_runs { w > 0. } else { w > 1.5 }
        })
    }

    pub(super) fn strip_park_at_x(&mut self, x: f32, y: f32, pin: bool, cx: &mut Context<Self>) {
        // §3a arbitration: named objects act exactly, most specific first —
        // stations (a deliberate mark), then threads (a card's path), then
        // dates, then the two lanes.
        let station_pos = station_hit_at(
            &self.strip_ui.station_hits.borrow(), point(px(x), px(y)));
        if let Some(pos) = station_pos {
            if self.strip_has_past() {
                self.strip_save_live_locus();
                self.strip.parked = true;
                self.strip.scrubbing = false;
                self.strip.scrub_fabric = false;
                self.strip_scrub_to(pos, true, cx);
                self.strip_reveal_edit_at(pos);
            }
            return;
        }
        let thread_hit = self.strip_ui.thread_hits.borrow().iter()
            .find(|hit| hit.bounds.contains(&point(px(x), px(y)))).cloned();
        if let Some(hit) = thread_hit {
            let Some(pos) = self.strip_pos_at_fabric_x(x) else { return };
            self.strip_save_live_locus();
            self.strip.parked = true;
            self.strip.scrubbing = false;
            self.strip.scrub_fabric = false;
            self.strip_scrub_to(pos, false, cx);
            let work = self.strip.bake.as_ref().map(|b| b.timeline.work_at(pos))
                .unwrap_or(hit.work0);
            let span = hit.work1 - hit.work0;
            let f = if span.abs() < f32::EPSILON { 0. } else {
                ((work - hit.work0) / span).clamp(0., 1.)
            };
            let anchor = hit.anchor0 as f32
                + (hit.anchor1 as f32 - hit.anchor0 as f32) * f;
            // Deferred: mapping this byte through `last_frame` here would
            // read the PREVIOUS moment's layout (the scrub above just
            // changed the preview) — the reveal waits for its own frame,
            // where the packed card lands beside it.
            if let Some(preview) = self.history_preview.as_ref() {
                let rope = ropey::Rope::from_str(&preview.text);
                self.strip_ui.reveal_byte = Some(rope.char_to_byte(
                    (anchor.round().max(0.) as usize).min(rope.len_chars()),
                ));
            }
            self.past_card_focus = Some((hit.card_id, Instant::now()));
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(700)).await;
                let _ = this.update(cx, |editor, cx| {
                    if editor.past_card_focus.is_some_and(|(id, at)| {
                        id == hit.card_id && at.elapsed() >= Duration::from_millis(650)
                    }) {
                        editor.past_card_focus = None;
                        cx.notify();
                    }
                });
            }).detach();
            return;
        }
        let date_pos = self
            .strip_ui.date_hits
            .borrow()
            .iter()
            .find(|hit| hit.bounds.contains(&point(px(x), px(y))))
            .map(|hit| hit.at_ms);
        if let Some(pos) = date_pos {
            if self.strip_has_past() {
                self.strip_save_live_locus();
                self.strip.parked = true;
                self.strip.scrubbing = false;
                self.strip.scrub_fabric = false;
                self.strip_scrub_to(pos, true, cx);
                self.strip_reveal_edit_at(pos);
            }
            return;
        }
        // Two hit lanes, matching what each looks like (P7): the rail row and
        // everything above it is the seek bar — a click maps a FRACTION of the
        // whole history; the fabric below is the cloth itself — a click lands
        // on the moment UNDER the cursor, however the view is panned, and the
        // view never yanks away from what was just touched.
        let fabric = (*self.strip_ui.rail.borrow())
            .is_some_and(|g| y - g.band_top > strip::RAIL_Y + 8.);
        let pos = if fabric {
            self.strip_pos_at_fabric_x(x)
        } else {
            self.strip_pos_at_rail_x(x)
        };
        let Some(pos) = pos else {
            return;
        };
        // No history → never park (the reported guard).
        if !self.strip_has_past() {
            return;
        }
        if pin {
            self.strip_toggle_pin(pos, cx);
            return;
        }
        self.strip_save_live_locus();
        self.strip.parked = true;
        self.strip.scrubbing = true;
        self.strip.scrub_fabric = fabric;
        self.strip_ui.drag_moved = false;
        self.strip_scrub_to(pos, !fabric, cx);
    }

    /// The release detent (corridor fix 2026-07-16, amending §3a): a park
    /// that ENDS within a few work-px of a deliberate mark settles onto the
    /// mark's exact timestamp — a named version beats the half-sentence
    /// thirty seconds after it. The DRAG stays continuous (the live preview
    /// keeps its exactness under the hand); only the release settles, so the
    /// cloth contract holds while deliberate moments win the landing.
    pub(super) fn strip_settle_ms(&self, pos_ms: i64) -> i64 {
        // Comparing is fine forensics — B often needs the moment just
        // beside a mark, so the detent stands down while a pin is set
        // (corridor round two). The rescue visit keeps it.
        if self.strip.pin_ms.is_some() {
            return pos_ms;
        }
        let Some(bake) = self.strip.bake.as_ref() else {
            return pos_ms;
        };
        let (station_snap_px, now_snap_px) = strip_snap_radii();
        let w = bake.timeline.work_at(pos_ms);
        let station = bake.stations
            .iter()
            .map(|s| (s.at_ms, (bake.timeline.work_at(s.at_ms) - w).abs()))
            .filter(|(_, d)| *d <= station_snap_px)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let now_d = (bake.timeline.total_work - w).abs();
        if now_d <= now_snap_px
            && station.is_none_or(|(_, station_d)| now_d < station_d)
        {
            bake.now_ms
        } else {
            station.map_or(pos_ms, |(ms, _)| ms)
        }
    }

    /// One discrete pointer park = one reveal (§3a, corridor round three):
    /// scroll the preview to where the WRITING was at the parked moment —
    /// the run under t, its chars interpolated through the interior, or the
    /// latest run before it. A drag never reveals (the writer parked her
    /// eyes on a passage to watch it change under the scrub); keyboard
    /// steps don't either — the hand that points gets taken there, the keys
    /// that nudge keep the eye still. Deferred to the parked layout's own
    /// frame via `strip_ui.reveal_byte`.
    pub(super) fn strip_reveal_edit_at(&mut self, pos_ms: i64) {
        let ch = self
            .doc
            .journal()
            .runs
            .iter()
            .take_while(|r| r.t0 <= pos_ms)
            .last()
            .map(|r| {
                let ins = r.ins.chars().count();
                if pos_ms >= r.t1 {
                    r.pos + ins
                } else {
                    let span = (r.t1 - r.t0).max(1) as f32;
                    let f = ((pos_ms - r.t0) as f32 / span).clamp(0., 1.);
                    r.pos + (ins as f32 * f) as usize
                }
            });
        let (Some(ch), Some(preview)) = (ch, self.history_preview.as_ref()) else {
            return;
        };
        let rope = ropey::Rope::from_str(&preview.text);
        self.strip_ui.reveal_byte = Some(rope.char_to_byte(ch.min(rope.len_chars())));
    }

    /// Map a rail x (window coords) → fraction of the WHOLE history → wall ms.
    /// The thumb travels `min(total_work, rail_width)` (design §1): when the
    /// history fits, the rail and the fixed-scale fabric coincide 1:1; when it
    /// overflows, the thumb compresses the whole duration into the rail while
    /// the fabric follows under it. Both this input map and the painted thumb
    /// use `strip_travel`.
    pub(super) fn strip_pos_at_rail_x(&self, x: f32) -> Option<i64> {
        let geom = (*self.strip_ui.rail.borrow())?;
        let bake = self.strip.bake.as_ref()?;
        let travel = strip_travel(geom.rail_x1 - geom.rail_x0, bake.timeline.total_work);
        if travel <= 0. {
            return Some(bake.now_ms);
        }
        if x < geom.rail_x0 || x > geom.rail_x0 + travel {
            return None;
        }
        let frac = ((x - geom.rail_x0) / travel).clamp(0., 1.);
        Some(bake.timeline.wall_at(frac * bake.timeline.total_work))
    }

    /// The effective fabric pan: the stored offset clamped to the current
    /// geometry. Open stores f32::MAX to pin the view to the tail — the clamp
    /// resolves the sentinel against a rail width the strip only learns at
    /// paint (the geometry Rc is written per-frame).
    pub(super) fn strip_view(&self) -> f32 {
        let Some(geom) = *self.strip_ui.rail.borrow() else {
            return 0.;
        };
        let Some(bake) = self.strip.bake.as_ref() else {
            return 0.;
        };
        let max = (bake.timeline.total_work - (geom.rail_x1 - geom.rail_x0)).max(0.);
        self.strip.view_offset.clamp(0., max)
    }

    /// Map a fabric x (window coords) → the working px under the cursor at the
    /// CURRENT pan → wall ms. Direct manipulation of the visible cloth.
    pub(super) fn strip_pos_at_fabric_x(&self, x: f32) -> Option<i64> {
        let geom = (*self.strip_ui.rail.borrow())?;
        let bake = self.strip.bake.as_ref()?;
        let work = x - geom.rail_x0 + self.strip_view();
        if work < 0. || work > bake.timeline.total_work {
            return None;
        }
        Some(bake.timeline.wall_at(work))
    }

    /// The one live→parked seam: save the writer's live locus — the selection
    /// (P6: its offsets mean nothing against preview text, so it collapses)
    /// and the scroll — so EVERY departure hands the present back exactly as
    /// she left it. A no-op while already parked: the locus of record is the
    /// last live moment, not the last click; re-arming here is what lets a
    /// second dwell in one open-strip session return home too (the first
    /// departure consumed the values open_strip armed).
    pub(super) fn strip_save_live_locus(&mut self) {
        if self.strip.parked {
            return;
        }
        self.strip.saved_sel = Some(self.selected_range.clone());
        let c = self.selected_range.end;
        self.selected_range = c..c;
        self.strip.saved_scroll = Some(f32::from(self.scroll_top));
    }

    /// One scrub step: move the playhead and reconstruct the past (the mutable
    /// half of the stability law — the bake never moves; only these do).
    ///
    /// `lock` binds the fabric to the thumb: view = work − frac·travel, the
    /// one formula under which the playhead line passes through the thumb AND
    /// the correct spot in the cloth at every scale (at fitting scale it
    /// reduces to view = 0; at now it lands the view on the tail). Rail seeks,
    /// stepping, open and Now all lock; a fabric touch does NOT — the moment
    /// just clicked stays under the cursor, and the thumb alone shows the
    /// global position until the next rail interaction re-binds them.
    pub(super) fn strip_scrub_to(&mut self, pos_ms: i64, lock: bool, cx: &mut Context<Self>) {
        // Re-entering the past cancels a pending departure beat: the writer
        // changed her mind mid-return, and a stale StayOpen must not answer
        // for (or swallow) the next close — the rig's park-during-beat race.
        self.strip_ui.departure = None;
        // Every scrub voids an unconsumed reveal — it was computed for the
        // moment a CLICK parked, and must not land on whatever frame a later
        // drag or keystroke happens to paint. The discrete paths that want a
        // reveal re-arm it right after this call (§3a: one park, one reveal).
        self.strip_ui.reveal_byte = None;
        self.strip.pos_ms = pos_ms;
        self.strip_reconstruct(pos_ms);
        if lock {
            let view = {
                let geom = *self.strip_ui.rail.borrow();
                match (geom, self.strip.bake.as_ref()) {
                    (Some(g), Some(b)) => {
                        let rail_w = (g.rail_x1 - g.rail_x0).max(1.);
                        let total = b.timeline.total_work.max(f32::EPSILON);
                        let travel = strip_travel(rail_w, b.timeline.total_work);
                        let work = b.timeline.work_at(pos_ms);
                        Some((work - work / total * travel).max(0.))
                    }
                    _ => None,
                }
            };
            if let Some(v) = view {
                self.strip.view_offset = v;
            }
        }
        cx.notify();
    }

    /// Arrow keys while parked: step the playhead to the previous/next snap
    /// point — stations, the shoulders of big cuts, the ends. The rescue
    /// ratchet: "just before the damage" is one keypress, not a tremor.
    pub(super) fn strip_step(&mut self, dir: i64, cx: &mut Context<Self>) {
        let Some(bake) = self.strip.bake.as_ref() else {
            return;
        };
        let pos = self.strip.pos_ms;
        let next = if dir < 0 {
            bake.snap_ms.iter().rev().find(|&&t| t < pos).copied()
        } else {
            bake.snap_ms.iter().find(|&&t| t > pos).copied()
        };
        if let Some(t) = next {
            self.strip_save_live_locus();
            self.strip.parked = true;
            self.strip_scrub_to(t, true, cx);
        }
    }

    /// alt-arrows: the fine lane (§3a, corridor round two). Plain arrows walk
    /// the deliberate marks; a press here moves exactly one work-px of the
    /// fixed quant — the precise instrument for the moment BETWEEN marks that
    /// the release detent would otherwise make hard to reach by hand.
    pub(super) fn strip_fine_step(&mut self, dir: f32, cx: &mut Context<Self>) {
        if !self.strip.is_parked() {
            return;
        }
        let Some(bake) = self.strip.bake.as_ref() else {
            return;
        };
        let work = bake.timeline.work_at(self.strip.pos_ms) + dir;
        let pos = bake
            .timeline
            .wall_at(work.clamp(0., bake.timeline.total_work));
        if pos != self.strip.pos_ms {
            self.strip_scrub_to(pos, true, cx);
        }
    }

    /// Reconstruct the document as it stood at `pos_ms` (spec §2). Anchors on
    /// the latest materialized checkpoint ≤ t (the ms law), replays the journal
    /// forward through a bare `ReplayDoc` (no store — a scrub never journals),
    /// and shows it read-only through the EXISTING `history_preview` path so
    /// the margin lane hides and the canvas renders the past. Rightward drags
    /// advance the cached scratch incrementally; a leftward jump or a new
    /// anchor rebuilds it.
    pub(super) fn strip_reconstruct(&mut self, pos_ms: i64) {
        let anchor_ms: Option<i64> = self.strip.bake.as_ref().and_then(|b| {
            b.anchor_at(pos_ms)
        });
        let anchor_key = anchor_ms.unwrap_or(i64::MIN);
        let runs_until = self.doc.journal().runs_until(pos_ms);
        let reuse = self
            .strip
            .scratch
            .as_ref()
            .is_some_and(|s| s.anchor_ms == anchor_key && runs_until >= s.replay.applied);
        if !reuse {
            // A leftward drag within the SAME anchor rebuilds from the
            // scratch's own cached state; only a genuinely new anchor reads
            // the store (whose checkpoint list parse is per-call).
            let cached = self
                .strip
                .scratch
                .as_ref()
                .filter(|s| s.anchor_ms == anchor_key)
                .map(|s| s.anchor_state.clone());
            let (text, spans, blocks) = cached.unwrap_or_else(|| match anchor_ms {
                Some(a) => self
                    .checkpoint_state_at_ms(a)
                    .unwrap_or_else(|| (String::new(), SpanSet::default(), BlockMap::default())),
                None => (String::new(), SpanSet::default(), BlockMap::default()),
            });
            let applied = anchor_ms.map_or(0, |a| self.doc.journal().runs_until(a));
            let mut replay =
                strop_core::journal::ReplayDoc::new(&text, spans.clone(), blocks.clone(), applied);
            // Seam events at or before the anchor are already reflected in
            // the anchor state's own BlockMap — start the cursor past them.
            replay.seams_applied = anchor_ms.map_or(0, |a| self.doc.journal().seams_until(a));
            self.strip.scratch = Some(strip::ScrubDoc {
                replay,
                anchor_ms: anchor_key,
                anchor_state: (text, spans, blocks),
            });
        }
        // Advance forward to pos_ms (disjoint field borrows: scratch vs doc).
        // Unchanged replay on a reused scratch = the projection below would
        // rebuild an identical PreviewDoc — skip the O(doc) work per frame.
        let mut advanced = false;
        if let Some(scratch) = self.strip.scratch.as_mut() {
            advanced = scratch.replay.advance(self.doc.journal(), pos_ms);
        }
        if reuse && !advanced {
            return;
        }
        // Project the reconstructed rope + spans + blocks into a PreviewDoc.
        let Some(scratch) = self.strip.scratch.as_ref() else {
            return;
        };
        let text = scratch.replay.text();
        // The readout counts against the STATE'S OWN boundary (scopes-search
        // 6): park 2,000 words and the strip's report for that same moment
        // drops by 2,000, exactly like the live chip.
        let words = count_words(
            scratch
                .replay
                .rope
                .slice(strop_core::document::manuscript_range_of(
                    &scratch.replay.rope,
                    &scratch.replay.blocks,
                ))
                .chunks(),
        );
        let spans_bytes: Vec<(Range<usize>, InlineAttr)> = {
            let mut idx: Vec<usize> = text.char_indices().map(|(b, _)| b).collect();
            idx.push(text.len());
            let b = |ci: usize| idx.get(ci).copied().unwrap_or(text.len());
            scratch
                .replay
                .spans
                .spans()
                .iter()
                .map(|s| (b(s.range.start)..b(s.range.end), s.attr.clone()))
                .collect()
        };
        let kinds = scratch.replay.blocks.kinds().to_vec();
        // No diff coloring — the strip shows the past AS IT WAS, not a diff.
        self.history_preview = Some(PreviewDoc {
            text,
            inserts: Vec::new(),
            deletes: Vec::new(),
            spans_bytes,
            kinds,
            // The scrubbed moment's own seam (time-persistence 2/5), evolved
            // by the replay's Seam events.
            boundary: scratch.replay.blocks.boundary(),
            page: Default::default(),
        });
        self.strip.words_at = words;
    }

    /// Esc / the Now chip: drop the preview, return to the present, keep the
    /// strip open (spec §2). Also clears any Compare pin (review: every state
    /// needs an exit).
    pub(super) fn strip_return_to_now(&mut self, cx: &mut Context<Self>) {
        self.begin_strip_departure(StripDeparture::StayOpen, cx);
    }

    /// All non-Restore doors out of a parked/comparing frame share this
    /// return-through-now. A repeated command completes the pending door.
    pub(super) fn begin_strip_departure(
        &mut self,
        continuation: StripDeparture,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, started, from)) = self.strip_ui.departure.take() {
            // A second departure command during the beat completes the
            // pending departure immediately — with the NEW continuation,
            // never the stale one (Esc-then-close must close, not re-run
            // "stay open").
            self.strip_ui.departure = Some((continuation, started, from));
            self.finish_strip_departure(cx);
            return;
        }
        self.resolve_composer_draft(cx);
        self.resolve_strip_name_draft(cx);
        let from_ms = self.strip.pos_ms;
        let now = self
            .strip
            .bake
            .as_ref()
            .map_or_else(strop_core::journal::now_ms, |b| b.now_ms);
        self.strip.parked = false;
        self.strip.scrubbing = false;
        self.strip.pin_ms = None;
        self.compare.preview = None;
        self.compare.selection = None;
        self.strip.pos_ms = now;
        self.strip.scratch = None;
        // Re-pin the view to the tail — returning to now also returns the eye.
        self.strip.view_offset = f32::MAX;
        // Esc returns the identical frame: the live selection comes back (a
        // preview round-trip never mutates the document, so its offsets hold);
        // the preview's own selection dies with the preview.
        if let Some(s) = self.strip.saved_sel.take() {
            self.selected_range = s;
        }
        self.restore_strip_scroll();
        self.history_preview = None;
        // An unpainted reveal dies with the preview it aimed at — left alive,
        // the next LIVE frame would consume the past byte and drag the just-
        // restored scroll to wherever that moment's edit happened to be.
        self.strip_ui.reveal_byte = None;
        self.strip_ui.departure = Some((continuation, Instant::now(), from_ms));
        cx.notify();
        cx.spawn(async move |this, cx| {
            for _ in 0..6 {
                cx.background_executor()
                    .timer(Duration::from_millis(STRIP_DEPARTURE_MS / 6))
                    .await;
                let done = this.update(cx, |editor, cx| {
                    if editor.strip_ui.departure.is_none() {
                        return true;
                    }
                    cx.notify();
                    false
                });
                if !matches!(done, Ok(false)) { return }
            }
            this.update(cx, |editor, cx| editor.finish_strip_departure(cx)).ok();
        }).detach();
    }

    pub(super) fn finish_strip_departure(&mut self, cx: &mut Context<Self>) {
        let Some((continuation, _, _)) = self.strip_ui.departure.take() else { return };
        match continuation {
            StripDeparture::StayOpen => cx.notify(),
            StripDeparture::Close => self.close_strip_now(cx),
            StripDeparture::Panel => {
                self.close_strip_now(cx);
                self.enter_history(cx);
            }
        }
    }

    /// An edit gesture arrived while parked in the past (Bug B): the past is
    /// read-only, so the text is untouched and the banner's moment label
    /// pulses instead — the ONE uniform refusal for every mutation (insert,
    /// delete, format, block, undo, redo, link, paste, cut). No restore is
    /// ever committed by a keystroke (P2: the tool never wants). The fade
    /// alpha is a pure function of `Instant`; a short spawn loop re-notifies
    /// across the ~900ms so the flash actually decays on screen.
    pub(super) fn pulse_strip(&mut self, cx: &mut Context<Self>) {
        self.strip_ui.pulse = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            for _ in 0..STRIP_PULSE_FRAMES {
                cx.background_executor()
                    .timer(Duration::from_millis(STRIP_PULSE_MS / STRIP_PULSE_FRAMES))
                    .await;
                let cont = this.update(cx, |editor: &mut Editor, cx| {
                    let done = editor
                        .strip_ui.pulse
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(STRIP_PULSE_MS));
                    if done {
                        editor.strip_ui.pulse = None;
                    }
                    cx.notify();
                    done
                });
                // Stop once the fade finished (Ok(true)) or the entity is gone
                // (Err); keep re-notifying only while Ok(false).
                if !matches!(cont, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Compare (shift-click): a second faint playhead whose delta folds into
    /// the readout's single line. A second shift-click on/near it clears it.
    pub(super) fn strip_toggle_pin(&mut self, pos_ms: i64, cx: &mut Context<Self>) {
        let clear = self.strip.pin_ms.is_some_and(|p| {
            // Near the existing pin, in working px — a toggle-off.
            self.strip.bake.as_ref().is_some_and(|b| {
                (b.timeline.work_at(p) - b.timeline.work_at(pos_ms)).abs() < 8.
            })
        });
        if clear {
            self.strip.pin_ms = None;
            self.compare.preview = None;
            self.compare.selection = None;
        } else {
            self.strip.pin_ms = Some(pos_ms);
            self.strip.pin_words = self.strip_word_count_at(pos_ms);
            // Shift-click remains an expert entrance. If it targets the
            // parked frame, cache exactly the already reconstructed state.
            // An arbitrary A is materialized once by the same replay helper.
            self.compare.preview = if pos_ms == self.strip.pos_ms {
                self.history_preview.clone()
            } else {
                self.strip_preview_at(pos_ms)
            };
            self.compare.show_b = false;
            self.compare.active_b = false;
            self.compare.scroll_a = ScrollHandle::new();
            self.compare.scroll_b = ScrollHandle::new();
            self.compare.selection = None;
        }
        cx.notify();
    }

    pub(super) fn strip_begin_compare(&mut self, cx: &mut Context<Self>) {
        if !self.strip.is_parked() {
            return;
        }
        self.strip.pin_ms = Some(self.strip.pos_ms);
        self.strip.pin_words = self.strip.words_at;
        self.compare.preview = self.history_preview.clone();
        self.compare.show_b = false;
        self.compare.active_b = false;
        self.compare.scroll_a = ScrollHandle::new();
        self.compare.scroll_b = ScrollHandle::new();
        self.compare.selection = None;
        cx.notify();
    }

    pub(super) fn strip_done_comparing(&mut self, cx: &mut Context<Self>) {
        self.strip.pin_ms = None;
        self.compare.preview = None;
        self.compare.selection = None;
        cx.notify();
    }

    pub(super) fn strip_preview_at(&self, pos_ms: i64) -> Option<PreviewDoc> {
        let bake = self.strip.bake.as_ref()?;
        let anchor_ms = bake.anchor_at(pos_ms);
        let (text, spans, blocks) = match anchor_ms {
            Some(a) => self.checkpoint_state_at_ms(a)
                .unwrap_or_else(|| (String::new(), SpanSet::default(), BlockMap::default())),
            None => (String::new(), SpanSet::default(), BlockMap::default()),
        };
        let applied = anchor_ms.map_or(0, |a| self.doc.journal().runs_until(a));
        let mut replay = strop_core::journal::ReplayDoc::new(&text, spans, blocks, applied);
        replay.seams_applied = anchor_ms.map_or(0, |a| self.doc.journal().seams_until(a));
        replay.advance(self.doc.journal(), pos_ms);
        let text = replay.text();
        let mut idx: Vec<usize> = text.char_indices().map(|(b, _)| b).collect();
        idx.push(text.len());
        let byte = |ci: usize| idx.get(ci).copied().unwrap_or(text.len());
        let spans_bytes = replay.spans.spans().iter()
            .map(|s| (byte(s.range.start)..byte(s.range.end), s.attr.clone()))
            .collect();
        Some(PreviewDoc {
            text,
            inserts: Vec::new(),
            deletes: Vec::new(),
            spans_bytes,
            kinds: replay.blocks.kinds().to_vec(),
            boundary: replay.blocks.boundary(),
            page: Default::default(),
        })
    }

    /// Word count of the reconstruction at `pos_ms`, computed on a THROWAWAY
    /// `ReplayDoc` (never touching the cached scratch or the live preview) —
    /// used once when a Compare pin is set, so the readout's folded delta is
    /// free thereafter.
    pub(super) fn strip_word_count_at(&self, pos_ms: i64) -> usize {
        let Some(bake) = self.strip.bake.as_ref() else {
            return 0;
        };
        let anchor_ms = bake.anchor_at(pos_ms);
        let (text, spans, blocks) = match anchor_ms {
            Some(a) => self
                .checkpoint_state_at_ms(a)
                .unwrap_or_else(|| (String::new(), SpanSet::default(), BlockMap::default())),
            None => (String::new(), SpanSet::default(), BlockMap::default()),
        };
        let applied = anchor_ms.map_or(0, |a| self.doc.journal().runs_until(a));
        let mut replay = strop_core::journal::ReplayDoc::new(&text, spans, blocks, applied);
        replay.seams_applied = anchor_ms.map_or(0, |a| self.doc.journal().seams_until(a));
        replay.advance(self.doc.journal(), pos_ms);
        // Against the state's own boundary (scopes-search 6), like words_at.
        count_words(
            replay
                .rope
                .slice(strop_core::document::manuscript_range_of(
                    &replay.rope,
                    &replay.blocks,
                ))
                .chunks(),
        )
    }

    /// The strip's own Restore (spec §2): build a `CheckpointState`-shaped value
    /// from the reconstructed scratch and route through the SAME restore path
    /// as the panel (undoable forward edit, notes reanchor, the "Before
    /// restoring" and "Restored" checkpoints, the `Restore` event). Then the one
    /// lawful in-session re-bake (data changed) and a return to the new present.
    pub(super) fn strip_restore(&mut self, cx: &mut Context<Self>) {
        if !self.strip.is_parked() {
            return;
        }
        let Some(scratch) = self.strip.scratch.as_ref() else {
            self.strip_return_to_now(cx);
            return;
        };
        let text = scratch.replay.text();
        let spans = scratch.replay.spans.clone();
        let blocks = scratch.replay.blocks.clone();
        let from_unix = self.strip.pos_ms / 1000;
        // The strip epilogue (unpark, snap to now, re-bake) now lives inside
        // `restore_to_state` (F3) so every Restore entrance shares it.
        self.restore_to_state(text, spans, blocks, from_unix, cx);
        // Belt for the degraded no-store path (restore_to_state returned
        // before its epilogue): the strip still returns to the live now.
        if self.strip.parked {
            self.strip_return_to_now(cx);
        }
        cx.notify();
    }

    /// Wheel over the strip pans the FABRIC only (never the thumb, never the
    /// document — design §3); the view offset varies, the bake stays frozen.
    pub(super) fn strip_pan(&mut self, d: f32, cx: &mut Context<Self>) {
        let max = {
            let geom = *self.strip_ui.rail.borrow();
            match (geom, self.strip.bake.as_ref()) {
                (Some(g), Some(b)) => {
                    Some((b.timeline.total_work - (g.rail_x1 - g.rail_x0)).max(0.))
                }
                _ => None,
            }
        };
        let Some(max) = max else { return };
        // Resolve the pin-to-tail sentinel BEFORE the arithmetic: f32::MAX
        // absorbs the delta (MAX - d == MAX), which would eat the first wheel
        // tick after an open (review: five-lens pass, geometry).
        let base = self.strip.view_offset.clamp(0., max);
        self.strip.view_offset = (base - d).clamp(0., max);
        cx.notify();
    }

    /// The parked-mode banner (Bug B): a stale strip directly under the
    /// titlebar that IS the mode indicator for the text area while previewing
    /// the past — the mockup's history-preview variant (scene 1). **bold
    /// moment label** · "N words" · a dark [Restore] chip · "·" · "Esc
    /// returns". No lecture (P4). The moment label is the checkpoint's name
    /// (curly-quoted) when the playhead sits on a tick, else the bare date/
    /// time; it flashes seltint on a REFUSED edit (`pulse_strip`), fading over
    /// ~900ms — the read-only mode made visible, its refusal legible.
    pub(super) fn render_strip_banner(&self, _cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.strip.is_parked() {
            return None;
        }
        // The reading room's banner replaces this row while a Past read is
        // up; Esc restores the identical parked frame (Time 7).
        if self.cold_read.is_some() {
            return None;
        }
        let now_ms = self
            .strip
            .bake
            .as_ref()
            .map_or_else(strop_core::journal::now_ms, |b| b.now_ms);
        // On a station tick → its name, curly-quoted; else the date/time.
        let at_station = self.strip.bake.as_ref().and_then(|b| {
            let play = b.timeline.work_at(self.strip.pos_ms);
            b.stations
                .iter()
                .filter(|s| !s.label.is_empty())
                .find(|s| (s.x - play).abs() < 5.)
                .map(|s| format!("\u{201c}{}\u{201d}", s.label))
        });
        let moment = at_station.unwrap_or_else(|| strip::format_moment(self.strip.pos_ms, now_ms));
        let words = format!("{} words", format_thousands(self.strip.words_at));
        // The refusal pulse: seltint (0xC8A951 @ .33) decaying to 0 across the
        // pulse window — a pure function of the stored Instant.
        let pulse_a = self.strip_ui.pulse.map_or(0., |t| {
            let e = t.elapsed().as_millis() as f32 / STRIP_PULSE_MS as f32;
            (0.33 * (1. - e)).clamp(0., 0.33)
        });

        Some(
            div()
                .absolute()
                .top(px(BAR_HEIGHT))
                .left_0()
                .right_0()
                .h(px(30.))
                .bg(rgb(0xEFEEEA))
                .border_b_1()
                .border_color(rgb(RULE_COLOR))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(9.))
                .font_family("PT Sans")
                .text_size(px(12.))
                .text_color(rgb(MUTED_COLOR))
                // A click on the banner is not a document click.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(tint(0xC8A951, pulse_a))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(TEXT_COLOR))
                        .child(moment),
                )
                .child(div().child(format!("\u{b7} {words}")))
                .child(div().child("Esc returns")),
        )
    }
}

/// The strip's painted rail geometry (WINDOW coords), captured each paint so
/// the scrub mouse handlers map a pointer against the SAME bounds the fabric
/// drew (see `strip_ui.rail`).
#[derive(Clone, Copy)]
pub struct StripGeom {
    pub(super) rail_x0: f32,
    pub(super) rail_x1: f32,
    /// The strip band's top edge (window coords) — the click-lane split
    /// (rail seek vs fabric touch) is a y-decision.
    pub(super) band_top: f32,
}

#[derive(Clone)]
pub(super) struct StripDateHit {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) at_ms: i64,
}

#[derive(Clone)]
pub(super) struct StripThreadHit {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) card_id: u64,
    pub(super) work0: f32,
    pub(super) work1: f32,
    pub(super) anchor0: usize,
    pub(super) anchor1: usize,
}

#[derive(Clone)]
pub(super) struct StripStationHit {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) tick_x: f32,
    pub(super) at_ms: i64,
    pub(super) rank: u8,
}

#[derive(Clone)]
pub(super) struct StripWellHit {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) start_ms: i64,
}

pub(super) fn station_hit_at(hits: &[StripStationHit], p: Point<Pixels>) -> Option<i64> {
    hits.iter()
        .filter(|hit| hit.bounds.contains(&p))
        .min_by(|a, b| {
            (f32::from(p.x) - a.tick_x).abs()
                .total_cmp(&(f32::from(p.x) - b.tick_x).abs())
                .then(a.rank.cmp(&b.rank))
        })
        .map(|hit| hit.at_ms)
}

/// The thumb's travel: `min(total_work, rail_width)` (design §1). When the
/// history fits, the rail and the fixed-scale fabric coincide 1:1; when it
/// overflows, the thumb compresses the whole duration into the rail.
pub(super) fn strip_travel(rail_w: f32, total_work: f32) -> f32 {
    total_work.min(rail_w).max(0.)
}

pub(super) const STRIP_STATION_SNAP_PX: f32 = 4.;
pub(super) const STRIP_NOW_SNAP_PX: f32 = 12.;

pub(super) fn strip_snap_radii() -> (f32, f32) {
    (STRIP_STATION_SNAP_PX, STRIP_NOW_SNAP_PX)
}

/// Window x of the sheet's cream tail edge for the current fixed-scale view.
pub(super) fn strip_sheet_tail(rail_x0: f32, rail_x1: f32, total_work: f32, view: f32) -> f32 {
    (rail_x0 + total_work - view).clamp(rail_x0, rail_x1)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StripTopSlots {
    pub(super) readout: (f32, f32),
    pub(super) close: (f32, f32),
}

/// Allocate the strip's two standing frame-owned addresses together.
pub(super) fn strip_top_slots(frame_w: f32, readout_w: f32) -> StripTopSlots {
    let close_w = 19.;
    let close_x = (frame_w - 8. - close_w).max(0.);
    let readout_x = strip::SIDE_PAD;
    // The smallest dock (Restore + ellipsis) must retain one legal fallback
    // even when the readout degrades on a narrow frame.
    let readout_limit = (close_x - 2. * GAP_DOCK - 80. - readout_x).max(0.);
    let readout_w = readout_w.min(readout_limit);
    StripTopSlots {
        readout: (readout_x, readout_w),
        close: (close_x, close_w),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum NowHome {
    Selvage(f32),
    Cap,
}

pub(super) fn strip_now_home(tail_x: f32, label_w: f32, rail_x1: f32) -> NowHome {
    let x = tail_x + 14.;
    if x + label_w + 14. <= rail_x1 {
        NowHome::Selvage(x)
    } else {
        NowHome::Cap
    }
}

pub(super) const GAP_DOCK: f32 = 10.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripDockTier {
    More,
    Name,
    NameCompare,
}

pub(super) fn strip_dock_tier(free_interval: f32) -> StripDockTier {
    if free_interval >= 230. {
        StripDockTier::NameCompare
    } else if free_interval >= 104. {
        StripDockTier::Name
    } else {
        StripDockTier::More
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StripDockGeometry {
    pub(super) x: f32,
    pub(super) fallback: f32,
    pub(super) traveling: bool,
}

/// P14's complete placement law. Sizing has already happened from the frame's
/// free interval; this function decides only where that immutable tier sits.
/// One motion, no flip: the dock trails the playhead and parks gracefully at
/// BOTH rails — the field verdict (2026-07-18) was that the left edge's clamp
/// felt right and the right edge's side-swap jump did not, so the clamp is
/// the whole law: position is continuous in playhead_x, |Δdock| ≤ |Δplayhead|.
pub(super) fn strip_dock_geometry(
    playhead_x: f32,
    dock_w: f32,
    readout_r: f32,
    right_edge: f32,
    naming: bool,
) -> StripDockGeometry {
    let fallback = readout_r + GAP_DOCK;
    let right_limit = right_edge - GAP_DOCK;
    if naming || fallback + dock_w > right_limit {
        return StripDockGeometry { x: fallback, fallback, traveling: false };
    }
    let x = (playhead_x + GAP_DOCK).min(right_limit - dock_w).max(fallback);
    StripDockGeometry { x, fallback, traveling: x > fallback }
}

impl Editor {
    /// The parked banner's `Read`-verb gate (Regions 1): the checkpoint —
    /// by INDEX — whose materialized tick the playhead resolves to within
    /// the 5-working-px window; label rank irrelevant, never `state_at`.
    pub(super) fn strip_read_target(&self) -> Option<usize> {
        let b = self.strip.bake.as_ref()?;
        let play = b.timeline.work_at(self.strip.pos_ms);
        let store = self.store.as_ref()?;
        store.checkpoints().iter().enumerate().find_map(|(i, cp)| {
            (cp.state.is_some()
                && (b.timeline.work_at(cp.timestamp_ms()) - play).abs() < 5.)
                .then_some(i)
        })
    }

    /// The bottom strip overlay (spec §0): machine-room dark, the seek-bar
    /// floor. The fabric + rail + thumb + ticks + labels are custom-painted by
    /// `StripElement`; the readout / Restore / Now chips are real divs on top
    /// (each `stop_propagation`, so a click on a control never scrubs — the
    /// hit-region rule, review mid). The container owns the scrub gesture
    /// (mousedown = park, drag = continuous, up/up_out = end — the selection-
    /// drag pattern) and pans the fabric on wheel.
    pub(super) fn render_strip(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.strip.open {
            return None;
        }
        // A Past cold read hides the strip's ELEMENT; the parked state
        // survives untouched and Esc returns the identical frame (Time 7).
        if self.cold_read.is_some() {
            return None;
        }
        let parked = self.strip.parked;
        // CONTENT width, not viewport: the strip is a child of the CSD-inset
        // surface, so slot x's live in its domain — viewport width overflows
        // the visible frame by a gutter per floating side (the clipped-Now
        // bug, 2026-07-17; same lesson as the invisible rail).
        let desk_w = self.content_width(window);
        let now_ms = self
            .strip
            .bake
            .as_ref()
            .map_or_else(strop_core::journal::now_ms, |b| b.now_ms);
        let center_mode = strip_center_mode(parked, self.strip.pin_ms.is_some());
        let comparing = center_mode == StripCenterMode::Comparing;
        let readout = if parked {
            strip::format_readout(self.strip.pos_ms, self.strip.words_at, now_ms)
        } else {
            strip::format_readout(now_ms, self.word_count, now_ms)
        };
        let now_label = "Now";
        let now_label_w = match self.strip_ui.now_w.get() {
            Some(w) => w,
            None => {
                let now_run = TextRun {
                    len: now_label.len(),
                    font: window.text_style().font(),
                    color: rgb(0xE7E1D0).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let w = f32::from(window.text_system()
                    .shape_line(now_label.into(), px(11.), &[now_run], None).width());
                self.strip_ui.now_w.set(Some(w));
                w
            }
        };
        let measure_text = |text: &str, size: f32| {
            let run = TextRun {
                len: text.len(),
                font: window.text_style().font(),
                color: rgb(0xE7E1D0).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(window.text_system()
                .shape_line(text.into(), px(size), &[run], None).width())
        };
        let readout_w = if let Some(pin) = self.strip.pin_ms.filter(|_| parked) {
            let forms = strip::compare_readouts(
                pin, self.strip.pin_words, self.strip.pos_ms,
                self.strip.words_at, now_ms);
            measure_text(&forms.full_a, 12.) + measure_text(&forms.full_b, 12.) + 38.
        } else {
            measure_text(&readout, 12.) + 16.
        };
        let slots = strip_top_slots(desk_w, readout_w);
        let readout_r = slots.readout.0 + slots.readout.1;
        let rail_x0 = strip::SIDE_PAD;
        let rail_x1 = desk_w - strip::SIDE_PAD;
        let view = self.strip.bake.as_ref().map_or(0., |b| self.strip.view_offset.clamp(
            0., (b.timeline.total_work - (rail_x1 - rail_x0)).max(0.)));
        let playhead_x = self.strip.bake.as_ref().map_or(rail_x0, |b| {
            (rail_x0 + b.timeline.work_at(self.strip.pos_ms) - view)
                .clamp(rail_x0, rail_x1)
        });
        let tail_x = self.strip.bake.as_ref().map_or(rail_x0, |b| {
            strip_sheet_tail(rail_x0, rail_x1, b.timeline.total_work, view)
        });
        let now_home = strip_now_home(tail_x, now_label_w, rail_x1);
        let now_x = match now_home {
            NowHome::Selvage(x) => x,
            NowHome::Cap => slots.close.0 - 12. - now_label_w,
        };
        // P14: every collision is declared. At the Cap home the Now label
        // shares the dock's row, so the label's padded box — not close —
        // bounds the dock; C5 then sizes the tier from that same interval.
        let dock_right_edge = match now_home {
            NowHome::Selvage(_) => slots.close.0,
            NowHome::Cap => now_x - 12.,
        };
        let free_interval = (dock_right_edge - GAP_DOCK) - (readout_r + GAP_DOCK);
        let restore_w = measure_text("Restore", 11.) + 16.;
        let verb_interval = (free_interval - if parked { restore_w + 6. } else { 0. }).max(0.);
        let dock_tier = strip_dock_tier(verb_interval);
        let composer_w = verb_interval.min(280.);
        let center_w = if self.strip_ui.name_input.is_some() {
            composer_w
        } else if comparing {
            measure_text("Done comparing", 11.) + 12.
        } else {
            match dock_tier {
                StripDockTier::NameCompare =>
                    measure_text("Name this version", 11.) + 12.
                        + measure_text("Compare", 11.) + 24.,
                StripDockTier::Name => measure_text("Name version", 11.) + 12.,
                StripDockTier::More => measure_text("…", 11.) + 12.,
            }
        };
        let dock_w = center_w + if parked { restore_w + 6. } else { 0. };
        let dock = strip_dock_geometry(
            playhead_x, dock_w, readout_r, dock_right_edge,
            self.strip_ui.name_input.is_some());

        // Recessed data. It has no border, hover, or pointer semantics.
        let chip = |label: SharedString, bright: bool| {
            div()
                .px(px(4.))
                .py(px(3.))
                .font_family("PT Sans")
                .text_size(px(11.))
                .text_color(if bright { rgb(0xE7E1D0) } else { rgb(0x8F8A7C) })
                .child(label)
        };

        let readout_chip = if let Some(pin) = self.strip.pin_ms.filter(|_| parked) {
            let forms = strip::compare_readouts(
                pin, self.strip.pin_words, self.strip.pos_ms,
                self.strip.words_at, now_ms);
            let measure = |s: &str| {
                let run = TextRun {
                    len: s.len(),
                    font: window.text_style().font(),
                    color: rgb(0xE7E1D0).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                f32::from(window.text_system()
                    .shape_line(s.into(), px(12.), &[run], None).width()) + 16.
            };
            let available = slots.readout.1.max(120.);
            let full_w = measure(&forms.full_a) + measure(&forms.full_b) + 6.;
            let shared_w = forms.shared_date.as_ref().map(|(date, a, b)| {
                measure(date) + measure(a) + measure(b) + 12.
            });
            let short_w = measure(&forms.short_a) + measure(&forms.short_b) + 6.;
            let tier = strip::compare_chip_tier(
                available, full_w, shared_w, short_w);
            let (a, b, date) = match tier {
                strip::CompareChipTier::Full =>
                    (Some(forms.full_a), forms.full_b, None),
                strip::CompareChipTier::SharedDate => {
                    let (date, a, b) = forms.shared_date
                        .expect("the shared-date tier requires a shared date");
                    (Some(a), b, Some(date))
                }
                strip::CompareChipTier::ShortDates =>
                    (Some(forms.short_a), forms.short_b, None),
                strip::CompareChipTier::ActiveOnly =>
                    (None, forms.full_b, None),
            };
            let b_chip = chip(b.into(), true).text_size(px(12.));
            div().id("strip-readout").occlude().flex().items_center().gap(px(6.))
                .when_some(date, |d, date| d.child(
                    chip(date.into(), false).text_size(px(12.))))
                .when_some(a, |d, a| d.child(
                    chip(a.into(), false).text_size(px(12.))))
                .child(b_chip)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        } else {
            div().id("strip-readout").occlude()
                .child(chip(readout.into(), true).text_size(px(12.)).min_w(px(220.)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };

        let restore_btn = div()
            .id("strip-restore")
            .occlude()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(4.))
            .bg(rgb(0x2E2C22))
            .cursor(CursorStyle::PointingHand)
            .font_family("PT Sans")
            .text_size(px(11.))
            .text_color(rgb(0xE7E1D0))
            .hover(|d| d.bg(rgb(0x3A3728)))
            .child("Restore")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    editor.strip_restore(cx);
                }),
            );

        // Now: dim at the present, bright when parked (it and Restore announce
        // themselves as the pair they are — design §3, review H4: the two
        // exits from the past light up in the same beat). Click / Esc return.
        let now_chip = div()
            .id("strip-now")
            .font_family("PT Sans")
            .text_size(px(11.))
            .text_color(if parked { rgb(0xE7E1D0) } else { rgb(0x8F8A7C) })
            .child(now_label)
            .when(parked, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .border_b_1()
                    .border_dashed()
                    .border_color(rgb(0xE7E1D0))
            });

        // Close affordance (Bug C): the pictorial dismiss saltire in the
        // strip's top-right (muted → bright on hover, pointing hand) — the
        // strip is chrome, so it takes the drawn mark, not the type's "×"
        // (docs/iconography.md). Closes the strip from ANY state; click-away
        // deliberately still does not.
        let close_x = div()
            .id("strip-close")
            .occlude()
            .px(px(4.))
            .py(px(2.))
            .cursor(CursorStyle::PointingHand)
            .group("strip-close")
            .child(
                icon(icons::DISMISS, 11., 0x8F8A7C)
                    .group_hover("strip-close", |s| s.text_color(rgb(0xE7E1D0))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    editor.close_strip(cx);
                }),
            );

        let strip_action = |id: &'static str, label: &'static str| {
            // The product's dashed actionable mark in CHROME ink:
            // `inline_action` hovers toward page ink, which on the dark desk
            // reads as a blackout (corridor report, 2026-07-16). A chrome
            // action brightens toward the desk's bright ink instead — hover
            // makes it MORE visible, same dashes, same grammar.
            div()
                .id(id)
                .cursor(CursorStyle::PointingHand)
                .text_color(rgb(0x8F8A7C))
                .border_b_1()
                .border_dashed()
                .border_color(rgb(0x8F8A7C))
                .hover(|d| d.text_color(rgb(0xE7E1D0)).border_color(rgb(0xE7E1D0)))
                .px(px(6.))
                .py(px(3.))
                .font_family("PT Sans")
                .text_size(px(11.))
                .child(label)
        };
        let center = if comparing {
            div().child(
                strip_action("strip-done-comparing", "Done comparing").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        editor.strip_done_comparing(cx);
                    }),
                ),
            )
        } else if let Some(input) = self.strip_ui.name_input.clone() {
            let empty = input.read(cx).content.is_empty();
            div()
                .relative()
                .w(px(composer_w))
                .h(px(22.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(empty, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(7.))
                            .top(px(3.))
                            .font_family("PT Sans")
                            .text_size(px(13.))
                            .text_color(rgb(0x8F8A7C))
                            .child("Version name"),
                    )
                })
                .child(input)
        } else if dock_tier != StripDockTier::More {
            // Parked ON a writer-named version (the detent's common landing),
            // the verb inverts to Rename (§3c): the composer opens holding
            // the current name; clearing it demotes.
            let renaming = parked
                && self.strip_named_station_at(self.strip.pos_ms).is_some();
            let label = match (renaming, dock_tier == StripDockTier::NameCompare) {
                (true, true) => "Rename this version",
                (true, false) => "Rename version",
                (false, true) => "Name this version",
                (false, false) => "Name version",
            };
            let naming = strip_action("strip-name-version", label).on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    editor.open_strip_name(window, cx);
                }),
            );
            div().flex().items_center().gap(px(12.)).child(naming)
                .when(center_mode == StripCenterMode::Parked
                    && dock_tier == StripDockTier::NameCompare, |d| d.child(
                    strip_action("strip-compare", "Compare").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            editor.strip_begin_compare(cx);
                        }),
                    )
                ))
        } else {
            div().child(
                strip_action("strip-more", "…").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        editor.open_strip_name(window, cx);
                    }),
                ),
            )
        };

        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(strip::STRIP_H))
                .bg(rgb(strip::DESK))
                .border_t_1()
                .border_color(rgb(0x3A382E))
                .occlude()
                // Scrub: mousedown parks (shift = Compare pin), drag scrubs
                // continuously, up/up_out end — the selection-drag pattern.
                // The y decides the lane: rail = seek the whole, fabric =
                // touch the moment under the cursor; a drag stays in the lane
                // it started in.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        editor.resolve_strip_name(window, cx);
                        editor.strip_ui.drag_origin = Some(ev.position);
                        editor.strip_ui.drag_moved = false;
                        editor.strip_park_at_x(
                            f32::from(ev.position.x),
                            f32::from(ev.position.y),
                            ev.modifiers.shift,
                            cx,
                        );
                    }),
                )
                .on_mouse_move(cx.listener(|editor, ev: &MouseMoveEvent, _, cx| {
                    if !editor.strip.scrubbing {
                        let station = station_hit_at(
                            &editor.strip_ui.station_hits.borrow(), ev.position);
                        let thread = editor.strip_ui.thread_hits.borrow().iter()
                            .find(|hit| hit.bounds.contains(&ev.position))
                            .map(|hit| hit.card_id);
                        if thread != editor.strip_ui.hover_thread {
                            editor.strip_ui.hover_thread = thread;
                            cx.notify();
                        }
                        let hover = editor
                            .strip_ui.date_hits
                            .borrow()
                            .iter()
                            .find(|hit| hit.bounds.contains(&ev.position))
                            .map(|hit| hit.at_ms);
                        let well = editor.strip_ui.well_hits.borrow().iter()
                            .find(|hit| hit.bounds.contains(&ev.position))
                            .map(|hit| hit.start_ms);
                        if station != editor.strip.hover_station_ms
                            || hover != editor.strip.hover_date_ms
                            || well != editor.strip.hover_well_start_ms
                        {
                            editor.strip.hover_station_ms = station;
                            editor.strip.hover_date_ms = hover;
                            editor.strip.hover_well_start_ms = well;
                            cx.notify();
                        }
                    }
                    if editor.strip.scrubbing && ev.pressed_button == Some(MouseButton::Left) {
                        if let Some(origin) = editor.strip_ui.drag_origin {
                            let dx = f32::from(ev.position.x - origin.x);
                            let dy = f32::from(ev.position.y - origin.y);
                            editor.strip_ui.drag_moved |= dx * dx + dy * dy >= 9.;
                        }
                        let fabric = editor.strip.scrub_fabric;
                        let pos = if fabric {
                            editor.strip_pos_at_fabric_x(f32::from(ev.position.x))
                        } else {
                            editor.strip_pos_at_rail_x(f32::from(ev.position.x))
                        };
                        if let Some(pos) = pos {
                            editor.strip_scrub_to(pos, !fabric, cx);
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseUpEvent, _, cx| {
                        if editor.strip.scrubbing {
                            editor.strip.scrubbing = false;
                            let settled = editor.strip_settle_ms(editor.strip.pos_ms);
                            if settled != editor.strip.pos_ms {
                                editor.strip_scrub_to(settled, false, cx);
                            }
                            if !editor.strip_ui.drag_moved {
                                editor.strip_reveal_edit_at(editor.strip.pos_ms);
                            }
                        }
                        editor.strip_ui.drag_origin = None;
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseUpEvent, _, cx| {
                        if editor.strip.scrubbing {
                            editor.strip.scrubbing = false;
                            let settled = editor.strip_settle_ms(editor.strip.pos_ms);
                            if settled != editor.strip.pos_ms {
                                editor.strip_scrub_to(settled, false, cx);
                            }
                            if !editor.strip_ui.drag_moved {
                                editor.strip_reveal_edit_at(editor.strip.pos_ms);
                            }
                        }
                        editor.strip_ui.drag_origin = None;
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|editor, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let on_rail = (*editor.strip_ui.rail.borrow()).is_some_and(|geom| {
                            let y = f32::from(ev.position.y);
                            y >= geom.band_top
                                && y - geom.band_top <= strip::RAIL_Y + 8.
                        });
                        if on_rail {
                            editor.strip_return_to_now(cx);
                        }
                    }),
                )
                .on_scroll_wheel(cx.listener(|editor, ev: &ScrollWheelEvent, _, cx| {
                    cx.stop_propagation();
                    let d = f32::from(ev.delta.pixel_delta(px(16.)).y)
                        + f32::from(ev.delta.pixel_delta(px(16.)).x);
                    editor.strip_pan(d, cx);
                }))
                .child(StripElement { editor: cx.entity() })
                // The sheet origin owns the readout. Every top-row slot takes
                // the same 22px centered band — one row, one optical baseline.
                .child(
                    div()
                        .absolute()
                        .left(px(slots.readout.0))
                        .top(px(4.))
                        .w(px(slots.readout.1))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .child(readout_chip),
                )
                // P14: the moment verbs travel with the live playhead. Mouse
                // move bubbles to the container, so the dock rides a scrub.
                .when(parked || self.strip.scrubbing, |strip| strip.child(
                    div()
                        .absolute()
                        .left(px(dock.x))
                        .top(px(4.))
                        .w(px(dock_w))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(!self.strip.scrubbing, |d| d.occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
                        .child(restore_btn)
                        .child(center),
                ))
                // Now belongs to the selvage when the desk has room. Its
                // padded chrome target paints after the fabric's dimming; the
                // top-row end cap is only the declared collision fallback.
                .child(
                    div()
                        .absolute()
                        .left(px(now_x - 12.))
                        .w(px(now_label_w + 24.))
                        .top(px(match now_home {
                            NowHome::Selvage(_) => strip::TOP_ROW_H + 2.,
                            NowHome::Cap => 4.,
                        }))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(now_chip)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                editor.resolve_strip_name(window, cx);
                                editor.strip_return_to_now(cx);
                            }),
                        )
                )
                .child(
                    div().absolute().left(px(slots.close.0)).top(px(4.)).child(close_x),
                ),
        )
    }
}

pub(super) struct StripElement {
    pub(super) editor: Entity<Editor>,
}

impl IntoElement for StripElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

/// A shaped strip label, positioned at bake-time geometry (never re-shaped
/// mid-scrub — the stability law; shaping only ever happens in prepaint, per
/// the 2026-06-12 sprite-corruption rule).
pub(super) struct StripText {
    pub(super) origin: Point<Pixels>,
    pub(super) line: gpui::ShapedLine,
    pub(super) at_ms: Option<i64>,
}

#[derive(Default)]
pub(super) struct StripPrepaint {
    pub(super) rail_x0: f32,
    pub(super) rail_x1: f32,
    pub(super) band_top: f32,
    pub(super) view: f32,
    pub(super) labels: Vec<StripText>,
    pub(super) dates: Vec<StripText>,
    pub(super) wells: Vec<StripText>,
    pub(super) station_hitboxes: Vec<Hitbox>,
    pub(super) date_hitboxes: Vec<Hitbox>,
    pub(super) thread_hitboxes: Vec<Hitbox>,
}

impl Element for StripElement {
    type RequestLayoutState = ();
    type PrepaintState = StripPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let _guard = DrawGuard::enter();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let _guard = DrawGuard::enter();
        let editor = self.editor.read(cx);
        let rail_x0 = f32::from(bounds.origin.x) + strip::SIDE_PAD;
        let rail_x1 = f32::from(bounds.origin.x + bounds.size.width) - strip::SIDE_PAD;
        let band_top = f32::from(bounds.origin.y);
        let Some(bake) = editor.strip.bake.as_ref() else {
            return StripPrepaint {
                rail_x0,
                rail_x1,
                band_top,
                view: 0.,
                ..Default::default()
            };
        };
        // The effective pan: the stored offset clamped to THIS frame's
        // geometry (open stores f32::MAX = "pin to the tail").
        let view = editor
            .strip
            .view_offset
            .clamp(0., (bake.timeline.total_work - (rail_x1 - rail_x0)).max(0.));
        let fab_x = |work: f32| rail_x0 + work - view;
        let tail_x = strip_sheet_tail(rail_x0, rail_x1, bake.timeline.total_work, view);
        let mut thread_hits = Vec::new();
        let mut thread_hitboxes = Vec::new();
        for thread in &bake.threads {
            for segment in &thread.segments {
                for pair in segment.windows(2) {
                    let x0 = fab_x(pair[0].x);
                    let x1 = fab_x(pair[1].x);
                    if x1 < rail_x0 || x0 > tail_x { continue; }
                    let y0 = band_top + pair[0].y;
                    let y1 = band_top + pair[1].y;
                    let steps = (x1 - x0).abs().max((y1 - y0).abs()).ceil().max(1.) as usize;
                    for i in 0..steps {
                        let f0 = i as f32 / steps as f32;
                        let f1 = (i + 1) as f32 / steps as f32;
                        let x = x0 + (x1 - x0) * f0;
                        let y = y0 + (y1 - y0) * f0;
                        let bounds = Bounds::new(
                            point(px(x - 2.), px(y - 2.)), size(px(5.), px(5.)),
                        );
                        thread_hitboxes.push(window.insert_hitbox(
                            bounds, HitboxBehavior::Normal));
                        thread_hits.push(StripThreadHit {
                            bounds,
                            card_id: thread.card_id,
                            work0: pair[0].x + (pair[1].x - pair[0].x) * f0,
                            work1: pair[0].x + (pair[1].x - pair[0].x) * f1,
                            anchor0: (pair[0].anchor as f32
                                + (pair[1].anchor as f32 - pair[0].anchor as f32) * f0)
                                .round().max(0.) as usize,
                            anchor1: (pair[0].anchor as f32
                                + (pair[1].anchor as f32 - pair[0].anchor as f32) * f1)
                                .round().max(0.) as usize,
                        });
                    }
                }
            }
        }
        *editor.strip_ui.thread_hits.borrow_mut() = thread_hits;
        let shape = |text: &str, size: f32, color: u32, w: &mut Window| {
            let run = TextRun {
                len: text.len(),
                font: gpui::font("PT Sans"),
                color: rgb(color).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            w.text_system()
                .shape_line(SharedString::from(text.to_owned()), px(size), &[run], None)
        };
        // Station labels — only the ones the bake kept, and only within view.
        // Two rows at a 13px pitch (an 11px face needs ~13px of line — the v1
        // 11px pitch overprinted row two into row one's descenders). The label
        // near the playhead brightens with its tick (association by light,
        // design §2) — legal here because prepaint re-shapes every frame.
        let pos = editor.strip.pos_ms;
        let mut labels = Vec::new();
        for st in &bake.stations {
            if !st.show || st.label.is_empty() {
                continue;
            }
            let wx = fab_x(st.x);
            if wx < rail_x0 - 60. || wx > rail_x1 + 60. {
                continue;
            }
            let near = editor.strip.hover_station_ms == Some(st.at_ms)
                || (st.at_ms - pos).abs() < 45_000;
            let line = shape(&st.label, 11., if near { 0xEAE4D2 } else { 0xC1BBA9 }, window);
            let lx = if st.flip_left {
                wx - f32::from(line.width) - 3.
            } else {
                wx + 3.
            };
            if let Some(now_w) = editor.strip_ui.now_w.get()
                && let NowHome::Selvage(now_x) = strip_now_home(tail_x, now_w, rail_x1)
                && lx < now_x + now_w
                && now_x < lx + f32::from(line.width)
            {
                continue;
            }
            let ly = band_top + strip::TOP_ROW_H + 2. + (st.row as f32) * 13.;
            labels.push(StripText {
                origin: point(px(lx), px(ly)),
                line,
                at_ms: Some(st.at_ms),
            });
        }
        // One target owns each station's painted tick and, when present, its
        // label. Midpoints clip transparent padding so neighbours never
        // overlap; omitted labels retain a 12×24 target.
        let mut station_order: Vec<_> = bake.stations.iter().enumerate()
            .map(|(i, st)| (i, fab_x(st.x))).collect();
        station_order.sort_by(|a, b| a.1.total_cmp(&b.1)
            .then(bake.stations[a.0].rank.cmp(&bake.stations[b.0].rank)));
        let mut station_hits = Vec::new();
        let mut station_hitboxes = Vec::new();
        for (order, &(i, tick_x)) in station_order.iter().enumerate() {
            if tick_x < rail_x0 - 8. || tick_x > rail_x1 + 8. { continue; }
            let st = &bake.stations[i];
            let label = labels.iter().find(|l| l.at_ms == Some(st.at_ms));
            let mut left = tick_x - 6.;
            let mut right = tick_x + 6.;
            if let Some(label) = label {
                left = left.min(f32::from(label.origin.x) - 3.);
                right = right.max(f32::from(label.origin.x + label.line.width) + 3.);
            }
            if order > 0 {
                left = left.max((station_order[order - 1].1 + tick_x) / 2.);
            }
            if order + 1 < station_order.len() {
                right = right.min((tick_x + station_order[order + 1].1) / 2.);
            }
            if right <= left { continue; }
            let bounds = Bounds::new(
                point(px(left), px(band_top + strip::TOP_ROW_H)),
                size(px(right - left), px(strip::LABEL_LANE_H.max(24.))),
            );
            station_hitboxes.push(window.insert_hitbox(bounds, HitboxBehavior::Normal));
            station_hits.push(StripStationHit {
                bounds, tick_x, at_ms: st.at_ms, rank: st.rank,
            });
        }
        *editor.strip_ui.station_hits.borrow_mut() = station_hits;
        // Date lane — thinned by real shaped width: a checkpoint-dense era
        // packs several day-firsts into a few px, and overprinted labels read
        // as one smear ("Tue 23 JulToday"). The LAST date always survives a
        // collision (it is Today far more often than not): it sheds the
        // neighbours it would overprint instead of being shed.
        let mut dates: Vec<StripText> = Vec::new();
        let mut last_right = f32::NEG_INFINITY;
        for (i, dt) in bake.dates.iter().enumerate() {
            let wx = fab_x(dt.x);
            if wx < rail_x0 - 40. || wx > rail_x1 + 40. {
                continue;
            }
            let text = if editor.strip.hover_date_ms == Some(dt.at_ms) {
                strip::date_span_label(dt)
            } else {
                dt.label.clone()
            };
            let line = shape(&text, 10.5, 0x9C9684, window);
            let expanded = editor.strip.hover_date_ms == Some(dt.at_ms);
            if !expanded && wx + 2. + f32::from(line.width) > tail_x {
                continue;
            }
            if wx < last_right + 14. {
                if i + 1 != bake.dates.len() {
                    continue;
                }
                while dates.last().is_some_and(|d| {
                    f32::from(d.origin.x) + f32::from(d.line.width) + 14. > wx
                }) {
                    dates.pop();
                }
            }
            last_right = wx + f32::from(line.width);
            let lx = if expanded && wx + 2. + f32::from(line.width) > tail_x {
                (tail_x - f32::from(line.width)).max(rail_x0)
            } else {
                wx + 2.
            };
            dates.push(StripText {
                origin: point(px(lx), px(band_top + strip::STRIP_H - strip::DATE_LANE_H)),
                line,
                at_ms: Some(dt.at_ms),
            });
        }
        let mut date_hits = Vec::new();
        let mut date_hitboxes = Vec::new();
        for date in &dates {
            let bounds = Bounds::new(
                date.origin,
                size(date.line.width + px(4.), px(strip::DATE_LANE_H)),
            );
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            date_hitboxes.push(hitbox);
            date_hits.push(StripDateHit {
                bounds,
                at_ms: date.at_ms.expect("date text carries a sitting target"),
            });
        }
        *editor.strip_ui.date_hits.borrow_mut() = date_hits;
        let mut wells = Vec::new();
        let mut well_hits = Vec::new();
        for datum in &bake.well_data {
            let wx = fab_x(datum.x);
            let expanded = editor.strip.hover_well_start_ms == Some(datum.start_ms);
            let text = if expanded {
                strip::well_span_label(datum, bake.now_ms)
            } else {
                datum.label.clone()
            };
            let line = shape(&text, 8.5, 0x8E8878, window);
            let lx = (wx - f32::from(line.width) / 2.)
                .clamp(rail_x0, (tail_x - f32::from(line.width)).max(rail_x0));
            let origin = point(px(lx), px(band_top + strip::STRIP_H - strip::DATE_LANE_H));
            let bounds = Bounds::new(origin, size(line.width, px(strip::DATE_LANE_H)));
            // Bounding dates speak first. If the compact datum cannot coexist,
            // the immutable well remains and its words are simply omitted.
            if !expanded && dates.iter().any(|d| {
                let dl = f32::from(d.origin.x);
                let dr = dl + f32::from(d.line.width);
                lx < dr + 4. && dl < lx + f32::from(line.width) + 4.
            }) { continue; }
            wells.push(StripText { origin, line, at_ms: None });
            well_hits.push(StripWellHit { bounds, start_ms: datum.start_ms });
        }
        *editor.strip_ui.well_hits.borrow_mut() = well_hits;
        StripPrepaint {
            rail_x0,
            rail_x1,
            band_top,
            view,
            labels,
            dates,
            wells,
            station_hitboxes,
            date_hitboxes,
            thread_hitboxes,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _guard = DrawGuard::enter();
        let editor = self.editor.read(cx);
        for hitbox in &prepaint.date_hitboxes {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
        for hitbox in &prepaint.station_hitboxes {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
        for hitbox in &prepaint.thread_hitboxes {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
        let rail_x0 = prepaint.rail_x0;
        let rail_x1 = prepaint.rail_x1;
        let band_top = prepaint.band_top;
        // Hand the geometry to the scrub mouse handlers (interior mutability
        // through the shared Rc — never an entity write).
        *editor.strip_ui.rail.borrow_mut() = Some(StripGeom {
            rail_x0,
            rail_x1,
            band_top,
        });

        let rail_y = band_top + strip::RAIL_Y;
        let rail_w = (rail_x1 - rail_x0).max(1.);
        // A thin quad, clipped to the rail's x-window. `window` is a parameter
        // (not captured), so the direct paint_quad calls below — thumb, flecks,
        // playhead — never fight this helper for the mutable window borrow.
        let rect_to = |window: &mut Window,
                       clip_x1: f32,
                       x: f32,
                       y: f32,
                       w: f32,
                       h: f32,
                       color: gpui::Rgba| {
            let xa = x.max(rail_x0);
            let xb = (x + w).min(clip_x1);
            if xb <= xa || h <= 0. {
                return;
            }
            window.paint_quad(fill(
                Bounds::new(point(px(xa), px(y)), size(px(xb - xa), px(h))),
                color,
            ));
        };

        let Some(bake) = editor.strip.bake.as_ref() else {
            return;
        };
        let view = prepaint.view;
        let total = bake.timeline.total_work;
        let pos = editor.strip_ui.departure.map_or(editor.strip.pos_ms, |(_, start, from)| {
            if editor.config.reduce_motion {
                editor.strip.pos_ms
            } else {
                let a = (start.elapsed().as_secs_f32()
                    / (STRIP_DEPARTURE_MS as f32 / 1000.))
                    .clamp(0., 1.);
                let from_work = bake.timeline.work_at(from);
                let now_work = bake.timeline.work_at(editor.strip.pos_ms);
                bake.timeline.wall_at(from_work + (now_work - from_work) * a)
            }
        });
        let fab_x = |work: f32| rail_x0 + work - view;
        let fab_top = rail_y; // the page hangs from the rail
        let fab_bot = fab_top + strip::FABRIC_H;
        let tail_x = strip_sheet_tail(rail_x0, rail_x1, total, view);
        let rect = |window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: gpui::Rgba| {
            rect_to(window, tail_x, x, y, w, h, color);
        };

        // The recorded sheet overlays the darker desk only as far as now.
        rect(
            window,
            rail_x0,
            band_top + strip::TOP_ROW_H,
            tail_x - rail_x0,
            strip::STRIP_H - strip::TOP_ROW_H,
            rgb(strip::GROUND),
        );

        // --- Wells first: a folded gap is a recessed full-height column ------
        for s in &bake.seams {
            let x = fab_x(s.x);
            rect(window, x, fab_top, s.w, strip::FABRIC_H, tint(0x1D1C17, 1.));
        }

        // --- Cream page-fill + stepwise envelope stroke ----------------------
        if !bake.envelope.is_empty() {
            let mut prev = strip::EnvPoint {
                x: 0.,
                y: bake.envelope[0].y,
            };
            for p in bake.envelope.iter().chain(std::iter::once(&strip::EnvPoint {
                x: total,
                y: bake.envelope.last().map_or(strip::FAB_Y0, |e| e.y),
            })) {
                let xa = fab_x(prev.x);
                let xb = fab_x(p.x);
                let level = band_top + prev.y;
                // The faint cream page hanging from the rail down to the line.
                rect(window, xa, fab_top, xb - xa, level - fab_top, tint(strip::CREAM, strip::CREAM_FILL_ALPHA));
                // The envelope stroke: a horizontal cap + the vertical step.
                rect(window, xa, level - 0.65, xb - xa, 1.3, tint(strip::CREAM, strip::ENVELOPE_ALPHA));
                let (y0, y1) = ((prev.y).min(p.y), (prev.y).max(p.y));
                rect(window, xb - 0.65, band_top + y0, 1.3, y1 - y0, tint(strip::CREAM, strip::ENVELOPE_ALPHA));
                prev = *p;
            }
        }

        // --- Veils: the machine read here — a cool wash over the PAGE, rail
        // down to the envelope as it stood, never the void below.
        for v in &bake.veils {
            let x = fab_x(v.x);
            rect(window, x - 2., fab_top, 4., (band_top + v.y1) - fab_top, tint(strip::VEIL, strip::VEIL_ALPHA));
        }

        // --- Flecks: the fabric (2×2 amber grains; thousands = one batch).
        // Windowed: flecks are baked in x order, so the visible range is one
        // partition_point + an early break — paint cost is O(visible), not
        // O(journal) (wave-1 review, perf/mid).
        let lo = view;
        let hi = view + (rail_x1 - rail_x0);
        let start = bake.flecks.partition_point(|f| f.x < lo);
        for f in &bake.flecks[start..] {
            if f.x > hi {
                break;
            }
            let x = fab_x(f.x);
            let color = if f.del {
                tint(strip::FLECK_DEL, strip::FLECK_DEL_ALPHA)
            } else {
                tint(strip::FLECK_INS, strip::FLECK_INS_ALPHA)
            };
            rect(window, x, band_top + f.y, strip::FLECK, strip::FLECK, color);
        }

        // --- Threads: a card's open life — a cool hairline at anchor depth
        // inside the page, an origin ring where it was raised, a sage/grey
        // terminal where it closed. Open threads run quieter than closed
        // ones ended: eight open questions must not grid the cloth.
        for t in &bake.threads {
            let hovered = editor.strip_ui.hover_thread == Some(t.card_id);
            let alpha = if hovered { 0.72 } else if t.open { 0.28 } else { 0.42 };
            for (segment_ix, segment) in t.segments.iter().enumerate() {
                for (pair_ix, pair) in segment.windows(2).enumerate() {
                    let mut a = pair[0];
                    let mut b = pair[1];
                    if segment_ix > 0 && pair_ix == 0 { a.x += 3.; }
                    if segment_ix + 1 < t.segments.len() && pair_ix + 2 == segment.len() {
                        b.x -= 3.;
                    }
                    let dx = b.x - a.x;
                    let dy = b.y - a.y;
                    let steps = dx.abs().max(dy.abs()).ceil().max(1.) as usize;
                    for i in 0..steps {
                        let f = i as f32 / steps as f32;
                        rect(window, fab_x(a.x + dx * f), band_top + a.y + dy * f,
                            1., 1., tint(strip::THREAD, alpha));
                    }
                }
                if segment_ix + 1 < t.segments.len() {
                    if let Some(end) = segment.last() {
                        let x = fab_x(end.x - 3.);
                        rect(window, x, band_top + end.y - 3., 1., 3., tint(strip::THREAD, 0.58));
                    }
                    if let Some(start) = t.segments[segment_ix + 1].first() {
                        let x = fab_x(start.x + 3.);
                        rect(window, x, band_top + start.y, 1., 3., tint(strip::THREAD, 0.58));
                    }
                }
            }
            let first = t.segments.first().and_then(|s| s.first()).copied();
            if t.origin_proven && let Some(p) = first {
                let x0 = fab_x(p.x);
                let y = band_top + p.y;
                if x0 >= rail_x0 && x0 <= rail_x1 {
                let mut ring = fill(
                    Bounds::new(point(px(x0 - 2.), px(y - 2.)), size(px(4.), px(4.))),
                    tint(strip::THREAD, 0.),
                );
                ring.corner_radii = Corners::all(px(2.));
                ring.border_widths = gpui::Edges::all(px(1.));
                ring.border_color = tint(strip::THREAD, 0.7).into();
                window.paint_quad(ring);
                }
            }
            if t.uncertain_start && let Some(p) = first {
                let x = fab_x(p.x);
                let y = band_top + p.y;
                rect(window, x, y - 2., 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x - 1., y - 1., 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x + 1., y - 1., 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x - 2., y, 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x + 2., y, 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x - 1., y + 1., 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x + 1., y + 1., 1., 1., tint(strip::THREAD, 0.78));
                rect(window, x, y + 2., 1., 1., tint(strip::THREAD, 0.78));
            }
            if !t.open && let Some(p) = t.segments.last().and_then(|s| s.last()) {
                let x1 = fab_x(p.x);
                let y = band_top + p.y;
                let dot = if t.resolved { strip::SAGE } else { strip::GREY };
                rect(window, x1 - 1.5, y - 1.5, 3., 3., tint(dot, 0.9));
            }
        }

        // --- Station ticks (+ restore arcs), brightened near the playhead ----
        let play_x = fab_x(bake.timeline.work_at(pos));
        for st in &bake.stations {
            let x = fab_x(st.x);
            // Brighten by TIME distance to the playhead (association by light,
            // design §2) — stable under the fabric's pan, unlike pixel distance.
            let near = editor.strip.hover_station_ms == Some(st.at_ms)
                || (st.at_ms - pos).abs() < 45_000;
            let base = if st.restore { strip::SAGE } else { strip::GREY };
            let a = if near { 0.95 } else { 0.3 };
            rect(window, x, band_top + strip::TOP_ROW_H, 1., strip::LABEL_LANE_H + strip::FABRIC_H, tint(base, a));
            // Restore arc: a dashed connector back to the source station, ridden
            // in the label lane (design §1).
            if let Some(src) = st.arc_to {
                let sx = fab_x(src);
                let (a0, a1) = (sx.min(x), sx.max(x));
                let ay = band_top + strip::TOP_ROW_H + strip::LABEL_LANE_H - 5.;
                let mut dash = a0;
                while dash < a1 {
                    rect(window, dash, ay, 3., 1., tint(strip::SAGE, 0.55));
                    dash += 6.;
                }
            }
        }

        // --- The rail: the page's top edge, exactly as long as the history —
        // the thumb at its right end IS "now" (a rail drawn past the page's
        // end read as unreachable future).
        let travel = strip_travel(rail_w, total);
        rect(window, rail_x0, rail_y - 1., travel, 2., tint(strip::GREY, 0.55));

        // The manuscript's now: always visible when the tail is in view,
        // including minute one where it stands without a fabricated rail.
        window.paint_quad(fill(
            Bounds::new(
                point(px(tail_x - 0.5), px(fab_top)),
                size(px(1.), px(strip::FABRIC_H + strip::DATE_LANE_H)),
            ),
            rgb(strip::CREAM),
        ));

        // --- The not-yet: everything right of a parked playhead dims one
        // alpha step — a STATIC encoding of position, so any paused frame
        // reads correctly (design §0's screenshot test; the corridor tester's
        // safety signal is seeing today still ON the strip, dimmed not gone).
        if editor.strip.parked && play_x < rail_x1 {
            rect(
                window,
                play_x,
                band_top + strip::TOP_ROW_H,
                rail_x1 - play_x,
                strip::LABEL_LANE_H + strip::FABRIC_H,
                tint(strip::GROUND, 0.55),
            );
        }

        // --- The thumb, the playhead, and the Compare pin ---------------------
        let frac = if total > 0. {
            bake.timeline.work_at(pos) / total
        } else {
            1.
        };
        let thumb_x = rail_x0 + frac * travel;
        // The playhead line drops through the cloth at the moment's own x;
        // under the lock (rail seeks, stepping, open, Now) it passes through
        // the thumb — one x for one moment. After a fabric touch or a wheel
        // pan the thumb alone keeps the global position.
        if play_x >= rail_x0 && play_x <= rail_x1 {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(play_x - 0.5), px(band_top + strip::TOP_ROW_H + 4.)),
                    size(px(1.), px(fab_bot - (band_top + strip::TOP_ROW_H + 4.))),
                ),
                tint(0xEDE7D6, if editor.strip.parked { 0.85 } else { 0.4 }),
            ));
        }
        if let Some(pin) = editor.strip.pin_ms {
            let px_pin = fab_x(bake.timeline.work_at(pin));
            // Dashed, so a still frame never shows two identical playheads
            // (the pin is a bookmark, not a second present).
            if px_pin >= rail_x0 && px_pin <= rail_x1 {
                let mut y = band_top + strip::TOP_ROW_H + 4.;
                while y < fab_bot {
                    rect(window, px_pin - 0.5, y, 1., 3., tint(0xEDE7D6, 0.5));
                    y += 6.;
                }
            }
        }
        // The thumb carries the highest contrast in the strip (design §0),
        // riding the page's top edge.
        let mut thumb = fill(
            Bounds::new(point(px(thumb_x - 5.), px(rail_y - 5.)), size(px(10.), px(10.))),
            rgb(0xEDE7D6),
        );
        thumb.corner_radii = Corners::all(px(5.));
        window.paint_quad(thumb);

        // --- Shaped text: station labels + the date lane ---------------------
        for t in prepaint.labels.drain(..) {
            let y = f32::from(t.origin.y) + 12.;
            let mut x = f32::from(t.origin.x);
            let end = x + f32::from(t.line.width);
            while x < end {
                rect(window, x, y, 3., 1., tint(strip::GREY, 0.72));
                x += 6.;
            }
            t.line.paint(t.origin, px(13.), TextAlign::Left, None, window, cx).ok();
        }
        for t in prepaint.dates.drain(..) {
            t.line.paint(t.origin, px(12.), TextAlign::Left, None, window, cx).ok();
        }
        for t in prepaint.wells.drain(..) {
            t.line.paint(t.origin, px(10.), TextAlign::Left, None, window, cx).ok();
        }
    }
}
