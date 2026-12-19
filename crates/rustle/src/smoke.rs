//! Opt-in native smoke test: child bounds + actual DOM viewports, then resize and repeat.
use crate::WindowProxy;
use crate::{Action, App, Message, view::NavigationView};
use rustle_core::Surface;
use std::{
    error::Error,
    thread,
    time::{Duration, Instant},
};
use tao::dpi::LogicalSize;

#[cfg(target_os = "linux")]
fn gtk_client_size(window: &tao::window::Window) -> (i32, i32) {
    use gtk::prelude::GtkWindowExt;
    use tao::platform::unix::WindowExtUnix;
    window.gtk_window().size()
}

#[cfg(target_os = "linux")]
fn viewport(layout: rustle_core::TabLayout) -> (f64, f64) {
    (
        (layout.shell.x + layout.shell.width).max(layout.content.x + layout.content.width),
        (layout.shell.y + layout.shell.height).max(layout.content.y + layout.content.height),
    )
}

pub struct Smoke {
    proxy: WindowProxy,
    start: Instant,
    round: u8,
    matches: [bool; 2],
    original: String,
    #[cfg(target_os = "linux")]
    first_viewport: (f64, f64),
    split_peer: String,
}

impl Smoke {
    pub fn start(proxy: WindowProxy) -> Self {
        let timer = proxy.clone();
        thread::spawn(move || {
            while timer.send_event(Message::Tick).is_ok() {
                thread::sleep(Duration::from_millis(250));
            }
        });
        Self {
            proxy,
            start: Instant::now(),
            round: 0,
            matches: [false; 2],
            original: String::new(),
            #[cfg(target_os = "linux")]
            first_viewport: (0., 0.),
            split_peer: String::new(),
        }
    }

    pub fn handle(&mut self, message: &Message, app: &mut App) -> Result<bool, Box<dyn Error>> {
        let l = app.layout();
        match message {
            Message::Tick => {
                if self.start.elapsed() > Duration::from_secs(20) {
                    let error = format!(
                        "smoke timeout: round={}, shell ready={}, seen={:?}",
                        self.round, app.shell_ready, self.matches
                    );
                    #[cfg(target_os = "linux")]
                    let error = {
                        let tao = app
                            .window
                            .inner_size()
                            .to_logical::<f64>(app.window.scale_factor());
                        format!(
                            "{error}; GTK client={:?}; Tao configure={}x{}; browser viewport {:?}→{:?}",
                            gtk_client_size(&app.window),
                            tao.width,
                            tao.height,
                            self.first_viewport,
                            viewport(l)
                        )
                    };
                    return Err(error.into());
                }
                #[cfg(target_os = "linux")]
                if self.round == 1 {
                    let (width, height) = viewport(l);
                    let (client_width, client_height) = gtk_client_size(&app.window);
                    // Tao sends gtk_window_resize using logical *client* size,
                    // but inner_size caches raw GDK configure dimensions;
                    // Wayland CSD may add borders/titlebar to those. Compare
                    // the request with GTK's client-size readback instead.
                    // An actual, smaller allocation on both axes is still
                    // mandatory. The GTK menu can consume part of its height.
                    if (client_width, client_height) != (700, 420)
                        || (width - f64::from(client_width)).abs() > 1.
                        || height > f64::from(client_height) + 1.
                        || width >= self.first_viewport.0 - 8.
                        || height >= self.first_viewport.1 - 8.
                    {
                        return Ok(false);
                    }
                }
                #[cfg(not(target_os = "linux"))]
                if self.round == 1
                    && (((l.shell.x + l.shell.width).max(l.content.x + l.content.width) - 700.)
                        .abs()
                        > 1.
                        || ((l.shell.y + l.shell.height).max(l.content.y + l.content.height)
                            - 420.)
                            .abs()
                            > 1.)
                {
                    return Ok(false);
                }
                if matches!(self.round, 9 | 10) {
                    let layout = app.split_layout().ok_or("Split was not retained")?;
                    let expected_active = if self.round == 9 {
                        &layout.left_id
                    } else {
                        &layout.right_id
                    };
                    if app
                        .content()
                        .native_content_key()
                        .is_none_or(|key| key.id.to_string() != *expected_active)
                    {
                        return Err("Split selection did not follow tab command".into());
                    }
                    let panes = app
                        .split_renderers()
                        .ok_or("Split renderers were replaced")?;
                    let bounds = [
                        layout.left.ok_or("Left pane hidden")?.into(),
                        layout.right.ok_or("Right pane hidden")?.into(),
                    ];
                    #[cfg(target_os = "windows")]
                    if !app.split_native_order(panes)? {
                        return Ok(false);
                    }
                    let round = self.round;
                    let scale = app.window.scale_factor();
                    let exact_bounds = |b| {
                        if cfg!(target_os = "windows") {
                            rustle_core::TabLayout::snap_edges(b, scale)
                        } else {
                            b
                        }
                    };
                    // Both native panes must match during the same round,
                    // individually, regardless of which one has focus.
                    let seen = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
                    for (i, (view, bounds)) in panes.into_iter().zip(bounds).enumerate() {
                        let seen = seen.clone();
                        let proxy = self.proxy.clone();
                        view.inspect(Surface::Content, exact_bounds(bounds), scale, move |ok| {
                            if ok {
                                let bit = 1 << i;
                                if seen.fetch_or(bit, std::sync::atomic::Ordering::AcqRel) | bit
                                    == 3
                                {
                                    let _ = proxy.send_event(Message::Observed {
                                        round,
                                        surface: Surface::Content,
                                        ok,
                                    });
                                }
                            }
                        })?;
                    }
                    let gutter = layout.gutter.ok_or("Split gutter not visible")?;
                    let (x, y) = (gutter.x + gutter.width / 2., gutter.y + gutter.height / 2.);
                    let proxy = self.proxy.clone();
                    app.shell.evaluate_script_with_callback(&format!(
                        "document.body.dataset.split === 'visible' && document.elementFromPoint({x},{y})?.id === 'split-gutter'"
                    ), move |ok| {
                        let _ = proxy.send_event(Message::Observed {round, surface: Surface::Shell, ok: ok == "true"});
                    })?;
                    return Ok(false);
                }
                if self.round >= 3 {
                    if app.start_pending() {
                        return Ok(false);
                    }
                    if self.round == 3 && app.content().web.id() == self.original {
                        return Err("Draft page was shared".into());
                    }
                    let round = self.round;
                    let proxy = self.proxy.clone();
                    let js = match round {
                        3 => "document.getElementById('search-input')?.value === ''",
                        4 => {
                            r#"(() => {
                            const page = window.rustleStartPage;
                            const wall = document.getElementById('wallpaper');
                            if (!page || !wall) return false;
                            const appearance = theme => {
                              page.apply({skin:'porcelain', theme});
                              return [getComputedStyle(document.body).color, getComputedStyle(wall).backgroundImage];
                            };
                            const day = appearance('light'), night = appearance('dark'), auto = appearance('system');
                            const expected = matchMedia('(prefers-color-scheme: dark)').matches ? night : day;
                            return day[0] !== night[0] && day[1] !== night[1] &&
                              auto[0] === expected[0] && auto[1] === expected[1] &&
                              document.getElementById('search-input')?.value === 'local draft';
                        })()"#
                        }
                        5 => {
                            "document.getElementById('sp-search-google')?.getAttribute('aria-pressed') === 'true'"
                        }
                        6 => "document.getElementById('engine-name')?.textContent === 'Google'",
                        7 => {
                            "document.getElementById('sp-search-duckduckgo')?.getAttribute('aria-pressed') === 'true'"
                        }
                        8 => "!!document.getElementById('search-input') && !window.beforeReload",
                        _ => unreachable!(),
                    };
                    let view = if matches!(round, 5 | 7) {
                        &app.shell
                    } else {
                        app.content()
                    };
                    view.evaluate_script_with_callback(js, move |v| {
                        let _ = proxy.send_event(Message::Observed {
                            round,
                            surface: Surface::Content,
                            ok: v == "true",
                        });
                    })?;
                    return Ok(false);
                }
                if self.round == 2 {
                    if app.start_pending() {
                        return Ok(false);
                    }
                    #[cfg(target_os = "linux")]
                    if app.content().web.id() != self.original {
                        return Err("GTK pristine start child recreated during Ctrl+T burst".into());
                    }
                    // Exercise the real native tab path without taking OS focus.
                    // Occlusion can mark an unfocused macOS window as
                    // document.hidden even when its child is correctly shown.
                    #[cfg(target_os = "macos")]
                    {
                        use wry::WebViewExtMacOS;
                        if app.content().web.id() != self.original {
                            return Err("Start child recreated".into());
                        }
                        if app.content().web.webview().isHidden() {
                            return Ok(false);
                        }
                    }
                    for (surface, view, js) in [
                        (
                            Surface::Shell,
                            &app.shell,
                            r#"(() => {
                            const rect = id => document.getElementById(id).getBoundingClientRect();
                            const shield = rect('shield'), nav = rect('nav');
                            const native = document.body.dataset.windowControls === 'true';
                            const inset = rect('tabstrip').left;
                            return (!native || (inset >= 80 && inset <= 96))
                                && document.querySelectorAll('.tab').length === 7
                                && nav.height >= 37 && rect('back').width >= 33
                                && Math.abs(shield.width - rect('downloads').width) <= 2
                                && [shield,nav,rect('reload'),rect('ai-open')].every(r =>
                                    r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight);
                        })()"#,
                        ),
                        (
                            Surface::Content,
                            app.content(),
                            r#"(() => {
                            const input = document.getElementById('search-input');
                            if (!input || !document.body.dataset.start) return false;
                            input.focus();
                            input.value='local draft';
                            input.dispatchEvent(new Event('input'));
                            return document.activeElement === input;
                        })()"#,
                        ),
                    ] {
                        let proxy = self.proxy.clone();
                        #[cfg(target_os = "windows")]
                        let caption_probe;
                        #[cfg(target_os = "windows")]
                        let js = if surface == Surface::Shell {
                            caption_probe = format!("({js}) && (() => {{
                                const topBar = document.body.dataset.placement === 'top';
                                const controls = document.getElementById('windows-caption');
                                if (!topBar) return controls.hidden;
                                const r = controls.getBoundingClientRect();
                                return !controls.hidden && r.width >= 90 && r.right <= innerWidth &&
                                    r.left >= document.getElementById('newTab').getBoundingClientRect().right &&
                                    r.top >= 0 && r.bottom <= innerHeight;
                            }})()");
                            caption_probe.as_str()
                        } else {
                            js
                        };
                        view.evaluate_script_with_callback(js, move |v| {
                            let _ = proxy.send_event(Message::Observed {
                                round: 2,
                                surface,
                                ok: v == "true",
                            });
                        })?;
                    }
                    return Ok(false);
                }
                for (surface, view, b) in [
                    (Surface::Shell, &app.shell, l.shell),
                    (Surface::Content, app.content(), l.content),
                ] {
                    let proxy = self.proxy.clone();
                    let round = self.round;
                    view.inspect(surface, b, app.window.scale_factor(), move |ok| {
                        let _ = proxy.send_event(Message::Observed { round, surface, ok });
                    })?;
                }
            }
            Message::Observed {
                round,
                surface,
                ok: true,
            } if *round == self.round => {
                self.matches[match surface {
                    Surface::Shell => 0,
                    Surface::Content => 1,
                    Surface::Ai => return Ok(false),
                }] = true;
                if app.shell_ready && self.matches == [true; 2] {
                    #[cfg(target_os = "macos")]
                    if !app.content().swipes_enabled() || app.shell.swipes_enabled() {
                        return Err("Swipe navigation must be limited to content".into());
                    }
                    if self.round == 2 {
                        println!(
                            "PASS new tab visible, toolbar fits and search receives DOM focus"
                        );
                        self.round = 3;
                        #[cfg(target_os = "linux")]
                        println!("PASS GTK six new tabs retained the pristine start view");
                        #[cfg(target_os = "macos")]
                        use wry::WebViewExtMacOS;
                        #[cfg(target_os = "macos")]
                        let draft = app.content().web.webview();
                        app.native(Action::NewTab)?;
                        #[cfg(target_os = "macos")]
                        if draft.isHidden() || !app.start_pending() {
                            return Err("Draft page was lost during the handoff".into());
                        }
                        return Ok(false);
                    }
                    if self.round == 3 {
                        self.round = 4;
                        app.native(Action::CloseTab)?;
                        return Ok(false);
                    }
                    if self.round == 4 {
                        println!("PASS draft isolated and restored after closing blank tab");
                        self.round = 5;
                        app.content()
                            .evaluate_script("document.getElementById('engine-btn').click()")?;
                        return Ok(false);
                    }
                    if self.round == 5 {
                        if let Some(key) = app.content().native_content_key() {
                            app.content().pin();
                            self.split_peer = key.id.to_string();
                        }
                        self.round = 6;
                        app.native(Action::NewTab)?;
                        return Ok(false);
                    }
                    if self.round == 6 {
                        self.round = 7;
                        app.content()
                            .evaluate_script("document.getElementById('engine-btn').click()")?;
                        return Ok(false);
                    }
                    if self.round == 7 {
                        println!(
                            "PASS Google carried to a new tab, DuckDuckGo restored in settings"
                        );
                        app.content().evaluate_script("window.beforeReload=true")?;
                        app.native(Action::Reload)?;
                        self.round = 8;
                        return Ok(false);
                    }
                    if self.round == 8 {
                        println!("PASS reload restores the start page");
                        if self.split_peer.is_empty() {
                            return Ok(true);
                        }
                        let left = app
                            .content()
                            .native_content_key()
                            .ok_or("Missing split owner")?;
                        app.shell_command(
                            &serde_json::json!({"v":1,"action":"splitView","op":"open",
                            "leftId":left.id.to_string(),"rightId":self.split_peer})
                            .to_string(),
                        )?;
                        self.matches = [false; 2];
                        self.round = 9;
                        return Ok(false);
                    }
                    if self.round == 9 {
                        let current = app.split_layout().ok_or("Missing split layout")?;
                        app.shell_command(
                            &serde_json::json!({"v":1,"action":"splitView","op":"resize",
                            "receipt":current.receipt,"permille":600})
                            .to_string(),
                        )?;
                        app.shell_command(
                            &serde_json::json!({"v":1,"action":"selectTab","id":self.split_peer})
                                .to_string(),
                        )?;
                        let next = app.split_layout().ok_or("Lost split layout")?;
                        if next.permille == current.permille {
                            return Err("Split did not resize".into());
                        }
                        self.matches = [false; 2];
                        self.round = 10;
                        return Ok(false);
                    }
                    if self.round == 10 {
                        println!(
                            "PASS split both native and DOM pane bounds, gutter hit area, resize and pane selection"
                        );
                        return Ok(true);
                    }
                    println!(
                        "PASS round={} scale={} native+DOM shell={}x{} content={}x{} at y={}; shell IPC ready",
                        self.round,
                        app.window.scale_factor(),
                        l.shell.width,
                        l.shell.height,
                        l.content.width,
                        l.content.height,
                        l.content.y
                    );
                    if self.round == 1 && cfg!(debug_assertions) {
                        self.round = 2;
                        self.matches = [false; 2];
                        #[cfg(target_os = "macos")]
                        use wry::WebViewExtMacOS;
                        #[cfg(target_os = "macos")]
                        let previous = app.content().web.webview();
                        self.original = app.content().web.id().to_owned();
                        // No load callback can mask a missing frame during this burst.
                        for _ in 0..6 {
                            app.native(Action::NewTab)?;
                            #[cfg(target_os = "macos")]
                            if previous.isHidden()
                                || !std::ptr::eq(&*previous, &*app.content().web.webview())
                            {
                                return Err(
                                    "Expected the same visible start view across Cmd+T".into()
                                );
                            }
                        }
                        return Ok(false);
                    }
                    if self.round == 1 {
                        println!("PASS native smoke; closing");
                        return Ok(true);
                    }
                    #[cfg(target_os = "linux")]
                    {
                        self.first_viewport = viewport(l);
                    }
                    self.round = 1;
                    self.matches = [false; 2];
                    app.window.set_inner_size(LogicalSize::new(700., 420.));
                }
            }
            _ => {}
        }
        Ok(false)
    }
}
