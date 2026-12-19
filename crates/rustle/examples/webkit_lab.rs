//! macOS-only disposable WebExtension host. Never loaded into browser windows.
#[cfg(not(target_os = "macos"))]
fn main() {}
#[cfg(target_os = "macos")]
#[allow(non_snake_case)]
fn main() {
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
    assert!(objc2::available!(macos = 15.4));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let bit = match std::env::args().nth(1).as_deref() {
        Some("bitwarden") => true,
        Some("fixture") => false,
        _ => panic!("expected fixture or bitwarden"),
    };
    let port = std::env::args().nth(2).unwrap().parse::<u16>().unwrap();
    let address = format!("http://localhost:{port}/");
    let path = root.join(if bit {
        ".stage1-local/ext-qa/compat"
    } else {
        "tests/macos-webkit/fixture"
    });
    let resource =
        NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path.to_str().unwrap()), true);
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Rustle • isolated extension test")
        .build(&event_loop)
        .unwrap();
    let mtm = MainThreadMarker::new().unwrap();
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
        if finished {
            return;
        }
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100));
        if !matches!(event, Event::MainEventsCleared) {
            return;
        }
        // All WebKit objects remain on this thread. Only this one loopback view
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
                let url = NSURL::URLWithString(&NSString::from_str(&address)).unwrap();
                println!(
                    "access={} scripts={}",
                    ctx.hasAccessToURL(&url),
                    ctx.hasInjectedContentForURL(&url)
                );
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
                let view = WebViewBuilder::new()
                    .with_webview_configuration(config)
                    .with_navigation_handler(move |url| url == allowed)
                    .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                    .with_permission_handler(|_| PermissionResponse::Deny)
                    .with_url(&address)
                    .build(&window)
                    .unwrap();
                let obj = RustleLabTab::alloc(mtm).set_ivars(view.webview().into_super());
                let tab: Retained<RustleLabTab> = msg_send![super(obj), init];
                ctl.didOpenWindow(Window::from_ref(&*tab));
                ctl.didOpenTab(Tab::from_ref(&*tab));
                if bit {
                    let action = ctx.actionForTab(Some(Tab::from_ref(&*tab))).unwrap();
                    popup = Some(action.popupWebView().expect("no popup"));
                }
                host = Some((view, ctx, ctl, tab));
            }
        }
        if let Some((view, ctx, ctl, _tab)) = &host {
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
