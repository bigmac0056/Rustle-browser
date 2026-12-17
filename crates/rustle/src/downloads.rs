//! Project-local destinations. Wry requires a path which does not already exist.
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
#[derive(PartialEq, Eq)]
enum State {
    Active,
    Done,
    Failed,
    Unclear,
}
pub struct Downloads {
    entries: VecDeque<Entry>,
    serial: u64,
    root: PathBuf,
}
pub fn project_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}
fn directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(path)?.file_type().is_dir() =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}
impl Downloads {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            serial: 0,
            root: project_root().join(".stage2-local"),
        }
    }
    pub fn start(&mut self, key: ViewKey, url: &str, destination: &mut PathBuf) -> bool {
        if !super::backend::is_network(url) {
            return false;
        }
        if self.entries.len() >= LIMIT {
            if let Some(i) = self.entries.iter().position(|e| e.state != State::Active) {
                self.entries.remove(i);
            } else {
                return false;
            }
        }
        let root = &self.root;
        let name = safe_download_name(url);
        let result = (|| -> io::Result<PathBuf> {
            directory(root)?;
            let dir = root.join("downloads");
            directory(&dir)?;
            for _ in 0..100_000 {
                self.serial += 1;
                let folder = dir.join(format!("item-{:06}", self.serial));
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
            e.state = if success
                && fs::symlink_metadata(&e.path).is_ok_and(|m| m.file_type().is_file())
            {
                State::Done
            } else {
                State::Failed
            };
        }
    }
    pub fn rows(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| {
                format!(
                    "{} — {}",
                    e.name,
                    match e.state {
                        State::Active => "загружается",
                        State::Done => "готово",
                        State::Failed => "ошибка",
                        State::Unclear => "статус неоднозначен",
                    }
                )
            })
            .collect()
    }
    pub fn matches_file(&self, url: &str, expected: &[u8]) -> bool {
        self.entries.iter().any(|entry| {
            entry.url == url
                && entry.state == State::Done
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
    pub fn done(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state == State::Done)
            .count()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_names_never_overwrite_and_false_completion_never_passes() {
        let root = project_root().join("target").join(format!(
            "rustle-download-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        let mut downloads = Downloads {
            root: root.clone(),
            ..Downloads::new()
        };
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
        assert_eq!(downloads.done(), 1);
        assert_eq!(fs::read(first).unwrap(), b"original");
        assert!(downloads.rows()[0].contains("ошибка"));
        fs::remove_dir_all(root).unwrap();
    }
}
