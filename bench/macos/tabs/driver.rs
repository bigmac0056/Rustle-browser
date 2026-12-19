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
            "split" => self.split_command(crate::split_view::Command::Open {
                left: self.active,
                right: cmd["id"].as_u64().unwrap(),
            })?,
            "place" => self.set_placement(cmd["value"].as_str().unwrap())?,
            "select" => self.select(cmd["id"].as_u64().unwrap(), false)?,
            "public" => {
                let index = cmd["index"].as_u64().unwrap() as usize;
                let url = include_str!("../assets/public.txt")
                    .lines()
                    .nth(index)
                    .unwrap();
                self.create(
                    SessionTab {
                        url: Some(url.into()),
                        ..Default::default()
                    },
                    false,
                )?;
            }
            "go" | "fixture" => {
                let url = Url::parse(cmd["url"].as_str().unwrap())?;
                assert!(
                    url.scheme() == "http"
                        && url.host_str() == Some("127.0.0.1")
                        && url.port().is_some()
                );
                if op == "go" {
                    self.navigate(url.as_str())?;
                } else {
                    self.create(
                        SessionTab {
                            url: Some(url.into()),
                            ..Default::default()
                        },
                        false,
                    )?;
                }
            }
            "age" => {
                let offset = if QA_INTEGRATED { self.config.inactivity_seconds } else { 0 };
                for t in &mut self.tabs {
                    if t.id != self.active {
                        t.inactive_since = now - Duration::from_secs(offset + 90 - t.id.min(20));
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
            "inspect" | "prepare" | "blank" | "type" => {
                let script = match op {
                    "blank" | "type" => {
                        r#"(() => {
                        const root=document.getElementById('qa-blank')?.shadowRoot || document;
                        const q=id=>root.getElementById(id), input=q('search-input');
                        if(!input)return null;
                        if(TYPE_DRAFT){input.value='rustle-test';input.dispatchEvent(new Event('input',{bubbles:true}))}
                        const box=input.getBoundingClientRect();
                        return {tiles:q('tiles').children.length,clock:q('clock-date').textContent.length,
                        width:box.width,inside:box.x>=0 && box.right<=innerWidth && box.top>=0 && box.bottom<=innerHeight,
                        draft:input.value==='rustle-test',wallpaper:!!q('wallpaper').querySelector('svg') || getComputedStyle(q('wallpaper')).backgroundImage!=='none'};
                    })()"#
                    }
                    "prepare" => {
                        r#"(() => {
                        if(location.hostname!=='127.0.0.1')return false;
                        if(location.pathname==='/2')document.getElementById('d').value='typed';
                        if(location.pathname==='/3')scrollTo(0,2150);
                        const m=document.querySelector('audio,video');
                        if(m){m.muted=true; m.play().catch(()=>{});}
                        if(m?.tagName==='VIDEO' && m.readyState>=2) {
                          try{if(m.webkitSupportsPresentationMode?.('picture-in-picture'))m.webkitSetPresentationMode('picture-in-picture');
                          else m.requestPictureInPicture?.().catch(()=>{});}catch{}
                        }
                        return true;
                    })()"#
                    }
                    _ => {
                        r#"(() => {
                        const local=location.hostname==='127.0.0.1';
                        const m=local && document.querySelector('audio,video');
                        return {ready:document.readyState==='complete',secure:location.protocol==='https:',
                        body:(document.body?.innerText.length||0)>100,title:!!document.title,
                        path:local?location.pathname:null,draft:local && document.getElementById('d')?.value==='typed',
                        scroll:scrollY,playing:!!m && !m.paused && m.currentTime>0,
                        pip:!!document.pictureInPictureElement || m?.webkitPresentationMode==='picture-in-picture',
                        load:performance.getEntriesByType('navigation')[0]?.loadEventEnd};
                    })()"#
                    }
                };
                let script =
                    script.replace("TYPE_DRAFT", if op == "type" { "true" } else { "false" });
                let done = move |v: String| {
                    let _ = std::fs::write(&out, v);
                };
                if let Some(v) = self.tabs[self.current()].view.as_ref() {
                    v.evaluate_script_with_callback(&script, done)?;
                } else if matches!(op, "blank" | "type") {
                    self.shell.evaluate_script_with_callback(&script, done)?;
                } else {
                    return Err("missing view".into());
                }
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
            "busy": self.tabs.iter().filter(|t|t.busy).map(|t|t.id).collect::<Vec<_>>(),
            "playing": self.tabs.iter().filter(|t|t.media.playing).map(|t|t.id).collect::<Vec<_>>(),
            "pip": self.tabs.iter().filter(|t|t.media.pip).map(|t|t.id).collect::<Vec<_>>(),
            "pair":self.split_layout(),
            "gen":self.tabs[self.current()].generation,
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
