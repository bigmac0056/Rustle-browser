//! Native capability boundary: ONLY the embedded shell registers a command channel.
#[cfg(target_os = "linux")]
#[path = "backend_gtk.rs"]
mod gtk_host;
#[cfg(target_os = "linux")]
pub(crate) use gtk_host::GtkHost;
#[cfg(all(target_os = "linux", debug_assertions, not(test)))]
pub(crate) use gtk_host::split_fixture;

use crate::WindowProxy;
use crate::{
    Message,
    downloads::Downloads,
    site_permissions::{self, CaptureKind, Reading},
    tabs::ViewKey,
};
use rustle_core::{Bounds, BrowserEngine, Surface, TabView};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use tao::window::Window;
use url::Url;
use wry::{
    NewWindowResponse, PermissionResponse, Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

fn shell_html() -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut html = include_str!("../assets/shell.html").to_owned();
    #[cfg(any(
        target_os = "windows",
        target_os = "linux",
        all(target_os = "macos", feature = "macos-bitwarden")
    ))]
    {
        html = html.replacen(r#"id="extensions" hidden"#, r#"id="extensions""#, 1);
    }
    #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
    if objc2::available!(macos = 15.4) {
        html = html.replacen(r#"id="vault-key" hidden"#, r#"id="vault-key""#, 1);
    }
    #[cfg(target_os = "windows")]
    {
        html = html.replacen(
            r#"<body data-surface="shell""#,
            r#"<body data-rustle-platform="windows" data-surface="shell""#,
            1,
        );
    }
    #[cfg(target_os = "linux")]
    {
        html = html.replacen(
            r#"<body data-surface="shell""#,
            r#"<body data-rustle-platform="linux" data-surface="shell""#,
            1,
        );
    }
    for (tag, bytes) in [
        ("@@rustle@@", &include_bytes!("../assets/rustle-32.png")[..]),
        (
            "@@mountains@@",
            &include_bytes!("../assets/mountains-small.jpg")[..],
        ),
        (
            "@@forest@@",
            &include_bytes!("../assets/forest-small.jpg")[..],
        ),
        (
            "@@sakura@@",
            &include_bytes!("../assets/sakura-small.jpg")[..],
        ),
    ] {
        html = html.replace(tag, &STANDARD.encode(bytes));
    }
    html
}

pub fn new_tab_html(wallpaper: &str, custom: Option<&[u8]>) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let wallpaper =
        crate::storage::StartPageConfig::normalized_wallpaper(wallpaper).unwrap_or("minimal");
    // Never put an unselected scene (even hidden) in a blank tab.
    let scene = match wallpaper {
        "night" => include_str!("../assets/night.svg"),
        "edge" => include_str!("../assets/edge.svg"),
        "eva" => include_str!("../assets/eva.svg"),
        "circuit" => include_str!("../assets/circuit.svg"),
        _ => "",
    };
    let photo = match wallpaper {
        "porcelain" => Some(&include_bytes!("../assets/porcelain.jpg")[..]),
        "tokyo" => Some(&include_bytes!("../assets/tokyo.jpg")[..]),
        "mountains" => Some(&include_bytes!("../assets/mountains.jpg")[..]),
        "forest" => Some(&include_bytes!("../assets/forest.jpg")[..]),
        "sakura" => Some(&include_bytes!("../assets/sakura.jpg")[..]),
        "custom" => custom,
        _ => None,
    };
    let image = photo.map(|b| format!("url(data:image/jpeg;base64,{})", STANDARD.encode(b)));
    include_str!("../assets/content.html")
        .replace("@@initial@@", wallpaper)
        .replace(
            "@@rustle@@",
            &STANDARD.encode(include_bytes!("../assets/rustle-32.png")),
        )
        .replace("@@scene@@", scene)
        .replace("@@photo@@", image.as_deref().unwrap_or("none"))
}

pub fn is_network(value: &str) -> bool {
    value.len() <= 16384
        && Url::parse(value).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
        })
}
#[derive(Default)]
pub struct FileGate(Option<(Url, Instant)>);
impl FileGate {
    pub fn grant(&mut self, url: &Url) {
        self.0 = (url.scheme() == "file").then(|| (url.clone(), Instant::now()));
    }
    pub fn accept(&mut self, value: &str) -> bool {
        let grant = self.0.take();
        is_network(value)
            || value == "about:blank"
            || grant.is_some_and(|(u, t)| {
                t.elapsed() < Duration::from_secs(2) && Url::parse(value).is_ok_and(|v| v == u)
            })
    }
}

// Bare WKWebView gets the basic search UI. A Safari token without Version/
// leaves Gemini partially rendered. Keep the two tokens together or omit both.
#[cfg(target_os = "macos")]
fn desktop_user_agent() -> &'static str {
    use objc2_foundation::{NSBundle, NSString};
    static UA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    UA.get_or_init(|| {
        let version = NSBundle::bundleWithPath(&NSString::from_str("/Applications/Safari.app"))
            .and_then(|bundle| {
                bundle.objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
            })
            .and_then(|value| value.downcast::<NSString>().ok())
            .map(|s| s.to_string());
        webkit_user_agent(version.as_deref())
    })
}

#[cfg(any(target_os = "macos", test))]
fn webkit_user_agent(version: Option<&str>) -> String {
    let mut ua = String::from(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)",
    );
    if let Some((major, minor)) = version.and_then(|v| {
        let mut parts = v.split('.');
        Some((
            parts.next()?.parse::<u16>().ok()?,
            parts.next()?.parse::<u16>().ok()?,
        ))
    }) && major > 0
    {
        ua.push_str(&format!(" Version/{major}.{minor} Safari/605.1.15"));
    }
    ua.push_str(concat!(" Rustle/", env!("CARGO_PKG_VERSION")));
    ua
}

#[test]
fn webkit_compatibility_tokens_are_paired() {
    let ua = webkit_user_agent(Some("27.2.1"));
    assert!(ua.contains(" Version/27.2 Safari/605.1.15 Rustle/"));
    for version in [None, Some(""), Some("27"), Some("0.1"), Some("27.1\r\n")] {
        let fallback = webkit_user_agent(version);
        assert!(!fallback.contains("Safari/") && !fallback.contains("Version/"));
        assert!(fallback.contains(" Rustle/"));
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub(crate) fn supports_named_profiles() -> bool {
    use objc2::{class, msg_send, runtime::Bool, sel};
    use objc2_foundation::NSProcessInfo;
    if NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        < 14
    {
        return false;
    }
    // SAFETY: only queries availability of Apple's public selectors.
    unsafe {
        let class = class!(WKWebsiteDataStore);
        let constructor: Bool = msg_send![class, respondsToSelector: sel!(dataStoreForIdentifier:)];
        let identifier: Bool = msg_send![class, instancesRespondToSelector: sel!(identifier)];
        constructor.as_bool() && identifier.as_bool()
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn supports_named_profiles() -> bool {
    false
}

/// One site store per ordinary browser profile. A fresh WebKit
/// configuration per content child keeps script controllers/IPC separate.
#[cfg(target_os = "macos")]
pub(crate) struct NormalWebStore(
    objc2::rc::Retained<objc2_web_kit::WKWebsiteDataStore>,
    #[cfg(feature = "macos-bitwarden")] pub(crate) std::cell::OnceCell<crate::extensions::Panels>,
);

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
impl NormalWebStore {
    // Read-only estimate. Never use a filesystem path to clear a WebKit store.
    pub fn cache_path(&self) -> Option<std::path::PathBuf> {
        if !supports_named_profiles() {
            return None;
        }
        let bundle = objc2_foundation::NSBundle::mainBundle()
            .bundleIdentifier()?
            .to_string();
        if bundle.is_empty() || bundle.starts_with('.') || bundle.contains('/') {
            return None;
        }
        // SAFETY: named stores on supported systems only, on the UI thread.
        let uuid = unsafe { self.0.identifier() }?
            .UUIDString()
            .to_string()
            .to_ascii_lowercase();
        Some(
            std::path::PathBuf::from(std::env::var_os("HOME")?)
                .join("Library/WebKit")
                .join(bundle)
                .join("WebsiteDataStore")
                .join(uuid)
                .join("NetworkCache"),
        )
    }

    pub fn clear_cache(&self, done: impl Fn() + 'static) {
        use objc2_web_kit::{WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache};
        // SAFETY: this profile's main-thread store copies the completion block.
        // Explicit allowlist excludes credentials, cookies, offline data and storage.
        unsafe {
            let types = objc2_foundation::NSSet::from_slice(&[
                WKWebsiteDataTypeDiskCache,
                WKWebsiteDataTypeMemoryCache,
            ]);
            self.0.removeDataOfTypes_modifiedSince_completionHandler(
                &types,
                &objc2_foundation::NSDate::distantPast(),
                &block2::RcBlock::new(done),
            );
        }
    }

    pub fn for_default_profile(dir: &std::path::Path) -> wry::Result<Self> {
        if supports_named_profiles() {
            // Never use WebKit's global default store. Each Rustle state directory
            // has its own identity, separate from the extension controller.
            let uuid =
                crate::storage::profile_uuid(dir, "websites.uuid").map_err(wry::Error::Io)?;
            return Self::named(uuid.as_bytes());
        }
        // macOS before 14 has no profile-specific persistent data stores.
        let mtm = objc2_foundation::MainThreadMarker::new().ok_or(wry::Error::NotMainThread)?;
        // SAFETY: only this main-thread, nonpersistent WebKit store is shared;
        // callers never supply native pointers or use it off the main thread.
        Ok(Self(
            unsafe { objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(mtm) },
            #[cfg(feature = "macos-bitwarden")]
            Default::default(),
        ))
    }

    pub fn named(id: [u8; 16]) -> wry::Result<Self> {
        let mtm = objc2_foundation::MainThreadMarker::new().ok_or(wry::Error::NotMainThread)?;
        let invalid = || {
            wry::Error::Io(std::io::Error::other(
                "Именованное хранилище WebKit недоступно или не подтвердило идентификатор.",
            ))
        };
        if id == [0; 16] || !supports_named_profiles() {
            return Err(invalid());
        }
        let uuid = objc2_foundation::NSUUID::from_bytes(id);
        // SAFETY: only main-thread, available public methods and a nonzero UUID.
        // Unlike the Wry convenience selector, this cannot fall back to default.
        let store =
            unsafe { objc2_web_kit::WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm) };
        // SAFETY: this is the just-created store on its owning main thread.
        let valid = unsafe {
            store.isPersistent()
                && store
                    .identifier()
                    .is_some_and(|actual| actual.as_bytes() == id)
        };
        if !valid {
            return Err(invalid());
        }
        Ok(Self(
            store,
            #[cfg(feature = "macos-bitwarden")]
            Default::default(),
        ))
    }

    #[cfg(feature = "macos-bitwarden")]
    pub fn prepare_extensions(&self, dir: &std::path::Path) {
        if objc2::available!(macos = 15.4) {
            self.1
                .get_or_init(|| crate::extensions::Panels::new(&self.0, dir));
        }
    }

    fn configuration(
        &self,
    ) -> wry::Result<objc2::rc::Retained<objc2_web_kit::WKWebViewConfiguration>> {
        let mtm = objc2_foundation::MainThreadMarker::new().ok_or(wry::Error::NotMainThread)?;
        // SAFETY: the new configuration has its own user-content controller
        // and receives only this live, main-thread website data store.
        unsafe {
            let config = objc2_web_kit::WKWebViewConfiguration::new(mtm);
            config.setWebsiteDataStore(&self.0);
            #[cfg(feature = "macos-bitwarden")]
            if let Some(panels) = self.1.get() {
                config.setWebExtensionController(Some(&panels.ctl));
            }
            Ok(config)
        }
    }

    fn applies_to(&self, web: &WebView) -> bool {
        use wry::WebViewExtMacOS;
        // SAFETY: synchronous WK configuration read on the owning thread.
        let actual = unsafe { web.webview().configuration().websiteDataStore() };
        objc2::rc::Retained::as_ptr(&actual) == objc2::rc::Retained::as_ptr(&self.0)
    }
}

pub struct WryEngine<'a> {
    #[cfg(not(target_os = "linux"))]
    pub parent: &'a Window,
    #[cfg(target_os = "linux")]
    pub gtk_host: &'a GtkHost,
    pub start_html: Option<&'a str>,
    pub proxy: WindowProxy,
    pub files: Rc<RefCell<FileGate>>,
    pub downloads: Rc<RefCell<Downloads>>,
    pub initial: Option<ViewKey>,
    pub private: bool,
    pub memory_url: Option<String>,
    #[cfg(target_os = "macos")]
    pub normal_webstore: Option<&'a NormalWebStore>,
    #[cfg(target_os = "windows")]
    pub state_dir: &'a std::path::Path,
}
// Tied to one native child; never shared across tabs or ordinary browsing.
#[derive(Default)]
pub struct ActionBoundary {
    active: bool,
    destination: Option<String>,
}
impl ActionBoundary {
    #[cfg(target_os = "macos")]
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn arm(&mut self, destination: Option<String>) {
        self.active = true;
        self.destination = destination;
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn allows(&self, url: &str) -> bool {
        !self.active || self.destination.as_deref() == Some(url)
    }
}
// Only the untouched local start page may move. The first navigation or
// interaction permanently binds this child and every future callback to its tab.
struct ViewOwner {
    key: Cell<ViewKey>,
    shareable: Cell<bool>,
    local_start: Cell<bool>,
    #[cfg(target_os = "macos")]
    network_decisions: Cell<u8>,
    #[cfg(target_os = "macos")]
    capture_epoch: Cell<u64>,
    #[cfg(target_os = "macos")]
    capture_process_alive: Cell<bool>,
}

impl ViewOwner {
    fn capture_document_changed(&self) {
        #[cfg(target_os = "macos")]
        self.capture_epoch
            .set(self.capture_epoch.get().saturating_add(1));
    }

    fn pin(&self) -> ViewKey {
        self.shareable.set(false);
        self.key.get()
    }
}

// WebView2 reports NavigateToString as a data URL in NavigationStarting,
// then exposes about:blank to the page. Only accept our exact pending document.
#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
struct PendingHtml {
    expected: RefCell<Option<String>>,
    start: RefCell<Option<String>>,
    traversal: Cell<Option<Instant>>,
}

#[cfg(any(target_os = "windows", test))]
impl PendingHtml {
    const PREFIX: &'static str = "data:text/html;charset=utf-8;base64,";

    fn expect(&self, html: &str) {
        use base64::{Engine, engine::general_purpose::STANDARD};
        self.traversal.set(None);
        self.expected.replace(Some(STANDARD.encode(html)));
    }

    // The trusted panel may load only the host's one pending document.
    // Unlike Content, it never gets history-replay authority.
    fn accept(&self, url: &str) -> bool {
        let Some(payload) = url.strip_prefix(Self::PREFIX) else {
            return false;
        };
        self.expected
            .take()
            .is_some_and(|expected| payload == expected)
    }

    fn cancel_intent(&self) {
        self.expected.take();
        self.traversal.set(None);
    }

    fn begin_history(&self) {
        self.expected.take();
        self.traversal.set(Some(Instant::now()));
    }

    // Native history replays NavigateToString. Never treat a URL alone as a
    // history request. The very next navigation consumes the host's intent,
    // even if it targets HTTPS, has an invalid payload or changes direction.
    fn accept_content(&self, url: &str, history: bool) -> bool {
        let traversal = self.traversal.take();
        let expected = self.expected.take();
        let Some(payload) = url.strip_prefix(Self::PREFIX) else {
            return false;
        };
        if history {
            return traversal.is_some_and(|t| t.elapsed() < Duration::from_secs(2))
                && self.start.borrow().as_deref() == Some(payload);
        }
        if expected.as_deref() != Some(payload) {
            return false;
        }
        // Retain only the exact start document accepted in this content child.
        self.start.replace(expected);
        true
    }
}

#[test]
fn embedded_document_is_exact_and_single_use() {
    let gate = PendingHtml::default();
    let url = "data:text/html;charset=utf-8;base64,YWJj";
    assert!(!gate.accept(url));
    gate.expect("abc");
    assert!(!gate.accept("data:text/html;charset=utf-8;base64,YWJk"));
    gate.expect("abc");
    assert!(!gate.accept("data:text/html,YWJj"));
    assert!(gate.accept(url));
    assert!(!gate.accept(url));
}

#[test]
fn start_and_two_https_pages_use_native_history() {
    let gate = PendingHtml::default();
    let mut files = FileGate::default();
    let start = "data:text/html;charset=utf-8;base64,YWJj";
    let a = "https://example.com/";
    let b = "https://www.wikipedia.org/";
    gate.expect("abc");
    assert!(gate.accept_content(start, false));
    let mut navigate = |url, history| gate.accept_content(url, history) || files.accept(url);
    assert!(navigate(a, false));
    assert!(navigate(b, false));
    for destination in [a, start, a, b] {
        gate.begin_history();
        assert!(navigate(destination, true));
        assert!(!navigate(start, true));
    }
}

#[test]
fn start_replay_requires_host_request_native_history_and_exact_same_view() {
    let gate = PendingHtml::default();
    let start = "data:text/html;charset=utf-8;base64,YWJj";
    gate.expect("abc");
    assert!(gate.accept_content(start, false));
    assert!(!gate.accept_content(start, true));
    for (url, history) in [
        (start, false),
        ("data:text/html;charset=utf-8;base64,YWJk", true),
        ("data:text/html,YWJj", true),
        ("about:blank", true),
        ("https://example.com/", false),
    ] {
        gate.begin_history();
        assert!(!gate.accept_content(url, history));
        assert!(!gate.accept_content(start, true));
    }
    gate.traversal
        .set(Some(Instant::now() - Duration::from_secs(3)));
    assert!(!gate.accept_content(start, true));
    gate.begin_history();
    gate.traversal.set(None); // same-document HistoryChanged, no NavigationStarting
    assert!(!gate.accept_content(start, true));
    gate.begin_history();
    gate.cancel_intent(); // unrelated host load or failed native traversal
    assert!(!gate.accept_content(start, true));
    let other = PendingHtml::default();
    other.begin_history();
    assert!(!other.accept_content(start, true));
    gate.expect("abd");
    assert!(gate.accept_content("data:text/html;charset=utf-8;base64,YWJk", false));
    gate.begin_history();
    assert!(!gate.accept_content(start, true));
}

impl WryView {
    pub(crate) fn local_start(&self) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| owner.local_start.get())
    }

    pub fn load_local_html(&self, html: &str) -> wry::Result<()> {
        #[cfg(target_os = "windows")]
        self.pending_html.expect(html);
        let result = self.web.load_html(html);
        #[cfg(target_os = "windows")]
        if result.is_err() {
            self.pending_html.cancel_intent();
        }
        result
    }

    fn traverse(&self, go: fn(&WebView) -> wry::Result<()>) -> wry::Result<()> {
        self.capture_document_changed();
        #[cfg(target_os = "windows")]
        self.pending_html.begin_history();
        let result = go(&self.web);
        #[cfg(target_os = "windows")]
        if result.is_err() {
            self.pending_html.cancel_intent();
        }
        result
    }
}

// Wry's navigation callback exposes only the URI. Install the same policy on
// the native event before loading any content so the gate can also verify kind.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn wire_navigation(
    web: &WebView,
    gate: Rc<PendingHtml>,
    allow: impl Fn(String, bool) -> bool + 'static,
) -> wry::Result<()> {
    use webview2_com::{
        HistoryChangedEventHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD, ICoreWebView2NavigationStartingEventArgs3,
        },
        NavigationStartingEventHandler, take_pwstr,
    };
    use windows_core::{Interface, PWSTR};
    use wry::WebViewExtWindows;

    let invalid = gate.clone();
    let handler = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut uri = PWSTR::null();
        // SAFETY: WebView2 owns the live event on the UI thread. All output
        // pointers are local and take_pwstr releases the COM-allocated string.
        unsafe {
            if args.Uri(&mut uri).is_err() {
                invalid.cancel_intent();
                return args.SetCancel(true);
            }
            let url = take_pwstr(uri);
            let mut kind = Default::default();
            let history = url.starts_with(PendingHtml::PREFIX)
                && args
                    .cast::<ICoreWebView2NavigationStartingEventArgs3>()
                    .is_ok_and(|a| a.NavigationKind(&mut kind).is_ok())
                && kind == COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD;
            // Veto denied URLs; do not clear an existing cancellation from
            // another WebView2 subscriber if our own policy allows the URL.
            if !allow(url, history) {
                args.SetCancel(true)?;
            }
            Ok(())
        }
    }));
    let changed = HistoryChangedEventHandler::create(Box::new(move |_, _| {
        // A same-document traversal can skip NavigationStarting entirely.
        // Its host gesture does not authorize a later document replay.
        gate.traversal.set(None);
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: register on the owning thread before loading any document.
    // Neither handler retains the WebView; both end with this child.
    unsafe {
        let native = web.webview();
        native.add_NavigationStarting(&handler, &mut token)?;
        native.add_HistoryChanged(&changed, &mut token)?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn track_content_focus(
    web: &WebView,
    owner: Rc<ViewOwner>,
    proxy: WindowProxy,
) -> wry::Result<Rc<Cell<bool>>> {
    use webview2_com::FocusChangedEventHandler;
    use wry::WebViewExtWindows;
    let focused = Rc::new(Cell::new(false));
    let gained = focused.clone();
    let lost = focused.clone();
    let on_gain = FocusChangedEventHandler::create(Box::new(move |_, _| {
        gained.set(true);
        let _ = proxy.send_event(Message::ContentFocused(owner.key.get()));
        Ok(())
    }));
    let on_loss = FocusChangedEventHandler::create(Box::new(move |_, _| {
        lost.set(false);
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: the live STA controller retains both handlers. Neither captures
    // a WebView or calls back into it. Tokens are written synchronously.
    unsafe {
        let controller = web.controller();
        controller
            .add_GotFocus(&on_gain, &mut token)
            .and_then(|_| controller.add_LostFocus(&on_loss, &mut token))
            .map_err(|e| wry::Error::Io(std::io::Error::other(e.to_string())))?;
    }
    Ok(focused)
}

pub struct WryView {
    #[cfg(target_os = "windows")]
    content_focus: Option<Rc<Cell<bool>>>,
    #[cfg(target_os = "windows")]
    pending_html: Rc<PendingHtml>,
    owner: Option<Rc<ViewOwner>>,
    pub(crate) guard: crate::agent_guard::Guard,
    pub(crate) boundary: Rc<RefCell<ActionBoundary>>,

    #[cfg(target_os = "macos")]
    pub(crate) blocker: crate::adblock_native::MacAttachment,
    #[cfg(target_os = "windows")]
    pub(crate) blocker: Option<crate::adblock_native::WindowsRegistration>,
    #[cfg(target_os = "linux")]
    pub(crate) blocker: crate::adblock_native::GtkAttachment,
    pub(crate) web: WebView,
}
#[cfg(any(target_os = "windows", target_os = "linux"))]
pub(crate) struct PanelView {
    _web: WebView,
    pub closed: Rc<Cell<bool>>,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
#[allow(unsafe_code)]
pub(crate) fn panel_view(
    #[cfg(target_os = "windows")] parent: &Window,
    #[cfg(target_os = "windows")] dir: &std::path::Path,
    #[cfg(target_os = "linux")] host: &GtkHost,
    bounds: Bounds,
    html: &str,
) -> wry::Result<PanelView> {
    let closed = Rc::new(Cell::new(false));
    let close = closed.clone();
    #[cfg(target_os = "windows")]
    let mut context = {
        let path = dir.join("webview2");
        crate::storage::check_directory(&path, true).map_err(wry::Error::Io)?;
        wry::WebContext::new(Some(path))
    };
    #[cfg(target_os = "windows")]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        WebViewBuilder::new_with_web_context(&mut context)
            .with_profile_name("RustleLocalPanels")
            .with_download_started_handler(|_, _| false)
    };
    #[cfg(target_os = "linux")]
    let builder = WebViewBuilder::new();
    // No IPC, content scripts, filesystem URL or shared browsing context.
    let builder = builder
        .with_incognito(true)
        .with_devtools(false)
        .with_clipboard(false)
        .with_bounds(rect(bounds))
        .with_visible(false)
        .with_focused(false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_navigation_handler(|url| matches!(url.as_str(), "about:blank" | "about:srcdoc"))
        .with_document_title_changed_handler(move |title| {
            if title == "rustle-close" {
                close.set(true);
            }
        });
    let lost = closed.clone();
    #[cfg(target_os = "linux")]
    let web = {
        use gtk::prelude::*;
        use wry::{WebViewBuilderExtUnix, WebViewExtUnix};
        let context = gtk_host::sandboxed_context()?;
        let web = builder
            .with_related_view(gtk_host::context_anchor(&context))
            .build_gtk(&host.fixed)?;
        gtk_host::bind_context(&context, &web, None)?;
        web.webview().connect_focus_out_event(move |_, _| {
            lost.set(true);
            gtk::glib::Propagation::Proceed
        });
        web
    };
    #[cfg(target_os = "windows")]
    let web = {
        use wry::WebViewExtWindows;
        let web = builder.build_as_child(parent)?;
        if !private_store(&web) {
            return Err(wry::Error::Io(std::io::Error::other(
                "Изолированное окно расширения недоступно",
            )));
        }
        let handler = webview2_com::FocusChangedEventHandler::create(Box::new(move |_, _| {
            lost.set(true);
            Ok(())
        }));
        // SAFETY: the live STA controller retains the handler. It only sets a flag.
        unsafe { web.controller().add_LostFocus(&handler, &mut 0) }
            .map_err(|e| wry::Error::Io(std::io::Error::other(e.to_string())))?;
        web
    };
    web.load_html(html)?;
    web.set_visible(true)?;
    web.focus()?;
    Ok(PanelView { _web: web, closed })
}

fn rect(b: Bounds) -> Rect {
    Rect {
        position: LogicalPosition::new(b.x, b.y).into(),
        size: LogicalSize::new(b.width, b.height).into(),
    }
}
impl BrowserEngine for WryEngine<'_> {
    type View = WryView;
    type Error = wry::Error;
    fn create_view(&self, surface: Surface, initial: Bounds) -> wry::Result<WryView> {
        #[cfg(target_os = "windows")]
        let mut context = {
            let path = self.state_dir.join("webview2");
            crate::storage::check_directory(&path, true).map_err(wry::Error::Io)?;
            wry::WebContext::new(Some(path))
        };
        #[cfg(target_os = "windows")]
        let builder = WebViewBuilder::new_with_web_context(&mut context);
        #[cfg(not(target_os = "windows"))]
        let builder = WebViewBuilder::new();
        #[cfg(target_os = "windows")]
        let builder = if self.private {
            use wry::WebViewBuilderExtWindows;
            let key = self.initial.expect("private content identity");
            builder.with_profile_name(format!(
                "RustlePrivate-{}-{}-{}-{}",
                std::process::id(),
                self.proxy.instance(),
                key.id,
                key.generation
            ))
        } else {
            builder
        };
        let builder = builder
            .with_bounds(rect(initial))
            .with_incognito(true)
            .with_focused(false)
            .with_visible(false)
            .with_permission_handler(|_| PermissionResponse::Deny);
        #[cfg(target_os = "macos")]
        let builder = if surface == Surface::Content
            && !self.private
            && self.memory_url.is_none()
            && let Some(store) = self.normal_webstore
        {
            use wry::WebViewBuilderExtMacos;
            builder.with_webview_configuration(store.configuration()?)
        } else {
            builder
        };
        let owner = self.initial.map(|key| {
            Rc::new(ViewOwner {
                key: Cell::new(key),
                local_start: Cell::new(self.start_html.is_some() && self.memory_url.is_none()),
                #[cfg(target_os = "macos")]
                network_decisions: Cell::new(0),
                #[cfg(target_os = "macos")]
                capture_epoch: Cell::new(0),
                #[cfg(target_os = "macos")]
                capture_process_alive: Cell::new(true),
                shareable: Cell::new(
                    cfg!(any(target_os = "macos", target_os = "linux"))
                        && self.start_html.is_some()
                        && !self.private
                        && self.memory_url.is_none(),
                ),
            })
        });
        #[cfg(target_os = "macos")]
        let mut direct_download = None;
        let boundary = Rc::new(RefCell::new(ActionBoundary::default()));
        #[cfg(target_os = "windows")]
        let pending_html = Rc::new(PendingHtml::default());
        #[cfg(target_os = "windows")]
        let navigation_html = pending_html.clone();
        #[cfg(target_os = "windows")]
        let mut content_navigation = None;
        let html = match surface {
            Surface::Shell => Some(std::borrow::Cow::Owned(shell_html())),
            Surface::Ai => Some(std::borrow::Cow::Owned(crate::ai_profiles::panel_html())),
            Surface::Content => self.start_html.map(std::borrow::Cow::Borrowed),
        };
        #[cfg(not(target_os = "linux"))]
        let builder = if let Some(html) =
            html.filter(|_| !cfg!(target_os = "windows") || surface != Surface::Content)
        {
            #[cfg(target_os = "windows")]
            pending_html.expect(&html);
            builder.with_html(html)
        } else {
            builder
        };
        #[cfg(target_os = "linux")]
        let mut gtk_downloads = None;
        let builder = match surface {
            Surface::Shell | Surface::Ai => {
                let p = self.proxy.clone();
                let ai = surface == Surface::Ai;
                #[cfg(not(target_os = "linux"))]
                let builder = builder.with_download_started_handler(|_, _| false);
                builder
                    .with_navigation_handler(move |u| {
                        #[cfg(target_os = "windows")]
                        if navigation_html.accept(&u) {
                            return true;
                        }
                        u == "about:blank"
                    })
                    .with_devtools(false)
                    .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                    .with_ipc_handler(move |r| {
                        let body = r.body();
                        if body.len() <= 16384 {
                            let _ = p.send_event(if ai {
                                Message::AiShell(body.clone())
                            } else {
                                Message::Shell(body.clone())
                            });
                        }
                    })
            }
            Surface::Content => {
                #[cfg(target_os = "macos")]
                let builder = builder.with_user_agent(desktop_user_agent());
                let owner = owner
                    .as_ref()
                    .expect("content must carry its native identity");
                let nav_owner = owner.clone();
                let page_owner = owner.clone();
                let title_owner = owner.clone();
                let popup_owner = owner.clone();
                let start_owner = owner.clone();
                let end_owner = owner.clone();
                let gate = self.files.clone();
                let nav_guard = boundary.clone();
                let popup_guard = boundary.clone();
                let download_guard = boundary.clone();
                let start = self.downloads.clone();
                let end = self.downloads.clone();
                let private = self.private;
                let memory_url = self.memory_url.clone();
                let memory = memory_url.is_some();
                let has_start_page = self.start_html.is_some() && !private;
                let appearance = self.proxy.clone();
                let pp = self.proxy.clone();
                let pn = self.proxy.clone();
                let pm = self.proxy.clone();
                let pd = self.proxy.clone();
                let pe = self.proxy.clone();
                #[cfg(target_os = "macos")]
                let builder = {
                    use wry::WebViewBuilderExtDarwin;
                    let builder = if memory {
                        builder
                    } else {
                        builder
                            .with_initialization_script_for_main_only(
                                include_str!("../assets/access.js"),
                                true,
                            )
                            .with_initialization_script_for_main_only(
                                include_str!("../assets/youtube-window.js"),
                                true,
                            )
                    };
                    let terminate = owner.clone();
                    builder
                        .with_back_forward_navigation_gestures(!memory)
                        .with_on_web_content_process_terminate_handler(move || {
                            terminate.capture_process_alive.set(false);
                            terminate.capture_document_changed();
                        })
                };
                let builder = builder.with_devtools(cfg!(debug_assertions) && !private && !memory);
                let builder = if private || memory {
                    builder
                } else {
                    builder.with_initialization_script_for_main_only(
                        include_str!("../assets/ai_selection.js"),
                        true,
                    )
                };
                let navigate = move |url: String, _history: bool| {
                    match &memory_url {
                        Some(pinned) => &url == pinned || url == "about:blank",
                        #[cfg(target_os = "windows")]
                        None if navigation_html.accept_content(&url, _history) => {
                            !nav_guard.borrow().active
                        }
                        #[cfg(target_os = "macos")]
                        None if (url.starts_with("tg:") || url.starts_with("mailto:")) => {
                            if !private && !nav_guard.borrow().active && url.len() <= 1024 {
                                let _ = appearance
                                    .send_event(Message::OpenTelegram(nav_owner.key.get(), url));
                            }
                            false
                        }
                        None if url.starts_with("rustle:suggest/") => {
                            if url.len() <= 1500
                                && nav_owner.local_start.get()
                                && !private
                                && !nav_guard.borrow().active
                            {
                                nav_owner.pin();
                                let _ = appearance
                                    .send_event(Message::Suggest(nav_owner.key.get(), url));
                            }
                            false
                        }
                        None if url.starts_with("rustle:search/") => {
                            // No IPC or arbitrary payload. A child that has left the local
                            // document can never request a profile update via this route.
                            if nav_owner.local_start.get()
                                && !nav_guard.borrow().active
                                && let Some(engine) = url
                                    .strip_prefix("rustle:search/")
                                    .and_then(rustle_core::SearchEngine::from_name)
                            {
                                let _ = appearance
                                    .send_event(Message::SearchChoice(nav_owner.key.get(), engine));
                            }
                            false
                        }
                        None if url == "rustle:appearance" => {
                            if has_start_page && !nav_guard.borrow().active {
                                let _ =
                                    appearance.send_event(Message::Appearance(nav_owner.key.get()));
                            }
                            false
                        }
                        None => {
                            let allow =
                                nav_guard.borrow().allows(&url) && gate.borrow_mut().accept(&url);
                            if allow && !memory {
                                // Wry does not expose the navigation frame at this boundary.
                                // Even a subframe decision may retire a viewing receipt.
                                nav_owner.capture_document_changed();
                            }
                            if allow && url != "about:blank" {
                                // A same-address POST may have no back entry. Count even
                                // subframes conservatively, independently of capture receipts.
                                #[cfg(target_os = "macos")]
                                nav_owner
                                    .network_decisions
                                    .set(nav_owner.network_decisions.get().saturating_add(1));
                                nav_owner.local_start.set(false);
                                nav_owner.pin();
                            }
                            allow
                        }
                    }
                };
                #[cfg(target_os = "windows")]
                {
                    content_navigation = Some(navigate);
                }
                #[cfg(not(target_os = "windows"))]
                let builder = builder.with_navigation_handler(move |url| navigate(url, false));
                let builder = builder
                    .with_on_page_load_handler(move |event, url| {
                        let started = matches!(event, wry::PageLoadEvent::Started);
                        #[cfg(target_os = "macos")]
                        if started && !memory {
                            // WK's Wry "Started" is didCommitNavigation. Retire old
                            // authority here before the queued App event, even on reload.
                            page_owner.capture_process_alive.set(true);
                            page_owner.capture_document_changed();
                        }
                        if url.len() <= 16384 {
                            let _ = pn.send_event(Message::Page(
                                if url == "about:blank" {
                                    page_owner.key.get()
                                } else {
                                    page_owner.local_start.set(false);
                                    page_owner.pin()
                                },
                                started,
                                url,
                            ));
                        }
                    })
                    .with_document_title_changed_handler(move |_| {
                        let key = title_owner.key.get();
                        let _ = pm.send_event(Message::Title(key));
                    })
                    .with_new_window_req_handler(move |url, _| {
                        #[cfg(target_os = "macos")]
                        if !memory
                            && !private
                            && !popup_guard.borrow().active
                            && (url.starts_with("tg:") || url.starts_with("mailto:"))
                            && url.len() <= 1024
                        {
                            let _ =
                                pp.send_event(Message::OpenTelegram(popup_owner.key.get(), url));
                            return NewWindowResponse::Deny;
                        }
                        if !memory && !popup_guard.borrow().active && is_network(&url) {
                            let _ = pp.send_event(Message::Popup(popup_owner.pin(), url));
                        }
                        NewWindowResponse::Deny
                    });
                let start_download = move |url: String, path: &mut PathBuf| {
                    if private || memory || download_guard.borrow().active {
                        return false;
                    }
                    let key = start_owner.pin();
                    let (ok, changed) = {
                        let mut downloads = start.borrow_mut();
                        let before = downloads.summary();
                        let allowed = downloads.start(key, &url, path);
                        (allowed, downloads.summary() != before)
                    };
                    if changed {
                        let _ = pd.send_event(Message::DownloadChanged);
                    }
                    ok
                };
                let finish_download = move |url: String, path: Option<PathBuf>, ok: bool| {
                    if private || memory {
                        return;
                    }
                    let key = end_owner.pin();
                    let changed = {
                        let mut downloads = end.borrow_mut();
                        let before = downloads.summary();
                        downloads.finish(key, &url, path.as_deref(), ok);
                        downloads.summary() != before
                    };
                    if changed {
                        let _ = pe.send_event(Message::DownloadChanged);
                    }
                };
                #[cfg(target_os = "macos")]
                {
                    direct_download = Some((start_download.clone(), finish_download.clone()));
                }
                #[cfg(target_os = "linux")]
                {
                    gtk_downloads = Some(gtk_host::Downloads::new(start_download, finish_download));
                    builder
                }
                #[cfg(not(target_os = "linux"))]
                builder
                    .with_download_started_handler(start_download)
                    .with_download_completed_handler(finish_download)
            }
        };
        #[cfg(target_os = "linux")]
        let webview = {
            use wry::WebViewBuilderExtUnix;
            // The native sandbox must be enabled before constructing even
            // an unloaded WebView. Wry has no public custom-context constructor
            // for GTK, but related_view inherits an already configured context.
            let context = gtk_host::sandboxed_context()?;
            let anchor = gtk_host::context_anchor(&context);
            let webview = builder
                .with_related_view(anchor)
                .build_gtk(&self.gtk_host.fixed)?;
            gtk_host::bind_context(&context, &webview, gtk_downloads)?;
            // No file or network is accepted by these panels. Load only the
            // same embedded HTML as with_html after checks and hook wiring.
            if let Some(html) = html {
                webview.load_html(&html)?;
            }
            webview
        };
        #[cfg(not(target_os = "linux"))]
        let webview = builder.build_as_child(self.parent)?;
        #[cfg(target_os = "windows")]
        if let Some(navigate) = content_navigation {
            wire_navigation(&webview, pending_html.clone(), navigate)?;
            if let Some(html) = self.start_html {
                pending_html.expect(html);
                webview.load_html(html)?;
            }
        }
        // Wry creates only our embedded blank HTML here; verify native policy
        // before App can load any external or local user document.
        #[cfg(target_os = "macos")]
        if let Some(store) = self.normal_webstore
            && store.applies_to(&webview)
                != (surface == Surface::Content && !self.private && self.memory_url.is_none())
        {
            return Err(wry::Error::Io(std::io::Error::other(
                "Некорректная изоляция хранилища страницы.",
            )));
        }
        #[cfg(target_os = "macos")]
        #[allow(unsafe_code)]
        if surface == Surface::Content && self.memory_url.is_none() {
            use objc2_foundation::NSString;
            use std::ffi::c_void;
            use wry::WebViewExtMacOS;
            type Start = block2::DynBlock<dyn Fn(*mut NSString, *mut NSString) -> *mut c_void>;
            type Finish = block2::DynBlock<dyn Fn(*mut NSString, *mut NSString, u8)>;
            unsafe extern "C" {
                fn rustle_panels(
                    view: *const objc2_web_kit::WKWebView,
                    allowed: &block2::DynBlock<dyn Fn() -> u8>,
                    start: &Start,
                    finish: &Finish,
                );
            }
            let guard = Rc::downgrade(&boundary);
            let private = self.private;
            let allowed = block2::RcBlock::new(move || {
                u8::from(
                    !private
                        && guard
                            .upgrade()
                            .is_some_and(|g| g.try_borrow().is_ok_and(|b| !b.active())),
                )
            });
            // SAFETY: installed on the view's main thread. The native delegate
            // copies the block, which holds only a weak reference to the guard.
            let (start, finish) = direct_download.expect("content download handlers");
            // SAFETY: WebKit calls both blocks on the main thread with NSString
            // arguments valid until return. ARC adopts the retained destination.
            let begin =
                block2::RcBlock::new(move |url: *mut NSString, name: *mut NSString| unsafe {
                    let mut path = PathBuf::from((*name).to_string());
                    if start((*url).to_string(), &mut path)
                        && let Some(path) = path.to_str()
                    {
                        objc2::rc::Retained::into_raw(NSString::from_str(path)).cast::<c_void>()
                    } else {
                        std::ptr::null_mut()
                    }
                });
            let end = block2::RcBlock::new(
                move |url: *mut NSString, path: *mut NSString, ok: u8| unsafe {
                    finish(
                        (*url).to_string(),
                        Some(PathBuf::from((*path).to_string())),
                        ok != 0,
                    );
                },
            );
            unsafe {
                rustle_panels(&**webview.webview(), &allowed, &begin, &end);
            }
        }
        if self.private && !private_store(&webview) {
            return Err(wry::Error::Io(std::io::Error::other(
                "Приватное хранилище недоступно; вкладка не была открыта.",
            )));
        }
        #[cfg(target_os = "windows")]
        {
            let proxy = self.proxy.clone();
            let key = self.initial;
            crate::native_ui::wire_webview_accelerators(&webview, move |action| {
                let _ = proxy.send_event(match key {
                    Some(k) => Message::NativeFrom(k, action),
                    None => Message::Native(action),
                });
            })
            .map_err(|e| wry::Error::Io(std::io::Error::other(e.to_string())))?;
        }
        Ok(WryView {
            #[cfg(target_os = "windows")]
            content_focus: owner
                .clone()
                .map(|o| track_content_focus(&webview, o, self.proxy.clone()))
                .transpose()?,
            #[cfg(target_os = "windows")]
            pending_html,
            owner,
            web: webview,
            boundary,
            guard: Default::default(),
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            blocker: Default::default(),
        })
    }
}
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn private_store(w: &WebView) -> bool {
    use wry::WebViewExtMacOS;
    // SAFETY: creation and this read occur synchronously on the Cocoa main
    // thread. The wrapper owns the live view and all returned objects are retained.
    unsafe {
        !w.webview()
            .configuration()
            .websiteDataStore()
            .isPersistent()
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn private_store(w: &WebView) -> bool {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_13, ICoreWebView2Environment10,
    };
    use windows_core::{BOOL, Interface};
    use wry::WebViewExtWindows;
    // SAFETY: all interfaces come from this live UI-thread controller; COM
    // retains them until drop, and the written BOOL has valid local storage.
    let result = (|| -> windows_core::Result<bool> {
        let _: ICoreWebView2Environment10 = w.environment().cast()?;
        let current: ICoreWebView2_13 = w.webview().cast()?;
        let mut enabled = BOOL::default();
        unsafe {
            current.Profile()?.IsInPrivateModeEnabled(&mut enabled)?;
        }
        Ok(enabled.as_bool())
    })();
    result.unwrap_or(false)
}
#[cfg(target_os = "linux")]
fn private_store(web: &WebView) -> bool {
    gtk_host::ephemeral(web)
}
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn private_store(_: &WebView) -> bool {
    false
}

impl TabView for WryView {
    type Error = wry::Error;
    fn set_bounds(&self, b: Bounds) -> wry::Result<()> {
        self.web.set_bounds(rect(b))
    }
    fn set_visible(&self, b: bool) -> wry::Result<()> {
        self.web.set_visible(b)
    }
}
impl WryView {
    #[cfg(target_os = "macos")]
    pub(crate) fn first_network_document(&self) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| owner.network_decisions.get() == 1)
    }

    pub(crate) fn native_content_key(&self) -> Option<ViewKey> {
        #[cfg(target_os = "windows")]
        self.content_focus.as_ref()?;
        cfg!(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        ))
        .then_some(self.owner.as_ref()?.key.get())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn owns_window_responder(&self, expected: &Window) -> bool {
        use objc2::{ClassType, MainThreadMarker, rc::Retained};
        use tao::platform::macos::WindowExtMacOS;
        use wry::WebViewExtMacOS;

        if MainThreadMarker::new().is_none() || self.owner.is_none() {
            return false;
        }
        let web = self.web.webview();
        let Some(window) = web.window() else {
            return false;
        };
        if !window.isKeyWindow()
            || Retained::as_ptr(&window).cast::<()>() != expected.ns_window().cast::<()>()
        {
            return false;
        }
        let Some(responder) = window.firstResponder().and_then(|r| r.downcast().ok()) else {
            return false;
        };
        let parent = web.as_super().as_super();
        std::ptr::eq(&*responder, parent) || responder.isDescendantOf(parent)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn owns_window_responder(&self, expected: &Window) -> bool {
        self.owner.is_some() && gtk_host::owns_focus(&self.web, expected)
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn owns_window_responder(&self, expected: &Window) -> bool {
        self.content_focus.as_ref().is_some_and(|flag| flag.get())
            && crate::native_ui::palette_window_active(expected)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    pub(crate) fn owns_window_responder(&self, _expected: &Window) -> bool {
        false
    }

    fn capture_document_changed(&self) {
        if let Some(owner) = &self.owner {
            owner.capture_document_changed();
        }
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub(crate) fn capture_document(&self) -> Option<(ViewKey, u64, String)> {
        use wry::WebViewExtMacOS;
        let owner = self.owner.as_ref()?;
        objc2::MainThreadMarker::new()?;
        let epoch = owner.capture_epoch.get();
        // SAFETY: this view and getter are live on the main thread; isLoading
        // is public on all supported Mac versions.
        if !owner.capture_process_alive.get()
            || epoch == u64::MAX
            || unsafe { self.web.webview().isLoading() }
        {
            return None;
        }
        Some((owner.key.get(), epoch, self.web.url().ok()?))
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn capture_document(&self) -> Option<(ViewKey, u64, String)> {
        None
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub(crate) fn capture_state(&self, kind: CaptureKind) -> Reading {
        use crate::site_permissions::Capture;
        use objc2::{runtime::NSObjectProtocol, sel};
        use objc2_foundation::NSProcessInfo;
        use objc2_web_kit::WKMediaCaptureState;
        use wry::WebViewExtMacOS;

        if self.owner.is_none()
            || objc2::MainThreadMarker::new().is_none()
            || NSProcessInfo::processInfo()
                .operatingSystemVersion()
                .majorVersion
                < 12
        {
            return Reading::UNKNOWN;
        }
        let web = self.web.webview();
        // SAFETY: documented WKWebView getters on the main thread, guarded by
        // OS and exact selector availability. No request for either device.
        let (state, stop_available) = match kind {
            CaptureKind::Camera if web.respondsToSelector(sel!(cameraCaptureState)) => (
                unsafe { web.cameraCaptureState() },
                web.respondsToSelector(sel!(setCameraCaptureState:completionHandler:)),
            ),
            CaptureKind::Microphone if web.respondsToSelector(sel!(microphoneCaptureState)) => (
                unsafe { web.microphoneCaptureState() },
                web.respondsToSelector(sel!(setMicrophoneCaptureState:completionHandler:)),
            ),
            _ => return Reading::UNKNOWN,
        };
        Reading {
            capture: match state {
                WKMediaCaptureState::None => Capture::None,
                WKMediaCaptureState::Active => Capture::Active,
                WKMediaCaptureState::Muted => Capture::Muted,
                _ => Capture::Unknown,
            },
            stop_available,
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn capture_state(&self, _kind: CaptureKind) -> Reading {
        Reading::UNKNOWN
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub(crate) fn stop_existing_capture(
        &self,
        kind: CaptureKind,
        target: &site_permissions::Target,
        receipt: u64,
        proxy: WindowProxy,
    ) -> bool {
        use block2::RcBlock;
        use objc2_web_kit::WKMediaCaptureState;
        use wry::WebViewExtMacOS;
        if proxy.instance() != target.window
            || !self.capture_state(kind).can_stop()
            || self.capture_document().is_none_or(|(key, epoch, address)| {
                key != target.key
                    || epoch != target.epoch
                    || site_permissions::canonical_origin(&address).as_deref()
                        != Some(target.origin.as_str())
            })
        {
            return false;
        }
        let done = RcBlock::new(move || {
            let _ = proxy.send_event(Message::CaptureStopped(receipt));
        });
        let web = self.web.webview();
        // SAFETY: verified public selector, actual existing capture, exact
        // selected view and main thread checked by caller and getter above.
        // Neither the block nor the outcome payload retains the WKWebView.
        unsafe {
            match kind {
                CaptureKind::Camera => web.setCameraCaptureState_completionHandler(
                    WKMediaCaptureState::None,
                    Some(&done),
                ),
                CaptureKind::Microphone => web.setMicrophoneCaptureState_completionHandler(
                    WKMediaCaptureState::None,
                    Some(&done),
                ),
            }
        }
        true
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn stop_existing_capture(
        &self,
        _kind: CaptureKind,
        _target: &site_permissions::Target,
        _receipt: u64,
        _proxy: WindowProxy,
    ) -> bool {
        false
    }

    pub fn can_transfer_start(&self) -> bool {
        self.owner.as_ref().is_some_and(|o| o.shareable.get())
            && !self.boundary.borrow().active
            && self.web.url().is_ok_and(|url| url == "about:blank")
            && !self.web.can_go_back().unwrap_or(true)
            && !self.web.can_go_forward().unwrap_or(true)
    }

    pub fn transfer_start(&self, next: ViewKey) -> bool {
        if !self.can_transfer_start() {
            return false;
        }
        self.owner.as_ref().expect("eligible child").key.set(next);
        true
    }

    pub fn pin(&self) {
        if let Some(owner) = &self.owner {
            owner.pin();
        }
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn swipes_enabled(&self) -> bool {
        use wry::WebViewExtMacOS;
        // SAFETY: the smoke test reads the live WKWebView on the main thread.
        unsafe { self.web.webview().allowsBackForwardNavigationGestures() }
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn reload_from_origin(&self) -> bool {
        use wry::WebViewExtMacOS;
        self.capture_document_changed();
        // SAFETY: called for the active HTTP(S) document on the main thread.
        unsafe { self.web.webview().reloadFromOrigin().is_some() }
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn prepare_start_frame(&self, waiting: bool, mask: bool) {
        use wry::WebViewExtMacOS;
        let child = self.web.webview();
        // SAFETY: the view is a live, layer-backed NSView on the main thread.
        // AppKit owns this CALayer. zPosition takes CGFloat (f64 on macOS).
        unsafe {
            let layer: Option<objc2::rc::Retained<objc2::runtime::AnyObject>> =
                objc2::msg_send![&*child, layer];
            if let Some(layer) = layer {
                // Keep WebKit attached for requestAnimationFrame, masking the
                // unpainted surface when its predecessor closed or changed space.
                let alpha: f32 = if mask { 0.0 } else { 1.0 };
                let previous: f32 = objc2::msg_send![&*layer, opacity];
                if previous != alpha {
                    let _: () = objc2::msg_send![&*layer, setOpacity:alpha];
                }
                let z: f64 = if waiting { -1. } else { 0. };
                let current: f64 = objc2::msg_send![&*layer, zPosition];
                if current != z {
                    let _: () = objc2::msg_send![&*layer, setZPosition: z];
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn watch_pip(
        &self,
        key: ViewKey,
        navigation: u64,
        since: std::time::Instant,
        proxy: WindowProxy,
    ) {
        use block2::RcBlock;
        use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
        use objc2_foundation::{NSError, NSString};
        use objc2_web_kit::WKContentWorld;
        use wry::WebViewExtMacOS;

        let mtm = MainThreadMarker::new().expect("WebView on UI thread");
        let finished = RcBlock::new(move |object: *mut AnyObject, error: *mut NSError| {
            // SAFETY: WebKit supplies a live object or nil during this callback.
            let state = if error.is_null() {
                unsafe { Retained::retain(object) }
                    .and_then(|o| o.downcast::<NSString>().ok())
                    .map(|s| s.to_string())
            } else {
                None
            };
            let result = match state.as_deref() {
                Some("pip") => "pip",
                Some("return") => "return",
                Some("idle") => "idle",
                _ => "dismiss",
            };
            let _ = proxy.send_event(Message::PipSample(key, navigation, since, result));
        });
        // SAFETY: live main-thread WebView, main frame, fixed isolated script.
        // WebKit copies the block. Only native state identifies the source.
        unsafe {
            let world = WKContentWorld::defaultClientWorld(mtm);
            self.web
                .webview()
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(include_str!("../assets/pip-return.js")),
                    None,
                    &world,
                    Some(&finished),
                );
        }
    }

    // Wait for WebKit to commit the frame after the animation callbacks.
    // Request only one point, never read, transfer or retain any pixels.
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn wait_for_composite(&self, when: std::time::Instant, proxy: WindowProxy) {
        use block2::RcBlock;
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSImage;
        use objc2_foundation::{NSError, NSPoint, NSRect, NSSize};
        use objc2_web_kit::WKSnapshotConfiguration;
        use wry::WebViewExtMacOS;

        let mtm = MainThreadMarker::new().expect("WebView on UI thread");
        let finished = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            if !image.is_null() && error.is_null() {
                let _ = proxy.send_event(Message::ClosePainted(when));
            }
        });
        // SAFETY: live main-thread WKWebView, macOS 11+, copied completion
        // block. A failed or suspended render leaves the bounded fallback active.
        unsafe {
            let config = WKSnapshotConfiguration::new(mtm);
            config.setRect(NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.)));
            config.setAfterScreenUpdates(true);
            self.web
                .webview()
                .takeSnapshotWithConfiguration_completionHandler(Some(&config), &finished);
        }
    }

    // didFinishNavigation is a load notification, not a compositing fence.
    // Give WebKit a rendering pass between callbacks in its isolated world.
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn after_start_frame(&self, key: ViewKey, proxy: WindowProxy) {
        self.after_frame(key, proxy, None);
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn after_frame(
        &self,
        key: ViewKey,
        proxy: WindowProxy,
        closing: Option<std::time::Instant>,
    ) {
        use block2::RcBlock;
        use objc2::{MainThreadMarker, runtime::AnyObject};
        use objc2_foundation::{NSError, NSString};
        use objc2_web_kit::WKContentWorld;
        use wry::WebViewExtMacOS;

        let mtm = MainThreadMarker::new().expect("WebView on UI thread");
        let script = NSString::from_str(if closing.is_some() {
            "if (document.readyState === 'loading') await new Promise(done => \
             document.addEventListener('DOMContentLoaded', done, {once: true})); \
             await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done())));"
        } else {
            "if (document.hidden || location.href !== 'about:blank') return; \
             await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done())));"
        });
        let finished = RcBlock::new(move |_: *mut AnyObject, error: *mut NSError| {
            let message = match closing {
                Some(when) if error.is_null() => Message::CloseFrame(key, when),
                Some(_) => return,
                None => Message::StartPainted(key),
            };
            let _ = proxy.send_event(message);
        });
        // SAFETY: macOS 11+ on the main thread. No arguments or frame
        // pointers are supplied. WebKit copies the completion block and
        // no object from the document is read or passed to the app.
        unsafe {
            let world = WKContentWorld::defaultClientWorld(mtm);
            self.web
                .webview()
                .callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &script,
                    None,
                    None,
                    &world,
                    Some(&finished),
                );
        }
    }

    pub fn stop_review_navigation(&self) {
        #[cfg(target_os = "macos")]
        #[allow(unsafe_code)]
        {
            use wry::WebViewExtMacOS;
            // SAFETY: WryView belongs to the UI thread and still owns its child.
            unsafe {
                self.web.webview().stopLoading();
            }
        }
    }
    pub fn inspect(
        &self,
        surface: Surface,
        b: Bounds,
        scale: f64,
        reply: impl Fn(bool) + Send + 'static,
    ) -> wry::Result<()> {
        let real = self.web.bounds()?;
        let size = real.size.to_logical::<f64>(scale);
        let pos = real.position.to_logical::<f64>(scale);
        let near = |x: f64, y: f64| (x - y).abs() <= 1.;
        let ok = near(pos.x, b.x)
            && near(pos.y, b.y)
            && near(size.width, b.width)
            && near(size.height, b.height);
        #[cfg(target_os = "linux")]
        let ok = ok && gtk_host::allocated(&self.web, b);
        let role = match surface {
            Surface::Shell => "shell",
            Surface::Content => "content",
            Surface::Ai => "ai",
        };
        self.web.evaluate_script_with_callback(&format!("document.body?.dataset.surface === '{role}' && Math.abs(innerWidth - {}) <= 1 && Math.abs(innerHeight - {}) <= 1",b.width,b.height),move|v|reply(ok && v=="true"))
    }
}
impl crate::view::NavigationView for WryView {
    fn url(&self) -> wry::Result<String> {
        self.web.url()
    }
    fn load_url(&self, u: &str) -> wry::Result<()> {
        #[cfg(target_os = "windows")]
        self.pending_html.cancel_intent();
        self.capture_document_changed();
        self.pin();
        #[cfg(target_os = "macos")]
        if u.starts_with("file:///") {
            use objc2_foundation::{NSString, NSURL};
            use wry::WebViewExtMacOS;
            let invalid = || std::io::Error::other("Cannot open local document");
            let file = NSURL::URLWithString(&NSString::from_str(u)).ok_or_else(invalid)?;
            // SAFETY: main thread, retained file URL. Grant only the file, never its parent.
            #[allow(unsafe_code)]
            unsafe {
                self.web
                    .webview()
                    .loadFileURL_allowingReadAccessToURL(&file, &file)
            }
            .ok_or_else(invalid)?;
            return Ok(());
        }
        self.web.load_url(u)
    }
    fn go_back(&self) -> wry::Result<()> {
        self.traverse(WebView::go_back)
    }
    fn go_forward(&self) -> wry::Result<()> {
        self.traverse(WebView::go_forward)
    }
    fn can_go_back(&self) -> wry::Result<bool> {
        self.web.can_go_back()
    }
    fn can_go_forward(&self) -> wry::Result<bool> {
        self.web.can_go_forward()
    }
    fn reload(&self) -> wry::Result<()> {
        #[cfg(target_os = "windows")]
        self.pending_html.cancel_intent();
        self.capture_document_changed();
        self.pin();
        self.web.reload()
    }
    fn focus(&self) -> wry::Result<()> {
        self.web.focus()
    }
    #[cfg(debug_assertions)]
    fn open_devtools(&self) {
        self.pin();
        self.web.open_devtools()
    }
    fn zoom(&self, scale: f64) -> wry::Result<()> {
        self.web.zoom(scale)
    }
    fn evaluate_script(&self, js: &str) -> wry::Result<()> {
        self.web.evaluate_script(js)
    }
    fn evaluate_script_with_callback(
        &self,
        js: &str,
        reply: impl Fn(String) + Send + 'static,
    ) -> wry::Result<()> {
        self.web.evaluate_script_with_callback(js, reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_tab_fits_webview() {
        let bytes = vec![255; crate::wallpaper::MAX_JPEG];
        let html = super::new_tab_html("custom", Some(&bytes));
        assert_eq!(new_tab_html("eva", Some(&bytes)), new_tab_html("eva", None));
        assert!(new_tab_html("eva", None).len() < 40_000);
        for name in [
            "custom",
            "minimal",
            "white",
            "circuit",
            "porcelain",
            "tokyo",
            "night",
            "edge",
            "mountains",
            "forest",
            "sakura",
        ] {
            let page = new_tab_html(name, None);
            assert!(!page.contains(include_str!("../assets/eva.svg")));
            assert!(!page.contains("@@"));
        }
        assert_eq!(
            shell_html().contains(r#"id="extensions" hidden"#),
            !cfg!(any(
                target_os = "windows",
                target_os = "linux",
                all(target_os = "macos", feature = "macos-bitwarden")
            ))
        );
        #[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
        let vault = objc2::available!(macos = 15.4);
        #[cfg(not(all(target_os = "macos", feature = "macos-bitwarden")))]
        let vault = false;
        assert_eq!(shell_html().contains(r#"id="vault-key" hidden"#), !vault);
        assert!(!shell_html().contains("@@"));
        assert!(!shell_html().contains(include_str!("../assets/glass-shell.css")));
        assert!(!include_str!("../assets/ai.html").contains(include_str!("../assets/day-ai.css")));
        assert!(!html.contains("window.ipc"));
        assert!(html.encode_utf16().count() * 2 < 2 * 1024 * 1024);
        assert!(!html.contains("@@"));
    }
    #[test]
    fn local_navigation_is_one_shot() {
        let mut g = FileGate::default();
        let f = Url::parse("file:///tmp/demo.html").unwrap();
        assert!(!g.accept(f.as_str()));
        g.grant(&f);
        assert!(g.accept(f.as_str()));
        assert!(!g.accept(f.as_str()));
        g.grant(&f);
        assert!(g.accept("https://example.com"));
        assert!(!g.accept(f.as_str()));
    }
    #[test]
    fn rejects_untrusted_schemes() {
        let mut g = FileGate::default();
        for u in [
            "javascript:void(0)",
            "custom:abc",
            "file://share/demo",
            "data:text/html,x",
            "https://name:password@example.com",
        ] {
            assert!(!g.accept(u));
            assert!(!is_network(u));
        }
    }
}
