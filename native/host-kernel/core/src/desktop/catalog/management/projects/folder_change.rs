use super::*;

fn parse_last_move(raw: &Value) -> ResultOf<Value> {
    let obj = raw.as_object().ok_or(HOST)?;
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "id" | "from" | "to" | "at" | "ok" | "error"))
    {
        return Err(HOST);
    }
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !has_control_char(s) && utf16_len(s) <= 200)
        .ok_or(HOST)?;
    let from = obj
        .get("from")
        .and_then(Value::as_str)
        .filter(|s| {
            !has_control_char(s)
                && utf16_len(s) <= MAX_PATH_UTF16
                && is_absolute_path(s, HOST_IS_WINDOWS)
        })
        .ok_or(HOST)?;
    let to = obj
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| {
            !has_control_char(s)
                && utf16_len(s) <= MAX_PATH_UTF16
                && is_absolute_path(s, HOST_IS_WINDOWS)
        })
        .ok_or(HOST)?;
    let _at = obj
        .get("at")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .ok_or(HOST)?;
    let ok = obj.get("ok").and_then(Value::as_bool).ok_or(HOST)?;
    match obj.get("error") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s.trim().is_empty() && !has_control_char(s) => {}
        // Non-empty error strings must pass through the Node redactor (`redactBrowseText`).
        Some(_) => return Err(HOST),
    }
    Ok(json!({
        "id": id,
        "path": from,
        "to": to,
        "ok": ok,
    }))
}

pub(super) fn read(profile: &Path, data: &Value) -> ResultOf<Value> {
    fields(data, &[])?;
    let profile_exists = validate_profile_root(profile)?;
    if !profile_exists {
        return Ok(json!({
            "action": "folderChange",
            "change": {
                "current": Value::Null,
                "last": Value::Null,
            },
            "renewing": false,
            "slowStart": false,
            "stuck": Value::Null,
        }));
    }
    if probe_rel_entry(profile, &["update-resume.json"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
    {
        return Err(HOST);
    }
    let last = match read_safe_json(
        profile,
        &["state", "project-move-result.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        Some(raw) => parse_last_move(&raw)?,
        None => Value::Null,
    };
    Ok(json!({
        "action": "folderChange",
        "change": {
            "current": Value::Null,
            "last": last,
        },
        "renewing": false,
        "slowStart": false,
        "stuck": Value::Null,
    }))
}
