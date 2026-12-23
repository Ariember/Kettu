//! Workflow preferences persist in settings.json. Suggest and Auto are a
//! separate transaction on the host's workflow library.
mod view;
pub(super) use view::render;

use std::collections::BTreeMap;

use gpui::{Context, Entity, Subscription};
use gpui_component::input::InputState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Workbench;

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
enum StepAgent {
    #[default]
    Session,
    Auto,
    Pinned {
        #[serde(rename = "agentId")]
        agent_id: String,
        model: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tier {
    Fast,
    Balanced,
    Strong,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Policy {
    pub(crate) enabled: bool,
    max_working_steps: u8,
    default_step_agent: StepAgent,
    custom_models: BTreeMap<String, Vec<String>>,
    custom_model_tiers: BTreeMap<String, Tier>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_working_steps: 6,
            default_step_agent: StepAgent::Session,
            custom_models: BTreeMap::new(),
            custom_model_tiers: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum ModelError {
    Invalid,
    Duplicate,
    Full,
    Long,
    Effort,
}

impl Policy {
    pub(crate) fn models(&self, agent: &str) -> &[String] {
        self.custom_models
            .get(agent)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(crate) fn tier(&self, agent: &str, model: &str) -> Option<Tier> {
        self.custom_model_tiers
            .get(&format!("{agent}:{model}"))
            .copied()
    }

    pub(crate) fn remove_model(&mut self, agent: &str, model: &str) {
        self.remove(agent, model);
    }

    pub(crate) fn set_model_tier(&mut self, agent: &str, model: &str, tier: Option<Tier>) {
        self.set_tier(agent, model, tier);
    }

    pub(crate) fn add_model(&mut self, agent: &str, model: &str) -> Result<(), &'static str> {
        self.save(agent, model, false, "").map_err(|e| match e {
            ModelError::Invalid | ModelError::Effort => "agents.workflow.customModels.invalidId",
            ModelError::Duplicate => "agents.workflow.customModels.alreadyAdded",
            ModelError::Full => "agents.workflow.customModels.limitReached",
            ModelError::Long => "agents.workflow.customModels.tooLong",
        })
    }

    fn validate(&self, agent: &str, raw: &str, pin: bool, effort: &str) -> Result<(), ModelError> {
        let model = raw.trim();
        let effort = effort.trim();
        if agent.is_empty() || !custom_id(model) {
            return Err(ModelError::Invalid);
        }
        if model.encode_utf16().count() > 200 {
            return Err(ModelError::Long);
        }
        if pin && (effort.encode_utf16().count() > 64 || effort.contains(char::is_control)) {
            return Err(ModelError::Effort);
        }
        let models = self.models(agent);
        if models.iter().any(|v| v.trim() == model) {
            if !pin {
                return Err(ModelError::Duplicate);
            }
        } else if models.len() >= 100 {
            return Err(ModelError::Full);
        }
        Ok(())
    }

    fn save(&mut self, agent: &str, raw: &str, pin: bool, effort: &str) -> Result<(), ModelError> {
        self.validate(agent, raw, pin, effort)?;
        let model = raw.trim();
        let effort = effort.trim();
        let models = self.custom_models.entry(agent.into()).or_default();
        if !models.iter().any(|v| v.trim() == model) {
            models.push(model.into());
        }
        if pin {
            self.default_step_agent = StepAgent::Pinned {
                agent_id: agent.into(),
                model: model.into(),
                effort: (!effort.is_empty()).then(|| effort.to_owned()),
            };
        }
        Ok(())
    }

    fn remove(&mut self, agent: &str, model: &str) {
        if let Some(list) = self.custom_models.get_mut(agent) {
            list.retain(|v| v != model);
            if list.is_empty() {
                self.custom_models.remove(agent);
            }
        }
        self.custom_model_tiers.remove(&format!("{agent}:{model}"));
    }

    fn set_tier(&mut self, agent: &str, model: &str, tier: Option<Tier>) {
        let key = format!("{agent}:{model}");
        match tier {
            None => {
                self.custom_model_tiers.remove(&key);
            }
            Some(tier) => {
                self.custom_model_tiers.insert(key, tier);
            }
        }
    }
}

fn custom_id(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(char::is_control)
        && !value.starts_with("kettu_")
        && !value.starts_with("kettu-provider:")
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    id: String,
    name: String,
    account: Option<String>,
    custom_allowed: bool,
    #[serde(default)]
    needs_read: bool,
    #[serde(default)]
    read_failed: bool,
    #[serde(default)]
    custom_efforts: Vec<String>,
    models: Vec<Model>,
}

#[derive(Clone, Debug, Deserialize)]
struct Model {
    id: String,
    name: String,
    #[serde(default)]
    efforts: Vec<String>,
}

impl Agent {
    fn include_custom(&mut self, policy: &Policy) {
        if !self.custom_allowed {
            return;
        }
        for saved in policy.models(&self.id) {
            let id = saved.trim();
            if custom_id(id) && !self.models.iter().any(|m| m.id == id) {
                self.models.push(Model {
                    id: id.to_owned(),
                    name: id.to_owned(),
                    efforts: self.custom_efforts.clone(),
                });
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    agent_id: String,
    model: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct AutoAgent {
    agent_id: String,
    allowed: bool,
    by_default: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Choices {
    suggest: bool,
    agents: Vec<AutoAgent>,
    auto_model_pool: Option<Vec<Candidate>>,
}

impl Choices {
    fn changed(&self) -> bool {
        self.auto_model_pool.is_some()
            || self
                .agents
                .iter()
                .any(|agent| agent.allowed != agent.by_default)
    }

    fn toggle(&self, pair: Candidate) -> Option<Change> {
        let mut pool = self.auto_model_pool.clone().unwrap_or_default();
        if let Some(index) = pool.iter().position(|c| *c == pair) {
            pool.remove(index);
        } else {
            if pool.len() == 64 {
                return None;
            }
            pool.push(pair);
        }
        Some(Change::Pool(Some(pool)))
    }
}

enum Change {
    Suggest(bool),
    Pick(String, bool),
    Pool(Option<Vec<Candidate>>),
    Reset,
}

impl Change {
    fn patch(self, choices: &Choices) -> Value {
        match self {
            Self::Suggest(on) => json!({ "suggest": on }),
            Self::Pick(id, on) => json!({ "autoPick": { (id): on } }),
            Self::Pool(pool) => json!({ "autoModelPool": pool }),
            Self::Reset => {
                let changed: serde_json::Map<_, _> = choices
                    .agents
                    .iter()
                    .filter(|a| a.allowed != a.by_default)
                    .map(|a| (a.agent_id.clone(), Value::Null))
                    .collect();
                json!({ "autoPick": changed, "autoModelPool": null })
            }
        }
    }

    fn preview(self, choices: &mut Choices) {
        match self {
            Self::Suggest(on) => choices.suggest = on,
            Self::Pick(id, on) => {
                if let Some(agent) = choices.agents.iter_mut().find(|a| a.agent_id == id) {
                    agent.allowed = on;
                }
            }
            Self::Pool(pool) => choices.auto_model_pool = pool,
            Self::Reset => {
                for agent in &mut choices.agents {
                    agent.allowed = agent.by_default;
                }
                choices.auto_model_pool = None;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstRead {
    Reading,
    Done,
    Failed,
}

#[derive(Default)]
pub(crate) struct Service {
    models_pending: Option<u32>,
    reads: BTreeMap<String, FirstRead>,
    models_page: Option<usize>,
    models_failed: bool,
    models: Option<Vec<Agent>>,
    saved: Option<Choices>,
    page: Option<usize>,
    pending: Option<u32>,
    failed: bool,
}

impl Service {
    fn prepare_for(
        &self,
        default_open: bool,
        custom: Option<&str>,
        pool: Option<&str>,
    ) -> Vec<String> {
        self.models
            .iter()
            .flatten()
            .filter(|a| {
                a.needs_read
                    && a.custom_allowed
                    && !self.reads.contains_key(&a.id)
                    && (default_open
                        || custom == Some(a.id.as_str())
                        || pool == Some(a.id.as_str()))
            })
            .map(|a| a.id.clone())
            .collect()
    }

    pub(crate) fn receive(&mut self, token: u32, response: &Result<Value, String>) -> bool {
        if token != 0 && self.models_pending == Some(token) {
            self.models_pending = None;
            let models = response
                .as_ref()
                .ok()
                .and_then(|data| Vec::<Agent>::deserialize(data).ok());
            self.models_failed = models.is_none();
            if let Some(models) = models {
                self.reads.retain(|id, state| {
                    let Some(agent) = models
                        .iter()
                        .find(|agent| agent.id == *id && agent.needs_read)
                    else {
                        return false;
                    };
                    if *state == FirstRead::Reading {
                        *state = if agent.read_failed {
                            FirstRead::Failed
                        } else {
                            FirstRead::Done
                        };
                    }
                    true
                });
                self.models = Some(models);
            } else {
                if !self.reads.values().any(|s| *s == FirstRead::Reading) {
                    self.models = None;
                }
                for state in self
                    .reads
                    .values_mut()
                    .filter(|s| **s == FirstRead::Reading)
                {
                    *state = FirstRead::Failed;
                }
            }
            return true;
        }
        if token == 0 || self.pending != Some(token) {
            return false;
        }
        self.pending = None;
        let parsed = response
            .as_ref()
            .ok()
            .and_then(|data| Choices::deserialize(data).ok());
        self.failed = parsed.is_none();
        if let Some(value) = parsed {
            self.saved = Some(value);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) model: Option<Entity<InputState>>,
    pub(super) effort: Option<Entity<InputState>>,
    pub(super) pin_model: Option<Entity<InputState>>,
    pin_agent: Option<String>,
    suggesting: bool,
    highlighted: Option<usize>,
    suggestions: Vec<(String, bool)>,
    suggestion_scroll: gpui::ScrollHandle,
    pin_error: Option<ModelError>,
    subscriptions: Vec<Subscription>,
    selected: Option<String>,
    error: Option<ModelError>,
    pool_open: bool,
    agent_models: Option<String>,
    preview: Option<Choices>,
    locale: Option<bool>,
}

impl Workbench {
    fn request_workflow_models(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self.live_settings.workflow_choices.models_pending.is_some()
        {
            return;
        }
        let token = self.send_service(
            "settings",
            self.active,
            json!({"action":"workflowModels"}),
            cx,
        );
        let service = &mut self.live_settings.workflow_choices;
        service.models_page = Some(self.settings.scroll_epoch);
        service.models_pending = token;
        service.models_failed = token.is_none();
        service.models = None;
        cx.notify();
    }

    fn prepare_workflow_models(&mut self, cx: &mut Context<Self>) {
        let service = &self.live_settings.workflow_choices;
        if self.live.is_none() || self.is_remote_workspace() || service.models_pending.is_some() {
            return;
        }
        let editor = &self.settings.workflow_editor;
        let ids = service.prepare_for(
            self.settings.open_menu == Some("wf-default"),
            editor.selected.as_deref().filter(|_| editor.suggesting),
            editor.agent_models.as_deref().filter(|_| editor.pool_open),
        );
        if ids.is_empty() {
            return;
        }
        let token = self.send_service(
            "settings",
            self.active,
            json!({"action":"workflowModels","prepare":ids}),
            cx,
        );
        let service = &mut self.live_settings.workflow_choices;
        service.models_pending = token;
        service.models_failed = token.is_none();
        for id in ids {
            service.reads.insert(
                id,
                if token.is_some() {
                    FirstRead::Reading
                } else {
                    FirstRead::Failed
                },
            );
        }
        cx.notify();
    }

    fn request_workflow_choices(&mut self, change: Option<Change>, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        if self.live.is_none() {
            if let (Some(change), Some(choices)) =
                (change, &mut self.settings.workflow_editor.preview)
            {
                change.preview(choices);
                cx.notify();
            }
            return;
        }
        let service = &self.live_settings.workflow_choices;
        if service.pending.is_some() {
            return;
        }
        let mut data = json!({ "action": "workflowSettings" });
        if let Some(change) = change {
            let Some(saved) = &service.saved else { return };
            data["change"] = change.patch(saved);
        }
        let token = self.send_service("settings", self.active, data, cx);
        self.live_settings.workflow_choices.pending = token;
        self.live_settings.workflow_choices.failed = token.is_none();
        cx.notify();
    }

    fn workflow_agents(&mut self, cx: &mut Context<Self>) -> Vec<Agent> {
        let mut agents: Vec<_> = if self.live.is_some() {
            if self.live_settings.workflow_choices.models_page != Some(self.settings.scroll_epoch) {
                self.request_workflow_models(cx);
            }
            let service = &mut self.live_settings.workflow_choices;
            if service.page != Some(self.settings.scroll_epoch) && service.pending.is_none() {
                service.page = Some(self.settings.scroll_epoch);
                self.request_workflow_choices(None, cx);
            }
            self.live_settings
                .workflow_choices
                .models
                .clone()
                .unwrap_or_default()
        } else {
            let sample = &self.settings.preview_agents;
            let choices = self
                .settings
                .workflow_editor
                .preview
                .get_or_insert_with(|| Choices {
                    suggest: true,
                    agents: vec![],
                    auto_model_pool: None,
                });
            choices.agents = sample
                .iter()
                .filter(|a| !a.disabled)
                .map(|agent| {
                    let by_default = agent.account_kind != "apiKey";
                    let previous = choices.agents.iter().find(|a| a.agent_id == agent.id);
                    AutoAgent {
                        agent_id: agent.id.clone(),
                        allowed: previous.map_or(by_default, |a| a.allowed),
                        by_default,
                    }
                })
                .collect();
            sample
                .iter()
                .filter(|a| !a.disabled)
                .map(|a| Agent {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    account: a.account_label.map(str::to_owned),
                    custom_allowed: true,
                    custom_efforts: vec![],
                    needs_read: false,
                    read_failed: false,
                    models: super::agents_page::preview_models_for(a.harness_id)
                        .into_iter()
                        .map(|m| Model {
                            id: m.id,
                            name: m.name,
                            efforts: vec![],
                        })
                        .collect(),
                })
                .collect()
        };
        for a in &mut agents {
            a.include_custom(&self.settings.workflow);
        }
        agents
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_models_preserve_effort_and_remove_their_own_tier_only() {
        let mut policy = Policy::default();
        policy
            .save("codex", "  custom:v2 ", true, " high ")
            .unwrap();
        assert_eq!(
            serde_json::to_value(&policy).unwrap()["defaultStepAgent"],
            json!({"mode":"pinned", "agentId":"codex", "model":"custom:v2", "effort":"high"})
        );
        assert_eq!(
            policy.save("codex", "custom:v2", false, ""),
            Err(ModelError::Duplicate)
        );
        assert_eq!(
            policy.save("codex", &"文".repeat(201), false, ""),
            Err(ModelError::Long)
        );
        assert_eq!(
            policy.save("codex", "id", true, &"x".repeat(65)),
            Err(ModelError::Effort)
        );
        policy.set_tier("codex", "custom:v2", Some(Tier::Strong));
        policy.set_tier("claude-code", "custom:v2", Some(Tier::Fast));
        policy.remove("codex", "custom:v2");
        assert!(policy.models("codex").is_empty());
        assert_eq!(policy.custom_model_tiers.len(), 1);
        assert_eq!(
            policy.custom_model_tiers["claude-code:custom:v2"],
            Tier::Fast
        );
    }

    #[test]
    fn workflow_picker_only_reads_uncached_official_models_after_an_explicit_open() {
        let mut service = Service {
            models_pending: Some(3),
            ..Default::default()
        };
        let data = Ok(json!([
            {"id":"codex","name":"Codex","customAllowed":true,"models":[],"needsRead":true},
            {"id":"pi","name":"Pi","customAllowed":false,"models":[],"needsRead":true},
            {"id":"opencode","name":"OpenCode","customAllowed":true,"models":[]},
            {"id":"cline","name":"Cline","customAllowed":true,"models":[],"needsRead":true}
        ]));
        assert!(service.receive(3, &data));
        assert!(service.prepare_for(false, None, None).is_empty());
        assert_eq!(service.prepare_for(false, Some("codex"), None), ["codex"]);
        assert_eq!(service.prepare_for(false, None, Some("cline")), ["cline"]);
        assert_eq!(service.prepare_for(true, None, None), ["codex", "cline"]);
        service.reads.insert("codex".into(), FirstRead::Reading);
        service.models_pending = Some(4);
        assert_eq!(service.prepare_for(true, None, None), ["cline"]);
        assert!(service.receive(4, &Err("request_failed".into())));
        assert_eq!(service.reads.get("codex"), Some(&FirstRead::Failed));
        assert_eq!(service.prepare_for(true, None, None), ["cline"]);
        assert!(service.models_failed && service.models.is_some());
        service.reads.insert("codex".into(), FirstRead::Reading);
        service.models_pending = Some(5);
        assert!(service.receive(5, &data));
        assert_eq!(service.reads.get("codex"), Some(&FirstRead::Done));
        assert_eq!(service.prepare_for(true, None, None), ["cline"]);
    }

    #[test]
    fn workflow_routes_have_separate_replies_and_respect_official_availability() {
        let mut service = Service {
            models_pending: Some(24),
            pending: Some(25),
            ..Default::default()
        };
        let data = Ok(json!([{"id":"codex","name":"Codex","customAllowed":false,
            "models":[{"id":"kettu-provider:test/a","name":"Test · Alpha","efforts":["low","high"]}]}]));
        assert!(!service.receive(23, &data));
        assert!(service.receive(24, &data));
        assert_eq!(service.pending, Some(25));
        assert!(!service.models_failed);
        let agent = &mut service.models.as_mut().unwrap()[0];
        let mut policy = Policy::default();
        policy.add_model("codex", "my-model").unwrap();
        assert!(
            policy
                .add_model("codex", "kettu-provider:test/fake")
                .is_err()
        );
        assert!(policy.add_model("codex", " kettu_session ").is_err());
        agent.include_custom(&policy);
        assert_eq!(agent.models.len(), 1);
        assert_eq!(agent.models[0].efforts, ["low", "high"]);
        agent.custom_allowed = true;
        agent.include_custom(&policy);
        agent.include_custom(&policy);
        assert_eq!(agent.models.len(), 2);
        assert_eq!(agent.models[1].id, "my-model");
        service.models_pending = Some(26);
        assert!(service.receive(26, &Err("request_failed".into())));
        assert!(service.models_failed && service.models.is_none());
        assert!(!service.receive(24, &data));
    }

    #[test]
    fn workflow_library_only_installs_a_matching_host_reply() {
        let mut service = Service {
            pending: Some(22),
            ..Default::default()
        };
        let data = Ok(
            json!({"suggest":true, "agents":[{"agentId":"codex", "allowed":false, "byDefault":true}]}),
        );
        assert!(!service.receive(21, &data));
        assert!(service.receive(22, &data));
        let saved = service.saved.clone().unwrap();
        assert_eq!(
            Change::Reset.patch(&saved),
            json!({"autoPick":{"codex":null},"autoModelPool":null})
        );
        service.pending = Some(23);
        assert!(service.receive(23, &Err("request_failed".into())));
        assert!(service.failed);
        assert_eq!(service.saved, Some(saved));
    }

    #[test]
    fn empty_candidate_pool_keeps_restrictions_until_explicitly_cleared() {
        let mut choices = Choices {
            suggest: true,
            agents: Vec::new(),
            auto_model_pool: None,
        };
        let pair = Candidate {
            agent_id: "codex".into(),
            model: "x".into(),
        };
        choices.toggle(pair.clone()).unwrap().preview(&mut choices);
        choices.toggle(pair).unwrap().preview(&mut choices);
        assert_eq!(choices.auto_model_pool, Some(vec![]));
        assert!(choices.changed());
        Change::Reset.preview(&mut choices);
        assert!(!choices.changed());
    }
}
