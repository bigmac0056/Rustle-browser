//! App-owned tab lifecycle. Web content cannot issue any of these commands.
use crate::WindowProxy;
use crate::{
    AppResult, Message,
    adblock_engine::Source,
    ai_session::{AiSession, Ask, Scope, UiEvent},
    backend::{self, WryEngine, WryView},
    blocker::Blocker,
    browser_profile::{Catalog, ProfileId, ProfileRequest},
    downloads::Downloads,
    native_ui::{Action, NativeUi, palette_window_active},
    site_permissions::{self, CaptureKind, StopRequest, Target as PermissionTarget},
    storage::{
        self, BrowserStore, Config, NormalGroups, Session, SessionTab, SitePrefs, Skin,
        WindowSpaces,
    },
    tabs::{
        ABOUT, CALLBACK_TIMEOUT, Pending, Tab, TabMove, ViewKey, clip_title,
        groups::{GroupCommand, Groups, end_of_group},
        palette_selection, safe_scroll,
    },
    view::NavigationView,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustle_core::{
    BrowserEngine, SearchEngine, Surface, TabLayout, TabPlacement, TabView, parse_address,
    parse_address_with_engine,
};
use serde_json::{Value, json};
use std::{
    cell::{OnceCell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use tao::window::Window;
use url::Url;

#[path = "adblock_replay.rs"]
pub(crate) mod ad_replay;
#[path = "ai_compare.rs"]
pub(crate) mod ai_compare;
#[path = "ai_smoke.rs"]
pub(crate) mod ai_smoke;
#[path = "ai_view.rs"]
mod ai_view;
#[path = "app_split.rs"]
mod app_split;
#[path = "library.rs"]
pub(crate) mod library;
#[path = "library_smoke.rs"]
pub(crate) mod library_smoke;
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[path = "panel_ui.rs"]
mod panel_ui;
#[path = "tab_replay.rs"]
pub(crate) mod replay;
#[path = "reviewed.rs"]
pub(crate) mod reviewed;
#[path = "reviewed_smoke.rs"]
pub(crate) mod reviewed_smoke;
#[cfg(target_os = "macos")]
#[path = "site_prompts.rs"]
mod site_prompts;
#[path = "spaces.rs"]
mod spaces;
#[path = "suggest.rs"]
mod suggest;
#[cfg(target_os = "macos")]
#[path = "tab_preview.rs"]
mod tab_preview;
#[path = "tools.rs"]
mod tools;
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
#[path = "windows_split.rs"]
mod windows_split;

#[derive(Default)]
pub(crate) struct ProfileRuntime {
    id: ProfileId,
    blocker: OnceCell<Rc<RefCell<Blocker>>>,
    #[cfg(target_os = "macos")]
    normal_webstore: OnceCell<backend::NormalWebStore>,
    changed: std::cell::Cell<[u64; 6]>,
}

#[derive(Clone, Copy)]
enum ProfileChange {
    Config = 0,
    Site = 1,
    Blocker = 2,
    Ai = 3,
    Wallpaper = 4,
    Bookmarks = 5,
}

impl ProfileRuntime {
    #[cfg(target_os = "macos")]
    pub(crate) fn release_webstore(&mut self) {
        self.normal_webstore.take();
    }

    pub(crate) fn new(id: ProfileId) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }
    pub(crate) fn blocker_message(&self, message: &Message, proxy: &WindowProxy) -> bool {
        let Some(blocker) = self.blocker.get() else {
            return false;
        };
        let mut blocker = blocker.borrow_mut();
        match message {
            Message::BlockerWorker(event) => blocker.worker(event, proxy),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Message::BlockerNative(serial, result) => blocker.native_result(*serial, result),
            _ => false,
        }
    }

    fn updated(&self, kind: ProfileChange) -> u64 {
        let mut changed = self.changed.get();
        let i = kind as usize;
        changed[i] = changed[i].wrapping_add(1);
        self.changed.set(changed);
        changed[i]
    }
}

pub struct Launch<'a> {
    pub ephemeral: bool,
    pub profile: Rc<ProfileRuntime>,
    pub browser_profile: ProfileId,
    pub profile_dir: Option<PathBuf>,
    pub catalog: Option<Rc<RefCell<Catalog>>>,
    pub profile_proxy: WindowProxy,
    pub session_id: i64,
    pub fresh: bool,
    pub placement: TabPlacement,
    pub replay: Option<&'a replay::Replay>,
    pub ad_fixture: Option<Url>,
    pub ai_mock: Option<&'a str>,
    pub library_fixture: Option<&'a Url>,
    pub avoid_focus: bool,
    pub release_state: Option<PathBuf>,
    pub memory: Option<&'a crate::memory_benchmark::Workload>,
}

const PRISTINE_START: &str =
    "location.href==='about:blank' && window.rustleStartPage?.pristine?.()===true";

#[derive(Clone, Copy)]
struct StartCheck {
    source: ViewKey,
    target: u64,
    focus: bool,
    since: Instant,
}

#[derive(Clone, Copy)]
struct PaletteFocus {
    serial: u64,
    key: ViewKey,
    started: Instant,
}

#[derive(Clone, Copy)]
struct OpeningStart {
    target: ViewKey,
    backdrop: Option<ViewKey>,
    since: Instant,
}

impl OpeningStart {
    fn expired(self) -> bool {
        // A hidden or occluded window may suspend animation callbacks.
        let limit = if cfg!(target_os = "macos") || self.backdrop.is_some() {
            Duration::from_millis(250)
        } else {
            CALLBACK_TIMEOUT
        };
        self.since.elapsed() >= limit
    }
}

// Tao adds the vertical inset to the button height for the titlebar container.
#[cfg(target_os = "macos")]
pub const MAC_BUTTONS: tao::dpi::LogicalPosition<f64> = tao::dpi::LogicalPosition::new(13., 23.5);

#[cfg(target_os = "macos")]
fn set_tab_titlebar(window: &Window, integrated: bool) {
    use tao::platform::macos::WindowExtMacOS;
    // With any other placement the top left may belong to an untrusted site.
    // Restore the system bar outside the WebViews before recomputing TabLayout.
    window.set_traffic_light_inset(if integrated {
        MAC_BUTTONS
    } else {
        tao::dpi::LogicalPosition::new(9., 18.)
    });

    window.set_fullsize_content_view(integrated);
}

#[cfg(target_os = "macos")]
fn frame_color(window: &Window, config: &Config) {
    let theme = palette(config);
    let color = if config.start_page.eva {
        (17, 14, 15, 255)
    } else if config.start_page.skin.neon() {
        if config.start_page.skin == Skin::Night {
            (8, 14, 27, 255)
        } else {
            (14, 15, 15, 255)
        }
    } else if config.start_page.skin == Skin::Tokyo {
        (248, 248, 250, 255)
    } else if theme == "dark" || (theme != "light" && window.theme() == tao::window::Theme::Dark) {
        (24, 28, 30, 255)
    } else {
        (241, 244, 244, 255)
    };
    window.set_background_color(Some(color));
}

pub struct App {
    updates_enabled: bool,
    last_update: Option<String>,
    #[cfg(target_os = "windows")]
    caption: (bool, bool),
    #[cfg(target_os = "macos")]
    fullscreen: bool,
    #[cfg(target_os = "macos")]
    drag_origin: Option<tao::dpi::LogicalPosition<f64>>,
    pub exit_requested: bool,
    pub new_window_requested: bool,
    pub(crate) browser_profile: ProfileId,
    pub(crate) profile_request: Option<ProfileRequest>,
    catalog: Option<Rc<RefCell<Catalog>>>,
    session_id: i64,
    profile: Rc<ProfileRuntime>,
    profile_revision: [u64; 6],
    permissions_open: bool,
    appearance: bool,
    menu: NativeUi,
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    panel: panel_ui::State,
    ai_view: Option<WryView>,
    suggestions: suggest::State,
    #[cfg(target_os = "macos")]
    preview: tab_preview::Preview,
    #[cfg(target_os = "macos")]
    prompts: site_prompts::Prompts,
    #[cfg(target_os = "macos")]
    finder_file: Option<(u64, Url)>,
    compare: ai_compare::State,
    ai: AiSession,
    review: Option<reviewed::Review>,
    review_available: Option<bool>,
    pub shell: WryView,
    tabs: Vec<Tab>,
    spaces: spaces::Spaces,
    groups: Groups,
    #[cfg(target_os = "linux")]
    gtk_host: backend::GtkHost,
    pub window: Window,
    pub downloads: Rc<RefCell<Downloads>>,
    active: u64,
    active_normal: u64,
    private_available: bool,
    library: library::Library,
    next: u64,
    closed: Vec<SessionTab>,
    proxy: WindowProxy,
    find_revision: u64,
    palette_serial: u64,
    palette_focus: Option<PaletteFocus>,
    permission_authority: RefCell<site_permissions::Authority>,
    refresh_queued: std::cell::Cell<bool>,
    published_permissions: RefCell<Option<site_permissions::Snapshot>>,
    split: RefCell<Option<crate::split_view::Pair>>,
    split_published: RefCell<Option<crate::split_view::LayoutState>>,
    poll_stamp: u64,
    #[cfg(target_os = "macos")]
    budget: crate::memory_saver::Budget,
    #[cfg(target_os = "macos")]
    browser_prompt: crate::default_browser::Prompt,
    pub shell_ready: bool,
    last_page: Option<PageUi>,
    store: Option<BrowserStore>,
    config: Config,
    start_html: OnceCell<String>,
    start_check: Option<StartCheck>,
    opening_start: Option<OpeningStart>,
    #[cfg(target_os = "macos")]
    closing: Option<(Instant, ViewKey, ViewKey)>,
    wallpaper_job: Option<(ViewKey, &'static str, Skin)>,
    has_wallpaper: bool,
    dir: PathBuf,
    dirty: bool,
    last_save: Instant,
    accept_focus: bool,
    memory: bool,
    blocker: Rc<RefCell<Blocker>>,
    sponsor: crate::sponsor::Service,
    pending_blocker_reload: Option<(ViewKey, String)>,
    #[cfg(target_os = "macos")]
    estimate: Option<(crate::blocker::EstimateToken, Option<usize>, Instant)>,
    #[cfg(target_os = "macos")]
    rule_matches: Vec<(String, String)>,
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowWire {
    v: u8,
    action: WindowAction,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum WindowAction {
    #[serde(rename = "newWindow")]
    New,
    #[serde(rename = "dragWindow")]
    Drag,
    #[serde(rename = "zoomWindow")]
    Zoom,
    #[serde(rename = "minimizeWindow")]
    Minimize,
    #[serde(rename = "closeWindow")]
    Close,
}

fn new_window_request(body: &str) -> bool {
    matches!(
        serde_json::from_str(body),
        Ok(WindowWire {
            v: 1,
            action: WindowAction::New
        })
    )
}

// A Windows close request (Alt+F4 or the title-bar button) on the final
// window is also the normal way to quit. Ctrl+W explicitly closes a tab.
pub(crate) fn session_on_close(
    last_window: bool,
    last_tab: bool,
    restore_on_window_close: bool,
    snapshot: impl FnOnce() -> WindowSpaces,
) -> Option<WindowSpaces> {
    if !last_window || !(last_tab || restore_on_window_close) {
        return None;
    }
    let mut spaces = snapshot();
    if last_tab {
        let session = &mut spaces
            .rows
            .iter_mut()
            .find(|s| s.id == spaces.active_id)
            .expect("active space")
            .session;
        // The snapshot already excludes private tabs, including a sole one.
        if let Some(tab) = session.tabs.pop() {
            spaces::push_closed(&mut session.closed, tab);
            session.active = None;
        }
    }
    Some(spaces)
}

fn palette_host(t: &Tab, active_private: bool) -> Option<String> {
    let raw = t.url();
    if t.private != active_private || raw.len() > 16384 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let domain = url.host_str()?.trim_end_matches('.');
    // URL's canonical host (IDNs remain ASCII), never title, credentials,
    // port, pathname, parameters or fragment. Fail closed on strange hosts.
    let safe = if let Some(ip) = domain.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        ip.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        domain.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_')
        })
    };
    (!domain.is_empty() && domain.len() <= 253 && safe).then(|| domain.to_owned())
}

fn palette(config: &Config) -> &str {
    config
        .toolbar
        .as_ref()
        .and_then(|v| v["theme"].as_str())
        .unwrap_or("system")
}

fn start_settings(config: &Config) -> Value {
    let mut settings = config.start_page.to_json();
    if config.start_page.skin == Skin::Porcelain {
        settings["theme"] = json!(palette(config));
    }
    settings
}

fn start_html<'a>(
    cache: &'a OnceCell<String>,
    config: &Config,
    dir: &std::path::Path,
    private: bool,
) -> &'a str {
    let wallpaper = config.start_page.wallpaper();
    if private {
        static PRIVATE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return PRIVATE.get_or_init(|| {
            backend::new_tab_html("minimal", None).replace(
                "<body data-surface=\"content\"",
                "<body data-surface=\"content\" data-private=\"true\"",
            )
        });
    }
    cache.get_or_init(|| {
        let bytes = if wallpaper == "custom" {
            crate::wallpaper::saved(dir, config.start_page.skin)
        } else {
            None
        };
        // A quoted HTML attribute is data, never executable source. Escape
        // ampersands first so literal entities in tile titles survive parsing.
        let settings = start_settings(config)
            .to_string()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('\'', "&#39;");
        let mut html = backend::new_tab_html(wallpaper, bytes.as_deref());
        if config.start_page.skin == Skin::Porcelain {
            // The media conditions change in place, keeping the draft and focus.
            let daylight = include_str!("../assets/day-start.css");
            let mut styles = format!(r#"<style id="day-palette" media="(prefers-color-scheme: light)">{daylight}</style>"#);
            if wallpaper == "porcelain" {
                let peak = STANDARD.encode(include_bytes!("../assets/mountains.jpg"));
                styles.push_str(&format!(r#"<style id="night-peak" media="(prefers-color-scheme: dark)">#wallpaper {{ background-image:url(data:image/jpeg;base64,{peak}); }}</style>"#));
            }
            html.insert_str(html.find("</head>").expect("start head"), &styles);
        } else if config.start_page.skin != Skin::Classic {
            let css = if config.start_page.skin.neon() {
                include_str!("../assets/neon-start.css")
            } else {
                include_str!("../assets/day-start.css")
            };
            html.insert_str(html.find("</style>").expect("start style"), css);
        }
        html.replacen(
            "<body data-surface=\"content\"",
            &format!("<body data-surface=\"content\" data-start='{settings}'"),
            1,
        )
    })
}

fn tab_symbol(domain: Option<&str>) -> String {
    let Some(domain) = domain else {
        return "rustle".into();
    };
    let host = domain.strip_prefix("www.").unwrap_or(domain);
    match host {
        "google.com" | "google.kz" | "google.ru" => "google".into(),
        "youtube.com" => "video".into(),
        "github.com" => "code".into(),
        "duckduckgo.com" => "duck".into(),
        "rust-lang.org" => "rust".into(),
        "wikipedia.org" | "ru.wikipedia.org" | "en.wikipedia.org" => "wiki".into(),
        _ => host
            .chars()
            .next()
            .filter(char::is_ascii_alphanumeric)
            .map_or_else(|| "•".into(), |c| c.to_ascii_uppercase().to_string()),
    }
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
fn history_route(old: &str, new: &str) -> bool {
    let (Ok(a), Ok(b)) = (Url::parse(old), Url::parse(new)) else {
        return false;
    };
    backend::is_network(old)
        && storage::canonical_record_url(new).is_some()
        && a.origin() == b.origin()
        && (a.path() != b.path() || a.query() != b.query())
}
#[test]
fn same_document_history() {
    let root = "https://example.org/repo";
    assert!(history_route(root, "https://example.org/repo/issues"));
    assert!(history_route(root, "https://example.org/repo?q=x"));
    assert!(!history_route(root, "https://example.org/repo#top"));
    assert!(!history_route(
        root,
        "https://other.example.org/repo/issues"
    ));
}

impl App {
    pub fn new(window: Window, proxy: WindowProxy, opts: Launch<'_>) -> AppResult<Self> {
        #[cfg(target_os = "macos")]
        {
            // Drain temporary Cocoa references from startup before the event loop.
            // The returned App still owns its window and web views.
            objc2::rc::autoreleasepool(|_| Self::new_unscoped(window, proxy, opts))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::new_unscoped(window, proxy, opts)
        }
    }

    fn new_unscoped(window: Window, proxy: WindowProxy, opts: Launch<'_>) -> AppResult<Self> {
        let Launch {
            ephemeral: testing,
            profile,
            browser_profile,
            profile_dir,
            catalog,
            profile_proxy,
            session_id,
            fresh,
            placement: test_placement,
            replay,
            ad_fixture,
            ai_mock,
            library_fixture,
            avoid_focus,
            release_state,
            memory,
        } = opts;
        if profile.id != browser_profile
            || proxy.profile_id() != browser_profile
            || profile_proxy.profile_id() != browser_profile
        {
            return Err("Несогласованная область профиля окна.".into());
        }
        let release_test = release_state.is_some();
        let dir = match (release_state, memory, profile_dir) {
            (Some(dir), _, _) if !browser_profile.named() => dir,
            (None, Some(benchmark), _) if !browser_profile.named() => benchmark.dir.clone(),
            (None, None, Some(dir)) => dir,
            (None, None, None) if !browser_profile.named() => crate::paths::state_dir()?,
            _ => return Err("Нет подтверждённого каталога профиля.".into()),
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
                WindowSpaces::default(),
            )
        } else {
            let store = BrowserStore::open(&dir)?;
            let mut config = Config::load(&dir);
            let saved = if fresh {
                WindowSpaces::default()
            } else {
                if let Some(placement) = store.window_placement(session_id)? {
                    config.placement = placement;
                }
                store.load_window_spaces(session_id)?
            };
            (Some(store), config, saved)
        };
        if let Some(r) = replay {
            r.check(
                &saved
                    .rows
                    .iter()
                    .find(|s| s.id == saved.active_id)
                    .expect("loaded active space")
                    .session,
            )?;
        }
        if let Some(source) = ad_fixture.as_ref().or(library_fixture) {
            for raw in saved
                .rows
                .iter()
                .flat_map(|space| space.session.tabs.iter().chain(space.session.closed.iter()))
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
        if browser_profile.named() && (!normal || !backend::supports_named_profiles()) {
            return Err("Именованные профили недоступны в этом режиме.".into());
        }
        #[cfg(target_os = "macos")]
        if normal && profile.normal_webstore.get().is_none() {
            let site_store = match browser_profile {
                ProfileId::Default => backend::NormalWebStore::for_default_profile(&dir)?,
                ProfileId::Named(bytes) => backend::NormalWebStore::named(bytes)?,
            };
            #[cfg(feature = "macos-bitwarden")]
            site_store.prepare_extensions(&dir);
            let _ = profile.normal_webstore.set(site_store);
        }
        let allow = store
            .as_ref()
            .map(BrowserStore::adblock_allowlist)
            .transpose()?
            .unwrap_or_default();
        let source = ad_fixture
            .clone()
            .map(Source::Fixture)
            .or_else(|| normal.then_some(Source::Public));
        let blocker = profile
            .blocker
            .get_or_init(|| {
                Rc::new(RefCell::new(Blocker::new(
                    &dir,
                    allow,
                    source,
                    profile_proxy,
                )))
            })
            .clone();
        let downloads = Downloads::new(crate::paths::download_base(
            &dir,
            release_test || memory.is_some() || browser_profile.named(),
        ));
        #[cfg(all(target_os = "macos", not(debug_assertions)))]
        let downloads = if normal && memory.is_none() {
            downloads.into_system_downloads()
        } else {
            downloads
        };
        // Exercise macOS publication in smoke tests without touching ~/Downloads.
        #[cfg(target_os = "macos")]
        let downloads = if testing {
            downloads.with_flat_layout()
        } else {
            downloads
        };
        let downloads = Rc::new(RefCell::new(downloads));
        let menu = NativeUi::install(&window, &proxy)?;
        #[cfg(target_os = "macos")]
        if config.placement != TabPlacement::Top {
            set_tab_titlebar(&window, false);
        }
        #[cfg(target_os = "macos")]
        frame_color(&window, &config);
        #[cfg(target_os = "linux")]
        let gtk_host = {
            let host = backend::GtkHost::new(&window)?;
            host.connect_resize(proxy.clone());
            host
        };
        #[cfg(target_os = "linux")]
        let (width, height) = gtk_host.extent(&window);
        #[cfg(not(target_os = "linux"))]
        let (width, height) = {
            let size = window.inner_size().to_logical::<f64>(window.scale_factor());
            (size.width, size.height)
        };
        let l = TabLayout::new(width, height, config.placement);
        let shell = WryEngine {
            #[cfg(not(target_os = "linux"))]
            parent: &window,
            #[cfg(target_os = "linux")]
            gtk_host: &gtk_host,
            proxy: proxy.clone(),
            files: Default::default(),
            downloads: downloads.clone(),
            initial: None,
            start_html: None,
            private: false,
            memory_url: None,
            #[cfg(target_os = "macos")]
            normal_webstore: None,
            #[cfg(target_os = "windows")]
            state_dir: &dir,
        }
        .create_view(Surface::Shell, l.shell)?;
        let (mut spaces, mut tabs, mut next) = spaces::Spaces::restore(saved);
        let active_space = spaces.active;
        let next_group = spaces.next_group_floor();
        let (stored_active, groups, closed) = spaces.take_meta(active_space);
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
            next = tabs.len() as u64 + 1;
        }
        let active = stored_active
            .or_else(|| tabs.iter().find(|t| t.space == active_space).map(|t| t.id))
            .unwrap_or_else(|| {
                let mut tab = Tab::new(next, SessionTab::default());
                tab.space = active_space;
                let at = tabs
                    .iter()
                    .position(|t| t.space > active_space)
                    .unwrap_or(tabs.len());
                tabs.insert(at, tab);
                let id = next;
                next += 1;
                id
            });
        let mut app = Self {
            exit_requested: false,
            new_window_requested: false,
            browser_profile,
            profile_request: None,
            catalog,
            session_id,
            profile_revision: profile.changed.get(),
            profile,
            permissions_open: false,
            appearance: false,
            menu,
            ai_view: None,
            suggestions: Default::default(),
            #[cfg(target_os = "macos")]
            preview: Default::default(),
            #[cfg(target_os = "macos")]
            prompts: Default::default(),
            #[cfg(target_os = "macos")]
            finder_file: None,
            compare: Default::default(),
            review: None,
            review_available: None,
            ai: AiSession::new(&dir, normal, ai_mock, browser_profile),
            shell,
            tabs,
            spaces,
            groups: Groups::new(groups.rows, groups.next_id.max(next_group)),
            #[cfg(target_os = "macos")]
            fullscreen: window.fullscreen().is_some(),
            #[cfg(target_os = "windows")]
            caption: (false, false),
            #[cfg(target_os = "macos")]
            drag_origin: None,
            #[cfg(target_os = "linux")]
            gtk_host,
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            panel: Default::default(),
            window,
            downloads,
            active,
            active_normal: active,
            updates_enabled: normal
                && !cfg!(debug_assertions)
                && memory.is_none()
                && option_env!("RUSTLE_BUILD").is_some(),
            last_update: None,
            private_available: memory.is_none()
                && cfg!(any(target_os = "macos", target_os = "windows")),
            library: Default::default(),
            next,
            closed,
            proxy,
            find_revision: 0,
            palette_serial: 0,
            palette_focus: None,
            permission_authority: Default::default(),
            refresh_queued: Default::default(),
            published_permissions: Default::default(),
            split: Default::default(),
            split_published: Default::default(),
            poll_stamp: 0,
            #[cfg(target_os = "macos")]
            budget: crate::memory_saver::Budget::load(&dir),
            #[cfg(target_os = "macos")]
            browser_prompt: crate::default_browser::Prompt::new(normal && memory.is_none()),
            shell_ready: false,
            last_page: None,
            has_wallpaper: !testing
                && dir
                    .join(crate::wallpaper::file(config.start_page.skin))
                    .is_file(),
            store,
            config,
            start_html: OnceCell::new(),
            start_check: None,
            opening_start: None,
            #[cfg(target_os = "macos")]
            closing: None,
            wallpaper_job: None,
            dir,
            dirty: true,
            last_save: Instant::now(),
            accept_focus: !avoid_focus,
            memory: memory.is_some(),
            blocker,
            sponsor: Default::default(),
            pending_blocker_reload: None,
            #[cfg(target_os = "macos")]
            estimate: None,
            #[cfg(target_os = "macos")]
            rule_matches: Vec::new(),
            #[cfg(target_os = "macos")]
            estimate_serial: 0,
        };
        if memory.is_some() {
            // Materialize every actual native view; only the first is shown
            // and focused, after all initially hidden children were created.
            for i in 0..app.tabs.len() {
                app.load(app.tabs[i].id, false)?;
            }
            app.resize()?;
            app.focus_content()?;
        } else {
            app.load(active, true)?;
            app.resize()?;
            // GTK children start unfocused. A restored tab never goes through
            // select(), so give it keyboard focus once its view is visible.
            #[cfg(target_os = "linux")]
            app.focus_content()?;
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
        #[cfg(target_os = "linux")]
        let (width, height) = self.gtk_host.extent(&self.window);
        #[cfg(not(target_os = "linux"))]
        let (width, height) = {
            let s = self
                .window
                .inner_size()
                .to_logical::<f64>(self.window.scale_factor());
            (s.width, s.height)
        };
        let mut l = TabLayout::new(width, height, self.config.placement);
        if !self.library.bar.is_empty() && !self.in_private() {
            l = l.with_bookmark_bar(self.config.placement);
        }
        l.with_library(
            self.config.placement,
            self.permissions_open || (self.library.visible.is_some() && !self.library.managed),
        )
    }
    fn set_appearance(&mut self, open: bool) -> AppResult<()> {
        if self.appearance == open || (open && self.in_private()) {
            return Ok(());
        }
        if open && self.library.visible.is_some() {
            self.library_hide()?;
        }
        self.appearance = open;
        if !open {
            self.shell_js("window.rustleUi?.appearance(null)")?;
        }
        self.resize()?;
        if !open && self.tabs[self.current()].manager.is_some() {
            self.library_rows()?;
        }
        if open && self.accept_focus {
            self.shell.focus()?;
        }
        Ok(())
    }
    fn window_controls(&self) -> bool {
        cfg!(target_os = "macos")
            && self.config.placement == TabPlacement::Top
            && self.window.fullscreen().is_none()
    }
    #[cfg(target_os = "macos")]
    pub fn system_theme_changed(&self) {
        frame_color(&self.window, &self.config);
    }
    #[cfg(target_os = "windows")]
    fn sync_caption(&mut self) -> bool {
        let before = self.caption;
        if self.shell_ready {
            self.caption = (
                crate::native_ui::integrate_caption(
                    &self.window,
                    self.config.placement == TabPlacement::Top,
                ),
                self.window.is_maximized(),
            );
        }
        before != self.caption
    }
    pub fn window_resized(&mut self) -> AppResult<()> {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        self.panel.dismiss();
        #[cfg(target_os = "windows")]
        if self.sync_caption() {
            self.tabs_ui()?;
        }
        self.resize()?;
        #[cfg(target_os = "macos")]
        {
            let fullscreen = self.window.fullscreen().is_some();
            if self.fullscreen != fullscreen {
                self.fullscreen = fullscreen;
                crate::native_ui::refresh_fullscreen(&self.window);
                self.tabs_ui()?;
            }
        }
        Ok(())
    }
    pub fn resize(&self) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        self.preview.clear();
        let l = self.layout();
        let (mut page, mut side) = l.with_sidebar(self.ai.open && !self.appearance);
        let manager = self.tabs[self.current()].manager.is_some() && !self.appearance;
        let mut shell = l.shell;
        if manager {
            shell = l.appearance().0;
            let rect = |b: rustle_core::Bounds| [b.x, b.y, b.width, b.height];
            self.shell_js(&format!(
                "window.rustleUi?.managerBounds?.({})",
                json!([rect(l.shell), rect(l.content)])
            ))?;
            side.width = 0.;
        }
        let split = self.split_layout_for(l);
        if self.appearance {
            let (expanded, content, drawer) = l.appearance();
            shell = expanded;
            page = content;
            let rect = |b: rustle_core::Bounds| [b.x, b.y, b.width, b.height];
            let areas = json!([rect(l.shell), rect(drawer)]);
            self.shell_js(&format!("window.rustleUi?.appearance({areas})"))?;
        }
        let expanded_split = split.as_ref().is_some_and(|state| !state.suspended);
        if let Some(state) = &split
            && !state.suspended
            && let Some(right) = state.right
        {
            shell = Self::split_shell_frame(l);
            if side.has_area() {
                let end = (side.x + side.width).round();
                side.x = right.x + right.width;
                side.y = right.y;
                side.height = right.height;
                side.width = end - side.x;
            }
        }
        let child_frame = |bounds| {
            if cfg!(target_os = "windows") && expanded_split {
                TabLayout::snap_edges(bounds, self.window.scale_factor())
            } else {
                bounds
            }
        };
        if let Some(v) = &self.ai_view {
            if side.has_area() {
                v.set_bounds(child_frame(side))?;
            }
            v.set_visible(side.has_area())?;
        }
        #[cfg(target_os = "windows")]
        if expanded_split {
            // An expanded shell supplies the gutter, not the panes' input
            // surface. Establish native sibling order before growing it.
            windows_split::keep_shell_behind(&self.window, &self.shell)?;
        }
        if shell.has_area() {
            self.shell.set_bounds(child_frame(shell))?;
        }
        self.shell.set_visible(shell.has_area())?;
        #[cfg(target_os = "linux")]
        self.gtk_host.show_start_progress(
            !manager
                && split.is_none()
                && self
                    .opening_start
                    .is_some_and(|o| o.target == self.tabs[self.current()].key()),
        );
        let behind = self.opening_start.and_then(|o| o.backdrop);
        #[cfg(target_os = "macos")]
        let behind = behind.or_else(|| {
            self.closing
                .filter(|(_, old, _)| self.tabs[self.current()].key() == *old)
                .map(|(_, _, next)| next)
        });
        let pair_ref = self.split.borrow();
        for t in &self.tabs {
            if let Some(v) = &t.view {
                let waiting =
                    split.is_none() && self.opening_start.is_some_and(|o| o.target == t.key());
                let target = if let (Some(layout), Some(pair)) = (&split, pair_ref.as_ref()) {
                    if t.key() == pair.left {
                        layout.left.map(rustle_core::Bounds::from)
                    } else if t.key() == pair.right {
                        layout.right.map(rustle_core::Bounds::from)
                    } else {
                        None
                    }
                } else {
                    let backdrop = behind == Some(t.key());
                    let active = t.id == self.active
                        && (cfg!(target_os = "macos") || !waiting || behind.is_some());
                    (self.tab_visible(t) && (active || backdrop)).then_some(page)
                };
                let target = target.filter(|area| !manager && area.has_area());
                if let Some(bounds) = target {
                    v.set_bounds(child_frame(bounds))?;
                    #[cfg(target_os = "macos")]
                    v.prepare_start_frame(
                        waiting
                            || self.closing.is_some_and(|(_, old, next)| {
                                old.id == self.active && next == t.key()
                            }),
                        waiting && behind.is_none(),
                    );
                }
                // WebKit defers the native PiP return button until its source
                // document is visible. Park only confirmed PiP beyond the window,
                // keeping the original viewport and excluding all pointer hits.
                #[cfg(target_os = "macos")]
                if target.is_none()
                    && t.pip_watch.visible
                    && t.id != self.active
                    && t.private == self.in_private()
                    && self.tab_visible(t)
                    && page.has_area()
                {
                    let mut parked = page;
                    parked.x =
                        self.window.inner_size().width as f64 / self.window.scale_factor() + 2.;
                    v.set_bounds(parked)?;
                    v.set_visible(true)?;
                    continue;
                }
                v.set_visible(target.is_some())?;
            }
        }
        drop(pair_ref);
        self.publish_split_layout(split)
    }
    fn idx(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    fn tab_visible(&self, t: &Tab) -> bool {
        t.private || t.space == self.spaces.active
    }
    fn idx_visible(&self, id: u64) -> Option<usize> {
        self.idx(id).filter(|&i| self.tab_visible(&self.tabs[i]))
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
    fn normal_groups(&self) -> NormalGroups {
        NormalGroups {
            rows: self.groups.current(false).cloned().collect(),
            next_id: self.groups.next_normal,
        }
    }
    fn notify_profile(&mut self, change: ProfileChange) {
        if self.store.is_some() {
            self.profile_revision[change as usize] = self.profile.updated(change);
        }
    }

    fn save_profile_config(&self, config: &Config) -> std::io::Result<()> {
        if self.store.is_some() {
            let mut shared = config.clone();
            // Keep the v3 layout fallback independent from either live window.
            shared.placement = Config::load(&self.dir).placement;
            shared.save(&self.dir)?;
        }
        Ok(())
    }

    pub(crate) fn sync_profile(&mut self) -> AppResult<()> {
        let current = self.profile.changed.get();
        if current == self.profile_revision || self.store.is_none() {
            return Ok(());
        }
        let changed =
            |what: ProfileChange| self.profile_revision[what as usize] != current[what as usize];
        let config = changed(ProfileChange::Config);
        let wallpaper = changed(ProfileChange::Wallpaper);
        let site = changed(ProfileChange::Site);
        let mut blocker = changed(ProfileChange::Blocker);
        let ai = changed(ProfileChange::Ai);
        if changed(ProfileChange::Bookmarks) {
            self.refresh_bar()?;
            if self.library.managed {
                self.library_rows()?;
            }
        }
        let mut update_tabs = false;

        if config || wallpaper {
            let mut latest = Config::load(&self.dir);
            latest.placement = self.config.placement;
            let previous = std::mem::replace(&mut self.config, latest);
            let appearance = self.config.start_page != previous.start_page
                || self.config.toolbar != previous.toolbar;
            let image_changed = wallpaper && self.config.start_page.wallpaper() == "custom";
            if appearance || image_changed {
                self.has_wallpaper = self
                    .dir
                    .join(crate::wallpaper::file(self.config.start_page.skin))
                    .is_file();
                self.start_html.take();
                self.shell_skin()?;
                self.ai_skin()?;
                if let Some(prefs) = &self.config.toolbar {
                    self.shell_js(&format!("window.rustleUi?.preferences?.({prefs})"))?;
                }
                #[cfg(target_os = "macos")]
                frame_color(&self.window, &self.config);
                self.push_start_page_to_blank_tabs(
                    image_changed
                        || previous.start_page.skin != self.config.start_page.skin
                        || previous.start_page.wallpaper() != self.config.start_page.wallpaper(),
                )?;
                update_tabs = true;
            }
            update_tabs |= previous.adblock_sponsor != self.config.adblock_sponsor;
            blocker |= previous.adblock_network != self.config.adblock_network
                || previous.adblock_cosmetic != self.config.adblock_cosmetic
                || previous.adblock_scriptlets != self.config.adblock_scriptlets
                || previous.adblock_youtube != self.config.adblock_youtube;
        }
        if site && let Some(store) = &self.store {
            for tab in self.tabs.iter_mut().filter(|t| !t.private) {
                if let Some(host) = tab.prefs_host.as_deref() {
                    let latest = store.site(host)?;
                    if latest != tab.prefs {
                        if latest.zoom_percent != tab.prefs.zoom_percent
                            && let Some(view) = &tab.view
                        {
                            view.zoom(f64::from(latest.zoom_percent) / 100.)?;
                        }
                        tab.prefs = latest;
                        update_tabs = true;
                    }
                }
            }
        }
        if ai {
            // Match the shared revision, not only final equality after A→B→A.
            self.compare_invalidate();
            if self.ai.refresh_shared_profiles(&self.dir) {
                if let Some(event) = self.ai.cancel() {
                    self.ai_event(event)?;
                }
                self.review_clear("Профиль обновлён в другом окне.")?;
            }
            if self.ai.open && !self.in_private() {
                self.ai_event(("profiles", self.ai.profiles()))?;
            }
        }
        if blocker {
            self.blocker_updated()?;
        } else if update_tabs {
            self.tabs_ui()?;
        }
        self.profile_revision = current;
        Ok(())
    }

    pub fn save(&mut self) -> AppResult<()> {
        self.save_changes(false)
    }

    fn save_changes(&mut self, selection_only: bool) -> AppResult<()> {
        if self.dirty
            && selection_only
            && let Some(db) = &mut self.store
        {
            let space = self.spaces.active;
            if let Some(index) = self
                .tabs
                .iter()
                .filter(|t| !t.private && t.space == space)
                .position(|t| t.id == self.active_normal)
                && db.save_selection(self.session_id, space, index)?
            {
                self.dirty = false;
            }
        }
        if self.dirty && self.store.is_some() {
            let spaces = self.window_spaces();
            if let Some(db) = &mut self.store {
                let placement = spaces
                    .rows
                    .iter()
                    .any(|s| !s.session.tabs.is_empty())
                    .then_some(self.config.placement);
                db.save_window_spaces(self.session_id, &spaces, placement)?;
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
            self.window.set_title(&format!(
                "{} — {} · Rustle",
                self.spaces.active_name(),
                snapshot.title
            ));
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
    fn site_permission_target(&self) -> Option<PermissionTarget> {
        if self.memory {
            return None;
        }
        let tab = &self.tabs[self.current()];
        let (key, epoch, address) = tab.view.as_ref()?.capture_document()?;
        if key != tab.key()
            || !self.tab_visible(tab)
            || tab.url() != address
            || self.shell_ready && self.last_page.as_ref().is_none_or(|p| p.url != address)
        {
            return None;
        }
        Some(PermissionTarget {
            window: self.proxy.instance(),
            key,
            private: tab.private,
            epoch,
            origin: site_permissions::canonical_origin(&address)?,
        })
    }

    fn permission_snapshot_for(
        &self,
        target: Option<&PermissionTarget>,
        now: Instant,
    ) -> Option<site_permissions::Snapshot> {
        let readings = if target.is_some() {
            [
                self.content().capture_state(CaptureKind::Camera),
                self.content().capture_state(CaptureKind::Microphone),
            ]
        } else {
            [site_permissions::Reading::UNKNOWN; 2]
        };
        self.permission_authority.borrow_mut().snapshot(
            target,
            readings,
            readings.iter().any(|r| r.can_stop())
                && self.accept_focus
                && palette_window_active(&self.window),
            now,
        )
    }

    pub(crate) fn site_permissions_snapshot(&self) -> Option<site_permissions::Snapshot> {
        self.permission_snapshot_for(self.site_permission_target().as_ref(), Instant::now())
    }

    fn stop_site_capture(&self, request: StopRequest) -> AppResult<()> {
        if self.memory || !self.accept_focus || !palette_window_active(&self.window) {
            return Ok(());
        }
        let Some(target) = self.site_permission_target() else {
            return Ok(());
        };
        let now = Instant::now();
        if !self
            .permission_authority
            .borrow()
            .authorizes(&request, &target, now)
        {
            return Ok(());
        }
        let reading = self.content().capture_state(request.kind);
        if !self
            .permission_authority
            .borrow_mut()
            .begin(&request, &target, reading, now)
        {
            return Ok(());
        }
        if !self.content().stop_existing_capture(
            request.kind,
            &target,
            request.receipt,
            self.proxy.clone(),
        ) {
            self.permission_authority.borrow_mut().retire_requests();
            self.status(&format!(
                "Не удалось подтвердить остановку захвата {}.",
                request.kind.noun()
            ))?;
        }
        self.tabs_ui()
    }

    #[cfg(target_os = "macos")]
    fn site_capture_completed(&self, receipt: u64) -> AppResult<()> {
        let target = if palette_window_active(&self.window) {
            self.site_permission_target()
        } else {
            None
        };
        let Some((kind, timely)) = self.permission_authority.borrow_mut().complete(
            receipt,
            target.as_ref(),
            Instant::now(),
        ) else {
            return Ok(());
        };
        let stopped = timely && site_permissions::confirms_stop(self.content().capture_state(kind));
        self.tabs_ui()?;
        self.status(&if stopped {
            format!("Захват {} в этой вкладке остановлен.", kind.noun())
        } else {
            format!("Не удалось подтвердить остановку захвата {}.", kind.noun())
        })
    }

    fn refresh_site_permissions(&self) -> AppResult<()> {
        if !self.shell_ready || self.memory {
            return Ok(());
        }
        let now = Instant::now();
        let target = self.site_permission_target();
        let expired = self
            .permission_authority
            .borrow_mut()
            .expire(target.as_ref(), now);
        if let Some(kind) = expired
            && palette_window_active(&self.window)
        {
            self.status(&format!(
                "Не удалось подтвердить остановку захвата {}.",
                kind.noun()
            ))?;
        }
        let observed = self.permission_snapshot_for(target.as_ref(), now);
        if *self.published_permissions.borrow() != observed {
            self.tabs_ui()?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn refresh_history_menu(&self) {
        if !self.window.is_focused() {
            return;
        }
        let visits = if self.in_private() {
            vec![]
        } else {
            self.store
                .as_ref()
                .and_then(|db| db.list_history(20).ok())
                .unwrap_or_default()
        };
        crate::native_ui::recent_pages(self.proxy.instance(), visits);
    }
    // Defer only passive notifications. Selection, permission changes and
    // commands still synchronously publish the freshest possible snapshot.
    fn queue_tabs_refresh(&self) -> AppResult<()> {
        if !self.refresh_queued.replace(true) && self.proxy.send_event(Message::FlushTabs).is_err()
        {
            self.refresh_queued.set(false);
            self.tabs_ui()?;
        }
        Ok(())
    }
    fn tabs_ui(&self) -> AppResult<()> {
        self.refresh_queued.set(false);
        let current = &self.tabs[self.current()];
        let site=current.prefs_host.as_ref().filter(|_|!current.private).map(|domain|json!({"host":domain,"zoom":f64::from(current.prefs.zoom_percent)/100.,"keepLoaded":current.prefs.keep_loaded}));
        let entries = self
            .tabs
            .iter()
            .filter(|t| self.tab_visible(t))
            .map(|t| {
                let mut entry =
                    json!({"id":t.id.to_string(),"title":t.title(),"unloaded":t.view.is_none() && t.url()!=ABOUT,"private":t.private});
                if t.private == current.private && t.view.is_some() && (t.media.audible || t.media.muted || t.media.video || t.media.pip) {
                    entry["media"]=json!(t.media);
                    entry["document"]=json!(format!("{}:{}",t.generation,t.navigation));
                }
                entry["pinned"] = json!(t.state.pinned);
                entry["canPin"] = json!(t.can_pin());
                if self.can_split_with(t) {
                    entry["canSplit"] = json!(true);
                }
                entry["symbol"] = if t.private {
                    json!("private")
                } else if let Some(domain) = t.prefs_host.as_deref() {
                    json!(tab_symbol(Some(domain)))
                } else {
                    json!(tab_symbol(host(t.url()).as_deref()))
                };
                if let Some(icon) = &t.icon {
                    entry["icon"] = json!(icon);
                }
                if let Some(domain) = palette_host(t, current.private) {
                    entry["searchHost"] = json!(domain);
                }
                if t.private == current.private
                    && let Some(id) = t.state.group_id.filter(|&id| self.groups.contains(id, current.private))
                {
                    entry["groupId"] = json!(id.to_string());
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
                    && token.revision == self.blocker.borrow().revision()
                    && token.url == current.url()
            })
            .and_then(|(_, n, _)| *n);
        #[cfg(not(target_os = "macos"))]
        let estimate: Option<usize> = None;
        #[cfg(target_os = "macos")]
        let matches = estimate.map(|_| &self.rule_matches);
        #[cfg(not(target_os = "macos"))]
        let matches: Option<()> = None;
        let bh = (!current.private).then(|| host(current.url())).flatten();
        let bypass = bh
            .as_deref()
            .is_some_and(|h| self.blocker.borrow().excluded(h));
        let windows_private = cfg!(target_os = "windows") && current.private;
        let phase = if windows_private {
            "off"
        } else if self.blocker.borrow().usable() && !current.blocker_applied {
            "failed"
        } else {
            self.blocker.borrow().phase()
        };
        let adblock = json!({"host":bh,"siteDisabled":bypass,"network":!windows_private && self.config.adblock_network,
            "cosmetic":!cfg!(target_os="windows") && self.config.adblock_cosmetic,
            "scriptlets":cfg!(target_os="macos") && self.config.adblock_scriptlets,"state":phase,
            "sponsor":(!current.private).then_some(self.config.adblock_sponsor),
            "youtube":(cfg!(target_os="macos") || (cfg!(target_os="linux") && !current.private)) && self.config.adblock_youtube,
            "estimate":estimate,"matches":matches,"platform":if cfg!(target_os="macos") {"macos"} else {"preview"}});
        let mut msg = json!({"managerEnabled":self.store.is_some(),"nativePopup":cfg!(target_os="macos"),"v":1,"activeId":self.active.to_string(),"placement":self.config.placement.as_str(),
                       "windowControls":self.window_controls(),"canReopen":!current.private&&!self.closed.is_empty(),"tabs":entries,"site":site,"adblock":adblock,
                       "activePrivate":current.private,"privateAvailable":self.private_available,
                       "hasWallpaper":self.has_wallpaper && !current.private,
                       "startPage":self.config.start_page.to_json()});
        #[cfg(target_os = "windows")]
        {
            msg["windowsCaption"] = json!(self.caption.0);
            msg["maximized"] = json!(self.caption.1);
        }
        let groups = self.groups.current(current.private)
            .map(|g| json!({"id":g.id.to_string(),"name":g.name,"color":g.color,"collapsed":g.collapsed}))
            .collect::<Vec<_>>();
        if !groups.is_empty() {
            msg["tabGroups"] = json!(groups);
        }
        if !current.private {
            msg["downloadSummary"] = json!(self.downloads.borrow().summary());
            msg["spaces"] = self.spaces.snapshot();
            if let Some(catalog) = &self.catalog {
                msg["browserProfiles"] = catalog.borrow().snapshot(self.browser_profile);
            }
        }
        let permissions = self.site_permissions_snapshot();
        if let Some(snapshot) = &permissions {
            msg["sitePermissions"] = json!(snapshot);
        }
        self.shell_js(&format!("window.rustleUi?.tabs({msg})"))?;
        if self.shell_ready {
            *self.published_permissions.borrow_mut() = permissions;
        }
        Ok(())
    }
    pub(crate) fn refresh_profile_catalog(&self) -> AppResult<()> {
        if self.catalog.is_some() && !self.in_private() {
            self.tabs_ui()?;
        }
        Ok(())
    }

    pub(crate) fn profile_focus_left(&mut self) -> AppResult<()> {
        self.compare_invalidate();
        // The import receipt is valid only in the originating visible library.
        if self.library.managed {
            self.cancel_import_on_blur();
        } else if self.library.visible.is_some() {
            self.library_hide()?;
        }
        Ok(())
    }

    // Only the two trusted UI views receive local styles, once on ready or mode change.
    fn shell_skin(&self) -> AppResult<()> {
        let css = if self.config.start_page.skin.neon() {
            include_str!("../assets/neon-shell.css")
        } else if !self.config.start_page.eva {
            include_str!("../assets/glass-shell.css")
        } else {
            ""
        };
        self.shell_js(&format!(
            "document.getElementById('glass-style').textContent={}",
            quoted(css)
        ))
    }
    fn set_start_page(&mut self, obj: &Value) -> AppResult<()> {
        if self.in_private() {
            return Ok(());
        }
        let previous = self.config.clone();
        if let Some(prefs) = storage::toolbar_preferences(&obj["toolbar"]) {
            self.config.toolbar = Some(prefs);
        }
        self.config.start_page.merge_from_json(obj);
        let skin_changed = self.config.start_page.skin != previous.start_page.skin;
        let changed = skin_changed
            || self.config.start_page.wallpaper() != previous.start_page.wallpaper()
            || obj["action"] == "pickWallpaper";
        if changed
            && self.config.start_page.wallpaper() == "custom"
            && crate::wallpaper::saved(&self.dir, self.config.start_page.skin).is_none()
        {
            if skin_changed && obj.get("wallpaper").is_none() {
                // A removed photo must never trap the user in one theme.
                self.config.start_page.reset_wallpaper();
            } else {
                self.config = previous;
                self.tabs_ui()?;
                return self.status("Выберите фотографию с диска.");
            }
        }
        let edited = self.config != previous || obj["action"] == "pickWallpaper";
        if edited {
            if self.save_profile_config(&self.config).is_err() {
                self.config = previous;
                self.tabs_ui()?;
                return self.status("Не удалось сохранить оформление.");
            }
            if self.config != previous {
                self.notify_profile(ProfileChange::Config);
            }
            if obj["action"] == "pickWallpaper" {
                self.notify_profile(ProfileChange::Wallpaper);
            }
        }
        if skin_changed {
            self.has_wallpaper = self.store.is_some()
                && self
                    .dir
                    .join(crate::wallpaper::file(self.config.start_page.skin))
                    .is_file();
        }
        if skin_changed || palette(&self.config) != palette(&previous) {
            self.ai_skin()?;
        }
        if previous.start_page.eva != self.config.start_page.eva
            || previous.start_page.skin.neon() != self.config.start_page.skin.neon()
        {
            self.shell_skin()?;
        }
        #[cfg(target_os = "macos")]
        if skin_changed
            || self.config.toolbar != previous.toolbar
            || self.config.start_page.eva != previous.start_page.eva
        {
            frame_color(&self.window, &self.config);
        }
        if changed
            || self.config.start_page != previous.start_page
            || (self.config.start_page.skin == Skin::Porcelain
                && previous.toolbar != self.config.toolbar)
        {
            self.start_html.take();
            self.push_start_page_to_blank_tabs(changed)?;
        }
        self.tabs_ui()
    }
    fn pick_wallpaper(&mut self) -> AppResult<()> {
        if self.in_private() || self.store.is_none() || self.wallpaper_job.is_some() {
            return Ok(());
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let path = rfd::FileDialog::new()
            .set_parent(&self.window)
            .set_title("Фон новой вкладки")
            .add_filter("JPEG, PNG, WebP", &["jpg", "jpeg", "png", "webp"])
            .pick_file();
        #[cfg(target_os = "linux")]
        let path =
            crate::native_ui::pick_file(&self.window, crate::native_ui::FileChoice::Wallpaper);
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let path: Option<PathBuf> = None;
        let Some(path) = path else {
            return Ok(());
        };
        let proxy = self.proxy.clone();
        std::thread::Builder::new()
            .name("wallpaper".into())
            .spawn(move || {
                let result = crate::wallpaper::import(&path);
                let _ = proxy.send_event(Message::Wallpaper(result));
            })?;
        self.wallpaper_job = Some((
            self.tabs[self.current()].key(),
            self.config.start_page.wallpaper(),
            self.config.start_page.skin,
        ));
        self.status("Подготовка фона…")
    }
    fn wallpaper_ready(&mut self, jpeg: Option<&[u8]>) -> AppResult<()> {
        let Some((key, previous, skin)) = self.wallpaper_job.take() else {
            return Ok(());
        };
        if key != self.tabs[self.current()].key()
            || skin != self.config.start_page.skin
            || previous != self.config.start_page.wallpaper()
            || self.in_private()
        {
            return Ok(());
        }
        let Some(bytes) = jpeg else {
            return self.status("Выберите JPEG, PNG или WebP до 20 МБ и 8192 пикселей по стороне.");
        };
        if storage::save_private(&self.dir, crate::wallpaper::file(skin), bytes).is_err() {
            return self.status("Не удалось сохранить фон.");
        }
        self.has_wallpaper = true;
        self.set_start_page(&json!({"action":"pickWallpaper","wallpaper":"custom"}))?;
        self.status("Фон сохранён")
    }
    fn push_start_page_to_blank_tabs(&self, reload: bool) -> AppResult<()> {
        let payload = start_settings(&self.config);
        let script = format!("window.rustleStartPage?.apply?.({payload})");
        for t in &self.tabs {
            if t.url() == ABOUT
                && let Some(v) = &t.view
            {
                if t.private {
                    continue;
                }
                if reload && !t.busy && v.url().as_deref().is_ok_and(|url| url == ABOUT) {
                    v.load_local_html(start_html(
                        &self.start_html,
                        &self.config,
                        &self.dir,
                        t.private,
                    ))?;
                } else {
                    let _ = v.evaluate_script(&script);
                }
            }
        }
        Ok(())
    }
    // A boolean read from the local page is ordered after preceding input.
    // While waiting, leave its owner visible and coalesce consecutive Cmd+T.
    fn select(&mut self, id: u64, focus: bool) -> AppResult<()> {
        let Some(target) = self.idx_visible(id) else {
            return Ok(());
        };
        self.start_check = None;
        self.set_appearance(false)?;
        let dest = &self.tabs[target];
        if cfg!(any(target_os = "macos", target_os = "linux"))
            && !self.memory
            && dest.manager.is_none()
            && dest.view.is_none()
            && !dest.private
            && dest.url() == ABOUT
            && dest.navigation == 0
        {
            let current = self.current();
            for source in
                std::iter::once(current).chain((0..self.tabs.len()).filter(|&i| i != current))
            {
                // GTK uses one ephemeral context per document owner. Only
                // reuse the visible pristine start view, never a background
                // page, another space or a child still awaiting its first load.
                if cfg!(target_os = "linux")
                    && (source != current || self.opening_start.is_some() || self.in_private())
                {
                    break;
                }
                let t = &self.tabs[source];
                if t.private
                    || t.manager.is_some()
                    || !self.tab_visible(t)
                    || self.split_protects(t.key())
                    || t.busy
                    || t.navigation != 0
                    || t.url() != ABOUT
                {
                    continue;
                }
                let Some(v) = t.view.as_ref().filter(|v| v.can_transfer_start()) else {
                    continue;
                };
                let proxy = self.proxy.clone();
                let since = Instant::now();
                if v.evaluate_script_with_callback(PRISTINE_START, move |answer| {
                    let _ = proxy.send_event(Message::StartChecked(since, answer == "true"));
                })
                .is_ok()
                {
                    self.start_check = Some(StartCheck {
                        source: t.key(),
                        target: id,
                        focus,
                        since,
                    });
                    return Ok(());
                }
            }
        }
        self.select_ready(id, focus, None)
    }

    fn start_checked(&mut self, since: Instant, clear: bool) -> AppResult<()> {
        let Some(check) = self.start_check.filter(|c| c.since == since) else {
            return Ok(());
        };
        self.start_check = None;
        let mut source = self
            .key_index(check.source)
            .filter(|&i| self.tab_visible(&self.tabs[i]));
        if !clear
            && let Some(i) = source.take()
            && let Some(view) = &self.tabs[i].view
        {
            view.pin();
        }
        self.select_ready(check.target, check.focus, source)
    }

    fn reuse_start(&mut self, target: usize, source: usize) -> AppResult<bool> {
        let mut key = self.tabs[target].key();
        key.generation = key
            .generation
            .checked_add(1)
            .ok_or("Too many renderer generations")?;
        let t = &self.tabs[source];
        if t.busy
            || t.url() != ABOUT
            || t.navigation != 0
            || !t.view.as_ref().is_some_and(|v| v.transfer_start(key))
        {
            return Ok(false);
        }
        let old_key = self.tabs[source].key();
        let view = self.tabs[source].view.take().expect("selected start child");
        let files = std::mem::take(&mut self.tabs[source].files);
        let applied = std::mem::take(&mut self.tabs[source].blocker_applied);
        self.tabs[source].pending = None;
        let t = &mut self.tabs[target];
        t.generation = key.generation;
        t.files = files;
        t.blocker_applied = applied;
        t.repaint = true;
        // If this child was still painting, keep its previous backdrop.
        if let Some(opening) = &mut self.opening_start
            && opening.target == old_key
        {
            opening.target = key;
            #[cfg(target_os = "macos")]
            view.after_start_frame(key, self.proxy.clone());
        } else {
            self.opening_start = None;
        }
        t.view = Some(view);
        Ok(true)
    }
    fn load(&mut self, id: u64, activating: bool) -> AppResult<()> {
        #[cfg(not(all(target_os = "macos", feature = "macos-bitwarden")))]
        let _ = activating;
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
        #[cfg(target_os = "macos")]
        let finder = self
            .finder_file
            .take_if(|(target, u)| *target == id && u.as_str() == t.url());
        #[cfg(target_os = "macos")]
        let url = url.or_else(|| finder.as_ref().map(|(_, u)| u.to_string()));
        let mut view = WryEngine {
            #[cfg(not(target_os = "linux"))]
            parent: &self.window,
            #[cfg(target_os = "linux")]
            gtk_host: &self.gtk_host,
            proxy: self.proxy.clone(),
            files: t.files.clone(),
            downloads: self.downloads.clone(),
            initial: Some(t.key()),
            start_html: url
                .is_none()
                .then(|| start_html(&self.start_html, &self.config, &self.dir, t.private)),
            private: t.private,
            memory_url: if self.memory { url.clone() } else { None },
            #[cfg(target_os = "macos")]
            normal_webstore: self.profile.normal_webstore.get(),
            #[cfg(target_os = "windows")]
            state_dir: &self.dir,
        }
        .create_view(Surface::Content, bounds)?;
        t.blocker_applied = !self.memory
            && allow_platform_blocker(t.private)
            && apply_blocker(&self.blocker.borrow(), &self.config, &mut view);
        #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
        if activating
            && !t.private
            && !self.memory
            && let Some(panels) = self.profile.normal_webstore.get().and_then(|st| st.1.get())
        {
            panels.activate(&self.window, &view.web, false);
        }
        #[cfg(target_os = "macos")]
        if let Some((_, file)) = finder {
            t.files.borrow_mut().grant(&file);
        }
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
        let (i, changed) = self.sync_url(i)?;
        if changed {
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
        let changed = t.prefs != pref;
        let current_host = h.to_owned();
        if changed {
            self.notify_profile(ProfileChange::Site);
        }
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
    #[cfg(target_os = "macos")]
    pub(crate) fn open_external_link(&mut self, url: Url) -> AppResult<bool> {
        // Defense in depth independent of which window the process router chose.
        if self.memory
            || self.browser_profile != ProfileId::Default
            || self.in_private()
            || !(crate::external_links::is_web_link(&url)
                || crate::external_links::local_html(&url))
        {
            return Ok(false);
        }
        if self.tabs.len() >= storage::MAX_OPEN_TABS {
            self.status("Достигнут предел вкладок.")?;
            return Ok(false);
        }
        let before = self.tabs.len();
        // A Finder event authorizes this new tab only. Never infer file
        // access from a persisted session, a reopened tab or a page URL.
        self.finder_file = (url.scheme() == "file").then(|| (self.next, url.clone()));
        let result = self.create_tab(
            SessionTab {
                url: Some(url.into()),
                ..SessionTab::default()
            },
            false,
            false,
            false,
        );
        self.finder_file = None;
        result?;
        Ok(self.tabs.len() > before)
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
        t.space = if private { 0 } else { self.spaces.active };
        t.state.group_id = t
            .state
            .group_id
            .filter(|&id| !t.state.pinned && self.groups.contains(id, private));
        if private {
            t.private_search = SearchEngine::from_name(&self.config.start_page.search_engine);
        }
        if popup {
            t.history_skip_load = false;
        }
        let position = if t.state.pinned {
            self.space_end(t.space, private, true)
        } else {
            t.state
                .group_id
                .and_then(|id| end_of_group(&self.tabs, id, private, t.space))
                .unwrap_or_else(|| self.space_end(t.space, private, false))
        };
        self.tabs.insert(position, t);
        if let Err(e) = self.select(id, focus) {
            if self.active != id {
                self.tabs.remove(position);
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
    fn select_ready(
        &mut self,
        id: u64,
        focus_address: bool,
        source: Option<usize>,
    ) -> AppResult<()> {
        let Some(index) = self.idx_visible(id) else {
            return Ok(());
        };
        if self.select_split_pane(id, focus_address)? {
            return Ok(());
        }
        // Creation, reopen, restore and pending scroll/title changes still
        // require the full snapshot. Selecting a live tab only changes active.
        let selection_only = !self.dirty && self.active != id && self.tabs[index].view.is_some();
        let needs_start_frame = self.tabs[index].view.is_none()
            && (cfg!(target_os = "macos") || focus_address || self.tabs[index].generation > 0);
        let reused = if let Some(i) = source {
            self.reuse_start(index, i)?
        } else {
            false
        };
        if !reused {
            self.load(id, true)?;
        }
        if self.active != id {
            self.retire_split();
            self.permission_authority.borrow_mut().clear();
            self.cancel_palette_focus();
            self.ai_invalidate("Вкладка изменилась. Сформируйте предпросмотр заново.");
            let old = self.current();
            #[cfg(target_os = "macos")]
            self.budget.done(self.tabs[index].key());
            self.tabs[old].inactive_since = Instant::now();
            if self.tabs[old].private == self.tabs[index].private {
                for (idx, action) in [(old, "leave"), (index, "return")] {
                    let tab = &self.tabs[idx];
                    if !tab.busy
                        && backend::is_network(tab.url())
                        && (tab.media.video
                            || tab.media.pip
                            || action == "return" && tab.media.playing)
                        && let Some(view) = &tab.view
                    {
                        let _ = view.evaluate_script(&format!(
                            "{}('{}');void 0",
                            include_str!("../assets/media.js"),
                            action
                        ));
                    }
                }
            }
            #[cfg(target_os = "macos")]
            {
                self.tabs[index].pip_watch = Default::default();
                if self.tabs[old].media.video || self.tabs[old].media.pip {
                    self.tabs[old].pip_watch.started = Some(Instant::now());
                }
            }
            let pending = &mut self.tabs[old];

            // A scroll may have started between idle samples. Let the normal
            // background queue take one final snapshot without delaying focus.
            if pending.idle_poll.take().is_some() || pending.url() != ABOUT {
                pending.repaint = true;
            }
            self.active = id;
            #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
            self.activate_extension_tab(false);
            if self.library.managed {
                self.library_hide()?;
            }
            if !self.library.bar.is_empty() {
                self.publish_bar()?;
            }
            #[cfg(target_os = "macos")]
            if self.tabs[old].private != self.tabs[index].private {
                self.refresh_history_menu();
            }
            let i = self.current();
            // Only change compositing order. Wry appends the new child last,
            // so AppKit still routes input to it while it paints behind the old one.
            // A burst of Cmd+T keeps the last painted view, never an empty one.
            if !reused {
                let backdrop = if cfg!(target_os = "macos")
                    && self.tabs[old].private == self.tabs[i].private
                {
                    self.opening_start
                        .map_or(Some(self.tabs[old].key()), |o| o.backdrop)
                } else {
                    None
                };
                self.opening_start = None;
                if needs_start_frame && self.tabs[i].url() == ABOUT {
                    self.wait_for_start(backdrop);
                }
            }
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
        if self.tabs[self.current()].manager.is_some() {
            self.resize()?;
            self.shell.focus()?;
        } else if focus_address {
            self.native(Action::FocusAddress)?;
        } else {
            self.focus_content()?;
        }
        self.library_rows()?;
        if self.in_private() {
            Ok(())
        } else {
            self.save_changes(selection_only)
        }
    }
    // The pinned prefix is kept in display order. Moving a Tab preserves
    // its WebView, ID, generation and the active tab's identity.
    fn move_to_pin_boundary(&mut self, i: usize, pinned: bool) -> usize {
        let mut tab = self.tabs.remove(i);
        tab.state.pinned = pinned;
        if pinned {
            tab.state.group_id = None;
        }
        let dest = self.space_end(tab.space, tab.private, true);
        self.tabs.insert(dest, tab);
        self.dirty = true;
        dest
    }

    fn set_tab_pinned(&mut self, id: u64, pinned: bool) -> AppResult<()> {
        let Some(i) = self.idx_visible(id) else {
            return Ok(());
        };
        if !self.tabs[i].can_pin() || self.tabs[i].state.pinned == pinned {
            return Ok(());
        }
        self.move_to_pin_boundary(i, pinned);
        self.tabs_ui()?;
        self.save()
    }

    fn move_tab(&mut self, request: TabMove) -> AppResult<()> {
        let Some(plan) = request.plan(&self.tabs) else {
            return Ok(());
        };
        if !self.tab_visible(&self.tabs[plan.source_index()]) {
            return Ok(());
        }
        plan.apply(&mut self.tabs);
        if !plan.private {
            // Persist the new ordinals and the existing active normal ID in
            // one session transaction, before advertising the new order.
            let was_dirty = self.dirty;
            self.dirty = true;
            if let Err(error) = self.save() {
                plan.undo(&mut self.tabs);
                self.dirty = was_dirty;
                return Err(error);
            }
        }
        self.tabs_ui()
    }

    fn change_group(&mut self, request: GroupCommand) -> AppResult<()> {
        let private = self.in_private();
        // Snapshot only reversible metadata and ordinal positions, not native
        // handles. Failed saves must not leave the in-memory group order altered.
        let old = (!private).then(|| {
            let order = self
                .tabs
                .iter()
                .enumerate()
                .map(|(index, t)| (t.id, (index, t.state.group_id)))
                .collect::<std::collections::HashMap<_, _>>();
            (self.groups.clone(), order, self.dirty)
        });
        if !request.apply_in_space(
            &mut self.groups,
            &mut self.tabs,
            private,
            self.spaces.active,
        ) {
            return Ok(());
        }
        if let Some((groups, order, dirty)) = old {
            self.dirty = true;
            if let Err(error) = self.save() {
                self.groups = groups;
                self.tabs.sort_by_key(|t| order[&t.id].0);
                for tab in &mut self.tabs {
                    tab.state.group_id = order[&tab.id].1;
                }
                self.dirty = dirty;
                return Err(error);
            }
        }
        self.tabs_ui()
    }

    // Both staging and final selection must use the same visible neighbour.
    fn close_neighbour(&self, index: usize) -> Option<&Tab> {
        self.tabs[index + 1..]
            .iter()
            .chain(self.tabs[..index].iter().rev())
            .find(|tab| self.tab_visible(tab))
    }

    // Only user-initiated closes need to wait for a painted neighbour.
    fn request_close(&mut self, id: u64) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        {
            if let Some((when, old, _)) = self.closing {
                self.finish_close(when)?;
                if old.id == id {
                    return Ok(());
                }
            }
            let i = self.current();
            let current = &self.tabs[i];
            // An older sibling is normally below the outgoing child. Keep
            // that order explicit even if the user reordered the tab strip.
            if id == current.id
                && current.manager.is_none()
                && !self.appearance
                && self.split.borrow().is_none()
                && self.start_check.is_none()
                && self.opening_start.is_none()
                && let Some(next) = self.close_neighbour(i)
                && current.private == next.private
                && next.manager.is_none()
            {
                let old = current.key();
                let next_id = next.id;
                self.load(next_id, false)?;
                let Some(next) = self.tabs.iter().find(|t| t.id == next_id) else {
                    return self.close(id);
                };
                let Some(view) = &next.view else {
                    return self.close(id);
                };
                let when = Instant::now();
                let bounds = self.layout().with_sidebar(self.ai.open).0;
                view.set_bounds(bounds)?;
                view.prepare_start_frame(true, false);
                view.set_visible(true)?;
                self.closing = Some((when, old, next.key()));
                // A newly loaded WebView may still contain its initial blank document.
                // Wait for the actual navigation before asking it to paint.
                if !next.busy {
                    view.after_frame(next.key(), self.proxy.clone(), Some(when));
                }
                return Ok(());
            }
        }
        self.close(id)
    }

    #[cfg(target_os = "macos")]
    fn finish_close(&mut self, when: Instant) -> AppResult<()> {
        let Some((_, old, _)) = self.closing.filter(|(start, _, _)| *start == when) else {
            return Ok(());
        };
        self.closing = None;
        if self.key_index(old).is_some() && self.idx_visible(old.id).is_some() {
            self.close(old.id)?;
        }
        self.resize()
    }

    fn close(&mut self, id: u64) -> AppResult<()> {
        let Some(i) = self.idx_visible(id) else {
            return Ok(());
        };
        if self.tabs.len() == 1 {
            self.exit_requested = true;
            return Ok(());
        }
        if let Some(peer) = self.split_peer(id) {
            self.retire_split();
            if id == self.active {
                self.select_ready(peer, false, None)?;
            } else {
                self.resize()?;
            }
        }
        if id == self.active {
            self.start_check = None;
            self.set_appearance(false)?;
            let next = self.close_neighbour(i).map(|t| t.id);
            if let Some(id) = next {
                self.select_ready(id, false, None)?;
            } else if !self.close_fallback_space()? {
                return Ok(());
            }
        }
        if self.start_check.is_some_and(|check| check.target == id) {
            self.start_check = None;
        }
        let Some(i) = self.idx(id) else { return Ok(()) };
        let old = self.tabs.remove(i);
        if self
            .opening_start
            .is_some_and(|o| o.backdrop == Some(old.key()))
        {
            self.wait_for_start(None);
            self.resize()?;
        }
        if old.private {
            drop(old);
            if !self.tabs.iter().any(|t| t.private) {
                self.groups.clear_private();
            }
            return self.tabs_ui();
        }
        self.downloads.borrow_mut().view_closed(old.key());
        if old.space == self.spaces.active {
            spaces::push_closed(&mut self.closed, old.state);
        } else {
            self.spaces.record_closed(old.space, old.state);
        }
        self.dirty = true;
        self.tabs_ui()?;
        self.save()
    }
    pub fn close_window(&mut self, last: bool, last_tab: bool) -> AppResult<()> {
        let snapshot = session_on_close(last, last_tab, cfg!(target_os = "windows"), || {
            self.window_spaces()
        });
        if let Some(store) = &mut self.store {
            let placement = self
                .tabs
                .iter()
                .any(|t| !t.private)
                .then_some(self.config.placement);
            store.close_window_session(self.session_id, snapshot.as_ref(), placement)?;
        }
        for tab in self.tabs.iter().filter(|t| !t.private) {
            self.downloads.borrow_mut().view_closed(tab.key());
        }
        self.dirty = false;
        Ok(())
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
                state = SessionTab {
                    group_id: state.group_id,
                    ..SessionTab::default()
                };
            }
            self.create(state, false)?;
        }
        Ok(())
    }
    fn set_placement(&mut self, value: &str) -> AppResult<()> {
        let Ok(p) = value.parse::<TabPlacement>() else {
            return Ok(());
        };
        let previous = self.config.placement;
        if p == previous {
            return Ok(());
        }
        self.config.placement = p;
        if self.tabs.iter().any(|tab| !tab.private) {
            let dirty = self.dirty;
            self.dirty = true;
            if let Err(error) = self.save() {
                self.config.placement = previous;
                self.dirty = dirty;
                self.tabs_ui()?;
                return Err(error);
            }
        }
        #[cfg(target_os = "macos")]
        if (p == TabPlacement::Top) != (previous == TabPlacement::Top) {
            set_tab_titlebar(&self.window, p == TabPlacement::Top);
            frame_color(&self.window, &self.config);
            // AppKit recalculates the titlebar and resets the first responder.
            self.last_page = None;
            if self.accept_focus && palette_window_active(&self.window) {
                self.shell.focus()?;
            }
        }
        #[cfg(target_os = "windows")]
        self.sync_caption();
        self.resize()?;
        self.tabs_ui()
    }
    fn focus_content(&self) -> AppResult<()> {
        if self.accept_focus {
            if self.tabs[self.current()].manager.is_some() {
                self.shell.focus()?
            } else {
                self.content().focus()?
            }
        }
        Ok(())
    }
    fn cancel_palette_focus(&mut self) {
        self.palette_focus = None;
    }

    pub fn palette_window_lost_focus(&mut self) {
        #[cfg(target_os = "macos")]
        self.preview.clear();
        if !palette_window_active(&self.window) {
            self.permission_authority.borrow_mut().retire_requests();
            self.cancel_palette_focus();
        }
    }

    fn toggle_palette(&mut self) -> AppResult<()> {
        if !self.shell_ready
            || !self.accept_focus
            || self.memory
            || !palette_window_active(&self.window)
        {
            return Ok(());
        }
        if self
            .palette_focus
            .is_some_and(|p| p.started.elapsed() < CALLBACK_TIMEOUT)
        {
            return Ok(());
        }
        self.palette_serial = self.palette_serial.wrapping_add(1);
        let serial = self.palette_serial;
        let proxy = self.proxy.clone();
        let key = self.tabs[self.current()].key();
        // Measure the Shell's previous DOM focus before the native focus moves.
        // Only an exact boolean true opens; false, other values and old replies
        // must never reclaim focus. The callback does not retain a WebView.
        self.shell.evaluate_script_with_callback(
            "window.rustleUi?.togglePalette?.()",
            move |answer| {
                let _ = proxy.send_event(Message::PaletteOpened(serial, answer == "true"));
            },
        )?;
        self.palette_focus = Some(PaletteFocus {
            serial,
            key,
            started: Instant::now(),
        });
        Ok(())
    }

    fn palette_opened(&mut self, serial: u64, opening: bool) -> AppResult<()> {
        let Some(pending) = self.palette_focus.filter(|p| p.serial == serial) else {
            return Ok(());
        };
        self.cancel_palette_focus();
        if opening
            && pending.started.elapsed() < CALLBACK_TIMEOUT
            && pending.key.id == self.active
            && self.key_index(pending.key).is_some()
            && palette_window_active(&self.window)
            && self.accept_focus
        {
            self.shell.focus()?;
            self.shell_js("window.rustleUi?.focus('palette')")?;
        }
        Ok(())
    }

    pub fn native(&mut self, a: Action) -> AppResult<()> {
        self.split_focus_from_responder()?;
        if a != Action::TabPalette {
            self.cancel_palette_focus();
        }
        if matches!(a, Action::FocusAddress | Action::Find) {
            self.set_appearance(false)?;
        }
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
            Action::AddBookmark => self.bookmark_current()?,
            Action::History | Action::Bookmarks | Action::Profiles => {
                if self.in_private() {
                    return self.status("Недоступно в приватной вкладке.");
                }
                if !self.accept_focus {
                    return Ok(());
                }
                self.set_appearance(false)?;
                self.shell.focus()?;
                self.shell_js(match a {
                    Action::History => "openLibrary('history')",
                    Action::Bookmarks => "openLibrary('bookmarks')",
                    _ => "closeLibrary(false);openBrowserProfiles(null)",
                })?;
            }
            #[cfg(target_os = "windows")]
            Action::SplitFocusPeer => {
                if self.accept_focus
                    && self.split_layout().is_some_and(|s| !s.suspended)
                    && let Some(peer) = self.split_peer(self.active)
                {
                    self.select_split_pane(peer, false)?;
                } else {
                    self.native(Action::FocusAddress)?;
                }
            }
            #[cfg(target_os = "windows")]
            Action::SplitFocusDivider => {
                if self.accept_focus
                    && self
                        .split_layout()
                        .is_some_and(|s| s.gutter.is_some() && !s.suspended)
                {
                    self.shell.focus()?;
                    self.shell_js(
                        "document.getElementById('split-gutter')?.focus({preventScroll:true})",
                    )?;
                }
            }
            Action::TabPalette => self.toggle_palette()?,
            Action::Appearance => {
                if self.accept_focus && palette_window_active(&self.window) {
                    self.set_appearance(true)?;
                }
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
            Action::Print => {
                if self.tabs[self.current()].manager.is_none()
                    && self.tabs[self.current()].url() != ABOUT
                    && self.content().web.print().is_err()
                {
                    self.status("Не удалось открыть печать")?;
                }
            }
            Action::Reload => {
                if self.tabs[self.current()].manager.is_some() {
                    return self.library_rows();
                }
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
                if current == ABOUT && self.tabs[i].url() == ABOUT {
                    self.content().load_local_html(start_html(
                        &self.start_html,
                        &self.config,
                        &self.dir,
                        self.tabs[i].private,
                    ))?;
                } else {
                    self.content().reload()?;
                }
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
                if !self.accept_focus || !palette_window_active(&self.window) {
                    return Ok(());
                }
                let (summary, rows) = self.downloads.borrow_mut().menu_snapshot();
                self.tabs_ui()?;
                self.menu
                    .show_downloads(&self.window, summary, &rows, self.layout().shell)?;
            }
            Action::NewWindow => {
                if !self.memory {
                    self.new_window_requested = true;
                }
            }
            Action::NewTab => {
                self.create_tab(SessionTab::default(), true, self.in_private(), false)?
            }
            Action::NewPrivateTab => self.create_tab(SessionTab::default(), true, true, false)?,
            Action::CloseTab => {
                #[cfg(target_os = "macos")]
                if let Some((when, _, _)) = self.closing {
                    self.finish_close(when)?;
                }
                let id = self.start_check.map_or(self.active, |c| c.target);
                self.request_close(id)?;
            }
            Action::ReopenTab => self.reopen()?,
            #[cfg(target_os = "linux")]
            Action::Quit => self.proxy.quit(),
            #[cfg(target_os = "linux")]
            Action::NextTab | Action::PreviousTab => {
                let private = self.in_private();
                let active_space = self.spaces.active;
                let ids = self
                    .tabs
                    .iter()
                    .filter(|t| t.private == private && t.space == active_space)
                    .map(|t| t.id)
                    .collect::<Vec<_>>();
                if ids.len() > 1
                    && let Some(pos) = ids.iter().position(|id| *id == self.active)
                {
                    let next = if a == Action::NextTab {
                        (pos + 1) % ids.len()
                    } else {
                        (pos + ids.len() - 1) % ids.len()
                    };
                    self.select(ids[next], false)?;
                }
            }
        }
        Ok(())
    }
    #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
    fn activate_extension_tab(&self, loading_changed: bool) {
        if !self.in_private()
            && !self.memory
            && let Some(panels) = self.profile.normal_webstore.get().and_then(|st| st.1.get())
        {
            panels.activate(&self.window, &self.content().web, loading_changed);
        }
    }
    pub fn navigate(&mut self, text: &str) -> AppResult<()> {
        let engine = self.tabs[self.current()].private_search.unwrap_or_else(|| {
            SearchEngine::from_name(&self.config.start_page.search_engine).unwrap_or_default()
        });
        let u = match parse_address_with_engine(text, engine) {
            Ok(u) => u,
            Err(e) => return self.status(&e.to_string()),
        };
        let i = self.current();
        if self.tabs[i].manager.take().is_some() {
            self.library_hide()?;
            self.tabs_ui()?;
        }
        self.ai_navigation();
        self.tabs[i].history_skip_load = false;
        self.tabs[i].history_pending = None;
        self.tabs[i].files.borrow_mut().grant(&u);
        #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
        self.activate_extension_tab(false);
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
        #[cfg(target_os = "macos")]
        {
            self.preview.clear();
            if action == "tabPreview" {
                self.preview_tab(&obj);
                return Ok(());
            }
        }
        self.split_focus_from_responder()?;
        let value = obj["value"].as_str().unwrap_or("");
        let id = obj["id"]
            .as_str()
            .filter(|s| s.len() <= 20)
            .and_then(|s| s.parse::<u64>().ok());
        match action {
            "browserTool"
                if palette_window_active(&self.window)
                    && !self.in_private()
                    && id == Some(self.active) =>
            {
                if self.browser_tool(&obj).is_err() {
                    return self.status(
                        "Не удалось выполнить команду. Проверьте настройки и свободное место.",
                    );
                }
            }
            #[cfg(target_os = "macos")]
            "quickHistory" if self.window.is_focused() && !self.in_private() => {
                if let Some(db) = &self.store {
                    let visits = db.list_history(10)?;
                    let mut choices: Vec<Value> = visits
                        .iter()
                        .map(|r| {
                            let host = storage::normalized_host(&r.url).unwrap_or_default();
                            let name = if r.title.is_empty() || r.title.starts_with("http") {
                                host
                            } else {
                                format!(
                                    "{}  ·  {host}",
                                    r.title.chars().take(44).collect::<String>()
                                )
                            };
                            json!(name)
                        })
                        .collect();
                    choices.push(json!("Открыть всю историю…"));
                    if let Some(i) = crate::native_ui::tab_popup(&self.window, &choices)? {
                        if let Some(row) = visits.get(i) {
                            self.navigate(&row.url)?
                        } else if i == visits.len() {
                            self.manager(library::Kind::History)?
                        }
                    }
                }
            }
            #[cfg(target_os = "macos")]
            "tabPopup" if self.window.is_focused() => {
                if let (Some(options), Some(serial)) =
                    (obj["labels"].as_array(), obj["serial"].as_u64())
                {
                    let choice = crate::native_ui::tab_popup(&self.window, options)?;
                    self.shell_js(&format!(
                        "window.rustleUi?.tabChoice?.({serial},{})",
                        json!(choice)
                    ))?;
                }
            }
            "manager" => {
                if let Some(k) = library::Kind::parse(value) {
                    self.manager(k)?;
                }
            }
            "toggleBar" if self.library.managed && !self.in_private() => {
                if let Some(store) = &self.store {
                    store.toggle_bar()?;
                    self.notify_profile(ProfileChange::Bookmarks);
                    self.refresh_bar()?;
                    self.library_rows()?;
                }
            }
            "libraryMore" if self.library.managed => {
                self.library.limit = (self.library.limit + 200).min(storage::MAX_HISTORY);
                self.library_rows()?;
            }
            "saveLink" | "newFolder" => self.edit_link(&obj)?,
            "barOpen" if !self.in_private() => {
                if let Some((url, _, _)) = obj["index"]
                    .as_u64()
                    .and_then(|n| self.library.bar.get(n as usize))
                    .cloned()
                {
                    self.navigate(&url)?
                }
            }
            "tabMedia" => {
                if obj.as_object().is_none_or(|fields| fields.len() != 5)
                    || obj["id"]
                        .as_str()
                        .and_then(crate::tabs::canonical_tab_id)
                        .is_none()
                {
                    return Ok(());
                }
                let Some(i) = id.and_then(|id| self.idx_visible(id)) else {
                    return Ok(());
                };
                let private = self.in_private();
                let t = &mut self.tabs[i];
                if t.busy
                    || t.private != private
                    || obj["document"] != format!("{}:{}", t.generation, t.navigation)
                    || !matches!(t.url().split_once(':'), Some(("https" | "http", _)))
                {
                    return Ok(());
                }
                let op = match obj["op"].as_str() {
                    Some("mute") if t.media.audible => "mute",
                    Some("restore") if t.media.muted => "restore",
                    Some("pip") if t.media.video || t.media.pip => "pip",
                    _ => return Ok(()),
                };
                if let Some(v) = &t.view {
                    #[cfg(target_os = "macos")]
                    if op == "pip" && t.id != self.active && !t.media.pip {
                        t.pip_watch.started = Some(Instant::now());
                    }
                    v.evaluate_script(&format!(
                        "{}('{}');void 0",
                        include_str!("../assets/media.js"),
                        op
                    ))?;
                    t.repaint = true;
                }
            }
            "updates" if self.updates_enabled && !self.in_private() => {
                if crate::updates::command(body) {
                    self.proxy.quit();
                }
            }
            "ready" => {
                if !self.shell_ready {
                    self.shell_ready = true;
                    #[cfg(target_os = "windows")]
                    self.sync_caption();
                    if !self.config.start_page.eva {
                        self.shell_skin()?;
                    }
                    if let Some(prefs) = &self.config.toolbar {
                        self.shell_js(&format!("window.rustleUi?.preferences?.({prefs})"))?;
                    }
                    self.refresh_bar()?;
                    #[cfg(target_os = "macos")]
                    self.refresh_history_menu();
                    println!("Rustle: shell ready");
                }
                self.page()?;
                self.tabs_ui()?;
                self.publish_split_layout(self.split_layout())?;
                self.shell_js("window.rustleUi?.aiState?.(false)")?;
            }
            "navigate" => self.navigate(value)?,
            "reload" => self.native(Action::Reload)?,
            "back" => self.native(Action::Back)?,
            "forward" => self.native(Action::Forward)?,
            #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
            "openExtensions" | "openBitwarden"
                if self.window.is_focused() && !self.in_private() =>
            {
                if !objc2::available!(macos = 15.4) {
                    rfd::MessageDialog::new()
                        .set_description("Для расширений нужна macOS 15.4 или новее")
                        .show();
                    return Ok(());
                }
                let r = self.layout().shell;
                if let Some((x, y)) = crate::extensions::anchor(&obj, r.width, r.height) {
                    if action == "openBitwarden" {
                        crate::extensions::open_bitwarden_desktop();
                    } else if let Some(panels) =
                        self.profile.normal_webstore.get().and_then(|st| st.1.get())
                    {
                        panels.open_menu(&self.window, &self.content().web, (x + r.x, y + r.y));
                    }
                }
            }
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            "openExtensions" if palette_window_active(&self.window) && !self.in_private() => {
                if let Some(at) = crate::local_panel::anchor(&obj, self.layout().shell) {
                    self.panel_menu(at)?;
                }
            }
            "downloads" => self.native(Action::Downloads)?,
            "splitView" => {
                if let Some(command) = crate::split_view::Command::decode(body) {
                    self.split_command(command)?;
                }
            }
            "stopSiteCapture" => {
                if let Some(request) = StopRequest::decode(body) {
                    self.stop_site_capture(request)?;
                }
            }
            "focusContent" => {
                self.cancel_palette_focus();
                self.focus_content()?;
            }
            "find" => self.find(value, 0)?,
            "next" => self.find(value, 1)?,
            "prev" => self.find(value, -1)?,
            "closeFind" => {
                self.find("", 0)?;
                self.shell_js("window.rustleUi?.closeFind()")?;
                self.focus_content()?;
            }
            "newWindow" if new_window_request(body) => self.native(Action::NewWindow)?,
            "browserProfile" if self.catalog.is_some() && !self.in_private() => {
                self.profile_request = ProfileRequest::decode(body);
            }

            "space" => {
                if let Some(command) = spaces::Command::decode(body) {
                    self.space_command(command)?;
                }
            }
            "newTab" => self.native(Action::NewTab)?,
            "newPrivateTab" => self.native(Action::NewPrivateTab)?,
            "libraryList" => {
                self.set_appearance(false)?;
                if let Some(k) = library::Kind::parse(obj["kind"].as_str().unwrap_or_default()) {
                    self.library_show(k)?;
                }
            }
            "libraryClose" if !self.library.managed => self.library_hide()?,
            "bookmarkCurrent" => self.bookmark_current()?,
            "bookmarkRemove" => self.bookmark_remove(obj["id"].as_str().unwrap_or_default())?,
            "libraryOpen" => {
                if let Some(k) = library::Kind::parse(obj["kind"].as_str().unwrap_or_default()) {
                    self.library_open_row(k, obj["id"].as_str().unwrap_or_default())?;
                }
            }
            "bookmarkImport" => self.pick_library_file(library::Transfer::Import)?,
            "bookmarkImportApply" | "bookmarkImportCancel" => self.bookmark_import_decide(body)?,
            "bookmarkExport" => self.pick_library_file(library::Transfer::Export)?,
            "reopenTab" => self.native(Action::ReopenTab)?,
            "selectTab" => {
                // Only a palette activation is scoped to the current privacy
                // mode. Leaving source out keeps existing tab strip navigation.
                let id = if obj.get("source").is_none() {
                    id
                } else {
                    palette_selection(body, &self.tabs, self.in_private())
                };
                if let Some(id) = id.filter(|&id| self.idx_visible(id).is_some()) {
                    self.cancel_palette_focus();
                    self.select(id, false)?;
                }
            }
            "moveTab" => {
                if let Some(request) = TabMove::parse(body) {
                    self.move_tab(request)?;
                }
            }
            "tabGroup" => {
                if let Some(request) = GroupCommand::parse(body) {
                    self.change_group(request)?;
                }
            }
            "setTabPinned" => {
                if let (Some(id), Some(pinned)) = (id, obj["pinned"].as_bool()) {
                    self.set_tab_pinned(id, pinned)?;
                }
            }
            "closeTab" => {
                if let Some(id) = id {
                    self.request_close(id)?;
                }
            }
            #[cfg(target_os = "macos")]
            "dragWindow" if self.window_controls() => match (obj.get("dx"), obj.get("dy")) {
                (None, None) => {
                    self.drag_origin = self
                        .window
                        .outer_position()
                        .ok()
                        .map(|p| p.to_logical(self.window.scale_factor()));
                }
                (Some(x), Some(y)) => {
                    if let (Some(origin), Some(dx), Some(dy)) =
                        (self.drag_origin, x.as_f64(), y.as_f64())
                        && dx.abs() <= 32768.
                        && dy.abs() <= 32768.
                    {
                        // Hand off once, after the shell's drag threshold. AppKit
                        // owns edge tiling and the rest of the gesture.
                        if crate::native_ui::drag_if_pressed(&self.window) {
                            self.drag_origin = None;
                            return Ok(());
                        }
                        self.window
                            .set_outer_position(tao::dpi::LogicalPosition::new(
                                origin.x + dx,
                                origin.y + dy,
                            ));
                    }
                }
                _ => {}
            },
            #[cfg(target_os = "macos")]
            "zoomWindow" if self.window_controls() => {
                self.window.set_maximized(!self.window.is_maximized())
            }
            #[cfg(target_os = "windows")]
            "dragWindow" | "zoomWindow" | "minimizeWindow" | "closeWindow"
                if self.caption.0
                    && self.config.placement == TabPlacement::Top
                    && self.window.fullscreen().is_none() =>
            {
                let Ok(WindowWire { v: 1, action }) = serde_json::from_str(body) else {
                    return Ok(());
                };
                match action {
                    WindowAction::Drag => {
                        crate::native_ui::drag_if_pressed(&self.window);
                    }
                    WindowAction::Zoom => self.window.set_maximized(!self.window.is_maximized()),
                    WindowAction::Minimize => self.window.set_minimized(true),
                    WindowAction::Close => crate::native_ui::close_from_caption(&self.window)?,
                    _ => {}
                }
            }
            "placement" => self.set_placement(value)?,
            "startPageSettings" => self.set_start_page(&obj)?,
            "pickWallpaper" => self.pick_wallpaper()?,
            "permissionPanel" => {
                let open = obj["open"] == true
                    && !self.appearance
                    && self.site_permissions_snapshot().is_some();
                if open != self.permissions_open {
                    self.permissions_open = open;
                    self.resize()?;
                }
            }
            "openAppearance" => self.set_appearance(true)?,
            "closeAppearance" => {
                self.set_appearance(false)?;
                if obj["focus"] != false {
                    self.focus_content()?;
                }
            }
            "siteSettings" => self.set_site(&obj)?,
            "aiToggle" => {
                self.set_appearance(false)?;
                self.ai_toggle()?;
            }
            "adblockSite" => self.set_adblock_site(&obj)?,
            "adblockToggle" => self.set_adblock_layer(&obj)?,
            "adblockRefresh" if !self.in_private() => {
                self.blocker.borrow_mut().refresh();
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
        let (i, _) = self.sync_url(i)?;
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
        self.blocker
            .borrow_mut()
            .set_allow(store.adblock_allowlist()?);
        self.notify_profile(ProfileChange::Blocker);
        if disabled {
            // A changed allowlist detaches incompatible lists and scripts
            // synchronously. Do not wait for the next subscription refresh.
            self.pending_blocker_reload = None;
            self.blocker_updated()?;
            self.ai_navigation();
            self.tabs[i].history_skip_load = true;
            self.tabs[i].history_pending = None;
            #[cfg(target_os = "macos")]
            if self.content().reload_from_origin() {
                return Ok(());
            }
            self.content().reload()?;
            return Ok(());
        }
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
            #[cfg(not(target_os = "linux"))]
            Some("scriptlets") => &mut cfg.adblock_scriptlets,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Some("youtube") => &mut cfg.adblock_youtube,
            Some("sponsor") => &mut cfg.adblock_sponsor,
            _ => return Ok(()),
        };
        if *slot == enabled {
            return Ok(());
        }
        *slot = enabled;
        self.save_profile_config(&cfg)?;
        self.config = cfg;
        self.notify_profile(ProfileChange::Config);
        if obj["layer"] == "sponsor" {
            self.update_sponsor();
            return self.tabs_ui();
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if obj["layer"] == "youtube" {
            // The built-in filter is available before subscriptions finish.
            // Never reload an unrelated tab just to update this preference.
            self.blocker_updated()?;
            if host(self.tabs[self.current()].url()).is_some_and(|h| {
                crate::blocker::YOUTUBE_HOSTS.contains(&h.as_str())
                    && !self.blocker.borrow().excluded(&h)
            }) {
                self.native(Action::Reload)?;
            }
            return Ok(());
        }
        self.request_blocker_reload();
        self.blocker_updated()
    }
    fn update_sponsor(&mut self) {
        self.sponsor.update(
            &mut self.tabs,
            &self.blocker.borrow(),
            self.config.adblock_sponsor,
        );
    }

    fn request_blocker_reload(&mut self) {
        let t = &self.tabs[self.current()];
        self.pending_blocker_reload =
            backend::is_network(t.url()).then(|| (t.key(), t.url().to_owned()));
    }
    pub(crate) fn blocker_updated(&mut self) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        {
            self.estimate = None;
        }
        for t in &mut self.tabs {
            if let Some(v) = &mut t.view {
                t.blocker_applied = allow_platform_blocker(t.private)
                    && apply_blocker(&self.blocker.borrow(), &self.config, v);
            }
        }
        self.tabs_ui()?;
        if self.blocker.borrow().usable()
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
            || !self.blocker.borrow().usable()
            || !t.blocker_applied
            || t.busy
            || host(t.url()).is_none_or(|h| self.blocker.borrow().excluded(&h))
        {
            return Ok(());
        }
        let rev = self.blocker.borrow().revision();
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
            window: self.proxy.instance(),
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
            && self.blocker.borrow().usable()
            && self.blocker.borrow().revision() == token.revision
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
        let _ = self.blocker.borrow().estimate(token.clone(), candidates);
        Ok(())
    }

    fn sync_url(&mut self, i: usize) -> AppResult<(usize, bool)> {
        let t = &mut self.tabs[i];
        let Some(v) = &t.view else {
            return Ok((i, false));
        };
        let raw = v.url()?;
        if raw == ABOUT && t.busy && t.url() != ABOUT {
            return Ok((i, false));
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
            return Ok((i, false));
        };
        if t.state.url == canonical {
            return Ok((i, false));
        }
        // A same-document route may have no Started/Finished events.
        // Queue it for the same validated metadata commit as an ordinary visit.
        let route = !t.private
            && !t.busy
            && !t.history_skip_load
            && t.key().id == self.active
            && canonical
                .as_ref()
                .is_some_and(|next| history_route(t.url(), next));
        t.state.url = canonical;
        t.navigation = t.navigation.wrapping_add(1);
        t.reset_document();
        if route {
            t.history_pending = Some((t.navigation, t.url().to_owned()));
        }
        t.pending_scroll = None;
        if !t.private {
            self.dirty = true;
        }
        self.refresh_site(i)?;
        // A local file or start page cannot keep a site's pin. Callers
        // must follow the same tab even when its position changed.
        let i = if self.tabs[i].state.pinned && !self.tabs[i].can_pin() {
            self.move_to_pin_boundary(i, false)
        } else {
            i
        };
        Ok((i, true))
    }
    pub(crate) fn start_pending(&self) -> bool {
        self.start_check.is_some() || self.opening_start.is_some()
    }
    fn wait_for_start(&mut self, backdrop: Option<ViewKey>) {
        let t = &self.tabs[self.current()];
        self.opening_start = Some(OpeningStart {
            target: t.key(),
            backdrop,
            since: Instant::now(),
        });
        if backdrop.is_none() {
            let mode = palette(&self.config);
            let dark = mode == "dark"
                || (mode == "system" && self.window.theme() == tao::window::Theme::Dark);
            let tone = if !t.private
                && !(dark && self.config.start_page.wallpaper() == "porcelain")
                && matches!(
                    self.config.start_page.wallpaper(),
                    "white" | "porcelain" | "tokyo"
                ) {
                255
            } else {
                9
            };
            self.window
                .set_background_color(Some((tone, tone, tone, 255)));
        }
    }
    fn reveal_start(&mut self, key: ViewKey) -> AppResult<()> {
        if self.opening_start.is_some_and(|o| o.target == key) {
            self.opening_start = None;
            self.resize()?;
        }
        Ok(())
    }
    fn page_event(&mut self, key: ViewKey, started: bool, event_url: &str) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        self.preview.clear();
        let Some(i) = self.key_index(key) else {
            return Ok(());
        };
        if key.id == self.active && event_url != ABOUT {
            #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
            self.activate_extension_tab(true);
            self.set_appearance(false)?;
        }
        let (i, _) = self.sync_url(i)?;
        if self.opening_start.is_some_and(|o| o.target == key) && (!started || event_url != ABOUT) {
            if event_url == ABOUT && cfg!(target_os = "macos") {
                #[cfg(target_os = "macos")]
                self.content().after_start_frame(key, self.proxy.clone());
            } else {
                self.reveal_start(key)?;
            }
        }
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
        if started {
            t.sponsor_id = None;
        }
        t.busy = started && event_url != ABOUT;
        t.loading_since = Instant::now();
        t.pending = None;
        t.repaint = true;
        if started {
            #[cfg(target_os = "macos")]
            {
                t.pip_watch = Default::default();
            }
            t.media = Default::default();
            t.history_pending = None;
        } else if event_url == ABOUT {
            if t.url() == ABOUT {
                let mut payload = start_settings(&self.config);
                if let Some(engine) = t.private_search {
                    payload["search_engine"] = json!(engine.name());
                }
                let _ = v.evaluate_script(&format!("window.rustleStartPage?.apply?.({payload})"));
            }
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
        #[cfg(target_os = "macos")]
        if !started
            && let Some((when, _, next)) = self.closing
            && key == next
        {
            v.after_frame(key, self.proxy.clone(), Some(when));
        }
        if key.id == self.active {
            #[cfg(target_os = "macos")]
            if started {
                self.estimate = None;
            }
            self.page()?;
            self.status(if started && event_url != ABOUT {
                "Загрузка…"
            } else {
                ""
            })?;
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
        t.media_check = Instant::now();
        t.idle_poll = None;
        // Return no metadata on a veto; no values from a form leave the document.
        let capture = include_str!("../assets/metadata.js");
        let guarded;
        let script = if offload && t.url() == ABOUT {
            // A start page has no network metadata to persist. Require an
            // explicit acknowledgement from the same check used for reuse.
            PRISTINE_START
        } else if offload {
            let guard =
                if cfg!(target_os = "macos") && t.url().starts_with("https://www.youtube.com/") {
                    include_str!("../assets/youtube-cold.js")
                } else {
                    include_str!("../assets/cold-safe.js")
                };
            guarded = format!("({guard}) && ({capture})");
            &guarded
        } else {
            capture
        };
        v.evaluate_script_with_callback(script, move |data| {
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
        let (i, navigation_changed) = self.sync_url(i)?;
        let mut refresh_icons = false;
        let mut update = navigation_changed;
        let mut valid_capture = false;
        if let Ok(data) = serde_json::from_str::<Value>(message) {
            #[cfg(target_os = "macos")]
            if data["youtubeBlocked"] == true && data["url"].as_str() == Some(self.tabs[i].url()) {
                self.offer_youtube(key)?;
            }
            let t = &mut self.tabs[i];
            if data["url"].as_str() == Some(t.url()) {
                let media = <crate::tabs::Media as serde::Deserialize>::deserialize(&data)
                    .unwrap_or_default();
                #[cfg(target_os = "macos")]
                if media.pip && !t.media.pip && t.id != self.active {
                    t.pip_watch.started = Some(Instant::now());
                }
                if t.media != media {
                    t.media = media;
                    update = true;
                }
                let title = clip_title(data["title"].as_str().unwrap_or_default());
                let icon = icon_png(data["icon"].as_str().unwrap_or_default());
                if title != t.state.title || icon != t.icon {
                    if t.state.title != title && !t.private {
                        self.dirty = true;
                    }
                    t.state.title = title;
                    if !t.private
                        && t.icon != icon
                        && let Some(png) = &icon
                        && let Some(db) = &self.store
                    {
                        refresh_icons = db.cache_bookmark_icon(t.url(), png).unwrap_or(false);
                    }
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
                        } else if cfg!(target_os = "macos")
                            && key.id == self.active
                            && !update
                            && !t.busy
                            && !t.repaint
                            && t.url() != ABOUT
                            && !t.url().starts_with("file:")
                            && t.loading_since.elapsed() >= Duration::from_secs(3)
                            && data["ready"].as_bool() == Some(true)
                        {
                            // Keep native URL/history and title notifications at
                            // full speed. Only unchanged page JS backs off.
                            t.idle_poll = Some(p.started + Duration::from_secs(1));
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
                    #[cfg(target_os = "macos")]
                    self.refresh_history_menu();
                    update = true;
                }
            }
        }
        if p.offload {
            if !navigation_changed
                && self.tabs[i].accepts_offload(p.started, message, valid_capture)
            {
                self.release_if_due(i)?;
            } else if key.id != self.active {
                self.tabs[i].inactive_since = Instant::now();
            }
        }
        #[cfg(target_os = "macos")]
        if p.offload {
            self.budget.done(key);
        }
        if refresh_icons {
            self.publish_bar()?;
        }
        if update {
            if key.id == self.active {
                self.page()?;
                self.library_rows()?;
            }
            self.queue_tabs_refresh()?;
        }
        Ok(())
    }
    // Check again after the asynchronous metadata read. Neither a stale
    // callback nor a missing response should cause a renderer to be dropped.
    fn cold_due(&self, t: &Tab) -> bool {
        #[cfg(target_os = "macos")]
        if self.closing.is_some_and(|(_, _, next)| next == t.key()) {
            return false;
        }
        let delay = self.config.inactivity_seconds;
        #[cfg(target_os = "macos")]
        let delay = if self.budget.manual(t.key()) {
            1
        } else {
            self.budget.delay(delay, t.space != self.spaces.active)
        };
        if t.id == self.active
            || !t.eligible(delay)
            || self
                .opening_start
                .is_some_and(|o| o.backdrop == Some(t.key()))
            || t.state.pinned
            || t.manager.is_some()
            || t.pending_scroll.is_some()
            || self.split_protects(t.key())
            || self.downloads.borrow().is_transfer_active(t.key())
        {
            return false;
        }
        let Some(view) = &t.view else {
            return false;
        };
        if t.url() == ABOUT {
            return cfg!(target_os = "macos")
                && t.navigation == 0
                && !self.start_pending()
                && view.can_transfer_start();
        }
        if !backend::is_network(t.url()) {
            return false;
        }
        #[cfg(target_os = "macos")]
        if !view.first_network_document()
            || view
                .capture_document()
                .is_none_or(|(key, _, url)| key != t.key() || url != t.url())
            || [CaptureKind::Camera, CaptureKind::Microphone]
                .into_iter()
                .any(|kind| {
                    !matches!(
                        view.capture_state(kind).capture,
                        site_permissions::Capture::None
                    )
                })
        {
            return false;
        }
        !view.can_go_forward().unwrap_or(true) && !view.can_go_back().unwrap_or(true)
    }

    fn release_if_due(&mut self, i: usize) -> AppResult<()> {
        if self.split_protects(self.tabs[i].key()) {
            return Ok(());
        }
        if self.cold_due(&self.tabs[i]) {
            self.tabs[i].release();
            self.dirty = true;
            self.tabs_ui()?;
            self.save()?;
        }
        Ok(())
    }
    pub fn tick(&mut self) -> AppResult<()> {
        #[cfg(target_os = "macos")]
        for t in &mut self.tabs {
            if t.id == self.active || t.busy {
                continue;
            }
            let Some(view) = &t.view else {
                continue;
            };
            let Some(started) = t.pip_watch.started else {
                continue;
            };
            if !t.pip_watch.visible && started.elapsed() > Duration::from_secs(5) {
                t.pip_watch = Default::default();
                continue;
            }
            if t.pip_watch
                .pending
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
            {
                continue;
            }
            let stamp = Instant::now();
            t.pip_watch.pending = Some(stamp);
            view.watch_pip(t.key(), t.navigation, stamp, self.proxy.clone());
        }
        #[cfg(target_os = "macos")]
        if let Some((start, _, _)) = self.closing
            && start.elapsed() >= Duration::from_millis(500)
        {
            self.finish_close(start)?;
        }
        #[cfg(target_os = "macos")]
        if let Some(message) = self.browser_prompt.poll(
            &self.window,
            self.layout(),
            self.shell_ready && !self.in_private(),
        ) {
            self.status(message)?;
        }
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        self.panel_tick();
        #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
        if let Some(panels) = self.profile.normal_webstore.get().and_then(|st| st.1.get()) {
            let web = (!self.in_private()).then(|| &self.content().web);
            panels.poll_menu(&self.window, web);
            panels.tick(&self.window, web);
        }
        if self.updates_enabled
            && self.shell_ready
            && !self.in_private()
            && let Some(info) = crate::updates::snapshot()
            && self.last_update.as_ref() != Some(&info)
        {
            self.shell_js(&format!("window.rustleUi?.updateInfo?.({info})"))?;
            self.last_update = Some(info);
        }
        self.sync_profile()?;
        self.split_focus_from_responder()?;
        if let Some(check) = self
            .start_check
            .filter(|c| c.since.elapsed() >= Duration::from_millis(250))
        {
            self.start_checked(check.since, false)?;
        }
        // Don't strand the active view if the platform drops a load event.
        if let Some(o) = self.opening_start.filter(|o| o.expired()) {
            self.reveal_start(o.target)?;
        }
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
                    #[cfg(target_os = "macos")]
                    self.budget.done(self.tabs[i].key());
                    self.tabs[i].inactive_since = Instant::now();
                }
            }
        }
        let current = self.current();
        let (current, changed) = self.sync_url(current)?;
        if changed {
            if !self.review_landing(self.tabs[current].key(), self.tabs[current].url()) {
                self.ai_invalidate("Адрес документа изменился. Сформируйте предпросмотр заново.");
            }
            self.page()?;
            self.tabs_ui()?;
        }
        self.page()?;
        self.refresh_site_permissions()?;
        if self.tabs[current].metadata_due(Instant::now()) {
            self.request_metadata(current, false)?;
        }
        #[cfg(target_os = "macos")]
        {
            self.sample_blocker()?;
            self.budget.update(&self.tabs, self.active);
        }
        if let Some((i, _)) = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.pending.is_none() && self.cold_due(t))
            .min_by_key(|(_, t)| {
                (
                    cfg!(target_os = "macos") && t.space == self.spaces.active,
                    t.inactive_since,
                )
            })
        {
            let (i, _) = self.sync_url(i)?;
            if self.cold_due(&self.tabs[i]) {
                self.request_metadata(i, true)?;
            }
        } else if let Some(i) = self.tabs.iter().position(|t| {
            t.id != self.active
                && t.view.is_some()
                && t.pending.is_none()
                && (t.repaint
                    || ((t.media.playing || t.media.pip)
                        && t.media_check.elapsed() >= Duration::from_secs(2)))
        }) {
            let (i, changed) = self.sync_url(i)?;
            if changed {
                self.tabs_ui()?;
            }
            self.request_metadata(i, false)?;
        }
        self.update_sponsor();
        self.compare_tick()?;
        if self.dirty && !self.in_private() && self.last_save.elapsed() >= Duration::from_secs(1) {
            self.save()?;
        }
        Ok(())
    }
    pub fn message(&mut self, m: &Message) -> AppResult<()> {
        #[cfg(target_os = "linux")]
        if matches!(m, Message::GtkAllocated) {
            return self.window_resized();
        }
        self.sync_profile()?;
        if self.memory
            && !matches!(
                m,
                Message::Shell(_) | Message::Page(..) | Message::Title(_) | Message::Metadata(..)
            )
        {
            return Ok(());
        }
        if matches!(
            m,
            Message::Page(..)
                | Message::Popup(..)
                | Message::Appearance(_)
                | Message::SearchChoice(..)
                | Message::AiShell(_)
                | Message::AiCaptured(..)
                | Message::AiValidate(..)
                | Message::CompareReply(..)
                | Message::AiWorker(..)
                | Message::AgentReply(..)
                | Message::FindResult(..)
                | Message::PaletteOpened(..)
        ) {
            self.split_focus_from_responder()?;
        }
        #[cfg(target_os = "macos")]
        if matches!(m, Message::CaptureStopped(_)) {
            self.split_focus_from_responder()?;
        }
        match m {
            Message::Shell(body) => self.shell_command(body)?,
            #[cfg(target_os = "macos")]
            Message::PageSize(key, address, size, retry) => {
                self.page_size(*key, address, size, *retry)?
            }
            #[cfg(target_os = "macos")]
            Message::ShotDone(ok) => self.status(if *ok {
                "PNG сохранён в загрузках"
            } else {
                "Не удалось сохранить снимок"
            })?,
            // An intercepted navigation is only a request to show trusted UI.
            // Never honor it for a remote page, an inactive view or a private tab.
            Message::Appearance(key)
                if key.id == self.active
                    && self.key_index(*key).is_some()
                    && self.tabs[self.current()].url() == ABOUT
                    && self.content().url()? == ABOUT
                    && !self.in_private() =>
            {
                self.set_appearance(!self.appearance)?
            }

            Message::Suggest(key, route) => self.suggest(*key, route),
            Message::Suggestions(key, serial, rows) => {
                self.show_suggestions(*key, *serial, rows)?
            }
            Message::SearchChoice(key, engine)
                if key.id == self.active
                    && self.key_index(*key).is_some()
                    && self.tabs[self.current()].url() == ABOUT
                    && self.content().url()? == ABOUT =>
            {
                let i = self.current();
                if self.tabs[i].private {
                    self.tabs[i].private_search = Some(*engine);
                } else if self.config.start_page.search_engine != engine.name() {
                    self.set_start_page(&json!({"search_engine":engine.name()}))?;
                    if self.config.start_page.search_engine != engine.name() {
                        self.push_start_page_to_blank_tabs(false)?;
                    }
                }
            }
            Message::Wallpaper(bytes) => self.wallpaper_ready(bytes.as_deref())?,
            Message::AiShell(body) => self.ai_command(body)?,
            Message::LibraryIo(serial, result) => self.library_io(*serial, result)?,
            Message::AiCaptured(id, raw) => self.ai_capture_result(*id, raw)?,
            Message::AiValidate(id, raw) => self.ai_validate_result(*id, raw)?,
            Message::CompareReply(tag, raw) => self.compare_reply(*tag, raw.as_deref())?,
            Message::AgentReply(key, phase, result) => self.review_reply(*key, *phase, result)?,
            Message::AiWorker(id, event) => {
                let parsed = self.review_completion(*id, event);
                if let Some(ui) = self.ai.event(*id, event) {
                    self.ai_event(ui)?;
                }
                self.review_finished(*id, event, parsed)?;
            }
            #[cfg(target_os = "macos")]
            Message::BlockerCandidates(token, data) => self.estimate_candidates(token, data)?,
            #[cfg(target_os = "macos")]
            Message::BlockerEstimate(token, rows) => {
                if self.accept_estimate(token) {
                    if let Some((_, slot, _)) = &mut self.estimate {
                        *slot = Some(rows.len());
                        self.rule_matches.clone_from(rows);
                    }
                    self.tabs_ui()?;
                }
            }
            #[cfg(target_os = "macos")]
            Message::RecentPage(url) if self.window.is_focused() && !self.in_private() => {
                self.navigate(url)?
            }
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            Message::PanelChoice(choice) => self.panel_choice(choice)?,
            Message::Native(a) => self.native(*a)?,
            Message::PaletteOpened(serial, opening) => self.palette_opened(*serial, *opening)?,
            #[cfg(target_os = "windows")]
            Message::ContentFocused(k) if self.split_protects(*k) => {
                self.split_focus_from_responder()?;
            }
            #[cfg(target_os = "windows")]
            Message::NativeFrom(k, a) if self.key_index(*k).is_some() => {
                // A controller accelerator can race the queued GotFocus message.
                self.split_focus_from_responder()?;
                if k.id == self.active {
                    self.native(*a)?;
                }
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
            #[cfg(target_os = "macos")]
            Message::OpenTelegram(key, url) => self.offer_app(*key, url)?,
            Message::Page(k, started, url) => {
                self.page_event(*k, *started, url)?;
                #[cfg(target_os = "macos")]
                if !started && url.starts_with("https://") {
                    self.offer_app(*k, url)?;
                }
            }
            #[cfg(target_os = "macos")]
            Message::StartPainted(key) => self.reveal_start(*key)?,
            #[cfg(target_os = "macos")]
            Message::CloseFrame(key, when) => {
                if let Some((start, _, next)) = self.closing
                    && start == *when
                    && next == *key
                    && let Some(i) = self.key_index(next)
                    && !self.tabs[i].busy
                    && let Some(view) = &self.tabs[i].view
                {
                    view.wait_for_composite(start, self.proxy.clone());
                }
            }
            #[cfg(target_os = "macos")]
            Message::ClosePainted(when) => self.finish_close(*when)?,
            #[cfg(target_os = "macos")]
            Message::PipSample(key, navigation, stamp, state) => {
                if let Some(i) = self.key_index(*key)
                    && self.active != key.id
                    && self.tabs[i].navigation == *navigation
                    && self.tabs[i].pip_watch.pending == Some(*stamp)
                    && !self.tabs[i].busy
                {
                    let watch = &mut self.tabs[i].pip_watch;
                    watch.pending = None;
                    let was_visible = watch.visible;
                    watch.visible = *state == "pip";
                    if was_visible && !watch.visible {
                        *watch = Default::default();
                        if *state == "return"
                            && self.tabs[i].private == self.in_private()
                            && self.tab_visible(&self.tabs[i])
                            && self.split.borrow().is_none()
                        {
                            self.select(key.id, false)?;
                        } else {
                            self.resize()?;
                        }
                    } else if !was_visible && watch.visible {
                        self.resize()?;
                    }
                }
            }
            Message::StartChecked(stamp, clear) => self.start_checked(*stamp, *clear)?,
            Message::Title(k) => {
                if let Some(i) = self.key_index(*k) {
                    self.tabs[i].repaint = true;
                }
            }
            // The native callbacks already applied one owning window's journal
            // rules. A background/completed renderer need not still be active.
            Message::DownloadChanged if !self.in_private() => self.queue_tabs_refresh()?,
            Message::FlushTabs if self.refresh_queued.get() => self.tabs_ui()?,
            #[cfg(target_os = "macos")]
            Message::CaptureStopped(receipt) => self.site_capture_completed(*receipt)?,
            Message::FindResult(k, n, s)
                if k.id == self.active
                    && self.key_index(*k).is_some()
                    && *n == self.find_revision =>
            {
                self.shell_js(&format!("window.rustleUi?.matches({})", quoted(s)))?;
            }
            #[cfg(target_os = "macos")]
            Message::CacheSize(id, request, size, cleared)
                if self.appearance && !self.in_private() && self.active == *id =>
            {
                self.shell_js(&format!(
                    "window.rustleUi.cacheSize('{id}',{request},{},{cleared})",
                    serde_json::json!(size)
                ))?;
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
    #[test]
    fn caption_commands_have_no_window_or_url_parameter() {
        for action in ["closeWindow", "minimizeWindow", "zoomWindow", "dragWindow"] {
            let mut request = serde_json::json!({"v":1,"action":action});
            assert!(serde_json::from_value::<super::WindowWire>(request.clone()).is_ok());
            request["windowId"] = serde_json::json!("2");
            assert!(serde_json::from_value::<super::WindowWire>(request).is_err());
        }
    }
    #[test]
    fn window_command_is_shell_v1_without_targets_or_extra_fields() {
        use super::new_window_request;
        assert!(new_window_request(r#"{"v":1,"action":"newWindow"}"#));
        assert!(new_window_request(r#"{ "action": "newWindow", "v": 1 }"#));
        for body in [
            r#"{"v":2,"action":"newWindow"}"#,
            r#"{"v":1,"action":"newWindow","private":true}"#,
            r#"{"v":1,"action":"newWindow","windowId":"1"}"#,
            r#"{"v":1,"action":"newWindow","url":"http://127.0.0.1"}"#,
            r#"{"v":1,"action":"newWindow","action":"newWindow"}"#,
            r#"{"v":1,"v":1,"action":"newWindow"}"#,
            r#"{"action":"newWindow"}"#,
            r#"{"v":1,"action":"closeWindow"}"#,
        ] {
            assert!(!new_window_request(body), "{body}");
        }
    }

    #[test]
    fn palette_host_is_bare_canonical_and_mode_scoped() {
        use super::{SessionTab, Tab, palette_host};

        let row = |url: &str, private| {
            let mut t = Tab::new(
                1,
                SessionTab {
                    url: Some(url.into()),
                    ..Default::default()
                },
            );
            t.private = private;
            t
        };
        for (url, want) in [
            (
                "https://EXAMPLE.org.:1234/private/path?secret=x#part",
                Some("example.org"),
            ),
            ("http://bücher.example/page", Some("xn--bcher-kva.example")),
            ("http://[2001:db8::7]:4321/", Some("[2001:db8::7]")),
            ("http://127.0.0.1:8000/", Some("127.0.0.1")),
            ("file:///tmp/private", None),
            ("about:blank", None),
            ("https://name:password@example.org/", None),
            ("https://example.org%2fsecret/", None),
        ] {
            let normal = row(url, false);
            let private = row(url, true);
            assert_eq!(palette_host(&normal, false).as_deref(), want, "{url}");
            assert_eq!(palette_host(&private, true).as_deref(), want, "{url}");
            assert!(palette_host(&private, false).is_none(), "{url}");
            assert!(palette_host(&normal, true).is_none(), "{url}");
        }
        let label = "a".repeat(63);
        let too_long = format!("https://{label}.{label}.{label}.{label}/");
        assert!(palette_host(&row(&too_long, false), false).is_none());
    }

    use super::*;
    #[test]
    fn site_symbols_use_exact_domains() {
        assert_eq!(tab_symbol(Some("www.google.com")), "google");
        assert_eq!(tab_symbol(Some("google.com.example.org")), "G");
        assert_eq!(tab_symbol(Some("duckduckgo.com")), "duck");
        assert_eq!(tab_symbol(None), "rustle");
    }
    #[test]
    fn only_the_selected_photo_and_style_reach_a_blank_tab() {
        let mut config = Config::default();
        let css = include_str!("../assets/day-start.css");
        let render = |cfg: &Config, private| {
            start_html(&OnceCell::new(), cfg, std::path::Path::new("."), private).to_owned()
        };
        let alpine = STANDARD.encode(include_bytes!("../assets/porcelain.jpg"));
        let city = STANDARD.encode(include_bytes!("../assets/tokyo.jpg"));
        assert_eq!(start_settings(&config)["theme"], "system");
        let peak = STANDARD.encode(include_bytes!("../assets/mountains.jpg"));
        assert!(render(&config, false).contains(&peak));
        assert!(!render(&config, true).contains(&peak));
        config.start_page.merge_from_json(&json!({"eva":true}));
        let eva = render(&config, false);
        assert!(!eva.contains(css) && !eva.contains(&alpine) && !eva.contains(&city));
        let night = include_str!("../assets/night.svg");
        let edge = include_str!("../assets/edge.svg");
        assert!(!eva.contains(night) && !eva.contains(edge));
        for (skin, selected, other) in [("night", night, edge), ("edge", edge, night)] {
            config.start_page.merge_from_json(&json!({"skin":skin}));
            let page = render(&config, false);
            assert!(page.contains(selected) && !page.contains(other) && !page.contains(css));
            assert!(page.contains(include_str!("../assets/neon-start.css")));
            assert!(!render(&config, true).contains(selected));
        }
        for (skin, selected, other) in [("porcelain", &alpine, &city), ("tokyo", &city, &alpine)] {
            config.start_page.merge_from_json(&json!({"skin":skin}));
            let page = render(&config, false);
            assert!(page.contains(css) && page.contains(selected) && !page.contains(other));
            assert!(!page.contains(include_str!("../assets/eva.svg")));
            assert!(page.contains(r#"<body data-surface="content" data-start='"#));
            assert!(page.encode_utf16().count() * 2 < 2 * 1024 * 1024);
            let private = render(&config, true);
            assert!(!private.contains(css) && !private.contains(selected));
            config
                .start_page
                .merge_from_json(&json!({"wallpaper":"minimal"}));
            let plain = render(&config, false);
            assert!(plain.contains(css) && !plain.contains(selected) && !plain.contains(&peak));
        }
    }

    #[test]
    fn first_frame_settings_round_trip_as_data() {
        let mut config = Config::default();
        config.start_page.tiles[0].title = "A' &amp; </body><b>test</b>".into();
        config.start_page.eva = false;
        let cache = OnceCell::new();
        let html = start_html(&cache, &config, std::path::Path::new("."), false);
        let parsed = scraper::Html::parse_document(html);
        let body = scraper::Selector::parse("body").unwrap();
        let data = parsed
            .select(&body)
            .next()
            .unwrap()
            .value()
            .attr("data-start")
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(data).unwrap(),
            start_settings(&config)
        );
        assert!(!html.contains("</body><b>test"));
    }
    #[test]
    fn private_start_never_reads_the_custom_page_cache() {
        let mut config = Config::default();
        config
            .start_page
            .merge_from_json(&json!({"wallpaper":"custom"}));
        let cache = OnceCell::from("personal".to_owned());
        let dir = std::path::Path::new(".");
        assert_eq!(start_html(&cache, &config, dir, false), "personal");
        let private = start_html(&cache, &config, dir, true);
        assert!(private.contains("data-private=\"true\""));
        assert!(private.contains("data-wallpaper=\"minimal\""));
        assert!(!private.contains("personal"));
        assert!(!private.contains("data-start="));
    }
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
