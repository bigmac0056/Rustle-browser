//! Explicit same-window split snapshots. No provider requests or reviewed actions.
use super::*;
use crate::{ai_profiles::AiProfile, tabs::canonical_tab_id};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
};

const DESTINATION: &str = "Локальное сравнение (макет)";
const STEP: Duration = Duration::from_secs(10);
const REVIEW: Duration = Duration::from_secs(120);
const MAX_TEXT: usize = 4000;
const MAX_TITLE: usize = 120;
const MAX_QUESTION: usize = 400;
static NEXT: AtomicU64 = AtomicU64::new(1);
fn token() -> Option<u64> {
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
}

#[derive(Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
enum Wire {
    #[serde(rename = "aiComparePrepare", rename_all = "camelCase")]
    Prepare {
        v: u8,
        pair_token: String,
        profile_id: String,
        question: String,
    },
    #[serde(rename = "aiCompareApply")]
    Apply { v: u8, token: String },
    #[serde(rename = "aiCompareCancel")]
    Cancel { v: u8, token: String },
}
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Prepare(u64, String, String),
    Apply(u64),
    Cancel(u64),
}
fn decode(body: &str) -> Option<Command> {
    match serde_json::from_str(body).ok()? {
        Wire::Prepare {
            v: 1,
            pair_token,
            profile_id,
            question,
        } => {
            let id = canonical_tab_id(&pair_token)?;
            let q = question.trim();
            (!q.is_empty()
                && q.len() <= MAX_QUESTION * 4
                && q.chars().count() <= MAX_QUESTION
                && !q.chars().any(|c| forbidden(c) && !matches!(c, '\n' | '\t'))
                && !profile_id.is_empty()
                && profile_id.len() <= 80)
                .then(|| Command::Prepare(id, profile_id, q.to_owned()))
        }
        Wire::Apply { v: 1, token } => Some(Command::Apply(canonical_tab_id(&token)?)),
        Wire::Cancel { v: 1, token } => Some(Command::Cancel(canonical_tab_id(&token)?)),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Pane {
    key: ViewKey,
    navigation: u64,
    native_navigation: u64,
    url: String,
    origin: String,
}
#[derive(PartialEq)]
struct Context {
    window: u64,
    profile: ProfileId,
    space: u64,
    split_geometry: String,
    active: ViewKey,
    panes: [Pane; 2],
    provider: AiProfile,
}
struct Capability {
    token: u64,
    context: Context,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reply {
    token: u64,
    lane: usize,
    key: ViewKey,
    capture: bool,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Page {
    name: String,
    origin: String,
    text: String,
    truncated: bool,
}
struct Input {
    question: String,
    pages: [Page; 2],
}
enum Phase {
    Capture {
        question: String,
        pages: [Option<Page>; 2],
    },
    Preview(Input),
    Check {
        input: Input,
        validated: [bool; 2],
    },
}
struct Flow {
    token: u64,
    until: Instant,
    phase: Phase,
}
#[derive(Default)]
pub(super) struct State {
    capability: Option<Capability>,
    flow: Option<Flow>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    marker: String,
    href: String,
    name: String,
    text: String,
    truncated: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    marker: String,
    href: String,
}

fn frozen_page(raw: &str, id: u64, pane: &Pane) -> Option<Page> {
    let reply: Snapshot = serde_json::from_str(raw).ok()?;
    if canonical_tab_id(&reply.marker) != Some(id)
        || reply.href != pane.url
        || reply.text.trim().is_empty()
        || reply.text.len() > MAX_TEXT * 4
        || reply.text.chars().count() > MAX_TEXT
        || reply.text.chars().any(forbidden)
    {
        return None;
    }
    let label = reply.name.trim();
    let name = if label.is_empty()
        || label.contains(['/', '\\', '@', '<', '>'])
        || label.split_once(':').is_some_and(|(scheme, _)| {
            matches!(
                scheme.to_ascii_lowercase().as_str(),
                "about" | "data" | "file" | "mailto" | "javascript" | "blob"
            )
        })
        || label.starts_with(['#', '?', '~'])
        || label.chars().any(forbidden)
    {
        Url::parse(&pane.url)
            .ok()?
            .host_str()?
            .chars()
            .take(MAX_TITLE)
            .collect()
    } else {
        label.chars().take(MAX_TITLE).collect()
    };
    Some(Page {
        name,
        origin: pane.origin.clone(),
        text: reply.text,
        truncated: reply.truncated,
    })
}
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
}
fn same_document(raw: &str, id: u64, pane: &Pane) -> bool {
    serde_json::from_str::<Document>(raw)
        .is_ok_and(|r| canonical_tab_id(&r.marker) == Some(id) && r.href == pane.url)
}
fn terms(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}
fn summary(input: &Input) -> String {
    let [a, b] = &input.pages;
    let (left, right, question) = (terms(&a.text), terms(&b.text), terms(&input.question));
    let shared = left.intersection(&right).count();
    format!(
        "A: {} ({}) · {} симв.\nB: {} ({}) · {} симв.\nОбщие слова: {} · Только A: {} · Только B: {}.\nСлова из вопроса: A {} · B {}.",
        a.name,
        a.origin,
        a.text.chars().count(),
        b.name,
        b.origin,
        b.text.chars().count(),
        shared,
        left.len() - shared,
        right.len() - shared,
        left.intersection(&question).count(),
        right.intersection(&question).count()
    )
}

impl App {
    fn compare_context(&self) -> Option<Context> {
        if !self.ai.open
            || !self.ai.ready
            || self.memory
            || self.in_private()
            || self.review.is_some()
            || self.start_pending()
        {
            return None;
        }
        let provider = self.ai.compare_provider()?;
        let geometry = self
            .split_layout()
            .filter(|s| !s.suspended && s.left.is_some() && s.right.is_some())?;
        let pair = self.split.borrow();
        let pair = pair.as_ref()?;
        let pane = |key| {
            let tab = &self.tabs[self.key_index(key)?];
            let view = tab.view.as_ref()?;
            if tab.private
                || tab.busy
                || tab.space != pair.space
                || tab.pending.is_some_and(|p| p.offload)
                || !crate::compare_view::ready(&view.web)
            {
                return None;
            }
            let (native_key, native_navigation, url) = view.capture_document()?;
            if native_key != key || url != tab.url() {
                return None;
            }
            // Strict storage parsing excludes userinfo (including empty username)
            // and non-HTTP schemes. Raw address never goes to the trusted AI UI.
            storage::canonical_record_url(&url)?;
            let origin = Url::parse(&url).ok()?.origin().ascii_serialization();
            (origin != "null").then_some(Pane {
                key,
                navigation: tab.navigation,
                native_navigation,
                url,
                origin,
            })
        };
        (pair.left != pair.right).then_some(Context {
            window: self.proxy.instance(),
            profile: self.browser_profile,
            space: pair.space,
            split_geometry: geometry.receipt,
            active: self.tabs[self.current()].key(),
            panes: [pane(pair.left)?, pane(pair.right)?],
            provider,
        })
    }

    pub(super) fn compare_invalidate(&mut self) {
        let had_flow = self.compare.flow.take().is_some();
        let was_available = self.compare.capability.take().is_some();
        if had_flow {
            let _ = self.ai_event(("comparePreview", Value::Null));
        }
        if was_available {
            let _ = self.ai_event(("compareAvailability", Value::Null));
        }
    }
    fn compare_fail(&mut self) -> AppResult<()> {
        self.compare.flow = None;
        self.ai_event(("comparePreview", Value::Null))
    }

    pub(super) fn compare_tick(&mut self) -> AppResult<()> {
        let live = self.compare_context();
        if self.compare.capability.as_ref().map(|cap| &cap.context) != live.as_ref() {
            self.compare_invalidate();
            if let Some(context) = live
                && let Some(token) = token()
            {
                self.ai_event((
                    "compareAvailability",
                    json!({"pairToken":token.to_string(),"profileId":context.provider.id}),
                ))?;
                self.compare.capability = Some(Capability { token, context });
            }
        }
        if self
            .compare
            .flow
            .as_ref()
            .is_some_and(|f| Instant::now() > f.until)
        {
            self.compare_fail()?;
        }
        Ok(())
    }
    pub(super) fn compare_command(&mut self, raw: &str) -> AppResult<()> {
        let command = decode(raw);
        self.compare_tick()?;
        match command {
            Some(Command::Prepare(cap, profile, question)) => {
                if self.compare.flow.is_some() {
                    return Ok(());
                }
                if self
                    .compare
                    .capability
                    .as_ref()
                    .is_none_or(|c| c.token != cap || c.context.provider.id != profile)
                {
                    return self.compare_fail();
                }
                let Some(id) = token() else {
                    return self.compare_fail();
                };
                self.compare.flow = Some(Flow {
                    token: id,
                    until: Instant::now() + STEP,
                    phase: Phase::Capture {
                        question,
                        pages: [None, None],
                    },
                });
                self.compare_dispatch(id, true)
            }
            Some(Command::Apply(id)) => {
                if self
                    .compare
                    .flow
                    .as_ref()
                    .is_none_or(|f| f.token != id || !matches!(f.phase, Phase::Preview(_)))
                {
                    return Ok(());
                }
                let Some(Flow {
                    phase: Phase::Preview(input),
                    ..
                }) = self.compare.flow.take()
                else {
                    unreachable!()
                };
                self.compare.flow = Some(Flow {
                    token: id,
                    until: Instant::now() + STEP,
                    phase: Phase::Check {
                        input,
                        validated: [false, false],
                    },
                });
                self.compare_dispatch(id, false)
            }
            Some(Command::Cancel(id))
                if self.compare.flow.as_ref().is_some_and(|f| f.token == id) =>
            {
                self.compare_fail()
            }
            _ => Ok(()),
        }
    }
    fn compare_dispatch(&mut self, id: u64, capture: bool) -> AppResult<()> {
        let Some(cap) = &self.compare.capability else {
            return self.compare_fail();
        };
        let keys = cap.context.panes.each_ref().map(|p| p.key);
        for (lane, key) in keys.into_iter().enumerate() {
            let Some(view) = self.key_index(key).and_then(|i| self.tabs[i].view.as_ref()) else {
                return self.compare_fail();
            };
            let p = self.proxy.clone();
            let tag = Reply {
                token: id,
                lane,
                key,
                capture,
            };
            if !crate::compare_view::dispatch(&view.web, id, capture, move |value| {
                let _ = p.send_event(Message::CompareReply(tag, value));
            }) {
                return self.compare_fail();
            }
        }
        Ok(())
    }
    pub(super) fn compare_reply(&mut self, tag: Reply, raw: Option<&str>) -> AppResult<()> {
        self.compare_tick()?;
        let (Some(cap), Some(flow)) = (&self.compare.capability, &mut self.compare.flow) else {
            return Ok(());
        };
        let Some(pane) = cap.context.panes.get(tag.lane) else {
            return Ok(());
        };
        if tag.token != flow.token || tag.key != pane.key {
            return Ok(());
        }
        let completed = match &mut flow.phase {
            Phase::Capture { pages, .. } if tag.capture => {
                if pages[tag.lane].is_some() {
                    return Ok(());
                }
                let Some(page) = raw.and_then(|r| frozen_page(r, tag.token, pane)) else {
                    return self.compare_fail();
                };
                pages[tag.lane] = Some(page);
                pages.iter().all(Option::is_some)
            }
            Phase::Check { validated, .. } if !tag.capture => {
                if validated[tag.lane] {
                    return Ok(());
                }
                if !raw.is_some_and(|r| same_document(r, tag.token, pane)) {
                    return self.compare_fail();
                }
                validated[tag.lane] = true;
                validated.iter().all(|b| *b)
            }
            _ => false,
        };
        if !completed {
            return Ok(());
        }
        // Refresh both native scopes again, not only the lane that just replied.
        self.compare_tick()?;
        let Some(flow) = self.compare.flow.take() else {
            return Ok(());
        };
        match flow.phase {
            Phase::Capture {
                question,
                pages: [Some(a), Some(b)],
            } => {
                let input = Input {
                    question,
                    pages: [a, b],
                };
                let Some(cap) = self.compare.capability.as_ref() else {
                    return Ok(());
                };
                self.ai_event((
                    "comparePreview",
                    json!({"token":flow.token.to_string(),
                    "profileId":cap.context.provider.id,"destination":DESTINATION,
                    "question":input.question,"pages":input.pages}),
                ))?;
                self.compare.flow = Some(Flow {
                    token: flow.token,
                    until: Instant::now() + REVIEW,
                    phase: Phase::Preview(input),
                });
                Ok(())
            }
            Phase::Check {
                input,
                validated: [true, true],
            } => self.ai_event((
                "compareResult",
                json!({"token":flow.token.to_string(),"summary":summary(&input)}),
            )),
            _ => self.compare_fail(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pane(id: u64, host: &str) -> Pane {
        Pane {
            key: ViewKey { id, generation: 1 },
            navigation: 4,
            native_navigation: 8,
            url: format!("https://{host}/preview?fixture=secret#fragment"),
            origin: format!("https://{host}"),
        }
    }
    #[test]
    fn exact_wire_requires_strict_keys_one_shot_strings_and_bounded_question() {
        let valid = r#"{"v":1,"action":"aiComparePrepare","pairToken":"17","profileId":"local","question":"  что общего?  "}"#;
        assert_eq!(
            decode(valid),
            Some(Command::Prepare(17, "local".into(), "что общего?".into()))
        );
        assert!(decode(&valid.replace("\"17\"", "\"017\"")).is_none());
        assert!(decode(&valid.replace("\"17\"", "17")).is_none());
        assert!(decode(&valid.replace("что общего?", &"🦀".repeat(401))).is_none());
        assert!(decode(&valid.replace("\"v\":1", "\"v\":1,\"leftId\":\"1\"")).is_none());
        for bad in [
            r#"{"v":1,"action":"aiCompareApply","token":"7","token":"8"}"#,
            r#"{"v":1,"action":"aiCompareApply","token":"+7"}"#,
            r#"{"v":1,"action":"aiCompareApply","token":"0"}"#,
            r#"{"v":1,"action":"aiCompareApply","token":"18446744073709551616"}"#,
            r#"{"v":1,"action":"aiCompareApply","token":"7","url":"https://fixture.test/"}"#,
            r#"{"v":2,"action":"aiCompareCancel","token":"7"}"#,
        ] {
            assert!(decode(bad).is_none(), "{bad}");
        }
        assert_eq!(
            decode(r#"{"v":1,"action":"aiCompareCancel","token":"7"}"#),
            Some(Command::Cancel(7))
        );
    }

    #[test]
    fn frozen_preview_fields_and_mock_are_bounded_and_deterministic() {
        let left = pane(1, "left.test");
        let right = pane(2, "right.test");
        let snapshot = |p: &Pane, name: &str, text: &str| {
            json!({"marker":"8","href":p.url,"name":name,"text":text,"truncated":false}).to_string()
        };
        let a = frozen_page(&snapshot(&left, &left.url, "common onlyleft"), 8, &left).unwrap();
        let b = frozen_page(
            &snapshot(&right, "Right page", "COMMON onlyright"),
            8,
            &right,
        )
        .unwrap();
        assert_eq!(a.name, "left.test");
        assert_eq!(b.name, "Right page");
        let packet = json!([a, b]);
        assert_eq!(packet[0].as_object().unwrap().len(), 4);
        assert_eq!(packet[0]["origin"], "https://left.test");
        assert!(!packet.to_string().contains("/preview"));
        assert!(!packet.to_string().contains("fixture=secret"));
        assert!(frozen_page(&snapshot(&left, "Left", &"🦀".repeat(4001)), 8, &left).is_none());
        assert!(frozen_page(&snapshot(&left, "Left", "\u{202e}same"), 8, &left).is_none());
        assert!(frozen_page(&snapshot(&right, "Right", "ordinary"), 8, &left).is_none());
        let exact = Input {
            question: "common onlyleft".into(),
            pages: [a, b],
        };
        assert_eq!(
            summary(&exact),
            "A: left.test (https://left.test) · 15 симв.\nB: Right page (https://right.test) · 16 симв.\nОбщие слова: 1 · Только A: 1 · Только B: 1.\nСлова из вопроса: A 2 · B 1."
        );
        assert!(same_document(
            &json!({"marker":"8","href":left.url}).to_string(),
            8,
            &left
        ));
        assert!(!same_document(
            &json!({"marker":"7","href":left.url}).to_string(),
            8,
            &left
        ));
        assert!(!same_document(
            &json!({"marker":"8","href":right.url}).to_string(),
            8,
            &left
        ));
        assert!(!same_document(
            &snapshot(&left, "Left", "capture not validate"),
            8,
            &left
        ));
    }
}
