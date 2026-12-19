//! Public WebKitGTK 4.1 user-content filters for ordinary Content views.
//! gtk-rs 3.1.0 omits the boxed filter/store from its safe API. Keep the
//! missing ownership and async ABI here; manage the built-in YouTube script independently of subscriptions.
use crate::{adblock_engine::Rules, storage::Config};
use std::{
    cell::RefCell,
    collections::HashSet,
    ffi::{CString, c_void},
    path::Path,
    ptr::{self, NonNull},
    rc::Rc,
    sync::Arc,
};
use webkit2gtk::{
    UserContentManagerExt, WebViewExt, ffi, gio, glib,
    glib::{
        prelude::ObjectType,
        translate::{ToGlibPtr, from_glib_full},
    },
};
use wry::{WebView, WebViewExtUnix};

const MAX_SHARDS: usize = 64;
const MAX_BYTES: usize = 32 * 1024 * 1024;
type Done = Box<dyn FnOnce(u64, Result<(), String>)>;

// Owned reference returned by ...save_finish. Only ever used by the GTK thread.
struct Filter(NonNull<ffi::WebKitUserContentFilter>);
impl Drop for Filter {
    fn drop(&mut self) {
        // SAFETY: transfer-full on success, not cloned, exactly one unref.
        unsafe { ffi::webkit_user_content_filter_unref(self.0.as_ptr()) }
    }
}

struct Active {
    serial: u64,
    rules: Arc<Rules>,
    done: Done,
    completed: Vec<Installed>,
}
struct Installed {
    name: String,
    is_network: bool,
    filter: Filter,
}
struct Publication {
    generation: String,
    filters: Vec<Installed>,
}
struct State {
    store: glib::Object,
    published: Option<Publication>,
    staged: Option<(u64, Publication)>,
    // At most one request in flight. Superseded jobs are discarded before
    // starting another operation, so stable store slots cannot race.
    compiling: bool,
    current: Option<Active>,
    queued: Option<Active>,
}

pub struct GtkBlocker(Rc<RefCell<State>>);

#[derive(Default)]
pub struct GtkAttachment {
    // Remember only our registrations; never remove foreign filters/scripts.
    generation: String,
    slots: Vec<String>,
    youtube: Option<(Vec<&'static str>, webkit2gtk::UserScript)>,
}

impl GtkAttachment {
    pub(crate) fn youtube_registered(&self) -> bool {
        self.youtube.is_some()
    }
}

impl GtkBlocker {
    pub fn new(path: &Path) -> Result<Self, String> {
        if !gtk::is_initialized_main_thread() || !path.is_absolute() {
            return Err("Invalid WebKitGTK filter store context".into());
        }
        crate::storage::check_directory(path, true)
            .map_err(|_| "Unavailable WebKitGTK filter directory")?;
        // The 4.1 API accepts UTF-8, not arbitrary Unix filenames.
        let path = CString::new(path.to_str().ok_or("Invalid filter path encoding")?)
            .map_err(|_| "Invalid filter path")?;
        // SAFETY: validated, real app-owned absolute directory; path lives through
        // the call. WebKit returns a full GObject reference owned by this wrapper.
        let store = unsafe { ffi::webkit_user_content_filter_store_new(path.as_ptr()) };
        let store = NonNull::new(store).ok_or("WebKitGTK filter store unavailable")?;
        let store: glib::Object = unsafe { from_glib_full(store.as_ptr().cast()) };
        Ok(Self(Rc::new(RefCell::new(State {
            store,
            published: None,
            staged: None,
            compiling: false,
            current: None,
            queued: None,
        }))))
    }

    pub fn stage(
        &self,
        serial: u64,
        rules: Arc<Rules>,
        done: impl FnOnce(u64, Result<(), String>) + 'static,
    ) -> Result<(), String> {
        let count = rules.network.len() + rules.cosmetic.len();
        if !(1..=MAX_SHARDS).contains(&count) {
            return Err("Invalid number of WebKitGTK filter shards".into());
        }
        let mut ids = HashSet::new();
        for shard in rules.network.iter().chain(&rules.cosmetic) {
            if shard.json.is_empty() || shard.json.len() > MAX_BYTES || !ids.insert(&shard.id) {
                return Err("Invalid WebKitGTK filter shard".into());
            }
        }
        self.0.borrow_mut().queued = Some(Active {
            serial,
            rules,
            done: Box::new(done),
            completed: Vec::with_capacity(count),
        });
        advance(&self.0);
        Ok(())
    }

    // The coordinator may reject an already compiled generation (e.g. the
    // exact-host allowance changed while the GTK operation was outstanding).
    // Do not replace the published last-good just because compilation finished.
    pub fn publish(&self, serial: u64) -> bool {
        let mut s = self.0.borrow_mut();
        if s.staged.as_ref().is_none_or(|(stamp, _)| *stamp != serial) {
            return false;
        }
        s.published = s.staged.take().map(|(_, p)| p);
        true
    }

    pub fn apply(
        &self,
        view: &WebView,
        attachment: &mut GtkAttachment,
        wanted: Option<&Rules>,
        flags: &Config,
        excluded: &HashSet<String>,
    ) -> Result<bool, String> {
        let manager = view
            .webview()
            .user_content_manager()
            .ok_or("No content manager for WebKitGTK filters")?;
        // Only ordinary content views reach this point. Do not remove Wry scripts.
        let hosts = crate::blocker::youtube_hosts(flags.adblock_youtube, excluded);
        if attachment
            .youtube
            .as_ref()
            .map_or(&[][..], |(h, _)| h.as_slice())
            != hosts.as_slice()
        {
            if let Some((_, old)) = attachment.youtube.take() {
                manager.remove_script(&old);
            }
            if !hosts.is_empty() {
                let patterns: Vec<_> = hosts
                    .iter()
                    .map(|host| format!("https://{host}/*"))
                    .collect();
                let patterns: Vec<_> = patterns.iter().map(String::as_str).collect();
                let source = format!(
                    "{}({});",
                    include_str!("../assets/youtube.js"),
                    serde_json::json!(hosts)
                );
                let script = webkit2gtk::UserScript::new(
                    &source,
                    webkit2gtk::UserContentInjectedFrames::TopFrame,
                    webkit2gtk::UserScriptInjectionTime::Start,
                    &patterns,
                    &[],
                );
                manager.add_script(&script);
                attachment.youtube = Some((hosts, script));
            }
        }
        let state = self.0.borrow();
        let published = state
            .published
            .as_ref()
            .filter(|p| wanted.is_some_and(|r| r.generation == p.generation));
        let generation = published.map_or("", |p| p.generation.as_str());
        let wanted: Vec<_> = published
            .into_iter()
            .flat_map(|p| &p.filters)
            .filter(|s| {
                if s.is_network {
                    flags.adblock_network
                } else {
                    flags.adblock_cosmetic
                }
            })
            .collect();
        // Stable disk slots can hold different contents after an allowlist or
        // generation change. Replace the registration even when its ID matches.
        let fresh = attachment.generation != generation;
        for id in &attachment.slots {
            if fresh || !wanted.iter().any(|s| &s.name == id) {
                manager.remove_filter_by_id(id);
            }
        }
        for item in &wanted {
            if fresh || !attachment.slots.contains(&item.name) {
                // SAFETY: both references are live on the GTK thread. WebKit
                // retains the filter while this view's own manager uses it.
                unsafe {
                    ffi::webkit_user_content_manager_add_filter(
                        manager.as_ptr(),
                        item.filter.0.as_ptr(),
                    )
                };
            }
        }
        attachment.generation = generation.to_owned();
        attachment.slots = wanted.iter().map(|s| s.name.clone()).collect();
        Ok(published.is_some())
    }
}

// Let GBytes retain the immutable worker output, instead of copying potentially
// multi-megabyte JSON on the GTK/UI thread for every compiled shard.
struct ShardBytes {
    rules: Arc<Rules>,
    index: usize,
}
impl AsRef<[u8]> for ShardBytes {
    fn as_ref(&self) -> &[u8] {
        let i = self.index;
        if i < self.rules.network.len() {
            self.rules.network[i].json.as_bytes()
        } else {
            self.rules.cosmetic[i - self.rules.network.len()]
                .json
                .as_bytes()
        }
    }
}

struct Flight {
    // Pin args until callback even though GIO normally copies/refs them.
    state: Rc<RefCell<State>>,
    slot: CString,
    source: glib::Bytes,
    network: bool,
}
fn advance(state: &Rc<RefCell<State>>) {
    let mut s = state.borrow_mut();
    if s.compiling {
        return;
    }
    if let Some(queued) = s.queued.take() {
        s.current = Some(queued);
    }
    let Some(job) = s.current.as_ref() else {
        return;
    };
    let i = job.completed.len();
    let network = i < job.rules.network.len();
    if i == job.rules.network.len() + job.rules.cosmetic.len() {
        let job = s.current.take().expect("completed current filter job");
        s.staged = Some((
            job.serial,
            Publication {
                generation: job.rules.generation.clone(),
                filters: job.completed,
            },
        ));
        drop(s);
        (job.done)(job.serial, Ok(()));
        return;
    }
    // At most MAX_SHARDS files even after many exact-host or list changes.
    // The GTK store's internal format may change across WebKit releases; save
    // from bounded validated JSON instead of trusting any on-disk blob.
    let flight = Box::new(Flight {
        state: state.clone(),
        slot: CString::new(format!("rustle-v1-{i}")).expect("ascii slot"),
        source: glib::Bytes::from_owned(ShardBytes {
            rules: job.rules.clone(),
            index: i,
        }),
        network,
    });
    let store = s.store.as_ptr().cast();
    s.compiling = true;
    drop(s);
    let id = flight.slot.as_ptr();
    let bytes = flight.source.to_glib_none().0;
    let flight = Box::into_raw(flight);
    // SAFETY: the boxed objects live until GIO's exactly-once callback. GTK's
    // thread-default context dispatches the callback on this thread. No Rust
    // borrow of state is held across the call.
    unsafe {
        ffi::webkit_user_content_filter_store_save(
            store,
            id,
            bytes,
            ptr::null_mut(),
            Some(saved),
            flight.cast(),
        )
    };
}

unsafe extern "C" fn saved(
    store: *mut glib::gobject_ffi::GObject,
    result: *mut gio::ffi::GAsyncResult,
    data: *mut c_void,
) {
    // SAFETY: GIO passes the store/result from the request above and exactly
    // the full box transferred as user_data. save_finish is called once.
    let flight = unsafe { Box::from_raw(data.cast::<Flight>()) };
    let mut error = ptr::null_mut();
    let filter = NonNull::new(unsafe {
        ffi::webkit_user_content_filter_store_save_finish(store.cast(), result, &mut error)
    })
    .map(Filter);
    let failed = !error.is_null();
    if failed {
        // Native errors can contain paths or subscription text; never log them.
        let _: glib::Error = unsafe { from_glib_full(error) };
    }
    let mut s = flight.state.borrow_mut();
    s.compiling = false;
    if s.queued.is_some() {
        s.current = None;
    } else if let Some(filter) = filter.filter(|_| !failed) {
        if let Some(job) = s.current.as_mut() {
            job.completed.push(Installed {
                name: flight.slot.to_string_lossy().into_owned(),
                is_network: flight.network,
                filter,
            });
        }
    } else if let Some(job) = s.current.take() {
        drop(s);
        (job.done)(job.serial, Err("WebKitGTK rejected a filter shard".into()));
        advance(&flight.state);
        return;
    }
    drop(s);
    advance(&flight.state);
}
