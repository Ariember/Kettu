//! Read-only loopback HTTP preview server for `action: "htmlPreview"`.
//!
//! Mirrors `src/agent-host/html-preview.ts` and `src/shared/html-preview.ts`:
//! each active session receives an unguessable 24-byte base64url token served on
//! `127.0.0.1:<ephemeral>`. Only GET and HEAD are allowed, `Host` must match the
//! loopback address, symlinks cannot escape the session workspace, and VCS/secret/hidden
//! filenames are refused while allowing ordinary dot-prefixed directories (e.g. `.answers/`).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};

use super::{
    CanonicalRoot, check_optional_fields, is_html_path, is_sensitive_file, path_key,
    require_safe_path, validate_root, within_key,
};

const TOKEN_BYTES: usize = 24;
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_LINES: usize = 64;
const MAX_STREAM_CHUNK: usize = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

const SENSITIVE_DIRECTORIES: &[&str] =
    &[".hg", ".svn", ".ssh", ".aws", ".gnupg", ".kube", ".docker"];

const SENSITIVE_FILENAMES: &[&str] = &[
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    ".netrc",
    ".pypirc",
    ".git-credentials",
    ".htpasswd",
    ".pgpass",
    "authstore.enc",
    "antigravity-oauth-token",
    "antigravity-oauth-token-unified",
    "antigravity-oauth-token-unified-session",
    "antigravity-unified-session",
    "jetski-standalone-oauth-token",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    "credentials",
];

const SENSITIVE_EXTENSIONS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"];

fn match_key(segment: &str) -> String {
    let trimmed = if cfg!(windows) {
        segment.trim_end_matches(['.', ' '])
    } else {
        segment
    };
    trimmed.to_ascii_lowercase()
}

fn is_env_segment(key: &str) -> bool {
    let Some(rest) = key.strip_prefix(".env") else {
        return false;
    };
    rest.is_empty() || rest.eq_ignore_ascii_case("rc") || rest.starts_with(['.', '_', '-'])
}

/// Validates already-split path segments inside a session's project folder,
/// mirroring `checkPreviewSegments` in `src/shared/html-preview.ts`.
pub(super) fn check_preview_segments(segments: &[String]) -> bool {
    if segments.is_empty() {
        return false;
    }
    for segment in segments {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains('\0')
            || segment.contains('/')
        {
            return false;
        }
        if cfg!(windows) && segment.contains(['\\', ':']) {
            return false;
        }
    }
    for segment in segments {
        let key = match_key(segment);
        if key == ".git" || SENSITIVE_DIRECTORIES.contains(&key.as_str()) || is_env_segment(&key) {
            return false;
        }
    }
    let file_name = &segments[segments.len() - 1];
    let file_key = match_key(file_name);
    if SENSITIVE_FILENAMES.contains(&file_key.as_str())
        || SENSITIVE_EXTENSIONS
            .iter()
            .any(|ext| file_key.ends_with(ext))
        || file_name.starts_with('.')
    {
        return false;
    }
    true
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode_segment(seg: &str) -> Option<String> {
    let bytes = seg.as_bytes();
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

fn resolve_preview_file(
    root: &CanonicalRoot,
    segments: &[String],
) -> Result<Option<(PathBuf, u64)>, &'static str> {
    if !check_preview_segments(segments) {
        return Err("operation_restricted");
    }
    let mut target = root.path.clone();
    for seg in segments {
        target.push(seg);
    }
    let real = match fs::canonicalize(&target) {
        Ok(p) => p,
        Err(err) if super::is_gone_error(&err) => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if !within_key(&root.key, &path_key(&real)) {
        return Err("operation_restricted");
    }
    let Ok(rel) = real.strip_prefix(&root.path) else {
        return Err("operation_restricted");
    };
    let rel_segments: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    if !check_preview_segments(&rel_segments) {
        return Err("operation_restricted");
    }
    let meta = match fs::metadata(&real) {
        Ok(m) => m,
        Err(err) if super::is_gone_error(&err) => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if !meta.is_file() {
        return Ok(None);
    }
    Ok(Some((real, meta.len())))
}

fn content_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("xml") => "application/xml; charset=utf-8",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

struct TokenGrant {
    row_id: usize,
    session_id: String,
    root: CanonicalRoot,
}

#[derive(Default)]
struct ServerRoutes {
    by_session: HashMap<String, String>,
    by_token: HashMap<String, TokenGrant>,
}

struct RunningServer {
    port: u16,
    stop: Arc<AtomicBool>,
    routes: Arc<Mutex<ServerRoutes>>,
    thread: Option<JoinHandle<()>>,
}

impl RunningServer {
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake blocking accept on loopback.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Ephemeral loopback HTML preview server owned by `Files`.
#[derive(Default)]
pub(super) struct HtmlPreviewServer {
    running: Option<RunningServer>,
}

impl HtmlPreviewServer {
    pub(super) fn detach(&mut self, row_id: usize) {
        let Some(srv) = &self.running else {
            return;
        };
        if let Ok(mut routes) = srv.routes.lock() {
            let mut drop_tokens = Vec::new();
            for (token, grant) in &routes.by_token {
                if grant.row_id == row_id {
                    drop_tokens.push((token.clone(), grant.session_id.clone()));
                }
            }
            for (token, sid) in drop_tokens {
                routes.by_token.remove(&token);
                if routes.by_session.get(&sid).is_some_and(|t| t == &token) {
                    routes.by_session.remove(&sid);
                }
            }
        }
    }

    pub(super) fn clear(&mut self) {
        if let Some(mut srv) = self.running.take() {
            srv.shutdown();
        }
    }

    fn ensure_started(&mut self) -> Result<(u16, Arc<Mutex<ServerRoutes>>), &'static str> {
        if let Some(srv) = &self.running {
            return Ok((srv.port, Arc::clone(&srv.routes)));
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "request_failed")?;
        let port = listener.local_addr().map_err(|_| "request_failed")?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let routes = Arc::new(Mutex::new(ServerRoutes::default()));
        let stop_bg = Arc::clone(&stop);
        let routes_bg = Arc::clone(&routes);

        let handle = thread::Builder::new()
            .name("oinas-html-preview".to_owned())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        continue;
                    };
                    let routes_req = Arc::clone(&routes_bg);
                    let _ = thread::Builder::new()
                        .name("oinas-html-preview-req".to_owned())
                        .spawn(move || handle_http_connection(stream, &routes_req));
                }
            })
            .map_err(|_| "request_failed")?;

        self.running = Some(RunningServer {
            port,
            stop,
            routes: Arc::clone(&routes),
            thread: Some(handle),
        });
        Ok((port, routes))
    }

    pub(super) fn handle_html_preview(
        &mut self,
        workspace_root: &Path,
        row_id: usize,
        session: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        check_optional_fields(body, &["path"], &[])?;
        let rel = require_safe_path(body, "path")?;
        if !is_html_path(rel) || is_sensitive_file(rel) {
            return Err("operation_restricted");
        }
        let Some(session_id) = session.filter(|s| !s.is_empty()) else {
            return Err("operation_restricted");
        };
        let segments: Vec<String> = rel.split('/').map(str::to_owned).collect();
        if !check_preview_segments(&segments) {
            return Err("operation_restricted");
        }
        let canonical_root = validate_root(workspace_root)?;
        if resolve_preview_file(&canonical_root, &segments)?.is_none() {
            return Err("not_found");
        }

        let (port, routes) = self.ensure_started()?;
        let token = {
            let mut guard = routes.lock().map_err(|_| "request_failed")?;
            if let Some(existing) = guard.by_session.get(session_id).cloned() {
                if let Some(grant) = guard.by_token.get_mut(&existing) {
                    grant.row_id = row_id;
                    grant.root = canonical_root;
                }
                existing
            } else {
                let mut raw = [0u8; TOKEN_BYTES];
                getrandom::fill(&mut raw).map_err(|_| "request_failed")?;
                let tok = URL_SAFE_NO_PAD.encode(raw);
                guard.by_session.insert(session_id.to_owned(), tok.clone());
                guard.by_token.insert(
                    tok.clone(),
                    TokenGrant {
                        row_id,
                        session_id: session_id.to_owned(),
                        root: canonical_root,
                    },
                );
                tok
            }
        };

        let encoded: Vec<String> = segments.iter().map(|s| percent_encode_segment(s)).collect();
        let url = format!("http://127.0.0.1:{port}/{token}/{}", encoded.join("/"));
        Ok(json!({ "url": url }))
    }
}

fn is_valid_loopback_host(host: &str) -> bool {
    let Some(port_str) = host.strip_prefix("127.0.0.1:") else {
        return false;
    };
    !port_str.is_empty() && port_str.len() <= 5 && port_str.bytes().all(|b| b.is_ascii_digit())
}

fn write_status(stream: &mut TcpStream, code: u16, reason: &str, extra: &str) {
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         {extra}\
         Content-Length: 0\r\n\
         Connection: close\r\n\r\n"
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_http_connection(mut stream: TcpStream, routes: &Arc<Mutex<ServerRoutes>>) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    let Ok(n) = (&mut reader)
        .take(MAX_REQUEST_LINE_BYTES as u64)
        .read_line(&mut req_line)
    else {
        return;
    };
    if n == 0 || n >= MAX_REQUEST_LINE_BYTES {
        return;
    }

    let mut parts = req_line
        .trim_end_matches(['\r', '\n'])
        .split_ascii_whitespace();
    let (Some(method), Some(raw_target)) = (parts.next(), parts.next()) else {
        write_status(&mut stream, 400, "Bad Request", "");
        return;
    };

    let mut host_header: Option<String> = None;
    for _ in 0..MAX_HEADER_LINES {
        let mut line = String::new();
        let Ok(hn) = (&mut reader)
            .take(MAX_REQUEST_LINE_BYTES as u64)
            .read_line(&mut line)
        else {
            return;
        };
        if hn == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("host")
        {
            host_header = Some(v.trim().to_owned());
        }
    }

    if method != "GET" && method != "HEAD" {
        write_status(
            &mut stream,
            405,
            "Method Not Allowed",
            "Allow: GET, HEAD\r\n",
        );
        return;
    }
    if !host_header.as_deref().is_some_and(is_valid_loopback_host) {
        write_status(&mut stream, 403, "Forbidden", "");
        return;
    }

    let target = raw_target.split('?').next().unwrap_or("");
    let Some(stripped) = target.strip_prefix('/') else {
        write_status(&mut stream, 404, "Not Found", "");
        return;
    };
    let mut seg_iter = stripped.split('/');
    let token = seg_iter.next().unwrap_or("");
    let rest: Vec<&str> = seg_iter.collect();
    if token.is_empty() || rest.is_empty() {
        write_status(&mut stream, 404, "Not Found", "");
        return;
    }

    let root = {
        let Ok(guard) = routes.lock() else {
            write_status(&mut stream, 500, "Internal Server Error", "");
            return;
        };
        guard.by_token.get(token).map(|g| g.root.clone())
    };
    let Some(root) = root else {
        write_status(&mut stream, 404, "Not Found", "");
        return;
    };

    let mut decoded = Vec::with_capacity(rest.len());
    for raw_seg in rest {
        let Some(dec) = percent_decode_segment(raw_seg) else {
            write_status(&mut stream, 404, "Not Found", "");
            return;
        };
        decoded.push(dec);
    }

    let Ok(Some((real, size))) = resolve_preview_file(&root, &decoded) else {
        write_status(&mut stream, 404, "Not Found", "");
        return;
    };

    let content_type = content_type_for(&real);
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {size}\r\n\
         Connection: close\r\n\r\n"
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    if method == "HEAD" || size == 0 {
        let _ = stream.flush();
        return;
    }

    let Ok(mut file) = File::open(&real) else {
        return;
    };
    let mut remaining = size;
    let mut buf = [0u8; MAX_STREAM_CHUNK];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        match file.read(&mut buf[..to_read]) {
            Ok(0) => break,
            Ok(read_n) => {
                if stream.write_all(&buf[..read_n]).is_err() {
                    break;
                }
                remaining -= read_n as u64;
            }
            Err(_) => break,
        }
    }
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_preview_serves_loopback_pages_and_blocks_secrets_and_detach() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(ws.join(".answers")).unwrap();
        fs::write(ws.join(".answers/index.html"), "<h1>ok</h1>").unwrap();
        fs::write(ws.join(".env"), "SECRET=1").unwrap();
        let ws_str = ws.to_string_lossy().into_owned();

        let mut srv = HtmlPreviewServer::default();
        // Unbound session is rejected.
        let req =
            json!({ "action": "htmlPreview", "project": ws_str, "path": ".answers/index.html" });
        assert_eq!(
            srv.handle_html_preview(&ws, 1, None, req.as_object().unwrap()),
            Err("operation_restricted")
        );
        // Non-HTML file is rejected.
        let bad = json!({ "action": "htmlPreview", "project": ws_str, "path": ".env" });
        assert_eq!(
            srv.handle_html_preview(&ws, 1, Some("s1"), bad.as_object().unwrap()),
            Err("operation_restricted")
        );
        // Missing HTML file returns not_found.
        let missing = json!({ "action": "htmlPreview", "project": ws_str, "path": "nope.html" });
        assert_eq!(
            srv.handle_html_preview(&ws, 1, Some("s1"), missing.as_object().unwrap()),
            Err("not_found")
        );

        let ok = srv
            .handle_html_preview(&ws, 1, Some("s1"), req.as_object().unwrap())
            .unwrap();
        let url = ok["url"].as_str().unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));

        // Parse host:port and path and fetch over loopback.
        let without_scheme = url.strip_prefix("http://").unwrap();
        let (addr, path_part) = without_scheme.split_once('/').unwrap();
        let mut conn = TcpStream::connect(addr).unwrap();
        let raw_req =
            format!("GET /{path_part} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        conn.write_all(raw_req.as_bytes()).unwrap();
        let mut resp = String::new();
        conn.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp.contains("text/html; charset=utf-8"));
        assert!(resp.ends_with("<h1>ok</h1>"));

        // Non-loopback Host header returns 403.
        let mut bad_host = TcpStream::connect(addr).unwrap();
        let bad_req =
            format!("GET /{path_part} HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n");
        bad_host.write_all(bad_req.as_bytes()).unwrap();
        let mut bad_resp = String::new();
        bad_host.read_to_string(&mut bad_resp).unwrap();
        assert!(bad_resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));

        // Detaching the row invalidates the session token (404).
        srv.detach(1);
        let mut after = TcpStream::connect(addr).unwrap();
        after.write_all(raw_req.as_bytes()).unwrap();
        let mut after_resp = String::new();
        after.read_to_string(&mut after_resp).unwrap();
        assert!(after_resp.starts_with("HTTP/1.1 404 Not Found\r\n"));
    }
}
