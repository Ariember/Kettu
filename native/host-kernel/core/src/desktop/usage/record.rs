//! Settled native turns use the same model keys and buckets as the agent host.
use super::{
    db::{UsageRowInput, UsageStore},
    harness_of,
    pricing::normalize_model,
};
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub(in crate::desktop) struct TurnModelUsageState {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total: u64,
    pub cost_usd: Option<f64>,
    pub missing_cost: bool,
}

impl TurnModelUsageState {
    fn separate_reasoning(&self, harness: &str) -> Option<u64> {
        // Codex includes thought tokens in output. Qwen providers differ.
        match harness {
            "opencode" => Some(self.reasoning),
            "qwen" if self.reasoning > 0 => {
                let total = self
                    .input
                    .checked_add(self.output)?
                    .checked_add(self.cache_read)?
                    .checked_add(self.cache_write)?
                    .checked_add(self.reasoning)?;
                (self.total == total).then_some(self.reasoning)
            }
            _ => None,
        }
    }
}

/// Detached from the transcript writer so the broker can persist it on a worker.
pub struct UsageRecord {
    pub(in crate::desktop) agent: String,
    pub(in crate::desktop) project: String,
    pub(in crate::desktop) session: String,
    pub(in crate::desktop) acp_session: String,
    pub(in crate::desktop) entry: String,
    pub(in crate::desktop) at: i64,
    pub(in crate::desktop) models: BTreeMap<String, TurnModelUsageState>,
}

impl UsageRecord {
    pub fn agent(&self) -> &str {
        &self.agent
    }

    pub fn write(&self, profile: &Path) -> Result<(), &'static str> {
        fn add(count: &mut i64, n: u64) -> Result<(), &'static str> {
            *count = count.checked_add_unsigned(n).ok_or("request_failed")?;
            Ok(())
        }

        let harness = harness_of(&self.agent);
        let mut rows = BTreeMap::new();
        for (name, tokens) in &self.models {
            let reasoning = tokens.separate_reasoning(harness);
            if tokens.input == 0
                && tokens.output == 0
                && tokens.cache_read == 0
                && tokens.cache_write == 0
                && reasoning.unwrap_or(0) == 0
            {
                continue;
            }
            let model = normalize_model(name);
            let row = rows.entry(model).or_insert_with_key(|model| UsageRowInput {
                key: format!("ob:{}:{}:{model}", self.session, self.entry),
                source: "kettu".into(),
                agent_id: self.agent.clone(),
                session_id: Some(self.acp_session.clone()),
                project: Some(self.project.clone()),
                model: model.clone(),
                at: self.at,
                input: 0,
                output: 0,
                reasoning: None,
                cache_read: 0,
                cache_write: 0,
                cache_write_1h: 0,
                turn: 0,
                model_turn: Some(1),
                cost: None,
                copied: false,
                usage_unknown: false,
            });
            add(&mut row.input, tokens.input)?;
            add(&mut row.output, tokens.output)?;
            add(&mut row.cache_read, tokens.cache_read)?;
            add(&mut row.cache_write, tokens.cache_write)?;
            if let Some(separate) = reasoning {
                add(row.reasoning.get_or_insert(0), separate)?;
            }
        }
        let mut rows: Vec<_> = rows.into_values().collect();
        let Some(first) = rows.first_mut() else {
            return Ok(());
        };
        first.turn = 1;
        let mut store = UsageStore::open(profile, true)?.ok_or("request_failed")?;
        store.write_batch(&rows, None, None, self.at)?;
        Ok(())
    }
}
