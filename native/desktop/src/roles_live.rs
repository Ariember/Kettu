//! Live Settings > Roles state, host service responses, and pure validation helpers
//! for GPUI `--live` mode (`roles.listEditable`, `roles.save`, `roles.delete`).
use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

pub(crate) const ROLE_FILE_BYTES: usize = 32 * 1024;
pub(crate) const ROLE_SLUG_MAX_CHARS: usize = 64;
pub(crate) const ROLE_TITLE_CHARS: usize = 100;
pub(crate) const ROLE_DESCRIPTION_CHARS: usize = 500;
pub(crate) const ROLE_SUGGESTION_CHARS: usize = 200;
pub(crate) const ROLE_NEEDS_LIMIT: usize = 20;
pub(crate) const ROLE_NEED_ITEM_CHARS: usize = 200;

pub(crate) const EFFORT_CHOICES: &[(&str, &str, &str)] = &[
    ("", "Model default", "跟随模型默认"),
    ("low", "low", "low"),
    ("medium", "medium", "medium"),
    ("high", "high", "high"),
    ("xhigh", "xhigh", "xhigh"),
    ("max", "max", "max"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RoleStarterTemplate {
    pub(crate) slug: &'static str,
    pub(crate) title: &'static str,
    description: &'static str,
    instructions: &'static str,
}

pub(crate) const STARTER_TEMPLATES: &[RoleStarterTemplate] = &[
    RoleStarterTemplate {
        slug: "code-reviewer",
        title: "roles.templates.reviewer.title",
        description: "roles.templates.reviewer.description",
        instructions: "roles.templates.reviewer.instructions",
    },
    RoleStarterTemplate {
        slug: "architect",
        title: "roles.templates.architect.title",
        description: "roles.templates.architect.description",
        instructions: "roles.templates.architect.instructions",
    },
    RoleStarterTemplate {
        slug: "translator",
        title: "roles.templates.translator.title",
        description: "roles.templates.translator.description",
        instructions: "roles.templates.translator.instructions",
    },
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoleSuggests {
    #[serde(default)]
    pub(crate) agent: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) effort: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoleNeeds {
    #[serde(default)]
    pub(crate) skills: Vec<String>,
    #[serde(default)]
    pub(crate) mcp: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoleOrigin {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) plugin_id: Option<String>,
    #[serde(default)]
    pub(crate) plugin_name: Option<String>,
    #[serde(default)]
    pub(crate) plugin_title: Option<String>,
}

impl RoleOrigin {
    pub(crate) fn plugin_label(&self) -> Option<&str> {
        self.plugin_title
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.plugin_name.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| self.plugin_id.as_deref().filter(|s| !s.is_empty()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveRole {
    #[serde(rename = "ref")]
    pub(crate) ref_name: String,
    pub(crate) slug: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) suggests: RoleSuggests,
    #[serde(default)]
    pub(crate) needs: RoleNeeds,
    pub(crate) body: String,
    pub(crate) origin: RoleOrigin,
    #[serde(default)]
    pub(crate) editable: bool,
}

impl LiveRole {
    pub(crate) fn is_user(&self) -> bool {
        self.origin.kind == "user" && self.editable
    }

    pub(crate) fn is_plugin(&self) -> bool {
        self.origin.kind == "plugin"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EditorKind {
    Create,
    Edit { previous_slug: String },
    Copy { source_plugin: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EditorContext {
    pub(crate) kind: EditorKind,
    pub(crate) slug_touched: bool,
    pub(crate) show_validation: bool,
    pub(crate) agent: String,
    pub(crate) effort: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum RolesViewMode {
    #[default]
    List,
    Editor(EditorContext),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftValidationError {
    TitleRequired,
    TitleTooLong,
    SlugRequired,
    SlugInvalid,
    SlugExists,
    DescriptionTooLong,
    SuggestionTooLong,
    NeedsTooMany,
    NeedItemTooLong,
    InstructionsRequired,
    TooLarge,
}

impl DraftValidationError {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::TitleRequired => t.tr("Enter a role name.", "请填写角色名称。"),
            Self::TitleTooLong => t.tr(
                "Role name must be 100 characters or fewer.",
                "角色名称不能超过 100 个字符。",
            ),
            Self::SlugRequired => t.tr("Enter a role slug.", "请填写角色标识（slug）。"),
            Self::SlugInvalid => t.tr(
                "Use 1–64 letters, digits, dots, underscores, or hyphens (no “..”).",
                "仅支持 1–64 位字母、数字、点、下划线或连字符，且不能包含“..”。",
            ),
            Self::SlugExists => t.tr(
                "A custom role with this slug already exists.",
                "已存在同名 slug 的自定义角色。",
            ),
            Self::DescriptionTooLong => t.tr(
                "Description must be 500 characters or fewer.",
                "简介不能超过 500 个字符。",
            ),
            Self::SuggestionTooLong => t.tr(
                "Suggested agent, model, or effort must be 200 characters or fewer.",
                "推荐智能体、模型或推理强度不能超过 200 个字符。",
            ),
            Self::NeedsTooMany => t.tr(
                "At most 20 skills and 20 MCP servers are allowed.",
                "依赖的 Skills 和 MCP 各最多填写 20 项。",
            ),
            Self::NeedItemTooLong => t.tr(
                "Each skill or MCP name must be 200 characters or fewer.",
                "每项 Skill 或 MCP 名称不能超过 200 个字符。",
            ),
            Self::InstructionsRequired => {
                t.tr("Enter role instructions.", "请填写角色说明（系统提示词）。")
            }
            Self::TooLarge => t.tr(
                "Role file exceeds the 32 KiB size limit.",
                "角色文件大小超过 32 KiB 上限。",
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RoleDraftValues {
    pub(crate) title: String,
    pub(crate) slug: String,
    pub(crate) description: String,
    pub(crate) agent: String,
    pub(crate) model: String,
    pub(crate) effort: String,
    pub(crate) skills: Vec<String>,
    pub(crate) mcp: Vec<String>,
    pub(crate) instructions: String,
}

pub(crate) fn slugify_role_title(input: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in input.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '.' | '_' | '-')
        {
            if lower == '.' && out.ends_with('.') {
                continue;
            }
            out.push(lower);
            prev_sep = lower == '-';
        } else if !out.is_empty() && !prev_sep {
            out.push('-');
            prev_sep = true;
        }
        if out.len() >= ROLE_SLUG_MAX_CHARS {
            break;
        }
    }
    out.trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_string()
}

pub(crate) fn is_valid_role_slug(slug: &str) -> bool {
    let len = slug.len();
    if len == 0 || len > ROLE_SLUG_MAX_CHARS || slug.contains("..") {
        return false;
    }
    let bytes = slug.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() || !bytes[len - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn pick_unique_copy_slug(base: &str, existing_user_slugs: &[&str]) -> String {
    let cleaned = if is_valid_role_slug(base) {
        base.to_string()
    } else {
        let derived = slugify_role_title(base);
        if is_valid_role_slug(&derived) {
            derived
        } else {
            "custom-role".to_string()
        }
    };
    if !existing_user_slugs.contains(&cleaned.as_str()) {
        return cleaned;
    }
    let with_custom = format!("{cleaned}-custom");
    if with_custom.len() <= ROLE_SLUG_MAX_CHARS
        && is_valid_role_slug(&with_custom)
        && !existing_user_slugs.contains(&with_custom.as_str())
    {
        return with_custom;
    }
    for n in 2..100 {
        let suffix = format!("-{n}");
        let max_base = ROLE_SLUG_MAX_CHARS.saturating_sub(suffix.len());
        let prefix: String = cleaned.chars().take(max_base).collect();
        let prefix = prefix.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        let candidate = format!("{prefix}{suffix}");
        if is_valid_role_slug(&candidate) && !existing_user_slugs.contains(&candidate.as_str()) {
            return candidate;
        }
    }
    cleaned
}

pub(crate) fn parse_need_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', '，', '\n']) {
        let item = part.trim();
        if !item.is_empty() && !out.iter().any(|existing| existing == item) {
            out.push(item.to_string());
        }
    }
    out
}

fn yaml_scalar(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let needs_quote = value.is_empty()
        || value.starts_with([
            ' ', '\t', '"', '\'', '#', '&', '*', '!', '|', '>', '%', '@', '`', '?', ',', '-',
        ])
        || value.ends_with([' ', '\t'])
        || value.contains([':', '\n', '\r'])
        || matches!(
            lower.as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
        )
        || value.parse::<f64>().is_ok();
    if needs_quote {
        serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
    } else {
        value.to_string()
    }
}

pub(crate) fn build_preview_markdown(draft: &RoleDraftValues) -> String {
    let mut lines = Vec::new();
    let title = draft.title.trim();
    if !title.is_empty() {
        lines.push(format!("name: {}", yaml_scalar(title)));
    }
    let desc = draft.description.trim();
    if !desc.is_empty() {
        lines.push(format!("description: {}", yaml_scalar(desc)));
    }
    let agent = draft.agent.trim();
    if !agent.is_empty() {
        lines.push(format!("agent: {}", yaml_scalar(agent)));
    }
    let model = draft.model.trim();
    if !model.is_empty() {
        lines.push(format!("model: {}", yaml_scalar(model)));
    }
    let effort = draft.effort.trim();
    if !effort.is_empty() {
        lines.push(format!("effort: {}", yaml_scalar(effort)));
    }
    if !draft.skills.is_empty() {
        lines.push("skills:".to_string());
        for skill in &draft.skills {
            lines.push(format!("  - {}", yaml_scalar(skill)));
        }
    }
    if !draft.mcp.is_empty() {
        lines.push("mcp:".to_string());
        for server in &draft.mcp {
            lines.push(format!("  - {}", yaml_scalar(server)));
        }
    }
    let body = draft.instructions.replace("\r\n", "\n").replace('\r', "\n");
    let body = body.trim();
    if lines.is_empty() {
        return if body.is_empty() {
            String::new()
        } else {
            format!("{body}\n")
        };
    }
    format!("---\n{}\n---\n\n{body}\n", lines.join("\n"))
}

pub(crate) fn validate_role_draft(
    draft: &RoleDraftValues,
    previous_slug: Option<&str>,
    existing_user_slugs: &[&str],
    preview_bytes: usize,
) -> Result<(), DraftValidationError> {
    let title = draft.title.trim();
    if title.is_empty() {
        return Err(DraftValidationError::TitleRequired);
    }
    if title.chars().count() > ROLE_TITLE_CHARS {
        return Err(DraftValidationError::TitleTooLong);
    }
    let slug = draft.slug.trim();
    if slug.is_empty() {
        return Err(DraftValidationError::SlugRequired);
    }
    if !is_valid_role_slug(slug) {
        return Err(DraftValidationError::SlugInvalid);
    }
    if previous_slug != Some(slug) && existing_user_slugs.contains(&slug) {
        return Err(DraftValidationError::SlugExists);
    }
    if draft.description.trim().chars().count() > ROLE_DESCRIPTION_CHARS {
        return Err(DraftValidationError::DescriptionTooLong);
    }
    if draft.agent.trim().chars().count() > ROLE_SUGGESTION_CHARS
        || draft.model.trim().chars().count() > ROLE_SUGGESTION_CHARS
        || draft.effort.trim().chars().count() > ROLE_SUGGESTION_CHARS
    {
        return Err(DraftValidationError::SuggestionTooLong);
    }
    if draft.skills.len() > ROLE_NEEDS_LIMIT || draft.mcp.len() > ROLE_NEEDS_LIMIT {
        return Err(DraftValidationError::NeedsTooMany);
    }
    if draft
        .skills
        .iter()
        .chain(draft.mcp.iter())
        .any(|item| item.chars().count() > ROLE_NEED_ITEM_CHARS)
    {
        return Err(DraftValidationError::NeedItemTooLong);
    }
    if draft.instructions.trim().is_empty() {
        return Err(DraftValidationError::InstructionsRequired);
    }
    if preview_bytes > ROLE_FILE_BYTES {
        return Err(DraftValidationError::TooLarge);
    }
    Ok(())
}

pub(crate) fn roles_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "A custom role with this slug already exists. Pick a different slug or refresh.",
            "已存在同名 slug 的自定义角色，请更换标识或刷新列表后重试。",
        ),
        "not_found" => t.tr(
            "This role no longer exists on the host. Refresh the list.",
            "该角色在本机已不存在，请刷新列表。",
        ),
        "operation_restricted" => t.tr(
            "Plugin-provided roles are read-only and cannot be modified or deleted directly.",
            "插件提供的角色为只读，不能直接修改或删除。",
        ),
        "empty_text" | "missing_text" => t.tr(
            "Role name and instructions cannot be empty.",
            "角色名称和角色说明不能为空。",
        ),
        "text_too_long" => t.tr(
            "Role content exceeds the allowed size limit (32 KiB).",
            "角色内容超出允许的大小限制（32 KiB）。",
        ),
        "invalid_request" => t.tr(
            "Check the role slug, name, dependencies, and instructions before retrying.",
            "请检查角色标识、名称、依赖项与指令内容后重试。",
        ),
        "invalid_response" => t.tr(
            "Received an unexpected roles response from the local host.",
            "本机服务返回了异常的角色数据。",
        ),
        _ => t.tr(
            "Could not complete the roles request. Check the local host and retry.",
            "角色请求失败，请检查本机服务后重试。",
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingSlot {
    token: u32,
    id: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MutationKind {
    Save { created: bool },
    Delete { slug: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MutationPending {
    token: u32,
    id: usize,
    kind: MutationKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListResponse {
    roles: Vec<LiveRole>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveResponse {
    role: LiveRole,
    #[serde(default)]
    roles: Option<Vec<LiveRole>>,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    refresh_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteResponse {
    deleted_slug: String,
    #[serde(default)]
    roles: Option<Vec<LiveRole>>,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    refresh_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Ignored,
    Updated,
    ReloadList,
    Saved { created: bool },
    Deleted,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) roles: Vec<LiveRole>,
    pub(crate) mode: RolesViewMode,
    pub(crate) error: Option<String>,
    pub(crate) action_error: Option<String>,
    pub(crate) refresh_warning: Option<String>,
    pub(crate) dirty: bool,
    active_row: Option<usize>,
    loaded_row: Option<usize>,
    failed_row: Option<usize>,
    list_pending: Option<PendingSlot>,
    reveal_pending: Option<PendingSlot>,
    mutation_pending: Option<MutationPending>,
    pub(crate) title_input: Option<Entity<InputState>>,
    pub(crate) slug_input: Option<Entity<InputState>>,
    pub(crate) description_input: Option<Entity<InputState>>,
    pub(crate) model_input: Option<Entity<InputState>>,
    pub(crate) skills_input: Option<Entity<InputState>>,
    pub(crate) mcp_input: Option<Entity<InputState>>,
    pub(crate) instructions_input: Option<Entity<TextareaState>>,
    inputs_locale_zh: Option<bool>,
    syncing_slug: bool,
    subscriptions: Vec<Subscription>,
}

impl State {
    pub(crate) fn is_loaded_for(&self, row: usize) -> bool {
        self.loaded_row == Some(row)
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.list_pending.is_some()
    }

    pub(crate) fn is_saving(&self) -> bool {
        matches!(
            self.mutation_pending.as_ref().map(|m| &m.kind),
            Some(MutationKind::Save { .. })
        )
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(crate) fn user_roles(&self) -> impl Iterator<Item = &LiveRole> {
        self.roles.iter().filter(|r| r.is_user())
    }

    pub(crate) fn plugin_roles(&self) -> impl Iterator<Item = &LiveRole> {
        self.roles.iter().filter(|r| r.is_plugin())
    }

    pub(crate) fn user_slugs(&self) -> Vec<&str> {
        self.user_roles().map(|r| r.slug.as_str()).collect()
    }

    pub(crate) fn switch_row(&mut self, row: usize) {
        if self.active_row == Some(row) {
            return;
        }
        let had_prev = self.active_row.is_some();
        self.active_row = Some(row);
        self.loaded_row = None;
        self.failed_row = None;
        self.list_pending = None;
        self.reveal_pending = None;
        self.mutation_pending = None;
        if had_prev {
            self.roles.clear();
            self.mode = RolesViewMode::List;
            self.error = None;
            self.action_error = None;
            self.refresh_warning = None;
        }
        self.dirty = true;
    }

    pub(crate) fn leave_editor(&mut self) {
        self.mode = RolesViewMode::List;
        self.action_error = None;
        self.subscriptions.clear();
        self.inputs_locale_zh = None;
        self.title_input = None;
        self.slug_input = None;
        self.description_input = None;
        self.model_input = None;
        self.skills_input = None;
        self.mcp_input = None;
        self.instructions_input = None;
        self.syncing_slug = false;
    }

    fn save_preview(&mut self, draft: RoleDraftValues, previous_slug: Option<&str>) {
        let value = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
        let slug = draft.slug.trim().to_owned();
        if let Some(previous) = previous_slug
            && previous != slug
        {
            self.roles
                .retain(|role| !role.is_user() || role.slug != previous);
        }
        self.upsert_user_role(LiveRole {
            ref_name: slug.clone(),
            slug,
            title: draft.title.trim().to_owned(),
            description: draft.description.trim().to_owned(),
            suggests: RoleSuggests {
                agent: value(&draft.agent),
                model: value(&draft.model),
                effort: value(&draft.effort),
            },
            needs: RoleNeeds {
                skills: draft.skills,
                mcp: draft.mcp,
            },
            body: draft.instructions.trim().to_owned(),
            origin: RoleOrigin {
                kind: "user".into(),
                plugin_id: None,
                plugin_name: None,
                plugin_title: None,
            },
            editable: true,
        });
        self.leave_editor();
    }

    fn upsert_user_role(&mut self, role: LiveRole) {
        if let Some(slot) = self
            .roles
            .iter_mut()
            .find(|r| r.is_user() && r.slug == role.slug)
        {
            *slot = role;
        } else {
            self.roles.insert(0, role);
        }
    }

    fn apply_response(
        &mut self,
        id: usize,
        current_row: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        if token == 0 {
            return ApplyOutcome::Ignored;
        }

        if self.list_pending == Some(PendingSlot { token, id }) {
            self.list_pending = None;
            if id != current_row {
                self.dirty = true;
                return ApplyOutcome::ReloadList;
            }
            match result {
                Ok(value) => match serde_json::from_value::<ListResponse>(value) {
                    Ok(parsed) => {
                        self.roles = parsed.roles;
                        self.loaded_row = Some(id);
                        self.failed_row = None;
                        self.error = None;
                        self.refresh_warning = None;
                        self.dirty = false;
                        return ApplyOutcome::Updated;
                    }
                    Err(_) => {
                        self.failed_row = Some(id);
                        self.error = Some("invalid_response".into());
                        return ApplyOutcome::Updated;
                    }
                },
                Err(code) => {
                    self.failed_row = Some(id);
                    self.error = Some(code);
                    return ApplyOutcome::Updated;
                }
            }
        }

        if let Some(pending) = self
            .mutation_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if id != current_row {
                self.dirty = true;
                return ApplyOutcome::ReloadList;
            }
            match pending.kind {
                MutationKind::Save { created } => match result {
                    Ok(value) => match serde_json::from_value::<SaveResponse>(value) {
                        Ok(parsed) => {
                            if parsed.refreshed
                                && let Some(all) = parsed.roles
                            {
                                self.roles = all;
                                self.loaded_row = Some(id);
                                self.failed_row = None;
                                self.refresh_warning = None;
                            } else {
                                self.upsert_user_role(parsed.role);
                                self.refresh_warning = Some(
                                    parsed
                                        .refresh_error
                                        .unwrap_or_else(|| "request_failed".into()),
                                );
                            }
                            self.mode = RolesViewMode::List;
                            self.action_error = None;
                            self.error = None;
                            return ApplyOutcome::Saved { created };
                        }
                        Err(_) => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
                MutationKind::Delete { slug } => match result {
                    Ok(value) => match serde_json::from_value::<DeleteResponse>(value) {
                        Ok(parsed) if parsed.deleted_slug == slug => {
                            if parsed.refreshed
                                && let Some(all) = parsed.roles
                            {
                                self.roles = all;
                                self.loaded_row = Some(id);
                                self.failed_row = None;
                                self.refresh_warning = None;
                            } else {
                                self.roles.retain(|r| !(r.is_user() && r.slug == slug));
                                self.refresh_warning = Some(
                                    parsed
                                        .refresh_error
                                        .unwrap_or_else(|| "request_failed".into()),
                                );
                            }
                            if matches!(
                                &self.mode,
                                RolesViewMode::Editor(EditorContext {
                                    kind: EditorKind::Edit { previous_slug },
                                    ..
                                }) if previous_slug == &slug
                            ) {
                                self.mode = RolesViewMode::List;
                            }
                            self.action_error = None;
                            return ApplyOutcome::Deleted;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
            }
        }

        ApplyOutcome::Ignored
    }
}

impl Workbench {
    pub(crate) fn ensure_live_roles_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_roles.switch_row(id);

        if self.live_roles.list_pending.is_none()
            && (self.live_roles.dirty
                || (!self.live_roles.is_loaded_for(id) && self.live_roles.failed_row != Some(id)))
        {
            self.live_roles.dirty = false;
            if let Some(token) = self.send_service("roles", id, json!({ "action": "list" }), cx) {
                self.live_roles.list_pending = Some(PendingSlot { token, id });
            }
        }
    }

    pub(crate) fn show_role_path(&mut self, slug: Option<&str>, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_roles.reveal_pending.is_some()
        {
            return;
        }
        let mut data = json!({"action":"show"});
        if let Some(slug) = slug {
            data["slug"] = json!(slug);
        }
        let id = self.active;
        if let Some(token) = self.send_service("roles", id, data, cx) {
            self.live_roles.reveal_pending = Some(PendingSlot { token, id });
        }
    }

    pub(crate) fn refresh_live_roles(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_roles.active_row = Some(id);
        self.live_roles.dirty = false;
        self.live_roles.failed_row = None;
        self.live_roles.error = None;
        self.live_roles.refresh_warning = None;
        if let Some(token) = self.send_service("roles", id, json!({ "action": "list" }), cx) {
            self.live_roles.list_pending = Some(PendingSlot { token, id });
            cx.notify();
        }
    }

    pub(crate) fn ensure_live_roles_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let title_ph = t.setting("roles.editor.titlePlaceholder");
        let slug_ph = t.setting("roles.editor.slugPlaceholder");
        let desc_ph = t.setting("roles.editor.descriptionPlaceholder");
        let model_ph = t.setting("roles.editor.modelPlaceholder");
        let skills_ph = t.setting("roles.editor.skillsPlaceholder");
        let mcp_ph = t.setting("roles.editor.mcpPlaceholder");
        let body_ph = t.setting("roles.editor.instructionsPlaceholder");

        if self.live_roles.title_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(title_ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let should_sync = matches!(
                            &this.live_roles.mode,
                            RolesViewMode::Editor(EditorContext {
                                slug_touched: false,
                                ..
                            })
                        );
                        if should_sync {
                            let generated = slugify_role_title(&state.read(cx).value());
                            if !generated.is_empty()
                                && let Some(slug_ent) = this.live_roles.slug_input.clone()
                            {
                                this.live_roles.syncing_slug = true;
                                slug_ent.update(cx, |s, cx| s.set_value(generated, window, cx));
                                this.live_roles.syncing_slug = false;
                            }
                        }
                        this.live_roles.action_error = None;
                        cx.notify();
                    }
                },
            );
            self.live_roles.subscriptions.push(sub);
            self.live_roles.title_input = Some(ent);
        }

        if self.live_roles.slug_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(slug_ph));
            let sub = cx.subscribe_in(&ent, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if !this.live_roles.syncing_slug
                        && let RolesViewMode::Editor(ref mut editor) = this.live_roles.mode
                    {
                        editor.slug_touched = true;
                    }
                    this.live_roles.action_error = None;
                    cx.notify();
                }
            });
            self.live_roles.subscriptions.push(sub);
            self.live_roles.slug_input = Some(ent);
        }

        if self.live_roles.description_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(desc_ph));
            let sub = cx.subscribe_in(&ent, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_roles.action_error = None;
                    cx.notify();
                }
            });
            self.live_roles.subscriptions.push(sub);
            self.live_roles.description_input = Some(ent);
        }

        if self.live_roles.model_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(model_ph));
            let sub = cx.subscribe_in(&ent, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_roles.action_error = None;
                    cx.notify();
                }
            });
            self.live_roles.subscriptions.push(sub);
            self.live_roles.model_input = Some(ent);
        }

        if self.live_roles.skills_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(skills_ph));
            let sub = cx.subscribe_in(&ent, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_roles.action_error = None;
                    cx.notify();
                }
            });
            self.live_roles.subscriptions.push(sub);
            self.live_roles.skills_input = Some(ent);
        }

        if self.live_roles.mcp_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(mcp_ph));
            let sub = cx.subscribe_in(&ent, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_roles.action_error = None;
                    cx.notify();
                }
            });
            self.live_roles.subscriptions.push(sub);
            self.live_roles.mcp_input = Some(ent);
        }

        if self.live_roles.instructions_input.is_none() {
            let ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(6, 14)
                    .placeholder(body_ph)
            });
            let sub = cx.subscribe_in(&ent, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_roles.action_error = None;
                    cx.notify();
                }
            });
            self.live_roles.subscriptions.push(sub);
            self.live_roles.instructions_input = Some(ent);
        }

        if self.live_roles.inputs_locale_zh != Some(t.zh) {
            self.live_roles.inputs_locale_zh = Some(t.zh);
            if let Some(ent) = self.live_roles.title_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(title_ph, window, cx));
            }
            if let Some(ent) = self.live_roles.slug_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(slug_ph, window, cx));
            }
            if let Some(ent) = self.live_roles.description_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(desc_ph, window, cx));
            }
            if let Some(ent) = self.live_roles.model_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(model_ph, window, cx));
            }
            if let Some(ent) = self.live_roles.skills_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(skills_ph, window, cx));
            }
            if let Some(ent) = self.live_roles.mcp_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(mcp_ph, window, cx));
            }
            if let Some(ent) = self.live_roles.instructions_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(body_ph, window, cx));
            }
        }
    }

    fn set_live_role_editor_fields(
        &mut self,
        values: &RoleDraftValues,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_roles_inputs(window, cx);
        self.live_roles.syncing_slug = true;
        if let Some(ent) = self.live_roles.title_input.clone() {
            ent.update(cx, |s, cx| s.set_value(values.title.clone(), window, cx));
        }
        if let Some(ent) = self.live_roles.slug_input.clone() {
            ent.update(cx, |s, cx| s.set_value(values.slug.clone(), window, cx));
        }
        if let Some(ent) = self.live_roles.description_input.clone() {
            ent.update(cx, |s, cx| {
                s.set_value(values.description.clone(), window, cx)
            });
        }
        if let Some(ent) = self.live_roles.model_input.clone() {
            ent.update(cx, |s, cx| s.set_value(values.model.clone(), window, cx));
        }
        if let Some(ent) = self.live_roles.skills_input.clone() {
            let joined = values.skills.join(", ");
            ent.update(cx, |s, cx| s.set_value(joined, window, cx));
        }
        if let Some(ent) = self.live_roles.mcp_input.clone() {
            let joined = values.mcp.join(", ");
            ent.update(cx, |s, cx| s.set_value(joined, window, cx));
        }
        if let Some(ent) = self.live_roles.instructions_input.clone() {
            ent.update(cx, |s, cx| {
                s.set_value(values.instructions.clone(), window, cx)
            });
        }
        self.live_roles.syncing_slug = false;
        if let Some(ent) = self.live_roles.title_input.clone() {
            ent.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    pub(crate) fn open_live_role_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = RoleDraftValues {
            title: String::new(),
            slug: String::new(),
            description: String::new(),
            agent: String::new(),
            model: String::new(),
            effort: String::new(),
            skills: Vec::new(),
            mcp: Vec::new(),
            instructions: String::new(),
        };
        self.live_roles.mode = RolesViewMode::Editor(EditorContext {
            kind: EditorKind::Create,
            slug_touched: false,
            show_validation: false,
            agent: String::new(),
            effort: String::new(),
        });
        self.live_roles.action_error = None;
        self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
        self.set_live_role_editor_fields(&draft, window, cx);
        cx.notify();
    }

    pub(crate) fn open_live_role_template(
        &mut self,
        tpl: RoleStarterTemplate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let existing = self.live_roles.user_slugs();
        let slug = pick_unique_copy_slug(tpl.slug, &existing);
        let draft = RoleDraftValues {
            title: t.setting(tpl.title).to_string(),
            slug,
            description: t.setting(tpl.description).to_string(),
            agent: String::new(),
            model: String::new(),
            effort: String::new(),
            skills: Vec::new(),
            mcp: Vec::new(),
            instructions: t.setting(tpl.instructions).to_string(),
        };
        self.live_roles.mode = RolesViewMode::Editor(EditorContext {
            kind: EditorKind::Create,
            slug_touched: true,
            show_validation: false,
            agent: String::new(),
            effort: String::new(),
        });
        self.live_roles.action_error = None;
        self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
        self.set_live_role_editor_fields(&draft, window, cx);
        cx.notify();
    }

    pub(crate) fn open_live_role_edit(
        &mut self,
        slug: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(role) = self
            .live_roles
            .roles
            .iter()
            .find(|r| r.is_user() && r.slug == slug)
            .cloned()
        else {
            return;
        };
        let agent = role.suggests.agent.clone().unwrap_or_default();
        let effort = role.suggests.effort.clone().unwrap_or_default();
        let draft = RoleDraftValues {
            title: role.title,
            slug: role.slug.clone(),
            description: role.description,
            agent: agent.clone(),
            model: role.suggests.model.unwrap_or_default(),
            effort: effort.clone(),
            skills: role.needs.skills,
            mcp: role.needs.mcp,
            instructions: role.body,
        };
        self.live_roles.mode = RolesViewMode::Editor(EditorContext {
            kind: EditorKind::Edit {
                previous_slug: role.slug,
            },
            slug_touched: true,
            show_validation: false,
            agent,
            effort,
        });
        self.live_roles.action_error = None;
        self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
        self.set_live_role_editor_fields(&draft, window, cx);
        cx.notify();
    }

    pub(crate) fn open_live_role_copy(
        &mut self,
        ref_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(role) = self
            .live_roles
            .roles
            .iter()
            .find(|r| r.ref_name == ref_name)
            .cloned()
        else {
            return;
        };
        let existing = self.live_roles.user_slugs();
        let copy_slug = pick_unique_copy_slug(&role.slug, &existing);
        let agent = role.suggests.agent.clone().unwrap_or_default();
        let effort = role.suggests.effort.clone().unwrap_or_default();
        let source_plugin = role.origin.plugin_label().map(str::to_string);
        let draft = RoleDraftValues {
            title: role.title,
            slug: copy_slug,
            description: role.description,
            agent: agent.clone(),
            model: role.suggests.model.unwrap_or_default(),
            effort: effort.clone(),
            skills: role.needs.skills,
            mcp: role.needs.mcp,
            instructions: role.body,
        };
        self.live_roles.mode = RolesViewMode::Editor(EditorContext {
            kind: EditorKind::Copy { source_plugin },
            slug_touched: true,
            show_validation: false,
            agent,
            effort,
        });
        self.live_roles.action_error = None;
        self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
        self.set_live_role_editor_fields(&draft, window, cx);
        cx.notify();
    }

    pub(crate) fn close_live_role_editor(&mut self, cx: &mut Context<Self>) {
        self.live_roles.leave_editor();
        self.settings.open_menu = None;
        self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn read_live_role_draft(&self, cx: &Context<Self>) -> RoleDraftValues {
        let (agent, effort) = match &self.live_roles.mode {
            RolesViewMode::Editor(ed) => (ed.agent.clone(), ed.effort.clone()),
            RolesViewMode::List => (String::new(), String::new()),
        };
        let read_in = |ent: &Option<Entity<InputState>>| {
            ent.as_ref()
                .map(|e| e.read(cx).value().to_string())
                .unwrap_or_default()
        };
        let instructions = self
            .live_roles
            .instructions_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        RoleDraftValues {
            title: read_in(&self.live_roles.title_input),
            slug: read_in(&self.live_roles.slug_input),
            description: read_in(&self.live_roles.description_input),
            agent,
            model: read_in(&self.live_roles.model_input),
            effort,
            skills: parse_need_list(&read_in(&self.live_roles.skills_input)),
            mcp: parse_need_list(&read_in(&self.live_roles.mcp_input)),
            instructions,
        }
    }

    pub(crate) fn submit_live_role_editor(&mut self, cx: &mut Context<Self>) {
        if (self.live.is_some() && !self.services_ready()) || self.live_roles.is_mutating() {
            return;
        }
        let RolesViewMode::Editor(editor) = self.live_roles.mode.clone() else {
            return;
        };
        let draft = self.read_live_role_draft(cx);
        let preview = build_preview_markdown(&draft);
        let previous_slug = match &editor.kind {
            EditorKind::Edit { previous_slug } => Some(previous_slug.as_str()),
            EditorKind::Create | EditorKind::Copy { .. } => None,
        };
        let existing_slugs = self.live_roles.user_slugs();
        if validate_role_draft(&draft, previous_slug, &existing_slugs, preview.len()).is_err() {
            if let RolesViewMode::Editor(ref mut ed) = self.live_roles.mode {
                ed.show_validation = true;
            }
            cx.notify();
            return;
        }

        let (mode_wire, created) = match &editor.kind {
            EditorKind::Edit { .. } => ("edit", false),
            EditorKind::Create | EditorKind::Copy { .. } => ("create", true),
        };

        if self.live.is_none() {
            self.live_roles.save_preview(draft, previous_slug);
            self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
            self.notice(
                self.theme.setting(if created {
                    "roles.toast.created"
                } else {
                    "roles.toast.updated"
                }),
                cx,
            );
            cx.notify();
            return;
        }

        let mut suggests = serde_json::Map::new();
        if !draft.agent.trim().is_empty() {
            suggests.insert("agent".into(), json!(draft.agent.trim()));
        }
        if !draft.model.trim().is_empty() {
            suggests.insert("model".into(), json!(draft.model.trim()));
        }
        if !draft.effort.trim().is_empty() {
            suggests.insert("effort".into(), json!(draft.effort.trim()));
        }

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("save"));
        payload.insert("mode".into(), json!(mode_wire));
        payload.insert("slug".into(), json!(draft.slug.trim()));
        if let Some(prev) = previous_slug {
            payload.insert("previousSlug".into(), json!(prev));
        }
        payload.insert("title".into(), json!(draft.title.trim()));
        if !draft.description.trim().is_empty() {
            payload.insert("description".into(), json!(draft.description.trim()));
        }
        if !suggests.is_empty() {
            payload.insert("suggests".into(), Value::Object(suggests));
        }
        payload.insert(
            "needs".into(),
            json!({ "skills": draft.skills, "mcp": draft.mcp }),
        );
        payload.insert("body".into(), json!(draft.instructions.trim()));

        let id = self.active;
        if let Some(token) = self.send_service("roles", id, Value::Object(payload), cx) {
            self.live_roles.action_error = None;
            self.live_roles.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::Save { created },
            });
            cx.notify();
        }
    }

    pub(crate) fn prompt_delete_live_role(
        &mut self,
        slug: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.settings.request_confirmation(
            t.setting("roles.deleteConfirm.title")
                .replace("{{title}}", &title),
            t.setting("roles.deleteConfirm.description"),
            t.setting("roles.deleteConfirm.confirm"),
            window,
            cx,
            move |this, _, cx| this.delete_role(slug, cx),
        );
    }

    fn delete_role(&mut self, slug: String, cx: &mut Context<Self>) {
        if (self.live.is_some() && !self.services_ready())
            || self.live_roles.is_mutating()
            || !self.live_roles.user_roles().any(|role| role.slug == slug)
        {
            return;
        }
        if self.live.is_none() {
            self.live_roles
                .roles
                .retain(|role| !role.is_user() || role.slug != slug);
            self.live_roles.leave_editor();
            self.settings.scroll_epoch = self.settings.scroll_epoch.wrapping_add(1);
            self.notice(self.theme.setting("roles.toast.deleted"), cx);
            cx.notify();
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "roles",
            id,
            json!({
                "action": "delete",
                "slug": slug,
                "confirmed": true,
            }),
            cx,
        ) {
            self.live_roles.action_error = None;
            self.live_roles.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::Delete { slug },
            });
            cx.notify();
        }
    }

    pub(crate) fn receive_roles(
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
        if self.live_roles.reveal_pending == Some(PendingSlot { id, token }) {
            self.live_roles.reveal_pending = None;
            if id == self.active && !result.is_ok_and(|response| response["shown"] == true) {
                self.notice(
                    self.theme
                        .tr("Could not open the role folder.", "无法打开角色目录。"),
                    cx,
                );
            }
            return;
        }
        match self
            .live_roles
            .apply_response(id, self.active, token, result)
        {
            ApplyOutcome::Ignored => {}
            ApplyOutcome::Updated | ApplyOutcome::ReloadList => {
                cx.notify();
            }
            ApplyOutcome::Saved { created } => {
                self.close_live_role_editor(cx);
                let msg = if created {
                    self.theme.setting("roles.toast.created")
                } else {
                    self.theme.setting("roles.toast.updated")
                };
                self.notice(msg, cx);
                cx.notify();
            }
            ApplyOutcome::Deleted => {
                self.close_live_role_editor(cx);
                let msg = self.theme.setting("roles.toast.deleted");
                self.notice(msg, cx);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_role_json(slug: &str, plugin: bool) -> Value {
        json!({
            "ref": if plugin { format!("sec:{slug}") } else { slug.to_string() },
            "slug": slug,
            "title": if plugin { "Security Auditor" } else { "Code Reviewer" },
            "description": "Strict checks",
            "suggests": { "agent": "codex", "model": "gpt-5", "effort": "high" },
            "needs": { "skills": ["review"], "mcp": ["github"] },
            "body": "Inspect correctness and security boundaries first.",
            "origin": if plugin {
                json!({
                    "kind": "plugin",
                    "pluginId": "plugin.sec",
                    "pluginName": "sec",
                    "pluginTitle": "Security Pack"
                })
            } else {
                json!({ "kind": "user" })
            },
            "editable": !plugin
        })
    }

    #[test]
    fn preview_edit_preserves_dependencies_and_replaces_the_previous_slug() {
        let mut state = State::default();
        let mut draft = RoleDraftValues {
            slug: "review".into(),
            title: "Review".into(),
            description: "Review work.".into(),
            agent: "codex".into(),
            model: "custom".into(),
            effort: "medium".into(),
            skills: vec!["review".into()],
            mcp: vec!["docs".into()],
            instructions: "Check changes.".into(),
        };
        state.save_preview(draft.clone(), None);
        draft.slug = "reviewer".into();
        state.save_preview(draft, Some("review"));
        assert_eq!(state.user_slugs(), ["reviewer"]);
        assert_eq!(state.roles[0].needs.skills, ["review"]);
        assert_eq!(state.roles[0].needs.mcp, ["docs"]);
        assert_eq!(state.roles[0].suggests.effort.as_deref(), Some("medium"));
        assert!(matches!(state.mode, RolesViewMode::List));
    }

    #[test]
    fn slugify_validation_and_unique_copy_slug_match_host_rules() {
        assert_eq!(slugify_role_title("Code Reviewer!"), "code-reviewer");
        assert_eq!(slugify_role_title("a..b / c"), "a.b-c");
        assert!(is_valid_role_slug("code-reviewer"));
        assert!(is_valid_role_slug("v1.2_beta"));
        assert!(!is_valid_role_slug(""));
        assert!(!is_valid_role_slug("../escape"));
        assert!(!is_valid_role_slug("bad/slash"));
        assert!(!is_valid_role_slug("-leading"));
        assert!(!is_valid_role_slug(&"a".repeat(65)));

        let taken = ["code-reviewer", "code-reviewer-custom", "code-reviewer-2"];
        assert_eq!(
            pick_unique_copy_slug("code-reviewer", &taken),
            "code-reviewer-3"
        );
        assert_eq!(
            parse_need_list("git, review，git\nsecurity "),
            vec!["git", "review", "security"]
        );

        let mut draft = RoleDraftValues {
            title: "Code Reviewer".into(),
            slug: "code-reviewer".into(),
            description: "Strict".into(),
            agent: "codex".into(),
            model: "gpt-5".into(),
            effort: "high".into(),
            skills: vec!["review".into()],
            mcp: vec!["github".into()],
            instructions: "Check invariants.".into(),
        };
        let preview = build_preview_markdown(&draft);
        assert!(preview.contains("skills:\n  - review"));
        assert!(preview.contains("mcp:\n  - github"));
        assert_eq!(
            validate_role_draft(&draft, None, &["code-reviewer"], preview.len()),
            Err(DraftValidationError::SlugExists)
        );
        assert_eq!(
            validate_role_draft(
                &draft,
                Some("code-reviewer"),
                &["code-reviewer"],
                preview.len()
            ),
            Ok(())
        );
        draft.instructions = "   ".into();
        assert_eq!(
            validate_role_draft(
                &draft,
                Some("code-reviewer"),
                &["code-reviewer"],
                preview.len()
            ),
            Err(DraftValidationError::InstructionsRequired)
        );
        draft.instructions = "ok".into();
        assert_eq!(
            validate_role_draft(
                &draft,
                Some("code-reviewer"),
                &["code-reviewer"],
                ROLE_FILE_BYTES + 1
            ),
            Err(DraftValidationError::TooLarge)
        );
    }

    #[test]
    fn apply_response_enforces_token_row_isolation_and_readback_states() {
        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 11, id: 0 });

        // Wrong token is ignored.
        assert_eq!(
            state.apply_response(0, 0, 99, Ok(json!({ "roles": [] }))),
            ApplyOutcome::Ignored
        );
        assert!(state.list_pending.is_some());

        // Real list populates roles and clears error.
        let res = state.apply_response(
            0,
            0,
            11,
            Ok(json!({
                "roles": [sample_role_json("code-reviewer", false), sample_role_json("sec-audit", true)]
            })),
        );
        assert_eq!(res, ApplyOutcome::Updated);
        assert!(state.is_loaded_for(0));
        assert_eq!(state.roles.len(), 2);
        assert_eq!(state.user_roles().count(), 1);
        assert_eq!(state.plugin_roles().count(), 1);

        // Save with refreshed read-back closes editor and updates list.
        state.mode = RolesViewMode::Editor(EditorContext {
            kind: EditorKind::Create,
            slug_touched: true,
            show_validation: false,
            agent: String::new(),
            effort: String::new(),
        });
        state.mutation_pending = Some(MutationPending {
            token: 12,
            id: 0,
            kind: MutationKind::Save { created: true },
        });
        let save_res = state.apply_response(
            0,
            0,
            12,
            Ok(json!({
                "role": sample_role_json("architect", false),
                "roles": [sample_role_json("architect", false), sample_role_json("sec-audit", true)],
                "refreshed": true
            })),
        );
        assert_eq!(save_res, ApplyOutcome::Saved { created: true });
        assert_eq!(state.mode, RolesViewMode::List);
        assert!(state.refresh_warning.is_none());
        assert!(state.roles.iter().any(|r| r.slug == "architect"));

        // Save with failed read-back surfaces explicit refresh warning.
        state.mutation_pending = Some(MutationPending {
            token: 13,
            id: 0,
            kind: MutationKind::Save { created: false },
        });
        let warn_res = state.apply_response(
            0,
            0,
            13,
            Ok(json!({
                "role": sample_role_json("architect", false),
                "refreshed": false,
                "refreshError": "session_busy"
            })),
        );
        assert_eq!(warn_res, ApplyOutcome::Saved { created: false });
        assert_eq!(state.refresh_warning.as_deref(), Some("session_busy"));

        // Row switch discards previous row state and ignores stale responses.
        state.switch_row(1);
        assert!(state.roles.is_empty());
        assert!(!state.is_loaded_for(1));
        state.list_pending = Some(PendingSlot { token: 14, id: 0 });
        let stale = state.apply_response(0, 1, 14, Ok(json!({ "roles": [] })));
        assert_eq!(stale, ApplyOutcome::ReloadList);
        assert!(!state.is_loaded_for(1));

        // Delete error surfaces code without silently removing role.
        state
            .roles
            .push(serde_json::from_value(sample_role_json("architect", false)).unwrap());
        state.mutation_pending = Some(MutationPending {
            token: 15,
            id: 1,
            kind: MutationKind::Delete {
                slug: "architect".into(),
            },
        });
        let del_err = state.apply_response(1, 1, 15, Err("operation_restricted".into()));
        assert_eq!(del_err, ApplyOutcome::Updated);
        assert_eq!(state.action_error.as_deref(), Some("operation_restricted"));
        assert_eq!(state.roles.len(), 1);
    }
}
