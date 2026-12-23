//! Choosing a provider and a model, and testing that it answers.

use super::*;

impl Editor {
    /// Background probe for a local OpenAI-compatible model (Ollama's
    /// default port). Reuses `list_models` — connection-refused returns
    /// instantly when nothing is listening, so the cost on machines
    /// without it is negligible. On success it upgrades the live
    /// NeedsSetup card to offer a key-free, fully-local first pass.
    pub(super) fn probe_local_model(&mut self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let client = strop_core::llm::LlmClient::new(LOCAL_OLLAMA_URL, "ollama", "");
                    client.list_models().ok().and_then(pick_local_model)
                })
                .await;
            let Some(model) = found else { return };
            this.update(cx, |editor: &mut Editor, cx| {
                // Only if the writer is still looking at the same unfulfilled
                // setup card (not cancelled, not already configured/running).
                if editor.ai.generation == generation
                    && matches!(editor.ai.status, Some(AiStatus::NeedsSetup { .. }))
                {
                    editor.ai.status = Some(AiStatus::NeedsSetup {
                        local_model: Some(model),
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// One-click local path: point the config at Ollama, then run the pass
    /// the writer already asked for. No key, no signup, no leaving the app —
    /// and the manuscript never leaves the machine.
    pub(super) fn use_local_model(&mut self, model: String, cx: &mut Context<Self>) {
        match crate::config::save_ai(LOCAL_OLLAMA_URL, None, &model) {
            Ok(_) => {
                self.config = crate::config::load();
                self.ai.status = None;
                self.run_pending_pass(cx);
            }
            Err(e) => {
                self.ai.status = Some(AiStatus::Error {
                    title: "Couldn't save the local provider".to_owned(),
                    detail: e,
                    recovery: AiRecovery::RetryLocal(model),
                });
                cx.notify();
            }
        }
    }

    /// Guided config-file escape hatch: ensure the commented template exists
    /// and open it. The opened editor is its own receipt; the template carries
    /// its instructions.
    pub(super) fn open_ai_config(&mut self, _: &OpenAiConfig, _: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        let path = crate::config::write_template_if_missing();
        crate::files::open_external(&path);
        cx.notify();
    }

    /// The palette's legacy Test command now routes into the owning settings
    /// form and reports Running/OK/Failed inline there.
    pub(super) fn test_ai_connection(
        &mut self,
        _: &TestAiConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        self.open_ai_settings(&OpenAiSettings, window, cx);
        if self.ai_settings.is_some() {
            self.ai_settings_test(cx);
        }
    }

    /// The AI settings panel (F4): the in-app surface for the core
    /// onboarding task. Prefilled from config.toml; Save writes back
    /// through toml_edit, so the file stays the storage and hand edits
    /// stay respected (DESIGN §0 directive 3).
    pub(super) fn open_ai_settings(&mut self, _: &OpenAiSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.cr_guard(cx) {
            return; // the reading room refuses with the pulse (F4 belt 2)
        }
        if self.ai_settings.is_some() {
            return;
        }
        let cfg = crate::config::load();
        let base_url = cx.new(|cx| TextField::settings(cx, cfg.ai.base_url.clone(), false));
        let api_key = cx.new(|cx| TextField::settings(cx, cfg.ai.api_key.clone(), true));
        let model = cx.new(|cx| TextField::settings(cx, cfg.ai.model.clone(), false));
        for input in [&base_url, &api_key, &model] {
            cx.subscribe_in(
                input,
                window,
                |editor, _, event: &TextFieldEvent, window, cx| match event {
                    TextFieldEvent::Commit(_) => editor.ai_settings_commit(cx),
                    TextFieldEvent::Cancel => editor.close_ai_settings(window, cx),
                },
            )
            .detach();
        }
        // Typing in the model field re-filters the list live.
        cx.observe(&model, |editor, _, cx| {
            if let Some(panel) = &mut editor.ai_settings {
                panel.selected = 0;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&base_url, |_, _, cx| cx.notify()).detach();
        cx.observe(&api_key, |_, _, cx| cx.notify()).detach();
        let focus = base_url.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        self.ai_settings = Some(AiSettings {
            base_url,
            api_key,
            model,
            test: AiSettingsTest::Idle,
            models: Vec::new(),
            selected: 0,
            models_note: None,
        });
        cx.notify();
    }

    pub(super) fn close_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_settings = None;
        self.ai_settings_generation += 1; // drop in-flight test/list replies
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// (base_url, api_key, model) as currently typed, trimmed.
    pub(super) fn ai_settings_values(&self, cx: &Context<Self>) -> Option<(String, String, String)> {
        let panel = self.ai_settings.as_ref()?;
        Some((
            panel.base_url.read(cx).content.trim().to_owned(),
            panel.api_key.read(cx).content.trim().to_owned(),
            panel.model.read(cx).content.trim().to_owned(),
        ))
    }

    /// Models matching the model field (case-insensitive substring);
    /// empty field = the whole list.
    pub(super) fn ai_settings_filtered(&self, cx: &Context<Self>) -> Vec<String> {
        let Some(panel) = self.ai_settings.as_ref() else {
            return Vec::new();
        };
        let query = panel.model.read(cx).content.trim().to_lowercase();
        panel
            .models
            .iter()
            .filter(|m| query.is_empty() || m.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    /// Enter in any panel field: pick from the visible model list if it
    /// still offers something new; otherwise run the test call.
    pub(super) fn ai_settings_commit(&mut self, cx: &mut Context<Self>) {
        let filtered = self.ai_settings_filtered(cx);
        let Some(panel) = &mut self.ai_settings else {
            return;
        };
        if let Some(pick) = filtered.get(panel.selected.min(filtered.len().saturating_sub(1))) {
            let already = panel.model.read(cx).content.trim() == pick.as_str();
            if !already {
                let pick = pick.clone();
                panel.model.update_checked(cx, |input, cx| {
                    input.content = pick;
                    cx.notify();
                });
                cx.notify();
                return;
            }
        }
        self.ai_settings_test(cx);
    }

    pub(super) fn settings_up(&mut self, _: &SettingsUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.ai_settings {
            panel.selected = panel.selected.saturating_sub(1);
            cx.notify();
        }
    }

    pub(super) fn settings_down(&mut self, _: &SettingsDown, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.ai_settings_filtered(cx).len();
        if let Some(panel) = &mut self.ai_settings
            && len > 0
        {
            panel.selected = (panel.selected + 1).min(len - 1);
            cx.notify();
        }
    }

    /// [Test]: the same 1-token chat as Test AI Connection, but against
    /// the values typed in the form (not yet saved), reported inline.
    pub(super) fn ai_settings_test(&mut self, cx: &mut Context<Self>) {
        let Some((base_url, key, model)) = self.ai_settings_values(cx) else {
            return;
        };
        let Some(panel) = &mut self.ai_settings else {
            return;
        };
        if base_url.is_empty() || model.is_empty() {
            panel.test = AiSettingsTest::Failed {
                message: "base URL and model are both needed for a test call".into(),
            };
            cx.notify();
            return;
        }
        panel.test = AiSettingsTest::Running;
        self.ai_settings_generation += 1;
        let generation = self.ai_settings_generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let api_key = resolved_key(&key);
            let result = cx
                .background_executor()
                .spawn(async move {
                    let client = strop_core::llm::LlmClient::new(&base_url, &api_key, &model);
                    let started = std::time::Instant::now();
                    client
                        .chat("Reply with exactly: ok", "ok?", 16)
                        .map(|_| started.elapsed().as_millis() as u64)
                })
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                if editor.ai_settings_generation != generation {
                    return;
                }
                let (base_url, model) = match editor.ai_settings_values(cx) {
                    Some((b, _, m)) => (b, m),
                    None => return,
                };
                match result {
                    Ok(ms) => {
                        if let Some(panel) = &mut editor.ai_settings {
                            panel.test = AiSettingsTest::Ok { ms };
                        }
                        // A provider that just answered can also tell us
                        // what it serves: refresh the picker for free.
                        editor.ai_settings_list_models(cx);
                    }
                    Err(e) => {
                        let AiStatus::Error { title, detail, .. } =
                            AiFailure::Llm(e).into_status(&base_url, &model)
                        else {
                            unreachable!("into_status always errors")
                        };
                        if let Some(panel) = &mut editor.ai_settings {
                            panel.test = AiSettingsTest::Failed {
                                message: if detail.is_empty() {
                                    title
                                } else {
                                    format!("{title} — {detail}")
                                },
                            };
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A provider chip was clicked: drop its base URL into the field, clear
    /// stale test state, and — for the local provider, which needs no key —
    /// list its models straight away so the writer can pick and go.
    pub(super) fn ai_settings_pick_provider(&mut self, base_url: &'static str, list: bool, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.ai_settings else {
            return;
        };
        panel.test = AiSettingsTest::Idle;
        if !base_url.is_empty() {
            panel.base_url.update_checked(cx, |input, cx| {
                input.content = base_url.to_owned();
                cx.notify();
            });
        }
        if list {
            self.ai_settings_list_models(cx);
        }
        cx.notify();
    }

    /// [List models]: GET {base}/models on the background executor; the
    /// result is the pickable, filterable list (Open WebUI's flow).
    pub(super) fn ai_settings_list_models(&mut self, cx: &mut Context<Self>) {
        let Some((base_url, key, _)) = self.ai_settings_values(cx) else {
            return;
        };
        let Some(panel) = &mut self.ai_settings else {
            return;
        };
        if base_url.is_empty() {
            panel.models_note = Some("base URL is needed to list models".into());
            cx.notify();
            return;
        }
        panel.models_note = Some("fetching model list…".into());
        self.ai_settings_generation += 1;
        let generation = self.ai_settings_generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let api_key = resolved_key(&key);
            let result = cx
                .background_executor()
                .spawn(async move {
                    let client = strop_core::llm::LlmClient::new(&base_url, &api_key, "");
                    client.list_models()
                })
                .await;
            this.update(cx, |editor: &mut Editor, cx| {
                if editor.ai_settings_generation != generation {
                    return;
                }
                let Some(panel) = &mut editor.ai_settings else {
                    return;
                };
                match result {
                    Ok(models) if models.is_empty() => {
                        panel.models = Vec::new();
                        panel.models_note = Some("the provider returned an empty list".into());
                    }
                    Ok(models) => {
                        panel.models = models;
                        panel.selected = 0;
                        panel.models_note = None;
                    }
                    Err(e) => {
                        panel.models_note = Some(format!("couldn't list models: {e}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// [Save] / ctrl-enter: validate and write through toml_edit (comments and
    /// unknown keys survive), then close. The changed editor control is the
    /// receipt; incomplete settings remain inline instead of closing as success.
    pub(super) fn save_ai_settings(&mut self, _: &SaveAiSettings, window: &mut Window, cx: &mut Context<Self>) {
        let Some((base_url, key, model)) = self.ai_settings_values(cx) else {
            return;
        };
        if base_url.is_empty() || model.is_empty() {
            if let Some(panel) = &mut self.ai_settings {
                panel.test = AiSettingsTest::Failed {
                    message: "base URL and model are both needed before saving".into(),
                };
            }
            cx.notify();
            return;
        }
        // STROP_API_KEY wins over the file; never write a key the
        // environment is already supplying (the panel says so too).
        let key_from_env = env_key_set();
        let api_key = (!key_from_env).then_some(key.as_str());
        match crate::config::save_ai(&base_url, api_key, &model) {
            Ok(_) => {
                self.config = crate::config::load();
                self.close_ai_settings(window, cx);
                self.ai.generation += 1;
                // The whole point of setup was to run a pass — so if one was
                // queued (the writer pressed ctrl-shift-d, hit the wall, and
                // came here), answer it now instead of making them re-ask.
                if self.config.ai.configured() && self.ai.pending.is_some() {
                    self.run_pending_pass(cx);
                } else {
                    self.ai.status = None;
                }
            }
            Err(e) => {
                if let Some(panel) = &mut self.ai_settings {
                    panel.test = AiSettingsTest::Failed { message: e };
                }
            }
        }
        cx.notify();
    }

    /// The AI settings panel (DESIGN §2-ai, F4): centered in-surface
    /// overlay like the keyboard map — backdrop, esc/click-out closes.
    /// Form + async test with inline states + pickable /models list; the
    /// config file stays the storage (Save writes through toml_edit).
    pub(super) fn render_ai_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.ai_settings.as_ref().expect("ai settings open");
        let key_from_env = env_key_set();
        let filtered = self.ai_settings_filtered(cx);
        let selected = panel.selected.min(filtered.len().saturating_sub(1));
        let has_models = !panel.models.is_empty();
        let models_note = panel.models_note.clone();

        let label = |text: &'static str| {
            div()
                .text_size(px(10.))
                .text_color(rgb(MUTED_COLOR))
                .child(text.to_uppercase())
        };
        let helper = |text: String| {
            div()
                .text_size(px(10.5))
                .text_color(rgb(MUTED_COLOR))
                .child(text)
        };
        let button = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .px(px(10.))
                .py(px(3.))
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(RULE_COLOR))
                .cursor(CursorStyle::PointingHand)
                .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                .text_size(px(12.))
                .child(text)
        };
        // Inline feedback, never a margin card while the panel is open.
        let status_line = match &panel.test {
            AiSettingsTest::Idle => None,
            AiSettingsTest::Running => Some(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED_COLOR))
                    .child("testing…"),
            ),
            // ✓ / ✗ glyphs carry the pass/fail distinction without relying on
            // color (WCAG 1.4.1); failure wears the reserved ERROR red.
            AiSettingsTest::Ok { ms } => Some(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0x4F7A4A))
                    .child(format!("✓ OK · {ms}ms")),
            ),
            AiSettingsTest::Failed { message } => Some(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(ERROR))
                    .child(format!("✗ {message}")),
            ),
        };
        let mut model_list = div()
            .id("ai-models-list")
            .max_h(px(170.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .border_1()
            .border_color(rgb(RULE_COLOR))
            .rounded(px(4.));
        for (ix, m) in filtered.iter().enumerate() {
            let model_id = m.clone();
            model_list = model_list.child(
                div()
                    .id(("ai-model-row", ix))
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(12.))
                    .cursor(CursorStyle::PointingHand)
                    .when(ix == selected, |d| d.bg(rgba(0x1A1A1812u32)))
                    .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if let Some(panel) = &editor.ai_settings {
                                let m = model_id.clone();
                                panel.model.update_checked(cx, |input, cx| {
                                    input.content = m;
                                    cx.notify();
                                });
                            }
                            cx.notify();
                        }),
                    )
                    .child(m.clone()),
            );
        }
        let focus_field = |which: usize| {
            cx.listener(move |editor: &mut Editor, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if let Some(panel) = &editor.ai_settings {
                    let field = [&panel.base_url, &panel.api_key, &panel.model][which];
                    let handle = field.read(cx).focus_handle.clone();
                    window.focus(&handle, cx);
                }
            })
        };

        div()
            .absolute()
            .inset_0()
            .bg(rgba(0x1A1A1830u32))
            .flex()
            .items_center()
            .justify_center()
            .on_action(cx.listener(Self::settings_up))
            .on_action(cx.listener(Self::settings_down))
            .on_action(cx.listener(Self::save_ai_settings))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    editor.close_ai_settings(window, cx);
                }),
            )
            .child(
                div()
                    .id("ai-settings-panel")
                    .w(px(520.))
                    .max_h(px(600.))
                    .bg(rgb(0xFCFAF4))
                    .border_1()
                    .border_color(rgb(RULE_COLOR))
                    .rounded(px(8.))
                    .shadow_lg()
                    .p(px(18.))
                    .font_family("PT Serif")
                    .text_color(rgb(TEXT_COLOR))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("AI provider"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .child("esc closes · tab moves between fields"),
                            ),
                    )
                    // Provider picker (DESIGN principle 9): one click prefills
                    // the endpoint and points at where to get a key. Local
                    // first — no account, no key, fully private.
                    .child({
                        let current = provider_for(&panel.base_url.read(cx).content);
                        let mut row = div().flex().flex_wrap().gap(px(5.));
                        for p in PROVIDERS {
                            let active = match current {
                                Some(c) => std::ptr::eq(c, p),
                                None => p.host_match.is_empty(), // Custom owns the unmatched state
                            };
                            let base = p.base_url;
                            let list = p.host_match == "11434";
                            row = row.child(
                                div()
                                    .id(("ai-provider", p.label.as_ptr() as usize))
                                    .px(px(9.))
                                    .py(px(3.))
                                    .rounded(px(12.))
                                    .border_1()
                                    .border_color(rgb(RULE_COLOR))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_size(px(11.5))
                                    .when(active, |d| {
                                        d.bg(rgba(0x1A1A1812u32)).text_color(rgb(TEXT_COLOR))
                                    })
                                    .when(!active, |d| d.text_color(rgb(MUTED_COLOR)))
                                    .hover(|d| d.bg(rgba(0x1A1A180Au32)))
                                    .tooltip(tip(p.note, None))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |editor, _: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            editor.ai_settings_pick_provider(base, list, cx);
                                        }),
                                    )
                                    .child(p.label),
                            );
                        }
                        row
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .on_mouse_down(MouseButton::Left, focus_field(0))
                            .child(label("Base URL"))
                            .child(panel.base_url.clone())
                            .child({
                                let url = panel.base_url.read(cx).content.clone();
                                match provider_for(&url) {
                                    Some(p) => helper(p.note.into()),
                                    None => helper(
                                        "any OpenAI-compatible /chat/completions endpoint".into(),
                                    ),
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .on_mouse_down(MouseButton::Left, focus_field(1))
                            .child({
                                // "Get a key →" jumps to the current provider's
                                // key page — the missing-account step, in one
                                // click, without leaving for a search engine.
                                let key_url = (!key_from_env)
                                    .then(|| provider_for(&panel.base_url.read(cx).content))
                                    .flatten()
                                    .and_then(|p| p.key_url);
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(label("API key"))
                                    .when_some(key_url, |d, url| {
                                        d.child(
                                            div()
                                                .id("ai-get-key")
                                                .text_size(px(10.5))
                                                .text_color(rgb(0x4F6F8A))
                                                .cursor(CursorStyle::PointingHand)
                                                .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_: &MouseDownEvent, _, _| {
                                                        crate::files::open_external(url);
                                                    },
                                                )
                                                .child("Get a key →"),
                                        )
                                    })
                            })
                            .child(panel.api_key.clone())
                            .child(helper(if key_from_env {
                                "key comes from STROP_API_KEY; this field is ignored \
                                 and never written"
                                    .into()
                            } else {
                                "stored as plain text in config.toml — or export \
                                 STROP_API_KEY and leave this empty"
                                    .into()
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .on_mouse_down(MouseButton::Left, focus_field(2))
                            .child(label("Model"))
                            .child(panel.model.clone())
                            .child(helper(
                                "free text — typing filters the provider's list below".into(),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(button("ai-settings-test", "Test").on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.ai_settings_test(cx);
                                }),
                            ))
                            .child(button("ai-settings-models", "List models").on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    editor.ai_settings_list_models(cx);
                                }),
                            ))
                            .child(
                                button(
                                    "ai-settings-save",
                                    if self.ai.pending.is_some() { "Save & run" } else { "Save" },
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        editor.save_ai_settings(&SaveAiSettings, window, cx);
                                    }),
                                ),
                            ),
                    )
                    .when_some(status_line, |d, status| d.child(status))
                    .when_some(models_note, |d, note| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED_COLOR))
                                .child(note),
                        )
                    })
                    .when(has_models, |d| {
                        if filtered.is_empty() {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .child("no models match the filter"),
                            )
                        } else {
                            d.child(model_list)
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .pt(px(2.))
                            .child(
                                div()
                                    .id("ai-settings-edit-file")
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|d| d.text_color(rgb(TEXT_COLOR)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|editor, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            editor.close_ai_settings(window, cx);
                                            editor.open_ai_config(&OpenAiConfig, window, cx);
                                        }),
                                    )
                                    .child("Edit config file…"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(MUTED_COLOR))
                                    .child(format!(
                                        "{} tests · {} saves",
                                        keys::label("enter"),
                                        keys::label("ctrl-enter"),
                                    )),
                            ),
                    ),
            )
    }
}

/// The AI settings panel (DESIGN §2-ai, Kirill's mandate: provider setup
/// is the core onboarding task). The form holds live values; the config
/// file stays authoritative — Save writes through toml_edit so comments
/// and hand edits survive, and hand editing keeps working forever.
pub(super) struct AiSettings {
    pub(super) base_url: Entity<TextField>,
    pub(super) api_key: Entity<TextField>,
    pub(super) model: Entity<TextField>,
    /// Inline test/save feedback ON the panel — never a margin card while
    /// the panel is open (the margin is covered by the backdrop anyway).
    pub(super) test: AiSettingsTest,
    /// GET /models result; the model field filters it, click/enter picks.
    pub(super) models: Vec<String>,
    /// Selection inside the *filtered* list (up/down/enter).
    pub(super) selected: usize,
    /// List-area message: "fetching…", "no models", or the fetch error.
    pub(super) models_note: Option<String>,
}

pub(super) enum AiSettingsTest {
    Idle,
    Running,
    Ok { ms: u64 },
    Failed { message: String },
}

/// Ollama's default OpenAI-compatible endpoint — the zero-key local path.
pub(super) const LOCAL_OLLAMA_URL: &str = "http://localhost:11434/v1";

/// One opinionated provider per row (DESIGN principle 9: defaults are the
/// product). `key_url` is the page where a writer mints a key; None means
/// no key is needed (local) or the field is free (custom).
pub(super) struct ProviderInfo {
    pub(super) label: &'static str,
    pub(super) base_url: &'static str,
    /// Substring that identifies this provider in an arbitrary base URL,
    /// so a hand-typed config still lights up the right chip and key link.
    pub(super) host_match: &'static str,
    pub(super) key_url: Option<&'static str>,
    /// Local-first first: no account, no key, private. Then the cloud
    /// paths, cheapest-to-start first.
    pub(super) note: &'static str,
}

pub(super) const PROVIDERS: &[ProviderInfo] = &[
    ProviderInfo {
        label: "Local (Ollama)",
        base_url: LOCAL_OLLAMA_URL,
        host_match: "11434",
        key_url: None,
        note: "no key, no account — your text never leaves this machine",
    },
    ProviderInfo {
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        host_match: "openrouter.ai",
        key_url: Some("https://openrouter.ai/keys"),
        note: "one key, hundreds of models (several free)",
    },
    ProviderInfo {
        label: "Poe",
        base_url: "https://api.poe.com/v1",
        host_match: "api.poe.com",
        key_url: Some("https://poe.com/api_key"),
        note: "one subscription across Claude, GPT, Gemini",
    },
    ProviderInfo {
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        host_match: "api.openai.com",
        key_url: Some("https://platform.openai.com/api-keys"),
        note: "GPT models direct from OpenAI",
    },
    ProviderInfo {
        label: "Custom",
        base_url: "",
        host_match: "",
        key_url: None,
        note: "any other OpenAI-compatible endpoint",
    },
];

/// The provider whose `host_match` is in `base_url` (so a hand-typed URL
/// still resolves). None for an empty/unrecognized URL.
pub(super) fn provider_for(base_url: &str) -> Option<&'static ProviderInfo> {
    let url = base_url.trim();
    if url.is_empty() {
        return None;
    }
    PROVIDERS
        .iter()
        .find(|p| !p.host_match.is_empty() && url.contains(p.host_match))
}

/// Choose a model from a provider's /models list for the one-click local
/// path: skip obvious embedding-only models, else take the first.
pub(super) fn pick_local_model(models: Vec<String>) -> Option<String> {
    models
        .iter()
        .find(|m| {
            let m = m.to_lowercase();
            !m.contains("embed") && !m.contains("bge") && !m.contains("rerank")
        })
        .or_else(|| models.first())
        .cloned()
}

pub(super) fn host_of(base_url: &str) -> String {
    crate::ai_log::provider_host(base_url)
}

pub(super) fn env_key_set() -> bool {
    std::env::var("STROP_API_KEY").is_ok_and(|k| !k.is_empty())
}

/// STROP_API_KEY wins over whatever the form holds — the same precedence
/// `AiConfig::resolved_api_key` applies to the file.
pub(super) fn resolved_key(field: &str) -> String {
    std::env::var("STROP_API_KEY")
        .ok()
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| field.to_owned())
}
