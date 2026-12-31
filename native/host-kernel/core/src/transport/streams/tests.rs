//! Behavioral tests for streaming transfer readers, atomic writers, protocol
//! frame decoding, path confinement, and registry lifecycle on a real filesystem.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::transport::transfer::{MAX_CHUNK_BYTES, TransferError, sha256_hex};

use super::*;

fn synthetic_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(31).wrapping_add(17)) & 0xff) as u8)
        .collect()
}

fn try_create_file_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

fn try_create_dir_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

fn count_part_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(".kettu-stream-"))
        })
        .count()
}

#[test]
fn writer_streams_hashes_and_publishes_atomically_across_modes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = AuthorizedRoot::open(tmp.path()).expect("authorized root");

    let payload = synthetic_bytes(192 * 1024 + 37);
    let digest = sha256_hex(&payload);

    let mut reg = TransferStreamRegistry::default();
    let k1 = TransferKey::new("host-alpha", 1, "tx-upload-1").expect("key");
    let mut opts = WriterOpenOptions::new("report.bin");
    opts.declared_size = Some(payload.len() as u64);
    opts.expected_sha256 = Some(digest.clone());
    opts.max_chunk_bytes = 32 * 1024;
    reg.open_writer(k1.clone(), &root, opts)
        .expect("open writer");

    for chunk in payload.chunks(32 * 1024) {
        reg.write_chunk(&k1, chunk).expect("write chunk");
    }
    let out1 = reg
        .finish_writer(&k1, PublishMode::CreateNew)
        .expect("publish create_new");
    assert_eq!(out1.saved_name, "report.bin");
    assert_eq!(out1.bytes_written, payload.len() as u64);
    assert_eq!(out1.sha256, digest);
    assert_eq!(fs::read(&out1.saved_path).expect("read published"), payload);
    assert_eq!(count_part_files(tmp.path()), 0);
    assert_eq!(reg.active_counts(), (0, 0));

    // CreateNew refuses to overwrite an existing destination and cleans up staging.
    let k2 = TransferKey::new("host-alpha", 1, "tx-upload-2").expect("key");
    reg.open_writer(k2.clone(), &root, WriterOpenOptions::new("report.bin"))
        .expect("open writer 2");
    reg.write_chunk(&k2, b"different").expect("write chunk");
    let conflict = reg
        .finish_writer(&k2, PublishMode::CreateNew)
        .expect_err("must reject existing destination");
    assert!(matches!(conflict, StreamError::Conflict(_)));
    assert_eq!(conflict.safe_code(), "conflict");
    assert_eq!(
        fs::read(&out1.saved_path).expect("original intact"),
        payload
    );
    assert_eq!(count_part_files(tmp.path()), 0);

    // RenameOnCollision publishes as "report (1).bin" without touching the original.
    let k3 = TransferKey::new("host-alpha", 1, "tx-upload-3").expect("key");
    reg.open_writer(k3.clone(), &root, WriterOpenOptions::new("report.bin"))
        .expect("open writer 3");
    reg.write_chunk(&k3, b"second copy").expect("write chunk");
    let out3 = reg
        .finish_writer(&k3, PublishMode::RenameOnCollision)
        .expect("publish collision rename");
    assert_eq!(out3.saved_name, "report (1).bin");
    assert_eq!(
        fs::read(&out3.saved_path).expect("read renamed"),
        b"second copy"
    );
    assert_eq!(
        fs::read(&out1.saved_path).expect("original still intact"),
        payload
    );
    assert_eq!(count_part_files(tmp.path()), 0);

    // Zero-byte file succeeds with empty SHA-256.
    let k4 = TransferKey::new("host-alpha", 1, "tx-empty").expect("key");
    let mut empty_opts = WriterOpenOptions::new("empty.txt");
    empty_opts.declared_size = Some(0);
    empty_opts.expected_sha256 = Some(sha256_hex(b""));
    reg.open_writer(k4.clone(), &root, empty_opts)
        .expect("open empty");
    let out4 = reg
        .finish_writer(&k4, PublishMode::CreateNew)
        .expect("publish empty");
    assert_eq!(out4.bytes_written, 0);
    assert_eq!(fs::read(&out4.saved_path).expect("read empty"), b"");
}

#[test]
fn writer_rejects_hash_mismatch_and_enforces_exact_version_replace() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = AuthorizedRoot::open(tmp.path()).expect("root");
    let dest = tmp.path().join("config.txt");
    fs::write(&dest, b"version-1").expect("write v1");
    let v1_hash = sha256_hex(b"version-1");

    // Hash mismatch cleans up staging and leaves destination untouched.
    let mut bad = TransferWriter::open(&root, {
        let mut o = WriterOpenOptions::new("config.txt");
        o.expected_sha256 = Some("0".repeat(64));
        o
    })
    .expect("open writer");
    bad.write_chunk(b"corrupt").expect("write");
    assert_eq!(
        bad.finish_and_publish(PublishMode::Replace),
        Err(StreamError::HashMismatch)
    );
    assert_eq!(fs::read(&dest).expect("v1 intact"), b"version-1");
    assert_eq!(count_part_files(tmp.path()), 0);

    // ReplaceExactVersion rejects stale SHA-256 without modifying disk file.
    let mut stale =
        TransferWriter::open(&root, WriterOpenOptions::new("config.txt")).expect("open");
    stale.write_chunk(b"version-2").expect("write");
    let err = stale
        .finish_and_publish(PublishMode::ReplaceExactVersion {
            expected_sha256: sha256_hex(b"stale-version"),
        })
        .expect_err("stale replace must fail");
    assert!(matches!(err, StreamError::Conflict(_)));
    assert_eq!(fs::read(&dest).expect("v1 still intact"), b"version-1");
    assert_eq!(count_part_files(tmp.path()), 0);

    // ReplaceExactVersion returns NotFound if destination does not exist.
    let mut missing =
        TransferWriter::open(&root, WriterOpenOptions::new("missing.txt")).expect("open");
    missing.write_chunk(b"data").expect("write");
    assert_eq!(
        missing.finish_and_publish(PublishMode::ReplaceExactVersion {
            expected_sha256: v1_hash.clone(),
        }),
        Err(StreamError::Transfer(TransferError::NotFound))
    );
    assert_eq!(count_part_files(tmp.path()), 0);

    // ReplaceExactVersion succeeds when on-disk SHA-256 matches exactly.
    let mut exact =
        TransferWriter::open(&root, WriterOpenOptions::new("config.txt")).expect("open");
    exact.write_chunk(b"version-2").expect("write");
    let outcome = exact
        .finish_and_publish(PublishMode::ReplaceExactVersion {
            expected_sha256: v1_hash,
        })
        .expect("exact version replace");
    assert_eq!(outcome.saved_name, "config.txt");
    assert_eq!(outcome.sha256, sha256_hex(b"version-2"));
    assert_eq!(fs::read(&dest).expect("v2 written"), b"version-2");
    assert_eq!(count_part_files(tmp.path()), 0);
}

#[test]
fn reader_streams_ranges_verifies_version_and_detects_truncation_or_mutation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sub = tmp.path().join("nested");
    fs::create_dir_all(&sub).expect("mkdir");
    let file_path = sub.join("sample.bin");
    let payload = synthetic_bytes(140 * 1024);
    fs::write(&file_path, &payload).expect("write payload");
    let root = AuthorizedRoot::open(tmp.path()).expect("root");

    // Stream a sub-range with expected size and SHA-256 verification.
    let mut reg = TransferStreamRegistry::default();
    let key = TransferKey::new("host-read", 2, "dl-1").expect("key");
    let mut opts = SourceOpenOptions::new("nested/sample.bin");
    opts.offset = 1024;
    opts.length = Some(70_000);
    opts.max_chunk_bytes = 24 * 1024;
    opts.expected_version = Some(ExpectedFileVersion {
        size: Some(payload.len() as u64),
        mtime_ms: None,
        sha256: Some(sha256_hex(&payload)),
    });
    let meta = reg
        .open_reader(key.clone(), &root, opts)
        .expect("open reader");
    assert_eq!(meta.filename, "sample.bin");
    assert_eq!(meta.offset, 1024);
    assert_eq!(meta.length, 70_000);

    let expected_slice = &payload[1024..71_024];
    assert_eq!(
        reg.hash_reader_sha256(&key).expect("hash range"),
        sha256_hex(expected_slice)
    );

    // Oversized frame request is rejected explicitly.
    assert!(matches!(
        reg.read_next(&key, 32 * 1024),
        Err(StreamError::FrameTooLarge { .. })
    ));

    let mut received = Vec::new();
    while let Some(chunk) = reg.read_next(&key, 24 * 1024).expect("read chunk") {
        received.extend_from_slice(&chunk);
    }
    assert_eq!(received, expected_slice);
    assert_eq!(
        reg.reader_finished_sha256(&key),
        Some(sha256_hex(expected_slice).as_str())
    );

    // Positional read_at clamps cleanly at range end.
    let tail = reg.read_at(&key, 69_990, 64).expect("read tail");
    assert_eq!(tail, &expected_slice[69_990..]);
    assert!(reg.close_reader(&key));

    // Stale expected SHA-256 fails with Conflict before reading any chunk.
    let mut bad_opts = SourceOpenOptions::new("nested/sample.bin");
    bad_opts.expected_version = Some(ExpectedFileVersion {
        size: Some(payload.len() as u64),
        mtime_ms: None,
        sha256: Some("f".repeat(64)),
    });
    assert!(matches!(
        SourceReader::open(&root, bad_opts),
        Err(StreamError::Conflict(_))
    ));

    // Mid-stream truncation triggers EndedEarly.
    let mut trunc_reader =
        SourceReader::open(&root, SourceOpenOptions::new("nested/sample.bin")).expect("open");
    let _ = trunc_reader.read_next(32 * 1024).expect("first chunk");
    fs::OpenOptions::new()
        .write(true)
        .open(&file_path)
        .expect("open for truncate")
        .set_len(40 * 1024)
        .expect("truncate");
    let err = trunc_reader
        .read_next(32 * 1024)
        .expect_err("truncated read must fail");
    assert!(matches!(
        err,
        StreamError::Transfer(TransferError::EndedEarly { .. })
    ));

    // Mid-stream file growth triggers Conflict.
    fs::write(&file_path, &payload).expect("restore");
    let mut grow_reader =
        SourceReader::open(&root, SourceOpenOptions::new("nested/sample.bin")).expect("open");
    let _ = grow_reader.read_next(16 * 1024).expect("first chunk");
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&file_path)
        .expect("append");
    std::io::Write::write_all(&mut f, b"extra").expect("grow");
    drop(f);
    let err = grow_reader
        .read_next(16 * 1024)
        .expect_err("mutated file must conflict");
    assert!(matches!(err, StreamError::Conflict(_)));
}

#[test]
fn bounds_frames_sizes_and_control_decoder_limits() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = AuthorizedRoot::open(tmp.path()).expect("root");

    let mut opts = WriterOpenOptions::new("bounded.bin");
    opts.declared_size = Some(10);
    opts.max_chunk_bytes = 6;
    let mut writer = TransferWriter::open(&root, opts).expect("open");

    assert!(matches!(
        writer.write_chunk(&[0u8; 7]),
        Err(StreamError::FrameTooLarge {
            received: 7,
            limit: 6
        })
    ));
    assert_eq!(writer.write_chunk(b"hello ").expect("w1").bytes_written, 6);
    assert_eq!(
        writer.write_chunk(b"world!"),
        Err(StreamError::Transfer(TransferError::SizeOverflow))
    );
    assert!(matches!(
        writer.finish_and_publish(PublishMode::CreateNew),
        Err(StreamError::Transfer(TransferError::SizeMismatch {
            received: 6,
            expected: 10,
        }))
    ));
    assert_eq!(count_part_files(tmp.path()), 0);

    // ControlFrameDecoder splits header and trailing body bytes in one packet.
    let mut dec = ControlFrameDecoder::new(MAX_CONTROL_FRAME_BYTES, None);
    let ack_bytes = encode_ndjson_frame(&PullFileAck {
        ok: true,
        filename: "demo.txt".to_string(),
        size_bytes: 5,
        offset: 0,
        length: 5,
        mtime_ms: 1234.0,
    })
    .expect("encode ack");
    let mut combined = ack_bytes.clone();
    combined.extend_from_slice(b"hello");
    let (header, rest) = dec
        .feed_header(&combined)
        .expect("decode")
        .expect("header ready");
    let ack = parse_pull_file_ack(&header).expect("parse pull ack");
    assert_eq!(ack.filename, "demo.txt");
    assert_eq!(ack.length, 5);
    assert_eq!(rest, b"hello");

    // ControlFrameDecoder rejects frames over limit and replies exceeding budget.
    let mut small_dec = ControlFrameDecoder::new(32, Some(48));
    assert!(matches!(
        small_dec.feed_header(&[b'a'; 33]),
        Err(StreamError::FrameTooLarge { .. })
    ));
    let mut budget_dec = ControlFrameDecoder::new(32, Some(20));
    let line = b"{\"ok\":true}\n";
    let first = budget_dec.feed_control_only(line).expect("first fits");
    assert_eq!(first.len(), 1);
    assert!(matches!(
        budget_dec.feed_control_only(line),
        Err(StreamError::FrameTooLarge { .. })
    ));

    // Reject max_chunk_bytes > MAX_CHUNK_BYTES.
    let mut bad_reader = SourceOpenOptions::new("a.txt");
    bad_reader.max_chunk_bytes = MAX_CHUNK_BYTES + 1;
    assert!(matches!(
        SourceReader::open(&root, bad_reader),
        Err(StreamError::Transfer(TransferError::InvalidArg(_)))
    ));
}

#[test]
fn rejects_parent_escapes_bad_names_symlinks_and_hardlinks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let auth_dir = tmp.path().join("authorized");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(&auth_dir).expect("mkdir authorized");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");
    let secret = outside_dir.join("secret.txt");
    fs::write(&secret, b"top-secret").expect("write secret");
    let inside = auth_dir.join("inside.txt");
    fs::write(&inside, b"ok").expect("write inside");

    // Relative root path is rejected.
    assert!(matches!(
        AuthorizedRoot::open("relative/path"),
        Err(StreamError::PathRejected(_))
    ));

    let root = AuthorizedRoot::open(&auth_dir).expect("open root");

    // Parent escapes, backslashes, drive prefixes, reserved names, and internal prefixes fail.
    for bad in [
        "../outside/secret.txt",
        "sub/../../secret.txt",
        "a\\b.txt",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "CON.txt",
        ".kettu-drop-1.part",
        ".kettu-stream-abc.part",
        "evil\u{202E}txt",
    ] {
        assert!(
            SourceReader::open(&root, SourceOpenOptions::new(bad)).is_err(),
            "reader must reject {bad:?}"
        );
        assert!(
            TransferWriter::open(&root, WriterOpenOptions::new(bad)).is_err(),
            "writer must reject {bad:?}"
        );
    }

    // Hardlink rejection for single-link readers and Replace targets.
    let hardlinked = auth_dir.join("hardlinked.txt");
    if fs::hard_link(&inside, &hardlinked).is_ok() {
        let mut r_opts = SourceOpenOptions::new("hardlinked.txt");
        r_opts.require_single_link = true;
        assert!(matches!(
            SourceReader::open(&root, r_opts),
            Err(StreamError::PathRejected(_))
        ));

        let mut w = TransferWriter::open(&root, WriterOpenOptions::new("hardlinked.txt"))
            .expect("open writer");
        w.write_chunk(b"overwrite").expect("write");
        assert!(matches!(
            w.finish_and_publish(PublishMode::Replace),
            Err(StreamError::PathRejected(_))
        ));
        assert_eq!(fs::read(&inside).expect("inside untouched"), b"ok");
    }

    // Real OS symlink checks (file symlink, dir symlink, root symlink).
    let file_link = auth_dir.join("escape-file.txt");
    if try_create_file_symlink(&secret, &file_link) {
        assert!(matches!(
            SourceReader::open(&root, SourceOpenOptions::new("escape-file.txt")),
            Err(StreamError::PathRejected(_))
        ));
        let mut w = TransferWriter::open(&root, WriterOpenOptions::new("escape-file.txt"))
            .expect("open writer");
        w.write_chunk(b"clobber").expect("write");
        assert!(matches!(
            w.finish_and_publish(PublishMode::Replace),
            Err(StreamError::PathRejected(_))
        ));
        assert_eq!(fs::read(&secret).expect("secret untouched"), b"top-secret");
    }

    let dir_link = auth_dir.join("escape-dir");
    if try_create_dir_symlink(&outside_dir, &dir_link) {
        assert!(matches!(
            AuthorizedRoot::open(&dir_link),
            Err(StreamError::PathRejected(_))
        ));
        assert!(matches!(
            SourceReader::open(&root, SourceOpenOptions::new("escape-dir/secret.txt")),
            Err(StreamError::PathRejected(_))
        ));
        let mut w_opts = WriterOpenOptions::new("dropped.txt");
        w_opts.target_subdir = Some("escape-dir".to_string());
        assert!(matches!(
            TransferWriter::open(&root, w_opts),
            Err(StreamError::PathRejected(_))
        ));
    }
}

#[test]
fn registry_cleans_up_on_cancellation_timeout_and_generation_invalidation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = AuthorizedRoot::open(tmp.path()).expect("root");
    fs::write(tmp.path().join("src.bin"), b"source-bytes").expect("write src");

    let start = Instant::now();
    let mut reg = TransferStreamRegistry::new(RegistryConfig {
        max_active_streams: 8,
        max_streams_per_host: 4,
        idle_timeout: Duration::from_secs(30),
    });

    // Open streams across two generations of host-a and one stream on host-b.
    let ka_gen1 = TransferKey::new("host-a", 1, "w-old").expect("k1");
    let ka_gen2 = TransferKey::new("host-a", 2, "w-new").expect("k2");
    let kb_gen1 = TransferKey::new("host-b", 1, "r-other").expect("k3");

    reg.open_writer_at(
        ka_gen1.clone(),
        &root,
        WriterOpenOptions::new("old.bin"),
        start,
    )
    .expect("open old");
    reg.write_chunk_at(&ka_gen1, b"partial-old", start)
        .expect("write old");
    reg.open_writer_at(
        ka_gen2.clone(),
        &root,
        WriterOpenOptions::new("new.bin"),
        start,
    )
    .expect("open new");
    reg.write_chunk_at(&ka_gen2, b"partial-new", start)
        .expect("write new");
    reg.open_reader_at(
        kb_gen1.clone(),
        &root,
        SourceOpenOptions::new("src.bin"),
        start,
    )
    .expect("open reader");

    assert_eq!(count_part_files(tmp.path()), 2);
    assert_eq!(reg.active_counts(), (1, 2));

    // Invalidate stale generation 1 on host-a; generation 2 and host-b survive.
    let cleaned = reg.invalidate_host_generation("host-a", Some(2));
    assert_eq!(cleaned, 1);
    assert!(!reg.contains(&ka_gen1));
    assert!(reg.contains(&ka_gen2));
    assert!(reg.contains(&kb_gen1));
    assert_eq!(count_part_files(tmp.path()), 1);

    // Out-of-band cancellation handle stops subsequent writes and cleans up staging.
    let handle = reg.cancel_handle(&ka_gen2).expect("cancel handle");
    handle.store(true, std::sync::atomic::Ordering::Release);
    assert_eq!(
        reg.write_chunk_at(&ka_gen2, b"more", start + Duration::from_secs(1)),
        Err(StreamError::Cancelled)
    );
    assert!(!reg.contains(&ka_gen2));
    assert_eq!(count_part_files(tmp.path()), 0);

    // Sliding idle timeout cleans up abandoned streams deterministically.
    let kb_write = TransferKey::new("host-b", 1, "w-timeout").expect("k4");
    reg.open_writer_at(
        kb_write.clone(),
        &root,
        WriterOpenOptions::new("timeout.bin"),
        start + Duration::from_secs(5),
    )
    .expect("open timeout writer");
    assert_eq!(count_part_files(tmp.path()), 1);
    assert_eq!(reg.next_deadline(), Some(start + Duration::from_secs(30)));

    let expired_first = reg.expire_idle(start + Duration::from_secs(30));
    assert_eq!(expired_first, vec![kb_gen1.clone()]);
    assert!(reg.contains(&kb_write));

    let expired_second = reg.expire_idle(start + Duration::from_secs(35));
    assert_eq!(expired_second, vec![kb_write]);
    assert_eq!(reg.active_counts(), (0, 0));
    assert_eq!(count_part_files(tmp.path()), 0);
}

#[test]
fn swapped_staging_file_is_never_published_or_deleted() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = AuthorizedRoot::open(tmp.path()).expect("root");
    let mut writer =
        TransferWriter::open(&root, WriterOpenOptions::new("target.txt")).expect("open");
    writer.write_chunk(b"ours").expect("write");
    let staged = writer.part_path().to_path_buf();

    // Simulate external swap of the staging path before publish/abort.
    let moved_aside = tmp.path().join("moved-aside.tmp");
    fs::rename(&staged, &moved_aside).expect("move aside");
    fs::write(&staged, b"attacker-file").expect("plant replacement");

    assert_eq!(
        writer.finish_and_publish(PublishMode::CreateNew),
        Err(StreamError::Transfer(TransferError::RealpathMismatch))
    );
    assert_eq!(
        writer.abort(),
        Err(StreamError::Transfer(TransferError::RealpathMismatch))
    );
    drop(writer);

    assert!(!tmp.path().join("target.txt").exists());
    assert_eq!(
        fs::read(&staged).expect("swapped file untouched"),
        b"attacker-file"
    );
    assert_eq!(
        fs::read(&moved_aside).expect("original moved file intact"),
        b"ours"
    );
}

#[test]
fn protocol_validators_and_transfer_views_match_wire_schemas() {
    let valid_sha = sha256_hex(b"hello");
    let offer = parse_inbox_offer(&json!({
        "transferId": "drop_01-ok",
        "filename": "notes.txt",
        "sizeBytes": 5,
        "sha256": valid_sha.to_uppercase(),
        "mimeType": "text/plain",
    }))
    .expect("valid inbox offer");
    assert_eq!(offer.transfer_id, "drop_01-ok");
    assert_eq!(offer.sha256, valid_sha);

    assert!(
        parse_inbox_offer(&json!({
            "transferId": "../escape",
            "filename": "notes.txt",
            "sizeBytes": 5,
            "sha256": valid_sha,
        }))
        .is_err()
    );

    let offer_reply =
        parse_inbox_offer_reply(&json!({ "ok": true, "resumeOffset": 1024 })).expect("offer reply");
    assert_eq!(
        offer_reply,
        InboxOfferReply::Accepted {
            ok: true,
            resume_offset: 1024
        }
    );

    let done_reply = parse_inbox_complete_reply(&json!({
        "done": true,
        "savedName": "notes (1).txt",
        "bytesWritten": 5,
        "sha256": valid_sha,
    }))
    .expect("complete reply");
    assert_eq!(
        done_reply,
        InboxCompleteReply::Done {
            done: true,
            saved_name: "notes (1).txt".to_string(),
            bytes_written: 5,
            sha256: valid_sha.clone(),
        }
    );

    let push_ack =
        parse_push_file_ack(&json!({ "ok": true, "resumeOffset": 0 })).expect("push ack");
    assert_eq!(push_ack.resume_offset, 0);

    let push_done = parse_push_file_done(&json!({
        "done": true,
        "savedPath": "/inbox/notes.txt",
        "savedName": "notes.txt",
        "bytesWritten": 5,
        "sha256": valid_sha,
    }))
    .expect("push done");
    assert_eq!(push_done.saved_name, "notes.txt");

    // HostTransferView omits directory outside Stage/Save phases.
    let running = HostTransferView::new(
        "ticket-1".to_string(),
        HostTransferPhase::Running,
        128,
        Some(512),
        Some("/tmp/staging".to_string()),
    );
    let running_json = serde_json::to_value(&running).expect("serialize running");
    assert_eq!(running_json["kind"], "transfer");
    assert_eq!(running_json["phase"], "running");
    assert!(running_json.get("directory").is_none());

    let staged = HostTransferView::new(
        "ticket-1".to_string(),
        HostTransferPhase::Stage,
        0,
        Some(512),
        Some("/tmp/staging".to_string()),
    );
    let staged_json = serde_json::to_value(&staged).expect("serialize stage");
    assert_eq!(staged_json["directory"], "/tmp/staging");

    // FileTransferMeta validation for pull-file and push-file.
    let push_meta = parse_file_transfer_meta(&json!({
        "op": "push-file",
        "transferId": "push-1",
        "filename": "report.pdf",
        "sizeBytes": 128,
        "sha256": valid_sha,
        "overwrite": "rename",
    }))
    .expect("push meta");
    assert!(matches!(push_meta, FileTransferMeta::PushFile(_)));

    assert!(
        parse_file_transfer_meta(&json!({
            "op": "push-file",
            "filename": "../evil.txt",
            "sizeBytes": 1,
        }))
        .is_err()
    );

    // Key validation rejects empty host, zero generation, and traversal transfer ids.
    assert!(TransferKey::new("", 1, "tx-1").is_err());
    assert!(TransferKey::new("host-1", 0, "tx-1").is_err());
    assert!(TransferKey::new("host-1", 1, "../bad").is_err());
}

#[test]
fn registry_enforces_duplicate_keys_capacity_and_creates_confined_subdirs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = AuthorizedRoot::open(tmp.path()).expect("root");
    let now = Instant::now();

    let mut reg = TransferStreamRegistry::new(RegistryConfig {
        max_active_streams: 2,
        max_streams_per_host: 1,
        idle_timeout: Duration::from_secs(10),
    });

    let k1 = TransferKey::new("host-1", 1, "tx-sub").expect("k1");
    let mut sub_opts = WriterOpenOptions::new("nested.txt");
    sub_opts.target_subdir = Some("a/b".to_string());
    sub_opts.create_subdir = true;
    reg.open_writer_at(k1.clone(), &root, sub_opts, now)
        .expect("open nested writer");

    // Duplicate key rejected.
    assert!(matches!(
        reg.open_writer_at(k1.clone(), &root, WriterOpenOptions::new("dup.txt"), now),
        Err(StreamError::Conflict(_))
    ));

    // Per-host capacity rejected.
    let k1_second = TransferKey::new("host-1", 1, "tx-second").expect("k1_second");
    assert_eq!(
        reg.open_writer_at(k1_second, &root, WriterOpenOptions::new("b.txt"), now),
        Err(StreamError::CapacityExceeded)
    );

    // Different host allowed up to global cap.
    let k2 = TransferKey::new("host-2", 1, "tx-2").expect("k2");
    reg.open_writer_at(k2.clone(), &root, WriterOpenOptions::new("two.txt"), now)
        .expect("open host-2 writer");

    // Global capacity rejected.
    let k3 = TransferKey::new("host-3", 1, "tx-3").expect("k3");
    assert_eq!(
        reg.open_writer_at(k3, &root, WriterOpenOptions::new("three.txt"), now),
        Err(StreamError::CapacityExceeded)
    );

    // On-access idle timeout removes expired writer and cleans up temp file.
    assert_eq!(
        reg.write_chunk_at(&k2, b"late", now + Duration::from_secs(10)),
        Err(StreamError::TimedOut)
    );
    assert!(!reg.contains(&k2));
    assert_eq!(count_part_files(tmp.path()), 0);

    // Nested writer finishes and publishes strictly inside a/b.
    reg.write_chunk_at(&k1, b"nested-body", now + Duration::from_secs(1))
        .expect("write nested");
    let out = reg
        .finish_writer_at(&k1, PublishMode::CreateNew, now + Duration::from_secs(1))
        .expect("publish nested");
    assert_eq!(out.saved_name, "nested.txt");
    assert_eq!(
        fs::read(tmp.path().join("a").join("b").join("nested.txt")).expect("read nested"),
        b"nested-body"
    );
}
