//! Debug-only loopback scenario. Drives the trusted UI's actual IPC controls.
use super::*;
use crate::Message;

const PAGE_PREVIEW: &str = r#"(() => {
    const p=document.getElementById('ai-preview');
    const t=document.getElementById('ai-preview-text').textContent;
    return !p.hidden && t.includes('RUSTLE_PAGE_CONTENT_42')
      && !['RUSTLE_PRIVATE_FORM_42','RUSTLE_PRIVATE_TEXTAREA_42','RUSTLE_HIDDEN_42'].some(x=>t.includes(x))
      && document.getElementById('ai-destination').textContent.includes('127.0.0.1');
})()"#;

pub(crate) struct Probe {
    origin: String,
    step: usize,
    deadline: Instant,
}
impl Probe {
    pub fn new(origin: &str) -> Self {
        Self {
            origin: origin.trim_end_matches('/').into(),
            step: 0,
            deadline: Instant::now() + Duration::from_secs(23),
        }
    }
    fn advance(&mut self, label: &str) {
        println!("PASS AI {}: {label}", self.step);
        self.step += 1;
        self.deadline = Instant::now() + Duration::from_secs(20);
    }
    fn side(a: &App) -> AppResult<&WryView> {
        a.ai_view
            .as_ref()
            .ok_or("No AI sidebar")
            .map_err(Into::into)
    }
    fn ask(a: &App, profile: &str, mode: &str, question: &str) -> AppResult<()> {
        let js = format!(
            r#"(() => {{
            const p=document.getElementById('ai-profile'), m=document.getElementById('ai-mode');
            const q=document.getElementById('ai-question');
            if (p.value!=={}){{p.value={}; p.dispatchEvent(new Event('change'));}}
            m.value={};m.dispatchEvent(new Event('change'));
            q.value={};q.dispatchEvent(new Event('input'));
            document.getElementById('ai-submit').click();
        }})()"#,
            quoted(profile),
            quoted(profile),
            quoted(mode),
            quoted(question)
        );
        Self::side(a)?.evaluate_script(&js)?;
        Ok(())
    }
    pub fn pulse(&self, a: &App) -> AppResult<()> {
        if Instant::now() > self.deadline {
            return Err(format!("AI replay timed out at step {}", self.step).into());
        }
        if !a.shell_ready {
            return Ok(());
        }
        let p = a.proxy.clone();
        let step = self.step;
        if step == 1 {
            if a.ai.open && a.ai.ready {
                Self::side(a)?.inspect(
                    Surface::Ai,
                    a.layout().with_sidebar(true).1,
                    a.window.scale_factor(),
                    move |ok| {
                        let _ = p.send_event(Message::Probe(step, ok.to_string()));
                    },
                )?;
            }
            return Ok(());
        }
        let helper = |q: &str| {
            format!(
                r#"(() => {{
            const t=document.querySelector('#ai-history .turn:last-child');
            return t?.querySelector('.question')?.textContent==={} && !!t.querySelector('.body pre code') &&
               !t.querySelector('.body.raw') && !t.querySelector('em, a, img, script') &&
               t.querySelector('.body')?.textContent.includes('<em id="rustle-fixture-markup">literal markup</em>');
        }})()"#,
                quoted(q)
            )
        };
        let (target,script)=match step {
            0=>{
                if a.ai_view.is_some()||a.ai.open{return Err("AI sidebar not hidden by default".into());}
                (&a.shell,"document.getElementById('ai-open').getAttribute('aria-pressed')==='false'".into())
            }
            2=>(a.content(),"document.readyState==='complete' && !!document.getElementById('public-marker') && !window.rustleAi".into()),
            3|5=>(Self::side(a)?,PAGE_PREVIEW.into()),
            4=>{
                if a.tabs[a.current()].busy{return Ok(());}
                (Self::side(a)?,"document.getElementById('ai-preview').hidden && document.getElementById('ai-status').textContent.includes('изменился')".into())
            }
            6=>(Self::side(a)?,helper("Approved page fixture")),
            7=>(a.content(),"window.getSelection()?.toString()==='RUSTLE_STAGE4_SELECTION_42'".into()),
            8=>(Self::side(a)?,"!document.getElementById('ai-preview').hidden && document.getElementById('ai-preview-text').textContent==='RUSTLE_STAGE4_SELECTION_42'".into()),
            9=>(Self::side(a)?,helper("Approved selection fixture")),
            10=>(Self::side(a)?,helper("Plain RUSTLE_HISTORY_42")),
            11=>(Self::side(a)?,helper("Separate Anthropic fixture")),
            12=>(Self::side(a)?,helper("Separate Gemini fixture")),
            13=>(Self::side(a)?,helper("Separate Ollama fixture")),
            14=>(Self::side(a)?,helper("Nonstream fallback fixture")),
            15=>(Self::side(a)?,"document.querySelector('#ai-history .turn:last-child .question')?.textContent==='Small context chat fixture' && document.getElementById('ai-status').textContent.includes('Сократите вопрос')".into()),
            16=>(Self::side(a)?,"!!document.querySelector('#ai-history .turn:last-child .body.raw')?.textContent && !document.getElementById('ai-cancel').hidden".into()),
            17=>(Self::side(a)?,"!document.querySelector('#ai-history .turn:last-child .body.raw') && document.getElementById('ai-status').textContent.includes('отменён')".into()),
            18=>{
                if a.ai.open{return Ok(());}
                (&a.shell,"document.getElementById('ai-open').getAttribute('aria-pressed')==='false'".into())
            }
            _=>return Err("Unknown AI replay state".into()),
        };
        target.evaluate_script_with_callback(&script, move |v| {
            let _ = p.send_event(Message::Probe(step, v));
        })?;
        Ok(())
    }
    pub fn result(&mut self, m: &Message, a: &mut App) -> AppResult<bool> {
        let Message::Probe(step, answer) = m else {
            return Ok(false);
        };
        if *step != self.step || answer != "true" {
            return Ok(false);
        }
        let ui_click = |a: &App, name: &str| -> AppResult<()> {
            Self::side(a)?.evaluate_script(&format!(
                "document.getElementById({}).click()",
                quoted(name)
            ))?;
            Ok(())
        };
        match self.step {
            0 => {
                a.shell
                    .evaluate_script("document.getElementById('ai-open').click()")?;
                self.advance("hidden at startup; toolbar opened dedicated child");
            }
            1 => {
                a.navigate(&format!("{}/page", self.origin))?;
                self.advance("native and DOM sidebar geometry, loaded loopback page");
            }
            2 => {
                Self::ask(a, "qa-openai", "page", "Discard this preview")?;
                self.advance("site has no AI bridge; page capture explicitly requested");
            }
            3 => {
                a.native(Action::Reload)?;
                self.advance("preview displayed destination and only allowed DOM text, then reload invalidated it");
            }
            4 => {
                Self::ask(a, "qa-openai", "page", "Approved page fixture")?;
                self.advance("stale preview hidden on same-URL reload, new preview requested");
            }
            5 => {
                ui_click(a, "ai-confirm")?;
                self.advance("confirmed exact page preview");
            }
            6 => {
                a.content()
                    .evaluate_script("document.getElementById('select-it').click()")?;
                self.advance("stream rendered Markdown/code and literal HTML safely");
            }
            7 => {
                a.content()
                    .evaluate_script("window.getSelection().removeAllRanges()")?;
                Self::ask(a, "qa-openai", "selection", "Approved selection fixture")?;
                self.advance(
                    "simulated selection loss on native blur, requested selection via sidebar",
                );
            }
            8 => {
                ui_click(a, "ai-confirm")?;
                self.advance("preview only contained the selection; explicitly confirmed");
            }
            9 => {
                Self::ask(a, "qa-openai", "chat", "Plain RUSTLE_HISTORY_42")?;
                self.advance("selection request completed, ordinary chat next");
            }
            10 => {
                Self::ask(a, "qa-anthropic", "chat", "Separate Anthropic fixture")?;
                self.advance("plain chat completed under first profile");
            }
            11 => {
                Self::ask(a, "qa-gemini", "chat", "Separate Gemini fixture")?;
                self.advance("Anthropic adapter reached through sidebar");
            }
            12 => {
                Self::ask(a, "qa-ollama", "chat", "Separate Ollama fixture")?;
                self.advance("Gemini adapter reached through sidebar");
            }
            13 => {
                Self::ask(a, "qa-no-stream", "chat", "Nonstream fallback fixture")?;
                self.advance("Ollama NDJSON reached through sidebar");
            }
            14 => {
                Self::ask(a, "qa-small", "chat", "Small context chat fixture")?;
                self.advance("provider rejected stream, JSON fallback rendered");
            }
            15 => {
                Self::ask(a, "qa-slow", "chat", "Cancel this stream")?;
                self.advance("small-context chat without history rejected safely");
            }
            16 => {
                ui_click(a, "ai-cancel")?;
                self.advance("live partial stream visible before cancelling");
            }
            17 => {
                ui_click(a, "ai-close")?;
                self.advance("cancel stopped active session and closed sidebar");
            }
            18 => {
                self.advance("toolbar reset, page reclaimed sidebar zone");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
