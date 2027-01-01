//! Local draft models come from the same saved workflow list as the settings editor.
//! The desktop service checks the persisted id again before a preview is accepted or a
//! session starts. Never let a failed write or a stale picker advance the selection.
use super::ComposerMenu;
use crate::{
    Workbench,
    host::live::{Agent, Choice},
};
use gpui::{App, Context, Window};

fn custom_id_allowed(agent: &str, id: &str) -> bool {
    if id.is_empty()
        || id.encode_utf16().count() > 200
        || id.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        || id.starts_with("kettu-provider:")
        || id.starts_with("kettu_")
    {
        return false;
    }
    if agent.split('~').next() == Some("antigravity") {
        let lower = id.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "none" | "null" | "undefined" | "unspecified" | "model_unspecified"
        ) || lower
            .strip_prefix("model_placeholder_")
            .is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        {
            return false;
        }
    }
    true
}

fn refresh_choices(agent: &mut Agent, models: &[String]) {
    let Some(start) = agent.custom_model_start else {
        return;
    };
    agent.models.truncate(start);
    for raw in models {
        let id = raw.trim();
        if custom_id_allowed(&agent.id, id) && !agent.models.iter().any(|m| m.id == id) {
            agent.models.push(Choice {
                default_effort: None,
                id: id.to_owned(),
                name: format!("Custom/{id}"),
                full_access: false,
                look: None,
                origin: None,
            });
        }
    }
    if agent
        .model
        .as_ref()
        .is_some_and(|id| !agent.models.iter().any(|m| &m.id == id))
    {
        agent.model = None;
    }
}

impl Workbench {
    pub(super) fn custom_models_enabled(&self) -> bool {
        self.sessions[self.active].is_draft()
            && self.live_settings.loaded()
            && self.sessions[self.active]
                .live
                .picker_agent()
                .is_some_and(|a| a.custom_model_start.is_some())
    }

    pub(crate) fn refresh_custom_draft_models(&mut self) {
        if !self.live_settings.loaded() || self.live_settings.pending.is_some() {
            return;
        }
        for session in &mut self.sessions {
            if !session.is_draft() {
                continue;
            }
            let slot = &mut session.live;
            if let Some(agent) = slot.checked.as_deref_mut() {
                let models = self.settings.workflow.models(&agent.id);
                refresh_choices(agent, models);
                if agent.model.is_none() {
                    slot.picked_model = false;
                }
            }
            if let Some(agent) = slot.preview.as_mut().and_then(|p| p.checked.as_deref_mut()) {
                let models = self.settings.workflow.models(&agent.id);
                refresh_choices(agent, models);
            }
        }
    }

    pub(super) fn custom_draft_query(&self, cx: &App) -> Option<String> {
        let picker = &self.composer.model_picker;
        if !self.custom_models_enabled() || !picker.has_filter() || self.model_composing(cx) {
            return None;
        }
        let agent = self.sessions[self.active].live.picker_agent()?;
        let query = picker.input.read(cx).text().to_string();
        let id = query.trim();
        (!id.is_empty() && !agent.models.iter().any(|c| c.id == id)).then(|| id.to_owned())
    }

    pub(super) fn use_custom_draft_model(&mut self, cx: &mut Context<Self>) {
        if self.composer.open_menu != Some(ComposerMenu::Model)
            || self.composer.model_picker.saving_model.is_some()
        {
            return;
        }
        let Some(id) = self.custom_draft_query(cx) else {
            return;
        };
        let Some(agent) = self.sessions[self.active]
            .live
            .picker_agent()
            .map(|a| a.id.clone())
        else {
            return;
        };
        if !custom_id_allowed(&agent, &id) {
            let key = if id.encode_utf16().count() > 200 {
                "agents.workflow.customModels.tooLong"
            } else {
                "agents.workflow.customModels.invalidId"
            };
            self.notice(self.theme.setting(key).replace("{{max}}", "200"), cx);
            return;
        }
        if let Err(key) = self.settings.workflow.add_model(&agent, &id) {
            self.notice(self.theme.setting(key).replace("{{max}}", "100"), cx);
            return;
        }
        self.composer.model_picker.saving_model = Some((self.active, agent, id));
        self.sync_live_settings(cx);
        if self.live_settings.pending.is_none() {
            self.composer.model_picker.saving_model = None;
            self.notice(
                self.theme
                    .tr("Could not save or load settings.", "设置读取或保存失败。"),
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn resolve_custom_draft_model(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_settings.pending.is_some() {
            return;
        }
        let Some((session, agent, model)) = self.composer.model_picker.saving_model.take() else {
            return;
        };
        if self.live_settings.failed
            || self.active != session
            || self.composer.open_menu != Some(ComposerMenu::Model)
            || !self.custom_models_enabled()
            || self.sessions[session]
                .live
                .picker_agent()
                .is_none_or(|a| a.id != agent)
        {
            return;
        }
        if !self.sessions[session]
            .live
            .picker_agent()
            .is_some_and(|a| a.models.iter().any(|c| c.id == model))
        {
            self.notice(
                self.theme.setting("agents.workflow.customModels.invalidId"),
                cx,
            );
            return;
        }
        self.pick_draft_option(ComposerMenu::Model, &agent, model, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_models_follow_saved_list_and_preserve_provider_choices() {
        let mut agent: Agent = serde_json::from_value(serde_json::json!({
            "id":"codex","name":"Codex","state":"available","modes":[],
            "models":[{"id":"one","name":"One"},{"id":"kettu-provider:local/real","name":"Real"}],
            "customModelStart":2
        }))
        .unwrap();
        refresh_choices(
            &mut agent,
            &[
                "one".into(),
                "other".into(),
                "other".into(),
                "kettu-provider:local/forged".into(),
            ],
        );
        assert_eq!(agent.models.len(), 3);
        assert_eq!(agent.models[2].name, "Custom/other");
        agent.model = Some("other".into());
        refresh_choices(&mut agent, &[]);
        assert_eq!(agent.models.len(), 2);
        assert_eq!(agent.model, None);
        agent.custom_model_start = None;
        refresh_choices(&mut agent, &["forged".into()]);
        assert_eq!(agent.models.len(), 2);
    }

    #[test]
    fn custom_models_reject_reserved_ids_and_antigravity_placeholders() {
        assert!(!custom_id_allowed(
            "antigravity~work",
            "MODEL_PLACEHOLDER_X"
        ));
        assert!(!custom_id_allowed("codex", "kettu_custom"));
        assert!(!custom_id_allowed("codex", "ab\ncd"));
        assert!(custom_id_allowed("codex", "gateway/MyMODEL"));
    }
}
