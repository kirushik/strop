//! The cold read: the manuscript set as a book, and the reactions to it.

use super::*;

/// Page paper — a near-white distinct from the editor's `BG_COLOR`
/// (mock-approved surface value, design-law L29).
pub(super) const PAGE_PAPER: u32 = 0xFEFEFC;
/// The desk the page sits on.
pub(super) const DESK_BG: u32 = 0xE4E6E9;
/// The banner row under the titlebar (the strip-banner pattern; S16: page
/// height counts from this row's hairline).
pub(super) const CR_BANNER_H: f32 = 30.;
/// Page width at font_scale 1 (spec §3.2: 450px measure + 2×60 margins).
pub(super) const CR_PAGE_W: f32 = 570.;
pub(super) const CR_MARGIN_SIDE: f32 = 60.;
pub(super) const CR_MARGIN_TOP: f32 = 48.;
pub(super) const CR_MARGIN_BOTTOM: f32 = 64.;
pub(super) const CR_BODY_SIZE: f32 = 16.5;
pub(super) const CR_LINE_H: f32 = 25.;
/// Code (inline spans and code blocks) sets at 0.88× body: PT Mono's
/// x-height at equal point size shouts over Bookman Light (the 2026-07-06
/// litmus page; book convention sizes mono ~0.85–0.9× the serif body).
pub(super) const CR_CODE_SIZE: f32 = 0.88;
/// The ritual threshold (the 2026-07-10 amendment to "always enter at
/// page 1"): at or under this many words — roughly a 40-minute read, the
/// boundary of "one sitting from the top is plausible" — a Live read
/// starts at page 1. Over it, at the chapter under the caret. In WORDS,
/// not pages: the same manuscript must not flip behavior on a narrower
/// window. A taste dial.
pub(super) const CR_RITUAL_MAX_WORDS: usize = 10_000;
/// The small-window emergency type step (spec §3.2; S9 hysteresis):
/// below ~12 lines drop once to 15px type / 420px measure.
pub(super) const CR_BODY_SIZE_SMALL: f32 = 15.;
pub(super) const CR_MEASURE_SMALL: f32 = 420.;
/// Page height cap: 1.5 × page width (research-page §1.3).
pub(super) const CR_HEIGHT_RATIO: f32 = 1.5;
/// Desk gutter above/below the page; degrades to 0 before type does.
pub(super) const CR_GUTTER: f32 = 24.;
/// The reading lane (S2/S20): fixed width + the named 18px gap token.
pub(super) const CR_LANE_W: f32 = 230.;
pub(super) const CR_LANE_GAP: f32 = 18.;
/// Flip zones: symmetric 26% of the page width, full height (L13).
pub(super) const CR_FLIP_ZONE: f32 = 0.26;
/// Incoming-page fade ≤120ms; a flip within 250ms of the previous swaps
/// instantly — only a flip from rest fades (S5; research-page §4.4).
pub(super) const CR_FLIP_FADE_MS: u64 = 120;
pub(super) const CR_FLIP_REST_MS: u64 = 250;
/// Mousedown arms a flip; a drag past this converts to selection (S1).
pub(super) const CR_DRAG_PX: f32 = 4.;
/// The anchor-link word-box flash (S19): the ARRIVAL_FLASH grammar, 420ms.
pub(super) const CR_FLASH_MS: u64 = 420;
/// URW Bookman's measured average advances at 16.5px (research-page §1.1) —
/// the S7 justification-floor inputs, scaled with the type size.
pub(super) const CR_AVG_EN: f32 = 8.14;
pub(super) const CR_AVG_RU: f32 = 8.99;
/// The S9 type-step re-evaluation runs at resize-end, not mid-drag.
pub(super) const CR_RESIZE_SETTLE_MS: u64 = 250;
/// The reaction input card (L20): ~250px, chips over a multi-line note (D3 —
/// one pencil with the margin composer). The height token is only the
/// above/below placement estimate; the card grows a line or two with content.
pub(super) const CR_INPUT_W: f32 = 250.;
pub(super) const CR_INPUT_H: f32 = 62.;
/// D2 / LAW 2 — the transient-blur grace. A keyboard-layout / input-source
/// switch fires a focus-out then a focus-in on the SAME field; committing on
/// the bare focus-out would file the note mid-word (every switch, for a
/// bilingual writer). Defer the blur commit this long and cancel it if focus
/// has returned. ~100 ms is below perception yet clears the switch round-trip.
pub(super) const CR_FIELD_GRACE_MS: u64 = 100;
/// The anchor quote in a lane card: ≤42 graphemes + an ellipsis (N9).
pub(super) const CR_QUOTE_GRAPHEMES: usize = 42;

/// Which manuscript the book shows (spec 05 §1).
pub(super) enum ColdReadSource {
    Live,
    Past { name: String, created_unix: i64 },
}

/// The page/desk geometry, a pure function of (desk size, font_scale, the
/// type step, live-vs-past) — unit-tested below. All page tokens scale by
/// `font_scale` (spec §3.2); the desk gutter and the lane are chrome and
/// deliberately don't (S20).
#[derive(Clone, Copy, PartialEq)]
pub(super) struct CrGeom {
    pub(super) scale: f32,
    pub(super) page_w: f32,
    pub(super) page_h: f32,
    pub(super) measure: f32,
    pub(super) side: f32,
    pub(super) top: f32,
    pub(super) bottom: f32,
    pub(super) body: f32,
    pub(super) line_h: f32,
    pub(super) lines: usize,
    pub(super) gutter: f32,
    pub(super) lane: bool,
    pub(super) desk_w: f32,
    pub(super) desk_h: f32,
}

pub(super) fn cr_geom(desk_w: f32, desk_h: f32, scale: f32, small: bool, live: bool) -> CrGeom {
    let (body, want_measure) = if small {
        (CR_BODY_SIZE_SMALL * scale, CR_MEASURE_SMALL * scale)
    } else {
        (CR_BODY_SIZE * scale, (CR_PAGE_W - 2. * CR_MARGIN_SIDE) * scale)
    };
    let side = CR_MARGIN_SIDE * scale;
    let top = CR_MARGIN_TOP * scale;
    let bottom = CR_MARGIN_BOTTOM * scale;
    // S7: page width = min(full, window); clamped → the MEASURE shrinks,
    // the margins hold at 60·scale.
    let page_w = (want_measure + 2. * side).min(desk_w).max(2. * side + 40.);
    let measure = (page_w - 2. * side).max(1.);
    // Whole-pixel line height keeps pagination arithmetic exact; the small
    // step preserves chars-per-line, so leading scales with the type.
    let line_h = (CR_LINE_H * body / CR_BODY_SIZE).round().max(1.);
    // Height: fill the desk minus gutters, cap 1.5×w, floored to whole
    // lines. The desk already begins at the banner's hairline (S16); at
    // gutter→0 the page abuts it. Floor = margins + 2 lines; anything
    // shorter clips the page, never the text (S8).
    let cap = CR_HEIGHT_RATIO * page_w;
    let mut gutter = CR_GUTTER;
    let mut page_h = (desk_h - 2. * gutter).min(cap);
    if page_h < 2. * line_h + top + bottom {
        gutter = 0.;
        page_h = desk_h.min(cap);
    }
    let lines = (((page_h - top - bottom) / line_h).floor() as usize).max(2);
    let page_h = lines as f32 * line_h + top + bottom;
    // S2: Live reserves the lane from entry so the page never moves; too
    // narrow for the group → the lane hides (reactions still file).
    let lane = live && desk_w >= page_w + CR_LANE_GAP + CR_LANE_W;
    CrGeom {
        scale,
        page_w,
        page_h,
        measure,
        side,
        top,
        bottom,
        body,
        line_h,
        lines,
        gutter,
        lane,
        desk_w,
        desk_h,
    }
}

impl CrGeom {
    pub(super) fn metrics(&self) -> crate::bookpage::BookMetrics {
        let ratio = self.body / CR_BODY_SIZE;
        crate::bookpage::BookMetrics {
            measure: self.measure,
            line_height: self.line_h,
            heading_line_height: (self.line_h * 1.15).round(),
            page_height: self.lines as f32 * self.line_h,
            em: self.body,
            // S7: below the justification floor the whole block sets
            // ragged-right, unhyphenated.
            justify: !crate::bookpage::below_justification_floor(
                self.measure,
                CR_AVG_EN * ratio,
                CR_AVG_RU * ratio,
            ),
            // Book paragraphs sit on the bare line grid; first-line indents
            // carry their separation (impl 16 §1).
            para_gap: 0.0,
            language: None,
        }
    }
}

/// The immortal width-cache key: the painted string under a concrete
/// (role, styled-runs) identity (Wave A hand-off; research-linebreak §7).
pub(super) type CrWidthKey = (String, crate::bookpage::Role, Vec<(usize, crate::bookpage::Style)>);

/// The concrete face for a (role, style) pair. URW Bookman ships NO Regular
/// weight: Light IS the classic text weight, Demi (≈SEMIBOLD) carries bold
/// and headings (impl 05 §3.1; examples/bookface_audit.rs proves both
/// resolve). Code spans and code blocks set in PT Mono (spec §2.7).
pub(super) fn cr_font(role: crate::bookpage::Role, st: crate::bookpage::Style) -> gpui::Font {
    if st.code || matches!(role, crate::bookpage::Role::Code) {
        let mut f = gpui::font("PT Mono");
        if st.italic {
            f.style = FontStyle::Italic;
        }
        return f;
    }
    let mut f = gpui::font("URW Bookman");
    f.weight = if st.bold || matches!(role, crate::bookpage::Role::Heading(_)) {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::LIGHT
    };
    if st.italic {
        f.style = FontStyle::Italic;
    }
    // The safety net for exotic codepoints; Russian never takes this path
    // because the bundled primary is Cyrillic-complete (research-page §2.4).
    f.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec![
        "Bookman Old Style".into(),
        "Iowan Old Style".into(),
        "Palatino Linotype".into(),
        "Palatino".into(),
        "Georgia".into(),
        "PT Serif".into(),
    ]));
    f
}

/// The point size of one FRAG — frags shape and paint individually, so
/// size can follow the frag's own runs. Only a frag whose every run is
/// code shrinks; a mixed frag keeps body size so its serif part doesn't
/// shrink with it.
pub(super) fn cr_frag_size(
    role: crate::bookpage::Role,
    runs: &[(usize, crate::bookpage::Style)],
    body: f32,
) -> f32 {
    match role {
        // Headings set in Demi at ~1.15× body (spec §2.7).
        crate::bookpage::Role::Heading(_) => (body * 1.15).round(),
        crate::bookpage::Role::Footnote => body * crate::bookpage::FOOTNOTE_SCALE,
        crate::bookpage::Role::Code => body * CR_CODE_SIZE,
        _ if !runs.is_empty() && runs.iter().all(|(_, st)| st.code) => body * CR_CODE_SIZE,
        _ => body,
    }
}

/// One styled run of a fragment, painted-faithful (spec §6.10): bold→Demi,
/// italic→Light Italic, strike, highlight, code→PT Mono. A footnote-ref
/// carrier keeps its advance but paints transparent — the superscript is
/// painted over it (regions 11). Links keep the page's own ink; only the
/// underline carries the meaning (a book page has no chrome-blue).
pub(super) fn cr_text_run(len: usize, role: crate::bookpage::Role, st: crate::bookpage::Style) -> TextRun {
    TextRun {
        len,
        font: cr_font(role, st),
        color: if st.footnote {
            gpui::transparent_black()
        } else {
            rgb(TEXT_COLOR).into()
        },
        background_color: st.highlight.then(|| rgba(HIGHLIGHT_COLOR).into()),
        underline: (st.underline || st.link).then(|| UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        }),
        strikethrough: st.strike.then(|| StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
    }
}

/// Marks which cross an inter-fragment word space. Fragments deliberately
/// exclude spaces so justification can set their advance independently;
/// the paint joins equal marks at the two neighboring edges.
pub(super) fn cr_gap_marks(
    left: crate::bookpage::Style,
    right: crate::bookpage::Style,
) -> (bool, bool, bool) {
    (
        left.highlight && right.highlight,
        (left.underline || left.link) && (right.underline || right.link),
        left.strike && right.strike,
    )
}

/// The engine's width oracle over the real shaper (spec §2.6): gpui's
/// LineLayoutCache is frame-scoped, so the view keeps its own immortal
/// `(string, style) → width` cache for pagination.
pub(super) struct CrMeasure<'a> {
    pub(super) ts: std::sync::Arc<gpui::WindowTextSystem>,
    pub(super) widths: &'a mut HashMap<CrWidthKey, f32>,
    pub(super) sizes: &'a HashMap<String, (f32, f32)>,
    pub(super) body: f32,
}

impl crate::bookpage::Measure for CrMeasure<'_> {
    fn width(
        &mut self,
        text: &str,
        role: crate::bookpage::Role,
        runs: &[(usize, crate::bookpage::Style)],
    ) -> f32 {
        let key = (text.to_owned(), role, runs.to_vec());
        if let Some(w) = self.widths.get(&key) {
            return *w;
        }
        let truns: Vec<TextRun> =
            runs.iter().map(|&(len, st)| cr_text_run(len, role, st)).collect();
        let line = self.ts.shape_line(
            SharedString::from(text.to_owned()),
            px(cr_frag_size(role, runs, self.body)),
            &truns,
            None,
        );
        let w = f32::from(line.width);
        self.widths.insert(key, w);
        w
    }

    fn space(&mut self, role: crate::bookpage::Role, style: crate::bookpage::Style) -> f32 {
        // The shaped space of the run's own style — italic and bold spaces
        // differ; never hardcoded (research §4).
        self.width(" ", role, &[(1, style)])
    }

    fn image_size(&mut self, src: &str) -> Option<(f32, f32)> {
        self.sizes.get(src).copied()
    }
}

/// Paginate a slice triple at `geom` — same input, same layout, bit for bit.
/// The measuring apparatus cr_layout borrows for one pagination: image
/// sizes, the shaped-width cache, and the window's text system.
pub(super) struct CrLayoutMeasure<'a> {
    pub(super) sizes: &'a HashMap<String, (f32, f32)>,
    pub(super) widths: &'a mut HashMap<CrWidthKey, f32>,
    pub(super) ts: &'a std::sync::Arc<gpui::WindowTextSystem>,
}

pub(super) fn cr_layout(
    text: &str,
    spans: &SpanSet,
    blocks: &BlockMap,
    geom: &CrGeom,
    language: typograph::Lang,
    measure: CrLayoutMeasure<'_>,
) -> crate::bookpage::BookLayout {
    let CrLayoutMeasure { sizes, widths, ts } = measure;
    let mut metrics = geom.metrics();
    metrics.language = Some(language);
    let mut m = CrMeasure { ts: ts.clone(), widths, sizes, body: geom.body };
    if metrics.justify {
        crate::bookpage::paginate(text, spans, blocks, &metrics, &mut m, &mut crate::hyphen::DictHyphenator)
    } else {
        // S7: below the justification floor the block sets ragged-right,
        // UNHYPHENATED — the honest-fallback oracle.
        crate::bookpage::paginate(text, spans, blocks, &metrics, &mut m, &mut crate::bookpage::NoHyphen)
    }
}

/// An in-progress page gesture: mousedown ARMED a flip (or nothing, mid-page);
/// a drag past the threshold converts to selection — click-only,
/// drag-transparent flip zones (S1).
pub(super) struct CrDrag {
    pub(super) start: Point<Pixels>,
    pub(super) zone: i8,
    pub(super) selecting: bool,
    pub(super) anchor: Option<Range<usize>>,
    /// D1 — this press resolved an open note (the mousedown committed it). A
    /// click that did so is CONSUMED: on mouseup it must not ALSO flip the
    /// page (the one place C4's commit-AND-act becomes commit-only, because
    /// the "act" would be a page turn the reader never asked for). A drag that
    /// grows out of it still selects new words; only the in-place click is
    /// swallowed.
    pub(super) resolved_input: bool,
}

/// One shaped, positioned paint op of the current page (page-local coords —
/// margins already added). Shaped in prepaint, never in paint (the
/// 2026-06-12 law); `ShapedLine` is an Arc, so the per-page cache clones
/// cheaply into each frame's prepaint state.
#[derive(Clone)]
pub(super) enum CrOp {
    Ink { x: f32, y: f32, line_h: f32, shaped: Box<gpui::ShapedLine> },
    Wash { x: f32, y: f32, w: f32, h: f32 },
    Underline { x: f32, y: f32, w: f32 },
    Strike { x: f32, y: f32, w: f32 },
    Rule { x: f32, y: f32, w: f32, alpha: f32 },
    Image { x: f32, y: f32, w: f32, h: f32, src: String },
}

/// The current page, shaped once per (page, layout generation).
pub(super) struct CrShapedPage {
    pub(super) page: usize,
    pub(super) layout_gen: u64,
    pub(super) ops: Vec<CrOp>,
}

/// The reading room's whole state (spec 05 §1), computed BEFORE `cold_read`
/// is set — no bookless-desk frame exists (S17).
pub(super) struct ColdRead {
    pub(super) source: ColdReadSource,
    /// The entry snapshot: the manuscript slice triple (F1) — the book's
    /// ONLY text. Never re-read from the live document (spec §2.6).
    pub(super) text: String,
    pub(super) spans: SpanSet,
    pub(super) blocks: BlockMap,
    /// Config override first, automatic detection otherwise — the same
    /// document-language oracle used by the typing typograph.
    pub(super) language: typograph::Lang,
    /// A Past read keeps the checkpoint's FULL state for its Restore chip
    /// (the slice above is only what the book paints).
    pub(super) restore_state: Option<(String, SpanSet, BlockMap)>,
    pub(super) book: crate::bookpage::BookLayout,
    pub(super) geom: CrGeom,
    /// Desk size the layout was computed for (resize detection, S9).
    pub(super) laid_for: (f32, f32),
    /// The emergency type step is engaged (S9 hysteresis: <12 in, ≥13 out).
    pub(super) small: bool,
    pub(super) page: usize,
    /// Manuscript word count at entry (regions 5/7 — one accounting).
    pub(super) words: usize,
    /// Newest writer-named checkpoint at entry (Time 3), banner data.
    pub(super) station: Option<String>,
    /// Slice char ranges of footnote refs, in slice order — the superscript
    /// numbering (regions 11).
    pub(super) fn_refs: Vec<Range<usize>>,
    /// Natural image sizes resolved once at entry (regions 12 determinism).
    pub(super) image_sizes: HashMap<String, (f32, f32)>,
    /// Manuscript-space (slice) char range, word-snapped (F9).
    pub(super) selection: Option<Range<usize>>,
    pub(super) input: Option<Entity<TextField>>,
    /// The raise-time range — what filing uses even if the selection is
    /// gone by commit time (N1).
    pub(super) input_range: Option<Range<usize>>,
    /// Page-local (x, y) of the input card.
    pub(super) input_at: Option<(f32, f32)>,
    /// The banner refusal pulse: INSTANT onset, ~900ms decay (S4).
    pub(super) pulse: Option<Instant>,
    /// The incoming page's fade origin; `None` = at rest (instant swap).
    pub(super) flip_at: Option<Instant>,
    pub(super) last_flip: Option<Instant>,
    pub(super) drag: Option<CrDrag>,
    /// Hover flip zone (−1/0/+1), edge dead zones already resolved.
    pub(super) hover_zone: i8,
    /// Session reactions in FILING order (the recede priority — S6); the
    /// lane displays them in DOCUMENT order.
    pub(super) reactions: Vec<u64>,
    /// The anchor-link receipt: flashed word range + onset (S19).
    pub(super) flash: Option<(Range<usize>, Instant)>,
    pub(super) shaped: Option<CrShapedPage>,
    /// Bumped by every re-pagination; keys the shaped-page cache.
    pub(super) layout_gen: u64,
    pub(super) widths: HashMap<CrWidthKey, f32>,
    /// The shaper handle, kept so resize-settle re-pagination can shape
    /// outside a draw pass.
    pub(super) ts: std::sync::Arc<gpui::WindowTextSystem>,
    pub(super) focus_handle: FocusHandle,
    /// The last resize seen by the probe; the settle watcher re-evaluates
    /// the type step once this is CR_RESIZE_SETTLE_MS old (S9).
    pub(super) resized_at: Option<Instant>,
    /// The paper-noise tile (assets/paper-noise-256.png), decoded once.
    pub(super) paper: Option<Arc<gpui::Image>>,
}

impl ColdRead {
    pub(super) fn live(&self) -> bool {
        matches!(self.source, ColdReadSource::Live)
    }

    pub(super) fn pulse_alpha(&self) -> f32 {
        self.pulse.map_or(0., |t| {
            let e = t.elapsed().as_millis() as f32 / STRIP_PULSE_MS as f32;
            (0.33 * (1. - e)).clamp(0., 0.33)
        })
    }

    /// Slice a slice-space char range out of the snapshot (F5: copy slices
    /// the SOURCE, never the painted fragments).
    pub(super) fn slice_text(&self, range: &Range<usize>) -> String {
        self.text
            .chars()
            .skip(range.start)
            .take(range.end.saturating_sub(range.start))
            .collect()
    }

    /// Page-local word boxes of a char range on the current page, merged
    /// into per-line continuous runs (S14: extend a selected fragment's box
    /// across its following gap when the next is selected too).
    pub(super) fn range_boxes(&self, range: &Range<usize>) -> Vec<(f32, f32, f32, f32)> {
        let mut out = Vec::new();
        let Some(page) = self.book.pages.get(self.page) else {
            return out;
        };
        let g = &self.geom;
        for item in &page.items {
            let crate::bookpage::PageItem::Line(line) = item else {
                continue;
            };
            let mut run: Option<(f32, f32)> = None;
            for (i, frag) in line.frags.iter().enumerate() {
                let hit = frag.token.start < range.end && range.start < frag.token.end;
                if hit {
                    let x0 = frag.x;
                    let mut x1 = frag.x + frag.width;
                    // Extend across the following gap when the next frag is
                    // selected too (one continuous run per line).
                    if let Some(next) = line.frags.get(i + 1)
                        && next.token.start < range.end
                        && range.start < next.token.end
                    {
                        x1 = next.x;
                    }
                    run = Some(match run {
                        Some((a, _)) => (a, x1),
                        None => (x0, x1),
                    });
                } else if let Some((a, b)) = run.take() {
                    out.push((g.side + a, g.top + line.y, b - a, line.height));
                }
            }
            if let Some((a, b)) = run.take() {
                out.push((g.side + a, g.top + line.y, b - a, line.height));
            }
        }
        out
    }

    /// The whitespace-delimited token under (or nearest on the line of) a
    /// page-local point — the selection unit (F9).
    pub(super) fn hit_token(&self, local: Point<Pixels>) -> Option<Range<usize>> {
        let page = self.book.pages.get(self.page)?;
        let g = &self.geom;
        let (x, y) = (f32::from(local.x) - g.side, f32::from(local.y) - g.top);
        let mut best: Option<(f32, Range<usize>)> = None;
        for item in &page.items {
            let crate::bookpage::PageItem::Line(line) = item else {
                continue; // image boxes and captions carry no ranges (N10)
            };
            if y < line.y || y >= line.y + line.height {
                continue;
            }
            for frag in &line.frags {
                let dx = if x < frag.x {
                    frag.x - x
                } else if x > frag.x + frag.width {
                    x - (frag.x + frag.width)
                } else {
                    0.
                };
                if best.as_ref().is_none_or(|(d, _)| dx < *d) {
                    best = Some((dx, frag.token.clone()));
                }
            }
        }
        best.map(|(_, t)| t)
    }
}

/// Grapheme-safe quote for a lane card (N9): ≤42 graphemes, newlines
/// flattened to spaces, U+2026 when truncated, typographic quotes around.
pub(super) fn cr_quote(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if strop_core::lines::is_break(c) { ' ' } else { c })
        .collect();
    let mut cut = flat.len();
    for (n, (i, _)) in flat.grapheme_indices(true).enumerate() {
        if n == CR_QUOTE_GRAPHEMES {
            cut = i;
            break;
        }
    }
    if cut < flat.len() {
        format!("\u{201c}{}\u{2026}\u{201d}", &flat[..cut])
    } else {
        format!("\u{201c}{flat}\u{201d}")
    }
}

impl Editor {
    /// `Read it cold` (ctrl-shift-l): enter the reading room; inside it, the
    /// same chord is the toggle-exit (Time 9 — the strip/palette precedent).
    pub(crate) fn read_it_cold(
        &mut self,
        _: &ReadItCold,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cold_read.is_some() {
            self.exit_cold_read(window, cx);
        } else {
            self.enter_cold_read_live(window, cx);
        }
    }

    /// Entry, Live (spec §4.6). Order is LAW (Time 8): composer → save →
    /// guard → checkpoint → snapshot → paginate → set state → focus.
    pub(super) fn enter_cold_read_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // F8: entry's first act — the open composer resolves (the universal
        // blur law commits the draft), and entry ends with CardFocus::Idle.
        self.finish_composing(window, cx);
        let _ = self.save_now();
        // Time 1: the canvas showing the PAST guards the Live verb with the
        // pulse; a strip open AT NOW closes and entry proceeds.
        if self.strip.is_parked() {
            self.pulse_strip(cx);
            return;
        }
        if self.history_view.is_some() {
            // The panel preview: same refusal; the panel has no pulse home —
            // papercut-tier (the panel is the legacy surface).
            return;
        }
        if self.strip.open {
            self.close_strip(cx);
        }
        // The entry surfaces close (spec §4.6); suppression handles the rest.
        if self.omni.input.is_some() {
            self.close_palette(window, cx);
        }
        self.editor_menu_open = false;
        self.flanks.risen = false; // the reading room suppresses the flanks; reset on exit
        // L3: entry quietly checkpoints — fingerprint-guarded, reflex tier.
        // (On a legacy file mid-backfill the store defers silently —
        // accepted and named, regions 13.) An unborn import skips it too:
        // reading is not a mutation, the seal would snapshot an unseeded
        // (empty) store, and lazy birth forbids creating a record before
        // the first edit — the .md itself still holds this exact state.
        if self.saving.pending_birth.is_none()
            && let Some(store) = &self.store
        {
            store.add_checkpoint_if_changed("Cold read", false);
        }
        self.dirty_since_checkpoint = false;
        // The snapshot: the ONE slice both books consume (F1).
        let (text, spans, blocks) = self.doc.manuscript_slice();
        let words = self.manuscript_word_count();
        // Over the ritual threshold the read opens at the chapter under
        // the caret — the caret survives quit (files::record_caret), so
        // after a rest it still marks the last-worked chapter. A caret
        // outside the manuscript claims no chapter; Home remains the
        // one-key return to the ceremonial top.
        let entry_char = if words > CR_RITUAL_MAX_WORDS {
            let ch = self
                .doc
                .rope()
                .byte_to_char(self.cursor_offset().min(self.doc.len_bytes()));
            (self.doc.region_of_char(ch) == strop_core::document::Region::Manuscript)
                .then(|| {
                    crate::bookpage::chapter_start(
                        &text,
                        &blocks,
                        ch.saturating_sub(self.doc.manuscript_base_char()),
                    )
                })
                .flatten()
        } else {
            None
        };
        self.enter_cold_read(
            ColdReadSource::Live,
            text,
            spans,
            blocks,
            words,
            None,
            entry_char,
            window,
            cx,
        );
    }

    /// Entry, Past ("read this version", spec §4.7): the parked banner's
    /// `Read` verb, checkpoint identity by INDEX (regions 1). Runs NO
    /// entry-checkpoint sequence — a Past read starts from a checkpoint by
    /// construction.
    pub(super) fn enter_cold_read_past(&mut self, cp_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        let cps = store.checkpoints();
        let Some(cp) = cps.get(cp_index) else { return };
        let Some((text, spans, blocks)) = store.checkpoint_state(cp) else {
            return; // never state_at (regions 1)
        };
        let (name, created_unix) = (cp.name.clone(), cp.created_unix);
        self.finish_composing(window, cx);
        // The state's OWN boundary scopes both the slice and the count
        // (regions 5; the words_at precedent).
        let rope = ropey::Rope::from_str(&text);
        let words = count_words(
            rope.slice(strop_core::document::manuscript_range_of(&rope, &blocks)).chunks(),
        );
        let (stext, sspans, sblocks) =
            strop_core::document::manuscript_slice_of(&rope, &spans, &blocks);
        self.enter_cold_read(
            ColdReadSource::Past { name, created_unix },
            stext,
            sspans,
            sblocks,
            words,
            Some((text, spans, blocks)),
            None, // a Past read always starts from the top
            window,
            cx,
        );
    }

    /// The shared tail of both entrances: paginate the snapshot, THEN set
    /// the state (S17 atomicity — no bookless-desk frame). Page 1 unless
    /// `entry_char` names the current chapter's opening (the 2026-07-10
    /// amendment; research-page §4.6's "the performance starts from the
    /// top" holds under the ritual threshold and for every Past read).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn enter_cold_read(
        &mut self,
        source: ColdReadSource,
        text: String,
        spans: SpanSet,
        blocks: BlockMap,
        words: usize,
        restore_state: Option<(String, SpanSet, BlockMap)>,
        entry_char: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = matches!(source, ColdReadSource::Live);
        // Banner station: the newest checkpoint the WRITER named, walked
        // newest→oldest; every automatic skipped by the one manual rule
        // (Time 3) — and the ctrl-alt-s default "Checkpoint N" too: it is
        // manual by flag but not her words, and the strip's own display
        // law blanks exactly that prefix (L14 outranks the flag). The
        // Past banner leads with its own name instead.
        let station = if live {
            self.store.as_ref().and_then(|s| {
                s.checkpoints()
                    .iter()
                    .filter(|c| c.manual && !c.name.starts_with("Checkpoint "))
                    .max_by_key(|c| c.created_unix)
                    .map(|c| c.name.clone())
            })
        } else {
            None
        };
        // Natural image sizes, resolved once — same input, same pagination,
        // every time (regions 12).
        let scale_f = window.scale_factor();
        let mut image_sizes: HashMap<String, (f32, f32)> = HashMap::new();
        for k in blocks.kinds() {
            if let BlockKind::Image { src, .. } = k
                && let Some(handle) = self.image_assets.get(src)
                && let Some(render) = handle.clone().use_render_image(window, cx)
            {
                let d = render.size(0);
                image_sizes.insert(
                    src.clone(),
                    (d.width.0 as f32 / scale_f, d.height.0 as f32 / scale_f),
                );
            }
        }
        // Footnote refs in slice order — the superscript numbering source
        // (regions 11).
        let slice_len = text.chars().count();
        let mut fn_refs: Vec<Range<usize>> = spans
            .spans()
            .iter()
            .filter(|s| matches!(s.attr, InlineAttr::FootnoteRef(_)))
            .map(|s| s.range.start.min(slice_len)..s.range.end.min(slice_len))
            .collect();
        fn_refs.sort_by_key(|r| r.start);
        // Geometry from the window as it stands; the desk probe corrects a
        // CSD-inset estimate on the first frame (S9's resize path).
        let scale = self.config.font_size.map_or(1., |s| (s / 20.).clamp(0.6, 2.));
        let desk_w = f32::from(window.viewport_size().width);
        let desk_h = (f32::from(window.viewport_size().height) - BAR_HEIGHT - CR_BANNER_H).max(1.);
        let normal = cr_geom(desk_w, desk_h, scale, false, live);
        let small = normal.lines < 12;
        let geom = if small { cr_geom(desk_w, desk_h, scale, true, live) } else { normal };
        let ts = window.text_system().clone();
        let mut widths = HashMap::new();
        let language = match self.config.language {
            Language::Ru => typograph::Lang::Ru,
            Language::En => typograph::Lang::En,
            Language::Auto => typograph::detect_lang(text.chars()),
        };
        let book = cr_layout(
            &text, &spans, &blocks, &geom, language,
            CrLayoutMeasure { sizes: &image_sizes, widths: &mut widths, ts: &ts },
        );
        let page = entry_char.map_or(0, |c| book.page_of_char(c));
        let paper = crate::paths::asset_file("paper-noise-256.png").and_then(|p| {
            std::fs::read(&p)
                .ok()
                .map(|bytes| Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes)))
        });
        let cr = ColdRead {
            source,
            text,
            spans,
            blocks,
            language,
            restore_state,
            book,
            geom,
            laid_for: (desk_w, desk_h),
            small,
            page,
            words,
            station,
            fn_refs,
            image_sizes,
            selection: None,
            input: None,
            input_range: None,
            input_at: None,
            pulse: None,
            flip_at: None,
            last_flip: None,
            drag: None,
            hover_zone: 0,
            reactions: Vec::new(),
            flash: None,
            shaped: None,
            layout_gen: 0,
            widths,
            ts,
            focus_handle: cx.focus_handle(),
            resized_at: None,
            paper,
        };
        window.focus(&cr.focus_handle, cx);
        self.cold_read = Some(cr);
        self.focus = CardFocus::Idle; // F8
        // The S9 settle watcher: re-evaluates the type step at resize-end;
        // exits with the takeover.
        self.cr_watch_settle(cx);
        cx.notify();
    }

    /// Exit (Esc / toggle-exit): drop the takeover; every suppressed surface
    /// restores by predicate; caret and scroll were never touched. A Past
    /// read returns to the untouched parked frame (Time 7).
    pub(super) fn exit_cold_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cold_read.is_none() {
            return;
        }
        // Leaving the room is a writer gesture (LAW 2 / C4): an open note is
        // committed, not dropped. Mirrors `cr_escape_impl`'s input-open check —
        // Esc discards the note, but every OTHER exit (the doorknob toggle,
        // ctrl-shift-l, ReadItCold) files its non-empty trimmed text first.
        if self.cold_read.as_ref().is_some_and(|cr| cr.input.is_some()) {
            self.cr_commit_input_inner(cx);
        }
        self.cold_read = None;
        *self.cr_page_bounds.borrow_mut() = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
        // F7: exit joins scroll/door/new-pass as the flush trigger — AFTER
        // the surfaces are restored above, so cards land visibly with their
        // one enter fade.
        self.flush_deferred_pass(cx);
    }

    /// F4 belt 2: the handler-side guard — `cold_read` outranks
    /// `is_parked`/`history_view` at every sink (Time 13).
    pub(super) fn cr_guard(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cold_read.is_some() {
            self.pulse_cold_read(cx);
            return true;
        }
        false
    }

    /// The one refusal (F4 belt 1's target): pulse the banner's bold word —
    /// warm seltint, INSTANT onset, ~900ms decay (S4; the <100ms feedback
    /// law overrules the mock's 180ms ramp — named divergence).
    pub(super) fn cr_refuse(&mut self, _: &CrRefuse, _: &mut Window, cx: &mut Context<Self>) {
        self.pulse_cold_read(cx);
    }

    pub(super) fn cr_noop(&mut self, _: &CrNoop, _: &mut Window, cx: &mut Context<Self>) {
        // up/down inside the read: inert, without a pulse (Scopes 1). While a
        // note is open the field owns them (D1) — `cr_field_owns_keys`
        // propagates so up/down reach the field (the multiline composer binds
        // them at a deeper context, so this is belt), else the no-op stands.
        self.cr_field_owns_keys(cx);
    }

    pub(super) fn pulse_cold_read(&mut self, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        cr.pulse = Some(Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            for _ in 0..STRIP_PULSE_FRAMES {
                cx.background_executor()
                    .timer(Duration::from_millis(STRIP_PULSE_MS / STRIP_PULSE_FRAMES))
                    .await;
                let cont = this.update(cx, |editor: &mut Editor, cx| {
                    let done = editor
                        .cold_read
                        .as_ref()
                        .and_then(|cr| cr.pulse)
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(STRIP_PULSE_MS));
                    if done && let Some(cr) = editor.cold_read.as_mut() {
                        cr.pulse = None;
                    }
                    cx.notify();
                    done
                });
                if !matches!(cont, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// A short notify loop while a pure-function-of-Instant visual decays
    /// (flip fade, anchor flash) — the pulse_strip idiom.
    pub(super) fn cr_animate(&self, ms: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let frames = (ms / 30).max(1);
            for _ in 0..=frames {
                cx.background_executor().timer(Duration::from_millis(30)).await;
                let live = this.update(cx, |editor: &mut Editor, cx| {
                    cx.notify();
                    editor.cold_read.is_some()
                });
                if !matches!(live, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    // -- Flips ---------------------------------------------------------------

    pub(super) fn cr_flip_to(&mut self, target: usize, cx: &mut Context<Self>) {
        let reduce = self.config.reduce_motion;
        let Some(cr) = self.cold_read.as_mut() else { return };
        let last = cr.book.pages.len().saturating_sub(1);
        let target = target.min(last);
        if target == cr.page {
            return;
        }
        cr.page = target;
        cr.selection = None; // collapses on flip (spec §5.1)
        cr.hover_zone = 0;
        // S5: only a flip from rest fades (≤120ms, incoming page only);
        // reduce_motion → strictly instant (S12).
        let from_rest = cr
            .last_flip
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(CR_FLIP_REST_MS));
        cr.last_flip = Some(Instant::now());
        cr.flip_at = (!reduce && from_rest).then(Instant::now);
        if cr.flip_at.is_some() {
            self.cr_animate(CR_FLIP_FADE_MS + 40, cx);
        }
        cx.notify();
    }

    pub(super) fn cr_mid_drag(&self) -> bool {
        // Flip keys are ignored while the mouse is captured mid-drag (N4).
        self.cold_read
            .as_ref()
            .is_some_and(|cr| cr.drag.as_ref().is_some_and(|d| d.selecting))
    }

    /// D1 — the open note owns ALL keys, structurally. An ambient cold-read
    /// navigation binding (space, and any flip chord a future round adds)
    /// that still fires while the reaction input is open hands the keystroke
    /// BACK: `cx.propagate()` lets the char fall through to the focused
    /// field's text input (`space` becomes a typed space, never a page flip),
    /// and non-text chords simply die at the field. Every ambient nav handler
    /// calls this FIRST, so the comment at the takeover's `on_key_down` ("the
    /// open reaction input owns its keystrokes") is now true for the NEXT
    /// binding too, not just today's two keys (spec §4 D1, Raskin's structural
    /// reading).
    pub(super) fn cr_field_owns_keys(&self, cx: &mut Context<Self>) -> bool {
        if self.cold_read.as_ref().is_some_and(|cr| cr.input.is_some()) {
            cx.propagate();
            true
        } else {
            false
        }
    }

    pub(super) fn cr_next_page(&mut self, _: &CrNextPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_field_owns_keys(cx) || self.cr_mid_drag() {
            return;
        }
        self.cr_commit_input(window, cx); // a flip files first (N1)
        let Some(cr) = self.cold_read.as_ref() else { return };
        if cr.page + 1 < cr.book.pages.len() {
            self.cr_flip_to(cr.page + 1, cx);
        }
    }

    pub(super) fn cr_prev_page(&mut self, _: &CrPrevPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_field_owns_keys(cx) || self.cr_mid_drag() {
            return;
        }
        self.cr_commit_input(window, cx);
        let Some(cr) = self.cold_read.as_ref() else { return };
        if cr.page > 0 {
            self.cr_flip_to(cr.page - 1, cx);
        }
    }

    pub(super) fn cr_first_page(&mut self, _: &CrFirstPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_field_owns_keys(cx) || self.cr_mid_drag() {
            return;
        }
        self.cr_commit_input(window, cx);
        self.cr_flip_to(0, cx);
    }

    pub(super) fn cr_last_page(&mut self, _: &CrLastPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_field_owns_keys(cx) || self.cr_mid_drag() {
            return;
        }
        self.cr_commit_input(window, cx);
        let Some(cr) = self.cold_read.as_ref() else { return };
        self.cr_flip_to(cr.book.pages.len().saturating_sub(1), cx);
    }

    // -- Esc & copy ------------------------------------------------------------

    /// Two-level Esc (I3): the reaction input closes first (Esc is the only
    /// DISCARD — N1), then the desk.
    pub(super) fn cr_escape(&mut self, _: &CrEscape, window: &mut Window, cx: &mut Context<Self>) {
        self.cr_escape_impl(window, cx);
    }

    pub(super) fn cr_escape_impl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        if cr.input.is_some() {
            self.cr_discard_input(window, cx);
            return;
        }
        self.exit_cold_read(window, cx);
    }

    /// F5: ctrl-c / ctrl-insert slice the SOURCE snapshot by the selection's
    /// manuscript char range — never the painted fragments (which carry no
    /// spaces and invented hyphens). Empty selection: silent no-op.
    pub(super) fn cr_copy(&mut self, _: &CrCopy, _: &mut Window, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_ref() else { return };
        let Some(sel) = cr.selection.clone() else { return };
        if sel.is_empty() {
            return;
        }
        let text = cr.slice_text(&sel);
        // Headless-rig transport shim (the paste read-sites' counterpart):
        // no-op outside STROP_SMOKE runs.
        crate::smoke::mirror_clipboard(&text);
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        cx.write_to_primary(ClipboardItem::new_string(text));
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let _ = text;
    }

    /// F5's PRIMARY parity (the publish_primary contract): a finished page
    /// selection is published; auto_copy_selection mirrors to the clipboard.
    pub(super) fn cr_publish_primary(&self, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_ref() else { return };
        let Some(sel) = cr.selection.clone() else { return };
        if sel.is_empty() {
            return;
        }
        let text = cr.slice_text(&sel);
        if self.config.auto_copy_selection {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        cx.write_to_primary(ClipboardItem::new_string(text));
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let _ = text;
    }

    // -- Page mouse model (S1) --------------------------------------------------

    pub(super) fn cr_zone_at(cr: &ColdRead, local: Point<Pixels>) -> i8 {
        let x = f32::from(local.x);
        if x < cr.geom.page_w * CR_FLIP_ZONE {
            -1
        } else if x > cr.geom.page_w * (1. - CR_FLIP_ZONE) {
            1
        } else {
            0
        }
    }

    /// The hover zone with the edge dead zones resolved: page 1's left and
    /// the last page's right show no affordance (research-page §4.5 — the
    /// control disappearing IS the "you are at the edge" message).
    pub(super) fn cr_live_zone(cr: &ColdRead, local: Point<Pixels>) -> i8 {
        match Self::cr_zone_at(cr, local) {
            -1 if cr.page > 0 => -1,
            1 if cr.page + 1 < cr.book.pages.len() => 1,
            _ => 0,
        }
    }

    pub(super) fn cr_page_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = *self.cr_page_bounds.borrow() else { return };
        // A page mousedown is a blur of the open input: file-or-close first
        // (N1), then act. If a note WAS open, this click resolved it — mark the
        // drag so the mouseup swallows the flip (D1 commit-only carve-out).
        let resolved_input = self.cold_read.as_ref().is_some_and(|cr| cr.input.is_some());
        self.cr_commit_input(window, cx);
        let Some(cr) = self.cold_read.as_mut() else { return };
        let handle = cr.focus_handle.clone();
        let local = point(ev.position.x - bounds.origin.x, ev.position.y - bounds.origin.y);
        let zone = Self::cr_zone_at(cr, local);
        let anchor = cr.hit_token(local);
        cr.drag = Some(CrDrag { start: local, zone, selecting: false, anchor, resolved_input });
        window.focus(&handle, cx);
    }

    pub(super) fn cr_page_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = *self.cr_page_bounds.borrow() else { return };
        let Some(cr) = self.cold_read.as_mut() else { return };
        let local = point(ev.position.x - bounds.origin.x, ev.position.y - bounds.origin.y);
        if ev.pressed_button == Some(MouseButton::Left)
            && let Some(drag) = cr.drag.as_mut()
        {
            if !drag.selecting {
                let moved = (f32::from(local.x - drag.start.x)).abs()
                    + (f32::from(local.y - drag.start.y)).abs();
                if moved > CR_DRAG_PX {
                    drag.selecting = true; // S1: drag converts to selection
                }
            }
            if drag.selecting {
                let anchor = drag.anchor.clone();
                let cur = cr.hit_token(local);
                let sel = match (anchor, cur) {
                    (Some(a), Some(c)) => {
                        Some(a.start.min(c.start)..a.end.max(c.end))
                    }
                    (Some(a), None) => Some(a),
                    (None, Some(c)) => {
                        // The drag started off-text: adopt the first token.
                        if let Some(d) = cr.drag.as_mut() {
                            d.anchor = Some(c.clone());
                        }
                        Some(c)
                    }
                    (None, None) => None,
                };
                if sel != cr.selection {
                    cr.selection = sel;
                    cx.notify();
                }
            }
            return;
        }
        // Plain hover: the flip-zone shading (P9 — the zone works without
        // the mouse; hover only announces it).
        let zone = if bounds.contains(&ev.position) { Self::cr_live_zone(cr, local) } else { 0 };
        if zone != cr.hover_zone {
            cr.hover_zone = zone;
            cx.notify();
        }
    }

    pub(super) fn cr_page_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = *self.cr_page_bounds.borrow() else { return };
        let Some(cr) = self.cold_read.as_mut() else { return };
        let Some(drag) = cr.drag.take() else { return };
        let local = point(ev.position.x - bounds.origin.x, ev.position.y - bounds.origin.y);
        if drag.selecting {
            if cr.selection.as_ref().is_some_and(|s| !s.is_empty()) {
                self.cr_publish_primary(cx);
                self.cr_raise_input(window, cx);
            }
            cx.notify();
            return;
        }
        // D1 — a click that resolved an open note is CONSUMED: the mousedown
        // already committed it, and this in-place click must not also turn the
        // page (the reader was closing the note, not asking for the next
        // spread). A drag off the press still selects; only the bare click is
        // swallowed here.
        if drag.resolved_input {
            cx.notify();
            return;
        }
        // A click in place: the armed flip fires (edges are dead zones —
        // click eaten, the folio corroborates); mid-page, nothing (no caret
        // exists; a stale selection collapses).
        let _ = local;
        match drag.zone {
            -1 if cr.page > 0 => {
                let p = cr.page - 1;
                self.cr_flip_to(p, cx);
            }
            1 if cr.page + 1 < cr.book.pages.len() => {
                let p = cr.page + 1;
                self.cr_flip_to(p, cx);
            }
            -1 | 1 => {}
            _ => {
                if cr.selection.take().is_some() {
                    cx.notify();
                }
            }
        }
        let _ = window;
    }

    // -- The reaction input (spec §5.2; L20) -------------------------------------

    /// Raise the amber-bordered floating card under the selection. Past
    /// never raises — you annotate the present only (Scopes 6).
    pub(super) fn cr_raise_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        if !cr.live() {
            return;
        }
        let Some(sel) = cr.selection.clone() else { return };
        let boxes = cr.range_boxes(&sel);
        let anchor = boxes
            .last()
            .copied()
            .unwrap_or((cr.geom.side, cr.geom.top, 120., cr.geom.line_h));
        // S15: below the selection; ABOVE when the space below is tight;
        // clamped; never covering the words it quotes.
        let below_y = anchor.1 + anchor.3 + 8.;
        let space_below = cr.geom.page_h + cr.geom.gutter - below_y;
        let y = if space_below < CR_INPUT_H + 8. {
            (anchor.1 - 8. - CR_INPUT_H).max(0.)
        } else {
            below_y
        };
        let max_x = cr.geom.page_w
            + if cr.geom.lane { CR_LANE_GAP + CR_LANE_W } else { 0. }
            - CR_INPUT_W;
        let x = anchor.0.clamp(0., max_x.max(0.));
        // D3 — one pencil: the reaction input is the margin composer's
        // multiline field (NoteComposer context), so Enter files and
        // Shift/Ctrl+Enter add a line break, one grammar for "writing a note
        // to the text". The Commit/Cancel subscription below is unchanged —
        // FieldCommit still emits Commit, FieldCancel still emits Cancel.
        let input = cx.new(|cx| TextField::multiline(cx, String::new()));
        let handle = input.read(cx).focus_handle.clone();
        // subscribe_IN: both exits must hand keyboard focus back to the DESK
        // (report 2). The field's Commit/Cancel remove it from the tree; if
        // focus stays on the dead handle, every later keystroke — the second
        // Esc included — dispatches into a void outside the ColdRead context,
        // and the room can never be left by keyboard.
        cx.subscribe_in(
            &input,
            window,
            move |editor, _, ev: &TextFieldEvent, window, cx| match ev {
                TextFieldEvent::Commit(text) => {
                    let t = text.trim().to_owned();
                    if t.is_empty() {
                        return; // Enter on empty = no-op (Scopes 5)
                    }
                    editor.cr_file_reaction(t, cx);
                    if let Some(cr) = editor.cold_read.as_ref() {
                        let handle = cr.focus_handle.clone();
                        window.focus(&handle, cx);
                    }
                }
                TextFieldEvent::Cancel => {
                    // Esc: the ONLY discard (N1) — close + collapse + refocus
                    // the desk (one exit, cr_escape_impl's own path).
                    editor.cr_discard_input(window, cx);
                }
            },
        )
        .detach();
        // The commit-on-blur law (N1): a focus loss files non-empty trimmed
        // text exactly as Enter would — but only a WRITER'S gesture is a real
        // departure. LAW 2 (spec D2): a keyboard-layout / input-source switch
        // fires a transient focus-out+focus-in on the same field; defer the
        // commit ~100 ms and cancel it if focus has returned, and an app
        // deactivation (alt-tab mid-note) never commits. Kept local and
        // minimal at this ONE call site — assembly unifies this into the
        // shared TextField machinery (the margin composer / rename / goal /
        // checkpoint fields all fire the same transient blur, and this is the
        // unification point). LAW 2.
        let this_input = input.clone();
        let grace_handle = handle.clone();
        let weak = cx.entity().downgrade();
        window
            .on_focus_out(&handle, cx, move |_, window, cx| {
                let this_input = this_input.clone();
                let grace_handle = grace_handle.clone();
                let weak = weak.clone();
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(CR_FIELD_GRACE_MS))
                            .await;
                        cx.update(|window, app| {
                            // Focus came back to THIS field (the layout switch's
                            // round-trip), or the app lost activation — no
                            // departure, the note stays open.
                            if grace_handle.is_focused(window) || !window.is_window_active() {
                                return;
                            }
                            let Some(editor) = weak.upgrade() else { return };
                            editor.update_checked(app, |editor, cx| {
                                if editor
                                    .cold_read
                                    .as_ref()
                                    .is_some_and(|cr| cr.input.as_ref() == Some(&this_input))
                                {
                                    editor.cr_commit_input_inner(cx);
                                }
                            });
                        })
                        .ok();
                    })
                    .detach();
            })
            .detach();
        window.focus(&handle, cx);
        let cr = self.cold_read.as_mut().expect("still reading");
        cr.input = Some(input);
        cr.input_range = Some(sel);
        cr.input_at = Some((x, y));
        cx.notify();
    }

    /// File-or-close the open input (blur, lane-card click, flip, resize —
    /// N1): non-empty trimmed text files exactly as Enter would;
    /// whitespace-only is a plain close.
    pub(super) fn cr_commit_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let refocus = self
            .cold_read
            .as_ref()
            .filter(|cr| cr.input.is_some())
            .map(|cr| cr.focus_handle.clone());
        self.cr_commit_input_inner(cx);
        if let Some(handle) = refocus {
            window.focus(&handle, cx);
        }
    }

    pub(super) fn cr_commit_input_inner(&mut self, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        let Some(input) = cr.input.take() else { return };
        let text = input.read(cx).content.trim().to_owned();
        if text.is_empty() {
            cr.input_range = None;
            cr.input_at = None;
            cr.selection = None;
            cx.notify();
            return;
        }
        self.cr_file_reaction(text, cx);
    }

    /// Esc inside the input: discard (N1's one discard path).
    pub(super) fn cr_discard_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        cr.input = None;
        cr.input_range = None;
        cr.input_at = None;
        cr.selection = None;
        let handle = cr.focus_handle.clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    /// A chip files immediately; chip + typed text combine as
    /// `"~ drags — {text}"` (N2, em-dash — L21's own exemplar).
    pub(super) fn cr_react_chip(&mut self, glyph: &str, cx: &mut Context<Self>) {
        let typed = self
            .cold_read
            .as_ref()
            .and_then(|cr| cr.input.as_ref())
            .map(|i| i.read(cx).content.trim().to_owned())
            .unwrap_or_default();
        let body = if typed.is_empty() {
            glyph.to_owned()
        } else {
            format!("{glyph} \u{2014} {typed}")
        };
        self.cr_file_reaction(body, cx);
    }

    /// Filing (spec §5.3): an ordinary writer note — `add_note(range +
    /// manuscript_base_char(), body, now)`; same undo, same re-anchoring,
    /// same margin afterlife. Bumps dirty + activity (N11); the book keys
    /// off the snapshot, so the revision bump is absorbed.
    pub(super) fn cr_file_reaction(&mut self, body: String, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_mut() else { return };
        if !cr.live() {
            return; // the input never raises in Past; belt anyway (Scopes 6)
        }
        let Some(range) = cr.input_range.clone().or_else(|| cr.selection.clone()) else {
            cr.input = None;
            cr.input_at = None;
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let base = self.doc.manuscript_base_char();
        let id = self.doc.add_note(base + range.start..base + range.end, body, now);
        let cr = self.cold_read.as_mut().expect("still reading");
        cr.reactions.push(id);
        cr.input = None;
        cr.input_range = None;
        cr.input_at = None;
        cr.selection = None;
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// A lane card's dismiss: the margin's own inverse (`set_note_status`
    /// Dismissed — Time 2), minus the exit-fade ghost (its surface is
    /// suppressed — the S11 transient rule; lane departures are instant,
    /// writer material, S6).
    pub(super) fn cr_dismiss_reaction(&mut self, id: u64, cx: &mut Context<Self>) {
        self.doc.set_note_status(id, NoteStatus::Dismissed);
        self.doc
            .journal_mut()
            .record_event(strop_core::journal::JournalEvent::CardClosed {
                t: strop_core::journal::now_ms(),
                id,
                resolved: false,
            });
        self.mark_dirty();
        self.bump_activity();
        cx.notify();
    }

    /// The anchor link (spec §5.4; S19): flip to the page containing
    /// `range.start` (fade rules apply; same-page click flashes only) +
    /// one 420ms word-box flash via the book's own paint.
    pub(super) fn cr_lane_click(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.cr_commit_input(window, cx); // a lane click files first (N1)
        let base = self.doc.manuscript_base_char();
        let note_range = self.doc.notes().notes().iter().find(|n| n.id == id).map(|n| n.range.clone());
        let Some(range) = note_range else { return };
        let Some(cr) = self.cold_read.as_mut() else { return };
        // Inverse rebase (regions 4): display = doc − base; out-of-range
        // drops the link.
        if range.start < base {
            return;
        }
        let slice = range.start - base..range.end.saturating_sub(base);
        // A clicked receded card is the one the writer wants whole: promote
        // it to newest in the recede priority (S6 click-expands).
        if let Some(pos) = cr.reactions.iter().position(|&r| r == id) {
            let moved = cr.reactions.remove(pos);
            cr.reactions.push(moved);
        }
        let target = cr.book.page_of_char(slice.start);
        cr.flash = Some((slice, Instant::now()));
        self.cr_animate(CR_FLASH_MS + 40, cx);
        self.cr_flip_to(target, cx); // no-op fade-wise when already there
        cx.notify();
    }

    // -- Resize (S9) -------------------------------------------------------------

    /// The desk probe (a capture_canvas prepaint): on a size change,
    /// re-break at the SAME metrics (snap) and resume at the page-top char.
    /// The type step defers to resize-end (the settle watcher below).
    pub(super) fn cr_resize_probe(&mut self, desk_w: f32, desk_h: f32) -> bool {
        let Some(cr) = self.cold_read.as_mut() else { return false };
        if (desk_w - cr.laid_for.0).abs() < 0.5 && (desk_h - cr.laid_for.1).abs() < 0.5 {
            return false;
        }
        let top_char = cr.book.page_top_char(cr.page);
        let live = cr.live();
        let geom = cr_geom(desk_w, desk_h, cr.geom.scale, cr.small, live);
        let ts = cr.ts.clone();
        let (text, spans, blocks) = (cr.text.clone(), cr.spans.clone(), cr.blocks.clone());
        let sizes = cr.image_sizes.clone();
        let book = cr_layout(
            &text, &spans, &blocks, &geom, cr.language,
            CrLayoutMeasure { sizes: &sizes, widths: &mut cr.widths, ts: &ts },
        );
        cr.page = book.page_of_char(top_char);
        cr.book = book;
        cr.geom = geom;
        cr.laid_for = (desk_w, desk_h);
        cr.layout_gen += 1;
        cr.shaped = None;
        // Motion yields to the writer's own movement: snap (S9), and the
        // one-shot transients die with their geometry.
        cr.flash = None;
        cr.flip_at = None;
        cr.selection = None; // collapses on resize (spec §5.1)
        cr.resized_at = Some(Instant::now());
        true
    }

    /// The settle watcher: while the takeover is up, re-evaluate the S9
    /// type step once a resize is CR_RESIZE_SETTLE_MS old (hysteresis:
    /// engage below 12 lines, release at ≥13) and file the input a resize
    /// left open (N1 — done here, outside the draw pass).
    pub(super) fn cr_watch_settle(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(CR_RESIZE_SETTLE_MS))
                    .await;
                let done = this.update(cx, |editor: &mut Editor, cx| {
                    let Some(cr) = editor.cold_read.as_mut() else {
                        return true; // the room closed; the watcher exits
                    };
                    let Some(at) = cr.resized_at else { return false };
                    if at.elapsed() < Duration::from_millis(CR_RESIZE_SETTLE_MS) {
                        return false;
                    }
                    cr.resized_at = None;
                    editor.cr_commit_input_inner(cx);
                    let Some(cr) = editor.cold_read.as_mut() else { return true };
                    let (dw, dh) = cr.laid_for;
                    let normal = cr_geom(dw, dh, cr.geom.scale, false, cr.live());
                    let want_small =
                        if cr.small { normal.lines < 13 } else { normal.lines < 12 };
                    if want_small != cr.small {
                        let top_char = cr.book.page_top_char(cr.page);
                        cr.small = want_small;
                        let geom = cr_geom(dw, dh, cr.geom.scale, want_small, cr.live());
                        let ts = cr.ts.clone();
                        let (text, spans, blocks) =
                            (cr.text.clone(), cr.spans.clone(), cr.blocks.clone());
                        let sizes = cr.image_sizes.clone();
                        let book = cr_layout(
                            &text, &spans, &blocks, &geom, cr.language,
                            CrLayoutMeasure { sizes: &sizes, widths: &mut cr.widths, ts: &ts },
                        );
                        cr.page = book.page_of_char(top_char);
                        cr.book = book;
                        cr.geom = geom;
                        cr.layout_gen += 1;
                        cr.shaped = None;
                        cx.notify();
                    }
                    false
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The reading room (impl 05 §4): the banner + the desk, mounted as a
    /// takeover overlay in the root render switch. The reaction input and
    /// the lane live INSIDE this subtree (F4 belt 3).
    pub(super) fn render_cold_read(&self, _window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let cr = self.cold_read.as_ref()?;
        let g = cr.geom;
        let entity = cx.entity();
        // Vertical placement: the computed gutter, or dead-centre when the
        // desk is taller than the capped page.
        let pad_top = ((g.desk_h - g.page_h) / 2.).max(g.gutter.min((g.desk_h - g.page_h).max(0.)));
        let cursor = match cr.hover_zone {
            0 => CursorStyle::Arrow,
            _ => CursorStyle::PointingHand,
        };
        let page = div()
            .relative()
            .flex_shrink_0()
            .w(px(g.page_w))
            .h(px(g.page_h))
            .bg(rgb(PAGE_PAPER))
            .cursor(cursor)
            // The mock's double shadow (spec §3.2): 2/4 + 12/30 of #1A1E26.
            .shadow(vec![
                BoxShadow::new(px(0.), px(2.), gpui::Rgba { r: 26. / 255., g: 30. / 255., b: 38. / 255., a: 0.14 }.into())
                    .blur_radius(px(4.)),
                BoxShadow::new(px(0.), px(12.), gpui::Rgba { r: 26. / 255., g: 30. / 255., b: 38. / 255., a: 0.16 }.into())
                    .blur_radius(px(30.)),
            ])
            .on_mouse_down(MouseButton::Left, cx.listener(Self::cr_page_mouse_down))
            .on_mouse_move(cx.listener(Self::cr_page_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::cr_page_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::cr_page_mouse_up))
            .child(BookElement { editor: entity })
            .map(|d| match self.render_cr_input(cr, cx) {
                Some(input) => d.child(input),
                None => d,
            });
        let group = div()
            .flex()
            .gap(px(CR_LANE_GAP))
            .child(page)
            .when(g.lane, |d| d.child(self.render_cr_lane(cr, cx)));
        Some(
            div()
                .absolute()
                .top(px(BAR_HEIGHT))
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .flex_col()
                .key_context("ColdRead")
                .track_focus(&cr.focus_handle)
                .occlude()
                .on_action(cx.listener(Self::cr_refuse))
                .on_action(cx.listener(Self::cr_noop))
                .on_action(cx.listener(Self::cr_copy))
                .on_action(cx.listener(Self::cr_escape))
                .on_action(cx.listener(Self::cr_next_page))
                .on_action(cx.listener(Self::cr_prev_page))
                .on_action(cx.listener(Self::cr_first_page))
                .on_action(cx.listener(Self::cr_last_page))
                // The typing pulse (Scopes 4): an UNBOUND keydown carrying a
                // key_char, without ctrl/platform, is a typing attempt.
                // Bound chords never reach key listeners; the open reaction
                // input owns its keystrokes (S4 — never re-pulse).
                .on_key_down(cx.listener(|editor, ev: &gpui::KeyDownEvent, _, cx| {
                    if editor.cold_read.as_ref().is_some_and(|cr| cr.input.is_some()) {
                        return;
                    }
                    let ks = &ev.keystroke;
                    // A named modifier pressed alone never carries a key_char
                    // from real hardware; gpui's simulated-IME path (the rig's
                    // dispatch_keystroke) fabricates one, so the names are
                    // excluded explicitly to keep Scopes 4 provable.
                    let modifier_key = matches!(
                        ks.key.as_str(),
                        "shift" | "control" | "alt" | "platform" | "function"
                    );
                    if ks.key_char.is_some()
                        && !ks.modifiers.control
                        && !ks.modifiers.platform
                        && !modifier_key
                    {
                        editor.pulse_cold_read(cx);
                    }
                }))
                // F6: the wheel is eaten twice — the root early-returns and
                // the takeover stops propagation.
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                // A desk click is not a document click; it also blurs the
                // input (commit-on-blur, N1) and collapses the selection.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        editor.cr_commit_input(window, cx);
                        if let Some(cr) = editor.cold_read.as_mut()
                            && cr.selection.take().is_some()
                        {
                            cx.notify();
                        }
                    }),
                )
                .child(self.render_cold_read_banner(cx))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .relative()
                        .bg(rgb(DESK_BG))
                        .overflow_hidden()
                        .child({
                            // The desk-size probe: geometry truth for the S9
                            // resize path (plain shared-cell + in-draw write,
                            // never a notify — the 2026-06-12 rule).
                            let entity = cx.entity();
                            capture_canvas(
                                move |bounds, window, cx| {
                                    let changed = entity.update_in_draw(cx, |editor| {
                                        editor.cr_resize_probe(
                                            f32::from(bounds.size.width),
                                            f32::from(bounds.size.height),
                                        )
                                    });
                                    if changed {
                                        window.request_animation_frame();
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                        })
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .justify_center()
                                .items_start()
                                .pt(px(pad_top))
                                .child(group),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The banner (L14/L15 — strings are LAW): a full-width row flush under
    /// the titlebar, drained wash, hairline below. Live:
    /// **Reading** · “Draft complete” · 4,120 words · Esc returns.
    /// History: **“Draft complete”** · Sun 6 Jul · 4,120 words [Restore] ·
    /// Esc returns. The bold segment is the pulse target (one idiom, two
    /// banners — Time 7).
    pub(super) fn render_cold_read_banner(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(cr) = self.cold_read.as_ref() else {
            return div().into_any_element();
        };
        let words = format!("{} words", format_thousands(cr.words));
        let pulse_a = cr.pulse_alpha();
        let bold = |label: String| {
            div()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(tint(0xC8A951, pulse_a))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT_COLOR))
                .child(label)
        };
        let banner = div()
            .h(px(CR_BANNER_H))
            .flex_shrink_0()
            .bg(rgb(STALE_BG))
            .border_b_1()
            .border_color(rgb(RULE_COLOR))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(9.))
            .font_family("PT Sans")
            .text_size(px(12.))
            .text_color(rgb(MUTED_COLOR))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        match &cr.source {
            ColdReadSource::Live => banner
                .child(bold("Read it cold".into()))
                .child(div().child(match &cr.station {
                    Some(s) => format!("\u{b7} \u{201c}{s}\u{201d} \u{b7} {words}"),
                    None => format!("\u{b7} {words}"),
                }))
                .child(div().text_color(rgb(0xB8B4A8)).child("\u{b7}"))
                .child(div().child("Esc returns"))
                .into_any_element(),
            ColdReadSource::Past { name, created_unix } => {
                // The date computes at render from a fresh now — never baked
                // (Time 12; the strip's date_label convention).
                let now_secs = strop_core::journal::now_ms() / 1000;
                let date = strip::date_label(*created_unix, now_secs);
                banner
                    .child(bold(format!("\u{201c}{name}\u{201d}")))
                    .child(div().child(format!("\u{b7} {date} \u{b7} {words}")))
                    .child(
                        div()
                            .id("cr-restore")
                            .occlude()
                            .px(px(12.))
                            .py(px(2.))
                            .rounded(px(11.))
                            .bg(rgb(TEXT_COLOR))
                            .text_color(rgb(BG_COLOR))
                            .text_size(px(11.5))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|d| d.bg(rgb(0x33322D)))
                            .child("Restore")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.cr_restore(cx);
                                }),
                            ),
                    )
                    .child(div().text_color(rgb(0xB8B4A8)).child("\u{b7}"))
                    .child(div().child("Esc returns"))
                    .into_any_element()
            }
        }
    }

    /// The Past book's Restore chip: routes through `restore_to_state`,
    /// which is taught to exit the takeover and unpark the strip (F3); the
    /// `is_parked`-style idempotency guard is the Past-source match.
    pub(super) fn cr_restore(&mut self, cx: &mut Context<Self>) {
        let Some(cr) = self.cold_read.as_ref() else { return };
        let ColdReadSource::Past { created_unix, .. } = &cr.source else {
            return;
        };
        let from_unix = *created_unix;
        let Some((text, spans, blocks)) = cr.restore_state.clone() else {
            return;
        };
        self.restore_to_state(text, spans, blocks, from_unix, cx);
    }

    /// The reading lane (spec §5.4): 230px right of the page, top-aligned
    /// with the text block (S20), this session's reactions as warm note
    /// cards in DOCUMENT order; overflow = the margin's own recede-in-place
    /// grammar, oldest-filed first (S6).
    pub(super) fn render_cr_lane(&self, cr: &ColdRead, cx: &mut Context<Self>) -> gpui::Div {
        let base = self.doc.manuscript_base_char();
        // The session's still-open reactions, with their CURRENT bodies.
        let mut cards: Vec<(u64, Range<usize>, String)> = Vec::new();
        for n in self.doc.notes().notes() {
            if n.status != NoteStatus::Open || !cr.reactions.contains(&n.id) {
                continue;
            }
            let slice = n.range.start.saturating_sub(base)..n.range.end.saturating_sub(base);
            cards.push((n.id, slice, n.body.clone()));
        }
        cards.sort_by_key(|(_, r, _)| r.start); // document order (S6)
        // Recede-in-place: estimate heights, recede oldest-FILED until the
        // stack fits the lane; pathological overflow clips at the lane top
        // (accepted papercut tier — S6).
        let budget = cr.geom.page_h - CR_MARGIN_TOP * cr.geom.scale;
        let est = |body: &str, receded: bool| -> f32 {
            if receded {
                34.
            } else {
                let lines = (body.chars().count() as f32 / 28.).ceil().max(1.);
                36. + lines * 17.
            }
        };
        let mut receded: HashSet<u64> = HashSet::new();
        let mut total: f32 = cards.iter().map(|(_, _, b)| est(b, false) + 10.).sum();
        for &id in &cr.reactions {
            if total <= budget {
                break;
            }
            if let Some((_, _, body)) = cards.iter().find(|(cid, _, _)| *cid == id) {
                total -= est(body, false) - est(body, true);
                receded.insert(id);
            }
        }
        div()
            .w(px(CR_LANE_W))
            .flex_shrink_0()
            .pt(px(CR_MARGIN_TOP * cr.geom.scale))
            .flex()
            .flex_col()
            .overflow_hidden()
            .children(cards.into_iter().map(|(id, slice, body)| {
                let is_receded = receded.contains(&id);
                let quote = cr_quote(&cr.slice_text(&slice));
                // The cosmetic rule (spec §5.3): a body starting `? ` / `! `
                // / `~ ` bolds its first glyph — the glyph is text, not
                // widget state (P3).
                let glyph_led = body.len() > 1
                    && matches!(body.as_bytes()[0], b'?' | b'!' | b'~')
                    && body.as_bytes()[1] == b' ';
                let card = div()
                    .id(("cr-lane-card", id as usize))
                    .occlude()
                    .mb(px(10.))
                    .bg(rgb(NOTE_CARD_BG))
                    .border_1()
                    .border_color(rgb(RULE_COLOR))
                    .rounded(px(9.))
                    .px(px(10.))
                    .py(px(8.))
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            editor.cr_lane_click(id, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .font_family("PT Sans")
                                    .text_size(px(10.5))
                                    .text_color(rgb(MUTED_COLOR))
                                    .child(quote),
                            )
                            .child(
                                // The margin's own dismiss (Time 2) — the
                                // inverse the note keeps for life.
                                div()
                                    .id(("cr-lane-x", id as usize))
                                    .occlude()
                                    .px(px(4.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            editor.cr_dismiss_reaction(id, cx);
                                        }),
                                    )
                                    .child("×"),
                            ),
                    );
                if is_receded {
                    card.into_any_element()
                } else {
                    card.child(
                        div()
                            .mt(px(2.))
                            .font_family("PT Serif")
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(rgb(TEXT_COLOR))
                            .map(|d| {
                                if glyph_led {
                                    // Bold first glyph, still ordinary text
                                    // (P3): a body-render rule, no schema.
                                    d.child(
                                        gpui::StyledText::new(body.clone()).with_highlights([(
                                            0..1,
                                            gpui::HighlightStyle {
                                                font_weight: Some(FontWeight::BOLD),
                                                ..Default::default()
                                            },
                                        )]),
                                    )
                                } else {
                                    d.child(body.clone())
                                }
                            }),
                    )
                    .into_any_element()
                }
            }))
    }

    /// The reaction input (L20): three quick-mark chips over one line with
    /// the placeholder carrying the free-text option. Amber-bordered, ~250px,
    /// floating under (or above — S15) the selection; eats mouse + wheel.
    pub(super) fn render_cr_input(&self, cr: &ColdRead, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let input = cr.input.clone()?;
        let (x, y) = cr.input_at?;
        let empty = input.read(cx).content.is_empty();
        let chip = |glyph: &'static str, word: &'static str| {
            div()
                .id(("cr-chip", glyph.len() + word.len()))
                .occlude()
                .px(px(9.))
                .py(px(2.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(RULE_COLOR))
                .bg(rgb(NOTE_CARD_BG))
                .font_family("PT Sans")
                .text_size(px(11.5))
                .text_color(rgb(TEXT_COLOR))
                .cursor(CursorStyle::PointingHand)
                .hover(|d| d.border_color(rgb(ACTIVE_BORDER)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        editor.cr_react_chip(&format!("{glyph} {word}"), cx);
                    }),
                )
                .child(format!("{glyph}\u{a0}{word}"))
        };
        Some(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(CR_INPUT_W))
                .occlude()
                .bg(rgb(CARD_BG))
                .border_1()
                .border_color(rgb(ACTIVE_BORDER))
                .rounded(px(7.))
                .px(px(8.))
                .py(px(6.))
                .shadow(vec![BoxShadow::new(
                    px(0.),
                    px(4.),
                    gpui::Rgba { r: 26. / 255., g: 26. / 255., b: 24. / 255., a: 0.18 }.into(),
                )
                .blur_radius(px(14.))])
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .mb(px(5.))
                        .child(chip("?", "doubt"))
                        .child(chip("!", "alive"))
                        .child(chip("~", "drags")),
                )
                .child(
                    div()
                        .relative()
                        .font_family("PT Serif")
                        .text_size(px(13.))
                        .child(input.clone())
                        .when(empty, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .text_color(rgb(MUTED_COLOR))
                                    .child("\u{2026}or a few words"),
                            )
                        }),
                )
                .into_any_element(),
        )
    }
}

/// The book page: a custom element painting the paginated manuscript —
/// paper grain, justified fragments at their pen positions, running head,
/// drop folio, flip-zone shading, selection tint and the anchor flash. All
/// shaping happens in prepaint (the 2026-06-12 law); the shaped page is
/// cached per (page, layout generation) on the ColdRead state.
pub(super) struct BookElement {
    pub(super) editor: Entity<Editor>,
}

#[derive(Default)]
pub(super) struct BookPrepaint {
    pub(super) ops: Vec<CrOp>,
    pub(super) tints: Vec<(f32, f32, f32, f32)>,
    pub(super) flash: Vec<(f32, f32, f32, f32)>,
    pub(super) flash_a: f32,
    pub(super) zone: i8,
    pub(super) veil: f32,
    pub(super) head: Option<(gpui::ShapedLine, f32, f32)>,
    pub(super) folio: Option<(gpui::ShapedLine, f32, f32)>,
    pub(super) paper: Option<Arc<RenderImage>>,
    pub(super) images: HashMap<String, Arc<RenderImage>>,
    pub(super) page_w: f32,
    pub(super) page_h: f32,
}

impl IntoElement for BookElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for BookElement {
    type RequestLayoutState = ();
    type PrepaintState = BookPrepaint;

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
        // Geometry truth for the mouse handlers (the zone_row_bounds idiom).
        *self.editor.read(cx).cr_page_bounds.borrow_mut() = Some(bounds);
        let ts = window.text_system().clone();
        let doc_name = {
            let editor = self.editor.read(cx);
            editor
                .store
                .as_ref()
                .and_then(|s| s.path().file_stem().and_then(|x| x.to_str()).map(String::from))
                .unwrap_or_else(|| "Untitled".into())
        };
        // Shape the current page once per (page, generation); the cache
        // lives on the ColdRead state (an entity write without a notify).
        self.editor.update_in_draw(cx, |editor| {
            let Some(cr) = editor.cold_read.as_mut() else { return };
            let fresh = cr
                .shaped
                .as_ref()
                .is_some_and(|s| s.page == cr.page && s.layout_gen == cr.layout_gen);
            if !fresh {
                cr.shaped = Some(cr_shape_page(cr, &ts));
            }
        });
        let editor = self.editor.read(cx);
        let Some(cr) = editor.cold_read.as_ref() else {
            return BookPrepaint::default();
        };
        let g = cr.geom;
        let ops = cr.shaped.as_ref().map(|s| s.ops.clone()).unwrap_or_default();
        let tints = cr
            .selection
            .as_ref()
            .map(|sel| cr.range_boxes(sel))
            .unwrap_or_default();
        let (flash, flash_a) = match &cr.flash {
            Some((range, at)) => {
                let e = at.elapsed().as_millis() as f32 / CR_FLASH_MS as f32;
                let a = (0.33 * (1. - e)).clamp(0., 0.33);
                if a > 0.005 { (cr.range_boxes(range), a) } else { (Vec::new(), 0.) }
            }
            None => (Vec::new(), 0.),
        };
        let veil = cr
            .flip_at
            .map(|t| {
                let e = t.elapsed().as_millis() as f32 / CR_FLIP_FADE_MS as f32;
                (1. - e).clamp(0., 1.)
            })
            .filter(|a| *a > 0.005)
            .unwrap_or(0.);
        // The running head (L12/O11): live `{doc} — draft`, Past `{doc}`
        // alone (the banner already carries the checkpoint name). Italic,
        // muted, top-right, ellipsized, never wraps.
        let muted: Hsla = rgb(MUTED_COLOR).into();
        let head_text = match &cr.source {
            ColdReadSource::Live => format!("{doc_name} \u{2014} draft"),
            ColdReadSource::Past { .. } => doc_name,
        };
        let head_size = 12.5 * g.scale;
        let head_st = crate::bookpage::Style { italic: true, ..Default::default() };
        let shape_small = |text: String, st: crate::bookpage::Style, size: f32| {
            let run = TextRun {
                len: text.len(),
                font: cr_font(crate::bookpage::Role::Body, st),
                color: muted,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            ts.shape_line(SharedString::from(text), px(size), &[run], None)
        };
        // Ellipsize the head into the measure (it never wraps).
        let mut head_line = shape_small(head_text.clone(), head_st, head_size);
        if f32::from(head_line.width) > g.measure {
            let mut text = head_text.clone();
            while !text.is_empty() && f32::from(head_line.width) > g.measure {
                text.pop();
                head_line = shape_small(format!("{text}\u{2026}"), head_st, head_size);
            }
        }
        let head_x = g.page_w - g.side - f32::from(head_line.width);
        let head_y = 26. * g.scale - f32::from(head_line.ascent);
        // The drop folio: `— 2 of 9 —`, centered, ~26px above the foot.
        let folio_text = format!("\u{2014} {} of {} \u{2014}", cr.page + 1, cr.book.pages.len());
        let folio_line = shape_small(folio_text, crate::bookpage::Style::default(), head_size);
        let folio_x = (g.page_w - f32::from(folio_line.width)) / 2.;
        let folio_y = g.page_h - 26. * g.scale - f32::from(folio_line.ascent);
        // Decode handles are collected first: `use_render_image` needs the
        // App borrow the `editor` read above still holds.
        let paper_img = cr.paper.clone();
        let image_handles: Vec<(String, Arc<gpui::Image>)> = ops
            .iter()
            .filter_map(|op| match op {
                CrOp::Image { src, .. } => {
                    editor.image_assets.get(src).map(|h| (src.clone(), h.clone()))
                }
                _ => None,
            })
            .collect();
        let zone = cr.hover_zone;
        let paper = paper_img.and_then(|img| img.use_render_image(window, cx));
        let mut images = HashMap::new();
        for (src, handle) in image_handles {
            if let Some(render) = handle.use_render_image(window, cx) {
                images.insert(src, render);
            }
        }
        BookPrepaint {
            ops,
            tints,
            flash,
            flash_a,
            zone,
            veil,
            head: Some((head_line, head_x, head_y)),
            folio: Some((folio_line, folio_x, folio_y)),
            paper,
            images,
            page_w: g.page_w,
            page_h: g.page_h,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _guard = DrawGuard::enter();
        let origin = bounds.origin;
        let p = prepaint;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            // Paper: the page fill IS the pre-multiplied noise tile, drawn
            // tiled over the paper color — zero runtime blending (§3.3).
            window.paint_quad(fill(bounds, rgb(PAGE_PAPER)));
            if let Some(paper) = &p.paper {
                let tile = 256.;
                let (cols, rows) =
                    ((p.page_w / tile).ceil() as usize, (p.page_h / tile).ceil() as usize);
                for row in 0..rows {
                    for col in 0..cols {
                        let b = Bounds::new(
                            origin + point(px(col as f32 * tile), px(row as f32 * tile)),
                            size(px(tile), px(tile)),
                        );
                        let _ = window.paint_image(b, Corners::default(), paper.clone(), 0, false);
                    }
                }
            }
            // Flip-zone hover shading: the inward gradient UNDER the ink (S1).
            if p.zone != 0 {
                let w = p.page_w * CR_FLIP_ZONE;
                let shade = gpui::Rgba { r: 26. / 255., g: 30. / 255., b: 38. / 255., a: 0.035 };
                let clear = gpui::Rgba { r: 26. / 255., g: 30. / 255., b: 38. / 255., a: 0. };
                let (x, angle) = if p.zone < 0 { (0., 90.) } else { (p.page_w - w, 270.) };
                window.paint_quad(fill(
                    Bounds::new(origin + point(px(x), px(0.)), size(px(w), px(p.page_h))),
                    gpui::linear_gradient(
                        angle,
                        gpui::linear_color_stop(shade, 0.),
                        gpui::linear_color_stop(clear, 1.),
                    ),
                ));
            }
            // Run washes and their justified-space bridges sit beneath all
            // glyphs and beneath the reader's transient selection (S14).
            for op in &p.ops {
                match op {
                    CrOp::Ink { x, y, line_h, shaped } => {
                        shaped
                            .paint_background(
                                origin + point(px(*x), px(*y)),
                                px(*line_h),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                    }
                    CrOp::Wash { x, y, w, h } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                origin + point(px(*x), px(*y)),
                                size(px(*w), px(*h)),
                            ),
                            rgba(HIGHLIGHT_COLOR),
                        ));
                    }
                    _ => {}
                }
            }
            // Selection tint and the anchor flash: painted before ink (S14).
            for &(x, y, w, h) in &p.tints {
                window.paint_quad(fill(
                    Bounds::new(origin + point(px(x), px(y)), size(px(w), px(h))),
                    rgba(SELECTION_COLOR),
                ));
            }
            for &(x, y, w, h) in &p.flash {
                window.paint_quad(fill(
                    Bounds::new(origin + point(px(x), px(y)), size(px(w), px(h))),
                    tint(0xC8A951, p.flash_a),
                ));
            }
            // The ink.
            for op in &p.ops {
                match op {
                    CrOp::Ink { x, y, line_h, shaped } => {
                        shaped
                            .paint(
                                origin + point(px(*x), px(*y)),
                                px(*line_h),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                    }
                    CrOp::Wash { .. } => {}
                    CrOp::Underline { x, y, w } => {
                        window.paint_underline(
                            origin + point(px(*x), px(*y)),
                            px(*w),
                            &UnderlineStyle {
                                thickness: px(1.),
                                color: Some(rgb(TEXT_COLOR).into()),
                                wavy: false,
                            },
                        );
                    }
                    CrOp::Strike { x, y, w } => {
                        window.paint_strikethrough(
                            origin + point(px(*x), px(*y)),
                            px(*w),
                            &StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(rgb(TEXT_COLOR).into()),
                            },
                        );
                    }
                    CrOp::Rule { x, y, w, alpha } => {
                        window.paint_quad(fill(
                            Bounds::new(origin + point(px(*x), px(*y)), size(px(*w), px(1.))),
                            tint(TEXT_COLOR, *alpha),
                        ));
                    }
                    CrOp::Image { x, y, w, h, src } => {
                        let b = Bounds::new(origin + point(px(*x), px(*y)), size(px(*w), px(*h)));
                        match p.images.get(src) {
                            Some(render) => {
                                let _ = window.paint_image(
                                    b,
                                    Corners::default(),
                                    render.clone(),
                                    0,
                                    false,
                                );
                            }
                            None => {
                                // The missing-image degradation at a
                                // deterministic size (regions 12): a quiet
                                // drained box.
                                window.paint_quad(fill(b, rgb(STALE_BG)));
                            }
                        }
                    }
                }
            }
            // Running head + drop folio.
            if let Some((line, x, y)) = &p.head {
                let lh = f32::from(line.ascent) + f32::from(line.descent);
                line.paint(origin + point(px(*x), px(*y)), px(lh), TextAlign::Left, None, window, cx)
                    .ok();
            }
            if let Some((line, x, y)) = &p.folio {
                let lh = f32::from(line.ascent) + f32::from(line.descent);
                line.paint(origin + point(px(*x), px(*y)), px(lh), TextAlign::Left, None, window, cx)
                    .ok();
            }
            // The flip fade (S5): the incoming page's ink fades in under a
            // paper-colored veil — a pure function of the stored Instant;
            // reduce_motion never sets it (S12).
            if p.veil > 0. {
                window.paint_quad(fill(bounds, tint(PAGE_PAPER, p.veil)));
            }
        });
    }
}

/// Shape one page into positioned paint ops (page-local coords).
pub(super) fn cr_shape_page(cr: &ColdRead, ts: &std::sync::Arc<gpui::WindowTextSystem>) -> CrShapedPage {
    use crate::bookpage::{PageItem, Role};
    let g = cr.geom;
    let mut ops: Vec<CrOp> = Vec::new();
    let Some(page) = cr.book.pages.get(cr.page) else {
        return CrShapedPage { page: cr.page, layout_gen: cr.layout_gen, ops };
    };
    for item in &page.items {
        match item {
            PageItem::Line(line) => {
                let ly = g.top + line.y;
                if matches!(line.role, Role::Divider) {
                    // A Divider's line is empty — paint the rule (Wave A
                    // hand-off): a quiet centered half-measure.
                    ops.push(CrOp::Rule {
                        x: g.side + g.measure * 0.25,
                        y: ly + line.height / 2.,
                        w: g.measure * 0.5,
                        alpha: 1.0,
                    });
                    continue;
                }
                if let Some(mk) = &line.marker {
                    let run = TextRun {
                        len: mk.text.len(),
                        font: cr_font(line.role, crate::bookpage::Style::default()),
                        color: rgb(TEXT_COLOR).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = ts.shape_line(
                        SharedString::from(mk.text.clone()),
                        px(cr_frag_size(line.role, &[(mk.text.len(), Default::default())], g.body)),
                        &[run],
                        None,
                    );
                    ops.push(CrOp::Ink { x: g.side + mk.x, y: ly, line_h: line.height, shaped: Box::new(shaped) });
                }
                for (frag_ix, frag) in line.frags.iter().enumerate() {
                    let runs: Vec<TextRun> = frag
                        .runs
                        .iter()
                        .map(|&(len, st)| cr_text_run(len, line.role, st))
                        .collect();
                    let shaped = ts.shape_line(
                        SharedString::from(frag.text.clone()),
                        px(cr_frag_size(line.role, &frag.runs, g.body)),
                        &runs,
                        None,
                    );
                    if let Some(next) = line.frags.get(frag_ix + 1) {
                        let left = frag.runs.last().map(|r| r.1).unwrap_or_default();
                        let right = next.runs.first().map(|r| r.1).unwrap_or_default();
                        let (wash, underline, strike) = cr_gap_marks(left, right);
                        let gap_x = g.side + frag.x + f32::from(shaped.width());
                        let gap_w = (g.side + next.x - gap_x).max(0.);
                        let padding =
                            (line.height - f32::from(shaped.ascent) - f32::from(shaped.descent))
                                / 2.;
                        if wash && gap_w > 0. {
                            ops.push(CrOp::Wash {
                                x: gap_x,
                                y: ly,
                                w: gap_w,
                                h: line.height,
                            });
                        }
                        if underline && gap_w > 0. {
                            ops.push(CrOp::Underline {
                                x: gap_x,
                                y: ly + padding + f32::from(shaped.ascent)
                                    + f32::from(shaped.descent) * 0.618,
                                w: gap_w,
                            });
                        }
                        if strike && gap_w > 0. {
                            ops.push(CrOp::Strike {
                                x: gap_x,
                                y: ly + ((f32::from(shaped.ascent) * 0.5
                                    + padding
                                    + f32::from(shaped.ascent))
                                    * 0.5),
                                w: gap_w,
                            });
                        }
                    }
                    // Footnote refs paint as superior figures over their
                    // invisible carriers, numbered by slice order
                    // (regions 11; the fn_marks machinery's grammar).
                    if frag.runs.iter().any(|(_, st)| st.footnote) {
                        for (n, r) in cr.fn_refs.iter().enumerate() {
                            if r.start >= frag.slice.end || frag.slice.start >= r.end {
                                continue;
                            }
                            let ch_off = r.start.saturating_sub(frag.slice.start);
                            let byte = frag
                                .text
                                .char_indices()
                                .nth(ch_off)
                                .map(|(i, _)| i)
                                .unwrap_or(0);
                            let x_off = f32::from(shaped.x_for_index(byte));
                            let label = (n + 1).to_string();
                            let sup_size = g.body * 0.65;
                            let sup_run = TextRun {
                                len: label.len(),
                                font: cr_font(line.role, crate::bookpage::Style::default()),
                                color: rgb(TEXT_COLOR).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let sup = ts.shape_line(
                                SharedString::from(label),
                                px(sup_size),
                                &[sup_run],
                                None,
                            );
                            let body_baseline = (line.height
                                - f32::from(shaped.ascent)
                                - f32::from(shaped.descent))
                                / 2.
                                + f32::from(shaped.ascent);
                            let sup_lh = f32::from(sup.ascent) + f32::from(sup.descent);
                            let sup_y =
                                ly + body_baseline - g.body * 0.35 - f32::from(sup.ascent);
                            ops.push(CrOp::Ink {
                                x: g.side + frag.x + x_off,
                                y: sup_y,
                                line_h: sup_lh,
                                shaped: Box::new(sup),
                            });
                        }
                    }
                    ops.push(CrOp::Ink { x: g.side + frag.x, y: ly, line_h: line.height, shaped: Box::new(shaped) });
                }
            }
            PageItem::FootnoteRule { y } => ops.push(CrOp::Rule {
                x: g.side,
                y: g.top + y,
                w: g.measure / 3.0,
                alpha: 0.45,
            }),
            PageItem::Image { x, y, width, height, src, caption, .. } => {
                ops.push(CrOp::Image {
                    x: g.side + x,
                    y: g.top + y,
                    w: *width,
                    h: *height,
                    src: src.clone(),
                });
                if !caption.trim().is_empty() {
                    // One caption line, muted italic, centered — no source
                    // range (N10: dead to selection).
                    let st = crate::bookpage::Style { italic: true, ..Default::default() };
                    let run = TextRun {
                        len: caption.len(),
                        font: cr_font(Role::Body, st),
                        color: rgb(MUTED_COLOR).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = ts.shape_line(
                        SharedString::from(caption.clone()),
                        px(g.body * crate::bookpage::CAPTION_SCALE),
                        &[run],
                        None,
                    );
                    let cx0 = g.side + x + (width - f32::from(shaped.width)) / 2.;
                    ops.push(CrOp::Ink { x: cx0, y: g.top + y + height, line_h: g.line_h, shaped: Box::new(shaped) });
                }
            }
        }
    }
    CrShapedPage { page: cr.page, layout_gen: cr.layout_gen, ops }
}
