//! Platform-native request filtering. Only content children opt in here.
#[cfg(target_os = "macos")]
mod mac {
    use crate::adblock_engine::{Rules, Shard};
    use block2::RcBlock;
    use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
    use objc2_foundation::{NSError, NSString, NSURL};
    use objc2_web_kit::{
        WKContentRuleList, WKContentRuleListStore, WKUserContentController, WKUserScript,
        WKUserScriptInjectionTime,
    };
    use std::{
        cell::RefCell,
        collections::{BTreeSet, HashSet},
        path::Path,
        rc::Rc,
        sync::Arc,
    };
    use wry::{WebView, WebViewExtMacOS};

    const MAX_SHARDS: usize = 64;
    const MAX_SCRIPT_BYTES: usize = 512 * 1024;
    type Completed = Box<dyn FnOnce(u64, Result<NativeStats, String>)>;

    #[derive(Clone, Debug, Default)]
    pub struct NativeStats {
        pub loaded_from_cache: usize,
        pub compiled: usize,
    }

    #[derive(Clone, Copy)]
    enum Layer {
        Network,
        Cosmetic,
    }

    #[derive(Clone)]
    struct InstalledList {
        id: String,
        layer: Layer,
        list: Retained<WKContentRuleList>,
    }

    #[derive(Default)]
    pub struct MacAttachment {
        lists: Vec<InstalledList>,
        script: Option<(String, Retained<WKUserScript>)>,
    }

    struct Candidate {
        revision: u64,
        rules: Arc<Rules>,
        allow: BTreeSet<String>,
        done: Completed,
        lists: Vec<InstalledList>,
        stats: NativeStats,
    }
    impl Candidate {
        fn next(&self) -> Option<(Layer, &Shard)> {
            let i = self.lists.len();
            if let Some(shard) = self.rules.network.get(i) {
                Some((Layer::Network, shard))
            } else {
                self.rules
                    .cosmetic
                    .get(i - self.rules.network.len())
                    .map(|shard| (Layer::Cosmetic, shard))
            }
        }
    }

    struct Published {
        scriptlets: String,
        allow: BTreeSet<String>,
        lists: Vec<InstalledList>,
    }
    struct State {
        store: Retained<WKContentRuleListStore>,
        wanted_allow: BTreeSet<String>,
        latest: Option<u64>,
        // At most one outstanding native request; newer candidate replaces queued.
        active: Option<Candidate>,
        queued: Option<Candidate>,
        published: Option<Published>,
    }

    pub struct NativeBlocker(Rc<RefCell<State>>);

    // The only caller derives this path from the validated Rustle state dir.
    // Storage verifies every component before WebKit can write to it.
    fn ensure_cache(path: &Path) -> Result<std::path::PathBuf, String> {
        if !path.is_absolute() {
            return Err("WK cache directory must be absolute".into());
        }
        crate::storage::check_directory(path, true)
            .map_err(|_| "WK cache must be a real application-state directory".to_owned())?;
        Ok(path.to_owned())
    }

    impl NativeBlocker {
        pub fn new(store_dir: &Path) -> Result<Self, String> {
            let mtm = MainThreadMarker::new().ok_or("WK cache requires the main thread")?;
            let cache = ensure_cache(store_dir)?;
            let path = NSString::from_str(cache.to_str().ok_or("WK cache path is not UTF-8")?);
            let url = NSURL::fileURLWithPath_isDirectory(&path, true);
            // SAFETY: directory is validated app state; marker proves main-thread access.
            let store = unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm) }
                .ok_or("could not open the WK rule-list store")?;
            Ok(Self(Rc::new(RefCell::new(State {
                store,
                wanted_allow: BTreeSet::new(),
                latest: None,
                active: None,
                queued: None,
                published: None,
            }))))
        }

        pub fn set_allow(&self, allow: &[String]) {
            self.0.borrow_mut().wanted_allow = allow.iter().cloned().collect();
        }

        pub fn stage(
            &self,
            revision: u64,
            rules: Arc<Rules>,
            allow: Vec<String>,
            done: impl FnOnce(u64, Result<NativeStats, String>) + 'static,
        ) -> Result<(), String> {
            let count = rules.network.len() + rules.cosmetic.len();
            if count == 0 || count > MAX_SHARDS {
                return Err("invalid number of WK rule shards".into());
            }
            let mut ids = HashSet::new();
            for shard in rules.network.iter().chain(&rules.cosmetic) {
                if shard.id.is_empty()
                    || shard.id.len() > 160
                    || !shard
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                    || !ids.insert(&shard.id)
                    || shard.json.len() > 32 * 1024 * 1024
                {
                    return Err("invalid WK rule shard".into());
                }
            }
            let allow: BTreeSet<_> = allow.into_iter().collect();
            let mut s = self.0.borrow_mut();
            if s.latest.is_some_and(|latest| revision <= latest) {
                return Err("stale WK rule revision".into());
            }
            if allow != s.wanted_allow {
                return Err("stale WK whitelist snapshot".into());
            }
            s.latest = Some(revision);
            let start = s.active.is_none();
            s.queued = Some(Candidate {
                revision,
                rules,
                allow,
                done: Box::new(done),
                lists: Vec::with_capacity(count),
                stats: NativeStats::default(),
            });
            drop(s);
            if start {
                advance(&self.0);
            }
            Ok(())
        }

        pub fn apply(
            &self,
            view: &WebView,
            installed: &mut MacAttachment,
            ready: bool,
            flags: &crate::storage::Config,
        ) -> Result<(), String> {
            let mtm = MainThreadMarker::new().ok_or("WK controller requires the main thread")?;
            let webview = view.webview();
            // SAFETY: the live Wry subclass inherits WKWebView; all objects are
            // retained and this is the UI thread. No controller is shared with the shell.
            let controller = unsafe { webview.configuration().userContentController() };
            let s = self.0.borrow();
            // More newly allowed hosts must never be subjected to an older,
            // stricter ruleset. Removing an allowance can safely remain more
            // permissive until the newly compiled rules are ready.
            let wanted: Vec<_> = s
                .published
                .as_ref()
                .filter(|p| s.wanted_allow.is_subset(&p.allow))
                .map(|p| {
                    p.lists
                        .iter()
                        .filter(|r| match r.layer {
                            Layer::Network => ready && flags.adblock_network,
                            Layer::Cosmetic => ready && flags.adblock_cosmetic,
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let bundle = s
                .published
                .as_ref()
                .filter(|_| ready && flags.adblock_scriptlets)
                .map_or("", |p| p.scriptlets.as_str());
            let script = document_script(bundle, flags.adblock_youtube, &s.wanted_allow);
            drop(s);
            apply_lists(&controller, &mut installed.lists, wanted);
            apply_script(&controller, &mut installed.script, script, mtm);
            Ok(())
        }
    }

    // The bundled player filter needs no downloaded lists. Only pass the
    // enabled YouTube hosts into the document, never unrelated exceptions.
    fn document_script(bundle: &str, youtube: bool, allow: &BTreeSet<String>) -> Option<String> {
        let mut script = wrap_script(bundle, allow).unwrap_or_default();
        if youtube {
            let hosts: Vec<_> = crate::blocker::YOUTUBE_HOSTS
                .iter()
                .copied()
                .filter(|host| !allow.contains(*host))
                .collect();
            if !hosts.is_empty() {
                script.push_str(include_str!("../assets/youtube.js"));
                script.push_str(&format!("({});", serde_json::json!(hosts)));
            }
        }
        (!script.is_empty()).then_some(script)
    }

    #[test]
    fn player_filter_respects_toggle_and_exact_site_without_any_lists() {
        let mut allow = BTreeSet::from(["www.youtube.com".to_owned(), "example.org".to_owned()]);
        assert!(document_script("", false, &allow).is_none());
        let source = document_script("", true, &allow).unwrap();
        assert!(source.contains(r#""m.youtube.com""#));
        assert!(!source.contains("www.youtube.com"));
        assert!(!source.contains("example.org"));
        allow.extend(crate::blocker::YOUTUBE_HOSTS.iter().map(|s| s.to_string()));
        assert!(document_script("", true, &allow).is_none());
        assert!(
            document_script("void 0;", true, &allow)
                .unwrap()
                .contains("void 0;")
        );
    }

    fn wrap_script(source: &str, allow: &BTreeSet<String>) -> Option<String> {
        if source.is_empty() || source.len() > MAX_SCRIPT_BYTES {
            return None;
        }
        let allowed = serde_json::to_string(allow).ok()?;
        Some(format!(
            "(()=>{{if(location.protocol!=='https:'&&location.protocol!=='http:')return;\
             const h=location.hostname.toLowerCase().replace(/\\.$/,'');\
             if({allowed}.includes(h))return;\n{source}\n}})();"
        ))
    }

    fn apply_lists(
        controller: &WKUserContentController,
        old: &mut Vec<InstalledList>,
        next: Vec<InstalledList>,
    ) {
        // SAFETY: the controller and both lists are retained on the owning UI
        // thread. Remove only handles this attachment previously added.
        unsafe {
            for list in old
                .iter()
                .filter(|old| !next.iter().any(|n| n.id == old.id))
            {
                controller.removeContentRuleList(&list.list);
            }
            for list in next
                .iter()
                .filter(|new| !old.iter().any(|o| o.id == new.id))
            {
                controller.addContentRuleList(&list.list);
            }
        }
        *old = next;
    }

    fn apply_script(
        controller: &WKUserContentController,
        old: &mut Option<(String, Retained<WKUserScript>)>,
        next: Option<String>,
        mtm: MainThreadMarker,
    ) {
        if old.as_ref().map(|(source, _)| source.as_str()) == next.as_deref() {
            return;
        }
        // SAFETY: main-thread-confined from apply(); only our identical retained
        // script is removed from the snapshot. WK has no public remove-one API;
        // restore unrelated scripts in their existing order before returning.
        unsafe {
            if let Some((_, former)) = old.take() {
                let snapshot = controller.userScripts();
                controller.removeAllUserScripts();
                for i in 0..snapshot.count() {
                    let script = snapshot.objectAtIndex(i);
                    if Retained::as_ptr(&script) != Retained::as_ptr(&former) {
                        controller.addUserScript(&script);
                    }
                }
            }
            if let Some(source) = next {
                let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(&source),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                );
                controller.addUserScript(&script);
                *old = Some((source, script));
            }
        }
    }

    /// Called only when no native query is outstanding.
    fn advance(state: &Rc<RefCell<State>>) {
        let mut s = state.borrow_mut();
        if s.active
            .as_ref()
            .is_some_and(|a| Some(a.revision) != s.latest)
        {
            s.active = None;
        }
        if s.active.is_none() {
            s.active = s.queued.take();
        }
        let Some(job) = s.active.as_ref() else {
            return;
        };
        if let Some((layer, shard)) = job.next() {
            let id = shard.id.clone();
            let revision = job.revision;
            drop(s);
            query(state, revision, layer, id, false);
            return;
        }
        let job = s.active.take().expect("candidate exists");
        // Catch an allowance change even before its engine candidate arrives.
        if job.allow != s.wanted_allow {
            drop(s);
            (job.done)(job.revision, Err("stale WK whitelist snapshot".into()));
            return;
        }
        s.published = Some(Published {
            scriptlets: job.rules.scriptlet_bundle().to_owned(),
            allow: job.allow,
            lists: job.lists,
        });
        drop(s);
        (job.done)(job.revision, Ok(job.stats));
        prune_cache(state, job.revision);
    }

    fn obsolete(id: &str, keep: &HashSet<&str>) -> bool {
        !keep.contains(id)
            && ["network", "cosmetic"].iter().any(|layer| {
                id.strip_prefix(&format!("rustle-stage35-v1-{layer}-"))
                    .is_some_and(|hash| {
                        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            })
    }

    #[test]
    fn only_remove_unused_rustle_shards() {
        let active = format!("rustle-stage35-v1-network-{}", "a".repeat(64));
        let keep = HashSet::from([active.as_str()]);
        assert!(!obsolete(&active, &keep));
        assert!(obsolete(&active.replace("network", "cosmetic"), &keep));
        assert!(obsolete(&active.replace("aaaa", "bbbb"), &keep));
        assert!(!obsolete(&active.replace("rustle", "other"), &keep));
        assert!(!obsolete(&active.replace("v1", "v2"), &keep));
        assert!(!obsolete(&format!("{active}.tmp"), &keep));
    }

    // Ask WebKit to retire its own compiled files only after a complete publish.
    fn prune_cache(state: &Rc<RefCell<State>>, revision: u64) {
        let store = state.borrow().store.clone();
        let weak = Rc::downgrade(state);
        let cb = RcBlock::new(move |ids: *mut objc2_foundation::NSArray<NSString>| {
            if MainThreadMarker::new().is_none() {
                return;
            }
            let Some(state) = weak.upgrade() else { return };
            let s = state.borrow();
            if s.latest != Some(revision) || s.active.is_some() || s.queued.is_some() {
                return;
            }
            let Some(current) = &s.published else { return };
            let keep = current.lists.iter().map(|item| item.id.as_str()).collect();
            // SAFETY: WebKit supplies the array for this callback's lifetime.
            let Some(ids) = (unsafe { ids.as_ref() }) else {
                return;
            };
            let done = RcBlock::new(|_: *mut NSError| {});
            for i in 0..ids.count() {
                let id = ids.objectAtIndex(i);
                if obsolete(&id.to_string(), &keep) {
                    // SAFETY: same main-thread store, retained identifier and copied block.
                    unsafe {
                        s.store
                            .removeContentRuleListForIdentifier_completionHandler(
                                Some(&id),
                                Some(&done),
                            )
                    };
                }
            }
        });
        // SAFETY: called on the main thread. WebKit copies the completion block.
        unsafe { store.getAvailableContentRuleListIdentifiers(Some(&cb)) };
    }

    fn query(state: &Rc<RefCell<State>>, revision: u64, layer: Layer, id: String, compile: bool) {
        let s = state.borrow();
        let identifier = NSString::from_str(&id);
        let json = if compile {
            s.active
                .as_ref()
                .and_then(Candidate::next)
                .map(|(_, shard)| NSString::from_str(&shard.json))
        } else {
            None
        };
        let store = s.store.clone();
        drop(s);
        let weak = Rc::downgrade(state);
        let cb = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            // WebKit schedules these callbacks on its main RunLoop. Objects are
            // valid for the scope of the callback; retain a non-null rule list.
            if MainThreadMarker::new().is_none() {
                return;
            }
            let mut s = state.borrow_mut();
            if s.latest != Some(revision) {
                drop(s);
                advance(&state);
                return;
            }
            let Some(job) = s.active.as_mut().filter(|j| j.revision == revision) else {
                return;
            };
            // SAFETY: WebKit calls with a retained-for-callback list or null.
            if let Some(value) = unsafe { Retained::retain(list) } {
                job.lists.push(InstalledList {
                    id: id.clone(),
                    layer,
                    list: value,
                });
                if compile {
                    job.stats.compiled += 1;
                } else {
                    job.stats.loaded_from_cache += 1;
                }
                drop(s);
                advance(&state);
            } else if !compile {
                drop(s);
                query(&state, revision, layer, id.clone(), true);
            } else {
                // SAFETY: non-null NSError is valid to read during this callback.
                let reason = unsafe { error.as_ref() }
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_else(|| "WebKit returned no compiled list".into());
                let job = s.active.take().expect("candidate exists");
                drop(s);
                (job.done)(
                    revision,
                    Err(format!("WK compile failed for {id}: {reason}")),
                );
            }
        });
        // SAFETY: owned Objective-C objects and a heap block that WebKit retains
        // until callback; no Rust state borrow is live across these calls.
        unsafe {
            if let Some(json) = json {
                store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                    Some(&identifier),
                    Some(&json),
                    Some(&cb),
                );
            } else {
                store.lookUpContentRuleListForIdentifier_completionHandler(
                    Some(&identifier),
                    Some(&cb),
                );
            }
        }
    }
}
#[cfg(target_os = "macos")]
pub use mac::{MacAttachment, NativeBlocker};

#[cfg(target_os = "windows")]
mod win {
    use crate::adblock_engine::Rules;
    use std::{cell::RefCell, rc::Rc, sync::Arc};
    use url::Url;
    use webview2_com::{
        ContentLoadingEventHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_TEXT_TRACK,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT, ICoreWebView2,
            ICoreWebView2_22,
        },
        NavigationStartingEventHandler, WebResourceRequestedEventHandler, take_pwstr,
    };
    use windows::Win32::System::Com::IStream;
    use windows_core::{Interface, PWSTR, w};
    use wry::{WebView, WebViewExtWindows};

    #[derive(Default)]
    pub struct WinPolicy {
        pub rules: Option<Arc<Rules>>,
        pub network: bool,
        pub allow: Vec<String>,
        /// Synthetic blocked responses successfully attached, not matcher hits.
        pub blocked: u64,
    }

    #[derive(Default)]
    struct Navigation {
        id: u64,
        host: Option<String>,
        committed: bool,
    }

    pub struct WindowsRegistration {
        webview: ICoreWebView2,
        filters: ICoreWebView2_22,
        filter_on: bool,
        start: Option<i64>,
        commit: Option<i64>,
        request: Option<i64>,
    }

    fn http(url: &str) -> Option<Url> {
        (url.len() <= 16384)
            .then(|| Url::parse(url).ok())
            .flatten()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some())
    }

    fn host(url: &Url) -> Option<String> {
        url.host_str()
            .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
    }

    fn request_kind(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
        match context {
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA
            | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_TEXT_TRACK => "media",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
            | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE
            | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
            _ => "other",
        }
    }

    impl WindowsRegistration {
        pub fn new(view: &WebView, policy: Rc<RefCell<WinPolicy>>) -> Result<Self, String> {
            let webview = view.webview();
            let filters = webview
                .cast::<ICoreWebView2_22>()
                .map_err(|_| "ad blocking requires WebView2 request source-kind support")?;
            let mut guard = Self {
                webview,
                filters,
                filter_on: false,
                start: None,
                commit: None,
                request: None,
            };
            let navigation = Rc::new(RefCell::new(Navigation::default()));
            let nav = navigation.clone();
            let started = NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut uri = PWSTR::null();
                let mut id = 0;
                // SAFETY: native callback gives live COM args and fills scoped
                // storage; take_pwstr releases the COM-allocated string.
                let parsed = unsafe {
                    if args.NavigationId(&mut id).is_ok() && args.Uri(&mut uri).is_ok() {
                        http(&take_pwstr(uri)).and_then(|u| host(&u))
                    } else {
                        None
                    }
                };
                *nav.borrow_mut() = Navigation {
                    id,
                    host: parsed,
                    committed: false,
                };
                Ok(())
            }));
            let nav = navigation.clone();
            let loading = ContentLoadingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut id = 0;
                // SAFETY: args are live during callback and id is a valid out-pointer.
                if unsafe { args.NavigationId(&mut id) }.is_ok() {
                    let mut n = nav.borrow_mut();
                    if id == n.id {
                        n.committed = n.host.is_some();
                    }
                }
                Ok(())
            }));
            let environment = view.environment();
            let requested =
                WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    let Some(expected) = navigation
                        .try_borrow()
                        .ok()
                        .filter(|n| n.committed)
                        .and_then(|n| n.host.clone())
                    else {
                        return Ok(());
                    };
                    let rules = match policy.try_borrow() {
                        Ok(p) if p.network && !p.allow.iter().any(|h| h == &expected) => {
                            p.rules.clone()
                        }
                        _ => None,
                    };
                    let Some(rules) = rules else {
                        return Ok(());
                    };
                    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                    let mut source = PWSTR::null();
                    // SAFETY: all COM objects belong to their WebView's UI STA and
                    // callback/out parameters are live. Any uncertainty permits the request.
                    let blocked = unsafe {
                        (|| -> Option<()> {
                            args.ResourceContext(&mut context).ok()?;
                            // Document context doesn't distinguish all frame/navigation
                            // cases. Never replace a user's navigation or error page.
                            if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                                return None;
                            }
                            sender.Source(&mut source).ok()?;
                            let document = take_pwstr(source);
                            if host(&http(&document)?).as_ref() != Some(&expected) {
                                return None;
                            }
                            let req = args.Request().ok()?;
                            let mut uri = PWSTR::null();
                            req.Uri(&mut uri).ok()?;
                            let address = take_pwstr(uri);
                            http(&address)?;
                            let mut method = PWSTR::null();
                            req.Method(&mut method).ok()?;
                            let method = take_pwstr(method);
                            if method.len() > 16
                                || !rules.matches(
                                    &address,
                                    &document,
                                    request_kind(context),
                                    &method,
                                )
                            {
                                return None;
                            }
                            let response = environment
                                .CreateWebResourceResponse(
                                    None::<&IStream>,
                                    403,
                                    w!("Blocked"),
                                    w!("Cache-Control: no-store\r\n"),
                                )
                                .ok()?;
                            args.SetResponse(&response).ok()?;
                            Some(())
                        })()
                        .is_some()
                    };
                    if blocked && let Ok(mut p) = policy.try_borrow_mut() {
                        p.blocked = p.blocked.saturating_add(1);
                    }
                    Ok(())
                }));
            // SAFETY: handles are retained per content child. Tokens are recorded
            // after each successful registration so Drop also rolls back partial
            // registration. Shared/service-worker requests are deliberately
            // excluded: their top-level frame owner is not unambiguous.
            unsafe {
                let mut token = 0;
                guard
                    .webview
                    .add_NavigationStarting(&started, &mut token)
                    .map_err(|e| e.to_string())?;
                guard.start = Some(token);
                guard
                    .webview
                    .add_ContentLoading(&loading, &mut token)
                    .map_err(|e| e.to_string())?;
                guard.commit = Some(token);
                guard
                    .webview
                    .add_WebResourceRequested(&requested, &mut token)
                    .map_err(|e| e.to_string())?;
                guard.request = Some(token);
                guard
                    .filters
                    .AddWebResourceRequestedFilterWithRequestSourceKinds(
                        w!("*"),
                        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                        COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
                    )
                    .map_err(|e| e.to_string())?;
                guard.filter_on = true;
            }
            Ok(guard)
        }
    }

    impl Drop for WindowsRegistration {
        fn drop(&mut self) {
            // SAFETY: same UI STA as registration. Each token and filter belongs
            // to this retained WebView2, not the shared environment or a sibling.
            unsafe {
                if let Some(t) = self.request {
                    let _ = self.webview.remove_WebResourceRequested(t);
                }
                if self.filter_on {
                    let _ = self
                        .filters
                        .RemoveWebResourceRequestedFilterWithRequestSourceKinds(
                            w!("*"),
                            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
                        );
                }
                if let Some(t) = self.commit {
                    let _ = self.webview.remove_ContentLoading(t);
                }
                if let Some(t) = self.start {
                    let _ = self.webview.remove_NavigationStarting(t);
                }
            }
        }
    }
}
#[cfg(target_os = "windows")]
pub use win::{WinPolicy, WindowsRegistration};

#[cfg(target_os = "linux")]
#[path = "adblock_gtk.rs"]
mod gtk_filter;
#[cfg(target_os = "linux")]
pub use gtk_filter::{GtkAttachment, GtkBlocker};
