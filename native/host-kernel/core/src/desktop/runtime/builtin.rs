//! Private authenticated loopback MCP Streamable HTTP listener for native built-in tools.
//!
//! Owns ONLY transport, schema projection, and call authorization for a single session.
//! The caller supplies the exact granted tool declarations and a session-scoped forwarding
//! closure, and owns the listener's lifetime. Never executes tools directly, never logs
//! secrets, and binds strictly to `127.0.0.1:0`.

mod device;
pub use device::android_snapshot;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::desktop::agents::catalog::{find_harness, harness_of, is_agent_id, is_retired_harness};

/// Default logical MCP server name matching `src/agent-host/service-name.ts`.
pub const SERVICE_NAME: &str = "kettu";
/// Default HTTP endpoint path matching `src/agent-host/artifacts/service.ts`.
pub const SERVICE_PATH: &str = "/mcp";
/// Maximum accepted HTTP request body size (16 MiB, matching `BODY_BYTES`).
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Apply the desktop's credential redaction rules to diagnostic text before
/// forwarding it to a tool client.
pub fn redact_tool_text(raw: &str) -> String {
    crate::desktop::files::redact_log_text(raw)
}

const DEFAULT_SERVER_TITLE: &str = "Oinas";
const APP_VERSION: &str = match option_env!("KETTU_APP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

const TOKEN_BYTES: usize = 32;
const SESSION_ID_BYTES: usize = 16;
const MAX_TOKEN_CHARS: usize = 256;
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_CHUNK_LINE_BYTES: usize = 1024;
const MAX_TRAILER_BYTES: usize = 4096;
const MIN_BODY_BYTES: usize = 1024;
const MAX_BATCH_ITEMS: usize = 32;
const MAX_CONCURRENT_CONNECTIONS: usize = 32;
const MAX_MCP_SESSIONS: usize = 16;
const MAX_TOOLS: usize = 512;
const MAX_TOOL_NAME_BYTES: usize = 256;
const MAX_SERVER_NAME_BYTES: usize = 128;
const MAX_SCOPE_QUERY_BYTES: usize = 512;
const MAX_CURSOR_BYTES: usize = 128;
const MAX_ERROR_MESSAGE_CHARS: usize = 2048;
const MAX_SCHEMA_DEPTH: usize = 32;

const READ_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const READ_BODY_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_JOIN_GRACE: Duration = Duration::from_secs(2);

const ERR_PARSE_ERROR: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;
const ERR_INTERNAL_ERROR: i64 = -32603;
const ERR_REQUEST_CANCELLED: i64 = -32800;
const ERR_SERVER: i64 = -32000;

/// How the per-session random authentication token is carried over loopback HTTP.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthMode {
    /// `Authorization: Bearer <token>` on `/mcp`.
    /// Supported by Codex, OpenCode, and ACP HTTP MCP clients.
    #[default]
    BearerHeader,
    /// Unique path-scoped token `/mcp/<token>` for native CLIs that omit custom HTTP headers.
    UrlPath,
}

impl AuthMode {
    /// Selects the HTTP auth carrier for a native CLI supported by `runtime::mcp`.
    /// Fails closed before side effects for unknown, retired, or host-only harnesses.
    pub fn for_agent(agent: &str) -> Result<Self, &'static str> {
        let harness = validate_native_mcp_agent(agent)?;
        let _ = harness;
        Ok(Self::BearerHeader)
    }
}

/// Cooperative cancellation signal passed to forwarded tool calls.
/// Fires on `notifications/cancelled`, `BuiltinMcpServer::cancel()`, or server drop.
#[derive(Clone, Default)]
pub struct CancelToken {
    request: Arc<AtomicBool>,
    server_shutdown: Arc<AtomicBool>,
}

impl CancelToken {
    fn new(server_shutdown: Arc<AtomicBool>) -> Self {
        Self {
            request: Arc::new(AtomicBool::new(false)),
            server_shutdown,
        }
    }

    /// Returns `true` when either this specific request or the listener was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.request.load(Ordering::Acquire) || self.server_shutdown.load(Ordering::Acquire)
    }

    /// Marks this request token as cancelled.
    pub fn cancel(&self) {
        self.request.store(true, Ordering::Release);
    }
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

/// An authorized, structurally validated `tools/call` invocation forwarded to main.
#[derive(Clone, Debug)]
pub struct ToolCallRequest {
    /// Exact tool name verified to belong to the session's granted tool catalog.
    pub name: String,
    /// Validated JSON object arguments (defaults to `{}` when omitted or `null`).
    pub arguments: Map<String, Value>,
    /// Optional validated `_meta` object carried on `params._meta`.
    pub meta: Option<Map<String, Value>>,
    /// Cooperative cancellation token for this call.
    pub cancel: CancelToken,
}

/// Errors returned by main's tool forwarding closure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolCallError {
    /// Protocol-level JSON-RPC `-32602` Invalid params.
    InvalidParams(String),
    /// Protocol-level JSON-RPC `-32601` Method not found / unavailable tool.
    NotFound(String),
    /// Protocol-level JSON-RPC `-32603` Internal error.
    Internal(String),
    /// Request was cancelled (`-32800`).
    Cancelled,
    /// Tool-level error returned as a valid MCP `CallToolResult` with `isError: true`.
    ToolError {
        message: String,
        structured_content: Option<Value>,
    },
}

/// Configuration for a single-session private loopback built-in MCP server.
#[derive(Clone, Debug)]
pub struct BuiltinMcpConfig {
    /// Logical MCP server name emitted in `Turn.mcp_servers` and `initialize.serverInfo.name`.
    pub server_name: String,
    /// Human-readable title in `initialize.serverInfo.title`.
    pub server_title: String,
    /// Server version in `initialize.serverInfo.version`.
    pub server_version: String,
    /// Exact granted MCP tool declarations supplied externally by main.
    pub tools: Vec<Value>,
    /// Optional instructions returned on `initialize`.
    pub instructions: Option<String>,
    /// Optional page size for `tools/list` cursor pagination (`None` returns all granted tools).
    pub page_size: Option<usize>,
    /// Forces Gemini FunctionDeclaration schema projection on `tools/list`.
    /// When `false`, projection is still applied automatically for Gemini/Antigravity clients.
    pub gemini_schema: bool,
    /// Authentication token transport mode for this endpoint.
    pub auth_mode: AuthMode,
    /// Optional non-secret query string (without leading `?`), e.g. `scope=session&session=s1`.
    pub scope_query: Option<String>,
    /// Optional `X-Kettu-Tools-Revision` header emitted when greater than zero.
    pub tools_revision: u64,
    /// Maximum accepted HTTP request body bytes (clamped within `[1024, MAX_BODY_BYTES]`).
    pub max_body_bytes: usize,
}

impl BuiltinMcpConfig {
    /// Creates a config for the exact granted `tools` using default Oinas MCP settings.
    pub fn new(tools: Vec<Value>) -> Self {
        Self {
            server_name: SERVICE_NAME.to_owned(),
            server_title: DEFAULT_SERVER_TITLE.to_owned(),
            server_version: APP_VERSION.to_owned(),
            tools,
            instructions: None,
            page_size: None,
            gemini_schema: false,
            auth_mode: AuthMode::BearerHeader,
            scope_query: None,
            tools_revision: 0,
            max_body_bytes: MAX_BODY_BYTES,
        }
    }

    pub fn with_server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = name.into();
        self
    }

    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    pub fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = Some(page_size);
        self
    }

    pub fn with_gemini_schema(mut self, enabled: bool) -> Self {
        self.gemini_schema = enabled;
        self
    }

    pub fn with_auth_mode(mut self, auth_mode: AuthMode) -> Self {
        self.auth_mode = auth_mode;
        self
    }

    pub fn with_scope_query(mut self, scope_query: impl Into<String>) -> Self {
        self.scope_query = Some(scope_query.into());
        self
    }

    pub fn with_tools_revision(mut self, revision: u64) -> Self {
        self.tools_revision = revision;
        self
    }

    pub fn with_max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }
}

type ToolForwardFn = dyn Fn(ToolCallRequest) -> Result<Value, ToolCallError> + Send + Sync;
type RouteFn = dyn Fn(&str, &Value, CancelToken) -> Result<Value, (i64, String)> + Send + Sync;

enum Handler {
    Tools(Arc<ToolForwardFn>),
    Route(Box<RouteFn>),
}

/// Running private loopback built-in MCP HTTP server owned by main for one session.
/// Dropping this handle cancels in-flight calls and shuts down the listener cleanly.
pub struct BuiltinMcpServer {
    port: u16,
    token: String,
    server_name: String,
    auth_mode: AuthMode,
    scope_query: Option<String>,
    tools_revision: u64,
    state: Arc<ServerState>,
    accept_thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for BuiltinMcpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuiltinMcpServer")
            .field("port", &self.port)
            .field("server_name", &self.server_name)
            .field("auth_mode", &self.auth_mode)
            .field("tool_count", &self.state.canonical_tools.len())
            .field("cancelled", &self.is_cancelled())
            .field("token", &"<redacted>")
            .finish()
    }
}

/// A single read-only connection after the broker authenticates an external
/// stdio upgrade. No listening socket, turn credentials or shared session table.
pub struct ExternalStdio {
    server: BuiltinMcpServer,
    session_id: Option<String>,
    gemini: bool,
}

fn external_config(config: &BuiltinMcpConfig) -> bool {
    config.auth_mode == AuthMode::BearerHeader
        && config
            .tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
}

impl ExternalStdio {
    pub fn new<F>(config: BuiltinMcpConfig, forward: F) -> Result<Self, &'static str>
    where
        F: Fn(ToolCallRequest) -> Result<Value, ToolCallError> + Send + Sync + 'static,
    {
        if !external_config(&config) {
            return Err("invalid_config");
        }
        Ok(Self {
            gemini: config.gemini_schema,
            server: BuiltinMcpServer::build(
                config,
                Handler::Tools(Arc::new(forward)),
                0,
                String::new(),
                None,
            )?,
            session_id: None,
        })
    }

    /// Dispatch one JSON-RPC message. Only the broker owns the transport and
    /// must recheck the terminal credential and current catalog on every line.
    pub fn dispatch(&mut self, line: &[u8]) -> Option<Value> {
        if line.len() > self.server.state.max_body_bytes {
            return Some(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "Request too large",
            ));
        }
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            return Some(jsonrpc_error(Value::Null, ERR_PARSE_ERROR, "Parse error"));
        };
        if self.session_id.is_none() && message["method"] != "initialize" {
            return message.get("id").map(|_| {
                jsonrpc_error(
                    valid_request_id(message.get("id")).unwrap_or(Value::Null),
                    ERR_SERVER,
                    "Initialize the MCP connection first",
                )
            });
        }
        if self.session_id.is_some() && message["method"] == "initialize" {
            return message.get("id").map(|_| {
                jsonrpc_error(
                    valid_request_id(message.get("id")).unwrap_or(Value::Null),
                    ERR_INVALID_REQUEST,
                    "MCP connection already initialized",
                )
            });
        }
        handle_single_message(
            message,
            &mut self.session_id,
            &mut self.gemini,
            &self.server.state,
        )
    }
}

impl BuiltinMcpServer {
    /// Starts a private loopback MCP Streamable HTTP listener on `127.0.0.1:0` with a
    /// cryptographically random token and concurrent request forwarding.
    pub fn start<F>(config: BuiltinMcpConfig, forward: F) -> Result<Self, &'static str>
    where
        F: Fn(ToolCallRequest) -> Result<Value, ToolCallError> + Send + Sync + 'static,
    {
        Self::listen(config, Handler::Tools(Arc::new(forward)))
    }

    pub(super) fn route(
        config: BuiltinMcpConfig,
        forward: impl Fn(&str, &Value, CancelToken) -> Result<Value, (i64, String)>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, &'static str> {
        Self::listen(config, Handler::Route(Box::new(forward)))
    }

    fn listen(config: BuiltinMcpConfig, forward: Handler) -> Result<Self, &'static str> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .map_err(|_| "builtin_mcp_bind_failed")?;
        let port = listener
            .local_addr()
            .map_err(|_| "builtin_mcp_bind_failed")?
            .port();
        Self::build(
            config,
            forward,
            port,
            generate_random_token(TOKEN_BYTES)?,
            Some(listener),
        )
    }

    /// An isolated MCP table for an externally authenticated loopback socket.
    /// It owns no listening port, agent identity, project or turn grant.
    pub fn external<F>(
        config: BuiltinMcpConfig,
        port: u16,
        bearer: &str,
        forward: F,
    ) -> Result<Self, &'static str>
    where
        F: Fn(ToolCallRequest) -> Result<Value, ToolCallError> + Send + Sync + 'static,
    {
        if port == 0
            || !bearer.starts_with("kettu_mcp_")
            || bearer.len() < 42
            || !external_config(&config)
        {
            return Err("invalid_config");
        }
        Self::build(
            config,
            Handler::Tools(Arc::new(forward)),
            port,
            bearer.to_owned(),
            None,
        )
    }

    fn build(
        config: BuiltinMcpConfig,
        forward: Handler,
        port: u16,
        token: String,
        listener: Option<TcpListener>,
    ) -> Result<Self, &'static str> {
        let validated = validate_config(config)?;
        let token_digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();

        let expected_host = format!("127.0.0.1:{port}");
        let gemini_tools: Vec<Value> = validated
            .tools
            .iter()
            .map(project_tool_for_gemini)
            .collect();

        let state = Arc::new(ServerState {
            expected_host,
            auth_mode: validated.auth_mode,
            token_digest,
            server_name: validated.server_name.clone(),
            server_title: validated.server_title,
            server_version: validated.server_version,
            instructions: validated.instructions,
            page_size: validated.page_size,
            force_gemini_schema: validated.gemini_schema,
            max_body_bytes: validated.max_body_bytes,
            allowed_names: validated.allowed_names,
            canonical_tools: validated.tools,
            gemini_tools,
            forward,
            shutdown: Arc::new(AtomicBool::new(false)),
            sessions: Mutex::new(SessionTable::default()),
            in_flight: Mutex::new(InFlightTable::default()),
            next_call_seq: AtomicU64::new(1),
            workers: WorkerTracker::new(),
        });

        let accept_state = Arc::clone(&state);
        let accept_thread = listener
            .map(|listener| {
                thread::Builder::new()
                    .name("kettu-builtin-mcp".to_owned())
                    .spawn(move || accept_loop(listener, accept_state))
                    .map_err(|_| "builtin_mcp_spawn_failed")
            })
            .transpose()?;

        Ok(Self {
            port,
            token,
            server_name: validated.server_name,
            auth_mode: validated.auth_mode,
            scope_query: validated.scope_query,
            tools_revision: validated.tools_revision,
            state,
            accept_thread,
        })
    }

    pub fn external_sessions(&self) -> usize {
        self.state
            .sessions
            .lock()
            .map(|s| s.entries.len())
            .unwrap_or_default()
    }

    /// Process a single HTTP request after the broker has checked the head.
    /// Parse and authenticate again against this exact table, and recheck the
    /// credential and settings after reading a potentially slow body.
    pub fn serve_external(&self, mut stream: TcpStream, prefix: &[u8], valid: impl Fn() -> bool) {
        if self.accept_thread.is_some()
            || self.is_cancelled()
            || !stream.peer_addr().is_ok_and(|s| s.ip().is_loopback())
            || !stream
                .local_addr()
                .is_ok_and(|s| s.ip().is_loopback() && s.port() == self.port)
            || stream.set_nonblocking(false).is_err()
        {
            return;
        }
        if !self.state.workers.try_acquire() {
            let _ = write_http_error(&mut stream, 503, "Server busy", &[]);
            return;
        }
        let _worker = WorkerGuard {
            state: self.state.clone(),
        };
        let parsed = find_crlf_crlf(prefix)
            .filter(|n| *n + 4 <= MAX_HEAD_BYTES)
            .ok_or_else(|| HttpFailure::new(400, "Invalid HTTP head"))
            .and_then(|end| {
                let mut head = parse_http_head(&prefix[..end])?;
                if head.host.as_deref() == Some(format!("localhost:{}", self.port).as_str()) {
                    head.host = Some(self.state.expected_host.clone())
                }
                if head.method == "DELETE" && head.mcp_session_id.is_none() {
                    return Err(HttpFailure::new(405, "An MCP session is required"));
                }
                Ok((head, prefix[end + 4..].to_vec()))
            });
        match parsed {
            Ok(request) => serve_request(stream, &self.state, request, valid),
            Err(fail) => {
                let _ = write_http_error(&mut stream, fail.status, fail.message, &fail.headers);
            }
        }
    }

    /// Starts a listener backed by a `Send`-only (`FnMut`) closure by serializing tool
    /// forwarding behind a mutex while still accepting concurrent HTTP connections.
    pub fn start_serialized<F>(config: BuiltinMcpConfig, forward: F) -> Result<Self, &'static str>
    where
        F: FnMut(ToolCallRequest) -> Result<Value, ToolCallError> + Send + 'static,
    {
        let guarded = Mutex::new(forward);
        Self::start(config, move |req| {
            let mut f = guarded.lock().unwrap_or_else(|e| e.into_inner());
            f(req)
        })
    }

    /// Bound loopback port on `127.0.0.1`.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Configured authentication carrier for this listener.
    pub fn auth_mode(&self) -> AuthMode {
        self.auth_mode
    }

    /// Returns the `Turn.mcp_servers` JSON entry compatible with Codex, OpenCode, and ACP.
    /// Contains the per-session secret token; callers must treat the returned value as secret
    /// and never log or persist it.
    pub fn turn_entry(&self) -> Value {
        let base_path = match self.auth_mode {
            AuthMode::BearerHeader => SERVICE_PATH.to_owned(),
            AuthMode::UrlPath => format!("{SERVICE_PATH}/{}", self.token),
        };
        let url = match self.scope_query.as_deref() {
            Some(query) => format!("http://127.0.0.1:{}{base_path}?{query}", self.port),
            None => format!("http://127.0.0.1:{}{base_path}", self.port),
        };

        let mut headers = Vec::new();
        if self.auth_mode == AuthMode::BearerHeader {
            headers.push(json!({
                "name": "Authorization",
                "value": format!("Bearer {}", self.token),
            }));
        }
        if self.tools_revision > 0 {
            headers.push(json!({
                "name": "X-Kettu-Tools-Revision",
                "value": self.tools_revision.to_string(),
            }));
        }

        json!({
            "type": "http",
            "name": self.server_name,
            "url": url,
            "headers": headers,
        })
    }

    /// Validates that `agent` is a native CLI supported by `runtime::mcp` and builds its
    /// `Turn.mcp_servers` entry.
    pub fn turn_entry_for_agent(&self, agent: &str) -> Result<Value, &'static str> {
        validate_native_mcp_agent(agent)?;
        Ok(self.turn_entry())
    }

    /// Signals graceful cancellation to the accept loop and every in-flight tool call.
    pub fn cancel(&self) {
        if self.state.begin_shutdown() && self.accept_thread.is_some() {
            wake_loopback_listener(self.port);
        }
    }

    /// Returns whether cancellation or shutdown has been triggered.
    pub fn is_cancelled(&self) -> bool {
        self.state.is_shutdown()
    }

    /// Cancels and tears down the listener, waiting briefly for in-flight workers.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.cancel();
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        self.state.workers.wait_zero(SHUTDOWN_JOIN_GRACE);
    }
}

impl Drop for BuiltinMcpServer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Returns whether a client name from MCP `initialize.clientInfo.name` identifies a
/// Gemini-backed client requiring Gemini FunctionDeclaration schema projection.
/// Mirrors `isGeminiSchemaClient` in `src/agent-host/mcp-schema.ts`.
pub fn is_gemini_schema_client(client_name: &str) -> bool {
    let lower = client_name.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| matches!(token, "antigravity" | "agy" | "gemini"))
}

/// Projects a canonical MCP tool JSON object so its `inputSchema` conforms to Gemini /
/// Vertex AI FunctionDeclaration rules without mutating the input or altering `_meta`,
/// `annotations`, or `outputSchema`. Mirrors `toGeminiCompatibleTool` in
/// `src/agent-host/mcp-schema.ts`.
pub fn project_tool_for_gemini(tool: &Value) -> Value {
    let Some(obj) = tool.as_object() else {
        return tool.clone();
    };
    let mut out = obj.clone();
    if let Some(schema) = obj.get("inputSchema").and_then(Value::as_object) {
        let mut projected = project_schema_node(schema, 0);
        if projected.get("type").and_then(Value::as_str) != Some("object") {
            projected.insert("type".to_owned(), Value::String("object".to_owned()));
        }
        out.insert("inputSchema".to_owned(), Value::Object(projected));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// Internal configuration validation & agent compatibility
// ---------------------------------------------------------------------------

struct ValidatedConfig {
    server_name: String,
    server_title: String,
    server_version: String,
    tools: Vec<Value>,
    allowed_names: HashSet<String>,
    instructions: Option<String>,
    page_size: Option<usize>,
    gemini_schema: bool,
    auth_mode: AuthMode,
    scope_query: Option<String>,
    tools_revision: u64,
    max_body_bytes: usize,
}

fn validate_native_mcp_agent(agent: &str) -> Result<&'static str, &'static str> {
    if !is_agent_id(agent) {
        return Err("invalid_request");
    }
    let harness = harness_of(agent);
    if harness == "external" {
        return Err("unsupported_agent");
    }
    if harness == "fake-agent" || is_retired_harness(agent) {
        return Err("agent_unavailable");
    }
    let spec = find_harness(harness).ok_or("agent_unavailable")?;
    if matches!(spec.id, "deepseek" | "zcode" | "external" | "fake-agent") {
        return Err("unsupported_agent");
    }
    Ok(spec.id)
}

fn validate_config(config: BuiltinMcpConfig) -> Result<ValidatedConfig, &'static str> {
    if config.server_name.is_empty()
        || config.server_name.len() > MAX_SERVER_NAME_BYTES
        || config
            .server_name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid_config");
    }
    if config.server_title.is_empty()
        || config.server_title.len() > MAX_SERVER_NAME_BYTES
        || config.server_title.chars().any(char::is_control)
    {
        return Err("invalid_config");
    }
    if config.server_version.is_empty()
        || config.server_version.len() > MAX_SERVER_NAME_BYTES
        || config.server_version.chars().any(char::is_control)
    {
        return Err("invalid_config");
    }
    if let Some(page_size) = config.page_size
        && page_size == 0
    {
        return Err("invalid_config");
    }
    if let Some(query) = config.scope_query.as_deref()
        && (query.is_empty()
            || query.len() > MAX_SCOPE_QUERY_BYTES
            || query
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#')))
    {
        return Err("invalid_config");
    }
    if config.tools.len() > MAX_TOOLS {
        return Err("invalid_tool_catalog");
    }

    let mut allowed_names = HashSet::with_capacity(config.tools.len());
    for tool in &config.tools {
        let obj = tool.as_object().ok_or("invalid_tool_catalog")?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or("invalid_tool_catalog")?;
        if !is_valid_tool_name(name) || !allowed_names.insert(name.to_owned()) {
            return Err("invalid_tool_catalog");
        }
        if !obj.get("inputSchema").is_some_and(Value::is_object) {
            return Err("invalid_tool_catalog");
        }
        if let Some(desc) = obj.get("description")
            && !desc.is_string()
        {
            return Err("invalid_tool_catalog");
        }
        if let Some(title) = obj.get("title")
            && !title.is_string()
        {
            return Err("invalid_tool_catalog");
        }
        for key in ["outputSchema", "annotations", "_meta"] {
            if let Some(val) = obj.get(key)
                && !val.is_object()
            {
                return Err("invalid_tool_catalog");
            }
        }
    }

    let instructions = config.instructions.filter(|s| !s.is_empty());
    let max_body_bytes = config.max_body_bytes.clamp(MIN_BODY_BYTES, MAX_BODY_BYTES);

    Ok(ValidatedConfig {
        server_name: config.server_name,
        server_title: config.server_title,
        server_version: config.server_version,
        tools: config.tools,
        allowed_names,
        instructions,
        page_size: config.page_size,
        gemini_schema: config.gemini_schema,
        auth_mode: config.auth_mode,
        scope_query: config.scope_query,
        tools_revision: config.tools_revision,
        max_body_bytes,
    })
}

fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_TOOL_NAME_BYTES
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn generate_random_token(num_bytes: usize) -> Result<String, &'static str> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|_| "builtin_mcp_random_failed")?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn constant_time_token_matches(candidate: &[u8], expected_digest: &[u8; 32]) -> bool {
    let actual = Sha256::digest(candidate);
    actual.as_slice().ct_eq(expected_digest.as_slice()).into()
}

// ---------------------------------------------------------------------------
// Shared listener state, sessions, in-flight tracking, and worker bounds
// ---------------------------------------------------------------------------

struct ServerState {
    expected_host: String,
    auth_mode: AuthMode,
    token_digest: [u8; 32],
    server_name: String,
    server_title: String,
    server_version: String,
    instructions: Option<String>,
    page_size: Option<usize>,
    force_gemini_schema: bool,
    max_body_bytes: usize,
    allowed_names: HashSet<String>,
    canonical_tools: Vec<Value>,
    gemini_tools: Vec<Value>,
    forward: Handler,
    shutdown: Arc<AtomicBool>,
    sessions: Mutex<SessionTable>,
    in_flight: Mutex<InFlightTable>,
    next_call_seq: AtomicU64,
    workers: WorkerTracker,
}

impl ServerState {
    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn begin_shutdown(&self) -> bool {
        let first = !self.shutdown.swap(true, Ordering::AcqRel);
        let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        guard.cancel_all();
        first
    }
}

#[derive(Clone, Debug)]
struct McpSession {
    gemini_schema: bool,
    last_used: Instant,
}

#[derive(Default)]
struct SessionTable {
    entries: HashMap<String, McpSession>,
}

impl SessionTable {
    fn create(&mut self, gemini_schema: bool) -> Result<String, &'static str> {
        while self.entries.len() >= MAX_MCP_SESSIONS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, session)| session.last_used)
                .map(|(id, _)| id.clone());
            if let Some(id) = oldest {
                self.entries.remove(&id);
            } else {
                break;
            }
        }
        let id = generate_random_token(SESSION_ID_BYTES)?;
        self.entries.insert(
            id.clone(),
            McpSession {
                gemini_schema,
                last_used: Instant::now(),
            },
        );
        Ok(id)
    }

    fn touch(&mut self, id: &str) -> Option<McpSession> {
        let session = self.entries.get_mut(id)?;
        session.last_used = Instant::now();
        Some(session.clone())
    }

    fn remove(&mut self, id: &str) -> bool {
        self.entries.remove(id).is_some()
    }
}

#[derive(Default)]
struct InFlightTable {
    calls: Vec<(u64, String, CancelToken)>,
}

impl InFlightTable {
    fn register(&mut self, seq: u64, request_key: String, token: CancelToken) {
        self.calls.push((seq, request_key, token));
    }

    fn unregister(&mut self, seq: u64) {
        if let Some(pos) = self.calls.iter().position(|(s, _, _)| *s == seq) {
            self.calls.swap_remove(pos);
        }
    }

    fn cancel_by_request_key(&mut self, request_key: &str) {
        for (_, key, token) in &self.calls {
            if key == request_key {
                token.cancel();
            }
        }
    }

    fn cancel_all(&mut self) {
        for (_, _, token) in &self.calls {
            token.cancel();
        }
    }
}

struct InFlightGuard {
    state: Arc<ServerState>,
    seq: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self
            .state
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.unregister(self.seq);
    }
}

struct WorkerTracker {
    active: Mutex<usize>,
    done: Condvar,
}

impl WorkerTracker {
    fn new() -> Self {
        Self {
            active: Mutex::new(0),
            done: Condvar::new(),
        }
    }

    fn try_acquire(&self) -> bool {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if *guard >= MAX_CONCURRENT_CONNECTIONS {
            return false;
        }
        *guard += 1;
        true
    }

    fn release(&self) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        *guard = guard.saturating_sub(1);
        if *guard == 0 {
            self.done.notify_all();
        }
    }

    fn wait_zero(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *guard > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, result) = self
                .done
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
            if result.timed_out() {
                break;
            }
        }
    }
}

struct WorkerGuard {
    state: Arc<ServerState>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.state.workers.release();
    }
}

// ---------------------------------------------------------------------------
// Accept loop & per-connection HTTP/1.1 handling
// ---------------------------------------------------------------------------

fn wake_loopback_listener(port: u16) {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
}

fn accept_loop(listener: TcpListener, state: Arc<ServerState>) {
    loop {
        if state.is_shutdown() {
            break;
        }
        let (mut stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        if state.is_shutdown() {
            let _ = stream.shutdown(Shutdown::Both);
            break;
        }
        if !peer.ip().is_loopback() {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        if !state.workers.try_acquire() {
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = write_http_error(&mut stream, 503, "Server busy", &[]);
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }

        let worker_state = Arc::clone(&state);
        let spawned = thread::Builder::new()
            .name("kettu-builtin-mcp-req".to_owned())
            .spawn(move || {
                let _guard = WorkerGuard {
                    state: Arc::clone(&worker_state),
                };
                handle_connection(stream, &worker_state);
            });
        if spawned.is_err() {
            state.workers.release();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseFormat {
    Json,
    Sse,
}

#[derive(Debug)]
struct ParsedHead {
    method: String,
    target: String,
    host: Option<String>,
    origin: Option<String>,
    authorization: Option<String>,
    content_length: Option<usize>,
    transfer_encoding: Option<String>,
    content_type: Option<String>,
    accept: Option<String>,
    mcp_session_id: Option<String>,
    mcp_protocol_version: Option<String>,
    upgrade: Option<String>,
    expect: Option<String>,
}

struct HttpFailure {
    status: u16,
    message: &'static str,
    headers: Vec<(&'static str, &'static str)>,
}

impl HttpFailure {
    fn new(status: u16, message: &'static str) -> Self {
        Self {
            status,
            message,
            headers: Vec::new(),
        }
    }

    fn with_header(mut self, name: &'static str, value: &'static str) -> Self {
        self.headers.push((name, value));
        self
    }
}

fn handle_connection(mut stream: TcpStream, state: &Arc<ServerState>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));

    let (head, body_prefix) = match read_http_head(&mut stream) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return,
        Err(fail) => {
            let _ = write_http_error(&mut stream, fail.status, fail.message, &fail.headers);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    serve_request(stream, state, (head, body_prefix), || true)
}

fn serve_request(
    mut stream: TcpStream,
    state: &Arc<ServerState>,
    (head, body_prefix): (ParsedHead, Vec<u8>),
    valid: impl Fn() -> bool,
) {
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    if let Err(fail) = authorize_request(&head, state) {
        let _ = write_http_error(&mut stream, fail.status, fail.message, &fail.headers);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    if let Some(proto_ver) = head.mcp_protocol_version.as_deref()
        && !SUPPORTED_PROTOCOL_VERSIONS.contains(&proto_ver)
    {
        let _ = write_http_error(&mut stream, 400, "Unsupported MCP-Protocol-Version", &[]);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    if head.method == "DELETE" {
        handle_delete(&mut stream, &head, state);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    if head.method != "POST" {
        let _ = write_http_error(
            &mut stream,
            405,
            "Method not allowed",
            &[("Allow", "POST, DELETE")],
        );
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    if !is_json_content_type(head.content_type.as_deref()) {
        let _ = write_http_error(
            &mut stream,
            415,
            "Content-Type must be application/json",
            &[],
        );
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    let response_format = match negotiate_accept(head.accept.as_deref()) {
        Some(fmt) => fmt,
        None => {
            let _ = write_http_error(&mut stream, 406, "Not Acceptable", &[]);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    if let Some(expect) = head.expect.as_deref() {
        if expect.eq_ignore_ascii_case("100-continue") {
            if stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err()
                || stream.flush().is_err()
            {
                return;
            }
        } else {
            let _ = write_http_error(&mut stream, 417, "Expectation failed", &[]);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }

    let body = match read_http_body(&mut stream, &head, body_prefix, state.max_body_bytes) {
        Ok(bytes) => bytes,
        Err(fail) => {
            let _ = write_http_error(&mut stream, fail.status, fail.message, &fail.headers);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    if state.is_shutdown() || !valid() {
        let _ = write_http_error(
            &mut stream,
            401,
            "External authorization changed",
            &[("WWW-Authenticate", "Bearer")],
        );
        return;
    }
    let existing_session = match head.mcp_session_id.as_deref() {
        Some(sid) => {
            let mut table = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
            match table.touch(sid) {
                Some(session) => Some((sid.to_owned(), session)),
                None => {
                    let _ = write_http_error(&mut stream, 404, "Session not found", &[]);
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
            }
        }
        None => None,
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            let payload = jsonrpc_error(Value::Null, ERR_PARSE_ERROR, "Parse error: Invalid JSON");
            let _ = write_jsonrpc_response(&mut stream, 400, &payload, None, ResponseFormat::Json);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    let dispatch = dispatch_jsonrpc(parsed, existing_session.as_ref(), state);
    match dispatch {
        DispatchOutcome::Accepted { session_id } => {
            let _ = write_empty_response(&mut stream, 202, session_id.as_deref());
        }
        DispatchOutcome::Reply {
            payload,
            session_id,
        } => {
            let _ = write_jsonrpc_response(
                &mut stream,
                200,
                &payload,
                session_id.as_deref(),
                response_format,
            );
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn handle_delete(stream: &mut TcpStream, head: &ParsedHead, state: &ServerState) {
    if let Some(sid) = head.mcp_session_id.as_deref() {
        let removed = state
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(sid);
        if removed {
            let _ = write_empty_response(stream, 204, None);
        } else {
            let _ = write_http_error(stream, 404, "Session not found", &[]);
        }
    } else {
        let _ = write_empty_response(stream, 204, None);
    }
}

fn read_http_head(stream: &mut TcpStream) -> Result<Option<(ParsedHead, Vec<u8>)>, HttpFailure> {
    let deadline = Instant::now() + READ_HEAD_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];

    let head_end = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HttpFailure::new(408, "Request timeout"));
        }
        let _ = stream.set_read_timeout(Some(remaining));

        let n = match stream.read(&mut chunk) {
            Ok(0) => {
                return if buf.is_empty() {
                    Ok(None)
                } else {
                    Err(HttpFailure::new(400, "Incomplete HTTP request"))
                };
            }
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(HttpFailure::new(408, "Request timeout"));
            }
            Err(_) => return Ok(None),
        };

        let scan_start = buf.len().saturating_sub(3);
        buf.extend_from_slice(&chunk[..n]);

        if let Some(rel) = find_crlf_crlf(&buf[scan_start..]) {
            let end = scan_start + rel + 4;
            if end > MAX_HEAD_BYTES {
                return Err(HttpFailure::new(431, "Request header fields too large"));
            }
            break end;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err(HttpFailure::new(431, "Request header fields too large"));
        }
    };

    let head_bytes = &buf[..head_end - 4];
    let prefix = buf[head_end..].to_vec();
    let head = parse_http_head(head_bytes)?;
    Ok(Some((head, prefix)))
}

fn find_crlf_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_http_head(raw: &[u8]) -> Result<ParsedHead, HttpFailure> {
    let text = std::str::from_utf8(raw).map_err(|_| HttpFailure::new(400, "Invalid HTTP head"))?;
    let mut lines = text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| HttpFailure::new(400, "Empty request line"))?;

    if request_line.contains(['\r', '\n', '\0']) {
        return Err(HttpFailure::new(400, "Invalid request line"));
    }

    let mut parts = request_line.split(' ');
    let method = parts
        .next()
        .ok_or_else(|| HttpFailure::new(400, "Missing HTTP method"))?;
    let target = parts
        .next()
        .ok_or_else(|| HttpFailure::new(400, "Missing request target"))?;
    let version = parts
        .next()
        .ok_or_else(|| HttpFailure::new(400, "Missing HTTP version"))?;
    if parts.next().is_some() {
        return Err(HttpFailure::new(400, "Malformed request line"));
    }

    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(HttpFailure::new(400, "Invalid HTTP method"));
    }
    if !target.starts_with('/')
        || target.len() > 2048
        || target
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(HttpFailure::new(400, "Invalid request target"));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(HttpFailure::new(505, "HTTP version not supported"));
    }

    let mut head = ParsedHead {
        method: method.to_owned(),
        target: target.to_owned(),
        host: None,
        origin: None,
        authorization: None,
        content_length: None,
        transfer_encoding: None,
        content_type: None,
        accept: None,
        mcp_session_id: None,
        mcp_protocol_version: None,
        upgrade: None,
        expect: None,
    };

    let mut header_count = 0usize;
    let mut seen_connection = false;
    for line in lines {
        if line.is_empty() {
            return Err(HttpFailure::new(400, "Malformed header block"));
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            return Err(HttpFailure::new(431, "Too many headers"));
        }
        if line.starts_with([' ', '\t']) {
            return Err(HttpFailure::new(400, "Obsolete header folding rejected"));
        }
        let (name, raw_value) = line
            .split_once(':')
            .ok_or_else(|| HttpFailure::new(400, "Malformed header line"))?;
        if !is_valid_http_token(name) {
            return Err(HttpFailure::new(400, "Invalid header name"));
        }
        let value = raw_value.trim_matches(|c| c == ' ' || c == '\t');
        if value
            .bytes()
            .any(|b| b == 0 || b == b'\r' || b == b'\n' || (b < 0x20 && b != b'\t') || b == 0x7f)
        {
            return Err(HttpFailure::new(400, "Invalid header value"));
        }

        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "host" => set_singleton(&mut head.host, value)?,
            "origin" => set_singleton(&mut head.origin, value)?,
            "authorization" => set_singleton(&mut head.authorization, value)?,
            "content-length" => {
                if head.content_length.is_some() {
                    return Err(HttpFailure::new(400, "Duplicate Content-Length"));
                }
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(HttpFailure::new(400, "Invalid Content-Length"));
                }
                let parsed = value
                    .parse::<usize>()
                    .map_err(|_| HttpFailure::new(413, "Request payload too large"))?;
                head.content_length = Some(parsed);
            }
            "transfer-encoding" => set_singleton(&mut head.transfer_encoding, value)?,
            "content-type" => set_singleton(&mut head.content_type, value)?,
            "accept" => match &mut head.accept {
                Some(existing) => {
                    existing.push_str(", ");
                    existing.push_str(value);
                }
                None => head.accept = Some(value.to_owned()),
            },
            "mcp-session-id" => set_singleton(&mut head.mcp_session_id, value)?,
            "mcp-protocol-version" => set_singleton(&mut head.mcp_protocol_version, value)?,
            "upgrade" => set_singleton(&mut head.upgrade, value)?,
            "expect" => set_singleton(&mut head.expect, value)?,
            "connection" => {
                if seen_connection {
                    return Err(HttpFailure::new(400, "Duplicate Connection header"));
                }
                seen_connection = true;
            }
            _ => {}
        }
    }

    if head.content_length.is_some() && head.transfer_encoding.is_some() {
        return Err(HttpFailure::new(
            400,
            "Conflicting Content-Length and Transfer-Encoding",
        ));
    }

    Ok(head)
}

fn set_singleton(slot: &mut Option<String>, value: &str) -> Result<(), HttpFailure> {
    if slot.is_some() {
        return Err(HttpFailure::new(400, "Duplicate header"));
    }
    *slot = Some(value.to_owned());
    Ok(())
}

fn is_valid_http_token(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn authorize_request(head: &ParsedHead, state: &ServerState) -> Result<(), HttpFailure> {
    // Reject any browser cross-origin request; native MCP clients never send Origin.
    if head.origin.is_some() {
        return Err(HttpFailure::new(403, "Requests from web pages are refused"));
    }
    // Reject DNS rebinding and non-loopback Host headers.
    let Some(host) = head.host.as_deref() else {
        return Err(HttpFailure::new(403, "Unknown host"));
    };
    if host != state.expected_host {
        return Err(HttpFailure::new(403, "Unknown host"));
    }
    if head.upgrade.is_some() {
        return Err(HttpFailure::new(400, "Upgrade not supported"));
    }

    let path = head.target.split('?').next().unwrap_or_default();
    if path.split('/').any(|seg| seg == "..") {
        return Err(HttpFailure::new(404, "Not found"));
    }

    match state.auth_mode {
        AuthMode::BearerHeader => {
            if path != SERVICE_PATH {
                return Err(HttpFailure::new(404, "Not found"));
            }
            let auth = head
                .authorization
                .as_deref()
                .and_then(|raw| raw.strip_prefix("Bearer "))
                .filter(|tok| {
                    !tok.is_empty()
                        && tok.len() <= MAX_TOKEN_CHARS
                        && tok
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
                .ok_or_else(|| {
                    HttpFailure::new(401, "A session token is required")
                        .with_header("WWW-Authenticate", "Bearer")
                })?;
            if !constant_time_token_matches(auth.as_bytes(), &state.token_digest) {
                return Err(HttpFailure::new(401, "Invalid session token")
                    .with_header("WWW-Authenticate", "Bearer"));
            }
        }
        AuthMode::UrlPath => {
            if path == SERVICE_PATH {
                return Err(HttpFailure::new(401, "A session token is required"));
            }
            let Some(candidate) = path.strip_prefix("/mcp/") else {
                return Err(HttpFailure::new(404, "Not found"));
            };
            if candidate.is_empty()
                || candidate.len() > MAX_TOKEN_CHARS
                || candidate.contains('/')
                || !candidate
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err(HttpFailure::new(401, "Invalid session token"));
            }
            if !constant_time_token_matches(candidate.as_bytes(), &state.token_digest) {
                return Err(HttpFailure::new(401, "Invalid session token"));
            }
        }
    }

    Ok(())
}

fn is_json_content_type(header: Option<&str>) -> bool {
    header
        .and_then(|raw| raw.split(';').next())
        .map(str::trim)
        .is_some_and(|media| media.eq_ignore_ascii_case("application/json"))
}

fn negotiate_accept(header: Option<&str>) -> Option<ResponseFormat> {
    let Some(raw) = header.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(ResponseFormat::Json);
    };
    let mut accepts_json = false;
    let mut accepts_sse = false;

    for part in raw.split(',') {
        let mut segments = part.split(';');
        let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
        if media.is_empty() {
            continue;
        }
        let mut rejected_by_q = false;
        for param in segments {
            let trimmed = param.trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim().eq_ignore_ascii_case("q")
                && let Ok(q) = v.trim().parse::<f32>()
                && q <= 0.0
            {
                rejected_by_q = true;
            }
        }
        if rejected_by_q {
            continue;
        }
        if matches!(media.as_str(), "application/json" | "application/*" | "*/*") {
            accepts_json = true;
        } else if matches!(media.as_str(), "text/event-stream" | "text/*") {
            accepts_sse = true;
        }
    }

    if accepts_json {
        Some(ResponseFormat::Json)
    } else if accepts_sse {
        Some(ResponseFormat::Sse)
    } else {
        None
    }
}

fn read_http_body(
    stream: &mut TcpStream,
    head: &ParsedHead,
    prefix: Vec<u8>,
    max_body_bytes: usize,
) -> Result<Vec<u8>, HttpFailure> {
    if let Some(te) = head.transfer_encoding.as_deref() {
        if !te.trim().eq_ignore_ascii_case("chunked") {
            return Err(HttpFailure::new(501, "Unsupported Transfer-Encoding"));
        }
        return read_chunked_body(stream, prefix, max_body_bytes);
    }

    let Some(content_length) = head.content_length else {
        return Err(HttpFailure::new(411, "Content-Length required"));
    };
    if content_length > max_body_bytes {
        return Err(HttpFailure::new(413, "Request payload too large"));
    }

    let mut body = Vec::with_capacity(content_length.min(64 * 1024));
    let take_prefix = prefix.len().min(content_length);
    body.extend_from_slice(&prefix[..take_prefix]);

    let deadline = Instant::now() + READ_BODY_TIMEOUT;
    let mut chunk = [0u8; 8192];
    while body.len() < content_length {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HttpFailure::new(408, "Request body timeout"));
        }
        let _ = stream.set_read_timeout(Some(remaining));
        let want = (content_length - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) => return Err(HttpFailure::new(400, "Truncated request body")),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(HttpFailure::new(408, "Request body timeout"));
            }
            Err(_) => return Err(HttpFailure::new(400, "Failed to read request body")),
        }
    }

    Ok(body)
}

fn read_chunked_body(
    stream: &mut TcpStream,
    prefix: Vec<u8>,
    max_body_bytes: usize,
) -> Result<Vec<u8>, HttpFailure> {
    let deadline = Instant::now() + READ_BODY_TIMEOUT;
    let mut reader = ChunkReader {
        stream,
        buf: prefix,
        pos: 0,
        deadline,
    };
    let mut out = Vec::new();

    loop {
        let line = reader.read_crlf_line(MAX_CHUNK_LINE_BYTES)?;
        let size_str = line.split(';').next().unwrap_or("").trim();
        if size_str.is_empty() || !size_str.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HttpFailure::new(400, "Invalid chunk size"));
        }
        let chunk_len = usize::from_str_radix(size_str, 16)
            .map_err(|_| HttpFailure::new(413, "Request payload too large"))?;
        if chunk_len == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = reader.read_crlf_line(MAX_TRAILER_BYTES)?;
                if trailer.is_empty() {
                    break;
                }
                trailer_bytes = trailer_bytes.saturating_add(trailer.len() + 2);
                if trailer_bytes > MAX_TRAILER_BYTES {
                    return Err(HttpFailure::new(431, "Chunk trailers too large"));
                }
            }
            return Ok(out);
        }
        let next_total = out
            .len()
            .checked_add(chunk_len)
            .ok_or_else(|| HttpFailure::new(413, "Request payload too large"))?;
        if next_total > max_body_bytes {
            return Err(HttpFailure::new(413, "Request payload too large"));
        }
        reader.read_exact_into(chunk_len, &mut out)?;
        let crlf = reader.read_exact_2()?;
        if crlf != *b"\r\n" {
            return Err(HttpFailure::new(400, "Malformed chunk terminator"));
        }
    }
}

struct ChunkReader<'a> {
    stream: &'a mut TcpStream,
    buf: Vec<u8>,
    pos: usize,
    deadline: Instant,
}

impl ChunkReader<'_> {
    fn fill(&mut self) -> Result<usize, HttpFailure> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HttpFailure::new(408, "Request body timeout"));
        }
        let _ = self.stream.set_read_timeout(Some(remaining));
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let mut tmp = [0u8; 8192];
        loop {
            match self.stream.read(&mut tmp) {
                Ok(0) => return Ok(0),
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    return Err(HttpFailure::new(408, "Request body timeout"));
                }
                Err(_) => return Err(HttpFailure::new(400, "Failed to read chunked body")),
            }
        }
    }

    fn read_crlf_line(&mut self, max_len: usize) -> Result<String, HttpFailure> {
        loop {
            let slice = &self.buf[self.pos..];
            if let Some(rel) = slice.windows(2).position(|w| w == b"\r\n") {
                if rel > max_len {
                    return Err(HttpFailure::new(400, "Chunk line too long"));
                }
                let line = std::str::from_utf8(&slice[..rel])
                    .map_err(|_| HttpFailure::new(400, "Invalid UTF-8 in chunk header"))?
                    .to_owned();
                self.pos += rel + 2;
                return Ok(line);
            }
            if slice.len() >= max_len + 2 {
                return Err(HttpFailure::new(400, "Chunk line too long"));
            }
            if self.fill()? == 0 {
                return Err(HttpFailure::new(400, "Unexpected EOF in chunked body"));
            }
        }
    }

    fn read_exact_into(&mut self, mut count: usize, out: &mut Vec<u8>) -> Result<(), HttpFailure> {
        while count > 0 {
            let avail = self.buf.len().saturating_sub(self.pos);
            if avail == 0 {
                if self.fill()? == 0 {
                    return Err(HttpFailure::new(400, "Truncated chunk data"));
                }
                continue;
            }
            let take = avail.min(count);
            out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            count -= take;
        }
        Ok(())
    }

    fn read_exact_2(&mut self) -> Result<[u8; 2], HttpFailure> {
        let mut out = Vec::with_capacity(2);
        self.read_exact_into(2, &mut out)?;
        Ok([out[0], out[1]])
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        417 => "Expectation Failed",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Internal Server Error",
    }
}

fn write_http_error(
    stream: &mut TcpStream,
    status: u16,
    message: &str,
    extra_headers: &[(&str, &str)],
) -> io::Result<()> {
    let payload = jsonrpc_error(Value::Null, ERR_SERVER, message);
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
        status_reason(status),
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str(&format!(
        "Connection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn write_empty_response(
    stream: &mut TcpStream,
    status: u16,
    session_id: Option<&str>,
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n",
        status_reason(status),
    );
    if let Some(sid) = session_id {
        head.push_str("Mcp-Session-Id: ");
        head.push_str(sid);
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\nContent-Length: 0\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

fn write_jsonrpc_response(
    stream: &mut TcpStream,
    status: u16,
    payload: &Value,
    session_id: Option<&str>,
    format: ResponseFormat,
) -> io::Result<()> {
    let json_bytes = serde_json::to_vec(payload).unwrap_or_default();
    let (content_type, cache_control, body) = match format {
        ResponseFormat::Json => ("application/json", "no-store", json_bytes),
        ResponseFormat::Sse => {
            let mut sse = Vec::with_capacity(json_bytes.len() + 32);
            sse.extend_from_slice(b"event: message\r\ndata: ");
            sse.extend_from_slice(&json_bytes);
            sse.extend_from_slice(b"\r\n\r\n");
            ("text/event-stream; charset=utf-8", "no-cache", sse)
        }
    };

    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nCache-Control: {cache_control}\r\nX-Content-Type-Options: nosniff\r\n",
        status_reason(status),
    );
    if let Some(sid) = session_id {
        head.push_str("Mcp-Session-Id: ");
        head.push_str(sid);
        head.push_str("\r\n");
    }
    head.push_str(&format!(
        "Connection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 & MCP dispatch
// ---------------------------------------------------------------------------

enum DispatchOutcome {
    Accepted {
        session_id: Option<String>,
    },
    Reply {
        payload: Value,
        session_id: Option<String>,
    },
}

fn dispatch_jsonrpc(
    parsed: Value,
    existing_session: Option<&(String, McpSession)>,
    state: &Arc<ServerState>,
) -> DispatchOutcome {
    let mut active_session_id = existing_session.map(|(id, _)| id.clone());
    let mut active_gemini = state.force_gemini_schema
        || existing_session.is_some_and(|(_, session)| session.gemini_schema);

    match parsed {
        Value::Array(items) => {
            if items.is_empty() || items.len() > MAX_BATCH_ITEMS {
                return DispatchOutcome::Reply {
                    payload: jsonrpc_error(Value::Null, ERR_INVALID_REQUEST, "Invalid Request"),
                    session_id: active_session_id,
                };
            }
            let mut replies = Vec::new();
            for item in items {
                if let Some(reply) =
                    handle_single_message(item, &mut active_session_id, &mut active_gemini, state)
                {
                    replies.push(reply);
                }
            }
            if replies.is_empty() {
                DispatchOutcome::Accepted {
                    session_id: active_session_id,
                }
            } else {
                DispatchOutcome::Reply {
                    payload: Value::Array(replies),
                    session_id: active_session_id,
                }
            }
        }
        other => {
            match handle_single_message(other, &mut active_session_id, &mut active_gemini, state) {
                Some(reply) => DispatchOutcome::Reply {
                    payload: reply,
                    session_id: active_session_id,
                },
                None => DispatchOutcome::Accepted {
                    session_id: active_session_id,
                },
            }
        }
    }
}

fn handle_single_message(
    raw: Value,
    active_session_id: &mut Option<String>,
    active_gemini: &mut bool,
    state: &Arc<ServerState>,
) -> Option<Value> {
    let Some(obj) = raw.as_object() else {
        return Some(jsonrpc_error(
            Value::Null,
            ERR_INVALID_REQUEST,
            "Invalid Request",
        ));
    };

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let id = valid_request_id(obj.get("id")).unwrap_or(Value::Null);
        return Some(jsonrpc_error(
            id,
            ERR_INVALID_REQUEST,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }

    let has_id = obj.contains_key("id");
    let request_id = if has_id {
        match valid_request_id(obj.get("id")) {
            Some(id) => Some(id),
            None => {
                return Some(jsonrpc_error(
                    Value::Null,
                    ERR_INVALID_REQUEST,
                    "Invalid Request: id must be a string or integer",
                ));
            }
        }
    } else {
        None
    };

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return request_id.map(|id| {
            jsonrpc_error(
                id,
                ERR_INVALID_REQUEST,
                "Invalid Request: method must be a string",
            )
        });
    };

    if method.is_empty() || method.len() > 128 || method.chars().any(char::is_control) {
        return request_id.map(|id| jsonrpc_error(id, ERR_INVALID_REQUEST, "Invalid method"));
    }

    let params = obj.get("params");

    // Notifications (no `id`) never produce a JSON-RPC response body.
    if request_id.is_none() {
        handle_notification(method, params, state);
        return None;
    }

    let id = request_id.expect("checked Some above");
    let result = match (method, &state.forward) {
        ("ping", _) => handle_ping(params),
        (_, Handler::Route(route)) => {
            let (cancel, _guard) = track_request(&id, state);
            let result = route(method, params.unwrap_or(&Value::Null), cancel);
            result.and_then(|mut result| {
                if method == "initialize" {
                    let negotiation =
                        handle_initialize(params, active_session_id, active_gemini, state)?;
                    result["protocolVersion"] = negotiation["protocolVersion"].clone();
                } else if method == "tools/list"
                    && *active_gemini
                    && let Some(tools) = result["tools"].as_array_mut()
                {
                    for tool in tools {
                        *tool = project_tool_for_gemini(tool);
                    }
                }
                Ok(result)
            })
        }
        ("initialize", _) => handle_initialize(params, active_session_id, active_gemini, state),
        ("tools/list", _) => handle_tools_list(params, *active_gemini, state),
        ("tools/call", Handler::Tools(forward)) => handle_tools_call(&id, params, state, forward),
        _ => Err((ERR_METHOD_NOT_FOUND, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(value) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": value,
        }),
        Err((code, message)) => jsonrpc_error(id, code, &message),
    })
}

fn valid_request_id(raw: Option<&Value>) -> Option<Value> {
    match raw? {
        Value::String(s) if s.len() <= 256 && !s.chars().any(char::is_control) => {
            Some(Value::String(s.clone()))
        }
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(Value::Number(n.clone())),
        _ => None,
    }
}

fn request_id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(format!("s:{s}")),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(format!("n:{n}")),
        _ => None,
    }
}

fn handle_notification(method: &str, params: Option<&Value>, state: &ServerState) {
    if method == "notifications/cancelled"
        && let Some(req_id) = params
            .and_then(Value::as_object)
            .and_then(|p| p.get("requestId"))
            .and_then(request_id_key)
    {
        let mut table = state.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        table.cancel_by_request_key(&req_id);
    }
}

fn handle_initialize(
    params: Option<&Value>,
    active_session_id: &mut Option<String>,
    active_gemini: &mut bool,
    state: &ServerState,
) -> Result<Value, (i64, String)> {
    let Some(obj) = params.and_then(Value::as_object) else {
        return Err((
            ERR_INVALID_PARAMS,
            "initialize params must be an object".to_owned(),
        ));
    };

    let requested_version = obj
        .get("protocolVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
        .ok_or_else(|| {
            (
                ERR_INVALID_PARAMS,
                "protocolVersion must be a non-empty string".to_owned(),
            )
        })?;

    let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested_version) {
        requested_version
    } else {
        LATEST_PROTOCOL_VERSION
    };

    let client_name = obj
        .get("clientInfo")
        .and_then(Value::as_object)
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str);

    let use_gemini = state.force_gemini_schema || client_name.is_some_and(is_gemini_schema_client);
    *active_gemini = use_gemini;

    let sid = state
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .create(use_gemini)
        .map_err(|_| {
            (
                ERR_INTERNAL_ERROR,
                "Failed to allocate MCP session".to_owned(),
            )
        })?;
    *active_session_id = Some(sid);

    let mut result = Map::new();
    result.insert(
        "protocolVersion".to_owned(),
        Value::String(negotiated.to_owned()),
    );
    result.insert(
        "capabilities".to_owned(),
        json!({
            "tools": {
                "listChanged": false,
            }
        }),
    );
    result.insert(
        "serverInfo".to_owned(),
        json!({
            "name": state.server_name,
            "title": state.server_title,
            "version": state.server_version,
        }),
    );
    if let Some(instructions) = state.instructions.as_deref() {
        result.insert(
            "instructions".to_owned(),
            Value::String(instructions.to_owned()),
        );
    }

    Ok(Value::Object(result))
}

fn handle_ping(params: Option<&Value>) -> Result<Value, (i64, String)> {
    match params {
        None | Some(Value::Null) | Some(Value::Object(_)) => Ok(json!({})),
        Some(_) => Err((
            ERR_INVALID_PARAMS,
            "ping params must be an object".to_owned(),
        )),
    }
}

fn handle_tools_list(
    params: Option<&Value>,
    use_gemini_schema: bool,
    state: &ServerState,
) -> Result<Value, (i64, String)> {
    let cursor_str = match params {
        None | Some(Value::Null) => None,
        Some(Value::Object(obj)) => match obj.get("cursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return Err((ERR_INVALID_PARAMS, "cursor must be a string".to_owned()));
            }
        },
        Some(_) => {
            return Err((
                ERR_INVALID_PARAMS,
                "tools/list params must be an object".to_owned(),
            ));
        }
    };

    let source = if use_gemini_schema {
        &state.gemini_tools
    } else {
        &state.canonical_tools
    };

    let offset = match cursor_str {
        None => 0usize,
        Some(raw) => {
            let parsed = decode_cursor(raw)
                .ok_or_else(|| (ERR_INVALID_PARAMS, "Invalid pagination cursor".to_owned()))?;
            if parsed >= source.len() {
                return Err((
                    ERR_INVALID_PARAMS,
                    "Pagination cursor out of range".to_owned(),
                ));
            }
            parsed
        }
    };

    let end = match state.page_size {
        Some(page_size) => offset.saturating_add(page_size).min(source.len()),
        None => source.len(),
    };

    let page: Vec<Value> = source[offset..end].to_vec();
    let mut result = Map::new();
    result.insert("tools".to_owned(), Value::Array(page));
    if end < source.len() {
        result.insert("nextCursor".to_owned(), Value::String(encode_cursor(end)));
    }
    Ok(Value::Object(result))
}

fn encode_cursor(offset: usize) -> String {
    URL_SAFE_NO_PAD.encode(format!("o:{offset}").as_bytes())
}

fn decode_cursor(raw: &str) -> Option<usize> {
    if raw.is_empty() || raw.len() > MAX_CURSOR_BYTES {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw.as_bytes()).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let digits = text.strip_prefix("o:")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok()
}

fn handle_tools_call(
    id: &Value,
    params: Option<&Value>,
    state: &Arc<ServerState>,
    forward: &Arc<ToolForwardFn>,
) -> Result<Value, (i64, String)> {
    let Some(obj) = params.and_then(Value::as_object) else {
        return Err((
            ERR_INVALID_PARAMS,
            "tools/call params must be an object".to_owned(),
        ));
    };

    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return Err((ERR_INVALID_PARAMS, "Tool name must be a string".to_owned()));
    };
    if !is_valid_tool_name(name) {
        return Err((ERR_INVALID_PARAMS, "Invalid tool name".to_owned()));
    }

    // Strict exact allowlist check before any forwarding.
    if !state.allowed_names.contains(name) {
        return Err((
            ERR_INVALID_PARAMS,
            format!("Tool \"{name}\" is not granted for this session"),
        ));
    }

    let arguments = match obj.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err((
                ERR_INVALID_PARAMS,
                "Tool arguments must be a JSON object".to_owned(),
            ));
        }
    };

    let meta = match obj.get("_meta") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(map.clone()),
        Some(_) => {
            return Err((
                ERR_INVALID_PARAMS,
                "Tool _meta must be a JSON object".to_owned(),
            ));
        }
    };

    if state.is_shutdown() {
        return Err((ERR_REQUEST_CANCELLED, "Request cancelled".to_owned()));
    }

    let (cancel, _in_flight_guard) = track_request(id, state);

    let request = ToolCallRequest {
        name: name.to_owned(),
        arguments,
        meta,
        cancel,
    };

    let forward = Arc::clone(forward);
    let outcome = catch_unwind(AssertUnwindSafe(move || forward(request)));

    match outcome {
        Err(_) => Err((ERR_INTERNAL_ERROR, "Tool call handler panicked".to_owned())),
        Ok(Ok(value)) => {
            validate_call_tool_result(&value).map_err(|_| {
                (
                    ERR_INTERNAL_ERROR,
                    "Tool handler returned an invalid MCP CallToolResult".to_owned(),
                )
            })?;
            Ok(value)
        }
        Ok(Err(ToolCallError::InvalidParams(msg))) => {
            Err((ERR_INVALID_PARAMS, sanitize_error_text(&msg)))
        }
        Ok(Err(ToolCallError::NotFound(msg))) => {
            Err((ERR_METHOD_NOT_FOUND, sanitize_error_text(&msg)))
        }
        Ok(Err(ToolCallError::Internal(msg))) => {
            Err((ERR_INTERNAL_ERROR, sanitize_error_text(&msg)))
        }
        Ok(Err(ToolCallError::Cancelled)) => {
            Err((ERR_REQUEST_CANCELLED, "Request cancelled".to_owned()))
        }
        Ok(Err(ToolCallError::ToolError {
            message,
            structured_content,
        })) => {
            let safe_msg = sanitize_error_text(&message);
            let mut result = Map::new();
            result.insert(
                "content".to_owned(),
                json!([{ "type": "text", "text": safe_msg }]),
            );
            if let Some(sc) = structured_content
                && sc.is_object()
            {
                result.insert("structuredContent".to_owned(), sc);
            }
            result.insert("isError".to_owned(), Value::Bool(true));
            Ok(Value::Object(result))
        }
    }
}

fn track_request(id: &Value, state: &Arc<ServerState>) -> (CancelToken, Option<InFlightGuard>) {
    let cancel = CancelToken::new(Arc::clone(&state.shutdown));
    let seq = state.next_call_seq.fetch_add(1, Ordering::Relaxed);
    let guard = request_id_key(id).map(|req_key| {
        state
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .register(seq, req_key, cancel.clone());
        InFlightGuard {
            state: Arc::clone(state),
            seq,
        }
    });
    (cancel, guard)
}

fn validate_call_tool_result(value: &Value) -> Result<(), &'static str> {
    let obj = value.as_object().ok_or("invalid_tool_result")?;
    let content = obj
        .get("content")
        .and_then(Value::as_array)
        .ok_or("invalid_tool_result")?;
    for block in content {
        let block_obj = block.as_object().ok_or("invalid_tool_result")?;
        let block_type = block_obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or("invalid_tool_result")?;
        if block_type.is_empty() {
            return Err("invalid_tool_result");
        }
    }
    if let Some(is_error) = obj.get("isError")
        && !is_error.is_boolean()
    {
        return Err("invalid_tool_result");
    }
    if let Some(sc) = obj.get("structuredContent")
        && !sc.is_object()
    {
        return Err("invalid_tool_result");
    }
    if let Some(meta) = obj.get("_meta")
        && !meta.is_object()
    {
        return Err("invalid_tool_result");
    }
    Ok(())
}

fn sanitize_error_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ERROR_MESSAGE_CHARS));
    for ch in raw.chars() {
        if out.chars().count() >= MAX_ERROR_MESSAGE_CHARS {
            break;
        }
        if ch == '\0' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
            continue;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "Tool call failed".to_owned()
    } else {
        out
    }
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

// ---------------------------------------------------------------------------
// Gemini FunctionDeclaration JSON Schema projection
// Mirrors `src/agent-host/mcp-schema.ts` without mutating source schemas.
// ---------------------------------------------------------------------------

fn is_scalar_type(value: &str) -> bool {
    matches!(
        value,
        "string" | "number" | "integer" | "boolean" | "array" | "object"
    )
}

fn is_combinator_key(key: &str) -> bool {
    matches!(key, "anyOf" | "oneOf" | "allOf" | "not")
}

fn is_null_only_schema(node: &Map<String, Value>) -> bool {
    if node.get("type").and_then(Value::as_str) == Some("null") {
        return true;
    }
    if let Some(arr) = node.get("type").and_then(Value::as_array)
        && !arr.is_empty()
        && arr.iter().all(|v| v.as_str() == Some("null"))
    {
        return true;
    }
    if !node.contains_key("type")
        && let Some(en) = node.get("enum").and_then(Value::as_array)
        && !en.is_empty()
        && en.iter().all(Value::is_null)
    {
        return true;
    }
    false
}

fn includes_null(node: &Map<String, Value>, depth: usize) -> bool {
    if depth >= MAX_SCHEMA_DEPTH {
        return false;
    }
    if is_null_only_schema(node) {
        return true;
    }
    if node.get("nullable").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if let Some(arr) = node.get("type").and_then(Value::as_array)
        && arr.iter().any(|v| v.as_str() == Some("null"))
    {
        return true;
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(list) = node.get(key).and_then(Value::as_array)
            && list
                .iter()
                .filter_map(Value::as_object)
                .any(|entry| includes_null(entry, depth + 1))
        {
            return true;
        }
    }
    false
}

fn extract_combinator_branches<'a>(
    node: &'a Map<String, Value>,
) -> Option<Vec<&'a Map<String, Value>>> {
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(list) = node.get(key).and_then(Value::as_array) {
            let records: Vec<&Map<String, Value>> =
                list.iter().filter_map(Value::as_object).collect();
            if !records.is_empty() {
                return Some(records);
            }
        }
    }
    None
}

fn merge_object_branches(branches: &[Map<String, Value>]) -> Map<String, Value> {
    let mut properties: Map<String, Value> = Map::new();
    let mut common_required: Option<Vec<String>> = None;
    let mut all_closed = true;

    for branch in branches {
        if branch.get("additionalProperties").and_then(Value::as_bool) != Some(false) {
            all_closed = false;
        }
        let branch_req: Vec<String> = branch
            .get("required")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        common_required = match common_required {
            None => Some(branch_req),
            Some(existing) => Some(
                existing
                    .into_iter()
                    .filter(|key| branch_req.contains(key))
                    .collect(),
            ),
        };
        let Some(props) = branch.get("properties").and_then(Value::as_object) else {
            continue;
        };
        for (key, prop_val) in props {
            let Some(prop) = prop_val.as_object() else {
                continue;
            };
            if let Some(existing_obj) = properties.get_mut(key).and_then(Value::as_object_mut) {
                if existing_obj.get("type").and_then(Value::as_str) == Some("string")
                    && prop.get("type").and_then(Value::as_str) == Some("string")
                    && let Some(existing_enum) =
                        existing_obj.get("enum").and_then(Value::as_array).cloned()
                    && let Some(prop_enum) = prop.get("enum").and_then(Value::as_array)
                {
                    let mut merged = existing_enum;
                    for item in prop_enum {
                        if !merged.contains(item) {
                            merged.push(item.clone());
                        }
                    }
                    existing_obj.insert("enum".to_owned(), Value::Array(merged));
                }
                if prop.get("nullable").and_then(Value::as_bool) == Some(true) {
                    existing_obj.insert("nullable".to_owned(), Value::Bool(true));
                }
            } else {
                properties.insert(key.clone(), Value::Object(prop.clone()));
            }
        }
    }

    let mut out = Map::new();
    out.insert("type".to_owned(), Value::String("object".to_owned()));
    out.insert("properties".to_owned(), Value::Object(properties));
    if let Some(req) = common_required
        && !req.is_empty()
    {
        out.insert(
            "required".to_owned(),
            Value::Array(req.into_iter().map(Value::String).collect()),
        );
    }
    if all_closed {
        out.insert("additionalProperties".to_owned(), Value::Bool(false));
    }
    out
}

fn pick_branch(
    branches: &[&Map<String, Value>],
    parent: Option<&Map<String, Value>>,
    parent_nullable: bool,
    depth: usize,
) -> Map<String, Value> {
    let mut has_null = parent_nullable;
    let mut non_null = Vec::new();
    for &branch in branches {
        if includes_null(branch, depth + 1) {
            has_null = true;
        }
        if !is_null_only_schema(branch) {
            non_null.push(branch);
        }
    }

    if non_null.is_empty() {
        let mut out = Map::new();
        out.insert("type".to_owned(), Value::String("string".to_owned()));
        out.insert("nullable".to_owned(), Value::Bool(true));
        if let Some(p) = parent {
            if let Some(desc) = p.get("description").and_then(Value::as_str) {
                out.insert("description".to_owned(), Value::String(desc.to_owned()));
            }
            if let Some(def) = p.get("default") {
                out.insert("default".to_owned(), def.clone());
            }
        }
        return out;
    }

    if non_null.len() == 1 {
        let mut projected = project_schema_node(non_null[0], depth + 1);
        if let Some(p) = parent {
            if !projected.contains_key("description")
                && let Some(desc) = p.get("description").and_then(Value::as_str)
            {
                projected.insert("description".to_owned(), Value::String(desc.to_owned()));
            }
            if !projected.contains_key("default")
                && let Some(def) = p.get("default")
            {
                projected.insert("default".to_owned(), def.clone());
            }
        }
        if has_null {
            projected.insert("nullable".to_owned(), Value::Bool(true));
        }
        return projected;
    }

    let projected_branches: Vec<Map<String, Value>> = non_null
        .iter()
        .map(|branch| project_schema_node(branch, depth + 1))
        .collect();
    if projected_branches
        .iter()
        .any(|b| b.get("nullable").and_then(Value::as_bool) == Some(true))
    {
        has_null = true;
    }

    let types: HashSet<&str> = projected_branches
        .iter()
        .filter_map(|b| b.get("type").and_then(Value::as_str))
        .collect();

    let mut chosen = if types.len() == 1
        && types.contains("object")
        && projected_branches
            .iter()
            .all(|b| b.get("properties").is_some_and(Value::is_object))
    {
        merge_object_branches(&projected_branches)
    } else if types.len() == 2 && types.contains("string") && types.contains("array") {
        projected_branches
            .iter()
            .find(|b| b.get("type").and_then(Value::as_str) == Some("array"))
            .cloned()
            .unwrap_or_else(|| projected_branches[0].clone())
    } else if projected_branches[0].get("type").and_then(Value::as_str) == Some("object") {
        projected_branches[0].clone()
    } else {
        projected_branches
            .iter()
            .find(|b| b.get("type").and_then(Value::as_str) == Some("string"))
            .cloned()
            .unwrap_or_else(|| projected_branches[0].clone())
    };

    if let Some(p) = parent {
        if let Some(desc) = p.get("description").and_then(Value::as_str) {
            chosen.insert("description".to_owned(), Value::String(desc.to_owned()));
        }
        if !chosen.contains_key("default")
            && let Some(def) = p.get("default")
        {
            chosen.insert("default".to_owned(), def.clone());
        }
    }
    if has_null {
        chosen.insert("nullable".to_owned(), Value::Bool(true));
    }
    chosen
}

fn project_schema_node(raw: &Map<String, Value>, depth: usize) -> Map<String, Value> {
    if depth >= MAX_SCHEMA_DEPTH {
        let mut fallback = Map::new();
        fallback.insert("type".to_owned(), Value::String("string".to_owned()));
        return fallback;
    }

    let mut resolved_type: Option<&str> = None;
    let mut nullable = raw.get("nullable").and_then(Value::as_bool) == Some(true);

    match raw.get("type") {
        Some(Value::String(s)) if is_scalar_type(s) => resolved_type = Some(s.as_str()),
        Some(Value::String(s)) if s == "null" => nullable = true,
        Some(Value::Array(items)) => {
            let mut non_null: Vec<&str> = Vec::new();
            for item in items {
                if let Some(s) = item.as_str() {
                    if s == "null" {
                        nullable = true;
                    } else if is_scalar_type(s) {
                        non_null.push(s);
                    }
                }
            }
            if !non_null.is_empty() {
                resolved_type = if non_null.contains(&"integer") && non_null.contains(&"number") {
                    Some("number")
                } else {
                    Some(non_null[0])
                };
            }
        }
        _ => {}
    }

    if resolved_type.is_none()
        && let Some(branches) = extract_combinator_branches(raw)
    {
        return pick_branch(&branches, Some(raw), nullable, depth);
    }

    let final_type = resolved_type.unwrap_or_else(|| {
        if raw.get("properties").is_some_and(Value::is_object) {
            "object"
        } else if raw.contains_key("items") {
            "array"
        } else {
            "string"
        }
    });

    let mut out = Map::new();
    out.insert("type".to_owned(), Value::String(final_type.to_owned()));
    if nullable {
        out.insert("nullable".to_owned(), Value::Bool(true));
    }

    for (key, value) in raw {
        if matches!(
            key.as_str(),
            "type" | "nullable" | "enum" | "properties" | "items" | "additionalProperties"
        ) || is_combinator_key(key)
        {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }

    if final_type == "string"
        && let Some(en) = raw.get("enum").and_then(Value::as_array)
    {
        let valid_enum: Vec<Value> = en
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .collect();
        if !valid_enum.is_empty() {
            out.insert("enum".to_owned(), Value::Array(valid_enum));
        }
    }

    if final_type == "array" {
        let items_schema = match raw.get("items") {
            Some(Value::Array(tuple_items)) => {
                let records: Vec<&Map<String, Value>> =
                    tuple_items.iter().filter_map(Value::as_object).collect();
                if records.is_empty() {
                    let mut s = Map::new();
                    s.insert("type".to_owned(), Value::String("string".to_owned()));
                    s
                } else {
                    pick_branch(&records, None, false, depth + 1)
                }
            }
            Some(Value::Object(item_obj)) => project_schema_node(item_obj, depth + 1),
            _ => {
                let mut s = Map::new();
                s.insert("type".to_owned(), Value::String("string".to_owned()));
                s
            }
        };
        out.insert("items".to_owned(), Value::Object(items_schema));
    }

    if final_type == "object" {
        if let Some(props) = raw.get("properties").and_then(Value::as_object) {
            let mut projected_props = Map::new();
            let empty = Map::new();
            for (prop_key, prop_val) in props {
                let prop_map = prop_val.as_object().unwrap_or(&empty);
                projected_props.insert(
                    prop_key.clone(),
                    Value::Object(project_schema_node(prop_map, depth + 1)),
                );
            }
            out.insert("properties".to_owned(), Value::Object(projected_props));
        }
        match raw.get("additionalProperties") {
            Some(Value::Bool(b)) => {
                out.insert("additionalProperties".to_owned(), Value::Bool(*b));
            }
            Some(Value::Object(ap_obj)) => {
                out.insert(
                    "additionalProperties".to_owned(),
                    Value::Object(project_schema_node(ap_obj, depth + 1)),
                );
            }
            _ => {}
        }
    }

    out
}
