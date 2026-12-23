//! The document as a file: new, open, rename, move, copy, export.

use super::*;

/// Why a rename did not happen.
#[derive(Debug)]
pub(super) enum RenameRefused {
    /// The writer can fix it by choosing another name.
    Taken(&'static str),
    Failed(std::io::Error),
}

/// What the writer picked in a file dialog. `None` when they thought better
/// of it, and when there was no dialog (no portal, say), which is news.
fn chosen<T, E: std::fmt::Display, C>(
    answer: Result<Result<Option<T>, E>, C>,
    what: &'static str,
    editor: &gpui::WeakEntity<Editor>,
    cx: &mut gpui::AsyncApp,
) -> Option<T> {
    match answer {
        Ok(Ok(choice)) => choice,
        Ok(Err(e)) => {
            editor
                .update(cx, |editor, cx| {
                    editor.file_failed(what, &e);
                    cx.notify();
                })
                .ok();
            None
        }
        Err(_) => None,
    }
}

impl Editor {
    /// Export next to the .strop file (doc.strop -> doc.md). That name is
    /// very often the file the document was imported from, so only our own
    /// last export is replaced in place; for anything else the writer is
    /// asked, and the platform's dialog does the "replace?" question.
    pub(super) fn export_markdown(&mut self, _: &ExportMarkdown, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        let Some(store) = &self.store else {
            eprintln!("strop: no document file to export next to");
            return;
        };
        let path = store.path().with_extension("md");
        let export = MarkdownExport::prepare(&self.doc, store);
        // A new name inside a portal mount never reaches the host (files.rs
        // law): there the dialog is the only way out.
        if !crate::files::is_portal_path(&path) {
            let mut disk = match self.last_export.take() {
                Some((last, disk)) if last == path => disk,
                _ => DiskCopy::default(),
            };
            match export.write_to(&path, &mut disk) {
                Err(e) if is_changed_on_disk(&e) => {}
                result => {
                    self.finish_export(path, disk, result);
                    cx.notify();
                    return;
                }
            }
        }
        let dir = crate::files::host_parent_or_documents(store.path());
        let suggested = path.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        let rx = cx.prompt_for_new_path(&dir, suggested.as_deref());
        cx.spawn(async move |this, cx| {
            let Some(path) = chosen(rx.await, "Not exported", &this, cx) else { return };
            let path = crate::files::resolve_portal_path_async(path).await;
            this.update(cx, |editor: &mut Editor, cx| {
                // What was typed while the dialog was up goes too.
                let Some(store) = &editor.store else { return };
                let export = MarkdownExport::prepare(&editor.doc, store);
                // Named in a dialog that asks before replacing: what stands
                // there now is what the writer agreed to replace.
                let (disk, result) = match DiskCopy::current(&path) {
                    Ok(mut disk) => {
                        let result = export.write_to(&path, &mut disk);
                        (disk, result)
                    }
                    Err(e) => (DiskCopy::default(), Err(e)),
                };
                editor.finish_export(path, disk, result);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_export(
        &mut self,
        path: std::path::PathBuf,
        disk: DiskCopy,
        result: std::io::Result<()>,
    ) {
        match result {
            Ok(()) => {
                eprintln!("strop: exported {}", path.display());
                self.last_export = Some((path, disk));
                self.file_made();
                // A ship-shaped moment — the strip marks it.
                self.doc
                    .journal_mut()
                    .record_event(strop_core::journal::JournalEvent::Export {
                        t: strop_core::journal::now_ms(),
                    });
                self.mark_dirty();
            }
            Err(e) => self.file_failed("Not exported", &e),
        }
    }

    /// Something the writer asked for did not happen. Said in the window:
    /// nobody who opened it from a dock ever sees stderr.
    pub(super) fn file_failed(&mut self, what: &'static str, why: &dyn std::fmt::Display) {
        eprintln!("strop: {what}: {why}");
        self.saving.file_news = Some(FileNews::Failed(what, why.to_string()));
    }

    /// It worked, so an earlier failure is old news.
    pub(super) fn file_made(&mut self) {
        if matches!(self.saving.file_news, Some(FileNews::Failed(..))) {
            self.saving.file_news = None;
        }
    }

    /// One document, one window, one process: opening spawns a sibling
    /// instance (in-place document switching is backlogged).
    pub(super) fn open_file(&mut self, _: &OpenFile, _: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = chosen(rx.await, "Not opened", &this, cx).unwrap_or_default();
            let Some(path) = paths.first() else { return };
            let path = crate::files::resolve_portal_path_async(path.clone()).await;
            let opened = std::env::current_exe()
                .and_then(|exe| std::process::Command::new(exe).arg(&path).spawn());
            this.update(cx, |editor, cx| {
                match opened {
                    Ok(_) => editor.file_made(),
                    Err(e) => editor.file_failed("Not opened", &e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn save_copy_to(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        // What was typed while the dialog was up goes too, words and marks.
        // A document that cannot be saved needs its copy all the more.
        let _ = self.save_now();
        let Some(store) = &self.store else { return Ok(()) };
        // An import nobody has touched is not in the store yet, and a copy
        // of it is no reason to put the original on disk.
        let Some(birth) = &self.saving.pending_birth else {
            return store.save_copy_to(path);
        };
        let (unborn, None) = Store::open(store.path())? else {
            return Err(std::io::Error::other("a file has appeared under this document's name"));
        };
        unborn.seed(&birth.0);
        unborn.seal_session_with("Started", false, birth.clone());
        drop(unborn.prepare_save_with_state(
            self.doc.spans(),
            self.doc.blocks(),
            &self.doc.export_history(0),
            self.doc.notes(),
            self.doc.journal(),
            self.doc.graveyard(),
            self.doc.provenance(),
        )?);
        unborn.save_copy_to(path)
    }

    /// Save a copy: .md exports markdown, anything else a full .strop
    /// snapshot (history included). The open document keeps its own path —
    /// continuous save never re-targets.
    pub(super) fn save_copy_as(&mut self, _: &SaveCopyAs, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        let _ = self.save_now();
        let Some(store) = &self.store else {
            eprintln!("strop: no document to copy");
            return;
        };
        // Seed the dialog with the HOST directory: seeding a portal FUSE
        // dir invites the picker to mint a foreign name inside the doc
        // mount — the invisible-temp trap (files.rs law).
        let dir = crate::files::host_parent_or_documents(store.path());
        let suggested = format!(
            "{} copy.strop",
            store.path().file_stem().and_then(|s| s.to_str()).unwrap_or("document")
        );
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Some(path) = chosen(rx.await, "Copy not saved", &this, cx) else { return };
            let path = crate::files::resolve_portal_path_async(path).await;
            this.update(cx, |editor: &mut Editor, cx| {
                let copied = if path.extension().is_some_and(|e| e == "md") {
                    // What was typed while the dialog was up goes too.
                    let Some(store) = &editor.store else { return };
                    let markdown = MarkdownExport::prepare(&editor.doc, store);
                    DiskCopy::current(&path)
                        .and_then(|mut disk| markdown.write_to(&path, &mut disk))
                } else {
                    editor.save_copy_to(&path)
                };
                match copied {
                    Ok(()) => editor.file_made(),
                    Err(e) => editor.file_failed("Copy not saved", &e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// One window per document, one process per window: simple, and two
    /// windows can never fight over the same CRDT file.
    pub(super) fn new_document(&mut self, _: &NewDocument, _: &mut Window, _: &mut Context<Self>) {
        crate::files::new_window_blank();
    }

    pub(super) fn reveal_in_files(&mut self, _: &RevealInFiles, _: &mut Window, _: &mut Context<Self>) {
        if let Some(store) = &self.store {
            crate::files::reveal(store.path());
        }
    }

    pub(super) fn copy_document_path(&mut self, _: &CopyDocumentPath, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(store) = &self.store {
            cx.write_to_clipboard(ClipboardItem::new_string(
                store.path().display().to_string(),
            ));
        }
    }

    /// F2 or clicking the titlebar name: rename the document in place —
    /// the file on disk is renamed too (visible-from-birth contract).
    pub(super) fn rename_document(&mut self, _: &RenameDocument, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = &self.store else { return };
        if self.doc_rename_input.is_some() {
            return;
        }
        let stem = store
            .path()
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let input = cx.new(|cx| TextField::single(cx, stem));
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &input,
            window,
            |editor, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Commit(title) => editor.finish_rename(title.clone(), window, cx),
                TextFieldEvent::Cancel => {
                    editor.doc_rename_input = None;
                    editor.doc_rename_error = None;
                    window.focus(&editor.focus_handle, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        // Click-away commits the rename (the title is a real edit, like the
        // note composer's body — losing focus should save it, not drop it). Via
        // the SHARED blur grace (finding 6 / LAW 2): a bare focus-out — the
        // transient blur a keyboard-layout switch fires — must not commit
        // mid-rename; only a real departure does. The Commit it emits routes
        // through the subscription above (finish_rename), which no-ops if the
        // field already closed.
        self.commit_field_on_blur(&input, window, cx, |e| e.doc_rename_input.clone());
        let input_focus = input.read(cx).focus_handle.clone();
        window.focus(&input_focus, cx);
        self.doc_rename_input = Some(input);
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, title: String, window: &mut Window, cx: &mut Context<Self>) {
        self.doc_rename_error = None;
        let Some(stem) = crate::files::stem_from_title(&title) else {
            self.doc_rename_input = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        };
        // Pending snapshots capture their destination; drain before moving so
        // a delayed write cannot recreate the old path after the rename.
        if let Err(e) = self.flush_saves() {
            self.file_failed("Not renamed", &e);
            self.doc_rename_input = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        }
        if let Some(store) = &self.store {
            let old = store.path().to_owned();
            // Mint the new name in the HOST directory, never inside the
            // portal mount — a foreign filename in a doc mount becomes an
            // invisible `.xdp-*` temp on the host (files.rs law).
            let new_path = crate::files::host_parent_or_documents(&old)
                .join(format!("{stem}.strop"));
            match self.move_document(new_path.clone()) {
                Ok(()) => {
                    crate::files::replace_recent(&old, &new_path);
                    crate::files::add_platform_recent(&new_path, cx);
                    window.set_window_title(&format!("{stem} — Strop"));
                    self.doc_rename_input = None;
                    window.focus(&self.focus_handle, cx);
                }
                Err(RenameRefused::Taken(why)) => {
                    self.doc_rename_error = Some(why);
                    if let Some(input) = &self.doc_rename_input {
                        let focus = input.read(cx).focus_handle.clone();
                        window.focus(&focus, cx);
                    }
                }
                Err(RenameRefused::Failed(e)) => {
                    self.file_failed("Not renamed", &e);
                    self.doc_rename_input = None;
                    window.focus(&self.focus_handle, cx);
                }
            }
        }
        cx.notify();
    }

    /// Rename the file, and move our claim on the document with it. The new
    /// name is claimed BEFORE the file gets there: a claim left behind on
    /// the old name lets the next launch open a second writer.
    pub(super) fn move_document(&mut self, new_path: std::path::PathBuf) -> Result<(), RenameRefused> {
        use crate::single_instance::{Claim, claim, socket_path};
        let Some(store) = &mut self.store else { return Ok(()) };
        let moving = !new_path.exists() && socket_path(store.path()) != socket_path(&new_path);
        let mut claimed = None;
        if self.instance.is_some() && moving {
            match claim(&new_path) {
                Ok(Claim::Primary(guard)) => claimed = Some(guard),
                Ok(Claim::AlreadyOpen) => {
                    return Err(RenameRefused::Taken("another window has this name"));
                }
                // Same as at launch: a claim we cannot make is no reason to
                // refuse the writer their own file.
                Err(e) => eprintln!("strop: single-instance check failed: {e}"),
            }
        }
        let mut renamed = store.rename_file(new_path.clone());
        // Someone else wrote to the file: one document first, then its name.
        if renamed.as_ref().is_err_and(strop_core::disk::is_changed_on_disk) {
            self.saving.file_changed = true;
            self.merge_changed_file(true);
            self.flush_saves().map_err(RenameRefused::Failed)?;
            let Some(store) = &mut self.store else { return Ok(()) };
            renamed = store.rename_file(new_path);
        }
        renamed.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                RenameRefused::Taken("another file has this name")
            }
            _ => RenameRefused::Failed(e),
        })?;
        self.file_made();
        if claimed.is_some() {
            self.instance = claimed;
        }
        // The old file was already gone, so the rename moved nothing and the
        // words exist only here: write them under the new name promptly.
        if self.saving.pending_birth.is_none()
            && self.store.as_ref().is_some_and(|s| s.needs_save(self.doc.journal()))
        {
            self.mark_dirty();
        }
        Ok(())
    }

    pub(super) fn open_welcome(&mut self, _: &OpenWelcome, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        crate::files::open_welcome_window();
    }
}
