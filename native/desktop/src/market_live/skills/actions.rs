//! Workbench RPC dispatchers, response handling, native folder picking,
//! and public entry points for the Marketplace Skills module.

use gpui::{AppContext as _, Context, Entity, PathPromptOptions, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::{Workbench, market_live::market_error_label};

use super::markdown::CachedSkillMarkdown;
use super::model::{
    ActiveDialog, ConflictOrigin, GithubInspectResponse, InstallOutcomeResponse,
    LocalInspectResponse, LocalSyncAsk, LocalSyncResponse, PendingKind, SkillAgents,
    SkillConfirmRequest, SkillDetailChunkResponse, SkillDetailResponse, SkillDetailTarget,
    SkillsStateResponse, TerminalListResponse, UndoBanner, UninstallResponse,
};
use super::{INITIAL_DIALOG_ITEMS_VISIBLE, INITIAL_FILES_VISIBLE, INITIAL_INSTALLED_VISIBLE};

impl Workbench {
    pub(super) fn ensure_skills_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.skills.search_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr("Filter installed skills…", "搜索已安装技能…")
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.live_market.skills.installed_visible_limit = INITIAL_INSTALLED_VISIBLE;
                cx.notify();
            }
        });
        self.live_market.skills.search_input = Some(input.clone());
        self.live_market.skills._search_sub = Some(sub);
        input
    }

    pub(super) fn ensure_skills_github_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.skills.github_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr(
                "https://github.com/owner/repo or owner/repo",
                "输入 https://github.com/owner/repo 或 owner/repo",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |this, inp, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !inp.read(cx).is_composing() {
                let url = inp.read(cx).value().trim().to_owned();
                if !url.is_empty() {
                    this.request_skills_inspect_github(url, cx);
                }
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_market.skills.github_input = Some(input.clone());
        self.live_market.skills._github_sub = Some(sub);
        input
    }

    pub(super) fn ensure_skills_local_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.skills.local_path_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr(
                "Path to a skill folder containing SKILL.md",
                "输入包含 SKILL.md 的本地技能目录路径",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |this, inp, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !inp.read(cx).is_composing() {
                let path = inp.read(cx).value().trim().to_owned();
                if !path.is_empty() {
                    this.request_skills_inspect_local(path, cx);
                }
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_market.skills.local_path_input = Some(input.clone());
        self.live_market.skills._local_path_sub = Some(sub);
        input
    }

    pub(super) fn ensure_skills_new_name_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.skills.new_name_input.clone() {
            return existing;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("my-skill"));
        let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_market.skills.new_name_input = Some(input.clone());
        self.live_market.skills._new_name_sub = Some(sub);
        input
    }

    fn send_skills_request(
        &mut self,
        kind: PendingKind,
        payload: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() {
            self.live_market.skills.error = Some("request_failed".to_owned());
            cx.notify();
            return false;
        }
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.skills.bound_row = Some(id);
            self.live_market.skills.pending.insert((id, token), kind);
            cx.notify();
            true
        } else {
            self.live_market.skills.error = Some("request_failed".to_owned());
            cx.notify();
            false
        }
    }

    /// Opens and loads the independent Marketplace Skills management page.
    pub(crate) fn open_market_skills_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.ensure_skills_search_input(window, cx);
        self.live_market.skills.active_detail = None;
        self.live_market.skills.detail = None;
        self.live_market.skills.parse_job = None;
        self.live_market.skills.detail_md = CachedSkillMarkdown::default();
        self.live_market.skills.detail_about_md = CachedSkillMarkdown::default();
        self.live_market.skills.detail_error = None;
        self.live_market.skills.installed_visible_limit = INITIAL_INSTALLED_VISIBLE;
        self.live_market.skills.publishers_expanded = false;
        self.request_skills_state(false, cx);
    }

    /// Opens the detail & install panel for a catalog skill ID (`<owner>/<repo>:<name>`).
    pub(crate) fn open_market_skill_catalog(
        &mut self,
        skill_id: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.ensure_skills_search_input(window, cx);
        let target = SkillDetailTarget::Catalog(skill_id.into());
        self.open_skill_detail_target(target, cx);
    }

    /// Opens the detail & install panel for a community Marketplace skill listing ID.
    pub(crate) fn open_market_skill_community(
        &mut self,
        listing_id: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.ensure_skills_search_input(window, cx);
        let target = SkillDetailTarget::Community(listing_id.into());
        self.open_skill_detail_target(target, cx);
    }

    /// Opens the detail & configuration view for an installed managed skill ID.
    pub(crate) fn open_market_skill_installed(
        &mut self,
        skill_id: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.ensure_skills_search_input(window, cx);
        let target = SkillDetailTarget::Installed(skill_id.into());
        self.open_skill_detail_target(target, cx);
    }

    /// Opens the detail & toggle view for a built-in `kettu-*` skill.
    pub(crate) fn open_market_skill_builtin(
        &mut self,
        name: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.ensure_skills_search_input(window, cx);
        let target = SkillDetailTarget::Builtin(name.into());
        self.open_skill_detail_target(target, cx);
    }

    /// Starts one-click install for a catalog skill; automatically opens the upstream
    /// confirmation sheet when `allowed-tools` or `community` trust requires user review.
    pub(crate) fn start_market_skill_catalog_install(
        &mut self,
        skill_id: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = window;
        let id = skill_id.into();
        self.request_skills_install_catalog(id, SkillAgents::default(), false, cx);
    }

    /// Starts install for a community Marketplace skill listing; official listings install
    /// immediately while third-party listings open the upstream confirmation sheet.
    pub(crate) fn start_market_skill_community_install(
        &mut self,
        listing_id: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = window;
        let id = listing_id.into();
        self.request_skills_install_community(id, SkillAgents::default(), false, cx);
    }

    /// Starts the local folder skill add/preview flow. When `path` is provided,
    /// inspects that folder immediately; otherwise opens the local folder dialog.
    pub(crate) fn start_market_skill_local(
        &mut self,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.ensure_skills_local_input(window, cx);
        let initial = path.clone().unwrap_or_default();
        input.update(cx, |st, cx| st.set_value(initial, window, cx));
        self.live_market.skills.local_preview_visible = INITIAL_DIALOG_ITEMS_VISIBLE;
        self.live_market.skills.dialog = Some(ActiveDialog::LocalAdd {
            inspecting: path.is_some(),
            picking: false,
            preview: None,
            agents: SkillAgents::default(),
            error: None,
        });
        if let Some(folder) = path {
            self.request_skills_inspect_local(folder, cx);
        } else {
            cx.notify();
        }
    }

    /// Starts the local skill preview flow for an explicit list of skill folders
    /// (e.g. selected from the unified Add wizard or handed off from Import from agents).
    pub(crate) fn start_market_skill_local_folders(
        &mut self,
        folders: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if folders.is_empty() {
            self.start_market_skill_local(None, window, cx);
            return;
        }
        let input = self.ensure_skills_local_input(window, cx);
        let initial = if folders.len() == 1 {
            folders[0].clone()
        } else {
            String::new()
        };
        input.update(cx, |st, cx| st.set_value(initial, window, cx));
        self.live_market.skills.local_preview_visible = INITIAL_DIALOG_ITEMS_VISIBLE;
        self.live_market.skills.dialog = Some(ActiveDialog::LocalAdd {
            inspecting: true,
            picking: false,
            preview: None,
            agents: SkillAgents::default(),
            error: None,
        });
        self.send_skills_request(
            PendingKind::InspectLocal,
            json!({ "action": "skills.inspectLocal", "folders": folders }),
            cx,
        );
    }

    /// Installs a GitHub skill already reviewed and selected in the unified Add wizard
    /// (matching upstream `market-add-host.tsx`, without an extra confirmation sheet).
    pub(crate) fn start_market_skill_github_direct(&mut self, url: String, cx: &mut Context<Self>) {
        self.request_skills_install_github(url, SkillAgents::default(), true, cx);
    }

    /// Starts the GitHub repository / subfolder skill add flow. When `url` is provided,
    /// pre-fills and scans immediately.
    pub(crate) fn start_market_skill_github(
        &mut self,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.ensure_skills_github_input(window, cx);
        let initial = url.clone().unwrap_or_default();
        input.update(cx, |st, cx| st.set_value(initial, window, cx));
        self.live_market.skills.github_items_visible = INITIAL_DIALOG_ITEMS_VISIBLE;
        self.live_market.skills.dialog = Some(ActiveDialog::GithubAdd {
            scanning: url.is_some(),
            result: None,
            error: None,
        });
        if let Some(link) = url {
            self.request_skills_inspect_github(link, cx);
        } else {
            cx.notify();
        }
    }

    /// Resets transient dialogs, detail view, and pending token registrations cleanly.
    pub(crate) fn close_market_skills(&mut self, cx: &mut Context<Self>) {
        self.live_market.skills.reset_transient();
        cx.notify();
    }

    /// Refreshes the Skills snapshot if it has already been loaded (used after agent import).
    pub(crate) fn refresh_market_skills_if_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live_market.skills.snapshot.is_some() {
            self.request_skills_state(false, cx);
        }
    }

    fn open_skill_detail_target(&mut self, target: SkillDetailTarget, cx: &mut Context<Self>) {
        let payload = json!({
            "action": "skills.detail",
            "kind": target.kind_wire(),
            "id": target.id(),
        });
        if self.live_market.skills.active_detail.as_ref() != Some(&target) {
            self.live_market.skills.detail_scroll = gpui::ScrollHandle::new();
        }
        self.live_market.skills.active_detail = Some(target.clone());
        self.live_market.skills.detail = None;
        self.live_market.skills.parse_job = None;
        self.live_market.skills.detail_md = CachedSkillMarkdown::default();
        self.live_market.skills.detail_about_md = CachedSkillMarkdown::default();
        self.live_market.skills.detail_error = None;
        self.live_market.skills.detail_files_expanded = false;
        self.live_market.skills.detail_files_visible = INITIAL_FILES_VISIBLE;
        if !self.send_skills_request(PendingKind::Detail(target), payload, cx) {
            self.live_market.skills.detail_error = self.live_market.skills.error.take();
        }
    }

    pub(super) fn request_skills_detail_chunk(
        &mut self,
        target: SkillDetailTarget,
        markdown_offset: Option<usize>,
        files_offset: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.skills.is_detail_chunk_loading() {
            return;
        }
        let mut payload = json!({
            "action": "skills.detailChunk",
            "kind": target.kind_wire(),
            "id": target.id(),
        });
        if let Some(offset) = markdown_offset {
            payload["markdownOffset"] = json!(offset);
        }
        if let Some(offset) = files_offset {
            payload["filesOffset"] = json!(offset);
        }
        self.send_skills_request(PendingKind::DetailChunk(target), payload, cx);
    }

    pub(super) fn request_skills_state(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if self.live_market.skills.is_state_loading() && !refresh {
            return;
        }
        self.live_market.skills.error = None;
        self.send_skills_request(
            PendingKind::State,
            json!({ "action": "skills.state", "refresh": refresh }),
            cx,
        );
    }

    pub(super) fn request_skills_install_catalog(
        &mut self,
        skill_id: String,
        agents: SkillAgents,
        confirm: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.installCatalog",
            "skillId": skill_id,
            "agents": agents.to_wire(),
            "confirm": confirm,
        });
        self.send_skills_request(PendingKind::InstallCatalog(skill_id), payload, cx);
    }

    pub(super) fn request_skills_install_community(
        &mut self,
        listing_id: String,
        agents: SkillAgents,
        confirm: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.installCommunity",
            "listingId": listing_id,
            "agents": agents.to_wire(),
            "confirm": confirm,
        });
        self.send_skills_request(PendingKind::InstallCommunity(listing_id), payload, cx);
    }

    pub(super) fn request_skills_inspect_github(&mut self, url: String, cx: &mut Context<Self>) {
        if let Some(ActiveDialog::GithubAdd {
            scanning,
            error,
            result,
        }) = self.live_market.skills.dialog.as_mut()
        {
            *scanning = true;
            *error = None;
            *result = None;
        }
        self.send_skills_request(
            PendingKind::InspectGithub,
            json!({ "action": "skills.inspectGithub", "url": url }),
            cx,
        );
    }

    pub(super) fn request_skills_install_github(
        &mut self,
        url: String,
        agents: SkillAgents,
        confirm: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_skills_request(
            PendingKind::InstallGithub,
            json!({
                "action": "skills.installGithub",
                "url": url,
                "agents": agents.to_wire(),
                "confirm": confirm,
            }),
            cx,
        );
    }

    pub(super) fn request_skills_inspect_local(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(ActiveDialog::LocalAdd {
            inspecting,
            preview,
            error,
            ..
        }) = self.live_market.skills.dialog.as_mut()
        {
            *inspecting = true;
            *preview = None;
            *error = None;
        }
        self.send_skills_request(
            PendingKind::InspectLocal,
            json!({ "action": "skills.inspectLocal", "path": path }),
            cx,
        );
    }

    pub(super) fn pick_local_skill_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        if let Some(ActiveDialog::LocalAdd { picking, error, .. }) =
            self.live_market.skills.dialog.as_mut()
        {
            if *picking {
                return;
            }
            *picking = true;
            *error = None;
        }
        let input = self.ensure_skills_local_input(window, cx);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let selected = picker.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(ActiveDialog::LocalAdd { picking, .. }) =
                        this.live_market.skills.dialog.as_mut()
                    {
                        *picking = false;
                    }
                    let path = match selected {
                        Ok(Ok(Some(paths))) if !paths.is_empty() => {
                            paths[0].to_str().map(str::to_owned)
                        }
                        _ => None,
                    };
                    if let Some(folder) = path {
                        #[cfg(windows)]
                        let folder = folder.strip_prefix(r"\\?\").unwrap_or(&folder).to_owned();
                        input.update(cx, |st, cx| st.set_value(folder.clone(), window, cx));
                        this.request_skills_inspect_local(folder, cx);
                    } else {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn request_skills_install_local(
        &mut self,
        folders: Vec<String>,
        agents: SkillAgents,
        conflict: &'static str,
        new_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "skills.installLocal",
            "folders": folders,
            "agents": agents.to_wire(),
            "conflict": conflict,
            "confirm": true,
        });
        if let Some(name) = new_name.filter(|s| !s.is_empty()) {
            payload["newName"] = json!(name);
        }
        self.send_skills_request(PendingKind::InstallLocal, payload, cx);
    }

    pub(super) fn request_skills_import_external(
        &mut self,
        handle: String,
        agents: SkillAgents,
        conflict: &'static str,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.importExternal",
            "handle": handle,
            "agents": agents.to_wire(),
            "conflict": conflict,
        });
        self.send_skills_request(PendingKind::ImportExternal(handle), payload, cx);
    }

    pub(super) fn request_skills_import_external_all(&mut self, cx: &mut Context<Self>) {
        self.send_skills_request(
            PendingKind::ImportExternalAll,
            json!({
                "action": "skills.importExternalAll",
                "agents": "all",
                "conflict": "rename",
            }),
            cx,
        );
    }

    pub(super) fn request_skills_sync_local(
        &mut self,
        items: Vec<(String, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        let wire_items: Vec<Value> = items
            .into_iter()
            .map(|(id, confirmed)| match confirmed {
                Some(digest) => json!({ "id": id, "confirmed": digest }),
                None => json!({ "id": id }),
            })
            .collect();
        self.send_skills_request(
            PendingKind::SyncLocal,
            json!({ "action": "skills.syncLocal", "items": wire_items }),
            cx,
        );
    }

    pub(super) fn request_skills_set_enabled(
        &mut self,
        skill_id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.setEnabled",
            "skillId": skill_id,
            "enabled": enabled,
        });
        self.send_skills_request(PendingKind::SetEnabled(skill_id), payload, cx);
    }

    pub(super) fn request_skills_set_enabled_batch(
        &mut self,
        skill_ids: Vec<String>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if skill_ids.is_empty() {
            return;
        }
        self.send_skills_request(
            PendingKind::SetEnabledBatch,
            json!({
                "action": "skills.setEnabledBatch",
                "skillIds": skill_ids,
                "enabled": enabled,
            }),
            cx,
        );
    }

    pub(super) fn request_skills_set_agents(
        &mut self,
        skill_id: String,
        agents: SkillAgents,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.setAgents",
            "skillId": skill_id,
            "agents": agents.to_wire(),
        });
        self.send_skills_request(PendingKind::SetAgents(skill_id), payload, cx);
    }

    pub(super) fn request_skills_set_builtin_enabled(
        &mut self,
        name: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.setBuiltinEnabled",
            "name": name,
            "enabled": enabled,
        });
        self.send_skills_request(PendingKind::SetBuiltinEnabled(name), payload, cx);
    }

    pub(super) fn request_skills_set_terminal_sync(
        &mut self,
        agent_id: String,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.setTerminalSync",
            "agentId": agent_id,
            "on": on,
        });
        self.send_skills_request(PendingKind::SetTerminalSync(agent_id), payload, cx);
    }

    pub(super) fn request_skills_check_updates(&mut self, cx: &mut Context<Self>) {
        self.send_skills_request(
            PendingKind::CheckUpdates,
            json!({ "action": "skills.checkUpdates" }),
            cx,
        );
    }

    pub(super) fn request_skills_check_single_update(
        &mut self,
        skill_id: String,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "skills.checkUpdates",
            "skillIds": [skill_id],
        });
        self.send_skills_request(PendingKind::CheckSkillUpdate(skill_id), payload, cx);
    }

    pub(super) fn request_skills_update(&mut self, skill_id: String, cx: &mut Context<Self>) {
        let payload = json!({
            "action": "skills.update",
            "skillId": skill_id,
        });
        self.send_skills_request(PendingKind::Update(skill_id), payload, cx);
    }

    pub(super) fn request_skills_reload(&mut self, skill_id: String, cx: &mut Context<Self>) {
        let payload = json!({
            "action": "skills.reload",
            "skillId": skill_id,
        });
        self.send_skills_request(PendingKind::Reload(skill_id), payload, cx);
    }

    pub(super) fn request_skills_rollback(&mut self, skill_id: String, cx: &mut Context<Self>) {
        let payload = json!({
            "action": "skills.rollBack",
            "skillId": skill_id,
        });
        self.send_skills_request(PendingKind::RollBack(skill_id), payload, cx);
    }

    pub(super) fn request_skills_uninstall(&mut self, skill_id: String, cx: &mut Context<Self>) {
        let payload = json!({
            "action": "skills.uninstall",
            "skillId": skill_id,
            "confirm": true,
        });
        self.send_skills_request(PendingKind::Uninstall(skill_id), payload, cx);
    }

    pub(super) fn request_skills_undo_uninstall(
        &mut self,
        undo_token: String,
        cx: &mut Context<Self>,
    ) {
        self.send_skills_request(
            PendingKind::UndoUninstall,
            json!({ "action": "skills.undoUninstall", "undoToken": undo_token }),
            cx,
        );
    }

    /// Consumes push events belonging to the Skills submodule (e.g. `skillsTerminalChanged`).
    pub(crate) fn receive_market_skills_event(
        &mut self,
        data: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(event) = data.get("event").and_then(Value::as_str) else {
            return false;
        };
        if event == "skillsTerminalChanged" {
            if self.live_market.skills.snapshot.is_some() {
                self.send_skills_request(
                    PendingKind::ListTerminal,
                    json!({ "action": "skills.listTerminal" }),
                    cx,
                );
            }
            return true;
        }
        if event == "skillsPluginsChanged" {
            if self.live_market.skills.snapshot.is_some() {
                self.request_skills_state(false, cx);
            }
            if let Some(target) = self.live_market.skills.active_detail.clone() {
                self.open_skill_detail_target(target, cx);
            }
            return true;
        }
        false
    }

    /// Receives service responses for the Skills submodule.
    /// Strictly consumes only tokens registered in `self.live_market.skills.pending`
    /// and returns `false` for all other tokens.
    fn parse_skill_document(
        &mut self,
        detail: SkillDetailResponse,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_market.skills;
        let target = state.active_detail.clone();
        let visible = state.detail_md.visible_blocks;
        state.parse_job = Some(cx.spawn(async move |this, cx| {
            let (detail, doc, about) = cx
                .background_executor()
                .spawn(async move {
                    let doc = if append {
                        let mut doc = CachedSkillMarkdown {
                            visible_blocks: visible,
                            ..Default::default()
                        };
                        doc.reparse_preserving_visible(&detail.markdown, true);
                        doc
                    } else {
                        CachedSkillMarkdown::parse(&detail.markdown)
                    };
                    let about = if append {
                        None
                    } else {
                        detail.about.as_deref().map(CachedSkillMarkdown::parse)
                    };
                    (detail, doc, about)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.live_market.skills;
                state.parse_job = None;
                if state.active_detail != target {
                    return;
                }
                state.detail_md = doc;
                if let Some(about) = about {
                    state.detail_about_md = about;
                }
                state.detail = Some(detail);
                state.detail_error = None;
                cx.notify();
            });
        }));
    }

    pub(crate) fn receive_market_skills(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let _ = window;
        let Some(kind) = self.live_market.skills.pending.remove(&(id, token)) else {
            return false;
        };
        if self.active != id {
            return true;
        }
        let t = self.theme;

        match kind {
            PendingKind::State => match result {
                Ok(val) => match serde_json::from_value::<SkillsStateResponse>(val.clone()) {
                    Ok(state) if state.action == "skills.state" => {
                        let skills = &mut self.live_market.skills;
                        if let Some(selected) = skills.publisher_filter.as_ref()
                            && !state.installed.iter().any(|s| &s.publisher == selected)
                        {
                            skills.publisher_filter = None;
                        }
                        if state.unused_count == 0 {
                            skills.unused_only = false;
                        }
                        skills.snapshot = Some(state);
                        skills.error = None;
                    }
                    _ => self.live_market.skills.error = Some("request_failed".to_owned()),
                },
                Err(code) => self.live_market.skills.error = Some(code.clone()),
            },

            PendingKind::Detail(target) => {
                if self.live_market.skills.active_detail.as_ref() != Some(&target) {
                    return true;
                }
                match result {
                    Ok(val) => match serde_json::from_value::<SkillDetailResponse>(val.clone()) {
                        Ok(detail)
                            if detail.action == "skills.detail"
                                && detail.kind == target.kind_wire()
                                && detail.id == target.id() =>
                        {
                            self.live_market.skills.detail_files_visible = INITIAL_FILES_VISIBLE;
                            self.parse_skill_document(detail, false, cx);
                        }
                        _ => {
                            self.live_market.skills.detail_error = Some("request_failed".to_owned())
                        }
                    },
                    Err(code) => self.live_market.skills.detail_error = Some(code.clone()),
                }
            }

            PendingKind::DetailChunk(target) => {
                if self.live_market.skills.active_detail.as_ref() != Some(&target) {
                    return true;
                }
                match result {
                    Ok(val) => {
                        match serde_json::from_value::<SkillDetailChunkResponse>(val.clone()) {
                            Ok(chunk)
                                if chunk.action == "skills.detailChunk"
                                    && chunk.kind == target.kind_wire()
                                    && chunk.id == target.id() =>
                            {
                                let mut reparse = false;
                                if let Some(detail) = self.live_market.skills.detail.as_mut() {
                                    if !chunk.markdown_chunk.is_empty()
                                        && chunk.markdown_offset == detail.markdown_loaded_bytes
                                    {
                                        detail.markdown.push_str(&chunk.markdown_chunk);
                                        detail.markdown_loaded_bytes = chunk.markdown_loaded_bytes;
                                        detail.markdown_total_bytes = chunk.markdown_total_bytes;
                                        detail.has_more_markdown = chunk.has_more_markdown;
                                        detail.truncated = detail.truncated || chunk.truncated;
                                        reparse = true;
                                    }
                                    if !chunk.files.is_empty() {
                                        for entry in chunk.files {
                                            if !detail.files.iter().any(|f| f.path == entry.path) {
                                                detail.files.push(entry);
                                            }
                                        }
                                        detail.files_total_count =
                                            chunk.files_total_count.max(detail.files.len());
                                        detail.has_more_files = chunk.has_more_files;
                                        detail.truncated = detail.truncated || chunk.truncated;
                                        self.live_market.skills.detail_files_visible = self
                                            .live_market
                                            .skills
                                            .detail_files_visible
                                            .max(INITIAL_FILES_VISIBLE)
                                            .saturating_add(100);
                                    }
                                }
                                if reparse
                                    && let Some(detail) = self.live_market.skills.detail.clone()
                                {
                                    self.parse_skill_document(detail, true, cx);
                                }
                            }
                            _ => self.notice(market_error_label("request_failed", t), cx),
                        }
                    }
                    Err(code) => self.notice(market_error_label(code, t), cx),
                }
            }

            PendingKind::InstallCatalog(_)
            | PendingKind::InstallCommunity(_)
            | PendingKind::InstallGithub => {
                self.handle_install_outcome(result, cx);
            }

            PendingKind::InspectGithub => match result {
                Ok(val) => match serde_json::from_value::<GithubInspectResponse>(val.clone()) {
                    Ok(resp) if resp.action == "skills.inspectGithub" => {
                        let empty_msg = if resp.items.is_empty() {
                            Some(
                                t.tr(
                                    "No skills (SKILL.md) found in this GitHub repository.",
                                    "该 GitHub 仓库中未检测到包含 SKILL.md 的技能。",
                                )
                                .to_owned(),
                            )
                        } else {
                            None
                        };
                        self.live_market.skills.github_items_visible = INITIAL_DIALOG_ITEMS_VISIBLE;
                        self.live_market.skills.dialog = Some(ActiveDialog::GithubAdd {
                            scanning: false,
                            result: Some(resp),
                            error: empty_msg,
                        });
                    }
                    _ => {
                        if let Some(ActiveDialog::GithubAdd {
                            scanning, error, ..
                        }) = self.live_market.skills.dialog.as_mut()
                        {
                            *scanning = false;
                            *error = Some(market_error_label("request_failed", t).to_owned());
                        }
                    }
                },
                Err(code) => {
                    if let Some(ActiveDialog::GithubAdd {
                        scanning, error, ..
                    }) = self.live_market.skills.dialog.as_mut()
                    {
                        *scanning = false;
                        *error = Some(market_error_label(code, t).to_owned());
                    }
                }
            },

            PendingKind::InspectLocal => match result {
                Ok(val) => match serde_json::from_value::<LocalInspectResponse>(val.clone()) {
                    Ok(resp) if resp.action == "skills.inspectLocal" => {
                        let agents = match &self.live_market.skills.dialog {
                            Some(ActiveDialog::LocalAdd { agents, .. }) => agents.clone(),
                            _ => SkillAgents::default(),
                        };
                        self.live_market.skills.local_preview_visible =
                            INITIAL_DIALOG_ITEMS_VISIBLE;
                        self.live_market.skills.dialog = Some(ActiveDialog::LocalAdd {
                            inspecting: false,
                            picking: false,
                            preview: Some(resp),
                            agents,
                            error: None,
                        });
                    }
                    _ => {
                        if let Some(ActiveDialog::LocalAdd {
                            inspecting, error, ..
                        }) = self.live_market.skills.dialog.as_mut()
                        {
                            *inspecting = false;
                            *error = Some(market_error_label("request_failed", t).to_owned());
                        }
                    }
                },
                Err(code) => {
                    if let Some(ActiveDialog::LocalAdd {
                        inspecting, error, ..
                    }) = self.live_market.skills.dialog.as_mut()
                    {
                        *inspecting = false;
                        *error = Some(market_error_label(code, t).to_owned());
                    }
                }
            },

            PendingKind::InstallLocal => match result {
                Ok(val) => match serde_json::from_value::<InstallOutcomeResponse>(val.clone()) {
                    Ok(resp) if resp.status == "conflict" => {
                        if let Some(conflict) = resp.conflict {
                            let folder = match &self.live_market.skills.dialog {
                                Some(ActiveDialog::LocalAdd {
                                    preview: Some(p), ..
                                }) => p
                                    .items
                                    .first()
                                    .map(|i| i.folder.clone())
                                    .unwrap_or_default(),
                                _ => String::new(),
                            };
                            self.live_market.skills.dialog = Some(ActiveDialog::Conflict {
                                origin: ConflictOrigin::LocalFolder(folder),
                                conflict,
                                agents: SkillAgents::default(),
                            });
                        }
                    }
                    Ok(resp) => {
                        let installed = resp.installed_count.unwrap_or(0);
                        let failed = resp.failed_count.unwrap_or(0);
                        if failed == 0 {
                            self.live_market.skills.dialog = None;
                            let msg = if t.zh {
                                format!("已安装 {installed} 个本地技能。")
                            } else if installed == 1 {
                                "Installed 1 local skill.".to_owned()
                            } else {
                                format!("Installed {installed} local skills.")
                            };
                            self.notice(msg, cx);
                        } else {
                            let msg = if t.zh {
                                format!("已安装 {installed} 个，{failed} 个失败。")
                            } else {
                                format!("Installed {installed}, failed {failed}.")
                            };
                            self.notice(msg, cx);
                        }
                        self.request_skills_state(false, cx);
                        if installed > 0 {
                            if !self.is_remote_workspace() {
                                self.live_settings.system.extensions.invalidate();
                            }
                            self.request_live_market_overview(cx);
                        }
                    }
                    Err(_) => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::ImportExternal(handle) => match result {
                Ok(val) => match serde_json::from_value::<InstallOutcomeResponse>(val.clone()) {
                    Ok(resp) if resp.status == "conflict" => {
                        if let Some(conflict) = resp.conflict {
                            self.live_market.skills.dialog = Some(ActiveDialog::Conflict {
                                origin: ConflictOrigin::ExternalHandle(
                                    resp.handle.unwrap_or(handle),
                                ),
                                conflict,
                                agents: SkillAgents::default(),
                            });
                        }
                    }
                    Ok(resp) if resp.status == "imported" => {
                        self.live_market.skills.dialog = None;
                        let name = resp
                            .skill
                            .as_ref()
                            .map(|s| s.title.as_str())
                            .unwrap_or("Skill");
                        let msg = if t.zh {
                            format!("已导入技能「{name}」。")
                        } else {
                            format!("Imported skill \"{name}\".")
                        };
                        self.notice(msg, cx);
                        self.request_skills_state(false, cx);
                    }
                    _ => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::ImportExternalAll => match result {
                Ok(val) => match serde_json::from_value::<InstallOutcomeResponse>(val.clone()) {
                    Ok(resp) => {
                        let installed = resp.installed_count.unwrap_or(0);
                        let msg = if t.zh {
                            format!("已导入 {installed} 个外部技能。")
                        } else {
                            format!("Imported {installed} external skills.")
                        };
                        self.notice(msg, cx);
                        self.request_skills_state(false, cx);
                    }
                    Err(_) => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::SyncLocal => match result {
                Ok(val) => match serde_json::from_value::<LocalSyncResponse>(val.clone()) {
                    Ok(resp) => {
                        self.live_market.skills.dialog = None;
                        if !resp.asks.is_empty() {
                            self.live_market.skills.dialog =
                                Some(ActiveDialog::LocalSyncConfirm { asks: resp.asks });
                        } else if !resp.synced_ids.is_empty() {
                            let n = resp.synced_ids.len();
                            let msg = if t.zh {
                                format!("已从本地目录同步 {n} 个技能。")
                            } else if n == 1 {
                                "Synced 1 local skill from folder.".to_owned()
                            } else {
                                format!("Synced {n} local skills from folders.")
                            };
                            self.notice(msg, cx);
                        } else if !resp.failed.is_empty() {
                            let first = &resp.failed[0];
                            let msg = if t.zh {
                                format!("同步「{}」失败：{}", first.title, first.reason)
                            } else {
                                format!("Could not sync \"{}\": {}", first.title, first.reason)
                            };
                            self.notice(msg, cx);
                        } else if !resp.same_ids.is_empty() {
                            self.notice(
                                t.tr("Local skills are already up to date.", "本地技能已是最新。"),
                                cx,
                            );
                        }
                        self.refresh_active_skills_views(cx);
                    }
                    Err(_) => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::SetEnabled(_)
            | PendingKind::SetAgents(_)
            | PendingKind::SetBuiltinEnabled(_) => match result {
                Ok(_) => self.refresh_active_skills_views(cx),
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::SetEnabledBatch => match result {
                Ok(_) => {
                    self.live_market.skills.unused_only = false;
                    self.notice(
                        t.tr("Updated skill states.", "已批量更新技能开关状态。"),
                        cx,
                    );
                    self.request_skills_state(false, cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::ListTerminal | PendingKind::SetTerminalSync(_) => match result {
                Ok(val) => match serde_json::from_value::<TerminalListResponse>(val.clone()) {
                    Ok(resp) => {
                        if let Some(snap) = self.live_market.skills.snapshot.as_mut() {
                            snap.terminal = resp.rows;
                            snap.errors.terminal = false;
                        }
                    }
                    Err(_) => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::CheckUpdates => match result {
                Ok(_) => {
                    self.notice(
                        t.tr("Checked for skill updates.", "已完成技能更新检查。"),
                        cx,
                    );
                    self.request_skills_state(false, cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::CheckSkillUpdate(skill_id) => match result {
                Ok(val) => {
                    let has_update = val
                        .get("updates")
                        .and_then(|u| u.get(&skill_id))
                        .and_then(|info| info.get("hasUpdate"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    self.notice(
                        if has_update {
                            t.tr("An update is available.", "检测到可用更新。")
                        } else {
                            t.tr("This skill is up to date.", "该技能已是最新版本。")
                        },
                        cx,
                    );
                    self.refresh_active_skills_views(cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::Update(_) => match result {
                Ok(_) => {
                    self.notice(t.tr("Skill updated.", "技能已更新。"), cx);
                    self.refresh_active_skills_views(cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::Reload(_) => match result {
                Ok(_) => {
                    self.notice(t.tr("Skill reloaded.", "已重新读取技能。"), cx);
                    self.refresh_active_skills_views(cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::RollBack(_) => match result {
                Ok(_) => {
                    self.notice(
                        t.tr(
                            "Skill rolled back to previous version.",
                            "技能已回滚到上一版本。",
                        ),
                        cx,
                    );
                    self.refresh_active_skills_views(cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::Uninstall(_) => match result {
                Ok(val) => match serde_json::from_value::<UninstallResponse>(val.clone()) {
                    Ok(resp) => {
                        self.live_market.skills.dialog = None;
                        if self
                            .live_market
                            .skills
                            .active_detail
                            .as_ref()
                            .is_some_and(|d| d.id() == resp.skill_id)
                        {
                            self.live_market.skills.active_detail = None;
                            self.live_market.skills.detail = None;
                        }
                        self.live_market.skills.undo_banner = Some(UndoBanner {
                            skill_id: resp.skill_id,
                            title: resp.title.clone(),
                            undo_token: resp.undo_token,
                        });
                        let msg = if t.zh {
                            format!("已卸载「{}」，可在短时间内撤销。", resp.title)
                        } else {
                            format!("Removed \"{}\". Undo is available shortly.", resp.title)
                        };
                        self.notice(msg, cx);
                        self.request_skills_state(false, cx);
                    }
                    Err(_) => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => self.notice(market_error_label(code, t), cx),
            },

            PendingKind::UndoUninstall => match result {
                Ok(_) => {
                    self.live_market.skills.undo_banner = None;
                    self.notice(t.tr("Restored skill.", "已撤销卸载并恢复技能。"), cx);
                    self.request_skills_state(false, cx);
                }
                Err(code) => self.notice(market_error_label(code, t), cx),
            },
        }

        cx.notify();
        true
    }

    fn handle_install_outcome(&mut self, result: &Result<Value, String>, cx: &mut Context<Self>) {
        let t = self.theme;
        match result {
            Ok(val) => match serde_json::from_value::<InstallOutcomeResponse>(val.clone()) {
                Ok(resp) if resp.status == "confirm" => {
                    if let Some(req) = resp.confirm_request {
                        self.live_market.skills.dialog = Some(ActiveDialog::InstallConfirm {
                            request: req,
                            agents: SkillAgents::default(),
                        });
                    }
                }
                Ok(resp) if resp.status == "installed" => {
                    self.live_market.skills.dialog = None;
                    let name = resp
                        .skill
                        .as_ref()
                        .map(|s| s.title.as_str())
                        .unwrap_or("Skill");
                    let msg = if t.zh {
                        format!("已安装技能「{name}」。")
                    } else {
                        format!("Installed skill \"{name}\".")
                    };
                    self.notice(msg, cx);
                    self.refresh_active_skills_views(cx);
                    if !self.is_remote_workspace() {
                        self.live_settings.system.extensions.invalidate();
                    }
                    self.request_live_market_overview(cx);
                }
                _ => self.notice(market_error_label("request_failed", t), cx),
            },
            Err(code) => self.notice(market_error_label(code, t), cx),
        }
    }

    fn refresh_active_skills_views(&mut self, cx: &mut Context<Self>) {
        self.request_skills_state(false, cx);
        if let Some(target) = self.live_market.skills.active_detail.clone() {
            let payload = json!({
                "action": "skills.detail",
                "kind": target.kind_wire(),
                "id": target.id(),
            });
            self.send_skills_request(PendingKind::Detail(target), payload, cx);
        }
    }

    pub(super) fn open_install_confirm_from_detail(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.live_market.skills.detail.clone() else {
            return;
        };
        if !detail.asks_before_install {
            match detail.kind.as_str() {
                "catalog" => {
                    self.request_skills_install_catalog(
                        detail.id,
                        SkillAgents::default(),
                        false,
                        cx,
                    );
                }
                "community" => {
                    self.request_skills_install_community(
                        detail.id,
                        SkillAgents::default(),
                        false,
                        cx,
                    );
                }
                _ => {}
            }
            return;
        }
        let req = SkillConfirmRequest {
            source_kind: detail.source_kind,
            target_id: detail.id,
            name: detail.name,
            title: detail.title,
            source_label: detail.source_label,
            trust: detail.trust,
            allowed_tools: detail.allowed_tools,
        };
        self.live_market.skills.dialog = Some(ActiveDialog::InstallConfirm {
            request: req,
            agents: SkillAgents::default(),
        });
        cx.notify();
    }

    pub(super) fn submit_local_sync_asks(
        &mut self,
        asks: Vec<LocalSyncAsk>,
        cx: &mut Context<Self>,
    ) {
        let items = asks
            .into_iter()
            .map(|ask| (ask.id, Some(ask.digest)))
            .collect();
        self.request_skills_sync_local(items, cx);
    }
}
