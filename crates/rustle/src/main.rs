#![deny(unsafe_code)]
mod backend;
mod view;
use view::NavigationView;
mod downloads;
#[allow(unsafe_code)]
mod native_ui;
mod navigation_smoke;
mod smoke;

use backend::{FileGate, WryEngine, WryView};
use downloads::{Downloads, display_url};
use native_ui::{Action, NativeUi};
use rustle_core::{Bounds, BrowserEngine, Layout, Surface, TabView, parse_address};
use std::{cell::RefCell, error::Error, rc::Rc};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{Window, WindowBuilder},
};
use url::Url;

type AppResult<T> = Result<T, Box<dyn Error>>;
#[derive(Debug)]
enum Message {
    Shell(String),
    Native(Action),
    Popup(String),
    Page(bool),
    DownloadChanged,
    FindResult(u64, String),
    Tick,
    Probe(usize, String),
    Observed {
        round: u8,
        surface: Surface,
        ok: bool,
    },
}
struct App {
    menu: NativeUi,
    shell: WryView,
    content: WryView,
    window: Window,
    files: Rc<RefCell<FileGate>>,
    downloads: Rc<RefCell<Downloads>>,
    proxy: EventLoopProxy<Message>,
    find_revision: u64,
    shell_ready: bool,
}
fn quoted(value: &str) -> String {
    serde_json::to_string(value).expect("strings serialize")
}
impl App {
    fn layout(&self) -> Layout {
        let s = self
            .window
            .inner_size()
            .to_logical::<f64>(self.window.scale_factor());
        Layout::new(s.width, s.height)
    }
    fn resize(&self) -> AppResult<()> {
        fn place<V: TabView>(view: &V, b: Bounds) -> Result<(), V::Error> {
            if b.has_area() {
                view.set_bounds(b)?
            }
            view.set_visible(b.has_area())
        }
        let l = self.layout();
        place(&self.shell, l.shell)?;
        place(&self.content, l.content)?;
        Ok(())
    }
    fn shell_js(&self, js: &str) -> AppResult<()> {
        if self.shell_ready {
            self.shell.evaluate_script(js)?;
        }
        Ok(())
    }
    fn status(&self, msg: &str) -> AppResult<()> {
        self.shell_js(&format!("window.rustleUi?.status({})", quoted(msg)))
    }
    fn page(&self, busy: bool) -> AppResult<()> {
        let view = &self.content;
        let u = display_url(&view.url()?);
        self.shell_js(&format!(
            "window.rustleUi?.page({},{},{})",
            quoted(&u),
            view.can_go_back()?,
            view.can_go_forward()?
        ))?;
        self.status(if busy { "Загрузка…" } else { "" })
    }
    fn native(&mut self, a: Action) -> AppResult<()> {
        match a {
            Action::FocusAddress | Action::Find => {
                self.shell.focus()?;
                self.shell_js(if matches!(a, Action::Find) {
                    "window.rustleUi?.focus('find')"
                } else {
                    "window.rustleUi?.focus('address')"
                })?;
            }
            Action::Back => {
                if self.content.can_go_back()? {
                    self.content.go_back()?;
                }
                self.content.focus()?;
            }
            Action::Forward => {
                if self.content.can_go_forward()? {
                    self.content.go_forward()?;
                }
                self.content.focus()?;
            }
            Action::Reload => {
                let current = self.content.url()?;
                if current.starts_with("file:")
                    && let Ok(u) = Url::parse(&current)
                {
                    self.files.borrow_mut().grant(&u);
                }
                self.content.reload()?;
            }
            Action::DevTools => self.content.open_devtools(),
            Action::Downloads => {
                let rows = self.downloads.borrow().rows();
                self.menu.show_downloads(&self.window, &rows)?;
            }
        }
        Ok(())
    }
    fn navigate(&mut self, text: &str) -> AppResult<()> {
        match parse_address(text) {
            Ok(u) => {
                self.files.borrow_mut().grant(&u);
                self.content.load_url(u.as_str())?;
                self.content.focus()?;
                self.status("Загрузка…")?;
            }
            Err(e) => self.status(&e.to_string())?,
        }
        Ok(())
    }
    fn find(&mut self, query: &str, direction: i8) -> AppResult<()> {
        if query.len() > 1024 {
            return self.status("Слишком длинный запрос");
        }
        let p = self.proxy.clone();
        self.find_revision = self.find_revision.wrapping_add(1);
        let id = self.find_revision;
        let js = format!(
            "{}({},{})",
            include_str!("../assets/find.js"),
            quoted(query),
            direction
        );
        self.content.evaluate_script_with_callback(&js, move |v| {
            let count = serde_json::from_str::<String>(&v).unwrap_or_default();
            // Remote document results are display-only, never interpreted as commands.
            let valid = count.len() <= 16
                && count
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'/' || b == b'+');
            let _ = p.send_event(Message::FindResult(
                id,
                if valid { count } else { String::new() },
            ));
        })?;
        Ok(())
    }
    fn shell_command(&mut self, body: &str) -> AppResult<()> {
        if body.len() > 16384 {
            return Ok(());
        }
        let Ok(obj) = serde_json::from_str::<serde_json::Value>(body) else {
            return Ok(());
        };
        let action = obj["action"].as_str().unwrap_or("");
        let value = obj["value"].as_str().unwrap_or("");
        match action {
            "ready" => {
                if !self.shell_ready {
                    self.shell_ready = true;
                    println!("Rustle: shell ready");
                }
                self.page(false)?;
            }
            "navigate" => self.navigate(value)?,
            "reload" => self.native(Action::Reload)?,
            "back" => self.native(Action::Back)?,
            "forward" => self.native(Action::Forward)?,
            "downloads" => self.native(Action::Downloads)?,
            "focusContent" => self.content.focus()?,
            "find" => self.find(value, 0)?,
            "next" => self.find(value, 1)?,
            "prev" => self.find(value, -1)?,
            "closeFind" => {
                self.find("", 0)?;
                self.shell_js("window.rustleUi?.closeFind()")?;
                self.content.focus()?;
            }
            _ => {}
        }
        Ok(())
    }
}
fn run() -> AppResult<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let (smoke_mode, probe_origin) = match args.as_slice() {
        [] => (false, None),
        [a] if a == "--smoke" => (true, None),
        [a, u] if a == "--navigation-smoke" => (false, Some(u.to_str().ok_or("Invalid origin")?)),
        _ => return Err("Use: rustle [--smoke | --navigation-smoke http://127.0.0.1:PORT]".into()),
    };
    let mut builder = EventLoopBuilder::<Message>::with_user_event();
    native_ui::configure_event_loop(&mut builder);
    let event_loop = builder.build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Rustle")
        .with_inner_size(LogicalSize::new(920., 580.))
        .with_min_inner_size(LogicalSize::new(320., 220.))
        .with_focused(!smoke_mode && probe_origin.is_none())
        .build(&event_loop)?;
    let init = window.inner_size().to_logical::<f64>(window.scale_factor());
    let layout = Layout::new(init.width, init.height);
    let files = Rc::new(RefCell::new(FileGate::default()));
    let downloads = Rc::new(RefCell::new(Downloads::new()));
    let engine = WryEngine {
        parent: &window,
        proxy: proxy.clone(),
        files: files.clone(),
        downloads: downloads.clone(),
    };
    let p = proxy.clone();
    let menu = NativeUi::install(&window, move |a| {
        let _ = p.send_event(Message::Native(a));
    })?;
    let shell = engine.create_view(Surface::Shell, layout.shell)?;
    let content = engine.create_view(Surface::Content, layout.content)?;
    let mut app = App {
        menu,
        shell,
        content,
        window,
        files,
        downloads,
        proxy: proxy.clone(),
        find_revision: 0,
        shell_ready: false,
    };
    app.resize()?;
    let mut probe = probe_origin
        .map(|u| navigation_smoke::Probe::start(u, proxy.clone()))
        .transpose()?;
    let mut smoke = smoke_mode.then(|| smoke::Smoke::start(proxy));
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let result = (|| -> AppResult<()> {
            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if smoke.is_some() || probe.is_some() {
                        return Err("smoke closed early".into());
                    }
                    *flow = ControlFlow::Exit;
                }
                Event::WindowEvent {
                    event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                    ..
                } => app.resize()?,
                Event::UserEvent(m) => {
                    let result = match &m {
                        Message::Shell(b) => app.shell_command(b),
                        Message::Native(a) => app.native(*a),
                        Message::Popup(u) => {
                            if backend::is_network(u) {
                                app.content.load_url(u).map_err(Into::into)
                            } else {
                                Ok(())
                            }
                        }
                        Message::Page(b) => app.page(*b),
                        Message::DownloadChanged => app.status(&format!(
                            "Загрузки: {} готово",
                            app.downloads.borrow().done()
                        )),
                        Message::FindResult(id, s) if *id == app.find_revision => {
                            app.shell_js(&format!("window.rustleUi?.matches({})", quoted(s)))
                        }
                        _ => Ok(()),
                    };
                    if let Err(e) = result {
                        if smoke.is_some() || probe.is_some() {
                            return Err(e);
                        }
                        eprintln!("Rustle: {e}");
                        let _ = app.status("Не удалось выполнить действие");
                    }
                    if let Some(c) = &mut probe
                        && c.handle(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(c) = &mut smoke
                        && c.handle(&m, &app, app.shell_ready)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                }
                _ => {}
            };
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("Rustle: {e}");
            *flow = ControlFlow::ExitWithCode(1);
        }
    })
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Rustle: {e}");
        std::process::exit(1);
    }
}
