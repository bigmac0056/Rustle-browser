//! One coordinate space per GTK window. All sizes here are GTK logical pixels.
//! Tao owns the top-level; the native menu occupies its own row above this host.
use crate::{Message, WindowProxy};
use gtk::prelude::*;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};
use tao::{platform::unix::WindowExtUnix, window::Window};
use wry::{WebView, WebViewExtUnix};

pub(crate) struct GtkHost {
    viewport: gtk::Overlay,
    start_progress: gtk::Spinner,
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
        // Below the fixed layer, without affecting its client size or focus.
        // Never show a stale site under the address of a new tab.
        let start_progress = gtk::Spinner::new();
        start_progress.set_size_request(36, 36);
        start_progress.set_halign(gtk::Align::Center);
        start_progress.set_valign(gtk::Align::Center);
        start_progress.set_no_show_all(true);
        viewport.add_overlay(&start_progress);
        viewport.set_overlay_pass_through(&start_progress, true);
        let fixed = gtk::Fixed::new();
        fixed.set_halign(gtk::Align::Fill);
        fixed.set_valign(gtk::Align::Fill);
        viewport.add_overlay(&fixed);
        vbox.pack_start(&viewport, true, true, 0);
        // Only now, when the container is still empty: never show_all on an
        // existing host, which would also reveal hidden pages or the AI view.
        viewport.show_all();
        Ok(Self {
            viewport,
            fixed,
            start_progress,
        })
    }

    pub(crate) fn show_start_progress(&self, waiting: bool) {
        if waiting == self.start_progress.is_active() {
            return;
        }
        if waiting {
            self.start_progress.show();
            self.start_progress.start();
        } else {
            self.start_progress.stop();
            self.start_progress.hide();
        }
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

fn context_error() -> wry::Error {
    wry::Error::Io(std::io::Error::other(
        "Безопасное временное хранилище и песочница WebKitGTK недоступны.",
    ))
}

pub(super) fn sandboxed_context() -> wry::Result<webkit2gtk::WebContext> {
    use webkit2gtk::{WebContextExt, WebsiteDataManagerExt};
    let context = webkit2gtk::WebContext::new_ephemeral();
    context.set_sandbox_enabled(true);
    if !context.is_sandbox_enabled()
        || !context.is_ephemeral()
        || !context
            .website_data_manager()
            .is_some_and(|data| data.is_ephemeral())
    {
        return Err(context_error());
    }
    Ok(context)
}

pub(super) fn context_anchor(context: &webkit2gtk::WebContext) -> webkit2gtk::WebView {
    // This seed exists only for Wry to inherit the exact native context
    // through its public related_view hook. It is never added to a GTK
    // container, shown, focused, loaded or given IPC; the actual Wry view
    // creates its own UserContentManager. No setting is toggled after seed.
    webkit2gtk::WebView::builder().web_context(context).build()
}

type Start = Rc<dyn Fn(String, &mut PathBuf) -> bool>;
type Finish = Rc<dyn Fn(String, Option<PathBuf>, bool)>;

pub(super) struct Downloads {
    start: Start,
    finish: Finish,
}

impl Downloads {
    pub(super) fn new(
        start: impl Fn(String, &mut PathBuf) -> bool + 'static,
        finish: impl Fn(String, Option<PathBuf>, bool) + 'static,
    ) -> Self {
        Self {
            start: Rc::new(start),
            finish: Rc::new(finish),
        }
    }
}

pub(super) fn bind_context(
    context: &webkit2gtk::WebContext,
    view: &WebView,
    callbacks: Option<Downloads>,
) -> wry::Result<()> {
    use webkit2gtk::{DownloadExt, URIRequestExt, WebContextExt, WebViewExt};
    let web = view.webview();
    if web.context().as_ref() != Some(context) || !context.is_sandbox_enabled() || !ephemeral(view)
    {
        return Err(context_error());
    }
    if callbacks.is_some() {
        // Only site views have download callbacks. Configure the actual
        // related view before navigation, without granting capture permissions.
        use webkit2gtk::SettingsExt;
        let settings = WebViewExt::settings(&web).ok_or_else(context_error)?;
        settings.set_enable_media(true);
        settings.set_enable_mediasource(true);
        settings.set_enable_media_capabilities(true);
    }
    // Wry 0.58.2 registers Wry callbacks on the context it built, not on
    // the one inherited via related_view. Use a single native handler on
    // the exact context above instead; no default destination is allowed.
    let owner = web.downgrade();
    context.connect_download_started(move |_, request| {
        let (Some(callbacks), Some(owner), Some(source)) =
            (&callbacks, owner.upgrade(), request.web_view())
        else {
            request.cancel();
            return;
        };
        if owner != source {
            request.cancel();
            return;
        }
        let owner = owner.downgrade();
        let start = callbacks.start.clone();
        let finish = callbacks.finish.clone();
        let ticket = Rc::new(RefCell::new(None));
        let failure = Rc::new(Cell::new(false));
        let failed = failure.clone();
        request.connect_failed(move |_, _| failed.set(true));
        let pending = ticket.clone();
        request.connect_finished(move |_| {
            if let Some((url, path)) = pending.borrow_mut().take() {
                finish(url, Some(path), !failure.get());
            }
        });
        let decided = Cell::new(false);
        request.connect_decide_destination(move |request, _suggested| {
            if decided.replace(true)
                || owner
                    .upgrade()
                    .is_none_or(|expected| request.web_view().as_ref() != Some(&expected))
            {
                request.cancel();
                return true;
            }
            let Some(url) = request
                .request()
                .and_then(|r| r.uri())
                .map(|u| u.to_string())
            else {
                request.cancel();
                return true;
            };
            let mut path = PathBuf::new();
            if !start(url.clone(), &mut path) {
                request.cancel();
                return true;
            }
            // Convert only the path reserved by the app journal, never use
            // the suggested filename or a path read from external metadata.
            let destination = url::Url::from_file_path(&path);
            ticket.replace(Some((url, path)));
            if let Ok(destination) = destination {
                request.set_allow_overwrite(false);
                request.set_destination(destination.as_str());
            } else {
                // Cancellation signals finish with the exact reserved path,
                // never an ambiguous same-URL sibling.
                request.cancel();
            }
            true
        });
    });
    Ok(())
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

#[cfg(all(debug_assertions, not(test)))]
pub(crate) use tests::split_fixture;

#[cfg(any(test, debug_assertions))]
#[path = "backend_gtk_test.rs"]
mod tests;
