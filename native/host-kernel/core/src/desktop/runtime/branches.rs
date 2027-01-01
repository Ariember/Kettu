//! Pi session trees are identified by the authenticated session id. Branch
//! actions never accept a path or a replacement transcript from the desktop.
use super::*;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

fn rpc(channel: &mut dyn Channel, tag: &str, mut message: Value) -> DriverResult<Value> {
    let id = format!("oinas-branch-{tag}");
    message["id"] = json!(id);
    channel.send(message)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        match channel.recv(deadline.saturating_duration_since(Instant::now()))? {
            Input::Message(mut msg) if msg["type"] == "response" && msg["id"] == id => {
                if msg["success"] != true {
                    return Err("request_failed");
                }
                return Ok(msg["data"].take());
            }
            Input::Message(_) => {}
            Input::Cancel => return Err("cancelled"),
            Input::Timeout => return Err("timeout"),
            _ => return Err("agent_unavailable"),
        }
    }
    Err("timeout")
}

fn identity(turn: &Turn, channel: &mut dyn Channel) -> DriverResult<()> {
    let expected = turn.resume.as_deref().ok_or("session_not_started")?;
    let state = rpc(channel, "state", json!({"type":"get_state"}))?;
    if state["sessionId"] != expected {
        return Err("conflict");
    }
    if state["isStreaming"] == true {
        return Err("session_busy");
    }
    Ok(())
}

fn entries(channel: &mut dyn Channel, tag: &str) -> DriverResult<Value> {
    let data = rpc(channel, tag, json!({"type":"get_entries"}))?;
    if data["entries"]
        .as_array()
        .is_none_or(|entries| entries.len() > 100_000)
    {
        return Err("request_failed");
    }
    Ok(data)
}

pub(super) fn navigate(
    turn: &Turn,
    channel: &mut dyn Channel,
    target: &str,
) -> DriverResult<Value> {
    identity(turn, channel)?;
    let tree = entries(channel, "before")?;
    if !tree["entries"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|v| v["id"] == target))
    {
        return Err("conflict");
    }
    if tree["leafId"] == target {
        return Ok(tree);
    }
    let out = rpc(
        channel,
        "move",
        json!({"type":"navigate_tree","targetId":target,"summarize":false}),
    )?;
    if out["cancelled"] == true {
        return Err("cancelled");
    }
    let tree = entries(channel, "after")?;
    if tree["leafId"] != target {
        return Err("conflict");
    }
    Ok(tree)
}

pub struct Branches {
    pub wire: Value,
    pub reduced: Vec<(String, String)>,
}

pub fn inspect(
    turn: &Turn,
    previous: Option<&str>,
    target: Option<&str>,
) -> DriverResult<Branches> {
    if turn.resume.is_none() || !pi::supports(turn) {
        return Err("operation_restricted");
    }
    let (_tx, rx) = std::sync::mpsc::channel();
    let mut tree = Value::Null;
    stdio::drive(turn, rx, &mut |_| Ok(()), |turn, channel| {
        tree = if let Some(id) = target {
            navigate(turn, channel, id)?
        } else {
            identity(turn, channel)?;
            entries(channel, "inspect")?
        };
        Ok(Outcome::Completed)
    })?;
    project(&tree, target.or(previous))
}

fn line(entry: &Value) -> Option<(&'static str, String)> {
    let msg = &entry["message"];
    let (role, value) = match entry["type"].as_str()? {
        "compaction" | "branch_summary" => ("summary", &entry["summary"]),
        "custom_message" if entry["display"] != false => ("assistant", &entry["content"]),
        "message" => match msg["role"].as_str()? {
            "user" => ("user", &msg["content"]),
            "assistant" => ("assistant", &msg["content"]),
            "branchSummary" | "compactionSummary" => ("summary", &msg["summary"]),
            _ => return None,
        },
        _ => return None,
    };
    let text = if let Some(s) = value.as_str() {
        s.to_owned()
    } else {
        value
            .as_array()?
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    (!text.trim().is_empty()).then_some((role, text))
}

fn project(tree: &Value, preferred: Option<&str>) -> DriverResult<Branches> {
    let rows = tree["entries"].as_array().ok_or("request_failed")?;
    let mut ids = HashMap::new();
    let mut labels = HashMap::new();
    let mut children = vec![Vec::new(); rows.len()];
    let mut roots = Vec::new();
    let mut parent = Vec::with_capacity(rows.len());
    for (n, v) in rows.iter().enumerate() {
        let id = v["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .ok_or("request_failed")?;
        if ids.insert(id, n).is_some() {
            return Err("conflict");
        }
        let previous = v["parentId"].as_str().and_then(|key| ids.get(key)).copied();
        if let Some(prev) = previous {
            if prev >= n {
                return Err("conflict");
            }
            children[prev].push(n);
        } else {
            roots.push(n);
        }
        parent.push(previous);
        if v["type"] == "label"
            && let Some(key) = v["targetId"].as_str()
        {
            labels.insert(
                key,
                v["label"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(80)
                    .collect::<String>(),
            );
        }
    }
    let leaf = preferred
        .and_then(|key| ids.get(key))
        .or_else(|| tree["leafId"].as_str().and_then(|id| ids.get(id)))
        .copied()
        .or_else(|| rows.len().checked_sub(1));
    let mut path = HashSet::new();
    let mut reduced = Vec::new();
    let mut cursor = leaf;
    while let Some(n) = cursor {
        path.insert(n);
        if let Some((role, body)) = line(&rows[n]) {
            reduced.push((role.to_owned(), body));
        }
        cursor = parent[n];
    }
    reduced.reverse();
    let mut nodes = Vec::new();
    let mut count = 0;
    let mut stack: Vec<_> = roots.into_iter().rev().map(|n| (n, 0usize)).collect();
    while let Some((mut n, depth)) = stack.pop() {
        let mut preview = None;
        let mut turns = 0;
        let mut label = None;
        loop {
            if let Some((role, body)) = line(&rows[n]) {
                if role == "user" {
                    turns += 1;
                }
                if preview.is_none() || role == "user" && turns == 1 {
                    preview = Some((
                        role,
                        body.trim()
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(120)
                            .collect::<String>(),
                    ));
                }
            }
            if let Some(value) = rows[n]["id"].as_str().and_then(|id| labels.get(id)) {
                label = Some(value);
            }
            if children[n].len() != 1 || Some(n) == leaf {
                break;
            }
            n = children[n][0];
        }
        let show = preview.is_some() || label.is_some();
        stack.extend(
            children[n]
                .iter()
                .rev()
                .map(|child| (*child, depth + usize::from(show))),
        );
        if !show {
            continue;
        }
        let (role, text) = preview.unwrap_or(("system", String::new()));
        let is_leaf = children[n].is_empty();
        if is_leaf {
            count += 1;
        }
        if nodes.len() < 200 {
            nodes.push(json!({"id":rows[n]["id"],"label":label,"preview":text,"previewRole":role,
                "timestamp":rows[n]["message"]["timestamp"].as_u64(),"turnCount":turns,"depth":depth.min(16),
                "isLeaf":is_leaf,"isCurrent":Some(n)==leaf,"onActivePath":path.contains(&n)}));
        }
    }
    Ok(Branches {
        wire: json!({"supported":true,"reason":nodes.is_empty().then_some("empty"),
        "activeLeafId":leaf.map(|n|&rows[n]["id"]),"branchCount":count,"hasBranches":count>1,
        "nodes":nodes}),
        reduced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn branch_selection_only_replays_ancestors() {
        let mut data = json!({"leafId":"b","entries":[
            {"id":"a","type":"message","message":{"role":"user","content":"question"}},
            {"id":"b","parentId":"a","type":"message","message":{"role":"assistant","content":"left"}},
            {"id":"c","parentId":"a","type":"message","message":{"role":"assistant","content":"right"}}
        ]});
        let tree = project(&data, Some("c")).unwrap();
        assert_eq!(tree.wire["branchCount"], 2);
        assert_eq!(tree.wire["nodes"][2]["isCurrent"], true);
        assert_eq!(
            tree.reduced,
            vec![
                ("user".to_owned(), "question".to_owned()),
                ("assistant".to_owned(), "right".to_owned())
            ]
        );
        data["entries"][1]["id"] = json!("a");
        assert!(project(&data, None).is_err());
    }
}
