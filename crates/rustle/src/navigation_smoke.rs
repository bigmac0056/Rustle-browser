//! Acceptance harness against the bundled *loopback-only* fixture.
//! Never drives user accounts or an arbitrary remote site.
use crate::WindowProxy;
use crate::view::NavigationView;
use crate::{App, AppResult, Message, native_ui::Action};
use std::{
    thread,
    time::{Duration, Instant},
};
use url::Url;

const START_DOCUMENT: &str = "location.href==='about:blank' && document.body?.dataset.surface==='content' && typeof window.rustleStartPage?.apply==='function'";

pub struct Probe {
    base: String,
    step: usize,
    since: Instant,
    proxy: WindowProxy,
    old_visit: u64,
    created: bool,
}
impl Probe {
    pub fn start(origin: &str, p: WindowProxy) -> AppResult<Self> {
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
            return Err(format!(
                "navigation smoke timed out at {}, downloads {:?}",
                self.step,
                app.downloads.borrow().summary()
            )
            .into());
        }
        let fixture_url = |path: &str| format!("{}{path}", self.base);
        if matches!(msg, Message::Tick) && app.shell_ready {
            if self.step == 0 {
                // Do not replace a still-loading embedded document: it must
                // actually be present in this child's history before leaving.
                if !self.created {
                    app.native(Action::NewTab)?;
                    self.created = true;
                    return Ok(false);
                }
                if app.start_pending() {
                    return Ok(false);
                }
            }
            // A matching DOM alone cannot prove the toolbar will dispatch its
            // next Back/Forward. The native flags drive both toolbar and keys.
            #[cfg(target_os = "windows")]
            if let Some((back, forward)) = match self.step {
                0 => Some((false, false)),
                1 | 2 | 6 => Some((true, false)),
                3 | 5 => Some((true, true)),
                4 => Some((false, true)),
                _ => None,
            } && (
                app.content().can_go_back()?,
                app.content().can_go_forward()?,
            ) != (back, forward)
            {
                return Ok(false);
            }
            let js = match self.step {
                0 | 4 => START_DOCUMENT,
                #[cfg(target_os = "macos")]
                1 => {
                    r#"(() => {
                  if (location.pathname!='/first' || document.title!=='Rustle Stage 2 First') return 0;
                  if (!window.PublicKeyCredential?.isUserVerifyingPlatformAuthenticatorAvailable) return 1;
                  window.qaPlatform ??= (PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable()
                    .then(ok=>window.qaResult=ok?3:2,()=>window.qaResult=1));
                  return window.qaResult || 0;
                })()"#
                }
                3 | 5 | 9 | 11 => {
                    "location.pathname==='/first' && document.title==='Rustle Stage 2 First'"
                }
                #[cfg(not(target_os = "macos"))]
                1 => "location.pathname==='/first' && document.title==='Rustle Stage 2 First'",
                2 | 6 => {
                    "location.pathname==='/second' && document.title==='Rustle Stage 2 Second'"
                }
                7 => "Number(document.querySelector('#visit')?.dataset.count)||0",
                8 => &format!(
                    "location.pathname==='/second' && Number(document.querySelector('#visit')?.dataset.count)>{}",
                    self.old_visit
                ),
                10 => "location.pathname==='/popup' && !!document.querySelector('#popup-marker')",
                12 => "document.getElementById('matches')?.textContent==='1/2'",
                13 => "document.getElementById('matches')?.textContent==='2/2'",
                14 | 15 => {
                    let (path, bytes) = if self.step == 14 {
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
                        if self.step == 14 {
                            // WebView2 may suppress successive script-triggered downloads.
                            // Exercise the second attachment through the address bar route,
                            // retaining the exact filename collision and byte checks.
                            #[cfg(target_os = "windows")]
                            app.navigate(&fixture_url("/download/two/fixture.txt"))?;
                            #[cfg(not(target_os = "windows"))]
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
                16 => {
                    "location.protocol==='file:' && document.querySelector('#local-marker')?.textContent==='rustle-stage2-local-file-marker'"
                }
                #[cfg(target_os = "macos")]
                17 => {
                    "location.pathname==='/empty404' && document.body.innerText.includes('HTTP 404')"
                }
                #[cfg(target_os = "macos")]
                18 => {
                    "location.pathname==='/empty500' && document.body.innerText.includes('HTTP 500')"
                }
                #[cfg(target_os = "macos")]
                19 => "location.pathname==='/first' && document.readyState==='complete'",
                #[cfg(target_os = "macos")]
                20 => "window.qaBlob || ''",
                _ => return Err("invalid probe state".into()),
            };
            let v = if matches!(self.step, 12 | 13) {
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
            #[cfg(target_os = "macos")]
            if self.step == 20 {
                if let Ok(url) = serde_json::from_str::<String>(s)
                    && url.starts_with("blob:")
                    && app.downloads.borrow().matches_file(&url, b"blob fixture")
                {
                    println!("PASS native blob download, journal and byte check");
                    return Ok(true);
                }
                return Ok(false);
            }
            if cfg!(target_os = "macos") && self.step == 1 {
                let status = match s.as_str() {
                    "1" => "unsupported or error",
                    "2" => "false",
                    "3" => "true",
                    _ => return Ok(false),
                };
                println!("WebAuthn platform authenticator (fixture): {status}");
            } else if self.step == 7 {
                self.old_visit = s.parse::<u64>().unwrap_or_default();
                if self.old_visit == 0 {
                    return Ok(false);
                }
            } else if s != "true" {
                return Ok(false);
            }
            println!("PASS navigation probe step {}", self.step);
            match self.step {
                0 => app.navigate(&fixture_url("/first"))?,
                1 => app
                    .content()
                    .evaluate_script("document.querySelector('#redirect').click()")?,
                3 if !cfg!(target_os = "windows") => {
                    // Returning to the previous embedded document is the
                    // WebView2 contract under test. Keep WKWebView's original
                    // first -> second forward traversal in the shared probe.
                    app.native(Action::Forward)?;
                    self.step = 5;
                }
                2 | 3 | 8 => app.native(Action::Back)?,
                4 | 5 => app.native(Action::Forward)?,
                7 => app.native(Action::Reload)?,
                9 => app
                    .content()
                    .evaluate_script("document.querySelector('#popup').click()")?,
                10 => app.native(Action::CloseTab)?,
                11 => {
                    app.native(Action::Find)?;
                    app.find("rustle-stage2-needle", 0)?;
                }
                12 => app.find("rustle-stage2-needle", 1)?,
                13 => {
                    app.shell_command(r#"{"v":1,"action":"closeFind","value":""}"#)?;
                    app.content()
                        .evaluate_script("document.querySelector('#download-one').click()")?;
                }
                16 => {
                    println!(
                        "PASS navigation smoke: {}, reload, popup, find 1/2 -> 2/2, two fresh distinct downloads, explicit local file",
                        if cfg!(target_os = "windows") {
                            "start -> first -> second -> first -> start -> first -> second"
                        } else {
                            "start -> first -> second -> first -> second"
                        }
                    );
                    #[cfg(not(target_os="macos"))]
                    return Ok(true);
                    #[cfg(target_os="macos")]
                    app.navigate(&fixture_url("/empty404"))?;
                }
                #[cfg(target_os="macos")]
                17=>app.navigate(&fixture_url("/empty500"))?,
                #[cfg(target_os="macos")]
                18=>app.navigate(&fixture_url("/first"))?,
                #[cfg(target_os="macos")]
                19=>app.content().evaluate_script("const a=document.createElement('a'); a.href=window.qaBlob=URL.createObjectURL(new Blob(['blob fixture'])); a.download='fixture-blob.txt'; document.body.append(a); a.click()")?,
                _ => {}
            }
            self.advance();
        }
        Ok(false)
    }
}
