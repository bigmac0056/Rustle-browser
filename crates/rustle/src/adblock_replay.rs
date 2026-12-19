//! Native fixture replay: actual requests and DocumentStart, never user data.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Manual,
    Write,
    Restore,
}

pub(crate) struct Probe {
    pub mode: Mode,
    origin: Url,
    step: usize,
    generation: u64,
    until: Instant,
    observed: String,
    pending_seen: bool,
}
impl Probe {
    pub fn new(origin: &str, mode: Mode) -> AppResult<Self> {
        let u = Url::parse(origin)?;
        let key = std::env::var("RUSTLE_STATE_KEY").unwrap_or_default();
        if !key.starts_with("qa-adblock-")
            || key.len() <= 11
            || key.len() > 32
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || u.scheme() != "http"
            || u.host_str() != Some("127.0.0.1")
            || u.port().is_none()
            || u.path() != "/"
            || u.query().is_some()
            || u.fragment().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err(
                "Adblock fixture requires http://127.0.0.1:PORT and RUSTLE_STATE_KEY=qa-adblock-…"
                    .into(),
            );
        }
        Ok(Self {
            mode,
            origin: u,
            step: 0,
            generation: 0,
            until: Instant::now() + Duration::from_secs(30),
            observed: String::new(),
            pending_seen: false,
        })
    }
    pub fn fixture(&self) -> Url {
        self.origin
            .join(if self.mode == Mode::Write {
                "/lists/one-good-then-fail.txt"
            } else {
                "/lists/fixture.txt"
            })
            .unwrap()
    }
    fn tested_url(&self, localhost: bool) -> AppResult<String> {
        let mut url = self.origin.join("/probe")?;
        if localhost {
            url.set_host(Some("localhost"))?;
        }
        Ok(url.to_string())
    }
    fn redirected_url(&self, from_localhost: bool) -> AppResult<String> {
        let mut u = self.origin.join("/redirect-other")?;
        if from_localhost {
            u.set_host(Some("localhost"))?;
        }
        Ok(u.to_string())
    }
    fn advance(&mut self, name: &str) {
        println!("PASS adblock {}: {name}", self.step);
        self.step += 1;
        self.until = Instant::now() + Duration::from_secs(25);
    }
    pub fn pulse(&mut self, a: &mut App) -> AppResult<()> {
        if self.mode == Mode::Manual {
            return Ok(());
        }
        if Instant::now() > self.until {
            return Err(format!(
                "adblock fixture timeout at {} (state {}, last {})",
                self.step,
                a.blocker.borrow().phase(),
                self.observed
            )
            .into());
        }
        if !a.shell_ready {
            return Ok(());
        }
        if self.step == 0 {
            if self.mode == Mode::Write && !self.pending_seen && !a.blocker.borrow().usable() {
                let p = a.proxy.clone();
                a.shell.evaluate_script_with_callback(
                    "document.getElementById('shieldStatus').textContent==='Щит · …' && document.getElementById('shield').title.includes('Правила подготавливаются') && !document.getElementById('shield').title.includes('Оценка:')",
                    move|s|{let _=p.send_event(Message::Probe(usize::MAX,s));})?;
            }
            if a.blocker.borrow().usable()
                && (!cfg!(target_os = "linux") || a.tabs[a.current()].blocker_applied)
                && (self.mode != Mode::Write || self.pending_seen)
            {
                if self.mode == Mode::Restore {
                    if !a.blocker.borrow().excluded("127.0.0.1")
                        || a.blocker.borrow().excluded("localhost")
                        || !a.config.adblock_network
                        || !a.config.adblock_cosmetic
                        || (cfg!(target_os = "macos") && !a.config.adblock_scriptlets)
                        || (cfg!(any(target_os = "macos", target_os = "linux"))
                            && (a.config.adblock_sponsor || !a.config.adblock_youtube))
                    {
                        return Err(
                            "Persisted exact site or independent settings were not restored".into(),
                        );
                    }
                } else if a.blocker.borrow().excluded("127.0.0.1")
                    || !a.config.adblock_network
                    || !a.config.adblock_cosmetic
                    || a.config.adblock_scriptlets
                {
                    return Err("Use a fresh test profile for write".into());
                }
                a.navigate(&self.tested_url(false)?)?;
                self.advance("compatible native rule shards installed before navigating");
            }
            return Ok(());
        }
        if self.mode == Mode::Write && self.step == 2 {
            if a.blocker.borrow().phase() == "cached" {
                a.native(Action::Reload)?;
                self.advance("fixture refresh returned 503, previous ready generation kept");
            }
            return Ok(());
        }
        let p = a.proxy.clone();
        let step = self.step;
        a.content().evaluate_script_with_callback(
            "window.rustleStage35Observation?.() ?? null",
            move |observation| {
                let _ = p.send_event(Message::Probe(step, observation));
            },
        )?;
        Ok(())
    }

    pub fn result(&mut self, msg: &Message, a: &mut App) -> AppResult<bool> {
        if self.mode == Mode::Manual {
            return Ok(false);
        }
        let Message::Probe(step, raw) = msg else {
            return Ok(false);
        };
        if *step == usize::MAX && raw == "true" {
            if !self.pending_seen {
                a.blocker.borrow_mut().refresh();
                println!("PASS adblock: fresh pending shield reports preparation without count");
            }
            self.pending_seen = true;
            return Ok(false);
        }
        if *step != self.step || raw.len() > 2048 {
            return Ok(false);
        }
        self.observed = raw.clone();
        let Ok(v) = serde_json::from_str::<Value>(raw) else {
            return Ok(false);
        };
        let Some(generation) = v["generation"].as_u64() else {
            return Ok(false);
        };
        if generation <= self.generation || v["afterLoad"] != true || v["positiveRan"] != true {
            return Ok(false);
        }
        #[cfg(target_os = "linux")]
        {
            self.gtk_observation(a, generation, &v)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.other_observation(a, generation, &v)
        }
    }

    #[cfg(target_os = "linux")]
    fn gtk_observation(&mut self, a: &mut App, generation: u64, v: &Value) -> AppResult<bool> {
        let (network, cosmetic, localhost) = match (self.mode, self.step) {
            (Mode::Write, 1 | 3 | 6) => (true, true, false),
            (Mode::Write, 4) => (true, false, false),
            (Mode::Write, 5 | 7 | 9) | (Mode::Restore, 1) => (false, false, false),
            (Mode::Write, 8) | (Mode::Restore, 2) => (true, true, true),
            _ => return Ok(false),
        };
        if v["aclibRan"] != !network
            || v["targetedRan"] != !network
            || v["cosmeticHidden"] != cosmetic
            || v["scriptletEarly"] != false
            || v["href"].as_str() != Some(self.tested_url(localhost)?.as_str())
        {
            return Ok(false);
        }
        if self.step == 7 && !a.blocker.borrow().usable() {
            // Do not navigate the positive-control tab until its matching
            // exact-host exception is compiled, attached and routable.
            return Ok(false);
        }
        self.generation = generation;
        if self.mode == Mode::Restore {
            if self.step == 1 {
                a.navigate(&self.tested_url(true)?)?;
                self.advance("GTK relaunch: saved exact allowance bypasses both native layers");
            } else {
                self.advance("GTK relaunch: localhost filters both resources and selector");
                return Ok(true);
            }
            return Ok(false);
        }
        let layer = |a: &mut App, l: &str, enabled| {
            a.set_adblock_layer(&json!({"layer":l,"enabled":enabled}))
        };
        match self.step {
            1 => {
                if !a.config.adblock_sponsor {
                    return Err("Expected SponsorBlock on in a fresh GTK profile".into());
                }
                if !a.content().blocker.youtube_registered() {
                    return Err("GTK YouTube filter was not attached".into());
                }
                layer(a, "youtube", false)?;
                if a.content().blocker.youtube_registered() || !a.config.adblock_sponsor {
                    return Err(
                        "GTK YouTube disable affected SponsorBlock or kept the script".into(),
                    );
                }
                layer(a, "youtube", true)?;
                if !a.content().blocker.youtube_registered() || a.pending_blocker_reload.is_some() {
                    return Err("GTK YouTube toggle failed or scheduled an unrelated reload".into());
                }
                println!("PASS GTK YouTube filter registration and removal");
                layer(a, "sponsor", false)?;
                if a.config.adblock_sponsor
                    || !a.config.adblock_network
                    || !a.config.adblock_cosmetic
                    || a.pending_blocker_reload.is_some()
                {
                    return Err("GTK SponsorBlock toggle must not reload or change filters".into());
                }
                println!("PASS GTK independent SponsorBlock toggle");
                a.blocker.borrow_mut().refresh();
                self.advance("GTK: two resources blocked, positive control ran, selector hidden, no scriptlet");
            }
            3 => {
                layer(a, "cosmetic", false)?;
                self.advance("GTK: previous filters still effective after refresh returned 503");
            }
            4 => {
                layer(a, "network", false)?;
                self.advance("GTK: cosmetic disabled, network still filters both scripts");
            }
            5 => {
                layer(a, "network", true)?;
                layer(a, "cosmetic", true)?;
                self.advance("GTK: both controls disabled; both test resources now execute");
            }
            6 => {
                a.set_adblock_site(&json!({"host":"127.0.0.1","disabled":true}))?;
                if a.blocker.borrow().phase() != "pending" || a.tabs[a.current()].blocker_applied {
                    return Err("GTK stale native filters presented for changed allowance".into());
                }
                self.advance("GTK: both controls restored; new allowance detached old filters");
            }
            7 => {
                a.navigate(&self.redirected_url(false)?)?;
                self.advance("GTK: exact host bypasses both layers");
            }
            8 => {
                a.navigate(&self.redirected_url(true)?)?;
                self.advance("GTK: redirect into other host filters without inheriting exception");
            }
            9 => {
                if !a.blocker.borrow().excluded("127.0.0.1") {
                    return Err("GTK exact exception not persisted".into());
                }
                a.save()?;
                self.advance("GTK: redirect back to allowed host bypasses filtering");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }

    #[cfg(not(target_os = "linux"))]
    fn other_observation(&mut self, a: &mut App, generation: u64, v: &Value) -> AppResult<bool> {
        let (network, cosmetic, scriptlet, localhost) = match (self.mode, self.step) {
            (Mode::Write, 1 | 3) => (true, true, false, false),
            (Mode::Write, 4 | 7 | 11) => (true, true, true, false),
            (Mode::Write, 5) => (true, false, true, false),
            (Mode::Write, 6) => (false, false, true, false),
            (Mode::Write, 8 | 10 | 12) | (Mode::Restore, 1) => (false, false, false, false),
            (Mode::Write, 9) | (Mode::Restore, 2) => (true, true, false, true),
            _ => return Ok(false),
        };
        if v["aclibRan"] != !network
            || v["targetedRan"] != !network
            || v["cosmeticHidden"] != cosmetic
            || v["scriptletEarly"] != scriptlet
            || v["href"].as_str() != Some(self.tested_url(localhost)?.as_str())
        {
            return Ok(false);
        }
        #[cfg(target_os = "macos")]
        if self.mode == Mode::Write
            && self.step == 1
            && a.estimate.as_ref().and_then(|(_, n, _)| *n) != Some(2)
        {
            return Ok(false);
        }
        self.generation = generation;
        if self.mode == Mode::Restore {
            if self.step == 1 {
                a.navigate(&self.tested_url(true)?)?;
                self.advance("relaunch: stored exact allowance disables all layers on 127.0.0.1");
            } else {
                self.advance("relaunch: localhost not inherited; network and selectors work");
                return Ok(true);
            }
            return Ok(false);
        }
        let layer = |a: &mut App, l: &str, enabled| {
            a.set_adblock_layer(&json!({"layer":l,"enabled":enabled}))
        };
        match self.step {
            1 => {
                #[cfg(target_os = "macos")]
                {
                    if !a.config.adblock_sponsor {
                        return Err("Expected SponsorBlock on in a fresh profile".into());
                    }
                    layer(a, "sponsor", false)?;
                    if a.config.adblock_sponsor
                        || !a.config.adblock_youtube
                        || a.pending_blocker_reload.is_some()
                    {
                        return Err(
                            "SponsorBlock must toggle independently without reloading".into()
                        );
                    }
                    println!("PASS adblock: SponsorBlock independently disabled");
                }
                a.blocker.borrow_mut().refresh();
                self.advance("two scripts blocked, positive passes, selector hidden, scriptlet off, estimate=2");
            }
            3 => {
                layer(a, "scriptlets", true)?;
                self.advance("503 fallback still blocks on a fresh document");
            }
            4 => {
                layer(a, "cosmetic", false)?;
                self.advance("trusted scriptlet reached the first inline script at DocumentStart");
            }
            5 => {
                layer(a, "network", false)?;
                self.advance("cosmetic layer independently off");
            }
            6 => {
                layer(a, "network", true)?;
                layer(a, "cosmetic", true)?;
                self.advance("network independently off while the DocumentStart scriptlet runs");
            }
            7 => {
                a.set_adblock_site(&json!({"host":"127.0.0.1","disabled":true}))?;
                if a.blocker.borrow().phase() != "pending" || a.tabs[a.current()].blocker_applied {
                    return Err("A pending exact exception still presents the previous native generation as applied".into());
                }
                self.advance(
                    "exact-host exception queued; pending, stale native generation detached",
                );
            }
            8 => {
                a.navigate(&self.redirected_url(false)?)?;
                self.advance("exact allowance bypassed all three layers");
            }
            9 => {
                a.navigate(&self.redirected_url(true)?)?;
                self.advance(
                    "HTTP 302 from exempt into another exact hostname filters the destination",
                );
            }
            10 | 11 => {
                // Exercise the select handler in the real trusted Shell as well as
                // the direct coordinator call at step 7.
                a.shell.evaluate_script(
                    r#"(() => {
                    const menu = document.getElementById('shield');
                    menu.value = 'site';
                    menu.dispatchEvent(new Event('change'));
                })()"#,
                )?;
                self.advance(if self.step == 10 {
                    "redirect bypassed all layers; re-enable from the shield menu"
                } else {
                    "shield menu re-enabled all layers; disable the same host again"
                });
            }
            12 => {
                if !a.blocker.borrow().excluded("127.0.0.1") {
                    return Err("Shield did not persist the exact exception".into());
                }
                a.save()?;
                self.advance("shield menu disabled all layers and refreshed the document");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
