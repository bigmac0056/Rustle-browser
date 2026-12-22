//! The image stays in AppKit and is discarded as soon as the pointer leaves.
use super::*;
use objc2::{MainThreadOnly, rc::Retained};
use objc2_app_kit::{NSImage, NSImageFrameStyle, NSImageView};
use objc2_foundation::{NSError, NSNumber, NSPoint, NSRect, NSSize};
use objc2_web_kit::WKSnapshotConfiguration;
use wry::WebViewExtMacOS;

#[derive(Default)]
pub(super) struct Preview(RefCell<Option<Rc<Retained<NSImageView>>>>);
impl Preview {
    pub(super) fn clear(&self) {
        if let Some(card) = self.0.borrow_mut().take() {
            card.removeFromSuperview();
        }
    }
}
impl App {
    #[allow(unsafe_code)]
    pub(super) fn preview_tab(&self, obj: &Value) {
        if self.in_private() || self.appearance || !palette_window_active(&self.window) {
            return;
        }
        let Some(i) = obj["id"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .and_then(|id| self.idx_visible(id))
        else {
            return;
        };
        let tab = &self.tabs[i];
        if tab.private || tab.manager.is_some() || !crate::backend::is_network(tab.url()) {
            return;
        }
        let Some(view) = &tab.view else { return };
        let Some(anchor) = obj["anchor"].as_f64().filter(|a| a.is_finite()) else {
            return;
        };
        let page = self.layout().content;
        if page.width < 160. || page.height < 100. {
            return;
        }
        let w = 264_f64.min(page.width - 16.).min((page.height - 16.) * 1.6);
        let h = w / 1.6;
        let x = page.x + 8.;
        let y = page.y + 8.;
        let right = page.x + page.width - w - 8.;
        let bottom = page.y + page.height - h - 8.;
        let (left, top) = match self.config.placement {
            TabPlacement::Top => ((anchor - w / 2.).clamp(x, right.max(x)), y),
            TabPlacement::Bottom => ((anchor - w / 2.).clamp(x, right.max(x)), bottom),
            TabPlacement::Left => (x, (anchor - h / 2.).clamp(y, bottom.max(y))),
            TabPlacement::Right => (right, (anchor - h / 2.).clamp(y, bottom.max(y))),
        };
        let mtm = objc2::MainThreadMarker::new().expect("UI thread");
        let web = view.web.webview();
        let Some(root) = self
            .shell
            .web
            .webview()
            .window()
            .and_then(|win| win.contentView())
        else {
            return;
        };
        let origin = if root.isFlipped() {
            top
        } else {
            root.bounds().size.height - top - h
        };
        let rect = NSRect::new(NSPoint::new(left, origin), NSSize::new(w, h));
        let card = Rc::new(NSImageView::initWithFrame(NSImageView::alloc(mtm), rect));
        card.setImageFrameStyle(NSImageFrameStyle::Photo);
        let weak = Rc::downgrade(&card);
        self.preview.0.replace(Some(card));
        let done = block2::RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            if !error.is_null() {
                return;
            }
            // SAFETY: WebKit provides a borrowed NSImage for this main-thread callback.
            if let Some(card) = weak.upgrade()
                && let Some(image) = unsafe { image.as_ref() }
            {
                card.setImage(Some(image));
                root.addSubview(&card);
            }
        });
        // SAFETY: WKWebView and its configuration are used on the main thread.
        // WebKit copies the completion block. No pixels cross the IPC boundary.
        unsafe {
            let cfg = WKSnapshotConfiguration::new(mtm);
            cfg.setSnapshotWidth(Some(&NSNumber::new_f64(w - 6.)));
            cfg.setAfterScreenUpdates(false);
            web.takeSnapshotWithConfiguration_completionHandler(Some(&cfg), &done);
        }
    }
}
