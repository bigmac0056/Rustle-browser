#![forbid(unsafe_code)]
mod backend;
mod smoke;

use backend::{WryEngine, WryView};
use rustle_core::{Bounds, BrowserEngine, Layout, ShellCommand, Surface, TabView};
use std::error::Error;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Window, WindowBuilder},
};

#[derive(Debug)]
enum Message {
    Shell(ShellCommand),
    Tick,
    Observed {
        round: u8,
        surface: Surface,
        ok: bool,
    },
}

struct App {
    // Views must be dropped before the parent window.
    shell: WryView,
    content: WryView,
    window: Window,
}

impl App {
    fn layout(&self) -> Layout {
        let s = self
            .window
            .inner_size()
            .to_logical::<f64>(self.window.scale_factor());
        Layout::new(s.width, s.height)
    }

    fn resize(&self) -> Result<(), Box<dyn Error>> {
        fn place(view: &impl TabView<Error = wry::Error>, b: Bounds) -> wry::Result<()> {
            if b.has_area() {
                view.set_bounds(b)?;
            }
            view.set_visible(b.has_area())
        }
        let l = self.layout();
        place(&self.shell, l.shell)?;
        place(&self.content, l.content)?;
        Ok(())
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let smoke_mode = match args.as_slice() {
        [] => false,
        [arg] if arg == "--smoke" => true,
        _ => return Err("Use: rustle [--smoke]".into()),
    };

    let event_loop = EventLoopBuilder::<Message>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Rustle")
        .with_inner_size(LogicalSize::new(920., 580.))
        .with_min_inner_size(LogicalSize::new(320., 220.))
        .with_focused(!smoke_mode)
        .build(&event_loop)?;
    let initial = window.inner_size().to_logical::<f64>(window.scale_factor());
    let initial = Layout::new(initial.width, initial.height);
    let engine = WryEngine {
        parent: &window,
        proxy: proxy.clone(),
    };
    let shell = engine.create_view(Surface::Shell, initial.shell)?;
    let content = engine.create_view(Surface::Content, initial.content)?;
    let app = App {
        shell,
        content,
        window,
    };
    app.resize()?;
    let mut smoke = smoke_mode.then(|| smoke::Smoke::start(proxy));
    let mut shell_ready = false;

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let result = (|| -> Result<(), Box<dyn Error>> {
            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if smoke.is_some() {
                        return Err("smoke closed before both rounds completed".into());
                    }
                    *flow = ControlFlow::Exit;
                }
                Event::WindowEvent {
                    event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                    ..
                } => app.resize()?,
                Event::UserEvent(Message::Shell(ShellCommand::Ready)) => {
                    if !shell_ready {
                        println!("Rustle: shell ready");
                    }
                    shell_ready = true;
                }
                Event::UserEvent(message) => {
                    if let Some(check) = &mut smoke
                        && check.handle(&message, &app, shell_ready)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("Rustle: {error}");
            *flow = ControlFlow::ExitWithCode(1);
        }
    })
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Rustle: {error}");
        std::process::exit(1);
    }
}
