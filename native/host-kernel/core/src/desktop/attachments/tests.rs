use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

const JPEG_HEADER: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00,
];

const ANIMATED_GIF_2F: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44,
    0x01, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01,
    0x00, 0x3b,
];

const NOW: u64 = 1_750_000_000_000;

fn canonical_plain(path: &Path) -> PathBuf {
    let c = fs::canonicalize(path).unwrap();
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
    }
    #[cfg(not(windows))]
    {
        c
    }
}

fn setup_dirs() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("project");
    let other = tmp.path().join("other");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(project.join("docs")).unwrap();
    fs::create_dir_all(&other).unwrap();
    let profile = canonical_plain(&profile);
    let project = canonical_plain(&project);
    let other = canonical_plain(&other);
    (tmp, profile, project, other)
}

fn file_snapshot(path: &Path) -> (u64, u64) {
    let meta = fs::metadata(path).unwrap();
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    (meta.len(), mtime)
}

#[test]
fn parse_selection_and_attachments_enforce_exact_wire_schema() {
    let png_b64 = BASE64_STANDARD.encode(PNG_1X1);
    let thumb = format!("data:image/png;base64,{png_b64}");

    // Valid selections across all 7 kinds.
    let valid = json!([
        { "kind": "local", "localPath": "/tmp/a.txt", "size": 10, "modified": 100 },
        { "kind": "local", "localPath": "/tmp/dir", "size": null, "modified": 100 },
        { "kind": "localImage", "localPath": "/tmp/a.png", "size": 10, "modified": 100, "thumb": thumb },
        { "kind": "file", "path": "src/a.ts", "size": 5, "modified": 200 },
        { "kind": "file", "path": "src/remote.ts" },
        { "kind": "image", "path": "a.png", "size": 5, "modified": 200, "thumb": thumb },
        { "kind": "folder", "path": "docs" },
        { "kind": "copy", "name": "notes.txt", "data": BASE64_STANDARD.encode(b"hello") },
        { "kind": "picture", "name": "shot.png", "data": png_b64, "thumb": thumb }
    ]);
    assert_eq!(parse_attachments(&valid).unwrap().len(), 9);

    // Reject empty, >ATTACHMENT_LIMIT, extra fields, client IDs, invalid thumbs, bad types.
    assert_eq!(parse_attachments(&json!([])), Err("invalid_request"));
    let over: Vec<Value> = (0..=ATTACHMENT_LIMIT)
        .map(|_| json!({ "kind": "folder", "path": "docs" }))
        .collect();
    assert_eq!(
        parse_attachments(&Value::Array(over)),
        Err("invalid_request")
    );

    for bad in [
        json!(null),
        json!({ "kind": "attachment", "id": "guessed" }),
        json!({ "kind": "folder", "path": "docs", "id": "guessed" }),
        json!({ "kind": "file", "path": "a.txt", "size": 5 }),
        json!({ "kind": "file", "path": "a.txt", "size": -1, "modified": 0 }),
        json!({ "kind": "file", "path": "a.txt", "size": 1, "modified": 0.5 }),
        json!({ "kind": "localImage", "localPath": "/tmp/a.png", "size": null, "modified": 1 }),
        json!({ "kind": "copy", "name": "../escape", "data": png_b64 }),
        json!({ "kind": "copy", "name": "a.txt", "data": png_b64, "thumb": thumb }),
        json!({ "kind": "picture", "name": "a.png", "data": png_b64, "thumb": "javascript:alert(1)" }),
        json!({ "kind": "picture", "name": "a.png", "data": png_b64, "thumb": "data:image/svg+xml;base64,PHN2Zz4=" }),
        json!({ "kind": "picture", "name": "a.png", "data": png_b64, "mimeType": "image/png" }),
    ] {
        assert_eq!(parse_selection(&bad), Err("invalid_request"), "bad={bad}");
    }
}

#[test]
fn parse_terminal_refs_validates_bounds_and_control_chars() {
    let ok = parse_terminal_refs(&json!([
        { "terminalId": "term-1", "name": "pnpm dev" }
    ]))
    .unwrap();
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].terminal_id, "term-1");

    for bad in [
        json!([]),
        json!([{ "terminalId": "", "name": "zsh" }]),
        json!([{ "terminalId": "t1", "name": "n".repeat(257) }]),
        json!([{ "terminalId": "t1", "name": "zsh", "extra": true }]),
        json!([{ "terminalId": "t1\n", "name": "zsh" }]),
    ] {
        assert_eq!(parse_terminal_refs(&bad), Err("invalid_request"));
    }
}

#[test]
fn stage_read_update_held_remove_and_animated_gif_preservation() {
    let (_tmp, profile, project, _other) = setup_dirs();
    let png_b64 = BASE64_STANDARD.encode(PNG_1X1);
    let gif_b64 = BASE64_STANDARD.encode(ANIMATED_GIF_2F);
    let thumb_url = format!("data:image/png;base64,{png_b64}");

    // 1. Stage picture with thumb.
    let staged_pic = handle_stage(
        &profile,
        &json!({
            "kind": "picture",
            "name": "capture.png",
            "data": png_b64,
            "thumb": thumb_url,
        }),
        || Ok(project.to_string_lossy().into_owned()),
        NOW,
    )
    .unwrap();
    let pic_id = staged_pic["id"].as_str().unwrap().to_owned();
    assert_eq!(staged_pic["type"], "image");
    assert_eq!(staged_pic["mimeType"], "image/png");
    assert_eq!(staged_pic["thumb"], thumb_url);
    assert!(staged_pic.get("animated").is_none());

    // 2. Stage animated GIF picture.
    let staged_gif = handle_stage(
        &profile,
        &json!({
            "kind": "picture",
            "name": "loop.gif",
            "data": gif_b64,
        }),
        || Ok(project.to_string_lossy().into_owned()),
        NOW,
    )
    .unwrap();
    let gif_id = staged_gif["id"].as_str().unwrap().to_owned();
    assert_eq!(staged_gif["type"], "image");
    assert_eq!(staged_gif["mimeType"], "image/gif");
    assert_eq!(staged_gif["animated"], true);

    // Read animated GIF preserves animated: true.
    let read_gif = handle_read(&profile, &json!(gif_id), NOW).unwrap();
    assert_eq!(read_gif["kind"], "image");
    assert_eq!(read_gif["mimeType"], "image/gif");
    assert_eq!(read_gif["animated"], true);
    assert_eq!(read_gif["data"], gif_b64);

    // Update animated GIF updates thumb but NEVER replaces GIF bytes with flattened JPEG.
    let updated_gif = handle_update(
        &profile,
        &json!(gif_id),
        &json!(thumb_url),
        Some(&json!({
            "mimeType": "image/jpeg",
            "dataBase64": BASE64_STANDARD.encode(JPEG_HEADER),
        })),
        NOW,
    )
    .unwrap();
    assert_eq!(updated_gif["thumb"], thumb_url);
    assert_eq!(updated_gif["mimeType"], "image/gif");
    assert_eq!(updated_gif["size"], ANIMATED_GIF_2F.len() as u64);
    assert_eq!(updated_gif["animated"], true);

    // 3. Update static PNG with scaled JPEG replaces bytes and cleans up old unheld blob.
    let old_hash_file = profile
        .join("attachments")
        .join(format!("{}.png", store::sha256_hex(PNG_1X1)));
    assert!(old_hash_file.is_file());
    let updated_pic = handle_update(
        &profile,
        &json!(pic_id),
        &json!(thumb_url),
        Some(&json!({
            "mimeType": "image/jpeg",
            "dataBase64": BASE64_STANDARD.encode(JPEG_HEADER),
        })),
        NOW,
    )
    .unwrap();
    assert_eq!(updated_pic["mimeType"], "image/jpeg");
    assert_eq!(updated_pic["size"], JPEG_HEADER.len() as u64);
    assert!(!old_hash_file.exists());

    // Reject invalid thumb & mismatched scaled MIME.
    assert_eq!(
        handle_update(
            &profile,
            &json!(pic_id),
            &json!("javascript:alert(1)"),
            None,
            NOW,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        handle_update(
            &profile,
            &json!(pic_id),
            &Value::Null,
            Some(&json!({
                "mimeType": "image/jpeg",
                "dataBase64": png_b64,
            })),
            NOW,
        ),
        Err("invalid_request")
    );

    // 4. Held deduplicates, returns live IDs, and renews TTL.
    let held = handle_held(
        &profile,
        &json!([pic_id, gif_id, "missing", pic_id]),
        NOW + 1_000,
    )
    .unwrap();
    assert_eq!(held, json!({ "ids": [pic_id, gif_id] }));
    assert_eq!(
        handle_held(&profile, &json!(["../bad"]), NOW),
        Err("invalid_request")
    );

    // 5. Remove deletes record & blob; second remove returns not_found.
    assert_eq!(
        handle_remove(&profile, &json!(pic_id), NOW).unwrap(),
        json!({ "id": pic_id, "removed": true })
    );
    assert_eq!(
        handle_remove(&profile, &json!(pic_id), NOW),
        Err("not_found")
    );
    assert_eq!(
        handle_held(&profile, &json!([pic_id, gif_id]), NOW).unwrap(),
        json!({ "ids": [gif_id] })
    );
}

#[test]
fn read_handles_over_4mb_images_text_secret_redaction_and_binary() {
    let (_tmp, profile, _project, _other) = setup_dirs();
    let mut store = Store::load(&profile, NOW).unwrap();

    // >4 MiB PNG remains readable as `kind: "image"` (up to 10 MiB) for client downscaling.
    let mut large_png = PNG_1X1.to_vec();
    large_png.resize(4_200_000, 0);
    let large_rec = store
        .add_saved_bytes("retina.png".into(), "image/png", &large_png, None, NOW)
        .unwrap();

    // Text record containing a secret is redacted on read.
    let secret = b"token = ghp_123456789012345678901234567890123456";
    let txt_rec = store
        .add_saved_bytes("snippet.txt".into(), "text/plain", secret, None, NOW)
        .unwrap();
    assert_eq!(txt_rec.kind, AttachmentType::Text);
    assert!(
        txt_rec
            .thumb
            .as_deref()
            .unwrap()
            .starts_with("data:text/plain;charset=utf-8;lines=1,")
    );

    // Binary record returns `kind: "binary"`.
    let bin = [0x00, 0x01, 0x02, 0x03, 0xff];
    let bin_rec = store
        .add_saved_bytes(
            "blob.bin".into(),
            "application/octet-stream",
            &bin,
            None,
            NOW,
        )
        .unwrap();

    let read_large = handle_read(&profile, &json!(large_rec.id), NOW).unwrap();
    assert_eq!(read_large["kind"], "image");
    assert_eq!(read_large["size"], 4_200_000);

    let read_txt = handle_read(&profile, &json!(txt_rec.id), NOW).unwrap();
    assert_eq!(read_txt["kind"], "text");
    assert_eq!(read_txt["redacted"], true);
    assert!(
        !read_txt["text"]
            .as_str()
            .unwrap()
            .contains("ghp_1234567890")
    );

    let read_bin = handle_read(&profile, &json!(bin_rec.id), NOW).unwrap();
    assert_eq!(read_bin["kind"], "binary");
    assert_eq!(read_bin["mimeType"], "application/octet-stream");
    assert_eq!(read_bin["size"], 5);
}

#[test]
fn copy_and_local_reject_secrets_sensitive_paths_and_keep_batch_atomic() {
    let (_tmp, profile, project, other) = setup_dirs();

    let note = project.join("read me.txt");
    let photo = project.join("photo.png");
    let fake_png = project.join("fake.png");
    let env_file = project.join(".env");
    let outside_secret = other.join("private.txt");
    let outside_movie = other.join("movie.MP4");
    fs::write(&note, "ordinary project notes").unwrap();
    fs::write(&photo, PNG_1X1).unwrap();
    fs::write(&fake_png, "not an image").unwrap();
    fs::write(&env_file, "SECRET=1").unwrap();
    fs::write(&outside_secret, "ghp_123456789012345678901234567890123456").unwrap();
    let f = fs::File::create(&outside_movie).unwrap();
    f.set_len(22 * 1024 * 1024).unwrap();
    drop(f);

    let (note_sz, note_mt) = file_snapshot(&note);
    let (photo_sz, photo_mt) = file_snapshot(&photo);
    let (fake_sz, fake_mt) = file_snapshot(&fake_png);
    let (env_sz, env_mt) = file_snapshot(&env_file);
    let (sec_sz, sec_mt) = file_snapshot(&outside_secret);
    let (mov_sz, mov_mt) = file_snapshot(&outside_movie);

    // Pasted copy with secret text is blocked.
    assert_eq!(
        handle_stage(
            &profile,
            &json!({
                "kind": "copy",
                "name": "paste.txt",
                "data": BASE64_STANDARD.encode(b"ghp_123456789012345678901234567890123456"),
            }),
            || Ok(project.to_string_lossy().into_owned()),
            NOW,
        ),
        Err("operation_restricted")
    );

    // Local file with secret text is blocked.
    assert_eq!(
        handle_stage(
            &profile,
            &json!({
                "kind": "local",
                "localPath": outside_secret,
                "size": sec_sz,
                "modified": sec_mt,
            }),
            || Err("operation_restricted"),
            NOW,
        ),
        Err("operation_restricted")
    );

    // Fake image fails with invalid_path; real PNG staged as `file` also fails with invalid_path.
    assert_eq!(
        handle_stage(
            &profile,
            &json!({ "kind": "image", "path": "fake.png", "size": fake_sz, "modified": fake_mt }),
            || Ok(project.to_string_lossy().into_owned()),
            NOW,
        ),
        Err("invalid_path")
    );
    assert_eq!(
        handle_stage(
            &profile,
            &json!({ "kind": "file", "path": "photo.png", "size": photo_sz, "modified": photo_mt }),
            || Ok(project.to_string_lossy().into_owned()),
            NOW,
        ),
        Err("invalid_path")
    );

    // Batch atomicity: valid first selection + sensitive `.env` second leaves zero stored records.
    let batch = parse_attachments(&json!([
        { "kind": "file", "path": "read me.txt", "size": note_sz, "modified": note_mt },
        { "kind": "file", "path": ".env", "size": env_sz, "modified": env_mt },
    ]))
    .unwrap();
    assert_eq!(
        stage_batch(
            &profile,
            &batch,
            || Ok(project.to_string_lossy().into_owned()),
            0,
            NOW,
        ),
        Err("operation_restricted")
    );
    assert!(!profile.join("state").join("attachments.json").exists());

    // Large external disk file (>20 MiB) stays on disk with hash=null and video/mp4 MIME.
    let staged_movie = handle_stage(
        &profile,
        &json!({
            "kind": "local",
            "localPath": outside_movie,
            "size": mov_sz,
            "modified": mov_mt,
        }),
        || Err("operation_restricted"),
        NOW,
    )
    .unwrap();
    assert_eq!(staged_movie["type"], "file");
    assert_eq!(staged_movie["mimeType"], "video/mp4");
    assert_eq!(staged_movie["size"], mov_sz);
    let movie_id = staged_movie["id"].as_str().unwrap();
    // Disk-backed file has no saved blob, so `read` rejects with invalid_request.
    assert_eq!(
        handle_read(&profile, &json!(movie_id), NOW),
        Err("invalid_request")
    );
    // Turn/draft helper resolves it to the original disk path.
    let resolved = resolve_stored_attachment(&profile, movie_id, NOW).unwrap();
    assert!(!resolved.is_saved_blob);
    assert_eq!(resolved.file_path, outside_movie);
}

#[test]
fn store_preserves_ttl_pruning_sent_dir_and_shared_blobs() {
    let (_tmp, profile, _project, _other) = setup_dirs();
    let sent_dir = profile.join("attachments").join("sent");
    fs::create_dir_all(&sent_dir).unwrap();
    let sent_copy = sent_dir.join("keep.png");
    fs::write(&sent_copy, PNG_1X1).unwrap();

    // Stage two copies of the same PNG so both records share one content-addressed blob.
    let png_b64 = BASE64_STANDARD.encode(PNG_1X1);
    let r1 = handle_stage(
        &profile,
        &json!({ "kind": "picture", "name": "a.png", "data": png_b64 }),
        || Err("operation_restricted"),
        NOW,
    )
    .unwrap();
    let r2 = handle_stage(
        &profile,
        &json!({ "kind": "picture", "name": "b.png", "data": png_b64 }),
        || Err("operation_restricted"),
        NOW,
    )
    .unwrap();
    let id1 = r1["id"].as_str().unwrap().to_owned();
    let id2 = r2["id"].as_str().unwrap().to_owned();
    let blob = profile
        .join("attachments")
        .join(format!("{}.png", store::sha256_hex(PNG_1X1)));
    assert!(blob.is_file());

    // Removing the first record keeps the shared blob alive for the second.
    handle_remove(&profile, &json!(id1), NOW).unwrap();
    assert!(blob.is_file());

    // Renewing TTL on id2 keeps it alive past 30 days from addedAt.
    let half_ttl = NOW + ATTACHMENT_MAX_AGE_MS / 2;
    assert_eq!(
        handle_held(&profile, &json!([id2]), half_ttl).unwrap(),
        json!({ "ids": [id2] })
    );
    let after_initial_ttl = NOW + ATTACHMENT_MAX_AGE_MS + 10_000;
    assert_eq!(
        handle_held(&profile, &json!([id2]), after_initial_ttl).unwrap(),
        json!({ "ids": [id2] })
    );

    // Past 30 days from last heldAt, load prunes the expired record and orphan blob,
    // while leaving `attachments/sent/` untouched.
    let far_future = after_initial_ttl + ATTACHMENT_MAX_AGE_MS + 10_000;
    assert_eq!(
        handle_held(&profile, &json!([id2]), far_future).unwrap(),
        json!({ "ids": [] })
    );
    assert!(!blob.exists());
    assert!(sent_copy.is_file());
}

#[test]
fn text_thumb_and_prompt_share_match_shared_rules() {
    assert_eq!(line_count(""), 0);
    assert_eq!(line_count("a\nb\n"), 2);
    assert_eq!(line_count("a\r\nb\rc"), 3);
    assert_eq!(
        text_thumb("hello world\nline 2\nline 3\nline 4"),
        "data:text/plain;charset=utf-8;lines=4,hello%20world%0Aline%202%0Aline%203"
    );
    assert_eq!(
        prompt_share("image", Some("image/png"), Some(300), false),
        400
    );
    assert_eq!(prompt_share("image", Some("image/gif"), Some(300), true), 0);
    assert_eq!(
        prompt_share("text", Some("text/plain"), Some(100), false),
        100
    );
    assert_eq!(
        prompt_share("file", Some("application/pdf"), Some(100), false),
        0
    );
    assert_eq!(
        prompt_share("file", Some("text/markdown"), Some(100), false),
        100
    );
}

#[test]
fn protects_attachments_owned_by_recovery_queued_sent_and_shared_drafts() {
    let (_tmp, profile, _project, _other) = setup_dirs();
    let state_dir = profile.join("state");
    let sent_dir = profile.join("attachments").join("sent");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&sent_dir).unwrap();

    // Helper to stage distinct text blobs so each record owns its own file on disk.
    let stage_copy = |name: &str, body: &[u8]| -> (String, PathBuf, String) {
        let staged = handle_stage(
            &profile,
            &json!({
                "kind": "copy",
                "name": name,
                "data": BASE64_STANDARD.encode(body),
            }),
            || Err("operation_restricted"),
            NOW,
        )
        .unwrap();
        let id = staged["id"].as_str().unwrap().to_owned();
        let hash = store::sha256_hex(body);
        let blob = profile.join("attachments").join(format!("{hash}.txt"));
        assert!(blob.is_file());
        (id, blob, hash)
    };

    let (id_recovery, blob_recovery, hash_recovery) =
        stage_copy("rec.txt", b"owned by recovery draft");
    let (id_queued, blob_queued, _hash_queued) = stage_copy("queue.txt", b"owned by queued turn");
    let (id_shared, blob_shared, _hash_shared) = stage_copy("shared.txt", b"shared across drafts");
    let (id_orphan, blob_orphan, _hash_orphan) = stage_copy("orphan.txt", b"unreferenced orphan");

    let sent_copy = sent_dir.join(format!("{hash_recovery}.txt"));
    fs::write(&sent_copy, b"sent durable copy").unwrap();

    // 1. Recovery draft in `state/returned.json` owns `id_recovery`.
    fs::write(
        state_dir.join("returned.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "messages": [{
                "sessionId": "s1",
                "at": NOW,
                "content": [{
                    "type": "ref",
                    "ref": {
                        "kind": "attachment",
                        "attachment": {
                            "id": id_recovery,
                            "type": "text",
                            "name": "rec.txt",
                            "blob": hash_recovery,
                            "uri": format!("file:///profile/attachments/sent/{hash_recovery}.txt"),
                        }
                    }
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 2. Queued turn in `state/sessions.json` owns `id_queued`.
    fs::write(
        state_dir.join("sessions.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "sessions": [{
                "id": "s1",
                "queue": [{
                    "content": [{
                        "type": "ref",
                        "ref": {
                            "kind": "attachment",
                            "attachment": { "id": id_queued, "type": "text", "name": "queue.txt" }
                        }
                    }]
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 3. Two persisted drafts in `composer-drafts.json` both reference `id_shared`.
    fs::write(
        profile.join("composer-drafts.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "sessions": {
                "s1": {
                    "draft": null,
                    "stash": [],
                    "attachments": [{ "id": id_shared, "type": "text", "name": "shared.txt" }],
                    "updatedAt": NOW,
                },
                "s2": {
                    "draft": null,
                    "stash": [],
                    "attachments": [{ "id": id_shared, "type": "text", "name": "shared.txt" }],
                    "updatedAt": NOW,
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Explicit remove and unreferenced release protect recovery, queued, and shared drafts.
    handle_remove(&profile, &json!(id_recovery), NOW).unwrap();
    handle_remove(&profile, &json!(id_queued), NOW).unwrap();
    handle_remove(&profile, &json!(id_shared), NOW).unwrap();
    release_unreferenced_attachments(
        &profile,
        &[id_recovery.clone(), id_queued.clone(), id_shared.clone()],
        NOW,
    )
    .unwrap();
    assert!(blob_recovery.is_file());
    assert!(blob_queued.is_file());
    assert!(blob_shared.is_file());
    assert!(sent_copy.is_file());
    assert_eq!(
        handle_held(&profile, &json!([id_recovery, id_queued, id_shared]), NOW,).unwrap(),
        json!({ "ids": [id_recovery, id_queued, id_shared] })
    );

    // Unreferenced orphan is cleanly released and unlinked.
    release_unreferenced_attachments(&profile, std::slice::from_ref(&id_orphan), NOW).unwrap();
    assert!(!blob_orphan.exists());
    assert_eq!(
        handle_held(&profile, &json!([id_orphan]), NOW).unwrap(),
        json!({ "ids": [] })
    );

    // Even far past 30-day TTL, protected records and blobs survive load pruning.
    let far_future = NOW + ATTACHMENT_MAX_AGE_MS * 3;
    assert_eq!(
        handle_held(
            &profile,
            &json!([id_recovery, id_queued, id_shared]),
            far_future,
        )
        .unwrap(),
        json!({ "ids": [id_recovery, id_queued, id_shared] })
    );
    assert!(blob_recovery.is_file());
    assert!(blob_queued.is_file());
    assert!(blob_shared.is_file());
    assert!(sent_copy.is_file());

    // Corrupt `state/returned.json` fails safe: never expires or unlinks blobs.
    let (id_fresh, blob_fresh, _) = stage_copy("fresh.txt", b"safe on corrupt state");
    fs::write(state_dir.join("returned.json"), b"{corrupt").unwrap();
    release_unreferenced_attachments(&profile, std::slice::from_ref(&id_fresh), far_future)
        .unwrap();
    assert!(blob_fresh.is_file());
    assert_eq!(
        handle_held(
            &profile,
            &json!([id_fresh]),
            far_future + ATTACHMENT_MAX_AGE_MS * 2
        )
        .unwrap(),
        json!({ "ids": [id_fresh] })
    );

    // `renew_held_if_present` never creates `state/attachments.json` on an empty profile.
    let empty_tmp = tempfile::tempdir().unwrap();
    renew_held_if_present(empty_tmp.path(), &["att-none".to_owned()], NOW).unwrap();
    assert!(
        !empty_tmp
            .path()
            .join("state")
            .join("attachments.json")
            .exists()
    );
}

#[test]
fn stages_multibyte_utf8_attachment_names_and_rejects_git_short_aliases() {
    let (_tmp, profile, project, _other) = setup_dirs();
    let png_b64 = BASE64_STANDARD.encode(PNG_1X1);

    let staged = handle_stage(
        &profile,
        &json!({
            "kind": "picture",
            "name": "图片 1.png",
            "data": png_b64,
        }),
        || Ok(project.to_string_lossy().into_owned()),
        NOW,
    )
    .unwrap();
    assert_eq!(staged["type"], "image");
    assert_eq!(staged["name"], "图片 1.png");

    assert_eq!(safe_name("图片/截图 1.png"), Ok(()));
    assert_eq!(safe_name("GIT~1"), Err("operation_restricted"));
    assert_eq!(safe_name("git~42"), Err("operation_restricted"));
    let _ = selection::normalize_canonical_path(PathBuf::from(r"\\?\图片\a.png"));
}
