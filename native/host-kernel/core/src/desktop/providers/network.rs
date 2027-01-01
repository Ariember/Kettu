//! Bounded, redirect-free requests. Only the profile owner applies their results.
use super::*;
use reqwest::{
    Url,
    blocking::Client,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub struct Task {
    lib: Library,
    ids: Vec<String>,
    action: String,
}

pub struct Completed {
    lib: Library,
    preview: Option<Preview>,
}

impl Task {
    pub fn prepare(profile: &Path, data: &Value) -> ResultOf<Self> {
        let action = validate(data)?;
        let lib = Library::load(profile)?;
        let mut ids = Vec::new();
        match action {
            "refreshBalances" => {
                if let Some(v) = data.get("providerIds") {
                    let requested = v
                        .as_array()
                        .filter(|v| !v.is_empty() && v.len() <= 128)
                        .ok_or(INVALID)?;
                    for value in requested {
                        let id = provider_id(value)?.to_owned();
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                } else {
                    for p in lib.providers() {
                        if p["disabled"] != true
                            && p["balanceSpec"].is_object()
                            && !local(&p["endpoints"])
                        {
                            ids.push(provider_id(&p["id"])?.to_owned());
                        }
                    }
                }
            }
            "refreshBalance" | "syncModels" | "probeProvider" => {
                ids.push(provider_id(&data["providerId"])?.to_owned())
            }
            _ => return Err(INVALID),
        }
        for id in &ids {
            let p = lib.find(id)?;
            if key_held(p, &lib)
                || p["disabled"] == true
                || (action.starts_with("refresh")
                    && (local(&p["endpoints"]) || !p["balanceSpec"].is_object()))
            {
                return Err(RESTRICTED);
            }
        }
        Ok(Self {
            lib,
            ids,
            action: action.into(),
        })
    }

    pub fn run(mut self, cancelled: &AtomicBool) -> ResultOf<Completed> {
        let client = Client::builder()
            .timeout(Duration::from_secs(8))
            .connect_timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| FAILED)?;
        let mut preview = None;
        for id in self.ids {
            if cancelled.load(Ordering::Acquire) {
                return Err(RESTRICTED);
            }
            let mut p = self.lib.find(&id)?.clone();
            let key = self.lib.key(&id);
            if self.action.starts_with("refresh") {
                match balance(&client, &p, key) {
                    Ok(value) => p["balance"] = value,
                    Err(_) => {
                        if !p["balance"].is_object() {
                            p["balance"] = json!({"total":null,"currency":p["currency"].as_str().unwrap_or("USD")});
                        }
                        p["balance"]["error"] = json!("request_failed");
                        p["balance"]["stale"] = json!(true);
                    }
                }
            } else {
                let report = probe(&client, &p, key, cancelled, self.action == "probeProvider")?;
                if self.action == "syncModels" {
                    if report.status["state"] != "connected" {
                        return Err(FAILED);
                    }
                    preview = Some(Preview::new(id, &p, report)?);
                    continue;
                }
                p["status"] = report.status;
                if p["status"]["state"] == "connected" {
                    merge_models(&mut p, &report.models, report.complete)?;
                }
            }
            p["updatedAt"] = json!(now_ms());
            self.lib.replace(p)?;
        }
        Ok(Completed {
            lib: self.lib,
            preview,
        })
    }
}

impl Completed {
    pub fn commit(mut self, profile: &Path, raw: &Value, state: &mut State) -> ResultOf<Value> {
        let agents = Agents::load(raw)?;
        if !self.lib.current(profile)? {
            return Err(CONFLICT);
        }
        if let Some(view) = self.preview {
            state.preview = Some(view);
        } else {
            self.lib.save(profile)?;
        }
        state.snapshot(&agents, &self.lib)
    }
}

pub(super) struct Preview {
    pub pid: String,
    before: Value,
    sync_token: String,
    added: Vec<Value>,
    missing: Vec<String>,
    unchanged: Vec<String>,
}

impl Preview {
    fn new(pid: String, p: &Value, report: Report) -> ResultOf<Self> {
        let mut added = Vec::new();
        let mut unchanged = Vec::new();
        for m in &report.models {
            if models(p).iter().any(|row| row["id"] == m["id"]) {
                unchanged.push(model_id(&m["id"])?.to_owned());
            } else {
                added.push(m.clone());
            }
        }
        let mut missing = Vec::new();
        if report.complete {
            for m in models(p) {
                if !report.models.iter().any(|row| row["id"] == m["id"]) {
                    missing.push(model_id(&m["id"])?.to_owned());
                }
            }
        }
        Ok(Self {
            pid,
            before: p.clone(),
            sync_token: token("sync")?,
            added,
            missing,
            unchanged,
        })
    }

    pub fn current(&self, lib: &Library) -> bool {
        lib.find(&self.pid).is_ok_and(|p| p == &self.before)
    }

    pub fn wire(&self, lib: &Library, agents: &Agents) -> Value {
        let missing = self
            .missing
            .iter()
            .map(|id| {
                let names = bindings::protected(lib, &self.pid, id)
                    .into_iter()
                    .map(|id| {
                        agents
                            .entries
                            .get(&id)
                            .map(|a| a.name.clone())
                            .unwrap_or(id)
                    })
                    .collect::<Vec<_>>();
                json!({"id":id,"protectedBy":names})
            })
            .collect::<Vec<_>>();
        json!({"providerId":self.pid,"syncToken":self.sync_token,"added":self.added,"missing":missing,
            "upstreamCount":self.added.len()+self.unchanged.len(),"unchangedCount":self.unchanged.len(),
            "unchangedSample":self.unchanged.iter().take(8).collect::<Vec<_>>()})
    }

    pub fn apply(&self, lib: &mut Library, data: &Value) -> ResultOf<()> {
        if data["syncToken"] != self.sync_token {
            return Err(MISSING);
        }
        if data["providerId"] != self.pid || !self.current(lib) {
            return Err(CONFLICT);
        }
        let add = model_ids(&data["addIds"])?;
        let remove = model_ids(&data["removeIds"])?;
        if (add.is_empty() && remove.is_empty()) || !add.is_disjoint(&remove) {
            return Err(INVALID);
        }
        if add
            .iter()
            .any(|id| !self.added.iter().any(|m| m["id"] == *id))
            || remove
                .iter()
                .any(|id| !self.missing.iter().any(|s| s.as_str() == *id))
        {
            return Err(CONFLICT);
        }
        if remove
            .iter()
            .any(|id| !bindings::protected(lib, &self.pid, id).is_empty())
        {
            return Err(RESTRICTED);
        }
        let mut p = self.before.clone();
        let list = p["models"].as_array_mut().ok_or(FAILED)?;
        list.retain(|m| !remove.contains(m["id"].as_str().unwrap_or_default()));
        list.extend(
            self.added
                .iter()
                .filter(|m| add.contains(m["id"].as_str().unwrap_or_default()))
                .cloned(),
        );
        if list.len() > MAX_MODELS
            || (list.is_empty()
                && lib.assignments["agents"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .any(|(_, cfg)| {
                        cfg["bindings"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|b| b["providerId"] == self.pid)
                    }))
        {
            return Err(RESTRICTED);
        }
        p["updatedAt"] = json!(now_ms());
        lib.replace(p)
    }
}

fn merge_models(p: &mut Value, upstream: &[Value], complete: bool) -> ResultOf<()> {
    let policy = records::policy(p).to_owned();
    let picked = p["modelsPicked"] == true;
    let list = p["models"].as_array_mut().ok_or(FAILED)?;
    let enabled = list
        .iter()
        .filter(|m| m["enabled"] == true)
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    for model in list.iter_mut() {
        if upstream.iter().any(|m| m["id"] == model["id"]) {
            model
                .as_object_mut()
                .ok_or(FAILED)?
                .remove("missingUpstream");
        } else if complete && model["source"] == "synced" {
            model["missingUpstream"] = json!(true);
        }
    }
    for mut model in upstream.iter().cloned() {
        if list.len() >= MAX_MODELS {
            break;
        }
        if list.iter().any(|m| m["id"] == model["id"]) {
            continue;
        }
        let id = model_id(&model["id"])?;
        let series = |s: &str| {
            s.chars()
                .filter(|c| !c.is_ascii_digit() && *c != '.')
                .collect::<String>()
                .to_ascii_lowercase()
        };
        let enable = (!picked || !enabled.is_empty())
            && (policy == "all"
                || (policy == "series" && enabled.iter().any(|old| series(old) == series(id))));
        model["enabled"] = json!(enable);
        model["isNew"] = json!(true);
        list.push(model);
    }
    Ok(())
}

pub(super) fn headers(p: &Value, key: Option<&str>, protocol: &str) -> ResultOf<HeaderMap> {
    let mut out = HeaderMap::new();
    if let Some(headers) = p["headers"].as_object() {
        if headers.len() > 32 {
            return Err(RESTRICTED);
        }
        for (name, raw) in headers {
            let k = HeaderName::from_bytes(name.as_bytes()).map_err(|_| RESTRICTED)?;
            if matches!(
                k.as_str(),
                "host"
                    | "connection"
                    | "content-length"
                    | "transfer-encoding"
                    | "proxy-authorization"
                    | "upgrade"
            ) {
                return Err(RESTRICTED);
            }
            let mut value = HeaderValue::from_str(text(raw, 4096)?).map_err(|_| RESTRICTED)?;
            value.set_sensitive(true);
            out.insert(k, value);
        }
    }
    if protocol == "anthropic" {
        out.entry("anthropic-version")
            .or_insert(HeaderValue::from_static("2023-06-01"));
    }
    if let Some(key) = key.filter(|_| p["authKind"] != "none") {
        let (name, raw) = if protocol == "gemini" {
            ("x-goog-api-key", key.to_string())
        } else if p["authKind"] == "x-api-key" {
            ("x-api-key", key.to_string())
        } else if p["authKind"] == "bearer" {
            ("authorization", format!("Bearer {key}"))
        } else {
            return Ok(out);
        };
        let mut value = HeaderValue::from_str(&raw).map_err(|_| RESTRICTED)?;
        value.set_sensitive(true);
        out.entry(name).or_insert(value);
    }
    Ok(out)
}

fn get(client: &Client, url: Url, headers: HeaderMap) -> ResultOf<Value> {
    let response = client.get(url).headers(headers).send().map_err(|e| {
        if e.is_timeout() {
            "timeout"
        } else {
            "not_running"
        }
    })?;
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            401 => "auth_invalid",
            403 => "auth_forbidden",
            402 => "insufficient_balance",
            429 => "rate_limited",
            404 | 405 => "invalid_address",
            _ => "error",
        });
    }
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    response
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "error")?;
    if bytes.len() as u64 > LIMIT {
        return Err("error");
    }
    serde_json::from_slice(&bytes).map_err(|_| "error")
}

struct Report {
    models: Vec<Value>,
    status: Value,
    complete: bool,
}

fn listed(body: &Value, key: Option<&str>, p: &Value) -> ResultOf<Vec<Value>> {
    let items = body["data"]
        .as_array()
        .or_else(|| body["models"].as_array())
        .or_else(|| body.as_array())
        .ok_or("error")?;
    let mut out = Vec::new();
    for item in items {
        let v = item.get("id").or_else(|| item.get("name")).unwrap_or(item);
        let raw = model_id(v).map_err(|_| "error")?;
        let id = raw.strip_prefix("models/").unwrap_or(raw);
        if id.is_empty()
            || key.is_some_and(|k| id.contains(k))
            || p["headers"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(_, v)| v.as_str())
                .any(|s| !s.is_empty() && id.contains(s))
            || crate::desktop::market::text::scrub_credentials(id) != id
        {
            return Err("error");
        }
        let window = item["context_window"]
            .as_u64()
            .or_else(|| item["inputTokenLimit"].as_u64())
            .filter(|n| (1..=100_000_000).contains(n));
        out.push(
            json!({"id":id,"source":"synced","enabled":true,"price":null,"contextWindow":window}),
        );
        if out.len() > MAX_MODELS {
            break;
        }
    }
    Ok(out)
}

fn versioned(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    let suffix = path
        .strip_suffix("/openai")
        .unwrap_or(path)
        .rsplit('/')
        .next()
        .unwrap_or_default();
    suffix.starts_with('v') && suffix.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
}

fn models_url(url: &Url, protocol: &str) -> Url {
    let mut target = url.clone();
    let path = url.path().trim_end_matches('/');
    let version = if versioned(path) {
        ""
    } else if protocol == "gemini" {
        "/v1beta"
    } else {
        "/v1"
    };
    target.set_path(&format!("{path}{version}/models"));
    if protocol == "gemini" {
        target.query_pairs_mut().append_pair("pageSize", "1000");
    }
    target
}

// A shared model catalog does not prove support for chat, responses or
// messages. Probe the individual route with no input, matching probe.ts.
fn inference(
    client: &Client,
    p: &Value,
    key: Option<&str>,
    protocol: &str,
    model: Option<&str>,
) -> ResultOf<()> {
    let mut url = endpoint(&p["endpoints"][protocol])?;
    let path = url.path().trim_end_matches('/');
    let mut body = json!({});
    if let Some(id) = model
        && protocol != "gemini"
    {
        body["model"] = json!(id);
    }
    let path = match protocol {
        "anthropic" => format!(
            "{path}{}/messages",
            if versioned(path) { "" } else { "/v1" }
        ),
        "chat" => format!("{path}/chat/completions"),
        "responses" => format!("{path}/responses"),
        "gemini" => {
            let model = model.unwrap_or("test");
            if model.contains(['/', '\\', '?', '#', '%']) || matches!(model, "." | "..") {
                return Err("invalid_address");
            }
            format!(
                "{path}{}/models/{model}:generateContent",
                if versioned(path) { "" } else { "/v1beta" }
            )
        }
        _ => return Err("invalid_address"),
    };
    url.set_path(&path);
    let response = client
        .post(url)
        .headers(headers(p, key, protocol)?)
        .json(&body)
        .send()
        .map_err(|err| {
            if err.is_timeout() {
                "timeout"
            } else {
                "not_running"
            }
        })?;
    let status = response.status().as_u16();
    match status {
        401 => return Err("auth_invalid"),
        403 => return Err("auth_forbidden"),
        402 => return Err("insufficient_balance"),
        429 => return Err("rate_limited"),
        404 | 405 | 501 => return Err("invalid_address"),
        _ => {}
    }
    let mut data = Vec::new();
    response
        .take(4096)
        .read_to_end(&mut data)
        .map_err(|_| "error")?;
    let description = String::from_utf8_lossy(&data).to_ascii_lowercase();
    if description.trim_start().starts_with('<') {
        return Err("invalid_address");
    }
    if (200..300).contains(&status) {
        return Ok(());
    }
    if [
        "invalid api key",
        "invalid_api_key",
        "unauthorized",
        "authentication failed",
    ]
    .iter()
    .any(|s| description.contains(*s))
    {
        return Err("auth_invalid");
    }
    if ["insufficient balance", "insufficient_quota"]
        .iter()
        .any(|s| description.contains(*s))
    {
        return Err("insufficient_balance");
    }
    if [
        "unsupported endpoint",
        "unsupported protocol",
        "unknown endpoint",
        "model_not_found",
    ]
    .iter()
    .any(|s| description.contains(*s))
    {
        return Err("invalid_address");
    }
    if matches!(status, 400 | 422)
        || (status == 500
            && (description.contains("validation") || description.contains("required")))
    {
        return Ok(());
    }
    Err("error")
}

fn probe(
    client: &Client,
    p: &Value,
    key: Option<&str>,
    cancelled: &AtomicBool,
    verify_routes: bool,
) -> ResultOf<Report> {
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let mut statuses = json!({});
    let mut fastest = None;
    let mut error = None;
    let mut complete = true;
    let mut cache = HashMap::new();
    let mut targets = Vec::new();
    for protocol in PROTOCOLS {
        if !p["endpoints"][protocol].is_string() {
            continue;
        }
        let base = endpoint(&p["endpoints"][protocol])?;
        targets.push((
            protocol,
            models_url(&base, protocol),
            versioned(base.path()),
        ));
    }
    for (protocol, url, is_versioned) in &targets {
        let protocol = *protocol;
        if cancelled.load(Ordering::Acquire) {
            return Err(RESTRICTED);
        }
        let request_headers = headers(p, key, protocol)?;
        let cache_key = (
            url.clone(),
            if matches!(protocol, "chat" | "responses") {
                "openai"
            } else {
                protocol
            },
        );
        let (response, latency) = cache.entry(cache_key).or_insert_with(|| {
            let start = Instant::now();
            let result = get(client, url.clone(), request_headers).and_then(|body| {
                if body["has_more"] == true
                    || body["nextPageToken"]
                        .as_str()
                        .is_some_and(|v| !v.is_empty())
                {
                    complete = false;
                }
                listed(&body, key, p)
            });
            (result, start.elapsed().as_millis() as u64)
        });
        let mut latency = *latency;
        let mut result = match response {
            Ok(rows) => {
                if rows.len() > MAX_MODELS {
                    complete = false;
                }
                for m in rows {
                    let id = model_id(&m["id"])?;
                    if !seen.insert(id.to_owned()) {
                        continue;
                    }
                    if models.len() >= MAX_MODELS {
                        complete = false;
                        break;
                    }
                    models.push(m.clone());
                }
                Ok(())
            }
            Err(e) => {
                complete = false;
                Err(*e)
            }
        };
        let shared = targets
            .iter()
            .filter(|(_, target, _)| target == url)
            .count()
            > 1;
        if verify_routes
            && (matches!(
                result,
                Err("invalid_address" | "auth_forbidden" | "auth_invalid")
            ) || (result.is_ok()
                && (shared || (!*is_versioned && matches!(protocol, "chat" | "responses")))))
        {
            if cancelled.load(Ordering::Acquire) {
                return Err(RESTRICTED);
            }
            let start = Instant::now();
            let model = bindings::preferred(p).or_else(|| models.first()?.get("id")?.as_str());
            result = inference(client, p, key, protocol, model);
            latency = start.elapsed().as_millis() as u64;
        }
        let (status, reason) = match result {
            Ok(()) => {
                fastest = Some(fastest.map_or(latency, |v: u64| v.min(latency)));
                ("ok", None)
            }
            Err(e) => {
                error.get_or_insert(e);
                (
                    if e == "invalid_address" {
                        "unsupported"
                    } else {
                        "error"
                    },
                    Some(e),
                )
            }
        };
        statuses[protocol] =
            json!({"protocol":protocol,"status":status,"latencyMs":latency,"errorKind":reason});
    }
    let state = if fastest.is_some() {
        error = None;
        "connected"
    } else {
        match error {
            Some("auth_invalid" | "auth_forbidden") => "auth_error",
            Some("timeout" | "not_running") => "unreachable",
            _ => "error",
        }
    };
    Ok(Report {
        models,
        complete,
        status: json!({"state":state,"checkedAt":now_ms(),"latencyMs":fastest,"errorKind":error,"protocols":statuses}),
    })
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

fn balance(client: &Client, p: &Value, key: Option<&str>) -> ResultOf<Value> {
    let spec = &p["balanceSpec"];
    let reader = spec["reader"].as_str().ok_or(RESTRICTED)?;
    let mut base = PROTOCOLS
        .iter()
        .find_map(|k| endpoint(&p["endpoints"][*k]).ok())
        .ok_or(RESTRICTED)?;
    let url = match reader {
        "deepseek" => Url::parse("https://api.deepseek.com/user/balance").map_err(|_| FAILED)?,
        "openrouter" => Url::parse("https://openrouter.ai/api/v1/credits").map_err(|_| FAILED)?,
        "siliconflow" => {
            Url::parse("https://api.siliconflow.cn/v1/user/info").map_err(|_| FAILED)?
        }
        "moonshot" => {
            Url::parse("https://api.moonshot.cn/v1/users/me/balance").map_err(|_| FAILED)?
        }
        "sub2api" | "auto" => base.join("/v1/usage").map_err(|_| FAILED)?,
        "new-api" => base
            .join("/v1/dashboard/billing/subscription")
            .map_err(|_| FAILED)?,
        "json" => endpoint(&spec["url"])?,
        _ => return Err(RESTRICTED),
    };
    if !PROTOCOLS
        .iter()
        .any(|k| endpoint(&p["endpoints"][*k]).is_ok_and(|v| v.origin() == url.origin()))
    {
        return Err(RESTRICTED);
    }
    let h = headers(p, key, "balance")?;
    let body = get(client, url, h.clone())?;
    let mut currency = spec["currency"]
        .as_str()
        .or_else(|| p["currency"].as_str())
        .unwrap_or("USD");
    let mut scope = "account";
    let mut unlimited = false;
    let total = match reader {
        "deepseek" => {
            let items = body["balance_infos"].as_array().ok_or(FAILED)?;
            let item = items
                .iter()
                .find(|r| r["currency"] == "CNY")
                .or_else(|| items.first())
                .ok_or(FAILED)?;
            currency = item["currency"].as_str().unwrap_or("CNY");
            number(&item["total_balance"])
        }
        "openrouter" => Some(
            (number(&body["data"]["total_credits"]).ok_or(FAILED)?
                - number(&body["data"]["total_usage"]).ok_or(FAILED)?)
            .max(0.0),
        ),
        "siliconflow" => {
            number(&body["data"]["totalBalance"]).or_else(|| number(&body["data"]["balance"]))
        }
        "moonshot" => number(&body["data"]["available_balance"]),
        "sub2api" | "auto" => {
            scope = "key";
            unlimited = body["unlimited"] == true
                || body["unlimited_quota"] == true
                || body["data"]["unlimited"] == true;
            [
                "/remaining",
                "/quota/remaining",
                "/balance",
                "/subscription/remaining",
                "/data/remaining",
                "/data/balance",
            ]
            .iter()
            .find_map(|s| number(body.pointer(s)?))
        }
        "new-api" => {
            scope = "key";
            let cap = number(&body["hard_limit_usd"])
                .or_else(|| number(&body["system_hard_limit_usd"]))
                .ok_or(FAILED)?;
            unlimited = cap >= 100_000_000.;
            if unlimited {
                None
            } else {
                base.set_path("/v1/dashboard/billing/usage");
                let usage = get(client, base, h)?;
                Some((cap - number(&usage["total_usage"]).ok_or(FAILED)? / 100.0).max(0.0))
            }
        }
        "json" => {
            let mut value = &body;
            for segment in text(&spec["path"], 128)?.split('.') {
                value = value.get(segment).ok_or(FAILED)?;
            }
            number(value)
        }
        _ => return Err(RESTRICTED),
    };
    if total.is_none() && !unlimited
        || currency.len() != 3
        || !currency.bytes().all(|b| b.is_ascii_uppercase())
    {
        return Err(FAILED);
    }
    let scale = number(&spec["scale"]).unwrap_or(1.0);
    if scale <= 0.0 {
        return Err(INVALID);
    }
    Ok(
        json!({"currency":currency,"total":total.map(|n|n/scale),"scope":scope,"unlimited":unlimited,"fetchedAt":now_ms(),"error":null}),
    )
}
