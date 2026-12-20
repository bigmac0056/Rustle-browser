//! Native menus are scoped to one window and the initiating tab.
use super::{App, AppResult, ViewKey, backend, palette_window_active};
use crate::local_panel::{Panel, bounds};
use muda::{Menu, MenuItem, PredefinedMenuItem};

#[derive(Default)]
pub(super) struct State {
    local: Option<Panel>,
    view: Option<backend::PanelView>,
    menu: Option<Menu>,
    owner: Option<ViewKey>,
    at: (f64, f64),
    serial: u64,
}
impl State {
    pub(super) fn dismiss(&mut self) {
        self.view = None;
        self.menu = None;
        self.owner = None;
    }
}
impl App {
    pub(super) fn panel_tick(&mut self) {
        if let Some(owner) = self.panel.owner
            && (self.in_private()
                || self.tabs[self.current()].key() != owner
                || self
                    .panel
                    .view
                    .as_ref()
                    .is_some_and(|v| v.closed.get() || !palette_window_active(&self.window)))
        {
            self.panel.dismiss();
        }
    }
    pub(super) fn panel_menu(&mut self, at: (f64, f64)) -> AppResult<()> {
        self.panel.dismiss();
        let menu = Menu::new();
        self.panel.serial = self.panel.serial.wrapping_add(1);
        let id = |op: &str| format!("{}:panel/{}/{op}", self.proxy.instance(), self.panel.serial);
        menu.append(&MenuItem::new("Локальные расширения", false, None))?;
        if let Some(panel) = &self.panel.local {
            let label = crate::native_ui::label(&panel.name);
            menu.append(&MenuItem::with_id(
                id("open"),
                format!("Открыть · {label}"),
                true,
                None,
            ))?;
            menu.append(&MenuItem::with_id(
                id("remove"),
                "Выгрузить расширение",
                true,
                None,
            ))?;
        }
        menu.append(&PredefinedMenuItem::separator())?;
        let label = if self.panel.local.is_some() {
            "Заменить из папки…"
        } else {
            "Загрузить из папки…"
        };
        menu.append(&MenuItem::with_id(id("load"), label, true, None))?;
        menu.append(&MenuItem::new("Панель MV3 без разрешений", false, None))?;
        self.panel.owner = Some(self.tabs[self.current()].key());
        self.panel.at = at;
        self.menu.popup_at(
            &self.window,
            &menu,
            tao::dpi::LogicalPosition::new(at.0, at.1),
        );
        self.panel.menu = Some(menu);
        Ok(())
    }
    pub(super) fn panel_choice(&mut self, choice: &str) -> AppResult<()> {
        let Some((serial, op)) = choice.split_once('/') else {
            return Ok(());
        };
        if serial.parse().ok() != Some(self.panel.serial)
            || self.panel.menu.take().is_none()
            || self.in_private()
            || !palette_window_active(&self.window)
            || self.panel.owner != Some(self.tabs[self.current()].key())
        {
            return Ok(());
        }
        match op {
            "remove" => {
                self.panel.local = None;
                self.panel.dismiss();
                return self.status("Расширение выгружено");
            }
            "load" => {
                let Some(dir) = crate::native_ui::panel_folder(&self.window) else {
                    return Ok(());
                };
                let Some(panel) = crate::local_panel::load(&dir) else {
                    return self.status("Нужна локальная панель MV3 с action.default_popup без разрешений. Проверьте manifest.json и файлы панели.");
                };
                self.panel.local = Some(panel);
            }
            "open" => (),
            _ => return Ok(()),
        }
        let Some(panel) = self.panel.local.as_ref() else {
            return Ok(());
        };
        let Some(rect) = bounds(self.layout(), self.panel.at) else {
            return self.status("Увеличьте окно для открытия расширения");
        };
        match backend::panel_view(
            #[cfg(target_os = "windows")]
            &self.window,
            #[cfg(target_os = "windows")]
            &self.dir,
            #[cfg(target_os = "linux")]
            &self.gtk_host,
            rect,
            &panel.html,
        ) {
            Ok(view) => self.panel.view = Some(view),
            Err(_) => return self.status("Не удалось открыть изолированную панель расширения"),
        }
        Ok(())
    }
}
