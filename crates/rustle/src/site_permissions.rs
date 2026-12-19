//! Ephemeral authority for one selected Content view; not a permission database.
use crate::tabs::{ViewKey, canonical_tab_id};
use serde::{Deserialize, Serialize};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use url::Url;

const MAX_ORIGIN: usize = 270;
const RECEIPT_TTL: Duration = Duration::from_secs(60);
const COMPLETION_TTL: Duration = Duration::from_secs(5);
// Distinct windows may have the same local ViewKey and origin. Identifiers
// are never reused within this process, even across owners or closed windows.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn next_token() -> Option<u64> {
    NEXT_TOKEN
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(1)
        })
        .ok()
}

pub(crate) fn canonical_origin(address: &str) -> Option<String> {
    if address.len() > 16384 {
        return None;
    }
    let url = Url::parse(address).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str()?.len() > 253
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    (origin.len() <= MAX_ORIGIN).then_some(origin)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CaptureKind {
    Camera,
    Microphone,
}

impl CaptureKind {
    fn index(self) -> usize {
        match self {
            Self::Camera => 0,
            Self::Microphone => 1,
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Camera => "камеры",
            Self::Microphone => "микрофона",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[serde(rename_all = "lowercase")]
pub(crate) enum Capture {
    None,
    Active,
    Muted,
    Unknown,
}

#[derive(Clone, Copy)]
pub(crate) struct Reading {
    pub capture: Capture,
    pub stop_available: bool,
}

impl Reading {
    pub const UNKNOWN: Self = Self {
        capture: Capture::Unknown,
        stop_available: false,
    };

    pub fn can_stop(self) -> bool {
        self.stop_available && matches!(self.capture, Capture::Active | Capture::Muted)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    StopSiteCapture,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    v: u8,
    action: Action,
    id: String,
    origin: String,
    receipt: String,
    kind: CaptureKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StopRequest {
    pub id: u64,
    pub origin: String,
    pub receipt: u64,
    pub kind: CaptureKind,
}

impl StopRequest {
    pub fn decode(body: &str) -> Option<Self> {
        if body.len() > 16384 {
            return None;
        }
        let Wire {
            v: 1,
            action: Action::StopSiteCapture,
            id,
            origin,
            receipt,
            kind,
        } = serde_json::from_str(body).ok()?
        else {
            return None;
        };
        if origin.len() > MAX_ORIGIN || canonical_origin(&origin).as_deref() != Some(&origin) {
            return None;
        }
        Some(Self {
            id: canonical_tab_id(&id)?,
            origin,
            receipt: canonical_tab_id(&receipt)?,
            kind,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    pub window: u64,
    pub key: ViewKey,
    pub private: bool,
    pub epoch: u64,
    pub origin: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Snapshot {
    pub origin: String,
    pub document: String,
    pub receipt: String,
    pub rows: [Row; 2],
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    pub kind: CaptureKind,
    pub capture: Capture,
    pub can_stop: bool,
}

struct Issued {
    target: Target,
    receipt: u64,
    offered: [bool; 2],
    when: Instant,
}

struct Pending {
    target: Target,
    receipt: u64,
    kind: CaptureKind,
    when: Instant,
}

struct Document {
    target: Target,
    marker: u64,
}

#[derive(Default)]
pub(crate) struct Authority {
    document: Option<Document>,
    issued: Option<Issued>,
    pending: Option<Pending>,
}

impl Authority {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn retire_requests(&mut self) {
        self.issued = None;
        self.pending = None;
    }

    pub fn snapshot(
        &mut self,
        target: Option<&Target>,
        readings: [Reading; 2],
        actionable_window: bool,
        now: Instant,
    ) -> Option<Snapshot> {
        let Some(target) = target else {
            self.clear();
            return None;
        };
        let document = match &self.document {
            Some(doc) if &doc.target == target => doc.marker,
            _ => {
                self.clear();
                let marker = next_token()?;
                self.document = Some(Document {
                    target: target.clone(),
                    marker,
                });
                marker
            }
        };
        let enabled = self.pending.is_none() && actionable_window;
        let offered = readings.map(|r| enabled && r.can_stop());
        let receipt = match (&self.pending, &self.issued) {
            (Some(p), _) => p.receipt,
            (_, Some(i))
                if &i.target == target
                    && i.offered == offered
                    && now.duration_since(i.when) < RECEIPT_TTL =>
            {
                i.receipt
            }
            _ => {
                let receipt = next_token()?;
                self.issued = Some(Issued {
                    target: target.clone(),
                    receipt,
                    offered,
                    when: now,
                });
                receipt
            }
        };
        Some(Snapshot {
            origin: target.origin.clone(),
            document: document.to_string(),
            receipt: receipt.to_string(),
            rows: [
                (CaptureKind::Camera, readings[0]),
                (CaptureKind::Microphone, readings[1]),
            ]
            .map(|(kind, reading)| Row {
                kind,
                capture: reading.capture,
                can_stop: offered[kind.index()],
            }),
        })
    }

    pub fn authorizes(&self, req: &StopRequest, target: &Target, now: Instant) -> bool {
        self.pending.is_none()
            && req.id == target.key.id
            && req.origin == target.origin
            && self.issued.as_ref().is_some_and(|i| {
                i.receipt == req.receipt
                    && i.offered[req.kind.index()]
                    && &i.target == target
                    && now.duration_since(i.when) < RECEIPT_TTL
            })
    }

    pub fn begin(
        &mut self,
        req: &StopRequest,
        target: &Target,
        reading: Reading,
        now: Instant,
    ) -> bool {
        if !reading.can_stop() || !self.authorizes(req, target, now) {
            return false;
        }
        self.issued = None;
        self.pending = Some(Pending {
            target: target.clone(),
            receipt: req.receipt,
            kind: req.kind,
            when: now,
        });
        true
    }

    #[cfg(any(test, target_os = "macos"))]
    pub fn complete(
        &mut self,
        receipt: u64,
        target: Option<&Target>,
        now: Instant,
    ) -> Option<(CaptureKind, bool)> {
        if self.pending.as_ref()?.receipt != receipt {
            return None;
        }
        let pending = self.pending.take()?;
        (target == Some(&pending.target)).then_some((
            pending.kind,
            now.duration_since(pending.when) < COMPLETION_TTL,
        ))
    }

    pub fn expire(&mut self, target: Option<&Target>, now: Instant) -> Option<CaptureKind> {
        let pending = self.pending.as_ref()?;
        if target != Some(&pending.target) {
            self.clear();
            return None;
        }
        if now.duration_since(pending.when) < COMPLETION_TTL {
            return None;
        }
        self.pending.take().map(|p| p.kind)
    }
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn confirms_stop(reading: Reading) -> bool {
    reading.capture == Capture::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(window: u64) -> Target {
        Target {
            window,
            key: ViewKey {
                id: 9,
                generation: 2,
            },
            private: false,
            epoch: 17,
            origin: "https://example.org".into(),
        }
    }

    // Fake observation only: never requests a device or uses the native setter.
    fn fake(capture: Capture) -> Reading {
        Reading {
            capture,
            stop_available: true,
        }
    }

    fn armed(
        auth: &mut Authority,
        target: &Target,
        kind: CaptureKind,
        now: Instant,
    ) -> StopRequest {
        let mut readings = [fake(Capture::None); 2];
        readings[kind.index()] = fake(Capture::Muted);
        let snapshot = auth.snapshot(Some(target), readings, true, now).unwrap();
        StopRequest {
            id: target.key.id,
            origin: snapshot.origin,
            receipt: snapshot.receipt.parse().unwrap(),
            kind,
        }
    }

    #[test]
    fn canonical_current_origin_is_a_network_tuple_not_a_display_url() {
        for (raw, want) in [
            (
                "https://EXAMPLE.org:443/path?q=private#frag",
                Some("https://example.org"),
            ),
            ("https://example.org:444/p", Some("https://example.org:444")),
            ("http://example.org:80/p", Some("http://example.org")),
            ("http://a.example.org/p", Some("http://a.example.org")),
            (
                "https://bücher.example/p",
                Some("https://xn--bcher-kva.example"),
            ),
            ("http://[::1]:8622/resource", Some("http://[::1]:8622")),
            ("https://secret@example.org", None),
            ("https://user:pass@example.org", None),
            ("about:blank", None),
            ("file:///tmp/private", None),
            ("data:text/html,private", None),
            ("blob:https://example.org/opaque", None),
            ("ws://example.org", None),
        ] {
            assert_eq!(canonical_origin(raw).as_deref(), want, "{raw}");
        }
    }

    #[test]
    fn stop_packet_is_v1_canonical_and_has_no_extra_authority() {
        let good = r#"{"v":1,"action":"stopSiteCapture","id":"9","origin":"https://example.org","receipt":"21","kind":"camera"}"#;
        assert_eq!(
            StopRequest::decode(good).unwrap(),
            StopRequest {
                id: 9,
                origin: "https://example.org".into(),
                receipt: 21,
                kind: CaptureKind::Camera,
            }
        );
        assert!(StopRequest::decode(&good.replace("camera", "microphone")).is_some());
        for (from, to) in [
            ("\"v\":1", "\"v\":2"),
            ("\"v\":1", "\"v\":1,\"v\":1"),
            ("\"id\":\"9\"", "\"id\":\"09\""),
            ("\"id\":\"9\"", "\"id\":\"+9\""),
            ("\"id\":\"9\"", "\"id\":9"),
            ("\"receipt\":\"21\"", "\"receipt\":\"0\""),
            ("\"receipt\":\"21\"", "\"receipt\":\"18446744073709551616\""),
            (
                "\"receipt\":\"21\"",
                "\"receipt\":\"21\",\"receipt\":\"21\"",
            ),
            ("camera", "camera\",\"grant\":\"true"),
            ("camera", "display"),
            ("stopSiteCapture", "grantSiteCapture"),
            ("https://example.org", "https://EXAMPLE.org"),
            ("https://example.org", "https://example.org:443"),
            ("https://example.org", "https://someone@example.org"),
            ("https://example.org", "https://example.org/p?private=yes"),
            ("https://example.org", "https://example.org/#private"),
        ] {
            let bad = good.replace(from, to);
            assert_ne!(bad, good);
            assert!(StopRequest::decode(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn current_own_snapshot_exports_only_origin_receipt_and_observed_rows() {
        let mut auth = Authority::default();
        let mut own_private = target(2);
        own_private.private = true;
        own_private.origin = "http://127.0.0.1:8123".into();
        let now = Instant::now();
        let snapshot = auth
            .snapshot(
                Some(&own_private),
                [fake(Capture::None), Reading::UNKNOWN],
                true,
                now,
            )
            .unwrap();
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap(),
            json!({
                "origin": "http://127.0.0.1:8123",
                "document": snapshot.document,
                "receipt": snapshot.receipt,
                "rows": [
                    {"kind":"camera","capture":"none","canStop":false},
                    {"kind":"microphone","capture":"unknown","canStop":false}
                ]
            })
        );
        assert!(
            auth.snapshot(None, [Reading::UNKNOWN; 2], false, now)
                .is_none()
        );
    }

    #[test]
    fn receipts_never_authorize_a_different_window_mode_kind_or_document() {
        let mut auth = Authority::default();
        let mut other = Authority::default();
        let a = target(1);
        let b = target(2);
        let now = Instant::now();
        let first = armed(&mut auth, &a, CaptureKind::Camera, now);
        let second = armed(&mut other, &b, CaptureKind::Camera, now);
        assert_ne!(first.receipt, second.receipt);
        assert!(auth.authorizes(&first, &a, now));
        assert!(!other.authorizes(&first, &b, now));
        assert!(!auth.authorizes(&second, &a, now));
        for replacement in [
            b,
            Target {
                private: true,
                ..a.clone()
            },
            Target {
                key: ViewKey { id: 10, ..a.key },
                ..a.clone()
            },
            Target {
                key: ViewKey {
                    generation: 3,
                    ..a.key
                },
                ..a.clone()
            },
            Target {
                epoch: a.epoch + 1,
                ..a.clone()
            },
            Target {
                origin: "https://example.org:8100".into(),
                ..a.clone()
            },
        ] {
            assert!(!auth.begin(&first, &replacement, fake(Capture::Active), now));
        }
        let wrong_kind = StopRequest {
            kind: CaptureKind::Microphone,
            ..first.clone()
        };
        assert!(!auth.begin(&wrong_kind, &a, fake(Capture::Active), now));
        assert!(!auth.begin(&first, &a, fake(Capture::None), now));
        assert!(!auth.begin(&first, &a, Reading::UNKNOWN, now));
        auth.clear();
        assert!(!auth.begin(&first, &a, fake(Capture::Active), now));
    }

    #[test]
    fn fake_active_and_muted_consume_once_and_only_none_confirms() {
        for state in [Capture::Active, Capture::Muted] {
            let mut auth = Authority::default();
            let a = target(1);
            let now = Instant::now();
            let valid = armed(&mut auth, &a, CaptureKind::Camera, now);
            assert!(auth.begin(&valid, &a, fake(state), now));
            assert!(!auth.begin(&valid, &a, fake(state), now));
            let waiting = auth
                .snapshot(Some(&a), [fake(state); 2], true, now)
                .unwrap();
            assert_eq!(waiting.receipt, valid.receipt.to_string());
            assert!(waiting.rows.iter().all(|row| !row.can_stop));
            assert_eq!(auth.complete(valid.receipt + 1, Some(&a), now), None);
            assert_eq!(
                auth.complete(valid.receipt, Some(&a), now),
                Some((CaptureKind::Camera, true))
            );
            assert_eq!(auth.complete(valid.receipt, Some(&a), now), None);
            assert!(!confirms_stop(fake(state)));
            assert!(!confirms_stop(Reading::UNKNOWN));
            assert!(confirms_stop(fake(Capture::None)));
            let next = auth
                .snapshot(Some(&a), [fake(Capture::None); 2], true, now)
                .unwrap();
            assert_ne!(next.receipt, waiting.receipt);
            assert!(next.rows.iter().all(|row| !row.can_stop));
        }
    }

    #[test]
    fn document_marker_stays_through_refresh_focus_and_stop_but_changes_on_reload() {
        let mut auth = Authority::default();
        let a = target(1);
        let now = Instant::now();
        let observed = [fake(Capture::Active), fake(Capture::None)];
        let original = auth.snapshot(Some(&a), observed, true, now).unwrap();
        let later = now + RECEIPT_TTL;
        let refreshed = auth.snapshot(Some(&a), observed, true, later).unwrap();
        assert_eq!(refreshed.document, original.document);
        assert_ne!(refreshed.receipt, original.receipt);

        auth.retire_requests();
        let refocused = auth.snapshot(Some(&a), observed, true, later).unwrap();
        assert_eq!(refocused.document, original.document);
        assert_ne!(refocused.receipt, refreshed.receipt);

        let valid = armed(&mut auth, &a, CaptureKind::Camera, later);
        assert!(auth.begin(&valid, &a, observed[0], later));
        let pending = auth.snapshot(Some(&a), observed, true, later).unwrap();
        assert_eq!(pending.document, original.document);
        assert_eq!(
            auth.complete(valid.receipt, Some(&a), later),
            Some((CaptureKind::Camera, true))
        );
        let stopped = auth
            .snapshot(Some(&a), [fake(Capture::None); 2], true, later)
            .unwrap();
        assert_eq!(stopped.document, original.document);
        assert_ne!(stopped.receipt, pending.receipt);

        let reload = Target {
            epoch: a.epoch + 1,
            ..a.clone()
        };
        let same_url = auth.snapshot(Some(&reload), observed, true, later).unwrap();
        assert_eq!(same_url.origin, original.origin);
        assert_ne!(same_url.document, original.document);
        assert_ne!(same_url.receipt, stopped.receipt);
        assert!(
            auth.snapshot(None, [Reading::UNKNOWN; 2], false, later)
                .is_none()
        );
        let recreated = auth.snapshot(Some(&reload), observed, true, later).unwrap();
        assert_ne!(recreated.document, same_url.document);
    }

    #[test]
    fn refreshing_and_retiring_receipts_never_confirms_stale_pending_work() {
        let mut auth = Authority::default();
        let a = target(1);
        let now = Instant::now();
        let first = armed(&mut auth, &a, CaptureKind::Microphone, now);
        let later = now + RECEIPT_TTL;
        assert!(!auth.begin(&first, &a, fake(Capture::Active), later));
        let second = armed(&mut auth, &a, CaptureKind::Microphone, later);
        assert_ne!(first.receipt, second.receipt);
        assert!(auth.begin(&second, &a, fake(Capture::Muted), later));
        let changed = Target {
            epoch: a.epoch + 1,
            ..a.clone()
        };
        assert_eq!(auth.complete(second.receipt, Some(&changed), later), None);

        let third = armed(&mut auth, &a, CaptureKind::Camera, later);
        assert!(auth.begin(&third, &a, fake(Capture::Active), later));
        assert_eq!(
            auth.complete(third.receipt, Some(&a), later + COMPLETION_TTL),
            Some((CaptureKind::Camera, false))
        );

        let fourth = armed(&mut auth, &a, CaptureKind::Camera, later);
        assert!(auth.begin(&fourth, &a, fake(Capture::Active), later));
        assert_eq!(
            auth.expire(Some(&a), later + COMPLETION_TTL),
            Some(CaptureKind::Camera)
        );
        assert_eq!(
            auth.complete(fourth.receipt, Some(&a), later + COMPLETION_TTL),
            None
        );
    }
}
