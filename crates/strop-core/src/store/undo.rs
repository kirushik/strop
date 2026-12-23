//! Where undo waits between sessions: beside the machine's other local
//! state, not in the document.
//!
//! It used to live in the `.strop` file, as one JSON value replaced on every
//! save. A CRDT keeps every value it ever held, so each autosave added the
//! whole stack again: two hundred saves of a 21 KB essay made an 8.8 MB
//! file. Past `COMPACT_MIN_BYTES` that history is cut away at open, and with
//! it the shared past that lets two versions of a document merge.
//!
//! An undo stack fits exactly one text, so a file here is named for the
//! exact version of the document it was saved with. A renamed or copied
//! document still finds it. A document edited elsewhere does not, and opens
//! with an empty stack, which is the honest answer.

use std::time::Duration;

use super::*;

const SUFFIX: &str = ".undo.json";
/// Stacks nobody came back for. Old ones go first when the shelf is full.
const KEEP_BYTES: u64 = 64 * 1024 * 1024;
const KEEP_FOR: Duration = Duration::from_secs(180 * 24 * 60 * 60);

/// The undo stack of one save, on its way to disk.
pub(super) struct UndoSave {
    shelf: Arc<UndoShelf>,
    file: PathBuf,
    history: History,
}

pub(super) struct UndoShelf {
    dir: PathBuf,
    /// What this session wrote last: superseded by its next save.
    last: Mutex<Option<PathBuf>>,
}

impl UndoShelf {
    /// A copy is this same version, and will look for the same stack: the
    /// original's next save may not take it away.
    pub(super) fn keep_for_a_copy(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// One name per version of one document: Loro's (peer, counter) heads are
/// unique to it, whatever the file is called.
fn file_name(at: &Frontiers) -> String {
    let mut heads: Vec<(u64, i32)> = at.iter().map(|id| (id.peer, id.counter)).collect();
    heads.sort_unstable();
    let name = blake3::hash(format!("{heads:?}").as_bytes()).to_hex();
    format!("{}{SUFFIX}", &name[..32])
}

impl UndoSave {
    /// After the document itself is safely down. Losing a stack is an
    /// inconvenience and never a reason to call a save failed.
    pub(super) fn write(self) {
        if let Err(e) = self.try_write() {
            eprintln!("strop: undo will not outlive this session: {e}");
        }
    }

    fn try_write(self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.shelf.dir)?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(&self.shelf.dir)?;
        let json = serde_json::to_vec(&self.history).map_err(io::Error::other)?;
        let half = self.file.with_extension("tmp");
        let mut options = fs::File::options();
        options.write(true).create(true).truncate(true);
        // Undo holds words the writer took out: nobody else's to read.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&half)?;
        file.write_all(&json)?;
        drop(file);
        fs::rename(&half, &self.file)?;
        let last = self.shelf.last.lock().unwrap_or_else(|e| e.into_inner())
            .replace(self.file.clone());
        match last {
            Some(last) if last != self.file => {
                let _ = fs::remove_file(last);
            }
            Some(_) => {}
            // Once a session is often enough.
            None => tidy(&self.shelf.dir, &self.file),
        }
        Ok(())
    }
}

fn tidy(dir: &Path, newest: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut stacks: Vec<(Duration, u64, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(SUFFIX) && e.path() != newest)
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?.elapsed().unwrap_or_default(), meta.len(), e.path()))
        })
        .collect();
    stacks.sort_unstable();
    let mut total = 0;
    for (age, len, path) in stacks {
        total += len;
        if age > KEEP_FOR || total > KEEP_BYTES {
            let _ = fs::remove_file(path);
        }
    }
}

impl Store {
    /// Keep undo in `dir` from now on, and return the stack left there for
    /// the document exactly as it was opened. Without a shelf, undo ends
    /// with the session.
    pub fn keep_undo_in(&mut self, dir: impl Into<PathBuf>) -> Option<History> {
        let dir = dir.into();
        let left = fs::read(dir.join(file_name(&self.saved_frontiers.borrow())))
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok());
        self.undo = Some(Arc::new(UndoShelf { dir, last: Mutex::default() }));
        left
    }

    /// Called with the document at the version being saved.
    pub(super) fn prepare_undo(&self, history: &History) -> Option<UndoSave> {
        let shelf = self.undo.clone()?;
        let file = shelf.dir.join(file_name(&self.saved_frontiers.borrow()));
        Some(UndoSave { shelf, file, history: history.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("strop-undo-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open(path: &Path, shelf: &Path) -> (Store, Document, Option<History>) {
        let (mut store, loaded) = Store::open(path).unwrap();
        let shelved = store.keep_undo_in(shelf);
        let (doc, embedded) = match loaded {
            Some(l) => (Document::new(&l.text, l.spans, l.blocks), l.history),
            None => (Document::default(), None),
        };
        (store, doc, embedded.or(shelved))
    }

    fn save(store: &Store, doc: &mut Document) {
        store.apply(&doc.take_ops());
        store
            .save_with_state(doc.spans(), doc.blocks(), &doc.export_history(50), doc.notes(),
                &Journal::default(), doc.graveyard(), doc.provenance())
            .unwrap();
    }

    fn undone(mut doc: Document, history: Option<History>) -> String {
        doc.import_history(history.expect("a stack was waiting"));
        doc.undo().expect("and it fits");
        doc.text()
    }

    #[test]
    fn undo_survives_a_reopen_a_rename_and_a_copy() {
        let home = home("rename");
        let (one, two, three) =
            (home.join("one.strop"), home.join("two.strop"), home.join("three.strop"));
        let shelf = home.join("undo");
        let (store, mut doc, _) = open(&one, &shelf);
        doc.edit_bytes(0..0, "first");
        doc.edit_bytes(5..5, " second");
        save(&store, &mut doc);
        fs::copy(&one, &two).unwrap();
        fs::rename(&one, &three).unwrap();
        for path in [two, three] {
            let (_, doc, history) = open(&path, &shelf);
            assert_eq!(undone(doc, history), "first");
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_copy_keeps_its_undo_while_the_original_goes_on() {
        let home = home("copy");
        let (one, two, shelf) = (home.join("one.strop"), home.join("two.strop"), home.join("undo"));
        let (store, mut doc, _) = open(&one, &shelf);
        doc.edit_bytes(0..0, "first");
        doc.edit_bytes(5..5, " second");
        save(&store, &mut doc);
        store.save_copy_to(&two).unwrap();
        for _ in 0..2 {
            doc.edit_bytes(0..0, "> ");
            save(&store, &mut doc);
        }
        let (_, copy, history) = open(&two, &shelf);
        assert_eq!(undone(copy, history), "first");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_document_edited_elsewhere_is_not_offered_a_stack_that_does_not_fit() {
        let home = home("elsewhere");
        let (path, shelf) = (home.join("a.strop"), home.join("undo"));
        let (store, mut doc, _) = open(&path, &shelf);
        doc.edit_bytes(0..0, "mine");
        save(&store, &mut doc);
        let (elsewhere, mut doc, _) = open(&path, &home.join("another machine"));
        doc.edit_bytes(4..4, " and yours");
        save(&elsewhere, &mut doc);
        assert!(open(&path, &shelf).2.is_none());
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_session_leaves_one_stack_however_often_it_saves() {
        let home = home("one-stack");
        let (path, shelf) = (home.join("a.strop"), home.join("undo"));
        let (store, mut doc, _) = open(&path, &shelf);
        for _ in 0..5 {
            doc.edit_bytes(0..0, "x");
            save(&store, &mut doc);
        }
        let stacks: Vec<_> = fs::read_dir(&shelf).unwrap().flatten().collect();
        assert_eq!(stacks.len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = stacks[0].metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "undo holds deleted words: {mode:o}");
        }
        let _ = fs::remove_dir_all(home);
    }

    /// Released builds keep the stack in the document. It is honoured once,
    /// and the next save takes it out.
    #[test]
    fn an_older_strops_stack_moves_out_of_the_document() {
        let home = home("older");
        let (path, shelf) = (home.join("a.strop"), home.join("undo"));
        let (store, mut doc, _) = open(&path, &shelf);
        doc.edit_bytes(0..0, "first");
        doc.edit_bytes(5..5, " second");
        let json = serde_json::to_string(&doc.export_history(50)).unwrap();
        store.doc.get_map(SESSION_CONTAINER).insert("history", json).unwrap();
        store.apply(&doc.take_ops());
        store.save().unwrap();

        let (store, mut doc, history) = open(&path, &shelf);
        doc.import_history(history.expect("the document carried it"));
        doc.edit_bytes(0..0, "> ");
        save(&store, &mut doc);
        assert!(store.doc.get_map(SESSION_CONTAINER).get("history").is_none());
        let (_, mut doc, history) = open(&path, &shelf);
        doc.import_history(history.expect("and now the shelf does"));
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(doc.text(), "first");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_shelf_that_cannot_be_written_never_fails_a_save() {
        let home = home("no-shelf");
        let (path, shelf) = (home.join("a.strop"), home.join("undo"));
        fs::write(&shelf, b"a file in the way").unwrap();
        let (store, mut doc, _) = open(&path, &shelf);
        doc.edit_bytes(0..0, "words");
        save(&store, &mut doc);
        assert_eq!(open(&path, &shelf).1.text(), "words");
        let _ = fs::remove_dir_all(home);
    }
}
