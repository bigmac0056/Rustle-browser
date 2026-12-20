use WKWebExtensionContextPermissionStatus as Status;
use objc2_app_kit::{NSPopover, NSPopoverBehavior, NSView, NSViewController};
use objc2_foundation::{NSPoint, NSRect, NSRectEdge, NSSize};
use tao::{platform::macos::WindowExtMacOS, window::Window as BrowserWindow};

pub fn anchor(obj: &serde_json::Value, width: f64, height: f64) -> Option<(f64, f64)> {
    let x = obj.get("x")?.as_u64()? as f64;
    let y = obj.get("y")?.as_u64()? as f64;
    (obj.as_object()?.len() == 4 && x <= width && y <= height).then_some((x, y))
}

// Keep a random namespace per ordinary profile, independent of its website
// store. Never fall back to WebKit's shared default extension controller.
fn controller_id(dir: &Path) -> std::io::Result<Retained<objc2_foundation::NSUUID>> {
    crate::storage::profile_uuid(dir, "extensions.uuid")
}

fn controller(
    store: &WKWebsiteDataStore,
    id: Option<&objc2_foundation::NSUUID>,
) -> Retained<WKWebExtensionController> {
    let mtm = MainThreadMarker::new().unwrap();
    // Called only on the AppKit thread after the macOS version check.
    unsafe {
        let cc = match id {
            Some(id) => WKWebExtensionControllerConfiguration::configurationWithIdentifier(id, mtm),
            None => WKWebExtensionControllerConfiguration::nonPersistentConfiguration(mtm),
        };
        let base = WKWebViewConfiguration::new(mtm);
        base.setWebsiteDataStore(store);
        base.setApplicationNameForUserAgent(Some(&NSString::from_str(
            "Rustle/0.1.0 Chrome/134.0 WebExtension-Lab",
        )));
        cc.setWebViewConfiguration(Some(&base));
        cc.setDefaultWebsiteDataStore(Some(store));
        WKWebExtensionController::initWithConfiguration(WKWebExtensionController::alloc(mtm), &cc)
    }
}

type Host = Retained<RustleLabTab>;
fn attach(ctl: &WKWebExtensionController, web: &wry::WebView, parent: Option<&Host>) -> Host {
    let obj = RustleLabTab::alloc(MainThreadMarker::new().unwrap()).set_ivars(State::new(
        web.webview().into_super(),
        parent.map(|p| p.ivars().web.clone()),
    ));
    unsafe {
        let tab: Host = msg_send![super(obj), init];
        if parent.is_none() {
            ctl.setDelegate(Some(ProtocolObject::from_ref(&*tab)));
        }
        ctl.didOpenWindow(Window::from_ref(&*tab));
        ctl.didOpenTab(Tab::from_ref(&*tab));
        ctl.didActivateTab_previousActiveTab(Tab::from_ref(&*tab), None);
        ctl.didFocusWindow(Some(Window::from_ref(&*tab)));
        tab
    }
}
fn detach(ctl: &WKWebExtensionController, tab: Host) {
    if let Some(PromptRequest { done, .. }) = tab.ivars().pending.take() {
        done.call((std::ptr::null_mut(), std::ptr::null_mut()));
    }
    unsafe {
        ctl.didCloseTab_windowIsClosing(Tab::from_ref(&*tab), true);
        ctl.didCloseWindow(Window::from_ref(&*tab));
        if tab.ivars().parent.is_none() {
            ctl.setDelegate(None);
        }
    }
}
// Only the verified vault popup gets this check. Never inspect a site,
// a local extension, or a passkey confirmation window.
struct VaultLoad {
    started: Instant,
    retried: bool,
    result: Option<Shared<AtomicU8>>,
}

impl VaultLoad {
    fn stalled(&mut self, web: &wry::WebView) -> bool {
        // Decide and reload in one JS turn so a newly rendered form cannot
        // appear between the check and the reload. Return no vault content.
        const EMPTY: &str = r#"!document.querySelector('input, textarea, button, select, a[href], [contenteditable], [role="button"]') &&
            (!document.body || !document.body.innerText.trim())"#;
        let elapsed = self.started.elapsed();
        if !self.retried && elapsed >= Duration::from_secs(6) {
            self.retried = true;
            self.started = Instant::now();
            let _ = web.evaluate_script(&format!(
                "if (document.readyState === 'complete' && ({EMPTY})) {{ location.reload(); }}"
            ));
        } else if let Some(result) = &self.result {
            return match result.load(MemoryOrder::Relaxed) {
                0 => elapsed >= Duration::from_secs(5),
                1 => false,
                _ => true,
            };
        } else if self.retried && elapsed >= Duration::from_secs(9) {
            let result = Shared::new(AtomicU8::new(0));
            self.result = Some(result.clone());
            self.started = Instant::now();
            let _ = web.evaluate_script_with_callback(&format!("!!({EMPTY})"), move |value| {
                result.store(if value == "false" { 1 } else { 2 }, MemoryOrder::Relaxed);
            });
        }
        false
    }
}

const BITWARDEN_APP: &str = "/Applications/Bitwarden.app";

pub fn open_bitwarden_desktop() {
    if !Path::new(BITWARDEN_APP).is_dir() {
        return warn("Установите Bitwarden в папку «Программы» или откройте расширение через меню 🧩.");
    }
    if !std::process::Command::new("/usr/bin/open")
        .arg(BITWARDEN_APP)
        .status()
        .is_ok_and(|s| s.success())
    {
        warn("Не удалось открыть приложение Bitwarden.");
    }
}

fn vault_unavailable() {
    let message = "Панель Bitwarden не загрузилась. Закройте её и попробуйте снова.";
    if !Path::new(BITWARDEN_APP).is_dir() {
        return warn(message);
    }
    let open = "Открыть приложение Bitwarden";
    let choice = rfd::MessageDialog::new()
        .set_title("Bitwarden в Rustle")
        .set_description(message)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            open.into(),
            "Закрыть".into(),
        ))
        .show();
    if choice == rfd::MessageDialogResult::Custom(open.into()) {
        open_bitwarden_desktop();
    }
}

struct Popup {
    vault_load: Option<VaultLoad>,
    pop: Retained<NSPopover>,
    web: Option<wry::WebView>,
    prompt: Option<(Host, String)>,
}
impl Drop for Popup {
    fn drop(&mut self) {
        self.pop.close();
    }
}
fn popup(
    win: &BrowserWindow,
    at: (f64, f64),
    ctx: &WKWebExtensionContext,
    url: String,
) -> Option<Popup> {
    let page = url.split('#').next()?.to_owned();
    let web = WebViewBuilder::new()
        .with_webview_configuration(unsafe { ctx.webViewConfiguration() }?)
        .with_navigation_handler(move |u| u.split('#').next() == Some(&page))
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .build_as_child(win)
        .ok()?;
    let wk = web.webview();
    wk.removeFromSuperview();
    let h = win
        .inner_size()
        .to_logical::<f64>(win.scale_factor())
        .height;
    // Wry creates fixed-size child views. This one now belongs to AppKit.
    use objc2_app_kit::NSAutoresizingMaskOptions as Mask;
    let size = NSSize::new(392., (h - 110.).clamp(320., 570.));
    wk.setFrameSize(size);
    wk.setAutoresizingMask(Mask::ViewWidthSizable | Mask::ViewHeightSizable);
    let pop = present(win, at, &wk, size)?;
    if web.load_url(&url).is_err() {
        pop.close();
        return None;
    }
    let _ = web.focus();
    Some(Popup {
        vault_load: None,
        pop,
        web: Some(web),
        prompt: None,
    })
}

fn present(
    win: &BrowserWindow,
    at: (f64, f64),
    content: &NSView,
    size: NSSize,
) -> Option<Retained<NSPopover>> {
    let mtm = MainThreadMarker::new()?;
    let pop = NSPopover::new(mtm);
    pop.setAnimates(false);
    pop.setBehavior(NSPopoverBehavior::Transient);
    let vc = NSViewController::new(mtm);
    vc.setView(content);
    pop.setContentViewController(Some(&vc));
    pop.setContentSize(size);
    position(win, at, pop)
}

fn position(win: &BrowserWindow, at:(f64, f64), pop:Retained<NSPopover>) -> Option<Retained<NSPopover>> {
    // Tao owns the positioning view throughout the call. AppKit owns the popup content.
    let view = unsafe { &*win.ns_view().cast::<NSView>() };
    let h = view.bounds().size.height;
    let y = if view.isFlipped() { at.1 } else { h - at.1 };
    pop.showRelativeToRect_ofView_preferredEdge(
        NSRect::new(NSPoint::new(at.0, y), NSSize::new(1., 1.)),
        view,
        if at.1 < h / 2. {
            NSRectEdge::MinY
        } else {
            NSRectEdge::MaxY
        },
    );
    if !pop.isShown() {
        return None;
    }
    Some(pop)
}

use objc2_app_kit::{NSButton, NSScrollView};
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<usize>>]
    struct RustleExtensionActions;
    impl RustleExtensionActions {
        #[unsafe(method(selectExtensionAction:))]
        fn select(&self, button:&NSButton) {
            self.ivars().set(usize::try_from(button.tag()).ok());
        }
    }
);
struct ActionMenu {
    pop: Retained<NSPopover>,
    target: Retained<RustleExtensionActions>,
    commands: Vec<Command>,
    owner: tao::window::WindowId,
    tab: String,
    site: Option<String>,
}
impl Drop for ActionMenu {
    fn drop(&mut self) {
        self.pop.close();
    }
}

fn local_page(path: &Path) -> Option<String> {
    fn regular(dir: &Path) -> Option<()> {
        for f in std::fs::read_dir(dir).ok()? {
            let f = f.ok()?;
            let kind = f.file_type().ok()?;
            if kind.is_dir() {
                regular(&f.path())?
            } else if !kind.is_file() {
                return None;
            }
        }
        Some(())
    }
    if path.is_symlink() || path.to_str().is_none() {
        return None;
    }
    let file = path.join("manifest.json");
    if file.symlink_metadata().ok()?.len() > 262144 {
        return None;
    }
    regular(path)?;
    let m: serde_json::Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    if m["manifest_version"] != 3
        || !m.as_object()?.keys().all(|k| {
            matches!(
                k.as_str(),
                "manifest_version"
                    | "name"
                    | "description"
                    | "version"
                    | "action"
                    | "icons"
                    | "default_locale"
            )
        })
    {
        return None;
    }
    let page = m["action"]["default_popup"].as_str()?;
    (page.ends_with(".html")
        && page.split('/').all(|s| {
            !matches!(s, "" | "." | "..")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        && path.join(page).is_file())
    .then(|| page.to_owned())
}

struct Local {
    _controller: Retained<WKWebExtensionController>,
    ctx: Retained<WKWebExtensionContext>,
    page: String,
}
use std::sync::{
    Arc as Shared,
    atomic::{AtomicU8, Ordering as MemoryOrder},
};
#[derive(Default, Clone, Copy)]
enum PromptStage {
    #[default]
    Waiting,
    Requested,
    Displayed,
    Inactive,
    WrongOrigin,
    Busy,
    Failed,
}
impl PromptStage {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Запрос окна от Bitwarden не поступал.",
            Self::Requested => "Bitwarden запросил окно.",
            Self::Displayed => "Rustle показал окно выбора ключа.",
            Self::Inactive => "В момент запроса окно Rustle не было активно.",
            Self::WrongOrigin => "Адрес вкладки изменился или доступ к сайту не выдан.",
            Self::Busy => "В момент запроса была открыта другая панель.",
            Self::Failed => "WebKit не смог показать окно выбора ключа.",
        }
    }
}
type Loaded = Rc<RefCell<Option<Option<Retained<WKWebExtension>>>>>;
struct Pending {
    result: Loaded,
    local: Option<String>,
}
#[derive(Default)]
struct Session {
    host: Option<Host>,
    stage: PromptStage,
    probe: Option<(Instant, Shared<AtomicU8>)>,
    panel: Option<Popup>,
    owner: Option<tao::window::WindowId>,
    tab_id: Option<String>,
    at: (f64, f64),
    bw: Option<Retained<WKWebExtensionContext>>,
    local: Option<Local>,
    pending: Option<Pending>,
    startup: Option<(Instant, Rc<Cell<Option<bool>>>)>,
    vault_wake: Option<(Instant, Rc<Cell<Option<bool>>>)>,
    access: Access,
    restoring: bool,
}
pub struct Panels {
    pub ctl: Retained<WKWebExtensionController>,
    actions: RefCell<Option<ActionMenu>>,
    session: RefCell<Session>,
    ephemeral: bool,
    storage_available: bool,
    dir: std::path::PathBuf,
}
enum Command {
    Check,
    AllSites,
    Vault,
    Toggle(String),
    Disable,
    Load,
    Local,
    Remove,
    Cancel,
}
fn warn(message: &str) {
    rfd::MessageDialog::new()
        .set_title("Расширения Rustle")
        .set_description(message)
        .show();
}
fn site(web: &wry::WebView) -> Option<String> {
    https_origin(&web.url().ok()?)
}
fn https_origin(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    (u.scheme() == "https" && u.port().is_none() && u.host_str().is_some())
        .then(|| format!("{}/", u.origin().ascii_serialization()))
}
fn permission(ctx: &WKWebExtensionContext, url: &str, allow: bool) {
    if let Some(ns) = NSURL::URLWithString(&NSString::from_str(url)) {
        unsafe {
            ctx.setPermissionStatus_forURL(
                if allow {
                    Status::GrantedExplicitly
                } else {
                    Status::DeniedExplicitly
                },
                &ns,
            );
        }
    }
}
const SETTINGS: &str = "bitwarden-v1.json";

#[derive(Default, Clone, serde::Serialize, serde::Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Access {
    enabled: bool,
    all_https: bool,
    allowed: std::collections::BTreeSet<String>,
    blocked: std::collections::BTreeSet<String>,
}
impl Access {
    fn exceptions(&self) -> &std::collections::BTreeSet<String> {
        if self.all_https {
            &self.blocked
        } else {
            &self.allowed
        }
    }
    fn allows(&self, origin: &str) -> bool {
        self.enabled
            && https_origin(origin).as_deref() == Some(origin)
            && !SERVICES.contains(&origin)
            && (self.all_https != self.exceptions().contains(origin))
    }
    fn toggle(&mut self, url: String) {
        let (active, inactive) = if self.all_https {
            (&mut self.blocked, &mut self.allowed)
        } else {
            (&mut self.allowed, &mut self.blocked)
        };
        inactive.remove(&url);
        if !active.remove(&url) {
            active.insert(url);
        }
    }
    fn read(dir: &Path) -> Option<Self> {
        let path = dir.join(SETTINGS);
        crate::storage::check_file(&path).ok()?;
        if path.metadata().ok()?.len() > 8192 {
            return None;
        }
        let prefs: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (prefs.enabled
            && prefs.allowed.len() <= 32
            && prefs.blocked.len() <= 32
            && prefs.allowed.is_disjoint(&prefs.blocked)
            && prefs.allowed.iter().chain(&prefs.blocked).all(|u| {
                u.len() <= 100
                    && https_origin(u).as_ref() == Some(u)
                    && !SERVICES.contains(&u.as_str())
            }))
        .then_some(prefs)
    }
    fn save(&self, dir: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        crate::storage::save_private(dir, SETTINGS, &bytes)
    }
    fn apply(&self, ctx: &WKWebExtensionContext, previous: &Self) {
        for old in previous.exceptions().difference(self.exceptions()) {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(old)) {
                unsafe {
                    ctx.setPermissionStatus_forURL(Status::Unknown, &url);
                }
            }
        }
        unsafe {
            let pattern = WKWebExtensionMatchPattern::matchPatternWithString(
                &NSString::from_str("https://*/*"),
                MainThreadMarker::new().unwrap(),
            )
            .expect("valid HTTPS match pattern");
            ctx.setPermissionStatus_forMatchPattern(
                if self.all_https {
                    Status::GrantedExplicitly
                } else {
                    Status::Unknown
                },
                &pattern,
            );
        }
        for url in self.exceptions() {
            permission(ctx, url, !self.all_https);
        }
    }
}
fn manager_dir() -> Option<std::path::PathBuf> {
    #[cfg(all(debug_assertions, feature = "webkit-lab"))]
    return Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.stage1-local/ext-qa/manager-v3"));
    #[cfg(not(all(debug_assertions, feature = "webkit-lab")))]
    {
        let exe = std::env::current_exe().ok()?;
        let mac = exe.parent()?;
        let contents = mac.parent()?;
        if !mac.ends_with("MacOS") || !contents.ends_with("Contents") { return None; }
        let resources = contents.join("Resources");
        if resources.is_symlink() { return None; }
        Some(resources.join("Bitwarden"))
    }
}
const SERVICES: [&str; 4] = [
    "https://api.bitwarden.com/",
    "https://identity.bitwarden.com/",
    "https://api.bitwarden.eu/",
    "https://identity.bitwarden.eu/",
];
impl Panels {
    pub fn new(store: &WKWebsiteDataStore, dir: &Path) -> Self {
        let id = controller_id(dir).ok();
        let panels = Self {
            ctl: controller(store, id.as_deref()),
            storage_available: id.is_some(),
            actions: Default::default(),
            session: Default::default(),
            ephemeral: unsafe { !store.isPersistent() },
            dir: dir.into(),
        };
        if panels.storage_available
            && let Some(access) = Access::read(dir)
            && let Some(root) = manager_dir().filter(|p| verified(p))
        {
            let mut s = panels.session.borrow_mut();
            s.access = access;
            s.restoring = true;
            panels.start(&mut s, &root, None);
        }
        panels
    }
    pub fn open_menu(&self, win: &BrowserWindow, web: &wry::WebView, at: (f64, f64)) {
        if let Some(menu) = self.actions.take()
            && menu.pop.isShown()
        {
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let items = self.menu(web);
        let height = items.len() as f64 * 36. + 20.;
        let size = NSSize::new(352., height.min(340.));
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::default(), NSSize::new(size.width, height)),
        );
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::default(), size),
        );
        scroll.setHasVerticalScroller(height > size.height);
        scroll.setDrawsBackground(false);
        let obj = RustleExtensionActions::alloc(mtm).set_ivars(Cell::new(None));
        let target: Retained<RustleExtensionActions> = unsafe { msg_send![super(obj), init] };
        let mut commands = Vec::new();
        for (i, (text, cmd)) in items.into_iter().enumerate() {
            let title = NSString::from_str(&text);
            // The action target lives with the popover; no browser commands run inside AppKit tracking.
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &title,
                    Some(&target),
                    Some(objc2::sel!(selectExtensionAction:)),
                    mtm,
                )
            };
            button.setTag(i as isize);
            button.setToolTip(Some(&title));
            button.setFrame(NSRect::new(
                NSPoint::new(10., height - 45. - 36. * i as f64),
                NSSize::new(328., 34.),
            ));
            view.addSubview(&button);
            commands.push(cmd);
        }
        scroll.setDocumentView(Some(&view));
        view.scrollPoint(NSPoint::new(0., height - size.height));
        let Some(pop) = present(win, at, &scroll, size) else {
            return;
        };
        self.session.borrow_mut().at = at;
        self.actions.replace(Some(ActionMenu {
            pop,
            target,
            commands,
            owner: win.id(),
            tab: web.id().to_owned(),
            site: site(web),
        }));
    }

    pub fn poll_menu(&self, win: &BrowserWindow, web: Option<&wry::WebView>) {
        let mut slot = self.actions.borrow_mut();
        let Some(menu) = slot.as_mut() else { return };
        if menu.owner != win.id() {
            if win.is_focused() {
                slot.take();
            }
            return;
        }
        let Some(web) = web.filter(|w| w.id() == menu.tab && site(w) == menu.site) else {
            slot.take();
            return;
        };
        if let Some(i) = menu
            .target
            .ivars()
            .take()
            .filter(|i| *i < menu.commands.len())
        {
            let cmd = menu.commands.swap_remove(i);
            slot.take();
            drop(slot);
            let at = self.session.borrow().at;
            self.choose(cmd, win, web, at);
        } else if !menu.pop.isShown() {
            slot.take();
        }
    }
    fn menu(&self, web: &wry::WebView) -> Vec<(String, Command)> {
        let s = self.session.borrow();
        if s.pending.is_some() || s.startup.is_some() {
            return vec![("Отменить загрузку расширения".into(), Command::Cancel)];
        }
        let mut v = vec![(
            if s.bw.is_some() {
                "Открыть Bitwarden · Настройки"
            } else {
                "Включить Bitwarden"
            }
            .into(),
            Command::Vault,
        )];
        if s.bw.is_some() {
            let access = &s.access;
            v.push((
                if access.all_https {
                    "Отключить доступ ко всем HTTPS-сайтам"
                } else {
                    "Разрешить на всех HTTPS-сайтах"
                }
                .into(),
                Command::AllSites,
            ));
            let current = site(web).filter(|u| !SERVICES.contains(&u.as_str()));
            if current.as_deref().is_some_and(|url| access.allows(url)) {
                v.push(("Проверить подключение passkey".into(), Command::Check));
            }
            let mut sites = access.exceptions().clone();
            if let Some(url) = current {
                sites.insert(url);
            }
            for url in sites {
                if url.len() > 100
                    || (access.exceptions().len() >= 32 && !access.exceptions().contains(&url))
                {
                    continue;
                }
                let action = if access.allows(&url) {
                    "Запретить"
                } else {
                    "Разрешить"
                };
                v.push((
                    format!(
                        "{action} Bitwarden · {}",
                        url.trim_start_matches("https://").trim_end_matches('/')
                    ),
                    Command::Toggle(url),
                ));
            }
            v.push(("Отключить Bitwarden".into(), Command::Disable));
        }
        if s.local.is_some() {
            v.push(("Открыть локальную панель".into(), Command::Local));
            v.push(("Выгрузить локальную панель".into(), Command::Remove));
        } else {
            v.push((
                "Загрузить из папки… · MV3 без разрешений".into(),
                Command::Load,
            ));
        }
        v
    }
    fn close(&self, s: &mut Session) {
        s.vault_wake = None;
        if let Some(mut p) = s.panel.take()
            && let Some((tab, _)) = p.prompt.take()
        {
            detach(&self.ctl, tab);
            if let Some(host) = &s.host {
                unsafe {
                    self.ctl.didFocusWindow(Some(Window::from_ref(&**host)));
                }
            }
        }
    }
    fn reset(&self, s: &mut Session) {
        self.close(s);
        if let Some(host) = s.host.take() {
            detach(&self.ctl, host);
        }
        s.stage = PromptStage::Waiting;
        s.probe = None;
        s.owner = None;
        s.tab_id = None;
    }
    fn start(&self, s: &mut Session, path: &Path, local: Option<String>) {
        let result: Loaded = Default::default();
        let ready = result.clone();
        let callback = RcBlock::new(move |ext: *mut WKWebExtension, err: *mut NSError| {
            ready.replace(Some(if err.is_null() {
                unsafe { Retained::retain(ext) }
            } else {
                None
            }));
        });
        let resource =
            NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&path.to_string_lossy()), true);
        s.pending = Some(Pending { result, local });
        unsafe {
            WKWebExtension::extensionWithResourceBaseURL_completionHandler(
                &resource,
                &callback,
                MainThreadMarker::new().unwrap(),
            );
        }
    }
    fn choose(&self, cmd: Command, win: &BrowserWindow, web: &wry::WebView, at: (f64, f64)) {
        let Ok(mut s) = self.session.try_borrow_mut() else {
            return;
        };
        self.close(&mut s);
        s.at = at;
        match cmd {
            Command::Vault if !self.storage_available => {
                warn(
                    "Не удалось открыть хранилище расширений этого профиля. Проверьте файл extensions.uuid и права доступа к каталогу профиля.",
                );
            }
            Command::Vault if s.bw.is_none() => {
                let Some(root) = manager_dir().filter(|p| verified(p)) else {
                    return warn(
                        "Bitwarden отсутствует или изменён. Установите сборку Rustle с проверенным расширением.",
                    );
                };
                self.start(&mut s, &root, None);
            }
            Command::Load => {
                let Some(dir) = rfd::FileDialog::new()
                    .set_title("Выберите папку доверенного расширения MV3")
                    .pick_folder()
                else {
                    return;
                };
                let Some(page) = local_page(&dir) else {
                    return warn(
                        "Выберите папку с manifest.json версии 3 и action.default_popup без разрешений, фоновых скриптов и ссылок.",
                    );
                };
                self.start(&mut s, &dir, Some(page));
            }
            Command::Cancel if s.pending.as_ref().is_some_and(|p| p.local.is_some()) => {
                s.pending = None
            }
            Command::Remove => {
                s.local = None;
                if s.bw.is_none() {
                    self.reset(&mut s);
                }
            }
            Command::Check => {
                // Diagnostic only. Never request a credential or use page output for authorization.
                let result = Shared::new(AtomicU8::new(0));
                s.probe = Some((Instant::now(), result.clone()));
                let _ = web.evaluate_script_with_callback(
                    "navigator.credentials?.get?.name === 'getWebAuthnCredential'",
                    move |value| {
                        result.store(if value == "true" { 1 } else { 2 }, MemoryOrder::Relaxed)
                    },
                );
            }
            Command::AllSites | Command::Toggle(_) => {
                let Some(ctx) = &s.bw else { return };
                let mut next = s.access.clone();
                if let Command::Toggle(url) = cmd {
                    next.toggle(url);
                } else {
                    next.all_https = !next.all_https;
                }
                if next.save(&self.dir).is_err() {
                    return warn("Не удалось сохранить разрешения. Изменения не применены.");
                }
                next.apply(ctx, &s.access);
                s.access = next;
                if site(web).is_some() {
                    warn(
                        "Разрешения сохранены. Обновите уже открытые страницы для применения изменений.",
                    );
                }
            }
            Command::Disable | Command::Cancel => {
                if Access::default().save(&self.dir).is_err() {
                    warn(
                        "Не удалось сохранить отключение. При перезапуске прежние разрешения могут восстановиться.",
                    );
                }
                s.pending = None;
                s.restoring = false;
                s.startup = None;
                self.reset(&mut s);
                if let Some(ctx) = &s.bw {
                    Access::default().apply(ctx, &s.access);
                    if unsafe { self.ctl.unloadExtensionContext_error(ctx) }.is_err() {
                        return warn("Не удалось отключить Bitwarden.");
                    }
                }
                s.access = Access::default();
                s.bw = None;
            }
            Command::Vault => self.wake_vault(&mut s),
            Command::Local => self.show(&mut s, win, true),
        }
    }
    fn wake_vault(&self, s: &mut Session) {
        let Some(ctx) = &s.bw else { return };
        // The MV3 worker can suspend after initial installation. Keep its
        // completion scoped to this request, independently of profile startup.
        let ready = Rc::new(Cell::new(None));
        s.vault_wake = Some((Instant::now(), ready.clone()));
        unsafe {
            ctx.loadBackgroundContentWithCompletionHandler(&RcBlock::new(
                move |err: *mut NSError| ready.set(Some(err.is_null())),
            ));
        }
    }
    fn show(&self, s: &mut Session, win: &BrowserWindow, local: bool) {
        let (ctx, page) = if local {
            let Some(l) = &s.local else { return };
            (&l.ctx, l.page.as_str())
        } else {
            let Some(b) = &s.bw else { return };
            (b, "popup/index.html?uilocation=popout")
        };
        // The verified action owns its popup, including extension origin,
        // tab association and dismissal. Never use it for a local panel or prompt.
        if !local && let Some(tab) = &s.host {
            // SAFETY: both objects belong to this live controller on the UI thread.
            let action = unsafe { ctx.actionForTab(Some(Tab::from_ref(&**tab))) };
            if let Some(action) = action && unsafe { action.presentsPopup() }
                && let Some(pop) = unsafe { action.popupPopover() }
                && let Some(pop) = position(win, s.at, pop) {
                s.panel = Some(Popup { pop, web:None, vault_load:None, prompt:None });
                return;
            }
        }
        if let Some(base) = unsafe { ctx.baseURL() }.absoluteString() {
            s.panel = popup(win, s.at, ctx, format!("{base}{page}"));
            if !local
                && let Some(panel) = &mut s.panel
            {
                panel.vault_load = Some(VaultLoad {
                    started: Instant::now(),
                    retried: false,
                    result: None,
                });
            }
        }
        if s.panel.is_none() {
            warn("Не удалось открыть панель расширения.")
        }
    }
    fn install(&self, s: &mut Session, ext: &WKWebExtension, local: Option<String>) -> bool {
        unsafe {
            let ctx = WKWebExtensionContext::contextForExtension(ext);
            if let Some(page) = local {
                let ctl = controller(
                    &WKWebsiteDataStore::nonPersistentDataStore(MainThreadMarker::new().unwrap()),
                    None,
                );
                ctx.setHasAccessToPrivateData(true);
                if ctl.loadExtensionContext_error(&ctx).is_err() {
                    return false;
                }
                s.local = Some(Local {
                    _controller: ctl,
                    ctx,
                    page,
                });
            } else {
                // WebKit generates a new runtime ID on every context creation.
                // Only the verified Bitwarden package may reuse this storage.
                ctx.setUniqueIdentifier(&NSString::from_str("rustle-bitwarden"));
                // Only the ordinary store is connected, even when it is ephemeral.
                ctx.setHasAccessToPrivateData(self.ephemeral);
                s.access.apply(&ctx, &Access::default());
                for url in SERVICES {
                    permission(&ctx, url, true);
                }
                for p in [
                    WKWebExtensionPermissionStorage,
                    WKWebExtensionPermissionScripting,
                    WKWebExtensionPermissionAlarms,
                    WKWebExtensionPermissionContextMenus,
                    WKWebExtensionPermissionWebNavigation,
                    WKWebExtensionPermissionWebRequest,
                ]
                .into_iter()
                .flatten()
                {
                    ctx.setPermissionStatus_forPermission(Status::GrantedExplicitly, p);
                }
                if self.ctl.loadExtensionContext_error(&ctx).is_err() {
                    return false;
                }
                let ready = Rc::new(Cell::new(None));
                s.startup = Some((Instant::now(), ready.clone()));
                ctx.loadBackgroundContentWithCompletionHandler(&RcBlock::new(
                    move |err: *mut NSError| ready.set(Some(err.is_null())),
                ));
                s.bw = Some(ctx);
            }
        }
        true
    }
    fn bind(&self, s: &mut Session, win: &BrowserWindow, web: &wry::WebView) {
        if s.tab_id.as_deref().is_some_and(|id| id != web.id())
            || s.host.as_ref().is_some_and(|host| {
                Retained::as_ptr(&host.ivars().web).cast::<()>()
                    != Retained::as_ptr(&web.webview()).cast::<()>()
            })
            || s.owner.is_some_and(|id| id != win.id())
        {
            self.reset(s);
        }
        s.owner = Some(win.id());
        s.tab_id.get_or_insert_with(|| web.id().to_owned());
        if s.bw.is_some() && s.host.is_none() {
            s.host = Some(attach(&self.ctl, web, None));
        }
    }

    // Bitwarden's document_start script needs sender.tab before the first
    // background message. Don't defer this binding to the next UI tick.
    pub fn activate(&self, win: &BrowserWindow, web: &wry::WebView, loading_changed: bool) {
        let Ok(mut s) = self.session.try_borrow_mut() else {return;};
        if s.bw.is_none() || (!win.is_focused() && s.owner != Some(win.id())) {
            return;
        }
        self.bind(&mut s, win, web);
        if loading_changed && let Some(tab) = &s.host {
            // SAFETY: live registered host on its controller's AppKit thread.
            unsafe {
                self.ctl.didChangeTabProperties_forTab(
                    WKWebExtensionTabChangedProperties::Loading | WKWebExtensionTabChangedProperties::URL,
                    Tab::from_ref(&**tab),
                );
            }
        }
    }
    pub fn tick(&self, win: &BrowserWindow, web: Option<&wry::WebView>) {
        let Ok(mut s) = self.session.try_borrow_mut() else {
            return;
        };
        if !win.is_focused() && s.owner != Some(win.id()) {
            return;
        }
        if s.bw.is_none() && s.pending.is_none() && s.local.is_none() {
            return;
        }
        let Some(web) = web else {
            if s.owner == Some(win.id()) {
                self.reset(&mut s);
            }
            return;
        };
        self.bind(&mut s, win, web);
        if s.panel.as_ref().is_some_and(|p| {
            !p.pop.isShown()
                || p.prompt.as_ref().is_some_and(|(t, origin)| {
                    t.ivars().closing.get() || site(web).as_ref() != Some(origin)
                })
        }) {
            self.close(&mut s);
        }
        if let Some(panel) = &mut s.panel
            && let Some(load) = &mut panel.vault_load
            && let Some(web) = &panel.web
            && load.stalled(web)
        {
            panel.vault_load = None;
            drop(s);
            return vault_unavailable();
        }
        if let Some((start, probe)) = &s.probe {
            let result = probe.load(MemoryOrder::Relaxed);
            if result != 0 || start.elapsed() > Duration::from_secs(3) {
                s.probe = None;
                if site(web).is_some_and(|o| s.access.allows(&o)) {
                    let info = match result {
                        1 => "Обработчик Bitwarden виден на текущей странице.",
                        2 => "Обработчик Bitwarden на текущей странице не обнаружен.",
                        _ => "Страница не ответила на проверку.",
                    };
                    let message = format!("{info}\n{}", s.stage.label());
                    drop(s);
                    warn(&message);
                    return;
                }
            }
        }
        let mut show = None;
        if win.is_focused()
            && let Some(result) = s.pending.as_ref().and_then(|p| p.result.take())
        {
            let local = s.pending.take().unwrap().local;
            show = Some(local.is_some());
            if !result.is_some_and(|ext| self.install(&mut s, &ext, local)) {
                s.restoring = false;
                return warn("WebKit не смог загрузить расширение.");
            }
        }
        if s.bw.is_some() && s.host.is_none() {
            s.host = Some(attach(&self.ctl, web, None));
        }
        if let Some((start, ready)) = &s.startup {
            match ready.get() {
                None if start.elapsed() < Duration::from_secs(15) => return,
                Some(true) if !win.is_focused() => return,
                Some(true) => {
                    s.startup = None;
                    s.access.enabled = true;
                    if std::mem::take(&mut s.restoring) {
                        let size = win.inner_size().to_logical::<f64>(win.scale_factor());
                        s.at = ((size.width - 150.).max(0.), 72.);
                    } else {
                        if s.access.save(&self.dir).is_err() {
                            warn(
                                "Не удалось сохранить включение Bitwarden для следующего запуска.",
                            );
                        }
                        show = Some(false);
                    }
                }
                _ => {
                    s.startup = None;
                    s.restoring = false;
                    self.reset(&mut s);
                    if let Some(ctx) = s.bw.take() {
                        unsafe {
                            let _ = self.ctl.unloadExtensionContext_error(&ctx);
                        }
                    }
                    return warn("Bitwarden не запустился. Попробуйте включить его снова.");
                }
            }
        }
        if let Some((start, ready)) = &s.vault_wake {
            if !win.is_focused() || s.panel.is_some() {
                s.vault_wake = None;
            } else if let Some(ok) = ready.get().or_else(|| {
                (start.elapsed() >= Duration::from_secs(8)).then_some(false)
            }) {
                s.vault_wake = None;
                if !ok {
                    drop(s);
                    return vault_unavailable();
                }
                show = Some(false);
            }
        }
        if let Some(local) = show {
            self.show(&mut s, win, local);
        }
        if let Some(PromptRequest { url, origin, done }) =
            s.host.as_ref().and_then(|h| h.ivars().pending.take())
        {
            s.stage = if !win.is_focused() {
                PromptStage::Inactive
            } else if origin
                .as_ref()
                .is_none_or(|o| site(web).as_ref() != Some(o) || !s.access.allows(o))
            {
                PromptStage::WrongOrigin
            } else if s.panel.is_some() {
                PromptStage::Busy
            } else {
                PromptStage::Requested
            };
            if matches!(s.stage, PromptStage::Requested)
                && let Some(origin) = origin
                && let Some(ctx) = &s.bw
                && let Some(mut p) = popup(win, s.at, ctx, url)
                && let Some(prompt_web) = &p.web
            {
                let tab = attach(&self.ctl, prompt_web, s.host.as_ref());
                let ptr = std::ptr::from_ref(Window::from_ref(&*tab)).cast_mut();
                p.prompt = Some((tab, origin));
                s.stage = PromptStage::Displayed;
                s.panel = Some(p);
                done.call((ptr, std::ptr::null_mut()));
            } else {
                if matches!(s.stage, PromptStage::Requested) {
                    s.stage = PromptStage::Failed;
                }
                done.call((std::ptr::null_mut(), std::ptr::null_mut()));
            }
        }
    }
}
#[test]
fn puzzle_bounds() {
    use serde_json::json;
    let item = json!({"v":1,"action":"openExtensions","x":116,"y":60});
    assert_eq!(anchor(&item, 160., 80.), Some((116., 60.)));
    assert_eq!(anchor(&item, 110., 80.), None);
    let mut bad = item;
    bad["action"]=json!("openBitwarden");
    assert_eq!(anchor(&bad,160.,80.),Some((116.,60.)));
    assert_eq!(anchor(&bad,160.,50.),None);
    bad["path"] = json!("/tmp");
    assert_eq!(anchor(&bad, 160., 80.), None);
}

#[test]
fn local_panel_manifest() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/macos-webkit");
    assert_eq!(
        local_page(&root.join("panel")).as_deref(),
        Some("panel.html")
    );
    assert!(local_page(&root.join("fixture")).is_none());
}

#[test]
fn site_grant_is_exact_and_https_only() {
    assert_eq!(
        https_origin("https://accounts.google.com/path?q=1").as_deref(),
        Some(LOGIN_ORIGIN)
    );
    assert_ne!(
        https_origin("https://accounts.google.com@example.org").as_deref(),
        Some(LOGIN_ORIGIN)
    );
    for url in [
        "http://example.org",
        "file:///private",
        "https://example.org:8443",
        "about:blank",
    ] {
        assert_eq!(https_origin(url), None);
    }
}

#[test]
fn bitwarden_profile_permissions() {
    let dir = std::env::temp_dir().join(format!("rustle-bw-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut access = Access {
        enabled: true,
        ..Default::default()
    };
    access.toggle(LOGIN_ORIGIN.into());
    access.save(&dir).unwrap();
    assert_eq!(Access::read(&dir), Some(access.clone()));
    assert!(Access::read(&dir.join("other")).is_none());
    assert!(access.allows(LOGIN_ORIGIN));
    assert!(!access.allows(ACCOUNT_ORIGIN));
    access.all_https = true;
    access.toggle(ACCOUNT_ORIGIN.into());
    access.save(&dir).unwrap();
    let mut restored = Access::read(&dir).unwrap();
    assert!(restored.allows(LOGIN_ORIGIN));
    assert!(restored.allows("https://example.org/"));
    assert!(!restored.allows(ACCOUNT_ORIGIN));
    assert!(!restored.allows("http://example.org/"));
    restored.all_https = false;
    assert!(restored.allows(LOGIN_ORIGIN));
    assert!(!restored.allows("https://example.org/"));
    restored.toggle(LOGIN_ORIGIN.into());
    restored.save(&dir).unwrap();
    assert!(!Access::read(&dir).unwrap().allows(LOGIN_ORIGIN));
    restored.toggle("https://example.org/path?q=1".into());
    restored.save(&dir).unwrap();
    assert!(Access::read(&dir).is_none());
    Access::default().save(&dir).unwrap();
    assert!(Access::read(&dir).is_none());
    std::fs::remove_file(dir.join(SETTINGS)).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[cfg(feature = "webkit-lab")]
fn check_site_access(ctx: &WKWebExtensionContext) {
    let injected = |origin| unsafe {
        let url = NSURL::URLWithString(&NSString::from_str(origin)).unwrap();
        ctx.hasAccessToURL(&url) && ctx.hasInjectedContentForURL(&url)
    };
    let mut previous = Access::default();
    let mut access = Access {
        enabled: true,
        ..Default::default()
    };
    access.toggle(LOGIN_ORIGIN.into());
    access.apply(ctx, &previous);
    assert!(injected(LOGIN_ORIGIN) && !injected(ACCOUNT_ORIGIN));
    previous = access.clone();
    access.all_https = true;
    access.apply(ctx, &previous);
    assert!(injected(LOGIN_ORIGIN) && injected(ACCOUNT_ORIGIN) && !injected("http://example.org/"));
    previous = access.clone();
    access.toggle(LOGIN_ORIGIN.into());
    access.apply(ctx, &previous);
    assert!(!injected(LOGIN_ORIGIN) && injected(ACCOUNT_ORIGIN));
    Access::default().apply(ctx, &access);
    assert!(!injected(LOGIN_ORIGIN) && !injected(ACCOUNT_ORIGIN));
}

#[test]
fn extension_controller_identity_is_stable_and_profile_local() {
    let dir = std::env::temp_dir().join(format!("rustle-controller-{}", std::process::id()));
    let other = dir.join("other");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&other).unwrap();
    let id = controller_id(&dir).unwrap().as_bytes();
    assert_eq!(id, controller_id(&dir).unwrap().as_bytes());
    assert_ne!(id, controller_id(&other).unwrap().as_bytes());
    let file = dir.join("extensions.uuid");
    std::fs::write(&file, [0; 16]).unwrap();
    assert!(controller_id(&dir).is_err());
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(other.join("extensions.uuid"), &file).unwrap();
    assert!(controller_id(&dir).is_err());
    std::fs::remove_file(file).unwrap();
    std::fs::remove_file(other.join("extensions.uuid")).unwrap();
    std::fs::remove_dir(other).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
