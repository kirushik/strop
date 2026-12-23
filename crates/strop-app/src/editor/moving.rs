//! The caret and the selection: every motion by key, mouse and scroll.

use super::*;

/// The scroll rail under the pointer.
pub(super) struct SpaceRail {
    /// Pointer-owned space-rail state. The offset keeps a thumb press under
    /// the hand; a track press uses half the thumb and therefore warps and
    /// grabs in the same synchronous gesture.
    pub(super) drag_offset: Option<f32>,
    pub(super) hover: bool,
    pub(super) hover_mark: Option<usize>,
    pub(super) readout_fade: Option<u64>,
    pub(super) readout_seq: u64,
}

impl SpaceRail {
    pub(super) fn new() -> Self {
        Self {
            drag_offset: None,
            hover: false,
            hover_mark: None,
            readout_fade: None,
            readout_seq: 0,
        }
    }
}

pub(super) const SPACE_RAIL_W: f32 = 14.;
pub(super) const SPACE_THUMB_W: f32 = 6.;
pub(super) const SPACE_THUMB_MIN_H: f32 = 32.;

pub(super) fn space_thumb(track: f32, viewport: f32, extent: f32, scroll: f32) -> (f32, f32) {
    let height = (track * viewport / extent.max(viewport))
        .clamp(SPACE_THUMB_MIN_H.min(track), track);
    let travel = (track - height).max(0.);
    let max_scroll = (extent - viewport).max(0.);
    let top = if max_scroll == 0. { 0. } else { travel * scroll.clamp(0., max_scroll) / max_scroll };
    (top, height)
}

pub(super) fn space_mark_y(doc_y: f32, max_scroll: f32, track: f32, thumb_h: f32) -> f32 {
    if max_scroll <= 0. { 0. } else { doc_y.clamp(0., max_scroll) / max_scroll * (track - thumb_h).max(0.) }
}

pub(super) fn space_scroll_at(pointer_y: f32, track: f32, thumb_h: f32, max_scroll: f32) -> f32 {
    let travel = (track - thumb_h).max(0.);
    if travel == 0. { 0. } else { ((pointer_y - thumb_h / 2.) / travel).clamp(0., 1.) * max_scroll }
}

pub(super) fn space_fleck_on_thumb(fleck_y: f32, thumb_y: f32, thumb_h: f32) -> bool {
    fleck_y >= thumb_y && fleck_y <= thumb_y + thumb_h
}

pub(super) fn space_mark_hit(ys: &[f32], pointer: f32) -> Option<usize> {
    ys.iter().enumerate().filter_map(|(ix, y)| {
        let distance = (pointer - *y).abs();
        (distance <= 4.).then_some((ix, distance))
    }).min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
        .map(|(ix, _)| ix)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SelectGranularity {
    Char,
    Word,
    Paragraph,
}

/// More pages than any document has; both ends clamp.
const ALL_THE_WAY: f32 = 1e6;

impl Editor {
    pub(super) fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// Collapse the selection to `offset`. Keeps `goal_x`; non-vertical
    /// callers go through `move_to`, which clears it.
    pub(super) fn set_cursor(&mut self, offset: usize, affinity_down: bool, cx: &mut Context<Self>) {
        // Any caret motion decays the picture selection without harm
        // (inline-images §4: click elsewhere, travel, jumps — everything
        // that isn't typing or the deletion key). The four plain arrows
        // apply their direction law BEFORE reaching this funnel. One
        // Option check: free for every ordinary caret move.
        if self.image_sel.is_some() {
            self.decay_image_sel();
        }
        // The caret never rests on the seam line (seam-mechanics 3): a landing
        // there snaps past it in the direction of travel (approximated by
        // where the caret came from; the click path maps by y before this).
        let offset = self.snap_off_seam(offset, offset >= self.cursor_offset());
        let prev_offset = self.cursor_offset();
        let was_in_pile = self.caret_in_scraps();
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.cursor_affinity_down = affinity_down;
        self.caret_attrs.clear();
        // Remember the manuscript caret so Esc from a pile caret returns
        // exactly here (review B3). A seamless doc is all manuscript.
        let ch = self.doc.rope().byte_to_char(offset.min(self.doc.len_bytes()));
        if self.drafting && self.focus.active_id().is_some_and(|id| {
            self.doc.notes().get(id).is_some_and(|note| {
                note.kind == NoteKind::Diagnosis
                    && (ch < note.range.start || ch > note.range.end)
            })
        }) {
            self.focus = CardFocus::Idle;
        }
        if self.history_preview.is_none()
            && self.doc.region_of_char(ch) == strop_core::document::Region::Manuscript {
            self.last_manuscript_caret = offset;
        }
        // The provenance one-liner's caret gate (surfaces-attention 5): the
        // record under a RESTING caret shows after ~one caret-blink; leaving
        // hides it instantly, a 150ms departing ghost carrying the light out.
        let prov_now = self
            .doc
            .provenance()
            .at(ch)
            .filter(|_| self.caret_in_scraps())
            .map(|r| r.id);
        match (prov_now, self.prov_rest) {
            (Some(id), Some((cur, _))) if cur == id => {} // still resting here
            (Some(id), _) => {
                self.prov_rest = Some((id, Instant::now()));
                // One notify at the reveal moment (the appear fade starts
                // then); a fresh rest supersedes a stale timer by the id+time
                // check on arrival.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(PROV_REST_DELAY).await;
                    this.update(cx, |editor: &mut Editor, cx| {
                        if editor
                            .prov_rest
                            .is_some_and(|(cur, s)| cur == id && s.elapsed() >= PROV_REST_DELAY)
                        {
                            editor.lane.appearing.insert(PROV_ID_FLAG | id);
                            cx.notify();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(CARD_APPEAR + Duration::from_millis(150))
                                    .await;
                                this.update(cx, |editor: &mut Editor, cx| {
                                    editor.lane.appearing.remove(&(PROV_ID_FLAG | id));
                                    cx.notify();
                                })
                                .ok();
                            })
                            .detach();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            (None, Some((id, since))) => {
                // Instant hide; the departing channel carries the echo.
                if since.elapsed() >= PROV_REST_DELAY
                    && let Some(card) = self
                        .margin_cards(true)
                        .cards
                        .into_iter()
                        .find(|c| c.provenance == Some(id))
                {
                    self.lane.departing.push((card, Instant::now()));
                    self.schedule_departing_clear(cx);
                }
                self.prov_rest = None;
            }
            (None, None) => {}
        }
        if was_in_pile && !self.caret_in_scraps() {
            // The caret entering the manuscript by the writer's own act ends
            // the excursion (scopes-search 1, clear (b)): the latch drops and
            // `pile_end` remembers where the visit stopped, so the chip's
            // next press resumes there.
            self.excursion = None;
            self.pile_end = Some(prev_offset);
            // The retype-race guard's release (seam-mechanics 6): a textless
            // pile held its seam while the caret stayed inside; the caret
            // leaving is the evaporation moment — its own undoable step. The
            // dissolved pile takes its resume point with it.
            if self.history_preview.is_none()
                && self.doc.scraps_textless()
                && self.doc.evaporate_scraps()
            {
                self.pile_end = None;
                self.sync_mutations();
            }
        }
        self.bump_activity();
        self.on_selection_moved(cx); // LAW 1: a collapse/caret-move lowers the flanks
        cx.notify();
    }

    /// Extend the selection's moving end to `offset`. Keeps `goal_x`.
    pub(super) fn extend_cursor(&mut self, offset: usize, affinity_down: bool, cx: &mut Context<Self>) {
        // A growing range selection replaces the picture selection (§4
        // decay; §5's range door takes over from here).
        if self.image_sel.is_some() {
            self.decay_image_sel();
        }
        // Never let a selection straddle the boundary (review B4): clamp the
        // moving end into the fixed anchor's region.
        let anchor = if self.selection_reversed {
            self.selected_range.end
        } else {
            self.selected_range.start
        };
        let anchor = self.place_on_page(anchor);
        let offset = self.clamp_to_region(anchor, offset);
        self.selected_range =
            if self.selection_reversed { offset..anchor } else { anchor..offset };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.cursor_affinity_down = affinity_down;
        self.caret_attrs.clear();
        self.bump_activity();
        self.publish_primary(cx);
        self.on_selection_moved(cx); // LAW 1: keyboard/drag extension feeds the flank predicate
        cx.notify();
    }

    pub(super) fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.set_cursor(offset, false, cx);
    }

    pub(super) fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.extend_cursor(offset, false, cx);
    }

    // -- Boundary helpers (byte offsets) ------------------------------------

    /// Read the text on the page: the past's own while it is shown, whose
    /// offsets are the ones a selection there counts in.
    fn on_page<R>(&self, read: impl FnOnce(&Document) -> R) -> R {
        match &self.history_preview {
            Some(p) => read(p.page.get_or_init(|| {
                Document::new(&p.text, SpanSet::default(), BlockMap::from_kinds(p.kinds.clone()))
            })),
            None => read(&self.doc),
        }
    }

    /// `offset`, or the nearest place before it that the page has: the caret
    /// comes to a shorter past from where it was in the present.
    fn place_on_page(&self, offset: usize) -> usize {
        self.history_preview.as_ref().map_or(offset, |p| p.text.floor_char_boundary(offset))
    }

    pub(super) fn page_len(&self) -> usize {
        self.history_preview.as_ref().map_or_else(|| self.doc.len_bytes(), |p| p.text.len())
    }

    /// Start/end of the *paragraph* (rope line) containing `offset`.
    pub(super) fn paragraph_bounds(&self, offset: usize) -> (usize, usize) {
        let offset = self.place_on_page(offset);
        self.on_page(|doc| paragraph_bounds_in(doc, offset.min(doc.len_bytes())))
    }

    /// Start/end of the *visual* line under the cursor, with the affinity
    /// that keeps the cursor on it. Falls back to paragraph bounds when no
    /// frame exists yet.
    pub(super) fn visual_line_bounds(&self, offset: usize) -> ((usize, bool), (usize, bool)) {
        if let Some(frame) = self.last_frame.as_ref()
            && let Some((par_ix, line, _)) =
                frame.cursor_position(offset, self.cursor_affinity_down)
        {
            let par = &frame.paragraphs[par_ix];
            let start = par.range.start + par.line_start(line);
            let end = par.range.start + par.line_end(line);
            return ((start, line > 0), (end, false));
        }
        let (start, end) = self.paragraph_bounds(offset);
        ((start, false), (end, false))
    }

    pub(super) fn previous_boundary(&self, offset: usize) -> usize {
        let offset = self.place_on_page(offset);
        if offset == 0 {
            return 0;
        }
        let (start, _) = self.paragraph_bounds(offset);
        if offset == start {
            return self.on_page(|doc| previous_line_end_in(doc, offset));
        }
        let line = self.on_page(|doc| doc.slice_bytes(start..offset));
        line.grapheme_indices(true)
            .next_back()
            .map_or(start, |(ix, _)| start + ix)
    }

    pub(super) fn next_boundary(&self, offset: usize) -> usize {
        let offset = self.place_on_page(offset);
        let len = self.page_len();
        if offset >= len {
            return len;
        }
        let (_, end) = self.paragraph_bounds(offset);
        if offset >= end {
            return self.on_page(|doc| next_line_start_in(doc, offset));
        }
        let line = self.on_page(|doc| doc.slice_bytes(offset..end));
        line.grapheme_indices(true)
            .nth(1)
            .map_or(end, |(ix, _)| offset + ix)
    }

    pub(super) fn previous_word_boundary(&self, offset: usize) -> usize {
        let offset = self.place_on_page(offset);
        self.on_page(|doc| previous_word_boundary(doc, offset))
    }

    pub(super) fn next_word_boundary(&self, offset: usize) -> usize {
        let offset = self.place_on_page(offset);
        self.on_page(|doc| next_word_boundary(doc, offset))
    }

    /// GTK/Windows paragraph motion: to start of current paragraph, or of
    /// the previous one when already at a start.
    pub(super) fn previous_paragraph_boundary(&self, offset: usize) -> usize {
        let offset = self.place_on_page(offset);
        self.on_page(|doc| previous_paragraph_boundary_in(doc, offset))
    }

    /// To end of current paragraph, or of the next one when already at an end.
    pub(super) fn next_paragraph_boundary(&self, offset: usize) -> usize {
        let offset = self.place_on_page(offset);
        self.on_page(|doc| next_paragraph_boundary_in(doc, offset))
    }

    /// Word-bound segment containing `offset` (for double-click selection).
    pub(super) fn word_range_at(&self, offset: usize) -> Range<usize> {
        let offset = self.place_on_page(offset);
        let (start, end) = self.paragraph_bounds(offset);
        if start == end {
            return start..end;
        }
        let local = (offset - start).min(end - start - 1);
        let line = self.on_page(|doc| doc.slice_bytes(start..end));
        for (ix, seg) in line.split_word_bound_indices() {
            if ix <= local && local < ix + seg.len() {
                return start + ix..start + ix + seg.len();
            }
        }
        start..end
    }

    // -- Vertical movement ----------------------------------------------------

    pub(super) fn vertical_by(&mut self, direction: i64, select: bool, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let Some((par_ix, line_ix, x)) = frame.cursor_position(cursor, self.cursor_affinity_down)
        else {
            return;
        };
        let x = self.goal_x.unwrap_or(x);

        let par = &frame.paragraphs[par_ix];
        let target = if direction > 0 {
            if line_ix + 1 < par.line_count() {
                Some((par_ix, line_ix + 1))
            } else if par_ix + 1 < frame.paragraphs.len() {
                Some((par_ix + 1, 0))
            } else {
                None
            }
        } else if line_ix > 0 {
            Some((par_ix, line_ix - 1))
        } else if par_ix > 0 {
            let prev = &frame.paragraphs[par_ix - 1];
            Some((par_ix - 1, prev.line_count() - 1))
        } else {
            None
        };

        let (offset, affinity) = match target {
            Some((p, l)) => {
                let par = &frame.paragraphs[p];
                let (ix, aff) = par.index_at(l, x);
                (par.range.start + ix, aff)
            }
            // First line up -> document start; last line down -> document end.
            None if direction > 0 => (frame.doc_len(), false),
            None => (0, false),
        };

        self.goal_x = Some(x);
        if select {
            self.extend_cursor(offset, affinity, cx);
        } else {
            self.set_cursor(offset, affinity, cx);
        }
    }

    /// GTK/Windows page motion: move the caret by a viewport (minus one line
    /// of overlap), preserving goal-x.
    pub(super) fn page_by(&mut self, direction: i64, select: bool, cx: &mut Context<Self>) {
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let cursor = self.cursor_offset();
        let Some((par_ix, line_ix, x)) = frame.cursor_position(cursor, self.cursor_affinity_down)
        else {
            return;
        };
        let x = self.goal_x.unwrap_or(x);
        let page = (frame.viewport_height - frame.line_height).max(frame.line_height);
        let par = &frame.paragraphs[par_ix];
        let y = par.top + par.text_top + par.line_height * (line_ix as f32) + par.line_height / 2.;
        let target = point(x, y + page * (direction as f32));
        let (offset, affinity) = frame.index_for_point(target);

        self.goal_x = Some(x);
        if select {
            self.extend_cursor(offset, affinity, cx);
        } else {
            self.set_cursor(offset, affinity, cx);
        }
    }

    pub(super) fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        // Parked in the past, the arrows walk the strip's snap points —
        // stations and the shoulders of big cuts. The rescue ratchet: "just
        // before the damage" is one keypress. (At now the strip is passive
        // and the caret keeps its keys.)
        if self.strip.is_parked() {
            self.strip_step(-1, cx);
            return;
        }
        // §4 arrows on a selected picture: deselect toward the direction —
        // left/up land at the end of the block before, right/down at the
        // caption's start. Never ON the pixels: there is no fourth state.
        if let Some(sel) = self.resolve_image_sel() {
            self.decay_image_sel();
            let end = sel
                .block
                .checked_sub(1)
                .map_or(0, |block| line_text_end_bytes(self.doc.rope(), block));
            self.move_to(end, cx);
            return;
        }
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    pub(super) fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.strip.is_parked() {
            self.strip_step(1, cx);
            return;
        }
        if let Some(sel) = self.resolve_image_sel() {
            let (start, _) = self.image_block_bounds(sel.block);
            self.decay_image_sel();
            self.move_to(start, cx); // §4: right/down → the caption's start
            return;
        }
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    pub(super) fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(hv) = &self.history_view {
            let ix = hv.selected.saturating_sub(1);
            self.history_select(ix, cx);
            return;
        }
        if let Some(sel) = self.resolve_image_sel() {
            self.decay_image_sel();
            let end = sel
                .block
                .checked_sub(1)
                .map_or(0, |block| line_text_end_bytes(self.doc.rope(), block));
            self.move_to(end, cx); // §4: left/up → end of block before
            return;
        }
        self.vertical_by(-1, false, cx);
    }

    pub(super) fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(hv) = &self.history_view {
            let ix = hv.selected + 1;
            self.history_select(ix, cx);
            return;
        }
        if let Some(sel) = self.resolve_image_sel() {
            let (start, _) = self.image_block_bounds(sel.block);
            self.decay_image_sel();
            self.move_to(start, cx); // §4: right/down → the caption's start
            return;
        }
        self.vertical_by(1, false, cx);
    }

    pub(super) fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_word_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_word_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn paragraph_up(&mut self, _: &ParagraphUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_paragraph_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn paragraph_down(&mut self, _: &ParagraphDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_paragraph_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_paragraph_up(&mut self, _: &SelectParagraphUp, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_paragraph_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_paragraph_down(
        &mut self,
        _: &SelectParagraphDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.next_paragraph_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical_by(-1, true, cx);
    }

    pub(super) fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical_by(1, true, cx);
    }

    pub(super) fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        // Scope to the caret's REGION (spec §1; adjudicated seam-mechanics 8):
        // the writer selecting-all in the manuscript must not sweep up the
        // pile, and vice versa. A SECOND ctrl-A widens to the whole document
        // (the recorded exception: ctrl-A+ctrl-C is a de-facto export path —
        // an audience surface wearing a hand's glove).
        let (start, end) = self.caret_region_bytes();
        if self.selected_range == (start..end) && self.doc.boundary().is_some() {
            self.selected_range = 0..self.page_len();
            self.selection_reversed = false;
            self.publish_primary(cx);
            cx.notify();
            return;
        }
        self.move_to(start, cx);
        self.select_to(end, cx);
    }

    pub(super) fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let ((start, affinity), _) = self.visual_line_bounds(self.cursor_offset());
        self.goal_x = None;
        self.set_cursor(start, affinity, cx);
    }

    pub(super) fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let (_, (end, affinity)) = self.visual_line_bounds(self.cursor_offset());
        self.goal_x = None;
        self.set_cursor(end, affinity, cx);
    }

    pub(super) fn select_to_home(&mut self, _: &SelectToHome, _: &mut Window, cx: &mut Context<Self>) {
        let ((start, affinity), _) = self.visual_line_bounds(self.cursor_offset());
        self.goal_x = None;
        self.extend_cursor(start, affinity, cx);
    }

    pub(super) fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        let (_, (end, affinity)) = self.visual_line_bounds(self.cursor_offset());
        self.goal_x = None;
        self.extend_cursor(end, affinity, cx);
    }

    /// A Mac's ctrl-a and ctrl-e go by the paragraph, however it is wrapped.
    pub(super) fn paragraph_start(&mut self, _: &ToParagraphStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.paragraph_bounds(self.cursor_offset()).0, cx);
    }

    pub(super) fn paragraph_end(&mut self, _: &ToParagraphEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.paragraph_bounds(self.cursor_offset()).1, cx);
    }

    pub(super) fn select_to_paragraph_start(
        &mut self,
        _: &SelectToParagraphStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.paragraph_bounds(self.cursor_offset()).0, cx);
    }

    pub(super) fn select_to_paragraph_end(
        &mut self,
        _: &SelectToParagraphEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.paragraph_bounds(self.cursor_offset()).1, cx);
    }

    pub(super) fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    pub(super) fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.page_len(), cx);
    }

    pub(super) fn select_to_doc_start(
        &mut self,
        _: &SelectToDocStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    pub(super) fn select_to_doc_end(&mut self, _: &SelectToDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.page_len(), cx);
    }

    pub(super) fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.compare.preview.is_some() {
            self.compare_page_by(-1., cx);
            return;
        }
        self.page_by(-1, false, cx);
    }

    pub(super) fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.compare.preview.is_some() {
            self.compare_page_by(1., cx);
            return;
        }
        self.page_by(1, false, cx);
    }

    pub(super) fn select_page_up(&mut self, _: &SelectPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.page_by(-1, true, cx);
    }

    pub(super) fn select_page_down(&mut self, _: &SelectPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.page_by(1, true, cx);
    }

    // -- Scrolling ------------------------------------------------------------

    /// A Mac's Home, End and page keys: they look around, and the caret
    /// stays where the writer left it (docs/keymap-baseline.md §10.3).
    pub(super) fn scroll_to_start(&mut self, _: &ScrollToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.look_by(-ALL_THE_WAY, cx);
    }

    pub(super) fn scroll_to_end(&mut self, _: &ScrollToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.look_by(ALL_THE_WAY, cx);
    }

    pub(super) fn scroll_page_up(&mut self, _: &ScrollPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.look_by(-1., cx);
    }

    pub(super) fn scroll_page_down(&mut self, _: &ScrollPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.look_by(1., cx);
    }

    fn look_by(&mut self, pages: f32, cx: &mut Context<Self>) {
        if self.compare.preview.is_some() {
            self.compare_page_by(pages, cx);
            return;
        }
        if self.cold_read.is_some() || self.omni.input.is_some() || self.ai_settings.is_some() {
            return;
        }
        if !self.drafting {
            self.flush_deferred_pass(cx);
        }
        self.lane.departing.clear();
        let Some(frame) = self.last_frame.as_ref() else { return };
        let page = (frame.viewport_height - frame.line_height).max(frame.line_height);
        self.scroll_top = (self.scroll_top + page * pages).clamp(px(0.), frame.max_scroll());
        self.decay_image_sel();
        cx.notify();
    }

    pub(super) fn on_scroll_wheel(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        // F6: the wheel is eaten while the reading room is up — BEFORE the
        // deferred-pass flush below (nothing inside the read flushes, F7)
        // and before any scroll. The takeover also stops propagation; this
        // is the second belt.
        if self.cold_read.is_some() {
            return;
        }
        // §0.6 law 1, second line of defense: while a blocking overlay is
        // up, the document never scrolls — even if a wheel event slips
        // past the overlay's own stop_propagation.
        if self.omni.input.is_some() || self.ai_settings.is_some() {
            return;
        }
        // Scrolling may end the typing reveal clock only while the fan is
        // already out. A closed fan continues to park until an explicit open.
        if !self.drafting {
            self.flush_deferred_pass(cx);
        }
        // Exit-fade ghosts are viewport-frozen snapshots: once the text
        // moves under them they'd hang mid-air, so a scroll just drops them.
        self.lane.departing.clear();
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let delta = ev.delta.pixel_delta(frame.line_height);
        let target = (self.scroll_top - delta.y).clamp(px(0.), frame.max_scroll());
        if target != self.scroll_top {
            self.scroll_top = target;
            // §5's decay table: looking elsewhere abandons both a clicked
            // picture selection and a staged exile before it can complete
            // destructively against furniture now off-screen.
            self.decay_image_sel();
            // The flanks FOLLOW the selection (LAW 1): `flank_layout` recomputes
            // geometry each frame and its off-screen gate hides them when the
            // selection scrolls out of view — so scrolling no longer dismisses.
            cx.notify();
        }
    }

    /// Opening must visibly reveal a referent even when every diagnosis anchor
    /// starts outside the viewport. Reuse the edge-pill reveal path so the
    /// nearest anchor lands at the near edge.
    pub(super) fn reveal_after_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = self.margin_cards(true);
        if !layout.cards.is_empty() {
            return;
        }
        let above = layout.above.last().copied();
        let below = layout.below.first().copied();
        let choose_below = match (above, below) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(a), Some(b)) => {
                let Some(frame) = self.last_frame.as_ref() else { return };
                let top = f32::from(frame.scroll_top);
                let bottom = top + f32::from(frame.viewport_height);
                (b.anchor_y - bottom).abs() <= (top - a.anchor_y).abs()
            }
            (None, None) => return,
        };
        self.reveal_offscreen(choose_below, window, cx);
    }

    /// One tick of drag-edge autoscroll: while the pointer is held beyond
    /// the viewport edge, keep scrolling (speed ∝ overshoot) and extending.
    pub(super) fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_selecting {
            self.autoscroll_active = false;
            return false;
        }
        let (Some(frame), Some(pos)) = (self.last_frame.as_ref(), self.drag_point) else {
            return true;
        };
        let bounds = frame.bounds;
        let overshoot = if pos.y < bounds.top() {
            pos.y - bounds.top()
        } else if pos.y > bounds.bottom() {
            pos.y - bounds.bottom()
        } else {
            return true;
        };
        let step = f32::from(overshoot).clamp(-48., 48.) * 0.4;
        self.scroll_top = (self.scroll_top + px(step)).clamp(px(0.), frame.max_scroll());
        self.drag_extend_to(pos, cx);
        cx.notify();
        true
    }

    // -- Mouse ----------------------------------------------------------------

    pub(super) fn index_for_mouse(&self, position: Point<Pixels>) -> (usize, bool) {
        let Some(frame) = self.last_frame.as_ref() else {
            return (0, false);
        };
        let doc_pt = frame.doc_point(position);
        let (ix, aff) = frame.index_for_point(doc_pt);
        // Stale-frame guard: never hand out offsets beyond the text the frame
        // laid out. While parked that text is the PREVIEW (a past revision that
        // may be longer or shorter than the live doc), so the selection clamps
        // to the preview's length — that's what Copy slices from (Bug B).
        let max = self
            .history_preview
            .as_ref()
            .map_or_else(|| self.doc.len_bytes(), |p| p.text.len());
        let ix = ix.min(max);
        // A click landing ON the seam line maps BY Y (seam-mechanics 3): the
        // row's upper half places the caret at the manuscript end, the lower
        // half at the first scrap — insertion into the seam is impossible by
        // construction. (Live doc only; a preview places no caret.)
        if self.history_preview.is_none()
            && let Some((_, b)) = self.doc.boundary()
            && self.doc.block_of_byte(ix) == b
            && ix == self.doc.rope().line_to_byte(b)
        {
            let down = frame
                .paragraphs
                .get(b)
                .map(|par| doc_pt.y >= par.top + par.height / 2.)
                .unwrap_or(true);
            return (self.snap_off_seam(ix, down), aff);
        }
        (ix, aff)
    }

    /// Footnote click routing (DESIGN §2-footnotes): a point on an in-text
    /// ref resolves to the start of its def's text; a point in a footnote
    /// def's marker gutter (the painted "N.") resolves to just after the
    /// in-text ref. None = not a footnote target, place the caret normally.
    pub(super) fn footnote_jump_target(&self, position: Point<Pixels>) -> Option<usize> {
        let frame = self.last_frame.as_ref()?;
        let p = frame.doc_point(position);
        let par_ix = frame
            .paragraphs
            .iter()
            .position(|par| p.y >= par.top && p.y < par.top + par.height)?;
        let par = &frame.paragraphs[par_ix];
        // Stale-frame guard (compositor throttling): offsets beyond the
        // live rope never leave this function.
        if par.range.end > self.doc.len_bytes() {
            return None;
        }
        // An image's pixels are not its caption text (§4). This router runs
        // before image_pixel_hit, so refusing the picture band here lets the
        // click reach the picture-selection door below.
        if !footnote_text_band_contains(par.top, par.text_top, p.y) {
            return None;
        }
        let rope = self.doc.rope();
        if p.x < par.indent {
            // The def's marker gutter: jump back to the in-text ref.
            if let Some(BlockKind::FootnoteDef { id }) = self.doc.blocks().kinds().get(par_ix) {
                let span = self
                    .doc
                    .spans()
                    .spans()
                    .iter()
                    .filter(|s| matches!(&s.attr, InlineAttr::FootnoteRef(d) if d == id))
                    .min_by_key(|s| s.range.start)?;
                return Some(rope.char_to_byte(span.range.end));
            }
            return None;
        }
        // A ref's carrier: jump forward to the def. Hit-test the span's
        // glyph band — a caret landing *next to* the ref must not teleport.
        let line_ix = (((p.y - par.top - par.text_top).max(px(0.)) / par.line_height) as usize)
            .min(par.line_count() - 1);
        for s in self.doc.spans().spans() {
            let InlineAttr::FootnoteRef(id) = &s.attr else {
                continue;
            };
            let (bs, be) = (
                rope.char_to_byte(s.range.start),
                rope.char_to_byte(s.range.end),
            );
            if bs < par.range.start || be > par.range.end {
                continue;
            }
            let line = par.line_of(bs - par.range.start, true);
            if line != line_ix {
                continue;
            }
            let x0 = par.x_for(bs - par.range.start, line);
            let x1 = par.x_for(be - par.range.start, line);
            if p.x < x0 || p.x >= x1 {
                continue;
            }
            let def = self
                .doc
                .blocks()
                .kinds()
                .iter()
                .position(|k| matches!(k, BlockKind::FootnoteDef { id: d } if d == id))?;
            // The def line's start — the painted "N." lives in the gutter,
            // so this IS "after the marker".
            return Some(rope.line_to_byte(def));
        }
        None
    }

    /// Extend the drag selection toward a window point, clamped to the
    /// viewport so dragging past an edge selects to the edge (the autoscroll
    /// tick brings the rest into reach).
    pub(super) fn drag_extend_to(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let bounds = frame.bounds;
        let clamped = point(
            pos.x,
            pos.y.clamp(bounds.top(), bounds.bottom() - px(1.)),
        );
        // Use the *current* scroll offset, which the autoscroll tick may have
        // moved past the painted frame's.
        let doc =
            clamped - bounds.origin + point(px(0.), self.scroll_top);
        let (ix, affinity) = frame.index_for_point(doc);
        match self.select_granularity {
            SelectGranularity::Char => self.extend_cursor(ix, affinity, cx),
            _ => self.extend_by_unit(ix, cx),
        }
    }

    /// The selection unit at `offset` for the current drag granularity.
    pub(super) fn unit_at(&self, offset: usize) -> Range<usize> {
        match self.select_granularity {
            SelectGranularity::Char => offset..offset,
            SelectGranularity::Word => self.word_range_at(offset),
            SelectGranularity::Paragraph => {
                let (start, end) = self.paragraph_bounds(offset);
                start..end
            }
        }
    }

    /// Union the unit under the pointer with the origin unit (GTK/Word
    /// drag-by-word/paragraph behavior).
    pub(super) fn extend_by_unit(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some(origin) = self.selection_origin.clone() else {
            return;
        };
        let unit = self.unit_at(offset);
        self.selection_reversed = unit.start < origin.start;
        self.selected_range = origin.start.min(unit.start)..origin.end.max(unit.end);
        self.cursor_affinity_down = false;
        self.bump_activity();
        self.publish_primary(cx);
        cx.notify();
    }

    /// DESIGN §0.6 law 3: any mouse-down outside a light-dismiss layer
    /// (palette, shortcuts, selection popover) closes it. Registered on
    /// the window root — the layers themselves stop propagation, so only
    /// genuinely-outside clicks arrive here.
    pub(super) fn light_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.strip_ui.name_input.is_some() {
            self.resolve_strip_name(window, cx);
        }
        // LAW 2 / C4 — no dead zones ANYWHERE: the margin lane, the titlebar
        // blank and the gutters all live OUTSIDE the editor column's hitbox,
        // so the column's own `on_mouse_down` (which resolves fields for
        // prose clicks) never fires out there — the report-1 bug: a click
        // right beside a composing card closed nothing. The root handler is
        // the one listener every unclaimed click reaches, so the field family
        // resolves HERE with the dead-zone exit: commit (an empty composer
        // discards) and restore the caret saved at open. A prose click
        // already resolved everything in the column handler, and every
        // field's own chrome stops propagation — both paths make this a
        // no-op, never a double-commit.
        let composer_return = self.composer_return.clone();
        if self.commit_or_discard_composer(window, cx) {
            self.apply_composer_return(composer_return, cx);
        }
        self.commit_transient_fields_on_gesture(cx);
        if self.omni.input.is_some() {
            self.close_palette(window, cx);
        }
        // A click outside the flank commits its open link argument-field before
        // the popover itself is dismissed, so the URL lands (spec §0.1).
        if let Some(url) = self.link_input.as_ref().map(|(_, f)| f.read(cx).content.clone()) {
            self.commit_link(url, window, cx);
        }
        // A light-dismiss click is a gesture on chrome outside the flank; latch
        // the offer down (LAW 1) — a later selection change lifts the latch.
        if self.flanks.risen && !self.flanks.latched {
            self.flanks.latched = true;
            cx.notify();
        }
        if self.narrow_notes_open {
            self.narrow_notes_open = false;
            cx.notify();
        }
        if self.editor_menu_open {
            self.editor_menu_open = false;
            cx.notify();
        }
    }

    pub(super) fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A live link argument-field commits like every other single-line field
        // when the writer clicks away into the document (spec §0.1). Done up
        // front so even the early-return paths below (lane click, footnote jump)
        // don't strand it; the flank's own chrome stops propagation, so a click
        // that reaches here is genuinely outside it.
        if let Some(url) = self.link_input.as_ref().map(|(_, f)| f.read(cx).content.clone()) {
            self.commit_link(url, window, cx);
        }
        // LAW 2 / C4 — no dead zones: a mouse-down is a GESTURE, so it resolves
        // any open transient field at once (never waiting on a blur the dead-zone
        // click would never deliver). Capture the saved caret first: a dead-zone
        // landing restores it (land where thought left off); a prose landing
        // overrides it with the caret at the click point. Empty ⇒ discard.
        let composer_return = self.composer_return.clone();
        let resolved_composer = self.commit_or_discard_composer(window, cx);
        self.commit_transient_fields_on_gesture(cx);
        // A click in the right note lane is NOT a document click — the lane's
        // own cards and pills handle it. The lane is a sibling element painted
        // over this (full-width) column, so a card/pill's stop_propagation
        // doesn't reach this handler; without this guard, clicking any margin
        // card or off-screen pill also jumped the text caret.
        if f32::from(ev.position.x) > self.column_right(window) + MARGIN_GAP {
            // A true dead zone (the margin blank): the click resolved the field;
            // restore the saved caret so the exit lands where thought left off.
            if resolved_composer {
                self.apply_composer_return(composer_return, cx);
            }
            // Click elsewhere is plain decay (inline-images §4) even when
            // the click never becomes a caret.
            if self.image_sel.is_some() {
                self.decay_image_sel();
                cx.notify();
            }
            return;
        }
        // A click in the graveyard tail section (Bug B). The section is painted
        // inside this element, so its verbs' hit rects (doc-space) are tested
        // here. It is a read-only RECORD: a click anywhere in it dispatches a
        // verb if one is hit and is otherwise swallowed — never a manuscript
        // caret (the normal logic would snap it to the last paragraph).
        if ev.click_count == 1
            && self.history_view.is_none()
            && self
                .last_frame
                .as_ref()
                // No slop band above the header (retuned, seam-mechanics 9):
                // after the flip the LAST SCRAP's final line abuts the slab
                // directly, and a 22px band stole its clicks.
                .and_then(|f| f.grave_section_top.map(|t| f.doc_point(ev.position).y >= t))
                .unwrap_or(false)
        {
            cx.stop_propagation();
            // A record click is a click elsewhere: plain decay (§4).
            if self.image_sel.is_some() {
                self.decay_image_sel();
                cx.notify();
            }
            if let Some(action) = self.grave_action_at(ev.position) {
                match action {
                    GraveAction::ShowOrigin(id) => self.show_grave_origin(id, cx),
                    GraveAction::PutBack(id) => self.put_back_entry(id, cx),
                    GraveAction::Delete(id) => self.delete_grave_entry(id, cx),
                    GraveAction::Expand(id) => self.toggle_grave_entry(id, cx),
                }
            }
            return;
        }
        // Footnote jumps (DESIGN §2-footnotes): a plain click on a ref's
        // mark goes to its def; a click on a def's "N." gutter goes back
        // to the ref. Never starts a drag selection.
        if ev.click_count == 1
            && !ev.modifiers.shift
            && self.history_view.is_none()
            && let Some(target) = self.footnote_jump_target(ev.position)
        {
            self.goal_x = None;
            self.set_cursor(target, false, cx); // collapses → LAW 1 lowers the flanks
            return;
        }
        // Click on the pixels selects the picture whole (inline-images §4),
        // claimed BEFORE the caret funnel — index_for_point resolves these
        // very pixels to caption line 0 (the Phase-3 note), which would
        // plant a caret instead. Click-born: no door caret. Shift-click
        // stays a range gesture (§5's range door wants the sweep), and
        // double/triple clicks fall through — the alt editor on
        // click_count == 2 keeps working and now coexists with
        // single-click selection. No drag begins: furniture doesn't sweep.
        if ev.click_count == 1
            && !ev.modifiers.shift
            && self.history_view.is_none()
            && let Some(block) = self.image_pixel_hit(ev.position)
        {
            self.enter_image_sel(block, None, None, cx);
            return;
        }
        self.goal_x = None;
        self.is_selecting = true;
        // The click's own set_cursor/extend below feeds LAW 1 (`on_selection_moved`);
        // and `is_selecting` keeps the flanks down for the whole drag regardless.
        self.drag_point = Some(ev.position);
        if !self.autoscroll_active {
            self.autoscroll_active = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let go_on = this
                        .update(cx, |editor: &mut Editor, cx| editor.autoscroll_tick(cx))
                        .unwrap_or(false);
                    if !go_on {
                        break;
                    }
                }
            })
            .detach();
        }
        let (ix, affinity) = self.index_for_mouse(ev.position);
        match ev.click_count {
            1 => {
                self.select_granularity = SelectGranularity::Char;
                if ev.modifiers.shift {
                    self.selection_origin = None;
                    self.extend_cursor(ix, affinity, cx);
                } else {
                    self.selection_origin = Some(ix..ix);
                    self.set_cursor(ix, affinity, cx);
                }
                // Bidirectional activation: clicking inside an anchor activates
                // its margin card. The click snaps to the nearest caret boundary,
                // so a click on the trailing half of an anchor's last glyph lands
                // at `c == end` — still on the visible mark; `note_at_char`
                // accepts that trailing boundary (without double-claiming when
                // another anchor starts there), so the whole highlight is live.
                let c = self.doc.rope().byte_to_char(ix.min(self.doc.len_bytes()));
                let ranges: Vec<(u64, usize, usize)> = self
                    .doc
                    .notes()
                    .open()
                    .map(|n| (n.id, n.range.start, n.range.end))
                    .collect();
                let hit_id = note_at_char(&ranges, c);
                // Reaching for a diagnosis is a glance, not a stance change.
                // The selected-card exemption paints it without opening the
                // rest of the fan or landing a parked pass.
                // Clicking the text selects the hit card (or clears selection);
                // either way it commits and closes any composer first, so a
                // click into the document never strands an open note editor.
                match hit_id {
                    Some(id) => self.select_card(id, window, cx),
                    None => self.deselect_card(window, cx),
                }
            }
            2 => {
                // Double-click on an image block edits its alt text. The
                // gesture is CLAIMED: without the stop it would bubble on to
                // the root's no-dead-zones resolver (C4) and commit the very
                // field it just opened.
                let block = self.doc.block_of_byte(ix.min(self.doc.len_bytes()));
                if self.history_preview.is_none()
                    && matches!(self.doc.blocks().kind(block), BlockKind::Image { .. })
                {
                    cx.stop_propagation();
                    self.edit_image_alt(block, window, cx);
                    return;
                }
                self.select_granularity = SelectGranularity::Word;
                self.selection_origin = Some(self.word_range_at(ix));
                self.extend_by_unit(ix, cx);
            }
            _ => {
                self.select_granularity = SelectGranularity::Paragraph;
                let (start, end) = self.paragraph_bounds(ix);
                self.selection_origin = Some(start..end);
                self.extend_by_unit(ix, cx);
            }
        }
    }

    pub(super) fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The release ends the drag; LAW 1's settle beat now runs from HERE (the
        // last extension), the same 250 ms a keyboard selection waits — no
        // mouse-up-only flag any more. `arm_flank_settle` gates the first rise;
        // once risen, further extension never lowers.
        let settled_selection = self.is_selecting && !self.selected_range.is_empty();
        self.is_selecting = false;
        self.drag_point = None;
        if settled_selection && !self.flanks.risen && !self.flanks.latched {
            self.arm_flank_settle(cx);
        }
    }

    pub(super) fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // A drag that left the window (FileDropEvent::Exited) never tells
        // the view — the first ordinary move sweeps the stale §7 rule.
        // One is_some + one App read; prose motion pays nothing more.
        if self.drop_gap.is_some() && !cx.has_active_drag() {
            self.drop_gap = None;
            cx.notify();
        }
        if !self.is_selecting {
            return;
        }
        self.drag_point = Some(ev.position);
        self.drag_extend_to(ev.position, cx);
    }

    pub(super) fn finish_space_drag(&mut self, cx: &mut Context<Self>) {
        self.space.drag_offset = None;
        if self.config.reduce_motion {
            self.space.readout_fade = None;
            cx.notify();
            return;
        }
        self.space.readout_seq = self.space.readout_seq.wrapping_add(1);
        let seq = self.space.readout_seq;
        self.space.readout_fade = Some(seq);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            this.update(cx, |editor, cx| {
                if editor.space.readout_fade == Some(seq) {
                    editor.space.readout_fade = None;
                    cx.notify();
                }
            }).ok();
        }).detach();
    }

    pub(super) fn render_space_rail(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.cold_read.is_some() {
            return None;
        }
        let frame = self.last_frame.as_ref()?;
        let max_scroll = f32::from(frame.max_scroll());
        if max_scroll <= 0. {
            return None;
        }
        // The rail is a child of the content surface, which is ALREADY
        // inset by the CSD shadow gutter on each untiled edge — and clips
        // (overflow_hidden). Placement is therefore content-LOCAL:
        // content_width() is the visible width, y starts below the top
        // gutter. Painting at raw viewport width pushed the rail past the
        // clipped edge — present maximized (gutter 0), gone floating
        // (content_width's own lesson, inherited late). Only the mouse
        // handlers see window-ABSOLUTE positions, which do include the
        // gutter — track_top carries it for them alone.
        let (gutter_top, gutter_bottom) = match window.window_decorations() {
            Decorations::Client { tiling } => (
                if tiling.top { 0. } else { CSD_GUTTER },
                if tiling.bottom { 0. } else { CSD_GUTTER },
            ),
            Decorations::Server => (0., 0.),
        };
        let track_top = gutter_top + BAR_HEIGHT;
        let track_h = (f32::from(window.viewport_size().height) - track_top - gutter_bottom
            - if self.strip.open { strip::STRIP_H } else { 0. }).max(1.);
        let extent = f32::from(frame.content_height + frame.line_height + px(24.));
        let (thumb_y, thumb_h) = space_thumb(
            track_h,
            f32::from(frame.viewport_height),
            extent,
            f32::from(self.scroll_top),
        );
        let kinds: &[BlockKind] = self.history_preview.as_ref()
            .map_or(self.doc.blocks().kinds(), |p| p.kinds.as_slice());
        let source = self.history_preview.as_ref().map_or_else(|| self.doc.text(), |p| p.text.clone());
        let lines: Vec<&str> = strop_core::lines::split(&source).collect();
        let mut marks = Vec::new();
        let mut governing = None;
        for (ix, par) in frame.paragraphs.iter().enumerate() {
            let kind = kinds.get(ix).unwrap_or(&BlockKind::Paragraph);
            if matches!(kind, BlockKind::Heading(1) | BlockKind::Heading(2))
                && f32::from(par.top) <= f32::from(self.scroll_top)
            {
                governing = lines.get(ix).copied();
            }
            let w = match kind {
                BlockKind::Heading(1) => Some(10.),
                BlockKind::Heading(2) => Some(6.),
                BlockKind::Divider => Some(2.),
                _ => None,
            };
            if let Some(w) = w {
                marks.push((ix, space_mark_y(f32::from(par.top), max_scroll, track_h, thumb_h), w,
                    matches!(kind, BlockKind::Divider)));
            }
        }
        let mark_hits: Vec<(f32, f32)> = marks.iter().map(|(ix, y, _, _)| {
            (*y, f32::from(frame.paragraphs[*ix].top).clamp(0., max_scroll))
        }).collect();
        let mark_hits_down = mark_hits.clone();
        let mark_ys_down: Vec<f32> = mark_hits_down.iter().map(|(y, _)| *y).collect();
        let mark_ys: Vec<f32> = mark_hits.iter().map(|(y, _)| *y).collect();
        // The window IS the page (the round's ontology: since the left
        // drawer died, the whole window is the writer's sheet — the column
        // is a typewriter's line on it, the cards are notes stuck beside
        // it). The rail therefore lives at the TRUE window edge, where
        // every scrollbar the corridor knows lives — never mid-desk, where
        // it would partition the sheet into page-and-not-page
        // (product-owner adjudication over the frame-edge draft; Word's
        // bar is at the window, not the page).
        let content_w = self.content_width(window);
        let rail_left = content_w - SPACE_RAIL_W;
        let dragging = self.space.drag_offset.is_some();
        // A held drag follows the hand anywhere (P7): the hit surface grows
        // to the whole content surface for the drag's lifetime. Maximized,
        // the column touches the screen edge — throw-right lands by geometry.
        let (hit_left, hit_w) = if dragging {
            (0., content_w)
        } else {
            (rail_left, SPACE_RAIL_W)
        };
        let bright = self.space.hover || dragging;
        let rail = div().id("space-rail").absolute().left(px(hit_left)).top(px(BAR_HEIGHT))
            .w(px(hit_w)).h(px(track_h)).cursor(CursorStyle::PointingHand)
            .on_hover(cx.listener(|editor, hover: &bool, _, cx| {
                editor.space.hover = *hover;
                if !*hover {
                    editor.space.hover_mark = None;
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |editor, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                editor.space.readout_fade = None;
                // A rail jump moves the text under any exit-fade ghosts,
                // exactly like a wheel scroll — drop them (fleet finding).
                editor.lane.departing.clear();
                let local = f32::from(ev.position.y) - track_top;
                if let Some(ix) = space_mark_hit(&mark_ys_down, local) {
                    let target = mark_hits_down[ix].1;
                    editor.scroll_top = px(target);
                    editor.space.drag_offset = Some(thumb_h / 2.);
                    cx.notify();
                    return;
                }
                let offset = if local >= thumb_y && local <= thumb_y + thumb_h {
                    local - thumb_y
                } else {
                    thumb_h / 2.
                };
                editor.space.drag_offset = Some(offset);
                editor.scroll_top = px(space_scroll_at(local - offset + thumb_h / 2., track_h,
                    thumb_h, max_scroll));
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |editor, ev: &MouseMoveEvent, _, cx| {
                let local = f32::from(ev.position.y) - track_top;
                if editor.space.drag_offset.is_none() {
                    editor.space.hover_mark = space_mark_hit(&mark_ys, local);
                    cx.notify();
                    return;
                }
                let offset = editor.space.drag_offset.expect("checked above");
                editor.lane.departing.clear();
                editor.scroll_top = px(((local - offset) / (track_h - thumb_h).max(1.))
                    .clamp(0., 1.) * max_scroll);
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|editor, _: &MouseUpEvent, _, cx| {
                editor.finish_space_drag(cx);
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|editor, _: &MouseUpEvent, _, cx| {
                editor.finish_space_drag(cx);
            }));
        // The painted rail keeps its exact 14px geometry regardless of how
        // wide the hit surface currently is.
        let mut paint = div().absolute().left(px(rail_left - hit_left)).top_0()
            .w(px(SPACE_RAIL_W)).h(px(track_h));
        for (mark_ix, (_, y, w, dot)) in marks.into_iter().enumerate() {
            let hovered = self.space.hover_mark == Some(mark_ix);
            paint = paint.child(div().absolute().top(px(y - if dot { 1. } else { 0.5 }))
                .right(px(0.)).w(px(w)).h(px(if dot { 2. } else { 1. }))
                .bg(rgba(alpha_ink(MUTED_COLOR, if hovered { 0xBF } else { 0x8C }))));
        }
        if let Some(seam) = frame.seam_top {
            let y = space_mark_y(f32::from(seam), max_scroll, track_h, thumb_h);
            paint = paint.child(div().absolute().top(px(y)).left_0().w_full().h(px(1.))
                .bg(rgba(alpha_ink(MUTED_COLOR, 0x8C))));
        }
        let caret_y = frame.paragraphs.iter().find(|p| {
            p.range.start <= self.cursor_offset() && self.cursor_offset() <= p.range.end
        }).map(|p| space_mark_y(f32::from(p.top), max_scroll, track_h, thumb_h));
        paint = paint.child(div().absolute().top(px(thumb_y)).left(px(4.))
            .w(px(SPACE_THUMB_W)).h(px(thumb_h)).rounded(px(3.))
            .bg(rgba(alpha_ink(MUTED_COLOR, if bright { 0xBF } else { 0x73 }))));
        if let Some(y) = caret_y {
            let paint_y = if space_fleck_on_thumb(y, thumb_y, thumb_h) {
                y.clamp(thumb_y + 1., thumb_y + thumb_h - 1.)
            } else { y };
            paint = paint.child(div().absolute().top(px(paint_y - 1.)).left(px(6.))
                .w(px(2.)).h(px(2.)).rounded(px(1.)).bg(rgb(ACTIVE_BORDER))
                .on_mouse_down(MouseButton::Left, cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    editor.autoscroll_request = true;
                    editor.space.drag_offset = None;
                    cx.notify();
                })));
        }
        let rail = rail.child(paint);
        let mut out = div().absolute().inset_0().child(rail);
        if (self.space.drag_offset.is_some() || self.space.readout_fade.is_some())
            && let Some(label) = governing.filter(|s| !s.is_empty())
        {
            let readout = div().absolute().top(px(self.margin_floor())).right(px(
                f32::from(window.viewport_size().width) - rail_left + 8.))
                .max_w(px(248.)).overflow_hidden().whitespace_nowrap()
                .font_family("PT Serif").text_size(px(13.))
                .text_color(rgba(alpha_ink(TEXT_COLOR, 0xBF))).child(label.to_owned());
            out = out.child(if let Some(seq) = self.space.readout_fade {
                readout.with_animation(
                    ("space-readout-exit", seq as usize),
                    Animation::new(Duration::from_millis(120)),
                    |el, t| el.opacity(1. - t),
                ).into_any_element()
            } else {
                readout.into_any_element()
            });
        }
        Some(out.into_any_element())
    }
}

pub(super) fn paragraph_bounds_in(doc: &Document, offset: usize) -> (usize, usize) {
    let rope = doc.rope();
    let line = rope.byte_to_line(offset);
    block_bounds_in(doc, line)
}

pub(super) fn block_bounds_in(doc: &Document, block: usize) -> (usize, usize) {
    let rope = doc.rope();
    (rope.line_to_byte(block), line_text_end_bytes(rope, block))
}

/// Over the whole break after `offset`'s line. A break is one byte only when
/// it is `\n`: CRLF is two, and Markdown's hard break (U+2028) three.
pub(super) fn next_line_start_in(doc: &Document, offset: usize) -> usize {
    let rope = doc.rope();
    let next = rope.byte_to_line(offset) + 1;
    if next < rope.len_lines() { rope.line_to_byte(next) } else { doc.len_bytes() }
}

/// Back over the whole break before `offset`'s line.
pub(super) fn previous_line_end_in(doc: &Document, offset: usize) -> usize {
    let rope = doc.rope();
    match rope.byte_to_line(offset) {
        0 => 0,
        line => line_text_end_bytes(rope, line - 1),
    }
}

pub(super) fn previous_paragraph_boundary_in(doc: &Document, offset: usize) -> usize {
    let (start, _) = paragraph_bounds_in(doc, offset);
    if offset > start {
        start
    } else if start > 0 {
        // `start - 1` sits inside the preceding break for a multibyte
        // separator, but only byte_to_line consumes it (boundary-agnostic),
        // so the bounds still name the previous line.
        paragraph_bounds_in(doc, start - 1).0
    } else {
        0
    }
}

pub(super) fn next_paragraph_boundary_in(doc: &Document, offset: usize) -> usize {
    let (_, end) = paragraph_bounds_in(doc, offset);
    let len = doc.len_bytes();
    if offset < end {
        end
    } else if end < len {
        // Step over the WHOLE break: `end + 1` inside a CRLF/NEL/U+2028
        // separator resolves to the same line and pins the caret here.
        let rope = doc.rope();
        paragraph_bounds_in(doc, rope.line_to_byte(rope.byte_to_line(end) + 1)).1
    } else {
        len
    }
}

pub(super) fn previous_word_boundary(doc: &Document, mut offset: usize) -> usize {
    let rope = doc.rope();
    loop {
        if offset == 0 {
            return 0;
        }
        let line_ix = rope.byte_to_line(offset);
        let start = rope.line_to_byte(line_ix);
        // Cap a mid-break offset to the line's own text: stepping byte-wise
        // into a CRLF/NEL/U+2028 separator would hand slice_bytes a
        // non-boundary end.
        let cap = offset.min(line_text_end_bytes(rope, line_ix));
        if cap == start {
            if line_ix == 0 {
                return 0;
            }
            // Continue from the end of the previous paragraph (iterate, never
            // recurse: a long blank run must not grow the stack).
            offset = line_text_end_bytes(rope, line_ix - 1);
            continue;
        }
        let line = doc.slice_bytes(start..cap);
        return line
            .split_word_bound_indices()
            .rev()
            .find(|(_, seg)| seg.chars().next().is_some_and(char::is_alphanumeric))
            .map_or(start, |(ix, _)| start + ix);
    }
}

pub(super) fn next_word_boundary(doc: &Document, mut offset: usize) -> usize {
    let rope = doc.rope();
    let len = doc.len_bytes();
    loop {
        if offset >= len {
            return len;
        }
        let line_ix = rope.byte_to_line(offset);
        let end = line_text_end_bytes(rope, line_ix);
        if offset >= end {
            // At (or inside) the line's break: continue from the next line's
            // start — a byte-wise `+= 1` would strand the offset inside a
            // CRLF/NEL/U+2028 separator and feed slice_bytes a reversed range.
            if line_ix + 1 >= rope.len_lines() {
                return len;
            }
            offset = rope.line_to_byte(line_ix + 1);
            continue;
        }
        let line = doc.slice_bytes(offset..end);
        return line
            .split_word_bound_indices()
            .find(|(_, seg)| seg.chars().next().is_some_and(char::is_alphanumeric))
            .map_or(end, |(ix, seg)| offset + ix + seg.len())
            .min(len);
    }
}

/// Ctrl+Backspace's §5 verb clamp. A styled block deliberately passes the
/// ordinary Backspace door so it can shed its kind, but its WORD form must
/// not use that pass to reach through the picture wall into the caption.
/// Caret word-motion keeps the free boundary unchanged and may cross.
pub(super) fn image_word_left_boundary(
    kinds: &[BlockKind],
    block: usize,
    paragraph_start: usize,
    boundary: usize,
) -> usize {
    if boundary < paragraph_start
        && kinds.get(block).is_some_and(|k| !matches!(k, BlockKind::Paragraph))
        && block > 0
        && matches!(kinds.get(block - 1), Some(BlockKind::Image { .. }))
    {
        paragraph_start
    } else {
        boundary
    }
}

/// Footnote routing begins only at a paragraph's text band. For ordinary
/// blocks `text_top` is zero; for a picture it excludes the pixels above
/// the caption so §4's picture click can win.
pub(super) fn footnote_text_band_contains(top: Pixels, text_top: Pixels, y: Pixels) -> bool {
    y >= top + text_top
}
