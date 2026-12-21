//! macOS local translation. A single, disposable process owns the WASM heap.
use crate::AppResult;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{BufRead, Read, Write},
    path::Path,
    time::Duration,
};

type Files = BTreeMap<String, (String, usize, String)>;
fn files(pair: &str) -> AppResult<Files> {
    let mut catalog: BTreeMap<String, Files> =
        serde_json::from_str(include_str!("../assets/bergamot/models.json"))?;
    catalog
        .remove(pair)
        .ok_or_else(|| "unknown language pair".into())
}
fn verify(bytes: &[u8], size: usize, hash: &str) -> bool {
    bytes.len() == size
        && Sha256::digest(bytes)
            .iter()
            .enumerate()
            .all(|(i, b)| u8::from_str_radix(&hash[2 * i..2 * i + 2], 16) == Ok(*b))
}

#[allow(unsafe_code)]
mod jsc {
    use super::*;
    use std::{
        ffi::{CString, c_char, c_void},
        ptr::null_mut,
    };
    type Ptr = *mut c_void;
    #[link(name = "JavaScriptCore", kind = "framework")]
    unsafe extern "C" {
        fn JSGlobalContextCreate(class: Ptr) -> Ptr;
        fn JSGlobalContextRelease(ctx: Ptr);
        fn JSStringCreateWithUTF8CString(s: *const c_char) -> Ptr;
        fn JSStringRelease(s: Ptr);
        fn JSEvaluateScript(ctx: Ptr, js: Ptr, obj: Ptr, url: Ptr, line: i32, err: *mut Ptr)
        -> Ptr;
        fn JSValueToStringCopy(ctx: Ptr, value: Ptr, err: *mut Ptr) -> Ptr;
        fn JSStringGetMaximumUTF8CStringSize(s: Ptr) -> usize;
        fn JSStringGetUTF8CString(s: Ptr, buf: *mut u8, len: usize) -> usize;
        fn JSObjectGetTypedArrayBytesPtr(ctx: Ptr, obj: Ptr, err: *mut Ptr) -> Ptr;
        fn JSObjectGetTypedArrayByteLength(ctx: Ptr, obj: Ptr, err: *mut Ptr) -> usize;
        fn JSObjectGetTypedArrayByteOffset(ctx: Ptr, obj: Ptr, err: *mut Ptr) -> usize;
    }
    pub struct Engine(Ptr);
    impl Drop for Engine {
        fn drop(&mut self) {
            // SAFETY: one owned global context, confined to this thread.
            unsafe { JSGlobalContextRelease(self.0) }
        }
    }
    impl Engine {
        fn eval(&self, code: &str) -> AppResult<Ptr> {
            let s = CString::new(code)?;
            let mut err = null_mut();
            // SAFETY: valid UTF-8 input and live context. No host functions are exposed.
            unsafe {
                let js = JSStringCreateWithUTF8CString(s.as_ptr());
                let value = JSEvaluateScript(self.0, js, null_mut(), null_mut(), 1, &mut err);
                JSStringRelease(js);
                if value.is_null() || !err.is_null() {
                    return Err("JavaScriptCore evaluation failed".into());
                }
                Ok(value)
            }
        }
        fn write(&self, expr: &str, bytes: &[u8]) -> AppResult<()> {
            let view = self.eval(expr)?;
            // SAFETY: trusted allocation expressions return a rooted Uint8Array. JSC
            // exposes its backing buffer. No JSC calls between obtaining it and copying.
            unsafe {
                let mut err = null_mut();
                let len = JSObjectGetTypedArrayByteLength(self.0, view, &mut err);
                let offset = JSObjectGetTypedArrayByteOffset(self.0, view, &mut err);
                let dst = JSObjectGetTypedArrayBytesPtr(self.0, view, &mut err);
                if !err.is_null() || dst.is_null() || len != bytes.len() {
                    return Err("invalid buffer".into());
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>().add(offset), len);
            }
            Ok(())
        }
        pub fn new(dir: &Path, pair: &str) -> AppResult<Self> {
            let parts = files(pair)?;
            // SAFETY: null requests the default global object.
            let ctx = unsafe { JSGlobalContextCreate(null_mut()) };
            if ctx.is_null() {
                return Err("missing context".into());
            }
            let e = Self(ctx);
            let wasm = include_bytes!("../assets/bergamot/bergamot-translator-worker.wasm");
            e.write(
                &format!("globalThis.binary=new Uint8Array({})", wasm.len()),
                wasm,
            )?;
            e.eval(include_str!("../assets/bergamot/boot.js"))?;
            e.eval(include_str!(
                "../assets/bergamot/bergamot-translator-worker.js"
            ))?;
            e.eval(include_str!("../assets/bergamot/engine.js"))?;
            for (key, (file, size, hash)) in parts {
                let path = dir.join(file);
                crate::storage::check_file(&path)?;
                let mut bytes = Vec::with_capacity(size);
                std::fs::File::open(path)?
                    .take(size as u64 + 1)
                    .read_to_end(&mut bytes)?;
                if !verify(&bytes, size, &hash) {
                    return Err("invalid model".into());
                }
                e.write(&format!("allocate('{key}',{size})"), &bytes)?;
            }
            e.eval("load()")?;
            Ok(e)
        }
        pub fn translate(&self, rows: &[String]) -> AppResult<Vec<String>> {
            let value = self.eval(&format!("translate({})", serde_json::to_string(rows)?))?;
            // SAFETY: convert the returned string immediately and release our copy.
            let bytes = unsafe {
                let s = JSValueToStringCopy(self.0, value, null_mut());
                if s.is_null() {
                    return Err("invalid result".into());
                }
                let mut buf = vec![0; JSStringGetMaximumUTF8CStringSize(s).min(4 * 1024 * 1024)];
                let n = JSStringGetUTF8CString(s, buf.as_mut_ptr(), buf.len());
                JSStringRelease(s);
                buf.truncate(n.saturating_sub(1));
                buf
            };
            Ok(serde_json::from_slice(&bytes)?)
        }
    }
}
pub fn worker(dir: &Path, pair: &str) -> AppResult<()> {
    let engine = jsc::Engine::new(dir, pair)?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        loop {
            let mut line = String::new();
            if !matches!(
                input.by_ref().take(1024 * 1024).read_line(&mut line),
                Ok(1..)
            ) || !line.ends_with('\n')
                || tx.send(line).is_err()
            {
                break;
            }
        }
    });
    // Waiting starts only after the previous response has been flushed.
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(60)) {
        let rows: Vec<String> = serde_json::from_str(&line)?;
        if rows.len() > 2500 || rows.iter().map(String::len).sum::<usize>() > 256000 {
            return Err("limit".into());
        }
        let result = engine.translate(&rows)?;
        let mut out = std::io::stdout().lock();
        serde_json::to_writer(&mut out, &result)?;
        writeln!(out)?;
        out.flush()?;
    }
    Ok(())
}

use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub fn pair(source: &str, target: &str) -> Option<&'static str> {
    match (source, target) {
        ("en", "ru") => Some("en-ru"),
        ("ru", "en") => Some("ru-en"),
        ("zh" | "zh-Hans", "en") => Some("zh-Hans-en"),
        ("zh-Hant", "en") => Some("zh-Hant-en"),
        _ => None,
    }
}
pub fn download_size(dir: &Path, pair: &str) -> AppResult<usize> {
    let mut total = 0;
    for (name, size, _) in files(pair)?.values() {
        let p = dir.join(name);
        crate::storage::check_file(&p)?;
        if !p.metadata().is_ok_and(|m| m.len() == *size as u64) {
            total += size
        }
    }
    Ok(total)
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum Progress {
    Download(u8),
    Translate(u8),
}

fn prepare(
    dir: &Path,
    pair: &str,
    download: bool,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(Progress),
) -> AppResult<()> {
    crate::storage::check_directory(dir, true)?;
    let total = download_size(dir, pair)?.max(1);
    let mut received = 0;
    let mut last = 0;
    for (name, size, hash) in files(pair)?.values() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let path = dir.join(name);
        crate::storage::check_file(&path)?;
        if path.metadata().is_ok_and(|m| m.len() == *size as u64) {
            continue;
        }
        if !download {
            return Err("download not approved".into());
        }
        let url = format!(
            "https://firefox-settings-attachments.cdn.mozilla.net/main-workspace/translations-models/{name}"
        );
        let mut res = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(180)))
            .build()
            .new_agent()
            .get(&url)
            .call()?;
        let mut reader = res.body_mut().as_reader();
        let mut data = Vec::with_capacity(*size);
        let mut buffer = [0u8; 32768];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            if data.len() + n > *size {
                return Err("invalid download".into());
            }
            data.extend_from_slice(&buffer[..n]);
            received += n;
            // Keep the last percent until verification and persistence succeed.
            let percent = (received * 100 / total).min(99) as u8;
            if percent > last {
                progress(Progress::Download(percent));
                last = percent;
            }
        }
        if !verify(&data, *size, hash) {
            return Err("invalid download".into());
        }
        crate::storage::save_private(dir, name, &data)?;
    }
    Ok(())
}

struct Process {
    child: Child,
    pair: String,
    dir: PathBuf,
    last: Instant,
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
static WORKER: Mutex<Option<Process>> = Mutex::new(None);
pub fn reap() {
    if let Ok(mut guard) = WORKER.try_lock()
        && let Some(p) = guard.as_mut()
        && p.child.try_wait().ok().flatten().is_some()
    {
        *guard = None
    }
}
pub fn run(
    dir: &Path,
    pair: &str,
    download: bool,
    rows: &[String],
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> AppResult<Vec<String>> {
    let mut guard = WORKER.lock().map_err(|_| "worker lock")?;
    let mut p = guard
        .take()
        .filter(|p| p.pair == pair && p.dir == dir && p.last.elapsed() < Duration::from_secs(59));
    if p.is_none() {
        prepare(dir, pair, download, cancel, &mut progress)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let child = Command::new(std::env::current_exe()?)
            .arg("--bergamot-worker")
            .arg(dir)
            .arg(pair)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        p = Some(Process {
            child,
            pair: pair.into(),
            dir: dir.into(),
            last: Instant::now(),
        });
    }
    let mut p = p.ok_or("no worker")?;
    let mut translated = Vec::with_capacity(rows.len());
    progress(Progress::Translate(0));
    for batch in rows.chunks(rows.len().div_ceil(12).clamp(1, 32)) {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let input = p.child.stdin.as_mut().ok_or("stdin")?;
        serde_json::to_writer(&mut *input, batch)?;
        writeln!(input)?;
        input.flush()?;
        let output = p.child.stdout.as_mut().ok_or("stdout")?;
        let mut line = String::new();
        std::io::BufReader::new(output.take(4 * 1024 * 1024)).read_line(&mut line)?;
        let result: Vec<String> = serde_json::from_str(&line)?;
        if result.len() != batch.len() {
            return Err("incomplete".into());
        }
        translated.extend(result);
        progress(Progress::Translate(
            (translated.len() * 100 / rows.len()) as u8,
        ));
    }
    p.last = Instant::now();
    *guard = Some(p);
    Ok(translated)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_routes_are_explicit() {
        for (from, to, key) in [
            ("en", "ru", "en-ru"),
            ("ru", "en", "ru-en"),
            ("zh", "en", "zh-Hans-en"),
            ("zh-Hant", "en", "zh-Hant-en"),
        ] {
            assert_eq!(pair(from, to), Some(key));
            for (name, len, digest) in files(key).unwrap().values() {
                assert!(!name.contains('/') && *len > 0 && digest.len() == 64);
            }
        }
        assert_eq!(pair("zh", "ru"), None);
        assert!(files("../en-ru").is_err());
        assert!(verify(
            b"abc",
            3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
    }
    #[test]
    #[ignore = "downloads the pinned language package from Mozilla"]
    fn real_download_and_inference() {
        let dir = crate::paths::project_root().join(".stage1-local/translate/qa-download-progress");
        let cancel = AtomicBool::new(false);
        if download_size(&dir, "en-ru").unwrap() > 0 {
            assert!(prepare(&dir, "en-ru", false, &cancel, &mut |_| {}).is_err());
        }
        let missing = download_size(&dir, "en-ru").unwrap();
        let mut last = 0;
        prepare(&dir, "en-ru", true, &cancel, &mut |event| {
            let Progress::Download(percent) = event else {
                panic!()
            };
            assert!(percent > last && percent < 100);
            last = percent;
        })
        .unwrap();
        assert_eq!(last, if missing > 0 { 99 } else { 0 });
        let engine = jsc::Engine::new(&dir, "en-ru").unwrap();
        let words = engine.translate(&["Hello world!".into()]).unwrap();
        assert!(words[0].contains("мир"));
    }
}
