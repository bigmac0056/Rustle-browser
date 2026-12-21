//! Stage-4 UI/session capability. Only trusted sidebar IPC can start it.
//! Unapproved page bytes never leave this module or the preview.
use crate::WindowProxy;
use crate::browser_profile::ProfileId;
use crate::{
    Message,
    ai_profiles::{self, AiProfile, ProviderType},
    llm::{self, LlmEvent, LlmRequest, PageContext, Turn},
    tabs::ViewKey,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const PREVIEW_LIFE: Duration = Duration::from_secs(180);
const MAX_QUESTION_BYTES: usize = 12000;
const MAX_QUESTION_UNITS: usize = 3000;
const MAX_REPLY_BYTES: usize = 256 * 1024;
const MAX_STORED_TURNS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub key: ViewKey,
    pub navigation: u64,
    pub url: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Chat,
    Page,
    Selection,
}
impl Mode {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "chat" => Some(Self::Chat),
            "page" => Some(Self::Page),
            "selection" => Some(Self::Selection),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Page => "page",
            Self::Selection => "selection",
        }
    }
}
struct Capture {
    id: u64,
    scope: Scope,
    profile: AiProfile,
    question: String,
    mode: Mode,
    until: Instant,
}
struct Preview {
    capture: Capture,
    text: String,
    document: String,
}
struct Live {
    id: u64,
    profile: String,
    question: String,
    answer: String,
    context_free: bool,
    reviewed: bool,
    complete: bool,
    cancel: Arc<AtomicBool>,
}

pub enum WorkerEvent {
    Output(LlmEvent),
    Done(Result<(), String>),
}
pub enum Ask {
    Collect(u64, String),
    Begin(Value),
}
pub type UiEvent = (&'static str, Value);

pub struct AiSession {
    pub open: bool,
    pub ready: bool,
    writable: bool,
    browser_profile: ProfileId,
    profiles: Vec<AiProfile>,
    pub profile_error: Option<String>,
    selected: Option<String>,
    serial: u64,
    capture: Option<Capture>,
    preview: Option<Preview>,
    checking: Option<Preview>,
    active: Option<Live>,
    workers: HashSet<u64>,
    history: HashMap<String, VecDeque<Turn>>,
    #[cfg(debug_assertions)]
    mock: Option<String>,
}
impl AiSession {
    pub fn new(dir: &Path, load: bool, mock: Option<&str>, browser_profile: ProfileId) -> Self {
        let writable = load && mock.is_none();
        let loaded = if let Some(origin) = mock {
            Ok(qa_profiles(origin))
        } else if load {
            ai_profiles::load_profiles(dir)
        } else {
            Ok(Vec::new())
        };
        let (profiles, profile_error) = match loaded {
            Ok(p) => (p, None),
            Err(e) => (vec![], Some(e)),
        };
        let selected = profiles.first().map(|p| p.id.clone());
        Self {
            open: false,
            ready: false,
            writable,
            browser_profile,
            profiles,
            profile_error,
            selected,
            serial: 0,
            capture: None,
            preview: None,
            checking: None,
            active: None,
            workers: HashSet::new(),
            history: HashMap::new(),
            #[cfg(debug_assertions)]
            mock: mock.map(str::to_owned),
        }
    }
    pub fn next(&mut self) -> Result<u64, String> {
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or("Слишком много действий. Перезапустите Rustle.")?;
        Ok(self.serial)
    }
    pub(crate) fn translation_provider(&self) -> Option<AiProfile> {
        if !self.writable {
            return None;
        }
        self.chosen(self.selected.as_deref()?)
            .filter(|p| p.max_context_chars > 0)
    }
    pub(super) fn compare_provider(&self) -> Option<AiProfile> {
        if self.active.is_some()
            || self.capture.is_some()
            || self.preview.is_some()
            || self.checking.is_some()
            || !self.workers.is_empty()
        {
            return None;
        }
        self.chosen(self.selected.as_deref()?)
    }
    pub fn agent_profile(&self) -> Option<AiProfile> {
        self.selected
            .as_deref()
            .and_then(|s| self.chosen(s))
            .filter(|p| p.agent_enabled && p.stream && p.max_context_chars > 0)
    }
    pub fn agent_page(&self, url: &str) -> bool {
        let Ok(u) = url::Url::parse(url) else {
            return false;
        };
        if !crate::backend::is_network(url) {
            return false;
        }
        #[cfg(debug_assertions)]
        if let Some(origin) = &self.mock {
            return url::Url::parse(origin).is_ok_and(|v| v.origin() == u.origin());
        }
        u.scheme() == "https"
    }
    pub fn idle(&self) -> bool {
        self.active.is_none()
    }
    pub fn agent_answer(&self, id: u64) -> Option<&str> {
        self.active
            .as_ref()
            .filter(|a| a.id == id && a.reviewed && a.complete)
            .map(|a| a.answer.as_str())
    }
    pub fn profiles(&self) -> Value {
        // Separate schema: credentials never exist on a sidebar payload.
        json!(
            self.profiles
                .iter()
                .map(|p| {
                    let key_required = self.writable && ai_profiles::requires_key(p);
                    let has_key = if self.writable {
                        !key_required || ai_profiles::has_key(p, self.browser_profile)
                    } else {
                        true
                    };
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "provider_type": p.provider_type.as_str(),
                        "base_url": p.base_url,
                        "model": p.model,
                        "max_context_chars": p.max_context_chars,
                        "agent_enabled": p.agent_enabled,
                        "stream": p.stream,
                        "key_required": key_required,
                        "has_key": has_key,
                        "editable": self.writable,
                    })
                })
                .collect::<Vec<_>>()
        )
    }
    pub(crate) fn refresh_shared_profiles(&mut self, dir: &Path) -> bool {
        if !self.writable {
            return false;
        }
        let (next, error) = match ai_profiles::load_profiles(dir) {
            Ok(profiles) => (profiles, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        if next == self.profiles && error == self.profile_error {
            return false;
        }
        self.invalidate();
        self.history.retain(|id, _| {
            self.profiles.iter().find(|p| &p.id == id) == next.iter().find(|p| &p.id == id)
        });
        self.profiles = next;
        self.profile_error = error;
        if self
            .selected
            .as_ref()
            .is_none_or(|s| !self.profiles.iter().any(|p| p.id == *s))
        {
            self.selected = self.profiles.first().map(|p| p.id.clone());
        }
        true
    }

    pub fn save_profile(&mut self, dir: &Path, input: AiProfile) -> Result<(), String> {
        if !self.writable {
            return Err("Редактирование профилей недоступно в тестовом режиме.".into());
        }
        let id = input.id.clone();
        let mut next = self.profiles.clone();
        if let Some(slot) = next.iter_mut().find(|p| p.id == id) {
            *slot = input;
        } else {
            next.push(input);
        }
        let saved = ai_profiles::save_profiles(dir, &next)?;
        self.profiles = saved;
        self.selected = Some(id.clone());
        self.profile_error = None;
        self.history.remove(&id);
        self.invalidate();
        Ok(())
    }
    pub fn delete_profile(&mut self, dir: &Path, id: &str) -> Result<(), String> {
        if !self.writable {
            return Err("Редактирование профилей недоступно в тестовом режиме.".into());
        }
        let Some(pos) = self.profiles.iter().position(|p| p.id == id) else {
            return Err("Профиль не найден.".into());
        };
        let mut next = self.profiles.clone();
        let removed = next.remove(pos);
        let saved = ai_profiles::save_profiles(dir, &next)?;
        let _ = ai_profiles::delete_key(&removed, self.browser_profile);
        self.profiles = saved;
        self.history.remove(id);
        if self.selected.as_deref() == Some(id) {
            self.selected = self.profiles.first().map(|p| p.id.clone());
        }
        self.profile_error = None;
        self.invalidate();
        Ok(())
    }
    pub fn set_profile_key(&self, id: &str, key: &str) -> Result<(), String> {
        if !self.writable {
            return Err("Сохранение ключей недоступно в тестовом режиме.".into());
        }
        let p = self
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or("Сначала сохраните профиль.")?;
        ai_profiles::set_key(p, self.browser_profile, key)
    }
    pub fn delete_profile_key(&self, id: &str) -> Result<(), String> {
        if !self.writable {
            return Err("Удаление ключей недоступно в тестовом режиме.".into());
        }
        let p = self
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or("Профиль не найден.")?;
        ai_profiles::delete_key(p, self.browser_profile)
    }
    pub fn chosen(&self, id: &str) -> Option<AiProfile> {
        (self.selected.as_deref() == Some(id))
            .then(|| self.profiles.iter().find(|p| p.id == id).cloned())
            .flatten()
    }
    pub fn select(&mut self, id: &str) -> Option<UiEvent> {
        if !self.profiles.iter().any(|p| p.id == id) || self.selected.as_deref() == Some(id) {
            return None;
        }
        self.selected = Some(id.to_owned());
        self.invalidate();
        self.cancel_running()
    }
    pub fn invalidate(&mut self) -> bool {
        self.capture.take().is_some()
            | self.preview.take().is_some()
            | self.checking.take().is_some()
    }
    pub fn expire(&mut self) -> bool {
        let now = Instant::now();
        if self.capture.as_ref().is_some_and(|c| c.until < now)
            || self.preview.as_ref().is_some_and(|p| p.capture.until < now)
            || self
                .checking
                .as_ref()
                .is_some_and(|p| p.capture.until < now)
        {
            self.invalidate()
        } else {
            false
        }
    }
    pub fn discard(&mut self, token: &str) {
        if self
            .preview
            .as_ref()
            .is_some_and(|p| p.capture.id.to_string() == token)
            || self
                .checking
                .as_ref()
                .is_some_and(|p| p.capture.id.to_string() == token)
        {
            self.invalidate();
        }
    }
    pub fn cancel(&mut self) -> Option<UiEvent> {
        self.invalidate();
        self.cancel_running()
    }
    fn cancel_running(&mut self) -> Option<UiEvent> {
        self.active.take().map(|a| {
            a.cancel.store(true, Ordering::Release);
            (
                "end",
                json!({"id":a.id.to_string(),"error":"Запрос отменён."}),
            )
        })
    }
    pub fn clear(&mut self) {
        self.cancel();
        self.history.clear();
    }
    pub fn ask(
        &mut self,
        id: &str,
        question: &str,
        mode: &str,
        scope: Option<Scope>,
        proxy: &WindowProxy,
    ) -> Result<Ask, String> {
        if !self.open || !self.ready || self.active.is_some() {
            return Err("Сначала завершите текущий запрос.".into());
        }
        let question = question.trim();
        if question.is_empty()
            || question.len() > MAX_QUESTION_BYTES
            || question.encode_utf16().count() > MAX_QUESTION_UNITS
        {
            return Err("Введите вопрос до 3000 знаков.".into());
        }
        let p = self.chosen(id).ok_or("Выберите действующий профиль.")?;
        let mode = Mode::parse(mode).ok_or("Неверный режим вопроса.")?;
        self.invalidate();
        if mode == Mode::Chat {
            return self
                .launch(p, question.to_owned(), None, None, proxy)
                .map(Ask::Begin);
        }
        if p.max_context_chars == 0 {
            return Err("В этом профиле контекст страницы отключён.".into());
        }
        let scope = scope.ok_or("Контекст доступен только для загруженной HTTP(S)-страницы.")?;
        let limit = p.max_context_chars.min(100000);
        let id = self.next()?;
        let script = format!(
            "{}({limit},{})",
            include_str!("../assets/ai_capture.js"),
            mode == Mode::Selection
        );
        self.capture = Some(Capture {
            id,
            scope,
            profile: p,
            question: question.to_owned(),
            mode,
            until: Instant::now() + Duration::from_secs(12),
        });
        Ok(Ask::Collect(id, script))
    }
    pub fn captured(
        &mut self,
        id: u64,
        raw: &str,
        scope: Option<&Scope>,
    ) -> Result<Option<Value>, String> {
        if self.capture.as_ref().is_none_or(|c| c.id != id) {
            return Ok(None);
        }
        let mut c = self.capture.take().expect("matching capture");
        if !self.active_scope(&c, scope) {
            return Ok(None);
        }
        if raw.len() > 620000 {
            return Err("Страница вернула слишком много данных.".into());
        }
        let data = serde_json::from_str::<Value>(raw)
            .map_err(|_| "Не удалось прочитать текст страницы.")?;
        let document = data["document"]
            .as_str()
            .filter(|s| s.len() <= 32 && s.parse::<f64>().is_ok_and(|v| v.is_finite() && v > 0.))
            .ok_or("Не удалось проверить документ.")?
            .to_owned();
        let raw_text = data["text"]
            .as_str()
            .ok_or("Не удалось прочитать текст страницы.")?;
        let mut it = raw_text.trim().chars();
        let text = it
            .by_ref()
            .take(c.profile.max_context_chars.min(100000))
            .collect::<String>();
        let truncated = it.next().is_some() || data["truncated"].as_bool().unwrap_or(false);
        if text.is_empty() {
            return Err(if c.mode == Mode::Selection {
                "На странице нет доступного выделенного текста."
            } else {
                "На видимой части страницы нет доступного текста."
            }
            .into());
        }
        let destination = format!(
            "{} · {} · {}",
            c.profile.provider_type.as_str(),
            c.profile.base_url,
            c.profile.model
        );
        let out = json!({"token":c.id.to_string(),"profileId":c.profile.id,"question":c.question,"mode":c.mode.as_str(),"destination":destination,
                       "text":text,"truncated":truncated});
        c.until = Instant::now() + PREVIEW_LIFE;
        self.preview = Some(Preview {
            capture: c,
            text,
            document,
        });
        Ok(Some(out))
    }
    fn active_scope(&self, c: &Capture, scope: Option<&Scope>) -> bool {
        self.open
            && self.ready
            && scope == Some(&c.scope)
            && self.chosen(&c.profile.id).as_ref() == Some(&c.profile)
            && Instant::now() <= c.until
    }
    pub fn approve(&mut self, token: &str, scope: Option<&Scope>) -> Result<u64, String> {
        if self
            .preview
            .as_ref()
            .is_none_or(|p| p.capture.id.to_string() != token)
        {
            return Err("Предпросмотр уже недействителен. Сформируйте его заново.".into());
        }
        let mut p = self.preview.take().expect("matching preview");
        if !self.active_scope(&p.capture, scope) || self.active.is_some() {
            return Err("Страница или профиль изменились. Сформируйте новый предпросмотр.".into());
        }
        let id = p.capture.id;
        p.capture.until = p
            .capture
            .until
            .min(Instant::now() + Duration::from_secs(12));
        self.checking = Some(p);
        Ok(id)
    }
    pub fn validated(
        &mut self,
        id: u64,
        raw: &str,
        scope: Option<&Scope>,
        proxy: &WindowProxy,
    ) -> Result<Option<Value>, String> {
        if self.checking.as_ref().is_none_or(|p| p.capture.id != id) {
            return Ok(None);
        }
        let p = self.checking.take().expect("matching validation");
        let same_document =
            raw.len() < 96 && serde_json::from_str::<String>(raw).is_ok_and(|v| v == p.document);
        if !same_document || !self.active_scope(&p.capture, scope) || self.active.is_some() {
            return Err("Документ изменился до отправки. Сформируйте новый предпросмотр.".into());
        }
        // No recapture and no previous turns in a context request.
        let packet = PageContext {
            selection: p.capture.mode == Mode::Selection,
            text: p.text,
        };
        self.launch(
            p.capture.profile,
            p.capture.question,
            Some(packet),
            None,
            proxy,
        )
        .map(Some)
    }
    pub fn launch(
        &mut self,
        p: AiProfile,
        question: String,
        context: Option<PageContext>,
        target_list: Option<String>,
        proxy: &WindowProxy,
    ) -> Result<Value, String> {
        if self.workers.len() >= 2 {
            return Err("Подождите, пока завершится отменённое соединение.".into());
        }
        let id = self.next()?;
        let reviewed = target_list.is_some();
        let context_free = context.is_none() && !reviewed;
        let history = self.history_for(&p.id, context_free);
        let req = LlmRequest {
            provider_type: p.provider_type.as_str().into(),
            base_url: p.base_url.clone(),
            model: p.model.clone(),
            question: question.clone(),
            context,
            history,
            max_context_chars: p.max_context_chars,
            stream: p.stream,
        };
        let review_request = target_list.map(|context| llm::AgentRequest {
            provider_type: req.provider_type.clone(),
            base_url: req.base_url.clone(),
            model: req.model.clone(),
            question: req.question.clone(),
            context,
            max_context_chars: req.max_context_chars,
            stream: req.stream,
        });
        #[cfg(debug_assertions)]
        let mock = self.mock.clone();
        let profile_id = p.id.clone();
        let browser_profile = self.browser_profile;
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let send = proxy.clone();
        std::thread::Builder::new()
            .name("rustle-ai-request".into())
            .spawn(move || {
                let mut emit = |e| {
                    if !flag.load(Ordering::Acquire) {
                        let _ = send.send_event(Message::AiWorker(id, WorkerEvent::Output(e)));
                    }
                };
                #[cfg(debug_assertions)]
                let result = if let Some(origin) = mock {
                    if let Some(r) = &review_request {
                        llm::generate_agent_mock(
                            r,
                            &origin,
                            (p.provider_type != ProviderType::Ollama)
                                .then_some("rustle-stage4-dummy"),
                            &flag,
                            &mut emit,
                        )
                    } else {
                        llm::generate_mock(
                            &req,
                            &origin,
                            (p.provider_type != ProviderType::Ollama)
                                .then_some("rustle-stage4-dummy"),
                            &flag,
                            &mut emit,
                        )
                    }
                } else {
                    send_real(
                        &p,
                        browser_profile,
                        &req,
                        review_request.as_ref(),
                        &flag,
                        &mut emit,
                    )
                };
                #[cfg(not(debug_assertions))]
                let result = send_real(
                    &p,
                    browser_profile,
                    &req,
                    review_request.as_ref(),
                    &flag,
                    &mut emit,
                );
                let _ = send.send_event(Message::AiWorker(id, WorkerEvent::Done(result)));
            })
            .map_err(|_| "Не удалось запустить запрос.")?;
        self.workers.insert(id);
        self.active = Some(Live {
            id,
            profile: profile_id.clone(),
            question: question.clone(),
            answer: String::new(),
            context_free,
            reviewed,
            complete: true,
            cancel,
        });
        Ok(
            json!({"id":id.to_string(),"question":question,"profileId":profile_id,"mode":if reviewed {"agent"} else if context_free {"chat"} else {"context"}}),
        )
    }
    fn history_for(&self, profile: &str, context_free: bool) -> Vec<Turn> {
        if !context_free {
            return vec![];
        }
        self.history
            .get(profile)
            .into_iter()
            .flatten()
            .map(|t| Turn {
                user: t.user.clone(),
                assistant: t.assistant.clone(),
            })
            .collect()
    }

    pub fn event(&mut self, id: u64, event: &WorkerEvent) -> Option<UiEvent> {
        if matches!(event, WorkerEvent::Done(_)) {
            self.workers.remove(&id);
        }
        let active = self.active.as_mut().filter(|a| a.id == id)?;
        match event {
            WorkerEvent::Output(LlmEvent::Text(text)) => {
                let n = (MAX_REPLY_BYTES - active.answer.len()).min(text.len());
                let n = text.floor_char_boundary(n);
                if n != text.len() {
                    active.complete = false;
                }
                if n == 0 {
                    return None;
                }
                let text = &text[..n];
                active.answer.push_str(text);
                Some(("delta", json!({"id":id.to_string(),"text":text})))
            }
            WorkerEvent::Output(LlmEvent::Notice(text)) => Some((
                "notice",
                json!({"id":id.to_string(),"text":text.chars().take(1500).collect::<String>()}),
            )),
            WorkerEvent::Done(result) => {
                let active = self.active.take().expect("matching active");
                if result.is_ok() && active.context_free && !active.answer.is_empty() {
                    let turns = self.history.entry(active.profile).or_default();
                    if turns.len() >= MAX_STORED_TURNS {
                        turns.pop_front();
                    }
                    turns.push_back(Turn {
                        user: active.question,
                        assistant: active.answer.chars().take(4000).collect(),
                    });
                }
                let error = result
                    .as_ref()
                    .err()
                    .map(|e| e.chars().take(1500).collect::<String>());
                Some(("end", json!({"id":id.to_string(),"error":error})))
            }
        }
    }
}
impl Drop for AiSession {
    fn drop(&mut self) {
        if let Some(a) = &self.active {
            a.cancel.store(true, Ordering::Release);
        }
    }
}
fn send_real(
    p: &AiProfile,
    browser_profile: ProfileId,
    r: &LlmRequest,
    reviewed: Option<&llm::AgentRequest>,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(LlmEvent),
) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Запрос отменён.".into());
    }
    let key = ai_profiles::get_key(p, browser_profile)
        .map_err(|_| "Не удалось получить ключ профиля из системного хранилища.")?;
    if cancel.load(Ordering::Acquire) {
        return Err("Запрос отменён.".into());
    }
    if let Some(request) = reviewed {
        llm::generate_agent(request, key.as_deref(), cancel, emit)
    } else {
        llm::generate(r, key.as_deref(), cancel, emit)
    }
}
fn qa_profiles(origin: &str) -> Vec<AiProfile> {
    [
        (
            "qa-openai",
            "OpenAI mock",
            ProviderType::OpenAiCompat,
            "/v1",
            "rustle-ok",
        ),
        (
            "qa-anthropic",
            "Anthropic mock",
            ProviderType::Anthropic,
            "/v1",
            "rustle-ok",
        ),
        (
            "qa-gemini",
            "Gemini mock",
            ProviderType::Gemini,
            "/v1beta",
            "rustle-ok",
        ),
        (
            "qa-ollama",
            "Ollama mock",
            ProviderType::Ollama,
            "",
            "rustle-ok",
        ),
        (
            "qa-no-stream",
            "No-stream mock",
            ProviderType::OpenAiCompat,
            "/v1",
            "rustle-no-stream",
        ),
        (
            "qa-small",
            "Small context mock",
            ProviderType::OpenAiCompat,
            "/v1",
            "rustle-small-context",
        ),
        (
            "qa-slow",
            "Slow mock",
            ProviderType::OpenAiCompat,
            "/v1",
            "rustle-slow",
        ),
    ]
    .into_iter()
    .map(|(id, name, provider_type, path, model)| AiProfile {
        id: id.into(),
        name: name.into(),
        provider_type,
        base_url: format!("{}{path}", origin.trim_end_matches('/')),
        model: model.into(),
        max_context_chars: 6000,
        agent_enabled: id == "qa-openai",
        stream: true,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context() -> (AiSession, Scope) {
        let mut s = AiSession::new(
            Path::new("."),
            false,
            Some("http://127.0.0.1:1234"),
            ProfileId::Default,
        );
        s.open = true;
        s.ready = true;
        let scope = Scope {
            key: ViewKey {
                id: 1,
                generation: 1,
            },
            navigation: 4,
            url: "https://example.test/a".into(),
        };
        s.capture = Some(Capture {
            id: 9,
            scope: scope.clone(),
            profile: s.profiles[0].clone(),
            question: "intent".into(),
            mode: Mode::Page,
            until: Instant::now() + PREVIEW_LIFE,
        });
        (s, scope)
    }
    const RAW: &str = r#"{"document":"123456.125","text":"immutable page","truncated":false}"#;
    #[test]
    fn preview_is_exact_one_shot_and_bound_to_view_origin_and_navigation() {
        let (mut s, scope) = context();
        let sent = s.captured(9, RAW, Some(&scope)).unwrap().unwrap();
        assert_eq!(sent["text"], "immutable page");
        assert_eq!(s.approve("9", Some(&scope)).unwrap(), 9);
        assert!(s.approve("9", Some(&scope)).is_err());
        for changed in [
            Scope {
                url: "https://other.test/a".into(),
                ..scope.clone()
            },
            Scope {
                key: ViewKey {
                    id: 2,
                    generation: 1,
                },
                ..scope.clone()
            },
            Scope {
                key: ViewKey {
                    id: 1,
                    generation: 3,
                },
                ..scope.clone()
            },
            Scope {
                navigation: 5,
                ..scope.clone()
            },
        ] {
            let (mut s, scope) = context();
            assert!(s.captured(9, RAW, Some(&scope)).unwrap().is_some());
            assert!(s.approve("9", Some(&changed)).is_err());
            assert!(s.approve("9", Some(&scope)).is_err());
        }
    }
    #[test]
    fn changing_profile_cancels_unfinished_document_capture() {
        let (mut s, scope) = context();
        s.select("qa-anthropic");
        assert!(s.captured(9, RAW, Some(&scope)).unwrap().is_none());
        assert!(s.approve("9", Some(&scope)).is_err());
    }
    #[cfg(debug_assertions)]
    #[test]
    fn qa_review_never_reads_another_test_port_or_real_site() {
        let (s, _) = context();
        assert!(s.agent_page("http://127.0.0.1:1234/probe"));
        assert!(!s.agent_page("http://127.0.0.1:1235/probe"));
        assert!(!s.agent_page("https://example.test/"));
        assert!(!s.agent_page("file:///tmp/fixture.html"));
    }

    #[test]
    fn contextless_history_is_private_to_selected_profile() {
        let (mut s, _) = context();
        s.history.insert(
            "qa-openai".into(),
            [Turn {
                user: "ordinary turn".into(),
                assistant: "ordinary answer".into(),
            }]
            .into(),
        );
        assert_eq!(s.history_for("qa-openai", true).len(), 1);
        assert!(s.history_for("qa-openai", false).is_empty());
        assert!(s.history_for("qa-anthropic", true).is_empty());
    }
}
