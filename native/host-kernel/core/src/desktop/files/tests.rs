use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "kettu-desktop-files-native-{}-{}-{id}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create sandbox");
        Self { root }
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.root.join(rel);
        fs::create_dir_all(&p).expect("create dir");
        p
    }

    fn write(&self, base: &Path, rel: &str, bytes: &[u8]) {
        let p = base.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(p, bytes).expect("write file");
    }

    fn write_projects(&self, profile: &Path, projects: Value) {
        let state = profile.join("state");
        fs::create_dir_all(&state).expect("create state dir");
        fs::write(
            state.join("projects.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "projects": projects,
            }))
            .unwrap(),
        )
        .expect("write projects.json");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn write_verifies_disk_version_preserves_editor_raw_text_and_blocks_non_editor_secrets() {
    let sb = Sandbox::new("write");
    let ws = sb.dir("ws");
    sb.write(&ws, "note.txt", b"hello\n");
    sb.write(&ws, ".env", b"API_KEY=sk-1234567890abcdef123456\n");
    sb.write(&ws, "bin.dat", b"\x00\x01\x02\x03");
    sb.write(&ws, "latin.txt", &[0x80, 0x81, 0xff]);
    fs::create_dir_all(ws.join("folder")).unwrap();
    let p = path_str(&ws);

    let initial_ver = sha256_hex(b"hello\n");
    let bad_ver = sha256_hex(b"stale\n");

    // Stale disk version returns conflict (never needs_host) and leaves file untouched.
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "note.txt",
                "version": bad_ver,
                "text": "updated\n",
                "editor": true,
            })
        ),
        Err("conflict")
    );
    assert_eq!(fs::read(ws.join("note.txt")).unwrap(), b"hello\n");

    // Valid version writes atomically and returns new size and SHA-256 version.
    let saved = files(
        &ws,
        &json!({
            "action": "write",
            "project": p,
            "path": "note.txt",
            "version": initial_ver,
            "text": "updated\n",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(saved["size"], 8);
    assert_eq!(saved["version"], sha256_hex(b"updated\n"));
    assert_eq!(fs::read(ws.join("note.txt")).unwrap(), b"updated\n");

    // Non-editor write rejects secret-like content and sensitive files without touching disk.
    let next_ver = saved["version"].as_str().unwrap().to_owned();
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "note.txt",
                "version": next_ver,
                "text": "token=supersecretvalue123\n",
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(fs::read(ws.join("note.txt")).unwrap(), b"updated\n");

    let env_ver = sha256_hex(b"API_KEY=sk-1234567890abcdef123456\n");
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": ".env",
                "version": env_ver,
                "text": "API_KEY=sk-abcdef1234567890abcdef\n",
            })
        ),
        Err("operation_restricted")
    );

    // Editor write preserves raw secret content verbatim on sensitive files.
    let env_saved = files(
        &ws,
        &json!({
            "action": "write",
            "project": p,
            "path": ".env",
            "version": env_ver,
            "text": "API_KEY=sk-abcdef1234567890abcdef\n",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(ws.join(".env")).unwrap(),
        "API_KEY=sk-abcdef1234567890abcdef\n"
    );
    assert_eq!(
        env_saved["version"],
        sha256_hex(b"API_KEY=sk-abcdef1234567890abcdef\n")
    );

    // Confirmed binary overwrite works when exact SHA-256 matches, conflicts otherwise.
    let bin_ver = sha256_hex(b"\x00\x01\x02\x03");
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "bin.dat",
                "version": bad_ver,
                "text": "replaced",
                "editor": true,
            })
        ),
        Err("conflict")
    );
    let bin_saved = files(
        &ws,
        &json!({
            "action": "write",
            "project": p,
            "path": "bin.dat",
            "version": bin_ver,
            "text": "replaced",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(bin_saved["size"], 8);
    assert_eq!(fs::read(ws.join("bin.dat")).unwrap(), b"replaced");

    // Non-UTF-8 file is read-only -> operation_restricted, never needs_host.
    let latin_ver = sha256_hex(&[0x80, 0x81, 0xff]);
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "latin.txt",
                "version": latin_ver,
                "text": "utf8",
                "editor": true,
            })
        ),
        Err("operation_restricted")
    );

    // Directory target -> invalid_request; missing file -> not_found; NUL -> invalid_request.
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "folder",
                "version": initial_ver,
                "text": "x",
                "editor": true,
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "missing.txt",
                "version": initial_ver,
                "text": "x",
                "editor": true,
            })
        ),
        Err("not_found")
    );
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "note.txt",
                "version": next_ver,
                "text": "bad\0text",
                "editor": true,
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "note.txt",
                "version": "not-a-sha256",
                "text": "x",
                "editor": true,
            })
        ),
        Err("invalid_request")
    );
}

#[test]
fn write_preserves_hard_linked_sibling_via_in_place_overwrite() {
    let sb = Sandbox::new("hardlink");
    let ws = sb.dir("ws");
    let original = ws.join("a.txt");
    let sibling = ws.join("b.txt");
    fs::write(&original, b"before-hardlink").unwrap();
    if fs::hard_link(&original, &sibling).is_err() {
        return;
    }
    let p = path_str(&ws);
    let ver = sha256_hex(b"before-hardlink");

    let saved = files(
        &ws,
        &json!({
            "action": "write",
            "project": p,
            "path": "a.txt",
            "version": ver,
            "text": "after",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(saved["size"], 5);
    assert_eq!(fs::read_to_string(&original).unwrap(), "after");
    // Hard-linked sibling must receive the same in-place update.
    assert_eq!(fs::read_to_string(&sibling).unwrap(), "after");
}

#[test]
fn save_copy_steps_collisions_and_respects_editor_and_sensitive_rules() {
    let sb = Sandbox::new("save-copy");
    let ws = sb.dir("ws");
    sb.write(&ws, "src/app.ts", b"const a = 1;\n");
    let p = path_str(&ws);

    let first = files(
        &ws,
        &json!({
            "action": "saveCopy",
            "project": p,
            "path": "src/app.ts",
            "text": "const a = 2;\n",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(first["path"], "src/app copy.ts");
    assert_eq!(first["size"], 13);
    assert_eq!(first["version"], sha256_hex(b"const a = 2;\n"));
    assert_eq!(
        fs::read_to_string(ws.join("src/app copy.ts")).unwrap(),
        "const a = 2;\n"
    );

    let second = files(
        &ws,
        &json!({
            "action": "saveCopy",
            "project": p,
            "path": "src/app.ts",
            "text": "const a = 3;\n",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(second["path"], "src/app copy 2.ts");
    assert_eq!(
        fs::read_to_string(ws.join("src/app copy 2.ts")).unwrap(),
        "const a = 3;\n"
    );

    // Non-editor saveCopy blocks sensitive files and secret-bearing text.
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "saveCopy",
                "project": p,
                "path": ".env.local",
                "text": "X=1\n",
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "saveCopy",
                "project": p,
                "path": "src/app.ts",
                "text": "token=supersecretvalue123\n",
            })
        ),
        Err("operation_restricted")
    );
}

#[test]
fn create_rename_move_copy_upload_and_delete_work_end_to_end_with_rollback() {
    let sb = Sandbox::new("crud");
    let ws = sb.dir("ws");
    let p = path_str(&ws);

    // create file + nested parents, create folder, conflict on duplicate
    assert_eq!(
        files(
            &ws,
            &json!({"action": "create", "project": p, "path": "a/b/new.txt", "kind": "file"})
        )
        .unwrap(),
        Value::Null
    );
    assert!(ws.join("a/b/new.txt").is_file());
    assert_eq!(
        files(
            &ws,
            &json!({"action": "create", "project": p, "path": "a/b/new.txt", "kind": "file"})
        ),
        Err("conflict")
    );
    assert_eq!(
        files(
            &ws,
            &json!({"action": "create", "project": p, "path": "dest", "kind": "folder"})
        )
        .unwrap(),
        Value::Null
    );
    assert!(ws.join("dest").is_dir());
    assert_eq!(
        files(
            &ws,
            &json!({"action": "create", "project": p, "path": ".git/evil", "kind": "file"})
        ),
        Err("invalid_path")
    );

    // rename with nested parent creation & rollback on conflict
    sb.write(&ws, "dest/taken.txt", b"taken");
    assert_eq!(
        files(
            &ws,
            &json!({"action": "rename", "project": p, "from": "a/b/new.txt", "to": "dest/taken.txt"})
        ),
        Err("conflict")
    );
    assert!(ws.join("a/b/new.txt").is_file());
    assert_eq!(
        files(
            &ws,
            &json!({"action": "rename", "project": p, "from": "a", "to": "a/sub/moved"})
        ),
        Err("invalid_path")
    );
    assert_eq!(
        files(
            &ws,
            &json!({"action": "rename", "project": p, "from": "a/b/new.txt", "to": "moved/renamed.txt"})
        )
        .unwrap(),
        Value::Null
    );
    assert!(!ws.join("a/b/new.txt").exists());
    assert!(ws.join("moved/renamed.txt").is_file());

    // copy with auto free-name stepping & directory recursion
    sb.write(&ws, "moved/renamed.txt", b"payload");
    let copied1 = files(
        &ws,
        &json!({"action": "copy", "project": p, "paths": ["moved/renamed.txt"], "folder": "moved"}),
    )
    .unwrap();
    assert_eq!(copied1["paths"], json!(["moved/renamed copy.txt"]));
    assert_eq!(
        fs::read_to_string(ws.join("moved/renamed copy.txt")).unwrap(),
        "payload"
    );
    let copied2 = files(
        &ws,
        &json!({"action": "copy", "project": p, "paths": ["moved"], "folder": "dest"}),
    )
    .unwrap();
    assert_eq!(copied2["paths"], json!(["dest/moved"]));
    assert_eq!(
        fs::read_to_string(ws.join("dest/moved/renamed.txt")).unwrap(),
        "payload"
    );
    // Copying a folder into itself is rejected before mutation.
    assert_eq!(
        files(
            &ws,
            &json!({"action": "copy", "project": p, "paths": ["dest"], "folder": "dest/moved"})
        ),
        Err("invalid_path")
    );

    // move: duplicate destination conflict rejects entire batch without moving anything
    sb.write(&ws, "m1/dup.txt", b"1");
    sb.write(&ws, "m2/dup.txt", b"2");
    assert_eq!(
        files(
            &ws,
            &json!({"action": "move", "project": p, "paths": ["m1/dup.txt", "m2/dup.txt"], "folder": "dest"})
        ),
        Err("conflict")
    );
    assert!(ws.join("m1/dup.txt").is_file());
    assert!(ws.join("m2/dup.txt").is_file());

    // move: existing destination conflict rejects entire batch cleanly
    sb.write(&ws, "m1/ok.txt", b"ok");
    sb.write(&ws, "m1/taken.txt", b"clash");
    assert_eq!(
        files(
            &ws,
            &json!({"action": "move", "project": p, "paths": ["m1/ok.txt", "m1/taken.txt"], "folder": "dest"})
        ),
        Err("conflict")
    );
    assert!(ws.join("m1/ok.txt").is_file());
    assert!(!ws.join("dest/ok.txt").exists());

    // move: valid move + no-op entry already in destination
    let moved = files(
        &ws,
        &json!({"action": "move", "project": p, "paths": ["m1/ok.txt", "dest/taken.txt"], "folder": "dest"}),
    )
    .unwrap();
    assert_eq!(moved["paths"], json!(["dest/ok.txt"]));
    assert!(ws.join("dest/ok.txt").is_file());
    assert!(!ws.join("m1/ok.txt").exists());

    // upload via dataBase64: create, conflict, replace, and directory-in-the-way
    let b64 = BASE64_STANDARD.encode(b"uploaded-bytes");
    let up = files(
        &ws,
        &json!({
            "action": "upload",
            "project": p,
            "folder": "dest",
            "name": "up.bin",
            "dataBase64": b64,
        }),
    )
    .unwrap();
    assert_eq!(up, json!({"path": "dest/up.bin", "size": 14}));
    assert_eq!(fs::read(ws.join("dest/up.bin")).unwrap(), b"uploaded-bytes");
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "upload",
                "project": p,
                "folder": "dest",
                "name": "up.bin",
                "dataBase64": b64,
                "replace": false,
            })
        ),
        Err("conflict")
    );
    let b64_v2 = BASE64_STANDARD.encode(b"v2");
    let up2 = files(
        &ws,
        &json!({
            "action": "upload",
            "project": p,
            "folder": "dest",
            "name": "up.bin",
            "dataBase64": b64_v2,
            "replace": true,
        }),
    )
    .unwrap();
    assert_eq!(up2, json!({"path": "dest/up.bin", "size": 2}));
    assert_eq!(fs::read(ws.join("dest/up.bin")).unwrap(), b"v2");

    // upload via localPath (folder skips .git)
    let external = sb.dir("external-drop");
    sb.write(&external, "keep.txt", b"hello");
    sb.write(&external, ".git/config", b"secret-git");
    let up_dir = files(
        &ws,
        &json!({
            "action": "upload",
            "project": p,
            "folder": "",
            "name": "dropped",
            "localPath": path_str(&external),
            "replace": false,
        }),
    )
    .unwrap();
    assert_eq!(up_dir, json!({"path": "dropped", "size": 0}));
    assert_eq!(
        fs::read_to_string(ws.join("dropped/keep.txt")).unwrap(),
        "hello"
    );
    assert!(!ws.join("dropped/.git").exists());

    // delete: unconfirmed -> operation_restricted; trash -> side-effect-free needs_host;
    // permanent confirmed -> removes files/folders and skips missing
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "delete",
                "project": p,
                "paths": ["dropped"],
                "permanently": true,
                "confirmed": false,
            })
        ),
        Err("operation_restricted")
    );
    assert!(ws.join("dropped").is_dir());

    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "delete",
                "project": p,
                "paths": ["dropped"],
                "permanently": false,
                "confirmed": true,
            })
        ),
        Err("needs_host")
    );
    assert!(ws.join("dropped").is_dir());

    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "prepareDelete",
                "project": p,
                "path": "dropped",
                "permanently": true,
            })
        ),
        Err("needs_host")
    );

    let deleted = files(
        &ws,
        &json!({
            "action": "delete",
            "project": p,
            "paths": ["dropped", "dropped/keep.txt", "already-gone.txt"],
            "permanently": true,
            "confirmed": true,
        }),
    )
    .unwrap();
    assert_eq!(
        deleted,
        json!({"status": "done", "paths": ["dropped", "already-gone.txt"]})
    );
    assert!(!ws.join("dropped").exists());
}

#[test]
fn multi_root_and_worktree_scoping_enforce_boundaries_and_encoding_overrides() {
    let sb = Sandbox::new("multi-root");
    let profile = sb.dir("profile");
    let primary = sb.dir("alpha/app");
    let secondary = sb.dir("beta/app");
    let unlisted = sb.dir("gamma/other");
    let worktree = sb.dir("wt/feature-1");
    let missing = sb.root.join("missing-folder");

    sb.write(&primary, "main.txt", b"primary-data");
    sb.write(&secondary, "shared.txt", b"secondary-data");
    sb.write(&unlisted, "secret.txt", b"unlisted-data");
    sb.write(&worktree, "wt.txt", b"worktree-data");

    let primary_str = path_str(&primary);
    let secondary_str = path_str(&secondary);
    let unlisted_str = path_str(&unlisted);
    let worktree_str = path_str(&worktree);
    let missing_str = path_str(&missing);

    sb.write_projects(
        &profile,
        json!([
            {
                "path": primary_str,
                "name": "App",
                "folders": [secondary_str, missing_str],
                "addedAt": 100,
                "lastOpenedAt": 100
            }
        ]),
    );

    // `roots` returns available roots with parent-segment disambiguation hints and omits missing.
    let roots_reply = handle_scoped(
        &profile,
        &primary,
        &primary,
        &json!({"action": "roots", "project": primary_str}),
    )
    .unwrap();
    let roots = roots_reply["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0]["path"], primary_str);
    assert_eq!(roots[0]["name"], "app");
    assert_eq!(roots[0]["hint"], "alpha");
    assert_eq!(roots[0]["label"], "alpha/app");
    assert_eq!(roots[0]["isPrimary"], true);
    assert_eq!(roots[1]["path"], secondary_str);
    assert_eq!(roots[1]["name"], "app");
    assert_eq!(roots[1]["hint"], "beta");
    assert_eq!(roots[1]["label"], "beta/app");
    assert_eq!(roots[1]["isPrimary"], false);

    // Reading and writing inside an authorized secondary root succeeds.
    let read_sec = handle_scoped(
        &profile,
        &primary,
        &primary,
        &json!({"action": "read", "project": primary_str, "root": secondary_str, "path": "shared.txt", "editor": true}),
    )
    .unwrap();
    assert_eq!(read_sec["text"], "secondary-data");
    let sec_ver = read_sec["version"].as_str().unwrap().to_owned();
    let wrote_sec = handle_scoped(
        &profile,
        &primary,
        &primary,
        &json!({
            "action": "write",
            "project": primary_str,
            "root": secondary_str,
            "path": "shared.txt",
            "version": sec_ver,
            "text": "updated-secondary",
            "editor": true,
        }),
    )
    .unwrap();
    assert_eq!(wrote_sec["size"], 17);
    assert_eq!(
        fs::read_to_string(secondary.join("shared.txt")).unwrap(),
        "updated-secondary"
    );

    // Unlisted root is rejected with operation_restricted (never needs_host).
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({"action": "read", "project": primary_str, "root": unlisted_str, "path": "secret.txt"}),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({"action": "create", "project": primary_str, "root": unlisted_str, "path": "evil.txt", "kind": "file"}),
        ),
        Err("operation_restricted")
    );
    assert!(!unlisted.join("evil.txt").exists());

    // Worktree scope: `roots` returns only the worktree itself; secondary and base roots are refused.
    let wt_roots = handle_scoped(
        &profile,
        &primary,
        &worktree,
        &json!({"action": "roots", "project": worktree_str}),
    )
    .unwrap();
    assert_eq!(wt_roots["roots"].as_array().unwrap().len(), 1);
    assert_eq!(wt_roots["roots"][0]["path"], worktree_str);

    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &worktree,
            &json!({"action": "read", "project": worktree_str, "root": primary_str, "path": "main.txt"}),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &worktree,
            &json!({"action": "read", "project": worktree_str, "root": secondary_str, "path": "shared.txt"}),
        ),
        Err("operation_restricted")
    );
    // Mismatched `project` vs authorized `workspace_root` is rejected.
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &worktree,
            &json!({"action": "read", "project": primary_str, "path": "main.txt"}),
        ),
        Err("operation_restricted")
    );

    // Persisted file encoding override delegates read and write cleanly before any side effects.
    let base_key =
        trim_trailing_separators(&path_key_for(&primary_str, cfg!(windows)), cfg!(windows));
    fs::write(
        profile.join("state/file-encodings.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "projects": {
                base_key: {
                    "encoding": null,
                    "files": {
                        "main.txt": { "encoding": "gb18030", "at": 1 }
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({"action": "read", "project": primary_str, "path": "main.txt"}),
        ),
        Err("needs_host")
    );
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({
                "action": "write",
                "project": primary_str,
                "path": "main.txt",
                "version": sha256_hex(b"primary-data"),
                "text": "should-not-write",
                "editor": true,
            }),
        ),
        Err("needs_host")
    );
    assert_eq!(
        fs::read_to_string(primary.join("main.txt")).unwrap(),
        "primary-data"
    );

    // Corrupt projects.json delegates cleanly before side effects.
    fs::write(profile.join("state/projects.json"), b"{corrupt").unwrap();
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({"action": "roots", "project": primary_str}),
        ),
        Err("needs_host")
    );
}

#[test]
fn rename_supports_case_only_rename_and_refuses_hardlink_clobber() {
    let sb = Sandbox::new("rename-case");
    let ws = sb.dir("ws");
    let a = ws.join("alpha.txt");
    let b = ws.join("beta.txt");
    fs::write(&a, b"shared-content").unwrap();
    let p = path_str(&ws);

    // Renaming a hard link onto its sibling hard link must return conflict, not clobber.
    if fs::hard_link(&a, &b).is_ok() {
        assert_eq!(
            files(
                &ws,
                &json!({"action": "rename", "project": p, "from": "alpha.txt", "to": "beta.txt"})
            ),
            Err("conflict")
        );
        assert!(a.exists());
        assert!(b.exists());
        fs::remove_file(&b).unwrap();
    }

    // Case-only rename in the same directory succeeds.
    assert_eq!(
        files(
            &ws,
            &json!({"action": "rename", "project": p, "from": "alpha.txt", "to": "Alpha.txt"})
        )
        .unwrap(),
        Value::Null
    );
    let names: Vec<String> = fs::read_dir(&ws)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["Alpha.txt".to_owned()]);
    assert_eq!(
        fs::read_to_string(ws.join("Alpha.txt")).unwrap(),
        "shared-content"
    );
}

#[cfg(windows)]
#[test]
fn windows_junction_escape_is_refused_and_delete_does_not_follow_junction() {
    let sb = Sandbox::new("win-junction");
    let ws = sb.dir("ws");
    let outside = sb.dir("outside");
    sb.write(&outside, "keep.txt", b"safe-outside");

    let link = ws.join("out-junction");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .status();
    let Ok(status) = status else {
        return;
    };
    if !status.success() {
        return;
    }

    let p = path_str(&ws);
    assert_eq!(
        files(
            &ws,
            &json!({"action": "read", "project": p, "path": "out-junction/keep.txt"})
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        files(
            &ws,
            &json!({"action": "create", "project": p, "path": "out-junction/pwn.txt", "kind": "file"})
        ),
        Err("operation_restricted")
    );
    assert!(!outside.join("pwn.txt").exists());
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "out-junction/keep.txt",
                "version": sha256_hex(b"safe-outside"),
                "text": "hacked",
                "editor": true,
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "safe-outside"
    );

    // Permanent delete removes only the junction itself, preserving outside target and file.
    let del = files(
        &ws,
        &json!({
            "action": "delete",
            "project": p,
            "paths": ["out-junction"],
            "permanently": true,
            "confirmed": true,
        }),
    )
    .unwrap();
    assert_eq!(del, json!({"status": "done", "paths": ["out-junction"]}));
    assert!(link.symlink_metadata().is_err());
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "safe-outside"
    );
}

#[cfg(unix)]
#[test]
fn mutating_operations_refuse_symlink_escapes_and_remove_symlinks_without_following() {
    use std::os::unix::fs::symlink;

    let sb = Sandbox::new("sym-mutate");
    let ws = sb.dir("ws");
    let outside = sb.dir("outside");
    sb.write(&outside, "victim.txt", b"do-not-touch");
    symlink(&outside, ws.join("out-dir")).unwrap();
    symlink(outside.join("victim.txt"), ws.join("out-file")).unwrap();
    let p = path_str(&ws);

    // Creating or writing through an escaping symlink directory is refused.
    assert_eq!(
        files(
            &ws,
            &json!({"action": "create", "project": p, "path": "out-dir/pwn.txt", "kind": "file"})
        ),
        Err("operation_restricted")
    );
    assert!(!outside.join("pwn.txt").exists());
    assert_eq!(
        files(
            &ws,
            &json!({
                "action": "write",
                "project": p,
                "path": "out-file",
                "version": sha256_hex(b"do-not-touch"),
                "text": "overwritten",
                "editor": true,
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        fs::read_to_string(outside.join("victim.txt")).unwrap(),
        "do-not-touch"
    );

    // Deleting a symlink removes only the link, leaving the outside directory intact.
    let del = files(
        &ws,
        &json!({
            "action": "delete",
            "project": p,
            "paths": ["out-dir", "out-file"],
            "permanently": true,
            "confirmed": true,
        }),
    )
    .unwrap();
    assert_eq!(del["status"], "done");
    assert!(ws.join("out-dir").symlink_metadata().is_err());
    assert!(ws.join("out-file").symlink_metadata().is_err());
    assert_eq!(
        fs::read_to_string(outside.join("victim.txt")).unwrap(),
        "do-not-touch"
    );
}

fn run_git_fixture(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn git fixture");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_repo(dir: &Path) {
    run_git_fixture(dir, &["init", "-b", "main"]);
    run_git_fixture(dir, &["config", "user.email", "fixture@example.invalid"]);
    run_git_fixture(dir, &["config", "user.name", "Fixture"]);
    run_git_fixture(dir, &["config", "commit.gpgSign", "false"]);
}

fn write_sessions_store(profile: &Path, sessions: Value) {
    let state = profile.join("state");
    fs::create_dir_all(&state).expect("create state dir");
    fs::write(
        state.join("sessions.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "sessions": sessions,
        }))
        .unwrap(),
    )
    .expect("write sessions.json");
}

#[test]
fn git_changes_list_search_and_launcher_stay_read_only_without_writing_index() {
    let sb = Sandbox::new("git-read-only");
    let profile = sb.dir("profile");
    let repo = sb.dir("repo");
    let secondary = sb.dir("secondary");
    let unlisted = sb.dir("unlisted");
    let sub = repo.join("packages/app");
    fs::create_dir_all(&sub).unwrap();

    init_git_repo(&repo);
    sb.write(&repo, ".gitignore", b"build/\nignored.log\n");
    sb.write(&repo, "README.md", b"# Repo\nhello world\n");
    sb.write(
        &repo,
        "packages/app/mod.rs",
        b"pub fn run() {}\n// --flag\n",
    );
    sb.write(&repo, "old.txt", b"line1\nline2\n");
    sb.write(&repo, ".env", b"TOKEN=hello-secret-value\n");
    run_git_fixture(
        &repo,
        &[
            "add",
            ".gitignore",
            "README.md",
            "packages/app/mod.rs",
            "old.txt",
            ".env",
        ],
    );
    run_git_fixture(&repo, &["commit", "-m", "initial"]);

    // Non-git directory returns empty changes cleanly.
    let sec_str = path_str(&secondary);
    let repo_str = path_str(&repo);
    let unlisted_str = path_str(&unlisted);
    assert_eq!(
        files(
            &secondary,
            &json!({"action": "changes", "project": sec_str})
        )
        .unwrap(),
        json!({"files": [], "truncated": false})
    );

    // Clean git repo: launcher reports branch + clean: true + top-level roots.
    let clean_launcher = files(&repo, &json!({"action": "launcher", "project": repo_str})).unwrap();
    assert_eq!(clean_launcher["branch"], "main");
    assert_eq!(clean_launcher["clean"], true);
    assert_eq!(clean_launcher["changes"], json!([]));
    assert!(
        clean_launcher["roots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "packages" && r["folder"] == true)
    );

    // Introduce tracked modification, rename, untracked text/binary, ignored files, empty folder.
    sb.write(
        &repo,
        "packages/app/mod.rs",
        b"pub fn run() {}\n// --flag\npub fn extra() {}\n",
    );
    run_git_fixture(&repo, &["mv", "old.txt", "renamed.txt"]);
    sb.write(&repo, "notes.txt", b"alpha\nbeta\ngamma");
    sb.write(&repo, "blob.bin", b"\x00\x01\x02\x03");
    sb.write(&repo, "build/out.js", b"ignored artifact\n");
    sb.write(&repo, "ignored.log", b"ignored hello\n");
    fs::create_dir_all(repo.join("empty-dir")).unwrap();

    // Place a pre-existing `.git/index.lock` AND snapshot `.git/index` bytes so we prove
    // read-only operations never attempt to lock or modify `.git/index`.
    let index_path = repo.join(".git/index");
    let index_before = fs::read(&index_path).unwrap();
    let lock_path = repo.join(".git/index.lock");
    fs::write(&lock_path, b"held-by-test").unwrap();

    // `changes` succeeds even while `.git/index.lock` exists.
    let changes = files(&repo, &json!({"action": "changes", "project": repo_str})).unwrap();
    assert_eq!(changes["truncated"], false);
    let changed_files = changes["files"].as_array().unwrap();
    let find_change = |p: &str| changed_files.iter().find(|f| f["path"] == p).cloned();

    let mod_entry = find_change("packages/app/mod.rs").expect("modified tracked file");
    assert_eq!(mod_entry["status"], "modified");
    assert_eq!(mod_entry["insertions"], 1);
    assert_eq!(mod_entry["deletions"], 0);

    let ren_entry = find_change("renamed.txt").expect("renamed file");
    assert_eq!(ren_entry["status"], "renamed");
    assert_eq!(ren_entry["oldPath"], "old.txt");

    let untracked_txt = find_change("notes.txt").expect("untracked text file");
    assert_eq!(untracked_txt["status"], "untracked");
    assert_eq!(untracked_txt["insertions"], 3);
    assert_eq!(untracked_txt["deletions"], 0);

    let untracked_bin = find_change("blob.bin").expect("untracked binary file");
    assert_eq!(untracked_bin["status"], "untracked");
    assert_eq!(untracked_bin["insertions"], Value::Null);
    assert_eq!(untracked_bin["deletions"], Value::Null);

    // `list` inside Git repo returns tracked + untracked, empty folders, ignored entries & digest.
    let listed = files(&repo, &json!({"action": "list", "project": repo_str})).unwrap();
    let paths: Vec<&str> = listed["paths"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(paths.contains(&"README.md"));
    assert!(paths.contains(&"notes.txt"));
    assert!(paths.contains(&"renamed.txt"));
    assert!(!paths.contains(&"ignored.log"));
    assert!(!paths.contains(&"build/out.js"));
    assert_eq!(listed["folders"], json!(["empty-dir"]));
    assert_eq!(listed["ignored"], json!(["ignored.log"]));
    assert_eq!(listed["ignoredFolders"], json!(["build"]));
    let digest = listed["digest"].as_str().unwrap().to_owned();
    assert_eq!(digest.len(), 32);

    let unchanged = files(
        &repo,
        &json!({"action": "list", "project": repo_str, "known": digest}),
    )
    .unwrap();
    assert_eq!(unchanged["unchanged"], true);
    assert_eq!(unchanged["digest"], digest);

    // `search` inside Git repo finds tracked + untracked, handles leading `-` queries,
    // skips ignored files and `.env` sensitive files.
    let searched = files(
        &repo,
        &json!({"action": "search", "project": repo_str, "query": "HELLO"}),
    )
    .unwrap();
    assert_eq!(searched["truncated"], false);
    assert_eq!(
        searched["matches"],
        json!([{"path": "README.md", "line": 2, "text": "hello world"}])
    );

    let dash_search = files(
        &repo,
        &json!({"action": "search", "project": repo_str, "query": "--flag"}),
    )
    .unwrap();
    assert_eq!(
        dash_search["matches"],
        json!([{"path": "packages/app/mod.rs", "line": 2, "text": "// --flag"}])
    );

    let no_match = files(
        &repo,
        &json!({"action": "search", "project": repo_str, "query": "nonexistent-needle-xyz"}),
    )
    .unwrap();
    assert_eq!(no_match, json!({"matches": [], "truncated": false}));

    // `launcher` in a subfolder strips the subfolder prefix and filters out sibling changes.
    let sub_str = path_str(&sub);
    let sub_launcher = files(&sub, &json!({"action": "launcher", "project": sub_str})).unwrap();
    assert_eq!(sub_launcher["branch"], "main");
    assert_eq!(sub_launcher["clean"], false);
    assert_eq!(sub_launcher["roots"], json!([]));
    let sub_changes = sub_launcher["changes"].as_array().unwrap();
    assert_eq!(sub_changes.len(), 1);
    assert_eq!(sub_changes[0]["path"], "mod.rs");
    assert_eq!(sub_changes[0]["oldPath"], Value::Null);

    // Verify `.git/index` and `.git/index.lock` were completely untouched.
    assert_eq!(fs::read(&index_path).unwrap(), index_before);
    assert_eq!(fs::read(&lock_path).unwrap(), b"held-by-test");
    fs::remove_file(&lock_path).unwrap();

    // Multi-root scoping for `changes` and `list`: authorized secondary succeeds, unlisted rejected.
    init_git_repo(&secondary);
    sb.write(&secondary, "sec.txt", b"one\ntwo\n");
    sb.write_projects(
        &profile,
        json!([{
            "path": repo_str,
            "name": "Repo",
            "folders": [sec_str],
            "addedAt": 100,
            "lastOpenedAt": 100
        }]),
    );
    let sec_changes = handle_scoped(
        &profile,
        &repo,
        &repo,
        &json!({"action": "changes", "project": repo_str, "root": sec_str}),
    )
    .unwrap();
    assert_eq!(sec_changes["files"][0]["path"], "sec.txt");
    assert_eq!(sec_changes["files"][0]["insertions"], 2);

    assert_eq!(
        handle_scoped(
            &profile,
            &repo,
            &repo,
            &json!({"action": "changes", "project": repo_str, "root": unlisted_str}),
        ),
        Err("operation_restricted")
    );

    // Real git worktree isolation: worktree sees only its own changes and refuses main repo root.
    let wt_path = sb.root.join("wt-feature");
    run_git_fixture(
        &repo,
        &["worktree", "add", "-b", "feat/wt", &path_str(&wt_path)],
    );
    sb.write(&wt_path, "wt_only.txt", b"worktree line\n");
    let wt_str = path_str(&wt_path);
    let wt_changes = handle_scoped(
        &profile,
        &repo,
        &wt_path,
        &json!({"action": "changes", "project": wt_str}),
    )
    .unwrap();
    assert_eq!(wt_changes["files"].as_array().unwrap().len(), 1);
    assert_eq!(wt_changes["files"][0]["path"], "wt_only.txt");
    assert_eq!(
        handle_scoped(
            &profile,
            &repo,
            &wt_path,
            &json!({"action": "changes", "project": wt_str, "root": repo_str}),
        ),
        Err("operation_restricted")
    );

    // Fail-closed: repo with `[filter "..."]` or `.gitmodules` delegates to host.
    sb.write(&secondary, ".gitmodules", b"[submodule \"x\"]\n");
    assert_eq!(
        files(
            &secondary,
            &json!({"action": "changes", "project": sec_str})
        ),
        Err("needs_host")
    );
    assert_eq!(
        files(&secondary, &json!({"action": "list", "project": sec_str})),
        Err("needs_host")
    );

    // Unborn repository (before first commit): staged file gets --cached numstat,
    // untracked file gets line count.
    let unborn = sb.dir("unborn");
    init_git_repo(&unborn);
    sb.write(&unborn, "staged.txt", b"a\nb\n");
    sb.write(&unborn, "loose.txt", b"x\ny\nz\n");
    run_git_fixture(&unborn, &["add", "staged.txt"]);
    let unborn_str = path_str(&unborn);
    let unborn_changes = files(
        &unborn,
        &json!({"action": "changes", "project": unborn_str}),
    )
    .unwrap();
    let unborn_list = unborn_changes["files"].as_array().unwrap();
    let staged = unborn_list
        .iter()
        .find(|f| f["path"] == "staged.txt")
        .unwrap();
    assert_eq!(staged["status"], "added");
    assert_eq!(staged["insertions"], 2);
    assert_eq!(staged["deletions"], 0);
    let loose = unborn_list
        .iter()
        .find(|f| f["path"] == "loose.txt")
        .unwrap();
    assert_eq!(loose["status"], "untracked");
    assert_eq!(loose["insertions"], 3);
    assert_eq!(loose["deletions"], 0);
}

#[test]
fn agent_folder_and_read_agent_file_enforce_session_scope_and_cold_state() {
    let sb = Sandbox::new("agent-files");
    let profile = sb.dir("profile");
    let proj_a = sb.dir("proj-a");
    let proj_b = sb.dir("proj-b");
    let wt_a = sb.dir("wt-a");
    let home_own = sb.dir("agy-home");
    let home_ide = sb.dir("agy-ide-home");
    let outside = sb.dir("outside");

    let cli_brain = home_own
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("agy-1");
    let other_brain = home_own
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("agy-2");
    fs::create_dir_all(cli_brain.join("notes")).unwrap();
    fs::create_dir_all(&other_brain).unwrap();
    sb.write(&cli_brain, "plan.md", b"# Plan\nBearer abcdef1234567890\n");
    sb.write(&cli_brain, "notes/walkthrough.md", b"# Walkthrough\n");
    sb.write(&cli_brain, "bin.dat", b"\x00\x01\x02");
    sb.write(&other_brain, "plan.md", b"# Other session plan\n");
    sb.write(&outside, "secret.txt", b"outside-secret\n");

    // IDE store detection: `.db` file under `.gemini/antigravity/conversations/`.
    let ide_conv = home_ide
        .join(".gemini")
        .join("antigravity")
        .join("conversations");
    let ide_brain = home_ide
        .join(".gemini")
        .join("antigravity")
        .join("brain")
        .join("ide-9");
    fs::create_dir_all(&ide_conv).unwrap();
    fs::create_dir_all(&ide_brain).unwrap();
    sb.write(&ide_conv, "ide-9.db", b"sqlite");
    sb.write(&ide_brain, "implementation_plan.md", b"# IDE Plan\n");

    let proj_a_str = path_str(&proj_a);
    let proj_b_str = path_str(&proj_b);
    let wt_a_str = path_str(&wt_a);
    let home_own_str = path_str(&home_own);
    let home_ide_str = path_str(&home_ide);

    write_sessions_store(
        &profile,
        json!([
            {
                "id": "s-agy",
                "agentId": "antigravity~work",
                "acpSessionId": "agy-1",
                "configDir": home_own_str,
                "projectPath": proj_a_str,
                "archivedAt": null
            },
            {
                "id": "s-ide",
                "agentId": "antigravity",
                "acpSessionId": "ide-9",
                "configDir": home_ide_str,
                "projectPath": proj_a_str,
                "archivedAt": null
            },
            {
                "id": "s-claude",
                "agentId": "claude-code",
                "acpSessionId": "cc-1",
                "projectPath": proj_a_str,
                "archivedAt": null
            },
            {
                "id": "s-archived",
                "agentId": "antigravity",
                "acpSessionId": "agy-1",
                "configDir": home_own_str,
                "projectPath": proj_a_str,
                "archivedAt": 123456
            },
            {
                "id": "s-wt",
                "agentId": "antigravity",
                "acpSessionId": "agy-1",
                "configDir": home_own_str,
                "projectPath": proj_a_str,
                "archivedAt": null,
                "worktree": {
                    "path": wt_a_str,
                    "branch": "feat/wt",
                    "state": "ready"
                }
            }
        ]),
    );

    // Legacy `handle_scoped` (without explicit session scope) never fabricates `{folder: null}`.
    assert_eq!(
        handle_scoped(
            &profile,
            &proj_a,
            &proj_a,
            &json!({"action": "agentFolder", "project": proj_a_str}),
        ),
        Err("needs_host")
    );

    // Explicit unbound row (`None`): `agentFolder` -> `{folder: null}`, `readAgentFile` -> restricted.
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            None,
            &json!({"action": "agentFolder", "project": proj_a_str}),
        )
        .unwrap(),
        json!({"folder": null})
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            None,
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("plan.md"))}),
        ),
        Err("operation_restricted")
    );

    // Non-antigravity session has no agent folder.
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-claude"),
            &json!({"action": "agentFolder", "project": proj_a_str}),
        )
        .unwrap(),
        json!({"folder": null})
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-claude"),
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("plan.md"))}),
        ),
        Err("operation_restricted")
    );

    // Antigravity CLI session resolves brain folder and reads strictly read-only redacted files.
    let folder_reply = handle_scoped_with_session(
        &profile,
        &proj_a,
        &proj_a,
        Some("s-agy"),
        &json!({"action": "agentFolder", "project": proj_a_str}),
    )
    .unwrap();
    assert_eq!(folder_reply["folder"], path_str(&cli_brain));

    let plan_read = handle_scoped_with_session(
        &profile,
        &proj_a,
        &proj_a,
        Some("s-agy"),
        &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("plan.md"))}),
    )
    .unwrap();
    assert_eq!(plan_read["kind"], "text");
    assert_eq!(plan_read["version"], Value::Null);
    assert_eq!(plan_read["redacted"], true);
    assert_eq!(plan_read["text"], "# Plan\nBearer <redacted>\n");

    let bin_read = handle_scoped_with_session(
        &profile,
        &proj_a,
        &proj_a,
        Some("s-agy"),
        &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("bin.dat"))}),
    )
    .unwrap();
    assert_eq!(bin_read, json!({"kind": "binary", "size": 3}));

    // Missing file inside brain folder -> not_found; directory -> invalid_request; tilde -> invalid_request.
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("missing.md"))}),
        ),
        Err("not_found")
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("notes"))}),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": "~/plan.md"}),
        ),
        Err("invalid_request")
    );

    // Refuses other session's folder, `..` traversal, outside file, workspace mismatch, archived session.
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&other_brain.join("plan.md"))}),
        ),
        Err("operation_restricted")
    );
    let traversal = format!(
        "{}{}..{}agy-2{}plan.md",
        path_str(&cli_brain),
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "readAgentFile", "project": proj_a_str, "path": traversal}),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_b,
            &proj_b,
            Some("s-agy"),
            &json!({"action": "agentFolder", "project": proj_b_str}),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-archived"),
            &json!({"action": "agentFolder", "project": proj_a_str}),
        ),
        Err("session_closed")
    );

    // IDE trajectory store resolves `.gemini/antigravity/brain/<id>`.
    let ide_folder = handle_scoped_with_session(
        &profile,
        &proj_a,
        &proj_a,
        Some("s-ide"),
        &json!({"action": "agentFolder", "project": proj_a_str}),
    )
    .unwrap();
    assert_eq!(ide_folder["folder"], path_str(&ide_brain));

    // Worktree-bound session authorizes only against its worktree root.
    let wt_folder = handle_scoped_with_session(
        &profile,
        &proj_a,
        &wt_a,
        Some("s-wt"),
        &json!({"action": "agentFolder", "project": wt_a_str}),
    )
    .unwrap();
    assert_eq!(wt_folder["folder"], path_str(&cli_brain));
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-wt"),
            &json!({"action": "agentFolder", "project": proj_a_str}),
        ),
        Err("operation_restricted")
    );

    // Non-empty `running-sessions.json` delegates to host (never fabricates cold state).
    fs::write(
        profile.join("state/running-sessions.json"),
        serde_json::to_vec(&json!({"version": 1, "sessions": ["s-agy"]})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "agentFolder", "project": proj_a_str}),
        ),
        Err("needs_host")
    );
    fs::remove_file(profile.join("state/running-sessions.json")).unwrap();

    // `sessions-unreadable.json` delegates to host.
    fs::write(profile.join("state/sessions-unreadable.json"), b"{}").unwrap();
    assert_eq!(
        handle_scoped_with_session(
            &profile,
            &proj_a,
            &proj_a,
            Some("s-agy"),
            &json!({"action": "agentFolder", "project": proj_a_str}),
        ),
        Err("needs_host")
    );
    fs::remove_file(profile.join("state/sessions-unreadable.json")).unwrap();

    // Symlink / Windows junction inside brain folder pointing outside is refused.
    #[cfg(windows)]
    {
        let link = cli_brain.join("escape-dir");
        if std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status()
            .is_ok_and(|s| s.success())
        {
            assert_eq!(
                handle_scoped_with_session(
                    &profile,
                    &proj_a,
                    &proj_a,
                    Some("s-agy"),
                    &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&link.join("secret.txt"))}),
                ),
                Err("operation_restricted")
            );
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.join("secret.txt"), cli_brain.join("leak.md")).unwrap();
        assert_eq!(
            handle_scoped_with_session(
                &profile,
                &proj_a,
                &proj_a,
                Some("s-agy"),
                &json!({"action": "readAgentFile", "project": proj_a_str, "path": path_str(&cli_brain.join("leak.md"))}),
            ),
            Err("operation_restricted")
        );
    }
}

#[test]
fn stat_outside_validates_local_paths_and_blocks_network_and_device_paths() {
    let sb = Sandbox::new("stat-outside");
    let ws = sb.dir("ws");
    let ext_dir = sb.dir("ext");
    sb.write(&ext_dir, "note.md", b"hello\n");
    let p = path_str(&ws);
    let note = path_str(&ext_dir.join("note.md"));
    let folder = path_str(&ext_dir);
    let missing = path_str(&ext_dir.join("nope.md"));

    let st_file = files(
        &ws,
        &json!({"action": "statOutside", "project": p, "path": note}),
    )
    .unwrap();
    assert_eq!(st_file["kind"], "file");

    let st_dir = files(
        &ws,
        &json!({"action": "statOutside", "project": p, "path": folder}),
    )
    .unwrap();
    assert_eq!(st_dir["kind"], "folder");

    assert_eq!(
        files(
            &ws,
            &json!({"action": "statOutside", "project": p, "path": missing}),
        )
        .unwrap(),
        Value::Null
    );

    for unsafe_path in [
        r"\\server\share\a.txt",
        "//evil/share/a.txt",
        r"\??\C:\Windows\System32",
        "relative/file.txt",
        "C:\\tmp\\CON",
        "/dev/null",
        "/net/evil/share",
    ] {
        assert_eq!(
            files(
                &ws,
                &json!({"action": "statOutside", "project": p, "path": unsafe_path}),
            )
            .unwrap(),
            Value::Null,
            "expected null for unsafe outside path: {unsafe_path}"
        );
    }

    // Verify cross-platform `is_plain_local_path` rules explicitly.
    assert!(outside::is_plain_local_path(
        r"C:\Users\dev\a.txt",
        true,
        false
    ));
    assert!(!outside::is_plain_local_path(
        r"\\server\share\a",
        true,
        false
    ));
    assert!(!outside::is_plain_local_path(
        r"C:\tmp\NUL.txt",
        true,
        false
    ));
    assert!(outside::is_plain_local_path(
        "/tmp/demo/a.txt",
        false,
        false
    ));
    assert!(!outside::is_plain_local_path("/net/share/a", false, false));
    assert!(!outside::is_plain_local_path(
        "/proc/1/status",
        false,
        false
    ));
    assert!(!outside::is_plain_local_path("/home/alice", false, true));
    assert!(!outside::is_plain_local_path(
        "/System/Volumes/Data/net/share",
        false,
        true
    ));
}

fn git_head_oid(repo: &Path) -> String {
    git_read::run_git_ro(repo, &["rev-parse", "HEAD"])
        .expect("rev-parse HEAD")
        .trim()
        .to_owned()
}

fn minimal_wav(body_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + body_len);
    let data_size = body_len as u32;
    let riff_size = 36u32.saturating_add(data_size);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..body_len {
        out.push(((i * 31) & 0xff) as u8);
    }
    out
}

fn minimal_ebml(doc_type: &[u8]) -> Vec<u8> {
    let mut header = Vec::new();
    // DocType element ID 0x4282 + 1-byte VINT length + ASCII docType.
    header.extend_from_slice(&[0x42, 0x82, 0x80 | (doc_type.len() as u8)]);
    header.extend_from_slice(doc_type);
    let mut out = vec![0x1a, 0x45, 0xdf, 0xa3, 0x80 | (header.len() as u8)];
    out.extend_from_slice(&header);
    out
}

#[test]
fn diff_handles_working_tree_commits_renames_redaction_binary_and_large_patches() {
    let sb = Sandbox::new("files-diff");
    let non_git = sb.dir("non-git");
    sb.write(&non_git, "plain.txt", b"hello\n");
    let repo = sb.dir("repo");
    init_git_repo(&repo);
    let repo_str = path_str(&repo);

    // Non-git workspace returns terminal `request_failed` (never `needs_host`).
    assert_eq!(
        files(
            &non_git,
            &json!({"action": "diff", "project": path_str(&non_git), "path": "plain.txt"})
        ),
        Err("request_failed")
    );

    // Unborn repository working-tree diff shows untracked/staged file as pure additions.
    sb.write(&repo, "init.txt", b"first\nsecond\n");
    let unborn = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "init.txt"}),
    )
    .unwrap();
    assert_eq!(unborn["kind"], "text");
    assert_eq!(unborn["partial"], false);
    assert_eq!(unborn["additions"], 2);
    assert_eq!(unborn["deletions"], 0);
    assert_eq!(unborn["hunks"][0]["oldStart"], 0);
    assert_eq!(unborn["hunks"][0]["newStart"], 1);
    assert_eq!(
        unborn["encoding"],
        json!({"before": null, "after": "utf-8", "chosen": null})
    );

    // Create initial root commit.
    let prefix = "same\n".repeat(10);
    let initial_app = format!("{prefix}old line\nend\n");
    let large_base: String = (0..70_000)
        .map(|i| format!("row-{i:06}-payload\n"))
        .collect();
    assert!(large_base.len() > 1024 * 1024);

    sb.write(&repo, "src/app.txt", initial_app.as_bytes());
    sb.write(&repo, "rename-me.txt", b"alpha\nbeta\n");
    sb.write(&repo, "delete-me.txt", b"bye\n");
    sb.write(&repo, "bin.dat", b"\x00\x01\x02\x03");
    sb.write(&repo, "big.txt", large_base.as_bytes());
    sb.write(&repo, ".env", b"API_KEY=sk-1234567890abcdef123456\n");
    run_git_fixture(&repo, &["add", "."]);
    run_git_fixture(&repo, &["commit", "-m", "root commit"]);
    let root_oid = git_head_oid(&repo);

    // Second commit modifies src/app.txt and renames rename-me.txt -> moved.txt.
    let commit2_app = format!("{prefix}v2 line\nend\n");
    sb.write(&repo, "src/app.txt", commit2_app.as_bytes());
    run_git_fixture(&repo, &["mv", "rename-me.txt", "moved.txt"]);
    sb.write(&repo, "moved.txt", b"alpha\nbeta-v2\n");
    run_git_fixture(&repo, &["add", "src/app.txt", "moved.txt"]);
    run_git_fixture(&repo, &["commit", "-m", "second commit"]);
    let commit2_oid = git_head_oid(&repo);

    // Branch + merge commit to verify first-parent diffing.
    run_git_fixture(&repo, &["checkout", "-b", "side", &root_oid]);
    sb.write(&repo, "side.txt", b"from-side\n");
    run_git_fixture(&repo, &["add", "side.txt"]);
    run_git_fixture(&repo, &["commit", "-m", "side commit"]);
    run_git_fixture(&repo, &["checkout", "main"]);
    run_git_fixture(&repo, &["merge", "--no-ff", "side", "-m", "merge side"]);
    let merge_oid = git_head_oid(&repo);

    let index_mtime_before = fs::metadata(repo.join(".git/index"))
        .unwrap()
        .modified()
        .unwrap();

    // Unmodified file returns `same`.
    let same = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "src/app.txt"}),
    )
    .unwrap();
    assert_eq!(
        same,
        json!({
            "kind": "same",
            "path": "src/app.txt",
            "encoding": {"before": "utf-8", "after": "utf-8", "chosen": null},
        })
    );

    // CRLF/LF-only difference returns `same`.
    sb.write(
        &repo,
        "src/app.txt",
        commit2_app.replace('\n', "\r\n").as_bytes(),
    );
    let crlf_same = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "src/app.txt"}),
    )
    .unwrap();
    assert_eq!(crlf_same["kind"], "same");

    // Working-tree modification with context, secret redaction, and bidi stripping.
    let modified_app = format!("{prefix}token=supersecretvalue123 \u{202E}visible\nend\n");
    sb.write(&repo, "src/app.txt", modified_app.as_bytes());
    let wt_diff = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "src/app.txt"}),
    )
    .unwrap();
    assert_eq!(wt_diff["kind"], "text");
    assert_eq!(wt_diff["partial"], false);
    assert_eq!(wt_diff["additions"], 1);
    assert_eq!(wt_diff["deletions"], 1);
    assert_eq!(wt_diff["hunks"].as_array().unwrap().len(), 1);
    assert_eq!(wt_diff["hunks"][0]["oldStart"], 8);
    assert_eq!(wt_diff["hunks"][0]["oldLines"], 5);
    let lines = wt_diff["hunks"][0]["lines"].as_array().unwrap();
    assert_eq!(lines[3]["kind"], "remove");
    assert_eq!(lines[3]["text"], "v2 line");
    assert_eq!(lines[4]["kind"], "add");
    assert_eq!(lines[4]["text"], "token=<redacted> visible");
    assert!(!lines[4]["text"].as_str().unwrap().contains('\u{202E}'));

    // Deleted working-tree file.
    fs::remove_file(repo.join("delete-me.txt")).unwrap();
    let del_diff = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "delete-me.txt"}),
    )
    .unwrap();
    assert_eq!(del_diff["kind"], "text");
    assert_eq!(del_diff["additions"], 0);
    assert_eq!(del_diff["deletions"], 1);
    assert_eq!(
        del_diff["encoding"],
        json!({"before": "utf-8", "after": null, "chosen": null})
    );

    // Working-tree rename via `oldPath`.
    sb.write(&repo, "moved-again.txt", b"alpha\nbeta-v3\n");
    let wt_rename = files(
        &repo,
        &json!({
            "action": "diff",
            "project": repo_str,
            "path": "moved-again.txt",
            "oldPath": "moved.txt",
        }),
    )
    .unwrap();
    assert_eq!(wt_rename["kind"], "text");
    assert_eq!(wt_rename["oldPath"], "moved.txt");
    assert_eq!(wt_rename["additions"], 1);
    assert_eq!(wt_rename["deletions"], 1);

    // Binary file returns `kind: "binary"`.
    sb.write(&repo, "bin.dat", b"\x00\x09\x08\x07");
    let bin_diff = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "bin.dat"}),
    )
    .unwrap();
    assert_eq!(bin_diff["kind"], "binary");

    // >1 MiB modified file uses bounded unified patch fallback (`partial: true`).
    let large_mod = large_base.replacen("row-035000-payload", "row-035000-updated", 1);
    sb.write(&repo, "big.txt", large_mod.as_bytes());
    let big_patch = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "big.txt"}),
    )
    .unwrap();
    assert_eq!(big_patch["kind"], "text");
    assert_eq!(big_patch["partial"], true);
    assert_eq!(big_patch["additions"], 1);
    assert_eq!(big_patch["deletions"], 1);
    assert_eq!(big_patch["truncated"], false);

    // >1 MiB change with a >4000-char line reports `long-lines`.
    let huge_line = format!("{}{}\n", large_base, "x".repeat(4_500));
    sb.write(&repo, "big.txt", huge_line.as_bytes());
    let long_lines = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "big.txt"}),
    )
    .unwrap();
    assert_eq!(
        long_lines,
        json!({"kind": "too-large", "path": "big.txt", "reason": "long-lines"})
    );

    // >1 MiB untracked (single-sided) file reports `file-too-large`.
    sb.write(&repo, "huge-new.txt", large_base.as_bytes());
    let single_large = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "huge-new.txt"}),
    )
    .unwrap();
    assert_eq!(
        single_large,
        json!({"kind": "too-large", "path": "huge-new.txt", "reason": "file-too-large"})
    );

    // One-sided 2,500-line addition keeps full count & truncates hunks at 2,000 lines.
    sb.write(&repo, "many-add.txt", "insert\n".repeat(2_500).as_bytes());
    let inserted = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "many-add.txt"}),
    )
    .unwrap();
    assert_eq!(inserted["kind"], "text");
    assert_eq!(inserted["additions"], 2_500);
    assert_eq!(inserted["deletions"], 0);
    assert_eq!(inserted["truncated"], true);
    assert_eq!(
        inserted["hunks"][0]["lines"].as_array().unwrap().len(),
        2_000
    );
    assert_eq!(inserted["hunks"][0]["oldStart"], 0);

    // Over-budget 20,001-line addition returns `too-large` (`diff-too-large`).
    sb.write(&repo, "over-lines.txt", "a\n".repeat(20_001).as_bytes());
    let over_lines = files(
        &repo,
        &json!({"action": "diff", "project": repo_str, "path": "over-lines.txt"}),
    )
    .unwrap();
    assert_eq!(
        over_lines,
        json!({"kind": "too-large", "path": "over-lines.txt", "reason": "diff-too-large"})
    );

    // Historical commits: root commit (short hex ref), rename commit, merge commit first-parent.
    let short_root = &root_oid[..7];
    let root_diff = files(
        &repo,
        &json!({
            "action": "diff",
            "project": repo_str,
            "path": "init.txt",
            "ref": short_root,
        }),
    )
    .unwrap();
    assert_eq!(root_diff["kind"], "text");
    assert_eq!(root_diff["ref"], short_root);
    assert_eq!(root_diff["additions"], 2);
    assert_eq!(root_diff["deletions"], 0);

    let commit_rename = files(
        &repo,
        &json!({
            "action": "diff",
            "project": repo_str,
            "path": "moved.txt",
            "oldPath": "rename-me.txt",
            "ref": commit2_oid,
        }),
    )
    .unwrap();
    assert_eq!(commit_rename["kind"], "text");
    assert_eq!(commit_rename["oldPath"], "rename-me.txt");
    assert_eq!(commit_rename["additions"], 1);
    assert_eq!(commit_rename["deletions"], 1);

    let merge_diff = files(
        &repo,
        &json!({
            "action": "diff",
            "project": repo_str,
            "path": "side.txt",
            "ref": merge_oid,
        }),
    )
    .unwrap();
    assert_eq!(merge_diff["kind"], "text");
    assert_eq!(merge_diff["additions"], 1);
    assert_eq!(merge_diff["deletions"], 0);

    // Sensitive files, invalid refs, unknown refs, and non-UTF-8 / UTF-16 handling.
    assert_eq!(
        files(
            &repo,
            &json!({"action": "diff", "project": repo_str, "path": ".env"})
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        files(
            &repo,
            &json!({"action": "diff", "project": repo_str, "path": "init.txt", "oldPath": ".env"})
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        files(
            &repo,
            &json!({"action": "diff", "project": repo_str, "path": "init.txt", "ref": "HEAD~1"})
        ),
        Err("invalid_request")
    );
    assert_eq!(
        files(
            &repo,
            &json!({"action": "diff", "project": repo_str, "path": "init.txt", "ref": "deadbeef"})
        ),
        Err("needs_host")
    );
    sb.write(&repo, "gbk.txt", &[0xd6, 0xd0, 0xce, 0xc4]);
    assert_eq!(
        files(
            &repo,
            &json!({"action": "diff", "project": repo_str, "path": "gbk.txt"})
        ),
        Err("needs_host")
    );
    sb.write(&repo, "u16.txt", b"\xff\xfeh\x00i\x00");
    assert_eq!(
        files(
            &repo,
            &json!({"action": "diff", "project": repo_str, "path": "u16.txt"})
        ),
        Err("needs_host")
    );

    // Read-only guarantee: `.git/index` was not rewritten and no lockfile remains.
    assert!(!repo.join(".git/index.lock").exists());
    let index_mtime_after = fs::metadata(repo.join(".git/index"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(index_mtime_before, index_mtime_after);
}

#[test]
fn diff_enforces_multi_root_worktree_encoding_and_special_repo_config_guards() {
    let sb = Sandbox::new("files-diff-guards");
    let profile = sb.dir("profile");
    let primary = sb.dir("primary");
    let secondary = sb.dir("secondary");
    let unlisted = sb.dir("unlisted");
    let wt = sb.dir("wt");

    init_git_repo(&primary);
    sb.write(&primary, "sub/inner.txt", b"one\n");
    run_git_fixture(&primary, &["add", "."]);
    run_git_fixture(&primary, &["commit", "-m", "init primary"]);
    sb.write(&primary, "sub/inner.txt", b"two\n");

    init_git_repo(&secondary);
    sb.write(&secondary, "sec.txt", b"before\n");
    run_git_fixture(&secondary, &["add", "."]);
    run_git_fixture(&secondary, &["commit", "-m", "init secondary"]);
    sb.write(&secondary, "sec.txt", b"after\n");

    init_git_repo(&wt);
    sb.write(&wt, "wt.txt", b"v1\n");
    run_git_fixture(&wt, &["add", "."]);
    run_git_fixture(&wt, &["commit", "-m", "init wt"]);
    sb.write(&wt, "wt.txt", b"v2\n");

    sb.write_projects(
        &profile,
        json!([{
            "path": path_str(&primary),
            "folders": [path_str(&secondary)],
        }]),
    );

    let pri_str = path_str(&primary);
    let sec_str = path_str(&secondary);
    let unl_str = path_str(&unlisted);
    let wt_str = path_str(&wt);

    // Authorized secondary root diff works natively; unlisted root is rejected.
    let sec_diff = handle_scoped(
        &profile,
        &primary,
        &primary,
        &json!({
            "action": "diff",
            "project": pri_str,
            "root": sec_str,
            "path": "sec.txt",
        }),
    )
    .unwrap();
    assert_eq!(sec_diff["kind"], "text");
    assert_eq!(sec_diff["additions"], 1);
    assert_eq!(sec_diff["deletions"], 1);

    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({
                "action": "diff",
                "project": pri_str,
                "root": unl_str,
                "path": "sec.txt",
            }),
        ),
        Err("operation_restricted")
    );

    // Worktree session can diff itself, never pivot to primary or secondary root.
    let wt_diff = handle_scoped(
        &profile,
        &primary,
        &wt,
        &json!({"action": "diff", "project": wt_str, "path": "wt.txt"}),
    )
    .unwrap();
    assert_eq!(wt_diff["kind"], "text");
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &wt,
            &json!({"action": "diff", "project": wt_str, "root": sec_str, "path": "sec.txt"}),
        ),
        Err("operation_restricted")
    );

    // Subdirectory of an outer git repo delegates via `needs_host`.
    let sub_dir = primary.join("sub");
    assert_eq!(
        files(
            &sub_dir,
            &json!({"action": "diff", "project": path_str(&sub_dir), "path": "inner.txt"})
        ),
        Err("needs_host")
    );

    // Encoding override in `file-encodings.json` delegates via `needs_host`.
    let sec_key = trim_trailing_separators(&path_key_for(&sec_str, cfg!(windows)), cfg!(windows));
    let mut projects_map = Map::new();
    projects_map.insert(
        sec_key,
        json!({
            "encoding": null,
            "files": { "sec.txt": { "encoding": "gb18030", "at": 1 } },
        }),
    );
    fs::write(
        profile.join("state/file-encodings.json"),
        serde_json::to_vec(&json!({"version": 1, "projects": projects_map})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        handle_scoped(
            &profile,
            &primary,
            &primary,
            &json!({"action": "diff", "project": pri_str, "root": sec_str, "path": "sec.txt"}),
        ),
        Err("needs_host")
    );
    fs::remove_file(profile.join("state/file-encodings.json")).unwrap();

    // `.gitattributes` with `filter=lfs` or `working-tree-encoding` delegates via `needs_host`.
    sb.write(&secondary, ".gitattributes", b"sec.txt filter=lfs\n");
    assert_eq!(
        files(
            &secondary,
            &json!({"action": "diff", "project": sec_str, "path": "sec.txt"})
        ),
        Err("needs_host")
    );
    sb.write(
        &secondary,
        ".gitattributes",
        b"sec.txt working-tree-encoding=UTF-16LE\n",
    );
    assert_eq!(
        files(
            &secondary,
            &json!({"action": "diff", "project": sec_str, "path": "sec.txt"})
        ),
        Err("needs_host")
    );
    fs::remove_file(secondary.join(".gitattributes")).unwrap();

    // `.gitmodules` and repo `[filter]` / `[include]` config delegate via `needs_host`.
    sb.write(&secondary, ".gitmodules", b"[submodule \"x\"]\n");
    assert_eq!(
        files(
            &secondary,
            &json!({"action": "diff", "project": sec_str, "path": "sec.txt"})
        ),
        Err("needs_host")
    );
    fs::remove_file(secondary.join(".gitmodules")).unwrap();

    let cfg_path = secondary.join(".git/config");
    let orig_cfg = fs::read_to_string(&cfg_path).unwrap();
    fs::write(
        &cfg_path,
        format!("{orig_cfg}\n[filter \"demo\"]\n\tclean = cat\n"),
    )
    .unwrap();
    assert_eq!(
        files(
            &secondary,
            &json!({"action": "diff", "project": sec_str, "path": "sec.txt"})
        ),
        Err("needs_host")
    );
    fs::write(&cfg_path, orig_cfg).unwrap();
}

#[test]
fn viewer_part_streams_media_chunks_and_enforces_isolation_limits_and_ttl() {
    let sb = Sandbox::new("viewer-part");
    let profile = sb.dir("profile");
    let primary = sb.dir("primary");
    let secondary = sb.dir("secondary");
    let wt = sb.dir("wt");
    let outside = sb.dir("outside");

    let big_wav = minimal_wav(1_200_000);
    let pdf_bytes = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n%%EOF\n".to_vec();
    let mp4_bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp41".to_vec();
    let mov_bytes = b"\x00\x00\x00\x14ftypqt  \x00\x00\x00\x00qt  ".to_vec();
    let m4a_bytes = b"\x00\x00\x00\x14ftypM4A \x00\x00\x00\x00M4A ".to_vec();
    let ogg_bytes = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
    let flac_bytes = b"fLaC\x00\x00\x00\x22".to_vec();
    let mp3_bytes = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
    let webm_bytes = minimal_ebml(b"webm");
    let mkv_bytes = minimal_ebml(b"matroska");

    sb.write(&primary, "audio/long.wav", &big_wav);
    sb.write(&primary, "docs/spec.pdf", &pdf_bytes);
    sb.write(&primary, "video/demo.mp4", &mp4_bytes);
    sb.write(&primary, "video/clip.mov", &mov_bytes);
    sb.write(&primary, "audio/track.m4a", &m4a_bytes);
    sb.write(&primary, "audio/voice.ogg", &ogg_bytes);
    sb.write(&primary, "audio/lossless.flac", &flac_bytes);
    sb.write(&primary, "audio/song.mp3", &mp3_bytes);
    sb.write(&primary, "video/screen.webm", &webm_bytes);
    sb.write(&primary, "audio/voice.weba", &webm_bytes);
    sb.write(&primary, "video/movie.mkv", &mkv_bytes);
    sb.write(
        &primary,
        "img/logo.png",
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
    );
    sb.write(&primary, "docs/spoof.pdf", b"not actually a pdf\n");
    sb.write(&primary, "audio/spoof.wav", b"not a wav\n");
    sb.write(&primary, "docs/empty.pdf", b"");
    sb.write(&primary, "docs/report.docx", b"PK\x03\x04dummy");
    sb.write(&primary, ".env", b"%PDF-1.7\nSECRET=1\n");
    sb.write(&secondary, "docs/sec.pdf", &pdf_bytes);
    sb.write(&wt, "docs/wt.pdf", &pdf_bytes);
    sb.write(&outside, "secret.pdf", &pdf_bytes);

    // Oversized valid PDF (> 25,000,000 bytes) via set_len without writing 25 MB.
    let huge_pdf = primary.join("docs/huge.pdf");
    {
        let mut f = fs::File::create(&huge_pdf).unwrap();
        std::io::Write::write_all(&mut f, b"%PDF-1.7\n").unwrap();
        f.set_len(25_000_001).unwrap();
    }

    sb.write_projects(
        &profile,
        json!([{
            "path": path_str(&primary),
            "folders": [path_str(&secondary)],
        }]),
    );

    let pri_str = path_str(&primary);
    let sec_str = path_str(&secondary);
    let wt_str = path_str(&wt);

    // Stateless entry points must delegate `viewerPart` via `needs_host`.
    let req_wav = json!({
        "action": "viewerPart",
        "project": pri_str,
        "path": "audio/long.wav",
        "offset": 0,
        "stream": null,
    });
    assert_eq!(files(&primary, &req_wav), Err("needs_host"));
    assert_eq!(
        handle_scoped_with_session(&profile, &primary, &primary, Some("s1"), &req_wav),
        Err("needs_host")
    );

    let mut svc = Files::new();

    // Rejects images, office docs, spoofed headers, empty files, sensitive files, missing files, oversized PDFs.
    for (rel, expected_err) in [
        ("img/logo.png", "operation_restricted"),
        ("docs/spoof.pdf", "operation_restricted"),
        ("audio/spoof.wav", "operation_restricted"),
        ("docs/empty.pdf", "operation_restricted"),
        ("docs/report.docx", "operation_restricted"),
        (".env", "operation_restricted"),
        ("docs", "operation_restricted"),
        ("docs/missing.pdf", "not_found"),
        ("docs/huge.pdf", "text_too_long"),
    ] {
        assert_eq!(
            svc.handle_scoped_with_session(
                &profile,
                &primary,
                &primary,
                1,
                Some("s1"),
                &json!({
                    "action": "viewerPart",
                    "project": pri_str,
                    "path": rel,
                    "offset": 0,
                    "stream": null,
                }),
            ),
            Err(expected_err),
            "viewerPart on {rel}"
        );
    }

    // Multi-chunk streaming of >1 MiB WAV + strict isolation on bad continuations.
    let first = svc
        .handle_scoped_with_session(&profile, &primary, &primary, 1, Some("s1"), &req_wav)
        .unwrap();
    let stream = first["stream"].as_str().unwrap().to_owned();
    assert_eq!(stream.len(), 36);
    assert_eq!(first["mimeType"], "audio/wav");
    assert_eq!(first["offset"], 0);
    assert_eq!(first["end"], 512 * 1024);
    assert_eq!(first["size"], big_wav.len());

    // Wrong row_id, wrong session, wrong path, wrong stream, wrong offset, wrong root all fail
    // with `operation_restricted` AND must NOT evict the valid active transfer.
    for bad in [
        (
            2usize,
            Some("s1"),
            json!({"action": "viewerPart", "project": pri_str, "path": "audio/long.wav", "offset": 512 * 1024, "stream": stream}),
        ),
        (
            1,
            Some("s2"),
            json!({"action": "viewerPart", "project": pri_str, "path": "audio/long.wav", "offset": 512 * 1024, "stream": stream}),
        ),
        (
            1,
            None,
            json!({"action": "viewerPart", "project": pri_str, "path": "audio/long.wav", "offset": 512 * 1024, "stream": stream}),
        ),
        (
            1,
            Some("s1"),
            json!({"action": "viewerPart", "project": pri_str, "path": "docs/spec.pdf", "offset": 512 * 1024, "stream": stream}),
        ),
        (
            1,
            Some("s1"),
            json!({"action": "viewerPart", "project": pri_str, "path": "audio/long.wav", "offset": 512 * 1024, "stream": "00000000-0000-4000-8000-000000000000"}),
        ),
        (
            1,
            Some("s1"),
            json!({"action": "viewerPart", "project": pri_str, "path": "audio/long.wav", "offset": 512 * 1024 + 1, "stream": stream}),
        ),
        (
            1,
            Some("s1"),
            json!({"action": "viewerPart", "project": pri_str, "root": sec_str, "path": "audio/long.wav", "offset": 512 * 1024, "stream": stream}),
        ),
    ] {
        assert_eq!(
            svc.handle_scoped_with_session(&profile, &primary, &primary, bad.0, bad.1, &bad.2),
            Err("operation_restricted")
        );
    }

    // Complete streaming and verify exact byte reassembly.
    let mut assembled = BASE64_STANDARD
        .decode(first["data"].as_str().unwrap())
        .unwrap();
    let mut offset = first["end"].as_u64().unwrap();
    while (offset as usize) < big_wav.len() {
        let next = svc
            .handle_scoped_with_session(
                &profile,
                &primary,
                &primary,
                1,
                Some("s1"),
                &json!({
                    "action": "viewerPart",
                    "project": pri_str,
                    "path": "audio/long.wav",
                    "offset": offset,
                    "stream": stream,
                }),
            )
            .unwrap();
        assert_eq!(next["stream"], stream);
        assert_eq!(next["offset"], offset);
        let chunk = BASE64_STANDARD
            .decode(next["data"].as_str().unwrap())
            .unwrap();
        assembled.extend_from_slice(&chunk);
        offset = next["end"].as_u64().unwrap();
    }
    assert_eq!(assembled, big_wav);
    assert!(!svc.viewer.is_active());

    // Post-completion replay is rejected.
    assert_eq!(
        svc.handle_scoped_with_session(
            &profile,
            &primary,
            &primary,
            1,
            Some("s1"),
            &json!({
                "action": "viewerPart",
                "project": pri_str,
                "path": "audio/long.wav",
                "offset": offset,
                "stream": stream,
            }),
        ),
        Err("operation_restricted")
    );

    // Verify all supported PDF/audio/video MIME detections.
    for (rel, expected_mime) in [
        ("docs/spec.pdf", "application/pdf"),
        ("video/demo.mp4", "video/mp4"),
        ("video/clip.mov", "video/quicktime"),
        ("audio/track.m4a", "audio/mp4"),
        ("audio/voice.ogg", "audio/ogg"),
        ("audio/lossless.flac", "audio/flac"),
        ("audio/song.mp3", "audio/mpeg"),
        ("video/screen.webm", "video/webm"),
        ("audio/voice.weba", "audio/webm"),
        ("video/movie.mkv", "video/x-matroska"),
    ] {
        let part = svc
            .handle_scoped_with_session(
                &profile,
                &primary,
                &primary,
                1,
                Some("s1"),
                &json!({
                    "action": "viewerPart",
                    "project": pri_str,
                    "path": rel,
                    "offset": 0,
                    "stream": null,
                }),
            )
            .unwrap();
        assert_eq!(part["mimeType"], expected_mime, "mime for {rel}");
        assert_eq!(part["end"], part["size"]);
    }

    // Multi-root authorized secondary root works; worktree cannot pivot to primary/secondary.
    let sec_part = svc
        .handle_scoped_with_session(
            &profile,
            &primary,
            &primary,
            1,
            Some("s1"),
            &json!({
                "action": "viewerPart",
                "project": pri_str,
                "root": sec_str,
                "path": "docs/sec.pdf",
                "offset": 0,
                "stream": null,
            }),
        )
        .unwrap();
    assert_eq!(sec_part["mimeType"], "application/pdf");

    assert_eq!(
        svc.handle_scoped_with_session(
            &profile,
            &primary,
            &wt,
            2,
            Some("s-wt"),
            &json!({
                "action": "viewerPart",
                "project": wt_str,
                "root": sec_str,
                "path": "docs/sec.pdf",
                "offset": 0,
                "stream": null,
            }),
        ),
        Err("operation_restricted")
    );

    // `detach(row_id)` only clears streams owned by that row; `clear()` clears unconditionally.
    let open1 = svc
        .handle_scoped_with_session(&profile, &primary, &primary, 7, Some("s7"), &req_wav)
        .unwrap();
    let s7_stream = open1["stream"].as_str().unwrap().to_owned();
    svc.detach(99);
    assert!(svc.viewer.is_active());
    svc.detach(7);
    assert!(!svc.viewer.is_active());
    assert_eq!(
        svc.handle_scoped_with_session(
            &profile,
            &primary,
            &primary,
            7,
            Some("s7"),
            &json!({
                "action": "viewerPart",
                "project": pri_str,
                "path": "audio/long.wav",
                "offset": 512 * 1024,
                "stream": s7_stream,
            }),
        ),
        Err("operation_restricted")
    );

    let _ = svc
        .handle_scoped_with_session(&profile, &primary, &primary, 7, Some("s7"), &req_wav)
        .unwrap();
    assert!(svc.viewer.is_active());
    svc.clear();
    assert!(!svc.viewer.is_active());

    svc.handle_scoped_with_session(&profile, &primary, &primary, 7, Some("s7"), &req_wav)
        .unwrap();
    let expires = svc.viewer_deadline(std::time::Instant::now()).unwrap();
    assert_eq!(svc.viewer_deadline(expires), None);
    assert!(!svc.viewer.is_active());

    let first = svc
        .handle_scoped_with_session(&profile, &primary, &primary, 7, Some("s7"), &req_wav)
        .unwrap();
    let resume = svc.take_viewer(1_000).unwrap();
    assert_eq!(resume["id"], 7);
    assert_eq!(resume["session"], "s7");
    assert_eq!(resume["project"], pri_str);
    assert_eq!(resume["root"], pri_str);
    assert_eq!(resume["path"], "audio/long.wav");
    assert_eq!(resume["stream"], first["stream"]);
    assert_eq!(resume["offset"], first["end"]);
    assert_eq!(resume["size"], big_wav.len());
    assert_eq!(resume["sha256"], sha256_hex(&big_wav));
    assert!(
        resume["expiresAt"]
            .as_u64()
            .is_some_and(|t| (1_001..=31_000).contains(&t))
    );
    assert!(resume.get("data").is_none());
    assert!(svc.take_viewer(1_001).is_none());

    // Deterministic 30-second sliding TTL check.
    let t0 = std::time::Instant::now();
    let mut store = viewer::ViewerStore::default();
    let body0 = req_wav.as_object().unwrap();
    let p0 = viewer::handle_viewer_part_at(
        &mut store,
        Some(&profile),
        &primary,
        &primary,
        &pri_str,
        3,
        Some("s3"),
        body0,
        t0,
    )
    .unwrap();
    let ttl_stream = p0["stream"].as_str().unwrap().to_owned();
    let body1 = json!({
        "action": "viewerPart",
        "project": pri_str,
        "path": "audio/long.wav",
        "offset": 512 * 1024,
        "stream": ttl_stream,
    });
    // Reading at +20s succeeds and refreshes expiry to +50s.
    let p1 = viewer::handle_viewer_part_at(
        &mut store,
        Some(&profile),
        &primary,
        &primary,
        &pri_str,
        3,
        Some("s3"),
        body1.as_object().unwrap(),
        t0 + std::time::Duration::from_secs(20),
    )
    .unwrap();
    // Waiting 31s past last activity (+51s) expires the transfer.
    let body2 = json!({
        "action": "viewerPart",
        "project": pri_str,
        "path": "audio/long.wav",
        "offset": p1["end"],
        "stream": ttl_stream,
    });
    assert_eq!(
        viewer::handle_viewer_part_at(
            &mut store,
            Some(&profile),
            &primary,
            &primary,
            &pri_str,
            3,
            Some("s3"),
            body2.as_object().unwrap(),
            t0 + std::time::Duration::from_secs(51),
        ),
        Err("operation_restricted")
    );
    assert!(!store.is_active());

    // Symlink / Windows junction escape is refused cleanly.
    #[cfg(windows)]
    {
        let junc = primary.join("escape-junc");
        if std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junc)
            .arg(&outside)
            .status()
            .is_ok_and(|s| s.success())
        {
            assert_eq!(
                svc.handle_scoped_with_session(
                    &profile,
                    &primary,
                    &primary,
                    1,
                    Some("s1"),
                    &json!({
                        "action": "viewerPart",
                        "project": pri_str,
                        "path": "escape-junc/secret.pdf",
                        "offset": 0,
                        "stream": null,
                    }),
                ),
                Err("operation_restricted")
            );
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.join("secret.pdf"), primary.join("docs/escape.pdf")).unwrap();
        assert_eq!(
            svc.handle_scoped_with_session(
                &profile,
                &primary,
                &primary,
                1,
                Some("s1"),
                &json!({
                    "action": "viewerPart",
                    "project": pri_str,
                    "path": "docs/escape.pdf",
                    "offset": 0,
                    "stream": null,
                }),
            ),
            Err("operation_restricted")
        );
    }
}
