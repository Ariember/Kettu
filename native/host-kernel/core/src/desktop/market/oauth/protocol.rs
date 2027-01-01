//! Discovery, PKCE and RFC 8628 for remote MCP endpoints. Each outbound URL
//! is checked independently, including metadata and registration endpoints.

use std::io::Read;
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{StatusCode, Url};
use serde_json::{Value, json};

use super::{DENIED, FAILED, INVALID, MISSING, Result, Target, now};
use crate::desktop::account::oauth::{
    LoopbackDecision, new_pkce, new_state, open_browser, parse_loopback_callback,
    read_loopback_request, send_loopback_text,
};
use crate::desktop::linkpreview::{is_public_hostname, is_public_ip_addr};

const GITHUB: &str = "https://github.com/login/oauth";
const DEVICE_CLIENT: &str = "Ov23liLvsqnYGSdgcs3U";
const EXPIRED: &str = "oauth_expired";
const CANCELLED: &str = "oauth_denied";
const MAX_BYTES: u64 = 256 * 1024;

pub(super) fn required<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    obj[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 32 * 1024 && !s.chars().any(char::is_control))
        .ok_or(INVALID)
}

fn parse(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !url.host_str().is_some_and(is_public_hostname)
    {
        return Err(DENIED);
    }
    Ok(url)
}

pub(super) fn device_host(url: &str) -> bool {
    parse(url).is_ok_and(|u| u.port().is_none() && u.host_str() == Some("api.githubcopilot.com"))
}

pub(crate) fn public_endpoint(url: &Url) -> Result<(String, Vec<SocketAddr>)> {
    let checked = parse(url.as_str())?;
    let host = checked.host_str().ok_or(INVALID)?;
    let addresses = (host, checked.port_or_known_default().ok_or(INVALID)?)
        .to_socket_addrs()
        .map_err(|_| FAILED)?
        .collect::<Vec<_>>();
    if addresses.is_empty() || addresses.iter().any(|a| !is_public_ip_addr(a.ip())) {
        return Err(DENIED);
    }
    Ok((host.to_owned(), addresses))
}

fn client(url: &Url) -> Result<Client> {
    let (host, addrs) = public_endpoint(url)?;
    Client::builder()
        .no_proxy()
        .resolve_to_addrs(&host, &addrs)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .user_agent("Oinas")
        .build()
        .map_err(|_| FAILED)
}

fn body(response: Response) -> Result<Value> {
    let mut bytes = Vec::new();
    response
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FAILED)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(INVALID);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID)
}

fn request(builder: RequestBuilder) -> Result<Value> {
    let response = builder
        .header("Accept", "application/json")
        .send()
        .map_err(|_| FAILED)?;
    if !response.status().is_success() {
        return Err(FAILED);
    }
    body(response)
}

fn metadata(url: &Url) -> Result<Option<Value>> {
    let response = client(url)?
        .get(url.clone())
        .header("Accept", "application/json")
        .send()
        .map_err(|_| FAILED)?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(FAILED);
    }
    body(response).map(Some)
}

fn well_known(url: &Url, name: &str, with_path: bool) -> Url {
    let mut out = url.clone();
    let suffix = if with_path {
        url.path().trim_end_matches('/')
    } else {
        ""
    };
    out.set_path(&format!("/.well-known/{name}{suffix}"));
    out.set_query(None);
    out
}

struct Challenge {
    metadata: Option<Url>,
    scope: Option<String>,
}

fn challenge(header: &str) -> Result<Challenge> {
    let parameters = header
        .trim()
        .trim_start_matches(|c: char| !c.is_whitespace())
        .trim_start();
    let field = |name: &str| {
        parameters.split(',').find_map(|s| {
            let (k, v) = s.trim().split_once('=')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim_matches('"'))
        })
    };
    Ok(Challenge {
        metadata: field("resource_metadata").map(parse).transpose()?,
        scope: field("scope").map(str::to_owned),
    })
}

fn probe(target: &Target) -> Result<Option<Challenge>> {
    let url = parse(&target.url)?;
    let client = client(&url)?;
    let request = if target.sse {
        client.get(url).header("Accept", "text/event-stream")
    } else {
        client.post(url).header("Accept","application/json, text/event-stream").header("MCP-Protocol-Version", "2025-06-18").json(&json!({
            "jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Oinas","version":"1"}
            }
        }))
    };
    let response = request.send().map_err(|_| FAILED)?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            let header = response
                .headers()
                .get("www-authenticate")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            challenge(header).map(Some)
        }
        StatusCode::OK => {
            let sse = response
                .headers()
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .is_some_and(|h| h.starts_with("text/event-stream"));
            let session = response.headers().get("mcp-session-id").cloned();
            if !sse {
                let reply = body(response)?;
                if reply["jsonrpc"] != "2.0" || !reply["result"]["protocolVersion"].is_string() {
                    return Err(INVALID);
                }
            }
            if !target.sse
                && let Some(id) = session
            {
                // A failed cleanup does not change the probe result.
                let _ = client
                    .delete(&target.url)
                    .header("Mcp-Session-Id", id)
                    .send();
            }
            Ok(None)
        }
        _ => Err(FAILED),
    }
}

fn issuer_metadata(issuer: &Url) -> Result<Value> {
    for name in ["oauth-authorization-server", "openid-configuration"] {
        if let Some(value) = metadata(&well_known(issuer, name, true))? {
            if parse(required(&value, "issuer")?)? != *issuer {
                return Err(DENIED);
            }
            return Ok(value);
        }
    }
    Err(INVALID)
}

pub(super) struct Discovery {
    resource: Url,
    issuer: Url,
    metadata: Value,
    scope: Option<String>,
}

pub(super) fn detect(target: &Target) -> Result<Option<Box<Discovery>>> {
    let Some(challenge) = probe(target)? else {
        return Ok(None);
    };
    let info = discover(target, challenge)?;
    if device_host(&target.url) {
        check_device(&info.issuer, &info.metadata)?;
    } else {
        if !supports_browser(&info.metadata) {
            return Ok(None);
        }
        for field in [
            "registration_endpoint",
            "authorization_endpoint",
            "token_endpoint",
        ] {
            parse(required(&info.metadata, field)?)?;
        }
    }
    Ok(Some(Box::new(info)))
}

fn supports_browser(metadata: &Value) -> bool {
    metadata["registration_endpoint"].is_string()
        && metadata["code_challenge_methods_supported"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "S256"))
}

fn discover(target: &Target, challenge: Challenge) -> Result<Discovery> {
    let mut resource = parse(&target.url)?;
    resource.set_query(None);
    let info = if let Some(url) = challenge.metadata {
        metadata(&url)?.ok_or(INVALID)?
    } else {
        let name = "oauth-protected-resource";
        match metadata(&well_known(&resource, name, true))? {
            Some(info) => info,
            None if resource.path() != "/" => {
                metadata(&well_known(&resource, name, false))?.unwrap_or_default()
            }
            None => Value::Null,
        }
    };
    if let Some(raw) = info["resource"].as_str() {
        let advertised = parse(raw)?;
        let prefix = advertised.path().trim_end_matches('/');
        if advertised.origin() != resource.origin()
            || !resource
                .path()
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
        {
            return Err(DENIED);
        }
        resource = advertised;
    }
    let issuer = match info["authorization_servers"][0].as_str() {
        Some(raw) => parse(raw)?,
        None => resource.join("/").map_err(|_| INVALID)?,
    };
    if issuer.query().is_some() {
        return Err(DENIED);
    }
    let scope = challenge
        .scope
        .or_else(|| {
            info["scopes_supported"].as_array().map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        })
        .filter(|s| !s.is_empty());
    let metadata = issuer_metadata(&issuer)?;
    Ok(Discovery {
        resource,
        issuer,
        metadata,
        scope,
    })
}

fn auth_method(metadata: &Value) -> Result<&'static str> {
    let Some(methods) = metadata["token_endpoint_auth_methods_supported"].as_array() else {
        return Ok("none");
    };
    ["none", "client_secret_basic", "client_secret_post"]
        .into_iter()
        .find(|m| methods.iter().any(|v| v == m))
        .ok_or(INVALID)
}

fn token_request<'a>(
    metadata: &Value,
    registration: &'a Value,
    mut form: Vec<(&'a str, &'a str)>,
) -> Result<RequestBuilder> {
    let endpoint = parse(required(metadata, "token_endpoint")?)?;
    let id = required(registration, "client_id")?;
    let method = registration["token_endpoint_auth_method"]
        .as_str()
        .unwrap_or(if registration["client_secret"].is_string() {
            "client_secret_basic"
        } else {
            "none"
        });
    let mut req = client(&endpoint)?
        .post(endpoint)
        .header("Accept", "application/json");
    match method {
        "client_secret_basic" => {
            req = req.basic_auth(id, Some(required(registration, "client_secret")?))
        }
        "client_secret_post" => {
            form.push(("client_id", id));
            form.push(("client_secret", required(registration, "client_secret")?));
        }
        "none" => form.push(("client_id", id)),
        _ => return Err(INVALID),
    }
    Ok(req.form(&form))
}

fn tokens(value: &Value, old: &Value) -> Result<Value> {
    let access = required(value, "access_token")?;
    if access.chars().any(char::is_whitespace)
        || value["token_type"]
            .as_str()
            .is_some_and(|v| !v.eq_ignore_ascii_case("bearer"))
    {
        return Err(INVALID);
    }
    let mut out = json!({"access":access,"type":"Bearer"});
    if let Some(refresh) = value["refresh_token"]
        .as_str()
        .or_else(|| old["refresh"].as_str())
    {
        out["refresh"] = json!(refresh);
    }
    if let Some(seconds) = value.get("expires_in") {
        let seconds = seconds.as_i64().filter(|n| *n > 0).ok_or(INVALID)?;
        out["expiresAt"] = json!(
            now()
                .checked_add(seconds.checked_mul(1000).ok_or(INVALID)?)
                .ok_or(INVALID)?
        );
    }
    if let Some(scope) = value["scope"].as_str() {
        out["scope"] = json!(scope);
    }
    Ok(out)
}

pub(super) fn renew(current: &Value) -> Result<Value> {
    let refresh = required(&current["tokens"], "refresh").map_err(|_| MISSING)?;
    let issuer = parse(required(current, "issuer")?)?;
    let metadata = issuer_metadata(&issuer)?;
    if current["kind"] == "device" {
        check_device(&issuer, &metadata)?;
    }
    let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", refresh)];
    if let Some(resource) = current["resource"].as_str() {
        form.push(("resource", resource));
    }
    let response = token_request(&metadata, &current["client"], form)?
        .send()
        .map_err(|_| FAILED)?;
    if !response.status().is_success() {
        if matches!(response.status().as_u16(), 400 | 401)
            && matches!(
                body(response)?["error"].as_str(),
                Some("invalid_grant" | "invalid_client")
            )
        {
            return Err(MISSING);
        }
        return Err(FAILED);
    }
    tokens(&body(response)?, &current["tokens"])
}

fn active(active: &AtomicBool) -> Result<()> {
    active
        .load(Ordering::Acquire)
        .then_some(())
        .ok_or(CANCELLED)
}

pub(super) fn login(
    target: &Target,
    known: Option<Box<Discovery>>,
    running: &AtomicBool,
    waiting: impl Fn(Value, Option<Url>),
) -> Result<Value> {
    let mut grant = json!({"v":1,"url":target.url,"kind":"open","account":null,"savedAt":now()});
    let info = if let Some(info) = known {
        *info
    } else {
        let challenge = if target.flow.as_deref() == Some("device") {
            if !device_host(&target.url) {
                return Err(DENIED);
            }
            Challenge {
                metadata: None,
                scope: None,
            }
        } else {
            let Some(challenge) = probe(target)? else {
                return Ok(grant);
            };
            challenge
        };
        active(running)?;
        discover(target, challenge)?
    };
    grant["issuer"] = json!(info.issuer.as_str());
    grant["resource"] = json!(info.resource.as_str());
    grant["kind"] = json!(target.flow);
    active(running)?;
    let (registration, answer) = if target.flow.as_deref() == Some("device") {
        if !device_host(&target.url) {
            return Err(DENIED);
        }
        device(info, running, waiting)?
    } else {
        browser(info, running, waiting)?
    };
    grant["client"] = registration;
    grant["tokens"] = tokens(&answer, &Value::Null)?;
    grant["savedAt"] = json!(now());
    Ok(grant)
}

fn browser(
    info: Discovery,
    running: &AtomicBool,
    waiting: impl Fn(Value, Option<Url>),
) -> Result<(Value, Value)> {
    if !supports_browser(&info.metadata) {
        return Err(DENIED);
    }
    let mut url = parse(required(&info.metadata, "authorization_endpoint")?)?;
    public_endpoint(&url)?;
    if url.query_pairs().any(|(k, _)| {
        matches!(
            k.as_ref(),
            "state"
                | "redirect_uri"
                | "client_id"
                | "response_type"
                | "resource"
                | "code_challenge"
                | "code_challenge_method"
                | "scope"
        )
    }) {
        return Err(INVALID);
    }
    let register = parse(required(&info.metadata, "registration_endpoint")?)?;
    let method = auth_method(&info.metadata)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| FAILED)?;
    listener.set_nonblocking(true).map_err(|_| FAILED)?;
    let redirect = format!(
        "http://{}/callback",
        listener.local_addr().map_err(|_| FAILED)?
    );
    let mut form = json!({
        "client_name":"Oinas","application_type":"native","redirect_uris":[redirect],
        "grant_types":["authorization_code","refresh_token"],"response_types":["code"],
        "token_endpoint_auth_method":method
    });
    if let Some(scope) = &info.scope {
        form["scope"] = json!(scope);
    }
    let registered = request(client(&register)?.post(register).json(&form))?;
    let id = required(&registered, "client_id")?;
    let mut registration = json!({"client_id":id,"token_endpoint_auth_method":method});
    if method != "none" {
        registration["client_secret"] = json!(required(&registered, "client_secret")?);
    }
    let state = new_state()?;
    let (verifier, challenge) = new_pkce()?;
    url.query_pairs_mut()
        .append_pair("client_id", id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("state", &state)
        .append_pair("response_type", "code")
        .append_pair("resource", info.resource.as_str())
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    if let Some(scope) = &info.scope {
        url.query_pairs_mut().append_pair("scope", scope);
    }
    active(running)?;
    let opened = open_browser(&url).is_ok();
    let deadline = Instant::now() + Duration::from_secs(300);
    waiting(
        json!({"phase":"waiting","kind":"browser","openedOnHost":opened,"expiresAt":now()+300_000,
        "errorCode":(!opened).then_some("browser_unavailable")}),
        Some(url),
    );
    loop {
        active(running)?;
        if Instant::now() >= deadline {
            return Err(EXPIRED);
        }
        let mut stream = match listener.accept() {
            Ok((socket, _)) => socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(_) => return Err(FAILED),
        };
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let code = match parse_loopback_callback(&read_loopback_request(&mut stream), &state) {
            LoopbackDecision::Code(code) => code,
            LoopbackDecision::NotFound | LoopbackDecision::WrongState => {
                send_loopback_text(&mut stream, 400, "Bad Request", "Invalid sign-in request.");
                continue;
            }
            _ => {
                send_loopback_text(&mut stream, 400, "Bad Request", "Authorization declined.");
                return Err(CANCELLED);
            }
        };
        active(running)?;
        let result = request(token_request(
            &info.metadata,
            &registration,
            vec![
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("code_verifier", verifier.as_str().map_err(|_| FAILED)?),
                ("redirect_uri", &redirect),
                ("resource", info.resource.as_str()),
            ],
        )?);
        send_loopback_text(
            &mut stream,
            200,
            "OK",
            "Return to Oinas to check your sign-in.",
        );
        return Ok((registration, result?));
    }
}

fn check_device(issuer: &Url, metadata: &Value) -> Result<()> {
    if issuer.as_str() != GITHUB {
        return Err(DENIED);
    }
    for key in ["device_authorization_endpoint", "token_endpoint"] {
        if parse(required(metadata, key)?)?.origin() != issuer.origin() {
            return Err(DENIED);
        }
    }
    Ok(())
}

fn device(
    info: Discovery,
    running: &AtomicBool,
    waiting: impl Fn(Value, Option<Url>),
) -> Result<(Value, Value)> {
    check_device(&info.issuer, &info.metadata)?;
    let endpoint = parse(required(&info.metadata, "device_authorization_endpoint")?)?;
    let mut form = vec![("client_id", DEVICE_CLIENT)];
    if let Some(scope) = &info.scope {
        form.push(("scope", scope));
    }
    let started = request(client(&endpoint)?.post(endpoint).form(&form))?;
    let code = required(&started, "user_code")?;
    let device = required(&started, "device_code")?;
    let location = parse(required(&started, "verification_uri")?)?;
    if location.origin() != info.issuer.origin()
        || location.query().is_some()
        || code.len() > 32
        || !code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err(INVALID);
    }
    let ttl = started["expires_in"]
        .as_i64()
        .filter(|v| *v > 0)
        .ok_or(INVALID)?
        .min(900);
    let deadline = Instant::now() + Duration::from_secs(ttl as u64);
    let mut interval = started["interval"].as_u64().unwrap_or(5).clamp(1, 900);
    waiting(
        json!({"phase":"waiting","kind":"device","userCode":code,"verificationLocation":location.as_str(),"expiresAt":now()+ttl*1000}),
        None,
    );
    let registration = json!({"client_id":DEVICE_CLIENT});
    loop {
        for _ in 0..interval * 4 {
            active(running)?;
            if Instant::now() >= deadline {
                return Err(EXPIRED);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let response = token_request(
            &info.metadata,
            &registration,
            vec![
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device),
            ],
        )?
        .send()
        .map_err(|_| FAILED)?;
        let success = response.status().is_success();
        let answer = body(response)?;
        match answer["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval += 5,
            Some("expired_token") => return Err(EXPIRED),
            Some("access_denied") => return Err(CANCELLED),
            None if success => return Ok((registration, answer)),
            _ => return Err(FAILED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_never_follows_unsafe_metadata_or_untrusted_device_hosts() {
        let mut metadata = json!({"code_challenge_methods_supported":["S256"]});
        assert!(!supports_browser(&metadata));
        metadata["registration_endpoint"] = json!("https://auth.example.org/register");
        assert!(supports_browser(&metadata));
        metadata["code_challenge_methods_supported"] = json!(["plain"]);
        assert!(!supports_browser(&metadata));
        let c = challenge(
            r#"Bearer resource_metadata="https://mcp.example.org/metadata", scope="read write""#,
        )
        .unwrap();
        assert_eq!(c.scope.as_deref(), Some("read write"));
        assert_eq!(c.metadata.unwrap().path(), "/metadata");
        for url in [
            "http://example.org",
            "https://localhost",
            "https://app.local",
            "https://user@example.org",
            "https://127.0.0.1",
            "https://[::1]",
        ] {
            assert!(parse(url).is_err());
        }
        assert!(device_host("https://api.githubcopilot.com/mcp/"));
        assert!(!device_host(
            "https://api.githubcopilot.com.attacker.org/mcp/"
        ));
        assert!(!device_host("https://api.githubcopilot.com:444/mcp/"));
    }

    #[test]
    fn token_rotation_keeps_refresh_only_when_not_replaced() {
        let old = json!({"refresh":"old"});
        let next = tokens(&json!({"access_token":"access","expires_in":3600}), &old).unwrap();
        assert_eq!(next["refresh"], "old");
        assert!(next["expiresAt"].as_i64().unwrap() > now());
        let rotated = tokens(
            &json!({"access_token":"access","refresh_token":"new"}),
            &old,
        )
        .unwrap();
        assert_eq!(rotated["refresh"], "new");
        assert!(tokens(&json!({"access_token":"invalid\r\nheader"}), &old).is_err());
    }
}
