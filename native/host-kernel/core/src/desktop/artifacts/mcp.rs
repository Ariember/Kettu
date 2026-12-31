//! Agent calls use a project derived from the granted session. The desktop
//! viewer has broader access and must not be used as the MCP authorization gate.
use super::*;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

type ResultOf<T> = Result<T, &'static str>;
const INVALID: &str = "invalid_request";
const DENIED: &str = "operation_restricted";
const FAILED: &str = "request_failed";
const MAX_READ_CHARS: i64 = 1_000_000;
const SESSION_BYTES: usize = 32 * 1024 * 1024;

pub fn schema(name: &str) -> Option<Value> {
    let id = json!({"type":"string","pattern":"^art_[0-9A-HJKMNP-TV-Z]{26}$"});
    let (properties, required) = match name {
        "create_artifact" | "create_artifact_from_type" | "update_artifact" => {
            let mut props = json!({
                "title":{"type":"string","minLength":1,"maxLength":ARTIFACT_TITLE_CHARS},
                "files":{"type":"array","maxItems":VERSION_FILES,"items":{
                    "type":"object","required":["path"],"additionalProperties":false,
                    "properties":{
                        "path":{"type":"string","minLength":1,"maxLength":512},
                        "content":{"type":"string"},
                        "source":{"type":"string","description":"A relative UTF-8 text file in the session's working directory."}
                    }
                }},
                "note":{"type":"string","maxLength":200}
            });
            if name != "create_artifact_from_type" {
                props["html"] = json!({"type":"string","description":"The complete index.html for an offline page."});
                if name == "update_artifact" {
                    props["id"] = id;
                    props["base_version"] = json!({"type":"integer","minimum":1,"maximum":MAX_VERSION,"description":"Required for all changes except title-only renames."});
                    props["files"]["items"]["properties"]["remove"] = json!({"type":"boolean"});
                    props["edits"] = json!({"type":"array","maxItems":50,"items":{
                        "type":"object","required":["old_text","new_text"],"additionalProperties":false,
                        "properties":{
                            "path":{"type":"string","maxLength":512},
                            "old_text":{"type":"string","minLength":1,"description":"Must occur exactly once."},
                            "new_text":{"type":"string"}
                        }
                    }});
                    (props, vec!["id"])
                } else {
                    (props, vec!["title"])
                }
            } else {
                props["type"] = json!({"type":"string","enum":ARTIFACT_TYPES});
                (props, vec!["title", "type", "files"])
            }
        }
        "list_artifacts" => (
            json!({
                "query":{"type":"string","maxLength":200},
                "limit":{"type":"integer","minimum":1,"maximum":200,"default":50}
            }),
            vec![],
        ),
        "read_artifact" => (
            json!({
                "id":id,"version":{"type":"integer","minimum":1,"maximum":MAX_VERSION},
                "path":{"type":"string","maxLength":512},
                "offset":{"type":"integer","minimum":0,"maximum":MAX_OFFSET},
                "limit":{"type":"integer","minimum":1,"maximum":MAX_READ_CHARS,"default":100000}
            }),
            vec!["id"],
        ),
        "list_artifact_versions" => (json!({"id":id}), vec!["id"]),
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    )
}

fn optional<'a>(args: &'a Map<String, Value>, key: &str) -> ResultOf<Option<&'a str>> {
    args.get(key)
        .map(|value| value.as_str().ok_or(INVALID))
        .transpose()
}

fn number(args: &Map<String, Value>, key: &str, min: i64, max: i64) -> ResultOf<Option<i64>> {
    args.get(key)
        .map(|value| {
            value
                .as_i64()
                .filter(|v| (min..=max).contains(v))
                .ok_or(INVALID)
        })
        .transpose()
}

fn folded(text: &str) -> String {
    text.to_lowercase()
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}

fn iso(at: i64) -> ResultOf<String> {
    let ts = jiff::Timestamp::from_millisecond(at).map_err(|_| FAILED)?;
    Ok(format!("{ts:.3}"))
}

fn author<'a>(ctx: &'a ProfileContext, id: Option<&str>) -> &'a str {
    match id {
        None | Some("") => "user",
        Some(id) => ctx
            .sessions_meta
            .get(id)
            .map_or("Deleted session", |session| {
                session.title.as_deref().unwrap_or("Untitled session")
            }),
    }
}

fn entry(kind: Option<&str>) -> ResultOf<&'static str> {
    match kind {
        None => Ok(ARTIFACT_ENTRY),
        Some("document") => Ok(DOCUMENT_ENTRY),
        Some("slides") => Ok(SLIDES_ENTRY),
        Some("sheet") => Ok(SHEET_ENTRY),
        Some("diagram") => Ok(DIAGRAM_ENTRY),
        _ => Err(INVALID),
    }
}

fn list(
    conn: &Connection,
    ctx: &ProfileContext,
    project: &str,
    args: &Map<String, Value>,
) -> ResultOf<Value> {
    let query = optional(args, "query")?.unwrap_or("");
    if longer_codepoints(query, 200) {
        return Err(INVALID);
    }
    let query = folded(query.trim());
    let limit = number(args, "limit", 1, 200)?.unwrap_or(50) as usize;
    let mut artifacts = Vec::new();
    for row in db::list_artifacts(conn, ctx.account_id.as_deref(), false)? {
        if row.project != project || !folded(&row.title).contains(&query) {
            continue;
        }
        artifacts.push(json!({
            "id":row.id,"title":row.title,"version":row.head,"pages":row.pages,
            "updated_at":iso(row.updated_at)?,"session":author(ctx,Some(&row.shown_under))
        }));
        if artifacts.len() == limit {
            break;
        }
    }
    Ok(json!({"artifacts":artifacts}))
}

fn text_type(mime: &str) -> bool {
    mime.starts_with("text/")
        || mime.starts_with("application/json")
        || mime.starts_with("application/manifest+json")
        || mime.starts_with("application/xml")
        || matches!(mime, "image/svg+xml" | "model/gltf+json")
}

fn read(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    project: &str,
    name: &str,
    args: &Map<String, Value>,
) -> ResultOf<Value> {
    let id = optional(args, "id")?
        .filter(|id| is_artifact_id(id))
        .ok_or(INVALID)?;
    let account = ctx.account_id.as_deref();
    let artifact = db::get_artifact_record(conn, id, account)?;
    if artifact.project != project || artifact.deleted_at.is_some() {
        return Err("not_found");
    }
    if name == "list_artifact_versions" {
        let mut versions = Vec::new();
        for item in db::get_versions(conn, id, account)? {
            versions.push(
                json!({"version":item.version,"created_at":iso(item.created_at)?,
                "author":author(ctx,item.author.as_deref()),"note":item.note,"size":item.size}),
            );
        }
        return Ok(json!({"versions":versions}));
    }
    let found = db::get_found_version(conn, id, number(args, "version", 1, MAX_VERSION)?, account)?;
    let kind = found.type_info.as_ref().map(|ty| ty.name.as_str());
    let default = if kind.is_none() && !found.files.iter().any(|f| f.path == ARTIFACT_ENTRY) {
        CANVAS_FILE
    } else {
        entry(kind)?
    };
    let path = optional(args, "path")?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default);
    if artifact_path_problem(path).is_some() {
        return Err(INVALID);
    }
    let file = found
        .files
        .iter()
        .find(|f| f.path == path)
        .ok_or("not_found")?;
    let offset = number(args, "offset", 0, MAX_OFFSET)?.unwrap_or(0) as usize;
    let limit = number(args, "limit", 1, MAX_READ_CHARS)?.unwrap_or(100_000) as usize;
    let mut text = None;
    let mut next = None;
    if text_type(artifact_file_type(path)) {
        let bytes = read_content_bytes(profile, &file.hash, MAX_DISK_FILE_BYTES)?;
        if file.size != bytes.len() as i64 || state::content_hash(&bytes) != file.hash {
            return Err(FAILED);
        }
        if let Ok(source) = std::str::from_utf8(&bytes) {
            let source = source.strip_prefix('\u{feff}').unwrap_or(source);
            let start =
                html::byte_offset_of_utf16(source, offset.min(utf16_len(source))).ok_or(INVALID)?;
            let tail = &source[start..];
            let mut part = slice_utf16(tail, limit);
            // A one-unit page must still advance over a surrogate pair.
            if part.is_empty() && !tail.is_empty() {
                part = slice_utf16(tail, 2);
            }
            next = (part.len() < tail.len()).then(|| offset + utf16_len(part));
            text = Some(part.to_owned());
        }
    }
    let files: Vec<_> = found
        .files
        .iter()
        .map(|file| {
            json!({
                "path":file.path,"size":file.size,"type":artifact_file_type(&file.path)
            })
        })
        .collect();
    let (capabilities, _) = db::declaration_at(conn, id, found.version.version)?;
    Ok(json!({
        "id":id,"title":artifact.title,"version":found.version.version,"head":artifact.head,
        "pages":found.version.pages,"updated_at":iso(artifact.updated_at)?,"files":files,
        "path":path,"capabilities":capabilities,"offset":offset,"next_offset":next,"text":text,
        "unsaved_edits":false,"type":kind,"format":found.type_info.as_ref().map(|ty|ty.format),
        "link":format!("kettu://artifact/{id}"),"places":[],"places_more":0
    }))
}

fn source_text(folder: &Path, source: &str) -> ResultOf<String> {
    if new_artifact_path_problem(source).is_some() || !folder.is_absolute() {
        return Err(INVALID);
    }
    let file = crate::desktop::files::files(
        folder,
        &json!({"action":"read","project":folder,"path":source}),
    )?;
    if file["kind"] != "text"
        || file["redacted"] != false
        || file["truncated"] == true
        || file["encoding"]["used"] != "utf-8"
    {
        return Err(DENIED);
    }
    let text = file["text"].as_str().ok_or(DENIED)?;
    if file["version"] != state::content_hash(text.as_bytes()) {
        return Err(DENIED);
    }
    Ok(text.to_owned())
}

type Changes = HashMap<String, Option<String>>;

fn changes(args: &Map<String, Value>, folder: &Path, update: bool) -> ResultOf<Changes> {
    let mut files = Changes::new();
    let mut total = 0;
    let mut add = |path: &str, text: Option<String>| -> ResultOf<()> {
        if new_artifact_path_problem(path).is_some() || files.contains_key(path) {
            return Err(INVALID);
        }
        let len = text.as_ref().map_or(0, String::len);
        total += len;
        if total > MAX_VERSION_BYTES || len > MAX_INLINE_FILE_BYTES || files.len() >= VERSION_FILES
        {
            return Err("text_too_long");
        }
        files.insert(path.to_owned(), text);
        Ok(())
    };
    if let Some(html) = optional(args, "html")?.filter(|text| !text.trim().is_empty()) {
        add(ARTIFACT_ENTRY, Some(html.to_owned()))?;
    }
    if let Some(raw) = args.get("files") {
        let entries = raw
            .as_array()
            .filter(|rows| rows.len() <= VERSION_FILES)
            .ok_or(INVALID)?;
        for file in entries {
            let row = file
                .as_object()
                .filter(|obj| {
                    obj.keys().all(|k| {
                        matches!(k.as_str(), "path" | "content" | "source")
                            || (update && k == "remove")
                    })
                })
                .ok_or(INVALID)?;
            let path = optional(row, "path")?.ok_or(INVALID)?;
            let remove = row
                .get("remove")
                .map(|value| value.as_bool().ok_or(INVALID))
                .transpose()?
                .unwrap_or(false);
            let source = optional(row, "source")?.filter(|s| !s.trim().is_empty());
            let content = optional(row, "content")?
                .filter(|s| !(remove || source.is_some()) || !s.trim().is_empty());
            let text = match (content, source, remove) {
                (Some(text), None, false) => Some(text.to_owned()),
                (None, Some(source), false) => Some(source_text(folder, source)?),
                (None, None, true) => None,
                _ => return Err(INVALID),
            };
            add(path, text)?;
        }
    }
    Ok(files)
}

fn validate_entry(
    names: &HashSet<String>,
    changes: &Changes,
    kind: Option<&str>,
) -> ResultOf<Option<i64>> {
    if names.len() > VERSION_FILES || has_case_clash(&names.iter().cloned().collect::<Vec<_>>()) {
        return Err(INVALID);
    }
    let canvas = kind.is_none() && names.contains(CANVAS_FILE);
    if canvas && names.contains(ARTIFACT_ENTRY) {
        return Err("bad_canvas");
    }
    let expected = if canvas { CANVAS_FILE } else { entry(kind)? };
    if !names.contains(expected) || (kind.is_some() && names.len() != 1) {
        return Err(INVALID);
    }
    let Some(text) = changes.get(expected) else {
        return Ok(None);
    };
    let text = text
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or(INVALID)?;
    let pages = match kind {
        Some("document") => {
            check_document_for_write(text, names)?;
            1
        }
        Some("slides") => {
            validate::parse_deck_validate(text, &HashSet::new())?;
            1
        }
        Some("diagram") => {
            validate::parse_diagram_validate(text)?;
            1
        }
        Some("sheet") => {
            validate::parse_workbook_validate(text)?;
            1
        }
        None if canvas => validate::parse_canvas_doc_validate(text, names)? as i64,
        None => count_pages(text),
        _ => return Err(INVALID),
    };
    Ok(Some(pages))
}

fn apply_edits(
    profile: &Path,
    head: &FoundVersion,
    kind: Option<&str>,
    edits: &[Value],
    staged: &mut Changes,
) -> ResultOf<()> {
    let mut total = staged.values().flatten().map(String::len).sum::<usize>();
    for item in edits {
        let edit = item
            .as_object()
            .filter(|obj| {
                obj.keys()
                    .all(|k| matches!(k.as_str(), "path" | "old_text" | "new_text"))
            })
            .ok_or(INVALID)?;
        let path = optional(edit, "path")?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(entry(kind)?);
        if artifact_path_problem(path).is_some() || !text_type(artifact_file_type(path)) {
            return Err(INVALID);
        }
        let old = optional(edit, "old_text")?
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        let new = optional(edit, "new_text")?.ok_or(INVALID)?;
        if !staged.contains_key(path) {
            let file = head
                .files
                .iter()
                .find(|f| f.path == path)
                .ok_or("not_found")?;
            let bytes = read_content_bytes(profile, &file.hash, MAX_DISK_FILE_BYTES)?;
            if bytes.len() as i64 != file.size || state::content_hash(&bytes) != file.hash {
                return Err(FAILED);
            }
            total += bytes.len();
            staged.insert(
                path.to_owned(),
                Some(String::from_utf8(bytes).map_err(|_| INVALID)?),
            );
        }
        let content = staged
            .get_mut(path)
            .and_then(Option::as_mut)
            .ok_or(INVALID)?;
        let index = content
            .find(old)
            .filter(|first| Some(*first) == content.rfind(old))
            .ok_or("conflict")?;
        total = total - old.len() + new.len();
        if total > MAX_VERSION_BYTES
            || content.len() - old.len() + new.len() > MAX_INLINE_FILE_BYTES
        {
            return Err("text_too_long");
        }
        content.replace_range(index..index + old.len(), new);
    }
    Ok(())
}

struct Write<'a> {
    profile: &'a Path,
    project: &'a str,
    ctx: &'a ProfileContext,
    session: &'a str,
    title: Option<&'a str>,
    note: Option<&'a str>,
    at: i64,
}

impl Write<'_> {
    fn update(
        &self,
        conn: &mut Connection,
        args: &Map<String, Value>,
        mut staged: Changes,
    ) -> ResultOf<(Value, Vec<Value>)> {
        let id = optional(args, "id")?
            .filter(|id| is_artifact_id(id))
            .ok_or(INVALID)?;
        let account = self.ctx.account_id.as_deref();
        let head = db::get_found_version(conn, id, None, account)?;
        if head.artifact.project != self.project || head.artifact.deleted_at.is_some() {
            return Err("not_found");
        }
        let mut pages = head.version.pages;
        let mut events = vec![];
        let edits = args
            .get("edits")
            .map(|v| {
                v.as_array()
                    .filter(|a| a.len() <= 50)
                    .map(Vec::as_slice)
                    .ok_or(INVALID)
            })
            .transpose()?
            .unwrap_or_default();
        let base = number(args, "base_version", 1, MAX_VERSION)?;
        let version = if staged.is_empty() && edits.is_empty() {
            if db::rename_artifact(conn, id, self.title.ok_or(INVALID)?, account)? {
                events.push(event_changed());
            }
            head.artifact.head
        } else {
            let base = base.ok_or(INVALID)?;
            if self.ctx.project_files.is_actively_synced(id)
                || self.ctx.project_files.office_link_raw(id).is_some()
                || !db::declaration_at(conn, id, head.artifact.head)?
                    .0
                    .is_empty()
                || head.type_info.as_ref().is_some_and(|t| t.format != 1)
                || head.files.iter().any(|f| f.path == CANVAS_FILE)
                || staged.contains_key(CANVAS_FILE)
            {
                return Err(DENIED);
            }
            let kind = head.type_info.as_ref().map(|t| t.name.as_str());
            apply_edits(self.profile, &head, kind, edits, &mut staged)?;
            let mut names: HashSet<_> = head.files.iter().map(|f| f.path.clone()).collect();
            for (path, text) in &staged {
                if text.is_some() {
                    names.insert(path.clone());
                } else if !names.remove(path) {
                    return Err("not_found");
                }
            }
            let changed_pages = validate_entry(&names, &staged, kind)?;
            pages = changed_pages.unwrap_or(pages);
            let files = staged
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_deref().map(str::as_bytes)))
                .collect();
            let v = db::write_version(
                conn,
                self.profile,
                id,
                base,
                db::VersionEdit {
                    files,
                    pages: changed_pages,
                    expected_type: head.type_info.as_ref(),
                    agent: Some(db::AgentEdit {
                        author: self.session,
                        title: self.title,
                        note: self.note,
                        expected: &head.artifact,
                    }),
                },
                self.at,
                account,
            )
            .map_err(post_commit_err)?;
            events.extend([event_changed(), event_version(id, v)]);
            v
        };
        Ok((
            json!({"id":id,"version":version,"pages":pages,"link":format!("kettu://artifact/{id}"),"places":[],"places_more":0}),
            events,
        ))
    }
}

pub fn call(
    profile: &Path,
    projects: &[(String, String)],
    sessions: &[(String, String)],
    session: &str,
    name: &str,
    args: &Map<String, Value>,
) -> ResultOf<(Value, Vec<Value>)> {
    let schema = schema(name).ok_or("unsupported_op")?;
    if args
        .keys()
        .any(|key| schema["properties"].get(key).is_none())
    {
        return Err("unexpected_field");
    }
    if !check_profile_ready_for_local(profile)? {
        return Err("not_found");
    }
    let ctx = ProfileContext::load(profile, sessions)?;
    if !ctx.sessions_meta.contains_key(session) {
        return Err(DENIED);
    }
    let index = state::read_safe_json(profile, &["state", "sessions.json"], SESSION_BYTES)?
        .ok_or(DENIED)?;
    let caller = index["sessions"]
        .as_array()
        .and_then(|list| list.iter().find(|row| row["id"] == session))
        .ok_or(DENIED)?;
    if caller["origin"] != "user"
        || !caller["bot"].is_null()
        || !caller["task"].is_null()
        || !caller["archivedAt"].is_null()
        || caller["prepared"] == true
    {
        return Err(DENIED);
    }
    let project = caller["projectPath"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(DENIED)?;
    if !is_authorized_project(project, projects) && !ctx.is_scratch(project) {
        return Err(DENIED);
    }
    let legacy = read_legacy_kettu_owner_ids(profile)?;
    if matches!(
        name,
        "list_artifacts" | "read_artifact" | "list_artifact_versions"
    ) {
        let conn = db::open_read(profile)?.ok_or("not_found")?;
        check_legacy_owners(Some(&conn), &legacy)?;
        let reply = if name == "list_artifacts" {
            list(&conn, &ctx, project, args)?
        } else {
            read(profile, &conn, &ctx, project, name, args)?
        };
        return Ok((reply, vec![]));
    }
    let title = optional(args, "title")?.filter(|s| !s.trim().is_empty());
    if title.is_some_and(|text| {
        has_control_chars(text) || longer_codepoints(text, ARTIFACT_TITLE_CHARS)
    }) {
        return Err(INVALID);
    }
    let note = optional(args, "note")?.filter(|s| !s.trim().is_empty());
    if note.is_some_and(|text| longer_codepoints(text, 200) || has_control_chars(text)) {
        return Err(INVALID);
    }
    let kind = optional(args, "type")?;
    if name == "create_artifact_from_type" && kind.is_none() {
        return Err(INVALID);
    }
    let folder = caller["worktree"]["cwd"]
        .as_str()
        .or_else(|| caller["worktree"]["path"].as_str())
        .unwrap_or(project);
    let mut conn = open_write_checked(profile, &legacy)?;
    let at = now_ms();
    let recent: i64 = conn
        .query_row(
            "SELECT count(*) FROM artifact_versions WHERE author=?1 AND created_at>?2",
            rusqlite::params![session, at - 60_000],
            |r| r.get(0),
        )
        .map_err(|_| FAILED)?;
    if recent >= 60 {
        return Err("rate_limited");
    }
    let staged = changes(args, Path::new(folder), name == "update_artifact")?;
    if name == "update_artifact" {
        return Write {
            profile,
            project,
            ctx: &ctx,
            session,
            title,
            note,
            at,
        }
        .update(&mut conn, args, staged);
    }
    let title = title.ok_or(INVALID)?;
    let pages = validate_entry(&staged.keys().cloned().collect(), &staged, kind)?.ok_or(INVALID)?;
    let files = staged
        .into_iter()
        .map(|(path, text)| Ok((path, text.ok_or(INVALID)?.into_bytes())))
        .collect::<ResultOf<Vec<_>>>()?;
    let id = new_artifact_id(at)?;
    let info = kind.map(|name| ArtifactTypeInfo {
        name: name.into(),
        format: 1,
    });
    db::create_artifact(
        &mut conn,
        profile,
        &id,
        project,
        session,
        title,
        &files,
        pages,
        note,
        info.as_ref(),
        at,
        ctx.account_id.as_deref(),
    )
    .map_err(post_commit_err)?;
    let mut result = json!({"id":id,"version":1,"link":format!("kettu://artifact/{id}"),
        "places":[],"places_more":0});
    if let Some(kind) = kind {
        result["type"] = json!(kind);
        result["format"] = json!(1);
    } else {
        result["pages"] = json!(pages);
    }
    Ok((result, vec![event_changed(), event_version(&id, 1)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn account_and_project_grants_are_checked_again_before_each_call() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        crate::desktop::threads::create_if_missing(profile).unwrap();
        let project = profile.join("project");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(profile.join("remote")).unwrap();
        fs::write(
            profile.join("settings.json"),
            r#"{"version":1,"cloud":{"enabled":true},"onboarding":{"done":true}}"#,
        )
        .unwrap();
        fs::write(
            profile.join("state/sessions.json"),
            json!({"version":1,"sessions":[
                {"id":"owner","agentId":"codex","origin":"user","projectPath":project}
            ]})
            .to_string(),
        )
        .unwrap();
        let projects = [(
            project.to_str().unwrap().to_owned(),
            "project-handle".into(),
        )];
        let sessions = [("owner".into(), "session-handle".into())];
        let sign_in = |id: &str| {
            fs::write(profile.join("remote/account.json"),json!({"version":1,"profile":{"id":id,"email":"user@example.invalid"},
                "subscription":"active","token":"synthetic-token","encrypted":false,"plainText":true}).to_string()).unwrap();
        };
        let invoke = |name: &str, args: Value| {
            call(
                profile,
                &projects,
                &sessions,
                "owner",
                name,
                args.as_object().unwrap(),
            )
        };
        sign_in("first");
        let created = invoke(
            "create_artifact",
            json!({"title":"First","html":"<p>Private</p>"}),
        )
        .unwrap()
        .0;
        let read = json!({"id":created["id"]});
        assert_eq!(
            call(
                profile,
                &[],
                &sessions,
                "owner",
                "read_artifact",
                read.as_object().unwrap()
            ),
            Err(DENIED)
        );
        sign_in("second");
        assert_eq!(
            invoke("list_artifacts", json!({})).unwrap().0["artifacts"],
            json!([])
        );
        assert_eq!(invoke("read_artifact", read.clone()), Err("not_found"));
        assert_eq!(
            invoke(
                "update_artifact",
                json!({"id":created["id"],"title":"Denied"})
            ),
            Err("not_found")
        );
        sign_in("first");
        assert_eq!(invoke("read_artifact", read).unwrap().0["title"], "First");
    }

    #[test]
    fn caller_scope_creation_versions_paging_and_visibility() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        crate::desktop::threads::create_if_missing(profile).unwrap();
        let a = profile.join("project-a");
        let b = profile.join("project-b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("greeting.txt"), "hello").unwrap();
        let projects = vec![
            (a.to_str().unwrap().to_owned(), "p1".into()),
            (b.to_str().unwrap().to_owned(), "p2".into()),
        ];
        let sessions = vec![
            ("s1".into(), "one".into()),
            ("s2".into(), "two".into()),
            ("s3".into(), "three".into()),
        ];
        fs::write(
            profile.join("state/sessions.json"),
            json!({"version":1,"sessions":[
                {"id":"s1","origin":"user","projectPath":a,"title":"Owner","agentId":"codex"},
                {"id":"s2","origin":"user","projectPath":b,"agentId":"codex"},
                {"id":"s3","origin":"bot_work","projectPath":a,"agentId":"codex"}
            ]})
            .to_string(),
        )
        .unwrap();
        let invoke = |session: &str, name: &str, args: Value| {
            call(
                profile,
                &projects,
                &sessions,
                session,
                name,
                args.as_object().unwrap(),
            )
        };
        let html = "\u{1f308}<h1>Test</h1>\n";
        let (created, events) = invoke(
            "s1",
            "create_artifact",
            json!({
                "title":"Caf\u{e9}", "html":html, "note":"First",
                "files":[{"path":"data.txt","source":"greeting.txt"}]
            }),
        )
        .unwrap();
        let id = created["id"].as_str().unwrap();
        assert_eq!(events, vec![event_changed(), event_version(id, 1)]);
        assert_eq!(created["link"], format!("kettu://artifact/{id}"));
        let (first, events) = invoke("s1", "read_artifact", json!({"id":id,"limit":2})).unwrap();
        assert!(events.is_empty());
        assert_eq!(first["text"], "\u{1f308}");
        assert_eq!(first["next_offset"], 2);
        let rest = invoke("s1", "read_artifact", json!({"id":id,"offset":2}))
            .unwrap()
            .0;
        assert_eq!(rest["text"], "<h1>Test</h1>\n");
        assert_eq!(rest["next_offset"], Value::Null);
        assert_eq!(
            invoke("s1", "read_artifact", json!({"id":id,"path":"data.txt"}))
                .unwrap()
                .0["text"],
            "hello"
        );
        let versions = invoke("s1", "list_artifact_versions", json!({"id":id}))
            .unwrap()
            .0;
        assert_eq!(versions["versions"][0]["note"], "First");
        assert_eq!(versions["versions"][0]["author"], "Owner");
        assert_eq!(
            invoke("s1", "list_artifacts", json!({"query":"CAFE"}))
                .unwrap()
                .0["artifacts"][0]["id"],
            id
        );
        assert_eq!(
            invoke("s2", "list_artifacts", json!({})).unwrap().0["artifacts"],
            json!([])
        );
        assert_eq!(
            invoke("s2", "read_artifact", json!({"id":id})),
            Err("not_found")
        );
        assert_eq!(invoke("s3", "read_artifact", json!({"id":id})), Err(DENIED));
        assert_eq!(
            invoke("s1", "read_artifact", json!({"id":id,"project":b})),
            Err("unexpected_field")
        );
        assert_eq!(
            invoke(
                "s1",
                "create_artifact",
                json!({"title":"Bad","html":"ok","files":[{"path":"../file","content":"no"}]})
            ),
            Err(INVALID)
        );
        assert_eq!(
            invoke(
                "s1",
                "create_artifact",
                json!({"title":"Bad","html":"ok","files":[{"path":"a.txt","source":"../greeting.txt"}]})
            ),
            Err(INVALID)
        );
        assert_eq!(
            invoke("s1", "list_artifacts", json!({})).unwrap().0["artifacts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let doc = invoke("s1","create_artifact_from_type",json!({
            "title":"Notes","type":"document","files":[{"path":"document.md","content":"# Test"}]
        })).unwrap().0;
        let read = invoke("s1", "read_artifact", json!({"id":doc["id"]}))
            .unwrap()
            .0;
        assert_eq!(read["type"], "document");
        assert_eq!(read["text"], "# Test");
        let (_, events) = invoke(
            "s1",
            "update_artifact",
            json!({
                "id":doc["id"],"base_version":1,
                "edits":[{"old_text":"Test","new_text":"Test v2"}]
            }),
        )
        .unwrap();
        assert_eq!(events[1], event_version(doc["id"].as_str().unwrap(), 2));
        assert_eq!(
            invoke("s1", "read_artifact", json!({"id":doc["id"]}))
                .unwrap()
                .0["text"],
            "# Test v2"
        );
        let edit = json!({
            "id":id,"title":"Renamed","base_version":1,"note":"Second",
            "files":[{"path":"data.txt","remove":true},{"path":"add.txt","content":"new"}],
            "edits":[{"old_text":"Test","new_text":"Title"},{"path":"add.txt","old_text":"new","new_text":"newer"}]
        });
        assert_eq!(
            invoke("s2", "update_artifact", edit.clone()),
            Err("not_found")
        );
        let (updated, events) = invoke("s1", "update_artifact", edit).unwrap();
        assert_eq!(updated["version"], 2);
        assert_eq!(events, vec![event_changed(), event_version(id, 2)]);
        assert_eq!(
            invoke("s1", "read_artifact", json!({"id":id,"path":"data.txt"})),
            Err("not_found")
        );
        let versions = invoke("s1", "list_artifact_versions", json!({"id":id}))
            .unwrap()
            .0;
        assert_eq!(versions["versions"][0]["author"], "Owner");
        assert_eq!(versions["versions"][0]["note"], "Second");
        assert_eq!(
            invoke("s1", "read_artifact", json!({"id":id,"path":"add.txt"}))
                .unwrap()
                .0["text"],
            "newer"
        );
        assert_eq!(
            invoke(
                "s1",
                "update_artifact",
                json!({"id":id,"base_version":1,"html":"stale"})
            ),
            Err("conflict")
        );
        assert_eq!(
            invoke(
                "s1",
                "update_artifact",
                json!({
                    "id":id,"base_version":2,"title":"Must not persist","html":"change",
                    "edits":[{"old_text":"change","new_text":"repeat repeat"},{"old_text":"repeat","new_text":"no"}]
                })
            ),
            Err("conflict")
        );
        let read = invoke("s1", "read_artifact", json!({"id":id})).unwrap().0;
        assert_eq!(read["version"], 2);
        assert_eq!(read["title"], "Renamed");
        assert_eq!(read["text"], html.replace("Test", "Title"));
        assert_eq!(
            invoke("s1", "read_artifact", json!({"id":id,"version":1}))
                .unwrap()
                .0["text"],
            html
        );
        let (renamed, events) =
            invoke("s1", "update_artifact", json!({"id":id,"title":"New name"})).unwrap();
        assert_eq!(renamed["version"], 2);
        assert_eq!(events, vec![event_changed()]);
    }
}
