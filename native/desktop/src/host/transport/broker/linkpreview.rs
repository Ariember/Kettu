//! Native broker handler for explicit, user-initiated plain-text web link
//! previews (`service: "linkpreview"`).
//!
//! Mirrors `native/desktop/preview/live-linkpreview.ts` and the GPUI wire
//! contract consumed by `native/desktop/src/linkpreview_live.rs`:
//! - Accepts only `{ "action": "preview", "url": "<public http(s) url>" }`.
//! - Enforces `thread.webLinkPreviews === true`, synced open session binding,
//!   and complete-URL presence inside currently painted `user`/`assistant`
//!   messages before performing any outbound request.
//! - Uses `psl` to require a known public suffix with a registrable domain
//!   and delegates SSRF-hardened, deadline-bounded, cached HTML metadata
//!   fetching to `kettu_host_core::desktop::linkpreview`.

use super::*;
use kettu_host_core::desktop::linkpreview as core;

#[derive(Default)]
pub(super) struct State {
    service: Arc<core::Service>,
    pub(super) pending: usize,
}

pub(super) struct Completion {
    id: usize,
    token: u32,
    binding: Value,
    result: ResultOf<Value>,
}

fn fetch(service: &core::Service, url: &str, raw: &Value) -> ResultOf<Value> {
    let reply = match service.preview(url, raw, now_ms(), is_public_psl_domain) {
        Ok(reply) => reply,
        Err(_) => core::PreviewReply::Unavailable,
    };
    Ok(reply.to_wire_json())
}

fn is_public_psl_domain(host: &str) -> bool {
    psl::domain(host.as_bytes()).is_some_and(|domain| domain.suffix().typ().is_some())
}

fn ensure_enabled(settings: &Value) -> ResultOf<()> {
    if settings
        .pointer("/thread/webLinkPreviews")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Err("operation_restricted");
    }
    Ok(())
}

fn ensure_synced_session(resume: &Resume, id: usize) -> ResultOf<String> {
    let session_id = resume.bound(id).ok_or("session_not_started")?;
    let row_key = id.to_string();
    let row = resume.rows.get(&row_key).ok_or("session_not_started")?;
    if row["epoch"].as_u64().is_none_or(|epoch| epoch == 0) {
        return Err("session_not_started");
    }
    // Reject ambiguous bindings where another open row claims the same session.
    let duplicate = resume.rows.iter().any(|(other_key, other)| {
        other_key != &row_key && other["op"] == "open" && other["session"] == session_id
    });
    if duplicate {
        return Err("session_not_started");
    }
    Ok(session_id.to_owned())
}

impl Local {
    fn authorize_preview(
        &self,
        path: &Path,
        resume: &Resume,
        id: usize,
        data: &Value,
    ) -> ResultOf<String> {
        let obj = data.as_object().ok_or("invalid_request")?;
        if obj.get("action").and_then(Value::as_str) != Some("preview") {
            return Err("invalid_request");
        }
        let raw_url = obj
            .get("url")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if obj.len() != 2 {
            return Err("invalid_request");
        }
        let canonical_url =
            core::parse_safe_preview_url(raw_url, is_public_psl_domain).ok_or("invalid_request")?;

        ensure_enabled(&self.settings)?;
        let session_id = ensure_synced_session(resume, id)?;

        let min_pos = self.older.get(&id).copied().unwrap_or(0);
        let seen = core::check_session_painted_url(
            path,
            &session_id,
            min_pos,
            &canonical_url,
            is_public_psl_domain,
        )?;
        if !seen {
            return Err("invalid_request");
        }

        Ok(canonical_url)
    }

    pub(super) fn linkpreview_service(
        &self,
        path: &Path,
        resume: &Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        _responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let url = self.authorize_preview(path, resume, id, data)?;
        fetch(&self.linkpreview.service, &url, &self.raw)
    }

    pub(super) fn start_preview(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: u32,
        data: &Value,
    ) -> ResultOf<()> {
        let url = self.authorize_preview(path, resume, id, data)?;
        if self.linkpreview.pending >= core::WEB_PREVIEW_MAX_CONCURRENT {
            return Err("session_busy");
        }
        let raw = json!({"networkProxy":self.raw["networkProxy"],"proxy":self.raw["proxy"]});
        let service = self.linkpreview.service.clone();
        let binding = resume
            .rows
            .get(&id.to_string())
            .ok_or("session_not_started")?
            .clone();
        let wake = self.turns.wake.clone();
        thread::Builder::new()
            .name("desktop-link-preview".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    fetch(&service, &url, &raw)
                }))
                .unwrap_or(Err("request_failed"));
                let _ = wake.try_send(Next::Preview(Completion {
                    id,
                    token,
                    binding,
                    result,
                }));
            })
            .map_err(|_| "request_failed")?;
        self.linkpreview.pending += 1;
        Ok(())
    }

    pub(super) fn finish_preview(
        &mut self,
        done: Completion,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        self.linkpreview.pending = self.linkpreview.pending.saturating_sub(1);
        let Completion {
            id,
            token,
            binding,
            result,
        } = done;
        let frame = crate::host::services::Frame::local(id, "linkpreview", token, || {
            ensure_enabled(&self.settings)?;
            ensure_synced_session(resume, id)?;
            if resume.rows.get(&id.to_string()) != Some(&binding) {
                return Err("session_not_started");
            }
            result
        })
        .ok_or("request_failed")?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Service(frame),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettu_host_core::desktop::{
        linkpreview::{FetchError, HttpTransport, ProxyRoute, RawHttpResponse},
        management::turn::Writer,
        runtime::{Event as RuntimeEvent, Outcome},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingMockTransport {
        calls: AtomicUsize,
        body: Vec<u8>,
    }

    impl CountingMockTransport {
        fn new(html: &str) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                body: html.as_bytes().to_vec(),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl HttpTransport for CountingMockTransport {
        fn get_html(
            &self,
            _url: &core::Url,
            _proxy: &ProxyRoute,
            _deadline: Instant,
            _public_suffix_ok: &dyn Fn(&str) -> bool,
        ) -> Result<RawHttpResponse, FetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut headers = HashMap::new();
            headers.insert(
                "content-type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            );
            Ok(RawHttpResponse {
                status: 200,
                headers,
                body: self.body.clone(),
                truncated: false,
            })
        }
    }

    struct Harness {
        local: Local,
        resume: Resume,
        workspace: Workspace,
        responses: Sender<Event>,
        events: Receiver<Event>,
        path: PathBuf,
        session_id: String,
        transport: Arc<CountingMockTransport>,
        _lock: ProfileLock,
        _parent: tempfile::TempDir,
    }

    impl Harness {
        fn new(html: &str) -> Self {
            let parent = tempfile::tempdir().unwrap();
            let repo = parent.path().join("repo");
            integration::fixture(parent.path(), &repo);
            let path = resolve_profile(Some(parent.path()), false).unwrap();
            let lock = ProfileLock::acquire(&path).unwrap();
            let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
            let transport = CountingMockTransport::new(html);
            local.linkpreview = State {
                service: Arc::new(core::Service::with_transport(
                    transport.clone(),
                    Duration::from_secs(5),
                )),
                pending: 0,
            };

            let catalog = catalog::catalog(&path).unwrap();
            let mut resume = Resume::new(Some(&catalog));
            let (responses, events) = async_channel::unbounded();
            let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
            workspace.directory = Directory::from_catalog(&catalog, &resume);

            let created = resume
                .archives
                .sessions_with_state(
                    &path,
                    &json!({
                        "action": "createLocal",
                        "agentId": "codex",
                        "options": {},
                        "projectPath": repo,
                    }),
                    &resume.projects,
                    &resume.sessions,
                    Some(&mut local.prepared),
                    now_ms() as u64,
                )
                .unwrap();
            resume.update_directory("sessions", &created).unwrap();
            let session_id = created["session"]["id"].as_str().unwrap().to_owned();

            let mut writer = Writer::open(&path, &session_id).unwrap();
            writer
                .start(
                    "Very old paged link: https://example.org/very-old-paged",
                    1_000,
                )
                .unwrap();
            writer
                .apply(
                    &RuntimeEvent::Reasoning(
                        "Hidden thought https://example.org/thought-only".into(),
                    ),
                    1_100,
                )
                .unwrap();
            writer
                .apply(
                    &RuntimeEvent::Text(
                        "Read [Rust Book](https://docs.rust-lang.org/book/ch01.html) and https://example.org/docs/subpage".into(),
                    ),
                    1_200,
                )
                .unwrap();
            writer.finish(Ok(Outcome::Completed), 1_300).unwrap();

            resume.rows.insert(
                "1".to_owned(),
                json!({ "op": "open", "id": 1, "epoch": 1, "session": session_id }),
            );

            Self {
                local,
                resume,
                workspace,
                responses,
                events,
                path,
                session_id,
                transport,
                _lock: lock,
                _parent: parent,
            }
        }

        fn call(&mut self, id: usize, data: Value) -> ResultOf<Value> {
            self.local.linkpreview_service(
                &self.path,
                &mut self.resume,
                id,
                &data,
                &mut self.workspace,
                &self.responses,
            )
        }
    }

    #[test]
    fn psl_domain_guard_accepts_known_public_suffixes_and_rejects_unknown_or_bare_suffixes() {
        assert!(is_public_psl_domain("docs.rust-lang.org"));
        assert!(is_public_psl_domain("example.org"));
        assert!(is_public_psl_domain("app.github.io"));
        assert!(!is_public_psl_domain("co.uk"));
        assert!(!is_public_psl_domain("org"));
        assert!(!is_public_psl_domain("service.notarealtldxyz"));
        assert!(!is_public_psl_domain("printer.local"));
    }

    #[test]
    fn broker_linkpreview_enforces_privacy_paging_preference_session_and_cache() {
        let mut h = Harness::new(
            r#"<html><head>
                <meta property="og:title" content="The Rust Book">
                <meta property="og:description" content="Official guide to Rust.">
                <meta property="og:site_name" content="Rust">
                <meta property="og:type" content="article">
                <meta property="og:image" content="https://docs.rust-lang.org/banner.png">
            </head></html>"#,
        );

        // 1. Happy path: painted assistant URL returns strictly whitelisted plain-text preview.
        let reply = h
            .call(
                1,
                json!({ "action": "preview", "url": "https://docs.rust-lang.org/book/ch01.html" }),
            )
            .unwrap();
        assert_eq!(
            reply,
            json!({
                "status": "ok",
                "preview": {
                    "title": "The Rust Book",
                    "description": "Official guide to Rust.",
                    "siteName": "Rust",
                    "host": "docs.rust-lang.org",
                    "kind": "Article",
                }
            })
        );
        assert_eq!(h.transport.calls(), 1);

        // Second request hits cache without calling transport again.
        let cached = h
            .call(
                1,
                json!({ "action": "preview", "url": "https://docs.rust-lang.org/book/ch01.html" }),
            )
            .unwrap();
        assert_eq!(cached, reply);
        assert_eq!(h.transport.calls(), 1);

        // 2. Substring, thought-only, unseen, unknown TLD, query, and local URLs fail with ZERO fetches.
        for blocked in [
            "https://example.org/docs",
            "https://example.org/thought-only",
            "https://example.org/never-seen",
            "https://service.notarealtldxyz/page",
            "https://docs.rust-lang.org/book/ch01.html?ref=1",
            "https://docs.rust-lang.org/book/ch01.html#top",
            "http://127.0.0.1/admin",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                h.call(1, json!({ "action": "preview", "url": blocked })),
                Err("invalid_request"),
                "must reject {blocked}"
            );
        }
        assert_eq!(
            h.call(
                1,
                json!({ "action": "bogus", "url": "https://example.org/" })
            ),
            Err("invalid_request")
        );
        assert_eq!(
            h.call(
                1,
                json!({
                    "action": "preview",
                    "url": "https://docs.rust-lang.org/book/ch01.html",
                    "extra": true
                })
            ),
            Err("invalid_request")
        );
        assert_eq!(h.transport.calls(), 1);

        // 3. Unpaged older history is excluded when `older` cursor is above pos 0.
        h.local.older.insert(1, 1);
        assert_eq!(
            h.call(
                1,
                json!({ "action": "preview", "url": "https://example.org/very-old-paged" })
            ),
            Err("invalid_request")
        );
        assert_eq!(h.transport.calls(), 1);

        // Once paged in (older cursor cleared), the older user link succeeds.
        h.local.older.remove(&1);
        let old_reply = h
            .call(
                1,
                json!({ "action": "preview", "url": "https://example.org/very-old-paged" }),
            )
            .unwrap();
        assert_eq!(old_reply["status"], "ok");
        assert_eq!(h.transport.calls(), 2);

        // 4. Unbound / detached row rejects with session_not_started and ZERO fetches.
        assert_eq!(
            h.call(
                2,
                json!({ "action": "preview", "url": "https://docs.rust-lang.org/book/ch01.html" })
            ),
            Err("session_not_started")
        );
        assert_eq!(h.transport.calls(), 2);

        // 5. Disabled preference rejects with operation_restricted and ZERO fetches.
        h.local.settings["thread"]["webLinkPreviews"] = json!(false);
        assert_eq!(
            h.call(
                1,
                json!({ "action": "preview", "url": "https://docs.rust-lang.org/book/ch01.html" })
            ),
            Err("operation_restricted")
        );
        assert_eq!(h.transport.calls(), 2);
        h.local.settings["thread"]["webLinkPreviews"] = json!(true);

        // 6. Sealed and SOCKS proxies never bypass the configured proxy.
        h.local.raw["networkProxy"] = json!({ "sealedUrl": "vault-cipher" });
        let sealed = h.call(
            1,
            json!({ "action": "preview", "url": "https://example.org/docs/subpage" }),
        );
        assert_eq!(sealed, Ok(json!({ "status": "unavailable" })));
        h.local.raw["networkProxy"] = json!({ "url": "socks5://127.0.0.1:1080", "noProxy": "" });
        let socks = h.call(
            1,
            json!({ "action": "preview", "url": "https://example.org/docs/subpage" }),
        );
        assert_eq!(socks, Ok(json!({ "status": "unavailable" })));
        assert_eq!(h.transport.calls(), 2);

        // 7. Duplicate row binding to the same session fails closed with session_not_started.
        h.resume.rows.insert(
            "9".to_owned(),
            json!({ "op": "open", "id": 9, "epoch": 1, "session": h.session_id }),
        );
        assert_eq!(
            h.call(
                1,
                json!({ "action": "preview", "url": "https://docs.rust-lang.org/book/ch01.html" })
            ),
            Err("session_not_started")
        );
    }

    #[test]
    fn async_preview_enforces_concurrency_and_rechecks_grants_on_completion() {
        let mut h = Harness::new(r#"<html><head><title>Async Rust Guide</title></head></html>"#);
        let req = json!({
            "action": "preview",
            "url": "https://docs.rust-lang.org/book/ch01.html"
        });

        // Happy async round trip emits a plain-text preview frame.
        h.local
            .start_preview(&h.path, &h.resume, 1, 51, &req)
            .unwrap();
        assert_eq!(h.local.linkpreview.pending, 1);
        let Next::Preview(done) = h.local.turns.pending.recv_blocking().unwrap() else {
            panic!("expected preview completion");
        };
        h.local
            .finish_preview(done, &h.resume, &h.responses)
            .unwrap();
        assert_eq!(h.local.linkpreview.pending, 0);
        let Update::Service(frame) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected service frame");
        };
        let (token, reply) = frame.service_reply();
        assert_eq!(token, 51);
        assert_eq!(reply.unwrap()["status"], "ok");

        // Disabling webLinkPreviews mid-flight fails closed on completion.
        h.local
            .start_preview(&h.path, &h.resume, 1, 52, &req)
            .unwrap();
        let Next::Preview(done) = h.local.turns.pending.recv_blocking().unwrap() else {
            panic!("expected preview completion");
        };
        h.local.settings["thread"]["webLinkPreviews"] = json!(false);
        h.local
            .finish_preview(done, &h.resume, &h.responses)
            .unwrap();
        let Update::Service(frame) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected service frame");
        };
        assert_eq!(
            frame.service_reply(),
            (52, Err("operation_restricted".to_owned()))
        );
        h.local.settings["thread"]["webLinkPreviews"] = json!(true);

        // Changing row epoch mid-flight rejects completion with session_not_started.
        h.local
            .start_preview(&h.path, &h.resume, 1, 53, &req)
            .unwrap();
        let Next::Preview(done) = h.local.turns.pending.recv_blocking().unwrap() else {
            panic!("expected preview completion");
        };
        h.resume.rows.insert(
            "1".to_owned(),
            json!({ "op": "open", "id": 1, "epoch": 2, "session": h.session_id }),
        );
        h.local
            .finish_preview(done, &h.resume, &h.responses)
            .unwrap();
        let Update::Service(frame) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected service frame");
        };
        assert_eq!(
            frame.service_reply(),
            (53, Err("session_not_started".to_owned()))
        );

        // Concurrency cap refuses additional requests with session_busy.
        h.local.linkpreview.pending = core::WEB_PREVIEW_MAX_CONCURRENT;
        assert_eq!(
            h.local.start_preview(&h.path, &h.resume, 1, 54, &req),
            Err("session_busy")
        );
    }
}
