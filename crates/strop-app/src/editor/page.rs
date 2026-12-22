//! The page itself: laying the document out and painting it.

use super::*;

/// Geometry of the last painted frame, for mouse, IME, and vertical-motion
/// mapping. Rebuilt on every paint.
pub(super) struct TextFrame {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) line_height: Pixels,
    pub(super) scroll_top: Pixels,
    /// Height of document glass; excludes the open history strip.
    pub(super) viewport_height: Pixels,
    pub(super) content_height: Pixels,
    pub(super) paragraphs: Vec<ParagraphLayout>,
    /// The graveyard tail section's pre-shaped rows (Bug B): painted after the
    /// last paragraph, inside the scroll flow. Carries each row's click targets,
    /// so `on_mouse_down` hit-tests the verbs (show origin / put back / delete /
    /// expand) directly. Empty when the graveyard is.
    pub(super) grave_lines: Vec<GraveLine>,
    /// Doc-space top of the graveyard section header (`None` = no section), for
    /// the footer bar's hide-when-visible gate (`grave_tail_on_screen`).
    pub(super) grave_section_top: Option<Pixels>,
    /// Doc-space top of the scrap line's row (`None` = no seam), for the
    /// Scraps chip's region-intersection hide gate (`scraps_region_on_screen`).
    pub(super) seam_top: Option<Pixels>,
    /// The key the paragraphs were laid out for; the next prepaint reuses them
    /// when its key matches (see `LayoutKey`).
    pub(super) layout_key: LayoutKey,
}

pub(super) struct ParagraphLayout {
    pub(super) line: WrappedLine,
    /// Byte range in the document, excluding the trailing newline.
    pub(super) range: Range<usize>,
    /// Paragraph-local byte indices where soft-wrapped visual lines start.
    pub(super) boundaries: Vec<usize>,
    /// Y offset of the paragraph top, relative to `TextFrame::bounds` origin.
    pub(super) top: Pixels,
    pub(super) height: Pixels,
    /// Per-block metrics (headings, code, quotes differ from body).
    pub(super) line_height: Pixels,
    pub(super) indent: Pixels,
    /// Kind-derived decorations, resolved at prepaint.
    pub(super) bg: Option<gpui::Rgba>,
    pub(super) quote_rule: bool,
    /// First block of the trailing footnote-definition run (H4): paints a
    /// hairline "Footnotes" section rule above itself.
    pub(super) section_rule: bool,
    /// Scraps decorations (08 §2, the tail geometry). `scrap_wash` paints the
    /// SCRAP_WASH region tint behind this pile block — over the measure plus a
    /// ~14px bleed, tiled per block so the wash reads as ONE region;
    /// `wash_edges` marks the pile's first/last block (the wash's own top and
    /// bottom padding). `seam` carries the scrap line's pre-shaped row — the
    /// quiet "Scraps" label and the region's live word count — drawn on the
    /// boundary block (label · hairline · count, riding the measure at every
    /// width). `scrap_flash` blinks the arrived block once (ARRIVAL_FLASH).
    pub(super) scrap_wash: bool,
    pub(super) wash_edges: (bool, bool),
    pub(super) seam: Option<(gpui::ShapedLine, gpui::ShapedLine)>,
    pub(super) scrap_flash: bool,
    pub(super) marker: Option<gpui::ShapedLine>,
    /// Painted superior footnote figures (DESIGN §2-footnotes):
    /// (paragraph-local byte offset of the invisible carrier, label).
    /// Pre-shaped in prepaint: shaping in the PAINT phase poisons the
    /// frame's text-layout/sprite bookkeeping on scale-change redraws
    /// (the 2026-06-12 multi-monitor corruption). Paint only draws.
    pub(super) fn_marks: Vec<(usize, gpui::ShapedLine)>,
    /// The block's font size — superior figures scale from it.
    pub(super) font_size: Pixels,
    /// Decoded image for Image blocks, with its display size.
    pub(super) image: Option<(Arc<RenderImage>, gpui::Size<Pixels>)>,
    /// Y offset from `top` to the block's first text line. Zero for prose;
    /// an Image block reserves the picture + a small gap above its caption
    /// line (inline-images §11: the picture paints first, the caption lays
    /// out BELOW it — the typover died here). Every line-y computation
    /// (`position_of`, `index_for_point`, the caret quad, `fn_marks`) adds
    /// this, so caret and hit-test can never land ON the pixels.
    pub(super) text_top: Pixels,
    /// Center each visual line within the measure (image captions match the
    /// cold-read caption's optics — inline-images §11). Paint passes
    /// `TextAlign::Center`; the two x translators (`x_for`/`index_at`)
    /// apply `center_shift`, the same per-line math gpui's aligner uses,
    /// so painted glyphs and caret geometry cannot drift apart.
    pub(super) centered: bool,
    /// The input runs this line was shaped with. Compared on the next rebuild
    /// to decide whether the shaped line can be reused verbatim (per-block
    /// layout reuse) instead of re-shaping — a few `TextRun`s per block.
    pub(super) runs: Vec<TextRun>,
    /// Paragraph-local bytes of the one promoted diagnosis anchor. Its tint
    /// is custom-painted below run backgrounds; history frames carry none.
    pub(super) active_diagnosis: Option<Range<usize>>,
}

// GPUI's wavy-underline shader (`fs_underline`) uses these exact ratios for
// a 1px underline: a 3px-high primitive, 0.8px amplitude, and two pi over
// 9px. Keeping the analytic edge here beside its path consumer makes the
// promoted band's boundary the same mark rather than a second approximation.
pub(super) const DIAGNOSIS_WAVE_AMPLITUDE: f32 = 0.8;
pub(super) const DIAGNOSIS_WAVE_LENGTH: f32 = 9.;
// The shader draws the wavy stroke inside a 3px-high box whose TOP is the
// underline y (`paint_underline`: height = thickness * 3) — the stroke's
// centerline rides mid-box, 1.5 stroke-widths down. Tracing the band's
// edge at the raw underline y left a hairline of daylight above every
// coincident resting squiggle (operator screenshot, 2026-07-17).
pub(super) const DIAGNOSIS_WAVE_CENTER: f32 = 1.5;

pub(super) fn diagnosis_wave_y(x_from_segment: f32, underline_y: f32) -> f32 {
    underline_y + DIAGNOSIS_WAVE_CENTER
        + (x_from_segment * std::f32::consts::TAU / DIAGNOSIS_WAVE_LENGTH).sin()
            * DIAGNOSIS_WAVE_AMPLITUDE
}

pub(super) fn paint_diagnosis_band(
    origin: Point<Pixels>,
    top: Pixels,
    underline_y: Pixels,
    left: Pixels,
    right: Pixels,
    window: &mut Window,
) {
    if right <= left {
        return;
    }
    // A breath of air at the top: the line above's squiggle bottoms out
    // ~2.8px past its underline y, which can graze this band's top edge
    // (same operator screenshot). Well under padding_top, so no glyph's
    // ascender is ever uncovered.
    let top = top + px(1.5);
    let mut path = PathBuilder::fill();
    path.move_to(origin + point(left, top));
    path.line_to(origin + point(right, top));
    // Half-pixel sampling is comfortably below the shader's one-pixel
    // antialias fringe while retaining its segment-anchored phase.
    let width = f32::from(right - left);
    let mut dx = width;
    while dx > 0. {
        path.line_to(origin + point(
            left + px(dx),
            px(diagnosis_wave_y(dx, f32::from(underline_y))),
        ));
        dx = (dx - 0.5).max(0.);
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, rgba(DIAGNOSIS_TINT_ACTIVE));
    }
}

impl ParagraphLayout {
    pub(super) fn len(&self) -> usize {
        self.range.end - self.range.start
    }

    pub(super) fn line_count(&self) -> usize {
        self.boundaries.len() + 1
    }

    /// Paragraph-local byte index where visual line `line` starts.
    pub(super) fn line_start(&self, line: usize) -> usize {
        if line == 0 { 0 } else { self.boundaries[line - 1] }
    }

    /// Paragraph-local byte index where visual line `line` ends.
    pub(super) fn line_end(&self, line: usize) -> usize {
        self.boundaries.get(line).copied().unwrap_or(self.len())
    }

    /// Which visual line a paragraph-local index sits on, given affinity.
    pub(super) fn line_of(&self, local: usize, affinity_down: bool) -> usize {
        self.boundaries
            .partition_point(|&b| if affinity_down { b <= local } else { b < local })
    }

    /// Painted width of visual line `line`: boundary glyph to boundary
    /// glyph, `layout.width` for the last — exactly what gpui's
    /// `aligned_origin_x` measures (`boundaries` store those glyphs' byte
    /// indices, and `x_for_index` of a glyph's index IS its position).
    pub(super) fn line_width(&self, line: usize) -> Pixels {
        let layout = &self.line.unwrapped_layout;
        let end = match self.boundaries.get(line) {
            Some(&b) => layout.x_for_index(b),
            None => layout.width,
        };
        end - layout.x_for_index(self.line_start(line))
    }

    /// Horizontal shift of visual line `line` under centering: gpui's
    /// `TextAlign::Center` origin math verbatim (align width = the wrap
    /// width the line was shaped to, no clamp — an overfull word overhangs
    /// both in paint and here). Zero for left-set blocks, so prose pays
    /// one branch.
    pub(super) fn center_shift(&self, line: usize) -> Pixels {
        if !self.centered {
            return px(0.);
        }
        let align_width = self
            .line
            .wrap_width
            .unwrap_or(self.line.unwrapped_layout.width);
        (align_width - self.line_width(line)) / 2.
    }

    /// X position of a local index within its visual line, in frame
    /// coordinates (block indent and caption centering included).
    pub(super) fn x_for(&self, local: usize, line: usize) -> Pixels {
        let layout = &self.line.unwrapped_layout;
        self.indent + self.center_shift(line) + layout.x_for_index(local)
            - layout.x_for_index(self.line_start(line))
    }

    pub(super) fn position(&self, local: usize, affinity_down: bool) -> (usize, Pixels) {
        let line = self.line_of(local, affinity_down);
        (line, self.x_for(local, line))
    }

    /// Closest local index to frame-x `x` on visual line `line`, with the
    /// affinity that renders the cursor on that same line.
    pub(super) fn index_at(&self, line: usize, x: Pixels) -> (usize, bool) {
        let line = line.min(self.line_count() - 1);
        let y = self.line_height * (line as f32) + self.line_height / 2.;
        let local_x = (x - self.indent - self.center_shift(line)).max(px(0.));
        let ix = self
            .line
            .closest_index_for_position(point(local_x, y), self.line_height)
            .unwrap_or_else(|ix| ix);
        (ix, line > 0 && ix == self.line_start(line))
    }

    /// Hit-test-only band below `height`: an image block's EMPTY caption
    /// paints no chrome and adds no height (inline-images §3 —
    /// manifestation costs no geometry), but the band one caret-height
    /// beneath the pixels still routes to the caption caret — a click
    /// door with zero painted chrome. Zero for every other block (their
    /// text height always reaches `text_top + line_height`).
    pub(super) fn caption_band(&self) -> Pixels {
        (self.text_top + self.line_height - self.height).max(px(0.))
    }
}

impl TextFrame {
    pub(super) fn doc_len(&self) -> usize {
        self.paragraphs.last().map_or(0, |p| p.range.end)
    }

    /// Maximum scroll offset: one blank line of breathing room past the end.
    pub(super) fn max_scroll(&self) -> Pixels {
        // Normal breathing room plus the floor law's 24 px clearance.
        (self.content_height + self.line_height + px(24.) - self.viewport_height).max(px(0.))
    }

    /// Window point -> document-space point.
    pub(super) fn doc_point(&self, window_point: Point<Pixels>) -> Point<Pixels> {
        window_point - self.bounds.origin + point(px(0.), self.scroll_top)
    }

    /// (paragraph index, visual line, x) of a byte offset.
    pub(super) fn cursor_position(&self, offset: usize, affinity_down: bool) -> Option<(usize, usize, Pixels)> {
        // Paragraphs are sorted and contiguous by byte range, so binary-search
        // the owning paragraph instead of a linear scan (finding 9a — this rides
        // the scroll and flank-geometry hot paths). `partition_point` returns the
        // first paragraph whose end is at/after `offset`, matching the old
        // `position(|p| offset <= p.range.end)`.
        let par_ix = self.paragraphs.partition_point(|p| p.range.end < offset);
        let par = self.paragraphs.get(par_ix)?;
        let (line, x) = par.position(offset - par.range.start, affinity_down);
        Some((par_ix, line, x))
    }

    /// Position of a byte offset, relative to `bounds` origin.
    pub(super) fn position_of(&self, offset: usize, affinity_down: bool) -> Option<Point<Pixels>> {
        let (par_ix, line, x) = self.cursor_position(offset, affinity_down)?;
        let par = &self.paragraphs[par_ix];
        Some(point(x, par.top + par.text_top + par.line_height * (line as f32)))
    }

    /// Byte offset (and cursor affinity) closest to a point relative to
    /// `bounds` origin. Points in inter-paragraph gaps snap to the nearest
    /// paragraph edge.
    pub(super) fn index_for_point(&self, p: Point<Pixels>) -> (usize, bool) {
        if p.y < px(0.) {
            return (0, false);
        }
        let x = p.x.max(px(0.));
        for (i, par) in self.paragraphs.iter().enumerate() {
            if p.y < par.top && i > 0 {
                let prev = &self.paragraphs[i - 1];
                let prev_bottom = prev.top + prev.height;
                // The empty-caption click band (inline-images §3): the band
                // one caret-height beneath an image's pixels belongs to its
                // caption even though the empty slot adds no height — it
                // borrows the block's bottom margin. Then the ordinary
                // nearest-edge rule for the rest of the gap.
                let (target, line) = if p.y < prev_bottom + prev.caption_band()
                    || p.y - prev_bottom <= par.top - p.y
                {
                    (prev, prev.line_count() - 1)
                } else {
                    (par, 0)
                };
                let (ix, aff) = target.index_at(line, x);
                return (target.range.start + ix, aff);
            }
            if p.y < par.top + par.height {
                // `text_top` keeps clicks on an image's pixels off any text
                // line math: they resolve to the caption's first line (the
                // only caret an image block owns — inline-images §3; Phase 4
                // reroutes pixel clicks to picture selection upstream).
                let line =
                    ((p.y - par.top - par.text_top).max(px(0.)) / par.line_height) as usize;
                let (ix, aff) = par.index_at(line, x);
                return (par.range.start + ix, aff);
            }
        }
        (self.doc_len(), false)
    }
}

pub(super) struct EditorElement {
    pub(super) editor: Entity<Editor>,
}

/// The inputs that determine the laid-out paragraphs. Two frames with equal
/// keys produce a byte-identical layout, so the later one reuses the earlier
/// frame's paragraphs instead of re-shaping the whole document (the prepaint
/// fast-path). Scroll offset and caret position are deliberately absent — they
/// don't affect paragraph geometry, only the carried-forward scroll/caret quad,
/// which is recomputed every frame regardless.
#[derive(Clone, PartialEq)]
pub(super) struct LayoutKey {
    /// Document content (text + spans + blocks + note ranges) — see
    /// `Document::revision`.
    pub(super) revision: u64,
    pub(super) width_bits: u32,
    /// Image display geometry is viewport-keyed (the §11 two-thirds height
    /// cap), so a document holding pictures keys on the viewport height too
    /// — or a vertical-only resize would carry stale image sizes. Kept at a
    /// flat 0 for prose documents, whose layout is height-independent, so
    /// their reuse still survives vertical resizes untouched. (Image
    /// documents currently opt out of the fast-path wholesale — decode is
    /// async and outside `revision`; see `can_reuse` — but the key stays
    /// honest for when that loosens.)
    pub(super) viewport_bits: u32,
    pub(super) font_scale_bits: u32,
    /// Non-empty selection only: an empty selection paints no highlight, so a
    /// collapsed-caret move leaves the layout identical.
    pub(super) selection: Option<(usize, usize)>,
    pub(super) marked: Option<(usize, usize)>,
    pub(super) find_query: Option<String>,
    pub(super) active_note: Option<u64>,
    /// The Scraps arrival blink is a paint decoration baked into the
    /// paragraphs, but it is NOT captured by `revision` (clearing the flash
    /// bumps nothing). Keying on it forces a rebuild when it toggles, so the
    /// blink actually clears instead of sticking on the reuse fast-path.
    pub(super) scrap_flash: bool,
    /// The seam row's live word count (seam-mechanics 10): the scrap line must
    /// repaint on a count change even when no line count changed — the count
    /// is shaped into the seam row at prepaint, so it is part of the layout.
    pub(super) scrap_words: usize,
    /// The graveyard tail section is painted after the last block; its content
    /// and the counter live outside `revision` too (a bar flash, an entry
    /// expand). Keying on a coarse fingerprint rebuilds when they change.
    pub(super) grave_fingerprint: u64,
    /// Resolved image geometry. Async decode changes `None` to a device-pixel
    /// size and invalidates layout exactly once; thereafter an image document
    /// can use the same scroll/blink/caret fast path as plain prose.
    pub(super) image_sizes: Vec<(String, Option<(i32, i32)>)>,
    /// A history preview lays out PREVIEW text, which `revision` knows
    /// nothing about — a preview frame stored under the live key would be
    /// reused as the live document after the strip closes (the stale-page
    /// bug: the past kept rendering, editable, until the first edit bumped
    /// the revision). Keying the frame on it makes a stored preview frame
    /// unmatchable by any live-document key.
    pub(super) preview: bool,
}

pub(super) struct PrepaintState {
    pub(super) paragraphs: Vec<ParagraphLayout>,
    pub(super) grave_lines: Vec<GraveLine>,
    pub(super) grave_section_top: Option<Pixels>,
    pub(super) seam_top: Option<Pixels>,
    pub(super) cursor: Option<PaintQuad>,
    pub(super) line_height: Pixels,
    pub(super) scroll_top: Pixels,
    pub(super) content_height: Pixels,
    pub(super) layout_key: LayoutKey,
}

impl IntoElement for EditorElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Per-kind block metrics and decorations, per the PT-pairings research:
/// PT Sans Bold headings over the PT Serif body (the superfamily is
/// metrically harmonized for exactly this), all boxes on the 28px rhythm.
/// PT ships no SemiBold, so the sans face alone carries the H3 contrast.
pub(super) struct BlockStyle {
    pub(super) size: Pixels,
    pub(super) line_height: Pixels,
    pub(super) indent: Pixels,
    pub(super) extra_top: Pixels,
    pub(super) family: Option<&'static str>,
    pub(super) weight: Option<FontWeight>,
    pub(super) muted: bool,
    /// The caption face slants (inline-images §11); inline Emphasis spans
    /// already toggle the same font style, so italic-in-italic holds.
    pub(super) italic: bool,
    /// Visual lines center in the measure (image captions). Carried into
    /// `ParagraphLayout.centered` — paint alignment and the x translators
    /// read the one flag.
    pub(super) centered: bool,
    pub(super) bg: Option<gpui::Rgba>,
    pub(super) quote_rule: bool,
}

impl Default for BlockStyle {
    fn default() -> Self {
        Self {
            size: px(20.),
            line_height: px(28.),
            indent: px(0.),
            extra_top: px(0.),
            family: None,
            weight: None,
            muted: false,
            italic: false,
            centered: false,
            bg: None,
            quote_rule: false,
        }
    }
}

pub(super) fn block_style_scaled(kind: &BlockKind, scale: f32) -> BlockStyle {
    let mut style = block_style(kind);
    if (scale - 1.).abs() > f32::EPSILON {
        // Keep the rhythm: line heights round to 2px so boxes stay tidy.
        style.size = px((f32::from(style.size) * scale).round());
        style.line_height = px((f32::from(style.line_height) * scale / 2.).round() * 2.);
        style.extra_top = px((f32::from(style.extra_top) * scale / 2.).round() * 2.);
    }
    style
}

pub(super) fn block_style(kind: &BlockKind) -> BlockStyle {
    let heading = Some("PT Sans");
    let bold = Some(FontWeight::BOLD);
    match kind {
        BlockKind::Heading(1) => BlockStyle {
            size: px(32.),
            line_height: px(42.),
            extra_top: px(14.),
            family: heading,
            weight: bold,
            ..Default::default()
        },
        BlockKind::Heading(2) => BlockStyle {
            size: px(24.),
            family: heading,
            weight: bold,
            ..Default::default()
        },
        BlockKind::Heading(_) => BlockStyle {
            family: heading,
            weight: bold,
            ..Default::default()
        },
        BlockKind::Blockquote => BlockStyle {
            indent: px(28.),
            quote_rule: true,
            ..Default::default()
        },
        BlockKind::ListItem { depth, .. } => BlockStyle {
            indent: px(28.) * (*depth as f32 + 1.),
            ..Default::default()
        },
        BlockKind::Divider => BlockStyle {
            muted: true,
            ..Default::default()
        },
        BlockKind::FootnoteDef { .. } => BlockStyle {
            muted: true,
            // The page-bottom register: ~0.9× body (H4 — a Footnotes
            // section, set apart in size as well as place).
            size: px(18.),
            line_height: px(25.),
            // Room for the painted "N." marker, list-style.
            indent: px(28.),
            ..Default::default()
        },
        BlockKind::CodeBlock { .. } => BlockStyle {
            size: px(16.),
            indent: px(12.),
            family: Some(CODE_FONT),
            bg: Some(rgba(CODE_BG_COLOR)),
            ..Default::default()
        },
        // The caption face (inline-images §11): quieter and smaller than
        // body — the cold-read caption's ~0.8× muted italic, centered —
        // so the two doors agree on what a caption looks like. The
        // line height here is also the caption caret's height (the
        // empty-slot click band is one of these).
        BlockKind::Image { .. } => BlockStyle {
            size: px(16.),
            line_height: px(22.),
            muted: true,
            italic: true,
            centered: true,
            ..Default::default()
        },
        _ => BlockStyle::default(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShapedListGap {
    Solid,
    Blank,
}

pub(super) fn shaped_list_gap(texts: &[&str], shaped: &[bool], i: usize) -> Option<ShapedListGap> {
    if shaped.get(i) == Some(&true) && shaped.get(i + 1) == Some(&true) {
        Some(ShapedListGap::Solid)
    } else if (shaped.get(i) == Some(&true)
        && texts.get(i + 1) == Some(&"")
        && shaped.get(i + 2) == Some(&true))
        || (i > 0
            && shaped.get(i - 1) == Some(&true)
            && texts.get(i) == Some(&"")
            && shaped.get(i + 1) == Some(&true))
    {
        Some(ShapedListGap::Blank)
    } else {
        None
    }
}

/// Painted footnote numbers (DESIGN §2-footnotes): the Nth distinct ref in
/// text order paints as N — numbering derives from ref order while stored
/// ids stay stable internal labels, the universal Word/Pandoc architecture.
/// Defs whose ref is gone get the following numbers in block order, so an
/// orphaned def keeps a painted identity instead of going blank.
pub(super) fn footnote_numbers(refs: &[(usize, &str)], kinds: &[BlockKind]) -> HashMap<String, usize> {
    let mut ordered: Vec<(usize, &str)> = refs.to_vec();
    ordered.sort_unstable();
    let mut map = HashMap::new();
    for (_, id) in ordered {
        let next = map.len() + 1;
        map.entry(id.to_owned()).or_insert(next);
    }
    for kind in kinds {
        if let BlockKind::FootnoteDef { id } = kind {
            let next = map.len() + 1;
            map.entry(id.clone()).or_insert(next);
        }
    }
    map
}

/// Alpha source-over compositing, so selection never hides content
/// backgrounds (highlight, code — and later annotation markings): partial
/// overlaps already split into their own runs by the cut logic.
pub(super) fn blend_over(top: gpui::Rgba, bottom: gpui::Rgba) -> gpui::Rgba {
    let a = top.a + bottom.a * (1. - top.a);
    if a <= f32::EPSILON {
        return gpui::Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 0.,
        };
    }
    let ch = |t: f32, b: f32| (t * top.a + b * bottom.a * (1. - top.a)) / a;
    gpui::Rgba {
        r: ch(top.r, bottom.r),
        g: ch(top.g, bottom.g),
        b: ch(top.b, bottom.b),
        a,
    }
}

/// Split a paragraph into runs cut at selection/marked/formatting
/// boundaries. Selection and highlight paint via
/// `WrappedLine::paint_background`; IME composition gets an underline;
/// formatting maps to font weight/style and decorations.
// One parameter per cut source; bundling them into a struct would only
// rename the arity, not reduce it.
#[allow(clippy::too_many_arguments)]
pub(super) fn runs_for_paragraph(
    par_range: &Range<usize>,
    text: &str,
    selection: &Range<usize>,
    marked: Option<&Range<usize>>,
    spans: &[(Range<usize>, InlineAttr)],
    notes: &[(Range<usize>, bool, bool)],
    matches: &[Range<usize>],
    dels: &[Range<usize>],
    base: &TextRun,
) -> Vec<TextRun> {
    // Defense in depth: every cut source SHOULD arrive char-aligned (the
    // history gate keeps live-domain carets out of preview layout), but one
    // stale offset against re-laid-out text silently corrupts glyph shaping
    // for the whole block — so every cut snaps back to a char boundary of
    // THIS text before windowing. `text` is the paragraph's slice; cuts are
    // absolute. The strop-bug tripwire downstream stays armed: it now flags
    // a broken snap, never a routine scrub frame.
    let snap = |b: usize| {
        let mut b = b.clamp(par_range.start, par_range.end);
        while b > par_range.start && !text.is_char_boundary(b - par_range.start) {
            b -= 1;
        }
        b
    };
    let mut cuts = vec![par_range.start, par_range.end];
    for r in [Some(selection), marked].into_iter().flatten() {
        cuts.push(snap(r.start));
        cuts.push(snap(r.end));
    }
    for (r, _) in spans {
        cuts.push(snap(r.start));
        cuts.push(snap(r.end));
    }
    for (r, _, _) in notes {
        cuts.push(snap(r.start));
        cuts.push(snap(r.end));
    }
    for r in matches.iter().chain(dels.iter()) {
        cuts.push(snap(r.start));
        cuts.push(snap(r.end));
    }
    cuts.sort_unstable();
    cuts.dedup();

    cuts.windows(2)
        .filter(|w| w[1] > w[0])
        .map(|w| {
            let in_selection = w[0] >= selection.start && w[1] <= selection.end;
            let in_marked = marked.is_some_and(|m| w[0] >= m.start && w[1] <= m.end);

            let mut font = base.font.clone();
            let mut color = base.color;
            // Content background (highlight/code); selection composites
            // over it at the end instead of replacing it.
            let mut content_bg: Option<gpui::Rgba> = None;
            let mut underline = in_marked.then(|| UnderlineStyle {
                color: Some(base.color),
                thickness: px(1.),
                wavy: false,
            });
            let mut strikethrough = None;

            for (range, attr) in spans {
                if !(range.start <= w[0] && w[1] <= range.end) {
                    continue;
                }
                match attr {
                    InlineAttr::Strong => font.weight = FontWeight::BOLD,
                    InlineAttr::Emphasis => font.style = FontStyle::Italic,
                    InlineAttr::Underline => {
                        underline.get_or_insert(UnderlineStyle {
                            color: Some(color),
                            thickness: px(1.),
                            wavy: false,
                        });
                    }
                    InlineAttr::Strikethrough => {
                        strikethrough = Some(StrikethroughStyle {
                            color: Some(color),
                            thickness: px(1.),
                        });
                    }
                    InlineAttr::Highlight => {
                        content_bg.get_or_insert(rgba(HIGHLIGHT_COLOR));
                    }
                    InlineAttr::Code => {
                        font.family = CODE_FONT.into();
                        content_bg.get_or_insert(rgba(CODE_BG_COLOR));
                    }
                    InlineAttr::Link(_) => {
                        color = rgb(LINK_COLOR).into();
                        underline.get_or_insert(UnderlineStyle {
                            color: Some(rgb(LINK_COLOR).into()),
                            thickness: px(1.),
                            wavy: false,
                        });
                    }
                    InlineAttr::FootnoteRef(_) => {
                        // The carrier digits keep their advance (caret,
                        // hit-testing) but paint transparent; paint() draws
                        // a superior figure over them (DESIGN §2-footnotes
                        // — PT ships no superscripts, so we paint our own,
                        // same machinery as list markers).
                        color = gpui::transparent_black();
                    }
                }
            }

            // Note anchors tint (wheat); diagnosis anchors get a quiet WAVY
            // squiggle in muted ink — the spellcheck idiom, so a tool mark
            // never reads as the writer's own straight underline (ctrl-u; the
            // one mark §2 keeps) — promoting to a tint when active. If a span
            // carries the writer's underline already, that straight line wins
            // (get_or_insert): their formatting outranks the tool's mark.
            // Selection composites over everything.
            for (r, active, is_diagnosis) in notes {
                if r.start <= w[0] && w[1] <= r.end {
                    if *is_diagnosis && !active {
                        // The AI's anchor mark wears the cool machine-voice ink
                        // (color language): a wavy blue squiggle, distinct from
                        // the writer's warm amber note tint.
                        underline.get_or_insert(UnderlineStyle {
                            color: Some(rgb(AI_ACCENT).into()),
                            thickness: px(1.),
                            wavy: true,
                        });
                        continue;
                    }
                    // The active band wears its layer's voice: a diagnosis lights
                    // up cool blue (matching its card + squiggle — the machine is
                    // pointing here), a writer note warm amber. A resting note
                    // keeps its faint amber tint; a resting diagnosis took the
                    // squiggle branch above and never reaches here.
                    if *is_diagnosis {
                        // The band keeps the squiggle as its lower border —
                        // same wave, same ink, same thickness as the resting
                        // mark, so promotion reads as the SAME mark lit up,
                        // not a different object (one mark family). The
                        // writer's own straight underline still outranks it
                        // (get_or_insert).
                        underline.get_or_insert(UnderlineStyle {
                            color: Some(rgb(AI_ACCENT).into()),
                            thickness: px(1.),
                            wavy: true,
                        });
                    }
                    if *is_diagnosis {
                        // The active diagnosis tint is a shaped element-paint
                        // path. Its run keeps only the existing squiggle.
                        continue;
                    }
                    let tint = if *active {
                        rgba(NOTE_TINT_ACTIVE)
                    } else {
                        rgba(NOTE_TINT)
                    };
                    content_bg = Some(match content_bg {
                        Some(bg) => blend_over(tint, bg),
                        None => tint,
                    });
                }
            }

            for r in matches {
                if r.start <= w[0] && w[1] <= r.end {
                    content_bg = Some(match content_bg {
                        Some(bg) => blend_over(rgba(FIND_MATCH_BG), bg),
                        None => rgba(FIND_MATCH_BG), // sage — distinct from wheat
                    });
                }
            }
            // Diff deletions: strikethrough, dimmed — Track Changes idiom.
            for r in dels {
                if r.start <= w[0] && w[1] <= r.end {
                    color = rgb(MUTED_COLOR).into();
                    strikethrough = Some(StrikethroughStyle {
                        color: Some(rgb(MUTED_COLOR).into()),
                        thickness: px(1.),
                    });
                }
            }

            let background = match (in_selection, content_bg) {
                (true, Some(bg)) => Some(blend_over(rgba(SELECTION_COLOR), bg).into()),
                (true, None) => Some(rgba(SELECTION_COLOR).into()),
                (false, Some(bg)) => Some(bg.into()),
                (false, None) => None,
            };

            TextRun {
                len: w[1] - w[0],
                font,
                color,
                background_color: background,
                underline,
                strikethrough,
            }
        })
        .collect()
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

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
        let perf_start = std::env::var_os("STROP_PERF").map(|_| Instant::now());
        // Ensure encoded-image handles exist for every Image block (the
        // actual decode is async inside GPUI's asset cache).
        let (image_ids, needed): (Vec<String>, Vec<String>) = {
            let editor = self.editor.read(cx);
            let mut ids = Vec::new();
            let mut missing = Vec::new();
            for kind in editor.doc.blocks().kinds() {
                if let BlockKind::Image { src, .. } = kind {
                    ids.push(src.clone());
                    if !editor.image_assets.contains_key(src) {
                        missing.push(src.clone());
                    }
                }
            }
            (ids, missing)
        };
        if !needed.is_empty() {
            self.editor.update_in_draw(cx, |editor| {
                for id in needed {
                    let Some(store) = &editor.store else { continue };
                    let Some(bytes) = store.get_asset(&id) else { continue };
                    let format = if id.ends_with(".png") {
                        gpui::ImageFormat::Png
                    } else if id.ends_with(".webp") {
                        gpui::ImageFormat::Webp
                    } else {
                        gpui::ImageFormat::Jpeg
                    };
                    editor
                        .image_assets
                        .insert(id, Arc::new(gpui::Image::from_bytes(format, bytes)));
                }
            });
        }

        // Clone handles out of the entity borrow before asking GPUI for their
        // async render state (`use_render_image` itself needs mutable `cx`).
        let keyed_images: Vec<(String, Option<Arc<gpui::Image>>)> = {
            let editor = self.editor.read(cx);
            image_ids
                .into_iter()
                .map(|src| {
                    let handle = editor.image_assets.get(&src).cloned();
                    (src, handle)
                })
                .collect()
        };
        let image_sizes = keyed_images
            .into_iter()
            .map(|(src, handle)| {
                let size = handle
                    .and_then(|image| image.use_render_image(window, cx))
                    .map(|render| {
                        let size = render.size(0);
                        (size.width.0, size.height.0)
                    });
                (src, size)
            })
            .collect();

        let editor = self.editor.read(cx);
        let style = window.text_style();
        let line_height = window.line_height();
        let paragraph_gap = line_height; // vertical rhythm: one full line
        let wrap_width = bounds.size.width;
        let viewport = document_viewport_height(bounds.size.height, editor.strip.open);

        let preview = editor.history_preview.clone();
        let in_history = preview.is_some();

        // --- Layout reuse fast-path ------------------------------------------
        // When the document, width, font and selection-highlight are unchanged
        // since the last paint, the laid-out paragraphs are byte-identical, so
        // there is no reason to re-materialize the text, re-project spans and
        // re-shape every block (the whole-document O(N) prepaint). Scroll,
        // cursor blink and collapsed-caret moves all land here — they touch
        // only the scroll offset and the caret quad, both recomputed below from
        // the carried-forward paragraphs. History preview opts out: its preview
        // text is not captured by the document revision. An image document does
        // NOT opt out — the two things `revision` misses about a picture are
        // both keyed instead: the async decode (`image_sizes`) and the §11
        // two-thirds-viewport height cap (`viewport_bits`).
        let has_images = editor
            .doc
            .blocks()
            .kinds()
            .iter()
            .any(|k| matches!(k, BlockKind::Image { .. }));
        let layout_key = LayoutKey {
            revision: editor.doc.revision(),
            width_bits: f32::from(wrap_width).to_bits(),
            viewport_bits: if has_images {
                f32::from(viewport).to_bits()
            } else {
                0
            },
            font_scale_bits: editor
                .config
                .font_size
                .map_or(1f32, |s| (s / 20.).clamp(0.6, 2.))
                .to_bits(),
            selection: {
                // Selection renders in history too: lifting a paragraph out
                // of a past revision is the surgical rescue, and a selection
                // you can't see fails the screenshot test (P6). The wash is
                // the writer's own — selecting is a live act on any text.
                let s = &editor.selected_range;
                (s.start != s.end).then_some((s.start, s.end))
            },
            marked: editor
                .marked_range
                .as_ref()
                .filter(|_| !in_history)
                .map(|m| (m.start, m.end)),
            find_query: if in_history {
                None
            } else if editor.palette_input.is_some() {
                match omni_mode(&editor.palette_query) {
                    (OmniMode::Find, rest) => Some(rest.to_string()),
                    _ => None,
                }
            } else {
                None
            },
            active_note: editor.focus.active_id(),
            scrap_flash: editor.arrival_flash.is_some(),
            scrap_words: editor.scraps_word_count(),
            grave_fingerprint: editor.grave_layout_fingerprint(),
            image_sizes,
            preview: in_history,
        };
        let can_reuse = !in_history
            && editor.last_frame.as_ref().is_some_and(|f| {
                f.bounds.size.width == wrap_width && f.layout_key == layout_key
            });
        if can_reuse {
            let cursor_offset = editor.cursor_offset();
            let cursor_affinity = editor.cursor_affinity_down;
            let cursor_blink_visible = editor.cursor_visible; // !in_history holds here
            let autoscroll = editor.autoscroll_request;
            let mut scroll_top = editor.scroll_top;
            // `editor`'s immutable borrow ends here (last use above); the
            // mutable update_in_draw below is then free to run.
            let (paragraphs, grave_lines, grave_section_top, seam_top, content_height) =
                self.editor.update_in_draw(cx, |ed| {
                    let f = ed
                        .last_frame
                        .as_mut()
                        .expect("can_reuse implies a stored frame");
                    (
                        std::mem::take(&mut f.paragraphs),
                        std::mem::take(&mut f.grave_lines),
                        f.grave_section_top,
                        f.seam_top,
                        f.content_height,
                    )
                });
            let max_scroll =
                (content_height + line_height + px(24.) - viewport).max(px(0.));
            scroll_top = scroll_top.clamp(px(0.), max_scroll);
            let cursor_pos = paragraphs
                .iter()
                .find(|p| cursor_offset <= p.range.end)
                .map(|par| {
                    let (line, x) =
                        par.position(cursor_offset - par.range.start, cursor_affinity);
                    (
                        point(x, par.top + par.text_top + par.line_height * (line as f32)),
                        par.line_height,
                    )
                });
            if autoscroll && let Some((pos, cursor_lh)) = cursor_pos {
                if pos.y < scroll_top {
                    scroll_top = pos.y;
                } else if pos.y + cursor_lh > scroll_top + viewport {
                    scroll_top = pos.y + cursor_lh - viewport;
                }
            }
            self.editor.update_in_draw(cx, |editor| {
                editor.scroll_top = scroll_top;
                editor.autoscroll_request = false;
            });
            let cursor = cursor_pos.and_then(|(pos, cursor_lh)| {
                let y = pos.y - scroll_top;
                if !cursor_blink_visible || y + cursor_lh <= px(0.) || y >= viewport {
                    return None;
                }
                Some(fill(
                    Bounds::new(bounds.origin + point(pos.x, y), size(px(2.), cursor_lh)),
                    rgb(TEXT_COLOR),
                ))
            });
            if let Some(start) = perf_start {
                eprintln!(
                    "strop-perf: prepaint {:?} (reuse, {} blocks)",
                    start.elapsed(),
                    paragraphs.len()
                );
            }
            return PrepaintState {
                paragraphs,
                grave_lines,
                grave_section_top,
                seam_top,
                cursor,
                line_height,
                scroll_top,
                content_height,
                layout_key,
            };
        }
        // --- End fast-path; full rebuild below -------------------------------

        let (text, diff_inserts, diff_deletes, preview_spans, preview_kinds) = match preview {
            Some(p) => (p.text, p.inserts, p.deletes, Some(p.spans_bytes), Some(p.kinds)),
            None => (editor.doc.text(), Vec::new(), Vec::new(), None, None),
        };
        // A selection MADE in the preview survives into history frames —
        // it's the surgical rescue (history-strip §3b: selection works and
        // RENDERS in a parked preview; `copy` slices the same source). A
        // collapsed caret is different: parking saves the LIVE caret byte
        // (`strip_save_live_locus`), and that offset means nothing against
        // reconstructed text — injected as a run cut it lands mid-multibyte-
        // char and trips the run-misalignment tripwire on every scrub frame.
        // So in history an empty selection contributes nothing to layout
        // (0..0), the same gate `marked` already wears; non-empty is
        // preview-domain by construction (park always collapses first).
        let selection = if in_history && editor.selected_range.is_empty() {
            0..0
        } else {
            editor.selected_range.clone()
        };
        let marked = if in_history {
            None
        } else {
            editor.marked_range.clone()
        };
        let cursor_offset = editor.cursor_offset();
        let cursor_affinity = editor.cursor_affinity_down;
        // No caret anywhere while the picture is selected (inline-images §4;
        // R3): the parked caret is origin memory, not a text position on
        // display. (The reuse fast-path above needs no twin gate — image
        // documents never take it, see `can_reuse`.)
        let cursor_blink_visible =
            editor.cursor_visible && !in_history && editor.image_sel_live().is_none();
        let mut scroll_top = editor.scroll_top;
        let autoscroll = editor.autoscroll_request;
        // Formatting spans, converted to byte ranges for this frame. In
        // history mode the preview carries its own, already projected
        // through the diff onto the merged text.
        let spans_bytes: Vec<(Range<usize>, InlineAttr)> = if let Some(spans) = preview_spans {
            spans
        } else {
            let rope = editor.doc.rope();
            editor
                .doc
                .spans()
                .spans()
                .iter()
                .map(|s| {
                    (
                        rope.char_to_byte(s.range.start)..rope.char_to_byte(s.range.end),
                        s.attr.clone(),
                    )
                })
                .collect()
        };

        let base_run = TextRun {
            len: 0,
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let font_scale = editor.config.font_size.map_or(1., |s| (s / 20.).clamp(0.6, 2.));
        let kinds: Vec<BlockKind> = if let Some(kinds) = preview_kinds {
            kinds
        } else {
            editor.doc.blocks().kinds().to_vec()
        };
        let line_ranges: Vec<Range<usize>> = strop_core::lines::ranges(&text).collect();
        let paragraph_texts: Vec<&str> =
            line_ranges.iter().map(|r| &text[r.clone()]).collect();
        let shaped_lists = shaped_list_paragraphs(&paragraph_texts, &kinds, true);
        // Painted footnote numbers, derived from ref order in this frame's
        // text (preview or live) — stored ids stay internal labels.
        let fn_numbers = {
            let refs: Vec<(usize, &str)> = spans_bytes
                .iter()
                .filter_map(|(r, attr)| match attr {
                    InlineAttr::FootnoteRef(id) => Some((r.start, id.as_str())),
                    _ => None,
                })
                .collect();
            footnote_numbers(&refs, &kinds)
        };
        let find_matches: Vec<Range<usize>> = if in_history {
            diff_inserts.clone() // inserts reuse the sage tint
        } else if editor.palette_input.is_some() {
            // Tint every match while the omnibox is in find mode — the live
            // preview the old bottom strip never gave.
            match omni_mode(&editor.palette_query) {
                (OmniMode::Find, rest) => editor.find_matches(rest),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        // Open-annotation anchors (byte ranges, active, is_diagnosis):
        // notes tint; diagnoses underline quietly until activated.
        let note_ranges: Vec<(Range<usize>, bool, bool)> = if in_history {
            Vec::new()
        } else {
            let rope = editor.doc.rope();
            editor
                .doc
                .notes()
                .open()
                .map(|n| {
                    (
                        rope.char_to_byte(n.range.start)..rope.char_to_byte(n.range.end),
                        editor.focus.active_id() == Some(n.id),
                        n.kind == NoteKind::Diagnosis,
                    )
                })
                .collect()
        };
        let image_handles: Vec<Option<Arc<gpui::Image>>> = kinds
            .iter()
            .map(|k| match k {
                BlockKind::Image { src, .. } => editor.image_assets.get(src).cloned(),
                _ => None,
            })
            .collect();
        let scale = window.scale_factor();

        // Scraps state captured while the `editor` borrow is still live (it
        // ends at the `prev` take below): the boundary WITH ITS ERA for the
        // pile face, the arrival-blink flag, and the graveyard entries for
        // the tail section (Bug B). A history/strip PREVIEW draws the past
        // state's OWN boundary read-only (time-persistence 5: past states
        // keep their own geometry); the live doc draws its own.
        let boundary = if in_history {
            editor
                .history_preview
                .as_ref()
                .and_then(|p| p.boundary)
        } else {
            editor.doc.boundary()
        };
        let scrap_flashing = editor.arrival_flash.is_some();
        let grave_render: Vec<GraveEntryView> = if in_history {
            Vec::new()
        } else {
            let entries = editor.doc.graveyard().entries();
            let newest_id = entries.last().map(|e| e.id);
            entries
                .iter()
                .rev() // newest-first for the view
                .map(|e| GraveEntryView {
                    id: e.id,
                    text: e.text.clone(),
                    origin_quote: e.origin_quote.clone(),
                    cut_unix: e.cut_unix,
                    words: e.words,
                    full: Some(e.id) == newest_id || editor.grave_expanded.contains(&e.id),
                    region: e.region,
                    whole_blocks: e.whole_blocks,
                })
                .collect()
        };

        // Previous frame's paragraphs, for per-block shaped-line reuse on this
        // rebuild: a block whose text, runs and metrics are unchanged keeps its
        // already-shaped line instead of re-shaping. This makes a full rebuild
        // after a run of reuse frames cheap WITHOUT depending on GPUI's own
        // two-frame line cache (which the reuse frames let go cold). Taken only
        // when the wrap width matches — a resize reflows every line. Safe here:
        // the immutable `editor` borrow's last use was the setup above; the
        // loop below reads only locals + `window`.
        let mut prev: Option<Vec<Option<ParagraphLayout>>> =
            self.editor.update_in_draw(cx, |editor| match &mut editor.last_frame {
                Some(f) if f.bounds.size.width == wrap_width => {
                    Some(std::mem::take(&mut f.paragraphs).into_iter().map(Some).collect())
                }
                _ => None,
            });
        // The Scraps geometry for this frame's text, ERA-AWARE (the live doc
        // is tail-era; a history/strip preview draws a past state's own
        // boundary read-only). `pile` is the inclusive block range of the
        // writer's pile; the seam row draws on the boundary block itself.
        let last_block = line_ranges.len() - 1;
        let (pile, seam_block, newest_block) = match boundary {
            Some((strop_core::document::BoundaryEra::Top, b)) => {
                (Some((0, b.saturating_sub(1))), Some(b), b.saturating_sub(1))
            }
            Some((strop_core::document::BoundaryEra::Tail, b)) => {
                (Some((b + 1, last_block)), Some(b), b + 1)
            }
            None => (None, None, usize::MAX),
        };
        // The seam row's live datum: the region's own word count, from THIS
        // frame's text (a preview counts its own past pile).
        let seam_row: Option<(gpui::ShapedLine, gpui::ShapedLine)> = seam_block.map(|_| {
            let (first, last) = pile.expect("a seam implies a pile range");
            // Count per line and sum — feeding the split lines as one chunk
            // stream would glue the last word of each line to the first of
            // the next (the newline separator was consumed by the split).
            let words: usize = paragraph_texts
                .iter()
                .enumerate()
                .filter(|(ix, _)| *ix >= first && *ix <= last)
                .map(|(_, l)| count_words([*l].into_iter()))
                .sum();
            // P11: the seam is the tail's ONE anchor — label + count at 12px
            // full ink, a step above the graveyard header's 11px muted, so
            // the returning eye lands on the living boundary, not the record.
            (
                grave_seg(window, "Scraps", 12., TEXT_COLOR, "PT Sans", false, false),
                grave_seg(
                    window,
                    format!("{} words", format_thousands(words)),
                    12.,
                    TEXT_COLOR,
                    "PT Sans",
                    false,
                    false,
                ),
            )
        });
        let mut paragraphs = Vec::new();
        let mut top = px(0.);
        let mut ordered_no = 0usize;
        let mut seam_row = seam_row; // moved into the boundary block below
        for (block_ix, &par_text) in paragraph_texts.iter().enumerate() {
            let kind = kinds.get(block_ix).cloned().unwrap_or_default();
            let mut bstyle = block_style_scaled(&kind, font_scale);
            // The pile face (08 §2; token audit A1): FULL ink at 0.8 size —
            // the writer's living scraps never wear the dead muted face; the
            // smaller size + the SCRAP_WASH region tint carry the register.
            let in_pile = pile.is_some_and(|(f, l)| block_ix >= f && block_ix <= l);
            let is_boundary = seam_block == Some(block_ix);
            if in_pile {
                bstyle.size = px((f32::from(bstyle.size) * 0.8).round());
                bstyle.line_height = px((f32::from(bstyle.line_height) * 0.8 / 2.).round() * 2.);
            }
            let seam = if is_boundary { seam_row.take() } else { None };
            if seam.is_some() {
                bstyle.extra_top += px(8.); // the mockup's air above the scrap line
                // The boundary is a structural row, not prose: compress its
                // line box so seam-to-pile reads like the mockup's 16px
                // padding, not two full paragraph gaps.
                bstyle.line_height = px(16.);
            }
            // The arrival blink: the NEWEST item — under the tail era that is
            // the first scrap (newest nearest the story, 08 §2).
            let scrap_flash = scrap_flashing && block_ix == newest_block && !par_text.is_empty();
            // The footnote-definition run at the document end reads as one
            // "Footnotes" section: a hairline rule sits above its first
            // block (H4). Detected by neighbour, not by kind alone.
            let section_rule = matches!(kind, BlockKind::FootnoteDef { .. })
                && block_ix > 0
                && !matches!(
                    kinds.get(block_ix - 1),
                    Some(BlockKind::FootnoteDef { .. })
                );
            let marker = match &kind {
                BlockKind::ListItem { ordered: false, .. } => {
                    ordered_no = 0;
                    Some(SharedString::from("•"))
                }
                BlockKind::ListItem { ordered: true, .. } => {
                    ordered_no += 1;
                    Some(SharedString::from(format!("{ordered_no}.")))
                }
                // The footnote's own number, visible while editing the
                // definition (the bottom zone only shows when the REF is
                // on-screen — the def line must carry its identity). The
                // painted number follows ref order, not the stored id.
                BlockKind::FootnoteDef { id } => {
                    ordered_no = 0;
                    let label = fn_numbers
                        .get(id)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| id.clone());
                    Some(SharedString::from(format!("{label}.")))
                }
                _ => {
                    ordered_no = 0;
                    None
                }
            };

            let mut block_font = base_run.font.clone();
            if let Some(family) = bstyle.family {
                block_font.family = family.into();
            }
            if let Some(weight) = bstyle.weight {
                block_font.weight = weight;
            }
            if bstyle.italic {
                block_font.style = FontStyle::Italic;
            }
            let block_base = TextRun {
                font: block_font,
                color: if bstyle.muted {
                    rgb(MUTED_COLOR).into()
                } else {
                    base_run.color
                },
                ..base_run.clone()
            };

            let range = line_ranges[block_ix].clone();
            let par_spans: Vec<(Range<usize>, InlineAttr)> = spans_bytes
                .iter()
                .filter(|(r, _)| r.start < range.end && range.start < r.end)
                .cloned()
                .collect();
            let par_notes: Vec<(Range<usize>, bool, bool)> = note_ranges
                .iter()
                .filter(|(r, _, _)| r.start < range.end && range.start < r.end)
                .cloned()
                .collect();
            let par_matches: Vec<Range<usize>> = find_matches
                .iter()
                .filter(|r| r.start < range.end && range.start < r.end)
                .cloned()
                .collect();
            let par_dels: Vec<Range<usize>> = diff_deletes
                .iter()
                .filter(|r| r.start < range.end && range.start < r.end)
                .cloned()
                .collect();
            // Superior figures to paint over the invisible carriers —
            // skipped for refs inside history-diff deletions, where the
            // carrier re-inks (muted, struck) and a painted number on top
            // would double up.
            let fn_marks: Vec<(usize, gpui::ShapedLine)> = par_spans
                .iter()
                .filter_map(|(r, attr)| {
                    let InlineAttr::FootnoteRef(id) = attr else {
                        return None;
                    };
                    if r.start < range.start || r.end > range.end {
                        return None;
                    }
                    if par_dels.iter().any(|d| d.start < r.end && r.start < d.end) {
                        return None;
                    }
                    let label = fn_numbers
                        .get(id)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| id.clone());
                    let label = SharedString::from(label);
                    let run = TextRun {
                        len: label.len(),
                        font: gpui::font("PT Serif"),
                        color: rgb(LINK_COLOR).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    // Shaped HERE, in prepaint: never shape during paint.
                    let shaped = window.text_system().shape_line(
                        label,
                        bstyle.size * 0.65,
                        &[run],
                        None,
                    );
                    Some((r.start - range.start, shaped))
                })
                .collect();
            let marker: Option<gpui::ShapedLine> = marker.map(|m| {
                let run = TextRun {
                    len: m.len(),
                    font: gpui::font("PT Serif"),
                    color: rgb(MUTED_COLOR).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window.text_system().shape_line(m, px(16.), &[run], None)
            });
            let runs = runs_for_paragraph(
                &range,
                par_text,
                &selection,
                marked.as_ref(),
                &par_spans,
                &par_notes,
                &par_matches,
                &par_dels,
                &block_base,
            );
            // Shaping feeds runs as byte windows: a run boundary off a char
            // boundary or a length mismatch silently corrupts glyphs.
            {
                let mut at = 0usize;
                let mut valid = true;
                for run in &runs {
                    if !par_text.is_char_boundary(at) {
                        valid = false;
                    }
                    at += run.len;
                }
                if at != par_text.len() || !valid {
                    eprintln!(
                        "strop-bug: run misalignment in block {block_ix}: runs sum {at} vs len {}, boundary-ok {valid}",
                        par_text.len()
                    );
                }
            }
            // Reuse the previous frame's shaped line when this block's text,
            // runs and metrics are unchanged (per-block layout reuse, matched by
            // index — a split/merge shifts indices and re-shapes from the edit
            // down). (text, runs, size, indent) is exactly the shape key, so a
            // match is byte-identical. `WrappedLine` isn't `Clone`, so the
            // matching slot is moved out of `prev`.
            let reused = match prev.as_mut().and_then(|v| v.get_mut(block_ix)) {
                Some(slot)
                    if slot.as_ref().is_some_and(|p| {
                        p.font_size == bstyle.size
                            && p.indent == bstyle.indent
                            && p.line.text.as_ref() == par_text
                            && p.runs == runs
                    }) =>
                {
                    slot.take()
                }
                _ => None,
            };
            let (line, boundaries) = if let Some(p) = reused {
                (p.line, p.boundaries)
            } else {
                let line = window
                    .text_system()
                    .shape_text(
                        SharedString::from(par_text.to_owned()),
                        bstyle.size,
                        &runs,
                        Some(wrap_width - bstyle.indent),
                        None,
                    )
                    .expect("shape_text failed")
                    .into_iter()
                    .next()
                    .expect("shape_text returned no lines");
                let boundaries: Vec<usize> = line
                    .wrap_boundaries()
                    .iter()
                    .map(|b| {
                        let run = &line.unwrapped_layout.runs[b.run_ix];
                        run.glyphs[b.glyph_ix].index
                    })
                    .collect();
                (line, boundaries)
            };
            top += bstyle.extra_top;
            // Breathing room above the Footnotes section rule (H4).
            if section_rule {
                top += px(24.);
            }
            let text_height = line.size(bstyle.line_height).height;
            let image = image_handles[block_ix].clone().and_then(|handle| {
                let render = handle.use_render_image(window, cx)?;
                let dev = render.size(0);
                // Crisp at this DPI; the §11 law caps to the column width
                // AND to two-thirds of the viewport, proportional — which
                // is why image documents key their layout on the viewport
                // height (`LayoutKey::viewport_bits`).
                let (w, h) = image_display_size(
                    (dev.width.0 as f32 / scale, dev.height.0 as f32 / scale),
                    f32::from(wrap_width),
                    f32::from(viewport),
                );
                Some((render, gpui::size(px(w), px(h))))
            });
            let is_image = matches!(kind, BlockKind::Image { .. });
            // The image block's vertical anatomy (inline-images §11): the
            // picture on top, a small gap, then the caption line — under,
            // never on (the old paint at the shared origin was the typover,
            // and it died this round). An EMPTY caption adds no height at
            // all (§3: no chrome, no placeholder, no geometry — its caret
            // borrows the block's bottom margin, sized below).
            let (text_top, height) = if is_image {
                let picture_h = image
                    .as_ref()
                    .map(|(_, sz)| sz.height)
                    .unwrap_or(px(56.)); // decoding placeholder
                let text_top = picture_h + px(IMAGE_CAPTION_GAP);
                if par_text.is_empty() {
                    (text_top, picture_h)
                } else {
                    (text_top, text_top + text_height)
                }
            } else {
                (px(0.), text_height)
            };
            paragraphs.push(ParagraphLayout {
                line,
                range: range.clone(),
                boundaries,
                top,
                height,
                line_height: bstyle.line_height,
                indent: bstyle.indent,
                bg: bstyle.bg,
                quote_rule: bstyle.quote_rule,
                section_rule,
                scrap_wash: in_pile,
                wash_edges: pile.map_or((false, false), |(f, l)| {
                    (block_ix == f, block_ix == l)
                }),
                seam,
                scrap_flash,
                marker,
                fn_marks,
                font_size: bstyle.size,
                image,
                text_top,
                centered: bstyle.centered,
                runs,
                active_diagnosis: note_ranges.iter().find_map(|(note, active, diagnosis)| {
                    if !*active || !*diagnosis {
                        return None;
                    }
                    let start = note.start.max(range.start);
                    let end = note.end.min(range.end);
                    // then (not then_some): the subtraction must stay lazy —
                    // a note wholly before this paragraph underflows it.
                    (start < end).then(|| start - range.start..end - range.start)
                }),
            });
            // The pile keeps a tighter vertical rhythm (the mockup's
            // ~0.95em item spacing): its blank separator lines are honest
            // text, so the gap halves instead.
            top += height
                + if in_pile {
                    px((f32::from(paragraph_gap) * 0.5 / 2.).round() * 2.)
                } else if matches!(kind, BlockKind::ListItem { .. })
                    && matches!(kinds.get(block_ix + 1), Some(BlockKind::ListItem { .. }))
                {
                    paragraph_gap * 0.25
                } else if let Some(gap) =
                    shaped_list_gap(&paragraph_texts, &shaped_lists, block_ix)
                {
                    match gap {
                        ShapedListGap::Solid => paragraph_gap * 0.25,
                        ShapedListGap::Blank => {
                            px((f32::from(paragraph_gap) * 0.5 / 2.).round() * 2.)
                        }
                    }
                } else if !is_image && strop_core::lines::is_hard_break(&text, range.end) {
                    // A new line of the same paragraph: no paragraph gap.
                    px(0.)
                } else if is_image && par_text.is_empty() {
                    // The empty caption slot's borrowed margin (§3): must
                    // hold one caption caret — a no-op at the default
                    // scale, where 6 + 22 is exactly the paragraph gap.
                    px(image_gap_below(
                        f32::from(paragraph_gap),
                        f32::from(bstyle.line_height),
                    ))
                } else {
                    paragraph_gap
                };
        }

        // `top` has accumulated one trailing gap past the last paragraph.
        let manuscript_bottom = top - paragraph_gap;
        // The scrap line's doc-space top, for the Scraps chip's hide gate.
        let seam_top = paragraphs.iter().find(|p| p.seam.is_some()).map(|p| p.top);
        // The graveyard tail section (Bug B) lives in the scroll flow, after the
        // last block — so `content_height` (and thus max_scroll) grows to reach
        // it. `grave_section_top` records the header's doc-space y for the
        // footer bar's hide-when-visible gate.
        let (grave_lines, grave_section_top, content_height) = if grave_render.is_empty() {
            (Vec::new(), None, manuscript_bottom)
        } else {
            let section_top = manuscript_bottom + px(GRAVE_SECTION_GAP);
            let (lines, bottom) =
                shape_grave_section(window, &grave_render, wrap_width, section_top);
            (lines, Some(section_top), bottom)
        };
        let max_scroll =
            (content_height + line_height + px(24.) - viewport).max(px(0.));
        scroll_top = scroll_top.clamp(px(0.), max_scroll);

        // Cursor position in document space (needed for autoscroll + quad).
        // `text_top` rides in: a caret entering a caption under a tall
        // picture must scroll to where the caption actually IS, not to the
        // picture's origin (inline-images §3 — never revealed below the
        // fold).
        let cursor_pos = paragraphs
            .iter()
            .find(|p| cursor_offset <= p.range.end)
            .map(|par| {
                let (line, x) = par.position(cursor_offset - par.range.start, cursor_affinity);
                (
                    point(x, par.top + par.text_top + par.line_height * (line as f32)),
                    par.line_height,
                )
            });

        if autoscroll && let Some((pos, cursor_lh)) = cursor_pos {
            if pos.y < scroll_top {
                scroll_top = pos.y;
            } else if pos.y + cursor_lh > scroll_top + viewport {
                scroll_top = pos.y + cursor_lh - viewport;
            }
        }

        // A strip navigation's one-shot reveal (§3a): now that the PARKED
        // moment's own paragraphs exist, land the requested byte a third
        // down the viewport — computing this at click time read the previous
        // moment's geometry.
        // Gated on the preview: a reveal is meaningless against the live
        // page (every exit clears it; this keeps the worst case impossible).
        let reveal = {
            let editor = self.editor.read(cx);
            editor.history_preview.is_some().then_some(editor.strip_reveal_byte).flatten()
        };
        if let Some(byte) = reveal
            && let Some(par) = paragraphs.iter().find(|p| byte <= p.range.end)
        {
            let (line, _) = par.position(byte.saturating_sub(par.range.start), false);
            let y = par.top + par.text_top + par.line_height * (line as f32);
            scroll_top = (y - viewport / 3.)
                .clamp(px(0.), (content_height + line_height - viewport).max(px(0.)));
        }

        // Write the clamped/adjusted scroll back; no notify needed, we're
        // mid-frame and painting with this exact value.
        self.editor.update_in_draw(cx, |editor| {
            editor.scroll_top = scroll_top;
            editor.autoscroll_request = false;
            editor.strip_reveal_byte = None;
        });

        let cursor = cursor_pos.and_then(|(pos, cursor_lh)| {
            let y = pos.y - scroll_top;
            if !cursor_blink_visible || y + cursor_lh <= px(0.) || y >= viewport {
                return None;
            }
            Some(fill(
                Bounds::new(bounds.origin + point(pos.x, y), size(px(2.), cursor_lh)),
                rgb(TEXT_COLOR),
            ))
        });

        if let Some(start) = perf_start {
            eprintln!(
                "strop-perf: prepaint {:?} ({} blocks)",
                start.elapsed(),
                paragraphs.len()
            );
        }

        PrepaintState {
            paragraphs,
            grave_lines,
            grave_section_top,
            seam_top,
            cursor,
            line_height,
            scroll_top,
            content_height,
            layout_key,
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
        let (focus_handle, para_flash, grave_flashing, image_sel_block, drop_rule_y) = {
            let ed = self.editor.read(cx);
            (
                ed.focus_handle.clone(),
                ed.para_flash.map(|(c, _)| ed.doc.char_to_byte(c.min(ed.doc.rope().len_chars()))),
                ed.grave_flash.is_some(),
                ed.image_sel_live().map(|s| s.block),
                // §7: the rule paints only while a drag is actually over
                // the window — Exited drops active_drag, and with it the
                // rule, even before the sweep in on_mouse_move runs.
                ed.drop_gap
                    .filter(|_| cx.has_active_drag())
                    .map(|(_, y)| y),
            )
        };
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );


        let line_height = prepaint.line_height;
        let scroll_top = prepaint.scroll_top;
        let viewport = document_viewport_height(
            bounds.size.height,
            self.editor.read(cx).strip.open,
        );
        for (par_ix, par) in prepaint.paragraphs.iter().enumerate() {
            let y = par.top - scroll_top;
            // The wash tile bleeds one paragraph gap above its block (tiles
            // must join), so cull with that much grace on both edges: a block
            // just past the bottom still paints the tile that covers the gap
            // above it.
            if y + par.height + line_height <= px(0.) || y - line_height >= viewport {
                continue; // outside the viewport
            }
            // Scraps decorations (08 §2). The region wash FIRST — the ground
            // everything else sits on: SCRAP_WASH over the measure plus a
            // ~14px bleed, tiled per block (each tile covers the gap above
            // itself) so the pile reads as ONE washed region — and never
            // viewport-wide: at 1600pt a full-width band would run under the
            // margin lane and change every card's ground.
            if par.scrap_wash {
                // The tile's upward bleed covers exactly the pile's own
                // (halved) gap, so tiles join without ever painting over the
                // previous block's text.
                let pile_gap = px((f32::from(line_height) * 0.5 / 2.).round() * 2.);
                let wash_top = y - if par.wash_edges.0 { px(16.) } else { pile_gap };
                let wash_bottom =
                    y + par.height + if par.wash_edges.1 { px(10.) } else { px(0.) };
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(-14.), wash_top),
                        size(bounds.size.width + px(28.), wash_bottom - wash_top),
                    ),
                    rgb(SCRAP_WASH),
                ));
            }
            // Kind decorations: code-block panel, quote rule, list markers.
            if let Some(bg) = par.bg {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(-8.), y - px(6.)),
                        size(bounds.size.width + px(16.), par.height + px(12.)),
                    ),
                    bg,
                ));
            }
            if par.quote_rule {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(10.), y),
                        size(px(3.), par.height),
                    ),
                    rgb(RULE_COLOR),
                ));
            }
            // The Footnotes section rule (H4): a hairline across the column,
            // floated in the gap above the first definition block.
            if par.section_rule {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(0.), y - px(13.)),
                        size(bounds.size.width, px(1.)),
                    ),
                    rgb(RULE_COLOR),
                ));
            }
            // The arrival blink (destination receipt, seam on screen): the
            // landed block pulses once in the ONE warm (ARRIVAL_FLASH), over
            // the wash, behind the text.
            if par.scrap_flash {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(-6.), y - px(3.)),
                        size(bounds.size.width + px(12.), par.height + px(6.)),
                    ),
                    rgba(ARRIVAL_FLASH),
                ));
            }
            // The scrap line (08 §2): quiet label · hairline · the region's
            // live word count, riding the measure at every width — centred at
            // 1600, left at 800, count right-aligned to the measure so the
            // seam arithmetic reads on one axis (surfaces-attention 9).
            if let Some((label, count)) = &par.seam {
                let mid = y + par.height / 2.;
                let lw = label.width();
                let cw = count.width();
                label
                    .paint(bounds.origin + point(px(0.), y), par.height, TextAlign::Left, None, window, cx)
                    .ok();
                count
                    .paint(
                        bounds.origin + point(bounds.size.width - cw, y),
                        par.height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
                let rule_w = (bounds.size.width - cw - lw - px(20.)).max(px(0.));
                window.paint_quad(fill(
                    Bounds::new(bounds.origin + point(lw + px(10.), mid), size(rule_w, px(1.))),
                    rgb(RULE_COLOR),
                ));
            }
            // The originflash / put-back paragraph blink (Bug B): tint the block
            // the caret was sent to. Painted live from `para_flash`, so it clears
            // next frame without a layout rebuild.
            if para_flash.is_some_and(|b| par.range.start <= b && b <= par.range.end) {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(-6.), y - px(3.)),
                        size(bounds.size.width + px(12.), par.height + px(6.)),
                    ),
                    rgba(SELECTION_COLOR),
                ));
            }
            // The picture paints first, centered in the measure (matching
            // the cold-read page's box), and the block's text line — the
            // caption — lays out BELOW it at `text_top` (inline-images
            // §11: under, never on; the old shared-origin paint was the
            // typover). An empty caption paints nothing: no chrome, no
            // placeholder (§3).
            if let Some((render, sz)) = &par.image {
                let img_x =
                    par.indent + ((bounds.size.width - par.indent - sz.width) / 2.).max(px(0.));
                if let Err(e) = window.paint_image(
                    Bounds::new(bounds.origin + point(img_x, y), *sz),
                    Corners::default(),
                    render.clone(),
                    0,
                    false,
                ) {
                    eprintln!("strop: paint image: {e}");
                }
            }
            if let Some(shaped) = &par.marker {
                shaped
                    .paint(
                        bounds.origin + point(par.indent - px(24.), y + px(2.)),
                        par.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }
            let origin = bounds.origin + point(par.indent, y + par.text_top);
            // Centered captions align in paint with the SAME math the x
            // translators mirror (`center_shift`), so glyphs, wash and
            // caret agree to the pixel.
            let align = if par.centered { TextAlign::Center } else { TextAlign::Left };
            if let Some(active) = &par.active_diagnosis {
                let layout = &par.line.unwrapped_layout;
                let padding_top =
                    (par.line_height - layout.ascent - layout.descent) / 2.;
                let underline_in_line = padding_top + layout.ascent + layout.descent * 0.618;
                let first = par.line_of(active.start, true);
                let last = par.line_of(active.end, false);
                for line in first..=last {
                    let start = active.start.max(par.line_start(line));
                    let end = active.end.min(par.line_end(line));
                    paint_diagnosis_band(
                        bounds.origin,
                        y + par.text_top + par.line_height * (line as f32),
                        y + par.text_top + par.line_height * (line as f32)
                            + underline_in_line,
                        par.x_for(start, line),
                        par.x_for(end, line),
                        window,
                    );
                }
            }
            par.line
                .paint_background(origin, par.line_height, align, None, window, cx)
                .expect("paint_background failed");
            par.line
                .paint(origin, par.line_height, align, None, window, cx)
                .expect("paint failed");
            // Footnote refs as painted superior figures (DESIGN
            // §2-footnotes): ~65% of the block size, baseline raised ~35%
            // of the font size so the top lands near cap height, accent
            // ink — size signals "footnote", color "interactive". The
            // transparent carrier under it keeps the advance.
            for (local, shaped) in &par.fn_marks {
                let line_ix = par.line_of(*local, true);
                let x = par.x_for(*local, line_ix);
                // paint() centers ascent+descent inside line_height;
                // cancel that and put the small baseline 35% of the font
                // size above the body baseline.
                let body = &par.line.unwrapped_layout;
                let body_baseline =
                    (par.line_height - body.ascent - body.descent) / 2. + body.ascent;
                let small_baseline =
                    (par.line_height - shaped.ascent - shaped.descent) / 2. + shaped.ascent;
                let dy = body_baseline - small_baseline - par.font_size * 0.35;
                let line_y = y + par.text_top + par.line_height * (line_ix as f32);
                shaped
                    .paint(
                        bounds.origin + point(x, line_y + dy),
                        par.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }
            // The picture-selected wash (inline-images §4): warm amber over
            // the WHOLE block — pixels and caption line together, because
            // the block is the unit every verb acts on (what is washed is
            // what goes, P6). Painted OVER the block's own paint: an
            // under-wash would vanish behind the opaque picture, and a
            // still that hides the blast radius lies. Same warm family as
            // prose selection (SELECTION_COLOR — the writer owns it).
            if image_sel_block == Some(par_ix) {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(-6.), y - px(3.)),
                        size(bounds.size.width + px(12.), par.height + px(6.)),
                    ),
                    rgba(SELECTION_COLOR),
                ));
            }
        }

        // The graveyard tail section (Bug B): drawn after the last block, in the
        // scroll flow. Read-only — dimmed cut text, a section header, the verbs.
        for gl in &prepaint.grave_lines {
            let y = gl.top - scroll_top;
            if y + gl.height <= px(0.) || y >= viewport {
                continue; // culled
            }
            if gl.header {
                // A flash tint on a fresh cut (live) — the one arrival warm.
                if grave_flashing {
                    window.paint_quad(fill(
                        Bounds::new(
                            bounds.origin + point(px(-6.), y - px(3.)),
                            size(bounds.size.width + px(12.), gl.height + px(6.)),
                        ),
                        rgba(ARRIVAL_FLASH),
                    ));
                }
                // The mockup's 3px STALE slab after the label (.gyhead) — the
                // record's own boundary, deliberately QUIETER than the seam's
                // full-ink hairline row (P11: the graveyard header
                // subordinates; the seam is the tail's one anchor).
                let label_w = gl.segments.first().map_or(px(0.), |(x, s)| *x + s.width());
                let mid = y + gl.height / 2. - px(1.);
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(label_w + px(10.), mid),
                        size((bounds.size.width - label_w - px(10.)).max(px(0.)), px(3.)),
                    ),
                    rgb(STALE_BG),
                ));
            }
            if gl.left_rule {
                window.paint_quad(fill(
                    Bounds::new(bounds.origin + point(px(0.), y), size(px(3.), gl.height)),
                    rgb(STALE_BG),
                ));
            }
            for (x, shaped) in &gl.segments {
                shaped
                    .paint(bounds.origin + point(*x, y), gl.line_height, TextAlign::Left, None, window, cx)
                    .ok();
            }
            if let Some((x, wrapped)) = &gl.body {
                wrapped
                    .paint(bounds.origin + point(*x, y), gl.line_height, TextAlign::Left, None, window, cx)
                    .ok();
            }
            // Record verbs wear one whisper dress (token audit A5): muted ink
            // with a DOTTED underline — painted as dashes (gpui runs have no
            // dotted style). Expand hits are whole receded rows, not verbs.
            for (rect, action) in &gl.hits {
                if matches!(action, GraveAction::Expand(_)) {
                    continue;
                }
                let uy = rect.origin.y - scroll_top + rect.size.height - px(5.);
                let mut dx = rect.origin.x;
                let end = rect.origin.x + rect.size.width;
                while dx < end {
                    window.paint_quad(fill(
                        Bounds::new(
                            bounds.origin + point(dx, uy),
                            size(px(1.5).min(end - dx), px(1.)),
                        ),
                        rgb(MUTED_COLOR),
                    ));
                    dx += px(4.);
                }
            }
        }

        // The §7 insertion rule: a quiet 2px warm hairline across the
        // measure at the drag-over gap — the still reads as "it will land
        // here" (P6). Warm: the drop is the writer's own hand.
        if let Some(gap_y) = drop_rule_y {
            let y = gap_y - scroll_top;
            if y > px(-4.) && y < viewport + px(4.) {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(0.), y - px(1.)),
                        size(bounds.size.width, px(2.)),
                    ),
                    rgb(ACTIVE_BORDER),
                ));
            }
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        let paragraphs = std::mem::take(&mut prepaint.paragraphs);
        let grave_lines = std::mem::take(&mut prepaint.grave_lines);
        let grave_section_top = prepaint.grave_section_top;
        let seam_top = prepaint.seam_top;
        let content_height = prepaint.content_height;
        let layout_key = prepaint.layout_key.clone();
        // Overlays (margin lane, AI card/idle hint, selection popover)
        // position themselves from `last_frame` — the PREVIOUS paint's
        // geometry. When this paint's geometry differs (window resize,
        // output scale change, panel reflow), they just rendered against
        // stale numbers and nothing else would schedule a repaint — the
        // wflip.sh plain-fixture failure: the idle hint stuck at the old
        // column edge after a scale flip. Request one follow-up frame;
        // the notify is deferred to after this draw (never mid-draw — the
        // 2026-06-12 corruption rule), and it converges: the next paint
        // sees identical geometry and schedules nothing.
        let geometry_changed = self
            .editor
            .read(cx)
            .last_frame
            .as_ref()
            .is_none_or(|f| f.bounds != bounds || f.scroll_top != scroll_top);
        if geometry_changed {
            window.request_animation_frame();
        }
        self.editor.update_in_draw(cx, |editor| {
            editor.last_frame = Some(TextFrame {
                bounds,
                line_height,
                scroll_top,
                viewport_height: viewport,
                content_height,
                paragraphs,
                grave_lines,
                grave_section_top,
                seam_top,
                layout_key,
            });
        });
    }
}
