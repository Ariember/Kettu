//! Sidebar Bot groups state, validation, wire payloads, and host RPC helpers.
use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

use super::LiveBot;

pub(crate) const MAX_BOT_GROUPS: usize = 100;
pub(crate) const MAX_BOT_GROUP_NAME_CHARS: usize = 100;
pub(crate) const MAX_BOT_GROUP_ID_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct LiveBotGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub order: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct BotGroupsSnapshot {
    #[serde(default)]
    pub groups: Vec<LiveBotGroup>,
    #[serde(default)]
    pub members: HashMap<String, String>,
}

impl BotGroupsSnapshot {
    /// Sanitizes groups and member assignments, mirroring `@shared/bot-groups` `parseBotGroups`.
    pub(crate) fn sanitize(self) -> Self {
        let mut seen = HashSet::new();
        let mut parsed: Vec<(usize, usize, String, String)> = Vec::new();
        for (index, group) in self.groups.into_iter().enumerate() {
            if !valid_group_id(&group.id) || !seen.insert(group.id.clone()) {
                continue;
            }
            let Some(name) = valid_group_name(&group.name) else {
                seen.remove(&group.id);
                continue;
            };
            parsed.push((group.order, index, group.id, name));
            if parsed.len() >= MAX_BOT_GROUPS {
                break;
            }
        }
        parsed.sort_by_key(|(order, index, _, _)| (*order, *index));
        let groups: Vec<LiveBotGroup> = parsed
            .into_iter()
            .enumerate()
            .map(|(order, (_, _, id, name))| LiveBotGroup { id, name, order })
            .collect();
        let valid_ids: HashSet<&str> = groups.iter().map(|g| g.id.as_str()).collect();
        let members: HashMap<String, String> = self
            .members
            .into_iter()
            .filter(|(bot_id, group_id)| {
                !bot_id.is_empty()
                    && valid_group_id(group_id)
                    && valid_ids.contains(group_id.as_str())
            })
            .collect();
        Self { groups, members }
    }
}

pub(crate) enum BotGroupEditor {
    Create {
        assign_bot_id: Option<String>,
        input: Entity<InputState>,
    },
    Rename {
        group_id: String,
        original: String,
        input: Entity<InputState>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BotGroupsPendingKind {
    List,
    Create,
    Rename { id: String },
    Delete { id: String },
    Reorder,
    SetGroup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotGroupsPending {
    pub token: u32,
    pub id: usize,
    pub kind: BotGroupsPendingKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupsResponse {
    #[serde(default)]
    state: BotGroupsSnapshot,
    #[serde(default)]
    supported: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupMutationResponse {
    #[serde(default)]
    state: BotGroupsSnapshot,
}

#[derive(Default)]
pub(crate) struct BotGroupsState {
    pub groups: Vec<LiveBotGroup>,
    pub members: HashMap<String, String>,
    pub supported: bool,
    pub loaded: bool,
    pub collapsed_groups: HashSet<String>,
    pub pending: Option<BotGroupsPending>,
    pub action_error: Option<String>,
    pub menu_group_id: Option<String>,
    pub editor: Option<BotGroupEditor>,
    pub editor_sub: Option<Subscription>,
    pub refresh_needed: bool,
}

impl BotGroupsState {
    pub(crate) fn has_state(&self) -> bool {
        self.loaded
            || self.supported
            || !self.groups.is_empty()
            || !self.members.is_empty()
            || self.pending.is_some()
            || self.editor.is_some()
            || self.menu_group_id.is_some()
            || self.action_error.is_some()
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| !matches!(p.kind, BotGroupsPendingKind::List))
    }

    pub(crate) fn group_pending(&self, group_id: &str) -> bool {
        self.pending.as_ref().is_some_and(|p| match &p.kind {
            BotGroupsPendingKind::Rename { id } | BotGroupsPendingKind::Delete { id } => {
                id == group_id
            }
            BotGroupsPendingKind::Reorder => true,
            _ => false,
        })
    }

    pub(crate) fn group_id_of(&self, bot_id: &str) -> Option<&str> {
        self.members.get(bot_id).map(String::as_str)
    }

    pub(crate) fn is_collapsed(&self, group_id: &str) -> bool {
        self.collapsed_groups.contains(group_id)
    }

    pub(crate) fn toggle_collapsed(&mut self, group_id: &str) {
        if !self.collapsed_groups.remove(group_id) {
            self.collapsed_groups.insert(group_id.to_owned());
        }
    }

    pub(crate) fn close_editor(&mut self) {
        self.editor = None;
        let _ = self.editor_sub.take();
    }

    pub(crate) fn close_menus(&mut self) {
        self.menu_group_id = None;
    }

    pub(crate) fn clear_pending_for_offline(&mut self) {
        self.pending = None;
        self.menu_group_id = None;
        self.refresh_needed = false;
        self.close_editor();
    }

    pub(crate) fn apply_snapshot(&mut self, snapshot: BotGroupsSnapshot, supported: bool) {
        let clean = snapshot.sanitize();
        self.groups = clean.groups;
        self.members = clean.members;
        self.supported = supported;
        self.loaded = true;
        self.prune_stale_ui();
    }

    pub(crate) fn remove_bot(&mut self, bot_id: &str) {
        self.members.remove(bot_id);
        if let Some(BotGroupEditor::Create { assign_bot_id, .. }) = &mut self.editor
            && assign_bot_id.as_deref() == Some(bot_id)
        {
            *assign_bot_id = None;
        }
    }

    pub(crate) fn prune_stale_ui(&mut self) {
        let valid_ids: HashSet<&str> = self.groups.iter().map(|g| g.id.as_str()).collect();
        self.collapsed_groups
            .retain(|id| valid_ids.contains(id.as_str()));
        if self
            .menu_group_id
            .as_deref()
            .is_some_and(|id| !valid_ids.contains(id))
        {
            self.menu_group_id = None;
        }
        let close_rename = matches!(
            &self.editor,
            Some(BotGroupEditor::Rename { group_id, .. })
                if !valid_ids.contains(group_id.as_str())
        );
        if close_rename || !self.supported {
            self.close_editor();
        }
    }

    /// Partitions sorted Bots into ordered groups (including empty groups) followed by ungrouped Bots.
    pub(crate) fn partition_bots<'a>(
        &self,
        bots: &[&'a LiveBot],
    ) -> (Vec<(&LiveBotGroup, Vec<&'a LiveBot>)>, Vec<&'a LiveBot>) {
        if !self.supported || self.groups.is_empty() {
            return (Vec::new(), bots.to_vec());
        }
        let mut grouped: Vec<(&LiveBotGroup, Vec<&'a LiveBot>)> =
            self.groups.iter().map(|g| (g, Vec::new())).collect();
        let index_by_id: HashMap<&str, usize> = self
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.as_str(), i))
            .collect();
        let mut ungrouped = Vec::new();
        for &bot in bots {
            if let Some(group_id) = self.members.get(&bot.id)
                && let Some(&idx) = index_by_id.get(group_id.as_str())
            {
                grouped[idx].1.push(bot);
            } else {
                ungrouped.push(bot);
            }
        }
        (grouped, ungrouped)
    }

    /// Handles a reply to a pending Bot groups request. Returns `Some(true)` if handled.
    pub(crate) fn apply_pending_response(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
    ) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        if pending.id != id || pending.token != token {
            return false;
        }
        let pending = self.pending.take().expect("checked above");
        match pending.kind {
            BotGroupsPendingKind::List => match result {
                Ok(value) => match serde_json::from_value::<GroupsResponse>(value.clone()) {
                    Ok(parsed) => {
                        self.apply_snapshot(parsed.state, parsed.supported);
                        self.action_error = None;
                        self.refresh_needed = false;
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                    }
                },
                Err(code) => {
                    if code == "unsupported_op" {
                        self.apply_snapshot(BotGroupsSnapshot::default(), false);
                        self.action_error = None;
                    } else {
                        self.action_error = Some(code.clone());
                    }
                }
            },
            BotGroupsPendingKind::Create
            | BotGroupsPendingKind::Rename { .. }
            | BotGroupsPendingKind::Delete { .. }
            | BotGroupsPendingKind::Reorder
            | BotGroupsPendingKind::SetGroup => {
                let close_editor = matches!(
                    pending.kind,
                    BotGroupsPendingKind::Create | BotGroupsPendingKind::Rename { .. }
                );
                let close_menu = matches!(pending.kind, BotGroupsPendingKind::Delete { .. });
                match result {
                    Ok(value) => {
                        match serde_json::from_value::<GroupMutationResponse>(value.clone()) {
                            Ok(parsed) => {
                                self.apply_snapshot(parsed.state, true);
                                if close_editor {
                                    self.close_editor();
                                }
                                if close_menu {
                                    self.menu_group_id = None;
                                }
                                self.action_error = None;
                            }
                            Err(_) => {
                                self.action_error = Some("invalid_response".into());
                            }
                        }
                    }
                    Err(code) => {
                        if code == "unsupported_op" {
                            self.apply_snapshot(BotGroupsSnapshot::default(), false);
                            self.action_error = None;
                        } else {
                            if matches!(code.as_str(), "not_found" | "conflict") {
                                self.refresh_needed = true;
                            }
                            self.action_error = Some(code.clone());
                        }
                    }
                }
            }
        }
        true
    }
}

pub(crate) fn valid_group_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_BOT_GROUP_ID_CHARS
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub(crate) fn valid_group_name(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_BOT_GROUP_NAME_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn bot_group_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "not_found" => t.tr(
            "That Bot group no longer exists. Refreshing groups.",
            "该 Bot 分组已不存在，正在刷新分组。",
        ),
        "conflict" => t.tr(
            "Bot groups changed while saving. Refreshing latest state.",
            "保存期间 Bot 分组已变化，正在同步最新状态。",
        ),
        "invalid_request" => t.tr(
            "Check the group name and try again.",
            "请检查分组名称后重试。",
        ),
        "operation_restricted" => t.tr(
            "This Bot group action is unavailable right now.",
            "当前状态下无法执行此 Bot 分组操作。",
        ),
        "unsupported_op" => t.tr(
            "This host does not support Bot groups.",
            "此主机暂不支持 Bot 分组。",
        ),
        _ => t.tr("Could not update Bot groups.", "未能更新 Bot 分组。"),
    }
}

pub(crate) fn list_groups_payload() -> Value {
    json!({ "action": "groups" })
}

pub(crate) fn create_group_payload(
    name: &str,
    bot_ids: Option<&[String]>,
) -> Result<Value, &'static str> {
    let clean = valid_group_name(name).ok_or("invalid_request")?;
    if let Some(ids) = bot_ids {
        if ids
            .iter()
            .any(|id| id.is_empty() || id.chars().any(char::is_control))
        {
            return Err("invalid_request");
        }
        Ok(json!({ "action": "createGroup", "name": clean, "botIds": ids }))
    } else {
        Ok(json!({ "action": "createGroup", "name": clean }))
    }
}

pub(crate) fn rename_group_payload(id: &str, name: &str) -> Result<Value, &'static str> {
    if !valid_group_id(id) {
        return Err("invalid_request");
    }
    let clean = valid_group_name(name).ok_or("invalid_request")?;
    Ok(json!({ "action": "renameGroup", "id": id, "name": clean }))
}

pub(crate) fn delete_group_payload(id: &str) -> Result<Value, &'static str> {
    if !valid_group_id(id) {
        return Err("invalid_request");
    }
    Ok(json!({ "action": "deleteGroup", "id": id }))
}

pub(crate) fn reorder_groups_payload(ids: &[String]) -> Result<Value, &'static str> {
    if ids.is_empty() || ids.len() > MAX_BOT_GROUPS {
        return Err("invalid_request");
    }
    let mut seen = HashSet::new();
    for id in ids {
        if !valid_group_id(id) || !seen.insert(id.as_str()) {
            return Err("invalid_request");
        }
    }
    Ok(json!({ "action": "reorderGroups", "ids": ids }))
}

pub(crate) fn set_group_payload(
    bot_id: &str,
    group_id: Option<&str>,
) -> Result<Value, &'static str> {
    if bot_id.is_empty() || bot_id.chars().any(char::is_control) {
        return Err("invalid_request");
    }
    if let Some(gid) = group_id
        && !valid_group_id(gid)
    {
        return Err("invalid_request");
    }
    Ok(json!({ "action": "setGroup", "botId": bot_id, "groupId": group_id }))
}

impl Workbench {
    pub(crate) fn request_bot_groups(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.bot_groups.pending.is_some()
        {
            return;
        }
        let id = self.active;
        self.live_bots.bot_groups.refresh_needed = false;
        if let Some(token) = self.send_service("bots", id, list_groups_payload(), cx) {
            self.live_bots.bot_groups.pending = Some(BotGroupsPending {
                token,
                id,
                kind: BotGroupsPendingKind::List,
            });
            cx.notify();
        }
    }

    pub(crate) fn create_bot_group(
        &mut self,
        name: &str,
        bot_ids: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_bots.bot_groups.supported
            || self.live_bots.bot_groups.is_mutating()
        {
            return;
        }
        let payload = match create_group_payload(name, bot_ids.as_deref()) {
            Ok(p) => p,
            Err(code) => {
                self.live_bots.bot_groups.action_error = Some(code.into());
                cx.notify();
                return;
            }
        };
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.bot_groups.action_error = None;
            self.live_bots.bot_groups.pending = Some(BotGroupsPending {
                token,
                id,
                kind: BotGroupsPendingKind::Create,
            });
            cx.notify();
        }
    }

    pub(crate) fn rename_bot_group(&mut self, group_id: &str, name: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_bots.bot_groups.supported
            || self.live_bots.bot_groups.is_mutating()
        {
            return;
        }
        let payload = match rename_group_payload(group_id, name) {
            Ok(p) => p,
            Err(code) => {
                self.live_bots.bot_groups.action_error = Some(code.into());
                cx.notify();
                return;
            }
        };
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.bot_groups.action_error = None;
            self.live_bots.bot_groups.pending = Some(BotGroupsPending {
                token,
                id,
                kind: BotGroupsPendingKind::Rename {
                    id: group_id.to_owned(),
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn delete_bot_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_bots.bot_groups.supported
            || self.live_bots.bot_groups.is_mutating()
        {
            return;
        }
        let payload = match delete_group_payload(group_id) {
            Ok(p) => p,
            Err(code) => {
                self.live_bots.bot_groups.action_error = Some(code.into());
                cx.notify();
                return;
            }
        };
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.bot_groups.action_error = None;
            self.live_bots.bot_groups.menu_group_id = None;
            self.live_bots.bot_groups.pending = Some(BotGroupsPending {
                token,
                id,
                kind: BotGroupsPendingKind::Delete {
                    id: group_id.to_owned(),
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn reorder_bot_groups(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_bots.bot_groups.supported
            || self.live_bots.bot_groups.is_mutating()
        {
            return;
        }
        let payload = match reorder_groups_payload(&ids) {
            Ok(p) => p,
            Err(code) => {
                self.live_bots.bot_groups.action_error = Some(code.into());
                cx.notify();
                return;
            }
        };
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.bot_groups.action_error = None;
            self.live_bots.bot_groups.menu_group_id = None;
            self.live_bots.bot_groups.pending = Some(BotGroupsPending {
                token,
                id,
                kind: BotGroupsPendingKind::Reorder,
            });
            cx.notify();
        }
    }

    pub(crate) fn set_bot_group(
        &mut self,
        bot_id: &str,
        group_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_bots.bot_groups.supported
            || self.live_bots.bot_groups.is_mutating()
        {
            return;
        }
        let payload = match set_group_payload(bot_id, group_id) {
            Ok(p) => p,
            Err(code) => {
                self.live_bots.bot_groups.action_error = Some(code.into());
                cx.notify();
                return;
            }
        };
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.bot_groups.action_error = None;
            self.live_bots.bot_groups.pending = Some(BotGroupsPending {
                token,
                id,
                kind: BotGroupsPendingKind::SetGroup,
            });
            cx.notify();
        }
    }

    fn bind_bot_group_editor(
        &mut self,
        initial: String,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let entity = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(placeholder);
            input.set_value(initial, window, cx);
            input
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_bot_group_editor(cx);
                }
                _ => {}
            },
        );
        entity.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.live_bots.bot_groups.editor_sub = Some(sub);
        entity
    }

    pub(crate) fn open_create_bot_group_editor(
        &mut self,
        assign_bot_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        self.live_bots.sidebar_menu_bot = None;
        self.live_bots.sidebar_menu_chat = None;
        self.live_bots.bot_groups.close_menus();
        let ph = self.theme.tr("Group name", "分组名称");
        let input = self.bind_bot_group_editor(String::new(), ph, window, cx);
        self.live_bots.bot_groups.editor = Some(BotGroupEditor::Create {
            assign_bot_id,
            input,
        });
        cx.notify();
    }

    pub(crate) fn open_rename_bot_group_editor(
        &mut self,
        group_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        self.live_bots.sidebar_menu_bot = None;
        self.live_bots.sidebar_menu_chat = None;
        self.live_bots.bot_groups.close_menus();
        let ph = self.theme.tr("Group name", "分组名称");
        let input = self.bind_bot_group_editor(current_name.clone(), ph, window, cx);
        self.live_bots.bot_groups.editor = Some(BotGroupEditor::Rename {
            group_id,
            original: current_name,
            input,
        });
        cx.notify();
    }

    pub(crate) fn submit_bot_group_editor(&mut self, cx: &mut Context<Self>) {
        if self.live_bots.bot_groups.is_mutating() {
            return;
        }
        let action = match &self.live_bots.bot_groups.editor {
            Some(BotGroupEditor::Create {
                assign_bot_id,
                input,
            }) => {
                let value = input.read(cx).value().to_string();
                (0u8, String::new(), assign_bot_id.clone(), value)
            }
            Some(BotGroupEditor::Rename {
                group_id,
                original,
                input,
            }) => {
                let value = input.read(cx).value().to_string();
                if valid_group_name(&value).as_deref() == Some(original.as_str()) {
                    self.live_bots.bot_groups.close_editor();
                    cx.notify();
                    return;
                }
                (1u8, group_id.clone(), None, value)
            }
            None => return,
        };
        match action {
            (0, _, assign_bot_id, value) => {
                let bot_ids = assign_bot_id.map(|id| vec![id]);
                self.create_bot_group(&value, bot_ids, cx);
            }
            (1, group_id, _, value) => {
                self.rename_bot_group(&group_id, &value, cx);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots_live::{ApplyOutcome, LiveBot, State};

    fn make_bot(id: &str, name: &str) -> LiveBot {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "handle": id,
            "agentId": "codex"
        }))
        .expect("bot fixture")
    }

    #[test]
    fn snapshot_deserialization_and_sanitization_drops_invalid_and_orphans() {
        let raw: BotGroupsSnapshot = serde_json::from_value(json!({
            "groups": [
                { "id": "grp_b", "name": "Beta", "order": 4 },
                { "id": "bad id", "name": "Bad", "order": 0 },
                { "id": "grp_a", "name": "  Alpha  ", "order": 1 },
                { "id": "grp_a", "name": "Duplicate", "order": 2 },
                { "id": "grp_empty_name", "name": "   ", "order": 3 }
            ],
            "members": {
                "bot_1": "grp_a",
                "bot_2": "grp_missing",
                "": "grp_a"
            }
        }))
        .expect("deserialize snapshot");
        let clean = raw.sanitize();
        assert_eq!(
            clean.groups,
            vec![
                LiveBotGroup {
                    id: "grp_a".into(),
                    name: "Alpha".into(),
                    order: 0,
                },
                LiveBotGroup {
                    id: "grp_b".into(),
                    name: "Beta".into(),
                    order: 1,
                },
            ]
        );
        assert_eq!(clean.members.len(), 1);
        assert_eq!(
            clean.members.get("bot_1").map(String::as_str),
            Some("grp_a")
        );
    }

    #[test]
    fn list_response_loads_groups_and_handles_unsupported_host_fallback() {
        let mut state = State::default();
        state.set_list_pending_for_test(0, 1);
        assert_eq!(
            state.apply_response_for_test(
                0,
                1,
                Ok(json!({
                    "bots": [
                        { "id": "bot_1", "name": "One", "handle": "one", "agentId": "codex" }
                    ],
                    "botGroups": {
                        "groups": [{ "id": "grp_ops", "name": "Ops", "order": 0 }],
                        "members": { "bot_1": "grp_ops" }
                    },
                    "botGroupsSupported": true
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bot_groups.supported);
        assert!(state.bot_groups.loaded);
        assert_eq!(state.bot_groups.groups.len(), 1);
        assert_eq!(state.bot_groups.group_id_of("bot_1"), Some("grp_ops"));

        // Older remote host returns botGroupsSupported: false.
        state.set_list_pending_for_test(0, 2);
        assert_eq!(
            state.apply_response_for_test(
                0,
                2,
                Ok(json!({
                    "bots": [
                        { "id": "bot_1", "name": "One", "handle": "one", "agentId": "codex" }
                    ],
                    "botGroups": { "groups": [], "members": {} },
                    "botGroupsSupported": false
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(!state.bot_groups.supported);
        assert!(state.bot_groups.groups.is_empty());
        assert!(state.bot_groups.members.is_empty());
    }

    #[test]
    fn push_event_updates_groups_and_prunes_stale_collapsed_state() {
        let mut state = State::default();
        state.set_list_pending_for_test(0, 1);
        let _ = state.apply_response_for_test(0, 1, Ok(json!({ "bots": [] })));

        assert_eq!(
            state.apply_response_for_test(
                0,
                0,
                Ok(json!({
                    "event": "botGroupsChanged",
                    "state": {
                        "groups": [
                            { "id": "grp_a", "name": "Ops", "order": 0 },
                            { "id": "grp_b", "name": "QA", "order": 1 }
                        ],
                        "members": { "bot_1": "grp_a" }
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bot_groups.supported);
        state.bot_groups.toggle_collapsed("grp_a");
        state.bot_groups.toggle_collapsed("grp_b");
        assert!(state.bot_groups.is_collapsed("grp_a"));
        assert!(state.bot_groups.is_collapsed("grp_b"));

        // Push removes grp_b: its collapsed flag is pruned while grp_a stays collapsed.
        assert_eq!(
            state.apply_response_for_test(
                0,
                0,
                Ok(json!({
                    "event": "botGroupsChanged",
                    "state": {
                        "groups": [{ "id": "grp_a", "name": "Ops", "order": 0 }],
                        "members": {}
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bot_groups.is_collapsed("grp_a"));
        assert!(!state.bot_groups.is_collapsed("grp_b"));
        state.bot_groups.toggle_collapsed("grp_a");
        assert!(!state.bot_groups.is_collapsed("grp_a"));
    }

    #[test]
    fn request_payloads_and_mutation_responses_update_state() {
        assert_eq!(list_groups_payload(), json!({ "action": "groups" }));
        assert_eq!(
            create_group_payload("  Ops  ", Some(&["bot_1".into()])),
            Ok(json!({ "action": "createGroup", "name": "Ops", "botIds": ["bot_1"] }))
        );
        assert_eq!(
            create_group_payload("Empty", None),
            Ok(json!({ "action": "createGroup", "name": "Empty" }))
        );
        assert!(create_group_payload("   ", None).is_err());
        assert_eq!(
            rename_group_payload("grp_1", "  Infra "),
            Ok(json!({ "action": "renameGroup", "id": "grp_1", "name": "Infra" }))
        );
        assert!(rename_group_payload("bad id", "Infra").is_err());
        assert_eq!(
            delete_group_payload("grp_1"),
            Ok(json!({ "action": "deleteGroup", "id": "grp_1" }))
        );
        assert_eq!(
            reorder_groups_payload(&["grp_2".into(), "grp_1".into()]),
            Ok(json!({ "action": "reorderGroups", "ids": ["grp_2", "grp_1"] }))
        );
        assert!(reorder_groups_payload(&[]).is_err());
        assert!(reorder_groups_payload(&["grp_1".into(), "grp_1".into()]).is_err());
        assert_eq!(
            set_group_payload("bot_1", Some("grp_1")),
            Ok(json!({ "action": "setGroup", "botId": "bot_1", "groupId": "grp_1" }))
        );
        assert_eq!(
            set_group_payload("bot_1", None),
            Ok(json!({ "action": "setGroup", "botId": "bot_1", "groupId": null }))
        );

        let mut state = State::default();
        // List groups reply.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 10,
            id: 0,
            kind: BotGroupsPendingKind::List,
        });
        assert_eq!(
            state.apply_response_for_test(
                0,
                10,
                Ok(json!({
                    "action": "groups",
                    "state": { "groups": [], "members": {} },
                    "supported": true
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bot_groups.supported);

        // Create group reply.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 11,
            id: 0,
            kind: BotGroupsPendingKind::Create,
        });
        assert_eq!(
            state.apply_response_for_test(
                0,
                11,
                Ok(json!({
                    "action": "createGroup",
                    "group": { "id": "grp_1", "name": "Ops", "order": 0 },
                    "state": {
                        "groups": [{ "id": "grp_1", "name": "Ops", "order": 0 }],
                        "members": { "bot_1": "grp_1" }
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bot_groups.groups.len(), 1);
        assert_eq!(state.bot_groups.group_id_of("bot_1"), Some("grp_1"));

        // Rename group reply.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 12,
            id: 0,
            kind: BotGroupsPendingKind::Rename { id: "grp_1".into() },
        });
        let _ = state.apply_response_for_test(
            0,
            12,
            Ok(json!({
                "action": "renameGroup",
                "group": { "id": "grp_1", "name": "Infra", "order": 0 },
                "state": {
                    "groups": [{ "id": "grp_1", "name": "Infra", "order": 0 }],
                    "members": { "bot_1": "grp_1" }
                }
            })),
        );
        assert_eq!(state.bot_groups.groups[0].name, "Infra");

        // Reorder groups reply.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 13,
            id: 0,
            kind: BotGroupsPendingKind::Reorder,
        });
        let _ = state.apply_response_for_test(
            0,
            13,
            Ok(json!({
                "action": "reorderGroups",
                "groups": [
                    { "id": "grp_2", "name": "QA", "order": 0 },
                    { "id": "grp_1", "name": "Infra", "order": 1 }
                ],
                "state": {
                    "groups": [
                        { "id": "grp_2", "name": "QA", "order": 0 },
                        { "id": "grp_1", "name": "Infra", "order": 1 }
                    ],
                    "members": { "bot_1": "grp_1" }
                }
            })),
        );
        assert_eq!(state.bot_groups.groups[0].id, "grp_2");
        assert_eq!(state.bot_groups.groups[1].id, "grp_1");

        // Set group reply.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 14,
            id: 0,
            kind: BotGroupsPendingKind::SetGroup,
        });
        let _ = state.apply_response_for_test(
            0,
            14,
            Ok(json!({
                "action": "setGroup",
                "botId": "bot_1",
                "groupId": null,
                "state": {
                    "groups": [
                        { "id": "grp_2", "name": "QA", "order": 0 },
                        { "id": "grp_1", "name": "Infra", "order": 1 }
                    ],
                    "members": {}
                }
            })),
        );
        assert_eq!(state.bot_groups.group_id_of("bot_1"), None);

        // Delete group reply.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 15,
            id: 0,
            kind: BotGroupsPendingKind::Delete { id: "grp_1".into() },
        });
        let _ = state.apply_response_for_test(
            0,
            15,
            Ok(json!({
                "action": "deleteGroup",
                "id": "grp_1",
                "state": {
                    "groups": [{ "id": "grp_2", "name": "QA", "order": 0 }],
                    "members": {}
                }
            })),
        );
        assert_eq!(state.bot_groups.groups.len(), 1);
        assert_eq!(state.bot_groups.groups[0].id, "grp_2");

        // Unsupported host error disables bot_groups gracefully without error banner.
        state.bot_groups.pending = Some(BotGroupsPending {
            token: 16,
            id: 0,
            kind: BotGroupsPendingKind::List,
        });
        let _ = state.apply_response_for_test(0, 16, Err("unsupported_op".into()));
        assert!(!state.bot_groups.supported);
        assert!(state.bot_groups.action_error.is_none());
    }

    #[test]
    fn partition_bots_keeps_empty_groups_and_ungrouped_bots() {
        let mut groups_state = BotGroupsState::default();
        groups_state.apply_snapshot(
            BotGroupsSnapshot {
                groups: vec![
                    LiveBotGroup {
                        id: "grp_empty".into(),
                        name: "Empty".into(),
                        order: 0,
                    },
                    LiveBotGroup {
                        id: "grp_ops".into(),
                        name: "Ops".into(),
                        order: 1,
                    },
                ],
                members: HashMap::from([("bot_2".into(), "grp_ops".into())]),
            },
            true,
        );
        let b1 = make_bot("bot_1", "Alpha");
        let b2 = make_bot("bot_2", "Beta");
        let b3 = make_bot("bot_3", "Gamma");
        let (grouped, ungrouped) = groups_state.partition_bots(&[&b1, &b2, &b3]);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].0.id, "grp_empty");
        assert!(grouped[0].1.is_empty());
        assert_eq!(grouped[1].0.id, "grp_ops");
        assert_eq!(grouped[1].1.len(), 1);
        assert_eq!(grouped[1].1[0].id, "bot_2");
        assert_eq!(ungrouped.len(), 2);
        assert_eq!(ungrouped[0].id, "bot_1");
        assert_eq!(ungrouped[1].id, "bot_3");
    }
}
