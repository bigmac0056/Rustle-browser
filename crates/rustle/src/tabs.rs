//! Volatile state: stable IDs are independent of position and renderer generation.
use crate::{
    backend::{FileGate, WryView},
    storage::{SessionTab, SitePrefs},
};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

pub const ABOUT: &str = "about:blank";
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewKey {
    pub id: u64,
    pub generation: u64,
}

#[derive(Clone, Copy)]
pub struct Pending {
    pub stamp: u64,
    pub started: Instant,
    pub offload: bool,
}

pub struct Tab {
    pub id: u64,
    pub generation: u64,
    pub navigation: u64,
    pub private: bool,
    pub private_search: Option<rustle_core::SearchEngine>,
    pub history_skip_load: bool,
    pub history_pending: Option<(u64, String)>,
    pub view: Option<WryView>,
    pub blocker_applied: bool,
    pub files: Rc<RefCell<FileGate>>,
    pub state: SessionTab,
    pub icon: Option<String>,
    pub busy: bool,
    pub loading_since: Instant,
    pub inactive_since: Instant,
    pub pending: Option<Pending>,
    pub pending_scroll: Option<u8>,
    pub repaint: bool,
    pub idle_poll: Option<Instant>,
    pub prefs: SitePrefs,
    pub prefs_host: Option<String>,
}
impl Tab {
    pub fn new(id: u64, state: SessionTab) -> Self {
        Self {
            id,
            generation: 0,
            navigation: 0,
            private: false,
            private_search: None,
            history_skip_load: state.url.is_some(),
            history_pending: None,
            view: None,
            blocker_applied: false,
            files: Default::default(),
            state,
            icon: None,
            busy: false,
            loading_since: Instant::now(),
            inactive_since: Instant::now(),
            pending: None,
            pending_scroll: None,
            repaint: true,
            idle_poll: None,
            prefs: SitePrefs::default(),
            prefs_host: None,
        }
    }
    pub fn key(&self) -> ViewKey {
        ViewKey {
            id: self.id,
            generation: self.generation,
        }
    }
    pub fn url(&self) -> &str {
        self.state.url.as_deref().unwrap_or(ABOUT)
    }
    pub fn title(&self) -> &str {
        if self.state.title.is_empty() {
            "Новая вкладка"
        } else {
            &self.state.title
        }
    }
    pub fn busy(&mut self, val: bool) {
        self.busy = val;
        self.loading_since = Instant::now();
    }
    pub fn metadata_due(&self, now: Instant) -> bool {
        self.repaint
            || self.busy
            || self.pending_scroll.is_some()
            || self.history_pending.is_some()
            || self.idle_poll.is_none_or(|at| now >= at)
    }

    pub fn reset_document(&mut self) {
        self.idle_poll = None;
        self.icon = None;
        self.state.title.clear();
        self.state.scroll_x = 0.;
        self.state.scroll_y = 0.;
        self.pending = None;
        self.history_pending = None;
        self.repaint = true;
    }

    pub fn eligible(&self, after: u64) -> bool {
        !self.private
            && after > 0
            && self.view.is_some()
            && !self.busy
            && !self.prefs.keep_loaded
            && !self.url().starts_with("file:")
            && self.inactive_since.elapsed() >= Duration::from_secs(after)
    }
    pub fn release(&mut self) {
        self.idle_poll = None;
        self.view = None;
        self.blocker_applied = false;
        self.pending = None;
        self.files = Default::default();
    }
}

pub fn clip_title(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !matches!(c,'\u{061c}'|'\u{200e}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')).take(240).collect()
}
pub fn safe_scroll(x: f64, y: f64) -> Option<(f64, f64)> {
    [x, y]
        .into_iter()
        .all(|v| v.is_finite() && v.abs() <= 10_000_000.)
        .then_some((x, y))
}

#[cfg(test)]
mod tests {
    #[test]
    fn metadata_backoff_does_not_delay_new_state() {
        use super::*;
        let mut t = Tab::new(1, SessionTab::default());
        let now = Instant::now();
        let next = now + Duration::from_secs(1);
        t.idle_poll = Some(next);
        assert!(t.metadata_due(now));
        t.repaint = false;
        assert!(!t.metadata_due(now));
        assert!(t.metadata_due(next));
        t.pending_scroll = Some(0);
        assert!(t.metadata_due(now));
        t.pending_scroll = None;
        t.busy(true);
        assert!(t.metadata_due(now));
        t.busy(false);
        t.history_pending = Some((1, String::new()));
        assert!(t.metadata_due(now));
        t.reset_document();
        assert!(t.idle_poll.is_none());
    }

    #[test]
    fn bounded_display_fields() {
        use super::*;
        assert_eq!(clip_title("a\t\u{202e}b"), "ab");
        assert_eq!(clip_title(&"界".repeat(500)).chars().count(), 240);
        assert!(safe_scroll(f64::NAN, 0.).is_none());
        assert!(safe_scroll(0., f64::INFINITY).is_none());
        assert!(safe_scroll(-1.5, 3800.).is_some());
    }
}
