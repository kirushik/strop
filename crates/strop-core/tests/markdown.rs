//! Markdown there and back: what a writer exports and opens again is
//! what they wrote. The state machine in model.rs keeps to a gentle
//! alphabet; this one is made of the characters Markdown acts on.
//!
//! What Markdown has no way to say, and so is not asked for here: a
//! blank paragraph, spaces at the end of a line, and formatting that
//! covers nothing but spaces.

use proptest::prelude::*;

use strop_core::document::{BlockKind, BlockMap, InlineAttr, SpanSet};
use strop_core::markdown::{from_markdown, to_markdown};

fn there_and_back(text: &str, spans: &SpanSet, kinds: &[BlockKind]) -> (String, SpanSet, Vec<BlockKind>, String) {
    let md = to_markdown(text, spans, &BlockMap::from_kinds(kinds.to_vec()));
    let (text2, spans2, blocks2) = from_markdown(&md);
    (text2, spans2, blocks2.kinds().to_vec(), md)
}

#[track_caller]
fn survives(text: &str, kinds: &[BlockKind]) {
    let (text2, spans2, kinds2, md) = there_and_back(text, &SpanSet::default(), kinds);
    assert_eq!(text2, text, "the words changed; md: {md:?}");
    assert_eq!(kinds2, kinds, "the kinds changed; md: {md:?}");
    assert!(spans2.spans().is_empty(), "formatting out of nowhere; md: {md:?}");
}

const P: BlockKind = BlockKind::Paragraph;
fn item(ordered: bool, depth: u8) -> BlockKind {
    BlockKind::ListItem { ordered, depth }
}

#[test]
fn words_that_look_like_markup_stay_words() {
    for line in [
        "# not a heading", "#", "- not a bullet", "-", "---", "+ plus", "> said she",
        "1. January", "1986. A good year", "3) third", "```", "~~~", "===", "***",
        "    four spaces in", "\ta tab in", "the <u> tag", "<b>bold</b>", "<!-- aside -->",
        "a < b > c", "&amp; and &#35;", "AT&T", "[link](to)", "[^1]", "![x](y)", "a | b", "| - |",
        "<https://e.example>", "C:\\new", "ends with a backslash\\", "==loud==", "a == b == c",
        "# closing #",
    ] {
        survives(line, &[P]);
        survives(line, &[BlockKind::Heading(2)]);
        survives(line, &[BlockKind::Blockquote]);
        survives(line, &[item(false, 0)]);
        survives(line, &[BlockKind::CodeBlock { info: String::new() }]);
        survives(&format!("above\u{2028}{line}"), &[P, P]);
    }
}

#[test]
fn nested_lists_keep_their_depth() {
    survives(
        "one\nunder\ntwo\nfirst\nsecond\nthree",
        &[item(true, 0), item(false, 1), item(true, 0), item(true, 1), item(true, 1), item(true, 0)],
    );
    let long: Vec<String> = (0..12).map(|i| format!("i{i}")).collect();
    let mut kinds = vec![item(true, 0); 12];
    kinds[10] = item(false, 1);
    survives(&long.join("\n"), &kinds);
    // An empty nested bullet must not underline its parent into a heading.
    survives("one\n\nafter", &[item(false, 0), item(false, 1), item(false, 0)]);
    // Nor may the blank line that prevents it cut an empty parent off.
    survives("\n\nunder", &[item(true, 0), item(false, 1), item(false, 1)]);
    survives("\n\nafter", &[item(false, 0), item(true, 1), item(false, 0)]);
}

#[test]
fn hard_breaks_hold_wherever_a_line_can_break() {
    survives("roses\u{2028}violets", &[BlockKind::Blockquote, BlockKind::Blockquote]);
    survives("roses\u{2028}violets\nnext", &[item(true, 0), item(true, 0), item(true, 0)]);
    let def = BlockKind::FootnoteDef { id: "1".into() };
    survives("roses\u{2028}violets", &[def.clone(), def]);
    survives("a\u{2028}\u{2028}b", &[P, P, P]);
    // A break with nothing after it is dropped, never left as a backslash.
    let (text, ..) = there_and_back("a\u{2028}\nb", &SpanSet::default(), &[P, P, P]);
    assert_eq!(text, "a\nb");
}

#[test]
fn a_two_paragraph_footnote_stays_one_footnote() {
    let def = BlockKind::FootnoteDef { id: "1".into() };
    let mut spans = SpanSet::default();
    spans.add(1..2, InlineAttr::FootnoteRef("1".into()));
    let (text, _, kinds, md) =
        there_and_back("a1\nfirst\nsecond", &spans, &[P, def.clone(), def.clone()]);
    assert_eq!(text, "a1\nfirst\nsecond", "md: {md:?}");
    assert_eq!(kinds, [P, def.clone(), def]);
}

#[test]
fn code_keeps_every_character() {
    let code = |info: &str| BlockKind::CodeBlock { info: info.into() };
    survives("```\nin a fence\n````", &[code("md"), code("md"), code("md")]);
    survives("a\nb", &[code("rust"), code("sh")]);
    survives("", &[code("")]);
    for line in ["a*b_c", "`tick`", "a``b", " spaced ", " \t ", "\\n", "x == y == z", "<u>"] {
        let mut spans = SpanSet::default();
        let n = line.chars().count();
        spans.add(1..1 + n, InlineAttr::Code);
        let text = format!("x{line}y");
        let (text2, spans2, _, md) = there_and_back(&text, &spans, &[P]);
        assert_eq!(text2, text, "md: {md:?}");
        assert!(spans2.covers(1..1 + n, &InlineAttr::Code), "md: {md:?}");
    }
}

#[test]
fn links_keep_their_address() {
    for href in [
        "https://e.example/a_(b)", "with space.md", "a<b>c", "x?a==1&b==2", "x?a=1&copy;=2",
        "back\\_slash", "",
    ] {
        let mut spans = SpanSet::default();
        spans.add(0..4, InlineAttr::Link(href.into()));
        let (text, spans2, _, md) = there_and_back("here", &spans, &[P]);
        assert_eq!(text, "here", "md: {md:?}");
        assert!(spans2.covers(0..4, &InlineAttr::Link(href.into())), "{href:?} md: {md:?}");
    }
}

/// "[`a]:`](…)" at the head of a paragraph is the definition of an address,
/// which is never shown.
#[test]
fn a_link_that_looks_like_a_definition_is_shown() {
    let mut spans = SpanSet::default();
    spans.add(0..4, InlineAttr::Code);
    spans.add(0..4, InlineAttr::Link("https://e.example/x".into()));
    let (text, spans2, _, md) = there_and_back("aa]:", &spans, &[P]);
    assert_eq!(text, "aa]:", "md: {md:?}");
    assert!(spans2.covers(0..4, &InlineAttr::Code), "md: {md:?}");
}

#[test]
fn text_around_a_picture_stays_text() {
    let (text, _, blocks) = from_markdown("before ![alt](a.png \"cap\") after\n\nnext\n");
    assert_eq!(text, "before \ncap\nafter\nnext");
    assert!(matches!(blocks.kinds()[1], BlockKind::Image { .. }));
    assert_eq!(blocks.kinds()[2], P);
    let picture = BlockKind::Image { src: "a (1).png".into(), alt: "x".into() };
    survives("above\nthe caption\nbelow", &[P, picture.clone(), P]);
    survives("1986. Paris", &[picture]);
}

#[test]
fn foreign_tables_and_html_keep_their_lines() {
    let (text, _, blocks) = from_markdown("intro\n\n| a | b |\n| - | - |\n| c | d |\n\nafter\n");
    assert_eq!(text, "intro\n| a | b |\u{2028}| - | - |\u{2028}| c | d |\nafter");
    assert_eq!(blocks.kinds().len(), 5);
    let (text, _, blocks) = from_markdown("intro\n\n<div>\nhello\n</div>\n\nafter\n");
    assert_eq!(text, "intro\n<div>\u{2028}hello\u{2028}</div>\nafter");
    assert_eq!(blocks.kinds().len(), 5);
}

#[test]
fn a_lone_tag_is_not_swallowed() {
    assert_eq!(from_markdown("the <i> tag and </u>").0, "the <i> tag and </u>");
    let (text, spans, _) = from_markdown("a <b>loud</b> word<br>below");
    assert_eq!(text, "a loud word\u{2028}below");
    assert!(spans.covers(2..6, &InlineAttr::Strong));
}

#[test]
fn windows_line_ends_import_like_any_other() {
    let unix = "# T\n\n```\na\nb\n```\n\n- x\n- y\n\np  \nq\n";
    let (a, _, ka) = from_markdown(unix);
    let (b, _, kb) = from_markdown(&unix.replace('\n', "\r\n"));
    assert_eq!(a, "T\na\nb\nx\ny\np\u{2028}q");
    assert_eq!((a, ka.kinds()), (b, kb.kinds()));
}

fn kind() -> impl Strategy<Value = BlockKind> {
    prop_oneof![
        5 => Just(P),
        1 => (1u8..=6).prop_map(BlockKind::Heading),
        2 => Just(BlockKind::Blockquote),
        4 => (any::<bool>(), 0u8..2).prop_map(|(o, d)| item(o, d)),
        1 => Just(BlockKind::FootnoteDef { id: "?".into() }),
        2 => prop_oneof![Just(""), Just("rust")]
            .prop_map(|i| BlockKind::CodeBlock { info: i.into() }),
        1 => Just(BlockKind::Image { src: "asset:a.png".into(), alt: "a]*b".into() }),
    ]
}

/// Mostly the characters that mean something to Markdown.
fn line() -> impl Strategy<Value = String> {
    let c = prop_oneof![
        6 => prop_oneof![Just('a'), Just('b'), Just('ж'), Just('1')],
        2 => Just(' '),
        6 => proptest::sample::select("*_`~=[]()<>#+-.!&;:|\\/\"'\t".chars().collect::<Vec<_>>()),
        1 => Just('🦀'),
    ];
    proptest::collection::vec(c, 1..12)
        .prop_map(|v| v.into_iter().collect::<String>().trim_end().to_owned())
        .prop_filter("a blank paragraph", |l| !l.is_empty())
}

fn attr() -> impl Strategy<Value = InlineAttr> {
    prop_oneof![
        Just(InlineAttr::Strong),
        Just(InlineAttr::Emphasis),
        Just(InlineAttr::Strikethrough),
        Just(InlineAttr::Underline),
        Just(InlineAttr::Highlight),
        Just(InlineAttr::Code),
        Just(InlineAttr::Link("https://e.example/x".into())),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]
    #[test]
    fn what_goes_out_comes_back(
        model in proptest::collection::vec((kind(), line(), any::<bool>()), 1..6),
        seeds in proptest::collection::vec((0usize..60, 1usize..12, attr()), 0..4),
    ) {
        let mut kinds: Vec<BlockKind> = model.iter().map(|(k, ..)| k.clone()).collect();
        let mut text = String::new();
        for ix in 0..kinds.len() {
            let above = ix.checked_sub(1).map(|ix| kinds[ix].clone());
            match (&mut kinds[ix], &above) {
                // Nested in something, or not nested.
                (BlockKind::ListItem { .. }, Some(BlockKind::ListItem { .. })) => {}
                (BlockKind::ListItem { depth, .. }, _) => *depth = 0,
                (BlockKind::FootnoteDef { id }, Some(BlockKind::FootnoteDef { id: same })) =>
                    *id = same.clone(),
                (BlockKind::FootnoteDef { id }, _) => *id = ix.to_string(),
                _ => {}
            }
            let holds = matches!(kinds[ix], P | BlockKind::Blockquote
                | BlockKind::ListItem { .. } | BlockKind::FootnoteDef { .. });
            if ix > 0 {
                let hard = model[ix].2 && holds && above.as_ref() == Some(&kinds[ix]);
                text.push(if hard { '\u{2028}' } else { '\n' });
            }
            text.push_str(&model[ix].1);
        }
        let len = text.chars().count();
        let mut spans = SpanSet::default();
        for (at, n, attr) in seeds {
            let (s, e) = (at.min(len), (at + n).min(len));
            if s < e {
                spans.add(s..e, attr);
            }
        }
        let (text2, spans2, kinds2, md) = there_and_back(&text, &spans, &kinds);
        prop_assert_eq!(&text2, &text, "words; md: {:?}", md);
        prop_assert_eq!(&kinds2, &kinds, "kinds; md: {:?}", md);
        // Formatting, character by character, outside code blocks (raw by
        // nature) and leaving spaces out of it.
        let blocks = BlockMap::from_kinds(kinds);
        let (mut line, mut rows) = (0, Vec::new());
        for (i, c) in text.chars().enumerate() {
            let code = matches!(blocks.kind(line), BlockKind::CodeBlock { .. });
            if matches!(c, '\n' | '\u{2028}') { line += 1; }
            if code || c.is_whitespace() { continue; }
            for a in [InlineAttr::Strong, InlineAttr::Emphasis, InlineAttr::Strikethrough,
                      InlineAttr::Underline, InlineAttr::Highlight, InlineAttr::Code,
                      InlineAttr::Link("https://e.example/x".into())] {
                rows.push((i, a));
            }
        }
        for (i, a) in rows {
            prop_assert_eq!(
                spans2.covers(i..i + 1, &a), spans.covers(i..i + 1, &a),
                "{:?} at {}; md: {:?}", a, i, md
            );
        }
    }

    /// A reference to a footnote, in the middle of anything.
    #[test]
    fn a_footnote_reference_comes_back(
        (before, after) in (prop_oneof![Just(String::new()), line()], prop_oneof![Just(String::new()), line()]),
        host in kind().prop_filter("raw", |k| !matches!(k, BlockKind::CodeBlock { .. })),
        seeds in proptest::collection::vec((0usize..14, 1usize..12, attr()), 0..3),
    ) {
        let host = match host {
            BlockKind::ListItem { ordered, .. } => item(ordered, 0),
            kind => kind,
        };
        let text = format!("{before}10{after}\nthe note");
        let at = before.chars().count();
        let words = at + 2 + after.chars().count();
        let reference = InlineAttr::FootnoteRef("10".into());
        let mut spans = SpanSet::default();
        for (from, n, attr) in seeds {
            // Code shows what it holds, a reference's source included.
            if attr != InlineAttr::Code && from < words {
                spans.add(from..(from + n).min(words), attr);
            }
        }
        spans.add(at..at + 2, reference.clone());
        let kinds = [host, BlockKind::FootnoteDef { id: "10".into() }];
        let (text2, spans2, kinds2, md) = there_and_back(&text, &spans, &kinds);
        prop_assert_eq!(&text2, &text, "words; md: {:?}", md);
        prop_assert_eq!(&kinds2[..], &kinds[..], "kinds; md: {:?}", md);
        prop_assert!(spans2.covers(at..at + 2, &reference), "md: {:?}", md);
    }

    /// Any Markdown at all: once it is a document, it stays that document.
    #[test]
    fn foreign_markdown_settles_at_once(source in proptest::collection::vec(
        prop_oneof![
            4 => Just('a'), 2 => Just('1'), 3 => Just(' '), 3 => Just('\n'),
            8 => proptest::sample::select("*_`~=[]()<>#+-.!&;:|\\/\"'\t\r^u".chars().collect::<Vec<_>>()),
        ], 0..40).prop_map(|v| v.into_iter().collect::<String>()),
    ) {
        let (text, spans, blocks) = from_markdown(&source);
        prop_assert_eq!(ropey::Rope::from_str(&text).len_lines(), blocks.kinds().len().max(1));
        let md = to_markdown(&text, &spans, &blocks);
        let (text2, _, blocks2) = from_markdown(&md);
        // Blank lines and spaces at the end of one have no Markdown, nor has
        // an item nested in something that is not an item.
        let said = |text: &str, blocks: &BlockMap| -> Vec<(String, BlockKind)> {
            let mut in_list = false;
            strop_core::lines::split(text).zip(blocks.kinds())
                .map(|(l, k)| {
                    let kind = match k {
                        BlockKind::ListItem { ordered, .. } if !in_list => item(*ordered, 0),
                        kind => kind.clone(),
                    };
                    in_list = matches!(k, BlockKind::ListItem { .. });
                    (l.trim_end().to_owned(), kind)
                })
                .filter(|(l, _)| !l.is_empty()).collect()
        };
        prop_assert_eq!(said(&text2, &blocks2), said(&text, &blocks), "md: {:?}", md);
    }
}
