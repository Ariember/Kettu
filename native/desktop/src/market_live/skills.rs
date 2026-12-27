//! Independent Marketplace Skills submodule (`crate::market_live::skills`).
//! Owns Skills state, `"skills.*"` service protocol handling, entry points for
//! catalog/community/local/GitHub/external skills, terminal CLI symlink sync,
//! updates, 7-day rollbacks, uninstall with undo, and the GPUI management UI.

mod actions;
mod dialogs;
pub(crate) mod markdown;
mod model;
mod view;

use std::collections::{BTreeMap, HashMap};

use gpui::{Entity, ScrollHandle, Subscription};
use gpui_component::input::InputState;

use self::markdown::CachedSkillMarkdown;
use self::model::{
    ActiveDialog, PendingKind, SkillDetailResponse, SkillDetailTarget, SkillGroupBy,
    SkillsStateResponse, UndoBanner,
};

pub(super) const INITIAL_INSTALLED_VISIBLE: usize = 100;
pub(super) const GROUP_SKILLS_FROM: usize = 12;
pub(super) const INITIAL_FILES_VISIBLE: usize = 80;
pub(super) const INITIAL_DIALOG_ITEMS_VISIBLE: usize = 24;

#[derive(Default)]
pub(crate) struct State {
    pub(super) bound_row: Option<usize>,
    pub(super) pending: HashMap<(usize, u32), PendingKind>,
    pub(super) snapshot: Option<SkillsStateResponse>,
    pub(super) error: Option<String>,

    pub(super) active_detail: Option<SkillDetailTarget>,
    pub(super) detail: Option<SkillDetailResponse>,
    pub(super) parse_job: Option<gpui::Task<()>>,
    pub(super) detail_md: CachedSkillMarkdown,
    pub(super) detail_about_md: CachedSkillMarkdown,
    pub(super) detail_error: Option<String>,
    pub(super) detail_files_expanded: bool,
    pub(super) detail_files_visible: usize,

    pub(super) publisher_filter: Option<String>,
    pub(super) publishers_expanded: bool,
    pub(super) installed_visible_limit: usize,
    pub(super) local_preview_visible: usize,
    pub(super) github_items_visible: usize,
    pub(super) group_by: SkillGroupBy,
    pub(super) unused_only: bool,
    pub(super) group_overrides: BTreeMap<String, bool>,

    pub(super) dialog: Option<ActiveDialog>,
    pub(super) undo_banner: Option<UndoBanner>,

    pub(super) scroll: ScrollHandle,
    pub(super) detail_scroll: ScrollHandle,
    pub(super) search_input: Option<Entity<InputState>>,
    pub(super) _search_sub: Option<Subscription>,
    pub(super) github_input: Option<Entity<InputState>>,
    pub(super) _github_sub: Option<Subscription>,
    pub(super) local_path_input: Option<Entity<InputState>>,
    pub(super) _local_path_sub: Option<Subscription>,
    pub(super) new_name_input: Option<Entity<InputState>>,
    pub(super) _new_name_sub: Option<Subscription>,
}

impl State {
    fn grouping(&self, count: usize) -> SkillGroupBy {
        if self.unused_only || count < GROUP_SKILLS_FROM {
            SkillGroupBy::None
        } else {
            self.group_by
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn is_state_loading(&self) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::State))
    }

    pub(super) fn is_detail_loading(&self) -> bool {
        self.parse_job.is_some()
            || self
                .pending
                .values()
                .any(|kind| matches!(kind, PendingKind::Detail(target) if self.active_detail.as_ref() == Some(target)))
    }

    pub(super) fn is_detail_chunk_loading(&self) -> bool {
        self.parse_job.is_some()
            || self
                .pending
                .values()
                .any(|kind| matches!(kind, PendingKind::DetailChunk(target) if self.active_detail.as_ref() == Some(target)))
    }

    pub(super) fn is_skill_busy(&self, skill_id: &str) -> bool {
        self.pending.values().any(|kind| match kind {
            PendingKind::InstallCatalog(id)
            | PendingKind::InstallCommunity(id)
            | PendingKind::SetEnabled(id)
            | PendingKind::SetAgents(id)
            | PendingKind::CheckSkillUpdate(id)
            | PendingKind::Update(id)
            | PendingKind::Reload(id)
            | PendingKind::RollBack(id)
            | PendingKind::Uninstall(id) => id == skill_id,
            PendingKind::SyncLocal | PendingKind::SetEnabledBatch => true,
            _ => false,
        })
    }

    pub(super) fn is_external_busy(&self, handle: &str) -> bool {
        self.pending.values().any(|kind| match kind {
            PendingKind::ImportExternal(h) => h == handle,
            PendingKind::ImportExternalAll => true,
            _ => false,
        })
    }

    pub(super) fn is_terminal_busy(&self, agent_id: &str) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::SetTerminalSync(id) if id == agent_id))
    }

    pub(super) fn is_builtin_busy(&self, name: &str) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::SetBuiltinEnabled(n) if n == name))
    }

    pub(super) fn is_checking_updates(&self) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::CheckUpdates))
    }

    pub(super) fn reset_transient(&mut self) {
        self.pending.clear();
        self.active_detail = None;
        self.detail = None;
        self.parse_job = None;
        self.detail_md = CachedSkillMarkdown::default();
        self.detail_about_md = CachedSkillMarkdown::default();
        self.detail_error = None;
        self.detail_files_expanded = false;
        self.detail_files_visible = INITIAL_FILES_VISIBLE;
        self.unused_only = false;
        self.dialog = None;
    }

    pub(crate) fn installed_count(&self) -> usize {
        self.snapshot.as_ref().map_or(0, |s| s.installed.len())
    }
}

#[cfg(test)]
mod tests {
    use super::model::{
        InstalledSkill, SkillAgentOption, SkillAgents, SkillDetailTarget, SkillsStateResponse,
        format_bytes, format_who_can_use, skill_matches_query,
    };
    use super::*;
    use crate::ui::Theme;
    use serde_json::json;

    #[test]
    fn small_and_unused_lists_keep_the_chosen_grouping_for_the_full_list() {
        let mut state = State {
            group_by: SkillGroupBy::Publisher,
            ..Default::default()
        };
        assert_eq!(state.grouping(11), SkillGroupBy::None);
        assert_eq!(state.grouping(12), SkillGroupBy::Publisher);
        state.unused_only = true;
        assert_eq!(state.grouping(12), SkillGroupBy::None);
        state.unused_only = false;
        assert_eq!(state.grouping(12), SkillGroupBy::Publisher);
    }

    #[test]
    fn pending_tokens_match_exact_row_and_token() {
        let mut state = State::default();
        state.pending.insert(
            (2, 11),
            PendingKind::SetEnabled("anthropics/skills:pdf".into()),
        );
        assert!(state.is_skill_busy("anthropics/skills:pdf"));
        assert!(!state.is_skill_busy("other/skills:x"));
        assert!(state.pending.remove(&(3, 11)).is_none());
        assert!(state.pending.remove(&(2, 12)).is_none());
        assert!(state.pending.remove(&(2, 11)).is_some());
        assert!(!state.is_busy());
    }

    #[test]
    fn skill_agents_toggle_roundtrips_all_and_subset() {
        let options = vec![
            SkillAgentOption {
                id: "claude-code".into(),
                harness: "claude-code".into(),
                name: "Claude Code".into(),
            },
            SkillAgentOption {
                id: "codex".into(),
                harness: "codex".into(),
                name: "Codex".into(),
            },
        ];
        let all = SkillAgents::default();
        assert!(all.is_all());
        assert!(all.includes("claude-code"));

        let subset = all.toggled("codex", &options);
        assert_eq!(subset, SkillAgents::List(vec!["claude-code".into()]));
        assert_eq!(subset.to_wire(), json!(["claude-code"]));

        let back_to_all = subset.toggled("codex", &options);
        assert!(back_to_all.is_all());
        assert_eq!(back_to_all.to_wire(), json!("all"));
    }

    #[test]
    fn skills_state_deserializes_wire_payload() {
        let raw = json!({
            "action": "skills.state",
            "generatedAt": 1700000000000_u64,
            "cloudEnabled": true,
            "canEdit": true,
            "unusedCount": 1,
            "updatesCount": 1,
            "rollbacksCount": 0,
            "localChangedCount": 1,
            "installed": [{
                "id": "anthropics/skills:pdf",
                "name": "pdf",
                "title": "PDF",
                "description": "Extract PDFs",
                "source": "catalog",
                "originLabel": "Anthropic",
                "version": "aaaaaaa",
                "agents": "all",
                "on": true,
                "pluginId": null,
                "pluginName": null,
                "pluginOff": false,
                "canRemove": true,
                "canUpdate": true,
                "canReload": true,
                "publisher": "Anthropic",
                "verified": true,
                "useGroup": "docs",
                "usage": { "observable": true, "kind": "stale", "unusedIn30Days": true },
                "update": { "current": "aaaaaaa", "latest": "bbbbbbb", "hasUpdate": true },
                "localSource": { "state": "changed", "problem": null }
            }],
            "builtin": [{
                "name": "kettu-artifacts",
                "title": "Kettu Artifacts",
                "description": "Artifacts",
                "enabled": true,
                "group": "artifacts",
                "disabledByGroup": false
            }],
            "external": [{
                "handle": "extskill_0123456789abcdef0123456789abcdef",
                "name": "custom",
                "title": "Custom",
                "description": "Found externally",
                "folderShort": "~/.claude/skills",
                "agents": ["claude-code"]
            }],
            "terminal": [{
                "agentId": "claude-code",
                "dirShort": "~/.claude/skills",
                "on": true,
                "syncedCount": 2,
                "conflicts": ["existing"],
                "error": null
            }],
            "recentUpdates": [],
            "agents": [{ "id": "claude-code", "harness": "claude-code", "name": "Claude Code" }],
            "errors": { "catalog": false, "usage": false, "terminal": false, "builtin": false, "localSources": false }
        });
        let parsed: SkillsStateResponse = serde_json::from_value(raw).expect("valid skills.state");
        assert_eq!(parsed.installed.len(), 1);
        assert_eq!(parsed.local_changed_count, 1);
        assert_eq!(parsed.terminal[0].synced_count, 2);
        assert!(skill_matches_query(&parsed.installed[0], "anthropic"));
        assert!(!skill_matches_query(&parsed.installed[0], "unrelated"));
    }

    #[test]
    fn detail_target_wire_strings_and_formatters() {
        let t = SkillDetailTarget::Community("abcdefgh23".into());
        assert_eq!(t.kind_wire(), "community");
        assert_eq!(t.id(), "abcdefgh23");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");

        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            format_who_can_use(&SkillAgents::default(), &[], en),
            "All agents"
        );
        assert_eq!(
            format_who_can_use(&SkillAgents::default(), &[], zh),
            "全部智能体"
        );
        let opts = vec![
            SkillAgentOption {
                id: "claude-code".into(),
                harness: "claude-code".into(),
                name: "Claude Code".into(),
            },
            SkillAgentOption {
                id: "codex".into(),
                harness: "codex".into(),
                name: "Codex".into(),
            },
            SkillAgentOption {
                id: "opencode".into(),
                harness: "opencode".into(),
                name: "OpenCode".into(),
            },
        ];
        assert_eq!(
            format_who_can_use(&SkillAgents::List(vec!["claude-code".into()]), &opts, en),
            "Claude Code"
        );
        assert_eq!(
            format_who_can_use(
                &SkillAgents::List(vec!["claude-code".into(), "codex".into()]),
                &opts,
                zh
            ),
            "Claude Code、Codex"
        );
        assert_eq!(
            format_who_can_use(
                &SkillAgents::List(vec![
                    "claude-code".into(),
                    "codex".into(),
                    "opencode".into()
                ]),
                &opts,
                en
            ),
            "Claude Code +2 agents"
        );
    }

    #[test]
    fn installed_skill_count_reflects_snapshot() {
        let mut state = State::default();
        assert_eq!(state.installed_count(), 0);
        state.snapshot = Some(SkillsStateResponse {
            action: "skills.state".into(),
            generated_at: 0,
            cloud_enabled: true,
            can_edit: true,
            unused_count: 0,
            updates_count: 0,
            rollbacks_count: 0,
            local_changed_count: 0,
            installed: vec![InstalledSkill {
                id: "local:11111111-1111-4111-8111-111111111111".into(),
                name: "demo".into(),
                title: "Demo".into(),
                description: String::new(),
                source: "local".into(),
                origin_label: "Local folder".into(),
                version: None,
                agents: SkillAgents::default(),
                on: true,
                plugin_id: None,
                plugin_name: None,
                plugin_off: false,
                can_remove: true,
                can_update: false,
                can_reload: true,
                publisher: "You".into(),
                verified: false,
                use_group: "other".into(),
                usage: Default::default(),
                update: None,
                recent_update: None,
                local_source: None,
            }],
            builtin: Vec::new(),
            external: Vec::new(),
            terminal: Vec::new(),
            recent_updates: Vec::new(),
            agents: Vec::new(),
            errors: Default::default(),
        });
        assert_eq!(state.installed_count(), 1);
    }

    #[test]
    fn installed_skill_detail_deserializes_for_editing() {
        let target = SkillDetailTarget::Installed("anthropics/skills:pdf".into());
        assert_eq!(target.kind_wire(), "installed");
        assert_eq!(target.id(), "anthropics/skills:pdf");

        let detail: SkillDetailResponse = serde_json::from_str(
            r##"{
                "action": "skills.detail",
                "kind": "installed",
                "id": "anthropics/skills:pdf",
                "missing": false,
                "name": "pdf",
                "title": "PDF",
                "description": "Extract PDFs",
                "publisher": "Anthropic",
                "official": true,
                "trust": "official",
                "sourceKind": "catalog",
                "sourceLabel": "Anthropic",
                "version": "aaaaaaa",
                "license": "MIT",
                "allowedTools": ["Read"],
                "markdown": "# PDF\nUse cleanly.",
                "about": null,
                "files": [{ "path": "SKILL.md", "size": 24 }],
                "truncated": false,
                "installed": {
                    "id": "anthropics/skills:pdf",
                    "name": "pdf",
                    "title": "PDF",
                    "description": "Extract PDFs",
                    "source": "catalog",
                    "originLabel": "Anthropic",
                    "version": "aaaaaaa",
                    "agents": ["claude-code"],
                    "on": true,
                    "pluginId": null,
                    "pluginName": null,
                    "pluginOff": false,
                    "canRemove": true,
                    "canUpdate": true,
                    "canReload": true,
                    "publisher": "Anthropic",
                    "verified": true,
                    "useGroup": "docs",
                    "usage": { "observable": true, "kind": "used", "unusedIn30Days": false },
                    "update": null,
                    "recentUpdate": null,
                    "localSource": null
                },
                "builtin": null,
                "nameConflict": null,
                "asksBeforeInstall": false,
                "canInstall": false,
                "update": null,
                "recentUpdate": null,
                "localSource": null,
                "agents": [
                    { "id": "claude-code", "harness": "claude-code", "name": "Claude Code" },
                    { "id": "codex", "harness": "codex", "name": "Codex" }
                ]
            }"##,
        )
        .expect("valid installed skills.detail");
        assert!(!detail.missing);
        let installed = detail.installed.expect("installed metadata present");
        assert!(installed.on);
        assert!(installed.can_remove);
        assert!(installed.agents.includes("claude-code"));
        assert!(!installed.agents.includes("codex"));
        assert_eq!(detail.agents.len(), 2);
    }

    #[test]
    fn detail_chunk_response_deserializes_with_multilingual_content() {
        let chunk: super::model::SkillDetailChunkResponse = serde_json::from_str(
            r###"{
                "action": "skills.detailChunk",
                "kind": "installed",
                "id": "anthropics/skills:pdf",
                "markdownChunk": "## 第二章 🚀\n查看 [文档](https://docs.example.com/guide?lang=zh-CN)\n",
                "markdownOffset": 65536,
                "markdownLoadedBytes": 131072,
                "markdownTotalBytes": 200000,
                "hasMoreMarkdown": true,
                "files": [
                    { "path": "references/guide-zh.md", "size": 4096 }
                ],
                "filesOffset": 200,
                "filesTotalCount": 320,
                "hasMoreFiles": true,
                "truncated": false
            }"###,
        )
        .expect("valid skills.detailChunk");
        assert_eq!(chunk.action, "skills.detailChunk");
        assert!(chunk.markdown_chunk.contains("🚀"));
        assert!(chunk.has_more_markdown);
        assert!(chunk.has_more_files);
        assert_eq!(chunk.files_total_count, 320);
        assert_eq!(chunk.files.len(), 1);
    }
}
