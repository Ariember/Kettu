//! Native GPUI broker artifact publishing service (`settings` channel actions).
//!
//! Mirrors `native/desktop/preview/live-artifact-sharing.ts` (`artifactSharing`,
//! `setArtifactAuto`, `connectCloudflare`, `removeCloudflare`, `copyPublished`,
//! `unpublishArtifact`). Keeps bounded HTTPS, DPAPI credential encryption,
//! SQLite inspection, and clipboard operations off the broker event loop via a
//! single-flight background worker and FIFO request queue.
use super::*;
use kettu_host_core::desktop::publishing::{self, ActionOutcome, Engine, ResumeOutcome};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

const MAX_PENDING_REQUESTS: usize = 16;

struct DiagramRenderer;

impl publishing::diagrams::DiagramRasterizer for DiagramRenderer {
    fn rasterize(&self, svg: &str, width: u32, height: u32) -> Option<Vec<u8>> {
        use resvg::{
            tiny_skia::{Pixmap, Transform},
            usvg,
        };
        if width == 0
            || height == 0
            || width.checked_mul(height)? > 16_777_216
            || width.max(height) > 8192
        {
            return None;
        }
        let mut options = usvg::Options {
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            font_family: "Inter".into(),
            ..Default::default()
        };
        let fonts = options.fontdb_mut();
        fonts.load_font_data(include_bytes!(concat!(env!("OUT_DIR"), "/inter.ttf")).to_vec());
        fonts.set_sans_serif_family("Inter");
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            let fonts_dir = std::path::PathBuf::from(root).join("Fonts");
            for name in ["msyh.ttc", "seguisym.ttf"] {
                let file = fonts_dir.join(name);
                if file.is_file() {
                    let _ = fonts.load_font_file(file);
                }
            }
        }
        let tree = usvg::Tree::from_str(svg, &options).ok()?;
        let tree_w = tree.size().width();
        let tree_h = tree.size().height();
        if !tree_w.is_finite() || !tree_h.is_finite() || tree_w <= 0.0 || tree_h <= 0.0 {
            return None;
        }
        let mut pixmap = Pixmap::new(width, height)?;
        let transform = Transform::from_scale(width as f32 / tree_w, height as f32 / tree_h);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let image = image::RgbaImage::from_raw(width, height, pixmap.take_demultiplied())?;
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
        Some(bytes.into_inner())
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn publishing_hooks(locale: &str) -> publishing::PublishingHooks {
    use publishing::viewers::{DiskViewerAssets, PublishLocale, ViewerAssetsProvider};
    let root = if cfg!(feature = "bundled-host") {
        std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("runtime/viewers")))
    } else {
        Some(normalize_lexical(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../out/viewers"),
        ))
    };
    publishing::PublishingHooks {
        viewer_assets: root
            .map(|p| Arc::new(DiskViewerAssets::new(p)) as Arc<dyn ViewerAssetsProvider>),
        rasterize_diagram: Some(Arc::new(DiagramRenderer)),
        locale_override: Some(PublishLocale::parse(locale)),
        ..Default::default()
    }
}

enum WorkerJob {
    Request(Value),
    AutoRound,
}

enum WorkerOutput {
    Request(ResultOf<ActionOutcome>),
    AutoRound(ResultOf<Vec<Value>>),
}

struct Running {
    cancel: Arc<AtomicBool>,
    receive: mpsc::Receiver<(Engine, WorkerOutput)>,
    join: thread::JoinHandle<()>,
    request: Option<(usize, u32)>,
}

#[derive(Default)]
pub(super) struct State {
    engine: Engine,
    hooks_locale: Option<&'static str>,
    running: Option<Running>,
    queued: VecDeque<(usize, u32, Value)>,
    deferred_error: Option<&'static str>,
    closing: bool,
    artifacts_dirty: bool,
    account_dirty: bool,
}

#[allow(dead_code)]
pub(super) fn is_action(action: Option<&str>) -> bool {
    action.is_some_and(publishing::is_action)
}

#[allow(dead_code)]
impl State {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some() || !self.queued.is_empty()
    }

    pub(super) fn deadline(&self) -> Option<i64> {
        if self.closing || self.running.is_some() {
            return None;
        }
        self.engine
            .auto_deadline()
            .and_then(|ms| i64::try_from(ms).ok())
    }

    pub(super) fn ensure_hooks(&mut self, locale: &'static str) {
        if self.running.is_none() && self.hooks_locale != Some(locale) {
            self.engine.set_hooks(publishing_hooks(locale));
            self.hooks_locale = Some(locale);
        }
    }

    pub(super) fn settings_changed(&mut self, before: &Value, after: &Value) {
        if ["general", "language", "appearance"]
            .iter()
            .any(|key| before[*key] != after[*key])
        {
            self.hooks_locale = None;
        }
        if ["cloud", "onboarding", "proxy", "networkProxy"]
            .iter()
            .any(|key| before[*key] != after[*key])
        {
            if let Some(worker) = &self.running {
                worker.cancel.store(true, Ordering::Release);
            }
            self.engine.settings_changed(before, after);
        }
    }

    pub(super) fn artifacts_changed(&mut self) {
        if self.closing {
            return;
        }
        if self.running.is_some() {
            self.artifacts_dirty = true;
        } else {
            self.engine
                .schedule_auto_if_active(now_ms().max(0) as u64, publishing::auto::AUTO_SETTLE_MS);
        }
    }

    pub(super) fn close(&mut self) -> ResultOf<()> {
        self.closing = true;
        self.hooks_locale = None;
        self.queued.clear();
        self.deferred_error = None;
        self.artifacts_dirty = false;
        self.account_dirty = false;
        if let Some(worker) = self.running.take() {
            worker.cancel.store(true, Ordering::Release);
            worker.join.join().map_err(|_| "request_failed")?;
        }
        self.engine.close();
        Ok(())
    }

    fn spawn(
        &mut self,
        path: &Path,
        raw: &Value,
        job: WorkerJob,
        request: Option<(usize, u32)>,
        wake: Sender<Next>,
    ) -> ResultOf<()> {
        let (done, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let mut engine = std::mem::take(&mut self.engine);
        let profile = path.to_path_buf();
        let settings = raw.clone();
        let join = thread::Builder::new()
            .name("desktop-publishing".into())
            .spawn(move || {
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
                        WorkerJob::Request(data) => WorkerOutput::Request(
                            engine.handle_request(&profile, &settings, &data, &cancelled),
                        ),
                        WorkerJob::AutoRound => WorkerOutput::AutoRound(
                            engine.run_auto_round(&profile, &settings, &cancelled),
                        ),
                    }));
                if let Ok(output) = outcome {
                    let _ = done.send((engine, output));
                } else {
                    drop(done);
                }
                let _ = wake.try_send(Next::Tick);
            })
            .map_err(|_| "request_failed")?;
        self.running = Some(Running {
            cancel,
            receive,
            join,
            request,
        });
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn emit_service_reply(
    responses: &Sender<Event>,
    id: usize,
    token: u32,
    result: ResultOf<Value>,
) -> ResultOf<()> {
    let frame = crate::host::services::Frame::local(id, "settings", token, || result)
        .ok_or("request_failed")?;
    emit(
        responses,
        Response {
            v: VERSION,
            update: Update::Service(frame),
        },
    )
}

impl Local {
    /// Direct handler routed from `Local::service` for the six `"settings"`
    /// artifact sharing actions. Works both standalone and alongside the
    /// non-blocking `start_publishing_request` / `poll_publishing` broker hooks.
    pub(super) fn publishing_service(
        &mut self,
        path: &Path,
        _resume: &mut Resume,
        _id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if let Some(reason) = self.publishing.deferred_error.take() {
            return Err(reason);
        }
        if self.publishing.closing {
            return Err("operation_restricted");
        }
        if self.publishing.busy() {
            return Err("session_busy");
        }
        self.publishing.ensure_hooks(self.locale());
        let cancel = AtomicBool::new(false);
        let outcome = self
            .publishing
            .engine
            .handle_request(path, &self.raw, data, &cancel)?;
        if !outcome.events.is_empty() {
            services::notify(responses, "settings", outcome.events)?;
        }
        if self.publishing.engine.auto_deadline().is_some() {
            let _ = self.turns.wake.try_send(Next::Tick);
        }
        Ok(outcome.response)
    }

    /// Non-blocking entry hook for `Local::answer` when `*service == "settings"`.
    /// Returns `true` when the request has been dispatched or queued on the
    /// publishing worker thread so the broker loop does not block.
    #[allow(dead_code)]
    pub(super) fn start_publishing_request(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        if !is_action(data["action"].as_str()) {
            return false;
        }
        if self.publishing.closing {
            self.publishing.deferred_error = Some("operation_restricted");
            return false;
        }
        if self.publishing.running.is_some() {
            if self.publishing.queued.len() >= MAX_PENDING_REQUESTS {
                self.publishing.deferred_error = Some("session_busy");
                return false;
            }
            self.publishing.queued.push_back((id, token, data.clone()));
            return true;
        }
        self.publishing.ensure_hooks(self.locale());
        match self.publishing.spawn(
            path,
            &self.raw,
            WorkerJob::Request(data.clone()),
            Some((id, token)),
            self.turns.wake.clone(),
        ) {
            Ok(()) => true,
            Err(reason) => {
                self.publishing.deferred_error = Some(reason);
                false
            }
        }
    }

    /// Startup hook mirroring `LiveArtifactSharing.resume()`: avoids touching
    /// untouched profiles and emits `artifactSharingFailed` if a corrupt/restricted
    /// store cannot be opened.
    #[allow(dead_code)]
    pub(super) fn resume_publishing(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.publishing.closing || self.publishing.running.is_some() {
            return Ok(());
        }
        self.publishing.ensure_hooks(self.locale());
        match self.publishing.engine.resume(path, &self.raw) {
            ResumeOutcome::Untouched => Ok(()),
            ResumeOutcome::Loaded { auto_enabled } => {
                if auto_enabled {
                    let _ = self.turns.wake.try_send(Next::Tick);
                }
                Ok(())
            }
            ResumeOutcome::Failed => services::notify(
                responses,
                "settings",
                vec![json!({ "event": "artifactSharingFailed" })],
            ),
        }
    }

    /// Account lifecycle hook: clears stale consent and updates Kettu auto-publish state.
    #[allow(dead_code)]
    pub(super) fn publishing_account_changed(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.publishing.closing {
            return Ok(());
        }
        if self.publishing.running.is_some() {
            self.publishing.account_dirty = true;
            return Ok(());
        }
        if let Ok(events) = self.publishing.engine.account_changed(path, &self.raw)
            && !events.is_empty()
        {
            services::notify(responses, "settings", events)?;
            if self.publishing.engine.auto_deadline().is_some() {
                let _ = self.turns.wake.try_send(Next::Tick);
            }
        }
        Ok(())
    }

    /// Artifacts lifecycle hook: schedules automatic Kettu publishing when
    /// `artifacts.changed` or `artifacts.version` events commit.
    #[allow(dead_code)]
    pub(super) fn publishing_artifacts_changed(&mut self) {
        self.publishing.artifacts_changed();
        if self.publishing.deadline().is_some() {
            let _ = self.turns.wake.try_send(Next::Tick);
        }
    }

    /// Settings lifecycle hook: cancels in-flight cloud work and clears consent
    /// when cloud, onboarding, or proxy settings change.
    #[allow(dead_code)]
    pub(super) fn publishing_settings_changed(&mut self, before: &Value, after: &Value) {
        self.publishing.settings_changed(before, after);
    }

    /// Broker loop poll hook: drains finished worker replies, dispatches the next
    /// queued publishing request, or starts a due background auto-publish round.
    #[allow(dead_code)]
    pub(super) fn poll_publishing(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
        handoff: bool,
    ) -> ResultOf<()> {
        if let Some(worker) = &self.publishing.running {
            if handoff && worker.request.is_none() {
                worker.cancel.store(true, Ordering::Release);
            }
            let cancelled = worker.cancel.load(Ordering::Acquire);
            let received = match worker.receive.try_recv() {
                Ok(payload) => Ok(payload),
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => Err("request_failed"),
            };
            let worker = self.publishing.running.take().ok_or("request_failed")?;
            let joined = worker.join.join().is_ok();
            match (joined, received) {
                (true, Ok((engine, output))) => {
                    self.publishing.engine = engine;
                    match (worker.request, output) {
                        (Some((id, token)), WorkerOutput::Request(res)) => {
                            if cancelled {
                                emit_service_reply(
                                    responses,
                                    id,
                                    token,
                                    Err("operation_restricted"),
                                )?;
                            } else {
                                match res {
                                    Ok(outcome) => {
                                        if !outcome.events.is_empty() {
                                            services::notify(
                                                responses,
                                                "settings",
                                                outcome.events,
                                            )?;
                                        }
                                        emit_service_reply(
                                            responses,
                                            id,
                                            token,
                                            Ok(outcome.response),
                                        )?;
                                    }
                                    Err(reason) => {
                                        emit_service_reply(responses, id, token, Err(reason))?;
                                    }
                                }
                            }
                        }
                        (None, WorkerOutput::AutoRound(res)) => {
                            if !handoff
                                && !cancelled
                                && let Ok(events) = res
                                && !events.is_empty()
                            {
                                services::notify(responses, "settings", events)?;
                            }
                        }
                        (Some((id, token)), _) => {
                            emit_service_reply(responses, id, token, Err("request_failed"))?;
                        }
                        (None, _) => {}
                    }
                }
                _ => {
                    if let Some((id, token)) = worker.request {
                        emit_service_reply(responses, id, token, Err("request_failed"))?;
                    }
                }
            }
            if self.publishing.account_dirty {
                self.publishing.account_dirty = false;
                if !handoff && !self.publishing.closing {
                    let _ = self.publishing_account_changed(path, responses);
                }
            }
            if self.publishing.artifacts_dirty {
                self.publishing.artifacts_dirty = false;
                self.publishing.artifacts_changed();
            }
        }

        if self.publishing.running.is_some() || self.publishing.closing {
            return Ok(());
        }

        if let Some((id, token, data)) = self.publishing.queued.pop_front() {
            self.publishing.ensure_hooks(self.locale());
            if let Err(reason) = self.publishing.spawn(
                path,
                &self.raw,
                WorkerJob::Request(data),
                Some((id, token)),
                self.turns.wake.clone(),
            ) {
                emit_service_reply(responses, id, token, Err(reason))?;
            }
            return Ok(());
        }

        if !handoff
            && self
                .publishing
                .deadline()
                .is_some_and(|due| due <= now_ms())
        {
            self.publishing.ensure_hooks(self.locale());
            self.publishing.engine.clear_auto_deadline();
            let _ = self.publishing.spawn(
                path,
                &self.raw,
                WorkerJob::AutoRound,
                None,
                self.turns.wake.clone(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_diagrams_use_bounded_png_rasterization() {
        use publishing::diagrams::DiagramRasterizer;
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20"><rect width="10" height="20" fill="red"/></svg>"#;
        let bytes = DiagramRenderer.rasterize(svg, 20, 40).unwrap();
        let image = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), (20, 40));
        assert_eq!(image.get_pixel(10, 20).0, [255, 0, 0, 255]);
        assert!(DiagramRenderer.rasterize(svg, 8192, 8192).is_none());
        assert!(DiagramRenderer.rasterize(svg, 0, 40).is_none());
        assert!(DiagramRenderer.rasterize(svg, 20, 0).is_none());
        assert!(DiagramRenderer.rasterize("<not-svg>", 20, 40).is_none());
    }

    #[test]
    fn hooks_are_initialized_on_direct_service_and_refresh_on_language_change() {
        use publishing::viewers::PublishLocale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(
            path.join("settings.json"),
            r#"{"version":1,"general":{"language":"en"},"onboarding":{"done":true,"step":"agents"},"cloud":{"enabled":false}}"#,
        )
        .unwrap();
        let mut local = Local::load(Target::Live { zh: false }, path).unwrap();
        let mut resume = Resume::new(None);
        let (tx, _rx) = bounded(8);
        let terminals = Workspace::terminals(&tx);
        let mut workspace = Workspace::new(&tx, terminals);

        assert!(local.publishing.engine.hooks().viewer_assets.is_none());
        assert!(local.publishing.engine.hooks().rasterize_diagram.is_none());

        let _ = local
            .publishing_service(
                path,
                &mut resume,
                0,
                &json!({ "action": "artifactSharing" }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert!(local.publishing.engine.hooks().viewer_assets.is_some());
        assert!(local.publishing.engine.hooks().rasterize_diagram.is_some());
        assert_eq!(
            local.publishing.engine.hooks().locale_override,
            Some(PublishLocale::En)
        );

        let before = local.raw.clone();
        local.raw["general"]["language"] = json!("zh-CN");
        let after = local.raw.clone();
        local.publishing_settings_changed(&before, &after);
        let _ = local
            .publishing_service(
                path,
                &mut resume,
                0,
                &json!({ "action": "artifactSharing" }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(
            local.publishing.engine.hooks().locale_override,
            Some(PublishLocale::ZhCn)
        );
    }

    #[test]
    fn action_matcher_covers_only_the_six_artifact_sharing_actions() {
        for action in [
            "artifactSharing",
            "setArtifactAuto",
            "connectCloudflare",
            "removeCloudflare",
            "copyPublished",
            "unpublishArtifact",
        ] {
            assert!(is_action(Some(action)));
        }
        assert!(!is_action(Some("get")));
        assert!(!is_action(Some("patch")));
        assert!(!is_action(Some("install")));
        assert!(!is_action(None));
    }

    #[test]
    fn settings_change_cancels_in_flight_worker_on_cloud_toggle() {
        let mut state = State::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::channel();
        state.running = Some(Running {
            cancel: cancel.clone(),
            receive: rx,
            join: thread::spawn(|| {}),
            request: None,
        });
        let on = json!({ "cloud": { "enabled": true } });
        let off = json!({ "cloud": { "enabled": false } });

        // Unrelated setting does not cancel.
        state.settings_changed(
            &on,
            &json!({ "cloud": { "enabled": true }, "appearance": { "theme": "dark" } }),
        );
        assert!(!cancel.load(Ordering::Acquire));

        // Cloud toggle cancels in-flight worker.
        state.settings_changed(&on, &off);
        assert!(cancel.load(Ordering::Acquire));
        state.close().unwrap();
        assert!(!state.busy());
    }

    #[test]
    fn direct_publishing_service_handles_cloud_off_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(
            path.join("settings.json"),
            r#"{"version":1,"onboarding":{"done":true,"step":"agents"},"cloud":{"enabled":false}}"#,
        )
        .unwrap();
        let mut local = Local::load(Target::Live { zh: false }, path).unwrap();
        let mut resume = Resume::new(None);
        let (tx, _rx) = bounded(8);
        let terminals = Workspace::terminals(&tx);
        let mut workspace = Workspace::new(&tx, terminals);

        let initial = local
            .publishing_service(
                path,
                &mut resume,
                0,
                &json!({ "action": "artifactSharing" }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(initial["status"]["enabled"], json!(false));
        assert_eq!(initial["status"]["signedIn"], json!(false));

        assert_eq!(
            local
                .publishing_service(
                    path,
                    &mut resume,
                    0,
                    &json!({ "action": "setArtifactAuto", "value": true }),
                    &mut workspace,
                    &tx,
                )
                .unwrap_err(),
            "operation_restricted"
        );
        assert_eq!(
            local
                .publishing_service(
                    path,
                    &mut resume,
                    0,
                    &json!({ "action": "connectCloudflare", "token": "bad token" }),
                    &mut workspace,
                    &tx,
                )
                .unwrap()["failed"],
            json!("invalid_token")
        );
        assert_eq!(
            local
                .publishing_service(
                    path,
                    &mut resume,
                    0,
                    &json!({ "action": "copyPublished", "key": "missing" }),
                    &mut workspace,
                    &tx,
                )
                .unwrap_err(),
            "conflict"
        );
    }
}
