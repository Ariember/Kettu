//! Host-approved provider presets. The pipe carries only hostnames and model metadata.
//! During confirmation the service resolves the signed preset and checks for route drift.
use super::{
    AuthKind, CreateProviderMutation, DraftError, Protocol, ProtocolFlags, ProviderEditor,
    draft::parse_endpoint_url, parse_initial_models, validate_api_key, validate_provider_name,
};
use crate::{Workbench, ui::Theme};
use gpui::{Context, Window};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Catalog {
    pub sequence: u64,
    pub presets: Vec<Preset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preset {
    pub id: String,
    pub icon: String,
    pub name: String,
    pub zh_name: Option<String>,
    pub catalog_group: String,
    pub description: Option<String>,
    pub zh_description: Option<String>,
    pub auth_kind: AuthKind,
    #[serde(default)]
    pub model_keywords: Vec<String>,
    pub models: Vec<PresetModel>,
    #[serde(default)]
    pub routes: Vec<Route>,
    #[serde(alias = "endpoints")]
    pub hosts: BTreeMap<Protocol, String>,
    #[serde(default)]
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PresetModel {
    pub id: String,
    pub name: Option<String>,
    #[serde(default)]
    pub recommended: bool,
    pub context_window: Option<u64>,
    pub reasoning: Option<bool>,
    #[serde(default)]
    pub protocols: Vec<Protocol>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Route {
    pub id: String,
    pub name: String,
    pub zh_name: Option<String>,
    #[serde(alias = "endpoints")]
    pub hosts: BTreeMap<Protocol, String>,
    #[serde(default)]
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectedPreset {
    pub preset: Preset,
    pub sequence: u64,
    pub route: usize,
}

impl Catalog {
    pub(super) fn bundled() -> Self {
        // Preview uses the exact host manifest bundled with this build. Live mode only uses
        // the signed catalog returned by the connected host.
        let mut catalog: Self = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../src/agent-host/providers/presets.json"
        )))
        .expect("the bundled provider manifest must match the shared schema");
        fn hostnames(endpoints: &mut BTreeMap<Protocol, String>) -> bool {
            let mut local = true;
            for (&protocol, address) in endpoints {
                let parsed =
                    parse_endpoint_url(protocol, address).expect("invalid bundled provider URL");
                local &= parsed.is_local;
                *address = parsed.host_label;
            }
            local
        }
        for preset in &mut catalog.presets {
            preset.local = hostnames(&mut preset.hosts);
            for route in &mut preset.routes {
                route.local = hostnames(&mut route.hosts);
            }
        }
        catalog
    }
}

impl Preset {
    pub fn title(&self, t: Theme) -> &str {
        if t.zh {
            self.zh_name.as_deref().unwrap_or(&self.name)
        } else {
            &self.name
        }
    }

    pub fn hint(&self, t: Theme) -> &str {
        if t.zh
            && let Some(s) = self.zh_description.as_deref()
        {
            return s;
        }
        self.description.as_deref().unwrap_or_default()
    }

    pub fn name_matches(&self, q: &str) -> bool {
        let contains = |name: &str| name.to_lowercase().contains(q);
        contains(&self.id)
            || contains(&self.name)
            || self.zh_name.as_deref().is_some_and(contains)
            || self.hosts.values().any(|s| contains(s))
            || self.routes.iter().any(|r| {
                contains(&r.name)
                    || r.zh_name.as_deref().is_some_and(contains)
                    || r.hosts.values().any(|s| contains(s))
            })
    }

    pub fn model_matches(&self, q: &str) -> bool {
        let contains = |name: &str| name.to_lowercase().contains(q);
        self.model_keywords.iter().any(|v| contains(v))
            || self
                .models
                .iter()
                .any(|model| contains(&model.id) || model.name.as_deref().is_some_and(contains))
    }
}

impl SelectedPreset {
    pub fn target(&self) -> (&BTreeMap<Protocol, String>, bool) {
        self.preset
            .routes
            .get(self.route)
            .map_or((&self.preset.hosts, self.preset.local), |r| {
                (&r.hosts, r.local)
            })
    }

    pub(super) fn draft(
        &self,
        name: &str,
        initial: &str,
        key: &str,
        auth_kind: AuthKind,
        require_key: bool,
    ) -> Result<CreateProviderMutation, DraftError> {
        let (hosts, local) = self.target();
        let mut destinations = Vec::new();
        for host in hosts.values() {
            if !destinations.contains(host) {
                destinations.push(host.clone());
            }
        }
        if destinations.is_empty() {
            return Err(DraftError::EndpointRequired);
        }
        Ok(CreateProviderMutation {
            preset: Some((
                self.sequence,
                self.preset.id.clone(),
                self.preset.routes.get(self.route).map(|r| r.id.clone()),
            )),
            name: validate_provider_name(name)?,
            endpoints: Vec::new(),
            destinations,
            is_local: local,
            auth_kind,
            models: parse_initial_models(initial)?,
            has_api_key: validate_api_key(
                key,
                require_key && !local && auth_kind != AuthKind::None,
            )?
            .is_some(),
        })
    }
}

impl Workbench {
    pub(crate) fn open_provider_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        self.close_provider_editor(window, cx);
        let count = self
            .live_providers
            .catalog
            .as_ref()
            .map_or(0, |c| c.presets.len());
        let placeholder = self
            .theme
            .setting("providers.catalog.searchPlaceholder")
            .replace("{{count}}", &count.to_string());
        let input = if let Some(input) = self.live_providers.inputs.search.clone() {
            input.update(cx, |s, cx| {
                s.set_placeholder(placeholder, window, cx);
                s.set_value("", window, cx);
            });
            input
        } else {
            let input = self.create_provider_input(&placeholder, false, window, cx);
            self.live_providers.inputs.search = Some(input.clone());
            input
        };
        self.live_providers.browsing = true;
        self.live_providers.confirm = None;
        self.live_providers.selected_provider_id = None;
        self.settings.scroll_epoch += 1;
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn select_provider_preset(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(catalog) = &self.live_providers.catalog else {
            return;
        };
        let Some(preset) = catalog.presets.get(index).cloned() else {
            return;
        };
        let selection = SelectedPreset {
            preset,
            sequence: catalog.sequence,
            route: 0,
        };
        let flags = ProtocolFlags::from_protocols(
            &selection.target().0.keys().copied().collect::<Vec<_>>(),
        );
        self.open_create_provider_editor(window, cx);
        self.set_provider_input_value(
            self.live_providers.inputs.name.clone(),
            selection.preset.title(self.theme).to_owned(),
            window,
            cx,
        );
        let recommended = selection
            .preset
            .models
            .iter()
            .filter(|model| model.recommended)
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        self.set_provider_input_value(
            self.live_providers.inputs.initial_models.clone(),
            recommended,
            window,
            cx,
        );
        self.live_providers.editor = Some(ProviderEditor::Create {
            auth_kind: selection.preset.auth_kind,
            protocols: flags,
            validation_error: None,
        });
        self.live_providers.preset = Some(selection);
        if self.live.is_some()
            && let Some(input) = &self.live_providers.inputs.secret_key
        {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers_live::Mutation;

    #[test]
    fn preset_projections_preserve_model_search_and_send_only_selected_ids() {
        let catalog = Catalog::bundled();
        let preset = catalog.presets.iter().find(|p| p.id == "yuyu").unwrap();
        assert!(preset.name_matches("鱼鱼"));
        assert!(preset.model_matches("claude"));
        assert!(preset.hosts.values().all(|h| !h.contains("://")));
        let selection = SelectedPreset {
            preset: preset.clone(),
            sequence: catalog.sequence,
            route: 1,
        };
        let create = selection
            .draft("Yuyu", "", "example", AuthKind::Bearer, true)
            .unwrap();
        let payload = Mutation::CreateProvider(Box::new(create)).payload();
        assert_eq!(payload["presetId"], "yuyu");
        assert_eq!(payload["routeId"], preset.routes[1].id);
        assert_eq!(payload["catalogSequence"], catalog.sequence);
        assert!(payload.get("endpoints").is_none());
        assert!(payload.get("apiKey").is_none());
    }
}
