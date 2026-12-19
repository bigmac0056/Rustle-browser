//! Offline rehearsal for a dedicated synthetic Mac directory. No browser event
//! loop, network transport, credentials or user-profile stores are started.
use crate::{
    AppResult, paths,
    storage::{
        self, BrowserStore, Config, SavedSpace, Session, SessionTab, SitePrefs, WindowSpaces,
    },
};
use rustle_core::TabPlacement;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

const PREFIX: &str = "qa-release-upgrade-";
const MARKER: &str = ".rustle-release-upgrade-v1";
const MARKER_BYTES: &[u8] = b"Rustle offline upgrade fixture v1\n";
const SENTINEL: &str = "fixture-sentinel.txt";
const SENTINEL_BYTES: &[u8] = b"Synthetic Rustle state, no external data.\n";
const DATABASE: &str = "browser.sqlite3";
const CONFIG: &str = "config.json";
const FIXTURE_URL: &str = "https://release-fixture.invalid/state";
const OTHER_URL: &str = "https://release-fixture.invalid/other";
const CLOSED_URL: &str = "https://release-fixture.invalid/closed";

#[allow(unsafe_code)]
fn owner_uid() -> u32 {
    // SAFETY: Darwin geteuid(2) is a process-local, infallible scalar getter.
    unsafe extern "C" {
        safe fn geteuid() -> u32;
    }
    geteuid()
}

pub(crate) fn run(path: &Path, phase: &str) -> AppResult<()> {
    let seed = match phase {
        "seed" => true,
        "verify" => false,
        _ => return Err("Expected seed or verify.".into()),
    };
    let protected = paths::packaged_state_dir()?;
    let uid = owner_uid();
    checked_path(path, &protected, uid)?;
    if seed {
        paths::release_qa_dir(path)?;
        require_private_directory(path, uid)?;
        seed_fixture(path)?;
    }
    verify_fixture(path, uid)?;
    println!("PASS release state smoke {phase}: synthetic config, SQLite and file markers");
    Ok(())
}

fn checked_path(path: &Path, protected: &Path, uid: u32) -> AppResult<()> {
    let valid_name = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.starts_with(PREFIX)
            && n.len() > PREFIX.len()
            && n.len() <= 80
            && n.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    if uid == 0
        || !valid_name
        || !path.is_absolute()
        || path.components().any(|part| match part {
            Component::ParentDir => true,
            Component::Normal(name) => name.eq_ignore_ascii_case(".stage3-local"),
            _ => false,
        })
    {
        return Err("Release replay requires an absolute qa-release-upgrade-* directory under the current user.".into());
    }
    let parent = path
        .parent()
        .ok_or("Missing release replay parent directory.")?;
    storage::check_directory(parent, false)?;
    let meta = fs::symlink_metadata(parent)?;
    if meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(
            "Release replay parent must be current-user-owned and not writable by others.".into(),
        );
    }
    if path.starts_with(protected)
        || protected.starts_with(path)
        || overlaps_existing(path, protected)?
    {
        return Err("Release replay must be outside the normal Rustle profile.".into());
    }
    Ok(())
}

fn overlaps_existing(path: &Path, protected: &Path) -> io::Result<bool> {
    let protected = match fs::metadata(protected) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    // Detect existing path aliases on case-insensitive volumes without opening
    // or enumerating the actual profile.
    for part in path.ancestors() {
        match fs::metadata(part) {
            Ok(meta) if (meta.dev(), meta.ino()) == (protected.dev(), protected.ino()) => {
                return Ok(true);
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

fn require_private_directory(path: &Path, uid: u32) -> AppResult<()> {
    storage::check_directory(path, false)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err("Release replay root must be a private current-user-owned directory.".into());
    }
    Ok(())
}

fn fixture_file(path: &Path, uid: u32, limit: u64) -> AppResult<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file()
        || meta.nlink() != 1
        || meta.uid() != uid
        || meta.mode() & 0o077 != 0
        || meta.len() == 0
        || meta.len() > limit
    {
        return Err("Invalid release replay file.".into());
    }
    Ok(meta)
}

fn verify_bytes(path: &Path, uid: u32, bytes: &[u8]) -> AppResult<()> {
    if fixture_file(path, uid, bytes.len() as u64)?.len() != bytes.len() as u64 {
        return Err("Unexpected release replay marker length.".into());
    }
    let mut actual = Vec::new();
    File::open(path)?
        .take(bytes.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    if actual != bytes {
        return Err("Release replay marker does not match.".into());
    }
    Ok(())
}

fn create_bytes(path: &Path, bytes: &[u8]) -> AppResult<()> {
    let mut file = storage::create_private_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn fixture_config() -> Config {
    Config {
        inactivity_seconds: 321,
        placement: TabPlacement::Right,
        adblock_scriptlets: true,
        adblock_youtube: false,
        ..Config::default()
    }
}

fn fixture_tabs() -> WindowSpaces {
    let primary = SessionTab {
        url: Some(FIXTURE_URL.to_owned()),
        title: "Release fixture tab".to_owned(),
        scroll_x: 11.,
        scroll_y: 42.,
        pinned: true,
        ..SessionTab::default()
    };
    let secondary = SessionTab {
        url: Some(OTHER_URL.to_owned()),
        title: "Release fixture second tab".to_owned(),
        ..SessionTab::default()
    };
    let mut spaces = WindowSpaces::default();
    spaces.rows[0].session = Session {
        tabs: vec![primary, secondary.clone()],
        active: Some(1),
        closed: vec![SessionTab {
            url: Some(CLOSED_URL.to_owned()),
            title: "Release fixture closed tab".to_owned(),
            ..SessionTab::default()
        }],
        ..Session::default()
    };
    spaces.rows.push(SavedSpace {
        id: 2,
        name: "Release fixture space".to_owned(),
        session: Session {
            tabs: vec![secondary],
            active: Some(0),
            ..Session::default()
        },
    });
    spaces.next_id = 3;
    spaces
}

fn fixture_site() -> SitePrefs {
    SitePrefs {
        zoom_percent: 130,
        keep_loaded: true,
    }
}

fn seed_fixture(path: &Path) -> AppResult<()> {
    // Reserve the fresh directory first. A partial seed is not retryable in
    // place and cannot pass verify; the caller can choose a different name.
    create_bytes(&path.join(MARKER), MARKER_BYTES)?;
    create_bytes(&path.join(SENTINEL), SENTINEL_BYTES)?;
    fixture_config().save(path)?;
    let mut db = BrowserStore::open(path)?;
    db.upsert_bookmark(FIXTURE_URL, "Release fixture bookmark")?;
    db.record_visit(OTHER_URL, "Release fixture history")?;
    db.set_site(FIXTURE_URL, fixture_site())?;
    db.save_window_spaces(
        storage::FIRST_SESSION_WINDOW,
        &fixture_tabs(),
        Some(TabPlacement::Left),
    )?;
    Ok(())
}

fn verify_fixture(path: &Path, uid: u32) -> AppResult<()> {
    require_private_directory(path, uid)?;
    verify_bytes(&path.join(MARKER), uid, MARKER_BYTES)?;
    if fs::read_dir(path)?.try_fold(false, |invalid, item| {
        let name = item?.file_name();
        Ok::<_, io::Error>(
            invalid
                || ![MARKER, SENTINEL, DATABASE, CONFIG]
                    .iter()
                    .any(|allowed| name == *allowed),
        )
    })? {
        return Err("Unexpected contents in release replay directory.".into());
    }
    verify_bytes(&path.join(SENTINEL), uid, SENTINEL_BYTES)?;
    fixture_file(&path.join(CONFIG), uid, 32 * 1024)?;
    let db_path = path.join(DATABASE);
    fixture_file(&db_path, uid, 4 * 1024 * 1024)?;
    let mut header = [0; 20];
    File::open(db_path)?.read_exact(&mut header)?;
    // SQLite file format bytes 18 and 19 are 1 in rollback-journal format.
    // Reject WAL mode here to ensure verification cannot create shared state.
    if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
        return Err("Unexpected release replay SQLite header.".into());
    }
    if Config::load(path) != fixture_config() {
        return Err("Synthetic release configuration changed.".into());
    }
    let db = BrowserStore::open_release_fixture_readonly(path)?;
    let bookmark = db.list_bookmarks(3)?;
    let history = db.list_history(3)?;
    let window = storage::FIRST_SESSION_WINDOW;
    if !matches!(bookmark.as_slice(), [row] if row.url == FIXTURE_URL && row.title == "Release fixture bookmark" && row.created_at_ms > 0)
        || !matches!(history.as_slice(), [row] if row.url == OTHER_URL && row.title == "Release fixture history" && row.visited_at_ms > 0)
        || db.site(FIXTURE_URL)? != fixture_site()
        || db.restore_windows()? != [window]
        || db.window_placement(window)? != Some(TabPlacement::Left)
        || db.load_window_spaces(window)? != fixture_tabs()
    {
        return Err("Synthetic release SQLite state changed.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        os::unix::fs::{DirBuilderExt, symlink},
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Parent(PathBuf);

    impl Parent {
        fn fresh() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
            let ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let parent = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "rustle-release-test-{}-{ns}-{nonce}",
                std::process::id()
            ));
            fs::DirBuilder::new().mode(0o700).create(&parent).unwrap();
            Self(parent)
        }

        fn root(&self) -> PathBuf {
            self.0.join("qa-release-upgrade-state")
        }
    }

    impl Drop for Parent {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot(dir: &Path) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|item| {
                let item = item.unwrap();
                (item.file_name(), fs::read(item.path()).unwrap())
            })
            .collect()
    }

    #[test]
    fn isolated_seed_then_verify_reads_identical_bytes_and_refuses_reseed() {
        let parent = Parent::fresh();
        let path = parent.root();
        assert!(run(&path, "unknown").is_err());
        assert!(!path.exists());
        run(&path, "seed").unwrap();
        let seeded = snapshot(&path);
        assert_eq!(seeded.len(), 4);
        assert_eq!(seeded[std::ffi::OsStr::new(MARKER)], MARKER_BYTES);
        run(&path, "verify").unwrap();
        assert!(run(&path, "seed").is_err());
        assert!(paths::release_qa_dir(&path).is_err());
        assert_eq!(snapshot(&path), seeded);
    }

    #[test]
    fn missing_corrupt_or_linked_markers_never_advance_to_sqlite() {
        let parent = Parent::fresh();
        let path = parent.root();
        assert!(run(&path, "verify").is_err());
        assert!(!path.exists());
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        assert!(run(&path, "verify").is_err());
        assert!(fs::read_dir(&path).unwrap().next().is_none());

        let sentinel = parent.0.join("outside-marker");
        create_bytes(&sentinel, MARKER_BYTES).unwrap();
        let marker = path.join(MARKER);
        symlink(&sentinel, &marker).unwrap();
        assert!(run(&path, "verify").is_err());
        fs::remove_file(&marker).unwrap();
        fs::hard_link(&sentinel, &marker).unwrap();
        assert!(run(&path, "verify").is_err());
        fs::remove_file(&marker).unwrap();
        create_bytes(&marker, b"broken release marker").unwrap();
        assert!(run(&path, "verify").is_err());
        assert!(!path.join(DATABASE).exists());
        assert_eq!(fs::read(marker).unwrap(), b"broken release marker");
        assert_eq!(fs::read(sentinel).unwrap(), MARKER_BYTES);
    }

    #[test]
    fn profile_overlap_and_path_aliases_are_not_replay_inputs() {
        let parent = Parent::fresh();
        let ordinary = parent.0.join("normal-profile");
        fs::DirBuilder::new().mode(0o700).create(&ordinary).unwrap();
        let nested = ordinary.join("qa-release-upgrade-invalid");
        assert!(checked_path(&nested, &ordinary, owner_uid()).is_err());
        let alias = parent.0.join("alias");
        symlink(&ordinary, &alias).unwrap();
        assert!(run(&alias.join("qa-release-upgrade-passthrough"), "seed").is_err());
        assert!(run(Path::new("qa-release-upgrade-relative"), "seed").is_err());
        assert!(run(&parent.0.join("qa-release-ordinary"), "seed").is_err());
        assert!(run(&parent.0.join("../qa-release-upgrade-escape"), "seed").is_err());
        let wrong_root = parent.root();
        symlink(&ordinary, &wrong_root).unwrap();
        assert!(run(&wrong_root, "seed").is_err());
        assert!(run(&wrong_root, "verify").is_err());
        assert!(!nested.exists());
        assert!(fs::read_dir(ordinary).unwrap().next().is_none());
    }

    #[test]
    fn corrupt_config_and_newer_database_are_refused_without_changes() {
        let parent = Parent::fresh();
        let path = parent.root();
        run(&path, "seed").unwrap();
        let file = path.join(CONFIG);
        fs::write(&file, b"{}").unwrap();
        let corrupt = snapshot(&path);
        assert!(run(&path, "verify").is_err());
        assert_eq!(snapshot(&path), corrupt);
        fixture_config().save(&path).unwrap();

        let db = rusqlite::Connection::open(path.join(DATABASE)).unwrap();
        db.pragma_update(None, "user_version", 9999).unwrap();
        drop(db);
        let newer = snapshot(&path);
        assert!(run(&path, "verify").is_err());
        assert_eq!(snapshot(&path), newer);
    }
}
