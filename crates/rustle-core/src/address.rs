//! Omnibox parsing performs no DNS lookups or filesystem access.
use percent_encoding::percent_decode_str;
use std::fmt;
use url::{Host, Url};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressError {
    Empty,
    Invalid,
    Scheme,
    Credentials,
    LocalPath,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "Введите адрес или поисковый запрос.",
            Self::Invalid => "Некорректный адрес.",
            Self::Scheme => "Разрешены только http://, https:// и локальные file://.",
            Self::Credentials => "Адрес с именем пользователя или паролем не поддерживается.",
            Self::LocalPath => "Для локального файла введите полный адрес file:///…",
        })
    }
}

impl std::error::Error for AddressError {}

fn invisible(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

fn authority(s: &str) -> &str {
    s.split(['/', '?', '#']).next().unwrap_or("")
}

fn host_like(a: &str) -> bool {
    if a.starts_with('[') {
        return true;
    }
    let h = a.split(':').next().unwrap_or("");
    !h.is_empty() && (h.contains('.') || h.eq_ignore_ascii_case("localhost"))
}

fn scheme_prefix(s: &str) -> Option<&str> {
    let (p, _) = s.split_once(':')?;
    let mut b = p.bytes();
    (b.next().is_some_and(|c| c.is_ascii_alphabetic())
        && b.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')))
    .then_some(p)
}

fn explicit_web(s: &str, rest: &str) -> Result<Url, AddressError> {
    let raw = authority(rest);
    if raw.contains('@') {
        return Err(AddressError::Credentials);
    }
    if raw.is_empty() || raw.ends_with(':') || raw.chars().any(char::is_whitespace) {
        return Err(AddressError::Invalid);
    }
    let u = Url::parse(s).map_err(|_| AddressError::Invalid)?;
    if u.host().is_none() || !u.username().is_empty() || u.password().is_some() {
        return Err(AddressError::Invalid);
    }
    Ok(u)
}

fn explicit_file(s: &str, rest: &str) -> Result<Url, AddressError> {
    let (host, tail) = rest.split_once('/').ok_or(AddressError::LocalPath)?;
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return Err(AddressError::LocalPath);
    }
    let path = tail.split(['?', '#']).next().unwrap_or("");
    let lower = path.to_ascii_lowercase();
    if path.is_empty() || path.starts_with('/') || lower.contains("%2f") || lower.contains("%5c") {
        return Err(AddressError::LocalPath);
    }
    if percent_decode_str(path)
        .decode_utf8_lossy()
        .chars()
        .any(invisible)
    {
        return Err(AddressError::Invalid);
    }
    let u = Url::parse(s).map_err(|_| AddressError::Invalid)?;
    if u.host().is_some() || u.path().starts_with("//") || u.to_file_path().is_err() {
        return Err(AddressError::LocalPath);
    }
    Ok(u)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    Google,
}

impl SearchEngine {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "duckduckgo" => Some(Self::DuckDuckGo),
            "google" => Some(Self::Google),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Google => "google",
        }
    }
}

fn search(s: &str, engine: SearchEngine) -> Url {
    let endpoint = match engine {
        SearchEngine::DuckDuckGo => "https://duckduckgo.com/",
        SearchEngine::Google => "https://www.google.com/search",
    };
    let mut url = Url::parse(endpoint).expect("static search endpoint");
    url.query_pairs_mut().append_pair("q", s);
    url
}

/// Parse **user-entered** input. Do not use this to authorize page navigation.
/// Explicit HTTP(S) wins; bare DNS/IP defaults to HTTPS except loopback; words become a search.
pub fn parse_address(input: &str) -> Result<Url, AddressError> {
    parse_address_with_engine(input, SearchEngine::default())
}

/// Only free text uses the chosen provider. Never rewrite a URL the user entered.
pub fn parse_address_with_engine(input: &str, engine: SearchEngine) -> Result<Url, AddressError> {
    if input.len() > 16_384 || input.chars().any(invisible) {
        return Err(AddressError::Invalid);
    }
    let s = input.trim();
    if s.is_empty() {
        return Err(AddressError::Empty);
    }
    if s.contains('\\') || s.starts_with(['/', '~']) || s.starts_with("./") || s.starts_with("../")
    {
        return Err(AddressError::LocalPath);
    }
    if let Some(scheme) = scheme_prefix(s) {
        let rest = &s[scheme.len() + 1..];
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            return explicit_web(s, rest.strip_prefix("//").ok_or(AddressError::Invalid)?);
        }
        if scheme.eq_ignore_ascii_case("file") {
            return explicit_file(s, rest.strip_prefix("//").ok_or(AddressError::LocalPath)?);
        }
        // host:port is not a URI scheme; let the URL parser reject bad ports.
        if scheme.len() == 1 {
            return Err(AddressError::LocalPath);
        }
        if !host_like(scheme) || rest.starts_with("//") {
            return Err(AddressError::Scheme);
        }
    }
    let a = authority(s);
    if !a.chars().any(char::is_whitespace) && (host_like(a) || a.contains('@')) {
        let u = explicit_web(&format!("https://{s}"), s)?;
        let loopback = match u.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain(h)) => {
                let h = h.trim_end_matches('.');
                h == "localhost" || h.ends_with(".localhost")
            }
            None => false,
        };
        if loopback {
            // Reparse instead of switching schemes: keep an explicitly typed :443.
            return explicit_web(&format!("http://{s}"), s);
        }
        return Ok(u);
    }
    // Do not send ambiguous path-like input (possibly containing spaces) to a search provider.
    if s.contains('/') {
        return Err(AddressError::LocalPath);
    }
    Ok(search(s, engine))
}

fn windows_reserved(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// An inert, single cross-platform basename. The caller must still use an exclusive, fresh
/// destination in its own directory, never overwrite or automatically open a downloaded file.
pub fn safe_download_name(source_url: &str) -> String {
    let default = || "download".to_owned();
    let Ok(url) = Url::parse(source_url) else {
        return default();
    };
    let Some(raw) = url.path_segments().and_then(|mut p| p.next_back()) else {
        return default();
    };
    let decoded = percent_decode_str(raw).decode_utf8_lossy();
    let mut clean = String::new();
    for c in decoded.chars() {
        let c = if invisible(c)
            || matches!(
                c,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '%'
            ) {
            '_'
        } else {
            c
        };
        if clean.len() + c.len_utf8() > 150 {
            break;
        }
        clean.push(c);
    }
    let name = clean.trim_matches([' ', '.']);
    if name.is_empty() {
        default()
    } else if windows_reserved(name) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_network_urls() {
        for (input, expected) in [
            (
                " HTTPS://Example.com:443/news?q=cat#two ",
                "https://example.com/news?q=cat#two",
            ),
            ("http://localhost:8080/path", "http://localhost:8080/path"),
            ("https://[::1]:8443", "https://[::1]:8443/"),
            ("http://host", "http://host/"),
        ] {
            assert_eq!(parse_address(input).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn inferred_network_scheme() {
        for (input, expected) in [
            ("example.org", "https://example.org/"),
            ("example.org:8443/path", "https://example.org:8443/path"),
            ("пример.рф", "https://xn--e1afmkfd.xn--p1ai/"),
            ("example.org/a b", "https://example.org/a%20b"),
            ("localhost", "http://localhost/"),
            ("Localhost:443/path", "http://localhost:443/path"),
            ("localhost:5173/?a=1#two", "http://localhost:5173/?a=1#two"),
            ("dev.localhost:80", "http://dev.localhost/"),
            ("127.0.0.2:8080", "http://127.0.0.2:8080/"),
            ("[::1]:8080", "http://[::1]:8080/"),
            ("192.0.2.48", "https://192.0.2.48/"),
            ("[2001:db8::1]:80", "https://[2001:db8::1]:80/"),
        ] {
            assert_eq!(parse_address(input).unwrap().as_str(), expected, "{input}");
        }
    }

    #[test]
    fn address_bar_respects_the_provider_only_for_queries() {
        let google = SearchEngine::Google;
        let q = "Rust + мир & q=#雪";
        let url = parse_address_with_engine(q, google).unwrap();
        assert_eq!(url.host_str(), Some("www.google.com"));
        assert_eq!(url.path(), "/search");
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            vec![("q".into(), q.into())]
        );
        for raw in [
            "https://duckduckgo.com/?q=test",
            "example.org",
            "localhost:8080",
            "file:///tmp/test",
        ] {
            assert_eq!(parse_address_with_engine(raw, google), parse_address(raw));
        }
        assert!(parse_address_with_engine("javascript:alert(1)", google).is_err());
        assert_eq!(SearchEngine::from_name("https://example.org"), None);
    }

    #[test]
    fn searches_round_trip_without_splitting_query_params() {
        for query in ["поиск", "Rust C++ & 5% + #хэш", "what is Rust 2.0?"] {
            let u = parse_address(query).unwrap();
            assert_eq!(u.host_str(), Some("duckduckgo.com"));
            assert_eq!(
                u.query_pairs().collect::<Vec<_>>(),
                vec![("q".into(), query.into())]
            );
            assert_eq!(u.fragment(), None);
        }
    }

    #[test]
    fn allows_only_explicit_local_file_urls() {
        for s in [
            "file:///C:/Users/Test/index.html",
            "FILE://localhost/C:/My%20Files/test.html#top",
        ] {
            let u = parse_address(s).unwrap();
            assert_eq!(u.scheme(), "file");
            assert!(u.host().is_none());
        }
        for s in [
            "file://server/share/x",
            "file:relative",
            "file:////server/share",
            "file:///./%2Fsecret",
            "file:///C:/x%5cfile",
            "file:///C:/x%00y",
            r"\\server\share",
            r"C:\work\a.html",
            "C:/temp/a",
            "/Users/test/a.html",
            "./a",
            "../secret",
            "~/Documents/a",
            "My Project/a.html",
        ] {
            assert!(parse_address(s).is_err(), "{s}");
        }
    }

    #[test]
    fn rejects_unsupported_and_malformed_instead_of_searching() {
        for s in [
            "",
            "    ",
            "\tlocalhost",
            "https://foo.\ncom",
            "https://ex\u{202e}ample.com",
            "javascript:alert(1)",
            "data:text/plain,hi",
            "about:blank",
            "ftp://example.com",
            "mailto:test@example.org",
            "https:example.com",
            "http:/example.org",
            "http:///hello",
            "https://",
            "http://host:",
            "https://example.org:70000",
            "localhost:65536",
            "localhost:no",
            "[::1",
            "https://me:secret@host",
            "http://@localhost",
            "me@example.org/path",
        ] {
            assert!(parse_address(s).is_err(), "{s:?}");
        }
    }

    #[test]
    fn download_names_are_single_safe_components() {
        for (s, expected) in [
            (
                "https://example.org/a/re%CC%81sume%CC%81.pdf?q=name#x",
                "re\u{301}sume\u{301}.pdf",
            ),
            ("https://example.org/a%2Fb%5Cc.zip", "a_b_c.zip"),
            ("https://example.org/%2e%2e%2fconfig", "_config"),
            ("https://example.org/%2e%2e", "download"),
            ("https://example.org/.hidden", "hidden"),
            ("https://example.org/%EF%BB%BFx", "_x"),
            ("https://example.org/a%3Ab%01%2A%3F", "a_b___"),
            ("https://example.org/CON.txt", "_CON.txt"),
            ("https://example.org/aux", "_aux"),
            ("https://example.org/coM%C2%B9.txt", "_coM¹.txt"),
            ("https://example.org/../", "download"),
            ("not a URL", "download"),
        ] {
            let got = safe_download_name(s);
            assert_eq!(got, expected, "{s}");
            assert_eq!(std::path::Path::new(&got).components().count(), 1);
        }
        let long = safe_download_name(&format!("https://example.org/{}", "界".repeat(400)));
        assert!(!long.is_empty() && long.len() <= 150);
    }
}
