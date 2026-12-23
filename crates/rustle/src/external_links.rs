//! Policy for parsed macOS open-URL events. Never treats a URL as an address-bar query.
use crate::browser_profile::ProfileId;
use std::collections::HashSet;
use url::Url;

const MAX_EVENT_URLS: usize = 16;
const MAX_URL_BYTES: usize = 16_384;

pub(crate) fn is_web_link(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url
            .host_str()
            .is_some_and(|host| !host.is_empty() && host.len() <= 253)
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= MAX_URL_BYTES
}

pub(crate) fn local_html(url: &Url) -> bool {
    url.scheme() == "file"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= MAX_URL_BYTES
        && rustle_core::parse_address(url.as_str()).is_ok_and(|parsed| parsed == *url)
        && url.to_file_path().is_ok_and(|p| {
            p.extension().and_then(|x| x.to_str()).is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "html"
                        | "htm"
                        | "xhtml"
                        | "png"
                        | "jpg"
                        | "jpeg"
                        | "gif"
                        | "webp"
                        | "pdf"
                        | "txt"
                        | "svg"
                )
            }) && p.symlink_metadata().is_ok_and(|m| m.is_file())
        })
}

pub(crate) fn accepted(urls: impl IntoIterator<Item = Url>) -> Vec<Url> {
    let mut seen = HashSet::new();
    // Bound work before validation/deduplication. Never walk a continuation
    // beyond one event's fixed allowance, even if every URL is rejected.
    urls.into_iter()
        .take(MAX_EVENT_URLS)
        .filter(|u| (is_web_link(u) || local_html(u)) && seen.insert(u.clone()))
        .collect()
}

pub(crate) fn destination(
    focused: Option<u64>,
    windows: impl IntoIterator<Item = (u64, ProfileId, bool)>,
) -> Option<u64> {
    windows
        .into_iter()
        .filter(|&(_, profile, private)| profile == ProfileId::Default && !private)
        .map(|(id, _, _)| id)
        .min_by_key(|&id| (focused != Some(id), id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn finder_only_accepts_existing_supported_documents() {
        let path = crate::paths::project_root().join("tests/stage5_bookmarks.html");
        let file = Url::from_file_path(&path).unwrap();
        assert!(local_html(&file));
        let png = crate::paths::project_root().join("crates/rustle/assets/rustle-32.png");
        assert!(local_html(&Url::from_file_path(png).unwrap()));
        assert!(!local_html(
            &Url::from_file_path(path.with_file_name("metadata.cjs")).unwrap()
        ));
        assert!(!local_html(
            &Url::from_file_path(path.with_file_name("no-such-test-file.html")).unwrap()
        ));
        assert!(!local_html(&parsed("file://network.example/file.html")));
        assert_eq!(accepted([file.clone(), file.clone()]), [file]);
    }

    #[test]
    fn only_bounded_credential_free_canonical_http_are_forwarded() {
        let links = accepted([
            parsed("file:///tmp/no-open"),
            parsed("javascript:alert(1)"),
            parsed("data:text/plain,no-open"),
            parsed("mailto:unopened@example.invalid"),
            parsed("rustle:search/google"),
            parsed("https://someone@example.invalid/cred"),
            parsed("https://someone:sensitive@example.invalid/cred"),
            parsed("https://:sensitive@example.invalid/cred"),
            parsed("https://example.invalid:443/a?q=b#fragment"),
            parsed("https://EXAMPLE.invalid/a?q=b#fragment"),
            parsed("http://[::1]:8888/b"),
            parsed(&format!(
                "https://example.invalid/{}",
                "q".repeat(MAX_URL_BYTES)
            )),
        ]);
        assert_eq!(
            links.iter().map(Url::as_str).collect::<Vec<_>>(),
            [
                "https://example.invalid/a?q=b#fragment",
                "http://[::1]:8888/b"
            ]
        );
    }

    #[test]
    fn one_event_ignores_items_after_input_budget_even_if_rejected_or_duplicates() {
        let mut urls = vec![parsed("file:///tmp/no-open"); MAX_EVENT_URLS];
        urls.push(parsed("https://example.invalid/late"));
        assert!(accepted(urls).is_empty());

        assert_eq!(
            accepted((0..50).map(|i| parsed(&format!("https://example.invalid/tab-{i}")))).len(),
            MAX_EVENT_URLS
        );
    }

    #[test]
    fn named_or_private_window_is_never_the_target_even_when_focused() {
        let named = ProfileId::Named([1; 16]);
        let sample = [
            (4, named, false),
            (3, ProfileId::Default, true),
            (2, ProfileId::Default, false),
            (1, ProfileId::Default, false),
        ];
        assert_eq!(destination(Some(2), sample), Some(2));
        assert_eq!(destination(Some(3), sample), Some(1));
        assert_eq!(destination(Some(4), sample), Some(1));
        assert_eq!(destination(Some(4), sample.into_iter().take(2)), None);
    }
}
