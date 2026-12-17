//! A closed, synthetic native workload for the macOS comparison harness.
use crate::AppResult;
use serde_json::json;
use std::{
    ffi::OsStr,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const WIDTH: f64 = 1280.;
pub(crate) const HEIGHT: f64 = 800.;
pub(crate) const LOAD_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) struct Workload {
    pub dir: PathBuf,
    pub urls: Vec<String>,
    started: Instant,
    receipt: Receipt,
    finished: u32,
    reported: bool,
}
impl Workload {
    pub fn new(path: &Path, port: &OsStr, count: &OsStr, nonce: &OsStr) -> AppResult<Self> {
        if !cfg!(target_os = "macos") {
            return Err("Native memory benchmark is supported only on macOS.".into());
        }
        let (port, urls) = workload_urls(port, count)?;
        let dir = isolated_dir(path)?;
        let receipt = Receipt::new(port, nonce)?;
        receipt.send(json!({"v":1,"pid":std::process::id()}))?;
        Ok(Self {
            dir,
            urls,
            started: Instant::now(),
            receipt,
            finished: 0,
            reported: false,
        })
    }
    pub fn pulse(&mut self, app: &crate::app::App) -> AppResult<()> {
        if self.reported {
            return Ok(());
        }
        if self.started.elapsed() >= LOAD_TIMEOUT {
            return Err("Timed out waiting for all native benchmark tabs.".into());
        }
        if self.finished.count_ones() as usize == self.urls.len() && app.memory_ready(&self.urls)? {
            self.receipt.send(json!({
                "v":1,"pid":std::process::id(),"count":self.urls.len(),"active":1,"ready":true
            }))?;
            self.reported = true;
        }
        Ok(())
    }
    pub fn page(&mut self, m: &crate::Message, app: &crate::app::App) {
        let crate::Message::Page(key, false, url) = m else {
            return;
        };
        if let Some(i) = app.memory_tab(*key)
            && self.urls.get(i) == Some(url)
        {
            self.finished |= 1 << i;
        }
    }
    pub fn reported(&self) -> bool {
        self.reported
    }
}

fn workload_urls(port: &OsStr, count: &OsStr) -> AppResult<(u16, Vec<String>)> {
    let port = port
        .to_str()
        .and_then(|s| s.parse::<u16>().ok().filter(|n| n.to_string() == s))
        .filter(|p| *p >= 1024)
        .ok_or("Memory benchmark requires a numeric loopback fixture port from 1024 to 65535.")?;
    let count = count
        .to_str()
        .and_then(|s| s.parse::<usize>().ok().filter(|n| n.to_string() == s))
        .filter(|n| (10..=20).contains(n))
        .ok_or("Memory benchmark requires 10–20 fixture tabs.")?;
    Ok((
        port,
        (1..=count)
            .map(|i| format!("http://127.0.0.1:{port}/tab/{i}"))
            .collect(),
    ))
}

fn isolated_dir(path: &Path) -> AppResult<PathBuf> {
    let valid_name = path.file_name().and_then(OsStr::to_str).is_some_and(|s| {
        s.starts_with("qa-memory-")
            && (11..=80).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    if !valid_name || !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err("Memory benchmark requires an absolute .stage8-local/qa-memory-* path.".into());
    }
    if path.parent().and_then(Path::file_name) != Some(OsStr::new(".stage8-local")) {
        return Err("Memory benchmark profile must be a direct child of .stage8-local.".into());
    }
    // The runner owns the actual directory and writes receipt files. Rustle
    // never reads or writes this placeholder (the entire session is volatile).
    Ok(path.to_owned())
}

struct Receipt {
    port: u16,
    nonce: String,
}
impl Receipt {
    fn new(port: u16, nonce: &OsStr) -> AppResult<Self> {
        let nonce = nonce
            .to_str()
            .filter(|s| {
                s.len() == 32
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or("Memory benchmark requires a 32-digit lowercase hexadecimal receipt token.")?;
        Ok(Self {
            port,
            nonce: nonce.to_owned(),
        })
    }

    fn send(&self, value: serde_json::Value) -> AppResult<()> {
        let timeout = Duration::from_secs(2);
        // No network library/proxy/redirect handling and no caller-supplied host.
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let body = serde_json::to_vec(&value)?;
        write!(
            stream,
            "POST /native-status/{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.nonce,
            self.port,
            body.len()
        )?;
        stream.write_all(&body)?;
        let mut status = Vec::new();
        BufReader::new(stream)
            .take(80)
            .read_until(b'\n', &mut status)?;
        if !status.starts_with(b"HTTP/1.0 204 ") && !status.starts_with(b"HTTP/1.1 204 ") {
            return Err(
                "Memory benchmark runner did not accept the native readiness receipt.".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workload_builds_only_distinct_literal_loopback_urls() {
        let (port, urls) = workload_urls(OsStr::new("45123"), OsStr::new("20")).unwrap();
        assert_eq!(port, 45123);
        assert_eq!(urls.len(), 20);
        assert_eq!(urls[0], "http://127.0.0.1:45123/tab/1");
        assert_eq!(urls[19], "http://127.0.0.1:45123/tab/20");
        for bad in ["0", "80", "http://host:1234", "+45123", "65536"] {
            assert!(workload_urls(OsStr::new(bad), OsStr::new("10")).is_err());
        }
        for bad in ["1", "9", "21", "010", "+10"] {
            assert!(workload_urls(OsStr::new("45123"), OsStr::new(bad)).is_err());
        }
    }

    #[test]
    fn receipts_require_a_fixed_width_safe_path_token() {
        assert!(Receipt::new(45123, OsStr::new("deadbeef000000000000000000000000")).is_ok());
        for bad in [
            "..",
            "deadbeef00000000000000000000000A",
            "deadbeef00000000000000000000000/",
        ] {
            assert!(Receipt::new(45123, OsStr::new(bad)).is_err());
        }
    }

    #[test]
    fn benchmark_cannot_reuse_user_state_or_escaping_names() {
        let root = crate::paths::project_root();
        for bad in [
            PathBuf::from(".stage8-local/qa-memory-relative"),
            root.join(".stage3-local/qa-memory-default"),
            root.join(".stage8-local/../qa-memory-escape"),
            root.join(".stage8-local/something/qa-memory-nested"),
            root.join(".stage8-local/qa-memory-"),
        ] {
            assert!(isolated_dir(&bad).is_err(), "{bad:?}");
        }
    }
}
