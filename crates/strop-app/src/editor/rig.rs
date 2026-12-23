//! Fixtures and probes for the smoke rig (`smoke.rs`): what it seeds, does
//! and reads back. Nothing here is reachable from a writer's hands.

use super::*;

/// A tiny deterministic PNG for the rig (`seed:image`): 8-bit RGB, zlib
/// STORED blocks — a few honest lines instead of an encoder dependency.
/// `f` maps (x, y) to a pixel, so seeds draw gradients that make scaling
/// and cropping errors visible on a screenshot.
pub(super) fn debug_png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    // Raw scanlines: filter byte 0, then RGB per pixel.
    let mut raw = Vec::with_capacity((h * (1 + w * 3)) as usize);
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            raw.extend_from_slice(&f(x, y));
        }
    }
    // zlib stream: header, STORED deflate blocks, adler32 of the raw data.
    let mut z = vec![0x78, 0x01];
    for (i, chunk) in raw.chunks(65535).enumerate() {
        z.push(((i + 1) * 65535 >= raw.len()) as u8); // BFINAL on the last
        z.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    let adler = {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in &raw {
            a = (a + byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    };
    z.extend_from_slice(&adler.to_be_bytes());

    fn crc32(data: &[u8]) -> u32 {
        let mut c: u32 = !0;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_input = tag.to_vec();
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit depth, RGB, no interlace
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

/// `seed:legacy` prose: exactly `words` words of placeholder text, broken into
/// ~40-word paragraphs so a checkpoint state reads like a real draft. Its word
/// count is `words` and its char count is deterministic — the strip's legacy
/// axis (extent = |Δwords|, envelope = chars) is reproducible in the rig.
pub(super) fn seed_prose(words: usize) -> String {
    const POOL: [&str; 13] = [
        "the", "ferry", "held", "its", "line", "against", "the", "dark", "water", "and", "the",
        "far", "shore",
    ];
    let mut out = String::new();
    for i in 0..words {
        out.push_str(POOL[i % POOL.len()]);
        if (i + 1) % 40 == 0 && i + 1 < words {
            out.push_str("\n\n");
        } else if i + 1 < words {
            out.push(' ');
        }
    }
    out
}

pub(super) fn novel_prose() -> String {
    let mut paragraphs = Vec::new();
    paragraphs.push("At first light Mara found the blue oar standing upright in the mud, though the tide had gone out before dawn and no boat had crossed the inlet.".to_owned());
    for i in 1..43 {
        let body = if i % 7 == 0 {
            format!("Bell {i}. The sound stopped short.")
        } else if i % 3 == 0 {
            format!("Along reach {i}, the ferry nosed through rain while Mara counted the lamps on the far bank, losing one whenever the reeds bent across her view.")
        } else {
            format!("Reach {i} kept its own weather. The passengers spoke quietly of ropes, salt, and the road beyond the landing, while the old engine worried at the current without gaining ground.")
        };
        paragraphs.push(body);
    }
    paragraphs.insert(22, "At the manuscript's middle, the brass compass began pointing inland.".to_owned());
    paragraphs.push("FINAL LANTERN: when the last passenger stepped ashore, Mara left the blue oar across the empty bench and watched the ferry answer the turning tide alone.".to_owned());
    paragraphs.join("\n\n")
}

impl Editor {
    /// Footnote click targets for the smoke harness, in window coordinates:
    /// every in-text ref mark, every def-marker gutter, every zone row's
    /// text origin (marker sits 24px left of it).
    pub fn debug_footnotes(&self) -> String {
        let Some(frame) = self.last_frame.as_ref() else {
            return "no-frame".into();
        };
        let rope = self.doc.rope();
        let origin = frame.bounds.origin;
        let mut out = String::new();
        for s in self.doc.spans().spans() {
            let InlineAttr::FootnoteRef(id) = &s.attr else {
                continue;
            };
            let (bs, be) = (
                rope.char_to_byte(s.range.start),
                rope.char_to_byte(s.range.end),
            );
            let Some(par) = frame
                .paragraphs
                .iter()
                .find(|p| p.range.start <= bs && be <= p.range.end)
            else {
                continue;
            };
            let line = par.line_of(bs - par.range.start, true);
            let x0 = par.x_for(bs - par.range.start, line);
            let x1 = par.x_for(be - par.range.start, line);
            let y = par.top + par.text_top + par.line_height * (line as f32)
                + par.line_height / 2.
                - frame.scroll_top;
            out += &format!(
                "ref {id} @{:.0},{:.0}\n",
                f32::from(origin.x + (x0 + x1) / 2.),
                f32::from(origin.y + y)
            );
        }
        for (ix, kind) in self.doc.blocks().kinds().iter().enumerate() {
            let BlockKind::FootnoteDef { id } = kind else {
                continue;
            };
            let Some(par) = frame.paragraphs.get(ix) else {
                continue;
            };
            let y = par.top + par.line_height / 2. - frame.scroll_top;
            out += &format!(
                "def {id} @{:.0},{:.0}\n",
                f32::from(origin.x + par.indent / 2.),
                f32::from(origin.y + y)
            );
        }
        let bounds_map = self.zone_row_bounds.borrow();
        let mut rows: Vec<_> = bounds_map.iter().collect();
        rows.sort_by_key(|(ix, _)| **ix);
        for (ix, b) in rows {
            out += &format!(
                "zone {ix} @{:.0},{:.0} w={:.0}\n",
                f32::from(b.origin.x),
                f32::from(b.center().y),
                f32::from(b.size.width)
            );
        }
        out
    }

    /// One-line JSON snapshot of the layer stack for the smoke harness
    /// (H1, `dump:ui`). Overlays list topmost first — the §0.6 Esc order.
    pub fn debug_ui_dump(&self, window: &Window, cx: &App) -> String {
        let mut overlays: Vec<&str> = Vec::new();
        if self.ai_settings.is_some() {
            overlays.push("ai_settings");
        }
        if self.omni.input.is_some() {
            overlays.push("palette");
        }
        // Key on the RENDER gate, not the bare predicate (V9b): a settled
        // selection scrolled off-screen passes `flanks_visible` but paints
        // nothing, so `flank_layout` (which folds in the geometry) is the honest
        // signal — matching what `render_selection_popover` actually draws.
        if self.flank_layout(window).is_some() {
            overlays.push("popover");
        }
        if self.omni.replace_input.is_some() {
            overlays.push("replace");
        }
        if self.history_view.is_some() {
            overlays.push("history");
        }
        if self.strip.open {
            overlays.push("strip");
        }
        // Every live single-line field, so "focused" can name its context.
        let mut fields: Vec<Entity<TextField>> = Vec::new();
        if let Some(panel) = &self.ai_settings {
            fields.extend([
                panel.base_url.clone(),
                panel.api_key.clone(),
                panel.model.clone(),
            ]);
        }
        fields.extend(self.omni.input.clone());
        fields.extend(self.omni.replace_input.clone());
        fields.extend(self.doc_rename_input.clone());
        fields.extend(self.focus.input().cloned());
        fields.extend(self.rename_input.as_ref().map(|(_, i)| i.clone()));
        fields.extend(self.alt_input.as_ref().map(|(_, i)| i.clone()));
        fields.extend(self.link_input.as_ref().map(|(_, i)| i.clone()));
        fields.extend(self.goal_input.clone());
        fields.extend(self.cold_read.as_ref().and_then(|cr| cr.input.clone()));
        let focused_field = fields
            .iter()
            .find(|f| f.read(cx).focus_handle.is_focused(window));
        let focused = focused_field.map_or_else(
            || {
                // The reading room's desk holds its own focus (F8's rig bit).
                if self
                    .cold_read
                    .as_ref()
                    .is_some_and(|cr| cr.focus_handle.is_focused(window))
                {
                    "ColdRead"
                } else {
                    "Editor"
                }
            },
            |f| f.read(cx).debug_caret().0,
        );
        let focused_input_text = focused_field.map(|f| f.read(cx).content.clone());
        // The focused field's caret + selection as CHAR indices, so the smoke
        // rig can assert mouse/keyboard selection behavior (not just eyeball it).
        let (field_cursor, field_sel) = focused_field
            .map(|f| {
                let (_, cursor, sel) = f.read(cx).debug_caret();
                (Some(cursor), Some(sel))
            })
            .unwrap_or((None, None));
        let doc_hash = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            self.doc.text().hash(&mut hasher);
            format!("{:016x}", hasher.finish())
        };
        // Margin layout, so the rig can assert the invariants the proptests cover
        // only in the pure layer — at the integration level, against a real frame:
        // no two VISIBLE cards overlap (the never-overlap rule); a selected card
        // is actually in the visible set (the displacement fix); and the pill
        // counts are what the lane reports. `null` when there is no frame yet.
        // Scraps latch/chip/count bits, hoisted out of the json! call below
        // (the macro's recursion budget is finite and the dump is large).
        let latched = self.excursion.is_some();
        let caret_scraps = self.caret_in_scraps();
        let scraps_words = self.scraps_word_count();
        let scraps_chip_exists = matches!(
            self.doc.boundary(),
            Some((strop_core::document::BoundaryEra::Tail, _))
        );
        let scraps_chip_hidden = self.scraps_region_on_screen();
        let chip_pulse = self.chip_pulse.is_some();
        let count_label = self.count_label();
        let prov_visible = self
            .prov_rest
            .is_some_and(|(_, since)| since.elapsed() >= PROV_REST_DELAY);
        let park_ghost = self.park_ghost.is_some();
        // The reading room, hoisted into a `let` like `margin` (the json!
        // macro's recursion budget is finite and the dump is large).
        let coldread = self.cold_read.as_ref().map(|cr| {
            let page_hyphens = cr
                .book
                .pages
                .get(cr.page)
                .map(|p| {
                    p.items
                        .iter()
                        .filter(|i| {
                            matches!(i, crate::bookpage::PageItem::Line(l) if l.ends_hyphen)
                        })
                        .count()
                })
                .unwrap_or(0);
            let lane = self
                .doc
                .notes()
                .notes()
                .iter()
                .filter(|n| n.status == NoteStatus::Open && cr.reactions.contains(&n.id))
                .count();
            let last_body = cr.reactions.last().and_then(|id| {
                self.doc.notes().notes().iter().find(|n| n.id == *id).map(|n| n.body.clone())
            });
            let p1: String = cr.text.chars().take(24).collect();
            serde_json::json!({
                "open": true,
                "pages": cr.book.pages.len(),
                "page": cr.page,
                "source": match &cr.source {
                    ColdReadSource::Live => "live",
                    ColdReadSource::Past { .. } => "past",
                },
                "pulse": cr.pulse.is_some_and(|t| {
                    t.elapsed() < Duration::from_millis(STRIP_PULSE_MS)
                }),
                "words": cr.words,
                "lane": lane,
                "last_body": last_body,
                "sel": cr.selection.as_ref().map(|s| [s.start, s.end]),
                "input": cr.input.is_some(),
                "hyphens": page_hyphens,
                "p1": p1,
                // "The most recent flip entered WITH a fade" — stable
                // against the rig racing the 120ms window; reduce_motion
                // and rapid flips never set flip_at at all.
                "fading": cr.flip_at.is_some(),
                "lane_shown": cr.geom.lane,
            })
        });
        let checkpoints = self.store.as_ref().map_or(0, |s| s.checkpoints().len());
        let margin = self.last_frame.as_ref().map(|_| {
            let layout = self.margin_cards(true);
            let mut spans: Vec<(f32, f32)> =
                layout.cards.iter().map(|c| (c.top, c.height)).collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            let overlap = spans.windows(2).any(|w| w[0].0 + w[0].1 > w[1].0 + 0.5);
            serde_json::json!({
                "visible": layout.cards.len(),
                "above": layout.above.len(),
                "below": layout.below.len(),
                "overlap": overlap,
                "has_active": self.focus.active_id().is_some(),
                "active_visible": layout.cards.iter().any(|c| c.active),
                "min_top": layout.cards.iter().map(|c| c.top)
                    .min_by(|a, b| a.total_cmp(b)),
                "floor": self.margin_card_floor(),
                // Receded one-line cards (over the full-size budget) — visible
                // counts them too: they are IN the lane, just smaller.
                "collapsed": layout.cards.iter().filter(|c| c.collapsed).count(),
            })
        });
        serde_json::json!({
            "overlays": overlays,
            "focused": focused,
            "scroll_y": f32::from(self.scroll_top),
            "doc_chars": self.doc.rope().len_chars(),
            "doc_hash": doc_hash,
            "focused_input_text": focused_input_text,
            "field_cursor": field_cursor,
            "field_sel": field_sel,
            "margin": margin,
            // The omnibox results list (palette-scroll): `selected` is the
            // highlighted row, `rows` the list length, `scroll_y`/`max_scroll_y`
            // the list's own scroll (not the document's) — the rig asserts
            // keyboard nav past the fold actually moves this, and that mouse
            // wheel still does too. `null` when the omnibox is closed.
            "omni": self.omni.input.as_ref().map(|_| {
                // The find split (scopes-search 2): the announced
                // "N in the piece · M in scraps" halves, as data.
                let (piece, scraps, capped) = self.find_split(&self.omni_match_ranges());
                serde_json::json!({
                    "selected": self.omni.selected,
                    "rows": self.omni_rows(&self.omni.query).len(),
                    "scroll_y": f32::from(self.omni.scroll.offset().y),
                    "max_scroll_y": f32::from(self.omni.scroll.max_offset().y),
                    "find_piece": piece,
                    "find_scraps": scraps,
                    "find_capped": capped,
                })
            }),
            // A completed pass parked behind the reveal clock (mid-burst
            // arrival) — the rig asserts park-then-land timing against this.
            "ai_deferred": self.ai.deferred.is_some(),
            // Cards still inside their entrance fade — the rig asserts the
            // fade lifecycle (marked at landing, cleared right after).
            "appearing": self.lane.appearing.len(),
            // Exit-fade ghosts of just-resolved cards (same lifecycle checks).
            "departing": self.lane.departing.len(),
            // Re-pack slides in flight — the rig asserts a resolve in a
            // crowded lane MOVES the survivors (then settles), and that a
            // scroll clears all motion instantly. `lane.moves_started` is the
            // session-monotonic total, immune to the dump racing the 200ms
            // flight on a cold launch.
            "moving": self.lane.moving.len(),
            "moves_started": self.lane.moves_started,
            "reduce_motion": self.config.reduces_motion(),
            // The editor button's face + the state it's a priority over, so the
            // rig can assert the transitions (seed:deliver → cooking → ready →
            // reading) and the door law (open menu while drafting rests cards).
            "editor_btn": {
                "face": self.editor_face().token(),
                "open": !self.drafting,
                "cooking": matches!(self.ai.status, Some(AiStatus::Running { .. })),
                "ready": self.ai.deferred.is_some(),
                "empty_unack": self.ai.empty_result.as_ref()
                    .is_some_and(|result| result.unacknowledged),
                "last_result": self.ai.empty_result.as_ref()
                    .map(|result| format!("{}/0", result.kind.mode_str())),
                "menu_cancel": self.editor_menu_open
                    && matches!(self.ai.status, Some(AiStatus::Running { .. })),
                "recovery": self.ai_recovery_visible(),
                "margin_floor": self.margin_floor(),
                "open_count": self.open_query_count(),
            },
            // The history strip (P1). `bakes` is session-monotonic — the
            // stability-law assertion: scrubbing must NEVER bump it (only open
            // and Restore do). Everything else is scrub state the rig checks.
            "strip": self.strip.bake.as_ref().map(|b| serde_json::json!({
                "open": self.strip.open,
                "pos_ms": self.strip.pos_ms,
                "parked": self.strip.parked,
                "runs": self.doc.journal().runs.len(),
                "events": self.doc.journal().events.len(),
                "stations": b.stations.len(),
                "threads": b.threads.len(),
                "thread_pts": b.threads.iter().flat_map(|thread| &thread.segments)
                    .map(Vec::len).sum::<usize>(),
                "diamonds": b.threads.iter().filter(|thread| thread.uncertain_start).count(),
                "past_cards": if self.strip.parked { self.strip.past_margin().len() } else { 0 },
                "station_hits": self.strip_ui.station_hits.borrow().len(),
                "blue_oar_ms": b.stations.iter().find(|s| s.label == "Blue oar")
                    .map(|s| s.at_ms),
                "labels": b.stations.iter().filter(|s| s.show)
                    .map(|s| s.label.clone()).collect::<Vec<_>>(),
                "well_durations": b.well_data.iter()
                    .map(|w| w.label.clone()).collect::<Vec<_>>(),
                "saved_scroll": self.strip.saved_scroll,
                "live_scroll": f32::from(self.scroll_top),
                "max_scroll": self.last_frame.as_ref().map(|f| f32::from(f.max_scroll())),
                "focused_past_card": self.past_card_focus.map(|(id, _)| id),
                "past_card_y": self.strip.parked.then(|| {
                    let frame = self.last_frame.as_ref()?;
                    let preview = self.history_preview.as_ref()?;
                    let card = self.past_cards_at(self.strip.pos_ms).into_iter()
                        .find(|c| c.anchor.is_some())?;
                    let rope = ropey::Rope::from_str(&preview.text);
                    let byte = rope.char_to_byte(card.anchor?.start.min(rope.len_chars()));
                    frame.position_of(byte, false)
                        .map(|p| f32::from(p.y - frame.scroll_top))
                }).flatten(),
                "compare_a_offset": -f32::from(self.compare.scroll_a.offset().y),
                "compare_b_offset": -f32::from(self.compare.scroll_b.offset().y),
                "compare_a_max": f32::from(self.compare.scroll_a.max_offset().y),
                "compare_b_max": f32::from(self.compare.scroll_b.max_offset().y),
                "gutter_regions": self.compare.alignment.borrow().as_ref()
                    .map_or(0, |(_, _, marks)| marks.len()),
                // Coverage witnesses: marks must single out paragraphs, not
                // wash the column — the rig asserts marked_b < b_paras (a
                // quiet middle survives the diff).
                "gutter_marked_b": self.compare.alignment.borrow().as_ref()
                    .map_or(0, |(_, _, marks)| marks.iter()
                        .filter(|m| m.new_par.is_some()).count()),
                "gutter_b_paras": self.history_preview.as_ref()
                    .map(|p| strop_core::lines::split(&p.text).count()),
                "past_stamps": self.past_stamps.get(),
                "words_at": self.strip.words_at,
                "bakes": self.strip.bakes,
                // Axis width in working px — non-zero even for a LEGACY era
                // (checkpoints only), the merged-axis assertion (Bug A).
                "work": b.timeline.total_work,
                // The parked banner is up (mode indicator) and, when a refused
                // edit is mid-flash, the pulse is live — both MODEL bits (Bug B).
                "banner": self.strip.parked,
                "pulse": self.strip_ui.pulse.is_some(),
            })),
            // What is ON GLASS, not what the document holds: the painted
            // frame's paragraph count. The stale-preview regression
            // (2026-07-16, field report) had a closed strip keep painting
            // the past — the reuse cache lacked preview identity, so the
            // preview frame answered for the live key. The rig asserts the
            // count round-trips across park → close.
            "frame_paras": self.last_frame.as_ref().map(|f| f.paragraphs.len()),
            // Floor-law witnesses: at max scroll the clearance below the
            // painted content is line_h (breathing) + 24 (the floor's own
            // clearance); the rig asserts floor_gap - line_h >= 24, which
            // dies with the `+ px(24.)` in TextFrame::max_scroll.
            "floor_gap": self.last_frame.as_ref().map(|f|
                f32::from(f.viewport_height - f.content_height + f.scroll_top)),
            "line_h": self.last_frame.as_ref().map(|f| f32::from(f.line_height)),
            // Presentation gate: the margin lane + rail render only when no
            // history surface is previewing (review H36) and the reading
            // room is down — the model above is ungated, so the rig asserts
            // THIS bit for hide/show.
            "margin_hidden": self.history_view.is_some() || self.strip.is_parked()
                || self.cold_read.is_some(),
            // The reading room (impl 05 Wave B) + the checkpoint census the
            // entry/exit round-trip asserts against.
            "coldread": coldread,
            "checkpoints": checkpoints,
            // Scraps: the pile's block count (0 = no seam; era-aware — the
            // key keeps its name so rig assertions carry), the seam's block
            // index, the graveyard entry count, and the MANUSCRIPT-only word
            // count (the pile excluded — one scope law).
            "compost_blocks": match self.doc.boundary() {
                Some((strop_core::document::BoundaryEra::Tail, b)) =>
                    self.doc.blocks().len().saturating_sub(b + 1),
                Some((strop_core::document::BoundaryEra::Top, b)) => b,
                None => 0,
            },
            "seam": self.doc.scrap_line(),
            "grave_entries": self.doc.graveyard().len(),
            // Arrival/exile blinks (one-shot), and the open-card census so the
            // rig can watch a dangling note migrate (writer notes drop, the
            // compost gains an item) or a dead diagnosis close (Bug C).
            "compost_flash": self.arrival_flash.is_some(),
            "grave_flash": self.grave_flash.is_some(),
            "open_notes": self.doc.notes().open().filter(|n| n.kind == NoteKind::Note).count(),
            "open_diagnoses": self.doc.notes().open().filter(|n| n.kind == NoteKind::Diagnosis).count(),
            // Presentation gate: the sticky footer bar "unsticks into the section
            // header" once the tail section is on screen (asides.md §3) — the rig
            // asserts THIS bit for the bar's hide/show, like `margin_hidden`.
            "grave_bar_hidden": self.grave_tail_on_screen(),
            "manuscript_words": self.manuscript_word_count(),
            // The excursion latch + both-ends memory (scopes-search 1), the
            // caret's region, the footer chips' existence/hide bits, and the
            // caret-scoped count label — the rig's latch/chip assertions
            // read these (hoisted above: the json! macro has a depth budget).
            "latched": latched,
            "pile_end": self.pile_end,
            "caret_scraps": caret_scraps,
            "scraps_words": scraps_words,
            "scraps_chip_exists": scraps_chip_exists,
            "scraps_chip_hidden": scraps_chip_hidden,
            "chip_pulse": chip_pulse,
            "count_label": count_label,
            "prov_visible": prov_visible,
            "park_ghost": park_ghost,
            "sel": [self.selected_range.start, self.selected_range.end],
            // The selection flanks (docs/impl/03-flanks.md §3): presence of each
            // (`left` false only under a history surface; `right` false for a
            // compost-rail selection or a narrow lane) and the lane `y` the right
            // menu pins to. `null` when there's no live selection to flank.
            "flanks": self.flank_layout(window).map(|l| serde_json::json!({
                "left": !matches!(l.gate.left, FlankLeft::None),
                "right": l.gate.right,
                "link": self.link_input.is_some(),
                "y": l.right_top,
            })),
        })
        .to_string()
    }

    /// Cursor geometry for the smoke harness: byte offset, paragraph index,
    /// wrapped-line index within the paragraph, and x position.
    /// Rig-only: inject a dense cluster of demo diagnosis cards so the visual
    /// rig can exercise the margin lane (overlap packing, z-order, active-pin)
    /// without a live AI pass. Quotes are written to match the seed fixture's
    /// text; the middle card is activated. Driven by the `seed:diag` smoke
    /// token — never reached outside a STROP_SMOKE run.
    pub fn debug_seed_notes(&mut self, cx: &mut Context<Self>) {
        use strop_core::diagnose::to_annotations;
        let anns =
            to_annotations(&self.doc.text(), Self::demo_diagnoses(), self.doc.notes(), 0, 0);
        self.doc.add_diagnoses(anns);
        self.drafting = false; // reviewing: the editor's cards are shown
        if let Some(n) = self.doc.notes().open().nth(2) {
            self.focus = CardFocus::Selected(n.id);
        }
        self.mark_dirty();
        cx.notify();
    }

    /// The four demo diagnoses the rig seeds deliver (anchored to the
    /// tutorial/fixture quotes) — shared so every seed path flags the same
    /// passages.
    pub(super) fn demo_diagnoses() -> Vec<strop_core::diagnose::Diagnosis> {
        use strop_core::diagnose::Diagnosis;
        [
            ("sold his shadow", "buried lede",
             "The strongest image of the piece opens it — do you want it spent in the first clause, or held?"),
            ("quiet thing", "ambiguous shorthand",
             "'quiet' reads as calm here, not silent — are you sure the reader lands where you mean?"),
            ("dogs had begun to growl", "vague mechanism",
             "the four 'There was' sentences are doing the work of the 'but also' — do you want the reader to feel that strain, or is it leaking?"),
            ("children, who notice everything", "telling not showing",
             "'not only' promises a 'but also' the list never grammatically completes — is the incompletion intentional?"),
        ]
        .into_iter()
        .map(|(q, p, query)| Diagnosis {
            quote: q.into(),
            problem: p.into(),
            query: query.into(),
            level: "line".into(),
        })
        .collect()
    }

    /// Rig hook (`resolve:first`): resolve the first open note through the
    /// real `set_note_status` path — instant model commit, exit-fade ghost —
    /// without depending on the done-button's pixel position (the button's
    /// hit-test is ordinary gpui listener machinery the click checks already
    /// cover; the class under test here is the ghost lifecycle).
    pub fn debug_resolve_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.doc.notes().open().next().map(|n| n.id);
        if let Some(id) = first {
            self.set_note_status(id, NoteStatus::Done, window, cx);
        }
    }

    /// Rig hook (`resolve:last`): resolve the NEWEST open note. In a crowded
    /// seeded lane that is the bottom full-size card — resolving it frees a
    /// budget slot, a receded card expands, and the run below shifts: the
    /// deterministic re-pack the motion checks need. (resolve:first hits the
    /// oldest card, already receded to a one-liner at its own anchor — its
    /// departure legitimately moves nothing.)
    pub fn debug_resolve_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.doc.notes().open().last().map(|n| n.id);
        if let Some(id) = last {
            self.set_note_status(id, NoteStatus::Done, window, cx);
        }
    }

    /// Rig hook (`seed:aside`): a fixture with BOTH piles — Scraps (one
    /// parked item, at the TAIL now) and a graveyard (one filed cut).
    /// Replaces the doc so the geometry is deterministic, then drives the
    /// real verbs.
    pub fn debug_seed_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.doc.len_bytes();
        self.doc.edit_bytes(
            0..len,
            "A scrap note to keep for later.\nThe manuscript opens here with its real first line.\nAnd a second manuscript sentence long enough — comfortably over the eighty-character graveyard cut threshold — to file automatically.",
        );
        self.sync_mutations();
        self.word_count = self.manuscript_word_count();
        // Park the first paragraph → births the seam at the tail.
        let end0 = self.doc.rope().line_to_byte(1).saturating_sub(1);
        self.selected_range = 0..end0;
        self.set_aside(&SetAside, window, cx);
        // Send the LAST MANUSCRIPT paragraph (well over the threshold) → a
        // graveyard entry. After the flip the pile trails the manuscript, so
        // the exile target is the manuscript's last block, not the doc's.
        let m = self.doc.manuscript_char_range();
        let end = self.doc.char_to_byte(m.end);
        let last_line = self.doc.rope().byte_to_line(end.saturating_sub(1));
        let start = self.doc.rope().line_to_byte(last_line);
        self.selected_range = start..end;
        self.send_to_graveyard(&SendToGraveyard, window, cx);
        cx.notify();
    }

    /// Rig hook (`seed:demo`): a rich Scraps fixture for the visual rig —
    /// the manuscript FIRST, then three scraps at the tail (separators +
    /// seam mark), and two graveyard entries: an older short one (receded)
    /// and a newest multi-paragraph one (rendered full).
    pub fn debug_seed_demo(&mut self, cx: &mut Context<Self>) {
        let len = self.doc.len_bytes();
        // The manuscript (blocks 0..4), the seam (block 4), then three
        // scraps separated by blank lines. Building it directly keeps the
        // fixture deterministic.
        self.doc.edit_bytes(
            0..len,
            "Mara took the night crossing because the day boats were full of people who still believed the far shore existed.\nThe stowaway appeared on the third night, casting two shadows in the single running light.\nThe dockmaster's daughter kept a ledger of everything the river had taken.\nThe customs officer had a theory about the fog, and he told it to anyone who would listen: that it was the river forgetting its banks, one memory at a time.\n\nPremise B (dead): generation ship, mutiny in cold storage.\n\nENDING \u{2014} she stays; the ferry leaves without her, and the light on the water is the last line.\n\n\u{201C}Salt on the railing like the river had been chewing it.\u{201D}\n\nHe had charts. He had dates. Nobody would ever listen to a word of it.",
        );
        self.doc.set_scrap_line(Some(4)); // blocks 5.. = the Scraps pile
        self.sync_mutations();
        // File two cuts from the manuscript: an older short one (recedes
        // once a newer arrives), then the newest one (renders full).
        self.debug_cut_substring("The dockmaster's daughter kept a ledger of everything the river had taken.", cx);
        self.debug_cut_substring(
            "The customs officer had a theory about the fog, and he told it to anyone who would listen: that it was the river forgetting its banks, one memory at a time.",
            cx,
        );
        self.word_count = self.manuscript_word_count();
        cx.notify();
    }

    /// Rig fixtures for the space rail: a long structured document with a
    /// real Scraps seam, a long markless document, or a short markless page.
    pub fn debug_seed_scrollbar(&mut self, mode: &str, cx: &mut Context<Self>) {
        let count = if mode == "short" { 3 } else { 90 };
        let mut lines = Vec::with_capacity(count);
        let mut kinds = vec![BlockKind::Paragraph; count];
        for ix in 0..count {
            lines.push(format!("Rail fixture paragraph {ix}: rendered lines make position honest."));
        }
        if mode == "long" {
            for (ix, kind, label) in [
                (0, BlockKind::Heading(1), "The first crossing"),
                (12, BlockKind::Heading(2), "Soundings"),
                (25, BlockKind::Divider, "⁂"),
                (42, BlockKind::Heading(1), "The far bank"),
                (55, BlockKind::Heading(2), "Night water"),
                (72, BlockKind::Heading(2), "Unplaced ending"),
                (80, BlockKind::Divider, "⁂"),
            ] {
                kinds[ix] = kind;
                lines[ix] = label.into();
            }
        }
        let text = lines.join("\n");
        self.doc.restore_state(&text, SpanSet::default(), BlockMap::from_kinds(kinds));
        if mode == "long" {
            self.doc.set_scrap_line(Some(68));
        }
        self.selected_range = 0..0;
        self.scroll_top = px(0.);
        self.sync_mutations();
        self.word_count = self.manuscript_word_count();
        cx.notify();
    }

    pub fn debug_space_drag(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let Some(frame) = self.last_frame.as_ref() else { return };
        self.scroll_top = frame.max_scroll() * fraction.clamp(0., 1.);
        self.space.readout_fade = None;
        self.space.drag_offset = Some(SPACE_THUMB_MIN_H / 2.);
        cx.notify();
    }

    /// Rig hook (`seed:topera`): rebuild the LIVE doc in the SHIPPED
    /// compost-at-top shape and save — so the NEXT launch of this same file
    /// exercises the one-time migration against a real store. The direct
    /// boundary install mimics what an old build persisted; migration ran
    /// at open (before smoke keys), so the live doc is boundary-less here.
    pub fn debug_seed_top_era(&mut self, cx: &mut Context<Self>) {
        let len = self.doc.len_bytes();
        self.doc.edit_bytes(
            0..len,
            "an old compost thought kept at the top\n\nthe manuscript proper begins here",
        );
        self.doc.set_aside_boundary(Some(1));
        self.sync_mutations();
        self.word_count = self.manuscript_word_count();
        let _ = self.save_now();
        cx.notify();
    }

    /// Cut the first occurrence of `needle` into the graveyard (rig helper;
    /// the deliberate form — collapses an emptied pile like the verb does).
    pub(super) fn debug_cut_substring(&mut self, needle: &str, cx: &mut Context<Self>) {
        let text = self.doc.text();
        if let Some(byte) = text.find(needle) {
            self.file_cut(byte..byte + needle.len(), true, false, cx);
        }
    }

    /// Rig hook (`seed:image`, inline-images §11): the rig's first way to
    /// SEE pictures. Built through the real verbs — `put_asset`,
    /// `insert_image_block`, then TYPING into the block's own line (§10:
    /// the line IS the caption) — never by hand-assembling block state.
    /// Three stills in one document: a captioned picture (the caption
    /// wraps, so the centered multi-line face shows), a tall portrait
    /// (the two-thirds-viewport cap), and its EMPTY caption slot (no
    /// chrome, but the click band under the pixels answers).
    pub fn debug_seed_image(&mut self, cx: &mut Context<Self>) {
        let Some(store) = &self.store else {
            eprintln!("strop: seed:image needs a store-backed document");
            return;
        };
        // Deterministic gradients — no assets on disk, no decoder deps.
        let wide = store.put_asset(
            debug_png(640, 360, |x, y| {
                [(x / 3) as u8, 96u8.saturating_add((y / 3) as u8), 140]
            }),
            "png",
        );
        let tall = store.put_asset(
            debug_png(300, 1800, |x, y| {
                [180, (y / 8) as u8, 80u8.saturating_add((x / 2) as u8)]
            }),
            "png",
        );
        let len = self.doc.len_bytes();
        self.doc.edit_bytes(
            0..len,
            "A paragraph of ordinary prose stands above the picture, so the wall between text and furniture is visible in one frame.",
        );
        // The captioned picture: insert, then type the caption into the
        // image block's line — long enough to wrap at the measure.
        let caret = self.doc.len_bytes();
        let after_wide = self.doc.insert_image_block(caret, wide);
        let img_block = self.doc.rope().byte_to_line(after_wide) - 1;
        let cap_at = self.doc.rope().line_to_byte(img_block);
        self.doc.edit_bytes(
            cap_at..cap_at,
            "The night crossing, seen from the pier \u{2014} the caption is the block's own line, quieter than body, and it wraps like any prose when it runs long.",
        );
        // Prose between the pictures, then the tall one — caption left
        // EMPTY on purpose (the birth state of every inserted image).
        let end = self.doc.len_bytes();
        self.doc.edit_bytes(
            end..end,
            "Between the pictures the manuscript keeps its voice; the tall portrait below must cap at two-thirds of the viewport instead of swallowing the page.",
        );
        let caret2 = self.doc.len_bytes();
        let _ = self.doc.insert_image_block(caret2, tall);
        self.sync_mutations();
        self.word_count = self.manuscript_word_count();
        cx.notify();
    }

    /// Rig hook (`seed:imgrepro`): the FIELD REPRO of the round's origin
    /// bug, exactly — an EMPTY paragraph, a captioned picture, a prose
    /// paragraph below (inline-images §11's acceptance shape). From here
    /// the script drives the doors: Delete at the empty block above must
    /// STAGE (never fuse), a held Backspace from the prose below must stop
    /// at the stage, Enter in the caption must never duplicate the picture.
    pub fn debug_seed_image_repro(&mut self, cx: &mut Context<Self>) {
        let Some(store) = &self.store else {
            eprintln!("strop: seed:imgrepro needs a store-backed document");
            return;
        };
        let src = store.put_asset(
            debug_png(640, 360, |x, y| {
                [200u8.saturating_sub((y / 4) as u8), (x / 4) as u8, 96]
            }),
            "png",
        );
        let len = self.doc.len_bytes();
        self.doc.edit_bytes(
            0..len,
            "\nAfter the picture the prose paragraph carries on with enough words for a held backspace to walk through before it reaches the wall.",
        );
        // Insert after the empty block 0, then type the caption into the
        // image block's own line — the real verbs, as ever.
        let after = self.doc.insert_image_block(0, src);
        let img_block = self.doc.rope().byte_to_line(after) - 1;
        let cap_at = self.doc.rope().line_to_byte(img_block);
        self.doc.edit_bytes(cap_at..cap_at, "Down to the pier at dusk");
        self.sync_mutations();
        self.word_count = self.manuscript_word_count();
        // Caret parked in the prose below, the repro's starting stance.
        let caret = self.doc.len_bytes();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        cx.notify();
    }

    /// Rig hook (`img-geo`): every image block's pixel rect and caption
    /// line, WINDOW coords, so the script can aim clicks at the pixels
    /// (`click:X,Y`) and at the caption without guessing geometry.
    pub fn debug_images(&self) -> String {
        let Some(frame) = self.last_frame.as_ref() else {
            return "no-frame".into();
        };
        let origin = frame.bounds.origin;
        let mut out = String::new();
        for (ix, kind) in self.doc.blocks().kinds().iter().enumerate() {
            let BlockKind::Image { src, .. } = kind else { continue };
            let Some(par) = frame.paragraphs.get(ix) else { continue };
            let (w, h) = par
                .image
                .as_ref()
                .map(|(_, sz)| (f32::from(sz.width), f32::from(sz.height)))
                .unwrap_or((0., 0.));
            let img_x = f32::from(par.indent)
                + ((f32::from(frame.bounds.size.width) - f32::from(par.indent) - w) / 2.)
                    .max(0.);
            let top = f32::from(par.top - frame.scroll_top);
            // `src` rides along so the rig can assert content addressing:
            // a pasted copy resolves to the SAME asset id, never a twin.
            out += &format!(
                "img {ix} @{:.0},{:.0} w={w:.0} h={h:.0} cap@{:.0},{:.0} src={src}\n",
                f32::from(origin.x) + img_x + w / 2.,
                f32::from(origin.y) + top + h / 2.,
                f32::from(origin.x) + f32::from(par.indent)
                    + f32::from(frame.bounds.size.width - par.indent) / 2.,
                f32::from(origin.y) + top + f32::from(par.text_top)
                    + f32::from(par.line_height) / 2.,
            );
        }
        out
    }

    /// Rig hook (`seed:annotated`): a manuscript whose SECOND paragraph carries
    /// BOTH a writer note and a machine diagnosis, anchored inside it, and is
    /// selected — ready for `exile:selection`. After the cut the writer note
    /// must migrate to the compost (open_notes drops, compost_blocks rises) and
    /// the diagnosis must close (open_diagnoses drops) — Bug C, the dangling
    /// note the user hit on a real document.
    pub fn debug_seed_annotated(&mut self, cx: &mut Context<Self>) {
        let len = self.doc.len_bytes();
        self.doc.edit_bytes(
            0..len,
            "Keep this opening paragraph as the manuscript's real first line.\nThis whole annotated paragraph runs comfortably past the eighty-character graveyard threshold and carries the writer's own margin note plus a machine diagnosis, each anchored inside it.",
        );
        self.sync_mutations();
        let para_start = self.doc.rope().line_to_byte(1);
        let s = self.doc.rope().byte_to_char(para_start);
        // The writer's own note (migrates to the compost when its anchor dies).
        self.doc
            .add_note(s..s + 4, "does this paragraph earn its keep?".into(), now_unix());
        // A machine diagnosis on a different slice of the same paragraph (closes
        // — a machine card never lingers pointing at nothing).
        self.doc.add_diagnoses(vec![Annotation {
            id: 0,
            range: (s + 6)..(s + 11),
            body: "flabby line".into(),
            status: NoteStatus::Open,
            created_unix: now_unix(),
            kind: NoteKind::Diagnosis,
            title: "flabby".into(),
            level: "line".into(),
            orphaned: false,
            pass_id: 1,
            unverified: false,
        }]);
        // Select the annotated paragraph, ready for exile.
        self.selected_range = para_start..self.doc.len_bytes();
        self.selection_reversed = false;
        self.word_count = self.manuscript_word_count();
        self.mark_dirty();
        cx.notify();
    }

    /// Rig hook (`seed:mockup1|2|3`): the Gate-2 fidelity fixture — the
    /// mockup's Sourdough scenes (docs/mockups/scraps-tail-2026-07.html)
    /// built through the REAL verbs: one selection park (so the first scrap
    /// carries provenance), typed scraps appended into the pile, one exile.
    /// Scene 1 rests the caret inside the parked scrap (the provenance
    /// one-liner after its delay); scene 2 parks the caret at the
    /// "grandmother" paragraph for the selection-menu still; scene 3 grows
    /// the pile (so the graveyard drops below the fold) and rests the caret
    /// at the title-candidates scrap, typing-in-the-pile style.
    pub fn debug_seed_mockup(&mut self, scene: u8, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.doc.len_bytes();
        self.doc.edit_bytes(
            0..len,
            "The starter is older than my marriage and considerably more reliable. It has crossed two borders in a jam jar, wrapped in a sock, declared to no customs officer.\nMy grandmother would have said that bread rises on grief, which is the kind of sentence that sounds wise until you try to bake with it.\nFlour, water, salt, patience \u{2014} everyone recites the litany, and everyone lies about the fourth.\n\u{2026}and that is the whole secret: the loaf was never the point. The kitchen at six in the morning, the windows still black, the radio murmuring to itself \u{2014} that was the point, and the bread merely proved I had been there.\nThe neighbour's dog knows the smell of the starter and sits by my door on Fridays. Cut this, but the dog might open the next essay.\nThere was a longer version of this morning, with the neighbour, the dog, and a whole paragraph about the milkman that never earned its keep.",
        );
        self.sync_mutations();
        if scene == 2 {
            // Scene 2's piece runs long (the mockup's 1,842-word essay): the
            // tail drops below the fold, so BOTH chips stand at the foot.
            let after_c = self.doc.text().find("\u{2026}and that is").expect("fixture text");
            self.doc.edit_bytes(
                after_c..after_c,
                "The first loaf of the week is a rehearsal, and we both know it; the oven forgives on Mondays what it will not forgive on Sundays.\nI have read that sourdough cultures carry the fingerprint of their kitchen, which would make mine a biography I never agreed to write.\nThe scale broke in March and the bread got better, which is either a lesson about instruments or a lesson about me, and I am not ready to know which.\nA neighbour once asked for a cup of the starter the way you would ask for a cup of sugar, and I have never felt so surveilled in my life.\nThere is a version of this essay that is only about the window above the sink, and some mornings I am writing that one instead.\n",
            );
            self.sync_mutations();
        }
        // Park the dog paragraph through the real verb (provenance + receipt).
        let text = self.doc.text();
        let dog = text.find("The neighbour's dog").expect("fixture text");
        let (ds, de) = self.paragraph_bounds(dog);
        self.selected_range = ds..de;
        self.selection_reversed = false;
        self.set_aside(&SetAside, window, cx);
        // Two idea scraps, as typed-into-the-pile text (blank-line items).
        let tail = self.doc.len_bytes();
        self.doc.edit_bytes(
            tail..tail,
            "\n\nwhat if the middle section runs backwards \u{2014} start with the burnt loaf, end with the flour bag unopened\n\ntitle candidates: Proof. / Crumb. / What the Oven Keeps.",
        );
        self.sync_mutations();
        if scene == 3 {
            // Scene 3's pile is deep enough that the record drops below the
            // fold — the drained Graveyard chip is the frame's one chip.
            let tail = self.doc.len_bytes();
            self.doc.edit_bytes(
                tail..tail,
                "\n\nthe milkman detour could be its own piece \u{2014} three hundred words about the glass bottles nobody collects any more\n\nthe oven door hinge squeals in the same key as the gate; find out if that is a paragraph or a coincidence\n\ndoes the reader need the recipe at all, or is the recipe the part the piece exists to refuse\n\nbread as a clock: the whole essay told in rise times, nothing else allowed to mark the hours",
            );
            self.sync_mutations();
        }
        // Exile the milkman paragraph (the record's one entry).
        let text = self.doc.text();
        let milk = text.find("There was a longer version").expect("fixture text");
        let (ms, me) = self.paragraph_bounds(milk);
        // Take the leading newline so no empty block strands above the seam.
        self.file_cut(ms.saturating_sub(1)..me, true, false, cx);
        self.word_count = self.manuscript_word_count();
        // Scene carets.
        let text = self.doc.text();
        match scene {
            2 => {
                let b = text.find("My grandmother").expect("fixture text");
                self.set_cursor(b, false, cx);
            }
            3 => {
                let t = text.find("What the Oven Keeps.").expect("fixture text");
                self.set_cursor(t + "What the Oven Keeps.".len(), false, cx);
            }
            _ => {
                let c = text.find("Cut this").expect("fixture text");
                self.set_cursor(c, false, cx);
            }
        }
        cx.notify();
    }

    /// Rig hook (`move:manuscript`): select the caret's paragraph in the
    /// pile and run the retrieval verb — the flank row's path without pixel
    /// coordinates. The landed range arrives SELECTED (the rig asserts sel).
    pub fn debug_move_to_manuscript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (start, end) = self.paragraph_bounds(self.cursor_offset());
        if start >= end {
            return;
        }
        self.selected_range = start..end;
        self.selection_reversed = false;
        self.move_to_manuscript(&MoveToManuscript, window, cx);
    }

    /// Rig hook (`putback:scrap`): the provenance line's Put back at the
    /// caret's record, without pixel coordinates.
    pub fn debug_put_back_scrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.put_back_scrap(&PutBackScrap, window, cx);
    }

    /// Rig hook (`select:para`, docs/impl/03-flanks.md §3): select the caret's
    /// paragraph deterministically AND force it PAST the settle beat, so the dump
    /// observes a settled selection without waiting out the 250 ms timer. Under
    /// LAW 1 the flanks are DERIVED (`flanks_visible`): a settled non-empty
    /// selection with prose focus, no field open, and no latch — which is exactly
    /// the state this leaves. (Was: a mouse-up-only `selection_popover` flag.)
    pub fn debug_select_para(&mut self, cx: &mut Context<Self>) {
        let (start, end) = self.paragraph_bounds(self.cursor_offset());
        if start >= end {
            return;
        }
        self.selected_range = start..end;
        self.selection_reversed = false;
        self.is_selecting = false;
        self.flanks.latched = false;
        self.flanks.settle = None;
        self.flanks.sel = self.selected_range.clone();
        self.flanks.risen = true;
        cx.notify();
    }

    /// Rig hook (`select:kbd`): a KEYBOARD selection (shift+right ×n over the
    /// caret's paragraph) driven through the real `extend_cursor` path, then
    /// forced past the settle beat — the proof that keyboard selections raise the
    /// flanks exactly like mouse ones (LAW 1 / A1).
    pub fn debug_select_kbd(&mut self, cx: &mut Context<Self>) {
        let (start, end) = self.paragraph_bounds(self.cursor_offset());
        if start >= end {
            return;
        }
        self.set_cursor(start, false, cx); // collapse to the paragraph start
        while self.cursor_offset() < end {
            let next = self.next_boundary(self.cursor_offset());
            if next <= self.cursor_offset() {
                break;
            }
            self.select_to(next, cx); // extend_cursor → on_selection_moved (the keyboard path)
        }
        // The settle beat is async; force it here so the headless dump can see
        // the post-settle state the timer would have produced.
        if !self.selected_range.is_empty() {
            self.flanks.risen = true;
            self.flanks.settle = None;
        }
        cx.notify();
    }

    /// Rig hook (`aside:selection`): run `Set aside` on the current selection.
    pub fn debug_aside_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_aside(&SetAside, window, cx);
        cx.notify();
    }

    /// Rig hook (`exile:selection`): run `Send to the graveyard` on the
    /// current selection (any size — the explicit verb).
    pub fn debug_exile_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_to_graveyard(&SendToGraveyard, window, cx);
        cx.notify();
    }

    /// Rig hook (`putback:last`): put the newest graveyard entry back.
    pub fn debug_putback_last(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.doc.graveyard().entries().last().map(|e| e.id) {
            self.put_back_entry(id, cx);
        }
        cx.notify();
    }

    /// Rig hook (`seed:deliver`): push the demo pass through the REAL arrival
    /// gate (`deliver_pass`) — mid-typing-burst it parks behind the reveal
    /// clock, in a lull it lands at once. rig-check.sh types a key first to
    /// open a burst, asserts nothing surfaced, waits out TYPING_LULL, and
    /// asserts the cards landed — the whole clock against a real window.
    pub fn debug_deliver_pass(&mut self, cx: &mut Context<Self>) {
        self.drafting = false; // a real pass opens the door at request time
        self.ai.status = Some(AiStatus::Running {
            label: "line read · rig-model".into(),
        });
        let generation = self.ai.generation;
        self.deliver_pass(Self::demo_diagnoses(), generation, cx);
        cx.notify();
    }

    /// Rig hook (`ebtn:open`): open the editor button's dropdown. The door law
    /// then holds even with the menu up — cards rest while drafting.
    pub fn debug_open_editor_menu(&mut self, cx: &mut Context<Self>) {
        self.editor_menu_open = true;
        cx.notify();
    }

    /// Rig hook (`ebtn:close`): close through the real acknowledgement path.
    pub fn debug_close_editor_menu(&mut self, cx: &mut Context<Self>) {
        self.close_editor_menu(cx);
    }

    /// Rig hook (`ai:empty`): a valid line read with zero new queries.
    pub fn debug_ai_empty(&mut self, cx: &mut Context<Self>) {
        self.config.ai.base_url = "http://rig.invalid/v1".into();
        self.config.ai.model = "rig-model".into();
        self.ai.status = None;
        self.ai.empty_result = Some(AiEmptyResult {
            kind: PassKind::Diagnostic("line".into()),
            unacknowledged: true,
        });
        cx.notify();
    }

    /// Rig hook (`ai:running`): an active read without making a network call.
    pub fn debug_ai_running(&mut self, cx: &mut Context<Self>) {
        self.config.ai.base_url = "http://rig.invalid/v1".into();
        self.config.ai.model = "rig-model".into();
        self.ai.last_pass = PassKind::Diagnostic("line".into());
        self.ai.empty_result = None;
        self.ai.status = Some(AiStatus::Running {
            label: "line read · rig-model".into(),
        });
        cx.notify();
    }

    /// Rig hook (`ai:error`): a transient failure with Retry/Dismiss actions.
    pub fn debug_ai_error(&mut self, cx: &mut Context<Self>) {
        self.config.ai.base_url = "http://rig.invalid/v1".into();
        self.config.ai.model = "rig-model".into();
        self.ai.status = Some(AiStatus::Error {
            title: "Couldn't reach rig.invalid".into(),
            detail: "network unavailable".into(),
            recovery: AiRecovery::Retry,
        });
        cx.notify();
    }

    /// Rig hook (`ebtn:door`): exercise the chip/shortcut transition.
    pub fn debug_toggle_door(&mut self, cx: &mut Context<Self>) {
        self.toggle_door(cx);
    }

    /// Rig hook (`notes:glance`): select the first open diagnosis the way a
    /// squiggle click would — while the fan rests, the selected card paints
    /// as the glance overlay. Coordinates-free, so the still can't miss.
    pub fn debug_glance_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .doc
            .notes()
            .open()
            .find(|n| n.kind == NoteKind::Diagnosis)
            .map(|n| n.id);
        if let Some(id) = id {
            self.select_card(id, window, cx);
        }
    }

    /// Rig hook (`notes:drain`): mark every open diagnosis unverified so the
    /// chip's all-stale treatment can be captured without synthesizing edits.
    pub fn debug_drain_diagnoses(&mut self, cx: &mut Context<Self>) {
        let mut edits: Vec<(Range<usize>, String)> = self
            .doc
            .notes()
            .open()
            .filter(|note| note.kind == NoteKind::Diagnosis)
            .filter_map(|note| {
                let start = self.doc.char_to_byte(note.range.start);
                let end_char = (note.range.start + 1).min(note.range.end);
                let end = self.doc.char_to_byte(end_char);
                (end > start).then(|| {
                    (start..end, self.doc.rope().byte_slice(start..end).to_string())
                })
            })
            .collect();
        edits.reverse();
        for (range, same_text) in edits {
            self.doc.edit_bytes(range, &same_text);
        }
        self.sync_mutations();
        cx.notify();
    }

    /// Rig hook (`seed:journal`): install a deterministic synthetic fortnight —
    /// six sittings of ~100 minutes' WORKING time across two weeks (drafting
    /// early, reworking late, one big mid-arc cut), each closed by a pass —
    /// so the strip has a screen-filling fabric to bake and scrub without a
    /// live session. The first fixture's sittings were 20 SECONDS long and
    /// the fixed quant honestly rendered the whole fortnight one sliver wide.
    pub fn debug_seed_journal(&mut self, cx: &mut Context<Self>) {
        use strop_core::journal::{EditRun, Journal, JournalEvent};
        let now = strop_core::journal::now_ms();
        let day = 86_400_000i64;
        let mut runs: Vec<EditRun> = Vec::new();
        let mut events: Vec<JournalEvent> = Vec::new();
        let mut len = 0usize;
        for (s, days_ago) in [13i64, 11, 8, 5, 2, 0].into_iter().enumerate() {
            let start = now - days_ago * day - 4 * 3_600_000;
            let drafting = s < 3; // early sittings grow; late ones rework
            for k in 0..150i64 {
                let t0 = start + k * 40_000; // a run every ~40s of work
                if !drafting && k % 5 == 2 {
                    // Rework: cut a stretch from the middle (burnt flecks, the
                    // envelope dips). One big cut mid-arc.
                    let big = s == 4 && k == 60;
                    let del = if big { 1400 } else { 90 + (k as usize % 7) * 22 };
                    runs.push(EditRun {
                        t0,
                        t1: t0 + 9_000,
                        pos: (len / 3).min(len),
                        del_chars: del.min(len),
                        del_words: None,
                        ins: String::new(),
                    });
                    len = len.saturating_sub(del).max(200);
                } else {
                    // Prose arrives in ~5-14 word gusts near the leading edge.
                    let words = 5 + (k as usize % 10);
                    let ins = "the ferry held its line against the dark water "
                        .split_whitespace()
                        .cycle()
                        .take(words)
                        .collect::<Vec<_>>()
                        .join(" ")
                        + " ";
                    runs.push(EditRun {
                        t0,
                        t1: t0 + 12_000,
                        pos: len.saturating_sub(k as usize % 40),
                        del_chars: 0,
                        del_words: None,
                        ins: ins.clone(),
                    });
                    len += ins.chars().count();
                }
            }
            let sit_end = start + 150 * 40_000;
            events.push(JournalEvent::Pass {
                t: sit_end + 60_000,
                mode: if s == 3 { "believing".into() } else { "developmental".into() },
                cards: 2 + (s as u32 % 3),
            });
            if s.is_multiple_of(2) {
                events.push(JournalEvent::CardClosed {
                    t: sit_end + 300_000,
                    id: s as u64 + 1,
                    resolved: true,
                });
            }
        }
        self.doc.set_journal(Journal::from_parts(runs, events));
        self.mark_dirty();
        cx.notify();
    }

    /// Rig hook (`seed:cards`): the synthetic fortnight plus three card-history
    /// shapes — exact closed/open paths and one deliberately legacy suffix.
    pub fn debug_seed_cards(&mut self, cx: &mut Context<Self>) {
        use strop_core::document::{Annotation, NoteKind, NoteStatus,
            transform_annotation_range};
        use strop_core::journal::{EditRun, JournalEvent};
        use strop_core::buffer::TextOp;

        self.debug_seed_journal(cx);
        let now = strop_core::journal::now_ms();
        let day = 86_400_000i64;
        let sitting = |days_ago: i64| now - days_ago * day - 4 * 3_600_000;
        self.doc.journal_mut().runs.push(EditRun {
            t0: sitting(0) + 10_000, t1: sitting(0) + 19_000,
            pos: 100, del_chars: 12, del_words: None, ins: String::new(),
        });
        self.doc.journal_mut().runs.sort_by_key(|run| run.t0);
        let len_at = |at: i64| self.doc.journal().runs.iter()
            .filter(|run| run.t0 <= at)
            .fold(0usize, |len, run| {
                len.saturating_sub(run.del_chars.min(len)) + run.ins.chars().count()
            });
        let third_end = sitting(8) + 149 * 40_000 + 12_000;
        let fifth_start = sitting(2);
        let a_range = {
            let start = len_at(third_end).saturating_sub(900);
            start..start + 80
        };
        let b_range = {
            let start = len_at(fifth_start).saturating_sub(500);
            start..start + 70
        };

        // Pick the legacy card's present anchor by carrying the first today's
        // rework collapse forward. Reverse replay therefore stops exactly at
        // that ambiguous cut, after proving a non-empty suffix.
        let today_runs: Vec<_> = self.doc.journal().runs.iter()
            .filter(|run| run.t0 >= sitting(0)).collect();
        let doc_len = self.doc.text().chars().count();
        let mut legacy_range = today_runs.iter().enumerate().filter(|(_, run)| run.del_chars > 0)
            .find_map(|(cut_ix, cut)| {
                let mut range = cut.pos..cut.pos;
                for run in &today_runs[cut_ix + 1..] {
                    range = transform_annotation_range(&range, &TextOp {
                        pos: run.pos, delete: run.del_chars, insert: run.ins.clone(),
                    });
                }
                (range.start < doc_len).then_some(range)
            }).expect("card fixture needs a legacy anchor inside today's document");
        legacy_range.end = (legacy_range.start + 1).min(doc_len);
        let live_range = |numerator: usize| {
            let start = doc_len.saturating_mul(numerator) / 4;
            start..(start + 1).min(doc_len)
        };

        let make = |range, body: &str, title: &str, level: &str, created_ms| Annotation {
            id: 0, range, body: body.into(), status: NoteStatus::Open,
            created_unix: created_ms / 1000, kind: NoteKind::Diagnosis,
            title: title.into(), level: level.into(), orphaned: false,
            pass_id: 41, unverified: false,
        };
        let previous_id = self.doc.notes().notes().iter().map(|note| note.id).max().unwrap_or(0);
        self.doc.add_diagnoses(vec![
            make(live_range(1), "Does this turn arrive too late?", "Late turn", "line", third_end),
            make(live_range(2), "What does this choice cost her?", "Missing cost", "developmental", fifth_start + 300_000),
            make(legacy_range, "Is this image carrying the scene?", "Image weight", "line", sitting(0)),
        ]);
        let mut ids: Vec<u64> = self.doc.notes().notes().iter()
            .filter(|note| note.id > previous_id).map(|note| note.id).collect();
        ids.sort_unstable();
        let [a, b, c] = ids.as_slice() else { panic!("card fixture ids") };
        self.doc.journal_mut().events.retain(|event| !matches!(event,
            JournalEvent::CardRaised { id, .. } | JournalEvent::CardClosed { id, .. }
                if id == a || id == b || id == c));
        self.doc.journal_mut().events.extend([
            JournalEvent::CardRaised { t: third_end, id: *a, card_kind: NoteKind::Diagnosis,
                range: a_range, body: "Does this turn arrive too late?".into(),
                title: "Late turn".into(), level: "line".into(), pass_id: 41,
                status: NoteStatus::Open, orphaned: false, unverified: false },
            JournalEvent::CardRaised { t: fifth_start + 300_000, id: *b,
                card_kind: NoteKind::Diagnosis, range: b_range,
                body: "What does this choice cost her?".into(), title: "Missing cost".into(),
                level: "developmental".into(), pass_id: 42, status: NoteStatus::Open,
                orphaned: false, unverified: false },
            JournalEvent::CardEdited { t: fifth_start + 600_000, id: *a,
                body: "Does the revised turn still arrive too late?".into(),
                title: "Late turn".into(), level: "line".into(), pass_id: 41,
                status: NoteStatus::Open, orphaned: false, unverified: false },
            JournalEvent::CardClosed { t: fifth_start + 150 * 40_000 + 300_000,
                id: *a, resolved: true },
        ]);
        // fixture-level simulation of a v0.2 file
        self.doc.journal_mut().events.retain(|event| !matches!(event,
            JournalEvent::CardRaised { id, .. } if id == c));
        self.doc.journal_mut().events.sort_by_key(JournalEvent::t);
        self.mark_dirty();
        cx.notify();
    }

    /// Rig hook (`seed:novel`): the round-two fixture law in one deterministic
    /// long record. All timestamps are offsets from one captured `now`.
    pub fn debug_seed_novel(&mut self, cx: &mut Context<Self>) {
        use strop_core::document::{Annotation, NoteKind, NoteStatus};
        use strop_core::journal::{EditRun, Journal, JournalEvent};
        use strop_core::store::CheckpointState;

        // Birth-first, like seed:legacy: the fixture's checkpoints must land
        // AFTER the "Started" seal, never before it.
        self.materialize_store();
        let now = strop_core::journal::now_ms();
        let day = 86_400_000i64;
        let hour = 3_600_000i64;
        let start = now - 57 * day;
        let final_text = novel_prose();
        let mut runs = Vec::new();
        // Single-occurrence swaps: the replay's day-43/44 edits restore ONE
        // site each, so base-vs-final differs at exactly the intended five
        // places (a global swap made every repeating paragraph a diff region
        // — 91 gutter marks where the law wants a countable few).
        let base = final_text.replacen("blue oar", "red sail", 1)
            .replacen("brass compass", "tin compass", 1)
            .replace("\n\nFINAL LANTERN:", "\n\nA paragraph later removed from the distant shore.\n\nFINAL LANTERN:")
            .replace(" and watched the ferry answer the turning tide alone.", "");
        runs.push(EditRun { t0: start, t1: start + 8 * 60_000, pos: 0,
            del_chars: 0, del_words: None, ins: base.clone() });
        let replace_at = base.find("red sail").unwrap();
        runs.push(EditRun { t0: start + 43 * day, t1: start + 43 * day + 20_000,
            pos: base[..replace_at].chars().count(), del_chars: 8, del_words: None,
            ins: "blue oar".into() });
        let after_replace = base.replacen("red sail", "blue oar", 1);
        let compass_at = after_replace.find("tin compass").unwrap();
        runs.push(EditRun { t0: start + 44 * day, t1: start + 44 * day + 20_000,
            pos: after_replace[..compass_at].chars().count(), del_chars: 11,
            del_words: None, ins: "brass compass".into() });
        let after_compass = after_replace.replacen("tin compass", "brass compass", 1);
        let rework_pos = after_compass.chars().count() / 3;
        let rework_char = after_compass.chars().nth(rework_pos).unwrap().to_string();
        runs.push(EditRun { t0: start + 45 * day, t1: start + 45 * day + 20_000,
            pos: rework_pos, del_chars: 1, del_words: None, ins: rework_char });
        let deleted = "A paragraph later removed from the distant shore.\n\n";
        let delete_at = after_compass.find(deleted).unwrap();
        runs.push(EditRun { t0: start + 50 * day, t1: start + 50 * day + 20_000,
            pos: after_compass[..delete_at].chars().count(),
            del_chars: deleted.chars().count(), del_words: None, ins: String::new() });
        let append = " and watched the ferry answer the turning tide alone.";
        runs.push(EditRun { t0: now - hour, t1: now - hour + 20_000,
            pos: final_text.chars().count() - append.chars().count(), del_chars: 0,
            del_words: None, ins: append.into() });

        let mk = |range, body: &str, kind, created_ms| Annotation {
            id: 0, range, body: body.into(), status: NoteStatus::Open,
            created_unix: created_ms / 1000, kind, title: "Crossing".into(),
            level: "line".into(), orphaned: false, pass_id: 77, unverified: false,
        };
        let len = final_text.chars().count();
        let previous = self.doc.notes().notes().iter().map(|n| n.id).max().unwrap_or(0);
        self.doc.restore_state(&final_text, SpanSet::default(),
            BlockMap::new(final_text.lines().count().max(1)));
        self.doc.add_diagnoses(vec![
            mk(len / 4..len / 4 + 8, "Does the crossing turn soon enough?",
                NoteKind::Diagnosis, start + 43 * day),
            mk(len / 2..len / 2 + 8, "Remember the sound of the bell.",
                NoteKind::Note, start + 44 * day),
            mk(3 * len / 4..3 * len / 4 + 1, "Is the last image earned?",
                NoteKind::Diagnosis, now - hour),
        ]);
        let mut ids: Vec<_> = self.doc.notes().notes().iter().filter(|n| n.id > previous)
            .map(|n| n.id).collect();
        ids.sort_unstable();
        let [card, note, _legacy] = ids.as_slice() else { panic!("novel card ids") };
        let events = vec![
            JournalEvent::CardRaised { t: start + 43 * day, id: *card,
                card_kind: NoteKind::Diagnosis, range: len / 4..len / 4 + 8,
                body: "Does the crossing turn soon enough?".into(), title: "Crossing".into(),
                level: "line".into(), pass_id: 77, status: NoteStatus::Open,
                orphaned: false, unverified: false },
            JournalEvent::CardRaised { t: start + 44 * day, id: *note,
                card_kind: NoteKind::Note, range: len / 2..len / 2 + 8,
                body: "Remember the sound of the bell.".into(), title: String::new(),
                level: String::new(), pass_id: 0, status: NoteStatus::Open,
                orphaned: false, unverified: false },
            JournalEvent::CardEdited { t: start + 45 * day, id: *card,
                body: "Does the revised crossing turn soon enough?".into(),
                title: "Crossing".into(), level: "line".into(), pass_id: 77,
                status: NoteStatus::Open, orphaned: false, unverified: false },
            JournalEvent::CardClosed { t: start + 51 * day, id: *card, resolved: true },
            JournalEvent::Export { t: start + 45 * day + hour },
            JournalEvent::Restore { t: start + 51 * day + hour,
                from_unix: (start + 44 * day) / 1000, len_chars: len },
        ];
        // v0.2 simulation: `legacy` remains annotated but deliberately has no
        // CardRaised event. Today's suffix proves its reverse-walk skeleton.
        self.doc.set_journal(Journal::from_parts(runs, events));

        if let Some(store) = &self.store {
            let state = |text: String| {
                let lines = text.lines().count().max(1);
                CheckpointState { text, spans: SpanSet::default(), blocks: BlockMap::new(lines) }
            };
            for (days, seconds, name, manual) in [
                (56, 0, "Opening tide", true), (36, 0, "Blue oar", true),
                (35, 0, "Compass", true), (35, 3, "Compass polish", true),
                (7, 0, "Far shore", true), (6, 0, "Exported", true),
                (1, 0, "Restored", true), (0, 0, "Started", false),
            ] {
                let text = if days >= 56 { base.clone() }
                    else if days >= 36 { after_replace.clone() }
                    else if days >= 7 { after_compass.clone() }
                    else { final_text.clone() };
                store.debug_push_checkpoint(name, (now - days * day) / 1000 + seconds,
                    manual, state(text));
            }
        }
        self.mark_dirty();
        cx.notify();
    }

    /// Rig hook (`seed:legacy`): the legacy litmus shape (Bug A) — a store with
    /// six materialized checkpoints spread across two weeks (growing word
    /// counts, one mid-arc cut) and an EMPTY journal. Before Bug A this
    /// rendered as an empty strip: `Timeline::build` read only the journal, so
    /// every checkpoint tick landed at `work_at = 0` and overprinted the left
    /// edge. Now the checkpoint states ARE the axis — stations spread, the
    /// envelope steps, the whole pre-journal history is scannable.
    pub fn debug_seed_legacy(&mut self, cx: &mut Context<Self>) {
        use strop_core::journal::Journal;
        use strop_core::store::CheckpointState;
        // A seed IS a persistent mutation: an unborn .md fixture materializes
        // first, so the "Started" birth seal keeps index 0 and the seeded
        // plan lands at 1.. — the order the rig's index-addressed scrubs
        // (coldread:past:N) and the record's birth-first law both expect.
        self.materialize_store();
        let Some(store) = self.store.as_ref() else {
            eprintln!("strop: seed:legacy needs a document file");
            return;
        };
        let now_secs = strop_core::journal::now_ms() / 1000;
        let day = 86_400i64;
        // (days_ago, name, words, manual). Growing, with a dip at the rework —
        // the envelope steps up at a cut, as a real draft's does.
        let plan: [(i64, &str, usize, bool); 6] = [
            (13, "Started", 90, false),
            (11, "First scenes", 340, true),
            (8, "Middle drafted", 720, true),
            (5, "Rework the arc", 610, true),
            (2, "Full draft", 1500, true),
            (0, "Draft complete", 2100, false),
        ];
        for (days_ago, name, words, manual) in plan {
            let text = seed_prose(words);
            let lines = text.lines().count().max(1);
            let state = CheckpointState {
                text,
                spans: SpanSet::default(),
                blocks: BlockMap::new(lines),
            };
            store.debug_push_checkpoint(name, now_secs - days_ago * day - 4 * 3600, manual, state);
        }
        // One checkpoint whose STATE still lives in the shipped
        // compost-at-top geometry (F1's regression tripwire, regions 13):
        // the Past book must slice the manuscript out from UNDER the pile.
        let top_text = "Old compost idea: the pile must never enter the book.\n\n\
                        The manuscript opens on the far side of the old boundary, \
                        and the cold read must begin exactly here.";
        let mut top_blocks = BlockMap::new(top_text.lines().count());
        top_blocks.set_aside_boundary(Some(1));
        store.debug_push_checkpoint(
            "Top era draft",
            now_secs - 6 * day - 4 * 3600,
            false,
            CheckpointState {
                text: top_text.to_owned(),
                spans: SpanSet::default(),
                blocks: top_blocks,
            },
        );
        // The litmus is checkpoints WITHOUT a journal (no keystroke record).
        self.doc.set_journal(Journal::default());
        self.mark_dirty();
        cx.notify();
    }

    /// Rig hook (`strip:open`): open the strip surface.
    pub fn debug_strip_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_strip(window, cx);
    }

    /// Rig hook (`coldread:open`): the real verb — toggle the reading room.
    pub fn debug_coldread_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_it_cold(&ReadItCold, window, cx);
    }

    /// Rig hook (`coldread:flip:N`): flip to page N (0-based), through the
    /// real flip path (fade rules included).
    pub fn debug_coldread_flip(&mut self, page: usize, cx: &mut Context<Self>) {
        self.cr_flip_to(page, cx);
    }

    /// Rig hook (`coldread:select:F,T`): a word-snapped selection over the
    /// slice char range F..T — the union of the engine's own token ranges
    /// (F9), exactly what a drag would set. Publishes PRIMARY like a real
    /// mouseup; does NOT raise the input (drive that with a real `drag:`).
    pub fn debug_coldread_select(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        let (mut lo, mut hi) = (usize::MAX, 0usize);
        for page in &cr.book.pages {
            for item in &page.items {
                let crate::bookpage::PageItem::Line(line) = item else { continue };
                for frag in &line.frags {
                    if frag.token.start < to.max(from + 1) && from < frag.token.end {
                        lo = lo.min(frag.token.start);
                        hi = hi.max(frag.token.end);
                    }
                }
            }
        }
        if lo < hi {
            cr.selection = Some(lo..hi);
            self.cr_publish_primary(cx);
            cx.notify();
        }
    }

    /// Rig hook (`coldread:react:<glyph>`): a chip files on the current
    /// selection through the real filing path.
    pub fn debug_coldread_react(&mut self, glyph: &str, cx: &mut Context<Self>) {
        let body = match glyph {
            "?" => "? doubt",
            "!" => "! alive",
            _ => "~ drags",
        };
        self.cr_react_chip(body, cx);
    }

    /// Rig hook (`coldread:raise`): raise the reaction input on the current
    /// selection — the mouseup path minus the drag. Follow it with real
    /// keystroke tokens (`h i space t h e r e enter`) to drive the D1
    /// regression: a multi-word note typed through REAL key dispatch, where a
    /// space must land IN the note, never flip the page.
    pub fn debug_coldread_raise(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cr_raise_input(window, cx);
    }

    /// Rig hook (`coldread:pageclick:Z`): synthesize a real page click in flip
    /// zone Z (`-1` left, `0` mid, `1` right) through the actual mouse
    /// handlers. Drives D1's mouse carve-out: a click that resolves an open
    /// note commits it but must NOT also flip the page.
    pub fn debug_coldread_pageclick(&mut self, zone: i8, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = *self.cr_page_bounds.borrow() else { return };
        let Some(cr) = self.cold_read.as_ref() else { return };
        let (page_w, page_h) = (cr.geom.page_w, cr.geom.page_h);
        let x = match zone {
            -1 => page_w * 0.05,
            1 => page_w * 0.95,
            _ => page_w * 0.5,
        };
        let pos = point(bounds.origin.x + px(x), bounds.origin.y + px(page_h * 0.5));
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: gpui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        };
        self.cr_page_mouse_down(&down, window, cx);
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: gpui::Modifiers::default(),
            click_count: 1,
        };
        self.cr_page_mouse_up(&up, window, cx);
    }

    /// Rig hook (`coldread:past[:N]`): park the strip exactly ON a
    /// materialized tick (checkpoint N, or the newest with a state), then
    /// enter the Past read through the banner verb's own gate.
    pub fn debug_coldread_past(
        &mut self,
        pick: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.strip.is_parked()
            && let Some(store) = &self.store
        {
            let cps = store.checkpoints();
            let target = match pick {
                Some(i) => cps.get(i).filter(|c| c.state.is_some()).map(|c| c.created_unix),
                None => cps
                    .iter()
                    .filter(|c| c.state.is_some())
                    .max_by_key(|c| c.created_unix)
                    .map(|c| c.created_unix),
            };
            if let Some(secs) = target {
                self.strip_scrub_to(secs * 1000, true, cx);
            }
        }
        match self.strip_read_target() {
            Some(ix) => self.enter_cold_read_past(ix, window, cx),
            None => eprintln!("coldread:past: no materialized tick at the playhead"),
        }
    }

    /// Rig hook (`coldread:copycheck`): run the REAL cr_copy over the
    /// current selection, then compare the clipboard shim against an
    /// INDEPENDENT slice of the live manuscript — the F5 golden (a copy
    /// assembled from painted fragments would carry invented hyphens and
    /// no spaces, and mismatch).
    pub fn debug_coldread_copycheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expected: Option<String> = self.cold_read.as_ref().and_then(|cr| {
            let sel = cr.selection.clone()?;
            if !cr.live() {
                return None;
            }
            let base = self.doc.manuscript_base_char();
            let rope = self.doc.rope();
            let s = rope.char_to_byte((base + sel.start).min(rope.len_chars()));
            let e = rope.char_to_byte((base + sel.end).min(rope.len_chars()));
            Some(self.doc.slice_bytes(s..e))
        });
        self.cr_copy(&CrCopy, window, cx);
        match (expected, crate::smoke::clipboard_override()) {
            (Some(e), Some(g)) if !e.is_empty() && e == g => {
                eprintln!("COPY-GOLDEN: OK len={}", e.chars().count());
            }
            (e, g) => eprintln!(
                "COPY-GOLDEN: MISMATCH expected={:?} got={:?}",
                e.map(|s| s.chars().take(40).collect::<String>()),
                g.map(|s| s.chars().take(40).collect::<String>()),
            ),
        }
    }

    /// Rig hook (`strip:scrub:<0..1>`): park at a fraction of the whole history
    /// (via the timeline, not the rail geometry — deterministic headless).
    pub fn debug_strip_scrub(&mut self, frac: f32, cx: &mut Context<Self>) {
        // Mirror the click path's no-history guard (a zero-width axis never
        // parks) so the rig can assert it.
        if !self.strip_has_past() {
            return;
        }
        let pos = self
            .strip
            .bake
            .as_ref()
            .map(|b| b.timeline.wall_at(frac.clamp(0., 1.) * b.timeline.total_work));
        if let Some(pos) = pos {
            // The same park entrance the click path takes, so the rig
            // exercises the real invariants (review: five-lens pass).
            self.strip_save_live_locus();
            self.strip.parked = true;
            self.strip.scrubbing = false;
            self.strip_scrub_to(pos, true, cx);
        }
    }

    /// Rig hook (`strip:pin:<0..1>`): set/clear the Compare pin at a fraction.
    pub fn debug_strip_pin(&mut self, frac: f32, cx: &mut Context<Self>) {
        let pos = self
            .strip
            .bake
            .as_ref()
            .map(|b| b.timeline.wall_at(frac.clamp(0., 1.) * b.timeline.total_work));
        if let Some(pos) = pos {
            self.strip_toggle_pin(pos, cx);
        }
    }

    /// Rig hook: exercise a painted station's exact timestamp target.
    pub fn debug_strip_station(&mut self, label: &str, cx: &mut Context<Self>) {
        let pos = self.strip.bake.as_ref().and_then(|b| b.stations.iter()
            .find(|station| station.label == label).map(|station| station.at_ms));
        if let Some(pos) = pos {
            self.strip_save_live_locus();
            self.strip.parked = true;
            self.strip_scrub_to(pos, true, cx);
        }
    }

    /// Rig hook: pin the PARKED moment as Compare's A through the real verb
    /// path — interactive parity for `compare:begin` (see smoke.rs on why the
    /// fraction-mapped pin token is unfit for edge positions).
    pub fn debug_compare_begin(&mut self, cx: &mut Context<Self>) {
        self.strip_begin_compare(cx);
    }

    /// Rig hook: one page on a named compare side, through the same helper as
    /// PageDown after selecting that side.
    pub fn debug_compare_page(&mut self, side_b: bool, cx: &mut Context<Self>) {
        self.compare.active_b = side_b;
        self.compare_page_by(1., cx);
    }

    /// Rig hook: deterministic document/preview scroll fraction.
    pub fn debug_scroll_fraction(&mut self, frac: f32, cx: &mut Context<Self>) {
        if let Some(frame) = self.last_frame.as_ref() {
            self.scroll_top = frame.max_scroll() * frac.clamp(0., 1.);
            self.autoscroll_request = false;
            cx.notify();
        }
    }

    /// Rig hook: click the middle of the first painted thread target.
    pub fn debug_strip_thread(&mut self, cx: &mut Context<Self>) {
        let point = self.strip_ui.thread_hits.borrow().first().map(|hit| hit.bounds.center());
        if let Some(point) = point {
            self.strip_park_at_x(f32::from(point.x), f32::from(point.y), false, cx);
        }
    }

    /// Rig hook (`strip:restore`): the strip's Restore (re-bakes — the one
    /// lawful in-session re-bake, so `bakes` legitimately bumps here).
    pub fn debug_strip_restore(&mut self, cx: &mut Context<Self>) {
        self.strip_restore(cx);
    }

    /// Rig hook (`strip:now`): Esc/Now — drop the preview, back to the present.
    pub fn debug_strip_now(&mut self, cx: &mut Context<Self>) {
        self.strip_return_to_now(cx);
    }

    /// Rig hook (`seed:many`): a CROWDED lane — eight diagnoses across two
    /// passes, none selected, so the full-size budget (FULL_DIAGNOSIS_CAP)
    /// visibly recedes the oldest pass to one-line cards while every flagged
    /// passage keeps a card in the lane (the honesty invariant, asserted by
    /// rig-check.sh against a real frame). Quotes must appear, in order, in
    /// the open document — rig-check.sh writes a fixture that contains them.
    pub fn debug_seed_many(&mut self, cx: &mut Context<Self>) {
        use strop_core::diagnose::{Diagnosis, to_annotations};
        let mk = |i: usize| Diagnosis {
            quote: format!("crowded margin phrase number {i}"),
            problem: format!("finding {i}"),
            query: "Does this line carry its weight?".into(),
            level: "line".into(),
        };
        for (pass, range) in [(1u64, 1..=4usize), (2, 5..=8)] {
            let demos: Vec<Diagnosis> = range.map(mk).collect();
            let anns = to_annotations(&self.doc.text(), demos, self.doc.notes(), 0, pass);
            self.doc.add_diagnoses(anns);
        }
        self.drafting = false; // reviewing: the editor's cards are shown
        self.mark_dirty();
        cx.notify();
    }

    pub fn debug_cursor(&self) -> String {
        let cursor = self.cursor_offset();
        let tail_start = self.doc.rope().byte_to_char(cursor).saturating_sub(12);
        let tail: String = self
            .doc
            .rope()
            .chars_at(tail_start)
            .take(self.doc.rope().byte_to_char(cursor) - tail_start)
            .collect();
        let hist = match &self.history_view {
            Some(hv) => {
                let (bytes, pspans, styled_kinds) =
                    self.history_preview.as_ref().map_or((0, 0, 0), |p| {
                        (
                            p.text.len(),
                            p.spans_bytes.len(),
                            p.kinds
                                .iter()
                                .filter(|k| !matches!(k, BlockKind::Paragraph))
                                .count(),
                        )
                    });
                format!(
                    " hist={}/{} preview={bytes}b pspans={pspans} pkinds={styled_kinds}",
                    hv.selected + 1,
                    hv.entries.len(),
                )
            }
            None => String::new(),
        };
        let ai = match &self.ai.status {
            None => "".to_owned(),
            Some(AiStatus::NeedsSetup { local_model: Some(m) }) => {
                format!(" ai=needs-setup local={m}")
            }
            Some(AiStatus::NeedsSetup { local_model: None }) => " ai=needs-setup".to_owned(),
            Some(AiStatus::Running { .. }) => " ai=running".to_owned(),
            Some(AiStatus::Error { .. }) => " ai=error".to_owned(),
        };
        let pending = if self.ai.pending.is_some() { " ai_pending=1" } else { "" };
        let panel = match &self.ai_settings {
            None => String::new(),
            Some(p) => format!(
                " ai_panel={} ai_models={}",
                match &p.test {
                    AiSettingsTest::Idle => "open",
                    AiSettingsTest::Running => "testing",
                    AiSettingsTest::Ok { .. } => "ok",
                    AiSettingsTest::Failed { .. } => "err",
                },
                p.models.len()
            ),
        };
        // F5 session tags: word goal, open-time intent.
        let mut session = String::new();
        // The door (DESIGN §4.4): drafting hides the editor's cards, reviewing
        // shows them; the held-back counts let smoke prove the rail's content.
        if self.drafting {
            session += &format!(" door=draft resting={}", self.resting_diagnoses());
        } else {
            session += " door=review";
            let held = self.suppressed_copy();
            if held > 0 {
                session += &format!(" copy_held={held}");
            }
        }
        if let Some((goal, start)) = self.session_goal {
            session += &format!(" goal={:+}/{goal}", self.word_count as i64 - start as i64);
        }
        if self.session_had_edits {
            session += " edits=1";
        }
        // F6 explorability tag: the palette's first row for the live query
        // (Frequent/ prefix marks the frequency section).
        if self.omni.input.is_some() {
            let top = match self.omni_rows(&self.omni.query).into_iter().next() {
                Some(OmniRow::Frequent(cmd)) => Some(format!("Frequent/{}", cmd.label)),
                Some(OmniRow::Cmd(cmd)) => Some(cmd.label.to_owned()),
                Some(OmniRow::Recent(p)) => Some(format!("Recent/{}", p.display())),
                Some(OmniRow::Match { line, .. }) => Some(format!("Match/L{}", line + 1)),
                Some(OmniRow::Heading { text, .. }) => Some(format!("Heading/{text}")),
                None => None,
            };
            session += &format!(" palette_top={:?}", top.unwrap_or_default());
        }
        // Inline-images §4/§5 tags: the live picture selection (block, its
        // door caret, the unreleased staging key) — the rig's window into
        // stage / refuse / decay without pixel archaeology.
        if let Some(sel) = self.image_sel_live() {
            session += &format!(
                " imgsel={} door={} hold={}",
                sel.block,
                sel.door_caret.map_or("-".into(), |c| c.to_string()),
                self.image_stage_hold.unwrap_or("-"),
            );
        }
        let doc_state = format!(
            "off={cursor} sel={:?} tail={tail:?} kind={:?} spans={:?}{hist}{ai}{pending}{panel}{session} mode={}",
            self.selected_range,
            self.doc.blocks().kind(self.doc.block_of_byte(cursor)),
            self.doc.spans().spans(),
            self.effective_mode(),
        );
        // Geometry may lag when the compositor throttles an occluded
        // window; doc state above stays authoritative.
        let geometry = self
            .last_frame
            .as_ref()
            .and_then(|f| f.cursor_position(cursor, self.cursor_affinity_down))
            .map(|(par, line, x)| {
                format!(
                    "par={par} line={line} x={x:?} aff={} scroll={:?}",
                    self.cursor_affinity_down as u8, self.scroll_top
                )
            })
            .unwrap_or_else(|| "geom=stale".into());
        format!("{doc_state} {geometry}")
    }
}
