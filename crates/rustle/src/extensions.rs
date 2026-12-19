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
        == "f4139899a5cdaf2eb191d3125580ced112f1a8019ea9d8d2a9f6ee1a21e024ce"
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
    use wry::WebViewExtMacOS;
    use wry::{NewWindowResponse, PermissionResponse, WebViewBuilder, WebViewBuilderExtMacos};
    type Tab = ProtocolObject<dyn WKWebExtensionTab>;
    type Window = ProtocolObject<dyn WKWebExtensionWindow>;
    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Retained<WKWebView>]
        struct RustleLabTab;
        unsafe impl NSObjectProtocol for RustleLabTab {}
        unsafe impl WKWebExtensionTab for RustleLabTab {
            #[unsafe(method_id(webViewForWebExtensionContext:))]
            unsafe fn webViewForWebExtensionContext(&self,_ctx:&WKWebExtensionContext)->Option<Retained<WKWebView>> {
                Some(self.ivars().clone())
            }
            #[unsafe(method_id(windowForWebExtensionContext:))]
            unsafe fn windowForWebExtensionContext(&self,_ctx:&WKWebExtensionContext)->Option<Retained<Window>> {
                Some(Window::from_ref(self).retain())
            }
        }
        unsafe impl WKWebExtensionWindow for RustleLabTab {
            #[unsafe(method_id(tabsForWebExtensionContext:))]
            unsafe fn tabsForWebExtensionContext(&self,_ctx:&WKWebExtensionContext)->Retained<NSArray<Tab>>{
                NSArray::from_slice(&[Tab::from_ref(self)])
            }
            #[unsafe(method_id(activeTabForWebExtensionContext:))]
            unsafe fn activeTabForWebExtensionContext(&self,_ctx:&WKWebExtensionContext)->Option<Retained<Tab>>{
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
        ".stage1-local/ext-qa/manager"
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
    let google = MenuItem::with_id(
        "google",
        "Разрешить на accounts.google.com и открыть",
        false,
        None,
    );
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
        menu.append(&Submenu::with_items("Расширения", true, &[&open, &google, &close]).unwrap())
            .unwrap();
        menu.init_for_nsapp();
    }
    let granted = Rc::new(Cell::new(false));
    let mut shown = false;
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
    const CAPABILITY: &str = "(() => { void PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().then(v=>window.labAvailable=v); return window.labAvailable === true; })()";
    const LOADED: &str = "document.documentElement.dataset.labScript==='loaded' && !window.ipc";
    const ROUND_TRIP: &str = "document.documentElement.dataset.extension==='pong' && document.documentElement.dataset.world==='true' && window.rustleLabPage===true && !window.rustleLabIsolated && !window.ipc";
    event_loop.run(move |event, _, flow| {
        let _keep = &menu;
        if matches!(
            event,
            Event::WindowEvent {
                event: tao::event::WindowEvent::CloseRequested,
                ..
            }
        ) {
            *flow = ControlFlow::Exit;
            return;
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
                        "https://accounts.google.com/",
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
                let builder = WebViewBuilder::new();
                let view = if manager {
                    builder.with_html(include_str!("../assets/extensions.html"))
                } else {
                    builder.with_url(&address)
                }
                .with_webview_configuration(config)
                .with_navigation_handler(move |url| {
                    if manager {
                        url == "about:blank" || (gate.get() && google_login(&url))
                    } else {
                        url == allowed
                    }
                })
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_permission_handler(|_| PermissionResponse::Deny)
                .build(&window)
                .unwrap();
                let obj = RustleLabTab::alloc(mtm).set_ivars(view.webview().into_super());
                let tab: Retained<RustleLabTab> = msg_send![super(obj), init];
                ctl.didOpenWindow(Window::from_ref(&*tab));
                ctl.didOpenTab(Tab::from_ref(&*tab));
                if bit && !manager {
                    let action = ctx.actionForTab(Some(Tab::from_ref(&*tab))).unwrap();
                    popup = Some(action.popupWebView().expect("no popup"));
                }
                host = Some((view, ctx, ctl, tab));
            }
        }
        if let Some((view, ctx, ctl, _tab)) = &host {
            if manager {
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
                    Some("close") => {
                        *flow = ControlFlow::Exit;
                        return;
                    }
                    Some("google") if reloaded && !smoke => {
                        let target = "https://accounts.google.com/";
                        unsafe {
                            ctx.setPermissionStatus_forURL(
                                WKWebExtensionContextPermissionStatus::GrantedExplicitly,
                                &NSURL::URLWithString(&NSString::from_str(target)).unwrap(),
                            );
                        }
                        granted.set(true);
                        google.set_enabled(false);
                        window.set_title("Rustle — accounts.google.com");
                        let _ = view.load_url(target);
                    }
                    _ => {}
                }
                if reloaded && (cmd.as_deref() == Some("open") || (smoke && !shown)) {
                    use objc2_foundation::{NSPoint, NSRect, NSRectEdge, NSSize};
                    unsafe {
                        let action = ctx.actionForTab(Some(Tab::from_ref(&**_tab))).unwrap();
                        if let Some(pop) = action.popupPopover() {
                            pop.showRelativeToRect_ofView_preferredEdge(
                                NSRect::new(NSPoint::new(200., 40.), NSSize::new(4., 4.)),
                                &view.webview(),
                                NSRectEdge::MaxY,
                            );
                            shown = pop.isShown();
                            if smoke {
                                popup = action.popupWebView();
                            }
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
                if !smoke || !shown {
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
                            &NSString::from_str(POPUP),
                            Some(&cb),
                        );
                    }
                }
                if manager {
                    if popup_ready.load(Ordering::Relaxed) {
                        println!("manager popup visible and ready");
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

fn google_login(input: &str) -> bool {
    url::Url::parse(input).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str() == Some("accounts.google.com")
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
    })
}
#[test]
fn login_scope() {
    assert!(google_login("https://accounts.google.com/signin"));
    for bad in [
        "https://accounts.google.com.invalid",
        "http://accounts.google.com/",
        "https://accounts.google.com:1234/",
        "https://accounts.google.com@evil.invalid/",
    ] {
        assert!(!google_login(bad));
    }
}
