//! Project-local preferences, normal-mode tabs, bookmarks and history. No document or credential storage.
use crate::tabs::groups::{
    Color, Group, MAX_GROUPS, NORMAL_END, contiguous_memberships, group_name,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use rustle_core::TabPlacement;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::{Host, Url};

pub const MAX_OPEN_TABS: usize = 128;
pub const MAX_CLOSED_TABS: usize = 20;
pub const MAX_BOOKMARKS: usize = 5_000;
pub const MAX_HISTORY: usize = 10_000;
const MAX_IMPORT_ROWS: usize = 10_000;
const MAX_RECORD_URL_BYTES: usize = 4_096;
const MAX_CONFIG_BYTES: u64 = 32_768;
const MAX_TIMEOUT: u64 = 86_400;
const MAX_SCROLL: f64 = 10_000_000.0;
const MAX_URL_BYTES: usize = 16_384;
const MAX_TITLE_CHARS: usize = 300;
const CONFIG_FILE: &str = "config.json";
const DB_FILE: &str = "browser.sqlite3";
const SCHEMA_VERSION: i64 = 5;
pub(crate) const DEFAULT_SPACE: u64 = 1;
pub(crate) const DEFAULT_SPACE_NAME: &str = "Личное";
pub(crate) const MAX_SPACES: usize = 12;
pub(crate) const FIRST_SESSION_WINDOW: i64 = 1;
pub(crate) const MAX_SESSION_WINDOWS: usize = 8;
const STAGE3_SCHEMA: &str = "
            CREATE TABLE IF NOT EXISTS site_prefs (
                host TEXT PRIMARY KEY NOT NULL,
                zoom INTEGER NOT NULL,
                keep_loaded INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS session_meta (
                id INTEGER PRIMARY KEY CHECK(id = 1),
                active INTEGER
            );
            CREATE TABLE IF NOT EXISTS session_tabs (
                bucket INTEGER NOT NULL,
                ordinal INTEGER NOT NULL,
                url TEXT,
                title TEXT NOT NULL,
                x REAL NOT NULL,
                y REAL NOT NULL,
                PRIMARY KEY (bucket, ordinal)
            );
";
const STAGE4_SCHEMA: &str = "
    CREATE TABLE adblock_allowlist (host TEXT PRIMARY KEY NOT NULL);
";
const STAGE5_SCHEMA: &str = "
    CREATE TABLE bookmarks (
        url TEXT PRIMARY KEY NOT NULL CHECK(length(CAST(url AS BLOB)) BETWEEN 1 AND 4096),
        title TEXT NOT NULL CHECK(length(title) <= 300),
        created_at_ms INTEGER NOT NULL CHECK(created_at_ms >= 0)
    ) STRICT;
    CREATE INDEX bookmarks_newest ON bookmarks(created_at_ms DESC, url);
    CREATE TABLE history_visits (
        id INTEGER PRIMARY KEY,
        url TEXT NOT NULL CHECK(length(CAST(url AS BLOB)) BETWEEN 1 AND 4096),
        title TEXT NOT NULL CHECK(length(title) <= 300),
        visited_at_ms INTEGER NOT NULL CHECK(visited_at_ms >= 0)
    ) STRICT;
";
const GROUP_SCHEMA: &str = "
    CREATE TABLE tab_groups (
        id INTEGER PRIMARY KEY CHECK(id BETWEEN 1 AND 9223372036854775806),
        name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
        color TEXT NOT NULL CHECK(color IN ('blue','teal','green','amber','rose','violet')),
        collapsed INTEGER NOT NULL CHECK(collapsed IN (0,1))
    ) STRICT;
    ALTER TABLE session_meta ADD COLUMN next_group_id INTEGER NOT NULL DEFAULT 1 CHECK(next_group_id > 0);
    ALTER TABLE session_tabs ADD COLUMN group_id INTEGER CHECK(group_id BETWEEN 1 AND 9223372036854775806);
";
const WINDOWS_SCHEMA: &str = "
    ALTER TABLE session_meta RENAME TO legacy_session_meta;
    ALTER TABLE session_tabs RENAME TO legacy_session_tabs;
    ALTER TABLE tab_groups RENAME TO legacy_tab_groups;
    CREATE TABLE session_meta (
        id INTEGER PRIMARY KEY CHECK(id > 0),
        active INTEGER,
        next_group_id INTEGER NOT NULL DEFAULT 1 CHECK(next_group_id > 0),
        placement TEXT CHECK(placement IN ('top','left','right','bottom'))
    );
    CREATE TABLE session_tabs (
        window_id INTEGER NOT NULL DEFAULT 1 CHECK(window_id > 0),
        bucket INTEGER NOT NULL, ordinal INTEGER NOT NULL,
        url TEXT, title TEXT NOT NULL, x REAL NOT NULL, y REAL NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1)),
        group_id INTEGER CHECK(group_id BETWEEN 1 AND 9223372036854775806),
        PRIMARY KEY(window_id,bucket,ordinal)
    );
    CREATE TABLE tab_groups (
        window_id INTEGER NOT NULL DEFAULT 1 CHECK(window_id > 0),
        id INTEGER NOT NULL CHECK(id BETWEEN 1 AND 9223372036854775806),
        name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
        color TEXT NOT NULL CHECK(color IN ('blue','teal','green','amber','rose','violet')),
        collapsed INTEGER NOT NULL CHECK(collapsed IN (0,1)),
        PRIMARY KEY(window_id,id)
    ) STRICT;
    INSERT INTO session_meta(id,active,next_group_id) SELECT 1,active,next_group_id FROM legacy_session_meta WHERE id=1;
    INSERT INTO session_tabs(window_id,bucket,ordinal,url,title,x,y,pinned,group_id)
        SELECT 1,bucket,ordinal,url,title,x,y,pinned,group_id FROM legacy_session_tabs;
    INSERT INTO tab_groups(window_id,id,name,color,collapsed)
        SELECT 1,id,name,color,collapsed FROM legacy_tab_groups;
    DROP TABLE legacy_session_tabs;
    DROP TABLE legacy_tab_groups;
    DROP TABLE legacy_session_meta;
";
const SPACES_SCHEMA: &str = "
    ALTER TABLE session_meta ADD COLUMN active_space INTEGER NOT NULL DEFAULT 1 CHECK(active_space>0);
    ALTER TABLE session_meta ADD COLUMN next_space_id INTEGER NOT NULL DEFAULT 2 CHECK(next_space_id>0);
    ALTER TABLE session_tabs RENAME TO legacy_space_tabs;
    ALTER TABLE tab_groups RENAME TO legacy_space_groups;
    INSERT OR IGNORE INTO session_meta(id) SELECT window_id FROM legacy_space_tabs
        UNION SELECT window_id FROM legacy_space_groups;
    CREATE TABLE spaces (
        window_id INTEGER NOT NULL CHECK(window_id>0),
        id INTEGER NOT NULL CHECK(id>0 AND id<9223372036854775807),
        name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
        PRIMARY KEY(window_id,id)
    ) STRICT;
    CREATE TABLE space_meta (
        window_id INTEGER NOT NULL CHECK(window_id>0),
        space_id INTEGER NOT NULL CHECK(space_id>0),
        active INTEGER,
        next_group_id INTEGER NOT NULL DEFAULT 1 CHECK(next_group_id>0),
        PRIMARY KEY(window_id,space_id)
    );
    CREATE TABLE session_tabs (
        window_id INTEGER NOT NULL DEFAULT 1 CHECK(window_id>0),
        space_id INTEGER NOT NULL DEFAULT 1 CHECK(space_id>0),
        bucket INTEGER NOT NULL, ordinal INTEGER NOT NULL,
        url TEXT, title TEXT NOT NULL, x REAL NOT NULL, y REAL NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1)),
        group_id INTEGER CHECK(group_id BETWEEN 1 AND 9223372036854775806),
        PRIMARY KEY(window_id,space_id,bucket,ordinal)
    );
    CREATE TABLE tab_groups (
        window_id INTEGER NOT NULL DEFAULT 1 CHECK(window_id>0),
        space_id INTEGER NOT NULL DEFAULT 1 CHECK(space_id>0),
        id INTEGER NOT NULL CHECK(id BETWEEN 1 AND 9223372036854775806),
        name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
        color TEXT NOT NULL CHECK(color IN ('blue','teal','green','amber','rose','violet')),
        collapsed INTEGER NOT NULL CHECK(collapsed IN (0,1)),
        PRIMARY KEY(window_id,space_id,id)
    ) STRICT;
    INSERT INTO spaces(window_id,id,name) SELECT id,1,'Личное' FROM session_meta;
    INSERT INTO space_meta(window_id,space_id,active,next_group_id)
        SELECT id,1,active,next_group_id FROM session_meta;
    INSERT INTO session_tabs(window_id,space_id,bucket,ordinal,url,title,x,y,pinned,group_id)
        SELECT window_id,1,bucket,ordinal,url,title,x,y,pinned,group_id FROM legacy_space_tabs;
    INSERT INTO tab_groups(window_id,space_id,id,name,color,collapsed)
        SELECT window_id,1,id,name,color,collapsed FROM legacy_space_groups;
    DROP TABLE legacy_space_tabs;
    DROP TABLE legacy_space_groups;
";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartTile {
    pub title: String,
    pub url: String,
}

// EVA and the standard palettes share the original user's wallpaper slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skin {
    Classic,
    Porcelain,
    Tokyo,
    Night,
    Edge,
}

impl Skin {
    const ALL: [Self; 5] = [
        Self::Classic,
        Self::Porcelain,
        Self::Tokyo,
        Self::Night,
        Self::Edge,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Porcelain => "porcelain",
            Self::Tokyo => "tokyo",
            Self::Night => "night",
            Self::Edge => "edge",
        }
    }

    pub fn neon(self) -> bool {
        matches!(self, Self::Night | Self::Edge)
    }

    pub fn default_wallpaper(self) -> &'static str {
        if self == Self::Classic {
            "eva"
        } else {
            self.name()
        }
    }

    fn wallpaper(self, value: &Value) -> Option<&'static str> {
        let w = StartPageConfig::normalized_wallpaper(value.as_str()?)?;
        (!Self::ALL.into_iter().any(|skin| skin.name() == w) || self.name() == w).then_some(w)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartPageConfig {
    pub eva: bool,
    pub skin: Skin,
    wallpapers: [&'static str; Skin::ALL.len()],
    pub clock_visible: bool,
    pub clock_style: String,
    pub clock_size: u16,
    pub clock_date: bool,
    pub clock_seconds: bool,
    pub clock_12h: bool,
    pub search_engine: String,
    pub scale_percent: u16,
    pub dim_percent: u8,
    pub tiles: Vec<StartTile>,
}

impl Default for StartPageConfig {
    fn default() -> Self {
        Self {
            eva: false,
            skin: Skin::Porcelain,
            wallpapers: Skin::ALL.map(Skin::default_wallpaper),
            clock_visible: true,
            clock_style: "glass".into(),
            clock_size: 100,
            clock_date: true,
            clock_seconds: false,
            clock_12h: false,
            search_engine: "duckduckgo".into(),
            scale_percent: 100,
            dim_percent: 10,
            tiles: vec![
                StartTile {
                    title: "YouTube".into(),
                    url: "https://www.youtube.com/".into(),
                },
                StartTile {
                    title: "GitHub".into(),
                    url: "https://github.com/".into(),
                },
                StartTile {
                    title: "Wikipedia".into(),
                    url: "https://ru.wikipedia.org/".into(),
                },
                StartTile {
                    title: "DuckDuckGo".into(),
                    url: "https://duckduckgo.com/".into(),
                },
                StartTile {
                    title: "Rust".into(),
                    url: "https://www.rust-lang.org/".into(),
                },
            ],
        }
    }
}

impl StartPageConfig {
    pub fn normalized_wallpaper(value: &str) -> Option<&'static str> {
        match value {
            "sakura" => Some("sakura"),
            "mountains" => Some("mountains"),
            "forest" => Some("forest"),
            "minimal" => Some("minimal"),
            "white" => Some("white"),
            "circuit" => Some("circuit"),
            "porcelain" => Some("porcelain"),
            "tokyo" => Some("tokyo"),
            "night" => Some("night"),
            "edge" => Some("edge"),
            "eva" => Some("eva"),
            "custom" => Some("custom"),
            _ => None,
        }
    }

    pub fn normalized_clock_style(value: &str) -> Option<&'static str> {
        match value {
            "orbit" => Some("orbit"),
            "glass" => Some("glass"),
            "board" => Some("board"),
            "contour" => Some("contour"),
            _ => None,
        }
    }

    pub fn normalized_search_engine(value: &str) -> Option<&'static str> {
        rustle_core::SearchEngine::from_name(value).map(|engine| engine.name())
    }

    pub fn clean_tile(title: &str, raw_url: &str) -> Option<StartTile> {
        if raw_url.len() > 512 || raw_url.chars().any(char::is_control) {
            return None;
        }
        let u = Url::parse(raw_url.trim()).ok()?;
        if !matches!(u.scheme(), "http" | "https")
            || u.host().is_none()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return None;
        }
        let clean_title: String = title
            .trim()
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(40)
            .collect();
        let final_title = if clean_title.is_empty() {
            u.host_str()?.chars().take(40).collect()
        } else {
            clean_title
        };
        Some(StartTile {
            title: final_title,
            url: u.into(),
        })
    }

    pub fn wallpaper(&self) -> &'static str {
        self.wallpapers[self.skin as usize]
    }

    pub fn reset_wallpaper(&mut self) {
        self.wallpapers[self.skin as usize] = self.skin.default_wallpaper();
    }

    // Inactive slots and the old Sakuga format are disk-only.
    fn restore(&mut self, sp: &Value) {
        if sp.get("skin").is_none() {
            // Profiles from before skin IDs used the classic wallpaper slot.
            self.skin = Skin::Classic;
            self.eva = true;
            let old = sp["sakuga"] == true;
            let inactive = if old { Skin::Classic } else { Skin::Porcelain };
            if let Some(w) = inactive.wallpaper(&sp["other_wallpaper"]) {
                self.wallpapers[inactive as usize] = w;
            }
            if old {
                let mut migrated = sp.clone();
                migrated["skin"] = json!("porcelain");
                self.merge_from_json(&migrated);
                return;
            }
        }
        for skin in Skin::ALL {
            if let Some(w) = skin.wallpaper(&sp["wallpapers"][skin.name()]) {
                self.wallpapers[skin as usize] = w;
            }
        }
        self.merge_from_json(sp);
    }

    pub fn merge_from_json(&mut self, value: &Value) {
        let eva = value.get("eva").and_then(Value::as_bool);
        if let Some(skin) = Skin::ALL.into_iter().find(|s| value["skin"] == s.name()) {
            self.skin = skin;
        } else if eva.is_some() {
            self.skin = Skin::Classic;
        }
        self.eva = self.skin == Skin::Classic && eva.unwrap_or(self.eva);
        if let Some(w) = self.skin.wallpaper(&value["wallpaper"]) {
            self.wallpapers[self.skin as usize] = w;
        }
        if let Some(v) = value.get("clock_visible").and_then(Value::as_bool) {
            self.clock_visible = v;
        }
        if let Some(s) = value
            .get("clock_style")
            .and_then(Value::as_str)
            .and_then(Self::normalized_clock_style)
        {
            self.clock_style = s.to_owned();
        }
        if let Some(v) = value.get("clock_date").and_then(Value::as_bool) {
            self.clock_date = v;
        }
        if let Some(v) = value.get("clock_seconds").and_then(Value::as_bool) {
            self.clock_seconds = v;
        }
        if let Some(v) = value.get("clock_12h").and_then(Value::as_bool) {
            self.clock_12h = v;
        }
        if let Some(e) = value
            .get("search_engine")
            .and_then(Value::as_str)
            .and_then(Self::normalized_search_engine)
        {
            self.search_engine = e.to_owned();
        }
        if let Some(size) = value.get("clock_size").and_then(Value::as_u64) {
            self.clock_size = size.clamp(60, 180) as u16;
        }
        if let Some(s) = value.get("scale_percent").and_then(Value::as_u64) {
            self.scale_percent = s.clamp(80, 130) as u16;
        }
        if let Some(d) = value.get("dim_percent").and_then(Value::as_u64) {
            self.dim_percent = d.clamp(0, 80) as u8;
        }
        if let Some(arr) = value.get("tiles").and_then(Value::as_array) {
            let mut parsed = Vec::new();
            for item in arr.iter().take(12) {
                let Some(t) = item.get("title").and_then(Value::as_str) else {
                    continue;
                };
                let Some(u) = item.get("url").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(tile) = Self::clean_tile(t, u) {
                    parsed.push(tile);
                }
            }
            self.tiles = parsed;
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "wallpaper": self.wallpaper(),
            "eva": self.eva,
            "skin": self.skin.name(),
            "clock_visible": self.clock_visible,
            "clock_style": self.clock_style,
            "clock_size": self.clock_size,
            "clock_date": self.clock_date,
            "clock_seconds": self.clock_seconds,
            "clock_12h": self.clock_12h,
            "search_engine": self.search_engine,
            "scale_percent": self.scale_percent,
            "dim_percent": self.dim_percent,
            "tiles": self.tiles.iter().map(|t| json!({"title": t.title, "url": t.url})).collect::<Vec<_>>(),
        })
    }
}

// Only the trusted toolbar receives these preferences. Never include them in
// the start page JSON sent to a content renderer.
pub fn toolbar_preferences(value: &Value) -> Option<Value> {
    let keys = ["site", "shield", "library", "downloads", "ai"];
    let order = value["order"].as_array()?;
    if order.len() != keys.len()
        || !keys
            .iter()
            .all(|key| order.iter().any(|v| v.as_str() == Some(key)))
    {
        return None;
    }
    let mut hidden = json!({});
    for key in keys {
        hidden[key] = json!(value["hidden"][key].as_bool().unwrap_or(false));
    }
    let theme = value["theme"]
        .as_str()
        .filter(|v| matches!(*v, "system" | "dark" | "light"))?;
    let density = value["density"]
        .as_str()
        .filter(|v| matches!(*v, "compact" | "comfortable"))?;
    let accent = value["accent"]
        .as_str()
        .filter(|v| matches!(*v, "pine" | "slate" | "copper"))?;
    let shape = value["tabShape"]
        .as_str()
        .filter(|v| matches!(*v, "round" | "straight"))
        .unwrap_or("theme");
    Some(
        json!({"theme":theme,"tabShape":shape,"density":density,"accent":accent,"order":order,"hidden":hidden}),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub inactivity_seconds: u64,
    pub placement: TabPlacement,
    pub adblock_network: bool,
    pub adblock_cosmetic: bool,
    pub adblock_scriptlets: bool,
    pub adblock_youtube: bool,
    pub adblock_sponsor: bool,
    pub start_page: StartPageConfig,
    pub toolbar: Option<Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            inactivity_seconds: 300,
            placement: TabPlacement::Top,
            adblock_network: true,
            adblock_cosmetic: true,
            adblock_scriptlets: false,
            adblock_youtube: true,
            adblock_sponsor: true,
            start_page: StartPageConfig::default(),
            toolbar: None,
        }
    }
}

impl Config {
    pub fn load(project_local_dir: &Path) -> Self {
        let path = project_local_dir.join(CONFIG_FILE);
        let read = || -> io::Result<Self> {
            check_directory(project_local_dir, false)?;
            check_file(&path)?;
            let mut bytes = Vec::new();
            File::open(path)?
                .take(MAX_CONFIG_BYTES + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_CONFIG_BYTES {
                return Ok(Self::default());
            }
            Ok(Self::from_bytes(&bytes))
        };
        read().unwrap_or_default()
    }

    fn from_bytes(bytes: &[u8]) -> Self {
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
            return Self::default();
        };
        let default = Self::default();
        let mut start_page = default.start_page.clone();
        if let Some(sp) = value.get("start_page") {
            start_page.restore(sp);
        }
        Self {
            inactivity_seconds: value
                .get("inactivity_seconds")
                .and_then(Value::as_u64)
                .map(|s| s.min(MAX_TIMEOUT))
                .unwrap_or(default.inactivity_seconds),
            placement: value
                .get("placement")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
                .unwrap_or_default(),
            adblock_network: value
                .get("adblock_network")
                .and_then(Value::as_bool)
                .unwrap_or(default.adblock_network),
            adblock_cosmetic: value
                .get("adblock_cosmetic")
                .and_then(Value::as_bool)
                .unwrap_or(default.adblock_cosmetic),
            adblock_sponsor: value
                .get("adblock_sponsor")
                .and_then(Value::as_bool)
                .unwrap_or(default.adblock_sponsor),
            adblock_youtube: value
                .get("adblock_youtube")
                .and_then(Value::as_bool)
                .unwrap_or(default.adblock_youtube),
            adblock_scriptlets: value
                .get("adblock_scriptlets")
                .and_then(Value::as_bool)
                .unwrap_or(default.adblock_scriptlets),
            start_page,
            toolbar: toolbar_preferences(&value["toolbar"]),
        }
    }

    pub fn save(&self, project_local_dir: &Path) -> io::Result<()> {
        let mut start_page = self.start_page.to_json();
        for skin in Skin::ALL {
            start_page["wallpapers"][skin.name()] =
                json!(self.start_page.wallpapers[skin as usize]);
        }
        let value = json!({
            "inactivity_seconds": self.inactivity_seconds.min(MAX_TIMEOUT),
            "placement": self.placement.as_str(),
            "adblock_network": self.adblock_network,
            "adblock_cosmetic": self.adblock_cosmetic,
            "adblock_scriptlets": self.adblock_scriptlets,
            "adblock_youtube": self.adblock_youtube,
            "adblock_sponsor": self.adblock_sponsor,
            "start_page": start_page,
            "toolbar": self.toolbar,
        });
        let mut bytes = serde_json::to_vec_pretty(&value).map_err(io::Error::other)?;
        bytes.push(b'\n');
        save_private(project_local_dir, CONFIG_FILE, &bytes)
    }
}
pub(crate) fn save_private(project_local_dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    check_directory(project_local_dir, true)?;
    let path = project_local_dir.join(name);
    check_file(&path)?;
    let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp_path = project_local_dir.join(format!(".{name}-{}-{seq}.tmp", std::process::id()));
    let mut temp = create_private_file(&temp_path)?;
    let write = (|| -> io::Result<()> {
        temp.write_all(bytes)?;
        temp.sync_all()?;
        drop(temp);
        fs::rename(&temp_path, &path)
    })();
    if write.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    write
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    pub active: Option<usize>,
    /// Most recently closed tab is last.
    pub closed: Vec<SessionTab>,
    pub(crate) groups: NormalGroups,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SavedSpace {
    pub id: u64,
    pub name: String,
    pub session: Session,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WindowSpaces {
    pub active_id: u64,
    pub next_id: u64,
    pub rows: Vec<SavedSpace>,
}

impl Default for WindowSpaces {
    fn default() -> Self {
        Self {
            active_id: DEFAULT_SPACE,
            next_id: DEFAULT_SPACE + 1,
            rows: vec![SavedSpace {
                id: DEFAULT_SPACE,
                name: DEFAULT_SPACE_NAME.to_owned(),
                session: Session::default(),
            }],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NormalGroups {
    pub rows: Vec<Group>,
    pub next_id: u64,
}

impl Default for NormalGroups {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            next_id: 1,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionTab {
    pub pinned: bool,
    pub(crate) group_id: Option<u64>,
    pub url: Option<String>,
    pub title: String,
    pub scroll_x: f64,
    pub scroll_y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SitePrefs {
    pub zoom_percent: u16,
    pub keep_loaded: bool,
}

impl SitePrefs {
    pub fn normalized(self) -> Self {
        Self {
            zoom_percent: self.zoom_percent.clamp(50, 200),
            ..self
        }
    }
}

impl Default for SitePrefs {
    fn default() -> Self {
        Self {
            zoom_percent: 100,
            keep_loaded: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryVisit {
    pub url: String,
    pub title: String,
    pub visited_at_ms: i64,
}

/// Ordered indices refer only to the immutable, bounded input held by Rust. Counts alone
/// cannot establish consent (another window can swap two URLs without changing any count).
#[derive(Debug, PartialEq, Eq)]
pub struct ImportPlan {
    pub rows: Vec<usize>,
    pub duplicates: usize,
    pub skipped: usize,
}

pub enum ImportDecision {
    Applied(usize),
    Changed(ImportPlan),
}

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    Sql(rusqlite::Error),
    InvalidHost,
    InvalidRecordUrl,
    BookmarksFull,
    ImportTooLarge,
    InvalidSpaces,
    UnsupportedSchema(i64),
}

pub type StoreResult<T> = Result<T, StoreError>;

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "Ошибка доступа к профилю: {error}"),
            Self::Sql(error) => write!(f, "Ошибка SQLite: {error}"),
            Self::InvalidHost => f.write_str("Для настроек сайта нужен корректный сетевой адрес."),
            Self::InvalidRecordUrl => {
                f.write_str("Нужен корректный HTTP(S)-адрес без логина и пароля.")
            }
            Self::BookmarksFull => write!(f, "Достигнут лимит закладок ({MAX_BOOKMARKS})."),
            Self::ImportTooLarge => write!(
                f,
                "В одном импорте допустимо не больше {MAX_IMPORT_ROWS} записей."
            ),
            Self::InvalidSpaces => {
                f.write_str("Профиль содержит недопустимое состояние пространств.")
            }
            Self::UnsupportedSchema(version) => write!(
                f,
                "Версия схемы профиля {version} не поддерживается (ожидалась {SCHEMA_VERSION} или старее)."
            ),
        }
    }
}

impl Error for StoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sql(error) => Some(error),
            Self::InvalidHost
            | Self::InvalidRecordUrl
            | Self::BookmarksFull
            | Self::ImportTooLarge
            | Self::InvalidSpaces
            | Self::UnsupportedSchema(_) => None,
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

pub struct BrowserStore {
    db: Connection,
    session_version: Option<(i64, u64, i64)>,
}

impl BrowserStore {
    pub fn open(project_local_dir: &Path) -> StoreResult<Self> {
        check_directory(project_local_dir, true)?;
        for suffix in ["", "-journal", "-wal", "-shm"] {
            check_file(&project_local_dir.join(format!("{DB_FILE}{suffix}")))?;
        }
        let path = project_local_dir.join(DB_FILE);
        if !path.exists() {
            match create_private_file(&path) {
                Ok(file) => drop(file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => check_file(&path)?,
                Err(error) => return Err(error.into()),
            }
        }
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        Self::with_connection(db)
    }

    // The caller validates the uniquely marked, synthetic QA scope before
    // using this method. Unlike ordinary startup it never creates or migrates.
    #[cfg(target_os = "macos")]
    pub(crate) fn open_release_fixture_readonly(dir: &Path) -> crate::AppResult<Self> {
        check_directory(dir, false)?;
        let path = dir.join(DB_FILE);
        check_file(&path)?;
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")?;
        let version = schema_version(&db)?;
        if version != SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema(version).into());
        }
        let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if check != "ok" {
            return Err("Release fixture SQLite integrity check failed.".into());
        }
        Ok(Self {
            db,
            session_version: None,
        })
    }

    fn with_connection(mut db: Connection) -> StoreResult<Self> {
        db.busy_timeout(Duration::from_millis(350))?;
        db.execute_batch("PRAGMA trusted_schema = OFF;")?;
        match schema_version(&db)? {
            SCHEMA_VERSION => (),
            0..=4 => {
                // Recheck under the reservation so two first-openers cannot
                // race either the old pin extension or the v3 session migration.
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let current = schema_version(&tx)?;
                match current {
                    0..=2 => {
                        if current == 0 {
                            tx.execute_batch(STAGE3_SCHEMA)?;
                            tx.execute_batch(STAGE4_SCHEMA)?;
                        }
                        if current <= 1 {
                            tx.execute_batch(STAGE5_SCHEMA)?;
                        }
                        let has_pins: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_tabs') WHERE name='pinned')",
                            [],
                            |row| row.get(0),
                        )?;
                        if !has_pins {
                            tx.execute_batch("ALTER TABLE session_tabs ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0 CHECK(pinned IN (0,1))")?;
                        }
                        tx.execute_batch(GROUP_SCHEMA)?;
                    }
                    3 | 4 => (),
                    SCHEMA_VERSION => (),
                    unknown => return Err(StoreError::UnsupportedSchema(unknown)),
                }
                if current < 4 {
                    tx.execute_batch(WINDOWS_SCHEMA)?;
                }
                if current < SCHEMA_VERSION {
                    tx.execute_batch(SPACES_SCHEMA)?;
                    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                }
                tx.commit()?;
            }
            unknown => return Err(StoreError::UnsupportedSchema(unknown)),
        }
        db.execute_batch("CREATE TABLE IF NOT EXISTS bookmark_settings(id INTEGER PRIMARY KEY, hidden INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS bookmark_folders(name TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS bookmark_places(url TEXT PRIMARY KEY, folder TEXT NOT NULL);
            CREATE TRIGGER IF NOT EXISTS bookmark_cleanup AFTER DELETE ON bookmarks BEGIN DELETE FROM bookmark_places WHERE url=old.url; END;")?;
        Ok(Self {
            db,
            session_version: None,
        })
    }

    pub fn bar_hidden(&self) -> StoreResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM bookmark_settings WHERE id=1 AND hidden=1)",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn toggle_bar(&self) -> StoreResult<()> {
        self.db.execute("INSERT INTO bookmark_settings VALUES(1,1) ON CONFLICT(id) DO UPDATE SET hidden=1-hidden",[])?;
        Ok(())
    }
    pub fn folders(&self) -> StoreResult<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT name FROM bookmark_folders ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
    pub fn add_folder(&self, name: &str) -> StoreResult<()> {
        if !name.is_empty() && name.chars().count() <= 64 && self.folders()?.len() < 128 {
            self.db
                .execute("INSERT OR IGNORE INTO bookmark_folders VALUES(?1)", [name])?;
        }
        Ok(())
    }
    pub fn places(&self) -> StoreResult<std::collections::HashMap<String, String>> {
        Ok(self
            .db
            .prepare("SELECT url,folder FROM bookmark_places")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }
    pub fn save_link(
        &mut self,
        old: Option<&str>,
        raw: &str,
        title: &str,
        folder: &str,
    ) -> StoreResult<bool> {
        let Some(url) = canonical_record_url(raw) else {
            return Ok(false);
        };
        if !matches!(folder, "" | "Панель закладок") && !self.folders()?.iter().any(|f| f == folder)
        {
            return Ok(false);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(old) = old {
            if tx.execute(
                "UPDATE OR IGNORE bookmarks SET url=?1,title=?2 WHERE url=?3",
                params![url, record_title(title), old],
            )? != 1
            {
                return Ok(false);
            }
            tx.execute("DELETE FROM bookmark_places WHERE url=?1", [old])?;
        } else if bookmark_count(&tx)? >= MAX_BOOKMARKS
            || tx.execute(
                "INSERT OR IGNORE INTO bookmarks(url,title,created_at_ms) VALUES(?1,?2,?3)",
                params![url, record_title(title), now_ms()],
            )? != 1
        {
            return Ok(false);
        }
        tx.execute(
            "INSERT OR REPLACE INTO bookmark_places VALUES(?1,?2)",
            params![url, folder],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Exact top-level host exception, independent of HTTP scheme, path or port.
    pub fn adblock_disabled(&self, url_or_host: &str) -> StoreResult<bool> {
        let host = adblock_key(url_or_host).ok_or(StoreError::InvalidHost)?;
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM adblock_allowlist WHERE host = ?1)",
            [&host],
            |row| row.get(0),
        )?)
    }

    pub fn set_adblock_disabled(&self, url_or_host: &str, disabled: bool) -> StoreResult<()> {
        let host = adblock_key(url_or_host).ok_or(StoreError::InvalidHost)?;
        if disabled {
            self.db.execute(
                "INSERT INTO adblock_allowlist (host) VALUES (?1) ON CONFLICT(host) DO NOTHING",
                [&host],
            )?;
        } else {
            self.db
                .execute("DELETE FROM adblock_allowlist WHERE host = ?1", [&host])?;
        }
        Ok(())
    }

    /// Immutable snapshot: callers can distribute it without using SQLite on request paths.
    pub fn adblock_allowlist(&self) -> StoreResult<HashSet<String>> {
        let mut stmt = self.db.prepare("SELECT host FROM adblock_allowlist")?;
        let rows = stmt.query_map([], |row| Ok(row.get::<_, String>(0).ok()))?;
        let mut hosts = HashSet::new();
        for host in rows {
            if let Some(host) = host?
                && adblock_key(&host).as_deref() == Some(host.as_str())
            {
                hosts.insert(host);
            }
        }
        Ok(hosts)
    }

    pub fn site(&self, url_or_host: &str) -> StoreResult<SitePrefs> {
        let host = normalized_host(url_or_host).ok_or(StoreError::InvalidHost)?;
        Ok(self
            .db
            .query_row(
                "SELECT zoom, keep_loaded FROM site_prefs WHERE host = ?1",
                [&host],
                |row| {
                    let zoom = row
                        .get::<_, i64>(0)
                        .ok()
                        .map_or(100, |v| v.clamp(50, 200) as u16);
                    let keep_loaded = row.get::<_, i64>(1).ok() == Some(1);
                    Ok(SitePrefs {
                        zoom_percent: zoom,
                        keep_loaded,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_site(&self, url_or_host: &str, prefs: SitePrefs) -> StoreResult<()> {
        let host = normalized_host(url_or_host).ok_or(StoreError::InvalidHost)?;
        let prefs = prefs.normalized();
        self.db.execute(
            "
            INSERT INTO site_prefs (host, zoom, keep_loaded) VALUES (?1, ?2, ?3)
            ON CONFLICT(host) DO UPDATE SET zoom = excluded.zoom, keep_loaded = excluded.keep_loaded
        ",
            params![host, prefs.zoom_percent, prefs.keep_loaded],
        )?;
        Ok(())
    }

    /// Newest first; malformed records are skipped instead of becoming navigable URLs.
    pub fn list_bookmarks(&self, limit: usize) -> StoreResult<Vec<Bookmark>> {
        let mut query = self.db.prepare(
            "SELECT url,title,created_at_ms FROM bookmarks
             ORDER BY created_at_ms DESC,url LIMIT ?1",
        )?;
        let rows = query.query_map([limit.min(MAX_BOOKMARKS) as i64], |row| {
            let (Ok(url), Ok(title), Ok(time)) = (
                row.get_ref(0)?.as_str(),
                row.get_ref(1)?.as_str(),
                row.get::<_, i64>(2),
            ) else {
                return Ok(None);
            };
            Ok(canonical_record_url(url)
                .filter(|u| *u == url && time >= 0)
                .map(|url| Bookmark {
                    url,
                    title: record_title(title),
                    created_at_ms: time,
                }))
        })?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    /// Normal-mode caller only. Updates a bookmark's title without changing creation time.
    pub fn upsert_bookmark(&mut self, url: &str, title: &str) -> StoreResult<()> {
        let url = canonical_record_url(url).ok_or(StoreError::InvalidRecordUrl)?;
        let title = record_title(title);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE bookmarks SET title=?2 WHERE url=?1",
            params![url, title],
        )?;
        if changed == 0 {
            if bookmark_count(&tx)? >= MAX_BOOKMARKS {
                return Err(StoreError::BookmarksFull);
            }
            tx.execute(
                "INSERT INTO bookmarks (url,title,created_at_ms) VALUES (?1,?2,?3)",
                params![url, title, now_ms()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn remove_bookmark(&mut self, url: &str) -> StoreResult<bool> {
        let url = canonical_record_url(url).ok_or(StoreError::InvalidRecordUrl)?;
        Ok(self
            .db
            .execute("DELETE FROM bookmarks WHERE url=?1", [url])?
            != 0)
    }

    /// A deferred read transaction gives one consistent preview without modifying any rows.
    pub fn preview_bookmarks(
        &mut self,
        input: &crate::bookmarks_html::ImportResult,
    ) -> StoreResult<ImportPlan> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let plan = plan_bookmarks(&tx, input)?;
        tx.commit()?;
        Ok(plan)
    }

    /// Replan under the write lock; never extend consent, replace an existing bookmark,
    /// or publish part of a batch if any insertion fails.
    pub fn apply_bookmarks(
        &mut self,
        input: &crate::bookmarks_html::ImportResult,
        approved: &ImportPlan,
    ) -> StoreResult<ImportDecision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let plan = plan_bookmarks(&tx, input)?;
        if &plan != approved {
            return Ok(ImportDecision::Changed(plan)); // transaction drops; no writes
        }
        let now = now_ms();
        {
            let mut insert =
                tx.prepare("INSERT INTO bookmarks (url,title,created_at_ms) VALUES (?1,?2,?3)")?;
            for &i in &plan.rows {
                let row = &input.bookmarks[i];
                let url = canonical_record_url(&row.url).ok_or(StoreError::InvalidRecordUrl)?;
                let time = row
                    .added_at
                    .and_then(|s| s.checked_mul(1000))
                    .and_then(|ms| i64::try_from(ms).ok())
                    .filter(|&ms| ms <= now)
                    .unwrap_or(now);
                if insert.execute(params![url, record_title(&row.title), time])? != 1 {
                    return Err(rusqlite::Error::StatementChangedRows(0).into());
                }
            }
        }
        tx.commit()?;
        Ok(ImportDecision::Applied(plan.rows.len()))
    }

    /// Normal-mode committed top-level navigation only. Never pass private pages, URL
    /// input, restore/reload, redirects that didn't commit, metadata polls, or subresources.
    /// Consecutive equal addresses coalesce, and fragments are never stored in history.
    pub fn record_visit(&mut self, url: &str, title: &str) -> StoreResult<()> {
        let url = history_url(url).ok_or(StoreError::InvalidRecordUrl)?;
        let title = record_title(title);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let last = tx
            .query_row(
                "SELECT id,url FROM history_visits ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1).ok())),
            )
            .optional()?;
        if let Some((id, _)) = last.filter(|(_, previous)| previous.as_deref() == Some(&url)) {
            if !title.is_empty() {
                tx.execute(
                    "UPDATE history_visits SET title=?2 WHERE id=?1",
                    params![id, title],
                )?;
            }
        } else {
            tx.execute(
                "INSERT INTO history_visits(url,title,visited_at_ms) VALUES (?1,?2,?3)",
                params![url, title, now_ms()],
            )?;
            tx.execute(
                "DELETE FROM history_visits WHERE id <=
                 (SELECT id FROM history_visits ORDER BY id DESC LIMIT 1 OFFSET ?1)",
                [MAX_HISTORY as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Most recently committed visit first, including when the system clock moves backwards.
    pub fn list_history(&self, limit: usize) -> StoreResult<Vec<HistoryVisit>> {
        let mut query = self.db.prepare(
            "SELECT url,title,visited_at_ms FROM history_visits ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = query.query_map([limit.min(MAX_HISTORY) as i64], |row| {
            let (Ok(url), Ok(title), Ok(time)) = (
                row.get_ref(0)?.as_str(),
                row.get_ref(1)?.as_str(),
                row.get::<_, i64>(2),
            ) else {
                return Ok(None);
            };
            Ok(history_url(url)
                .filter(|u| *u == url && time >= 0)
                .map(|url| HistoryVisit {
                    url,
                    title: record_title(title),
                    visited_at_ms: time,
                }))
        })?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    pub fn load_session(&self) -> StoreResult<Session> {
        self.load_window_session(FIRST_SESSION_WINDOW)
    }

    pub(crate) fn restore_windows(&self) -> StoreResult<Vec<i64>> {
        // Empty records retain a bounded final closed-tab stack but are not
        // independent windows to resurrect. Fall back to the latest record.
        let mut query = self.db.prepare(
            "SELECT w.id FROM session_meta w WHERE w.id > 0 AND
                    EXISTS (SELECT 1 FROM session_tabs t WHERE t.window_id=w.id AND t.bucket=0)
             ORDER BY w.id LIMIT ?1",
        )?;
        let mut ids = query
            .query_map([MAX_SESSION_WINDOWS as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            let last = self
                .db
                .query_row("SELECT max(id) FROM session_meta", [], |r| {
                    r.get::<_, Option<i64>>(0)
                })?;
            ids.push(last.filter(|id| *id > 0).unwrap_or(FIRST_SESSION_WINDOW));
        }
        Ok(ids)
    }

    pub(crate) fn next_window_id(&self) -> StoreResult<i64> {
        let last = self
            .db
            .query_row("SELECT max(id) FROM session_meta", [], |r| {
                r.get::<_, Option<i64>>(0)
            })?;
        last.unwrap_or(0)
            .checked_add(1)
            .ok_or(rusqlite::Error::IntegralValueOutOfRange(0, i64::MAX).into())
    }

    pub(crate) fn window_placement(&self, window: i64) -> StoreResult<Option<TabPlacement>> {
        Ok(self
            .db
            .query_row(
                "SELECT placement FROM session_meta WHERE id = ?1",
                [window],
                |row| Ok(row.get::<_, String>(0).ok().and_then(|p| p.parse().ok())),
            )
            .optional()?
            .flatten())
    }

    pub(crate) fn close_window_session(
        &mut self,
        window: i64,
        snapshot: Option<&WindowSpaces>,
        placement: Option<TabPlacement>,
    ) -> StoreResult<()> {
        if let Some(spaces) = snapshot {
            return self.save_window_spaces(window, spaces, placement);
        }
        self.delete_window_session(window)
    }

    fn delete_window_session(&mut self, window: i64) -> StoreResult<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM session_tabs WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM tab_groups WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM space_meta WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM spaces WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM session_meta WHERE id=?1", [window])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn load_window_session(&self, window: i64) -> StoreResult<Session> {
        let spaces = self.load_window_spaces(window)?;
        Ok(spaces
            .rows
            .into_iter()
            .find(|s| s.id == spaces.active_id)
            .ok_or(StoreError::InvalidSpaces)?
            .session)
    }

    pub(crate) fn load_window_spaces(&self, window: i64) -> StoreResult<WindowSpaces> {
        let tx = self.db.unchecked_transaction()?;
        let pair = tx
            .query_row(
                "SELECT active_space,next_space_id FROM session_meta WHERE id=?1",
                [window],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        let mut query = tx.prepare(
            "SELECT id, substr(name,1,49) FROM spaces WHERE window_id=?1 ORDER BY id LIMIT ?2",
        )?;
        let definitions = query
            .query_map(params![window, MAX_SPACES as i64 + 1], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(query);
        let Some((active, next)) = pair else {
            if definitions.is_empty() {
                return Ok(WindowSpaces::default());
            }
            return Err(StoreError::InvalidSpaces);
        };
        let mut rows = Vec::with_capacity(definitions.len());
        for (id, name) in definitions {
            rows.push(SavedSpace {
                id: u64::try_from(id).map_err(|_| StoreError::InvalidSpaces)?,
                name,
                session: Self::load_slice(&tx, window, id)?,
            });
        }
        let spaces = WindowSpaces {
            active_id: u64::try_from(active).map_err(|_| StoreError::InvalidSpaces)?,
            next_id: u64::try_from(next).map_err(|_| StoreError::InvalidSpaces)?,
            rows,
        };
        if !spaces.valid() {
            return Err(StoreError::InvalidSpaces);
        }
        tx.commit()?;
        Ok(spaces)
    }

    fn load_slice(tx: &Connection, window: i64, space: i64) -> StoreResult<Session> {
        let (active_ordinal, next_id) = tx
            .query_row(
                "SELECT active, next_group_id FROM space_meta WHERE window_id=?1 AND space_id=?2",
                params![window, space],
                |row| {
                    Ok((
                        row.get::<_, i64>(0).ok(),
                        row.get::<_, i64>(1)
                            .ok()
                            .and_then(|id| u64::try_from(id).ok())
                            .unwrap_or(1),
                    ))
                },
            )
            .optional()?
            .unwrap_or((None, 1));
        let rows = {
            let mut query = tx.prepare(
                "SELECT id, name, color, collapsed FROM tab_groups
                 WHERE window_id=?1 AND space_id=?2 AND typeof(id) = 'integer' AND id > 0 AND length(CAST(name AS BLOB)) <= 192
                 ORDER BY id LIMIT ?3",
            )?;
            query
                .query_map(params![window, space, MAX_GROUPS as i64], |r| {
                    let parsed = || {
                        Some(Group {
                            id: u64::try_from(r.get::<_, i64>(0).ok()?).ok()?,
                            name: group_name(&r.get::<_, String>(1).ok()?)?,
                            color: Color::from_name(&r.get::<_, String>(2).ok()?)?,
                            collapsed: match r.get::<_, i64>(3).ok()? {
                                0 => false,
                                1 => true,
                                _ => return None,
                            },
                        })
                    };
                    Ok(parsed())
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .flatten()
        };
        let groups = normal_groups(rows, next_id);
        let known = groups.rows.iter().map(|g| g.id).collect::<HashSet<_>>();
        let read_bucket = |bucket, direction: &str, limit| -> StoreResult<Vec<(i64, SessionTab)>> {
            let sql = format!(
                "SELECT ordinal, url, title, x, y, pinned, group_id FROM session_tabs WHERE window_id=?1 AND space_id=?2 AND bucket=?3 AND typeof(ordinal) = 'integer' AND ordinal >= 0 ORDER BY ordinal {direction} LIMIT ?4"
            );
            let mut query = tx.prepare(&sql)?;
            let rows = query.query_map(params![window, space, bucket, limit], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    session_row(
                        &SessionTab {
                            pinned: r.get::<_, i64>(5).ok() == Some(1),
                            group_id: r
                                .get::<_, i64>(6)
                                .ok()
                                .and_then(|id| u64::try_from(id).ok()),
                            url: r.get(1).unwrap_or_default(),
                            title: r.get(2).unwrap_or_default(),
                            scroll_x: r.get(3).unwrap_or_default(),
                            scroll_y: r.get(4).unwrap_or_default(),
                        },
                        &known,
                    ),
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let mut tabs = read_bucket(0, "ASC", MAX_OPEN_TABS as i64 + 1)?;
        tabs.sort_by_key(|(_, tab)| !tab.pinned);
        contiguous_memberships(tabs.iter_mut().map(|(_, tab)| &mut tab.group_id));
        let mut closed = read_bucket(1, "DESC", MAX_CLOSED_TABS as i64 + 1)?;
        closed.reverse();
        let active = tabs
            .iter()
            .position(|(ordinal, _)| Some(*ordinal) == active_ordinal)
            .or_else(|| (!tabs.is_empty()).then_some(0));
        Ok(Session {
            tabs: tabs.into_iter().map(|(_, tab)| tab).collect(),
            active,
            closed: closed.into_iter().map(|(_, tab)| tab).collect(),
            groups,
        })
    }

    // Only valid after a complete snapshot on this connection. A second
    // instance can replace both buckets, so check under the write lock.
    pub fn save_selection(&mut self, window: i64, space: u64, active: usize) -> StoreResult<bool> {
        let Some((saved_window, saved_space, version)) = self.session_version else {
            return Ok(false);
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.query_row("PRAGMA data_version", [], |row| row.get(0))?;
        if current != version || saved_window != window || saved_space != space {
            return Ok(false);
        }
        let updated = tx.execute(
            "UPDATE space_meta SET active = ?1 WHERE window_id = ?2 AND space_id = ?3
                AND EXISTS (SELECT 1 FROM session_tabs WHERE window_id = ?2 AND space_id = ?3 AND bucket = 0 AND ordinal = ?1)",
            params![active as i64,window,space as i64],
        )?;
        tx.commit()?;
        Ok(updated == 1)
    }

    #[cfg(test)]
    pub fn save_session(&mut self, session: &Session) -> StoreResult<()> {
        self.save_window_session(FIRST_SESSION_WINDOW, session, None)
    }

    // Legacy single-slice adapter used by pre-Space storage tests.
    #[cfg(test)]
    pub(crate) fn save_window_session(
        &mut self,
        window: i64,
        session: &Session,
        placement: Option<TabPlacement>,
    ) -> StoreResult<()> {
        let mut session = session.clone();
        session.tabs.truncate(MAX_OPEN_TABS);
        if session.closed.len() > MAX_CLOSED_TABS {
            session
                .closed
                .drain(..session.closed.len() - MAX_CLOSED_TABS);
        }
        let mut spaces = self.load_window_spaces(window)?;
        let current = spaces
            .rows
            .iter_mut()
            .find(|s| s.id == spaces.active_id)
            .ok_or(StoreError::InvalidSpaces)?;
        current.session = session;
        self.save_window_spaces(window, &spaces, placement)
    }

    pub(crate) fn save_window_spaces(
        &mut self,
        window: i64,
        spaces: &WindowSpaces,
        placement: Option<TabPlacement>,
    ) -> StoreResult<()> {
        if window <= 0 || !spaces.valid() {
            return Err(StoreError::InvalidSpaces);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.query_row("PRAGMA data_version", [], |row| row.get(0))?;
        tx.execute("DELETE FROM session_tabs WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM tab_groups WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM space_meta WHERE window_id=?1", [window])?;
        tx.execute("DELETE FROM spaces WHERE window_id=?1", [window])?;
        tx.execute(
            "INSERT INTO session_meta(id,placement,active_space,next_space_id) VALUES (?1,?2,?3,?4)
            ON CONFLICT(id) DO UPDATE SET active_space=excluded.active_space,
               next_space_id=excluded.next_space_id,placement=coalesce(excluded.placement,session_meta.placement)",
            params![window,placement.map(|p| p.as_str()),spaces.active_id as i64,spaces.next_id as i64],
        )?;
        for saved in &spaces.rows {
            let space = saved.id as i64;
            let s = &saved.session;
            tx.execute(
                "INSERT INTO spaces(window_id,id,name) VALUES (?1,?2,?3)",
                params![window, space, saved.name],
            )?;
            let groups = normal_groups(s.groups.rows.iter().cloned(), s.groups.next_id);
            let known = groups.rows.iter().map(|g| g.id).collect::<HashSet<_>>();
            tx.execute("INSERT INTO space_meta(window_id,space_id,active,next_group_id) VALUES (?1,?2,?3,?4)",
                params![window,space,s.active.filter(|&index| index < s.tabs.len()).map(|i|i as i64),groups.next_id as i64])?;
            let mut insert = tx.prepare(
                "INSERT INTO tab_groups (window_id,space_id,id,name,color,collapsed) VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            for g in &groups.rows {
                insert.execute(params![
                    window,
                    space,
                    g.id as i64,
                    g.name,
                    g.color.as_str(),
                    g.collapsed
                ])?;
            }
            let mut insert = tx.prepare(
                "INSERT INTO session_tabs(window_id,space_id,bucket,ordinal,url,title,x,y,pinned,group_id)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            )?;
            for (bucket, items) in [(0_i64, &s.tabs), (1, &s.closed)] {
                let mut items = items
                    .iter()
                    .map(|t| session_row(t, &known))
                    .collect::<Vec<_>>();
                if bucket == 0 {
                    contiguous_memberships(items.iter_mut().map(|t| &mut t.group_id));
                }
                for (ordinal, tab) in items.into_iter().enumerate() {
                    insert.execute(params![
                        window,
                        space,
                        bucket,
                        ordinal as i64,
                        tab.url,
                        tab.title,
                        tab.scroll_x,
                        tab.scroll_y,
                        tab.pinned,
                        tab.group_id.map(|id| id as i64)
                    ])?;
                }
            }
        }
        tx.commit()?;
        self.session_version = Some((window, spaces.active_id, version));
        Ok(())
    }
}

impl WindowSpaces {
    fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut group_ids = HashSet::new();
        !self.rows.is_empty()
            && self.rows.len() <= MAX_SPACES
            && self.next_id <= i64::MAX as u64
            && self.rows.iter().any(|s| s.id == self.active_id)
            && self
                .rows
                .iter()
                .map(|s| s.session.tabs.len())
                .sum::<usize>()
                <= MAX_OPEN_TABS
            && self.rows.iter().all(|s| {
                s.id > 0
                    && s.id < self.next_id
                    && ids.insert(s.id)
                    && group_name(&s.name).as_deref() == Some(&s.name)
                    && names.insert(s.name.to_lowercase())
                    && s.session.groups.rows.len() <= MAX_GROUPS
                    && s.session
                        .groups
                        .rows
                        .iter()
                        .filter(|g| g.id > 0 && g.id < NORMAL_END)
                        .all(|g| group_ids.insert(g.id))
                    && s.session.closed.len() <= MAX_CLOSED_TABS
            })
    }
}

fn forbidden_in_state(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

fn web_url(input: &str) -> Option<Url> {
    if input.len() > MAX_URL_BYTES || input.contains('\\') || input.chars().any(forbidden_in_state)
    {
        return None;
    }
    let (scheme, left) = input.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = left.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace)
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    if url.host().is_none() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    (url.as_str().len() <= MAX_URL_BYTES).then_some(url)
}

/// Canonical bookmark URL. No implicit parsing of text as a URL or filesystem path.
/// Signed query strings are not rewritten; a normal bookmark can contain sensitive paths/queries.
pub fn canonical_record_url(input: &str) -> Option<String> {
    record_url(input).map(|u| u.to_string())
}

fn record_url(input: &str) -> Option<Url> {
    if input.len() > MAX_RECORD_URL_BYTES || input.chars().any(char::is_whitespace) {
        return None;
    }
    let url = web_url(input)?;
    if let Some(Host::Domain(domain)) = url.host() {
        let name = domain.strip_suffix('.').unwrap_or(domain);
        if !valid_record_domain(name) {
            return None;
        }
    }
    (url.as_str().len() <= MAX_RECORD_URL_BYTES).then_some(url)
}

fn valid_record_domain(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

fn history_url(input: &str) -> Option<String> {
    let mut url = record_url(input)?;
    url.set_fragment(None);
    Some(url.to_string())
}

fn record_title(title: &str) -> String {
    // Bound even a maliciously long all-control / all-whitespace title.
    title
        .chars()
        .take(1200)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !forbidden_in_state(c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn plan_bookmarks(
    db: &Connection,
    input: &crate::bookmarks_html::ImportResult,
) -> StoreResult<ImportPlan> {
    if input
        .bookmarks
        .len()
        .saturating_add(input.duplicates)
        .saturating_add(input.skipped)
        > MAX_IMPORT_ROWS
    {
        return Err(StoreError::ImportTooLarge);
    }
    let available = MAX_BOOKMARKS.saturating_sub(bookmark_count(db)?);
    let mut plan = ImportPlan {
        rows: Vec::new(),
        duplicates: input.duplicates,
        skipped: input.skipped,
    };
    let mut seen = HashSet::new();
    let mut contains = db.prepare("SELECT EXISTS(SELECT 1 FROM bookmarks WHERE url=?1)")?;
    for (i, row) in input.bookmarks.iter().enumerate() {
        let Some(key) = canonical_record_url(&row.url) else {
            plan.skipped += 1;
            continue;
        };
        if !seen.insert(key.clone()) || contains.query_row([&key], |r| r.get::<_, bool>(0))? {
            plan.duplicates += 1;
        } else if plan.rows.len() == available {
            plan.skipped += 1;
        } else {
            plan.rows.push(i);
        }
    }
    Ok(plan)
}

fn bookmark_count(db: &Connection) -> StoreResult<usize> {
    let count: i64 = db.query_row("SELECT count(*) FROM bookmarks", [], |row| row.get(0))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

pub fn normalized_host(input: &str) -> Option<String> {
    let input = input.trim();
    let url = if input.contains("://") {
        web_url(input)?
    } else {
        if input.contains(['/', '?', '#', '\\', '@']) {
            return None;
        }
        web_url(&format!("https://{input}"))?
    };
    match url.host()? {
        Host::Domain(domain) => {
            let host = domain.trim_end_matches('.');
            (!host.is_empty()).then(|| host.to_ascii_lowercase())
        }
        Host::Ipv4(ip) => Some(ip.to_string()),
        Host::Ipv6(ip) => Some(format!("[{ip}]")),
    }
}

fn schema_version(db: &Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn adblock_key(input: &str) -> Option<String> {
    let host = normalized_host(input)?;
    // URL hosts can be more permissive than DNS (e.g. underscores). Keep local
    // dev hosts while refusing wildcard syntax and empty/overlong DNS labels.
    let valid = if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        ip.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        host.len() <= 253
            && host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
    };
    valid.then_some(host)
}

fn normal_groups(rows: impl IntoIterator<Item = Group>, next_id: u64) -> NormalGroups {
    let mut seen = HashSet::new();
    let mut rows = rows
        .into_iter()
        .filter_map(|mut group| {
            if group.id == 0 || group.id >= NORMAL_END || !seen.insert(group.id) {
                return None;
            }
            group.name = group_name(&group.name)?;
            Some(group)
        })
        .take(MAX_GROUPS)
        .collect::<Vec<_>>();
    rows.sort_by_key(|g| g.id);
    let next_id = next_id
        .clamp(1, NORMAL_END)
        .max(rows.last().map_or(1, |g| g.id + 1));
    NormalGroups { rows, next_id }
}

fn session_row(input: &SessionTab, groups: &HashSet<u64>) -> SessionTab {
    let mut tab = normalize_tab(input);
    // Tab group metadata may survive a local tab becoming a blank placeholder,
    // but no group reference may persist for a pinned or unknown-group row.
    tab.group_id = input
        .group_id
        .filter(|id| !input.pinned && groups.contains(id));
    tab
}

fn normalize_tab(input: &SessionTab) -> SessionTab {
    // Discard the whole snapshot for local, unsafe or corrupt URLs, not merely the address.
    let Some(url) = input.url.as_deref().and_then(web_url) else {
        return SessionTab::default();
    };
    let scroll = |n: f64| {
        if n.is_finite() {
            n.clamp(-MAX_SCROLL, MAX_SCROLL)
        } else {
            0.0
        }
    };
    let title = input
        .title
        .chars()
        .filter(|&c| !forbidden_in_state(c))
        .take(MAX_TITLE_CHARS)
        .collect::<String>()
        .trim()
        .to_owned();
    SessionTab {
        pinned: input.pinned,
        group_id: None,
        url: Some(url.to_string()),
        title,
        scroll_x: scroll(input.scroll_x),
        scroll_y: scroll(input.scroll_y),
    }
}

/// Refuse symlinked directories and explicit parent traversal. The profile is app-owned;
/// this intentionally does not claim protection against a concurrent process with write access.
pub(crate) fn check_directory(path: &Path, create: bool) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty profile directory",
        ));
    }
    let mut built = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "parent traversal in profile directory",
                ));
            }
            Component::CurDir => continue,
            _ => built.push(component),
        }
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        match fs::symlink_metadata(&built) {
            Ok(metadata) if metadata.file_type().is_dir() => (),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "profile path contains a symlink or non-directory",
                ));
            }
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                let builder = fs::DirBuilder::new();
                #[cfg(unix)]
                let builder = {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut builder = builder;
                    builder.mode(0o700);
                    builder
                };
                match builder.create(&built) {
                    Ok(()) => (),
                    Err(error)
                        if error.kind() == io::ErrorKind::AlreadyExists
                            && fs::symlink_metadata(&built)?.file_type().is_dir() => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) fn check_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profile file is a symlink or not a regular file",
        )),
        Err(error) => Err(error),
    }
}

pub(crate) fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> BrowserStore {
        BrowserStore::with_connection(Connection::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn bookmark_folders_and_atomic_edit() {
        let mut db = memory();
        db.add_folder("Reading").unwrap();
        let a = "https://example.org/";
        let b = "https://example.com/";
        assert!(!db.save_link(None, "javascript:void(0)", "x", "").unwrap());
        assert!(db.save_link(None, a, "One", "Reading").unwrap());
        assert!(db.save_link(None, b, "Two", "").unwrap());
        assert!(!db.save_link(Some(a), b, "Duplicate", "").unwrap());
        assert_eq!(db.places().unwrap()[a], "Reading");
        assert!(db.save_link(Some(a), a, "Edit", "Панель закладок").unwrap());
        db.remove_bookmark(a).unwrap();
        assert!(!db.places().unwrap().contains_key(a));
    }

    #[test]
    fn upgrade_unpinned_v2_and_roundtrip_open_and_closed_pins() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(STAGE3_SCHEMA).unwrap();
        db.execute_batch(STAGE4_SCHEMA).unwrap();
        db.execute_batch(STAGE5_SCHEMA).unwrap();
        db.execute_batch(
            "PRAGMA user_version=2;
            INSERT INTO session_tabs VALUES (0,0,'https://old.test/','Old',1,2);
            INSERT INTO session_meta VALUES (1,0);",
        )
        .unwrap();
        let mut store = BrowserStore::with_connection(db).unwrap();
        let mut saved = store.load_session().unwrap();
        assert!(!saved.tabs[0].pinned);
        let mut pin = tab(7);
        pin.pinned = true;
        saved.tabs.insert(0, pin.clone());
        saved.active = Some(1);
        saved.closed.push(pin);
        store.save_session(&saved).unwrap();
        let reopened = BrowserStore::with_connection(store.db).unwrap();
        assert_eq!(reopened.load_session().unwrap(), saved);
    }

    fn tab(number: usize) -> SessionTab {
        SessionTab {
            pinned: false,
            group_id: None,
            url: Some(format!("https://example.test/{number}")),
            title: format!("Тест {number}"),
            scroll_x: number as f64 + 0.25,
            scroll_y: number as f64 * 2.0,
        }
    }

    fn group(id: u64, name: &str) -> Group {
        Group {
            id,
            name: name.to_owned(),
            color: Color::Teal,
            collapsed: true,
        }
    }

    #[test]
    fn v2_pinned_profile_upgrades_and_group_state_survives_a_fresh_connection() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let legacy = Connection::open(&path).unwrap();
            legacy.execute_batch(STAGE3_SCHEMA).unwrap();
            legacy.execute_batch(STAGE4_SCHEMA).unwrap();
            legacy.execute_batch(STAGE5_SCHEMA).unwrap();
            legacy
                .execute_batch(
                    "PRAGMA user_version=2;
                 ALTER TABLE session_tabs ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
                 INSERT INTO session_tabs VALUES (0,0,'https://pin.test/','Pinned',1,2,1);
                 INSERT INTO session_tabs VALUES (0,1,'https://old.test/','Legacy',3,4,0);
                 INSERT INTO session_tabs VALUES (1,0,'https://old.test/closed','Closed',5,6,0);
                 INSERT INTO session_meta VALUES (1,1);",
                )
                .unwrap();
        }
        let expected = {
            let mut store = BrowserStore::open(&profile.0).unwrap();
            assert_eq!(schema_version(&store.db).unwrap(), SCHEMA_VERSION);
            let mut s = store.load_session().unwrap();
            assert_eq!(s.active, Some(1));
            assert_eq!(s.tabs[0].title, "Pinned");
            assert!(s.tabs[0].pinned);
            assert_eq!(s.tabs[1].scroll_y, 4.);
            assert_eq!(s.closed[0].title, "Closed");
            assert_eq!(s.groups, NormalGroups::default());
            s.groups = NormalGroups {
                rows: vec![group(3, "Работа"), group(9, "Пустая")],
                next_id: 11,
            };
            s.tabs[1].group_id = Some(3);
            s.tabs.push(SessionTab {
                group_id: Some(3),
                ..SessionTab::default()
            });
            s.closed[0].group_id = Some(9);
            store.save_session(&s).unwrap();
            s
        };
        let restored = BrowserStore::open(&profile.0)
            .unwrap()
            .load_session()
            .unwrap();
        assert_eq!(restored, expected);
    }

    #[test]
    fn v3_migrates_and_independent_connections_preserve_two_sessions() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let legacy = Connection::open(&path).unwrap();
            for schema in [STAGE3_SCHEMA, STAGE4_SCHEMA, STAGE5_SCHEMA] {
                legacy.execute_batch(schema).unwrap();
            }
            legacy
                .execute_batch(
                    "ALTER TABLE session_tabs ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
                )
                .unwrap();
            legacy.execute_batch(GROUP_SCHEMA).unwrap();
            legacy.execute_batch(
                "PRAGMA user_version=3;
                 INSERT INTO session_meta VALUES (1,1,11);
                 INSERT INTO tab_groups VALUES (4,'Legacy group','blue',1);
                 INSERT INTO session_tabs VALUES (0,0,'https://pin.test/','Old pin',0,2,1,NULL);
                 INSERT INTO session_tabs VALUES (0,1,'https://old.test/','Old group tab',0,15,0,4);
                 INSERT INTO session_tabs VALUES (1,0,'https://old.test/closed','Old closed',0,20,0,4);",
            ).unwrap();
            Config {
                placement: TabPlacement::Left,
                ..Config::default()
            }
            .save(&profile.0)
            .unwrap();
        }
        let mut a = BrowserStore::open(&profile.0).unwrap();
        let mut b = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(schema_version(&a.db).unwrap(), SCHEMA_VERSION);
        assert_eq!(a.restore_windows().unwrap(), vec![1]);
        assert_eq!(a.next_window_id().unwrap(), 2);
        assert_eq!(a.window_placement(1).unwrap(), None);
        let mut first = a.load_window_session(1).unwrap();
        assert_eq!(first.active, Some(1));
        assert!(first.tabs[0].pinned);
        assert_eq!(first.tabs[1].group_id, Some(4));
        assert_eq!(first.closed[0].group_id, Some(4));
        let second = Session {
            tabs: vec![
                SessionTab {
                    group_id: Some(4),
                    ..tab(2)
                },
                tab(3),
            ],
            closed: vec![tab(4)],
            active: Some(0),
            groups: NormalGroups {
                rows: vec![group(4, "Different group in B")],
                next_id: 7,
            },
        };
        b.save_window_session(2, &second, Some(TabPlacement::Right))
            .unwrap();
        first.active = Some(0);
        a.save_window_session(1, &first, Some(TabPlacement::Left))
            .unwrap();
        b.save_window_session(2, &second, Some(TabPlacement::Bottom))
            .unwrap();
        assert_eq!(a.load_window_session(1).unwrap(), first);
        assert_eq!(b.load_window_session(2).unwrap(), second);
        drop(a);
        drop(b);

        let mut reopened = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(reopened.restore_windows().unwrap(), vec![1, 2]);
        assert_eq!(
            reopened.window_placement(1).unwrap(),
            Some(TabPlacement::Left)
        );
        assert_eq!(
            reopened.window_placement(2).unwrap(),
            Some(TabPlacement::Bottom)
        );
        assert_eq!(Config::load(&profile.0).placement, TabPlacement::Left);
        assert_eq!(reopened.load_window_session(1).unwrap(), first);
        assert_eq!(reopened.load_window_session(2).unwrap(), second);
        reopened
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER fail_window_delete BEFORE DELETE ON session_meta
             WHEN OLD.id=1 BEGIN SELECT RAISE(ABORT, 'injected window close error'); END;",
            )
            .unwrap();
        assert!(reopened.delete_window_session(1).is_err());
        assert_eq!(reopened.load_window_session(1).unwrap(), first);
        assert_eq!(reopened.load_window_session(2).unwrap(), second);
        reopened
            .db
            .execute_batch("DROP TRIGGER fail_window_delete;")
            .unwrap();
        reopened.delete_window_session(1).unwrap();
        assert_eq!(reopened.restore_windows().unwrap(), vec![2]);
        assert_eq!(reopened.load_window_session(1).unwrap(), Session::default());
        assert_eq!(reopened.load_window_session(2).unwrap(), second);
    }

    #[test]
    fn windows_close_restores_only_the_final_window_and_latest_snapshot() {
        use crate::app::session_on_close;

        let profile = TestProfile::new();
        let mut store = BrowserStore::open(&profile.0).unwrap();
        let mut saved = WindowSpaces::default();
        saved.rows[0].session.tabs = vec![tab(1)];
        saved.rows[0].session.active = Some(0);
        store.save_window_spaces(1, &saved, None).unwrap();
        store.save_window_spaces(2, &saved, None).unwrap();
        let first = session_on_close(false, false, true, || unreachable!());
        store.close_window_session(1, first.as_ref(), None).unwrap();

        saved.rows[0].session.tabs[0].pinned = true;
        saved.rows[0].session.tabs.push(tab(2));
        saved.rows[0].session.active = Some(1);
        saved.rows[0].session.closed = vec![tab(3), tab(4)];
        saved.rows.push(SavedSpace {
            id: 2,
            name: "Work".into(),
            session: Session {
                tabs: vec![tab(5)],
                active: Some(0),
                ..Session::default()
            },
        });
        saved.next_id = 3;
        let last = session_on_close(true, false, true, || saved.clone());
        store
            .close_window_session(2, last.as_ref(), Some(TabPlacement::Right))
            .unwrap();
        drop(store);

        let reopened = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(reopened.restore_windows().unwrap(), vec![2]);
        assert_eq!(
            reopened.window_placement(2).unwrap(),
            Some(TabPlacement::Right)
        );
        let mut restored = reopened.load_window_spaces(2).unwrap();
        assert_eq!(restored, saved);
        assert_eq!(restored.rows[0].session.closed.pop(), Some(tab(4)));
        assert_eq!(restored.rows[0].session.closed.pop(), Some(tab(3)));
    }

    #[test]
    fn failed_final_window_close_preserves_previous_session_on_relaunch() {
        let profile = TestProfile::new();
        let mut store = BrowserStore::open(&profile.0).unwrap();
        let mut original = WindowSpaces::default();
        original.rows[0].session = Session {
            tabs: vec![tab(1), tab(2)],
            active: Some(1),
            closed: vec![tab(3)],
            ..Default::default()
        };
        store
            .save_window_spaces(1, &original, Some(TabPlacement::Left))
            .unwrap();
        // Fail after the old rows were deleted and the first new row inserted.
        store
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER fail_final_close BEFORE INSERT ON session_tabs
             WHEN NEW.bucket=0 AND NEW.ordinal=1
             BEGIN SELECT RAISE(ABORT, 'injected final snapshot failure'); END;",
            )
            .unwrap();
        let mut updated = original.clone();
        updated.rows[0].session.tabs[0] = tab(4);
        assert!(
            store
                .close_window_session(1, Some(&updated), Some(TabPlacement::Right))
                .is_err()
        );
        drop(store);

        assert_eq!(
            crate::profile_session_ids(&profile.0).unwrap(),
            (vec![1], 2)
        );
        let reopened = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(reopened.load_window_spaces(1).unwrap(), original);
        assert_eq!(
            reopened.window_placement(1).unwrap(),
            Some(TabPlacement::Left)
        );
    }

    #[test]
    fn closing_the_final_tab_keeps_only_the_bounded_reopen_stack() {
        use crate::app::session_on_close;

        let profile = TestProfile::new();
        let mut store = BrowserStore::open(&profile.0).unwrap();
        let mut saved = WindowSpaces::default();
        saved.rows[0].session.tabs = vec![tab(99)];
        saved.rows[0].session.active = Some(0);
        saved.rows[0].session.closed = (0..MAX_CLOSED_TABS).map(tab).collect();
        store.save_window_spaces(2, &saved, None).unwrap();
        let last = session_on_close(true, true, true, || saved);
        store.close_window_session(2, last.as_ref(), None).unwrap();
        drop(store);

        let reopened = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(reopened.restore_windows().unwrap(), vec![2]);
        let mut session = reopened.load_window_session(2).unwrap();
        assert!(session.tabs.is_empty());
        assert_eq!(session.active, None);
        assert_eq!(session.closed.len(), MAX_CLOSED_TABS);
        assert_eq!(session.closed.pop(), Some(tab(99)));
        assert_eq!(session.closed.pop(), Some(tab(MAX_CLOSED_TABS - 1)));
        assert_eq!(session.closed.first(), Some(&tab(1)));
    }

    #[test]
    fn closing_last_tab_stores_only_ordinary_closed_stack_and_no_live_window() {
        let mut store = memory();
        let second = Session {
            tabs: vec![tab(8)],
            active: Some(0),
            ..Session::default()
        };
        let closed = Session {
            closed: vec![tab(5)],
            ..Session::default()
        };
        store
            .save_window_session(2, &second, Some(TabPlacement::Top))
            .unwrap();
        store
            .save_window_session(3, &closed, Some(TabPlacement::Right))
            .unwrap();
        assert_eq!(store.restore_windows().unwrap(), vec![2]);
        store.delete_window_session(2).unwrap();
        // Fallback starts blank, retaining the bounded legacy reopen stack.
        assert_eq!(store.restore_windows().unwrap(), vec![3]);
        assert_eq!(store.load_window_session(3).unwrap(), closed);
        store.delete_window_session(3).unwrap();
        assert_eq!(store.restore_windows().unwrap(), vec![1]);
        assert_eq!(store.load_window_session(1).unwrap(), Session::default());
    }

    #[test]
    fn v4_spaces_migration_retains_two_windows_and_rolls_back_bulk_changes() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let legacy = Connection::open(&path).unwrap();
            for schema in [STAGE3_SCHEMA, STAGE4_SCHEMA, STAGE5_SCHEMA] {
                legacy.execute_batch(schema).unwrap();
            }
            legacy
                .execute_batch(
                    "ALTER TABLE session_tabs ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
                )
                .unwrap();
            legacy.execute_batch(GROUP_SCHEMA).unwrap();
            legacy.execute_batch(WINDOWS_SCHEMA).unwrap();
            legacy
                .execute_batch(
                    "PRAGMA user_version=4;
                 INSERT INTO session_meta VALUES (1,1,8,'left'),(2,0,9,'right');
                 INSERT INTO tab_groups VALUES (1,4,'Group A','teal',1),(2,4,'Group B','rose',0);
                 INSERT INTO session_tabs VALUES
                    (1,0,0,'https://old.test/pin','Pinned',0,4,1,NULL),
                    (1,0,1,'https://old.test/a','A',0,18,0,4),
                    (1,1,0,'https://old.test/closed','Closed',0,7,0,4),
                    (2,0,0,'https://old.test/b','B',0,2,0,4);",
                )
                .unwrap();
        }
        let mut a = BrowserStore::open(&profile.0).unwrap();
        let b = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(schema_version(&a.db).unwrap(), 5);
        assert_eq!(a.restore_windows().unwrap(), vec![1, 2]);
        assert_eq!(a.window_placement(1).unwrap(), Some(TabPlacement::Left));
        assert_eq!(b.window_placement(2).unwrap(), Some(TabPlacement::Right));
        let migrated = a.load_window_spaces(1).unwrap();
        let untouched = b.load_window_spaces(2).unwrap();
        assert_eq!(migrated.active_id, 1);
        assert_eq!(migrated.rows[0].name, DEFAULT_SPACE_NAME);
        assert_eq!(migrated.rows[0].session.active, Some(1));
        assert!(migrated.rows[0].session.tabs[0].pinned);
        assert_eq!(migrated.rows[0].session.tabs[1].scroll_y, 18.);
        assert_eq!(migrated.rows[0].session.closed[0].group_id, Some(4));
        assert_eq!(untouched.rows[0].session.groups.rows[0].id, 4);

        let mut changed = migrated.clone();
        changed.active_id = 2;
        changed.next_id = 3;
        changed.rows.push(SavedSpace {
            id: 2,
            name: "Работа".into(),
            session: Session {
                tabs: vec![SessionTab {
                    group_id: Some(8),
                    ..tab(13)
                }],
                active: Some(0),
                groups: NormalGroups {
                    rows: vec![group(8, "Moved")],
                    next_id: 9,
                },
                ..Default::default()
            },
        });
        a.db.execute_batch(
            "CREATE TEMP TRIGGER reject_space BEFORE INSERT ON spaces WHEN NEW.id=2
             BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
        assert!(a.save_window_spaces(1, &changed, None).is_err());
        assert_eq!(a.load_window_spaces(1).unwrap(), migrated);
        assert_eq!(b.load_window_spaces(2).unwrap(), untouched);
        a.db.execute_batch("DROP TRIGGER reject_space;").unwrap();
        a.save_window_spaces(1, &changed, None).unwrap();
        let fresh = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(fresh.load_window_spaces(1).unwrap(), changed);
        assert_eq!(fresh.load_window_spaces(2).unwrap(), untouched);
    }

    #[test]
    fn spaces_refuse_duplicate_names_ids_and_tab_overflow_before_writing() {
        let mut store = memory();
        let mut original = WindowSpaces::default();
        original.rows[0].session.tabs.push(tab(3));
        original.rows[0].session.active = Some(0);
        store.save_window_spaces(1, &original, None).unwrap();
        let mut template = original.clone();
        template.next_id = 3;
        template.rows.push(SavedSpace {
            id: 2,
            name: "Второе".into(),
            session: Session::default(),
        });
        for mutation in 0..5 {
            let mut bad = template.clone();
            match mutation {
                0 => bad.rows[1].name = "личное".into(),
                1 => bad.rows[1].id = 1,
                2 => bad.active_id = 91,
                3 => bad.rows[1].session.tabs = (1..=MAX_OPEN_TABS).map(tab).collect(),
                _ => bad.rows[1].name = "   ".into(),
            }
            assert!(matches!(
                store.save_window_spaces(1, &bad, None),
                Err(StoreError::InvalidSpaces)
            ));
            assert_eq!(store.load_window_spaces(1).unwrap(), original);
        }
        let mut groups = template;
        for space in &mut groups.rows {
            space
                .session
                .groups
                .rows
                .push(group(2, "Collision across spaces"));
            space.session.groups.next_id = 3;
        }
        assert!(matches!(
            store.save_window_spaces(1, &groups, None),
            Err(StoreError::InvalidSpaces)
        ));
        assert_eq!(store.load_window_spaces(1).unwrap(), original);
    }

    #[test]
    fn failed_v3_migration_keeps_legacy_version_rows_and_columns() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let legacy = Connection::open(&path).unwrap();
            legacy.execute_batch(STAGE3_SCHEMA).unwrap();
            legacy.execute_batch(STAGE4_SCHEMA).unwrap();
            legacy.execute_batch(STAGE5_SCHEMA).unwrap();
            // A pre-existing unexpected column aborts after the old pin
            // extension and group table creation, testing the whole transaction.
            legacy
                .execute_batch(
                    "PRAGMA user_version=2;
                 INSERT INTO session_tabs VALUES (0,0,'https://old.test/','Legacy',3,4);
                 ALTER TABLE session_tabs ADD COLUMN group_id TEXT;
                 INSERT INTO session_meta VALUES (1,0);",
                )
                .unwrap();
        }
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            BrowserStore::open(&profile.0),
            Err(StoreError::Sql(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        let legacy = Connection::open(&path).unwrap();
        assert_eq!(schema_version(&legacy).unwrap(), 2);
        assert!(
            !legacy
                .query_row::<bool, _, _>(
                    "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name='tab_groups')",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        );
        assert!(!legacy.query_row::<bool,_,_>(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('session_tabs') WHERE name='pinned')",[],|r|r.get(0),
        ).unwrap());
        assert_eq!(
            legacy
                .query_row::<String, _, _>(
                    "SELECT title FROM session_tabs WHERE bucket=0 AND ordinal=0",
                    [],
                    |r| r.get(0),
                )
                .unwrap(),
            "Legacy"
        );
    }

    #[test]
    fn group_storage_drops_invalid_private_or_fragmented_memberships_without_reordering() {
        use crate::tabs::groups::FIRST_PRIVATE;
        let mut store = memory();
        let mut tabs = vec![tab(1), tab(2), tab(3), tab(4), tab(5)];
        tabs[0].pinned = true;
        for (t, g) in tabs
            .iter_mut()
            .zip([Some(2), Some(2), None, Some(2), Some(FIRST_PRIVATE)])
        {
            t.group_id = g;
        }
        let mut closed = tab(10);
        closed.group_id = Some(999);
        store
            .save_session(&Session {
                tabs,
                active: Some(3),
                closed: vec![closed],
                groups: NormalGroups {
                    rows: vec![
                        group(2, "Ordinary"),
                        group(FIRST_PRIVATE, "Private secret"),
                        group(7, "bad\u{202e}"),
                    ],
                    next_id: 8,
                },
            })
            .unwrap();
        let actual = store.load_session().unwrap();
        assert_eq!(actual.groups.rows, vec![group(2, "Ordinary")]);
        assert_eq!(actual.groups.next_id, 8);
        assert_eq!(actual.active, Some(3));
        assert_eq!(
            actual
                .tabs
                .iter()
                .map(|t| t.title.clone())
                .collect::<Vec<_>>(),
            (1..=5).map(|n| format!("Тест {n}")).collect::<Vec<_>>()
        );
        assert_eq!(
            actual.tabs.iter().map(|t| t.group_id).collect::<Vec<_>>(),
            vec![None, Some(2), None, None, None]
        );
        assert!(actual.closed[0].group_id.is_none());
        let stored: i64 = store
            .db
            .query_row("SELECT count(*) FROM tab_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, 1);

        // Corrupt rows can bypass input checks, but never enter the Shell snapshot.
        store.db.execute_batch(
            "PRAGMA ignore_check_constraints=ON;
             INSERT INTO tab_groups(id,name,color,collapsed) VALUES (0,'Zero','blue',0),(8,'Unknown color','#fff',0),(9,'Bad collapse','blue',2);
             UPDATE session_tabs SET group_id=9 WHERE bucket=0 AND ordinal=2;
             UPDATE session_tabs SET group_id=2 WHERE bucket=0 AND ordinal=3;
             UPDATE space_meta SET next_group_id=1;
             PRAGMA ignore_check_constraints=OFF;"
        ).unwrap();
        let restored = store.load_session().unwrap();
        assert_eq!(restored.groups.rows, vec![group(2, "Ordinary")]);
        assert_eq!(restored.groups.next_id, 3);
        assert_eq!(
            restored.tabs.iter().map(|t| t.group_id).collect::<Vec<_>>(),
            vec![None, Some(2), None, None, None]
        );
        assert_eq!(restored.active, Some(3));
    }

    #[test]
    fn preferences_use_normalized_exact_hosts_not_same_site() {
        let store = memory();
        let prefs = SitePrefs {
            zoom_percent: 130,
            keep_loaded: true,
        };
        store
            .set_site("https://EXAMPLE.test.:443/path", prefs)
            .unwrap();
        assert_eq!(store.site("http://example.test:8080").unwrap(), prefs);
        assert_eq!(store.site("example.test").unwrap(), prefs);
        assert_eq!(
            store.site("https://sub.example.test").unwrap(),
            SitePrefs::default()
        );
        assert_eq!(
            store.site("https://example.test.other").unwrap(),
            SitePrefs::default()
        );
        assert_eq!(
            store
                .site("https://userinfo@example.test")
                .unwrap_err()
                .to_string(),
            StoreError::InvalidHost.to_string()
        );
        assert!(store.site("file:///etc/passwd").is_err());

        store
            .set_site(
                "пример.рф",
                SitePrefs {
                    zoom_percent: 0,
                    keep_loaded: true,
                },
            )
            .unwrap();
        assert_eq!(
            store
                .site("https://xn--e1afmkfd.xn--p1ai")
                .unwrap()
                .zoom_percent,
            50
        );
        store
            .set_site(
                "[::1]:7171",
                SitePrefs {
                    zoom_percent: u16::MAX,
                    keep_loaded: false,
                },
            )
            .unwrap();
        assert_eq!(
            store
                .site("http://[0:0:0:0:0:0:0:1]/")
                .unwrap()
                .zoom_percent,
            200
        );
    }

    #[test]
    fn ordered_session_and_active_index_roundtrip_with_bounded_closed_stack() {
        let mut store = memory();
        assert_eq!(store.load_session().unwrap(), Session::default());
        let session = Session {
            tabs: vec![tab(5), tab(1), tab(3)],
            active: Some(2),
            closed: (10..40).map(tab).collect(),
            ..Session::default()
        };
        store.save_session(&session).unwrap();
        let actual = store.load_session().unwrap();
        assert_eq!(actual.tabs, session.tabs);
        assert_eq!(actual.active, session.active);
        assert_eq!(
            actual.closed,
            session.closed[session.closed.len() - MAX_CLOSED_TABS..]
        );
        store.save_session(&Session::default()).unwrap();
        assert_eq!(store.load_session().unwrap(), Session::default());
        let too_many = Session {
            tabs: (0..MAX_OPEN_TABS + 1).map(tab).collect(),
            active: Some(MAX_OPEN_TABS),
            ..Session::default()
        };
        store.save_session(&too_many).unwrap();
        let actual = store.load_session().unwrap();
        assert_eq!(actual.tabs.len(), MAX_OPEN_TABS);
        assert_eq!(actual.active, Some(0));
    }

    #[test]
    fn unsafe_urls_are_blank_even_when_old_rows_are_corrupt() {
        let mut store = memory();
        let rejected = |url: &str| SessionTab {
            pinned: true,
            url: Some(url.to_owned()),
            title: "filename or injected title".to_owned(),
            scroll_x: 20.0,
            scroll_y: 600.0,
            ..SessionTab::default()
        };
        let unsafe_urls = [
            "file:///Users/Someone/local.html",
            "javascript:alert(1)",
            "http://user:pass@host/",
            "http://@host/",
            "data:text/html,Hello",
            "https:///host",
            "https://example.test\\a",
            "https://example.test/\u{202e}",
        ];
        store
            .save_session(&Session {
                tabs: unsafe_urls.iter().map(|s| rejected(s)).collect(),
                active: Some(4),
                closed: Vec::new(),
                ..Session::default()
            })
            .unwrap();
        let actual = store.load_session().unwrap();
        assert_eq!(actual.tabs, vec![SessionTab::default(); unsafe_urls.len()]);
        assert_eq!(actual.active, Some(4));
        // Simulate an old or externally corrupted row without using the new writer.
        store.db.execute(
            "UPDATE session_tabs SET url = ?1, title = 'local path', x = 900, y = 1200 WHERE bucket = 0 AND ordinal = 1",
            ["file:///Users/Someone/secret.html"],
        ).unwrap();
        assert_eq!(store.load_session().unwrap().tabs[1], SessionTab::default());
        let count = store
            .db
            .query_row(
                "SELECT count(*) FROM session_tabs WHERE url = 'file:///Users/Someone/local.html'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn scroll_values_title_and_config_are_bounded_or_defaulted() {
        let mut store = memory();
        let input = SessionTab {
            pinned: false,
            group_id: None,
            url: Some("https://EXAMPLE.test/article#toc".to_owned()),
            title: format!(" \u{202e}{}", "界".repeat(900)),
            scroll_x: f64::INFINITY,
            scroll_y: MAX_SCROLL * 7.0,
        };
        store
            .save_session(&Session {
                tabs: vec![input],
                active: Some(99),
                closed: vec![],
                ..Session::default()
            })
            .unwrap();
        let result = store.load_session().unwrap();
        assert_eq!(result.active, Some(0));
        assert_eq!(
            result.tabs[0].url.as_deref(),
            Some("https://example.test/article#toc")
        );
        assert_eq!(result.tabs[0].title, "界".repeat(299));
        assert_eq!(result.tabs[0].scroll_x, 0.0);
        assert_eq!(result.tabs[0].scroll_y, MAX_SCROLL);
        assert_eq!(Config::from_bytes(br#"{ broken"#), Config::default());
        assert_eq!(
            Config::from_bytes(br#"{"inactivity_seconds":0,"placement":"bottom"}"#),
            Config {
                inactivity_seconds: 0,
                placement: TabPlacement::Bottom,
                ..Config::default()
            }
        );
        assert_eq!(
            Config::from_bytes(br#"{"inactivity_seconds":999999,"placement":"unsupported"}"#),
            Config {
                inactivity_seconds: MAX_TIMEOUT,
                placement: TabPlacement::Top,
                ..Config::default()
            }
        );
        assert_eq!(
            Config::from_bytes(br#"{"inactivity_seconds":-1,"placement":"left"}"#),
            Config {
                inactivity_seconds: 300,
                placement: TabPlacement::Left,
                ..Config::default()
            }
        );
    }

    #[test]
    fn selection_is_local_to_the_last_saved_window_and_space() {
        let mut db = memory();
        let mut model = WindowSpaces::default();
        model.rows[0].session.tabs = vec![tab(1), tab(2)];
        model.rows[0].session.active = Some(0);
        model.rows.push(SavedSpace {
            id: 2,
            name: "Work".into(),
            session: model.rows[0].session.clone(),
        });
        model.next_id = 3;
        model.active_id = 2;
        db.save_window_spaces(1, &model, None).unwrap();
        db.save_window_spaces(2, &model, None).unwrap();
        assert!(!db.save_selection(1, 2, 1).unwrap());
        assert!(!db.save_selection(2, 1, 1).unwrap());
        assert!(!db.save_selection(2, 2, 2).unwrap());
        assert!(db.save_selection(2, 2, 1).unwrap());
        assert_eq!(db.load_window_spaces(1).unwrap(), model);
        model.rows[1].session.active = Some(1);
        assert_eq!(db.load_window_spaces(2).unwrap(), model);
    }

    #[test]
    fn selection_only_updates_metadata_until_another_connection_writes() {
        let profile = TestProfile::new();
        let mut store = BrowserStore::open(&profile.0).unwrap();
        assert!(
            !store
                .save_selection(FIRST_SESSION_WINDOW, DEFAULT_SPACE, 0)
                .unwrap()
        );
        let mut state = Session {
            tabs: vec![tab(1), tab(2)],
            active: Some(0),
            closed: vec![tab(3)],
            ..Default::default()
        };
        store.save_session(&state).unwrap();
        let before = store.db.total_changes();
        assert!(
            store
                .save_selection(FIRST_SESSION_WINDOW, DEFAULT_SPACE, 1)
                .unwrap()
        );
        assert_eq!(store.db.total_changes() - before, 1);
        state.active = Some(1);
        assert_eq!(store.load_session().unwrap(), state);
        let mut other = BrowserStore::open(&profile.0).unwrap();
        other.save_session(&Session::default()).unwrap();
        assert!(
            !store
                .save_selection(FIRST_SESSION_WINDOW, DEFAULT_SPACE, 0)
                .unwrap()
        );
        assert_eq!(store.load_session().unwrap(), Session::default());
        store.save_session(&state).unwrap();
        assert!(
            store
                .save_selection(FIRST_SESSION_WINDOW, DEFAULT_SPACE, 0)
                .unwrap()
        );
    }

    #[test]
    fn failed_save_rolls_back_order_open_and_closed_as_one_snapshot() {
        let mut store = memory();
        let old = Session {
            tabs: vec![
                SessionTab {
                    group_id: Some(1),
                    ..tab(1)
                },
                tab(2),
            ],
            active: Some(1),
            closed: vec![tab(3)],
            groups: NormalGroups {
                rows: vec![group(1, "Retained")],
                next_id: 2,
            },
        };
        store.save_session(&old).unwrap();
        store
            .db
            .execute_batch(
                "
            CREATE TEMP TRIGGER fail_closed BEFORE INSERT ON session_tabs
            WHEN NEW.bucket = 1 BEGIN SELECT RAISE(ABORT, 'intentional test error'); END;
        ",
            )
            .unwrap();
        let next = Session {
            tabs: vec![SessionTab {
                group_id: Some(2),
                ..tab(9)
            }],
            active: Some(0),
            closed: vec![tab(10)],
            groups: NormalGroups {
                rows: vec![group(2, "Failed")],
                next_id: 3,
            },
        };
        assert!(store.save_session(&next).is_err());
        assert_eq!(store.load_session().unwrap(), old);
    }
    struct TestProfile(PathBuf);

    impl TestProfile {
        fn new() -> Self {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap();
            let base = root.join("target").join("rustle-profile-tests");
            check_directory(&base, true).unwrap();
            loop {
                let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
                let path = base.join(format!("{}-{seq}", std::process::id()));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => {
                        panic!("could not create the project-local test profile: {error}")
                    }
                }
            }
        }
    }

    impl Drop for TestProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn toolbar_roundtrip_filters_unknown_controls() {
        let profile = TestProfile::new();
        let mut input = json!({"theme":"light","density":"compact","accent":"slate",
            "hidden":{"ai":true,"unknown":true},"order":["site","shield","ai","library","downloads"]});
        let config = Config {
            toolbar: toolbar_preferences(&input),
            ..Config::default()
        };
        config.save(&profile.0).unwrap();
        let saved = Config::load(&profile.0).toolbar.unwrap();
        assert_eq!(saved["hidden"]["ai"], true);
        assert!(saved["hidden"].get("unknown").is_none());
        assert_eq!(saved["order"], input["order"]);
        assert_eq!(saved["tabShape"], "theme");
        for shape in ["round", "straight", "theme", "invalid"] {
            input["tabShape"] = json!(shape);
            assert_eq!(
                toolbar_preferences(&input).unwrap()["tabShape"],
                if shape == "invalid" { "theme" } else { shape }
            );
        }
        input["order"][1] = json!("ai");
        assert!(toolbar_preferences(&input).is_none());
    }

    #[test]
    fn search_choice_survives_theme_change_and_relaunch() {
        let profile = TestProfile::new();
        let mut cfg = Config::default();
        for engine in ["google", "duckduckgo"] {
            cfg.start_page
                .merge_from_json(&json!({"search_engine":engine}));
            cfg.start_page.merge_from_json(
                &json!({"skin":"night","search_engine":"https://invalid.example"}),
            );
            cfg.save(&profile.0).unwrap();
            cfg = Config::load(&profile.0);
            assert_eq!(cfg.start_page.search_engine, engine);
        }
    }

    #[test]
    fn neon_wallpapers_restore_independently() {
        let profile = TestProfile::new();
        let mut cfg = Config::default();
        for (skin, wall) in [(Skin::Night, "white"), (Skin::Edge, "forest")] {
            cfg.start_page.merge_from_json(&json!({"skin":skin.name()}));
            assert_eq!(cfg.start_page.wallpaper(), skin.name());
            cfg.start_page.merge_from_json(&json!({"wallpaper":wall}));
        }
        cfg.save(&profile.0).unwrap();
        let mut sp = Config::load(&profile.0).start_page;
        assert_eq!(sp.wallpaper(), "forest");
        sp.merge_from_json(&json!({"skin":"night","wallpaper":"edge"}));
        assert_eq!(sp.wallpaper(), "white");
        assert!(!sp.eva);
        assert_ne!(
            crate::wallpaper::file(Skin::Night),
            crate::wallpaper::file(Skin::Edge)
        );
    }

    #[test]
    fn restore_sakuga_and_keep_three_wallpapers_separate() {
        let profile = TestProfile::new();
        let mut cfg = Config::from_bytes(br#"{"start_page":{"eva":false,"sakuga":true,"wallpaper":"custom","other_wallpaper":"circuit"}}"#);
        assert_eq!(cfg.start_page.skin, Skin::Porcelain);
        assert_eq!(cfg.start_page.wallpaper(), "custom");
        cfg.start_page
            .merge_from_json(&json!({"skin":"tokyo","wallpapers":{"classic":"white"}}));
        assert_eq!(cfg.start_page.wallpaper(), "tokyo");
        cfg.start_page
            .merge_from_json(&json!({"wallpaper":"forest"}));
        cfg.save(&profile.0).unwrap();
        let mut sp = Config::load(&profile.0).start_page;
        assert_eq!(sp.wallpaper(), "forest");
        assert!(!sp.eva);
        assert!(sp.to_json().get("wallpapers").is_none());
        sp.merge_from_json(&json!({"eva":true,"wallpaper":"porcelain"}));
        assert_eq!(sp.wallpaper(), "circuit");
        sp.merge_from_json(&json!({"skin":"porcelain"}));
        assert_eq!(sp.wallpaper(), "custom");
        sp.merge_from_json(&json!({"skin":"invalid"}));
        assert_eq!(sp.skin, Skin::Porcelain);
        let legacy = Config::from_bytes(
            br#"{"start_page":{"eva":false,"sakuga":true,"wallpaper":"manga"}}"#,
        );
        assert_eq!(legacy.start_page.wallpaper(), "porcelain");
        let mut classic = Config::from_bytes(
            br#"{"start_page":{"eva":true,"sakuga":false,"wallpaper":"forest","other_wallpaper":"custom"}}"#,
        );
        assert!(classic.start_page.eva);
        assert_eq!(classic.start_page.wallpaper(), "forest");
        classic
            .start_page
            .merge_from_json(&json!({"skin":"porcelain"}));
        assert_eq!(classic.start_page.wallpaper(), "custom");
        assert!(!classic.start_page.eva);
    }

    #[test]
    fn custom_wallpaper_roundtrip_stays_separate_from_settings() {
        let profile = TestProfile::new();
        let mut cfg = Config::default();
        cfg.start_page
            .merge_from_json(&json!({"eva":true,"wallpaper":"custom"}));
        cfg.start_page
            .merge_from_json(&json!({"eva":"off","wallpaper":"file:///invalid"}));
        cfg.save(&profile.0).unwrap();
        let photo = include_bytes!("../assets/sakura-small.jpg");
        save_private(&profile.0, crate::wallpaper::file(Skin::Classic), photo).unwrap();
        let loaded = Config::load(&profile.0);
        assert_eq!(loaded.start_page.wallpaper(), "custom");
        assert!(loaded.start_page.eva);
        let second = include_bytes!("../assets/forest-small.jpg");
        save_private(&profile.0, crate::wallpaper::file(Skin::Porcelain), second).unwrap();
        assert_eq!(
            crate::wallpaper::saved(&profile.0, Skin::Porcelain).unwrap(),
            second
        );
        assert_eq!(
            crate::wallpaper::saved(&profile.0, Skin::Classic).unwrap(),
            photo
        );
        assert!(!loaded.start_page.to_json().to_string().contains("base64"));
        save_private(&profile.0, crate::wallpaper::file(Skin::Classic), b"broken").unwrap();
        assert!(crate::wallpaper::saved(&profile.0, Skin::Classic).is_none());
    }

    #[test]
    fn stage_three_profile_migrates_and_allowlist_survives_a_fresh_connection() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let legacy = Connection::open(path).unwrap();
            legacy.execute_batch(STAGE3_SCHEMA).unwrap();
            legacy
                .execute_batch(
                    "
                INSERT INTO site_prefs (host, zoom, keep_loaded) VALUES ('example.test', 140, 1);
                INSERT INTO session_meta (id, active) VALUES (1, 1);
                INSERT INTO session_tabs (bucket, ordinal, url, title, x, y) VALUES
                    (0, 0, 'https://example.test/a', 'Page A', 0.25, 2.0),
                    (0, 1, 'https://example.test/b', 'Page B', 9.0, 88.25),
                    (1, 0, 'https://other.test/c', 'Closed', 0.0, 1.0);
            ",
                )
                .unwrap();
            assert_eq!(schema_version(&legacy).unwrap(), 0);
        }
        {
            let upgraded = BrowserStore::open(&profile.0).unwrap();
            assert_eq!(schema_version(&upgraded.db).unwrap(), SCHEMA_VERSION);
            assert_eq!(
                upgraded.site("example.test").unwrap(),
                SitePrefs {
                    zoom_percent: 140,
                    keep_loaded: true
                }
            );
            let session = upgraded.load_session().unwrap();
            assert_eq!(session.active, Some(1));
            assert_eq!(
                session
                    .tabs
                    .iter()
                    .map(|tab| tab.url.as_deref().unwrap())
                    .collect::<Vec<_>>(),
                ["https://example.test/a", "https://example.test/b"]
            );
            assert_eq!(session.tabs[1].scroll_y, 88.25);
            assert_eq!(session.closed[0].title, "Closed");
            assert!(upgraded.adblock_allowlist().unwrap().is_empty());
            assert!(!upgraded.adblock_disabled("example.test").unwrap());
            upgraded
                .set_adblock_disabled("https://ExAmPlE.test.:8443/a", true)
                .unwrap();
            upgraded.set_adblock_disabled("example.test", true).unwrap();
        }
        let reopened = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(reopened.site("example.test").unwrap().zoom_percent, 140);
        assert_eq!(reopened.load_session().unwrap().active, Some(1));
        assert_eq!(
            reopened.adblock_allowlist().unwrap(),
            HashSet::from(["example.test".to_owned()])
        );
        reopened
            .set_adblock_disabled("http://example.test:8080/b", false)
            .unwrap();
        drop(reopened);
        let reopened = BrowserStore::open(&profile.0).unwrap();
        assert!(!reopened.adblock_disabled("example.test").unwrap());
        assert!(reopened.adblock_allowlist().unwrap().is_empty());
    }

    #[test]
    fn allowlist_keys_are_exact_canonical_and_corrupt_keys_fail_closed() {
        let store = memory();
        store
            .set_adblock_disabled("https://ExAmPlE.test.:8443/a", true)
            .unwrap();
        assert!(
            store
                .adblock_disabled("http://example.test:8080/b?x=other.test")
                .unwrap()
        );
        for s in [
            "sub.example.test",
            "example.test.other",
            "notexample.test",
            "other.test",
        ] {
            assert!(!store.adblock_disabled(s).unwrap(), "{s}");
        }
        store.set_adblock_disabled("пример.рф", true).unwrap();
        store
            .set_adblock_disabled("http://[0:0:0:0:0:0:0:1]:18080/", true)
            .unwrap();
        assert!(
            store
                .adblock_disabled("https://xn--e1afmkfd.xn--p1ai/")
                .unwrap()
        );
        assert!(store.adblock_disabled("[::1]").unwrap());
        for s in [
            "*.test",
            "https://*.test/",
            "other.test/a",
            "file:///home/secret",
            "https://me:pass@other.test",
            "https://@other.test",
            "http://",
            "",
            ".test",
        ] {
            assert!(
                matches!(
                    store.set_adblock_disabled(s, true),
                    Err(StoreError::InvalidHost)
                ),
                "{s}"
            );
        }
        // Invalid writes to SQLite outside the API should not become active exceptions.
        store
            .db
            .execute_batch(
                "
            INSERT INTO adblock_allowlist (host) VALUES ('*.test'), ('OTHER.test'),
                ('https://evil.test/path'), ('sub..example.test'), (x'FFFFFFFF');
        ",
            )
            .unwrap();
        assert!(!store.adblock_disabled("other.test").unwrap());
        assert_eq!(
            store.adblock_allowlist().unwrap(),
            HashSet::from([
                "example.test".to_owned(),
                "xn--e1afmkfd.xn--p1ai".to_owned(),
                "[::1]".to_owned(),
            ])
        );
    }

    #[test]
    fn future_schema_is_refused_and_bytes_are_unchanged() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let future = Connection::open(&path).unwrap();
            future.execute_batch("CREATE TABLE future_only (id INTEGER PRIMARY KEY); INSERT INTO future_only VALUES (42);").unwrap();
            future.pragma_update(None, "user_version", 99).unwrap();
        }
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            BrowserStore::open(&profile.0),
            Err(StoreError::UnsupportedSchema(99))
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn config_preserves_old_fields_and_has_three_independent_adblock_toggles() {
        let profile = TestProfile::new();
        fs::write(
            profile.0.join(CONFIG_FILE),
            br#"{"inactivity_seconds":42,"placement":"right"}"#,
        )
        .unwrap();
        let mut config = Config::load(&profile.0);
        assert_eq!(config.inactivity_seconds, 42);
        assert_eq!(config.placement, TabPlacement::Right);
        assert!(config.adblock_network);
        assert!(config.adblock_cosmetic);
        assert!(!config.adblock_scriptlets);
        assert!(config.adblock_youtube);
        config.adblock_youtube = false;
        assert!(config.adblock_sponsor);
        config.adblock_sponsor = false;
        config.adblock_network = false;
        config.adblock_cosmetic = false;
        config.adblock_scriptlets = true;
        config.save(&profile.0).unwrap();
        assert_eq!(Config::load(&profile.0), config);
        let malformed = Config::from_bytes(
            br#"{"adblock_network":"false","adblock_cosmetic":null,"adblock_scriptlets":1,"adblock_youtube":0,"adblock_sponsor":"false"}"#,
        );
        assert_eq!(malformed, Config::default());
        config.start_page.merge_from_json(&json!({
            "wallpaper": "mountains",
            "eva": false,
            "clock_style": "glass",
            "scale_percent": 999,
            "clock_size": 999,
            "dim_percent": 50,
            "tiles": [
                {"title": "Good", "url": "https://example.test/"},
                {"title": "Bad", "url": "javascript:alert(1)"}
            ]
        }));
        assert_eq!(config.start_page.wallpaper(), "mountains");
        assert!(!config.start_page.eva);
        assert_eq!(config.start_page.clock_style, "glass");
        assert_eq!(config.start_page.scale_percent, 130);
        assert_eq!(config.start_page.clock_size, 180);
        config.start_page.merge_from_json(&json!({"clock_size": 1}));
        assert_eq!(config.start_page.clock_size, 60);
        config
            .start_page
            .merge_from_json(&json!({"clock_size": "bad"}));
        assert_eq!(config.start_page.clock_size, 60);
        assert_eq!(config.start_page.dim_percent, 50);
        assert_eq!(config.start_page.tiles.len(), 1);
        assert_eq!(config.start_page.tiles[0].url, "https://example.test/");
        config.save(&profile.0).unwrap();
        assert_eq!(Config::load(&profile.0).start_page, config.start_page);
    }
    #[test]
    fn v1_migration_preserves_legacy_data_and_reopens_fresh_records() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        let old_config = br#"{"placement":"bottom","inactivity_seconds":51}"#;
        fs::write(profile.0.join(CONFIG_FILE), old_config).unwrap();
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(STAGE3_SCHEMA).unwrap();
            old.execute_batch(STAGE4_SCHEMA).unwrap();
            old.execute_batch(
                "
                PRAGMA user_version=1;
                INSERT INTO adblock_allowlist (host) VALUES ('example.test');
                INSERT INTO site_prefs VALUES ('example.test',125,1);
                INSERT INTO session_meta VALUES (1,0);
                INSERT INTO session_tabs VALUES (0,0,'https://example.test/saved','Old tab',0,12);
                INSERT INTO session_tabs VALUES (1,0,'https://example.test/closed','Closed',0,36);
            ",
            )
            .unwrap();
        }
        {
            let mut store = BrowserStore::open(&profile.0).unwrap();
            assert_eq!(schema_version(&store.db).unwrap(), SCHEMA_VERSION);
            assert_eq!(
                store.site("example.test").unwrap(),
                SitePrefs {
                    zoom_percent: 125,
                    keep_loaded: true
                }
            );
            assert!(store.adblock_disabled("example.test").unwrap());
            let session = store.load_session().unwrap();
            assert_eq!(session.active, Some(0));
            assert_eq!(session.tabs[0].scroll_y, 12.);
            assert_eq!(session.closed[0].title, "Closed");
            assert!(store.list_history(10).unwrap().is_empty());
            assert!(store.list_bookmarks(10).unwrap().is_empty());
            store
                .record_visit("https://example.test/entry", "Entry")
                .unwrap();
            store
                .upsert_bookmark("https://example.test/saved", "Bookmark")
                .unwrap();
        }
        let store = BrowserStore::open(&profile.0).unwrap();
        assert_eq!(schema_version(&store.db).unwrap(), SCHEMA_VERSION);
        assert_eq!(store.list_history(10).unwrap()[0].title, "Entry");
        assert_eq!(store.list_bookmarks(10).unwrap()[0].title, "Bookmark");
        assert_eq!(store.load_session().unwrap().tabs[0].title, "Old tab");
        assert_eq!(fs::read(profile.0.join(CONFIG_FILE)).unwrap(), old_config);
    }

    #[test]
    fn failed_stage_five_migration_rolls_back_partial_schema() {
        let profile = TestProfile::new();
        let path = profile.0.join(DB_FILE);
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(STAGE3_SCHEMA).unwrap();
            old.execute_batch(STAGE4_SCHEMA).unwrap();
            old.execute_batch(
                "
                PRAGMA user_version=1;
                INSERT INTO adblock_allowlist (host) VALUES ('keep.test');
                CREATE TABLE history_visits (something TEXT);
            ",
            )
            .unwrap();
        }
        // history_visits already exists, after bookmarks and its index were created.
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            BrowserStore::open(&profile.0),
            Err(StoreError::Sql(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        let check = Connection::open(&path).unwrap();
        assert_eq!(schema_version(&check).unwrap(), 1);
        assert!(
            !check
                .query_row::<bool, _, _>(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='bookmarks')",
                    [],
                    |r| r.get(0)
                )
                .unwrap()
        );
    }

    #[test]
    fn record_urls_require_web_urls_and_canonicalize() {
        assert_eq!(
            canonical_record_url("HTTPS://ExAMPle.test:443/dir/../a?q=1#section").as_deref(),
            Some("https://example.test/a?q=1#section")
        );
        assert_eq!(
            canonical_record_url("http://[::1]:8080/").as_deref(),
            Some("http://[::1]:8080/")
        );
        assert_eq!(
            canonical_record_url("https://пример.рф").as_deref(),
            Some("https://xn--e1afmkfd.xn--p1ai/")
        );
        for bad in [
            "http:example.test",
            "https:///example.test",
            "https://",
            "//example.test",
            "example.test",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///example.test",
            "/private.txt",
            "https://u:p@example.test",
            "https://@example.test",
            "https://user@example.test",
            "https://example.test\\x",
            "https://example.test/ x",
            " https://example.test",
            "https://example.test/\n",
            "https://example.test/\u{202e}",
            "https://*.test/",
            "https://example..test/",
        ] {
            assert!(canonical_record_url(bad).is_none(), "{bad:?}");
        }
        assert!(
            canonical_record_url(&format!(
                "https://example.test/{}",
                "x".repeat(MAX_RECORD_URL_BYTES)
            ))
            .is_none()
        );
        assert!(
            canonical_record_url(&format!("https://example.test/{}", "é".repeat(1500))).is_none()
        );
    }

    fn import_input(rows: &[(String, String, Option<u64>)]) -> crate::bookmarks_html::ImportResult {
        crate::bookmarks_html::ImportResult {
            bookmarks: rows
                .iter()
                .map(
                    |(url, title, added_at)| crate::bookmarks_html::HtmlBookmark {
                        url: url.clone(),
                        title: title.clone(),
                        added_at: *added_at,
                    },
                )
                .collect(),
            duplicates: 0,
            skipped: 0,
        }
    }
    fn apply_fixture(
        store: &mut BrowserStore,
        rows: &[(String, String, Option<u64>)],
    ) -> StoreResult<(usize, usize)> {
        let input = import_input(rows);
        let plan = store.preview_bookmarks(&input)?;
        match store.apply_bookmarks(&input, &plan)? {
            ImportDecision::Applied(n) => Ok((n, plan.duplicates + plan.skipped)),
            ImportDecision::Changed(_) => panic!("unmodified fixture changed"),
        }
    }
    #[test]
    fn import_revalidates_exact_frozen_selection_even_when_counts_stay_equal() {
        let mut db = memory();
        let input = import_input(&[
            ("https://a.test/".into(), "A".into(), None),
            ("https://b.test/".into(), "B".into(), None),
        ]);
        db.upsert_bookmark("https://a.test/", "Original A").unwrap();
        let initial = db.preview_bookmarks(&input).unwrap();
        assert_eq!(initial.rows, [1]);
        assert_eq!(db.list_bookmarks(10).unwrap().len(), 1);
        db.remove_bookmark("https://a.test/").unwrap();
        db.upsert_bookmark("https://b.test/", "Original B").unwrap();
        let ImportDecision::Changed(fresh) = db.apply_bookmarks(&input, &initial).unwrap() else {
            panic!("stale consent applied")
        };
        assert_eq!(fresh.rows, [0]);
        assert_eq!(initial.duplicates, fresh.duplicates);
        assert_eq!(db.list_bookmarks(10).unwrap().len(), 1);
        assert!(matches!(
            db.apply_bookmarks(&input, &fresh),
            Ok(ImportDecision::Applied(1))
        ));
        let rows = db.list_bookmarks(10).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.title == "Original B"));
    }

    #[test]
    fn bookmarks_merge_preserving_existing_and_rollback_on_failure() {
        fn item(url: &str, title: &str, time: Option<u64>) -> (String, String, Option<u64>) {
            (url.to_owned(), title.to_owned(), time)
        }
        let mut store = memory();
        store
            .upsert_bookmark("https://example.test/#kept", "Kept ✓")
            .unwrap();
        let kept = store.list_bookmarks(1).unwrap().remove(0);
        let result = apply_fixture(
            &mut store,
            &[
                item(
                    "https://EXAMPLE.test:443/#kept",
                    "Foreign replacement",
                    Some(99),
                ),
                item("https://example.test/first", "   First \n 🐚  ", Some(120)),
                item("https://example.test/first", "Later duplicate", Some(240)),
                item("https://u:p@example.test/ignore", "ignored", None),
                item("file:///missing", "ignored", None),
                item(
                    "https://example.test/future",
                    "Huge timestamp",
                    Some(u64::MAX),
                ),
            ],
        )
        .unwrap();
        assert_eq!(result, (2, 4));
        let bookmarks = store.list_bookmarks(30).unwrap();
        assert!(bookmarks.contains(&kept));
        assert_eq!(
            bookmarks.last().unwrap(),
            &Bookmark {
                url: "https://example.test/first".into(),
                title: "First 🐚".into(),
                created_at_ms: 120_000
            }
        );
        assert!(
            bookmarks
                .iter()
                .find(|b| b.url.ends_with("future"))
                .unwrap()
                .created_at_ms
                <= now_ms()
        );
        store
            .upsert_bookmark("https://example.test/#kept", "New title")
            .unwrap();
        let changed = store
            .list_bookmarks(30)
            .unwrap()
            .into_iter()
            .find(|b| b.url == kept.url)
            .unwrap();
        assert_eq!(changed.created_at_ms, kept.created_at_ms);
        assert_eq!(changed.title, "New title");
        store
            .db
            .execute_batch(
                "
            CREATE TRIGGER fail_bookmark_import BEFORE INSERT ON bookmarks
            WHEN NEW.url='https://example.test/abort' BEGIN SELECT RAISE(ABORT,'fixture'); END;
        ",
            )
            .unwrap();
        assert!(
            apply_fixture(
                &mut store,
                &[
                    item("https://example.test/transient", "Must roll back", None),
                    item("https://example.test/abort", "", None)
                ]
            )
            .is_err()
        );
        assert_eq!(store.list_bookmarks(30).unwrap().len(), 3);
        assert!(store.remove_bookmark("https://EXAMPLE.TEST/first").unwrap());
        assert!(!store.remove_bookmark("https://example.test/first").unwrap());
        assert!(matches!(
            store.remove_bookmark("file:///a"),
            Err(StoreError::InvalidRecordUrl)
        ));
    }

    #[test]
    fn visits_strip_fragments_coalesce_and_ignore_invalid_rows() {
        let mut store = memory();
        store
            .upsert_bookmark("https://example.test#anchor", "Bookmark")
            .unwrap();
        let clean = "https://example.test/?q=test";
        store
            .record_visit(&format!("{clean}#a"), "first title")
            .unwrap();
        store
            .record_visit(&format!("{clean}#b"), "updated title")
            .unwrap();
        let history = store.list_history(100).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].url, clean);
        assert_eq!(history[0].title, "updated title");
        store
            .record_visit("https://example.test/other", &"🐚".repeat(321))
            .unwrap();
        store.record_visit(clean, "back again").unwrap();
        assert!(matches!(
            store.record_visit("https://user:pass@example.test", "never"),
            Err(StoreError::InvalidRecordUrl)
        ));
        assert!(matches!(
            store.record_visit("file:///private", "never"),
            Err(StoreError::InvalidRecordUrl)
        ));
        store
            .db
            .execute_batch(
                "
            INSERT INTO history_visits (url,title,visited_at_ms) VALUES
                ('javascript:alert(1)','unsafe',0),
                ('https://example.test/#should-be-absent','tampered hash',0),
                (CAST(x'FF' AS TEXT),'malformed',0);
            INSERT INTO bookmarks VALUES ('file:///secret','tampered',0);
        ",
            )
            .unwrap();
        let history = store.list_history(100).unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].title, "back again");
        assert_eq!(history[1].title.chars().count(), 300);
        assert_eq!(history[2].title, "updated title");
        assert_eq!(
            store.list_bookmarks(100).unwrap()[0].url,
            "https://example.test/#anchor"
        );
    }

    #[test]
    fn caps_keep_newest_history_and_do_not_evict_bookmarks() {
        let mut store = memory();
        store
            .db
            .execute(
                "WITH RECURSIVE n(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM n WHERE id<?1)
             INSERT INTO history_visits(id,url,title,visited_at_ms)
             SELECT id,'https://test.invalid/' || id,'',id FROM n",
                [MAX_HISTORY as i64],
            )
            .unwrap();
        store
            .record_visit("https://test.invalid/new", "new")
            .unwrap();
        assert_eq!(store.list_history(1).unwrap()[0].title, "new");
        assert_eq!(store.list_history(0).unwrap().len(), 0);
        let visits = store.list_history(usize::MAX).unwrap();
        assert_eq!(visits.len(), MAX_HISTORY);
        assert_eq!(visits.last().unwrap().url, "https://test.invalid/2");
        store
            .db
            .execute(
                "WITH RECURSIVE n(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM n WHERE id<?1)
             INSERT INTO bookmarks(url,title,created_at_ms)
             SELECT 'https://test.invalid/' || id,'',id FROM n",
                [MAX_BOOKMARKS as i64],
            )
            .unwrap();
        assert!(matches!(
            store.upsert_bookmark("https://test.invalid/new", "new"),
            Err(StoreError::BookmarksFull)
        ));
        store
            .upsert_bookmark("https://test.invalid/1", "existing")
            .unwrap();
        let result = apply_fixture(
            &mut store,
            &[("https://test.invalid/new".into(), "new".into(), None)],
        )
        .unwrap();
        assert_eq!(result, (0, 1));
        let bookmarks = store.list_bookmarks(usize::MAX).unwrap();
        assert_eq!(bookmarks.len(), MAX_BOOKMARKS);
        assert_eq!(bookmarks.last().unwrap().title, "existing");
        assert!(matches!(
            apply_fixture(
                &mut store,
                &vec![(String::new(), String::new(), None); MAX_IMPORT_ROWS + 1]
            ),
            Err(StoreError::ImportTooLarge)
        ));
    }
}
