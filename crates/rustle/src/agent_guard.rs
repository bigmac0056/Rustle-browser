//! Temporary network confinement for a user-confirmed agent navigation.
//! Does not replace Wry delegates or touch other content rule lists.
use std::path::Path;
use wry::WebView;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use block2::RcBlock;
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_foundation::{NSError, NSString, NSURL};
    use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKUserContentController};
    use serde_json::json;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::atomic::{AtomicU64, Ordering},
    };
    use url::{Host, Url};
    use wry::WebViewExtMacOS;

    static NEXT: AtomicU64 = AtomicU64::new(1);
    type Done = Box<dyn FnOnce(Result<(), String>)>;

    #[derive(Clone, Default)]
    pub(crate) struct Guard(Rc<Slot>);

    #[derive(Default)]
    struct Slot {
        epoch: Cell<u64>,
        active: RefCell<Option<Active>>,
    }

    struct Active {
        controller: Retained<WKUserContentController>,
        list: Retained<WKContentRuleList>,
        store: Retained<WKContentRuleListStore>,
        id: Retained<NSString>,
    }

    fn forget(store: &WKContentRuleListStore, id: &NSString) {
        let completion = RcBlock::new(|_: *mut NSError| {});
        // SAFETY: called on the UI thread; identifier names only a rule made here.
        // Apple retains the block for the asynchronous operation.
        unsafe {
            store.removeContentRuleListForIdentifier_completionHandler(Some(id), Some(&completion));
        }
    }

    impl Drop for Active {
        fn drop(&mut self) {
            debug_assert!(MainThreadMarker::new().is_some());
            // SAFETY: this slot is Rc/main-thread only; it owns the exact handle
            // previously installed. Other content lists, including adblock, stay.
            unsafe { self.controller.removeContentRuleList(&self.list) };
            forget(&self.store, &self.id);
        }
    }

    impl Guard {
        pub(crate) fn clear(&self) {
            self.0.epoch.set(self.0.epoch.get().wrapping_add(1));
            let old = self.0.active.borrow_mut().take();
            drop(old);
        }
    }

    fn safe_origin_pattern(target: &str) -> Result<String, String> {
        let u = Url::parse(target).map_err(|_| "Некорректный адрес действия.")?;
        let host = u.host().ok_or("У действия нет допустимого хоста.")?;
        if !u.username().is_empty()
            || u.password().is_some()
            || u.port() == Some(0)
            || !(u.scheme() == "https"
                || (u.scheme() == "http"
                    && matches!(&host, Host::Ipv4(ip) if *ip == std::net::Ipv4Addr::LOCALHOST)))
        {
            return Err("Агент не может открывать этот адрес.".into());
        }
        // url normalizes default ports. The slash makes this an exact origin,
        // never a permitted prefix of another host, port, or userinfo.
        let origin = u.origin().ascii_serialization();
        if origin == "null" {
            return Err("У действия нет допустимого источника.".into());
        }
        let mut out = String::from("^");
        for c in origin.chars() {
            if matches!(c, '.' | '[' | ']') {
                out.push('\\');
            } else if !(c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '-')) {
                return Err("Не удалось безопасно ограничить источник действия.".into());
            }
            out.push(c);
        }
        out.push('/');
        Ok(out)
    }

    pub(crate) fn prepare(
        view: &WebView,
        slot: &Guard,
        dir: &Path,
        target: &str,
        callback: impl FnOnce(Result<(), String>) + 'static,
    ) -> Result<(), String> {
        let marker = MainThreadMarker::new().ok_or("Для навигации нужен главный поток WebKit.")?;
        let pattern = safe_origin_pattern(target)?;
        if !dir.is_absolute() {
            return Err("Недоступен локальный каталог правил действия.".into());
        }
        crate::storage::check_directory(dir, true)
            .map_err(|_| "Недоступен локальный каталог правил действия.")?;
        let dir = NSString::from_str(dir.to_str().ok_or("Недоступен путь к правилам действия.")?);
        let dir_url = NSURL::fileURLWithPath_isDirectory(&dir, true);
        // SAFETY: checked app-state directory, AppKit main-thread marker and
        // retained controller obtained from this exact live content view.
        let (store, controller) = unsafe {
            let store = WKContentRuleListStore::storeWithURL(Some(&dir_url), marker)
                .ok_or("WebKit не смог подготовить сетевое ограничение.")?;
            let controller = view.webview().configuration().userContentController();
            (store, controller)
        };
        let encoded = NSString::from_str(
            &json!([
                {"trigger":{"url-filter":".*"},"action":{"type":"block"}},
                {"trigger":{"url-filter":pattern,"url-filter-is-case-sensitive":true},
                 "action":{"type":"ignore-previous-rules"}}
            ])
            .to_string(),
        );
        let id = NSString::from_str(&format!(
            "rustle-agent-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        slot.clear();
        let epoch = slot.0.epoch.get();
        let slot = slot.0.clone();
        let cb: RefCell<Option<Done>> = RefCell::new(Some(Box::new(callback)));
        let store_ref = store.clone();
        let id_ref = id.clone();
        let completion = RcBlock::new(move |rule: *mut WKContentRuleList, error: *mut NSError| {
            let Some(done) = cb.borrow_mut().take() else {
                return;
            };
            if MainThreadMarker::new().is_none() {
                done(Err("WebKit не подтвердил поток установки правила.".into()));
                return;
            }
            if epoch != slot.epoch.get() {
                if !rule.is_null() {
                    forget(&store_ref, &id_ref);
                }
                done(Err("Ожидающее действие отменено.".into()));
                return;
            }
            // SAFETY: WebKit supplies a live object for the duration of this
            // callback; retain it before returning from the callback.
            let candidate = unsafe { Retained::retain(rule) };
            let Some(list) = candidate.filter(|_| error.is_null()) else {
                done(Err(
                    "WebKit не применил сетевое ограничение; переход отменён.".into(),
                ));
                return;
            };
            // SAFETY: same retained controller and main thread as above.
            unsafe { controller.addContentRuleList(&list) };
            *slot.active.borrow_mut() = Some(Active {
                controller: controller.clone(),
                list,
                store: store_ref.clone(),
                id: id_ref.clone(),
            });
            done(Ok(()));
        });
        // SAFETY: retained store on the main thread; all callback captures are
        // owned and WebKit copies the block until compilation completes.
        unsafe {
            store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                Some(&id),
                Some(&encoded),
                Some(&completion),
            );
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::safe_origin_pattern;

        #[test]
        fn pattern_is_anchored_and_escapes_exact_host() {
            assert_eq!(
                safe_origin_pattern("https://example.net/a").unwrap(),
                "^https://example\\.net/"
            );
            assert_eq!(
                safe_origin_pattern("http://127.0.0.1:43180/a").unwrap(),
                "^http://127\\.0\\.0\\.1:43180/"
            );
            assert_eq!(
                safe_origin_pattern("https://[2001:db8::1]:8443/a").unwrap(),
                "^https://\\[2001:db8::1\\]:8443/"
            );
        }

        #[test]
        fn rejects_non_network_credentials_and_insecure_remote_destinations() {
            for url in [
                "file:///tmp/demo",
                "javascript:alert(0)",
                "https://test@example.org/",
                "http://example.org/",
                "http://127.0.0.1:0/",
            ] {
                assert!(safe_origin_pattern(url).is_err(), "{url}");
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use mac::{Guard, prepare};

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Default)]
pub(crate) struct Guard;

#[cfg(not(target_os = "macos"))]
impl Guard {
    pub(crate) fn clear(&self) {}
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn prepare(
    _view: &WebView,
    _slot: &Guard,
    _dir: &Path,
    _target: &str,
    _callback: impl FnOnce(Result<(), String>) + 'static,
) -> Result<(), String> {
    Err("Ограниченный агентный переход доступен только на macOS.".into())
}
