//! A native text card can extend past the toolbar without waking a sleeping tab.
use super::*;
use objc2::{MainThreadOnly, rc::Retained};
use objc2_app_kit::{NSBox, NSBoxType, NSColor, NSFont, NSTextField, NSTitlePosition};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use wry::WebViewExtMacOS;

#[derive(Default)]
pub(super) struct Preview(RefCell<Option<Retained<NSBox>>>);
impl Preview {
    pub(super) fn clear(&self) {
        if let Some(card) = self.0.borrow_mut().take() {
            card.removeFromSuperview();
        }
    }
}
impl App {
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
        let Some(hostname) = host(tab.url()) else {
            return;
        };
        let mtm = objc2::MainThreadMarker::new().expect("UI thread");
        let Some(anchor) = obj["anchor"].as_f64().filter(|a| a.is_finite()) else {
            return;
        };
        let layout = self.layout();
        let page = layout.content;
        if page.width < 160. || page.height < 100. {
            return;
        }
        let w = 320_f64.min(page.width - 16.);
        let title = NSTextField::wrappingLabelWithString(
            &NSString::from_str(&clip_title(tab.title())),
            mtm,
        );
        title.setSelectable(false);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(13.)));
        title.setPreferredMaxLayoutWidth(w - 28.);
        let height = title
            .sizeThatFits(NSSize::new(w - 28., 500.))
            .height
            .ceil()
            .clamp(18., (page.height - 62.).min(220.));
        let h = height + 48.;
        let x = page.x + 8.;
        let y = page.y + 8.;
        let right = page.x + page.width - w - 8.;
        let bottom = page.y + page.height - h - 8.;
        // From the outer edge of #chrome: 5pt padding + 1pt #tabsrow
        // inset + 31pt tab + 2pt clearance. Compact tabs end slightly earlier.
        const TAB_INSET: f64 = 39.;
        let (left, top) = match self.config.placement {
            TabPlacement::Top => (
                (anchor - w / 2.).clamp(x, right.max(x)),
                layout.shell.y + TAB_INSET,
            ),
            TabPlacement::Bottom => (
                (anchor - w / 2.).clamp(x, right.max(x)),
                layout.shell.y + layout.shell.height - TAB_INSET - h,
            ),
            TabPlacement::Left => (x, (anchor - h / 2.).clamp(y, bottom.max(y))),
            TabPlacement::Right => (right, (anchor - h / 2.).clamp(y, bottom.max(y))),
        };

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
        let card = NSBox::initWithFrame(NSBox::alloc(mtm), rect);
        card.setBoxType(NSBoxType::Custom);
        card.setTitlePosition(NSTitlePosition::NoTitle);
        card.setContentViewMargins(NSSize::new(0., 0.));
        card.setCornerRadius(12.);
        card.setBorderWidth(1.);
        card.setBorderColor(&NSColor::separatorColor());
        card.setFillColor(&NSColor::windowBackgroundColor());
        title.setFrame(NSRect::new(
            NSPoint::new(13., 33.),
            NSSize::new(w - 28., height),
        ));
        let domain = NSTextField::labelWithString(&NSString::from_str(&hostname), mtm);
        domain.setTextColor(Some(&NSColor::secondaryLabelColor()));
        domain.setFont(Some(&NSFont::systemFontOfSize(12.)));
        domain.setFrame(NSRect::new(
            NSPoint::new(13., 10.),
            NSSize::new(w - 28., 18.),
        ));
        card.addSubview(&title);
        card.addSubview(&domain);
        root.addSubview(&card);
        self.preview.0.replace(Some(card));
    }
}
