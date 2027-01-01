//! Exercise the actual POSIX binary, shell setup, WSL stdio bridge and desktop
//! channel with a local launcher and a deterministic Claude CLI fixture.
#![cfg(all(unix, feature = "desktop"))]

use kettu_host_core::{
    desktop::ssh::{
        channel::{ChannelTarget, ProcessProgram, SshDevice, WslTarget},
        hub::{HubIdentity, SshHostHub, SshHostHubConfig},
    },
    transport::{channel::StaticKeypair, session::SessionConfig},
};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn install_fixture(home: &Path) {
    let profile = home.join("private/Oinas");
    let repo = home.join("repo");
    fs::create_dir(&repo).unwrap();
    let program = home.join("fixture-cli");
    fs::write(&program, r#"#!/bin/sh
set -eu
IFS= read -r init
id=$(printf '%s' "$init" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
test -n "$id"
printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"models":[{"value":"sonnet","displayName":"Sonnet","supportedEffortLevels":["low","high"]}]}}}\n' "$id"
if IFS= read -r prompt; then
  case "$*" in
    *--resume=55555555-1111-4222-8333-444444444444*) text=resumed ;;
    *) text=started ;;
  esac
  printf '{"type":"system","subtype":"init","session_id":"55555555-1111-4222-8333-444444444444"}\n'
  printf '{"type":"result","subtype":"success","is_error":false,"session_id":"55555555-1111-4222-8333-444444444444","result":"%s"}\n' "$text"
  cat >/dev/null
fi
"#).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let settings = json!({
        "version":1, "agentRegistrationVersion":1,
        "agents":{"claude-code":{"enabled":true, "binaryPath":program}},
        "agentBinaries":{"claude-code":program}
    });
    fs::write(profile.join("settings.json"), settings.to_string()).unwrap();
    let launch = kettu_host_core::desktop::agents::launch_turn(
        &profile,
        &settings,
        "claude-code",
        None,
        None,
        None,
        true,
    )
    .unwrap();
    assert_eq!(launch.program, program);
}

#[test]
fn remote_daemon_opens_catalog_and_resumes_claude_through_the_installed_wsl_bridge() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let installed = bin.join("kettu-remote");
    symlink(env!("CARGO_BIN_EXE_kettu-remote"), &installed).unwrap();
    let profile = home.path().join("private");
    let mut server = Running(
        Command::new(&installed)
            .arg("serve")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .env("KETTU_REMOTE_DATA_DIR", &profile)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    while !profile.join("listener.json").exists() {
        assert!(server.0.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    install_fixture(home.path());
    let mut target = WslTarget::new("Debian");
    target.program = Some(ProcessProgram {
        command: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            r#"test "$1" = -d && test "$5" = --exec || exit 4; shift 5; exec "$@""#.into(),
            "wsl".into(),
        ],
        env: Some(
            [
                ("HOME".into(), home.path().to_str().unwrap().to_owned()),
                (
                    "KETTU_REMOTE_DATA_DIR".into(),
                    profile.to_str().unwrap().to_owned(),
                ),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ]
            .into_iter()
            .collect(),
        ),
    });
    let identity = HubIdentity::new(StaticKeypair::generate().unwrap());
    let device = SshDevice {
        public_key: identity.public_key_base64(),
        name: "Workstation".into(),
        kind: "desktop".into(),
        platform: "win32".into(),
        model: "Oinas".into(),
    };
    let mut cfg = SshHostHubConfig::bootstrap(
        ChannelTarget::Wsl(target),
        identity,
        SessionConfig::desktop("1.0.0", "win32", "Workstation"),
        Some(device),
        None,
    );
    cfg.reconnect.auto_reconnect = false;
    let hub = SshHostHub::new(cfg).unwrap();
    let snapshot = hub
        .connect_with_timeout(Duration::from_secs(10), None)
        .unwrap();
    assert_eq!(
        snapshot.welcome.unwrap().host.platform,
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        }
    );
    let rpc = hub.request_channel().unwrap();
    for method in ["projects.list", "sessions.list", "agents.list"] {
        let result = rpc
            .request_json(method, json!(null), Some(Duration::from_secs(5)))
            .unwrap();
        assert!(result.is_array());
    }
    let call = |method: &str, params| {
        rpc.request_json(method, params, Some(Duration::from_secs(10)))
            .unwrap_or_else(|err| panic!("{method} failed: {err:?}"))
    };
    let checked = call("agents.check", json!({"agentId":"claude-code"}));
    assert_eq!(checked[0]["model"], "sonnet");
    assert_eq!(
        checked[0]["levels"]["sonnet"]["choices"][1]["value"],
        "high"
    );
    let project = call("projects.add", json!({"path":home.path().join("repo")}));
    let content = json!([{"type":"text","text":"hello"}]);
    let created = call(
        "sessions.create",
        json!({
            "agentId":"claude-code","projectPath":project["path"],"prompt":content,
            "options":{"mode":"plan","model":"sonnet"},"permissionMode":"ask"
        }),
    );
    let id = created["id"].as_str().unwrap();
    for expected in ["started", "resumed"] {
        if expected == "resumed" {
            call("sessions.prompt", json!({"sessionId":id,"content":content}));
        }
        let start = Instant::now();
        loop {
            let snapshot = call("sessions.open", json!({"sessionId":id}));
            if snapshot["session"]["status"] == "ready" {
                let entries = snapshot["entries"].as_array().unwrap();
                assert_eq!(
                    entries.iter().filter(|e| e["markdown"] == expected).count(),
                    1,
                    "{entries:?}"
                );
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{snapshot}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    assert_eq!(
        call("sessions.toolHistory", json!({"sessionId":id}))["turns"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    hub.close();
}
