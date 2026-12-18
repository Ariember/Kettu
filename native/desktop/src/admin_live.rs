//! Live admin settings state and host service bridge for GPUI `--live` mode.
//! Handles `SectionId::{Harnesses, Permissions, Storage, Artifacts}` with isolated
//! per-branch loading/refresh, token+row validation, two-step confirmation for
//! consent reset/revocation, zero consent grants, and zero storage deletion.
mod view;

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Context, Div, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    settings::{SectionId, SubPage},
    ui::Theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ConsentStatus {
    Allowed,
    Skipped,
    Mixed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectConsent {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) folder_hint: String,
    pub(super) status: ConsentStatus,
    pub(super) all: bool,
    pub(super) allowed_count: usize,
    pub(super) skipped_count: usize,
    #[serde(default)]
    pub(super) harnesses: Vec<String>,
    pub(super) has_mcp: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ArtifactCapability {
    Files,
    Sample,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArtifactConsent {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) project_label: String,
    #[serde(default)]
    pub(super) capabilities: Vec<ArtifactCapability>,
    #[serde(default)]
    pub(super) agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StorageProject {
    pub(super) label: String,
    pub(super) total: usize,
    pub(super) top_level: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArchivedStats {
    pub(super) total: usize,
    pub(super) top_level: usize,
    #[serde(default)]
    pub(super) last_user_started_at: Option<u64>,
    pub(super) project_count: usize,
    #[serde(default)]
    pub(super) projects: Vec<StorageProject>,
    pub(super) bot_main_chats: usize,
    pub(super) bot_work_sessions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmTarget {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Mutate { id: String, label: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pending {
    id: usize,
    token: u32,
    kind: PendingKind,
}

pub(super) struct ReadBranch<T> {
    pub(super) data: Option<T>,
    pending: Option<Pending>,
    pub(super) error: Option<String>,
}

impl<T> Default for ReadBranch<T> {
    fn default() -> Self {
        Self {
            data: None,
            pending: None,
            error: None,
        }
    }
}

impl<T> ReadBranch<T> {
    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    fn needs_load(&self) -> bool {
        self.data.is_none() && self.pending.is_none() && self.error.is_none()
    }
}

pub(super) struct ConsentBranch<T> {
    pub(super) data: Option<Vec<T>>,
    pub(super) revision: u64,
    pending: Option<Pending>,
    stale: bool,
    pub(super) load_error: Option<String>,
    pub(super) action_error: Option<String>,
    pub(super) notice: Option<String>,
    pub(super) confirm: Option<ConfirmTarget>,
}

impl<T> Default for ConsentBranch<T> {
    fn default() -> Self {
        Self {
            data: None,
            revision: 0,
            pending: None,
            stale: false,
            load_error: None,
            action_error: None,
            notice: None,
            confirm: None,
        }
    }
}

impl<T> ConsentBranch<T> {
    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn mutating_id(&self) -> Option<&str> {
        match self.pending.as_ref().map(|p| &p.kind) {
            Some(PendingKind::Mutate { id, .. }) => Some(id.as_str()),
            _ => None,
        }
    }

    fn needs_load(&self) -> bool {
        self.pending.is_none() && ((self.data.is_none() && self.load_error.is_none()) || self.stale)
    }
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    pub(super) harnesses: ReadBranch<Vec<String>>,
    pub(super) project_consents: ConsentBranch<ProjectConsent>,
    pub(super) artifact_consents: ConsentBranch<ArtifactConsent>,
    pub(super) storage_stats: ReadBranch<ArchivedStats>,
}

#[derive(Deserialize)]
struct HarnessesReply {
    action: String,
    programs: Vec<String>,
}

#[derive(Deserialize)]
struct ProjectConsentsReply {
    action: String,
    revision: u64,
    items: Vec<ProjectConsent>,
}

#[derive(Deserialize)]
struct ArtifactConsentsReply {
    action: String,
    revision: u64,
    items: Vec<ArtifactConsent>,
}

#[derive(Deserialize)]
struct StorageStatsReply {
    action: String,
    stats: ArchivedStats,
}

#[derive(Deserialize)]
struct PushEvent {
    action: String,
    branch: String,
}

impl State {
    fn sync_row(&mut self, active: usize) {
        if self.bound_row.is_some_and(|row| row != active) {
            *self = Self::default();
        }
    }

    fn mark_bound(&mut self, active: usize) {
        self.sync_row(active);
        self.bound_row = Some(active);
    }

    fn begin_harnesses(&mut self, id: usize, token: u32) {
        self.mark_bound(id);
        self.harnesses.pending = Some(Pending {
            id,
            token,
            kind: PendingKind::Load,
        });
        if self.harnesses.data.is_none() {
            self.harnesses.error = None;
        }
    }

    fn begin_project_consents_load(&mut self, id: usize, token: u32) {
        self.mark_bound(id);
        self.project_consents.stale = false;
        self.project_consents.pending = Some(Pending {
            id,
            token,
            kind: PendingKind::Load,
        });
        if self.project_consents.data.is_none() {
            self.project_consents.load_error = None;
        }
    }

    fn begin_project_consent_reset(&mut self, row_id: usize, token: u32, target: ConfirmTarget) {
        self.mark_bound(row_id);
        self.project_consents.action_error = None;
        self.project_consents.notice = None;
        self.project_consents.confirm = None;
        self.project_consents.pending = Some(Pending {
            id: row_id,
            token,
            kind: PendingKind::Mutate {
                id: target.id,
                label: target.label,
            },
        });
    }

    fn begin_artifact_consents_load(&mut self, id: usize, token: u32) {
        self.mark_bound(id);
        self.artifact_consents.stale = false;
        self.artifact_consents.pending = Some(Pending {
            id,
            token,
            kind: PendingKind::Load,
        });
        if self.artifact_consents.data.is_none() {
            self.artifact_consents.load_error = None;
        }
    }

    fn begin_artifact_consent_revoke(&mut self, row_id: usize, token: u32, target: ConfirmTarget) {
        self.mark_bound(row_id);
        self.artifact_consents.action_error = None;
        self.artifact_consents.notice = None;
        self.artifact_consents.confirm = None;
        self.artifact_consents.pending = Some(Pending {
            id: row_id,
            token,
            kind: PendingKind::Mutate {
                id: target.id,
                label: target.label,
            },
        });
    }

    fn begin_storage_stats(&mut self, id: usize, token: u32) {
        self.mark_bound(id);
        self.storage_stats.pending = Some(Pending {
            id,
            token,
            kind: PendingKind::Load,
        });
        if self.storage_stats.data.is_none() {
            self.storage_stats.error = None;
        }
    }

    fn verify_project_confirm(&self, target: &ConfirmTarget) -> bool {
        self.project_consents.revision > 0
            && target.revision == self.project_consents.revision
            && self
                .project_consents
                .data
                .as_deref()
                .is_some_and(|items| items.iter().any(|item| item.id == target.id))
    }

    fn verify_artifact_confirm(&self, target: &ConfirmTarget) -> bool {
        self.artifact_consents.revision > 0
            && target.revision == self.artifact_consents.revision
            && self
                .artifact_consents
                .data
                .as_deref()
                .is_some_and(|items| items.iter().any(|item| item.id == target.id))
    }

    fn apply_push(&mut self, id: usize, active: usize, value: Value) -> Option<&'static str> {
        if id != 0 || self.bound_row != Some(active) {
            return None;
        }
        let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
            return None;
        };
        if event.action != "changed" {
            return None;
        }
        match event.branch.as_str() {
            "projectConsents" => {
                self.project_consents.confirm = None;
                self.project_consents.stale = true;
                Some("projectConsents")
            }
            "artifactConsents" => {
                self.artifact_consents.confirm = None;
                self.artifact_consents.stale = true;
                Some("artifactConsents")
            }
            _ => None,
        }
    }

    fn receive_reply(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 || id != active || self.bound_row != Some(active) {
            return false;
        }
        if self
            .harnesses
            .pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            match result.and_then(|v| {
                serde_json::from_value::<HarnessesReply>(v)
                    .map_err(|_| "request_failed".to_owned())
                    .and_then(|r| {
                        if r.action == "harnesses" {
                            Ok(r.programs)
                        } else {
                            Err("request_failed".to_owned())
                        }
                    })
            }) {
                Ok(programs) => {
                    self.harnesses.data = Some(programs);
                    self.harnesses.error = None;
                }
                Err(code) => {
                    self.harnesses.error = Some(code);
                }
            }
            return true;
        }

        if let Some(pending) = self
            .project_consents
            .pending
            .take_if(|p| p.id == id && p.token == token)
        {
            let expected_action = match &pending.kind {
                PendingKind::Load => "projectConsents",
                PendingKind::Mutate { .. } => "resetProjectConsent",
            };
            match result.and_then(|v| {
                serde_json::from_value::<ProjectConsentsReply>(v)
                    .map_err(|_| "request_failed".to_owned())
                    .and_then(|r| {
                        if r.action == expected_action && r.revision >= 1 {
                            Ok((r.revision, r.items))
                        } else {
                            Err("request_failed".to_owned())
                        }
                    })
            }) {
                Ok((revision, items)) => {
                    self.project_consents.revision = revision;
                    self.project_consents.data = Some(items);
                    self.project_consents.stale = false;
                    self.project_consents.load_error = None;
                    self.project_consents.action_error = None;
                    if self
                        .project_consents
                        .confirm
                        .as_ref()
                        .is_some_and(|confirm| !self.verify_project_confirm(confirm))
                    {
                        self.project_consents.confirm = None;
                    }
                    if let PendingKind::Mutate { label, .. } = pending.kind {
                        self.project_consents.notice = Some(label);
                    }
                }
                Err(code) => {
                    if matches!(code.as_str(), "conflict" | "not_found") {
                        self.project_consents.confirm = None;
                    }
                    if self.project_consents.data.is_none()
                        && matches!(pending.kind, PendingKind::Load)
                    {
                        self.project_consents.load_error = Some(code);
                    } else {
                        self.project_consents.action_error = Some(code);
                    }
                }
            }
            return true;
        }

        if let Some(pending) = self
            .artifact_consents
            .pending
            .take_if(|p| p.id == id && p.token == token)
        {
            let expected_action = match &pending.kind {
                PendingKind::Load => "artifactConsents",
                PendingKind::Mutate { .. } => "revokeArtifactConsent",
            };
            match result.and_then(|v| {
                serde_json::from_value::<ArtifactConsentsReply>(v)
                    .map_err(|_| "request_failed".to_owned())
                    .and_then(|r| {
                        if r.action == expected_action && r.revision >= 1 {
                            Ok((r.revision, r.items))
                        } else {
                            Err("request_failed".to_owned())
                        }
                    })
            }) {
                Ok((revision, items)) => {
                    self.artifact_consents.revision = revision;
                    self.artifact_consents.data = Some(items);
                    self.artifact_consents.stale = false;
                    self.artifact_consents.load_error = None;
                    self.artifact_consents.action_error = None;
                    if self
                        .artifact_consents
                        .confirm
                        .as_ref()
                        .is_some_and(|confirm| !self.verify_artifact_confirm(confirm))
                    {
                        self.artifact_consents.confirm = None;
                    }
                    if let PendingKind::Mutate { label, .. } = pending.kind {
                        self.artifact_consents.notice = Some(label);
                    }
                }
                Err(code) => {
                    if matches!(code.as_str(), "conflict" | "not_found") {
                        self.artifact_consents.confirm = None;
                    }
                    if self.artifact_consents.data.is_none()
                        && matches!(pending.kind, PendingKind::Load)
                    {
                        self.artifact_consents.load_error = Some(code);
                    } else {
                        self.artifact_consents.action_error = Some(code);
                    }
                }
            }
            return true;
        }

        if self
            .storage_stats
            .pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            match result.and_then(|v| {
                serde_json::from_value::<StorageStatsReply>(v)
                    .map_err(|_| "request_failed".to_owned())
                    .and_then(|r| {
                        if r.action == "storageStats" {
                            Ok(r.stats)
                        } else {
                            Err("request_failed".to_owned())
                        }
                    })
            }) {
                Ok(stats) => {
                    self.storage_stats.data = Some(stats);
                    self.storage_stats.error = None;
                }
                Err(code) => {
                    self.storage_stats.error = Some(code);
                }
            }
            return true;
        }

        false
    }
}

pub(super) fn safe_error_message(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "The permissions list changed before confirmation. Refreshed data is needed; please review and try again.",
            "确认前权限记录已发生变化，请刷新核对后再试。",
        ),
        "not_found" => t.tr(
            "That authorization record no longer exists on the host.",
            "该授权记录在宿主机上已不存在。",
        ),
        "operation_restricted" | "unsupported_op" => t.tr(
            "This operation is unavailable on the current host connection.",
            "当前宿主机连接不支持此操作。",
        ),
        "agent_unavailable" => t.tr(
            "The local host service is temporarily unavailable.",
            "本机服务暂不可用。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The request could not be validated. Refresh and try again.",
            "请求参数校验未通过，请刷新后重试。",
        ),
        _ => t.tr(
            "Could not complete the request with the local host.",
            "未能从本机服务完成该请求。",
        ),
    }
}

pub(super) fn format_relative_ms(timestamp_ms: u64, t: Theme) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let diff_secs = now_ms.saturating_sub(timestamp_ms) / 1000;
    if diff_secs < 60 {
        t.tr("just now", "刚刚").to_owned()
    } else if diff_secs < 3600 {
        let mins = diff_secs / 60;
        if t.zh {
            format!("{mins} 分钟前")
        } else if mins == 1 {
            "1 min ago".to_owned()
        } else {
            format!("{mins} mins ago")
        }
    } else if diff_secs < 86_400 {
        let hours = diff_secs / 3600;
        if t.zh {
            format!("{hours} 小时前")
        } else if hours == 1 {
            "1 hour ago".to_owned()
        } else {
            format!("{hours} hours ago")
        }
    } else {
        let days = diff_secs / 86_400;
        if t.zh {
            format!("{days} 天前")
        } else if days == 1 {
            "1 day ago".to_owned()
        } else {
            format!("{days} days ago")
        }
    }
}

impl Workbench {
    pub(crate) fn receive_admin(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        if token == 0 {
            if let Ok(value) = result
                && let Some(branch) = self.live_admin.apply_push(id, self.active, value)
            {
                match branch {
                    "projectConsents"
                        if self.settings.section == SectionId::Permissions
                            && !self.live_admin.project_consents.is_busy()
                            && self.services_ready() =>
                    {
                        self.refresh_admin_project_consents(cx);
                    }
                    "artifactConsents"
                        if matches!(
                            self.settings.section,
                            SectionId::Permissions | SectionId::Artifacts
                        ) && !self.live_admin.artifact_consents.is_busy()
                            && self.services_ready() =>
                    {
                        self.refresh_admin_artifact_consents(cx);
                    }
                    _ => cx.notify(),
                }
            }
            return;
        }
        if self
            .live_admin
            .receive_reply(id, token, self.active, result)
        {
            cx.notify();
        }
    }

    pub(crate) fn render_live_admin_settings(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.live.is_none() {
            return view::render_unavailable(self, cx);
        }
        self.live_admin.sync_row(self.active);
        if self.services_ready() {
            match self.settings.section {
                SectionId::Harnesses => {
                    if self.live_admin.harnesses.needs_load() {
                        self.refresh_admin_harnesses(cx);
                    }
                }
                SectionId::Permissions => {
                    if self.live_admin.project_consents.needs_load() {
                        self.refresh_admin_project_consents(cx);
                    }
                    if self.live_admin.artifact_consents.needs_load() {
                        self.refresh_admin_artifact_consents(cx);
                    }
                }
                SectionId::Artifacts => {
                    if self.live_admin.artifact_consents.needs_load() {
                        self.refresh_admin_artifact_consents(cx);
                    }
                }
                SectionId::Storage => {
                    if self.live_admin.storage_stats.needs_load() {
                        self.refresh_admin_storage_stats(cx);
                    }
                    if self.settings.subpage == Some(SubPage::ArchivedSessions)
                        && self.live.as_ref().is_some_and(|live| {
                            !live.archives.visible
                                && live.archives.pending.is_none()
                                && !live.archives.failed
                        })
                    {
                        self.load_archives(0, cx);
                    }
                }
                _ => {}
            }
        }
        view::render_section(self, cx)
    }

    pub(super) fn refresh_admin_harnesses(&mut self, cx: &mut Context<Self>) {
        if self.live_admin.harnesses.is_busy() || !self.services_ready() {
            return;
        }
        let row = self.active;
        if let Some(token) = self.send_service("admin", row, json!({"action": "harnesses"}), cx) {
            self.live_admin.begin_harnesses(row, token);
            cx.notify();
        } else {
            self.live_admin.harnesses.error = Some("agent_unavailable".to_owned());
            cx.notify();
        }
    }

    pub(super) fn refresh_admin_project_consents(&mut self, cx: &mut Context<Self>) {
        if self.live_admin.project_consents.is_busy() || !self.services_ready() {
            return;
        }
        let row = self.active;
        if let Some(token) =
            self.send_service("admin", row, json!({"action": "projectConsents"}), cx)
        {
            self.live_admin.begin_project_consents_load(row, token);
            cx.notify();
        } else {
            self.live_admin.project_consents.load_error = Some("agent_unavailable".to_owned());
            cx.notify();
        }
    }

    pub(super) fn request_confirm_project_reset(
        &mut self,
        id: String,
        label: String,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let target = ConfirmTarget {
            id,
            label,
            revision,
        };
        if !self.live_admin.verify_project_confirm(&target) {
            return;
        }
        self.live_admin.artifact_consents.confirm = None;
        self.live_admin.project_consents.action_error = None;
        self.live_admin.project_consents.confirm = Some(target);
        cx.notify();
    }

    pub(super) fn confirm_project_reset(&mut self, target: ConfirmTarget, cx: &mut Context<Self>) {
        if self.live_admin.project_consents.is_busy() || !self.services_ready() {
            return;
        }
        if self.live_admin.project_consents.confirm.as_ref() != Some(&target)
            || !self.live_admin.verify_project_confirm(&target)
        {
            self.live_admin.project_consents.confirm = None;
            self.live_admin.project_consents.action_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        let row = self.active;
        let payload = json!({
            "action": "resetProjectConsent",
            "id": target.id,
            "confirmed": true,
            "expectedRevision": target.revision,
        });
        if let Some(token) = self.send_service("admin", row, payload, cx) {
            self.live_admin
                .begin_project_consent_reset(row, token, target);
            cx.notify();
        } else {
            self.live_admin.project_consents.action_error = Some("agent_unavailable".to_owned());
            cx.notify();
        }
    }

    pub(super) fn refresh_admin_artifact_consents(&mut self, cx: &mut Context<Self>) {
        if self.live_admin.artifact_consents.is_busy() || !self.services_ready() {
            return;
        }
        let row = self.active;
        if let Some(token) =
            self.send_service("admin", row, json!({"action": "artifactConsents"}), cx)
        {
            self.live_admin.begin_artifact_consents_load(row, token);
            cx.notify();
        } else {
            self.live_admin.artifact_consents.load_error = Some("agent_unavailable".to_owned());
            cx.notify();
        }
    }

    pub(super) fn request_confirm_artifact_revoke(
        &mut self,
        id: String,
        label: String,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let target = ConfirmTarget {
            id,
            label,
            revision,
        };
        if !self.live_admin.verify_artifact_confirm(&target) {
            return;
        }
        self.live_admin.project_consents.confirm = None;
        self.live_admin.artifact_consents.action_error = None;
        self.live_admin.artifact_consents.confirm = Some(target);
        cx.notify();
    }

    pub(super) fn confirm_artifact_revoke(
        &mut self,
        target: ConfirmTarget,
        cx: &mut Context<Self>,
    ) {
        if self.live_admin.artifact_consents.is_busy() || !self.services_ready() {
            return;
        }
        if self.live_admin.artifact_consents.confirm.as_ref() != Some(&target)
            || !self.live_admin.verify_artifact_confirm(&target)
        {
            self.live_admin.artifact_consents.confirm = None;
            self.live_admin.artifact_consents.action_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        let row = self.active;
        let payload = json!({
            "action": "revokeArtifactConsent",
            "id": target.id,
            "confirmed": true,
            "expectedRevision": target.revision,
        });
        if let Some(token) = self.send_service("admin", row, payload, cx) {
            self.live_admin
                .begin_artifact_consent_revoke(row, token, target);
            cx.notify();
        } else {
            self.live_admin.artifact_consents.action_error = Some("agent_unavailable".to_owned());
            cx.notify();
        }
    }

    pub(super) fn refresh_admin_storage_stats(&mut self, cx: &mut Context<Self>) {
        if self.live_admin.storage_stats.is_busy() || !self.services_ready() {
            return;
        }
        let row = self.active;
        if let Some(token) = self.send_service("admin", row, json!({"action": "storageStats"}), cx)
        {
            self.live_admin.begin_storage_stats(row, token);
            cx.notify();
        } else {
            self.live_admin.storage_stats.error = Some("agent_unavailable".to_owned());
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_and_row_validation_rejects_stale_replies_and_row_switches() {
        let mut state = State::default();
        state.begin_harnesses(0, 11);
        assert!(state.harnesses.is_busy());

        // Wrong token is ignored.
        assert!(!state.receive_reply(
            0,
            99,
            0,
            Ok(json!({"action": "harnesses", "programs": ["codex"]})),
        ));
        assert!(state.harnesses.data.is_none());
        assert!(state.harnesses.is_busy());

        // Switching row resets state and prevents old replies from applying.
        state.sync_row(1);
        assert!(state.harnesses.data.is_none());
        assert!(!state.harnesses.is_busy());
        assert!(!state.receive_reply(
            0,
            11,
            1,
            Ok(json!({"action": "harnesses", "programs": ["codex"]})),
        ));
    }

    #[test]
    fn errors_stay_distinct_from_empty_and_preserve_loaded_data() {
        let mut state = State::default();
        state.begin_storage_stats(0, 5);
        assert!(state.receive_reply(0, 5, 0, Err("agent_unavailable".to_owned())));
        assert!(state.storage_stats.data.is_none());
        assert_eq!(
            state.storage_stats.error.as_deref(),
            Some("agent_unavailable")
        );
        assert!(!state.storage_stats.needs_load());

        // Subsequent successful load populates data and clears error.
        state.begin_storage_stats(0, 6);
        assert!(state.receive_reply(
            0,
            6,
            0,
            Ok(json!({
                "action": "storageStats",
                "stats": {
                    "total": 3,
                    "topLevel": 2,
                    "lastUserStartedAt": null,
                    "projectCount": 1,
                    "projects": [{"label": "work/kettu", "total": 3, "topLevel": 2}],
                    "botMainChats": 0,
                    "botWorkSessions": 0
                }
            })),
        ));
        assert_eq!(state.storage_stats.data.as_ref().map(|s| s.total), Some(3));
        assert!(state.storage_stats.error.is_none());
    }

    #[test]
    fn consent_confirm_requires_matching_loaded_object_and_push_clears_stale_confirm() {
        let mut state = State::default();
        state.begin_project_consents_load(0, 1);
        assert!(state.receive_reply(
            0,
            1,
            0,
            Ok(json!({
                "action": "projectConsents",
                "revision": 3,
                "items": [{
                    "id": "pc_0123456789abcdef",
                    "name": "Alpha",
                    "folderHint": "work/alpha",
                    "status": "allowed",
                    "all": true,
                    "allowedCount": 2,
                    "skippedCount": 0,
                    "harnesses": ["codex"],
                    "hasMcp": true
                }]
            })),
        ));

        let valid = ConfirmTarget {
            id: "pc_0123456789abcdef".to_owned(),
            label: "Alpha".to_owned(),
            revision: 3,
        };
        let wrong_rev = ConfirmTarget {
            revision: 2,
            ..valid.clone()
        };
        let unknown_id = ConfirmTarget {
            id: "pc_ffffffffffffffff".to_owned(),
            ..valid.clone()
        };
        assert!(state.verify_project_confirm(&valid));
        assert!(!state.verify_project_confirm(&wrong_rev));
        assert!(!state.verify_project_confirm(&unknown_id));

        state.project_consents.confirm = Some(valid);
        let branch = state.apply_push(
            0,
            0,
            json!({"action": "changed", "branch": "projectConsents"}),
        );
        assert_eq!(branch, Some("projectConsents"));
        assert!(state.project_consents.confirm.is_none());
        assert!(state.project_consents.needs_load());
    }

    #[test]
    fn isolated_branches_do_not_cancel_each_other() {
        let mut state = State::default();
        state.begin_project_consents_load(0, 21);
        state.begin_artifact_consents_load(0, 22);
        assert!(state.project_consents.is_busy());
        assert!(state.artifact_consents.is_busy());

        assert!(state.receive_reply(
            0,
            22,
            0,
            Ok(json!({
                "action": "artifactConsents",
                "revision": 1,
                "items": [{
                    "id": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
                    "title": "Report",
                    "projectLabel": "work/alpha",
                    "capabilities": ["files"],
                    "agent": null
                }]
            })),
        ));
        assert!(state.project_consents.is_busy());
        assert!(!state.artifact_consents.is_busy());
        assert_eq!(state.artifact_consents.data.as_ref().map(Vec::len), Some(1));
    }
}
