//! The one field for commands, headings, find and replace.

use super::*;

/// The one field while it is open, and what it remembers between openings.
pub(super) struct Omni {
    /// The omnibox (DESIGN §2-omnibox, PLAN.md E1): one summoned-not-mounted
    /// top-centre field that finds (plain), runs commands (`>`) or jumps to
    /// headings (`@`). `palette_*` is its backing state across all modes.
    pub(super) input: Option<Entity<TextField>>,
    pub(super) selected: usize,
    /// The omni-list's scroll state (`render_omni`'s "omni-list" div),
    /// persisted across frames so it survives the per-frame rebuild. Mouse
    /// wheel scrolling drives it directly (GPUI's normal `track_scroll`
    /// wiring); keyboard navigation additionally nudges it via
    /// `omni_scroll_into_view` so the selected row can't wander past the
    /// visible window — a `scroll_to_item` request is a no-op when the row
    /// is already on-screen, so it never fights a manual wheel scroll.
    pub(super) scroll: ScrollHandle,
    /// Mirror of the palette query (debug_cursor has no `cx` to read the
    /// input entity); maintained by the palette's observe hook.
    pub(super) query: String,
    /// The selection the omnibar opened on (06 §1, critique S3/P13): the
    /// find preview walks `selected_range` across matches as you type, so
    /// Esc must walk it home — cancel restores this, Enter-executed jumps
    /// don't (travel was the point), and click-away doesn't either (the
    /// click placed a new caret on purpose).
    pub(super) came_from: Option<Range<usize>>,
    /// Per-command execution counts (DESIGN §3.3, hit-frequency
    /// ordering): loaded from disk at palette open, written through on
    /// every palette execution — the palette becomes *your* instrument.
    pub(super) freq: HashMap<String, u32>,
    /// The recent documents as listed when the omnibar opened: another
    /// window reordering them must not change what a click opens.
    pub(super) recents: Vec<std::path::PathBuf>,
    /// Replace field (ctrl-h adds it under the omnibox query): Enter on it
    /// replaces the current match; the All button replaces every match (one
    /// undo). The current-match index is `omni.selected` (find mode).
    pub(super) replace_input: Option<Entity<TextField>>,
    /// Replace All's result data, kept in the initiating omnibar until the
    /// query/replacement changes or the surface closes.
    pub(super) replace_result: Option<String>,
}

impl Omni {
    pub(super) fn new() -> Self {
        Self {
            input: None,
            selected: 0,
            scroll: ScrollHandle::new(),
            query: String::new(),
            came_from: None,
            freq: HashMap::new(),
            recents: Vec::new(),
            replace_input: None,
            replace_result: None,
        }
    }
}

/// The omnibar's widest width (06 §1, S4): the empty runway IS the type-here
/// affordance. ONE width for the field and its dropdown — equal boxes, equal
/// centres, so all four edges agree (the width-coherence papercut) — computed
/// by `omni_field_width` from the live window so a narrow bar never squeezes
/// the window controls.
pub(super) const OMNI_FIELD_W: f32 = 400.;

/// The menu button's footprint on the pill's left flank (icon 13 + 2×6
/// padding + 6 gap): the ENSEMBLE [≡ · field] claims the third, so the
/// field cedes this much — the side thirds keep the width they had when
/// the field stood alone.
pub(super) const OMNI_MENU_W: f32 = 31.;

/// The one omnibar width, shared by the titlebar field and its dropdown: a
/// third of the window (minus the menu button riding the field's flank),
/// capped. Both surfaces call this — they can never disagree.
pub(super) fn omni_field_width(window: &Window) -> f32 {
    (f32::from(window.viewport_size().width) / 3.).clamp(191., OMNI_FIELD_W) - OMNI_MENU_W
}

impl Editor {
    /// The omnibox (DESIGN §2-omnibox): one top-centre field, prefix-
    /// dispatched — plain text finds, `>` runs a command, `@` jumps to a
    /// heading. `omni.input` is its field; the `palette_*` machinery is
    /// shared across all three modes. `initial` seeds the query (and so the
    /// mode): "" = find, ">" = command, "@" = heading.
    pub(super) fn open_omni(&mut self, initial: String, window: &mut Window, cx: &mut Context<Self>) {
        // One situational popup at a time (§0.6): summoning the omnibar
        // stands the editor menu down.
        self.close_editor_menu(cx);
        // A fresh field every open (the old entity drops); PaletteInput
        // context gives it up/down row motion and the editing chords.
        let input = cx.new(|cx| TextField::palette(cx, initial.clone()));
        cx.observe(&input, |editor, input, cx| {
            let q = input.read(cx).content.clone();
            editor.omni.query = q.clone();
            editor.omni.replace_result = None;
            editor.omni.selected = 0; // query changed: selection restarts
            // Find previews live — the match scrolls into view as you type,
            // behind the omnibox (this is what dissolves the old bottom-strip
            // "match hidden under the find field" bug).
            if matches!(omni_mode(&q).0, OmniMode::Find) {
                editor.omni_apply_match(0, cx);
            } else {
                // Selection restarted at row 0 (above): the list should
                // follow it back to the top, not stay scrolled wherever the
                // previous query's browsing left it.
                editor.omni_scroll_into_view(0);
                if let Some(sel) = editor.omni.came_from.clone() {
                    // Leaving find mode (a `>` or `@` prefix) would park the
                    // preview selection on the last match — and a command
                    // executed next would act on it (the cross-mode selection
                    // leak, extraction audit #23). Walk it home; deleting the
                    // prefix re-enters find and re-previews.
                    let max = editor.doc.len_bytes();
                    editor.selected_range = sel.start.min(max)..sel.end.min(max);
                    editor.selection_reversed = false;
                }
            }
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &input,
            window,
            |editor, input, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Commit(_) => {
                    let q = input.read(cx).content.clone();
                    // Find: Enter cycles to the next match, bar stays open.
                    // Command/heading: Enter runs the selected row and closes.
                    if matches!(omni_mode(&q).0, OmniMode::Find) {
                        editor.omni_find_next(cx);
                    } else {
                        editor.execute_palette_entry(&q, editor.omni.selected, window, cx);
                    }
                }
                TextFieldEvent::Cancel => {
                    // Esc restores the selection the omnibar opened on (S3,
                    // P13): the find preview walked `selected_range` across
                    // matches; cancel walks it home and scrolls it back in.
                    // This IS the excursion's Esc-home for a find that jumped
                    // below the seam, so it clears the latch too (or a later
                    // scroll-entered caret would teleport) — and remembers the
                    // skim stop as `pile_end` when the preview was parked there.
                    if editor.excursion.take().is_some() && editor.caret_in_scraps() {
                        editor.pile_end = Some(editor.cursor_offset());
                    }
                    if let Some(sel) = editor.omni.came_from.take() {
                        // Replace may have moved the letters under it.
                        let doc = &editor.doc;
                        let snap = |byte: usize| {
                            doc.char_to_byte(doc.rope().byte_to_char(byte.min(doc.len_bytes())))
                        };
                        editor.selected_range = snap(sel.start)..snap(sel.end);
                        editor.selection_reversed = false;
                        editor.autoscroll_request = true;
                    }
                    editor.close_palette(window, cx)
                }
            },
        )
        .detach();
        let input_focus = input.read(cx).focus_handle.clone();
        window.focus(&input_focus, cx);
        self.omni.came_from = Some(self.selected_range.clone());
        self.omni.input = Some(input);
        self.omni.replace_input = None;
        self.omni.replace_result = None;
        self.omni.selected = 0;
        self.omni.query = initial.clone();
        // The handle outlives any one open/close cycle (it lives on the
        // Editor); a fresh open must not inherit wherever the last session
        // left the list scrolled.
        self.omni_scroll_into_view(0);
        // Read once per open, not per keystroke; executions write through to
        // disk AND to this copy, so the session stays self-consistent.
        self.omni.freq = crate::files::load_palette_freq();
        self.omni.recents = crate::files::recents();
        if !initial.is_empty() && matches!(omni_mode(&initial).0, OmniMode::Find) {
            self.omni_apply_match(0, cx);
        }
        cx.notify();
    }

    /// ctrl-f / the titlebar search pill: the omnibox in find mode, seeded
    /// with the selection so "select, ctrl-f" searches for it.
    pub(super) fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        let seed = if self.selected_range.is_empty() {
            String::new()
        } else {
            // The seam never enters the query (scopes-search 2): a spanning
            // selection seeds the joined fragments, separator stripped.
            self.preview_selection()
                .unwrap_or_else(|| self.selection_text(&self.selected_range.clone()))
        };
        self.open_omni(seed, window, cx);
    }

    /// The find-mode match ranges for the current query (empty otherwise).
    /// Case-insensitive (first-lowercase-char folding — exact for RU/EN,
    /// approximate for ß-class expansions).
    pub(super) fn omni_match_ranges(&self) -> Vec<Range<usize>> {
        match omni_mode(&self.omni.query) {
            (OmniMode::Find, rest) => self.find_matches(rest),
            _ => Vec::new(),
        }
    }

    /// The find matches split by region (scopes-search 2): (in the piece,
    /// in scraps, capped). `capped` = the 500-match cap was hit, so the true
    /// totals are unknown — an announced split must degrade to "500+", never
    /// state an exact lie.
    pub(super) fn find_split(&self, matches: &[Range<usize>]) -> (usize, usize, bool) {
        let m = self.doc.manuscript_char_range();
        let (ms, me) = (self.doc.char_to_byte(m.start), self.doc.char_to_byte(m.end));
        let piece = matches
            .iter()
            .filter(|r| r.start >= ms && r.start < me)
            .count();
        (piece, matches.len() - piece, matches.len() >= 500)
    }

    /// Move the document selection to the ix-th find match and scroll it into
    /// view (live preview for type / arrow / Enter / click). No-op off find
    /// mode or with no matches.
    pub(super) fn omni_apply_match(&mut self, ix: usize, cx: &mut Context<Self>) {
        let matches = self.omni_match_ranges();
        if matches.is_empty() {
            return;
        }
        let ix = ix.min(matches.len() - 1);
        self.omni.selected = ix;
        self.omni_scroll_into_view(ix);
        // A find jump landing below the seam is a TRAVEL: it arms the
        // excursion latch (scopes-search 1) with home = the pre-find caret
        // (omni.came_from) and the scroll before this jump — so Esc-Esc
        // habituation works: Esc closes find, Esc travels home.
        let scroll_before = f32::from(self.scroll_top);
        self.selected_range = matches[ix].clone();
        self.selection_reversed = false;
        let start_ch = self
            .doc
            .rope()
            .byte_to_char(self.selected_range.start.min(self.doc.len_bytes()));
        if self.excursion.is_none()
            && self.doc.region_of_char(start_ch) == strop_core::document::Region::Scraps
        {
            let home = self
                .omni.came_from
                .as_ref()
                .map(|r| r.end)
                .unwrap_or(self.last_manuscript_caret);
            self.excursion = Some((home, scroll_before));
        }
        self.bump_activity();
        cx.notify();
    }

    /// Enter in find mode: advance to the next match, wrapping.
    pub(super) fn omni_find_next(&mut self, cx: &mut Context<Self>) {
        let matches = self.omni_match_ranges();
        if matches.is_empty() {
            return;
        }
        let next = (self.omni.selected + 1) % matches.len();
        self.omni_apply_match(next, cx);
    }

    /// ctrl-shift-p / F10 / the titlebar menu button: the omnibox in command
    /// mode — every command the app has, searchable, chord on the row (the
    /// menu bar of a chrome-minimal editor, PLAN.md E1). Already in command
    /// mode → close; in another mode → switch to it; closed → open.
    pub(super) fn toggle_palette(&mut self, _: &TogglePalette, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if self.omni.input.is_some()
            && matches!(omni_mode(&self.omni.query).0, OmniMode::Command)
        {
            self.close_palette(window, cx);
            return;
        }
        self.open_omni(">".into(), window, cx);
    }

    pub(super) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.omni.input = None;
        self.omni.replace_input = None;
        self.omni.replace_result = None;
        self.omni.came_from = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Commands first (ranked), then recent documents that match — the
    /// palette is both the menu and the door to the other essays. The
    /// empty state opens with a Frequent section (DESIGN §3.3): the five
    /// most-executed commands, which repeat in their home sections below.
    /// The rows for the current query, dispatched by prefix mode: find
    /// matches (with a line snippet), commands + frequent + recents, or
    /// headings filtered by the same fuzzy matcher.
    pub(super) fn omni_rows(&self, query: &str) -> Vec<OmniRow> {
        let (mode, rest) = omni_mode(query);
        match mode {
            OmniMode::Find => self
                .find_matches(rest)
                .into_iter()
                .take(100)
                .map(|range| {
                    let start = range.start.min(self.doc.len_bytes());
                    let line = self.doc.rope().byte_to_line(start);
                    OmniRow::Match {
                        line,
                        snippet: self.omni_line_snippet(line),
                        scraps: self.byte_in_scraps(start),
                    }
                })
                .collect(),
            OmniMode::Heading => self
                .outline_items()
                .into_iter()
                .filter(|(_, _, text, _)| {
                    rest.is_empty() || crate::commands::score_text(rest, text).is_some()
                })
                .map(|(_, level, text, byte)| OmniRow::Heading {
                    byte,
                    level,
                    text,
                    scraps: self.byte_in_scraps(byte),
                })
                .collect(),
            OmniMode::Command => {
                let mut rows: Vec<OmniRow> = Vec::new();
                if rest.trim().is_empty() {
                    rows.extend(
                        crate::commands::frequent(&self.omni.freq)
                            .into_iter()
                            .map(OmniRow::Frequent),
                    );
                }
                rows.extend(
                    crate::commands::ranked_with_freq(rest, &self.omni.freq)
                        .into_iter()
                        .map(OmniRow::Cmd),
                );
                let current = self.store.as_ref().map(|s| s.path().to_owned());
                for p in self.omni.recents.iter().cloned() {
                    if Some(&p) == current.as_ref() {
                        continue;
                    }
                    let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                    if rest.trim().is_empty()
                        || crate::commands::score_text(rest.trim(), name).is_some()
                    {
                        rows.push(OmniRow::Recent(p));
                    }
                }
                rows
            }
        }
    }

    /// A trimmed, length-capped preview of a document line, for find rows.
    pub(super) fn omni_line_snippet(&self, line: usize) -> String {
        let rope = self.doc.rope();
        if line >= rope.len_lines() {
            return String::new();
        }
        let raw: String = rope.line(line).chars().take(160).collect();
        let trimmed = raw.trim();
        let mut s: String = trimmed.chars().take(80).collect();
        if trimmed.chars().count() > 80 {
            s.push('…');
        }
        s
    }

    pub(super) fn execute_palette_entry(
        &mut self,
        query: &str,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.omni_rows(query);
        let Some(row) = rows.get(ix) else {
            return;
        };
        match row {
            OmniRow::Cmd(cmd) | OmniRow::Frequent(cmd) => {
                let cmd = *cmd;
                let action = (cmd.make)();
                // Frequency writes through on every execution (DESIGN
                // §3.3) — disk and the session's in-memory copy together.
                let count = crate::files::bump_palette_freq(cmd.label);
                self.omni.freq.insert(cmd.label.to_owned(), count);
                // Close first: focus returns to the document, so the action
                // lands exactly as if its chord had been pressed there.
                self.close_palette(window, cx);
                window.dispatch_action(action, cx);
            }
            OmniRow::Recent(path) => {
                let path = path.clone();
                self.close_palette(window, cx);
                crate::files::open_in_new_window(&path);
            }
            OmniRow::Match { .. } => {
                // Clicking/selecting a find row jumps to it and keeps the
                // omnibox open (find is iterative — Esc commits).
                self.omni_apply_match(ix, cx);
            }
            OmniRow::Heading { byte, .. } => {
                let byte = *byte;
                // An @-jump below the seam is a latch-setting travel
                // (scopes-search 7): home = the pre-jump caret and scroll.
                let home = (self.cursor_offset(), f32::from(self.scroll_top));
                let ch = self.doc.rope().byte_to_char(byte.min(self.doc.len_bytes()));
                let into_pile = self.doc.region_of_char(ch)
                    == strop_core::document::Region::Scraps;
                self.close_palette(window, cx);
                if into_pile && self.excursion.is_none() && !self.caret_in_scraps() {
                    self.excursion = Some(home);
                }
                self.set_cursor(byte.min(self.doc.len_bytes()), false, cx);
            }
        }
    }

    pub(super) fn palette_up(&mut self, _: &PaletteUp, _: &mut Window, cx: &mut Context<Self>) {
        let sel = self.omni.selected.saturating_sub(1);
        // Find mode previews the row live (selection + scroll); the others
        // just move the highlight.
        if matches!(omni_mode(&self.omni.query).0, OmniMode::Find) {
            self.omni_apply_match(sel, cx);
        } else {
            self.omni.selected = sel;
            self.omni_scroll_into_view(sel);
            cx.notify();
        }
    }

    pub(super) fn palette_down(&mut self, _: &PaletteDown, _: &mut Window, cx: &mut Context<Self>) {
        let len = self
            .omni.input
            .as_ref()
            .map_or(0, |i| self.omni_rows(&i.read(cx).content).len());
        if len == 0 {
            return;
        }
        let sel = (self.omni.selected + 1).min(len - 1);
        if matches!(omni_mode(&self.omni.query).0, OmniMode::Find) {
            self.omni_apply_match(sel, cx);
        } else {
            self.omni.selected = sel;
            self.omni_scroll_into_view(sel);
            cx.notify();
        }
    }

    /// Nudge the omni-list to keep row `ix` visible (the fold bug this
    /// closes: keyboard `palette_up`/`palette_down` used to move the
    /// highlight past the visible window without scrolling — the writer
    /// navigated blind). `ScrollHandle::scroll_to_item` requests the
    /// *minimal* correction and is a no-op when `ix` is already on-screen,
    /// so this never fights a manual mouse-wheel scroll that hasn't been
    /// invalidated by a fresh selection.
    pub(super) fn omni_scroll_into_view(&self, ix: usize) {
        let rows = self.omni_rows(&self.omni.query);
        if rows.is_empty() {
            return;
        }
        let ix = ix.min(rows.len() - 1);
        if ix == 0 {
            // A direct reset, not an item-based scroll: on the very first
            // frame the omnibox ever opens, GPUI hasn't measured this div's
            // own viewport bounds yet (`ScrollHandle::bounds` lags a frame
            // behind the child bounds `scroll_to_item` math needs), so it
            // can undershoot by a row on a cold open. Setting the offset
            // straight to zero sidesteps that — and also reaches row 0's
            // section header in grouped mode (bare `>`), which `scroll_to_
            // item(0)` alone would only promise is "somewhere visible".
            self.omni.scroll.set_offset(point(px(0.), px(0.)));
            return;
        }
        let (mode, rest) = omni_mode(&self.omni.query);
        let grouped = mode == OmniMode::Command && rest.trim().is_empty();
        self.omni.scroll.scroll_to_item(omni_child_index(&rows, grouped, ix));
    }

    pub(super) fn render_omni(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let field_w = omni_field_width(window);
        let input = self.omni.input.clone().expect("omnibox open");
        let query = input.read(cx).content.clone();
        let (mode, rest) = omni_mode(&query);
        let rows = self.omni_rows(&query);
        let selected = self.omni.selected.min(rows.len().saturating_sub(1));
        // Sections group only the command empty-state (Frequent / File / …);
        // find and heading rows are flat.
        let grouped = mode == OmniMode::Command && rest.trim().is_empty();
        let home = crate::paths::home_dir().to_string_lossy().into_owned();
        let mut list = div()
            .id("omni-list")
            .track_scroll(&self.omni.scroll)
            .max_h(px(420.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pb(px(6.));
        let mut last_section = "";
        for (ix, row) in rows.iter().enumerate() {
            let missing = matches!(row, OmniRow::Recent(path) if !path.exists());
            if grouped {
                let section = omni_row_section(row);
                if section != last_section {
                    last_section = section;
                    list = list.child(
                        div()
                            .px(px(12.))
                            .pt(px(10.))
                            .pb(px(2.))
                            .text_size(px(10.))
                            .text_color(rgb(MUTED_COLOR))
                            .child(section.to_uppercase()),
                    );
                }
            }
            // Left label, optional right detail, optional leading gutter
            // (find's line number / heading's level indent).
            let (label, right, lead): (String, Option<String>, Option<String>) = match row {
                OmniRow::Cmd(cmd) | OmniRow::Frequent(cmd) => {
                    (cmd.label.to_owned(), cmd.keys.map(|k| keys::label(k).to_string()), None)
                }
                OmniRow::Recent(p) => {
                    let mut stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("?").to_owned();
                    if missing {
                        stem.push_str(" · missing");
                    }
                    let dir = p
                        .parent()
                        .map(|d| d.display().to_string().replace(&home, "~"))
                        .unwrap_or_default();
                    (stem, Some(dir), None)
                }
                OmniRow::Match { line, snippet, scraps, .. } => (
                    snippet.clone(),
                    // The region as DATA, the find-split's register: a row
                    // that jumps into the pile says so before the jump.
                    scraps.then(|| "scraps".to_owned()),
                    Some(format!("{}", line + 1)),
                ),
                OmniRow::Heading { level, text, scraps, .. } => {
                    let indent = "  ".repeat((*level as usize).saturating_sub(1));
                    (
                        format!("{indent}{text}"),
                        Some(if *scraps {
                            format!("H{level} · scraps")
                        } else {
                            format!("H{level}")
                        }),
                        None,
                    )
                }
            };
            list = list.child(
                div()
                    .id(("omni-row", ix))
                    .px(px(12.))
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor(CursorStyle::PointingHand)
                    .when(missing, |d| d.bg(rgb(STALE_BG)))
                    .when(ix == selected, |d| d.bg(rgba(0x1A1A1812u32)))
                    .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let q = editor
                                .omni.input
                                .as_ref()
                                .map(|i| i.read(cx).content.clone())
                                .unwrap_or_default();
                            editor.execute_palette_entry(&q, ix, window, cx);
                        }),
                    )
                    .when_some(lead, |d, lead| {
                        d.child(
                            div()
                                .w(px(28.))
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED_COLOR))
                                .child(lead),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(13.))
                            .text_color(rgb(if missing { MUTED_COLOR } else { TEXT_COLOR }))
                            .child(label),
                    )
                    .when_some(right, |d, right| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED_COLOR))
                                .max_w(px(220.))
                                .truncate()
                                .child(right),
                        )
                    }),
            );
        }
        if rows.is_empty() {
            list = list.child(if mode == OmniMode::Find && rest.is_empty() {
                // The hint row IS the controls it names (the ordering
                // round's Birman note: a button that types ">" is labelled
                // ">"): each sigil phrase is an inline action that types
                // its sigil into the field — the hint teaches by doing.
                let sigil = |id: &'static str, label: &'static str, seed: &'static str| {
                    inline_action(id, label).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            editor.open_omni(seed.into(), window, cx);
                        }),
                    )
                };
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(13.))
                    .text_color(rgb(MUTED_COLOR))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child("Type to find")
                    .child("·")
                    .child(sigil("omni-hint-cmd", "> for commands", ">"))
                    .child("·")
                    .child(sigil("omni-hint-head", "@ for headings", "@"))
                    .into_any_element()
            } else {
                let msg = match mode {
                    OmniMode::Find => "No matches",
                    OmniMode::Heading => "No headings",
                    OmniMode::Command => "No matching command",
                };
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(13.))
                    .text_color(rgb(MUTED_COLOR))
                    .child(msg)
                    .into_any_element()
            });
        }
        // The query input lives in the TITLEBAR now (06 §1) — the card is the
        // field's dropdown: results (+ the replace row, a sanctioned distinct
        // function, S6), never a second query input. The match counter rides
        // the titlebar field. A mousedown on card chrome that isn't a row
        // refocuses the query (H2): the card must never look active while
        // keystrokes route to the prose behind it.
        let query_focus = input.read(cx).focus_handle.clone();
        div()
            .absolute()
            .top(px(BAR_HEIGHT + 2.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                // The dropdown wears the field's own width (06 §1): equal
                // boxes on the same centre line — every edge agrees, and the
                // card reads as the field's shadow, not a second object.
                // The left margin mirrors the titlebar's ensemble geometry
                // (menu button + gap ride the field's left flank), so the
                // centring math lands this card exactly under the field.
                div().w(px(field_w)).ml(px(OMNI_MENU_W)).child(
                    div()
                        .w(px(field_w))
                        .bg(rgb(0xFCFAF4))
                        .border_1()
                        .border_color(rgb(RULE_COLOR))
                        .rounded(px(8.))
                        .shadow_lg()
                        .font_family("PT Serif")
                        .flex()
                        .flex_col()
                        // §0.6: clicks inside the omnibox stay in it (rows
                        // handle their own); clicks outside reach the
                        // document's handler, which light-dismisses it. The
                        // wheel is contained the same way.
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            window.focus(&query_focus, cx);
                        })
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .when_some(self.omni.replace_input.clone(), |d, rep| {
                            d.child(
                                div()
                                    .p(px(8.))
                                    .border_b_1()
                                    .border_color(rgb(RULE_COLOR))
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .text_size(px(13.))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_color(rgb(MUTED_COLOR))
                                                    .child("Replace"),
                                            )
                                            .child(div().flex_1().min_w(px(0.)).child(rep))
                                            .child({
                                                // The All button wears its scope
                                                // (P12; scopes-search 2): the sweep
                                                // is manuscript-only, and the button
                                                // says so BEFORE the click.
                                                let label = {
                                                    let matches = self.omni_match_ranges();
                                                    let (piece, scraps, capped) =
                                                        self.find_split(&matches);
                                                    if capped {
                                                        "All · 500+ in the piece".to_owned()
                                                    } else if scraps > 0 {
                                                        format!("All · {piece} in the piece")
                                                    } else {
                                                        "All".to_owned()
                                                    }
                                                };
                                                div()
                                                    .id("replace-all")
                                                    .flex_shrink_0()
                                                    .px(px(8.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .cursor(CursorStyle::PointingHand)
                                                    .bg(rgb(0xE8DFC8))
                                                    .hover(|d| d.bg(rgb(0xDFD3B0)))
                                                    .text_size(px(12.))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(
                                                            |editor, _: &MouseDownEvent, _, cx| {
                                                                cx.stop_propagation();
                                                                editor.replace_all(cx);
                                                            },
                                                        ),
                                                    )
                                                    .child(label)
                                            }),
                                    )
                                    .when_some(self.omni.replace_result.clone(), |d, result| {
                                        d.child(
                                            div()
                                                .pl(px(58.))
                                                .text_size(px(11.))
                                                .text_color(rgb(MUTED_COLOR))
                                                .child(result),
                                        )
                                    }),
                            )
                        })
                        .child(list),
                ),
            )
    }

    /// ctrl-h: open the omnibox in find mode (if not already there) and add
    /// the replace field beneath the query.
    pub(super) fn replace(&mut self, _: &Replace, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let in_find = self.omni.input.is_some()
            && matches!(omni_mode(&self.omni.query).0, OmniMode::Find);
        if !in_find {
            self.find(&Find, window, cx);
        }
        if self.omni.replace_input.is_some() {
            return;
        }
        let input = cx.new(|cx| TextField::single(cx, String::new()));
        cx.observe(&input, |editor, _, cx| {
            editor.omni.replace_result = None;
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &input,
            window,
            |editor, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Commit(replacement) => {
                    editor.replace_current(replacement.clone(), cx);
                }
                TextFieldEvent::Cancel => editor.close_palette(window, cx),
            },
        )
        .detach();
        // Already searching? Move focus to the new field so the replacement
        // types straight in. Opened fresh (no query yet) → keep the query
        // focused so the search term comes first.
        if in_find {
            let h = input.read(cx).focus_handle.clone();
            window.focus(&h, cx);
        }
        self.omni.replace_input = Some(input);
        cx.notify();
    }

    /// Replace the current match and advance to the next.
    pub(super) fn replace_current(&mut self, replacement: String, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        self.omni.replace_result = None;
        let (OmniMode::Find, query) = omni_mode(&self.omni.query) else {
            return;
        };
        let query = query.to_owned();
        let matches = self.find_matches(&query);
        if matches.is_empty() {
            return;
        }
        let ix = self.omni.selected % matches.len();
        let target = matches[ix].clone();
        if self.selection_spans_seam(&target) {
            self.omni.replace_result = Some("Not replaced: half of it is in the scraps".into());
            cx.notify();
            return;
        }
        self.doc.replace_each(std::slice::from_ref(&target), &replacement);
        let cursor = target.start + replacement.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.sync_mutations();
        self.mark_dirty();
        // Land on what is now the match at the same index.
        let matches = self.find_matches(&query);
        if !matches.is_empty() {
            self.omni.selected = ix % matches.len();
            self.omni_scroll_into_view(self.omni.selected);
            self.selected_range = matches[self.omni.selected].clone();
        }
        self.bump_activity();
        cx.notify();
    }

    /// Replace every match in the piece, in one undoable step.
    pub(super) fn replace_all(&mut self, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let Some(rep) = self.omni.replace_input.clone() else {
            return;
        };
        let (OmniMode::Find, query) = omni_mode(&self.omni.query) else {
            return;
        };
        let query = query.to_owned();
        let replacement = rep.read(cx).content.clone();
        // Every match there is: the display's cap is not the document's.
        let matches = self.find_matches_up_to(&query, usize::MAX);
        if matches.is_empty() {
            return;
        }
        // Replace All sweeps the MANUSCRIPT only (08 §2; 07 R5): bulk
        // mutation respects the seam like every other bulk operation. Single
        // Replace (a watched, caret-precise edit — the writer's hands) works
        // everywhere; a match reaching across the seam is left alone. The announcement
        // strings are Wave B; the count here stays honest meanwhile.
        let (mstart, mend) = {
            let r = self.doc.manuscript_char_range();
            (self.doc.char_to_byte(r.start), self.doc.char_to_byte(r.end))
        };
        let (sweep, untouched): (Vec<Range<usize>>, Vec<Range<usize>>) = matches
            .into_iter()
            .partition(|m| m.start >= mstart && m.end <= mend);
        self.doc.replace_each(&sweep, &replacement);
        let count = sweep.len();
        let skipped = untouched.len();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.sync_mutations();
        self.mark_dirty();
        self.omni.selected = 0;
        self.omni_scroll_into_view(0);
        // The refusal IS the result data (scopes-search 2), retained beside
        // the initiating Replace controls rather than broadcast globally.
        self.omni.replace_result = Some(if skipped > 0 {
            format!("Replaced {count} in the piece · {skipped} in scraps untouched")
        } else {
            format!("Replaced {count} in the piece")
        });
        self.bump_activity();
        cx.notify();
    }

    /// The matches worth showing: a counter past 500 says "500+", and the
    /// page has no use for more.
    pub(super) fn find_matches(&self, query: &str) -> Vec<Range<usize>> {
        self.find_matches_up_to(query, 500)
    }

    pub(super) fn find_matches_up_to(&self, query: &str, limit: usize) -> Vec<Range<usize>> {
        if query.is_empty() {
            return Vec::new();
        }
        let text = self.doc.text();
        let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
        let needle: Vec<char> = query.chars().map(fold).collect();
        let hay: Vec<(usize, char)> = text
            .char_indices()
            .map(|(b, c)| (b, fold(c)))
            .collect();
        let mut out = Vec::new();
        if needle.len() > hay.len() {
            return out;
        }
        let mut i = 0;
        while i + needle.len() <= hay.len() {
            if hay[i..i + needle.len()]
                .iter()
                .map(|(_, c)| *c)
                .eq(needle.iter().copied())
            {
                let start = hay[i].0;
                let end = hay
                    .get(i + needle.len())
                    .map(|(b, _)| *b)
                    .unwrap_or(text.len());
                out.push(start..end);
                i += needle.len();
                if out.len() >= limit {
                    break;
                }
            } else {
                i += 1;
            }
        }
        out
    }
}

/// The omnibox's three modes, chosen by the query's first character
/// (DESIGN §2-omnibox): `>` runs a command, `@` jumps to a heading, anything
/// else finds text. The prefix is stripped from the returned query slice
/// (and a leading space after it trimmed for command/heading — find keeps
/// every character, since spaces are searchable).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum OmniMode {
    Find,
    Command,
    Heading,
}

pub(super) fn omni_mode(query: &str) -> (OmniMode, &str) {
    if let Some(rest) = query.strip_prefix('>') {
        (OmniMode::Command, rest.trim_start())
    } else if let Some(rest) = query.strip_prefix('@') {
        (OmniMode::Heading, rest.trim_start())
    } else {
        (OmniMode::Find, query)
    }
}

/// One omnibox row. Commands (and their "Frequent" badge, DESIGN §3.3) and
/// recent documents are the command mode; a find match carries its range +
/// a line snippet; a heading carries its byte offset + level.
pub(super) enum OmniRow {
    Cmd(&'static crate::commands::Command),
    Frequent(&'static crate::commands::Command),
    Recent(std::path::PathBuf),
    Match {
        line: usize,
        snippet: String,
        /// The match starts below the seam: the row wears a muted "scraps"
        /// tag as data (scopes-search 2/7 — a row that teleports into the
        /// pile must self-identify).
        scraps: bool,
    },
    Heading {
        byte: usize,
        level: u8,
        text: String,
        /// A heading typed inside the pile (in document order, tagged).
        scraps: bool,
    },
}

/// The section a grouped-mode (bare `>`) row falls under — "" for rows that
/// never group (find/heading/command-with-query). Shared by `render_omni`
/// (to know when to insert a header) and `omni_child_index` (to know it did)
/// so the two can't drift apart.
pub(super) fn omni_row_section(row: &OmniRow) -> &'static str {
    match row {
        OmniRow::Cmd(cmd) => cmd.section,
        OmniRow::Frequent(_) => "Frequent",
        OmniRow::Recent(_) => "Recent Documents",
        _ => "",
    }
}

/// Where row `ix` lands among the omni-list's direct children. Outside
/// grouped mode this is just `ix`; grouped mode (the bare `>` browsing view)
/// interleaves a section-header div ahead of each new section, so every row
/// after the first section boundary sits one or more children further along
/// than its index in `rows` — `render_omni` and `omni_scroll_into_view` both
/// need this mapping to agree, since one lays the headers out and the other
/// scrolls to a row assuming they're there.
pub(super) fn omni_child_index(rows: &[OmniRow], grouped: bool, ix: usize) -> usize {
    let mut child = 0;
    let mut last_section = "";
    for (row_ix, row) in rows.iter().enumerate() {
        if grouped {
            let section = omni_row_section(row);
            if section != last_section {
                last_section = section;
                child += 1;
            }
        }
        if row_ix == ix {
            return child;
        }
        child += 1;
    }
    child
}
