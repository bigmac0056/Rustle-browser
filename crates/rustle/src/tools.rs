//! Profile-local tab sets. The shell only sees labels and opaque identifiers.
use super::*;
use crate::storage::{check_file, create_private_file, save_private};
use std::{
    io::{Read, Write},
    path::Path,
};

const FILE: &str = "tab-sets.json";
const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    key: String,
    name: String,
    tags: String,
    color: String,
    urls: Vec<String>,
}

fn label(text: &str) -> bool {
    text.chars().count() <= 80 && !text.chars().any(char::is_control)
}
fn valid(set: &Set) -> bool {
    !set.name.trim().is_empty()
        && label(&set.name)
        && label(&set.tags)
        && matches!(set.color.as_str(), "blue" | "green" | "orange" | "purple")
        && set.key.parse::<u128>().is_ok()
        && (1..=storage::MAX_OPEN_TABS).contains(&set.urls.len())
        && set.urls.iter().all(|url| backend::is_network(url))
}
fn load(dir: &Path) -> AppResult<Vec<Set>> {
    let path = dir.join(FILE);
    check_file(&path)?;
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("set size".into());
    }
    let sets: Vec<Set> = serde_json::from_slice(&bytes)?;
    if sets.len() > 100 || !sets.iter().all(valid) {
        return Err("invalid set".into());
    }
    Ok(sets)
}
fn stamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string()
}
fn write_output(dir: &Path, suffix: &str, data: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("Rustle-{}-{suffix}", stamp()));
    let mut file = create_private_file(&path)?;
    if let Err(err) = file.write_all(data).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(err);
    }
    Ok(())
}
fn portable(c: &Config) -> Value {
    json!({"version":1,"toolbar":c.toolbar.as_ref().and_then(storage::toolbar_preferences),
        "placement":c.placement.as_str(),"inactivity_seconds":c.inactivity_seconds,
        "adblock_network":c.adblock_network,"adblock_cosmetic":c.adblock_cosmetic,
        "adblock_youtube":c.adblock_youtube,"adblock_sponsor":c.adblock_sponsor,
        "adblock_scriptlets":c.adblock_scriptlets,
        "start_page":{"clock_visible":c.start_page.clock_visible,"search_engine":c.start_page.search_engine,
        "clock_size":c.start_page.clock_size,"clock_date":c.start_page.clock_date,
        "clock_seconds":c.start_page.clock_seconds,"clock_12h":c.start_page.clock_12h}})
}
fn translation_scope(obj: &Value) -> Option<&'static str> {
    let fields = obj.as_object()?;
    if fields.len() != 5
        || obj["action"] != "browserTool"
        || obj["op"] != "translate"
        || obj["v"].as_u64() != Some(1)
        || !obj["id"].is_string()
    {
        return None;
    }
    Some(if obj["selection"].as_bool()? {
        "selection"
    } else {
        "page"
    })
}

#[cfg(target_os = "macos")]
fn disk_cache_size(root: &std::path::Path) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let mut size = 0u64;
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        if let Err(e) = crate::storage::check_directory(&dir, false) {
            if e.kind() == std::io::ErrorKind::NotFound {
                continue;
            }
            return Err(e);
        }
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let meta = match entry.metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                result => result?,
            };
            if meta.is_dir() {
                pending.push(entry.path())
            } else if meta.is_file() {
                size = size.saturating_add(meta.blocks().saturating_mul(512))
            }
        }
    }
    Ok(size)
}

impl App {
    pub(super) fn browser_tool(&mut self, obj: &Value) -> AppResult<()> {
        let op = obj["op"].as_str().unwrap_or("");
        let field = |k: &str| obj[k].as_str().unwrap_or("").trim().to_owned();
        let tab = &self.tabs[self.current()];
        match op {
            #[cfg(target_os = "macos")]
            "cacheSize" | "cacheClear" if self.appearance => {
                let request = obj["request"].as_u64().ok_or("missing cache request")?;
                let store = self.profile.normal_webstore.get().ok_or("no web store")?;
                let path = store.cache_path();
                let proxy = self.proxy.clone();
                let id = self.active;
                let clear = op == "cacheClear";
                let report = move || {
                    let proxy = proxy.clone();
                    let path = path.clone();
                    std::thread::spawn(move || {
                        let size = path.and_then(|p| disk_cache_size(&p).ok());
                        let _ = proxy.send_event(Message::CacheSize(id, request, size, clear));
                    });
                };
                if clear {
                    store.clear_cache(report)
                } else {
                    report()
                }
            }
            #[cfg(target_os = "macos")]
            "memory" | "memorySave" | "memoryFree" if self.appearance => {
                if op == "memorySave" {
                    self.budget
                        .save(&self.dir, serde_json::from_value(obj["settings"].clone())?)?;
                } else if op == "memoryFree" {
                    let keys = self
                        .tabs
                        .iter()
                        .filter(|t| t.id != self.active && !t.private && t.view.is_some())
                        .map(Tab::key)
                        .collect();
                    self.budget.request(keys);
                }
                let (total, usage) = crate::memory_saver::sample(&self.tabs);
                let rows: Vec<_> = self
                    .tabs
                    .iter()
                    .filter(|t| !t.private && self.tab_visible(t))
                    .map(|t| {
                        json!({
                            "id": t.id.to_string(),
                            "live": t.view.is_some(),
                            "bytes": usage.get(&t.id)
                        })
                    })
                    .collect();
                let data =
                    json!({"total":total,"settings":self.budget.settings,"rows":rows,"op":op});
                self.shell_js(&format!(
                    "window.rustleUi.memory('{}',{})",
                    self.active, data
                ))?;
            }
            "translate" if backend::is_network(tab.url()) => {
                if let Some(scope) = translation_scope(obj) {
                    self.translation_command(scope)?;
                }
            }
            "reader" if backend::is_network(tab.url()) => {
                self.content()
                    .evaluate_script(include_str!("../assets/reader.js"))?;
            }
            "export" => {
                write_output(
                    &self.downloads.borrow().output_dir(),
                    "settings.json",
                    &serde_json::to_vec_pretty(&portable(&self.config))?,
                )?;
                self.status("Настройки сохранены в загрузках")?;
            }
            #[cfg(target_os = "macos")]
            "page" | "viewport" if backend::is_network(tab.url()) => {
                if op == "viewport" {
                    self.capture_png(None);
                    return Ok(());
                }
                self.measure_page(false)?;
            }
            "sets" | "saveSet" | "removeSet" | "openSet" => {
                if self.store.is_none() {
                    return Ok(());
                }
                let mut sets = load(&self.dir)?;
                if op == "saveSet" {
                    let urls = self
                        .tabs
                        .iter()
                        .filter(|t| {
                            !t.private
                                && t.space == self.spaces.active
                                && backend::is_network(t.url())
                        })
                        .map(|t| t.url().to_owned())
                        .collect();
                    let set = Set {
                        key: stamp(),
                        name: field("name"),
                        tags: field("tags"),
                        color: field("color"),
                        urls,
                    };
                    if !valid(&set) || sets.len() >= 100 {
                        return self
                            .status("Укажите название и откройте сайты. Лимит — 100 наборов.");
                    }
                    sets.insert(0, set);
                } else if op != "sets" {
                    let key = field("key");
                    let Some(index) = sets.iter().position(|s| s.key == key) else {
                        return self.status("Обновите список наборов");
                    };
                    let set = sets.remove(index);
                    if op == "openSet" {
                        if self.tabs.len() + set.urls.len() > storage::MAX_OPEN_TABS {
                            return self.status("Недостаточно места для всех вкладок");
                        }
                        let first = self.next;
                        for url in set.urls {
                            let id = self.next;
                            self.next = self.next.checked_add(1).ok_or("tab id")?;
                            let mut t = Tab::new(
                                id,
                                SessionTab {
                                    url: Some(url),
                                    ..Default::default()
                                },
                            );
                            t.space = self.spaces.active;
                            self.tabs.insert(self.space_end(t.space, false, false), t);
                        }
                        self.select(first, true)?;
                        return self.save();
                    }
                }
                if op != "sets" {
                    let data = serde_json::to_vec(&sets)?;
                    if data.len() as u64 > LIMIT {
                        return self.status("Библиотека заполнена");
                    }
                    save_private(&self.dir, FILE, &data)?;
                }
                let rows:Vec<_>=sets.iter().map(|s|json!({"key":s.key,"name":s.name,"tags":s.tags,"color":s.color,"count":s.urls.len()})).collect();
                self.shell_js(&format!(
                    "window.rustleUi.tabSets('{}',{})",
                    self.active,
                    json!(rows)
                ))?;
            }
            _ => return self.status("Откройте обычную веб-страницу"),
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl App {
    fn measure_page(&self, retry: bool) -> AppResult<()> {
        let tab = &self.tabs[self.current()];
        let key = tab.key();
        let address = tab.url().to_owned();
        let proxy = self.proxy.clone();
        self.content().evaluate_script_with_callback(
            "(()=>{const d=document.scrollingElement||document.documentElement;return [innerWidth,innerHeight,Math.max(d.scrollWidth,innerWidth),Math.max(d.scrollHeight,innerHeight)]})()",
            move |s| {
                let size=if s.len()<100 {s} else {String::new()};
                let _=proxy.send_event(Message::PageSize(key,address.clone(),size,retry));
            }
        )?;
        Ok(())
    }
    #[allow(unsafe_code)]
    pub(super) fn page_size(
        &self,
        key: ViewKey,
        address: &str,
        raw: &str,
        retry: bool,
    ) -> AppResult<()> {
        let t = &self.tabs[self.current()];
        if t.private
            || t.key() != key
            || t.url() != address
            || self.content().url().ok().as_deref() != Some(address)
        {
            return Ok(());
        }
        let Ok([viewport, visible, width, height]) = serde_json::from_str::<[f64; 4]>(raw) else {
            return self.status("Размер страницы недоступен");
        };
        if viewport < 1. || visible < 1. || width < viewport || height < visible {
            return self.status("Некорректный размер страницы");
        }
        use wry::WebViewExtMacOS;
        // SAFETY: access the active WKWebView on the UI thread.
        let (size, zoom) = unsafe {
            let web = self.content().web.webview();
            (web.bounds().size, web.pageZoom())
        };
        if (viewport * zoom - size.width).abs() > zoom
            || (visible * zoom - size.height).abs() > zoom
        {
            return if retry {
                self.status("Размер окна изменился. Повторите снимок.")
            } else {
                self.measure_page(true)
            };
        }
        self.capture_png(Some((width * zoom, height * zoom)));
        Ok(())
    }

    #[allow(unsafe_code)]
    fn capture_png(&self, dimensions: Option<(f64, f64)>) {
        use block2::RcBlock;
        use objc2::{AnyThread, MainThreadMarker};
        use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
        use objc2_foundation::{NSData, NSDictionary, NSError, NSPoint, NSRect, NSSize};
        use objc2_web_kit::{WKPDFConfiguration, WKSnapshotConfiguration};
        use wry::WebViewExtMacOS;
        let mtm = MainThreadMarker::new().expect("UI thread");
        let dir = self.downloads.borrow().output_dir();
        let proxy = self.proxy.clone();
        let save = move |image: Option<&NSImage>| {
            let png = image
                .and_then(|i| i.TIFFRepresentation())
                .and_then(|data| NSBitmapImageRep::imageRepWithData(&data))
                // SAFETY: empty dictionary uses default PNG encoding properties.
                .and_then(|rep| unsafe {
                    rep.representationUsingType_properties(
                        NSBitmapImageFileType::PNG,
                        &NSDictionary::new(),
                    )
                });
            let ok = png.is_some_and(|data| write_output(&dir, "page.png", &data.to_vec()).is_ok());
            let _ = proxy.send_event(Message::ShotDone(ok));
        };
        // SAFETY: WKWebView and AppKit run on the main thread. WebKit copies each
        // block and owns its nullable parameters throughout the callback.
        unsafe {
            let web = self.content().web.webview();
            if let Some((x, y)) = dimensions {
                let w = x.ceil();
                let h = y.ceil();
                if !(1.0..=32767.).contains(&w)
                    || !(1.0..=32767.).contains(&h)
                    || w * h > 24_000_000.
                {
                    let _ = self.status(
                        "Страница слишком большая. Уменьшите масштаб или снимите видимую область.",
                    );
                    return;
                }
                let config = WKPDFConfiguration::new(mtm);
                config.setRect(NSRect::new(NSPoint::new(0., 0.), NSSize::new(w, h)));
                let done = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
                    let image = data
                        .as_ref()
                        .filter(|_| error.is_null())
                        .and_then(|d| NSImage::initWithData(NSImage::alloc(), d));
                    save(image.as_deref());
                });
                web.createPDFWithConfiguration_completionHandler(Some(&config), &done);
            } else {
                let config = WKSnapshotConfiguration::new(mtm);
                config.setAfterScreenUpdates(true);
                let done = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
                    save(image.as_ref().filter(|_| error.is_null()));
                });
                web.takeSnapshotWithConfiguration_completionHandler(Some(&config), &done);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sets_are_data_only_and_reject_local_or_credential_urls() {
        let mut set = Set {
            key: "1".into(),
            name: "Work".into(),
            tags: "rust, docs".into(),
            color: "blue".into(),
            urls: vec!["https://example.test/".into()],
        };
        assert!(valid(&set));
        for bad in [
            "file:///tmp/private",
            "javascript:alert(1)",
            "https://me:pass@example.test/",
            "about:blank",
        ] {
            set.urls[0] = bad.into();
            assert!(!valid(&set));
        }
        set.urls.clear();
        assert!(!valid(&set));
    }
    #[test]
    fn translation_ipc_accepts_only_a_boolean_scope_and_no_content() {
        let mut command =
            json!({"v":1,"action":"browserTool","op":"translate","id":"7","selection":false});
        assert_eq!(translation_scope(&command), Some("page"));
        command["selection"] = json!("true");
        assert_eq!(translation_scope(&command), None);
        command["selection"] = json!(true);
        assert_eq!(translation_scope(&command), Some("selection"));
        command["text"] = json!("untrusted");
        assert_eq!(translation_scope(&command), None);
    }
    #[test]
    fn settings_export_does_not_serialize_profile_data() {
        let cfg = Config {
            toolbar: Some(json!({"secret":"token"})),
            ..Default::default()
        };
        let settings = portable(&cfg);
        assert!(settings["toolbar"].is_null());
        assert!(settings["start_page"].get("tiles").is_none());
        assert!(settings["start_page"].get("wallpapers").is_none());
        assert_eq!(settings["placement"], "top");
    }
}
