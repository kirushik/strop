//! From dirty to durable: the store, the save queue, a file changed by
//! someone else, and a quit that waits for the last write.

use super::*;

/// How long a changed file may be unreadable before it counts as something
/// else entirely: time enough for a program that writes in place to finish.
const HALF_WRITTEN: Duration = Duration::from_secs(10);

/// How far the document is from being safe on disk, and what stands between.
pub(super) struct Saving {
    /// Lazy birth (a .md opened without a sibling .strop): the imported
    /// state, held here instead of seeded into the store, so glancing at a
    /// Markdown file creates NOTHING on disk. The first persistent mutation
    /// takes it (`materialize_store`), seeds the store and seals "Started"
    /// with this state — the journal-era birth checkpoint. While this is
    /// `Some`, `save_now` refuses to touch the filesystem.
    pub(super) pending_birth: Option<(String, SpanSet, BlockMap)>,
    pub(super) dirty: bool,
    /// Loro export stays on this thread; only immutable bytes cross into the
    /// ordered filesystem worker.
    pub(super) worker: Option<SaveWorker>,
    pub(super) revision: SaveRevision,
    pub(super) latest: LatestSave<PendingSave>,
    /// A failed autosave stays dirty but backs off instead of synchronously
    /// reserializing the document every one-second heartbeat.
    pub(super) retry_at: Option<Instant>,
    pub(super) retry_delay: Duration,
    /// Visible durability warning; stderr is often invisible for a desktop
    /// launch and must never be the only sign that edits are not landing.
    pub(super) error: Option<String>,
    /// A close request is a small state machine, not an irrevocable event:
    /// the window remains alive until the newest generation reaches disk.
    pub(super) quit_guard: QuitGuard,
    /// The "Saving before closing" veil earns its pixels only when the
    /// final save is still pending after `QUIT_VEIL_DELAY` — most closes
    /// finish first and never flash a frame of chrome. Armed by a timer,
    /// never by `request_quit` itself.
    pub(super) quit_veil: bool,
    /// Someone else's bytes stand in our file (`ChangedOnDisk`): the next
    /// quiet moment merges them (`merge_changed_file`).
    pub(super) file_changed: bool,
    /// That file has not read as a document since then.
    pub(super) unreadable_since: Option<Instant>,
    pub(super) file_news: Option<FileNews>,
    /// This window has nothing more to say to its file: the quit that
    /// follows must neither write it nor salvage a copy.
    pub(super) file_released: bool,
}

impl Saving {
    pub(super) fn new() -> Self {
        Self {
            pending_birth: None,
            dirty: false,
            worker: None,
            revision: SaveRevision(0),
            latest: LatestSave::default(),
            retry_at: None,
            retry_delay: Duration::from_secs(1),
            error: None,
            quit_guard: QuitGuard::Idle,
            quit_veil: false,
            file_changed: false,
            unreadable_since: None,
            file_news: None,
            file_released: false,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct SaveRevision(pub(super) u64);

pub(super) struct PendingSave {
    pub(super) generation: SaveGeneration,
    pub(super) revision: SaveRevision,
}

pub(super) struct LatestSave<T> {
    pub(super) pending: Option<T>,
}

impl<T> Default for LatestSave<T> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<T> LatestSave<T> {
    pub(super) fn queued(&mut self, pending: T) {
        self.pending = Some(pending);
    }

    pub(super) fn preparation_failed(&mut self) {
        // A completion for an older snapshot must not be allowed to clear the
        // newest attempt's error or cancel its retry.
        self.pending = None;
    }

    pub(super) fn is_none(&self) -> bool {
        self.pending.is_none()
    }

    pub(super) fn is_some(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn as_ref(&self) -> Option<&T> {
        self.pending.as_ref()
    }

    pub(super) fn take(&mut self) -> Option<T> {
        self.pending.take()
    }
}

/// A std-only async doorbell between the strop-save worker thread and the
/// GPUI foreground: the worker rings it after posting each completion
/// (`SaveWorker::with_notify`), and a foreground task parked on `wait`
/// wakes to drain — so a finished final write closes the quit-guarded
/// window in milliseconds instead of idling until the next 1s heartbeat
/// tick. The flag latches, so a ring before anyone listens is never lost.
#[derive(Default)]
pub(super) struct SaveWake {
    pub(super) rung: std::sync::atomic::AtomicBool,
    pub(super) waker: std::sync::Mutex<Option<std::task::Waker>>,
}

impl SaveWake {
    pub(super) fn ring(&self) {
        self.rung.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(waker) = self.waker.lock().unwrap().take() {
            waker.wake();
        }
    }

    pub(super) fn wait(self: &Arc<Self>) -> SaveWakeWait {
        SaveWakeWait(self.clone())
    }
}

pub(super) struct SaveWakeWait(pub(super) Arc<SaveWake>);

impl std::future::Future for SaveWakeWait {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        use std::sync::atomic::Ordering;
        if self.0.rung.swap(false, Ordering::SeqCst) {
            return std::task::Poll::Ready(());
        }
        *self.0.waker.lock().unwrap() = Some(cx.waker().clone());
        // Re-check AFTER parking the waker: a ring that raced the store
        // above sees no waker to wake, and would otherwise sleep forever.
        if self.0.rung.swap(false, Ordering::SeqCst) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    }
}

/// What became of a file, for the titlebar: one that changed under this
/// window, or one the writer asked for. Told once, asked never (P2, P15).
#[derive(Debug, PartialEq)]
pub(super) enum FileNews {
    /// Their words are in the text now. `both`: each version had something
    /// of its own, so the other one stands whole in History.
    Merged { both: bool },
    /// Nothing to merge on: this document goes on under a name of its own.
    Beside,
    /// A file the writer asked for was not made: what, and why.
    Failed(&'static str, String),
}

/// "essay (separate copy).strop"
pub(super) const SEPARATE_COPY: &str = "separate copy";

#[derive(Default)]
pub(super) enum QuitGuard {
    #[default]
    Idle,
    Saving,
    Failed(String),
    SavingCopy,
    Bypass,
}

/// Quit guard c: how long the final save may run before the "Saving before
/// closing" veil earns its pixels. A local write lands in single-digit
/// milliseconds, so most closes never show a frame of it; the threshold is
/// generous enough that only a genuinely slow disk raises the chrome.
pub(super) const QUIT_VEIL_DELAY: Duration = Duration::from_millis(200);

impl Editor {
    /// Attach the durable store and start the idle-save heartbeat: edits
    /// mirror into Loro immediately, the snapshot hits disk once typing
    /// pauses for a second (and on quit, via `save_now`).
    pub fn attach_store(&mut self, store: Store, cx: &mut Context<Self>) {
        let legacy = !store.checkpoints_materialized();
        self.store = Some(store);
        // Completions drain the moment they arrive (quit guard b): the
        // worker thread rings the doorbell, the task below wakes on the
        // foreground and drains — a fast final write closes a quit-guarded
        // window in milliseconds. The 1s heartbeat keeps draining too, as
        // the belt under this suspender.
        let wake = Arc::new(SaveWake::default());
        let bell = wake.clone();
        // The doorbell is a FOREIGN-THREAD wake: the save thread reaches into
        // the gpui foreground to schedule the task below. A platform executor
        // dispatches that onto the main run loop and all is well; the TEST
        // executor forbids it outright — it records any off-thread activity as
        // non-determinism and fails the run, whether the ring lands mid-test or
        // after the harness has torn its scheduler down. So a test build hangs a
        // silent worker: every test already drains completions the explicit way
        // (`drain_save_completions`, `flush_saves`), and the doorbell has no
        // observable behaviour left to cover once the wake itself is illegal.
        self.saving.worker = Some(if cfg!(test) {
            SaveWorker::new()
        } else {
            SaveWorker::with_notify(move || bell.ring())
        });
        cx.spawn(async move |this, cx| {
            loop {
                wake.wait().await;
                let alive = this.update(cx, |editor: &mut Editor, cx| {
                    let error_before = editor.saving.error.clone();
                    let before = editor.doc.revision();
                    editor.drain_save_completions();
                    editor.merge_changed_file(false);
                    editor.finish_quit_if_ready(cx);
                    // Repaint only when the drain changed something the
                    // writer can see; routine autosaves stay invisible.
                    if editor.saving.error != error_before
                        || editor.doc.revision() != before
                        || !matches!(editor.saving.quit_guard, QuitGuard::Idle)
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Heal a legacy file without waiting for the writer to open history:
        // materialize its checkpoint states in the background now, so the
        // sidebar is instant whenever it IS opened — and the next open of
        // the file can compact the oplog (Store::open) it no longer needs.
        if legacy {
            self.backfill_checkpoint_states(cx);
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(1000))
                    .await;
                let alive = this.update(cx, |editor: &mut Editor, cx| {
                    editor.drain_save_completions();
                    editor.merge_changed_file(false);
                    editor.finish_quit_if_ready(cx);
                    // Keystroke-durability for the open note composer: mirror
                    // its live draft onto the note every tick so a crash never
                    // loses what's been typed. Every other field in the app is
                    // already keystroke-durable; the composer was the lone
                    // RAM-only one (it wrote to the doc only on Enter-commit).
                    editor.sync_active_note_draft(cx);
                    if editor.saving.dirty
                        && editor.saving.latest.is_none()
                        && editor.last_input.elapsed() >= Duration::from_secs(1)
                        && editor.saving.retry_at.is_none_or(|at| Instant::now() >= at)
                    {
                        let _ = editor.save_now();
                    }
                    // Idle gap seals a writing session — checkpoints are
                    // navigation markers for "a sitting", not safety.
                    if editor.dirty_since_checkpoint
                        && editor.last_input.elapsed() >= Duration::from_secs(900)
                        && let Some(store) = &editor.store
                    {
                        store.add_checkpoint_if_changed("Session", false);
                        editor.dirty_since_checkpoint = false;
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Hold the claim on this document and answer later launches of the same
    /// file by surfacing this window (best-effort: app activation, which the
    /// Wayland backend maps to xdg-activation where the compositor honours
    /// it). The editor owns the claim because the editor is what moves the
    /// document; it is released when the app quits.
    pub fn hold_instance(
        &mut self,
        guard: crate::single_instance::InstanceGuard,
        cx: &mut Context<Self>,
    ) {
        self.instance = Some(guard);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let raised = this.update(cx, |editor: &mut Editor, cx| {
                    if editor.instance.as_ref().is_some_and(|guard| guard.pull_raise()) {
                        cx.activate(true);
                    }
                });
                if raised.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Lazy birth, staged (main.rs, the .md import path): the store stays
    /// an empty doc over a missing file, and this holds what the import
    /// read. Must be called before the writer can act — main stages it in
    /// the same closure that attaches the store.
    pub fn stage_import_birth(&mut self, text: String, spans: SpanSet, blocks: BlockMap) {
        self.saving.pending_birth = Some((text, spans, blocks));
    }

    /// The moment of birth: the first persistent mutation seeds the store
    /// with the IMPORTED state and seals "Started" — the checkpoint the
    /// journal-era strip anchors on (without it the record believes the doc
    /// began empty, and a scrub past the first keystroke replays an
    /// imported novel away). Until this runs, nothing exists on disk and
    /// `save_now` refuses to write; a no-edit open quits byte-identical.
    /// Idempotent — every caller past the first is a no-op.
    pub(super) fn materialize_store(&mut self) {
        if self.store.is_none() {
            return; // storeless (smoke): the birth state stays parked
        }
        let Some((text, spans, blocks)) = self.saving.pending_birth.take() else { return };
        let store = self.store.as_ref().expect("checked just above");
        store.seed(&text);
        store.seal_session_with("Started", false, (text, spans, blocks));
    }

    /// The single "the document changed, it must be saved" chokepoint. Every
    /// mutation site routes through here instead of poking `saving.dirty`
    /// directly, so no field can silently skip persistence the way the note
    /// composer once did. Keep this the ONLY place that sets the flag true.
    pub(super) fn mark_dirty(&mut self) {
        // A persistent mutation is exactly what ends lazy birth — cards,
        // goals and every other non-text channel route through here, so an
        // unborn import materializes before its first save can be gated.
        self.materialize_store();
        self.saving.dirty = true;
        self.saving.revision.0 = self
            .saving.revision
            .0
            .checked_add(1)
            .expect("document save revision overflow");
        // A fresh edit is useful new information: try it promptly after the
        // ordinary one-second idle lull, even if an older attempt backed off.
        self.saving.retry_at = None;
    }

    /// Re-enter the document where the last session left it (DESIGN §4
    /// invariant: caret restored, zero questions asked, within a second). The
    /// re-entry intent question was retired (impl 04 §1); the caret-resume half
    /// of the ritual stays — it is the only thing the sidecar now carries.
    pub fn restore_session(&mut self, entry: crate::files::SessionEntry) {
        if let Some(caret) = entry.caret {
            // Clamp to the document and snap to a char boundary (the doc
            // may have changed under us since the caret was recorded).
            let byte = self
                .doc
                .char_to_byte(self.doc.rope().byte_to_char(caret.min(self.doc.len_bytes())));
            self.selected_range = byte..byte;
            self.autoscroll_request = true;
        }
    }

    /// Quit-time bookkeeping: remember the caret so the next open resumes
    /// mid-sentence. The only thing quit records now — the intent question
    /// (and its End Session verb) is gone (impl 04 §1).
    pub fn record_exit_state(&self) {
        if cfg!(test) {
            // The quit tests drive real close paths; the caret memory
            // writes to the REAL state dir (files.rs isolates env-dependent
            // behavior in its own single sequential test) and must not
            // collect junk temp-path entries from every test run.
            return;
        }
        let Some(store) = &self.store else { return };
        crate::files::record_caret(store.path(), self.cursor_offset());
    }

    pub fn save_now(&mut self) -> std::io::Result<Option<SaveGeneration>> {
        let perf = std::env::var_os("STROP_PERF").map(|_| std::time::Instant::now());
        let mut queued = None;
        self.sync_mutations();
        if self.saving.file_released {
            return Ok(None);
        }
        // Unborn import (lazy birth): sync_mutations above would have
        // materialized any pending ops, so a birth still pending here means
        // NO persistent mutation has ever happened — and no file may be
        // created. Every save path funnels through this one refusal.
        if self.saving.pending_birth.is_some() {
            return Ok(None);
        }
        // Settle the journal's tail run: persisted runs are immutable once
        // written, so the store only ever pushes finished items. Saves fire
        // at ≥1s idle, a natural run boundary anyway.
        self.doc.journal_mut().settle();
        if let Some(store) = &self.store {
            let path = store.path().to_owned();
            match store.prepare_save_with_state(
                self.doc.spans(),
                self.doc.blocks(),
                // 50, not 200: each persisted undo entry snapshots the FULL
                // (SpanSet, BlockMap, Annotations) — measured 1.58 MB of JSON
                // at 200 on a card-heavy document, written with every editing
                // save. Fifty cross-session undo steps is still deep, and
                // in-session undo is unaffected.
                &self.doc.export_history(50),
                self.doc.notes(),
                self.doc.journal(),
                self.doc.graveyard(),
                self.doc.provenance(),
            ) {
                Ok(save) => {
                    let generation = self
                        .saving.worker
                        .as_mut()
                        .expect("attached Store has a save worker")
                        .request(save);
                    self.saving.latest.queued(PendingSave {
                        generation,
                        revision: self.saving.revision,
                    });
                    queued = Some(generation);
                }
                Err(e) => {
                    let message = format!("Not saved: {e}");
                    eprintln!("strop: failed to prepare save {}: {e}", path.display());
                    self.saving.error = Some(message);
                    self.saving.retry_at = Some(Instant::now() + self.saving.retry_delay);
                    self.saving.retry_delay = (self.saving.retry_delay * 2).min(Duration::from_secs(60));
                    self.saving.latest.preparation_failed();
                    return Err(e);
                }
            }
        }
        if let Some(t) = perf {
            eprintln!("strop-perf: save_now {:?}", t.elapsed());
        }
        Ok(queued)
    }

    pub(super) fn apply_save_completion(&mut self, completion: SaveCompletion) {
        let Some(pending) = self.saving.latest.as_ref() else {
            return;
        };
        // Older completions cannot alter dirty/error state. The ordered worker
        // will report the latest request after them.
        if completion.generation != pending.generation {
            return;
        }
        let saved_revision = pending.revision;
        let _ = self.saving.latest.take();
        match completion.result {
            Ok(()) => {
                if self.saving.revision == saved_revision {
                    self.saving.dirty = false;
                }
                self.saving.retry_at = None;
                self.saving.retry_delay = Duration::from_secs(1);
                self.saving.error = None;
                self.saving.file_changed = false;
            }
            Err(e) => {
                let path = self
                    .store
                    .as_ref()
                    .map(|s| s.path().display().to_string())
                    .unwrap_or_else(|| "document".into());
                eprintln!("strop: failed to save {path}: {e}");
                self.saving.file_changed = is_changed_on_disk(&e);
                self.saving.error = Some(format!("Not saved: {e}"));
                self.saving.retry_at = (self.saving.revision == saved_revision)
                    .then(|| Instant::now() + self.saving.retry_delay);
                self.saving.retry_delay = (self.saving.retry_delay * 2).min(Duration::from_secs(60));
            }
        }
    }

    pub(super) fn drain_save_completions(&mut self) {
        while let Some(completion) = self.saving.worker.as_ref().and_then(SaveWorker::try_completion) {
            self.apply_save_completion(completion);
        }
    }

    /// The clean-close predicate (quit guard a): true when a close can skip
    /// the final save because every byte is already durable. The editor's
    /// own flags cover marked mutations and in-flight/failed saves; the
    /// store's frontier baseline (`Store::needs_save`) covers doc mutations
    /// that never route through the dirty chokepoint — open-time session
    /// seals, idle-gap checkpoints — and the journal's unpersisted tail. An
    /// unborn import (lazy birth) is clean BY LAW: nothing exists on disk,
    /// and a mere close must not create anything.
    pub(super) fn quit_close_clean(&mut self) -> bool {
        // Fold any just-committed transient-field ops in first — they are
        // exactly the bytes LAW 2 exists to protect.
        self.sync_mutations();
        if self.saving.dirty || self.saving.latest.is_some() || self.saving.error.is_some() {
            return false;
        }
        if self.saving.pending_birth.is_some() {
            return true;
        }
        match &self.store {
            Some(store) => !store.needs_save(self.doc.journal()),
            None => true,
        }
    }

    /// Queue the newest snapshot and wait only at a shutdown/rename boundary.
    pub fn flush_saves(&mut self) -> std::io::Result<()> {
        // Clean close writes nothing: when the flags AND the store's own
        // frontier baseline agree that disk already matches, the last-ditch
        // flush must not rewrite (or, under lazy birth, CREATE) the file.
        if self.quit_close_clean() {
            return Ok(());
        }
        // Use the generation produced by THIS attempt. Consulting editor
        // state here could accidentally select an older queued snapshot after
        // preparation of the newest revision failed.
        let Some(mut generation) = self.save_now()? else { return Ok(()) };
        // A changed file is merged and saved again. It can change once more
        // in between, but not forever: past a few rounds, report it.
        for round in 0.. {
            let completion = self
                .saving.worker
                .as_ref()
                .expect("pending save has a worker")
                .wait_for(generation);
            let result = completion
                .result
                .as_ref()
                .map(|_| ())
                .map_err(|e| std::io::Error::new(e.kind(), e.to_string()));
            self.apply_save_completion(completion);
            if self.saving.file_changed && round < 3 {
                self.merge_changed_file(true);
                if let Some(pending) = self.saving.latest.as_ref() {
                    generation = pending.generation;
                    continue;
                }
            }
            return result;
        }
        unreachable!("the loop only ends by returning")
    }

    /// Keep the window alive until the newest save generation reaches disk.
    pub fn request_quit(
        &mut self,
        _: &crate::Quit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.saving.quit_guard, QuitGuard::Bypass | QuitGuard::Saving | QuitGuard::SavingCopy) {
            return;
        }
        self.sync_active_note_draft(cx);
        self.saving.quit_guard = QuitGuard::Saving;
        self.saving.quit_veil = false;
        window.focus(&self.quit_focus, cx);
        // LAW 2: quit's resolution boundary is broader than any gesture's — the
        // composer AND every single-line field (link, cold-read reaction) must
        // reach the document before it is serialized. The composer mutates it
        // synchronously, but a single-line field resolves by EMITTING Commit,
        // and its subscriber only receives that when the effect cycle flushes.
        // So the save cannot run inline here: `defer_in` schedules it at the end
        // of the cycle, and the effect queue is FIFO — the emits above are
        // delivered, writing their text into the document, before it runs.
        self.commit_composer_no_focus(cx);
        self.commit_transient_fields_on_quit(cx);
        cx.defer_in(window, |editor, _, cx| {
            editor.settle_quit(cx);
        });
        cx.notify();
    }

    /// The deferred half of `request_quit`, after every transient field has
    /// resolved into the document. Clean close (quit guard a): nothing to
    /// flush means the window closes NOW — no save, no veil, no frame of
    /// chrome. Otherwise the final save is queued and the veil is armed on
    /// a delay (quit guard c); the completion doorbell (`SaveWake`) usually
    /// closes the window long before that timer fires.
    pub(super) fn settle_quit(&mut self, cx: &mut Context<Self>) {
        if self.quit_close_clean() {
            self.record_exit_state();
            self.saving.quit_guard = QuitGuard::Bypass;
            cx.quit();
            return;
        }
        let _ = self.save_now();
        self.finish_quit_if_ready(cx);
        self.arm_quit_veil(cx);
        cx.notify();
    }

    /// Quit guard c: the veil renders only if the final save is still
    /// pending after this long. A local disk finishes in single-digit
    /// milliseconds; only a genuinely slow write (network mount, spun-down
    /// drive) earns the "Saving before closing" chrome.
    pub(super) fn arm_quit_veil(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.saving.quit_guard, QuitGuard::Saving) {
            return; // already closed — or Failed, which renders regardless
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIT_VEIL_DELAY).await;
            this.update(cx, |editor: &mut Editor, cx| {
                if editor.reveal_quit_veil() {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The timer's half of quit guard c, separated so the transition is a
    /// testable fact: the veil shows only while a save is still holding the
    /// window open. Returns whether anything changed.
    pub(super) fn reveal_quit_veil(&mut self) -> bool {
        let saving = matches!(self.saving.quit_guard, QuitGuard::Saving | QuitGuard::SavingCopy);
        if saving && !self.saving.quit_veil {
            self.saving.quit_veil = true;
            true
        } else {
            false
        }
    }

    pub(super) fn finish_quit_if_ready(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.saving.quit_guard, QuitGuard::Saving) || self.saving.latest.is_some() {
            return;
        }
        // A background result can legitimately mutate the document while the
        // save is in flight. Chase that newer revision instead of either
        // closing over stale bytes or making the writer press Retry.
        if self.saving.dirty && self.saving.error.is_none() {
            let _ = self.save_now();
            return;
        }
        // The file moved on, and the writer did nothing here: all we hold
        // is our own bookkeeping (a session seal). Their version stands; an
        // idle window is no reason to stop anyone at the door.
        if self.saving.file_changed && !self.saving.dirty {
            self.saving.file_released = true;
            self.saving.error = None;
        }
        self.merge_changed_file(true);
        if self.saving.latest.is_some() {
            return; // merged: the completion of that save brings us back
        }
        if self.saving.dirty || self.saving.error.is_some() {
            self.saving.quit_guard = QuitGuard::Failed(
                self.saving.error.clone().unwrap_or_else(|| "The newest changes have not reached disk.".into()),
            );
            cx.notify();
            return;
        }
        self.record_exit_state();
        self.saving.quit_guard = QuitGuard::Bypass;
        cx.quit();
    }

    // -- The file changed outside this window --------------------------------

    /// Is this no moment to change the text from outside the writer's hands?
    pub(super) fn page_is_busy(&self) -> bool {
        self.cold_read.is_some()
            || self.strip.is_parked()
            || self.history_view.is_some()
            || self.history_preview.is_some()
            || self.marked_range.is_some()
            // A field half-typed belongs to the text as it is now.
            || matches!(self.focus, CardFocus::Composing { .. })
            || self.link_input.is_some()
            || self.alt_input.is_some()
    }

    /// Someone else wrote to our file. Their words and ours become one
    /// document, or, with nothing in common to merge on, two documents side
    /// by side. Never a question, and never a choice between two people's
    /// words (P15). A no-op until a save has found such a file; unless the
    /// window is closing it also waits for the writer to be back at the
    /// present, with nothing half-typed.
    pub(super) fn merge_changed_file(&mut self, closing: bool) {
        if !self.saving.file_changed || self.saving.file_released || self.saving.latest.is_some() {
            return;
        }
        // The search knows its match by number.
        let elsewhere = self.page_is_busy() || self.omni.input.is_some();
        // A window on its way out settles this itself (finish_quit_if_ready):
        // idle, it yields to the file and merges nothing.
        let leaving = matches!(
            self.saving.quit_guard,
            QuitGuard::Saving | QuitGuard::SavingCopy | QuitGuard::Bypass
        );
        if !closing && leaving {
            return;
        }
        if !closing && (elsewhere || self.is_selecting) {
            return;
        }
        self.sync_mutations();
        self.doc.journal_mut().settle();
        let Some(store) = &mut self.store else { return };
        match store.merge_changed_file(&self.doc) {
            Ok(Joined::Merged(merged)) => {
                // With the past on the page (closing goes through anyway) the
                // selection counts in that text, and may lie past our end.
                let caret = |byte: usize| {
                    merged.follow(self.doc.rope().byte_to_char(byte.min(self.doc.len_bytes())))
                };
                let (start, end) = (caret(self.selected_range.start), caret(self.selected_range.end));
                let away = self.strip.saved_sel.as_ref().map(|s| (caret(s.start), caret(s.end)));
                let home = self.excursion.map(|(at, scroll)| (caret(at), scroll));
                let (piece, pile) = (caret(self.last_manuscript_caret), self.pile_end.map(caret));
                if merged.changed {
                    self.saving.file_news = Some(FileNews::Merged { both: merged.both });
                }
                self.doc.adopt(*merged);
                self.selected_range = self.doc.char_to_byte(start)..self.doc.char_to_byte(end);
                self.strip.saved_sel =
                    away.map(|(s, e)| self.doc.char_to_byte(s)..self.doc.char_to_byte(e));
                self.excursion = home.map(|(at, scroll)| (self.doc.char_to_byte(at), scroll));
                self.last_manuscript_caret = self.doc.char_to_byte(piece);
                self.pile_end = pile.map(|at| self.doc.char_to_byte(at));
                self.marked_range = None;
                self.goal_x = None;
                self.caret_attrs.clear();
                self.word_count = self.manuscript_word_count();
                self.dirty_since_checkpoint = true;
                if self.strip.open {
                    let now = strop_core::journal::now_ms();
                    self.strip.pin_ms = None;
                    self.strip.scratch = None;
                    self.strip_bake(now);
                    self.strip.pos_ms = now;
                }
            }
            Ok(Joined::Unreadable(why))
                if !closing
                    && self.saving.unreadable_since.get_or_insert_with(Instant::now).elapsed()
                        < HALF_WRITTEN =>
            {
                eprintln!("strop: waiting for the changed file: {why}");
                return;
            }
            Ok(Joined::Apart(why) | Joined::Unreadable(why)) => {
                eprintln!("strop: the changed file does not merge: {why}");
                if let Err(e) = self.go_on_beside() {
                    // Still unsaved, still said so; the retry comes back here.
                    eprintln!("strop: could not save beside the changed file: {e}");
                    self.saving.error = Some(format!("Not saved: {e}"));
                    return;
                }
                self.saving.file_news = Some(FileNews::Beside);
            }
            Ok(Joined::Unchanged) => {}
            Err(e) => {
                eprintln!("strop: reading the changed file: {e}");
                return;
            }
        }
        self.saving.unreadable_since = None;
        self.saving.file_changed = false;
        self.saving.error = None;
        self.mark_dirty();
        let _ = self.save_now();
    }

    /// The version the last merge set aside, parked in History: whole, next
    /// to Restore, and one Esc from the present.
    pub(super) fn show_other_version(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return;
        }
        self.open_strip(window, cx);
        let aside = self.strip.bake.as_ref().and_then(|b| b.aside_ms.iter().max().copied());
        if let Some(at) = aside {
            self.strip_save_live_locus();
            self.strip.parked = true;
            self.strip_scrub_to(at, true, cx);
        }
    }

    /// Leave the name to the other file; this document takes one beside it.
    pub(super) fn go_on_beside(&mut self) -> std::io::Result<()> {
        use crate::single_instance::{Claim, claim};
        let Some(store) = &mut self.store else { return Ok(()) };
        let dir = dir_beside(store.path());
        let claims = self.instance.is_some();
        let mut held = None;
        let path = store.continue_beside(&dir, SEPARATE_COPY, |path| {
            if !claims {
                return true;
            }
            match claim(path) {
                Ok(Claim::Primary(guard)) => held = Some(guard),
                // Another window's, though perhaps not saved yet.
                Ok(Claim::AlreadyOpen) => return false,
                // The save check still guards it.
                Err(e) => eprintln!("strop: could not claim {}: {e}", path.display()),
            }
            true
        })?;
        if claims {
            self.instance = held;
        }
        crate::files::push_recent(&path);
        self.retitle = true;
        Ok(())
    }

    pub(super) fn cancel_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.saving.quit_guard, QuitGuard::Failed(_)) {
            self.saving.quit_guard = QuitGuard::Idle;
            self.saving.quit_veil = false;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub(super) fn quit_anyway(&mut self, cx: &mut Context<Self>) {
        self.saving.quit_guard = QuitGuard::Bypass;
        cx.quit();
    }

    /// The unhandled-quit salvage: when the last-ditch flush fails there is
    /// no window left for the Failed dialog, so LAW 2's final line is a full
    /// snapshot into the machine-local state dir — announced on stderr,
    /// never silently abandoned.
    pub fn salvage_recovery_copy(&self) {
        let Some(store) = &self.store else { return };
        let stem = store.path().file_stem().and_then(|s| s.to_str()).unwrap_or("document");
        let dir = crate::paths::state_dir().join("recovery");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("strop: recovery dir failed too: {e}");
            return;
        }
        // Two windows closing on the same logout must not share a name.
        let path = dir.join(format!(
            "{stem} {}-{}.strop",
            strop_core::journal::now_ms(),
            std::process::id(),
        ));
        match store.prepare_copy_to(&path).map(|save| save.write()) {
            Ok(Ok(())) => eprintln!("strop: salvaged a full copy at {}", path.display()),
            Ok(Err(e)) | Err(e) => eprintln!("strop: recovery copy failed: {e}"),
        }
    }

    pub(super) fn save_quit_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let QuitGuard::Failed(previous_error) = &self.saving.quit_guard else { return };
        let previous_error = previous_error.clone();
        let Some(store) = &self.store else { return };
        // Same host-directory law as save_copy_as: never seed the picker
        // with a portal FUSE dir (files.rs, the invisible-temp trap).
        let dir = crate::files::host_parent_or_documents(store.path());
        let suggested = format!(
            "{} recovery.strop",
            store.path().file_stem().and_then(|s| s.to_str()).unwrap_or("document")
        );
        self.saving.quit_guard = QuitGuard::SavingCopy;
        // The copy flow holds a path dialog open — deliberate, slow, and
        // exactly what today's veil narrates. No 200ms grace here.
        self.saving.quit_veil = true;
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let path = match rx.await {
                Ok(Ok(Some(path))) => path,
                _ => {
                    this.update(cx, |editor: &mut Editor, cx| {
                        editor.saving.quit_guard = QuitGuard::Failed(previous_error);
                        cx.notify();
                    }).ok();
                    return;
                }
            };
            let path = crate::files::resolve_portal_path_async(path).await;
            let prepared = this.update(cx, |editor: &mut Editor, _| {
                editor.store.as_ref()
                    .ok_or_else(|| std::io::Error::other("document store is no longer open"))?
                    .prepare_copy_to(&path)
            }).unwrap_or_else(|_| Err(std::io::Error::other("document window closed")));
            let result = match prepared {
                Ok(save) => cx.background_executor().spawn(async move { save.write() }).await,
                Err(e) => Err(e),
            };
            this.update(cx, |editor: &mut Editor, cx| match result {
                Ok(()) => {
                    editor.saving.quit_guard = QuitGuard::Bypass;
                    cx.quit();
                }
                Err(e) => {
                    editor.saving.quit_guard = QuitGuard::Failed(format!("Could not save the copy: {e}"));
                    cx.notify();
                }
            }).ok();
        }).detach();
        window.focus(&self.quit_focus, cx);
        cx.notify();
    }

    pub(super) fn render_quit_guard(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (title, detail, working) = match &self.saving.quit_guard {
            QuitGuard::Idle | QuitGuard::Bypass => return None,
            // Quit guard c: within QUIT_VEIL_DELAY of the close the save is
            // almost always already done — no chrome for a fast goodbye.
            // Failed below renders regardless: errors never hide.
            QuitGuard::Saving if !self.saving.quit_veil => return None,
            QuitGuard::Saving => ("Saving before closing", "The window will close as soon as the newest changes are safely on disk.".into(), true),
            QuitGuard::SavingCopy => ("Saving a recovery copy", "The original file is unchanged. The window will close when the copy is safe.".into(), true),
            QuitGuard::Failed(message) => ("Your changes could not be saved", message.clone(), false),
        };
        let button = |id: &'static str, label: &'static str| div()
            .id(id).occlude().px(px(13.)).py(px(7.)).rounded(px(5.))
            .border_1().border_color(rgb(RULE_COLOR)).bg(rgb(CARD_BG))
            .font_family("PT Sans").text_size(px(12.)).cursor(CursorStyle::PointingHand)
            .hover(|d| d.border_color(rgb(ACTIVE_BORDER))).child(label);
        Some(div().absolute().inset_0().occlude().track_focus(&self.quit_focus)
            .key_context("QuitGuard").bg(rgba(0x1A1A1842)).flex().items_center().justify_center()
            // The Editor's own Esc handler hangs on a sibling: out of reach.
            .on_action(cx.listener(Self::escape_mode))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(div().w(px(430.)).bg(rgb(BG_COLOR)).border_1().border_color(rgb(RULE_COLOR))
                .rounded(px(9.)).px(px(24.)).py(px(22.)).font_family("PT Serif")
                .text_color(rgb(TEXT_COLOR)).child(div().text_size(px(18.)).child(title))
                .child(div().mt(px(9.)).text_size(px(13.)).line_height(px(19.))
                    .text_color(rgb(MUTED_COLOR)).child(detail))
                .when(working, |d| d.child(div().mt(px(18.)).font_family("PT Sans")
                    .text_size(px(12.)).text_color(rgb(MUTED_COLOR)).child("Please keep this window open…")))
                .when(!working, |d| d.child(div().mt(px(20.)).flex().items_center().gap(px(8.))
                    .child(button("quit-retry", "Try again").on_mouse_down(MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation(); editor.request_quit(&crate::Quit, window, cx);
                        })))
                    .child(button("quit-copy", "Save a copy…").on_mouse_down(MouseButton::Left,
                        cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation(); editor.save_quit_copy(window, cx);
                        })))
                    .child(div().flex_1())
                    .child(button("quit-anyway", "Quit anyway").text_color(rgb(ERROR))
                        .on_mouse_down(MouseButton::Left,
                            cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation(); editor.quit_anyway(cx);
                            })))))).into_any_element())
    }
}

/// Where a document that yields its name goes: beside it. Inside a
/// document-portal mount "beside" does not exist, and a sandbox's Documents
/// folder can evaporate with it, so there it is our own state dir.
pub(super) fn dir_beside(path: &std::path::Path) -> std::path::PathBuf {
    let resolved = crate::files::resolve_portal_path(path);
    match resolved.parent() {
        Some(dir) if !crate::files::is_portal_path(&resolved) => dir.to_owned(),
        _ => crate::paths::state_dir().join("recovery"),
    }
}
