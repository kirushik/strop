//! What a chord is on this system. The rest of the app, like the command
//! table, names chords the way Linux and Windows have them; here they
//! become a Mac's (docs/keymap-baseline.md), for the keymap and for every
//! place that shows one. So what the window says is what the keys do.

use std::borrow::Cow;

use gpui::{Action, DummyKeyboardMapper, KeyBinding, KeyBindingContextPredicate, SharedString};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Other,
}

pub const HERE: Os = if cfg!(target_os = "macos") { Os::Mac } else { Os::Other };

/// Where a Mac does more than swap ctrl for cmd: the first chord is the one
/// we show, the rest work too. An empty list is a chord Macs do not have.
///
/// GPUI hands over a shifted digit as the sign it types, without the shift
/// (`cmd-*`), so those are bound both ways.
const ON_A_MAC: &[(&str, &[&str])] = &[
    // cmd-h hides the app, and cmd-m minimizes the window.
    ("ctrl-h", &["cmd-alt-f"]),
    ("ctrl-alt-f", &["cmd-shift-f"]),
    ("ctrl-m", &["cmd-alt-m"]),
    ("ctrl-alt-h", &["cmd-y"]),
    // cmd-alt-q quits, and keeps the windows.
    ("ctrl-alt-q", &["cmd-shift-9", "cmd-("]),
    ("ctrl-shift-8", &["cmd-shift-8", "cmd-*"]),
    ("ctrl-shift-7", &["cmd-shift-7", "cmd-&"]),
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
    ("home", &["cmd-left", "ctrl-a"]),
    ("end", &["cmd-right", "ctrl-e"]),
    ("shift-home", &["cmd-shift-left", "ctrl-shift-a"]),
    ("shift-end", &["cmd-shift-right", "ctrl-shift-e"]),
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
pub fn bind(os: Os, chord: &str, action: &dyn Action, context: Option<&str>) -> Vec<KeyBinding> {
    chords(os, chord).iter().map(|chord| exactly(chord, action.boxed_clone(), context)).collect()
}

/// `chord` itself, for the ones only one system has.
pub fn exactly(chord: &str, action: Box<dyn Action>, context: Option<&str>) -> KeyBinding {
    let context = context.map(|c| KeyBindingContextPredicate::parse(c).expect("bad key context"));
    KeyBinding::load(chord, action, context.map(Into::into), false, None, &DummyKeyboardMapper)
        .expect("bad chord")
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
