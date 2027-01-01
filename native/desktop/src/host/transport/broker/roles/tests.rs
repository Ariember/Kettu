use super::*;

fn noop_reveal(_profile: &Path, _rel: &str, _is_dir: bool) -> ResultOf<()> {
    Ok(())
}

#[test]
fn validates_wire_requests_strictly_before_touching_disk() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (
            json!({ "action": "list", "rolesDir": "/etc" }),
            "unexpected_field",
        ),
        (
            json!({ "action": "show", "path": "/etc/passwd" }),
            "unexpected_field",
        ),
        (
            json!({ "action": "show", "slug": "../escape" }),
            "invalid_request",
        ),
        (json!({ "action": "show", "slug": null }), "invalid_request"),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "Title",
                "body": "Body",
                "file": "/etc/passwd"
            }),
            "unexpected_field",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "../escape",
                "title": "Title",
                "body": "Body"
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "a/b",
                "title": "Title",
                "body": "Body"
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "foo..bar",
                "title": "Title",
                "body": "Body"
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "previousSlug": "other",
                "title": "Title",
                "body": "Body"
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "   ",
                "body": "Body"
            }),
            "empty_text",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "body": "Body"
            }),
            "missing_text",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "Title",
                "body": "   \n\t  "
            }),
            "empty_text",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "Bad\nTitle",
                "body": "Body"
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "Title",
                "body": "x".repeat(33 * 1024)
            }),
            "text_too_long",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "Title",
                "suggests": { "agent": "codex", "extra": "nope" },
                "body": "Body"
            }),
            "unexpected_field",
        ),
        (
            json!({
                "action": "save",
                "mode": "create",
                "slug": "ok-slug",
                "title": "Title",
                "needs": { "skills": ["a"], "extra": [] },
                "body": "Body"
            }),
            "unexpected_field",
        ),
        (
            json!({
                "action": "delete",
                "slug": "architect",
                "confirmed": false
            }),
            "operation_restricted",
        ),
        (
            json!({
                "action": "delete",
                "slug": "architect"
            }),
            "operation_restricted",
        ),
        (json!({ "action": "unknown" }), "invalid_request"),
    ];

    for (payload, expected) in cases {
        assert_eq!(
            handle_roles_request(dir.path(), &payload, noop_reveal),
            Err(expected),
            "payload={payload}"
        );
    }
    assert!(!dir.path().join("marketplace").exists());
}

#[test]
fn round_trips_yaml_scalars_emoji_limits_and_32k_boundaries() {
    let input = format::RoleDefinition {
        title: Some("Code Reviewer: Strict #1".into()),
        description: "Reviews PRs for \"correctness\" & edge cases: zero nitpicks".into(),
        suggests: wire::RoleSuggests {
            agent: Some("claude-code".into()),
            model: Some("gpt-5:4".into()),
            effort: Some("null".into()),
        },
        needs: wire::RoleNeeds {
            skills: vec!["code-review".into(), "git-workflow".into()],
            mcp: vec!["github".into(), "linear".into()],
        },
        body: "You are a strict reviewer.\n\n- Check edge cases".into(),
    };
    let md = format::serialize_role(&input).unwrap();
    assert_eq!(format::parse_role(&md), Some(input));

    // YAML-like scalar strings stay strings after round-trip.
    let yaml_like = format::RoleDefinition {
        title: Some("true".into()),
        description: "12345".into(),
        suggests: wire::RoleSuggests {
            agent: Some("codex".into()),
            model: Some("0x10".into()),
            effort: Some("yes".into()),
        },
        needs: wire::RoleNeeds::default(),
        body: "Verify numeric invariants.".into(),
    };
    let md = format::serialize_role(&yaml_like).unwrap();
    assert_eq!(format::parse_role(&md), Some(yaml_like));

    // Empty metadata omits front matter, except guarding bodies starting with ---.
    let dashed = format::RoleDefinition {
        title: None,
        description: String::new(),
        suggests: wire::RoleSuggests::default(),
        needs: wire::RoleNeeds::default(),
        body: "---\nSection 1\n---\nDetails.".into(),
    };
    let md = format::serialize_role(&dashed).unwrap();
    assert!(md.starts_with("---\n{}\n---\n\n"));
    assert_eq!(format::parse_role(&md), Some(dashed));

    // 99 ASCII chars + 1 emoji = 100 code points survives intact.
    let emoji_title = format!("{}😀", "a".repeat(wire::ROLE_TITLE_CHARS - 1));
    let emoji_def = format::RoleDefinition {
        title: Some(emoji_title.clone()),
        description: String::new(),
        suggests: wire::RoleSuggests::default(),
        needs: wire::RoleNeeds::default(),
        body: "BODY".into(),
    };
    let emoji_md = format::serialize_role(&emoji_def).unwrap();
    assert_eq!(
        format::parse_role(&emoji_md).and_then(|r| r.title),
        Some(emoji_title)
    );

    // Exact 32 KiB boundary for "Review #1" (quoted) vs "Review:1" (unquoted).
    let hash_exact = format::serialize_role(&format::RoleDefinition {
        title: Some("Review #1".into()),
        description: String::new(),
        suggests: wire::RoleSuggests::default(),
        needs: wire::RoleNeeds::default(),
        body: "x".repeat(32_740),
    })
    .unwrap();
    assert_eq!(hash_exact.len(), wire::ROLE_FILE_BYTES);

    let colon_exact = format::serialize_role(&format::RoleDefinition {
        title: Some("Review:1".into()),
        description: String::new(),
        suggests: wire::RoleSuggests::default(),
        needs: wire::RoleNeeds::default(),
        body: "x".repeat(32_742),
    })
    .unwrap();
    assert_eq!(colon_exact.len(), 32_767);
}

#[test]
fn full_crud_lifecycle_preserves_needs_handles_renames_and_omits_paths() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();

    // Empty profile returns empty list without creating marketplace/roles.
    let empty = handle_roles_request(profile, &json!({ "action": "list" }), noop_reveal).unwrap();
    assert_eq!(empty, json!({ "roles": [] }));
    assert!(!profile.join("marketplace").exists());

    // Create role with deduped needs.
    let created = handle_roles_request(
        profile,
        &json!({
            "action": "save",
            "mode": "create",
            "slug": "code-reviewer",
            "title": "Code Reviewer",
            "description": "Strict review",
            "suggests": { "agent": "codex", "model": "gpt-5", "effort": "high" },
            "needs": { "skills": ["review-kit", "review-kit"], "mcp": ["github"] },
            "body": "Inspect correctness and security boundaries first."
        }),
        noop_reveal,
    )
    .unwrap();
    assert_eq!(created["refreshed"], true);
    assert_eq!(created["role"]["slug"], "code-reviewer");
    assert_eq!(created["role"]["editable"], true);
    assert_eq!(created["role"]["origin"], json!({ "kind": "user" }));
    assert_eq!(
        created["role"]["needs"],
        json!({ "skills": ["review-kit"], "mcp": ["github"] })
    );
    assert!(created["role"].get("file").is_none());
    assert!(created.get("rolesDir").is_none());
    assert!(!created.to_string().contains(profile.to_str().unwrap()));

    // Duplicate create is rejected with conflict.
    assert_eq!(
        handle_roles_request(
            profile,
            &json!({
                "action": "save",
                "mode": "create",
                "slug": "code-reviewer",
                "title": "Duplicate",
                "body": "Should fail"
            }),
            noop_reveal,
        ),
        Err("conflict")
    );

    // Partial edit without `needs` preserves existing skills & mcp, supports rename, and clears omitted suggests.
    let edited = handle_roles_request(
        profile,
        &json!({
            "action": "save",
            "mode": "edit",
            "previousSlug": "code-reviewer",
            "slug": "senior-reviewer",
            "title": "Senior Code Reviewer",
            "description": "Updated description",
            "body": "Check concurrency, state, and security first."
        }),
        noop_reveal,
    )
    .unwrap();
    assert_eq!(edited["refreshed"], true);
    assert_eq!(edited["role"]["slug"], "senior-reviewer");
    assert_eq!(
        edited["role"]["needs"],
        json!({ "skills": ["review-kit"], "mcp": ["github"] })
    );
    assert_eq!(edited["role"]["suggests"], json!({}));
    assert_eq!(edited["roles"].as_array().unwrap().len(), 1);
    assert!(!profile.join("marketplace/roles/code-reviewer.md").exists());
    assert!(
        profile
            .join("marketplace/roles/senior-reviewer.md")
            .exists()
    );

    // Case-only rename preserves file and updates slug casing.
    let cased = handle_roles_request(
        profile,
        &json!({
            "action": "save",
            "mode": "edit",
            "previousSlug": "senior-reviewer",
            "slug": "Senior-Reviewer",
            "title": "Senior Code Reviewer",
            "body": "Case renamed body."
        }),
        noop_reveal,
    )
    .unwrap();
    assert_eq!(cased["role"]["slug"], "Senior-Reviewer");
    assert_eq!(cased["role"]["body"], "Case renamed body.");

    // Edit missing role -> not_found.
    assert_eq!(
        handle_roles_request(
            profile,
            &json!({
                "action": "save",
                "mode": "edit",
                "previousSlug": "ghost",
                "slug": "ghost",
                "title": "Ghost",
                "body": "Missing"
            }),
            noop_reveal,
        ),
        Err("not_found")
    );

    // Delete missing -> not_found; delete existing with confirmation removes file.
    assert_eq!(
        handle_roles_request(
            profile,
            &json!({ "action": "delete", "slug": "ghost", "confirmed": true }),
            noop_reveal,
        ),
        Err("not_found")
    );
    let deleted = handle_roles_request(
        profile,
        &json!({ "action": "delete", "slug": "Senior-Reviewer", "confirmed": true }),
        noop_reveal,
    )
    .unwrap();
    assert_eq!(deleted["refreshed"], true);
    assert_eq!(deleted["deletedSlug"], "Senior-Reviewer");
    assert_eq!(deleted["roles"], json!([]));
    assert!(
        !profile
            .join("marketplace/roles/Senior-Reviewer.md")
            .exists()
    );
}

#[test]
fn protects_case_variant_oversized_and_unreadable_role_files_on_create() {
    let dir = tempfile::tempdir().unwrap();
    let roles_dir = dir.path().join("marketplace/roles");
    fs::create_dir_all(&roles_dir).unwrap();

    fs::write(
        roles_dir.join("Review.md"),
        "---\nname: Review\n---\n\nORIGINAL\n",
    )
    .unwrap();
    fs::write(
        roles_dir.join("broken.md"),
        "---\nname: [invalid\n---\n\nKEEP\n",
    )
    .unwrap();
    fs::write(
        roles_dir.join("oversized.md"),
        "a".repeat(wire::ROLE_FILE_BYTES + 1),
    )
    .unwrap();

    // Only valid readable role is listed.
    let listed =
        handle_roles_request(dir.path(), &json!({ "action": "list" }), noop_reveal).unwrap();
    assert_eq!(listed["roles"].as_array().unwrap().len(), 1);
    assert_eq!(listed["roles"][0]["slug"], "Review");

    // Creating lowercase variant or over unreadable/oversized files must fail with conflict.
    for slug in ["review", "broken", "oversized"] {
        assert_eq!(
            handle_roles_request(
                dir.path(),
                &json!({
                    "action": "save",
                    "mode": "create",
                    "slug": slug,
                    "title": "Blocked",
                    "body": "Must not overwrite"
                }),
                noop_reveal,
            ),
            Err("conflict"),
            "slug={slug}"
        );
    }
    assert!(
        fs::read_to_string(roles_dir.join("Review.md"))
            .unwrap()
            .contains("ORIGINAL")
    );
    assert!(
        fs::read_to_string(roles_dir.join("broken.md"))
            .unwrap()
            .contains("KEEP")
    );
}

#[test]
fn show_creates_roles_folder_reveals_targets_and_enforces_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();

    // Relative profile path is restricted.
    assert_eq!(
        handle_roles_request(
            Path::new("relative-profile"),
            &json!({ "action": "show" }),
            noop_reveal
        ),
        Err("operation_restricted")
    );

    // Missing slug returns not_found without creating the roles folder.
    assert_eq!(
        handle_roles_request(
            profile,
            &json!({ "action": "show", "slug": "missing" }),
            noop_reveal,
        ),
        Err("not_found")
    );
    assert!(!profile.join("marketplace/roles").exists());

    // Opening the folder creates marketplace/roles and reveals it as a directory.
    let mut revealed: Vec<(PathBuf, String, bool)> = Vec::new();
    let folder_res = handle_roles_request(
        profile,
        &json!({ "action": "show" }),
        |root, rel, is_dir| {
            revealed.push((root.to_path_buf(), rel.to_owned(), is_dir));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(folder_res, json!({ "shown": true }));
    assert!(profile.join("marketplace/roles").is_dir());

    // Create a role and reveal its file.
    handle_roles_request(
        profile,
        &json!({
            "action": "save",
            "mode": "create",
            "slug": "architect",
            "title": "Architect",
            "body": "Design boundaries."
        }),
        noop_reveal,
    )
    .unwrap();
    let file_res = handle_roles_request(
        profile,
        &json!({ "action": "show", "slug": "architect" }),
        |root, rel, is_dir| {
            revealed.push((root.to_path_buf(), rel.to_owned(), is_dir));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(file_res, json!({ "shown": true }));
    assert_eq!(revealed.len(), 2);
    assert_eq!(revealed[0].1, "marketplace/roles");
    assert!(revealed[0].2);
    assert_eq!(revealed[1].1, "marketplace/roles/architect.md");
    assert!(!revealed[1].2);

    // Revealer failure surfaces request_failed cleanly.
    assert_eq!(
        handle_roles_request(profile, &json!({ "action": "show" }), |_, _, _| {
            Err("request_failed")
        }),
        Err("request_failed")
    );
}

#[test]
fn surfaces_read_back_refresh_errors_explicitly() {
    let saved = wire::WireRole {
        ref_name: "architect".into(),
        slug: "architect".into(),
        title: "Architect".into(),
        description: String::new(),
        suggests: wire::RoleSuggests::default(),
        needs: wire::RoleNeeds::default(),
        body: "Focus on boundaries.".into(),
    };
    let save_err = build_save_response(&saved, Err("session_busy"));
    assert_eq!(save_err["refreshed"], false);
    assert_eq!(save_err["refreshError"], "session_busy");
    assert_eq!(save_err["role"]["slug"], "architect");
    assert!(save_err.get("roles").is_none());

    let delete_err = build_delete_response("architect", Err("request_failed"));
    assert_eq!(delete_err["refreshed"], false);
    assert_eq!(delete_err["refreshError"], "request_failed");
    assert_eq!(delete_err["deletedSlug"], "architect");
    assert!(delete_err.get("roles").is_none());
}

#[test]
fn rejects_serialized_markdown_exceeding_32k_without_creating_files() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();

    // Body alone is <= 32 KiB, but quoted front matter pushes total Markdown to 32770 bytes.
    assert_eq!(
        handle_roles_request(
            profile,
            &json!({
                "action": "save",
                "mode": "create",
                "slug": "review-hash-over",
                "title": "Review #1",
                "body": "x".repeat(32_742)
            }),
            noop_reveal,
        ),
        Err("text_too_long")
    );
    assert!(
        !profile
            .join("marketplace/roles/review-hash-over.md")
            .exists()
    );

    // Exact 32 KiB total Markdown succeeds and persists cleanly.
    let saved = handle_roles_request(
        profile,
        &json!({
            "action": "save",
            "mode": "create",
            "slug": "review-hash-exact",
            "title": "Review #1",
            "body": "x".repeat(32_740)
        }),
        noop_reveal,
    )
    .unwrap();
    assert_eq!(saved["refreshed"], true);
    let disk = fs::read_to_string(profile.join("marketplace/roles/review-hash-exact.md")).unwrap();
    assert_eq!(disk.len(), wire::ROLE_FILE_BYTES);
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_roles_dir_and_role_files() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let profile = dir.path();
    fs::create_dir_all(profile.join("marketplace")).unwrap();
    symlink(outside.path(), profile.join("marketplace/roles")).unwrap();

    assert_eq!(
        handle_roles_request(profile, &json!({ "action": "list" }), noop_reveal),
        Err("operation_restricted")
    );
    assert_eq!(
        handle_roles_request(profile, &json!({ "action": "show" }), noop_reveal),
        Err("operation_restricted")
    );
    assert_eq!(
        handle_roles_request(
            profile,
            &json!({
                "action": "save",
                "mode": "create",
                "slug": "escaped",
                "title": "Escaped",
                "body": "Should never write through symlink."
            }),
            noop_reveal,
        ),
        Err("operation_restricted")
    );
    assert!(!outside.path().join("escaped.md").exists());
}
