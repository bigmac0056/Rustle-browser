//! The only module that knows about Wry. Each view gets its role at construction.
use rustle_core::{Bounds, BrowserEngine, Surface, TabView, command_from};
use tao::{event_loop::EventLoopProxy, window::Window};
use wry::{
    NewWindowResponse, PermissionResponse, Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::Message;

pub struct WryEngine<'a> {
    pub parent: &'a Window,
    pub proxy: EventLoopProxy<Message>,
}

pub struct WryView(WebView);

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
        // These two fixtures are immutable, embedded documents. No network navigation,
        // popup, file download or device permissions belong to the stage-1 skeleton.
        let builder = WebViewBuilder::new()
            .with_bounds(rect(initial))
            .with_incognito(true)
            .with_navigation_handler(|url| url == "about:blank")
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_permission_handler(|_| PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false);
        let builder = match surface {
            Surface::Shell => {
                let proxy = self.proxy.clone();
                builder
                    .with_html(include_str!("../assets/shell.html"))
                    .with_ipc_handler(move |request| {
                        if let Some(cmd) = command_from(Surface::Shell, request.body()) {
                            let _ = proxy.send_event(Message::Shell(cmd));
                        }
                    })
            }
            // Deliberately NO with_ipc_handler here, even though both documents
            // initially have the same about:blank URL.
            Surface::Content => builder.with_html(include_str!("../assets/content.html")),
        };
        Ok(WryView(builder.build_as_child(self.parent)?))
    }
}

impl TabView for WryView {
    type Error = wry::Error;
    fn set_bounds(&self, bounds: Bounds) -> wry::Result<()> {
        self.0.set_bounds(rect(bounds))
    }
    fn set_visible(&self, visible: bool) -> wry::Result<()> {
        self.0.set_visible(visible)
    }
}

impl WryView {
    /// Test-only observation via native WebView API, not via a content IPC bridge.
    pub fn inspect(
        &self,
        surface: Surface,
        bounds: Bounds,
        scale: f64,
        reply: impl Fn(bool) + Send + 'static,
    ) -> wry::Result<()> {
        let real = self.0.bounds()?;
        let size = real.size.to_logical::<f64>(scale);
        let pos = real.position.to_logical::<f64>(scale);
        let near = |x: f64, y: f64| (x - y).abs() <= 1.0;
        let native_ok = near(pos.x, bounds.x)
            && near(pos.y, bounds.y)
            && near(size.width, bounds.width)
            && near(size.height, bounds.height);
        let role = match surface {
            Surface::Shell => "shell",
            Surface::Content => "content",
        };
        let js = format!(
            "document.body?.dataset.surface === '{role}' && Math.abs(innerWidth - {}) <= 1 && Math.abs(innerHeight - {}) <= 1",
            bounds.width, bounds.height
        );
        self.0
            .evaluate_script_with_callback(&js, move |value| reply(native_ok && value == "true"))
    }
}
