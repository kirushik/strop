//! What travels through the clipboard and out as Markdown.

use super::*;

/// A manuscript-only Markdown export detached from the live editor so Save a
/// Copy can finish after the asynchronous path prompt. Embedded assets travel
/// with it; destination-specific relative links are written in `write_to`.
pub(super) struct MarkdownExport {
    pub(super) markdown: String,
    pub(super) assets: Vec<ExportAsset>,
}

pub(super) struct ExportAsset {
    pub(super) source_id: String,
    pub(super) file_name: String,
    pub(super) bytes: Vec<u8>,
}

pub(super) const RICH_CLIPBOARD_VERSION: u8 = 1;

/// Metadata on the clipboard's plain String entry. `text_len` is the guard
/// against clipboard managers that rewrite the visible flavor but retain our
/// private metadata. Asset ids map, in order, to sibling bitmap entries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RichClipboardEnvelope {
    pub(super) v: u8,
    pub(super) text_len: usize,
    pub(super) rich: RichPaste,
    pub(super) image_asset_ids: Vec<String>,
}

/// Read the plain flavor and, unless explicitly bypassed, its still-matching
/// private operation. Validate against the untouched clipboard bytes before
/// normalizing CRLF for insertion: a clipboard manager rewrite must make the
/// rich half ineligible, never accidentally repair its guard.
pub(super) fn clipboard_text_and_rich(
    item: &ClipboardItem,
    plain: bool,
) -> Option<(String, Option<RichPaste>)> {
    let text = item.entries.iter().find_map(|entry| match entry {
        ClipboardEntry::String(text) => Some(text),
        _ => None,
    })?;
    let rich = (!plain).then(|| {
        text.metadata.as_deref().and_then(|metadata| {
            serde_json::from_str::<RichClipboardEnvelope>(metadata).ok().filter(|payload| {
                payload.v == RICH_CLIPBOARD_VERSION && payload.text_len == text.text().len()
            }).map(|payload| payload.rich)
        })
    }).flatten();
    // Our own text comes with offsets into it: it stays as it was copied.
    let words = if rich.is_some() { text.text().clone() } else { text.text().replace("\r\n", "\n") };
    Some((words, rich))
}

impl ExportAsset {
    pub(super) fn from_untrusted_id(source_id: &str, bytes: Vec<u8>, index: usize) -> Self {
        Self {
            source_id: source_id.to_owned(),
            file_name: format!(
                "asset-{}.{}",
                index + 1,
                safe_asset_extension(source_id).to_ascii_lowercase()
            ),
            bytes,
        }
    }

    /// Put the picture into `dir` and return the name it got. A name whose
    /// file holds anything else is passed over: that folder may be someone's
    /// own, and until the Markdown itself is replaced, the last export still
    /// points at the pictures it came with.
    pub(super) fn place_in(&self, dir: &std::path::Path) -> std::io::Result<String> {
        use std::io::{ErrorKind, Write as _};
        let (stem, ext) = self.file_name.rsplit_once('.').unwrap_or((&self.file_name, "bin"));
        let mut n = 1u32;
        loop {
            let name = match n {
                1 => self.file_name.clone(),
                n => format!("{stem}-{n}.{ext}"),
            };
            let path = dir.join(&name);
            match std::fs::File::options().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    if let Err(e) = file.write_all(&self.bytes).and_then(|()| file.sync_all()) {
                        drop(file);
                        let _ = std::fs::remove_file(&path); // ours, and half-made
                        return Err(e);
                    }
                    return Ok(name);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    if std::fs::read(&path).is_ok_and(|there| there == self.bytes) {
                        return Ok(name);
                    }
                    n += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

pub(super) fn safe_asset_extension(id: &str) -> &str {
    id.rsplit_once('.')
        .map(|(_, ext)| ext)
        .filter(|ext| {
            !ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .unwrap_or("bin")
}

impl MarkdownExport {
    pub(super) fn prepare(doc: &Document, store: &Store) -> Self {
        let (text, spans, blocks) = doc.manuscript_slice();
        let markdown = strop_core::markdown::to_markdown(&text, &spans, &blocks);
        let mut seen = HashSet::new();
        let mut assets = Vec::new();
        for id in blocks.asset_refs() {
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let Some(bytes) = store.get_asset(id) else { continue };
            // The source id belongs to the document and is untrusted. Only a
            // generated basename reaches `Path::join`; the id is retained
            // solely for exact Markdown-link replacement.
            assets.push(ExportAsset::from_untrusted_id(id, bytes, assets.len()));
        }
        Self { markdown, assets }
    }

    /// `disk` is what we know of the target; a file we did not write there
    /// is refused (`is_changed_on_disk`) before anything is touched.
    pub(super) fn write_to(&self, path: &std::path::Path, disk: &mut DiskCopy) -> std::io::Result<()> {
        disk.check(path)?;
        let mut markdown = self.markdown.clone();
        if !self.assets.is_empty() {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("doc")
                .to_owned();
            let dir = path.with_file_name(format!("{stem}.assets"));
            std::fs::create_dir_all(&dir)?;
            for asset in &self.assets {
                let name = asset.place_in(&dir)?;
                let rel = format!("{stem}.assets/{name}");
                markdown = markdown
                    .replace(&format!("]({})", asset.source_id), &format!("]({rel})"));
            }
        }
        disk.write(path, markdown.as_bytes())
    }
}

impl Editor {
    /// A selection's clipboard text. A seam-spanning selection copies as the
    /// two fragments joined by ONE newline — the seam's own blank separator
    /// line is stripped (it never enters the clipboard, not even as its
    /// whitespace shadow; the pile's item-separating blank lines inside the
    /// selection stay — they are honest text). Seam-mechanics 2.
    pub(super) fn selection_text(&self, range: &Range<usize>) -> String {
        if !self.selection_spans_seam(range) {
            return self.doc.slice_bytes(range.clone());
        }
        let m = self.doc.manuscript_char_range();
        let s = self
            .doc
            .scraps_char_range()
            .unwrap_or_else(|| m.clone());
        // Positional order (tail era: manuscript above; top era: pile above).
        let (above_end, below_start) = if s.start > m.end {
            (self.doc.char_to_byte(m.end), self.doc.char_to_byte(s.start))
        } else {
            (self.doc.char_to_byte(s.end), self.doc.char_to_byte(m.start))
        };
        let above = self
            .doc
            .slice_bytes(range.start.min(above_end)..above_end.min(range.end));
        let below = self
            .doc
            .slice_bytes(below_start.max(range.start)..range.end.max(below_start));
        format!("{above}\n{below}")
    }

    /// One fragment of `clipboard_text` (§9): the plain doc slice, with
    /// every image block the range covers WHOLE swapped for its Markdown
    /// line — the travelling form, so a range copy carries pictures. A
    /// partially covered caption stays the plain fragment the writer
    /// selected (only the whole block owns the Markdown form; a partial
    /// range is just text). Prose pays one kind scan over the spanned
    /// blocks and nothing more.
    pub(super) fn clipboard_slice(&self, range: Range<usize>) -> String {
        let covered = self.covered_image_lines(&range);
        if covered.is_empty() {
            return self.doc.slice_bytes(range);
        }
        splice_image_markdown(&self.doc.slice_bytes(range.clone()), range.start, &covered)
    }

    /// `selection_text`, dressed for the pasteboard (§9): the same seam
    /// law, with every fragment passing the image splice. The find seed
    /// and every other in-app reader keep `selection_text` — the Markdown
    /// form exists for travel only.
    pub(super) fn clipboard_text(&self, range: &Range<usize>) -> String {
        if !self.selection_spans_seam(range) {
            return self.clipboard_slice(range.clone());
        }
        let m = self.doc.manuscript_char_range();
        let s = self
            .doc
            .scraps_char_range()
            .unwrap_or_else(|| m.clone());
        let (above_end, below_start) = if s.start > m.end {
            (self.doc.char_to_byte(m.end), self.doc.char_to_byte(s.start))
        } else {
            (self.doc.char_to_byte(s.end), self.doc.char_to_byte(m.start))
        };
        let above = self.clipboard_slice(range.start.min(above_end)..above_end.min(range.end));
        let below = self.clipboard_slice(below_start.max(range.start)..range.end.max(below_start));
        format!("{above}\n{below}")
    }

    /// The two clipboard flavors are born together. For ordinary live prose
    /// this records the exact source spans and block extents; seam rewriting
    /// still receives a valid guarded envelope but deliberately has no rich
    /// operation, because its visible text is not a contiguous document
    /// slice. Whole image assets are sibling bitmap entries in id order.
    pub(super) fn clipboard_item(&self, range: &Range<usize>) -> ClipboardItem {
        let text = self.clipboard_text(range);
        let mut rich = RichPaste {
            spans: Vec::new(),
            blocks: Vec::new(),
            starts_at_boundary: false,
            ends_at_boundary: false,
        };
        let mut image_asset_ids = Vec::new();
        if !self.selection_spans_seam(range) && text == self.doc.slice_bytes(range.clone()) {
            let rope = self.doc.rope();
            let first = rope.byte_to_line(range.start);
            let last = rope.byte_to_line(range.end.min(self.doc.len_bytes()));
            rich.starts_at_boundary = range.start == rope.line_to_byte(first);
            rich.ends_at_boundary = range.end == rope.line_to_byte(last);
            for block in first..=last.min(self.doc.blocks().len().saturating_sub(1)) {
                let start = rope.line_to_byte(block);
                let end = if block + 1 < rope.len_lines() {
                    rope.line_to_byte(block + 1)
                } else {
                    self.doc.len_bytes()
                };
                let covered_start = start.max(range.start);
                let covered_end = end.min(range.end);
                if covered_start >= covered_end { continue; }
                let kind = self.doc.blocks().kind(block).clone();
                let complete = range.start <= start && end <= range.end;
                if complete && let BlockKind::Image { src, .. } = &kind {
                    image_asset_ids.push(src.clone());
                }
                rich.blocks.push(ClipboardBlock {
                    range: covered_start - range.start..covered_end - range.start,
                    kind,
                    complete,
                });
            }
            let char_start = rope.byte_to_char(range.start);
            let char_end = rope.byte_to_char(range.end);
            for source in self.doc.spans().spans() {
                let start = source.range.start.max(char_start);
                let end = source.range.end.min(char_end);
                if start < end && !matches!(source.attr, InlineAttr::FootnoteRef(_)) {
                    rich.spans.push(Span {
                        range: start - char_start..end - char_start,
                        attr: source.attr.clone(),
                    });
                }
            }
        }
        let envelope = RichClipboardEnvelope {
            v: RICH_CLIPBOARD_VERSION,
            text_len: text.len(),
            rich,
            image_asset_ids: image_asset_ids.clone(),
        };
        let metadata = serde_json::to_string(&envelope).expect("clipboard payload serializes");
        let mut item = ClipboardItem::new_string_with_metadata(text, metadata);
        for id in image_asset_ids {
            if let Some(bytes) = self.store.as_ref().and_then(|s| s.get_asset(&id)) {
                item.entries.push(ClipboardEntry::Image(gpui::Image::from_bytes(
                    image_format_for_src(&id),
                    bytes,
                )));
            }
        }
        item
    }

    /// Linux PRIMARY-selection contract: any selection (mouse or keyboard)
    /// is published; middle-click pastes it. With auto_copy_selection
    /// (config), the regular clipboard gets it too — Kirill's habit.
    pub(super) fn publish_primary(&self, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            // While the past is on the page, the selection counts in ITS text.
            let item = match self.preview_selection() {
                Some(text) => ClipboardItem::new_string(text),
                None => self.clipboard_item(&self.selected_range.clone()),
            };
            if self.config.auto_copy_selection {
                cx.write_to_clipboard(item.clone());
            }
            // The PRIMARY selection is an X11/Wayland concept; gpui exposes it
            // only on Linux/BSD. macOS and Windows have no PRIMARY — the
            // regular clipboard above is the only target there.
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            cx.write_to_primary(item);
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            let _ = item;
        }
    }

    /// What is selected in the past version on the page, if one is there.
    pub(super) fn preview_selection(&self) -> Option<String> {
        let p = self.history_preview.as_ref()?;
        let range = self.selected_range.start.min(p.text.len())
            ..self.selected_range.end.min(p.text.len());
        Some(p.text.get(range).unwrap_or("").to_owned())
    }

    pub(super) fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((side_b, range)) = self.compare.selection.clone() {
            let (Some(a), Some(b)) = (
                self.compare.preview.as_ref(), self.history_preview.as_ref()) else { return };
            let text = compare_selected_text(a, b, side_b, range);
            crate::smoke::mirror_clipboard(&text);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            return;
        }
        if self.selected_range.is_empty() {
            // §9: the selected picture travels as TWO entries — the
            // Markdown line (caption + alt, the honest text form) and the
            // pixels — so elsewhere never gets a dead asset: link alone.
            if let Some(sel) = self.image_sel_live()
                && let Some(item) = self.image_clipboard_item(sel.block)
            {
                crate::smoke::mirror_clipboard_item(&item);
                cx.write_to_clipboard(item);
            }
            return;
        }
        // Copy MUST work while parked (Bug B): the writer wants to lift text out
        // of a past revision. The selection's byte offsets index the laid-out
        // text — which IS the preview while previewing — so the slice comes from
        // the preview string, not the live doc (`index_for_mouse` clamps to the
        // same source). The selection RENDERS in preview too (the reassembly's
        // surgical-rescue law), so what ctrl-c carries is what the eye saw.
        let text = match self.preview_selection() {
            Some(text) => text,
            // Live copy strips the seam from a spanning selection
            // (seam-mechanics 2 — the fragments join with one newline) and
            // carries whole-covered pictures in their Markdown form (§9).
            None => {
                let item = self.clipboard_item(&self.selected_range.clone());
                crate::smoke::mirror_clipboard_item(&item);
                cx.write_to_clipboard(item);
                return;
            }
        };
        crate::smoke::mirror_clipboard(&text);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub(super) fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        if self.selected_range.is_empty() {
            // §9 cut = copy + leave-whole: the same two entries, then the
            // block exits by the §5 whole-block door — both halves of the
            // verb in one gesture, inverse intact (P13: Put back, or paste
            // it back — either door).
            if let Some(sel) = self.resolve_image_sel()
                && let Some(item) = self.image_clipboard_item(sel.block)
            {
                crate::smoke::mirror_clipboard_item(&item);
                cx.write_to_clipboard(item);
                self.exile_image_block(sel.block, cx);
            }
            return;
        }
        // Cut = copy + delete (seam-mechanics 2): the clipboard joins a
        // spanning selection's fragments (pictures in Markdown form, §9);
        // the delete path below splits at the seam and leaves it between
        // the remnants.
        let item = self.clipboard_item(&self.selected_range.clone());
        crate::smoke::mirror_clipboard_item(&item);
        cx.write_to_clipboard(item);
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_from_clipboard(false, cx);
    }

    pub(super) fn paste_plain(&mut self, _: &PastePlain, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_from_clipboard(true, cx);
    }

    pub(super) fn paste_from_clipboard(&mut self, plain: bool, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        // The or_else is the headless-rig transport shim (see
        // smoke::clipboard_item_override) — never set outside smoke runs;
        // it now carries whole items so the rig can round-trip §9's
        // two-entry image form, not just text.
        let Some(item) = cx
            .read_from_clipboard()
            .or_else(crate::smoke::clipboard_item_override)
        else {
            return;
        };
        if plain {
            if let Some((text, _)) = clipboard_text_and_rich(&item, true) {
                self.apply_replace(None, &text, false, true, cx);
            }
            return;
        }
        // §9's gates, priced for prose: one reference pass over the
        // entries, and the image-line parse runs only when the text even
        // contains "![" — an ordinary paste pays two finds and a substring
        // scan, no allocation beyond what it always paid.
        let rich = clipboard_text_and_rich(&item, false)
            .and_then(|(words, rich)| rich.map(|rich| (words, rich)));
        let mut entries = item.entries;
        let text_entry: Option<String> = entries.iter().find_map(|e| match e {
            ClipboardEntry::String(s) => Some(s.text().replace("\r\n", "\n")),
            _ => None,
        });
        let bitmap_ix = entries
            .iter()
            .position(|e| matches!(e, ClipboardEntry::Image(_)));
        let take_bitmap = |entries: &mut Vec<ClipboardEntry>, ix: usize| -> Vec<u8> {
            match entries.swap_remove(ix) {
                ClipboardEntry::Image(img) => img.bytes,
                _ => unreachable!("bitmap_ix indexes an Image entry"),
            }
        };
        let strop_line = text_entry
            .as_deref()
            .filter(|t| t.contains("!["))
            .and_then(strop_core::markdown::parse_image_line);

        if let Some(sel) = self.image_sel_live() {
            // §4: a paste that MEANS a picture, aimed at the selected
            // picture, replaces in place — same block, caption and alt
            // untouched, one undo step. The §9 precedence still orders the
            // pixel sources: the text form's asset: hash when it resolves
            // here (no bytes touched at all), else the sibling bitmap
            // through the §5b import. Text that isn't a picture falls
            // through — apply_replace's §4 gate types it into the caption.
            if let Some(line) = &strop_line {
                if self.store.as_ref().is_some_and(|s| s.has_asset(&line.src)) {
                    self.doc.replace_image_src(sel.block, line.src.clone());
                    self.restamp_image_sel(sel.block);
                    self.mark_dirty();
                    self.sync_mutations();
                    self.bump_activity();
                    cx.notify();
                } else if let Some(ix) = bitmap_ix {
                    let bytes = take_bitmap(&mut entries, ix);
                    self.replace_selected_image_pixels(sel, bytes, cx);
                } else {
                    // A picture-shaped paste whose pixels resolve nowhere:
                    // refused, logged — a replace that cannot deliver
                    // pixels must not degrade into caption text.
                    eprintln!(
                        "strop: paste aimed at the selected picture, \
                         but its pixels resolve nowhere; nothing changed"
                    );
                }
                return;
            }
            if let Some(ix) = bitmap_ix {
                let bytes = take_bitmap(&mut entries, ix);
                self.replace_selected_image_pixels(sel, bytes, cx);
                return;
            }
        } else if let Some(line) = &strop_line {
            // §9's precedence ladder, single image line: the text form
            // wins — caption and alt come from it ALWAYS; pixels from the
            // asset store when the hash resolves in this document, else
            // from the sibling bitmap (blake3 dedupe keeps the re-import
            // byte-honest), else the paste degrades to the literal
            // Markdown line as visible text — the fall-through below.
            if self.strip.is_parked() {
                self.pulse_strip(cx);
                return;
            }
            if self.history_view.is_some() {
                return;
            }
            if self.store.as_ref().is_some_and(|s| s.has_asset(&line.src)) {
                if self.selected_range.is_empty() && self.marked_range.is_none() {
                    // The picture verb's shape (§7): its own block after
                    // the caret's, caret parked past it.
                    let (caption, spans) =
                        strop_core::markdown::caption_from_title(&line.caption);
                    let cursor = self.cursor_offset().min(self.doc.len_bytes());
                    let cursor = self.doc.insert_image_block_full(
                        cursor,
                        line.src.clone(),
                        line.alt.clone(),
                        &caption,
                        &spans,
                    );
                    self.selected_range = cursor..cursor;
                    self.selection_reversed = false;
                    self.mark_dirty();
                    self.sync_mutations();
                    self.bump_activity();
                    cx.notify();
                    return;
                }
                // Over a range selection the paste is the text verb: the
                // rebuild splice replaces the selection in one step. A
                // landing the splice can't honor (seam, wall) degrades to
                // the literal line below — visible, never silent.
                if self.paste_rebuild_lines(
                    text_entry.as_deref().unwrap_or_default(),
                    vec![(0, line.clone())],
                    cx,
                ) {
                    return;
                }
            } else if let Some(ix) = bitmap_ix {
                let bytes = take_bitmap(&mut entries, ix);
                self.import_image_with_meta(bytes, line.alt.clone(), line.caption.clone(), cx);
                return;
            }
        } else if let Some(text) = text_entry.as_deref().filter(|t| t.contains("![") && t.contains('\n')) {
            // §9's range-paste: each LINE that parses as a Strop image
            // line with a resolving asset rebuilds an image block; every
            // other line stays literal visible text (the boundary rule).
            let images = image_lines_in(text, &|src| {
                self.store.as_ref().is_some_and(|s| s.has_asset(src))
            });
            if !images.is_empty() && self.paste_rebuild_lines(text, images, cx) {
                return;
            }
        }
        if let Some((text, rich)) = &rich
            && !rich.blocks.is_empty()
            && self.image_sel_live().is_none() // words for its caption
        {
            let range = self.marked_range.clone().unwrap_or(self.selected_range.clone());
            if !self.selection_spans_seam(&range) {
                let filed = self
                    .files_itself(&range)
                    .then(|| (self.origin_quote_before(range.start), now_unix()));
                if filed.is_some() {
                    self.grave_flash = Some(Instant::now());
                    self.schedule_flash_clear(cx);
                }
                let caret = self.doc.paste_rich_over(range.clone(), text, rich, filed);
                self.selected_range = caret..caret;
                self.selection_reversed = false;
                self.marked_range = None;
                self.goal_x = None;
                self.caret_attrs.clear();
                self.mark_dirty();
                self.sync_mutations();
                self.bump_activity();
                cx.notify();
                self.reconcile_dead_anchors(cx);
                return;
            }
        }
        // The ordinary path (§9, amended with ExternalPaths import): the
        // FIRST entry decides the paste's meaning — a foreign bitmap takes
        // the bare §5b import, text pastes as text (never typographed —
        // already authored), copied file paths go to the image importer.
        // Every arm is terminal, so this is an `if`, not a loop.
        if let Some(entry) = entries.into_iter().next() {
            match entry {
                ClipboardEntry::Image(image) => {
                    self.import_image_bytes(image.bytes, cx);
                }
                ClipboardEntry::String(text) => {
                    let text = text.text().replace("\r\n", "\n");
                    self.apply_replace(None, &text, false, true, cx);
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    let mut files = Vec::new();
                    let mut refused = false;
                    for path in paths.paths() {
                        // Copied file paths arrive through the same portal
                        // door as drops — resolve before reading.
                        let path = crate::files::resolve_portal_path(path);
                        match std::fs::read(&path) {
                            Ok(bytes) => files.push(bytes),
                            Err(e) => {
                                refused = true;
                                eprintln!("strop: cannot read {}: {e}", path.display());
                            }
                        }
                    }
                    cx.spawn(async move |this, cx| {
                        let (imported, refused) = cx.background_executor().spawn(async move {
                            let mut imported = Vec::new();
                            let mut refused = refused;
                            for bytes in files {
                                match strop_core::images::import_image(bytes) {
                                    Ok(image) => imported.push(image),
                                    Err(e) => {
                                        refused = true;
                                        eprintln!("strop: {e}");
                                    }
                                }
                            }
                            (imported, refused)
                        }).await;
                        this.update(cx, |editor: &mut Editor, cx| {
                            editor.when_present(cx, move |editor, cx| {
                                editor.insert_imported_images(imported, cx);
                            });
                            if refused { editor.pulse_strip(cx); }
                        }).ok();
                    }).detach();
                }
            }
        }
    }

    /// §9's multi-line rebuild: ONE verbatim splice carries the whole
    /// paste — image lines travel as their caption text — and the image
    /// kinds, alt and caption spans stamp inside the same transaction, so
    /// undo takes the paste back in one step. Boundary separators are
    /// added by the plan so a rebuilt picture always owns its whole line
    /// (the §2 wall's insert-shape corollary: prose never fuses onto a
    /// picture). Returns false — nothing mutated — when the landing
    /// crosses a law this splice can't honor (a seam-spanning or
    /// furniture-touching selection): the caller degrades to the literal
    /// text paste, visible, never silent (recorded ruling).
    pub(super) fn paste_rebuild_lines(
        &mut self,
        text: &str,
        images: Vec<(usize, strop_core::markdown::ImageLine)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.strip.is_parked() {
            self.pulse_strip(cx);
            return true; // consumed: the past is read-only
        }
        if self.history_view.is_some() {
            return true;
        }
        let range = self
            .marked_range
            .clone()
            .unwrap_or(self.selected_range.clone());
        if self.selection_spans_seam(&range) {
            return false;
        }
        if !range.is_empty() {
            // The wall-clamped replace decomposes at furniture and lands
            // the insert elsewhere than range.start — the stamp math below
            // would misdress blocks. Degrade instead of guessing.
            let rope = self.doc.rope();
            let first = rope.byte_to_line(range.start);
            let last = rope.byte_to_line(range.end.min(self.doc.len_bytes()));
            let kinds = self.doc.blocks().kinds();
            if kinds[first..=last.min(kinds.len().saturating_sub(1))]
                .iter()
                .any(BlockKind::is_furniture)
            {
                return false;
            }
        }
        let rope = self.doc.rope();
        let at_line_start = range.start == 0
            || strop_core::lines::is_break(rope.char(rope.byte_to_char(range.start) - 1));
        let at_line_end = range.end < self.doc.len_bytes()
            && strop_core::lines::is_break(rope.char(rope.byte_to_char(range.end)));
        let (final_text, stamps) =
            plan_image_line_rebuild(text, images, at_line_start, at_line_end);
        if self.files_itself(&range) {
            let quote = self.origin_quote_before(range.start);
            self.doc.replace_to_graveyard(range.clone(), &final_text, true, quote, now_unix());
            self.grave_flash = Some(Instant::now());
            self.schedule_flash_clear(cx);
        } else {
            self.doc.edit_bytes_verbatim(range.clone(), &final_text);
        }
        let base_line = self.doc.rope().byte_to_line(range.start);
        for (line_ix, line, spans) in &stamps {
            let block = base_line + line_ix;
            self.doc.set_block_kind_in_current_tx(
                block,
                BlockKind::Image {
                    src: line.src.clone(),
                    alt: line.alt.clone(),
                },
            );
            let cap_start = self.doc.rope().line_to_char(block);
            for s in spans.spans() {
                self.doc.format_in_current_tx(
                    cap_start + s.range.start..cap_start + s.range.end,
                    s.attr.clone(),
                    true,
                );
            }
        }
        let caret = (range.start + final_text.len()).min(self.doc.len_bytes());
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        self.mark_dirty();
        self.sync_mutations();
        self.bump_activity();
        cx.notify();
        // A replaced range may have carried margin anchors, exactly like
        // any other structural removal.
        self.reconcile_dead_anchors(cx);
        true
    }

    pub(super) fn on_middle_click(&mut self, ev: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // freedesktop PRIMARY contract: middle button pastes the primary
        // selection (never the clipboard) at the click position. PRIMARY is
        // X11/Wayland-only (gpui exposes read_from_primary on Linux/BSD); on
        // macOS/Windows middle-click carries no paste, so this is a no-op.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            let Some(text) = cx.read_from_primary().and_then(|item| item.text()) else {
                return;
            };
            let (ix, _) = self.index_for_mouse(ev.position);
            // A middle-click is a click elsewhere: plain decay (§4), BEFORE
            // the caret lands — with the state left live, apply_replace's
            // §4 typing gate re-aimed the paste at the caption's end / the
            // door caret instead of the click point ("dropped, never
            // re-aimed", §5).
            if self.image_sel.is_some() {
                self.decay_image_sel();
            }
            self.selected_range = ix..ix;
            self.selection_reversed = false;
            let text = text.replace("\r\n", "\n");
            // PRIMARY is text-only, but a Strop image-spanning selection
            // published its Markdown form (§9) — the same rebuild law as
            // ctrl-v applies, so the two paste doors agree; anything that
            // doesn't resolve stays literal visible text as ever.
            if text.contains("![") {
                let images = image_lines_in(&text, &|src| {
                    self.store.as_ref().is_some_and(|s| s.has_asset(src))
                });
                if !images.is_empty() && self.paste_rebuild_lines(&text, images, cx) {
                    return;
                }
            }
            self.apply_replace(None, &text, false, true, cx);
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let _ = (ev, cx);
    }
}

/// §9's range-copy serialization, pure: swap each whole-covered image
/// line inside a copied slice for its Markdown form. `images` are
/// (doc byte range of the line's text, Markdown form), ascending and
/// inside `range_start..range_start + slice.len()` by construction.
pub(super) fn splice_image_markdown(
    slice: &str,
    range_start: usize,
    images: &[(Range<usize>, String)],
) -> String {
    let mut out = String::with_capacity(slice.len());
    let mut at = 0usize;
    for (r, md) in images {
        out.push_str(&slice[at..r.start - range_start]);
        out.push_str(md);
        at = r.end - range_start;
    }
    out.push_str(&slice[at..]);
    out
}

/// §9's range-paste classification, pure: the lines of a normalized paste
/// that parse as Strop image lines AND whose src resolves through the
/// caller's oracle — only those rebuild; a non-resolving image line stays
/// literal visible text (the boundary rule). Indices are line numbers
/// (`strop_core::lines`), matching `plan_image_line_rebuild`'s.
pub(super) fn image_lines_in(
    text: &str,
    resolves: &dyn Fn(&str) -> bool,
) -> Vec<(usize, strop_core::markdown::ImageLine)> {
    strop_core::lines::split(text)
        .enumerate()
        .filter(|(_, l)| l.contains("!["))
        .filter_map(|(ix, l)| strop_core::markdown::parse_image_line(l).map(|il| (ix, il)))
        .filter(|(_, il)| resolves(&il.src))
        .collect()
}

/// §9's multi-line rebuild plan, pure: each rebuilding image line is
/// swapped for its caption TEXT (title → text + spans through the one
/// importer), and the wall's boundary separators are added so a rebuilt
/// picture owns its whole line — a leading image line gets its own line
/// start when the landing sits mid-line (`at_line_start` false), a
/// trailing one its own line end when nothing closes the line at the
/// landing's end (`at_line_end` false — which is also how a picture
/// landing last in the document earns its trailing empty paragraph, §7).
/// Returns the final insert text and (FINAL line index, parsed line,
/// caption spans) stamps.
pub(super) fn plan_image_line_rebuild(
    text: &str,
    images: Vec<(usize, strop_core::markdown::ImageLine)>,
    at_line_start: bool,
    at_line_end: bool,
) -> (
    String,
    Vec<(usize, strop_core::markdown::ImageLine, SpanSet)>,
) {
    let mut lines: Vec<String> = strop_core::lines::split(text).map(str::to_owned).collect();
    let last_line = lines.len() - 1;
    let first_is_img = images.iter().any(|(ix, _)| *ix == 0);
    let last_is_img = images.iter().any(|(ix, _)| *ix == last_line);
    let shift = usize::from(first_is_img && !at_line_start);
    let mut stamps = Vec::with_capacity(images.len());
    for (ix, line) in images {
        let (caption, spans) = strop_core::markdown::caption_from_title(&line.caption);
        lines[ix] = caption;
        stamps.push((ix + shift, line, spans));
    }
    // The breaks between lines are the writer's own: a hard break stays one.
    let mut final_text = String::with_capacity(text.len());
    let mut at = 0;
    for (range, line) in strop_core::lines::ranges(text).zip(&lines) {
        final_text.push_str(&text[at..range.start]);
        final_text.push_str(line);
        at = range.end;
    }
    if shift == 1 {
        final_text.insert(0, '\n');
    }
    if last_is_img && !at_line_end {
        final_text.push('\n');
    }
    (final_text, stamps)
}
