//! Deterministic native WK/WebView2 replay. Only the bundled loopback fixture and a QA key.
use super::*;

pub(crate) struct Replay {
    base: Url,
    pub restoring: bool,
    step: usize,
    deadline: Instant,
    earlier: u64,
    long_id: u64,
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
            long_id: 0,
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
    fn reorder(a: &mut App, id: u64, target: u64, position: &str) -> AppResult<()> {
        a.shell_command(
            &json!({"v":1,"action":"moveTab","id":id.to_string(),
                "targetId":target.to_string(),"position":position})
            .to_string(),
        )
    }

    #[cfg(target_os = "macos")]
    fn private_reorder(&self, a: &mut App) -> AppResult<()> {
        let normal_active = a.active_normal;
        let normal_order = a
            .tabs
            .iter()
            .map(|tab| tab.state.url.clone())
            .collect::<Vec<_>>();
        let first = a.next;
        a.create_tab(
            SessionTab {
                url: Some(self.url("/first?private-order=one")?),
                ..Default::default()
            },
            false,
            true,
            false,
        )?;
        let second = a.next;
        a.create_tab(
            SessionTab {
                url: Some(self.url("/second?private-order=two")?),
                ..Default::default()
            },
            false,
            true,
            false,
        )?;
        let original_dirty = a.dirty;
        // A private move must not flush even an already pending normal save.
        a.dirty = true;
        Self::reorder(a, second, first, "before")?;
        if !a.dirty
            || a.active != second
            || a.active_normal != normal_active
            || a.tabs.get(a.current() + 1).map(|t| t.id) != Some(first)
            || a.tabs.iter().filter(|t| t.private).count() != 2
        {
            return Err("Private reorder flushed the session or changed active identity".into());
        }
        a.dirty = original_dirty;
        let stored = a
            .store
            .as_ref()
            .ok_or("Missing QA session store")?
            .load_session()?;
        if stored.tabs.into_iter().map(|t| t.url).collect::<Vec<_>>() != normal_order {
            return Err(
                "Private reorder changed the saved normal order or persisted a private URL".into(),
            );
        }
        Ok(())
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
                if a.tabs.len() != 3
                    || i != 2
                    || t.view.is_none()
                    || !a.tabs[0].state.pinned
                    || t.state.pinned
                    || !a.tabs[0].url().ends_with("/second")
                    || a.tabs[0].view.is_some()
                    || a.tabs[1].state.pinned
                    || !a.tabs[1].url().ends_with("/popup")
                    || a.tabs[1].view.is_some()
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
                    "SQLite reordered positions, active tab, closed stack, settings and lazy background",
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
            let t = &a.tabs[a.idx(self.long_id).ok_or("missing long tab")?];
            if t.view.is_none() {
                if !(2400. ..=2600.).contains(&t.state.scroll_y) || !t.url().ends_with("/long") {
                    return Err("Offload did not capture exact URL and scroll".into());
                }
                a.select(self.long_id, false)?;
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
                    4 => "location.pathname==='/popup' && !!document.querySelector('#generation')",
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
                    "location.pathname==='/long' && scrollY>=2400 && document.querySelector('#focus')?.value===''",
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
                    let popup = a
                        .tabs
                        .iter()
                        .find(|t| t.url().ends_with("/popup") && t.view.is_none())
                        .ok_or("Missing lazy reordered tab")?
                        .id;
                    a.select(popup, false)?;
                    self.advance("persisted closed page loaded; selected lazy reordered page");
                }
                4 => {
                    a.save()?;
                    self.advance("reordered page loads when selected after restart");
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
                let first = a.tabs[0].key();
                let second = a.tabs[1].key();
                Self::reorder(a, second.id, first.id, "before")?;
                if a.tabs[0].key() != second
                    || a.tabs[1].key() != first
                    || a.active != active
                    || a.active_normal != active
                    || a.tabs.iter().any(|tab| tab.view.is_none())
                {
                    return Err("Reorder replaced a live WebView or changed active identity".into());
                }
                Self::reorder(a, second.id, first.id, "after")?;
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
                self.advance("same-origin PNG decoded; two live views reordered without replacing WebViews or changing the active ID");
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
                // A tab with SPA history must stay live. Test offload on a clean GET.
                a.create(
                    SessionTab {
                        url: Some(self.url("/long")?),
                        ..Default::default()
                    },
                    false,
                )?;
                self.long_id = a.active;
                self.earlier = a.tabs[a.current()].generation;
                self.advance("shell URL and title followed hash; same renderer");
            }
            7 => {
                a.content().evaluate_script("scrollTo(0,2500)")?;
                self.advance("scrolled clean long page");
            }
            8 => {
                a.select(2, false)?;
                self.advance("verified clean field and scroll; inactive deadline started");
            }
            10 => {
                if a.tabs[a.idx(1).ok_or("missing SPA")?].view.is_none() {
                    return Err("SPA history was discarded".into());
                }
                a.close(1)?;
                a.close(self.long_id)?;
                a.reopen()?;
                if a.active == self.long_id {
                    return Err("Reopen reused the closed tab ID".into());
                }
                self.advance(
                    "reload restored scroll and protected SPA history, close/reopen allocated distinct ID",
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
                let long = a.active;
                a.create(
                    SessionTab {
                        url: Some(self.url("/popup")?),
                        ..Default::default()
                    },
                    false,
                )?;
                let popup = a.active;
                a.select(long, false)?;
                Self::reorder(a, popup, long, "before")?;
                if a.active != long
                    || a.active_normal != long
                    || a.current()
                        .checked_sub(1)
                        .is_none_or(|i| a.tabs[i].id != popup)
                {
                    return Err("Saved reorder changed the active document".into());
                }
                a.save()?;
                #[cfg(target_os = "macos")]
                self.private_reorder(a)?;
                #[cfg(target_os = "macos")]
                self.advance("persisted the normal-tab reorder and active choice; private reorder stayed in memory");
                #[cfg(not(target_os = "macos"))]
                self.advance("persisted the normal-tab reorder and active choice");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
