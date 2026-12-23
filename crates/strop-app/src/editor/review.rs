//! The AI passes: when one may run, what it was given, how its cards land.
//! `Editor::run_pass` starts one; `integrate_pass` receives it.

use super::*;

/// The AI's side of the desk: the pass in flight, the ones waiting, and what
/// the last one said. Nothing here is the writer's, and none of it is saved.
pub(super) struct AiRun {
    /// AI pass lifecycle. Running state lives on the editor control/menu;
    /// only setup and actionable failures render outside that anchor in 0.2.
    pub(super) status: Option<AiStatus>,
    /// The last valid empty result. Its button marker remains until the
    /// attached menu closes; the menu's quiet data row remains until the next
    /// read supersedes it. "Acknowledged" is interaction, never gaze tracking.
    pub(super) empty_result: Option<AiEmptyResult>,
    /// Whole-manuscript language resolution is provider-independent and shared
    /// by every selection until either the document or [ai].language changes.
    pub(super) language_cache: Option<AiLanguageCache>,
    /// Bumped on every run and on cancel: an in-flight response from an
    /// older generation is silently dropped.
    pub(super) generation: u64,
    /// The blocking ureq worker outlives UI cancellation. Keep its slot until
    /// it really returns so cancel/re-ask cannot stack background requests.
    pub(super) worker_active: bool,
    /// At most one replacement read waits for that unabortable worker.
    pub(super) queued: Option<PassKind>,
    /// Monotonic review-pass counter; each successful diagnosis pass bumps it
    /// and stamps its new cards' `pass_id`, so a later pass can rest older ones.
    pub(super) diagnosis_pass: u64,
    /// What the last pass was, so an error card's Retry can repeat it exactly
    /// (believing / doubting / a diagnosis at its pinned depth).
    pub(super) last_pass: PassKind,
    /// A pass the writer asked for before a provider existed. Finishing setup —
    /// the panel's Save, or the one-click local-model path — consumes it and
    /// runs THIS pass, so the request that *triggered* setup is the request
    /// that gets answered (no "now press ctrl-shift-d again" dead end). Carries
    /// the full `PassKind`, so a doubting/menu request survives the detour.
    pub(super) pending: Option<PassKind>,
    /// A completed pass whose results arrived MID-TYPING-BURST: integrating
    /// would pop squiggles into the very sentence being typed and re-pack the
    /// lane — an involuntary peripheral onset (attention-motion.md §2). Held
    /// un-anchored (raw `Diagnosis` quotes, so anchoring runs against the
    /// text as it stands at reveal, not at arrival) until the burst ends
    /// (`TYPING_LULL`) or the writer turns away (scroll, door). This is the
    /// WHOLE reveal clock: one rule, no gaze tracking, no idle timers.
    pub(super) deferred: Option<DeferredPass>,
}

impl AiRun {
    pub(super) fn new() -> Self {
        Self {
            status: None,
            empty_result: None,
            language_cache: None,
            generation: 0,
            worker_active: false,
            queued: None,
            diagnosis_pass: 0,
            // Never read before the first pass sets it (Retry only exists after
            // a pass ran); a plain line diagnosis is the sensible default.
            last_pass: PassKind::Diagnostic("line".to_owned()),
            pending: None,
            deferred: None,
        }
    }
}

/// The lull that ends a typing burst: once the prose has been still this long,
/// a pass that completed mid-burst may land (ai.deferred). ~1s sits inside
/// the natural pause a writer takes at a sentence boundary, so in practice the
/// hold is a breath, not a wait — and the research's caveat applies: these are
/// SELF-requested cards, so err eager, never build a longer artificial hold
/// (attention-motion.md §2, the two-clock verdict pared to its one real rule).
pub(super) const TYPING_LULL: Duration = Duration::from_millis(1000);

/// A completed pass parked until the typing lull (see `ai.deferred`).
/// Carries the RAW diagnoses (quotes not yet anchored) and the generation that
/// produced them — a cancel or a newer run bumps `ai.generation`, and a stale
/// deferral is dropped at flush by that check alone (one place, by construction).
pub(super) struct DeferredPass {
    pub(super) diagnoses: Vec<strop_core::diagnose::Diagnosis>,
    pub(super) rejected: usize,
    pub(super) scope: Option<strop_core::diagnose::PromptScope>,
    pub(super) generation: u64,
    /// The document revision the read was ASKED against (staleness honesty):
    /// "the draft changed" may only ever be claimed when this differs from
    /// the revision at integration.
    pub(super) base_revision: u64,
}

pub(super) struct CompletedAiPass {
    pub(super) diagnoses: Vec<strop_core::diagnose::Diagnosis>,
    pub(super) rejected: usize,
    pub(super) scope: strop_core::diagnose::PromptScope,
    pub(super) log: crate::ai_log::PassLog,
    /// See `DeferredPass::base_revision` — snapshotted in `run_pass`.
    pub(super) base_revision: u64,
}

#[derive(Clone)]
pub(super) struct AiLanguageCache {
    pub(super) revision: u64,
    pub(super) configured: String,
    pub(super) resolved: strop_core::language::ResolvedLanguage,
}
/// At most this many AI (Layer-B) cards render FULL-SIZE at once; past the
/// budget, older passes RECEDE to a one-line card at their anchor — smaller,
/// never hidden (dense marginalia shrink; they don't get filed in a drawer).
/// The honesty invariant this preserves: every flagged passage you can see has
/// a visible card in the margin — a squiggle with no card is indistinguishable
/// from a bug (and was reported as one). FIVE, not seven — Miller's 7±2 is a
/// RECALL span, not a limit on persistent on-screen items (Cowan's ~4 applies
/// to un-chunkable items); ~5 is the researched resting count
/// (docs/attention-motion.md §6). Counted LANE-LOCAL (among the cards actually
/// in this viewport), so a crowded page elsewhere never empties this one. The
/// writer's OWN notes are never budgeted (working memory, not judgments), and
/// the selected card always renders full.
pub(super) const FULL_DIAGNOSIS_CAP: usize = 5;

/// The conservative 0.2 setup/failure card owns this fixed lane band. Detail
/// scrolls inside it, so actions remain reachable and anchored cards receive
/// the exact same floor rather than sharing an absolute coordinate.
pub(super) const AI_RECOVERY_WIDE_H: f32 = 176.;
pub(super) const AI_RECOVERY_GAP: f32 = 8.;

/// Which read a pass runs (impl 04 §0, review H27). The old `run_pass(bool)`
/// could name only believing-vs-diagnosis; the doubting read is neither, and a
/// `"doubting"` *mode string* silently produced the LINE prompt (`system_prompt`
/// maps every unknown mode to line). A bool also can't survive the
/// deferred/pending round-trips — `ai.pending`/`ai.last_pass` collapse doubting
/// onto believing. So the pass identity is an enum, threaded end to end.
///
/// `Diagnostic` carries its levels-of-edit mode WITH it: a menu row pins its
/// depth into the run itself, while ctrl-shift-d keeps using the configured
/// default. There is no second, sticky session-mode control grammar.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum PassKind {
    /// Elbow's believing game — strengths named as mechanisms.
    Believing,
    /// The believing read's mirror — the strongest case against it.
    Doubting,
    /// The Perkins diagnosis at a levels-of-edit depth
    /// (developmental / line / copy — the string `effective_mode` yields).
    Diagnostic(String),
}

impl PassKind {
    /// The journal Pass event's mode string ("believing" / "doubting" /
    /// mode) — recorded by `integrate_pass`, drawn as the strip's veil label.
    pub(super) fn mode_str(&self) -> &str {
        match self {
            PassKind::Believing => "believing",
            PassKind::Doubting => "doubting",
            PassKind::Diagnostic(mode) => mode,
        }
    }

    /// The Running-card label stem: "{} · {model}" is completed by `run_pass`.
    /// Speaks the MENU's grammar ("a read") — the writer clicked "A line
    /// read", so the running card names the same thing; "pass"/"diagnosis"
    /// are internal registers (ux-glossary) and never print.
    pub(super) fn run_label(&self) -> String {
        match self {
            PassKind::Believing => "believing read".to_owned(),
            PassKind::Doubting => "doubting read".to_owned(),
            PassKind::Diagnostic(mode) => format!("{mode} read"),
        }
    }
}

/// Bound completion space by the pass contract, with extra room for languages
/// whose generated prose commonly needs more tokens per character than
/// English. This is an allowance, not a target: providers bill actual output.
pub(super) fn output_token_budget(kind: &PassKind, language_code: &str) -> u32 {
    let items = match kind {
        PassKind::Believing | PassKind::Doubting => 5,
        PassKind::Diagnostic(_) => 7,
    };
    let english = language_code == "eng"
        || language_code == "en"
        || language_code.starts_with("en-");
    let per_item = if english { 512 } else { 1_024 };
    items * per_item
}

/// The editor button's face (impl 04 §0, review H31/H32). The real state is
/// multi-dimensional — AI lifecycle × a parked read × the door — so the face is
/// a PRIORITY over it, not four exclusive states: a cooking pass while the door
/// is open must resolve to ONE face, and Error/NeedsSetup can't fall through to
/// a bare idle button while `render_ai_status` shows the failure. The door word
/// no longer contributes copy; this internal variant only selects the
/// open-fan ink treatment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum EditorFace {
    /// No provider configured — routes to setup (the card lives on render_ai_status).
    NeedsSetup,
    /// The last read failed — the persistent recovery card carries meaning.
    Error,
    /// A read is cooking — pulse dot; hover names the read.
    Cooking,
    /// A completed read is parked behind the reveal clock ("a read is ready").
    Ready,
    /// A valid read completed with no new queries and has not yet been
    /// acknowledged through the attached menu.
    Empty,
    /// The fan is out; the button still says only "Ask the editor".
    Reading,
    /// Drafting, nothing pending — the bare "Ask the editor ▾".
    Idle,
}

impl EditorFace {
    /// The rig token (dump `editor_btn.face`), so a smoke test can assert the
    /// priority transitions without eyeballing the pixels.
    pub(super) fn token(self) -> &'static str {
        match self {
            EditorFace::NeedsSetup => "needs_setup",
            EditorFace::Error => "error",
            EditorFace::Cooking => "cooking",
            EditorFace::Ready => "ready",
            EditorFace::Empty => "empty",
            EditorFace::Reading => "reading",
            EditorFace::Idle => "idle",
        }
    }
}

/// The inputs the face is a pure function of. `count` shapes only the Reading
/// LABEL, never the priority, so it is not an input here.
pub(super) struct FaceInputs {
    pub(super) needs_setup: bool,
    pub(super) error: bool,
    pub(super) cooking: bool,
    pub(super) ready: bool,
    pub(super) empty: bool,
    pub(super) door_open: bool,
}

/// The priority function itself, pure and table-tested. Order is the spec's:
/// NeedsSetup > Error > cooking > read-ready > empty > Reading·N > idle.
pub(super) fn face_for(i: &FaceInputs) -> EditorFace {
    if i.needs_setup {
        EditorFace::NeedsSetup
    } else if i.error {
        EditorFace::Error
    } else if i.cooking {
        EditorFace::Cooking
    } else if i.ready {
        EditorFace::Ready
    } else if i.empty {
        EditorFace::Empty
    } else if i.door_open {
        EditorFace::Reading
    } else {
        EditorFace::Idle
    }
}

pub(super) fn door_chip_semantics(unverified: impl Iterator<Item = bool>) -> Option<(usize, bool)> {
    let mut total = 0;
    let mut current = 0;
    for stale in unverified {
        total += 1;
        if !stale {
            current += 1;
        }
    }
    (total > 0).then_some((current, current == 0))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DoorEscape {
    Glance,
    Fan,
    None,
}

pub(super) fn door_escape_step(fan_resting: bool, glanced: bool, has_diagnoses: bool) -> DoorEscape {
    if fan_resting && glanced {
        DoorEscape::Glance
    } else if !fan_resting && has_diagnoses {
        DoorEscape::Fan
    } else {
        DoorEscape::None
    }
}

impl Editor {
    /// The thesis, running: an editorial pass that names problems as
    /// queries in the margin and never rewrites a word.
    pub(super) fn run_diagnosis(&mut self, _: &RunDiagnosis, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return; // notes on the present, from the present
        }
        // ctrl-shift-d honours the configured default. Menu rows pin their
        // own depth into a run without creating a second sticky mode.
        self.run_pass(PassKind::Diagnostic(self.effective_mode()), cx);
    }

    pub(super) fn run_believing(&mut self, _: &RunBelieving, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        self.run_pass(PassKind::Believing, cx);
    }

    /// The door (DESIGN §4.4): flip between drafting (margin quiet) and
    /// reviewing (cards surface). The deliberate "register change" the
    /// research asks for — never inferred, never automatic in v1, so a
    /// drafting burst can never be interrupted by a wrong guess.
    pub(super) fn toggle_review(&mut self, _: &ToggleReview, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        self.toggle_door(cx);
    }

    /// The chip/shortcut transition. Opening lands a parked pass; closing
    /// commits transient card text and never flushes hidden work.
    pub(super) fn toggle_door(&mut self, cx: &mut Context<Self>) {
        let opening = self.drafting;
        if !opening {
            self.commit_composer_no_focus(cx);
            let closing: Vec<MarginCard> = self
                .margin_cards(true)
                .cards
                .into_iter()
                .filter(|card| card.kind == NoteKind::Diagnosis)
                .collect();
            if !closing.is_empty() {
                self.lane.departing.extend(closing.into_iter().map(|card| (card, Instant::now())));
                self.schedule_departing_clear(cx);
            }
            self.focus = CardFocus::Idle;
        }
        self.drafting = !self.drafting;
        if opening {
            self.flush_deferred_pass(cx);
        }
        cx.notify();
    }

    /// Open the door from outside the editor (the tutorial, whose whole
    /// point is to show the margin demo cards).
    pub fn enter_reviewing(&mut self) {
        self.drafting = false;
    }

    /// Open diagnosis/believing cards the closed door is currently holding
    /// back (the rail's count). Notes (the writer's own) are never counted —
    /// the door quiets the editor, not the writer.
    pub(super) fn resting_diagnoses(&self) -> usize {
        self.doc
            .notes()
            .open()
            .filter(|n| n.kind == NoteKind::Diagnosis)
            .count()
    }

    /// The chip counts current editorial claims. An all-unverified set keeps
    /// its referent but drains the count's ink.
    pub(super) fn door_chip_count(&self) -> Option<(usize, bool)> {
        door_chip_semantics(
            self.doc
                .notes()
                .open()
                .filter(|n| n.kind == NoteKind::Diagnosis)
                .map(|n| n.unverified),
        )
    }

    /// Copy-level diagnoses suppressed while a developmental one is still
    /// open — the mandatory altitude order (don't polish prose that the
    /// structural edit may cut; Reedsy, Sommers). Zero unless both exist.
    pub(super) fn suppressed_copy(&self) -> usize {
        let has_dev = self
            .doc
            .notes()
            .open()
            .any(|n| n.kind == NoteKind::Diagnosis && n.level == "developmental");
        if !has_dev {
            return 0;
        }
        self.doc
            .notes()
            .open()
            .filter(|n| n.kind == NoteKind::Diagnosis && n.level == "copy")
            .count()
    }

    /// The configured levels-of-edit default, else "line" (Perkins' default
    /// register). Direct menu requests carry their own depth in `PassKind`.
    pub(super) fn effective_mode(&self) -> String {
        let mode = self.config.ai.mode.clone();
        match mode.as_str() {
            "developmental" | "copy" => mode,
            _ => "line".to_owned(),
        }
    }

    /// The editor button's live face inputs (impl 04 §0). `configured` gates
    /// NeedsSetup even before any pass runs (ai.status is None until one does),
    /// so an unconfigured provider is announced on the button, not just when a
    /// pass is attempted.
    pub(super) fn face_inputs(&self) -> FaceInputs {
        FaceInputs {
            needs_setup: !self.config.ai.configured()
                || matches!(self.ai.status, Some(AiStatus::NeedsSetup { .. })),
            error: matches!(self.ai.status, Some(AiStatus::Error { .. })),
            cooking: matches!(self.ai.status, Some(AiStatus::Running { .. })),
            ready: self.ai.deferred.is_some(),
            empty: self
                .ai.empty_result
                .as_ref()
                .is_some_and(|result| result.unacknowledged),
            door_open: !self.drafting,
        }
    }

    pub(super) fn editor_face(&self) -> EditorFace {
        face_for(&self.face_inputs())
    }

    /// Open editorial queries (open diagnosis cards) — the button's "{n} open"
    /// and the footer's "{open} queries open". `resting_diagnoses` already
    /// counts exactly these, regardless of the door.
    pub(super) fn open_query_count(&self) -> usize {
        self.resting_diagnoses()
    }

    /// The copy row's gate (impl 04 §0): while any developmental query is open,
    /// polishing prose the structural edit may cut is premature (the altitude
    /// order — Reedsy, Sommers). This is the REQUEST-side complement of
    /// `suppressed_copy`'s RESULT-hold — both key off the same signal (an open
    /// developmental diagnosis), so the button and the lane never disagree. It
    /// releases the moment the last developmental query closes, no pass re-run.
    pub(super) fn copy_gated(&self) -> bool {
        copy_gate_active(self.doc.notes().open().map(|n| (n.kind, n.level.as_str())))
    }

    pub(super) fn acknowledge_empty_result(&mut self) {
        if let Some(result) = &mut self.ai.empty_result {
            result.unacknowledged = false;
        }
    }

    pub(super) fn resolved_ai_language(
        &mut self,
        manuscript: &str,
    ) -> strop_core::language::ResolvedLanguage {
        let revision = self.doc.revision();
        let configured = self.config.ai.language.trim().to_owned();
        if let Some(cache) = &self.ai.language_cache
            && cache.revision == revision
            && cache.configured == configured
        {
            return cache.resolved.clone();
        }
        let resolved = strop_core::language::resolve(manuscript, &configured);
        self.ai.language_cache = Some(AiLanguageCache {
            revision,
            configured,
            resolved: resolved.clone(),
        });
        resolved
    }

    pub(super) fn run_pass(&mut self, kind: PassKind, cx: &mut Context<Self>) {
        if self.ai.worker_active {
            self.ai.queued = Some(kind);
            self.ai.status = Some(AiStatus::Running {
                label: "waiting for the previous read to finish".into(),
            });
            cx.notify();
            return;
        }
        if matches!(self.ai.status, Some(AiStatus::Running { .. })) {
            return;
        }
        // A new request supersedes the attached menu's last-result record.
        self.ai.empty_result = None;
        // Re-read the config: edit → save → retry must work without a
        // restart (the guided config-file flow's contract).
        if let Ok(config) = crate::config::try_load() {
            self.config = config;
        }
        let ai = self.config.ai.clone();
        if !ai.configured() {
            // Remember what was asked: once a provider exists, THIS exact
            // pass (believing/doubting/depth) runs without the writer re-issuing.
            self.ai.pending = Some(kind);
            self.ai.generation += 1;
            self.ai.status = Some(AiStatus::NeedsSetup { local_model: None });
            self.probe_local_model(self.ai.generation, cx);
            cx.notify();
            return;
        }
        self.ai.last_pass = kind.clone();
        // You asked to evaluate — open the door, so results land in a margin
        // the writer is actually looking at (and any earlier resting cards
        // come back into view alongside them). Asking again is also the most
        // explicit attention shift there is: a still-parked earlier pass
        // lands now rather than racing the run it just triggered.
        self.drafting = false;
        self.flush_deferred_pass(cx);
        // Scope is manuscript-relative even when the document has a compost
        // rail. A selected passage is the target; neighboring paragraphs are
        // context only. With no selection the whole piece is eligible up to
        // the deliberate cost/quality ceiling — never a silent prefix.
        let manuscript = self.doc.manuscript_slice().0;
        let mrange = self.doc.manuscript_char_range();
        // A queued pass can start while the past is on the page, and the
        // selection there counts in that text.
        let selected = if self.history_preview.is_some() {
            self.strip.saved_sel.clone().unwrap_or(0..0)
        } else {
            self.selected_range.clone()
        };
        let had_selection = !selected.is_empty();
        let selection = if !had_selection {
            None
        } else {
            let rope = self.doc.rope();
            let start = rope.byte_to_char(selected.start.min(rope.len_bytes()));
            let end = rope.byte_to_char(selected.end.min(rope.len_bytes()));
            let start = start.max(mrange.start).min(mrange.end);
            let end = end.max(start).min(mrange.end);
            (start < end).then(|| (start - mrange.start)..(end - mrange.start))
        };
        if had_selection && selection.is_none() {
            self.ai.status = Some(AiStatus::Error {
                title: "The editor reads manuscript passages".into(),
                detail: "Select text in the manuscript and ask again.".into(),
                recovery: AiRecovery::ManuscriptSelection,
            });
            cx.notify();
            return;
        }
        let scope = match strop_core::diagnose::prompt_scope(&manuscript, selection) {
            Ok(scope) => scope,
            Err(error) => {
                self.ai.status = Some(AiStatus::Error {
                    title: "This is too long for one editor read".into(),
                    detail: format!("{error}. Select a shorter passage for now."),
                    recovery: AiRecovery::DismissOnly,
                });
                cx.notify();
                return;
            }
        };
        let target_language = self.resolved_ai_language(&manuscript);
        let max_tokens = output_token_budget(&kind, &target_language.code);
        // The staleness snapshot: the revision this read is asked against.
        // Integration compares it to the revision THEN — a "draft changed"
        // verdict without an actual change in between is a fabrication.
        let base_revision = self.doc.revision();
        self.ai.generation += 1;
        let generation = self.ai.generation;
        self.ai.worker_active = true;
        self.ai.status = Some(AiStatus::Running {
            label: format!("{} · {}", kind.run_label(), ai.model),
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let api_key = ai.resolved_api_key();
            let base_url = ai.base_url.clone();
            let model = ai.model.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let client = strop_core::llm::LlmClient::new(&base_url, &api_key, &model);
                    // The pinned kind picks the prompt; a Diagnostic carries its
                    // own depth (so `system_prompt` never falls through to line).
                    let system = match &kind {
                        PassKind::Believing => strop_core::diagnose::believing_system_prompt(),
                        PassKind::Doubting => strop_core::diagnose::doubting_system_prompt(),
                        PassKind::Diagnostic(mode) => strop_core::diagnose::system_prompt(mode),
                    };
                    let user = strop_core::diagnose::user_prompt_scoped(
                        &scope.target,
                        &scope.context_before,
                        &scope.context_after,
                        &target_language.prompt_name,
                    );
                    let schema = strop_core::diagnose::response_schema(kind.mode_str());
                    let response = client
                        .chat_structured(&system, &user, max_tokens, &schema)
                        .map_err(AiFailure::Llm)?;
                    if let Some(refusal) = &response.refusal {
                        return Err(AiFailure::Refusal(refusal.clone()));
                    }
                    match response.finish_reason.as_deref() {
                        Some("length") => {
                            return Err(AiFailure::Truncated {
                                message: "the provider stopped at its output limit".into(),
                                whole_manuscript: scope.whole_manuscript,
                            });
                        }
                        Some("content_filter") => {
                            return Err(AiFailure::Refusal(
                                "the provider's content filter stopped the reply".into(),
                            ));
                        }
                        Some("stop") | None => {}
                        Some(reason) => {
                            return Err(AiFailure::Parse(format!(
                                "the completion ended with finish reason {reason}"
                            )));
                        }
                    }
                    let report = match strop_core::diagnose::parse_for(
                        &response.content,
                        kind.mode_str(),
                    ) {
                        Ok(report) => report,
                        Err(error) => return Err(AiFailure::Parse(error)),
                    };
                    if report.diagnoses.is_empty() && !report.rejected.is_empty() {
                        return Err(AiFailure::Parse(
                            strop_core::diagnose::rejection_summary(&report),
                        ));
                    }
                    let rejected = report.rejected.len();
                    let diagnoses = report.diagnoses;
                    let log = crate::ai_log::PassLog {
                        t_unix_ms: crate::ai_log::now_ms(),
                        provider: crate::ai_log::provider_host(&base_url),
                        model,
                        pass: kind.mode_str().to_owned(),
                        scope: if scope.whole_manuscript {
                            "whole".to_owned()
                        } else {
                            "selection".to_owned()
                        },
                        target_chars: scope.target.chars().count(),
                        finish_reason: response.finish_reason,
                        prompt_tokens: response.usage.prompt_tokens,
                        completion_tokens: response.usage.completion_tokens,
                        retries: response.retries,
                        latency_ms: response.latency_ms,
                        request_id: response.request_id,
                        accepted: diagnoses.len(),
                        rejected,
                        language: target_language.code,
                        language_source: target_language.source.as_str().to_owned(),
                        language_confidence: target_language.confidence,
                        language_reliable: target_language.reliable,
                    };
                    Ok(CompletedAiPass {
                        diagnoses,
                        rejected,
                        scope,
                        log,
                        base_revision,
                    })
                })
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                editor.ai.worker_active = false;
                if editor.ai.generation != generation {
                    if let Some(queued) = editor.ai.queued.take() {
                        editor.run_pass(queued, cx);
                    } else {
                        cx.notify();
                    }
                    return; // cancelled or superseded — drop silently
                }
                match result {
                    Ok(completed) => {
                        crate::ai_log::record(&completed.log);
                        editor.deliver_pass_report(
                            completed.diagnoses,
                            completed.rejected,
                            Some(completed.scope),
                            completed.base_revision,
                            generation,
                            cx,
                        )
                    }
                    Err(failure) => {
                        crate::ai_log::record_failure(&crate::ai_log::FailureLog {
                            t_unix_ms: crate::ai_log::now_ms(),
                            provider: crate::ai_log::provider_host(
                                &editor.config.ai.base_url,
                            ),
                            model: &editor.config.ai.model,
                            pass: editor.ai.last_pass.mode_str(),
                            failure: failure.kind(),
                        });
                        editor.ai.status = Some(failure.into_status(
                            &editor.config.ai.base_url,
                            &editor.config.ai.model,
                        ));
                    }
                }
                if let Some(queued) = editor.ai.queued.take() {
                    editor.run_pass(queued, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn cancel_ai_run(&mut self, _: &CancelAiRun, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        self.cancel_ai_run_inner(cx);
    }

    pub(super) fn cancel_ai_run_inner(&mut self, cx: &mut Context<Self>) {
        // UI-level cancel: the response of the abandoned generation is
        // ignored when it lands (no need to abort the request itself).
        // A parked deferral dies with its generation too (flush checks it),
        // but drop it eagerly so nothing lingers.
        self.ai.generation += 1;
        self.ai.status = None;
        self.ai.empty_result = None;
        self.ai.pending = None;
        self.ai.deferred = None;
        self.ai.queued = None;
        cx.notify();
    }

    /// Is the writer inside a live typing burst right now? True while the
    /// last real buffer edit is younger than `TYPING_LULL`. This one predicate
    /// is the entire "when may AI results land" model — no gaze tracking, no
    /// idle timers, no modes: prose recently changed ⇒ hold; still ⇒ land.
    pub(super) fn typing_burst_live(&self) -> bool {
        self.last_text_edit
            .is_some_and(|t| t.elapsed() < TYPING_LULL)
    }

    /// Integrate a completed pass into the document NOW: anchor the quotes
    /// against the current text and route its outcome to cards, recovery, or
    /// the editor control's zero-result state.
    /// The single landing site for both the direct path (results arrive in a
    /// lull) and the deferred path (flushed after a burst).
    pub(super) fn integrate_pass(
        &mut self,
        diagnoses: Vec<strop_core::diagnose::Diagnosis>,
        rejected: usize,
        scope: Option<strop_core::diagnose::PromptScope>,
        base_revision: u64,
        _generation: u64,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let count = diagnoses.len();
        // Read BEFORE this integration's own mutations: did the document
        // actually change between the ask and the landing? Only an actual
        // change may ever be blamed for ungroundable quotes.
        let doc_changed = self.doc.revision() != base_revision;
        // Anchor against the text as it is NOW — quotes
        // that no longer match are dropped.
        self.ai.diagnosis_pass += 1;
        let pass_id = self.ai.diagnosis_pass;
        let grounded = ground_diagnoses(&self.doc, diagnoses, scope.as_ref(), now, pass_id);
        let groundable = grounded.groundable;
        let context_grounded = grounded.context_grounded;
        let target_missing = grounded.target_missing;
        let annotations = grounded.annotations;
        let kept = annotations.len();
        self.doc.add_diagnoses(annotations);
        // The strip's veil: which read landed, when, how many queries.
        self.doc
            .journal_mut()
            .record_event(strop_core::journal::JournalEvent::Pass {
                t: strop_core::journal::now_ms(),
                mode: self.ai.last_pass.mode_str().to_owned(),
                cards: kept as u32,
            });
        self.mark_dirty();
        // The landed cards get one entrance fade (CARD_APPEAR); the marks
        // clear right after it finishes so nothing ever re-fades. Their ids
        // are exactly the open notes stamped with this pass.
        if kept > 0 {
            self.lane.appearing = self
                .doc
                .notes()
                .open()
                .filter(|n| n.pass_id == pass_id)
                .map(|n| n.id)
                .collect();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(CARD_APPEAR + Duration::from_millis(150))
                    .await;
                this.update(cx, |editor: &mut Editor, cx| {
                    editor.lane.appearing.clear();
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        match ai_landing(
            count,
            rejected,
            groundable,
            target_missing,
            kept,
            doc_changed,
            context_grounded,
        ) {
            AiLanding::Cards => {
                // The cards are the result. Malformed/stale sibling counts
                // remain in diagnostics; backend maintenance is not writer work.
                self.ai.status = None;
                self.ai.empty_result = None;
            }
            AiLanding::Invalid => {
                self.ai.empty_result = None;
                self.ai.status = Some(AiStatus::Error {
                    title: "The editor's reply could not be read".into(),
                    detail: "Try the read again. Operational details are in the AI diagnostics log."
                        .into(),
                    recovery: AiRecovery::Retry,
                });
            }
            AiLanding::Stale => {
                self.ai.empty_result = None;
                self.ai.status = Some(AiStatus::Error {
                    title: "The draft changed before the read landed".into(),
                    detail: "The old quotes were not attached to different text.".into(),
                    recovery: AiRecovery::ReadAgain,
                });
            }
            AiLanding::Unlanded => {
                // Verdict honesty: the revision did NOT change (or the
                // quotes only match context) — the failed grounding is the
                // read's, never the draft's. Short and factual; no advice.
                self.ai.empty_result = None;
                self.ai.status = Some(AiStatus::Error {
                    title: "The read did not land".into(),
                    detail: "The reply quoted text that is not in the passage it read.".into(),
                    recovery: AiRecovery::Retry,
                });
            }
            AiLanding::Empty => {
                // Structurally valid, normally completed, no rejected or
                // stale items, and no NEW cards. The control carries receipt.
                self.ai.status = None;
                self.ai.empty_result = Some(AiEmptyResult {
                    kind: self.ai.last_pass.clone(),
                    unacknowledged: true,
                });
            }
        }
        cx.notify();
    }

    /// The arrival gate — the ONE decision of the reveal clock. Mid-typing-
    /// burst, results WAIT: landing now would pop squiggles into the sentence
    /// being typed and re-pack the lane under the writer's eyes. The lull
    /// watcher integrates them the moment the burst ends; scroll or the door
    /// flush sooner. Held UN-anchored on purpose — quotes anchor against the
    /// text as it stands at reveal, not at arrival. In a lull (the common
    /// case: the writer asked and is waiting), results land immediately.
    pub(super) fn deliver_pass(
        &mut self,
        diagnoses: Vec<strop_core::diagnose::Diagnosis>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        // The seed/demo path has no run_pass snapshot; "asked against the
        // current revision" is the honest equivalent.
        let base_revision = self.doc.revision();
        self.deliver_pass_report(diagnoses, 0, None, base_revision, generation, cx);
    }

    pub(super) fn deliver_pass_report(
        &mut self,
        diagnoses: Vec<strop_core::diagnose::Diagnosis>,
        rejected: usize,
        scope: Option<strop_core::diagnose::PromptScope>,
        base_revision: u64,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if self.drafting || self.typing_burst_live() || self.cold_read.is_some() {
            // F7: the reveal clock holds in the reading room — a pass
            // completing mid-read parks; exit flushes it after the
            // suppressed surfaces restore.
            self.ai.deferred = Some(DeferredPass {
                diagnoses,
                rejected,
                scope,
                generation,
                base_revision,
            });
            // The provider call is complete. Ready outranks neither a real
            // worker nor an error, so clear Running before the button derives
            // its face; this also removes Cancel from a result that is already
            // safely parked for reveal.
            self.ai.status = None;
            self.watch_for_lull(cx);
        } else {
            self.integrate_pass(diagnoses, rejected, scope, base_revision, generation, cx);
        }
    }

    /// Land the parked pass, if its generation still stands. Called by the
    /// lull watcher and by the explicit attention shifts (scroll, the door) —
    /// any of them may fire first; the `take()` makes the flush idempotent.
    pub(super) fn flush_deferred_pass(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.ai.deferred.take() else {
            return;
        };
        if d.generation != self.ai.generation {
            return; // cancelled or superseded while parked
        }
        self.integrate_pass(d.diagnoses, d.rejected, d.scope, d.base_revision, d.generation, cx);
    }

    /// Poll (4×/s) until the typing burst ends, then flush the parked pass.
    /// Exits when the deferral is gone — flushed here, flushed by a scroll or
    /// the door, or dropped by a cancel — so at most one watcher does work,
    /// and a re-armed deferral just rides the loop that is already running.
    pub(super) fn watch_for_lull(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let done = this.update(cx, |editor: &mut Editor, cx| {
                    if editor.ai.deferred.is_none() {
                        return true;
                    }
                    // F7: the room holds results parked like a live burst
                    // does — the lull watcher waits it out; the exit flush
                    // usually lands them first.
                    if editor.drafting
                        || editor.typing_burst_live()
                        || editor.cold_read.is_some()
                    {
                        return false;
                    }
                    editor.flush_deferred_pass(cx);
                    true
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Run whatever pass was queued while the provider was being set up;
    /// defaults to a diagnosis if the queue is empty (the writer reached
    /// setup some other way — running the core feature is the right guess).
    pub(super) fn run_pending_pass(&mut self, cx: &mut Context<Self>) {
        let kind = self
            .ai.pending
            .take()
            .unwrap_or_else(|| PassKind::Diagnostic(self.effective_mode()));
        self.run_pass(kind, cx);
    }
}

/// A valid zero-query read, recorded at the AI subsystem's anchor control.
pub(super) struct AiEmptyResult {
    pub(super) kind: PassKind,
    pub(super) unacknowledged: bool,
}

pub(super) struct GroundedDiagnoses {
    pub(super) groundable: usize,
    /// Quotes that ground in the scope's CONTEXT but not the target: the
    /// model quoted its surroundings. Ungroundable — no card can anchor —
    /// but never staleness evidence: the text it quoted demonstrably exists.
    pub(super) context_grounded: usize,
    pub(super) target_missing: bool,
    pub(super) annotations: Vec<Annotation>,
}

/// Resolve and anchor one completed pass against the live document. Keeping
/// the compost base and selection offset in this single testable boundary
/// prevents either coordinate term from being lost during orchestration edits.
pub(super) fn ground_diagnoses(
    doc: &Document,
    diagnoses: Vec<strop_core::diagnose::Diagnosis>,
    scope: Option<&strop_core::diagnose::PromptScope>,
    created_unix: i64,
    pass_id: u64,
) -> GroundedDiagnoses {
    let base = doc.manuscript_base_char();
    let manuscript = doc.manuscript_slice().0;
    let resolved = scope.and_then(|scope| {
        strop_core::diagnose::resolve_target(&manuscript, scope)
    });
    let target_missing = scope.is_some() && resolved.is_none();
    let (target_start, target_text) = resolved.unwrap_or_else(|| {
        if scope.is_some() {
            (manuscript.chars().count(), String::new())
        } else {
            (0, manuscript.clone())
        }
    });
    // Lenient grounding, shared with the anchoring path (`anchor`'s
    // normalized fallback): models normalize apostrophes, collapse
    // whitespace runs and turn U+2028 into \n when quoting — none of which
    // is evidence the draft changed.
    let grounds = |haystack: &str, quote: &str| {
        strop_core::diagnose::anchor(haystack, quote, 0).is_some()
    };
    let groundable = diagnoses
        .iter()
        .filter(|diagnosis| grounds(&target_text, &diagnosis.quote))
        .count();
    let context_grounded = scope.map_or(0, |scope| {
        diagnoses
            .iter()
            .filter(|d| {
                !grounds(&target_text, &d.quote)
                    && (grounds(&scope.context_before, &d.quote)
                        || grounds(&scope.context_after, &d.quote))
            })
            .count()
    });
    let target_doc_start = base + target_start;
    let target_doc_end = target_doc_start + target_text.chars().count();
    let mut existing = Annotations::default();
    for note in doc.notes().notes() {
        if note.range.start >= target_doc_start && note.range.start <= target_doc_end {
            let mut note = note.clone();
            note.range = (note.range.start - target_doc_start)
                ..(note.range.end.min(target_doc_end) - target_doc_start);
            existing.push(note);
        }
    }
    let mut annotations = strop_core::diagnose::to_annotations(
        &target_text,
        diagnoses,
        &existing,
        created_unix,
        pass_id,
    );
    for annotation in &mut annotations {
        annotation.range.start += target_doc_start;
        annotation.range.end += target_doc_start;
    }
    GroundedDiagnoses {
        groundable,
        context_grounded,
        target_missing,
        annotations,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AiLanding {
    Cards,
    Empty,
    Stale,
    /// Nothing grounded, but the draft is NOT to blame: the revision never
    /// changed between ask and landing (or the quotes only match context).
    /// The failure is the read's — a different card than Stale.
    Unlanded,
    Invalid,
}

pub(super) fn ai_landing(
    accepted: usize,
    rejected: usize,
    groundable: usize,
    target_missing: bool,
    kept: usize,
    doc_changed: bool,
    context_grounded: usize,
) -> AiLanding {
    if kept > 0 {
        AiLanding::Cards
    } else if rejected > 0 {
        AiLanding::Invalid
    } else if accepted > 0 && (target_missing || groundable == 0) {
        // "The draft changed" requires the draft to have CHANGED — and a
        // quote that grounds in the context paragraphs proves the model
        // read real text, so it never counts as staleness evidence either.
        if doc_changed && context_grounded == 0 {
            AiLanding::Stale
        } else {
            AiLanding::Unlanded
        }
    } else {
        AiLanding::Empty
    }
}

/// Recovery verbs for a persistent failure card. The enum makes it
/// impossible for an unrelated Set up or Retry button to leak onto every
/// error merely because every error shares one visual surface.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum AiRecovery {
    /// Authentication/configuration must change before another useful call.
    Setup,
    /// A transient provider/network/contract failure can repeat the last read.
    Retry,
    /// The manuscript changed before quotes could be grounded; rerun afresh.
    ReadAgain,
    /// Scope/refusal/truncation has no truthful automatic remedy in 0.2.
    DismissOnly,
    /// A selection in Scraps can return through the existing travel verb.
    ManuscriptSelection,
    /// Saving the detected local provider can repeat the exact write.
    RetryLocal(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AiRecoveryAction {
    Setup,
    Retry,
    ReadAgain,
    RetryLocal,
    ReturnToManuscript,
    Dismiss,
}

pub(super) fn ai_recovery_actions(recovery: &AiRecovery) -> &'static [AiRecoveryAction] {
    use AiRecoveryAction::*;
    match recovery {
        AiRecovery::Setup => &[Setup, Dismiss],
        AiRecovery::Retry => &[Retry, Dismiss],
        AiRecovery::ReadAgain => &[ReadAgain, Dismiss],
        AiRecovery::DismissOnly => &[Dismiss],
        AiRecovery::ManuscriptSelection => &[ReturnToManuscript, Dismiss],
        AiRecovery::RetryLocal(_) => &[RetryLocal, Setup, Dismiss],
    }
}

/// AI request state. Running state is read by the editor button/menu; only
/// setup and actionable failures render as the conservative 0.2 recovery
/// card. Successful results never become generic margin notifications.
pub(super) enum AiStatus {
    /// No provider configured: the empty state teaches setup. `local_model`
    /// is filled by the background Ollama probe — when present, the card
    /// offers a one-click, key-free, fully-local first pass (the cliff is
    /// gone for anyone running a local model).
    NeedsSetup { local_model: Option<String> },
    Running {
        label: String,
    },
    /// Persistent until dismissed, retried, or superseded.
    Error {
        title: String,
        detail: String,
        recovery: AiRecovery,
    },
}

/// App-side failure classes; the card copy names what failed and the
/// next action, never a bare status code.
pub(super) enum AiFailure {
    Llm(strop_core::llm::LlmError),
    Refusal(String),
    Truncated {
        message: String,
        whole_manuscript: bool,
    },
    Parse(String),
}

impl AiFailure {
    pub(super) fn kind(&self) -> &'static str {
        use strop_core::llm::LlmError as E;
        match self {
            Self::Llm(E::Auth(_)) => "authentication",
            Self::Llm(E::RateLimited(_)) => "rate_limit",
            Self::Llm(E::Request(_)) => "request",
            Self::Llm(E::Provider(_)) => "provider",
            Self::Llm(E::Network(_)) => "network",
            Self::Llm(E::Shape(_)) => "response_shape",
            Self::Refusal(_) => "refusal",
            Self::Truncated { .. } => "output_length",
            Self::Parse(_) => "diagnosis_contract",
        }
    }

    pub(super) fn into_status(self, base_url: &str, model: &str) -> AiStatus {
        use strop_core::llm::LlmError as E;
        let host = host_of(base_url);
        let (title, detail, recovery) = match self {
            Self::Llm(E::Auth(m)) => (
                format!("{host} rejected the API key"),
                m,
                AiRecovery::Setup,
            ),
            Self::Llm(E::RateLimited(m)) => {
                (
                    format!("Rate limited by {host} — try again in a moment"),
                    m,
                    AiRecovery::Retry,
                )
            }
            Self::Llm(E::Request(m)) => (
                format!("{host} rejected this read"),
                m,
                AiRecovery::Setup,
            ),
            Self::Llm(E::Provider(m)) => (
                format!("{host} returned an error"),
                m,
                AiRecovery::Retry,
            ),
            Self::Llm(E::Network(m)) => (
                format!("Couldn't reach {host}"),
                m,
                AiRecovery::Retry,
            ),
            Self::Llm(E::Shape(m)) => (
                format!("Unusable reply from {model}"),
                m,
                AiRecovery::Retry,
            ),
            Self::Refusal(m) => (
                format!("{model} declined this read"),
                m,
                AiRecovery::DismissOnly,
            ),
            Self::Truncated { message, whole_manuscript } => {
                let detail = if whole_manuscript {
                    format!(
                        "{message}. The whole-piece reply was too long; select the passage you most want read before asking again."
                    )
                } else {
                    format!(
                        "{message}. Select a shorter passage before asking again."
                    )
                };
                (
                    format!("{model}'s reply ended before it was complete"),
                    detail,
                    AiRecovery::DismissOnly,
                )
            }
            Self::Parse(m) => (
                format!("{model} replied, but the diagnosis could not be read"),
                m,
                AiRecovery::Retry,
            ),
        };
        AiStatus::Error {
            title,
            detail,
            recovery,
        }
    }
}

/// Of the lane's diagnoses `(id, pass_id)`, the ones past the full-size budget:
/// keep the newest `cap` (highest pass_id, then id) full, the rest recede to
/// one-line cards. Pure, so the budget policy is unit-testable without a frame.
pub(super) fn oldest_beyond_cap(surfaced: &[(u64, u64)], cap: usize) -> std::collections::HashSet<u64> {
    if surfaced.len() <= cap {
        return std::collections::HashSet::new();
    }
    let mut v = surfaced.to_vec();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    v.into_iter().skip(cap).map(|(id, _)| id).collect()
}

/// The door (DESIGN §4.4): does this open note surface as a margin card right
/// now? Writer notes always do; a diagnosis is hidden while drafting, and a
/// copy-level one is held back while a developmental one is still open (the
/// mandatory altitude order). The held-back ones surface as the rail's count.
pub(super) fn note_surfaces(kind: NoteKind, level: &str, drafting: bool, has_dev: bool) -> bool {
    kind != NoteKind::Diagnosis || (!drafting && (!has_dev || level != "copy"))
}

/// The editor menu's copy-row gate (impl 04 §0), pure so its RELEASE is unit-
/// tested: gated iff any OPEN diagnosis sits at the developmental level. Keyed
/// off the same signal as `note_surfaces`'s copy-hold, so the request gate and
/// the result hold can never disagree. Releases the instant the last
/// developmental query closes — no pass re-run.
pub(super) fn copy_gate_active<'a>(open_notes: impl Iterator<Item = (NoteKind, &'a str)>) -> bool {
    open_notes.filter(|(k, _)| *k == NoteKind::Diagnosis).any(|(_, level)| level == "developmental")
}

impl Editor {
    pub(super) fn ai_recovery_visible(&self) -> bool {
        matches!(self.ai.status, Some(AiStatus::NeedsSetup { .. } | AiStatus::Error { .. }))
    }

    /// The conservative 0.2 setup/recovery exception. Running, successful,
    /// and empty-result state live on the editor control/menu; this surface
    /// exists only when the writer has a truthful remediation action.
    pub(super) fn render_ai_status(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !matches!(self.ai.status, Some(AiStatus::NeedsSetup { .. } | AiStatus::Error { .. })) {
            return None;
        }
        let fits = self.margin_fits(window);
        // At narrow widths writer-owned bottom fields and the history strip
        // win. The persistent recovery state remains on the editor button and
        // reappears when that deliberate surface closes; no timer is spent.
        if !fits
            && (self.focus.input().is_some()
                || self.alt_input.is_some()
                || self.strip.open
                || self.narrow_notes_open
                || !self.visible_footnotes().0.is_empty())
        {
            return None;
        }
        let (left, width) = if fits {
            let col_right = self.column_right(window);
            (col_right + MARGIN_GAP + 8., MARGIN_WIDTH - 8.)
        } else {
            (0., 0.)
        };
        let card = move |bg: u32| {
            if fits {
                div()
                    .absolute()
                    .top(px(BAR_HEIGHT + 8.))
                    .left(px(left))
                    .w(px(width))
                    .h(px(AI_RECOVERY_WIDE_H))
                    .overflow_hidden()
                    .rounded(px(6.))
                    .flex_col()
            } else {
                // Footer chips keep their own 30px band. Other bottom owners
                // suppress this card above, so paint order never hides actions.
                div()
                    .absolute()
                    .bottom(px(34.))
                    .left_0()
                    .right_0()
                    .max_h(px(210.))
                    .border_t_1()
                    .flex_col()
            }
            .p(px(10.))
            .bg(rgb(bg))
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .font_family("PT Serif")
            .text_size(px(12.))
            .text_color(rgb(TEXT_COLOR))
            .flex()
            .gap(px(6.))
        };
        let action_button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(2.))
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(RULE_COLOR))
                .cursor(CursorStyle::PointingHand)
                .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                .text_size(px(11.))
                .child(label)
        };
        Some(match self.ai.status.as_ref() {
            Some(AiStatus::NeedsSetup { local_model }) => {
                let base = card(CARD_BG);
                match local_model.clone() {
                    Some(model) => base
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .child("A local model is ready"),
                        )
                        .child(div().text_color(rgb(MUTED_COLOR)).child(format!(
                            "{model} · this machine · no account · text stays local",
                        )))
                        .child(
                            div()
                                .mt_auto()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    action_button("ai-use-local", "Run with this model")
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                editor.use_local_model(model.clone(), cx);
                                            }),
                                        ),
                                )
                                .child(action_button("ai-setup", "Other provider…").on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        editor.open_ai_settings(&OpenAiSettings, window, cx);
                                    }),
                                ))
                                .child(action_button("ai-setup-dismiss", "Dismiss").on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        editor.cancel_ai_run(&CancelAiRun, window, cx);
                                    }),
                                )),
                        )
                        .into_any_element(),
                    None => base
                        .child(div().font_weight(FontWeight::BOLD).child("The editor needs a model"))
                        .child(
                            div().text_color(rgb(MUTED_COLOR)).child(
                                "Choose an OpenAI-compatible provider. Text is sent only when \
                                 you ask for a read.",
                            ),
                        )
                        .child(
                            div()
                                .mt_auto()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(action_button("ai-setup", "Set up…").on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        editor.open_ai_settings(&OpenAiSettings, window, cx);
                                    }),
                                ))
                                .child(action_button("ai-setup-dismiss", "Dismiss").on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        editor.cancel_ai_run(&CancelAiRun, window, cx);
                                    }),
                                )),
                        )
                        .into_any_element(),
                }
            }
            Some(AiStatus::Error { title, detail, recovery }) => {
                let mut actions = Vec::new();
                for action in ai_recovery_actions(recovery) {
                    let button = match action {
                        AiRecoveryAction::Setup => action_button("ai-err-config", "Set up…")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    editor.ai.pending = Some(editor.ai.last_pass.clone());
                                    editor.open_ai_settings(&OpenAiSettings, window, cx);
                                }),
                            ),
                        AiRecoveryAction::Retry => action_button("ai-err-retry", "Retry")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.ai.status = None;
                                    let kind = editor.ai.last_pass.clone();
                                    editor.run_pass(kind, cx);
                                }),
                            ),
                        AiRecoveryAction::ReadAgain => action_button("ai-err-read", "Read again")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.ai.status = None;
                                    let kind = editor.ai.last_pass.clone();
                                    editor.run_pass(kind, cx);
                                }),
                            ),
                        AiRecoveryAction::RetryLocal => {
                            let AiRecovery::RetryLocal(model) = recovery else {
                                unreachable!("local action belongs to local recovery")
                            };
                            let model = model.clone();
                            action_button("ai-err-local", "Try saving again").on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.use_local_model(model.clone(), cx);
                                }),
                            )
                        }
                        AiRecoveryAction::ReturnToManuscript => {
                            action_button("ai-err-manuscript", "Return to manuscript")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        |editor, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            editor.ai.status = None;
                                            editor.scraps_travel(&ScrapsTravel, window, cx);
                                        },
                                    ),
                                )
                        }
                        AiRecoveryAction::Dismiss => action_button("ai-err-dismiss", "Dismiss")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    editor.cancel_ai_run(&CancelAiRun, window, cx);
                                }),
                            ),
                    };
                    actions.push(button.into_any_element());
                }
                card(0xFAF0EC)
                    .child(div().font_weight(FontWeight::BOLD).child(title.clone()))
                    .when(!detail.is_empty(), |d| {
                        d.child(
                            div()
                                .id("ai-error-detail")
                                .max_h(px(84.))
                                .overflow_y_scroll()
                                .text_color(rgb(MUTED_COLOR))
                                .text_size(px(11.))
                                .child(detail.clone()),
                        )
                    })
                    .child(
                        div()
                            .mt_auto()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(actions),
                    )
                    .into_any_element()
            }
            _ => unreachable!("non-recovery AI state returned above"),
        })
    }
}
