//! One human-reviewed action, bound to a single ephemeral native document.
//! The trusted sidebar sends tokens, never selectors, text to insert, or a URL to load.
use super::*;
use crate::{
    agent_protocol::{AgentAction, ParsedAction, parse_completed},
    agent_view::{Operation, ViewCommand, dispatch},
    ai_profiles::AiProfile,
    ai_session::WorkerEvent,
};

const SHORT: Duration = Duration::from_secs(12);
const LIFE: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Snapshot,
    Preview,
    Validate,
    Stream,
    Highlight,
    Ready,
    Guard,
    Apply,
    Landing,
    Verify,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: u16,
    role: String,
    label: String,
    href: Option<String>,
}

pub struct Review {
    capture: u64,
    token: Option<u64>,
    phase: Phase,
    scope: Scope,
    profile: AiProfile,
    question: String,
    targets: Vec<Target>,
    context: String,
    worker: Option<u64>,
    action: Option<AgentAction>,
    until: Instant,
    polling: Option<Instant>,
}
impl Review {
    fn gen_id(&self) -> String {
        self.capture.to_string()
    }
    fn target(&self) -> Option<&Target> {
        let id = self.action.as_ref()?.target();
        self.targets
            .get(usize::from(id.checked_sub(1)?))
            .filter(|t| t.id == id)
    }
    fn snapshot(&self, v: &Value) -> Option<(Vec<Target>, String)> {
        if v["ok"] != true || v["href"].as_str() != Some(self.scope.url.as_str()) {
            return None;
        }
        let rows = v["targets"].as_array()?;
        if rows.is_empty() || rows.len() > 32 {
            return None;
        }
        let mut targets = Vec::new();
        let mut wire = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let t = serde_json::from_value::<Target>(row.clone()).ok()?;
            if usize::from(t.id) != i + 1
                || t.label.is_empty()
                || t.label.len() > 1024
                || t.label.chars().any(unsafe_label_char)
            {
                return None;
            }
            match (t.role.as_str(), t.href.as_deref()) {
                ("button" | "textbox", None) => {}
                ("link", Some(href)) if safe_destination(&self.scope.url, href) => {}
                _ => return None,
            }
            wire.push(json!({"id":t.id,"role":t.role,"label":t.label}));
            targets.push(t);
        }
        let context = serde_json::to_string(&wire).ok()?;
        (context.chars().count() <= self.profile.max_context_chars).then_some((targets, context))
    }
    fn matches_target(&self, v: &Value) -> bool {
        v["ok"] == true
            && v["href"].as_str() == Some(self.scope.url.as_str())
            && self.target().is_some_and(|t| {
                serde_json::from_value::<Target>(v["target"].clone())
                    .ok()
                    .as_ref()
                    == Some(t)
            })
    }
    fn exit_packet(&self, message: &str) -> Value {
        // A clear following the stream applies to either a waiting receipt or an
        // already visible one. Rust has at most one in-flight request.
        json!({"id":self.worker.map(|i|i.to_string()),"text":message})
    }
}
fn unsafe_label_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}
fn safe_destination(source: &str, dest: &str) -> bool {
    if dest.len() > 4096 || !backend::is_network(dest) {
        return false;
    }
    let (Ok(s), Ok(d)) = (Url::parse(source), Url::parse(dest)) else {
        return false;
    };
    s.origin() == d.origin()
        && d.query().is_none()
        && d.fragment().is_none()
        && d.as_str() == dest
        && s != d
}
impl App {
    fn review_current(&self, r: &Review) -> bool {
        self.ai_scope().as_ref() == Some(&r.scope)
            && Instant::now() <= r.until
            && self.ai.agent_profile().as_ref() == Some(&r.profile)
    }
    fn review_dispatch(&mut self, phase: Phase, command: ViewCommand) -> AppResult<()> {
        let Some(r) = &self.review else { return Ok(()) };
        let id = r.capture;
        let proxy = self.proxy.clone();
        if dispatch(&self.content().web, command, move |result| {
            let _ = proxy.send_event(Message::AgentReply(id, phase, result));
        })
        .is_err()
        {
            self.review_clear("Не удалось проверить документ. Действие отменено.")?;
        }
        Ok(())
    }
    pub(super) fn review_ask(&mut self, profile: &str, q: &str) -> AppResult<()> {
        let q = q.trim();
        if !self.ai.idle() {
            return self.ai_notice("Сначала завершите текущий запрос.");
        }
        self.review_clear("Предыдущий запрос отменён.")?;
        self.ai.invalidate();
        let Some(p) = self.ai.agent_profile().filter(|p| p.id == profile) else {
            return self.ai_notice("Действия выключены в этом профиле.");
        };
        let Some(scope) = self
            .ai_scope()
            .filter(|s| self.ai.agent_page(&s.url) && crate::agent_view::supported())
        else {
            return self.ai_notice("Подтверждаемые действия здесь недоступны.");
        };
        if q.is_empty() || q.len() > 12000 || q.encode_utf16().count() > 3000 {
            return self.ai_notice("Введите вопрос до 3000 знаков.");
        }
        let capture = self.ai.next()?;
        self.review = Some(Review {
            capture,
            phase: Phase::Snapshot,
            scope,
            profile: p,
            question: q.into(),
            targets: vec![],
            context: String::new(),
            worker: None,
            action: None,
            token: None,
            until: Instant::now() + SHORT,
            polling: None,
        });
        self.review_dispatch(
            Phase::Snapshot,
            ViewCommand::Snapshot {
                generation: capture.to_string(),
            },
        )
    }
    pub(super) fn review_discard(&mut self, token: &str) -> AppResult<()> {
        if self.review.as_ref().is_some_and(|r| {
            matches!(r.phase, Phase::Preview | Phase::Validate) && r.gen_id() == token
        }) {
            self.review_clear("Предпросмотр отменён.")?;
        }
        Ok(())
    }
    pub(super) fn review_approve_context(&mut self, token: &str) -> AppResult<()> {
        let Some(r) = self
            .review
            .as_ref()
            .filter(|r| r.phase == Phase::Preview && r.gen_id() == token)
        else {
            return Ok(());
        };
        if !self.review_current(r) {
            return self.review_clear("Документ изменился. Запросите новый предпросмотр.");
        }
        let generation = r.gen_id();
        let r = self.review.as_mut().unwrap();
        r.phase = Phase::Validate;
        r.until = Instant::now() + SHORT;
        self.review_dispatch(Phase::Validate, ViewCommand::Validate { generation })
    }
    pub(super) fn review_clear(&mut self, message: &str) -> AppResult<()> {
        let Some(r) = self.review.take() else {
            return Ok(());
        };
        if let Some(i) = self.key_index(r.scope.key)
            && let Some(v) = &self.tabs[i].view
        {
            if r.phase == Phase::Landing {
                v.stop_review_navigation();
            }
            v.guard.clear();
            v.boundary.borrow_mut().clear();
            let _ = dispatch(&v.web, ViewCommand::Clear, |_| {});
        }
        if r.phase == Phase::Stream
            && let Some(end) = self.ai.cancel()
        {
            self.ai_event(end)?;
        }
        self.ai_event(("proposalCleared", r.exit_packet(message)))?;
        if matches!(r.phase, Phase::Snapshot | Phase::Preview | Phase::Validate) {
            self.ai_notice(message)?;
        }
        Ok(())
    }
    pub(super) fn review_completion(&self, id: u64, e: &WorkerEvent) -> Option<ParsedAction> {
        let r = self.review.as_ref()?;
        if !matches!(e, WorkerEvent::Done(Ok(())))
            || r.phase != Phase::Stream
            || r.worker != Some(id)
            || !self.review_current(r)
        {
            return None;
        }
        parse_completed(self.ai.agent_answer(id)?, r.targets.len())
    }
    pub(super) fn review_finished(
        &mut self,
        id: u64,
        e: &WorkerEvent,
        proposal: Option<ParsedAction>,
    ) -> AppResult<()> {
        if !matches!(e, WorkerEvent::Done(_)) {
            return Ok(());
        }
        let Some(r) = self
            .review
            .as_mut()
            .filter(|r| r.phase == Phase::Stream && r.worker == Some(id))
        else {
            return Ok(());
        };
        let Some(p) = proposal else {
            return self.review_clear("Ответ завершён без доступного действия.");
        };
        r.action = Some(p.action);
        let Some(t) = r.target() else {
            return self.review_clear("Нет подходящей цели.");
        };
        let supported = matches!(
            (&r.action, t.role.as_str()),
            (Some(AgentAction::Click { .. }), "button")
                | (Some(AgentAction::Type { .. }), "textbox")
                | (Some(AgentAction::Navigate { .. }), "link")
        );
        if !supported {
            return self.review_clear("Этот тип действия для выбранной цели недоступен.");
        }
        let cmd = ViewCommand::Highlight {
            generation: r.gen_id(),
            id: t.id,
        };
        r.phase = Phase::Highlight;
        r.until = Instant::now() + SHORT;
        self.review_dispatch(Phase::Highlight, cmd)
    }
    pub(super) fn review_reject(&mut self, token: &str) -> AppResult<()> {
        if self.review.as_ref().is_some_and(|r| {
            r.phase == Phase::Ready && r.token.is_some_and(|t| t.to_string() == token)
        }) {
            self.review_clear("Предложенное действие отклонено.")?;
        }
        Ok(())
    }
    pub(super) fn review_approve_action(&mut self, token: &str) -> AppResult<()> {
        let Some(r) = self
            .review
            .as_ref()
            .filter(|r| r.phase == Phase::Ready && r.token.is_some_and(|v| v.to_string() == token))
        else {
            return Ok(());
        };
        if !self.review_current(r) {
            return self.review_clear("Документ изменился. Запросите действие заново.");
        }
        let capture = r.capture;
        // Page click/input handlers can initiate navigation too. Arm the same
        // temporary origin confinement before *all* three operations.
        let dest = r
            .target()
            .and_then(|t| t.href.clone())
            .unwrap_or_else(|| r.scope.url.clone());
        let r = self.review.as_mut().unwrap();
        r.token = None;
        r.until = Instant::now() + SHORT;
        r.phase = Phase::Guard;
        let p = self.proxy.clone();
        let v = self.content();
        if crate::agent_guard::prepare(
            &v.web,
            &v.guard,
            &self.dir.join("agent-guards"),
            &dest,
            move |result| {
                let _ = p.send_event(Message::AgentReply(
                    capture,
                    Phase::Guard,
                    result.map(|_| Value::Null),
                ));
            },
        )
        .is_err()
        {
            self.review_clear("Сетевая защита недоступна. Выполните действие вручную.")?;
        }
        Ok(())
    }
    fn review_apply(&mut self) -> AppResult<()> {
        let Some(r) = self.review.as_ref() else {
            return Ok(());
        };
        if !self.review_current(r) {
            return self.review_clear("Цель устарела.");
        }
        let Some(action) = &r.action else {
            return self.review_clear("Цель недоступна.");
        };
        let operation = match action {
            AgentAction::Click { .. } => Operation::Click,
            AgentAction::Type { text, .. } => Operation::Fill(text.clone()),
            AgentAction::Navigate { .. } => Operation::Navigate,
        };
        let command = ViewCommand::Apply {
            generation: r.gen_id(),
            id: action.target(),
            operation,
        };
        self.content().boundary.borrow_mut().arm(None);
        self.review.as_mut().unwrap().phase = Phase::Apply;
        self.review_dispatch(Phase::Apply, command)
    }
    pub(super) fn review_reply(
        &mut self,
        id: u64,
        phase: Phase,
        result: &Result<Value, String>,
    ) -> AppResult<()> {
        let Some(r) = &self.review else { return Ok(()) };
        if r.capture != id
            || !(r.phase == phase || (phase == Phase::Verify && r.phase == Phase::Ready))
        {
            return Ok(());
        }
        if !self.review_current(r) {
            return self.review_clear("Документ изменился. Запросите действие заново.");
        }
        // Both adapters return only fixed, local user-facing diagnostics, not
        // WKError text, page strings, provider bodies or serialized target data.
        let v = match result {
            Ok(v) => v,
            Err(message) => return self.review_clear(message),
        };
        match phase {
            Phase::Snapshot => {
                let Some((targets, context)) = r.snapshot(v) else {
                    return self.review_clear("Нет доступных элементов в пределах лимита профиля.");
                };
                let packet = json!({"mode":"agent","token":r.gen_id(),"profileId":r.profile.id,"question":r.question,"text":context,"truncated":false,
                    "destination":format!("{} · {} · {}",r.profile.provider_type.as_str(),r.profile.base_url,r.profile.model)});
                let r = self.review.as_mut().unwrap();
                r.targets = targets;
                r.context = context;
                r.phase = Phase::Preview;
                r.until = Instant::now() + LIFE;
                self.ai_event(("preview", packet))
            }
            Phase::Validate => {
                if !self.ai.idle()
                    || r.snapshot(v).is_none_or(|(targets, context)| {
                        r.targets != targets || r.context != context
                    })
                {
                    return self.review_clear(
                        "Список элементов изменился. Сформируйте новый предпросмотр.",
                    );
                }
                let packet = match self.ai.launch(
                    r.profile.clone(),
                    r.question.clone(),
                    None,
                    Some(r.context.clone()),
                    &self.proxy,
                ) {
                    Ok(v) => v,
                    Err(e) => return self.review_clear(&e),
                };
                let r = self.review.as_mut().unwrap();
                r.worker = packet["id"].as_str().and_then(|v| v.parse::<u64>().ok());
                r.phase = Phase::Stream;
                r.until = Instant::now() + LIFE;
                self.ai_event(("begin", packet))
            }
            Phase::Highlight => {
                if !r.matches_target(v) {
                    return self.review_clear("Не удалось выделить ту же цель.");
                }
                let t = r.target().unwrap();
                let token = self.ai.next()?;
                let (kind, text) = match r.action.as_ref().unwrap() {
                    AgentAction::Click { .. } => ("click", None),
                    AgentAction::Type { text, .. } => ("type", Some(text.as_str())),
                    AgentAction::Navigate { .. } => ("navigate", None),
                };
                let packet = json!({"id":r.worker.unwrap().to_string(),"token":token.to_string(),"kind":kind,"number":t.id,"descriptor":t.label,
                    "host":Url::parse(&r.scope.url)?.origin().ascii_serialization(),"destination":t.href,"text":text});
                let r = self.review.as_mut().unwrap();
                r.token = Some(token);
                r.phase = Phase::Ready;
                r.until = Instant::now() + Duration::from_secs(60);
                self.ai_event(("proposal", packet))
            }
            Phase::Verify => {
                if !r.matches_target(v) {
                    return self.review_clear("Цель изменилась.");
                }
                self.review.as_mut().unwrap().polling = None;
                Ok(())
            }
            Phase::Guard => self.review_apply(),
            Phase::Apply => {
                if !r.matches_target(v) {
                    return self.review_clear("Не удалось подтвердить результат действия.");
                }
                let dest = r.target().and_then(|t| t.href.clone());
                if let Some(dest) = dest {
                    self.content().boundary.borrow_mut().arm(Some(dest.clone()));
                    let r = self.review.as_mut().unwrap();
                    r.phase = Phase::Landing;
                    r.until = Instant::now() + Duration::from_secs(25);
                    if self.content().load_url(&dest).is_err() {
                        self.review_clear("Не удалось открыть ссылку.")?;
                    }
                    Ok(())
                } else {
                    self.review_clear("Действие выполнено один раз.")
                }
            }
            _ => Ok(()),
        }
    }
    pub(super) fn review_landed(&mut self) -> AppResult<()> {
        if let Some(r) = self.review.as_mut().filter(|r| r.phase == Phase::Landing) {
            // WebKit has finished this exact URL; do not call stopLoading on
            // the successfully loaded document while releasing the guard.
            r.phase = Phase::Apply;
        }
        self.review_clear("Подтверждённая ссылка открыта.")
    }
    pub(super) fn review_landing(&self, key: ViewKey, url: &str) -> bool {
        self.review.as_ref().is_some_and(|r| {
            r.phase == Phase::Landing
                && r.scope.key == key
                && r.target().and_then(|t| t.href.as_deref()) == Some(url)
        })
    }
    pub(super) fn review_tick(&mut self) -> AppResult<()> {
        if self.ai.open && self.ai.ready {
            // Preserve the Stop control while the already approved document is
            // loading. No additional ask can obtain a fresh scope on a busy tab.
            let landing = self.review.as_ref().is_some_and(|r| {
                r.phase == Phase::Landing && self.tabs[self.current()].key() == r.scope.key
            });
            let available = crate::agent_view::supported()
                && self.ai.agent_profile().is_some()
                && (landing || self.ai_scope().is_some_and(|s| self.ai.agent_page(&s.url)));
            if self.review_available != Some(available) {
                self.review_available = Some(available);
                self.ai_event(("capabilities", json!({"reviewedActions":available})))?;
            }
        }
        if let Some(r) = &self.review {
            if r.until < Instant::now()
                || (r.phase != Phase::Landing && !self.review_current(r))
                || r.polling.is_some_and(|at| at.elapsed() > SHORT)
            {
                return self.review_clear("Документ изменился или время подтверждения истекло.");
            }
            if r.phase == Phase::Ready && r.polling.is_none() {
                let cmd = ViewCommand::Verify {
                    generation: r.gen_id(),
                    id: r.target().unwrap().id,
                };
                self.review.as_mut().unwrap().polling = Some(Instant::now());
                return self.review_dispatch(Phase::Verify, cmd);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn review() -> Review {
        Review {
            capture: 3,
            token: None,
            phase: Phase::Snapshot,
            scope: Scope {
                key: ViewKey {
                    id: 1,
                    generation: 2,
                },
                navigation: 3,
                url: "https://example.test/page".into(),
            },
            profile: AiProfile {
                id: "test".into(),
                name: "Fixture".into(),
                provider_type: crate::ai_profiles::ProviderType::OpenAiCompat,
                base_url: "https://provider.test/v1".into(),
                model: "fixture".into(),
                max_context_chars: 512,
                agent_enabled: true,
                stream: true,
            },
            question: "Show details".into(),
            targets: vec![],
            context: String::new(),
            worker: None,
            action: None,
            until: Instant::now() + LIFE,
            polling: None,
        }
    }
    fn rows(targets: Value) -> Value {
        json!({"ok":true,"href":"https://example.test/page","targets":targets})
    }
    #[test]
    fn preview_only_exposes_number_role_and_label_not_the_url() {
        let r = review();
        let (local, shown) = r
            .snapshot(&rows(
                json!([{"id":1,"role":"link","label":"Guide","href":"https://example.test/guide"}]),
            ))
            .unwrap();
        assert_eq!(local[0].href.as_deref(), Some("https://example.test/guide"));
        assert_eq!(
            serde_json::from_str::<Value>(&shown).unwrap(),
            json!([{"id":1,"role":"link","label":"Guide"}])
        );
    }
    #[test]
    fn snapshot_rejects_ambiguous_or_overbudget_metadata() {
        let mut r = review();
        for row in [
            json!({"id":2,"role":"button","label":"Open"}),
            json!({"id":1,"role":"button","label":"Open","selector":"button"}),
            json!({"id":1,"role":"textbox","label":"Filter","value":"not-allowed"}),
            json!({"id":1,"role":"link","label":"Guide","href":"https://other.test/guide"}),
            json!({"id":1,"role":"button","label":"Open\nmenu"}),
        ] {
            assert!(r.snapshot(&rows(json!([row]))).is_none());
        }
        r.profile.max_context_chars = 1;
        assert!(
            r.snapshot(&rows(json!([{"id":1,"role":"button","label":"Open"}])))
                .is_none()
        );
    }
    #[test]
    fn approved_links_cannot_change_origin_scheme_or_port() {
        let source = "https://example.test/page";
        for dest in [
            "https://example.test.other.test/guide",
            "http://example.test/guide",
            "https://example.test:444/guide",
            "https://user@example.test/guide",
            "https://example.test/path?key=x",
            "https://example.test/page#data",
            "javascript:void(0)",
            "file:///a",
            source,
        ] {
            assert!(!safe_destination(source, dest), "{dest}");
        }
        assert!(safe_destination(source, "https://example.test/guide"));
    }
}
