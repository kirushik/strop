//! The editor's unit tests.

use super::rig::debug_png;
use super::*;
use proptest::prelude::*;

fn structural_clipboard(text: &str) -> ClipboardItem {
    let rich = RichPaste {
        spans: Vec::new(),
        blocks: vec![ClipboardBlock {
            range: 0..text.len(),
            kind: BlockKind::Blockquote,
            complete: true,
        }],
        starts_at_boundary: true,
        ends_at_boundary: true,
    };
    let metadata = serde_json::to_string(&RichClipboardEnvelope {
        v: RICH_CLIPBOARD_VERSION,
        text_len: text.len(),
        rich,
        image_asset_ids: Vec::new(),
    }).unwrap();
    ClipboardItem::new_string_with_metadata(text.into(), metadata)
}

#[test]
fn about_palette_entry_opens_the_colophon_through_the_editor_window() {
    let mut app = gpui::TestApp::new();
    let mut window = app.open_window(|window, cx| {
        let editor = Editor::new(
            cx, "test", SpanSet::default(), BlockMap::default());
        window.focus(&editor.focus_handle, cx);
        editor
    });

    window.update(|editor, window, cx| {
        let rows = editor.omni_rows(">About Strop");
        let ix = rows.iter().position(|row| matches!(row,
            OmniRow::Cmd(cmd) if cmd.label == "About Strop"))
            .expect("About Strop must be a palette row");
        editor.execute_palette_entry(">About Strop", ix, window, cx);
    });

    assert!(window.read(|editor, _| editor.about_window.is_some()),
        "the real palette dispatch path must open the About window");
}

/// A sheet opens a moment after it is asked for.
#[gpui::test]
fn a_double_press_opens_one_sheet(cx: &mut gpui::TestAppContext) {
    let (editor, window) = cx.add_window_view(|window, cx| {
        let editor = Editor::new(cx, "test", SpanSet::default(), BlockMap::default());
        window.focus(&editor.focus_handle, cx);
        editor
    });
    for sheet in [0, 1] {
        let press = |editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>| {
            match sheet {
                0 => editor.show_about(&crate::AboutStrop, window, cx),
                _ => editor.show_shortcuts(&ShowShortcuts, window, cx),
            }
        };
        window.update(|window, cx| {
            editor.update_checked(cx, |editor, cx| {
                press(editor, window, cx);
                press(editor, window, cx);
            });
        });
        window.run_until_parked();
        assert_eq!(window.update(|_, cx| cx.windows().len()), 2, "the editor and one sheet");
        // And the next press still closes it.
        window.update(|window, cx| {
            editor.update_checked(cx, |editor, cx| press(editor, window, cx));
        });
        window.run_until_parked();
        assert_eq!(window.update(|_, cx| cx.windows().len()), 1);
    }
}

#[test]
fn mismatched_clipboard_metadata_falls_back_to_plain_text_paste() {
    let mut item = structural_clipboard("source\n");
    let ClipboardEntry::String(text) = &mut item.entries[0] else { unreachable!() };
    text.text.push('x'); // clipboard manager rewrote only the visible flavor
    let (plain, rich) = clipboard_text_and_rich(&item, false).unwrap();
    assert_eq!(plain, "source\nx");
    assert!(rich.is_none(), "the stale structural operation is rejected");

    let mut blocks = BlockMap::new(1);
    blocks.set_kind(0, BlockKind::Heading(1));
    let mut doc = Document::new("heading", SpanSet::default(), blocks);
    doc.edit_bytes(3..3, &plain);
    assert!(doc.blocks().kinds().iter().all(|kind| kind == &BlockKind::Heading(1)),
        "fallback follows the ordinary paste/type destination semantics");
}

#[test]
fn paste_as_plain_text_bypasses_an_applicable_rich_payload() {
    let item = structural_clipboard("source\n");
    assert!(clipboard_text_and_rich(&item, false).unwrap().1.is_some(),
        "the control payload really would apply richly");
    let (plain, rich) = clipboard_text_and_rich(&item, true).unwrap();
    assert!(rich.is_none(), "Paste as Plain Text bypasses private metadata");

    let mut blocks = BlockMap::new(1);
    blocks.set_kind(0, BlockKind::Heading(2));
    let mut doc = Document::new("heading", SpanSet::default(), blocks);
    doc.edit_bytes(3..3, &plain);
    assert!(doc.blocks().kinds().iter().all(|kind| kind == &BlockKind::Heading(2)),
        "source block kinds are not applied");
}

#[test]
fn shaped_list_layout_tightens_only_the_run_interior() {
    let text = "a\n\n- one\n\n- two\n\nb";
    let texts: Vec<&str> = text.split('\n').collect();
    let kinds = vec![BlockKind::Paragraph; texts.len()];
    let shaped = shaped_list_paragraphs(&texts, &kinds, true);
    let paragraph_height = 20.;
    let paragraph_gap = 20.;
    let pile_gap = (paragraph_gap * 0.5_f32 / 2.).round() * 2.;
    let mut tops = vec![0.];
    for i in 0..texts.len() - 1 {
        let gap = match shaped_list_gap(&texts, &shaped, i) {
            Some(ShapedListGap::Solid) => paragraph_gap * 0.25,
            Some(ShapedListGap::Blank) => pile_gap,
            None => paragraph_gap,
        };
        tops.push(tops[i] + paragraph_height + gap);
    }

    assert_eq!(tops, vec![0., 40., 80., 110., 140., 180., 220.]);
    assert_eq!(tops[2] - tops[1] - paragraph_height, paragraph_gap,
        "the run keeps full entering air");
    assert_eq!(tops[5] - tops[4] - paragraph_height, paragraph_gap,
        "the run keeps full leaving air");
}

#[test]
fn station_hit_arbitrates_by_tick_then_rank() {
    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(30.), px(24.)));
    let hits = vec![
        StripStationHit { bounds, tick_x: 8., at_ms: 10, rank: 6 },
        StripStationHit { bounds, tick_x: 22., at_ms: 20, rank: 0 },
    ];
    assert_eq!(station_hit_at(&hits, point(px(9.), px(12.))), Some(10));
    assert_eq!(station_hit_at(&hits, point(px(15.), px(12.))), Some(20));
    assert_eq!(station_hit_at(&hits, point(px(31.), px(12.))), None);
}

fn plain_preview(text: &str) -> PreviewDoc {
    PreviewDoc {
        text: text.to_owned(),
        inserts: Vec::new(),
        deletes: Vec::new(),
        spans_bytes: Vec::new(),
        kinds: vec![BlockKind::default()],
        boundary: None,
        page: Default::default(),
    }
}

#[test]
fn compare_copy_slices_the_selected_side_only() {
    let a = plain_preview("alpha passage");
    let b = plain_preview("bravo passage");
    assert_eq!(compare_selected_text(&a, &b, false, 0..5), "alpha");
    assert_eq!(compare_selected_text(&a, &b, true, 0..5), "bravo");
}

#[test]
fn compare_verb_exists_only_on_the_parked_center_group() {
    assert_eq!(strip_center_mode(false, false), StripCenterMode::Naming);
    assert_eq!(strip_center_mode(false, true), StripCenterMode::Naming);
    assert_eq!(strip_center_mode(true, false), StripCenterMode::Parked);
    assert_eq!(strip_center_mode(true, true), StripCenterMode::Comparing);
}

#[test]
fn compare_falls_back_when_either_column_misses_cold_read_measure() {
    assert!(compare_columns_fit(872., 400.));
    assert!(!compare_columns_fit(871., 400.));
}

#[gpui::test]
fn parked_compare_caches_a_and_done_returns_to_the_same_park(
    cx: &mut gpui::TestAppContext,
) {
    let editor = cx.new(|cx| Editor::new(
        cx, "now", SpanSet::default(), BlockMap::default()));
    cx.update_entity(&editor, |editor, cx| {
        editor.strip.open = true;
        editor.strip.parked = true;
        editor.strip.pos_ms = 20;
        editor.strip.words_at = 3;
        editor.history_preview = Some(plain_preview("A stays put"));
        editor.strip_begin_compare(cx);
        assert_eq!(editor.strip.pin_ms, Some(20));
        editor.history_preview = Some(plain_preview("B keeps scrubbing"));
        assert_eq!(editor.compare.preview.as_ref().unwrap().text, "A stays put");
        editor.strip_done_comparing(cx);
        assert!(editor.strip.parked);
        assert!(editor.strip.pin_ms.is_none());
        assert_eq!(editor.history_preview.as_ref().unwrap().text, "B keeps scrubbing");
        editor.strip_return_to_now(cx);
        assert!(!editor.strip.parked);
        assert!(editor.history_preview.is_none());
    });
}

#[test]
fn sheet_tail_and_rail_obey_young_fit_overflow_and_minute_one() {
    assert_eq!(strip_travel(400., 0.), 0., "minute one fabricates no rail");
    assert_eq!(strip_sheet_tail(28., 428., 0., 0.), 28.);
    assert_eq!(strip_travel(400., 75.), 75.);
    assert_eq!(strip_sheet_tail(28., 428., 75., 0.), 103.);
    assert_eq!(strip_travel(400., 400.), 400.);
    assert_eq!(strip_sheet_tail(28., 428., 400., 0.), 428.);
    assert_eq!(strip_travel(400., 900.), 400.);
    assert_eq!(strip_sheet_tail(28., 428., 900., 500.), 428.);
}

#[test]
fn strip_top_slots_are_disjoint_at_representative_widths() {
    for width in [480., 600., 800., 1600.] {
        let slots = strip_top_slots(width, 220.);
        assert!(slots.readout.0 + slots.readout.1 <= slots.close.0);
        assert!(slots.close.0 + slots.close.1 <= width);
        assert_eq!(width - (slots.close.0 + slots.close.1), 8.);
    }
}

#[test]
fn strip_now_home_uses_the_young_selvage() {
    assert_eq!(strip_now_home(strip::SIDE_PAD + 40., 24., 572.),
        NowHome::Selvage(strip::SIDE_PAD + 54.));
}

#[test]
fn strip_now_home_flips_to_cap_immediately_past_the_room_boundary() {
    assert_eq!(strip_now_home(520., 24., 572.), NowHome::Selvage(534.));
    assert_eq!(strip_now_home(520.001, 24., 572.), NowHome::Cap);
    assert_eq!(strip_now_home(572., 24., 572.), NowHome::Cap);
}

#[test]
fn strip_now_home_uses_the_measured_russian_width() {
    let ru_now_w = 46.; // shaped corridor measurement for «Сейчас»
    assert_eq!(strip_now_home(498., ru_now_w, 572.), NowHome::Selvage(512.));
    assert_eq!(strip_now_home(498.001, ru_now_w, 572.), NowHome::Cap);
}

#[test]
fn strip_top_slots_degrade_compare_space_before_name_space() {
    let free = |width, readout_w| {
        let slots = strip_top_slots(width, readout_w);
        (slots.close.0 - GAP_DOCK)
            - (slots.readout.0 + slots.readout.1 + GAP_DOCK)
    };
    let wide = free(800., 220.);
    let middle = free(480., 220.);
    let narrow = free(420., 520.);
    assert!(wide >= 230., "wide action slot admits Compare");
    assert!((104.0..230.0).contains(&middle), "middle keeps Name only");
    assert!(narrow < 104., "narrow folds actions behind ellipsis");
}

proptest! {
    #[test]
    fn traveling_dock_never_overlaps_readout_now_or_close_at_any_playhead(
        content_width in 420f32..1600., readout_w in 180f32..520.,
        playhead_frac in 0f32..1.,
    ) {
        let slots = strip_top_slots(content_width, readout_w);
        let readout_r = slots.readout.0 + slots.readout.1;
        let free = (slots.close.0 - GAP_DOCK) - (readout_r + GAP_DOCK);
        let dock_w = match strip_dock_tier(free) {
            StripDockTier::NameCompare => 220.,
            StripDockTier::Name => 100.,
            StripDockTier::More => free.clamp(0., 30.),
        };
        let rail_x1 = content_width - strip::SIDE_PAD;
        let playhead = strip::SIDE_PAD
            + (rail_x1 - strip::SIDE_PAD) * playhead_frac;
        let dock = strip_dock_geometry(
            playhead, dock_w, readout_r, slots.close.0, false);
        prop_assert!(dock.x >= readout_r + GAP_DOCK);
        prop_assert!(dock.x + dock_w <= slots.close.0 - GAP_DOCK + 0.001);
        // Cap home: the Now label shares the row, and its padded box —
        // not close — bounds the dock (declared collision, P14).
        let cap_left = slots.close.0 - 12. - 46.;
        let capped = strip_dock_geometry(
            playhead, dock_w, readout_r, cap_left - 12., false);
        prop_assert!(capped.x + dock_w <= cap_left - 12. - GAP_DOCK + 0.001
            || !capped.traveling);
        // Graceful parking (field verdict 2026-07-18): the dock's motion
        // is continuous — a 1px playhead step never moves it more than
        // 1px, so neither rail can make it jump sides.
        let stepped = strip_dock_geometry(
            playhead + 1., dock_w, readout_r, slots.close.0, false);
        prop_assert!((stepped.x - dock.x).abs() <= 1.001);
    }
}

#[test]
fn dock_parks_gracefully_at_the_right_rail() {
    let slots = strip_top_slots(800., 220.);
    let readout_r = slots.readout.0 + slots.readout.1;
    let dock = strip_dock_geometry(772., 220., readout_r, slots.close.0, false);
    assert_eq!(dock.x, slots.close.0 - GAP_DOCK - 220.);
    assert!(dock.traveling);
}

#[test]
fn verb_tier_is_independent_of_playhead_at_fixed_frame_width() {
    let slots = strip_top_slots(800., 220.);
    let free = (slots.close.0 - GAP_DOCK)
        - (slots.readout.0 + slots.readout.1 + GAP_DOCK);
    let tiers = [strip::SIDE_PAD, 400., 772.].map(|_| strip_dock_tier(free));
    assert_eq!(tiers, [tiers[0]; 3]);
}

#[test]
fn young_doc_parked_early_dock_sits_at_the_fallback_address() {
    let slots = strip_top_slots(600., 220.);
    let readout_r = slots.readout.0 + slots.readout.1;
    let dock = strip_dock_geometry(
        strip::SIDE_PAD, 100., readout_r, slots.close.0, false);
    assert_eq!(dock.x, readout_r + GAP_DOCK);
    assert_eq!(dock.x, dock.fallback);
}

#[test]
fn now_snap_radius_is_strictly_largest_on_the_rail() {
    let (station, now) = strip_snap_radii();
    assert!(now > station);
}

#[test]
fn open_strip_shortens_only_the_visible_document_height() {
    assert_eq!(document_viewport_height(px(700.), false), px(700.));
    assert_eq!(
        document_viewport_height(px(700.), true),
        px(700. - strip::STRIP_H),
    );
}

#[test]
fn failed_preparation_supersedes_an_older_pending_save() {
    let mut latest = LatestSave::default();
    latest.queued("older snapshot");

    latest.preparation_failed();

    assert!(latest.is_none(), "an older completion must become irrelevant");
}

#[test]
fn output_budget_follows_pass_cardinality_and_language() {
    assert_eq!(
        output_token_budget(&PassKind::Diagnostic("line".into()), "eng"),
        3_584
    );
    assert_eq!(output_token_budget(&PassKind::Believing, "rus"), 5_120);
    assert_eq!(
        output_token_budget(&PassKind::Diagnostic("copy".into()), "uk-UA"),
        7_168
    );
}

#[gpui::test]
fn grounding_rebases_compost_and_selection_and_suppresses_existing(
    cx: &mut gpui::TestAppContext,
) {
    let mut blocks = BlockMap::new(3);
    blocks.set_aside_boundary(Some(1));
    let editor = cx.new(|cx| {
        Editor::new(
            cx,
            "scrap\n\nlead TARGET tail",
            SpanSet::default(),
            blocks,
        )
    });
    cx.update_entity(&editor, |editor, cx| {
        let base = editor.doc.manuscript_base_char();
        assert!(base > 0, "fixture needs a real compost coordinate base");
        let target_start = 5;
        let target_end = target_start + "TARGET".chars().count();
        editor.doc.add_diagnoses(vec![Annotation {
            id: 0,
            range: (base + target_start)..(base + target_end),
            body: "Already asked?".into(),
            status: NoteStatus::Open,
            created_unix: 0,
            kind: NoteKind::Diagnosis,
            title: "duplicate".into(),
            level: "line".into(),
            orphaned: false,
            pass_id: 1,
            unverified: false,
        }]);
        let scope = strop_core::diagnose::PromptScope {
            target_range: target_start..target_end,
            target: "TARGET".into(),
            context_before: "lead ".into(),
            context_after: " tail".into(),
            whole_manuscript: false,
        };
        let diagnosis = |problem: &str| strop_core::diagnose::Diagnosis {
            quote: "TARGET".into(),
            problem: problem.into(),
            query: "Question?".into(),
            level: "line".into(),
        };

        let base_revision = editor.doc.revision();
        editor.integrate_pass(
            vec![diagnosis("duplicate"), diagnosis("new issue")],
            0,
            Some(scope),
            base_revision,
            1,
            cx,
        );

        let notes = editor.doc.notes().notes();
        assert_eq!(notes.len(), 2, "one existing card plus one new card");
        let landed = notes.iter().find(|note| note.title == "new issue").unwrap();
        assert_eq!(
            landed.range,
            (base + target_start)..(base + target_end)
        );
    });
}

#[gpui::test]
fn completed_mid_burst_read_is_ready_not_running(
    cx: &mut gpui::TestAppContext,
) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "text", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        editor.config.ai.base_url = "http://rig.invalid/v1".into();
        editor.config.ai.model = "model".into();
        editor.last_text_edit = Some(Instant::now());
        editor.ai.status = Some(AiStatus::Running {
            label: "line read · model".into(),
        });

        let base_revision = editor.doc.revision();
        editor.deliver_pass_report(Vec::new(), 0, None, base_revision, editor.ai.generation, cx);

        assert!(editor.ai.deferred.is_some());
        assert!(!matches!(editor.ai.status, Some(AiStatus::Running { .. })));
        assert_eq!(editor.editor_face(), EditorFace::Ready);
    });
}

#[gpui::test]
fn completed_read_parks_while_closed_and_open_lands_it(
    cx: &mut gpui::TestAppContext,
) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "A bright sentence.", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        editor.config.ai.base_url = "http://rig.invalid/v1".into();
        editor.config.ai.model = "model".into();
        let diagnosis = strop_core::diagnose::Diagnosis {
            quote: "bright sentence".into(),
            problem: "The light is generic".into(),
            query: "Which light is particular?".into(),
            level: "line".into(),
        };
        editor.deliver_pass(vec![diagnosis], editor.ai.generation, cx);
        assert!(editor.drafting);
        assert!(editor.ai.deferred.is_some());
        assert_eq!(editor.resting_diagnoses(), 0);
        assert_eq!(editor.editor_face(), EditorFace::Ready);

        // Closing again is impossible from this pole; only the explicit
        // opening transition consumes the parked pass.
        editor.toggle_door(cx);
        assert!(!editor.drafting);
        assert!(editor.ai.deferred.is_none());
        assert_eq!(editor.resting_diagnoses(), 1);
    });
}

#[gpui::test]
fn cancel_drops_running_and_parked_read_without_landing_a_card(
    cx: &mut gpui::TestAppContext,
) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "A sentence.", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        editor.ai.status = Some(AiStatus::Running { label: "line read".into() });
        editor.deliver_pass(vec![strop_core::diagnose::Diagnosis {
            quote: "sentence".into(),
            problem: "Problem".into(),
            query: "Question?".into(),
            level: "line".into(),
        }], editor.ai.generation, cx);
        let generation = editor.ai.generation;
        assert!(editor.ai.deferred.is_some());
        editor.cancel_ai_run_inner(cx);
        assert_eq!(editor.ai.generation, generation + 1);
        assert!(editor.ai.deferred.is_none());
        assert!(editor.ai.status.is_none());
        assert_eq!(editor.resting_diagnoses(), 0);
    });
}

#[gpui::test]
fn closing_never_flushes_a_typing_parked_read(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "A sentence.", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        editor.drafting = false;
        editor.last_text_edit = Some(Instant::now());
        editor.deliver_pass(vec![strop_core::diagnose::Diagnosis {
            quote: "sentence".into(),
            problem: "Problem".into(),
            query: "Question?".into(),
            level: "line".into(),
        }], editor.ai.generation, cx);
        assert!(editor.ai.deferred.is_some());

        editor.toggle_door(cx);
        assert!(editor.drafting);
        assert!(editor.ai.deferred.is_some());
        assert_eq!(editor.resting_diagnoses(), 0);
    });
}

#[gpui::test]
fn replacement_read_queues_behind_cancelled_blocking_worker(
    cx: &mut gpui::TestAppContext,
) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "text", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, cx| {
        editor.ai.worker_active = true;
        editor.ai.status = None;

        editor.run_pass(PassKind::Doubting, cx);

        assert_eq!(editor.ai.queued, Some(PassKind::Doubting));
        assert!(matches!(editor.ai.status, Some(AiStatus::Running { .. })));
    });
}

#[test]
fn permanent_request_and_truncation_choose_truthful_recovery() {
    let request = AiFailure::Llm(strop_core::llm::LlmError::Request(
        "model not found".into(),
    ))
    .into_status("https://example.test/v1", "missing-model");
    assert!(matches!(
        request,
        AiStatus::Error { recovery: AiRecovery::Setup, .. }
    ));
    let whole = AiFailure::Truncated {
        message: "output limit".into(),
        whole_manuscript: true,
    }
    .into_status("https://example.test/v1", "model");
    let selected = AiFailure::Truncated {
        message: "output limit".into(),
        whole_manuscript: false,
    }
    .into_status("https://example.test/v1", "model");
    let AiStatus::Error { detail: whole, .. } = whole else { panic!() };
    let AiStatus::Error { detail: selected, .. } = selected else { panic!() };
    assert!(whole.contains("whole-piece reply"));
    assert!(selected.contains("shorter passage"));
}

#[test]
fn markdown_export_never_uses_asset_ids_as_paths() {
    let root = std::env::temp_dir().join(format!(
        "strop-markdown-path-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    for (index, id) in [
        "asset:../../escape.png",
        "asset:../escape",
        "asset:/absolute.png",
        "asset:nested/file.svg",
        "asset:..\\windows.png",
    ]
    .into_iter()
    .enumerate()
    {
        let path = root.join(format!("copy-{index}.md"));
        let asset = ExportAsset::from_untrusted_id(id, vec![index as u8], 0);
        assert!(
            !asset.file_name.contains(['/', '\\']),
            "generated export basename must contain no separators"
        );
        MarkdownExport {
            markdown: format!("![image]({id})\n"),
            assets: vec![asset],
        }
        .write_to(&path, &mut DiskCopy::default())
        .unwrap();

        let markdown = std::fs::read_to_string(&path).unwrap();
        assert!(markdown.contains(&format!("copy-{index}.assets/asset-1.")));
        let files = std::fs::read_dir(root.join(format!("copy-{index}.assets")))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read(files[0].path()).unwrap(), vec![index as u8]);
    }

    assert!(!root.join("escape.png").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_exported_picture_never_replaces_a_file_that_was_there() {
    let root = std::env::temp_dir().join(format!("strop-asset-clash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("essay.assets");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("asset-1.png"), b"holiday").unwrap();
    let export = MarkdownExport {
        markdown: "![](asset:x.png)\n".into(),
        assets: vec![ExportAsset::from_untrusted_id("asset:x.png", b"ours".to_vec(), 0)],
    };
    let path = root.join("essay.md");
    let mut disk = DiskCopy::default();
    // Twice: the second export finds its own picture and leaves it be.
    for _ in 0..2 {
        export.write_to(&path, &mut disk).unwrap();
        let markdown = std::fs::read_to_string(&path).unwrap();
        assert_eq!(markdown, "![](essay.assets/asset-1-2.png)\n");
    }
    assert_eq!(std::fs::read(folder.join("asset-1.png")).unwrap(), b"holiday");
    assert_eq!(std::fs::read(folder.join("asset-1-2.png")).unwrap(), b"ours");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn markdown_copy_excludes_scraps_and_materializes_assets() {
    let root = std::env::temp_dir().join(format!(
        "strop-markdown-copy-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let (store, _) = Store::open(root.join("doc.strop")).unwrap();
    let bytes = b"image bytes".to_vec();
    let id = store.put_asset(bytes.clone(), "png");
    let mut blocks = BlockMap::new(3);
    blocks.set_kind(
        0,
        BlockKind::Image {
            src: id,
            alt: "cover".into(),
        },
    );
    blocks.set_scrap_line(Some(1));
    let doc = Document::new("\n\nprivate scrap", SpanSet::default(), blocks);
    let path = root.join("copy.md");
    MarkdownExport::prepare(&doc, &store).write_to(&path, &mut DiskCopy::default()).unwrap();

    let markdown = std::fs::read_to_string(&path).unwrap();
    assert!(!markdown.contains("private scrap"));
    assert!(markdown.contains("copy.assets/"));
    let asset = std::fs::read_dir(root.join("copy.assets"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(std::fs::read(asset).unwrap(), bytes);
    let _ = std::fs::remove_dir_all(root);
}

// Margin packer invariants, against random card stacks. Floor and viewport
// are fixed; cards are sorted by anchor (the order margin_cards feeds).
const PACK_FLOOR: f32 = 44.;
const PACK_VP_BOTTOM: f32 = 800.;
const PACK_GAP: f32 = 16.;

#[test]
fn parked_anchor_projects_through_synthetic_paragraph_layout() {
    let paragraphs = vec![(0..12, 24.), (13..40, 82.), (41..55, 166.)];
    assert_eq!(preview_anchor_y(&paragraphs, 20), Some(82.));
    assert_eq!(preview_anchor_y(&paragraphs, 41), Some(166.));
    assert_eq!(preview_anchor_y(&paragraphs, 90), None);
}

proptest! {
    // INV1 (no overlap, EVER — the never-overlap rule, no active-card excuse)
    // + INV2 (every card at/below the floor) hold for ANY stack. The one
    // relaxation: cards the active card displaced UP off the top edge may sit
    // above the floor — they're culled into the `above` count by the caller,
    // never painted under the titlebar. Those are exactly the cards ABOVE the
    // active card's (sorted) index.
    #[test]
    fn packed_cards_never_overlap_and_clear_the_floor(
        raw in proptest::collection::vec((0f32..3000., 20f32..400., any::<bool>()), 0..12usize),
        active_sel in 0usize..64,
    ) {
        let n = raw.len();
        let active = if n == 0 { usize::MAX } else { active_sel % n };
        let mut items: Vec<PlaceItem> = raw
            .iter()
            .enumerate()
            .map(|(i, &(anchor, height, is_note))| PlaceItem {
                anchor,
                height,
                pin: is_note || i == active,
                active: i == active,
            })
            .collect();
        items.sort_by(|a, b| a.anchor.total_cmp(&b.anchor));
        // The active card's index AFTER the sort (the pre-sort `active` is stale).
        let active_idx = items.iter().position(|it| it.active);
        let tops = place_margin_cards(&items, PACK_FLOOR, PACK_VP_BOTTOM, PACK_GAP);
        for i in 0..tops.len() {
            // INV2: clears the floor — unless displaced UP above the active
            // card (i < active_idx), which is culled, not painted.
            if active_idx.is_none_or(|a| i >= a) {
                prop_assert!(tops[i] >= PACK_FLOOR - 0.01, "card {i} above floor");
            }
            // INV1: no two cards overlap. No exceptions — displacement, not
            // overlap, is how the active card wins the lane.
            if i + 1 < tops.len() {
                prop_assert!(
                    tops[i + 1] + 0.01 >= tops[i] + items[i].height + PACK_GAP,
                    "cards {i}/{} overlap", i + 1
                );
            }
        }
    }

    // INV3 (strengthened): the SELECTED card is ALWAYS fully within the
    // viewport when its own height fits the lane — even when writer notes are
    // pinned in the slack above it (the bug class: a tall low-anchored note
    // above the chosen diagnosis used to shove it off the bottom, and the
    // count lied "Shown"). `is_note` pins now compete; Pass 3 must still win.
    #[test]
    fn selected_card_stays_fully_in_view(
        cards in proptest::collection::vec((0f32..3000., 20f32..100., any::<bool>()), 1..6usize),
        active_sel in 0usize..64,
    ) {
        let n = cards.len();
        let active = active_sel % n;
        let mut items: Vec<PlaceItem> = cards
            .iter()
            .enumerate()
            .map(|(i, &(anchor, height, is_note))| PlaceItem {
                anchor,
                height,
                pin: is_note || i == active, // writer notes compete for the slack
                active: i == active,
            })
            .collect();
        items.sort_by(|a, b| a.anchor.total_cmp(&b.anchor));
        let active = items.iter().position(|it| it.active).unwrap();
        let h = items[active].height;
        // The guarantee holds whenever the active card itself fits the lane —
        // no "whole stack fits" / "no competing pin" caveat anymore.
        prop_assume!(h <= PACK_VP_BOTTOM - PACK_FLOOR - CARD_BOTTOM_MARGIN);
        let tops = place_margin_cards(&items, PACK_FLOOR, PACK_VP_BOTTOM, PACK_GAP);
        prop_assert!(tops[active] >= PACK_FLOOR - 0.01, "active card under the floor");
        prop_assert!(
            tops[active] + h <= PACK_VP_BOTTOM + 0.01,
            "active card {} + {h} overruns viewport {PACK_VP_BOTTOM}", tops[active]
        );
    }

    // Card visibility is PURE GEOMETRY and honest: a card counted Above/Below
    // is genuinely off that edge; a Shown card genuinely overlaps the
    // viewport — so "N above / N below" never hides an on-screen card nor
    // claims an off-screen one. No active special case: the packer forces the
    // active card into view, so geometry alone decides (see card_slot).
    #[test]
    fn card_visibility_is_honest(
        top in -1500f32..1500.,
        height in 10f32..300.,
    ) {
        let (vp_top, vp_bottom) = (44f32, 800f32);
        match card_slot(top, height, vp_top, vp_bottom) {
            CardSlot::Shown => prop_assert!(
                top + height > vp_top && top < vp_bottom,
                "a Shown card overlaps the viewport"
            ),
            CardSlot::Above => prop_assert!(top + height <= vp_top + CARD_LINE_H),
            CardSlot::Below => prop_assert!(top >= vp_bottom - CARD_LINE_H),
        }
    }

    // reveal_scroll lands the revealed anchor at the NEAR edge, not a page
    // away (the "pill paginates instead of bringing one more into view" bug).
    // A below-reveal puts the anchor near the BOTTOM; an above-reveal near the
    // TOP — REVEAL_INSET from the edge, never ~a viewport away.
    #[test]
    fn reveal_scroll_lands_at_the_near_edge(
        anchor_y in 0f32..5000.,
        vp_h in 200f32..1200.,
        max_scroll in 0f32..5000.,
        below in any::<bool>(),
    ) {
        let s = reveal_scroll(anchor_y, vp_h, max_scroll, below);
        prop_assert!(s >= -0.01 && s <= max_scroll + 0.01, "scroll within range");
        let unclamped = if below {
            anchor_y - vp_h + REVEAL_INSET
        } else {
            anchor_y - REVEAL_INSET
        };
        // When the ideal target isn't clamped, the anchor lands exactly
        // REVEAL_INSET from the near edge (bottom for below, top for above).
        if unclamped >= 0. && unclamped <= max_scroll {
            let anchor_vp = anchor_y - s; // anchor's y within the viewport
            let want = if below { vp_h - REVEAL_INSET } else { REVEAL_INSET };
            prop_assert!(
                (anchor_vp - want).abs() < 0.01,
                "revealed anchor at {anchor_vp}, wanted near-edge {want}"
            );
        }
    }
}

#[test]
fn note_at_char_accepts_the_trailing_boundary() {
    // Anchor [2,6): inside hits, and so does the trailing boundary c==6 (a
    // click on the right half of the last glyph snaps there) — the bug was
    // the strict `< end` test missing it. Outside still misses.
    let one = [(7u64, 2usize, 6usize)];
    assert_eq!(note_at_char(&one, 2), Some(7)); // leading boundary
    assert_eq!(note_at_char(&one, 4), Some(7)); // interior
    assert_eq!(note_at_char(&one, 6), Some(7)); // trailing boundary (was a dead zone)
    assert_eq!(note_at_char(&one, 7), None); // past the end
    assert_eq!(note_at_char(&one, 1), None); // before the start
    // Back-to-back anchors [2,6)[6,9): the shared boundary belongs to the
    // SECOND (it contains 6), so the trailing fallback never double-claims.
    let pair = [(7u64, 2, 6), (8u64, 6, 9)];
    assert_eq!(note_at_char(&pair, 6), Some(8));
    assert_eq!(note_at_char(&pair, 9), Some(8)); // the second's own trailing boundary
    assert_eq!(note_at_char(&[], 0), None);
}

#[test]
fn auto_cut_fires_on_any_big_selection_removal() {
    // At/over the threshold, a selection-removal fires — deletion and
    // type-over alike ("anything big that leaves in one stroke,
    // survives"), on EITHER side of the seam (one capture law,
    // graveyard-interplay 5; capture is region-agnostic, the ENTRY is
    // region-honest instead). The IME exemption lives at the call site,
    // where the marked range is known.
    assert!(auto_cut_qualifies(AUTO_CUT_MIN_CHARS));
    assert!(auto_cut_qualifies(500));
    // Just under the threshold does NOT — so a typograph substitution
    // (a tiny prefix replace) could never qualify even if it routed
    // through the trigger.
    assert!(!auto_cut_qualifies(AUTO_CUT_MIN_CHARS - 1));
    // An empty selection never fires.
    assert!(!auto_cut_qualifies(0));
}

#[gpui::test]
fn select_all_and_paste_files_exactly_one_entry_with_the_old_text(
    cx: &mut gpui::TestAppContext,
) {
    let long = "x".repeat(120);
    let editor = cx.new(|cx| Editor::new(cx, &long, SpanSet::default(), BlockMap::default()));
    cx.update_entity(&editor, |editor, cx| {
        editor.selected_range = 0..editor.doc.len_bytes();
        editor.apply_replace(None, "fresh start", false, true, cx);
        assert_eq!(editor.doc.text(), "fresh start");
        assert_eq!(editor.doc.graveyard().len(), 1, "exactly ONE entry");
        assert_eq!(editor.doc.graveyard().entries()[0].text, long);
        // One undo: old text back, replacement gone, entry dropped.
        editor.doc.undo();
        assert_eq!(editor.doc.text(), long);
        assert!(editor.doc.graveyard().is_empty());
    });
}

#[gpui::test]
fn ime_commit_over_its_own_preedit_never_files(cx: &mut gpui::TestAppContext) {
    // The commit replaces the marked preedit, never manuscript — however
    // long the composition grew, nothing lands in the graveyard.
    let preedit = "か".repeat(100);
    let editor =
        cx.new(|cx| Editor::new(cx, &preedit, SpanSet::default(), BlockMap::default()));
    cx.update_entity(&editor, |editor, cx| {
        editor.marked_range = Some(0..editor.doc.len_bytes());
        editor.apply_replace(None, "漢字", false, false, cx);
        assert_eq!(editor.doc.text(), "漢字");
        assert!(editor.doc.graveyard().is_empty(), "IME commit paths never file");
    });
}

#[gpui::test]
fn typograph_substitution_after_a_filing_type_over_files_nothing_extra(
    cx: &mut gpui::TestAppContext,
) {
    // Type "-" over a 100-char selection right after a literal "-": the
    // type-over files ONE entry, and the em-dash substitution that fires
    // on the result (a tiny prefix replace) files nothing.
    let text = format!("-{}", "a".repeat(100));
    let editor = cx.new(|cx| Editor::new(cx, &text, SpanSet::default(), BlockMap::default()));
    cx.update_entity(&editor, |editor, cx| {
        editor.selected_range = 1..101;
        editor.apply_replace(None, "-", true, false, cx);
        assert_eq!(editor.doc.text(), "—", "the substitution still fired");
        assert_eq!(editor.doc.graveyard().len(), 1, "the selection filed, the typograph did not");
        assert_eq!(editor.doc.graveyard().entries()[0].text, "a".repeat(100));
    });
}

#[test]
fn oldest_beyond_cap_recedes_the_oldest_passes() {
    use std::collections::HashSet;
    // At or under the budget: everything renders full.
    assert!(oldest_beyond_cap(&[(1, 1), (2, 1), (3, 2)], 5).is_empty());
    assert!(oldest_beyond_cap(&[(1, 1), (2, 2), (3, 3), (4, 4), (5, 5)], 5).is_empty());
    // Over it: the newest passes stay full (highest pass_id), oldest recede.
    // pass 3 = ids 5,6,7; pass 2 = 3,4; pass 1 = 1,2. cap 4 keeps {7,6,5,4}.
    let receded =
        oldest_beyond_cap(&[(1, 1), (2, 1), (3, 2), (4, 2), (5, 3), (6, 3), (7, 3)], 4);
    assert_eq!(receded, HashSet::from([1u64, 2, 3]));
}

#[test]
fn staggered_ease_honours_delay_and_settles() {
    // Still through the whole delay window; settled at the end.
    assert_eq!(staggered_ease(0., 0.3), 0.);
    assert_eq!(staggered_ease(0.3, 0.3), 0.);
    assert_eq!(staggered_ease(1., 0.3), 1.);
    assert_eq!(staggered_ease(1.2, 0.3), 1.);
    // No delay = the plain in-out curve, symmetric around the midpoint.
    assert!((staggered_ease(0.5, 0.) - 0.5).abs() < 1e-6);
    // Monotone non-decreasing across the run (no overshoot, no rebound —
    // an overshooting margin card would "bounce", pure distraction).
    let mut prev = 0.;
    for i in 0..=100 {
        let e = staggered_ease(i as f32 / 100., 0.25);
        assert!(e >= prev - 1e-6, "dip at t={i}");
        assert!((0. ..=1.).contains(&e));
        prev = e;
    }
}

#[test]
fn plan_lane_moves_tweens_only_discrete_repacks() {
    use std::collections::HashMap;
    let prev: HashMap<u64, f32> = [(1, 100.), (2, 300.)].into();
    // A moved card reports (id, from, to); a settled one stays quiet.
    let moves = plan_lane_moves(&prev, &[(1, 100.), (2, 240.)], false);
    assert_eq!(moves, vec![(2, 300., 240.)]);
    // Snap frames (scroll / composer / typing burst) never animate.
    assert!(plan_lane_moves(&prev, &[(1, 100.), (2, 240.)], true).is_empty());
    // A NEW id is an entrance (fade), never a move; a departed id drops.
    assert!(plan_lane_moves(&prev, &[(3, 50.)], false).is_empty());
    // Sub-pixel jitter is not a move.
    assert!(plan_lane_moves(&prev, &[(1, 100.4), (2, 300.)], false).is_empty());
}

#[test]
fn door_filter_note_surfaces() {
    // Writer notes always surface, in either mode.
    assert!(note_surfaces(NoteKind::Note, "", true, true));
    assert!(note_surfaces(NoteKind::Note, "", false, false));
    // Diagnoses are hidden while drafting.
    assert!(!note_surfaces(NoteKind::Diagnosis, "developmental", true, false));
    // Reviewing: developmental shows; copy is held back iff a developmental
    // one is still open (the altitude order), else it shows.
    assert!(note_surfaces(NoteKind::Diagnosis, "developmental", false, true));
    assert!(!note_surfaces(NoteKind::Diagnosis, "copy", false, true));
    assert!(note_surfaces(NoteKind::Diagnosis, "copy", false, false));
}

#[test]
fn flank_gate_decides_which_flanks_rise() {
    use FlankLeft::*;
    // (history_up, in_compost, lane_available, gutter_ok)
    let g = |h, c, l, gk| flank_gate(h, c, l, gk);

    // A history surface suppresses BOTH flanks — the past is read-only and
    // the right side is claimed (review H22). Every other input is ignored.
    for &(c, l, gk) in &[(false, true, true), (true, false, false)] {
        let r = g(true, c, l, gk);
        assert_eq!(r.left, None, "history suppresses the left flank");
        assert!(!r.right, "history suppresses the right flank");
    }

    // No history, wide gutter, live lane, manuscript selection: the grid and
    // the verb menu both rise (the resting case).
    let r = g(false, false, true, true);
    assert_eq!(r.left, Grid);
    assert!(r.right);

    // The narrow gutter narrows only the FORM of the left flank — it still
    // rises, as the formatting-only horizontal fallback (review H21). The
    // right menu is unaffected: its fallback keys on the LANE, not the gutter
    // (finding 57), so it stays up while the lane is available.
    let r = g(false, false, true, false);
    assert_eq!(r.left, Horizontal);
    assert!(r.right, "the gutter width never gates the right menu");

    // A compost-rail selection: the left (formatting) flank rises, the right
    // (verb) menu does not — the rail is the writer's scrap box (finding 108).
    let r = g(false, true, true, true);
    assert_eq!(r.left, Grid);
    assert!(!r.right, "no verb menu for a rail selection");

    // No lane (narrow-notes mode collapsed it): the right menu has nowhere to
    // occlude into, so it stands down even for a manuscript selection.
    let r = g(false, false, false, true);
    assert_eq!(r.left, Grid);
    assert!(!r.right, "no lane, no right menu");
}

#[test]
fn flanks_visible_predicate_is_law_1() {
    // (sel_empty, is_selecting, risen, latched, field_open)
    let v = flanks_visible_pred;
    // The one visible state: a settled, non-empty selection, prose focus,
    // no field, no latch.
    assert!(v(false, false, true, false, false), "settled selection raises the flanks");
    // Each conjunct, negated in turn, takes them down — the derived predicate.
    assert!(!v(true, false, true, false, false), "an empty selection lowers them");
    assert!(!v(false, true, true, false, false), "never mid-drag");
    assert!(!v(false, false, false, false, false), "not yet settled (the 250ms beat)");
    assert!(!v(false, false, true, true, false), "a latch (annotate/aside/exile/collapse) hides them");
    assert!(!v(false, false, true, false, true), "a transient field (the composer) hides them — C2");
}

#[test]
fn note_moment_label_is_elapsed_while_fresh_date_when_older() {
    // A fixed "now": 2026-07-11 12:00 UTC (day 20645 * 86400 + 43200).
    let day = 20645i64;
    let now = day * 86_400 + 12 * 3600;
    // Fresh notes use timezone-free elapsed time, messenger-style.
    assert_eq!(note_moment_label(now, now), "now");
    assert_eq!(note_moment_label(now - 59, now), "now");
    assert_eq!(note_moment_label(now - 60, now), "1 min");
    assert_eq!(note_moment_label(now - 59 * 60, now), "59 min");
    assert_eq!(note_moment_label(now - 3600, now), "1 h");
    assert_eq!(note_moment_label(now - 23 * 3600, now), "23 h");
    // Older notes borrow the strip's relative date grammar.
    assert_eq!(note_moment_label((day - 1) * 86_400 + 3600, now), "Yesterday");
    // A diagnosis keeps its level word; a writer note shows the moment.
    assert_eq!(
        note_card_label(true, "Line", false, day * 86_400, now),
        "Line",
        "a diagnosis keeps its level word (that IS data)"
    );
    assert_eq!(
        note_card_label(false, "", false, now - 2 * 3600, now),
        "2 h",
        "a writer note's caption is its creation moment"
    );
    // The detached marker survives on both families.
    assert_eq!(
        note_card_label(true, "Copy", true, day * 86_400, now),
        "Copy · detached"
    );
    assert_eq!(
        note_card_label(false, "", true, now - 2 * 3600, now),
        "2 h · detached"
    );
}

#[test]
fn editor_face_is_a_priority_not_exclusive_states() {
    use EditorFace::*;
    let mk = |needs_setup, error, cooking, ready, empty, door_open| {
        face_for(&FaceInputs {
            needs_setup,
            error,
            cooking,
            ready,
            empty,
            door_open,
        })
    };
    // The spec's order, top-down: NeedsSetup > Error > cooking > ready >
    // empty > Reading·N > idle. Each row lights SEVERAL inputs.
    assert_eq!(mk(true, true, true, true, true, true), NeedsSetup, "setup outranks all");
    assert_eq!(mk(false, true, true, true, true, true), Error, "error outranks cooking");
    assert_eq!(
        mk(false, false, true, true, true, true),
        Cooking,
        "cooking outranks a parked read"
    );
    assert_eq!(
        mk(false, false, false, true, true, true),
        Ready,
        "a parked read outranks empty"
    );
    assert_eq!(
        mk(false, false, false, false, true, true),
        Empty,
        "empty outranks the door"
    );
    assert_eq!(mk(false, false, false, false, false, true), Reading, "door open, nothing pending");
    assert_eq!(mk(false, false, false, false, false, false), Idle, "drafting, quiet");
    // The two combinations the review named (H32): door open × cooking, and
    // door open × a parked read, each resolve to exactly ONE face.
    assert_eq!(mk(false, false, true, false, false, true), Cooking);
    assert_eq!(mk(false, false, false, true, false, true), Ready);
    // Every face round-trips to its rig token.
    for f in [NeedsSetup, Error, Cooking, Ready, Empty, Reading, Idle] {
        assert_eq!(
            face_for(&FaceInputs {
                needs_setup: f == NeedsSetup,
                error: f == Error,
                cooking: f == Cooking,
                ready: f == Ready,
                empty: f == Empty,
                door_open: f == Reading,
            }),
            f,
            "{}",
            f.token()
        );
    }
}

#[test]
fn door_chip_count_excludes_stale_and_drains_when_all_stale() {
    assert_eq!(door_chip_semantics([].into_iter()), None);
    assert_eq!(door_chip_semantics([false, true, false].into_iter()), Some((2, false)));
    assert_eq!(door_chip_semantics([true, true].into_iter()), Some((0, true)));
    // Door state and glance focus are intentionally absent from the pure
    // inputs: neither can change the document-global truth.
    assert_eq!(door_chip_semantics([false, true].into_iter()), Some((1, false)));
}

#[test]
fn escape_recedes_a_glance_before_the_fan() {
    assert_eq!(door_escape_step(true, true, true), DoorEscape::Glance);
    assert_eq!(door_escape_step(false, false, true), DoorEscape::Fan);
    assert_eq!(door_escape_step(true, false, true), DoorEscape::None);
    assert_eq!(door_escape_step(false, false, false), DoorEscape::None);
}

#[test]
fn ai_recovery_actions_are_typed_to_the_failure() {
    use AiRecoveryAction::*;
    assert_eq!(
        ai_recovery_actions(&AiRecovery::Setup),
        &[Setup, Dismiss]
    );
    assert_eq!(
        ai_recovery_actions(&AiRecovery::Retry),
        &[Retry, Dismiss]
    );
    assert_eq!(
        ai_recovery_actions(&AiRecovery::ReadAgain),
        &[ReadAgain, Dismiss]
    );
    assert_eq!(
        ai_recovery_actions(&AiRecovery::DismissOnly),
        &[Dismiss]
    );
    assert_eq!(
        ai_recovery_actions(&AiRecovery::ManuscriptSelection),
        &[ReturnToManuscript, Dismiss]
    );
    assert_eq!(
        ai_recovery_actions(&AiRecovery::RetryLocal("llama".into())),
        &[RetryLocal, Setup, Dismiss]
    );
}

#[test]
fn ai_landing_separates_empty_stale_and_invalid_results() {
    use AiLanding::*;
    assert_eq!(ai_landing(0, 0, 0, false, 0, false, 0), Empty);
    assert_eq!(
        ai_landing(2, 0, 2, false, 0, true, 0),
        Empty,
        "grounded duplicates mean no new queries, not a failed read"
    );
    assert_eq!(ai_landing(2, 0, 0, false, 0, true, 0), Stale);
    assert_eq!(ai_landing(2, 0, 2, true, 0, true, 0), Stale);
    assert_eq!(ai_landing(0, 1, 0, false, 0, false, 0), Invalid);
    assert_eq!(
        ai_landing(2, 1, 1, false, 1, true, 0),
        Cards,
        "valid cards land despite malformed siblings"
    );
}

#[test]
fn staleness_requires_an_actual_edit_and_context_quotes_never_count() {
    use AiLanding::*;
    // Nothing grounded but the revision never changed: the read did not
    // land — the draft may not be blamed for it.
    assert_eq!(ai_landing(2, 0, 0, false, 0, false, 0), Unlanded);
    assert_eq!(ai_landing(2, 0, 2, true, 0, false, 0), Unlanded);
    // Quotes grounding only in the context paragraphs prove the model
    // read real text — never staleness evidence, even after an edit.
    assert_eq!(ai_landing(2, 0, 0, false, 0, true, 2), Unlanded);
    // The genuine staleness case still names the draft.
    assert_eq!(ai_landing(2, 0, 0, false, 0, true, 0), Stale);
    // Cards and Invalid outrank the staleness question entirely.
    assert_eq!(ai_landing(2, 1, 0, false, 1, false, 0), Cards);
    assert_eq!(ai_landing(2, 1, 0, false, 0, false, 0), Invalid);
}

#[test]
fn pass_kind_threads_its_identity_end_to_end() {
    // The journal mode string and the Running label both derive from the
    // kind, so doubting can never collapse onto believing (review H27) and
    // a "doubting" string can never fall through to the line prompt.
    assert_eq!(PassKind::Believing.mode_str(), "believing");
    assert_eq!(PassKind::Doubting.mode_str(), "doubting");
    assert_eq!(PassKind::Diagnostic("copy".into()).mode_str(), "copy");
    assert_eq!(PassKind::Believing.run_label(), "believing read");
    assert_eq!(PassKind::Doubting.run_label(), "doubting read");
    assert_eq!(
        PassKind::Diagnostic("developmental".into()).run_label(),
        "developmental read"
    );
    // The three kinds are distinct, and a pinned depth is carried by value
    // (the fix for the sticky-mode trap — no hidden default mutation).
    assert_ne!(PassKind::Doubting, PassKind::Believing);
    assert_ne!(PassKind::Diagnostic("line".into()), PassKind::Diagnostic("copy".into()));
}

#[test]
fn copy_gate_releases_when_the_last_developmental_closes() {
    use NoteKind::{Diagnosis, Note};
    // Gated while an open developmental query stands (line/copy alongside
    // don't matter — the developmental one is the gate).
    assert!(copy_gate_active(
        [(Diagnosis, "developmental"), (Diagnosis, "line")].into_iter()
    ));
    // Released the moment none is open: copy/line/believing-level cards
    // never gate, so closing the last developmental livens the row with no
    // pass re-run.
    assert!(!copy_gate_active([(Diagnosis, "copy"), (Diagnosis, "line")].into_iter()));
    // A writer note is not a diagnosis and never gates; empty never gates.
    assert!(!copy_gate_active([(Note, "developmental")].into_iter()));
    assert!(!copy_gate_active(std::iter::empty()));
}

#[test]
fn thousands_separator() {
    assert_eq!(format_thousands(0), "0");
    assert_eq!(format_thousands(56), "56");
    assert_eq!(format_thousands(999), "999");
    assert_eq!(format_thousands(1234), "1,234");
    assert_eq!(format_thousands(1234567), "1,234,567");
}

#[test]
fn provider_resolves_from_hand_typed_urls() {
    // A bare host substring is enough: a config edited by hand still
    // lights up the right chip and "Get a key" link.
    assert_eq!(provider_for("http://localhost:11434/v1").unwrap().label, "Local (Ollama)");
    assert_eq!(provider_for("https://openrouter.ai/api/v1/").unwrap().label, "OpenRouter");
    assert_eq!(provider_for("https://api.poe.com/v1").unwrap().label, "Poe");
    assert_eq!(provider_for("https://api.openai.com/v1").unwrap().label, "OpenAI");
    // Local needs no key; the cloud paths point somewhere to get one.
    assert!(provider_for("http://localhost:11434/v1").unwrap().key_url.is_none());
    assert!(provider_for("https://openrouter.ai/api/v1").unwrap().key_url.is_some());
    // Unknown / empty falls through to the free-text (Custom) state.
    assert!(provider_for("https://my.proxy.internal/v1").is_none());
    assert!(provider_for("").is_none());
    // Custom is never matched by host (its host_match is empty), so it
    // can't shadow a real provider.
    assert!(PROVIDERS.iter().any(|p| p.label == "Custom" && p.host_match.is_empty()));
}

#[test]
fn local_model_pick_skips_embedders() {
    // Ollama commonly serves embedding models alongside chat ones; the
    // one-click path must not hand the diagnosis prompt to an embedder.
    assert_eq!(
        pick_local_model(vec!["nomic-embed-text".into(), "llama3.3:latest".into()]),
        Some("llama3.3:latest".into())
    );
    // No chat model? Still offer something rather than nothing.
    assert_eq!(
        pick_local_model(vec!["bge-large".into()]),
        Some("bge-large".into())
    );
    assert_eq!(pick_local_model(vec![]), None);
}

fn base() -> TextRun {
    TextRun {
        len: 0,
        font: gpui::font("PT Serif"),
        color: rgb(TEXT_COLOR).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

#[test]
fn bold_and_highlight_runs() {
    let par = 0..10;
    let spans = vec![
        (2..5, InlineAttr::Strong),
        (5..8, InlineAttr::Highlight),
    ];
    let runs =
        runs_for_paragraph(&par, "0123456789", &(0..0), None, &spans, &[], &[], &[], &base());
    // Segments: [0,2) plain, [2,5) bold, [5,8) highlight, [8,10) plain.
    assert_eq!(runs.len(), 4);
    assert_eq!(runs[1].font.weight, FontWeight::BOLD);
    assert!(runs[1].background_color.is_none());
    assert_eq!(runs[2].font.weight, FontWeight::default());
    assert!(runs[2].background_color.is_some());
    assert!(runs[0].background_color.is_none());
}

#[test]
fn cold_read_marks_join_only_matching_frag_edges() {
    let marked = crate::bookpage::Style {
        highlight: true,
        underline: true,
        strike: true,
        ..Default::default()
    };
    assert_eq!(cr_gap_marks(marked, marked), (true, true, true));

    let link = crate::bookpage::Style { link: true, ..Default::default() };
    assert_eq!(cr_gap_marks(marked, link), (false, true, false));
    assert_eq!(
        cr_gap_marks(marked, crate::bookpage::Style::default()),
        (false, false, false)
    );
}

#[test]
fn selection_composites_over_highlight() {
    // Markings stay visible through selection: the selected-and-
    // highlighted segment gets a blend distinct from both pure colors;
    // partial overlap splits into its own runs.
    let par = 0..6;
    let spans = vec![(0..6, InlineAttr::Highlight)];
    let runs =
        runs_for_paragraph(&par, "abcdef", &(2..4), None, &spans, &[], &[], &[], &base());
    let blended = blend_over(rgba(SELECTION_COLOR), rgba(HIGHLIGHT_COLOR));
    assert_eq!(runs[1].background_color, Some(blended.into()));
    assert_ne!(
        runs[1].background_color,
        Some(rgba(SELECTION_COLOR).into())
    );
    assert_ne!(
        runs[1].background_color,
        Some(rgba(HIGHLIGHT_COLOR).into())
    );
    // Outside the selection the pure highlight shows.
    assert_eq!(runs[0].background_color, Some(rgba(HIGHLIGHT_COLOR).into()));
    // Selection over plain text stays the plain selection color.
    let plain =
        runs_for_paragraph(&par, "abcdef", &(2..4), None, &[], &[], &[], &[], &base());
    assert_eq!(
        plain[1].background_color,
        Some(rgba(SELECTION_COLOR).into())
    );
}

#[test]
fn auto_runs_group_from_their_first_entry() {
    let e = |manual: bool| HistoryEntry {
        name: String::new(),
        created_unix: 0,
        manual,
        text: String::new(),
        spans: SpanSet::default(),
        blocks: BlockMap::default(),
        delta: (0, 0),
        drift_sigma: None,
    };
    // [named, auto, auto, named, auto]
    let entries = vec![e(true), e(false), e(false), e(true), e(false)];
    assert_eq!(auto_group_start(&entries, 1), 1);
    assert_eq!(auto_group_start(&entries, 2), 1);
    assert_eq!(auto_group_start(&entries, 4), 4);
    // A leading auto run starts at index 0.
    let entries = vec![e(false), e(false), e(true)];
    assert_eq!(auto_group_start(&entries, 1), 0);
}

#[test]
fn footnote_numbers_follow_ref_order_not_stored_ids() {
    // Stored ids "2" and "1" appear in reverse order in the text; the
    // painted numbers follow text order (DESIGN §2-footnotes). The
    // orphan def "9" (its ref deleted) gets the next number.
    let refs = vec![(40usize, "1"), (10usize, "2")];
    let kinds = vec![
        BlockKind::Paragraph,
        BlockKind::FootnoteDef { id: "1".into() },
        BlockKind::FootnoteDef { id: "2".into() },
        BlockKind::FootnoteDef { id: "9".into() },
    ];
    let map = footnote_numbers(&refs, &kinds);
    assert_eq!(map.get("2"), Some(&1));
    assert_eq!(map.get("1"), Some(&2));
    assert_eq!(map.get("9"), Some(&3));
}

#[test]
fn footnote_ref_carrier_paints_transparent_without_pill() {
    // The carrier digit keeps its advance but must not ink: the
    // superior figure is painted over it in the paint phase.
    let par = 0..5;
    let spans = vec![(2..3, InlineAttr::FootnoteRef("1".into()))];
    let runs =
        runs_for_paragraph(&par, "abcde", &(0..0), None, &spans, &[], &[], &[], &base());
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[1].color.a, 0.);
    assert!(runs[1].background_color.is_none());
    // Neighbors stay inked.
    assert_ne!(runs[0].color.a, 0.);
}

#[test]
fn code_run_switches_family_and_marked_text_underlines() {
    let par = 0..8;
    let spans = vec![(0..4, InlineAttr::Code)];
    let runs = runs_for_paragraph(
        &par,
        "abcdefgh",
        &(0..0),
        Some(&(4..8)),
        &spans,
        &[],
        &[],
        &[],
        &base(),
    );
    assert_eq!(runs[0].font.family.as_ref(), CODE_FONT);
    assert!(runs[1].underline.is_some());
}

#[test]
fn stale_cuts_snap_to_char_boundaries() {
    // The history-preview hazard: an offset from ANOTHER text (the live
    // caret, a stale selection) injected as a run cut into multibyte
    // text. Every cut must snap back to a char boundary of THIS text —
    // the runs partition the paragraph and shaping never sees a torn
    // char. "привет" is 6 chars × 2 bytes; 3 and 7 are mid-char.
    let text = "привет";
    let par = 0..text.len();
    let check = |runs: &[TextRun]| {
        let mut at = 0usize;
        for run in runs {
            assert!(text.is_char_boundary(at), "run cut mid-char at {at}");
            at += run.len;
        }
        assert_eq!(at, text.len(), "runs must cover the paragraph");
    };
    // A collapsed caret off-boundary (the parked live caret's shape).
    check(&runs_for_paragraph(&par, text, &(3..3), None, &[], &[], &[], &[], &base()));
    // A non-empty stale selection, both ends mid-char.
    check(&runs_for_paragraph(&par, text, &(3..7), None, &[], &[], &[], &[], &base()));
    // Beyond the paragraph entirely.
    check(&runs_for_paragraph(&par, text, &(15..40), None, &[], &[], &[], &[], &base()));
}

#[test]
fn word_motion_survives_long_blank_run() {
    // A pathological run of empty paragraphs must not blow the stack: word
    // motion has to iterate, not recurse one frame per line. (Recursive,
    // this overflows the 2 MB test-thread stack and aborts the binary.)
    let n = 200_000;

    let mut text = String::with_capacity(n + 4);
    for _ in 0..n {
        text.push('\n');
    }
    text.push_str("word");
    let doc = Document::new(&text, SpanSet::default(), BlockMap::default());
    assert_eq!(previous_word_boundary(&doc, n), 0);

    let mut text2 = String::with_capacity(n + 4);
    text2.push_str("word");
    for _ in 0..n {
        text2.push('\n');
    }
    let doc2 = Document::new(&text2, SpanSet::default(), BlockMap::default());
    let len = doc2.len_bytes();
    assert_eq!(next_word_boundary(&doc2, 0), 4); // selects "word"
    assert_eq!(next_word_boundary(&doc2, 4), len); // blank run -> doc end
}

#[test]
fn word_delete_left_clamps_at_picture_below_styled_block() {
    use BlockKind::*;
    let kinds = vec![img(), Heading(2)];
    assert_eq!(image_word_left_boundary(&kinds, 1, 9, 3), 9);
    // The free word boundary remains available to caret motion, and a
    // styled block without picture furniture keeps its ordinary reach.
    assert_eq!(image_word_left_boundary(&[Paragraph, Heading(2)], 1, 9, 3), 3);
    assert_eq!(image_word_left_boundary(&[img(), Paragraph], 1, 9, 3), 3);
}

#[test]
fn footnote_jump_excludes_picture_pixels_above_caption() {
    let top = px(40.);
    let text_top = px(120.);
    assert!(!footnote_text_band_contains(top, text_top, px(159.)));
    assert!(footnote_text_band_contains(top, text_top, px(160.)));
    // Prose has no picture band, so its existing routing is unchanged.
    assert!(footnote_text_band_contains(top, px(0.), top));
}

// --- Margin-card interaction FSM (CardFocus) -------------------------
// The class of bugs these guard: a committed note rendering blank, a
// composer lingering on a deselected card, a draft leaking onto the wrong
// card. They were all "two booleans disagreed." The enum + these decisions
// make "disagree" unrepresentable; the tests pin the decisions.

#[test]
fn card_body_renders_exactly_one_thing() {
    // The render decision is total and exclusive: composing → composer,
    // otherwise → text. There is no input that yields both or neither (that
    // was the "input AND label, same contents" bug, and the blank-card bug).
    assert!(matches!(card_body(true), CardBody::Composer));
    assert!(matches!(card_body(false), CardBody::Text));
}

#[test]
fn idle_focus_addresses_no_card() {
    let f = CardFocus::Idle;
    assert_eq!(f.active_id(), None);
    assert_eq!(f.composing_id(), None);
    assert!(f.input().is_none());
}

#[test]
fn selected_focus_is_active_but_never_composing() {
    // A selected card (an AI diagnosis, or a note whose composer resolved)
    // is highlighted but has no open composer — so the body label shows
    // (card_body(false) == Text), which is exactly the fix for the
    // committed-note-renders-blank bug.
    let f = CardFocus::Selected(7);
    assert_eq!(f.active_id(), Some(7));
    assert_eq!(f.composing_id(), None);
    assert!(f.input().is_none());
    assert!(matches!(card_body(f.composing_id() == Some(7)), CardBody::Text));
}

#[test]
fn composing_implies_active_on_the_same_card() {
    // The corruption-class invariant, made structural: whatever is being
    // composed is also what's active, and the id is single-valued. The
    // composer and the note id share one variant, so the draft mirror and
    // the composer render (both read `composing_id`) can never address a
    // card other than `active_id`. Asserted here over the id projection;
    // the `input` field is non-None by the variant's shape (it cannot be
    // constructed without an `Entity<TextField>`).
    for f in [CardFocus::Idle, CardFocus::Selected(3), CardFocus::Selected(9)] {
        if let Some(cid) = f.composing_id() {
            assert_eq!(f.active_id(), Some(cid), "composing must be active");
        }
    }
    // The only state carrying a composer is `Composing`, and its `id` and
    // `input` are one variant's two fields — there is no way to hold an
    // input without the id it edits, nor to point them at different notes.
    // That is the structural guarantee that retired the draft-leak bug; it
    // needs no test because it cannot be constructed wrong (the entity-
    // bearing variant would take gpui `test-support`, deliberately not on).
}

// ---- The cold read's geometry (impl 05 §3.2; S7/S8/S9) -----------------

#[test]
fn cr_geom_spec_metrics_at_scale_one() {
    // A roomy desk: the §3.2 table verbatim — 570 page, 450 measure,
    // 60/48/64 margins, 25px lines, height capped at 1.5×w and floored
    // to whole lines.
    let g = cr_geom(1300., 1000., 1., false, true);
    assert_eq!(g.page_w, 570.);
    assert_eq!(g.measure, 450.);
    assert_eq!(g.side, 60.);
    assert_eq!(g.top, 48.);
    assert_eq!(g.bottom, 64.);
    assert_eq!(g.line_h, 25.);
    assert!(g.page_h <= 855., "cap 1.5×w");
    let text_h = g.page_h - g.top - g.bottom;
    assert_eq!(text_h % g.line_h, 0., "whole lines");
    assert!(g.lane, "Live reserves the lane from entry (S2)");
    assert!(g.metrics().justify);
    assert_eq!(g.metrics().para_gap, 0., "book body sits on the line grid");
}

#[test]
fn cr_geom_width_clause_shrinks_the_measure_not_the_margins() {
    // S7: clamped page → the MEASURE shrinks, margins hold at 60·scale;
    // far enough down the block sets ragged (justify=false).
    let g = cr_geom(500., 900., 1., false, true);
    assert_eq!(g.page_w, 500.);
    assert_eq!(g.side, 60.);
    assert_eq!(g.measure, 380.);
    assert!(g.metrics().justify, "380px ≈ 46 EN / 42 RU chars — above both floors");
    assert!(!g.lane, "no room for the group: the lane hides");
    // Narrower still: 340px ≈ 38 RU chars — under the RU floor (40),
    // the whole block sets ragged-right, unhyphenated (S7).
    let g = cr_geom(460., 900., 1., false, true);
    assert_eq!(g.measure, 340.);
    assert!(!g.metrics().justify);
}

#[test]
fn cr_geom_small_step_preserves_chars_per_line() {
    // The S9 emergency step: 15px type / 420px measure — the same
    // chars-per-line, tighter leading, still justified.
    let g = cr_geom(1300., 400., 1., true, true);
    assert_eq!(g.body, 15.);
    assert_eq!(g.measure, 420.);
    assert_eq!(g.line_h, (25. * 15. / 16.5_f32).round());
    assert!(g.metrics().justify);
}

#[test]
fn cr_geom_tiny_window_floors_at_two_lines_and_sheds_the_gutter() {
    // S8: the floor is margins + 2 lines; shorter desks clip the page,
    // never the text; the gutter goes before the type does.
    let g = cr_geom(700., 130., 1., false, true);
    assert_eq!(g.gutter, 0.);
    assert_eq!(g.lines, 2);
    assert!(g.page_h >= 2. * g.line_h + g.top + g.bottom);
}

#[test]
fn cr_geom_scales_the_page_tokens_by_font_scale() {
    let g = cr_geom(2000., 1600., 1.5, false, true);
    assert_eq!(g.page_w, 855.);
    assert_eq!(g.side, 90.);
    assert_eq!(g.body, 16.5 * 1.5);
    assert_eq!(g.line_h, (25. * 1.5_f32).round());
}

#[test]
fn cr_quote_is_grapheme_safe_and_flattens_newlines() {
    // N9: 42-grapheme cap + U+2026; newlines become spaces; a combining
    // sequence never splits.
    assert_eq!(cr_quote("a\nb"), "\u{201c}a b\u{201d}");
    let long: String = "слово ".repeat(20);
    let q = cr_quote(&long);
    assert!(q.ends_with("\u{2026}\u{201d}"));
    let inner: Vec<&str> = q.graphemes(true).collect();
    // “ + 42 + … + ” = 45 graphemes.
    assert_eq!(inner.len(), 45);
    // A grapheme cluster at the cut point stays whole.
    let cluster: String = "y\u{0301}".repeat(50);
    let qc = cr_quote(&cluster);
    assert!(qc.graphemes(true).count() <= 45);
}

// -- Inline images: the display-size law + the borrowed margin ---------
// (inline-images §11 / §3 — the geometry is pure, so the laws are
// pinned here; position and hit-test ride the rig.)

#[test]
fn image_fits_the_column_width_proportionally() {
    // Wider than the column: width caps, height follows the ratio.
    let (w, h) = image_display_size((1200., 600.), 600., 900.);
    assert_eq!((w, h), (600., 300.));
    // Natural size when it already fits both bounds.
    let (w, h) = image_display_size((300., 200.), 600., 900.);
    assert_eq!((w, h), (300., 200.));
}

#[test]
fn tall_image_caps_at_two_thirds_viewport_proportionally() {
    // A tall portrait: 2/3 of a 900px viewport = 600px display height,
    // and the width shrinks by the same factor — never a squeeze.
    let (w, h) = image_display_size((300., 1800.), 600., 900.);
    assert_eq!(h, 600.);
    assert!((w - 100.).abs() < 1e-4, "proportional: {w}");
    // Both caps at once: column first, then the height cap re-scales.
    let (w, h) = image_display_size((1200., 2400.), 600., 900.);
    assert_eq!(h, 600.);
    assert!((w - 300.).abs() < 1e-4, "proportional through both: {w}");
    // Degenerate inputs never divide by zero.
    assert_eq!(image_display_size((0., 100.), 600., 900.), (0., 0.));
    assert_eq!(image_display_size((100., 0.), 600., 900.), (0., 0.));
}

#[test]
fn empty_caption_slot_borrows_the_bottom_margin() {
    // Default scale: gap 6 + caption line 22 = 28 = the paragraph gap
    // exactly — manifestation costs no geometry (§3).
    assert_eq!(image_gap_below(28., 22.), 28.);
    // Small font scale: the body gap (16) runs under one caption caret
    // (6 + 14 = 20) — the one-time bump makes room.
    assert_eq!(image_gap_below(16., 14.), 20.);
    // Large scale: the body gap (56) already hosts the caret (6 + 44).
    assert_eq!(image_gap_below(56., 44.), 56.);
}

#[test]
fn debug_png_emits_wellformed_chunks() {
    // The rig seed's generated PNG: signature, IHDR geometry, and the
    // zlib stored-block framing that gpui's decoder will inflate.
    let png = debug_png(3, 2, |x, y| [x as u8, y as u8, 7]);
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 3);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 2);
    // One stored deflate block: BFINAL=1, LEN = 2 rows × (1 + 3·3).
    let idat = &png[33 + 8..]; // past IHDR chunk + IDAT len/tag
    assert_eq!(&png[37..41], b"IDAT");
    assert_eq!(idat[2], 1, "final stored block");
    assert_eq!(u16::from_le_bytes([idat[3], idat[4]]), 20);
}

// ---- The picture's doors (inline-images §5), row by row ----------------

fn img() -> BlockKind {
    BlockKind::Image { src: "asset:x.png".into(), alt: String::new() }
}

#[test]
fn image_bounds_and_markdown_exclude_every_multibyte_separator() {
    for separator in ["\r\n", "\u{0085}", "\u{2028}"] {
        let text = format!("above{separator}caption{separator}below");
        let doc = Document::new(
            &text,
            SpanSet::default(),
            BlockMap::from_kinds(vec![BlockKind::Paragraph, img(), BlockKind::Paragraph]),
        );
        let range = image_block_bounds_in(&doc, 1);
        assert_eq!(doc.slice_bytes(range.0..range.1), "caption", "{separator:?}");
        assert_eq!(doc.rope().char_to_byte(doc.rope().byte_to_char(range.0)), range.0);
        assert_eq!(doc.rope().char_to_byte(doc.rope().byte_to_char(range.1)), range.1);

        let markdown = image_block_markdown_in(&doc, 1).expect("image markdown");
        assert!(markdown.contains("caption"), "{separator:?}");
        assert!(!markdown.contains(['\r', '\u{0085}', '\u{2028}']), "{separator:?}");
    }
}

#[test]
fn paragraph_and_footnote_bounds_exclude_crlf_whole() {
    let doc = Document::new(
        "paragraph\r\ndefinition\r\nafter",
        SpanSet::default(),
        BlockMap::from_kinds(vec![
            BlockKind::Paragraph,
            BlockKind::FootnoteDef { id: "note".into() },
            BlockKind::Paragraph,
        ]),
    );
    let paragraph = paragraph_bounds_in(&doc, 3);
    assert_eq!(doc.slice_bytes(paragraph.0..paragraph.1), "paragraph");
    assert_eq!(paragraph, (0, 9));

    let footnote = block_bounds_in(&doc, 1);
    assert_eq!(doc.slice_bytes(footnote.0..footnote.1), "definition");
    assert_eq!(footnote, (11, 21));
}

#[test]
fn drop_anchor_keeps_its_byte_when_revision_is_unchanged() {
    let doc = Document::new(
        "above\nbelow",
        SpanSet::default(),
        BlockMap::new(2),
    );
    let anchor = DropAnchor { byte: 5, revision: doc.revision() };
    assert_eq!(resolve_drop_anchor(&doc, Some(anchor)), Some(5));
    assert_eq!(shift_drop_caret(5, Some(5), 2, 13), 5);
    assert_eq!(shift_drop_caret(6, Some(5), 2, 13), 8);
}

#[test]
fn edited_drop_anchor_snaps_to_a_block_end_and_shifts_caret_from_it() {
    let mut doc = Document::new(
        "one\nsecond\nthird",
        SpanSet::default(),
        BlockMap::new(3),
    );
    let anchor = DropAnchor { byte: 10, revision: doc.revision() };
    doc.edit_bytes(0..0, "long ");

    let snapped = resolve_drop_anchor(&doc, Some(anchor)).expect("anchor");
    assert_eq!(snapped, 15, "the stale byte was mid-block after the edit");
    assert_eq!(snapped, line_text_end_bytes(doc.rope(), doc.block_of_byte(snapped)));

    let before_len = doc.len_bytes();
    doc.insert_image_block(snapped, "asset:dropped.png".into());
    let delta = doc.len_bytes() - before_len;
    assert_eq!(shift_drop_caret(14, Some(snapped), delta, doc.len_bytes()), 14);
    let shifted = shift_drop_caret(16, Some(snapped), delta, doc.len_bytes());
    assert_eq!(doc.slice_bytes(shifted..doc.len_bytes()), "third");
    assert!(matches!(doc.blocks().kind(2), BlockKind::Image { .. }));
}

#[test]
fn word_and_paragraph_walkers_cross_every_separator_without_slicing_it() {
    for separator in ["\n", "\r\n", "\u{0085}", "\u{2028}"] {
        let text = format!("alpha beta{separator}gamma delta");
        let doc = Document::new(&text, SpanSet::default(), BlockMap::new(2));
        let end0 = 10; // "alpha beta"
        let start1 = end0 + separator.len();

        // Forward from the first line's text end: over the break, then
        // to the end of "gamma" — never a reversed or mid-break slice.
        assert_eq!(next_word_boundary(&doc, end0), start1 + 5, "{separator:?}");
        // Backward from the second line's start: the previous line's
        // last word start.
        assert_eq!(previous_word_boundary(&doc, start1), 6, "{separator:?}");

        // Paragraph motion never pins at a multibyte break.
        assert_eq!(next_paragraph_boundary_in(&doc, end0), doc.len_bytes(), "{separator:?}");
        assert_eq!(previous_paragraph_boundary_in(&doc, start1), 0, "{separator:?}");
    }
}

#[test]
fn shrunk_drop_anchor_at_a_multibyte_edge_is_safe_and_lands_at_a_block_end() {
    let mut doc = Document::new(
        "above\nmiddle\ntail",
        SpanSet::default(),
        BlockMap::new(3),
    );
    let anchor = DropAnchor { byte: 12, revision: doc.revision() };
    let len = doc.len_bytes();
    doc.edit_bytes(5..len, "\u{2028}");

    let snapped = resolve_drop_anchor(&doc, Some(anchor)).expect("anchor");
    assert_eq!(snapped, doc.len_bytes());
    assert_eq!(doc.rope().char_to_byte(doc.rope().byte_to_char(snapped)), snapped);
    assert_eq!(snapped, line_text_end_bytes(doc.rope(), doc.block_of_byte(snapped)));
    doc.insert_image_block(snapped, "asset:dropped.png".into());
    assert!(doc.blocks().kinds().iter().any(|kind| matches!(kind, BlockKind::Image { .. })));
}

#[test]
fn backspace_doors_follow_the_section_5_table() {
    use BlockKind::*;
    let kinds = vec![Paragraph, img(), Paragraph];
    // Backspace at the start of the block BELOW the image → stages it.
    assert_eq!(
        image_backspace_door(&kinds, 2, true, false),
        ImageDoor::Stage(1)
    );
    // Mid-block: not a boundary, the ordinary path proceeds.
    assert_eq!(image_backspace_door(&kinds, 2, false, false), ImageDoor::Pass);
    // In an EMPTY caption → stages the image block itself.
    assert_eq!(
        image_backspace_door(&kinds, 1, true, true),
        ImageDoor::Stage(1)
    );
    // At the start of a NON-EMPTY caption → a wall, pure no-op.
    assert_eq!(image_backspace_door(&kinds, 1, true, false), ImageDoor::Refuse);
    // Plain prose boundary far from any picture: pass.
    assert_eq!(image_backspace_door(&kinds, 0, true, false), ImageDoor::Pass);
    // A styled block below the image keeps the strip-the-kind press:
    // the first backspace demotes, only the SECOND meets the door.
    let styled = vec![Paragraph, img(), Heading(2)];
    assert_eq!(image_backspace_door(&styled, 2, true, false), ImageDoor::Pass);
    // Two pictures stacked: the caption start of the lower one still
    // refuses (its own wall outranks the neighbour door above).
    let stacked = vec![img(), img(), Paragraph];
    assert_eq!(image_backspace_door(&stacked, 1, true, false), ImageDoor::Refuse);
    assert_eq!(image_backspace_door(&stacked, 1, true, true), ImageDoor::Stage(1));
}

#[test]
fn delete_doors_follow_the_section_5_table() {
    use BlockKind::*;
    let kinds = vec![Paragraph, img(), Paragraph];
    // Delete at the end of the block ABOVE the image → stages it (the
    // field repro's step 7: never fuses).
    assert_eq!(image_delete_door(&kinds, 0, true), ImageDoor::Stage(1));
    assert_eq!(image_delete_door(&kinds, 0, false), ImageDoor::Pass);
    // Delete at caption end → a wall: prose never climbs into a
    // caption, and a destructive key is never navigation.
    assert_eq!(image_delete_door(&kinds, 1, true), ImageDoor::Refuse);
    // Last block, nothing follows: pass (the ordinary no-op at end).
    assert_eq!(image_delete_door(&kinds, 2, true), ImageDoor::Pass);
}

#[test]
fn exile_freshness_ladder_never_lets_autorepeat_cross() {
    // The staging key, unreleased: its own presses are autorepeat.
    assert!(!exile_press_is_fresh(Some("backspace"), "backspace"));
    assert!(!exile_press_is_fresh(Some("delete"), "delete"));
    // The OTHER deletion key is a fresh key-down by construction.
    assert!(exile_press_is_fresh(Some("backspace"), "delete"));
    assert!(exile_press_is_fresh(Some("delete"), "backspace"));
    // After the key-up (hold cleared) — and for a click-born selection
    // that never had a staging key — every press is fresh.
    assert!(exile_press_is_fresh(None, "backspace"));
    assert!(exile_press_is_fresh(None, "delete"));
}

#[test]
fn caption_enter_direction_rule() {
    // Start of a non-empty caption: room ABOVE (caption stays with the
    // picture). Everywhere else the ordinary split proceeds — and the
    // empty-caption collision resolves to below (§6).
    assert!(caption_enter_opens_above(true, false));
    assert!(!caption_enter_opens_above(true, true));
    assert!(!caption_enter_opens_above(false, false));
    assert!(!caption_enter_opens_above(false, true));
}

// ---- Whole-block exile and its inverse, at the model (§5) --------------

#[test]
fn image_exile_takes_the_block_whole_and_put_back_restores_it() {
    use strop_core::document::{BlockMap, Document, SpanSet};
    let mut doc = Document::new(
        "above\ncaption words\nbelow",
        SpanSet::default(),
        BlockMap::from_kinds(vec![BlockKind::Paragraph, img(), BlockKind::Paragraph]),
    );
    // The whole-block door: block text bounds, no separator (the door
    // takes the bounding one itself).
    let id = doc.exile_to_graveyard(6..19, String::new(), 0, false);
    assert_eq!(doc.text(), "above\nbelow");
    assert_eq!(doc.blocks().kinds().len(), 2);
    assert!(doc.blocks().kinds().iter().all(|k| !k.is_furniture()));
    let entry = doc.graveyard().get(id).expect("filed");
    assert!(entry.whole_blocks, "the picture leaves through the block door");
    // Post-exile caret law: the start of the block that now follows.
    assert_eq!(6usize.min(doc.len_bytes()), 6, "caret = start of 'below'");
    // Put back restores picture AND caption (P13's honest inverse).
    let caret = doc.put_back(id).expect("returns");
    assert_eq!(doc.text(), "above\ncaption words\nbelow");
    assert!(matches!(doc.blocks().kind(1), BlockKind::Image { .. }));
    assert_eq!(caret, 6, "caret at the returned block's start");
}

#[test]
fn empty_caption_image_exiles_whole_and_returns() {
    use strop_core::document::{BlockMap, Document, SpanSet};
    // The birth state of every inserted image: an EMPTY caption line.
    let mut doc = Document::new(
        "above\n\nbelow",
        SpanSet::default(),
        BlockMap::from_kinds(vec![BlockKind::Paragraph, img(), BlockKind::Paragraph]),
    );
    let id = doc.exile_to_graveyard(6..6, String::new(), 0, false);
    assert_eq!(doc.text(), "above\nbelow", "block AND separator went");
    let entry = doc.graveyard().get(id).expect("filed");
    assert!(entry.whole_blocks, "an empty line that is a whole block still is one");
    doc.put_back(id).expect("returns");
    assert_eq!(doc.text(), "above\n\nbelow");
    assert!(matches!(doc.blocks().kind(1), BlockKind::Image { .. }));
}

#[test]
fn exiling_the_block_below_an_empty_caption_image_spares_the_picture() {
    use strop_core::document::{BlockMap, Document, SpanSet};
    // [P, Image{empty}, P], exile the LAST paragraph: its whole-block
    // cut eats the LEADING separator, whose start byte coincides with
    // the empty caption line's own start — the restamp must know which
    // block the door is taking, or it stamps the picture away (§5).
    let mut doc = Document::new(
        "AAA\n\nBBB",
        SpanSet::default(),
        BlockMap::from_kinds(vec![BlockKind::Paragraph, img(), BlockKind::Paragraph]),
    );
    doc.exile_to_graveyard(5..8, String::new(), 0, false);
    assert_eq!(doc.text(), "AAA\n");
    assert!(
        matches!(doc.blocks().kind(1), BlockKind::Image { .. }),
        "the neighbour's exile must not destroy the picture"
    );
}

#[test]
fn exiling_an_image_below_an_empty_caption_twin_takes_only_itself() {
    use strop_core::document::{BlockMap, Document, SpanSet};
    // [P, img1{empty}, img2]: exiling img2 (leading-separator cut)
    // must leave img1 standing AS img1 — the geometric restamp used to
    // stamp img2's kind onto img1's line, so img2 stood live AND in
    // the grave (Put back would clone it) while img1 died (§5).
    let img2 = BlockKind::Image { src: "asset:two.png".into(), alt: String::new() };
    let mut doc = Document::new(
        "AAA\n\ncap2",
        SpanSet::default(),
        BlockMap::from_kinds(vec![BlockKind::Paragraph, img(), img2]),
    );
    let id = doc.exile_to_graveyard(5..9, String::new(), 0, false);
    assert_eq!(doc.text(), "AAA\n");
    assert!(
        matches!(doc.blocks().kind(1), BlockKind::Image { src, .. } if src == "asset:x.png"),
        "img1 survives as img1, not as a restamped img2"
    );
    let entry = doc.graveyard().get(id).expect("filed");
    assert!(
        matches!(&entry.kinds[..], [BlockKind::Image { src, .. }] if src == "asset:two.png"),
        "img2 lives in the grave"
    );
    assert_eq!(
        doc.blocks().kinds().iter().filter(|k| k.is_furniture()).count(),
        1,
        "img2 must not ALSO stand live"
    );
}

#[test]
fn image_exiled_last_lands_the_caret_at_the_previous_blocks_end() {
    use strop_core::document::{BlockMap, Document, SpanSet};
    let mut doc = Document::new(
        "above\ncaption",
        SpanSet::default(),
        BlockMap::from_kinds(vec![BlockKind::Paragraph, img()]),
    );
    doc.exile_to_graveyard(6..13, String::new(), 0, false);
    // The leading separator went with it; the caret collapse
    // (`file_cut`: range.start.min(len)) lands at the end of "above".
    assert_eq!(doc.text(), "above");
    assert_eq!(6usize.min(doc.len_bytes()), 5, "caret = end of previous block");
}

#[test]
fn lone_furniture_block_never_survives_its_own_exile() {
    use strop_core::document::{BlockMap, Document, SpanSet};
    // Degenerate by construction (insertion always leaves a neighbour),
    // but the model must be safe on its own: the rope's one-line floor
    // keeps the LINE — the kind must not keep the picture.
    let mut doc = Document::new(
        "caption",
        SpanSet::default(),
        BlockMap::from_kinds(vec![img()]),
    );
    let id = doc.exile_to_graveyard(0..7, String::new(), 0, false);
    assert_eq!(doc.text(), "");
    assert!(
        !doc.blocks().kind(0).is_furniture(),
        "the remnant line is born-again prose, not a second picture"
    );
    assert!(doc.graveyard().get(id).is_some());
}

// ---- Travel: copy, cut, paste (§9) --------------------------------------

#[test]
fn range_copy_splices_whole_covered_images_to_markdown() {
    // "AAA\ncap\nBBB": the image line 4..7 covered whole swaps for its
    // Markdown form; everything around it stays the plain slice.
    let images = vec![(4..7usize, r#"![alt](asset:a "cap")"#.to_owned())];
    assert_eq!(
        splice_image_markdown("AAA\ncap\nBBB", 0, &images),
        "AAA\n![alt](asset:a \"cap\")\nBBB"
    );
    // Range starting mid-slice: offsets rebase against range_start.
    assert_eq!(
        splice_image_markdown("A\ncap\nB", 2, &images),
        "A\n![alt](asset:a \"cap\")\nB"
    );
    // Image line at the copy's very edges.
    assert_eq!(
        splice_image_markdown("cap\nBBB", 4, &images),
        "![alt](asset:a \"cap\")\nBBB"
    );
    assert_eq!(
        splice_image_markdown("AAA\ncap", 0, &images),
        "AAA\n![alt](asset:a \"cap\")"
    );
    // Two pictures in one sweep.
    let two = vec![
        (0..3usize, "![](asset:a)".to_owned()),
        (8..11usize, "![](asset:b)".to_owned()),
    ];
    assert_eq!(
        splice_image_markdown("cap\nmid\ncap", 0, &two),
        "![](asset:a)\nmid\n![](asset:b)"
    );
    // No covered image: the identity.
    assert_eq!(splice_image_markdown("plain\nprose", 0, &[]), "plain\nprose");
}

#[test]
fn paste_classification_rebuilds_only_resolving_image_lines() {
    // The §9 oracle: only asset:a resolves in "this document".
    let resolves = |src: &str| src == "asset:a";
    let text = "prose above\n![cat](asset:a \"cap\")\n![dog](asset:b)\nnot ![ an image\nprose below";
    let found = image_lines_in(text, &resolves);
    assert_eq!(found.len(), 1, "the non-resolving line stays literal");
    assert_eq!(found[0].0, 1);
    assert_eq!(found[0].1.src, "asset:a");
    assert_eq!(found[0].1.alt, "cat");
    assert_eq!(found[0].1.caption, "cap");
    // No image lines at all: the ordinary paste's cheap exit.
    assert!(image_lines_in("plain\nprose", &resolves).is_empty());
}

#[test]
fn rebuild_plan_substitutes_captions_and_guards_the_wall() {
    let il = |src: &str, cap: &str| strop_core::markdown::ImageLine {
        src: src.into(),
        alt: String::new(),
        caption: cap.into(),
    };
    // Mid-line landing, image first AND last: separators on both
    // sides — a rebuilt picture owns its whole line (§2's corollary).
    let (text, stamps) = plan_image_line_rebuild(
        "![](asset:a \"cap\")",
        vec![(0, il("asset:a", "cap"))],
        false,
        false,
    );
    assert_eq!(text, "\ncap\n");
    assert_eq!(stamps.len(), 1);
    assert_eq!(stamps[0].0, 1, "the prepended separator shifts the stamp");
    // Landing already on its own line: no separators added.
    let (text, stamps) = plan_image_line_rebuild(
        "![](asset:a \"cap\")",
        vec![(0, il("asset:a", "cap"))],
        true,
        true,
    );
    assert_eq!(text, "cap");
    assert_eq!(stamps[0].0, 0);
    // A mid-text image line needs nothing: its separators ride the
    // pasted text itself. The caption title's inline syntax parses
    // out to text + spans (Strop↔Strop round-trips whole, §10).
    let (text, stamps) = plan_image_line_rebuild(
        "above\n![](asset:a \"*look*\")\nbelow",
        vec![(1, il("asset:a", "*look*"))],
        false,
        false,
    );
    assert_eq!(text, "above\nlook\nbelow");
    assert_eq!(stamps[0].0, 1);
    assert_eq!(stamps[0].2.spans().len(), 1, "the caption's emphasis survives");
    // Trailing image at the paste's end, mid-line landing: the
    // appended separator is also how a picture landing last in the
    // document earns its trailing empty paragraph (§7).
    let (text, _) = plan_image_line_rebuild(
        "above\n![](asset:a)",
        vec![(1, il("asset:a", ""))],
        false,
        false,
    );
    assert_eq!(text, "above\n\n");
}

#[test]
fn drop_gap_math_targets_the_nearest_gap_never_the_caret() {
    // Three blocks: 0..100, 120..220, 240..340 (top, height).
    let rows = [(0., 100.), (120., 100.), (240., 100.)];
    // Above the first block's midline: the topmost gap.
    assert_eq!(drop_gap_for_y(&rows, -20.).0, 0);
    assert_eq!(drop_gap_for_y(&rows, 30.).0, 0);
    // Below block 0's midline / in the inter-block gap / above block
    // 1's midline: all the SAME gap 1.
    assert_eq!(drop_gap_for_y(&rows, 80.).0, 1);
    assert_eq!(drop_gap_for_y(&rows, 110.).0, 1);
    assert_eq!(drop_gap_for_y(&rows, 140.).0, 1);
    // The inter-block rule y sits mid-gap.
    assert_eq!(drop_gap_for_y(&rows, 110.).1, 110.);
    // Below the last block's midline: the after-the-end gap.
    assert_eq!(drop_gap_for_y(&rows, 300.).0, 3);
    assert_eq!(drop_gap_for_y(&rows, 900.).0, 3);
    // Degenerate empty frame: gap 0, no panic.
    assert_eq!(drop_gap_for_y(&[], 50.).0, 0);
}

#[test]
fn clipboard_bitmap_format_follows_the_asset_extension() {
    assert_eq!(image_format_for_src("asset:ab.png"), gpui::ImageFormat::Png);
    assert_eq!(image_format_for_src("asset:ab.jpg"), gpui::ImageFormat::Jpeg);
    assert_eq!(image_format_for_src("asset:ab.webp"), gpui::ImageFormat::Webp);
    assert_eq!(image_format_for_src("asset:legacy"), gpui::ImageFormat::Png);
}

#[test]
fn space_rail_mapping_uses_one_clamped_rendered_axis() {
    let (top, height) = space_thumb(500., 500., 2000., 750.);
    assert_eq!(height, 125.);
    assert_eq!(top, 187.5);
    assert_eq!(space_mark_y(750., 1500., 500., height), top);
    assert_eq!(space_scroll_at(top + height / 2., 500., height, 1500.), 750.);
    assert!(space_fleck_on_thumb(top, top, height));
    assert!(!space_fleck_on_thumb(top - 0.1, top, height));

    let (clamped_top, clamped_height) = space_thumb(100., 100., 10000., 9900.);
    assert_eq!(clamped_height, 32.);
    assert_eq!(clamped_top, 68.);
    // The seam is merely another rendered document y on this axis.
    assert_eq!(space_mark_y(4950., 9900., 100., clamped_height), 34.);

    let marks = [10., 14., 30.];
    assert_eq!(space_mark_hit(&marks, 11.9), Some(0));
    assert_eq!(space_mark_hit(&marks, 12.), Some(0), "midpoint tie is stable");
    assert_eq!(space_mark_hit(&marks, 12.1), Some(1));
    assert_eq!(space_mark_hit(&marks, 20.), None, "padding never magnetizes track");
}

// ---- Quit guard + lazy birth (see request_quit / materialize_store) ----

fn quit_test_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("strop-quit-test-{}-{tag}.strop", std::process::id()))
}

/// The doorbell's two halves, on a plain std waker. No gpui test can
/// cover them — the foreign-thread wake they exist for is exactly what
/// the test executor forbids, which is why `attach_store` leaves the
/// hook unarmed there — so the latch and the park are checked here or
/// nowhere.
#[test]
fn the_doorbell_latches_a_ring_and_wakes_a_parked_waiter() {
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Poll, Wake, Waker};

    struct Counter(AtomicUsize);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let woken = Arc::new(Counter(AtomicUsize::new(0)));
    let waker = Waker::from(woken.clone());
    let mut cx = std::task::Context::from_waker(&waker);
    let wake = Arc::new(SaveWake::default());

    // A ring with nobody listening is not lost: it latches, and the
    // first waiter after it is Ready without ever parking.
    wake.ring();
    assert_eq!(woken.0.load(Ordering::SeqCst), 0, "there was no waker to wake");
    assert!(matches!(
        Future::poll(std::pin::pin!(wake.wait()), &mut cx),
        Poll::Ready(())
    ));

    // ONE waiter across the rest, polled where it parked: a fresh future
    // each time would only re-read the latch and never show that the
    // parked wait is the thing the ring completes.
    let mut parked = std::pin::pin!(wake.wait());
    assert!(matches!(parked.as_mut().poll(&mut cx), Poll::Pending));
    wake.ring();
    assert_eq!(woken.0.load(Ordering::SeqCst), 1, "the parked waiter was woken");
    assert!(matches!(parked.as_mut().poll(&mut cx), Poll::Ready(())));
}

/// An editor over an attached store, the way main.rs assembles one.
fn editor_with_store(
    cx: &mut gpui::TestAppContext,
    text: &str,
    store: Store,
    birth: bool,
) -> gpui::Entity<Editor> {
    let text = text.to_owned();
    cx.new(|cx| {
        let mut editor = Editor::new(cx, &text, SpanSet::default(), BlockMap::default());
        if birth {
            editor.stage_import_birth(text, SpanSet::default(), BlockMap::default());
        }
        editor.attach_store(store, cx);
        editor
    })
}

#[gpui::test]
fn clean_close_bypasses_instantly_and_writes_nothing(cx: &mut gpui::TestAppContext) {
    let path = quit_test_path("clean-close");
    let _ = std::fs::remove_file(&path);
    {
        // A settled file from an earlier "session".
        let (store, _) = Store::open(&path).unwrap();
        store.seed("settled prose");
        store.add_checkpoint("Started", false);
        store.save().unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let (store, loaded) = Store::open(&path).unwrap();
    let loaded = loaded.unwrap();
    let editor = editor_with_store(cx, &loaded.text, store, false);
    cx.update_entity(&editor, |editor, cx| {
        editor.saving.quit_guard = QuitGuard::Saving; // as request_quit sets before deferring
        editor.settle_quit(cx);
        assert!(
            matches!(editor.saving.quit_guard, QuitGuard::Bypass),
            "a clean close bypasses immediately — no save, no wait"
        );
        assert!(!editor.saving.quit_veil, "no frame of veil for a fast goodbye");
        assert!(editor.saving.latest.is_none(), "a clean close queues nothing");
    });
    assert_eq!(std::fs::read(&path).unwrap(), before, "a clean close rewrote the file");
    let _ = std::fs::remove_file(&path);
}

#[gpui::test]
fn dirty_close_flushes_before_the_window_closes(cx: &mut gpui::TestAppContext) {
    let path = quit_test_path("dirty-close");
    let _ = std::fs::remove_file(&path);
    let (store, _) = Store::open(&path).unwrap();
    let editor = editor_with_store(cx, "", store, false);
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(0..0, "dirty bytes");
        editor.saving.quit_guard = QuitGuard::Saving;
        editor.settle_quit(cx);
        // LAW 2 (papercuts): dirty bytes in flight — no bypass yet.
        assert!(matches!(editor.saving.quit_guard, QuitGuard::Saving));
        assert!(editor.saving.latest.is_some(), "the final save is in flight");
    });
    // Drain the way the doorbell/heartbeat would, until the worker lands.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let closed = cx.update_entity(&editor, |editor, cx| {
            editor.drain_save_completions();
            editor.finish_quit_if_ready(cx);
            matches!(editor.saving.quit_guard, QuitGuard::Bypass)
        });
        if closed {
            break;
        }
        assert!(Instant::now() < deadline, "the dirty close never became durable");
        std::thread::sleep(Duration::from_millis(5));
    }
    let (_, loaded) = Store::open(&path).unwrap();
    assert_eq!(loaded.unwrap().text, "dirty bytes", "the flush landed before the close");
    let _ = std::fs::remove_file(&path);
}

#[gpui::test]
fn quit_never_bypasses_a_pending_dirty_save(cx: &mut gpui::TestAppContext) {
    let path = quit_test_path("law-two");
    let _ = std::fs::remove_file(&path);
    let (store, _) = Store::open(&path).unwrap();
    let editor = editor_with_store(cx, "", store, false);
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(0..0, "unflushed");
        editor.sync_mutations();
        let _ = editor.save_now();
        editor.saving.quit_guard = QuitGuard::Saving;
        // The completion has not been drained: the guard must hold.
        editor.finish_quit_if_ready(cx);
        assert!(
            matches!(editor.saving.quit_guard, QuitGuard::Saving),
            "a generation in flight can never be bypassed"
        );
        // Dirty bytes with a FAILED save must surface, never exit.
        let _ = editor.saving.latest.take();
        editor.saving.dirty = true;
        editor.saving.error = Some("simulated: disk full".into());
        editor.finish_quit_if_ready(cx);
        assert!(
            matches!(editor.saving.quit_guard, QuitGuard::Failed(_)),
            "dirty + failed must reach the recovery dialog"
        );
        // And the clean-close shortcut may not call this clean either.
        assert!(!editor.quit_close_clean(), "dirty bytes are never 'clean'");
    });
    let _ = std::fs::remove_file(&path);
}

#[gpui::test]
fn the_veil_shows_only_while_a_close_is_still_saving(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| {
        Editor::new(cx, "text", SpanSet::default(), BlockMap::default())
    });
    cx.update_entity(&editor, |editor, _| {
        assert!(!editor.saving.quit_veil, "the veil starts down");
        editor.saving.quit_guard = QuitGuard::Saving;
        assert!(
            editor.reveal_quit_veil(),
            "still saving at the threshold: the veil earns its pixels"
        );
        assert!(editor.saving.quit_veil);
        editor.saving.quit_veil = false;
        editor.saving.quit_guard = QuitGuard::Bypass;
        assert!(!editor.reveal_quit_veil(), "already closing: nothing to show");
        editor.saving.quit_guard = QuitGuard::Idle;
        assert!(!editor.reveal_quit_veil(), "not quitting: nothing to show");
    });
}

#[gpui::test]
fn a_failed_final_write_reaches_the_failed_dialog(cx: &mut gpui::TestAppContext) {
    let path = quit_test_path("failed-close");
    let _ = std::fs::remove_file(&path);
    let (store, _) = Store::open(&path).unwrap();
    // Occupy the destination with a DIRECTORY: the atomic replace
    // cannot land, so the final write genuinely fails.
    std::fs::create_dir_all(&path).unwrap();
    let editor = editor_with_store(cx, "", store, false);
    cx.update_entity(&editor, |editor, cx| {
        editor.doc.edit_bytes(0..0, "doomed");
        editor.saving.quit_guard = QuitGuard::Saving;
        editor.settle_quit(cx);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let failed = cx.update_entity(&editor, |editor, cx| {
            editor.drain_save_completions();
            editor.finish_quit_if_ready(cx);
            assert!(
                !matches!(editor.saving.quit_guard, QuitGuard::Bypass),
                "a failed write must never let the process exit"
            );
            matches!(editor.saving.quit_guard, QuitGuard::Failed(_))
        });
        if failed {
            break;
        }
        assert!(Instant::now() < deadline, "the failed write never surfaced");
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = std::fs::remove_dir_all(&path);
    let _ = std::fs::remove_file(path.with_extension("strop.tmp"));
}

#[gpui::test]
fn an_unborn_import_quits_without_creating_the_strop(cx: &mut gpui::TestAppContext) {
    let path = quit_test_path("unborn");
    let _ = std::fs::remove_file(&path);
    let (store, existing) = Store::open(&path).unwrap();
    assert!(existing.is_none());
    let editor = editor_with_store(cx, "imported prose", store, true);
    cx.update_entity(&editor, |editor, cx| {
        // Even explicit save requests refuse to write before birth.
        assert!(
            editor.save_now().unwrap().is_none(),
            "an unborn import never queues a save"
        );
        editor.flush_saves().unwrap();
        editor.saving.quit_guard = QuitGuard::Saving;
        editor.settle_quit(cx);
        assert!(matches!(editor.saving.quit_guard, QuitGuard::Bypass));
    });
    assert!(!path.exists(), "glancing at a .md must not litter a .strop");
}

#[gpui::test]
fn the_first_edit_births_the_store_with_the_started_seal(cx: &mut gpui::TestAppContext) {
    let path = quit_test_path("birth");
    let _ = std::fs::remove_file(&path);
    let (store, _) = Store::open(&path).unwrap();
    let editor = editor_with_store(cx, "imported prose", store, true);
    cx.update_entity(&editor, |editor, _| {
        let end = editor.doc.rope().len_bytes();
        editor.doc.edit_bytes(end..end, " and more");
        // flush_saves waits for the generation: the birth write lands
        // before the assertions below reopen the file.
        editor.flush_saves().unwrap();
    });
    assert!(path.exists(), "the first edit materializes the file");
    let (store, loaded) = Store::open(&path).unwrap();
    let loaded = loaded.unwrap();
    assert_eq!(loaded.text, "imported prose and more");
    let checkpoints = store.checkpoints();
    assert_eq!(
        checkpoints.first().map(|cp| cp.name.as_str()),
        Some("Started"),
        "birth seals the journal-era anchor checkpoint"
    );
    let birth_state = checkpoints[0].state.as_ref().expect("materialized state");
    assert_eq!(
        birth_state.text, "imported prose",
        "the seal holds the state AS IMPORTED, not as edited"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn diagnosis_band_edge_is_the_gpui_underline_wave() {
    let underline_y = 17.;
    // The band's edge rides the shader's stroke CENTERLINE: mid-box,
    // 1.5 stroke-widths below the underline y the primitive is given.
    let center = underline_y + DIAGNOSIS_WAVE_CENTER;
    for x in [0., 1., 2.25, 4.5, 6.75, 9., 18.] {
        let shader_y = center
            + (x * std::f32::consts::TAU / 9.).sin() * 0.8;
        assert!((diagnosis_wave_y(x, underline_y) - shader_y).abs() < 0.0001);
        assert!((diagnosis_wave_y(x, underline_y) - center).abs()
            <= DIAGNOSIS_WAVE_AMPLITUDE + f32::EPSILON);
    }
    assert!((diagnosis_wave_y(2.25, underline_y)
        - (center + DIAGNOSIS_WAVE_AMPLITUDE)).abs() < 0.0001);
    assert!((diagnosis_wave_y(6.75, underline_y)
        - (center - DIAGNOSIS_WAVE_AMPLITUDE)).abs() < 0.0001);
}

/// Twelve pictures with a line of prose between them, saved and reopened.
fn a_picture_book(cx: &mut gpui::TestAppContext, name: &str) -> (Store, Document, Vec<String>) {
    let path = quit_test_path(name);
    let _ = std::fs::remove_file(&path);
    let (store, _) = Store::open(&path).unwrap();
    let mut doc = Document::new("The first line.", SpanSet::default(), BlockMap::default());
    let mut srcs = Vec::new();
    for shade in 0..12u8 {
        let src = store.put_asset(debug_png(600, 400, |_, _| [shade, 0, 0]), "png");
        let end = doc.len_bytes();
        doc.insert_image_block(end, src.clone());
        srcs.push(src);
    }
    store.seed(&doc.text());
    cx.run_until_parked();
    (store, doc, srcs)
}

/// The test's own handle: GPUI's cache goes by the bytes, not the handle.
fn decoded(srcs: &[String], cx: &App, editor: &Entity<Editor>) -> Vec<usize> {
    let editor = editor.read(cx);
    let store = editor.store.as_ref().unwrap();
    (0..srcs.len())
        .filter(|&ix| {
            Arc::new(gpui::Image::from_bytes(
                image_format_for_src(&srcs[ix]),
                store.get_asset(&srcs[ix]).unwrap(),
            ))
            .is_asset_cached(cx)
        })
        .collect()
}

#[gpui::test]
fn only_the_pictures_near_the_eye_are_in_memory(cx: &mut gpui::TestAppContext) {
    let (store, doc, srcs) = a_picture_book(cx, "picture-memory");
    let (editor, window) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(cx, "", SpanSet::default(), BlockMap::default());
        editor.doc = doc;
        editor.attach_store(store, cx);
        editor
    });
    window.run_until_parked();
    let at_the_top = window.update(|_, cx| decoded(&srcs, cx, &editor));
    assert!(at_the_top.contains(&0), "the first picture is up: {at_the_top:?}");
    assert!(at_the_top.len() < 8, "and the far ones are not: {at_the_top:?}");

    window.update(|_, cx| {
        editor.update_checked(cx, |editor, cx| {
            editor.scroll_top = px(1_000_000.);
            cx.notify();
        });
    });
    window.run_until_parked();
    let at_the_end = window.update(|_, cx| decoded(&srcs, cx, &editor));
    assert!(at_the_end.contains(&11), "the last picture came up: {at_the_end:?}");
    assert!(!at_the_end.contains(&0), "and the first was let go: {at_the_end:?}");

    // Every picture held is a finished one, ready to paint.
    window.update(|window, cx| {
        let held: Vec<_> = editor.read(cx).held_pictures.page.values().cloned().collect();
        assert!(!held.is_empty());
        for image in held {
            assert!(image.get_render_image(window, cx).is_some());
        }
    });

    // The reading room holds its own, and gives them back at the door.
    let toggle = |window: &mut gpui::VisualTestContext| {
        window.update(|window, cx| {
            editor.update_checked(cx, |ed, cx| ed.read_it_cold(&ReadItCold, window, cx));
        });
        window.run_until_parked();
        window.update(|_, cx| editor.read(cx).held_pictures.book.len())
    };
    assert!((1..=6).contains(&toggle(window)), "a few pages' worth");
    assert_eq!(toggle(window), 0);
    let back = window.update(|_, cx| decoded(&srcs, cx, &editor));
    assert_eq!(back, at_the_end, "what the page still shows survived the room");
}

/// The past shows the pictures it had, not only those the document kept.
#[gpui::test]
fn a_past_version_shows_a_picture_since_removed(cx: &mut gpui::TestAppContext) {
    let (store, doc, srcs) = a_picture_book(cx, "picture-past");
    let (editor, window) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(cx, "All gone.", SpanSet::default(), BlockMap::default());
        editor.attach_store(store, cx);
        editor
    });
    window.run_until_parked();
    assert!(window.update(|_, cx| decoded(&srcs, cx, &editor)).is_empty());
    window.update(|_, cx| {
        editor.update_checked(cx, |editor, cx| {
            editor.history_preview = Some(PreviewDoc {
                text: doc.text(),
                inserts: Vec::new(),
                deletes: Vec::new(),
                spans_bytes: Vec::new(),
                kinds: doc.blocks().kinds().to_vec(),
                boundary: None,
                page: Default::default(),
            });
            cx.notify();
        });
    });
    window.run_until_parked();
    assert!(window.update(|_, cx| decoded(&srcs, cx, &editor)).contains(&0));
}

#[gpui::test]
fn a_picture_has_its_height_before_it_is_decoded(cx: &mut gpui::TestAppContext) {
    let (store, doc, srcs) = a_picture_book(cx, "picture-height");
    let (editor, window) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(cx, "", SpanSet::default(), BlockMap::default());
        editor.doc = doc;
        editor.attach_store(store, cx);
        editor
    });
    window.run_until_parked();
    window.update(|_, cx| {
        assert!(!decoded(&srcs, cx, &editor).contains(&11), "the last one is still far off");
        let frame = editor.read(cx).last_frame.as_ref().unwrap();
        let sizes: Vec<_> =
            frame.paragraphs.iter().filter_map(|par| par.image.as_ref()).map(|i| i.1).collect();
        assert_eq!(sizes.len(), 12);
        assert!(sizes.iter().all(|size| *size == sizes[0] && size.height > px(100.)),
            "so the text below never moves as pictures arrive: {sizes:?}");
    });
}

#[test]
fn a_press_on_the_bar_drags_only_once_it_travels() {
    let moved = |x: f32, held: bool| MouseMoveEvent {
        position: point(px(x), px(10.)),
        pressed_button: held.then_some(MouseButton::Left),
        modifiers: Default::default(),
    };
    let mut press = BarPress::default();
    assert!(!press.becomes_drag(&moved(50., true)), "no press on the bar, no drag");
    press.begin(point(px(10.), px(10.)));
    assert!(!press.becomes_drag(&moved(12., true)), "a hand is never quite still");
    assert!(press.becomes_drag(&moved(16., true)));
    assert!(!press.becomes_drag(&moved(30., true)), "one drag a press");
    press.begin(point(px(10.), px(10.)));
    assert!(!press.becomes_drag(&moved(30., false)), "let go out of sight");
    assert!(!press.becomes_drag(&moved(40., true)), "and that press is over");
    press.begin(point(px(10.), px(10.)));
    press.release();
    assert!(!press.becomes_drag(&moved(30., true)), "a later drag is not the bar's");
}
