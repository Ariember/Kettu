//! Additive synchronization for JSON color themes and color tweaks. A changed peer,
//! local removal or unsupported asset requires review before replacing files.
use super::*;
use crate::desktop::settings::sync_theme_manifest;

pub(super) type Files = BTreeMap<String, Value>;
const DOMAIN: &str = "themes";
pub(super) const PREFIX: &str = "themes\0";
const LIMIT: usize = 32;
const TWEAK: &str = "tweak:";
const WIRE_TWEAK: &str = "_e1_tweak_3a";

pub(super) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.as_bytes()[0] != b'-'
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !matches!(id, "kettu" | "con" | "prn" | "aux" | "nul")
        && !(id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

fn valid_owner(id: &str) -> bool {
    id == "kettu" || valid_id(id)
}

pub(super) fn valid_item(id: &str) -> bool {
    valid_id(id) || id.strip_prefix(TWEAK).is_some_and(valid_owner)
}

pub(super) fn logical(wire: &str) -> ResultOf<String> {
    if valid_id(wire) {
        return Ok(wire.into());
    }
    let owner = wire
        .strip_prefix(WIRE_TWEAK)
        .filter(|s| valid_owner(s))
        .ok_or(NEEDS_HOST)?;
    Ok(format!("{TWEAK}{owner}"))
}

fn wire(id: &str) -> String {
    match id.strip_prefix(TWEAK) {
        Some(owner) => format!("{WIRE_TWEAK}{owner}"),
        None => id.into(),
    }
}

fn only_file(dir: &Path, name: &str) -> ResultOf<std::path::PathBuf> {
    if !check_dir_or_missing(dir).map_err(|_| "storage")? {
        return Err("conflict");
    }
    let mut entries = fs::read_dir(dir).map_err(|_| "storage")?;
    let first = entries.next().ok_or(NEEDS_HOST)?.map_err(|_| "storage")?;
    if first.file_name() != name || entries.next().is_some() {
        return Err(NEEDS_HOST);
    }
    Ok(first.path())
}

fn valid_tweak(file: &Value) -> bool {
    let Some(fields) = file.as_object() else {
        return false;
    };
    if file["version"] != 1 || fields.len() < 2 {
        return false;
    }
    // Color tokens and values have the same validator in a v2 theme and a
    // tweak. Require a lossless round trip so unknown tokens never leave disk.
    let mut source = json!({"kettuTheme":2,"name":"Colors"});
    for (mode, variant) in fields {
        if mode == "version" {
            continue;
        }
        if !matches!(mode.as_str(), "light" | "dark")
            || variant.as_object().is_none_or(|o| o.len() != 1)
            || variant["colors"].as_object().is_none_or(Map::is_empty)
        {
            return false;
        }
        source[mode] = variant.clone();
    }
    sync_theme_manifest(&source).is_some_and(|parsed| {
        ["light", "dark"]
            .into_iter()
            .all(|mode| parsed[mode] == file[mode])
    })
}

pub(super) fn scan(profile: &Path) -> ResultOf<Files> {
    let mut out = Files::new();
    let mut total = 0;
    for (folder, tweak) in [("themes", false), ("theme-tweaks", true)] {
        let dir = profile.join(folder);
        if !check_dir_or_missing(&dir).map_err(|_| "storage")? {
            continue;
        }
        for entry in fs::read_dir(&dir).map_err(|_| "storage")? {
            let entry = entry.map_err(|_| "storage")?;
            let name = entry.file_name().into_string().map_err(|_| "storage")?;
            let (id, path) = if tweak && valid_owner(&name) {
                (
                    format!("{TWEAK}{name}"),
                    only_file(&entry.path(), "tweak.json")?,
                )
            } else if !tweak && valid_id(&name) {
                (name.clone(), only_file(&entry.path(), "theme.json")?)
            } else if !tweak && let Some(id) = name.strip_suffix(".json").filter(|s| valid_id(s)) {
                (id.to_owned(), entry.path())
            } else {
                return Err(NEEDS_HOST);
            };
            if out.contains_key(&id) {
                return Err("conflict");
            }
            let bytes = read_checked_file(&path, 256 * 1024)
                .map_err(|_| "storage")?
                .ok_or("conflict")?;
            total += bytes.len();
            if out.len() >= LIMIT || total > 512 * 1024 {
                return Err(NEEDS_HOST);
            }
            let file = serde_json::from_slice(&bytes).map_err(|_| "storage")?;
            let item = if tweak {
                if !valid_tweak(&file) {
                    return Err(NEEDS_HOST);
                }
                json!({"kind":"tweak","themeId":name,"tweak":file})
            } else {
                let theme = sync_theme_manifest(&file).ok_or(NEEDS_HOST)?;
                json!({"kind":"custom","id":id,"theme":theme})
            };
            out.insert(id, item);
        }
    }
    Ok(out)
}

fn manifest(id: &str, item: &Value) -> ResultOf<Value> {
    if let Some(owner) = id.strip_prefix(TWEAK) {
        if !valid_owner(owner)
            || item["themeId"] != owner
            || item["kind"] != "tweak"
            || item.as_object().is_none_or(|m| m.len() != 3)
            || !valid_tweak(&item["tweak"])
        {
            return Err(NEEDS_HOST);
        }
        return Ok(item["tweak"].clone());
    }
    if !valid_id(id)
        || item["id"] != id
        || item["kind"] != "custom"
        || item.as_object().is_none_or(|m| m.len() != 3)
    {
        return Err(NEEDS_HOST);
    }
    let mut file = item["theme"].clone();
    let format = file
        .as_object_mut()
        .ok_or("sync")?
        .remove("format")
        .ok_or("sync")?;
    file["kettuTheme"] = format;
    if sync_theme_manifest(&file).as_ref() != Some(&item["theme"]) {
        return Err(NEEDS_HOST);
    }
    Ok(file)
}

pub(super) fn exchange(
    b: &Binding,
    server: &mut dyn Backend,
    state: &mut Value,
    incoming: BTreeMap<String, Version>,
    clock: &mut merge::Clock<'_>,
    alive: impl Fn() -> bool,
) -> ResultOf<(usize, usize)> {
    let Some(local) = &b.themes else {
        return Ok((0, 0));
    };
    if b.prefs.collections.get("themes") != Some(&true) {
        return Err("permissions");
    }
    if local.len()
        + incoming
            .keys()
            .filter(|id| !local.contains_key(*id))
            .count()
        > LIMIT
    {
        return Err("storage");
    }
    let key = DomainKey::new(&b.key, DOMAIN)?;
    let generation = state["vaultGeneration"].as_u64().ok_or("sync")?;
    let mut pulled = 0;
    let mut pushed = 0;
    for (index, entry) in b.state["items"].as_object().ok_or("storage")? {
        let Some(id) = index.strip_prefix(PREFIX) else {
            continue;
        };
        if !local.contains_key(id)
            || entry["record"]["itemId"] != id
            || entry["record"]["domain"] != DOMAIN
            || !entry["etag"].as_str().is_some_and(valid_etag)
            || json_safe_u64(&entry["revision"]).is_none_or(|r| r == 0)
            || entry["record"]["deleted"] != false
            || entry["pendingUpload"] == true
            || entry["record"]["checksum"] != client::checksum(&entry["record"]["value"])?
        {
            return Err("conflict");
        }
    }
    for (id, version) in incoming {
        if !alive() {
            return Err("account");
        }
        let row = &mut state["items"][format!("{PREFIX}{id}")];
        if row["etag"] == version.etag && row["revision"] == version.revision {
            continue;
        }
        if row["revision"].as_u64().unwrap_or(0) >= version.revision {
            return Err("conflict");
        }
        let remote = wire(&id);
        let mut bytes = server.get(DOMAIN, &remote, generation, &version)?;
        let payload = key.open(&b.id, &remote, &mut bytes)?;
        if payload["kind"] != "collection_item"
            || payload["itemId"] != id
            || json_safe_u64(&payload["updatedAt"]).is_none()
            || payload["deviceId"].as_str().is_none_or(str::is_empty)
        {
            return Err("sync");
        }
        manifest(&id, &payload["value"])?;
        if local.get(&id).is_some_and(|item| item != &payload["value"]) {
            return Err("conflict");
        }
        clock.value = clock
            .value
            .max(json_safe_u64(&payload["lamport"]).ok_or("sync")?);
        *row = client::collection_record(&payload, version, DOMAIN, &id, &remote)?;
        pulled += 1;
        if serde_json::to_vec(&state["items"])
            .map_err(|_| "storage")?
            .len()
            > 512 * 1024
        {
            return Err("storage");
        }
    }
    for (id, item) in local {
        let row = &mut state["items"][format!("{PREFIX}{id}")];
        if row["record"]["value"] == *item {
            continue;
        }
        let payload = json!({"kind":"collection_item","itemId":id,"value":item,
            "updatedAt":clock.now,"lamport":clock.tick()?,"deviceId":b.device,"baseChecksum":row["record"]["checksum"]});
        let remote = wire(id);
        let bytes = key.seal(&b.id, &remote, &payload)?;
        if !alive() {
            return Err("account");
        }
        let version = server.put(
            DOMAIN,
            &remote,
            generation,
            &b.device,
            row["etag"].as_str(),
            bytes,
        )?;
        if version.revision <= row["revision"].as_u64().unwrap_or(0) {
            return Err("conflict");
        }
        *row = client::collection_record(&payload, version, DOMAIN, id, &remote)?;
        pushed += 1;
    }
    Ok((pulled, pushed))
}

pub(super) fn install(
    profile: &Path,
    b: &Binding,
    state: &Value,
    authorized: impl Fn() -> bool,
) -> ResultOf<()> {
    let Some(mut expected) = b.themes.clone() else {
        return Ok(());
    };
    if b.prefs.collections.get("themes") != Some(&true) {
        return Err("permissions");
    }
    for (index, entry) in state["items"].as_object().ok_or("storage")? {
        let Some(id) = index.strip_prefix(PREFIX) else {
            continue;
        };
        if expected.contains_key(id) {
            continue;
        }
        let item = &entry["record"]["value"];
        let file = manifest(id, item)?;
        if expected.len() >= LIMIT || scan(profile)? != expected || !authorized() {
            return Err("conflict");
        }
        let (dir, name) = if let Some(owner) = id.strip_prefix(TWEAK) {
            (
                profile.join("theme-tweaks").join(owner),
                "tweak.json".to_owned(),
            )
        } else {
            (profile.join("themes"), format!("{id}.json"))
        };
        let bytes = serde_json::to_vec(&file).map_err(|_| "storage")?;
        ensure_private_dir(profile, &dir).map_err(|_| "storage")?;
        if !authorized() {
            return Err("conflict");
        }
        bootstrap::create_private(&dir.join(name), &bytes)?;
        expected.insert(id.into(), item.clone());
    }
    Ok(())
}
