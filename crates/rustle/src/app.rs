//! App-owned tab lifecycle. Web content cannot issue any of these commands.
use crate::{
    AppResult, Message,
    adblock_engine::Source,
    ai_session::{AiSession, Ask, Scope, UiEvent},
    backend::{self, WryEngine, WryView},
    blocker::Blocker,
    downloads::Downloads,
    native_ui::{Action, NativeUi},
    storage::{self, BrowserStore, Config, Session, SessionTab, SitePrefs},
    tabs::{ABOUT, CALLBACK_TIMEOUT, Pending, Tab, ViewKey, clip_title, safe_scroll},
    view::NavigationView,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustle_core::{BrowserEngine, Surface, TabLayout, TabPlacement, TabView, parse_address};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use tao::{event_loop::EventLoopProxy, window::Window};
use url::Url;

#[path = "adblock_replay.rs"]
pub(crate) mod ad_replay;
#[path = "ai_smoke.rs"]
pub(crate) mod ai_smoke;
#[path = "ai_view.rs"]
mod ai_view;
#[path = "library.rs"]
pub(crate) mod library;
#[path = "library_smoke.rs"]
pub(crate) mod library_smoke;
#[path = "tab_replay.rs"]
pub(crate) mod replay;
#[path = "reviewed.rs"]
pub(crate) mod reviewed;
#[path = "reviewed_smoke.rs"]
pub(crate) mod reviewed_smoke;

pub struct Launch<'a> {
    pub ephemeral: bool,
    pub placement: TabPlacement,
    pub replay: Option<&'a replay::Replay>,
    pub ad_fixture: Option<Url>,
    pub ai_mock: Option<&'a str>,
    pub library_fixture: Option<&'a Url>,
    pub avoid_focus: bool,
    pub release_state: Option<PathBuf>,
    pub memory: Option<&'a crate::memory_benchmark::Workload>,
}

pub struct App {
    menu: NativeUi,
    ai_view: Option<WryView>,
    ai: AiSession,
    review: Option<reviewed::Review>,
    review_available: Option<bool>,
    pub shell: WryView,
    tabs: Vec<Tab>,
    pub window: Window,
    pub downloads: Rc<RefCell<Downloads>>,
    active: u64,
    active_normal: u64,
    private_available: bool,
    library: library::Library,
    next: u64,
    closed: Vec<SessionTab>,
    proxy: EventLoopProxy<Message>,
    find_revision: u64,
    poll_stamp: u64,
    pub shell_ready: bool,
    last_page: Option<PageUi>,
    store: Option<BrowserStore>,
    config: Config,
    dir: PathBuf,
    dirty: bool,
    last_save: Instant,
    accept_focus: bool,
    memory: bool,
    blocker: Blocker,
    pending_blocker_reload: Option<(ViewKey, String)>,
    #[cfg(target_os = "macos")]
    estimate: Option<(crate::blocker::EstimateToken, Option<usize>, Instant)>,
    #[cfg(target_os = "macos")]
    estimate_serial: u64,
}
#[derive(PartialEq, Eq)]
struct PageUi {
    id: u64,
    url: String,
    title: String,
    back: bool,
    forward: bool,
}

fn quoted(value: &str) -> String {
    serde_json::to_string(value).expect("strings serialize")
}
fn host(url: &str) -> Option<String> {
    if !backend::is_network(url) {
        return None;
    }
    crate::storage::normalized_host(url)
}
fn icon_png(value: &str) -> Option<String> {
    if value.len() > 8192 {
        return None;
    }
    let payload = value.strip_prefix("data:image/png;base64,")?;
    let raw = STANDARD.decode(payload).ok()?;
    const PNG_HEADER: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x18\0\0\0\x18";
    const PNG_END: &[u8] = b"\0\0\0\0IEND\xaeB\x60\x82";
    (raw.starts_with(PNG_HEADER) && raw.ends_with(PNG_END)).then(|| value.to_owned())
}
impl App {
    pub fn new(
        window: Window,
        proxy: EventLoopProxy<Message>,
        opts: Launch<'_>,
    ) -> AppResult<Self> {
        let Launch {
            ephemeral: testing,
            placement: test_placement,
            replay,
            ad_fixture,
            ai_mock,
            library_fixture,
            avoid_focus,
            release_state,
            memory,
        } = opts;
        let release_test = release_state.is_some();
        let dir = match (release_state, memory) {
            (Some(dir), _) => dir,
            (None, Some(benchmark)) => benchmark.dir.clone(),
            (None, None) => crate::paths::state_dir()?,
        };
        let (store, config, saved) = if testing {
            (
                None,
                Config {
                    placement: test_placement,
                    inactivity_seconds: 0,
                    adblock_network: memory.is_none(),
                    adblock_cosmetic: memory.is_none(),
                    ..Config::default()
                },
                Session::default(),
            )
        } else {
            let store = BrowserStore::open(&dir)?;
            let saved = store.load_session()?;
            (Some(store), Config::load(&dir), saved)
        };
        if let Some(r) = replay {
            r.check(&saved)?;
        }
        if let Some(source) = ad_fixture.as_ref().or(library_fixture) {
            for raw in saved
                .tabs
                .iter()
                .chain(saved.closed.iter())
                .filter_map(|t| t.url.as_deref())
            {
                let u = Url::parse(raw)?;
                if !matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
                    || u.port() != source.port()
                    || u.scheme() != "http"
                {
                    return Err(
                        "Локальный тестовый профиль содержит адрес не от своей фикстуры.".into(),
                    );
                }
            }
        }
        let normal = !testing
            && !release_test
            && replay.is_none()
            && ad_fixture.is_none()
            && library_fixture.is_none();
        let allow = store
            .as_ref()
            .map(BrowserStore::adblock_allowlist)
            .transpose()?
            .unwrap_or_default();
        let source = ad_fixture
            .clone()
            .map(Source::Fixture)
            .or_else(|| normal.then_some(Source::Public));
        let blocker = Blocker::new(&dir, allow, source, proxy.clone());
        let downloads = Rc::new(RefCell::new(Downloads::new(crate::paths::download_base(
            &dir,
            release_test || memory.is_some(),
        ))));
        let p = proxy.clone();
        let menu = NativeUi::install(&window, move |a| {
            let _ = p.send_event(Message::Native(a));
        })?;
        let extent = window.inner_size().to_logical::<f64>(window.scale_factor());
        let l = TabLayout::new(extent.width, extent.height, config.placement);
        let shell = WryEngine {
            parent: &window,
            proxy: proxy.clone(),
            files: Default::default(),
            downloads: downloads.clone(),
            initial: None,
            private: false,
            memory_url: None,
            #[cfg(target_os = "windows")]
            state_dir: &dir,
        }
        .create_view(Surface::Shell, l.shell)?;
        let mut tabs: Vec<_> = saved
            .tabs
            .into_iter()
            .enumerate()
            .map(|(i, t)| Tab::new(i as u64 + 1, t))
            .collect();
        if let Some(benchmark) = memory {
            tabs = benchmark
                .urls
                .iter()
                .enumerate()
                .map(|(i, url)| {
                    Tab::new(
                        i as u64 + 1,
                        SessionTab {
                            url: Some(url.clone()),
                            ..SessionTab::default()
                        },
                    )
                })
                .collect();
        }
        if tabs.is_empty() {
            tabs.push(Tab::new(1, SessionTab::default()));
        }
        let active = tabs.get(saved.active.unwrap_or(0)).unwrap_or(&tabs[0]).id;
        let next = tabs.len() as u64 + 1;
        let mut app = Self {
            menu,
            ai_view: None,
            review: None,
            review_available: None,
            ai: AiSession::new(&dir, normal, ai_mock),
            shell,
            tabs,
            window,
            downloads,
            active,
            active_normal: active,
            private_available: memory.is_none()
                && cfg!(any(target_os = "macos", target_os = "windows")),
            library: Default::default(),
            next,
            closed: saved.closed,
            proxy,
            find_revision: 0,
            poll_stamp: 0,
            shell_ready: false,
            last_page: None,
            store,
            config,
            dir,
            dirty: true,
            last_save: Instant::now(),
            accept_focus: !avoid_focus,
            memory: memory.is_some(),
            blocker,
            pending_blocker_reload: None,
            #[cfg(target_os = "macos")]
            estimate: None,
            #[cfg(target_os = "macos")]
            estimate_serial: 0,
        };
        if memory.is_some() {
            // Materialize every actual native view; only the first is shown
            // and focused, after all initially hidden children were created.
            for i in 0..app.tabs.len() {
                app.load(app.tabs[i].id)?;
            }
            app.resize()?;
            app.focus_content()?;
        } else {
            app.load(active)?;
            app.resize()?;
        }
        Ok(app)
    }
    pub(crate) fn memory_tab(&self, key: ViewKey) -> Option<usize> {
        (self.memory && key.generation == 1)
            .then(|| self.key_index(key))
            .flatten()
    }
    pub(crate) fn memory_ready(&self, urls: &[String]) -> AppResult<bool> {
        use crate::memory_benchmark::{HEIGHT, WIDTH};
        if !self.memory || !self.shell_ready || self.active != 1 || self.tabs.len() != urls.len() {
            return Ok(false);
        }
        let size = self
            .window
            .inner_size()
            .to_logical::<f64>(self.window.scale_factor());
        if (size.width - WIDTH).abs() > 1. || (size.height - HEIGHT).abs() > 1. {
            return Err(
                "Rustle's macOS content window did not reach requested benchmark dimensions."
                    .into(),
            );
        }
        for (t, expected) in self.tabs.iter().zip(urls) {
            let Some(v) = &t.view else {
                return Ok(false);
            };
            if t.generation != 1 || t.busy || &v.url()? != expected {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A real write/read roundtrip confined to the explicitly validated QA root.
    /// The dummy download is allocated here; no HTTP request is made.
    pub fn check_release_smoke(&mut self) -> AppResult<()> {
        self.save()?;
        let db = self.store.as_ref().ok_or("Missing QA database")?;
        if db.load_session()?.tabs.len() != 1 || !self.dir.join("browser.sqlite3").is_file() {
            return Err("Packaged SQLite did not use the selected QA state directory.".into());
        }
        let key = self.tabs[self.current()].key();
        let url = "https://release-smoke.invalid/receipt.txt";
        let mut target = PathBuf::new();
        let bytes = b"Rustle package QA, no network.\n";
        let mut d = self.downloads.borrow_mut();
        if !d.start(key, url, &mut target) || !target.starts_with(self.dir.join("downloads")) {
            return Err("Packaged download path escaped the QA state directory.".into());
        }
        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?
            .write_all(bytes)?;
        d.finish(key, url, Some(&target), true);
        if !d.matches_file(url, bytes) {
            return Err("Packaged download write/read check failed.".into());
        }
        println!("PASS release state: SQLite and project-free download destination");
        Ok(())
    }

    pub fn layout(&self) -> TabLayout {
        let s = self
            .window
            .inner_size()
            .to_logical::<f64>(self.window.scale_factor());
        TabLayout::new(s.width, s.height, self.config.placement)
            .with_library(self.config.placement, self.library.visible.is_some())
    }
    pub fn resize(&self) -> AppResult<()> {
        let l = self.layout();
        let (page, side) = l.with_sidebar(self.ai.open);
        if let Some(v) = &self.ai_view {
            if side.has_area() {
                v.set_bounds(side)?;
            }
            v.set_visible(side.has_area())?;
        }
        if l.shell.has_area() {
            self.shell.set_bounds(l.shell)?;
        }
        self.shell.set_visible(l.shell.has_area())?;
        for t in &self.tabs {
            if let Some(v) = &t.view {
                let shown = t.id == self.active && page.has_area();
                if shown {
                    v.set_bounds(page)?;
                }
                v.set_visible(shown)?;
            }
        }
        Ok(())
    }
    fn idx(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    fn current(&self) -> usize {
        self.idx(self.active).expect("active tab exists")
    }
    fn key_index(&self, key: ViewKey) -> Option<usize> {
        self.idx(key.id)
            .filter(|&i| self.tabs[i].view.is_some() && self.tabs[i].key() == key)
    }
    pub(crate) fn in_private(&self) -> bool {
        self.tabs[self.current()].private
    }
    pub fn content(&self) -> &WryView {
        self.tabs[self.current()]
            .view
            .as_ref()
            .expect("active view exists")
    }
    pub fn save(&mut self) -> AppResult<()> {
        if self.dirty && self.store.is_some() {
            let session = Session {
                tabs: self
                    .tabs
                    .iter()
                    .filter(|t| !t.private)
                    .map(|t| t.state.clone())
                    .collect(),
                active: self
                    .tabs
                    .iter()
                    .filter(|t| !t.private)
                    .position(|t| t.id == self.active_normal),
                closed: self.closed.clone(),
            };
            if let Some(db) = &mut self.store {
                db.save_session(&session)?;
            }
        }
        self.dirty = false;
        self.last_save = Instant::now();
        Ok(())
    }
    fn shell_js(&self, js: &str) -> AppResult<()> {
        if self.shell_ready {
            self.shell.evaluate_script(js)?;
        }
        Ok(())
    }
    pub fn status(&self, msg: &str) -> AppResult<()> {
        self.shell_js(&format!("window.rustleUi?.status({})", quoted(msg)))
    }
    fn page(&mut self) -> AppResult<()> {
        if !self.shell_ready {
            return Ok(());
        }
        let t = &self.tabs[self.current()];
        let view = self.content();
        let snapshot = PageUi {
            id: t.id,
            url: if t.url() == ABOUT {
                String::new()
            } else {
                t.url().to_owned()
            },
            title: t.title().to_owned(),
            back: view.can_go_back()?,
            forward: view.can_go_forward()?,
        };
        if self.last_page.as_ref() == Some(&snapshot) {
            return Ok(());
        }
        if t.private {
            self.window.set_title("Приватная вкладка · Rustle");
        } else {
            self.window
                .set_title(&format!("{} · Rustle", snapshot.title));
        }
        self.shell_js(&format!(
            "window.rustleUi?.page({},{},{})",
            quoted(&snapshot.url),
            snapshot.back,
            snapshot.forward
        ))?;
        self.last_page = Some(snapshot);
        Ok(())
    }
    fn tabs_ui(&self) -> AppResult<()> {
        let current = &self.tabs[self.current()];
        let site=current.prefs_host.as_ref().filter(|_|!current.private).map(|domain|json!({"host":domain,"zoom":f64::from(current.prefs.zoom_percent)/100.,"keepLoaded":current.prefs.keep_loaded}));
        let entries = self
            .tabs
            .iter()
            .map(|t| {
                let mut entry =
                    json!({"id":t.id.to_string(),"title":t.title(),"unloaded":t.view.is_none(),"private":t.private});
                if let Some(icon) = &t.icon {
                    entry["icon"] = json!(icon);
                }
                entry
            })
            .collect::<Vec<_>>();
        #[cfg(target_os = "macos")]
        let estimate = self
            .estimate
            .as_ref()
            .filter(|(token, _, _)| {
                !current.private
                    && token.key == current.key()
                    && token.revision == self.blocker.revision()
                    && token.url == current.url()
            })
            .and_then(|(_, n, _)| *n);
        #[cfg(not(target_os = "macos"))]
        let estimate: Option<usize> = None;
        let bh = (!current.private).then(|| host(current.url())).flatten();
        let bypass = bh.as_deref().is_some_and(|h| self.blocker.excluded(h));
        let phase = if self.blocker.usable() && !current.blocker_applied {
            "failed"
        } else {
            self.blocker.phase()
        };
        let adblock = json!({"host":bh,"siteDisabled":bypass,"network":self.config.adblock_network,
            "cosmetic":self.config.adblock_cosmetic,"scriptlets":self.config.adblock_scriptlets,"state":phase,
            "estimate":estimate,"platform":if cfg!(target_os="macos") {"macos"} else {"preview"}});
        let msg = json!({"v":1,"activeId":self.active.to_string(),"placement":self.config.placement.as_str(),
                       "canReopen":!current.private&&!self.closed.is_empty(),"tabs":entries,"site":site,"adblock":adblock,
                       "activePrivate":current.private,"privateAvailable":self.private_available});
        self.shell_js(&format!("window.rustleUi?.tabs({msg})"))
    }
    fn load(&mut self, id: u64) -> AppResult<()> {
        let i = self.idx(id).ok_or("Unknown tab")?;
        if self.tabs[i].view.is_some() {
            return Ok(());
        }
        let bounds = self.layout().with_sidebar(self.ai.open).0;
        let t = &mut self.tabs[i];
        if t.generation > 0 && t.state.url.is_some() {
            t.history_skip_load = true;
        }
        t.generation = t
            .generation
            .checked_add(1)
            .ok_or("Too many renderer generations")?;
        t.files = Default::default();
        let url = backend::is_network(t.url()).then(|| t.url().to_owned());
        let mut view = WryEngine {
            parent: &self.window,
            proxy: self.proxy.clone(),
            files: t.files.clone(),
            downloads: self.downloads.clone(),
            initial: Some(t.key()),
            private: t.private,
            memory_url: if self.memory { url.clone() } else { None },
            #[cfg(target_os = "windows")]
            state_dir: &self.dir,
        }
        .create_view(Surface::Content, bounds)?;
        t.blocker_applied = !self.memory
            && allow_platform_blocker(t.private)
            && apply_blocker(&self.blocker, &self.config, &mut view);
        let starting_network = url.is_some();
        if let Some(url) = url {
            view.load_url(&url)?;
        }
        t.view = Some(view);
        t.prefs_host = None;
        t.pending_scroll =
            (starting_network && (t.state.scroll_x != 0. || t.state.scroll_y != 0.)).then_some(0);
        t.busy(starting_network);
        t.repaint = true;
        self.refresh_site(i)?;
        Ok(())
    }
    fn refresh_site(&mut self, i: usize) -> AppResult<bool> {
        let t = &mut self.tabs[i];
        let h = (!t.private).then(|| host(t.url())).flatten();
        if t.prefs_host == h {
            return Ok(false);
        }
        let prefs = match (&self.store, &h) {
            (Some(db), Some(h)) => db.site(h)?,
            _ => SitePrefs::default(),
        };
        t.prefs_host = h;
        t.prefs = prefs;
        if let Some(v) = &t.view {
            v.zoom(f64::from(prefs.zoom_percent) / 100.)?;
        }
        Ok(true)
    }
    fn set_site(&mut self, obj: &Value) -> AppResult<()> {
        if self.in_private() {
            return Ok(());
        }
        let i = self.current();
        if self.sync_url(i)? {
            self.page()?;
            self.tabs_ui()?;
        }
        let t = &mut self.tabs[i];
        let Some(h) = t
            .prefs_host
            .as_deref()
            .filter(|h| obj["host"].as_str() == Some(*h))
        else {
            return Ok(());
        };
        let mut pref = t.prefs;
        if let Some(z) = obj["zoom"].as_f64().filter(|z| (0.50..=2.00).contains(z)) {
            pref.zoom_percent = (z * 100.).round() as u16;
        }
        if let Some(k) = obj["keepLoaded"].as_bool() {
            pref.keep_loaded = k;
        }
        if let Some(s) = &self.store {
            s.set_site(h, pref)?;
        }
        let current_host = h.to_owned();
        for tab in &mut self.tabs {
            if tab.prefs_host.as_deref() == Some(&current_host) {
                tab.prefs = pref;
                if let Some(v) = &tab.view {
                    v.zoom(f64::from(pref.zoom_percent) / 100.)?;
                }
            }
        }
        self.tabs_ui()
    }
    fn create(&mut self, state: SessionTab, focus: bool) -> AppResult<()> {
        self.create_tab(state, focus, false, false)
    }
    fn create_tab(
        &mut self,
        state: SessionTab,
        focus: bool,
        private: bool,
        popup: bool,
    ) -> AppResult<()> {
        if private && !self.private_available {
            return self.status("Изолированное приватное хранилище недоступно.");
        }
        if self.tabs.len() >= crate::storage::MAX_OPEN_TABS {
            return self.status("Достигнут предел вкладок");
        }
        let id = self.next;
        self.next = self.next.checked_add(1).ok_or("Too many tab identifiers")?;
        let mut t = Tab::new(id, state);
        t.private = private;
        if popup {
            t.history_skip_load = false;
        }
        self.tabs.push(t);
        if let Err(e) = self.select(id, focus) {
            if self.active != id {
                self.tabs.pop();
                if private {
                    self.private_available = false;
                    self.tabs_ui()?;
                    return self.status(
                        "Изолированное приватное хранилище недоступно; вкладка не открыта.",
                    );
                }
            }
            return Err(e);
        }
        if private { Ok(()) } else { self.save() }
    }
    fn select(&mut self, id: u64, focus_address: bool) -> AppResult<()> {
        if self.idx(id).is_none() {
            return Ok(());
        }
        self.load(id)?;
        if self.active != id {
            self.ai_invalidate("Вкладка изменилась. Сформируйте предпросмотр заново.");
            let old = self.current();
            let pending = &mut self.tabs[old];
            pending.inactive_since = Instant::now();
            self.active = id;
            let i = self.current();
            if self.tabs[i].private {
                if self.ai.open {
                    self.ai_close()?;
                }
                if self.library.visible.is_some() {
                    self.library_hide()?;
                }
                #[cfg(target_os = "macos")]
                {
                    self.estimate = None;
                }
            } else {
                self.active_normal = id;
                self.dirty = true;
            }
            // A late offload callback must not unload a reselected view.
            self.tabs[i].pending = None;
            self.find_revision = self.find_revision.wrapping_add(1);
            self.shell_js("window.rustleUi?.closeFind(); window.rustleUi?.matches('')")?;
            self.resize()?;
        }
        self.page()?;
        self.tabs_ui()?;
        self.status(if self.tabs[self.current()].busy {
            "Загрузка…"
        } else {
            ""
        })?;
        if focus_address {
            self.native(Action::FocusAddress)?;
        } else {
            self.focus_content()?;
        }
        self.library_rows()?;
        if self.in_private() {
            Ok(())
        } else {
            self.save()
        }
    }
    fn close(&mut self, id: u64) -> AppResult<()> {
        let Some(i) = self.idx(id) else {
            return Ok(());
        };
        if id == self.active {
            if self.tabs.len() == 1 {
                if let Some(t) = self.tabs.get_mut(i) {
                    t.inactive_since = Instant::now();
                }
                self.create(SessionTab::default(), true)?;
            } else {
                let j = if i + 1 < self.tabs.len() {
                    i + 1
                } else {
                    i - 1
                };
                self.select(self.tabs[j].id, false)?;
            }
        }
        let old = self.tabs.remove(i);
        if old.private {
            // Dropping this owner destroys the whole isolated website-data store.
            drop(old);
            return self.tabs_ui();
        }
        self.downloads.borrow_mut().view_closed(old.key());
        self.closed.push(old.state);
        if self.closed.len() > crate::storage::MAX_CLOSED_TABS {
            self.closed.remove(0);
        }
        self.dirty = true;
        self.tabs_ui()?;
        self.save()
    }
    fn reopen(&mut self) -> AppResult<()> {
        if self.in_private() {
            return self.status("В приватном режиме закрытые вкладки не восстанавливаются.");
        }
        if self.tabs.len() >= crate::storage::MAX_OPEN_TABS {
            return self.status("Достигнут предел вкладок");
        }
        if let Some(mut state) = self.closed.pop() {
            if !state.url.as_deref().is_some_and(backend::is_network) {
                state = SessionTab::default();
            }
            self.create(state, false)?;
        }
        Ok(())
    }
    fn set_placement(&mut self, value: &str) -> AppResult<()> {
        if let Ok(p) = value.parse::<TabPlacement>() {
            self.config.placement = p;
            if self.store.is_some() {
                self.config.save(&self.dir)?;
            }
            self.resize()?;
            self.tabs_ui()?;
        }
        Ok(())
    }
    fn focus_content(&self) -> AppResult<()> {
        if self.accept_focus {
            self.content().focus()?;
        }
        Ok(())
    }
    pub fn native(&mut self, a: Action) -> AppResult<()> {
        match a {
            Action::FocusAddress | Action::Find => {
                if !self.accept_focus {
                    return Ok(());
                }
                self.shell.focus()?;
                self.shell_js(if a == Action::Find {
                    "window.rustleUi?.focus('find')"
                } else {
                    "window.rustleUi?.focus('address')"
                })?;
            }
            Action::Back => {
                if self.content().can_go_back()? {
                    self.ai_navigation();
                    let i = self.current();
                    self.tabs[i].history_skip_load = false;
                    self.content().go_back()?;
                }
                self.focus_content()?;
            }
            Action::Forward => {
                if self.content().can_go_forward()? {
                    self.ai_navigation();
                    let i = self.current();
                    self.tabs[i].history_skip_load = false;
                    self.content().go_forward()?;
                }
                self.focus_content()?;
            }
            Action::Reload => {
                self.ai_navigation();
                let i = self.current();
                self.tabs[i].history_skip_load = true;
                self.tabs[i].history_pending = None;
                let current = self.content().url()?;
                if current.starts_with("file:")
                    && let Ok(u) = Url::parse(&current)
                {
                    self.tabs[self.current()].files.borrow_mut().grant(&u);
                }
                self.content().reload()?;
            }
            #[cfg(debug_assertions)]
            Action::DevTools => {
                if self.in_private() {
                    return self.status("Инструменты разработчика отключены в приватной вкладке.");
                }
                self.content().open_devtools();
            }
            Action::Downloads => {
                if self.in_private() {
                    return self.status("Загрузки отключены в приватной вкладке.");
                }
                // A native popup can spin a nested event loop. Don't keep a
                // RefCell borrow alive across it; the rows are an owned snapshot.
                let rows = self.downloads.borrow().rows();
                self.menu
                    .show_downloads(&self.window, &rows, self.layout().shell)?;
            }
            Action::NewTab => {
                self.create_tab(SessionTab::default(), true, self.in_private(), false)?
            }
            Action::NewPrivateTab => self.create_tab(SessionTab::default(), true, true, false)?,
            Action::CloseTab => self.close(self.active)?,
            Action::ReopenTab => self.reopen()?,
        }
        Ok(())
    }
    pub fn navigate(&mut self, text: &str) -> AppResult<()> {
        let u = match parse_address(text) {
            Ok(u) => u,
            Err(e) => return self.status(&e.to_string()),
        };
        self.ai_navigation();
        let i = self.current();
        self.tabs[i].history_skip_load = false;
        self.tabs[i].history_pending = None;
        self.tabs[i].files.borrow_mut().grant(&u);
        self.content().load_url(u.as_str())?;
        self.focus_content()?;
        self.status("Загрузка…")
    }
    pub fn find(&mut self, query: &str, direction: i8) -> AppResult<()> {
        if query.len() > 1024 {
            return self.status("Слишком длинный запрос");
        }
        let p = self.proxy.clone();
        self.find_revision = self.find_revision.wrapping_add(1);
        let stamp = self.find_revision;
        let key = self.tabs[self.current()].key();
        let js = format!(
            "{}({},{})",
            include_str!("../assets/find.js"),
            quoted(query),
            direction
        );
        self.content()
            .evaluate_script_with_callback(&js, move |v| {
                if v.len() > 64 {
                    return;
                }
                let count = serde_json::from_str::<String>(&v).unwrap_or_default();
                let valid = count.len() <= 16
                    && count
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b == b'/' || b == b'+');
                let _ = p.send_event(Message::FindResult(
                    key,
                    stamp,
                    if valid { count } else { String::new() },
                ));
            })?;
        Ok(())
    }
    pub fn shell_command(&mut self, body: &str) -> AppResult<()> {
        if body.len() > 16384 {
            return Ok(());
        }
        let Ok(obj) = serde_json::from_str::<Value>(body) else {
            return Ok(());
        };
        if obj["v"].as_u64() != Some(1) {
            return Ok(());
        }
        let action = obj["action"].as_str().unwrap_or("");
        if self.memory && action != "ready" {
            return Ok(());
        }
        let value = obj["value"].as_str().unwrap_or("");
        let id = obj["id"]
            .as_str()
            .filter(|s| s.len() <= 20)
            .and_then(|s| s.parse::<u64>().ok());
        match action {
            "ready" => {
                if !self.shell_ready {
                    self.shell_ready = true;
                    println!("Rustle: shell ready");
                }
                self.page()?;
                self.tabs_ui()?;
                self.shell_js("window.rustleUi?.aiState?.(false)")?;
            }
            "navigate" => self.navigate(value)?,
            "reload" => self.native(Action::Reload)?,
            "back" => self.native(Action::Back)?,
            "forward" => self.native(Action::Forward)?,
            "downloads" => self.native(Action::Downloads)?,
            "focusContent" => self.focus_content()?,
            "find" => self.find(value, 0)?,
            "next" => self.find(value, 1)?,
            "prev" => self.find(value, -1)?,
            "closeFind" => {
                self.find("", 0)?;
                self.shell_js("window.rustleUi?.closeFind()")?;
                self.focus_content()?;
            }
            "newTab" => self.native(Action::NewTab)?,
            "newPrivateTab" => self.native(Action::NewPrivateTab)?,
            "libraryList" => {
                if let Some(k) = library::Kind::parse(obj["kind"].as_str().unwrap_or_default()) {
                    self.library_show(k)?;
                }
            }
            "libraryClose" => self.library_hide()?,
            "bookmarkCurrent" => self.bookmark_current()?,
            "bookmarkRemove" => self.bookmark_remove(obj["id"].as_str().unwrap_or_default())?,
            "libraryOpen" => {
                if let Some(k) = library::Kind::parse(obj["kind"].as_str().unwrap_or_default()) {
                    self.library_open_row(k, obj["id"].as_str().unwrap_or_default())?;
                }
            }
            "bookmarkImport" => self.pick_library_file(library::Transfer::Import)?,
            "bookmarkExport" => self.pick_library_file(library::Transfer::Export)?,
            "reopenTab" => self.native(Action::ReopenTab)?,
            "selectTab" => {
                if let Some(id) = id {
                    self.select(id, false)?;
                }
            }
            "closeTab" => {
                if let Some(id) = id {
                    self.close(id)?;
                }
            }
            "placement" => self.set_placement(value)?,
            "siteSettings" => self.set_site(&obj)?,
            "aiToggle" => self.ai_toggle()?,
            "adblockSite" => self.set_adblock_site(&obj)?,
            "adblockToggle" => self.set_adblock_layer(&obj)?,
            "adblockRefresh" if !self.in_private() => {
                self.blocker.refresh();
                self.tabs_ui()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn set_adblock_site(&mut self, obj: &Value) -> AppResult<()> {
        if self.in_private() {
            return Ok(());
        }
        let i = self.current();
        self.sync_url(i)?;
        let Some(host) =
            host(self.tabs[i].url()).filter(|h| obj["host"].as_str() == Some(h.as_str()))
        else {
            return Ok(());
        };
        let Some(disabled) = obj["disabled"].as_bool() else {
            return Ok(());
        };
        let Some(store) = &self.store else {
            return Ok(());
        };
        if store.adblock_disabled(&host)? == disabled {
            return Ok(());
        }
        store.set_adblock_disabled(&host, disabled)?;
        self.blocker.set_allow(store.adblock_allowlist()?);
        self.request_blocker_reload();
        self.blocker_updated()
    }
    fn set_adblock_layer(&mut self, obj: &Value) -> AppResult<()> {
        if self.in_private() {
            return Ok(());
        }
        let Some(enabled) = obj["enabled"].as_bool() else {
            return Ok(());
        };
        let mut cfg = self.config.clone();
        let slot = match obj["layer"].as_str() {
            Some("network") => &mut cfg.adblock_network,
            Some("cosmetic") => &mut cfg.adblock_cosmetic,
            Some("scriptlets") => &mut cfg.adblock_scriptlets,
            _ => return Ok(()),
        };
        if *slot == enabled {
            return Ok(());
        }
        *slot = enabled;
        if self.store.is_some() {
            cfg.save(&self.dir)?;
        }
        self.config = cfg;
        self.request_blocker_reload();
        self.blocker_updated()
    }
    fn request_blocker_reload(&mut self) {
        let t = &self.tabs[self.current()];
        self.pending_blocker_reload =
            backend::is_network(t.url()).then(|| (t.key(), t.url().to_owned()));
    }
    fn blocker_updated(&mut self) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        {
            self.estimate = None;
        }
        for t in &mut self.tabs {
            if let Some(v) = &mut t.view {
                t.blocker_applied = allow_platform_blocker(t.private)
                    && apply_blocker(&self.blocker, &self.config, v);
            }
        }
        self.tabs_ui()?;
        if self.blocker.usable()
            && let Some((key, url)) = self.pending_blocker_reload.take()
        {
            let t = &self.tabs[self.current()];
            if t.key() == key && t.url() == url && t.blocker_applied {
                self.native(Action::Reload)?;
            }
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    fn sample_blocker(&mut self) -> AppResult<()> {
        let t = &self.tabs[self.current()];
        if t.private
            || !self.config.adblock_network
            || !self.blocker.usable()
            || !t.blocker_applied
            || t.busy
            || host(t.url()).is_none_or(|h| self.blocker.excluded(&h))
        {
            return Ok(());
        }
        let rev = self.blocker.revision();
        if self.estimate.as_ref().is_some_and(|(old, result, last)| {
            old.key == t.key()
                && old.revision == rev
                && old.url == t.url()
                && (result.is_some() || last.elapsed() < Duration::from_secs(2))
        }) {
            return Ok(());
        }
        self.estimate_serial = self.estimate_serial.wrapping_add(1);
        let token = crate::blocker::EstimateToken {
            key: t.key(),
            revision: rev,
            serial: self.estimate_serial,
            url: t.url().to_owned(),
        };
        self.estimate = Some((token.clone(), None, Instant::now()));
        let p = self.proxy.clone();
        self.content().evaluate_script_with_callback(
            crate::blocker::CANDIDATE_SCRIPT,
            move |raw| {
                // Results from remote content are display-only. Bound before allocation/parsing.
                let raw = if raw.len() <= 69_632 {
                    raw
                } else {
                    String::new()
                };
                let _ = p.send_event(Message::BlockerCandidates(token.clone(), raw));
            },
        )?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    fn accept_estimate(&self, token: &crate::blocker::EstimateToken) -> bool {
        let t = &self.tabs[self.current()];
        self.estimate
            .as_ref()
            .is_some_and(|(current, _, _)| token == current)
            && !t.private
            && t.key() == token.key
            && t.url() == token.url
            && t.blocker_applied
            && self.config.adblock_network
            && self.blocker.usable()
            && self.blocker.revision() == token.revision
    }
    #[cfg(target_os = "macos")]
    fn estimate_candidates(
        &mut self,
        token: &crate::blocker::EstimateToken,
        raw: &str,
    ) -> AppResult<()> {
        use crate::adblock_engine::Candidate;
        if !self.accept_estimate(token) {
            return Ok(());
        }
        let Ok(items) = serde_json::from_str::<Vec<(String, String)>>(raw) else {
            return Ok(());
        };
        let candidates = items
            .into_iter()
            .take(64)
            .filter(|(url, kind)| {
                url.len() <= 1024
                    && backend::is_network(url)
                    && matches!(
                        kind.as_str(),
                        "script" | "image" | "subdocument" | "stylesheet"
                    )
            })
            .map(|(url, resource_type)| Candidate { url, resource_type })
            .collect();
        let _ = self.blocker.estimate(token.clone(), candidates);
        Ok(())
    }

    fn sync_url(&mut self, i: usize) -> AppResult<bool> {
        let t = &mut self.tabs[i];
        let Some(v) = &t.view else {
            return Ok(false);
        };
        let raw = v.url()?;
        if raw == ABOUT && t.busy && t.url() != ABOUT {
            return Ok(false);
        }
        let canonical = if raw == ABOUT {
            None
        } else if backend::is_network(&raw)
            || (raw.len() <= 16384
                && raw.starts_with("file:///")
                && parse_address(&raw).is_ok_and(|u| u.scheme() == "file"))
        {
            Some(raw)
        } else {
            return Ok(false);
        };
        if t.state.url == canonical {
            return Ok(false);
        }
        t.state.url = canonical;
        t.navigation = t.navigation.wrapping_add(1);
        t.reset_document();
        t.pending_scroll = None;
        if !t.private {
            self.dirty = true;
        }
        self.refresh_site(i)?;
        Ok(true)
    }
    fn page_event(&mut self, key: ViewKey, started: bool, event_url: &str) -> AppResult<()> {
        let Some(i) = self.key_index(key) else {
            return Ok(());
        };
        self.sync_url(i)?;
        let landing = self.review_landing(key, event_url);
        if !landing && started && key.id == self.active && event_url != ABOUT {
            self.ai_navigation();
        }
        let t = &mut self.tabs[i];
        let Some(v) = &t.view else {
            return Ok(());
        };
        // A queued notification for a previous document cannot mark the new
        // address complete or overwrite scroll. An initial empty load is harmless.
        if v.url()?.as_str() != event_url || (event_url == ABOUT && t.busy && t.url() != ABOUT) {
            return Ok(());
        }
        t.busy = started;
        t.loading_since = Instant::now();
        t.pending = None;
        t.repaint = true;
        if started {
            t.history_pending = None;
        } else if event_url != ABOUT {
            let skip = std::mem::take(&mut t.history_skip_load);
            if !skip
                && !t.private
                && key.id == self.active
                && storage::canonical_record_url(event_url).is_some()
            {
                t.history_pending = Some((t.navigation, event_url.to_owned()));
            }
        }
        if key.id == self.active {
            #[cfg(target_os = "macos")]
            if started {
                self.estimate = None;
            }
            self.page()?;
            self.status(if started { "Загрузка…" } else { "" })?;
            self.library_rows()?;
        }
        if landing && !started {
            self.review_landed()?;
        }
        self.tabs_ui()
    }
    fn request_metadata(&mut self, i: usize, offload: bool) -> AppResult<()> {
        let t = &mut self.tabs[i];
        let Some(v) = &t.view else {
            return Ok(());
        };
        if t.pending.is_some() {
            return Ok(());
        }
        self.poll_stamp = self.poll_stamp.wrapping_add(1);
        let (stamp, key) = (self.poll_stamp, t.key());
        let p = self.proxy.clone();
        t.pending = Some(Pending {
            stamp,
            started: Instant::now(),
            offload,
        });
        t.repaint = false;
        v.evaluate_script_with_callback(include_str!("../assets/metadata.js"), move |data| {
            let _ = p.send_event(Message::Metadata(
                key,
                stamp,
                if data.len() <= 22000 {
                    data
                } else {
                    String::new()
                },
            ));
        })?;
        Ok(())
    }
    fn metadata(&mut self, key: ViewKey, stamp: u64, message: &str) -> AppResult<()> {
        let Some(i) = self.key_index(key) else {
            return Ok(());
        };
        let Some(p) = self.tabs[i].pending.filter(|p| p.stamp == stamp) else {
            return Ok(());
        };
        self.tabs[i].pending = None;
        let navigation_changed = self.sync_url(i)?;
        let mut update = navigation_changed;
        let mut valid_capture = false;
        if let Ok(data) = serde_json::from_str::<Value>(message) {
            let t = &mut self.tabs[i];
            if data["url"].as_str() == Some(t.url()) {
                let title = clip_title(data["title"].as_str().unwrap_or_default());
                let icon = icon_png(data["icon"].as_str().unwrap_or_default());
                if title != t.state.title || icon != t.icon {
                    if t.state.title != title && !t.private {
                        self.dirty = true;
                    }
                    t.state.title = title;
                    t.icon = icon;
                    update = true;
                }
                if let (Some(x), Some(y)) = (data["x"].as_f64(), data["y"].as_f64())
                    && let Some((x, y)) = safe_scroll(x, y)
                {
                    if t.pending_scroll.is_some()
                        && (x - t.state.scroll_x).abs() <= 3.
                        && (y - t.state.scroll_y).abs() <= 3.
                    {
                        t.pending_scroll = None;
                    } else if let Some(attempts) = t.pending_scroll
                        && data["ready"].as_bool() == Some(true)
                    {
                        if attempts >= 6 {
                            t.pending_scroll = None;
                        } else if let Some((want_x, want_y)) =
                            safe_scroll(t.state.scroll_x, t.state.scroll_y)
                            && let Some(v) = &t.view
                        {
                            t.pending_scroll = Some(attempts + 1);
                            // Apply after committed DOM readiness; the next renderer
                            // snapshot confirms this scroll actually took effect.
                            v.evaluate_script(&format!(
                                "window.scrollTo({{left:{want_x},top:{want_y},behavior:'instant'}})"
                            ))?;
                        }
                    }
                    if t.pending_scroll.is_none() {
                        valid_capture = true;
                        if (t.state.scroll_x, t.state.scroll_y) != (x, y) {
                            (t.state.scroll_x, t.state.scroll_y) = (x, y);
                            if !t.private {
                                self.dirty = true;
                            }
                        }
                    }
                }
                if let Some((epoch, url)) = t.history_pending.take()
                    && !t.private
                    && key.id == self.active
                    && t.navigation == epoch
                    && t.url() == url
                    && let Some(db) = &mut self.store
                {
                    db.record_visit(&url, &t.state.title)?;
                    update = true;
                }
            }
        }
        if p.offload {
            if valid_capture || !navigation_changed {
                self.release_if_due(i)?;
            } else if key.id != self.active {
                self.tabs[i].inactive_since = Instant::now();
            }
        }
        if update {
            if key.id == self.active {
                self.page()?;
                self.library_rows()?;
            }
            self.tabs_ui()?;
        }
        Ok(())
    }
    fn release_if_due(&mut self, i: usize) -> AppResult<()> {
        let t = &mut self.tabs[i];
        if t.id != self.active
            && t.eligible(self.config.inactivity_seconds)
            && !self.downloads.borrow().is_transfer_active(t.key())
        {
            t.release();
            self.dirty = true;
            self.tabs_ui()?;
            self.save()?;
        }
        Ok(())
    }
    pub fn tick(&mut self) -> AppResult<()> {
        self.review_tick()?;
        if self.ai.expire() {
            self.ai_event((
                "notice",
                json!({"text":"Предпросмотр устарел. Сформируйте его заново."}),
            ))?;
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].busy && self.tabs[i].loading_since.elapsed() > Duration::from_secs(30) {
                self.tabs[i].busy(false);
            }
            if let Some(p) = self.tabs[i]
                .pending
                .filter(|p| p.started.elapsed() >= CALLBACK_TIMEOUT)
            {
                self.tabs[i].pending = None;
                if p.offload {
                    self.release_if_due(i)?;
                }
            }
        }
        let current = self.current();
        if self.sync_url(current)? {
            if !self.review_landing(self.tabs[current].key(), self.tabs[current].url()) {
                self.ai_invalidate("Адрес документа изменился. Сформируйте предпросмотр заново.");
            }
            self.tabs_ui()?;
        }
        self.page()?;
        self.request_metadata(current, false)?;
        #[cfg(target_os = "macos")]
        self.sample_blocker()?;
        if let Some(i) = self.tabs.iter().position(|t| {
            t.id != self.active
                && t.pending.is_none()
                && t.eligible(self.config.inactivity_seconds)
                && !self.downloads.borrow().is_transfer_active(t.key())
        }) {
            self.sync_url(i)?;
            if self.tabs[i].eligible(self.config.inactivity_seconds) {
                self.request_metadata(i, true)?;
            }
        } else if let Some(i) = self.tabs.iter().position(|t| {
            t.id != self.active && t.view.is_some() && t.pending.is_none() && t.repaint
        }) {
            if self.sync_url(i)? {
                self.tabs_ui()?;
            }
            self.request_metadata(i, false)?;
        }
        if self.dirty && !self.in_private() && self.last_save.elapsed() >= Duration::from_secs(1) {
            self.save()?;
        }
        Ok(())
    }
    pub fn message(&mut self, m: &Message) -> AppResult<()> {
        if self.memory
            && !matches!(
                m,
                Message::Shell(_) | Message::Page(..) | Message::Title(_) | Message::Metadata(..)
            )
        {
            return Ok(());
        }
        match m {
            Message::Shell(body) => self.shell_command(body)?,
            Message::AiShell(body) => self.ai_command(body)?,
            Message::LibraryIo(serial, result) => self.library_io(*serial, result)?,
            Message::AiCaptured(id, raw) => self.ai_capture_result(*id, raw)?,
            Message::AiValidate(id, raw) => self.ai_validate_result(*id, raw)?,
            Message::AgentReply(key, phase, result) => self.review_reply(*key, *phase, result)?,
            Message::AiWorker(id, event) => {
                let parsed = self.review_completion(*id, event);
                if let Some(ui) = self.ai.event(*id, event) {
                    self.ai_event(ui)?;
                }
                self.review_finished(*id, event, parsed)?;
            }
            Message::BlockerWorker(event) => {
                if self.blocker.worker(event, &self.proxy) {
                    self.blocker_updated()?;
                }
            }
            #[cfg(target_os = "macos")]
            Message::BlockerNative(seq, result) => {
                if self.blocker.native_result(*seq, result) {
                    self.blocker_updated()?;
                }
            }
            #[cfg(target_os = "macos")]
            Message::BlockerCandidates(token, data) => self.estimate_candidates(token, data)?,
            #[cfg(target_os = "macos")]
            Message::BlockerEstimate(token, count) => {
                if self.accept_estimate(token) {
                    if let Some((_, slot, _)) = &mut self.estimate {
                        *slot = Some(*count);
                    }
                    self.tabs_ui()?;
                }
            }
            Message::Native(a) => self.native(*a)?,
            #[cfg(target_os = "windows")]
            Message::NativeFrom(k, a) if k.id == self.active && self.key_index(*k).is_some() => {
                self.native(*a)?
            }
            Message::Popup(k, u)
                if k.id == self.active
                    && self.key_index(*k).is_some()
                    && backend::is_network(u) =>
            {
                self.create_tab(
                    SessionTab {
                        url: Some(u.clone()),
                        ..SessionTab::default()
                    },
                    false,
                    self.in_private(),
                    true,
                )?;
            }
            Message::Page(k, started, url) => self.page_event(*k, *started, url)?,
            Message::Title(k) => {
                if let Some(i) = self.key_index(*k) {
                    self.tabs[i].repaint = true;
                }
            }
            Message::DownloadChanged(k) if k.id == self.active && self.key_index(*k).is_some() => {
                self.status(&format!(
                    "Загрузки: {} готово",
                    self.downloads.borrow().done()
                ))?;
            }
            Message::FindResult(k, n, s)
                if k.id == self.active
                    && self.key_index(*k).is_some()
                    && *n == self.find_revision =>
            {
                self.shell_js(&format!("window.rustleUi?.matches({})", quoted(s)))?;
            }
            Message::Metadata(k, n, data) => self.metadata(*k, *n, data)?,
            _ => {}
        }
        Ok(())
    }
}

fn allow_platform_blocker(private: bool) -> bool {
    !private || cfg!(target_os = "macos")
}

fn apply_blocker(blocker: &Blocker, cfg: &Config, view: &mut WryView) -> bool {
    match blocker.apply(view, cfg) {
        Ok(ready) => ready,
        Err(e) => {
            eprintln!("Rustle adblock view: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trusted_display_icon_format_is_bounded() {
        for invalid in [
            "https://example.org/x",
            "data:image/svg+xml;base64,AAAA",
            "data:image/png;base64,AAAA",
            &format!("data:image/png;base64,{}", "a".repeat(9000)),
        ] {
            assert!(icon_png(invalid).is_none());
        }
        assert_eq!(
            host("http://LOCALHOST:5432/demo").as_deref(),
            Some("localhost")
        );
        assert_eq!(host("file:///tmp/demo.html"), None);
    }
}
