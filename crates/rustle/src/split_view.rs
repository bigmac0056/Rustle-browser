//! One volatile pair in a native window; no view handles or session records.
use crate::tabs::{ViewKey, canonical_tab_id};
use rustle_core::{Bounds, SPLIT_MAX, SPLIT_MIN, SplitBounds};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

// Windows can independently have tab IDs 1/2. Never reuse a receipt across them.
static NEXT_PAIR_RECEIPT: AtomicU64 = AtomicU64::new(1);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    SplitView,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Wire {
    #[serde(rename_all = "camelCase")]
    Open {
        v: u8,
        action: Action,
        left_id: String,
        right_id: String,
    },
    Resize {
        v: u8,
        action: Action,
        receipt: String,
        permille: u16,
    },
    Close {
        v: u8,
        action: Action,
        receipt: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Command {
    Open { left: u64, right: u64 },
    Resize { receipt: u64, permille: u16 },
    Close { receipt: u64 },
}

impl Command {
    pub fn decode(raw: &str) -> Option<Self> {
        if raw.len() > 16384 {
            return None;
        }
        match serde_json::from_str(raw).ok()? {
            Wire::Open {
                v: 1,
                action: Action::SplitView,
                left_id,
                right_id,
            } => {
                let left = canonical_tab_id(&left_id)?;
                let right = canonical_tab_id(&right_id)?;
                (left != right).then_some(Self::Open { left, right })
            }
            Wire::Resize {
                v: 1,
                action: Action::SplitView,
                receipt,
                permille,
            } if (SPLIT_MIN..=SPLIT_MAX).contains(&permille) => Some(Self::Resize {
                receipt: canonical_tab_id(&receipt)?,
                permille,
            }),
            Wire::Close {
                v: 1,
                action: Action::SplitView,
                receipt,
            } => Some(Self::Close {
                receipt: canonical_tab_id(&receipt)?,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Envelope {
    pub chrome: Bounds,
    pub page: Bounds,
    pub suspended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<Bounds> for Rect {
    fn from(b: Bounds) -> Self {
        Self {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        }
    }
}

impl From<Rect> for Bounds {
    fn from(r: Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LayoutState {
    pub receipt: String,
    pub left_id: String,
    pub right_id: String,
    pub chrome: Rect,
    pub gutter: Option<Rect>,
    pub left: Option<Rect>,
    pub right: Option<Rect>,
    pub permille: u16,
    pub min: u16,
    pub max: u16,
    pub suspended: bool,
}

pub(crate) struct Pair {
    pub left: ViewKey,
    pub right: ViewKey,
    pub space: u64,
    preferred: u16,
    bound: Option<(Envelope, u64)>,
}

impl Pair {
    pub fn new(left: ViewKey, right: ViewKey, space: u64) -> Self {
        Self {
            left,
            right,
            space,
            preferred: 500,
            bound: None,
        }
    }

    pub fn holds(&self, key: ViewKey) -> bool {
        key == self.left || key == self.right
    }

    pub fn peer(&self, id: u64) -> Option<u64> {
        if id == self.left.id {
            Some(self.right.id)
        } else if id == self.right.id {
            Some(self.left.id)
        } else {
            None
        }
    }

    pub fn current_receipt(&self, receipt: u64) -> bool {
        self.bound.is_some_and(|(_, bound)| bound == receipt)
    }

    pub fn resize(&mut self, receipt: u64, permille: u16, envelope: Envelope) -> bool {
        if !self.current_receipt(receipt)
            || !(SPLIT_MIN..=SPLIT_MAX).contains(&permille)
            || self.bound.is_none_or(|(seen, _)| seen != envelope)
            || envelope.suspended
        {
            return false;
        }
        let Some(layout) = SplitBounds::new(envelope.page, permille) else {
            return false;
        };
        if self.preferred == layout.permille {
            return false;
        }
        self.preferred = layout.permille;
        true
    }

    pub fn layout(&mut self, envelope: Envelope, active: ViewKey) -> Option<LayoutState> {
        if !self.holds(active) {
            return None;
        }
        let receipt = if let Some((_, same)) = self.bound.filter(|(seen, _)| *seen == envelope) {
            same
        } else {
            let token = NEXT_PAIR_RECEIPT
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .ok()?;
            self.bound = Some((envelope, token));
            token
        };
        let actual = (!envelope.suspended)
            .then(|| SplitBounds::new(envelope.page, self.preferred))
            .flatten();
        let (left, gutter, right, permille, min, max) = if let Some(s) = actual {
            (
                Some(s.left.into()),
                Some(s.gutter.into()),
                Some(s.right.into()),
                s.permille,
                s.min,
                s.max,
            )
        } else {
            let shown = envelope.page.has_area().then(|| envelope.page.into());
            (
                if active == self.left { shown } else { None },
                None,
                if active == self.right { shown } else { None },
                self.preferred,
                SPLIT_MIN,
                SPLIT_MAX,
            )
        };
        Some(LayoutState {
            receipt: receipt.to_string(),
            left_id: self.left.id.to_string(),
            right_id: self.right.id.to_string(),
            chrome: envelope.chrome.into(),
            gutter,
            left,
            right,
            permille,
            min,
            max,
            suspended: actual.is_none(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: u64) -> ViewKey {
        ViewKey { id, generation: 1 }
    }

    fn envelope(width: f64, suspended: bool) -> Envelope {
        Envelope {
            chrome: Bounds {
                x: 0.,
                y: 0.,
                width,
                height: 92.,
            },
            page: Bounds {
                x: 0.,
                y: 92.,
                width,
                height: 180.,
            },
            suspended,
        }
    }

    #[test]
    fn exact_split_wire_rejects_foreign_capabilities_and_bad_values() {
        let open = r#"{"v":1,"action":"splitView","op":"open","leftId":"1","rightId":"2"}"#;
        let resize = r#"{"v":1,"action":"splitView","op":"resize","receipt":"123","permille":500}"#;
        let close = r#"{"v":1,"action":"splitView","op":"close","receipt":"123"}"#;
        assert_eq!(
            Command::decode(open),
            Some(Command::Open { left: 1, right: 2 })
        );
        assert_eq!(
            Command::decode(resize),
            Some(Command::Resize {
                receipt: 123,
                permille: 500
            })
        );
        assert_eq!(
            Command::decode(close),
            Some(Command::Close { receipt: 123 })
        );
        for invalid in [
            open.replace("\"2\"", "\"1\""),
            open.replace("\"2\"", "\"02\""),
            open.replace("\"1\"", "1"),
            open.replace("\"2\"", "\"2\",\"profile\":\"foreign\""),
            open.replace("\"2\"", "\"2\",\"leftId\":\"1\""),
            open.replace("\"v\":1", "\"v\":2"),
            open.replace("\"v\":1", "\"v\":1,\"v\":1"),
            resize.replace("500", "199"),
            resize.replace("500", "801"),
            resize.replace("500", "500.5"),
            resize.replace("\"123\"", "\"0\""),
            resize.replace("\"123\"", "\"+123\""),
            close.replace("\"123\"", "\"123\",\"permille\":500"),
        ] {
            assert!(Command::decode(&invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn receipt_binds_one_pair_and_external_geometry_not_ratio_updates() {
        let (l, r) = (key(1), key(2));
        let mut a = Pair::new(l, r, 1);
        let mut b = Pair::new(l, r, 1);
        let screen = envelope(1050., false);
        let old = a.layout(screen, l).unwrap().receipt;
        let old_id = old.parse().unwrap();
        let duplicate_ids = b.layout(screen, r).unwrap();
        assert_ne!(duplicate_ids.receipt, old);
        assert!(!b.current_receipt(old_id));
        assert!(!b.resize(old_id, 555, screen));
        assert!(a.resize(old_id, 555, screen));
        let resized = a.layout(screen, r).unwrap();
        assert_eq!(resized.receipt, old);
        assert_eq!(resized.permille, 555);
        let changed_screen = envelope(1000., false);
        assert!(!a.resize(old_id, 600, changed_screen));
        assert_ne!(a.layout(changed_screen, l).unwrap().receipt, old);
        assert!(
            a.layout(
                screen,
                ViewKey {
                    id: 1,
                    generation: 2
                }
            )
            .is_none()
        );
    }

    #[test]
    fn suspension_retains_pair_ratio_and_uses_only_selected_page() {
        let (l, r) = (key(1), key(2));
        let mut pair = Pair::new(l, r, 1);
        let wide = envelope(1050., false);
        let token: u64 = pair.layout(wide, l).unwrap().receipt.parse().unwrap();
        assert!(pair.resize(token, 570, wide));
        for blocked in [envelope(1000., true), envelope(370., false)] {
            let l_view = pair.layout(blocked, l).unwrap();
            let r_view = pair.layout(blocked, r).unwrap();
            assert!(l_view.suspended && r_view.suspended);
            assert_eq!(l_view.left, Some(blocked.page.into()));
            assert_eq!(
                (l_view.gutter, l_view.right, r_view.gutter, r_view.left),
                (None, None, None, None)
            );
            assert_eq!(r_view.right, Some(blocked.page.into()));
            assert!(pair.holds(l) && pair.holds(r));
            assert_eq!(pair.peer(1), Some(2));
            assert!(!pair.resize(r_view.receipt.parse().unwrap(), 500, blocked));
        }
        let restored = pair.layout(wide, l).unwrap();
        assert!(!restored.suspended);
        assert_eq!(restored.permille, 570);
    }
}
