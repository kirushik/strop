//! What the editor owes the manuscript: the past cannot be edited, a verb
//! never eats words it was not asked to, and nothing on disk is buried.
//! A child module of `editor` for its private state; a file of its own
//! because editor.rs is long enough.

use super::*;

fn editor(cx: &mut gpui::TestAppContext, text: &str) -> gpui::Entity<Editor> {
    cx.new(|cx| Editor::new(cx, text, SpanSet::default(), BlockMap::default()))
}

/// The strip parked on an older version, the way a scrub leaves it.
fn park(editor: &mut Editor, past: &str) {
    editor.strip.open = true;
    editor.strip.parked = true;
    editor.history_preview = Some(PreviewDoc {
        text: past.to_owned(),
        inserts: Vec::new(),
        deletes: Vec::new(),
        spans_bytes: Vec::new(),
        kinds: vec![BlockKind::default()],
        boundary: None,
    });
}

fn in_window(
    cx: &mut gpui::TestAppContext,
    editor: &gpui::Entity<Editor>,
    act: impl FnOnce(&mut Editor, &mut Window, &mut Context<Editor>),
) {
    let window = cx.add_empty_window();
    window.update(|window, cx| editor.update_checked(cx, |editor, cx| act(editor, window, cx)));
}

// ---- The past is read-only -------------------------------------------------

/// Every command that edits, and every bare editing key, against a parked
/// strip. A list, not a sample: a new editing command joins `commands::all`
/// and is covered the day it is written.
#[gpui::test]
fn no_editing_command_reaches_the_live_text_from_the_past(cx: &mut gpui::TestAppContext) {
    let mut actions: Vec<(&str, Box<dyn gpui::Action>)> = crate::commands::all()
        .iter()
        .filter(|c| {
            matches!(c.section, "Edit" | "Format" | "Structure" | "Scraps")
                || c.label == "Add Margin Note"
        })
        .map(|c| (c.label, (c.make)()))
        .collect();
    assert!(actions.len() > 20, "the sections were renamed under this test");
    actions.extend([
        ("backspace", Box::new(Backspace) as Box<dyn gpui::Action>),
        ("delete", Box::new(Delete)),
        ("delete word left", Box::new(DeleteWordLeft)),
        ("delete word right", Box::new(DeleteWordRight)),
        ("newline", Box::new(Newline)),
        ("cut", Box::new(Cut)),
        ("paste", Box::new(Paste)),
    ]);
    let mut leaks = Vec::new();
    for (label, action) in actions {
        let mut blocks = BlockMap::new(1);
        blocks.set_kind(0, BlockKind::Heading(1));
        let (editor, window) = cx.add_window_view(|window, cx| {
            let editor = Editor::new(cx, "KEEP THIS live text", SpanSet::default(), blocks);
            window.focus(&editor.focus_handle, cx);
            editor
        });
        window.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        let state = |editor: &Editor| {
            (
                editor.doc.text(),
                editor.doc.spans().spans().len(),
                editor.doc.blocks().kinds().to_vec(),
                editor.doc.notes().notes().len(),
                editor.doc.graveyard().len(),
            )
        };
        // Once with a selection, once with a bare caret at a heading start:
        // the verbs take different paths for the two.
        for selection in [0..10, 0..0] {
            let before = editor.update_checked(window, |editor, _| {
                park(editor, "past words here");
                editor.selected_range = selection.clone();
                state(editor)
            });
            window.update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
            window.run_until_parked();
            let after = editor.update_checked(window, |editor, _| state(editor));
            if before != after {
                leaks.push(format!("{label} {selection:?}: {after:?}"));
            }
        }
    }
    assert!(leaks.is_empty(), "edits leaked through:\n{}", leaks.join("\n"));
}

/// The sweep above is only worth something if dispatch reaches the handlers.
#[gpui::test]
fn the_same_dispatch_does_edit_the_present(cx: &mut gpui::TestAppContext) {
    let (editor, window) = cx.add_window_view(|window, cx| {
        let editor =
            Editor::new(cx, "live text", SpanSet::default(), BlockMap::default());
        window.focus(&editor.focus_handle, cx);
        editor
    });
    editor.update_checked(window, |editor, _| editor.selected_range = 0..5);
    window.dispatch_action(Backspace);
    editor.update_checked(window, |editor, _| assert_eq!(editor.doc.text(), "text"));
}

/// An input method (on Linux a dead key is enough) composes through its own
/// door, not the typing one.
#[gpui::test]
fn composing_text_leaves_the_present_alone(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "live text");
    in_window(cx, &editor, |editor, window, cx| {
        park(editor, "past");
        editor.replace_and_mark_text_in_range(None, "に", None, window, cx);
        assert_eq!(editor.doc.text(), "live text");
    });
}

#[gpui::test]
fn replacing_leaves_the_present_alone(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "cat cat");
    cx.update_entity(&editor, |editor, cx| {
        park(editor, "past");
        editor.palette_query = "cat".into();
        editor.replace_input = Some(cx.new(|cx| TextField::single(cx, "dog".to_owned())));
        editor.replace_all(cx);
        assert_eq!(editor.doc.text(), "cat cat");
        editor.replace_current("dog".into(), cx);
        assert_eq!(editor.doc.text(), "cat cat");
    });
}

/// The preview's offsets mean nothing in the live text, which may be shorter.
#[gpui::test]
fn a_note_on_a_longer_past_does_not_crash(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "short");
    in_window(cx, &editor, |editor, window, cx| {
        park(editor, "a much longer past version");
        editor.selected_range = 0..20;
        editor.add_note(&AddNote, window, cx);
        assert_eq!(editor.doc.notes().notes().len(), 0);
    });
}

// ---- Footnotes --------------------------------------------------------------

#[gpui::test]
fn a_footnote_on_a_selection_keeps_the_selected_words(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "keep these words");
    in_window(cx, &editor, |editor, window, cx| {
        editor.selected_range = 0..10;
        editor.insert_footnote(&InsertFootnote, window, cx);
        assert_eq!(editor.doc.text(), "keep these1 words\n");
        assert!(matches!(editor.doc.blocks().kind(1), BlockKind::FootnoteDef { .. }));
        assert_eq!(editor.selected_range, editor.doc.len_bytes()..editor.doc.len_bytes());
    });
}

/// With a Scraps pile the end of the document is not the end of the piece,
/// and only the piece is exported.
#[gpui::test]
fn a_footnote_definition_stays_with_the_piece(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "the piece\na scrap");
    in_window(cx, &editor, |editor, window, cx| {
        editor.selected_range = 10..17;
        editor.set_aside(&SetAside, window, cx);
        assert!(editor.doc.scraps_char_range().is_some(), "there is a pile");
        editor.selected_range = 9..9;
        editor.insert_footnote(&InsertFootnote, window, cx);
        editor.replace_text_in_range(None, "the definition", window, cx);
        let (piece, _, kinds) = editor.doc.manuscript_slice();
        assert!(piece.contains("the definition"), "{piece:?}");
        assert_eq!(piece.split('\n').count(), kinds.len());
        assert!(
            kinds.kinds().iter().any(|k| matches!(k, BlockKind::FootnoteDef { .. })),
            "{kinds:?}"
        );
        let pile = editor.doc.scraps_char_range().unwrap();
        assert_eq!(editor.doc.rope().slice(pile).to_string(), "a scrap");
    });
}

// ---- Hard line breaks -------------------------------------------------------

/// Markdown's two trailing spaces import as U+2028: three bytes, not one.
#[gpui::test]
fn the_caret_walks_across_every_kind_of_line_break(cx: &mut gpui::TestAppContext) {
    let (imported, ..) = strop_core::markdown::from_markdown("roses  \nviolets");
    for text in [imported.as_str(), "a\r\nb", "a\u{85}b", "a\nb"] {
        let editor = editor(cx, text);
        in_window(cx, &editor, |editor, window, cx| {
            let len = editor.doc.len_bytes();
            let mut there = vec![0];
            while editor.selected_range.end < len {
                editor.right(&Right, window, cx);
                there.push(editor.selected_range.end);
                assert!(there.len() <= len + 1, "{text:?}: stuck at {there:?}");
            }
            let mut back = vec![len];
            while editor.selected_range.end > 0 {
                editor.left(&Left, window, cx);
                back.push(editor.selected_range.end);
                assert!(back.len() <= len + 1, "{text:?}: stuck at {back:?}");
            }
            back.reverse();
            assert_eq!(there, back, "{text:?}");
            assert!(there.iter().all(|&at| text.is_char_boundary(at)), "{there:?}");
        });
    }
}

#[gpui::test]
fn deleting_and_setting_aside_across_a_hard_break(cx: &mut gpui::TestAppContext) {
    let (text, ..) = strop_core::markdown::from_markdown("roses  \nviolets");
    let break_at = text.find('\u{2028}').expect("the importer keeps the break");
    let joined = text.replace('\u{2028}', "");
    for forward in [true, false] {
        let editor = editor(cx, &text);
        in_window(cx, &editor, |editor, window, cx| {
            if forward {
                editor.selected_range = break_at..break_at;
                editor.delete(&Delete, window, cx);
            } else {
                let after = break_at + '\u{2028}'.len_utf8();
                editor.selected_range = after..after;
                editor.backspace(&Backspace, window, cx);
            }
            assert_eq!(editor.doc.text(), joined);
        });
    }
    for caret in [0, text.len()] {
        let editor = editor(cx, &text);
        in_window(cx, &editor, |editor, window, cx| {
            editor.selected_range = caret..caret;
            editor.set_aside(&SetAside, window, cx);
            assert!(editor.doc.scraps_char_range().is_some());
        });
    }
}
