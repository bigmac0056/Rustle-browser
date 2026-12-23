//! Native WebKit replay with actual SQLite and loopback storage. No native
//! picker is opened by this replay; fixture paths stay inside Rustle.
use super::*;

pub(crate) struct Probe {
    origin: Url,
    restoring: bool,
    step: usize,
    deadline: Instant,
    old_private: u64,
    import_attempt: u8,
    cancelled_token: String,
}
impl Probe {
    pub fn new(origin: Url, restoring: bool) -> Self {
        Self {
            origin,
            restoring,
            step: 0,
            deadline: Instant::now() + Duration::from_secs(25),
            old_private: 0,
            import_attempt: 0,
            cancelled_token: String::new(),
        }
    }
    fn url(&self, path: &str) -> AppResult<String> {
        Ok(self.origin.join(path)?.to_string())
    }
    fn advance(&mut self, text: &str) {
        println!(
            "PASS library {} {}: {text}",
            if self.restoring { "restore" } else { "write" },
            self.step
        );
        self.step += 1;
        self.deadline = Instant::now() + Duration::from_secs(18);
    }
    fn persisted(a: &App, bookmarks: usize) -> AppResult<()> {
        let db = a.store.as_ref().ok_or("Missing QA SQLite")?;
        let history = db.list_history(200)?;
        let bookmarks_found = db.list_bookmarks(200)?;
        let saved = db.load_session()?;
        if history.len() != 2
            || history
                .iter()
                .any(|r| !r.url.contains("/normal/") || r.title.is_empty())
            || bookmarks_found.len() != bookmarks
            || saved.tabs.len() != 1
            || saved.tabs[0]
                .url
                .as_deref()
                .is_none_or(|u| !u.ends_with("/normal/read"))
            || saved.active != Some(0)
            || !saved.closed.is_empty()
        {
            return Err(format!(
                "Unexpected QA SQLite counts: history={}, bookmarks={}, session={}, closed={}",
                history.len(),
                bookmarks_found.len(),
                saved.tabs.len(),
                saved.closed.len()
            )
            .into());
        }
        Ok(())
    }
    pub fn pulse(&mut self, a: &mut App) -> AppResult<()> {
        if Instant::now() > self.deadline {
            return Err(format!("library replay timed out at {}", self.step).into());
        }
        if !a.shell_ready {
            return Ok(());
        }
        if self.step == 0 {
            if self.restoring {
                Self::persisted(a, 3)?;
                if a.tabs.len() != 1 || a.in_private() {
                    return Err("Private state survived relaunch".into());
                }
                self.advance("real SQLite retained normal history/bookmarks only; no private tabs or closed stack");
            } else {
                let db = a.store.as_ref().ok_or("No QA SQLite")?;
                if !db.list_history(1)?.is_empty()
                    || !db.list_bookmarks(1)?.is_empty()
                    || a.tabs.len() != 1
                    || a.content().url()?.starts_with("http")
                {
                    return Err("Use a fresh QA key for library write".into());
                }
                a.navigate(&self.url("/normal/write")?)?;
                self.advance("fresh normal SQLite profile; navigate to its cookie/storage writer");
            }
            return Ok(());
        }
        if self.restoring && self.step == 10 {
            let url = self.url("/normal/issues?q=rust")?;
            if a.store
                .as_ref()
                .ok_or("Missing QA store")?
                .list_history(10)?
                .iter()
                .any(|r| r.url == url && r.title == "QA Issues")
            {
                let _ = a.proxy.send_event(Message::Probe(10, "true".into()));
            }
            return Ok(());
        }
        if self.restoring && self.step >= 2 {
            let step = self.step;
            let proxy = a.proxy.clone();
            let script = match step {
                2 => {
                    "!el('library').hidden && !el('chrome').hidden && el('library').offsetHeight>250 && el('library-history').getAttribute('aria-pressed')==='true' && el('library-list').children.length>0"
                }
                3 => "!el('manage-tools').hidden && el('library-list').children.length===3",
                4 => {
                    "!el('bookmark-bar').hidden && el('bookmark-bar').children.length===1 && el('link-editor').hidden && el('library-list').children.length===4"
                }
                5..=8 => {
                    "(() => { const a=el('chrome').getBoundingClientRect(), b=el('library').getBoundingClientRect(); return !el('library').hidden && b.width>200 && b.height>150 && (a.right<=b.left || b.right<=a.left || a.bottom<=b.top || b.bottom<=a.top) && el('bookmark-bar').offsetHeight>0 })()"
                }
                _ => {
                    "el('library').hidden && el('bookmark-bar').children.length===1 && el('chrome').offsetHeight<150"
                }
            };
            a.shell.evaluate_script_with_callback(script, move |v| {
                let _ = proxy.send_event(Message::Probe(step, v));
            })?;
            return Ok(());
        }
        if !self.restoring && self.step == 10 {
            let db = a.store.as_ref().ok_or("No QA SQLite")?;
            let n = db.list_bookmarks(8)?.len();
            if let Some((token, new, duplicates, skipped)) = a.fixture_import_preview() {
                if n != 1 || (new, duplicates, skipped) != (2, 1, 2) {
                    return Err(
                        "Import preview wrote before consent or misclassified fixture".into(),
                    );
                }
                let send = |a: &mut App, action: &str, token: &str| {
                    a.shell_command(&json!({"v":1,"action":action,"token":token}).to_string())
                };
                match self.import_attempt {
                    0 => {
                        send(a, "bookmarkImportCancel", &token)?;
                        send(a, "bookmarkImportApply", &token)?;
                        self.cancelled_token = token;
                    }
                    1 => {
                        send(a, "bookmarkImportApply", &self.cancelled_token)?;
                        if !a.fixture_import_preview().is_some_and(|p| p.0 == token) {
                            return Err("Foreign/stale receipt cleared the current preview".into());
                        }
                        a.library_hide()?;
                        a.library_show(library::Kind::Bookmarks)?;
                        send(a, "bookmarkImportApply", &token)?;
                        self.cancelled_token = token;
                    }
                    2 => {
                        send(a, "bookmarkImportApply", &token)?;
                        send(a, "bookmarkImportApply", &token)?;
                        self.import_attempt += 1;
                        return Ok(());
                    }
                    _ => return Err("Consumed receipt remained live".into()),
                }
                if a.fixture_import_preview().is_some()
                    || a.store
                        .as_ref()
                        .ok_or("No QA SQLite")?
                        .list_bookmarks(8)?
                        .len()
                        != 1
                {
                    return Err("Cancel/close replay wrote a bookmark".into());
                }
                a.library_start_io(
                    library::Transfer::Import,
                    crate::paths::fixture_path("stage5_bookmarks.html")?,
                )?;
                self.import_attempt += 1;
                return Ok(());
            }
            if n == 3 {
                let path = a.dir.join("stage5-bookmark-roundtrip.html");
                if path.exists() {
                    return Err("QA export path must be new".into());
                }
                a.library_start_io(library::Transfer::Export, path)?;
                self.advance(
                    "preview classified 2 new / 1 duplicate / 2 skipped; cancel, stale, close/reopen and replay rejected; explicit Apply wrote exactly 2",
                );
            }
            return Ok(());
        }
        if !self.restoring && self.step == 11 {
            let path = a.dir.join("stage5-bookmark-roundtrip.html");
            if path.is_file() {
                let report = crate::bookmarks_html::read_import(&path)
                    .map_err(|_| "Could not read QA export")?;
                if report.bookmarks.len() != 3 || report.skipped != 0 {
                    return Err("QA export did not round-trip all 3 bookmarks".into());
                }
                a.native(Action::NewPrivateTab)?;
                a.navigate(&self.url("/private/write")?)?;
                self.advance("HTML export worker wrote valid round-trip file; private tab active at final checkpoint");
            }
            return Ok(());
        }
        let (path, value, server) = if self.restoring {
            ("/normal/read", None, None)
        } else {
            match self.step {
                1 => ("/normal/write", Some("normal-fixture"), None),
                2 => (
                    "/normal/read",
                    Some("normal-fixture"),
                    Some("normal-fixture"),
                ),
                3 => ("/private/read", None, None),
                4 => ("/private/write", Some("private-fixture"), None),
                5 => (
                    "/private/read",
                    Some("private-fixture"),
                    Some("private-fixture"),
                ),
                6 => ("/private/popup", None, None),
                7 => (
                    "/normal/read",
                    Some("normal-fixture"),
                    Some("normal-fixture"),
                ),
                8 => ("/private/read", None, None),
                9 => (
                    "/normal/read",
                    Some("normal-fixture"),
                    Some("normal-fixture"),
                ),
                12 => ("/private/write", Some("private-fixture"), None),
                _ => return Err("Unknown library replay state".into()),
            }
        };
        let script = format!(
            r#"(() => {{
            const o=window.rustleStage5Observation?.();
            return !!o&&o.ready&&o.storageAvailable&&location.pathname==={}&&
                o.storageValue==={}&&o.cookieValue==={}&&o.serverCookie==={};
        }})()"#,
            quoted(path),
            json!(value),
            json!(value),
            json!(server)
        );
        let step = self.step;
        let p = a.proxy.clone();
        a.content()
            .evaluate_script_with_callback(&script, move |v| {
                let _ = p.send_event(Message::Probe(step, v));
            })?;
        Ok(())
    }
    pub fn result(&mut self, msg: &Message, a: &mut App) -> AppResult<bool> {
        let Message::Probe(step, s) = msg else {
            return Ok(false);
        };
        if *step != self.step || s != "true" {
            return Ok(false);
        }
        if self.restoring && self.step >= 2 {
            match self.step {
                2=>a.shell_js("el('library-bookmarks').click()")?,
                3=>a.shell_js("el('new-link').click();el('link-title').value='QA';el('link-url').value='https://example.test/qa';el('link-editor').requestSubmit()")?,
                4..=7=>a.set_placement(["left","bottom","right","top"][self.step-4])?,
                8=>a.native(Action::CloseTab)?,
                9=>{
                    if !a.content().url()?.ends_with("/normal/read"){return Err("Lost original tab".into())}
                    a.content().evaluate_script("history.pushState({}, '', '/normal/issues?q=rust'); document.title='QA Issues'")?;
                }
                _=>{self.advance("same-document route and title recorded in SQLite");return Ok(true)}
            }
            self.advance("manager page and bookmark bar");
            return Ok(false);
        }
        if self.restoring {
            Self::persisted(a, 3)?;
            self.advance("restored only normal URL, normal renderer started clean per existing storage policy");
            a.shell_js("openLibrary('history')")?;
            return Ok(false);
        }
        match self.step {
            1 => {
                a.navigate(&self.url("/normal/read")?)?;
                self.advance("ordinary renderer writes cookie and localStorage");
            }
            2 => {
                if a.in_private() {
                    return Err("Normal test is private".into());
                }
                a.native(Action::NewPrivateTab)?;
                if !a.in_private() {
                    return Err("Native private WebView unavailable".into());
                }
                self.old_private = a.active;
                a.navigate(&self.url("/private/read")?)?;
                self.advance(
                    "ordinary values survived navigation and cookie was in the HTTP request",
                );
            }
            3 => {
                a.navigate(&self.url("/private/write")?)?;
                self.advance(
                    "same-origin private store could not read any normal cookies/localStorage",
                );
            }
            4 => {
                a.navigate(&self.url("/private/read")?)?;
                self.advance("private renderer can write its own cookie and localStorage");
            }
            5 => {
                a.content()
                    .evaluate_script("document.getElementById('popup').click()")?;
                self.advance("private values survived its own navigation; opened target=_blank");
            }
            6 => {
                if !a.in_private() || a.active == self.old_private {
                    return Err("Private popup lost privacy class".into());
                }
                a.close(a.active)?;
                a.select(1, false)?;
                self.advance(
                    "private target=_blank got a fresh isolated private WebView, not a normal tab",
                );
            }
            7 => {
                a.close(self.old_private)?;
                a.native(Action::NewPrivateTab)?;
                a.navigate(&self.url("/private/read")?)?;
                self.advance(
                    "normal view unchanged by private writes; closed original private view",
                );
            }
            8 => {
                if !a.in_private() {
                    return Err("Re-created private view is ordinary".into());
                }
                a.bookmark_current()?;
                a.library_show(library::Kind::History)?;
                a.ai_toggle()?;
                if a.ai.open || a.library.visible.is_some() {
                    return Err("Private data reached AI or regular library".into());
                }
                a.dirty = true;
                a.save()?;
                Self::persisted(a, 0)?;
                a.close(a.active)?;
                self.advance("new private tab clean; no private session/history/closed rows or bookmark, AI and library disabled");
            }
            9 => {
                a.library_show(library::Kind::Bookmarks)?;
                a.bookmark_current()?;
                a.library_start_io(
                    library::Transfer::Import,
                    crate::paths::fixture_path("stage5_bookmarks.html")?,
                )?;
                self.advance("normal bookmark stored; HTML worker reads only bundled fixture");
            }
            12 => {
                if !a.in_private() {
                    return Err("Final checkpoint should be private".into());
                }
                a.dirty = true;
                a.save()?;
                Self::persisted(a, 3)?;
                self.advance("SQLite snapshot contains only normal records while private data remains live in its renderer");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
