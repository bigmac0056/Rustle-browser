//! One coordinate space per GTK window. All sizes here are GTK logical pixels.
//! Tao owns the top-level; the native menu occupies its own row above this host.
use crate::{Message, WindowProxy};
use gtk::prelude::*;
use std::cell::Cell;
use tao::{platform::unix::WindowExtUnix, window::Window};
use wry::{WebView, WebViewExtUnix};

pub(crate) struct GtkHost {
    viewport: gtk::Overlay,
    pub(super) fixed: gtk::Fixed,
}

impl GtkHost {
    pub(crate) fn new(window: &Window) -> wry::Result<Self> {
        let vbox = window.default_vbox().ok_or_else(|| {
            wry::Error::Io(std::io::Error::other("Отсутствует контейнер окна GTK."))
        })?;
        // GtkFixed's preferred size normally includes the *old* size of every
        // child. Putting it directly in the box would prevent shrinking a
        // tiled window. Overlay measures only its main (size-neutral) child.
        let viewport = gtk::Overlay::new();
        let base = gtk::DrawingArea::new();
        viewport.add(&base);
        let fixed = gtk::Fixed::new();
        fixed.set_halign(gtk::Align::Fill);
        fixed.set_valign(gtk::Align::Fill);
        viewport.add_overlay(&fixed);
        vbox.pack_start(&viewport, true, true, 0);
        // Only now, when the container is still empty: never show_all on an
        // existing host, which would also reveal hidden pages or the AI view.
        viewport.show_all();
        Ok(Self { viewport, fixed })
    }

    pub(crate) fn extent(&self, window: &Window) -> (f64, f64) {
        let w = self.viewport.allocated_width();
        let h = self.viewport.allocated_height();
        if self.viewport.is_mapped() && w > 1 && h > 1 {
            (f64::from(w), f64::from(h))
        } else {
            // Initial geometry before GTK's first allocation. connect_resize
            // will replace it with the actual area below the native menu.
            let s = window.inner_size().to_logical::<f64>(window.scale_factor());
            (s.width, s.height)
        }
    }

    pub(crate) fn connect_resize(&self, proxy: WindowProxy) {
        let last = Cell::new((0, 0));
        self.viewport.connect_size_allocate(move |_, a| {
            let size = (a.width(), a.height());
            if size.0 > 1 && size.1 > 1 && last.replace(size) != size {
                let _ = proxy.send_event(Message::GtkAllocated);
            }
        });
    }
}

pub(super) fn sandboxed(web: &WebView) -> bool {
    use webkit2gtk::{WebContextExt, WebViewExt};
    web.webview()
        .context()
        .is_some_and(|context| context.is_sandbox_enabled())
}

pub(super) fn ephemeral(web: &WebView) -> bool {
    use webkit2gtk::{WebViewExt, WebsiteDataManagerExt};
    let web = web.webview();
    web.is_ephemeral()
        && web
            .website_data_manager()
            .is_some_and(|data| data.is_ephemeral())
}

pub(super) fn owns_focus(web: &WebView, expected: &Window) -> bool {
    let window = expected.gtk_window();
    if !window.is_active() {
        return false;
    }
    let web = web.webview();
    let widget: &gtk::Widget = web.upcast_ref();
    window
        .focused_widget()
        .is_some_and(|focus| (focus == *widget || focus.is_ancestor(widget)) && widget.is_mapped())
}

// Wry::bounds() on GtkFixed reports the *requested* rectangle, which can be
// correct even when the display allocation is stale. Verify both it and the
// WebKit allocation/visibility in a real smoke test.
pub(super) fn allocated(web: &WebView, expected: rustle_core::Bounds) -> bool {
    let web = web.webview();
    let Some(fixed) = web.parent().and_then(|w| w.downcast::<gtk::Fixed>().ok()) else {
        return false;
    };
    let a = web.allocation();
    let host = fixed.allocation();
    let near = |got, want: f64| (f64::from(got) - want).abs() <= 1.;
    web.is_mapped()
        && near(a.x() - host.x(), expected.x)
        && near(a.y() - host.y(), expected.y)
        && near(a.width(), expected.width)
        && near(a.height(), expected.height)
}

#[cfg(test)]
#[path = "backend_gtk_test.rs"]
mod tests;
