//! App-owned tab lifecycle. Web content cannot issue any of these commands.
use crate::{
    AppResult, Message,
    backend::{self, WryEngine, WryView},
    downloads::{Downloads, project_root},
    native_ui::{Action, NativeUi},
    storage::{BrowserStore, Config, Session, SessionTab, SitePrefs},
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

#[path = "tab_replay.rs"]
pub(crate) mod replay;

pub struct App {
    menu: NativeUi,
    pub shell: WryView,
    tabs: Vec<Tab>,
    pub window: Window,
    pub downloads: Rc<RefCell<Downloads>>,
    active: u64,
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
fn local_dir() -> AppResult<PathBuf> {
    let key = std::env::var("RUSTLE_STATE_KEY").unwrap_or_else(|_| "default".into());
    if key.is_empty()
        || key.len() > 32
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("RUSTLE_STATE_KEY requires 1–32 ASCII letters, digits, _ or -".into());
    }
    Ok(project_root().join(".stage3-local").join("state").join(key))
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
        testing: bool,
        test_placement: TabPlacement,
        replay: Option<&replay::Replay>,
    ) -> AppResult<Self> {
        let dir = local_dir()?;
        let (store, config, saved) = if testing {
            (
                None,
                Config {
                    placement: test_placement,
                    inactivity_seconds: 0,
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
        let downloads = Rc::new(RefCell::new(Downloads::new()));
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
        }
        .create_view(Surface::Shell, l.shell)?;
        let mut tabs: Vec<_> = saved
            .tabs
            .into_iter()
            .enumerate()
            .map(|(i, t)| Tab::new(i as u64 + 1, t))
            .collect();
        if tabs.is_empty() {
            tabs.push(Tab::new(1, SessionTab::default()));
        }
        let active = tabs.get(saved.active.unwrap_or(0)).unwrap_or(&tabs[0]).id;
        let next = tabs.len() as u64 + 1;
        let mut app = Self {
            menu,
            shell,
            tabs,
            window,
            downloads,
            active,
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
            accept_focus: replay.is_none(),
        };
        app.load(active)?;
        app.resize()?;
        Ok(app)
    }
    pub fn layout(&self) -> TabLayout {
        let s = self
            .window
            .inner_size()
            .to_logical::<f64>(self.window.scale_factor());
        TabLayout::new(s.width, s.height, self.config.placement)
    }
    pub fn resize(&self) -> AppResult<()> {
        let l = self.layout();
        if l.shell.has_area() {
            self.shell.set_bounds(l.shell)?;
        }
        self.shell.set_visible(l.shell.has_area())?;
        for t in &self.tabs {
            if let Some(v) = &t.view {
                let shown = t.id == self.active && l.content.has_area();
                if shown {
                    v.set_bounds(l.content)?;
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
    pub fn content(&self) -> &WryView {
        self.tabs[self.current()]
            .view
            .as_ref()
            .expect("active view exists")
    }
    pub fn save(&mut self) -> AppResult<()> {
        if self.dirty && self.store.is_some() {
            let session = Session {
                tabs: self.tabs.iter().map(|t| t.state.clone()).collect(),
                active: Some(self.current()),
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
        self.window
            .set_title(&format!("{} · Rustle", snapshot.title));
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
        let site=current.prefs_host.as_ref().map(|domain|json!({"host":domain,"zoom":f64::from(current.prefs.zoom_percent)/100.,"keepLoaded":current.prefs.keep_loaded}));
        let entries = self
            .tabs
            .iter()
            .map(|t| {
                let mut entry =
                    json!({"id":t.id.to_string(),"title":t.title(),"unloaded":t.view.is_none()});
                if let Some(icon) = &t.icon {
                    entry["icon"] = json!(icon);
                }
                entry
            })
            .collect::<Vec<_>>();
        let msg = json!({"v":1,"activeId":self.active.to_string(),"placement":self.config.placement.as_str(),
                       "canReopen":!self.closed.is_empty(),"tabs":entries,"site":site});
        self.shell_js(&format!("window.rustleUi?.tabs({msg})"))
    }
    fn load(&mut self, id: u64) -> AppResult<()> {
        let i = self.idx(id).ok_or("Unknown tab")?;
        if self.tabs[i].view.is_some() {
            return Ok(());
        }
        let bounds = self.layout().content;
        let t = &mut self.tabs[i];
        t.generation = t
            .generation
            .checked_add(1)
            .ok_or("Too many renderer generations")?;
        t.files = Default::default();
        let url = if backend::is_network(t.url()) {
            t.url()
        } else {
            ABOUT
        };
        let view = WryEngine {
            parent: &self.window,
            proxy: self.proxy.clone(),
            files: t.files.clone(),
            downloads: self.downloads.clone(),
            initial: Some((t.key(), url)),
        }
        .create_view(Surface::Content, bounds)?;
        let starting_network = url != ABOUT;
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
        let h = host(t.url());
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
        if self.tabs.len() >= crate::storage::MAX_OPEN_TABS {
            return self.status("Достигнут предел вкладок");
        }
        let id = self.next;
        self.next = self.next.checked_add(1).ok_or("Too many tab identifiers")?;
        self.tabs.push(Tab::new(id, state));
        if let Err(e) = self.select(id, focus) {
            if self.active != id {
                self.tabs.pop();
            }
            return Err(e);
        }
        self.save()
    }
    fn select(&mut self, id: u64, focus_address: bool) -> AppResult<()> {
        if self.idx(id).is_none() {
            return Ok(());
        }
        self.load(id)?;
        if self.active != id {
            let old = self.current();
            let pending = &mut self.tabs[old];
            pending.inactive_since = Instant::now();
            self.active = id;
            let i = self.current();
            // A late offload callback must not unload a reselected view.
            self.tabs[i].pending = None;
            self.find_revision = self.find_revision.wrapping_add(1);
            self.shell_js("window.rustleUi?.closeFind(); window.rustleUi?.matches('')")?;
            self.dirty = true;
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
        self.save()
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
                    self.content().go_back()?;
                }
                self.focus_content()?;
            }
            Action::Forward => {
                if self.content().can_go_forward()? {
                    self.content().go_forward()?;
                }
                self.focus_content()?;
            }
            Action::Reload => {
                let current = self.content().url()?;
                if current.starts_with("file:")
                    && let Ok(u) = Url::parse(&current)
                {
                    self.tabs[self.current()].files.borrow_mut().grant(&u);
                }
                self.content().reload()?;
            }
            Action::DevTools => self.content().open_devtools(),
            Action::Downloads => {
                // A native popup can spin a nested event loop. Don't keep a
                // RefCell borrow alive across it; the rows are an owned snapshot.
                let rows = self.downloads.borrow().rows();
                self.menu
                    .show_downloads(&self.window, &rows, self.layout().shell)?;
            }
            Action::NewTab => self.create(SessionTab::default(), true)?,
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
        self.tabs[self.current()].files.borrow_mut().grant(&u);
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
            _ => {}
        }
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
        t.reset_document();
        t.pending_scroll = None;
        self.dirty = true;
        self.refresh_site(i)?;
        Ok(true)
    }
    fn page_event(&mut self, key: ViewKey, started: bool, event_url: &str) -> AppResult<()> {
        let Some(i) = self.key_index(key) else {
            return Ok(());
        };
        self.sync_url(i)?;
        let t = &mut self.tabs[i];
        let Some(v) = &t.view else {
            return Ok(());
        };
        // A queued notification for a previous document cannot mark the new
        // address complete or overwrite scroll. An initial empty load is harmless.
        if v.url()?.as_str() != event_url {
            return Ok(());
        }
        t.busy = started;
        t.loading_since = Instant::now();
        t.pending = None;
        t.repaint = true;
        if key.id == self.active {
            self.page()?;
            self.status(if started { "Загрузка…" } else { "" })?;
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
                    if t.state.title != title {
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
                            self.dirty = true;
                        }
                    }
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
            self.tabs_ui()?;
        }
        self.page()?;
        self.request_metadata(current, false)?;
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
        if self.dirty && self.last_save.elapsed() >= Duration::from_secs(1) {
            self.save()?;
        }
        Ok(())
    }
    pub fn message(&mut self, m: &Message) -> AppResult<()> {
        match m {
            Message::Shell(body) => self.shell_command(body)?,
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
                self.create(
                    SessionTab {
                        url: Some(u.clone()),
                        ..SessionTab::default()
                    },
                    false,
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
