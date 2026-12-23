//! Markdown boundary (docs/document-model.md §6). Export is a total
//! function over the schema, and what it writes, import reads back as the
//! same words, kinds and formatting (tests/markdown.rs says what is left
//! out, and holds the rest to it).

use crate::document::{BlockKind, BlockMap, InlineAttr, SpanSet};
use crate::lines::is_break;

// ---- Export ----------------------------------------------------------------

/// How emphasis is written. Asterisks cannot open or close just anywhere:
/// not between a letter and a bracket, say, or in a run of other asterisks.
/// Each line takes the first of these that reads back as it was; tags
/// always do.
#[derive(Clone, Copy)]
struct Emphases {
    strong: Pair,
    emphasis: Pair,
    strike: Pair,
    highlight: Pair,
}

type Pair = (&'static str, &'static str);

const EMPHASES: [Emphases; 3] = [
    Emphases { strong: ("**", "**"), emphasis: ("*", "*"), strike: ("~~", "~~"), highlight: ("==", "==") },
    Emphases { strong: ("**", "**"), emphasis: ("_", "_"), strike: ("~~", "~~"), highlight: ("==", "==") },
    Emphases {
        strong: ("<strong>", "</strong>"),
        emphasis: ("<em>", "</em>"),
        strike: ("<del>", "</del>"),
        highlight: ("<mark>", "</mark>"),
    },
];

/// Where a line of words goes, which decides what its edges could mean.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// At the start of a source line, where a `#` or a `-` opens a block.
    Line,
    /// After a heading's own hashes; a last `#` would count as one of them.
    Heading,
    /// Inside a picture's title or alt text.
    Slot,
}

/// Does `c`, as plain text, need a backslash to stay plain?
fn acts(c: char, next: Option<char>) -> bool {
    match c {
        // '=' because Highlight exports as ==…== (not CommonMark; import
        // has a pass of its own for it): a literal one must never be
        // mistaken for a marker, nor join the marker next to it.
        '\\' | '*' | '_' | '`' | '[' | ']' | '~' | '=' => true,
        '<' => next.is_some_and(|n| n.is_ascii_alphabetic() || "/!?".contains(n)),
        '&' => next.is_some_and(|n| n.is_ascii_alphanumeric() || n == '#'),
        _ => false,
    }
}

/// Which char of a line would make the line something other than words:
/// a heading, a bullet, a quote, a number, a rule, a table.
fn block_opener(line: &[char]) -> Option<usize> {
    let ends = |i: usize| line.get(i).is_none_or(|c| c.is_whitespace());
    let digits = line.iter().take_while(|c| c.is_ascii_digit()).count();
    let opens = match *line.first()? {
        '#' => ends(line.iter().take_while(|c| **c == '#').count()),
        '>' | '|' => true,
        '+' => ends(1),
        '-' => ends(1) || matches!(line[1], '-' | '|' | ':'),
        ':' => line.get(1) == Some(&'-'),
        _ => {
            return ((1..=9).contains(&digits)
                && matches!(line.get(digits), Some('.' | ')'))
                && ends(digits + 1))
            .then_some(digits);
        }
    };
    opens.then_some(0)
}

/// An address in a link or picture. In angle brackets anything may stand in
/// it but a line break.
fn destination(href: &str) -> String {
    let bracketed = href.chars().any(|c| c.is_whitespace() || c.is_control() || "()<>".contains(c));
    let mut out = String::new();
    let mut chars = href.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        match c {
            c if is_break(c) => out.push(' '),
            '\\' | '<' | '>' => out.extend(['\\', c]),
            '&' if acts(c, next) => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    if bracketed { format!("<{out}>") } else { out }
}

/// Code as it stands, in a fence that nothing in it can close.
fn code_span(code: &str) -> String {
    let runs: Vec<usize> =
        code.split(|c| c != '`').map(str::len).filter(|n| *n > 0).collect();
    let fence = "`".repeat((1..).find(|n| !runs.contains(n)).unwrap_or(1));
    // One space on each side comes off again when both are there.
    let spaced = code.starts_with(' ') && code.ends_with(' ') && code.contains(|c| c != ' ');
    let pad = if spaced || code.starts_with('`') || code.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{code}{pad}{fence}")
}

/// Words with nothing but words in them, as text or as alt text.
fn plain_md(words: &str) -> String {
    let mut out = String::new();
    let mut chars = words.chars().peekable();
    while let Some(c) = chars.next() {
        if acts(c, chars.peek().copied()) {
            out.push('\\');
        }
        out.push(if is_break(c) { ' ' } else { c });
    }
    out
}

/// One line's chars, each with what it wears. A footnote reference is one
/// step whose "char" is its id.
struct Step {
    words: String,
    attrs: Vec<InlineAttr>,
}

/// How many formats `rank` tells apart.
const FORMATS: usize = 8;

/// Outermost first, when two formats begin and end together.
fn rank(attr: &InlineAttr) -> u8 {
    match attr {
        InlineAttr::Link(_) => 0,
        InlineAttr::Highlight => 1,
        InlineAttr::Underline => 2,
        InlineAttr::Strikethrough => 3,
        InlineAttr::Strong => 4,
        InlineAttr::Emphasis => 5,
        InlineAttr::Code => 6,
        InlineAttr::FootnoteRef(_) => 7,
    }
}

fn steps_of(line: &str, base: usize, spans: &SpanSet) -> Vec<Step> {
    let mut steps: Vec<Step> =
        line.chars().map(|c| Step { words: c.into(), attrs: Vec::new() }).collect();
    let end = base + steps.len();
    for span in spans.spans() {
        if span.range.end <= base || span.range.start >= end {
            continue;
        }
        let mut on = span.range.start.max(base) - base..span.range.end.min(end) - base;
        // An asterisk will not open before a space, nor close after one.
        if matches!(
            span.attr,
            InlineAttr::Strong | InlineAttr::Emphasis | InlineAttr::Strikethrough
        ) {
            let blank = |s: &Step| s.words.chars().all(char::is_whitespace);
            while !on.is_empty() && blank(&steps[on.start]) { on.start += 1; }
            while !on.is_empty() && blank(&steps[on.end - 1]) { on.end -= 1; }
        }
        for step in &mut steps[on] {
            // One address per word: Markdown has no link in a link.
            let taken = matches!(span.attr, InlineAttr::Link(_))
                && step.attrs.iter().any(|a| matches!(a, InlineAttr::Link(_)));
            if !taken && !step.attrs.contains(&span.attr) {
                step.attrs.push(span.attr.clone());
            }
        }
    }
    // The reference's marker stands for its carrier text entirely.
    let mut joined: Vec<Step> = Vec::with_capacity(steps.len());
    for mut step in steps {
        let id = step.attrs.iter().find_map(|a| match a {
            InlineAttr::FootnoteRef(id) => Some(id.clone()),
            _ => None,
        });
        if let Some(id) = id {
            step.attrs.retain(|a| *a != InlineAttr::Code);
            // One marker, whatever formatting begins or ends inside it.
            let same = InlineAttr::FootnoteRef(id.clone());
            if joined.last().is_some_and(|last| last.attrs.contains(&same)) {
                continue;
            }
            // A link cannot hold one: it ends before, and goes on after.
            step.attrs.retain(|a| !matches!(a, InlineAttr::Link(_)));
            step.words = id;
        }
        joined.push(step);
    }
    while joined.last().is_some_and(|s| {
        s.words.chars().all(char::is_whitespace) && !s.attrs.contains(&InlineAttr::Code)
    }) {
        joined.pop();
    }
    joined
}

fn write_steps(steps: &[Step], how: Emphases, place: Place) -> String {
    let marker = |attr: &InlineAttr| -> (String, String) {
        let (open, close) = match attr {
            InlineAttr::Strong => how.strong,
            InlineAttr::Emphasis => how.emphasis,
            InlineAttr::Strikethrough => how.strike,
            InlineAttr::Underline => ("<u>", "</u>"),
            InlineAttr::Highlight => how.highlight,
            InlineAttr::Link(href) => return ("[".into(), format!("]({})", destination(href))),
            InlineAttr::Code | InlineAttr::FootnoteRef(_) => ("", ""),
        };
        (open.into(), close.into())
    };
    let words: Vec<char> =
        steps.iter().map(|s| s.words.chars().next().unwrap_or(' ')).collect();
    let opener = (place == Place::Line).then(|| block_opener(&words)).flatten();
    let is_code = |step: &Step| step.attrs.contains(&InlineAttr::Code);
    let reference = |step: &Step| step.attrs.iter().any(|a| matches!(a, InlineAttr::FootnoteRef(_)));

    let mut out = String::new();
    let mut stack: Vec<InlineAttr> = Vec::new();
    let mut i = 0;
    while i <= steps.len() {
        // At the end of the line everything closes, even a format that goes
        // on in the next block: no marker reaches across one.
        let mut here: Vec<&InlineAttr> = steps.get(i).map_or(Vec::new(), |s| {
            s.attrs.iter().filter(|a| rank(a) < rank(&InlineAttr::Code)).collect()
        });
        while stack.iter().any(|a| !here.contains(&a)) {
            let top = stack.pop().expect("just looked");
            out.push_str(&marker(&top).1);
        }
        let Some(step) = steps.get(i) else { break };
        // What lasts longest goes outside, so that less has to be reopened.
        let lasts = |attr: &InlineAttr| {
            steps[i..].iter().take_while(|s| s.attrs.contains(attr)).count()
        };
        here.retain(|a| !stack.contains(a));
        here.sort_by_key(|a| (std::cmp::Reverse(lasts(a)), rank(a)));
        for attr in here {
            let open = marker(attr).0;
            if open == "[" && out.ends_with('!') {
                out.insert(out.len() - 1, '\\'); // or it would be a picture
            }
            // "[^1][" begins a link by name; something of no width between.
            if open == "[" && out.ends_with(']') && i > 0 && reference(&steps[i - 1]) {
                out.push_str("<u></u>");
            }
            out.push_str(&open);
            stack.push(attr.clone());
        }
        if reference(step) {
            if out.ends_with('!') {
                out.insert(out.len() - 1, '\\');
            }
            out.push_str(&format!("[^{}]", step.words));
        } else if is_code(step) {
            let mut code = step.words.clone();
            while steps.get(i + 1).is_some_and(|next| next.attrs == step.attrs) {
                i += 1;
                code.push_str(&steps[i].words);
            }
            // `[…]:` at the head of a paragraph defines a link's address, and
            // is never shown. Something of no width before it, and it is text.
            if place == Place::Line && out.starts_with('[') && code.contains("]:") {
                out.insert_str(0, "<u></u>");
            }
            out.push_str(&code_span(&code));
        } else {
            let c = words[i];
            let last_hash = place == Place::Heading && c == '#' && i + 1 == steps.len();
            if out.is_empty() && place != Place::Slot && c == ' ' {
                out.push_str("&#32;");
            } else if out.is_empty() && place != Place::Slot && c == '\t' {
                out.push_str("&#9;");
            } else {
                // "[^1]:" would be the footnote itself, "[^1](…)" a link.
                let joins = matches!(c, ':' | '(') && i > 0 && reference(&steps[i - 1]);
                if acts(c, words.get(i + 1).copied()) || opener == Some(i) || last_hash || joins {
                    out.push('\\');
                }
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// Does `md` read back as `steps`, letter by letter? (What a space wears
/// makes no difference to anyone.)
fn reads_back(md: &str, steps: &[Step]) -> bool {
    let mut source = md.to_owned();
    let mut want: Vec<(char, &Vec<InlineAttr>)> = Vec::new();
    for step in steps {
        want.extend(step.words.chars().map(|c| (c, &step.attrs)));
        for attr in &step.attrs {
            // A reference is only one when something stands at its number.
            if let InlineAttr::FootnoteRef(id) = attr {
                source.push_str(&format!("\n\n[^{id}]: x"));
            }
        }
    }
    let (text, spans, _) = from_markdown(&source);
    let mut got = text.chars();
    want.iter().enumerate().all(|(i, (c, attrs))| {
        got.next() == Some(*c)
            && (c.is_whitespace()
                || (attrs.iter().all(|a| spans.covers(i..i + 1, a))
                    && spans.spans().iter().all(|s| {
                        !s.range.contains(&i) || attrs.contains(&s.attr)
                    })))
    }) && got.next().is_none_or(|c| c == '\n')
}

/// Inline spans of one line to Markdown, with proper nesting (overlapping
/// spans are re-opened as needed — Markdown cannot express true overlap).
fn inline_md(line: &str, base: usize, spans: &SpanSet, place: Place) -> String {
    let steps = steps_of(line, base, spans);
    let emphasised = steps.iter().flat_map(|s| &s.attrs).any(|a| {
        matches!(
            a,
            InlineAttr::Strong
                | InlineAttr::Emphasis
                | InlineAttr::Strikethrough
                | InlineAttr::Highlight
        )
    });
    let [first, second, tags] = EMPHASES;
    if emphasised {
        for how in [first, second] {
            let md = write_steps(&steps, how, place);
            if reads_back(&md, &steps) {
                return md;
            }
        }
        return write_steps(&steps, tags, place);
    }
    write_steps(&steps, first, place)
}

/// One line of the document: a block (document-model.md §6), and the break
/// that ends it, in ropey's full set.
struct Line<'a> {
    words: &'a str,
    /// Its first char's offset in the document, which spans count in.
    base: usize,
    kind: BlockKind,
    /// Ends in U+2028: the next line is the same paragraph to the writer.
    hard: bool,
}

fn lines_of<'a>(text: &'a str, blocks: &BlockMap) -> Vec<Line<'a>> {
    let mut lines = Vec::new();
    let (mut start, mut base) = (0usize, 0usize);
    let mut chars = text.char_indices().enumerate().peekable();
    while let Some((at, (byte, c))) = chars.next() {
        if !is_break(c) {
            continue;
        }
        let mut next = (byte + c.len_utf8(), at + 1);
        if c == '\r' && let Some((_, (lf, _))) = chars.next_if(|(_, (_, n))| *n == '\n') {
            next = (lf + 1, at + 2); // CRLF is one break of two chars
        }
        let kind = blocks.kind(lines.len()).clone();
        lines.push(Line { words: &text[start..byte], base, kind, hard: c == '\u{2028}' });
        (start, base) = next;
    }
    let kind = blocks.kind(lines.len()).clone();
    lines.push(Line { words: &text[start..], base, kind, hard: false });
    lines
}

/// How many lines from the first of `lines` are one block to Markdown, held
/// together by hard breaks. A break with no words after it has no way to be
/// written, and is dropped.
fn held_together(lines: &[Line]) -> usize {
    let joins = matches!(
        lines[0].kind,
        BlockKind::Paragraph
            | BlockKind::Blockquote
            | BlockKind::ListItem { .. }
            | BlockKind::FootnoteDef { .. }
    );
    let mut held = 1;
    for (ix, pair) in lines.windows(2).enumerate() {
        if !joins || !pair[0].hard || pair[0].kind != pair[1].kind {
            break;
        }
        if !pair[1].words.trim().is_empty() {
            held = ix + 2;
        }
    }
    held
}

pub fn to_markdown(text: &str, spans: &SpanSet, blocks: &BlockMap) -> String {
    let lines = lines_of(text, blocks);
    let mut out = String::new();
    // The open list items around the next one: (ordered, number, width of
    // the marker). A nested item stands under its parent's words.
    let mut lists: Vec<(bool, usize, usize)> = Vec::new();
    let mut bare = false; // the last list item had no words
    let mut ix = 0;
    while ix < lines.len() {
        let line = &lines[ix];
        let kind = &line.kind;
        if !matches!(kind, BlockKind::ListItem { .. }) {
            lists.clear();
        }
        let held = held_together(&lines[ix..]);
        let words = |under: &str, place: Place| -> String {
            let parts: Vec<String> = lines[ix..ix + held]
                .iter()
                .map(|l| inline_md(l.words, l.base, spans, place))
                .collect();
            parts.join(&format!("\\\n{under}"))
        };
        let next = lines.get(ix + held).map(|l| &l.kind);
        match kind {
            BlockKind::CodeBlock { info } => {
                let end = ix + lines[ix..].iter().take_while(|l| l.kind == *kind).count();
                let code: Vec<&str> = lines[ix..end].iter().map(|l| l.words).collect();
                let code = code.join("\n");
                // Raw, in a fence that no line of it can close.
                let mark = if info.contains('`') { '~' } else { '`' };
                let longest = code.split(|c| c != mark).map(str::len).max().unwrap_or(0);
                let fence = mark.to_string().repeat(3.max(longest + 1));
                let info = info.replace('\\', "\\\\").replace('&', "\\&");
                out.push_str(&format!("{fence}{info}\n{code}\n{fence}\n\n"));
                ix = end;
                continue;
            }
            BlockKind::Divider => out.push_str("***\n\n"),
            BlockKind::Heading(n) => {
                let hashes = "#".repeat(*n as usize);
                out.push_str(&format!("{hashes} {}\n\n", words("", Place::Heading)));
            }
            BlockKind::Blockquote => {
                out.push_str(&format!("> {}", words("> ", Place::Line)));
                // Consecutive quote blocks stay one quote.
                let more = matches!(next, Some(BlockKind::Blockquote));
                out.push_str(if more { "\n>\n" } else { "\n\n" });
            }
            BlockKind::ListItem { ordered, depth } => {
                let depth = (*depth as usize).min(lists.len());
                let number = match lists.get(depth) {
                    Some((same, number, _)) if same == ordered => number + 1,
                    _ => 1,
                };
                let deeper = depth > 0 && lists.len() == depth;
                lists.truncate(depth);
                let marker = if *ordered { format!("{number}. ") } else { "- ".into() };
                let indent = " ".repeat(lists.iter().map(|(.., width)| width).sum());
                let under = " ".repeat(indent.len() + marker.len());
                let words = words(&under, Place::Line);
                if deeper && words.is_empty() && !bare {
                    // Right under its parent's words an empty bullet would
                    // underline them into a heading. A parent without words
                    // is safe, and a blank line would end it.
                    out.push('\n');
                }
                bare = words.is_empty();
                out.push_str(format!("{indent}{marker}{words}").trim_end_matches(' '));
                out.push('\n');
                lists.push((*ordered, number, marker.len()));
                if !matches!(next, Some(BlockKind::ListItem { .. })) {
                    out.push('\n');
                }
            }
            BlockKind::FootnoteDef { id } => {
                // Further paragraphs of one note are indented under it.
                let goes_on = ix > 0 && lines[ix - 1].kind == *kind;
                let lead = if goes_on { "    ".into() } else { format!("[^{id}]: ") };
                out.push_str(&format!("{lead}{}\n\n", words("    ", Place::Line)));
            }
            BlockKind::Image { src, alt } => {
                // Plain alt + an asset/relative src export byte-identically
                // (`![plain](asset:abc.png)`), which the editor's asset-link
                // rewrite (`](asset:…)`) depends on.
                let (alt, src) = (plain_md(alt), destination(src));
                // The caption is the block's own LINE (inline-images §10),
                // carried in the standard title slot: spans flatten to
                // CommonMark inline syntax. A conforming reader resolves ONE
                // level of escapes inside a title, so the finished inline
                // markdown is re-escaped wholesale and what the parser hands
                // back is exactly the inline syntax written
                // (`caption_from_title` re-parses it).
                let title = inline_md(line.words, line.base, spans, Place::Slot);
                if title.is_empty() {
                    out.push_str(&format!("![{alt}]({src})\n\n"));
                } else {
                    let title =
                        title.replace('\\', "\\\\").replace('"', "\\\"").replace('&', "\\&");
                    out.push_str(&format!("![{alt}]({src} \"{title}\")\n\n"));
                }
            }
            BlockKind::Paragraph => {
                out.push_str(&words("", Place::Line));
                out.push_str("\n\n");
            }
        }
        ix += held;
    }
    format!("{}\n", out.trim_end())
}

// ---- Import ----------------------------------------------------------------

/// What an inline tag we know does to the words after it.
fn format_of(tag: &str) -> Option<(InlineAttr, bool)> {
    let name = tag.strip_prefix('<')?.strip_suffix('>')?.to_ascii_lowercase();
    let (name, opens) = match name.strip_prefix('/') {
        Some(name) => (name, false),
        None => (&name[..], true),
    };
    let attr = match name.trim() {
        "u" => InlineAttr::Underline,
        "mark" => InlineAttr::Highlight,
        "strong" | "b" => InlineAttr::Strong,
        "em" | "i" => InlineAttr::Emphasis,
        "del" | "s" | "strike" => InlineAttr::Strikethrough,
        _ => return None,
    };
    Some((attr, opens))
}

fn is_line_tag(tag: &str) -> bool {
    matches!(tag.to_ascii_lowercase().as_str(), "<br>" | "<br/>" | "<br />")
}

type Sourced<'a> = (pulldown_cmark::Event<'a>, std::ops::Range<usize>);

/// The formatting CommonMark leaves to others: tags, and `==`. Only what
/// has both its ends in one block is formatting; a stray one is words.
#[derive(Default)]
struct Pairs {
    /// By event index, the tags that open or close a format.
    tags: std::collections::HashMap<usize, (InlineAttr, bool)>,
    /// By source offset, the `==` that open (true) or close one.
    marks: std::collections::BTreeMap<usize, bool>,
}

impl Pairs {
    fn find(md: &str, events: &[Sourced]) -> Self {
        use pulldown_cmark::{Event, Tag, TagEnd};
        let mut found = Self::default();
        // By format, so that a tag nobody closes costs its neighbours nothing.
        let mut open_tags: [Vec<usize>; FORMATS] = Default::default();
        let mut open_mark: Option<usize> = None;
        let mut raw = 0usize; // inside a picture or a code block
        let mut read_to = 0usize;
        for (ix, (event, range)) in events.iter().enumerate() {
            match event {
                Event::Start(Tag::Image { .. } | Tag::CodeBlock(_)) => raw += 1,
                Event::End(TagEnd::Image | TagEnd::CodeBlock) => raw -= 1,
                Event::Start(
                    Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. },
                )
                | Event::End(
                    TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link,
                ) => {}
                Event::Start(_) | Event::End(_) => {
                    open_tags.iter_mut().for_each(Vec::clear);
                    open_mark = None;
                }
                Event::SoftBreak | Event::HardBreak => open_mark = None,
                Event::InlineHtml(tag) if raw == 0 => match format_of(tag) {
                    Some((attr, true)) => open_tags[rank(&attr) as usize].push(ix),
                    Some((attr, false)) => {
                        if let Some(opened) = open_tags[rank(&attr) as usize].pop() {
                            found.tags.insert(opened, (attr.clone(), true));
                            found.tags.insert(ix, (attr, false));
                        }
                    }
                    None => {}
                },
                Event::Text(words) if raw == 0 && md[range.clone()] == **words => {
                    // A backslash no event accounts for escapes what follows.
                    let escaped = range.start > read_to && md[..range.start].ends_with('\\');
                    let mut at = range.start + usize::from(escaped && words.starts_with('='));
                    while let Some(run) = md[at..range.end].find('=') {
                        at += run;
                        let len = md[at..range.end].bytes().take_while(|b| *b == b'=').count();
                        // Standing alone between spaces it compares, as in
                        // `a == b`.
                        let spaced = |c: Option<char>| c.is_none_or(char::is_whitespace);
                        let alone = spaced(md[..at].chars().next_back())
                            && spaced(md[at + len..].chars().next());
                        if len == 2 && !alone {
                            match open_mark.take() {
                                None => open_mark = Some(at),
                                Some(opened) => {
                                    found.marks.insert(opened, true);
                                    found.marks.insert(at, false);
                                }
                            }
                        }
                        at += len;
                    }
                }
                _ => {}
            }
            // What a container holds begins after its own start.
            read_to = if matches!(event, Event::Start(_)) { range.start } else { range.end };
        }
        found
    }
}

/// The document being read in.
#[derive(Default)]
struct Import {
    text: String,
    chars: usize, // char length of `text`
    spans: SpanSet,
    kinds: Vec<BlockKind>,
    /// A block announced and not begun. A paragraph that turns out to hold
    /// a picture and nothing else is never one of its own; an item, a
    /// heading or a note is, even with no words (`true`).
    pending: Option<(BlockKind, bool)>,
    /// Formatting begun and not ended, and where, by `rank`.
    open: [Vec<(usize, InlineAttr)>; FORMATS],
}

impl Import {
    fn begin(&mut self, separator: char, kind: BlockKind) {
        self.pending = None;
        if !self.kinds.is_empty() {
            // Formatting that has covered nothing yet starts in this block.
            for open in &mut self.open {
                for (start, _) in open.iter_mut().rev().take_while(|(at, _)| *at == self.chars) {
                    *start += 1;
                }
            }
            self.text.push(separator);
            self.chars += 1;
        }
        self.kinds.push(kind);
    }

    fn settle(&mut self) {
        if let Some((kind, _)) = self.pending.take() {
            self.begin('\n', kind);
        }
    }

    /// The announced block ends here, begun or not.
    fn close(&mut self) {
        if matches!(self.pending, Some((_, true))) {
            self.settle();
        }
        self.pending = None;
    }

    /// Words, exactly. A line break among them (an entity, or one of the
    /// rarer kinds) opens a block here because it does in the rope.
    fn words(&mut self, words: &str) {
        if words.is_empty() {
            return;
        }
        self.settle();
        for c in words.chars() {
            if is_break(c) {
                self.line(c);
            } else {
                self.text.push(c);
                self.chars += 1;
            }
        }
    }

    /// Another line of the same block.
    fn line(&mut self, separator: char) {
        self.settle();
        let kind = self.kinds.last().cloned().unwrap_or_default();
        self.begin(separator, kind);
    }

    /// Source we have no form for, line by line as it was written.
    fn literal<'s>(&mut self, lines: impl Iterator<Item = &'s str>) {
        for (ix, line) in lines.enumerate() {
            if ix > 0 {
                self.line('\u{2028}');
            }
            self.settle();
            self.words(line);
        }
    }

    fn start(&mut self, attr: InlineAttr) {
        self.open[rank(&attr) as usize].push((self.chars, attr));
    }

    /// The last format of this one's kind ends here.
    fn end(&mut self, kind: &InlineAttr) {
        if let Some((start, attr)) = self.open[rank(kind) as usize].pop()
            && start < self.chars
        {
            self.spans.add(start..self.chars, attr);
        }
    }
}

/// Markdown -> document state. Lossy where the schema is deliberately
/// smaller than Markdown: a link's title, the number a list starts at and
/// an address nothing refers to are not kept. What it has no form for
/// (tables, raw HTML) comes in as visible literal text.
pub fn from_markdown(md: &str) -> (String, SpanSet, BlockMap) {
    use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

    let md = &md.replace("\r\n", "\n").replace('\r', "\n");
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES | Options::ENABLE_TABLES;
    let events: Vec<Sourced> = Parser::new_ext(md, options).into_offset_iter().collect();
    let pairs = Pairs::find(md, &events);
    let notes: Vec<String> = events.iter().filter_map(|(event, _)| match event {
        Event::Start(Tag::FootnoteDefinition(id)) => Some(id.to_string()),
        _ => None,
    }).collect();

    let mut to = Import::default();
    let mut quote = 0usize;
    let mut lists: Vec<bool> = Vec::new(); // ordered?
    let mut footnote_def: Option<String> = None;
    // The kind of the leaf being read: what follows a picture inside it is
    // more of the same.
    let mut leaf = BlockKind::Paragraph;
    let mut after_picture = false;
    let mut html: Option<String> = None;

    let mut events = events.into_iter().enumerate();
    while let Some((ix, (event, range))) = events.next() {
        match event {
            Event::Start(tag @ (Tag::Paragraph | Tag::HtmlBlock)) => {
                after_picture = false;
                if to.pending.is_none() {
                    leaf = if let Some(id) = &footnote_def {
                        BlockKind::FootnoteDef { id: id.clone() }
                    } else if let Some(&ordered) = lists.last() {
                        BlockKind::ListItem { ordered, depth: (lists.len() - 1).min(1) as u8 }
                    } else if quote > 0 {
                        BlockKind::Blockquote
                    } else {
                        BlockKind::Paragraph
                    };
                    to.pending = Some((leaf.clone(), false));
                }
                if tag == Tag::HtmlBlock {
                    html = Some(String::new());
                }
            }
            Event::End(TagEnd::HtmlBlock) => {
                let source = html.take().unwrap_or_default();
                to.literal(source.trim_end_matches('\n').split('\n'));
                to.close();
            }
            Event::Start(Tag::Heading { level, .. }) => {
                after_picture = false;
                leaf = BlockKind::Heading(level as u8);
                to.pending = Some((leaf.clone(), true));
            }
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_)) => to.close(),
            Event::Start(Tag::BlockQuote(_)) => quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => quote = quote.saturating_sub(1),
            Event::Start(Tag::List(start)) => {
                to.close(); // the item it is nested in, if that has no words
                lists.push(start.is_some());
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                after_picture = false;
                let ordered = lists.last().copied().unwrap_or_default();
                let depth = lists.len().saturating_sub(1).min(1) as u8;
                leaf = BlockKind::ListItem { ordered, depth };
                to.pending = Some((leaf.clone(), true));
            }
            Event::End(TagEnd::Item) => to.close(),
            Event::Start(Tag::FootnoteDefinition(id)) => {
                after_picture = false;
                leaf = BlockKind::FootnoteDef { id: id.to_string() };
                to.pending = Some((leaf.clone(), true));
                footnote_def = Some(id.to_string());
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                to.close();
                footnote_def = None;
            }
            Event::Rule => to.begin('\n', BlockKind::Divider),
            Event::Start(Tag::CodeBlock(kind)) => {
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let mut code = String::new();
                for (_, (event, _)) in events.by_ref() {
                    match event {
                        Event::Text(part) => code.push_str(&part),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                // Each line of code is a block of its own.
                for line in code.strip_suffix('\n').unwrap_or(&code).split('\n') {
                    to.begin('\n', BlockKind::CodeBlock { info: info.clone() });
                    to.words(line);
                }
            }
            Event::Start(Tag::Table(_)) => {
                let inner = if quote > 0 { &[' ', '\t', '>'][..] } else { &[' ', '\t'][..] };
                to.pending.get_or_insert((
                    if quote > 0 { BlockKind::Blockquote } else { BlockKind::Paragraph }, false,
                ));
                to.literal(md[range].trim_end().split('\n').map(|l| l.trim_start_matches(inner)));
                for (_, (event, _)) in events.by_ref() {
                    if matches!(event, Event::End(TagEnd::Table)) {
                        break;
                    }
                }
            }
            Event::Start(Tag::Image { dest_url, title, .. }) => {
                let mut alt = String::new();
                let mut within = 1usize;
                for (_, (event, _)) in events.by_ref() {
                    match event {
                        Event::Start(Tag::Image { .. }) => within += 1,
                        Event::End(TagEnd::Image) => within -= 1,
                        Event::Text(t) | Event::Code(t) | Event::InlineHtml(t) => alt.push_str(&t),
                        Event::FootnoteReference(id) => alt.push_str(&format!("[^{id}]")),
                        Event::SoftBreak | Event::HardBreak => alt.push(' '),
                        _ => {}
                    }
                    if within == 0 {
                        break;
                    }
                }
                to.begin('\n', BlockKind::Image { src: dest_url.to_string(), alt });
                // The title slot carries the caption (inline-images §10):
                // re-parse the inline syntax the exporter flattened into it
                // onto the image block's own line — the caption IS the line
                // — so Strop↔Strop round-trips whole.
                let (caption, spans) = caption_with_notes(&title, &notes);
                let base = to.chars;
                to.words(&caption);
                for s in spans.spans() {
                    to.spans.add(base + s.range.start..base + s.range.end, s.attr.clone());
                }
                to.pending = Some((leaf.clone(), false));
                after_picture = true;
            }
            Event::Start(Tag::Emphasis) => to.start(InlineAttr::Emphasis),
            Event::Start(Tag::Strong) => to.start(InlineAttr::Strong),
            Event::Start(Tag::Strikethrough) => to.start(InlineAttr::Strikethrough),
            Event::Start(Tag::Link { dest_url, .. }) => {
                to.start(InlineAttr::Link(dest_url.to_string()))
            }
            Event::End(TagEnd::Emphasis) => to.end(&InlineAttr::Emphasis),
            Event::End(TagEnd::Strong) => to.end(&InlineAttr::Strong),
            Event::End(TagEnd::Strikethrough) => to.end(&InlineAttr::Strikethrough),
            Event::End(TagEnd::Link) => to.end(&InlineAttr::Link(String::new())),
            Event::Code(code) => {
                to.settle();
                let start = to.chars;
                to.words(&code);
                to.spans.add(start..to.chars, InlineAttr::Code);
            }
            Event::Text(words) => {
                let mut from = 0;
                for (&at, &opens) in pairs.marks.range(range.clone()) {
                    to.words(&words[from..at - range.start]);
                    from = at - range.start + 2;
                    if opens {
                        to.start(InlineAttr::Highlight);
                    } else {
                        to.end(&InlineAttr::Highlight);
                    }
                }
                let rest = &words[from..];
                let fresh = after_picture && to.pending.is_some();
                to.words(if fresh { rest.trim_start() } else { rest });
            }
            Event::Html(source) => match &mut html {
                Some(html) => html.push_str(&source),
                None => to.words(&source),
            },
            Event::InlineHtml(tag) => match pairs.tags.get(&ix) {
                Some((attr, true)) => to.start(attr.clone()),
                Some((attr, false)) => to.end(attr),
                None if is_line_tag(&tag) => to.line('\u{2028}'),
                None => to.words(&tag),
            },
            Event::FootnoteReference(id) => {
                // The ref is a span over its carrier digits (the id text).
                to.settle();
                let start = to.chars;
                to.words(&id);
                to.spans.add(start..to.chars, InlineAttr::FootnoteRef(id.to_string()));
            }
            Event::SoftBreak => {
                // At the head of a line it is only how the source was wrapped.
                if to.pending.is_none() && !to.text.ends_with('\u{2028}') {
                    to.words(" ");
                }
            }
            Event::HardBreak if after_picture && to.pending.is_some() => {}
            Event::HardBreak => to.line('\u{2028}'),
            _ => {}
        }
    }

    (to.text, to.spans, BlockMap::from_kinds(to.kinds))
}

/// A caption, recovered from a Markdown image title — the import half of
/// inline-images §10, shared with §9's paste precedence. The title slot is
/// a plain string, so the inline syntax the exporter flattened into it is
/// parsed back out to text + spans (spans rebased to 0; the caller offsets
/// them to the caption line's position). Captions are one line of prose by
/// our grammar; a foreign multi-line title soft-wraps to spaces, as does
/// any block structure a foreign title smuggles in.
pub fn caption_from_title(title: &str) -> (String, SpanSet) {
    caption_with_notes(title, &[])
}

/// `notes` are the footnotes of the document around it: a reference is only
/// one when something stands at its number.
fn caption_with_notes(title: &str, notes: &[String]) -> (String, SpanSet) {
    if title.is_empty() {
        return (String::new(), SpanSet::default());
    }
    let flatten_breaks = |s: &str, preserve_markdown_hard_break: bool| {
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if crate::lines::is_break(c) {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                let hard_break = preserve_markdown_hard_break
                    && matches!(c, '\r' | '\n')
                    && (out.ends_with('\\') || out.ends_with("  "));
                out.push(if hard_break { '\n' } else { ' ' });
            } else {
                out.push(c);
            }
        }
        out
    };
    // Behind a full stop, nothing the title begins with can open a block:
    // "1986. Paris" is a caption, not the item of a list.
    let mut source = format!(".{}", flatten_breaks(title, true));
    let called = |id: &&String| title.contains(&format!("[^{id}]"));
    let mut added = 0;
    for id in notes.iter().filter(called) {
        source.push_str(&format!("\n\n[^{id}]: x"));
        added += 1;
    }
    let (mut text, spans, _) = from_markdown(&source);
    for _ in 0..added {
        text.truncate(text.rfind('\n').unwrap_or(text.len()));
    }
    let mut own = SpanSet::default();
    for s in spans.spans().iter().filter(|s| s.range.end > 1) {
        own.add(s.range.start.max(1) - 1..s.range.end - 1, s.attr.clone());
    }
    (flatten_breaks(text.strip_prefix('.').unwrap_or(&text), false), own)
}

/// One parsed Strop image line — the §9 paste-precedence grammar:
/// `![alt](src "caption")`, quoting rules exactly matching the exporter's.
/// `alt` is plain text (escapes resolved); `caption` is the title's inline-
/// markdown string with ONE escape level resolved — the same intermediate a
/// conforming Markdown parser hands over — so `caption_from_title` turns it
/// into text + spans. `src` is deliberately NOT validated as an `asset:` id:
/// the grammar recognizes any image line and the caller decides what an
/// unresolvable src means (§9: paste imports a foreign line as visible
/// literal text, per the boundary rule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageLine {
    pub src: String,
    pub alt: String,
    pub caption: String,
}

/// Recognize one whole image line (leading/trailing whitespace tolerated,
/// nothing else on the line — an image stands alone as its own block). See
/// `ImageLine` for what the parts mean. Backslash resolution follows
/// CommonMark: '\' escapes ASCII punctuation, and is literal otherwise.
pub fn parse_image_line(text: &str) -> Option<ImageLine> {
    let s = text.trim();
    if s.contains('\n') || s.contains('\r') {
        return None; // one line by grammar; range copies split first
    }
    let chars: Vec<char> = s.strip_prefix("![")?.chars().collect();
    let mut i = 0usize;
    // One escape level, CommonMark's rule. Returns chars consumed.
    let unescape = |i: usize, out: &mut String| -> Option<usize> {
        match chars.get(i + 1) {
            Some(c) if c.is_ascii_punctuation() => {
                out.push(*c);
                Some(2)
            }
            Some(c) => {
                out.push('\\');
                out.push(*c);
                Some(2)
            }
            None => None, // a trailing lone backslash never closes the form
        }
    };
    let mut alt = String::new();
    loop {
        match chars.get(i)? {
            '\\' => i += unescape(i, &mut alt)?,
            ']' => {
                i += 1;
                break;
            }
            c => {
                alt.push(*c);
                i += 1;
            }
        }
    }
    if chars.get(i) != Some(&'(') {
        return None;
    }
    i += 1;
    while chars.get(i) == Some(&' ') {
        i += 1;
    }
    let mut src = String::new();
    if chars.get(i) == Some(&'<') {
        i += 1;
        loop {
            match chars.get(i)? {
                '\\' => i += unescape(i, &mut src)?,
                '>' => {
                    i += 1;
                    break;
                }
                c => {
                    src.push(*c);
                    i += 1;
                }
            }
        }
    } else {
        while let Some(c) = chars.get(i) {
            if *c == ')' || c.is_whitespace() {
                break;
            }
            if *c == '\\' {
                i += unescape(i, &mut src)?;
                continue;
            }
            src.push(*c);
            i += 1;
        }
    }
    if src.is_empty() {
        return None; // a picture must point somewhere
    }
    while chars.get(i) == Some(&' ') {
        i += 1;
    }
    let mut caption = String::new();
    if chars.get(i) == Some(&'"') {
        i += 1;
        loop {
            match chars.get(i)? {
                '\\' => i += unescape(i, &mut caption)?,
                '"' => {
                    i += 1;
                    break;
                }
                c => {
                    caption.push(*c);
                    i += 1;
                }
            }
        }
        while chars.get(i) == Some(&' ') {
            i += 1;
        }
    }
    (chars.get(i) == Some(&')') && i + 1 == chars.len())
        .then_some(ImageLine { src, alt, caption })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_blocks_and_inline_formatting() {
        let text = "Заголовок\nЖирный курсив и код.\nцитата\nпервый\nвторой\nlet x = 1;\nlet y = 2;";
        let mut spans = SpanSet::default();
        spans.add(10..16, InlineAttr::Strong); // "Жирный"
        spans.add(17..23, InlineAttr::Emphasis); // "курсив"
        spans.add(26..29, InlineAttr::Code); // "код"
        let blocks = BlockMap::from_kinds(vec![
            BlockKind::Heading(2),
            BlockKind::Paragraph,
            BlockKind::Blockquote,
            BlockKind::ListItem {
                ordered: true,
                depth: 0,
            },
            BlockKind::ListItem {
                ordered: true,
                depth: 0,
            },
            BlockKind::CodeBlock {
                info: "rust".into(),
            },
            BlockKind::CodeBlock {
                info: "rust".into(),
            },
        ]);
        let md = to_markdown(text, &spans, &blocks);
        assert_eq!(
            md,
            "## Заголовок\n\n**Жирный** *курсив* и `код`.\n\n> цитата\n\n\
             1. первый\n2. второй\n\n```rust\nlet x = 1;\nlet y = 2;\n```\n"
        );
    }

    #[test]
    fn export_uses_the_document_line_break_set() {
        let blocks = BlockMap::from_kinds(vec![
            BlockKind::Paragraph,
            BlockKind::Blockquote,
            BlockKind::ListItem {
                ordered: false,
                depth: 0,
            },
        ]);
        let expected = to_markdown("alpha\nbeta\ngamma", &SpanSet::default(), &blocks);
        for separator in ["\r\n", "\u{0085}", "\u{2028}", "\u{2029}"] {
            let text = ["alpha", "beta", "gamma"].join(separator);
            assert_eq!(to_markdown(&text, &SpanSet::default(), &blocks), expected);
        }
    }

    #[test]
    fn crlf_export_keeps_block_kinds_aligned() {
        let text = "title\r\nprose\r\none\r\ntwo";
        let blocks = BlockMap::from_kinds(vec![
            BlockKind::Heading(2),
            BlockKind::Paragraph,
            BlockKind::ListItem {
                ordered: false,
                depth: 0,
            },
            BlockKind::ListItem {
                ordered: false,
                depth: 0,
            },
        ]);
        let md = to_markdown(text, &SpanSet::default(), &blocks);
        assert_eq!(md, "## title\n\nprose\n\n- one\n- two\n");
        assert!(!md.contains('\r'));
    }

    #[test]
    fn crlf_export_keeps_second_block_spans_aligned() {
        let text = "first\r\nright place";
        let mut spans = SpanSet::default();
        spans.add(7..12, InlineAttr::Strong); // "right"
        let md = to_markdown(text, &spans, &BlockMap::new(2));
        assert_eq!(md, "first\n\n**right** place\n");
    }

    #[test]
    fn crlf_export_handles_code_and_spanned_image_caption() {
        let text = "let x = 1;\r\ncaption";
        let mut spans = SpanSet::default();
        spans.add(12..19, InlineAttr::Strong); // "caption"
        let blocks = BlockMap::from_kinds(vec![
            BlockKind::CodeBlock {
                info: "rust".into(),
            },
            BlockKind::Image {
                src: "asset:cat.png".into(),
                alt: "cat".into(),
            },
        ]);
        let md = to_markdown(text, &spans, &blocks);
        assert_eq!(
            md,
            "```rust\nlet x = 1;\n```\n\n![cat](asset:cat.png \"**caption**\")\n"
        );
    }

    #[test]
    fn import_roundtrips_through_export() {
        let md = "## Заголовок\n\n**Жирный** *курсив* и `код`.\n\n> цитата\n\n\
                  1. первый\n2. второй\n\n```rust\nlet x = 1;\nlet y = 2;\n```\n\n\
                  ***\n\nСсылка на [сайт](https://e.x) и <u>подчёркнутое</u>.\n";
        let (text, spans, blocks) = from_markdown(md);
        assert_eq!(
            blocks.kinds(),
            &[
                BlockKind::Heading(2),
                BlockKind::Paragraph,
                BlockKind::Blockquote,
                BlockKind::ListItem {
                    ordered: true,
                    depth: 0
                },
                BlockKind::ListItem {
                    ordered: true,
                    depth: 0
                },
                BlockKind::CodeBlock {
                    info: "rust".into()
                },
                BlockKind::CodeBlock {
                    info: "rust".into()
                },
                BlockKind::Divider,
                BlockKind::Paragraph,
            ]
        );
        assert!(text.contains("Жирный курсив и код."));
        assert!(spans.covers(10..16, &InlineAttr::Strong));
        assert!(spans.covers(17..23, &InlineAttr::Emphasis));
        // Full circle: export of the import matches the original.
        assert_eq!(to_markdown(&text, &spans, &blocks), md.replace("                  ", ""));
    }

    #[test]
    fn import_handles_soft_and_hard_breaks() {
        let (text, _, blocks) = from_markdown("строка раз\nстрока два\\\nстрока три\n");
        // Soft wrap joins with a space; hard break becomes U+2028.
        assert_eq!(text, "строка раз строка два\u{2028}строка три");
        assert_eq!(blocks.kinds(), &[BlockKind::Paragraph, BlockKind::Paragraph]);
    }

    #[test]
    fn hard_break_import_keeps_rope_lines_and_kinds_aligned() {
        let cases = [
            ("alpha\\\nbeta\n", BlockKind::Paragraph),
            ("> alpha\\\n> beta\n", BlockKind::Blockquote),
            ("- alpha\\\n  beta\n", BlockKind::ListItem { ordered: false, depth: 0 }),
        ];
        for (md, expected_kind) in cases {
            let (text, _, blocks) = from_markdown(md);
            assert_eq!(blocks.len(), ropey::Rope::from_str(&text).len_lines());
            assert_eq!(blocks.kinds(), &[expected_kind.clone(), expected_kind]);
        }
    }

    #[test]
    fn footnotes_roundtrip() {
        let md = "Текст[^1] продолжается.\n\n[^1]: Сама сноска.\n";
        let (text, spans, blocks) = from_markdown(md);
        assert_eq!(text, "Текст1 продолжается.\nСама сноска.");
        assert!(spans.covers(5..6, &InlineAttr::FootnoteRef("1".into())));
        assert_eq!(
            blocks.kinds()[1],
            BlockKind::FootnoteDef { id: "1".into() }
        );
        assert_eq!(to_markdown(&text, &spans, &blocks), md);
    }

    #[test]
    fn escapes_markdown_specials() {
        let text = "a*b_c`d[e]";
        let md = to_markdown(text, &SpanSet::default(), &BlockMap::new(1));
        assert_eq!(md, "a\\*b\\_c\\`d\\[e\\]\n");
    }

    #[test]
    fn highlight_roundtrips() {
        // The bug the model.rs property found (2026-06-12): Highlight
        // exported as ==…== but import had no parser for it — exported
        // highlights silently became literal equals signs.
        let mut spans = SpanSet::default();
        spans.add(2..7, InlineAttr::Highlight);
        let text = "до выделено после";
        let md = to_markdown(text, &spans, &BlockMap::new(1));
        assert!(md.contains("=="), "highlight must export as ==…==: {md:?}");
        let (text2, spans2, _) = from_markdown(&md);
        assert_eq!(text2, text);
        assert!(spans2.covers(2..7, &InlineAttr::Highlight));
        assert!(!spans2.covers(1..2, &InlineAttr::Highlight));
        assert!(!spans2.covers(7..8, &InlineAttr::Highlight));
    }

    #[test]
    fn literal_equals_signs_survive() {
        // "==" in prose must not be eaten as a highlight marker.
        let text = "a == b == c";
        let md = to_markdown(text, &SpanSet::default(), &BlockMap::new(1));
        let (text2, spans2, _) = from_markdown(&md);
        assert_eq!(text2, text);
        assert!(spans2.spans().is_empty());
    }

    #[test]
    fn cross_block_span_closes_at_block_end() {
        // Bold across a paragraph break (selection over Enter): each
        // block must carry balanced markers; the second reopens. The
        // unclosed-marker export was found by the model.rs property.
        let mut spans = SpanSet::default();
        spans.add(1..5, InlineAttr::Strong); // "b\ncd" incl. the newline
        let text = "ab\ncde";
        let md = to_markdown(text, &spans, &BlockMap::new(2));
        assert_eq!(md, "a**b**\n\n**cd**e\n");
        let (text2, spans2, _) = from_markdown(&md);
        assert_eq!(text2, text);
        assert!(spans2.covers(1..2, &InlineAttr::Strong));
        assert!(spans2.covers(3..5, &InlineAttr::Strong));
    }

    #[test]
    fn adjacent_code_blocks_keep_their_boundary() {
        // Two separate fences, blank line between, must not concatenate into
        // one block (pre-fix: text "foobar", a single CodeBlock).
        let md = "```\nfoo\n```\n\n```\nbar\n```\n";
        let (text, _, blocks) = from_markdown(md);
        assert_eq!(text, "foo\nbar");
        assert_eq!(blocks.kinds().len(), 2);
        assert!(
            blocks
                .kinds()
                .iter()
                .all(|k| matches!(k, BlockKind::CodeBlock { .. }))
        );
    }

    #[test]
    fn image_alt_with_bracket_roundtrips() {
        // alt is author-editable and can hold ']'; it must survive export.
        let blocks = BlockMap::from_kinds(vec![BlockKind::Image {
            src: "a.png".into(),
            alt: "a]b".into(),
        }]);
        let md = to_markdown("", &SpanSet::default(), &blocks);
        let (_, _, blocks2) = from_markdown(&md);
        assert!(
            blocks2
                .kinds()
                .iter()
                .any(|k| matches!(k, BlockKind::Image { alt, .. } if alt == "a]b")),
            "image with bracketed alt must survive round-trip, got {:?}",
            blocks2.kinds()
        );
    }

    #[test]
    fn image_plain_alt_export_unchanged() {
        // Guards the editor's asset-link rewrite, which matches `](asset:…)`.
        let blocks = BlockMap::from_kinds(vec![BlockKind::Image {
            src: "asset:abc.png".into(),
            alt: "plain".into(),
        }]);
        let md = to_markdown("", &SpanSet::default(), &blocks);
        assert_eq!(md, "![plain](asset:abc.png)\n");
    }

    #[test]
    fn a_footnote_reference_is_one_whatever_it_wears() {
        let note = |id: &str| BlockKind::FootnoteDef { id: id.into() };
        let mut spans = SpanSet::default();
        spans.add(0..2, InlineAttr::FootnoteRef("10".into()));
        spans.add(1..2, InlineAttr::Underline);
        let kinds = BlockMap::from_kinds(vec![BlockKind::Paragraph, note("10")]);
        let (text, _, _) = from_markdown(&to_markdown("10\nnote", &spans, &kinds));
        assert_eq!(text, "10\nnote");

        // In a caption too, which is read apart from the rest.
        let mut spans = SpanSet::default();
        spans.add(3..4, InlineAttr::FootnoteRef("1".into()));
        let picture = BlockKind::Image { src: "a.png".into(), alt: String::new() };
        let kinds = BlockMap::from_kinds(vec![picture, note("1")]);
        let (text, back, _) = from_markdown(&to_markdown("cap1\nnote", &spans, &kinds));
        assert_eq!(text, "cap1\nnote");
        assert!(back.covers(3..4, &InlineAttr::FootnoteRef("1".into())));
    }

    /// Both of these took the square of their length.
    #[test]
    fn tags_nobody_closes_cost_no_more_than_words() {
        const N: usize = 100_000;
        let of = |parts: &[&str]| format!("x{}", parts.iter().map(|p| p.repeat(N)).collect::<String>());
        for md in [
            of(&["<b>", "</u>"]),
            of(&["<b>", "<u>", "</b>", "</u>"]),
        ] {
            let start = std::time::Instant::now();
            from_markdown(&md);
            let took = start.elapsed();
            assert!(took.as_secs() < 5, "{}…: {took:?}", &md[..20]);
        }
    }

    #[test]
    fn image_caption_line_exports_as_title_and_roundtrips() {
        // The caption IS the block's line (inline-images §10): it rides the
        // title slot with its spans flattened to inline syntax, and import
        // re-parses them, so Strop↔Strop round-trips whole.
        let text = "look, a kitten";
        let mut spans = SpanSet::default();
        spans.add(0..4, InlineAttr::Emphasis); // "look"
        let blocks = BlockMap::from_kinds(vec![BlockKind::Image {
            src: "asset:abc.png".into(),
            alt: "cat".into(),
        }]);
        let md = to_markdown(text, &spans, &blocks);
        assert_eq!(md, "![cat](asset:abc.png \"*look*, a kitten\")\n");
        // Import: the paragraph CommonMark wraps a lone image in is not one
        // of the writer's; the caption lands on the image block's OWN line,
        // spans re-parsed.
        let (text2, spans2, blocks2) = from_markdown(&md);
        assert_eq!(text2, "look, a kitten");
        assert!(spans2.covers(0..4, &InlineAttr::Emphasis));
        assert!(!spans2.covers(4..5, &InlineAttr::Emphasis));
        assert_eq!(
            blocks2.kinds(),
            [BlockKind::Image { src: "asset:abc.png".into(), alt: "cat".into() }]
        );
    }

    #[test]
    fn image_caption_torture_quotes_brackets_stars_backslashes() {
        // A title is a plain string a conforming reader unescapes once; the
        // exporter's double-escaping must survive every marker character
        // the caption can legally hold.
        let text = "a\"b ]c *d \\e =f g";
        let blocks = BlockMap::from_kinds(vec![BlockKind::Image {
            src: "asset:abc.png".into(),
            alt: "he said \"hi\" a\\b".into(),
        }]);
        let md = to_markdown(text, &SpanSet::default(), &blocks);
        let (text2, _, blocks2) = from_markdown(&md);
        assert_eq!(text2, text, "escapes hold");
        assert_eq!(
            blocks2.kinds()[0],
            BlockKind::Image {
                src: "asset:abc.png".into(),
                alt: "he said \"hi\" a\\b".into(),
            }
        );
        // The hand parser agrees with the real one on the exported line.
        let il = parse_image_line(md.trim_end()).unwrap();
        assert_eq!(il.src, "asset:abc.png");
        assert_eq!(il.alt, "he said \"hi\" a\\b");
        assert_eq!(caption_from_title(&il.caption).0, "a\"b ]c *d \\e =f g");
        // A hard break in a foreign title is flattened with the rest of
        // the title-slot block grammar (§10).
        assert_eq!(caption_from_title("a\"b ]c *d \\e =f\u{2028}g").0,
                   "a\"b ]c *d \\e =f g");
        assert_eq!(caption_from_title("a\"b ]c *d \\e =f\\\ng").0,
                   "a\"b ]c *d \\e =f g");
    }

    #[test]
    fn image_empty_caption_emits_no_title() {
        let blocks = BlockMap::from_kinds(vec![BlockKind::Image {
            src: "asset:abc.png".into(),
            alt: String::new(),
        }]);
        let md = to_markdown("", &SpanSet::default(), &blocks);
        assert_eq!(md, "![](asset:abc.png)\n");
    }

    #[test]
    fn foreign_title_newline_soft_wraps_to_space() {
        let (text, _, blocks) = from_markdown("![a](b.png \"line\none\")\n");
        assert_eq!(text, "line one");
        assert!(matches!(blocks.kinds()[0], BlockKind::Image { .. }));
    }

    #[test]
    fn parse_image_line_grammar() {
        // The §9 paste-precedence parser: our export grammar, exactly.
        assert_eq!(
            parse_image_line("![cat](asset:abc.png \"*look*, a kitten\")"),
            Some(ImageLine {
                src: "asset:abc.png".into(),
                alt: "cat".into(),
                caption: "*look*, a kitten".into(),
            })
        );
        // No title; whitespace around the line is tolerated.
        assert_eq!(
            parse_image_line("  ![](asset:abc.png)\n"),
            Some(ImageLine {
                src: "asset:abc.png".into(),
                alt: String::new(),
                caption: String::new(),
            })
        );
        // Escapes resolve one level, in alt and title alike.
        assert_eq!(
            parse_image_line(r#"![a\]b](x.png "q\"r \\s")"#),
            Some(ImageLine {
                src: "x.png".into(),
                alt: "a]b".into(),
                caption: "q\"r \\s".into(),
            })
        );
        // Angle-bracketed src carries spaces.
        assert_eq!(
            parse_image_line("![a](<a b.png> \"t\")").map(|il| il.src),
            Some("a b.png".into())
        );
        // A non-asset src still parses — the CALLER decides what an
        // unresolvable src means (documented on ImageLine).
        assert_eq!(
            parse_image_line("![a](https://e.x/p.png)").map(|il| il.src),
            Some("https://e.x/p.png".into())
        );
    }

    #[test]
    fn parse_image_line_rejections() {
        for bad in [
            "text ![a](b.png)",          // prefix prose: not a lone image line
            "![a](b.png) tail",          // trailing prose
            "![a](b.png",                // unterminated form
            "![a b.png)",                // no closing bracket
            "![a]()",                    // a picture must point somewhere
            "![a](b.png \"unterminated", // open title
            "![a](b.png \"t\") x",       // garbage past the close
            "![a](b.png)\n![b](c.png)",  // two lines: the caller splits first
            "plain prose",
        ] {
            assert_eq!(parse_image_line(bad), None, "must reject {bad:?}");
        }
    }

    #[test]
    fn trailing_hard_break_drops_cleanly() {
        // A hard break at EOF can't be represented; export must not leave a
        // stray backslash that re-imports as '\' (pre-fix: "a\\").
        let text = "a\u{2028}";
        let blocks = BlockMap::new(ropey::Rope::from_str(text).len_lines());
        let md = to_markdown(text, &SpanSet::default(), &blocks);
        assert!(!md.contains('\\'), "no stray backslash exported: {md:?}");
        let (text2, _, _) = from_markdown(&md);
        assert_eq!(text2, "a");
        // A mid-paragraph hard break survives with the model alignment.
        let mid = "a\u{2028}b";
        let mid_blocks = BlockMap::new(ropey::Rope::from_str(mid).len_lines());
        let md2 = to_markdown(mid, &SpanSet::default(), &mid_blocks);
        let (text3, _, blocks3) = from_markdown(&md2);
        assert_eq!(text3, mid);
        assert_eq!(blocks3.len(), mid_blocks.len());
    }

    #[test]
    fn highlight_beside_literal_equals() {
        // Highlighted text whose content touches '=' itself.
        let mut spans = SpanSet::default();
        spans.add(0..2, InlineAttr::Highlight);
        let text = "a= rest";
        let md = to_markdown(text, &spans, &BlockMap::new(1));
        let (text2, spans2, _) = from_markdown(&md);
        assert_eq!(text2, text);
        assert!(spans2.covers(0..2, &InlineAttr::Highlight));
    }
}
