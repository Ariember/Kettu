//! Native `action: "mediaOpen"` handler mirroring `live-files.ts::case 'mediaOpen'`
//! and `src/agent-host/media.ts::MediaService::open`.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};

use super::agent_files::SessionScope;
use super::outside::{canonical_display, is_strictly_inside_abs, os_home_dir, safe_outside_path};
use super::preview::inspect_media_open_file;
use super::{
    CanonicalRoot, check_optional_fields, is_gone_error, is_safe_path, is_sensitive_file,
    is_symlink_or_reparse, path_key, validate_root, within_key,
};

const MAX_ENTRY_JSON_BYTES: u64 = 4 * 1024 * 1024;

fn percent_decode_uri_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn resolve_candidate(root: &Path, written: &str, home: Option<&str>) -> Option<PathBuf> {
    if written.is_empty() || written.contains('\0') {
        return None;
    }
    if written.as_bytes().len() >= 5 && written.as_bytes()[..5].eq_ignore_ascii_case(b"file:") {
        return None;
    }
    if written.starts_with("//") || written.starts_with(r"\\") || written.starts_with(r"\??\") {
        return None;
    }
    if let Some(rest) = written.strip_prefix("~/").or_else(|| {
        if cfg!(windows) {
            written.strip_prefix(r"~\")
        } else {
            None
        }
    }) {
        let home_dir = home?;
        return Some(Path::new(home_dir).join(rest));
    }
    if Path::new(written).is_absolute() {
        return Some(PathBuf::from(written));
    }
    if cfg!(windows) {
        let b = written.as_bytes();
        if written.starts_with(['/', '\\'])
            || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        {
            return None;
        }
    }
    Some(root.join(written))
}

fn build_candidates(root: &Path, written: &str, home: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(c) = resolve_candidate(root, written, home) {
        out.push(c);
    }
    if written.contains('%')
        && let Some(decoded) = percent_decode_uri_path(written)
        && decoded != written
        && let Some(c) = resolve_candidate(root, &decoded, home)
        && !out.contains(&c)
    {
        out.push(c);
    }
    out
}

fn is_candidate_inside(canonical_root: &CanonicalRoot, candidate: &Path) -> bool {
    let root_str = canonical_display(&canonical_root.path);
    let cand_str = canonical_display(candidate);
    is_strictly_inside_abs(&cand_str, &root_str, cfg!(windows))
}

fn open_threads_readonly(profile: &Path) -> Option<Connection> {
    let state = profile.join("state");
    let db = state.join("threads.db");
    let meta = fs::symlink_metadata(&db).ok()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return None;
    }
    for suffix in ["threads.db-wal", "threads.db-shm", "threads.db-journal"] {
        if let Ok(m) = fs::symlink_metadata(state.join(suffix))
            && (is_symlink_or_reparse(&m) || !m.is_file())
        {
            return None;
        }
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db, flags).ok()?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .ok()?;
    Some(conn)
}

fn session_mentions_text(conn: &Connection, session_id: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let has_zstd = conn
        .prepare("SELECT json_zstd FROM entries LIMIT 0")
        .is_ok();
    let sql = if has_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 ORDER BY pos DESC"
    } else {
        "SELECT json, NULL FROM entries WHERE session_id = ?1 ORDER BY pos DESC"
    };
    let Ok(mut stmt) = conn.prepare(sql) else {
        return false;
    };
    let Ok(mut rows) = stmt.query([session_id]) else {
        return false;
    };
    while let Ok(Some(row)) = rows.next() {
        let plain: String = row.get(0).unwrap_or_default();
        if plain.contains(needle) {
            return true;
        }
        let zstd_blob: Option<Vec<u8>> = row.get(1).ok().flatten();
        if let Some(blob) = zstd_blob
            && !blob.is_empty()
            && let Ok(mut decoder) = zstd::stream::read::Decoder::new(blob.as_slice())
        {
            let mut buf = Vec::new();
            if (&mut decoder)
                .take(MAX_ENTRY_JSON_BYTES)
                .read_to_end(&mut buf)
                .is_ok()
                && let Ok(text) = std::str::from_utf8(&buf)
                && text.contains(needle)
            {
                return true;
            }
        }
    }
    false
}

fn session_names_written(profile: Option<&Path>, session_id: &str, written: &str) -> bool {
    let Some(profile) = profile else {
        return false;
    };
    let Some(conn) = open_threads_readonly(profile) else {
        return false;
    };
    if session_mentions_text(&conn, session_id, written) {
        return true;
    }
    let last_slash = written.rfind('/');
    let last_bslash = if cfg!(windows) {
        written.rfind('\\')
    } else {
        None
    };
    let cut = match (last_slash, last_bslash) {
        (Some(a), Some(b)) => a.max(b) + 1,
        (Some(a), None) | (None, Some(a)) => a + 1,
        (None, None) => 0,
    };
    if cut >= 2 && cut < written.len() {
        let folder = &written[..cut];
        let name = &written[cut..];
        if session_mentions_text(&conn, session_id, folder)
            && session_mentions_text(&conn, session_id, name)
        {
            return true;
        }
    }
    false
}

pub(super) fn handle_media_open(
    profile: Option<&Path>,
    workspace_root: &Path,
    session_scope: SessionScope<'_>,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &[])?;
    let raw_path = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| is_safe_path(p) || safe_outside_path(p))
        .ok_or("invalid_path")?;

    let SessionScope::Bound(Some(session_id)) = session_scope else {
        return Err("operation_restricted");
    };
    if session_id.is_empty() {
        return Err("operation_restricted");
    }

    let canonical_root = validate_root(workspace_root)?;
    let home = os_home_dir();
    let candidates = build_candidates(&canonical_root.path, raw_path, home.as_deref());

    let mut named_cache: Option<bool> = None;
    let mut check_allowed = |path: &Path| -> bool {
        if is_candidate_inside(&canonical_root, path) {
            return true;
        }
        *named_cache.get_or_insert_with(|| session_names_written(profile, session_id, raw_path))
    };

    let mut real: Option<PathBuf> = None;
    let mut refused = candidates.is_empty();
    for candidate in &candidates {
        if !check_allowed(candidate) {
            refused = true;
            continue;
        }
        match fs::canonicalize(candidate) {
            Ok(p) => {
                real = Some(p);
                break;
            }
            Err(err) if is_gone_error(&err) => continue,
            Err(_) => return Err("request_failed"),
        }
    }

    let Some(real_path) = real else {
        return Ok(json!({ "status": if refused { "forbidden" } else { "not_found" } }));
    };
    if !within_key(&canonical_root.key, &path_key(&real_path)) && !check_allowed(&real_path) {
        return Ok(json!({ "status": "forbidden" }));
    }

    let meta = match fs::metadata(&real_path) {
        Ok(m) => m,
        Err(err) if is_gone_error(&err) => return Ok(json!({ "status": "not_found" })),
        Err(_) => return Err("request_failed"),
    };
    if !meta.is_file() {
        return Ok(json!({ "status": "not_found" }));
    }

    let file_name = real_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw_path);
    let can_load_inline = is_safe_path(raw_path) && !is_sensitive_file(raw_path);
    let Some((grant, preview)) = inspect_media_open_file(&real_path, file_name, can_load_inline)?
    else {
        return Ok(json!({ "status": "not_media" }));
    };

    let mut out = Map::new();
    out.insert("status".to_owned(), json!("granted"));
    out.insert("grant".to_owned(), grant);
    if let Some(prev) = preview {
        out.insert("preview".to_owned(), prev);
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_png() -> Vec<u8> {
        vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d,
            0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ]
    }

    #[test]
    fn media_open_grants_project_media_rejects_unmentioned_outside_and_checks_threads_db() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let ws = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(profile.join("state")).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let png = minimal_png();
        fs::write(ws.join("shot.png"), &png).unwrap();
        fs::write(ws.join("notes.txt"), b"hello").unwrap();
        fs::write(outside.join("ext.png"), &png).unwrap();
        let ws_str = ws.to_string_lossy().into_owned();
        let ext_str = canonical_display(&fs::canonicalize(outside.join("ext.png")).unwrap());

        // Requires bound non-empty session.
        let req_in = json!({ "action": "mediaOpen", "project": ws_str, "path": "shot.png" });
        assert_eq!(
            handle_media_open(
                Some(&profile),
                &ws,
                SessionScope::Bound(None),
                req_in.as_object().unwrap()
            ),
            Err("operation_restricted")
        );

        // In-project PNG is granted with verified inline preview.
        let granted = handle_media_open(
            Some(&profile),
            &ws,
            SessionScope::Bound(Some("s1")),
            req_in.as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(granted["status"], "granted");
        assert_eq!(granted["grant"]["kind"], "image");
        assert_eq!(granted["grant"]["mimeType"], "image/png");
        assert_eq!(granted["preview"]["kind"], "image");
        assert_eq!(granted["preview"]["width"], 1);
        assert_eq!(granted["preview"]["height"], 1);

        // Non-media file -> not_media; missing -> not_found.
        let req_txt = json!({ "action": "mediaOpen", "project": ws_str, "path": "notes.txt" });
        assert_eq!(
            handle_media_open(
                Some(&profile),
                &ws,
                SessionScope::Bound(Some("s1")),
                req_txt.as_object().unwrap(),
            )
            .unwrap(),
            json!({ "status": "not_media" })
        );
        let req_missing =
            json!({ "action": "mediaOpen", "project": ws_str, "path": "missing.png" });
        assert_eq!(
            handle_media_open(
                Some(&profile),
                &ws,
                SessionScope::Bound(Some("s1")),
                req_missing.as_object().unwrap(),
            )
            .unwrap(),
            json!({ "status": "not_found" })
        );

        // Outside path unmentioned in session -> forbidden.
        let req_ext = json!({ "action": "mediaOpen", "project": ws_str, "path": ext_str });
        assert_eq!(
            handle_media_open(
                Some(&profile),
                &ws,
                SessionScope::Bound(Some("s1")),
                req_ext.as_object().unwrap(),
            )
            .unwrap(),
            json!({ "status": "forbidden" })
        );

        // Once mentioned in threads.db for s1 -> granted (without inline preview for outside).
        let conn = Connection::open(profile.join("state/threads.db")).unwrap();
        conn.execute_batch("CREATE TABLE entries (session_id TEXT, pos INTEGER, json TEXT);")
            .unwrap();
        conn.execute(
            "INSERT INTO entries (session_id, pos, json) VALUES (?1, 1, ?2)",
            rusqlite::params!["s1", format!("saved screenshot at {ext_str}")],
        )
        .unwrap();
        drop(conn);

        let ext_granted = handle_media_open(
            Some(&profile),
            &ws,
            SessionScope::Bound(Some("s1")),
            req_ext.as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(ext_granted["status"], "granted");
        assert_eq!(ext_granted["grant"]["mimeType"], "image/png");
        assert!(ext_granted.get("preview").is_none());
    }

    #[test]
    fn resolve_candidate_handles_multibyte_utf8_names() {
        let root = Path::new("/workspace");
        assert_eq!(
            resolve_candidate(root, "图片 1.png", None),
            Some(root.join("图片 1.png"))
        );
        assert_eq!(resolve_candidate(root, "FILE:///etc/passwd", None), None);
    }
}
