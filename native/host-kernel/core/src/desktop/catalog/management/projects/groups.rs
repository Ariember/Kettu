use super::*;

pub(super) fn load(store: &Value) -> ResultOf<Vec<Value>> {
    let Some(items) = store.get("projectGroups") else {
        return Ok(Vec::new());
    };
    let mut rows = items
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(FAILED)?
        .clone();
    let mut seen = HashSet::new();
    for row in &rows {
        let id = text(&row["id"], 128).map_err(|_| FAILED)?;
        if id.contains(char::is_whitespace)
            || !seen.insert(id)
            || !row["order"].is_u64()
            || text(&row["name"], 100).is_err()
        {
            return Err(FAILED);
        }
    }
    rows.sort_by_key(|row| row["order"].as_u64());
    Ok(rows)
}

fn pinned_order_key(entry: &str) -> String {
    if entry == "no-project"
        || entry.starts_with("no-project:")
        || entry.starts_with("project-group:")
        || entry.starts_with("kettu-host:")
    {
        entry.to_owned()
    } else {
        key(entry)
    }
}

pub(super) fn pin_entry(store: &mut Value, path: &str, pinned: bool) -> ResultOf<()> {
    let Some(existing) = store.get_mut("pinnedProjectOrder") else {
        return Ok(());
    };
    let order = existing.as_array_mut().ok_or(FAILED)?;
    if order.is_empty() {
        return Ok(());
    }
    let target = pinned_order_key(path);
    order.retain(|v| {
        !v.as_str()
            .is_some_and(|entry| pinned_order_key(entry) == target)
    });
    if pinned {
        order.push(json!(path));
        order.drain(..order.len().saturating_sub(500));
    }
    if order.is_empty() {
        forget(store, "pinnedProjectOrder");
    }
    Ok(())
}

fn group_id(value: &Value) -> ResultOf<&str> {
    let id = text(value, 128)?;
    if id.contains(char::is_whitespace) {
        return Err(INVALID);
    }
    Ok(id)
}

fn group_name(value: &Value) -> ResultOf<&str> {
    let raw = value.as_str().ok_or(INVALID)?;
    let name = raw.trim();
    if has_control_char(raw) || utf16_len(name) > 100 || name.is_empty() {
        return Err(INVALID);
    }
    Ok(name)
}

fn sort(
    store: &mut Value,
    data: &Value,
    records: &[ProjectRecord],
    handles: &Handles,
) -> ResultOf<()> {
    fields(data, &["target", "handle", "sort", "order"])?;
    let (row, mode, order, default) = match data["target"].as_str() {
        Some("project") => {
            let index = authorize_project(handles, records, &data["handle"])?;
            (
                &mut store["projects"][index],
                "sessionSort",
                "sessionOrder",
                "activity",
            )
        }
        Some("noProject") if data.get("handle").is_none() => (
            store,
            "noProjectSessionSort",
            "noProjectSessionOrder",
            "activity",
        ),
        Some("pinned") if data.get("handle").is_none() => {
            (store, "pinnedSessionSort", "pinnedSessionOrder", "pin")
        }
        _ => return Err(INVALID),
    };
    let value = data["sort"].as_str().ok_or(INVALID)?;
    if !matches!(value, "activity" | "created" | "name" | "custom") && value != default {
        return Err(INVALID);
    }
    set_optional(row, mode, (value != default).then(|| json!(value)));
    if let Some(input) = data.get("order") {
        let mut seen = HashSet::new();
        let mut list = vec![];
        for entry in input.as_array().filter(|v| v.len() <= 500).ok_or(INVALID)? {
            let id = text(entry, 200)?;
            if id.contains(char::is_whitespace) {
                return Err(INVALID);
            }
            if seen.insert(id) {
                list.push(id);
            }
        }
        set_optional(row, order, (!list.is_empty()).then(|| json!(list)));
    }
    Ok(())
}

pub(super) fn apply(
    store: &mut Value,
    groups: &mut Vec<Value>,
    data: &Value,
    records: &[ProjectRecord],
    handles: &Handles,
    now: u64,
    result: &mut Value,
) -> ResultOf<()> {
    let action = data["action"].as_str().ok_or(INVALID)?;
    let mut changed = None;
    match action {
        "setSessionSort" => return sort(store, data, records, handles),
        "setPinnedOrder" => {
            fields(data, &["handles"])?;
            let mut order = vec![];
            let mut seen = HashSet::new();
            for handle in data["handles"]
                .as_array()
                .filter(|items| (1..=500).contains(&items.len()))
                .ok_or(INVALID)?
            {
                let target = if handle == "no-project" {
                    "no-project"
                } else {
                    let index = authorize_project(handles, records, handle)?;
                    if records[index].pinned_at.is_none() {
                        return Err("conflict");
                    }
                    records[index].path.as_str()
                };
                if !seen.insert(target) {
                    return Err(INVALID);
                }
                order.push(target);
            }
            store["pinnedProjectOrder"] = json!(order);
            return Ok(());
        }
        "setPinnedProjectSort" => {
            fields(data, &["sort"])?;
            if !matches!(data["sort"].as_str(), Some("custom" | "activity" | "name")) {
                return Err(INVALID);
            }
            set_optional(
                store,
                "pinnedProjectSort",
                (data["sort"] != "custom").then(|| data["sort"].clone()),
            );
            return Ok(());
        }
        "setPinnedBotOrder" => {
            fields(data, &["order"])?;
            let items = data["order"]
                .as_array()
                .filter(|items| items.len() <= 200)
                .ok_or(INVALID)?;
            let mut order = Vec::with_capacity(items.len());
            let mut seen = HashSet::new();
            for entry in items {
                let id = text(entry, 256)?;
                if seen.insert(id) {
                    order.push(id);
                }
            }
            set_optional(
                store,
                "pinnedBotOrder",
                (!order.is_empty()).then(|| json!(order)),
            );
            return Ok(());
        }
        "createGroup" => {
            fields(data, &["handle", "name"])?;
            if groups.len() >= 100 {
                return Err(INVALID);
            }
            let id = random_uuid_v4()?;
            changed = Some(groups.len());
            groups.push(json!({"id":id,"name":group_name(&data["name"])?,"order":groups.len()}));
            if let Some(handle) = data.get("handle") {
                let index = authorize_project(handles, records, handle)?;
                let rows = store["projects"].as_array_mut().ok_or(FAILED)?;
                rows[index]["groupId"] = json!(id);
                move_project(rows, index, None)?;
            }
        }
        "renameGroup" | "deleteGroup" | "pinGroup" => {
            let id = group_id(&data["id"])?;
            let position = groups
                .iter()
                .position(|g| g["id"] == id)
                .ok_or("not_found")?;
            let group = &mut groups[position];
            match action {
                "renameGroup" => {
                    fields(data, &["id", "name"])?;
                    group["name"] = json!(group_name(&data["name"])?);
                    changed = Some(position);
                }
                "pinGroup" => {
                    fields(data, &["id", "pinned"])?;
                    let pinned = data["pinned"].as_bool().ok_or(INVALID)?;
                    if group["pinnedAt"].is_null() == pinned {
                        set_optional(group, "pinnedAt", pinned.then(|| json!(now)));
                        pin_entry(store, &format!("project-group:{id}"), pinned)?;
                    }
                    changed = Some(position);
                }
                _ => {
                    fields(data, &["id"])?;
                    groups.remove(position);
                    for row in store["projects"].as_array_mut().ok_or(FAILED)? {
                        if row["groupId"] == id {
                            forget(row, "groupId");
                        }
                    }
                    pin_entry(store, &format!("project-group:{id}"), false)?;
                    result["id"] = json!(id);
                }
            }
        }
        "reorderGroups" => {
            fields(data, &["ids"])?;
            let mut order = HashMap::new();
            for (pos, entry) in data["ids"]
                .as_array()
                .filter(|ids| (1..=100).contains(&ids.len()))
                .ok_or(INVALID)?
                .iter()
                .enumerate()
            {
                let id = group_id(entry)?;
                if order.insert(id, pos).is_some() {
                    return Err(INVALID);
                }
                if !groups.iter().any(|g| g["id"] == id) {
                    return Err("not_found");
                }
            }
            groups.sort_by_key(|g| {
                order
                    .get(g["id"].as_str().unwrap_or_default())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }
        _ => return Err(UNSUPPORTED),
    }
    for (i, group) in groups.iter_mut().enumerate() {
        group["order"] = json!(i);
    }
    if let Some(i) = changed {
        result["group"] = wire(&groups[i]);
    }
    set_optional(
        store,
        "projectGroups",
        (!groups.is_empty()).then(|| json!(groups)),
    );
    Ok(())
}

pub(super) fn wire(row: &Value) -> Value {
    json!({"id":row["id"], "name":row["name"], "order":row["order"]})
}
