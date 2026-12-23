//! Pictures in the text: selecting, importing, dropping, removing.

use super::*;

/// The single picture-selected state (inline-images §4; plan R3): one
/// contract whether click-born or reached through a §5 door — "typing types
/// text, deletion completes, everything else decays". `door_caret` is the
/// keyboard door's origin memory (§12: origin, not mode): `Some` iff the
/// state was staged from a caret, which Esc and typing restore. `revision`
/// is the decay guard: the positional `block` index is the identity, so any
/// document mutation this state didn't make (an unseen splice) invalidates
/// it — legitimate in-state mutations (the alt commit; Phase 5's
/// replace-in-place) re-stamp through `restamp_image_sel`, the one funnel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct ImageSel {
    pub(super) block: usize,
    pub(super) door_caret: Option<usize>,
    pub(super) revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct DropAnchor {
    pub(super) byte: usize,
    pub(super) revision: u64,
}

impl Editor {
    pub(super) fn edit_image_alt(&mut self, block: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let BlockKind::Image { src, alt } = self.doc.blocks().kind(block).clone()
        else {
            return;
        };
        let input = cx.new(|cx| TextField::single(cx, alt));
        cx.subscribe_in(
            &input,
            window,
            move |editor, _, event: &TextFieldEvent, window, cx| {
                if let TextFieldEvent::Commit(new_alt) = event {
                    editor.doc.set_block_kind(
                        block,
                        BlockKind::Image {
                            src: src.clone(),
                            alt: new_alt.clone(),
                        },
                    );
                    editor.mark_dirty();
                    // A legitimate in-state mutation re-stamps the picture
                    // selection's revision guard (inline-images §8 / R3) —
                    // committing the alt must not decay the very state
                    // whose strip the writer just typed into.
                    editor.restamp_image_sel(block);
                }
                editor.alt_input = None;
                window.focus(&editor.focus_handle, cx);
                cx.notify();
            },
        )
        .detach();
        self.commit_field_on_blur(&input, window, cx, move |e| {
            e.alt_input
                .as_ref()
                .filter(|(b, _)| *b == block)
                .map(|(_, f)| f.clone())
        });
        let input_focus = input.read(cx).focus_handle.clone();
        window.focus(&input_focus, cx);
        self.alt_input = Some((block, input));
        cx.notify();
    }

    pub(super) fn render_alt_strip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // Two ways in, one strip (inline-images §8): the open composer
        // (double-click, or the click below) — or, while the picture is
        // SELECTED, the alt shown as data. The strip IS the control (P12):
        // clicking the data line enters the same edit state double-click
        // opens. Never both at once — the composer wins.
        let (editing, data): (Option<Entity<TextField>>, Option<(usize, String)>) =
            match self.alt_input.clone() {
                Some((_, input)) => (Some(input), None),
                None => {
                    let sel = self.image_sel_live()?;
                    let BlockKind::Image { alt, .. } = self.doc.blocks().kind(sel.block)
                    else {
                        return None;
                    };
                    (None, Some((sel.block, alt.clone())))
                }
            };
        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .bg(rgb(0xF4F1EA))
                .border_t_1()
                .border_color(rgb(RULE_COLOR))
                // The strip IS the alt field's surface: its clicks must never
                // bubble to the root's no-dead-zones resolver (C4) and commit
                // the very field the writer is clicking into (twin of
                // render_composer_strip).
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .px(px(28.))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .font_family("PT Serif")
                .text_size(px(13.))
                .child(div().text_color(rgb(MUTED_COLOR)).child("Alt text:"))
                .map(|d| match (editing, data) {
                    (Some(input), _) => d.child(div().flex_1().child(input)),
                    (None, Some((block, alt))) => d.child(
                        div()
                            .flex_1()
                            .cursor(CursorStyle::IBeam)
                            .text_color(if alt.is_empty() {
                                rgb(MUTED_COLOR)
                            } else {
                                rgb(TEXT_COLOR)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |editor, _, window, cx| {
                                    cx.stop_propagation();
                                    editor.edit_image_alt(block, window, cx);
                                }),
                            )
                            // Data, not a prompt: the em-dash says "empty",
                            // no ghost verbiage (P4).
                            .child(if alt.is_empty() { "—".to_owned() } else { alt }),
                    ),
                    (None, None) => d, // unreachable by construction above
                }),
        )
    }

    /// Image blocks whose LINE TEXT `range` covers whole, with their §9
    /// Markdown forms — ascending, ranges within `range` by construction.
    pub(super) fn covered_image_lines(&self, range: &Range<usize>) -> Vec<(Range<usize>, String)> {
        if range.is_empty() {
            return Vec::new();
        }
        let rope = self.doc.rope();
        let first = rope.byte_to_line(range.start);
        let last = rope.byte_to_line(range.end.min(self.doc.len_bytes()));
        let kinds = self.doc.blocks().kinds();
        let mut out = Vec::new();
        for block in first..=last.min(kinds.len().saturating_sub(1)) {
            if !matches!(kinds.get(block), Some(BlockKind::Image { .. })) {
                continue;
            }
            let (start, end) = self.image_block_bounds(block);
            if range.start <= start
                && end <= range.end
                && let Some(md) = self.image_block_markdown(block)
            {
                out.push((start..end, md));
            }
        }
        out
    }

    // -- The picture's standing (inline-images §4/§5) -------------------------

    /// The live picture selection, revision-checked (R3's decay guard): the
    /// positional block index is the identity, so `Some` only while no
    /// document mutation happened since the state was minted and no takeover
    /// (history, the reading room) owns the surface. A revision mismatch is
    /// an unseen splice — decay, never a guess.
    pub(super) fn image_sel_live(&self) -> Option<ImageSel> {
        let sel = self.image_sel?;
        if self.history_view.is_some() || self.cold_read.is_some() || self.strip.is_parked() {
            return None;
        }
        if sel.revision != self.doc.revision() || sel.block >= self.doc.blocks().len() {
            return None;
        }
        debug_assert!(
            matches!(self.doc.blocks().kind(sel.block), BlockKind::Image { .. }),
            "ImageSel resolves to a non-image block under an unchanged revision"
        );
        Some(sel)
    }

    /// `image_sel_live`'s mutating twin — the one funnel every verb enters
    /// through: a stale state is PURGED here, so nothing downstream ever
    /// acts on a decayed selection.
    pub(super) fn resolve_image_sel(&mut self) -> Option<ImageSel> {
        let live = self.image_sel_live();
        if live.is_none() && self.image_sel.is_some() {
            self.decay_image_sel();
        }
        live
    }

    /// Plain decay (§4/§5): click elsewhere, caret motion, focus change —
    /// the state drops without harm and without moving the caret (the
    /// parked `selected_range` — the door caret, or the caption start —
    /// simply becomes visible again).
    pub(super) fn decay_image_sel(&mut self) {
        self.image_sel = None;
        self.image_stage_hold = None;
    }

    /// Re-stamp the revision guard after a legitimate in-state mutation —
    /// the alt commit today, Phase 5's replace-in-place tomorrow. The ONE
    /// funnel (R3): any mutation that doesn't pass here decays the state.
    pub(super) fn restamp_image_sel(&mut self, block: usize) {
        if let Some(sel) = self.image_sel.as_mut().filter(|s| s.block == block) {
            sel.revision = self.doc.revision();
        }
    }

    /// Byte range of a block's own line (text start..text end, separator
    /// excluded) — the unit every whole-block verb below acts on.
    pub(super) fn image_block_bounds(&self, block: usize) -> (usize, usize) {
        image_block_bounds_in(&self.doc, block)
    }

    /// Enter the picture-selected state (§4 click law / §5 stage).
    /// `door_caret: Some` iff keyboard-born; `stage_key` is the staging
    /// press's own key, whose autorepeat must not complete the exile (R5).
    /// Entering collapses `selected_range` (R3) and parks the suppressed
    /// caret where Esc will restore it: the door caret when keyboard-born,
    /// else the caption start (§4's Esc law).
    pub(super) fn enter_image_sel(
        &mut self,
        block: usize,
        door_caret: Option<usize>,
        stage_key: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        debug_assert!(
            matches!(self.doc.blocks().kind(block), BlockKind::Image { .. }),
            "picture selection can only enter on an image block"
        );
        let park = door_caret.unwrap_or_else(|| self.doc.rope().line_to_byte(block));
        self.selected_range = park..park;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        self.image_sel = Some(ImageSel {
            block,
            door_caret,
            revision: self.doc.revision(),
        });
        self.image_stage_hold = stage_key;
        self.last_input = Instant::now();
        // A state whose still cannot be seen does not count as shown (§4):
        // scroll the WHOLE block into view — top wins when the picture is
        // taller than the viewport — and cancel any pending caret scroll,
        // which knows nothing of the pixels above the caption line.
        if let Some(frame) = self.last_frame.as_ref() {
            if let Some(par) = frame.paragraphs.get(block) {
                let viewport = frame.viewport_height;
                let mut scroll = self.scroll_top;
                if par.top + par.height > scroll + viewport {
                    scroll = par.top + par.height - viewport;
                }
                if par.top < scroll {
                    scroll = par.top;
                }
                self.scroll_top = scroll;
            }
            self.autoscroll_request = false;
        } else {
            self.autoscroll_request = true;
        }
        self.on_selection_moved(cx); // LAW 1: the collapse lowers the flanks
        cx.notify();
    }

    /// The §5 delete-key law, at the top of every Backspace/Delete variant
    /// (the word-delete forms share it): completes a staged exile on a
    /// FRESH press, stages at a boundary door, refuses at a wall — or
    /// passes to the caller's ordinary path. Returns true when the press
    /// was consumed. Cost far from images: one block lookup and one pair
    /// of paragraph bounds (both O(log n) rope walks, no document scans).
    pub(super) fn image_delete_gate(&mut self, key: &'static str, forward: bool, cx: &mut Context<Self>) -> bool {
        if !self.selected_range.is_empty() {
            return false; // range deletes go by §5's range door (the model law)
        }
        // While the picture is selected: a fresh press exiles; the staging
        // key's own autorepeat is refused until its key-up (R5) — a refused
        // press mutates nothing, so its still is identical (P6).
        if let Some(sel) = self.resolve_image_sel() {
            if exile_press_is_fresh(self.image_stage_hold, key) {
                self.exile_image_block(sel.block, cx);
            }
            return true;
        }
        if self.history_view.is_some() || self.strip.is_parked() || self.cold_read.is_some() {
            return false; // read-only surfaces own their own refusals
        }
        let cursor = self.cursor_offset();
        let (par_start, par_end) = self.paragraph_bounds(cursor);
        let block = self.doc.block_of_byte(cursor);
        let kinds = self.doc.blocks().kinds();
        let door = if forward {
            image_delete_door(kinds, block, cursor == par_end)
        } else {
            image_backspace_door(kinds, block, cursor == par_start, par_start == par_end)
        };
        match door {
            ImageDoor::Stage(target) => {
                self.enter_image_sel(target, Some(cursor), Some(key), cx);
                true
            }
            // A wall (§5): pure no-op — no revision bump, no transaction,
            // before and after stills identical (the refusal contract).
            ImageDoor::Refuse => true,
            ImageDoor::Pass => false,
        }
    }

    /// Complete a staged exile (§5): the block — picture AND caption —
    /// leaves whole through the whole-block door (`exile_to_graveyard` via
    /// `file_cut`'s interpret-blocks arm; NEVER a byte-range cut, whose
    /// clamp would leave a surviving separator and a wrong graveyard
    /// entry). The asset GC keeps graveyard-referenced pixels alive, so
    /// Put back restores picture and caption whole (P13). Post-exile caret
    /// law rides `file_cut`'s collapse-to-range-start: the start of the
    /// block that now follows, or — when the exiled block was last, where
    /// the exile ate its LEADING separator — the end of the previous block.
    pub(super) fn exile_image_block(&mut self, block: usize, cx: &mut Context<Self>) {
        self.decay_image_sel();
        let (start, end) = self.image_block_bounds(block);
        self.file_cut(start..end, false, true, cx);
    }

    /// Block index when `position` (window coords) lands ON a picture's
    /// pixels (§4's click law): above the caption line (`par.text_top`)
    /// and within the centered picture's painted width — the same
    /// centering as paint (indent + (column − indent − w)/2). Clicks in
    /// the margins beside the pixels stay text clicks (the caption door).
    pub(super) fn image_pixel_hit(&self, position: Point<Pixels>) -> Option<usize> {
        let frame = self.last_frame.as_ref()?;
        if self.history_preview.is_some() {
            return None;
        }
        let p = frame.doc_point(position);
        let par_ix = frame
            .paragraphs
            .partition_point(|par| par.top + par.height <= p.y);
        let par = frame.paragraphs.get(par_ix)?;
        // Stale-frame guard: never trust geometry past the live rope.
        if par.range.end > self.doc.len_bytes() {
            return None;
        }
        if p.y < par.top || p.y >= par.top + par.text_top.min(par.height) {
            return None; // below the pixels: the caption's own ground
        }
        if !matches!(self.doc.blocks().kinds().get(par_ix), Some(BlockKind::Image { .. })) {
            return None;
        }
        let (_, sz) = par.image.as_ref()?; // unreadable: no pixels to hit
        let img_x = par.indent + ((frame.bounds.size.width - par.indent - sz.width) / 2.).max(px(0.));
        (p.x >= img_x && p.x < img_x + sz.width).then_some(par_ix)
    }

    /// §9 copy/cut: the selected picture's travelling Markdown form
    /// `![alt](src "caption")`, produced by the ONE exporter so quoting
    /// and span flattening can never fork.
    pub(super) fn image_block_markdown(&self, block: usize) -> Option<String> {
        image_block_markdown_in(&self.doc, block)
    }

    /// §9's two-entry travelling form for a selected picture: the Markdown
    /// line as text (caption and alt survive everywhere) and the stored
    /// bytes as a bitmap (real pixels where the pasteboard carries them —
    /// on Linux cross-app only the text half survives, the recorded
    /// platform cost). Bytes leave the asset store exactly as imported,
    /// so the bitmap entry's format is the asset's own extension.
    pub(super) fn image_clipboard_item(&self, block: usize) -> Option<ClipboardItem> {
        let md = self.image_block_markdown(block)?;
        let mut entries = vec![ClipboardEntry::String(gpui::ClipboardString::new(md))];
        if let BlockKind::Image { src, .. } = self.doc.blocks().kind(block)
            && let Some(bytes) = self.store.as_ref().and_then(|s| s.get_asset(src))
        {
            entries.push(ClipboardEntry::Image(gpui::Image::from_bytes(
                image_format_for_src(src),
                bytes,
            )));
        }
        Some(ClipboardItem { entries })
    }

    /// Run the §5b import pipeline off the UI thread, then insert a block.
    pub(super) fn import_image_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.import_image_with_meta(bytes, String::new(), String::new(), cx);
    }

    /// §9's middle rung shares the §5b pipeline: the pixels re-import
    /// (blake3 dedupe keeps it byte-honest) and the block lands wearing
    /// the text form's caption and alt — empty for a bare bitmap.
    pub(super) fn import_image_with_meta(
        &mut self,
        bytes: Vec<u8>,
        alt: String,
        caption_md: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { strop_core::images::import_image(bytes) })
                .await;
            this.update(cx, |editor: &mut Editor, cx| match result {
                Ok(imported) => editor.when_present(cx, move |editor, cx| {
                    editor.insert_imported_image(imported, &alt, &caption_md, cx);
                }),
                Err(e) => eprintln!("strop: {e}"),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn insert_imported_image(
        &mut self,
        imported: strop_core::images::Imported,
        alt: &str,
        caption_md: &str,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        let Some(store) = &self.store else {
            eprintln!("strop: image pasted, but no document store to keep it in");
            return;
        };
        let src = store.put_asset(imported.bytes, imported.ext);
        self.mark_dirty();
        let cursor = self.cursor_offset().min(self.doc.len_bytes());
        // The image stands as its OWN block and the caret lands at the START
        // of the block after it (report 4) — never ON the image, where typing
        // would write invisible text into the image block. The document owns
        // the shape (separators, trailing paragraph, kind stamp, one tx).
        let (caption, spans) = strop_core::markdown::caption_from_title(caption_md);
        let cursor =
            self.doc
                .insert_image_block_full(cursor, src, alt.to_owned(), &caption, &spans);
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.sync_mutations();
        self.bump_activity();
        cx.notify();
    }

    pub(super) fn insert_imported_images(
        &mut self,
        imported: Vec<strop_core::images::Imported>,
        cx: &mut Context<Self>,
    ) {
        for (ix, image) in imported.into_iter().enumerate() {
            if ix > 0 {
                // The caret went past the picture; the next one follows it.
                let end = self.cursor_offset().saturating_sub(1);
                self.selected_range = end..end;
            }
            self.insert_imported_image(image, "", "", cx);
        }
    }

    /// §4 replace-in-place, the async half: the §5b import runs
    /// off-thread, and the SELECTION is re-checked on the UI thread after
    /// it lands — block AND revision — because the writer may have
    /// deselected or edited meanwhile. A decayed aim DROPS the operation
    /// (recorded ruling): a replace is aimed at a selection; when the aim
    /// is gone, materializing the picture at some caret the writer never
    /// aimed would be a silent insertion elsewhere — §4's exact forbidden
    /// outcome. Nothing destructive happened; one stderr line records the
    /// drop.
    pub(super) fn replace_selected_image_pixels(
        &mut self,
        sel: ImageSel,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { strop_core::images::import_image(bytes) })
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                let imported = match result {
                    Ok(i) => i,
                    Err(e) => {
                        eprintln!("strop: {e}");
                        return;
                    }
                };
                if editor
                    .image_sel_live()
                    .is_none_or(|l| (l.block, l.revision) != (sel.block, sel.revision))
                {
                    eprintln!(
                        "strop: replace-in-place aimed at a picture that is \
                         no longer selected; dropped (nothing changed)"
                    );
                    return;
                }
                let Some(store) = &editor.store else { return };
                let src = store.put_asset(imported.bytes, imported.ext);
                // Same block, caption + alt untouched, ONE undo step (§4;
                // the snapshot path inside replace_image_src) — then the
                // legitimate in-state mutation re-stamps the revision
                // guard through the one funnel (R3).
                editor.doc.replace_image_src(sel.block, src);
                editor.restamp_image_sel(sel.block);
                editor.mark_dirty();
                editor.sync_mutations();
                editor.bump_activity();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// §7: the drop lands at the GAP between blocks nearest the pointer,
    /// and the caret never moves — the hand aimed the drop; the caret
    /// wasn't involved (the old caret-relative landing is the recorded
    /// Norman gulf-of-evaluation failure). The pointer-targeted landing
    /// is unconditional: it reads the drop's own position (Submit carries
    /// it; `window.mouse_position()` holds it here), never the drag-over
    /// rule, so a platform that withheld Pending still lands right.
    /// Multi-file: each file in order at the same gap. ONE file dropped
    /// onto the selected picture's pixels replaces in place (§4); a
    /// multi-file drop always lands at the gap — spraying N pictures into
    /// one replace slot has no honest meaning (recorded ruling).
    pub(super) fn on_file_drop(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_gap = None;
        if self.read_only(cx) {
            return;
        }
        let position = window.mouse_position();
        if let [path] = paths.paths()
            && let Some(sel) = self.image_sel_live()
            && self.image_pixel_hit(position) == Some(sel.block)
        {
            let path = crate::files::resolve_portal_path(path);
            match std::fs::read(&path) {
                Ok(bytes) => self.replace_selected_image_pixels(sel, bytes, cx),
                Err(e) => eprintln!("strop: cannot read {}: {e}", path.display()),
            }
            return;
        }
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let p = frame.doc_point(position);
        let Some((gap, _)) = self.drop_gap_at(p) else {
            return;
        };
        let mut files = Vec::new();
        for path in paths.paths() {
            let path = crate::files::resolve_portal_path(path);
            match std::fs::read(&path) {
                Ok(bytes) => files.push(bytes),
                Err(e) => eprintln!("strop: cannot read {}: {e}", path.display()),
            }
        }
        if files.is_empty() {
            return;
        }
        // Anchor the gap as a byte and revision: gap g > 0 means "after
        // block g-1" (its end names the gap). Gap 0 — before the first
        // block — is the one splice `insert_image_block` can't express
        // (None).
        let anchor = (gap > 0).then(|| DropAnchor {
            byte: self.image_block_bounds(gap - 1).1,
            revision: self.doc.revision(),
        });
        cx.spawn(async move |this, cx| {
            let imported = cx
                .background_executor()
                .spawn(async move {
                    files
                        .into_iter()
                        .filter_map(|b| {
                            strop_core::images::import_image(b)
                                .map_err(|e| eprintln!("strop: {e}"))
                                .ok()
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                editor.land_when_present(imported, anchor, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn land_when_present(
        &mut self,
        imported: Vec<strop_core::images::Imported>,
        anchor: Option<DropAnchor>,
        cx: &mut Context<Self>,
    ) {
        self.when_present(cx, move |editor, cx| {
            editor.land_dropped_images(imported, anchor, cx);
        });
    }

    /// Decoding a picture takes a moment, and by then the writer may be
    /// reading the past or half-way through a character. It waits for them.
    pub(super) fn when_present(
        &mut self,
        cx: &mut Context<Self>,
        land: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if !self.page_is_busy() {
            land(self, cx);
            return;
        }
        let mut land = Some(land);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let waiting = this.update(cx, |editor: &mut Editor, cx| {
                    if editor.page_is_busy() {
                        return true;
                    }
                    if let Some(land) = land.take() {
                        land(editor, cx);
                    }
                    false
                });
                if !waiting.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// The UI-thread half of a §7 drop: stand each picture at the gap, in
    /// order, and leave the caret exactly where it stood — its offsets
    /// shift with the insertion when it sits below the gap (same text
    /// position, never a new one), and NO autoscroll fires: the writer is
    /// looking at the drop, not the caret.
    pub(super) fn land_dropped_images(
        &mut self,
        imported: Vec<strop_core::images::Imported>,
        anchor: Option<DropAnchor>,
        cx: &mut Context<Self>,
    ) {
        if imported.is_empty() {
            return;
        }
        let Some(store) = &self.store else {
            eprintln!("strop: image dropped, but no document store to keep it in");
            return;
        };
        let srcs: Vec<String> = imported
            .into_iter()
            .map(|i| store.put_asset(i.bytes, i.ext))
            .collect();
        self.mark_dirty();
        let caret = self.selected_range.clone();
        let before_len = self.doc.len_bytes();
        // The drop aimed at a spatial gap. After an intervening edit, the
        // nearest surviving block end is the honest landing: clamp the old
        // byte, then snap to the containing line's text end. With no edit,
        // retain the exact captured byte as before.
        let anchor = resolve_drop_anchor(&self.doc, anchor);
        let mut at = anchor;
        for src in srcs {
            let after = match at {
                Some(a) => self.doc.insert_image_block(a, src),
                None => self.doc.insert_image_block_before_first(src),
            };
            // The next file lands below this one: the new block's own
            // line end names the gap under it. `insert_image_block` opens
            // that following line with its recorded synthesized `\n`.
            at = Some(after.saturating_sub(1));
        }
        let delta = self.doc.len_bytes() - before_len;
        let len = self.doc.len_bytes();
        // A caret byte at the anchor itself is the end of the block ABOVE
        // the gap — it stays; gap 0 has no block above, so everything
        // shifts.
        let shift = |o: usize| shift_drop_caret(o, anchor, delta, len);
        self.selected_range = shift(caret.start)..shift(caret.end);
        self.sync_mutations();
        self.bump_activity();
        cx.notify();
    }

    /// §7's drag-over layer: while an external file drag crosses the
    /// window, park the insertion rule at the gap nearest the pointer.
    /// gpui synthesizes FileDropEvent::Pending into MouseMove with the
    /// paths riding `cx.active_drag` (fork window.rs:4602), which is
    /// exactly what `on_drag_move::<ExternalPaths>` keys on; a platform
    /// that withholds Pending simply never paints the rule — the landing
    /// law in `on_file_drop` does not depend on it.
    pub(super) fn on_external_drag_move(
        &mut self,
        ev: &DragMoveEvent<ExternalPaths>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // gpui's drop dispatch gates on `hitbox.is_hovered`, which reads
        // the input-modality flag — and FileDropEvent never updates it
        // (gpui's Window::dispatch_event does not count it as one), so
        // a drop right after TYPING would be silently refused: during a
        // drag the pointer is grabbed and no real MouseMove ever arrives
        // to flip the flag. Nudge it with exactly the event the platform
        // would have sent — deferred, never re-entering dispatch mid-event.
        // Rig-proven (dragenter after ctrl-end); the real fix is gpui's.
        if window.last_input_was_keyboard() {
            let position = ev.event.position;
            window.defer(cx, move |window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: gpui::Modifiers::default(),
                    }),
                    cx,
                );
            });
        }
        if self.history_view.is_some() || self.strip.is_parked() || self.cold_read.is_some() {
            if self.drop_gap.take().is_some() {
                cx.notify();
            }
            return; // surfaces where the drop would be refused show no rule
        }
        // A one-file drop ON the selected pixels replaces in place (§4),
        // so §7's insertion rule would lie about the landing. The paths
        // ride active_drag during Pending; keep the still honest.
        if matches!(ev.drag(cx).paths(), [_])
            && let Some(sel) = self.image_sel_live()
            && self.image_pixel_hit(ev.event.position) == Some(sel.block)
        {
            if self.drop_gap.take().is_some() {
                cx.notify();
            }
            return;
        }
        let Some(frame) = self.last_frame.as_ref() else {
            return;
        };
        let gap = self.drop_gap_at(frame.doc_point(ev.event.position));
        if gap != self.drop_gap {
            self.drop_gap = gap;
            cx.notify();
        }
    }

    /// The gap between blocks nearest a doc-space point, with the
    /// insertion rule's doc-space y (`drop_gap_for_y` owns the math).
    /// None on a stale frame — never trust geometry past the live rope.
    pub(super) fn drop_gap_at(&self, p: Point<Pixels>) -> Option<(usize, Pixels)> {
        let frame = self.last_frame.as_ref()?;
        let last = frame.paragraphs.last()?;
        if last.range.end > self.doc.len_bytes() {
            return None;
        }
        let rows: Vec<(f32, f32)> = frame
            .paragraphs
            .iter()
            .map(|par| (f32::from(par.top), f32::from(par.height)))
            .collect();
        let (gap, y) = drop_gap_for_y(&rows, f32::from(p.y));
        Some((gap, px(y)))
    }
}

/// Gap between an image's pixels and its caption line (inline-images §11:
/// under, never on). Small on purpose — the caption's own line box carries
/// its leading, and the cold-read page sets its caption flush under the box.
pub(super) const IMAGE_CAPTION_GAP: f32 = 6.;

/// Display-size law (inline-images §11): the picture fits the column width
/// AND its display height caps at ~two-thirds of the viewport, proportional
/// — a tall portrait never swallows the page. Natural size within those
/// bounds (§5b already caps stored pixels). Pure, so the law is unit-tested.
pub(super) fn image_display_size(natural: (f32, f32), column_w: f32, viewport_h: f32) -> (f32, f32) {
    let (nw, nh) = natural;
    if nw <= 0. || nh <= 0. {
        return (0., 0.);
    }
    let mut w = nw.min(column_w);
    let mut h = nh * (w / nw);
    let max_h = viewport_h * (2. / 3.);
    if max_h > 0. && h > max_h {
        w *= max_h / h;
        h = max_h;
    }
    (w, h)
}

/// The image block's bottom gap (inline-images §3): the EMPTY caption slot
/// borrows the block's bottom margin — the caret paints inside space
/// already reserved, so caret travel never reflows the document. The margin
/// must therefore hold the caption gap plus one caption caret-height; at
/// the default scale that is exactly the ordinary paragraph gap (6 + 22 =
/// 28), and small font scales, where the body gap shrinks faster than the
/// caption line, bump it once here — a per-block-style constant, never a
/// per-caret reflow.
pub(super) fn image_gap_below(paragraph_gap: f32, caption_line_height: f32) -> f32 {
    paragraph_gap.max(IMAGE_CAPTION_GAP + caption_line_height)
}

pub(super) fn image_block_bounds_in(doc: &Document, block: usize) -> (usize, usize) {
    block_bounds_in(doc, block)
}

pub(super) fn image_block_markdown_in(doc: &Document, block: usize) -> Option<String> {
    if !matches!(doc.blocks().kind(block), BlockKind::Image { .. }) {
        return None;
    }
    let (start, end) = image_block_bounds_in(doc, block);
    let rope = doc.rope();
    let (cs, ce) = (rope.byte_to_char(start), rope.byte_to_char(end));
    let line = doc.slice_bytes(start..end);
    let spans = doc.spans().slice(cs..ce);
    let blocks = BlockMap::from_kinds(vec![doc.blocks().kind(block).clone()]);
    Some(
        strop_core::markdown::to_markdown(&line, &spans, &blocks)
            .trim_end()
            .to_owned(),
    )
}

pub(super) fn resolve_drop_anchor(doc: &Document, anchor: Option<DropAnchor>) -> Option<usize> {
    anchor.map(|anchor| {
        let clamped = anchor.byte.min(doc.len_bytes());
        if anchor.revision == doc.revision() {
            clamped
        } else {
            let line = doc.rope().byte_to_line(clamped);
            line_text_end_bytes(doc.rope(), line)
        }
    })
}

pub(super) fn shift_drop_caret(offset: usize, anchor: Option<usize>, delta: usize, len: usize) -> usize {
    if anchor.is_none_or(|anchor| offset > anchor) {
        (offset + delta).min(len)
    } else {
        offset
    }
}

/// Where a collapsed-caret Backspace/Delete press stands relative to the
/// picture walls (§5's doors table). Pure so the table is unit-testable
/// row by row; the editor supplies the caret geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageDoor {
    /// A boundary door: the first press stages the named block (ImageSel).
    Stage(usize),
    /// A wall: refused, pure no-op — the before/after stills are identical
    /// (P6; refused edits bump nothing).
    Refuse,
    /// Not a picture boundary: the ordinary delete path proceeds.
    Pass,
}

/// Backspace with a collapsed caret, against the §5 doors. `block` is the
/// caret's block, `at_start` = caret at the block's first byte,
/// `caption_empty` = the block's line holds no text.
pub(super) fn image_backspace_door(
    kinds: &[BlockKind],
    block: usize,
    at_start: bool,
    caption_empty: bool,
) -> ImageDoor {
    if !at_start {
        return ImageDoor::Pass;
    }
    match kinds.get(block) {
        // Inside the caption at its start: an empty room facing furniture
        // stages (block-removal is the only plausible intent there); a
        // caret inside the writer's own words refuses — whole-block
        // destruction is never offered from inside the text being edited
        // (§12, the Notion wall). Without this arm the legacy strip-the-
        // kind convention below would drain the picture's kind — §0's bug.
        Some(BlockKind::Image { .. }) => {
            if caption_empty {
                ImageDoor::Stage(block)
            } else {
                ImageDoor::Refuse
            }
        }
        // Any other styled block keeps today's first-press-strips-the-kind
        // convention (backspace()): a strip is not a merge, so the wall has
        // nothing to guard — the door waits one press below.
        Some(k) if !matches!(k, BlockKind::Paragraph) => ImageDoor::Pass,
        // The outside door below the picture (§5): the merge this press
        // would otherwise perform is exactly the wound.
        _ if block > 0
            && matches!(kinds.get(block - 1), Some(BlockKind::Image { .. })) =>
        {
            ImageDoor::Stage(block - 1)
        }
        _ => ImageDoor::Pass,
    }
}

/// Delete with a collapsed caret, against the §5 doors. `at_end` = caret
/// at the block's last byte.
pub(super) fn image_delete_door(kinds: &[BlockKind], block: usize, at_end: bool) -> ImageDoor {
    if !at_end {
        return ImageDoor::Pass;
    }
    if matches!(kinds.get(block), Some(BlockKind::Image { .. })) {
        // Delete at caption end: a wall (§5, unanimous §13) — prose from
        // below never climbs into a caption by keystroke, and a
        // destructive key is never repurposed as navigation.
        return ImageDoor::Refuse;
    }
    if matches!(kinds.get(block + 1), Some(BlockKind::Image { .. })) {
        // The outside door above the picture — the field repro's step 7.
        return ImageDoor::Stage(block + 1);
    }
    ImageDoor::Pass
}

/// §5's freshness ladder (R5), pure: may `key`'s press complete a staged
/// exile? `stage_hold` is the staging key whose key-up has not been seen —
/// its own presses are autorepeat and never cross the stage; any OTHER
/// deletion key is a fresh key-down by construction (a second physical
/// press of the held key is impossible without a release).
pub(super) fn exile_press_is_fresh(stage_hold: Option<&'static str>, key: &str) -> bool {
    stage_hold != Some(key)
}

/// §6's Enter-direction rule for a caret inside a caption, pure: room
/// opens ABOVE only at the start of a NON-EMPTY caption (a caret at text
/// start faces before it — §12); everywhere else — mid, end, and the
/// empty-caption collision, where "step out and keep writing" wins — the
/// ordinary split proceeds and the model's split law births the tail a
/// Paragraph (R6: no kind stamping here).
pub(super) fn caption_enter_opens_above(at_start: bool, caption_empty: bool) -> bool {
    at_start && !caption_empty
}

/// The asset's own extension names the clipboard bitmap's format (§9 copy):
/// `put_asset` ids end ".png" / ".jpg" / ".webp" — the §5b import's whole
/// output alphabet. Anything else (a legacy id) claims PNG and lets the
/// paster's own sniffer disagree.
/// The pictures whose pixels are in memory, and for whom. GPUI keeps a
/// decoded picture until it is told to drop it, and a page-sized one is some
/// 15 MB — so a surface asks for the pictures near the eye, and whatever
/// neither surface wants any more is let go.
#[derive(Default)]
pub(super) struct HeldPictures {
    pub(super) page: HashMap<String, Arc<gpui::Image>>,
    pub(super) book: HashMap<String, Arc<gpui::Image>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldFor {
    Page,
    /// The reading room.
    Book,
}

/// The pictures among `kinds`, by asset id, in document order.
pub(super) fn picture_srcs(kinds: &[BlockKind]) -> Vec<String> {
    kinds
        .iter()
        .filter_map(|kind| match kind {
            BlockKind::Image { src, .. } => Some(src.clone()),
            _ => None,
        })
        .collect()
}

impl Editor {
    /// Read the size of every picture in `srcs` not met before. One whose
    /// bytes are missing is asked for again next time.
    pub(super) fn learn_picture_sizes(&mut self, srcs: &[String]) {
        let Some(store) = &self.store else { return };
        for src in srcs {
            if !self.picture_sizes.contains_key(src)
                && let Some(size) = store.with_asset(src, strop_core::images::drawn_size)
            {
                self.picture_sizes.insert(src.clone(), size);
            }
        }
    }

    pub(super) fn picture_size(&self, src: &str) -> Option<(u32, u32)> {
        self.picture_sizes.get(src).copied().flatten()
    }

    /// Settle what one surface holds: take up `want`, keep whatever of
    /// `keep` it already had, let go of the rest. Returns the wanted
    /// pictures, and those nobody holds any more.
    #[allow(clippy::type_complexity)]
    pub(super) fn hold_pictures(
        &mut self,
        surface: HeldFor,
        want: &HashSet<String>,
        keep: &HashSet<String>,
    ) -> (Vec<(String, Arc<gpui::Image>)>, Vec<Arc<gpui::Image>>) {
        let HeldPictures { page, book } = &mut self.held_pictures;
        let mut gone = HashMap::new();
        // The room is closed: its pages are nobody's.
        if self.cold_read.is_none() {
            gone.extend(book.drain());
        }
        let (ours, theirs) = match surface {
            HeldFor::Page => (page, book),
            HeldFor::Book => (book, page),
        };
        gone.extend(ours.extract_if(|src, _| !want.contains(src) && !keep.contains(src)));
        for src in want {
            if ours.contains_key(src) || self.picture_sizes.get(src).is_none_or(Option::is_none) {
                continue;
            }
            let image = gone.remove(src).or_else(|| theirs.get(src).cloned()).or_else(|| {
                let bytes = self.store.as_ref()?.get_asset(src)?;
                Some(Arc::new(gpui::Image::from_bytes(image_format_for_src(src), bytes)))
            });
            if let Some(image) = image {
                ours.insert(src.clone(), image);
            }
        }
        gone.retain(|src, _| !ours.contains_key(src) && !theirs.contains_key(src));
        let wanted = want
            .iter()
            .filter_map(|src| Some((src.clone(), ours.get(src)?.clone())))
            .collect();
        (wanted, gone.into_values().collect())
    }

    /// No picture is held, so a page without any has nothing to settle.
    pub(super) fn holds_no_pictures(&self) -> bool {
        self.held_pictures.page.is_empty() && self.held_pictures.book.is_empty()
    }
}

/// Settle what `surface` holds from inside its prepaint: the pictures ready
/// to paint, the others on their way (the view is drawn again when one
/// arrives), the unwanted ones dropped from GPUI's cache.
pub(super) fn pictures_to_paint(
    editor: &Entity<Editor>,
    surface: HeldFor,
    want: &HashSet<String>,
    keep: &HashSet<String>,
    window: &mut Window,
    cx: &mut App,
) -> HashMap<String, Arc<RenderImage>> {
    let (wanted, gone) =
        editor.update_in_draw(cx, |editor| editor.hold_pictures(surface, want, keep));
    for image in gone {
        image.remove_asset(cx);
    }
    wanted
        .into_iter()
        .filter_map(|(src, image)| Some((src, image.use_render_image(window, cx)?)))
        .collect()
}

pub(super) fn image_format_for_src(src: &str) -> gpui::ImageFormat {
    match src.rsplit('.').next() {
        Some("jpg") | Some("jpeg") => gpui::ImageFormat::Jpeg,
        Some("webp") => gpui::ImageFormat::Webp,
        _ => gpui::ImageFormat::Png,
    }
}

/// §7's landing math, pure: the gap between blocks nearest a doc-space y.
/// `rows` are (top, height) per block, ascending. Each block's vertical
/// midline splits its gap-above from its gap-below; above the first
/// block's midline is gap 0, below the last's is the after-the-end gap
/// (== rows.len()). Also returns the insertion rule's y: the middle of
/// the inter-block gap, or a hair outside the outermost block.
pub(super) fn drop_gap_for_y(rows: &[(f32, f32)], y: f32) -> (usize, f32) {
    if rows.is_empty() {
        return (0, 0.);
    }
    let ix = rows.partition_point(|(top, h)| top + h <= y);
    let gap = match rows.get(ix) {
        Some((top, h)) if y < top + h / 2. => ix,
        Some(_) => ix + 1,
        None => rows.len(),
    };
    let rule_y = if gap == 0 {
        rows[0].0 - 3.
    } else if gap == rows.len() {
        let (top, h) = rows[gap - 1];
        top + h + 3.
    } else {
        let (atop, ah) = rows[gap - 1];
        let (btop, _) = rows[gap];
        (atop + ah + btop) / 2.
    };
    (gap, rule_y)
}
