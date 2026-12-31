//! An approved group of switches is one settings write. Re-read the approved
//! profile before acting: a name may have been reassigned while the card was open.
use super::*;
use std::collections::HashSet;

pub fn switch_servers(
    profile: &Path,
    approved: &Value,
    changes: &[Value],
) -> Result<Value, &'static str> {
    if !(1..=20).contains(&changes.len()) {
        return Err("invalid_request");
    }
    let settings = load_effective_settings(profile, approved)?;
    if approved.as_object() != Some(&settings.raw_obj)
        || storage::has_active_mcp_terminal_takeover(profile)?
    {
        return Err("conflict");
    }
    let mut raw = storage::prepare_settings_for_write(profile, &settings)?;
    let rows = raw
        .get_mut("marketplace")
        .and_then(|mp| mp.get_mut("mcp"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;
    let mut seen = HashSet::new();
    for change in changes {
        let body = change.as_object().ok_or("invalid_request")?;
        exact_keys(body, &["server", "on", "tool"])?;
        let id = change["server"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("invalid_request")?;
        let on = change["on"].as_bool().ok_or("invalid_request")?;
        let mut matches = settings
            .mcp_servers
            .iter()
            .filter(|s| s.id == id || s.name == id);
        let entry = matches.next().ok_or("not_found")?;
        if matches.next().is_some()
            || entry.source == "plugin"
            || entry.name == "kettu"
            || entry.id == "kettu"
        {
            return Err("operation_restricted");
        }
        let mut matching = rows.iter_mut().filter(|r| r["id"] == entry.id);
        let target = matching.next().ok_or("not_found")?;
        if matching.next().is_some() {
            return Err("conflict");
        }
        if let Some(tool) = change.get("tool") {
            let tool = tool
                .as_str()
                .and_then(strict_tool_name)
                .ok_or("invalid_request")?;
            let data = handle_top_mcp_detail(profile, &settings, &entry.id)?;
            if !data["detail"]["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == tool))
            {
                return Err("not_found");
            }
            if !seen.insert((&entry.id, Some(tool))) {
                return Err("conflict");
            }
            if target.get("toolsOff").is_none() {
                target["toolsOff"] = json!([]);
            }
            let disabled = target["toolsOff"].as_array_mut().ok_or("invalid_request")?;
            disabled.retain(|t| t != tool);
            if !on {
                disabled.push(json!(tool))
            }
        } else {
            if !seen.insert((&entry.id, None)) {
                return Err("conflict");
            }
            target["on"] = json!(on);
        }
    }
    let next = Value::Object(raw);
    storage::write_settings_json(profile, &next)?;
    Ok(next)
}

#[test]
fn native_switches_reject_partial_changes_and_stale_approvals() {
    let root = tempfile::tempdir().unwrap();
    let disk = root.path().join("settings.json");
    let approved = json!({"version":1,"marketplace":{"mcp":[
        {"id":"first","name":"local","on":true,"spec":{"type":"stdio","command":"foo"}}
    ]}});
    std::fs::write(&disk, approved.to_string()).unwrap();
    let change = json!({"server":"local","on":false});
    assert_eq!(
        switch_servers(
            root.path(),
            &approved,
            &[change.clone(), json!({"server":"other","on":false})]
        ),
        Err("not_found")
    );
    assert_eq!(
        std::fs::read_to_string(&disk).unwrap(),
        approved.to_string()
    );
    let next = switch_servers(root.path(), &approved, std::slice::from_ref(&change)).unwrap();
    assert_eq!(next["marketplace"]["mcp"][0]["on"], false);
    assert_eq!(
        switch_servers(root.path(), &approved, &[change]),
        Err("conflict")
    );
}
