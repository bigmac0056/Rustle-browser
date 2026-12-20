//! Native-only, once per process. Web content cannot initiate a handler change.
use block2::RcBlock;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{
    NSButton, NSFont, NSPopover, NSPopoverBehavior, NSTextField, NSView, NSViewController,
    NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSError, NSObject, NSPoint, NSRect, NSRectEdge, NSSize, NSString, NSURL,
};
use rustle_core::TabLayout;
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use tao::{platform::macos::WindowExtMacOS, window::Window};

static OFFERED: AtomicBool = AtomicBool::new(false);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<bool>>]
    struct RustleDefaultChoice;
    impl RustleDefaultChoice {
        #[unsafe(method(chooseDefaultBrowser:))]
        fn choose(&self, button:&NSButton) {
            self.ivars().set(Some(button.tag()==1));
        }
    }
);

pub(crate) struct Prompt {
    pending: bool,
    app: Option<Retained<NSURL>>,
    visible: Option<(Retained<NSPopover>, Retained<RustleDefaultChoice>)>,
    reply: Option<mpsc::Receiver<bool>>,
    requested: Option<&'static str>,
}

fn bundle() -> Option<Retained<NSURL>> {
    let exe = std::env::current_exe().ok()?;
    if !exe.ends_with("Contents/MacOS/Rustle") {
        return None;
    }
    let path = exe.ancestors().nth(3)?;
    if !path.ends_with("Rustle.app") {
        return None;
    }
    Some(NSURL::fileURLWithPath_isDirectory(
        &NSString::from_str(path.to_str()?),
        true,
    ))
}

fn missing(app: &NSURL) -> Option<&'static str> {
    let workspace = NSWorkspace::sharedWorkspace();
    ["https", "http"].into_iter().find(|scheme| {
        let url =
            NSURL::URLWithString(&NSString::from_str(&format!("{scheme}://example.org/"))).unwrap();
        workspace
            .URLForApplicationToOpenURL(&url)
            .and_then(|u| u.path())
            != app.path()
    })
}

impl Prompt {
    pub fn new(pending: bool) -> Self {
        Self {
            pending,
            app: None,
            visible: None,
            reply: None,
            requested: None,
        }
    }
    pub fn poll(
        &mut self,
        win: &Window,
        layout: TabLayout,
        ordinary: bool,
    ) -> Option<&'static str> {
        if self.pending && ordinary && win.is_focused() {
            self.pending = false;
            if objc2::available!(macos = 12.0) && !OFFERED.swap(true, Ordering::Relaxed) {
                let app = bundle()?;
                missing(&app)?;
                self.app = Some(app);
                self.show(win, layout);
            }
        }
        if let Some((pop, target)) = &self.visible {
            let choice = target.ivars().take();
            if ordinary && choice.is_none() && pop.isShown() {
                return None;
            }
            pop.close();
            self.visible = None;
            if !ordinary || choice != Some(true) {
                return None;
            }
        } else if let Some(reply) = &self.reply {
            let result = match reply.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(_) => false,
            };
            self.reply = None;
            if !result || !ordinary {
                return Some("Изменение браузера по умолчанию не подтверждено");
            }
        } else {
            return None;
        }
        let app = self.app.as_ref()?;
        let Some(scheme) = missing(app) else {
            return Some("Rustle — браузер по умолчанию");
        };
        if self.requested.is_some() && !(self.requested == Some("https") && scheme == "http") {
            return Some("Проверьте браузер по умолчанию в настройках macOS");
        }
        self.requested = Some(scheme);
        let (tx, rx) = mpsc::channel();
        self.reply = Some(rx);
        let callback = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.send(error.is_null());
        });
        NSWorkspace::sharedWorkspace()
            .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                app,
                &NSString::from_str(scheme),
                Some(&callback),
            );
        None
    }
    fn show(&mut self, win: &Window, layout: TabLayout) {
        let mtm = MainThreadMarker::new().unwrap();
        let size = NSSize::new(366., 128.);
        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::default(), size));
        for (text, y, font) in [
            (
                "Сделать Rustle основным браузером?",
                87.,
                NSFont::boldSystemFontOfSize(15.),
            ),
            (
                "Ссылки из других приложений откроются здесь.",
                61.,
                NSFont::systemFontOfSize(13.),
            ),
        ] {
            let title = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            title.setFont(Some(&font));
            title.setFrame(NSRect::new(NSPoint::new(18., y), NSSize::new(334., 23.)));
            view.addSubview(&title);
        }
        let obj = RustleDefaultChoice::alloc(mtm).set_ivars(Cell::new(None));
        // SAFETY: NSObject initialization, with the target retained for the popover lifetime.
        let target: Retained<RustleDefaultChoice> = unsafe { msg_send![super(obj), init] };
        for (tag, text, x, w) in [(0, "Позже", 68., 100.), (1, "Сделать основным", 171., 182.)]
        {
            // SAFETY: selector matches the NSButton action above.
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(text),
                    Some(&target),
                    Some(objc2::sel!(chooseDefaultBrowser:)),
                    mtm,
                )
            };
            button.setTag(tag);
            button.setFrame(NSRect::new(NSPoint::new(x, 13.), NSSize::new(w, 35.)));
            view.addSubview(&button);
        }
        let vc = NSViewController::new(mtm);
        vc.setView(&view);
        let pop = NSPopover::new(mtm);
        pop.setContentViewController(Some(&vc));
        pop.setContentSize(size);
        pop.setBehavior(NSPopoverBehavior::Transient);
        // SAFETY: Tao owns the live NSView, borrowed only on the UI thread.
        let host = unsafe { &*win.ns_view().cast::<NSView>() };
        let c = layout.content;
        let bottom = layout.shell.y > 0.;
        let y = if bottom { c.y + c.height } else { c.y };
        let y = if host.isFlipped() {
            y
        } else {
            host.bounds().size.height - y
        };
        pop.showRelativeToRect_ofView_preferredEdge(
            NSRect::new(NSPoint::new(c.x + c.width / 2., y), NSSize::new(1., 1.)),
            host,
            if bottom {
                NSRectEdge::MaxY
            } else {
                NSRectEdge::MinY
            },
        );
        self.visible = Some((pop, target));
    }
}
impl Drop for Prompt {
    fn drop(&mut self) {
        if let Some((pop, _)) = &self.visible {
            pop.close()
        }
    }
}
