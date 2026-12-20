//! Shared test host and opt-in manager. Only used in a separate process.
use std::path::Path;

fn verified(root: &Path) -> bool {
    use sha2::{Digest, Sha256};
    fn files(path: &Path, list: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
        for item in std::fs::read_dir(path)? {
            let item = item?;
            let kind = item.file_type()?;
            if kind.is_dir() {
                files(&item.path(), list)?
            } else if kind.is_file() {
                list.push(item.path())
            } else {
                return Err(std::io::Error::other("Unexpected extension entry"));
            }
        }
        Ok(())
    }
    let mut paths = Vec::new();
    if root.is_symlink() || files(root, &mut paths).is_err() {
        return false;
    }
    paths.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    let mut d = Sha256::new();
    for file in paths {
        let Ok(data) = std::fs::read(&file) else {
            return false;
        };
        d.update(
            file.strip_prefix(root)
                .unwrap()
                .as_os_str()
                .as_encoded_bytes(),
        );
        d.update([0]);
        d.update(Sha256::digest(data));
    }
    d.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        == "ff6f8caf2f40cb972bc6d7676e39ae1ba25a794b3cb9a0884aaf5e09475dfff3"
}

pub fn launch() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static OPEN: AtomicBool = AtomicBool::new(false);
    if OPEN.swap(true, Ordering::AcqRel) {
        rfd::MessageDialog::new()
            .set_description("Менеджер уже открыт в отдельном окне Rustle.")
            .show();
        return;
    }
    let result = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .arg("--extension-manager")
            .spawn()
    });
    if let Ok(mut child) = result {
        std::thread::spawn(move || {
            let _ = child.wait();
            OPEN.store(false, Ordering::Release);
        });
    } else {
        OPEN.store(false, Ordering::Release);
        rfd::MessageDialog::new()
            .set_description("Не удалось открыть менеджер расширений")
            .show();
    }
}

#[allow(non_snake_case)]
pub fn run(manager: bool, smoke: bool) {
    use block2::RcBlock;
    use objc2::{DefinedClass, Message, define_class, msg_send, runtime::ProtocolObject};
    use objc2::{MainThreadOnly, rc::Retained};
    use objc2_foundation::{MainThreadMarker, NSError, NSString, NSURL};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
    use objc2_web_kit::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::{Duration, Instant},
    };
    use tao::{
        event::Event,
        event_loop::{ControlFlow, EventLoop},
        window::WindowBuilder,
    };
    use wry::{NewWindowResponse, PermissionResponse, WebViewBuilder, WebViewBuilderExtMacos};
    use wry::{WebViewBuilderExtDarwin, WebViewExtMacOS};
    type Tab = ProtocolObject<dyn WKWebExtensionTab>;
    type Window = ProtocolObject<dyn WKWebExtensionWindow>;
    type OpenResult = dyn Fn(*mut Window, *mut NSError);
    struct State {
        web: Retained<WKWebView>,
        pending: RefCell<Option<(String, block2::RcBlock<OpenResult>)>>,
        closing: Cell<bool>,
        parent: Option<Retained<WKWebView>>,
    }
    impl State {
        fn new(web: Retained<WKWebView>, parent: Option<Retained<WKWebView>>) -> Self {
            Self {
                web,
                pending: RefCell::new(None),
                closing: Cell::new(false),
                parent,
            }
        }
    }
    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = State]
        struct RustleLabTab;
        unsafe impl NSObjectProtocol for RustleLabTab {}
        unsafe impl WKWebExtensionTab for RustleLabTab {
            #[unsafe(method_id(webViewForWebExtensionContext:))]
            unsafe fn webViewForWebExtensionContext(
                &self,
                _ctx: &WKWebExtensionContext,
            ) -> Option<Retained<WKWebView>> {
                Some(self.ivars().web.clone())
            }
            #[unsafe(method_id(windowForWebExtensionContext:))]
            unsafe fn windowForWebExtensionContext(
                &self,
                _ctx: &WKWebExtensionContext,
            ) -> Option<Retained<Window>> {
                Some(Window::from_ref(self).retain())
            }
        }
        unsafe impl WKWebExtensionControllerDelegate for RustleLabTab {
            #[unsafe(method(webExtensionController:openNewWindowUsingConfiguration:forExtensionContext:completionHandler:))]
            unsafe fn webExtensionController_openNewWindowUsingConfiguration_forExtensionContext_completionHandler(
                &self,
                _ctl: &WKWebExtensionController,
                cfg: &WKWebExtensionWindowConfiguration,
                ctx: &WKWebExtensionContext,
                done: &block2::DynBlock<OpenResult>,
            ) {
                // Copy the callback before returning to WebKit. Tao owns native window creation.
                let urls = unsafe { cfg.tabURLs() };
                if urls.count() == 1 && self.ivars().pending.borrow().is_none() {
                    let base = unsafe { ctx.baseURL() }.absoluteString();
                    if let (Some(base), Some(url)) = (base, urls.objectAtIndex(0).absoluteString())
                    {
                        let url = url.to_string();
                        if passkey_popup(&base.to_string(), &url) {
                            self.ivars().pending.replace(Some((url, done.copy())));
                            return;
                        }
                    }
                }
                done.call((std::ptr::null_mut(), std::ptr::null_mut()));
            }
        }
        unsafe impl WKWebExtensionWindow for RustleLabTab {
            // Bitwarden computes popup coordinates from both frames.
            #[unsafe(method(frameForWebExtensionContext:))]
            unsafe fn frameForWebExtensionContext(
                &self,
                _: &WKWebExtensionContext,
            ) -> objc2_foundation::NSRect {
                self.ivars()
                    .web
                    .window()
                    .map(|w| w.frame())
                    .unwrap_or_default()
            }
            #[unsafe(method(screenFrameForWebExtensionContext:))]
            unsafe fn screenFrameForWebExtensionContext(
                &self,
                _: &WKWebExtensionContext,
            ) -> objc2_foundation::NSRect {
                self.ivars()
                    .web
                    .window()
                    .and_then(|w| w.screen())
                    .map(|s| s.frame())
                    .unwrap_or_default()
            }
            #[unsafe(method(focusForWebExtensionContext:completionHandler:))]
            unsafe fn focusForWebExtensionContext_completionHandler(
                &self,
                _: &WKWebExtensionContext,
                done: &block2::DynBlock<dyn Fn(*mut NSError)>,
            ) {
                if let Some(w) = self.ivars().web.window() {
                    w.makeKeyAndOrderFront(None);
                    w.makeFirstResponder(Some(&self.ivars().web));
                }
                done.call((std::ptr::null_mut(),));
            }
            #[unsafe(method(closeForWebExtensionContext:completionHandler:))]
            unsafe fn closeForWebExtensionContext_completionHandler(
                &self,
                _: &WKWebExtensionContext,
                done: &block2::DynBlock<dyn Fn(*mut NSError)>,
            ) {
                if let Some(parent) = &self.ivars().parent {
                    // The extension can resolve WebAuthn as soon as we call done.
                    // Restore the requesting view before that callback, not on the next tick.
                    if let Some(w) = self.ivars().web.window() {
                        w.orderOut(None);
                    }
                    if let Some(w) = parent.window() {
                        w.makeKeyAndOrderFront(None);
                        w.makeFirstResponder(Some(parent));
                    }
                    self.ivars().closing.set(true);
                }
                done.call((std::ptr::null_mut(),));
            }
            #[unsafe(method_id(tabsForWebExtensionContext:))]
            unsafe fn tabsForWebExtensionContext(
                &self,
                _ctx: &WKWebExtensionContext,
            ) -> Retained<NSArray<Tab>> {
                NSArray::from_slice(&[Tab::from_ref(self)])
            }
            #[unsafe(method_id(activeTabForWebExtensionContext:))]
            unsafe fn activeTabForWebExtensionContext(
                &self,
                _ctx: &WKWebExtensionContext,
            ) -> Option<Retained<Tab>> {
                Some(Tab::from_ref(self).retain())
            }
        }
    );
    if !objc2::available!(macos = 15.4) {
        if manager && !smoke {
            rfd::MessageDialog::new()
                .set_description("Для расширений нужна macOS 15.4 или новее")
                .show();
            return;
        }
        panic!("macOS 15.4+ required")
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let bit = manager
        || match std::env::args().nth(1).as_deref() {
            Some("bitwarden") => true,
            Some("fixture") => false,
            _ => panic!("expected fixture or bitwarden"),
        };
    let port = if manager {
        0
    } else {
        std::env::args().nth(2).unwrap().parse::<u16>().unwrap()
    };
    let address = format!("http://localhost:{port}/");
    let path = root.join(if manager {
        ".stage1-local/ext-qa/manager-v2"
    } else if bit {
        ".stage1-local/ext-qa/compat"
    } else {
        "tests/macos-webkit/fixture"
    });
    if manager && !verified(&path) {
        if smoke {
            panic!("Extension verification failed")
        }
        rfd::MessageDialog::new()
            .set_description(
                "Не удалось проверить локальную копию Bitwarden. Запустите prepare.py --manager.",
            )
            .show();
        return;
    }
    let resource =
        NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path.to_str().unwrap()), true);
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_inner_size(tao::dpi::LogicalSize::new(820., 680.))
        .with_min_inner_size(tao::dpi::LogicalSize::new(480., 420.))
        .with_title(if manager {
            "Rustle — Расширения"
        } else {
            "Rustle • isolated extension test"
        })
        .build(&event_loop)
        .unwrap();
    let mtm = MainThreadMarker::new().unwrap();
    use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    let menu = Menu::new();
    let open = MenuItem::with_id("open", "Открыть Bitwarden", false, None);
    let refresh = MenuItem::with_id(
        "refresh-vault",
        "Перезапустить панель Bitwarden",
        false,
        None,
    );
    let account = MenuItem::with_id("account", "Открыть мой аккаунт Google", false, None);
    let google = MenuItem::with_id(
        "google",
        "Разрешить на accounts.google.com и открыть",
        false,
        None,
    );
    let show_prompt = MenuItem::with_id("prompt", "Показать запрос ключа", false, None);
    let cancel_prompt = MenuItem::with_id("cancel-prompt", "Отменить запрос ключа", false, None);
    let close = MenuItem::with_id("close", "Выключить и закрыть", true, None);
    if manager {
        menu.append(
            &Submenu::with_items("Rustle", true, &[&PredefinedMenuItem::quit(None)]).unwrap(),
        )
        .unwrap();
        menu.append(
            &Submenu::with_items(
                "Правка",
                true,
                &[
                    &PredefinedMenuItem::copy(None),
                    &PredefinedMenuItem::paste(None),
                    &PredefinedMenuItem::select_all(None),
                ],
            )
            .unwrap(),
        )
        .unwrap();
        menu.append(
            &Submenu::with_items(
                "Расширения",
                true,
                &[
                    &open,
                    &refresh,
                    &google,
                    &account,
                    &show_prompt,
                    &cancel_prompt,
                    &close,
                ],
            )
            .unwrap(),
        )
        .unwrap();
        menu.init_for_nsapp();
    }
    let loaded_host = Rc::new(Cell::new(None));
    let blocked = Rc::new(Cell::new(false));
    let mut prompt_failed = Rc::new(Cell::new(false));
    let mut prompt_started = None;
    let granted = Rc::new(Cell::new(false));
    let mut opened = false;
    let mut vault: Option<(wry::WebView, tao::window::Window)> = None;
    let panel_ready = Arc::new(AtomicBool::new(false));
    let loaded = Rc::new(RefCell::new(None));
    let ready = loaded.clone();
    let callback = RcBlock::new(move |ext: *mut WKWebExtension, err: *mut NSError| {
        // WebKit lends the extension for this callback. Keep it until context creation.
        unsafe {
            if !err.is_null() {
                eprintln!("manifest: {}", (*err).localizedDescription());
            }
            ready.replace(Retained::retain(ext));
        }
    });
    // WebKit calls this copied completion block on the main thread.
    unsafe {
        WKWebExtension::extensionWithResourceBaseURL_completionHandler(&resource, &callback, mtm);
    }
    let mut popup = None;
    let mut host = None;
    let start = Instant::now();
    let background = Rc::new(Cell::new(false));
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let ok = Arc::new(AtomicBool::new(false));
    let mut last = Instant::now();
    let popup_ready = Arc::new(AtomicBool::new(false));
    let passkey = Arc::new(AtomicBool::new(false));
    let mut reloaded = false;
    let mut finished = false;
    const POPUP: &str = "!!document.querySelector('app-root input,app-root button') && !window.ipc";
    // Smoke only. Never inspect an interactive vault or submit a form.
    const VISIBLE_LOGIN: &str = r#"(() => {
      if (window.ipc || innerWidth < 360 || innerHeight < 500) return false;
      const visible = el => {
        const r = el.getBoundingClientRect();
        return r.width > 40 && r.height > 15 && r.left >= 0 && r.top >= 0 &&
          r.right <= innerWidth && r.bottom <= innerHeight &&
          el.contains(document.elementFromPoint(r.left+r.width/2, r.top+r.height/2));
      };
      if ([...document.querySelectorAll('input[type=email]')].some(visible)) return true;
      const login = [...document.querySelectorAll('button')].find(b =>
        /^(Log in|Войти)$/i.test(b.innerText.trim()) && visible(b));
      if (login) login.click();
      return false;
    })()"#;
    const CAPABILITY: &str = "(() => { void PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().then(v=>window.labAvailable=v); return window.labAvailable === true; })()";
    const LOADED: &str = "document.documentElement.dataset.labScript==='loaded' && !window.ipc";
    const ROUND_TRIP: &str = "document.documentElement.dataset.extension==='pong' && document.documentElement.dataset.world==='true' && window.rustleLabPage===true && !window.rustleLabIsolated && !window.ipc";
    let mut confirmation: Option<(tao::window::Window, wry::WebView, Retained<RustleLabTab>)> =
        None;
    event_loop.run(move |event, target, flow| {
        let _keep = &menu;
        if let Event::WindowEvent {
            window_id,
            event: tao::event::WindowEvent::CloseRequested,
            ..
        } = &event
        {
            if *window_id == window.id() {
                *flow = ControlFlow::Exit;
                return;
            }
            if vault.as_ref().is_some_and(|(_,win)| win.id()==*window_id) {
                vault=None;
                refresh.set_enabled(false);
                window.set_focus();
            }
            if let Some((win, _, tab)) = &confirmation
                && win.id() == *window_id
            {
                tab.ivars().closing.set(true);
            }
        }
        if finished {
            return;
        }
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100));
        if !matches!(event, Event::MainEventsCleared) {
            return;
        }
        // All WebKit objects remain on this thread. Only the isolated test window
        // uses the controller and the ephemeral data store. No Rustle IPC.
        if let Some(ext) = loaded.take() {
            unsafe {
                for i in 0..ext.errors().count() {
                    eprintln!(
                        "manifest: {}",
                        ext.errors().objectAtIndex(i).localizedDescription()
                    );
                }
                let store = WKWebsiteDataStore::nonPersistentDataStore(mtm);
                let cc = WKWebExtensionControllerConfiguration::nonPersistentConfiguration(mtm);
                let base = WKWebViewConfiguration::new(mtm);
                base.setWebsiteDataStore(&store);
                // Only the extension worker/popup use this compatibility token. Bitwarden
                // selects its MV3 implementation by looking for Chrome in the UA.
                base.setApplicationNameForUserAgent(Some(&NSString::from_str(
                    "Rustle/0.1.0 Chrome/134.0 WebExtension-Lab",
                )));
                cc.setWebViewConfiguration(Some(&base));
                cc.setDefaultWebsiteDataStore(Some(&store));
                let ctl = WKWebExtensionController::initWithConfiguration(
                    WKWebExtensionController::alloc(mtm),
                    &cc,
                );
                let ctx = WKWebExtensionContext::contextForExtension(&ext);
                // Our only store is nonpersistent, so WebKit classifies even the fixture as private.
                ctx.setHasAccessToPrivateData(true);
                let grant = WKWebExtensionContextPermissionStatus::GrantedExplicitly;
                if manager {
                    for origin in [
                        "https://api.bitwarden.com/",
                        "https://identity.bitwarden.com/",
                        "https://api.bitwarden.eu/",
                        "https://identity.bitwarden.eu/",
                    ] {
                        ctx.setPermissionStatus_forURL(
                            grant,
                            &NSURL::URLWithString(&NSString::from_str(origin)).unwrap(),
                        );
                    }
                } else {
                    let pattern = WKWebExtensionMatchPattern::matchPatternWithString(
                        &NSString::from_str("http://localhost/*"),
                        mtm,
                    )
                    .unwrap();
                    ctx.setPermissionStatus_forMatchPattern(grant, &pattern);
                    if bit {
                        let api = NSURL::URLWithString(&NSString::from_str(
                            "https://api.bitwarden.com/config",
                        ))
                        .unwrap();
                        // WebKit grants this origin, not just the config path.
                        ctx.setPermissionStatus_forURL(grant, &api);
                    }
                }
                let mut permissions = vec![
                    WKWebExtensionPermissionStorage,
                    WKWebExtensionPermissionScripting,
                ];
                if bit {
                    permissions.extend([
                        WKWebExtensionPermissionAlarms,
                        WKWebExtensionPermissionTabs,
                        WKWebExtensionPermissionContextMenus,
                        WKWebExtensionPermissionWebNavigation,
                        WKWebExtensionPermissionWebRequest,
                    ]);
                }
                for permission in permissions.into_iter().flatten() {
                    ctx.setPermissionStatus_forPermission(grant, permission);
                }
                ctl.loadExtensionContext_error(&ctx).expect("context");
                if !manager {
                    let url = NSURL::URLWithString(&NSString::from_str(&address)).unwrap();
                    println!(
                        "access={} scripts={}",
                        ctx.hasAccessToURL(&url),
                        ctx.hasInjectedContentForURL(&url)
                    );
                } else if smoke {
                    for url in [
                        LOGIN_ORIGIN,
                        ACCOUNT_ORIGIN,
                        "http://localhost/",
                        "https://example.invalid/",
                    ] {
                        assert!(!ctx.hasAccessToURL(
                            &NSURL::URLWithString(&NSString::from_str(url)).unwrap()
                        ));
                    }
                }
                let flag = background.clone();
                let done = RcBlock::new(move |error: *mut NSError| {
                    if error.is_null() {
                        println!("background loaded");
                        flag.set(true)
                    } else {
                        eprintln!("background: {}", (*error).localizedDescription());
                    }
                });
                ctx.loadBackgroundContentWithCompletionHandler(&done);
                let config = WKWebViewConfiguration::new(mtm);
                config.setWebsiteDataStore(&store);
                config.setWebExtensionController(Some(&ctl));
                let allowed = address.clone();
                let gate = granted.clone();
                let denied = blocked.clone();
                let current = loaded_host.clone();
                let builder = WebViewBuilder::new();
                let view = if manager {
                    builder.with_html(include_str!("../assets/extensions.html"))
                } else {
                    builder.with_url(&address)
                }
                .with_webview_configuration(config)
                .with_on_page_load_handler(move |event, url| {
                    if manager && matches!(event, wry::PageLoadEvent::Finished) {
                        current.set(google_host(&url));
                    }
                })
                .with_navigation_handler(move |url| {
                    if manager {
                        let allow = manager_navigation(&url, gate.get());
                        if gate.get() && !allow {
                            denied.set(true);
                        }
                        allow
                    } else {
                        url == allowed
                    }
                })
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_permission_handler(|_| PermissionResponse::Deny)
                .build(&window)
                .unwrap();
                let obj = RustleLabTab::alloc(mtm)
                    .set_ivars(State::new(view.webview().into_super(), None));
                let tab: Retained<RustleLabTab> = msg_send![super(obj), init];
                if manager {
                    ctl.setDelegate(Some(ProtocolObject::from_ref(&*tab)));
                }
                ctl.didOpenWindow(Window::from_ref(&*tab));
                ctl.didOpenTab(Tab::from_ref(&*tab));
                if manager {
                    ctl.didFocusWindow(Some(Window::from_ref(&*tab)));
                }
                if bit && !manager {
                    let action = ctx.actionForTab(Some(Tab::from_ref(&*tab))).unwrap();
                    popup = Some(action.popupWebView().expect("no popup"));
                }
                host = Some((view, ctx, ctl, tab));
            }
        }
        if let Some((view, ctx, ctl, _tab)) = &host {
            if manager {
                if confirmation
                    .as_ref()
                    .is_some_and(|(_, _, tab)| tab.ivars().closing.get() || prompt_failed.get())
                    && let Some((win, _prompt, tab)) = confirmation.take()
                {
                    show_prompt.set_enabled(false);
                    cancel_prompt.set_enabled(false);
                    prompt_started = None;
                    unsafe {
                        win.set_visible(false);
                        window.set_focus();
                        let _ = view.focus();
                        window.set_title(if prompt_failed.get() {
                            "Rustle — Сбой окна Bitwarden · Перезапустите менеджер"
                        } else if window.is_focused() {
                            "Rustle — accounts.google.com · Фокус возвращён"
                        } else {
                            "Rustle — accounts.google.com · Окно без фокуса"
                        });
                        ctl.didCloseTab_windowIsClosing(Tab::from_ref(&*tab), true);
                        ctl.didCloseWindow(Window::from_ref(&*tab));
                        ctl.didFocusWindow(Some(Window::from_ref(&**_tab)));
                    }
                }
                if let Some(started) = prompt_started
                    && Instant::now().duration_since(started) >= Duration::from_secs(15)
                {
                    prompt_started = None;
                    window.set_title("Rustle — Расширения → Показать запрос ключа");
                }
                if let Some(host) = loaded_host.take()
                    && confirmation.is_none()
                {
                    window.set_title(&format!("Rustle — {host}"));
                }
                if confirmation.is_none() && blocked.replace(false) {
                    window.set_title("Rustle — Переход заблокирован · Расширения → Открыть мой аккаунт Google");
                }
                let request = _tab.ivars().pending.take();
                if let Some((url, done)) = request {
                    // Only a verified extension page may be opened here. Never add shell IPC.
                    let child = (|| {
                        if !granted.get() || confirmation.is_some() {
                            return None;
                        }
                        let cfg = unsafe { ctx.webViewConfiguration() }?;
                        let win = WindowBuilder::new()
                            .with_title("Bitwarden — Ключ доступа")
                            .with_inner_size(tao::dpi::LogicalSize::new(430., 610.))
                            .build(target)
                            .ok()?;
                        prompt_failed = Rc::new(Cell::new(false));
                        let failed = prompt_failed.clone();
                        let allowed = url.clone();
                        let web = WebViewBuilder::new()
                            .with_webview_configuration(cfg)
                            .with_on_web_content_process_terminate_handler(move || failed.set(true))
                            .with_url(&url)
                            .with_navigation_handler(move |u| u == allowed)
                            .with_permission_handler(|_| PermissionResponse::Deny)
                            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                            .build(&win)
                            .ok()?;
                        let obj = RustleLabTab::alloc(mtm)
                            .set_ivars(State::new(web.webview().into_super(), Some(_tab.ivars().web.clone())));
                        let tab: Retained<RustleLabTab> = unsafe { msg_send![super(obj), init] };
                        Some((win, web, tab))
                    })();
                    if let Some((win, web, tab)) = &child {
                        blocked.set(false);
                        show_prompt.set_enabled(true);
                        cancel_prompt.set_enabled(true);
                        prompt_started = Some(Instant::now());
                        win.set_focus();
                        let _ = web.focus();
                        let w = Window::from_ref(&**tab);
                        unsafe {
                            ctl.didOpenWindow(w);
                            ctl.didOpenTab(Tab::from_ref(&**tab));
                            ctl.didFocusWindow(Some(w));
                        }
                        done.call((std::ptr::from_ref(w).cast_mut(), std::ptr::null_mut()));
                        window.set_title("Rustle — accounts.google.com · Открыт запрос Bitwarden");
                        confirmation = child;
                    } else {
                        done.call((std::ptr::null_mut(), std::ptr::null_mut()));
                    }
                }
                if background.get() && !reloaded && !panel_ready.load(Ordering::Relaxed) {
                    let result = panel_ready.clone();
                    let _ = view.evaluate_script_with_callback(
                        "!!document.getElementById('state') && !window.ipc",
                        move |value| result.store(value == "true", Ordering::Relaxed),
                    );
                }
                if background.get() && !reloaded && panel_ready.load(Ordering::Relaxed) {
                    reloaded = true;
                    open.set_enabled(true);
                    google.set_enabled(!smoke);
                    let _ = view
                        .evaluate_script("document.getElementById('state').textContent='Включено'");
                }
                let cmd = MenuEvent::receiver().try_recv().ok().map(|e| e.id.0);
                match cmd.as_deref() {
                    Some("prompt") => {
                        if let Some((win, web, _)) = &confirmation {
                            win.set_minimized(false);
                            win.set_visible(true);
                            win.set_focus();
                            let _ = web.focus();
                        }
                    }
                    Some("cancel-prompt") => {
                        if let Some((_, _, tab)) = &confirmation {
                            tab.ivars().closing.set(true);
                        }
                    }
                    Some("refresh-vault") if vault.is_some() && confirmation.is_none() => {
                        // Rebuild just the popup. The worker and data store must survive.
                        vault = None;
                        refresh.set_enabled(false);
                        opened = false;
                    }
                    Some("close") => {
                        *flow = ControlFlow::Exit;
                        return;
                    }
                    Some("account") if granted.get() && !smoke && confirmation.is_none() => {
                        window.set_minimized(false);
                        window.set_focus();
                        if view.load_url(ACCOUNT_ORIGIN).is_err() {
                            window.set_title("Rustle — Не удалось открыть myaccount.google.com");
                        }
                    }
                    Some("google") if reloaded && !smoke && !granted.get() => {
                        let target = LOGIN_ORIGIN;
                        // Navigation and extension host permissions are intentionally distinct.
                        let login = NSURL::URLWithString(&NSString::from_str(target)).unwrap();
                        let destination = NSURL::URLWithString(&NSString::from_str(ACCOUNT_ORIGIN)).unwrap();
                        unsafe {
                            ctx.setPermissionStatus_forURL(
                                WKWebExtensionContextPermissionStatus::DeniedExplicitly,
                                &destination,
                            );
                            ctx.setPermissionStatus_forURL(
                                WKWebExtensionContextPermissionStatus::GrantedExplicitly,
                                &login,
                            );
                            if !ctx.hasAccessToURL(&login) || ctx.hasAccessToURL(&destination) {
                                ctx.setPermissionStatus_forURL(
                                    WKWebExtensionContextPermissionStatus::DeniedExplicitly,
                                    &login,
                                );
                                window.set_title("Rustle — Не удалось ограничить доступ Bitwarden");
                                return;
                            }
                        }
                        granted.set(true);
                        account.set_enabled(true);
                        google.set_enabled(false);
                        vault=None;
                        refresh.set_enabled(false);
                        window.set_minimized(false);
                        window.set_focus();
                        window.set_title("Rustle — accounts.google.com");
                        let _ = view.load_url(target);
                    }
                    _ => {}
                }
                if reloaded && (!opened || cmd.as_deref()==Some("open")) {
                    opened=true;
                    if let Some((_,win))=&vault {
                        win.set_minimized(false);
                        win.set_focus();
                    } else {
                        // WebKit can report a tiny intrinsic popover size before Angular renders.
                        // Give the vault a stable, resizable viewport in its own extension view.
                        let new_vault=(||{
                            let base=unsafe{ctx.baseURL()}.absoluteString()?;
                            let page=format!("{base}popup/index.html?uilocation=popout");
                            let cfg=unsafe{ctx.webViewConfiguration()}?;
                            let win=WindowBuilder::new()
                                .with_title("Rustle — Bitwarden · Тест 5")
                                .with_inner_size(tao::dpi::LogicalSize::new(460.,680.))
                                .with_min_inner_size(tao::dpi::LogicalSize::new(380.,530.))
                                .build(target).ok()?;
                            let web=WebViewBuilder::new()
                                .with_webview_configuration(cfg)
                                .with_url(&page)
                                .with_navigation_handler(move|u|u.split('#').next()==Some(page.as_str()))
                                .with_permission_handler(|_|PermissionResponse::Deny)
                                .with_new_window_req_handler(|_,_|NewWindowResponse::Deny)
                                .build(&win).ok()?;
                            win.set_focus();
                            Some((web,win))
                        })();
                        if let Some((web,win))=new_vault{
                            if smoke {popup=Some(web.webview().into_super());}
                            vault=Some((web,win));
                            refresh.set_enabled(true);
                        }else if !smoke {
                            rfd::MessageDialog::new().set_description("Не удалось открыть окно Bitwarden. Повторите через меню «Расширения».").show();
                        }
                    }
                }
                if !smoke && reloaded {
                    return;
                }
                if start.elapsed() > Duration::from_secs(15) {
                    if !smoke {
                        rfd::MessageDialog::new()
                            .set_description("Не удалось запустить Bitwarden")
                            .show();
                    }
                    *flow = ControlFlow::ExitWithCode(1);
                    return;
                }
                if !smoke || vault.is_none() {
                    return;
                }
            }
            if last.elapsed() > Duration::from_millis(500) {
                last = Instant::now();
                if !reloaded && background.get() && start.elapsed() > Duration::from_secs(4) {
                    reloaded = true;
                    ok.store(false, Ordering::Relaxed);
                    view.reload().unwrap();
                    return;
                }
                if let Some(web) = &popup {
                    let result = popup_ready.clone();
                    let cb = RcBlock::new(
                        move |obj: *mut objc2::runtime::AnyObject, _err: *mut NSError| {
                            // The fixed UI readiness check returns a boolean.
                            if !obj.is_null() {
                                let ready: bool = unsafe { msg_send![obj, boolValue] };
                                result.store(ready, Ordering::Relaxed);
                            }
                        },
                    );
                    unsafe {
                        web.evaluateJavaScript_completionHandler(
                            &NSString::from_str(if manager {VISIBLE_LOGIN}else{POPUP}),
                            Some(&cb),
                        );
                    }
                }
                if manager {
                    if popup_ready.load(Ordering::Relaxed) {
                        println!("Bitwarden login field visible and reachable");
                        *flow = ControlFlow::Exit;
                        finished = true;
                    }
                    return;
                }
                let capability = passkey.clone();
                view.evaluate_script_with_callback(CAPABILITY, move |v| {
                    capability.store(v == "true", Ordering::Relaxed)
                })
                .unwrap();
                let flag = ok.clone();
                let js = if bit { LOADED } else { ROUND_TRIP };
                view.evaluate_script_with_callback(js, move |v| {
                    flag.store(v == "true", Ordering::Relaxed)
                })
                .unwrap();
            }
            if manager {
                return;
            }
            if (ok.load(Ordering::Relaxed) && background.get() && !bit && reloaded)
                || start.elapsed() > Duration::from_secs(12)
            {
                unsafe {
                    for i in 0..ctx.errors().count() {
                        eprintln!(
                            "context: {}",
                            ctx.errors().objectAtIndex(i).localizedDescription()
                        );
                    }
                }
                println!(
                    "background={} page_marker={} context errors={}",
                    background.get(),
                    ok.load(Ordering::Relaxed),
                    unsafe { ctx.errors().count() }
                );
                println!(
                    "platform_reported_available={}",
                    passkey.load(Ordering::Relaxed)
                );
                if bit {
                    println!("popup={}", popup_ready.load(Ordering::Relaxed));
                }
                finished = true;
                unsafe {
                    ctl.unloadExtensionContext_error(ctx).unwrap();
                }
                *flow = ControlFlow::ExitWithCode(
                    if reloaded
                        && ok.load(Ordering::Relaxed)
                        && background.get()
                        && (!bit || popup_ready.load(Ordering::Relaxed))
                    {
                        0
                    } else {
                        1
                    },
                );
                return;
            }
        }
        if start.elapsed() > Duration::from_secs(15) {
            *flow = ControlFlow::ExitWithCode(1);
        }
    });
}

const LOGIN_ORIGIN: &str = "https://accounts.google.com/";
const ACCOUNT_ORIGIN: &str = "https://myaccount.google.com/";

fn google_host(input: &str) -> Option<&'static str> {
    let u = url::Url::parse(input).ok()?;
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
    {
        return None;
    }
    match u.host_str()? {
        "accounts.google.com" => Some("accounts.google.com"),
        "myaccount.google.com" => Some("myaccount.google.com"),
        _ => None,
    }
}

fn manager_navigation(input: &str, granted: bool) -> bool {
    input == "about:blank" || (granted && google_host(input).is_some())
}

#[test]
fn login_scope() {
    assert!(manager_navigation("about:blank", false));
    for target in [
        LOGIN_ORIGIN,
        ACCOUNT_ORIGIN,
        "https://accounts.google.com/signin",
        "https://myaccount.google.com/u/0/?test=1",
    ] {
        assert!(!manager_navigation(target, false));
        assert!(manager_navigation(target, true));
    }
    for bad in [
        "https://accounts.google.com.invalid",
        "https://myaccount.google.com.invalid",
        "https://www.google.com/",
        "http://accounts.google.com/",
        "http://myaccount.google.com/",
        "https://accounts.google.com:1234/",
        "https://myaccount.google.com:1234/",
        "https://accounts.google.com@evil.invalid/",
        "https://evil.invalid@myaccount.google.com/",
    ] {
        assert!(!manager_navigation(bad, true));
    }
}

fn passkey_popup(base: &str, raw: &str) -> bool {
    let Some(suffix) = raw.strip_prefix(base) else {
        return false;
    };
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    suffix.starts_with("popup/index.html?")
        && u.path() == "/popup/index.html"
        && u.fragment().is_some_and(|f| f.starts_with("/fido2?"))
        && u.query_pairs()
            .any(|(k, v)| k == "uilocation" && v == "popout")
}

#[test]
fn only_passkey_confirmation_from_current_extension() {
    let base = "webkit-extension://test-id/";
    let page = "popup/index.html?uilocation=popout&singleActionPopout=fido#/fido2?sessionId=test";
    assert!(passkey_popup(base, &format!("{base}{page}")));
    for invalid in [
        format!("webkit-extension://other/{page}"),
        format!("https://example.com/{page}"),
        format!("{base}{}", page.replace("fido2", "login")),
        format!("{base}{}", page.replace("popout", "popup")),
        format!("{base}{}", page.replace("popup/index.html", "options.html")),
        format!("{base}popup/index.html?uilocation=popout"),
    ] {
        assert!(!passkey_popup(base, &invalid));
    }
}
