//! Read-only tool projection. No credential store, sign-in, shell, or network access.
use super::{keys, known_hosts, vault};
use crate::desktop::search::redact_tool_text;
use serde_json::{Map, Value, json};
use std::{collections::HashMap, path::Path, sync::OnceLock};
use unicode_normalization::UnicodeNormalization;

const RESTRICTED: &str = "operation_restricted";
const INVALID: &str = "invalid_request";

pub fn enabled(profile: &Path) -> Result<bool, &'static str> {
    vault::check_all_store_paths(profile)?;
    Ok(vault::read_vault_document(profile)?.enabled)
}

fn text(value: &str) -> String {
    let safe = redact_tool_text(&vault::sanitize_ssh_raw_error(value));
    safe.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .filter(|&ch| !vault::is_invisible_name_char(ch))
        .collect()
}

type Pins = HashMap<String, Vec<known_hosts::KnownHostEntry>>;

// Recheck the saved fingerprint against the default stores, including revocations.
// An inventory query must not evaluate "Match exec" or follow a path supplied in a row.
fn local_pins(profile: &Path) -> Option<Pins> {
    let home = keys::user_home_dir()?;
    let mut files = known_hosts::default_user_known_hosts_files(&home);
    files.push(known_hosts::ssh_known_hosts_file(profile));
    let mut pins = Pins::new();
    for file in files {
        let Some(bytes) =
            vault::read_checked_file(&file, known_hosts::MAX_KNOWN_HOSTS_BYTES).ok()?
        else {
            continue;
        };
        for entry in known_hosts::parse_known_hosts_text(std::str::from_utf8(&bytes).ok()?, "") {
            pins.entry(entry.fingerprint.clone())
                .or_default()
                .push(entry);
        }
    }
    Some(pins)
}

fn verified(profile: &Path, row: &Value, port: u16, pins: &OnceLock<Option<Pins>>) -> bool {
    let key = &row["hostKey"];
    let (Some(algorithm), Some(fp)) = (key["algorithm"].as_str(), key["fingerprint"].as_str())
    else {
        return false;
    };
    if !vault::is_valid_host_key_digest(algorithm, fp)
        || matches!(
            row["lastCheck"]["status"].as_str(),
            Some("host_key_changed" | "mismatch" | "new_fingerprint")
        )
    {
        return false;
    }
    if row["signIn"].is_null() || row["signIn"] == "credential" {
        return key["trustSource"].is_null() || key["trustSource"] == "vault";
    }
    let Some(host) = row["host"].as_str().filter(|h| vault::is_valid_ssh_host(h)) else {
        return false;
    };
    if row["signIn"] != "ssh_config"
        || !matches!(
            key["trustSource"].as_str(),
            Some("user_known_hosts" | "kettu_known_hosts")
        )
    {
        return false;
    }
    let Some(entries) = pins
        .get_or_init(|| local_pins(profile))
        .as_ref()
        .and_then(|pins| pins.get(fp))
    else {
        return false;
    };
    let primary = vault::format_known_hosts_host_pattern(host, port);
    let fallback = known_hosts::fallback_known_hosts_host_pattern(host, port, None);
    let mut matched = false;
    for entry in entries {
        if !known_hosts::match_known_hosts_pattern(&entry.host_patterns, &primary)
            && !fallback
                .as_ref()
                .is_some_and(|h| known_hosts::match_known_hosts_pattern(&entry.host_patterns, h))
        {
            continue;
        }
        match entry.marker {
            Some(known_hosts::KnownHostMarker::Revoked) => return false,
            None if entry.algorithm == algorithm => matched = true,
            _ => {}
        }
    }
    matched
}

pub fn list_servers(profile: &Path, args: &Map<String, Value>) -> Result<Value, &'static str> {
    for (k, v) in args {
        let s = v.as_str().ok_or(INVALID)?;
        if s.contains('\0')
            || !match k.as_str() {
                "group" => vault::utf16_len(s) <= 64,
                "tier" => matches!(s, "standard" | "production"),
                "query" => vault::utf16_len(s) <= 120,
                _ => false,
            }
        {
            return Err(INVALID);
        }
    }
    vault::check_all_store_paths(profile)?;
    let vault = vault::read_vault_document(profile)?;
    if !vault.enabled {
        return Err(RESTRICTED);
    }
    let filter = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase()
    };
    let group = filter("group");
    let query = filter("query")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .collect::<String>();
    let pins = OnceLock::new();
    let mut servers = Vec::new();
    for row in &vault.servers {
        let Some(server) = row
            .as_object()
            .filter(|r| vault::is_valid_stored_server(r) && !vault::is_deleted(r))
        else {
            continue;
        };
        if args.get("tier").is_some_and(|t| t != &row["tier"]) {
            continue;
        }
        let alias = row["alias"]
            .as_str()
            .filter(|s| vault::is_valid_ssh_alias(s))
            .ok_or(RESTRICTED)?;
        let username = row["username"]
            .as_str()
            .filter(|s| vault::is_valid_ssh_username(s))
            .ok_or(RESTRICTED)?;
        let port = vault::json_i64_opt(server.get("port"))
            .filter(|&n| vault::is_valid_ssh_port(n))
            .ok_or(RESTRICTED)? as u16;
        let groups = vault::normalize_ssh_groups(
            &row["groups"]
                .as_array()
                .ok_or(RESTRICTED)?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        );
        let groups: Vec<_> = groups.iter().map(|v| text(v)).collect();
        if !group.is_empty() && !groups.iter().any(|v| v.to_lowercase() == group) {
            continue;
        }
        let alias = text(alias);
        let name = row["name"]
            .as_str()
            .map(text)
            .map(|s| vault::normalize_ssh_server_name(&s))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| alias.clone());
        let note: String = text(row["note"].as_str().unwrap_or(""))
            .chars()
            .take(vault::MAX_NOTE_CHARS)
            .collect();
        if !query.is_empty()
            && !format!("{name} {alias} {} {note}", groups.join(" "))
                .to_lowercase()
                .contains(&query)
        {
            continue;
        }
        if servers.len() >= vault::MAX_MANAGED_SSH_SERVERS {
            return Err(RESTRICTED);
        }
        servers.push(json!({"alias":alias,"name":name,"groups":groups,"tier":row["tier"],"note":note,
            "username":text(username),"port":port,"fingerprintVerified":verified(profile,row,port,&pins),"activeLease":null}));
    }
    Ok(json!({"count":servers.len(),"servers":servers}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn inventory_is_read_only_redacted_and_filtered_without_granting_a_lease() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        let list = |v: Value| list_servers(profile, v.as_object().unwrap());
        assert_eq!(list(json!({})), Err(RESTRICTED));
        let mut row = json!({"id":"server-id","alias":"devbox","name":"Web","host":"sensitive.internal",
            "username":"alice","port":2222,"updatedAt":7,"groups":["Stage"],"tier":"standard",
            "credentialId":"private-id","note":"Hello password=private-note",
            "hostKey":{"algorithm":"ssh-ed25519","fingerprint":format!("SHA256:{}","a".repeat(43)),"verifiedAt":1}});
        let mut deleted = row.clone();
        deleted["deletedAt"] = json!(8);
        let save = |row: &Value| {
            fs::write(
                profile.join("ssh-servers.json"),
                json!({"version":1,"enabled":true,"servers":[row,deleted],
            "credentials":[{"name":"private-name","keyFilePath":"private-path"}]})
                .to_string(),
            )
            .unwrap()
        };
        save(&row);
        fs::write(profile.join("ssh-secrets.json"), "private-store").unwrap();
        assert!(enabled(profile).unwrap());
        let data = list(json!({"query":" hEllO ","group":"stage","tier":"standard"})).unwrap();
        assert_eq!(data["count"], 1);
        let shown = &data["servers"][0];
        assert_eq!(shown["alias"], "devbox");
        assert_eq!(shown["port"], 2222);
        assert_eq!(shown["fingerprintVerified"], true);
        assert_eq!(shown["activeLease"], Value::Null);
        for secret in ["private-", "server-id", "sensitive.internal", "SHA256:"] {
            assert!(!data.to_string().contains(secret));
        }
        assert_eq!(list(json!({"tier":"production"})).unwrap()["count"], 0);
        assert_eq!(list(json!({"query":"private-note"})).unwrap()["count"], 0);
        assert_eq!(list(json!({"server":"devbox"})), Err(INVALID));
        row["lastCheck"] = json!({"status":"host_key_changed"});
        save(&row);
        assert_eq!(
            list(json!({})).unwrap()["servers"][0]["fingerprintVerified"],
            false
        );
        assert_eq!(
            fs::read_to_string(profile.join("ssh-secrets.json")).unwrap(),
            "private-store"
        );
    }
}
