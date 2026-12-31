use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use tempfile::tempdir;

use super::{
    BufferedCommandResult, CommandRunner, SshTestResult, apply_probe_results_to_servers,
    classify_auth_failure_reason, classify_ssh_probe_error, current_server_result,
    probe_ssh_config_server, probe_ssh_config_server_with_cancel,
};
use crate::desktop::ssh::config::SshConfigEnv;
use crate::desktop::ssh::known_hosts::{ssh_known_hosts_file, upsert_kettu_known_host};
use crate::desktop::ssh::vault::VAULT_FILE;
use crate::transport::transfer::format_host_key_fingerprint;

fn ok_cmd(stdout: &str, stderr: &str, code: Option<i32>) -> BufferedCommandResult {
    BufferedCommandResult {
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.to_owned(),
        code,
        timed_out: false,
        truncated: false,
        spawn_error_code: None,
        spawn_error_message: None,
    }
}

fn make_pub_key(algorithm: &str, seed: u8) -> (String, String) {
    let algo = algorithm.as_bytes();
    let mut blob = Vec::new();
    blob.extend_from_slice(&(algo.len() as u32).to_be_bytes());
    blob.extend_from_slice(algo);
    blob.extend_from_slice(&32u32.to_be_bytes());
    blob.extend_from_slice(&[seed; 32]);
    (STANDARD.encode(&blob), format_host_key_fingerprint(&blob))
}

fn write_vault(profile: &Path, servers: Value) {
    let doc = json!({
        "version": 1,
        "enabled": true,
        "configSignInMigrated": true,
        "credentials": [],
        "servers": servers,
    });
    fs::write(
        profile.join(VAULT_FILE),
        serde_json::to_string_pretty(&doc).unwrap(),
    )
    .unwrap();
}

fn sample_server_map() -> Map<String, Value> {
    json!({
        "id": "srv-1",
        "alias": "edge",
        "host": "10.20.30.40",
        "port": 2222,
        "username": "ops",
        "groups": [],
        "tier": "standard",
        "note": "",
        "signIn": "ssh_config",
        "source": "ssh_config",
        "updatedAt": 1000
    })
    .as_object()
    .unwrap()
    .clone()
}

fn split_known_hosts_opt(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch.is_whitespace() && !in_quotes {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

struct ScriptedRunner<F> {
    calls: Mutex<Vec<Vec<String>>>,
    handler: F,
}

impl<F> ScriptedRunner<F>
where
    F: Fn(&[String]) -> BufferedCommandResult + Sync,
{
    fn new(handler: F) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler,
        }
    }
}

impl<F> CommandRunner for ScriptedRunner<F>
where
    F: Fn(&[String]) -> BufferedCommandResult + Sync,
{
    fn run_buffered(
        &self,
        _command: &str,
        args: &[String],
        _timeout_ms: u64,
        _max_stdout_bytes: usize,
        _max_stderr_bytes: usize,
    ) -> BufferedCommandResult {
        self.calls.lock().unwrap().push(args.to_vec());
        (self.handler)(args)
    }
}

#[test]
fn stale_generation_guard_rejects_concurrent_edit_or_delete_after_long_probe() {
    let root = tempdir().unwrap();
    let profile = root.path().join("profile");
    let home = root.path().join("home");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::create_dir_all(&profile).unwrap();

    let (pub_b64, _fp) = make_pub_key("ssh-ed25519", 11);
    upsert_kettu_known_host(
        &ssh_known_hosts_file(&profile),
        "[10.20.30.40]:2222",
        "ssh-ed25519",
        &pub_b64,
        false,
    )
    .unwrap();

    let env = SshConfigEnv {
        home: home.clone(),
        config_file: home.join(".ssh").join("config"),
        windows: cfg!(windows),
    };
    let initial = sample_server_map();

    // Case 1: host changed on disk while the long ssh probe was running.
    write_vault(&profile, json!([Value::Object(initial.clone())]));
    let profile_edit = profile.clone();
    let mut edited = initial.clone();
    edited.insert("host".to_owned(), json!("198.51.100.99"));
    let runner_edit = ScriptedRunner::new(move |args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        write_vault(&profile_edit, json!([Value::Object(edited.clone())]));
        ok_cmd("__KETTU_OS__=Linux|Ubuntu 24.04.1 LTS\n", "", Some(0))
    });
    assert_eq!(
        probe_ssh_config_server(&profile, &initial, &env, &runner_edit).unwrap_err(),
        "conflict"
    );

    // Case 2: updatedAt advanced on disk while the long ssh probe was running.
    write_vault(&profile, json!([Value::Object(initial.clone())]));
    let profile_gen = profile.clone();
    let mut bumped = initial.clone();
    bumped.insert("updatedAt".to_owned(), json!(2000));
    let runner_gen = ScriptedRunner::new(move |args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        write_vault(&profile_gen, json!([Value::Object(bumped.clone())]));
        ok_cmd("__KETTU_OS__=Linux|Ubuntu 24.04.1 LTS\n", "", Some(0))
    });
    assert_eq!(
        probe_ssh_config_server(&profile, &initial, &env, &runner_gen).unwrap_err(),
        "conflict"
    );

    // Case 3: server soft-deleted on disk while the long ssh probe was running.
    write_vault(&profile, json!([Value::Object(initial.clone())]));
    let profile_del = profile.clone();
    let mut deleted = initial.clone();
    deleted.insert("deletedAt".to_owned(), json!(1500));
    let runner_del = ScriptedRunner::new(move |args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        write_vault(&profile_del, json!([Value::Object(deleted.clone())]));
        ok_cmd("__KETTU_OS__=Linux|Ubuntu 24.04.1 LTS\n", "", Some(0))
    });
    assert_eq!(
        probe_ssh_config_server(&profile, &initial, &env, &runner_del).unwrap_err(),
        "conflict"
    );
}

#[test]
fn apply_probe_results_enforces_current_server_result_and_updates_resolved_fields() {
    let root = tempdir().unwrap();
    let profile = root.path().join("profile");
    let home = root.path().join("home");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::create_dir_all(&profile).unwrap();

    let initial = sample_server_map();
    write_vault(&profile, json!([Value::Object(initial.clone())]));

    let (pub_b64, _fp) = make_pub_key("ssh-ed25519", 15);
    upsert_kettu_known_host(
        &ssh_known_hosts_file(&profile),
        "[10.20.30.99]:2222",
        "ssh-ed25519",
        &pub_b64,
        false,
    )
    .unwrap();

    let env = SshConfigEnv {
        home: home.clone(),
        config_file: home.join(".ssh").join("config"),
        windows: cfg!(windows),
    };
    // ssh -G resolves a rotated HostName while stored server identity is unchanged.
    let runner = ScriptedRunner::new(|args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.99\nuser ops\nport 2222\n", "", Some(0));
        }
        ok_cmd(
            "__KETTU_OS__=Linux|Debian GNU/Linux 12 (bookworm)\n",
            "",
            Some(0),
        )
    });

    let result = probe_ssh_config_server(&profile, &initial, &env, &runner).unwrap();
    assert_eq!(result.host, "10.20.30.40");
    assert_eq!(result.resolved_host.as_deref(), Some("10.20.30.99"));
    assert!(current_server_result(&initial, &result));

    // Stale target with different username/port/host is skipped by apply_probe_results_to_servers.
    let mut wrong_user = initial.clone();
    wrong_user.insert("username".to_owned(), json!("other"));
    let mut stale_servers = vec![Value::Object(wrong_user)];
    assert!(!apply_probe_results_to_servers(
        &mut stale_servers,
        std::slice::from_ref(&result),
        5000
    ));
    assert!(stale_servers[0].get("lastCheck").is_none());

    // Matching stored identity applies result and updates host to resolved_host.
    let mut live_servers = vec![Value::Object(initial)];
    assert!(apply_probe_results_to_servers(
        &mut live_servers,
        &[result],
        5000
    ));
    assert_eq!(live_servers[0]["host"], "10.20.30.99");
    assert_eq!(live_servers[0]["remoteOsLabel"], "Debian 12");
    assert_eq!(live_servers[0]["lastCheck"]["status"], "ready");
}

#[test]
fn cancellation_aborts_before_or_mid_probe_and_cleans_ephemeral_files() {
    let root = tempdir().unwrap();
    let profile = root.path().join("profile");
    let home = root.path().join("home");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::create_dir_all(&profile).unwrap();

    let env = SshConfigEnv {
        home: home.clone(),
        config_file: home.join(".ssh").join("config"),
        windows: cfg!(windows),
    };
    let initial = sample_server_map();

    // Pre-cancelled never spawns ssh.
    let pre_cancel = AtomicBool::new(true);
    let runner_pre = ScriptedRunner::new(|_| ok_cmd("", "", Some(0)));
    assert_eq!(
        probe_ssh_config_server_with_cancel(
            &profile,
            &initial,
            &env,
            &runner_pre,
            Some(&pre_cancel)
        )
        .unwrap_err(),
        "cancelled"
    );
    assert!(runner_pre.calls.lock().unwrap().is_empty());

    // Cancelled during primary probe skips Windows fallback and returns cancelled.
    let mid_cancel = AtomicBool::new(false);
    let runner_mid = ScriptedRunner::new(|args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        mid_cancel.store(true, Ordering::Release);
        ok_cmd("", "", Some(255))
    });
    assert_eq!(
        probe_ssh_config_server_with_cancel(
            &profile,
            &initial,
            &env,
            &runner_mid,
            Some(&mid_cancel)
        )
        .unwrap_err(),
        "cancelled"
    );
    assert_eq!(runner_mid.calls.lock().unwrap().len(), 2);
}

#[test]
fn windows_shell_fallback_signal_kill_revoked_and_multi_algo_changed_keys() {
    let root = tempdir().unwrap();
    let profile = root.path().join("profile");
    let home = root.path().join("home");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::create_dir_all(&profile).unwrap();

    let user_kh = home.join(".ssh").join("known_hosts");
    let (rsa_b64, _rsa_fp) = make_pub_key("ssh-rsa", 1);
    let (ed_old_b64, ed_old_fp) = make_pub_key("ssh-ed25519", 2);
    let (ed_new_b64, ed_new_fp) = make_pub_key("ssh-ed25519", 3);
    let (revoked_b64, _revoked_fp) = make_pub_key("ssh-ed25519", 4);
    fs::write(
        &user_kh,
        format!(
            "[10.20.30.40]:2222 ssh-rsa {rsa_b64}\n\
             [10.20.30.40]:2222 ssh-ed25519 {ed_old_b64}\n\
             @revoked [10.20.30.40]:2222 ssh-ed25519 {revoked_b64}\n"
        ),
    )
    .unwrap();

    let env = SshConfigEnv {
        home: home.clone(),
        config_file: home.join(".ssh").join("config"),
        windows: true,
    };
    let initial = sample_server_map();

    // 1. Windows cmd.exe fallback detects Windows when sh probe exits 255 with empty stdout.
    let runner_win = ScriptedRunner::new(|args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        if args
            .last()
            .is_some_and(|cmd| cmd.contains("__KETTU_SHELL__"))
        {
            return ok_cmd("__KETTU_SHELL__=Windows_NT\r\n", "", Some(0));
        }
        ok_cmd("", "", Some(255))
    });
    let win_res = probe_ssh_config_server(&profile, &initial, &env, &runner_win).unwrap();
    assert_eq!(win_res.status, "verified");
    assert_eq!(win_res.remote_os, Some("windows"));
    assert_eq!(win_res.remote_os_label.as_deref(), Some("Windows"));

    // 2. Signal-terminated probe (`code: None`) must NEVER report verified.
    let runner_sig = ScriptedRunner::new(|args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        ok_cmd("", "", None)
    });
    let sig_res = probe_ssh_config_server(&profile, &initial, &env, &runner_sig).unwrap();
    assert_eq!(sig_res.status, "unreachable");
    assert_eq!(sig_res.error_code, Some("connection_closed"));

    // 3. host_changed picks same-algorithm expected key (ssh-ed25519, not ssh-rsa).
    let ed_new_clone = ed_new_b64.clone();
    let runner_changed = ScriptedRunner::new(move |args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        if args.iter().any(|a| a == "StrictHostKeyChecking=accept-new") {
            if let Some(opt) = args.iter().find(|a| a.starts_with("UserKnownHostsFile=")) {
                let paths = split_known_hosts_opt(opt.trim_start_matches("UserKnownHostsFile="));
                if let Some(cap) = paths.first() {
                    fs::write(
                        cap,
                        format!("[10.20.30.40]:2222 ssh-ed25519 {ed_new_clone}\n"),
                    )
                    .unwrap();
                }
            }
            return ok_cmd("", "Permission denied (publickey).", Some(255));
        }
        ok_cmd("", "REMOTE HOST IDENTIFICATION HAS CHANGED!\n", Some(255))
    });
    let changed_res: SshTestResult =
        probe_ssh_config_server(&profile, &initial, &env, &runner_changed).unwrap();
    assert_eq!(changed_res.status, "mismatch");
    assert_eq!(
        changed_res.expected_algorithm.as_deref(),
        Some("ssh-ed25519")
    );
    assert_eq!(
        changed_res.expected_fingerprint.as_deref(),
        Some(ed_old_fp.as_str())
    );
    assert_eq!(changed_res.fingerprint.as_deref(), Some(ed_new_fp.as_str()));

    // 4. Revoked key offered during host_changed is never offered for trust.
    let revoked_clone = revoked_b64.clone();
    let runner_revoked = ScriptedRunner::new(move |args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", Some(0));
        }
        if args.iter().any(|a| a == "StrictHostKeyChecking=accept-new") {
            if let Some(opt) = args.iter().find(|a| a.starts_with("UserKnownHostsFile=")) {
                let paths = split_known_hosts_opt(opt.trim_start_matches("UserKnownHostsFile="));
                if let Some(cap) = paths.first() {
                    fs::write(
                        cap,
                        format!("[10.20.30.40]:2222 ssh-ed25519 {revoked_clone}\n"),
                    )
                    .unwrap();
                }
            }
            return ok_cmd("", "Permission denied (publickey).", Some(255));
        }
        ok_cmd("", "REMOTE HOST IDENTIFICATION HAS CHANGED!\n", Some(255))
    });
    let revoked_res = probe_ssh_config_server(&profile, &initial, &env, &runner_revoked).unwrap();
    assert_eq!(revoked_res.status, "mismatch");
    assert!(revoked_res.public_key_base64.is_none());
    assert!(revoked_res.fingerprint.is_none());
    assert!(revoked_res.expected_file.is_some());
}

#[test]
fn probe_error_classification_matches_shared_vault_taxonomy() {
    assert_eq!(
        classify_ssh_probe_error(
            "Load key \"/home/u/.ssh/id_ed25519\": invalid format\nPermission denied (publickey).",
            None,
            Some("auth_failed")
        ),
        "unsupported_key_format"
    );
    assert_eq!(
        classify_auth_failure_reason(
            "Load key \"/home/u/.ssh/id_ed25519\": invalid format\nPermission denied (publickey)."
        ),
        "unsupported_key_format"
    );
    assert_eq!(
        classify_ssh_probe_error(
            "SSH_AUTH_SOCK is not set on this host.",
            None,
            Some("auth_failed")
        ),
        "agent_unavailable"
    );
    assert_eq!(
        classify_ssh_probe_error(
            "No credential bound for server edge.",
            None,
            Some("auth_failed")
        ),
        "no_credential"
    );
    assert_eq!(
        classify_ssh_probe_error(
            "Permissions 0644 for '/tmp/id_rsa' are too open.",
            None,
            Some("auth_failed")
        ),
        "key_file_unreadable"
    );
    assert_eq!(
        classify_ssh_probe_error("bad decrypt", None, Some("auth_failed")),
        "passphrase_invalid"
    );
    assert_eq!(
        classify_ssh_probe_error("Encrypted OpenSSH key detected, no passphrase", None, None),
        "passphrase_required"
    );
    // "password" appearing outside Permission denied (...) must not override publickey_rejected.
    assert_eq!(
        classify_ssh_probe_error(
            "debug1: password auth disabled\nPermission denied (publickey).",
            None,
            Some("auth_failed")
        ),
        "publickey_rejected"
    );
    assert_eq!(
        classify_ssh_probe_error(
            "Permission denied (publickey,keyboard-interactive).",
            None,
            Some("auth_failed")
        ),
        "password_required"
    );
    assert_eq!(
        classify_ssh_probe_error("getaddrinfo EAI_AGAIN", None, Some("unreachable")),
        "dns_failed"
    );
    assert_eq!(
        classify_ssh_probe_error("read ECONNRESET", None, Some("unreachable")),
        "connection_closed"
    );
}
