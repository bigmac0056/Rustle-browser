//! Signed, platform-bound releases. No URL, path or command comes from a webview.
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ROOT: &str = "https://github.com/bigmac0056/Rustle-browser/releases";
const PUBLIC: &[u8] = include_bytes!("../../../packaging/updates/public.der");
const BUILD: Option<&str> = option_env!("RUSTLE_BUILD");
const DAY: u64 = 86400;
const MAX: u64 = 96 * 1024 * 1024;
#[cfg(target_os = "windows")]
const FILE: &str = "Rustle-windows-x64.exe";
#[cfg(target_os = "macos")]
const FILE: &str = "Rustle-macos-arm64.zip";
#[cfg(target_os = "linux")]
const FILE: &str = "rustle-arch-x86_64.pkg.tar.zst";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn build() -> u64 {
    BUILD.and_then(|s| s.parse().ok()).unwrap_or(0)
}
fn digest(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(64);
    for b in Sha256::digest(data) {
        write!(output, "{b:02x}").unwrap();
    }
    output
}
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct Release {
    build: u64,
    file: String,
    sha256: String,
    size: u64,
}
fn verify(bytes: &[u8], sig: &[u8], key: &[u8], floor: u64) -> Option<Release> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(bytes, sig)
        .ok()?;
    let r: Release = serde_json::from_slice(bytes).ok()?;
    (r.file == FILE
        && r.build >= floor
        && r.build > 0
        && (1..=MAX).contains(&r.size)
        && r.sha256.len() == 64
        && r.sha256.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(r)
}
fn get(url: String, limit: u64) -> Option<Vec<u8>> {
    let mut res = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(4)
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .new_agent()
        .get(url)
        .header("User-Agent", "Rustle-Update")
        .call()
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    // ureq 3.3 needs one spare byte to observe EOF at the exact size limit.
    res.body_mut()
        .with_config()
        .limit(limit + 1)
        .read_to_vec()
        .ok()
        .filter(|bytes| bytes.len() as u64 <= limit)
}
fn fetch(dir: &Path) -> Option<Option<Release>> {
    let url = format!("{ROOT}/latest/download/{FILE}.json");
    let bytes = get(url.clone(), 2048)?;
    let sig = get(format!("{url}.sig"), 64)?;
    let floor = read_number(dir, "highest").max(build());
    let r = verify(&bytes, &sig, &PUBLIC[12..], floor)?;
    if r.build == build() {
        return Some(None);
    }
    if fs::metadata(dir.join(FILE)).is_ok_and(|m| m.len() == r.size)
        && fs::read(dir.join(FILE)).is_ok_and(|data| valid(&r, &data))
    {
        return Some(Some(r));
    }
    let data = get(format!("{ROOT}/download/build-{}/{FILE}", r.build), r.size)?;
    if !valid(&r, &data) {
        return None;
    }
    let stage = dir.join("incoming");
    fs::write(&stage, data).ok()?;
    fs::rename(stage, dir.join(FILE)).ok()?;
    fs::write(dir.join("highest"), r.build.to_string()).ok()?;
    Some(Some(r))
}
fn valid(r: &Release, data: &[u8]) -> bool {
    data.len() as u64 == r.size && digest(data) == r.sha256
}
fn read_number(dir: &Path, name: &str) -> u64 {
    fs::read_to_string(dir.join(name))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}
struct State {
    dir: PathBuf,
    enabled: bool,
    busy: bool,
    next: u64,
    status: &'static str,
    ready: Option<Release>,
    install: bool,
    failed_save: bool,
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
fn state() -> Option<&'static Mutex<State>> {
    if let Some(s) = STATE.get() {
        return Some(s);
    }
    let dir = crate::paths::state_dir().ok()?.join("updates");
    crate::storage::check_directory(&dir, true).ok()?;
    Some(STATE.get_or_init(|| {
        Mutex::new(State {
            enabled: !dir.join("off").exists(),
            busy: false,
            next: read_number(&dir, "checked").min(now()) + DAY,
            dir,
            status: "",
            ready: None,
            install: false,
            failed_save: false,
        })
    }))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u8,
    action: String,
    op: String,
}
pub fn command(body: &str) -> bool {
    let Ok(req) = serde_json::from_str::<Request>(body) else {
        return false;
    };
    if req.v != 1 || req.action != "updates" {
        return false;
    }
    let Some(lock) = state() else { return false };
    let mut s = lock.lock().unwrap();
    if s.install {
        return false;
    }
    match req.op.as_str() {
        "enable" | "disable" => {
            let enabled = req.op == "enable";
            let path = s.dir.join("off");
            let result = if enabled {
                fs::remove_file(path)
            } else {
                fs::write(path, b"off")
            };
            if result.is_ok() {
                s.enabled = enabled;
                s.status = "";
                s.next = 0
            } else {
                s.status = "Не удалось сохранить настройку"
            }
        }
        "check" if !s.busy => start(lock, &mut s),
        "install" if !s.busy && s.ready.is_some() => {
            s.install = true;
            return true;
        }
        _ => {}
    }
    false
}
fn start(lock: &'static Mutex<State>, s: &mut State) {
    s.busy = true;
    s.status = "Проверка обновлений…";
    let dir = s.dir.clone();
    if std::thread::Builder::new()
        .name("rustle-update".into())
        .spawn(move || {
            let result = fetch(&dir);
            let mut s = lock.lock().unwrap();
            s.busy = false;
            s.next = now() + DAY;
            match result {
                Some(release) => {
                    s.ready = release;
                    s.status = if s.ready.is_some() {
                        "Обновление проверено и готово"
                    } else {
                        "Установлена последняя сборка"
                    };
                    if s.ready.is_none() {
                        let _ = fs::write(dir.join("checked"), now().to_string());
                    }
                }
                None => {
                    s.status = "Не удалось получить или проверить выпуск";
                    s.next = now() + 3600;
                }
            }
        })
        .is_err()
    {
        s.busy = false;
        s.status = "Не удалось запустить проверку";
        s.next = now() + 3600
    }
}
pub fn snapshot() -> Option<String> {
    let lock = state()?;
    let mut s = lock.lock().ok()?;
    if s.enabled && !s.busy && !s.install && s.next <= now() {
        start(lock, &mut s)
    }
    Some(
        serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"build":build(),"enabled":s.enabled,
       "status":s.status,"busy":s.busy,"available":s.ready.as_ref().map(|r|r.build)})
        .to_string(),
    )
}
pub fn cancel() {
    if let Some(lock) = STATE.get() {
        let mut s = lock.lock().unwrap();
        s.install = false;
        s.failed_save = true;
    }
}
pub fn finish() -> std::io::Result<()> {
    let Some(lock) = STATE.get() else {
        return Ok(());
    };
    let s = lock.lock().unwrap();
    if s.failed_save || (!s.install && (!s.enabled || cfg!(target_os = "linux"))) {
        return Ok(());
    }
    let Some(r) = &s.ready else { return Ok(()) };
    let asset = s.dir.join(FILE);
    if !valid(r, &fs::read(&asset)?) {
        return Err(std::io::Error::other("Подпись обновления не подтверждена"));
    }
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("/bin/sh");
        c.args([
            "-c",
            include_str!("../../../packaging/updates/install.sh"),
            "rustle",
        ]);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(
            PathBuf::from(std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?)
                .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        );
        let code = include_str!("../../../packaging/updates/install.ps1")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        c.creation_flags(0x08000000).args([
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &STANDARD.encode(code),
        ]);
        c
    };
    cmd.env("RUSTLE_NO_RESTART", if s.install { "0" } else { "1" })
        .env("RUSTLE_PID", std::process::id().to_string())
        .env("RUSTLE_BUILD", r.build.to_string())
        .env("RUSTLE_ASSET", asset)
        .env("RUSTLE_EXPECTED", &r.sha256)
        .env("RUSTLE_EXE", std::env::current_exe()?)
        .current_dir(&s.dir)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[test]
    #[ignore = "requires a published release and network"]
    fn published_update() {
        let dir = std::env::temp_dir().join(format!("qa-update-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let release = fetch(&dir).unwrap().unwrap();
        assert!(valid(&release, &fs::read(dir.join(FILE)).unwrap()));
        println!("Verified {} build {}", FILE, release.build);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn authenticated_release_only() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
        let key = pair.public_key().as_ref();
        let data = serde_json::json!({"file":FILE,"build":20,"size":3,"sha256":digest(b"new")});
        let raw = data.to_string();
        let sig = pair.sign(raw.as_bytes());
        let r = verify(raw.as_bytes(), sig.as_ref(), key, 19).unwrap();
        assert!(valid(&r, b"new"));
        assert!(!valid(&r, b"old"));
        assert!(verify(raw.as_bytes(), sig.as_ref(), key, 21).is_none());
        assert!(verify(raw.as_bytes(), sig.as_ref(), &PUBLIC[12..], 0).is_none());
        for (k, v) in [
            ("file", serde_json::json!("../evil")),
            ("size", serde_json::json!(MAX + 1)),
            ("build", serde_json::json!(0)),
        ] {
            let mut bad = data.clone();
            bad[k] = v;
            let b = bad.to_string();
            assert!(verify(b.as_bytes(), sig.as_ref(), key, 0).is_none());
            assert!(verify(b.as_bytes(), pair.sign(b.as_bytes()).as_ref(), key, 0).is_none());
        }
    }
}
