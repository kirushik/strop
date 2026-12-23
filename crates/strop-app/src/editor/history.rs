//! The past as documents: checkpoints, previews, Compare, and Restore.

use super::*;

/// Two versions side by side: what Compare holds besides the preview.
pub(super) struct CompareRoom {
    /// Compare's immutable A state. B remains `history_preview`, preserving
    /// the established incremental scrub path and its frozen bake.
    pub(super) preview: Option<PreviewDoc>,
    pub(super) show_b: bool,
    pub(super) active_b: bool,
    pub(super) scroll_a: ScrollHandle,
    pub(super) scroll_b: ScrollHandle,
    /// (A's pin ms, B's scrub ms, baked marks) — a cache slot the draw
    /// pass shares, not an API type worth an alias.
    #[allow(clippy::type_complexity)]
    pub(super) alignment: std::rc::Rc<std::cell::RefCell<Option<(
        i64, i64, Vec<strop_core::diff::ParagraphMark>)>>>,
    pub(super) hover_mark: Option<usize>,
    /// Quotable-past selection in the reading room: side B?, byte range.
    pub(super) selection: Option<(bool, Range<usize>)>,
}

impl CompareRoom {
    pub(super) fn new() -> Self {
        Self {
            preview: None,
            show_b: false,
            active_b: false,
            scroll_a: ScrollHandle::new(),
            scroll_b: ScrollHandle::new(),
            alignment: std::rc::Rc::new(std::cell::RefCell::new(None)),
            hover_mark: None,
            selection: None,
        }
    }
}

/// History side panel (DESIGN §2-history): push, not overlay. The panel
/// shrinks before the document does — prose keeps DOC_MIN_WIDTH.
pub(super) const HISTORY_PANEL_WIDTH: f32 = 320.;

pub(super) fn compare_columns_fit(width: f32, cold_read_min: f32) -> bool {
    (width - 72.) / 2. >= cold_read_min
}

impl Editor {
    /// Route the palette/shortcut verb into the strip's naming composer.
    pub(super) fn add_checkpoint(&mut self, _: &AddCheckpoint, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if !self.strip.open {
            self.open_strip(window, cx);
        }
        self.open_strip_name(window, cx);
    }

    /// Build the rewind list from the checkpoints' MATERIALIZED states —
    /// word deltas between consecutive states and (when a self-baseline
    /// exists) per-checkpoint voice drift. Cheap (stored states + word
    /// diffs, microseconds each), but only once every checkpoint carries a
    /// state: a legacy one would fall back to a multi-second historical
    /// checkout — the old sidebar hang (71 s measured for 13 checkpoints).
    /// Callers gate on `checkpoints_materialized`.
    pub(super) fn build_history_entries(&self) -> Vec<HistoryEntry> {
        let Some(store) = &self.store else {
            return Vec::new();
        };
        let mut entries: Vec<HistoryEntry> = Vec::new();
        let mut prev_text = String::new();
        for cp in store.checkpoints() {
            let Some((text, spans, blocks)) = store.checkpoint_state(&cp) else {
                continue;
            };
            let delta = strop_core::diff::word_delta(&strop_core::diff::prose_diff(
                &prev_text, &text,
            ));
            // Flag-only scalar: shown when assess() puts the checkpoint
            // outside the writer's normal range. Gated on the corpus floor
            // (200 words) — shorter states are statistical noise. The
            // signature must use the BASELINE's language (the vectors are
            // per-language and differently sized).
            let drift_sigma = self.voice_baseline.as_ref().and_then(|b| {
                if text.split_whitespace().count() < 200 {
                    return None;
                }
                let report = b.assess(&strop_core::voice::signature(&text, b.lang()));
                (report.overall_sigma > 2.).then_some(report.overall_sigma)
            });
            prev_text = text.clone();
            entries.push(HistoryEntry {
                name: cp.name.clone(),
                created_unix: cp.created_unix,
                manual: cp.manual,
                text,
                spans,
                blocks,
                delta,
                drift_sigma,
            });
        }
        entries
    }

    /// Open the rewind list. With materialized checkpoint states this is
    /// instant. A LEGACY file (checkpoints recorded before states were
    /// stored) instead shows the shell immediately — names, dates,
    /// structure — while a background pass materializes the states once,
    /// persists them into the file, and then fills in texts, deltas and the
    /// preview. The old behaviour materialized inline on the main thread.
    pub(super) fn enter_history(&mut self, cx: &mut Context<Self>) {
        // The strip and the panel never open together (spec §0).
        if self.strip.open {
            if self.strip.parked || self.strip.pin_ms.is_some() {
                self.begin_strip_departure(StripDeparture::Panel, cx);
                return;
            }
            self.close_strip_now(cx);
        }
        let Some(store) = &self.store else {
            return;
        };
        let materializing = !store.checkpoints_materialized();
        let entries: Vec<HistoryEntry> = if materializing {
            store
                .checkpoints()
                .into_iter()
                .map(|cp| HistoryEntry {
                    name: cp.name,
                    created_unix: cp.created_unix,
                    manual: cp.manual,
                    text: String::new(),
                    spans: SpanSet::default(),
                    blocks: BlockMap::default(),
                    delta: (0, 0),
                    drift_sigma: None,
                })
                .collect()
        } else {
            self.build_history_entries()
        };
        if entries.is_empty() {
            return;
        }
        let selected = entries.len() - 1;
        // You land on the newest checkpoint: if it's automatic, its run
        // starts unfolded so the selected row is visible.
        let mut expanded = HashSet::new();
        if !entries[selected].manual {
            expanded.insert(auto_group_start(&entries, selected));
        }
        // The panel preview shares the strip's law: a live selection's byte
        // offsets mean nothing against a checkpoint's text — save it for the
        // exit and collapse it, or the wash paints the wrong words (P6).
        if self.strip.saved_sel.is_none() {
            self.strip.saved_sel = Some(self.selected_range.clone());
            let c = self.selected_range.end;
            self.selected_range = c..c;
        }
        self.history_view = Some(HistoryView {
            entries,
            selected,
            named_only: false,
            compare_current: false,
            expanded,
            materializing,
        });
        self.rebuild_preview();
        if materializing {
            self.backfill_checkpoint_states(cx);
        }
        cx.notify();
    }

    /// Materialize legacy checkpoints' states OFF the main thread and write
    /// them back — once per file, ever. Snapshot bytes go to a background
    /// task with its own private doc (the live one never blocks); the states
    /// come back, persist into the checkpoint records (so every later open
    /// is instant), and the sidebar, if still open, fills in.
    pub(super) fn backfill_checkpoint_states(&mut self, cx: &mut Context<Self>) {
        if self.history_backfill_running {
            return;
        }
        let Some(store) = &self.store else { return };
        let Ok(bytes) = store.export_bytes() else { return };
        self.history_backfill_running = true;
        let task = cx
            .background_executor()
            .spawn(async move { Store::materialize_checkpoint_states(&bytes) });
        cx.spawn(async move |this, cx| {
            let states = task.await;
            this.update(cx, |editor: &mut Editor, cx| {
                editor.history_backfill_running = false;
                {
                    let Some(store) = &editor.store else { return };
                    for (checkpoint, state) in states {
                        store.set_checkpoint_state(&checkpoint, state);
                    }
                }
                editor.mark_dirty();
                if editor.history_view.as_ref().is_some_and(|hv| hv.materializing) {
                    let entries = editor.build_history_entries();
                    if !entries.is_empty() {
                        if let Some(hv) = &mut editor.history_view {
                            hv.selected = hv.selected.min(entries.len() - 1);
                            hv.entries = entries;
                            hv.materializing = false;
                        }
                        editor.rebuild_preview();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn exit_history(&mut self, cx: &mut Context<Self>) {
        self.history_view = None;
        self.history_preview = None;
        // Leaving the panel returns the live selection (the document is
        // unchanged by a preview round-trip, so its offsets hold).
        if let Some(s) = self.strip.saved_sel.take() {
            self.selected_range = s;
        }
        cx.notify();
    }

    pub(super) fn rebuild_preview(&mut self) {
        use strop_core::diff::DiffOp;
        let Some(hv) = &self.history_view else {
            self.history_preview = None;
            return;
        };
        // States still assembling in the background: nothing to diff yet
        // (the canvas keeps showing the live document until they land).
        if hv.materializing {
            self.history_preview = None;
            return;
        }
        let entry = &hv.entries[hv.selected];
        let empty_spans = SpanSet::default();
        let empty_blocks = BlockMap::default();
        let current_text;
        let (old, old_spans, old_blocks, new, new_spans, new_blocks) = if hv.compare_current {
            current_text = self.doc.text();
            (
                entry.text.as_str(),
                &entry.spans,
                &entry.blocks,
                current_text.as_str(),
                self.doc.spans(),
                self.doc.blocks(),
            )
        } else {
            let (old, old_spans, old_blocks) = match hv.selected.checked_sub(1) {
                Some(i) => {
                    let prev = &hv.entries[i];
                    (prev.text.as_str(), &prev.spans, &prev.blocks)
                }
                None => ("", &empty_spans, &empty_blocks),
            };
            (
                old,
                old_spans,
                old_blocks,
                entry.text.as_str(),
                &entry.spans,
                &entry.blocks,
            )
        };
        let new_blocks_boundary = new_blocks.boundary();

        // Byte offsets of each paragraph, plus char->byte
        // span conversion for each source (live spans are char-indexed).
        let par_offsets = |text: &str| {
            strop_core::lines::ranges(text).map(|r| r.start).collect::<Vec<_>>()
        };
        let spans_to_bytes = |text: &str, spans: &SpanSet| {
            let mut idx: Vec<usize> = text.char_indices().map(|(b, _)| b).collect();
            idx.push(text.len());
            let b = |ci: usize| idx.get(ci).copied().unwrap_or(text.len());
            spans
                .spans()
                .iter()
                .map(|s| (b(s.range.start)..b(s.range.end), s.attr.clone()))
                .collect::<Vec<_>>()
        };
        let old_offs = par_offsets(old);
        let new_offs = par_offsets(new);
        let old_spans_b = spans_to_bytes(old, old_spans);
        let new_spans_b = spans_to_bytes(new, new_spans);

        let mut text = String::new();
        let mut inserts = Vec::new();
        let mut deletes = Vec::new();
        let mut spans_bytes: Vec<(Range<usize>, InlineAttr)> = Vec::new();
        let mut kinds: Vec<BlockKind> = Vec::new();
        for (i, b) in strop_core::diff::prose_diff_blocks(old, new).iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            // Block style follows the newer side when it exists there.
            kinds.push(
                b.new_par
                    .and_then(|p| new_blocks.kinds().get(p))
                    .or_else(|| b.old_par.and_then(|p| old_blocks.kinds().get(p)))
                    .cloned()
                    .unwrap_or(BlockKind::Paragraph),
            );
            // Within the block, Delete segments concatenate to the old
            // paragraph and Same+Insert to the new one (byte-exact, by
            // prose_diff_blocks' contract) — walk both cursors and project
            // each source's spans onto the merged text.
            let mut old_b = b.old_par.map_or(0, |p| old_offs[p]);
            let mut new_b = b.new_par.map_or(0, |p| new_offs[p]);
            for seg in &b.segs {
                let start = text.len();
                let len = seg.text.len();
                let (src_spans, src_start) = match seg.op {
                    DiffOp::Delete => (&old_spans_b, old_b),
                    _ => (&new_spans_b, new_b),
                };
                for (r, attr) in src_spans {
                    let s = r.start.max(src_start);
                    let e = r.end.min(src_start + len);
                    if s < e {
                        spans_bytes
                            .push((start + (s - src_start)..start + (e - src_start), attr.clone()));
                    }
                }
                text.push_str(&seg.text);
                match seg.op {
                    DiffOp::Insert => {
                        inserts.push(start..text.len());
                        new_b += len;
                    }
                    DiffOp::Delete => {
                        deletes.push(start..text.len());
                        old_b += len;
                    }
                    DiffOp::Same => {
                        old_b += len;
                        new_b += len;
                    }
                }
            }
        }
        self.history_preview = Some(PreviewDoc {
            text,
            inserts,
            deletes,
            spans_bytes,
            kinds,
            // The diff of two geometries takes the NEWER side's seam
            // (time-persistence 5, same rule as the block styles above).
            boundary: new_blocks_boundary,
            page: Default::default(),
        });
    }

    pub(super) fn start_rename(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hv) = &self.history_view else { return };
        let seed = hv.entries[ix].name.clone();
        let input = cx.new(|cx| TextField::single(cx, seed));
        cx.subscribe_in(
            &input,
            window,
            move |editor, _, event: &TextFieldEvent, window, cx| {
                // A non-empty commit renames (and promotes an automatic
                // entry); an EMPTIED commit is the inverse verb — demotion
                // to an unnamed version (P13: naming has an inverse; the
                // recorded state itself is never removed). Emptying an
                // already-unnamed row is a no-op, so autos can't be
                // "demoted" into churn by an idle blur.
                if let TextFieldEvent::Commit(name) = event {
                    let name = name.trim();
                    let demoting = name.is_empty()
                        && editor.history_view.as_ref().is_some_and(|hv| {
                            hv.entries.get(ix).is_some_and(|e| e.manual)
                        });
                    if !name.is_empty() || demoting {
                        if let Some(store) = &editor.store {
                            store.rename_checkpoint(ix, name);
                            editor.mark_dirty();
                        }
                        if let Some(hv) = &mut editor.history_view
                            && let Some(e) = hv.entries.get_mut(ix)
                        {
                            e.name = name.to_owned();
                            e.manual = !name.is_empty();
                        }
                    }
                }
                editor.rename_input = None;
                window.focus(&editor.focus_handle, cx);
                cx.notify();
            },
        )
        .detach();
        self.commit_field_on_blur(&input, window, cx, move |e| {
            e.rename_input
                .as_ref()
                .filter(|(i, _)| *i == ix)
                .map(|(_, f)| f.clone())
        });
        let input_focus = input.read(cx).focus_handle.clone();
        window.focus(&input_focus, cx);
        self.rename_input = Some((ix, input));
        cx.notify();
    }

    pub(super) fn history_select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(hv) = &mut self.history_view {
            hv.selected = ix.min(hv.entries.len() - 1);
            // Arrow-stepping into a collapsed auto run unfolds it: the
            // selected row must be visible (no hidden modes, no hidden
            // selection).
            if !hv.entries[hv.selected].manual {
                hv.expanded
                    .insert(auto_group_start(&hv.entries, hv.selected));
            }
            self.rebuild_preview();
            self.scroll_top = px(0.);
            cx.notify();
        }
    }

    /// Restore the selected checkpoint: auto-checkpoint the present first
    /// (the rail narrates what happened), restore as an undoable forward
    /// edit, exit history. Reads the entry's own materialized state — the
    /// old `state_at` re-fetch here was another multi-second historical
    /// checkout for data the sidebar already held.
    pub(super) fn restore_selected(&mut self, cx: &mut Context<Self>) {
        let Some(hv) = &self.history_view else { return };
        if hv.materializing {
            return; // states still assembling; the row can't restore yet
        }
        let entry = &hv.entries[hv.selected];
        let (text, spans, blocks) = (
            entry.text.clone(),
            entry.spans.clone(),
            entry.blocks.clone(),
        );
        let from_unix = entry.created_unix;
        self.restore_to_state(text, spans, blocks, from_unix, cx);
        cx.notify();
    }

    /// The shared restore mechanism (review B6, spec §2), reused by both the
    /// history panel's Restore and the strip's own. Restore is an ordinary
    /// UNDOABLE forward edit that appends nothing to the past — it destroys
    /// nothing (design §3). Its record is deliberately layered: a "Before
    /// restoring" checkpoint of the present (so this restore is itself one
    /// Restore away from undone), the wholesale swap (journal-suppressed — it
    /// would be one document-sized run), an honest `Restore` journal event,
    /// and a POST-restore "Restored" checkpoint that materializes the restored
    /// state as the reconstruction anchor (without it, `text_at(now)` would
    /// rebuild the PRE-restore document). `from_unix` is the moment copied
    /// from, in SECONDS (matching `Checkpoint.created_unix`). The caller
    /// notifies.
    pub(super) fn restore_to_state(
        &mut self,
        text: String,
        spans: SpanSet,
        blocks: BlockMap,
        from_unix: i64,
        cx: &mut Context<Self>,
    ) {
        // A restore IS a document mutation: an unborn import materializes
        // before the record below snapshots the store (unreachable today —
        // pre-birth there is no history to restore FROM — but this keeps
        // the invariant local instead of relying on that distance).
        self.materialize_store();
        // Save first so the "Before restore" checkpoint materializes the
        // present exactly as it stands (see add_checkpoint). Its name is a
        // bare automatic: inlining the source version's title composed
        // writer text into a system label — P8's born-from bug class. The
        // sage arc already points at the source (P10: words don't repeat
        // what the arc says).
        let _ = self.save_now();
        let Some(store) = &self.store else { return };
        let now = (self.doc.text(), self.doc.spans().clone(), self.doc.blocks().clone());
        store.add_checkpoint_with_state("Before restore", false, now);
        self.doc.restore_state(&text, spans, blocks);
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.cursor_affinity_down = false;
        self.goal_x = None;
        self.marked_range = None;
        self.caret_attrs.clear();
        // F3: Restore exits everything, everywhere — the reading room drops
        // in the same breath as the previews below (the "nothing moved"
        // promise belongs to Esc, not to a document swap).
        self.cold_read = None;
        *self.cr_page_bounds.borrow_mut() = None;
        // The text changed for real — a selection saved at any preview's
        // entrance is void, and must not be re-applied by the exits below.
        self.strip.saved_sel = None;
        self.strip.saved_scroll = None;
        // Drops any preview (panel `history_view` OR the strip's
        // `history_preview`) so the live restored document is what shows.
        self.exit_history(cx);
        self.sync_mutations();
        let rebased = self.doc.notes().notes().to_vec();
        // A restore can orphan writer notes (reanchor sets `orphaned` when a
        // passage vanished): migrate their text to the compost (spec §3).
        self.migrate_orphans_after_restore(cx);
        // The restore's own record: the journal suppressed the wholesale
        // swap (it would be one document-sized run), so the honest event
        // carries the fact — and a POST-restore checkpoint materializes the
        // restored state as the reconstruction anchor (review B6: without
        // it, text_at(now) would rebuild the PRE-restore document).
        let len_chars = self.doc.rope().len_chars();
        let t = strop_core::journal::now_ms();
        let entries = rebased.into_iter().map(|n| {
            let disposition = if self.doc.notes().get(n.id).is_none() {
                strop_core::journal::CardDisposition::Migrated
            } else if n.orphaned {
                strop_core::journal::CardDisposition::Orphaned
            } else {
                strop_core::journal::CardDisposition::Anchored
            };
            strop_core::journal::CardRebaseEntry {
                id: n.id,
                range: n.range,
                status: n.status,
                title: n.title,
                level: n.level,
                pass_id: n.pass_id,
                orphaned: n.orphaned,
                unverified: n.unverified,
                disposition,
            }
        }).collect();
        let journal = self.doc.journal_mut();
        journal.record_event(strop_core::journal::JournalEvent::Restore {
                t,
                from_unix,
                len_chars,
            });
        journal.record_event(strop_core::journal::JournalEvent::CardsRebased { t, entries });
        // The anchor goes in BEFORE the save: one durable generation holds
        // the restored text, both events, and the materialized post-restore
        // checkpoint together — a crash between two saves must never leave
        // the record with a restore it cannot replay past.
        if let Some(store) = &self.store {
            let restored = (self.doc.text(), self.doc.spans().clone(), self.doc.blocks().clone());
            store.add_checkpoint_with_state("Restored", false, restored);
        }
        let _ = self.save_now();
        // F3, the strip epilogue (hoisted from `strip_restore` so EVERY
        // entrance — panel, strip, the book's Restore chip — leaves an open
        // strip unparked, snapped to now, and re-baked over the new data).
        if self.strip.open {
            let now = strop_core::journal::now_ms();
            self.strip.parked = false;
            self.strip.scrubbing = false;
            self.strip.pin_ms = None;
            self.compare.preview = None;
            self.compare.selection = None;
            self.strip.pos_ms = now;
            self.strip.scratch = None;
            self.strip.view_offset = f32::MAX; // back to the tail with the new data
            self.history_preview = None;
            self.strip_ui.reveal_byte = None;
            self.strip_bake(now);
            cx.notify();
        }
        self.mark_dirty();
        self.bump_activity();
    }

    pub(super) fn toggle_history(&mut self, _: &ToggleHistory, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if self.history_view.is_some() {
            self.exit_history(cx);
        } else {
            self.enter_history(cx);
        }
    }

    pub(super) fn compare_page_by(&mut self, direction: f32, cx: &mut Context<Self>) {
        let handle = if self.compare.active_b {
            &self.compare.scroll_b
        } else {
            &self.compare.scroll_a
        };
        let page = (handle.bounds().size.height - px(30.)).max(px(30.));
        let max = handle.max_offset().y;
        let y = (handle.offset().y - page * direction).clamp(-max, px(0.));
        handle.set_offset(point(px(0.), y));
        cx.notify();
    }

    /// Width of the history side panel for this window, 0 when closed.
    /// Push, not overlay (DESIGN §2-history): the document column reflows.
    /// In narrow windows the panel shrinks first; prose keeps ~DOC_MIN_WIDTH.
    pub(super) fn history_panel_width(&self, window: &Window) -> f32 {
        if self.history_view.is_none() {
            return 0.;
        }
        let vw = f32::from(window.viewport_size().width);
        (vw - DOC_MIN_WIDTH).clamp(180., HISTORY_PANEL_WIDTH)
    }

    /// The mode banner (DESIGN §2-history, principle 5 — no hidden modes):
    /// a slim strip across the top of the document area naming what you're
    /// viewing, with the one verb (Restore) and the exit. It lives in the
    /// column's top padding — never over prose.
    pub(super) fn render_history_banner(&self, panel_w: f32, cx: &mut Context<Self>) -> impl IntoElement {
        // The banner obeys the strip's law too (history-strip §2): a
        // session-ranked automatic never prints its internal name — the
        // timestamp is the whole datum. Unnamed autos say "Auto-save", the
        // panel row's word.
        let label = self
            .history_view
            .as_ref()
            .map(|hv| {
                let e = &hv.entries[hv.selected];
                let stamp = format_unix(e.created_unix);
                if strip::session_named(&e.name, e.manual) {
                    stamp
                } else if e.name.is_empty() {
                    format!("Auto-save · {stamp}")
                } else {
                    format!("{} · {stamp}", e.name)
                }
            })
            .unwrap_or_default();
        div()
            .absolute()
            .top(px(BAR_HEIGHT))
            .left_0()
            .right(px(panel_w))
            .h(px(30.))
            .bg(rgb(0xF4F1EA))
            .border_b_1()
            .border_color(rgb(RULE_COLOR))
            .px(px(16.))
            .flex()
            .items_center()
            .gap(px(8.))
            .font_family("PT Serif")
            .text_size(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex_shrink_0().text_color(rgb(MUTED_COLOR)).child("Viewing:"))
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .text_color(rgb(TEXT_COLOR))
                    .child(label),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("restore-btn")
                    .flex_shrink_0()
                    .px(px(8.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .bg(rgb(0xE8DFC8))
                    .text_color(rgb(TEXT_COLOR))
                    .hover(|d| d.bg(rgb(0xDFD3B0)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            editor.restore_selected(cx);
                        }),
                    )
                    .child("Restore this version"),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(rgb(MUTED_COLOR))
                    .child("Esc to exit"),
            )
    }

    /// The history side panel (DESIGN §2-history): full-height, right,
    /// displaces the margin while open. Two-tier list — named checkpoints
    /// are first-class rows; runs of automatic ones collapse into
    /// expandable "N auto-checkpoints" rows (Figma's answer to autosave
    /// noise). vs-prev/vs-draft rides the bottom as a segmented control.
    pub(super) fn render_history_panel(&self, panel_w: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let empty_expanded = HashSet::new();
        let hv = self.history_view.as_ref();
        let materializing = hv.is_some_and(|h| h.materializing);
        let (entries, selected, named_only, compare_current, expanded) = match hv {
            Some(hv) => (
                hv.entries.as_slice(),
                hv.selected,
                hv.named_only,
                hv.compare_current,
                &hv.expanded,
            ),
            None => (&[][..], 0, false, false, &empty_expanded),
        };
        // One checkpoint row: dot marker (drawn: ●/○ aren't in PT), name,
        // time, word delta, drift scalar when flagged. Double-click renames
        // in place. Expanded auto rows indent under their group row.
        let entry_row = |ix: usize, e: &HistoryEntry, indent: bool| {
            let stamp = format_unix(e.created_unix);
            let (_, time) = stamp.split_once(' ').unwrap_or((stamp.as_str(), ""));
            let time = time.to_owned();
            // The strip's law applies to the panel too (history-strip §2: no
            // string containing "session" reaches the chrome, ever): a
            // session-ranked automatic's datum is its TIMESTAMP, never the
            // internal name. Writer-named rows are untouched — a manual name
            // outranks the vocabulary in `session_named`.
            let session = strip::session_named(&e.name, e.manual);
            // Word delta against the previous version, spelled with its
            // unit (the bare "+412 −0" read as a riddle).
            let (ins, del) = e.delta;
            let delta = match (ins, del) {
                (0, 0) => String::new(),
                (i, 0) => format!("+{i} words"),
                (0, d) => format!("−{d} words"),
                (i, d) => format!("+{i} −{d} words"),
            };
            div()
                .id(("hist-row", ix))
                .px(px(8.))
                .py(px(4.))
                .when(indent, |d| d.pl(px(20.)))
                .rounded(px(5.))
                .cursor(CursorStyle::PointingHand)
                .when(ix == selected, |d| d.bg(rgba(0x1A1A1812u32)))
                .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |editor, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if ev.click_count >= 2 {
                            editor.start_rename(ix, window, cx);
                        } else {
                            editor.history_select(ix, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(
                            match self
                                .rename_input
                                .as_ref()
                                .filter(|(rix, _)| *rix == ix)
                            {
                                Some((_, input)) => {
                                    div().flex_1().child(input.clone())
                                }
                                None => div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .size(px(7.))
                                            .rounded_full()
                                            .when(e.manual, |d| {
                                                d.bg(rgb(TEXT_COLOR))
                                            })
                                            .when(!e.manual, |d| {
                                                d.border_1().border_color(
                                                    rgb(MUTED_COLOR),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_color(if e.name.is_empty() {
                                                rgb(MUTED_COLOR)
                                            } else {
                                                rgb(TEXT_COLOR)
                                            })
                                            // Bold marks a writer's deliberate
                                            // name, never a stamped datum.
                                            .when(e.manual && !session, |d| {
                                                d.font_weight(FontWeight::BOLD)
                                            })
                                            // Autos have no name: label them so
                                            // the row never reads as a blank.
                                            // Session-ranked automatics show
                                            // their timestamp as the datum.
                                            .child(if session {
                                                stamp.clone()
                                            } else if e.name.is_empty() {
                                                "Auto-save".to_owned()
                                            } else {
                                                e.name.clone()
                                            }),
                                    ),
                            },
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .ml(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(11.))
                                .child(
                                    // A session row's stamp IS the datum on
                                    // the left; repeating the time here would
                                    // print it twice. The delta still shows.
                                    div().text_color(rgb(MUTED_COLOR)).child(if session {
                                        delta
                                    } else if delta.is_empty() {
                                        time
                                    } else {
                                        format!("{time} · {delta}")
                                    }),
                                )
                                .when_some(e.drift_sigma, |d, s| {
                                    // Scalar caps at >10σ: beyond that the
                                    // number is noise, not information.
                                    d.child(div().text_color(rgb(0x8A6A3A)).child(
                                        if s >= 10. {
                                            ">10σ".to_owned()
                                        } else {
                                            format!("{s:+.1}σ")
                                        },
                                    ))
                                }),
                        ),
                )
                .into_any_element()
        };
        let day_header = |day: &str| {
            div()
                .px(px(8.))
                .pt(px(8.))
                .text_size(px(11.))
                .text_color(rgb(MUTED_COLOR))
                .child(day.to_owned())
                .into_any_element()
        };
        let mut last_day = String::new();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut ix = 0usize;
        while ix < entries.len() {
            let stamp = format_unix(entries[ix].created_unix);
            let (day, _) = stamp.split_once(' ').unwrap_or((stamp.as_str(), ""));
            if entries[ix].manual {
                if day != last_day {
                    last_day = day.to_owned();
                    rows.push(day_header(day));
                }
                rows.push(entry_row(ix, &entries[ix], false));
                ix += 1;
                continue;
            }
            // A run of automatic checkpoints: one collapsed row between
            // named neighbours; click (or arrow-stepping into it) unfolds.
            let end = entries[ix..]
                .iter()
                .position(|e| e.manual)
                .map_or(entries.len(), |p| ix + p);
            if named_only {
                ix = end;
                continue;
            }
            if day != last_day {
                last_day = day.to_owned();
                rows.push(day_header(day));
            }
            let n = end - ix;
            let is_open = expanded.contains(&ix);
            let holds_selection = (ix..end).contains(&selected);
            let gix = ix;
            rows.push(
                div()
                    .id(("hist-group", gix))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .cursor(CursorStyle::PointingHand)
                    .when(!is_open && holds_selection, |d| d.bg(rgba(0x1A1A1812u32)))
                    .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if let Some(hv) = &mut editor.history_view {
                                if !hv.expanded.remove(&gix) {
                                    hv.expanded.insert(gix);
                                }
                                cx.notify();
                            }
                        }),
                    )
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(7.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(MUTED_COLOR)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(MUTED_COLOR))
                            .child(format!(
                                "{n} automatic version{}",
                                if n == 1 { "" } else { "s" }
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED_COLOR))
                            .child(if is_open { "hide" } else { "show" }),
                    )
                    .into_any_element(),
            );
            if is_open {
                for (k, entry) in entries.iter().enumerate().take(end).skip(ix) {
                    rows.push(entry_row(k, entry, true));
                }
            }
            ix = end;
        }
        div()
            .id("history-panel")
            .absolute()
            .top(px(BAR_HEIGHT))
            .right_0()
            .bottom_0()
            .w(px(panel_w))
            .bg(rgb(0xF4F1EA))
            .border_l_1()
            .border_color(rgb(RULE_COLOR))
            .flex()
            .flex_col()
            .font_family("PT Serif")
            .text_size(px(13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(14.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(rgb(RULE_COLOR))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(TEXT_COLOR))
                            .child("History"),
                    )
                    .child(
                        // Named-only filter as a real checkbox-chip: the bare
                        // word "named" gave no hint it was a control.
                        div()
                            .id("named-only")
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(px(11.))
                            .text_color(if named_only {
                                rgb(TEXT_COLOR)
                            } else {
                                rgb(MUTED_COLOR)
                            })
                            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                            .tooltip(tip("Show only named versions", None))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(hv) = &mut editor.history_view {
                                        hv.named_only = !hv.named_only;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .size(px(11.))
                                    .rounded(px(2.))
                                    .border_1()
                                    .border_color(rgb(MUTED_COLOR))
                                    .when(named_only, |d| d.bg(rgb(TEXT_COLOR))),
                            )
                            .child("Named only"),
                    ),
            )
            .child(
                // The interaction model, stated where it is seen first
                // (it used to be a muted line buried at the very bottom).
                // Google-Docs rewind: preview by clicking, restore is safe.
                div()
                    .px(px(14.))
                    .py(px(7.))
                    .border_b_1()
                    .border_color(rgb(RULE_COLOR))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(rgb(MUTED_COLOR))
                    .child(
                        "Click a version to preview it in the document; Up/Down steps through \
                         them. Double-click a name to rename; clear it to un-name. Restore \
                         brings a version back — undoable, like everything here. Nothing is \
                         ever lost.",
                    ),
            )
            // A legacy file's first history open: versions are being read out
            // of the old format in the background (once, ever) — the rows are
            // already here, previews land in a moment.
            .when(materializing, |d| {
                d.child(
                    div()
                        .px(px(14.))
                        .py(px(7.))
                        .border_b_1()
                        .border_color(rgb(RULE_COLOR))
                        .text_size(px(11.))
                        .text_color(rgb(MUTED_COLOR))
                        .child("Assembling version previews — a moment…"),
                )
            })
            .child(
                div()
                    .id("history-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows),
            )
            .when(compare_current, |d| {
                // vs-draft: how the draft sits against the self-baseline,
                // plus descriptive stylometry between the selected version
                // and the draft (rhythm first — research: flattening
                // variance is the LLM-characteristic signal).
                let lang = match self.config.language {
                    Language::Ru => typograph::Lang::Ru,
                    Language::En => typograph::Lang::En,
                    Language::Auto => typograph::detect_lang(self.doc.rope().chars()),
                };
                let d = match self.voice_baseline.as_ref() {
                    Some(baseline) => {
                        // assess() requires the baseline's own language —
                        // the function-word vectors are per-language and
                        // differently sized.
                        let report = baseline.assess(&strop_core::voice::signature(
                            &self.doc.text(),
                            baseline.lang(),
                        ));
                        // Chrome is English-only (DESIGN §0.7), regardless of
                        // the document's language.
                        let headline = if report.overall_sigma > 2. {
                            format!(
                                "Voice: {:.1}σ outside your normal range ({} texts)",
                                report.overall_sigma, baseline.docs
                            )
                        } else {
                            format!("Voice: within your normal range ({} texts)", baseline.docs)
                        };
                        d.child(
                            div()
                                .px(px(14.))
                                .pt(px(6.))
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .text_size(px(11.))
                                // A voice anomaly is a descriptive flag, not an
                                // error — red is reserved (color language). The
                                // "Nσ outside your normal range" headline carries
                                // the signal in text, so it stays muted.
                                .text_color(rgb(MUTED_COLOR))
                                .children(std::iter::once(headline).chain(report.flags)),
                        )
                    }
                    None => d,
                };
                let drift = self
                    .history_view
                    .as_ref()
                    .map(|hv| {
                        let from =
                            strop_core::voice::signature(&hv.entries[hv.selected].text, lang);
                        let to = strop_core::voice::signature(&self.doc.text(), lang);
                        strop_core::voice::describe_drift(&from, &to, lang)
                    })
                    .unwrap_or_default();
                d.when(!drift.is_empty(), |d| {
                    d.child(
                        div()
                            .px(px(14.))
                            .pt(px(6.))
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .text_size(px(11.))
                            .text_color(rgb(0x8A6A3A))
                            .children(
                                std::iter::once("Voice drift (v0, descriptive):".to_owned())
                                    .chain(drift),
                            ),
                    )
                })
            })
            .child(
                // Pinned at the panel bottom (the Docs "Show changes"
                // position): what the canvas diff compares against.
                div()
                    .border_t_1()
                    .border_color(rgb(RULE_COLOR))
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .px(px(2.))
                            .text_size(px(11.))
                            .text_color(rgb(MUTED_COLOR))
                            .child("Show changes in the document, compared against:"),
                    )
                    .child(
                        div().flex().text_size(px(12.)).children(
                            [("Previous version", false), ("Current draft", true)].map(
                                |(label, value)| {
                                    let on = compare_current == value;
                                    div()
                                        .id(label)
                                        .flex_1()
                                        .py(px(3.))
                                        .flex()
                                        .justify_center()
                                        .cursor(CursorStyle::PointingHand)
                                        .border_1()
                                        .border_color(rgb(RULE_COLOR))
                                        .when(!value, |d| d.rounded_l(px(5.)))
                                        .when(value, |d| d.rounded_r(px(5.)).border_l_0())
                                        .when(on, |d| {
                                            d.bg(rgb(0xE8DFC8)).text_color(rgb(TEXT_COLOR))
                                        })
                                        .when(!on, |d| {
                                            d.text_color(rgb(MUTED_COLOR))
                                                .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |editor, _: &MouseDownEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    if let Some(hv) =
                                                        &mut editor.history_view
                                                        && hv.compare_current != value
                                                    {
                                                        hv.compare_current = value;
                                                        editor.rebuild_preview();
                                                        cx.notify();
                                                    }
                                                },
                                            ),
                                        )
                                        .child(label)
                                },
                            ),
                        ),
                    ),
            )
    }
}

/// One rewind-list entry, materialized on entering history mode.
pub(super) struct HistoryEntry {
    pub(super) name: String,
    pub(super) created_unix: i64,
    pub(super) manual: bool,
    pub(super) text: String,
    /// Formatting at this checkpoint — projected into the preview so the
    /// document doesn't strip to plain text while time-travelling.
    pub(super) spans: SpanSet,
    pub(super) blocks: BlockMap,
    /// (+words, -words) vs the previous checkpoint.
    pub(super) delta: (usize, usize),
    /// Voice drift vs the writer's self-baseline, in LOO sigmas — set only
    /// when the baseline exists AND the checkpoint sits outside the normal
    /// range (>2σ). Scalars in the list; prose diff on the canvas.
    pub(super) drift_sigma: Option<f32>,
}

/// History mode (DESIGN §2-history, the Docs/Figma hybrid): right side
/// panel with a two-tier list + the document as read-only diff canvas.
pub(super) struct HistoryView {
    pub(super) entries: Vec<HistoryEntry>,
    pub(super) selected: usize,
    pub(super) named_only: bool,
    /// false: diff vs previous checkpoint ("work of that session");
    /// true: diff vs the current draft ("what restoring would change").
    pub(super) compare_current: bool,
    /// Expanded auto-checkpoint runs, keyed by the run's first entry index.
    /// Runs are collapsed by default (Figma's answer to autosave noise);
    /// arrow-stepping into one unfolds it.
    pub(super) expanded: HashSet<usize>,
    /// A legacy file's states are still being materialized in the background
    /// (backfill_checkpoint_states): rows show names/dates only, the preview
    /// and restore wait. Once per file, ever — the states persist.
    pub(super) materializing: bool,
}

/// First index of the run of consecutive auto checkpoints containing `ix`
/// (caller guarantees `entries[ix]` is automatic).
pub(super) fn auto_group_start(entries: &[HistoryEntry], ix: usize) -> usize {
    let mut start = ix;
    while start > 0 && !entries[start - 1].manual {
        start -= 1;
    }
    start
}

/// The materialized preview: merged diff text + styled ranges (bytes).
/// Formatting is projected from both diff sides — kept/inserted content
/// carries the newer version's spans and block kinds, deleted content the
/// older version's — so history reads as the document, not as plain text.
#[derive(Clone)]
pub(super) struct PreviewDoc {
    pub(super) text: String,
    pub(super) inserts: Vec<Range<usize>>,
    pub(super) deletes: Vec<Range<usize>>,
    pub(super) spans_bytes: Vec<(Range<usize>, InlineAttr)>,
    pub(super) kinds: Vec<BlockKind>,
    /// The previewed state's OWN boundary + era (time-persistence 5: "past
    /// states keep their own geometry" is about what the writer SEES). The
    /// strip carries the reconstruction's exact seam; the panel's
    /// two-geometry diff takes the newer side's (the same rule its block
    /// styles follow). Drawn read-only; None = no seam at that moment.
    pub(super) boundary: Option<(strop_core::document::BoundaryEra, usize)>,
    /// `text` and `kinds` as a document, for the caret to walk. Made at the
    /// first step; clones share it.
    pub(super) page: std::rc::Rc<std::cell::OnceCell<Document>>,
}

pub(super) fn compare_selected_text(
    a: &PreviewDoc,
    b: &PreviewDoc,
    side_b: bool,
    range: Range<usize>,
) -> String {
    let source = if side_b { b } else { a };
    let range = range.start.min(source.text.len())..range.end.min(source.text.len());
    source.text.get(range).unwrap_or("").to_owned()
}

/// Project a byte anchor through the paragraph geometry which painted the
/// preview. Keeping this pure makes the past lane incapable of falling back
/// to a document fraction when an anchor cannot be proved.
pub(super) fn preview_anchor_y(
    paragraphs: &[(Range<usize>, f32)],
    anchor: usize,
) -> Option<f32> {
    let ix = paragraphs.partition_point(|(range, _)| range.end < anchor);
    paragraphs.get(ix).and_then(|(range, top)| {
        (anchor >= range.start && anchor <= range.end).then_some(*top)
    })
}

#[derive(Clone)]
pub(super) struct PastMarginCard {
    pub(super) id: u64,
    pub(super) kind: NoteKind,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) anchor: Option<Range<usize>>,
    pub(super) orphaned: bool,
    pub(super) unverified: bool,
    pub(super) skeleton: bool,
}

impl Editor {
    /// Frozen §3b projection. It deliberately has no ids, listeners, hover
    /// styling, composer, or verbs: the past is readable evidence, not a
    /// second live margin.
    pub(super) fn render_past_margin(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        self.past_stamps.set(0);
        if !self.margin_fits(window) || !self.strip.is_parked() {
            return None;
        }
        let cards = self.past_cards_at(self.strip.pos_ms);
        if cards.is_empty() { return None; }
        let frame = self.last_frame.as_ref()?;
        let col_right = self.column_right(window);
        let lane_left = col_right + 20.;
        let geometry: Vec<(Range<usize>, f32)> = frame.paragraphs.iter()
            .map(|p| (p.range.clone(), f32::from(p.top))).collect();
        let preview = self.history_preview.as_ref()?;
        let rope = ropey::Rope::from_str(&preview.text);
        let floor = self.margin_card_floor();
        let viewport_bottom = f32::from(frame.bounds.origin.y + frame.viewport_height);
        let mut projected = Vec::new();
        let mut detached = Vec::new();
        for card in cards {
            let anchor = card.anchor.as_ref().and_then(|range| {
                let byte = rope.char_to_byte(range.start.min(rope.len_chars()));
                preview_anchor_y(&geometry, byte)
            });
            let machine = card.kind == NoteKind::Diagnosis;
            let title = if machine { card.title.as_str() } else { "" };
            let height = Self::measure_card_height(window, title, &card.body,
                if machine { 0. } else { 1. });
            let item = (card, anchor, height);
            if anchor.is_some() && !item.0.orphaned {
                projected.push(item);
            } else {
                detached.push(item);
            }
        }
        projected.sort_by(|a, b| a.1.unwrap().total_cmp(&b.1.unwrap()));
        // The thread-click focus is the packer's active card (Pass 3): the
        // clicked card is guaranteed a place in the lane instead of being
        // culled at the edge the reveal landed on.
        let focus = self.past_card_focus.map(|(id, _)| id);
        let items: Vec<PlaceItem> = projected.iter().map(|(card, anchor, height)| PlaceItem {
            anchor: f32::from(frame.bounds.origin.y) + anchor.unwrap()
                - f32::from(frame.scroll_top),
            height: *height,
            pin: true,
            active: focus == Some(card.id),
        }).collect();
        let tops = place_margin_cards(&items, floor, viewport_bottom, MARGIN_GAP);
        let mut orphan_top = viewport_bottom;
        detached.reverse();
        let placed = projected.into_iter().zip(tops)
            .chain(detached.into_iter().map(|item| {
                orphan_top -= item.2 + MARGIN_GAP;
                (item, orphan_top)
            }));
        let children = placed.filter_map(|((card, anchor_y, height), top)| {
            if top + height < floor || top > viewport_bottom { return None; }
            let detached = anchor_y.is_none() || card.orphaned;
            let machine = card.kind == NoteKind::Diagnosis;
            let id = card.id;
            let target = anchor_y;
            Some(div().id(("past-card", id)).absolute().top(px(top)).left(px(8.))
                .w(px(MARGIN_WIDTH - 8.)).p(px(8.))
                .rounded(px(if machine { 3. } else { 9. }))
                .bg(rgb(if card.unverified { STALE_BG } else if machine {
                    DIAGNOSIS_CARD_BG
                } else { NOTE_CARD_BG }))
                .border_1().border_color(rgb(if self.strip_ui.hover_thread == Some(id)
                    || self.past_card_focus.is_some_and(|(focus, _)| focus == id)
                { 0x7C8791 } else { RULE_COLOR }))
                .cursor(CursorStyle::PointingHand)
                .on_mouse_down(MouseButton::Left,
                    cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(y) = target
                            && let Some(frame) = editor.last_frame.as_ref()
                        {
                            editor.scroll_top = px(y).clamp(px(0.), frame.max_scroll());
                            cx.notify();
                        }
                    }))
                .font_family("PT Serif").text_size(px(13.))
                .text_color(rgb(if card.unverified { MUTED_COLOR } else { TEXT_COLOR }))
                .when(card.skeleton, |d| {
                    self.past_stamps.set(self.past_stamps.get() + 1);
                    d.child(
                        div().mb(px(3.)).font_family("PT Sans").text_size(px(10.))
                            .text_color(rgb(MUTED_COLOR)).child("Now")
                    )
                })
                .when(machine && !card.title.is_empty(), |d| {
                    d.child(div().font_weight(FontWeight::BOLD).child(card.title.clone()))
                })
                .child(if card.body.is_empty() && !machine {
                    "(empty note)".to_string()
                } else { card.body.clone() })
                .when(card.skeleton, |d| d.child(
                    div().mt(px(4.)).text_size(px(10.)).text_color(rgb(MUTED_COLOR))
                        .child("◇")
                ))
                .when(detached, |d| d.child(
                    div().mt(px(4.)).text_size(px(10.)).text_color(rgb(MUTED_COLOR))
                        .child("◇ detached")
                )).into_any_element())
        }).collect::<Vec<_>>();
        Some(div().absolute().left(px(lane_left)).top_0().bottom_0()
            .w(px(MARGIN_WIDTH)).children(children).into_any_element())
    }

    pub(super) fn render_compare_room(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let a = self.compare.preview.as_ref()?;
        let b = self.history_preview.as_ref()?;
        let pin = self.strip.pin_ms?;
        let now = self.strip.bake.as_ref()?.now_ms;
        let wide = compare_columns_fit(
            f32::from(window.viewport_size().width), DOC_MIN_WIDTH);
        let header = |letter: &'static str, ms, words, active| {
            div().flex_none().pb(px(8.)).mb(px(12.)).border_b_1()
                .when(active, |d| d.border_b_2())
                .border_color(rgb(if active { TEXT_COLOR } else { RULE_COLOR }))
                .font_family("PT Sans").text_size(px(11.)).text_color(rgb(MUTED_COLOR))
                .child(format!("{letter} · {}", strip::format_readout(ms, words, now)))
        };
        let marks = {
            let cached = self.compare.alignment.borrow();
            if cached.as_ref().is_some_and(|(a_ms, b_ms, _)| {
                *a_ms == pin && *b_ms == self.strip.pos_ms
            }) {
                cached.as_ref().unwrap().2.clone()
            } else {
                drop(cached);
                let marks = strop_core::diff::paragraph_marks(&a.text, &b.text);
                *self.compare.alignment.borrow_mut() =
                    Some((pin, self.strip.pos_ms, marks.clone()));
                marks
            }
        };
        let side_cards = |text: &str, at_ms: i64| {
            let mut starts = Vec::new();
            let (mut char_at, mut byte_at) = (0, 0);
            for line in strop_core::lines::ranges(text) {
                let start = char_at + text[byte_at..line.start].chars().count();
                char_at = start + text[line.clone()].chars().count();
                byte_at = line.end;
                starts.push((start, char_at));
            }
            let mut by_par = vec![Vec::new(); starts.len().max(1)];
            let mut foot = Vec::new();
            for card in self.past_cards_at(at_ms) {
                if let Some(anchor) = card.anchor.as_ref()
                    && let Some(ix) = starts.iter().position(|(start, end)| {
                        anchor.start >= *start && anchor.start <= *end
                    })
                {
                    by_par[ix].push(card);
                } else {
                    foot.push(card);
                }
            }
            if let Some(last) = by_par.last_mut() { last.extend(foot); }
            by_par
        };
        let cards_a = side_cards(&a.text, pin);
        let cards_b = side_cards(&b.text, self.strip.pos_ms);
        let column = |letter, is_b, text: String, scroll: ScrollHandle| {
            let text_len = text.len();
            let (ms, words) = if is_b {
                (self.strip.pos_ms, self.strip.words_at)
            } else {
                (pin, self.strip.pin_words)
            };
            let active = self.compare.active_b == is_b;
            let side_marks = marks.clone();
            let margin_cards = if is_b { cards_b.clone() } else { cards_a.clone() };
            let scroll_a = self.compare.scroll_a.clone();
            let scroll_b = self.compare.scroll_b.clone();
            div().id(if is_b { "compare-column-b" } else { "compare-column-a" })
                .flex_1().h_full().min_w(px(DOC_MIN_WIDTH)).max_w(px(COL_MAX_WIDTH))
                .px(px(16.)).py(px(24.)).flex().flex_col()
                .track_scroll(&scroll).overflow_y_scroll()
                .child(header(letter, ms, words, active))
                // The reading room is read-only but quotable. A press selects
                // this column's source as one continuous passage; Copy then
                // slices that side, never the live document or the other side.
                .on_mouse_down(MouseButton::Left,
                    cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                        editor.compare.selection = Some((is_b, 0..text_len));
                        editor.compare.active_b = is_b;
                        cx.notify();
                    }))
                .on_scroll_wheel(cx.listener(move |editor, _: &ScrollWheelEvent, _, cx| {
                    editor.compare.active_b = is_b;
                    cx.notify();
                }))
                .children(strop_core::lines::split(&text).enumerate().map(|(par_ix, line)| {
                    let relevant: Vec<(usize, strop_core::diff::ParagraphMark)> = side_marks
                        .iter().copied().enumerate().filter(|(_, mark)| {
                            if is_b {
                                mark.new_par == Some(par_ix)
                                    || (mark.new_par.is_none() && mark.new_boundary == par_ix)
                            } else {
                                mark.old_par == Some(par_ix)
                                    || (mark.old_par.is_none() && mark.old_boundary == par_ix)
                            }
                        }).collect();
                    let par_scroll_a = scroll_a.clone();
                    let par_scroll_b = scroll_b.clone();
                    // min-width 0 lets the text shrink below its intrinsic
                    // line width and WRAP inside the column (the flex default
                    // of min-width:auto sized every row to its unwrapped line
                    // and the room clipped at one line per paragraph).
                    let prose = div().flex_1().min_w(px(0.))
                        .font_family("PT Serif").text_size(px(18.))
                        .line_height(px(30.)).text_color(rgb(TEXT_COLOR))
                        .child(line.to_owned());
                    let gutter = div().w(px(12.)).flex_none().relative()
                        .children(relevant.into_iter().map(|(mark_ix, mark)| {
                            let mark_scroll_a = par_scroll_a.clone();
                            let mark_scroll_b = par_scroll_b.clone();
                            let absent = if is_b { mark.new_par.is_none() } else {
                                mark.old_par.is_none()
                            };
                            let hovered = self.compare.hover_mark == Some(mark_ix);
                            let target_a = mark.old_par.unwrap_or(mark.old_boundary);
                            let target_b = mark.new_par.unwrap_or(mark.new_boundary);
                            div().id((if is_b { "compare-mark-b" } else {
                                    "compare-mark-a" }, mark_ix))
                                .absolute().top(px(if absent { 0. } else { 3. }))
                                .when(is_b, |d| d.right_0())
                                .when(!is_b, |d| d.left_0())
                                .w(px(if absent { 7. } else { 2. }))
                                .h(px(if absent { 2. } else { 24. }))
                                .bg(rgb(if hovered { 0xA87824 } else { 0xB89554 }))
                                .cursor(CursorStyle::PointingHand)
                                .on_hover(cx.listener(move |editor, hover: &bool, _, cx| {
                                    editor.compare.hover_mark = hover.then_some(mark_ix);
                                    cx.notify();
                                }))
                                .on_mouse_down(MouseButton::Left,
                                    cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        mark_scroll_a.scroll_to_top_of_item(target_a + 1);
                                        mark_scroll_b.scroll_to_top_of_item(target_b + 1);
                                    }))
                        }));
                    let past = div().w(px(150.)).flex_none().flex().flex_col().gap(px(6.))
                        .children(margin_cards.get(par_ix).into_iter().flatten().map(|card| {
                            let machine = card.kind == NoteKind::Diagnosis;
                            div().p(px(7.)).rounded(px(if machine { 3. } else { 9. }))
                                .border_1().border_color(rgb(RULE_COLOR))
                                .bg(rgb(if card.unverified { STALE_BG } else if machine {
                                    DIAGNOSIS_CARD_BG
                                } else { NOTE_CARD_BG }))
                                .font_family("PT Serif").text_size(px(12.))
                                .text_color(rgb(if card.unverified { MUTED_COLOR } else {
                                    TEXT_COLOR
                                }))
                                .when(card.skeleton, |d| d.child(
                                    div().font_family("PT Sans").text_size(px(10.)).child("Now")
                                ))
                                .when(machine && !card.title.is_empty(), |d| d.child(
                                    div().font_weight(FontWeight::BOLD).child(card.title.clone())
                                ))
                                .child(card.body.clone())
                                .when(card.skeleton, |d| d.child(
                                    div().text_size(px(10.)).child("◇")
                                ))
                                .when(card.orphaned || card.anchor.is_none(), |d| d.child(
                                    div().text_size(px(10.)).child("◇ detached")
                                ))
                        }));
                    if is_b {
                        div().w_full().flex_none().flex().items_start()
                            .child(prose).child(gutter).child(past)
                    } else {
                        div().w_full().flex_none().flex().items_start()
                            .child(past).child(gutter).child(prose)
                    }
                }))
        };
        let controls = div().absolute().top(px(BAR_HEIGHT + 8.)).right(px(20.))
            .flex().items_center().gap(px(8.))
            .when(!wide, |d| d
                .child(div().id("compare-a").cursor(CursorStyle::PointingHand).child("A")
                    .on_mouse_down(MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                            editor.compare.show_b = false;
                            editor.compare.active_b = false; cx.notify();
                        })))
                .child(div().id("compare-b").cursor(CursorStyle::PointingHand).child("B")
                    .on_mouse_down(MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                            editor.compare.show_b = true;
                            editor.compare.active_b = true; cx.notify();
                        }))));
        Some(div().id("compare-room").absolute().top(px(BAR_HEIGHT)).bottom(px(strip::STRIP_H))
            .left_0().right_0().occlude().bg(rgb(0xF7F5EF)).overflow_hidden()
            .flex().justify_center().gap(px(24.))
            .when(wide, |d| d.child(column("A", false, a.text.clone(),
                    self.compare.scroll_a.clone()))
                .child(column("B", true, b.text.clone(), self.compare.scroll_b.clone())))
            .when(!wide && !self.compare.show_b,
                |d| d.child(column("A", false, a.text.clone(), self.compare.scroll_a.clone())))
            .when(!wide && self.compare.show_b,
                |d| d.child(column("B", true, b.text.clone(), self.compare.scroll_b.clone())))
            .child(controls).into_any_element())
    }
}
