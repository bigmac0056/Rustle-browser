// Compiled only in the throwaway debug source tree by site_build.py.
use super::*;
use std::{collections::BTreeMap, ffi::OsString, sync::Mutex};
use wry::WebViewExtMacOS;

static TIMES: Mutex<BTreeMap<&str, Vec<u64>>> = Mutex::new(BTreeMap::new());

#[allow(dead_code)]
pub struct Span(&'static str, Instant);
#[allow(dead_code)]
impl Span {
    pub fn new(name: &'static str) -> Self {
        Self(name, Instant::now())
    }
}
impl Drop for Span {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        TIMES.lock().unwrap().entry(self.0).or_default().push(ns);
    }
}

fn mark(name: &str, app: &App) {
    let count = app.tabs.iter().filter(|t| t.view.is_some()).count();
    let times = std::mem::take(&mut *TIMES.lock().unwrap());
    println!("SITE {}", json!({"phase":name,"views":count,"ns":times}));
}

enum Phase {
    Start,
    Burst,
    Target,
    Idle,
    Switch,
    Playing,
    Background,
    Checking,
    Closed,
}

pub struct Run {
    origin: Url,
    phase: Phase,
    since: Instant,
    target: usize,
    steps: usize,
    quick: bool,
}

impl Run {
    pub fn new(args: &[OsString]) -> AppResult<Self> {
        // Existing manual adblock fixture already checks profile and loopback.
        if args.len() != 2 || args[0] != "--adblock-fixture" || !cfg!(debug_assertions) {
            return Err("Need manual debug fixture".into());
        }
        println!("PID {}", std::process::id());
        Ok(Self {
            origin: Url::parse(args[1].to_str().ok_or("Invalid fixture")?)?,
            phase: Phase::Start,
            since: Instant::now(),
            target: 1,
            steps: 0,
            quick: std::env::var_os("SITE_QUICK").is_some(),
        })
    }

    fn open(&self, app: &mut App, i: usize) -> AppResult<()> {
        let mut url = self.origin.join(&format!("/site/{i}"))?;
        if i % 2 == 0 && i != self.target {
            url.set_host(Some("localhost"))?;
        }
        if i == 1 {
            app.navigate(url.as_str())
        } else {
            app.create_tab(
                SessionTab {
                    url: Some(url.into()),
                    ..Default::default()
                },
                false,
                false,
                true,
            )
        }
    }

    fn switch(&mut self, app: &mut App) -> AppResult<()> {
        let id = self.steps % self.target + 1;
        self.since = Instant::now();
        app.select(id as u64, false)?;
        let native = self.since.elapsed().as_nanos();
        if app.content().web.webview().isHidden() || app.active != id as u64 {
            return Err("Wrong active view".into());
        }
        let proxy = app.proxy.clone();
        let check = format!("window.checkSite?.({id}) === true");
        let start = self.since;
        app.content()
            .evaluate_script_with_callback(&check, move |value| {
                let elapsed = start.elapsed().as_nanos();
                println!("SWITCH {native} {elapsed}");
                let _ = proxy.send_event(Message::Probe(id, value));
            })?;
        Ok(())
    }

    pub fn pulse(&mut self, app: &mut App) -> AppResult<()> {
        let age = self.since.elapsed().as_secs_f64();
        if age > 55. {
            return Err("Site phase timeout".into());
        }
        match self.phase {
            Phase::Start if app.shell_ready && app.blocker.usable() => {
                println!("READY {} {}", age, app.window.scale_factor());
                mark("ready", app);
                self.since = Instant::now();
                self.open(app, 1)?;
                self.phase = Phase::Target;
            }
            Phase::Burst if app.tabs.iter().all(|t| !t.busy) && age >= 1.0 => {
                mark("burst", app);
                self.since = Instant::now();
                self.open(app, self.target)?;
                self.phase = Phase::Target;
            }
            Phase::Target
                if age >= (if self.quick { 1.0 } else { 3.0 })
                    && app.tabs.iter().all(|t| !t.busy && t.blocker_applied) =>
            {
                mark("idle", app);
                self.since = Instant::now();
                self.phase = Phase::Idle;
            }
            Phase::Idle if age >= (if self.quick { 1.0 } else { 8.0 }) => {
                mark("idle_end", app);
                if self.target == 1 {
                    self.burst(app, 10)?;
                } else {
                    self.steps = 0;
                    self.phase = Phase::Switch;
                    self.switch(app)?;
                }
            }
            Phase::Playing if age >= 1.0 => {
                app.select(20, false)?;
                self.since = Instant::now();
                self.phase = Phase::Background;
            }
            Phase::Background if age >= 1.5 => {
                let p = app.proxy.clone();
                self.phase = Phase::Checking;
                app.tabs[1].view.as_ref().unwrap().evaluate_script_with_callback(
                    "(()=>{const v=document.querySelector('video');return !v.paused && v.videoWidth===128 && v.currentTime>1.7})()",
                    move |v| {let _ = p.send_event(Message::Probe(0,v));})?;
            }
            Phase::Closed if age >= (if self.quick { 1.0 } else { 32.0 }) => {
                mark("done", app);
                let _ = app.proxy.send_event(Message::Tick);
                app.exit_requested = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn burst(&mut self, app: &mut App, target: usize) -> AppResult<()> {
        self.target = target;
        self.phase = Phase::Burst;
        self.since = Instant::now();
        for id in app.tabs.len() + 1..target {
            self.open(app, id)?;
        }
        println!("BURST {} {}", target, self.since.elapsed().as_nanos());
        Ok(())
    }

    pub fn event(&mut self, app: &mut App, m: &Message) -> AppResult<bool> {
        if let Message::Page(key, false, url) = m
            && url != ABOUT
            && matches!(self.phase, Phase::Target | Phase::Burst)
        {
            println!("FINISH {} {}", key.id, self.since.elapsed().as_nanos());
        }
        if let Message::Probe(id, value) = m
            && matches!(self.phase, Phase::Switch)
        {
            if value != "true" || app.active != *id as u64 {
                return Err(format!("Site {id} lost state").into());
            }
            self.steps += 1;
            if self.steps < 60 {
                self.switch(app)?;
            } else {
                mark("switched", app);
                if self.target == 10 {
                    self.burst(app, 20)?;
                } else {
                    app.select(2, false)?;
                    app.content()
                        .evaluate_script("document.querySelector('video').play();void 0")?;
                    self.since = Instant::now();
                    self.phase = Phase::Playing;
                }
            }
        }
        if let Message::Probe(0, value) = m
            && matches!(self.phase, Phase::Checking)
        {
            println!("MEDIA {}", value == "true");
            let start = Instant::now();
            for _ in 1..20 {
                app.native(Action::CloseTab)?;
            }
            println!("CLOSE {}", start.elapsed().as_nanos());
            self.since = Instant::now();
            self.phase = Phase::Closed;
            mark("closed", app);
        }
        Ok(false)
    }
}
