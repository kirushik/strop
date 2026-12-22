//! What a line is. One answer, for everything that reads the text.
//!
//! A document's blocks are its lines, and a line ends at any break ropey
//! ends one at: LF, CRLF (one break), CR, VT, FF, NEL, U+2028, U+2029.
//! Only `\n` is ever typed, but Markdown's hard break imports as U+2028
//! and text pasted from a PDF or an old Mac brings the rest. Code that
//! split on `\n` alone counted fewer lines than the document has blocks,
//! and from the first other break on it read every block's kind one off.
//! So: never `split('\n')` over document text. Ask here.

use std::ops::Range;

pub fn is_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// Byte ranges of the lines' own words, breaks excluded. The break after a
/// line is what lies between its end and the next one's start.
pub fn ranges(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut next = Some(0);
    std::iter::from_fn(move || {
        let start = next?;
        let rest = &text[start..];
        let Some((at, c)) = rest.char_indices().find(|(_, c)| is_break(*c)) else {
            next = None;
            return Some(start..text.len());
        };
        let len = if rest[at..].starts_with("\r\n") { 2 } else { c.len_utf8() };
        next = Some(start + at + len);
        Some(start..start + at)
    })
}

/// The lines' own words, breaks excluded. Always at least one.
pub fn split(text: &str) -> impl Iterator<Item = &str> {
    ranges(text).map(move |r| &text[r])
}

/// How many breaks `text` holds: one fewer than its lines.
pub fn breaks(text: &str) -> usize {
    ranges(text).count() - 1
}

/// Is the line ending at `end` carried on by the next one? U+2028 is the
/// writer's (or Markdown's) hard break: a new line, the same paragraph.
pub fn is_hard_break(text: &str, end: usize) -> bool {
    text[end..].starts_with('\u{2028}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_the_ropes_lines() {
        let pieces = ["", "a", "ж", "\r", "\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}"];
        for a in pieces {
            for b in pieces {
                for c in pieces {
                    for d in pieces {
                        let text = [a, b, c, d].concat();
                        let rope = ropey::Rope::from_str(&text);
                        let ours: Vec<usize> = ranges(&text).map(|r| r.start).collect();
                        let theirs: Vec<usize> =
                            (0..rope.len_lines()).map(|l| rope.line_to_byte(l)).collect();
                        assert_eq!(ours, theirs, "{text:?}");
                        assert_eq!(breaks(&text) + 1, rope.len_lines(), "{text:?}");
                        assert!(split(&text).all(|l| !l.contains(is_break)), "{text:?}");
                    }
                }
            }
        }
    }
}
