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
#[cfg(target_os = "macos")]
mod bergamot;
mod blocker;
mod bookmarks_html;
mod browser_profile;
#[allow(unsafe_code)]
mod compare_view;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod default_browser;
mod downloads;
#[cfg(all(target_os = "macos", feature = "macos-bitwarden"))]
#[allow(unsafe_code)]
mod extensions;
#[cfg(target_os = "macos")]
mod external_links;
mod llm;
#[cfg(any(target_os = "windows", target_os = "linux", test))]
mod local_panel;
mod memory_benchmark;
#[cfg(target_os = "macos")]
mod memory_saver;
#[allow(unsafe_code)]
mod native_ui;
mod navigation_smoke;
mod paths;
#[cfg(target_os = "macos")]
mod release_state_smoke;
mod site_permissions;
mod smoke;
mod split_view;
mod sponsor;
mod storage;
mod tabs;
mod translation;
mod updates;
mod view;
mod wallpaper;

use app::{App, Launch, ProfileRuntime};
use browser_profile::{Catalog, ProfileId, ProfileRequest};
use native_ui::Action;
use rustle_core::{Surface, TabPlacement};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    error::Error,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use tabs::ViewKey;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{
        ControlFlow, EventLoopBuilder, EventLoopClosed, EventLoopProxy, EventLoopWindowTarget,
    },
    window::{WindowBuilder, WindowId},
};

type AppResult<T> = Result<T, Box<dyn Error>>;
enum Message {
    #[cfg(target_os = "macos")]
    CacheSize(u64, u64, Option<u64>, bool),
    Translate(String),
    TranslationCapture(u64, String),
    TranslationReply(u64, Result<Vec<String>, String>),
    TranslationApplied(u64, usize),
    #[cfg(target_os = "macos")]
    TranslationProgress(u64, bergamot::Progress),
    #[cfg(target_os = "macos")]
    PageSize(ViewKey, String, String, bool),
    #[cfg(target_os = "macos")]
    ShotDone(bool),
    Shell(String),
    Appearance(tabs::ViewKey),
    Suggest(ViewKey, String),
    Suggestions(ViewKey, u64, Vec<String>),
    #[cfg(target_os = "macos")]
    OpenTelegram(ViewKey, String),
    SearchChoice(ViewKey, rustle_core::SearchEngine),
    Wallpaper(Option<Vec<u8>>),
    AiShell(String),
    LibraryIo(u64, app::library::IoResult),
    AiCaptured(u64, String),
    AiValidate(u64, String),
    CompareReply(app::ai_compare::Reply, Option<String>),
    AgentReply(u64, app::reviewed::Phase, Result<serde_json::Value, String>),
    AiWorker(u64, ai_session::WorkerEvent),
    BlockerWorker(adblock_engine::WorkerEvent),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    BlockerNative(u64, Result<(), String>),
    #[cfg(target_os = "macos")]
    BlockerCandidates(blocker::EstimateToken, String),
    #[cfg(target_os = "macos")]
    BlockerEstimate(blocker::EstimateToken, Vec<(String, String)>),
    #[cfg(target_os = "macos")]
    RecentPage(String),
    Native(Action),
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    PanelChoice(String),
    PaletteOpened(u64, bool),
    #[cfg(target_os = "windows")]
    NativeFrom(ViewKey, Action),
    #[cfg(target_os = "windows")]
    ContentFocused(ViewKey),
    Popup(ViewKey, String),
    Page(ViewKey, bool, String),
    #[cfg(target_os = "macos")]
    StartPainted(ViewKey),
    #[cfg(target_os = "macos")]
    CloseFrame(ViewKey, Instant),
    #[cfg(target_os = "macos")]
    ClosePainted(Instant),
    #[cfg(target_os = "macos")]
    PipSample(ViewKey, u64, Instant, &'static str),
    StartChecked(Instant, bool),
    Title(ViewKey),
    DownloadChanged,
    FlushTabs,
    #[cfg(target_os = "macos")]
    CaptureStopped(u64),
    FindResult(ViewKey, u64, String),
    Metadata(ViewKey, u64, String),
    Tick,
    #[cfg(target_os = "linux")]
    GtkAllocated,
    Probe(usize, String),
    Observed {
        round: u8,
        surface: Surface,
        ok: bool,
    },
}
pub(crate) enum Routed {
    Window(u64, Message),
    Profile(ProfileId, Message),
    Quit,
}

#[derive(Clone)]
pub(crate) struct WindowProxy {
    instance: Option<u64>,
    profile: ProfileId,
    raw: EventLoopProxy<Routed>,
}

impl WindowProxy {
    fn profile(raw: EventLoopProxy<Routed>) -> Self {
        Self {
            instance: None,
            profile: ProfileId::Default,
            raw,
        }
    }

    fn for_profile(&self, profile: ProfileId) -> Self {
        Self {
            instance: None,
            profile,
            raw: self.raw.clone(),
        }
    }

    pub(crate) fn profile_id(&self) -> ProfileId {
        self.profile
    }

    pub(crate) fn for_window(&self, instance: u64) -> Self {
        Self {
            instance: Some(instance),
            profile: self.profile,
            raw: self.raw.clone(),
        }
    }

    pub(crate) fn instance(&self) -> u64 {
        self.instance.expect("window-local origin required")
    }

    pub(crate) fn quit(&self) {
        let _ = self.raw.send_event(Routed::Quit);
    }

    pub(crate) fn send_event(&self, message: Message) -> Result<(), EventLoopClosed<Routed>> {
        self.raw.send_event(match self.instance {
            Some(id) => Routed::Window(id, message),
            None => Routed::Profile(self.profile, message),
        })
    }
}

fn run() -> AppResult<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    #[cfg(all(target_os = "macos", debug_assertions, feature = "webkit-lab"))]
    if matches!(args.as_slice(),[a] if a=="--extension-manager" || a=="--extension-manager-smoke") {
        extensions::run(true, args[0] == "--extension-manager-smoke");
        return Ok(());
    }
    #[cfg(all(target_os = "linux", debug_assertions, not(test)))]
    if matches!(args.as_slice(), [arg] if arg == "--gtk-split-fixture") {
        if !std::env::var("RUSTLE_STATE_KEY").is_ok_and(|key| key.starts_with("qa-gtk-")) {
            return Err("GTK fixture requires a dedicated qa-gtk- profile".into());
        }
        backend::split_fixture();
        return Ok(());
    }
    if matches!(args.as_slice(),[a] if a=="--version"||a=="-V") {
        println!("Rustle {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if args.first().is_some_and(|a| a == "--release-state-smoke") {
        let [_, path, phase] = args.as_slice() else {
            return Err(
                "Use rustle --release-state-smoke ABSOLUTE-QA-UPGRADE-DIR seed|verify".into(),
            );
        };
        return release_state_smoke::run(
            std::path::Path::new(path),
            phase.to_str().ok_or("Expected seed or verify.")?,
        );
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
            if !cfg!(any(target_os="macos", target_os="linux")){return Err("Native adblock smoke requires WKWebView or WebKitGTK".into());}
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
    let allow_windows = args.is_empty();
    let mut builder = EventLoopBuilder::<Routed>::with_user_event();
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        gtk::init().map_err(|_| "GTK 3 не смог подключиться к графической сессии.")?;
        // Debug profiles must never activate an installed browser on the same bus.
        if allow_windows && !cfg!(debug_assertions) {
            builder.with_app_id("io.github.bigmac0056.Rustle");
        }
    }
    native_ui::configure_event_loop(&mut builder);
    let event_loop = builder.build();
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::{ApplicationExt, GtkApplicationExt, GtkWindowExt};
        use tao::platform::unix::EventLoopWindowTargetExtUnix;
        let app = event_loop.gtk_app();
        // Tao otherwise notices the remote registration only in run(), after
        // startup opened the profile and made local windows. Forward the
        // ordinary activation before any storage I/O. Explicit fixtures never
        // claim the installed app ID and can't activate a real window.
        if app.is_remote() {
            app.activate();
            return Ok(());
        }
        if allow_windows && !cfg!(debug_assertions) {
            app.connect_activate(|application| {
                if let Some(window) = application.active_window() {
                    window.present();
                }
            });
        }
    }
    let proxy = WindowProxy::profile(event_loop.create_proxy());
    let menu = native_ui::ProcessMenu::install(proxy.clone())?;
    let default_dir = if allow_windows {
        Some(paths::state_dir()?)
    } else {
        None
    };
    let (ids, next_session) = if let Some(dir) = &default_dir {
        profile_session_ids(dir)?
    } else {
        (vec![storage::FIRST_SESSION_WINDOW], 2)
    };
    let catalog = if backend::supports_named_profiles() {
        default_dir.as_ref().and_then(|dir| match Catalog::load(dir.clone()) {
            Ok(catalog) => Some(Rc::new(RefCell::new(catalog))),
            Err(_) => {
                eprintln!("Rustle: каталог браузерных профилей недоступен; открыт стандартный профиль.");
                None
            }
        })
    } else {
        None
    };
    let size = if memory_test {
        LogicalSize::new(memory_benchmark::WIDTH, memory_benchmark::HEIGHT)
    } else {
        LogicalSize::new(920., 580.)
    };
    let mut host = ProfileHost::new(
        proxy.clone(),
        default_dir.clone(),
        next_session,
        catalog,
        size,
        placement,
    );
    for (i, session_id) in ids.into_iter().enumerate() {
        let id = host.allocate_instance()?;
        let window =
            browser_window(size, i == 0 && (!testing || memory_test)).build(&event_loop)?;
        #[cfg(target_os = "macos")]
        if !testing {
            cascade_window(&window, i);
        }
        let mut app = App::new(
            window,
            proxy.for_window(id),
            Launch {
                ephemeral: ephemeral || ai_mock.is_some() || memory_test,
                profile: host.profiles[&ProfileId::Default].runtime.clone(),
                browser_profile: ProfileId::Default,
                profile_dir: default_dir.clone(),
                catalog: host.catalog.clone(),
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
        host.windows.insert(id, app);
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
                for app in host.windows.values_mut() {
                    if let Err(e) = app.tick() {
                        if testing {
                            return Err(e);
                        }
                        log_app_error(app, e.as_ref());
                    }
                }
                if let Some(app) = host.windows.get_mut(&primary) {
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
                #[cfg(target_os = "macos")]
                Event::Opened { urls } if allow_windows => {
                    if host.open_external_urls(target, urls).is_err() {
                        // External URLs can contain sensitive paths and queries.
                        // Do not print the payload or its engine error.
                        eprintln!("Rustle: не удалось открыть внешнюю ссылку.");
                    }
                }
                Event::WindowEvent {
                    window_id, event, ..
                } => {
                    let Some(id) = window_instance(&host.windows, window_id) else {
                        return Ok(());
                    };
                    if matches!(event, WindowEvent::Focused(true)) {
                        host.focus_changed(id);
                    }
                    let last = host.windows.len() == 1;
                    let app = host.windows.get_mut(&id).expect("live matching window");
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
                                    host.windows.remove(&id);
                                    if last {
                                        *flow = ControlFlow::Exit;
                                    }
                                }
                                Err(e) if testing => return Err(e),
                                Err(e) => close_error(app, e.as_ref()),
                            }
                        }
                        #[cfg(target_os = "macos")]
                        WindowEvent::ThemeChanged(_) => app.system_theme_changed(),
                        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                            if let Err(e) = app.window_resized() {
                                if testing {
                                    return Err(e);
                                }
                                log_app_error(app, e.as_ref());
                            }
                        }
                        #[cfg(target_os = "macos")]
                        WindowEvent::Focused(true) => {
                            native_ui::refresh_fullscreen(&app.window);
                            app.refresh_history_menu()
                        }
                        WindowEvent::Focused(false) => app.palette_window_lost_focus(),
                        _ => {}
                    }
                }
                Event::UserEvent(Routed::Window(id, m)) => {
                    let last = host.windows.len() == 1;
                    let Some(app) = host.windows.get_mut(&id) else {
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
                                host.windows.remove(&id);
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
                    let profile_request = app.profile_request.take();
                    let origin_profile = app.browser_profile;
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
                    // Other windows in this profile apply a committed shared edit
                    // before a subsequent command; local geometry is unchanged.
                    for app in host
                        .windows
                        .values_mut()
                        .filter(|a| a.browser_profile == origin_profile)
                    {
                        if let Err(e) = app.sync_profile() {
                            if testing {
                                return Err(e);
                            }
                            log_app_error(app, e.as_ref());
                        }
                    }
                    if new_window
                        && allow_windows
                        && let Err(e) = host.new_window(target, origin_profile)
                    {
                        log_app_error(&host.windows[&id], e.as_ref());
                        let message = if host.windows.len() >= storage::MAX_SESSION_WINDOWS {
                            "Достигнут предел открытых окон."
                        } else {
                            "Не удалось открыть новое окно профиля."
                        };
                        let _ = host.windows[&id].status(message);
                    }
                    if let Some(request) = profile_request
                        && allow_windows
                    {
                        host.profile_request(target, id, request);
                    }
                }
                Event::UserEvent(Routed::Profile(owner, message)) => {
                    if let Some(profile) = host.profiles.get(&owner)
                        && profile
                            .runtime
                            .blocker_message(&message, &proxy.for_profile(owner))
                    {
                        for app in host
                            .windows
                            .values_mut()
                            .filter(|a| a.browser_profile == owner)
                        {
                            if let Err(e) = app.blocker_updated() {
                                if testing {
                                    return Err(e);
                                }
                                log_app_error(app, e.as_ref());
                            }
                        }
                    }
                }
                Event::UserEvent(Routed::Quit) => {
                    let mut saved = true;
                    for app in host.windows.values_mut() {
                        if let Err(e) = app.save() {
                            saved = false;
                            close_error(app, e.as_ref());
                        }
                    }
                    if !saved {
                        updates::cancel();
                    }
                    if saved {
                        *flow = ControlFlow::Exit;
                    }
                }
                Event::LoopDestroyed => {
                    for app in host.windows.values_mut() {
                        if let Err(e) = app.save() {
                            updates::cancel();
                            log_app_error(app, e.as_ref());
                        }
                    }
                    updates::finish()?;
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            if let Some(app) = host.windows.values().next() {
                log_app_error(app, e.as_ref());
            } else {
                log_process_error(e.as_ref());
            }
            *flow = ControlFlow::ExitWithCode(1);
        }
    });
}

struct HostedProfile {
    runtime: Rc<ProfileRuntime>,
    directory: Option<PathBuf>,
    next_session: i64,
}

struct ProfileHost {
    proxy: WindowProxy,
    catalog: Option<Rc<RefCell<Catalog>>>,
    profiles: BTreeMap<ProfileId, HostedProfile>,
    windows: BTreeMap<u64, App>,
    next_instance: u64,
    focused_instance: Option<u64>,
    size: LogicalSize<f64>,
    placement: TabPlacement,
}

fn profile_session_ids(dir: &std::path::Path) -> AppResult<(Vec<i64>, i64)> {
    let store = storage::BrowserStore::open(dir)?;
    let windows = store.restore_windows()?;
    let next = store
        .next_window_id()?
        .max(windows.last().copied().unwrap_or(0).saturating_add(1));
    Ok((windows, next))
}

impl ProfileHost {
    fn new(
        proxy: WindowProxy,
        dir: Option<PathBuf>,
        next_session: i64,
        catalog: Option<Rc<RefCell<Catalog>>>,
        size: LogicalSize<f64>,
        placement: TabPlacement,
    ) -> Self {
        Self {
            proxy,
            catalog,
            size,
            placement,
            next_instance: 1,
            focused_instance: None,
            windows: BTreeMap::new(),
            profiles: BTreeMap::from([(
                ProfileId::Default,
                HostedProfile {
                    runtime: Rc::new(ProfileRuntime::new(ProfileId::Default)),
                    directory: dir,
                    next_session,
                },
            )]),
        }
    }

    fn focus_changed(&mut self, instance: u64) {
        let Some(browser) = self.windows.get(&instance).map(|a| a.browser_profile) else {
            return;
        };
        let previous = self.focused_instance.replace(instance);
        if let Some(app) = previous.and_then(|owner| self.windows.get_mut(&owner))
            && app.browser_profile != browser
            && let Err(error) = app.profile_focus_left()
        {
            log_app_error(app, error.as_ref());
        }
    }

    fn allocate_instance(&mut self) -> AppResult<u64> {
        let next = self.next_instance;
        self.next_instance = next.checked_add(1).ok_or("Too many native windows")?;
        Ok(next)
    }

    fn launch(
        &mut self,
        target: &EventLoopWindowTarget<Routed>,
        id: ProfileId,
        session_id: i64,
        fresh: bool,
        focus: bool,
    ) -> AppResult<(u64, App)> {
        let instance = self.allocate_instance()?;
        let context = self.profiles.get(&id).ok_or("Профиль не найден.")?;
        let scope = self.proxy.for_profile(id);
        let window = browser_window(self.size, focus).build(target)?;
        #[cfg(target_os = "macos")]
        cascade_window(&window, instance.saturating_sub(1) as usize);
        let mut app = App::new(
            window,
            scope.for_window(instance),
            Launch {
                ephemeral: false,
                profile: context.runtime.clone(),
                profile_proxy: scope,
                browser_profile: id,
                profile_dir: context.directory.clone(),
                catalog: self.catalog.clone(),
                session_id,
                fresh,
                placement: self.placement,
                replay: None,
                ad_fixture: None,
                ai_mock: None,
                library_fixture: None,
                avoid_focus: false,
                release_state: None,
                memory: None,
            },
        )?;
        if fresh {
            app.save()?;
        }
        Ok((instance, app))
    }

    fn new_window(
        &mut self,
        target: &EventLoopWindowTarget<Routed>,
        owner: ProfileId,
    ) -> AppResult<u64> {
        if self.windows.len() >= storage::MAX_SESSION_WINDOWS {
            return Err("Достигнут предел открытых окон.".into());
        }
        let profile = self.profiles.get_mut(&owner).ok_or("Профиль не найден.")?;
        let session_id = profile.next_session;
        profile.next_session = session_id.checked_add(1).ok_or("Too many saved windows")?;
        let (instance, app) = self.launch(target, owner, session_id, true, true)?;
        self.windows.insert(instance, app);
        Ok(instance)
    }

    #[cfg(target_os = "macos")]
    fn open_external_urls(
        &mut self,
        target: &EventLoopWindowTarget<Routed>,
        urls: Vec<url::Url>,
    ) -> AppResult<()> {
        let links = external_links::accepted(urls);
        if links.is_empty() {
            return Ok(());
        }
        let destination = match external_links::destination(
            self.focused_instance,
            self.windows
                .iter()
                .map(|(&id, app)| (id, app.browser_profile, app.in_private())),
        ) {
            Some(id) => id,
            None => self.new_window(target, ProfileId::Default)?,
        };
        let app = self
            .windows
            .get_mut(&destination)
            .ok_or("External link window no longer exists.")?;
        let mut opened = false;
        let mut failed = false;
        for link in links {
            match app.open_external_link(link) {
                Ok(true) => opened = true,
                Ok(false) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        if opened {
            app.window.set_minimized(false);
            app.window.set_focus();
        }
        if failed {
            let _ = app.status("Не удалось открыть внешнюю ссылку.");
            return Err("External link failed.".into());
        }
        Ok(())
    }

    fn open_profile(
        &mut self,
        target: &EventLoopWindowTarget<Routed>,
        id: ProfileId,
    ) -> AppResult<u64> {
        // Native focus uses an already-owned instance, not a caller-supplied HWND.
        let existing = self
            .windows
            .iter()
            .filter(|(_, a)| a.browser_profile == id)
            .min_by_key(|(i, a)| (a.in_private(), **i))
            .map(|(&i, _)| i);
        if let Some(existing) = existing {
            return Ok(existing);
        }
        let dir = self
            .catalog
            .as_ref()
            .ok_or("Профили недоступны.")?
            .borrow()
            .directory(id)?;
        let (sessions, next) = profile_session_ids(&dir)?;
        if self.windows.len() + sessions.len() > storage::MAX_SESSION_WINDOWS {
            return Err("Не хватает места для восстановления окон профиля.".into());
        }
        let profile = self.profiles.entry(id).or_insert_with(|| HostedProfile {
            runtime: Rc::new(ProfileRuntime::new(id)),
            directory: Some(dir),
            next_session: next,
        });
        profile.next_session = profile.next_session.max(next);
        // Stage every restored window before registering/focusing any. A failed
        // named datastore check cannot attach a default view or replace an old App.
        let mut staged = Vec::new();
        for session in sessions {
            staged.push(self.launch(target, id, session, false, false)?);
        }
        let first = staged.first().map(|(i, _)| *i).ok_or("Нет окон профиля.")?;
        self.windows.extend(staged);
        Ok(first)
    }

    fn profile_request(
        &mut self,
        target: &EventLoopWindowTarget<Routed>,
        source: u64,
        request: ProfileRequest,
    ) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let Some(origin) = self.windows.get(&source).filter(|a| !a.in_private()) else {
            return;
        };
        let current = origin.browser_profile;
        if !backend::supports_named_profiles() {
            let _ = origin.status("Именованные профили недоступны на этом движке.");
            return;
        }
        if let ProfileRequest::Create(name) = &request {
            if self.windows.len() >= storage::MAX_SESSION_WINDOWS {
                let _ = origin.status("Закройте одно окно, чтобы открыть новый профиль.");
                return;
            }
            if let Some(reason) = catalog.borrow().creation_denial(name) {
                let _ = origin.status(reason);
                return;
            }
        }
        let mut created = false;
        let resolve = (|| -> AppResult<ProfileId> {
            match request {
                ProfileRequest::Open(id) => Ok(id),
                ProfileRequest::Create(name) => {
                    let id = catalog.borrow_mut().create(&name)?;
                    created = true;
                    Ok(id)
                }
            }
        })();
        match resolve.and_then(|id| {
            if id == current {
                Ok(source)
            } else {
                self.open_profile(target, id)
            }
        }) {
            Ok(destination) if destination != source => {
                if let Some(app) = self.windows.get_mut(&source)
                    && let Err(e) = app.profile_focus_left()
                {
                    log_app_error(app, e.as_ref());
                }
                let window = &self.windows[&destination].window;
                window.set_minimized(false);
                window.set_focus();
            }
            Ok(_) => {}
            Err(err) => {
                log_app_error(&self.windows[&source], err.as_ref());
                let message = if created {
                    "Профиль создан, но открыть его окно не удалось."
                } else {
                    "Не удалось открыть или создать профиль. Проверьте имя и число открытых окон."
                };
                let _ = self.windows[&source].status(message);
            }
        }
        if created {
            for app in self.windows.values() {
                if let Err(e) = app.refresh_profile_catalog() {
                    log_app_error(app, e.as_ref());
                }
            }
        }
    }
}

// Restored windows otherwise overlap exactly and hide other spaces.
#[cfg(target_os = "macos")]
fn cascade_window(window: &tao::window::Window, index: usize) {
    if index == 0 {
        return;
    }
    let (Ok(origin), Some(monitor)) = (window.outer_position(), window.current_monitor()) else {
        return;
    };
    let offset = ((index % 7) as f64 * 26.0 * window.scale_factor()) as i32;
    let pos = monitor.position();
    let size = monitor.size();
    let frame = window.outer_size();
    let x = origin.x + offset;
    let y = origin.y + offset;
    if x + frame.width as i32 <= pos.x + size.width as i32
        && y + frame.height as i32 <= pos.y + size.height as i32
    {
        window.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
    }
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
        log_process_error(error);
    }
}

fn log_process_error(error: &dyn Error) {
    // Engine errors can contain navigation URLs and system paths. Do not
    // print them for ordinary Linux browsing, even in a debug executable.
    if cfg!(target_os = "linux") && std::env::args_os().len() == 1 {
        eprintln!("Rustle: не удалось выполнить операцию браузера.");
    } else {
        eprintln!("Rustle: {error}");
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    if let [_, flag, dir, pair] = std::env::args_os().collect::<Vec<_>>().as_slice()
        && flag == "--bergamot-worker"
    {
        if let Err(_error) =
            bergamot::worker(std::path::Path::new(dir), pair.to_str().unwrap_or(""))
        {
            #[cfg(debug_assertions)]
            eprintln!("worker: {_error}");
            std::process::exit(1)
        }
        return;
    }
    if let Err(e) = run() {
        log_process_error(e.as_ref());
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
