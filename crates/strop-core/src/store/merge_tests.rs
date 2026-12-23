use super::*;
use crate::disk::is_changed_on_disk;

/// A window: the document it shows, and the store behind it.
struct Window {
    store: Store,
    document: Document,
}

impl Window {
    fn open(path: &Path) -> Self {
        let (store, loaded) = Store::open(path).unwrap();
        let loaded = loaded.unwrap();
        let mut document = Document::new(&loaded.text, loaded.spans, loaded.blocks);
        document.set_notes(loaded.annotations);
        document.set_graveyard(loaded.graveyard);
        document.set_provenance(loaded.provenance);
        *document.journal_mut() = loaded.journal;
        Self { store, document }
    }

    fn text(&self) -> String {
        self.document.text()
    }

    /// Turn the first `old` into `new`, touching only what differs at its
    /// edges, as a writer would; an empty `old` appends.
    fn write(&mut self, old: &str, new: &str) {
        let at = if old.is_empty() {
            self.document.len_bytes()
        } else {
            self.text().find(old).unwrap()
        };
        if let Some(before) = new.strip_suffix(old) {
            self.document.edit_bytes(at..at, before);
        } else if let Some(after) = new.strip_prefix(old) {
            self.document.edit_bytes(at + old.len()..at + old.len(), after);
        } else {
            self.document.edit_bytes(at..at + old.len(), new);
        }
    }

    fn save(&mut self) -> io::Result<()> {
        self.store.apply(&self.document.take_ops());
        self.document.journal_mut().settle();
        let d = &self.document;
        self.store.save_with_state(
            d.spans(), d.blocks(), &d.export_history(50), d.notes(), d.journal(),
            d.graveyard(), d.provenance(),
        )
    }

    fn join(&mut self) -> Joined {
        self.store.apply(&self.document.take_ops());
        self.store.merge_changed_file(&self.document).unwrap()
    }

    /// Save, merging whatever stands in the way.
    fn save_merging(&mut self) {
        if let Err(e) = self.save() {
            assert!(is_changed_on_disk(&e), "{e}");
            match self.join() {
                Joined::Merged(merged) => self.document.adopt(*merged),
                Joined::Apart(why) => panic!("apart: {why}"),
                other => panic!("nothing to merge: {}", match other {
                    Joined::Unreadable(why) => why,
                    _ => "unchanged".into(),
                }),
            }
            self.save().unwrap();
        }
    }
}

fn file(tag: &str, text: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("strop-merge-{}-{tag}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("essay.strop");
    let _ = fs::remove_file(&path);
    let (store, _) = Store::open(&path).unwrap();
    store.seed(text);
    store.save().unwrap();
    path
}

/// The same document open twice, both windows at the same version.
fn two(tag: &str, text: &str, prepare: impl FnOnce(&mut Window)) -> (PathBuf, Window, Window) {
    let path = file(tag, text);
    let mut first = Window::open(&path);
    prepare(&mut first);
    first.save().unwrap();
    let (ours, theirs) = (Window::open(&path), Window::open(&path));
    (path, ours, theirs)
}

/// What the file says must be what the window shows.
fn agrees(path: &Path, window: &Window) {
    let again = Window::open(path);
    assert_eq!(again.text(), window.text());
    assert_eq!(again.document.spans(), window.document.spans());
    assert_eq!(again.document.blocks(), window.document.blocks());
    assert_eq!(again.document.notes().notes(), window.document.notes().notes());
    assert_eq!(again.document.graveyard().entries(), window.document.graveyard().entries());
    assert_eq!(again.document.journal().runs, window.document.journal().runs);
    assert_eq!(again.document.journal().events, window.document.journal().events);
}

fn marked(window: &Window, attr: InlineAttr) -> Vec<String> {
    let chars: Vec<char> = window.text().chars().collect();
    window.document.spans().spans().iter().filter(|s| s.attr == attr)
        .map(|s| chars[s.range.clone()].iter().collect()).collect()
}

fn bold(window: &mut Window, word: &str) {
    let at = window.text().find(word).unwrap();
    window.document.toggle_format(at..at + word.len(), InlineAttr::Strong);
}

#[test]
fn text_merges_in_any_script() {
    let (path, mut ours, mut theirs) =
        two("scripts", "Первая 🎈 строка\nвторая", |_| {});
    theirs.write("Первая", "Самая первая 🦊");
    theirs.write("вторая", "вторая, их");
    theirs.save().unwrap();
    ours.write("строка", "строка 🌱 наша");
    ours.write("", "\nтретья");
    ours.save_merging();
    assert_eq!(ours.text(), "Самая первая 🦊 🎈 строка 🌱 наша\nвторая, их\nтретья");
    agrees(&path, &ours);
}

/// The two machines go on taking turns: nothing comes twice.
#[test]
fn a_merged_version_can_be_merged_again() {
    let (path, mut ours, mut theirs) = two("turns", "base", |_| {});
    for turn in 0..4 {
        theirs.write("base", &format!("t{turn} base"));
        theirs.save_merging();
        ours.write("", &format!(" o{turn}"));
        ours.save_merging();
    }
    theirs.write("base", "last base");
    theirs.save_merging();
    assert_eq!(theirs.text(), "t0 t1 t2 t3 last base o0 o1 o2 o3");
    agrees(&path, &theirs);
}

#[test]
fn formatting_and_block_kinds_follow_their_words() {
    let (path, mut ours, mut theirs) = two("format", "Title\nalpha beta\ngamma", |w| {
        bold(w, "alpha");
        bold(w, "gamma");
    });
    theirs.document.set_block_kind(0, BlockKind::Heading(1));
    bold(&mut theirs, "gamma"); // off again
    theirs.write("Title", "New\nTitle");
    theirs.save().unwrap();
    bold(&mut ours, "beta");
    ours.document.set_block_kind(2, BlockKind::Blockquote);
    ours.save_merging();
    assert_eq!(ours.text(), "New\nTitle\nalpha beta\ngamma");
    assert_eq!(marked(&ours, InlineAttr::Strong), ["alpha", "beta"]);
    assert_eq!(ours.document.blocks().kinds()[1..], [
        BlockKind::Heading(1), BlockKind::Paragraph, BlockKind::Blockquote]);
    agrees(&path, &ours);
}

/// A program writing in place shows half a file for a moment. That is not
/// yet a reason to part ways: when the rest arrives, the two merge.
#[test]
fn half_a_file_is_waited_for() {
    let (path, mut ours, mut theirs) = two("half", "base", |_| {});
    theirs.write("", " theirs");
    theirs.save().unwrap();
    let whole = fs::read(&path).unwrap();
    ours.write("base", "ours base");
    for half in [0, whole.len() / 2] {
        fs::write(&path, &whole[..half]).unwrap();
        assert!(matches!(ours.join(), Joined::Unreadable(_)));
    }
    fs::write(&path, &whole).unwrap();
    ours.save_merging();
    assert_eq!(ours.text(), "ours base theirs");
}

/// One line made into two different things. Only one can stand, so the
/// version that lost the line is in History, whole.
#[test]
fn a_line_restyled_twice_keeps_the_other_version_in_history() {
    let (path, mut ours, mut theirs) = two("restyled", "Title\nbody", |_| {});
    theirs.document.set_block_kind(0, BlockKind::Blockquote);
    theirs.save().unwrap();
    ours.document.set_block_kind(0, BlockKind::Heading(1));
    ours.save_merging();
    assert_eq!(ours.document.blocks().kinds()[0], BlockKind::Heading(1));
    let aside: Vec<_> = ours.store.checkpoints().into_iter().filter(|c| c.aside).collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(aside[0].state.as_ref().unwrap().blocks.kinds()[0], BlockKind::Blockquote);
    agrees(&path, &ours);
}

#[test]
fn notes_from_both_sides_stand_in_the_margin() {
    let (path, mut ours, mut theirs) = two("notes", "one two three four", |w| {
        for (range, body) in [(0..3, "shared"), (4..7, "dropped"), (8..13, "both")] {
            w.document.add_note(range, body.into(), 1);
        }
    });
    let id = |w: &Window, body: &str| {
        w.document.notes().notes().iter().find(|n| n.body == body).unwrap().id
    };
    // The same number on each side, for two different notes.
    let mine = ours.document.add_note(14..18, "mine".into(), 2);
    let hers = theirs.document.add_note(14..18, "hers".into(), 3);
    assert_eq!(mine, hers);
    theirs.document.set_note_status(id(&theirs, "shared"), NoteStatus::Done);
    theirs.document.remove_note(id(&theirs, "dropped"));
    theirs.document.set_note_body(id(&theirs, "both"), "both, hers".into());
    theirs.write("one", "zero one");
    theirs.save().unwrap();
    ours.document.set_note_body(id(&ours, "both"), "both, mine".into());
    ours.save_merging();

    let chars: Vec<char> = ours.text().chars().collect();
    let mut found: Vec<(String, String)> = ours.document.notes().notes().iter()
        .map(|n| (n.body.clone(), chars[n.range.clone()].iter().collect())).collect();
    found.sort();
    let expect = [("both, hers", "three"), ("both, mine", "three"), ("hers", "four"),
        ("mine", "four"), ("shared", "one")];
    assert_eq!(found, expect.map(|(a, b)| (a.to_owned(), b.to_owned())));
    assert_eq!(id(&ours, "mine"), mine, "an open card keeps its number");
    let ids: HashSet<u64> = ours.document.notes().notes().iter().map(|n| n.id).collect();
    assert_eq!(ids.len(), 5);
    let shared = id(&ours, "shared");
    assert_eq!(ours.document.notes().get(shared).unwrap().status, NoteStatus::Done);
    agrees(&path, &ours);
}

#[test]
fn both_graveyards_are_kept() {
    let (path, mut ours, mut theirs) = two("graves", "one\ntwo\nthree", |_| {});
    for (window, word) in [(&mut ours, "one\n"), (&mut theirs, "three")] {
        let at = window.text().find(word).unwrap();
        window.document.exile_to_graveyard(
            at..at + word.len(), String::new(), 7, true);
        assert_eq!(window.document.graveyard().len(), 1);
    }
    theirs.save().unwrap();
    ours.save_merging();
    let cuts: Vec<_> =
        ours.document.graveyard().entries().iter().map(|e| e.text.trim().to_owned()).collect();
    assert_eq!(cuts, ["one", "three"]);
    agrees(&path, &ours);
}

/// The same words, cut in the same second, but in two places: two cuts.
#[test]
fn cuts_alike_but_from_two_places_are_two() {
    let (path, mut ours, mut theirs) = two("twins", "same\nmiddle\nsame", |_| {});
    for (window, at) in [(&mut ours, 0..5), (&mut theirs, 12..16)] {
        window.document.exile_to_graveyard(at, String::new(), 7, true);
        assert_eq!(window.document.graveyard().entries()[0].text.trim(), "same");
    }
    let alike = |w: &mut Window| {
        // What could tell them apart besides the place.
        let mut cuts = w.document.graveyard().entries().to_vec();
        cuts[0].text = "same".into();
        cuts[0].kinds.truncate(1);
        w.document.set_graveyard(Graveyard::from_records(cuts));
    };
    alike(&mut ours);
    alike(&mut theirs);
    theirs.save().unwrap();
    ours.save_merging();
    assert_eq!(ours.text(), "middle");
    assert_eq!(ours.document.graveyard().len(), 2);
    agrees(&path, &ours);
}

/// Scraps are private: a merge must not carry one into the piece.
#[test]
fn scraps_stay_below_the_seam() {
    let (path, mut ours, mut theirs) = two("scraps", "piece\nend\n\nscrap", |w| {
        w.document.set_scrap_line(Some(2));
    });
    theirs.write("end", "end\nnew ending");
    theirs.write("", "\nher scrap");
    theirs.save().unwrap();
    ours.write("piece", "opening\npiece");
    ours.write("", "\nmy scrap");
    ours.save_merging();
    let text = ours.text();
    let lines: Vec<&str> = text.split('\n').collect();
    let seam = ours.document.scrap_line().unwrap();
    assert_eq!(lines[..seam], ["opening", "piece", "end", "new ending"]);
    let mut scraps = lines[seam + 1..].to_vec();
    scraps.sort_unstable();
    assert_eq!(scraps, ["her scrap", "my scrap", "scrap"]);
    agrees(&path, &ours);
}

/// Both sides wrote at one spot. Loro may order that either way, by a
/// number drawn at random, so each case runs until both have come up.
#[test]
fn writing_at_the_same_spot_reads_in_order() {
    for _ in 0..12 {
        for hers_first in [true, false] {
            let cases = [
                // One carries the sentence on, the other starts a paragraph.
                ("end", " of it", "end\nmore", "end of it\nmore"),
                // One puts a paragraph in front, the other a word.
                ("a\nend", "a\nThe ", "a\nnew\nend", "a\nnew\nThe end"),
            ];
            for (base, inline, lines, expect) in cases {
                let (path, mut ours, mut theirs) = two("spot", base, |_| {});
                let (one, two) = if hers_first {
                    (&mut theirs, &mut ours)
                } else {
                    (&mut ours, &mut theirs)
                };
                match inline.strip_prefix("a\n") {
                    Some(word) => one.write("end", &format!("{word}end")),
                    None => one.write("", inline),
                }
                match lines.strip_prefix("a\n") {
                    Some(_) => two.write("end", "new\nend"),
                    None => two.write("", "\nmore"),
                }
                theirs.save().unwrap();
                ours.save_merging();
                assert_eq!(ours.text(), expect);
                agrees(&path, &ours);
            }
        }
    }
}

/// One side's first scrap, the other's new last paragraph.
#[test]
fn a_new_ending_does_not_land_among_the_scraps() {
    for _ in 0..12 {
        let (path, mut ours, mut theirs) = two("surface", "piece", |_| {});
        ours.write("", "\n\nprivate");
        ours.document.set_scrap_line(Some(1));
        theirs.write("", "\npublic ending");
        theirs.save().unwrap();
        ours.save_merging();
        assert_eq!(ours.text(), "piece\npublic ending\n\nprivate");
        assert_eq!(ours.document.scrap_line(), Some(2));
        agrees(&path, &ours);
    }
}

#[test]
fn pictures_from_both_sides_survive() {
    let (path, mut ours, mut theirs) = two("pictures", "text", |_| {});
    let mut ids = Vec::new();
    for (window, bytes) in [(&mut ours, b"mine"), (&mut theirs, b"hers")] {
        let src = window.store.put_asset(bytes.to_vec(), "png");
        window.write("", "\ncaption");
        window.document.set_block_kind(1, BlockKind::Image {
            src: src.clone(), alt: String::new() });
        ids.push(src);
    }
    theirs.save().unwrap();
    ours.save_merging();
    for id in ids {
        assert!(ours.document.blocks().asset_refs().any(|a| a == id));
        assert!(Window::open(&path).store.get_asset(&id).is_some());
    }
}

/// An idle window that woke up for one word must not cost the other side
/// its day: the longer timeline is the one that carries on, and the other
/// version stands whole in History.
#[test]
fn the_longer_timeline_carries_on() {
    let (path, mut ours, mut theirs) = two("timeline", "base", |_| {});
    theirs.write("base", "a whole day of writing, base");
    theirs.document.add_note(0..1, "hers".into(), 3);
    theirs.save().unwrap();
    theirs.store.add_checkpoint("Chapter one", true);
    theirs.save().unwrap();
    let mine = ours.document.add_note(0..4, "mine".into(), 2);
    ours.write("", "!");
    ours.save_merging();
    agrees(&path, &ours);

    let runs = &ours.document.journal().runs;
    assert!(runs.iter().any(|r| r.ins.contains("whole day")), "{runs:?}");
    let raised: Vec<(u64, &str)> = ours.document.journal().events.iter().filter_map(|e| match e {
        JournalEvent::CardRaised { id, body, .. } => Some((*id, body.as_str())),
        _ => None,
    }).collect();
    let hers = ours.document.notes().notes().iter().find(|n| n.body == "hers").unwrap().id;
    assert_ne!(hers, mine);
    assert_eq!(raised, [(hers, "hers"), (mine, "mine")]);

    let cps = ours.store.checkpoints();
    let names: Vec<_> = cps.iter().map(|c| (c.name.as_str(), c.aside)).collect();
    assert_eq!(names, [("Chapter one", false), (MERGED_HERE, true), (MERGED, false)]);
    assert_eq!(cps[1].state.as_ref().unwrap().text, "base!");
    assert!(cps.windows(2).all(|p| p[0].timestamp_ms() < p[1].timestamp_ms()));

    // What is typed next replays from the merged anchor.
    ours.write("", " more");
    ours.save().unwrap();
    let journal = ours.document.journal();
    let state = cps[2].state.clone().unwrap();
    let from = cps[2].timestamp_ms();
    let mut replay = crate::journal::ReplayDoc::new(
        &state.text, state.spans, state.blocks, journal.runs_until(from));
    replay.advance(journal, i64::MAX);
    assert_eq!(replay.text(), ours.text());
}

/// The other computer's clock runs an hour ahead, so everything typed here
/// after the merge falls on one moment. It still comes after the merged
/// version, and History shows it.
#[test]
fn words_typed_after_a_merge_follow_it_whatever_the_clocks_say() {
    for notes in [false, true] {
        let (path, mut ours, mut theirs) = two(&format!("clocks-{notes}"), "base", |_| {});
        theirs.write("base", "a whole day of writing, base");
        for run in &mut theirs.document.journal_mut().runs {
            run.t0 += 3_600_000;
            run.t1 += 3_600_000;
        }
        if notes {
            theirs.document.add_note(0..1, "hers".into(), 3);
        }
        theirs.save().unwrap();
        ours.write("", "!");
        ours.save_merging();
        ours.write("", " more");
        ours.save().unwrap();

        let again = Window::open(&path);
        let anchor = again.store.checkpoints().pop().unwrap();
        assert_eq!(anchor.name, MERGED);
        let (journal, state) = (again.document.journal(), anchor.state.clone().unwrap());
        let mut replay = crate::journal::ReplayDoc::new(
            &state.text, state.spans, state.blocks, journal.runs_until(anchor.timestamp_ms()));
        replay.advance(journal, i64::MAX);
        assert_eq!(replay.text(), "a whole day of writing, base! more", "notes: {notes}");
    }
}

/// Nothing was written here: the window just catches up, and History gets
/// no entry about it.
#[test]
fn a_window_with_nothing_to_add_catches_up_quietly() {
    let (path, mut ours, mut theirs) = two("catch-up", "base", |_| {});
    theirs.write("", " and more");
    theirs.save().unwrap();
    ours.store.add_checkpoint("Session start", false);
    ours.save_merging();
    assert_eq!(ours.text(), "base and more");
    assert!(ours.store.checkpoints().iter().all(|c| c.name == "Session start"));
    assert_eq!(ours.document.journal().runs, theirs.document.journal().runs);
    agrees(&path, &ours);
}

/// Compaction drops old history. Forks made after it still merge; a fork
/// from before it does not, and must say so instead of guessing.
#[test]
fn a_compacted_file_merges_with_later_forks_only() {
    let path = file("compacted", "base");
    let mut early = Window::open(&path);
    let shallow = {
        let doc = &early.store.doc;
        let at = doc.oplog_frontiers();
        doc.export(ExportMode::ShallowSnapshot(std::borrow::Cow::Borrowed(&at))).unwrap()
    };
    fs::write(&path, shallow).unwrap();
    let (mut ours, mut theirs) = (Window::open(&path), Window::open(&path));
    theirs.write("base", "theirs base");
    theirs.save().unwrap();
    ours.write("", " ours");
    ours.save_merging();
    assert_eq!(ours.text(), "theirs base ours");
    agrees(&path, &ours);
    // `early` knows everything up to the cut, so even it can join.
    early.write("", " early");
    early.save_merging();
    assert!(early.text().contains("theirs base") && early.text().contains(" early"));

    // Written before the cut and never seen by the one who made it.
    let path = file("cut", "base");
    let mut late = Window::open(&path);
    let mut cutter = Window::open(&path);
    cutter.write("", " cutter");
    cutter.save().unwrap();
    let at = cutter.store.doc.oplog_frontiers();
    let shallow = cutter.store.doc
        .export(ExportMode::ShallowSnapshot(std::borrow::Cow::Borrowed(&at))).unwrap();
    fs::write(&path, &shallow).unwrap();
    late.write("", " late");
    assert!(late.save().is_err());
    assert!(matches!(late.join(), Joined::Apart(_)));
    assert_eq!(fs::read(&path).unwrap(), shallow);
}

/// Our copy was compacted; then a sync client puts an older version back,
/// one from before the cut. What came after it is not "removed there".
#[test]
fn an_older_version_from_before_the_cut_removes_nothing() {
    let path = file("older", "base");
    let old = fs::read(&path).unwrap();
    let mut ours = Window::open(&path);
    ours.document.add_note(0..4, "keep me".into(), 1);
    ours.save().unwrap();
    let shallow = {
        let doc = &ours.store.doc;
        let at = doc.oplog_frontiers();
        doc.export(ExportMode::ShallowSnapshot(std::borrow::Cow::Borrowed(&at))).unwrap()
    };
    fs::write(&path, shallow).unwrap();
    let mut ours = Window::open(&path);
    ours.document.toggle_format(0..4, InlineAttr::Strong);
    fs::write(&path, &old).unwrap();
    assert!(ours.save().is_err());
    if let Joined::Merged(merged) = ours.join() {
        ours.document.adopt(*merged);
    }
    assert_eq!(ours.document.notes().notes().len(), 1);
    assert_eq!(marked(&ours, InlineAttr::Strong), ["base"]);
}

#[test]
fn versions_kept_apart_are_both_untouched() {
    let path = file("apart", "ours");
    let mut ours = Window::open(&path);
    fs::remove_file(&path).unwrap();
    let (theirs, _) = Store::open(&path).unwrap();
    theirs.seed("another essay");
    theirs.save().unwrap();
    let bytes = fs::read(&path).unwrap();
    ours.write("", " and more");
    assert!(ours.save().is_err());
    assert!(matches!(ours.join(), Joined::Apart(_)));
    assert!(ours.save().is_err(), "a refused merge gives no permission");
    let dir = path.parent().unwrap();
    let beside = ours.store.continue_beside(dir, "separate copy", |_| true).unwrap();
    ours.save().unwrap();
    assert_eq!(beside.file_name().unwrap(), "essay (separate copy).strop");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    agrees(&beside, &ours);
    fs::remove_file(beside).unwrap();
}

/// One side dissolves the Scraps while the other writes in them. Joined to
/// the line above, the private words would be in the piece, and exported.
#[test]
fn a_private_word_never_joins_the_piece() {
    let (_, mut ours, mut theirs) = two("private", "A\n\nsecret", |w| {
        w.document.set_scrap_line(Some(1));
    });
    theirs.write("secret", "secretX");
    theirs.save().unwrap();
    ours.write("\n\nsecret", "");
    ours.document.set_scrap_line(None);
    assert!(ours.save().is_err());
    match ours.join() {
        Joined::Apart(why) => assert!(why.contains("Scraps"), "{why}"),
        Joined::Merged(merged) => {
            ours.document.adopt(*merged);
            assert!(!ours.document.manuscript_slice().0.contains('X'), "{:?}", ours.text());
        }
        _ => panic!(),
    }
}

/// Unreadable is not empty: taken for a deletion, it would delete here too.
#[test]
fn notes_that_do_not_read_are_not_notes_deleted() {
    let (_, mut ours, mut theirs) = two("bad-notes", "base words", |w| {
        w.document.add_note(0..4, "keep me".into(), 1);
    });
    theirs.write("", " theirs");
    theirs.save().unwrap();
    theirs.store.doc.get_map(ANNOTATIONS_CONTAINER).insert("list", "{torn").unwrap();
    theirs.store.save().unwrap();
    ours.write("base", "our base");
    assert!(ours.save().is_err());
    assert!(matches!(ours.join(), Joined::Apart(_)));
    assert_eq!(ours.document.notes().notes().len(), 1);
}

/// The same remark, made in the same second, in two places.
#[test]
fn twin_notes_in_two_places_are_two_notes() {
    let (_, mut ours, mut theirs) = two("twins", "first and second", |_| {});
    theirs.document.add_note(10..16, "why?".into(), 7);
    theirs.save().unwrap();
    ours.document.add_note(0..5, "why?".into(), 7);
    ours.save_merging();
    let mut at: Vec<_> =
        ours.document.notes().notes().iter().map(|n| n.range.clone()).collect();
    at.sort_by_key(|r| r.start);
    assert_eq!(at, [0..5, 10..16]);
}

/// This window merged and put both ends in reading order. The other one has
/// not heard of it yet and goes on with its own words: taking some back,
/// carrying on, marking them. All of that is about the very words that
/// stand in the merged text, not about copies of them.
#[test]
fn the_other_window_goes_on_with_words_that_were_reordered() {
    for round in 0..12 { // Loro orders by peer id, which is random
        for (new, carries_on) in [("", "Start\nNext"), (" end and more", "Start end and more\nNext")] {
            let (path, mut ours, mut theirs) = two("goes-on", "Start", |_| {});
            theirs.write("", " end");
            theirs.save().unwrap();
            ours.write("", "\nNext");
            ours.save_merging();
            assert_eq!(ours.text(), "Start end\nNext");
            theirs.write(" end", new);
            theirs.save_merging();
            assert_eq!(theirs.text(), carries_on, "round {round}");
            ours.save_merging();
            assert_eq!(ours.text(), carries_on, "round {round}");
            agrees(&path, &ours);
        }
        let (path, mut ours, mut theirs) = two("goes-on", "Start", |_| {});
        theirs.write("", " end");
        theirs.save().unwrap();
        ours.write("", "\nNext");
        ours.save_merging();
        bold(&mut theirs, "end");
        theirs.save_merging();
        assert_eq!(theirs.text(), "Start end\nNext");
        assert_eq!(marked(&theirs, InlineAttr::Strong), ["end"], "round {round}");
        agrees(&path, &theirs);
    }
}

/// The other side rewrote a note: History shows the new words from the
/// merge on, whichever timeline carries on.
#[test]
fn a_note_rewritten_elsewhere_is_rewritten_in_history() {
    let (_, mut ours, mut theirs) = two("note-edit", "base words", |w| {
        w.document.add_note(0..4, "first".into(), 1);
    });
    let id = theirs.document.notes().notes()[0].id;
    theirs.document.set_note_body(id, "second".into());
    theirs.save().unwrap();
    ours.write("", ", and a good deal more here");
    ours.save_merging();
    assert_eq!(ours.document.notes().get(id).unwrap().body, "second");
    let last = ours.document.journal().events.iter().rev().find_map(|e| match e {
        JournalEvent::CardRaised { id: of, body, .. } | JournalEvent::CardEdited { id: of, body, .. }
            if *of == id => Some(body.clone()),
        _ => None,
    });
    assert_eq!(last.as_deref(), Some("second"));
}

/// A list that is there but is no list is damage, not a deletion.
#[test]
fn a_list_of_the_wrong_kind_deletes_nothing() {
    let (path, mut ours, mut theirs) = two("not-a-list", "base words", |w| {
        w.document.add_note(0..4, "keep me".into(), 1);
    });
    theirs.write("", " theirs");
    theirs.save().unwrap();
    let good = theirs.store.doc.export(ExportMode::Snapshot).unwrap();
    ours.write("base", "our base");
    for (map, key) in [(ANNOTATIONS_CONTAINER, "list"), (GRAVEYARD_CONTAINER, "list"),
        (BLOCKS_CONTAINER, "spans"), (BLOCKS_CONTAINER, "kinds")]
    {
        let doc = LoroDoc::new();
        doc.import(&good).unwrap();
        doc.get_map(map).insert(key, 7).unwrap();
        doc.commit();
        fs::write(&path, doc.export(ExportMode::Snapshot).unwrap()).unwrap();
        assert!(ours.save().is_err());
        assert!(matches!(ours.join(), Joined::Apart(_)), "{map} {key}");
    }
}

/// The same words at the same instant, but one of them bold: two versions.
#[test]
fn versions_that_differ_in_formatting_are_both_kept() {
    let (_, mut ours, mut theirs) = two("bold-version", "base words", |_| {});
    let state = |bold: bool| {
        let mut spans = SpanSet::default();
        if bold { spans.add(0..4, InlineAttr::Strong); }
        CheckpointState { text: "base words".into(), spans, blocks: BlockMap::new(1) }
    };
    theirs.store.add_checkpoint_at("Draft", 5_000, state(true));
    theirs.write("", " theirs");
    theirs.save().unwrap();
    ours.store.add_checkpoint_at("Draft", 5_000, state(false));
    ours.write("base", "our base");
    ours.save_merging();
    let drafts = ours.store.checkpoints().iter().filter(|c| c.name == "Draft").count();
    assert_eq!(drafts, 2);
}

/// Whatever two people do to one document, a word that one of them wrote,
/// and kept, is in the result, once; and one that was taken out by either
/// stays out.
#[test]
fn no_word_is_ever_lost() {
    // xorshift: reproducible, and no dependency.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut roll = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below.max(1) as u64) as usize
    };
    let mut merges = 0;
    for _ in 0..60 {
        let (path, mut ours, mut theirs) = two(
            "random", "Один two 🎈\nthree\u{2028}four\nfive\n\nsix seven", |w| bold(w, "two"));
        let mut word = 0;
        let mut alive: HashSet<String> = HashSet::new();
        let mut dead: HashSet<String> = HashSet::new();
        let mut seen: [Vec<String>; 2] = Default::default(); // by each window
        for _ in 0..3 {
            for (side, window) in [("o", &mut ours), ("t", &mut theirs)] {
                let mut written = Vec::new();
                for _ in 0..1 + roll(6) {
                    let len = window.document.rope().len_chars();
                    let from = roll(len + 1);
                    let to = (from + [0, 0, 1, 9][roll(4)]).min(len);
                    let range = window.document.char_to_byte(from)..window.document.char_to_byte(to);
                    word += 1;
                    // One char each: nothing typed later can land inside it.
                    let new = char::from_u32(0x4E00 + word).unwrap().to_string();
                    let sep = ["", " ", "\n", "\u{2028}"][roll(4)];
                    window.document.edit_bytes(range, &format!("{new}{sep}"));
                    written.push(new);
                    let lines = window.document.blocks().len();
                    window.document.set_block_kind(roll(lines),
                        [BlockKind::Blockquote, BlockKind::Heading(2), BlockKind::Paragraph][roll(3)].clone());
                    let len = window.document.rope().len_chars();
                    if len > 1 {
                        window.document.toggle_format(0..len / 2, InlineAttr::Emphasis);
                    }
                }
                let before = window.text();
                let (kept, cut): (Vec<_>, Vec<_>) =
                    seen[usize::from(side == "t")].iter().cloned().chain(written.iter().cloned())
                        .partition(|w| before.contains(w.as_str()));
                alive.extend(kept);
                dead.extend(cut);
                window.save_merging();
                let after = window.text();
                for old in &dead {
                    assert!(!after.contains(old.as_str()), "{old} is back: {before:?} -> {after:?}");
                }
                for one in &alive {
                    let times = usize::from(!dead.contains(one));
                    assert_eq!(after.matches(one.as_str()).count(), times, "{one} in {after:?}");
                }
                seen[usize::from(side == "t")] =
                    alive.iter().filter(|w| after.contains(w.as_str())).cloned().collect();
                for new in written.iter().filter(|w| before.contains(w.as_str())) {
                    assert!(after.contains(new.as_str()), "{new} of {before:?} not in {after:?}");
                }
                assert_eq!(window.document.blocks().len(), window.document.rope().len_lines());
                merges += usize::from(before != after);
                agrees(&path, window);
            }
        }
    }
    assert!(merges > 100, "the forks barely differed: {merges}");
}

/// A day apart on a novel must not freeze the window.
#[test]
fn a_long_document_merges_in_good_time() {
    let text = "Lorem ipsum dolor sit amet, consectetur.\n".repeat(12_000);
    let (_, mut ours, mut theirs) = two("long", &text, |_| {});
    for i in 0..2_000 {
        theirs.document.edit_bytes(i * 200..i * 200, "x");
        ours.document.edit_bytes(i * 220..i * 220, "y");
    }
    theirs.save().unwrap();
    assert!(ours.save().is_err());
    let start = std::time::Instant::now();
    let Joined::Merged(merged) = ours.join() else { panic!() };
    ours.document.adopt(*merged);
    let took = start.elapsed();
    eprintln!("merged {} chars in {took:?}", ours.document.rope().len_chars());
    assert!(took.as_secs() < 5, "{took:?}");
}
