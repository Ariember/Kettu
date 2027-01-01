//! The mobile preference document shares selected desktop fields. An ambiguous
//! change requires an explicit decision bound to both versions.
use super::*;

pub(super) const INDEX: &str = "client-prefs\0prefs:default";
pub(super) const DOMAIN: &str = "client-prefs";
pub(super) const WIRE: &str = "_e1_prefs_3adefault";
const ID: &str = "prefs:default";
const FIELDS: &[&str] = &[
    "general.language",
    "general.defaultAgent",
    "general.sendKey",
    "appearance.theme",
    "appearance.colorTheme",
    "appearance.themeMix",
    "appearance.effortStyle",
    "appearance.effortGlow",
    "appearance.textSize",
    "appearance.codeSize",
    "appearance.conversationWidth",
    "appearance.zoom",
    "appearance.reduceMotion",
    "appearance.sidebarActivityTime",
    "usage.tokenUnit",
    "usage.indicators",
];

pub(super) fn selected(prefs: &SyncPreferences, key: &str) -> bool {
    prefs.client_prefs
        && FIELDS.contains(&key)
        && key != "appearance.sidebarActivityTime"
        && (!key.starts_with("usage.") || prefs.usage)
        && (!matches!(key, "appearance.themeMix" | "appearance.colorTheme")
            || prefs.collections.contains_key("themes"))
}

#[derive(Default)]
pub(super) struct ResultItem {
    pub review: Option<(String, Value)>,
    pub pulled: usize,
    pub pushed: usize,
    pub patch: Value,
}

pub(super) fn checksum(value: &Value) -> ResultOf<String> {
    // The keys are ASCII preference names with no case-only distinctions.
    fn canonical(v: &Value) -> Value {
        if let Some(fields) = v.as_object() {
            let mut keys: Vec<_> = fields.keys().collect();
            keys.sort_by_key(|s| s.to_ascii_lowercase());
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), canonical(&v[k])))
                    .collect(),
            )
        } else {
            v.clone()
        }
    }
    Ok(sha256_hex(
        &serde_json::to_vec(&canonical(value)).map_err(|_| "sync")?,
    ))
}

fn fields(value: &Value) -> ResultOf<&Map<String, Value>> {
    if value["kind"] != "client_prefs" || value.as_object().is_none_or(|v| v.len() != 2) {
        return Err("sync");
    }
    let fields = value["fields"].as_object().ok_or("sync")?;
    let mut patch = json!({});
    for (key, value) in fields {
        if !FIELDS.contains(&key.as_str()) {
            return Err("sync");
        }
        let (s, k) = key.split_once('.').ok_or("sync")?;
        patch[s][k] = value.clone();
    }
    crate::desktop::settings::check_sync_patch(&patch).map_err(|_| "sync")?;
    Ok(fields)
}

pub(super) fn exchange(
    binding: &Binding,
    backend: &mut dyn Backend,
    remote: Option<Version>,
    local: &Value,
    state: &mut Value,
    clock: &mut merge::Clock<'_>,
    alive: impl Fn() -> bool,
) -> ResultOf<ResultItem> {
    let prefs = &binding.prefs;
    let generation = state["vaultGeneration"].as_u64().ok_or("generation")?;
    let key = DomainKey::new(&binding.key, DOMAIN)?;
    let prior = &binding.state["items"][INDEX];
    let base = &prior["record"]["value"];
    if !prior.is_null() {
        if prior["pendingUpload"] == true {
            return Err("conflict");
        }
        if prior["record"]["deleted"] != false
            || prior["record"]["domain"] != DOMAIN
            || prior["record"]["itemId"] != ID
            || prior["record"]["checksum"] != checksum(base)?
            || !prior["etag"].as_str().is_some_and(valid_etag)
        {
            return Err("storage");
        }
    }
    let mut result = ResultItem::default();
    let mut entry = prior.clone();
    if let Some(version) = remote
        && (entry["etag"] != version.etag || entry["revision"] != version.revision)
    {
        if version.revision <= entry["revision"].as_u64().unwrap_or(0) {
            return Err("conflict");
        }
        let mut bytes = backend.get(DOMAIN, WIRE, generation, &version)?;
        let payload = key.open(&binding.id, WIRE, &mut bytes)?;
        if payload["kind"] != "collection_item"
            || payload["itemId"] != ID
            || json_safe_u64(&payload["updatedAt"]).is_none()
            || payload["deviceId"].as_str().is_none_or(str::is_empty)
        {
            return Err("sync");
        }
        clock.value = clock
            .value
            .max(json_safe_u64(&payload["lamport"]).ok_or("sync")?);
        entry = record(&payload, version)?;
        result.pulled = 1;
    }
    let empty = Map::new();
    let remote = if entry.is_null() {
        &empty
    } else {
        fields(&entry["record"]["value"])?
    };
    let mut merged = remote.clone();
    let mut changed = json!({});
    let mut conflicts = Vec::new();
    let mut approved = Vec::new();
    for &field in FIELDS {
        if !selected(prefs, field) {
            continue;
        }
        let Some(value) = local.get(field) else {
            continue;
        };
        let before = base["fields"].get(field);
        let cloud = remote.get(field);
        if cloud == Some(value) || cloud.is_some_and(|v| !settings::supported_theme(field, v)) {
            continue;
        }
        if cloud == before {
            merged.insert(field.to_owned(), value.clone());
        } else if before == Some(value) && cloud.is_some() {
            changed[field] = remote[field].clone();
        } else {
            conflicts.push(field);
            approved.push((field, value));
        }
    }
    if !conflicts.is_empty() || binding.decision.is_some() {
        // The review action carries only clientOnly and usage. Extra desktop
        // selections from the first sync must not be required to resolve it.
        let reviewed: Map<_, _> = local
            .as_object()
            .ok_or("sync")?
            .iter()
            .filter(|(key, _)| selected(prefs, key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let fingerprint = checksum(&json!([
            binding.id,
            prefs.settings,
            prefs.usage,
            reviewed,
            entry,
            conflicts
        ]))?;
        match &binding.decision {
            Some((expected, use_local)) if *expected == fingerprint && !conflicts.is_empty() => {
                for (field, value) in approved {
                    if *use_local {
                        merged.insert(field.to_owned(), value.clone());
                    } else if let Some(value) = remote.get(field) {
                        changed[field] = value.clone();
                    }
                }
            }
            Some(_) => return Err("conflict"),
            None => {
                let mut summary = json!({"fields":conflicts,"usage":prefs.usage});
                if !prefs.settings {
                    summary["clientOnly"] = json!(true);
                }
                result.review = Some((fingerprint, summary));
                return Ok(result);
            }
        }
    }
    result.patch = settings::patch(local, &changed)?;
    if merged != *remote {
        let payload = json!({"kind":"collection_item","itemId":ID,
            "value":{"kind":"client_prefs","fields":merged},"lamport":clock.tick()?,
            "updatedAt":clock.now,"deviceId":binding.device,"baseChecksum":entry["record"]["checksum"]});
        fields(&payload["value"])?;
        let bytes = key.seal(&binding.id, WIRE, &payload)?;
        if !alive() {
            return Err("account");
        }
        let version = backend.put(
            DOMAIN,
            WIRE,
            generation,
            &binding.device,
            entry["etag"].as_str(),
            bytes,
        )?;
        if version.revision <= entry["revision"].as_u64().unwrap_or(0) {
            return Err("conflict");
        }
        entry = record(&payload, version)?;
        result.pushed = 1;
    }
    if !entry.is_null() {
        state["items"][INDEX] = entry;
    }
    Ok(result)
}

fn record(payload: &Value, version: Version) -> ResultOf<Value> {
    collection_record(payload, version, DOMAIN, ID, WIRE)
}

pub(super) fn collection_record(
    payload: &Value,
    version: Version,
    domain: &str,
    id: &str,
    wire: &str,
) -> ResultOf<Value> {
    let hash = checksum(&payload["value"])?;
    Ok(
        json!({"etag":version.etag,"revision":version.revision,"remoteItemId":wire,
        "record":{"domain":domain,"itemId":id,"value":payload["value"],"checksum":hash,"baseChecksum":hash,
            "lamport":payload["lamport"],"updatedAt":payload["updatedAt"],"deviceId":payload["deviceId"],
            "deleted":false,"deletedAt":null,"tombstoneExpiresAt":null}}),
    )
}
