//! Per-window soft limits. A document veto always wins over a memory target.
use crate::{
    AppResult, storage,
    tabs::{Tab, ViewKey},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};

const FILE: &str = "memory.json";
const MIB: u64 = 1024 * 1024;

#[derive(Default, Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Eco,
    #[default]
    Balanced,
    Fast,
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    mode: Mode,
    limit: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Balanced,
            limit: 2048,
        }
    }
}
impl Settings {
    fn valid(self) -> bool {
        matches!(
            self.limit,
            0 | 512 | 1024 | 2048 | 3072 | 4096 | 6144 | 8192
        )
    }
    fn cap(self) -> usize {
        match self.mode {
            Mode::Eco => 3,
            Mode::Balanced => 4,
            Mode::Fast => 5,
        }
    }
}

#[derive(Default)]
pub(crate) struct Budget {
    pressure: u32,
    sampled: Option<Instant>,
    background: usize,
    over: bool,
    pub settings: Settings,
    manual: Vec<(ViewKey, Instant)>,
}
impl Budget {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let settings = storage::check_file(&path)
            .ok()
            .and_then(|_| std::fs::metadata(&path).ok())
            .filter(|m| m.len() <= 1024)
            .and_then(|_| std::fs::read(path).ok())
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .filter(|s| s.valid())
            .unwrap_or_default();
        Self {
            settings,
            ..Self::default()
        }
    }
    pub fn save(&mut self, dir: &Path, s: Settings) -> AppResult<()> {
        if !s.valid() {
            return Err("Invalid memory budget".into());
        }
        storage::save_private(dir, FILE, &serde_json::to_vec(&s)?)?;
        self.settings = s;
        self.sampled = None;
        Ok(())
    }
    pub fn update(&mut self, tabs: &[Tab], active: u64) {
        self.background = tabs
            .iter()
            .filter(|t| {
                t.id != active
                    && !t.private
                    && t.view.is_some()
                    && crate::backend::is_network(t.url())
            })
            .count();
        if self
            .sampled
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
        {
            self.pressure = pressure_level();
            self.over = self.background > 0
                && self.settings.limit != 0
                && sample(tabs).0 > self.settings.limit * MIB;
            self.sampled = Some(Instant::now());
            self.manual
                .retain(|(_, time)| time.elapsed() < Duration::from_secs(10));
        }
    }
    pub fn request(&mut self, keys: Vec<ViewKey>) {
        let now = Instant::now();
        self.manual = keys.into_iter().map(|k| (k, now)).collect();
    }
    pub fn done(&mut self, key: ViewKey) {
        self.manual.retain(|(k, _)| *k != key);
    }
    pub fn manual(&self, key: ViewKey) -> bool {
        self.manual
            .iter()
            .any(|(k, t)| *k == key && t.elapsed() < Duration::from_secs(10))
    }
    pub fn delay(&self, configured: u64, other_space: bool) -> u64 {
        let normal = if configured == 300 {
            match self.settings.mode {
                Mode::Eco => 30,
                Mode::Balanced => 60,
                Mode::Fast => 180,
            }
        } else {
            configured
        };
        let limit = match self.pressure {
            4 => 2,
            2 => 5,
            _ if self.over => 3,
            _ if self.background >= self.settings.cap() => match self.settings.mode {
                Mode::Eco => 3,
                Mode::Balanced => 6,
                Mode::Fast => 10,
            },
            _ if other_space => 15,
            _ => normal,
        };
        normal.min(limit)
    }
}

// WebKit can share a process across views. Count its full footprint once.
pub fn sample(tabs: &[Tab]) -> (u64, HashMap<u64, u64>) {
    let mut processes = HashMap::new();
    let mut rows = HashMap::new();
    let root = std::process::id() as i32;
    processes.insert(root, footprint(root).unwrap_or_default());
    for tab in tabs.iter().filter(|t| !t.private) {
        if let Some(view) = &tab.view
            && let Some(pid) = renderer(&view.web)
        {
            let bytes = *processes
                .entry(pid)
                .or_insert_with(|| footprint(pid).unwrap_or_default());
            if bytes == 0 {
                continue;
            }
            rows.insert(tab.id, bytes);
        }
    }
    (processes.values().sum(), rows)
}

#[allow(unsafe_code)]
fn renderer(view: &wry::WebView) -> Option<i32> {
    use objc2::{msg_send, runtime::NSObjectProtocol, sel};
    use wry::WebViewExtMacOS;
    let web = view.webview();
    if !web.respondsToSelector(sel!(_webProcessIdentifier)) {
        return None;
    }
    // Optional WebKit SPI: a no-argument pid_t getter on the UI thread.
    let pid: i32 = unsafe { msg_send![&*web, _webProcessIdentifier] };
    (pid > 1).then_some(pid)
}

#[allow(unsafe_code)]
fn footprint(pid: i32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
    // SAFETY: the selected flavor writes one rusage_info_v2 on success.
    unsafe {
        if libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) != 0 {
            return None;
        }
        Some(info.assume_init().ri_phys_footprint)
    }
}
#[allow(unsafe_code)]
fn pressure_level() -> u32 {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            size: *mut usize,
            new: *mut c_void,
            len: usize,
        ) -> c_int;
    }
    let mut value = 0u32;
    let mut size = size_of::<u32>();
    // SAFETY: read-only Darwin sysctl into a sized local integer. No writes
    // to system settings. Unknown levels and unavailable keys use normal policy.
    let result = unsafe {
        sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result == 0 && size == size_of::<u32>() {
        value
    } else {
        0
    }
}

#[test]
fn budget_respects_disabled_and_shorter_timers() {
    let mut b = Budget::default();
    assert_eq!(b.delay(300, false), 60);
    assert_eq!(b.delay(300, true), 15);
    b.background = 3;
    assert_eq!(b.delay(60, false), 60);
    b.background = 4;
    assert_eq!(b.delay(60, false), 6);
    b.pressure = 2;
    assert_eq!(b.delay(60, false), 5);
    b.pressure = 4;
    assert_eq!(b.delay(300, true), 2);
    assert_eq!(b.delay(0, false), 0);
    assert_eq!(b.delay(1, false), 1);
}

#[test]
fn modes_and_manual_requests_are_bounded() {
    let mut budget = Budget::default();
    for (mode, cap, seconds) in [
        (Mode::Eco, 3, 3),
        (Mode::Balanced, 4, 6),
        (Mode::Fast, 5, 10),
    ] {
        budget.settings.mode = mode;
        budget.background = cap;
        assert_eq!(budget.delay(300, false), seconds);
        budget.background = cap - 1;
        assert!(budget.delay(300, false) > seconds);
    }
    budget.over = true;
    assert_eq!(budget.delay(300, false), 3);
    assert_eq!(budget.delay(0, false), 0);
    let key = ViewKey {
        id: 2,
        generation: 1,
    };
    budget.request(vec![key]);
    assert!(budget.manual(key));
    assert!(!budget.manual(ViewKey {
        id: 2,
        generation: 2
    }));
    budget.done(key);
    assert!(!budget.manual(key));
}

#[test]
fn memory_preferences_are_validated() {
    assert!(
        serde_json::from_str::<Settings>(r#"{"mode":"eco","limit":512}"#)
            .unwrap()
            .valid()
    );
    assert!(
        !Settings {
            limit: 1,
            ..Default::default()
        }
        .valid()
    );
    assert!(serde_json::from_str::<Settings>(r#"{"mode":"bad","limit":512}"#).is_err());
    assert!(serde_json::from_str::<Settings>(r#"{"mode":"eco","limit":512,"pid":2}"#).is_err());
    assert!(footprint(std::process::id() as i32).is_some_and(|n| n > 0));
}
