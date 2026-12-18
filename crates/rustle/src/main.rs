#![deny(unsafe_code)]
mod adblock_engine;
#[allow(unsafe_code)]
mod adblock_native;
#[allow(unsafe_code)]
mod agent_guard;
mod agent_protocol;
#[allow(unsafe_code)]
mod agent_view;
mod ai_profiles;
mod ai_session;
mod app;
mod backend;
mod blocker;
mod bookmarks_html;
mod downloads;
mod llm;
mod memory_benchmark;
#[allow(unsafe_code)]
mod native_ui;
mod navigation_smoke;
mod paths;
mod smoke;
mod storage;
mod tabs;
mod view;
mod wallpaper;

use app::{App, Launch};
use native_ui::Action;
use rustle_core::{Surface, TabPlacement};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use tabs::ViewKey;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};

type AppResult<T> = Result<T, Box<dyn Error>>;
enum Message {
    Shell(String),
    Appearance(tabs::ViewKey),
    SearchChoice(ViewKey, rustle_core::SearchEngine),
    Wallpaper(Option<Vec<u8>>),
    AiShell(String),
    LibraryIo(u64, app::library::IoResult),
    AiCaptured(u64, String),
    AiValidate(u64, String),
    AgentReply(u64, app::reviewed::Phase, Result<serde_json::Value, String>),
    AiWorker(u64, ai_session::WorkerEvent),
    BlockerWorker(adblock_engine::WorkerEvent),
    #[cfg(target_os = "macos")]
    BlockerNative(u64, Result<(), String>),
    #[cfg(target_os = "macos")]
    BlockerCandidates(blocker::EstimateToken, String),
    #[cfg(target_os = "macos")]
    BlockerEstimate(blocker::EstimateToken, usize),
    Native(Action),
    PaletteOpened(u64, bool),
    #[cfg(target_os = "windows")]
    NativeFrom(ViewKey, Action),
    Popup(ViewKey, String),
    Page(ViewKey, bool, String),
    #[cfg(target_os = "macos")]
    StartPainted(ViewKey),
    StartChecked(Instant, bool),
    Title(ViewKey),
    DownloadChanged(ViewKey),
    FindResult(ViewKey, u64, String),
    Metadata(ViewKey, u64, String),
    Tick,
    Probe(usize, String),
    Observed {
        round: u8,
        surface: Surface,
        ok: bool,
    },
}
fn run() -> AppResult<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if matches!(args.as_slice(),[a] if a=="--version"||a=="-V") {
        println!("Rustle {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.first().is_some_and(|a| a == "--ai-key") {
        let values = args
            .iter()
            .map(|v| v.to_str().ok_or("Arguments must use UTF-8."))
            .collect::<Result<Vec<_>, _>>()?;
        let values = values.into_iter().map(str::to_owned).collect::<Vec<_>>();
        ai_profiles::run_key_command(&values, &paths::state_dir()?)?;
        return Ok(());
    }
    let release_state = match args.as_slice() {
        [a, path] if a == "--release-smoke" => {
            Some(paths::release_qa_dir(std::path::Path::new(path))?)
        }
        _ => None,
    };
    let mut memory = match args.as_slice() {
        [a, path, port, count, nonce] if a == "--memory-benchmark" => Some(
            memory_benchmark::Workload::new(std::path::Path::new(path), port, count, nonce)?,
        ),
        _ => None,
    };
    let memory_test = memory.is_some();
    let release_test = release_state.is_some();
    if !cfg!(debug_assertions) && !args.is_empty() && !release_test && !memory_test {
        return Err("Use rustle [--version | --ai-key set|delete PROFILE | --release-smoke ABSOLUTE-QA-DIRECTORY | --memory-benchmark ABSOLUTE-QA-DIRECTORY PORT COUNT NONCE].".into());
    }
    let mut placement = TabPlacement::Top;
    let mut ai_mock = None;
    let mut ai_probe = None;
    let mut reviewed_probe = None;
    let mut library_origin = None;
    let mut library_probe = None;
    let mut replay = None;
    let mut ad_probe = None;
    let (smoke_mode,probe_origin)=match args.as_slice() {
        [] => (false,None),
        [a,_] if a=="--release-smoke" => (true,None),
        [a,_,_,_,_] if a=="--memory-benchmark" => (false,None),
        [a] if a=="--smoke" => (true,None),
        [a,p] if a=="--smoke" => { placement=p.to_str().and_then(|s|s.parse().ok()).ok_or("Expected top/left/right/bottom")?; (true,None) },
        [a,u] if a=="--navigation-smoke" => (false,Some(u.to_str().ok_or("Invalid origin")?)),
        [a, origin, phase] if a=="--library-smoke" => {
            if !cfg!(target_os="macos"){return Err("Native library smoke is macOS-only.".into());}
            let u=checked_library_origin(origin.to_str().ok_or("Invalid origin")?)?;
            let restore=match phase.to_str(){Some("write")=>false,Some("restore")=>true,_=>return Err("Expected write or restore.".into())};
            library_probe=Some(app::library_smoke::Probe::new(u.clone(),restore));
            library_origin=Some(u);
            (false,None)
        }
        [a, origin] if a=="--library-fixture" => {
            library_origin=Some(checked_library_origin(origin.to_str().ok_or("Invalid origin")?)?);
            (false,None)
        }
        [a, origin] if a=="--ai-smoke" => {
            let u=checked_ai_origin(origin.to_str().ok_or("Invalid origin")?)?;
            ai_probe=Some(app::ai_smoke::Probe::new(&u));
            ai_mock=Some(u);
            (false,None)
        }
        [a, origin] if a=="--agent-smoke" => {
            if !cfg!(target_os="macos") { return Err("Reviewed-action smoke is macOS-only.".into()); }
            let u=checked_ai_origin(origin.to_str().ok_or("Invalid origin")?)?;
            reviewed_probe=Some(app::reviewed_smoke::Probe::new(&u));
            ai_mock=Some(u);
            (false,None)
        }
        [a, origin] if a=="--ai-fixture" => {
            ai_mock=Some(checked_ai_origin(origin.to_str().ok_or("Invalid origin")?)?);
            (false,None)
        }
        [a, origin] if a=="--adblock-fixture" => {
            ad_probe=Some(app::ad_replay::Probe::new(origin.to_str().ok_or("Invalid origin")?,app::ad_replay::Mode::Manual)?);
            (false,None)
        }
        [a, origin, phase] if a=="--adblock-smoke" => {
            if !cfg!(target_os="macos"){return Err("Native adblock smoke is macOS-only".into());}
            let phase=match phase.to_str(){Some("write")=>app::ad_replay::Mode::Write,Some("restore")=>app::ad_replay::Mode::Restore,_=>return Err("Expected write or restore".into())};
            ad_probe=Some(app::ad_replay::Probe::new(origin.to_str().ok_or("Invalid origin")?,phase)?);
            (false,None)
        }
        [a, origin, phase] if a=="--tabs-smoke" => {
            replay=Some(app::replay::Replay::new(origin.to_str().ok_or("Invalid origin")?,phase.to_str().ok_or("Invalid phase")?)?);
            (false,None)
        }
        _=>return Err("Use: rustle [--smoke [top|left|right|bottom] | --navigation-smoke http://127.0.0.1:PORT | --tabs-smoke ORIGIN write|restore | --library-smoke ORIGIN write|restore | --library-fixture ORIGIN | --ai-fixture ORIGIN | --ai-smoke ORIGIN | --agent-smoke ORIGIN | --ai-key set|delete PROFILE | --adblock-fixture ORIGIN | --adblock-smoke ORIGIN write|restore]".into()),
    };
    let ephemeral = (smoke_mode && !release_test) || probe_origin.is_some();
    let testing = memory_test
        || release_test
        || ephemeral
        || library_probe.is_some()
        || ai_probe.is_some()
        || reviewed_probe.is_some()
        || replay.is_some()
        || ad_probe
            .as_ref()
            .is_some_and(|p| p.mode != app::ad_replay::Mode::Manual);
    let mut builder = EventLoopBuilder::<Message>::with_user_event();
    native_ui::configure_event_loop(&mut builder);
    let event_loop = builder.build();
    let proxy = event_loop.create_proxy();
    let size = if memory_test {
        LogicalSize::new(memory_benchmark::WIDTH, memory_benchmark::HEIGHT)
    } else {
        LogicalSize::new(920., 580.)
    };
    let builder = WindowBuilder::new()
        .with_title("Rustle")
        .with_inner_size(size)
        .with_min_inner_size(LogicalSize::new(320., 220.))
        .with_focused(!testing || memory_test);
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder
            .with_title_hidden(true)
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_traffic_light_inset(app::MAC_BUTTONS)
    };
    let window = builder.build(&event_loop)?;
    let mut app = App::new(
        window,
        proxy.clone(),
        Launch {
            ephemeral: ephemeral || ai_mock.is_some() || memory_test,
            placement,
            replay: replay.as_ref(),
            ad_fixture: ad_probe.as_ref().map(app::ad_replay::Probe::fixture),
            ai_mock: ai_mock.as_deref(),
            library_fixture: library_origin.as_ref(),
            avoid_focus: testing && !memory_test,
            release_state,
            memory: memory.as_ref(),
        },
    )?;
    if release_test {
        app.check_release_smoke()?;
    }
    let mut probe = probe_origin
        .map(|u| navigation_smoke::Probe::start(u, proxy.clone()))
        .transpose()?;
    let mut smoke = smoke_mode.then(|| smoke::Smoke::start(proxy));
    let mut wake = Instant::now();
    event_loop.run(move |event, _, flow| {
        let result = (|| -> AppResult<()> {
            if Instant::now() >= wake {
                if let Err(e) = app.tick() {
                    if testing {
                        return Err(e);
                    }
                    log_app_error(&app, e.as_ref());
                }
                if let Some(r) = &mut replay {
                    r.pulse(&mut app)?;
                }
                if let Some(r) = &mut ad_probe {
                    r.pulse(&mut app)?;
                }
                if let Some(r) = &reviewed_probe {
                    r.pulse(&app)?;
                }
                if let Some(r) = &ai_probe {
                    r.pulse(&app)?;
                }
                if let Some(r) = &mut library_probe {
                    r.pulse(&mut app)?;
                }
                if let Some(r) = &mut memory {
                    r.pulse(&app)?;
                }
                wake = Instant::now() + Duration::from_millis(250);
            }
            *flow = ControlFlow::WaitUntil(wake);
            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if testing
                        && !memory
                            .as_ref()
                            .is_some_and(memory_benchmark::Workload::reported)
                    {
                        return Err("smoke closed early".into());
                    }
                    app.save()?;
                    *flow = ControlFlow::Exit;
                }
                Event::WindowEvent {
                    event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                    ..
                } => app.window_resized()?,
                Event::WindowEvent {
                    event: WindowEvent::Focused(false),
                    ..
                } => app.palette_window_lost_focus(),
                Event::UserEvent(m) => {
                    if let Err(e) = app.message(&m) {
                        if testing {
                            return Err(e);
                        }
                        log_app_error(&app, e.as_ref());
                        let _ = app.status("Не удалось выполнить действие");
                    }
                    if app.exit_requested {
                        *flow = ControlFlow::Exit;
                        return Ok(());
                    }
                    if let Some(r) = &mut memory {
                        r.page(&m, &app);
                    }
                    if let Some(c) = &mut probe
                        && c.handle(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(r) = &mut replay
                        && r.result(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(r) = &mut ad_probe
                        && r.result(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(r) = &mut reviewed_probe
                        && r.result(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(r) = &mut ai_probe
                        && r.result(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(r) = &mut library_probe
                        && r.result(&m, &mut app)?
                    {
                        *flow = ControlFlow::Exit;
                    }
                    if let Some(c) = &mut smoke
                        && c.handle(&m, &mut app)?
                    {
                        if release_test {
                            println!("PASS release smoke");
                        }
                        *flow = ControlFlow::Exit;
                    }
                }
                Event::LoopDestroyed => {
                    if let Err(e) = app.save() {
                        eprintln!("Rustle: {e}");
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            log_app_error(&app, e.as_ref());
            *flow = ControlFlow::ExitWithCode(1);
        }
    })
}
fn log_app_error(app: &App, error: &dyn Error) {
    if app.in_private() {
        eprintln!("Rustle: ошибка операции в приватной вкладке.");
    } else {
        eprintln!("Rustle: {error}");
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("Rustle: {e}");
        std::process::exit(1);
    }
}

fn checked_ai_origin(input: &str) -> AppResult<String> {
    if !cfg!(debug_assertions) {
        return Err("AI fixture is available only in debug builds.".into());
    }
    let url = url::Url::parse(input)?;
    let key = std::env::var("RUSTLE_STATE_KEY").unwrap_or_default();
    if !key.starts_with("qa-ai-")
        || key.len() <= 6
        || key.len() > 32
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(
            "AI fixture requires a dedicated qa-ai-* key and http://127.0.0.1:PORT.".into(),
        );
    }
    Ok(url.to_string())
}

fn checked_library_origin(input: &str) -> AppResult<url::Url> {
    if !cfg!(debug_assertions) {
        return Err("Library fixture is available only in debug builds.".into());
    }
    let u = url::Url::parse(input)?;
    let key = std::env::var("RUSTLE_STATE_KEY").unwrap_or_default();
    if !key.starts_with("qa-library-")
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
            "Library fixture requires a dedicated qa-library-* key and http://127.0.0.1:PORT."
                .into(),
        );
    }
    Ok(u)
}
