//! Application accelerators and a read-only native downloads menu. All view and
//! menu operations run on the UI thread; page JavaScript is not a shortcut source.
use crate::{Message, WindowProxy, downloads::DownloadSummary};
use muda::{
    ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    accelerator::{Accelerator, CMD_OR_CTRL, Code, Modifiers},
};
use std::{error::Error, sync::Arc};
use tao::{event_loop::EventLoopBuilder, window::Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    History,
    Bookmarks,
    AddBookmark,
    Profiles,
    FocusAddress,
    #[cfg(target_os = "windows")]
    SplitFocusPeer,
    #[cfg(target_os = "windows")]
    SplitFocusDivider,
    TabPalette,
    Find,
    Reload,
    Back,
    Forward,
    #[cfg(debug_assertions)]
    DevTools,
    Downloads,
    Appearance,
    NewTab,
    NewWindow,
    NewPrivateTab,
    CloseTab,
    ReopenTab,
    #[cfg(target_os = "linux")]
    NextTab,
    #[cfg(target_os = "linux")]
    PreviousTab,
    #[cfg(target_os = "linux")]
    Quit,
}

#[cfg(target_os = "windows")]
thread_local! {
    static ACCEL: std::cell::RefCell<Vec<(isize, isize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(target_os = "macos")]
thread_local! {
    static NS_WINDOWS: std::cell::RefCell<Vec<(usize, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn configure_event_loop<T: 'static>(_builder: &mut EventLoopBuilder<T>) {
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsChild, MSG, TranslateAcceleratorW};
        _builder.with_msg_hook(|raw| {
            if raw.is_null() {
                return false;
            }
            // SAFETY: Tao supplies this live MSG on the UI thread. Resolve
            // exactly one owning window, then release the registry borrow
            // before TranslateAccelerator synchronously emits the menu item.
            let msg = unsafe { &*raw.cast::<MSG>() };
            let owner = ACCEL.with(|entries| {
                entries.borrow().iter().copied().find(|&(id, _)| {
                    let parent = id as *mut _;
                    msg.hwnd == parent || unsafe { IsChild(parent, msg.hwnd) != 0 }
                })
            });
            owner.is_some_and(|(id, table)| unsafe {
                TranslateAcceleratorW(id as *mut _, table as *mut _, msg) != 0
            })
        });
    }
}

pub fn palette_window_active(window: &Window) -> bool {
    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        // Tao's is_focused requires the parent HWND to have keyboard focus.
        // A WebView2 child can own that focus while our top-level window still
        // owns the foreground. Do not redirect input to any other window.
        // SAFETY: this only compares a live HWND to a synchronous OS result.
        unsafe { GetForegroundWindow() == window.hwnd() as *mut _ }
    }
    #[cfg(not(target_os = "windows"))]
    {
        window.is_focused()
    }
}

#[cfg(target_os = "macos")]
thread_local! {
    static RECENT: std::cell::RefCell<Option<RecentMenu>> = const {std::cell::RefCell::new(None)};
    static FULLSCREEN_ITEM: std::cell::RefCell<Option<PredefinedMenuItem>> = const { std::cell::RefCell::new(None) };
}
#[cfg(target_os = "macos")]
pub fn refresh_fullscreen(window: &Window) {
    if window.is_focused() {
        FULLSCREEN_ITEM.with(|slot| {
            if let Some(item) = slot.borrow().as_ref() {
                item.set_text(if window.fullscreen().is_some() {
                    "Выйти из полноэкранного режима"
                } else {
                    "Во весь экран"
                });
            }
        });
    }
}
#[cfg(target_os = "macos")]
struct RecentMenu {
    section: Submenu,
    owner: Option<u64>,
    rows: Vec<(String, String)>,
}
#[cfg(target_os = "macos")]
pub fn recent_pages(owner: u64, visits: Vec<crate::storage::HistoryVisit>) {
    if mac_menu_owner() != Some(owner) {
        return;
    }
    RECENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(menu) = slot.as_mut() else { return };
        while !menu.rows.is_empty() {
            menu.section.remove_at(0);
            menu.rows.pop();
        }
        menu.owner = Some(owner);
        for visit in visits {
            if menu.rows.iter().any(|(_, url)| *url == visit.url) {
                continue;
            }
            let caption = label(&visit.title);
            let host = url::Url::parse(&visit.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            let text = if caption.trim().is_empty() || caption.starts_with("http") {
                host
            } else {
                format!(
                    "{}  ·  {host}",
                    caption.chars().take(44).collect::<String>()
                )
            };
            let item = MenuItem::new(text, true, None);
            if menu.section.insert(&item, menu.rows.len()).is_ok() {
                menu.rows.push((item.id().0.clone(), visit.url));
            }
            if menu.rows.len() == 8 {
                break;
            }
        }
    });
}

pub struct ProcessMenu {
    #[cfg(target_os = "macos")]
    _translation: translation_menu::Observer,
    #[cfg(target_os = "macos")]
    _menu: Menu,
}

pub struct NativeUi {
    #[cfg(target_os = "macos")]
    window: usize,
    #[cfg(target_os = "windows")]
    hwnd: isize,
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    _menu: Menu,
    #[cfg(target_os = "linux")]
    gtk_window: gtk::ApplicationWindow,
    #[cfg(target_os = "linux")]
    tab_handler: Option<gtk::glib::SignalHandlerId>,
}

fn binding(action: Action) -> (&'static str, &'static str, Modifiers, Code) {
    match action {
        #[cfg(target_os = "linux")]
        Action::History => ("history", "Открыть всю историю", CMD_OR_CTRL, Code::KeyH),
        #[cfg(not(target_os = "linux"))]
        Action::History => ("history", "Открыть всю историю", CMD_OR_CTRL, Code::KeyY),
        #[cfg(target_os = "linux")]
        Action::NextTab => (
            "nextTab",
            "Следующая вкладка (Ctrl+Tab)",
            CMD_OR_CTRL,
            Code::Tab,
        ),
        #[cfg(target_os = "linux")]
        Action::PreviousTab => (
            "previousTab",
            "Предыдущая вкладка (Ctrl+Shift+Tab)",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::Tab,
        ),
        #[cfg(target_os = "linux")]
        Action::Quit => ("quit", "Завершить Rustle", CMD_OR_CTRL, Code::KeyQ),
        Action::AddBookmark => (
            "addBookmark",
            "Добавить страницу в закладки",
            CMD_OR_CTRL,
            Code::KeyD,
        ),
        Action::Bookmarks => (
            "bookmarks",
            "Показать закладки",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::KeyB,
        ),
        Action::Profiles => (
            "profiles",
            "Управление профилями…",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::KeyM,
        ),
        Action::NewPrivateTab => (
            "newPrivateTab",
            "Новая приватная вкладка",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::KeyN,
        ),
        Action::NewTab => ("newTab", "Новая вкладка", CMD_OR_CTRL, Code::KeyT),
        Action::NewWindow => ("newWindow", "Новое окно", CMD_OR_CTRL, Code::KeyN),
        Action::CloseTab => ("closeTab", "Закрыть вкладку", CMD_OR_CTRL, Code::KeyW),
        Action::ReopenTab => (
            "reopenTab",
            "Вернуть закрытую вкладку",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::KeyT,
        ),
        Action::FocusAddress => ("address", "Адресная строка", CMD_OR_CTRL, Code::KeyL),
        #[cfg(target_os = "windows")]
        Action::SplitFocusPeer => (
            "splitFocusPeer",
            "Сменить область Split / адресная строка",
            Modifiers::empty(),
            Code::F6,
        ),
        #[cfg(target_os = "windows")]
        Action::SplitFocusDivider => (
            "splitFocusDivider",
            "Фокус на разделителе Split",
            Modifiers::SHIFT,
            Code::F6,
        ),
        Action::TabPalette => (
            "tabPalette",
            "Поиск открытых вкладок…",
            CMD_OR_CTRL,
            Code::KeyK,
        ),
        Action::Find => ("find", "Найти на странице…", CMD_OR_CTRL, Code::KeyF),
        Action::Appearance => (
            "appearance",
            "Настройки и оформление…",
            CMD_OR_CTRL,
            Code::Comma,
        ),
        Action::Reload => ("reload", "Обновить страницу", CMD_OR_CTRL, Code::KeyR),
        #[cfg(target_os = "macos")]
        Action::Back => ("back", "Назад", CMD_OR_CTRL, Code::BracketLeft),
        #[cfg(not(target_os = "macos"))]
        Action::Back => ("back", "Назад", Modifiers::ALT, Code::ArrowLeft),
        #[cfg(target_os = "macos")]
        Action::Forward => ("forward", "Вперёд", CMD_OR_CTRL, Code::BracketRight),
        #[cfg(not(target_os = "macos"))]
        Action::Forward => ("forward", "Вперёд", Modifiers::ALT, Code::ArrowRight),
        #[cfg(all(debug_assertions, target_os = "macos"))]
        Action::DevTools => (
            "devtools",
            "Инструменты разработчика",
            CMD_OR_CTRL | Modifiers::ALT,
            Code::KeyI,
        ),
        #[cfg(all(debug_assertions, not(target_os = "macos")))]
        Action::DevTools => (
            "devtools",
            "Инструменты разработчика",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::KeyI,
        ),
        #[cfg(target_os = "macos")]
        Action::Downloads => (
            "downloads",
            "Загрузки",
            CMD_OR_CTRL | Modifiers::SHIFT,
            Code::KeyJ,
        ),
        #[cfg(not(target_os = "macos"))]
        Action::Downloads => ("downloads", "Загрузки", CMD_OR_CTRL, Code::KeyJ),
    }
}

const ACTIONS: &[Action] = &[
    Action::History,
    Action::AddBookmark,
    Action::Bookmarks,
    Action::Profiles,
    Action::NewWindow,
    Action::NewTab,
    Action::NewPrivateTab,
    Action::CloseTab,
    Action::ReopenTab,
    Action::FocusAddress,
    #[cfg(target_os = "linux")]
    Action::NextTab,
    #[cfg(target_os = "linux")]
    Action::PreviousTab,
    #[cfg(target_os = "linux")]
    Action::Quit,
    #[cfg(target_os = "windows")]
    Action::SplitFocusPeer,
    #[cfg(target_os = "windows")]
    Action::SplitFocusDivider,
    Action::TabPalette,
    Action::Back,
    Action::Forward,
    Action::Reload,
    Action::Find,
    Action::Downloads,
    Action::Appearance,
    #[cfg(debug_assertions)]
    Action::DevTools,
];

fn browser_menu(owner: Option<u64>) -> crate::AppResult<Menu> {
    let menu = Menu::new();
    #[cfg(target_os = "macos")]
    {
        let app = Submenu::new("Rustle", true);
        app.append(&MenuItem::with_id(
            "rustleQuit",
            "Завершить Rustle",
            true,
            Some(Accelerator::new(CMD_OR_CTRL, Code::KeyQ)),
        ))?;
        menu.append(&app)?;
    }
    let file = Submenu::new("Файл", true);
    let edit = Submenu::new("Правка", true);
    edit.append_items(&[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::redo(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        &PredefinedMenuItem::select_all(None),
    ])?;
    let view = Submenu::new("Вид", true);
    let history = Submenu::new("История", true);
    let bookmarks = Submenu::new("Закладки", true);
    let profiles = Submenu::new("Профили", true);
    let tabs = Submenu::new("Вкладка", true);
    for &action in ACTIONS {
        let section = match action {
            Action::NewWindow
            | Action::NewTab
            | Action::NewPrivateTab
            | Action::CloseTab
            | Action::Downloads => &file,
            Action::History | Action::ReopenTab | Action::Back | Action::Forward => &history,
            Action::Bookmarks | Action::AddBookmark => &bookmarks,
            Action::Profiles => &profiles,
            Action::TabPalette | Action::FocusAddress => &tabs,
            Action::Find => &edit,
            #[cfg(target_os = "linux")]
            Action::NextTab | Action::PreviousTab => &tabs,
            #[cfg(target_os = "linux")]
            Action::Quit => &file,
            _ => &view,
        };
        let (id, title, mods, key) = binding(action);
        let id = owner.map_or_else(|| id.to_owned(), |instance| format!("{instance}:{id}"));
        // GTK reserves Tab for native focus traversal, so those two exact chords
        // are handled on our own Window below instead of registering invalid accelerators.
        #[cfg(target_os = "linux")]
        let accelerator = (key != Code::Tab).then(|| Accelerator::new(mods, key));
        #[cfg(not(target_os = "linux"))]
        let accelerator = Some(Accelerator::new(mods, key));
        let enabled = !cfg!(target_os = "linux")
            || !matches!(action, Action::NewPrivateTab | Action::Profiles);
        section.append(&MenuItem::with_id(id, title, enabled, accelerator))?;
    }
    let translate = Submenu::new("Перевод", true);
    let languages = Submenu::new("Язык перевода", true);
    let add = |menu: &Submenu, op: &str, title: &str, key: Option<Code>| {
        let prefix = owner.map_or(String::new(), |id| format!("{id}:"));
        menu.append(&MenuItem::with_id(
            format!("{prefix}translate/{op}"),
            title,
            true,
            key.map(|k| Accelerator::new(CMD_OR_CTRL | Modifiers::SHIFT, k)),
        ))
    };
    add(&translate, "page", "Перевести страницу", Some(Code::KeyL))?;
    add(
        &translate,
        "selection",
        "Перевести выделение",
        Some(Code::KeyU),
    )?;
    add(&translate, "restore", "Оригинал / остановить перевод", None)?;
    translate.append(&PredefinedMenuItem::separator())?;
    for (code, label) in crate::translation::LANGUAGES {
        add(&languages, code, label, None)?;
    }
    translate.append(&languages)?;
    #[cfg(target_os = "macos")]
    {
        add(&translate, "bergamot", "Движок · Bergamot на Mac", None)?;
        add(&translate, "aiProvider", "Движок · ИИ-профиль", None)?;
    }
    add(&translate, "always", "Автоперевод английского…", None)?;
    add(&translate, "never", "Исключение для этого сайта…", None)?;
    view.append(&translate)?;
    menu.append_items(&[&file, &edit, &view, &history, &bookmarks, &profiles, &tabs])?;
    #[cfg(target_os = "macos")]
    {
        history.insert(&PredefinedMenuItem::separator(), 0)?;
        RECENT.with(|slot| {
            *slot.borrow_mut() = Some(RecentMenu {
                section: history.clone(),
                owner: None,
                rows: vec![],
            })
        });
        let item = PredefinedMenuItem::fullscreen(Some("Во весь экран"));
        view.append(&item)?;
        FULLSCREEN_ITEM.with(|slot| *slot.borrow_mut() = Some(item));
        let windows = Submenu::new("Окно", true);
        windows.append_items(&[
            &PredefinedMenuItem::minimize(Some("Свернуть")),
            &PredefinedMenuItem::maximize(Some("Изменить масштаб")),
            &PredefinedMenuItem::bring_all_to_front(Some("Все окна на передний план")),
        ])?;
        menu.append(&windows)?;
    }
    Ok(menu)
}

#[cfg(target_os = "macos")]
pub(crate) fn drag_if_pressed(window: &Window) -> bool {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    // SAFETY: AppKit main thread. Tao returns Ok even when currentEvent
    // is nil, so allow the coordinate fallback in that case.
    let event: Option<Retained<AnyObject>> = unsafe {
        let buttons: usize = msg_send![class!(NSEvent), pressedMouseButtons];
        if buttons & 1 == 0 {
            return true;
        }
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        msg_send![&*app, currentEvent]
    };
    event.is_some() && window.drag_window().is_ok()
}

#[cfg(target_os = "macos")]
fn mac_menu_owner() -> Option<u64> {
    // The process handler is always invoked on the AppKit main thread.
    // Refuse dialogs/foreign/non-key windows rather than using the last one.
    objc2_foundation::MainThreadMarker::new()?;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    // SAFETY: called on the AppKit main thread; these are documented selectors.
    let window: Option<Retained<AnyObject>> = unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        msg_send![&*app, keyWindow]
    };
    let key = (&*window? as *const AnyObject) as usize;
    NS_WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .find(|&&(handle, _)| handle == key)
            .map(|&(_, instance)| instance)
    })
}

impl ProcessMenu {
    pub fn install(proxy: WindowProxy) -> crate::AppResult<Self> {
        #[cfg(target_os = "macos")]
        let menu = {
            let menu = browser_menu(None)?;
            menu.init_for_nsapp();
            for item in menu.items() {
                if let muda::MenuItemKind::Submenu(section) = item
                    && section.text() == "Окно"
                {
                    section.set_as_windows_menu_for_nsapp();
                }
            }
            menu
        };
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            #[cfg(target_os = "macos")]
            if let Some(n) = event.id.0.strip_prefix("tabChoice-") {
                CHOICE.set(n.parse().ok());
                return;
            }
            #[cfg(target_os = "macos")]
            if event.id.0 == "rustleQuit" {
                proxy.quit();
                return;
            }
            #[cfg(target_os = "macos")]
            let owner_and_action = mac_menu_owner().map(|owner| (owner, event.id.0.as_str()));
            #[cfg(target_os = "macos")]
            if let Some((owner, id)) = owner_and_action
                && let Some(url) = RECENT.with(|slot| {
                    let slot = slot.borrow();
                    let menu = slot.as_ref().filter(|m| m.owner == Some(owner))?;
                    menu.rows
                        .iter()
                        .find(|(key, _)| key == id)
                        .map(|(_, url)| url.clone())
                })
            {
                let _ = proxy.for_window(owner).send_event(Message::RecentPage(url));
                return;
            }
            #[cfg(not(target_os = "macos"))]
            let owner_and_action = event
                .id
                .0
                .split_once(':')
                .and_then(|(owner, action)| Some((owner.parse::<u64>().ok()?, action)));
            if let Some((owner, id)) = owner_and_action
                && let Some(op) = id.strip_prefix("translate/")
            {
                let _ = proxy
                    .for_window(owner)
                    .send_event(Message::Translate(op.to_owned()));
                return;
            }
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if let Some((owner, id)) = owner_and_action
                && let Some(choice) = id.strip_prefix("panel/")
            {
                let _ = proxy
                    .for_window(owner)
                    .send_event(Message::PanelChoice(choice.to_owned()));
                return;
            }
            if let Some((owner, id)) = owner_and_action
                && let Some(action) = ACTIONS.iter().copied().find(|&a| binding(a).0 == id)
            {
                let _ = proxy.for_window(owner).send_event(Message::Native(action));
            }
        })));
        Ok(Self {
            #[cfg(target_os = "macos")]
            _translation: translation_menu::Observer::install(),
            #[cfg(target_os = "macos")]
            _menu: menu,
        })
    }
}

impl Drop for ProcessMenu {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(None);
    }
}

impl NativeUi {
    pub fn install(_window: &Window, _proxy: &WindowProxy) -> crate::AppResult<Self> {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let instance = _proxy.instance();
        #[cfg(target_os = "macos")]
        {
            use tao::platform::macos::WindowExtMacOS;
            let window = _window.ns_window() as usize;
            NS_WINDOWS.with(|windows| windows.borrow_mut().push((window, instance)));
            Ok(Self { window })
        }
        #[cfg(target_os = "windows")]
        {
            use tao::platform::windows::WindowExtWindows;
            let hwnd = _window.hwnd();
            let menu = browser_menu(Some(instance))?;
            // SAFETY: own HWND is live; NativeUi owns the registered table and
            // unregisters it before App's native window drops on the UI thread.
            unsafe { menu.init_for_hwnd(hwnd)? };
            ACCEL.with(|entries| entries.borrow_mut().push((hwnd, menu.haccel())));
            Ok(Self { hwnd, _menu: menu })
        }
        #[cfg(target_os = "linux")]
        {
            use gtk::{glib::Propagation, prelude::*};
            use tao::platform::unix::WindowExtUnix;
            let gtk_window = _window.gtk_window();
            let container = _window
                .default_vbox()
                .ok_or("GTK-контейнер окна недоступен.")?;
            let menu = browser_menu(Some(instance))?;
            menu.init_for_gtk_window(gtk_window, Some(container))?;
            let proxy = _proxy.clone();
            let tab_handler = gtk_window.connect_key_press_event(move |_, event| {
                if let Some(action) = gtk_tab_chord(event.keyval(), event.state()) {
                    let _ = proxy.send_event(Message::Native(action));
                    Propagation::Stop
                } else {
                    Propagation::Proceed
                }
            });
            Ok(Self {
                _menu: menu,
                gtk_window: gtk_window.clone(),
                tab_handler: Some(tab_handler),
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        Ok(Self {})
    }

    /// Shows a native snapshot (no document/script injection and no file actions).
    /// The caller passes verified paths or transfer states, newest first.
    pub fn show_downloads(
        &self,
        window: &Window,
        summary: DownloadSummary,
        rows: &[String],
        shell: rustle_core::Bounds,
    ) -> Result<(), Box<dyn Error>> {
        let popup = Menu::new();
        popup.append(&MenuItem::new("Загрузки", false, None))?;
        popup.append(&MenuItem::new(summary.label(), false, None))?;
        popup.append(&PredefinedMenuItem::separator())?;
        if rows.is_empty() {
            popup.append(&MenuItem::new(
                "В журнале этого окна пока нет загрузок",
                false,
                None,
            ))?;
        }
        for row in rows.iter().take(32) {
            for line in download_lines(row) {
                popup.append(&MenuItem::new(line, false, None))?;
            }
        }
        if rows.len() > 32 {
            popup.append(&MenuItem::new(
                format!("Ещё: {}", rows.len() - 32),
                false,
                None,
            ))?;
        }
        popup.append(&PredefinedMenuItem::separator())?;
        popup.append(&MenuItem::new("Закрыть", true, None))?;
        // Anchor below the toolbar in window coordinates even when the shortcut
        // is used with the pointer off-window (or on a different display).
        let anchor = tao::dpi::LogicalPosition::new(
            shell.x + (shell.width - 140.0).max(0.0),
            shell.y
                + (if shell.y > 0. {
                    0.
                } else {
                    shell.height.min(92.)
                }),
        );
        self.popup_at(window, &popup, anchor);
        Ok(())
    }

    pub(crate) fn popup_at(
        &self,
        window: &Window,
        popup: &Menu,
        anchor: tao::dpi::LogicalPosition<f64>,
    ) {
        // SAFETY: called synchronously on the event thread with a borrowed live
        // parent window. Pointer/handle is not stored by this popup.
        #[cfg(target_os = "macos")]
        unsafe {
            use tao::platform::macos::WindowExtMacOS;
            popup.show_context_menu_for_nsview(window.ns_view().cast(), Some(anchor.into()));
        }
        #[cfg(target_os = "windows")]
        unsafe {
            use tao::platform::windows::WindowExtWindows;
            popup.show_context_menu_for_hwnd(window.hwnd(), Some(anchor.into()));
        }
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            use tao::platform::unix::WindowExtUnix;
            let window = window.gtk_window().upcast_ref::<gtk::Window>();
            let bar = self._menu.clone().gtk_menubar_for_gtk_window(window);
            let menu_height = bar.map_or(0, |m| m.allocated_height());
            let position =
                tao::dpi::LogicalPosition::new(anchor.x, anchor.y + f64::from(menu_height));
            popup.show_context_menu_for_gtk_window(window, Some(position.into()));
        }
    }
}

// Preserve the filename at the end of a long path. Each continuation is
// indented and sanitized independently before it enters the native menu.
fn download_lines(row: &str) -> Vec<String> {
    row.chars()
        .collect::<Vec<_>>()
        .chunks(80)
        .enumerate()
        .map(|(i, chunk)| {
            let text = label(&chunk.iter().collect::<String>());
            if i == 0 {
                text
            } else {
                format!("    ↳ {text}")
            }
        })
        .collect()
}

// Don't let an untrusted filename inject menu mnemonics, fake shortcut labels or
// bidi/line separators, and don't slice UTF-8 in the middle of a character.
pub(crate) fn label(input: &str) -> String {
    input.chars().filter(|c| !c.is_control() && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
        .take(120).collect::<String>().replace('&', "&&")
}

impl Drop for NativeUi {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        NS_WINDOWS.with(|windows| windows.borrow_mut().retain(|&(id, _)| id != self.window));
        #[cfg(target_os = "windows")]
        ACCEL.with(|entries| entries.borrow_mut().retain(|&(hwnd, _)| hwnd != self.hwnd));
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            if let Some(handler) = self.tab_handler.take() {
                self.gtk_window.disconnect(handler);
            }
            let _ = self._menu.remove_for_gtk_window(&self.gtk_window);
        }
    }
}

#[cfg(target_os = "linux")]
fn gtk_tab_chord(key: gtk::gdk::keys::Key, mods: gtk::gdk::ModifierType) -> Option<Action> {
    use gtk::gdk::{
        ModifierType as M,
        keys::constants::{ISO_Left_Tab, Tab},
    };
    if key != Tab && key != ISO_Left_Tab {
        return None;
    }
    // Ignore Caps/Num Lock, but never claim Alt/Super or other shortcut chords.
    let mods = mods & gtk::accelerator_get_default_mod_mask();
    if mods == M::CONTROL_MASK && key == Tab {
        Some(Action::NextTab)
    } else if mods == M::CONTROL_MASK | M::SHIFT_MASK {
        Some(Action::PreviousTab)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
pub(crate) enum FileChoice {
    Wallpaper,
    ImportBookmarks,
    ExportBookmarks,
}

/// GTK portals when configured, native GTK chooser otherwise. No shell command,
/// global initial directory or X11 handle. Only a local file may be returned.
#[cfg(target_os = "linux")]
pub(crate) fn pick_file(window: &Window, choice: FileChoice) -> Option<std::path::PathBuf> {
    use gtk::{FileChooserAction, FileChooserNative, FileFilter, ResponseType, prelude::*};
    use tao::platform::unix::WindowExtUnix;
    let (title, action, label, kind, patterns): (_, _, _, _, &[&str]) = match choice {
        FileChoice::Wallpaper => (
            "Фон новой вкладки",
            FileChooserAction::Open,
            "Выбрать",
            "JPEG, PNG, WebP",
            &[
                "*.jpg", "*.jpeg", "*.png", "*.webp", "*.JPG", "*.JPEG", "*.PNG", "*.WEBP",
            ],
        ),
        FileChoice::ImportBookmarks => (
            "Импорт закладок",
            FileChooserAction::Open,
            "Открыть",
            "HTML-закладки",
            &["*.html", "*.htm", "*.HTML", "*.HTM"],
        ),
        FileChoice::ExportBookmarks => (
            "Экспорт закладок",
            FileChooserAction::Save,
            "Сохранить",
            "HTML-закладки",
            &["*.html", "*.htm", "*.HTML", "*.HTM"],
        ),
    };
    let dialog = FileChooserNative::new(
        Some(title),
        Some(window.gtk_window()),
        action,
        Some(label),
        Some("Отмена"),
    );
    dialog.set_modal(true);
    dialog.set_local_only(true);
    let filter = FileFilter::new();
    filter.set_name(Some(kind));
    for pattern in patterns {
        filter.add_pattern(pattern);
    }
    dialog.add_filter(filter);
    if matches!(choice, FileChoice::ExportBookmarks) {
        dialog.set_current_name("Rustle-bookmarks.html");
        dialog.set_do_overwrite_confirmation(true);
    }
    if dialog.run() == ResponseType::Accept {
        dialog.filename()
    } else {
        None
    }
}

/// WebView2's renderer may receive accelerators without an HWND keyboard message
/// ever reaching Tao. Register on *each* actual controller. The host message
/// hook consumes its own handled messages before dispatch; the controller
/// consumes only the matching keydowns the renderer actually receives.
#[cfg(target_os = "windows")]
pub fn wire_webview_accelerators(
    webview: &wry::WebView,
    callback: impl Fn(Action) + 'static,
) -> Result<(), Box<dyn Error>> {
    use webview2_com::{
        AcceleratorKeyPressedEventHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
        },
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_F6, VK_LEFT, VK_LWIN, VK_MENU, VK_OEM_COMMA, VK_RIGHT, VK_RWIN,
        VK_SHIFT,
    };
    use wry::WebViewExtWindows;

    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut kind = Default::default();
        let mut key = 0;
        // SAFETY: event args are live on the WebView2 STA. Both out-pointers point
        // to valid local storage. No WebView2 callback args escape this closure.
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
        }
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }
        let Some(code) = (match key {
            0x4b => Some(Code::KeyK),
            0x4c => Some(Code::KeyL),
            0x46 => Some(Code::KeyF),
            0x52 => Some(Code::KeyR),
            0x49 => Some(Code::KeyI),
            0x4a => Some(Code::KeyJ),
            0x54 => Some(Code::KeyT),
            0x4e => Some(Code::KeyN),
            0x57 => Some(Code::KeyW),
            k if k == u32::from(VK_F6) => Some(Code::F6),
            k if k == u32::from(VK_OEM_COMMA) => Some(Code::Comma),
            k if k == u32::from(VK_LEFT) => Some(Code::ArrowLeft),
            k if k == u32::from(VK_RIGHT) => Some(Code::ArrowRight),
            _ => None,
        }) else {
            return Ok(());
        };
        // SAFETY: GetKeyState reads the calling GUI thread's key state; no
        // pointers or cross-process input capture are involved.
        let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) < 0 };
        let mut mods = Modifiers::empty();
        mods.set(Modifiers::CONTROL, down(VK_CONTROL));
        mods.set(Modifiers::ALT, down(VK_MENU));
        mods.set(Modifiers::SHIFT, down(VK_SHIFT));
        mods.set(Modifiers::META, down(VK_LWIN) || down(VK_RWIN));
        if let Some(action) = ACTIONS.iter().copied().find(|a| {
            let (_, _, m, k) = binding(*a);
            m == mods && k == code
        }) {
            let mut status = Default::default();
            // SAFETY: live callback args, a valid out-pointer and no reentrant
            // calls into the renderer. Only matched native shortcuts are consumed.
            unsafe {
                args.PhysicalKeyStatus(&mut status)?;
                args.SetHandled(true)?;
            }
            if !status.WasKeyDown.as_bool() {
                callback(action);
            }
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: Wry owns the controller on this UI thread; COM retains its own
    // callback reference until the controller is dropped. The handler holds no
    // WebView/controller references (no cycle) and the out-token is local.
    unsafe {
        webview
            .controller()
            .add_AcceleratorKeyPressed(&handler, &mut token)?;
    }
    Ok(())
}

/// Keep the Win32 menu, resize frame, system commands and taskbar title.
/// Tao may rewrite window styles when maximizing or restoring the window.
#[cfg(target_os = "windows")]
pub(crate) fn integrate_caption(window: &Window, top: bool) -> bool {
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if window.fullscreen().is_some() {
        return false;
    }
    let hwnd = window.hwnd() as _;
    // SAFETY: the live top-level HWND belongs to this UI thread. Only caption
    // style bits change. Never reposition, activate or reorder another window.
    unsafe {
        let old = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if old == 0 {
            return false;
        }
        let new = if top {
            old & !WS_CAPTION
        } else {
            old | WS_CAPTION
        };
        if old != new {
            if SetWindowLongW(hwnd, GWL_STYLE, new as i32) == 0 {
                return false;
            }
            if SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            ) == 0
            {
                SetWindowLongW(hwnd, GWL_STYLE, old as i32);
                return old & WS_CAPTION == 0;
            }
        }
        top
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn close_from_caption(window: &Window) -> std::io::Result<()> {
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    // SAFETY: post a parameterless request to our own window. The regular
    // CloseRequested handler persists the session and may veto the close.
    if unsafe { PostMessageW(window.hwnd() as _, WM_CLOSE, 0, 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn drag_if_pressed(window: &Window) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    // SAFETY: no pointers, only check whether the initiating press is still held.
    palette_window_active(window)
        && unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0 }
        && window.drag_window().is_ok()
}

#[cfg(target_os = "windows")]
pub(crate) fn panel_folder(window: &Window) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_parent(window)
        .set_title("Папка расширения MV3")
        .pick_folder()
}
#[cfg(target_os = "linux")]
pub(crate) fn panel_folder(window: &Window) -> Option<std::path::PathBuf> {
    use gtk::{FileChooserAction, FileChooserNative, ResponseType, prelude::*};
    use tao::platform::unix::WindowExtUnix;
    let dialog = FileChooserNative::new(
        Some("Папка расширения MV3"),
        Some(window.gtk_window()),
        FileChooserAction::SelectFolder,
        Some("Загрузить"),
        Some("Отмена"),
    );
    dialog.set_modal(true);
    dialog.set_local_only(true);
    if dialog.run() == ResponseType::Accept {
        dialog.filename()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_labels_cannot_set_shortcuts() {
        assert_eq!(label("done\tX&Y\n\u{202e}txt"), "doneX&&Ytxt");
        assert_eq!(label(&"я".repeat(180)).chars().count(), 120);
    }
    #[test]
    fn native_download_paths_wrap_without_losing_the_filename() {
        let prefix = "я".repeat(160);
        let lines = download_lines(&format!("{prefix}a&b\t\u{202e}c.pdf"));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2], "    ↳ a&&bc.pdf");
    }
    #[test]
    fn appearance_uses_the_native_comma_shortcut() {
        let (id, text, mods, key) = binding(Action::Appearance);
        assert!(text.contains("Настройки"));
        assert!(ACTIONS.contains(&Action::Appearance));
        assert_eq!((id, mods, key), ("appearance", CMD_OR_CTRL, Code::Comma));
    }
    #[test]
    fn each_native_action_has_one_unique_menu_id_and_shortcut() {
        use std::collections::HashSet;
        let mut ids = HashSet::new();
        let mut shortcuts = HashSet::new();
        for &a in ACTIONS {
            let (id, _, mods, key) = binding(a);
            assert!(ids.insert(id));
            assert!(shortcuts.insert((mods, key)));
        }
    }
    #[cfg(target_os = "windows")]
    #[test]
    fn split_keys_are_registered_for_this_windows_menu() {
        for (action, mods) in [
            (Action::SplitFocusPeer, Modifiers::empty()),
            (Action::SplitFocusDivider, Modifiers::SHIFT),
        ] {
            let (_, _, native_mods, key) = binding(action);
            assert!(ACTIONS.contains(&action));
            assert_eq!((native_mods, key), (mods, Code::F6));
        }
    }
}

#[cfg(target_os = "macos")]
thread_local! {
    static CHOICE: std::cell::Cell<Option<usize>> = const {std::cell::Cell::new(None)};
}
#[cfg(target_os = "macos")]
pub fn tab_popup(window: &Window, labels: &[serde_json::Value]) -> crate::AppResult<Option<usize>> {
    use tao::platform::macos::WindowExtMacOS;
    let popup = Menu::new();
    for (index, text) in labels.iter().take(160).enumerate() {
        popup.append(&MenuItem::with_id(
            format!("tabChoice-{index}"),
            label(text.as_str().unwrap_or("")),
            true,
            None,
        ))?;
    }
    CHOICE.set(None);
    // SAFETY: the event loop owns this live NSView throughout synchronous menu tracking.
    unsafe {
        popup.show_context_menu_for_nsview(window.ns_view().cast(), None);
    }
    Ok(CHOICE.take())
}

// WebKit owns the native edit menu. Reuse our live application menu item's
// target and selector, without a navigation handler or script message bridge.
#[cfg(target_os = "macos")]
mod translation_menu {
    use objc2::{MainThreadMarker, rc::Retained, runtime::ProtocolObject};
    use objc2_app_kit::{
        NSApplication, NSMenu, NSMenuDidBeginTrackingNotification,
        NSUserInterfaceItemIdentification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSString};
    use std::ptr::NonNull;

    pub(super) struct Observer(Retained<ProtocolObject<dyn NSObjectProtocol>>);
    impl Observer {
        pub(super) fn install() -> Self {
            let callback = block2::RcBlock::new(|n: NonNull<NSNotification>| {
                let Some(m) = MainThreadMarker::new() else {
                    return;
                };
                // SAFETY: notification is valid during synchronous delivery.
                let Some(menu) = unsafe { n.as_ref() }
                    .object()
                    .and_then(|o| o.downcast::<NSMenu>().ok())
                else {
                    return;
                };
                if !menu.itemArray().iter().any(|item| {
                    item.identifier()
                        .is_some_and(|id| id.to_string() == "WKMenuItemIdentifierCopy")
                }) {
                    return;
                }
                let name = NSString::from_str("Перевести выделение");
                if menu.itemWithTitle(&name).is_some() {
                    return;
                }
                let Some(source) = NSApplication::sharedApplication(m)
                    .mainMenu()
                    .and_then(|a| a.itemWithTitle(&NSString::from_str("Вид")))
                    .and_then(|i| i.submenu())
                    .and_then(|a| a.itemWithTitle(&NSString::from_str("Перевод")))
                    .and_then(|i| i.submenu())
                    .and_then(|a| a.itemWithTitle(&name))
                else {
                    return;
                };
                let (Some(action), Some(target)) = (source.action(), source.target()) else {
                    return;
                };
                // SAFETY: the application menu retains this exact target for
                // the process menu lifetime. Both items have a sender argument.
                unsafe {
                    let entry = menu.addItemWithTitle_action_keyEquivalent(
                        &name,
                        Some(action),
                        &NSString::from_str(""),
                    );
                    entry.setTarget(Some(&target));
                }
            });
            // SAFETY: capture-free block. Ignore notifications off main thread.
            Self(unsafe {
                NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                    Some(NSMenuDidBeginTrackingNotification),
                    None,
                    None,
                    &callback,
                )
            })
        }
    }
    impl Drop for Observer {
        fn drop(&mut self) {
            // SAFETY: unregister our own retained observer once.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver((*self.0).as_ref()) }
        }
    }
}
