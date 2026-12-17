//! Native capability boundary: ONLY the embedded shell registers a command channel.
use crate::{Message, downloads::Downloads, tabs::ViewKey};
use rustle_core::{Bounds, BrowserEngine, Surface, TabView};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};
use tao::{event_loop::EventLoopProxy, window::Window};
use url::Url;
use wry::{
    NewWindowResponse, PermissionResponse, Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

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

pub struct WryEngine<'a> {
    pub parent: &'a Window,
    pub proxy: EventLoopProxy<Message>,
    pub files: Rc<RefCell<FileGate>>,
    pub downloads: Rc<RefCell<Downloads>>,
    pub initial: Option<ViewKey>,
    pub private: bool,
    pub memory_url: Option<String>,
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
pub struct WryView {
    pub(crate) guard: crate::agent_guard::Guard,
    pub(crate) boundary: Rc<RefCell<ActionBoundary>>,

    #[cfg(target_os = "macos")]
    pub(crate) blocker: crate::adblock_native::MacAttachment,
    #[cfg(target_os = "windows")]
    pub(crate) blocker: Option<crate::adblock_native::WindowsRegistration>,
    pub(crate) web: WebView,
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
                "RustlePrivate-{}-{}-{}",
                std::process::id(),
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
        let boundary = Rc::new(RefCell::new(ActionBoundary::default()));
        let builder = match surface {
            Surface::Shell | Surface::Ai => {
                let p = self.proxy.clone();
                let ai = surface == Surface::Ai;
                builder
                    .with_html(if ai {
                        include_str!("../assets/ai.html")
                    } else {
                        include_str!("../assets/shell.html")
                    })
                    .with_navigation_handler(|u| u == "about:blank")
                    .with_devtools(false)
                    .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                    .with_download_started_handler(|_, _| false)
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
                let key = self
                    .initial
                    .expect("content must carry its native identity");
                let gate = self.files.clone();
                let nav_guard = boundary.clone();
                let popup_guard = boundary.clone();
                let download_guard = boundary.clone();
                let start = self.downloads.clone();
                let end = self.downloads.clone();
                let private = self.private;
                let memory_url = self.memory_url.clone();
                let memory = memory_url.is_some();
                let pp = self.proxy.clone();
                let pn = self.proxy.clone();
                let pm = self.proxy.clone();
                let pd = self.proxy.clone();
                let pe = self.proxy.clone();
                let builder = builder
                    .with_html(include_str!("../assets/content.html"))
                    .with_devtools(cfg!(debug_assertions) && !private && !memory);
                let builder = if private || memory {
                    builder
                } else {
                    builder.with_initialization_script_for_main_only(
                        include_str!("../assets/ai_selection.js"),
                        true,
                    )
                };
                builder
                    .with_navigation_handler(move |url| match &memory_url {
                        Some(pinned) => &url == pinned || url == "about:blank",
                        None => nav_guard.borrow().allows(&url) && gate.borrow_mut().accept(&url),
                    })
                    .with_on_page_load_handler(move |event, url| {
                        if url.len() <= 16384 {
                            let _ = pn.send_event(Message::Page(
                                key,
                                matches!(event, wry::PageLoadEvent::Started),
                                url,
                            ));
                        }
                    })
                    .with_document_title_changed_handler(move |_| {
                        let _ = pm.send_event(Message::Title(key));
                    })
                    .with_new_window_req_handler(move |url, _| {
                        if !memory && !popup_guard.borrow().active && is_network(&url) {
                            let _ = pp.send_event(Message::Popup(key, url));
                        }
                        NewWindowResponse::Deny
                    })
                    .with_download_started_handler(move |url, path| {
                        if private || memory || download_guard.borrow().active {
                            return false;
                        }
                        let ok = start.borrow_mut().start(key, &url, path);
                        let _ = pd.send_event(Message::DownloadChanged(key));
                        ok
                    })
                    .with_download_completed_handler(move |url, path, ok| {
                        if private || memory {
                            return;
                        }
                        end.borrow_mut().finish(key, &url, path.as_deref(), ok);
                        let _ = pe.send_event(Message::DownloadChanged(key));
                    })
            }
        };
        let webview = builder.build_as_child(self.parent)?;
        // Wry creates only our embedded blank HTML here; verify native policy
        // before App can load any external or local user document.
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
            web: webview,
            boundary,
            guard: Default::default(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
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
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
        self.web.load_url(u)
    }
    fn go_back(&self) -> wry::Result<()> {
        self.web.go_back()
    }
    fn go_forward(&self) -> wry::Result<()> {
        self.web.go_forward()
    }
    fn can_go_back(&self) -> wry::Result<bool> {
        self.web.can_go_back()
    }
    fn can_go_forward(&self) -> wry::Result<bool> {
        self.web.can_go_forward()
    }
    fn reload(&self) -> wry::Result<()> {
        self.web.reload()
    }
    fn focus(&self) -> wry::Result<()> {
        self.web.focus()
    }
    #[cfg(debug_assertions)]
    fn open_devtools(&self) {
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
