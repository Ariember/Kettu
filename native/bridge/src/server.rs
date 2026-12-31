use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use url::Url;

use crate::control::{BridgeOutMessage, ControlWriter, Lease, LeaseStore};
use crate::proxy::{
    TransportPool, apply_upstream_auth_and_headers, is_gemini_api_version,
    upstream_count_tokens_url, upstream_inference_url, upstream_models_url,
};
use crate::translate::{
    Protocol, RequestContext, StreamTranslator, translate_non_stream_response, translate_request,
};

pub const MAX_REQUEST_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_ERROR_BODY_BYTES: usize = 32 * 1024;
pub const MAX_SSE_LINE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MODELS_BODY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_COUNT_TOKENS_BODY_BYTES: usize = 1024 * 1024;
pub const DEFAULT_COUNT_ESTIMATE: i64 = 1;
const MAX_REDIRECTS: usize = 10;
const CLAUDE_COUNT_TOKENS_DISALLOWED_FIELDS: &[&str] = &[
    "max_tokens",
    "stream",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "metadata",
    "service_tier",
];

pub type BridgeBody = BoxBody<Bytes, io::Error>;

#[derive(Debug, Clone, Copy)]
pub struct BridgeLimits {
    pub max_request_body_bytes: usize,
    pub max_error_body_bytes: usize,
    pub max_sse_line_bytes: usize,
    pub max_models_body_bytes: usize,
    pub max_count_tokens_body_bytes: usize,
}

impl Default for BridgeLimits {
    fn default() -> Self {
        Self {
            max_request_body_bytes: MAX_REQUEST_BODY_BYTES,
            max_error_body_bytes: MAX_ERROR_BODY_BYTES,
            max_sse_line_bytes: MAX_SSE_LINE_BYTES,
            max_models_body_bytes: MAX_MODELS_BODY_BYTES,
            max_count_tokens_body_bytes: MAX_COUNT_TOKENS_BODY_BYTES,
        }
    }
}

enum UpstreamSendError {
    Cancelled,
    Message(String),
}

pub struct BridgeServer {
    store: Arc<LeaseStore>,
    transports: Arc<TransportPool>,
    writer: Option<Arc<ControlWriter>>,
    limits: BridgeLimits,
    shutdown: Option<watch::Receiver<bool>>,
}

impl BridgeServer {
    pub fn new(
        store: Arc<LeaseStore>,
        transports: Arc<TransportPool>,
        writer: Option<Arc<ControlWriter>>,
    ) -> Self {
        Self::with_limits(store, transports, writer, BridgeLimits::default())
    }

    pub fn with_limits(
        store: Arc<LeaseStore>,
        transports: Arc<TransportPool>,
        writer: Option<Arc<ControlWriter>>,
        limits: BridgeLimits,
    ) -> Self {
        Self {
            store,
            transports,
            writer,
            limits,
            shutdown: None,
        }
    }

    pub fn with_shutdown(mut self, shutdown: watch::Receiver<bool>) -> Self {
        self.shutdown = Some(shutdown);
        self
    }

    fn is_shutting_down(&self) -> bool {
        self.shutdown.as_ref().is_some_and(|rx| *rx.borrow())
    }

    async fn race_shutdown<F, T>(&self, fut: F) -> Option<T>
    where
        F: Future<Output = T>,
    {
        let Some(mut rx) = self.shutdown.clone() else {
            return Some(fut.await);
        };
        if *rx.borrow_and_update() {
            return None;
        }
        tokio::select! {
            biased;
            _ = wait_shutdown(&mut rx) => None,
            res = fut => Some(res),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_upstream_request(
        &self,
        effective_proxy: &str,
        mut method: reqwest::Method,
        initial_url: &str,
        mut headers: reqwest::header::HeaderMap,
        mut body: Option<Bytes>,
        is_stream: bool,
    ) -> Result<reqwest::Response, UpstreamSendError> {
        let client = self
            .transports
            .client(effective_proxy)
            .map_err(UpstreamSendError::Message)?;

        if is_stream {
            headers.insert(
                reqwest::header::ACCEPT_ENCODING,
                HeaderValue::from_static("identity"),
            );
        } else {
            headers.remove(reqwest::header::ACCEPT_ENCODING);
        }

        let mut current_url = Url::parse(initial_url)
            .map_err(|err| UpstreamSendError::Message(format!("invalid upstream URL: {err}")))?;

        for hop in 0..=MAX_REDIRECTS {
            let mut req_builder = client
                .request(method.clone(), current_url.clone())
                .headers(headers.clone());
            if let Some(ref payload) = body {
                req_builder = req_builder.body(payload.clone());
            }

            let resp = match self.race_shutdown(req_builder.send()).await {
                Some(Ok(r)) => r,
                Some(Err(err)) => {
                    return Err(UpstreamSendError::Message(err.without_url().to_string()));
                }
                None => return Err(UpstreamSendError::Cancelled),
            };

            let status = resp.status();
            if is_redirect_status(status) {
                if hop == MAX_REDIRECTS {
                    return Err(UpstreamSendError::Message(
                        "Upstream exceeded maximum redirect limit".to_owned(),
                    ));
                }
                let Some(loc_val) = resp.headers().get(reqwest::header::LOCATION) else {
                    return Err(UpstreamSendError::Message(format!(
                        "Upstream returned HTTP {} redirect without Location header",
                        status.as_u16()
                    )));
                };
                let loc_str = loc_val.to_str().map_err(|_| {
                    UpstreamSendError::Message(
                        "Upstream returned redirect with invalid Location header".to_owned(),
                    )
                })?;
                let next_url = current_url.join(loc_str.trim()).map_err(|_| {
                    UpstreamSendError::Message(
                        "Upstream returned redirect with invalid Location URL".to_owned(),
                    )
                })?;
                if !matches!(next_url.scheme(), "http" | "https") {
                    return Err(UpstreamSendError::Message(
                        "Upstream redirect to unsupported URL scheme is not allowed".to_owned(),
                    ));
                }
                if next_url.origin() != current_url.origin()
                    || next_url.username() != current_url.username()
                    || next_url.password() != current_url.password()
                {
                    return Err(UpstreamSendError::Message(
                        "Upstream cross-origin redirect is not allowed".to_owned(),
                    ));
                }
                if matches!(status.as_u16(), 301..=303)
                    && method != reqwest::Method::GET
                    && method != reqwest::Method::HEAD
                {
                    method = reqwest::Method::GET;
                    body = None;
                    headers.remove(reqwest::header::CONTENT_TYPE);
                }
                current_url = next_url;
                continue;
            }

            if let Some(enc) = unsupported_content_encoding(resp.headers()) {
                return Err(UpstreamSendError::Message(format!(
                    "Upstream returned unsupported Content-Encoding: {enc}"
                )));
            }

            return Ok(resp);
        }

        Err(UpstreamSendError::Message(
            "Upstream exceeded maximum redirect limit".to_owned(),
        ))
    }

    pub async fn handle(&self, req: Request<Incoming>) -> Response<BridgeBody> {
        let method = req.method().clone();
        let raw_path = req.uri().path().to_owned();

        if self.is_shutting_down() {
            return shutdown_error_response(format_for_path(&raw_path));
        }

        if method == Method::GET && raw_path == "/health" {
            return json_response(StatusCode::OK, Bytes::from_static(br#"{"ok":true}"#));
        }

        let token = extract_session_token(&req);
        let Some(lease) = self.store.get(&token) else {
            return protocol_error_response(
                format_for_path(&raw_path),
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "Invalid or expired bridge session token",
            );
        };

        let clean_path = raw_path.trim_end_matches('/');
        if method == Method::GET && is_models_list_path(clean_path) {
            return self.handle_models(&lease).await;
        }

        if method != Method::POST {
            return protocol_error_response(
                &lease.agent_protocol,
                StatusCode::METHOD_NOT_ALLOWED,
                "invalid_request_error",
                "Method not allowed",
            );
        }

        if let Some((model, action)) = parse_gemini_model_action(clean_path) {
            return match action {
                "generateContent" => {
                    self.handle_inference(req, &lease, "gemini", model, false)
                        .await
                }
                "streamGenerateContent" => {
                    self.handle_inference(req, &lease, "gemini", model, true)
                        .await
                }
                "countTokens" => self.handle_count_tokens(req, &lease, "gemini", model).await,
                _ => protocol_error_response(
                    "gemini",
                    StatusCode::NOT_FOUND,
                    "not_found_error",
                    &format!("Unsupported Gemini method {action:?}"),
                ),
            };
        }

        match clean_path {
            "/v1/messages/count_tokens" | "/messages/count_tokens" => {
                self.handle_count_tokens(req, &lease, "claude", "").await
            }
            "/v1/responses/input_tokens" | "/responses/input_tokens" => {
                self.handle_count_tokens(req, &lease, "openai-response", "")
                    .await
            }
            "/v1/messages" | "/messages" => {
                self.handle_inference(req, &lease, "claude", "", false)
                    .await
            }
            "/v1/responses" | "/responses" => {
                self.handle_inference(req, &lease, "openai-response", "", false)
                    .await
            }
            "/v1/chat/completions" | "/chat/completions" => {
                self.handle_inference(req, &lease, "openai", "", false)
                    .await
            }
            _ => protocol_error_response(
                &lease.agent_protocol,
                StatusCode::NOT_FOUND,
                "not_found_error",
                &format!("Unsupported bridge path {raw_path:?}"),
            ),
        }
    }

    fn report_conversion_error(&self, lease: &Lease, status: u16, stage: &str, detail: &str) {
        let Some(writer) = &self.writer else {
            return;
        };
        let effective_proxy = self.store.effective_proxy(Some(lease));
        let _ = writer.send(&BridgeOutMessage::conversion_error(
            lease.token.clone(),
            status,
            stage.to_owned(),
            redact_secrets_with_proxy(detail, lease, &effective_proxy),
        ));
    }

    async fn handle_models(&self, lease: &Lease) -> Response<BridgeBody> {
        let target_url = upstream_models_url(&lease.upstream_url, &lease.upstream_protocol);
        let effective_proxy = self.store.effective_proxy(Some(lease));

        let mut headers = reqwest::header::HeaderMap::new();
        apply_upstream_auth_and_headers(&mut headers, lease);

        let up_resp = match self
            .send_upstream_request(
                &effective_proxy,
                reqwest::Method::GET,
                &target_url,
                headers,
                None,
                false,
            )
            .await
        {
            Ok(r) => r,
            Err(UpstreamSendError::Cancelled) => {
                return shutdown_error_response(&lease.agent_protocol);
            }
            Err(UpstreamSendError::Message(err)) => {
                return protocol_error_response(
                    &lease.agent_protocol,
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &redact_secrets_with_proxy(&err, lease, &effective_proxy),
                );
            }
        };

        let up_status_code = up_resp.status().as_u16();
        let status = StatusCode::from_u16(up_status_code).unwrap_or(StatusCode::BAD_GATEWAY);
        if !(200..300).contains(&up_status_code) && up_status_code < 400 {
            let err_body = match self
                .race_shutdown(read_reqwest_limited_lossy(
                    up_resp,
                    self.limits.max_error_body_bytes,
                ))
                .await
            {
                Some(b) => b,
                None => return shutdown_error_response(&lease.agent_protocol),
            };
            let detail = redact_secrets_with_proxy(
                &extract_upstream_error_message(up_status_code, &err_body),
                lease,
                &effective_proxy,
            );
            return protocol_error_response(
                &lease.agent_protocol,
                StatusCode::BAD_GATEWAY,
                "api_error",
                &detail,
            );
        }

        let ct = up_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("application/json")
            .to_owned();

        let body = match self
            .race_shutdown(read_reqwest_limited(
                up_resp,
                self.limits.max_models_body_bytes,
            ))
            .await
        {
            Some(Ok(b)) => b,
            Some(Err(err)) => {
                return protocol_error_response(
                    &lease.agent_protocol,
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &redact_secrets_with_proxy(&err, lease, &effective_proxy),
                );
            }
            None => return shutdown_error_response(&lease.agent_protocol),
        };

        let out_bytes = if status.as_u16() >= 400 {
            let text = String::from_utf8_lossy(&body);
            Bytes::from(redact_secrets_with_proxy(&text, lease, &effective_proxy).into_bytes())
        } else {
            Bytes::from(body)
        };

        let mut resp = Response::new(full_body(out_bytes));
        *resp.status_mut() = status;
        if let Ok(val) = HeaderValue::from_str(&ct) {
            resp.headers_mut().insert(http::header::CONTENT_TYPE, val);
        }
        resp
    }

    async fn handle_inference(
        &self,
        req: Request<Incoming>,
        lease: &Arc<Lease>,
        path_protocol: &str,
        path_model: &str,
        path_stream: bool,
    ) -> Response<BridgeBody> {
        let agent_protocol = if lease.agent_protocol.is_empty() {
            path_protocol
        } else {
            lease.agent_protocol.as_str()
        };
        if agent_protocol != path_protocol {
            let msg = format!(
                "Lease protocol {agent_protocol:?} does not match endpoint {path_protocol:?}"
            );
            self.report_conversion_error(lease, 400, "request", &msg);
            return protocol_error_response(
                path_protocol,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                &msg,
            );
        }

        let raw_body = match self
            .race_shutdown(read_limited_incoming(
                req.into_body(),
                self.limits.max_request_body_bytes,
            ))
            .await
        {
            Some(Ok(b)) => b,
            Some(Err(_)) => {
                return protocol_error_response(
                    agent_protocol,
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "Failed to read request body",
                );
            }
            None => return shutdown_error_response(agent_protocol),
        };

        if serde_json::from_slice::<serde::de::IgnoredAny>(&raw_body).is_err() {
            let msg = "Request payload is not valid JSON";
            self.report_conversion_error(lease, 400, "request", msg);
            return protocol_error_response(
                agent_protocol,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                msg,
            );
        }

        let (mut model, mut stream) = extract_model_and_stream(&raw_body);
        if path_protocol == "gemini" {
            model = path_model.to_owned();
            stream = path_stream;
        }

        let (Some(from_proto), Some(to_proto)) = (
            Protocol::parse(agent_protocol),
            Protocol::parse(&lease.upstream_protocol),
        ) else {
            let msg = format!(
                "No protocol translator from {} to {}",
                agent_protocol, lease.upstream_protocol
            );
            self.report_conversion_error(lease, 502, "request", &msg);
            return protocol_error_response(
                agent_protocol,
                StatusCode::BAD_GATEWAY,
                "api_error",
                &msg,
            );
        };

        let translated_req =
            match translate_request(from_proto, to_proto, &model, &raw_body, stream) {
                Ok(bytes) => bytes,
                Err(_) => {
                    let msg = format!(
                        "Could not convert {} request to {}",
                        agent_protocol, lease.upstream_protocol
                    );
                    self.report_conversion_error(lease, 422, "request", &msg);
                    return protocol_error_response(
                        agent_protocol,
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_request_error",
                        &msg,
                    );
                }
            };

        let effective_proxy = self.store.effective_proxy(Some(lease));
        let target_url = match upstream_inference_url(
            &lease.upstream_url,
            &lease.upstream_protocol,
            &model,
            stream,
        ) {
            Ok(u) => u,
            Err(err) => {
                self.report_conversion_error(lease, 502, "request", &err);
                return protocol_error_response(
                    agent_protocol,
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &redact_secrets_with_proxy(&err, lease, &effective_proxy),
                );
            }
        };

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static(if stream {
                "text/event-stream"
            } else {
                "application/json"
            }),
        );
        apply_upstream_auth_and_headers(&mut headers, lease);

        let up_resp = match self
            .send_upstream_request(
                &effective_proxy,
                reqwest::Method::POST,
                &target_url,
                headers,
                Some(Bytes::from(translated_req)),
                stream,
            )
            .await
        {
            Ok(r) => r,
            Err(UpstreamSendError::Cancelled) => {
                return shutdown_error_response(agent_protocol);
            }
            Err(UpstreamSendError::Message(err)) => {
                let detail = redact_secrets_with_proxy(&err, lease, &effective_proxy);
                return protocol_error_response(
                    agent_protocol,
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &detail,
                );
            }
        };

        let up_status_code = up_resp.status().as_u16();
        if up_status_code >= 400 {
            let err_body = match self
                .race_shutdown(read_reqwest_limited_lossy(
                    up_resp,
                    self.limits.max_error_body_bytes,
                ))
                .await
            {
                Some(b) => b,
                None => return shutdown_error_response(agent_protocol),
            };
            let detail = redact_secrets_with_proxy(
                &extract_upstream_error_message(up_status_code, &err_body),
                lease,
                &effective_proxy,
            );
            if is_conversion_related_http_status(up_status_code) {
                self.report_conversion_error(lease, up_status_code, "upstream", &detail);
            }
            let status = StatusCode::from_u16(up_status_code).unwrap_or(StatusCode::BAD_GATEWAY);
            return protocol_error_response(
                agent_protocol,
                status,
                error_type_for_status(up_status_code),
                &detail,
            );
        }
        if !(200..300).contains(&up_status_code) {
            let err_body = match self
                .race_shutdown(read_reqwest_limited_lossy(
                    up_resp,
                    self.limits.max_error_body_bytes,
                ))
                .await
            {
                Some(b) => b,
                None => return shutdown_error_response(agent_protocol),
            };
            let detail = redact_secrets_with_proxy(
                &extract_upstream_error_message(up_status_code, &err_body),
                lease,
                &effective_proxy,
            );
            return protocol_error_response(
                agent_protocol,
                StatusCode::BAD_GATEWAY,
                "api_error",
                &detail,
            );
        }

        let req_ctx = RequestContext::from_original_request(from_proto, &model, &raw_body);
        if !stream {
            return self
                .handle_non_stream_response(
                    lease,
                    from_proto,
                    to_proto,
                    &req_ctx,
                    &effective_proxy,
                    up_resp,
                )
                .await;
        }
        self.handle_stream_response(
            lease,
            from_proto,
            to_proto,
            req_ctx,
            effective_proxy,
            up_resp,
        )
        .await
    }

    async fn handle_non_stream_response(
        &self,
        lease: &Lease,
        agent_proto: Protocol,
        upstream_proto: Protocol,
        req_ctx: &RequestContext,
        effective_proxy: &str,
        up_resp: reqwest::Response,
    ) -> Response<BridgeBody> {
        let up_status = StatusCode::from_u16(up_resp.status().as_u16()).unwrap_or(StatusCode::OK);
        let resp_body = match self
            .race_shutdown(read_reqwest_limited(
                up_resp,
                self.limits.max_request_body_bytes,
            ))
            .await
        {
            Some(Ok(b)) => b,
            Some(Err(err)) => {
                let detail = redact_secrets_with_proxy(&err, lease, effective_proxy);
                self.report_conversion_error(lease, 502, "response", &detail);
                return protocol_error_response(
                    agent_proto.as_str(),
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &detail,
                );
            }
            None => return shutdown_error_response(agent_proto.as_str()),
        };

        if agent_proto == upstream_proto {
            return json_response(up_status, Bytes::from(resp_body));
        }

        match translate_non_stream_response(upstream_proto, agent_proto, req_ctx, &resp_body) {
            Ok(out) if !out.is_empty() => json_response(StatusCode::OK, Bytes::from(out)),
            Ok(_) => {
                let msg = format!(
                    "Could not convert {} response back to {}",
                    lease.upstream_protocol,
                    agent_proto.as_str()
                );
                self.report_conversion_error(lease, 502, "response", &msg);
                protocol_error_response(
                    agent_proto.as_str(),
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &msg,
                )
            }
            Err(err) => {
                let detail = redact_secrets_with_proxy(&err, lease, effective_proxy);
                self.report_conversion_error(lease, 502, "response", &detail);
                protocol_error_response(
                    agent_proto.as_str(),
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &detail,
                )
            }
        }
    }

    async fn handle_stream_response(
        &self,
        lease: &Arc<Lease>,
        agent_proto: Protocol,
        upstream_proto: Protocol,
        req_ctx: RequestContext,
        effective_proxy: String,
        up_resp: reqwest::Response,
    ) -> Response<BridgeBody> {
        let ct = up_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.contains("application/json") && !ct.contains("text/event-stream") {
            return self
                .handle_non_stream_response(
                    lease,
                    agent_proto,
                    upstream_proto,
                    &req_ctx,
                    &effective_proxy,
                    up_resp,
                )
                .await;
        }

        let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, io::Error>>(32);
        let lease_owned = Arc::clone(lease);
        let writer_owned = self.writer.clone();
        let limits = self.limits;
        let mut shutdown_rx = self.shutdown.clone();

        tokio::spawn(async move {
            if is_optional_shutdown(&shutdown_rx) {
                return;
            }
            let mut byte_stream = up_resp.bytes_stream();

            if agent_proto == upstream_proto {
                loop {
                    tokio::select! {
                        biased;
                        _ = wait_optional_shutdown(&mut shutdown_rx) => return,
                        _ = tx.closed() => return,
                        next = byte_stream.next() => {
                            match next {
                                Some(Ok(chunk)) => {
                                    if !chunk.is_empty()
                                        && !send_stream_frame(
                                            &tx,
                                            &mut shutdown_rx,
                                            Ok(Frame::data(chunk)),
                                        )
                                        .await
                                    {
                                        return;
                                    }
                                }
                                Some(Err(err)) => {
                                    if !tx.is_closed() && !is_optional_shutdown(&shutdown_rx) {
                                        let msg = redact_secrets_with_proxy(
                                            &err.to_string(),
                                            &lease_owned,
                                            &effective_proxy,
                                        );
                                        let _ = send_stream_frame(
                                            &tx,
                                            &mut shutdown_rx,
                                            Err(io::Error::other(msg)),
                                        )
                                        .await;
                                    }
                                    return;
                                }
                                None => return,
                            }
                        }
                    }
                }
            }

            let mut translator = StreamTranslator::new(upstream_proto, agent_proto, req_ctx);
            let mut line_buf: Vec<u8> = Vec::with_capacity(4096);
            let mut frame_data: Vec<Vec<u8>> = Vec::new();
            let mut frame_bytes: usize = 0;
            let mut raw_json_err_buf: Option<Vec<u8>> = None;
            let mut current_event = String::new();
            let mut seen_done = false;
            let mut wrote_any = false;

            let emit_chunk = |chunk: Vec<u8>, wrote_any: &mut bool| -> Option<Bytes> {
                if chunk.is_empty() {
                    return None;
                }
                let mut out = chunk;
                if !out.ends_with(b"\n\n") && !out.ends_with(b"\r\n\r\n") {
                    if out.ends_with(b"\r\n") {
                        out.extend_from_slice(b"\r\n");
                    } else if out.ends_with(b"\n") {
                        out.push(b'\n');
                    } else {
                        out.extend_from_slice(b"\n\n");
                    }
                }
                *wrote_any = true;
                Some(Bytes::from(out))
            };

            let report_error = |stage: &str, detail: &str| {
                let clean = redact_secrets_with_proxy(detail, &lease_owned, &effective_proxy);
                if let Some(w) = &writer_owned {
                    let _ = w.send(&BridgeOutMessage::conversion_error(
                        lease_owned.token.clone(),
                        502,
                        stage.to_owned(),
                        clean.clone(),
                    ));
                }
                format_sse_error_event(agent_proto.as_str(), &clean)
            };

            let mut stream_failed = false;
            let mut stream_done = false;

            'outer: loop {
                let next_chunk = tokio::select! {
                    biased;
                    _ = wait_optional_shutdown(&mut shutdown_rx) => return,
                    _ = tx.closed() => return,
                    item = byte_stream.next() => item,
                };
                match next_chunk {
                    Some(Ok(chunk)) => {
                        for &byte in chunk.as_ref() {
                            if byte == b'\n' {
                                if line_buf.last() == Some(&b'\r') {
                                    line_buf.pop();
                                }
                                let action = process_sse_line(
                                    &line_buf,
                                    &mut frame_data,
                                    &mut frame_bytes,
                                    &mut raw_json_err_buf,
                                    &mut current_event,
                                    &mut seen_done,
                                    limits.max_sse_line_bytes,
                                    limits.max_error_body_bytes,
                                    &mut translator,
                                );
                                line_buf.clear();

                                match action {
                                    LineAction::Continue => {}
                                    LineAction::Emit(chunks, done) => {
                                        for c in chunks {
                                            if let Some(b) = emit_chunk(c, &mut wrote_any)
                                                && !send_stream_frame(
                                                    &tx,
                                                    &mut shutdown_rx,
                                                    Ok(Frame::data(b)),
                                                )
                                                .await
                                            {
                                                return;
                                            }
                                        }
                                        if done {
                                            stream_done = true;
                                            break 'outer;
                                        }
                                    }
                                    LineAction::Fail(stage, detail) => {
                                        if tx.is_closed() || is_optional_shutdown(&shutdown_rx) {
                                            return;
                                        }
                                        let err_bytes = report_error(stage, &detail);
                                        if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                                            let _ = send_stream_frame(
                                                &tx,
                                                &mut shutdown_rx,
                                                Ok(Frame::data(b)),
                                            )
                                            .await;
                                        }
                                        stream_failed = true;
                                        break 'outer;
                                    }
                                }
                            } else {
                                if line_buf.len() >= limits.max_sse_line_bytes {
                                    if tx.is_closed() || is_optional_shutdown(&shutdown_rx) {
                                        return;
                                    }
                                    let err_bytes =
                                        report_error("stream", "Upstream SSE line exceeded limit");
                                    if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                                        let _ = send_stream_frame(
                                            &tx,
                                            &mut shutdown_rx,
                                            Ok(Frame::data(b)),
                                        )
                                        .await;
                                    }
                                    stream_failed = true;
                                    break 'outer;
                                }
                                line_buf.push(byte);
                            }
                        }
                    }
                    Some(Err(err)) => {
                        if tx.is_closed() || is_optional_shutdown(&shutdown_rx) {
                            return;
                        }
                        let err_bytes = report_error("stream", &err.to_string());
                        if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                            let _ =
                                send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b))).await;
                        }
                        stream_failed = true;
                        break;
                    }
                    None => break,
                }
            }

            if tx.is_closed() || is_optional_shutdown(&shutdown_rx) {
                return;
            }

            if !stream_failed && !stream_done {
                if !line_buf.is_empty() {
                    if line_buf.last() == Some(&b'\r') {
                        line_buf.pop();
                    }
                    match process_sse_line(
                        &line_buf,
                        &mut frame_data,
                        &mut frame_bytes,
                        &mut raw_json_err_buf,
                        &mut current_event,
                        &mut seen_done,
                        limits.max_sse_line_bytes,
                        limits.max_error_body_bytes,
                        &mut translator,
                    ) {
                        LineAction::Continue => {}
                        LineAction::Emit(chunks, _done) => {
                            for c in chunks {
                                if let Some(b) = emit_chunk(c, &mut wrote_any)
                                    && !send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b)))
                                        .await
                                {
                                    return;
                                }
                            }
                        }
                        LineAction::Fail(stage, detail) => {
                            let err_bytes = report_error(stage, &detail);
                            if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                                let _ =
                                    send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b)))
                                        .await;
                            }
                            stream_failed = true;
                        }
                    }
                }

                if !stream_failed
                    && !stream_done
                    && let Some(raw_buf) = raw_json_err_buf.take()
                {
                    let msg = extract_upstream_error_message(502, &raw_buf);
                    let err_bytes = report_error("upstream", &msg);
                    if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                        let _ = send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b))).await;
                    }
                    stream_failed = true;
                }

                if !stream_failed && !stream_done && !frame_data.is_empty() {
                    match flush_sse_frame(
                        &mut frame_data,
                        &mut frame_bytes,
                        &mut current_event,
                        &mut seen_done,
                        &mut translator,
                    ) {
                        LineAction::Continue => {}
                        LineAction::Emit(chunks, _done) => {
                            for c in chunks {
                                if let Some(b) = emit_chunk(c, &mut wrote_any)
                                    && !send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b)))
                                        .await
                                {
                                    return;
                                }
                            }
                        }
                        LineAction::Fail(stage, detail) => {
                            let err_bytes = report_error(stage, &detail);
                            if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                                let _ =
                                    send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b)))
                                        .await;
                            }
                            stream_failed = true;
                        }
                    }
                }

                if !stream_failed && !seen_done {
                    match translator.finish() {
                        Ok(chunks) => {
                            for c in chunks {
                                if let Some(b) = emit_chunk(c, &mut wrote_any)
                                    && !send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b)))
                                        .await
                                {
                                    return;
                                }
                            }
                        }
                        Err(err) => {
                            let err_bytes = report_error("stream", &err);
                            if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                                let _ =
                                    send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b)))
                                        .await;
                            }
                            stream_failed = true;
                        }
                    }
                }
            }

            if !stream_failed
                && !wrote_any
                && !tx.is_closed()
                && !is_optional_shutdown(&shutdown_rx)
            {
                let msg = format!(
                    "Upstream {} stream produced no convertible events",
                    lease_owned.upstream_protocol
                );
                let err_bytes = report_error("stream", &msg);
                if let Some(b) = emit_chunk(err_bytes, &mut wrote_any) {
                    let _ = send_stream_frame(&tx, &mut shutdown_rx, Ok(Frame::data(b))).await;
                }
            }
        });

        let stream = MpscStream(rx);
        let body = BodyExt::boxed(StreamBody::new(stream));
        let mut resp = Response::new(body);
        *resp.status_mut() = StatusCode::OK;
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        resp.headers_mut().insert(
            http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        );
        resp.headers_mut().insert(
            http::header::CONNECTION,
            HeaderValue::from_static("keep-alive"),
        );
        resp
    }

    async fn handle_count_tokens(
        &self,
        req: Request<Incoming>,
        lease: &Lease,
        path_protocol: &str,
        path_model: &str,
    ) -> Response<BridgeBody> {
        let raw_body = match self
            .race_shutdown(read_limited_incoming(
                req.into_body(),
                self.limits.max_request_body_bytes,
            ))
            .await
        {
            Some(Ok(b)) => b,
            Some(Err(_)) => {
                return protocol_error_response(
                    path_protocol,
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "Failed to read request body",
                );
            }
            None => return shutdown_error_response(path_protocol),
        };
        if serde_json::from_slice::<serde::de::IgnoredAny>(&raw_body).is_err() {
            return protocol_error_response(
                path_protocol,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "Request payload is not valid JSON",
            );
        }

        let (mut model, _) = extract_model_and_stream(&raw_body);
        if path_protocol == "gemini" {
            model = path_model.to_owned();
        }

        let from_proto = Protocol::parse(path_protocol);
        let to_proto = Protocol::parse(&lease.upstream_protocol);

        if let (Some(from), Some(to)) = (from_proto, to_proto)
            && let Some(count_url) =
                upstream_count_tokens_url(&lease.upstream_url, &lease.upstream_protocol, &model)
        {
            let translated_payload = if from != to {
                translate_request(from, to, &model, &raw_body, false)
                    .ok()
                    .map(|translated| {
                        if to == Protocol::Claude {
                            strip_json_fields(&translated, CLAUDE_COUNT_TOKENS_DISALLOWED_FIELDS)
                        } else {
                            strip_json_fields(&translated, &["stream"])
                        }
                    })
            } else {
                Some(raw_body.clone())
            };

            if let Some(mut payload) = translated_payload {
                if to == Protocol::Gemini {
                    payload = strip_json_fields(
                        &payload,
                        &["tools", "toolConfig", "generationConfig", "safetySettings"],
                    );
                }

                let effective_proxy = self.store.effective_proxy(Some(lease));
                let mut headers = reqwest::header::HeaderMap::new();
                headers.insert(
                    reqwest::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                apply_upstream_auth_and_headers(&mut headers, lease);

                match self
                    .send_upstream_request(
                        &effective_proxy,
                        reqwest::Method::POST,
                        &count_url,
                        headers,
                        Some(Bytes::from(payload)),
                        false,
                    )
                    .await
                {
                    Ok(up_resp) => {
                        let status_code = up_resp.status().as_u16();
                        if status_code == 401 || status_code == 403 {
                            let body = match self
                                .race_shutdown(read_reqwest_limited_lossy(
                                    up_resp,
                                    self.limits.max_error_body_bytes,
                                ))
                                .await
                            {
                                Some(b) => b,
                                None => return shutdown_error_response(path_protocol),
                            };
                            let detail = redact_secrets_with_proxy(
                                &extract_upstream_error_message(status_code, &body),
                                lease,
                                &effective_proxy,
                            );
                            let status = StatusCode::from_u16(status_code)
                                .unwrap_or(StatusCode::UNAUTHORIZED);
                            return protocol_error_response(
                                path_protocol,
                                status,
                                error_type_for_status(status_code),
                                &detail,
                            );
                        }
                        if (200..300).contains(&status_code) {
                            let body = match self
                                .race_shutdown(read_reqwest_limited(
                                    up_resp,
                                    self.limits.max_count_tokens_body_bytes,
                                ))
                                .await
                            {
                                Some(Ok(b)) => Some(b),
                                Some(Err(_)) => None,
                                None => return shutdown_error_response(path_protocol),
                            };
                            if let Some(body) = body {
                                if let Some(count) = extract_token_count(&body) {
                                    return json_response(
                                        StatusCode::OK,
                                        Bytes::from(format_token_count_response(
                                            path_protocol,
                                            count,
                                        )),
                                    );
                                }
                                if path_protocol == lease.upstream_protocol {
                                    let status =
                                        StatusCode::from_u16(status_code).unwrap_or(StatusCode::OK);
                                    return json_response(status, Bytes::from(body));
                                }
                            }
                        }
                    }
                    Err(UpstreamSendError::Cancelled) => {
                        return shutdown_error_response(path_protocol);
                    }
                    Err(UpstreamSendError::Message(_)) => {}
                }
            }
        }

        let estimated = estimate_input_tokens(&raw_body);
        json_response(
            StatusCode::OK,
            Bytes::from(format_token_count_response(path_protocol, estimated)),
        )
    }
}

fn is_redirect_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

fn unsupported_content_encoding(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let mut unsupported = Vec::new();
    for val in headers.get_all(reqwest::header::CONTENT_ENCODING) {
        let raw = val.to_str().unwrap_or("<invalid>");
        for token in raw.split(',') {
            let trimmed = token.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("identity") {
                unsupported.push(trimmed.to_owned());
            }
        }
    }
    if unsupported.is_empty() {
        None
    } else {
        Some(unsupported.join(", "))
    }
}

fn shutdown_error_response(protocol: &str) -> Response<BridgeBody> {
    protocol_error_response(
        protocol,
        StatusCode::SERVICE_UNAVAILABLE,
        "api_error",
        "Bridge is shutting down",
    )
}

fn is_optional_shutdown(rx: &Option<watch::Receiver<bool>>) -> bool {
    rx.as_ref().is_some_and(|r| *r.borrow())
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    loop {
        if rx.changed().await.is_err() || *rx.borrow_and_update() {
            return;
        }
    }
}

async fn wait_optional_shutdown(rx: &mut Option<watch::Receiver<bool>>) {
    match rx {
        Some(r) => wait_shutdown(r).await,
        None => std::future::pending::<()>().await,
    }
}

async fn send_stream_frame(
    tx: &mpsc::Sender<Result<Frame<Bytes>, io::Error>>,
    shutdown_rx: &mut Option<watch::Receiver<bool>>,
    item: Result<Frame<Bytes>, io::Error>,
) -> bool {
    if is_optional_shutdown(shutdown_rx) {
        return false;
    }
    tokio::select! {
        biased;
        _ = wait_optional_shutdown(shutdown_rx) => false,
        res = tx.send(item) => res.is_ok(),
    }
}

enum LineAction {
    Continue,
    Emit(Vec<Vec<u8>>, bool),
    Fail(&'static str, String),
}

#[allow(clippy::too_many_arguments)]
fn process_sse_line(
    line: &[u8],
    frame_data: &mut Vec<Vec<u8>>,
    frame_bytes: &mut usize,
    raw_json_err_buf: &mut Option<Vec<u8>>,
    current_event: &mut String,
    seen_done: &mut bool,
    max_frame_bytes: usize,
    max_error_bytes: usize,
    translator: &mut StreamTranslator,
) -> LineAction {
    if let Some(buf) = raw_json_err_buf.as_mut() {
        let remaining = max_error_bytes.saturating_sub(buf.len());
        if remaining > 0 {
            if !buf.is_empty() && remaining > 1 {
                buf.push(b'\n');
            }
            let take = max_error_bytes.saturating_sub(buf.len()).min(line.len());
            buf.extend_from_slice(&line[..take]);
        }
        if serde_json::from_slice::<Value>(buf).is_ok() || buf.len() >= max_error_bytes {
            let completed = raw_json_err_buf.take().unwrap_or_default();
            let msg = extract_upstream_error_message(502, &completed);
            return LineAction::Fail("upstream", msg);
        }
        return LineAction::Continue;
    }

    if line.is_empty() {
        return flush_sse_frame(
            frame_data,
            frame_bytes,
            current_event,
            seen_done,
            translator,
        );
    }
    if line.starts_with(b":") {
        return LineAction::Continue;
    }
    if let Some(rest) = line.strip_prefix(b"event:") {
        *current_event = String::from_utf8_lossy(rest).trim().to_owned();
        return LineAction::Continue;
    }
    if let Some(rest) = line.strip_prefix(b"data:") {
        let trimmed = trim_ascii_bytes(rest);
        let add_len = trimmed
            .len()
            .saturating_add(usize::from(!frame_data.is_empty()));
        if add_len > max_frame_bytes.saturating_sub(*frame_bytes) {
            frame_data.clear();
            *frame_bytes = 0;
            current_event.clear();
            return LineAction::Fail("stream", "Upstream SSE frame exceeded limit".to_owned());
        }
        *frame_bytes += add_len;
        frame_data.push(trimmed.to_vec());
        return LineAction::Continue;
    }
    if line.starts_with(b"id:") || line.starts_with(b"retry:") {
        return LineAction::Continue;
    }
    let trimmed = trim_ascii_bytes(line);
    if !trimmed.is_empty() && (trimmed[0] == b'{' || trimmed[0] == b'[') {
        if serde_json::from_slice::<Value>(trimmed).is_ok() || trimmed.len() >= max_error_bytes {
            let msg = extract_upstream_error_message(502, trimmed);
            return LineAction::Fail("upstream", msg);
        }
        let mut buf = Vec::with_capacity(trimmed.len().min(max_error_bytes));
        buf.extend_from_slice(&trimmed[..trimmed.len().min(max_error_bytes)]);
        *raw_json_err_buf = Some(buf);
        return LineAction::Continue;
    }
    LineAction::Continue
}

fn flush_sse_frame(
    frame_data: &mut Vec<Vec<u8>>,
    frame_bytes: &mut usize,
    current_event: &mut String,
    seen_done: &mut bool,
    translator: &mut StreamTranslator,
) -> LineAction {
    if frame_data.is_empty() {
        *frame_bytes = 0;
        current_event.clear();
        return LineAction::Continue;
    }
    let payload = frame_data.join(&b'\n');
    let event_name = std::mem::take(current_event);
    frame_data.clear();
    *frame_bytes = 0;

    if trim_ascii_bytes(&payload).is_empty() {
        return LineAction::Continue;
    }

    if payload == b"[DONE]" {
        *seen_done = true;
        return match translator.finish() {
            Ok(chunks) => LineAction::Emit(chunks, true),
            Err(err) => LineAction::Fail("stream", err),
        };
    }

    let val: Value = match serde_json::from_slice(&payload) {
        Ok(v) => v,
        Err(_) => {
            return LineAction::Fail(
                "stream",
                "Upstream stream ended with incomplete SSE JSON frame".to_owned(),
            );
        }
    };

    if event_name.eq_ignore_ascii_case("error") || is_stream_error_json(&val) {
        let msg = extract_upstream_error_message(502, &payload);
        return LineAction::Fail("upstream", msg);
    }

    let ev_opt = if event_name.is_empty() {
        None
    } else {
        Some(event_name.as_str())
    };
    match translator.push_frame(ev_opt, &val) {
        Ok(chunks) => LineAction::Emit(chunks, false),
        Err(err) => LineAction::Fail("stream", err),
    }
}

fn trim_ascii_bytes(mut slice: &[u8]) -> &[u8] {
    while let Some(&first) = slice.first() {
        if first.is_ascii_whitespace() {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = slice.last() {
        if last.is_ascii_whitespace() {
            slice = &slice[..slice.len() - 1];
        } else {
            break;
        }
    }
    slice
}

struct MpscStream(mpsc::Receiver<Result<Frame<Bytes>, io::Error>>);

impl futures_util::Stream for MpscStream {
    type Item = Result<Frame<Bytes>, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn full_body(bytes: Bytes) -> BridgeBody {
    Full::new(bytes).map_err(|never| match never {}).boxed()
}

fn json_response(status: StatusCode, body: Bytes) -> Response<BridgeBody> {
    let mut resp = Response::new(full_body(body));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

async fn read_limited_incoming(mut body: Incoming, limit: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| e.to_string())?;
        if let Ok(data) = frame.into_data() {
            if data.len() > limit.saturating_sub(buf.len()) {
                return Err(format!("request body exceeds {limit} bytes"));
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(buf)
}

async fn read_reqwest_limited(resp: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| e.to_string())?;
        if chunk.len() > limit.saturating_sub(buf.len()) {
            return Err(format!("response body exceeds {limit} bytes"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn read_reqwest_limited_lossy(resp: reqwest::Response, limit: usize) -> Vec<u8> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while let Some(Ok(chunk)) = stream.next().await {
        let remaining = limit.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = remaining.min(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= limit {
            break;
        }
    }
    buf
}

pub fn extract_session_token<B>(req: &Request<B>) -> String {
    extract_session_token_parts(req.headers(), req.uri().query())
}

pub fn extract_session_token_parts(headers: &HeaderMap, raw_query: Option<&str>) -> String {
    if let Some(auth) = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = auth.trim();
        if trimmed
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Bearer "))
        {
            let rest = trimmed[7..].trim();
            if !rest.is_empty() {
                return rest.to_owned();
            }
        }
    }
    if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(key) = headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(query) = raw_query {
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            if k == "key" {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
    }
    String::new()
}

/// Matches `/models` with an optional API version segment (`/v1`, `/v1beta`, etc.).
pub fn is_models_list_path(p: &str) -> bool {
    if p == "/models" {
        return true;
    }
    let Some(rest) = p.strip_suffix("/models") else {
        return false;
    };
    rest.matches('/').count() == 1 && rest.strip_prefix('/').is_some_and(is_gemini_api_version)
}

/// Splits a Gemini path such as `/v1beta/models/<model>:streamGenerateContent`.
/// The model may contain slashes; the method follows the last colon.
pub fn parse_gemini_model_action(p: &str) -> Option<(&str, &str)> {
    let idx = p.find("/models/")?;
    let prefix = &p[..idx];
    if !prefix.is_empty()
        && (prefix.matches('/').count() != 1
            || !prefix.strip_prefix('/').is_some_and(is_gemini_api_version))
    {
        return None;
    }
    let rest = &p[idx + "/models/".len()..];
    let colon = rest.rfind(':')?;
    if colon == 0 || colon == rest.len() - 1 {
        return None;
    }
    Some((&rest[..colon], &rest[colon + 1..]))
}

pub fn format_for_path(p: &str) -> &'static str {
    if parse_gemini_model_action(p).is_some() {
        return "gemini";
    }
    if p.contains("/messages") {
        return "claude";
    }
    if p.contains("/responses") {
        return "openai-response";
    }
    "openai"
}

pub fn extract_model_and_stream(raw_json: &[u8]) -> (String, bool) {
    let Ok(val) = serde_json::from_slice::<Value>(raw_json) else {
        return (String::new(), false);
    };
    let model = val
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let stream = val.get("stream").and_then(Value::as_bool).unwrap_or(false);
    (model, stream)
}

pub fn format_token_count_response(agent_protocol: &str, mut count: i64) -> Vec<u8> {
    if count < DEFAULT_COUNT_ESTIMATE {
        count = DEFAULT_COUNT_ESTIMATE;
    }
    let val = match agent_protocol {
        "openai-response" => json!({
            "object": "response.input_tokens",
            "input_tokens": count,
        }),
        "gemini" => json!({
            "totalTokens": count,
        }),
        _ => json!({
            "input_tokens": count,
        }),
    };
    serde_json::to_vec(&val).unwrap_or_else(|_| b"{}".to_vec())
}

pub fn extract_token_count(body: &[u8]) -> Option<i64> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let obj = parsed.as_object()?;
    for key in ["input_tokens", "total_tokens", "totalTokens", "tokens"] {
        if let Some(v) = obj.get(key) {
            if let Some(n) = v.as_i64()
                && n >= 0
            {
                return Some(n);
            }
            if let Some(f) = v.as_f64()
                && f >= 0.0
                && f.is_finite()
            {
                return Some(f as i64);
            }
        }
    }
    None
}

pub fn estimate_input_tokens(raw_json: &[u8]) -> i64 {
    let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(raw_json) else {
        let est = (raw_json.len() as f64 / 4.0).ceil() as i64;
        return est.max(DEFAULT_COUNT_ESTIMATE);
    };

    fn walk(v: &Value, chars: &mut i64) {
        match v {
            Value::String(s) => *chars += s.len() as i64,
            Value::Array(arr) => {
                for item in arr {
                    walk(item, chars);
                }
            }
            Value::Object(map) => {
                for (k, item) in map {
                    if (k == "data" || k == "file_data")
                        && let Value::String(s) = item
                        && s.len() > 256
                    {
                        *chars += 1024;
                        continue;
                    }
                    walk(item, chars);
                }
            }
            _ => {}
        }
    }

    let mut chars = 0i64;
    for field in [
        "system",
        "instructions",
        "messages",
        "input",
        "tools",
        "systemInstruction",
        "contents",
    ] {
        if let Some(val) = payload.get(field) {
            walk(val, &mut chars);
        }
    }
    if chars == 0 {
        chars = raw_json.len() as i64;
    }
    let est = (chars as f64 / 3.5).ceil() as i64;
    est.max(DEFAULT_COUNT_ESTIMATE)
}

fn strip_json_fields(raw_json: &[u8], keys: &[&str]) -> Vec<u8> {
    let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(raw_json) else {
        return raw_json.to_vec();
    };
    for key in keys {
        obj.remove(*key);
    }
    serde_json::to_vec(&Value::Object(obj)).unwrap_or_else(|_| raw_json.to_vec())
}

pub fn is_conversion_related_http_status(status: u16) -> bool {
    status == 400 || status == 422
}

pub fn error_type_for_status(status: u16) -> &'static str {
    match status {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        400 | 422 => "invalid_request_error",
        _ => "api_error",
    }
}

pub fn is_stream_error_json(val: &Value) -> bool {
    if let Some(arr) = val.as_array() {
        return arr.len() == 1 && is_stream_error_json(&arr[0]);
    }
    let Some(obj) = val.as_object() else {
        return false;
    };
    if let Some(t) = obj.get("type").and_then(Value::as_str)
        && (t == "error" || t == "response.failed")
    {
        return true;
    }
    if matches!(obj.get("error"), Some(err) if !err.is_null()) {
        return true;
    }
    if let Some(resp) = obj.get("response").and_then(Value::as_object)
        && (resp.get("status").and_then(Value::as_str) == Some("failed")
            || matches!(resp.get("error"), Some(err) if !err.is_null()))
    {
        return true;
    }
    false
}

fn extract_error_from_value(val: &Value) -> Option<String> {
    if let Some(arr) = val.as_array() {
        if let Some(first) = arr.first() {
            return extract_error_from_value(first);
        }
        return None;
    }
    let parsed = val.as_object()?;
    if let Some(err_obj) = parsed.get("error").and_then(Value::as_object)
        && let Some(msg) = err_obj.get("message").and_then(Value::as_str)
        && !msg.trim().is_empty()
    {
        return Some(msg.trim().to_owned());
    }
    if let Some(err_str) = parsed.get("error").and_then(Value::as_str)
        && !err_str.trim().is_empty()
    {
        return Some(err_str.trim().to_owned());
    }
    if let Some(resp) = parsed.get("response")
        && let Some(msg) = extract_error_from_value(resp)
    {
        return Some(msg);
    }
    if let Some(msg) = parsed.get("message").and_then(Value::as_str)
        && !msg.trim().is_empty()
    {
        return Some(msg.trim().to_owned());
    }
    None
}

pub fn extract_upstream_error_message(status: u16, body: &[u8]) -> String {
    let raw = String::from_utf8_lossy(body);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return format!("Upstream returned HTTP {status}");
    }
    if let Ok(parsed) = serde_json::from_slice::<Value>(body)
        && let Some(msg) = extract_error_from_value(&parsed)
    {
        return msg;
    }
    if trimmed.len() > 500 {
        let mut end = 500;
        while !trimmed.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        return trimmed[..end].to_owned();
    }
    trimmed.to_owned()
}

fn redact_url_secrets(mut text: String, raw_url: &str) -> String {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return text;
    };
    if let Some(password) = parsed.password()
        && !password.is_empty()
    {
        text = text.replace(password, "[REDACTED]");
    }
    if !parsed.username().is_empty() && parsed.password().is_some() {
        let creds = format!("{}:{}", parsed.username(), parsed.password().unwrap_or(""));
        text = text.replace(&creds, "[REDACTED]");
    }
    for (k, v) in parsed.query_pairs() {
        if matches!(
            k.to_ascii_lowercase().as_str(),
            "key" | "api_key" | "apikey" | "token" | "access_token"
        ) && !v.is_empty()
        {
            text = text.replace(v.as_ref(), "[REDACTED]");
        }
    }
    text
}

fn redact_secrets_with_proxy(text: &str, lease: &Lease, effective_proxy: &str) -> String {
    let mut out = redact_secrets(text, lease);
    if !effective_proxy.is_empty() {
        out = redact_url_secrets(out, effective_proxy);
    }
    out
}

pub fn redact_secrets(text: &str, lease: &Lease) -> String {
    let mut out = text.to_owned();
    if !lease.api_key.is_empty() {
        out = out.replace(&lease.api_key, "[REDACTED]");
    }
    if !lease.token.is_empty() {
        out = out.replace(&lease.token, "[REDACTED]");
    }
    for (k, v) in &lease.headers {
        let lower = k.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "authorization" | "x-api-key" | "x-goog-api-key" | "proxy-authorization"
        ) {
            let trimmed = v.trim();
            let secret = trimmed
                .get(..7)
                .filter(|p| p.eq_ignore_ascii_case("Bearer "))
                .map(|_| trimmed[7..].trim())
                .unwrap_or(trimmed);
            if !secret.is_empty() {
                out = out.replace(secret, "[REDACTED]");
            }
        }
    }
    if !lease.upstream_url.is_empty() {
        out = redact_url_secrets(out, &lease.upstream_url);
    }
    if !lease.proxy_url.is_empty() {
        out = redact_url_secrets(out, &lease.proxy_url);
    }
    out
}

pub fn protocol_error_response(
    protocol: &str,
    status: StatusCode,
    err_type: &str,
    message: &str,
) -> Response<BridgeBody> {
    let body = if protocol == "gemini" {
        gemini_error_body(status.as_u16(), message)
    } else if protocol == "claude" {
        serde_json::to_vec(&json!({
            "type": "error",
            "error": {
                "type": err_type,
                "message": message,
            }
        }))
        .unwrap_or_else(|_| b"{}".to_vec())
    } else {
        serde_json::to_vec(&json!({
            "error": {
                "type": err_type,
                "message": message,
                "code": err_type,
            }
        }))
        .unwrap_or_else(|_| b"{}".to_vec())
    };
    json_response(status, Bytes::from(body))
}

pub fn gemini_error_body(status: u16, message: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "error": {
            "code": status,
            "message": message,
            "status": gemini_rpc_status(status),
        }
    }))
    .unwrap_or_else(|_| b"{}".to_vec())
}

pub fn gemini_rpc_status(status: u16) -> &'static str {
    match status {
        400 | 422 => "INVALID_ARGUMENT",
        401 => "UNAUTHENTICATED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        405 => "UNIMPLEMENTED",
        429 => "RESOURCE_EXHAUSTED",
        503 => "UNAVAILABLE",
        504 => "DEADLINE_EXCEEDED",
        _ => "INTERNAL",
    }
}

pub fn format_sse_error_event(protocol: &str, message: &str) -> Vec<u8> {
    if protocol == "gemini" {
        let mut out = gemini_error_body(502, message);
        out.extend_from_slice(b"\n\n");
        return out;
    }
    let payload = serde_json::to_string(&json!({
        "type": "error",
        "error": {
            "type": "api_error",
            "message": message,
        }
    }))
    .unwrap_or_else(|_| "{}".to_owned());
    format!("event: error\ndata: {payload}\n\n").into_bytes()
}
