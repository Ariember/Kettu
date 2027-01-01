//! Validate an HTTP head before starting a worker. The service checks it again,
//! including subsequent keep-alive requests and credentials rotated while hot.
use super::*;
use httparse::{Request, Status};

const HEAD_LIMIT: usize = 16 * 1024;
const CLI_BODY_LIMIT: usize = 16 * 1024 * 1024;

pub(super) enum Incoming {
    Forward(Vec<u8>),
    Cli(Value),
}

pub(super) async fn reply(stream: &mut TcpStream, status: u16, data: &Value) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let body = data.to_string();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await
}

pub(super) async fn refuse(stream: &mut TcpStream, code: u16) -> io::Result<()> {
    let reason = match code {
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    let extra = if code == 401 {
        "WWW-Authenticate: Bearer\r\n"
    } else {
        ""
    };
    let text = format!(
        "HTTP/1.1 {code} {reason}\r\n{extra}Connection: close\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(text.as_bytes()).await?;
    // A client can still be writing the POST body when the head is refused.
    // On Windows, closing a socket with unread data resets the connection and
    // can discard the HTTP error. Send EOF first, then discard in-flight bytes
    // without parsing, buffering or waiting indefinitely for an untrusted peer.
    stream.shutdown(Shutdown::Write)?;
    let _ = timeout(Duration::from_millis(250), async {
        let mut remaining = kettu_host_core::desktop::runtime::builtin::MAX_BODY_BYTES;
        let mut chunk = [0u8; 8192];
        while remaining != 0 {
            let limit = remaining.min(chunk.len());
            let read = stream.read(&mut chunk[..limit]).await?;
            if read == 0 {
                break;
            }
            remaining -= read;
        }
        Ok(())
    })
    .await;
    Ok(())
}

enum Route {
    Forward,
    Cli(usize),
}

// Called only after read() has authenticated the terminal bearer, Host and
// Origin on the private bridge port. This route never accepts a turn grant.
pub(super) fn stdio_offset(bytes: &[u8]) -> Result<usize, u16> {
    let mut headers = [httparse::EMPTY_HEADER; 128];
    let mut head = Request::new(&mut headers);
    let Ok(Status::Complete(offset)) = head.parse(bytes) else {
        return Err(400);
    };
    if head.method != Some("GET") || head.path != Some("/bridge/kettu") || head.version != Some(1) {
        return Err(404);
    }
    let one = |name: &str| {
        let mut fields = head
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        let value = fields.next().map(|h| h.value);
        if fields.next().is_some() {
            Err(400u16)
        } else {
            Ok(value)
        }
    };
    if one("kettu-session")?.is_some() || one("mcp-session-id")?.is_some() {
        return Err(403);
    }
    if !one("upgrade")?.is_some_and(|v| v.eq_ignore_ascii_case(b"kettu-mcp"))
        || !one("connection")?.is_some_and(|v| v.eq_ignore_ascii_case(b"Upgrade"))
        || one("kettu-cwd")?.is_none()
        || one("content-length")?.is_some()
        || one("transfer-encoding")?.is_some()
        || one("expect")?.is_some()
    {
        return Err(400);
    }
    // The client's cwd and optional label confer no identity or project access.
    let _ = one("kettu-agent")?;
    Ok(offset)
}

fn authorize(head: &Request<'_, '_>, port: u16, token: &str, external: bool) -> Result<Route, u16> {
    let header = |name: &str| {
        let mut matches = head
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        let value = matches.next().map(|h| h.value);
        if matches.next().is_some() {
            Err(400u16)
        } else {
            Ok(value)
        }
    };
    if header("origin")?.is_some() {
        return Err(403);
    }
    let host = header("host")?.ok_or(403u16)?;
    if host != format!("127.0.0.1:{port}").as_bytes()
        && !(external && host == format!("localhost:{port}").as_bytes())
    {
        return Err(403);
    }
    let auth = header("authorization")?
        .and_then(|value| value.strip_prefix(b"Bearer "))
        .ok_or(401u16)?;
    if !secrets::matches(auth, token) {
        return Err(401);
    }
    let length = header("content-length")?
        .map(|raw| {
            let digits = std::str::from_utf8(raw).map_err(|_| 400u16)?;
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(400u16);
            }
            digits.parse::<usize>().map_err(|_| 400u16)
        })
        .transpose()?;
    let transfer = header("transfer-encoding")?.is_some();
    if length.is_some() && transfer {
        return Err(400);
    }
    let path = head
        .path
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default();
    if external {
        return if path == "/mcp" && header("upgrade")?.is_none() {
            Ok(Route::Forward)
        } else {
            Err(404)
        };
    }
    if path.starts_with("/bridge/")
        && head.method == Some("GET")
        && header("upgrade")?.is_some_and(|s| s.eq_ignore_ascii_case(b"kettu-mcp"))
    {
        return Ok(Route::Forward);
    }
    if path != "/cli/agents" {
        return Err(404);
    }
    if head.method != Some("POST") {
        return Err(405);
    }
    let json = header("content-type")?
        .and_then(|s| std::str::from_utf8(s).ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if json
        && header("expect")?.is_none()
        && header("upgrade")?.is_none()
        && let Some(n) = length
    {
        return if n > CLI_BODY_LIMIT {
            Err(413)
        } else {
            Ok(Route::Cli(n))
        };
    }
    Err(400)
}

pub(super) async fn read(
    stream: &mut TcpStream,
    external: bool,
    endpoint: &Endpoint,
) -> io::Result<Option<Incoming>> {
    let mut bytes = Vec::with_capacity(1024);
    let mut chunk = [0; 2048];
    let (offset, route) = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        let scan = bytes.len().saturating_sub(3);
        bytes.extend_from_slice(&chunk[..n]);
        if bytes[scan..].windows(4).any(|w| w == b"\r\n\r\n") {
            let mut headers = [httparse::EMPTY_HEADER; 128];
            let mut head = Request::new(&mut headers);
            let Ok(Status::Complete(len)) = head.parse(&bytes) else {
                refuse(stream, 400).await?;
                return Ok(None);
            };
            if len > HEAD_LIMIT {
                refuse(stream, 431).await?;
                return Ok(None);
            }
            let route = if external {
                let Some(port) = &endpoint.ports.external else {
                    return Err(io::ErrorKind::InvalidInput.into());
                };
                let profile = endpoint.profile.clone();
                match smol::unblock(move || secrets::external_token(&profile)).await {
                    Ok(Some(key)) => authorize(&head, port.port, &key, true),
                    _ => Err(503),
                }
            } else {
                authorize(&head, endpoint.ports.port, &endpoint.ports.key, false)
            };
            break (len, route);
        }
        if bytes.len() >= HEAD_LIMIT {
            refuse(stream, 431).await?;
            return Ok(None);
        }
    };
    match route {
        Err(code) => {
            refuse(stream, code).await?;
            Ok(None)
        }
        Ok(Route::Cli(size)) if !endpoint.hot.load(Ordering::Acquire) => {
            // Grow with the data received, never with the advertised size.
            while bytes.len() < offset + size {
                let mut chunk = [0u8; 8192];
                let count = (offset + size - bytes.len()).min(chunk.len());
                let n = stream.read(&mut chunk[..count]).await?;
                if n == 0 {
                    return Ok(None);
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            if bytes.len() == offset + size
                && let Ok(data) = serde_json::from_slice::<Value>(&bytes[offset..])
                && !endpoint.hot.load(Ordering::Acquire)
            {
                let response = if data["action"] == "status" {
                    json!({"ok":true,"data":{"enabled":endpoint.config.cli}})
                } else if endpoint.native_only
                    && endpoint.cli.is_none()
                    && endpoint.config.cli
                    && data["action"] == "list"
                    && data.as_object().is_some_and(|o| {
                        o.keys()
                            .all(|k| matches!(k.as_str(), "action" | "agent" | "host"))
                    })
                    && (data["host"].is_null()
                        || matches!(data["host"].as_str(), Some("self" | "local" | "this")))
                    && (data["agent"].is_null() || data["agent"].is_string())
                {
                    let profile = endpoint.profile.clone();
                    let lookup = smol::unblock(move || {
                        let (raw, _) = settings::load_settings(&profile, false, None)?;
                        let agents = agents::agents(&profile, &registered_agents(&raw))?;
                        let roles = kettu_host_core::desktop::workflows::execution::role_summaries(
                            &profile,
                        )?;
                        Ok::<_, &'static str>((agents, roles))
                    })
                    .await;
                    match lookup {
                        Ok((frame, roles)) => {
                            let agents:Vec<_>=frame["agents"].as_array().into_iter().flatten()
                                .filter(|a|data["agent"].is_null() || a["id"]==data["agent"])
                                .map(|a|json!({"id":a["id"],"name":a["name"],
                                    "harness":a["id"].as_str().and_then(|s|s.split('~').next()),
                                    "status":a["state"],"modes":a["modes"],"models":a["models"],"efforts":a["efforts"]})).collect();
                            json!({"ok":true,"data":{"hostId":null,"hostName":null,"agents":agents,"roles":roles}})
                        }
                        Err(_) => {
                            json!({"ok":false,"error":{"code":"request_failed","message":"Could not list agents."}})
                        }
                    }
                } else if endpoint.cli.is_some() {
                    if !endpoint.config.cli {
                        let failure = json!({"ok":false,"error":{"code":"disabled","message":"Agent CLI access is disabled."}});
                        reply(stream, 403, &failure).await?;
                        return Ok(None);
                    }
                    return Ok(Some(Incoming::Cli(data)));
                } else {
                    return Ok(Some(Incoming::Forward(bytes)));
                };
                reply(stream, 200, &response).await?;
                return Ok(None);
            }
            refuse(stream, 400).await?;
            Ok(None)
        }
        Ok(_) => Ok(Some(Incoming::Forward(bytes))),
    }
}
