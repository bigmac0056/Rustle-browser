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

use app::{App, Launch, ProfileRuntime};
use native_ui::Action;
use rustle_core::{Surface, TabPlacement};
use std::{
    collections::BTreeMap,
    error::Error,
    rc::Rc,
    time::{Duration, Instant},
};
use tabs::ViewKey;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopClosed, EventLoopProxy},
    window::{WindowBuilder, WindowId},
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
pub(crate) enum Routed {
    Window(u64, Message),
    Profile(Message),
    #[cfg(target_os = "macos")]
    Quit,
}

#[derive(Clone)]
pub(crate) struct WindowProxy {
    instance: Option<u64>,
    raw: EventLoopProxy<Routed>,
}

impl WindowProxy {
    fn profile(raw: EventLoopProxy<Routed>) -> Self {
        Self {
            instance: None,
            raw,
        }
    }

    pub(crate) fn for_window(&self, instance: u64) -> Self {
        Self {
            instance: Some(instance),
            raw: self.raw.clone(),
        }
    }

    pub(crate) fn instance(&self) -> u64 {
        self.instance.expect("window-local origin required")
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn quit(&self) {
        let _ = self.raw.send_event(Routed::Quit);
    }

    pub(crate) fn send_event(&self, message: Message) -> Result<(), EventLoopClosed<Routed>> {
        self.raw.send_event(match self.instance {
            Some(id) => Routed::Window(id, message),
            None => Routed::Profile(message),
        })
    }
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
    let mut builder = EventLoopBuilder::<Routed>::with_user_event();
    native_ui::configure_event_loop(&mut builder);
    let event_loop = builder.build();
    let proxy = WindowProxy::profile(event_loop.create_proxy());
    let menu = native_ui::ProcessMenu::install(proxy.clone())?;
    let profile = Rc::new(ProfileRuntime::default());
    let allow_windows = args.is_empty();
    let (ids, mut next_session) = if allow_windows {
        let store = storage::BrowserStore::open(&paths::state_dir()?)?;
        let ids = store.restore_windows()?;
        let next_session = store
            .next_window_id()?
            .max(ids.last().copied().unwrap_or(0).saturating_add(1));
        (ids, next_session)
    } else {
        (vec![storage::FIRST_SESSION_WINDOW], 2)
    };
    let mut next_instance = 1_u64;
    let mut windows = BTreeMap::new();
    let size = if memory_test {
        LogicalSize::new(memory_benchmark::WIDTH, memory_benchmark::HEIGHT)
    } else {
        LogicalSize::new(920., 580.)
    };
    for (i, session_id) in ids.into_iter().enumerate() {
        let id = next_instance;
        next_instance += 1;
        let window =
            browser_window(size, i == 0 && (!testing || memory_test)).build(&event_loop)?;
        let mut app = App::new(
            window,
            proxy.for_window(id),
            Launch {
                ephemeral: ephemeral || ai_mock.is_some() || memory_test,
                profile: profile.clone(),
                profile_proxy: proxy.clone(),
                session_id,
                fresh: false,
                placement,
                replay: replay.as_ref(),
                ad_fixture: ad_probe.as_ref().map(app::ad_replay::Probe::fixture),
                ai_mock: ai_mock.as_deref(),
                library_fixture: library_origin.as_ref(),
                avoid_focus: testing && !memory_test,
                release_state: release_state.clone(),
                memory: memory.as_ref(),
            },
        )?;
        if release_test {
            app.check_release_smoke()?;
        }
        windows.insert(id, app);
    }
    let primary = 1;
    let mut probe = probe_origin
        .map(|u| navigation_smoke::Probe::start(u, proxy.for_window(primary)))
        .transpose()?;
    let mut smoke = smoke_mode.then(|| smoke::Smoke::start(proxy.for_window(primary)));
    let mut wake = Instant::now();
    event_loop.run(move |event, target, flow| {
        // Retain the one process menu for exactly the dispatcher lifetime.
        let _menu = &menu;
        let result = (|| -> AppResult<()> {
            if Instant::now() >= wake {
                for app in windows.values_mut() {
                    if let Err(e) = app.tick() {
                        if testing {
                            return Err(e);
                        }
                        log_app_error(app, e.as_ref());
                    }
                }
                if let Some(app) = windows.get_mut(&primary) {
                    if let Some(r) = &mut replay {
                        r.pulse(app)?;
                    }
                    if let Some(r) = &mut ad_probe {
                        r.pulse(app)?;
                    }
                    if let Some(r) = &reviewed_probe {
                        r.pulse(app)?;
                    }
                    if let Some(r) = &ai_probe {
                        r.pulse(app)?;
                    }
                    if let Some(r) = &mut library_probe {
                        r.pulse(app)?;
                    }
                    if let Some(r) = &mut memory {
                        r.pulse(app)?;
                    }
                }
                wake = Instant::now() + Duration::from_millis(250);
            }
            *flow = ControlFlow::WaitUntil(wake);
            match event {
                Event::WindowEvent {
                    window_id, event, ..
                } => {
                    let Some(id) = window_instance(&windows, window_id) else {
                        return Ok(());
                    };
                    let last = windows.len() == 1;
                    let app = windows.get_mut(&id).expect("live matching window");
                    match event {
                        WindowEvent::CloseRequested => {
                            if testing
                                && !memory
                                    .as_ref()
                                    .is_some_and(memory_benchmark::Workload::reported)
                            {
                                return Err("smoke closed early".into());
                            }
                            match app.close_window(last, false) {
                                Ok(()) => {
                                    windows.remove(&id);
                                    if last {
                                        *flow = ControlFlow::Exit;
                                    }
                                }
                                Err(e) if testing => return Err(e),
                                Err(e) => close_error(app, e.as_ref()),
                            }
                        }
                        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                            if let Err(e) = app.window_resized() {
                                if testing {
                                    return Err(e);
                                }
                                log_app_error(app, e.as_ref());
                            }
                        }
                        WindowEvent::Focused(false) => app.palette_window_lost_focus(),
                        _ => {}
                    }
                }
                Event::UserEvent(Routed::Window(id, m)) => {
                    let last = windows.len() == 1;
                    let Some(app) = windows.get_mut(&id) else {
                        return Ok(());
                    };
                    if let Err(e) = app.message(&m) {
                        if testing {
                            return Err(e);
                        }
                        log_app_error(app, e.as_ref());
                        let _ = app.status("Не удалось выполнить действие");
                    }
                    if std::mem::take(&mut app.exit_requested) {
                        match app.close_window(last, true) {
                            Ok(()) => {
                                windows.remove(&id);
                                if last {
                                    *flow = ControlFlow::Exit;
                                }
                            }
                            Err(e) if testing => return Err(e),
                            Err(e) => close_error(app, e.as_ref()),
                        }
                        return Ok(());
                    }
                    let new_window = std::mem::take(&mut app.new_window_requested);
                    if id == primary && !allow_windows {
                        if let Some(r) = &mut memory {
                            r.page(&m, app);
                        }
                        if let Some(c) = &mut probe
                            && c.handle(&m, app)?
                        {
                            *flow = ControlFlow::Exit;
                        }
                        if let Some(r) = &mut replay
                            && r.result(&m, app)?
                        {
                            *flow = ControlFlow::Exit;
                        }
                        if let Some(r) = &mut ad_probe
                            && r.result(&m, app)?
                        {
                            *flow = ControlFlow::Exit;
                        }
                        if let Some(r) = &mut reviewed_probe
                            && r.result(&m, app)?
                        {
                            *flow = ControlFlow::Exit;
                        }
                        if let Some(r) = &mut ai_probe
                            && r.result(&m, app)?
                        {
                            *flow = ControlFlow::Exit;
                        }
                        if let Some(r) = &mut library_probe
                            && r.result(&m, app)?
                        {
                            *flow = ControlFlow::Exit;
                        }
                        if let Some(c) = &mut smoke
                            && c.handle(&m, app)?
                        {
                            if release_test {
                                println!("PASS release smoke");
                            }
                            *flow = ControlFlow::Exit;
                        }
                    }
                    // Other windows apply an actual committed shared edit
                    // before a subsequent command; local geometry is unchanged.
                    for app in windows.values_mut() {
                        if let Err(e) = app.sync_profile() {
                            if testing {
                                return Err(e);
                            }
                            log_app_error(app, e.as_ref());
                        }
                    }
                    if new_window && allow_windows {
                        if windows.len() >= storage::MAX_SESSION_WINDOWS {
                            windows[&id].status("Достигнут предел открытых окон.")?;
                            return Ok(());
                        }
                        let create = (|| -> AppResult<(u64, App)> {
                            let instance = next_instance;
                            next_instance = next_instance
                                .checked_add(1)
                                .ok_or("Too many native windows")?;
                            let session_id = next_session;
                            next_session = next_session
                                .checked_add(1)
                                .ok_or("Too many saved windows")?;
                            let window = browser_window(size, true).build(target)?;
                            let mut app = App::new(
                                window,
                                proxy.for_window(instance),
                                Launch {
                                    ephemeral: false,
                                    profile: profile.clone(),
                                    profile_proxy: proxy.clone(),
                                    session_id,
                                    fresh: true,
                                    placement,
                                    replay: None,
                                    ad_fixture: None,
                                    ai_mock: None,
                                    library_fixture: None,
                                    avoid_focus: false,
                                    release_state: None,
                                    memory: None,
                                },
                            )?;
                            app.save()?;
                            Ok((instance, app))
                        })();
                        match create {
                            Ok((instance, app)) => {
                                windows.insert(instance, app);
                            }
                            Err(e) => {
                                log_app_error(&windows[&id], e.as_ref());
                                let _ = windows[&id].status("Не удалось открыть новое окно.");
                            }
                        }
                    }
                }
                Event::UserEvent(Routed::Profile(message)) => {
                    if profile.blocker_message(&message, &proxy) {
                        for app in windows.values_mut() {
                            if let Err(e) = app.blocker_updated() {
                                if testing {
                                    return Err(e);
                                }
                                log_app_error(app, e.as_ref());
                            }
                        }
                    }
                }
                #[cfg(target_os = "macos")]
                Event::UserEvent(Routed::Quit) => {
                    let mut saved = true;
                    for app in windows.values_mut() {
                        if let Err(e) = app.save() {
                            saved = false;
                            close_error(app, e.as_ref());
                        }
                    }
                    if saved {
                        *flow = ControlFlow::Exit;
                    }
                }
                Event::LoopDestroyed => {
                    for app in windows.values_mut() {
                        if let Err(e) = app.save() {
                            log_app_error(app, e.as_ref());
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            if let Some(app) = windows.values().next() {
                log_app_error(app, e.as_ref());
            } else {
                eprintln!("Rustle: {e}");
            }
            *flow = ControlFlow::ExitWithCode(1);
        }
    });
}

fn browser_window(size: LogicalSize<f64>, focused: bool) -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title("Rustle")
        .with_inner_size(size)
        .with_min_inner_size(LogicalSize::new(320., 220.))
        .with_focused(focused);
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder
            .with_title_hidden(true)
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_traffic_light_inset(app::MAC_BUTTONS)
    };
    builder
}

fn window_instance(windows: &BTreeMap<u64, App>, event_window: WindowId) -> Option<u64> {
    windows
        .iter()
        .find(|(_, app)| app.window.id() == event_window)
        .map(|(&id, _)| id)
}

fn close_error(app: &App, comment: &dyn Error) {
    log_app_error(app, comment);
    let _ = app.status("Окно не закрыто: не удалось сохранить сессию.");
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
