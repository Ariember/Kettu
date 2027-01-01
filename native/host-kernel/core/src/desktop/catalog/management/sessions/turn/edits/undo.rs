//! Recompute the complete turn and disk state before consuming a confirmed edit.
use super::*;
use crate::desktop::{files, history};
use std::collections::VecDeque;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILES: usize = 200;

#[derive(Default)]
pub struct Previews(VecDeque<Preview>);

struct Preview {
    row: usize,
    session: String,
    anchor: String,
    handle: String,
    expires: u64,
    fingerprint: [u8; 32],
    digests: BTreeMap<String, Option<[u8; 32]>>,
}

struct Change {
    path: String,
    before: Option<String>,
    after: Option<String>,
}

fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

fn read(root: &Path, relative: &str) -> ResultOf<Option<String>> {
    if !files::is_safe_path(relative) || files::is_sensitive_file(relative) {
        return Err("outside_workspace");
    }
    let segments: Vec<_> = relative.split('/').collect();
    let Some((path, meta)) = probe_rel_entry(root, &segments).map_err(|_| "symlink_not_allowed")?
    else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("directory_in_way");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return Err("symlink_not_allowed");
        }
    }
    if meta.len() > MAX_BYTES as u64 {
        return Err("too_large");
    }
    let file = open_safe_regular_file(&path, &meta).map_err(|_| "binary_or_unreadable")?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        // SAFETY: The file owns its handle and info is writable Win32 output.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
        {
            return Err("symlink_not_allowed");
        }
    }
    let mut content = String::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut content)
        .map_err(|_| "binary_or_unreadable")?;
    if content.contains('\0') || content.len() > MAX_BYTES {
        return Err("binary_or_unreadable");
    }
    Ok(Some(content))
}

fn publish(root: &Path, change: &Change, rollback: bool) -> ResultOf<()> {
    let path = &change.path;
    let (before, after) = if rollback {
        (&change.after, &change.before)
    } else {
        (&change.before, &change.after)
    };
    if &read(root, path)? != before {
        return Err("conflict");
    }
    let target = root.join(path);
    match (before, after) {
        (Some(old), Some(new)) => {
            files::files(
                root,
                &json!({"action":"write","project":root,"path":path,"editor":true,
                "version":history::hex_lower(&digest(old)),"text":new}),
            )?;
        }
        (Some(_), None) => fs::remove_file(target).map_err(|_| FAILED)?,
        (None, Some(new)) => {
            let mut temp = tempfile::NamedTempFile::new_in(target.parent().ok_or(FAILED)?)
                .map_err(|_| FAILED)?;
            temp.write_all(new.as_bytes())
                .and_then(|_| temp.as_file().sync_all())
                .map_err(|_| FAILED)?;
            temp.persist_noclobber(target).map_err(|_| FAILED)?;
        }
        _ => return Err("conflict"),
    }
    Ok(())
}

fn reverse_hunk(text: &mut String, h: &Value, exact: bool) -> ResultOf<()> {
    let at = h["newStart"]
        .as_u64()
        .and_then(|v| v.checked_sub(1))
        .ok_or("missing_before_snapshot")?;
    let at = usize::try_from(at).map_err(|_| "content_mismatch")?;
    let side = |key: &str| -> ResultOf<String> {
        let raw = h[key].as_str().ok_or("missing_before_snapshot")?;
        Ok(if exact {
            raw.to_owned()
        } else {
            raw.replace("\r\n", "\n")
        })
    };
    let old = side("oldText")?;
    let new = side("newText")?;
    let counted = h.get("oldCount").is_some() && h.get("newCount").is_some();
    let at_end = h.get("atEnd").and_then(Value::as_bool);
    for (field, value) in [("oldCount", &old), ("newCount", &new)] {
        if let Some(raw) = h.get(field) {
            let count = raw.as_u64().ok_or("missing_before_snapshot")?;
            let lines = if exact {
                value.lines().count()
            } else {
                value.split('\n').count()
            };
            if !(count == 0 && value.is_empty()) && count != lines as u64 {
                return Err("content_mismatch");
            }
        }
    }
    if new.is_empty() {
        return Err("ambiguous_match");
    }
    let offset = if at == 0 {
        0
    } else {
        text.match_indices('\n')
            .nth(at - 1)
            .map(|(i, _)| i + 1)
            .ok_or("content_mismatch")?
    };
    let rest = text[offset..]
        .strip_prefix(&new)
        .ok_or("content_mismatch")?;
    if at_end == Some(true) && !rest.is_empty() {
        return Err("content_mismatch");
    }
    // Older Codex hunks dropped the marker on either side of the last line.
    if counted && at_end.is_none() && matches!(rest, "" | "\n") {
        return Err("missing_before_snapshot");
    }
    if !rest.is_empty() && !rest.starts_with('\n') && !new.ends_with('\n') {
        return Err("content_mismatch");
    }
    let remove_newline =
        at_end.is_none() && old.is_empty() && h["oldCount"] == 0 && rest.starts_with('\n');
    text.replace_range(
        offset..offset + new.len() + usize::from(remove_newline),
        &old,
    );
    Ok(())
}

fn reverse(current: Option<String>, diff: &Value, delete: bool) -> ResultOf<Option<String>> {
    let old = diff.get("oldText").ok_or("missing_before_snapshot")?;
    let new = diff["newText"].as_str().ok_or("missing_before_snapshot")?;
    if delete {
        if current.is_some() {
            return Err("file_already_exists");
        }
        let before = old.as_str().ok_or("missing_before_snapshot")?;
        if before.len() > MAX_BYTES {
            return Err("too_large");
        }
        if before.contains('\0') || !new.is_empty() {
            return Err("unsupported_operation");
        }
        return Ok(Some(before.to_owned()));
    }
    let actual = current.ok_or("file_missing")?;
    let crlf = actual.contains("\r\n");
    let mut text = actual.replace("\r\n", "\n");
    if text.contains('\r')
        || (crlf && actual.matches('\n').count() != actual.matches("\r\n").count())
    {
        return Err("unsupported_operation");
    }
    if old.is_null() {
        if text != new.replace("\r\n", "\n") {
            return Err("modified_after_turn");
        }
        return Ok(None);
    }
    let mut restore_crlf = crlf;
    if let Some(raw) = diff.get("hunks") {
        let hunks = raw
            .as_array()
            .filter(|h| !h.is_empty() && h.len() <= 500)
            .ok_or("missing_before_snapshot")?;
        // Native Codex stores the actual line terminators for both sides.
        let exact = hunks
            .iter()
            .all(|h| h["atEnd"].is_boolean() && h["oldCount"].is_u64() && h["newCount"].is_u64());
        if exact {
            text = actual;
            restore_crlf = false;
        }
        let mut previous = u64::MAX;
        for h in hunks.iter().rev() {
            let start = h["newStart"].as_u64().ok_or("missing_before_snapshot")?;
            let count = h["newCount"].as_u64().unwrap_or(1);
            if start >= previous || start.saturating_add(count) > previous {
                return Err("content_mismatch");
            }
            previous = start;
            reverse_hunk(&mut text, h, exact)?;
            if text.len() > MAX_BYTES {
                return Err("too_large");
            }
        }
    } else if diff.get("newStart").is_some() {
        reverse_hunk(&mut text, diff, false)?;
    } else {
        if text != new.replace("\r\n", "\n") {
            return Err("modified_after_turn");
        }
        text = old
            .as_str()
            .ok_or("missing_before_snapshot")?
            .replace("\r\n", "\n");
    }
    if text.len() > MAX_BYTES || text.contains('\0') {
        return Err("too_large");
    }
    let restored = if restore_crlf {
        text.replace('\n', "\r\n")
    } else {
        text
    };
    if restored.len() > MAX_BYTES {
        return Err("too_large");
    }
    Ok(Some(restored))
}

fn tools<'a>(
    thread: &'a db::StoredThreadData,
    session: &str,
    anchor: &str,
) -> ResultOf<Vec<&'a db::StoredEntryRow>> {
    let entries = &thread.entries;
    let index = entries
        .iter()
        .position(|e| history::message_anchor(session, &e.entry_id) == anchor)
        .ok_or("not_found")?;
    let reply = &entries[index];
    if reply.kind != "agent"
        || reply.value["streaming"] == true
        || reply.value["markdown"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err("not_found");
    }
    let from = entries[..index]
        .iter()
        .rposition(|e| e.kind == "user" && e.value["steered"] != true)
        .ok_or("not_found")?
        + 1;
    let end = entries[index + 1..]
        .iter()
        .position(|e| (e.kind == "user" && e.value["steered"] != true) || e.kind == "takeover")
        .map_or(entries.len(), |n| index + 1 + n);
    if entries[index + 1..end].iter().any(|e| {
        e.kind == "agent"
            && e.value["markdown"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
    }) {
        return Err("not_found");
    }
    let mut tools = Vec::new();
    for entry in &entries[from..end] {
        if entry.kind == "takeover" {
            return Err(RESTRICTED);
        }
        if entry.kind != "tool" || entry.value["status"] != "completed" {
            continue;
        }
        let contents = entry.value["content"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        if !contents.iter().any(|v| v["type"] == "diff") {
            if matches!(
                entry.value["toolKind"].as_str(),
                Some("edit" | "delete" | "move")
            ) {
                return Err(RESTRICTED);
            }
            continue;
        }
        if entry.value["id"] != entry.entry_id
            || entry.value["kind"] != "tool"
            || entry.value["toolKind"] == "move"
            || contents
                .iter()
                .any(|v| v["type"] == "digest" && v["of"] == "diff")
            || entry.value["rawInput"]
                .as_str()
                .is_some_and(|s| s.contains("replace_all") || s.contains("replaceAll"))
        {
            return Err(RESTRICTED);
        }
        tools.push(entry);
    }
    if tools.is_empty() || tools.len() > 200 {
        return Err("not_found");
    }
    Ok(tools)
}

fn handle(data: &Value) -> ResultOf<&str> {
    data["handle"]
        .as_str()
        .filter(|s| {
            s.len() == 48
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or(INVALID)
}

impl Previews {
    pub fn service(
        &mut self,
        profile: &Path,
        row: usize,
        session: &str,
        data: &Value,
        now: u64,
    ) -> ResultOf<Value> {
        self.0.retain(|p| p.expires > now);
        let stored = match data["action"].as_str() {
            Some("discard") => {
                fields(data, &["handle"])?;
                let handle = handle(data)?;
                self.0.retain(|p| p.row != row || p.handle != handle);
                return Ok(json!({"kind":"discarded"}));
            }
            Some("preview") => {
                fields(data, &["anchor"])?;
                None
            }
            Some("apply") => {
                fields(data, &["anchor", "confirmed", "handle"])?;
                if data["confirmed"] != true {
                    return Err(RESTRICTED);
                }
                let key = handle(data)?;
                let pos = self
                    .0
                    .iter()
                    .position(|p| p.handle == key)
                    .ok_or("conflict")?;
                let stored = self.0.remove(pos).ok_or("conflict")?;
                if stored.row != row || stored.session != session || data["anchor"] != stored.anchor
                {
                    return Err("conflict");
                }
                Some(stored)
            }
            _ => return Err("unsupported_op"),
        };
        let anchor = data["anchor"]
            .as_str()
            .filter(|s| history::is_valid_sha256_hex(s))
            .ok_or(INVALID)?;
        self.0.retain(|p| p.row != row || p.anchor != anchor);
        // An explicitly confirmed local file reversal never needs a model,
        // provider, or permission-mode change. Scope it to the bound workspace.
        check_host_pending_state(profile)?;
        if has_folder_question(profile, session)? {
            return Err("session_busy");
        }
        let mut index = SessionIndex::open(profile, session)?;
        let root = index.workspace.take().ok_or("project_unavailable")?;
        let root = root.as_path();
        let record = index.row();
        if !record["remoteStartedBy"].is_null()
            || !record["startedBy"].is_null()
            || !record["parentId"].is_null()
        {
            return Err(RESTRICTED);
        }
        if !record["stillRunning"].is_null()
            || record["waitingBackground"] == true
            || ["waitingDecisions", "pendingInterSession"]
                .iter()
                .any(|key| {
                    !record[*key].is_null() && !record[*key].as_array().is_some_and(Vec::is_empty)
                })
        {
            return Err("session_busy");
        }
        if !root.is_absolute()
            || root.parent().is_none()
            || root.components().any(|p| matches!(p, Component::ParentDir))
            || !validate_profile_root(root)?
            || fs::canonicalize(profile)
                .map_err(|_| RESTRICTED)?
                .starts_with(fs::canonicalize(root).map_err(|_| RESTRICTED)?)
        {
            return Err(RESTRICTED);
        }
        let mut conn = if stored.is_some() {
            db::open_threads_write(profile)?
        } else {
            db::open_threads_read(profile)?
        }
        .ok_or("not_found")?;
        let thread = db::read_stored_thread(&conn, session)?.ok_or("not_found")?;
        check_edit_thread(record, &thread)?;
        let tools = tools(&thread, session, anchor)?;
        let undone = tools.iter().any(|e| e.value["undone"] == true);
        let mut signature = Sha256::new();
        signature.update(root.to_string_lossy().as_bytes());
        signature.update(thread.agent_id.as_bytes());
        signature.update(thread.acp_session_id.as_bytes());
        signature.update(thread.next_pos.to_le_bytes());
        let mut grouped: BTreeMap<String, Vec<(&Value, bool)>> = BTreeMap::new();
        let mut names = HashSet::new();
        for tool in &tools {
            signature.update(tool.value.to_string());
            for diff in tool.value["content"]
                .as_array()
                .ok_or(FAILED)?
                .iter()
                .filter(|v| v["type"] == "diff")
            {
                let raw = diff["path"].as_str().ok_or(RESTRICTED)?;
                let path = Path::new(raw);
                let path = if path.is_absolute() {
                    path.strip_prefix(root).map_err(|_| RESTRICTED)?
                } else {
                    path
                };
                let relative = path.to_str().ok_or(RESTRICTED)?.replace('\\', "/");
                if !files::is_safe_path(&relative) || files::is_sensitive_file(&relative) {
                    return Err(RESTRICTED);
                }
                if cfg!(windows)
                    && !grouped.contains_key(&relative)
                    && !names.insert(relative.to_lowercase())
                {
                    return Err(RESTRICTED);
                }
                grouped.entry(relative).or_default().push((
                    diff,
                    tool.value["toolKind"] == "delete" || diff["deleted"] == true,
                ));
                if grouped.len() > MAX_FILES {
                    return Err(RESTRICTED);
                }
            }
        }
        let fingerprint: [u8; 32] = signature.finalize().into();
        if stored
            .as_ref()
            .is_some_and(|p| p.fingerprint != fingerprint)
        {
            return Err("conflict");
        }
        let mut files_out = Vec::new();
        let mut changes = Vec::new();
        let mut conflicts = Vec::new();
        let mut counts = json!({"total":grouped.len(),"revert":0,"delete":0,"restore":0,"conflict":0,"unsupported":0});
        let mut digests = BTreeMap::new();
        let mut budget = 32 * 1024 * 1024usize;
        for (path, ops) in grouped {
            let mut action = if ops[0].0["oldText"].is_null() {
                "delete"
            } else if ops.last().is_some_and(|e| e.1) {
                "restore"
            } else {
                "revert"
            };
            let mut file =
                json!({"path":path,"additions":0,"deletions":0,"preview":"","editCount":ops.len()});
            let result = (|| {
                let before = read(root, &path)?;
                digests.insert(path.clone(), before.as_deref().map(digest));
                let mut after = before.clone();
                for &(diff, deleted) in ops.iter().rev() {
                    after = reverse(after, diff, deleted)?;
                }
                if before == after {
                    return Err("unsupported_operation");
                }
                budget = budget
                    .checked_sub(
                        before.as_ref().map_or(0, String::len)
                            + after.as_ref().map_or(0, String::len),
                    )
                    .ok_or("too_large")?;
                action = if after.is_none() {
                    "delete"
                } else if before.is_none() {
                    "restore"
                } else {
                    "revert"
                };
                let patch = json!({"oldText":before.as_deref().map(files::redact_log_text),"newText":files::redact_log_text(after.as_deref().unwrap_or_default())});
                let lines = history::structured_diff_body_lines(patch.as_object().ok_or(FAILED)?)
                    .ok_or(FAILED)?;
                file["additions"] = json!(lines.iter().filter(|s| s.starts_with('+')).count());
                file["deletions"] = json!(lines.iter().filter(|s| s.starts_with('-')).count());
                file["preview"] = json!(history::patch_preview(&lines));
                changes.push(Change {
                    path: path.clone(),
                    before,
                    after,
                });
                Ok(())
            })();
            file["action"] = json!(action);
            counts[action] = json!(counts[action].as_u64().unwrap_or(0) + 1);
            if let Err(reason) = result {
                let status = if matches!(
                    reason,
                    "file_missing"
                        | "file_already_exists"
                        | "modified_after_turn"
                        | "content_mismatch"
                        | "ambiguous_match"
                ) {
                    "conflict"
                } else {
                    "unsupported"
                };
                file["status"] = json!(status);
                file["reason"] = json!(reason);
                counts[status] = json!(counts[status].as_u64().unwrap_or(0) + 1);
                conflicts.push(json!({"path":path,"reason":reason}));
            } else {
                file["status"] = json!("ready")
            }
            files_out.push(file);
        }
        let can_apply = !undone && conflicts.is_empty() && !changes.is_empty();
        let mut preview = json!({"kind":"preview","anchor":anchor,"canApply":can_apply,"alreadyUndone":undone,
            "handle":null,"expiresAt":null,"counts":counts,"roots":[],"files":files_out,"conflicts":conflicts,"incomplete":false});
        let mut stale = Vec::new();
        if let Some(previous) = &stored {
            for (path, expected) in &previous.digests {
                if digests.get(path) != Some(expected) {
                    stale.push(path.clone())
                }
            }
            if can_apply && stale.is_empty() {
                apply(&mut conn, root, session, &thread, &tools, &changes, now)?;
                self.0.retain(|p| p.session != session);
                return Ok(
                    json!({"kind":"applied","anchor":anchor,"revertedCount":counts["revert"],
                    "deletedCount":counts["delete"],"restoredCount":counts["restore"],"totalCount":changes.len()}),
                );
            }
        }
        if can_apply {
            let mut random = [0u8; 24];
            getrandom::fill(&mut random).map_err(|_| FAILED)?;
            let key = history::hex_lower(&random);
            let expires = now.saturating_add(300_000);
            preview["handle"] = json!(key);
            preview["expiresAt"] = json!(expires);
            if self.0.len() >= 32 {
                self.0.pop_front();
            }
            self.0.push_back(Preview {
                row,
                session: session.into(),
                anchor: anchor.into(),
                handle: key,
                expires,
                fingerprint,
                digests,
            });
        }
        if stored.is_none() {
            Ok(preview)
        } else if stale.is_empty() {
            Ok(json!({"kind":"conflict","anchor":anchor,"preview":preview}))
        } else {
            Ok(json!({"kind":"stale","anchor":anchor,"preview":preview,"changedPaths":stale}))
        }
    }
}

fn apply(
    conn: &mut Connection,
    root: &Path,
    session: &str,
    thread: &db::StoredThreadData,
    tools: &[&db::StoredEntryRow],
    changes: &[Change],
    now: u64,
) -> ResultOf<()> {
    let compressed = db::entries_has_json_zstd(conn)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    let changed = tx.execute(
        "UPDATE threads SET updated_at=?1 WHERE session_id=?2 AND updated_at=?3 AND next_pos=?4",
        params![(now as i64).max(thread.updated_at.saturating_add(1)), session, thread.updated_at, thread.next_pos],
    ).map_err(|_| FAILED)?;
    if changed != 1 {
        return Err("conflict");
    }
    let sql = if compressed {
        "UPDATE entries SET json=?1,json_zstd=NULL WHERE session_id=?2 AND entry_id=?3 AND pos=?4"
    } else {
        "UPDATE entries SET json=?1 WHERE session_id=?2 AND entry_id=?3 AND pos=?4"
    };
    for tool in tools {
        let mut updated = tool.value.clone();
        updated["undone"] = json!(true);
        if tx
            .execute(
                sql,
                params![updated.to_string(), session, tool.entry_id, tool.pos],
            )
            .map_err(|_| FAILED)?
            != 1
        {
            return Err("conflict");
        }
    }
    let mut written = 0;
    let outcome = (|| {
        for change in changes {
            publish(root, change, false)?;
            written += 1;
        }
        tx.commit().map_err(|_| FAILED)
    })();
    if let Err(error) = outcome {
        let mut failed = false;
        for change in changes[..written].iter().rev() {
            if publish(root, change, true).is_err() {
                failed = true
            }
        }
        return Err(if failed { "rollback_failed" } else { error });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_does_not_modify_hardlinked_files_or_normalize_mixed_line_endings() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.txt");
        fs::write(&source, "new").unwrap();
        fs::hard_link(&source, root.path().join("alias.txt")).unwrap();
        let change = Change {
            path: "alias.txt".to_owned(),
            before: Some("new".to_owned()),
            after: Some("old".to_owned()),
        };
        assert_eq!(
            publish(root.path(), &change, false),
            Err("symlink_not_allowed")
        );
        assert_eq!(fs::read_to_string(source).unwrap(), "new");
        assert_eq!(
            reverse(
                Some("one\r\nnew\n".into()),
                &json!({"oldStart":2,"newStart":2,"oldText":"old","newText":"new"}),
                false
            ),
            Err("unsupported_operation")
        );
    }

    #[test]
    fn reverse_refuses_ambiguous_legacy_or_stale_final_newlines() {
        let mut h = json!({"oldStart":1,"newStart":1,"oldCount":1,"newCount":1,
            "oldText":"old","newText":"new"});
        for actual in ["new", "new\n"] {
            assert_eq!(
                reverse(Some(actual.into()), &h, false),
                Err("missing_before_snapshot")
            );
        }
        h["atEnd"] = json!(true);
        h["oldText"] = json!("old\n");
        assert_eq!(
            reverse(Some("new\n".into()), &h, false),
            Err("content_mismatch")
        );
    }

    #[test]
    fn reverse_respects_exact_lines_and_windows_endings() {
        let h = json!({"oldStart":2,"newStart":2,"oldText":"old","newText":"new"});
        assert_eq!(
            reverse(Some("one\r\nnew\r\n".into()), &h, false),
            Ok(Some("one\r\nold\r\n".into()))
        );
        assert_eq!(
            reverse(Some("one\nnewer\n".into()), &h, false),
            Err("content_mismatch")
        );
    }
}
