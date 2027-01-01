use super::*;

const TITLE_LENGTH_CHARS: usize = 60;
const MAX_PERMISSION_OPTIONS: usize = 16;
const MAX_OPTION_NAME_BYTES: usize = 200;
const MAX_OPTION_DESC_BYTES: usize = 1024;

pub(super) fn sanitize_id(raw: &str) -> Option<&str> {
    if !raw.is_empty()
        && !raw.trim().is_empty()
        && !has_control_char(raw)
        && utf16_len(raw) <= MAX_ENTRY_ID_UTF16
    {
        Some(raw)
    } else {
        None
    }
}

pub(super) fn sanitize_short_text(raw: &str, max_bytes: usize) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_utf8(trimmed, max_bytes))
    }
}

pub(super) fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

pub(super) fn id_number(id: &str) -> u64 {
    let Some((prefix, rest)) = id.split_once(':') else {
        return 0;
    };
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return 0;
    }
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    rest.parse::<u64>().unwrap_or(0)
}

pub(super) fn is_valid_interrupted(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let Some(_) = obj.get("at").and_then(json_safe_nonneg_u64) else {
        return false;
    };
    let Some(reason) = obj.get("reason").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(reason, "update" | "restart" | "crash") {
        return false;
    }
    for flag in [
        "waitingForUser",
        "waitingBackground",
        "scheduled",
        "hostOnly",
    ] {
        if let Some(v) = obj.get(flag)
            && !v.is_boolean()
        {
            return false;
        }
    }
    if let Some(ver) = obj.get("fromVersion")
        && !ver.is_string()
    {
        return false;
    }
    true
}

pub(super) fn validate_settings_agent_enabled(
    settings: Option<&Value>,
    agent_id: &str,
) -> ResultOf<()> {
    let Some(raw) = settings else {
        return Ok(());
    };
    let obj = require_object(raw)?;
    if let Some(v) = obj.get("version") {
        let ver = json_safe_nonneg_u64(v).ok_or("invalid_settings")?;
        if ver > SETTINGS_VERSION {
            return Err("unsupported_settings_version");
        }
    }
    if let Some(disabled) = obj.get("disabledAgents")
        && !disabled.is_null()
    {
        let arr = disabled.as_array().ok_or("invalid_settings")?;
        for item in arr {
            let id = item.as_str().ok_or("invalid_settings")?;
            if id == agent_id {
                return Err("agent_unavailable");
            }
        }
    }
    if let Some(agents) = obj.get("agents")
        && !agents.is_null()
    {
        let map = agents.as_object().ok_or("invalid_settings")?;
        for key in [agent_id, harness_of(agent_id)] {
            if let Some(entry) = map.get(key)
                && !entry.is_null()
            {
                let eo = entry.as_object().ok_or("invalid_settings")?;
                if eo.get("enabled") == Some(&Value::Bool(false))
                    || eo.get("uninstalled") == Some(&Value::Bool(true))
                {
                    return Err("agent_unavailable");
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check_turn_state(state: &Value) -> ResultOf<()> {
    if !state.is_object() || (!state["sideChat"].is_null() && !state["sideChat"].is_object()) {
        return Err("invalid_thread");
    }
    if !state["swarm"].is_null() {
        return Err("operation_restricted");
    }
    for key in ["queue", "pendingInterSession"] {
        if !state[key].is_null() && !state[key].as_array().is_some_and(Vec::is_empty) {
            return Err("session_busy");
        }
    }
    Ok(())
}

pub(super) fn validate_stored_session(value: &Value) -> ResultOf<()> {
    let obj = value.as_object().ok_or("invalid_thread")?;
    match obj.get("title") {
        Some(Value::Null | Value::String(_)) => {}
        _ => return Err("invalid_thread"),
    }
    let config = obj
        .get("config")
        .and_then(Value::as_array)
        .ok_or("invalid_session_config")?;
    for item in config {
        let co = item.as_object().ok_or("invalid_session_config")?;
        let ok_type = matches!(
            co.get("type").and_then(Value::as_str),
            Some("select" | "boolean")
        );
        let ok_val = matches!(co.get("value"), Some(Value::String(_) | Value::Bool(_)));
        if co.get("id").and_then(Value::as_str).is_none()
            || co.get("name").and_then(Value::as_str).is_none()
            || !ok_type
            || !ok_val
        {
            return Err("invalid_session_config");
        }
    }
    let commands = obj
        .get("commands")
        .and_then(Value::as_array)
        .ok_or("invalid_commands")?;
    for item in commands {
        let co = item.as_object().ok_or("invalid_commands")?;
        let ok_kind = match co.get("kind") {
            None => true,
            Some(Value::String(s)) => matches!(s.as_str(), "command" | "skill"),
            _ => false,
        };
        if co.get("name").and_then(Value::as_str).is_none()
            || co.get("description").and_then(Value::as_str).is_none()
            || !ok_kind
        {
            return Err("invalid_commands");
        }
    }
    match obj.get("usage") {
        Some(Value::Null | Value::Object(_)) => {}
        _ => return Err("invalid_thread"),
    }
    match obj.get("subagent") {
        Some(Value::Null | Value::Object(_)) => {}
        _ => return Err("invalid_thread"),
    }
    Ok(())
}

pub(super) fn extract_control_values(
    stored_session: &Value,
    row: &Value,
) -> (Option<String>, Option<String>, Option<String>) {
    let config_arr = stored_session.get("config").and_then(Value::as_array);
    let row_cfg = row.get("config").and_then(Value::as_object);

    let from_stored = |category: &str, ids: &[&str]| -> Option<String> {
        let arr = config_arr?;
        arr.iter()
            .find_map(|item| {
                let obj = item.as_object()?;
                if obj.get("category").and_then(Value::as_str) == Some(category) {
                    obj.get("value")
                        .and_then(Value::as_str)
                        .and_then(sanitize_id)
                        .map(str::to_owned)
                } else {
                    None
                }
            })
            .or_else(|| {
                arr.iter().find_map(|item| {
                    let obj = item.as_object()?;
                    let id = obj.get("id").and_then(Value::as_str)?;
                    if ids.contains(&id) {
                        obj.get("value")
                            .and_then(Value::as_str)
                            .and_then(sanitize_id)
                            .map(str::to_owned)
                    } else {
                        None
                    }
                })
            })
    };

    let from_row_cfg = |keys: &[&str]| -> Option<String> {
        let map = row_cfg?;
        for k in keys {
            if let Some(val) = map.get(*k).and_then(Value::as_str).and_then(sanitize_id) {
                return Some(val.to_owned());
            }
        }
        None
    };

    let model = from_stored("model", &["model"])
        .or_else(|| from_row_cfg(&["model"]))
        .or_else(|| {
            row.get("model")
                .and_then(Value::as_str)
                .and_then(sanitize_id)
                .map(str::to_owned)
        });
    let mode = from_stored("mode", &["mode"]).or_else(|| from_row_cfg(&["mode"]));
    let effort = from_stored(
        "thought_level",
        &["thought_level", "effort", "reasoning_effort"],
    )
    .or_else(|| from_row_cfg(&["thought_level", "effort", "reasoning_effort"]));

    (model, mode, effort)
}

pub(super) fn sync_config_controls(
    stored_session: &mut Value,
    model: Option<&str>,
    mode: Option<&str>,
    effort: Option<&str>,
) -> bool {
    let mut changed = false;
    if !stored_session.get("config").is_some_and(Value::is_array) {
        stored_session["config"] = json!([]);
    }
    let Some(config) = stored_session
        .get_mut("config")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };

    for (cat, id, label, val) in [
        ("model", "model", "Model", model),
        ("mode", "mode", "Mode", mode),
        ("thought_level", "thought_level", "Effort", effort),
    ] {
        let Some(val) = val.and_then(sanitize_id) else {
            continue;
        };
        if let Some(existing) = config.iter_mut().find(|item| {
            item.as_object().is_some_and(|o| {
                o.get("category").and_then(Value::as_str) == Some(cat)
                    && o.get("type").and_then(Value::as_str) == Some("select")
            })
        }) {
            if existing.get("value").and_then(Value::as_str) != Some(val) {
                existing["value"] = json!(val);
                changed = true;
            }
            let has_choice = existing
                .get("choices")
                .and_then(Value::as_array)
                .is_some_and(|choices| {
                    choices
                        .iter()
                        .any(|c| c.get("value").and_then(Value::as_str) == Some(val))
                });
            if !has_choice {
                if !existing.get("choices").is_some_and(Value::is_array) {
                    existing["choices"] = json!([]);
                }
                if let Some(choices) = existing.get_mut("choices").and_then(Value::as_array_mut) {
                    choices.push(json!({ "value": val, "name": val }));
                    changed = true;
                }
            }
        } else {
            config.push(json!({
                "id": id,
                "name": label,
                "category": cat,
                "type": "select",
                "value": val,
                "choices": [{ "value": val, "name": val }],
            }));
            changed = true;
        }
    }

    changed
}

pub(super) fn derive_fallback_title(text: &str, agent_id: &str) -> Option<String> {
    let cleaned = title_without_ahead(text);
    let lines: Vec<&str> = cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let candidate = lines
        .iter()
        .copied()
        .find(|line| !line.starts_with('>'))
        .or_else(|| {
            lines
                .first()
                .map(|line| line.trim_start_matches(['>', ' ', '\t']))
        })
        .unwrap_or("");
    let no_ctrl: String = candidate
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = no_ctrl.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(TITLE_LENGTH_CHARS).collect();
    let final_title = truncated.trim_end();
    if final_title.is_empty() {
        return None;
    }
    if harness_of(agent_id) == "codex" && is_reserved_codex_title(final_title) {
        return None;
    }
    Some(final_title.to_owned())
}

pub(super) fn normalize_tool_status(status: &str) -> &'static str {
    match status {
        "pending" => "pending",
        "in_progress" => "in_progress",
        "completed" => "completed",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => "in_progress",
    }
}

pub(super) fn infer_tool_kind(title: &str) -> &'static str {
    let lower = title.to_ascii_lowercase();
    if lower.starts_with("read ") || lower == "read file" {
        "read"
    } else if lower.starts_with("edit ") || lower.starts_with("write ") || lower == "edit files" {
        "edit"
    } else if lower.starts_with("delete ") || lower.starts_with("remove ") {
        "delete"
    } else if lower.starts_with("move ") || lower.starts_with("rename ") {
        "move"
    } else if lower.starts_with("search ") || lower.starts_with("list files") {
        "search"
    } else if lower.starts_with("run ") || lower.contains("command") || lower.contains("shell") {
        "execute"
    } else if lower.starts_with("open ") || lower.starts_with("fetch ") || lower.contains("web") {
        "fetch"
    } else {
        "other"
    }
}

pub(super) fn normalize_permission_options(raw: &[Value]) -> ResultOf<Vec<Value>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw.iter().take(MAX_PERMISSION_OPTIONS) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .or_else(|| obj.get("optionId"))
            .and_then(Value::as_str)
            .and_then(sanitize_id)
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let kind = match obj.get("kind").and_then(Value::as_str) {
            Some("allow_once") => "allow_once",
            Some("allow_always") => "allow_always",
            Some("reject_once") => "reject_once",
            Some("reject_always") => "reject_always",
            _ => continue,
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .and_then(|s| sanitize_short_text(s, MAX_OPTION_NAME_BYTES))
            .unwrap_or_else(|| id.to_owned());
        let mut mapped = Map::new();
        mapped.insert("id".to_owned(), json!(id));
        mapped.insert("name".to_owned(), json!(name));
        mapped.insert("kind".to_owned(), json!(kind));
        if let Some(desc) = obj
            .get("description")
            .and_then(Value::as_str)
            .and_then(|s| sanitize_short_text(s, MAX_OPTION_DESC_BYTES))
        {
            mapped.insert("description".to_owned(), json!(desc));
        }
        if let Some(pref) = obj.get("preferred").and_then(Value::as_bool) {
            mapped.insert("preferred".to_owned(), json!(pref));
        }
        if let Some(note) = obj.get("note").and_then(Value::as_bool) {
            mapped.insert("note".to_owned(), json!(note));
        }
        out.push(Value::Object(mapped));
    }
    if out.is_empty() {
        return Err(INVALID);
    }
    Ok(out)
}

/// Settles an open entry in place (`streaming: false`, unfinished tools -> `cancelled`,
/// pending permission -> `null` + `permissionResult`). Returns `true` if modified.
pub(super) fn settle_entry_in_place(
    entry: &mut Value,
    thought_duration_ms: Option<u64>,
    perm_result: &str,
) -> bool {
    let Some(obj) = entry.as_object_mut() else {
        return false;
    };
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut changed = false;
    match kind.as_str() {
        "agent" => {
            if obj.get("streaming") == Some(&Value::Bool(true)) {
                obj.insert("streaming".to_owned(), json!(false));
                changed = true;
            }
        }
        "thought" => {
            if obj.get("streaming") == Some(&Value::Bool(true)) {
                obj.insert("streaming".to_owned(), json!(false));
                if let Some(ms) = thought_duration_ms {
                    obj.insert("durationMs".to_owned(), json!(ms));
                }
                changed = true;
            }
        }
        "tool" => {
            if matches!(
                obj.get("status").and_then(Value::as_str),
                Some("pending" | "in_progress")
            ) {
                obj.insert("status".to_owned(), json!("cancelled"));
                changed = true;
            }
            if obj.get("permission").is_some_and(|v| !v.is_null()) {
                obj.insert("permission".to_owned(), Value::Null);
                if obj.get("permissionResult").is_none_or(Value::is_null) {
                    obj.insert("permissionResult".to_owned(), json!(perm_result));
                }
                changed = true;
            }
        }
        "compaction" => {
            if obj.get("status").and_then(Value::as_str) == Some("in_progress") {
                obj.insert("status".to_owned(), json!("cancelled"));
                changed = true;
            }
        }
        _ => {}
    }
    changed
}

// ---------------------------------------------------------------------------
// Usage normalization across Codex, OpenCode, Pi, and ACP runtime events
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub(super) struct TokenTotalsState {
    pub(super) total: u64,
    pub(super) input: u64,
    pub(super) output: u64,
    pub(super) thought: u64,
    pub(super) cache_read: u64,
    pub(super) cache_write: u64,
}

impl TokenTotalsState {
    fn from_object(obj: &Map<String, Value>) -> Option<Self> {
        let input = obj.get("input").and_then(json_safe_nonneg_u64);
        let output = obj.get("output").and_then(json_safe_nonneg_u64);
        let total_raw = obj
            .get("total")
            .or_else(|| obj.get("totalTokens"))
            .and_then(json_safe_nonneg_u64);
        if input.is_none() && output.is_none() && total_raw.is_none() {
            return None;
        }
        let input = input.unwrap_or(0);
        let output = output.unwrap_or(0);
        let thought = obj
            .get("thought")
            .or_else(|| obj.get("reasoning"))
            .and_then(json_safe_nonneg_u64)
            .unwrap_or(0);
        let cache_read = obj
            .get("cacheRead")
            .and_then(json_safe_nonneg_u64)
            .unwrap_or(0);
        let cache_write = obj
            .get("cacheWrite")
            .and_then(json_safe_nonneg_u64)
            .unwrap_or(0);
        let total = total_raw.unwrap_or_else(|| {
            input
                .saturating_add(output)
                .saturating_add(thought)
                .saturating_add(cache_read)
                .saturating_add(cache_write)
        });
        Some(Self {
            total,
            input,
            output,
            thought,
            cache_read,
            cache_write,
        })
    }

    fn add_assign(&mut self, delta: &Self) {
        self.total = self.total.saturating_add(delta.total);
        self.input = self.input.saturating_add(delta.input);
        self.output = self.output.saturating_add(delta.output);
        self.thought = self.thought.saturating_add(delta.thought);
        self.cache_read = self.cache_read.saturating_add(delta.cache_read);
        self.cache_write = self.cache_write.saturating_add(delta.cache_write);
    }

    fn to_json(&self) -> Value {
        json!({
            "total": self.total,
            "input": self.input,
            "output": self.output,
            "thought": self.thought,
            "cacheRead": self.cache_read,
            "cacheWrite": self.cache_write,
        })
    }
}

#[derive(Clone)]
pub(super) struct UsageCostState {
    pub(super) amount: f64,
    pub(super) currency: String,
    pub(super) source: Option<String>,
}

impl UsageCostState {
    fn to_json(&self) -> Value {
        let mut out = json!({
            "amount": self.amount,
            "currency": &self.currency,
        });
        if let Some(src) = self.source.as_deref() {
            out["source"] = json!(src);
        }
        out
    }
}

#[derive(Clone, Default)]
pub(super) struct SessionUsageState {
    pub(super) used: u64,
    pub(super) size: u64,
    pub(super) cost: Option<UsageCostState>,
    pub(super) tokens: Option<TokenTotalsState>,
    pub(super) last_request_at: Option<u64>,
}

pub(super) struct StepUsageDelta {
    pub(super) input: u64,
    pub(super) output: u64,
    pub(super) reasoning: u64,
    pub(super) cache_read: u64,
    pub(super) cache_write: u64,
    pub(super) cost_usd: Option<f64>,
    pub(super) last_request: Option<Value>,
}

impl StepUsageDelta {
    pub(super) fn has_tokens(&self) -> bool {
        self.input > 0
            || self.output > 0
            || self.reasoning > 0
            || self.cache_read > 0
            || self.cache_write > 0
    }
}

#[derive(Default)]
pub(super) struct TurnModelUsageState {
    input: u64,
    output: u64,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
    cost_usd: Option<f64>,
    missing_cost: bool,
}

impl TurnModelUsageState {
    pub(super) fn add(&mut self, delta: StepUsageDelta) {
        self.input = self.input.saturating_add(delta.input);
        self.output = self.output.saturating_add(delta.output);
        self.reasoning = self.reasoning.saturating_add(delta.reasoning);
        self.cache_read = self.cache_read.saturating_add(delta.cache_read);
        self.cache_write = self.cache_write.saturating_add(delta.cache_write);
        if let Some(c) = delta.cost_usd {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + c);
        } else {
            self.missing_cost = true;
        }
    }
}

pub(super) fn build_turn_usage(models: &BTreeMap<String, TurnModelUsageState>) -> Option<Value> {
    if models.is_empty() {
        return None;
    }
    let mut items = Vec::with_capacity(models.len());
    let mut total_cost = 0.0f64;
    let mut has_cost = false;
    let mut partial = false;
    for (name, st) in models {
        if st.missing_cost {
            partial = true;
        }
        let model_cost = st.cost_usd;
        if let Some(c) = model_cost {
            total_cost += c;
            has_cost = true;
        } else {
            partial = true;
        }
        let mut m = json!({
            "model": name,
            "input": st.input,
            "output": st.output,
            "cacheRead": st.cache_read,
            "cacheWrite": st.cache_write,
            "costUsd": model_cost,
        });
        if st.reasoning > 0 {
            m["reasoning"] = json!(st.reasoning);
        }
        items.push(m);
    }
    let mut out = json!({
        "models": items,
        "costUsd": if has_cost { json!(total_cost) } else { Value::Null },
    });
    if has_cost && partial {
        out["partialCost"] = json!(true);
    }
    Some(out)
}

pub(super) fn parse_existing_usage(raw: Option<&Value>) -> Option<SessionUsageState> {
    let obj = raw?.as_object()?;
    let used = obj.get("used").and_then(json_safe_nonneg_u64).unwrap_or(0);
    let size = obj.get("size").and_then(json_safe_nonneg_u64).unwrap_or(0);
    let cost = obj.get("cost").and_then(parse_cost_object);
    let tokens = obj
        .get("tokens")
        .and_then(Value::as_object)
        .and_then(TokenTotalsState::from_object);
    let last_request_at = obj
        .get("cache")
        .and_then(Value::as_object)
        .and_then(|c| c.get("lastRequestAt"))
        .and_then(json_safe_nonneg_u64)
        .filter(|&v| v > 0);
    Some(SessionUsageState {
        used,
        size,
        cost,
        tokens,
        last_request_at,
    })
}

fn parse_cost_object(val: &Value) -> Option<UsageCostState> {
    let obj = val.as_object()?;
    let amount = obj
        .get("amount")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)?;
    let currency = obj
        .get("currency")
        .and_then(Value::as_str)
        .filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))?;
    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "reported" | "estimated"))
        .map(str::to_owned);
    Some(UsageCostState {
        amount,
        currency: currency.to_owned(),
        source,
    })
}

impl SessionUsageState {
    pub(super) fn apply_event(
        &mut self,
        obj: &Map<String, Value>,
        now: u64,
    ) -> Option<StepUsageDelta> {
        let mut changed = false;
        let mut delta = StepUsageDelta {
            input: 0,
            output: 0,
            reasoning: 0,
            cache_read: 0,
            cache_write: 0,
            cost_usd: None,
            last_request: None,
        };

        if let Some(used) = obj.get("used").and_then(json_safe_nonneg_u64) {
            self.used = used;
            changed = true;
        }
        if let Some(size) = obj
            .get("size")
            .or_else(|| obj.get("contextWindow"))
            .and_then(json_safe_nonneg_u64)
            .filter(|&s| s > 0)
        {
            self.size = size;
            changed = true;
        }

        if let Some(cost_val) = obj.get("cost") {
            if let Some(parsed) = parse_cost_object(cost_val) {
                if parsed.currency == "USD" {
                    delta.cost_usd = Some(parsed.amount);
                }
                self.cost = Some(parsed);
                changed = true;
            } else if let Some(amount) = cost_val.as_f64().filter(|v| v.is_finite() && *v >= 0.0) {
                delta.cost_usd = Some(amount);
                match self.cost.as_mut() {
                    Some(existing) if existing.currency == "USD" => {
                        existing.amount += amount;
                    }
                    _ => {
                        self.cost = Some(UsageCostState {
                            amount,
                            currency: "USD".to_owned(),
                            source: Some("reported".to_owned()),
                        });
                    }
                }
                changed = true;
            }
        }

        // Codex sends cumulative `tokens` + per-request `last`; Pi/OpenCode/ACP totals send step counts.
        if let Some(cum) = obj
            .get("tokens")
            .and_then(Value::as_object)
            .and_then(TokenTotalsState::from_object)
        {
            self.tokens = Some(cum);
            changed = true;
            if let Some(last) = obj
                .get("last")
                .and_then(Value::as_object)
                .and_then(TokenTotalsState::from_object)
            {
                delta.input = last.input;
                delta.output = last.output;
                delta.reasoning = last.thought;
                delta.cache_read = last.cache_read;
                delta.cache_write = last.cache_write;
                delta.last_request = Some(make_last_request(now, &last));
            }
        } else if let Some(step) = TokenTotalsState::from_object(obj) {
            match self.tokens.as_mut() {
                Some(existing) => existing.add_assign(&step),
                None => self.tokens = Some(step.clone()),
            }
            if obj.get("used").is_none() {
                let ctx = step
                    .input
                    .saturating_add(step.cache_read)
                    .saturating_add(step.cache_write);
                if ctx > 0 {
                    self.used = ctx;
                }
            }
            delta.input = step.input;
            delta.output = step.output;
            delta.reasoning = step.thought;
            delta.cache_read = step.cache_read;
            delta.cache_write = step.cache_write;
            delta.last_request = Some(make_last_request(now, &step));
            changed = true;
        }

        if changed && now > 0 {
            self.last_request_at = Some(now);
        }

        changed.then_some(delta)
    }

    pub(super) fn to_json(&self) -> Value {
        let mut out = json!({
            "used": self.used,
            "size": self.size,
            "cost": self.cost.as_ref().map(UsageCostState::to_json),
            "tokens": self.tokens.as_ref().map(TokenTotalsState::to_json),
        });
        if let Some(at) = self.last_request_at {
            out["cache"] = json!({ "lastRequestAt": at });
        }
        out
    }
}

fn make_last_request(now: u64, t: &TokenTotalsState) -> Value {
    json!({
        "at": now,
        "input": t.input,
        "cacheRead": t.cache_read,
        "cacheWrite": t.cache_write,
        "output": t.output,
        "ms": Value::Null,
    })
}
