//! Bounded, offline Netscape bookmark interchange. Folders are intentionally flattened in
//! document order. HREF, title and valid ADD_DATE are the only imported fields; HTML, icons,
//! styles, scripts, history and extension metadata are never loaded or executed.
use scraper::{ElementRef, Html};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 5000;
const MAX_ANCHORS: usize = 10_000;
const MAX_URL_BYTES: usize = 4096;
const MAX_TITLE: usize = 300;
const MAX_DATE: u64 = 253_402_300_799; // 9999-12-31T23:59:59Z.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlBookmark {
    pub url: String,
    pub title: String,
    pub added_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportResult {
    pub bookmarks: Vec<HtmlBookmark>,
    pub skipped: usize,
    pub duplicates: usize,
}

pub fn read_import(path: &Path) -> Result<ImportResult, String> {
    validate_path(path)?;
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("html") || s.eq_ignore_ascii_case("htm"))
    {
        return Err("Выберите файл закладок .html или .htm.".into());
    }
    let before = fs::symlink_metadata(path).map_err(|_| "Не удалось открыть файл закладок.")?;
    if !before.is_file() {
        return Err("Выберите обычный HTML-файл, а не папку или ссылку.".into());
    }
    if before.len() > MAX_BYTES as u64 {
        return Err("HTML-файл закладок больше 8 МиБ.".into());
    }
    let f = File::open(path).map_err(|_| "Не удалось открыть файл закладок.")?;
    let opened = f
        .metadata()
        .map_err(|_| "Не удалось проверить файл закладок.")?;
    if !opened.is_file() || !same_snapshot(&before, &opened) {
        return Err("Путь к файлу закладок изменился. Выберите файл снова.".into());
    }
    let mut data = Vec::new();
    f.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "Не удалось прочитать файл закладок.")?;
    parse_html(&data)
}

fn parse_html(data: &[u8]) -> Result<ImportResult, String> {
    if data.len() > MAX_BYTES {
        return Err("HTML-файл закладок больше 8 МиБ.".into());
    }
    let text =
        std::str::from_utf8(data).map_err(|_| "Для закладок нужен HTML в кодировке UTF-8.")?;
    if text.contains('\0') {
        return Err("Файл закладок содержит недопустимые символы.".into());
    }
    let document = Html::parse_document(text.trim_start_matches('\u{feff}'));
    let mut result = ImportResult {
        bookmarks: Vec::new(),
        skipped: 0,
        duplicates: 0,
    };
    let mut seen = HashSet::new();
    for element in visible_tree(document.root_element()).filter_map(|node| match node {
        Visible::Element(e) if e.value().name() == "a" => Some(e),
        _ => None,
    }) {
        if result.bookmarks.len() + result.skipped + result.duplicates >= MAX_ANCHORS {
            return Err(
                "Слишком много ссылок в HTML-файле. Разбейте его на несколько файлов.".into(),
            );
        }
        let Some(url) = element
            .attr("href")
            .and_then(canonical_url)
            .and_then(|url| crate::storage::canonical_record_url(&url))
        else {
            result.skipped += 1;
            continue;
        };
        if !seen.insert(url.clone()) {
            result.duplicates += 1;
            continue;
        }
        if result.bookmarks.len() >= MAX_ENTRIES {
            return Err("За один раз можно импортировать до 5 000 закладок.".into());
        }
        let title = plain_title(
            visible_tree(element)
                .filter_map(|item| match item {
                    Visible::Text(s) => Some(s),
                    Visible::Element(_) => None,
                })
                .flat_map(str::chars),
        );
        result.bookmarks.push(HtmlBookmark {
            added_at: element.attr("add_date").and_then(parse_date),
            title: title_or_url(title, &url),
            url,
        });
    }
    Ok(result)
}

fn canonical_url(raw: &str) -> Option<String> {
    if raw.len() > MAX_URL_BYTES
        || raw.chars().any(|c| c.is_whitespace() || forbidden(c))
        || raw.contains('\\')
    {
        return None;
    }
    let (scheme, tail) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    // Reject userinfo, including empty userinfo which URL normalization can remove.
    let authority = tail.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > MAX_URL_BYTES
    {
        return None;
    }
    Some(url.into())
}

fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn plain_title(chars: impl Iterator<Item = char>) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut space = false;
    for c in chars {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if forbidden(c) {
            continue;
        }
        if count + usize::from(space) >= MAX_TITLE {
            break;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

fn title_or_url(title: String, url: &str) -> String {
    if title.is_empty() {
        url.chars().take(MAX_TITLE).collect()
    } else {
        title
    }
}

fn parse_date(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 12 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = s.parse().ok()?;
    (n <= MAX_DATE).then_some(n)
}

enum Visible<'a> {
    Element(ElementRef<'a>),
    Text(&'a str),
}

// Iterative walk that can skip complete subtrees without ever executing their contents.
fn visible_tree(root: ElementRef<'_>) -> impl Iterator<Item = Visible<'_>> {
    let mut next = Some(*root);
    std::iter::from_fn(move || {
        loop {
            let node = next?;
            let element = node.value().as_element();
            let omitted = element.is_some_and(|el| {
                el.name.ns.as_ref() != "http://www.w3.org/1999/xhtml"
                    || matches!(
                        el.name(),
                        "head"
                            | "script"
                            | "style"
                            | "template"
                            | "noscript"
                            | "iframe"
                            | "object"
                            | "video"
                            | "audio"
                            | "canvas"
                            | "select"
                            | "textarea"
                    )
                    || el.attr("hidden").is_some()
                    || el.attr("inert").is_some()
            });
            next = node.first_child().filter(|_| !omitted);
            if next.is_none() {
                let mut cursor = node;
                while cursor != *root {
                    if let Some(sibling) = cursor.next_sibling() {
                        next = Some(sibling);
                        break;
                    }
                    let Some(p) = cursor.parent() else {
                        break;
                    };
                    cursor = p;
                }
            }
            if omitted {
                continue;
            }
            if let Some(e) = ElementRef::wrap(node) {
                return Some(Visible::Element(e));
            }
            if let Some(text) = node.value().as_text() {
                return Some(Visible::Text(text));
            }
        }
    })
}

fn encode_html(items: &[HtmlBookmark]) -> Result<Vec<u8>, String> {
    use std::fmt::Write as _;
    if items.len() > MAX_ENTRIES {
        return Err("В одном HTML-файле можно сохранить до 5 000 закладок.".into());
    }
    let mut html = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n<TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
    );
    let mut seen = HashSet::new();
    for item in items {
        let url = canonical_url(&item.url).ok_or("Среди закладок есть недопустимый URL.")?;
        if !seen.insert(url.clone()) {
            continue;
        }
        let title = title_or_url(plain_title(item.title.chars()), &url);
        html.push_str("    <DT><A HREF=\"");
        push_escaped(&mut html, &url);
        html.push('"');
        if let Some(n) = item.added_at.filter(|n| *n <= MAX_DATE) {
            write!(html, " ADD_DATE=\"{n}\"").expect("string writes do not fail");
        }
        html.push('>');
        push_escaped(&mut html, &title);
        html.push_str("</A>\n");
        if html.len() + 8 > MAX_BYTES {
            return Err("Размер HTML-файла превысил 8 МиБ.".into());
        }
    }
    html.push_str("</DL>\n");
    Ok(html.into_bytes())
}

fn push_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}

/// Call this only with a path returned by a native Save chooser that authorizes replace.
/// Write a private temporary sibling, then publish the fully written/synced file.
pub fn write_export(path: &Path, bookmarks: &[HtmlBookmark]) -> Result<(), String> {
    validate_path(path)?;
    let data = encode_html(bookmarks)?;
    let parent = path
        .parent()
        .ok_or("Неверный путь для экспорта закладок.")?;
    let dir = fs::canonicalize(parent).map_err(|_| "Папка для экспорта закладок недоступна.")?;
    if !dir.is_dir() {
        return Err("Выберите существующую папку для экспорта.".into());
    }
    let target = dir.join(path.file_name().ok_or("Неверное имя файла закладок.")?);
    let before = destination(&target)?;
    let (temp, mut file) = Temp::create_in(&dir)?;
    file.write_all(&data)
        .and_then(|()| file.sync_all())
        .map_err(|_| "Не удалось сохранить HTML-файл закладок.")?;
    drop(file);
    match (before, destination(&target)?) {
        (Some(old), Some(new)) if same_snapshot(&old, &new) => {
            fs::rename(&temp.0, &target).map_err(|_| "Не удалось заменить выбранный HTML-файл.")?;
        }
        (None, None) => {
            // A competing writer cannot steal the newly selected name between check and publish.
            fs::hard_link(&temp.0, &target).map_err(
                |_| "Не удалось создать файл без перезаписи. Выберите другое имя или папку.",
            )?;
        }
        _ => return Err("Файл для экспорта изменился. Выберите его снова.".into()),
    }
    Ok(())
}

fn validate_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|p| matches!(p, Component::ParentDir))
    {
        return Err("Выберите полный путь к HTML-файлу.".into());
    }
    #[cfg(windows)]
    {
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or("Недопустимое имя HTML-файла.")?;
        let base = name
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let bad_prefix = matches!(path.components().next(),Some(Component::Prefix(p)) if
            matches!(p.kind(),std::path::Prefix::DeviceNS(_)|std::path::Prefix::Verbatim(_)));
        if bad_prefix
            || name.contains(':')
            || name.ends_with([' ', '.'])
            || matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || ["COM", "LPT"].iter().any(|p| {
                base.strip_prefix(p).is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            })
        {
            return Err("Недопустимое имя HTML-файла.".into());
        }
    }
    Ok(())
}

fn destination(path: &Path) -> Result<Option<Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        _ => Err("Для экспорта выберите обычный файл, а не папку или ссылку.".into()),
    }
}

fn same_snapshot(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if a.dev() != b.dev() || a.ino() != b.ino() {
            return false;
        }
    }
    a.len() == b.len()
        && a.modified().ok() == b.modified().ok()
        && a.created().ok() == b.created().ok()
}

struct Temp(PathBuf);
impl Temp {
    fn create_in(dir: &Path) -> Result<(Self, File), String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for _ in 0..16 {
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(
                ".rustle-export-{}-{now:x}-{id:x}.tmp",
                std::process::id()
            ));
            let mut opts = OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            match opts.open(&path) {
                Ok(f) => return Ok((Self(path), f)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(_) => break,
            }
        }
        Err("Не удалось создать временный файл для экспорта закладок.".into())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_utf8_entities_dates_and_folders_in_document_order() {
        let sample = "\u{feff}<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<DL><p>\n\
            <DT><A HREF=\"HTTPS://EXAMPLE.org:443/a?x=1&amp;y=2#here\" ADD_DATE=\"1712345678\">Книги &amp; <b>🦀</b></A>\n\
            <DT><H3>Nested folder</H3><DL><p>\n\
            <DT><A href=\"https://example.org/b\" add_date=\"invalid\">  B\n&nbsp; &#39;quote&#39;&nbsp; </A>\n\
            <DT><A href=\"https://example.org/blank\"><img src=\"https://invalid.example/never-request\"></A>\n\
            </DL><p></DL><p>";
        let result = parse_html(sample.as_bytes()).unwrap();
        assert_eq!(result.skipped, 0);
        assert_eq!(
            result.bookmarks,
            [
                HtmlBookmark {
                    url: "https://example.org/a?x=1&y=2#here".into(),
                    title: "Книги & 🦀".into(),
                    added_at: Some(1712345678)
                },
                HtmlBookmark {
                    url: "https://example.org/b".into(),
                    title: "B 'quote'".into(),
                    added_at: None
                },
                HtmlBookmark {
                    url: "https://example.org/blank".into(),
                    title: "https://example.org/blank".into(),
                    added_at: None
                },
            ]
        );
    }

    #[test]
    fn rejects_unsafe_or_ambiguous_urls_and_keeps_first_duplicate() {
        let sample = br#"<DL><DT><a href="https://example.org">first</a>
          <DT><a href="https://EXAMPLE.ORG:443/">dupe</a>
          <DT><a href="https://example.org/#second">distinct fragment</a>
          <DT><a href="javascript&#58;alert(42)">script</a>
          <DT><a href="file:///etc/passwd">file</a>
          <DT><a href="http://u:p@example.org/">userinfo</a>
          <DT><a href="https://@example.org/">empty userinfo</a>
          <DT><a href="//example.org">schemeless</a>
          <DT><a href="/p">relative</a>
          <DT><a href="https:example.org">missing slashes</a>
          <DT><a href="https:////example.org">ambiguous authority</a>
          <DT><a href="https://exa&#x09;mple.org">tab</a>
          <DT><a href="https://example.org\p">backslash</a>
          <DT><a>missing href</a>
          </DL>"#;
        let result = parse_html(sample).unwrap();
        assert_eq!(result.skipped, 11);
        assert_eq!(result.duplicates, 1);
        assert_eq!(result.bookmarks.len(), 2);
        assert_eq!(result.bookmarks[0].title, "first");
        assert_eq!(result.bookmarks[1].url, "https://example.org/#second");
    }

    #[test]
    fn ignores_scripts_hidden_content_foreign_markup_and_base_url() {
        let sample=br#"<base href="https://evil.invalid/">
            <script>const bait = '<a href="https://evil.invalid/script">bait</a>';</script>
            <style>/* <a href="https://evil.invalid/style">bait</a> */</style>
            <noscript><a href="https://evil.invalid/noscript">bait</a></noscript>
            <template><a href="https://evil.invalid/template">bait</a></template>
            <p hidden><a href="https://evil.invalid/hidden">bait</a></p>
            <svg><a href="https://evil.invalid/svg"><text>bait</text></a></svg>
            <a href="/trap">relative URLs are not resolved</a>
            <a href="https://valid.example/" onclick="bait()">Safe<script>bait()</script><i hidden>bait</i><b> title</b><img src="https://evil.invalid/img"></a>
        "#;
        let result = parse_html(sample).unwrap();
        assert_eq!(result.skipped, 1);
        assert_eq!(result.bookmarks.len(), 1);
        assert_eq!(result.bookmarks[0].title, "Safe title");
    }

    #[test]
    fn exports_inert_deterministic_html_and_reimports_identically() {
        let expected = vec![
            HtmlBookmark {
                url: "https://example.org/?q=a&z=b#frag".into(),
                title: "<b onload='x'>& \"raw\" 🦀</b>".into(),
                added_at: Some(1712345678),
            },
            HtmlBookmark {
                url: "http://localhost:8000/".into(),
                title: "Local".into(),
                added_at: None,
            },
        ];
        let out = encode_html(&expected).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.contains("q=a&amp;z=b"));
        assert!(text.contains("&lt;b onload=&#39;x&#39;&gt;&amp; &quot;raw&quot; 🦀&lt;/b&gt;"));
        assert!(!text.contains("<script"));
        let decoded = parse_html(&out).unwrap();
        assert_eq!(decoded.bookmarks, expected);
        assert_eq!(encode_html(&decoded.bookmarks).unwrap(), out);
        assert!(
            parse_html(&encode_html(&[]).unwrap())
                .unwrap()
                .bookmarks
                .is_empty()
        );
    }

    #[test]
    fn validates_utf8_controls_sizes_and_max_records() {
        assert!(parse_html(&[0xff]).is_err());
        assert!(parse_html(b"<a>\0</a>").is_err());
        assert!(parse_html(&vec![b' '; MAX_BYTES + 1]).is_err());
        assert!(parse_html("<a href=invalid>x</a>".repeat(MAX_ANCHORS + 1).as_bytes()).is_err());
        let many = (0..=MAX_ENTRIES)
            .map(|i| format!("<a href=https://example.org/{i}>x</a>"))
            .collect::<String>();
        assert!(parse_html(many.as_bytes()).is_err());
        let invalid_export = HtmlBookmark {
            url: "file:///no".into(),
            title: "test".into(),
            added_at: None,
        };
        assert!(encode_html(&[invalid_export]).is_err());
    }

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            Self::new_at(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
            )
        }

        fn new_at(now: u128) -> Self {
            // Keep all test artifacts in the checkout, independent of workstation TMPDIR.
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .find(|p| p.join("crates/rustle/Cargo.toml").is_file())
                .unwrap();
            let parent = workspace.join("target/rustle-bookmarks-tests");
            fs::create_dir_all(&parent).unwrap();
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            // Parallel tests may receive the same system clock reading.
            let dir = parent.join(format!("test-{}-{now:x}-{id:x}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fixtures_created_at_the_same_time_have_distinct_directories() {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..8).map(|_| scope.spawn(|| TestDir::new_at(0))).collect();
            let dirs: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
            let names: std::collections::HashSet<_> = dirs.iter().map(|dir| &dir.0).collect();
            assert_eq!(names.len(), dirs.len());
        });
    }

    #[test]
    fn selected_regular_file_export_import_replace_and_validation() {
        let scope = TestDir::new();
        let path = scope.0.join("bookmarks.html");
        let items = [HtmlBookmark {
            url: "https://example.org/".into(),
            title: "first".into(),
            added_at: None,
        }];
        write_export(&path, &items).unwrap();
        assert_eq!(read_import(&path).unwrap().bookmarks, items);
        let replaced = [HtmlBookmark {
            url: "https://example.org/".into(),
            title: "second".into(),
            added_at: None,
        }];
        write_export(&path, &replaced).unwrap();
        assert_eq!(read_import(&path).unwrap().bookmarks, replaced);
        assert_eq!(fs::read_dir(&scope.0).unwrap().count(), 1);
        assert!(read_import(&scope.0).is_err());
        assert!(write_export(&scope.0, &items).is_err());
        assert!(read_import(Path::new("relative.html")).is_err());
        assert!(write_export(&scope.0.join("../traversal.html"), &items).is_err());
    }
    #[test]
    fn immutable_file_choice_survives_replacement_and_respects_other_sqlite_window() {
        use crate::storage::{BrowserStore, ImportDecision};
        let dir = TestDir::new();
        let path = dir.0.join("pick.HTM");
        fs::write(
            &path,
            r#"<a href="https://example.test/a">A</a>
                  <a href="https://example.test/b">B</a><a href="file:///fixture">ignored</a>"#,
        )
        .unwrap();
        let mut first = BrowserStore::open(&dir.0).unwrap();
        let mut second = BrowserStore::open(&dir.0).unwrap();
        let input = read_import(&path).unwrap();
        let approved = first.preview_bookmarks(&input).unwrap();
        assert_eq!(approved.rows, [0, 1]);
        assert_eq!(approved.skipped, 1);
        assert!(second.list_bookmarks(4).unwrap().is_empty());
        fs::write(
            &path,
            r#"<a href="https://not-consented.test/changed">new file</a>"#,
        )
        .unwrap();
        second
            .upsert_bookmark("https://example.test/a", "Another window")
            .unwrap();
        let ImportDecision::Changed(fresh) = first.apply_bookmarks(&input, &approved).unwrap()
        else {
            panic!("old preview allowed a changed plan")
        };
        assert_eq!(fresh.rows, [1]);
        assert_eq!(fresh.duplicates, 1);
        assert_eq!(second.list_bookmarks(4).unwrap().len(), 1);
        assert!(matches!(
            first.apply_bookmarks(&input, &fresh),
            Ok(ImportDecision::Applied(1))
        ));
        let rows = second.list_bookmarks(4).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.title == "Another window"));
        assert!(
            rows.iter()
                .any(|r| r.title == "B" && r.url == "https://example.test/b")
        );
        let not_html = dir.0.join("wrong.txt");
        fs::write(&not_html, b"<a href='https://example.test/'>fixture</a>").unwrap();
        assert!(read_import(&not_html).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn selected_symlinks_are_not_read_or_overwritten() {
        let dir = TestDir::new();
        let actual = dir.0.join("actual.html");
        fs::write(&actual, b"sentinel").unwrap();
        let link = dir.0.join("link.html");
        std::os::unix::fs::symlink(&actual, &link).unwrap();
        assert!(read_import(&link).is_err());
        assert!(write_export(&link, &[]).is_err());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&actual).unwrap(), b"sentinel");
    }
}
