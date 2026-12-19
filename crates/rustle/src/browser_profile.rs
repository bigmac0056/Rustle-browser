//! Profiles are app-owned identities, never path strings supplied by a page.
use crate::{AppResult, storage, tabs::groups::group_name};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(any(target_os = "macos", test))]
use std::fs;
use std::{
    collections::HashSet,
    fmt::{self, Write},
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

const CATALOG: &str = "profiles.json";
const DEFAULT_NAME: &str = "Стандартный";
const MAX_CATALOG_BYTES: u64 = 16 * 1024;
const MAX_NAMED: usize = 8;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum ProfileId {
    #[default]
    Default,
    Named([u8; 16]),
}

impl ProfileId {
    pub fn parse(input: &str) -> Option<Self> {
        if input == "default" {
            return Some(Self::Default);
        }
        if input.len() != 36 {
            return None;
        }
        let mut value = [0; 16];
        let mut hex = 0;
        for (i, c) in input.bytes().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if c != b'-' {
                    return None;
                }
                continue;
            }
            let digit = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                _ => return None,
            };
            value[hex / 2] |= digit << (if hex % 2 == 0 { 4 } else { 0 });
            hex += 1;
        }
        (value != [0; 16]).then_some(Self::Named(value))
    }

    pub fn named(self) -> bool {
        matches!(self, Self::Named(_))
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Named(bytes) => {
                for (i, b) in bytes.iter().enumerate() {
                    if matches!(i, 4 | 6 | 8 | 10) {
                        f.write_char('-')?
                    }
                    write!(f, "{b:02x}")?;
                }
                Ok(())
            }
        }
    }
}

pub(crate) enum ProfileRequest {
    Create(String),
    Open(ProfileId),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum ProfileAction {
    BrowserProfile,
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Wire {
    Create {
        v: u8,
        action: ProfileAction,
        name: String,
    },
    Open {
        v: u8,
        action: ProfileAction,
        profile_id: String,
    },
}

impl ProfileRequest {
    pub fn decode(raw: &str) -> Option<Self> {
        match serde_json::from_str(raw).ok()? {
            Wire::Create {
                v: 1,
                action: ProfileAction::BrowserProfile,
                name,
            } => group_name(&name).map(Self::Create),
            Wire::Open {
                v: 1,
                action: ProfileAction::BrowserProfile,
                profile_id,
            } => ProfileId::parse(&profile_id).map(Self::Open),
            _ => None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CatalogRow {
    id: String,
    name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CatalogFile {
    v: u8,
    items: Vec<CatalogRow>,
}

pub(crate) struct Catalog {
    root: PathBuf,
    named: Vec<(ProfileId, String)>,
}

impl Catalog {
    pub fn load(root: PathBuf) -> AppResult<Self> {
        storage::check_directory(&root, false)?;
        let path = root.join(CATALOG);
        storage::check_file(&path)?;
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    root,
                    named: Vec::new(),
                });
            }
            Err(e) => return Err(e.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_CATALOG_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_CATALOG_BYTES {
            return Err("Недопустимый размер каталога профилей.".into());
        }
        let wire: CatalogFile = serde_json::from_slice(&bytes)?;
        if wire.v != 1 || wire.items.len() > MAX_NAMED {
            return Err("Недопустимый каталог профилей.".into());
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::from([DEFAULT_NAME.to_lowercase()]);
        let mut named = Vec::with_capacity(wire.items.len());
        for CatalogRow { id, name } in wire.items {
            let id = ProfileId::parse(&id)
                .filter(|id| id.named() && ids.insert(*id))
                .ok_or("Недопустимый идентификатор профиля.")?;
            if group_name(&name).as_deref() != Some(&name) || !names.insert(name.to_lowercase()) {
                return Err("Недопустимое или повторное имя профиля.".into());
            }
            named.push((id, name));
        }
        Ok(Self { root, named })
    }

    pub fn directory(&self, id: ProfileId) -> AppResult<PathBuf> {
        let dir = match id {
            ProfileId::Default => self.root.clone(),
            ProfileId::Named(_) if self.named.iter().any(|(listed, _)| *listed == id) => {
                self.named_path(id)
            }
            _ => return Err("Профиль не найден.".into()),
        };
        storage::check_directory(&dir, false)?;
        Ok(dir)
    }

    fn named_path(&self, id: ProfileId) -> PathBuf {
        self.root.join("profiles").join(format!("p-{id}"))
    }

    pub fn snapshot(&self, active: ProfileId) -> Value {
        let mut items = vec![json!({"id":"default","name":DEFAULT_NAME})];
        items.extend(
            self.named
                .iter()
                .map(|(id, name)| json!({"id":id.to_string(),"name":name})),
        );
        json!({"activeId":active.to_string(),"items":items})
    }

    pub fn creation_denial(&self, raw: &str) -> Option<&'static str> {
        let Some(name) = group_name(raw) else {
            return Some("Имя профиля: от 1 до 48 знаков.");
        };
        let lower = name.to_lowercase();
        if DEFAULT_NAME.to_lowercase() == lower
            || self.named.iter().any(|(_, n)| n.to_lowercase() == lower)
        {
            return Some("Профиль с таким именем уже есть.");
        }
        if self.named.len() >= MAX_NAMED {
            return Some("Достигнут предел профилей.");
        }
        None
    }

    pub fn create(&mut self, name: &str) -> AppResult<ProfileId> {
        #[cfg(target_os = "macos")]
        {
            self.create_for_id(
                name,
                ProfileId::Named(objc2_foundation::NSUUID::new().as_bytes()),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = name;
            Err("Именованные профили недоступны на этой платформе.".into())
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn create_for_id(&mut self, name: &str, id: ProfileId) -> AppResult<ProfileId> {
        if let Some(reason) = self.creation_denial(name) {
            return Err(reason.into());
        }
        let name = group_name(name).expect("validated name");
        if !id.named()
            || id == ProfileId::Named([0; 16])
            || self.named.iter().any(|(k, _)| *k == id)
        {
            return Err("Не удалось создать идентификатор профиля.".into());
        }
        storage::check_directory(&self.root.join("profiles"), true)?;
        let path = self.named_path(id);
        let directory = fs::DirBuilder::new();
        #[cfg(unix)]
        let directory = {
            use std::os::unix::fs::DirBuilderExt;
            let mut directory = directory;
            directory.mode(0o700);
            directory
        };
        // Do not adopt an unregistered or symlinked pre-existing directory.
        directory.create(&path)?;
        let mut items = self
            .named
            .iter()
            .map(|(id, name)| CatalogRow {
                id: id.to_string(),
                name: name.clone(),
            })
            .collect::<Vec<_>>();
        items.push(CatalogRow {
            id: id.to_string(),
            name: name.clone(),
        });
        let saved = serde_json::to_vec_pretty(&CatalogFile { v: 1, items })
            .map_err(io::Error::other)
            .and_then(|bytes| storage::save_private(&self.root, CATALOG, &bytes));
        if let Err(error) = saved {
            // Only this newly reserved empty directory, never user data.
            let _ = fs::remove_dir(&path);
            return Err(error.into());
        }
        self.named.push((id, name));
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = crate::paths::project_root().join("target").join(format!(
                "profile-catalog-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            storage::check_directory(&dir, true).unwrap();
            Self(dir)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn canonical_uuid_and_strict_requests_never_accept_paths() {
        let literal = "f2c92e25-1179-42fb-aec3-7f7f10114d7d";
        let id = ProfileId::parse(literal).unwrap();
        assert_eq!(id.to_string(), literal);
        assert_eq!(ProfileId::parse("default"), Some(ProfileId::Default));
        for raw in [
            "../default",
            "/tmp/a",
            "00000000-0000-0000-0000-000000000000",
            "F2c92e25-1179-42fb-aec3-7f7f10114d7d",
            "not-a-uuid",
        ] {
            assert!(ProfileId::parse(raw).is_none());
        }
        for raw in [
            r#"{"v":1,"action":"browserProfile","op":"open","profileId":"default","path":"/tmp/data"}"#,
            r#"{"v":1,"action":"browserProfile","op":"create","name":"A","name":"B"}"#,
            r#"{"v":1,"action":"browserProfile","op":"open","profileId":"/tmp/export"}"#,
            r#"{"v":1,"action":"browserProfile","op":"delete","profileId":"default"}"#,
            r#"{"v":2,"action":"browserProfile","op":"create","name":"A"}"#,
        ] {
            assert!(ProfileRequest::decode(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn catalog_keeps_old_profile_paths_and_never_adopts_unregistered_dirs() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("config.json"), b"legacy-marker").unwrap();
        let mut c = Catalog::load(fixture.0.clone()).unwrap();
        let first = ProfileId::Named([1; 16]);
        let second = ProfileId::Named([2; 16]);
        assert_eq!(c.directory(ProfileId::Default).unwrap(), fixture.0);
        assert!(c.directory(first).is_err());
        c.create_for_id("  Рабочий  ", first).unwrap();
        assert!(c.create_for_id("рабочий", second).is_err());
        let occupied = c.named_path(second);
        fs::create_dir(&occupied).unwrap();
        assert!(c.create_for_id("Учёба", second).is_err());
        assert!(c.directory(second).is_err());
        let restored = Catalog::load(fixture.0.clone()).unwrap();
        assert_eq!(restored.directory(first).unwrap(), c.named_path(first));
        assert_eq!(restored.snapshot(first)["items"][1]["name"], "Рабочий");
        assert_eq!(
            fs::read(fixture.0.join("config.json")).unwrap(),
            b"legacy-marker"
        );
    }

    #[test]
    fn two_named_roots_keep_database_settings_and_downloads_independent() {
        let fixture = Fixture::new();
        let mut c = Catalog::load(fixture.0.clone()).unwrap();
        let [a, b] = [ProfileId::Named([3; 16]), ProfileId::Named([4; 16])];
        c.create_for_id("Alpha", a).unwrap();
        c.create_for_id("Beta", b).unwrap();
        let [dir_a, dir_b] = [c.directory(a).unwrap(), c.directory(b).unwrap()];
        let mut first = storage::BrowserStore::open(&dir_a).unwrap();
        let second = storage::BrowserStore::open(&dir_b).unwrap();
        first
            .upsert_bookmark("https://profile.test/a", "A only")
            .unwrap();
        first
            .record_visit("https://profile.test/a", "A only")
            .unwrap();
        first.set_adblock_disabled("profile.test", true).unwrap();
        let config = storage::Config {
            adblock_network: false,
            ..Default::default()
        };
        config.save(&dir_a).unwrap();
        let mut spaces = storage::WindowSpaces::default();
        spaces.rows[0].session.tabs.push(storage::SessionTab {
            url: Some("https://profile.test/a".into()),
            ..Default::default()
        });
        spaces.rows[0].session.active = Some(0);
        first.save_window_spaces(1, &spaces, None).unwrap();
        assert_eq!(first.load_window_spaces(1).unwrap(), spaces);
        assert_eq!(
            second.load_window_spaces(1).unwrap(),
            storage::WindowSpaces::default()
        );
        assert_eq!(first.list_bookmarks(10).unwrap().len(), 1);
        assert!(second.list_bookmarks(10).unwrap().is_empty());
        assert_eq!(first.list_history(10).unwrap().len(), 1);
        assert!(second.list_history(10).unwrap().is_empty());
        assert!(!second.adblock_disabled("profile.test").unwrap());
        assert!(storage::Config::load(&dir_b).adblock_network);
        assert!(!fixture.0.join("browser.sqlite3").exists());
        let key = crate::tabs::ViewKey {
            id: 1,
            generation: 1,
        };
        let mut first =
            crate::downloads::Downloads::new(crate::paths::download_base(&dir_a, a.named()));
        let mut second =
            crate::downloads::Downloads::new(crate::paths::download_base(&dir_b, b.named()));
        let mut path_a = PathBuf::new();
        let mut path_b = PathBuf::new();
        let url = "http://127.0.0.1/fake-download";
        assert!(first.start(key, url, &mut path_a));
        assert!(second.start(key, url, &mut path_b));
        assert!(path_a.starts_with(dir_a.join("downloads")));
        assert!(path_b.starts_with(dir_b.join("downloads")));
    }

    #[test]
    fn failed_catalog_write_keeps_existing_data_and_cleans_only_uncommitted_empty_root() {
        let fixture = Fixture::new();
        let mut c = Catalog::load(fixture.0.clone()).unwrap();
        let id = ProfileId::Named([7; 16]);
        fs::create_dir(fixture.0.join(CATALOG)).unwrap();
        assert!(c.create_for_id("Fail safely", id).is_err());
        assert!(c.directory(id).is_err());
        assert!(!c.named_path(id).exists());
        assert!(fixture.0.join(CATALOG).is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn registered_profile_with_replaced_symlink_is_rejected() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let mut c = Catalog::load(fixture.0.clone()).unwrap();
        let id = ProfileId::Named([8; 16]);
        c.create_for_id("Will reject alias", id).unwrap();
        let dir = c.directory(id).unwrap();
        fs::remove_dir(&dir).unwrap();
        symlink(&fixture.0, &dir).unwrap();
        assert!(c.directory(id).is_err());
        assert_eq!(c.directory(ProfileId::Default).unwrap(), fixture.0);
    }

    #[test]
    fn malformed_catalog_is_not_rewritten_or_treated_as_default_data() {
        let fixture = Fixture::new();
        let path = fixture.0.join(CATALOG);
        let invalid = br#"{"v":1,"items":[{"id":"default","name":"Default"}]}"#;
        fs::write(&path, invalid).unwrap();
        assert!(Catalog::load(fixture.0.clone()).is_err());
        assert_eq!(fs::read(path).unwrap(), invalid);
    }
}
