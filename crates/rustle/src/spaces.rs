//! Window-local catalog and transactional moves of live, same-window tabs.
use super::*;
use crate::{
    storage::{MAX_CLOSED_TABS, MAX_OPEN_TABS, MAX_SPACES, SavedSpace, WindowSpaces},
    tabs::{
        canonical_tab_id,
        groups::{MAX_GROUPS, group_name},
    },
};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Default)]
pub(super) struct SpaceMeta {
    name: String,
    chosen: Option<u64>,
    groups: NormalGroups,
    closed: Vec<SessionTab>,
}

#[derive(Clone)]
pub(super) struct Spaces {
    pub active: u64,
    next: u64,
    rows: BTreeMap<u64, SpaceMeta>,
}

impl Spaces {
    pub fn restore(saved: WindowSpaces) -> (Self, Vec<Tab>, u64) {
        let mut tabs = Vec::new();
        let mut next_tab = 1;
        let rows = saved
            .rows
            .into_iter()
            .map(|s| {
                let mut chosen = None;
                for (i, state) in s.session.tabs.into_iter().enumerate() {
                    let mut tab = Tab::new(next_tab, state);
                    tab.space = s.id;
                    if Some(i) == s.session.active {
                        chosen = Some(next_tab);
                    }
                    next_tab += 1;
                    tabs.push(tab);
                }
                (
                    s.id,
                    SpaceMeta {
                        name: s.name,
                        chosen,
                        groups: s.session.groups,
                        closed: s.session.closed,
                    },
                )
            })
            .collect();
        (
            Self {
                active: saved.active_id,
                next: saved.next_id,
                rows,
            },
            tabs,
            next_tab,
        )
    }

    pub fn take_meta(&mut self, id: u64) -> (Option<u64>, NormalGroups, Vec<SessionTab>) {
        let meta = self.rows.get_mut(&id).expect("existing space");
        (
            meta.chosen,
            std::mem::take(&mut meta.groups),
            std::mem::take(&mut meta.closed),
        )
    }

    pub fn next_group_floor(&self) -> u64 {
        self.rows
            .values()
            .map(|m| m.groups.next_id)
            .max()
            .unwrap_or(1)
    }

    pub fn active_name(&self) -> &str {
        &self.rows[&self.active].name
    }
    pub fn snapshot(&self) -> Value {
        json!({
            "activeId": self.active.to_string(),
            "items": self.rows.iter().map(|(id, meta)| json!({"id":id.to_string(),"name":meta.name})).collect::<Vec<_>>(),
        })
    }

    pub fn first_occupied_elsewhere(&self, tabs: &[Tab]) -> Option<u64> {
        self.rows
            .keys()
            .copied()
            .find(|&id| id != self.active && tabs.iter().any(|t| !t.private && t.space == id))
    }

    pub fn record_closed(&mut self, space: u64, state: SessionTab) {
        if let Some(meta) = self.rows.get_mut(&space) {
            push_closed(&mut meta.closed, state);
        }
    }
}

pub(super) fn push_closed(closed: &mut Vec<SessionTab>, state: SessionTab) {
    closed.push(state);
    if closed.len() > MAX_CLOSED_TABS {
        closed.remove(0);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum ActionTag {
    Space,
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Command {
    Create {
        v: u8,
        action: ActionTag,
        name: String,
    },
    Rename {
        v: u8,
        action: ActionTag,
        space_id: String,
        name: String,
    },
    Select {
        v: u8,
        action: ActionTag,
        space_id: String,
    },
    MoveTab {
        v: u8,
        action: ActionTag,
        tab_id: String,
        target_space_id: String,
    },
    Remove {
        v: u8,
        action: ActionTag,
        space_id: String,
        target_space_id: String,
    },
}

impl Command {
    pub fn decode(raw: &str) -> Option<Self> {
        let command: Self = serde_json::from_str(raw).ok()?;
        let v = match &command {
            Self::Create {
                v,
                action: ActionTag::Space,
                ..
            }
            | Self::Rename {
                v,
                action: ActionTag::Space,
                ..
            }
            | Self::Select {
                v,
                action: ActionTag::Space,
                ..
            }
            | Self::MoveTab {
                v,
                action: ActionTag::Space,
                ..
            }
            | Self::Remove {
                v,
                action: ActionTag::Space,
                ..
            } => *v,
        };
        (v == 1).then_some(command)
    }
}

enum Decision {
    Noop,
    Blocked(&'static str),
    Commit,
}

struct Before {
    spaces: Spaces,
    groups: Groups,
    closed: Vec<SessionTab>,
    tabs: HashMap<u64, (usize, u64, Option<u64>, bool)>,
    active: u64,
    active_normal: u64,
    dirty: bool,
}

impl Before {
    fn capture(a: &App) -> Self {
        Self {
            spaces: a.spaces.clone(),
            groups: a.groups.clone(),
            closed: a.closed.clone(),
            tabs: a
                .tabs
                .iter()
                .enumerate()
                .map(|(i, t)| (t.id, (i, t.space, t.state.group_id, t.view.is_some())))
                .collect(),
            active: a.active,
            active_normal: a.active_normal,
            dirty: a.dirty,
        }
    }

    fn restore(self, a: &mut App) {
        a.spaces = self.spaces;
        a.groups = self.groups;
        a.closed = self.closed;
        a.active = self.active;
        a.active_normal = self.active_normal;
        a.dirty = self.dirty;
        a.tabs.retain(|t| self.tabs.contains_key(&t.id));
        a.tabs.sort_by_key(|t| self.tabs[&t.id].0);
        for tab in &mut a.tabs {
            let (_, space, group, had_view) = self.tabs[&tab.id];
            tab.space = space;
            tab.state.group_id = group;
            if !had_view && tab.view.is_some() {
                tab.release();
                tab.busy(false);
                // The allocated generation stays consumed: a callback
                // from the discarded hidden load can never target its retry.
            }
        }
    }
}

fn ordinary_tabs(
    tabs: &[Tab],
    space: u64,
    chosen: Option<u64>,
) -> (Vec<SessionTab>, Option<usize>) {
    let ordinary = tabs.iter().filter(|t| !t.private && t.space == space);
    let active = ordinary.clone().position(|t| Some(t.id) == chosen);
    (ordinary.map(|t| t.state.clone()).collect(), active)
}

impl App {
    pub(super) fn window_spaces(&self) -> WindowSpaces {
        let rows = self
            .spaces
            .rows
            .iter()
            .map(|(&id, meta)| {
                let current = id == self.spaces.active;
                let chosen = if current {
                    Some(self.active_normal)
                } else {
                    meta.chosen
                };
                let (tabs, active) = ordinary_tabs(&self.tabs, id, chosen);
                SavedSpace {
                    id,
                    name: meta.name.clone(),
                    session: Session {
                        active,
                        tabs,
                        groups: if current {
                            self.normal_groups()
                        } else {
                            meta.groups.clone()
                        },
                        closed: if current {
                            self.closed.clone()
                        } else {
                            meta.closed.clone()
                        },
                    },
                }
            })
            .collect();
        WindowSpaces {
            active_id: self.spaces.active,
            next_id: self.spaces.next,
            rows,
        }
    }

    pub(super) fn space_command(&mut self, cmd: Command) -> AppResult<()> {
        if self.in_private() {
            return Ok(());
        }
        self.change_space(cmd)
    }

    pub(super) fn close_fallback_space(&mut self) -> AppResult<bool> {
        let Some(id) = self.spaces.first_occupied_elsewhere(&self.tabs) else {
            return Ok(false);
        };
        self.change_space(Command::Select {
            v: 1,
            action: ActionTag::Space,
            space_id: id.to_string(),
        })?;
        Ok(self.spaces.active == id)
    }

    fn change_space(&mut self, cmd: Command) -> AppResult<()> {
        let before = Before::capture(self);
        let changed = self.apply_space(cmd);
        match changed {
            Ok(Decision::Noop) => return Ok(()),
            Ok(Decision::Blocked(reason)) => {
                before.restore(self);
                return self.status(reason);
            }
            Err(e) => {
                before.restore(self);
                return Err(e);
            }
            Ok(Decision::Commit) => {}
        }
        let new_active = self.active != before.active;
        let fresh_start = new_active
            && self.tabs[self.current()].view.is_none()
            && self.tabs[self.current()].url() == ABOUT;
        // Creating/reloading a target renderer is reversible and done while
        // hidden. Only after the transaction commits is any view made active.
        let commit = (|| {
            if new_active {
                self.load(self.active, true)?;
            }
            self.dirty = true;
            self.save()
        })();
        if let Err(e) = commit {
            before.restore(self);
            return Err(e);
        }
        // The bar belongs to the committed space, including a rename in place.
        if before.spaces.active_name() != self.spaces.active_name() {
            self.refresh_bar()?;
        }
        self.last_page = None;
        let split_left = self.retire_invisible_split();
        // A pending compositor fallback or pristine check may refer to a
        // moved background tab even when the selected renderer did not change.
        let visible_key =
            |a: &App, key| a.key_index(key).is_some_and(|i| a.tab_visible(&a.tabs[i]));
        if self
            .start_check
            .is_some_and(|c| !visible_key(self, c.source) || self.idx_visible(c.target).is_none())
        {
            self.start_check = None;
        }
        if !new_active
            && self
                .opening_start
                .is_some_and(|o| o.backdrop.is_some_and(|key| !visible_key(self, key)))
        {
            self.opening_start = None;
            self.resize()?;
        }
        if new_active {
            self.permission_authority.borrow_mut().clear();
            if let Some(i) = self.idx(before.active) {
                self.tabs[i].inactive_since = Instant::now();
            }
            let i = self.current();
            self.tabs[i].pending = None;
            self.cancel_palette_focus();
            self.start_check = None;
            self.opening_start = None;
            if fresh_start {
                self.wait_for_start(None);
            }
            self.find_revision = self.find_revision.wrapping_add(1);
            self.ai_invalidate("Пространство изменилось. Сформируйте предпросмотр заново.");
            self.set_appearance(false)?;
            self.shell_js("window.rustleUi?.closeFind(); window.rustleUi?.matches('')")?;
            self.resize()?;
            self.page()?;
            if palette_window_active(&self.window) {
                self.focus_content()?;
            }
            self.library_rows()?;
        } else if split_left {
            self.resize()?;
        }
        self.tabs_ui()
    }

    fn apply_space(&mut self, command: Command) -> AppResult<Decision> {
        use Command::*;
        let current = self.spaces.active;
        let known =
            |raw: &str| canonical_tab_id(raw).filter(|id| self.spaces.rows.contains_key(id));
        match command {
            Create { name, .. } => {
                let Some(name) = group_name(&name) else {
                    return Ok(Decision::Noop);
                };
                if self.space_name_taken(&name, None) {
                    return Ok(Decision::Blocked(
                        "Пространство с таким названием уже есть.",
                    ));
                }
                if self.spaces.rows.len() >= MAX_SPACES || self.spaces.next >= i64::MAX as u64 {
                    return Ok(Decision::Blocked("Достигнут предел пространств."));
                }
                if self.tabs.len() >= MAX_OPEN_TABS {
                    return Ok(Decision::Blocked(
                        "Чтобы создать пространство, освободите вкладку.",
                    ));
                }
                let id = self.spaces.next;
                self.spaces.next += 1;
                self.spaces.rows.insert(
                    id,
                    SpaceMeta {
                        name,
                        ..SpaceMeta::default()
                    },
                );
                self.park_space();
                self.activate_space(id)?;
            }
            Rename { space_id, name, .. } => {
                let (Some(id), Some(name)) = (known(&space_id), group_name(&name)) else {
                    return Ok(Decision::Noop);
                };
                if self.spaces.rows[&id].name == name {
                    return Ok(Decision::Noop);
                }
                if self.space_name_taken(&name, Some(id)) {
                    return Ok(Decision::Blocked(
                        "Пространство с таким названием уже есть.",
                    ));
                }
                self.spaces.rows.get_mut(&id).expect("known space").name = name;
            }
            Select { space_id, .. } => {
                let Some(id) = known(&space_id).filter(|&id| id != current) else {
                    return Ok(Decision::Noop);
                };
                if self.blank_needs_slot(id) {
                    return Ok(Decision::Blocked(
                        "Чтобы открыть пустое пространство, освободите вкладку.",
                    ));
                }
                self.park_space();
                self.activate_space(id)?;
            }
            MoveTab {
                tab_id,
                target_space_id,
                ..
            } => {
                let Some(dest) = known(&target_space_id).filter(|&id| id != current) else {
                    return Ok(Decision::Noop);
                };
                let Some(from) = canonical_tab_id(&tab_id)
                    .and_then(|id| self.idx(id))
                    .filter(|&i| !self.tabs[i].private && self.tabs[i].space == current)
                else {
                    return Ok(Decision::Noop);
                };
                let moved = self.tabs[from].id;
                let has_peer = self
                    .tabs
                    .iter()
                    .any(|t| t.id != moved && !t.private && t.space == current);
                if !has_peer && self.tabs.len() >= MAX_OPEN_TABS {
                    return Ok(Decision::Blocked(
                        "Чтобы оставить пустую вкладку в источнике, освободите вкладку.",
                    ));
                }
                self.park_space();
                transfer_tab(&mut self.tabs, from, dest);
                let destination = self.spaces.rows.get_mut(&dest).expect("known destination");
                destination.chosen = destination.chosen.or(Some(moved));
                self.activate_space(current)?;
            }
            Remove {
                space_id,
                target_space_id,
                ..
            } => {
                let (Some(source), Some(dest)) = (known(&space_id), known(&target_space_id)) else {
                    return Ok(Decision::Noop);
                };
                if source == dest || self.spaces.rows.len() < 2 {
                    return Ok(Decision::Noop);
                }
                let selected = if current == source { dest } else { current };
                self.park_space();
                let source_meta = self.spaces.rows.remove(&source).expect("known source");
                let destination = self.spaces.rows.get_mut(&dest).expect("known destination");
                if !merge_space_metadata(destination, source_meta) {
                    return Ok(Decision::Blocked(
                        "Нельзя безопасно объединить группы или закрытые вкладки выбранных пространств.",
                    ));
                }
                let (moved, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tabs)
                    .into_iter()
                    .partition(|t| !t.private && t.space == source);
                self.tabs = remaining;
                for mut tab in moved {
                    tab.space = dest;
                    self.place_at_space_end(tab);
                }
                self.activate_space(selected)?;
            }
        }
        Ok(Decision::Commit)
    }

    fn space_name_taken(&self, repr: &str, except: Option<u64>) -> bool {
        let name = repr.to_lowercase();
        self.spaces
            .rows
            .iter()
            .any(|(&id, m)| Some(id) != except && m.name.to_lowercase() == name)
    }

    fn blank_needs_slot(&self, space: u64) -> bool {
        self.tabs.len() >= MAX_OPEN_TABS
            && !self.tabs.iter().any(|t| !t.private && t.space == space)
    }

    fn park_space(&mut self) {
        let current = self.spaces.active;
        let groups = self.normal_groups();
        let meta = self.spaces.rows.get_mut(&current).expect("current space");
        meta.chosen = (self.active_normal != 0).then_some(self.active_normal);
        meta.groups = groups;
        meta.closed = std::mem::take(&mut self.closed);
    }

    fn activate_space(&mut self, space: u64) -> AppResult<()> {
        let (old, groups, closed) = self.spaces.take_meta(space);
        self.spaces.active = space;
        // The existing group IPC has no space ID. Share a window-wide
        // high-water mark so a delayed group operation cannot hit another group.
        self.groups
            .replace_normal(groups.rows, groups.next_id.max(self.groups.next_normal));
        self.closed = closed;
        let valid = |t: &Tab| !t.private && t.space == space;
        let id = old
            .filter(|&id| self.tabs.iter().any(|t| t.id == id && valid(t)))
            .or_else(|| self.tabs.iter().find(|t| valid(t)).map(|t| t.id));
        let id = if let Some(id) = id {
            id
        } else {
            if self.tabs.len() >= MAX_OPEN_TABS {
                return Err("Нет места для вкладки пространства".into());
            }
            let id = self.next;
            self.next = self.next.checked_add(1).ok_or("Too many tab identifiers")?;
            let mut t = Tab::new(id, SessionTab::default());
            t.space = space;
            self.place_at_space_end(t);
            id
        };
        self.active = id;
        self.active_normal = id;
        Ok(())
    }

    pub(super) fn place_at_space_end(&mut self, tab: Tab) {
        let position = self.space_end(tab.space, tab.private, tab.state.pinned);
        self.tabs.insert(position, tab);
    }

    pub(super) fn space_end(&self, space: u64, private: bool, pinned: bool) -> usize {
        end_of_space(&self.tabs, space, private, pinned)
    }
}

fn end_of_space(tabs: &[Tab], space: u64, private: bool, pinned: bool) -> usize {
    tabs.iter()
        .position(|t| {
            !private
                && (t.private || t.space > space || (pinned && t.space == space && !t.state.pinned))
        })
        .unwrap_or(tabs.len())
}

fn transfer_tab(tabs: &mut Vec<Tab>, from: usize, dest: u64) {
    let mut tab = tabs.remove(from);
    tab.space = dest;
    tab.state.group_id = None;
    let index = end_of_space(tabs, dest, false, tab.state.pinned);
    tabs.insert(index, tab);
}

fn merge_space_metadata(destination: &mut SpaceMeta, mut source: SpaceMeta) -> bool {
    if destination.groups.rows.len() + source.groups.rows.len() > MAX_GROUPS
        || destination.closed.len() + source.closed.len() > MAX_CLOSED_TABS
        || source
            .groups
            .rows
            .iter()
            .any(|g| destination.groups.rows.iter().any(|d| d.id == g.id))
    {
        return false;
    }
    destination.groups.next_id = destination.groups.next_id.max(source.groups.next_id);
    destination.groups.rows.append(&mut source.groups.rows);
    destination.groups.rows.sort_by_key(|g| g.id);
    destination.closed.append(&mut source.closed);
    destination.chosen = destination.chosen.or(source.chosen);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::groups::{Color, Group};

    fn group(id: u64) -> Group {
        Group {
            id,
            name: format!("Группа {id}"),
            color: Color::Blue,
            collapsed: true,
        }
    }

    #[test]
    fn validates_exact_space_contract_and_does_not_reinterpret_invalid_payload() {
        for raw in [
            r#"{"v":1,"action":"space","op":"create","name":"Личное"}"#,
            r#"{"v":1,"action":"space","op":"rename","spaceId":"12","name":"Дела"}"#,
            r#"{"v":1,"action":"space","op":"select","spaceId":"3"}"#,
            r#"{"v":1,"action":"space","op":"moveTab","tabId":"15","targetSpaceId":"8"}"#,
            r#"{"v":1,"action":"space","op":"remove","spaceId":"2","targetSpaceId":"8"}"#,
        ] {
            assert!(Command::decode(raw).is_some(), "{raw}");
        }
        for raw in [
            r#"{"v":1,"action":"space","op":"create","name":"A","name":"B"}"#,
            r#"{"v":1,"action":"space","op":"select","spaceId":12}"#,
            r#"{"v":1,"action":"space","op":"select","spaceId":"3","windowId":"2"}"#,
            r#"{"v":1,"action":"space","op":"moveTab","tabId":"15","targetSpaceId":null}"#,
            r#"{"v":1,"action":"space","op":"remove","spaceId":"2"}"#,
            r#"{"v":2,"action":"space","op":"select","spaceId":"3"}"#,
            r#"{"v":1,"action":"ai","op":"select","spaceId":"3"}"#,
        ] {
            assert!(Command::decode(raw).is_none(), "{raw}");
        }
        for id in ["0", "01", "+2", " 2", "٢", "18446744073709551616"] {
            assert!(canonical_tab_id(id).is_none());
        }
        assert!(group_name("\tUnsafe").is_none());
        assert!(group_name("A\u{202e}B").is_none());
    }

    #[test]
    fn bulk_merge_preserves_group_and_closed_ids_or_refuses_without_changes() {
        let mut left = SpaceMeta {
            chosen: Some(91),
            groups: NormalGroups {
                rows: vec![group(1)],
                next_id: 7,
            },
            closed: vec![SessionTab {
                group_id: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        };
        let right = SpaceMeta {
            chosen: Some(81),
            groups: NormalGroups {
                rows: vec![group(8)],
                next_id: 10,
            },
            closed: vec![SessionTab {
                group_id: Some(8),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(merge_space_metadata(&mut left, right));
        assert_eq!(left.chosen, Some(91));
        assert_eq!(left.groups.next_id, 10);
        assert_eq!(left.groups.rows, vec![group(1), group(8)]);
        assert_eq!(
            left.closed.iter().map(|t| t.group_id).collect::<Vec<_>>(),
            vec![Some(1), Some(8)]
        );

        let duplicate = SpaceMeta {
            groups: NormalGroups {
                rows: vec![group(8)],
                next_id: 10,
            },
            ..Default::default()
        };
        assert!(!merge_space_metadata(&mut left, duplicate));
        left.closed.resize(MAX_CLOSED_TABS, SessionTab::default());
        let overflow = SpaceMeta {
            closed: vec![SessionTab::default()],
            ..Default::default()
        };
        assert!(!merge_space_metadata(&mut left, overflow));
        assert_eq!(left.closed.len(), MAX_CLOSED_TABS);
        assert_eq!(left.groups.rows, vec![group(1), group(8)]);
    }

    #[test]
    fn moving_whole_tab_keeps_identity_and_does_not_split_pin_or_group_runs() {
        let mut pinned = Tab::new(
            10,
            SessionTab {
                pinned: true,
                scroll_y: 37.,
                ..Default::default()
            },
        );
        pinned.generation = 24;
        pinned.navigation = 5;
        let key = pinned.key();
        let gate = pinned.files.clone();
        let mut grouped = Tab::new(
            11,
            SessionTab {
                group_id: Some(5),
                ..Default::default()
            },
        );
        grouped.generation = 21;
        let mut target_pin = Tab::new(
            12,
            SessionTab {
                pinned: true,
                ..Default::default()
            },
        );
        target_pin.space = 2;
        let mut target_regular = Tab::new(13, SessionTab::default());
        target_regular.space = 2;
        let mut tabs = vec![pinned, grouped, target_pin, target_regular];
        transfer_tab(&mut tabs, 0, 2);
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![11, 12, 10, 13]
        );
        assert_eq!(tabs[2].key(), key);
        assert!(Rc::ptr_eq(&tabs[2].files, &gate));
        assert_eq!(tabs[2].navigation, 5);
        assert_eq!(tabs[2].state.scroll_y, 37.);
        assert!(tabs[2].state.pinned);
        transfer_tab(&mut tabs, 0, 2);
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![12, 10, 13, 11]
        );
        assert_eq!(tabs[3].state.group_id, None);
        assert_eq!(tabs[3].generation, 21);
    }

    #[test]
    fn closing_with_private_tabs_keeps_only_the_last_normal_selection() {
        let mut tabs = [1, 2, 3, 4].map(|id| {
            Tab::new(
                id,
                SessionTab {
                    url: Some(format!("https://example.test/{id}")),
                    ..Default::default()
                },
            )
        });
        tabs[1].private = true;
        tabs[3].space = 2;
        let mut saved = WindowSpaces::default();
        let session = &mut saved.rows[0].session;
        (session.tabs, session.active) = ordinary_tabs(&tabs, 1, Some(3));
        let restored = session_on_close(true, false, true, || saved).unwrap();
        let session = &restored.rows[0].session;
        assert_eq!(
            session.tabs,
            vec![tabs[0].state.clone(), tabs[2].state.clone()]
        );
        assert_eq!(session.active, Some(1));
        assert!(session.closed.is_empty());
        let (mut spaces, live, _) = Spaces::restore(restored);
        let (selected, _, closed) = spaces.take_meta(spaces.active);
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].state, tabs[0].state);
        assert_eq!(live[1].state, tabs[2].state);
        assert_eq!(selected, Some(live[1].id));
        assert!(closed.is_empty());

        for last_tab in [false, true] {
            let mut saved = WindowSpaces::default();
            let session = &mut saved.rows[0].session;
            (session.tabs, session.active) = ordinary_tabs(&tabs[1..2], 1, None);
            session.closed.push(tabs[0].state.clone());
            let restored = session_on_close(true, last_tab, true, || saved).unwrap();
            let session = &restored.rows[0].session;
            assert!(session.tabs.is_empty());
            assert_eq!(session.active, None);
            assert_eq!(session.closed, vec![tabs[0].state.clone()]);
        }
    }

    #[test]
    fn earlier_windows_and_explicit_macos_closes_are_not_restored() {
        for (last, last_tab, restore) in [
            (false, true, true),
            (false, false, true),
            (true, false, false),
        ] {
            assert!(session_on_close(last, last_tab, restore, || unreachable!()).is_none());
        }
        assert!(session_on_close(true, true, false, WindowSpaces::default).is_some());
    }

    #[test]
    fn restore_assigns_unique_runtime_ids_and_keeps_independent_last_selection() {
        let saved = WindowSpaces {
            active_id: 2,
            next_id: 3,
            rows: vec![
                SavedSpace {
                    id: 1,
                    name: "A".into(),
                    session: Session {
                        tabs: vec![SessionTab::default()],
                        active: Some(0),
                        groups: NormalGroups {
                            rows: vec![group(3)],
                            next_id: 11,
                        },
                        ..Default::default()
                    },
                },
                SavedSpace {
                    id: 2,
                    name: "B".into(),
                    session: Session {
                        tabs: vec![SessionTab::default(), SessionTab::default()],
                        active: Some(1),
                        ..Default::default()
                    },
                },
            ],
        };
        let (mut spaces, tabs, next) = Spaces::restore(saved);
        assert_eq!(spaces.next_group_floor(), 11);
        assert_eq!(next, 4);
        assert_eq!(
            tabs.iter().map(|t| (t.id, t.space)).collect::<Vec<_>>(),
            vec![(1, 1), (2, 2), (3, 2)]
        );
        assert_eq!(spaces.take_meta(1).0, Some(1));
        assert_eq!(spaces.take_meta(2).0, Some(3));
    }
}
