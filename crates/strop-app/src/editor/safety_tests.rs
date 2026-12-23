//! What the editor owes the manuscript: the past cannot be edited, a verb
//! never eats words it was not asked to, and nothing on disk is buried.
//! A child module of `editor` for its private state.

use super::files_menu::RenameRefused;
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
        kinds: vec![BlockKind::default(); strop_core::lines::split(past).count()],
        boundary: None,
        page: Default::default(),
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
        ("yank", Box::new(Yank)),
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
                format!("{:?}", editor.doc.spans()),
                editor.doc.blocks().kinds().to_vec(),
                format!("{:?}", editor.doc.notes().notes()),
                format!("{:?}", editor.doc.graveyard().entries()),
            )
        };
        // Once with a selection, once with a bare caret at a heading start:
        // the verbs take different paths for the two.
        for selection in [0..10, 0..0] {
            let before = editor.update_checked(window, |editor, _| {
                // Something to undo, and something to redo.
                editor.doc.edit_bytes(0..0, "one ");
                editor.doc.edit_bytes(0..0, "two ");
                editor.doc.undo();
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
        editor.omni.query = "cat".into();
        editor.omni.replace_input = Some(cx.new(|cx| TextField::single(cx, "dog".to_owned())));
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

#[gpui::test]
fn replace_all_means_all_and_undoes_as_one(cx: &mut gpui::TestAppContext) {
    let text = "cat and ".repeat(1200);
    let editor = editor(cx, &text);
    cx.update_entity(&editor, |editor, cx| {
        let bold = editor.doc.rope().byte_to_char(0)..3;
        editor.doc.toggle_format(bold, InlineAttr::Strong);
        editor.omni.query = "cat".into();
        editor.omni.replace_input = Some(cx.new(|cx| TextField::single(cx, "horse".to_owned())));
        editor.replace_all(cx);
        assert_eq!(editor.doc.text(), "horse and ".repeat(1200));
        assert_eq!(editor.omni.replace_result.as_deref(), Some("Replaced 1200 in the piece"));
        assert_eq!(editor.doc.spans().spans()[0].range, 0..5, "a bold word stays bold");
        editor.doc.undo();
        assert_eq!(editor.doc.text(), text);
    });
}

// ---- Composed input (IME, dead keys) ----

#[gpui::test]
fn composing_puts_the_caret_where_the_input_method_says(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "Я 🙂 пишу ");
    cx.update_entity(&editor, |editor, cx| {
        let end = editor.doc.len_bytes();
        editor.selected_range = end..end;
        // Three characters, nine bytes; the caret after the second.
        editor.mark_text(None, "にほん", Some(2..2), cx);
        assert_eq!(editor.selected_range, end + 6..end + 6);
        assert_eq!(editor.marked_range, Some(end..end + 9));
        // And past the end is the end.
        editor.mark_text(None, "日", Some(9..9), cx);
        assert_eq!(editor.selected_range, end + 3..end + 3);
    });
}

#[gpui::test]
fn composing_over_a_long_selection_keeps_it_in_the_graveyard(cx: &mut gpui::TestAppContext) {
    let long = "a passage nobody meant to lose ".repeat(5);
    let editor = editor(cx, &format!("before {long}after"));
    cx.update_entity(&editor, |editor, cx| {
        editor.selected_range = 7..7 + long.len();
        editor.mark_text(None, "に", None, cx);
        editor.mark_text(None, "日本", None, cx);
        assert_eq!(editor.doc.text(), "before 日本after");
        let filed: Vec<_> =
            editor.doc.graveyard().entries().iter().map(|e| e.text.clone()).collect();
        assert_eq!(filed, [long], "the passage once, the preedit never");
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

/// The page draws one paragraph per block, in the block's own kind.
#[gpui::test]
fn styles_stay_on_their_own_paragraphs_after_a_hard_break(cx: &mut gpui::TestAppContext) {
    for sep in ["\u{2028}", "\r\n", "\u{85}", "\n"] {
        let text = format!("roses{sep}violets\nA Heading\nplain");
        let mut blocks = BlockMap::new(4);
        blocks.set_kind(2, BlockKind::Heading(1));
        let (editor, window) = cx.add_window_view(|_, cx| {
            Editor::new(cx, &text, SpanSet::default(), blocks)
        });
        window.run_until_parked();
        editor.update_checked(window, |editor, _| {
            let frame = editor.last_frame.as_ref().expect("the window drew");
            let drawn: Vec<(&str, bool)> = frame
                .paragraphs
                .iter()
                .map(|p| (&text[p.range.clone()], p.font_size > frame.paragraphs[0].font_size))
                .collect();
            assert_eq!(
                drawn,
                [("roses", false), ("violets", false), ("A Heading", true), ("plain", false)],
                "{sep:?}"
            );
        });
    }
}

// ---- Export -----------------------------------------------------------------

fn home(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("strop-safety-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn stored(cx: &mut gpui::TestAppContext, path: &std::path::Path) -> gpui::Entity<Editor> {
    let (store, loaded) = Store::open(path).unwrap();
    let text = loaded.map(|l| l.text).unwrap_or_default();
    cx.new(|cx| {
        let mut editor = Editor::new(cx, &text, SpanSet::default(), BlockMap::default());
        editor.attach_store(store, cx);
        editor
    })
}

/// `essay.md` is very often the file this document was imported from.
#[gpui::test]
fn export_asks_before_replacing_a_file_it_did_not_write(cx: &mut gpui::TestAppContext) {
    let dir = home("export");
    let original = dir.join("essay.md");
    std::fs::write(&original, "the original").unwrap();
    let editor = stored(cx, &dir.join("essay.strop"));
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.edit_bytes(0..0, "a draft");
        editor.export_markdown(&ExportMarkdown, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&original).unwrap(), "the original");
    assert!(cx.did_prompt_for_new_path(), "the writer is asked where to");
    let elsewhere = dir.join("elsewhere.md");
    cx.simulate_new_path_selection(|_| Some(elsewhere.clone()));
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&original).unwrap(), "the original");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap().trim_end(), "a draft");
}

/// A dialog can stay up for as long as it likes.
#[gpui::test]
fn a_markdown_copy_has_what_was_typed_under_the_dialog(cx: &mut gpui::TestAppContext) {
    let dir = home("typed-under");
    std::fs::write(dir.join("essay.md"), "someone's").unwrap(); // so that Export asks
    let editor = stored(cx, &dir.join("essay.strop"));
    for (name, copy) in [("copy.md", true), ("export.md", false)] {
        let to = dir.join(name);
        in_window(cx, &editor, |editor, window, cx| match copy {
            true => editor.save_copy_as(&SaveCopyAs, window, cx),
            false => editor.export_markdown(&ExportMarkdown, window, cx),
        });
        cx.run_until_parked();
        cx.update_entity(&editor, |editor, _| editor.doc.edit_bytes(0..0, "late "));
        cx.simulate_new_path_selection(|_| Some(to.clone()));
        cx.run_until_parked();
        let words = cx.read_entity(&editor, |editor, _| editor.doc.text());
        assert_eq!(std::fs::read_to_string(&to).unwrap().trim_end(), words.trim_end(), "{name}");
    }
}

/// Exporting again after an edit is the ordinary rhythm, not a question —
/// until someone else has touched the exported file.
#[gpui::test]
fn export_replaces_its_own_last_export_without_asking(cx: &mut gpui::TestAppContext) {
    let dir = home("re-export");
    let target = dir.join("essay.md");
    let editor = stored(cx, &dir.join("essay.strop"));
    let export = |cx: &mut gpui::TestAppContext, typed: &'static str| {
        in_window(cx, &editor, |editor, window, cx| {
            editor.doc.edit_bytes(0..0, typed);
            editor.export_markdown(&ExportMarkdown, window, cx);
        });
        cx.run_until_parked();
    };
    export(cx, "one");
    assert_eq!(std::fs::read_to_string(&target).unwrap().trim_end(), "one");
    export(cx, "two ");
    assert_eq!(std::fs::read_to_string(&target).unwrap().trim_end(), "two one");
    assert!(!cx.did_prompt_for_new_path());
    std::fs::write(&target, "polished by hand").unwrap();
    export(cx, "three ");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "polished by hand");
    assert!(cx.did_prompt_for_new_path());
}

// ---- The file changed outside this window -----------------------------------

/// A saved document open here, then rewritten by someone else.
fn conflicted(
    cx: &mut gpui::TestAppContext,
    tag: &str,
) -> (std::path::PathBuf, gpui::Entity<Editor>) {
    let path = home(tag).join("essay.strop");
    let (first, _) = Store::open(&path).unwrap();
    first.seed("base");
    first.save().unwrap();
    let editor = stored(cx, &path);
    let (theirs, _) = Store::open(&path).unwrap();
    theirs.apply(&[strop_core::buffer::TextOp { pos: 0, delete: 0, insert: "theirs ".into() }]);
    theirs.save().unwrap();
    (path, editor)
}

fn text_at(path: &std::path::Path) -> String {
    Store::open(path).unwrap().1.unwrap().text
}

fn wait_out_the_save(editor: &mut Editor) {
    if let Some(pending) = editor.saving.latest.as_ref() {
        let generation = pending.generation;
        let completion = editor.saving.worker.as_ref().unwrap().wait_for(generation);
        editor.apply_save_completion(completion);
    }
}

/// A laptop left open overnight holds only its own session seal.
#[gpui::test]
fn an_idle_window_yields_to_the_changed_file(cx: &mut gpui::TestAppContext) {
    let (path, editor) = conflicted(cx, "conflict-idle");
    let before = std::fs::read(&path).unwrap();
    cx.update_entity(&editor, |editor, cx| {
        editor.store.as_ref().unwrap().add_checkpoint("Session start", false);
        editor.saving.quit_guard = QuitGuard::Saving;
        editor.settle_quit(cx);
        wait_out_the_save(editor);
        // What the wake and the heartbeat do, in their order.
        editor.merge_changed_file(false);
        editor.finish_quit_if_ready(cx);
        assert!(matches!(editor.saving.quit_guard, QuitGuard::Bypass));
        // main.rs flushes once more on the way out, and salvages on error.
        editor.flush_saves().unwrap();
    });
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[gpui::test]
fn words_from_both_sides_end_up_in_one_document(cx: &mut gpui::TestAppContext) {
    let (path, editor) = conflicted(cx, "merge");
    cx.update_entity(&editor, |editor, _| {
        let end = editor.doc.len_bytes();
        editor.doc.edit_bytes(end..end, " ours");
        let caret = editor.doc.len_bytes();
        editor.selected_range = caret..caret;
        editor.flush_saves().unwrap();
        assert_eq!(editor.doc.text(), "theirs base ours");
        assert_eq!(editor.selected_range.start, editor.doc.len_bytes(), "the caret stays put");
        assert!(editor.saving.error.is_none());
        assert!(!editor.saving.dirty);
    });
    assert_eq!(text_at(&path), "theirs base ours");
    // Nothing was put beside it: there is one document, as before.
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    // And each version, whole, is one step back in History.
    let (store, _) = Store::open(&path).unwrap();
    let texts: Vec<_> =
        store.checkpoints().into_iter().filter_map(|c| c.state).map(|s| s.text).collect();
    assert!(texts.contains(&"theirs base".to_owned()), "{texts:?}");
}

#[gpui::test]
fn a_merge_is_one_undo_and_saves_on(cx: &mut gpui::TestAppContext) {
    let (path, editor) = conflicted(cx, "merge-undo");
    cx.update_entity(&editor, |editor, _| {
        let end = editor.doc.len_bytes();
        editor.doc.edit_bytes(end..end, " ours");
        editor.flush_saves().unwrap();
        editor.doc.undo();
        assert_eq!(editor.doc.text(), "base ours");
        editor.doc.redo();
        assert_eq!(editor.doc.text(), "theirs base ours");
        editor.doc.edit_bytes(0..0, "later ");
        editor.flush_saves().unwrap();
    });
    assert_eq!(text_at(&path), "later theirs base ours");
}

#[gpui::test]
fn a_changed_file_does_not_stop_the_quit(cx: &mut gpui::TestAppContext) {
    let (path, editor) = conflicted(cx, "merge-quit");
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(4..4, " ours");
        editor.saving.quit_guard = QuitGuard::Saving;
        editor.settle_quit(cx);
        for _ in 0..3 {
            wait_out_the_save(editor);
            editor.finish_quit_if_ready(cx);
        }
        assert!(matches!(editor.saving.quit_guard, QuitGuard::Bypass));
    });
    assert_eq!(text_at(&path), "theirs base ours");
}

/// Nothing in common to merge on: the other file keeps its name and every
/// byte, and this document goes on under a name of its own.
#[gpui::test]
fn an_unrelated_file_and_this_one_both_stay_whole(cx: &mut gpui::TestAppContext) {
    for (tag, unreadable) in [("apart", false), ("apart-garbage", true)] {
        let path = home(tag).join("essay.strop");
        let (first, _) = Store::open(&path).unwrap();
        first.seed("ours");
        first.save().unwrap();
        let editor = stored(cx, &path);
        std::fs::remove_file(&path).unwrap();
        if unreadable {
            std::fs::write(&path, "not a document").unwrap();
        } else {
            let (other, _) = Store::open(&path).unwrap();
            other.seed("another essay");
            other.save().unwrap();
        }
        let theirs = std::fs::read(&path).unwrap();
        let beside = path.with_file_name("essay (separate copy).strop");
        cx.update_entity(&editor, |editor, _| {
            editor.doc.edit_bytes(4..4, " and more");
            editor.flush_saves().unwrap();
            assert_eq!(editor.store.as_ref().unwrap().path(), beside);
            editor.doc.edit_bytes(0..0, "still ");
            editor.flush_saves().unwrap();
        });
        assert_eq!(std::fs::read(&path).unwrap(), theirs);
        assert_eq!(text_at(&beside), "still ours and more");
    }
}

#[gpui::test]
fn the_other_version_is_one_click_away(cx: &mut gpui::TestAppContext) {
    let (_, editor) = conflicted(cx, "merge-show");
    in_window(cx, &editor, |editor, window, cx| {
        let end = editor.doc.len_bytes();
        editor.doc.edit_bytes(end..end, " and much more of ours");
        editor.flush_saves().unwrap();
        assert!(matches!(editor.saving.file_news, Some(FileNews::Merged { both: true })));
        editor.show_other_version(window, cx);
        assert!(editor.strip.is_parked());
        assert_eq!(editor.history_preview.as_ref().unwrap().text, "theirs base");
        assert_eq!(editor.doc.text(), "theirs base and much more of ours");
    });
}

/// The page is showing the past: the present waits its turn.
#[gpui::test]
fn a_merge_waits_for_the_writer_to_come_back(cx: &mut gpui::TestAppContext) {
    let (path, editor) = conflicted(cx, "merge-parked");
    cx.update_entity(&editor, |editor, _| {
        editor.doc.edit_bytes(4..4, " ours");
        editor.strip.open = true;
        editor.strip.parked = true;
        editor.save_now().unwrap();
        wait_out_the_save(editor);
        editor.merge_changed_file(false);
        assert_eq!(editor.doc.text(), "base ours");
        editor.strip.parked = false;
        editor.merge_changed_file(false);
        assert_eq!(editor.doc.text(), "theirs base ours");
        // The open strip already shows the version that was set aside.
        let bake = editor.strip.bake.as_ref().unwrap();
        assert_eq!(bake.aside_ms.len(), 1);
        let aside = editor.strip_preview_at(bake.aside_ms[0]).unwrap();
        assert!(["theirs base", "base ours"].contains(&aside.text.as_str()));
        let now = editor.strip_preview_at(i64::MAX).unwrap();
        assert_eq!(now.text, "theirs base ours");
        editor.flush_saves().unwrap();
    });
    assert_eq!(text_at(&path), "theirs base ours");
}

/// The search field remembers which match is chosen by its number, and the
/// other side may have brought another match before it.
#[gpui::test]
fn a_merge_waits_for_the_search_to_close(cx: &mut gpui::TestAppContext) {
    let (_, editor) = conflicted(cx, "merge-find");
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.edit_bytes(4..4, " ours");
        editor.open_omni("ours".into(), window, cx);
        editor.save_now().unwrap();
        wait_out_the_save(editor);
        editor.merge_changed_file(false);
        assert_eq!(editor.doc.text(), "base ours");
        editor.close_palette(window, cx);
        editor.merge_changed_file(false);
        assert_eq!(editor.doc.text(), "theirs base ours");
    });
}

/// Away in the Scraps while the piece grows at its head: the way home still
/// leads to the same letter.
#[gpui::test]
fn the_way_home_follows_a_merge(cx: &mut gpui::TestAppContext) {
    let (_, editor) = conflicted(cx, "merge-home");
    cx.update_entity(&editor, |editor, _| {
        editor.doc.edit_bytes(4..4, " ours");
        editor.excursion = Some((2, 0.0));
        editor.last_manuscript_caret = 3;
        editor.pile_end = Some(9);
        editor.flush_saves().unwrap();
        assert_eq!(editor.doc.text(), "theirs base ours");
        assert_eq!(editor.excursion, Some((9, 0.0)));
        assert_eq!((editor.last_manuscript_caret, editor.pile_end), (10, Some(16)));
    });
}

/// Bold, or a note, is a change like any other, and the titlebar says so.
#[gpui::test]
fn a_merge_without_new_words_is_announced(cx: &mut gpui::TestAppContext) {
    let path = home("merge-bold").join("essay.strop");
    let (first, _) = Store::open(&path).unwrap();
    first.seed("base");
    first.save().unwrap();
    let editor = stored(cx, &path);
    let (theirs, loaded) = Store::open(&path).unwrap();
    let loaded = loaded.unwrap();
    let mut doc = Document::new(&loaded.text, loaded.spans, loaded.blocks);
    doc.toggle_format(0..4, InlineAttr::Strong);
    theirs.save_with_state(doc.spans(), doc.blocks(), &doc.export_history(0), doc.notes(),
        doc.journal(), doc.graveyard(), doc.provenance()).unwrap();
    cx.update_entity(&editor, |editor, _| {
        editor.doc.edit_bytes(4..4, " ours");
        editor.flush_saves().unwrap();
        assert_eq!(editor.doc.text(), "base ours");
        assert!(editor.doc.spans().covers(0..4, &InlineAttr::Strong));
        assert!(matches!(editor.saving.file_news, Some(FileNews::Merged { .. })));
    });
}

/// The window that has "essay (separate copy)" open may not have saved it
/// yet: the name is free on disk and taken all the same.
#[gpui::test]
fn a_separate_copy_takes_no_name_another_window_holds(cx: &mut gpui::TestAppContext) {
    use crate::single_instance::{Claim, claim};
    let path = home("apart-held").join("essay.strop");
    let (first, _) = Store::open(&path).unwrap();
    first.seed("ours");
    first.save().unwrap();
    let editor = stored(cx, &path);
    let held = path.with_file_name("essay (separate copy).strop");
    let Ok(Claim::Primary(_unborn)) = claim(&held) else { panic!("their claim") };
    std::fs::write(&path, "not a document").unwrap();
    let next = path.with_file_name("essay (separate copy 2).strop");
    cx.update_entity(&editor, |editor, cx| {
        let Ok(Claim::Primary(guard)) = claim(&path) else { panic!("our claim") };
        editor.hold_instance(guard, cx);
        editor.doc.edit_bytes(4..4, " and more");
        editor.flush_saves().unwrap();
        assert_eq!(editor.store.as_ref().unwrap().path(), next);
        assert!(matches!(claim(&next), Ok(Claim::AlreadyOpen)), "and holds its own");
    });
    assert!(!held.exists());
    assert_eq!(text_at(&next), "ours and more");
}

// ---- Renaming takes the claim along -------------------------------------------

#[gpui::test]
fn a_renamed_document_is_still_claimed(cx: &mut gpui::TestAppContext) {
    use crate::single_instance::{Claim, claim};
    let old = home("rename").join("draft.strop");
    let new = old.with_file_name("essay.strop");
    let editor = stored(cx, &old);
    cx.update_entity(&editor, |editor, cx| {
        let Ok(Claim::Primary(guard)) = claim(&old) else { panic!("first claim") };
        editor.hold_instance(guard, cx);
        editor.doc.edit_bytes(0..0, "words");
        editor.flush_saves().unwrap();
        editor.move_document(new.clone()).unwrap();
        assert!(matches!(claim(&new), Ok(Claim::AlreadyOpen)), "the new name is held");
        assert!(matches!(claim(&old), Ok(Claim::Primary(_))), "the old name is free");
    });
}

#[gpui::test]
fn renaming_onto_a_name_another_window_holds_is_refused(cx: &mut gpui::TestAppContext) {
    use crate::single_instance::{Claim, claim};
    let old = home("rename-held").join("draft.strop");
    // Held but not yet saved: nothing on disk gives it away.
    let held = old.with_file_name("essay.strop");
    let Ok(Claim::Primary(_theirs)) = claim(&held) else { panic!("their claim") };
    let editor = stored(cx, &old);
    cx.update_entity(&editor, |editor, cx| {
        let Ok(Claim::Primary(guard)) = claim(&old) else { panic!("our claim") };
        editor.hold_instance(guard, cx);
        assert!(matches!(
            editor.move_document(held.clone()),
            Err(RenameRefused::Taken("another window has this name"))
        ));
        assert_eq!(editor.store.as_ref().unwrap().path(), old);
    });
}

/// The dialog owns the keyboard while it is up; Esc must be its way out.
#[gpui::test]
fn escape_leaves_the_failed_quit(cx: &mut gpui::TestAppContext) {
    let (editor, window) = cx.add_window_view(|window, cx| {
        let editor = Editor::new(cx, "ours", SpanSet::default(), BlockMap::default());
        window.focus(&editor.quit_focus, cx);
        editor
    });
    window.update(|window, cx| {
        bind_keys(cx);
        editor.update_checked(cx, |editor, cx| {
            editor.saving.quit_guard = QuitGuard::Failed("disk full".into());
            window.focus(&editor.quit_focus, cx);
            cx.notify();
        });
    });
    window.run_until_parked();
    window.simulate_keystrokes("escape");
    editor.update_checked(window, |editor, _| {
        assert!(matches!(editor.saving.quit_guard, QuitGuard::Idle));
    });
}

/// X11 announces a compose key with an empty preedit, before any character
/// exists. The selection stays until there is something to put in its place.
#[gpui::test]
fn a_compose_key_does_not_eat_the_selection(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "keep these words", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        editor.selected_range = 5..10;
        editor.mark_text(None, "", None, cx);
        assert_eq!(editor.doc.text(), "keep these words");
        assert_eq!(editor.selected_range, 5..10);
        editor.mark_text(None, "é", None, cx);
        assert_eq!(editor.doc.text(), "keep é words");
        // Emptied by the writer, a running composition does go away.
        editor.mark_text(None, "", None, cx);
        assert_eq!(editor.doc.text(), "keep  words");
    });
}

/// macOS names the part of the composition to replace, counted from where
/// the composition began.
#[gpui::test]
fn a_composition_replaces_its_own_part_not_the_first_page(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "первая page: ", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        let end = editor.doc.len_bytes();
        editor.selected_range = end..end;
        editor.mark_text(None, "にほん", None, cx);
        editor.mark_text(Some(0..2), "日", None, cx);
        assert_eq!(editor.doc.text(), "первая page: 日ん");
    });
}

/// An undone heading has no words to report, and is a change all the same.
#[gpui::test]
fn an_undone_format_is_saved(cx: &mut gpui::TestAppContext) {
    let path = home("undo-format").join("essay.strop");
    let (first, _) = Store::open(&path).unwrap();
    first.seed("title");
    first.save().unwrap();
    let editor = stored(cx, &path);
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.set_block_kind(0, BlockKind::Heading(1));
        editor.mark_dirty();
        editor.flush_saves().unwrap();
        for (kind, redo) in [(BlockKind::Paragraph, false), (BlockKind::Heading(1), true)] {
            match redo {
                true => editor.redo(&Redo, window, cx),
                false => editor.undo(&Undo, window, cx),
            }
            assert!(!editor.quit_close_clean());
            editor.flush_saves().unwrap();
            let (_, loaded) = Store::open(&path).unwrap();
            assert_eq!(*loaded.unwrap().blocks.kind(0), kind);
        }
    });
}

/// The caret stands past the end of the live text, in a longer past.
#[gpui::test]
fn a_longer_past_never_reaches_into_the_present(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "short");
    in_window(cx, &editor, |editor, window, cx| {
        park(editor, "a past much longer than the présent");
        editor.selected_range = 30..34;
        editor.newline(&Newline, window, cx);
        assert_eq!(editor.doc.text(), "short");
        editor.publish_primary(cx);
        editor.extend_cursor(20, false, cx);
    });
}

#[gpui::test]
fn closing_from_a_longer_past_still_merges(cx: &mut gpui::TestAppContext) {
    let (path, editor) = conflicted(cx, "merge-past");
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(4..4, " ours");
        park(editor, "a past much longer than the present");
        editor.strip.saved_sel = Some(4..9);
        editor.selected_range = 30..34;
        editor.saving.quit_guard = QuitGuard::Saving;
        editor.settle_quit(cx);
        for _ in 0..3 {
            wait_out_the_save(editor);
            editor.finish_quit_if_ready(cx);
        }
        let live = editor.strip.saved_sel.clone().unwrap();
        assert_eq!(editor.doc.slice_bytes(live), " ours");
    });
    assert_eq!(text_at(&path), "theirs base ours");
}

/// A Markdown file opened and copied before the first keystroke.
#[gpui::test]
fn a_copy_of_an_untouched_import_has_the_words(cx: &mut gpui::TestAppContext) {
    let dir = home("unborn-copy");
    let path = dir.join("essay.strop");
    let editor = stored(cx, &path);
    cx.update_entity(&editor, |editor, _| {
        let mut blocks = BlockMap::new(1);
        blocks.set_kind(0, BlockKind::Heading(2));
        editor.doc = Document::new("imported", SpanSet::default(), blocks.clone());
        editor.saving.pending_birth = Some(("imported".into(), SpanSet::default(), blocks));
        editor.save_copy_to(&dir.join("copy.strop")).unwrap();
        assert!(editor.saving.pending_birth.is_some());
    });
    assert!(!path.exists(), "a copy brings the original into being");
    let (_, loaded) = Store::open(dir.join("copy.strop")).unwrap();
    let loaded = loaded.unwrap();
    assert_eq!(loaded.text, "imported");
    assert_eq!(*loaded.blocks.kind(0), BlockKind::Heading(2));
}

#[gpui::test]
fn a_hash_in_a_caption_keeps_the_picture(cx: &mut gpui::TestAppContext) {
    let picture = BlockKind::Image { src: "asset:pic".into(), alt: String::new() };
    let mut blocks = BlockMap::new(1);
    blocks.set_kind(0, picture.clone());
    let editor = cx.new(|cx| Editor::new(cx, "1 in the series", SpanSet::default(), blocks));
    in_window(cx, &editor, |editor, window, cx| {
        editor.selected_range = 0..0;
        editor.replace_text_in_range(None, "#", window, cx);
        editor.replace_text_in_range(None, " ", window, cx);
        assert_eq!(*editor.doc.blocks().kind(0), picture);
        assert_eq!(editor.doc.text(), "# 1 in the series");
    });
}

/// Text with a Windows line break in it, copied and pasted inside Strop.
#[test]
fn copied_offsets_fit_the_copied_words() {
    let words = "A\r\né\nZ";
    let envelope = RichClipboardEnvelope {
        v: RICH_CLIPBOARD_VERSION,
        text_len: words.len(),
        rich: RichPaste {
            spans: Vec::new(),
            blocks: vec![ClipboardBlock { range: 3..6, kind: BlockKind::Heading(1), complete: true }],
            starts_at_boundary: true,
            ends_at_boundary: true,
        },
        image_asset_ids: Vec::new(),
    };
    let metadata = serde_json::to_string(&envelope).unwrap();
    let item = ClipboardItem::new_string_with_metadata(words.into(), metadata);
    let (text, rich) = clipboard_text_and_rich(&item, false).unwrap();
    let mut doc = Document::new("", SpanSet::default(), BlockMap::new(1));
    doc.paste_rich(0..0, &text, &rich.unwrap());
    assert_eq!(*doc.blocks().kind(1), BlockKind::Heading(1));
}

/// A failed export or copy is said in the window, until one works.
#[gpui::test]
fn a_file_that_was_not_made_is_news(cx: &mut gpui::TestAppContext) {
    let dir = home("not-made");
    let editor = stored(cx, &dir.join("essay.strop"));
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.edit_bytes(0..0, "words");
        editor.flush_saves().unwrap();
        // Something that is no file stands where the export goes.
        std::fs::create_dir(dir.join("essay.md")).unwrap();
        editor.export_markdown(&ExportMarkdown, window, cx);
        assert!(matches!(editor.saving.file_news, Some(FileNews::Failed("Not exported", _))));
        std::fs::remove_dir(dir.join("essay.md")).unwrap();
        editor.export_markdown(&ExportMarkdown, window, cx);
        assert_eq!(editor.saving.file_news, None);
        assert!(dir.join("essay.md").is_file());
    });
}

#[gpui::test]
fn a_rename_that_works_takes_the_bad_news_back(cx: &mut gpui::TestAppContext) {
    let dir = home("renamed-after-all");
    let editor = stored(cx, &dir.join("essay.strop"));
    cx.update_entity(&editor, |editor, _| {
        editor.doc.edit_bytes(0..0, "words");
        editor.flush_saves().unwrap();
        editor.file_failed("Not renamed", &std::io::Error::other("the disk was away"));
        editor.move_document(dir.join("novel.strop")).unwrap();
        assert!(dir.join("novel.strop").is_file());
        assert_eq!(editor.saving.file_news, None);
    });
}

/// Asked of GPUI itself, in the places as they are nested.
#[gpui::test]
fn on_a_mac_a_sheet_closes_without_the_app(cx: &mut gpui::TestAppContext) {
    let keymap = gpui::Keymap::new(cx.update(|cx| bindings(Os::Mac, cx)));
    let does = |chord: &str, places: &[&str]| {
        let stack: Vec<_> = places.iter().map(|p| gpui::KeyContext::parse(p).unwrap()).collect();
        let (found, _) = keymap.bindings_for_input(&[gpui::Keystroke::parse_with_os(chord, gpui::OperatingSystem::Mac).unwrap()], &stack);
        found.first().map(|b| b.action().name().rsplit("::").next().unwrap().to_owned())
    };
    assert_eq!(does("cmd-w", &["AuxWindow"]).as_deref(), Some("EscapeMode"));
    assert_eq!(does("cmd-w", &["App", "Editor"]).as_deref(), Some("Quit"));
    assert_eq!(does("cmd-w", &["App", "ColdRead"]).as_deref(), Some("Quit"));
    assert_eq!(does("ctrl-a", &["App", "Editor"]).as_deref(), Some("ToParagraphStart"));
    assert_eq!(does("cmd-left", &["App", "Editor"]).as_deref(), Some("Home"));
}

/// GPUI reports ⇧8 as whatever it types, "(" in Berlin and "*" in Boston.
#[gpui::test]
fn on_a_mac_no_chord_depends_on_the_digits_signs(cx: &mut gpui::TestAppContext) {
    for binding in cx.update(|cx| bindings(Os::Mac, cx)) {
        let key = binding.keystrokes()[0].inner().clone();
        let digit = key.modifiers.shift && key.key.chars().all(|c| c.is_ascii_digit());
        assert!(!digit && !"!@#$%^&*()".contains(&key.key), "{}", key.unparse(gpui::OperatingSystem::Linux));
    }
}

#[gpui::test]
fn the_caret_walks_a_past_shorter_than_the_present(cx: &mut gpui::TestAppContext) {
    let walks: Vec<Box<dyn gpui::Action>> = vec![
        Box::new(Left), Box::new(Right), Box::new(WordLeft), Box::new(WordRight),
        Box::new(ParagraphUp), Box::new(ParagraphDown), Box::new(SelectLeft),
        Box::new(SelectWordLeft), Box::new(SelectWordRight), Box::new(SelectParagraphUp),
        Box::new(SelectParagraphDown), Box::new(Home), Box::new(End), Box::new(Up),
        Box::new(Down), Box::new(SelectToHome), Box::new(SelectToDocEnd), Box::new(Copy),
        Box::new(ToParagraphStart), Box::new(SelectToParagraphEnd), Box::new(DeleteToLineEnd),
    ];
    for past in ["one", "", "три слова", "a\u{2028}é"] {
        for walk in &walks {
            let (editor, window) = cx.add_window_view(|window, cx| {
                let editor = Editor::new(cx, "one two three", SpanSet::default(), BlockMap::default());
                window.focus(&editor.focus_handle, cx);
                editor
            });
            window.run_until_parked();
            editor.update_checked(window, |editor, cx| {
                editor.move_to(7, cx);
                park(editor, past);
                editor.strip.parked = false; // plain arrows walk the text
                cx.notify();
            });
            window.update(|window, cx| window.dispatch_action(walk.boxed_clone(), cx));
            window.run_until_parked();
            editor.read_with(window, |editor, _| {
                let range = editor.selected_range.clone();
                assert_eq!(editor.doc.text(), "one two three");
                assert!(
                    range == (7..7) || past.get(range.clone()).is_some(),
                    "{} in {past:?}: {range:?}", walk.name()
                );
            });
        }
    }
}

/// What ctrl-k takes, ctrl-y gives back, here or in a note.
#[gpui::test]
fn what_a_mac_kills_it_can_yank(cx: &mut gpui::TestAppContext) {
    let dir = home("kill-yank");
    let editor = stored(cx, &dir.join("essay.strop"));
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.edit_bytes(0..0, "alpha beta\ngamma");
        editor.move_to(6, cx);
        editor.delete_to_line_end(&DeleteToLineEnd, window, cx);
        assert_eq!(editor.doc.text(), "alpha \ngamma");
        editor.move_to(0, cx);
        editor.yank(&Yank, window, cx);
        assert_eq!(editor.doc.text(), "betaalpha \ngamma");
        // Nothing to take at the very end: the last one stays.
        editor.move_to(editor.doc.len_bytes(), cx);
        editor.delete_to_line_end(&DeleteToLineEnd, window, cx);
        editor.yank(&Yank, window, cx);
        assert_eq!(editor.doc.text(), "betaalpha \ngammabeta");
        park(editor, "the past");
        editor.yank(&Yank, window, cx);
        assert_eq!(editor.doc.text(), "betaalpha \ngammabeta");
    });
}

#[gpui::test]
fn looking_around_leaves_the_caret(cx: &mut gpui::TestAppContext) {
    let text = "a line\n".repeat(400);
    let (editor, window) = cx.add_window_view(|window, cx| {
        let editor = Editor::new(cx, &text, SpanSet::default(), BlockMap::default());
        window.focus(&editor.focus_handle, cx);
        editor
    });
    window.run_until_parked();
    let at = |window: &mut gpui::VisualTestContext| {
        window.run_until_parked();
        editor.read_with(window, |editor, _| (editor.scroll_top, editor.selected_range.clone()))
    };
    let (top, caret) = at(window);
    window.dispatch_action(ScrollPageDown);
    let (page, _) = at(window);
    assert!(page > top);
    window.dispatch_action(ScrollToEnd);
    let (end, _) = at(window);
    assert!(end > page);
    window.dispatch_action(ScrollPageUp);
    assert!(at(window).0 < end);
    window.dispatch_action(ScrollToStart);
    assert_eq!(at(window), (px(0.), caret));
}

/// docs/keymap-baseline.md §10.3: there, these keys look around and leave
/// the caret where the writer was. In the reading room they turn pages.
#[gpui::test]
fn on_a_mac_home_and_end_do_not_move_the_caret(cx: &mut gpui::TestAppContext) {
    let there = cx.update(|cx| bindings(Os::Mac, cx));
    let does = |chord: &str, place: &str| {
        there.iter().find(|b| {
            b.keystrokes()[0].inner().unparse(gpui::OperatingSystem::Linux) == chord
                && b.predicate().is_some_and(|p| p.to_string() == place)
        }).map(|b| b.action().name().rsplit("::").next().unwrap().to_owned())
    };
    for (chord, looks, turns) in [
        ("home", "ScrollToStart", "CrFirstPage"),
        ("end", "ScrollToEnd", "CrLastPage"),
        ("pageup", "ScrollPageUp", "CrPrevPage"),
        ("pagedown", "ScrollPageDown", "CrNextPage"),
    ] {
        assert_eq!(does(chord, "Editor").as_deref(), Some(looks), "{chord}");
        assert_eq!(does(chord, "ColdRead").as_deref(), Some(turns), "{chord}");
    }
    for field in ["NoteInput", "NoteComposer", "PaletteInput", "SettingsInput"] {
        assert_eq!((does("home", field), does("end", field)), (None, None), "{field}");
    }
}

/// On either system: a chord does one thing in one place, and in the
/// reading room nothing that is bound anywhere is left without an answer.
#[gpui::test]
fn the_keymap_never_contradicts_itself(cx: &mut gpui::TestAppContext) {
    for os in [Os::Mac, Os::Other] {
        let mut does: std::collections::HashMap<(String, String), String> = Default::default();
        for binding in cx.update(|cx| bindings(os, cx)) {
            let place = binding.predicate().map_or(String::new(), |p| p.to_string());
            let chord = binding.keystrokes()[0].inner().unparse(gpui::OperatingSystem::Linux);
            let action = binding.action().name().to_owned();
            let before = does.insert((chord.clone(), place.clone()), action.clone());
            assert!(
                before.as_ref().is_none_or(|b| *b == action),
                "{os:?}: {chord} in {place}: {before:?} and {action}"
            );
        }
        let pierce = ["RenameDocument", "NewDocument", "OpenFile", "ReadItCold", "strop::Quit"];
        for ((chord, place), action) in &does {
            if ["App", "Editor"].contains(&place.as_str())
                && !pierce.iter().any(|p| action.ends_with(p))
            {
                assert!(
                    does.contains_key(&(chord.clone(), "ColdRead".to_owned())),
                    "{os:?}: {chord} ({action}) says nothing in the reading room"
                );
            }
        }
        // An app chord is not shadowed by one of the editor's.
        for ((chord, place), action) in &does {
            if place == "Editor" && let Some(app) = does.get(&(chord.clone(), "App".to_owned())) {
                assert_eq!(app, action, "{os:?}: {chord}");
            }
        }
    }
}

#[gpui::test]
fn deleting_to_the_edge_of_a_line_and_past_it(cx: &mut gpui::TestAppContext) {
    let dir = home("line-deletion");
    let editor = stored(cx, &dir.join("essay.strop"));
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.edit_bytes(0..0, "one two\nthree four");
        editor.move_to(13, cx); // before the space of the second line
        editor.delete_to_line_end(&DeleteToLineEnd, window, cx);
        assert_eq!(editor.doc.text(), "one two\nthree");
        editor.move_to(3, cx);
        editor.delete_to_line_end(&DeleteToLineEnd, window, cx);
        assert_eq!(editor.doc.text(), "one\nthree");
        editor.delete_to_line_end(&DeleteToLineEnd, window, cx);
        assert_eq!(editor.doc.text(), "onethree");
    });
}

// ---- Pictures and paste ------------------------------------------------------

fn picture() -> BlockKind {
    BlockKind::Image { src: "asset:a.png".into(), alt: String::new() }
}

fn with_kinds(
    cx: &mut gpui::TestAppContext,
    text: &str,
    kinds: Vec<BlockKind>,
) -> gpui::Entity<Editor> {
    cx.new(|cx| Editor::new(cx, text, SpanSet::default(), BlockMap::from_kinds(kinds)))
}

fn copy_range(editor: &mut Editor, range: Range<usize>, cx: &mut Context<Editor>) {
    let item = editor.clipboard_item(&range);
    cx.write_to_clipboard(item);
}

#[gpui::test]
fn prose_pasted_at_a_picture_leaves_the_picture(cx: &mut gpui::TestAppContext) {
    for selected in [true, false] {
        let p = BlockKind::Paragraph;
        let editor = with_kinds(cx, "a word\n\nafter", vec![p.clone(), picture(), p]);
        cx.update_entity(&editor, |editor, cx| {
            copy_range(editor, 2..6, cx);
            if selected {
                editor.enter_image_sel(1, None, None, cx);
            } else {
                editor.selected_range = 7..7;
            }
            editor.paste_from_clipboard(false, cx);
            assert_eq!(editor.doc.text(), "a word\nword\nafter", "selected: {selected}");
            assert_eq!(editor.doc.blocks().kind(1), &picture(), "selected: {selected}");
        });
    }
}

#[gpui::test]
fn words_from_a_caption_do_not_bring_a_picture(cx: &mut gpui::TestAppContext) {
    let p = BlockKind::Paragraph;
    let editor = with_kinds(cx, "the caption\n\nafter", vec![picture(), p.clone(), p.clone()]);
    cx.update_entity(&editor, |editor, cx| {
        copy_range(editor, 4..11, cx);
        editor.selected_range = 12..12;
        editor.paste_from_clipboard(false, cx);
        assert_eq!(editor.doc.text(), "the caption\ncaption\nafter");
        assert_eq!(editor.doc.blocks().kinds(), [picture(), p.clone(), p]);
    });
}

#[gpui::test]
fn a_rich_paste_over_a_long_selection_keeps_it_in_the_graveyard(cx: &mut gpui::TestAppContext) {
    let long = "x".repeat(120);
    let editor = editor(cx, &format!("word\n{long}"));
    cx.update_entity(&editor, |editor, cx| {
        copy_range(editor, 0..4, cx);
        editor.selected_range = 5..125;
        editor.paste_from_clipboard(false, cx);
        assert_eq!(editor.doc.text(), "word\nword");
        assert_eq!(editor.doc.graveyard().entries()[0].text, long);
        editor.doc.undo();
        assert_eq!(editor.doc.text(), format!("word\n{long}"));
        assert!(editor.doc.graveyard().is_empty());
    });
}

/// The caret after a new picture stands in the piece, not on the line that
/// divides it from the Scraps.
#[gpui::test]
fn typing_after_a_picture_above_the_scraps_stays_in_the_piece(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "last words\n\na scrap");
    cx.update_entity(&editor, |editor, _| {
        editor.doc.set_scrap_line(Some(1));
        let caret = editor.doc.insert_image_block(4, "asset:a.png".into());
        editor.doc.edit_bytes(caret..caret, "typed");
        assert_eq!(editor.doc.manuscript_slice().0, "last words\n\ntyped");
        let pile = editor.doc.scraps_char_range().unwrap();
        assert_eq!(editor.doc.rope().slice(pile).to_string(), "a scrap");
        assert_eq!(editor.doc.blocks().kind(1), &picture());
    });
}

fn dropped(n: usize) -> Vec<strop_core::images::Imported> {
    (0..n).map(|i| strop_core::images::Imported {
        bytes: vec![i as u8; 4], ext: "png", width: 1, height: 1,
    }).collect()
}

/// Decoding takes a moment, and by then the past may be on the page or a
/// dead key half-way.
#[gpui::test]
fn a_dropped_picture_waits_for_the_present(cx: &mut gpui::TestAppContext) {
    let editor = stored(cx, &home("late-drop").join("a.strop"));
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(0..0, "live text");
        park(editor, "the past");
        editor.land_when_present(dropped(1), None, cx);
    });
    cx.run_until_parked();
    cx.update_entity(&editor, |editor, _| {
        assert_eq!(editor.doc.text(), "live text");
        editor.strip.parked = false;
        editor.history_preview = None;
        editor.marked_range = Some(0..4);
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_entity(&editor, |editor, _| {
        assert_eq!(editor.doc.text(), "live text", "not under a composition");
        editor.marked_range = None;
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_entity(&editor, |editor, _| assert_eq!(editor.doc.text(), "\nlive text"));
}

#[gpui::test]
fn several_pasted_pictures_stand_together(cx: &mut gpui::TestAppContext) {
    let editor = stored(cx, &home("paste-many").join("a.strop"));
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(0..0, "A\nB\nC");
        editor.selected_range = 1..1;
        editor.insert_imported_images(dropped(2), cx);
        assert_eq!(editor.doc.text(), "A\n\n\nB\nC");
        let src = |ix| match editor.doc.blocks().kind(ix) {
            BlockKind::Image { src, .. } => editor.store.as_ref().unwrap().get_asset(src).unwrap(),
            other => panic!("{other:?}"),
        };
        assert_eq!((src(1), src(2)), (vec![0; 4], vec![1; 4]));
        assert_eq!(editor.selected_range, 4..4, "the caret is past them all");
    });
}

// ---- The Scraps ----------------------------------------------------------------

#[gpui::test]
fn replace_all_never_reaches_across_into_the_scraps(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "end\n\nstart, and the end\n\nstart of a scrap");
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.set_scrap_line(Some(3));
        editor.open_omni("end\n\nstart".into(), window, cx);
        editor.replace(&Replace, window, cx);
        editor.omni.replace_input.clone().unwrap()
            .update_checked(cx, |field, _| field.content = "X".into());
        editor.replace_all(cx);
        assert_eq!(editor.doc.text(), "X, and the end\n\nstart of a scrap");
        assert!(editor.doc.boundary().is_some());
    });
}

// ---- Notes ---------------------------------------------------------------------

#[gpui::test]
fn an_edited_note_can_be_undone(cx: &mut gpui::TestAppContext) {
    for new in ["B", ""] {
        let editor = editor(cx, "some words");
        in_window(cx, &editor, |editor, window, cx| {
            let id = editor.doc.add_note(0..4, "A".into(), 1);
            editor.open_composer(id, Some("A".into()), window, cx);
            let CardFocus::Composing { input, .. } = &editor.focus else { panic!() };
            input.clone().update_checked(cx, |field, _| field.content = new.into());
            editor.sync_active_note_draft(cx); // the heartbeat
            editor.finish_composing(window, cx);
            assert_eq!(editor.doc.note_body(id), Some(new).filter(|b| !b.is_empty()));
            editor.doc.undo();
            assert_eq!(editor.doc.note_body(id), Some("A"), "undoing {new:?}");
            editor.doc.redo();
            assert_eq!(editor.doc.note_body(id), Some(new).filter(|b| !b.is_empty()));
        });
    }
}

/// A crash can leave a note blank. Opened again it is an old note: what is
/// written there is a step of its own, not part of whatever came before.
#[gpui::test]
fn a_note_a_crash_left_blank_is_edited_like_any_other(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "some words");
    in_window(cx, &editor, |editor, window, cx| {
        let id = editor.doc.add_note(0..4, String::new(), 1);
        editor.open_composer(id, Some(String::new()), window, cx);
        let CardFocus::Composing { input, .. } = &editor.focus else { panic!() };
        input.clone().update_checked(cx, |field, _| field.content = "written".into());
        editor.sync_active_note_draft(cx);
        editor.finish_composing(window, cx);
        assert_eq!(editor.doc.note_body(id), Some("written"));
        editor.doc.undo();
        assert_eq!(editor.doc.note_body(id), Some(""));
        editor.doc.redo();
        assert_eq!(editor.doc.note_body(id), Some("written"));
    });
}

// ---- The past --------------------------------------------------------------------

/// "Restored" is what later restores and Compare start from: it has to have
/// the formatting and the pictures, not only the words.
#[gpui::test]
fn the_restored_version_is_recorded_whole(cx: &mut gpui::TestAppContext) {
    let editor = stored(cx, &home("restored").join("a.strop"));
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(0..0, "plain now");
        editor.flush_saves().unwrap();
        let mut spans = SpanSet::default();
        spans.add(0..5, InlineAttr::Strong);
        let blocks = BlockMap::from_kinds(vec![BlockKind::Heading(1), picture()]);
        editor.restore_to_state("title\ncap".into(), spans.clone(), blocks.clone(), 1, cx);
        let last = editor.store.as_ref().unwrap().checkpoints().pop().unwrap();
        assert_eq!(last.name, "Restored");
        let state = last.state.unwrap();
        assert_eq!((state.text.as_str(), state.spans, state.blocks), ("title\ncap", spans, blocks));
    });
}

#[gpui::test]
fn selecting_in_a_longer_past_takes_its_words(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "short");
    in_window(cx, &editor, |editor, window, cx| {
        park(editor, "a much longer past\nwith a second line");
        assert_eq!(editor.word_range_at(8), 7..13);
        assert_eq!(editor.paragraph_bounds(22), (19, 37));
        editor.selected_range = 26..32;
        editor.find(&Find, window, cx);
        assert_eq!(editor.omni.query, "second");
        editor.close_palette(window, cx);
        editor.select_all(&SelectAll, window, cx);
        assert_eq!(editor.selected_range, 0..37);
    });
}

#[gpui::test]
fn no_diagnosis_from_the_past(cx: &mut gpui::TestAppContext) {
    let editor = editor(cx, "live text");
    in_window(cx, &editor, |editor, window, cx| {
        park(editor, "past");
        editor.run_diagnosis(&RunDiagnosis, window, cx);
        editor.run_believing(&RunBelieving, window, cx);
        assert!(editor.ai.status.is_none() && editor.ai.pending.is_none());
    });
}

// ---- Files of other people's -------------------------------------------------------

/// The document was never saved, and a sync service put another one under
/// its name. Renaming ours must not carry theirs along.
#[gpui::test]
fn renaming_an_unborn_document_moves_no_file(cx: &mut gpui::TestAppContext) {
    let dir = home("rename-unborn");
    let (old, new) = (dir.join("essay.strop"), dir.join("mine.strop"));
    let editor = stored(cx, &old);
    std::fs::write(&old, "someone else's").unwrap();
    cx.update_entity(&editor, |editor, _| {
        assert!(editor.move_document(new.clone()).is_ok());
        assert_eq!(std::fs::read(&old).unwrap(), b"someone else's");
        assert!(!new.exists());
        editor.doc.edit_bytes(0..0, "ours");
        editor.flush_saves().unwrap();
    });
    assert_eq!(text_at(&new), "ours");
}

#[gpui::test]
fn renaming_a_changed_file_merges_it_first(cx: &mut gpui::TestAppContext) {
    let (old, editor) = conflicted(cx, "rename-changed");
    let new = old.with_file_name("renamed.strop");
    cx.update_entity(&editor, |editor, _| {
        assert!(editor.move_document(new.clone()).is_ok());
        assert_eq!(editor.doc.text(), "theirs base");
        editor.doc.edit_bytes(0..0, "ours ");
        editor.flush_saves().unwrap();
    });
    assert_eq!(text_at(&new), "ours theirs base");
}

/// Naming the version on the page must not take it away from Restore.
#[gpui::test]
fn a_past_version_can_be_named_and_then_restored(cx: &mut gpui::TestAppContext) {
    let editor = stored(cx, &home("name-past").join("a.strop"));
    in_window(cx, &editor, |editor, window, cx| {
        editor.doc.edit_bytes(0..0, "the old words");
        editor.sync_mutations();
        editor.store.as_ref().unwrap().add_checkpoint("Session start", false);
        let then = strop_core::journal::now_ms();
        std::thread::sleep(Duration::from_millis(5));
        editor.doc.edit_bytes(0..13, "new");
        editor.sync_mutations();
        editor.open_strip(window, cx);
        editor.strip_save_live_locus();
        editor.strip.parked = true;
        editor.strip_scrub_to(then, true, cx);
        assert!(editor.commit_strip_name_core("First try", cx));
        editor.strip_restore(cx);
        assert_eq!(editor.doc.text(), "the old words");
    });
}
