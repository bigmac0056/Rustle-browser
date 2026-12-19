//! SponsorBlock lookups stay outside the page. Only validated timings reach the player.
use crate::blocker::YOUTUBE_HOSTS;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use url::Url;

type Times = Vec<[f64; 3]>;

fn video_id(raw: &str, excluded: impl FnOnce(&str) -> bool) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !YOUTUBE_HOSTS.contains(&host)
        || excluded(host)
    {
        return None;
    }
    let id = match url.path() {
        "/watch" => url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned(),
        path => path
            .strip_prefix("/shorts/")
            .or_else(|| path.strip_prefix("/live/"))?
            .to_owned(),
    };
    (id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then_some(id)
}

fn endpoint(id: &str) -> String {
    let hash = Sha256::digest(id.as_bytes());
    format!(
        "https://sponsor.ajay.app/api/skipSegments/{:02x}{:02x}?category=sponsor&actionType=skip",
        hash[0], hash[1]
    )
}

fn parse(bytes: &[u8], id: &str) -> Option<Times> {
    let data: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let Some(row) = data.as_array()?.iter().find(|v| v["videoID"] == id) else {
        return Some(vec![]);
    };
    Some(
        row["segments"]
            .as_array()?
            .iter()
            .filter_map(|s| {
                if s["category"] != "sponsor" || s["actionType"] != "skip" {
                    return None;
                }
                let [a, b] = s["segment"].as_array()?.as_slice() else {
                    return None;
                };
                let (a, b) = (a.as_f64()?, b.as_f64()?);
                let duration = s["videoDuration"].as_f64().unwrap_or_default();
                (a >= 0. && b > a && duration >= 0. && (duration == 0. || b <= duration + 1.))
                    .then_some([a, b, duration])
            })
            .take(256)
            .collect(),
    )
}

fn fetch(id: &str) -> Option<Times> {
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .new_agent();
    let mut response = match agent.get(endpoint(id)).call() {
        Ok(r) if r.status().is_success() => r,
        Err(ureq::Error::StatusCode(404)) => return Some(vec![]),
        _ => return None,
    };
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .ok()?;
    parse(&bytes, id)
}

// One outstanding request per window. Re-evaluate eligibility before applying a result.
#[derive(Default)]
pub struct Service {
    pending: Option<(String, Receiver<Option<Times>>)>,
    cache: VecDeque<(String, Instant, Times)>,
    retry: Option<Instant>,
}

impl Service {
    pub fn update(
        &mut self,
        tabs: &mut [crate::tabs::Tab],
        blocker: &crate::blocker::Blocker,
        enabled: bool,
    ) {
        use crate::view::NavigationView;
        let enabled = enabled && blocker.phase() != "off";
        for tab in tabs {
            let Some(view) = &tab.view else {
                tab.sponsor_id = None;
                continue;
            };
            let id = if enabled
                && !tab.private
                && !tab.busy
                && tab
                    .prefs_host
                    .as_deref()
                    .is_some_and(|h| YOUTUBE_HOSTS.contains(&h))
            {
                video_id(tab.url(), |host| blocker.excluded(host))
            } else {
                None
            };
            if id == tab.sponsor_id {
                continue;
            }
            if tab.sponsor_id.take().is_some() {
                let _ = view.evaluate_script("window[Symbol.for('rustle.sponsor')]?.()");
            }
            let Some(id) = id else { continue };
            let Some(times) = self.lookup(&id) else {
                continue;
            };
            if !times.is_empty() {
                let script = format!(
                    "{}({},{})",
                    include_str!("../assets/sponsor.js"),
                    serde_json::json!(id),
                    serde_json::json!(times)
                );
                if view.evaluate_script(&script).is_err() {
                    continue;
                }
            }
            tab.sponsor_id = Some(id);
        }
    }

    fn lookup(&mut self, id: &str) -> Option<&Times> {
        let now = Instant::now();
        self.cache.retain(|(_, until, _)| *until > now);
        if let Some((key, rx)) = &self.pending {
            let result = rx.try_recv();
            if !matches!(result, Err(mpsc::TryRecvError::Empty)) {
                if let Ok(Some(times)) = result {
                    self.cache
                        .push_front((key.clone(), now + Duration::from_secs(600), times));
                    self.cache.truncate(32);
                } else {
                    self.retry = Some(now + Duration::from_secs(60));
                }
                self.pending = None;
            }
        }
        if let Some((_, _, times)) = self.cache.iter().find(|(key, _, _)| key == id) {
            return Some(times);
        }
        if self.pending.is_none() && self.retry.is_none_or(|until| until <= now) {
            let (tx, rx) = mpsc::channel();
            self.pending = Some((id.to_owned(), rx));
            let key = id.to_owned();
            let _ = std::thread::Builder::new()
                .name("sponsorblock".into())
                .spawn(move || {
                    let _ = tx.send(fetch(&key));
                });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "calls the public service using a fixed, public video ID"]
    fn public_lookup() {
        assert!(fetch("aQp-iM0bCs4").is_some_and(|times| !times.is_empty()));
    }

    #[test]
    fn exact_host_and_prefix() {
        let id = "dQw4w9WgXcQ";
        let url = format!("https://www.youtube.com/watch?v={id}&t=5");
        assert_eq!(video_id(&url, |_| false).as_deref(), Some(id));
        assert_eq!(video_id(&url, |_| true), None);
        for bad in [
            "http://youtube.com",
            "https://youtube.com.evil.test",
            "https://youtube.com:8080",
        ] {
            assert!(video_id(&format!("{bad}/watch?v={id}"), |_| false).is_none());
        }
        assert_eq!(
            endpoint(id),
            "https://sponsor.ajay.app/api/skipSegments/5f6b?category=sponsor&actionType=skip"
        );
    }
    #[test]
    fn delayed_reply_is_bound_to_its_video() {
        let (tx, rx) = mpsc::channel();
        let mut service = Service {
            pending: Some(("first".into(), rx)),
            retry: Some(Instant::now() + Duration::from_secs(30)),
            ..Service::default()
        };
        assert!(service.lookup("first").is_none());
        tx.send(Some(vec![[0., 9., 100.]])).unwrap();
        assert!(service.lookup("second").is_none());
        assert_eq!(service.lookup("first").unwrap(), &[[0., 9., 100.]]);
        service.cache.front_mut().unwrap().1 = Instant::now();
        assert!(service.lookup("first").is_none());
    }

    #[test]
    fn only_matching_sponsors() {
        let body = br#"[{"videoID":"other","segments":[{"category":"sponsor","actionType":"skip","segment":[1,9]}]},
          {"videoID":"target","segments":[
            {"category":"intro","actionType":"skip","segment":[0,1]},
            {"category":"sponsor","actionType":"mute","segment":[1,3]},
            {"category":"sponsor","actionType":"skip","segment":[4,2]},
            {"category":"sponsor","actionType":"skip","segment":[3,8],"videoDuration":10}]}]"#;
        assert_eq!(parse(body, "target"), Some(vec![[3., 8., 10.]]));
        assert!(parse(b"invalid", "target").is_none());
    }
}
