//! Translation requests originate in trusted browser UI. Responses are scoped to
//! the original window, tab generation, navigation and URL.
use super::*;
use crate::{
    ai_profiles::{self, AiProfile},
    translation::{self, language},
};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
const FILE: &str = "translation.json";
const SCRIPT: &str = include_str!("../assets/translate.js");

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Settings {
    #[serde(default)]
    use_ai: bool,
    #[serde(default)]
    auto_bergamot: bool,
    target: String,
    automatic: Option<(String, String, String)>,
    excluded: BTreeSet<String>,
}
impl Settings {
    fn load(dir: &std::path::Path) -> AppResult<Self> {
        let path = dir.join(FILE);
        storage::check_file(&path)?;
        if !path.try_exists()? {
            return Ok(Self {
                target: "ru".into(),
                ..Self::default()
            });
        }
        if path.metadata()?.len() > 128 * 1024 {
            return Err("translation settings too large".into());
        }
        let s: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if language(&s.target).is_none() {
            return Err("invalid language".into());
        }
        Ok(s)
    }
    fn save(&self, dir: &std::path::Path) -> AppResult<()> {
        let data = serde_json::to_vec(self)?;
        if data.len() > 128 * 1024 {
            return Err("translation settings too large".into());
        }
        storage::save_private(dir, FILE, &data)?;
        Ok(())
    }
    fn automatic_for(&self, p: &AiProfile, host: &str) -> bool {
        self.target != "en"
            && !self.excluded.contains(host)
            && translation::local(p)
            && self.automatic.as_ref().is_some_and(|(id, url, model)| {
                id == &p.id && url == &p.base_url && model == &p.model
            })
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Document(ViewKey, u64, String);
struct Job {
    document: Document,
    profile: Option<AiProfile>,
    target: String,
    automatic: bool,
    selection: bool,
    cancel: Arc<AtomicBool>,
    started: Instant,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed)
    }
}
#[derive(Default)]
pub(super) struct State {
    serial: u64,
    last: Option<Document>,
    job: Option<Job>,
}
impl State {
    pub(super) fn invalidate(&mut self, key: ViewKey) {
        if self.last.as_ref().is_some_and(|d| d.0 == key) {
            self.last = None;
        }
        if self.job.as_ref().is_some_and(|j| j.document.0 == key) {
            self.job = None;
        }
    }
}
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Capture {
    texts: Vec<String>,
    lang: String,
    limit: bool,
    translated: bool,
}
fn script(op: &str, doc: &Document, id: u64, out: &[String]) -> String {
    format!(
        "({SCRIPT})({},{},{},{})",
        quoted(op),
        quoted(&doc.2),
        quoted(&id.to_string()),
        json!(out)
    )
}

impl App {
    fn translation_doc(&self) -> Option<Document> {
        let t = &self.tabs[self.current()];
        if t.private
            || t.busy
            || t.manager.is_some()
            || !backend::is_network(t.url())
            || self.memory
        {
            return None;
        }
        let address = t.view.as_ref()?.url().ok()?.to_string();
        (address == t.url()).then(|| Document(t.key(), t.navigation, address))
    }
    fn translation_current(&self, id: u64) -> bool {
        self.translation.serial == id
            && self.translation.job.as_ref().is_some_and(|j| {
                self.translation_doc().as_ref() == Some(&j.document)
                    && j.profile.as_ref().is_none_or(|profile| {
                        self.ai.translation_provider().as_ref() == Some(profile)
                    })
            })
    }
    pub(super) fn translation_tick(&mut self) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        crate::bergamot::reap();
        if self.translation.job.is_some() && !self.translation_current(self.translation.serial) {
            self.translation.job = None;
            self.status("")?;
        }
        if self
            .translation
            .job
            .as_ref()
            .is_some_and(|j| j.started.elapsed() > Duration::from_secs(300))
        {
            self.translation.job = None;
            return self.status("Истекло время перевода");
        }
        let t = &self.tabs[self.current()];
        if t.busy
            || self.memory
            || t.url() == ABOUT
            || t.private
            || t.loading_since.elapsed() < Duration::from_millis(900)
            || self
                .translation
                .last
                .as_ref()
                .is_some_and(|d| d.0 == t.key() && d.1 == t.navigation && d.2 == t.url())
            || !palette_window_active(&self.window)
            || self.translation.job.is_some()
        {
            return Ok(());
        }
        let Some(doc) = self.translation_doc() else {
            return Ok(());
        };
        self.translation.last = Some(doc.clone());
        if let Ok(s) = Settings::load(&self.dir)
            && let Some(host) = storage::normalized_host(&doc.2)
            && !s.excluded.contains(&host)
        {
            if cfg!(target_os = "macos") && !s.use_ai {
                if s.auto_bergamot && s.target == "ru" {
                    self.translation_start(doc, None, s.target, true, false)?;
                }
            } else if let Some(p) = self.ai.translation_provider()
                && s.automatic_for(&p, &host)
            {
                self.translation_start(doc, Some(p), s.target, true, false)?;
            }
        }
        Ok(())
    }
    pub(super) fn translation_command(&mut self, op: &str) -> AppResult<()> {
        if self.in_private() || !palette_window_active(&self.window) {
            return Ok(());
        }
        let Ok(mut s) = Settings::load(&self.dir) else {
            return self.status("Не удалось прочитать настройки перевода");
        };
        #[cfg(target_os = "macos")]
        if matches!(op, "bergamot" | "aiProvider") {
            self.translation.job = None;
            s.use_ai = op == "aiProvider";
            s.automatic = None;
            s.auto_bergamot = false;
            s.save(&self.dir)?;
            return self.status(if s.use_ai {
                "Перевод через выбранный ИИ-профиль"
            } else {
                "Локальный перевод Bergamot"
            });
        }
        if let Some(name) = language(op) {
            self.translation.job = None;
            s.target = op.to_string();
            s.save(&self.dir)?;
            return self.status(&format!("Перевод на {name}"));
        }
        let Some(doc) = self.translation_doc() else {
            return self.status("Откройте обычную веб-страницу и дождитесь загрузки");
        };
        self.translation.last = Some(doc.clone());
        if self.translation.job.take().is_some() {
            self.status("")?;
        }
        let Some(host) = storage::normalized_host(&doc.2) else {
            return Ok(());
        };
        if op == "restore" {
            self.content()
                .evaluate_script(&script("restore", &doc, 0, &[]))?;
            return self.status("Оригинал");
        }
        if op == "never" {
            let excluded = s.excluded.contains(&host);
            if dialog(
                if excluded {
                    "Разрешить перевод сайта?"
                } else {
                    "Никогда не переводить этот сайт?"
                },
                &host,
                true,
            ) {
                if excluded {
                    s.excluded.remove(&host);
                } else {
                    s.excluded.insert(host);
                    self.content()
                        .evaluate_script(&script("restore", &doc, 0, &[]))?;
                }
                s.save(&self.dir)?;
            }
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if !s.use_ai {
            if op == "always" {
                if s.auto_bergamot {
                    s.auto_bergamot = false;
                } else if s.target != "ru" {
                    dialog(
                        "Автоперевод с английского",
                        "Выберите русский язык перевода.",
                        false,
                    );
                    return Ok(());
                } else if dialog(
                    "Всегда переводить с английского на русский?",
                    "Bergamot работает на этом Mac. Сначала переведите одну страницу вручную, чтобы скачать пакет.",
                    true,
                ) {
                    s.auto_bergamot = true;
                } else {
                    return Ok(());
                }
                s.save(&self.dir)?;
                self.translation.last = None;
                return self.status(if s.auto_bergamot {
                    "Автоперевод включён"
                } else {
                    "Автоперевод выключен"
                });
            }
            if s.excluded.contains(&host) {
                return self.status("Сайт исключён из перевода · Вид → Перевод");
            }
            if matches!(op, "selection" | "page") {
                self.translation_start(doc, None, s.target, false, op == "selection")?;
            }
            return Ok(());
        }
        if op == "always" && s.automatic.is_some() {
            if dialog(
                "Отключить автоперевод английского?",
                "Все сайты этого профиля",
                true,
            ) {
                s.automatic = None;
                s.save(&self.dir)?;
            }
            return Ok(());
        }
        let Some(p) = self.ai.translation_provider() else {
            dialog(
                "Перевод недоступен",
                "Выберите ИИ-профиль с ненулевым лимитом контекста.",
                false,
            );
            return Ok(());
        };
        if op == "always" {
            if !translation::local(&p) || s.target == "en" {
                dialog(
                    "Автоперевод английского",
                    "Выберите локальную модель Ollama в ИИ-панели и язык перевода, отличный от английского.",
                    false,
                );
            } else if dialog(
                "Всегда переводить английский?",
                &format!(
                    "Текст обычных страниц, включая личные, будет автоматически передаваться в {} · {} на {}. Используйте только локальную модель. Исключения задаются для каждого сайта.",
                    p.name, p.model, p.base_url
                ),
                true,
            ) {
                s.automatic = Some((p.id, p.base_url, p.model));
                s.save(&self.dir)?;
                self.translation.last = None;
            }
            return Ok(());
        }
        if s.excluded.contains(&host) {
            dialog(
                "Сайт исключён из перевода",
                "Чтобы вернуть перевод, откройте «Вид → Перевод → Исключение для этого сайта».",
                false,
            );
            return Ok(());
        }
        if matches!(op, "selection" | "page") {
            self.translation_start(doc, Some(p), s.target, false, op == "selection")?;
        }
        Ok(())
    }
    fn translation_start(
        &mut self,
        doc: Document,
        profile: Option<AiProfile>,
        target: String,
        automatic: bool,
        selection: bool,
    ) -> AppResult<()> {
        self.translation.serial += 1;
        let id = self.translation.serial;
        let proxy = self.proxy.clone();
        let js = script(if selection { "selection" } else { "page" }, &doc, id, &[]);
        self.translation.job = Some(Job {
            document: doc,
            profile,
            target,
            automatic,
            selection,
            cancel: Arc::default(),
            started: Instant::now(),
        });
        self.content()
            .evaluate_script_with_callback(&js, move |raw| {
                let _ = proxy.send_event(Message::TranslationCapture(
                    id,
                    if raw.len() <= 512 * 1024 {
                        raw
                    } else {
                        String::new()
                    },
                ));
            })?;
        Ok(())
    }
    fn translation_error(&mut self, text: &str) -> AppResult<()> {
        if self.translation.job.take().is_some_and(|j| !j.automatic)
            && palette_window_active(&self.window)
        {
            dialog("Перевод", text, false);
        }
        self.status(text)
    }
    pub(super) fn translation_captured(&mut self, id: u64, raw: &str) -> AppResult<()> {
        if !self.translation_current(id) {
            return Ok(());
        }
        let j = self.translation.job.as_ref().unwrap();
        let capture = serde_json::from_str::<Capture>(raw).unwrap_or_default();
        if j.automatic && (capture.lang != "en" || capture.translated) {
            self.translation.job = None;
            return Ok(());
        }
        if capture.translated {
            let js = script("restore", &j.document, id, &[]);
            self.translation.job = None;
            self.content().evaluate_script(&js)?;
            return self.status("Оригинал");
        }
        if capture.limit {
            return self
                .translation_error("Большая страница. Выделите фрагмент текста для перевода.");
        }
        if capture.texts.is_empty() || j.selection && capture.texts.len() != 1 {
            return self.translation_error(
                "Не найден текст для перевода. Выделите текст вне полей ввода.",
            );
        }
        #[cfg(target_os = "macos")]
        if j.profile.is_none() {
            return self.bergamot_capture(id, capture);
        }
        let Some(provider) = j.profile.as_ref() else {
            return Ok(());
        };
        if j.automatic
            && !Settings::load(&self.dir).is_ok_and(|s| {
                s.target == j.target
                    && storage::normalized_host(&j.document.2)
                        .is_some_and(|host| s.automatic_for(provider, &host))
            })
        {
            self.translation.job = None;
            return Ok(());
        }
        if !j.automatic {
            let title = format!(
                "{} → {} · {} · {} · {}",
                language(&capture.lang).unwrap_or("Авто"),
                language(&j.target).unwrap_or(""),
                provider.name,
                provider.model,
                provider.base_url
            );
            if !palette_window_active(&self.window)
                || !dialog(&title, &capture.texts.join("\n"), true)
                || !self.translation_current(id)
            {
                self.translation.job = None;
                return Ok(());
            }
        }
        let profile = provider.clone();
        let target = j.target.clone();
        let cancel = j.cancel.clone();
        let browser = self.browser_profile;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let key = if ai_profiles::requires_key(&profile) {
                    ai_profiles::get_key(&profile, browser)?
                } else {
                    None
                };
                translation::translate(&profile, key.as_deref(), &capture.texts, &target, &cancel)
            })();
            let _ = proxy.send_event(Message::TranslationReply(id, result));
        });
        self.status("Перевожу…  Вид → Перевод → Оригинал для отмены")
    }
    #[cfg(target_os = "macos")]
    fn bergamot_capture(&mut self, id: u64, capture: Capture) -> AppResult<()> {
        use crate::bergamot;
        let Some(j) = self.translation.job.as_ref() else {
            return Ok(());
        };
        let dir = self.dir.join("bergamot");
        let Some(pair) = bergamot::pair(&capture.lang, &j.target) else {
            return self.translation_error("Bergamot поддерживает английский ↔ русский и китайский → английский. Выберите язык в меню Вид → Перевод.");
        };
        let size = bergamot::download_size(&dir, pair)?;
        if j.automatic && size > 0 {
            self.translation.job = None;
            return self.status("Для загрузки языкового пакета нажмите кнопку перевода");
        }
        if size > 0
            && (!palette_window_active(&self.window)
                || !dialog(
                    "Скачать языковой пакет Bergamot?",
                    &format!(
                        "{pair} · {:.1} МБ с CDN Mozilla. Текст останется на Mac. После загрузки интернет не нужен.",
                        size as f64 / 1e6
                    ),
                    true,
                ))
        {
            self.translation.job = None;
            return Ok(());
        }
        if !self.translation_current(id)
            || !Settings::load(&self.dir).is_ok_and(|s| {
                !s.use_ai
                    && s.target == j.target
                    && (!j.automatic || s.auto_bergamot)
                    && storage::normalized_host(&j.document.2)
                        .is_some_and(|h| !s.excluded.contains(&h))
            })
        {
            self.translation.job = None;
            return Ok(());
        }
        let cancel = j.cancel.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = bergamot::run(&dir, pair, size > 0, &capture.texts, &cancel, |progress| {
                let _ = proxy.send_event(Message::TranslationProgress(id, progress));
            })
            .map_err(|_| "Bergamot".to_owned());
            let _ = proxy.send_event(Message::TranslationReply(id, result));
        });
        self.translation_progress(
            id,
            if size > 0 {
                bergamot::Progress::Download(0)
            } else {
                bergamot::Progress::Translate(0)
            },
        )
    }
    #[cfg(target_os = "macos")]
    pub(super) fn translation_progress(
        &self,
        id: u64,
        progress: crate::bergamot::Progress,
    ) -> AppResult<()> {
        use crate::bergamot::Progress;
        if !self.translation_current(id) {
            return Ok(());
        }
        let (label, percent) = match progress {
            Progress::Download(n) => ("Загружаю пакет", n),
            Progress::Translate(n)
                if self.translation.job.as_ref().is_some_and(|j| j.selection) =>
            {
                ("Перевожу выделение", n)
            }
            Progress::Translate(n) => ("Перевожу страницу", n),
        };
        self.status(&format!("{label} · {percent}%"))
    }
    pub(super) fn translation_reply(
        &mut self,
        id: u64,
        reply: &Result<Vec<String>, String>,
    ) -> AppResult<()> {
        if !self.translation_current(id) {
            return Ok(());
        }
        let Ok(values) = reply else {
            if self
                .translation
                .job
                .as_ref()
                .is_some_and(|j| j.profile.is_none())
            {
                return self.translation_error(
                    "Не удалось загрузить или применить языковой пакет Bergamot.",
                );
            }
            return self.translation_error("Перевод не получен. Проверьте профиль, ключ или запущенную локальную модель Ollama.");
        };
        let j = self.translation.job.as_ref().unwrap();
        if j.selection {
            self.translation.job = None;
            if palette_window_active(&self.window) {
                dialog("Перевод выделения", &values[0], false);
            }
            return self.status("Готово");
        }
        let proxy = self.proxy.clone();
        self.content().evaluate_script_with_callback(
            &script("apply", &j.document, id, values),
            move |s| {
                let _ = proxy.send_event(Message::TranslationApplied(
                    id,
                    s.parse().unwrap_or_default(),
                ));
            },
        )?;
        Ok(())
    }
    pub(super) fn translation_applied(&mut self, id: u64, count: usize) -> AppResult<()> {
        if !self.translation_current(id) {
            return Ok(());
        }
        self.translation.job = None;
        if count == 0 {
            return self.status("Страница изменилась. Повторите перевод.");
        }
        self.status("Переведено")
    }
}

#[cfg(target_os = "macos")]
fn dialog(title: &str, body: &str, confirm: bool) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAlert, NSScrollView, NSTextView};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    let Some(m) = MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(m);
    alert.setMessageText(&NSString::from_str(title));
    if confirm {
        alert.setInformativeText(&NSString::from_str(
            "Проверьте данные перед подтверждением.",
        ));
        alert.addButtonWithTitle(&NSString::from_str("Отмена"));
        alert.addButtonWithTitle(&NSString::from_str("Подтвердить"));
    } else {
        alert.addButtonWithTitle(&NSString::from_str("Закрыть"));
    }
    let frame = NSRect::new(
        NSPoint::new(0., 0.),
        NSSize::new(440., if body.len() > 400 { 280. } else { 110. }),
    );
    let scroll = NSScrollView::initWithFrame(m.alloc(), frame);
    scroll.setHasVerticalScroller(true);
    let text = NSTextView::initWithFrame(m.alloc(), frame);
    text.setEditable(false);
    text.setVerticallyResizable(true);
    text.setString(&NSString::from_str(body));
    scroll.setDocumentView(Some(&text));
    alert.setAccessoryView(Some(&scroll));
    alert.runModal() == 1001
}
#[cfg(target_os = "windows")]
fn dialog(title: &str, body: &str, confirm: bool) -> bool {
    let mut d = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(body);
    if confirm {
        d = d.set_buttons(rfd::MessageButtons::OkCancel);
    }
    d.show() == rfd::MessageDialogResult::Ok
}
#[cfg(target_os = "linux")]
fn dialog(title: &str, body: &str, confirm: bool) -> bool {
    use gtk::prelude::*;
    let d = gtk::Dialog::builder()
        .title(title)
        .modal(true)
        .default_width(480)
        .default_height(340)
        .build();
    let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    let view = gtk::TextView::new();
    view.set_editable(false);
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    if let Some(buffer) = view.buffer() {
        buffer.set_text(body);
    }
    scroll.add(&view);
    d.content_area().pack_start(&scroll, true, true, 8);
    if confirm {
        d.add_button("Отмена", gtk::ResponseType::Cancel);
    }
    d.add_button("OK", gtk::ResponseType::Ok);
    d.show_all();
    let ok = d.run() == gtk::ResponseType::Ok;
    d.close();
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_consent_is_local_and_bound_to_one_model_and_exact_host_exceptions() {
        let mut profile = AiProfile {
            id: "mock".into(),
            name: "QA".into(),
            provider_type: ai_profiles::ProviderType::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "test".into(),
            max_context_chars: 8000,
            agent_enabled: false,
            stream: false,
        };
        let mut s = Settings {
            target: "kk".into(),
            ..Default::default()
        };
        assert!(!s.automatic_for(&profile, "example.org"));
        s.automatic = Some((
            profile.id.clone(),
            profile.base_url.clone(),
            profile.model.clone(),
        ));
        s.excluded.insert("example.org".into());
        assert!(!s.automatic_for(&profile, "example.org"));
        assert!(s.automatic_for(&profile, "sub.example.org"));
        profile.provider_type = ai_profiles::ProviderType::OpenAiCompat;
        assert!(!s.automatic_for(&profile, "sub.example.org"));
        profile.provider_type = ai_profiles::ProviderType::Ollama;
        profile.model = "other".into();
        assert!(!s.automatic_for(&profile, "sub.example.org"));
    }
    #[test]
    fn reloading_same_url_resets_detection() {
        let key = ViewKey {
            id: 1,
            generation: 1,
        };
        let mut state = State {
            last: Some(Document(key, 1, "https://example.org/".into())),
            ..State::default()
        };
        state.invalidate(ViewKey {
            id: 2,
            generation: 1,
        });
        assert!(state.last.is_some());
        state.invalidate(key);
        assert!(state.last.is_none());
    }
}
