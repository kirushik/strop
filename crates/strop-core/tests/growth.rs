//! What a writing session costs the file. Everything a save puts in the
//! document stays in its history, so a value rewritten whole on every save
//! grows the file by itself: undo did, at 8.8 MB for this essay.

use strop_core::document::{BlockKind, BlockMap, Document, InlineAttr, SpanSet};
use strop_core::Store;

#[test]
fn a_long_session_costs_about_what_was_typed() {
    let home = std::env::temp_dir().join(format!("strop-growth-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let path = home.join("essay.strop");
    let _ = std::fs::remove_file(&path);
    let paragraph =
        "The tide came in over the flats while nobody at the inn was looking at it. ".repeat(3);
    let text = vec![paragraph.as_str(); 90].join("\n");
    let mut blocks = BlockMap::new(90);
    for b in (0..90).step_by(9) {
        blocks.set_kind(b, BlockKind::Heading(2));
    }
    let (mut store, _) = Store::open(&path).unwrap();
    store.keep_undo_in(home.join("undo"));
    store.seed(&text);
    let mut doc = Document::new(&text, SpanSet::default(), blocks);
    for n in 0..40 {
        doc.toggle_format(n * 300..n * 300 + 12, InlineAttr::Strong);
        if n % 3 == 0 {
            doc.add_note(n * 300..n * 300 + 20, "Does this earn its place here?".into(), 1);
        }
    }
    for n in 0..20 {
        doc.cut_to_graveyard(n * 700..n * 700 + 220, "quote".into(), 1, false);
    }
    let mut at = 100;
    let mut first = 0;
    const SAVES: u64 = 200;
    for save in 0..SAVES {
        for word in ["and ", "so ", "the ", "evening ", "went. "] {
            for c in word.chars() {
                doc.edit_bytes_coalescing(at..at, &c.to_string());
                at += 1;
            }
        }
        store.apply(&doc.take_ops());
        doc.journal_mut().settle();
        store
            .save_with_state(doc.spans(), doc.blocks(), &doc.export_history(50), doc.notes(),
                doc.journal(), doc.graveyard(), doc.provenance())
            .unwrap();
        if save == 0 {
            first = std::fs::metadata(&path).unwrap().len();
        }
    }
    let per_save = (std::fs::metadata(&path).unwrap().len() - first) / SAVES;
    let _ = std::fs::remove_dir_all(&home);
    // Notes, graveyard and formatting are still rewritten whole when they
    // move: 0.8 KB a save with Loro 1.17, 2.1 KB with 1.21. Since then a
    // string of 4096 bytes or more in a map opens a history block of its
    // own, and blocks are compressed one by one, so its next version no
    // longer packs against the last. Undo in the document cost 44 KB.
    assert!(per_save < 3 * 1024, "each autosave added {per_save} bytes");
}
