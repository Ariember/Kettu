//! Client-local saved multi-host workspace state, pure scope helpers, and live
//! settings service bridge for Settings › Computers › Workspaces.
//!
//! Workspaces stay strictly local to this client (`settings.json` `hostWorkspaces`)
//! and are driven through the `'settings'` service subdomain (`WorkspacesService`).
mod dialog;
mod view;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};

use gpui::{AppContext as _, Context, Entity, FocusHandle, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{HostConnState, HostItem, StopReason};
use crate::{Workbench, actions::Overlay, settings::SectionId, ui::Theme};

pub(crate) const THIS_COMPUTER_HOST_ID: &str = "this-computer";
pub(crate) const ONLINE_HOSTS_FILTER: &str = "online-hosts";
pub(crate) const WORKSPACE_FILTER_PREFIX: &str = "ws:";
pub(crate) const MAX_HOST_WORKSPACES: usize = 50;
pub(crate) const MAX_HOST_WORKSPACE_NAME_CHARS: usize = 40;
pub(crate) const MAX_HOST_WORKSPACE_ID_CHARS: usize = 64;
pub(crate) const MAX_HOST_WORKSPACE_HOSTS: usize = 200;
pub(crate) const MAX_HOST_WORKSPACE_HOST_ID_CHARS: usize = 128;
pub(crate) const WORKSPACES_ROW_ID: &str = "remote-workspaces";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostWorkspace {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) host_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspacesSnapshot {
    pub(crate) revision: u64,
    #[serde(default)]
    pub(crate) workspaces: Vec<HostWorkspace>,
    #[serde(default)]
    pub(crate) added_id: Option<String>,
    #[serde(default)]
    pub(crate) removed_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PairedHost {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    pub(crate) is_self: bool,
    pub(crate) offline: bool,
    pub(crate) connecting: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceSelection {
    #[allow(dead_code)]
    pub(crate) workspace: HostWorkspace,
    pub(crate) filter: String,
    #[allow(dead_code)]
    pub(crate) member_host_ids: Vec<Option<String>>,
    pub(crate) default_host_id: Option<String>,
}

pub(crate) type SelectWorkspaceCallback =
    Rc<dyn Fn(&mut Workbench, WorkspaceSelection, &mut Window, &mut Context<Workbench>)>;
pub(crate) type ClearWorkspaceCallback =
    Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum RequestKind {
    Load,
    Create,
    Rename { workspace_id: String },
    ToggleMember { workspace_id: String },
    SetMembers { workspace_id: String },
    Reorder,
    Delete { workspace_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingRequest {
    token: u32,
    kind: RequestKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum QueuedMutation {
    Rename {
        workspace_id: String,
        name: String,
    },
    ToggleMember {
        workspace_id: String,
        host_id: String,
        included: bool,
    },
    SetMembers {
        workspace_id: String,
        host_ids: Vec<String>,
    },
    Reorder {
        ids: Vec<String>,
    },
}

pub(super) struct CreateDialog {
    pub(super) focus: FocusHandle,
    previous: Option<FocusHandle>,
    pub(super) name_input: Entity<InputState>,
    _subscription: Subscription,
    pub(super) selected_ids: Vec<String>,
    pub(super) error: Option<String>,
    pub(super) saving: bool,
}

pub(super) struct DeleteDialog {
    pub(super) focus: FocusHandle,
    previous: Option<FocusHandle>,
    pub(super) workspace_id: String,
    pub(super) workspace_name: String,
    pub(super) revision: u64,
    pub(super) error: Option<String>,
    pub(super) saving: bool,
}

pub(super) struct RenameEditor {
    pub(super) workspace_id: String,
    pub(super) before: String,
    pub(super) input: Entity<InputState>,
    _subscription: Subscription,
    pub(super) error: Option<String>,
    pub(super) saving: bool,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<WorkspacesSnapshot>,
    pending: Option<PendingRequest>,
    queue: VecDeque<QueuedMutation>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) active_filter: Option<String>,
    pub(super) expanded_ids: HashSet<String>,
    pub(super) row_errors: HashMap<String, String>,
    pub(super) create_dialog: Option<CreateDialog>,
    pub(super) delete_dialog: Option<DeleteDialog>,
    pub(super) rename_editor: Option<RenameEditor>,
    on_select_workspace: Option<SelectWorkspaceCallback>,
    on_clear_active_workspace: Option<ClearWorkspaceCallback>,
}

impl State {
    pub(crate) fn workspaces(&self) -> &[HostWorkspace] {
        self.snapshot
            .as_ref()
            .map_or(&[], |snap| snap.workspaces.as_slice())
    }

    pub(crate) fn revision(&self) -> Option<u64> {
        self.snapshot.as_ref().map(|snap| snap.revision)
    }

    pub(crate) fn is_loaded(&self) -> bool {
        self.snapshot.is_some()
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    pub(crate) fn pending_token(&self, token: u32) -> bool {
        token != 0 && self.pending.as_ref().is_some_and(|p| p.token == token)
    }

    #[allow(dead_code)]
    pub(crate) fn dialog_open(&self) -> bool {
        self.create_dialog.is_some() || self.delete_dialog.is_some()
    }

    pub(crate) fn workspace(&self, id: &str) -> Option<&HostWorkspace> {
        self.workspaces().iter().find(|ws| ws.id == id)
    }

    pub(crate) fn set_active_filter(&mut self, filter: Option<String>) {
        self.active_filter = filter;
    }

    pub(crate) fn set_select_workspace_callback(
        &mut self,
        cb: impl Fn(&mut Workbench, WorkspaceSelection, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        self.on_select_workspace = Some(Rc::new(cb));
    }

    pub(crate) fn set_clear_active_workspace_callback(
        &mut self,
        cb: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        self.on_clear_active_workspace = Some(Rc::new(cb));
    }

    pub(crate) fn set_expanded(&mut self, id: &str, expanded: bool) {
        if expanded {
            self.expanded_ids.insert(id.to_owned());
        } else {
            self.expanded_ids.remove(id);
        }
    }

    pub(crate) fn toggle_expanded(&mut self, id: &str) {
        if !self.expanded_ids.remove(id) {
            self.expanded_ids.insert(id.to_owned());
        }
    }

    /// Reconciles `active_filter` once workspaces have loaded; returns `true` when cleared.
    pub(crate) fn reconcile_active_filter(&mut self) -> bool {
        if !self.is_loaded() {
            return false;
        }
        let Some(ws_id) = parse_workspace_filter(self.active_filter.as_deref()) else {
            return false;
        };
        if self.workspace(ws_id).is_some() {
            return false;
        }
        self.active_filter = None;
        true
    }

    /// Applies an externally loaded or test-seeded snapshot.
    pub(crate) fn apply_snapshot(&mut self, snapshot: WorkspacesSnapshot) {
        let valid_ids: HashSet<&str> = snapshot.workspaces.iter().map(|w| w.id.as_str()).collect();
        self.expanded_ids
            .retain(|id| valid_ids.contains(id.as_str()));
        self.row_errors
            .retain(|id, _| valid_ids.contains(id.as_str()));
        if let Some(dialog) = &self.delete_dialog
            && (!valid_ids.contains(dialog.workspace_id.as_str())
                || dialog.revision != snapshot.revision)
        {
            self.delete_dialog = None;
        }
        if let Some(edit) = &self.rename_editor
            && !valid_ids.contains(edit.workspace_id.as_str())
        {
            self.rename_editor = None;
        }
        self.snapshot = Some(snapshot);
        self.failed = false;
        self.last_error = None;
        self.reconcile_active_filter();
    }

    fn clear_stale_errors(&mut self) {
        self.last_error = None;
    }
}

pub(crate) fn workspace_filter_of(id: &str) -> String {
    format!("{WORKSPACE_FILTER_PREFIX}{id}")
}

pub(crate) fn parse_workspace_filter(filter: Option<&str>) -> Option<&str> {
    let raw = filter?;
    let id = raw.strip_prefix(WORKSPACE_FILTER_PREFIX)?;
    (!id.is_empty()).then_some(id)
}

pub(crate) fn is_valid_workspace_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_HOST_WORKSPACE_ID_CHARS
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn is_valid_host_id(value: &str) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= MAX_HOST_WORKSPACE_HOST_ID_CHARS
        && value == value.trim()
        && !value
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
}

/// Normalizes user input identically to `@shared/host-workspaces` `normalizeHostWorkspaceName`.
pub(crate) fn normalize_workspace_name(raw: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}') || ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else if !ch.is_control() {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.encode_utf16().count() <= MAX_HOST_WORKSPACE_NAME_CHARS {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    let mut utf16_len = 0;
    for ch in trimmed.chars() {
        let units = ch.len_utf16();
        if utf16_len + units > MAX_HOST_WORKSPACE_NAME_CHARS {
            break;
        }
        out.push(ch);
        utf16_len += units;
    }
    out.trim().to_owned()
}

pub(crate) fn local_platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

/// Builds the paired computer list: this computer first, then paired remotes sorted by name.
pub(crate) fn build_paired_hosts(
    self_name: String,
    local_platform: &str,
    remotes: &[HostItem],
) -> Vec<PairedHost> {
    let mut out = Vec::with_capacity(remotes.len() + 1);
    out.push(PairedHost {
        id: THIS_COMPUTER_HOST_ID.to_owned(),
        name: self_name,
        platform: local_platform.to_owned(),
        is_self: true,
        offline: false,
        connecting: false,
    });
    let mut sorted: Vec<&HostItem> = remotes
        .iter()
        .filter(|host| host.stop_reason != Some(StopReason::OtherAccount))
        .collect();
    sorted.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    for host in sorted {
        out.push(PairedHost {
            id: host.id.clone(),
            name: host.name.clone(),
            platform: host.platform.clone(),
            is_self: false,
            offline: !matches!(
                host.state,
                HostConnState::Online | HostConnState::Connecting
            ),
            connecting: host.state == HostConnState::Connecting,
        });
    }
    out
}

/// Resolves a workspace's currently paired members in the workspace's stored member order.
pub(crate) fn resolved_paired_members<'a>(
    workspace: &HostWorkspace,
    paired_hosts: &'a [PairedHost],
) -> Vec<&'a PairedHost> {
    let by_id: HashMap<&str, &'a PairedHost> =
        paired_hosts.iter().map(|h| (h.id.as_str(), h)).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in &workspace.host_ids {
        if seen.insert(id.as_str())
            && let Some(host) = by_id.get(id.as_str())
        {
            out.push(*host);
        }
    }
    out
}

/// Resolves `WorkspaceSelection` matching upstream `resolveWorkspaceNewSessionScope`.
pub(crate) fn resolve_workspace_selection(
    workspace: &HostWorkspace,
    paired_hosts: &[PairedHost],
) -> Option<WorkspaceSelection> {
    let members = resolved_paired_members(workspace, paired_hosts);
    if members.is_empty() {
        return None;
    }
    let member_host_ids: Vec<Option<String>> = members
        .iter()
        .map(|host| (!host.is_self).then(|| host.id.clone()))
        .collect();
    let includes_self = members.iter().any(|h| h.is_self);
    let default_host_id = if includes_self {
        None
    } else {
        let remotes = || members.iter().filter(|h| !h.is_self);
        remotes()
            .find(|h| !h.offline && !h.connecting)
            .or_else(|| remotes().find(|h| h.connecting))
            .or_else(|| remotes().next())
            .map(|h| h.id.clone())
    };
    Some(WorkspaceSelection {
        workspace: workspace.clone(),
        filter: workspace_filter_of(&workspace.id),
        member_host_ids,
        default_host_id,
    })
}

/// Resolves the visible host ids for sidebar and global pages, matching `@shared/host-workspaces`.
pub(crate) fn resolve_shown_host_ids(
    ordered_all: &[Option<String>],
    online_remote_ids: &HashSet<String>,
    filter: Option<&str>,
    workspaces: &[HostWorkspace],
) -> Vec<Option<String>> {
    let Some(filter) = filter else {
        return ordered_all.to_vec();
    };
    if filter == ONLINE_HOSTS_FILTER {
        return ordered_all
            .iter()
            .filter(|id| match id {
                None => true,
                Some(remote) => online_remote_ids.contains(remote),
            })
            .cloned()
            .collect();
    }
    if let Some(ws_id) = parse_workspace_filter(Some(filter)) {
        let Some(ws) = workspaces.iter().find(|item| item.id == ws_id) else {
            return ordered_all.to_vec();
        };
        let members: HashSet<Option<&str>> = ws
            .host_ids
            .iter()
            .map(|id| (id != THIS_COMPUTER_HOST_ID).then_some(id.as_str()))
            .collect();
        let matched: Vec<Option<String>> = ordered_all
            .iter()
            .filter(|id| members.contains(&id.as_deref()))
            .cloned()
            .collect();
        return if matched.is_empty() {
            ordered_all.to_vec()
        } else {
            matched
        };
    }
    let one: Option<&str> = (filter != THIS_COMPUTER_HOST_ID).then_some(filter);
    if ordered_all.iter().any(|id| id.as_deref() == one) {
        vec![one.map(ToOwned::to_owned)]
    } else {
        ordered_all.to_vec()
    }
}

pub(crate) fn move_item_in_list(items: &[String], id: &str, delta: isize) -> Option<Vec<String>> {
    let index = items.iter().position(|item| item == id)?;
    let target = index.checked_add_signed(delta)?;
    if target >= items.len() {
        return None;
    }
    let mut next = items.to_vec();
    next.swap(index, target);
    Some(next)
}

pub(crate) fn safe_workspace_error(t: Theme, code: &str) -> &'static str {
    match code {
        "invalid_request" | "unexpected_field" => t.setting("hosts.workspaces.invalidName"),
        "not_found" => t.tr(
            "This workspace no longer exists. Refresh to update.",
            "该工作区已不存在，请刷新查看最新列表。",
        ),
        "conflict" => t.tr(
            "Workspaces changed before your action completed. Refresh and try again.",
            "操作完成前工作区列表已发生变化，请刷新后再试。",
        ),
        "operation_restricted" => t.tr(
            "This workspace action is not allowed right now.",
            "当前状态不允许执行此工作区操作。",
        ),
        _ => t.tr("Could not save workspace changes.", "无法保存工作区更改。"),
    }
}

impl Workbench {
    pub(crate) fn set_workspace_select_handler(
        &mut self,
        handler: impl Fn(&mut Workbench, WorkspaceSelection, &mut Window, &mut Context<Workbench>)
        + 'static,
    ) {
        self.live_hosts
            .workspaces
            .set_select_workspace_callback(handler);
    }

    pub(crate) fn set_workspace_clear_handler(
        &mut self,
        handler: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        self.live_hosts
            .workspaces
            .set_clear_active_workspace_callback(handler);
    }

    pub(crate) fn sync_active_workspace_filter(
        &mut self,
        filter: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_hosts.workspaces.set_active_filter(filter);
        self.live_hosts.workspaces.reconcile_active_filter();
        cx.notify();
    }

    pub(crate) fn paired_workspace_hosts(&self) -> Vec<PairedHost> {
        let label = self.current_computer_label();
        let self_name = if label.trim().is_empty() {
            self.theme.setting("hosts.self.label").to_owned()
        } else {
            label
        };
        let remotes = self
            .live_hosts
            .snapshot
            .as_ref()
            .map_or(&[][..], |snap| snap.hosts.as_slice());
        build_paired_hosts(self_name, local_platform_name(), remotes)
    }

    pub(crate) fn active_host_workspace(&self) -> Option<&HostWorkspace> {
        let filter = self.live_hosts.workspaces.active_filter.as_deref();
        let ws_id = parse_workspace_filter(filter)?;
        let ws = self.live_hosts.workspaces.workspace(ws_id)?;
        let paired = self.paired_workspace_hosts();
        (!resolved_paired_members(ws, &paired).is_empty()).then_some(ws)
    }

    #[allow(dead_code)]
    pub(crate) fn host_workspace_by_id(&self, id: &str) -> Option<&HostWorkspace> {
        self.live_hosts.workspaces.workspace(id)
    }

    pub(crate) fn open_host_workspace(
        &mut self,
        workspace_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let paired = self.paired_workspace_hosts();
        let Some(ws) = self.live_hosts.workspaces.workspace(workspace_id).cloned() else {
            return false;
        };
        let Some(selection) = resolve_workspace_selection(&ws, &paired) else {
            return false;
        };
        self.live_hosts.workspaces.active_filter = Some(selection.filter.clone());
        let callback = self.live_hosts.workspaces.on_select_workspace.clone();
        if let Some(cb) = callback {
            cb(self, selection, window, cx);
        } else {
            self.close_settings(window, cx);
        }
        cx.notify();
        true
    }

    /// Opens Settings › Computers scrolled to and flashing the Workspaces card.
    pub(crate) fn open_host_workspaces_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.host_scope = None;
        self.settings.subpage = None;
        self.settings.open_section(SectionId::Hosts);
        self.overlay = Some(Overlay::Settings);
        self.flash_setting(WORKSPACES_ROW_ID, cx);
        if self.services_ready() {
            self.load_host_workspaces(cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Opens Settings › Computers at Workspaces and opens the New workspace dialog.
    pub(crate) fn open_new_host_workspace_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_host_workspaces_settings(window, cx);
        self.open_create_workspace_dialog(window, cx);
    }

    pub(crate) fn load_host_workspaces(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || !self.live_hosts.workspaces.needs_load() {
            return;
        }
        self.send_workspace_request(json!({ "action": "hostWorkspaces" }), RequestKind::Load, cx);
    }

    pub(crate) fn refresh_host_workspaces(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_hosts.workspaces.is_busy() {
            return;
        }
        self.live_hosts.workspaces.failed = false;
        self.live_hosts.workspaces.last_error = None;
        self.send_workspace_request(json!({ "action": "hostWorkspaces" }), RequestKind::Load, cx);
    }

    pub(crate) fn open_create_workspace_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || self.live_hosts.workspaces.create_dialog.is_some()
            || self.live_hosts.workspaces.workspaces().len() >= MAX_HOST_WORKSPACES
        {
            return;
        }
        self.live_hosts.workspaces.delete_dialog = None;
        self.live_hosts.workspaces.rename_editor = None;
        if self.services_ready() && self.live_hosts.workspaces.needs_load() {
            self.load_host_workspaces(cx);
        }
        let ph = self
            .theme
            .setting("hosts.workspaces.namePlaceholder")
            .to_owned();
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let subscription = cx.subscribe_in(
            &name_input,
            window,
            |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    if let Some(dialog) = this.live_hosts.workspaces.create_dialog.as_mut() {
                        dialog.error = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                    this.submit_create_workspace(cx);
                }
                _ => {}
            },
        );
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        name_input.update(cx, |s, cx| s.focus(window, cx));
        self.live_hosts.workspaces.create_dialog = Some(CreateDialog {
            focus,
            previous,
            name_input,
            _subscription: subscription,
            selected_ids: Vec::new(),
            error: None,
            saving: false,
        });
        cx.notify();
    }

    pub(crate) fn close_workspace_dialogs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(dialog) = &self.live_hosts.workspaces.create_dialog {
            if dialog.name_input.read(cx).is_composing() {
                return true;
            }
            if let Some(dialog) = self.live_hosts.workspaces.create_dialog.take() {
                if let Some(prev) = dialog.previous {
                    prev.focus(window, cx);
                }
                cx.notify();
            }
            return true;
        }
        if let Some(dialog) = self.live_hosts.workspaces.delete_dialog.take() {
            if let Some(prev) = dialog.previous {
                prev.focus(window, cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn cancel_workspace_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = &self.live_hosts.workspaces.rename_editor else {
            return false;
        };
        if edit.input.read(cx).is_composing() {
            return true;
        }
        self.live_hosts.workspaces.rename_editor = None;
        window.blur(cx);
        cx.notify();
        true
    }

    pub(super) fn toggle_create_workspace_host(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.workspaces.create_dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        dialog.error = None;
        if let Some(pos) = dialog.selected_ids.iter().position(|id| id == host_id) {
            dialog.selected_ids.remove(pos);
        } else if is_valid_host_id(host_id) && dialog.selected_ids.len() < MAX_HOST_WORKSPACE_HOSTS
        {
            dialog.selected_ids.push(host_id.to_owned());
        }
        cx.notify();
    }

    pub(super) fn reorder_create_workspace_host(
        &mut self,
        host_id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.live_hosts.workspaces.create_dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        if let Some(next) = move_item_in_list(&dialog.selected_ids, host_id, delta) {
            dialog.selected_ids = next;
            dialog.error = None;
            cx.notify();
        }
    }

    pub(super) fn submit_create_workspace(&mut self, cx: &mut Context<Self>) {
        let at_limit = self.live_hosts.workspaces.workspaces().len() >= MAX_HOST_WORKSPACES;
        let busy = self.live_hosts.workspaces.is_busy();
        let invalid_name = self
            .theme
            .setting("hosts.workspaces.invalidName")
            .to_owned();
        let select_one = self
            .theme
            .setting("hosts.workspaces.selectAtLeastOne")
            .to_owned();
        let restricted = safe_workspace_error(self.theme, "operation_restricted").to_owned();

        let Some(dialog) = self.live_hosts.workspaces.create_dialog.as_mut() else {
            return;
        };
        if dialog.saving || dialog.name_input.read(cx).is_composing() {
            return;
        }
        let raw_name = dialog.name_input.read(cx).value().to_string();
        let name = normalize_workspace_name(&raw_name);
        if name.is_empty() {
            dialog.error = Some(invalid_name);
            cx.notify();
            return;
        }
        if dialog.selected_ids.is_empty() {
            dialog.error = Some(select_one);
            cx.notify();
            return;
        }
        if at_limit {
            dialog.error = Some(restricted);
            cx.notify();
            return;
        }
        if busy {
            return;
        }
        let host_ids = dialog.selected_ids.clone();
        dialog.error = None;
        dialog.saving = true;
        self.send_workspace_request(
            json!({
                "action": "hostWorkspaceCreate",
                "name": name,
                "hostIds": host_ids,
            }),
            RequestKind::Create,
            cx,
        );
    }

    pub(super) fn open_delete_workspace_dialog(
        &mut self,
        workspace_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = self.live_hosts.workspaces.revision() else {
            return;
        };
        let Some(ws) = self.live_hosts.workspaces.workspace(workspace_id).cloned() else {
            return;
        };
        self.live_hosts.workspaces.create_dialog = None;
        self.live_hosts.workspaces.rename_editor = None;
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.live_hosts.workspaces.delete_dialog = Some(DeleteDialog {
            focus,
            previous,
            workspace_id: ws.id,
            workspace_name: ws.name,
            revision,
            error: None,
            saving: false,
        });
        cx.notify();
    }

    pub(super) fn confirm_delete_workspace(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.workspaces.is_busy() {
            return;
        }
        let Some(dialog) = self.live_hosts.workspaces.delete_dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        let workspace_id = dialog.workspace_id.clone();
        let revision = dialog.revision;
        dialog.error = None;
        dialog.saving = true;
        self.send_workspace_request(
            json!({
                "action": "hostWorkspaceDelete",
                "id": workspace_id,
                "confirmed": true,
                "expectedRevision": revision,
            }),
            RequestKind::Delete { workspace_id },
            cx,
        );
    }

    pub(super) fn begin_workspace_rename(
        &mut self,
        workspace_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || self.live.is_none() {
            return;
        }
        let Some(ws) = self.live_hosts.workspaces.workspace(workspace_id).cloned() else {
            return;
        };
        let ph = self
            .theme
            .setting("hosts.workspaces.namePlaceholder")
            .to_owned();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(ph)
                .default_value(ws.name.clone())
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    || input.read(cx).is_composing()
                {
                    return;
                }
                if !this
                    .live_hosts
                    .workspaces
                    .rename_editor
                    .as_ref()
                    .is_some_and(|e| &e.input == input)
                {
                    return;
                }
                let enter = matches!(event, InputEvent::PressEnter { .. });
                this.commit_workspace_rename(cx);
                if enter && this.live_hosts.workspaces.rename_editor.is_none() {
                    window.blur(cx);
                }
            },
        );
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.live_hosts.workspaces.row_errors.remove(workspace_id);
        self.live_hosts.workspaces.rename_editor = Some(RenameEditor {
            workspace_id: ws.id,
            before: ws.name,
            input,
            _subscription: subscription,
            error: None,
            saving: false,
        });
        cx.notify();
    }

    fn commit_workspace_rename(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.live_hosts.workspaces.rename_editor.as_mut() else {
            return;
        };
        if edit.saving {
            return;
        }
        let raw = edit.input.read(cx).value().to_string();
        let normalized = normalize_workspace_name(&raw);
        if normalized.is_empty() {
            edit.error = Some(
                self.theme
                    .setting("hosts.workspaces.invalidName")
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        if normalized == edit.before {
            self.live_hosts.workspaces.rename_editor = None;
            cx.notify();
            return;
        }
        let workspace_id = edit.workspace_id.clone();
        edit.error = None;
        edit.saving = true;
        self.enqueue_or_send_mutation(
            QueuedMutation::Rename {
                workspace_id,
                name: normalized,
            },
            cx,
        );
    }

    pub(super) fn toggle_workspace_member(
        &mut self,
        workspace_id: &str,
        host_id: &str,
        included: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_valid_workspace_id(workspace_id) || !is_valid_host_id(host_id) {
            return;
        }
        self.live_hosts.workspaces.row_errors.remove(workspace_id);
        self.enqueue_or_send_mutation(
            QueuedMutation::ToggleMember {
                workspace_id: workspace_id.to_owned(),
                host_id: host_id.to_owned(),
                included,
            },
            cx,
        );
    }

    pub(super) fn move_workspace_member(
        &mut self,
        workspace_id: &str,
        host_id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let paired = self.paired_workspace_hosts();
        let Some(ws) = self.live_hosts.workspaces.workspace(workspace_id).cloned() else {
            return;
        };
        let paired_ids: Vec<String> = resolved_paired_members(&ws, &paired)
            .into_iter()
            .map(|h| h.id.clone())
            .collect();
        let Some(reordered_paired) = move_item_in_list(&paired_ids, host_id, delta) else {
            return;
        };
        // Keep any currently unpaired/offline-removed ids after the reordered paired members
        // so removing a computer later never loses its saved membership.
        let paired_set: HashSet<String> = reordered_paired.iter().cloned().collect();
        let mut next_ids = reordered_paired;
        for id in &ws.host_ids {
            if !paired_set.contains(id) {
                next_ids.push(id.clone());
            }
        }
        self.live_hosts.workspaces.row_errors.remove(workspace_id);
        self.enqueue_or_send_mutation(
            QueuedMutation::SetMembers {
                workspace_id: workspace_id.to_owned(),
                host_ids: next_ids,
            },
            cx,
        );
    }

    pub(super) fn move_workspace(
        &mut self,
        workspace_id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<String> = self
            .live_hosts
            .workspaces
            .workspaces()
            .iter()
            .map(|ws| ws.id.clone())
            .collect();
        let Some(next) = move_item_in_list(&ids, workspace_id, delta) else {
            return;
        };
        self.live_hosts.workspaces.clear_stale_errors();
        self.enqueue_or_send_mutation(QueuedMutation::Reorder { ids: next }, cx);
    }

    fn enqueue_or_send_mutation(&mut self, mutation: QueuedMutation, cx: &mut Context<Self>) {
        if self.live_hosts.workspaces.is_busy() {
            self.live_hosts.workspaces.queue.push_back(mutation);
            cx.notify();
            return;
        }
        self.dispatch_mutation(mutation, cx);
    }

    fn drain_workspace_queue(&mut self, cx: &mut Context<Self>) {
        while !self.live_hosts.workspaces.is_busy() {
            let Some(next) = self.live_hosts.workspaces.queue.pop_front() else {
                break;
            };
            self.dispatch_mutation(next, cx);
        }
    }

    fn dispatch_mutation(&mut self, mutation: QueuedMutation, cx: &mut Context<Self>) {
        match mutation {
            QueuedMutation::Rename { workspace_id, name } => {
                self.send_workspace_request(
                    json!({
                        "action": "hostWorkspaceRename",
                        "id": workspace_id,
                        "name": name,
                    }),
                    RequestKind::Rename { workspace_id },
                    cx,
                );
            }
            QueuedMutation::ToggleMember {
                workspace_id,
                host_id,
                included,
            } => {
                if !included {
                    // Guard against two rapid unchecks leaving zero paired members.
                    let paired = self.paired_workspace_hosts();
                    let remaining_paired = self
                        .live_hosts
                        .workspaces
                        .workspace(&workspace_id)
                        .map_or(0, |ws| {
                            resolved_paired_members(ws, &paired)
                                .into_iter()
                                .filter(|h| h.id != host_id)
                                .count()
                        });
                    if remaining_paired == 0 {
                        cx.notify();
                        return;
                    }
                }
                self.send_workspace_request(
                    json!({
                        "action": "hostWorkspaceToggleMember",
                        "id": workspace_id,
                        "hostId": host_id,
                        "included": included,
                    }),
                    RequestKind::ToggleMember { workspace_id },
                    cx,
                );
            }
            QueuedMutation::SetMembers {
                workspace_id,
                host_ids,
            } => {
                self.send_workspace_request(
                    json!({
                        "action": "hostWorkspaceSetMembers",
                        "id": workspace_id,
                        "hostIds": host_ids,
                    }),
                    RequestKind::SetMembers { workspace_id },
                    cx,
                );
            }
            QueuedMutation::Reorder { ids } => {
                self.send_workspace_request(
                    json!({
                        "action": "hostWorkspaceReorder",
                        "ids": ids,
                    }),
                    RequestKind::Reorder,
                    cx,
                );
            }
        }
    }

    fn send_workspace_request(&mut self, data: Value, kind: RequestKind, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_hosts.workspaces.pending = Some(PendingRequest { token, kind });
            self.live_hosts.workspaces.failed = false;
            self.live_hosts.workspaces.last_error = None;
        } else {
            self.apply_workspace_error(&kind, "request_failed");
        }
        cx.notify();
    }

    fn apply_workspace_error(&mut self, kind: &RequestKind, code: &str) {
        let message = safe_workspace_error(self.theme, code).to_owned();
        let state = &mut self.live_hosts.workspaces;
        match kind {
            RequestKind::Load => {
                state.last_error = Some(code.to_owned());
                if state.snapshot.is_none() {
                    state.failed = true;
                }
            }
            RequestKind::Create => {
                if let Some(dialog) = state.create_dialog.as_mut() {
                    dialog.saving = false;
                    dialog.error = Some(message);
                } else {
                    state.last_error = Some(code.to_owned());
                }
            }
            RequestKind::Rename { workspace_id } => {
                if let Some(edit) = state.rename_editor.as_mut()
                    && edit.workspace_id == *workspace_id
                {
                    edit.saving = false;
                    edit.error = Some(message);
                } else {
                    state.row_errors.insert(workspace_id.clone(), message);
                }
            }
            RequestKind::ToggleMember { workspace_id }
            | RequestKind::SetMembers { workspace_id } => {
                state.row_errors.insert(workspace_id.clone(), message);
            }
            RequestKind::Reorder => {
                state.last_error = Some(code.to_owned());
            }
            RequestKind::Delete { workspace_id } => {
                if let Some(dialog) = state.delete_dialog.as_mut()
                    && dialog.workspace_id == *workspace_id
                {
                    dialog.saving = false;
                    dialog.error = Some(message);
                } else {
                    state.row_errors.insert(workspace_id.clone(), message);
                }
            }
        }
    }

    /// Consumes a `'settings'` service response belonging to `workspaces::State`.
    /// Returns `true` when `token` matched a pending workspace request.
    pub(crate) fn receive_host_workspaces(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.live_hosts.workspaces.pending_token(token) {
            return false;
        }
        let Some(pending) = self.live_hosts.workspaces.pending.take() else {
            return false;
        };
        let mut active_cleared = false;
        match result {
            Ok(data) => match serde_json::from_value::<WorkspacesSnapshot>(data.clone()) {
                Ok(snapshot) if snapshot.revision > 0 => {
                    let added_id = snapshot.added_id.clone();
                    let removed_id = snapshot.removed_id.clone();
                    let prev_active = self.live_hosts.workspaces.active_filter.clone();
                    let skip_stale = self
                        .live_hosts
                        .workspaces
                        .snapshot
                        .as_ref()
                        .is_some_and(|cur| snapshot.revision < cur.revision);
                    if !skip_stale {
                        self.live_hosts.workspaces.apply_snapshot(snapshot);
                    }
                    match pending.kind {
                        RequestKind::Create => {
                            if let Some(id) = added_id {
                                self.live_hosts.workspaces.set_expanded(&id, true);
                            }
                            if let Some(dialog) = self.live_hosts.workspaces.create_dialog.take()
                                && let Some(prev) = dialog.previous
                            {
                                prev.focus(window, cx);
                            }
                        }
                        RequestKind::Rename { workspace_id } => {
                            if self
                                .live_hosts
                                .workspaces
                                .rename_editor
                                .as_ref()
                                .is_some_and(|e| e.workspace_id == workspace_id)
                            {
                                self.live_hosts.workspaces.rename_editor = None;
                            }
                            self.live_hosts.workspaces.row_errors.remove(&workspace_id);
                        }
                        RequestKind::ToggleMember { workspace_id }
                        | RequestKind::SetMembers { workspace_id } => {
                            self.live_hosts.workspaces.row_errors.remove(&workspace_id);
                        }
                        RequestKind::Delete { workspace_id } => {
                            let target = removed_id.unwrap_or(workspace_id);
                            self.live_hosts.workspaces.expanded_ids.remove(&target);
                            self.live_hosts.workspaces.row_errors.remove(&target);
                            if let Some(dialog) = self.live_hosts.workspaces.delete_dialog.take()
                                && let Some(prev) = dialog.previous
                            {
                                prev.focus(window, cx);
                            }
                            if prev_active.as_deref() == Some(workspace_filter_of(&target).as_str())
                            {
                                self.live_hosts.workspaces.active_filter = None;
                                active_cleared = true;
                            }
                        }
                        RequestKind::Load | RequestKind::Reorder => {}
                    }
                    if prev_active.is_some() && self.live_hosts.workspaces.active_filter.is_none() {
                        active_cleared = true;
                    }
                }
                _ => {
                    self.apply_workspace_error(&pending.kind, "request_failed");
                }
            },
            Err(code) => {
                self.apply_workspace_error(&pending.kind, code);
            }
        }
        if active_cleared
            && let Some(cb) = self.live_hosts.workspaces.on_clear_active_workspace.clone()
        {
            cb(self, window, cx);
        }
        self.drain_workspace_queue(cx);
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_host(
        id: &str,
        name: &str,
        state: HostConnState,
        stop: Option<StopReason>,
    ) -> HostItem {
        let state_str = match state {
            HostConnState::Online => "online",
            HostConnState::Connecting => "connecting",
            HostConnState::Offline => "offline",
            HostConnState::Stopped => "stopped",
        };
        let stop_val = match stop {
            Some(StopReason::Removed) => json!("removed"),
            Some(StopReason::UpdateClient) => json!("update_client"),
            Some(StopReason::UpdateHost) => json!("update_host"),
            Some(StopReason::OtherAccount) => json!("other_account"),
            None => Value::Null,
        };
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "platform": "linux",
            "online": state == HostConnState::Online,
            "state": state_str,
            "stopReason": stop_val,
            "version": "0.9.5",
            "generation": 1,
        }))
        .unwrap()
    }

    #[test]
    fn normalizes_names_and_clamps_on_utf16_boundaries() {
        assert_eq!(
            normalize_workspace_name("  Company\n\tOffice  "),
            "Company Office"
        );
        assert_eq!(normalize_workspace_name("   \r\n "), "");
        let long = "A".repeat(MAX_HOST_WORKSPACE_NAME_CHARS + 12);
        assert_eq!(
            normalize_workspace_name(&long).encode_utf16().count(),
            MAX_HOST_WORKSPACE_NAME_CHARS
        );
        // Emoji uses 2 UTF-16 code units; clamping must stay on a valid scalar boundary.
        let emoji_prefix = format!("{}\u{1F680}", "a".repeat(MAX_HOST_WORKSPACE_NAME_CHARS - 1));
        assert_eq!(
            normalize_workspace_name(&emoji_prefix),
            "a".repeat(MAX_HOST_WORKSPACE_NAME_CHARS - 1)
        );
    }

    #[test]
    fn paired_hosts_puts_this_computer_first_sorts_remotes_and_hides_other_account() {
        let remotes = vec![
            sample_host("z", "Zeta", HostConnState::Offline, None),
            sample_host("a", "alpha", HostConnState::Online, None),
            sample_host("b", "Beta", HostConnState::Connecting, None),
            sample_host(
                "other",
                "Other",
                HostConnState::Stopped,
                Some(StopReason::OtherAccount),
            ),
        ];
        let paired = build_paired_hosts("My Mac".to_owned(), "darwin", &remotes);
        let ids: Vec<&str> = paired.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec![THIS_COMPUTER_HOST_ID, "a", "b", "z"]);
        assert!(paired[0].is_self && !paired[0].offline);
        assert!(!paired[1].offline);
        assert!(!paired[2].offline && paired[2].connecting);
        assert!(paired[3].offline);
    }

    #[test]
    fn selection_prefers_self_then_online_then_connecting_then_first_offline() {
        let remotes = vec![
            sample_host("off-1", "Off 1", HostConnState::Offline, None),
            sample_host("conn-1", "Conn 1", HostConnState::Connecting, None),
            sample_host("on-1", "On 1", HostConnState::Online, None),
        ];
        let paired = build_paired_hosts("Local".to_owned(), "win32", &remotes);

        let with_self = HostWorkspace {
            id: "ws-1".to_owned(),
            name: "Company".to_owned(),
            host_ids: vec!["on-1".to_owned(), THIS_COMPUTER_HOST_ID.to_owned()],
        };
        let sel1 = resolve_workspace_selection(&with_self, &paired).unwrap();
        assert_eq!(sel1.filter, "ws:ws-1");
        assert_eq!(sel1.default_host_id, None);
        assert_eq!(sel1.member_host_ids, vec![Some("on-1".to_owned()), None]);

        let remote_only = HostWorkspace {
            id: "ws-2".to_owned(),
            name: "Lab".to_owned(),
            host_ids: vec!["off-1".to_owned(), "conn-1".to_owned(), "on-1".to_owned()],
        };
        let sel2 = resolve_workspace_selection(&remote_only, &paired).unwrap();
        assert_eq!(sel2.default_host_id.as_deref(), Some("on-1"));

        let conn_and_off = HostWorkspace {
            id: "ws-3".to_owned(),
            name: "Waking".to_owned(),
            host_ids: vec!["off-1".to_owned(), "conn-1".to_owned()],
        };
        let sel3 = resolve_workspace_selection(&conn_and_off, &paired).unwrap();
        assert_eq!(sel3.default_host_id.as_deref(), Some("conn-1"));

        let offline_only = HostWorkspace {
            id: "ws-4".to_owned(),
            name: "Offline".to_owned(),
            host_ids: vec!["off-1".to_owned()],
        };
        let sel4 = resolve_workspace_selection(&offline_only, &paired).unwrap();
        assert_eq!(sel4.default_host_id.as_deref(), Some("off-1"));

        let orphaned = HostWorkspace {
            id: "ws-5".to_owned(),
            name: "Gone".to_owned(),
            host_ids: vec!["removed".to_owned()],
        };
        assert!(resolve_workspace_selection(&orphaned, &paired).is_none());
    }

    #[test]
    fn shown_hosts_filters_workspaces_and_falls_back_when_empty_or_missing() {
        let ordered = vec![
            Some("corp-gpu".to_owned()),
            None,
            Some("corp-srv".to_owned()),
            Some("home-nas".to_owned()),
        ];
        let online: HashSet<String> = ["corp-srv".to_owned(), "home-nas".to_owned()].into();
        let workspaces = vec![
            HostWorkspace {
                id: "company".to_owned(),
                name: "Company".to_owned(),
                host_ids: vec![
                    THIS_COMPUTER_HOST_ID.to_owned(),
                    "corp-gpu".to_owned(),
                    "corp-srv".to_owned(),
                ],
            },
            HostWorkspace {
                id: "orphaned".to_owned(),
                name: "Old".to_owned(),
                host_ids: vec!["removed".to_owned()],
            },
        ];

        assert_eq!(
            resolve_shown_host_ids(&ordered, &online, Some("ws:company"), &workspaces),
            vec![
                Some("corp-gpu".to_owned()),
                None,
                Some("corp-srv".to_owned()),
            ]
        );
        assert_eq!(
            resolve_shown_host_ids(&ordered, &online, Some("ws:orphaned"), &workspaces),
            ordered
        );
        assert_eq!(
            resolve_shown_host_ids(&ordered, &online, Some("ws:missing"), &workspaces),
            ordered
        );
        assert_eq!(
            resolve_shown_host_ids(&ordered, &online, Some(ONLINE_HOSTS_FILTER), &workspaces),
            vec![
                None,
                Some("corp-srv".to_owned()),
                Some("home-nas".to_owned())
            ]
        );
    }

    #[test]
    fn state_reconciles_deleted_active_workspace_and_reorders_items() {
        let mut state = State::default();
        state.set_active_filter(Some("ws:company".to_owned()));
        // Before load completes, keep persisted active workspace filter intact.
        assert!(!state.reconcile_active_filter());
        assert_eq!(state.active_filter.as_deref(), Some("ws:company"));

        state.apply_snapshot(WorkspacesSnapshot {
            revision: 1,
            workspaces: vec![HostWorkspace {
                id: "home".to_owned(),
                name: "Home".to_owned(),
                host_ids: vec![THIS_COMPUTER_HOST_ID.to_owned()],
            }],
            added_id: None,
            removed_id: None,
        });
        assert_eq!(state.active_filter, None);

        let ids = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(move_item_in_list(&ids, "a", -1), None);
        assert_eq!(move_item_in_list(&ids, "c", 1), None);
        assert_eq!(
            move_item_in_list(&ids, "b", -1),
            Some(vec!["b".to_owned(), "a".to_owned(), "c".to_owned()])
        );
        assert_eq!(
            move_item_in_list(&ids, "b", 1),
            Some(vec!["a".to_owned(), "c".to_owned(), "b".to_owned()])
        );
    }
}
