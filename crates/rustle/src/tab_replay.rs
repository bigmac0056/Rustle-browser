//! Deterministic native WK/WebView2 replay. Only the bundled loopback fixture and a QA key.
use super::*;

pub(crate) struct Replay {
    base: Url,
    pub restoring: bool,
    step: usize,
    deadline: Instant,
    earlier: u64,
}
impl Replay {
    pub(crate) fn new(origin: &str, phase: &str) -> AppResult<Self> {
        let base = Url::parse(origin)?;
        let restoring = match phase {
            "write" => false,
            "restore" => true,
            _ => return Err("Expected write or restore".into()),
        };
        let key = std::env::var("RUSTLE_STATE_KEY").unwrap_or_default();
        if !key.starts_with("qa-tabs-")
            || key.len() <= 8
            || key.len() > 32
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || base.scheme() != "http"
            || base.host_str() != Some("127.0.0.1")
            || base.port().is_none()
            || base.path() != "/"
            || base.query().is_some()
            || base.fragment().is_some()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err("Replay requires an IPv4 loopback origin with port and a dedicated RUSTLE_STATE_KEY=qa-tabs-…".into());
        }
        Ok(Self {
            base,
            restoring,
            step: 0,
            deadline: Instant::now() + Duration::from_secs(20),
            earlier: 0,
        })
    }
    pub(crate) fn check(&self, s: &Session) -> AppResult<()> {
        if !self.restoring && (!s.tabs.is_empty() || !s.closed.is_empty()) {
            return Err("Replay write requires an unused QA state key".into());
        }
        for u in s
            .tabs
            .iter()
            .chain(&s.closed)
            .filter_map(|t| t.url.as_deref())
        {
            let u = Url::parse(u)?;
            if u.scheme() != "http"
                || !matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
                || u.port() != self.base.port()
                || !u.username().is_empty()
                || u.password().is_some()
            {
                return Err("Refusing a non-fixture URL stored in the replay profile".into());
            }
        }
        Ok(())
    }
    fn url(&self, path: &str) -> AppResult<String> {
        Ok(self.base.join(path)?.to_string())
    }
    fn advance(&mut self, label: &str) {
        println!(
            "PASS tabs {} step {}: {label}",
            if self.restoring { "restore" } else { "write" },
            self.step
        );
        self.step += 1;
        self.deadline = Instant::now() + Duration::from_secs(15);
    }
    pub(crate) fn pulse(&mut self, a: &mut App) -> AppResult<()> {
        if Instant::now() > self.deadline {
            return Err(format!(
                "tabs replay timed out at phase {} step {}",
                if self.restoring { "restore" } else { "write" },
                self.step
            )
            .into());
        }
        if !a.shell_ready {
            return Ok(());
        }
        if self.step == 0 {
            if self.restoring {
                let i = a.current();
                let t = &a.tabs[i];
                if a.tabs.len() != 2
                    || i != 1
                    || t.view.is_none()
                    || !a.tabs[0].state.pinned
                    || t.state.pinned
                    || !a.tabs[0].url().ends_with("/second")
                    || a.tabs[0].view.is_some()
                    || !t.url().ends_with("/long")
                    || a.closed.last().is_none_or(|tab| {
                        !tab.pinned || tab.url.as_deref().is_none_or(|u| !u.ends_with("/first"))
                    })
                    || a.config.placement != TabPlacement::Bottom
                    || t.prefs.zoom_percent != 125
                    || !t.prefs.keep_loaded
                {
                    return Err("Restored ordering, active lazy renderer, closed entry, preferences or placement differ".into());
                }
                self.advance(
                    "SQLite order, active tab, closed stack, settings and lazy background",
                );
            } else {
                if !(2..=8).contains(&a.config.inactivity_seconds) {
                    return Err("Replay requires an isolated config.json with inactivity_seconds from 2 to 8".into());
                }
                a.navigate(&self.url("/first")?)?;
                self.advance("opened first fixture");
            }
            return Ok(());
        }
        if !self.restoring && self.step == 9 {
            let t = &a.tabs[a.idx(1).ok_or("missing first tab")?];
            if t.view.is_none() {
                if !(2400. ..=2600.).contains(&t.state.scroll_y) || !t.url().ends_with("/long") {
                    return Err("Offload did not capture exact URL and scroll".into());
                }
                a.select(1, false)?;
                if a.tabs[a.current()].generation != self.earlier + 1 {
                    return Err("Offload did not rebuild one renderer generation".into());
                }
                self.advance(
                    "inactive renderer truly dropped, URL/scroll saved, next generation created",
                );
            }
            return Ok(());
        }
        if !self.restoring && self.step == 13 {
            let index = a
                .tabs
                .iter()
                .position(|t| t.url().ends_with("/long"))
                .ok_or("pinned tab missing")?;
            let t = &a.tabs[index];
            if t.inactive_since.elapsed() < Duration::from_secs(a.config.inactivity_seconds + 1) {
                return Ok(());
            }
            if t.generation != self.earlier || t.view.is_none() || t.busy || !t.prefs.keep_loaded {
                return Err(
                    "Pinned site's live renderer did not survive the inactivity deadline".into(),
                );
            }
            a.select(t.id, false)?;
            self.advance("keep_loaded preserved the inactive renderer past the timeout");
            return Ok(());
        }
        let (shell, script) = if self.restoring {
            (
                false,
                match self.step {
                    1 => {
                        "location.pathname==='/long' && scrollY>=2300 && innerWidth<780 && document.querySelector('#focus')?.value===''"
                    }
                    2 => {
                        "location.hostname==='localhost' && location.pathname==='/second' && !!document.querySelector('#generation')"
                    }
                    3 => {
                        "location.pathname==='/first' && document.querySelector('#focus')?.value===''"
                    }
                    _ => return Err("Unknown restore state".into()),
                },
            )
        } else {
            match self.step {
                1 => (
                    true,
                    "document.getElementById('address').value.endsWith('/first') && !!document.querySelector('.tab[data-active=true] img:not([hidden])')?.naturalWidth",
                ),
                2 => (
                    true,
                    "document.getElementById('address').value.endsWith('/second') && !!document.querySelector('.tab[data-active=true] img:not([hidden])')?.naturalWidth",
                ),
                3 => (
                    false,
                    "location.pathname==='/first' && document.querySelector('#focus')?.value==='retained while live'",
                ),
                4 => (
                    false,
                    "location.pathname==='/spa' && document.title==='Rustle Stage 3 SPA'",
                ),
                5 => (
                    true,
                    "document.getElementById('address').value.endsWith('/spa/pushed') && document.querySelector('.tab[data-active=true] .tabtext')?.textContent==='Rustle Stage 3 SPA Pushed'",
                ),
                6 => (
                    true,
                    "document.getElementById('address').value.endsWith('/spa/pushed#stage3-hash') && document.querySelector('.tab[data-active=true] .tabtext')?.textContent==='Rustle Stage 3 SPA Hash'",
                ),
                7 => (
                    false,
                    "location.pathname==='/long' && !!document.querySelector('#bottom')",
                ),
                8 => (
                    false,
                    "location.pathname==='/long' && scrollY>=2400 && document.querySelector('#focus')?.value==='lost after offload'",
                ),
                10 | 11 => (
                    false,
                    "location.pathname==='/long' && scrollY>=2400 && document.querySelector('#focus')?.value===''",
                ),
                12 => (
                    false,
                    "location.pathname==='/first' && !!document.querySelector('#generation')",
                ),
                14 => (false, "location.pathname==='/long' && innerWidth<780"),
                _ => return Err("Unknown replay state".into()),
            }
        };
        let p = a.proxy.clone();
        let step = self.step;
        let target = if shell { &a.shell } else { a.content() };
        target.evaluate_script_with_callback(script, move |result| {
            let _ = p.send_event(Message::Probe(step, result));
        })?;
        Ok(())
    }
    pub(crate) fn result(&mut self, msg: &Message, a: &mut App) -> AppResult<bool> {
        let Message::Probe(step, s) = msg else {
            return Ok(false);
        };
        if *step != self.step || s != "true" {
            return Ok(false);
        }
        if self.restoring {
            match self.step {
                1 => {
                    a.select(a.tabs[0].id, false)?;
                    if a.tabs[a.current()].prefs != SitePrefs::default() {
                        return Err("Settings leaked into localhost".into());
                    }
                    self.advance("scroll and effective zoom restored after a fresh process, forms not restored, exact host isolation");
                }
                2 => {
                    a.reopen()?;
                    if a.current() != 1 || !a.tabs[1].state.pinned {
                        return Err("Closed pin did not rejoin the pinned prefix".into());
                    }
                    self.advance(
                        "background tab loads only on selection; reopened persisted closed entry",
                    );
                }
                3 => {
                    a.save()?;
                    self.advance("persisted closed page loads successfully");
                    return Ok(true);
                }
                _ => {}
            }
            return Ok(false);
        }
        match self.step {
            1 => {
                a.content().evaluate_script(
                    "document.querySelector('#focus').value='retained while live'",
                )?;
                self.earlier = a.tabs[a.current()].generation;
                a.native(Action::NewTab)?;
                let mut second = self.base.join("/second")?;
                second.set_host(Some("localhost"))?;
                a.navigate(second.as_str())?;
                self.advance("data PNG visibly decoded in shell; set form and created second tab");
            }
            2 => {
                let active = a.active;
                for (id, pinned) in [(2, true), (1, true), (2, false), (2, true), (1, false)] {
                    a.shell_command(
                        &json!({"v":1,"action":"setTabPinned","id":id.to_string(),"pinned":pinned})
                            .to_string(),
                    )?;
                }
                if a.active != active
                    || a.tabs[0].id != 2
                    || !a.tabs[0].state.pinned
                    || a.tabs[1].state.pinned
                {
                    return Err("Pin order or active identity changed".into());
                }
                a.select(1, false)?;
                self.advance("second WebView loaded; same-origin PNG visibly decoded in shell");
            }
            3 => {
                if a.tabs[a.current()].generation != self.earlier {
                    return Err("Switch recreated a live renderer".into());
                }
                a.content()
                    .evaluate_script("document.querySelector('#spa').click()")?;
                self.advance("switch preserved renderer and form");
            }
            4 => {
                a.content()
                    .evaluate_script("document.querySelector('#push').click()")?;
                self.advance("normal navigation to SPA");
            }
            5 => {
                a.content()
                    .evaluate_script("document.querySelector('#hash').click()")?;
                self.advance("shell URL and title followed pushState");
            }
            6 => {
                if a.tabs[a.current()].generation != self.earlier {
                    return Err("SPA navigation recreated the WebView".into());
                }
                a.navigate(&self.url("/long")?)?;
                self.advance("shell URL and title followed hash; same renderer");
            }
            7 => {
                a.content().evaluate_script(
                    "document.querySelector('#focus').value='lost after offload'; scrollTo(0,2500)",
                )?;
                self.advance("set form and scroll in long page");
            }
            8 => {
                a.select(2, false)?;
                self.advance("verified original form and scroll; inactive deadline started");
            }
            10 => {
                a.close(1)?;
                a.reopen()?;
                if a.active == 1 {
                    return Err("Reopen reused the closed tab ID".into());
                }
                self.advance(
                    "reload restored scroll but not form, close/reopen allocated distinct ID",
                );
            }
            11 => {
                a.native(Action::NewTab)?;
                a.navigate(&self.url("/first")?)?;
                self.advance("closed tab reopened with URL and scroll");
            }
            12 => {
                a.set_tab_pinned(a.active, true)?;
                a.close(a.active)?;
                let long = a
                    .tabs
                    .iter()
                    .find(|t| t.url().ends_with("/long"))
                    .ok_or("Missing long page")?
                    .id;
                a.select(long, false)?;
                a.set_placement("bottom")?;
                a.set_site(&json!({"host":"127.0.0.1","zoom":1.25,"keepLoaded":true}))?;
                self.earlier = a.tabs[a.current()].generation;
                a.select(2, false)?;
                self.advance("applied exact-host settings and started inactive pinning check");
            }
            14 => {
                a.save()?;
                self.advance("persisted active selection, ordering, closed tab and settings before process exit");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
