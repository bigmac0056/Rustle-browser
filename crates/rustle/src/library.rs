//! Bookmarks/history are normal-profile data. The trusted shell uses opaque row IDs;
//! only a user-chosen native file picker returns a path to the worker.
use super::*;
use crate::{
    bookmarks_html::{self, HtmlBookmark, ImportResult},
    storage::{self, MAX_BOOKMARKS},
};
use std::path::PathBuf;

const VISIBLE_ROWS: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Bookmarks,
    History,
}
impl Kind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "bookmarks" => Some(Self::Bookmarks),
            "history" => Some(Self::History),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bookmarks => "bookmarks",
            Self::History => "history",
        }
    }
}
#[derive(Default)]
pub(super) struct Library {
    pub visible: Option<Kind>,
    rows: Vec<(String, String)>,
    generation: u64,
    io_serial: u64,
    transfer: Option<(u64, ViewKey)>,
}
#[derive(Clone, Copy)]
pub(super) enum Transfer {
    Import,
    Export,
}
pub(crate) enum IoResult {
    Import(Result<ImportResult, String>),
    Export(Result<(), String>),
}

impl App {
    pub(super) fn library_status(&self, text: &str) -> AppResult<()> {
        self.shell_js(&format!(
            "window.rustleUi?.libraryStatus?.({})",
            json!({"text":text})
        ))
    }
    pub(super) fn library_hide(&mut self) -> AppResult<()> {
        let kind = self.library.visible.take().unwrap_or(Kind::Bookmarks);
        self.library.rows.clear();
        self.shell_js(&format!(
            "window.rustleUi?.library?.({})",
            json!({"kind":kind.as_str(),"visible":false,"rows":[],"canOpen":false,"canAdd":false})
        ))?;
        self.resize()
    }
    pub(super) fn library_show(&mut self, kind: Kind) -> AppResult<()> {
        if self.in_private() {
            return self.status("Закладки и история недоступны в приватной вкладке.");
        }
        if self.store.is_none() {
            return self.status("Хранилище закладок недоступно в этом режиме.");
        }
        self.library.visible = Some(kind);
        self.resize()?;
        self.library_rows()
    }
    pub(super) fn library_rows(&mut self) -> AppResult<()> {
        let Some(kind) = self.library.visible else {
            return Ok(());
        };
        if self.in_private() {
            return self.library_hide();
        }
        let Some(db) = &self.store else {
            return Ok(());
        };
        let rows: Vec<(String, String, i64)> = match kind {
            Kind::Bookmarks => db
                .list_bookmarks(VISIBLE_ROWS)?
                .into_iter()
                .map(|r| (r.url, r.title, r.created_at_ms))
                .collect(),
            Kind::History => db
                .list_history(VISIBLE_ROWS)?
                .into_iter()
                .map(|r| (r.url, r.title, r.visited_at_ms))
                .collect(),
        };
        self.library.generation = self.library.generation.wrapping_add(1);
        self.library.rows.clear();
        let mut packet = Vec::with_capacity(rows.len());
        for (index, (url, title, when)) in rows.into_iter().enumerate() {
            let id = format!("{}-{index}", self.library.generation);
            packet.push(json!({"id":id,"title":title,"url":url,"visitedAt":when/1000}));
            self.library.rows.push((id, url));
        }
        let can_add = self.recordable_current().is_some();
        self.shell_js(&format!("window.rustleUi?.library?.({})",json!({"kind":kind.as_str(),"visible":true,"rows":packet,"canOpen":true,"canAdd":can_add})))
    }
    fn recordable_current(&self) -> Option<(String, String)> {
        let t = &self.tabs[self.current()];
        if t.private || t.busy {
            return None;
        }
        let raw = t.view.as_ref()?.url().ok()?;
        if raw != t.url() {
            return None;
        }
        Some((storage::canonical_record_url(&raw)?, t.state.title.clone()))
    }
    pub(super) fn bookmark_current(&mut self) -> AppResult<()> {
        if self.in_private() {
            return self.status("Приватная страница не сохраняется в закладки.");
        }
        let Some((url, title)) = self.recordable_current() else {
            return self.library_status("Можно сохранить только открытую HTTP(S)-страницу.");
        };
        let Some(db) = &mut self.store else {
            return Ok(());
        };
        db.upsert_bookmark(&url, &title)?;
        self.library_rows()?;
        self.library_status("Закладка сохранена.")
    }
    pub(super) fn library_open_row(&mut self, kind: Kind, id: &str) -> AppResult<()> {
        if self.in_private() || self.library.visible != Some(kind) || id.len() > 32 {
            return Ok(());
        }
        let Some(url) = self
            .library
            .rows
            .iter()
            .find(|(token, _)| token == id)
            .map(|(_, u)| u.clone())
        else {
            return Ok(());
        };
        self.library_hide()?;
        self.navigate(&url)
    }
    pub(super) fn bookmark_remove(&mut self, id: &str) -> AppResult<()> {
        if self.in_private() || self.library.visible != Some(Kind::Bookmarks) || id.len() > 32 {
            return Ok(());
        }
        let Some(url) = self
            .library
            .rows
            .iter()
            .find(|(token, _)| token == id)
            .map(|(_, u)| u.clone())
        else {
            return Ok(());
        };
        if let Some(db) = &mut self.store {
            db.remove_bookmark(&url)?;
        }
        self.library_rows()?;
        self.library_status("Закладка удалена.")
    }
    pub(super) fn pick_library_file(&mut self, kind: Transfer) -> AppResult<()> {
        if self.in_private()
            || self.library.visible != Some(Kind::Bookmarks)
            || self.library.transfer.is_some()
        {
            return Ok(());
        }
        let requester = self.tabs[self.current()].key();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let path = {
            let chooser = rfd::FileDialog::new()
                .set_parent(&self.window)
                .add_filter("HTML-закладки", &["html", "htm"]);
            match kind {
                Transfer::Import => chooser.set_title("Импорт закладок").pick_file(),
                Transfer::Export => chooser
                    .set_title("Экспорт закладок")
                    .set_file_name("Rustle-bookmarks.html")
                    .save_file(),
            }
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let path: Option<PathBuf> = None;
        if self.in_private() || requester != self.tabs[self.current()].key() {
            return Ok(());
        }
        if let Some(path) = path {
            self.library_start_io(kind, path)?;
        }
        Ok(())
    }
    pub(super) fn library_start_io(&mut self, kind: Transfer, path: PathBuf) -> AppResult<()> {
        if self.in_private() || self.library.transfer.is_some() {
            return Ok(());
        }
        let export = match (&self.store, kind) {
            (Some(db), Transfer::Export) => db
                .list_bookmarks(MAX_BOOKMARKS)?
                .into_iter()
                .map(|r| HtmlBookmark {
                    url: r.url,
                    title: r.title,
                    added_at: u64::try_from(r.created_at_ms / 1000).ok(),
                })
                .collect(),
            (Some(_), Transfer::Import) => vec![],
            (None, _) => return Ok(()),
        };
        self.library.io_serial = self
            .library
            .io_serial
            .checked_add(1)
            .ok_or("Слишком много операций.")?;
        let serial = self.library.io_serial;
        let p = self.proxy.clone();
        std::thread::Builder::new()
            .name("rustle-bookmarks-html".into())
            .spawn(move || {
                let result = match kind {
                    Transfer::Import => IoResult::Import(bookmarks_html::read_import(&path)),
                    Transfer::Export => {
                        IoResult::Export(bookmarks_html::write_export(&path, &export))
                    }
                };
                let _ = p.send_event(Message::LibraryIo(serial, result));
            })
            .map_err(|_| "Не удалось запустить обмен закладками.")?;
        self.library.transfer = Some((serial, self.tabs[self.current()].key()));
        self.library_status("Обработка HTML…")
    }
    pub(super) fn library_io(&mut self, serial: u64, result: &IoResult) -> AppResult<()> {
        let Some((_, from)) = self.library.transfer.filter(|(id, _)| *id == serial) else {
            return Ok(());
        };
        self.library.transfer = None;
        if self.in_private() || from != self.tabs[self.current()].key() {
            return Ok(());
        }
        let text = match result {
            IoResult::Import(Ok(v)) => {
                let Some(db) = &mut self.store else {
                    return Ok(());
                };
                let items = v
                    .bookmarks
                    .iter()
                    .map(|b| (b.url.clone(), b.title.clone(), b.added_at))
                    .collect::<Vec<_>>();
                let imported = db.import_bookmarks(&items)?;
                format!(
                    "Добавлено: {}; пропущено: {}.",
                    imported.inserted,
                    imported.skipped + v.skipped
                )
            }
            IoResult::Export(Ok(())) => "Закладки экспортированы.".into(),
            IoResult::Import(Err(e)) | IoResult::Export(Err(e)) => e.clone(),
        };
        self.library_rows()?;
        self.library_status(&text)
    }
}
