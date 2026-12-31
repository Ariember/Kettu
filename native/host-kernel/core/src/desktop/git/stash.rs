//! Native local Git stash listing and pure write planning for a normal
//! single-root checkout.
//!
//! Mirrors `'stashes'`, `'stashPush'`, `'stashApply'`, `'stashPop'`, and
//! `'stashDrop'` in `native/desktop/preview/live-git.ts` and
//! `src/agent-host/git/stash.ts`. Never runs mutating Git commands: `prepare`
//! validates capabilities, re-reads live stash OIDs via `super::run`, and
//! returns a pure `super::WritePlan`.

use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::Path;

const NEEDS_HOST: &str = "needs_host";
const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const MAX_STASH_ENTRIES: usize = 200;
const MAX_STASH_MESSAGE_LENGTH: usize = 500;
const LIST_BUDGET: isize = 512 * 1024;
const STASH_LIST_ARGS: &[&str] = &[
    "stash",
    "list",
    "--max-count=200",
    "-z",
    "--format=%gd%x1f%H%x1f%ct%x1f%gs",
];

/// Returns wire DATA `{ "entries": [...], "omitted": N }` for `'stashes'`.
pub(super) fn list(root: &Path) -> Result<Value, &'static str> {
    list_with_redactor(root, super::run, super::safe_text, Some(&super::redact))
}

/// Validates a stash write request and returns a pure `WritePlan` for
/// `'stashPush'`, `'stashApply'`, `'stashPop'`, or `'stashDrop'`.
pub(super) fn prepare(
    root: &Path,
    request: &Value,
    snapshot: &Value,
    fresh: &Value,
    listed: Option<&Value>,
) -> Result<super::WritePlan, &'static str> {
    prepare_with(
        root,
        request,
        snapshot,
        fresh,
        listed,
        super::run,
        super::safe_text,
    )
}

#[cfg(test)]
fn list_with<R, S>(root: &Path, run_git: R, is_safe: S) -> Result<Value, &'static str>
where
    R: FnOnce(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    list_with_redactor(root, run_git, is_safe, None)
}

fn list_with_redactor<R, S>(
    root: &Path,
    run_git: R,
    is_safe: S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, &'static str>
where
    R: FnOnce(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    if !root.is_absolute() {
        return Err(NEEDS_HOST);
    }
    let output = run_git(root, STASH_LIST_ARGS)?;
    let records = parse_stash_records(&output)?;
    let mut entries = Vec::with_capacity(records.len().min(MAX_STASH_ENTRIES));
    let mut budget = LIST_BUDGET;

    let sanitize = |text: &str| -> Result<String, &'static str> {
        if let Some(redact) = redact {
            if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err(NEEDS_HOST);
            }
            Ok(redact(text))
        } else if is_safe(text) {
            Ok(text.to_owned())
        } else {
            Err(NEEDS_HOST)
        }
    };

    for &(index, stash_ref, oid, time_raw, raw_subject) in records.iter().take(MAX_STASH_ENTRIES) {
        let (raw_branch, raw_message) = parse_stash_subject(raw_subject);
        let message = sanitize(&raw_message)?;
        let branch = raw_branch.as_deref().map(sanitize).transpose()?;
        budget -= (message.encode_utf16().count()
            + branch.as_deref().map_or(0, |b| b.encode_utf16().count())
            + 128) as isize;
        if budget < 0 {
            break;
        }
        let created_at = time_raw
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(|s| s.checked_mul(1000))
            .unwrap_or(0);
        entries.push(json!({
            "index": index, "ref": stash_ref, "oid": oid,
            "branch": branch, "message": message, "createdAt": created_at,
        }));
    }

    Ok(json!({ "entries": entries, "omitted": records.len().saturating_sub(entries.len()) }))
}

fn prepare_with<R, S>(
    root: &Path,
    request: &Value,
    snapshot: &Value,
    fresh: &Value,
    listed: Option<&Value>,
    run_git: R,
    is_safe: S,
) -> Result<super::WritePlan, &'static str>
where
    R: FnOnce(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let obj = request.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !matches!(
        action,
        "stashPush" | "stashApply" | "stashPop" | "stashDrop"
    ) || obj.contains_key("handle")
    {
        return Err(NEEDS_HOST);
    }

    if action == "stashPush" {
        check_fields(
            obj,
            &[
                "project",
                "action",
                "version",
                "message",
                "includeUntracked",
            ],
            &["confirmed"],
            false,
        )?;
        let include_untracked = obj
            .get("includeUntracked")
            .and_then(Value::as_bool)
            .ok_or(INVALID_REQUEST)?;
        let message = parse_push_message(obj.get("message"), &is_safe)?;
        let head_oid = validate_status_pair(root, snapshot, fresh, false)?;
        if head_oid.is_none()
            || !has_stashable_changes(snapshot, include_untracked)?
            || !has_stashable_changes(fresh, include_untracked)?
        {
            return Err(OPERATION_RESTRICTED);
        }
        let mut args = vec!["stash".to_owned(), "push".to_owned()];
        if include_untracked {
            args.push("--include-untracked".to_owned());
        }
        if let Some(msg) = message {
            // Single `--message=<value>` argument prevents option injection.
            args.push(format!("--message={msg}"));
        }
        args.push("--".to_owned());
        return Ok(super::WritePlan { args, stdin: None });
    }

    let is_drop = action == "stashDrop";
    let (req_keys, opt_keys): (&[&str], &[&str]) = if is_drop {
        (
            &["project", "action", "version", "confirmed", "ref", "oid"],
            &[],
        )
    } else {
        (
            &["project", "action", "version", "ref", "oid"],
            &["confirmed"],
        )
    };
    check_fields(obj, req_keys, opt_keys, is_drop)?;
    let req_ref = obj
        .get("ref")
        .and_then(Value::as_str)
        .filter(|r| parse_stash_ref_index(r).is_some())
        .ok_or(INVALID_REQUEST)?;
    let req_oid = obj
        .get("oid")
        .and_then(Value::as_str)
        .filter(|o| is_lowercase_oid(o))
        .ok_or(INVALID_REQUEST)?;
    if !listed_matches(listed, req_ref, req_oid)? {
        return Err(INVALID_REQUEST);
    }
    let head_oid = validate_status_pair(root, snapshot, fresh, is_drop)?;
    if !is_drop && head_oid.is_none() {
        return Err(NEEDS_HOST);
    }
    let live = run_git(root, STASH_LIST_ARGS)?;
    let records = parse_stash_records(&live)?;
    if !records
        .iter()
        .any(|&(_, r, o, _, _)| r == req_ref && o == req_oid)
    {
        return Err(OPERATION_RESTRICTED);
    }
    let (subcmd, target) = match action {
        // Apply takes the immutable OID so concurrent pushes cannot shift it.
        "stashApply" => ("apply", req_oid),
        "stashPop" => ("pop", req_ref),
        _ => ("drop", req_ref),
    };
    Ok(super::WritePlan {
        args: vec!["stash".into(), subcmd.into(), "--".into(), target.into()],
        stdin: None,
    })
}

fn parse_stash_records(output: &str) -> Result<Vec<(u64, &str, &str, &str, &str)>, &'static str> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for record in output.split('\0').filter(|r| !r.is_empty()) {
        let mut parts = record.splitn(4, '\x1f');
        let (Some(stash_ref), Some(oid), Some(time_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(NEEDS_HOST);
        };
        let index = parse_stash_ref_index(stash_ref).ok_or(NEEDS_HOST)?;
        if !is_lowercase_oid(oid) || !seen.insert(stash_ref) {
            return Err(NEEDS_HOST);
        }
        out.push((index, stash_ref, oid, time_raw, parts.next().unwrap_or("")));
    }
    Ok(out)
}

fn check_fields(
    obj: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
    require_confirmed: bool,
) -> Result<(), &'static str> {
    if required.iter().any(|k| !obj.contains_key(*k))
        || obj
            .keys()
            .any(|k| !required.contains(&k.as_str()) && !optional.contains(&k.as_str()))
        || obj
            .get("project")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        || obj
            .get("version")
            .and_then(Value::as_u64)
            .is_none_or(|v| v == 0)
    {
        return Err(INVALID_REQUEST);
    }
    match obj.get("confirmed") {
        Some(Value::Bool(true)) => Ok(()),
        None if !require_confirmed => Ok(()),
        _ => Err(INVALID_REQUEST),
    }
}

fn parse_push_message<'a, S>(
    raw: Option<&'a Value>,
    is_safe: &S,
) -> Result<Option<&'a str>, &'static str>
where
    S: Fn(&str) -> bool,
{
    match raw {
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.encode_utf16().count() > MAX_STASH_MESSAGE_LENGTH
                || s.contains(['\0', '\r', '\n'])
                || !is_safe(s)
            {
                return Err(INVALID_REQUEST);
            }
            let trimmed = s.trim();
            if !trimmed.is_empty() && !is_safe(trimmed) {
                return Err(INVALID_REQUEST);
            }
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        _ => Err(INVALID_REQUEST),
    }
}

fn opt_str<'a>(obj: &'a Map<String, Value>, k: &str) -> Result<Option<&'a str>, &'static str> {
    match obj.get(k) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        _ => Err(NEEDS_HOST),
    }
}

fn parse_status(val: &Value) -> Result<(Option<&str>, Option<&str>, bool, bool), &'static str> {
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("repo") => {}
        Some("empty" | "stale") => return Err(OPERATION_RESTRICTED),
        _ => return Err(NEEDS_HOST),
    }
    if obj.contains_key("workspacePrefix")
        && !matches!(opt_str(obj, "workspacePrefix")?, None | Some(""))
    {
        return Err(NEEDS_HOST);
    }
    let oid = opt_str(obj, "oid")?;
    if oid.is_some_and(|s| !is_lowercase_oid(s)) {
        return Err(NEEDS_HOST);
    }
    let branch = opt_str(obj, "branch")?;
    let detached = obj
        .get("detached")
        .and_then(Value::as_bool)
        .ok_or(NEEDS_HOST)?;
    let op_active = opt_str(obj, "operation")?.is_some();
    let conflicts = obj
        .get("conflicts")
        .and_then(Value::as_u64)
        .ok_or(NEEDS_HOST)?;
    Ok((oid, branch, detached, op_active || conflicts != 0))
}

fn validate_status_pair<'a>(
    root: &Path,
    snapshot: &'a Value,
    fresh: &'a Value,
    allow_blocked: bool,
) -> Result<Option<&'a str>, &'static str> {
    if !root.is_absolute() {
        return Err(NEEDS_HOST);
    }
    let (s_oid, s_br, s_det, s_blk) = parse_status(snapshot)?;
    let (f_oid, f_br, f_det, f_blk) = parse_status(fresh)?;
    if s_oid != f_oid || s_br != f_br || s_det != f_det || (!allow_blocked && (s_blk || f_blk)) {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(s_oid)
}

fn has_stashable_changes(status: &Value, include_untracked: bool) -> Result<bool, &'static str> {
    let tracked = status
        .get("tracked")
        .and_then(Value::as_u64)
        .ok_or(NEEDS_HOST)?;
    let untracked = status
        .get("untracked")
        .and_then(Value::as_u64)
        .ok_or(NEEDS_HOST)?;
    Ok(tracked > 0 || (include_untracked && untracked > 0))
}

fn listed_matches(
    listed: Option<&Value>,
    req_ref: &str,
    req_oid: &str,
) -> Result<bool, &'static str> {
    let Some(listed) = listed else {
        return Ok(false);
    };
    let entries = listed
        .get("entries")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    let mut matches = 0usize;
    for entry in entries {
        if entry.get("ref").and_then(Value::as_str) == Some(req_ref) {
            if entry.get("oid").and_then(Value::as_str) != Some(req_oid) {
                return Ok(false);
            }
            matches += 1;
        }
    }
    Ok(matches == 1)
}

fn parse_stash_subject(raw: &str) -> (Option<String>, String) {
    let subject = raw.trim();
    for (prefix, wip) in [("On ", false), ("WIP on ", true)] {
        if let Some(after) = subject.strip_prefix(prefix)
            && let Some((raw_branch, rest)) = after.split_once(':')
            && !raw_branch.is_empty()
        {
            let branch = match raw_branch.trim() {
                "" | "(no branch)" => None,
                name => Some(name.to_owned()),
            };
            let detail = rest.trim();
            let message = match (detail.is_empty(), wip) {
                (true, _) => subject.to_owned(),
                (false, true) => format!("WIP: {detail}"),
                (false, false) => detail.to_owned(),
            };
            return (branch, message);
        }
    }
    (None, subject.to_owned())
}

fn parse_stash_ref_index(stash_ref: &str) -> Option<u64> {
    let inner = stash_ref.strip_prefix("stash@{")?.strip_suffix('}')?;
    let valid = !inner.is_empty()
        && inner.len() <= 6
        && inner.bytes().all(|b| b.is_ascii_digit())
        && (inner.len() == 1 || !inner.starts_with('0'));
    valid.then(|| inner.parse::<u64>().ok()).flatten()
}

fn is_lowercase_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> &'static Path {
        if cfg!(windows) {
            Path::new(r"C:\repo")
        } else {
            Path::new("/repo")
        }
    }
    fn oid(ch: char) -> String {
        ch.to_string().repeat(40)
    }
    fn status_val(tracked: u64, untracked: u64, op: Option<&str>, conflicts: u64) -> Value {
        json!({ "kind": "repo", "workspacePrefix": null, "branch": "main", "oid": oid('1'),
            "detached": false, "operation": op, "conflicts": conflicts, "tracked": tracked, "untracked": untracked })
    }
    fn ok_plan(res: Result<super::super::WritePlan, &'static str>) -> super::super::WritePlan {
        match res {
            Ok(p) => p,
            Err(e) => panic!("expected Ok, got Err({e})"),
        }
    }
    fn err_code(res: Result<super::super::WritePlan, &'static str>) -> &'static str {
        match res {
            Err(e) => e,
            Ok(_) => panic!("expected Err, got Ok"),
        }
    }

    #[test]
    fn list_parses_subjects_and_rejects_unsafe_or_malformed() {
        assert_eq!(
            list_with(root(), |_, _| Ok(String::new()), |_| true),
            Ok(json!({"entries": [], "omitted": 0}))
        );
        let raw = format!(
            "stash@{{0}}\x1f{}\x1f1700000100\x1fOn feat/a: my: note\0\
             stash@{{1}}\x1f{}\x1f1700000050\x1fWIP on (no branch): 1234567 Detached\0\
             stash@{{2}}\x1f{}\x1f1700000001\x1fManual stash\0",
            oid('a'),
            oid('b'),
            oid('c')
        );
        let data = list_with(
            root(),
            |_, args| {
                assert_eq!(args, STASH_LIST_ARGS);
                Ok(raw.clone())
            },
            |_| true,
        )
        .unwrap();
        assert_eq!(data["omitted"], 0);
        assert_eq!(data["entries"][0]["branch"], "feat/a");
        assert_eq!(data["entries"][0]["message"], "my: note");
        assert_eq!(data["entries"][0]["createdAt"], 1_700_000_100_000i64);
        assert_eq!(data["entries"][1]["branch"], Value::Null);
        assert_eq!(data["entries"][1]["message"], "WIP: 1234567 Detached");
        assert_eq!(data["entries"][2]["message"], "Manual stash");
        assert_eq!(
            list_with(root(), |_, _| Ok(raw), |_| false),
            Err(NEEDS_HOST)
        );
        let bad = format!("stash@{{01}}\x1f{}\x1f1\x1fbad\0", oid('a'));
        assert_eq!(list_with(root(), |_, _| Ok(bad), |_| true), Err(NEEDS_HOST));
    }

    #[test]
    fn stash_push_plans_safely_and_enforces_preconditions() {
        let st = status_val(1, 0, None, 0);
        let req = json!({"action": "stashPush", "project": "p", "version": 1, "message": "  --all -p  ", "includeUntracked": true});
        let plan = ok_plan(prepare_with(
            root(),
            &req,
            &st,
            &st,
            None,
            |_, _| Err(NEEDS_HOST),
            |_| true,
        ));
        assert_eq!(
            plan.args,
            vec![
                "stash",
                "push",
                "--include-untracked",
                "--message=--all -p",
                "--"
            ]
        );
        assert!(plan.stdin.is_none());

        let blank = json!({"action": "stashPush", "project": "p", "version": 1, "message": "   ", "includeUntracked": false});
        assert_eq!(
            ok_plan(prepare_with(
                root(),
                &blank,
                &st,
                &st,
                None,
                |_, _| Err(NEEDS_HOST),
                |_| true
            ))
            .args,
            vec!["stash", "push", "--"]
        );

        let secret = json!({"action": "stashPush", "project": "p", "version": 1, "message": "token=secret", "includeUntracked": false});
        assert_eq!(
            err_code(prepare_with(
                root(),
                &secret,
                &st,
                &st,
                None,
                |_, _| Ok(String::new()),
                |s| !s.contains("secret")
            )),
            INVALID_REQUEST
        );
        let bad_confirm = json!({"action": "stashPush", "project": "p", "version": 1, "confirmed": false, "message": null, "includeUntracked": false});
        assert_eq!(
            err_code(prepare_with(
                root(),
                &bad_confirm,
                &st,
                &st,
                None,
                |_, _| Ok(String::new()),
                |_| true
            )),
            INVALID_REQUEST
        );

        let untracked_only = status_val(0, 2, None, 0);
        let tracked_req = json!({"action": "stashPush", "project": "p", "version": 1, "message": null, "includeUntracked": false});
        assert_eq!(
            err_code(prepare_with(
                root(),
                &tracked_req,
                &untracked_only,
                &untracked_only,
                None,
                |_, _| Ok(String::new()),
                |_| true
            )),
            OPERATION_RESTRICTED
        );
        let subrepo = json!({"action": "stashPush", "project": "p", "version": 1, "handle": "h1", "message": null, "includeUntracked": false});
        assert_eq!(
            err_code(prepare_with(
                root(),
                &subrepo,
                &st,
                &st,
                None,
                |_, _| Ok(String::new()),
                |_| true
            )),
            NEEDS_HOST
        );
    }

    #[test]
    fn stash_apply_pop_drop_require_list_capability_and_fresh_oid() {
        let (a, b) = (oid('a'), oid('b'));
        let listed = json!({"entries": [{"index": 0, "ref": "stash@{0}", "oid": a}], "omitted": 0});
        let live_a = format!("stash@{{0}}\x1f{a}\x1f10\x1fOn main: a\0");
        let live_b = format!("stash@{{0}}\x1f{b}\x1f11\x1fOn main: b\0");
        let st = status_val(0, 0, None, 0);

        let apply_req = json!({"action": "stashApply", "project": "p", "version": 1, "ref": "stash@{0}", "oid": a});
        assert_eq!(
            ok_plan(prepare_with(
                root(),
                &apply_req,
                &st,
                &st,
                Some(&listed),
                |_, _| Ok(live_a.clone()),
                |_| true
            ))
            .args,
            vec!["stash", "apply", "--", &a]
        );
        assert_eq!(
            err_code(prepare_with(
                root(),
                &apply_req,
                &st,
                &st,
                None,
                |_, _| Ok(live_a.clone()),
                |_| true
            )),
            INVALID_REQUEST
        );
        assert_eq!(
            err_code(prepare_with(
                root(),
                &apply_req,
                &st,
                &st,
                Some(&listed),
                |_, _| Ok(live_b),
                |_| true
            )),
            OPERATION_RESTRICTED
        );

        let pop_req = json!({"action": "stashPop", "project": "p", "version": 1, "ref": "stash@{0}", "oid": a});
        assert_eq!(
            ok_plan(prepare_with(
                root(),
                &pop_req,
                &st,
                &st,
                Some(&listed),
                |_, _| Ok(live_a.clone()),
                |_| true
            ))
            .args,
            vec!["stash", "pop", "--", "stash@{0}"]
        );

        let unconfirmed_drop = json!({"action": "stashDrop", "project": "p", "version": 1, "ref": "stash@{0}", "oid": a});
        assert_eq!(
            err_code(prepare_with(
                root(),
                &unconfirmed_drop,
                &st,
                &st,
                Some(&listed),
                |_, _| Ok(live_a.clone()),
                |_| true
            )),
            INVALID_REQUEST
        );

        let blocked = status_val(0, 0, Some("merge"), 1);
        let drop_req = json!({"action": "stashDrop", "project": "p", "version": 1, "confirmed": true, "ref": "stash@{0}", "oid": a});
        assert_eq!(
            ok_plan(prepare_with(
                root(),
                &drop_req,
                &blocked,
                &blocked,
                Some(&listed),
                |_, _| Ok(live_a),
                |_| true
            ))
            .args,
            vec!["stash", "drop", "--", "stash@{0}"]
        );
        assert_eq!(
            err_code(prepare_with(
                root(),
                &pop_req,
                &blocked,
                &blocked,
                Some(&listed),
                |_, _| Ok(String::new()),
                |_| true
            )),
            OPERATION_RESTRICTED
        );
    }
}
