static SNAPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
impl App {
    pub(crate) fn perf_tick(&mut self, seq: &mut usize) -> AppResult<bool> {
        if !self.shell_ready || self.start_pending() {
            return Ok(false);
        }
        let file = self.dir.join(format!("in{seq}"));
        if !file.exists() {
            return Ok(false);
        }
        let cmd: Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let op = cmd["op"].as_str().unwrap();
        let out = self.dir.join(format!("out{seq}"));
        *seq += 1;
        let now = Instant::now();
        match op {
            "new" => self.native(Action::NewTab)?,
            "go" => {
                let url = Url::parse(cmd["url"].as_str().unwrap())?;
                assert!(
                    url.scheme() == "http"
                        && url.host_str() == Some("127.0.0.1")
                        && url.port().is_some()
                );
                self.navigate(url.as_str())?;
            }
            "age" => {
                for t in &mut self.tabs {
                    if t.id != self.active {
                        t.inactive_since = now - Duration::from_secs(90 - t.id.min(20));
                    }
                }
            }
            "burst" => {
                for _ in 0..200 {
                    self.message(&Message::DownloadChanged)?;
                }
            }
            "close" => {
                let ids: Vec<_> = self
                    .tabs
                    .iter()
                    .map(|t| t.id)
                    .filter(|&id| id != self.active)
                    .collect();
                for id in ids {
                    self.close(id)?;
                }
            }
            "check" => {
                self.content().evaluate_script_with_callback(
                    "[document.readyState,window.ok,document.visibilityState,window.buf?.length,location.pathname]",
                    move |v| { let _ = std::fs::write(&out, v); },
                )?;
                return Ok(false);
            }
            "end" => return Ok(true),
            "state" => (),
            _ => return Err("unknown op".into()),
        }
        let s = json!({
            "pid": std::process::id(),
            "active": self.active,
            "tabs": self.tabs.len(),
            "live": self.tabs.iter().filter(|t| t.view.is_some()).map(|t| t.id).collect::<Vec<_>>(),
            "snaps": SNAPS.load(std::sync::atomic::Ordering::Relaxed),
            "us": now.elapsed().as_micros(),
            "focused": self.window.is_focused(),
            "width": self.window.inner_size().width,
            "height": self.window.inner_size().height,
        });
        std::fs::write(out, s.to_string())?;
        Ok(false)
    }
}
