//! Per-transfer staging. Wry requires a path which does not already exist.
//! Atomically reserve a private directory rather than racing a filename check.
use crate::tabs::ViewKey;
use rustle_core::safe_download_name;
use std::{
    collections::VecDeque,
    fs, io,
    path::{Path, PathBuf},
};

pub const LIMIT: usize = 100;

struct Entry {
    key: ViewKey,
    url: String,
    path: PathBuf,
    name: String,
    state: State,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Active,
    Done(u64),
    Unavailable,
    Failed,
    Unclear,
}

fn file_size(path: &Path) -> Option<u64> {
    crate::storage::check_directory(path.parent()?, false).ok()?;
    let metadata = fs::symlink_metadata(path).ok()?;
    metadata.is_file().then_some(metadata.len())
}
/// Counts tracked records in one window, not files on disk or profile totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DownloadSummary {
    pub active: usize,
    pub done: usize,
    pub failed: usize,
    pub unclear: usize,
}
impl DownloadSummary {
    pub fn label(self) -> String {
        format!(
            "Загружается: {} · Готово: {} · Ошибки: {} · Неоднозначно: {}",
            self.active, self.done, self.failed, self.unclear
        )
    }
}

pub struct Downloads {
    entries: VecDeque<Entry>,
    serial: u64,
    directory: PathBuf,
    flatten: bool,
}
// Link on the same volume to publish without overwriting even a racing
// download or a dangling symlink. If linking fails, keep the staged file
// and report its actual path in the menu.
fn publish(path: &Path, dir: &Path) -> io::Result<PathBuf> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for n in 0..100_000 {
        let name = if n == 0 {
            format!("{stem}{ext}")
        } else {
            format!("{stem} ({n}){ext}")
        };
        let dest = dir.join(name);
        match fs::hard_link(path, &dest) {
            Ok(()) => {
                if fs::remove_file(path).is_ok()
                    && let Some(folder) = path.parent()
                {
                    let _ = fs::remove_dir(folder);
                }
                return Ok(dest);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free download name"))
}

// Only native downloads accept blob URLs. This does not relax navigation.
fn download_source(url: &str) -> bool {
    super::backend::is_network(url)
        || url
            .strip_prefix("blob:")
            .is_some_and(super::backend::is_network)
}
#[test]
fn blob_download_requires_web_origin() {
    assert!(download_source("blob:https://example.org/123"));
    for url in [
        "blob:file:///tmp/test",
        "blob:null/test",
        "blob:https://user@example.org/test",
        "data:text/plain,abc",
    ] {
        assert!(!download_source(url))
    }
}

impl Downloads {
    pub(crate) fn output_dir(&self) -> PathBuf {
        self.directory.clone()
    }

    pub fn new(root: PathBuf) -> Self {
        Self {
            entries: VecDeque::new(),
            serial: 0,
            directory: root.join("downloads"),
            flatten: false,
        }
    }
    #[cfg(target_os = "macos")]
    pub fn with_flat_layout(mut self) -> Self {
        self.flatten = true;
        self
    }

    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    pub fn into_system_downloads(mut self) -> Self {
        use objc2_foundation::{NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask};
        let urls = NSFileManager::defaultManager().URLsForDirectory_inDomains(
            NSSearchPathDirectory::DownloadsDirectory,
            NSSearchPathDomainMask::UserDomainMask,
        );
        if let Some(path) = urls.firstObject().and_then(|url| url.path()) {
            let dir = PathBuf::from(path.to_string());
            if dir.is_absolute() && dir.parent().is_some() {
                self.directory = dir;
                return self.with_flat_layout();
            }
        }
        self
    }

    pub fn start(&mut self, key: ViewKey, url: &str, destination: &mut PathBuf) -> bool {
        if !download_source(url) {
            return false;
        }
        if self.entries.len() >= LIMIT {
            if let Some(i) = self.entries.iter().position(|e| e.state != State::Active) {
                self.entries.remove(i);
            } else {
                return false;
            }
        }
        let dir = &self.directory;
        // WebKit may supply a better name than the last URL component.
        // Never accept its directory or skip our filename sanitizer.
        let name = destination
            .file_name()
            .filter(|_| self.flatten)
            .and_then(|name| url::Url::from_file_path(dir.join(name)).ok())
            .map(|file| safe_download_name(file.as_str()))
            .unwrap_or_else(|| safe_download_name(url));
        let result = (|| -> io::Result<PathBuf> {
            crate::storage::check_directory(dir, true)?;
            for _ in 0..100_000 {
                self.serial += 1;
                let prefix = if self.flatten { "Rustle" } else { "item" };
                let folder = dir.join(format!("{prefix}-{:06}", self.serial));
                match fs::create_dir(&folder) {
                    Ok(()) => return Ok(folder.join(&name)),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(io::Error::other("no free download slot"))
        })();
        let label = format!("#{} · {}", self.serial, name);
        let (path, state) = match result {
            Ok(p) => {
                destination.clone_from(&p);
                (p, State::Active)
            }
            Err(_) => (PathBuf::new(), State::Failed),
        };
        let allowed = state == State::Active;
        self.entries.push_front(Entry {
            key,
            url: url.to_owned(),
            name: label,
            path,
            state,
        });
        allowed
    }
    pub fn finish(&mut self, key: ViewKey, url: &str, path: Option<&Path>, success: bool) {
        let candidates: Vec<_> = self
            .entries
            .iter_mut()
            .filter(|e| {
                e.state == State::Active
                    && e.key == key
                    && e.url == url
                    && path.is_none_or(|p| p == e.path)
            })
            .collect();
        if candidates.len() > 1 {
            // WK doesn't report paths on macOS. Never attribute a concurrent same-URL callback to the wrong file.
            for entry in candidates {
                entry.state = State::Unclear;
            }
        } else if let Some(e) = candidates.into_iter().next() {
            e.state = if success {
                file_size(&e.path).map_or(State::Failed, |size| {
                    if self.flatten
                        && let Ok(path) = publish(&e.path, &self.directory)
                    {
                        e.path = path;
                    }
                    State::Done(size)
                })
            } else {
                if self.flatten
                    && let Some(folder) = e.path.parent()
                {
                    let _ = fs::remove_dir(folder);
                }
                State::Failed
            };
        }
    }
    /// Recheck completed transfers on explicit request, not on every tabs update.
    /// Only the native menu receives paths. The shell gets the four counts.
    pub fn menu_snapshot(&mut self) -> (DownloadSummary, Vec<String>) {
        let rows = self
            .entries
            .iter_mut()
            .map(|e| {
                let status = match e.state {
                    State::Active => "Загружается",
                    State::Done(bytes) if file_size(&e.path) == Some(bytes) => {
                        return format!("Сохранено · {bytes} Б — {}", e.path.display());
                    }
                    State::Done(_) | State::Unavailable => {
                        // Creating a different file later must not restore a successful status.
                        e.state = State::Unavailable;
                        "Файл изменён или недоступен"
                    }
                    State::Failed => "Ошибка или отмена загрузки",
                    State::Unclear => "Результат не подтверждён",
                };
                format!("{status} — {}", e.name)
            })
            .collect();
        (self.summary(), rows)
    }
    pub fn matches_file(&self, url: &str, expected: &[u8]) -> bool {
        self.entries.iter().any(|entry| {
            entry.url == url
                && entry.state == State::Done(expected.len() as u64)
                && fs::symlink_metadata(&entry.path)
                    .is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64)
                && fs::read(&entry.path).is_ok_and(|b| b == expected)
        })
    }
    pub fn is_transfer_active(&self, key: ViewKey) -> bool {
        self.entries
            .iter()
            .any(|e| e.key == key && e.state == State::Active)
    }
    pub fn view_closed(&mut self, key: ViewKey) {
        for e in self
            .entries
            .iter_mut()
            .filter(|e| e.key == key && e.state == State::Active)
        {
            e.state = State::Unclear;
        }
    }
    pub fn summary(&self) -> DownloadSummary {
        let mut summary = DownloadSummary::default();
        for entry in &self.entries {
            match entry.state {
                State::Active => summary.active += 1,
                State::Done(_) => summary.done += 1,
                State::Failed => summary.failed += 1,
                State::Unclear | State::Unavailable => summary.unclear += 1,
            }
        }
        summary
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture_root() -> PathBuf {
        // Make Darwin's default /var alias canonical before applying the same
        // non-symlink path checks used by the actual download journal.
        std::env::temp_dir().canonicalize().unwrap().join(format!(
            "rustle-download-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn system_downloads_publish_only_completed_files_and_preserve_duplicates() {
        let root = fixture_root();
        let mut d = Downloads::new(root.clone());
        d.flatten = true;
        let key = ViewKey {
            id: 1,
            generation: 1,
        };
        let url = "https://example.test/download";
        for n in 0..3 {
            let mut path = root.join("ignored/report.pdf");
            assert!(d.start(key, url, &mut path));
            assert!(path.starts_with(&d.directory));
            assert_eq!(path.file_name().unwrap(), "report.pdf");
            if n < 2 {
                fs::write(&path, [n]).unwrap();
            }
            d.finish(key, url, None, n < 2);
            assert!(!path.parent().unwrap().exists());
        }
        assert_eq!(fs::read(d.directory.join("report.pdf")).unwrap(), [0]);
        assert_eq!(fs::read(d.directory.join("report (1).pdf")).unwrap(), [1]);
        assert_eq!(d.menu_snapshot().0.done, 2);
        assert_eq!(d.summary().failed, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn duplicate_names_never_overwrite_and_false_completion_never_passes() {
        let root = fixture_root();
        let mut downloads = Downloads::new(root.clone());
        let url = "http://127.0.0.1/file.txt";
        let key = ViewKey {
            id: 1,
            generation: 1,
        };
        let mut first = PathBuf::new();
        assert!(downloads.start(key, url, &mut first));
        assert!(!first.exists());
        fs::write(&first, b"original").unwrap();
        downloads.finish(key, url, None, true);
        let mut second = PathBuf::new();
        assert!(downloads.start(key, url, &mut second));
        assert_ne!(first, second);
        assert!(!second.exists());
        downloads.finish(key, url, None, false);
        assert_eq!(downloads.summary().done, 1);
        assert_eq!(fs::read(first).unwrap(), b"original");
        assert!(downloads.menu_snapshot().1[0].starts_with("Ошибка"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn summary_distinguishes_all_outcomes_and_never_exports_file_metadata() {
        let root = fixture_root();
        let mut a = Downloads::new(root.clone());
        let mut b = Downloads::new(root.clone());
        let key = ViewKey {
            id: 1,
            generation: 1,
        };
        let other_generation = ViewKey {
            generation: 2,
            ..key
        };
        let url = "http://127.0.0.1/demo.txt";
        let mut dest = PathBuf::new();
        assert!(a.start(key, url, &mut dest));
        let first = dest.clone();
        fs::write(&first, b"test-only fixture").unwrap();
        a.finish(key, url, Some(&first), true);
        assert!(a.start(key, url, &mut dest));
        // A reported success without a regular file is still a failure.
        a.finish(key, url, Some(&dest), true);
        assert!(a.start(key, url, &mut dest));
        assert!(a.start(key, url, &mut dest));
        // With no path, a success callback cannot tell these two apart.
        a.finish(key, url, None, true);
        assert!(a.start(other_generation, url, &mut dest));
        assert_eq!(
            serde_json::to_value(a.summary()).unwrap(),
            serde_json::json!({"active":1,"done":1,"failed":1,"unclear":2})
        );
        let before = a.summary();
        assert!(b.start(key, url, &mut dest));
        b.view_closed(key);
        b.finish(key, url, Some(&dest), false);
        assert_eq!(b.summary().unclear, 1);
        assert_eq!(b.summary().active, 0);
        assert_eq!(b.summary().done, 0);
        assert_eq!(a.summary(), before);
        a.view_closed(key);
        assert_eq!(a.summary(), before, "different renderer generation");
        assert!(
            a.menu_snapshot()
                .1
                .iter()
                .any(|row| row.starts_with("Результат не подтверждён — "))
        );
        assert!(a.matches_file(url, b"test-only fixture"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_menu_rechecks_paths_and_sizes_without_exporting_file_details() {
        let root = fixture_root();
        let mut downloads = Downloads::new(root.clone());
        let key = ViewKey {
            id: 1,
            generation: 1,
        };
        let url = "https://example.test/report.pdf?private-query";
        let mut path = PathBuf::new();
        for _ in 0..2 {
            assert!(downloads.start(key, url, &mut path));
            fs::write(&path, b"test").unwrap();
            downloads.finish(key, url, Some(&path), true);
        }
        let (summary, rows) = downloads.menu_snapshot();
        assert_eq!(summary.done, 2);
        assert!(rows[0].contains(&path.display().to_string()));
        assert!(rows[0].contains("4 Б"));
        assert_ne!(rows[0], rows[1]);
        assert!(!rows[0].contains("private-query"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("report"));
        fs::remove_file(&path).unwrap();
        fs::write(&downloads.entries[1].path, b"changed").unwrap();
        let (summary, rows) = downloads.menu_snapshot();
        assert_eq!((summary.done, summary.unclear), (0, 2));
        assert!(rows.iter().all(|row| row.contains("недоступен")));
        assert_eq!(downloads.summary(), summary);
        fs::write(&path, b"test").unwrap();
        assert_eq!(downloads.menu_snapshot().0, summary);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bounded_journal_does_not_turn_rejected_starts_into_active_rows() {
        let root = fixture_root();
        let mut d = Downloads::new(root.clone());
        let url = "http://127.0.0.1/quiet.bin";
        let key = ViewKey {
            id: 1,
            generation: 1,
        };
        let mut path = PathBuf::new();
        assert!(!d.start(key, "about:blank", &mut path));
        assert_eq!(d.summary(), DownloadSummary::default());
        for _ in 0..LIMIT {
            assert!(d.start(key, url, &mut path));
        }
        let keep = path.clone();
        assert!(!d.start(key, url, &mut path));
        assert_eq!(path, keep);
        assert_eq!(d.summary().active, LIMIT);
        d.finish(key, url, Some(&path), false);
        assert_eq!(d.summary().failed, 1);
        assert!(d.start(key, url, &mut path));
        assert_eq!(
            d.summary(),
            DownloadSummary {
                active: LIMIT,
                ..DownloadSummary::default()
            }
        );
        fs::remove_dir_all(root).unwrap();
    }
}
