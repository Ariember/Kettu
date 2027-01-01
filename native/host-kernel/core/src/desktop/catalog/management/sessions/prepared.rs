//! Typed, allowlist-bounded roundtrip for local prepared session identity and
//! options (pure in-memory).
//! Unknown fields or auth/secret-like payloads return `Err("operation_restricted")`.

use super::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const MAX_OPTIONS: usize = 32;
const PREPARED_KEYS: &str = "preparedHandle commandsHandle sessionId agentId projectPath parentId parentHandle openedAt provider explicitOfficial options optionOverrides";
const OPT_KEYS: &str = "id name category value choiceCount";
const AUTH_WORDS: &str = "accesskey accesstoken account apikey auth authorization authtoken bearer cert certificate clientsecret cookie cookies cred credential credentials csrftoken email env grant header headers idtoken jwt key login oauth passwd password pem private privatekey pwd refreshtoken secret secretkey sessionid sessiontoken signin token vault";

#[derive(Clone, Copy)]
pub struct Restrictions<'a> {
    pub projects: &'a [(String, String)],
    pub sessions: &'a [(String, String)],
    pub management: Option<&'a Management>,
    pub settings: Option<&'a Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptionValue {
    Bool(bool),
    String(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedProvider {
    pub provider_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub value: OptionValue,
    #[serde(default)]
    pub choice_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedResume {
    pub prepared_handle: String,
    pub commands_handle: String,
    pub session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_handle: Option<String>,
    pub opened_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<PreparedProvider>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit_official: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PreparedOption>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub option_overrides: BTreeMap<String, OptionValue>,
}

impl PreparedResume {
    /// Validates authority, allowlist, and no-secret invariants, normalizing
    /// `project_path` to the authorized project entry.
    pub fn validate(&self, r: &Restrictions<'_>) -> Result<Self, &'static str> {
        validate_agent(&self.agent_id, r.settings)?;
        let ph = self.prepared_handle.as_str();
        let ch = self.commands_handle.as_str();
        let sid = self.session_id.as_str();
        let m = r.management;
        let bad_id = !is_uuid_v4(ph) || !is_uuid_v4(ch) || ph.eq_ignore_ascii_case(ch);
        if bad_id || parse_entry_id(sid).is_none() || self.opened_at > MAX_SAFE_INT {
            return Err(INVALID);
        }
        let arch_s = |id: &str| m.is_some_and(|x| x.archived_sessions.contains_key(id));
        let used = |h: &str| {
            let eq = str::eq_ignore_ascii_case;
            r.projects.iter().chain(r.sessions).any(|(_, x)| eq(x, h))
                || m.is_some_and(|x| {
                    x.archived_projects.values().any(|(_, y)| eq(y, h))
                        || x.archived_sessions.values().any(|(_, y)| eq(y, h))
                })
        };
        if used(ph) || used(ch) || r.sessions.iter().any(|(id, _)| id == sid) || arch_s(sid) {
            return Err("conflict");
        }
        let pk = |p: &str| path_key(p, HOST_IS_WINDOWS);
        let project = match &self.project_path {
            None => None,
            Some(p) if !ok_text(p, 1024) => return Err(INVALID),
            Some(p) => {
                let k = pk(p);
                let found = r.projects.iter().find(|(x, _)| pk(x) == k);
                let (auth, _) = found.ok_or("project_unavailable")?;
                if m.is_some_and(|x| x.archived_projects.keys().any(|a| pk(a) == k)) {
                    return Err("project_unavailable");
                }
                Some(auth.clone())
            }
        };
        match (&self.parent_id, &self.parent_handle) {
            (None, None) => {}
            (Some(pid), Some(par)) => {
                if parse_entry_id(pid).is_none() || pid == sid || !ok_text(par, 64) {
                    return Err(INVALID);
                }
                if par.eq_ignore_ascii_case(ph) || par.eq_ignore_ascii_case(ch) {
                    return Err("conflict");
                }
                if arch_s(pid) || !r.sessions.iter().any(|(id, h)| id == pid && h == par) {
                    return Err(RESTRICTED);
                }
            }
            _ => return Err(INVALID),
        }
        if self.explicit_official && self.provider.is_some() {
            return Err(INVALID);
        }
        if let Some(p) = &self.provider {
            let v = serde_json::to_value(p).map_err(|_| INVALID)?;
            if p.provider_id != p.provider_id.trim() || p.model != p.model.trim() {
                return Err(INVALID);
            }
            super::local::parse_provider_param(&v)?;
            if looks_like_auth_key(&p.provider_id) || looks_like_secret_value(&p.model) {
                return Err(RESTRICTED);
            }
        }
        if self.options.len() > MAX_OPTIONS || self.option_overrides.len() > MAX_OPTIONS {
            return Err(RESTRICTED);
        }
        let mut seen = HashSet::with_capacity(self.options.len());
        let cats = "mode model model_config thought_level other";
        for o in &self.options {
            check_opt_kv(&o.id, &o.value)?;
            if !seen.insert(o.id.as_str()) || o.choice_count > 4_096 {
                return Err(INVALID);
            }
            let bad_name = o.name.trim().is_empty()
                || !ok_text(&o.name, 120)
                || looks_like_auth_key(&o.name)
                || looks_like_secret_value(&o.name);
            if o.category.as_deref().is_some_and(|s| !in_list(cats, s)) || bad_name {
                return Err(RESTRICTED);
            }
        }
        for (k, v) in &self.option_overrides {
            check_opt_kv(k, v)?;
        }
        let mut out = self.clone();
        out.project_path = project;
        Ok(out)
    }

    /// Projects into the exact `local_state` JSON shape used by `sessions/local.rs`.
    pub fn to_local_state(&self) -> Value {
        let mut held = serde_json::to_value(self).unwrap_or_else(|_| json!({}));
        if let Some(m) = held.as_object_mut() {
            for k in ["projectPath", "parentId", "parentHandle", "provider"] {
                m.entry(k).or_insert(Value::Null);
            }
            m.entry("explicitOfficial").or_insert(Value::Bool(false));
            m.entry("options").or_insert_with(|| json!([]));
            m.entry("optionOverrides").or_insert_with(|| json!({}));
        }
        json!({ "prepared": held })
    }
}

/// Preflights `local_state` before parking to Node without mutating state or disk.
pub fn export_resume(
    local_state: &Value,
    r: &Restrictions<'_>,
) -> Result<Option<PreparedResume>, &'static str> {
    if local_state.is_null() || local_state.as_object().is_some_and(Map::is_empty) {
        return Ok(None);
    }
    let root = allow_keys(local_state, "prepared")?;
    let Some(raw) = root.get("prepared").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let held = allow_keys(raw, PREPARED_KEYS)?;
    if let Some(p) = held.get("provider").filter(|v| !v.is_null()) {
        allow_keys(p, "providerId model protocol")?;
    }
    if let Some(opts) = held.get("options") {
        let arr = opts.as_array().ok_or(RESTRICTED)?;
        if arr.len() > MAX_OPTIONS {
            return Err(RESTRICTED);
        }
        for item in arr {
            allow_keys(item, OPT_KEYS)?;
        }
    }
    let ov_bad = |v: &Value| v.as_object().is_none_or(|m| m.len() > MAX_OPTIONS);
    if held.get("optionOverrides").is_some_and(ov_bad) {
        return Err(RESTRICTED);
    }
    let parsed: PreparedResume = serde_json::from_value(raw.clone()).map_err(|_| INVALID)?;
    parsed.validate(r).map(Some)
}

/// Validates a `PreparedResume` returned from Node and restores `local_state`.
pub fn restore_local_state(
    resume: PreparedResume,
    r: &Restrictions<'_>,
) -> Result<Value, &'static str> {
    Ok(resume.validate(r)?.to_local_state())
}

fn ok_text(s: &str, max: usize) -> bool {
    !s.is_empty() && utf16_len(s) <= max && !has_control_char(s)
}

fn in_list(list: &str, item: &str) -> bool {
    list.split(' ').any(|x| x == item)
}

fn allow_keys<'a>(v: &'a Value, allowed: &str) -> Result<&'a Map<String, Value>, &'static str> {
    let m = v.as_object().ok_or(RESTRICTED)?;
    m.keys()
        .all(|k| in_list(allowed, k))
        .then_some(m)
        .ok_or(RESTRICTED)
}

fn is_uuid_v4(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let pat = r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$";
    RE.get_or_init(|| Regex::new(pat).expect("valid uuid regex"))
        .is_match(s)
}

fn validate_agent(id: &str, settings: Option<&Value>) -> Result<(), &'static str> {
    if is_agent_id(id) && harness_of(id) == "fake-agent" {
        return Err(RESTRICTED);
    }
    if !valid_live_agent_id(id) {
        return Err(INVALID);
    }
    if crate::desktop::agents::catalog::is_retired_harness(id) {
        return Err("agent_unavailable");
    }
    let Some(raw) = settings else { return Ok(()) };
    let obj = raw.as_object().ok_or(FAILED)?;
    if let Some(v) = obj.get("version")
        && json_safe_nonneg_u64(v).is_none_or(|n| n > SETTINGS_VERSION)
    {
        return Err(FAILED);
    }
    let h = harness_of(id);
    if let Some(list) = obj.get("disabledAgents").filter(|v| !v.is_null()) {
        for item in list.as_array().ok_or(FAILED)? {
            let s = item.as_str().ok_or(FAILED)?;
            if s == id || s == h {
                return Err("agent_unavailable");
            }
        }
    }
    for sec in ["agents", "agentOverrides"] {
        if let Some(mv) = obj.get(sec).filter(|v| !v.is_null()) {
            let map = mv.as_object().ok_or(FAILED)?;
            for k in [id, h] {
                if let Some(e) = map.get(k).filter(|v| !v.is_null()) {
                    let eo = e.as_object().ok_or(FAILED)?;
                    let fl = |f, b| eo.get(f) == Some(&Value::Bool(b));
                    if fl("enabled", false)
                        || fl("disabled", true)
                        || fl("hidden", true)
                        || fl("uninstalled", true)
                    {
                        return Err("agent_unavailable");
                    }
                }
            }
        }
    }
    Ok(())
}

fn check_opt_kv(id: &str, value: &OptionValue) -> Result<(), &'static str> {
    let b = id.as_bytes();
    let ch = |c: &u8| c.is_ascii_alphanumeric() || matches!(*c, b'_' | b'-' | b'.' | b':');
    let id_ok = (1..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(ch)
        && !looks_like_auth_key(id);
    let val_ok = match value {
        OptionValue::Bool(_) => true,
        OptionValue::String(s) => {
            utf16_len(s) <= 256 && !has_control_char(s) && !looks_like_secret_value(s)
        }
    };
    (id_ok && val_ok).then_some(()).ok_or(RESTRICTED)
}

fn looks_like_auth_key(input: &str) -> bool {
    let (b, mut words, mut cur) = (input.as_bytes(), Vec::new(), String::new());
    for (i, &c) in b.iter().enumerate() {
        let p = i.checked_sub(1).map_or(0, |j| b[j]);
        let next = b.get(i + 1).is_some_and(u8::is_ascii_lowercase);
        let split = c.is_ascii_uppercase()
            && (p.is_ascii_lowercase() || p.is_ascii_digit() || (p.is_ascii_uppercase() && next));
        if (!c.is_ascii_alphanumeric() || split) && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        if c.is_ascii_alphanumeric() {
            cur.push((c as char).to_ascii_lowercase());
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let qual = "budget context input max output thinking";
    words.iter().any(|w| in_list(AUTH_WORDS, w))
        || (words.iter().any(|w| w == "tokens") && !words.iter().any(|w| in_list(qual, w)))
}

fn looks_like_secret_value(val: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i:-----begin |(?:bearer|basic)\s+\S|authorization\s*:|[a-z][a-z0-9+.-]{0,31}://[^/\s?#]*@)",
            r"|(?:^|[\s=;,\x22'])(?:sk-|sk_(?:live|test)_|pk_(?:live|test)_|gh[pousr]_|github_pat_|glpat-|xox[baprs]-|npm_)",
            r"|(?:^|[\s=;,\x22'])(?:AIza|hf_)\S{12,}",
            r"|(?:^|[\s=;,\x22'])(?:AKIA|ASIA)[A-Z0-9]{16}(?:$|[\s=;,\x22'])",
            r"|(?:^|[\s=;,\x22'])eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+(?:$|[\s=;,\x22'])",
        ))
        .expect("valid secret regex")
    })
    .is_match(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREP_H: &str = "11111111-1111-4111-8111-111111111111";
    const CMD_H: &str = "22222222-2222-4222-8222-222222222222";
    const SESS_ID: &str = "33333333-3333-4333-8333-333333333333";
    const PROJ_H: &str = "44444444-4444-4444-8444-444444444444";
    const PARENT_H: &str = "55555555-5555-4555-8555-555555555555";
    const ARCH_H: &str = "66666666-6666-4666-8666-666666666666";

    fn sample_project() -> String {
        if HOST_IS_WINDOWS {
            r"C:\Work\Project".to_owned()
        } else {
            "/work/project".to_owned()
        }
    }

    fn base_held(project: Option<&str>) -> Value {
        json!({
            "prepared": {
                "preparedHandle": PREP_H,
                "commandsHandle": CMD_H,
                "sessionId": SESS_ID,
                "agentId": "antigravity",
                "projectPath": project,
                "parentId": Value::Null,
                "parentHandle": Value::Null,
                "openedAt": 1_700_000_000_000u64,
                "provider": Value::Null,
                "explicitOfficial": false,
                "options": [
                    {
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "value": "pro",
                        "choiceCount": 2
                    },
                    {
                        "id": "fast",
                        "name": "Fast Mode",
                        "value": true,
                        "choiceCount": 0
                    },
                    {
                        "id": "max_tokens",
                        "name": "Max Output Tokens",
                        "category": "model_config",
                        "value": "8192",
                        "choiceCount": 0
                    }
                ],
                "optionOverrides": {
                    "fast": true,
                    "thought_level": "high"
                }
            }
        })
    }

    #[test]
    fn roundtrip_local_prepared_across_serde_and_restore_matches_local_shape() {
        let project = sample_project();
        let projects = vec![(project.clone(), PROJ_H.to_owned())];
        let sessions = vec![("parent-1".to_owned(), PARENT_H.to_owned())];
        let restrictions = Restrictions {
            projects: &projects,
            sessions: &sessions,
            management: None,
            settings: None,
        };

        let mut local_state = base_held(Some(&project));
        local_state["prepared"]["parentId"] = json!("parent-1");
        local_state["prepared"]["parentHandle"] = json!(PARENT_H);
        local_state["prepared"]["provider"] = json!({
            "providerId": "acme",
            "model": "gpt-5.4",
            "protocol": "responses"
        });

        let exported = export_resume(&local_state, &restrictions)
            .expect("preflight export")
            .expect("some prepared");
        let wire = serde_json::to_string(&exported).expect("serialize Resume.prepared");
        let decoded: PreparedResume =
            serde_json::from_str(&wire).expect("deserialize Resume.prepared");
        assert_eq!(decoded, exported);

        let restored = restore_local_state(decoded, &restrictions).expect("restore local_state");
        assert_eq!(restored["prepared"]["preparedHandle"], PREP_H);
        assert_eq!(restored["prepared"]["commandsHandle"], CMD_H);
        assert_eq!(restored["prepared"]["sessionId"], SESS_ID);
        assert_eq!(restored["prepared"]["agentId"], "antigravity");
        assert_eq!(restored["prepared"]["projectPath"], project);
        assert_eq!(restored["prepared"]["parentId"], "parent-1");
        assert_eq!(restored["prepared"]["parentHandle"], PARENT_H);
        assert_eq!(restored["prepared"]["provider"]["providerId"], "acme");
        assert_eq!(restored["prepared"]["provider"]["protocol"], "responses");
        assert_eq!(restored["prepared"]["explicitOfficial"], false);
        assert_eq!(restored["prepared"]["options"].as_array().unwrap().len(), 3);
        assert_eq!(restored["prepared"]["optionOverrides"]["fast"], true);
        assert_eq!(
            restored["prepared"]["optionOverrides"]["thought_level"],
            "high"
        );

        let mut restored_mut = restored;
        let claimed = Management::claim_prepared(
            &mut restored_mut,
            &json!({
                "agentId": "antigravity",
                "projectPath": project,
                "parentId": "parent-1",
                "preparedHandle": PREP_H
            }),
        )
        .expect("claim prepared")
        .expect("matched");
        assert_eq!(claimed["sessionId"], SESS_ID);
        assert!(restored_mut.get("prepared").is_none());
    }

    #[test]
    fn empty_or_null_local_state_exports_none_and_canonicalizes_project_case() {
        let project = sample_project();
        let projects = vec![(project.clone(), PROJ_H.to_owned())];
        let restrictions = Restrictions {
            projects: &projects,
            sessions: &[],
            management: None,
            settings: None,
        };

        assert_eq!(export_resume(&Value::Null, &restrictions), Ok(None));
        assert_eq!(export_resume(&json!({}), &restrictions), Ok(None));
        assert_eq!(
            export_resume(&json!({"prepared": null}), &restrictions),
            Ok(None)
        );

        let mut scratch = base_held(None);
        scratch["prepared"]["explicitOfficial"] = json!(true);
        scratch["prepared"]["options"] = json!([]);
        scratch["prepared"]["optionOverrides"] = json!({});
        let exported = export_resume(&scratch, &restrictions).unwrap().unwrap();
        let restored = restore_local_state(exported, &restrictions).unwrap();
        assert!(restored["prepared"]["projectPath"].is_null());
        assert_eq!(restored["prepared"]["explicitOfficial"], true);
        assert!(restored["prepared"]["options"].is_array());
        assert!(restored["prepared"]["optionOverrides"].is_object());

        let variant = if HOST_IS_WINDOWS {
            r"c:\work\.\project"
        } else {
            "/work/./project/"
        };
        let state = base_held(Some(variant));
        let exported = export_resume(&state, &restrictions).unwrap().unwrap();
        assert_eq!(exported.project_path.as_deref(), Some(project.as_str()));
    }

    #[test]
    fn rejects_unknown_fields_and_auth_or_secret_payloads_with_restricted_preflight() {
        let project = sample_project();
        let projects = vec![(project.clone(), PROJ_H.to_owned())];
        let restrictions = Restrictions {
            projects: &projects,
            sessions: &[],
            management: None,
            settings: None,
        };

        assert_eq!(
            export_resume(
                &json!({"prepared": null, "auth": {"token": "x"}}),
                &restrictions
            ),
            Err(RESTRICTED)
        );

        for bad_field in [
            "auth", "token", "apiKey", "headers", "env", "commands", "notices",
        ] {
            let mut s = base_held(Some(&project));
            s["prepared"][bad_field] = json!("x");
            assert_eq!(
                export_resume(&s, &restrictions),
                Err(RESTRICTED),
                "field {bad_field}"
            );
        }

        let mut bad_prov = base_held(Some(&project));
        bad_prov["prepared"]["provider"] = json!({
            "providerId": "acme",
            "model": "gpt-5",
            "apiKey": "sk-proj-1234567890"
        });
        assert_eq!(export_resume(&bad_prov, &restrictions), Err(RESTRICTED));

        for bad_key in [
            "api_key",
            "apiKey",
            "authToken",
            "access_token",
            "refresh_token",
            "password",
            "client_secret",
            "bearer",
            "cookie",
            "headers",
            "env",
            "tokens",
        ] {
            let mut s = base_held(Some(&project));
            s["prepared"]["optionOverrides"] = json!({ bad_key: "safe" });
            assert_eq!(
                export_resume(&s, &restrictions),
                Err(RESTRICTED),
                "key {bad_key}"
            );
        }

        let mut bad_name = base_held(Some(&project));
        bad_name["prepared"]["options"][0]["name"] = json!("User API Key");
        assert_eq!(export_resume(&bad_name, &restrictions), Err(RESTRICTED));

        for bad_val in [
            "Bearer abcdef123456",
            "Basic dXNlcjpwYXNz",
            "sk-ant-api03-secretvalue",
            "ghp_1234567890abcdef",
            "github_pat_11ABCDEF",
            "AIzaSyD1234567890abcdef",
            "AKIAIOSFODNN7EXAMPLE",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig12345",
            "-----BEGIN PRIVATE KEY-----",
            "https://user:pass@api.example.com/v1",
            "line1\nline2",
        ] {
            let mut s = base_held(Some(&project));
            s["prepared"]["optionOverrides"] = json!({ "model": bad_val });
            assert_eq!(
                export_resume(&s, &restrictions),
                Err(RESTRICTED),
                "val {bad_val}"
            );
        }

        let mut oversized = base_held(Some(&project));
        oversized["prepared"]["optionOverrides"] = json!({ "model": "a".repeat(300) });
        assert_eq!(export_resume(&oversized, &restrictions), Err(RESTRICTED));

        let mut bad_cat = base_held(Some(&project));
        bad_cat["prepared"]["options"][0]["category"] = json!("auth");
        assert_eq!(export_resume(&bad_cat, &restrictions), Err(RESTRICTED));

        let raw_resume = json!({
            "preparedHandle": PREP_H,
            "commandsHandle": CMD_H,
            "sessionId": SESS_ID,
            "agentId": "antigravity",
            "openedAt": 1,
            "authToken": "leak"
        });
        assert!(serde_json::from_value::<PreparedResume>(raw_resume).is_err());
    }

    #[test]
    fn enforces_project_agent_parent_and_handle_restrictions_on_export_and_restore() {
        let project = sample_project();
        let projects = vec![(project.clone(), PROJ_H.to_owned())];
        let sessions = vec![("parent-1".to_owned(), PARENT_H.to_owned())];
        let mut mgmt = Management::default();
        mgmt.archived_sessions
            .insert("arch-1".to_owned(), (50, ARCH_H.to_owned()));
        let settings = json!({
            "version": 1,
            "disabledAgents": ["gemini"],
            "agents": { "codex": { "enabled": false } }
        });
        let restrictions = Restrictions {
            projects: &projects,
            sessions: &sessions,
            management: Some(&mgmt),
            settings: Some(&settings),
        };

        let valid = export_resume(&base_held(Some(&project)), &restrictions)
            .unwrap()
            .unwrap();
        let empty_projects = Restrictions {
            projects: &[],
            ..restrictions
        };
        assert_eq!(
            restore_local_state(valid, &empty_projects),
            Err("project_unavailable")
        );

        let other = if HOST_IS_WINDOWS {
            r"C:\Other\Repo"
        } else {
            "/other/repo"
        };
        assert_eq!(
            export_resume(&base_held(Some(other)), &restrictions),
            Err("project_unavailable")
        );

        let mut fake = base_held(Some(&project));
        fake["prepared"]["agentId"] = json!("fake-agent");
        assert_eq!(export_resume(&fake, &restrictions), Err(RESTRICTED));

        let mut disabled = base_held(Some(&project));
        disabled["prepared"]["agentId"] = json!("gemini");
        assert_eq!(
            export_resume(&disabled, &restrictions),
            Err("agent_unavailable")
        );

        let mut disabled_map = base_held(Some(&project));
        disabled_map["prepared"]["agentId"] = json!("codex");
        assert_eq!(
            export_resume(&disabled_map, &restrictions),
            Err("agent_unavailable")
        );

        let mut arch_parent = base_held(Some(&project));
        arch_parent["prepared"]["parentId"] = json!("arch-1");
        arch_parent["prepared"]["parentHandle"] = json!(ARCH_H);
        assert_eq!(export_resume(&arch_parent, &restrictions), Err(RESTRICTED));

        let mut half_parent = base_held(Some(&project));
        half_parent["prepared"]["parentId"] = json!("parent-1");
        assert_eq!(export_resume(&half_parent, &restrictions), Err(INVALID));

        let mut col_h = base_held(Some(&project));
        col_h["prepared"]["preparedHandle"] = json!(PROJ_H);
        assert_eq!(export_resume(&col_h, &restrictions), Err("conflict"));

        let mut col_arch = base_held(Some(&project));
        col_arch["prepared"]["commandsHandle"] = json!(ARCH_H);
        assert_eq!(export_resume(&col_arch, &restrictions), Err("conflict"));

        let mut col_sid = base_held(Some(&project));
        col_sid["prepared"]["sessionId"] = json!("parent-1");
        assert_eq!(export_resume(&col_sid, &restrictions), Err("conflict"));

        let mut conflict_prov = base_held(Some(&project));
        conflict_prov["prepared"]["explicitOfficial"] = json!(true);
        conflict_prov["prepared"]["provider"] = json!({"providerId": "acme", "model": "gpt-5"});
        assert_eq!(export_resume(&conflict_prov, &restrictions), Err(INVALID));
    }
}
