//! Validate an HTTP head before starting a worker. The service checks it again,
//! including subsequent keep-alive requests and credentials rotated while hot.
use super::*;
use httparse::{Request, Status};

const HEAD_LIMIT: usize = 16 * 1024;
const STATUS_LIMIT: usize = 1024;

pub(super) async fn refuse(stream: &mut TcpStream, code: u16) -> io::Result<()> {
    let reason = match code {
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    let extra = if code == 401 { "WWW-Authenticate: Bearer\r\n" } else { "" };
    let text = format!(
        "HTTP/1.1 {code} {reason}\r\n{extra}Connection: close\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(text.as_bytes()).await
}

enum Route {
    Forward,
    Cli(usize),
}

fn authorize(
    head: &Request<'_, '_>,
    port: u16,
    token: &str,
    external: bool,
) -> Result<Route, u16> {
    let header = |name: &str| {
        let mut matches = head.headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
        let value = matches.next().map(|h| h.value);
        if matches.next().is_some() { Err(400u16) } else { Ok(value) }
    };
    if header("origin")?.is_some() {
        return Err(403);
    }
    let host = header("host")?.ok_or(403u16)?;
    if host != format!("127.0.0.1:{port}").as_bytes()
        && !(external && host == format!("localhost:{port}").as_bytes()) {
        return Err(403);
    }
    let auth = header("authorization")?
        .and_then(|value| value.strip_prefix(b"Bearer ")).ok_or(401u16)?;
    if !secrets::matches(auth, token) {
        return Err(401);
    }
    let length = header("content-length")?.map(|raw| {
        let digits = std::str::from_utf8(raw).map_err(|_| 400u16)?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(400u16);
        }
        digits.parse::<usize>().map_err(|_| 400u16)
    }).transpose()?;
    let transfer = header("transfer-encoding")?.is_some();
    if length.is_some() && transfer {
        return Err(400);
    }
    let path = head.path.unwrap_or_default().split('?').next().unwrap_or_default();
    if external {
        return if path == "/mcp" && header("upgrade")?.is_none() { Ok(Route::Forward) } else { Err(404) };
    }
    if path.starts_with("/bridge/") && head.method == Some("GET")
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
    let json = header("content-type")?.and_then(|s| std::str::from_utf8(s).ok())
        .and_then(|v| v.split(';').next()).is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if json && header("expect")?.is_none() && header("upgrade")?.is_none()
        && let Some(n) = length.filter(|n| *n <= STATUS_LIMIT)
    {
        return Ok(Route::Cli(n));
    }
    Ok(Route::Forward)
}

pub(super) async fn read(
    stream: &mut TcpStream,
    external: bool,
    endpoint: &Endpoint,
) -> io::Result<Option<Vec<u8>>> {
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
            if bytes.len() < offset + size {
                let start = bytes.len();
                bytes.resize(offset + size, 0);
                stream.read_exact(&mut bytes[start..]).await?;
            }
            if bytes.len() == offset + size
                && let Ok(data) = serde_json::from_slice::<Value>(&bytes[offset..])
                && data["action"] == "status"
                && !endpoint.hot.load(Ordering::Acquire)
            {
                let body = json!({"ok":true,"data":{"enabled":endpoint.config.cli}}).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).await?;
                return Ok(None);
            }
            Ok(Some(bytes))
        }
        Ok(_) => Ok(Some(bytes)),
    }
}
