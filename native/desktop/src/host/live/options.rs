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
    Effort,
    Speed,
}

impl Kind {
    pub(crate) fn menu(self) -> ComposerMenu {
        match self {
            Self::Mode => ComposerMenu::Permission,
            _ => ComposerMenu::Model,
        }
    }
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub name: String,
    pub selected: bool,
    pub pending: bool,
    #[serde(default)]
    pub full_access: bool,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub kind: Kind,
    pub disabled: bool,
    pub choices: Vec<Item>,
}

#[derive(Deserialize)]
pub(crate) struct Menu {
    revision: String,
    pub groups: Vec<Group>,
}

impl Menu {
    fn parse(data: Value, draft: bool) -> Result<Self, String> {
        let menu: Self = serde_json::from_value(data).map_err(|_| "unsupported_version")?;
        if (!menu.groups.is_empty() && menu.revision.is_empty())
            || menu.revision.len() > 64
            || menu.groups.iter().enumerate().any(|(i, group)| {
                (draft && group.kind != Kind::Effort)
                    || menu.groups[..i].iter().any(|g| g.kind == group.kind)
                    || group.choices.iter().filter(|c| c.selected).count() > 1
                    || group.choices.iter().filter(|c| c.pending).count() > 1
                    || group.choices.iter().any(|c| {
                        c.name.trim().is_empty() || (c.full_access && group.kind != Kind::Mode)
                    })
            })
        {
            return Err("unsupported_version".into());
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
        project: String,
        agent: String,
        model: Option<String>,
    },
}

impl Target {
    fn current(row: &Session) -> Option<Self> {
        if row.is_draft() {
            let agent = row.live.checked.as_ref()?;
            return Some(Self::Draft {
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
                project,
                agent,
                model,
            } => {
                row.is_draft()
                    && row.project == *project
                    && row
                        .live
                        .checked
                        .as_ref()
                        .is_some_and(|a| a.id == *agent && a.model == *model)
            }
        }
    }

    fn read(&self) -> Value {
        match self {
            Self::Session(epoch) => json!({"action":"list", "epoch":epoch}),
            Self::Draft { model: Some(m), .. } => json!({"action":"draft", "model":m}),
            Self::Draft { model: None, .. } => json!({"action":"draft"}),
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
            Target::Draft { .. } if pick.kind == Kind::Effort => data["action"] = json!("setDraft"),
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
                .first()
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
        Ok(false)
    }
}

impl Session {
    pub(crate) fn option_state(&self) -> Option<&State> {
        self.live
            .options
            .as_deref()
            .filter(|s| s.target.matches(self))
    }

    pub(crate) fn draft_effort(&self) -> Option<&str> {
        let Phase::Ready(menu) = &self.option_state()?.phase else {
            return None;
        };
        if !self.is_draft() {
            return None;
        }
        menu.groups
            .first()?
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
    pub(crate) fn load_options(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        let row = &self.sessions[id];
        if self.live.is_none()
            || self.page != Page::Chat
            || row
                .option_state()
                .is_some_and(|s| matches!(s.phase, Phase::Saving(_)))
        {
            return;
        }
        let Some(target) = Target::current(row) else {
            return;
        };
        let token = self.send_service("options", id, target.read(), cx);
        self.sessions[id].live.options = Some(Box::new(State {
            target,
            token: token.unwrap_or_default(),
            phase: if token.is_some() {
                Phase::Loading
            } else {
                Phase::Failed("connecting".into())
            },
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
        if let Some(reason) = self.live_reason(id) {
            self.notice(super::label(reason, self.theme), cx);
            return;
        }
        let Some(data) = self.sessions[id]
            .option_state()
            .and_then(|s| s.change(pick, confirmed))
        else {
            self.notice(error_label("conflict", self.theme), cx);
            return;
        };
        let token = self.send_service("options", id, data, cx);
        let Some(state) = &mut self.sessions[id].live.options else {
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
        let Some(state) = row.option_state() else {
            return;
        };
        if token == 0 || state.token != token {
            return;
        }
        let saving = match state.phase {
            Phase::Saving(pick) => Some(pick.kind.menu()),
            Phase::Loading => None,
            _ => return,
        };
        let Some(state) = &mut row.live.options else {
            return;
        };
        let visible = self.active == id && self.page == Page::Chat;
        match state.receive(result) {
            Err(error) => {
                let message = error_label(&error, self.theme);
                state.phase = Phase::Failed(error);
                if visible && saving.is_some() {
                    self.notice(message, cx);
                }
            }
            Ok(queued) if saving.is_some() => {
                if matches!(state.target, Target::Session(_)) {
                    row.live.clear_options();
                }
                if visible && self.composer.open_menu == saving {
                    self.composer.open_menu = None;
                    self.composer.focus(window, cx);
                }
                if visible && queued {
                    let message = if saving == Some(ComposerMenu::Permission) {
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
            Ok(_) => {}
        }
        cx.notify();
    }

    pub(crate) fn disconnect_options(&mut self) {
        for row in &mut self.sessions {
            row.live.clear_options();
        }
        if matches!(
            self.composer.open_menu,
            Some(ComposerMenu::Model | ComposerMenu::Permission)
        ) {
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
    fn pending_model_can_be_cancelled_but_a_disabled_setting_cannot_be_changed() {
        let mut data = choices("model");
        data["groups"][0]["choices"][1]["pending"] = json!(true);
        let mut state = State {
            target: Target::Session(8),
            token: 5,
            phase: Phase::Ready(Menu::parse(data.clone(), false).unwrap()),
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
                model: Some("one".into()),
            },
            token: 7,
            phase: Phase::Ready(Menu::parse(choices("effort"), true).unwrap()),
        };
        let pick = Pick {
            token: 7,
            kind: Kind::Effort,
            index: 1,
        };
        assert_eq!(
            state.change(pick, false).unwrap(),
            json!({"action":"setDraft","model":"one","revision":"current","index":1})
        );
        state.phase = Phase::Saving(pick);
        assert!(state.receive(Ok(choices("effort"))).is_err());
        let mut selected = choices("effort");
        selected["groups"][0]["choices"][0]["selected"] = json!(false);
        selected["groups"][0]["choices"][1]["selected"] = json!(true);
        assert!(!state.receive(Ok(selected)).unwrap());
    }
}
