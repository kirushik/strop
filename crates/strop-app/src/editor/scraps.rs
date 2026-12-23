//! Scraps and the graveyard: words set aside, words cut, and the way back.

use super::*;

/// The park receipt's origin station (surfaces-attention 3/4): a
/// viewport-FROZEN echo of the departed block, fading ~150ms with a short
/// downward drift while the prose closes up instantly beneath it — every
/// frame shows committed text plus a fading light, so a park right after
/// typing can never read as "did I delete it?". Writer-initiated, so it
/// rides its own channel, exempt from the lane's burst snap; reduce_motion
/// drops the drift (pure cross-fade).
pub(super) struct ParkGhost {
    pub(super) text: String,
    /// Window-space rect at freeze time.
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) font_size: f32,
    pub(super) line_height: f32,
    /// Keys the element animation (a fresh park = a fresh run).
    pub(super) seq: usize,
}

/// Auto-cut threshold (docs/impl/02-asides.md §4): a single SELECTION-deletion
/// op removing at least this many chars of manuscript prose files itself in the
/// graveyard automatically — deterministic, and the editor still holds the
/// deleted text at that point. A backspace RUN (many one-char deletes) never
/// reaches this in one op, so it never auto-files (reviews H24 + H43).
pub(super) const AUTO_CUT_MIN_CHARS: usize = 80;
/// The Scraps chip's arrival ring: two expanding beats (the mockup's
/// `chippulse`, 1.4s ease-out × 2) — an event, never a standing light.
pub(super) const CHIP_PULSE_MS: u64 = 2800;

/// A verb on the graveyard tail section (Bug B). Click targets carry one.
#[derive(Clone, Copy)]
pub(super) enum GraveAction {
    ShowOrigin(u64),
    PutBack(u64),
    Delete(u64),
    /// Expand/collapse a receded entry in place.
    Expand(u64),
}

/// One pre-shaped row of the graveyard tail section: segments laid left-to-right
/// (each with its x from the frame origin), the row's doc-space top, and any
/// click targets (doc-space rects, so `on_mouse_down` tests them verbatim).
pub(super) struct GraveLine {
    /// (x from `bounds.origin.x`, shaped segment) — header/whisper/receded rows.
    pub(super) segments: Vec<(Pixels, gpui::ShapedLine)>,
    /// A wrapped body paragraph of the full cut text (dimmed, ruled): `(x, line)`.
    /// When set, `segments` is empty. `WrappedLine` isn't `Clone`, so grave_lines
    /// are moved (never cloned) on the reuse fast-path.
    pub(super) body: Option<(Pixels, gpui::WrappedLine)>,
    /// Doc-space top (relative to `bounds.origin`, pre-scroll).
    pub(super) top: Pixels,
    pub(super) height: Pixels,
    pub(super) line_height: Pixels,
    /// Draw the 3px stale left-rule beside this row (the full cut-text body).
    pub(super) left_rule: bool,
    /// The section-header row: draws the tombstone slab (+ a flash tint live).
    pub(super) header: bool,
    /// Click targets on this row, doc-space (origin relative to `bounds.origin`).
    pub(super) hits: Vec<(Bounds<Pixels>, GraveAction)>,
}

/// The auto-cut predicate (docs/impl/02-asides.md §4): a single
/// selection-removal op of at least `AUTO_CUT_MIN_CHARS` chars, with or
/// without replacement text — "anything big that leaves in one stroke,
/// survives" (adjudicated: the old emptiness gate let a type-over or a
/// paste-over destroy 500 chars and file NOTHING). The old manuscript-only
/// gate is gone too (graveyard-interplay 5: ONE capture law on both sides
/// of the seam — rope text always qualifies; only the graveyard slab, which
/// is not rope text, sits outside it). Pure, so both sides of the threshold
/// are unit-tested; the IME and typograph exemptions live at the call site
/// (`apply_replace`), where the op's provenance is known.
pub(super) fn auto_cut_qualifies(range_chars: usize) -> bool {
    range_chars >= AUTO_CUT_MIN_CHARS
}

/// The headstone for the graveyard bar — the metaphor sits beside its
/// referent (ux-glossary standing rule), drawn as the icon plate's stroke
/// form (docs/iconography.md) instead of the old filled-div slab.
pub(super) fn tombstone_icon() -> impl IntoElement {
    icon(icons::GRAVE, 12., MUTED_COLOR)
}

impl Editor {
    /// Install the persisted graveyard at load, then recompute the manuscript
    /// word count (a loaded doc may carry a boundary that scopes it).
    pub fn restore_graveyard(&mut self, graveyard: strop_core::document::Graveyard) {
        self.doc.set_graveyard(graveyard);
        self.word_count = self.manuscript_word_count();
    }

    /// The one recorded MIGRATION (time-persistence 4; 08 §2 path 2): a
    /// shipped compost-at-top document flips to the tail era at open, before
    /// the first edit. Layered record, exactly like restore's: a "Before
    /// migration" checkpoint of the top-era present (its state is the
    /// migration's inverse — Restore of it normalizes, idempotently), the
    /// flip itself (journal-paused, one Seam event, undo stacks dropped in
    /// core), a save, and a "Migrated" checkpoint of the new geometry.
    pub fn migrate_scraps_geometry(&mut self) {
        if self.doc.aside_boundary().is_none() {
            return;
        }
        if let Some(store) = &self.store {
            store.add_checkpoint("Before migration", false);
        }
        if !self.doc.migrate_top_to_tail() {
            return;
        }
        self.sync_mutations();
        self.word_count = self.manuscript_word_count();
        let _ = self.save_now();
        if let Some(store) = &self.store {
            store.add_checkpoint("Migrated", false);
        }
        self.mark_dirty();
    }

    /// Is a byte offset inside the Scraps region?
    pub(super) fn byte_in_scraps(&self, byte: usize) -> bool {
        let ch = self.doc.rope().byte_to_char(byte.min(self.doc.len_bytes()));
        self.doc.region_of_char(ch) == strop_core::document::Region::Scraps
    }

    /// Is the caret inside the Scraps region right now?
    pub(super) fn caret_in_scraps(&self) -> bool {
        let len = self.doc.len_bytes();
        let ch = self.doc.rope().byte_to_char(self.cursor_offset().min(len));
        self.doc.region_of_char(ch) == strop_core::document::Region::Scraps
    }

    /// "Scraps" — the travel verb (ctrl-shift-o / the footer chip; the old
    /// rail toggle retargeted, adjudications "the rail dies"). Arms the
    /// excursion latch with home captured NOW, then lands: the first press of
    /// a session at the seam (caret at the pile's first character — the count
    /// control flips to "scraps · N", the mid-pile screenshot self-identifies);
    /// later presses resume `pile_end`, clamped into the current pile.
    pub(crate) fn scraps_travel(&mut self, _: &ScrapsTravel, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if self.strip.is_parked() {
            // Fix-in-passing (scopes 12): the parked swallow becomes the
            // one uniform refusal.
            self.pulse_strip(cx);
            return;
        }
        if self.history_view.is_some() {
            return; // the past is a preview — no live travel over it
        }
        let Some(pile) = self.doc.scraps_char_range() else {
            return; // no region, nothing to travel to (the chip doesn't exist)
        };
        if self.excursion.is_none() {
            let home = if self.caret_in_scraps() {
                self.last_manuscript_caret
            } else {
                self.cursor_offset()
            };
            self.excursion = Some((home, f32::from(self.scroll_top)));
        }
        let target = match self.pile_end {
            Some(byte) => {
                let ch = self
                    .doc
                    .rope()
                    .byte_to_char(byte.min(self.doc.len_bytes()))
                    .clamp(pile.start, pile.end);
                self.doc.char_to_byte(ch)
            }
            None => self.doc.char_to_byte(pile.start),
        };
        self.move_to(target, cx);
        // Land with the seam in frame (not pinned to a viewport edge): the
        // caret's line sits a beat below the bar so the scrap line above it
        // stays visible — the station the travel names.
        if let Some(frame) = self.last_frame.as_ref()
            && let Some(pos) = frame.position_of(target.min(self.doc.len_bytes()), false)
        {
            self.scroll_top = (pos.y - px(120.)).max(px(0.));
            self.autoscroll_request = false;
        } else {
            self.autoscroll_request = true;
        }
        cx.notify();
    }

    // -- Scraps: the pile at the tail, and the graveyard ---------------------

    /// `Set aside` — the park/jot verb (08 §2): move the selection — or,
    /// with an empty selection, the caret's paragraph plus ONE adjoining
    /// newline (the jot; seam-mechanics 6d) — to just under the scrap line.
    /// A MOVE, never a cut (review H41). The whole atom lives in
    /// `Document::set_aside`: spans/kinds travel, notes re-anchor inside the
    /// atom, diagnosis cards retire; here we journal the retirements
    /// (CardClosed), clear a retired card's focus, place the caret at the
    /// collapse point (the writer parked a thought, she did not travel), and
    /// blink the receipt. Seam-spanning selections are refused (region verbs
    /// are single-region; seam-mechanics 2).
    pub(super) fn set_aside(&mut self, _: &SetAside, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let jot = self.selected_range.is_empty();
        let range = if jot {
            let (start, end) = self.paragraph_bounds(self.cursor_offset());
            // One adjoining newline travels with the paragraph so no empty
            // block strands at the join: the trailing one when it exists,
            // else the leading one (the last-paragraph case).
            if end < self.doc.len_bytes() {
                start..next_line_start_in(&self.doc, end)
            } else if start > 0 {
                previous_line_end_in(&self.doc, start)..end
            } else {
                start..end
            }
        } else {
            let sel = self.selected_range.clone();
            // A selection covering WHOLE paragraphs takes its adjoining
            // separator too (the jot's rule, widened to the blank-line
            // grammar): the prose closes up beneath the departing ghost —
            // the mockup's after-still is "the paragraph closed", never a
            // stranded blank the writer must sweep herself. A partial
            // selection stays exact (the remnant is untouched). Mirrors the
            // model's own separator absorption in move_to_manuscript.
            let whole_blocks = !sel.is_empty()
                && sel.start == self.paragraph_bounds(sel.start).0
                && sel.end == self.paragraph_bounds(sel.end.max(sel.start)).1;
            if whole_blocks {
                use strop_core::document::{blank_line_after, blank_line_before};
                let rope = self.doc.rope();
                // Widen only WITHIN the manuscript: the join above the seam
                // belongs to the boundary, and a widened range crossing it
                // would be refused as seam-spanning (the second-park bug the
                // rig caught).
                let m = self.doc.manuscript_char_range();
                let (s, e) = (rope.byte_to_char(sel.start), rope.byte_to_char(sel.end));
                if let Some(after) = blank_line_after(rope, self.doc.blocks(), e).filter(|a| *a <= m.end) {
                    sel.start..rope.char_to_byte(after) // the blank-line separator
                } else if e < m.end {
                    sel.start..next_line_start_in(&self.doc, sel.end) // a plain block join
                } else if let Some(before) = blank_line_before(rope, self.doc.blocks(), s).filter(|b| *b >= m.start) {
                    rope.char_to_byte(before)..sel.end // the leading separator (tail case)
                } else if s > m.start {
                    previous_line_end_in(&self.doc, sel.start)..sel.end
                } else {
                    sel
                }
            } else {
                sel
            }
        };
        if self.selection_spans_seam(&range) {
            return; // never offered on a spanning selection
        }
        // Freeze the origin ghost + the about-to-retire cards BEFORE the
        // model commits (afterwards there is nothing left to snapshot). Both
        // ride writer-initiated receipt channels, exempt from the lane's
        // burst snap (surfaces-attention 3 — every park is "mid-burst").
        let ghost = self.freeze_park_ghost(&range);
        let doomed_cards: Vec<MarginCard> = self
            .margin_cards(true)
            .cards
            .into_iter()
            .filter(|c| c.kind == NoteKind::Diagnosis)
            .collect();
        let quote = self.origin_quote_before(range.start);
        let Some(outcome) = self.doc.set_aside(range, quote, now_unix(), jot) else {
            return; // empty, scraps-side, or a top-era doc (migration owns those)
        };
        // Card retirement happened inside the atom; journal each terminal,
        // release focus if the retired card was active, and let its light
        // leave through the exit-fade ghost (never the burst-gated slide).
        let mut ghosts_pushed = false;
        for id in &outcome.retired {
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
            if let Some(card) = doomed_cards.iter().find(|c| c.id == *id) {
                self.lane.departing.push((card.clone(), Instant::now()));
                ghosts_pushed = true;
            }
        }
        if ghosts_pushed {
            self.schedule_departing_clear(cx);
        }
        if let Some(g) = ghost {
            self.park_ghost = Some((g, Instant::now()));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(CARD_RESOLVE + Duration::from_millis(50))
                    .await;
                this.update(cx, |editor: &mut Editor, cx| {
                    if editor
                        .park_ghost
                        .as_ref()
                        .is_some_and(|(_, t)| t.elapsed() >= CARD_RESOLVE)
                    {
                        editor.park_ghost = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        // The destination receipt (surfaces-attention 4): the landed block
        // flashes when the seam is on screen; the Scraps chip pulses when it
        // is not — mutually exclusive by the chip-hiding law, so both signals
        // are set and visibility picks the honest one.
        self.arrival_flash = Some(Instant::now());
        self.pulse_chip(cx);
        self.sync_mutations();
        let caret = self
            .doc
            .char_to_byte(outcome.caret.min(self.doc.rope().len_chars()));
        self.set_cursor(caret, false, cx);
        self.flanks.latched = true; // a text-moving verb latches the flanks (LAW 1)
        self.schedule_flash_clear(cx);
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// Does a byte range cross the seam (its ends fall in different
    /// regions)? Region verbs are never offered on spanning selections
    /// (seam-mechanics 2); the editing verbs split at the seam instead.
    pub(super) fn selection_spans_seam(&self, range: &Range<usize>) -> bool {
        if self.doc.boundary().is_none() || range.is_empty() {
            return false;
        }
        let rope = self.doc.rope();
        let s = self.doc.region_of_char(rope.byte_to_char(range.start));
        let e = self.doc.region_of_char(rope.byte_to_char(range.end));
        s != e
    }

    /// `Send to the graveyard` (selection menu / palette): file the selection
    /// as a cut, any size — on EITHER side of the seam (one capture law,
    /// graveyard-interplay 5; Exile works below the seam, 08 §2). Refused on
    /// a seam-spanning selection (region verbs are single-region).
    pub(super) fn send_to_graveyard(&mut self, _: &SendToGraveyard, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        if self.selected_range.is_empty() {
            return;
        }
        if self.selection_spans_seam(&self.selected_range.clone()) {
            return;
        }
        let range = self.selected_range.clone();
        // The deliberate verb collapses an emptied pile in the same atom
        // (graveyard-interplay 4) AND interprets whole-block intent (§B1).
        self.file_cut(range, true, true, cx);
        self.flanks.latched = true; // a text-moving verb latches the flanks (LAW 1)
    }

    /// `Move to the manuscript` — the retrieval verb's SURFACE half (08 §2):
    /// a Scraps selection lands at the writing position the latch remembers
    /// (else the last manuscript caret), ARRIVING SELECTED — the selection is
    /// the feedback and the immediate undo/move handle (verso graft). One
    /// model atom (`Document::move_to_manuscript`: spans/kinds/notes travel
    /// home, the provenance record dies with its text, an emptied pile
    /// evaporates). The writer's text came home, and so does she: the
    /// excursion ends, `pile_end` remembering the spot it left.
    pub(super) fn move_to_manuscript(
        &mut self,
        _: &MoveToManuscript,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        if self.selected_range.is_empty() {
            return;
        }
        let range = self.selected_range.clone();
        let dest_byte = self
            .excursion
            .map(|(home, _)| home)
            .unwrap_or(self.last_manuscript_caret);
        let dest_char = self
            .doc
            .rope()
            .byte_to_char(dest_byte.min(self.doc.len_bytes()));
        self.land_from_pile(range, dest_char, cx);
    }

    /// `Put back` — the parity verb for a parked scrap (08 §2): the
    /// caret-block's provenance text returns to its ORIGIN — the paragraph
    /// after its origin quote, found by content (provenance is a
    /// range-anchored side record; the origin lives on as a quote). Lives
    /// inside the provenance one-liner and as this palette verb (the
    /// narrow-width fallback). Degrades to the retrieval landing when the
    /// quote was edited away — loudly selected either way, never silent.
    pub(super) fn put_back_scrap(&mut self, _: &PutBackScrap, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let ch = self
            .doc
            .rope()
            .byte_to_char(self.cursor_offset().min(self.doc.len_bytes()));
        let Some(rec) = self.doc.provenance().at(ch).cloned() else {
            return;
        };
        self.put_back_scrap_record(rec.id, cx);
    }

    /// Put a provenance record's text back at its origin (shared by the
    /// one-liner's verb and the palette verb).
    pub(super) fn put_back_scrap_record(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let Some(rec) = self
            .doc
            .provenance()
            .records()
            .iter()
            .find(|r| r.id == id)
            .cloned()
        else {
            return;
        };
        let sb = self.doc.char_to_byte(rec.range.start);
        let eb = self
            .doc
            .char_to_byte(rec.range.end.min(self.doc.rope().len_chars()));
        let dest_char = self.scrap_origin_dest(&rec.origin_quote);
        self.land_from_pile(sb..eb, dest_char, cx);
    }

    /// Where a scrap's origin return lands: the start of the line after the
    /// paragraph holding its origin quote (the spot the park cut from —
    /// content-anchored, so it follows the paragraph through edits); the
    /// last manuscript caret when the quote no longer exists.
    pub(super) fn scrap_origin_dest(&self, quote: &str) -> usize {
        let rope = self.doc.rope();
        let m = self.doc.manuscript_char_range();
        if !quote.is_empty() {
            let hay = rope.slice(m.clone()).to_string();
            if let Some(b) = hay.find(quote) {
                let q_end = m.start + hay[..b + quote.len()].chars().count();
                let line = rope.char_to_line(q_end.min(rope.len_chars()));
                if line + 1 < rope.len_lines() {
                    return rope.line_to_char(line + 1).min(m.end);
                }
                return m.end;
            }
        }
        rope.byte_to_char(self.last_manuscript_caret.min(self.doc.len_bytes()))
            .min(m.end)
    }

    /// The shared landing for both pile-return verbs: run the model atom,
    /// arrive SELECTED at the destination, end the excursion (the writer's
    /// own verb brought her home) and remember `pile_end`.
    pub(super) fn land_from_pile(&mut self, byte_range: Range<usize>, dest_char: usize, cx: &mut Context<Self>) {
        let pile_pos = byte_range.start;
        let Some(landed) = self.doc.move_to_manuscript(byte_range, dest_char) else {
            return;
        };
        self.sync_mutations();
        let s = self.doc.char_to_byte(landed.start.min(self.doc.rope().len_chars()));
        let e = self.doc.char_to_byte(landed.end.min(self.doc.rope().len_chars()));
        self.selected_range = s..e;
        self.selection_reversed = false;
        self.marked_range = None;
        // The text arrives SELECTED as its own move handle — but the offer is a
        // text-moving verb's aftermath, so latch the flanks down (LAW 1); the
        // next genuine selection change lifts the latch.
        self.flanks.latched = true;
        self.flanks.risen = false;
        self.flanks.settle = None;
        self.flanks.sel = self.selected_range.clone();
        self.excursion = None;
        self.pile_end = self
            .doc
            .boundary()
            .is_some()
            .then(|| pile_pos.min(self.doc.len_bytes()));
        self.last_manuscript_caret = e;
        self.publish_primary(cx);
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// Snapshot the departing block's window-space geometry + text for the
    /// park receipt's origin ghost. `None` when no frame exists yet (a park
    /// before first paint — the receipt degrades to the chip pulse alone).
    pub(super) fn freeze_park_ghost(&self, range: &Range<usize>) -> Option<ParkGhost> {
        let frame = self.last_frame.as_ref()?;
        let par = frame
            .paragraphs
            .iter()
            .find(|p| range.start <= p.range.end && p.range.start <= range.end)?;
        let mut park_seq = 0usize;
        if let Some((g, _)) = &self.park_ghost {
            park_seq = g.seq + 1;
        }
        Some(ParkGhost {
            text: self
                .doc
                .slice_bytes(range.clone())
                .trim_matches(strop_core::lines::is_break)
                .replace(strop_core::lines::is_break, " "),
            left: f32::from(frame.bounds.origin.x + par.indent),
            top: f32::from(frame.bounds.origin.y) + f32::from(par.top)
                - f32::from(frame.scroll_top),
            width: f32::from(frame.bounds.size.width - par.indent),
            font_size: f32::from(par.font_size),
            line_height: f32::from(par.line_height),
            seq: park_seq,
        })
    }

    /// The origin ghost's overlay (see `ParkGhost`): non-interactive, fading
    /// over CARD_RESOLVE with a short downward drift — the motion vector that
    /// says *down*, toward the pile. reduce_motion drops the drift.
    pub(super) fn render_park_ghost(&self) -> Option<gpui::AnyElement> {
        let (g, _) = self.park_ghost.as_ref()?;
        let reduce = self.config.reduces_motion();
        let (top, left) = (g.top, g.left);
        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(g.width))
                .font_family("PT Serif")
                .text_size(px(g.font_size))
                .line_height(px(g.line_height))
                .text_color(rgb(TEXT_COLOR))
                .child(g.text.clone())
                .with_animation(
                    ("park-ghost", g.seq),
                    Animation::new(CARD_RESOLVE).with_easing(|t| t * t),
                    move |el, t| {
                        let el = el.opacity(1. - t);
                        if reduce {
                            el
                        } else {
                            el.top(px(top + 6. * t))
                        }
                    },
                )
                .into_any_element(),
        )
    }

    /// File `byte_range` in the graveyard and collapse the caret to the cut
    /// point. Shared by the auto-cut trigger and the explicit verb — the one
    /// site that ever files a corpse. `collapse_emptied` folds a last-scrap
    /// exile's seam evaporation into the same transaction (the auto-capture
    /// path passes false: the retype-race guard governs it instead).
    pub(super) fn file_cut(
        &mut self,
        byte_range: Range<usize>,
        collapse_emptied: bool,
        interpret_blocks: bool,
        cx: &mut Context<Self>,
    ) {
        let quote = self.origin_quote_before(byte_range.start);
        // The explicit exile verb interprets intent (papercuts §B1): a
        // whole-block selection takes its bounding separator, leaving no empty
        // grave. The auto-cut path (a plain type-over/backspace deletion) stays
        // exact-bytes — two verbs, two contracts.
        if interpret_blocks {
            self.doc
                .exile_to_graveyard(byte_range.clone(), quote, now_unix(), collapse_emptied);
        } else {
            self.doc
                .cut_to_graveyard(byte_range.clone(), quote, now_unix(), collapse_emptied);
        }
        let caret = byte_range.start.min(self.doc.len_bytes());
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.cursor_affinity_down = false;
        self.goal_x = None;
        self.marked_range = None;
        self.grave_flash = Some(Instant::now());
        self.sync_mutations();
        self.mark_dirty(); // a picture alone takes no words
        self.bump_activity();
        self.schedule_flash_clear(cx);
        cx.notify();
        // The cut passage may have carried a margin note / diagnosis; its anchor
        // just collapsed. Migrate the note to the pile, close a dead
        // diagnosis (Bug C) — the one site that ever files a corpse is also the
        // one that must tidy the anchors the corpse leaves behind.
        self.reconcile_dead_anchors(cx);
    }

    /// A trailing fragment of the paragraph immediately before `byte_pos` — the
    /// entry's origin quote (never the whole context). When the cut begins right
    /// at a block boundary (the common case — whole paragraphs are cut), step
    /// back over the boundary newline so the quote is the PRIOR paragraph's tail
    /// rather than empty (the graveyard whisper reads "cut from after …" —
    /// `GraveEntry::origin_quote`). Stops at the next line break above that.
    pub(super) fn origin_quote_before(&self, byte_pos: usize) -> String {
        let rope = self.doc.rope();
        let mut at = rope.byte_to_char(byte_pos.min(self.doc.len_bytes()));
        // The quote never crosses the seam (graveyard-interplay 2: one law
        // with counts/export): a cut at the pile's top quotes nothing rather
        // than the manuscript's last paragraph — the entry's `region` field
        // carries the "from scraps" honesty instead.
        let floor = match self.doc.region_of_char(at) {
            strop_core::document::Region::Scraps => {
                self.doc.scraps_char_range().map(|r| r.start).unwrap_or(0)
            }
            _ => self.doc.manuscript_char_range().start,
        };
        // At a line start the cut names the paragraph above it.
        let text_end = line_text_end_bytes(rope, rope.char_to_line(at).saturating_sub(1));
        if at > floor && at == rope.line_to_char(rope.char_to_line(at)) {
            at = rope.byte_to_char(text_end);
        }
        let end = at.max(floor);
        let mut from = end;
        let mut taken = 0;
        while from > floor && taken < 48 {
            if strop_core::lines::is_break(rope.char(from - 1)) {
                break;
            }
            from -= 1;
            taken += 1;
        }
        rope.slice(from..end).to_string().trim().to_owned()
    }

    /// The graveyard verb (menu / key): scroll to the tail section (Bug B — the
    /// record lives in the scroll flow now, there is nothing to "open"). Same
    /// gesture as clicking the footer bar.
    pub(super) fn toggle_graveyard(&mut self, _: &ToggleGraveyard, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        self.scroll_to_graveyard(cx);
    }

    /// Reveal the graveyard tail section by scrolling to the document end (the
    /// section sits at the tail). The footer bar "unsticks into the section
    /// header" once it is on screen (asides.md §3).
    pub(super) fn scroll_to_graveyard(&mut self, cx: &mut Context<Self>) {
        if self.doc.graveyard().is_empty() {
            return;
        }
        if let Some(frame) = self.last_frame.as_ref() {
            self.scroll_top = frame.max_scroll();
            cx.notify();
        }
    }

    /// Everything that changes the graveyard tail section's GEOMETRY beyond the
    /// document `revision` (which already covers the entries themselves): which
    /// receded entries the writer expanded. Keyed into `LayoutKey` so an expand
    /// forces a rebuild (the section grows) rather than a stale reuse.
    pub(super) fn grave_layout_fingerprint(&self) -> u64 {
        let mut h = 1469598103934665603u64; // FNV-1a offset basis
        for id in &self.grave_expanded {
            h = (h ^ *id).wrapping_mul(1099511628211);
        }
        h
    }

    /// Is the graveyard tail section's header on screen? The sticky footer bar
    /// hides when it is (it "unsticks into the section header" — asides.md §3).
    /// Reads the last painted frame's recorded section top (doc-space).
    pub(super) fn grave_tail_on_screen(&self) -> bool {
        self.last_frame.as_ref().is_some_and(|f| {
            f.grave_section_top
                .is_some_and(|top| top - f.scroll_top < f.viewport_height)
        })
    }

    /// The graveyard verb whose painted hit rect contains a window point, if any
    /// (Bug B click routing). Doc-space rects were recorded on the last frame.
    pub(super) fn grave_action_at(&self, pos: Point<Pixels>) -> Option<GraveAction> {
        let frame = self.last_frame.as_ref()?;
        if frame.grave_lines.is_empty() {
            return None;
        }
        let doc = frame.doc_point(pos);
        frame
            .grave_lines
            .iter()
            .flat_map(|gl| gl.hits.iter())
            .find(|(rect, _)| rect.contains(&doc))
            .map(|(_, action)| *action)
    }

    /// Put an entry back into the manuscript (one verb everywhere — the entry
    /// action and the post-cut footer affordance). Re-anchored and clamped into
    /// the manuscript by the core; here we place the caret, flash the returned
    /// paragraph, and drop the now-stale expanded flag.
    pub(super) fn put_back_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        // A whole-block entry returns the caret at the START of its rebuilt
        // block (§B2 reveal-the-landing); a fragment splice returns it after
        // the re-inserted text (unchanged).
        let whole = self
            .doc
            .graveyard()
            .get(id)
            .map(|e| e.whole_blocks)
            .unwrap_or(false);
        let Some(caret_char) = self.doc.put_back(id) else {
            return;
        };
        self.sync_mutations();
        self.mark_dirty(); // a picture alone brings no words
        let caret = self.doc.char_to_byte(caret_char.min(self.doc.rope().len_chars()));
        self.grave_expanded.retain(|e| *e != id);
        // Flash the paragraph the passage returned to (P13's visible inverse):
        // the block itself for a whole-block return, the merged-into line for a
        // fragment splice.
        let flash_at = if whole {
            caret_char
        } else {
            caret_char.saturating_sub(1)
        };
        self.para_flash = Some((flash_at, Instant::now()));
        self.autoscroll_request = true;
        self.set_cursor(caret, false, cx);
        self.schedule_flash_clear(cx);
    }

    /// Move the caret to an entry's re-anchored origin — clamped into the
    /// REGION the text was cut from (graveyard-interplay 1: one seam-aware
    /// region law with capture/exile/put-back) — and flash that line;
    /// "show origin" reveals where the cut came from without re-inserting.
    pub(super) fn show_grave_origin(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(e) = self.doc.graveyard().get(id) else {
            return;
        };
        let region = match e.region {
            strop_core::document::GraveRegion::Scraps => self
                .doc
                .scraps_char_range()
                .unwrap_or_else(|| self.doc.manuscript_char_range()),
            strop_core::document::GraveRegion::Manuscript => self.doc.manuscript_char_range(),
        };
        let at = e.origin_pos.clamp(region.start, region.end);
        let byte = self.doc.char_to_byte(at);
        self.para_flash = Some((at, Instant::now()));
        self.autoscroll_request = true;
        self.set_cursor(byte, false, cx);
        self.schedule_flash_clear(cx);
    }

    /// Delete an entry (the journal still holds the record). Undoable in core.
    pub(super) fn delete_grave_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        self.doc.grave_delete(id);
        self.grave_expanded.retain(|e| *e != id);
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// Toggle a receded graveyard entry between its one-line and full forms
    /// (Bug B — click expands in place; the newest entry is always full).
    pub(super) fn toggle_grave_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(ix) = self.grave_expanded.iter().position(|e| *e == id) {
            self.grave_expanded.remove(ix);
        } else {
            self.grave_expanded.push(id);
        }
        cx.notify();
    }

    /// Fire the Scraps chip's arrival pulse (the ring; reduce_motion renders
    /// the 420ms ARRIVAL_FLASH blink instead, gated at the chip's render).
    /// The seq keys each ring animation to its own arrival; the timer retires
    /// the pulse after the ring's two beats.
    pub(super) fn pulse_chip(&mut self, cx: &mut Context<Self>) {
        self.chip_pulse = Some(Instant::now());
        self.chip_pulse_seq += 1;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CHIP_PULSE_MS + 60))
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                if editor
                    .chip_pulse
                    .is_some_and(|t| t.elapsed().as_millis() as u64 >= CHIP_PULSE_MS)
                {
                    editor.chip_pulse = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Clear the one-shot rail/graveyard arrival blinks after a beat.
    pub(super) fn schedule_flash_clear(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(420))
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                editor.arrival_flash = None;
                editor.grave_flash = None;
                editor.para_flash = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- Region geometry (byte offsets) -------------------------------------

    /// Byte bounds of the region the caret is in: the manuscript, the pile,
    /// or the whole document when there is no seam. Ctrl+A scopes to this so a
    /// select-all in prose never sweeps up the pile (spec §1, review #110;
    /// era-aware via the core's one region source). A caret ON the seam
    /// (transiently possible mid-gesture) scopes to the manuscript.
    pub(super) fn caret_region_bytes(&self) -> (usize, usize) {
        let len = self.page_len();
        if self.doc.boundary().is_none() || self.history_preview.is_some() {
            return (0, len);
        }
        let cursor = self.doc.rope().byte_to_char(self.cursor_offset().min(len));
        let range = match self.doc.region_of_char(cursor) {
            strop_core::document::Region::Scraps => {
                self.doc.scraps_char_range().unwrap_or(0..0)
            }
            _ => self.doc.manuscript_char_range(),
        };
        (
            self.doc.char_to_byte(range.start),
            self.doc.char_to_byte(range.end),
        )
    }

    /// Selections SPAN the seam now (seam-mechanics 2 legalizes them; the
    /// old review-B4 clamp is gone) — but the moving end must never REST on
    /// the seam's own line: it snaps past it in the direction of travel, so
    /// a selection holds the seam only as an interior, never as an endpoint.
    pub(super) fn clamp_to_region(&self, anchor: usize, target: usize) -> usize {
        self.snap_off_seam(target, target >= anchor)
    }

    /// Map a byte offset OFF the seam line (seam-mechanics 3: the caret
    /// never rests there; the position is zero-width for caret purposes).
    /// `down` picks the landing side when the offset is exactly on the seam:
    /// toward the pile (true) or back to the manuscript end (false).
    pub(super) fn snap_off_seam(&self, byte: usize, down: bool) -> usize {
        if self.doc.boundary().is_none() || self.history_preview.is_some() {
            return byte;
        }
        let ch = self.doc.rope().byte_to_char(byte.min(self.doc.len_bytes()));
        if self.doc.region_of_char(ch) != strop_core::document::Region::Seam {
            return byte;
        }
        let m = self.doc.manuscript_char_range();
        let s = self.doc.scraps_char_range().unwrap_or(m.clone());
        let target = if down {
            // Downward: the first position of the region below the seam
            // (tail era: the pile; top era: the manuscript).
            if s.start > m.end { s.start } else { m.start }
        } else {
            // Upward: the last position of the region above.
            if s.start > m.end { m.end } else { s.end }
        };
        self.doc.char_to_byte(target)
    }

    /// Is `byte` at the position just past the seam (the start of whichever
    /// region follows it)? Backspace there must be a no-op — the boundary is
    /// removed only via the park machinery (spec §1 guard), era-aware.
    pub(super) fn at_manuscript_start(&self, byte: usize) -> bool {
        let Some(_) = self.doc.boundary() else {
            return false;
        };
        let m = self.doc.manuscript_char_range();
        let s = self.doc.scraps_char_range().unwrap_or(m.clone());
        let below_start = if s.start > m.end { s.start } else { m.start };
        byte == self.doc.char_to_byte(below_start)
    }

    /// Is `byte` at the end of the region ABOVE the seam (forward-delete
    /// there would merge the boundary away)? Era-aware.
    pub(super) fn at_compost_tail(&self, byte: usize) -> bool {
        let Some(_) = self.doc.boundary() else {
            return false;
        };
        let m = self.doc.manuscript_char_range();
        let s = self.doc.scraps_char_range().unwrap_or(m.clone());
        let above_end = if s.start > m.end { m.end } else { s.end };
        byte == self.doc.char_to_byte(above_end)
    }

    /// Caret at the START of the boundary's own empty line. Forward-delete
    /// here would eat the separator's newline and merge the seam into the
    /// pile's first block — the boundary index stays pinned, so a block
    /// silently changes regions with no visible change to the text. Wave-1
    /// review, correctness/high: the separator's newline is removable only
    /// by the park machinery, like the other two edges.
    pub(super) fn at_separator_start(&self, byte: usize) -> bool {
        match self.doc.boundary() {
            Some((_, b)) => byte == self.doc.rope().line_to_byte(b),
            None => false,
        }
    }
}

/// The graveyard data a frame needs, captured while the `editor` borrow is live
/// (before it ends at the per-block reuse take), then shaped after the loop.
pub(super) struct GraveEntryView {
    pub(super) id: u64,
    pub(super) text: String,
    pub(super) origin_quote: String,
    pub(super) cut_unix: i64,
    pub(super) words: u32,
    /// Rendered full (whisper + full text): the newest, or one the writer
    /// expanded.
    pub(super) full: bool,
    /// Which side of the seam the text was cut from — the whisper's honest
    /// "from scraps" (graveyard-interplay 2).
    pub(super) region: strop_core::document::GraveRegion,
    /// Whether the cut was a whole paragraph block (papercuts §B2 — form shows
    /// the contract): whole-block entries stand as paragraph blocks; fragments
    /// wear the anchor-fragment quoted dress, so the entry's shape predicts its
    /// return behaviour.
    pub(super) whole_blocks: bool,
}

pub(super) const GRAVE_SECTION_GAP: f32 = 44.; // breathing room after the last prose block
pub(super) const GRAVE_HEADER_H: f32 = 26.;
pub(super) const GRAVE_WHISPER_H: f32 = 20.;
pub(super) const GRAVE_BODY_SIZE: f32 = 15.;
pub(super) const GRAVE_BODY_LH: f32 = 22.;
pub(super) const GRAVE_BODY_INDENT: f32 = 14.; // room for the 3px stale left-rule
pub(super) const GRAVE_RECEDED_H: f32 = 24.;
pub(super) const GRAVE_ENTRY_GAP: f32 = 16.;

/// Shape one graveyard segment (a piece of a whisper/header/receded row).
pub(super) fn grave_seg(
    window: &mut Window,
    text: impl Into<String>,
    size: f32,
    color: u32,
    family: &'static str,
    italic: bool,
    underline: bool,
) -> gpui::ShapedLine {
    let text: String = text.into();
    let mut font = gpui::font(family);
    if italic {
        font.style = FontStyle::Italic;
    }
    let hsla: gpui::Hsla = rgb(color).into();
    let run = TextRun {
        len: text.len(),
        font,
        color: hsla,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            color: Some(hsla),
            thickness: px(1.),
            wavy: false,
        }),
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(SharedString::from(text), px(size), &[run], None)
}

/// Build the graveyard tail section's pre-shaped rows (Bug B, asides.md §3):
/// a "Graveyard · N" header, then entries newest-first — the newest (or an
/// expanded one) in full (whisper + verbs + the full cut text, dimmed, ruled),
/// older ones receded to a single clickable line. Returns the rows and the
/// section's bottom (the new content height). `entries` is already newest-first.
pub(super) fn shape_grave_section(
    window: &mut Window,
    entries: &[GraveEntryView],
    wrap_width: Pixels,
    start_top: Pixels,
) -> (Vec<GraveLine>, Pixels) {
    let mut lines = Vec::new();
    if entries.is_empty() {
        return (lines, start_top);
    }
    let mut top = start_top;

    // Section header (the mockup's .gyhead): a bare 11px muted "Graveyard"
    // label — the 3px STALE slab after it is drawn in paint. Subordinate to
    // the seam row by size and ink (P11: one anchor per surface); the count
    // lives on the footer chip, which hides exactly while this is on screen.
    let header = grave_seg(window, "Graveyard", 11., MUTED_COLOR, "PT Sans", false, false);
    lines.push(GraveLine {
        segments: vec![(px(0.), header)],
        body: None,
        top,
        height: px(GRAVE_HEADER_H),
        line_height: px(GRAVE_HEADER_H),
        left_rule: false,
        header: true,
        hits: Vec::new(),
    });
    top += px(GRAVE_HEADER_H) + px(10.);

    for e in entries {
        // The whisper speaks the strip's own date grammar ("Today",
        // "Fri 19 Jun") — one calendar voice per app (P8), never the machine's
        // ISO stamp. STROP_TEST_STILL keeps the frozen form for byte-compares.
        let date = if test_still() {
            format_unix(e.cut_unix)
        } else {
            strip::date_label(e.cut_unix, strop_core::journal::now_ms() / 1000)
        };
        if e.full {
            // The whisper row: prefix + optional italic origin quote + verbs.
            let mut segments: Vec<(Pixels, gpui::ShapedLine)> = Vec::new();
            let mut hits: Vec<(Bounds<Pixels>, GraveAction)> = Vec::new();
            let mut x = px(0.);
            let mut push =
                |window: &mut Window, text: String, italic: bool, action: Option<GraveAction>| {
                    // Verbs wear the one whisper dress (A5): muted ink; the
                    // dotted underline is painted from the hit rects.
                    let shaped =
                        grave_seg(window, text, 11., MUTED_COLOR, "PT Sans", italic, false);
                    let w = shaped.width();
                    if let Some(a) = action {
                        hits.push((
                            Bounds::new(point(x, top), size(w, px(GRAVE_WHISPER_H))),
                            a,
                        ));
                    }
                    segments.push((x, shaped));
                    x += w;
                };
            // A scrap-origin entry whispers its region as a frozen past-tense
            // fact (graveyard-interplay 2/6): "from scraps", never a live link.
            let from_scraps =
                e.region == strop_core::document::GraveRegion::Scraps;
            if e.origin_quote.is_empty() {
                let prefix = if from_scraps { "cut from scraps" } else { "cut" };
                push(window, format!("{prefix} · {date} · "), false, None);
            } else {
                let prefix = if from_scraps {
                    "cut from scraps, after "
                } else {
                    "cut from after "
                };
                push(window, prefix.to_string(), false, None);
                push(window, format!("\u{201C}\u{2026}{}\u{201D}", e.origin_quote), true, None);
                push(window, format!(" · {date} · "), false, None);
            }
            push(window, "show origin".to_string(), false, Some(GraveAction::ShowOrigin(e.id)));
            push(window, " · ".to_string(), false, None);
            push(window, "put back".to_string(), false, Some(GraveAction::PutBack(e.id)));
            push(window, " · ".to_string(), false, None);
            push(window, "delete".to_string(), false, Some(GraveAction::Delete(e.id)));
            lines.push(GraveLine {
                segments,
                body: None,
                top,
                height: px(GRAVE_WHISPER_H),
                line_height: px(GRAVE_WHISPER_H),
                left_rule: false,
                header: false,
                hits,
            });
            top += px(GRAVE_WHISPER_H);

            // The full cut text, dimmed, ruled — one wrapped row per source
            // paragraph, no character cap (P1: the record is verbatim). Form
            // shows the contract (§B2): a whole-block entry stands as paragraph
            // block(s); a FRAGMENT wears the anchor-fragment quoted dress —
            // italic, curly-quoted — the one grammar for "a piece of your text,
            // quoted" (P8), so the shape predicts the return behaviour.
            let fragment = !e.whole_blocks;
            let mut body_font = gpui::font("PT Serif");
            if fragment {
                body_font.style = FontStyle::Italic;
            }
            let body_run = TextRun {
                len: 0,
                font: body_font,
                color: rgb(MUTED_COLOR).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // A whole-block entry borrows its text straight through; only the
            // fragment dress (the quoted-ellipsis wrapper) allocates (V16c).
            let body_text: std::borrow::Cow<str> = if fragment {
                format!("\u{201C}\u{2026}{}\u{201D}", e.text).into()
            } else {
                std::borrow::Cow::Borrowed(e.text.as_str())
            };
            for para in strop_core::lines::split(&body_text) {
                let run = TextRun { len: para.len(), ..body_run.clone() };
                let wrapped = window
                    .text_system()
                    .shape_text(
                        SharedString::from(para.to_owned()),
                        px(GRAVE_BODY_SIZE),
                        &[run],
                        Some(wrap_width - px(GRAVE_BODY_INDENT)),
                        None,
                    )
                    .expect("shape_text failed")
                    .into_iter()
                    .next()
                    .expect("shape_text returned no lines");
                let h = wrapped.size(px(GRAVE_BODY_LH)).height;
                lines.push(GraveLine {
                    segments: Vec::new(),
                    body: Some((px(GRAVE_BODY_INDENT), wrapped)),
                    top,
                    height: h,
                    line_height: px(GRAVE_BODY_LH),
                    left_rule: true,
                    header: false,
                    hits: Vec::new(),
                });
                top += h;
            }
            top += px(GRAVE_ENTRY_GAP);
        } else {
            // Receded: one clickable line, click expands in place.
            let first: String = e.text.split_whitespace().take(7).collect::<Vec<_>>().join(" ");
            let quote = if e.origin_quote.is_empty() {
                String::new()
            } else {
                format!(" · cut from after \u{201C}\u{2026}{}\u{201D}", e.origin_quote)
            };
            let line = format!("{first}{quote} · {date} · {} words", e.words);
            let shaped = grave_seg(window, line, 12., MUTED_COLOR, "PT Sans", false, false);
            let w = shaped.width();
            lines.push(GraveLine {
                segments: vec![(px(GRAVE_BODY_INDENT), shaped)],
                body: None,
                top,
                height: px(GRAVE_RECEDED_H),
                line_height: px(GRAVE_RECEDED_H),
                left_rule: true,
                header: false,
                hits: vec![(
                    Bounds::new(point(px(0.), top), size(w + px(GRAVE_BODY_INDENT), px(GRAVE_RECEDED_H))),
                    GraveAction::Expand(e.id),
                )],
            });
            top += px(GRAVE_RECEDED_H);
        }
    }
    (lines, top)
}

impl Editor {
    /// Is the Scraps region — `[seam_top, grave_header_top)` — intersecting
    /// the viewport? The Scraps chip's two-sided hide gate (surfaces-attention
    /// 1): a writer deep in a long record, pile entirely ABOVE the viewport,
    /// still gets her one-tap way back. Reads the last painted frame (the
    /// shipped one-frame-lag idiom, like `grave_tail_on_screen`).
    pub(super) fn scraps_region_on_screen(&self) -> bool {
        self.last_frame.as_ref().is_some_and(|f| {
            f.seam_top.is_some_and(|top| {
                let end = f.grave_section_top.unwrap_or(f.content_height);
                top - f.scroll_top < f.viewport_height && end - f.scroll_top > px(0.)
            })
        })
    }
}
