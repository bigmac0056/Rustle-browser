//! Acceptance harness against the bundled *loopback-only* fixture.
//! Never drives user accounts or an arbitrary remote site.
use crate::view::NavigationView;
use crate::{App, AppResult, Message, native_ui::Action};
use std::{
    thread,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;
use url::Url;

pub struct Probe {
    base: String,
    step: usize,
    since: Instant,
    proxy: EventLoopProxy<Message>,
    old_visit: u64,
    created: bool,
}
impl Probe {
    pub fn start(origin: &str, p: EventLoopProxy<Message>) -> AppResult<Self> {
        let u = Url::parse(origin)?;
        if u.scheme() != "http"
            || u.host_str() != Some("127.0.0.1")
            || u.port().is_none()
            || u.path() != "/"
            || u.query().is_some()
            || u.fragment().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err("Expected fixture origin http://127.0.0.1:PORT".into());
        }
        let t = p.clone();
        thread::spawn(move || {
            while t.send_event(Message::Tick).is_ok() {
                thread::sleep(Duration::from_millis(200));
            }
        });
        Ok(Self {
            base: origin.trim_end_matches('/').into(),
            step: 0,
            since: Instant::now(),
            proxy: p,
            old_visit: 0,
            created: false,
        })
    }
    fn advance(&mut self) {
        self.step += 1;
        self.since = Instant::now();
    }
    pub fn handle(&mut self, msg: &Message, app: &mut App) -> AppResult<bool> {
        if self.since.elapsed() > Duration::from_secs(20) {
            return Err(format!("navigation smoke timed out at {}", self.step).into());
        }
        let fixture_url = |path: &str| format!("{}{path}", self.base);
        if matches!(msg, Message::Tick) && app.shell_ready {
            if self.step == 0 {
                // Exercise navigation, downloads and redirects after changing
                // ownership of a local start view.
                if !self.created {
                    app.native(Action::NewTab)?;
                    self.created = true;
                    return Ok(false);
                }
                if app.start_pending() {
                    return Ok(false);
                }
                app.navigate(&fixture_url("/first"))?;
                self.advance();
                return Ok(false);
            }
            let js = match self.step {
                1 | 3 | 7 | 9 => {
                    "location.pathname==='/first' && document.title==='Rustle Stage 2 First'"
                }
                2 | 4 => {
                    "location.pathname==='/second' && document.title==='Rustle Stage 2 Second'"
                }
                5 => "Number(document.querySelector('#visit')?.dataset.count)||0",
                6 => &format!(
                    "location.pathname==='/second' && Number(document.querySelector('#visit')?.dataset.count)>{}",
                    self.old_visit
                ),
                8 => "location.pathname==='/popup' && !!document.querySelector('#popup-marker')",
                10 => "document.getElementById('matches')?.textContent==='1/2'",
                11 => "document.getElementById('matches')?.textContent==='2/2'",
                12 | 13 => {
                    let (path, bytes) = if self.step == 12 {
                        (
                            "/download/one/fixture.txt",
                            b"Rustle stage 2 download one.\n".as_slice(),
                        )
                    } else {
                        (
                            "/download/two/fixture.txt",
                            b"Rustle stage 2 download two.\n".as_slice(),
                        )
                    };
                    if app
                        .downloads
                        .borrow()
                        .matches_file(&fixture_url(path), bytes)
                    {
                        if self.step == 12 {
                            app.content().evaluate_script(
                                "document.querySelector('#download-two').click()",
                            )?;
                        } else {
                            let file = Url::from_file_path(crate::paths::fixture_path(
                                "stage2_local.html",
                            )?)
                            .map_err(|_| "bad fixture file URL")?;
                            app.navigate(file.as_str())?;
                        }
                        self.advance();
                    }
                    return Ok(false);
                }
                14 => {
                    "location.protocol==='file:' && document.querySelector('#local-marker')?.textContent==='rustle-stage2-local-file-marker'"
                }
                _ => return Err("invalid probe state".into()),
            };
            let v = if matches!(self.step, 10 | 11) {
                &app.shell
            } else {
                app.content()
            };
            let step = self.step;
            let p = self.proxy.clone();
            v.evaluate_script_with_callback(js, move |value| {
                let _ = p.send_event(Message::Probe(step, value));
            })?;
        }
        if let Message::Probe(step, s) = msg
            && *step == self.step
        {
            if self.step == 5 {
                self.old_visit = s.parse::<u64>().unwrap_or_default();
                if self.old_visit == 0 {
                    return Ok(false);
                }
            } else if s != "true" {
                return Ok(false);
            }
            println!("PASS navigation probe step {}", self.step);
            match self.step {
                1 => app
                    .content()
                    .evaluate_script("document.querySelector('#redirect').click()")?,
                2 => app.native(Action::Back)?,
                3 => app.native(Action::Forward)?,
                4 => {}
                5 => app.native(Action::Reload)?,
                6 => app.native(Action::Back)?,
                7 => app
                    .content()
                    .evaluate_script("document.querySelector('#popup').click()")?,
                8 => app.native(Action::CloseTab)?,
                9 => {
                    app.native(Action::Find)?;
                    app.find("rustle-stage2-needle", 0)?;
                }
                10 => app.find("rustle-stage2-needle", 1)?,
                11 => {
                    app.shell_command(r#"{"v":1,"action":"closeFind","value":""}"#)?;
                    app.content()
                        .evaluate_script("document.querySelector('#download-one').click()")?;
                }
                14 => {
                    println!(
                        "PASS navigation smoke: redirect/history/reload, popup, find 1/2 -> 2/2, two fresh distinct downloads, explicit local file"
                    );
                    return Ok(true);
                }
                _ => {}
            }
            self.advance();
        }
        Ok(false)
    }
}
