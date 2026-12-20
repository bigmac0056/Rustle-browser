//! Bookmarks/history are normal-profile data. The trusted shell uses opaque row IDs;
//! only a user-chosen native file picker returns a path to the worker.
use super::*;
use crate::{
    bookmarks_html::{self, HtmlBookmark, ImportResult},
    storage::{self, ImportDecision, ImportPlan, MAX_BOOKMARKS},
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const PREVIEW_ROWS: usize = 12;
// Window proxies route completions to the issuing App, whose profile/SQLite binding is
// fixed for its lifetime. Process-wide receipts additionally refuse foreign-window replay.
static NEXT_RECEIPT: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Copy, PartialEq, Eq)]
struct ImportScope {
    key: ViewKey,
    navigation: u64,
}
struct Preview {
    token: u64,
    scope: ImportScope,
    input: ImportResult,
    plan: ImportPlan,
}
#[derive(Clone, Copy)]
struct Job {
    serial: u64,
    kind: Transfer,
    scope: ImportScope,
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
enum ReceiptAction {
    BookmarkImportApply,
    BookmarkImportCancel,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptWire {
    v: u8,
    action: ReceiptAction,
    token: String,
}
fn decode_receipt(body: &str) -> Option<(ReceiptAction, u64)> {
    let wire: ReceiptWire = serde_json::from_str(body).ok()?;
    let token = wire.token.parse::<u64>().ok()?;
    (wire.v == 1 && token != 0 && token.to_string() == wire.token).then_some((wire.action, token))
}
fn preview_packet(token: u64, input: &ImportResult, plan: &ImportPlan) -> Value {
    let rows = plan
        .rows
        .iter()
        .take(PREVIEW_ROWS)
        .map(|&i| {
            let row = &input.bookmarks[i];
            let host = storage::normalized_host(&row.url).expect("planned canonical HTTP(S) URL");
            // A missing Netscape title falls back to the complete URL on disk. Never send that
            // fallback (or a URL/path/markup-looking title) to the shell, including query tokens.
            let title = if row.title.is_empty()
                || row.title == row.url
                || row.title.contains(['/', '\\', '<', '>', '@'])
                || row.title.starts_with(['~', '?', '#'])
            {
                host.clone()
            } else {
                row.title.chars().take(120).collect()
            };
            json!({"title":title,"host":host})
        })
        .collect::<Vec<_>>();
    json!({"token":token.to_string(),"newCount":plan.rows.len(),"duplicateCount":plan.duplicates,
        "skippedCount":plan.skipped,"remaining":plan.rows.len()-rows.len(),"rows":rows})
}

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
    pub bar: Vec<(String, String, String)>,
    pub managed: bool,
    pub limit: usize,
    rows: Vec<(String, String)>,
    generation: u64,
    io_serial: u64,
    transfer: Option<Job>,
    preview: Option<Preview>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Transfer {
    Import,
    Export,
}
pub(crate) enum IoResult {
    Import(Result<ImportResult, String>),
    Export(Result<(), String>),
}

fn on_bar(folder: &str, space: &str) -> bool {
    folder == "Панель закладок" || folder == space || subgroup(folder, space).is_some()
}

fn subgroup<'a>(folder: &'a str, space: &str) -> Option<&'a str> {
    let name = folder.strip_prefix(space)?.strip_prefix('/')?;
    (!name.trim().is_empty()).then_some(name)
}

#[test]
fn space_bar_includes_global_and_only_the_matching_folder() {
    assert!(on_bar("Панель закладок", "Работа"));
    assert!(on_bar("Работа", "Работа"));
    assert!(!on_bar("Учёба", "Работа"));
    assert!(!on_bar("", "Личное"));
    assert_eq!(subgroup("Работа/Проекты", "Работа"), Some("Проекты"));
    assert!(!on_bar("Работа/Проекты", "Учёба"));
    assert!(!on_bar("Работа2/Проекты", "Работа"));
}

impl App {
    pub(super) fn refresh_bar(&mut self) -> AppResult<()> {
        let Some(db) = &self.store else { return Ok(()) };
        let places = db.places()?;
        let space = self.spaces.active_name();
        self.library.bar = if !db.bar_hidden()? && places.values().any(|s| on_bar(s, space)) {
            db.list_bookmarks(MAX_BOOKMARKS)?
                .into_iter()
                .filter(|r| places.get(&r.url).is_some_and(|f| on_bar(f, space)))
                .take(100)
                .map(|r| {
                    let group = subgroup(&places[&r.url], space)
                        .unwrap_or_default()
                        .to_owned();
                    (r.url, r.title, group)
                })
                .collect()
        } else {
            Vec::new()
        };
        self.resize()?;
        self.publish_bar()
    }
    pub(super) fn publish_bar(&self) -> AppResult<()> {
        let rows = if self.in_private() {
            vec![]
        } else {
            self.library
                .bar
                .iter()
                .take(100)
                .map(|(u, t, group)| {
                    let label = if t.is_empty() {
                        storage::normalized_host(u).unwrap_or_default()
                    } else {
                        t.clone()
                    };
                    let icon = self
                        .store
                        .as_ref()
                        .and_then(|db| db.bookmark_icon(u))
                        .as_deref()
                        .and_then(icon_png);
                    let folder = if group.is_empty() {
                        None
                    } else {
                        Some(format!("{}/{group}", self.spaces.active_name()))
                    };
                    json!({"label":label,"group":group,"folder":folder,"icon":icon})
                })
                .collect()
        };
        self.shell_js(&format!("window.rustleUi?.bar?.({})", json!(rows)))
    }
    pub(super) fn manager(&mut self, kind: Kind) -> AppResult<()> {
        if self.in_private() || self.store.is_none() {
            return Ok(());
        }
        self.set_appearance(false)?;
        self.start_check = None;
        let id = if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| self.tab_visible(t) && t.manager.is_some())
        {
            tab.id
        } else {
            if self.tabs.len() >= storage::MAX_OPEN_TABS {
                return self.status("Достигнут предел вкладок");
            }
            let id = self.next;
            self.next = self.next.checked_add(1).ok_or("Tab limit")?;
            let mut tab = Tab::new(id, SessionTab::default());
            tab.space = self.spaces.active;
            self.place_at_space_end(tab);
            self.dirty = true;
            id
        };
        let i = self.idx(id).unwrap();
        self.tabs[i].manager = Some(kind.as_str());
        self.library.limit = VISIBLE_ROWS;
        self.select_ready(id, false, None)?;
        self.shell.focus()?;
        self.shell_js("document.getElementById('library-search').focus()")
    }
    pub(super) fn edit_link(&mut self, obj: &Value) -> AppResult<()> {
        if self.in_private()
            || self.library.visible != Some(Kind::Bookmarks)
            || !self.library.managed
        {
            return Ok(());
        }
        let Some(db) = &mut self.store else {
            return Ok(());
        };
        let folder = obj["folder"].as_str().unwrap_or("").trim();
        if obj["action"] == "newFolder" {
            if folder.is_empty()
                || matches!(
                    folder,
                    "Все закладки" | "Панель закладок" | "Другие закладки"
                )
                || folder.chars().count() > 64
                || db.folders()?.len() >= 128
            {
                return self.library_status("Выберите другое название папки.");
            }
            db.add_folder(folder)?;
        } else {
            let old = match obj["id"].as_str() {
                None | Some("") => None,
                Some(id) => {
                    let Some((_, url)) = self.library.rows.iter().find(|(k, _)| k == id) else {
                        return self.library_status("Список изменился. Выберите закладку заново.");
                    };
                    Some(url.as_str())
                }
            };
            if !db.save_link(
                old,
                obj["url"].as_str().unwrap_or("").trim(),
                obj["title"].as_str().unwrap_or("").trim(),
                folder,
            )? {
                return self
                    .library_status("Проверьте адрес HTTP(S), папку и отсутствие дубликата.");
            }
        }
        self.shell_js("document.getElementById('link-editor').hidden=true")?;
        self.notify_profile(ProfileChange::Bookmarks);
        self.refresh_bar()?;
        self.library_rows()?;
        self.library_status("Сохранено")
    }
    fn import_scope(&self) -> Option<ImportScope> {
        let t = &self.tabs[self.current()];
        (!t.private
            && self.library.visible == Some(Kind::Bookmarks)
            && self.store.is_some()
            && t.view.as_ref().and_then(|v| v.url().ok()).as_deref() == Some(t.url()))
        .then_some(ImportScope {
            key: t.key(),
            navigation: t.navigation,
        })
    }
    fn discard_bookmark_import(&mut self) -> bool {
        let was_preview = self.library.preview.take().is_some();
        let was_read = self
            .library
            .transfer
            .is_some_and(|j| j.kind == Transfer::Import);
        if was_read {
            self.library.transfer = None;
        }
        was_read || was_preview
    }
    pub(super) fn cancel_import_on_blur(&mut self) {
        self.invalidate_bookmark_import();
    }
    fn invalidate_bookmark_import(&mut self) {
        if self.discard_bookmark_import() {
            let _ = self.shell_js("window.rustleUi?.bookmarkImportPreview?.(null)");
        }
    }
    fn prune_bookmark_import(&mut self) {
        if self.library.preview.is_none()
            && !self
                .library
                .transfer
                .is_some_and(|j| j.kind == Transfer::Import)
        {
            return;
        }
        let current = self.import_scope();
        if self
            .library
            .preview
            .as_ref()
            .is_some_and(|p| Some(p.scope) != current)
            || self
                .library
                .transfer
                .is_some_and(|j| j.kind == Transfer::Import && Some(j.scope) != current)
        {
            self.invalidate_bookmark_import();
        }
    }
    pub(super) fn library_status(&self, text: &str) -> AppResult<()> {
        self.shell_js(&format!(
            "window.rustleUi?.libraryStatus?.({})",
            json!({"text":text})
        ))
    }
    pub(super) fn library_hide(&mut self) -> AppResult<()> {
        self.invalidate_bookmark_import();
        let kind = self.library.visible.take().unwrap_or(Kind::Bookmarks);
        self.library.managed = false;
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
        if self.library.visible != Some(kind) {
            self.invalidate_bookmark_import();
        }
        self.library.visible = Some(kind);
        self.resize()?;
        self.library_rows()
    }
    pub(super) fn library_rows(&mut self) -> AppResult<()> {
        if self.appearance {
            return Ok(());
        }
        if let Some(kind) = self.tabs[self.current()].manager.and_then(Kind::parse) {
            if self.library.visible != Some(kind) {
                self.invalidate_bookmark_import();
            }
            self.library.visible = Some(kind);
            self.library.managed = true;
        } else if self.library.managed {
            return self.library_hide();
        }
        self.prune_bookmark_import();
        let Some(kind) = self.library.visible else {
            return Ok(());
        };
        if self.in_private() {
            return self.library_hide();
        }
        let Some(db) = &self.store else {
            return Ok(());
        };
        let limit = self.library.limit.max(VISIBLE_ROWS);
        let folders = if kind == Kind::Bookmarks {
            db.folders()?
        } else {
            vec![]
        };
        let places = if kind == Kind::Bookmarks {
            db.places()?
        } else {
            Default::default()
        };
        let rows: Vec<(String, String, i64)> = match kind {
            Kind::Bookmarks => db
                .list_bookmarks(limit)?
                .into_iter()
                .map(|r| (r.url, r.title, r.created_at_ms))
                .collect(),
            Kind::History => db
                .list_history(limit)?
                .into_iter()
                .map(|r| (r.url, r.title, r.visited_at_ms))
                .collect(),
        };
        self.library.generation = self.library.generation.wrapping_add(1);
        self.library.rows.clear();
        let mut packet = Vec::with_capacity(rows.len());
        for (index, (url, title, when)) in rows.into_iter().enumerate() {
            let id = format!("{}-{index}", self.library.generation);
            let icon = if kind == Kind::Bookmarks && index < 200 {
                db.bookmark_icon(&url).as_deref().and_then(icon_png)
            } else {
                None
            };
            packet.push(json!({"icon":icon,"folder":places.get(&url),"id":id,"title":title,"url":url,"visitedAt":when/1000}));
            self.library.rows.push((id, url));
        }
        let can_add = self.recordable_current().is_some();
        self.shell_js(&format!("window.rustleUi?.library?.({})",json!({"barHidden":db.bar_hidden()?,"managed":self.library.managed,"folders":folders,"more":packet.len()==limit && limit<if kind==Kind::History {storage::MAX_HISTORY}else{MAX_BOOKMARKS},"kind":kind.as_str(),"visible":true,"rows":packet,"canOpen":true,"canAdd":can_add})))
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
        self.notify_profile(ProfileChange::Bookmarks);
        self.refresh_bar()?;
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
            self.notify_profile(ProfileChange::Bookmarks);
            self.refresh_bar()?;
        }
        self.library_rows()?;
        self.library_status("Закладка удалена.")
    }
    pub(super) fn pick_library_file(&mut self, kind: Transfer) -> AppResult<()> {
        if self.in_private() || self.library.visible != Some(Kind::Bookmarks) {
            return Ok(());
        }
        if kind == Transfer::Import {
            // The shell is already waiting for the *new* chooser; a null callback here
            // would clear that wait as well as the old receipt.
            self.discard_bookmark_import();
        }
        if self.library.transfer.is_some() {
            return Ok(());
        }
        let requester = self.tabs[self.current()].key();
        let import_request = (kind == Transfer::Import)
            .then(|| self.import_scope())
            .flatten();
        if kind == Transfer::Import && import_request.is_none() {
            return Ok(());
        }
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
        #[cfg(target_os = "linux")]
        let path = {
            use crate::native_ui::{FileChoice, pick_file};
            pick_file(
                &self.window,
                match kind {
                    Transfer::Import => FileChoice::ImportBookmarks,
                    Transfer::Export => FileChoice::ExportBookmarks,
                },
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let path: Option<PathBuf> = None;
        if self.in_private()
            || self.tabs[self.current()].key() != requester
            || (kind == Transfer::Import && self.import_scope() != import_request)
        {
            return Ok(());
        }
        if let Some(path) = path {
            self.library_start_io(kind, path)?;
        }
        Ok(())
    }
    pub(super) fn library_start_io(&mut self, kind: Transfer, path: PathBuf) -> AppResult<()> {
        if kind == Transfer::Import {
            self.discard_bookmark_import();
            if self.import_scope().is_none() {
                return Ok(());
            }
        }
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
        let t = &self.tabs[self.current()];
        self.library.transfer = Some(Job {
            serial,
            kind,
            scope: ImportScope {
                key: t.key(),
                navigation: t.navigation,
            },
        });
        self.library_status("Обработка HTML…")
    }
    pub(super) fn library_io(&mut self, serial: u64, result: &IoResult) -> AppResult<()> {
        let Some(job) = self.library.transfer.filter(|j| j.serial == serial) else {
            return Ok(());
        };
        self.library.transfer = None;
        if self.in_private()
            || job.scope.key != self.tabs[self.current()].key()
            || (job.kind == Transfer::Import && self.import_scope() != Some(job.scope))
        {
            // Only the matching job may clear the shell's wait; an older completion
            // after a newer chooser returned above without touching the newer receipt.
            if job.kind == Transfer::Import {
                self.shell_js("window.rustleUi?.bookmarkImportPreview?.(null)")?;
            }
            return Ok(());
        }
        match result {
            IoResult::Import(Ok(input)) if job.kind == Transfer::Import => {
                let Some(db) = &mut self.store else {
                    return Ok(());
                };
                let plan = match db.preview_bookmarks(input) {
                    Ok(plan) => plan,
                    Err(_) => {
                        return self
                            .library_status("Не удалось прочитать закладки для предпросмотра.");
                    }
                };
                self.show_import_preview(job.scope, input.clone(), plan)
            }
            IoResult::Export(Ok(())) if job.kind == Transfer::Export => {
                self.library_rows()?;
                self.library_status("Закладки экспортированы.")
            }
            IoResult::Import(Err(e)) | IoResult::Export(Err(e)) => self.library_status(e),
            _ => Ok(()),
        }
    }
    fn show_import_preview(
        &mut self,
        scope: ImportScope,
        input: ImportResult,
        plan: ImportPlan,
    ) -> AppResult<()> {
        let token = NEXT_RECEIPT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| "Слишком много операций импорта.")?;
        let packet = preview_packet(token, &input, &plan);
        self.shell_js(&format!(
            "window.rustleUi?.bookmarkImportPreview?.({packet})"
        ))?;
        self.library.preview = Some(Preview {
            token,
            scope,
            input,
            plan,
        });
        Ok(())
    }
    pub(super) fn bookmark_import_decide(&mut self, body: &str) -> AppResult<()> {
        let Some((action, token)) = decode_receipt(body) else {
            return Ok(());
        };
        self.prune_bookmark_import();
        if self
            .library
            .preview
            .as_ref()
            .is_none_or(|p| p.token != token)
        {
            return Ok(());
        }
        let p = self.library.preview.take().expect("receipt matched");
        if action == ReceiptAction::BookmarkImportCancel {
            self.shell_js("window.rustleUi?.bookmarkImportPreview?.(null)")?;
            return self.library_status("Импорт отменён. Закладки не изменились.");
        }
        let Some(db) = &mut self.store else {
            return Ok(());
        };
        match db.apply_bookmarks(&p.input, &p.plan) {
            Ok(ImportDecision::Changed(fresh)) => {
                self.show_import_preview(p.scope, p.input, fresh)?;
                self.library_status("Состав импорта изменился. Проверьте новый список.")
            }
            Ok(ImportDecision::Applied(n)) => {
                self.notify_profile(ProfileChange::Bookmarks);
                self.refresh_bar()?;
                self.library_rows()?;
                self.library_status(&format!("Добавлено закладок: {n}."))
            }
            Err(_) => self.library_status("Не удалось сохранить закладки. Импорт не выполнен."),
        }
    }
    // Read-only access for the existing synthetic library replay. No IPC exposes this.
    pub(super) fn fixture_import_preview(&self) -> Option<(String, usize, usize, usize)> {
        self.library.preview.as_ref().map(|p| {
            (
                p.token.to_string(),
                p.plan.rows.len(),
                p.plan.duplicates,
                p.plan.skipped,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wire_refuses_noncanonical_foreign_fields_and_ambiguous_receipts() {
        let valid = r#"{"v":1,"action":"bookmarkImportApply","token":"18446744073709551615"}"#;
        assert_eq!(
            decode_receipt(valid),
            Some((ReceiptAction::BookmarkImportApply, u64::MAX))
        );
        for token in [
            r#""0""#,
            r#""01""#,
            r#""+1""#,
            r#"" 1""#,
            r#""-1""#,
            r#""18446744073709551616""#,
            "1",
            "null",
            "true",
        ] {
            let body = format!(r#"{{"v":1,"action":"bookmarkImportCancel","token":{token}}}"#);
            assert!(decode_receipt(&body).is_none(), "{token}");
        }
        for body in [
            r#"{"v":1,"action":"bookmarkImportApply","token":"1","path":"extra"}"#,
            r#"{"v":1,"action":"bookmarkImportCancel","token":"1","token":"2"}"#,
            r#"{"v":1,"action":"bookmarkImport","token":"1"}"#,
            r#"{"v":2,"action":"bookmarkImportApply","token":"1"}"#,
        ] {
            assert!(decode_receipt(body).is_none());
        }
    }
    #[test]
    fn preview_contains_only_bounded_public_labels_not_urls_file_paths_or_markup() {
        let mut input = ImportResult {
            bookmarks: vec![],
            duplicates: 2,
            skipped: 3,
        };
        for i in 0..14 {
            let url = format!("https://example.test/private/{i}?token=fixture-only");
            let title = match i {
                0 => url.clone(),
                1 => "/local/private/file".into(),
                2 => "<em>label</em>".into(),
                3 => "🦀".repeat(160),
                _ => format!("Label {i}"),
            };
            input.bookmarks.push(HtmlBookmark {
                url,
                title,
                added_at: Some(123),
            });
        }
        let plan = ImportPlan {
            rows: (0..14).collect(),
            duplicates: 2,
            skipped: 3,
        };
        let packet = preview_packet(11, &input, &plan);
        let text = packet.to_string();
        for value in [
            "private",
            "file",
            "fixture-only",
            "<em>",
            "https:",
            "added_at",
        ] {
            assert!(!text.contains(value));
        }
        assert_eq!(packet.as_object().unwrap().len(), 6);
        assert_eq!(packet["newCount"], 14);
        assert_eq!(packet["remaining"], 2);
        assert_eq!(packet["duplicateCount"], 2);
        assert_eq!(packet["skippedCount"], 3);
        assert_eq!(packet["token"], "11");
        let rows = packet["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0]["title"], "example.test");
        assert_eq!(rows[3]["title"].as_str().unwrap().chars().count(), 120);
        assert!(
            rows.iter()
                .all(|r| r.as_object().unwrap().len() == 2 && r["host"] == "example.test")
        );
    }
}
