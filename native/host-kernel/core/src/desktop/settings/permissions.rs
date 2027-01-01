//! Computer grants with installation metadata are revoked through one-use,
//! connection-local references. Paths and publisher identities stay in the host.
use super::*;
use persist::{prepare_raw_for_write, write_settings_json};

type ResultOf<T> = Result<T, &'static str>;

#[derive(Default)]
pub struct Permissions {
    grants: BTreeMap<String, Value>,
}

fn app_id(app: &Value) -> ResultOf<String> {
    app["id"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && utf16_len(s) <= 512)
        .map(|s| s.trim().to_lowercase())
        .ok_or("invalid_request")
}

fn scoped(app: &Value) -> bool {
    ["publisher", "installRoot"]
        .iter()
        .any(|k| app[*k].as_str().is_some_and(|s| !s.is_empty()))
}

fn fields(data: &Value, allowed: &[&str]) -> ResultOf<()> {
    if data
        .as_object()
        .ok_or("invalid_request")?
        .keys()
        .any(|k| k != "action" && !allowed.contains(&k.as_str()))
    {
        return Err("unexpected_field");
    }
    Ok(())
}

impl Permissions {
    fn snapshot(&mut self, raw: &Value) -> ResultOf<Value> {
        let prefs = &raw["desktopPreferences"];
        let cu = &prefs["computerUse"];
        let mut grants = BTreeMap::new();
        let mut apps = |key: &str| -> ResultOf<Vec<Value>> {
            let mut items = Vec::new();
            for app in cu[key].as_array().into_iter().flatten() {
                let mut item = json!({"id":app["id"],"name":app["name"]});
                if key == "allowedApps" && scoped(app) {
                    let mut bytes = [0; 16];
                    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
                    let token = format!("{:032x}", u128::from_le_bytes(bytes));
                    grants.insert(token.clone(), app.clone());
                    item["item"] = Value::String(token);
                }
                items.push(item);
            }
            Ok(items)
        };
        let disabled = prefs["builtin"]["disabledGroups"]
            .as_array()
            .is_some_and(|v| v.iter().any(|g| g == "artifacts"));
        let reply = json!({
            "agentPasswords":prefs["agentPasswords"] == true,
            "documentProjectFiles":prefs["documentProjectFiles"] == true,
            "artifactsBuiltinMcp": !disabled,
            "enabled":cu["enabled"] == true,
            "allowRemoteAgentAutomation":cu["allowRemoteAgentAutomation"] == true,
            "pauseOnUse":cu["pauseOnUse"] != false,
            "stopShortcut":cu["stopShortcut"].as_str().unwrap_or(""),
            "allowedApps":apps("allowedApps")?, "blockedApps":apps("blockedApps")?,
            "accessibility":null, "screenRecording":null, "fullDiskAccess":null, "sessionType":null
        });
        self.grants = grants;
        Ok(reply)
    }

    pub fn service(
        &mut self,
        path: &Path,
        raw: &mut Value,
        snapshot: &mut Value,
        data: &Value,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or("invalid_request")?;
        if action == "desktopPermissions" {
            fields(data, &[])?;
            return self.snapshot(raw);
        }
        let (next, mut projected) = prepare_raw_for_write(path, raw, snapshot)?;
        let mut next = Value::Object(next);
        let prefs = &mut next["desktopPreferences"];
        match action {
            "setDesktopPermission" => {
                fields(data, &["field", "value", "confirmed"])?;
                let field = data["field"].as_str().ok_or("invalid_request")?;
                let value = &data["value"];
                if matches!(field, "agentPasswords" | "allowRemoteAgentAutomation")
                    && value == true
                    && data["confirmed"] != true
                {
                    return Err("operation_restricted");
                }
                match field {
                    "agentPasswords" | "documentProjectFiles" if value.is_boolean() => {
                        prefs[field] = value.clone()
                    }
                    "enabled" | "allowRemoteAgentAutomation" | "pauseOnUse"
                        if value.is_boolean() =>
                    {
                        prefs["computerUse"][field] = value.clone()
                    }
                    "stopShortcut" if value.as_str().is_some_and(is_stop_shortcut) => {
                        prefs["computerUse"][field] = value.clone();
                        projected.insert("computerStopShortcut".into(), value.clone());
                    }
                    _ => return Err("invalid_request"),
                }
            }
            "blockComputerApp" | "unblockComputerApp" | "forgetComputerApp" => {
                let add = action == "blockComputerApp";
                let forget = action == "forgetComputerApp";
                fields(
                    data,
                    if add {
                        &["id", "name"]
                    } else if forget {
                        &["id", "item"]
                    } else {
                        &["id"]
                    },
                )?;
                let id = app_id(data)?;
                let key = if forget { "allowedApps" } else { "blockedApps" };
                let mut apps = prefs["computerUse"][key]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if add {
                    static INVALID: OnceLock<regex::Regex> = OnceLock::new();
                    let invalid =
                        INVALID.get_or_init(|| regex::Regex::new(r"[\p{Cc}\p{Cf}:/\\]").unwrap());
                    let name = data["name"]
                        .as_str()
                        .filter(|s| utf16_len(s) <= 512)
                        .ok_or("invalid_request")?
                        .trim();
                    if invalid.is_match(data["id"].as_str().unwrap())
                        || utf16_len(&id) > 512
                        || apps.len() >= 500
                    {
                        return Err("invalid_request");
                    }
                    if apps.iter().any(|a| app_id(a).is_ok_and(|v| v == id)) {
                        return Err("conflict");
                    }
                    apps.push(json!({"id":id,"name":if name.is_empty(){id.as_str()}else{name}}));
                } else {
                    let target = data
                        .get("item")
                        .map(|item| {
                            item.as_str()
                                .and_then(|k| self.grants.get(k))
                                .filter(|app| app["id"] == data["id"])
                                .ok_or("operation_restricted")
                        })
                        .transpose()?;
                    let count = apps.len();
                    apps.retain(|a| {
                        if let Some(target) = target {
                            return a != target;
                        }
                        (forget && scoped(a)) || !app_id(a).is_ok_and(|v| v == id)
                    });
                    if count == apps.len() {
                        return Err("not_found");
                    }
                }
                prefs["computerUse"][key] = Value::Array(apps);
            }
            _ => return Err("invalid_request"),
        }
        parse_desktop_preferences(prefs).map_err(|_| "invalid_request")?;
        let rev = projected
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        projected.insert("revision".into(), json!(rev.saturating_add(1)));
        let mut pending = Self::default();
        let reply = pending.snapshot(&next)?;
        write_settings_json(path, &next)?;
        *self = pending;
        *raw = next;
        *snapshot = Value::Object(projected);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_revocation_is_scoped_to_a_single_install_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut state = Permissions::default();
        let mut raw = json!({"version":1,"desktopPreferences":{"computerUse":{"allowedApps":[
            {"id":"a.exe","name":"A","publisher":"Vendor 1"},
            {"id":"a.exe","name":"A","publisher":"Vendor 2"}
        ]}}});
        let mut snapshot = json!({"revision":1});
        let mut ask = |data| state.service(path, &mut raw, &mut snapshot, &data);
        let read = json!({"action":"desktopPermissions"});
        let first = ask(read.clone()).unwrap();
        assert!(!first.to_string().contains("Vendor"));
        let second = ask(read).unwrap();
        let remove = |v: &Value| json!({"action":"forgetComputerApp","id":"a.exe","item":v["allowedApps"][0]["item"]});
        assert_eq!(ask(remove(&first)), Err("operation_restricted"));
        assert_eq!(
            ask(json!({"action":"forgetComputerApp","id":"a.exe"})),
            Err("not_found")
        );
        assert_eq!(
            ask(remove(&second)).unwrap()["allowedApps"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let file: Value =
            serde_json::from_slice(&fs::read(path.join("settings.json")).unwrap()).unwrap();
        assert_eq!(
            file["desktopPreferences"]["computerUse"]["allowedApps"][0]["publisher"],
            "Vendor 2"
        );
    }

    #[test]
    fn permission_confirmation_and_blocklist_are_enforced_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut state = Permissions::default();
        let (mut raw, mut snapshot) = load_settings(path, false, None).unwrap();
        let mut ask = |data| state.service(path, &mut raw, &mut snapshot, &data);
        for field in ["agentPasswords", "allowRemoteAgentAutomation"] {
            assert_eq!(
                ask(json!({"action":"setDesktopPermission","field":field,"value":true})),
                Err("operation_restricted")
            );
        }
        let block = |id: &str| json!({"action":"blockComputerApp","id":id,"name":"A"});
        assert_eq!(ask(block("C:/app.exe")), Err("invalid_request"));
        assert!(!path.join("settings.json").exists());
        assert_eq!(
            ask(block(" A.EXE ")).unwrap()["blockedApps"][0]["id"],
            "a.exe"
        );
        assert_eq!(ask(block("a.exe")), Err("conflict"));
        let reply = ask(json!({"action":"unblockComputerApp","id":"A.exe"})).unwrap();
        assert_eq!(reply["blockedApps"], json!([]));
        assert_eq!(load_settings(path, false, None).unwrap().0, raw);
    }
}
