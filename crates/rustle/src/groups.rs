//! Strict Shell-only group commands. Group changes move whole tabs, never views.
use super::{Tab, canonical_tab_id};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;

pub(crate) const MAX_GROUPS: usize = 128;
pub(crate) const FIRST_PRIVATE: u64 = 1 << 63;
// The highest signed SQLite ID is the normal allocator's exhausted sentinel.
pub(crate) const NORMAL_END: u64 = FIRST_PRIVATE - 1;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Color {
    Blue,
    Teal,
    Green,
    Amber,
    Rose,
    Violet,
}

impl Color {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Teal => "teal",
            Self::Green => "green",
            Self::Amber => "amber",
            Self::Rose => "rose",
            Self::Violet => "violet",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "blue" => Some(Self::Blue),
            "teal" => Some(Self::Teal),
            "green" => Some(Self::Green),
            "amber" => Some(Self::Amber),
            "rose" => Some(Self::Rose),
            "violet" => Some(Self::Violet),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub id: u64,
    pub name: String,
    pub color: Color,
    pub collapsed: bool,
}

impl Group {
    pub(crate) fn private(&self) -> bool {
        self.id >= FIRST_PRIVATE
    }
}

pub(crate) fn group_name(raw: &str) -> Option<String> {
    if raw.chars().any(|c| {
        c.is_control()
            || matches!(c,
                '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    }) {
        return None;
    }
    let name = raw.trim();
    (1..=48)
        .contains(&name.chars().count())
        .then(|| name.to_owned())
}

#[derive(Clone)]
pub(crate) struct Groups {
    pub rows: Vec<Group>,
    pub next_normal: u64,
    next_private: u64,
}

impl Groups {
    pub(crate) fn new(mut rows: Vec<Group>, next_normal: u64) -> Self {
        rows.sort_by_key(|group| group.id);
        Self {
            rows,
            next_normal: next_normal.max(1),
            next_private: FIRST_PRIVATE,
        }
    }

    pub(crate) fn current(&self, private: bool) -> impl Iterator<Item = &Group> {
        self.rows.iter().filter(move |g| g.private() == private)
    }

    pub(crate) fn contains(&self, id: u64, private: bool) -> bool {
        self.current(private).any(|g| g.id == id)
    }

    pub(crate) fn replace_normal(&mut self, groups: Vec<Group>, next: u64) {
        self.rows.retain(Group::private);
        self.rows.extend(groups);
        self.next_normal = next;
    }

    pub(crate) fn clear_private(&mut self) {
        self.rows.retain(|g| !g.private());
        // Do not recycle old private identifiers during the process: a queued
        // trusted Shell event could otherwise refer to a different new group.
    }

    fn find(&mut self, id: u64, private: bool) -> Option<&mut Group> {
        self.rows
            .iter_mut()
            .find(|g| g.id == id && g.private() == private)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum GroupAction {
    TabGroup,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Destination {
    Id(String),
    Ungrouped(()),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Position {
    Before,
    After,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum GroupCommand {
    Create {
        v: u8,
        action: GroupAction,
        tab_id: String,
        name: String,
        color: Color,
    },
    Update {
        v: u8,
        action: GroupAction,
        group_id: String,
        #[serde(default, deserialize_with = "present")]
        name: Option<String>,
        #[serde(default, deserialize_with = "present")]
        color: Option<Color>,
    },
    Collapse {
        v: u8,
        action: GroupAction,
        group_id: String,
        collapsed: bool,
    },
    Place {
        v: u8,
        action: GroupAction,
        tab_id: String,
        group_id: Destination,
        #[serde(default, deserialize_with = "present")]
        target_id: Option<String>,
        #[serde(default, deserialize_with = "present")]
        position: Option<Position>,
    },
    Remove {
        v: u8,
        action: GroupAction,
        group_id: String,
    },
}

impl GroupCommand {
    pub(crate) fn parse(body: &str) -> Option<Self> {
        // Read the original JSON so duplicate fields also fail validation.
        let request: Self = serde_json::from_str(body).ok()?;
        let v = match &request {
            Self::Create {
                v,
                action: GroupAction::TabGroup,
                ..
            }
            | Self::Update {
                v,
                action: GroupAction::TabGroup,
                ..
            }
            | Self::Collapse {
                v,
                action: GroupAction::TabGroup,
                ..
            }
            | Self::Place {
                v,
                action: GroupAction::TabGroup,
                ..
            }
            | Self::Remove {
                v,
                action: GroupAction::TabGroup,
                ..
            } => *v,
        };
        (v == 1).then_some(request)
    }

    #[cfg(test)]
    pub(crate) fn apply(self, groups: &mut Groups, tabs: &mut Vec<Tab>, private: bool) -> bool {
        self.apply_in_space(groups, tabs, private, crate::storage::DEFAULT_SPACE)
    }

    pub(crate) fn apply_in_space(
        self,
        groups: &mut Groups,
        tabs: &mut Vec<Tab>,
        private: bool,
        space: u64,
    ) -> bool {
        match self {
            Self::Create {
                tab_id,
                name,
                color,
                ..
            } => {
                let (Some(index), Some(name)) = (
                    eligible_tab(tabs, &tab_id, private, space),
                    group_name(&name),
                ) else {
                    return false;
                };
                if tabs[index].state.group_id.is_some()
                    || groups.current(private).count() >= MAX_GROUPS
                {
                    return false;
                }
                let counter = if private {
                    &mut groups.next_private
                } else {
                    &mut groups.next_normal
                };
                let id = *counter;
                if (!private && id >= NORMAL_END) || id == u64::MAX {
                    return false;
                }
                *counter += 1;
                groups.rows.push(Group {
                    id,
                    name,
                    color,
                    collapsed: false,
                });
                tabs[index].state.group_id = Some(id);
            }
            Self::Update {
                group_id,
                name,
                color,
                ..
            } => {
                let Some(group) =
                    canonical_tab_id(&group_id).and_then(|id| groups.find(id, private))
                else {
                    return false;
                };
                let name = if let Some(raw) = name {
                    let Some(name) = group_name(&raw) else {
                        return false;
                    };
                    Some(name)
                } else {
                    None
                };
                if name.as_ref().is_none_or(|n| *n == group.name)
                    && color.is_none_or(|c| c == group.color)
                {
                    return false;
                }
                if let Some(name) = name {
                    group.name = name;
                }
                if let Some(color) = color {
                    group.color = color;
                }
            }
            Self::Collapse {
                group_id,
                collapsed,
                ..
            } => {
                let Some(g) = canonical_tab_id(&group_id).and_then(|id| groups.find(id, private))
                else {
                    return false;
                };
                if g.collapsed == collapsed {
                    return false;
                }
                g.collapsed = collapsed;
            }
            Self::Place {
                tab_id,
                group_id,
                target_id,
                position,
                ..
            } => {
                let Some(from) = eligible_tab(tabs, &tab_id, private, space) else {
                    return false;
                };
                let dest_group = match group_id {
                    Destination::Ungrouped(()) => None,
                    Destination::Id(raw) => {
                        let Some(id) =
                            canonical_tab_id(&raw).filter(|&id| groups.contains(id, private))
                        else {
                            return false;
                        };
                        Some(id)
                    }
                };
                let source_group = tabs[from].state.group_id;
                // Compute against the original order; adjust one slot for the
                // source removal. All checks happen before touching the live vector.
                let slot = match (target_id, position) {
                    (Some(anchor), Some(side)) => {
                        let Some(target) = eligible_tab(tabs, &anchor, private, space) else {
                            return false;
                        };
                        if target == from || tabs[target].state.group_id != dest_group {
                            return false;
                        }
                        target + usize::from(matches!(side, Position::After))
                    }
                    (None, None) => match dest_group.or(source_group) {
                        Some(id) => end_of_group(tabs, id, private, space)
                            .unwrap_or_else(|| end_of_lane(tabs, private, space)),
                        None => return false,
                    },
                    _ => return false,
                };
                let to = slot - usize::from(from < slot);
                if to == from && source_group == dest_group {
                    return false;
                }
                let mut tab = tabs.remove(from);
                tab.state.group_id = dest_group;
                tabs.insert(to, tab);
            }
            Self::Remove { group_id, .. } => {
                let Some(id) =
                    canonical_tab_id(&group_id).filter(|&id| groups.contains(id, private))
                else {
                    return false;
                };
                groups.rows.retain(|g| g.id != id);
                for tab in tabs
                    .iter_mut()
                    .filter(|t| t.private == private && (private || t.space == space))
                {
                    if tab.state.group_id == Some(id) {
                        tab.state.group_id = None;
                    }
                }
            }
        }
        true
    }
}

fn eligible_tab(tabs: &[Tab], raw: &str, private: bool, space: u64) -> Option<usize> {
    let id = canonical_tab_id(raw)?;
    tabs.iter().position(|t| {
        t.id == id && t.private == private && (private || t.space == space) && !t.state.pinned
    })
}

fn end_of_lane(tabs: &[Tab], private: bool, space: u64) -> usize {
    if private {
        return tabs.len();
    }
    tabs.iter()
        .rposition(|t| !t.private && t.space == space)
        .map_or(tabs.len(), |i| i + 1)
}

pub(crate) fn end_of_group(tabs: &[Tab], id: u64, private: bool, space: u64) -> Option<usize> {
    tabs.iter()
        .rposition(|t| {
            t.state.group_id == Some(id) && t.private == private && (private || t.space == space)
        })
        .map(|index| index + 1)
}

/// Preserve tab and active ordinal order even if corrupted storage splits a
/// group: keep the first run and detach later fragments, never reorder them.
pub(crate) fn contiguous_memberships<'a>(items: impl Iterator<Item = &'a mut Option<u64>>) {
    let mut seen = HashSet::new();
    let mut current = None;
    for group in items {
        if *group != current {
            current = *group;
            if let Some(id) = current
                && !seen.insert(id)
            {
                current = None;
                *group = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{storage::SessionTab, tabs::TabMove};
    use serde_json::{Value, json};

    fn tab(id: u64, private: bool, pinned: bool) -> Tab {
        let mut tab = Tab::new(
            id,
            SessionTab {
                pinned,
                ..SessionTab::default()
            },
        );
        tab.private = private;
        tab.generation = id + 100;
        tab
    }

    fn wire(mut request: Value) -> String {
        request["v"] = json!(1);
        request["action"] = json!("tabGroup");
        request.to_string()
    }

    fn command(groups: &mut Groups, tabs: &mut Vec<Tab>, private: bool, request: Value) -> bool {
        GroupCommand::parse(&wire(request)).is_some_and(|op| op.apply(groups, tabs, private))
    }

    fn visible(tabs: &[Tab]) -> Vec<(u64, Option<u64>)> {
        tabs.iter()
            .map(|t| {
                assert_eq!(t.generation, t.id + 100);
                (t.id, t.state.group_id)
            })
            .collect()
    }

    #[test]
    fn group_creation_placement_extract_remove_keep_runs_and_renderer_keys() {
        let mut groups = Groups::new(Vec::new(), 1);
        let mut tabs = vec![
            tab(1, false, true),
            tab(2, false, false),
            tab(3, false, false),
            tab(4, true, false),
            tab(5, false, false),
            tab(6, false, false),
        ];
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"create","tabId":"2","name":"  Первая  ","color":"blue"})
        ));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"create","tabId":"5","name":"Вторая","color":"amber"})
        ));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"3","groupId":"1"})
        ));
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"4","groupId":"2"})
        ));
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"1","groupId":"2"})
        ));
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"6","groupId":"1","targetId":"5","position":"after"})
        ));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"6","groupId":"2","targetId":"5","position":"before"})
        ));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"3","groupId":"2","targetId":"5","position":"after"})
        ));
        assert_eq!(
            visible(&tabs),
            vec![
                (1, None),
                (2, Some(1)),
                (4, None),
                (6, Some(2)),
                (5, Some(2)),
                (3, Some(2))
            ]
        );
        let move_tab = |id, target| {
            TabMove::parse(
                &json!({"v":1,"action":"moveTab","id":id,"targetId":target,"position":"before"})
                    .to_string(),
            )
            .unwrap()
        };
        assert!(move_tab("3", "2").plan(&tabs).is_none());
        move_tab("3", "6").plan(&tabs).unwrap().apply(&mut tabs);
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"2","groupId":null})
        ));
        assert!(groups.contains(1, false)); // Empty until removal.
        assert_eq!(groups.current(false).next().unwrap().name, "Первая");
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"update","groupId":"2","name":"Новая","color":"rose"})
        ));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"collapse","groupId":"2","collapsed":true})
        ));
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"collapse","groupId":"2","collapsed":true})
        ));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"remove","groupId":"2"})
        ));
        assert_eq!(
            visible(&tabs),
            vec![
                (1, None),
                (2, None),
                (4, None),
                (3, None),
                (6, None),
                (5, None)
            ]
        );
        assert!(!groups.contains(2, false));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"5","groupId":"1"})
        ));
        assert_eq!(tabs.last().unwrap().state.group_id, Some(1));
        assert!(command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"create","tabId":"6","name":"Третья","color":"violet"})
        ));
        assert!(groups.contains(3, false)); // Removed group never recycled.
    }

    #[test]
    fn scope_can_neither_name_nor_mutate_another_modes_group() {
        let mut groups = Groups::new(Vec::new(), 1);
        let mut tabs = vec![
            tab(1, false, false),
            tab(2, true, false),
            tab(3, true, false),
        ];
        assert!(command(
            &mut groups,
            &mut tabs,
            true,
            json!({"op":"create","tabId":"2","name":"Ephemeral","color":"teal"})
        ));
        let private_id = FIRST_PRIVATE.to_string();
        assert!(groups.current(false).next().is_none());
        assert_eq!(groups.next_normal, 1);
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"update","groupId":private_id,"name":"Leak"})
        ));
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"1","groupId":private_id})
        ));
        tabs.retain(|t| !t.private);
        groups.clear_private();
        assert!(groups.rows.is_empty());
        tabs.push(tab(4, true, false));
        assert!(command(
            &mut groups,
            &mut tabs,
            true,
            json!({"op":"create","tabId":"4","name":"New ephemeral","color":"green"})
        ));
        assert!(!groups.contains(FIRST_PRIVATE, true));
        assert!(groups.contains(FIRST_PRIVATE + 1, true));
        assert_eq!(groups.next_normal, 1);
    }

    #[test]
    fn parse_validates_exact_wire_and_bad_names_before_changing_state() {
        let mut groups = Groups::new(Vec::new(), 1);
        let mut tabs = vec![tab(1, false, false), tab(2, false, false)];
        for raw in [
            r##"{"v":1,"action":"tabGroup","op":"create","tabId":"1","name":"x","color":"#f00"}"##,
            r#"{"v":1,"action":"tabGroup","op":"create","tabId":"1","name":"x","color":"blue","unexpected":true}"#,
            r#"{"v":1,"action":"tabGroup","op":"collapse","groupId":"1","collapsed":1}"#,
            r#"{"v":1,"action":"tabGroup","op":"place","tabId":"1"}"#,
            r#"{"v":1,"action":"tabGroup","op":"place","tabId":"1","groupId":null,"targetId":null}"#,
            r#"{"v":1,"action":"tabGroup","op":"place","tabId":"1","groupId":null,"position":"above"}"#,
            r#"{"v":1,"action":"tabGroup","op":"update","groupId":"1","name":null}"#,
            r#"{"v":1,"action":"tabGroup","op":"remove","groupId":"1","groupId":"2"}"#,
            r#"{"v":2,"action":"tabGroup","op":"remove","groupId":"1"}"#,
        ] {
            assert!(GroupCommand::parse(raw).is_none(), "{raw}");
        }
        for name in ["", "   ", "bad\n", "a\u{202e}b", &"界".repeat(49)] {
            assert!(!command(
                &mut groups,
                &mut tabs,
                false,
                json!({"op":"create","tabId":"1","name":name,"color":"blue"})
            ));
        }
        for tab_id in ["01", "+1", "0", "١", "999", "18446744073709551616"] {
            assert!(!command(
                &mut groups,
                &mut tabs,
                false,
                json!({"op":"create","tabId":tab_id,"name":"Valid","color":"blue"})
            ));
        }
        assert!(!command(
            &mut groups,
            &mut tabs,
            false,
            json!({"op":"place","tabId":"1","groupId":null,"targetId":"2"})
        ));
        assert!(groups.rows.is_empty());
        assert_eq!(visible(&tabs), vec![(1, None), (2, None)]);
    }
}
