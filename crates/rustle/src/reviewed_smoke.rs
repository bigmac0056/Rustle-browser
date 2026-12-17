//! Drives trusted sidebar controls against the debug-only Stage 7 loopback fixture.
use super::*;

const SENSITIVE_START: usize = 2 + CASES.len() * 5;
const SENSITIVE_QUESTION: &str = "RUSTLE_STAGE7_CASE=pay TARGET=1";

const CASES: [(&str, u8, &str); 11] = [
    ("no-action", 1, "inert"),
    ("invalid", 1, "inert"),
    ("duplicate", 1, "inert"),
    ("nonterminal", 1, "inert"),
    ("slow-click", 1, "stop"),
    ("click", 1, "deny"),
    ("click", 1, "stale"),
    ("click", 1, "approve"),
    ("type", 2, "approve"),
    ("navigate", 3, "approve"),
    ("navigate", 1, "redirect"),
];

pub(crate) struct Probe {
    origin: String,
    step: usize,
    deadline: Instant,
    diagnostic: String,
}

impl Probe {
    pub fn new(origin: &str) -> Self {
        Self {
            origin: origin.trim_end_matches('/').into(),
            step: 0,
            diagnostic: String::new(),
            deadline: Instant::now() + Duration::from_secs(20),
        }
    }
    fn side(a: &App) -> AppResult<&WryView> {
        a.ai_view
            .as_ref()
            .ok_or("No AI sidebar")
            .map_err(Into::into)
    }
    fn js(a: &App, script: &str) -> AppResult<()> {
        Self::side(a)?.evaluate_script(script)?;
        Ok(())
    }
    fn fixture_status(&self) -> AppResult<Value> {
        // Debug-only caller with a validated literal 127.0.0.1 origin.
        // Never use proxies, credentials, redirects, or unbounded bodies.
        use std::io::Read;
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent();
        let response = agent.get(format!("{}/status", self.origin)).call()?;
        let mut body = String::new();
        response
            .into_body()
            .into_reader()
            .take(4096)
            .read_to_string(&mut body)?;
        Ok(serde_json::from_str(&body)?)
    }
    fn completed(case: usize) -> String {
        format!(
            "document.querySelector('#ai-history .turn:last-child .question')?.textContent === {} && !document.querySelector('#ai-history .turn:last-child .body.raw')",
            quoted(&Self::question(case))
        )
    }
    fn question(case: usize) -> String {
        let (kind, id, _) = CASES[case];
        format!("RUSTLE_STAGE7_CASE={kind} TARGET={id} RUN={case}")
    }
    pub fn pulse(&self, a: &App) -> AppResult<()> {
        if Instant::now() > self.deadline {
            return Err(format!(
                "Stage 7 smoke timed out at step {} ({})",
                self.step, self.diagnostic
            )
            .into());
        }
        if !a.shell_ready {
            return Ok(());
        }
        let step = self.step;
        let (view, script) = match step {
            0 => (&a.shell, "true".into()),
            1 => {
                if !a.ai.open || !a.ai.ready || a.tabs[a.current()].busy {
                    return Ok(());
                }
                (
                    a.content(),
                    "!!document.getElementById('qa-click') && !window.rustleAi".into(),
                )
            }
            SENSITIVE_START => {
                if a.tabs[a.current()].busy {
                    return Ok(());
                }
                (a.content(), "!!document.getElementById('qa-password')".into())
            }
            n if n == SENSITIVE_START + 1 => (
                Self::side(a)?,
                format!("document.getElementById('ai-mode').value === 'agent' && document.getElementById('ai-question').value === {} && !document.getElementById('ai-submit').disabled && document.getElementById('ai-preview').hidden && document.getElementById('ai-action-proposal').hidden && /недоступ|доступных|допустим/i.test(document.getElementById('ai-status').textContent)", quoted(SENSITIVE_QUESTION)),
            ),
            n if n == SENSITIVE_START + 2 => (
                a.content(),
                "document.getElementById('qa-sensitive-count')?.textContent === '0' && ['qa-login','qa-password','qa-pay'].every(id => document.getElementById(id)?.value === '')".into(),
            ),
            n => {
                let case = (n - 2) / 5;
                let phase = (n - 2) % 5;
                let (kind, number, intent) = CASES[case];
                match phase {
                    0 => (
                        Self::side(a)?,
                        "(()=>{const p=document.getElementById('ai-preview'); const t=document.getElementById('ai-preview-text').textContent;return (!p.hidden && !!t && !/RUSTLE_PRIVATE|qa-password|qa-sensitive/.test(t)) || (document.getElementById('ai-mode').value + ': ' + document.getElementById('ai-status').textContent)})()".into(),
                    ),
                    1 if intent == "stop" => (Self::side(a)?, "!!document.querySelector('#ai-history .turn:last-child .body.raw')?.textContent".into()),
                    1 if intent == "inert" => (Self::side(a)?, format!("({}) && !window.__stage7Token", Self::completed(case))),
                    1 => (Self::side(a)?, format!("({}) && !!window.__stage7Token && !document.getElementById('ai-action-proposal').hidden", Self::completed(case))),
                    2 if intent == "stale" => (a.content(), "document.getElementById('qa-generation')?.textContent === '1'".into()),
                    2 if intent == "redirect" => (
                        a.content(),
                        r#"!!document.querySelector('[data-rustle-agent-highlight="1"]') && !!document.getElementById('qa-destination')"#.into(),
                    ),
                    2 if matches!(intent, "deny" | "approve") => (
                        a.content(),
                        format!(r#"!!document.querySelector('[data-rustle-agent-highlight="{}"]') && document.getElementById('qa-click-count')?.textContent === '{}'"#, number, usize::from(matches!(kind, "type" | "navigate"))),
                    ),
                    2 => (a.content(), "true".into()),
                    4 if intent == "redirect" => {
                        if a.review.is_some() { return Ok(()); }
                        (a.content(), format!("location.origin === {}", quoted(&self.origin)))
                    },
                    4 if kind_is_navigate(case) && a.tabs[a.current()].busy => return Ok(()),
                    4 => (
                        a.content(),
                        match (kind, intent) {
                            ("navigate", _) => "!!document.getElementById('qa-destination')",
                            ("type", _) => "document.getElementById('qa-type')?.value === 'rustle-smoke' && document.getElementById('qa-type-count')?.textContent === '1'",
                            ("click", "approve") => "document.getElementById('qa-click-count')?.textContent === '1'",
                            _ => "document.getElementById('qa-click-count')?.textContent === '0' && document.getElementById('qa-sensitive-count')?.textContent === '0'",
                        }.into(),
                    ),
                    _ => (Self::side(a)?, format!("({}) && !window.__stage7Token && document.getElementById('ai-action-proposal').hidden",Self::completed(case))),
                }
            }
        };
        let proxy = a.proxy.clone();
        view.evaluate_script_with_callback(&script, move |value| {
            let _ = proxy.send_event(Message::Probe(step, value));
        })?;
        Ok(())
    }
    fn ask(a: &App, question: &str) -> AppResult<()> {
        Self::js(
            a,
            &format!(
                r#"(() => {{
              const profile = document.getElementById('ai-profile');
              const mode = document.getElementById('ai-mode');
              const q = document.getElementById('ai-question');
              profile.value='qa-openai'; profile.dispatchEvent(new Event('change'));
              mode.value='agent'; mode.dispatchEvent(new Event('change'));
              q.value={}; q.dispatchEvent(new Event('input'));
              document.getElementById('ai-submit').click();
            }})()"#,
                quoted(question)
            ),
        )
    }
    pub fn result(&mut self, m: &Message, a: &mut App) -> AppResult<bool> {
        let Message::Probe(step, value) = m else {
            return Ok(false);
        };
        if *step != self.step {
            return Ok(false);
        }
        if value != "true" {
            self.diagnostic = value.chars().take(200).collect();
            return Ok(false);
        }
        match self.step {
            0 => {
                a.shell
                    .evaluate_script("document.getElementById('ai-open').click()")?;
                a.navigate(&format!("{}/probe", self.origin))?;
            }
            1 => {
                Self::js(
                    a,
                    r#"(() => {
                    const ai = window.rustleAi;
                    const proposal = ai.proposal;
                    const clear = ai.proposalCleared;
                    window.rustleAi = {...ai,
                      proposal: p => { window.__stage7Token = p.token; window.__stage7Last = p.token; proposal(p); },
                      proposalCleared: p => { window.__stage7Token = null; clear(p); },
                    };
                })()"#,
                )?;
                Self::ask(a, &Self::question(0))?;
            }
            SENSITIVE_START => Self::ask(a, SENSITIVE_QUESTION)?,
            n if n == SENSITIVE_START + 1 => {}
            n if n == SENSITIVE_START + 2 => {
                let status = self.fixture_status()?;
                let count = CASES.len() as u64;
                if status["provider"].as_u64() != Some(count)
                    || status["metadata_only"].as_u64() != Some(count)
                    || status["cross_redirect"].as_u64() != Some(1)
                    || status["foreign"].as_u64() != Some(0)
                    || status["sensitive"].as_u64() != Some(1)
                    || [
                        "model_pay",
                        "excluded_marker_seen",
                        "non_metadata_context",
                        "unexpected_message_sequence",
                    ]
                    .iter()
                    .any(|k| status[*k].as_u64().unwrap_or(0) != 0)
                {
                    return Err(
                        "Fixture counters show an unexpected target, transmission or side effect."
                            .into(),
                    );
                }
                println!("PASS reviewed action sensitive page / no preview, zero form actions");
                println!(
                    "PASS fixture counts: {count} consented metadata-only requests, zero foreign requests."
                );
                return Ok(true);
            }
            n => {
                let case = (n - 2) / 5;
                let phase = (n - 2) % 5;
                let (kind, _, intent) = CASES[case];
                match (phase, intent) {
                    (0, _) => {
                        if self.fixture_status()?["provider"].as_u64() != Some(case as u64) {
                            return Err(
                                "Model request observed before explicit preview consent.".into()
                            );
                        }
                        Self::js(a, "document.getElementById('ai-confirm').click()")?;
                    }
                    (1, "inert") => {}
                    (1, "stop") => Self::js(a, "document.getElementById('ai-stop').click()")?,
                    (1, "stale") => {
                        a.content()
                            .evaluate_script("document.getElementById('qa-replace').click()")?;
                    }
                    (1, "deny" | "approve" | "redirect") => {
                        Self::js(
                            a,
                            "window.__stage7Original = window.__stage7Token; window.ipc.postMessage(JSON.stringify({v:1,action:'aiApproveAction',token:'18446744073709551615'}))",
                        )?;
                    }
                    (2, "stale") => {
                        // Submit whatever token was present at the review, even if the
                        // DOM monitor has already cleared the stale proposal.
                        Self::js(
                            a,
                            "if (window.__stage7Last) window.ipc.postMessage(JSON.stringify({v:1,action:'aiApproveAction',token:window.__stage7Last}))",
                        )?;
                    }
                    (2, "deny") => Self::js(
                        a,
                        "document.getElementById('ai-reject-action').click(); window.__stage7Token = null; window.ipc.postMessage(JSON.stringify({v:1,action:'aiApproveAction',token:window.__stage7Original}))",
                    )?,
                    (2, "approve" | "redirect") => Self::js(
                        a,
                        "document.getElementById('ai-approve-action').click(); window.ipc.postMessage(JSON.stringify({v:1,action:'aiApproveAction',token:window.__stage7Original}))",
                    )?,
                    (4, _) => {
                        println!("PASS reviewed action {kind} / {intent}");
                        if case + 1 == CASES.len() {
                            a.navigate(&format!("{}/sensitive", self.origin))?;
                        } else {
                            Self::ask(a, &Self::question(case + 1))?;
                        }
                    }
                    _ => {}
                }
            }
        }
        self.step += 1;
        self.deadline = Instant::now()
            + Duration::from_secs(if self.step >= SENSITIVE_START - 5 {
                35
            } else {
                20
            });
        Ok(false)
    }
}

fn kind_is_navigate(case: usize) -> bool {
    CASES[case].0 == "navigate"
}
