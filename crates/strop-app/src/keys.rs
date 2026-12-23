//! What a chord is on this system. The rest of the app, like the command
//! table, names chords the way Linux and Windows have them; here they
//! become a Mac's (docs/keymap-baseline.md), for the keymap and for every
//! place that shows one. So what the window says is what the keys do.

use std::borrow::Cow;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, SharedString};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Other,
}

pub const HERE: Os = if cfg!(target_os = "macos") { Os::Mac } else { Os::Other };

/// Where a Mac does more than swap ctrl for cmd: the first chord is the one
/// we show, the rest work too. An empty list is a chord Macs do not have.
///
/// Never a shifted digit: GPUI hands it over as the sign it types, and that
/// is another one on a German or a Spanish keyboard.
const ON_A_MAC: &[(&str, &[&str])] = &[
    // cmd-h hides the app, and cmd-m minimizes the window.
    ("ctrl-h", &["cmd-alt-f"]),
    ("ctrl-alt-f", &["cmd-shift-f"]),
    ("ctrl-m", &["cmd-alt-m"]),
    ("ctrl-alt-h", &["cmd-y"]),
    // cmd-alt-q quits, and keeps the windows.
    ("ctrl-alt-q", &["cmd-alt-b"]),
    ("ctrl-shift-8", &["cmd-alt-u"]),
    ("ctrl-shift-7", &["cmd-alt-o"]),
    // cmd-. is the Mac's other Escape; cmd-t shows the fonts elsewhere.
    ("ctrl-.", &["cmd-t"]),
    ("escape", &["escape", "cmd-."]),
    ("ctrl-shift-v", &["cmd-shift-v", "cmd-alt-shift-v"]),
    // Motion, with the control layer every Mac text field has.
    ("left", &["left", "ctrl-b"]),
    ("right", &["right", "ctrl-f"]),
    ("up", &["up", "ctrl-p"]),
    ("down", &["down", "ctrl-n"]),
    ("shift-left", &["shift-left", "ctrl-shift-b"]),
    ("shift-right", &["shift-right", "ctrl-shift-f"]),
    ("shift-up", &["shift-up", "ctrl-shift-p"]),
    ("shift-down", &["shift-down", "ctrl-shift-n"]),
    ("ctrl-left", &["alt-left"]),
    ("ctrl-right", &["alt-right"]),
    ("ctrl-shift-left", &["alt-shift-left"]),
    ("ctrl-shift-right", &["alt-shift-right"]),
    ("ctrl-up", &["alt-up"]),
    ("ctrl-down", &["alt-down"]),
    ("ctrl-shift-up", &["alt-shift-up"]),
    ("ctrl-shift-down", &["alt-shift-down"]),
    // Home and End only scroll there; with shift they select that far.
    ("home", &["cmd-left"]),
    ("end", &["cmd-right"]),
    ("shift-home", &["cmd-shift-left"]),
    ("shift-end", &["cmd-shift-right"]),
    ("ctrl-home", &["cmd-up", "cmd-home"]),
    ("ctrl-end", &["cmd-down", "cmd-end"]),
    ("ctrl-shift-home", &["cmd-shift-up", "cmd-shift-home", "shift-home"]),
    ("ctrl-shift-end", &["cmd-shift-down", "cmd-shift-end", "shift-end"]),
    ("alt-left", &["cmd-alt-left"]),
    ("alt-right", &["cmd-alt-right"]),
    // Deletion.
    ("backspace", &["backspace", "ctrl-h"]),
    ("delete", &["delete", "ctrl-d"]),
    ("ctrl-backspace", &["alt-backspace"]),
    ("ctrl-delete", &["alt-delete"]),
    // The CUA trio and its redo never lived here.
    ("ctrl-insert", &[]),
    ("shift-insert", &[]),
    ("shift-delete", &[]),
    ("ctrl-y", &[]),
];

fn chords(os: Os, chord: &str) -> Vec<Cow<'_, str>> {
    if os == Os::Other {
        return vec![chord.into()];
    }
    match ON_A_MAC.iter().find(|(there, _)| *there == chord) {
        Some((_, here)) => here.iter().map(|c| Cow::from(*c)).collect(),
        None => match chord.strip_prefix("ctrl-") {
            Some(rest) => vec![format!("cmd-{rest}").into()],
            None => vec![chord.into()],
        },
    }
}

/// `chord`, as Linux has it, bound to whatever keys it is on `os`.
pub fn bind(os: Os, chord: &str, action: &dyn Action, context: Option<&str>, cx: &App) -> Vec<KeyBinding> {
    bind_as_named(os, chord, action, context, named_here, cx)
}

fn bind_as_named(
    os: Os,
    chord: &str,
    action: &dyn Action,
    context: Option<&str>,
    named: impl Fn(char) -> Option<char> + Copy,
    cx: &App,
) -> Vec<KeyBinding> {
    chords(os, chord)
        .iter()
        .flat_map(|chord| [Some(chord.to_string()), on_this_layout(chord, named)])
        .flatten()
        .map(|chord| exactly(&chord, action.boxed_clone(), context, cx))
        .collect()
}

/// `chord` itself, for the ones only one system has.
pub fn exactly(chord: &str, action: Box<dyn Action>, context: Option<&str>, cx: &App) -> KeyBinding {
    let context = context.map(|c| KeyBindingContextPredicate::parse(c).expect("bad key context"));
    KeyBinding::load(chord, action, context.map(Into::into), false, None, cx)
        .expect("bad chord")
}

/// A letter's chord belongs to the key, not to what the key types: under a
/// Russian layout the P key still answers ctrl-shift-p, though GPUI may then
/// call it "ctrl-shift-З". This is that second name, if there is one.
fn on_this_layout(chord: &str, named: impl Fn(char) -> Option<char>) -> Option<String> {
    let (modifiers, key) = chord.rsplit_once('-')?;
    let letter = key.parse().ok().filter(char::is_ascii_lowercase)?;
    let here = named(letter).filter(|here| *here != letter)?;
    Some(format!("{modifiers}-{here}"))
}

/// What GPUI calls the key of this letter: on Windows it asks the layout in
/// use, in just this way. Elsewhere it settles on the letter by itself.
#[cfg(windows)]
fn named_here(letter: char) -> Option<char> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_CHAR, MapVirtualKeyW};
    // A letter's virtual-key code is its capital.
    let code = u32::from(letter.to_ascii_uppercase());
    // The high word only says whether it is a dead key.
    let named = unsafe { MapVirtualKeyW(code, MAPVK_VK_TO_CHAR) } & 0xFFFF;
    char::from_u32(named).filter(|c| *c != '\0').map(|c| c.to_ascii_lowercase())
}

#[cfg(not(windows))]
fn named_here(_: char) -> Option<char> {
    None
}

/// How a menu writes it: "ctrl-shift-e", or "⇧⌘E" on a Mac.
pub fn label(chord: &'static str) -> SharedString {
    label_on(HERE, chord).into()
}

pub fn label_on(os: Os, chord: &str) -> String {
    let all = chords(os, chord);
    let shown = all.first().map_or(chord, |c| c.as_ref());
    if os == Os::Other {
        return shown.to_owned();
    }
    let mut parts: Vec<&str> = shown.split('-').collect();
    let key = parts.pop().unwrap_or_default();
    let mut out: String = [("ctrl", '⌃'), ("alt", '⌥'), ("shift", '⇧'), ("cmd", '⌘')]
        .iter()
        .filter(|(name, _)| parts.contains(name))
        .map(|(_, sign)| *sign)
        .collect();
    out.push_str(&match key {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "enter" => "↩".into(),
        "escape" => "esc".into(),
        key => key.to_uppercase(),
    });
    out
}

/// Prose that names chords in `code`, for `os`.
pub fn prose_on(os: Os, text: &str) -> String {
    text.split('`')
        .enumerate()
        .map(|(ix, part)| {
            if ix % 2 == 1 && part.starts_with("ctrl-") && !part.contains(' ') {
                label_on(os, part)
            } else {
                part.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elsewhere_nothing_changes() {
        for chord in ["ctrl-h", "home", "shift-insert", "ctrl-?", "escape"] {
            assert_eq!(chords(Os::Other, chord), [chord]);
            assert_eq!(label_on(Os::Other, chord), chord);
        }
        assert_eq!(prose_on(Os::Other, "try `ctrl-b`"), "try `ctrl-b`");
    }

    #[test]
    fn a_letters_chord_follows_its_key_to_another_layout() {
        let russian = |letter| match letter {
            'p' => Some('З'),
            'c' => Some('С'),
            latin => Some(latin),
        };
        for (chord, here) in [
            ("ctrl-shift-p", Some("ctrl-shift-З")),
            ("ctrl-c", Some("ctrl-С")),
            // Named alike there, or no letter at all.
            ("ctrl-q", None),
            ("ctrl-1", None),
            ("ctrl--", None),
            ("ctrl-home", None),
            ("escape", None),
        ] {
            assert_eq!(on_this_layout(chord, russian).as_deref(), here, "{chord}");
        }
        assert_eq!(on_this_layout("ctrl-c", |_| None), None);
    }

    /// The key answers by both names, the second as GPUI's Windows events
    /// have it: the letter's capital, shift or no shift.
    #[gpui::test]
    fn a_chord_named_by_the_layout_answers_its_key(cx: &mut gpui::TestAppContext) {
        for chord in ["ctrl-p", "ctrl-shift-p", "ctrl-alt-p"] {
            let bound = cx.update(|cx| {
                bind_as_named(Os::Other, chord, &crate::Quit, None, |_| Some('З'), cx)
            });
            for key in ["p", "З"] {
                let mut typed = gpui::Keystroke::parse(chord).unwrap();
                typed.key = key.into();
                let answers = bound.iter().any(|b| b.match_keystrokes(&[&typed]) == Some(false));
                assert!(answers, "{chord} typed as {key}");
            }
        }
    }

    #[test]
    fn a_mac_reads_its_own_signs() {
        for (chord, label) in [
            ("ctrl-b", "⌘B"),
            ("ctrl-shift-e", "⇧⌘E"),
            ("ctrl-alt-s", "⌥⌘S"),
            ("ctrl-h", "⌥⌘F"),
            ("ctrl-?", "⌘?"),
            ("ctrl-1", "⌘1"),
            ("ctrl-enter", "⌘↩"),
            ("ctrl-backspace", "⌥⌫"),
            ("f2", "F2"),
        ] {
            assert_eq!(label_on(Os::Mac, chord), label);
        }
        assert_eq!(prose_on(Os::Mac, "`ctrl-1`–`3`, `.strop`"), "`⌘1`–`3`, `.strop`");
    }
}
