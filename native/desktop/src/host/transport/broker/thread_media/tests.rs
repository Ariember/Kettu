use super::*;
use crate::base64::{decode_base64, encode_base64};
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

fn clean_canonical(dir: &Path) -> PathBuf {
    let real = fs::canonicalize(dir).unwrap();
    #[cfg(windows)]
    {
        let s = real.to_string_lossy();
        PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
    }
    #[cfg(not(windows))]
    {
        real
    }
}

fn setup_fixture(tmp: &Path, sessions_json: Value) -> (PathBuf, PathBuf, Local, Resume) {
    let profile = tmp.join("profile");
    let project = tmp.join("project");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(project.join("assets")).unwrap();
    let profile = clean_canonical(&profile);
    let project = clean_canonical(&project);

    let local = Local::load(Target::Live { zh: false }, &profile).unwrap();

    fs::create_dir_all(profile.join("state")).unwrap();
    fs::write(
        profile.join("state").join("sessions.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "sessions": sessions_json,
        }))
        .unwrap(),
    )
    .unwrap();

    let catalog = json!({
        "projects": [{ "path": project, "handle": "p1", "name": "project", "missing": false }],
        "sessions": [
            { "id": "sess-1", "handle": "s1", "projectPath": project, "archivedAt": null, "scratch": false },
            { "id": "sess-other", "handle": "s2", "projectPath": project, "archivedAt": null, "scratch": false },
            { "id": "sess-scratch", "handle": "s3", "projectPath": "", "archivedAt": null, "scratch": true },
            { "id": "sess-wt", "handle": "s4", "projectPath": project, "archivedAt": null, "scratch": false },
            { "id": "sess-wt-bad", "handle": "s5", "projectPath": project, "archivedAt": null, "scratch": false },
            { "id": "sess-archived", "handle": "s6", "projectPath": project, "archivedAt": 1000, "scratch": false }
        ]
    });
    let mut resume = Resume::new(Some(&catalog));
    resume.rows.insert(
        "1".into(),
        json!({ "op": "open", "session": "sess-1", "epoch": 7 }),
    );
    resume.rows.insert(
        "2".into(),
        json!({ "op": "open", "session": "sess-scratch", "epoch": 3 }),
    );
    resume.rows.insert(
        "3".into(),
        json!({ "op": "open", "session": "sess-wt", "epoch": 4 }),
    );
    resume.rows.insert(
        "4".into(),
        json!({ "op": "open", "session": "sess-wt-bad", "epoch": 5 }),
    );
    resume.rows.insert(
        "5".into(),
        json!({ "op": "open", "session": "sess-archived", "epoch": 6 }),
    );

    (profile, project, local, resume)
}

fn default_sessions(project: &Path, wt_root: &Path, wt_cwd: &Path) -> Value {
    json!([
        {
            "id": "sess-1",
            "agentId": "codex",
            "acpSessionId": "acp-1",
            "projectPath": project,
            "parentId": null,
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "archivedAt": null
        },
        {
            "id": "sess-other",
            "agentId": "codex",
            "acpSessionId": "acp-2",
            "projectPath": project,
            "parentId": null,
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "archivedAt": null
        },
        {
            "id": "sess-scratch",
            "agentId": "codex",
            "acpSessionId": "acp-3",
            "projectPath": "",
            "scratch": true,
            "parentId": null,
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "archivedAt": null
        },
        {
            "id": "sess-wt",
            "agentId": "codex",
            "acpSessionId": "acp-4",
            "projectPath": project,
            "worktree": {
                "state": "ready",
                "path": wt_root,
                "cwd": wt_cwd,
                "branch": "feat/images"
            },
            "parentId": null,
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "archivedAt": null
        },
        {
            "id": "sess-wt-bad",
            "agentId": "codex",
            "acpSessionId": "acp-5",
            "projectPath": project,
            "worktree": {
                "state": "creating",
                "path": wt_root,
                "branch": "feat/pending"
            },
            "parentId": null,
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "archivedAt": null
        },
        {
            "id": "sess-archived",
            "agentId": "codex",
            "acpSessionId": "acp-6",
            "projectPath": project,
            "parentId": null,
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "archivedAt": 3000
        }
    ])
}

fn call_media(
    local: &mut Local,
    profile: &Path,
    resume: &Resume,
    id: usize,
    token: u32,
    source: Source,
) -> ResultOf<(Option<u32>, u32, MediaResult)> {
    let cmd = CommandLine {
        v: VERSION,
        id,
        request: Request::ThreadMedia { token, source },
    };
    let mut replies = local.thread_media(profile, resume, &cmd)?;
    assert_eq!(replies.len(), 1);
    let reply = replies.pop().unwrap();
    assert_eq!(reply.v, VERSION);
    match reply.update {
        Update::ThreadMedia {
            id: got_id,
            epoch,
            token: got_token,
            result,
        } => {
            assert_eq!(got_id, id);
            Ok((epoch, got_token, result))
        }
        _ => panic!("expected Update::ThreadMedia"),
    }
}

#[test]
fn rejects_invalid_tokens_sources_and_unbound_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let wt_root = tmp.path().join("wt");
    let wt_cwd = wt_root.join("sub");
    fs::create_dir_all(&wt_cwd).unwrap();
    let project_stub = tmp.path().join("project");
    fs::create_dir_all(&project_stub).unwrap();
    let (profile, project, mut local, mut resume) = setup_fixture(
        tmp.path(),
        default_sessions(&project_stub, &wt_root, &wt_cwd),
    );
    let _ = project;

    let err_wrong_op = local.thread_media(
        &profile,
        &resume,
        &CommandLine {
            v: VERSION,
            id: 1,
            request: Request::Page,
        },
    );
    assert_eq!(err_wrong_op.err(), Some("invalid_request"));

    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            1,
            0,
            Source::File {
                path: "a.png".into()
            }
        )
        .err(),
        Some("invalid_token")
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            MAX_SESSION_INDEX + 1,
            1,
            Source::File {
                path: "a.png".into()
            }
        )
        .err(),
        Some("invalid_session_id")
    );
    assert_eq!(
        call_media(&mut local, &profile, &resume, 1, 2, Source::Thumb).err(),
        Some("invalid_request")
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            1,
            3,
            Source::Blob {
                hash: "NOT-HEX".into()
            }
        )
        .err(),
        Some("invalid_request")
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            1,
            4,
            Source::File {
                path: "  \t ".into()
            }
        )
        .err(),
        Some("invalid_request")
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            1,
            5,
            Source::File {
                path: "bad\0.png".into()
            }
        )
        .err(),
        Some("invalid_request")
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            1,
            6,
            Source::Entry {
                entry: "e:1".into(),
                index: MAX_ENTRY_IMAGE_INDEX + 1
            }
        )
        .err(),
        Some("invalid_request")
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            99,
            7,
            Source::File {
                path: "a.png".into()
            }
        )
        .err(),
        Some("session_not_started")
    );

    // Duplicate open binding for the same session is rejected.
    resume.rows.insert(
        "10".into(),
        json!({ "op": "open", "session": "sess-1", "epoch": 1 }),
    );
    assert_eq!(
        call_media(
            &mut local,
            &profile,
            &resume,
            1,
            8,
            Source::File {
                path: "a.png".into()
            }
        )
        .err(),
        Some("session_not_started")
    );
}

#[test]
fn reads_scoped_project_files_and_forbids_escapes_network_and_bad_worktrees() {
    let tmp = tempfile::tempdir().unwrap();
    let wt_root = tmp.path().join("wt");
    let wt_cwd = wt_root.join("app");
    fs::create_dir_all(&wt_cwd).unwrap();
    let wt_root = clean_canonical(&wt_root);
    let wt_cwd = clean_canonical(&wt_cwd);

    let project_pre = tmp.path().join("project");
    fs::create_dir_all(&project_pre).unwrap();
    let project_pre = clean_canonical(&project_pre);

    let (profile, project, mut local, resume) = setup_fixture(
        tmp.path(),
        default_sessions(&project_pre, &wt_root, &wt_cwd),
    );

    fs::write(project.join("assets").join("logo.png"), PNG_1X1).unwrap();
    fs::write(project.join("assets").join("my shot.png"), PNG_1X1).unwrap();
    fs::write(project.join("assets").join("note.txt"), b"not an image").unwrap();
    fs::write(project.join("assets").join("fake.png"), b"<svg></svg>").unwrap();
    fs::write(project.join("assets").join("empty.png"), b"").unwrap();
    fs::write(wt_cwd.join("wt.png"), PNG_1X1).unwrap();

    let outside = tmp.path().join("secret.png");
    fs::write(&outside, PNG_1X1).unwrap();

    // Relative path inside project succeeds with exact raster metadata.
    let (epoch, token, res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        11,
        Source::File {
            path: "assets/logo.png".into(),
        },
    )
    .unwrap();
    assert_eq!(epoch, Some(7));
    assert_eq!(token, 11);
    match res {
        MediaResult::Ready {
            mime,
            size,
            width,
            height,
            base64,
        } => {
            assert_eq!(mime, "image/png");
            assert_eq!(size, PNG_1X1.len());
            assert_eq!(width, Some(1));
            assert_eq!(height, Some(1));
            assert_eq!(decode_base64(&base64, size).as_deref(), Some(PNG_1X1));
        }
        _ => panic!("expected Ready"),
    }

    // Percent-encoded space inside project resolves cleanly.
    let (_, _, encoded_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        12,
        Source::File {
            path: "assets/my%20shot.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(encoded_res, MediaResult::Ready { .. }));

    // Local file:// URI inside project resolves cleanly.
    let file_uri = Url::from_file_path(project.join("assets").join("logo.png"))
        .unwrap()
        .to_string();
    let (_, _, uri_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        13,
        Source::File { path: file_uri },
    )
    .unwrap();
    assert!(matches!(uri_res, MediaResult::Ready { .. }));

    // Non-image, spoofed raster, missing, and empty files map to exact statuses.
    let (_, _, txt_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        14,
        Source::File {
            path: "assets/note.txt".into(),
        },
    )
    .unwrap();
    assert!(matches!(txt_res, MediaResult::NotMedia));

    let (_, _, spoof_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        15,
        Source::File {
            path: "assets/fake.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(spoof_res, MediaResult::NotMedia));

    let (_, _, empty_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        16,
        Source::File {
            path: "assets/empty.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(empty_res, MediaResult::NotFound));

    let (_, _, missing_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        17,
        Source::File {
            path: "assets/missing.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(missing_res, MediaResult::NotFound));

    // Escapes, network URLs, UNC paths, and unmentioned outside files are strictly forbidden.
    for blocked in [
        "../secret.png".to_owned(),
        outside.to_string_lossy().into_owned(),
        "https://example.com/a.png".to_owned(),
        "http://127.0.0.1/a.png".to_owned(),
        "file://remote-host/share/a.png".to_owned(),
        r"\\server\share\a.png".to_owned(),
        "//server/share/a.png".to_owned(),
        "~/secret.png".to_owned(),
    ] {
        let (_, _, blocked_res) = call_media(
            &mut local,
            &profile,
            &resume,
            1,
            18,
            Source::File { path: blocked },
        )
        .unwrap();
        assert!(matches!(blocked_res, MediaResult::Forbidden));
    }

    // Scratch, non-ready worktree, and archived sessions are forbidden.
    for (row_id, rel) in [
        (2, "assets/logo.png"),
        (4, "assets/logo.png"),
        (5, "assets/logo.png"),
    ] {
        let (_, _, res) = call_media(
            &mut local,
            &profile,
            &resume,
            row_id,
            19,
            Source::File { path: rel.into() },
        )
        .unwrap();
        assert!(matches!(res, MediaResult::Forbidden));
    }

    // Ready worktree allows files in worktree cwd, forbids files in base projectPath.
    let (_, _, wt_ok) = call_media(
        &mut local,
        &profile,
        &resume,
        3,
        20,
        Source::File {
            path: "wt.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(wt_ok, MediaResult::Ready { .. }));

    let (_, _, wt_escape) = call_media(
        &mut local,
        &profile,
        &resume,
        3,
        21,
        Source::File {
            path: project
                .join("assets")
                .join("logo.png")
                .to_string_lossy()
                .into_owned(),
        },
    )
    .unwrap();
    assert!(matches!(wt_escape, MediaResult::Forbidden));

    // Oversized raster file (> 10 MiB) returns TooLarge without reading unbounded bytes.
    let huge_path = project.join("assets").join("huge.png");
    let huge_file = File::create(&huge_path).unwrap();
    huge_file
        .set_len(MAX_THREAD_IMAGE_BYTES as u64 + 1)
        .unwrap();
    drop(huge_file);
    let (_, _, huge_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        22,
        Source::File {
            path: "assets/huge.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(huge_res, MediaResult::TooLarge));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, project.join("assets").join("escape.png")).unwrap();
        let (_, _, link_res) = call_media(
            &mut local,
            &profile,
            &resume,
            1,
            23,
            Source::File {
                path: "assets/escape.png".into(),
            },
        )
        .unwrap();
        assert!(matches!(link_res, MediaResult::Forbidden));
    }

    // Archiving the owning project denies file access for its sessions.
    fs::write(
        profile.join("state").join("projects.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "projects": [{ "path": project, "archivedAt": 5000 }]
        }))
        .unwrap(),
    )
    .unwrap();
    let (_, _, archived_proj_res) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        24,
        Source::File {
            path: "assets/logo.png".into(),
        },
    )
    .unwrap();
    assert!(matches!(archived_proj_res, MediaResult::Forbidden));
}

#[test]
fn reads_session_scoped_blobs_and_isolates_other_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let wt_root = tmp.path().join("wt");
    let wt_cwd = wt_root.join("app");
    fs::create_dir_all(&wt_cwd).unwrap();
    let project_pre = tmp.path().join("project");
    fs::create_dir_all(&project_pre).unwrap();
    let (profile, _project, mut local, resume) = setup_fixture(
        tmp.path(),
        default_sessions(&project_pre, &wt_root, &wt_cwd),
    );

    let png_hash = sha256_hex(PNG_1X1);
    let svg_bytes = b"<svg xmlns='http://www.w3.org/2000/svg'></svg>".to_vec();
    let svg_hash = sha256_hex(&svg_bytes);
    let other_hash = sha256_hex(b"other-session-png-payload");

    // Legacy threads may contain formats rejected by today's side chat writer.
    let db = rusqlite::Connection::open(profile.join("state").join("threads.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE blobs(session_id TEXT, hash TEXT, mime TEXT, data BLOB, PRIMARY KEY(session_id, hash))",
    ).unwrap();
    for (session, hash, mime, data) in [
        ("sess-1", &png_hash, "image/png", PNG_1X1),
        ("sess-1", &svg_hash, "image/svg+xml", svg_bytes.as_slice()),
        (
            "sess-other",
            &other_hash,
            "image/png",
            b"other-session-png-payload".as_slice(),
        ),
    ] {
        db.execute(
            "INSERT INTO blobs VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![session, hash, mime, data],
        )
        .unwrap();
    }
    drop(db);

    let (_, _, ready) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        30,
        Source::Blob { hash: png_hash },
    )
    .unwrap();
    match ready {
        MediaResult::Ready {
            mime,
            size,
            width,
            height,
            base64,
        } => {
            assert_eq!(mime, "image/png");
            assert_eq!(size, PNG_1X1.len());
            assert_eq!(width, Some(1));
            assert_eq!(height, Some(1));
            assert_eq!(base64, encode_base64(PNG_1X1));
        }
        _ => panic!("expected Ready for session blob"),
    }

    // Non-raster blob returns NotMedia.
    let (_, _, not_media) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        31,
        Source::Blob { hash: svg_hash },
    )
    .unwrap();
    assert!(matches!(not_media, MediaResult::NotMedia));

    // Blob owned by another session is invisible to sess-1.
    let (_, _, isolated) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        32,
        Source::Blob { hash: other_hash },
    )
    .unwrap();
    assert!(matches!(isolated, MediaResult::NotFound));

    // Unknown entry ref returns NotFound.
    let (_, _, missing_entry) = call_media(
        &mut local,
        &profile,
        &resume,
        1,
        33,
        Source::Entry {
            entry: "e:missing".into(),
            index: 0,
        },
    )
    .unwrap();
    assert!(matches!(missing_entry, MediaResult::NotFound));
}

#[test]
fn raster_header_parsers_cover_all_supported_formats_and_bounds() {
    // GIF89a 12x34
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&12u16.to_le_bytes());
    gif.extend_from_slice(&34u16.to_le_bytes());
    match finalize_raster_bytes(&gif, Some("image/gif")) {
        MediaResult::Ready {
            mime,
            width,
            height,
            ..
        } => {
            assert_eq!(mime, "image/gif");
            assert_eq!((width, height), (Some(12), Some(34)));
        }
        _ => panic!("expected Ready for GIF"),
    }

    // JPEG SOF0 64x48
    let jpeg: Vec<u8> = vec![
        0xff, 0xd8, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x30, 0x00, 0x40, 0x01, 0x01, 0x11, 0x00,
        0xff, 0xd9,
    ];
    match finalize_raster_bytes(&jpeg, Some("image/jpeg")) {
        MediaResult::Ready {
            mime,
            width,
            height,
            ..
        } => {
            assert_eq!(mime, "image/jpeg");
            assert_eq!((width, height), (Some(64), Some(48)));
        }
        _ => panic!("expected Ready for JPEG"),
    }

    // WebP VP8X 300x200
    let mut webp = vec![0u8; 30];
    webp[0..4].copy_from_slice(b"RIFF");
    webp[8..12].copy_from_slice(b"WEBP");
    webp[12..16].copy_from_slice(b"VP8X");
    let w_minus_1 = 299u32;
    let h_minus_1 = 199u32;
    webp[24] = (w_minus_1 & 0xff) as u8;
    webp[25] = ((w_minus_1 >> 8) & 0xff) as u8;
    webp[26] = ((w_minus_1 >> 16) & 0xff) as u8;
    webp[27] = (h_minus_1 & 0xff) as u8;
    webp[28] = ((h_minus_1 >> 8) & 0xff) as u8;
    webp[29] = ((h_minus_1 >> 16) & 0xff) as u8;
    match finalize_raster_bytes(&webp, Some("image/webp")) {
        MediaResult::Ready {
            mime,
            width,
            height,
            ..
        } => {
            assert_eq!(mime, "image/webp");
            assert_eq!((width, height), (Some(300), Some(200)));
        }
        _ => panic!("expected Ready for WebP"),
    }

    // BMP with top-down negative height (-20)
    let mut bmp = vec![0u8; 26];
    bmp[0..2].copy_from_slice(b"BM");
    bmp[18..22].copy_from_slice(&40i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&(-20i32).to_le_bytes());
    match finalize_raster_bytes(&bmp, Some("image/bmp")) {
        MediaResult::Ready {
            mime,
            width,
            height,
            ..
        } => {
            assert_eq!(mime, "image/bmp");
            assert_eq!((width, height), (Some(40), Some(20)));
        }
        _ => panic!("expected Ready for BMP"),
    }

    // ICO with 0x0 encoding 256x256
    let ico: Vec<u8> = vec![0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00];
    match finalize_raster_bytes(&ico, Some("image/x-icon")) {
        MediaResult::Ready {
            mime,
            width,
            height,
            ..
        } => {
            assert_eq!(mime, "image/x-icon");
            assert_eq!((width, height), (Some(256), Some(256)));
        }
        _ => panic!("expected Ready for ICO"),
    }

    // MIME mismatch returns NotMedia.
    assert!(matches!(
        finalize_raster_bytes(PNG_1X1, Some("image/jpeg")),
        MediaResult::NotMedia
    ));

    // Dimension > 8192 or pixels > 32_000_000 returns TooLarge.
    let mut huge_dim = PNG_1X1.to_vec();
    huge_dim[16..20].copy_from_slice(&8193u32.to_be_bytes());
    assert!(matches!(
        finalize_raster_bytes(&huge_dim, Some("image/png")),
        MediaResult::TooLarge
    ));

    let mut huge_pixels = PNG_1X1.to_vec();
    huge_pixels[16..20].copy_from_slice(&8000u32.to_be_bytes());
    huge_pixels[20..24].copy_from_slice(&5000u32.to_be_bytes());
    assert!(matches!(
        finalize_raster_bytes(&huge_pixels, Some("image/png")),
        MediaResult::TooLarge
    ));
}
