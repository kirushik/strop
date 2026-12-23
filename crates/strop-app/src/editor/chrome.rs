//! The window around the page: titlebar, menus, footer, footnote zone.

use super::*;

/// The drag-surface moat between the app verbs and the OS window controls
/// (the ordering round's law: no app verb adjacent to window controls).
/// Wide when the bar can afford it; 890 is where the wide moat and the
/// resting "Ask the editor" first fit together. Shared by the titlebar and
/// the editor menu's right-edge anchor — they can never disagree.
pub(super) fn titlebar_moat_width(window: &Window) -> f32 {
    if f32::from(window.viewport_size().width) >= 890. { 56. } else { 24. }
}

pub(super) const BAR_HEIGHT: f32 = 36.;

/// What the book and each window control take of the bar: a 28px cell and
/// the 8px before it.
const BAR_BUTTON_PITCH: f32 = 36.;

/// How far a press on the bar travels before it is a drag: a hand is never
/// quite still, and a window that starts moving swallows the second click.
const BAR_DRAG_SLOP: f64 = 4.;

/// A press on the empty titlebar, until it turns out to be a drag. The window
/// must not move on the press itself: the compositor takes the pointer over,
/// and no double-click ever completes.
#[derive(Default)]
pub(super) struct BarPress(Option<Point<Pixels>>);

impl BarPress {
    pub(super) fn begin(&mut self, at: Point<Pixels>) {
        self.0 = Some(at);
    }

    pub(super) fn release(&mut self) {
        self.0 = None;
    }

    /// Is this the move that starts the drag? Says so once per press.
    pub(super) fn becomes_drag(&mut self, ev: &MouseMoveEvent) -> bool {
        // Let go outside the window.
        if !ev.dragging() {
            self.0 = None;
        }
        let drags = self.0.is_some_and(|from| (ev.position - from).magnitude() >= BAR_DRAG_SLOP);
        if drags {
            self.0 = None;
        }
        drags
    }
}

/// Client-side decorations (H2): thickness of the invisible resize band
/// laid along each window edge/corner. GNOME Wayland grants no server-side
/// borders, so without these strips Strop cannot be resized at all. Strips
/// sit flush on top of the content (not as a reserved inset — that would
/// shift every overlay's window-origin coordinates); the top band doubling
/// as a resize handle over the titlebar is the conventional CSD behavior.
pub(super) const RESIZE_INSET: f32 = 8.;

/// Client-side decoration shadow gutter (docs/research/window-decorations-csd.md):
/// on Wayland CSD the compositor draws no shadow, so the window blends into the
/// desktop. We reserve a transparent margin on each untiled edge and paint our
/// own soft shadow + rounded corners + hairline border into it.
/// `set_client_inset` keeps hit-testing and overlay geometry correct.
///
/// The gutter must be WIDER than the largest shadow extent, or the blur is
/// clipped at the surface edge and reads as a hard slab (the first cut's bug:
/// a single 0.35-alpha blur whose 10px radius exactly equalled the 10px gutter).
/// A convincing window shadow is layered, not one blur — a tight contact layer
/// that grounds the window plus softer cast/ambient layers biased DOWNWARD (light
/// from above). Values below are restrained, GNOME/libadwaita-scale.
pub(super) const CSD_GUTTER: f32 = 22.;
pub(super) const CSD_ROUNDING: f32 = 10.;

/// A small hover tooltip: a control's name and, optionally, its chord in a
/// mono chip (DESIGN §0 — every titlebar control should teach its shortcut).
pub(super) struct Tip {
    pub(super) label: SharedString,
    pub(super) chord: Option<SharedString>,
}

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(rgb(0xFCFAF4))
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .rounded(px(5.))
            .shadow_md()
            .px(px(8.))
            .py(px(3.))
            .flex()
            .items_center()
            .gap(px(8.))
            .font_family("PT Sans")
            .text_size(px(12.))
            .text_color(rgb(TEXT_COLOR))
            .child(self.label.clone())
            .when_some(self.chord.clone(), |d, chord| {
                d.child(
                    div()
                        .font_family(CODE_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(MUTED_COLOR))
                        .child(chord),
                )
            })
    }
}

/// Build a `.tooltip(…)` closure: hovering the element reveals its name and
/// shortcut. `chord` is the key string of commands.rs, shown as this system
/// writes it.
pub(super) fn tip(
    label: impl Into<SharedString>,
    chord: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    let chord = chord.map(keys::label);
    move |_window, cx| {
        let (label, chord) = (label.clone(), chord.clone());
        cx.new(|_| Tip { label, chord }).into()
    }
}

/// A hairline vertical rule separating button groups in the selection
/// popover (H3): inline marks | headings | footnote.
pub(super) fn popover_divider() -> gpui::Div {
    div().w(px(1.)).h(px(16.)).mx(px(3.)).bg(rgb(RULE_COLOR))
}

/// An inline text action — the "put back" idiom, generalized: a phrase that
/// does what it says, wearing the product's one "this text is clickable"
/// mark, the dashed underline (gpui's shader-side dashed border; dashed =
/// actionable, never emphasis). Muted at rest, ink on hover. The caller
/// chains its own on_mouse_down.
pub(super) fn inline_action(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .cursor(CursorStyle::PointingHand)
        .text_color(rgb(MUTED_COLOR))
        .border_b_1()
        .border_dashed()
        .border_color(rgb(MUTED_COLOR))
        .hover(|d| d.text_color(rgb(TEXT_COLOR)).border_color(rgb(TEXT_COLOR)))
        .child(label.into())
}

/// One client-side resize handle (H2): an invisible edge/corner strip that
/// starts an interactive resize on press. Static cursor — no per-frame
/// hover tracking, no draw-pass mutation. The caller positions it.
pub(super) fn resize_strip(
    id: &'static str,
    edge: ResizeEdge,
    cursor: CursorStyle,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
}

/// The eight client-side resize handles for the current tiling state (H2).
///
/// These ride the OUTER backdrop (whose edge is the window surface), but the
/// VISIBLE window border sits `CSD_GUTTER` in — inside the transparent shadow
/// gutter. The grab band STRADDLES that visible border (reaching `RESIZE_INSET`
/// to each side of it), it does NOT extend out to the external shadow edge:
/// otherwise the whole transparent gutter grabs Strop's resize and hijacks
/// drags meant for a window behind it (Kirill). So the outer shadow stays
/// grab-free and only the edge you can see is draggable, the normal way. The
/// TOP reaches only OUTWARD from its border (never inward) so it can't steal
/// clicks from the titlebar/window controls just inside. A tiled (snapped) edge
/// gets no gutter and no handle.
pub(super) fn resize_handles(tiling: Tiling) -> Vec<gpui::AnyElement> {
    let out = px(CSD_GUTTER - RESIZE_INSET); // band's outer edge, from the surface
    let thick = px(2. * RESIZE_INSET); // straddle: RESIZE_INSET each side of the border
    let thin = px(RESIZE_INSET); // top: outward-only (border to outer edge)
    let mut v: Vec<gpui::AnyElement> = Vec::new();
    if !tiling.top {
        v.push(
            resize_strip("rz-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                .top(out)
                .left(out)
                .right(out)
                .h(thin)
                .into_any_element(),
        );
    }
    if !tiling.bottom {
        v.push(
            resize_strip("rz-bottom", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                .bottom(out)
                .left(out)
                .right(out)
                .h(thick)
                .into_any_element(),
        );
    }
    if !tiling.left {
        v.push(
            resize_strip("rz-left", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                .left(out)
                .top(out)
                .bottom(out)
                .w(thick)
                .into_any_element(),
        );
    }
    if !tiling.right {
        v.push(
            resize_strip("rz-right", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                .right(out)
                .top(out)
                .bottom(out)
                .w(thick)
                .into_any_element(),
        );
    }
    if !tiling.top && !tiling.left {
        v.push(
            resize_strip("rz-tl", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight)
                .top(out)
                .left(out)
                .w(thick)
                .h(thin)
                .into_any_element(),
        );
    }
    if !tiling.top && !tiling.right {
        v.push(
            resize_strip("rz-tr", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft)
                .top(out)
                .right(out)
                .w(thick)
                .h(thin)
                .into_any_element(),
        );
    }
    if !tiling.bottom && !tiling.left {
        v.push(
            resize_strip(
                "rz-bl",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .bottom(out)
            .left(out)
            .w(thick)
            .h(thick)
            .into_any_element(),
        );
    }
    if !tiling.bottom && !tiling.right {
        v.push(
            resize_strip(
                "rz-br",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .bottom(out)
            .right(out)
            .w(thick)
            .h(thick)
            .into_any_element(),
        );
    }
    v
}

impl Editor {
    /// The count control's caret-scoped text (P12; scopes-search 5): in the
    /// pile it reads "scraps · N" alone; in the piece, "piece · N" — but the
    /// "piece ·" prefix exists only once a seam does (no vocabulary before
    /// its referent, P4): a seamless doc says "N words" as it always has.
    /// The chrome count and the seam count visibly sum.
    /// The chip counts the PIECE, always (owner's call, 2026-07-11): the
    /// caret-scoped "piece · N"/"scraps · N" label spent always-visible bar
    /// space on a fact the page already shows — the Scraps delineation
    /// header carries the pile's own live count — and it hid the session
    /// goal whenever the caret wandered below the seam. One region, one
    /// instrument: the chip shows and edits the same datum in every state.
    pub(super) fn count_label(&self) -> String {
        format!("{} words", format_thousands(self.word_count))
    }

    /// Footnotes whose refs are visible in the viewport, as zone rows,
    /// plus the count of rows collapsed by the stacking policy (DESIGN
    /// §2-footnotes: all up to 3, then the 3 nearest the viewport center
    /// and a "+N more" row). Derived from the last painted frame.
    pub(super) fn visible_footnotes(&self) -> (Vec<ZoneNote>, usize) {
        // Common case: a document with no footnote refs surfaces no zone notes.
        // Skip the whole-viewport paragraph scan and per-ref block search that
        // otherwise run unconditionally on every render (incl. idle blinks).
        if !self
            .doc
            .spans()
            .spans()
            .iter()
            .any(|s| matches!(s.attr, InlineAttr::FootnoteRef(_)))
        {
            return (Vec::new(), 0);
        }
        let Some(frame) = self.last_frame.as_ref() else {
            return (Vec::new(), 0);
        };
        let top = frame.scroll_top;
        let bottom = top + frame.viewport_height;
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        for par in &frame.paragraphs {
            if par.top + par.height > top && par.top < bottom {
                lo = lo.min(par.range.start);
                hi = hi.max(par.range.end);
            }
        }
        // The frame may be one paint behind the document (compositor
        // throttling, big edits): clamp its byte ranges to the live rope.
        let len = self.doc.len_bytes();
        let (lo, hi) = (lo.min(len), hi.min(len));
        if lo >= hi {
            return (Vec::new(), 0);
        }
        let rope = self.doc.rope();
        let (clo, chi) = (rope.byte_to_char(lo), rope.byte_to_char(hi));
        let numbers = {
            let refs: Vec<(usize, &str)> = self
                .doc
                .spans()
                .spans()
                .iter()
                .filter_map(|s| match &s.attr {
                    InlineAttr::FootnoteRef(id) => Some((s.range.start, id.as_str())),
                    _ => None,
                })
                .collect();
            footnote_numbers(&refs, self.doc.blocks().kinds())
        };
        // (row, byte offset of the ref's start — for ordering/stacking)
        let mut out: Vec<(ZoneNote, usize)> = Vec::new();
        for span in self.doc.spans().spans() {
            let InlineAttr::FootnoteRef(id) = &span.attr else {
                continue;
            };
            if span.range.start >= chi || span.range.end <= clo {
                continue;
            }
            let no = match numbers.get(id) {
                Some(n) => *n,
                None => continue,
            };
            if out.iter().any(|(seen, _)| seen.no == no) {
                continue;
            }
            let Some(block) = self
                .doc
                .blocks()
                .kinds()
                .iter()
                .position(|k| matches!(k, BlockKind::FootnoteDef { id: d } if d == id))
            else {
                continue;
            };
            let (start, end) = block_bounds_in(&self.doc, block);
            // One visual home (H4): if the definition block is itself on
            // screen — the reader has scrolled down to the Footnotes
            // section — don't also mirror it in the page-bottom zone. The
            // zone is for footnotes whose def is off-screen above/below.
            if start < hi && end > lo {
                continue;
            }
            let full = self.doc.slice_bytes(start..end);
            let (def, def_len) = if full.chars().count() > 110 {
                let cut: String = full.chars().take(110).collect();
                let cut_len = cut.len();
                (cut + "…", cut_len)
            } else {
                let full_len = full.len();
                (full, full_len)
            };
            out.push((
                ZoneNote {
                    no,
                    def,
                    def_start: start,
                    def_len,
                    ref_byte: rope.char_to_byte(span.range.end),
                },
                rope.char_to_byte(span.range.start),
            ));
        }
        // Reading order, whatever order the span set stores.
        out.sort_by_key(|(_, ref_start)| *ref_start);
        let total = out.len();
        if total > 3 {
            // Keep the 3 nearest the viewport center; reading order stays.
            let center = f32::from(top + frame.viewport_height / 2.);
            let mut by_dist: Vec<usize> = (0..total).collect();
            by_dist.sort_by(|&a, &b| {
                let d = |i: usize| {
                    frame
                        .position_of(out[i].1, false)
                        .map_or(f32::MAX, |p| (f32::from(p.y) - center).abs())
                };
                d(a).total_cmp(&d(b))
            });
            let keep: HashSet<usize> = by_dist.into_iter().take(3).collect();
            out = out
                .into_iter()
                .enumerate()
                .filter(|(i, _)| keep.contains(i))
                .map(|(_, n)| n)
                .collect();
        }
        (out.into_iter().map(|(n, _)| n).collect(), total.saturating_sub(3))
    }

    /// Toggle the editor button's dropdown (impl 04 §0). A pass in flight leaves
    /// the rows inert (see the menu render), but the button still opens so the
    /// pulse and the door verb stay reachable.
    pub(super) fn toggle_editor_menu(&mut self, cx: &mut Context<Self>) {
        self.editor_menu_open = !self.editor_menu_open;
        // One situational popup at a time (§0.6 layer discipline): the
        // editor menu and the omnibar dropdown never stand together.
        if self.editor_menu_open {
            self.omni.input = None;
            self.omni.replace_input = None;
            self.omni.replace_result = None;
            self.omni.came_from = None;
        } else {
            self.acknowledge_empty_result();
        }
        cx.notify();
    }

    pub(super) fn close_editor_menu(&mut self, cx: &mut Context<Self>) {
        if self.editor_menu_open {
            self.editor_menu_open = false;
            self.acknowledge_empty_result();
            cx.notify();
        }
    }

    /// "Set Session Goal…" (DESIGN §4.2): a number, a live delta in the
    /// titlebar, a quiet sage dot at the finish line. Session-only.
    /// The goal editor swaps INLINE into the count chip (the rename idiom —
    /// P8, one grammar for one meaning; the old bottom strip made the writer
    /// click top-left and type at the bottom edge, and needed a legend). The
    /// field opens prefilled with the current goal, selected: typing
    /// replaces the datum, erasing it erases the goal — the inverse lives in
    /// the same grammar as the verb (P13), so no "0 clears" caption exists.
    pub(super) fn set_session_goal(&mut self, _: &SetSessionGoal, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if self.goal_input.is_some() {
            return;
        }
        let seed = self
            .session_goal
            .map(|(goal, _)| goal.to_string())
            .unwrap_or_default();
        let input = cx.new(|cx| TextField::single_selected(cx, seed));
        cx.subscribe_in(
            &input,
            window,
            |editor, _, event: &TextFieldEvent, window, cx| {
                match event {
                    TextFieldEvent::Commit(text) => {
                        // A number sets; an ERASED field (or 0) clears;
                        // garbage is ignored gracefully.
                        let text = text.trim().replace([',', ' '], "");
                        match (text.is_empty(), text.parse::<usize>()) {
                            (true, _) | (_, Ok(0)) => editor.session_goal = None,
                            (_, Ok(goal)) => {
                                editor.session_goal = Some((goal, editor.word_count));
                            }
                            (_, Err(_)) => {}
                        }
                    }
                    TextFieldEvent::Cancel => {}
                }
                editor.goal_input = None;
                window.focus(&editor.focus_handle, cx);
                cx.notify();
            },
        )
        .detach();
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        self.commit_field_on_blur(&input, window, cx, |e| e.goal_input.clone());
        let input_focus = input.read(cx).focus_handle.clone();
        window.focus(&input_focus, cx);
        self.goal_input = Some(input);
        cx.notify();
    }

    pub(super) fn show_shortcuts(&mut self, _: &ShowShortcuts, window: &mut Window, cx: &mut Context<Self>) {
        if self.keymap_opening {
            return;
        }
        if let Some(reference) = self.keymap_window {
            if reference.update(cx, |_, reference_window, _| {
                match crate::keymap_window::toggle_decision(true) {
                    crate::keymap_window::ToggleDecision::CloseAndRestore => {
                        reference_window.remove_window();
                    }
                    crate::keymap_window::ToggleDecision::Open => unreachable!(),
                }
            }).is_ok() {
                self.keymap_closed();
                window.activate_window();
                window.focus(&self.focus_handle, cx);
                return;
            }
            self.keymap_window = None;
        }
        let editor = cx.entity();
        let opening = crate::keymap_window::open(
            editor,
            window.window_handle(),
            window.bounds(),
            cx,
        );
        self.keymap_opening = true;
        cx.spawn(async move |editor, cx| {
            let opened = opening.await;
            editor.update(cx, |editor, _| {
                editor.keymap_opening = false;
                // Only a side window: the manuscript stays open without it.
                editor.keymap_window = opened
                    .inspect_err(|e| eprintln!("strop: the keyboard map did not open: {e:#}"))
                    .ok();
            }).ok();
        })
        .detach();
    }

    pub(super) fn show_about(&mut self, _: &crate::AboutStrop, window: &mut Window, cx: &mut Context<Self>) {
        if self.about_opening {
            return;
        }
        if let Some(reference) = self.about_window {
            if reference.update(cx, |_, reference_window, _| {
                match crate::about::toggle_decision(true) {
                    crate::about::ToggleDecision::CloseAndRestore => {
                        reference_window.remove_window();
                    }
                    crate::about::ToggleDecision::Open => unreachable!(),
                }
            }).is_ok() {
                self.about_closed();
                window.activate_window();
                window.focus(&self.focus_handle, cx);
                return;
            }
            self.about_window = None;
        }
        let opening = crate::about::open(
            cx.entity(), window.window_handle(), window.bounds(), cx);
        self.about_opening = true;
        cx.spawn(async move |editor, cx| {
            let opened = opening.await;
            editor.update(cx, |editor, _| {
                editor.about_opening = false;
                // Only a side window: the manuscript stays open without it.
                editor.about_window = opened
                    .inspect_err(|e| eprintln!("strop: the About window did not open: {e:#}"))
                    .ok();
            }).ok();
        })
        .detach();
    }

    pub(super) fn check_for_updates(
        &mut self,
        _: &crate::CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Ensure-open, never toggle: AboutStrop owns the toggle grammar,
        // but "check for updates" with About already open must bring the
        // updater's one surface forward, not remove it mid-request.
        if let Some(reference) = self.about_window
            && reference.update(cx, |_, about_window, _| {
                about_window.activate_window();
            }).is_ok()
        {
            crate::update::check_now();
            return;
        }
        self.show_about(&crate::AboutStrop, window, cx);
        crate::update::check_now();
    }

    pub(crate) fn keymap_closed(&mut self) {
        self.aux_closed(AuxSlot::Keymap);
    }

    pub(crate) fn about_closed(&mut self) {
        self.aux_closed(AuxSlot::About);
    }

    pub(super) fn aux_closed(&mut self, slot: AuxSlot) {
        match slot {
            AuxSlot::Keymap => self.keymap_window = None,
            AuxSlot::About => self.about_window = None,
        }
    }

    // UI chrome avoids glyphs outside the bundled PT fonts (arrows, circles,
    // checks): every such character forces a mid-session system-font fallback
    // load, the exact path behind the garbled-glyph bugs. Icons are embedded
    // SVGs instead (docs/iconography.md) — resvg never consults a font. The
    // window family wears pure geometry (line / square / saltire), a shade
    // lighter than the pictorial marks, so the OS verbs never read as
    // document controls.
    pub(super) fn window_button(
        &self,
        icon_path: &'static str,
        tip_label: &'static str,
        chord: Option<&'static str>,
        action: fn(&mut Window, &mut App),
    ) -> impl IntoElement {
        div()
            .id(icon_path)
            // Clickable, not a drag handle: occlude so the Windows titlebar
            // hit-test resolves to this control rather than HTCAPTION.
            .occlude()
            .flex_shrink_0()
            .ml(px(8.))
            // 28, not the old 34: the cells were sized for glyph labels;
            // the matched 13px marks need less air, and the freed width is
            // what lets "Ask the editor" rest untruncated in an 800px-
            // logical window.
            .w(px(28.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            // The svg's ink is its own (no text-color cascade), so the
            // hover brightening rides a group.
            .group(icon_path)
            .tooltip(tip(tip_label, chord))
            .map(|d| {
                // Windows works its own maximize button once told where it
                // is: ours could only ever maximize, never go back.
                if cfg!(windows) && icon_path == icons::WIN_MAXIMIZE {
                    return d.window_control_area(WindowControlArea::Max);
                }
                d.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    action(window, cx);
                })
            })
            // The hitbox is the whole cell (generous target); the hover wash
            // is a 26px rounded square centred on the mark — an edge-to-edge
            // wash reads as a rendering artifact, not a control (the aux
            // windows' 68px header made that painfully visible).
            .child(
                div()
                    .w(px(26.))
                    .h(px(26.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .group_hover(icon_path, |d| d.bg(rgba(0x1A1A180Au32)))
                    .child(
                        icon(icon_path, 13., MUTED_COLOR)
                            .group_hover(icon_path, |s| s.text_color(rgb(TEXT_COLOR))),
                    ),
            )
    }

    fn desktop_button(&self, button: WindowButton) -> gpui::AnyElement {
        match button {
            WindowButton::Minimize => self
                .window_button(icons::WIN_MINIMIZE, "Minimize", None, |window, _| {
                    window.minimize_window()
                })
                .into_any_element(),
            WindowButton::Maximize => self
                .window_button(icons::WIN_MAXIMIZE, "Maximize", None, |window, _| {
                    window.zoom_window()
                })
                .into_any_element(),
            WindowButton::Close => self
                .window_button(icons::WIN_CLOSE, "Close", Some("ctrl-q"), |window, cx| {
                    window.dispatch_action(Box::new(crate::Quit), cx)
                })
                .into_any_element(),
        }
    }

    /// The one piece of chrome: title, word count, history, menu, window
    /// controls. Formatting lives in the selection popover (DESIGN
    /// §2-toolbar: zero category precedent for persistent format buttons).
    pub(super) fn render_titlebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The reading room dims the titlebar's instruments (Scopes 7): the
        // count pill and the editor button hide; ⌕/≡/clock stay visible but
        // muted, default cursor, clicks pulse; window controls fully live;
        // the doc name keeps its rename (both entrances pierce). The muted
        // mode label rides beside the name (L16).
        let in_cold = self.cold_read.is_some();
        let cr_mode_label: Option<String> = self.cold_read.as_ref().and_then(|cr| match &cr.source {
            ColdReadSource::Live => None,
            ColdReadSource::Past { name, .. } => {
                Some(format!("\u{2014} viewing \u{201c}{name}\u{201d}"))
            }
        });
        // Dragging the bar moves the window — by two mechanisms, because the
        // platforms split. `start_window_move()` drives Wayland/X11/macOS but
        // is a no-op on Windows, where the OS only moves a window whose
        // hit-test claims HTCAPTION — which is exactly what
        // `window_control_area(Drag)` makes gpui report. Both ride the whole
        // bar; interactive children opt out below (stop_propagation for the
        // move handler, and `occlude()` so the Windows hit-test resolves to the
        // child, not the caption — otherwise their clicks would start a drag).
        // Double-click and the window menu are ours to offer on Linux, and the
        // double-click on macOS (it does whatever System Settings says);
        // Windows answers both itself, for the same reason it moves the window.
        let linux = cfg!(any(target_os = "linux", target_os = "freebsd"));
        let can = window.window_controls();
        let buttons = crate::desktop::buttons(window, cx);
        div()
            .id("titlebar")
            .h(px(BAR_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, ev: &MouseDownEvent, _, _| editor.bar_press.begin(ev.position)),
            )
            // The rest of the press is watched window-wide: a quick hand has
            // left a 36px bar by its first move, and may let go anywhere.
            .child({
                let editor = cx.entity();
                capture_canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let released = editor.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture
                                && editor.update_checked(cx, |ed, _| ed.bar_press.becomes_drag(ev))
                            {
                                window.start_window_move();
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                released.update_checked(cx, |ed, _| ed.bar_press.release());
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
            .on_click(move |ev, window, _| {
                if ev.click_count() != 2 {
                    return;
                }
                if cfg!(target_os = "macos") {
                    window.titlebar_double_click();
                } else if linux && can.maximize {
                    window.zoom_window();
                }
            })
            .when(linux && can.window_menu, |bar| {
                bar.on_mouse_down(MouseButton::Right, |ev, window, _| {
                    window.show_window_menu(ev.position)
                })
            })
            .border_b_1()
            .border_color(rgb(RULE_COLOR))
            .font_family("PT Serif")
            .text_size(px(13.))
            // Left third. This and the controls third below are symmetric
            // flex_1 spans, so the Search button between them stays truly
            // centred no matter how the editor button's label breathes
            // (the jumping-Search bug).
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .items_center()
                // macOS draws its native traffic-light buttons over the top-left of
                // our (full-size-content) titlebar — recentred by `traffic_light_
                // position` in main.rs. Reserve their width so the document name
                // starts to their right instead of underneath them. flex_shrink_0
                // because the reservation must hold even when the row overflows:
                // the rename editor's fixed-width field plus an error line can
                // exceed the left third, and a shrinkable spacer would collapse
                // first — sliding the field under the lights.
                .when(cfg!(target_os = "macos"), |bar| {
                    bar.child(div().w(px(76.)).h_full().flex_shrink_0())
                })
                // The same place on a Linux desktop that keeps its buttons on
                // the left, with the same moat before the first app verb.
                .when(!buttons.left.is_empty(), |bar| {
                    bar.children(buttons.left.iter().map(|b| self.desktop_button(*b)))
                        .child(div().w(px(24.)).h_full().flex_shrink_0())
                })
                // (The compost-rail toggle + its presence dot lived here; the
                // rail died with the Scraps flip — the footer chip is the
                // pile's one control, and ctrl-shift-o is the travel verb.)
                // Document name — click or F2 to rename in place, file and all.
                .child(match (&self.doc_rename_input, &self.store) {
                    (Some(input), _) => div()
                        .occlude()
                        .ml(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        // The traffic-light spacer is the only rigid member:
                        // the field may give down to a still-usable 120px
                        // (at 960px the left third can't fit spacer + full
                        // field + error at once), and the error line
                        // truncates rather than wrapping out of the bar.
                        .child(div().w(px(220.)).min_w(px(120.)).child(input.clone()))
                        .when_some(self.doc_rename_error, |row, error| {
                            row.child(div().min_w(px(0.)).overflow_hidden()
                                .whitespace_nowrap().text_color(rgb(ERROR)).child(error))
                        })
                        .into_any_element(),
                    (None, Some(store)) => {
                        let stem = store
                            .path()
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Untitled")
                            .to_owned();
                        div()
                            .id("doc-title")
                            .occlude()
                            .ml(px(8.))
                            .px(px(4.))
                            .rounded(px(4.))
                            // The bar's anchor object (P11): the returning
                            // eye asks "which document" — the name alone
                            // wears full ink at rest.
                            .text_color(rgb(TEXT_COLOR))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                            .tooltip(tip("Rename", Some("f2")))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    editor.rename_document(&RenameDocument, window, cx);
                                }),
                            )
                            .child(stem)
                            .into_any_element()
                    }
                    (None, None) => div()
                        .ml(px(8.))
                        .text_color(rgb(MUTED_COLOR))
                        .child("Strop")
                        .into_any_element(),
                })
                // The reading room's mode word, muted, beside the name (L16):
                // "— reading" / "— viewing “Draft complete”".
                .when_some(cr_mode_label, |bar, label| {
                    bar.child(div().ml(px(6.)).text_color(rgb(MUTED_COLOR)).child(label))
                })
                .when_some(self.saving.error.clone(), |bar, message| {
                    bar.child(
                        div()
                            .id("save-error")
                            .ml(px(8.))
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(ERROR))
                            .tooltip(tip(message, None))
                            .child("Not saved · retrying"),
                    )
                })
                .when_some(self.saving.file_news.as_ref(), |bar, news| {
                    let (label, more) = match news {
                        FileNews::Merged { both: true } => (
                            "Merged with changes from elsewhere",
                            "Both versions are in History",
                        ),
                        FileNews::Merged { both: false } => (
                            "Updated with changes from elsewhere",
                            "This document was changed outside this window",
                        ),
                        FileNews::Beside => (
                            "Now a separate copy",
                            "A different file took the old name; both are kept",
                        ),
                        FileNews::Failed(what, why) => (*what, &why[..]),
                    };
                    let failed = matches!(news, FileNews::Failed(..));
                    bar.child(
                        div()
                            .id("file-news")
                            .occlude()
                            .ml(px(8.))
                            .min_w(px(0.))
                            .truncate()
                            .cursor(CursorStyle::PointingHand)
                            .text_color(rgb(if failed { ERROR } else { MUTED_COLOR }))
                            .tooltip(tip(more.to_owned(), None))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let news = editor.saving.file_news.take();
                                    if matches!(news, Some(FileNews::Merged { both: true })) {
                                        editor.show_other_version(window, cx);
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(label),
                    )
                })
                // Word count + the session goal's live delta (DESIGN §4.2).
                // Clickable: sets or changes the goal for this sitting.
                // Hidden in the reading room — the count lives in the banner
                // (L16).
                .when(!in_cold, |bar| bar.child(
                    div()
                        .id("word-count")
                        .occlude()
                        .ml(px(12.))
                        .px(px(4.))
                        .rounded(px(4.))
                        .cursor(CursorStyle::PointingHand)
                        .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                        .tooltip(tip("Set session goal", None))
                        .when(self.goal_input.is_none(), |d| {
                            d.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    editor.set_session_goal(&SetSessionGoal, window, cx);
                                }),
                            )
                        })
                        .child({
                            // The piece's count and goal, in every state
                            // (see count_label — the caret-scoped region
                            // label was retired 2026-07-11).
                            let label = self.count_label();
                            match (&self.goal_input, self.session_goal) {
                                // The goal editor, INLINE in the chip (the
                                // rename idiom): the live count stays
                                // visible beside the field the writer is
                                // calibrating against.
                                (Some(input), _) => div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .child(label)
                                    .child("·")
                                    .child(div().w(px(72.)).child(input.clone()))
                                    .into_any_element(),
                                (None, Some((goal, start))) => {
                                    let delta = self.word_count as i64 - start as i64;
                                    let reached = delta >= goal as i64;
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .text_color(rgb(MUTED_COLOR))
                                        .child(label)
                                        .child(if reached {
                                            // Goal met: the separator quietly fills
                                            // in sage. No banner (§4b tension 3).
                                            div()
                                                .size(px(5.))
                                                .rounded_full()
                                                .bg(rgb(SAGE_COLOR))
                                                .into_any_element()
                                        } else {
                                            div().child("·").into_any_element()
                                        })
                                        .child(format!("{delta:+}/{goal}"))
                                        .into_any_element()
                                }
                                _ => div()
                                    .text_color(rgb(MUTED_COLOR))
                                    .child(label)
                                    .into_any_element(),
                            }
                        })
                ))
            )
            // The omnibar (06 §1): the centre control IS the palette's input —
            // a real type-able field whose dropdown is the results card, never
            // a second input. At rest the same box holds the placeholder; the
            // first click swaps the live TextField in at identical geometry
            // and `find` focuses it, so the box types the moment it's touched.
            // The runway (fixed width, S4) is the affordance; the I-beam
            // confirms it. The space around it stays the window-drag handle.
            //
            // The menu button rides the pill's left flank (2026-07-11
            // ordering round): the palette IS this field's ">" mode, so its
            // button lives on the field and the command list blooms under
            // the control that was clicked (P7 — the menu attaches; it used
            // to sit across the bar in the window-controls corner). Its own
            // button, never inside the field: a field's interior belongs to
            // the caret (P7 again). Day-zero it stays the one unexplained
            // button; the click answers with plain worded rows.
            .child({
                // Lit exactly while the palette (the ">" mode) is up — the
                // control wears the mode it toggles (P12); find mode is the
                // field's own state, not this button's.
                let palette_up = self.omni.input.is_some()
                    && matches!(omni_mode(&self.omni.query).0, OmniMode::Command);
                div()
                    .id("palette-toggle")
                    .occlude()
                    .flex_shrink_0()
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .mr(px(8.))
                    .rounded(px(5.))
                    .map(|d| {
                        if in_cold {
                            d.opacity(0.55).tooltip(tip("Command Palette", None))
                        } else {
                            d.cursor(CursorStyle::PointingHand)
                                .when(palette_up, |d| d.bg(rgba(0x1A1A1812u32)))
                                .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                                .tooltip(tip("Command Palette", Some("ctrl-shift-p")))
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if editor.cold_read.is_some() {
                                editor.pulse_cold_read(cx);
                                return;
                            }
                            editor.toggle_palette(&TogglePalette, window, cx);
                        }),
                    )
                    .child(icon(
                        icons::MENU,
                        13.,
                        if palette_up { TEXT_COLOR } else { MUTED_COLOR },
                    ))
            })
            .child(match &self.omni.input {
                Some(input) => {
                    // The find-mode match counter rides right of the query —
                    // where the eye reads it (S7); the ranges are already
                    // computed for the live preview. With a seam it announces
                    // its SPLIT — "7 in the piece · 2 in scraps" — both
                    // counts data, the scraps half muted (scopes-search 2);
                    // at the cap it degrades to "500+", never an exact lie.
                    let counter: Option<String> = match omni_mode(&self.omni.query) {
                        (OmniMode::Find, rest) if !rest.trim().is_empty() => {
                            let matches = self.omni_match_ranges();
                            let n = matches.len();
                            if n == 0 {
                                Some("0".to_owned())
                            } else {
                                let k = self.omni.selected.min(n - 1) + 1;
                                let (piece, scraps, capped) = self.find_split(&matches);
                                if capped {
                                    Some(format!("{k}/500+"))
                                } else if scraps > 0 {
                                    Some(format!("{k}/{piece} in the piece · {scraps} in scraps"))
                                } else {
                                    Some(format!("{k}/{n}"))
                                }
                            }
                        }
                        _ => None,
                    };
                    div()
                        .id("omni-pill")
                        .occlude()
                        .flex_shrink_0()
                        .w(px(omni_field_width(window)))
                        .px(px(10.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(ACTIVE_BORDER))
                        .bg(rgb(0xFFFFFF))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w(px(0.)).child(input.clone()))
                        .when_some(counter, |d, c| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .child(c),
                            )
                        })
                        .into_any_element()
                }
                None if in_cold => div()
                    // DIMMED in the reading room (Scopes 7): muted, no hover
                    // tint, default cursor, the tooltip kept but the pill's
                    // "ctrl-f" hint dropped; a click pulses the banner.
                    .id("omni-pill")
                    .occlude()
                    .flex_shrink_0()
                    .w(px(omni_field_width(window)))
                    .px(px(10.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(RULE_COLOR))
                    .opacity(0.55)
                    .tooltip(tip("Search · > commands · @ headings", None))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            editor.pulse_cold_read(cx);
                        }),
                    )
                    .flex()
                    .items_center()
                    .child(div().text_color(rgb(MUTED_COLOR)).child("Search"))
                    .into_any_element(),
                None => div()
                    .id("omni-pill")
                    .occlude()
                    .flex_shrink_0()
                    .w(px(omni_field_width(window)))
                    .px(px(10.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(RULE_COLOR))
                    .bg(rgb(0xFFFFFF))
                    .cursor(CursorStyle::IBeam)
                    .hover(|d| d.border_color(rgb(0xD8D2C2)))
                    .tooltip(tip("Search · > commands · @ headings", Some("ctrl-f")))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            editor.find(&Find, window, cx);
                        }),
                    )
                    // The web-placeholder contract: "Search" sits exactly
                    // where the first typed letter will land (same inset,
                    // same size), and the chord hint keeps its old home.
                    .flex()
                    .items_center()
                    .child(div().text_color(rgb(MUTED_COLOR)).child("Search"))
                    .child(
                        div()
                            .ml_auto()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED_COLOR))
                            // One chord notation everywhere (extraction audit
                            // #12): the tooltips and palette rows all speak
                            // lowercase "ctrl-f"; the hint matches them.
                            .child(keys::label("ctrl-f")),
                    )
                    .into_any_element(),
            })
            // Right third — mirrors the left (equal claims keep the centre
            // still): history, the editor button, then the OS verbs behind
            // a drag-surface moat (no app verb adjacent to window controls).
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                // History keeps its Docs/Time-Machine top-right residency —
                // an icon on the omnibar's flank read as the field's Submit
                // button (product-owner catch). The wide elastic Ask button
                // is the moat between the two icon twins: a stray click on
                // history's neighbour opens a menu (Esc, free), never enters
                // the reading room or the OS verbs.
                .child(
                    div()
                        .id("history-toggle")
                        .occlude()
                        .flex_shrink_0()
                        .size(px(28.))
                        .mr(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .map(|d| {
                            if in_cold {
                                d.opacity(0.55).tooltip(tip("History", None))
                            } else {
                                d.cursor(CursorStyle::PointingHand)
                                    .when(self.strip.open, |d| d.bg(rgba(0x1A1A1812u32)))
                                    .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                                    .tooltip(tip("History", Some("ctrl-alt-h")))
                            }
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                editor.toggle_strip(&ToggleStrip, window, cx);
                            }),
                        )
                        .child(icon(
                            icons::HISTORY,
                            13.,
                            if self.strip.open && !in_cold { TEXT_COLOR } else { MUTED_COLOR },
                        )),
                )
                // The editor button (impl 04 §0): the AI subsystem's single home,
                // where its results live — just left of the margin side. The old
                // drawn mini-card is gone; the control now WEARS its state (a
                // priority face) and opens the dropdown that names the reads.
                // The control keeps its place in the reading room, dimmed and
                // inert, so its location never depends on the active view.
                .child({
                    let face = self.editor_face();
                    let open = self.editor_menu_open;
                    let n = self.open_query_count();
                    // The face never exposes the internal fan state; the
                    // artifact and its chip carry that state.
                    let label: String = match face {
                        EditorFace::NeedsSetup => "Ask the editor · needs setup".to_owned(),
                        EditorFace::Cooking | EditorFace::Error | EditorFace::Idle => {
                            "Ask the editor".to_owned()
                        }
                        EditorFace::Ready => "Ask the editor · a read is ready".to_owned(),
                        EditorFace::Empty => "Ask the editor · 0 new".to_owned(),
                        EditorFace::Reading if n > 0 => "Ask the editor".to_owned(),
                        EditorFace::Reading => "Ask the editor".to_owned(),
                    };
                    // A colour cue only where the words don't carry it: cool = the
                    // machine is at work, red = it failed (color-language.md axis).
                    let dot = match face {
                        EditorFace::Cooking => Some(AI_ACCENT),
                        EditorFace::Error => Some(ERROR),
                        _ => None,
                    };
                    // Hover expands what the control already shows; failure
                    // meaning remains on the persistent recovery card.
                    let tip_label: SharedString = match (face, self.ai.status.as_ref()) {
                        (EditorFace::Cooking, Some(AiStatus::Running { label })) => {
                            format!("Running: {label}").into()
                        }
                        (EditorFace::Error, Some(AiStatus::Error { title, .. })) => title.clone().into(),
                        (EditorFace::NeedsSetup, _) => "Ask the editor — set up a provider".into(),
                        (EditorFace::Empty, _) => "Last read · 0 new queries".into(),
                        _ => "Ask the editor".into(),
                    };
                    div()
                        .id("editor-btn")
                        .occlude()
                        // The one elastic control in the cluster: when the bar
                        // tightens, THIS label truncates — the OS verbs and the
                        // toggles right of it are shrink-proof, so the wide
                        // A long status face can never crush them into a
                        // clipped clump at the window edge.
                        .min_w(px(0.))
                        .ml(px(4.))
                        // Dressed as a control (the lab's .ebtn): border, shape,
                        // an arrow — the one dropdown in the bar must read as
                        // one at rest, not only on hover.
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(rgb(RULE_COLOR))
                        .when(in_cold, |d| d.opacity(0.55))
                        .when(!in_cold, |d| d.cursor(CursorStyle::PointingHand))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .when(open, |d| d.bg(rgba(0x1A1A1812u32)))
                        .hover(|d| d.bg(rgb(CARD_BG)))
                        .text_color(rgb(if face == EditorFace::Reading {
                            TEXT_COLOR
                        } else {
                            MUTED_COLOR
                        }))
                        .tooltip(tip(tip_label, Some("ctrl-shift-d")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if editor.cold_read.is_some() {
                                    return;
                                }
                                editor.toggle_editor_menu(cx);
                            }),
                        )
                        .when_some(dot, |d, color| {
                            d.child(div()
                                .flex_shrink_0()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(color)))
                        })
                        .child(div().min_w(px(0.)).truncate().child(label))
                        // The dropdown wedge — the pictorial family's one
                        // filled form (a solid caret stays crisp where a
                        // chevron stroke fuzzes). It wears the label's ink,
                        // not a second colour.
                        .child(icon(
                            icons::CARET_DOWN,
                            9.,
                            if face == EditorFace::Reading {
                                TEXT_COLOR
                            } else {
                                MUTED_COLOR
                            },
                        ))
                })
                // The book keeps the Ask control as its left moat and the
                // drag surface as its right moat. Its latch is visible in the
                // reading room; entering it closes history first.
                .child(
                    div()
                        .id("cold-read-toggle")
                        .occlude()
                        .flex_shrink_0()
                        .size(px(28.))
                        .ml(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor(CursorStyle::PointingHand)
                        .when(in_cold, |d| d.bg(rgba(0x1A1A1812u32)))
                        .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                        .tooltip(tip("Read it cold", Some("ctrl-shift-l")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                editor.read_it_cold(&ReadItCold, window, cx);
                            }),
                        )
                        .child(icon(
                            icons::BOOK,
                            13.,
                            if in_cold { TEXT_COLOR } else { MUTED_COLOR },
                        )),
                )
                // Windows/Linux get our own drawn window controls. macOS keeps its
                // native traffic lights (top-left) instead, so we omit these here —
                // which also retires the macOS papercut that our "×" quit the whole
                // app, and sidesteps the fact that the "–"/"×" glyph labels are the
                // very thing the macOS glyph bug hides (issue #10).
                .when(!buttons.right.is_empty(), |bar| {
                    bar.child(
                        // The moat: pure drag surface between the app verbs
                        // and the OS verbs (no app verb adjacent to window
                        // controls — the ordering round's extracted law).
                        // Sized by the window, not by flex shrink — flex
                        // distributes shortage proportionally, which would
                        // truncate the editor button's label before the
                        // moat spent its give. The 24px floor still buffers
                        // a missed reach; 890 is where the wide moat plus
                        // the resting "Ask the editor" both fit.
                        div().h_full().flex_shrink_0().w(px(titlebar_moat_width(window))),
                    )
                    .children(buttons.right.iter().map(|b| self.desktop_button(*b)))
                })
            )
    }
}

/// Days-from-epoch to civil date (Howard Hinnant's algorithm); good enough
/// for checkpoint labels (UTC — rough UI, backlogged with the rest).
pub(super) fn format_unix(secs: i64) -> String {
    // STROP_TEST_STILL (scripts/wflip.sh): captures are byte-compared, so
    // every rendered timestamp freezes to a fixed string.
    if test_still() {
        return "0000-00-00 00:00".into();
    }
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, (rem % 3600) / 60)
}

impl Editor {
    /// The document's headings: (block index, level, text, byte offset of
    /// the heading's start).
    pub(super) fn outline_items(&self) -> Vec<(usize, u8, String, usize)> {
        let kinds = self.doc.blocks().kinds();
        let mut items = Vec::new();
        let mut byte = 0usize;
        for (ix, line) in self.doc.rope().lines().enumerate() {
            if let Some(BlockKind::Heading(level)) = kinds.get(ix) {
                let text: String = line.chars().take(120).collect();
                let text = text.trim().to_owned();
                // A blank line wearing a heading kind (e.g. the seam a
                // set-aside heading leaves behind) is not an outline entry.
                if !text.is_empty() {
                    items.push((ix, *level, text, byte));
                }
            }
            byte += line.len_bytes();
        }
        items
    }

    /// The two rhymed footer chips (08 §2; the mockup's .foot), replacing the
    /// full-width graveyard band: centred pills ordered Scraps → Graveyard —
    /// the gradient's descent. Each hides while its own section is on screen;
    /// neither exists before its section does.
    ///
    /// The warm Scraps chip is presence-only — just the word "Scraps"
    /// (asides.md §5's refusal: no counter that gamifies compost size; the
    /// SEAM row and the caret-scoped count keep the scope arithmetic) — and
    /// pulses on arrivals (an expanding ring — the mockup's chippulse;
    /// reduce_motion swaps it for the 420ms ARRIVAL_FLASH blink: luminance,
    /// not travel); click = the travel verb (latch + seam / pile_end).
    ///
    /// The drained Graveyard chip keeps the band's FULL shipped contract
    /// (surfaces-attention 2): "Graveyard · N" + mark, the 420ms exile blink,
    /// the transient put-back quick-verb in the flash window, click scrolls
    /// to the record, hidden while the section header is on screen.
    pub(super) fn render_footer_chips(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // Hidden under every read-only takeover. `is_parked` is the
        // fix-in-passing of the pre-existing history_view-only gap (spec
        // §4.4 names it lawful); the cold read joins the same predicate.
        if self.history_view.is_some() || self.strip.is_parked() || self.cold_read.is_some() {
            return None;
        }
        let scraps_chip = matches!(
            self.doc.boundary(),
            Some((strop_core::document::BoundaryEra::Tail, _))
        ) && !self.scraps_region_on_screen();
        let n = self.doc.graveyard().len();
        let grave_chip = (n > 0 && !self.grave_tail_on_screen()).then_some(n);
        if !scraps_chip && grave_chip.is_none() {
            return None;
        }
        let reduce_motion = self.config.reduces_motion();
        let grave_flashing = self.grave_flash.is_some();
        // The quick "put back" appears only in the flash window right after a
        // cut — the newest entry (last filed). One verb everywhere (P8, P13).
        let newest = grave_flashing
            .then(|| self.doc.graveyard().entries().last().map(|e| e.id))
            .flatten();
        Some(
            div()
                .absolute()
                .bottom(px(7.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .items_center()
                .gap(px(10.))
                .font_family("PT Sans")
                .text_size(px(11.5))
                .when(scraps_chip, |d| {
                    let blink = reduce_motion && self.arrival_flash.is_some();
                    let pulsing = !reduce_motion && self.chip_pulse.is_some();
                    d.child(
                        div()
                            .relative()
                            // The pulse ring: an expanding, fading border
                            // BEHIND the chip — two beats (the mockup's
                            // chippulse), an event, never a standing light.
                            .when(pulsing, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .rounded(px(16.))
                                        .border_2()
                                        .with_animation(
                                            ("scraps-chip-pulse", self.chip_pulse_seq),
                                            Animation::new(Duration::from_millis(CHIP_PULSE_MS)),
                                            |el, t| {
                                                let beat = (t * 2.).fract();
                                                let ease = 1. - (1. - beat).powi(3);
                                                el.inset(px(-2. - 7. * ease)).border_color(
                                                    tint(0xC8A951, 0.45 * (1. - ease)),
                                                )
                                            },
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .id("scraps-chip")
                                    .px(px(12.))
                                    .py(px(2.))
                                    .rounded(px(12.))
                                    .border_1()
                                    .border_color(rgb(0xE5D9B8))
                                    .bg(if blink {
                                        rgba(ARRIVAL_FLASH)
                                    } else {
                                        rgb(NOTE_CARD_BG)
                                    })
                                    .text_color(rgb(TEXT_COLOR))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|d| d.border_color(rgb(ACTIVE_BORDER)))
                                    .tooltip(tip("Scraps", Some("ctrl-shift-o")))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            editor.scraps_travel(&ScrapsTravel, window, cx);
                                        }),
                                    )
                                    // Presence-only: no count (asides.md §5 —
                                    // a counter would gamify compost size; the
                                    // seam row owns the live arithmetic).
                                    .child("Scraps"),
                            ),
                    )
                })
                .when_some(grave_chip, |d, n| {
                    d.child(
                        div()
                            .id("graveyard-chip")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(12.))
                            .py(px(2.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(rgb(STALE_BG))
                            .bg(if grave_flashing {
                                rgba(ARRIVAL_FLASH)
                            } else {
                                rgb(STALE_BG)
                            })
                            .text_color(rgb(if grave_flashing {
                                TEXT_COLOR
                            } else {
                                MUTED_COLOR
                            }))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.scroll_to_graveyard(cx);
                                }),
                            )
                            .child(tombstone_icon())
                            .child(format!("Graveyard · {n}"))
                            .when_some(newest, |d, id| {
                                d.child(
                                    div()
                                        .id("grave-quick-putback")
                                        .ml(px(2.))
                                        .text_color(rgb(MUTED_COLOR))
                                        .border_b_1()
                                        .border_dashed()
                                        .border_color(rgb(MUTED_COLOR))
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |editor, _: &MouseDownEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    editor.put_back_entry(id, cx);
                                                },
                                            ),
                                        )
                                        .child("put back"),
                                )
                            }),
                    )
                }),
        )
    }

    /// Map a window-space x on a zone row's text to a byte offset within
    /// the def mirror, by re-shaping the row's exact text at its rendered
    /// font (PT Serif 14px) against the bounds captured at paint time.
    pub(super) fn zone_def_offset(
        &self,
        row: usize,
        text: &str,
        def_len: usize,
        x: Pixels,
        window: &mut Window,
    ) -> Option<usize> {
        let bounds = *self.zone_row_bounds.borrow().get(&row)?;
        let run = TextRun {
            len: text.len(),
            font: gpui::font("PT Serif"),
            color: rgb(MUTED_COLOR).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from(text.to_owned()),
            px(14.),
            &[run],
            None,
        );
        // Clamp into the real def: the trailing "…" is not document text.
        Some(shaped.closest_index_for_x(x - bounds.origin.x).min(def_len))
    }

    /// The bottom zone (DESIGN §2-footnotes): a read-only mirror of the
    /// defs whose refs are on-screen. Click the row's text = caret lands
    /// at that offset in the def line (the Word notes-pane niche); click
    /// the row's "N." = jump back to the in-text ref.
    pub(super) fn render_footnote_zone(
        &self,
        footnotes: Vec<ZoneNote>,
        hidden: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row_bounds = self.zone_row_bounds.clone();
        div()
            .id("footnote-zone")
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .max_h(px(168.)) // 6 rows; ~1/3 of a short window
            .overflow_y_scroll()
            .bg(rgb(BG_COLOR))
            .border_t_1()
            .border_color(rgb(RULE_COLOR))
            .flex()
            .flex_col()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .max_w(px(660.))
                    .px(px(28.))
                    .py(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .font_family("PT Serif")
                    .text_size(px(14.))
                    .text_color(rgb(MUTED_COLOR))
                    .children(footnotes.into_iter().enumerate().map(|(ix, note)| {
                        let row_bounds = row_bounds.clone();
                        let ZoneNote {
                            no,
                            def,
                            def_start,
                            def_len,
                            ref_byte,
                        } = note;
                        let def_text = def.clone();
                        div()
                            .id(ix)
                            .px(px(4.))
                            .rounded(px(4.))
                            .flex()
                            .items_start()
                            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                            .child(
                                // The marker mirrors the def line's painted
                                // "N." — clicking it jumps back to the ref.
                                div()
                                    .w(px(24.))
                                    .flex_shrink_0()
                                    .cursor(CursorStyle::PointingHand)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |editor, _: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                editor.goal_x = None;
                                                editor.set_cursor(ref_byte, false, cx);
                                            },
                                        ),
                                    )
                                    .child(format!("{no}.")),
                            )
                            .child(
                                // The text is the edit surface: the click
                                // lands the caret at the matching offset in
                                // the def line, which this row mirrors.
                                div()
                                    .flex_1()
                                    .relative()
                                    .cursor(CursorStyle::IBeam)
                                    .child(
                                        capture_canvas(
                                            // Plain shared-cell write: never
                                            // entity.update() during a draw
                                            // pass (see zone_row_bounds).
                                            move |bounds, _, _| {
                                                row_bounds
                                                    .borrow_mut()
                                                    .insert(ix, bounds);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .child(def)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |editor, ev: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                let off = editor
                                                    .zone_def_offset(
                                                        ix,
                                                        &def_text,
                                                        def_len,
                                                        ev.position.x,
                                                        window,
                                                    )
                                                    .unwrap_or(0);
                                                editor.goal_x = None;
                                                editor.set_cursor(def_start + off, false, cx);
                                            },
                                        ),
                                    ),
                            )
                    }))
                    .when(hidden > 0, |d| {
                        // Stacking policy: the rest collapse to a count.
                        d.child(
                            div()
                                .px(px(4.))
                                .opacity(0.7)
                                .child(format!("+{hidden} more")),
                        )
                    }),
            )
    }
}

/// One bottom-zone row (DESIGN §2-footnotes): painted number, the def's
/// text mirror, and the offsets its two click targets resolve to.
pub(super) struct ZoneNote {
    /// Painted number (ref order), not the stored id.
    pub(super) no: usize,
    /// Mirrored def text, truncated for the row.
    pub(super) def: String,
    /// Byte offset of the def text's start — the edit-surface target.
    pub(super) def_start: usize,
    /// Byte length of the def prefix the mirror shows (truncation-aware).
    pub(super) def_len: usize,
    /// Just after the in-text ref — the marker's jump-back target.
    pub(super) ref_byte: usize,
}

impl Editor {
    /// One menu row (impl 04 §0): a carrier sentence ("A believing read — …")
    /// that teaches the craft word in place. Its `kind` is pinned into the run
    /// directly, so choosing a depth never creates a sticky mode. Inert rows
    /// stay VISIBLE but
    /// unclickable (review H33: cooking or a history preview must not dispatch);
    /// a `gate` reason livens the copy row's `when` line — the only row that
    /// explains, because the gate is data (no "usually after…" advice anywhere).
    ///
    /// The dress is the lab's `.erow`/`.vq`: the read's VERB in a bold face,
    /// its qualifier in small muted ink on the SAME line (never the wrapped
    /// serif paragraph this replaced), a full-bleed cool hover wash (this is
    /// the MACHINE's menu; the selection menu's writer verbs wash warm). P12
    /// accents — the control is the indicator: the row whose read the machine
    /// holds right now (cooking, or parked behind the reveal clock) wears the
    /// same cool dot the button pulses, and the row ctrl-shift-d currently
    /// aims at teaches its chord as a keycap chip (the chip follows the
    /// configured default, so the default read is always marked).
    pub(super) fn editor_menu_row(
        &self,
        id: &'static str,
        (verb, qualifier): (&'static str, &'static str),
        kind: PassKind,
        inert: bool,
        gate: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let disabled = inert || gate.is_some();
        let held = self.ai.last_pass == kind
            && (matches!(self.ai.status, Some(AiStatus::Running { .. }))
                || self.ai.deferred.is_some());
        let chord = match &kind {
            PassKind::Believing => Some("ctrl-shift-b"),
            PassKind::Diagnostic(mode) if *mode == self.effective_mode() => Some("ctrl-shift-d"),
            _ => None,
        };
        let base = div()
            .id(id)
            .relative()
            .px(px(12.))
            .py(px(7.))
            .flex()
            .flex_col()
            .gap(px(2.))
            // The held dot rides the padding band as an overlay, so the verb
            // column never shifts when a read starts or parks.
            .when(held, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(3.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .child(div().size(px(6.)).rounded_full().bg(rgb(AI_ACCENT))),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(13.))
                            .text_color(rgb(if disabled { MUTED_COLOR } else { TEXT_COLOR }))
                            .child(verb),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED_COLOR))
                            .child(qualifier),
                    )
                    // The chord chip (the lab's `.k` keycap, the selection
                    // menu's exact dress): the menu teaches its own shortcuts
                    // in place, instead of a manual teaching them in prose.
                    .when_some(chord, |d, chord| {
                        d.child(
                            div()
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
                    }),
            );
        let base = match gate {
            Some(reason) => base.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED_COLOR))
                    .child(reason),
            ),
            None => base,
        };
        if disabled {
            base.into_any_element()
        } else {
            base.cursor(CursorStyle::PointingHand)
                .hover(|d| d.bg(rgb(DIAGNOSIS_CARD_BG)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        // Selecting a row closes the menu, then runs the pinned
                        // read (single-flight guard in run_pass handles the rest).
                        editor.close_editor_menu(cx);
                        editor.run_pass(kind.clone(), cx);
                    }),
                )
                .into_any_element()
        }
    }

    /// The editor button's dropdown (impl 04 §0): the AI subsystem's single
    /// home, glued flush under the titlebar control (right edges aligned, top
    /// corners squared into the bar — the lab's fix for the detached-dropdown
    /// sin), borrowing the narrow-notes panel's anchoring idiom (a bool-toggled
    /// overlay, light-dismissed + Esc). Surface dress is the selection menu's
    /// shipped values (CARD_BG, RULE hairline, 9px rounding), so the two verb
    /// menus read as one family.
    pub(super) fn render_editor_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.editor_menu_open || self.cold_read.is_some() {
            // The menu closes on cold-read entry and never renders inside it
            // (spec §4.4 — H33's inert gate, extended: never diagnose a
            // document the screen isn't showing).
            return None;
        }
        // Rows go inert while a pass cooks (single-flight — no queueing in v1)
        // or the past is on screen (review H33: a pass must never diagnose a
        // document the screen isn't showing). An UNCONFIGURED provider does NOT
        // disable them — clicking routes through run_pass's pending-pass path,
        // so the request that triggers setup is the one that gets answered.
        let inert = self.history_preview.is_some()
            || matches!(self.ai.status, Some(AiStatus::Running { .. }));
        // The copy gate is DATA: while a developmental query is open, the copy
        // row wears its reason as a `when` line and stands down (the altitude
        // order). Releases with no pass re-run when the last one closes.
        let copy_gate = self
            .copy_gated()
            .then_some("after the structural queries settle");
        // Anchored flush under the button, right edges aligned. Since the
        // ordering round everything right of the button is shrink-proof
        // with known widths — the book, then the stepped moat and the window
        // controls where this side has any — so
        // the anchor is arithmetic, not a captured paint edge. (The old
        // capture-canvas glue probe is gone: it lagged one frame behind a
        // moving edge, which is exactly when a menu must not drift.)
        let vw = f32::from(window.viewport_size().width);
        let chrome_right = BAR_BUTTON_PITCH
            + match crate::desktop::buttons(window, cx).right.len() {
                0 => 0.,
                n => BAR_BUTTON_PITCH * n as f32 + titlebar_moat_width(window),
            };
        let menu_right = chrome_right.max(8.);
        // The lab's one-line law (392 there, chipless): verb + qualifier +
        // the keycap chip hold ONE line — 430 clears the longest row (the
        // believing read's qualifier beside its ctrl-shift-b chip). A window
        // too narrow for that cedes width, never the button's edge.
        let menu_w = 430f32.min(vw - menu_right - 8.);
        let active_read = match &self.ai.status {
            Some(AiStatus::Running { .. }) => Some(
                div()
                    .px(px(12.))
                    .py(px(7.))
                    .border_b_1()
                    .border_color(rgb(RULE_COLOR))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(10.))
                    .text_size(px(11.))
                    .child(
                        div()
                            .id("editor-menu-cancel")
                            .flex_shrink_0()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(RULE_COLOR))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                            .child("Cancel read")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    editor.cancel_ai_run(&CancelAiRun, window, cx);
                                }),
                            ),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };
        Some(
            div()
                .id("editor-menu")
                .absolute()
                // Overlap the bar's own hairline by 1px: the menu's top border
                // paints over it in the same RULE ink, so control and menu
                // share ONE hairline — glued, with the top corners squared.
                .top(px(BAR_HEIGHT - 1.))
                .right(px(menu_right))
                .w(px(menu_w))
                .bg(rgb(CARD_BG))
                .border_1()
                .border_color(rgb(RULE_COLOR))
                .rounded_b(px(9.))
                .shadow_lg()
                .flex()
                .flex_col()
                .font_family("PT Sans")
                .text_color(rgb(TEXT_COLOR))
                // Contained like the palette/narrow panel: clicks/scroll stay in.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .px(px(12.))
                        .pt(px(8.))
                        .pb(px(3.))
                        .text_size(px(11.))
                        .text_color(rgb(MUTED_COLOR))
                        .child("Ask the editor for…"),
                )
                // The conditional setup row (impl/14 §5): with no provider
                // configured, the menu's first verb is the one that makes
                // the others possible.
                .when(self.editor_face() == EditorFace::NeedsSetup, |d| {
                    d.child(
                        div()
                            .id("er-setup")
                            .px(px(12.))
                            .py(px(7.))
                            .border_b_1()
                            .border_color(rgb(RULE_COLOR))
                            .text_size(px(12.))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    editor.editor_menu_open = false;
                                    editor.open_ai_settings(&OpenAiSettings, window, cx);
                                }),
                            )
                            .child("Set up the editor…"),
                    )
                })
                .when_some(active_read, |d, active| d.child(active))
                .child(self.editor_menu_row(
                    "er-believing",
                    ("A believing read", "— what's alive here, what it's secretly about"),
                    PassKind::Believing,
                    inert,
                    None,
                    cx,
                ))
                .child(self.editor_menu_row(
                    "er-developmental",
                    ("A developmental read", "— the structure: stakes, turns, the ending"),
                    PassKind::Diagnostic("developmental".to_owned()),
                    inert,
                    None,
                    cx,
                ))
                .child(self.editor_menu_row(
                    "er-line",
                    ("A line read", "— rhythm, imagery, dialogue"),
                    PassKind::Diagnostic("line".to_owned()),
                    inert,
                    None,
                    cx,
                ))
                .child(self.editor_menu_row(
                    "er-copy",
                    ("A copy read", "— slips, typos, repetitions"),
                    PassKind::Diagnostic("copy".to_owned()),
                    inert,
                    copy_gate,
                    cx,
                ))
                .child(self.editor_menu_row(
                    "er-doubting",
                    ("A doubting read", "— the strongest case against it"),
                    PassKind::Doubting,
                    inert,
                    None,
                    cx,
                ))
                .into_any_element(),
        )
    }
}
