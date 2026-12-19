//! The sidebar command surface is distinct from site and toolbar IPC.
use super::*;

impl App {
    pub(super) fn ai_toggle(&mut self) -> AppResult<()> {
        if self.in_private() {
            return self.status("ИИ отключён в приватной вкладке.");
        }
        if self.ai.open {
            return self.ai_close();
        }
        let bounds = self.layout().with_sidebar(true).1;
        if !bounds.has_area() {
            return self.status("Увеличьте окно, чтобы открыть ИИ-сайдбар.");
        }
        if self.ai_view.is_none() {
            self.ai_view = Some(
                WryEngine {
                    #[cfg(not(target_os = "linux"))]
                    parent: &self.window,
                    #[cfg(target_os = "linux")]
                    gtk_host: &self.gtk_host,
                    start_html: None,
                    proxy: self.proxy.clone(),
                    files: Default::default(),
                    downloads: self.downloads.clone(),
                    initial: None,
                    private: false,
                    memory_url: None,
                    #[cfg(target_os = "macos")]
                    normal_webstore: None,
                    #[cfg(target_os = "windows")]
                    state_dir: &self.dir,
                }
                .create_view(Surface::Ai, bounds)?,
            );
        }
        self.ai.open = true;
        self.resize()?;
        self.shell_js("window.rustleUi?.aiState?.(true)")?;
        if self.accept_focus
            && let Some(v) = &self.ai_view
        {
            v.focus()?;
        }
        Ok(())
    }
    pub(super) fn ai_close(&mut self) -> AppResult<()> {
        self.compare_invalidate();
        self.review_clear("Панель закрыта.")?;
        if let Some(ui) = self.ai.cancel() {
            self.ai_event(ui)?;
        }
        self.ai_notice("Запрос отменён при закрытии панели.")?;
        self.ai.open = false;
        self.resize()?;
        self.shell_js("window.rustleUi?.aiState?.(false)")?;
        self.focus_content()
    }
    pub(super) fn ai_event(&self, event: UiEvent) -> AppResult<()> {
        if self.ai.ready
            && let Some(v) = &self.ai_view
        {
            let (method, packet) = event;
            v.evaluate_script(&format!("window.rustleAi?.{method}({packet})"))
                .map_err(|_| "Сайдбар не смог обновить состояние.")?;
        }
        Ok(())
    }
    pub(super) fn ai_skin(&self) -> AppResult<()> {
        if self.ai.ready {
            let css = if self.config.start_page.skin.neon() {
                include_str!("../assets/neon-ai.css")
            } else if self.config.start_page.skin != Skin::Classic {
                include_str!("../assets/day-ai.css")
            } else {
                ""
            };
            let adaptive;
            let css = if self.config.start_page.skin == Skin::Porcelain {
                let media = match palette(&self.config) {
                    "light" => "all",
                    "dark" => "not all",
                    _ => "(prefers-color-scheme: light)",
                };
                adaptive = format!("@media {media} {{ {css} }}");
                &adaptive
            } else {
                css
            };
            self.ai_event((
                "skin",
                json!({"name": self.config.start_page.skin.name(), "css":css}),
            ))?;
        }
        Ok(())
    }
    pub(super) fn ai_notice(&self, text: &str) -> AppResult<()> {
        self.ai_event(("notice", json!({"text":text})))
    }
    pub(super) fn ai_invalidate(&mut self, text: &str) {
        self.compare_invalidate();
        let _ = self.review_clear(text);
        if self.ai.invalidate() {
            let _ = self.ai_notice(text);
        }
    }
    pub(super) fn ai_navigation(&mut self) {
        let i = self.current();
        self.tabs[i].navigation = self.tabs[i].navigation.wrapping_add(1);
        self.ai_invalidate("Документ изменился. Сформируйте предпросмотр заново.");
    }
    pub(super) fn ai_scope(&self) -> Option<Scope> {
        let t = &self.tabs[self.current()];
        let u = t.view.as_ref()?.url().ok()?;
        (self.ai.open && !t.private && !t.busy && backend::is_network(&u) && u == t.url()).then(
            || Scope {
                key: t.key(),
                navigation: t.navigation,
                url: u,
            },
        )
    }
    pub(super) fn ai_command(&mut self, raw: &str) -> AppResult<()> {
        if self.in_private() || !self.ai.open || raw.len() > 16384 {
            return Ok(());
        }
        let Ok(body) = serde_json::from_str::<Value>(raw) else {
            return Ok(());
        };
        if body["v"].as_u64() != Some(1) {
            return Ok(());
        }
        let field = |name: &str| body[name].as_str().unwrap_or_default();
        let action = field("action");
        if action == "aiReady" {
            self.ai.ready = true;
            if self.config.start_page.skin != Skin::Classic {
                self.ai_skin()?;
            }
            self.ai_event(("profiles", self.ai.profiles()))?;
            self.review_available = None;
            self.review_tick()?;
            if let Some(e) = &self.ai.profile_error {
                self.ai_notice(e)?;
            }
            return self.compare_tick();
        }
        if !self.ai.ready {
            return Ok(());
        }
        if matches!(
            action,
            "aiComparePrepare" | "aiCompareApply" | "aiCompareCancel"
        ) {
            return self.compare_command(raw);
        }
        if matches!(
            action,
            "aiClear" | "aiStop" | "aiCancel" | "aiAsk" | "aiSaveProfile" | "aiDeleteProfile"
        ) || action == "aiSelectProfile" && self.ai.chosen(field("profileId")).is_none()
        {
            self.compare_invalidate();
        }
        match action {
            "aiClose" => self.ai_close()?,
            "aiClear" => {
                self.review_clear("Очищено.")?;
                self.ai.clear();
                self.ai_event(("reset", Value::Null))?;
            }
            "aiStop" | "aiCancel" => {
                self.review_clear("Остановлено. Уже выполненное действие не отменяется.")?;
                if let Some(e) = self.ai.cancel() {
                    self.ai_event(e)?;
                } else if action == "aiStop" {
                    self.ai_notice("Остановлено. Уже переданное сайту действие не отменяется.")?;
                } else {
                    self.ai_notice("Отменено.")?;
                }
            }
            "aiSelectProfile" => {
                if self.ai.chosen(field("profileId")).is_none() {
                    self.review_clear("Профиль изменился.")?;
                }
                if let Some(e) = self.ai.select(field("profileId")) {
                    self.ai_event(e)?;
                }
                self.review_tick()?;
            }
            "aiSaveProfile" => {
                if !self.ai.idle() {
                    self.ai_notice("Сначала остановите или дождитесь текущего ответа.")?;
                    return Ok(());
                }
                let kind = match field("provider_type") {
                    "openai_compat" => crate::ai_profiles::ProviderType::OpenAiCompat,
                    "anthropic" => crate::ai_profiles::ProviderType::Anthropic,
                    "gemini" => crate::ai_profiles::ProviderType::Gemini,
                    "ollama" => crate::ai_profiles::ProviderType::Ollama,
                    _ => {
                        self.ai_notice("Неизвестный тип провайдера.")?;
                        return Ok(());
                    }
                };
                let max_context = body["max_context_chars"].as_u64().unwrap_or(8000);
                let max_context = usize::try_from(max_context).unwrap_or(usize::MAX);
                let profile = crate::ai_profiles::AiProfile {
                    id: field("id").to_owned(),
                    name: field("name").to_owned(),
                    provider_type: kind,
                    base_url: field("base_url").to_owned(),
                    model: field("model").to_owned(),
                    max_context_chars: max_context,
                    agent_enabled: body["agent_enabled"].as_bool().unwrap_or(false),
                    stream: body["stream"].as_bool().unwrap_or(true),
                };
                match self.ai.save_profile(&self.dir, profile) {
                    Ok(()) => {
                        self.notify_profile(ProfileChange::Ai);
                        self.review_clear("Профиль обновлён.")?;
                        self.ai_event(("profiles", self.ai.profiles()))?;
                        self.review_tick()?;
                        self.ai_notice("Профиль сохранён.")?;
                    }
                    Err(e) => self.ai_notice(&e)?,
                }
            }
            "aiDeleteProfile" => {
                if !self.ai.idle() {
                    self.ai_notice("Сначала остановите или дождитесь текущего ответа.")?;
                    return Ok(());
                }
                match self.ai.delete_profile(&self.dir, field("id")) {
                    Ok(()) => {
                        self.notify_profile(ProfileChange::Ai);
                        self.review_clear("Профиль удалён.")?;
                        self.ai_event(("profiles", self.ai.profiles()))?;
                        self.review_tick()?;
                        self.ai_notice("Профиль удалён.")?;
                    }
                    Err(e) => self.ai_notice(&e)?,
                }
            }
            "aiSetKey" => match self.ai.set_profile_key(field("id"), field("key")) {
                Ok(()) => {
                    self.ai_event(("profiles", self.ai.profiles()))?;
                    self.notify_profile(ProfileChange::Ai);
                    self.ai_notice("Ключ сохранён в системное хранилище.")?;
                }
                Err(e) => self.ai_notice(&e)?,
            },
            "aiDeleteKey" => match self.ai.delete_profile_key(field("id")) {
                Ok(()) => {
                    self.ai_event(("profiles", self.ai.profiles()))?;
                    self.notify_profile(ProfileChange::Ai);
                    self.ai_notice("Ключ удалён из системного хранилища.")?;
                }
                Err(e) => self.ai_notice(&e)?,
            },
            "aiRejectAction" => self.review_reject(field("token"))?,
            "aiApproveAction" => self.review_approve_action(field("token"))?,
            "aiDiscardPreview" => {
                self.review_discard(field("token"))?;
                self.ai.discard(field("token"));
            }
            "aiAsk" => {
                if field("mode") == "agent" {
                    return self.review_ask(field("profileId"), field("question"));
                }
                self.review_clear("Запрошен другой режим.")?;
                let scope = self.ai_scope();
                match self.ai.ask(
                    field("profileId"),
                    field("question"),
                    field("mode"),
                    scope,
                    &self.proxy,
                ) {
                    Ok(Ask::Begin(packet)) => self.ai_event(("begin", packet))?,
                    Ok(Ask::Collect(id, js)) => {
                        let p = self.proxy.clone();
                        if self
                            .content()
                            .evaluate_script_with_callback(&js, move |raw| {
                                let value = if raw.len() <= 620000 {
                                    raw
                                } else {
                                    String::new()
                                };
                                let _ = p.send_event(Message::AiCaptured(id, value));
                            })
                            .is_err()
                        {
                            self.ai_invalidate("Не удалось прочитать текст документа.");
                        }
                    }
                    Err(e) => self.ai_notice(&e)?,
                }
            }
            "aiSendPreview" => {
                if self.review.is_some() {
                    return self.review_approve_context(field("token"));
                }
                let scope = self.ai_scope();
                match self.ai.approve(field("token"), scope.as_ref()) {
                    Ok(id) => {
                        let p = self.proxy.clone();
                        if self
                            .content()
                            .evaluate_script_with_callback(
                                "String(performance.timeOrigin)",
                                move |value| {
                                    let _ = p.send_event(Message::AiValidate(
                                        id,
                                        if value.len() < 96 {
                                            value
                                        } else {
                                            String::new()
                                        },
                                    ));
                                },
                            )
                            .is_err()
                        {
                            self.ai_invalidate(
                                "Документ недоступен. Сформируйте новый предпросмотр.",
                            );
                        }
                    }
                    Err(e) => self.ai_notice(&e)?,
                }
            }
            _ => {}
        }
        self.compare_tick()
    }
    pub(super) fn ai_capture_result(&mut self, id: u64, raw: &str) -> AppResult<()> {
        let scope = self.ai_scope();
        match self.ai.captured(id, raw, scope.as_ref()) {
            Ok(Some(packet)) => self.ai_event(("preview", packet))?,
            Ok(None) => {}
            Err(e) => self.ai_notice(&e)?,
        }
        Ok(())
    }
    pub(super) fn ai_validate_result(&mut self, id: u64, raw: &str) -> AppResult<()> {
        let scope = self.ai_scope();
        match self.ai.validated(id, raw, scope.as_ref(), &self.proxy) {
            Ok(Some(packet)) => self.ai_event(("begin", packet))?,
            Ok(None) => {}
            Err(e) => self.ai_notice(&e)?,
        }
        Ok(())
    }
}
