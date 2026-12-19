//! Host-only read transport; this module has no agent commands, network or credentials.
use wry::WebView;

#[cfg(target_os = "macos")]
const MAX_REPLY: usize = 32 * 1024;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use block2::RcBlock;
    use objc2::{
        MainThreadMarker,
        rc::Retained,
        runtime::{AnyClass, AnyObject, NSObjectProtocol},
        sel,
    };
    use objc2_foundation::{NSError, NSString};
    use objc2_web_kit::WKContentWorld;
    use std::cell::RefCell;
    use wry::WebViewExtMacOS;

    thread_local! {
        static WORLD: RefCell<Option<Retained<WKContentWorld>>> = const { RefCell::new(None) };
    }

    pub(super) fn ready(view: &WebView) -> bool {
        MainThreadMarker::new().is_some()
            && AnyClass::get(c"WKContentWorld")
                .is_some_and(|c| c.metaclass().responds_to(sel!(worldWithName:)))
            && view.webview().respondsToSelector(sel!(evaluateJavaScript:inFrame:inContentWorld:completionHandler:))
            // SAFETY: queried only on the UI thread from the live view above.
            && !unsafe { view.webview().isLoading() }
    }

    pub(super) fn dispatch(
        view: &WebView,
        token: u64,
        capture: bool,
        callback: impl FnOnce(Option<String>) + 'static,
    ) -> bool {
        if !ready(view) {
            return false;
        }
        let mtm = MainThreadMarker::new().expect("checked main thread");
        let world = WORLD.with(|slot| {
            slot.borrow_mut()
                .get_or_insert_with(|| {
                    // SAFETY: both the factory selector and main-thread marker were checked.
                    unsafe {
                        WKContentWorld::worldWithName(
                            &NSString::from_str("org.rustle.compare-read-only.v1"),
                            mtm,
                        )
                    }
                })
                .clone()
        });
        let script = NSString::from_str(&format!(
            "JSON.stringify({}(\"{token}\",{capture}))",
            include_str!("../assets/compare_capture.js")
        ));
        let callback = RefCell::new(Some(callback));
        let done = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            if let Some(send) = callback.borrow_mut().take() {
                // SAFETY: WebKit supplies an object valid during this completion or NULL.
                let reply = if error.is_null() {
                    unsafe { Retained::retain(value) }
                        .and_then(|v| v.downcast::<NSString>().ok())
                        .filter(|s| s.len() <= MAX_REPLY)
                        .map(|s| s.to_string())
                        .filter(|s| s.len() <= MAX_REPLY)
                } else {
                    None
                };
                send(reply);
            }
        });
        // SAFETY: WebKit retains the completion; nil frame evaluates only the main document.
        // Named world is required and never falls back to the page's JS realm.
        unsafe {
            view.webview()
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &script,
                    None,
                    &world,
                    Some(&done),
                );
        }
        true
    }
}

pub(crate) fn ready(view: &WebView) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::ready(view)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = view;
        false
    }
}
pub(crate) fn dispatch(
    view: &WebView,
    token: u64,
    capture: bool,
    callback: impl FnOnce(Option<String>) + 'static,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::dispatch(view, token, capture, callback)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (view, token, capture, callback);
        false
    }
}
