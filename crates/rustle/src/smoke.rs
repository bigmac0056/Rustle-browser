//! Opt-in native smoke test: child bounds + actual DOM viewports, then resize and repeat.
use crate::{App, Message};
use rustle_core::Surface;
use std::{
    error::Error,
    thread,
    time::{Duration, Instant},
};
use tao::{dpi::LogicalSize, event_loop::EventLoopProxy};

pub struct Smoke {
    proxy: EventLoopProxy<Message>,
    start: Instant,
    round: u8,
    matches: [bool; 2],
}

impl Smoke {
    pub fn start(proxy: EventLoopProxy<Message>) -> Self {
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
        }
    }

    pub fn handle(
        &mut self,
        message: &Message,
        app: &App,
        shell_ready: bool,
    ) -> Result<bool, Box<dyn Error>> {
        let l = app.layout();
        match message {
            Message::Tick => {
                if self.start.elapsed() > Duration::from_secs(20) {
                    return Err(format!(
                        "smoke timeout: round={}, shell ready={shell_ready}, seen={:?}",
                        self.round, self.matches
                    )
                    .into());
                }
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
                if shell_ready && self.matches == [true; 2] {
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
                    if self.round == 1 {
                        println!("PASS native smoke; closing");
                        return Ok(true);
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
