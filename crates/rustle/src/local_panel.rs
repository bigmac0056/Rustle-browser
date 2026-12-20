//! Local, permission-free Manifest V3 action popups. No extension runtime or site access.
use base64::{Engine, engine::general_purpose::STANDARD};
use rustle_core::{Bounds, TabLayout};
use serde_json::Value;
use std::{fs, io::Read, path::Path};

pub struct Panel {
    pub name: String,
    pub html: String,
}

pub fn anchor(obj: &Value, shell: Bounds) -> Option<(f64, f64)> {
    let x = obj.get("x")?.as_u64()? as f64;
    let y = obj.get("y")?.as_u64()? as f64;
    (obj.as_object()?.len() == 4
        && obj["action"] == "openExtensions"
        && obj["v"] == 1
        && x <= shell.width
        && y <= shell.height)
        .then_some((shell.x + x, shell.y + y))
}

pub fn bounds(layout: TabLayout, at: (f64, f64)) -> Option<Bounds> {
    let b = layout.content;
    if b.width < 180. || b.height < 120. {
        return None;
    }
    let width = b.width.min(380.);
    let height = b.height.min(490.);
    Some(Bounds {
        x: (at.0 - width / 2.).clamp(b.x, (b.x + b.width - width).max(b.x)),
        y: at.1.clamp(b.y, (b.y + b.height - height).max(b.y)),
        width,
        height,
    })
}

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        // Also refuse junctions and other reparse points.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn read(root: &Path, path: &str, remaining: &mut usize) -> Option<Vec<u8>> {
    let mut file = root.to_owned();
    for segment in path.split('/') {
        if segment.is_empty()
            || segment.ends_with('.')
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return None;
        }
        #[cfg(target_os = "windows")]
        {
            let stem = segment.split('.').next()?.to_ascii_uppercase();
            if matches!(stem.as_str(), "CON" | "AUX" | "PRN" | "NUL")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
            {
                return None;
            }
        }
        file.push(segment);
        if !regular(&file.symlink_metadata().ok()?) {
            return None;
        }
    }
    if !file.is_file() {
        return None;
    }
    let mut data = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(*remaining as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    *remaining = remaining.checked_sub(data.len())?;
    Some(data)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn popup(manifest: &Value) -> Option<(&str, &str)> {
    if manifest["manifest_version"] != 3
        || !manifest.as_object()?.keys().all(|k| match k.as_str() {
            "manifest_version" | "name" | "version" | "description" | "icons" | "action"
            | "default_locale" => true,
            "permissions"
            | "host_permissions"
            | "optional_permissions"
            | "optional_host_permissions" => manifest[k].as_array().is_some_and(Vec::is_empty),
            _ => false,
        })
    {
        return None;
    }
    let name = manifest["name"].as_str()?.trim();
    if name.is_empty()
        || name.chars().count() > 60
        || name.chars().any(char::is_control)
        || manifest["version"].as_str()?.trim().is_empty()
    {
        return None;
    }
    let page = manifest["action"]["default_popup"].as_str()?;
    if !page.ends_with(".html") {
        return None;
    }
    Some((name, page))
}

pub fn load(root: &Path) -> Option<Panel> {
    if !regular(&root.symlink_metadata().ok()?) {
        return None;
    }
    let mut budget = 256 * 1024;
    let manifest: Value =
        serde_json::from_slice(&read(root, "manifest.json", &mut budget)?).ok()?;
    let (name, page) = popup(&manifest)?;
    let mut budget = 512 * 1024;
    let src = String::from_utf8(read(root, page, &mut budget)?).ok()?;
    let mut doc = scraper::Html::parse_document(&src);
    let prefix = page.rsplit_once('/').map_or("", |(p, _)| p);
    // Resolve static resources once. The WebView never gets a directory URL.
    let mut count = 0;
    for node in doc.tree.values_mut() {
        let scraper::node::Node::Element(el) = node else {
            continue;
        };
        let tag = el.name.local.as_ref();
        if matches!(tag, "base" | "iframe" | "object" | "embed" | "frame")
            || (tag == "meta" && el.attr("http-equiv").is_some())
        {
            return None;
        }
        let attr = match tag {
            "script" if el.attr("src").is_some() => "src",
            "link" if el.attr("rel") == Some("stylesheet") => "href",
            "img" if el.attr("src").is_some() => "src",
            _ => continue,
        };
        count += 1;
        if count > 64 {
            return None;
        }
        let (_, val) = el
            .attrs
            .iter_mut()
            .find(|(k, _)| k.local.as_ref() == attr)?;
        let raw = val.strip_prefix("./").unwrap_or(val);
        let path = if let Some(abs) = raw.strip_prefix('/') {
            abs.to_string()
        } else if prefix.is_empty() {
            raw.to_string()
        } else {
            format!("{prefix}/{raw}")
        };
        let mime = match (tag, path.rsplit_once('.')?.1) {
            ("script", "js") => "text/javascript",
            ("link", "css") => "text/css",
            ("img", "png") => "image/png",
            ("img", "jpeg" | "jpg") => "image/jpeg",
            ("img", "webp") => "image/webp",
            ("img", "gif") => "image/gif",
            _ => return None,
        };
        let data = read(root, &path, &mut budget)?;
        *val = format!("data:{mime};base64,{}", STANDARD.encode(data)).into();
    }
    let title = escape(name);
    let body = escape(&doc.html());
    let html = format!(
        r#"<!doctype html><meta charset=utf-8>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline' data:; img-src data:; script-src data:; frame-src about:; base-uri 'none'; form-action 'none'">
<style>*{{box-sizing:border-box}}body{{margin:0;height:100vh;display:flex;flex-direction:column;border:1px solid #737780;background:white}}header{{font:600 14px system-ui;background:#24262b;color:white;padding:11px 14px;display:flex;gap:12px;align-items:center}}b{{overflow:hidden;white-space:nowrap;text-overflow:ellipsis;flex:1}}button{{font-size:20px;background:transparent;color:white;border:0;cursor:pointer}}iframe{{flex:1;width:100%;border:0}}</style>
<header><b>{title}</b><button aria-label="Закрыть">×</button></header>
<iframe sandbox="allow-scripts" title="{title}" srcdoc="{body}"></iframe>
<script src="data:text/javascript;base64,{}"></script>"#,
        STANDARD
            .encode("document.querySelector('button').onclick=()=>document.title='rustle-close'")
    );
    (html.encode_utf16().count() < 1_000_000).then(|| Panel {
        name: name.to_owned(),
        html,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_core::TabPlacement;
    use serde_json::json;

    #[test]
    fn popup_bundles_script_and_style_without_a_file_url() {
        let panel =
            load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/local-panel")).unwrap();
        assert_eq!(panel.name, "Счётчик");
        assert!(panel.html.contains("sandbox=\"allow-scripts\""));
        assert!(panel.html.contains("data:text/css;base64,"));
        assert!(panel.html.contains(&STANDARD.encode(include_bytes!(
            "../../../tests/local-panel/popup/counter.js"
        ))));
        assert!(!panel.html.contains("allow-same-origin"));
        assert!(!panel.html.contains("file://"));
        assert!(
            load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/macos-webkit/fixture"))
                .is_none()
        );
    }

    #[test]
    fn rejects_site_access_and_background_scripts_even_with_a_valid_popup() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../../tests/local-panel/manifest.json")).unwrap();
        for key in [
            "permissions",
            "host_permissions",
            "optional_permissions",
            "optional_host_permissions",
        ] {
            let mut candidate = manifest.clone();
            candidate[key] = json!([]);
            assert!(popup(&candidate).is_some());
            candidate[key] = json!(["<all_urls>"]);
            assert!(popup(&candidate).is_none());
        }
        for key in ["background", "content_scripts", "externally_connectable"] {
            let mut candidate = manifest.clone();
            candidate[key] = json!({});
            assert!(popup(&candidate).is_none());
        }
    }

    #[test]
    fn reject_traversal_links_and_excess_size() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/local-panel");
        for raw in [
            "../local-panel/manifest.json",
            "/manifest.json",
            "popup/../manifest.json",
            "popup\\index.html",
            "https://example.com/app.js",
            "C:/secret",
        ] {
            assert!(read(&path, raw, &mut 1000).is_none());
        }
        assert!(read(&path, "manifest.json", &mut 10).is_none());
        #[cfg(unix)]
        {
            let tmp = std::env::temp_dir().join(format!("rustle-panel-{}", std::process::id()));
            fs::create_dir(&tmp).unwrap();
            std::os::unix::fs::symlink(&path, tmp.join("nested")).unwrap();
            assert!(read(&tmp, "nested/manifest.json", &mut 1000).is_none());
            fs::remove_file(tmp.join("nested")).unwrap();
            fs::remove_dir(tmp).unwrap();
        }
    }

    #[test]
    fn anchors_and_panel_bounds_stay_in_their_surfaces() {
        for placement in [
            TabPlacement::Top,
            TabPlacement::Left,
            TabPlacement::Right,
            TabPlacement::Bottom,
        ] {
            for (width, height) in [(980., 720.), (580., 390.)] {
                let layout = TabLayout::new(width, height, placement);
                let s = layout.shell;
                let c = layout.content;
                let mut obj =
                    json!({"v":1,"action":"openExtensions","x":s.width as u64,"y":s.height as u64});
                let at = anchor(&obj, s).unwrap();
                let b = bounds(layout, at).unwrap();
                assert!(
                    b.x >= c.x
                        && b.y >= c.y
                        && b.x + b.width <= c.x + c.width
                        && b.y + b.height <= c.y + c.height
                );
                obj["path"] = json!("untrusted");
                assert!(anchor(&obj, s).is_none());
            }
        }
    }
}
