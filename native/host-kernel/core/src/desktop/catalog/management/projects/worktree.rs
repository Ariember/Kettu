use super::*;

fn normalize(field: &str, input: &Value) -> ResultOf<Value> {
    match field {
        "branchTemplate" => {
            let template = text(input, 200)?.trim();
            if template.is_empty() || !git::valid_branch_template(template) {
                return Err(INVALID);
            }
            Ok(json!(template))
        }
        "defaultWorkspace" if matches!(input.as_str(), Some("inherit" | "local" | "worktree")) => {
            Ok(input.clone())
        }
        "waitForSetup" | "botsOnCurrentBranch" if input.is_boolean() => Ok(input.clone()),
        "copy" => {
            let mut list = vec![];
            for path in input.as_array().filter(|a| a.len() <= 128).ok_or(INVALID)? {
                let raw = text(path, 512)?.trim();
                if raw.is_empty()
                    || raw.starts_with(['/', '\\'])
                    || raw.contains(':')
                    || raw
                        .split(['/', '\\'])
                        .any(|part| matches!(part, ".." | "." | ".git" | ""))
                {
                    return Err(INVALID);
                }
                if !list.contains(&raw) {
                    list.push(raw);
                }
            }
            Ok(json!(list))
        }
        "setup" if input.is_null() => Ok(Value::Null),
        "setup" => {
            let setup = input
                .as_str()
                .filter(|s| utf16_len(s) <= 8000 && !s.contains('\0'))
                .ok_or(INVALID)?
                .trim();
            Ok(if setup.is_empty() {
                Value::Null
            } else {
                json!(setup)
            })
        }
        "repositories"
            if input == "all"
                || input.as_array().is_some_and(|items| {
                    items.len() <= MAX_PROJECT_FOLDERS
                        && items.iter().all(|v| {
                            text(v, MAX_PATH_UTF16).is_ok_and(|s| Path::new(s).is_absolute())
                        })
                }) =>
        {
            Ok(input.clone())
        }
        "repositories" | "defaultWorkspace" | "waitForSetup" | "botsOnCurrentBranch" => {
            Err(INVALID)
        }
        _ => Err("unexpected_field"),
    }
}

pub(super) fn settings(row: &mut Value, data: &Value) -> ResultOf<Value> {
    let action = &data["action"];
    let write = action == "updateWorktreeSettings";
    fields(
        data,
        if write {
            &["handle", "changes"]
        } else {
            &["handle"]
        },
    )?;
    let mut stored = row.get("worktree").cloned().unwrap_or_else(|| json!({}));
    let entries = stored.as_object_mut().ok_or(FAILED)?;
    let defaults = json!({"branchTemplate":git::DEFAULT_TEMPLATE,"copy":[],"setup":null,"waitForSetup":true,"defaultWorkspace":"inherit"});
    if write {
        let changes = data["changes"]
            .as_object()
            .filter(|o| !o.is_empty())
            .ok_or(INVALID)?;
        for (key, value) in changes {
            let normalized = normalize(key, value)?;
            if defaults.get(key) == Some(&normalized)
                || (key == "botsOnCurrentBranch" && normalized == false)
            {
                entries.remove(key);
            } else {
                entries.insert(key.clone(), normalized);
            }
        }
    }
    let mut settings = defaults;
    for (key, value) in entries.iter() {
        if key == "setupMinutes" {
            continue;
        }
        settings[key] = normalize(key, value).map_err(|_| FAILED)?;
    }
    if write {
        let keep = !entries.is_empty();
        set_optional(row, "worktree", keep.then_some(stored));
    }
    let mut reply = json!({"action":action,"path":row["path"],"settings":settings});
    if !write {
        reply["unsupported"] = json!(false);
    }
    Ok(reply)
}
