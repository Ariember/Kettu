//! Pure-Rust workflow YAML AST editor matching `src/shared/workflow-ast.ts`
//! and `native/desktop/preview/live-workflows.ts` (`editAst`, `duplicate`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::format::{
    DEFAULT_SEND_BACK_LIMIT, MAX_SEND_BACK_LIMIT, MAX_WORKFLOW_DURATION_MINUTES,
    MAX_WORKFLOW_ROUNDS, MAX_WORKFLOW_STEPS, WORKFLOW_FORMAT_V2, WORKFLOW_NAME_CHARS,
    WorkflowOutcome, inspect_workflow_yaml, is_local_host_alias, is_valid_step_id,
};
use super::project::{
    MAX_DESC_CHARS, MAX_DISPLAY_CHARS, TASK_TEXT_CHARS, has_forbidden_control,
    has_forbidden_multiline, safe_display, slice_utf16,
};
use super::state::{STEP_HOST_CHARS, utf16_len};
use super::yaml::{YamlValue, parse_yaml_core};
use super::{assert_allowed_keys, handle_validate, parse_step_id, parse_yaml_text};

const STEP_PATCH_KEYS: &[&str] = &[
    "id",
    "name",
    "mode",
    "output",
    "prompt",
    "role",
    "host",
    "project",
    "hint",
    "youReview",
    "tools",
    "outcomes",
];
const META_PATCH_KEYS: &[&str] = &[
    "name",
    "shortName",
    "description",
    "when",
    "sendBackLimit",
    "maxRounds",
    "maxDurationMinutes",
];
const AST_OUTCOME_KEYS: &[&str] = &["name", "to", "end", "limit"];
const AST_TOOLS_KEYS: &[&str] = &["mcp", "skills"];

pub(super) fn build_copy_name(base_name: &str) -> String {
    let suffix = " (Copy)";
    let clean = safe_display(base_name, WORKFLOW_NAME_CHARS);
    let base = if clean.is_empty() {
        "Workflow"
    } else {
        clean.as_str()
    };
    let max_base = WORKFLOW_NAME_CHARS.saturating_sub(suffix.len()).max(1);
    let prefix = slice_utf16(base, max_base);
    format!("{}{suffix}", prefix.trim())
}

pub(super) fn patch_workflow_name(text: &str, new_name: &str) -> Result<String, &'static str> {
    let mut root = parse_root_map(text).ok_or("invalid_request")?;
    map_set(&mut root, "name", YamlValue::String(new_name.to_owned()));
    Ok(serialize_yaml_doc(&YamlValue::Map(root)))
}

struct ParsedStepPatch {
    id: Option<String>,
    name: Option<String>,
    mode: Option<String>,
    output: Option<String>,
    prompt: Option<String>,
    role: Option<String>,
    host: Option<String>,
    project: Option<String>,
    hint: Option<String>,
    you_review: Option<bool>,
    tools: Option<(Vec<String>, Vec<String>)>,
    outcomes: Option<Vec<WorkflowOutcome>>,
}

struct ParsedMetaPatch {
    name: Option<String>,
    short_name: Option<String>,
    description: Option<String>,
    when: Option<String>,
    send_back_limit: Option<i64>,
    max_rounds: Option<Option<i64>>,
    max_duration_minutes: Option<Option<i64>>,
}

pub(super) fn handle_edit_ast(obj: &Map<String, Value>) -> Result<Value, &'static str> {
    let text = parse_yaml_text(obj.get("text"))?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !matches!(
        op,
        "addStep"
            | "addParallelSplit"
            | "moveStep"
            | "removeStep"
            | "upgradeToV2"
            | "patchStep"
            | "patchMeta"
            | "connectSteps"
    ) {
        return Err("invalid_request");
    }

    let step_id = match obj.get("stepId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_step_id(Some(v))?),
    };
    let mode = match obj.get("mode") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if !matches!(s, "auto" | "input" | "collab" | "review") {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let direction = match obj.get("direction") {
        None => None,
        Some(v) => match v.as_i64() {
            Some(-1) => Some(-1_i8),
            Some(1) => Some(1_i8),
            _ => return Err("invalid_request"),
        },
    };
    let name = match obj.get("name") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            let trimmed = s.trim();
            if trimmed.is_empty()
                || has_forbidden_control(trimmed)
                || utf16_len(trimmed) > MAX_DISPLAY_CHARS
            {
                return Err("invalid_request");
            }
            Some(trimmed.to_owned())
        }
    };
    let target_node_id = match obj.get("targetNodeId") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if s == "end:done" || s == "end:dropped" {
                Some(s.to_owned())
            } else {
                Some(parse_step_id(Some(v))?)
            }
        }
    };
    let step_patch = match obj.get("stepPatch") {
        None => None,
        Some(v) => Some(parse_step_patch(v)?),
    };
    let meta_patch = match obj.get("metaPatch") {
        None => None,
        Some(v) => Some(parse_meta_patch(v)?),
    };

    if matches!(
        op,
        "addParallelSplit" | "moveStep" | "removeStep" | "patchStep" | "connectSteps"
    ) && step_id.is_none()
    {
        return Err("invalid_request");
    }
    if op == "moveStep" && direction.is_none() {
        return Err("invalid_request");
    }
    if op == "patchStep" && step_patch.is_none() {
        return Err("invalid_request");
    }
    if op == "patchMeta" && meta_patch.is_none() {
        return Err("invalid_request");
    }
    if op == "connectSteps" && target_node_id.is_none() {
        return Err("invalid_request");
    }

    let before = inspect_workflow_yaml(&text)?;
    let Some(before_view) = before.view else {
        let mut out = handle_validate(&text)?;
        if let Some(m) = out.as_object_mut() {
            m.insert("action".into(), json!("editAst"));
            m.insert("text".into(), Value::String(text));
            m.insert("changed".into(), Value::Bool(false));
            m.insert(
                "selectedStepId".into(),
                step_id.map_or(Value::Null, Value::String),
            );
        }
        return Ok(out);
    };
    if before.syntax_error.is_some() {
        let mut out = handle_validate(&text)?;
        if let Some(m) = out.as_object_mut() {
            m.insert("action".into(), json!("editAst"));
            m.insert("text".into(), Value::String(text));
            m.insert("changed".into(), Value::Bool(false));
            m.insert(
                "selectedStepId".into(),
                step_id.map_or(Value::Null, Value::String),
            );
        }
        return Ok(out);
    }

    let mut next_text = text.clone();
    let mut selected_step_id = step_id
        .clone()
        .or_else(|| before_view.steps.first().map(|s| s.id.clone()));

    match op {
        "addStep" => {
            let mode_str = mode.as_deref().unwrap_or("auto");
            let step_name = name.unwrap_or_else(|| match mode_str {
                "input" => "Human Input".to_owned(),
                "collab" => "Collaborate".to_owned(),
                _ => format!("Step {}", before_view.steps.len() + 1),
            });
            let (yaml, new_id) = add_step(&text, step_id.as_deref(), mode_str, &step_name);
            next_text = yaml;
            if let Some(id) = new_id {
                selected_step_id = Some(id);
            }
        }
        "addParallelSplit" => {
            let (yaml, new_id) = add_parallel_split(&text, step_id.as_deref().unwrap_or(""));
            next_text = yaml;
            if let Some(id) = new_id {
                selected_step_id = Some(id);
            }
        }
        "moveStep" => {
            let sid = step_id.as_deref().unwrap_or("");
            let dir = direction.unwrap_or(1);
            next_text = move_step_safe(&text, sid, dir);
            selected_step_id = Some(sid.to_owned());
        }
        "removeStep" => {
            if before_view.steps.len() > 1 {
                let sid = step_id.as_deref().unwrap_or("");
                next_text = remove_step(&text, sid);
                let after = inspect_workflow_yaml(&next_text)?;
                selected_step_id = after
                    .view
                    .and_then(|v| v.steps.first().map(|s| s.id.clone()));
            }
        }
        "upgradeToV2" => {
            next_text = upgrade_to_v2(&text);
        }
        "patchStep" => {
            let sid = step_id.as_deref().unwrap_or("");
            let patch = step_patch.as_ref().ok_or("invalid_request")?;
            let (yaml, next_id) = patch_step(&text, sid, patch);
            next_text = yaml;
            selected_step_id = Some(next_id);
        }
        "patchMeta" => {
            let patch = meta_patch.as_ref().ok_or("invalid_request")?;
            next_text = patch_meta(&text, patch);
        }
        "connectSteps" => {
            let sid = step_id.as_deref().unwrap_or("");
            let target = target_node_id.as_deref().unwrap_or("");
            next_text = connect_steps(&text, sid, target);
            selected_step_id = Some(sid.to_owned());
        }
        _ => return Err("invalid_request"),
    }

    let mut out = handle_validate(&next_text)?;
    if let Some(m) = out.as_object_mut() {
        m.insert("action".into(), json!("editAst"));
        m.insert("changed".into(), Value::Bool(next_text != text));
        m.insert("text".into(), Value::String(next_text));
        m.insert(
            "selectedStepId".into(),
            selected_step_id.map_or(Value::Null, Value::String),
        );
    }
    Ok(out)
}

fn parse_step_patch(val: &Value) -> Result<ParsedStepPatch, &'static str> {
    let obj = val.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(obj, STEP_PATCH_KEYS)?;

    let id = match obj.get("id") {
        None => None,
        Some(v) => Some(parse_step_id(Some(v))?),
    };
    let parse_ctrl_str = |key: &str, max: usize| -> Result<Option<String>, &'static str> {
        let Some(v) = obj.get(key) else {
            return Ok(None);
        };
        let s = v.as_str().ok_or("invalid_request")?;
        if has_forbidden_control(s) || utf16_len(s) > max {
            return Err("invalid_request");
        }
        Ok(Some(s.to_owned()))
    };
    let name = parse_ctrl_str("name", MAX_DISPLAY_CHARS)?;
    let mode = match obj.get("mode") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if !matches!(s, "auto" | "input" | "collab" | "review") {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let output = match obj.get("output") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if !matches!(s, "note" | "document") {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let prompt = match obj.get("prompt") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if has_forbidden_multiline(s) || utf16_len(s) > TASK_TEXT_CHARS {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let role = parse_ctrl_str("role", MAX_DISPLAY_CHARS)?;
    let host = parse_ctrl_str("host", STEP_HOST_CHARS)?;
    let project = parse_ctrl_str("project", MAX_DESC_CHARS)?;
    let hint = parse_ctrl_str("hint", MAX_DISPLAY_CHARS)?;
    let you_review = match obj.get("youReview") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
    };
    let tools = match obj.get("tools") {
        None => None,
        Some(v) => {
            let tobj = v.as_object().ok_or("invalid_request")?;
            assert_allowed_keys(tobj, AST_TOOLS_KEYS)?;
            let parse_tags = |raw: Option<&Value>| -> Result<Vec<String>, &'static str> {
                let Some(rv) = raw else {
                    return Ok(Vec::new());
                };
                let arr = rv.as_array().ok_or("invalid_request")?;
                if arr.len() > 32 {
                    return Err("invalid_request");
                }
                let mut out = Vec::new();
                for item in arr {
                    let s = item.as_str().ok_or("invalid_request")?;
                    if has_forbidden_control(s) {
                        return Err("invalid_request");
                    }
                    let trimmed = s.trim();
                    if trimmed.is_empty() || utf16_len(trimmed) > 120 {
                        return Err("invalid_request");
                    }
                    if !out.iter().any(|x| x == trimmed) {
                        out.push(trimmed.to_owned());
                    }
                }
                Ok(out)
            };
            Some((
                parse_tags(tobj.get("mcp"))?,
                parse_tags(tobj.get("skills"))?,
            ))
        }
    };
    let outcomes = match obj.get("outcomes") {
        None => None,
        Some(v) => {
            let arr = v.as_array().ok_or("invalid_request")?;
            if arr.is_empty() || arr.len() > 16 {
                return Err("invalid_request");
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let iobj = item.as_object().ok_or("invalid_request")?;
                assert_allowed_keys(iobj, AST_OUTCOME_KEYS)?;
                let oname = iobj
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if has_forbidden_control(oname) || oname.trim().is_empty() || utf16_len(oname) > 80
                {
                    return Err("invalid_request");
                }
                let to_arr = iobj
                    .get("to")
                    .and_then(Value::as_array)
                    .ok_or("invalid_request")?;
                if to_arr.len() > MAX_WORKFLOW_STEPS {
                    return Err("invalid_request");
                }
                let mut to = Vec::with_capacity(to_arr.len());
                for t in to_arr {
                    to.push(parse_step_id(Some(t))?);
                }
                let end = match iobj.get("end") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s == "done" || s == "dropped" => Some(s.clone()),
                    _ => return Err("invalid_request"),
                };
                let limit = match iobj.get("limit") {
                    None | Some(Value::Null) => None,
                    Some(lv) => {
                        let n = lv.as_i64().ok_or("invalid_request")?;
                        if !(1..=MAX_SEND_BACK_LIMIT).contains(&n) {
                            return Err("invalid_request");
                        }
                        Some(n)
                    }
                };
                out.push(WorkflowOutcome {
                    name: oname.trim().to_owned(),
                    to,
                    end,
                    limit,
                });
            }
            Some(out)
        }
    };

    Ok(ParsedStepPatch {
        id,
        name,
        mode,
        output,
        prompt,
        role,
        host,
        project,
        hint,
        you_review,
        tools,
        outcomes,
    })
}

fn parse_meta_patch(val: &Value) -> Result<ParsedMetaPatch, &'static str> {
    let obj = val.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(obj, META_PATCH_KEYS)?;

    let name = match obj.get("name") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if has_forbidden_control(s) || utf16_len(s) > WORKFLOW_NAME_CHARS {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let short_name = match obj.get("shortName") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if has_forbidden_control(s) || utf16_len(s) > 40 {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let description = match obj.get("description") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if has_forbidden_multiline(s) || utf16_len(s) > MAX_DESC_CHARS {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let when = match obj.get("when") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if has_forbidden_multiline(s) || utf16_len(s) > MAX_DESC_CHARS {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let send_back_limit = match obj.get("sendBackLimit") {
        None => None,
        Some(v) => {
            let n = v.as_i64().ok_or("invalid_request")?;
            if !(1..=MAX_SEND_BACK_LIMIT).contains(&n) {
                return Err("invalid_request");
            }
            Some(n)
        }
    };
    let max_rounds = match obj.get("maxRounds") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            let n = v.as_i64().ok_or("invalid_request")?;
            if !(1..=MAX_WORKFLOW_ROUNDS).contains(&n) {
                return Err("invalid_request");
            }
            Some(Some(n))
        }
    };
    let max_duration_minutes = match obj.get("maxDurationMinutes") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            let n = v.as_i64().ok_or("invalid_request")?;
            if !(1..=MAX_WORKFLOW_DURATION_MINUTES).contains(&n) {
                return Err("invalid_request");
            }
            Some(Some(n))
        }
    };

    Ok(ParsedMetaPatch {
        name,
        short_name,
        description,
        when,
        send_back_limit,
        max_rounds,
        max_duration_minutes,
    })
}

// ---------------------------------------------------------------------------
// YAML map manipulation helpers
// ---------------------------------------------------------------------------

type YamlEntries = Vec<(String, YamlValue)>;

fn parse_root_map(raw: &str) -> Option<YamlEntries> {
    let doc = parse_yaml_core(raw).ok()?;
    match doc.value {
        YamlValue::Map(entries) => Some(entries),
        _ => None,
    }
}

fn map_get<'a>(map: &'a [(String, YamlValue)], key: &str) -> Option<&'a YamlValue> {
    map.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn map_get_mut<'a>(map: &'a mut [(String, YamlValue)], key: &str) -> Option<&'a mut YamlValue> {
    map.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn map_set(map: &mut YamlEntries, key: &str, value: YamlValue) {
    if let Some((_, existing)) = map.iter_mut().find(|(k, _)| k == key) {
        *existing = value;
    } else {
        map.push((key.to_owned(), value));
    }
}

fn map_remove(map: &mut YamlEntries, key: &str) {
    map.retain(|(k, _)| k != key);
}

fn is_v2_root(root: &[(String, YamlValue)]) -> bool {
    map_get(root, "format").and_then(YamlValue::as_i64) == Some(WORKFLOW_FORMAT_V2)
}

fn get_or_create_child_map<'a>(parent: &'a mut YamlEntries, key: &str) -> &'a mut YamlEntries {
    let idx = parent.iter().position(|(k, _)| k == key);
    let idx = match idx {
        Some(i) => {
            if !matches!(parent[i].1, YamlValue::Map(_)) {
                parent[i].1 = YamlValue::Map(Vec::new());
            }
            i
        }
        None => {
            parent.push((key.to_owned(), YamlValue::Map(Vec::new())));
            parent.len() - 1
        }
    };
    match &mut parent[idx].1 {
        YamlValue::Map(entries) => entries,
        _ => unreachable!(),
    }
}

fn prune_empty_child_map(parent: &mut YamlEntries, key: &str) {
    if matches!(map_get(parent, key), Some(YamlValue::Map(m)) if m.is_empty()) {
        map_remove(parent, key);
    }
}

fn steps_seq_mut(root: &mut YamlEntries) -> Option<&mut Vec<YamlValue>> {
    match map_get_mut(root, "steps")? {
        YamlValue::Seq(items) => Some(items),
        _ => None,
    }
}

fn existing_step_ids(root: &[(String, YamlValue)]) -> Vec<String> {
    let Some(YamlValue::Seq(items)) = map_get(root, "steps") else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| {
            item.map_get("id")
                .and_then(YamlValue::as_str)
                .map(|s| s.trim().to_owned())
                .unwrap_or_default()
        })
        .collect()
}

fn unique_step_id(taken: &HashSet<String>, base: &str) -> String {
    if !taken.contains(base) {
        return base.to_owned();
    }
    for n in 2usize.. {
        let candidate = format!("{base}-{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}-next")
}

fn unique_outcome_name(existing: &[String], base: &str) -> String {
    let taken: HashSet<String> = existing
        .iter()
        .map(|n| n.trim().to_ascii_lowercase())
        .collect();
    if !taken.contains(&base.to_ascii_lowercase()) {
        return base.to_owned();
    }
    for n in 2usize.. {
        let candidate = format!("{base} {n}");
        if !taken.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{base} 2")
}

fn str_or_seq(val: Option<&YamlValue>) -> Vec<String> {
    match val {
        Some(YamlValue::String(s)) if !s.trim().is_empty() => vec![s.trim().to_owned()],
        Some(YamlValue::Seq(items)) => items
            .iter()
            .filter_map(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn read_outcomes(step_map: &[(String, YamlValue)], v2: bool) -> Vec<WorkflowOutcome> {
    let mut out = Vec::new();
    if v2 {
        if let Some(next) = map_get(step_map, "next") {
            if let Some(s) = next.as_str() {
                let t = s.trim();
                if t == "done" || t == "dropped" {
                    out.push(WorkflowOutcome {
                        name: "Done".to_owned(),
                        to: Vec::new(),
                        end: Some(t.to_owned()),
                        limit: None,
                    });
                } else if !t.is_empty() {
                    out.push(WorkflowOutcome {
                        name: "Done".to_owned(),
                        to: vec![t.to_owned()],
                        end: None,
                        limit: None,
                    });
                }
            } else {
                let targets = str_or_seq(Some(next));
                if !targets.is_empty() {
                    out.push(WorkflowOutcome {
                        name: "Done".to_owned(),
                        to: targets,
                        end: None,
                        limit: None,
                    });
                }
            }
            return out;
        }
        if let Some(YamlValue::Seq(branches)) = map_get(step_map, "branches") {
            for b in branches {
                let Some(bmap) = b.as_map() else { continue };
                let label = map_get(bmap, "label")
                    .or_else(|| map_get(bmap, "name"))
                    .and_then(YamlValue::as_str)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_else(|| "Done".to_owned());
                let to = str_or_seq(map_get(bmap, "to"));
                let end = map_get(bmap, "end")
                    .and_then(YamlValue::as_str)
                    .filter(|e| *e == "done" || *e == "dropped")
                    .map(ToOwned::to_owned);
                let limit = map_get(bmap, "limit").and_then(YamlValue::as_i64);
                out.push(WorkflowOutcome {
                    name: label,
                    to,
                    end,
                    limit,
                });
            }
        }
    } else if let Some(YamlValue::Seq(outcomes)) = map_get(step_map, "outcomes") {
        for o in outcomes {
            let Some(omap) = o.as_map() else { continue };
            let name = map_get(omap, "name")
                .and_then(YamlValue::as_str)
                .map(|s| s.trim().to_owned())
                .unwrap_or_else(|| "Done".to_owned());
            let to = str_or_seq(map_get(omap, "to"));
            let end = map_get(omap, "end")
                .and_then(YamlValue::as_str)
                .filter(|e| *e == "done" || *e == "dropped")
                .map(ToOwned::to_owned);
            let limit = map_get(omap, "limit").and_then(YamlValue::as_i64);
            out.push(WorkflowOutcome {
                name,
                to,
                end,
                limit,
            });
        }
    }
    out
}

fn build_outcome_map(outcome: &WorkflowOutcome, label_key: &str) -> YamlValue {
    let mut entries: YamlEntries = Vec::new();
    entries.push((
        label_key.to_owned(),
        YamlValue::String(outcome.name.clone()),
    ));
    if let Some(ref end) = outcome.end {
        entries.push(("end".to_owned(), YamlValue::String(end.clone())));
    } else {
        let targets: Vec<String> = outcome
            .to
            .iter()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        if targets.len() == 1 {
            entries.push(("to".to_owned(), YamlValue::String(targets[0].clone())));
        } else if targets.len() > 1 {
            entries.push((
                "to".to_owned(),
                YamlValue::Seq(targets.into_iter().map(YamlValue::String).collect()),
            ));
        }
        if let Some(limit) = outcome.limit
            && limit >= 1
        {
            entries.push(("limit".to_owned(), YamlValue::Int(limit)));
        }
    }
    YamlValue::Map(entries)
}

fn write_outcomes(step_map: &mut YamlEntries, outcomes: &[WorkflowOutcome], v2: bool) {
    if v2 {
        map_remove(step_map, "outcomes");
        let single = (outcomes.len() == 1).then(|| &outcomes[0]);
        let can_use_next = single.is_some_and(|o| {
            o.limit.is_none()
                && (o.end.is_some() || !o.to.is_empty())
                && (o.name.trim().is_empty() || o.name.trim().eq_ignore_ascii_case("done"))
        });
        if let Some(o) = single
            && can_use_next
        {
            map_remove(step_map, "branches");
            if let Some(ref end) = o.end {
                map_set(step_map, "next", YamlValue::String(end.clone()));
            } else {
                let targets: Vec<String> =
                    o.to.iter()
                        .map(|t| t.trim().to_owned())
                        .filter(|t| !t.is_empty())
                        .collect();
                if targets.len() == 1 && targets[0] != "done" && targets[0] != "dropped" {
                    map_set(step_map, "next", YamlValue::String(targets[0].clone()));
                } else {
                    map_set(
                        step_map,
                        "next",
                        YamlValue::Seq(targets.into_iter().map(YamlValue::String).collect()),
                    );
                }
            }
            return;
        }
        map_remove(step_map, "next");
        let branches: Vec<YamlValue> = outcomes
            .iter()
            .map(|o| build_outcome_map(o, "label"))
            .collect();
        map_set(step_map, "branches", YamlValue::Seq(branches));
    } else {
        let items: Vec<YamlValue> = outcomes
            .iter()
            .map(|o| build_outcome_map(o, "name"))
            .collect();
        map_set(step_map, "outcomes", YamlValue::Seq(items));
    }
}

fn make_new_step_map(
    id: &str,
    name: &str,
    mode: &str,
    prompt: &str,
    outcomes: &[WorkflowOutcome],
    v2: bool,
) -> YamlValue {
    let mut m: YamlEntries = Vec::new();
    m.push(("id".to_owned(), YamlValue::String(id.to_owned())));
    m.push(("name".to_owned(), YamlValue::String(name.to_owned())));
    if v2 {
        if mode != "auto" {
            m.push(("mode".to_owned(), YamlValue::String(mode.to_owned())));
        }
        if mode == "review" {
            m.push((
                "output".to_owned(),
                YamlValue::String("document".to_owned()),
            ));
        }
        m.push(("prompt".to_owned(), YamlValue::String(prompt.to_owned())));
        if mode == "input" {
            m.push((
                "input".to_owned(),
                YamlValue::Map(vec![
                    ("allow_attachments".to_owned(), YamlValue::Bool(true)),
                    ("required".to_owned(), YamlValue::Bool(true)),
                ]),
            ));
        }
        write_outcomes(&mut m, outcomes, true);
    } else {
        if mode == "input" {
            m.push(("by".to_owned(), YamlValue::String("you".to_owned())));
        } else {
            if mode == "review" {
                m.push((
                    "hand_in".to_owned(),
                    YamlValue::String("document".to_owned()),
                ));
                m.push(("you_review".to_owned(), YamlValue::Bool(true)));
            }
            if mode == "collab" {
                m.push(("interactive".to_owned(), YamlValue::Bool(true)));
            }
        }
        m.push(("prompt".to_owned(), YamlValue::String(prompt.to_owned())));
        write_outcomes(&mut m, outcomes, false);
    }
    YamlValue::Map(m)
}

fn remove_review_of_target(step_map: &mut YamlEntries, target_id: &str) {
    let clean_on = |target: &mut YamlEntries| {
        let current = str_or_seq(map_get(target, "review_of"));
        if current.iter().any(|id| id == target_id) {
            let kept: Vec<YamlValue> = current
                .into_iter()
                .filter(|id| id != target_id)
                .map(YamlValue::String)
                .collect();
            if kept.is_empty() {
                map_remove(target, "review_of");
            } else {
                map_set(target, "review_of", YamlValue::Seq(kept));
            }
        }
    };
    clean_on(step_map);
    if let Some(YamlValue::Map(opts)) = map_get_mut(step_map, "options") {
        clean_on(opts);
    }
    prune_empty_child_map(step_map, "options");
}

fn replace_id_in_val(val: &mut YamlValue, old_id: &str, new_id: &str, skip_scalar: bool) {
    match val {
        YamlValue::String(s) if !skip_scalar && s == old_id => {
            *s = new_id.to_owned();
        }
        YamlValue::Seq(items) => {
            for item in items {
                if let YamlValue::String(s) = item
                    && s == old_id
                {
                    *s = new_id.to_owned();
                }
            }
        }
        _ => {}
    }
}

fn rename_step_references(root: &mut YamlEntries, old_id: &str, new_id: &str) {
    let is_terminal = old_id == "done" || old_id == "dropped";
    if let Some(steps) = steps_seq_mut(root) {
        for item in steps.iter_mut() {
            let YamlValue::Map(sm) = item else { continue };
            if let Some(v) = map_get_mut(sm, "review_of") {
                replace_id_in_val(v, old_id, new_id, false);
            }
            if let Some(YamlValue::Map(opts)) = map_get_mut(sm, "options")
                && let Some(v) = map_get_mut(opts, "review_of")
            {
                replace_id_in_val(v, old_id, new_id, false);
            }
            if let Some(v) = map_get_mut(sm, "next") {
                replace_id_in_val(v, old_id, new_id, is_terminal);
            }
            for key in ["outcomes", "branches"] {
                if let Some(YamlValue::Seq(list)) = map_get_mut(sm, key) {
                    for out in list.iter_mut() {
                        if let YamlValue::Map(om) = out
                            && let Some(v) = map_get_mut(om, "to")
                        {
                            replace_id_in_val(v, old_id, new_id, false);
                        }
                    }
                }
            }
        }
    }
    if let Some(YamlValue::Map(locales)) = map_get_mut(root, "locales") {
        for (_, lang_val) in locales.iter_mut() {
            let YamlValue::Map(lang_map) = lang_val else {
                continue;
            };
            for section in ["steps", "prefixes", "outcomes", "branches"] {
                if let Some(YamlValue::Map(sec)) = map_get_mut(lang_map, section) {
                    for (k, _) in sec.iter_mut() {
                        if k == old_id {
                            *k = new_id.to_owned();
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// AST Operations (matching src/shared/workflow-ast.ts)
// ---------------------------------------------------------------------------

fn add_step(
    raw: &str,
    after_step_id: Option<&str>,
    mode: &str,
    name: &str,
) -> (String, Option<String>) {
    let Some(mut root) = parse_root_map(raw) else {
        return (raw.to_owned(), None);
    };
    let v2 = is_v2_root(&root);
    let ids = existing_step_ids(&root);
    let taken: HashSet<String> = ids.iter().cloned().collect();
    let new_id = unique_step_id(&taken, if mode == "input" { "input" } else { "step" });
    let anchor_idx = after_step_id
        .and_then(|aid| ids.iter().position(|id| id == aid))
        .or_else(|| ids.len().checked_sub(1));

    let mut inherited_to: Vec<String> = Vec::new();
    let mut inherited_end: Option<String> = Some("done".to_owned());
    let anchor_id = anchor_idx.and_then(|i| ids.get(i).cloned());

    let Some(steps) = steps_seq_mut(&mut root) else {
        return (raw.to_owned(), None);
    };
    let insert_at = anchor_idx.map_or(steps.len(), |i| i + 1);

    if let Some(ai) = anchor_idx
        && let Some(YamlValue::Map(anchor_map)) = steps.get_mut(ai)
    {
        let mut anchor_outcomes = read_outcomes(anchor_map, v2);
        let candidate_idx = anchor_outcomes.iter().position(|o| {
            if o.end.as_deref() == Some("done") {
                return true;
            }
            o.to.len() == 1
                && ids
                    .iter()
                    .position(|id| id == &o.to[0])
                    .is_some_and(|pos| pos > ai)
        });
        if let Some(ci) = candidate_idx {
            let prev = anchor_outcomes[ci].clone();
            inherited_to = prev.to;
            inherited_end = prev.end;
            anchor_outcomes[ci] = WorkflowOutcome {
                name: prev.name,
                to: vec![new_id.clone()],
                end: None,
                limit: None,
            };
            write_outcomes(anchor_map, &anchor_outcomes, v2);
        }
    }

    let mut outcomes = vec![WorkflowOutcome {
        name: if !v2 && mode == "input" {
            "Approve".to_owned()
        } else {
            "Done".to_owned()
        },
        to: inherited_to.clone(),
        end: if !inherited_to.is_empty() {
            None
        } else {
            inherited_end.or_else(|| Some("done".to_owned()))
        },
        limit: None,
    }];
    if !v2 && mode == "input" {
        if let Some(aid) = anchor_id {
            outcomes.push(WorkflowOutcome {
                name: "Revise".to_owned(),
                to: vec![aid],
                end: None,
                limit: None,
            });
        } else {
            outcomes.push(WorkflowOutcome {
                name: "Drop".to_owned(),
                to: Vec::new(),
                end: Some("dropped".to_owned()),
                limit: None,
            });
        }
    }

    let prompt = if mode == "input" {
        "Provide details, files, or choices to continue."
    } else {
        "Complete this stage and report the verified result."
    };
    let step_val = make_new_step_map(&new_id, name, mode, prompt, &outcomes, v2);
    steps.insert(insert_at, step_val);
    (serialize_yaml_doc(&YamlValue::Map(root)), Some(new_id))
}

fn add_parallel_split(raw: &str, from_step_id: &str) -> (String, Option<String>) {
    let Some(mut root) = parse_root_map(raw) else {
        return (raw.to_owned(), None);
    };
    let v2 = is_v2_root(&root);
    let ids = existing_step_ids(&root);
    let Some(from_idx) = ids.iter().position(|id| id == from_step_id) else {
        return (raw.to_owned(), None);
    };
    let Some(steps) = steps_seq_mut(&mut root) else {
        return (raw.to_owned(), None);
    };
    let Some(YamlValue::Map(from_map)) = steps.get(from_idx) else {
        return (raw.to_owned(), None);
    };
    let mut from_outcomes = read_outcomes(from_map, v2);
    let Some(primary_idx) = from_outcomes.iter().position(|o| {
        if o.end.as_deref() == Some("done") {
            return true;
        }
        !o.to.is_empty()
            && o.to.iter().all(|t| {
                ids.iter()
                    .position(|id| id == t)
                    .is_some_and(|pos| pos > from_idx)
            })
    }) else {
        return (raw.to_owned(), None);
    };
    let primary = from_outcomes[primary_idx].clone();
    let mut taken: HashSet<String> = ids.iter().cloned().collect();
    let branch_prompt = "Execute this parallel branch independently and commit before reporting.";

    if !primary.to.is_empty() {
        let sibling_id = &primary.to[0];
        let mut join_to: Vec<String> = Vec::new();
        let mut join_end: Option<String> = Some("done".to_owned());
        if let Some(sib_idx) = ids.iter().position(|id| id == sibling_id)
            && let Some(YamlValue::Map(sib_map)) = steps.get(sib_idx)
        {
            let sib_outcomes = read_outcomes(sib_map, v2);
            if let Some(sib_fwd) = sib_outcomes.iter().find(|t| {
                t.end.as_deref() == Some("done")
                    || (!t.to.is_empty()
                        && t.to.iter().all(|x| {
                            ids.iter()
                                .position(|id| id == x)
                                .is_some_and(|pos| pos > sib_idx)
                        }))
            }) {
                join_to = sib_fwd.to.clone();
                join_end = sib_fwd.end.clone();
            }
        }
        let new_id = unique_step_id(&taken, "branch");
        let last_sib_idx = primary
            .to
            .iter()
            .filter_map(|t| ids.iter().position(|id| id == t))
            .max()
            .unwrap_or(from_idx);
        let insert_at = (from_idx + 1).max(last_sib_idx + 1);

        let mut next_to = primary.to.clone();
        next_to.push(new_id.clone());
        from_outcomes[primary_idx] = WorkflowOutcome {
            name: primary.name,
            to: next_to,
            end: None,
            limit: None,
        };
        if let Some(YamlValue::Map(from_map_mut)) = steps.get_mut(from_idx) {
            write_outcomes(from_map_mut, &from_outcomes, v2);
        }
        let branch_outcomes = vec![WorkflowOutcome {
            name: "Done".to_owned(),
            to: join_to.clone(),
            end: if !join_to.is_empty() {
                None
            } else {
                join_end.or_else(|| Some("done".to_owned()))
            },
            limit: None,
        }];
        let branch_val = make_new_step_map(
            &new_id,
            &format!("Parallel branch {}", primary.to.len() + 1),
            "auto",
            branch_prompt,
            &branch_outcomes,
            v2,
        );
        steps.insert(insert_at, branch_val);
        return (serialize_yaml_doc(&YamlValue::Map(root)), Some(new_id));
    }

    let id_a = unique_step_id(&taken, "branch");
    taken.insert(id_a.clone());
    let id_b = unique_step_id(&taken, "branch");
    let end_kind = primary.end.unwrap_or_else(|| "done".to_owned());
    from_outcomes[primary_idx] = WorkflowOutcome {
        name: primary.name,
        to: vec![id_a.clone(), id_b.clone()],
        end: None,
        limit: None,
    };
    if let Some(YamlValue::Map(from_map_mut)) = steps.get_mut(from_idx) {
        write_outcomes(from_map_mut, &from_outcomes, v2);
    }
    let end_out = vec![WorkflowOutcome {
        name: "Done".to_owned(),
        to: Vec::new(),
        end: Some(end_kind),
        limit: None,
    }];
    let branch_a = make_new_step_map(&id_a, "Parallel A", "auto", branch_prompt, &end_out, v2);
    let branch_b = make_new_step_map(&id_b, "Parallel B", "auto", branch_prompt, &end_out, v2);
    steps.insert(from_idx + 1, branch_b);
    steps.insert(from_idx + 1, branch_a);
    (serialize_yaml_doc(&YamlValue::Map(root)), Some(id_a))
}

fn remove_step(raw: &str, step_id: &str) -> String {
    let Some(mut root) = parse_root_map(raw) else {
        return raw.to_owned();
    };
    let v2 = is_v2_root(&root);
    let ids = existing_step_ids(&root);
    let Some(idx) = ids.iter().position(|id| id == step_id) else {
        return raw.to_owned();
    };
    let Some(steps) = steps_seq_mut(&mut root) else {
        return raw.to_owned();
    };
    if steps.len() <= 1 {
        return raw.to_owned();
    }

    let mut bridge_to: Vec<String> = Vec::new();
    let mut bridge_end: Option<String> = Some("done".to_owned());
    if let Some(YamlValue::Map(removed_map)) = steps.get(idx) {
        let removed_outcomes = read_outcomes(removed_map, v2);
        if let Some(fwd) = removed_outcomes.iter().find(|t| {
            t.end.is_some()
                || t.to.iter().any(|x| {
                    ids.iter()
                        .position(|id| id == x)
                        .is_some_and(|pos| pos > idx)
                })
        }) {
            bridge_to = fwd
                .to
                .iter()
                .filter(|x| x.as_str() != step_id)
                .cloned()
                .collect();
            bridge_end = fwd.end.clone();
        }
    }

    steps.remove(idx);

    for item in steps.iter_mut() {
        let YamlValue::Map(smap) = item else { continue };
        remove_review_of_target(smap, step_id);
        let outcomes = read_outcomes(smap, v2);
        if outcomes.iter().any(|o| o.to.iter().any(|t| t == step_id)) {
            let from_id = map_get(smap, "id")
                .and_then(YamlValue::as_str)
                .unwrap_or("");
            let from_idx = ids.iter().position(|id| id == from_id).unwrap_or(0);
            let was_back = from_idx >= idx;
            let mut next_outcomes = Vec::new();
            for out in &outcomes {
                if !out.to.iter().any(|t| t == step_id) {
                    next_outcomes.push(out.clone());
                    continue;
                }
                let remaining: Vec<String> = out
                    .to
                    .iter()
                    .filter(|t| t.as_str() != step_id)
                    .cloned()
                    .collect();
                if !remaining.is_empty() {
                    next_outcomes.push(WorkflowOutcome {
                        to: remaining,
                        ..out.clone()
                    });
                } else if was_back && outcomes.len() > 1 {
                    continue;
                } else if !bridge_to.is_empty() {
                    next_outcomes.push(WorkflowOutcome {
                        name: out.name.clone(),
                        to: bridge_to.clone(),
                        end: None,
                        limit: None,
                    });
                } else {
                    next_outcomes.push(WorkflowOutcome {
                        name: out.name.clone(),
                        to: Vec::new(),
                        end: bridge_end.clone().or_else(|| Some("done".to_owned())),
                        limit: None,
                    });
                }
            }
            write_outcomes(smap, &next_outcomes, v2);
        }
    }

    if let Some(YamlValue::Map(locales)) = map_get_mut(&mut root, "locales") {
        for (_, lang_val) in locales.iter_mut() {
            let YamlValue::Map(lang_map) = lang_val else {
                continue;
            };
            for section in ["steps", "prefixes", "outcomes", "branches"] {
                if let Some(YamlValue::Map(sec)) = map_get_mut(lang_map, section) {
                    map_remove(sec, step_id);
                }
            }
        }
    }

    serialize_yaml_doc(&YamlValue::Map(root))
}

fn swap_step_raw(raw: &str, step_id: &str, dir: i8) -> String {
    let Some(mut root) = parse_root_map(raw) else {
        return raw.to_owned();
    };
    let v2 = is_v2_root(&root);
    let ids = existing_step_ids(&root);
    let Some(from) = ids.iter().position(|id| id == step_id) else {
        return raw.to_owned();
    };
    let next_idx_isize = from as isize + dir as isize;
    if next_idx_isize < 0 || next_idx_isize as usize >= ids.len() {
        return raw.to_owned();
    }
    let next_idx = next_idx_isize as usize;
    let lo = from.min(next_idx);
    let hi = lo + 1;
    let id_a = ids[lo].clone();
    let id_b = ids[hi].clone();

    let Some(steps) = steps_seq_mut(&mut root) else {
        return raw.to_owned();
    };

    let (outcomes_a, outcomes_b, need_multi_b) = {
        let oa = match steps.get(lo) {
            Some(YamlValue::Map(m)) => read_outcomes(m, v2),
            _ => Vec::new(),
        };
        let (ob, multi) = match steps.get(hi) {
            Some(YamlValue::Map(m)) => {
                let multi = !v2
                    && (map_get(m, "by").and_then(YamlValue::as_str) == Some("you")
                        || map_get(m, "hand_in").and_then(YamlValue::as_str) == Some("outcome"));
                (read_outcomes(m, v2), multi)
            }
            _ => (Vec::new(), false),
        };
        (oa, ob, multi)
    };

    let direct_out_a = outcomes_a
        .iter()
        .position(|t| t.end.is_none() && t.to.len() == 1 && t.to[0] == id_b);

    if let Some(direct_idx) = direct_out_a {
        let primary_b = outcomes_b
            .iter()
            .position(|t| {
                t.end.as_deref() == Some("done")
                    || (!t.to.is_empty()
                        && t.to.iter().all(|x| {
                            ids.iter()
                                .position(|id| id == x)
                                .is_some_and(|pos| pos > hi)
                        }))
            })
            .or_else(|| outcomes_b.iter().position(|t| t.end.is_some()));

        let orig_b = primary_b
            .map(|i| outcomes_b[i].clone())
            .unwrap_or(WorkflowOutcome {
                name: "Done".to_owned(),
                to: Vec::new(),
                end: Some("done".to_owned()),
                limit: None,
            });
        let inherited_to: Vec<String> = orig_b
            .to
            .iter()
            .filter(|t| t.as_str() != id_a && t.as_str() != id_b)
            .cloned()
            .collect();
        let inherited_end = if !inherited_to.is_empty() {
            None
        } else {
            orig_b.end.or_else(|| Some("done".to_owned()))
        };

        // 1. Retarget upstream forward edges pointing to A -> B.
        for item in steps.iter_mut().take(lo) {
            let YamlValue::Map(sm) = item else { continue };
            let up = read_outcomes(sm, v2);
            let mut dirty = false;
            let updated: Vec<WorkflowOutcome> = up
                .into_iter()
                .map(|mut out| {
                    if out.end.is_none() && out.to.iter().any(|t| t == &id_a) {
                        dirty = true;
                        let mut next = Vec::new();
                        for t in out.to {
                            let mapped = if t == id_a { id_b.clone() } else { t };
                            if !next.contains(&mapped) {
                                next.push(mapped);
                            }
                        }
                        out.to = next;
                    }
                    out
                })
                .collect();
            if dirty {
                write_outcomes(sm, &updated, v2);
            }
        }

        // 2. Retarget B's primary forward exit -> A, and clean redundant back-edge to A.
        let prev_upstream = (lo > 0).then(|| ids[lo - 1].clone());
        let mut next_b = Vec::new();
        for (i, out) in outcomes_b.iter().enumerate() {
            if Some(i) == primary_b {
                next_b.push(WorkflowOutcome {
                    name: out.name.clone(),
                    to: vec![id_a.clone()],
                    end: None,
                    limit: None,
                });
                continue;
            }
            if out.end.is_none() && out.to.len() == 1 && out.to[0] == id_a {
                if let Some(ref prev_id) = prev_upstream {
                    next_b.push(WorkflowOutcome {
                        to: vec![prev_id.clone()],
                        ..out.clone()
                    });
                } else if need_multi_b {
                    next_b.push(WorkflowOutcome {
                        name: out.name.clone(),
                        to: Vec::new(),
                        end: Some("dropped".to_owned()),
                        limit: None,
                    });
                }
                continue;
            }
            next_b.push(out.clone());
        }
        if let Some(YamlValue::Map(map_b)) = steps.get_mut(hi) {
            write_outcomes(map_b, &next_b, v2);
            remove_review_of_target(map_b, &id_a);
        }

        // 3. A inherits B's downstream targets.
        let mut next_a = outcomes_a;
        next_a[direct_idx] = if !inherited_to.is_empty() {
            WorkflowOutcome {
                name: next_a[direct_idx].name.clone(),
                to: inherited_to,
                end: None,
                limit: None,
            }
        } else {
            WorkflowOutcome {
                name: next_a[direct_idx].name.clone(),
                to: Vec::new(),
                end: inherited_end.or_else(|| Some("done".to_owned())),
                limit: None,
            }
        };
        if let Some(YamlValue::Map(map_a)) = steps.get_mut(lo) {
            write_outcomes(map_a, &next_a, v2);
        }
    }

    let moved = steps.remove(from);
    steps.insert(next_idx, moved);
    serialize_yaml_doc(&YamlValue::Map(root))
}

fn move_step_safe(raw: &str, step_id: &str, dir: i8) -> String {
    let candidate = swap_step_raw(raw, step_id, dir);
    if candidate == raw {
        return raw.to_owned();
    }
    let Ok(before) = inspect_workflow_yaml(raw) else {
        return raw.to_owned();
    };
    let Ok(after) = inspect_workflow_yaml(&candidate) else {
        return raw.to_owned();
    };
    let (Some(bv), Some(av)) = (before.view, after.view) else {
        return raw.to_owned();
    };
    let Some(from) = bv.steps.iter().position(|s| s.id == step_id) else {
        return raw.to_owned();
    };
    let target = (from as isize + dir as isize) as usize;
    let key_of = |at: &str, msg: &str, moved: bool| -> String {
        if let Some(rest) = at.strip_prefix("steps[")
            && let Some((num_str, tail)) = rest.split_once(']')
            && let Ok(idx) = num_str.parse::<usize>()
        {
            let old = if !moved {
                idx
            } else if idx == from {
                target
            } else if idx == target {
                from
            } else {
                idx
            };
            return format!("{old}{tail}\n{msg}");
        }
        format!("{at}\n{msg}")
    };
    let mut known: HashMap<String, usize> = HashMap::new();
    for p in &bv.problems {
        *known.entry(key_of(&p.at, &p.message, false)).or_insert(0) += 1;
    }
    for p in &av.problems {
        if p.at.starts_with("steps[") && p.at.ends_with("].id") {
            continue;
        }
        let k = key_of(&p.at, &p.message, true);
        match known.get_mut(&k) {
            Some(c) if *c > 0 => *c -= 1,
            _ => return raw.to_owned(),
        }
    }
    candidate
}

fn patch_step(raw: &str, step_id: &str, patch: &ParsedStepPatch) -> (String, String) {
    let Some(mut root) = parse_root_map(raw) else {
        return (raw.to_owned(), step_id.to_owned());
    };
    let v2 = is_v2_root(&root);
    let ids = existing_step_ids(&root);
    let Some(idx) = ids.iter().position(|id| id == step_id) else {
        return (raw.to_owned(), step_id.to_owned());
    };

    let mut next_id = step_id.to_owned();
    let mut renamed: Option<(String, String)> = None;
    if let Some(ref candidate) = patch.id {
        let c = candidate.trim();
        if c != step_id && is_valid_step_id(c) && !ids.iter().any(|existing| existing == c) {
            next_id = c.to_owned();
            renamed = Some((step_id.to_owned(), next_id.clone()));
        }
    }

    if let Some(steps) = steps_seq_mut(&mut root)
        && let Some(YamlValue::Map(smap)) = steps.get_mut(idx)
    {
        if renamed.is_some() {
            map_set(smap, "id", YamlValue::String(next_id.clone()));
        }
        if let Some(ref n) = patch.name {
            map_set(smap, "name", YamlValue::String(n.clone()));
        }
        if let Some(ref p) = patch.prompt {
            map_set(smap, "prompt", YamlValue::String(p.clone()));
        }

        if v2 {
            let cur_mode = map_get(smap, "mode")
                .and_then(YamlValue::as_str)
                .unwrap_or("auto")
                .to_owned();
            let eff_mode = if let Some(ref m) = patch.mode {
                if m == "auto" {
                    map_remove(smap, "mode");
                } else {
                    map_set(smap, "mode", YamlValue::String(m.clone()));
                }
                if m == "input" {
                    map_remove(smap, "output");
                    map_remove(smap, "options");
                }
                m.clone()
            } else if let Some(yr) = patch.you_review {
                if yr && cur_mode != "input" {
                    map_set(smap, "mode", YamlValue::String("review".to_owned()));
                    "review".to_owned()
                } else if !yr && cur_mode == "review" {
                    map_remove(smap, "mode");
                    "auto".to_owned()
                } else {
                    cur_mode
                }
            } else {
                cur_mode
            };

            if let Some(ref o) = patch.output
                && eff_mode != "input"
            {
                if o == "document" {
                    map_set(smap, "output", YamlValue::String("document".to_owned()));
                } else {
                    map_remove(smap, "output");
                }
            }

            if eff_mode != "input" {
                if let Some(ref r) = patch.role {
                    let opts = get_or_create_child_map(smap, "options");
                    if r.trim().is_empty() {
                        map_remove(opts, "role");
                    } else {
                        map_set(opts, "role", YamlValue::String(r.trim().to_owned()));
                    }
                    prune_empty_child_map(smap, "options");
                }
                if let Some(ref h) = patch.host {
                    let opts = get_or_create_child_map(smap, "options");
                    if h.trim().is_empty() || is_local_host_alias(Some(h)) {
                        map_remove(opts, "host");
                        map_remove(opts, "project");
                    } else {
                        map_set(opts, "host", YamlValue::String(h.trim().to_owned()));
                    }
                    prune_empty_child_map(smap, "options");
                }
                if let Some(ref proj) = patch.project {
                    let opts = get_or_create_child_map(smap, "options");
                    if proj.trim().is_empty() {
                        map_remove(opts, "project");
                    } else {
                        map_set(opts, "project", YamlValue::String(proj.trim().to_owned()));
                    }
                    prune_empty_child_map(smap, "options");
                }
                if let Some(ref hint) = patch.hint {
                    let opts = get_or_create_child_map(smap, "options");
                    if hint.trim().is_empty() {
                        map_remove(opts, "model_hint");
                    } else {
                        map_set(
                            opts,
                            "model_hint",
                            YamlValue::String(hint.trim().to_owned()),
                        );
                    }
                    prune_empty_child_map(smap, "options");
                }
                if let Some((ref mcp, ref skills)) = patch.tools {
                    let opts = get_or_create_child_map(smap, "options");
                    if mcp.is_empty() && skills.is_empty() {
                        map_remove(opts, "tools");
                    } else {
                        let tmap = get_or_create_child_map(opts, "tools");
                        if mcp.is_empty() {
                            map_remove(tmap, "mcp");
                        } else {
                            map_set(
                                tmap,
                                "mcp",
                                YamlValue::Seq(
                                    mcp.iter().cloned().map(YamlValue::String).collect(),
                                ),
                            );
                        }
                        if skills.is_empty() {
                            map_remove(tmap, "skills");
                        } else {
                            map_set(
                                tmap,
                                "skills",
                                YamlValue::Seq(
                                    skills.iter().cloned().map(YamlValue::String).collect(),
                                ),
                            );
                        }
                    }
                    prune_empty_child_map(smap, "options");
                }
            }
        } else {
            if let Some(ref m) = patch.mode {
                match m.as_str() {
                    "input" => {
                        map_set(smap, "by", YamlValue::String("you".to_owned()));
                        map_remove(smap, "you_review");
                        map_remove(smap, "interactive");
                    }
                    "review" => {
                        map_remove(smap, "by");
                        map_set(smap, "you_review", YamlValue::Bool(true));
                        map_remove(smap, "interactive");
                    }
                    "collab" => {
                        map_remove(smap, "by");
                        map_remove(smap, "you_review");
                        map_set(smap, "interactive", YamlValue::Bool(true));
                    }
                    _ => {
                        map_remove(smap, "by");
                        map_remove(smap, "you_review");
                        map_remove(smap, "interactive");
                    }
                }
            } else if let Some(yr) = patch.you_review {
                if yr {
                    map_set(smap, "you_review", YamlValue::Bool(true));
                } else {
                    map_remove(smap, "you_review");
                }
            }
            if let Some(ref o) = patch.output {
                if o == "document" {
                    map_set(smap, "hand_in", YamlValue::String("document".to_owned()));
                } else {
                    map_remove(smap, "hand_in");
                }
            }
            if let Some(ref r) = patch.role {
                if r.trim().is_empty() {
                    map_remove(smap, "role");
                } else {
                    map_set(smap, "role", YamlValue::String(r.trim().to_owned()));
                }
            }
            if let Some(ref h) = patch.host {
                if h.trim().is_empty() || is_local_host_alias(Some(h)) {
                    map_remove(smap, "host");
                    map_remove(smap, "project");
                } else {
                    map_set(smap, "host", YamlValue::String(h.trim().to_owned()));
                }
            }
            if let Some(ref proj) = patch.project {
                if proj.trim().is_empty() {
                    map_remove(smap, "project");
                } else {
                    map_set(smap, "project", YamlValue::String(proj.trim().to_owned()));
                }
            }
            if let Some(ref hint) = patch.hint {
                if hint.trim().is_empty() {
                    map_remove(smap, "hint");
                } else {
                    map_set(smap, "hint", YamlValue::String(hint.trim().to_owned()));
                }
            }
            if let Some((ref mcp, ref skills)) = patch.tools {
                if mcp.is_empty() && skills.is_empty() {
                    map_remove(smap, "tools");
                } else {
                    let tmap = get_or_create_child_map(smap, "tools");
                    if mcp.is_empty() {
                        map_remove(tmap, "mcp");
                    } else {
                        map_set(
                            tmap,
                            "mcp",
                            YamlValue::Seq(mcp.iter().cloned().map(YamlValue::String).collect()),
                        );
                    }
                    if skills.is_empty() {
                        map_remove(tmap, "skills");
                    } else {
                        map_set(
                            tmap,
                            "skills",
                            YamlValue::Seq(skills.iter().cloned().map(YamlValue::String).collect()),
                        );
                    }
                }
            }
        }

        if let Some(ref outcomes) = patch.outcomes {
            write_outcomes(smap, outcomes, v2);
        }
    }

    if let Some((old_id, new_id)) = renamed {
        rename_step_references(&mut root, &old_id, &new_id);
    }

    (serialize_yaml_doc(&YamlValue::Map(root)), next_id)
}

fn patch_meta(raw: &str, patch: &ParsedMetaPatch) -> String {
    let Some(mut root) = parse_root_map(raw) else {
        return raw.to_owned();
    };
    let v2 = is_v2_root(&root);
    if let Some(ref name) = patch.name {
        map_set(&mut root, "name", YamlValue::String(name.clone()));
    }
    if let Some(ref sn) = patch.short_name {
        if sn.trim().is_empty() {
            map_remove(&mut root, "short_name");
        } else {
            map_set(
                &mut root,
                "short_name",
                YamlValue::String(sn.trim().to_owned()),
            );
        }
    }
    if let Some(ref desc) = patch.description {
        if desc.trim().is_empty() {
            map_remove(&mut root, "description");
        } else {
            map_set(&mut root, "description", YamlValue::String(desc.clone()));
        }
    }
    if let Some(ref when) = patch.when {
        if when.trim().is_empty() {
            map_remove(&mut root, "when");
        } else {
            map_set(&mut root, "when", YamlValue::String(when.clone()));
        }
    }
    if v2 {
        if let Some(sbl) = patch.send_back_limit {
            let lim = get_or_create_child_map(&mut root, "limits");
            if sbl == DEFAULT_SEND_BACK_LIMIT {
                map_remove(lim, "send_back");
            } else {
                map_set(lim, "send_back", YamlValue::Int(sbl));
            }
            prune_empty_child_map(&mut root, "limits");
        }
        if let Some(mr) = patch.max_rounds {
            let lim = get_or_create_child_map(&mut root, "limits");
            match mr {
                Some(n) => map_set(lim, "max_rounds", YamlValue::Int(n)),
                None => map_remove(lim, "max_rounds"),
            }
            prune_empty_child_map(&mut root, "limits");
        }
        if let Some(md) = patch.max_duration_minutes {
            let lim = get_or_create_child_map(&mut root, "limits");
            match md {
                Some(n) => map_set(lim, "max_minutes", YamlValue::Int(n)),
                None => map_remove(lim, "max_minutes"),
            }
            prune_empty_child_map(&mut root, "limits");
        }
    } else {
        if let Some(sbl) = patch.send_back_limit {
            map_set(&mut root, "send_back_limit", YamlValue::Int(sbl));
        }
        if let Some(mr) = patch.max_rounds {
            match mr {
                Some(n) => map_set(&mut root, "max_rounds", YamlValue::Int(n)),
                None => map_remove(&mut root, "max_rounds"),
            }
        }
        if let Some(md) = patch.max_duration_minutes {
            match md {
                Some(n) => map_set(&mut root, "max_duration_minutes", YamlValue::Int(n)),
                None => map_remove(&mut root, "max_duration_minutes"),
            }
        }
    }
    serialize_yaml_doc(&YamlValue::Map(root))
}

fn connect_steps(raw: &str, source_step_id: &str, target_node_id: &str) -> String {
    let Some(mut root) = parse_root_map(raw) else {
        return raw.to_owned();
    };
    let v2 = is_v2_root(&root);
    let ids = existing_step_ids(&root);
    let Some(source_idx) = ids.iter().position(|id| id == source_step_id) else {
        return raw.to_owned();
    };
    let Some(steps) = steps_seq_mut(&mut root) else {
        return raw.to_owned();
    };
    let Some(YamlValue::Map(smap)) = steps.get_mut(source_idx) else {
        return raw.to_owned();
    };
    let mut outcomes = read_outcomes(smap, v2);
    let existing_names: Vec<String> = outcomes.iter().map(|o| o.name.clone()).collect();

    if target_node_id == "end:done" || target_node_id == "end:dropped" {
        let end_kind = if target_node_id == "end:done" {
            "done"
        } else {
            "dropped"
        };
        if outcomes.iter().any(|o| o.end.as_deref() == Some(end_kind)) {
            return raw.to_owned();
        }
        let base = if end_kind == "done" {
            "Done"
        } else {
            "Dropped"
        };
        let label = if outcomes.is_empty() {
            base.to_owned()
        } else {
            unique_outcome_name(&existing_names, base)
        };
        outcomes.push(WorkflowOutcome {
            name: label,
            to: Vec::new(),
            end: Some(end_kind.to_owned()),
            limit: None,
        });
        write_outcomes(smap, &outcomes, v2);
        return serialize_yaml_doc(&YamlValue::Map(root));
    }

    let Some(target_idx) = ids.iter().position(|id| id == target_node_id) else {
        return raw.to_owned();
    };
    if outcomes
        .iter()
        .any(|o| o.to.iter().any(|t| t == target_node_id))
    {
        return raw.to_owned();
    }

    if target_idx <= source_idx {
        outcomes.push(WorkflowOutcome {
            name: unique_outcome_name(&existing_names, "Needs revision"),
            to: vec![target_node_id.to_owned()],
            end: None,
            limit: None,
        });
        write_outcomes(smap, &outcomes, v2);
        return serialize_yaml_doc(&YamlValue::Map(root));
    }

    let primary_idx = outcomes
        .iter()
        .position(|o| {
            o.end.is_some()
                || o.to.iter().all(|t| {
                    ids.iter()
                        .position(|id| id == t)
                        .is_some_and(|pos| pos > source_idx)
                })
        })
        .or_else(|| (!outcomes.is_empty()).then_some(0));

    match primary_idx {
        None => {
            outcomes.push(WorkflowOutcome {
                name: "Done".to_owned(),
                to: vec![target_node_id.to_owned()],
                end: None,
                limit: None,
            });
        }
        Some(pi) => {
            let current = outcomes[pi].clone();
            let fwd: Vec<String> = current
                .to
                .iter()
                .filter(|t| {
                    ids.iter()
                        .position(|id| id == *t)
                        .is_some_and(|pos| pos > source_idx)
                })
                .cloned()
                .collect();
            if current.end.is_some() || fwd.is_empty() {
                outcomes[pi] = WorkflowOutcome {
                    name: current.name,
                    to: vec![target_node_id.to_owned()],
                    end: None,
                    limit: None,
                };
            } else {
                let mut next = fwd;
                next.push(target_node_id.to_owned());
                outcomes[pi] = WorkflowOutcome {
                    name: current.name,
                    to: next,
                    end: None,
                    limit: None,
                };
            }
        }
    }

    write_outcomes(smap, &outcomes, v2);
    serialize_yaml_doc(&YamlValue::Map(root))
}

fn upgrade_to_v2(raw: &str) -> String {
    let Ok(inspected) = inspect_workflow_yaml(raw) else {
        return raw.to_owned();
    };
    let Some(view) = inspected.view else {
        return raw.to_owned();
    };
    if view.format == Some(WORKFLOW_FORMAT_V2) {
        return raw.to_owned();
    }
    let Some(root) = parse_root_map(raw) else {
        return raw.to_owned();
    };

    let mut next_root: YamlEntries = Vec::new();
    next_root.push(("format".to_owned(), YamlValue::Int(WORKFLOW_FORMAT_V2)));
    next_root.push(("name".to_owned(), YamlValue::String(view.name.clone())));
    if !view.short_name.trim().is_empty() {
        next_root.push((
            "short_name".to_owned(),
            YamlValue::String(view.short_name.trim().to_owned()),
        ));
    }
    if !view.description.trim().is_empty() {
        next_root.push((
            "description".to_owned(),
            YamlValue::String(view.description.clone()),
        ));
    }
    if !view.when.trim().is_empty() {
        next_root.push(("when".to_owned(), YamlValue::String(view.when.clone())));
    }
    for key in ["category", "tags"] {
        if let Some(val) = map_get(&root, key) {
            next_root.push((key.to_owned(), val.clone()));
        }
    }

    let mut limits: YamlEntries = Vec::new();
    if view.send_back_limit != DEFAULT_SEND_BACK_LIMIT {
        limits.push(("send_back".to_owned(), YamlValue::Int(view.send_back_limit)));
    }
    if let Some(mr) = view.max_rounds {
        limits.push(("max_rounds".to_owned(), YamlValue::Int(mr)));
    }
    if let Some(md) = view.max_duration_minutes {
        limits.push(("max_minutes".to_owned(), YamlValue::Int(md)));
    }
    if !limits.is_empty() {
        next_root.push(("limits".to_owned(), YamlValue::Map(limits)));
    }

    let mut steps_out = Vec::with_capacity(view.steps.len());
    for step in &view.steps {
        let mut sm: YamlEntries = Vec::new();
        sm.push(("id".to_owned(), YamlValue::String(step.id.clone())));
        sm.push(("name".to_owned(), YamlValue::String(step.name.clone())));
        if step.mode != "auto" {
            sm.push(("mode".to_owned(), YamlValue::String(step.mode.clone())));
        }
        if step.mode != "input" && step.output == "document" {
            sm.push((
                "output".to_owned(),
                YamlValue::String("document".to_owned()),
            ));
        }
        sm.push(("prompt".to_owned(), YamlValue::String(step.prompt.clone())));
        write_outcomes(&mut sm, &step.outcomes, true);
        if step.mode != "input" {
            let mut opts: YamlEntries = Vec::new();
            if !step.hint.trim().is_empty() {
                opts.push((
                    "model_hint".to_owned(),
                    YamlValue::String(step.hint.trim().to_owned()),
                ));
            }
            if !step.role.trim().is_empty() {
                opts.push((
                    "role".to_owned(),
                    YamlValue::String(step.role.trim().to_owned()),
                ));
            }
            if !step.tools.mcp.is_empty() || !step.tools.skills.is_empty() {
                let mut tmap: YamlEntries = Vec::new();
                if !step.tools.mcp.is_empty() {
                    tmap.push((
                        "mcp".to_owned(),
                        YamlValue::Seq(
                            step.tools
                                .mcp
                                .iter()
                                .cloned()
                                .map(YamlValue::String)
                                .collect(),
                        ),
                    ));
                }
                if !step.tools.skills.is_empty() {
                    tmap.push((
                        "skills".to_owned(),
                        YamlValue::Seq(
                            step.tools
                                .skills
                                .iter()
                                .cloned()
                                .map(YamlValue::String)
                                .collect(),
                        ),
                    ));
                }
                opts.push(("tools".to_owned(), YamlValue::Map(tmap)));
            }
            if !step.host.trim().is_empty() && !is_local_host_alias(Some(&step.host)) {
                opts.push((
                    "host".to_owned(),
                    YamlValue::String(step.host.trim().to_owned()),
                ));
                if !step.project.trim().is_empty() {
                    opts.push((
                        "project".to_owned(),
                        YamlValue::String(step.project.trim().to_owned()),
                    ));
                }
            }
            if !opts.is_empty() {
                sm.push(("options".to_owned(), YamlValue::Map(opts)));
            }
        }
        steps_out.push(YamlValue::Map(sm));
    }
    next_root.push(("steps".to_owned(), YamlValue::Seq(steps_out)));
    if let Some(locales) = map_get(&root, "locales") {
        next_root.push(("locales".to_owned(), locales.clone()));
    }
    serialize_yaml_doc(&YamlValue::Map(next_root))
}

// ---------------------------------------------------------------------------
// Clean 2-space YAML serializer compatible with `yaml.rs`
// ---------------------------------------------------------------------------

fn serialize_yaml_doc(value: &YamlValue) -> String {
    let mut out = String::new();
    emit_value(&mut out, value, 0, None);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn emit_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn is_scalar_list(items: &[YamlValue]) -> bool {
    items.iter().all(|v| {
        matches!(
            v,
            YamlValue::String(s) if !s.contains('\n')
        ) || matches!(
            v,
            YamlValue::Int(_) | YamlValue::Float(_) | YamlValue::Bool(_) | YamlValue::Null
        )
    })
}

fn prefer_flow_seq(key: Option<&str>, items: &[YamlValue]) -> bool {
    matches!(key, Some("review_of" | "next" | "to" | "tags"))
        && !items.is_empty()
        && is_scalar_list(items)
}

fn emit_value(out: &mut String, value: &YamlValue, indent: usize, key: Option<&str>) {
    match value {
        YamlValue::Null => out.push_str("null"),
        YamlValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        YamlValue::Int(n) => out.push_str(&n.to_string()),
        YamlValue::Float(f) => {
            if f.is_nan() {
                out.push_str(".nan");
            } else if f.is_infinite() {
                out.push_str(if *f > 0.0 { ".inf" } else { "-.inf" });
            } else {
                out.push_str(&f.to_string());
            }
        }
        YamlValue::String(s) => emit_string(out, s, indent),
        YamlValue::Seq(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            if prefer_flow_seq(key, items) {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    emit_inline_scalar(out, item);
                }
                out.push(']');
                return;
            }
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                emit_indent(out, indent);
                match item {
                    YamlValue::Map(entries) if !entries.is_empty() => {
                        out.push_str("- ");
                        emit_map_entries(out, entries, indent + 2, true);
                    }
                    YamlValue::Seq(sub) if !sub.is_empty() => {
                        out.push_str("-\n");
                        emit_value(out, item, indent + 2, None);
                    }
                    _ => {
                        out.push_str("- ");
                        emit_value(out, item, indent + 2, None);
                    }
                }
            }
        }
        YamlValue::Map(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            emit_map_entries(out, entries, indent, false);
        }
    }
}

fn emit_map_entries(
    out: &mut String,
    entries: &[(String, YamlValue)],
    indent: usize,
    first_already_indented: bool,
) {
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push('\n');
            emit_indent(out, indent);
        } else if !first_already_indented {
            emit_indent(out, indent);
        }
        emit_key(out, k);
        out.push(':');
        match v {
            YamlValue::Map(m) if !m.is_empty() => {
                out.push('\n');
                emit_map_entries(out, m, indent + 2, false);
            }
            YamlValue::Seq(items) if !items.is_empty() && !prefer_flow_seq(Some(k), items) => {
                out.push('\n');
                emit_value(out, v, indent + 2, Some(k));
            }
            YamlValue::String(s) if s.contains('\n') => {
                out.push(' ');
                emit_block_literal(out, s, indent + 2);
            }
            _ => {
                out.push(' ');
                emit_value(out, v, indent + 2, Some(k));
            }
        }
    }
}

fn emit_key(out: &mut String, key: &str) {
    if needs_quoting(key) {
        emit_double_quoted(out, key);
    } else {
        out.push_str(key);
    }
}

fn emit_inline_scalar(out: &mut String, val: &YamlValue) {
    match val {
        YamlValue::Null => out.push_str("null"),
        YamlValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        YamlValue::Int(n) => out.push_str(&n.to_string()),
        YamlValue::Float(f) => out.push_str(&f.to_string()),
        YamlValue::String(s) => {
            if needs_quoting(s) {
                emit_double_quoted(out, s);
            } else {
                out.push_str(s);
            }
        }
        _ => out.push_str("null"),
    }
}

fn emit_string(out: &mut String, s: &str, indent: usize) {
    if s.contains('\n') {
        emit_block_literal(out, s, indent);
    } else if needs_quoting(s) {
        emit_double_quoted(out, s);
    } else {
        out.push_str(s);
    }
}

fn emit_block_literal(out: &mut String, s: &str, indent: usize) {
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
    let chomp = if normalized.ends_with("\n\n") {
        "|+"
    } else if normalized.ends_with('\n') {
        "|"
    } else {
        "|-"
    };
    out.push_str(chomp);
    let body = normalized.strip_suffix('\n').unwrap_or(&normalized);
    for line in body.split('\n') {
        out.push('\n');
        if !line.is_empty() {
            emit_indent(out, indent);
            out.push_str(line);
        }
    }
}

fn needs_quoting(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.starts_with([' ', '\t']) || s.ends_with([' ', '\t', ':']) {
        return true;
    }
    if matches!(
        s,
        "~" | "null"
            | "Null"
            | "NULL"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | ".inf"
            | ".Inf"
            | ".INF"
            | "+.inf"
            | "+.Inf"
            | "+.INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | ".nan"
            | ".NaN"
            | ".NAN"
    ) {
        return true;
    }
    let first = s.as_bytes()[0];
    if matches!(
        first,
        b'&' | b'*'
            | b'!'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'%'
            | b'@'
            | b'`'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b','
            | b'?'
            | b':'
            | b'#'
            | b'-'
            | b'+'
            | b'.'
            | b'0'..=b'9'
    ) {
        return true;
    }
    s.contains(": ")
        || s.contains(" #")
        || s.bytes()
            .any(|b| b < 0x20 || b == 0x7f || matches!(b, b'[' | b']' | b'{' | b'}' | b','))
}

fn emit_double_quoted(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
