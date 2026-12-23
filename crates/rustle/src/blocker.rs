//! GUI-side coordinator. Parsing/filtering/candidate matching never run on the event loop.
use crate::WindowProxy;
#[cfg(target_os = "windows")]
use crate::adblock_native::{WinPolicy, WindowsRegistration};
use crate::{
    Message,
    adblock_engine::{self, Rules, Source, Worker, WorkerEvent},
    backend::WryView,
    storage::Config,
};
#[cfg(target_os = "macos")]
use crate::{adblock_engine::Candidate, adblock_native::NativeBlocker, tabs::ViewKey};
#[cfg(target_os = "macos")]
use std::sync::mpsc::{SyncSender, sync_channel};
#[cfg(target_os = "windows")]
use std::{cell::RefCell, rc::Rc};
use std::{collections::HashSet, path::Path, sync::Arc};

pub const YOUTUBE_HOSTS: &[&str] = &[
    "www.youtube.com",
    "youtube.com",
    "m.youtube.com",
    "music.youtube.com",
];

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
pub fn youtube_hosts(enabled: bool, excluded: &HashSet<String>) -> Vec<&'static str> {
    YOUTUBE_HOSTS
        .iter()
        .copied()
        .filter(|host| enabled && !excluded.contains(*host))
        .collect()
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn youtube_registration_respects_exclusions() {
    let excluded = HashSet::from(["www.youtube.com".to_string()]);
    assert!(youtube_hosts(false, &excluded).is_empty());
    let hosts = youtube_hosts(true, &excluded);
    assert!(!hosts.contains(&"www.youtube.com"));
    assert!(hosts.contains(&"m.youtube.com"));
    assert!(youtube_hosts(true, &YOUTUBE_HOSTS.iter().map(|h| h.to_string()).collect()).is_empty());
}

pub struct Blocker {
    worker: Option<Worker>,
    allow: HashSet<String>,
    current: Option<Arc<Rules>>,
    pending: Option<(u64, Arc<Rules>)>,
    seq: u64,
    #[cfg(target_os = "macos")]
    applied_revision: u64,
    failed: bool,

    #[cfg(target_os = "macos")]
    native: Option<NativeBlocker>,
    #[cfg(target_os = "linux")]
    gtk: Option<crate::adblock_native::GtkBlocker>,
    #[cfg(target_os = "windows")]
    win: Rc<RefCell<WinPolicy>>,
    #[cfg(target_os = "macos")]
    sample_tx: Option<SyncSender<Sample>>,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstimateToken {
    pub window: u64,
    pub key: ViewKey,
    pub revision: u64,
    pub serial: u64,
    pub url: String,
}
#[cfg(target_os = "macos")]
struct Sample {
    token: EstimateToken,
    candidates: Vec<Candidate>,
    rules: Arc<Rules>,
}
impl Blocker {
    pub fn new(
        profile: &Path,
        allow: HashSet<String>,
        source: Option<Source>,
        proxy: WindowProxy,
    ) -> Self {
        let path = profile.join("adblock");
        #[cfg(target_os = "macos")]
        let testing = source.is_none();
        #[cfg(target_os = "macos")]
        let native = if testing {
            None
        } else {
            match NativeBlocker::new(&path.join("wk")) {
                Ok(n) => {
                    n.set_allow(&ordered(&allow));
                    Some(n)
                }
                Err(e) => {
                    eprintln!("Rustle adblock: {e}");
                    None
                }
            }
        };
        #[cfg(target_os = "linux")]
        let gtk = source.as_ref().and_then(|_| {
            match crate::adblock_native::GtkBlocker::new(&path.join("webkitgtk")) {
                Ok(n) => Some(n),
                Err(e) => {
                    eprintln!("Rustle adblock: {e}");
                    None
                }
            }
        });
        let worker = source.map(|source| {
            let p = proxy.clone();
            adblock_engine::start(path.join("engine"), allow.clone(), source, move |event| {
                let _ = p.send_event(Message::BlockerWorker(event));
            })
        });
        #[cfg(target_os = "macos")]
        let sample_tx = if testing {
            None
        } else {
            let (tx, rx) = sync_channel::<Sample>(2);
            std::thread::spawn(move || {
                while let Ok(s) = rx.recv() {
                    let n = s.rules.estimate(&s.token.url, &s.candidates);
                    let _ = proxy
                        .for_window(s.token.window)
                        .send_event(Message::BlockerEstimate(s.token, n));
                }
            });
            Some(tx)
        };
        Self {
            worker,
            allow,
            current: None,
            pending: None,
            seq: 0,
            #[cfg(target_os = "macos")]
            applied_revision: 0,
            failed: false,
            #[cfg(target_os = "macos")]
            native,
            #[cfg(target_os = "linux")]
            gtk,
            #[cfg(target_os = "windows")]
            win: Default::default(),
            #[cfg(target_os = "macos")]
            sample_tx,
        }
    }
    pub fn refresh(&mut self) {
        if let Some(w) = &self.worker {
            w.refresh();
        }
    }
    pub fn excluded(&self, host: &str) -> bool {
        self.allow.contains(host)
    }
    pub fn set_allow(&mut self, allow: HashSet<String>) {
        self.allow = allow;

        self.failed = false;
        self.pending = None;
        #[cfg(target_os = "macos")]
        if let Some(n) = &self.native {
            n.set_allow(&ordered(&self.allow));
        }
        #[cfg(target_os = "windows")]
        {
            self.win.borrow_mut().allow = ordered(&self.allow);
        }
        if let Some(w) = &self.worker {
            w.set_allowlist(self.allow.clone());
        }
    }
    pub fn usable(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|r| r.allowlist() == &self.allow)
    }
    pub fn phase(&self) -> &'static str {
        if self.worker.is_none() {
            "off"
        } else if self.usable() {
            if self.failed { "cached" } else { "ready" }
        } else if self.failed {
            "failed"
        } else {
            "pending"
        }
    }
    pub fn worker(&mut self, event: &WorkerEvent, proxy: &WindowProxy) -> bool {
        match event {
            WorkerEvent::Failed(err) => {
                eprintln!("Rustle adblock: {err}");
                self.failed = true;
                true
            }
            WorkerEvent::Ready(r) if r.allowlist() == &self.allow => {
                if self
                    .current
                    .as_ref()
                    .is_some_and(|old| old.generation == r.generation)
                    && self.usable()
                {
                    self.failed = false;
                    return true;
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|(_, old)| old.generation == r.generation)
                {
                    return false;
                }
                self.failed = false;
                self.seq = self.seq.wrapping_add(1);
                self.pending = Some((self.seq, r.clone()));
                #[cfg(target_os = "macos")]
                {
                    let p = proxy.clone();
                    let Some(n) = &self.native else {
                        return self
                            .native_result(self.seq, &Err("Нативное хранилище недоступно".into()));
                    };
                    if let Err(e) =
                        n.stage(self.seq, r.clone(), ordered(&self.allow), move |seq, r| {
                            if let Ok(stats) = &r {
                                eprintln!(
                                    "Rustle adblock: WK rules compiled={} cache={}",
                                    stats.compiled, stats.loaded_from_cache
                                );
                            }
                            let _ = p.send_event(Message::BlockerNative(seq, r.map(|_| ())));
                        })
                    {
                        return self.native_result(self.seq, &Err(e));
                    }
                }
                #[cfg(target_os = "linux")]
                {
                    let p = proxy.clone();
                    let Some(n) = &self.gtk else {
                        return self.native_result(
                            self.seq,
                            &Err("Хранилище фильтров WebKitGTK недоступно".into()),
                        );
                    };
                    if let Err(e) = n.stage(self.seq, r.clone(), move |seq, result| {
                        let _ = p.send_event(Message::BlockerNative(seq, result));
                    }) {
                        return self.native_result(self.seq, &Err(e));
                    }
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                {
                    let _ = proxy;
                    self.native_result(self.seq, &Ok(()));
                }
                true
            }
            _ => false,
        }
    }
    pub fn native_result(&mut self, seq: u64, result: &Result<(), String>) -> bool {
        let Some((stamp, rule)) = &self.pending else {
            return false;
        };
        if *stamp != seq || rule.allowlist() != &self.allow {
            return false;
        }
        let (_, rule) = self.pending.take().expect("matching pending rules");

        match result {
            Ok(()) => {
                #[cfg(target_os = "linux")]
                if self.gtk.as_ref().is_none_or(|n| !n.publish(seq)) {
                    self.failed = true;
                    return true;
                }
                #[cfg(target_os = "macos")]
                let rule = Arc::new(rule.compiled_snapshot());
                self.current = Some(rule);
                #[cfg(target_os = "macos")]
                {
                    self.applied_revision = seq;
                }
                // A fetch error may have arrived during this native compilation:
                // the usable generation is still last-good, not a successful refresh.
            }
            Err(e) => {
                self.failed = true;
                eprintln!("Rustle adblock native: {e}");
            }
        }
        true
    }
    pub fn apply(&self, view: &mut WryView, flags: &Config) -> Result<bool, String> {
        let ready = self.usable();
        #[cfg(target_os = "macos")]
        if let Some(n) = &self.native {
            n.apply(&view.web, &mut view.blocker, ready, flags)?;
        }
        #[cfg(target_os = "linux")]
        if let Some(n) = &self.gtk {
            // usable() and attached generation must both match: a worker event can
            // arrive before Tao consumes the native completion for another generation.
            n.apply(
                &view.web,
                &mut view.blocker,
                self.current.as_deref().filter(|_| ready),
                flags,
                &self.allow,
            )
        } else {
            Ok(false)
        }
        #[cfg(target_os = "windows")]
        if self.worker.is_some() {
            {
                let mut w = self.win.borrow_mut();
                w.allow = ordered(&self.allow);
                w.rules = ready.then(|| self.current.as_ref().expect("ready rule").clone());
                w.network = ready && flags.adblock_network;
            }
            if view.blocker.is_none() {
                view.blocker = Some(WindowsRegistration::new(&view.web, self.win.clone())?);
            }
        }
        #[cfg(not(target_os = "linux"))]
        Ok(ready)
    }
    #[cfg(target_os = "macos")]
    pub fn revision(&self) -> u64 {
        self.applied_revision
    }
    #[cfg(target_os = "macos")]
    pub fn estimate(&self, token: EstimateToken, candidates: Vec<Candidate>) -> bool {
        if !self.usable() || self.applied_revision != token.revision {
            return false;
        }
        if let (Some(tx), Some(r)) = (&self.sample_tx, &self.current) {
            return tx
                .try_send(Sample {
                    token,
                    candidates,
                    rules: r.clone(),
                })
                .is_ok();
        }
        false
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn ordered(hosts: &HashSet<String>) -> Vec<String> {
    let mut v = hosts.iter().cloned().collect::<Vec<_>>();
    v.sort_unstable();
    v
}

#[cfg(target_os = "macos")]
pub const CANDIDATE_SCRIPT: &str = r#"(() => {
    if (document.readyState !== 'complete') return null;
    const tree = document.createTreeWalker(document, NodeFilter.SHOW_ELEMENT);
    const all = [];
    for (let i=0, e; i<1500 && all.length<64 && (e=tree.nextNode()); i++) {
        const kind = e.localName;
        const type = kind==='script'?'script':kind==='img'?'image':
            kind==='iframe'?'subdocument':kind==='link'&&e.rel==='stylesheet'?'stylesheet':'';
        if (!type) continue;
        const url = (kind==='link'?e.href:e.src)||'';
        if (typeof url==='string' && url.length<=1024 && /^https?:\/\//i.test(url)) all.push([url,type]);
    }
    return all;
})()"#;
