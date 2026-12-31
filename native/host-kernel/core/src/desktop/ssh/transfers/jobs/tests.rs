use super::*;

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicUsize;

use serde_json::{Map, Value, json};
use tempfile::TempDir;

use crate::desktop::ssh::tunnels::{
    CallbackFrameTransport, GenerationMuxRouter, LaneTarget, MuxStreamHandle, OpenStreamOptions,
    OutboundFrame, PortError, RemoteDataControlPort, TunnelVia,
};
use crate::transport::streams::{
    PullArchiveAck, PullFileAck, PushFileAck, PushFileDone, encode_ndjson_frame,
};
use crate::transport::transfer::sha256_hex;

type PeerOutboundHandler =
    Arc<dyn Fn(&Arc<GenerationMuxRouter>, &str, u64, OutboundFrame) + Send + Sync>;

struct TestHub {
    router: Arc<GenerationMuxRouter>,
    generations: Arc<Mutex<HashMap<String, u64>>>,
    open_calls: Arc<AtomicUsize>,
    sent_frames: Arc<Mutex<Vec<(String, u64, OutboundFrame)>>>,
}

impl TestHub {
    fn new(host_id: &str, generation: u64, on_frame: PeerOutboundHandler) -> Arc<Self> {
        let sent_frames: Arc<Mutex<Vec<(String, u64, OutboundFrame)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let sent_for_cb = Arc::clone(&sent_frames);
        let router_slot: Arc<Mutex<Option<Arc<GenerationMuxRouter>>>> = Arc::new(Mutex::new(None));
        let router_for_cb = Arc::clone(&router_slot);

        let transport = Arc::new(CallbackFrameTransport::new(
            move |host: &str, gen_id: u64, frame: OutboundFrame| {
                sent_for_cb
                    .lock()
                    .unwrap()
                    .push((host.to_string(), gen_id, frame.clone()));
                let router = router_for_cb.lock().unwrap().clone().expect("router ready");
                on_frame(&router, host, gen_id, frame);
                Ok(())
            },
        ));

        let router = Arc::new(GenerationMuxRouter::new(transport));
        *router_slot.lock().unwrap() = Some(Arc::clone(&router));

        let mut generations = HashMap::new();
        generations.insert(host_id.to_string(), generation);
        Arc::new(Self {
            router,
            generations: Arc::new(Mutex::new(generations)),
            open_calls: Arc::new(AtomicUsize::new(0)),
            sent_frames,
        })
    }

    fn set_generation(&self, host_id: &str, generation: Option<u64>) {
        let mut guard = self.generations.lock().unwrap();
        match generation {
            Some(gen_id) => {
                guard.insert(host_id.to_string(), gen_id);
            }
            None => {
                guard.remove(host_id);
            }
        }
    }

    fn open_count(&self) -> usize {
        self.open_calls.load(Ordering::SeqCst)
    }

    fn cancel_messages(&self) -> Vec<String> {
        self.sent_frames
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, _, frame)| match frame {
                OutboundFrame::Json(msg)
                    if msg.get("type").and_then(Value::as_str) == Some("stream.cancel") =>
                {
                    msg.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                }
                _ => None,
            })
            .collect()
    }
}

impl RemoteTunnelsHub for TestHub {
    fn settings_generation(&self, host_id: &str) -> Option<u64> {
        self.generations.lock().unwrap().get(host_id).copied()
    }

    fn data_control_port(
        &self,
        _host_id: &str,
    ) -> Result<Arc<dyn RemoteDataControlPort>, PortError> {
        Err(PortError::new(
            "unsupported",
            "unused in transfer job tests",
        ))
    }

    fn via_of_host(&self, _host_id: &str) -> TunnelVia {
        TunnelVia::Direct
    }

    fn open_data_stream_for_generation(
        &self,
        host_id: &str,
        generation: u64,
        target: LaneTarget,
        meta: Option<Map<String, Value>>,
        options: OpenStreamOptions,
    ) -> Result<Arc<MuxStreamHandle>, PortError> {
        self.open_calls.fetch_add(1, Ordering::SeqCst);
        if self.settings_generation(host_id) != Some(generation) {
            return Err(PortError::new("session_closed", "stale generation"));
        }
        self.router
            .open_stream(host_id, generation, target, meta, options)
    }
}

fn count_entries(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().filter_map(Result::ok).count()
}

fn count_part_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".part"))
        .count()
}

fn test_config(staging_base: &Path) -> TransferControllerConfig {
    TransferControllerConfig {
        staging_base_dir: Some(staging_base.to_path_buf()),
        default_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(5),
        open_timeout: Duration::from_secs(5),
        ..TransferControllerConfig::default()
    }
}

#[test]
fn probe_file_classifies_targets_enforces_scope_and_cancels_on_disconnect() {
    let staging = TempDir::new().unwrap();
    let stall_started = Arc::new((Mutex::new(false), Condvar::new()));
    let stall_flag = Arc::clone(&stall_started);

    let hub = TestHub::new(
        "host-probe",
        3,
        Arc::new(move |router, host, gen_id, frame| {
            if let OutboundFrame::Json(msg) = frame
                && msg.get("type").and_then(Value::as_str) == Some("lane.open")
            {
                let stream_id = msg["stream"].as_u64().unwrap() as u32;
                let path = msg["meta"]["path"].as_str().unwrap().to_string();
                let router = Arc::clone(router);
                let host = host.to_string();
                let stall_flag = Arc::clone(&stall_flag);
                thread::spawn(move || {
                    if path == "docs" {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": false,
                                "error": {
                                    "code": "invalid_params",
                                    "message": "Target path is a directory",
                                    "data": { "reason": "is_directory" },
                                },
                            }),
                        );
                        return;
                    }
                    router.route_json(
                        &host,
                        gen_id,
                        &json!({
                            "type": "lane.ack",
                            "stream": stream_id,
                            "ok": true,
                            "initWindow": 65536,
                        }),
                    );
                    if path == "stall.bin" {
                        let (lock, cv) = &*stall_flag;
                        *lock.lock().unwrap() = true;
                        cv.notify_all();
                        return;
                    }
                    let ack = encode_ndjson_frame(&PullFileAck {
                        ok: true,
                        filename: "readme.md".to_string(),
                        size_bytes: 128,
                        offset: 0,
                        length: 0,
                        mtime_ms: 1_700_000_000_000.0,
                    })
                    .unwrap();
                    router.route_bytes(&host, gen_id, stream_id, &ack);
                    router.route_json(
                        &host,
                        gen_id,
                        &json!({ "type": "stream.end", "stream": stream_id }),
                    );
                });
            }
        }),
    );

    let controller = Arc::new(TransferJobController::new(
        Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>,
        test_config(staging.path()),
    ));
    let scope = TransferScope::new("host-probe", 3);

    // Unsupported data lane fails closed before opening any stream.
    let no_lane = scope.clone().with_supports_data_lane(false);
    let err = controller
        .probe_file(&no_lane, &RemoteFileDescriptor::new("readme.md"), None)
        .unwrap_err();
    assert_eq!(err, TransferJobError::AgentUnavailable);
    assert_eq!(err.safe_code(), "agent_unavailable");
    assert_eq!(hub.open_count(), 0);

    // Stale generation fails closed before opening any stream.
    let stale = TransferScope::new("host-probe", 2);
    let err = controller
        .probe_file(&stale, &RemoteFileDescriptor::new("readme.md"), None)
        .unwrap_err();
    assert_eq!(err, TransferJobError::SessionClosed);
    assert_eq!(hub.open_count(), 0);

    // Invalid path rejected before opening any stream.
    let err = controller
        .probe_file(&scope, &RemoteFileDescriptor::new("bad\0path"), None)
        .unwrap_err();
    assert_eq!(err.safe_code(), "invalid_request");
    assert_eq!(hub.open_count(), 0);

    // Real file and directory probe succeed.
    let kind_dir = controller
        .probe_file(&scope, &RemoteFileDescriptor::new("docs"), None)
        .unwrap();
    assert_eq!(kind_dir, RemoteTargetKind::Directory);

    let kind_file = controller
        .probe_file(&scope, &RemoteFileDescriptor::new("readme.md"), None)
        .unwrap();
    assert!(matches!(kind_file, RemoteTargetKind::File(ack) if ack.filename == "readme.md"));

    // Disconnect cancels an in-flight probe immediately.
    let ctrl_bg = Arc::clone(&controller);
    let scope_bg = scope.clone();
    let probe_thread = thread::spawn(move || {
        ctrl_bg.probe_file(&scope_bg, &RemoteFileDescriptor::new("stall.bin"), None)
    });

    {
        let (lock, cv) = &*stall_started;
        let mut started = lock.lock().unwrap();
        while !*started {
            started = cv.wait(started).unwrap();
        }
    }
    let cancelled = controller.on_hub_event(&RemoteHubEvent::Closed {
        host_id: "host-probe".to_string(),
    });
    assert_eq!(cancelled, 1);

    let probe_err = probe_thread.join().unwrap().unwrap_err();
    assert_eq!(probe_err.safe_code(), "session_closed");
    assert_eq!(count_entries(staging.path()), 0);
}

#[test]
fn staged_upload_follows_live_host_transfer_lifecycle_and_cleans_up() {
    let staging = TempDir::new().unwrap();
    let payload: Vec<u8> = (0..12_000u32).map(|i| ((i * 11) % 251) as u8).collect();
    let expected_sha = sha256_hex(&payload);
    let received = Arc::new(Mutex::new(Vec::<u8>::new()));
    let recv_peer = Arc::clone(&received);
    let events = Arc::new(Mutex::new(Vec::<TransferJobEventKind>::new()));
    let events_cb = Arc::clone(&events);

    let hub = TestHub::new(
        "host-up",
        5,
        Arc::new(move |router, host, gen_id, frame| match frame {
            OutboundFrame::Json(msg) => {
                let ty = msg.get("type").and_then(Value::as_str).unwrap_or("");
                let stream_id = msg.get("stream").and_then(Value::as_u64).unwrap_or(0) as u32;
                let router = Arc::clone(router);
                let host = host.to_string();
                if ty == "lane.open" {
                    assert_eq!(msg["meta"]["op"], json!("push-file"));
                    assert_eq!(msg["meta"]["filename"], json!("report.bin"));
                    assert_eq!(msg["meta"]["targetDir"], json!("/srv/uploads"));
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 2048,
                            }),
                        );
                        let ack = encode_ndjson_frame(&PushFileAck {
                            ok: true,
                            resume_offset: 0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                    });
                } else if ty == "stream.end" {
                    let recv = Arc::clone(&recv_peer);
                    thread::spawn(move || {
                        let data = recv.lock().unwrap().clone();
                        let done = encode_ndjson_frame(&PushFileDone {
                            done: true,
                            saved_path: "/srv/uploads/report.bin".to_string(),
                            saved_name: "report.bin".to_string(),
                            bytes_written: data.len() as u64,
                            sha256: sha256_hex(&data),
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &done);
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({ "type": "stream.end", "stream": stream_id }),
                        );
                    });
                }
            }
            OutboundFrame::Bytes { stream, data } => {
                let len = data.len();
                recv_peer.lock().unwrap().extend_from_slice(&data);
                let router = Arc::clone(router);
                let host = host.to_string();
                thread::spawn(move || {
                    router.route_json(
                        &host,
                        gen_id,
                        &json!({
                            "type": "lane.credit",
                            "stream": stream,
                            "addBytes": len,
                        }),
                    );
                });
            }
        }),
    );

    let mut cfg = TransferControllerConfig::single_host_transfer();
    cfg.staging_base_dir = Some(staging.path().to_path_buf());
    cfg.default_timeout = Duration::from_secs(5);
    cfg.idle_timeout = Duration::from_secs(5);
    cfg.chunk_bytes = 1024;
    cfg.on_event = Some(Arc::new(move |ev| {
        events_cb.lock().unwrap().push(ev.kind);
    }));

    let controller = TransferJobController::new(Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>, cfg);
    let scope = TransferScope::for_host_files("host-up", 5, 2, true);

    // Invalid and sensitive filenames are rejected before creating any staging directory.
    let bad_err = controller
        .prepare_staged_upload(&scope, StagedUploadRequest::new("../escape.txt", 10))
        .unwrap_err();
    assert_eq!(bad_err.safe_code(), "invalid_path");
    let sens_err = controller
        .prepare_staged_upload(&scope, StagedUploadRequest::new(".env", 10))
        .unwrap_err();
    assert_eq!(sens_err.safe_code(), "operation_restricted");
    let over_err = controller
        .prepare_staged_upload(
            &scope,
            StagedUploadRequest::new("huge.bin", MAX_TRANSFER_BYTES + 1),
        )
        .unwrap_err();
    assert_eq!(over_err.safe_code(), "operation_restricted");
    assert_eq!(count_entries(staging.path()), 0);

    // Prepare staged upload.
    let mut req = StagedUploadRequest::new("report.bin", payload.len() as u64);
    req.target_dir = Some("/srv/uploads".to_string());
    let prepared = controller.prepare_staged_upload(&scope, req).unwrap();
    assert_eq!(prepared.kind, "transfer");
    assert_eq!(prepared.phase, HostTransferPhase::Stage);
    assert_eq!(prepared.bytes, 0);
    assert_eq!(prepared.total, Some(payload.len() as u64));
    let stage_dir_str = prepared.directory.clone().expect("Stage exposes directory");
    let stage_dir = PathBuf::from(&stage_dir_str);
    let dir_name = stage_dir.file_name().unwrap().to_str().unwrap();
    assert!(dir_name.starts_with(STAGING_PREFIX));
    let suffix = dir_name.strip_prefix(STAGING_PREFIX).unwrap();
    assert_eq!(suffix.len(), 6);
    assert!(suffix.bytes().all(|b| b.is_ascii_alphanumeric()));

    // Wire projection matches GPUI hostFiles Reply schema.
    let wire = project_host_files_transfer_reply(&scope, &prepared).unwrap();
    assert_eq!(wire["hostId"], json!("host-up"));
    assert_eq!(wire["generation"], json!(5));
    assert_eq!(wire["page"], json!(2));
    assert_eq!(wire["kind"], json!("transfer"));
    assert_eq!(wire["phase"], json!("stage"));

    // Single-host mode rejects a second concurrent transfer with session_busy.
    let busy = controller
        .prepare_staged_upload(&scope, StagedUploadRequest::new("second.txt", 4))
        .unwrap_err();
    assert_eq!(busy, TransferJobError::SessionBusy);
    assert_eq!(busy.safe_code(), "session_busy");

    // Simulate GPUI local.rs writing staging payload.
    fs::write(stage_dir.join(STAGING_PAYLOAD_NAME), &payload).unwrap();

    let running = controller
        .start_staged_upload(&scope, &prepared.ticket)
        .unwrap();
    assert_eq!(running.phase, HostTransferPhase::Running);
    assert!(running.directory.is_none());

    // Starting twice fails with conflict.
    let dup = controller
        .start_staged_upload(&scope, &prepared.ticket)
        .unwrap_err();
    assert_eq!(dup.safe_code(), "conflict");

    let done = controller
        .wait_job(&prepared.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(done.phase, HostTransferPhase::Done);
    assert_eq!(done.bytes, payload.len() as u64);
    assert_eq!(done.total, Some(payload.len() as u64));
    assert!(done.directory.is_none());
    assert!(!stage_dir.exists());
    assert_eq!(*received.lock().unwrap(), payload);

    let outcome = controller
        .take_outcome(&prepared.ticket)
        .unwrap()
        .expect("upload outcome stored");
    match outcome {
        TransferJobOutcome::UploadDone(res) => {
            assert_eq!(res.done.sha256, expected_sha);
            assert_eq!(res.done.saved_name, "report.bin");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }

    controller.release(&scope, &prepared.ticket).unwrap();
    let released_wire = project_host_files_released_reply(&scope).unwrap();
    assert_eq!(released_wire["kind"], json!("released"));
    assert!(controller.job_snapshot(&prepared.ticket).is_none());
    assert_eq!(count_entries(staging.path()), 0);

    let logged = events.lock().unwrap();
    assert!(logged.contains(&TransferJobEventKind::Prepared));
    assert!(logged.contains(&TransferJobEventKind::Started));
    assert!(logged.contains(&TransferJobEventKind::Progress));
    assert!(logged.contains(&TransferJobEventKind::Completed));
    assert!(logged.contains(&TransferJobEventKind::Released));
}

#[test]
fn staged_upload_rejects_wrong_size_and_hardlinked_payload_without_opening_stream() {
    let staging = TempDir::new().unwrap();
    let extra = TempDir::new().unwrap();
    let hub = TestHub::new("host-tamper", 1, Arc::new(|_, _, _, _| {}));
    let controller = TransferJobController::new(
        Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>,
        test_config(staging.path()),
    );
    let scope = TransferScope::new("host-tamper", 1);

    // Case 1: payload size does not match declared size.
    let v1 = controller
        .prepare_staged_upload(&scope, StagedUploadRequest::new("mismatch.bin", 100))
        .unwrap();
    let dir1 = PathBuf::from(v1.directory.unwrap());
    fs::write(dir1.join(STAGING_PAYLOAD_NAME), b"short").unwrap();
    controller.start_staged_upload(&scope, &v1.ticket).unwrap();
    let s1 = controller
        .wait_job(&v1.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(s1.phase, HostTransferPhase::Failed);
    assert_eq!(s1.error_code, Some("conflict"));
    assert!(!dir1.exists());
    assert_eq!(hub.open_count(), 0);

    // Case 2: hardlinked payload (nlink == 2) is rejected before opening any stream.
    let v2 = controller
        .prepare_staged_upload(&scope, StagedUploadRequest::new("hardlink.bin", 6))
        .unwrap();
    let dir2 = PathBuf::from(v2.directory.unwrap());
    let outside = extra.path().join("linked.bin");
    fs::write(&outside, b"123456").unwrap();
    if fs::hard_link(&outside, dir2.join(STAGING_PAYLOAD_NAME)).is_ok() {
        controller.start_staged_upload(&scope, &v2.ticket).unwrap();
        let s2 = controller
            .wait_job(&v2.ticket, Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(s2.phase, HostTransferPhase::Failed);
        assert_eq!(s2.error_code, Some("operation_restricted"));
        assert!(!dir2.exists());
        assert_eq!(hub.open_count(), 0);
    } else {
        controller.release(&scope, &v2.ticket).unwrap();
    }
    assert_eq!(count_entries(staging.path()), 0);
}

#[test]
fn staged_file_archive_and_oversize_downloads_preserve_save_phase_until_release() {
    let staging = TempDir::new().unwrap();
    let file_body = b"staged remote file content 0123456789".to_vec();
    let zip_body = b"PK\x03\x04staged-archive-bytes".to_vec();
    let file_for_peer = file_body.clone();
    let zip_for_peer = zip_body.clone();

    let hub = TestHub::new(
        "host-dl",
        4,
        Arc::new(move |router, host, gen_id, frame| {
            if let OutboundFrame::Json(msg) = frame
                && msg.get("type").and_then(Value::as_str) == Some("lane.open")
            {
                let stream_id = msg["stream"].as_u64().unwrap() as u32;
                let op = msg["meta"]["op"].as_str().unwrap().to_string();
                let path = msg["meta"]
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let router = Arc::clone(router);
                let host = host.to_string();
                let file_data = file_for_peer.clone();
                let zip_data = zip_for_peer.clone();
                thread::spawn(move || {
                    router.route_json(
                        &host,
                        gen_id,
                        &json!({
                            "type": "lane.ack",
                            "stream": stream_id,
                            "ok": true,
                            "initWindow": 65536,
                        }),
                    );
                    if op == "pull-file" {
                        let declared = if path == "oversize.bin" {
                            4096
                        } else {
                            file_data.len() as u64
                        };
                        let ack = encode_ndjson_frame(&PullFileAck {
                            ok: true,
                            filename: "data.bin".to_string(),
                            size_bytes: declared,
                            offset: 0,
                            length: declared,
                            mtime_ms: 100.0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                        if path != "oversize.bin" {
                            router.route_bytes(&host, gen_id, stream_id, &file_data);
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({ "type": "stream.end", "stream": stream_id }),
                            );
                        }
                    } else if op == "pull-archive" {
                        let ack = encode_ndjson_frame(&PullArchiveAck {
                            ok: true,
                            archive_name: "bundle.zip".to_string(),
                            entry_count: 2,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                        router.route_bytes(&host, gen_id, stream_id, &zip_data);
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({ "type": "stream.end", "stream": stream_id }),
                        );
                    }
                });
            }
        }),
    );

    let mut cfg = test_config(staging.path());
    cfg.max_transfer_bytes = 1024;
    let controller = TransferJobController::new(Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>, cfg);
    let scope = TransferScope::for_host_files("host-dl", 4, 1, true);

    // File download enters Save with payload intact until release.
    let v_file = controller
        .start_staged_download(
            &scope,
            StagedDownloadRequest::file("/remote/data.bin", file_body.len() as u64),
        )
        .unwrap();
    assert_eq!(v_file.phase, HostTransferPhase::Running);
    assert!(v_file.directory.is_none());

    let ready_file = controller
        .wait_job(&v_file.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(ready_file.phase, HostTransferPhase::Save);
    assert_eq!(ready_file.bytes, file_body.len() as u64);
    assert_eq!(ready_file.total, Some(file_body.len() as u64));
    let view_save = controller.status(&scope, &v_file.ticket).unwrap();
    let save_dir = PathBuf::from(view_save.directory.expect("Save exposes staging dir"));
    assert_eq!(
        fs::read(save_dir.join(STAGING_PAYLOAD_NAME)).unwrap(),
        file_body
    );
    controller.release(&scope, &v_file.ticket).unwrap();
    assert!(!save_dir.exists());

    // Archive download has total=None while running, then bytes==total on Save.
    let v_arch = controller
        .start_staged_download(
            &scope,
            StagedDownloadRequest::archive(vec!["/remote/docs".to_string()]),
        )
        .unwrap();
    assert_eq!(v_arch.total, None);
    let ready_arch = controller
        .wait_job(&v_arch.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(ready_arch.phase, HostTransferPhase::Save);
    assert_eq!(ready_arch.bytes, zip_body.len() as u64);
    assert_eq!(ready_arch.total, Some(zip_body.len() as u64));
    let arch_dir = PathBuf::from(ready_arch.directory.unwrap());
    assert_eq!(
        fs::read(arch_dir.join(STAGING_PAYLOAD_NAME)).unwrap(),
        zip_body
    );
    controller.release(&scope, &v_arch.ticket).unwrap();
    assert!(!arch_dir.exists());

    // Oversize ACK transitions to Oversize, keeps bytes/total bounded, sanitizes cancel, and cleans staging.
    let mut over_req = DirectDownloadRequest::new(
        RemoteFileDescriptor::new("oversize.bin"),
        DownloadSink::Memory { max_bytes: 1024 },
    );
    over_req.options = Some(
        TransferOptions::default()
            .with_max_bytes(1024)
            .with_timeout(Duration::from_secs(5)),
    );
    let over_snap = controller.start_download(&scope, over_req).unwrap();
    let over_done = controller
        .wait_job(&over_snap.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(over_done.phase, HostTransferPhase::Oversize);
    assert_eq!(over_done.error_code, Some("operation_restricted"));
    assert!(over_done.bytes <= 1024);
    assert!(over_done.total.is_none_or(|t| t <= 1024));
    assert_eq!(hub.cancel_messages(), vec!["Transfer stopped".to_string()]);
    assert_eq!(count_entries(staging.path()), 0);
}

#[test]
fn authorized_project_scope_enforces_workspace_roots_and_worktree_isolation() {
    let profile = TempDir::new().unwrap();
    let main_proj = TempDir::new().unwrap();
    let extra_folder = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let outsider = TempDir::new().unwrap();

    fs::create_dir_all(profile.path().join("state")).unwrap();
    let projects_json = json!({
        "version": 1,
        "projects": [{
            "path": main_proj.path().to_str().unwrap(),
            "folders": [extra_folder.path().to_str().unwrap()],
        }],
    });
    fs::write(
        profile.path().join("state").join("projects.json"),
        serde_json::to_vec(&projects_json).unwrap(),
    )
    .unwrap();

    // Primary root and registered secondary folder are authorized for main project.
    let primary = AuthorizedProjectScope::open_for_workspace(
        profile.path(),
        main_proj.path(),
        main_proj.path(),
        None,
    )
    .unwrap();
    primary.verify_unchanged().unwrap();

    let secondary = AuthorizedProjectScope::open_for_workspace(
        profile.path(),
        main_proj.path(),
        main_proj.path(),
        Some(extra_folder.path()),
    )
    .unwrap();
    secondary.verify_unchanged().unwrap();

    // Unregistered external folder is rejected.
    let err_out = AuthorizedProjectScope::open_for_workspace(
        profile.path(),
        main_proj.path(),
        main_proj.path(),
        Some(outsider.path()),
    )
    .unwrap_err();
    assert_eq!(err_out.safe_code(), "operation_restricted");

    // Worktree session is isolated and cannot pivot to main project or secondary folder.
    let wt_self = AuthorizedProjectScope::open_for_workspace(
        profile.path(),
        main_proj.path(),
        worktree.path(),
        None,
    )
    .unwrap();
    wt_self.verify_unchanged().unwrap();

    let err_pivot = AuthorizedProjectScope::open_for_workspace(
        profile.path(),
        main_proj.path(),
        worktree.path(),
        Some(extra_folder.path()),
    )
    .unwrap_err();
    assert_eq!(err_pivot.safe_code(), "operation_restricted");

    // Sensitive paths and traversals are blocked inside AuthorizedProjectScope.
    fs::write(main_proj.path().join(".env"), b"SECRET=1").unwrap();
    fs::write(main_proj.path().join("ok.txt"), b"hello").unwrap();
    assert_eq!(
        primary
            .open_source(".env", None, true, 1024, None)
            .err()
            .expect("scope must reject disallowed file")
            .safe_code(),
        "operation_restricted"
    );
    assert_eq!(
        primary
            .open_source("../ok.txt", None, true, 1024, None)
            .err()
            .expect("scope must reject disallowed file")
            .safe_code(),
        "invalid_path"
    );
    assert!(
        primary
            .open_source("ok.txt", None, true, 1024, None)
            .is_ok()
    );
}

#[test]
fn direct_transfers_support_project_files_bytes_memory_sinks_and_inbox_resume() {
    let staging = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let project_scope = AuthorizedProjectScope::open_root(project_dir.path()).unwrap();

    fs::create_dir_all(project_dir.path().join("src")).unwrap();
    let local_upload_bytes = b"project-file-payload-content".to_vec();
    fs::write(
        project_dir.path().join("src").join("doc.txt"),
        &local_upload_bytes,
    )
    .unwrap();

    let inbox_bytes = b"0123456789inbox-resumed-payload".to_vec();
    let inbox_prefix = inbox_bytes[..10].to_vec();
    let remote_download_bytes = b"remote-file-to-project-and-memory".to_vec();
    let remote_for_peer = remote_download_bytes.clone();

    let uploaded_push = Arc::new(Mutex::new(Vec::<u8>::new()));
    let uploaded_push_peer = Arc::clone(&uploaded_push);
    let uploaded_inbox = Arc::new(Mutex::new(Vec::<u8>::new()));
    let uploaded_inbox_peer = Arc::clone(&uploaded_inbox);
    let stream_kinds = Arc::new(Mutex::new(HashMap::<u32, String>::new()));
    let kinds_peer = Arc::clone(&stream_kinds);

    let hub = TestHub::new(
        "host-direct",
        9,
        Arc::new(move |router, host, gen_id, frame| match frame {
            OutboundFrame::Json(msg) => {
                let ty = msg.get("type").and_then(Value::as_str).unwrap_or("");
                let stream_id = msg.get("stream").and_then(Value::as_u64).unwrap_or(0) as u32;
                let router = Arc::clone(router);
                let host = host.to_string();
                if ty == "lane.open" {
                    let service = msg["target"]["service"].as_str().unwrap_or("").to_string();
                    let op = msg["meta"]
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let tag = if service == "inbox" {
                        "inbox".to_string()
                    } else {
                        op.clone()
                    };
                    kinds_peer.lock().unwrap().insert(stream_id, tag.clone());
                    let dl_bytes = remote_for_peer.clone();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 65536,
                            }),
                        );
                        match tag.as_str() {
                            "push-file" => {
                                let ack = encode_ndjson_frame(&PushFileAck {
                                    ok: true,
                                    resume_offset: 0,
                                })
                                .unwrap();
                                router.route_bytes(&host, gen_id, stream_id, &ack);
                            }
                            "inbox" => {
                                let ack =
                                    encode_ndjson_frame(&json!({ "ok": true, "resumeOffset": 10 }))
                                        .unwrap();
                                router.route_bytes(&host, gen_id, stream_id, &ack);
                            }
                            "pull-file" => {
                                let ack = encode_ndjson_frame(&PullFileAck {
                                    ok: true,
                                    filename: "fetched.txt".to_string(),
                                    size_bytes: dl_bytes.len() as u64,
                                    offset: 0,
                                    length: dl_bytes.len() as u64,
                                    mtime_ms: 500.0,
                                })
                                .unwrap();
                                router.route_bytes(&host, gen_id, stream_id, &ack);
                                router.route_bytes(&host, gen_id, stream_id, &dl_bytes);
                                router.route_json(
                                    &host,
                                    gen_id,
                                    &json!({ "type": "stream.end", "stream": stream_id }),
                                );
                            }
                            _ => {}
                        }
                    });
                } else if ty == "stream.end" {
                    let tag = kinds_peer
                        .lock()
                        .unwrap()
                        .get(&stream_id)
                        .cloned()
                        .unwrap_or_default();
                    let push_buf = Arc::clone(&uploaded_push_peer);
                    let inbox_buf = Arc::clone(&uploaded_inbox_peer);
                    let pref = inbox_prefix.clone();
                    thread::spawn(move || {
                        if tag == "push-file" {
                            let bytes = push_buf.lock().unwrap().clone();
                            let done = encode_ndjson_frame(&PushFileDone {
                                done: true,
                                saved_path: "/remote/doc.txt".to_string(),
                                saved_name: "doc.txt".to_string(),
                                bytes_written: bytes.len() as u64,
                                sha256: sha256_hex(&bytes),
                            })
                            .unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &done);
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({ "type": "stream.end", "stream": stream_id }),
                            );
                        } else if tag == "inbox" {
                            let mut full = pref;
                            full.extend_from_slice(&inbox_buf.lock().unwrap());
                            let done = encode_ndjson_frame(&json!({
                                "done": true,
                                "savedName": "drop.bin",
                                "bytesWritten": full.len(),
                                "sha256": sha256_hex(&full),
                            }))
                            .unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &done);
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({ "type": "stream.end", "stream": stream_id }),
                            );
                        }
                    });
                }
            }
            OutboundFrame::Bytes { stream, data } => {
                let tag = kinds_peer
                    .lock()
                    .unwrap()
                    .get(&stream)
                    .cloned()
                    .unwrap_or_default();
                if tag == "inbox" {
                    uploaded_inbox_peer.lock().unwrap().extend_from_slice(&data);
                } else {
                    uploaded_push_peer.lock().unwrap().extend_from_slice(&data);
                }
            }
        }),
    );

    let controller = TransferJobController::new(
        Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>,
        test_config(staging.path()),
    );
    let scope = TransferScope::new("host-direct", 9);

    // 1. Direct upload from AuthorizedProjectScope::ProjectFile.
    let up_snap = controller
        .start_upload(
            &scope,
            DirectUploadRequest::new(
                RemoteUploadDescriptor::new("doc.txt"),
                UploadSource::ProjectFile {
                    scope: project_scope.clone(),
                    relative_path: "src/doc.txt".to_string(),
                    expected_version: None,
                    require_single_link: true,
                },
            ),
        )
        .unwrap();
    let up_done = controller
        .wait_job(&up_snap.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(up_done.phase, HostTransferPhase::Done);
    assert_eq!(*uploaded_push.lock().unwrap(), local_upload_bytes);

    // 2. Inbox upload from UploadSource::Bytes with resumeOffset=10.
    let in_snap = controller
        .start_inbox_upload(
            &scope,
            InboxUploadRequest::new(
                InboxUploadDescriptor::new("inbox-tx-1", "drop.bin"),
                UploadSource::Bytes(inbox_bytes.clone()),
            ),
        )
        .unwrap();
    let in_done = controller
        .wait_job(&in_snap.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(in_done.phase, HostTransferPhase::Done);
    assert_eq!(in_done.resume_offset, 10);
    assert_eq!(*uploaded_inbox.lock().unwrap(), inbox_bytes[10..]);
    assert!(matches!(
        controller.take_outcome(&in_snap.ticket).unwrap(),
        Some(TransferJobOutcome::InboxDone(res)) if res.resumed_from == 10 && res.saved_name == "drop.bin"
    ));

    // 3. Direct download into AuthorizedProjectScope::ProjectFile.
    let dl_proj = controller
        .start_download(
            &scope,
            DirectDownloadRequest::new(
                RemoteFileDescriptor::new("/remote/fetched.txt"),
                DownloadSink::ProjectFile {
                    scope: project_scope.clone(),
                    filename: "fetched.txt".to_string(),
                    target_subdir: Some("downloads".to_string()),
                    create_subdir: true,
                    publish: PublishMode::CreateNew,
                    expected_sha256: Some(sha256_hex(&remote_download_bytes)),
                },
            ),
        )
        .unwrap();
    let dl_proj_done = controller
        .wait_job(&dl_proj.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(dl_proj_done.phase, HostTransferPhase::Done);
    assert_eq!(
        fs::read(project_dir.path().join("downloads").join("fetched.txt")).unwrap(),
        remote_download_bytes
    );
    assert_eq!(count_part_files(&project_dir.path().join("downloads")), 0);

    // 4. Direct download into bounded DownloadSink::Memory.
    let dl_mem = controller
        .start_download(
            &scope,
            DirectDownloadRequest::new(
                RemoteFileDescriptor::new("/remote/fetched.txt"),
                DownloadSink::Memory { max_bytes: 1024 },
            ),
        )
        .unwrap();
    let dl_mem_done = controller
        .wait_job(&dl_mem.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(dl_mem_done.phase, HostTransferPhase::Done);
    match controller.take_outcome(&dl_mem.ticket).unwrap() {
        Some(TransferJobOutcome::MemoryDownload(out)) => {
            assert_eq!(out.name, "fetched.txt");
            assert_eq!(out.bytes, remote_download_bytes);
            assert_eq!(out.sha256, sha256_hex(&remote_download_bytes));
        }
        other => panic!("unexpected memory download outcome: {other:?}"),
    }

    // 5. Direct upload via caller-opened SourceReader and download via caller-opened TransferWriter.
    uploaded_push.lock().unwrap().clear();
    let open_reader = project_scope
        .open_source("src/doc.txt", None, true, 1024, None)
        .unwrap();
    let reader_snap = controller
        .start_upload(
            &scope,
            DirectUploadRequest::new(
                RemoteUploadDescriptor::new("from-handle.txt"),
                UploadSource::Reader(open_reader),
            ),
        )
        .unwrap();
    let reader_done = controller
        .wait_job(&reader_snap.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(reader_done.phase, HostTransferPhase::Done);
    assert_eq!(*uploaded_push.lock().unwrap(), local_upload_bytes);

    let open_writer = project_scope
        .open_writer("from-writer.txt", None, false, None, None, 1024, None)
        .unwrap();
    let writer_snap = controller
        .start_download(
            &scope,
            DirectDownloadRequest::new(
                RemoteFileDescriptor::new("/remote/fetched.txt"),
                DownloadSink::Writer {
                    writer: open_writer,
                    publish: PublishMode::CreateNew,
                },
            ),
        )
        .unwrap();
    let writer_done = controller
        .wait_job(&writer_snap.ticket, Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!(writer_done.phase, HostTransferPhase::Done);
    assert_eq!(
        fs::read(project_dir.path().join("from-writer.txt")).unwrap(),
        remote_download_bytes
    );

    // Unsupported archive format is rejected before opening any stream.
    let opens_before = hub.open_count();
    let bad_arch = DirectArchiveRequest::new(
        RemoteArchiveDescriptor {
            paths: vec!["/remote/docs".to_string()],
            format: Some("tar.gz".to_string()),
            project_path: None,
            archive_name: None,
        },
        DownloadSink::Memory { max_bytes: 1024 },
    );
    let arch_err = controller
        .start_archive_download(&scope, bad_arch)
        .unwrap_err();
    assert_eq!(arch_err.safe_code(), "unsupported_op");
    assert_eq!(hub.open_count(), opens_before);
    assert_eq!(count_entries(staging.path()), 0);
}

#[test]
fn cancel_idle_timeout_disconnect_and_retention_pruning_enforce_bounds_and_cleanup() {
    let staging = TempDir::new().unwrap();
    let events = Arc::new(Mutex::new(Vec::<TransferJobEventKind>::new()));
    let events_cb = Arc::clone(&events);
    let stream_opened = Arc::new((Mutex::new(0usize), Condvar::new()));
    let opened_peer = Arc::clone(&stream_opened);

    let hub = TestHub::new(
        "host-life",
        1,
        Arc::new(move |router, host, gen_id, frame| {
            if let OutboundFrame::Json(msg) = frame
                && msg.get("type").and_then(Value::as_str) == Some("lane.open")
            {
                let stream_id = msg["stream"].as_u64().unwrap() as u32;
                let path = msg["meta"]
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let router = Arc::clone(router);
                let host = host.to_string();
                let opened = Arc::clone(&opened_peer);
                thread::spawn(move || {
                    router.route_json(
                        &host,
                        gen_id,
                        &json!({
                            "type": "lane.ack",
                            "stream": stream_id,
                            "ok": true,
                            "initWindow": 65536,
                        }),
                    );
                    if path == "quick.bin" {
                        let ack = encode_ndjson_frame(&PullFileAck {
                            ok: true,
                            filename: "quick.bin".to_string(),
                            size_bytes: 3,
                            offset: 0,
                            length: 3,
                            mtime_ms: 1.0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                        router.route_bytes(&host, gen_id, stream_id, b"abc");
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({ "type": "stream.end", "stream": stream_id }),
                        );
                        return;
                    }
                    // Stalled download: send ACK then wait indefinitely for cancel/disconnect.
                    let ack = encode_ndjson_frame(&PullFileAck {
                        ok: true,
                        filename: "hang.bin".to_string(),
                        size_bytes: 1000,
                        offset: 0,
                        length: 1000,
                        mtime_ms: 1.0,
                    })
                    .unwrap();
                    router.route_bytes(&host, gen_id, stream_id, &ack);
                    let (lock, cv) = &*opened;
                    *lock.lock().unwrap() += 1;
                    cv.notify_all();
                });
            }
        }),
    );

    let mut cfg = test_config(staging.path());
    cfg.idle_timeout = Duration::from_millis(70);
    cfg.max_retained_finished = 2;
    cfg.on_event = Some(Arc::new(move |ev| {
        events_cb.lock().unwrap().push(ev.kind);
    }));

    let controller = TransferJobController::new(Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>, cfg);
    let scope = TransferScope::new("host-life", 1);

    // 1. Idle timeout in Stage phase automatically cleans up staging directory.
    let staged = controller
        .prepare_staged_upload(&scope, StagedUploadRequest::new("idle.txt", 10))
        .unwrap();
    let idle_dir = PathBuf::from(staged.directory.unwrap());
    assert!(idle_dir.exists());
    let wait_until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < wait_until {
        let _ = controller.sweep_expired();
        let timed_out = events
            .lock()
            .unwrap()
            .contains(&TransferJobEventKind::TimedOut);
        if timed_out && !idle_dir.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    let expired_snap = controller.job_snapshot(&staged.ticket).unwrap();
    assert_eq!(expired_snap.phase, HostTransferPhase::Failed);
    assert_eq!(expired_snap.error_code, Some("timeout"));
    assert!(!idle_dir.exists());

    // 2. Explicit mid-stream cancel cleans up staging and emits Cancelled.
    let mut long_opts = TransferOptions::default()
        .with_timeout(Duration::from_secs(5))
        .with_idle_timeout(Duration::from_secs(5));
    long_opts.open_timeout = Some(Duration::from_secs(5));
    let mut hang_req = StagedDownloadRequest::file("hang.bin", 1000);
    hang_req.options = Some(long_opts.clone());
    let hang1 = controller.start_staged_download(&scope, hang_req).unwrap();
    {
        let (lock, cv) = &*stream_opened;
        let mut count = lock.lock().unwrap();
        while *count < 1 {
            count = cv.wait(count).unwrap();
        }
    }
    assert!(controller.cancel(&hang1.ticket).unwrap());
    let hang1_snap = controller.job_snapshot(&hang1.ticket).unwrap();
    assert_eq!(hang1_snap.phase, HostTransferPhase::Failed);
    assert_eq!(hang1_snap.error_code, Some("session_closed"));
    assert_eq!(count_entries(staging.path()), 0);

    // 3. Hub Closed event cancels running transfer and removes staging.
    let mut hang_req2 = StagedDownloadRequest::file("hang.bin", 1000);
    hang_req2.options = Some(long_opts.clone());
    let hang2 = controller.start_staged_download(&scope, hang_req2).unwrap();
    {
        let (lock, cv) = &*stream_opened;
        let mut count = lock.lock().unwrap();
        while *count < 2 {
            count = cv.wait(count).unwrap();
        }
    }
    let closed_count = controller.on_hub_event(&RemoteHubEvent::Closed {
        host_id: "host-life".to_string(),
    });
    assert_eq!(closed_count, 1);
    let hang2_snap = controller.job_snapshot(&hang2.ticket).unwrap();
    assert_eq!(hang2_snap.phase, HostTransferPhase::Failed);
    assert_eq!(hang2_snap.error_code, Some("session_closed"));
    assert_eq!(count_entries(staging.path()), 0);

    // 4. Finished retention pruning evicts oldest finished jobs while keeping active jobs.
    let mut keep_active = StagedUploadRequest::new("active.txt", 4);
    keep_active.options = Some(long_opts.clone());
    let active_view = controller
        .prepare_staged_upload(&scope, keep_active)
        .unwrap();
    for _ in 0..3 {
        let mut q = DirectDownloadRequest::new(
            RemoteFileDescriptor::new("quick.bin"),
            DownloadSink::Memory { max_bytes: 64 },
        );
        q.options = Some(long_opts.clone());
        let snap = controller.start_download(&scope, q).unwrap();
        let done = controller
            .wait_job(&snap.ticket, Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(done.phase, HostTransferPhase::Done);
    }
    let listed = controller.list_jobs(Some("host-life"));
    assert!(listed.iter().any(|j| j.ticket == active_view.ticket));
    let finished_kept = listed.iter().filter(|j| j.is_terminal()).count();
    assert!(finished_kept <= 2);

    // 5. Generation change invalidates active staged job via status() and cleans staging.
    hub.set_generation("host-life", Some(2));
    let status_err = controller.status(&scope, &active_view.ticket).unwrap_err();
    assert_eq!(status_err, TransferJobError::SessionClosed);
    assert_eq!(count_entries(staging.path()), 0);

    let logged = events.lock().unwrap();
    assert!(logged.contains(&TransferJobEventKind::TimedOut));
    assert!(logged.contains(&TransferJobEventKind::Cancelled));
    assert!(logged.contains(&TransferJobEventKind::Disconnected));
}

#[test]
fn default_temp_staging_matches_gpui_prefix_contract_and_cleans_on_drop() {
    let hub = TestHub::new("host-drop", 1, Arc::new(|_, _, _, _| {}));
    let scope = TransferScope::for_host_files("host-drop", 1, 1, true);
    let stage_dir = {
        let controller = TransferJobController::new(
            Arc::clone(&hub) as Arc<dyn RemoteTunnelsHub>,
            TransferControllerConfig::single_host_transfer(),
        );
        let view = controller
            .prepare_staged_upload(&scope, StagedUploadRequest::new("note.txt", 5))
            .unwrap();
        let dir = PathBuf::from(view.directory.expect("Stage exposes temp dir"));
        let name = dir.file_name().unwrap().to_str().unwrap();
        let suffix = name.strip_prefix(STAGING_PREFIX).unwrap();
        assert_eq!(suffix.len(), 6);
        assert!(suffix.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert_eq!(
            dir.parent().unwrap().canonicalize().unwrap(),
            std::env::temp_dir().canonicalize().unwrap()
        );
        assert!(dir.exists());
        dir
    };
    assert!(!stage_dir.exists());
}
