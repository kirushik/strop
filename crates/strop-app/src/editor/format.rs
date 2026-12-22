//! Inline marks, block kinds, links, footnotes, and the selection's tools.

use super::*;

/// The tools that rise beside a settled selection.
pub(super) struct Flanks {
    /// The raised flank's own keyboard focus (A1, the ctrl-. deliberate path):
    /// focus lands here so arrows navigate cells and Enter fires. Passive raise
    /// never touches it — it claims no focus and reroutes no keystroke.
    pub(super) focus_handle: FocusHandle,
    /// Is focus currently INSIDE the flank (ctrl-. entered)? Drives the cell
    /// focus ring and the on-key navigation; Escape (`exit_flank`) clears it.
    pub(super) focused: bool,
    /// The focused cell index within the flank grid's flat cell order
    /// (`flank_cells`) while `flanks.focused`.
    pub(super) focus_cell: usize,
    /// LAW 1 (papercuts-2026-07 §1): flank visibility is a DERIVED predicate
    /// (`flanks_visible`), never a mouse-up-only flag. These three facts feed it:
    ///
    /// `flanks.risen` — the settle latch: true once a non-empty selection has sat
    /// still for one `FLANK_SETTLE_MS` beat (`arm_flank_settle`). Sticky: it
    /// gates only the FIRST rise, so once up the flanks track growth without
    /// re-gating; it drops only when the selection collapses to empty.
    pub(super) risen: bool,
    /// The LATCH: set by focus-/text-moving verbs (annotate, aside, exile) and by
    /// Escape/collapse; cleared ONLY when the selection genuinely CHANGES (an
    /// unchanged restored selection keeps it — no post-commit re-offer). Style
    /// toggles never set it, so the flanks stay up over a styled selection.
    pub(super) latched: bool,
    /// The pending settle beat: `Some(t)` while a fresh non-empty selection is
    /// waiting out its 250 ms. Only the timer whose captured `t` still matches
    /// flips `flanks.risen`, so a later extension's beat supersedes a stale one.
    pub(super) settle: Option<Instant>,
    /// The selection range last seen by the flank logic — the change detector for
    /// the latch (a restore to the identical range is not a change).
    pub(super) sel: Range<usize>,
}

impl Flanks {
    pub(super) fn new(cx: &mut Context<Editor>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            focused: false,
            focus_cell: 0,
            risen: false,
            latched: false,
            settle: None,
            sel: 0..0,
        }
    }
}

/// LAW 1 (papercuts-2026-07 §1): the flanks rise one settle beat — 250 ms since
/// the last selection extension — after a non-empty selection settles. One
/// constant for mouse and keyboard alike (no dialect the hand must learn); it
/// gates only the FIRST rise, and once risen the flanks track growth without
/// lowering (no strobing).
pub(super) const FLANK_SETTLE_MS: u64 = 250;

/// The gutter-float grid's fixed width (docs/impl/03-flanks.md §0.1): wide
/// enough for two toggle columns AND the three-wide heading block row. The
/// gutter-fit threshold keys off it (finding 90 — recomputed for the 2-column
/// grid, wider than the old 1×N stack), so a window whose left gutter can't hold
/// it falls back to the formatting-only horizontal popover instead.
pub(super) const FLANK_GRID_W: f32 = 100.;
/// Estimated grid height (six rows + two seams), to keep the float on-screen.
pub(super) const FLANK_GRID_H: f32 = 210.;

/// A right-flank verb (docs/impl/03-flanks.md §0.2). Carried by value into the
/// row's click listener so the four rows share one dispatch, each routing to an
/// existing path — note composer, the P2 aside/graveyard verbs, the scoped ask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SelVerb {
    Note,
    Aside,
    /// The pile's retrieval verb (below the seam only): the text lands at
    /// the latch's home position, arriving SELECTED (08 §2).
    MoveToManuscript,
    Graveyard,
    Ask,
}

/// The LEFT (formatting) flank's form (docs/impl/03-flanks.md §1, review H21).
/// It always rises for a live selection — only its shape narrows: the closed-set
/// grid in a real gutter, the formatting-only horizontal popover where the
/// window is too narrow to float one (the verbs stay palette-reachable there).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FlankLeft {
    /// Suppressed — a history surface is up (the past is read-only, review H22).
    None,
    /// The closed-set grid, floating in the left gutter (the resting form).
    Grid,
    /// The formatting-only horizontal popover above the line (narrow fallback).
    Horizontal,
}

/// LAW 1 (papercuts-2026-07 §1) as a pure predicate: the flanks are visible iff
/// a settled non-empty selection exists, the prose owns keyboard focus (no
/// transient field is open), and the offer is not latched — never mid-drag.
/// Pure over booleans so the state transitions test without a live frame.
pub(super) fn flanks_visible_pred(
    sel_empty: bool,
    is_selecting: bool,
    risen: bool,
    latched: bool,
    field_open: bool,
) -> bool {
    !sel_empty && !is_selecting && risen && !latched && !field_open
}

/// Which flanks rise, as one decision (docs/impl/03-flanks.md §1-2). Both are a
/// consequence of chirality: tools left, the conversation right (asides.md §4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct FlankGate {
    pub(super) left: FlankLeft,
    /// The right verb menu. Manuscript-only, needs a live lane, no history —
    /// see `flank_gate`.
    pub(super) right: bool,
}

/// The single gating predicate (docs/impl/03-flanks.md §1-2, reviews H21/H22/B8,
/// findings 57/91/108). Pure over booleans so the test sweeps every
/// region × history × width case without a live frame.
pub(super) fn flank_gate(history_up: bool, spanning: bool, lane_available: bool, gutter_ok: bool) -> FlankGate {
    if history_up {
        // A history surface claims the right side AND the past is not editable —
        // neither flank may offer live mutation over a read-only state (H22).
        return FlankGate {
            left: FlankLeft::None,
            right: false,
        };
    }
    FlankGate {
        // The formatting flank always rises; only its FORM narrows.
        left: if gutter_ok { FlankLeft::Grid } else { FlankLeft::Horizontal },
        // The verb menu needs the right lane to occlude into (B8) and rises
        // on BOTH sides of the seam now — below it the flank swaps Set aside
        // for "Move to the manuscript" (08 §2) — but never on a
        // seam-SPANNING selection (region verbs are single-region;
        // seam-mechanics 1). Its fallback keys on the LANE's own fit
        // (`margin_fits`), never the left gutter (finding 57): there is a
        // width band where the gutter is gone but the lane remains, and
        // vice versa.
        right: lane_available && !spanning,
    }
}

/// The per-frame flank geometry + gating, computed once (`flank_layout`) so the
/// left popover, the right menu, and the rig dump all agree on presence and y.
/// The two y bases differ ON PURPOSE (review finding 89): `left_top` co-registers
/// with the prose column (CSD-corrected content space), `right_top` co-registers
/// with the margin CARDS (raw frame y, no inset) — sharing one would drift the
/// menu a gutter (22px) off the cards it means to occlude on floating windows.
pub(super) struct FlankLayout {
    pub(super) gate: FlankGate,
    /// Content-space top of the selection's first visual line — the LEFT flank.
    pub(super) left_top: f32,
    /// LANE-space top (raw frame y) — the RIGHT menu, co-registered with cards.
    pub(super) right_top: f32,
    pub(super) line_h: f32,
    /// Caret x within its line (for centring the horizontal fallback).
    pub(super) x: f32,
    /// The prose column's left edge, content space.
    pub(super) col_left: f32,
    /// Width the flanks live in (viewport minus CSD gutters) and its height.
    pub(super) vw: f32,
    pub(super) vh: f32,
    /// The note lane's left edge, content space (the right menu pins here).
    pub(super) lane_left: f32,
    /// The selection rests entirely BELOW the seam: the verb menu swaps
    /// Set aside for "Move to the manuscript" (08 §2).
    pub(super) pile_selection: bool,
}

impl Editor {
    /// Insert a footnote: a ref atom at the cursor (after a selection, which
    /// stays), a def block at the end,
    /// cursor lands in the def. (Two transactions; two undos remove it.)
    pub(super) fn insert_footnote(&mut self, _: &InsertFootnote, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        // Fresh internal label, Pandoc-style: never reused (counting defs
        // collides after a deletion). The PAINTED number derives from ref
        // order at paint time; the stored id is identity only.
        let n = self
            .doc
            .blocks()
            .kinds()
            .iter()
            .filter_map(|k| match k {
                BlockKind::FootnoteDef { id } => id.parse::<u64>().ok(),
                _ => None,
            })
            .chain(self.doc.spans().spans().iter().filter_map(|s| match &s.attr {
                InlineAttr::FootnoteRef(id) => id.parse::<u64>().ok(),
                _ => None,
            }))
            .max()
            .unwrap_or(0)
            + 1;
        let id = n.to_string();
        // After the selection, never over it: a footnote is ABOUT the words
        // the writer selected.
        let at = self.selected_range.end;
        self.doc.edit_bytes(at..at, &id);
        let char_range = {
            let rope = self.doc.rope();
            rope.byte_to_char(at)..rope.byte_to_char(at + id.len())
        };
        self.doc
            .format_in_current_tx(char_range.clone(), InlineAttr::FootnoteRef(id.clone()), true);
        // The definition closes the region its ref stands in. With a Scraps
        // pile the document's end is the pile's, and the pile is not
        // exported: a definition filed there leaves the piece without it.
        let in_piece = self.doc.region_of_char(char_range.start)
            == strop_core::document::Region::Manuscript;
        let end = if in_piece {
            self.doc.char_to_byte(self.doc.manuscript_char_range().end)
        } else {
            self.doc.len_bytes()
        };
        self.doc.edit_bytes(end..end, "\n");
        let def_start = end + 1;
        let def_block = self.doc.block_of_byte(def_start);
        self.doc
            .set_block_kind_in_current_tx(def_block, BlockKind::FootnoteDef { id });
        self.selected_range = def_start..def_start;
        self.selection_reversed = false;
        self.cursor_affinity_down = false;
        self.goal_x = None;
        self.caret_attrs.clear();
        self.sync_mutations();
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// Would text typed at the caret inherit `attr` from the existing spans?
    /// Mirrors `SpanSet::apply_op` insertion rules: strictly inside any
    /// span, or at the right edge of an expanding one.
    pub(super) fn caret_inherits(&self, attr: &InlineAttr) -> bool {
        let pos = self
            .doc
            .rope()
            .byte_to_char(self.selected_range.start);
        self.doc.spans().spans().iter().any(|s| {
            s.attr == *attr
                && (s.range.start < pos && pos < s.range.end
                    || s.range.end == pos && s.attr.expands())
        })
    }

    /// Is `attr` active at the current selection/caret (for toggle logic
    /// and toolbar state)?
    pub(super) fn attr_active(&self, attr: &InlineAttr) -> bool {
        if self.selected_range.is_empty() {
            if let Some((_, on)) = self.caret_attrs.iter().find(|(a, _)| a == attr) {
                return *on;
            }
            self.caret_inherits(attr)
        } else {
            let rope = self.doc.rope();
            let range = rope.byte_to_char(self.selected_range.start)
                ..rope.byte_to_char(self.selected_range.end);
            self.doc.spans().covers(range, attr)
        }
    }

    /// Toggle an inline attribute: over a selection, fully-covered removes
    /// and anything less applies; at a bare caret, sets a sticky attr for
    /// the next typed text (the universal rich-editor convention).
    pub(super) fn toggle_span(&mut self, attr: InlineAttr, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        if self.selected_range.is_empty() {
            let target = !self.attr_active(&attr);
            self.caret_attrs.retain(|(a, _)| a != &attr);
            self.caret_attrs.push((attr, target));
            cx.notify();
            return;
        }
        let rope = self.doc.rope();
        let range =
            rope.byte_to_char(self.selected_range.start)..rope.byte_to_char(self.selected_range.end);
        self.doc.toggle_format(range, attr);
        self.mark_dirty();
        cx.notify();
    }

    /// Open the left flank's link argument-field (docs/impl/03-flanks.md §0.1).
    /// CAPTURES the selection's CHAR range now and applies to THAT on commit —
    /// never a re-read of `selected_range`, which could drift (Link doesn't
    /// expand under the caret). Pre-filled from the current target so editing a
    /// link shows it. The rename-input idiom: Enter commits, Esc cancels, a
    /// click-away blur commits (`commit_field_on_blur`).
    pub(super) fn open_link_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        if self.history_view.is_some() || self.selected_range.is_empty() {
            return;
        }
        let rope = self.doc.rope();
        let range = rope.byte_to_char(self.selected_range.start)
            ..rope.byte_to_char(self.selected_range.end);
        let seed = self.doc.link_over(range.clone()).unwrap_or_default();
        let input = cx.new(|cx| TextField::single(cx, seed));
        cx.subscribe_in(
            &input,
            window,
            move |editor, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Commit(url) => editor.commit_link(url.clone(), window, cx),
                TextFieldEvent::Cancel => editor.cancel_link(window, cx),
            },
        )
        .detach();
        // Blur commits (e.g. the palette steals focus): `still` re-checks the
        // field is the one open, so a stale handle never double-commits.
        self.commit_field_on_blur(&input, window, cx, |e| {
            e.link_input.as_ref().map(|(_, f)| f.clone())
        });
        if self.flanks.focused {
            self.exit_flank(window, cx);
        }
        let handle = input.read(cx).focus_handle.clone();
        window.focus(&handle, cx);
        self.link_input = Some((range, input));
        cx.notify();
    }

    /// Commit the link over its CAPTURED range: a non-empty URL sets it, an empty
    /// one removes it (spec §0.1). Focus returns to the document; the flank stays
    /// up so the writer can apply another mark.
    pub(super) fn commit_link(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((range, _)) = self.link_input.take() else {
            return;
        };
        let url = url.trim().to_owned();
        self.doc
            .set_link(range, if url.is_empty() { None } else { Some(url) });
        self.mark_dirty();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Esc from the link field cancels just the argument and returns to the flank
    /// (the two-level Esc, finding 59) — the selection and popover stay.
    pub(super) fn cancel_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.link_input = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Take BOTH flanks down by LATCHING (LAW 1; review H20): a focus-/text-
    /// moving verb (annotate, aside, exile) leaves the selection standing but the
    /// offer withdrawn, so only one pinned object sits at the selection's y and
    /// the predicate can never re-raise the flanks over the composer a settle
    /// beat later. The latch clears itself the moment the selection changes; an
    /// unchanged restored selection keeps it (no post-commit re-offer, P2). Also
    /// drops a half-typed link argument.
    pub(super) fn dismiss_flanks(&mut self, cx: &mut Context<Self>) {
        self.flanks.latched = true;
        self.link_input = None;
        cx.notify();
    }

    /// LAW 1 (papercuts-2026-07 §1) — flank visibility as a per-frame derived
    /// predicate: visible iff a settled non-empty selection exists, the prose
    /// owns keyboard focus (no transient field open), and the offer is not
    /// latched. The mouse-drag and off-screen/history/cold-read conjuncts live
    /// in `flank_layout` (they also need the frame geometry); this is the core
    /// LAW that the render path, the debug dump, and the rig all read.
    pub(super) fn flanks_visible(&self) -> bool {
        flanks_visible_pred(
            self.selected_range.is_empty(),
            self.is_selecting,
            self.flanks.risen,
            self.flanks.latched,
            self.transient_field_open(),
        )
    }

    /// Is a transient single-line/composer field open? Its presence means the
    /// prose no longer owns keyboard focus, so the flanks yield to it (LAW 1's
    /// no-transient-field conjunct — the C2 composer-occlusion fix). The link
    /// argument-field is EXCLUDED: it is the flank's own inner surface, and while
    /// it is up `render_selection_popover` paints it in the flank's place.
    pub(super) fn transient_field_open(&self) -> bool {
        self.focus.composing_id().is_some()
            || self.doc_rename_input.is_some()
            || self.goal_input.is_some()
            || self.rename_input.is_some()
            || self.alt_input.is_some()
            || self.omni.replace_input.is_some()
            || self.omni.input.is_some()
    }

    /// Arm the settle beat (LAW 1): after `FLANK_SETTLE_MS` of no further
    /// extension, a still-live, no-longer-dragging selection raises the flanks.
    /// The captured instant guards against a stale timer firing after a newer
    /// extension re-armed the beat.
    pub(super) fn arm_flank_settle(&mut self, cx: &mut Context<Self>) {
        let at = Instant::now();
        self.flanks.settle = Some(at);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(FLANK_SETTLE_MS))
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                if editor.flanks.settle == Some(at)
                    && !editor.selected_range.is_empty()
                    && !editor.is_selecting
                {
                    editor.flanks.risen = true;
                    editor.flanks.settle = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// ctrl-.: the deliberate keyboard summon (LAW 1 / A1 — the ARIA-toolbar
    /// requirement, no capability reachable by only one modality). Unlike the
    /// passive settle-gated raise, this forces the flanks up NOW (past the beat
    /// and any latch) and moves focus INTO the flank, where arrows navigate cells
    /// and Enter fires; Escape (`exit_flank`) returns to the prose caret.
    pub(super) fn toggle_popover(&mut self, _: &TogglePopover, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        self.flanks.latched = false;
        self.flanks.risen = true;
        self.flanks.settle = None;
        self.flanks.sel = self.selected_range.clone();
        // Only ENTER the flank when the grid form actually paints in a real
        // gutter (finding 2). The horizontal fallback is formatting-only display
        // with no cell navigation, and the link field owns the flank when open —
        // focusing `flanks.focus_handle` in either case would strand the keyboard
        // on an unpainted target. Where there's no grid, raise the flank as pure
        // display and keep prose focus.
        let grid = self.link_input.is_none()
            && self
                .flank_layout(window)
                .is_some_and(|l| l.gate.left == FlankLeft::Grid);
        if grid {
            self.enter_flank(window, cx);
        } else {
            cx.notify();
        }
    }

    /// Move keyboard focus into the raised flank (the ctrl-. deliberate path).
    /// The saved caret is the selection's own live range, restored by
    /// `exit_flank`. Passive raise never calls this — it claims no focus.
    pub(super) fn enter_flank(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flanks.focus_cell = 0;
        self.flanks.focused = true;
        window.focus(&self.flanks.focus_handle, cx);
        cx.notify();
    }

    /// Return focus to the prose at the live selection (Escape from a focused
    /// flank). The selection was never disturbed, so the caret lands where it
    /// left off.
    pub(super) fn exit_flank(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flanks.focused = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Toggle a block kind over the selected block range, one transaction.
    /// Formatting spans the seam (the writer's hands, seam-mechanics 10) —
    /// but kinds NEVER stamp the seam line itself: it renders as the seam
    /// regardless, and a kinded seam was the "tiny grey heading" bug.
    pub(super) fn toggle_block(&mut self, kind: BlockKind, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let seam = self.doc.boundary().map(|(_, b)| b);
        let start_block = self.doc.block_of_byte(self.selected_range.start);
        let end_block = self.doc.block_of_byte(self.selected_range.end);
        // §2: the picture changes only by whole-block verbs, and a format
        // verb is not one of them — stamping over BlockKind::Image drops
        // src/alt and the pixels with them. Anchored ON the furniture
        // (caret in the caption, or the picture selected — ImageSel parks
        // the caret at the caption start), the verb refuses whole; the
        // selection decays without harm (§4's plain decay, nothing moves).
        if self.doc.blocks().kind(start_block).is_furniture() {
            if self.image_sel.is_some() {
                self.decay_image_sel();
                cx.notify();
            }
            return;
        }
        let target = if *self.doc.blocks().kind(start_block) == kind {
            BlockKind::Paragraph
        } else {
            kind
        };
        if Some(start_block) != seam {
            self.doc.set_block_kind(start_block, target.clone());
        } else {
            // Open the transaction the loop below rides even when the first
            // block is the seam (skipped).
            self.doc.set_block_kind(start_block, BlockKind::Paragraph);
        }
        for block in start_block + 1..=end_block {
            // A range that merely CROSSES furniture skips it — the same
            // lane the seam line rides (§2: the wall law holds inside a
            // sweep too).
            if Some(block) == seam || self.doc.blocks().kind(block).is_furniture() {
                continue;
            }
            self.doc.set_block_kind_in_current_tx(block, target.clone());
        }
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    pub(super) fn heading1(&mut self, _: &Heading1, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_block(BlockKind::Heading(1), cx);
    }

    pub(super) fn heading2(&mut self, _: &Heading2, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_block(BlockKind::Heading(2), cx);
    }

    pub(super) fn heading3(&mut self, _: &Heading3, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_block(BlockKind::Heading(3), cx);
    }

    pub(super) fn toggle_quote_block(&mut self, _: &ToggleQuoteBlock, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_block(BlockKind::Blockquote, cx);
    }

    pub(super) fn toggle_code_block(&mut self, _: &ToggleCodeBlock, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_block(BlockKind::CodeBlock { info: String::new() }, cx);
    }

    pub(super) fn toggle_bullet_list(&mut self, _: &ToggleBulletList, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_block(BlockKind::ListItem { ordered: false, depth: 0 }, cx);
    }

    pub(super) fn toggle_ordered_list(
        &mut self,
        _: &ToggleOrderedList,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_block(BlockKind::ListItem { ordered: true, depth: 0 }, cx);
    }

    pub(super) fn toggle_strong(&mut self, _: &ToggleStrong, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_span(InlineAttr::Strong, cx);
    }

    pub(super) fn toggle_emphasis(&mut self, _: &ToggleEmphasis, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_span(InlineAttr::Emphasis, cx);
    }

    pub(super) fn toggle_underline(&mut self, _: &ToggleUnderline, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_span(InlineAttr::Underline, cx);
    }

    pub(super) fn toggle_strikethrough(
        &mut self,
        _: &ToggleStrikethrough,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_span(InlineAttr::Strikethrough, cx);
    }

    pub(super) fn toggle_highlight(&mut self, _: &ToggleHighlight, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_span(InlineAttr::Highlight, cx);
    }

    pub(super) fn toggle_code(&mut self, _: &ToggleCode, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_span(InlineAttr::Code, cx);
    }

    /// A mark button for the selection popover. The label demonstrates its
    /// own mark — B is bold, I italic, S struck, {} mono, == a highlit chip
    /// (H3) — so the toolbar teaches what it does without words.
    pub(super) fn format_button(
        &self,
        label: &'static str,
        attr: InlineAttr,
        tip_label: &'static str,
        chord: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.attr_active(&attr);
        let label_el = match &attr {
            InlineAttr::Strong => div()
                .font_weight(FontWeight::BOLD)
                .child(label)
                .into_any_element(),
            InlineAttr::Emphasis => div().italic().child(label).into_any_element(),
            InlineAttr::Strikethrough => div().line_through().child(label).into_any_element(),
            InlineAttr::Code => div()
                .font_family(CODE_FONT)
                .text_size(px(12.))
                .child(label)
                .into_any_element(),
            // HIGHLIGHT_COLOR carries an alpha byte (it's an rgba constant);
            // rgb() would drop it and render pink. Match how the document
            // paints a highlight: translucent amber over the surface.
            InlineAttr::Highlight => div()
                .bg(rgba(HIGHLIGHT_COLOR))
                .px(px(3.))
                .rounded(px(3.))
                .text_color(rgb(TEXT_COLOR))
                .child(label)
                .into_any_element(),
            _ => div().child(label).into_any_element(),
        };
        div()
            .id(label)
            .px(px(7.))
            .py(px(2.))
            .rounded(px(5.))
            .cursor(CursorStyle::PointingHand)
            .text_color(if active {
                rgb(TEXT_COLOR)
            } else {
                rgb(MUTED_COLOR)
            })
            .when(active, |d| d.bg(rgba(0x1A1A1812u32)))
            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
            .tooltip(tip(tip_label, chord))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    editor.toggle_span(attr.clone(), cx);
                }),
            )
            .child(label_el)
    }

    pub(super) fn heading_button(
        &self,
        label: &'static str,
        level: u8,
        tip_label: &'static str,
        chord: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let kind = self.doc.blocks().kind(self.doc.block_of_byte(self.selected_range.start));
        let active = matches!(kind, BlockKind::Heading(l) if *l == level);
        div()
            .id(label)
            .px(px(7.))
            .py(px(2.))
            .rounded(px(5.))
            .cursor(CursorStyle::PointingHand)
            .text_color(if active {
                rgb(TEXT_COLOR)
            } else {
                rgb(MUTED_COLOR)
            })
            .when(active, |d| d.bg(rgba(0x1A1A1812u32)))
            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
            .tooltip(tip(tip_label, chord))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    editor.toggle_block(BlockKind::Heading(level), cx);
                }),
            )
            .child(label)
    }

    /// The footnote button (H3): a hand-drawn superior "1" (the literal ¹
    /// U+00B9 isn't guaranteed in PT, and a fallback-font glyph is the
    /// corruption class we fixed). Inserts a footnote at the caret.
    pub(super) fn footnote_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("fn-mark")
            .px(px(7.))
            .py(px(2.))
            .rounded(px(5.))
            .cursor(CursorStyle::PointingHand)
            .text_color(rgb(MUTED_COLOR))
            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
            .tooltip(tip("Footnote", Some("ctrl-alt-f")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    editor.insert_footnote(&InsertFootnote, window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .h(px(14.))
                    .child(div().text_size(px(9.)).child("1")),
            )
    }

    /// The link cell (docs/impl/03-flanks.md §0.1): the second argument-taker.
    /// The mark is the icon plate's chain in LINK_COLOR (blue = link, per the
    /// color language) — the universal form, replacing the bare underline bar
    /// whose meaning nothing taught. Clicking opens the URL argument-field
    /// (`open_link_input`) rather than toggling — a link needs a target — and
    /// the cell lights when the selection already carries one.
    pub(super) fn link_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = if self.selected_range.is_empty() {
            false
        } else {
            let rope = self.doc.rope();
            let range = rope.byte_to_char(self.selected_range.start)
                ..rope.byte_to_char(self.selected_range.end);
            self.doc.link_over(range).is_some()
        };
        div()
            .id("link-mark")
            .px(px(7.))
            .py(px(2.))
            .rounded(px(5.))
            .cursor(CursorStyle::PointingHand)
            .when(active, |d| d.bg(rgba(0x1A1A1812u32)))
            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
            .tooltip(tip("Link", None))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    editor.open_link_input(window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(14.))
                    .child(icon(icons::LINK, 13., LINK_COLOR)),
            )
    }

    /// The FLATTENED formatting set for the narrow horizontal fallback (review
    /// H21): the whole closed grid on one row — inline marks, the two
    /// argument-takers (link, footnote), the heading ladder — grouped by
    /// dividers. The VERBS never join it; they stay palette-reachable. This is
    /// formatting only, so a window too narrow to float a grid still formats.
    pub(super) fn format_tools(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(1.))
            .child(self.format_button("B", InlineAttr::Strong, "Bold", Some("ctrl-b"), cx))
            .child(self.format_button("I", InlineAttr::Emphasis, "Italic", Some("ctrl-i"), cx))
            .child(self.format_button("U", InlineAttr::Underline, "Underline", Some("ctrl-u"), cx))
            .child(self.format_button(
                "S",
                InlineAttr::Strikethrough,
                "Strikethrough",
                Some("ctrl-shift-x"),
                cx,
            ))
            .child(self.format_button(
                "==",
                InlineAttr::Highlight,
                "Highlight",
                Some("ctrl-shift-h"),
                cx,
            ))
            .child(self.format_button("{}", InlineAttr::Code, "Code", Some("ctrl-e"), cx))
            .child(popover_divider())
            // The two argument-takers.
            .child(self.link_button(cx))
            .child(self.footnote_button(cx))
            .child(popover_divider())
            // The heading ladder.
            .child(self.heading_button("H1", 1, "Heading 1", Some("ctrl-1"), cx))
            .child(self.heading_button("H2", 2, "Heading 2", Some("ctrl-2"), cx))
            .child(self.heading_button("H3", 3, "Heading 3", Some("ctrl-3"), cx))
    }

    /// The closed-set GRID for the gutter-float (docs/impl/03-flanks.md §0.1,
    /// asides.md §4: "closed sets pack into grids"). The eight inline attrs in
    /// two columns — six instant toggles, a hairline SEAM, then the two
    /// argument-takers (link, footnote) below it: parallel form reserved for
    /// parallel behaviour (P8). A SECOND seam separates the heading block row.
    /// Two columns halve pointer travel versus the old 1×N stack (Fitts).
    pub(super) fn format_grid(&self, cx: &mut Context<Self>) -> gpui::Div {
        let seam = || div().h(px(1.)).w_full().my(px(3.)).bg(rgb(RULE_COLOR));
        // The keyboard-focused cell (ctrl-. deliberate path): a ring marks it so
        // a surface summoned for the keyboard is operable BY it (A1 / WAI-ARIA).
        let focused = self.flanks.focused.then_some(self.flanks.focus_cell);
        // Fixed cells so the two columns align regardless of glyph width; `ix`
        // gives the cell its place in the flat navigation order (`flank_cells`).
        let cell = move |ix: usize, el: gpui::AnyElement| {
            div()
                .w(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .when(focused == Some(ix), |d| {
                    d.border_1().border_color(rgb(ACTIVE_BORDER))
                })
                .child(el)
        };
        let row = move |ia: usize, a: gpui::AnyElement, ib: usize, b: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(cell(ia, a))
                .child(cell(ib, b))
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .child(row(
                0,
                self.format_button("B", InlineAttr::Strong, "Bold", Some("ctrl-b"), cx)
                    .into_any_element(),
                1,
                self.format_button("I", InlineAttr::Emphasis, "Italic", Some("ctrl-i"), cx)
                    .into_any_element(),
            ))
            .child(row(
                2,
                self.format_button("U", InlineAttr::Underline, "Underline", Some("ctrl-u"), cx)
                    .into_any_element(),
                3,
                self.format_button(
                    "S",
                    InlineAttr::Strikethrough,
                    "Strikethrough",
                    Some("ctrl-shift-x"),
                    cx,
                )
                .into_any_element(),
            ))
            .child(row(
                4,
                self.format_button("==", InlineAttr::Highlight, "Highlight", Some("ctrl-shift-h"), cx)
                    .into_any_element(),
                5,
                self.format_button("{}", InlineAttr::Code, "Code", Some("ctrl-e"), cx)
                    .into_any_element(),
            ))
            .child(seam())
            // The argument-takers, below the first seam.
            .child(row(
                6,
                self.link_button(cx).into_any_element(),
                7,
                self.footnote_button(cx).into_any_element(),
            ))
            .child(seam())
            // The heading block row: the full ladder on one line under the seam.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(cell(
                        8,
                        self.heading_button("H1", 1, "Heading 1", Some("ctrl-1"), cx)
                            .into_any_element(),
                    ))
                    .child(cell(
                        9,
                        self.heading_button("H2", 2, "Heading 2", Some("ctrl-2"), cx)
                            .into_any_element(),
                    ))
                    .child(cell(
                        10,
                        self.heading_button("H3", 3, "Heading 3", Some("ctrl-3"), cx)
                            .into_any_element(),
                    )),
            )
    }

    /// The flat cell order of the format grid (A1 keyboard navigation): the ctrl-.
    /// entry moves `flanks.focus_cell` through these and Enter fires one. Kept in
    /// lockstep with `format_grid`'s indices.
    const FLANK_CELL_COUNT: usize = 11;

    /// Fire the flank cell at `ix` (Enter on the focused cell, or a direct call).
    pub(super) fn fire_flank_cell(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        match ix {
            0 => self.toggle_span(InlineAttr::Strong, cx),
            1 => self.toggle_span(InlineAttr::Emphasis, cx),
            2 => self.toggle_span(InlineAttr::Underline, cx),
            3 => self.toggle_span(InlineAttr::Strikethrough, cx),
            4 => self.toggle_span(InlineAttr::Highlight, cx),
            5 => self.toggle_span(InlineAttr::Code, cx),
            6 => self.open_link_input(window, cx),
            7 => self.insert_footnote(&InsertFootnote, window, cx),
            8 => self.toggle_block(BlockKind::Heading(1), cx),
            9 => self.toggle_block(BlockKind::Heading(2), cx),
            10 => self.toggle_block(BlockKind::Heading(3), cx),
            _ => {}
        }
    }

    /// Handle a keystroke while focus is INSIDE the flank (A1 raise-and-enter).
    /// Returns true if consumed. Arrows/Tab roam the cells, Enter fires the
    /// focused one, Escape returns focus to the prose caret.
    pub(super) fn flank_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let n = Self::FLANK_CELL_COUNT;
        match key {
            "escape" => {
                self.exit_flank(window, cx);
                true
            }
            "enter" => {
                self.fire_flank_cell(self.flanks.focus_cell, window, cx);
                true
            }
            "right" | "down" | "tab" => {
                self.flanks.focus_cell = (self.flanks.focus_cell + 1) % n;
                cx.notify();
                true
            }
            "left" | "up" => {
                self.flanks.focus_cell = (self.flanks.focus_cell + n - 1) % n;
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// The per-frame flank geometry + gating (docs/impl/03-flanks.md §1-2).
    /// `None` when there's no live selection to flank. Computed ONCE so the left
    /// popover, the right menu, and the rig dump all agree on presence and y.
    pub(super) fn flank_layout(&self, window: &Window) -> Option<FlankLayout> {
        // LAW 1 (papercuts-2026-07 §1): visibility is the derived predicate.
        if !self.flanks_visible() {
            return None;
        }
        // The reading room suppresses both flanks (spec §4.4): the page's
        // own word-selection has its own reaction input; the editor's
        // selection stays untouched underneath.
        if self.cold_read.is_some() {
            return None;
        }
        let frame = self.last_frame.as_ref()?;
        let viewport_h = f32::from(window.viewport_size().height);
        // The RAW (lane) y of a byte's visual line — co-registers with the margin
        // CARDS (`margin_cards` uses the bare origin.y + pos.y - scroll_top).
        let anchor_line = |byte: usize, down: bool| -> Option<(usize, f32, f32)> {
            let (pix, ln, x) = frame.cursor_position(byte.min(frame.doc_len()), down)?;
            let p = &frame.paragraphs[pix];
            let top = f32::from(frame.bounds.origin.y) + f32::from(p.top)
                + f32::from(p.line_height) * ln as f32
                - f32::from(frame.scroll_top);
            Some((pix, f32::from(x), top))
        };
        let on_screen =
            |top: f32, lh: f32| top + lh > BAR_HEIGHT && top < viewport_h;
        // Off-screen selections raise NOTHING (LAW 1 geometry): rise beside the
        // VISIBLE end. Prefer the selection's start line; if it scrolled out of
        // view, fall back to the end line; if neither is on screen, don't rise.
        let start_a = anchor_line(self.selected_range.start, false);
        let (par_ix, x, raw_top) = match start_a {
            Some((pix, xx, top))
                if on_screen(top, f32::from(frame.paragraphs[pix].line_height)) =>
            {
                (pix, xx, top)
            }
            _ => {
                let (pix, xx, top) = anchor_line(self.selected_range.end, true)?;
                if !on_screen(top, f32::from(frame.paragraphs[pix].line_height)) {
                    return None;
                }
                (pix, xx, top)
            }
        };
        let par = &frame.paragraphs[par_ix];
        // CSD insets (the old popover math): the `content` surface the flanks are
        // children of is inset by the shadow gutter on each untiled edge
        // (Wayland floating windows; server-decorated platforms and tiled edges
        // inset 0). Content space = window space minus that inset.
        let (l_inset, t_inset, b_inset) = match window.window_decorations() {
            Decorations::Client { tiling } => (
                if tiling.left { 0. } else { CSD_GUTTER },
                if tiling.top { 0. } else { CSD_GUTTER },
                if tiling.bottom { 0. } else { CSD_GUTTER },
            ),
            Decorations::Server => (0., 0., 0.),
        };
        // The LEFT flank subtracts the top inset to co-register with the prose
        // column; the RIGHT menu keeps the raw basis so it lines up with the
        // cards it occludes on floating windows (review finding 89).
        let col_left = f32::from(frame.bounds.origin.x) - l_inset;
        let left_gutter = col_left;
        // A history surface (strip open, the panel, or a parked preview) claims
        // the right side AND freezes a read-only past — suppress both flanks so
        // neither offers live mutation over it (review H22).
        let history_up =
            self.history_view.is_some() || self.strip.open || self.history_preview.is_some();
        // A pile selection (era-aware): the flank swaps Set aside for "Move to
        // the manuscript" below the seam (08 §2). A seam-SPANNING selection
        // gets no right menu (region verbs are never offered on spanning
        // selections) — the left formatting flank still rises for both.
        let sel = self.selected_range.clone();
        let spanning = self.selection_spans_seam(&sel);
        let pile_selection = !spanning && self.doc.boundary().is_some() && {
            let start_ch = self
                .doc
                .rope()
                .byte_to_char(sel.start.min(self.doc.len_bytes()));
            self.doc.region_of_char(start_ch) == strop_core::document::Region::Scraps
        };
        let lane_available = self.margin_fits(window);
        let gutter_ok = left_gutter >= FLANK_GRID_W + 12.;
        Some(FlankLayout {
            gate: flank_gate(history_up, spanning, lane_available, gutter_ok),
            left_top: raw_top - t_inset,
            right_top: raw_top,
            line_h: f32::from(par.line_height),
            x,
            col_left,
            vw: self.content_width(window),
            vh: f32::from(window.viewport_size().height) - t_inset - b_inset,
            lane_left: self.column_right(window) + MARGIN_GAP,
            pile_selection,
        })
    }

    /// The LEFT flank (docs/impl/03-flanks.md §0.1). Formatting rides the
    /// selection (DESIGN §2-toolbar) — but "the text I'm writing is sacred", so
    /// the closed-set grid floats VERTICALLY in the empty left gutter, never over
    /// the words. The link argument-field, when open, OWNS the flank; where there
    /// is no gutter to hold a grid it falls back to the formatting-only
    /// horizontal popover above the line.
    pub(super) fn render_selection_popover(
        &self,
        layout: &FlankLayout,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        // The link argument-field OWNS the flank while open (spec §0.1): a wide
        // URL field at the selection line — the grid is far too narrow to type a
        // URL into. The field holds keyboard focus, so "typing dismisses" (an
        // EDITOR-focus rule) never fires over the URL; Enter commits, Esc cancels.
        if let Some((_, input)) = &self.link_input {
            return Some(self.render_link_field(layout, input.clone()));
        }
        match layout.gate.left {
            FlankLeft::None => None,
            FlankLeft::Grid => Some(self.render_flank_grid(layout, cx)),
            FlankLeft::Horizontal => Some(self.render_flank_horizontal(layout, cx)),
        }
    }

    /// The gutter-float grid (the resting left flank).
    pub(super) fn render_flank_grid(&self, layout: &FlankLayout, cx: &mut Context<Self>) -> gpui::Div {
        let top = layout
            .left_top
            .clamp(BAR_HEIGHT + 8., (layout.vh - FLANK_GRID_H - 8.).max(BAR_HEIGHT + 8.));
        let left = (layout.col_left - 12. - FLANK_GRID_W).max(6.);
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(FLANK_GRID_W))
            // The selection-flank family surface (the lab's .fmt/.selmenu:
            // card fill, RULE hairline, 9px rounding): both flanks rise
            // together, so they must wear one dress (P8) — this one wore the
            // panel fill at a different radius than its right-hand partner.
            .bg(rgb(CARD_BG))
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .rounded(px(9.))
            .shadow_md()
            .py(px(5.))
            .px(px(3.))
            .flex()
            .flex_col()
            .items_center()
            .font_family("PT Serif")
            .text_size(px(13.))
            // The ctrl-. deliberate path focuses this handle; on_key_down then
            // roams the cells and fires (A1). Passive raise never focuses it, so
            // arrow keys keep meaning caret motion in the prose.
            .track_focus(&self.flanks.focus_handle)
            .on_key_down(cx.listener(|editor, ev: &KeyDownEvent, window, cx| {
                if editor.flanks.focused && editor.flank_key(&ev.keystroke.key, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.format_grid(cx))
    }

    /// The narrow fallback: the FORMATTING-ONLY horizontal popover above the
    /// selection line (review H21 — the verbs stay palette-reachable, they do
    /// NOT crowd this row).
    pub(super) fn render_flank_horizontal(&self, layout: &FlankLayout, cx: &mut Context<Self>) -> gpui::Div {
        const POPOVER_W: f32 = 340.;
        const POPOVER_H: f32 = 30.;
        let left = (layout.col_left + layout.x - POPOVER_W / 2.)
            .clamp(8., (layout.vw - POPOVER_W - 8.).max(8.));
        let above = layout.left_top - POPOVER_H - 8.;
        let top = if above >= BAR_HEIGHT + 4. {
            above
        } else {
            layout.left_top + layout.line_h + 8.
        }
        .clamp(BAR_HEIGHT + 4., layout.vh - POPOVER_H - 8.);
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(POPOVER_W))
            // The selection-flank family surface (see render_flank_grid).
            .bg(rgb(CARD_BG))
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .rounded(px(9.))
            .shadow_md()
            .px(px(4.))
            .py(px(3.))
            .flex()
            .items_center()
            .justify_center()
            .font_family("PT Serif")
            .text_size(px(13.))
            // Clicks on the popover chrome must not reach the canvas — they would
            // collapse the very selection being formatted.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.format_tools(cx))
    }

    /// The link argument-field popover (spec §0.1): a single-line URL editor at
    /// the selection line, the rename-input idiom. It stops propagation on its
    /// own chrome so a click inside never collapses the selection the link needs.
    pub(super) fn render_link_field(&self, layout: &FlankLayout, input: Entity<TextField>) -> gpui::Div {
        const LINK_W: f32 = 320.;
        const LINK_H: f32 = 34.;
        let left = (layout.col_left + layout.x - LINK_W / 2.)
            .clamp(8., (layout.vw - LINK_W - 8.).max(8.));
        let above = layout.left_top - LINK_H - 8.;
        let top = if above >= BAR_HEIGHT + 4. {
            above
        } else {
            layout.left_top + layout.line_h + 8.
        }
        .clamp(BAR_HEIGHT + 4., layout.vh - LINK_H - 8.);
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(LINK_W))
            // The selection-flank family surface (see render_flank_grid).
            .bg(rgb(CARD_BG))
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .rounded(px(9.))
            .shadow_md()
            .px(px(8.))
            .py(px(4.))
            .flex()
            .items_center()
            .gap(px(8.))
            .font_family("PT Sans")
            .text_size(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().text_color(rgb(MUTED_COLOR)).child("Link"))
            .child(div().flex_1().child(input))
            .child(
                div()
                    .text_color(rgb(MUTED_COLOR))
                    .text_size(px(10.))
            )
    }

    /// The RIGHT flank — the selection's verb menu (docs/impl/03-flanks.md §0.2).
    /// An INDEPENDENT overlay that OCCLUDES cards at its y (review B8: it is
    /// transient, so it never touches the packer — no re-pack, so the lane never
    /// slides on a select/deselect, finding 61). Rows are carrier sentences,
    /// MOUSE-ONLY (reviews B2/B9: no letter caps — bare keys would type over the
    /// live selection); each acts and dismisses BOTH flanks first (H20). Idle at
    /// α≈0.72, waking on hover (the lab selmenu idiom). Presence is decided in
    /// `flank_layout` (compost-rail and history both stand it down).
    pub(super) fn render_selection_menu(
        &self,
        layout: &FlankLayout,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !layout.gate.right {
            return None;
        }
        // Never cover the lane-top furniture the writer needs (the door rail /
        // ai.status band): clamp below it when present (finding 60), else just
        // below the titlebar — the same floor the cards clear.
        let floor = self.margin_card_floor();
        const MENU_H_EST: f32 = 132.; // four carrier rows
        let top = layout
            .right_top
            .clamp(floor, (layout.vh - MENU_H_EST - 8.).max(floor));
        Some(
            div()
                .absolute()
                .left(px(layout.lane_left))
                .top_0()
                .bottom_0()
                .w(px(MARGIN_WIDTH))
                // No wheel handler — the one document scroll owns the lane; a
                // handler here would double-fire (mirrors render_margin).
                .child(
                    div()
                        .absolute()
                        .top(px(top))
                        // Borrow half the margin gap: the chord chips need the
                        // room, and the extra 8px stays off the prose.
                        .left(px(0.))
                        .w(px(MARGIN_WIDTH))
                        // Rows stack top-down (GPUI defaults to flex-row): the
                        // carrier sentences are a column, one verb per line.
                        .flex()
                        .flex_col()
                        .bg(rgb(CARD_BG))
                        .border_1()
                        .border_color(rgb(RULE_COLOR))
                        .rounded(px(9.))
                        .shadow_md()
                        // Fully opaque: the menu shares the lane with margin
                        // cards, and the old resting translucency (0.72) let a
                        // card bleed through the rows — an unreadable double
                        // exposure whenever the two overlapped.
                        .font_family("PT Sans")
                        .text_size(px(12.5))
                        .py(px(2.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // The mockup's .vmenu order: Annotate, then the two
                        // afterlife verbs grouped under a hairline — Set aside
                        // (emphasized, the gentle verb) resting ONE ROW ABOVE
                        // Exile (destructive red): this adjacency at the
                        // hesitation over a deletion is the entire invitation
                        // (08 §2, F8 — no tips, no tours). Below the seam the
                        // gentle slot swaps to "Move to the manuscript" —
                        // retrieval in the exact place parking lived; Exile
                        // stays (one capture law on both sides of the seam).
                        .child(self.selection_menu_row("sel-note", SelVerb::Note, "Annotate", cx))
                        .child(
                            div()
                                .my(px(3.))
                                .border_t_1()
                                .border_color(rgb(RULE_COLOR)),
                        )
                        .child(if layout.pile_selection {
                            self.selection_menu_row(
                                "sel-move-home",
                                SelVerb::MoveToManuscript,
                                "Move to the manuscript",
                                cx,
                            )
                        } else {
                            self.selection_menu_row("sel-aside", SelVerb::Aside, "Set aside", cx)
                        })
                        .child(self.selection_menu_row("sel-grave", SelVerb::Graveyard, "Exile", cx))
                        .child(
                            div()
                                .my(px(3.))
                                .border_t_1()
                                .border_color(rgb(RULE_COLOR)),
                        )
                        .child(self.selection_menu_row(
                            "sel-ask",
                            SelVerb::Ask,
                            "Ask the editor about this…",
                            cx,
                        )),
                ),
        )
    }

    /// One carrier row of the right verb menu (the mockup's .vmenu row): the
    /// label wears the verb's own dress — Set aside emphasized (the gentle
    /// verb), Exile in destructive red, the machine ask keeps its cool dot
    /// (the one row the mockup doesn't stage). Acting dismisses BOTH flanks
    /// first (H20), THEN dispatches — the verb still sees the live
    /// `selected_range` (dismissal only hides the flanks, never clears the
    /// selection).
    pub(super) fn selection_menu_row(
        &self,
        id: &'static str,
        verb: SelVerb,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (chord, destructive, emphasized) = match verb {
            SelVerb::Note => ("ctrl-m", false, false),
            SelVerb::Aside => ("ctrl-shift-a", false, true),
            SelVerb::MoveToManuscript => ("", false, true),
            SelVerb::Graveyard => ("ctrl-shift-g", true, false),
            SelVerb::Ask => ("ctrl-shift-d", false, false),
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(11.))
            .py(px(7.))
            .cursor(CursorStyle::PointingHand)
            // The documented interaction-state overlay (token audit A4/A7):
            // hover is chrome, never a content meaning — the warm note cream
            // said "mine" and the drained wash said "stale", both lies here.
            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
            .when(matches!(verb, SelVerb::Ask), |d| {
                d.child(div().w(px(7.)).h(px(7.)).rounded_full().bg(rgb(AI_ACCENT)))
            })
            .child(
                div()
                    .text_color(rgb(if destructive { ERROR } else { TEXT_COLOR }))
                    .when(emphasized, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(label),
            )
            // The chord chip (the lab's `.k` keycap): the menu teaches its own
            // shortcuts in place, instead of a manual teaching them in prose.
            // A chordless verb (Move to the manuscript) wears no empty chip.
            .when(!chord.is_empty(), |d| {
                d.child(
                    div()
                        .ml_auto()
                        .flex_shrink_0()
                        .px(px(3.))
                        .font_family(CODE_FONT)
                        .text_size(px(9.))
                        .text_color(rgb(MUTED_COLOR))
                        .border_1()
                        .border_color(rgb(RULE_COLOR))
                        .rounded(px(4.))
                        .bg(rgb(BG_COLOR))
                        .child(keys::label(chord)),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    // H20: both flanks down before the result (a composer card, a
                    // pass, an aside) takes the lane — one pinned object at that y.
                    editor.dismiss_flanks(cx);
                    match verb {
                        SelVerb::Note => editor.add_note(&AddNote, window, cx),
                        SelVerb::Aside => editor.set_aside(&SetAside, window, cx),
                        SelVerb::MoveToManuscript => {
                            editor.move_to_manuscript(&MoveToManuscript, window, cx)
                        }
                        SelVerb::Graveyard => {
                            editor.send_to_graveyard(&SendToGraveyard, window, cx)
                        }
                        // The scoped ask reuses ctrl-shift-d's path: `run_pass`
                        // already scopes over a non-empty selection, opens the
                        // door, and runs `effective_mode` (finding 118).
                        SelVerb::Ask => editor.run_diagnosis(&RunDiagnosis, window, cx),
                    }
                }),
            )
    }
}
