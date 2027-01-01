//! JSON-RPC upstream for one serialized router instance. The legacy event
//! stream stays open across POSTs. No request URL or upstream diagnostic is
//! included in an error passed to the caller.

use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Response, Url};
use serde_json::Value;
use tokio::runtime::{Builder, Runtime};

use super::project::{INVALID_MCP_CONFIG, MCP_CREDENTIALS_REQUIRED, OPERATION_RESTRICTED};
use crate::desktop::market::oauth;
use crate::desktop::runtime::builtin::CancelToken;

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "mcp_upstream_failed";
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

pub(super) struct Remote {
    client: Client,
    headers: HeaderMap,
    inputs: Vec<(HeaderName, String, String)>,
    profile: PathBuf,
    id: String,
    auth: Option<String>,
    endpoint: Url,
    events: Option<Events>,
    runtime: Runtime,
    sse: bool,
}

impl Remote {
    pub(super) fn connect(profile: &Path, id: &str, spec: &Value) -> Result<Self> {
        let raw = spec["url"].as_str().ok_or(INVALID_MCP_CONFIG)?;
        super::validate_safe_http_url(raw)?;
        let endpoint = Url::parse(raw).map_err(|_| INVALID_MCP_CONFIG)?;
        let auth = spec["oauth"].as_bool() == Some(true);
        let mut headers = HeaderMap::new();
        let mut inputs = Vec::new();
        for entry in spec["headers"].as_array().ok_or(INVALID_MCP_CONFIG)? {
            let key = entry["name"].as_str().ok_or(INVALID_MCP_CONFIG)?;
            let name = HeaderName::try_from(key).map_err(|_| INVALID_MCP_CONFIG)?;
            if matches!(name.as_str(), "mcp-session-id" | "mcp-protocol-version")
                || (auth && name == "authorization")
                || super::FORBIDDEN_HTTP_HEADERS.contains(&name.as_str())
            {
                return Err(OPERATION_RESTRICTED);
            }
            if entry["input"] == true {
                if endpoint.scheme() != "https"
                    && !endpoint
                        .host_str()
                        .is_some_and(|host| matches!(host, "127.0.0.1" | "[::1]" | "localhost"))
                {
                    return Err(OPERATION_RESTRICTED);
                }
                let prefix = entry["prefix"].as_str().ok_or(INVALID_MCP_CONFIG)?;
                inputs.push((name, key.to_owned(), prefix.to_owned()));
                continue;
            }
            let value = HeaderValue::try_from(entry["value"].as_str().ok_or(INVALID_MCP_CONFIG)?)
                .map_err(|_| INVALID_MCP_CONFIG)?;
            headers.insert(name, value);
        }
        let timeout = Duration::from_secs(
            spec["_route"]["startSeconds"]
                .as_u64()
                .unwrap_or(60)
                .clamp(5, 600),
        );
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(timeout)
            .user_agent("Oinas");
        if auth {
            let (host, addrs) = oauth::public_endpoint(&endpoint)?;
            builder = builder.no_proxy().resolve_to_addrs(&host, &addrs);
        } else if endpoint
            .host_str()
            .is_some_and(|host| matches!(host, "127.0.0.1" | "[::1]" | "localhost"))
        {
            builder = builder.no_proxy();
        }
        Ok(Self {
            runtime: Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| FAILED)?,
            client: builder.build().map_err(|_| FAILED)?,
            headers,
            inputs,
            profile: profile.to_owned(),
            id: id.to_owned(),
            auth: auth.then(|| raw.to_owned()),
            endpoint,
            events: None,
            sse: spec["type"] == "sse",
        })
    }

    fn send(
        &self,
        message: Option<&Value>,
        cancel: Option<&CancelToken>,
        timeout: Duration,
    ) -> Result<Response> {
        let mut refused = None;
        loop {
            let mut request = if let Some(rpc) = message {
                self.client
                    .post(self.endpoint.clone())
                    .json(rpc)
                    .header(ACCEPT, "application/json, text/event-stream")
            } else {
                self.client
                    .get(self.endpoint.clone())
                    .header(ACCEPT, "text/event-stream")
            }
            .headers(self.headers.clone());
            for (name, key, prefix) in &self.inputs {
                let secret =
                    crate::desktop::market::mcp_header_input(&self.profile, &self.id, key)?
                        .ok_or(MCP_CREDENTIALS_REQUIRED)?;
                let mut value = HeaderValue::try_from(format!("{prefix}{secret}"))
                    .map_err(|_| MCP_CREDENTIALS_REQUIRED)?;
                value.set_sensitive(true);
                request = request.header(name.clone(), value);
            }
            let mut token = None;
            if let Some(url) = &self.auth {
                token = oauth::access(&self.profile, &self.id, url, refused.as_deref())?;
                if let Some(value) = &token {
                    request = request.bearer_auth(value);
                }
            }
            let response = wait(&self.runtime, timeout, cancel, async {
                request.send().await.map_err(|_| FAILED)
            })?;
            if response.status().is_success() {
                return Ok(response);
            }
            if response.status().as_u16() != 401 {
                return Err(FAILED);
            }
            if refused.is_some() || token.is_none() {
                return Err(MCP_CREDENTIALS_REQUIRED);
            }
            // Only a rejected grant can be renewed and retried. An ambiguous
            // failure may already have run a tool and must never be retried.
            refused = token;
        }
    }

    pub(super) fn exchange(
        &mut self,
        message: &Value,
        cancel: &CancelToken,
        timeout: Duration,
    ) -> Result<Option<Value>> {
        self.exchange_inner(message, Some(cancel), timeout)
    }

    fn exchange_inner(
        &mut self,
        message: &Value,
        cancel: Option<&CancelToken>,
        timeout: Duration,
    ) -> Result<Option<Value>> {
        if self.sse && self.events.is_none() {
            let response = self.send(None, cancel, timeout)?;
            if !is_sse(&response) {
                return Err(FAILED);
            }
            let mut events = Events::new(response);
            let (kind, data) = wait(&self.runtime, timeout, cancel, events.next())?;
            if kind != "endpoint" {
                return Err(FAILED);
            }
            self.endpoint = post_endpoint(&self.endpoint, &data)?;
            self.events = Some(events);
        }
        let response = self.send(Some(message), cancel, timeout)?;
        if self.events.is_none()
            && message["method"] == "initialize"
            && let Some(session) = response.headers().get("mcp-session-id")
        {
            if session.is_empty() || session.len() > 1024 || session.to_str().is_err() {
                return Err(FAILED);
            }
            self.headers.insert("mcp-session-id", session.clone());
        }
        let Some(id) = message.get("id") else {
            return Ok(None);
        };
        let reply = wait(&self.runtime, timeout, cancel, async {
            if let Some(events) = &mut self.events {
                events.reply(id).await
            } else if is_sse(&response) {
                Events::new(response).reply(id).await
            } else {
                let mut response = response;
                let mut data = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
                    if data.len() + chunk.len() > MAX_MESSAGE {
                        return Err(FAILED);
                    }
                    data.extend_from_slice(&chunk);
                }
                serde_json::from_slice(&data).map_err(|_| FAILED)
            }
        })?;
        if reply["jsonrpc"] != "2.0"
            || reply.get("id") != Some(id)
            || reply.get("result").is_some() == reply.get("error").is_some()
        {
            return Err(FAILED);
        }
        if self.events.is_none()
            && message["method"] == "initialize"
            && let Some(version) = reply["result"]["protocolVersion"].as_str()
        {
            self.headers.insert(
                "mcp-protocol-version",
                HeaderValue::try_from(version).map_err(|_| FAILED)?,
            );
        }
        Ok(Some(reply))
    }
}

fn wait<T>(
    runtime: &Runtime,
    timeout: Duration,
    cancel: Option<&CancelToken>,
    task: impl Future<Output = Result<T>>,
) -> Result<T> {
    runtime.block_on(async {
        let task = tokio::time::timeout(timeout, task);
        tokio::pin!(task);
        loop {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err("mcp_cancelled");
            }
            tokio::select! {
                reply = &mut task => return reply.map_err(|_|"mcp_timeout")?,
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    })
}

fn post_endpoint(base: &Url, data: &str) -> Result<Url> {
    let url = base.join(data).map_err(|_| FAILED)?;
    if data.is_empty()
        || data.len() > 8192
        || url.origin() != base.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(url)
}

fn is_sse(response: &Response) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
}

struct Events {
    response: Response,
    pending: Vec<u8>,
    offset: usize,
    skip_lf: bool,
}

impl Events {
    fn new(response: Response) -> Self {
        Self {
            response,
            pending: Vec::new(),
            offset: 0,
            skip_lf: false,
        }
    }

    async fn next(&mut self) -> Result<(String, String)> {
        let mut event = String::new();
        let mut data = String::new();
        let mut line = Vec::new();
        loop {
            if self.offset == self.pending.len() {
                self.pending = self
                    .response
                    .chunk()
                    .await
                    .map_err(|_| FAILED)?
                    .ok_or(FAILED)?
                    .to_vec();
                self.offset = 0;
                continue;
            }
            let byte = self.pending[self.offset];
            self.offset += 1;
            if std::mem::take(&mut self.skip_lf) && byte == b'\n' {
                continue;
            }
            if !matches!(byte, b'\n' | b'\r') {
                if data.len() + line.len() >= MAX_MESSAGE {
                    return Err(FAILED);
                }
                line.push(byte);
                continue;
            }
            self.skip_lf = byte == b'\r';
            if line.is_empty() {
                if data.pop().is_some() {
                    return Ok((event, data));
                }
                event.clear();
                continue;
            }
            let text = std::str::from_utf8(&line)
                .map_err(|_| FAILED)?
                .trim_start_matches('\u{feff}');
            let (field, value) = text.split_once(':').unwrap_or((text, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => event = value.to_owned(),
                "data" => {
                    data.push_str(value);
                    data.push('\n');
                }
                _ => {}
            }
            line.clear();
        }
    }

    async fn reply(&mut self, id: &Value) -> Result<Value> {
        loop {
            let (kind, data) = self.next().await?;
            if !matches!(kind.as_str(), "" | "message") {
                continue;
            }
            let rpc: Value = serde_json::from_str(&data).map_err(|_| FAILED)?;
            if rpc.get("id") == Some(id) && rpc.get("method").is_none() {
                return Ok(rpc);
            }
        }
    }
}
