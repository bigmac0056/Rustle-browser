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

#[path = "groups.rs"]
pub(crate) mod groups;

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

#[derive(Default, Copy, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Media {
    pub playing: bool,
    pub audible: bool,
    pub muted: bool,
    pub video: bool,
    pub pip: bool,
}
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct PipWatch {
    pub started: Option<Instant>,
    pub pending: Option<Instant>,
    pub visible: bool,
}
pub struct Tab {
    #[cfg(target_os = "macos")]
    pub pip_watch: PipWatch,
    pub manager: Option<&'static str>,
    pub media: Media,
    pub media_check: Instant,
    pub id: u64,
    pub generation: u64,
    pub space: u64,
    pub navigation: u64,
    pub private: bool,
    pub private_search: Option<rustle_core::SearchEngine>,
    pub history_skip_load: bool,
    pub history_pending: Option<(u64, String)>,
    pub view: Option<WryView>,
    pub sponsor_id: Option<String>,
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
            manager: None,
            #[cfg(target_os = "macos")]
            pip_watch: Default::default(),
            media: Media::default(),
            media_check: Instant::now(),
            generation: 0,
            space: crate::storage::DEFAULT_SPACE,
            navigation: 0,
            private: false,
            private_search: None,
            history_skip_load: state.url.is_some(),
            history_pending: None,
            view: None,
            sponsor_id: None,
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
    pub fn can_pin(&self) -> bool {
        !self.private && crate::backend::is_network(self.url())
    }
    pub fn title(&self) -> &str {
        if let Some(kind) = self.manager {
            return if kind == "history" {
                "История"
            } else {
                "Закладки"
            };
        }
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
        #[cfg(target_os = "macos")]
        {
            self.pip_watch = Default::default();
        }
        self.media = Media::default();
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
            && !self.media.playing
            && !self.media.pip
            && !self.prefs.keep_loaded
            && !self.url().starts_with("file:")
            && self.inactive_since.elapsed() >= Duration::from_secs(after)
    }
    pub fn accepts_offload(&self, started: Instant, reply: &str, valid_capture: bool) -> bool {
        // A select/hide cycle can keep the same renderer generation.
        if self.inactive_since > started {
            return false;
        }
        if self.url() == ABOUT {
            self.navigation == 0 && reply == "true"
        } else {
            valid_capture
        }
    }

    pub fn release(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.pip_watch = Default::default();
        }
        self.media = Media::default();
        self.idle_poll = None;
        self.view = None;
        self.blocker_applied = false;
        self.pending = None;
        self.files = Default::default();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum MovePosition {
    Before,
    After,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum MoveAction {
    MoveTab,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MoveWire {
    v: u8,
    action: MoveAction,
    id: String,
    target_id: String,
    position: MovePosition,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TabMove {
    id: u64,
    target: u64,
    position: MovePosition,
}

pub(crate) fn canonical_tab_id(s: &str) -> Option<u64> {
    let first = *s.as_bytes().first()?;
    (first != b'0' && s.len() <= 20 && s.bytes().all(|c| c.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum SelectAction {
    SelectTab,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum SelectSource {
    Palette,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PaletteSelectWire {
    v: u8,
    action: SelectAction,
    id: String,
    source: SelectSource,
}

pub(crate) fn palette_selection(body: &str, tabs: &[Tab], active_private: bool) -> Option<u64> {
    let PaletteSelectWire {
        v: 1,
        action: SelectAction::SelectTab,
        id,
        source: SelectSource::Palette,
    } = serde_json::from_str(body).ok()?
    else {
        return None;
    };
    let id = canonical_tab_id(&id)?;
    tabs.iter()
        .any(|tab| tab.id == id && tab.private == active_private)
        .then_some(id)
}

impl TabMove {
    pub(crate) fn parse(body: &str) -> Option<Self> {
        // Parse from the original JSON so duplicate fields are rejected too.
        let MoveWire {
            v,
            action: MoveAction::MoveTab,
            id,
            target_id,
            position,
        } = serde_json::from_str(body).ok()?;
        let (id, target) = (canonical_tab_id(&id)?, canonical_tab_id(&target_id)?);
        (v == 1 && id != target).then_some(Self {
            id,
            target,
            position,
        })
    }

    pub(crate) fn plan(self, tabs: &[Tab]) -> Option<TabMovePlan> {
        let from = tabs.iter().position(|t| t.id == self.id)?;
        let anchor = tabs.iter().position(|t| t.id == self.target)?;
        let lane = (
            tabs[from].space,
            tabs[from].private,
            tabs[from].state.pinned,
            tabs[from].state.group_id,
        );
        let private = lane.1;
        // Reject crossing even a single intervening tab in a different
        // region. A drag cannot move an item through a privacy/pin boundary.
        if tabs[from.min(anchor)..=from.max(anchor)]
            .iter()
            .any(|t| (t.space, t.private, t.state.pinned, t.state.group_id) != lane)
        {
            return None;
        }
        let to =
            anchor - usize::from(from < anchor) + usize::from(self.position == MovePosition::After);
        (from != to).then_some(TabMovePlan { from, to, private })
    }
}

/// A reversible permutation over whole Tabs; no native view is recreated.
pub(crate) struct TabMovePlan {
    from: usize,
    to: usize,
    pub(crate) private: bool,
}

impl TabMovePlan {
    pub(crate) fn source_index(&self) -> usize {
        self.from
    }
    pub(crate) fn apply(&self, tabs: &mut [Tab]) {
        rotate_tab(tabs, self.from, self.to);
    }
    pub(crate) fn undo(&self, tabs: &mut [Tab]) {
        rotate_tab(tabs, self.to, self.from);
    }
}

fn rotate_tab(tabs: &mut [Tab], from: usize, to: usize) {
    if from < to {
        tabs[from..=to].rotate_left(1);
    } else {
        tabs[to..=from].rotate_right(1);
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
    fn pins_require_an_ordinary_network_tab() {
        use super::*;
        let mut t = Tab::new(1, SessionTab::default());
        assert!(!t.can_pin());
        t.state.url = Some("file:///tmp/page.html".into());
        assert!(!t.can_pin());
        t.state.url = Some("https://example.org/".into());
        assert!(t.can_pin());
        t.private = true;
        assert!(!t.can_pin());
    }

    fn requested(id: u64, target: u64, position: &str) -> super::TabMove {
        super::TabMove::parse(
            &serde_json::json!({"v":1,"action":"moveTab","id":id.to_string(),
                "targetId":target.to_string(),"position":position})
            .to_string(),
        )
        .expect("valid wire for test")
    }

    fn tab(id: u64, private: bool, pinned: bool) -> super::Tab {
        let mut t = super::Tab::new(
            id,
            super::SessionTab {
                pinned,
                ..Default::default()
            },
        );
        t.private = private;
        t.generation = id + 10;
        t
    }

    fn order(tabs: &[super::Tab]) -> Vec<u64> {
        tabs.iter().map(|tab| tab.id).collect()
    }

    #[test]
    fn palette_select_accepts_only_live_canonical_ids_in_the_current_privacy_mode() {
        use super::palette_selection;
        use serde_json::{Value, json};

        let mut rows = vec![tab(2, false, false), tab(3, true, false)];
        let packet = |id: Value| json!({"v":1,"action":"selectTab","id":id,"source":"palette"});
        let normal = packet(json!("2"));
        let private = packet(json!("3"));
        assert_eq!(
            palette_selection(&normal.to_string(), &rows, false),
            Some(2)
        );
        assert_eq!(palette_selection(&normal.to_string(), &rows, true), None);
        assert_eq!(palette_selection(&private.to_string(), &rows, false), None);
        assert_eq!(
            palette_selection(&private.to_string(), &rows, true),
            Some(3)
        );

        for id in [
            json!(2),
            json!(""),
            json!("0"),
            json!("02"),
            json!("+2"),
            json!("٢"),
            json!("18446744073709551616"),
            json!("999"),
            Value::Null,
        ] {
            assert_eq!(
                palette_selection(&packet(id).to_string(), &rows, false),
                None
            );
        }
        for (key, value) in [
            ("source", json!("test")),
            ("source", Value::Null),
            ("source", json!(1)),
            ("query", json!("secret text")),
            ("v", json!(2)),
            ("action", json!("closeTab")),
        ] {
            let mut bad = normal.clone();
            bad[key] = value;
            assert_eq!(palette_selection(&bad.to_string(), &rows, false), None);
        }
        for malformed in [
            r#"{"v":1,"action":"selectTab","id":"2"}"#,
            r#"{"v":1,"action":"selectTab","id":"3","id":"2","source":"palette"}"#,
            r#"{"v":1,"action":"selectTab","id":"2","source":"test","source":"palette"}"#,
        ] {
            assert_eq!(palette_selection(malformed, &rows, false), None);
        }
        rows.remove(0);
        assert_eq!(palette_selection(&normal.to_string(), &rows, false), None);
    }

    #[test]
    fn move_wire_accepts_only_canonical_nonzero_string_ids_and_exact_fields() {
        use super::TabMove;
        use serde_json::json;

        let packet = json!({"v":1,"action":"moveTab","id":"18446744073709551615",
            "targetId":"12","position":"before"});
        let command = TabMove::parse(&packet.to_string()).expect("u64::MAX must fit");
        assert_eq!(command.id, u64::MAX);
        assert_eq!(command.target, 12);

        for bad in [
            json!(""),
            json!("0"),
            json!("01"),
            json!("+2"),
            json!("-2"),
            json!(" 2"),
            json!("2 "),
            json!("٢"),
            json!("18446744073709551616"),
            json!("000000000000000000001"),
            json!(2),
            serde_json::Value::Null,
        ] {
            for field in ["id", "targetId"] {
                let mut malformed = packet.clone();
                malformed[field] = bad.clone();
                assert!(
                    TabMove::parse(&malformed.to_string()).is_none(),
                    "{malformed}"
                );
            }
        }

        for (field, bad) in [
            ("id", json!("12")),
            ("v", json!(2)),
            ("action", json!("selectTab")),
            ("position", json!("first")),
            ("position", json!(false)),
            ("index", json!(2)),
        ] {
            let mut malformed = packet.clone();
            malformed[field] = bad;
            assert!(
                TabMove::parse(&malformed.to_string()).is_none(),
                "{malformed}"
            );
        }
        let mut missing = packet;
        missing.as_object_mut().unwrap().remove("targetId");
        assert!(TabMove::parse(&missing.to_string()).is_none());
        assert!(
            TabMove::parse(
                r#"{"v":1,"action":"moveTab","id":"2","id":"3","targetId":"1","position":"before"}"#,
            )
            .is_none()
        );
    }

    #[test]
    fn move_order_is_relative_to_the_anchor_in_both_directions_and_reversible() {
        use std::rc::Rc;

        let mut tabs = [
            tab(1, false, false),
            tab(2, false, false),
            tab(3, false, false),
            tab(4, false, false),
            tab(5, false, false),
        ];
        tabs[1].state.scroll_y = 1800.;
        tabs[1].history_pending = Some((3, "same document".to_owned()));
        let gate = Rc::clone(&tabs[1].files);
        let original = order(&tabs);

        for (id, anchor, pos, expected) in [
            (2, 4, "before", [1, 3, 2, 4, 5]),
            (2, 4, "after", [1, 3, 4, 2, 5]),
            (4, 2, "before", [1, 4, 2, 3, 5]),
            (4, 2, "after", [1, 2, 4, 3, 5]),
        ] {
            let change = requested(id, anchor, pos).plan(&tabs).unwrap();
            assert!(!change.private);
            change.apply(&mut tabs);
            assert_eq!(order(&tabs), expected);
            let t = tabs.iter().find(|t| t.id == 2).unwrap();
            assert_eq!(t.key().generation, 12);
            assert_eq!(t.state.scroll_y, 1800.);
            assert_eq!(t.history_pending.as_ref().unwrap().1, "same document");
            assert!(Rc::ptr_eq(&t.files, &gate));
            change.undo(&mut tabs);
            assert_eq!(order(&tabs), original);
        }
    }

    #[test]
    fn move_cannot_cross_pin_or_privacy_boundaries_even_with_same_mode_endpoints() {
        let mut tabs = [
            tab(1, false, true),
            tab(2, false, true),
            tab(3, false, false),
            tab(4, true, false),
            tab(5, true, false),
            tab(6, false, false),
        ];
        for (id, anchor) in [
            (1, 3),
            (3, 1),
            (3, 6),
            (6, 3),
            (4, 6),
            (6, 4),
            (3, 99),
            (99, 3),
        ] {
            assert!(requested(id, anchor, "before").plan(&tabs).is_none());
            assert!(requested(id, anchor, "after").plan(&tabs).is_none());
        }
        assert!(requested(1, 2, "before").plan(&tabs).is_none());
        assert!(requested(2, 1, "after").plan(&tabs).is_none());
        let pinned = requested(1, 2, "after").plan(&tabs).unwrap();
        pinned.apply(&mut tabs);
        let private = requested(5, 4, "before").plan(&tabs).unwrap();
        assert!(private.private);
        private.apply(&mut tabs);
        assert_eq!(order(&tabs), [2, 1, 3, 5, 4, 6]);
    }

    #[test]
    fn offload_requires_a_fresh_reply_for_the_right_document_kind() {
        use super::*;
        let mut t = Tab::new(1, SessionTab::default());
        let started = Instant::now();
        assert!(t.accepts_offload(started, "true", false));
        for reply in ["", "false", "null", "{}", "\"true\""] {
            assert!(!t.accepts_offload(started, reply, true));
        }
        t.navigation = 1;
        assert!(!t.accepts_offload(started, "true", false));
        t.state.url = Some("https://example.org/".into());
        assert!(!t.accepts_offload(started, "true", false));
        assert!(t.accepts_offload(started, "{}", true));
        t.inactive_since = started + Duration::from_secs(1);
        assert!(!t.accepts_offload(started, "{}", true));
        t.state.url = None;
        t.navigation = 0;
        assert!(!t.accepts_offload(started, "true", false));
    }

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
