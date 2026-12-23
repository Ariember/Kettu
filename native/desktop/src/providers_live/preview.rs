//! In-memory provider edits for the offline desktop preview. Keys and host operations
//! never enter this path. Route choices follow shared/agent-providers.ts.
use super::*;

fn endpoint_hosts(
    endpoints: &[(Protocol, String)],
) -> Result<BTreeMap<Protocol, String>, &'static str> {
    endpoints
        .iter()
        .map(|(protocol, url)| {
            let parsed =
                draft::parse_endpoint_url(*protocol, url).map_err(|_| "invalid_request")?;
            Ok((*protocol, parsed.host_label))
        })
        .collect()
}

fn model(input: ModelInput) -> ProviderModel {
    ProviderModel {
        id: input.id,
        name: input.name,
        enabled: input.enabled,
        recommended: false,
        reasoning: input.reasoning,
        context_window: input.context_window,
        source: ModelSource::Custom,
        missing_upstream: false,
        protocols: input.protocols,
    }
}

fn provider(
    id: String,
    create: CreateProviderMutation,
    selection: Option<&catalog::SelectedPreset>,
) -> Result<ProviderItem, &'static str> {
    let mut models: Vec<_> = create.models.into_iter().map(model).collect();
    let mut icon = None;
    let mut preset_id_val = None;
    let mut route_id_val = None;
    let hosts = if let Some((sequence, preset_id, route_id)) = create.preset {
        let selected = selection
            .filter(|s| {
                s.sequence == sequence
                    && s.preset.id == preset_id
                    && s.preset.routes.get(s.route).map(|r| &r.id) == route_id.as_ref()
            })
            .ok_or("conflict")?;
        let preset = &selected.preset;
        icon = Some(preset.icon.clone());
        preset_id_val = Some(preset.id.clone());
        route_id_val = route_id;
        let default_selection = models.is_empty();
        let mut all = Vec::new();
        for item in &preset.models {
            let enabled = if let Some(i) = models.iter().position(|m| m.id == item.id) {
                models.remove(i).enabled
            } else {
                default_selection && item.recommended
            };
            all.push(ProviderModel {
                id: item.id.clone(),
                name: item.name.clone(),
                enabled,
                recommended: item.recommended,
                reasoning: item.reasoning,
                context_window: item.context_window,
                source: ModelSource::Preset,
                missing_upstream: false,
                protocols: item.protocols.clone(),
            });
        }
        all.extend(models);
        models = all;
        selected.target().0.clone()
    } else {
        endpoint_hosts(&create.endpoints)?
    };
    let is_preset = icon.is_some();
    Ok(ProviderItem {
        id,
        name: create.name,
        kind: if create.is_local {
            ProviderKind::Local
        } else if is_preset {
            ProviderKind::Preset
        } else {
            ProviderKind::Custom
        },
        icon,
        preset_id: preset_id_val,
        route_id: route_id_val,
        follow_preset_updates: is_preset,
        new_models: NewModelsPolicy::default(),
        disabled: false,
        turned_on: false,
        read_only: false,
        is_local: create.is_local,
        host_label: hosts.values().next().cloned(),
        protocols: hosts.keys().copied().collect(),
        protocol_hosts: hosts,
        auth_kind: create.auth_kind,
        key_configured: false,
        key_unconfirmed: false,
        has_custom_headers: false,
        has_balance_spec: false,
        has_quota_spec: false,
        balance_error: false,
        status: ConnectionState::Unknown,
        error_kind: None,
        latency_ms: None,
        protocol_statuses: Vec::new(),
        balance: None,
        enabled_model_count: 0,
        total_model_count: 0,
        new_model_count: 0,
        missing_model_count: 0,
        models,
    })
}

fn route(supported: &[Protocol], available: &[Protocol], convert: bool) -> ProviderRoute {
    use Protocol::*;
    if let Some(protocol) = supported.iter().find(|p| available.contains(p)) {
        return ProviderRoute::Direct {
            protocol: *protocol,
        };
    }
    let preference: &[Protocol] = match supported {
        [Anthropic] => &[Gemini, Chat, Responses],
        [Responses] => &[Gemini, Chat, Anthropic],
        [Gemini] => &[Chat, Anthropic, Responses],
        _ => &[],
    };
    if let Some(&upstream) = preference.iter().find(|p| available.contains(p)) {
        return if convert {
            ProviderRoute::Convert {
                agent_protocol: supported[0],
                upstream_protocol: upstream,
            }
        } else {
            ProviderRoute::Unavailable {
                reason: RouteUnavailableReason::ConversionDisabled,
                agent_protocol: Some(supported[0]),
                upstream_protocol: Some(upstream),
            }
        };
    }
    ProviderRoute::Unavailable {
        reason: if available.is_empty() {
            RouteUnavailableReason::NoEndpoints
        } else {
            RouteUnavailableReason::NoCompatibleProtocol
        },
        agent_protocol: None,
        upstream_protocol: None,
    }
}

impl Snapshot {
    fn rebuild_preview(&mut self) {
        for p in &mut self.providers {
            p.total_model_count = p.models.len();
            p.enabled_model_count = p.models.iter().filter(|model| model.enabled).count();
        }
        for agent in &mut self.agents {
            agent.compatible_providers = self
                .providers
                .iter()
                .map(|p| AgentProviderOption {
                    provider_id: p.id.clone(),
                    route: route(&agent.supported_protocols, &p.protocols, true),
                })
                .collect();
            for binding in &mut agent.bindings {
                if let Some(p) = self.providers.iter().find(|p| p.id == binding.provider_id) {
                    binding.route =
                        route(&agent.supported_protocols, &p.protocols, binding.convert);
                }
            }
        }
    }

    fn apply_agent_preview(&mut self, mutation: Mutation) -> Result<(), &'static str> {
        let id = mutation.agent_id().ok_or("operation_restricted")?;
        let agent = self
            .agents
            .iter_mut()
            .find(|a| a.agent_id == id)
            .ok_or("agent_unavailable")?;
        match mutation {
            Mutation::Bind { provider_id, .. } => {
                let provider = agent
                    .compatible_providers
                    .iter()
                    .find(|option| option.provider_id == provider_id)
                    .filter(|option| !matches!(option.route, ProviderRoute::Unavailable { .. }))
                    .ok_or("operation_restricted")?;
                agent.bindings.push(AgentBinding {
                    provider_id,
                    main_model: None,
                    fast_model: None,
                    subagent_model: None,
                    context_window: None,
                    convert: true,
                    terminal_enabled: false,
                    route: provider.route.clone(),
                });
            }
            Mutation::Unbind { provider_id, .. } => {
                agent.bindings.retain(|b| b.provider_id != provider_id);
                if matches!(agent.default_selection.as_ref(), Some(DefaultSelection::Provider{provider_id:id,..}) if id==&provider_id)
                {
                    agent.default_selection = None;
                }
            }
            Mutation::SetDefaultOfficial { .. } => {
                agent.default_selection = Some(DefaultSelection::Official)
            }
            Mutation::SetOfficialDisabled { disabled, .. } => {
                agent.official_disabled = disabled;
                if disabled && agent.default_selection == Some(DefaultSelection::Official) {
                    agent.default_selection = None;
                }
            }
            Mutation::SetDefaultProvider {
                provider_id, model, ..
            } => agent.default_selection = Some(DefaultSelection::Provider { provider_id, model }),
            Mutation::SetConvert {
                provider_id,
                convert,
                ..
            } => {
                let binding = agent
                    .bindings
                    .iter_mut()
                    .find(|b| b.provider_id == provider_id)
                    .ok_or("not_found")?;
                binding.convert = convert;
            }
            Mutation::UpdateBinding(u) => {
                let binding = agent
                    .bindings
                    .iter_mut()
                    .find(|b| b.provider_id == u.provider_id)
                    .ok_or("not_found")?;
                if let Some(fast) = u.fast_model {
                    binding.fast_model = fast;
                }
                if let Some(sub) = u.subagent_model {
                    binding.subagent_model = sub;
                }
                if let Some(ctx) = u.context_window {
                    binding.context_window = ctx;
                }
                if let Some(conv) = u.convert {
                    binding.convert = conv;
                }
                if let Some(term) = u.terminal_enabled {
                    binding.terminal_enabled = term;
                }
            }
            _ => return Err("operation_restricted"),
        }
        Ok(())
    }
}

impl State {
    fn preview_protocols(harness: &str) -> Vec<Protocol> {
        use Protocol::*;
        match harness {
            "claude-code" => vec![Anthropic],
            "codex" => vec![Responses],
            "gemini" => vec![Gemini],
            "opencode" | "pi" => vec![Anthropic, Chat, Responses],
            "deepseek" => vec![Chat, Responses, Anthropic],
            _ => vec![],
        }
    }

    pub(crate) fn preview_route(harness: &str, provider: &ProviderItem) -> ProviderRoute {
        route(&Self::preview_protocols(harness), &provider.protocols, true)
    }

    pub(crate) fn attach_preview_sources(
        &mut self,
        id: &str,
        name: &str,
        harness: &str,
        selected: &[String],
        disable_official: bool,
    ) -> Result<(), &'static str> {
        let snapshot = self.snapshot.as_ref().ok_or("agent_unavailable")?;
        if snapshot.agents.iter().any(|a| a.agent_id == id) {
            return Err("conflict");
        }
        let mut bindings = Vec::new();
        for provider_id in selected {
            let item = snapshot
                .providers
                .iter()
                .find(|p| p.id == *provider_id)
                .ok_or("conflict")?;
            let route = Self::preview_route(harness, item);
            if matches!(route, ProviderRoute::Unavailable { .. }) {
                return Err("operation_restricted");
            }
            bindings.push(AgentBinding {
                provider_id: provider_id.clone(),
                main_model: None,
                fast_model: None,
                subagent_model: None,
                context_window: None,
                convert: true,
                terminal_enabled: false,
                route,
            });
        }
        self.include_preview_agent(id, name, harness);
        let agent = self
            .snapshot
            .as_mut()
            .and_then(|s| s.agents.iter_mut().find(|a| a.agent_id == id))
            .ok_or("agent_unavailable")?;
        agent.official_disabled = disable_official;
        agent.bindings = bindings;
        Ok(())
    }

    pub(crate) fn include_preview_agent(&mut self, id: &str, name: &str, harness: &str) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if snapshot.agents.iter().any(|a| a.agent_id == id) {
            return;
        }
        let supported_protocols = Self::preview_protocols(harness);
        if supported_protocols.is_empty() {
            return;
        }
        snapshot.agents.push(AgentProviders {
            agent_id: id.to_owned(),
            name: name.to_owned(),
            harness_id: harness.to_owned(),
            supported_protocols,
            supports_terminal_config: matches!(
                harness,
                "claude-code" | "codex" | "opencode" | "pi"
            ),
            official_disabled: false,
            default_selection: None,
            bindings: Vec::new(),
            compatible_providers: Vec::new(),
        });
        snapshot.rebuild_preview();
    }

    pub(super) fn apply_preview(&mut self, mutation: Mutation) -> Result<(), &'static str> {
        let mut snapshot = self.snapshot.clone().ok_or("not_found")?;
        if mutation.needs_secret_input() || !mutation.still_valid_for(&snapshot) {
            return Err("operation_restricted");
        }
        snapshot.revision += 1;
        match mutation {
            Mutation::CreateProvider(create) => {
                let id = format!("preview-{}", snapshot.revision);
                snapshot
                    .providers
                    .push(provider(id, *create, self.preset.as_ref())?);
            }
            Mutation::RemoveProvider { provider_id } => {
                snapshot.providers.retain(|p| p.id != provider_id);
                for agent in &mut snapshot.agents {
                    agent.bindings.retain(|b| b.provider_id != provider_id);
                    if matches!(
                        agent.default_selection.as_ref(),
                        Some(DefaultSelection::Provider { provider_id: id, .. }) if id == &provider_id
                    ) {
                        agent.default_selection = None;
                    }
                }
            }
            mutation if mutation.agent_id().is_some() => snapshot.apply_agent_preview(mutation)?,
            mutation => {
                let id = mutation.provider_id().ok_or("operation_restricted")?;
                let target = snapshot
                    .providers
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or("not_found")?;
                match mutation {
                    Mutation::UpdateProvider(update) => {
                        if let Some(name) = update.name {
                            target.name = name;
                        }
                        if let Some(auth) = update.auth_kind {
                            target.auth_kind = auth;
                        }
                        if let Some(endpoints) = update.endpoints {
                            let hosts = endpoint_hosts(&endpoints)?;
                            target.is_local = update.is_local.ok_or("invalid_request")?;
                            target.protocols = hosts.keys().copied().collect();
                            target.host_label = hosts.values().next().cloned();
                            target.protocol_hosts = hosts;
                        }
                    }
                    Mutation::ToggleProviderDisabled { disabled, .. } => {
                        target.disabled = disabled;
                    }
                    Mutation::DismissTurnedOn { .. } => {
                        target.turned_on = false;
                    }
                    Mutation::SetFollowPreset { follow, .. } => {
                        target.follow_preset_updates = follow;
                    }
                    Mutation::SetNewModels { policy, .. } => {
                        target.new_models = policy;
                    }
                    Mutation::ToggleModel {
                        model_id, enabled, ..
                    } => {
                        target
                            .models
                            .iter_mut()
                            .find(|m| m.id == model_id)
                            .ok_or("not_found")?
                            .enabled = enabled;
                    }
                    Mutation::BatchSetModels {
                        model_ids,
                        enabled,
                        replace_with_id,
                        ..
                    } => {
                        for m in &mut target.models {
                            if replace_with_id.as_deref() == Some(m.id.as_str()) {
                                m.enabled = true;
                            } else if model_ids.iter().any(|id| id == &m.id) {
                                m.enabled = enabled;
                            }
                        }
                    }
                    Mutation::RemoveModel { model_id, .. } => {
                        target.models.retain(|m| m.id != model_id)
                    }
                    Mutation::UpsertModel(upsert) => {
                        let next = model(upsert.model);
                        if let Some(item) = target.models.iter_mut().find(|m| m.id == next.id) {
                            if !upsert.is_edit {
                                return Err("conflict");
                            }
                            *item = next;
                        } else {
                            if upsert.is_edit {
                                return Err("not_found");
                            }
                            target.models.push(next);
                        }
                    }
                    _ => return Err("operation_restricted"),
                }
            }
        }
        snapshot.rebuild_preview();
        self.apply_snapshot(snapshot, true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_an_agent_validates_its_sources_before_registering_any_binding() {
        let catalog = catalog::Catalog::bundled();
        let selection = catalog::SelectedPreset {
            preset: catalog
                .presets
                .iter()
                .find(|p| p.id == "yuyu")
                .unwrap()
                .clone(),
            sequence: catalog.sequence,
            route: 0,
        };
        let draft = selection
            .draft(
                "Model API",
                &selection.preset.models[0].id,
                "",
                AuthKind::Bearer,
                false,
            )
            .unwrap();
        let mut state = State {
            snapshot: Some(Snapshot::default()),
            preset: Some(selection),
            ..Default::default()
        };
        state
            .apply_preview(Mutation::CreateProvider(Box::new(draft)))
            .unwrap();
        let source = state.snapshot.as_ref().unwrap().providers[0].id.clone();
        let id = "codex~work";
        assert_eq!(
            state.attach_preview_sources(
                id,
                "Work",
                "codex",
                &[source.clone(), "removed".into()],
                true
            ),
            Err("conflict")
        );
        assert!(state.snapshot.as_ref().unwrap().agents.is_empty());
        state
            .attach_preview_sources(id, "Work", "codex", std::slice::from_ref(&source), true)
            .unwrap();
        let agent = &state.snapshot.as_ref().unwrap().agents[0];
        assert!(agent.official_disabled);
        assert_eq!(agent.agent_id, id);
        assert_eq!(agent.bindings.len(), 1);
        assert_eq!(agent.bindings[0].provider_id, source);
        assert!(!agent.bindings[0].terminal_enabled);
        assert_eq!(
            state.attach_preview_sources(id, "Again", "codex", &[], false),
            Err("conflict")
        );
        assert!(state.snapshot.as_ref().unwrap().agents[0].official_disabled);
    }

    #[test]
    fn offline_provider_edits_rebuild_models_and_preserve_binding_guards() {
        let catalog = catalog::Catalog::bundled();
        let selection = catalog::SelectedPreset {
            preset: catalog
                .presets
                .iter()
                .find(|p| p.id == "yuyu")
                .unwrap()
                .clone(),
            sequence: catalog.sequence,
            route: 0,
        };
        let model_id = selection.preset.models[0].id.clone();
        let draft = selection
            .draft("API", &model_id, "", AuthKind::Bearer, false)
            .unwrap();
        let mut state = State {
            snapshot: Some(Snapshot::default()),
            preset: Some(selection),
            ..Default::default()
        };
        state.include_preview_agent("codex", "Codex", "codex");
        state
            .apply_preview(Mutation::CreateProvider(Box::new(draft)))
            .unwrap();
        let snapshot = state.snapshot.as_ref().unwrap();
        let item = &snapshot.providers[0];
        assert_eq!(item.enabled_model_count, 1);
        assert!(item.total_model_count > 1);
        assert!(!item.key_configured);
        assert_eq!(item.status, ConnectionState::Unknown);
        let provider_id = item.id.clone();
        let agent_id = "codex".to_owned();
        state
            .apply_preview(Mutation::ToggleModel {
                provider_id: provider_id.clone(),
                model_id,
                enabled: false,
            })
            .unwrap();
        assert_eq!(
            state.snapshot.as_ref().unwrap().providers[0].enabled_model_count,
            0
        );
        state
            .apply_preview(Mutation::Bind {
                agent_id,
                provider_id: provider_id.clone(),
            })
            .unwrap();
        let remove = Mutation::RemoveProvider { provider_id };
        state.apply_preview(remove).unwrap();
        let snapshot = state.snapshot.as_ref().unwrap();
        assert!(snapshot.providers.is_empty());
        assert!(snapshot.agents[0].bindings.is_empty());
        assert!(snapshot.agents[0].compatible_providers.is_empty());
    }
}
