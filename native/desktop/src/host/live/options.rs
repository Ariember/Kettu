//! Model and permission menus belong to one checked draft or one live subscription.
//! The host owns the effective values. An accepted write never edits thread metadata.
use super::Slot;
use crate::{Page, Session, Theme, Workbench, composer::ComposerMenu};
use gpui::{Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Model,
    Mode,
    Collaboration,
    Effort,
    Speed,
    Ultracode,
    Context,
    Preset,
    Thinking,
}

impl Kind {
    fn supports_draft(self) -> bool {
        !matches!(self, Self::Model | Self::Mode)
    }

    pub(crate) fn is_model_control(self) -> bool {
        self.supports_draft() && self != Self::Collaboration
    }

    pub(crate) fn menu(self) -> ComposerMenu {
        match self {
            Self::Mode => ComposerMenu::Permission,
            Self::Collaboration => ComposerMenu::Collaboration,
            _ => ComposerMenu::Model,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Collaboration {
    Default,
    Plan,
}

impl Collaboration {
    pub(crate) fn from_choice(choice: &Item) -> Option<Self> {
        match choice.name.as_str() {
            "default" => Some(Self::Default),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    #[serde(default)]
    pub origin: Option<super::ModelOrigin>,
    pub name: String,
    pub selected: bool,
    pub pending: bool,
    #[serde(default)]
    pub full_access: bool,
    #[serde(default)]
    pub look: Option<super::ModeLook>,
}

impl Item {
    pub(crate) fn effective_look(&self) -> super::ModeLook {
        if self.full_access {
            super::ModeLook::Full
        } else {
            self.look.unwrap_or(super::ModeLook::Asks)
        }
    }
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub kind: Kind,
    pub toggle: Option<bool>,
    pub disabled: bool,
    #[serde(default)]
    pub locked: bool,
    pub choices: Vec<Item>,
}

#[derive(Deserialize)]
pub(crate) struct Menu {
    revision: String,
    pub groups: Vec<Group>,
}

// A stored session may have only the routing ID as its model name.
pub(crate) fn provider_model_path(name: &str) -> Option<&str> {
    let (provider, model) = name.strip_prefix("kettu-provider:")?.split_once('/')?;
    (!provider.is_empty() && !model.trim().is_empty()).then_some(model)
}

impl Menu {
    fn parse(data: Value, draft: bool) -> Result<Self, String> {
        let mut menu: Self = serde_json::from_value(data).map_err(|_| "unsupported_version")?;
        if (!menu.groups.is_empty() && menu.revision.is_empty())
            || menu.revision.len() > 64
            || menu.groups.iter().enumerate().any(|(i, group)| {
                (draft && !group.kind.supports_draft())
                    || (group.toggle.is_some()
                        && (!matches!(group.kind, Kind::Speed | Kind::Ultracode | Kind::Thinking)
                            || !(2..=3).contains(&group.choices.len())))
                    || menu.groups[..i].iter().any(|g| g.kind == group.kind)
                    || group.choices.iter().filter(|c| c.selected).count() > 1
                    || group.choices.iter().filter(|c| c.pending).count() > 1
                    || group.choices.iter().any(|c| {
                        c.name.trim().is_empty()
                            || (group.kind == Kind::Collaboration
                                && Collaboration::from_choice(c).is_none())
                            || ((c.full_access || c.look.is_some()) && group.kind != Kind::Mode)
                    })
            })
        {
            return Err("unsupported_version".into());
        }
        if let Some(models) = menu.groups.iter_mut().find(|g| g.kind == Kind::Model) {
            for choice in &mut models.choices {
                if let Some(path) = provider_model_path(&choice.name) {
                    choice.name = path.to_owned();
                }
            }
        }
        Ok(menu)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Pick {
    pub token: u32,
    pub kind: Kind,
    pub index: usize,
}

enum Target {
    Session(u32),
    Draft {
        preview: Option<u32>,
        project: String,
        agent: String,
        model: Option<String>,
    },
}

impl Target {
    fn current(row: &Session, preview: bool) -> Option<Self> {
        if row.is_draft() {
            let (agent, token) = if preview {
                let preview = row.live.preview.as_ref()?;
                (preview.checked.as_deref()?, Some(preview.token))
            } else {
                (row.live.checked.as_deref()?, None)
            };
            return Some(Self::Draft {
                preview: token,
                project: row.project.clone(),
                agent: agent.id.clone(),
                model: agent.model.clone(),
            });
        }
        if !row.live.current() || row.live_blocker().is_some() {
            return None;
        }
        Some(Self::Session(row.live.epoch?))
    }

    fn matches(&self, row: &Session) -> bool {
        match self {
            Self::Session(epoch) => row.live.current() && row.live.epoch == Some(*epoch),
            Self::Draft {
                preview,
                project,
                agent,
                model,
            } => {
                row.is_draft()
                    && row.project == *project
                    && match preview {
                        Some(token) => row
                            .live
                            .preview
                            .as_ref()
                            .filter(|p| p.token == *token)
                            .and_then(|p| p.checked.as_deref()),
                        None => row.live.checked.as_deref(),
                    }
                    .is_some_and(|a| a.id == *agent && a.model == *model)
            }
        }
    }

    fn read(&self) -> Value {
        match self {
            Self::Session(epoch) => json!({"action":"list", "epoch":epoch}),
            Self::Draft { model, preview, .. } => {
                let mut data = json!({"action":"draft"});
                if let Some(key) = model {
                    data["model"] = json!(key);
                }
                if let Some(token) = preview {
                    data["preview"] = json!(token);
                }
                data
            }
        }
    }
}

pub(crate) enum Phase {
    Loading,
    Ready(Menu),
    Saving(Pick),
    Failed(String),
}

pub(crate) struct State {
    target: Target,
    pub token: u32,
    pub phase: Phase,
    cycle_mode_on_load: bool,
    // Keep the last confirmed trigger visible while another control is saving.
    draft_collaboration: Option<Collaboration>,
}

impl State {
    fn change(&self, pick: Pick, confirmed: bool) -> Option<Value> {
        let Phase::Ready(menu) = &self.phase else {
            return None;
        };
        if self.token != pick.token || confirmed != (pick.kind == Kind::Mode) {
            return None;
        }
        let group = menu.groups.iter().find(|g| g.kind == pick.kind)?;
        let choice = group.choices.get(pick.index)?;
        if group.disabled
            || choice.pending
            || (choice.selected && !group.choices.iter().any(|c| c.pending))
        {
            return None;
        }
        let mut data = self.target.read();
        match self.target {
            Target::Session(_) => {
                data["action"] = json!("set");
                data["kind"] = json!(pick.kind);
                if confirmed {
                    data["confirmed"] = json!(true);
                }
            }
            Target::Draft { .. } if pick.kind.supports_draft() => {
                data["action"] = json!("setDraft");
                data["kind"] = json!(pick.kind);
            }
            Target::Draft { .. } => return None,
        }
        data["index"] = json!(pick.index);
        data["revision"] = json!(menu.revision);
        Some(data)
    }

    fn receive(&mut self, result: Result<Value, String>) -> Result<bool, String> {
        if let Phase::Saving(pick) = self.phase {
            let data = result?;
            if matches!(self.target, Target::Session(_)) {
                return data["queued"]
                    .as_bool()
                    .ok_or_else(|| "unsupported_version".into());
            }
            let menu = Menu::parse(data, true)?;
            if !menu
                .groups
                .iter()
                .find(|g| g.kind == pick.kind)
                .and_then(|g| g.choices.get(pick.index))
                .is_some_and(|c| c.selected)
            {
                return Err("conflict".into());
            }
            self.phase = Phase::Ready(menu);
        } else {
            self.phase = Phase::Ready(Menu::parse(
                result?,
                matches!(self.target, Target::Draft { .. }),
            )?);
        }
        if matches!(self.target, Target::Draft { .. })
            && let Phase::Ready(menu) = &self.phase
        {
            self.draft_collaboration = menu
                .groups
                .iter()
                .find(|group| group.kind == Kind::Collaboration)
                .and_then(|group| group.choices.iter().find(|choice| choice.selected))
                .and_then(Collaboration::from_choice);
        }
        Ok(false)
    }
}

impl Session {
    pub(crate) fn collaboration_mode(&self) -> Option<Collaboration> {
        if self.is_draft() {
            self.option_state()?.draft_collaboration
        } else {
            self.host_info.collaboration
        }
    }

    pub(crate) fn option_state(&self) -> Option<&State> {
        self.live
            .options
            .as_deref()
            .filter(|s| s.target.matches(self))
    }

    pub(crate) fn picker_option_state(&self) -> Option<&State> {
        match &self.live.preview {
            Some(preview) => preview
                .options
                .as_deref()
                .filter(|s| s.target.matches(self)),
            None => self.option_state(),
        }
    }

    pub(crate) fn draft_effort(&self) -> Option<&str> {
        let Phase::Ready(menu) = &self.option_state()?.phase else {
            return None;
        };
        if !self.is_draft() {
            return None;
        }
        menu.groups
            .iter()
            .find(|g| g.kind == Kind::Effort)?
            .choices
            .iter()
            .find(|c| c.selected)
            .map(|c| c.name.as_str())
    }

    pub(crate) fn active_model_name(&self) -> Option<&str> {
        if self.is_draft() {
            return self
                .live
                .checked
                .as_deref()
                .and_then(|agent| agent.model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
        }
        if let Some(Phase::Ready(menu)) = self.option_state().map(|s| &s.phase)
            && let Some(group) = menu.groups.iter().find(|g| g.kind == Kind::Model)
            && let Some(choice) = group
                .choices
                .iter()
                .find(|c| c.pending)
                .or_else(|| group.choices.iter().find(|c| c.selected))
        {
            let name = choice.name.trim();
            if !name.is_empty() {
                return Some(name);
            }
        }
        self.host_info
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

impl Slot {
    fn picker_options_mut(&mut self) -> &mut Option<Box<State>> {
        match &mut self.preview {
            Some(preview) => &mut preview.options,
            None => &mut self.options,
        }
    }

    pub(crate) fn clear_options(&mut self) {
        self.options = None;
    }
}

pub(crate) fn error_label(error: &str, t: Theme) -> &'static str {
    match error {
        "conflict" | "invalid_request" => t.tr(
            "The host could not confirm this choice. Reload the current options.",
            "主机未能确认此选择，请重新加载当前选项。",
        ),
        "session_busy" => t.tr(
            "This setting is busy. Try again when the current operation finishes.",
            "当前操作尚未完成，请稍后再试。",
        ),
        "session_not_started" | "session_closed" | "not_found" => t.tr(
            "Reopen the conversation to load its current options.",
            "请重新打开会话以加载当前选项。",
        ),
        "operation_restricted" => t.tr(
            "The host does not allow this change in this session.",
            "主机不允许在此会话中进行此更改。",
        ),
        "auth_required" | "agent_unavailable" | "unsupported_version" | "connecting" => {
            super::label(error, t)
        }
        _ => t.tr(
            "Could not update session options. Check the current settings before retrying.",
            "会话选项更新失败，请先核对当前设置再重试。",
        ),
    }
}

impl Workbench {
    // New Session reuses a project's blank row. Its automatic selection may
    // predate a model change in another conversation.
    pub(crate) fn refresh_reused_draft_agent(&mut self, cx: &mut Context<Self>) {
        if !self.native_host()
            || !self.settings.use_last_agent
            || self.settings.default_agent_id.is_some()
            || self.composer.has_pending_input(cx)
        {
            return;
        }
        let Some(live) = &self.live else { return };
        let Some(preferred) = live.initial_agent(self.settings.last_used_agent.as_deref(), false)
        else {
            return;
        };
        let slot = &mut self.sessions[self.active].live;
        if slot.picked_model || slot.picked_mode || slot.preview.is_some() {
            return;
        }
        if let Some(checked) = &slot.checked
            && live.agents().iter().any(|agent| {
                agent.id == preferred && (agent.id != checked.id || agent.model != checked.model)
            })
        {
            slot.checked = None;
            self.check_live_agent(preferred.to_owned(), cx);
        }
    }

    // A background check may finish while the picker previews another agent.
    // Keep the composer's effort and speed independent of that preview.
    pub(crate) fn ensure_draft_options(&mut self, cx: &mut Context<Self>) {
        let row = &self.sessions[self.active];
        if row.is_draft() && row.live.checked.is_some() && row.option_state().is_none() {
            self.load_options_for(false, cx);
        }
    }

    pub(crate) fn load_options(&mut self, cx: &mut Context<Self>) {
        self.load_options_for(self.sessions[self.active].live.preview.is_some(), cx);
    }

    pub(crate) fn load_options_and_cycle_mode(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        self.load_options_for(false, cx);
        if let Some(state) = self.sessions[id].live.options.as_deref_mut()
            && matches!(state.phase, Phase::Loading)
        {
            state.cycle_mode_on_load = true;
        }
    }

    fn load_options_for(&mut self, preview: bool, cx: &mut Context<Self>) {
        let id = self.active;
        let row = &self.sessions[id];
        let state = if preview {
            row.picker_option_state()
        } else {
            row.option_state()
        };
        if self.live.is_none()
            || self.page != Page::Chat
            || state.is_some_and(|s| matches!(s.phase, Phase::Saving(_)))
        {
            return;
        }
        let Some(target) = Target::current(row, preview) else {
            return;
        };
        let draft_collaboration = state.and_then(|state| state.draft_collaboration);
        let token = self.send_service("options", id, target.read(), cx);
        let slot = &mut self.sessions[id].live;
        let options = if preview {
            slot.picker_options_mut()
        } else {
            &mut slot.options
        };
        *options = Some(Box::new(State {
            target,
            token: token.unwrap_or_default(),
            draft_collaboration,
            phase: if token.is_some() {
                Phase::Loading
            } else {
                Phase::Failed("connecting".into())
            },
            cycle_mode_on_load: false,
        }));
        cx.notify();
    }

    pub(crate) fn change_option(
        &mut self,
        id: usize,
        pick: Pick,
        confirmed: bool,
        cx: &mut Context<Self>,
    ) {
        if self.active != id || self.page != Page::Chat || self.live.is_none() {
            return;
        }
        if self.sessions[id].live.preview.is_none()
            && let Some(reason) = self.live_reason(id)
        {
            self.notice(super::label(reason, self.theme), cx);
            return;
        }
        let Some(data) = self.sessions[id]
            .picker_option_state()
            .and_then(|s| s.change(pick, confirmed))
        else {
            self.notice(error_label("conflict", self.theme), cx);
            return;
        };
        let token = self.send_service("options", id, data, cx);
        let Some(state) = self.sessions[id].live.picker_options_mut() else {
            return;
        };
        if let Some(token) = token {
            state.token = token;
            state.phase = Phase::Saving(pick);
        } else {
            state.phase = Phase::Failed("connecting".into());
            self.notice(error_label("connecting", self.theme), cx);
        }
        cx.notify();
    }

    pub(crate) fn receive_options(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.sessions.get_mut(id) else {
            return;
        };
        let preview = row
            .live
            .preview
            .as_ref()
            .is_some_and(|p| p.options.as_ref().is_some_and(|s| s.token == token));
        let state = if preview {
            row.picker_option_state()
        } else {
            row.option_state()
        };
        let Some(state) = state.filter(|s| token != 0 && s.token == token) else {
            return;
        };
        let saving = match state.phase {
            Phase::Saving(pick) => Some(pick.kind),
            Phase::Loading => None,
            _ => return,
        };
        let Some(state) = (if preview {
            row.live.picker_options_mut()
        } else {
            &mut row.live.options
        }) else {
            return;
        };
        let visible = self.active == id && self.page == Page::Chat;
        let cycle_mode = std::mem::take(&mut state.cycle_mode_on_load);
        match state.receive(result) {
            Err(error) => {
                let message = error_label(&error, self.theme);
                state.phase = Phase::Failed(error);
                if visible && saving.is_some() {
                    self.notice(message, cx);
                }
            }
            Ok(queued) if saving.is_some() => {
                let session = matches!(state.target, Target::Session(_));
                if session {
                    row.live.clear_options();
                }
                if visible && session {
                    self.load_options(cx);
                }
                if visible
                    && !preview
                    && saving.is_some_and(|kind| {
                        !kind.is_model_control() && self.composer.open_menu == Some(kind.menu())
                    })
                {
                    self.composer.open_menu = None;
                    self.composer.focus(window, cx);
                }
                if visible && queued {
                    let message = if saving == Some(Kind::Mode) {
                        self.theme.tr(
                            "Permission change queued. Some actions may already be allowed without asking.",
                            "权限切换已排队，部分操作可能已无需询问即可执行。",
                        )
                    } else {
                        self.theme.tr(
                            "Change queued. The host will apply it when ready.",
                            "更改已排队，主机就绪后会应用。",
                        )
                    };
                    self.notice(message, cx);
                }
            }
            Ok(_) => {
                if visible && !preview && cycle_mode {
                    self.cycle_live_mode(cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn disconnect_options(&mut self) {
        for row in &mut self.sessions {
            row.live.clear_options();
        }
        if self
            .composer
            .open_menu
            .is_some_and(ComposerMenu::is_agent_option)
        {
            self.composer.open_menu = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(kind: &str) -> Value {
        json!({
            "revision": "current",
            "groups": [{
                "kind": kind, "disabled": false,
                "choices": [
                    {"name":"First","selected":true,"pending":false},
                    {"name":"Second","selected":false,"pending":false,"fullAccess":kind == "mode"}
                ]
            }]
        })
    }

    #[test]
    fn mode_changes_require_the_current_menu_and_explicit_confirmation() {
        let state = State {
            target: Target::Session(8),
            token: 5,
            phase: Phase::Ready(Menu::parse(choices("mode"), false).unwrap()),
            draft_collaboration: None,
            cycle_mode_on_load: false,
        };
        let pick = Pick {
            token: 5,
            kind: Kind::Mode,
            index: 1,
        };
        assert!(state.change(pick, false).is_none());
        assert!(state.change(Pick { token: 4, ..pick }, true).is_none());
        assert!(state.change(Pick { index: 2, ..pick }, true).is_none());
        assert!(state.change(Pick { index: 0, ..pick }, true).is_none());
        assert!(
            state
                .change(
                    Pick {
                        kind: Kind::Model,
                        ..pick
                    },
                    false
                )
                .is_none()
        );
        assert_eq!(
            state.change(pick, true).unwrap(),
            json!({"action":"set","epoch":8,"revision":"current","kind":"mode","index":1,"confirmed":true})
        );
    }

    #[test]
    fn mode_look_is_accepted_only_on_mode_choices_and_maps_icons() {
        use super::super::ModeLook;

        let valid = json!({
            "revision": "r1",
            "groups": [{
                "kind": "mode", "disabled": false,
                "choices": [
                    {"name":"Read-only","selected":false,"pending":false,"look":"asks"},
                    {"name":"Workspace","selected":false,"pending":false,"look":"edits"},
                    {"name":"Auto review","selected":true,"pending":false,"look":"auto"},
                    {"name":"Full access","selected":false,"pending":false,"fullAccess":true,"look":"full"}
                ]
            }]
        });
        let menu = Menu::parse(valid, false).unwrap();
        let looks: Vec<_> = menu.groups[0]
            .choices
            .iter()
            .map(|c| (c.effective_look(), c.effective_look().icon_name()))
            .collect();
        assert_eq!(
            looks,
            vec![
                (ModeLook::Asks, "Shield01Icon"),
                (ModeLook::Edits, "PencilEdit01Icon"),
                (ModeLook::Auto, "SecurityCheckIcon"),
                (ModeLook::Full, "Alert02Icon"),
            ]
        );

        let rejected = json!({
            "revision": "r2",
            "groups": [{
                "kind": "model", "disabled": false,
                "choices": [
                    {"name":"Model A","selected":true,"pending":false,"look":"edits"}
                ]
            }]
        });
        assert!(Menu::parse(rejected, false).is_err());
        assert_eq!(ModeLook::from_mode_id("read-only", false), ModeLook::Asks);
        assert_eq!(
            ModeLook::from_mode_id("workspace-write", false),
            ModeLook::Edits
        );
        assert_eq!(ModeLook::from_mode_id("plan", false), ModeLook::Plan);
        assert_eq!(ModeLook::from_mode_id("agent", false), ModeLook::Auto);
        assert_eq!(
            ModeLook::from_mode_id("agent-full-access", false),
            ModeLook::Full
        );
    }

    #[test]
    fn provider_session_menu_keeps_the_model_path_when_only_ids_are_cached() {
        let mut data = choices("model");
        data["groups"][0]["choices"][0]["name"] = json!("kettu-provider:relay/vendor/model");
        data["groups"][0]["choices"][1]["name"] = json!("local/custom");
        let menu = Menu::parse(data, false).unwrap();
        let models = &menu.groups[0].choices;
        assert_eq!(models[0].name, "vendor/model");
        assert!(models[0].selected);
        assert_eq!(models[1].name, "local/custom");
    }

    #[test]
    fn pending_model_can_be_cancelled_but_a_disabled_setting_cannot_be_changed() {
        let mut data = choices("model");
        data["groups"][0]["choices"][1]["pending"] = json!(true);
        let mut state = State {
            target: Target::Session(8),
            token: 5,
            phase: Phase::Ready(Menu::parse(data.clone(), false).unwrap()),
            draft_collaboration: None,
            cycle_mode_on_load: false,
        };
        let pick = Pick {
            token: 5,
            kind: Kind::Model,
            index: 0,
        };
        assert!(state.change(Pick { index: 1, ..pick }, false).is_none());
        assert_eq!(
            state.change(pick, false).unwrap(),
            json!({"action":"set","epoch":8,"revision":"current","kind":"model","index":0})
        );
        data["groups"][0]["disabled"] = json!(true);
        state.phase = Phase::Ready(Menu::parse(data, false).unwrap());
        assert!(state.change(pick, false).is_none());
        state.phase = Phase::Saving(pick);
        assert!(state.receive(Ok(json!({}))).is_err());
        assert!(state.receive(Ok(json!({"queued":true}))).unwrap());
    }

    #[test]
    fn draft_effort_is_scoped_to_its_checked_model_and_needs_an_acknowledged_selection() {
        assert!(Menu::parse(choices("mode"), true).is_err());
        let mut state = State {
            target: Target::Draft {
                agent: "codex".into(),
                project: "/project".into(),
                preview: None,
                model: Some("one".into()),
            },
            token: 7,
            phase: Phase::Ready(Menu::parse(choices("effort"), true).unwrap()),
            draft_collaboration: None,
            cycle_mode_on_load: false,
        };
        let pick = Pick {
            token: 7,
            kind: Kind::Effort,
            index: 1,
        };
        assert_eq!(
            state.change(pick, false).unwrap(),
            json!({"action":"setDraft","kind":"effort","model":"one","revision":"current","index":1})
        );
        state.phase = Phase::Saving(pick);
        assert!(state.receive(Ok(choices("effort"))).is_err());
        let mut selected = choices("effort");
        selected["groups"][0]["choices"][0]["selected"] = json!(false);
        selected["groups"][0]["choices"][1]["selected"] = json!(true);
        assert!(!state.receive(Ok(selected)).unwrap());
    }
}
