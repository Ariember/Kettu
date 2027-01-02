use super::{
    tests::{cold, finish, receive},
    *,
};
use std::fs;

pub(super) fn compat_fixture(parent: &Path) -> Connection {
    if cfg!(feature = "compat-host") {
        let profile = resolve_profile(Some(parent), false).unwrap();
        let lock = ProfileLock::acquire(&profile).unwrap();
        let file = profile.join("settings.json");
        let mut raw: Value = if file.exists() {
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap()
        } else {
            json!({"version":1})
        };
        raw["desktopPreferences"]["builtin"]["external"]["enabled"] = json!(true);
        fs::write(file, raw.to_string()).unwrap();
        lock.release().unwrap();
    }
    cold(parent)
}

pub(super) fn request_compatibility_worker(parent: &Path) -> std::net::TcpStream {
    use std::io::Write;
    let profile = resolve_profile(Some(parent), false).unwrap();
    let address = fs::read_to_string(profile.join("mcp-bridge.txt")).unwrap();
    let port: u16 = address
        .lines()
        .find_map(|line| line.strip_prefix("url=http://127.0.0.1:"))
        .unwrap()
        .parse()
        .unwrap();
    let key = address
        .lines()
        .find_map(|line| line.strip_prefix("key="))
        .unwrap();
    let mut client = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
    write!(client, "GET /bridge/kettu HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: kettu-mcp\r\nAuthorization: Bearer {key}\r\nKettu-Cwd: %2Frepo\r\n\r\n").unwrap();
    client
}

fn discover_sources(connection: &Connection, parent: &Path, token: u32) {
    let choices = ask(
        connection,
        "settings",
        token,
        json!({"action":"agentAddSources"}),
        false,
    )
    .unwrap();
    assert!(choices.is_array());
    if cfg!(feature = "compat-host") {
        let _client = request_compatibility_worker(parent);
        loop {
            match receive(connection, 120) {
                Update::Catalog { .. } => break,
                Update::Error { error, .. } => panic!("sidecar startup: {error}"),
                _ => {}
            }
        }
    }
}

pub(super) fn ask(
    connection: &Connection,
    service: &'static str,
    token: u32,
    data: Value,
    awake: bool,
) -> Result<Value, String> {
    let start = Instant::now();
    let action = data["action"].as_str().unwrap().to_owned();
    connection
        .commands
        .send_blocking(CommandLine {
            v: VERSION,
            id: 0,
            request: Request::Service {
                service,
                token,
                data,
            },
        })
        .unwrap();
    loop {
        assert!(start.elapsed() < Duration::from_secs(150));
        match receive(connection, if awake { 150 } else { 30 }) {
            Update::Service(frame) => {
                let (reply, result) = frame.service_reply();
                if reply == token {
                    eprintln!("{service}.{action} took {:?}", start.elapsed());
                    return result;
                }
            }
            Update::Catalog { .. } if !awake => panic!("unexpected sidecar for {service}.{action}"),
            Update::Error { error, .. } => panic!("host error: {error}"),
            _ => {}
        }
    }
}

#[test]
fn window_presence_does_not_wake_the_worker() {
    let parent = tempfile::tempdir().unwrap();
    let connection = cold(parent.path());
    for (i, present) in [false, true, false].into_iter().enumerate() {
        let reply = ask(
            &connection,
            "hosting",
            i as u32 + 3,
            json!({"action":"presence","present":present}),
            false,
        );
        assert_eq!(reply, Ok(json!({"ok":true,"present":present})));
    }
    for (data, error) in [
        (json!({"action":"presence","present":0}), "invalid_request"),
        (
            json!({"action":"presence","present":false,"other":true}),
            "unexpected_field",
        ),
    ] {
        assert_eq!(
            ask(&connection, "hosting", 8, data, false),
            Err(error.into())
        );
    }
    finish(connection);
}

pub(super) fn fixture(parent: &Path, repo: &Path) {
    fs::create_dir_all(repo).unwrap();
    fs::write(repo.join("story.txt"), "one\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "story.txt"],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "start",
        ],
    ] {
        let result = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git fixture failed: {:?}",
            result.status.code()
        );
    }
    fs::write(repo.join("story.txt"), "two\n").unwrap();
    let profile = resolve_profile(Some(parent), false).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    fs::create_dir_all(profile.join("state")).unwrap();
    fs::write(
        profile.join("state/projects.json"),
        serde_json::to_vec(&json!({
            "version":1,"projects":[{"path":repo,"name":"Fixture","addedAt":100,"lastOpenedAt":100}]
        }))
        .unwrap(),
    )
    .unwrap();
    lock.release().unwrap();
}

#[test]
fn usage_refresh_uses_the_registered_desktop_binary() {
    let parent = tempfile::tempdir().unwrap();
    let profile = resolve_profile(Some(parent.path()), false).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    // A deliberately invalid executable proves the probe reached the configured
    // binary, without starting an installed CLI or using any account.
    let binary = parent.path().join("codex.exe");
    fs::write(&binary, b"not executable").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        profile.join("settings.json"),
        json!({"version":1, "agentBinaries":{"codex":binary},
            "agentOverrides":{"antigravity":{"enabled":false}}})
        .to_string(),
    )
    .unwrap();
    lock.release().unwrap();
    let connection = cold(parent.path());
    let result = ask(
        &connection,
        "usage",
        3,
        json!({"action":"limits","refresh":true,"agentId":"codex"}),
        false,
    );
    finish(connection);
    assert_eq!(result, Err("request_failed".into()));
}

#[test]
fn terminal_input_completes_while_usage_refresh_waits_for_http() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("desktop");
    let project = tmp.path().join("project");
    let profile = resolve_profile(Some(&parent), false).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    fs::create_dir_all(profile.join("state")).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::write(profile.join("state/projects.json"), json!({
        "version":1,"projects":[{"path":project,"name":"Fixture","addedAt":100,"lastOpenedAt":100}]
    }).to_string()).unwrap();
    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}/v1", server.local_addr().unwrap());
    fs::write(profile.join("state/providers.json"), json!({
        "version":1,"providers":[{"id":"relay","name":"Relay","models":[],"endpoints":{"responses":endpoint},
            "authKind":"none","quotaSpec":{"mode":"auto"}}]
    }).to_string()).unwrap();
    lock.release().unwrap();
    let connection = cold(&parent);
    let send = |service, token, data| {
        connection
            .commands
            .send_blocking(CommandLine {
                v: VERSION,
                id: 0,
                request: Request::Service {
                    service,
                    token,
                    data,
                },
            })
            .unwrap();
    };
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&mut client).read_line(&mut line).unwrap();
        tx.send(client).unwrap();
    });
    send("usage", 3, json!({"action":"refreshExternalQuotas"}));
    let mut client = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("quota request");
    send(
        "terminal",
        4,
        json!({"action":"input","project":project,"terminal":"missing-tab","text":"a"}),
    );
    let reply = || loop {
        if let Update::Service(frame) = receive(&connection, 5) {
            let (token, result) = frame.service_reply();
            if token != 0 {
                break (token, result);
            }
        }
    };
    assert_eq!(reply(), (4, Err("not_found".into())));
    client
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 24\r\n\r\n{\"version\":1,\"cards\":[]}")
        .unwrap();
    let (token, result) = reply();
    assert_eq!(token, 3);
    assert_eq!(result.unwrap()["action"], "externalQuotas");
    finish(connection);
}

#[test]
fn terminal_input_can_complete_during_git_and_binding_changes_wait() {
    let (sender, requests) = bounded(2);
    let (responses, events) = bounded(1);
    let mut inbox = Inbox {
        requests: &requests,
        responses: &responses,
        queued: VecDeque::new(),
    };
    let (release, started) = std::sync::mpsc::channel();
    for id in [1, 2] {
        sender
            .try_send(CommandLine {
                v: VERSION,
                id,
                request: Request::Visibility { visible: false },
            })
            .unwrap();
    }
    let result = inbox.during_workspace_io(
        move || {
            started
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| "input blocked")?;
            Ok(json!(42))
        },
        |command| {
            if command.id == 1 {
                release.send(()).unwrap();
                Some(Response {
                    v: VERSION,
                    update: Update::Native,
                })
            } else {
                None
            }
        },
    );
    assert_eq!(result, Ok(json!(42)));
    assert!(events.try_recv().is_ok());
    let deferred = inbox
        .queued
        .pop_front()
        .or_else(|| requests.try_recv().ok())
        .unwrap();
    assert_eq!(deferred.id, 2);
    assert!(inbox.queued.is_empty() && requests.is_empty());
}

#[test]
#[ignore = "runs real local Git, ConPTY and the development sidecar in an isolated profile"]
fn git_and_pty_stay_native_until_an_explicit_wake() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("project with spaces");
    let parent = tmp.path().join("desktop");
    fixture(&parent, &folder);
    let connection = compat_fixture(&parent);
    let request = |service, token, mut data: Value, awake| {
        data["project"] = json!(folder);
        ask(&connection, service, token, data, awake)
    };
    let status = request("git", 3, json!({"action":"status"}), false).unwrap();
    assert_eq!(status["kind"], "repo");
    assert_eq!(status["branch"], "main");
    assert_eq!(status["files"][0]["path"], "story.txt");
    let changes = request("files", 101, json!({"action":"changes"}), false).unwrap();
    assert_eq!(changes["files"][0]["path"], "story.txt");
    let file_diff = request(
        "files",
        102,
        json!({"action":"diff","path":"story.txt"}),
        false,
    )
    .unwrap();
    assert_eq!(file_diff["kind"], "text");
    assert_eq!(file_diff["additions"], 1);
    assert_eq!(file_diff["deletions"], 1);
    let repos = request(
        "git",
        4,
        json!({"action":"repositories","version":3}),
        false,
    )
    .unwrap();
    assert_eq!(repos["repositories"][0]["isRoot"], true);
    let diff = request(
        "git",
        5,
        json!({"action":"diff","version":3,"path":"story.txt","oid":null}),
        false,
    )
    .unwrap();
    assert_eq!(diff["kind"], "text");
    assert!(
        diff["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r[2] == "two")
    );
    for (token, version, path) in [(6, 2, "story.txt"), (7, 3, "../outside")] {
        assert_eq!(
            request(
                "git",
                token,
                json!({"action":"diff","version":version,"path":path,"oid":null}),
                false
            )
            .unwrap_err(),
            "invalid_request"
        );
    }
    let workspace = request("git", 8, json!({"action":"workspace"}), false).unwrap();
    assert_eq!(workspace["branch"], "main");
    let branches = request("git", 9, json!({"action":"workspaceBranches"}), false).unwrap();
    assert_eq!(branches["branches"][0]["name"], "main");
    let list = request("terminal", 10, json!({"action":"list"}), false).unwrap();
    assert_eq!(list["tabs"], json!([]));
    let result = request(
        "terminal",
        11,
        json!({"action":"create","cols":90,"rows":20}),
        false,
    )
    .unwrap();
    let key = result["tab"]["terminal"].as_str().unwrap();
    assert!(key.starts_with("native-"));
    request(
        "terminal",
        12,
        json!({"action":"resize","terminal":key,"cols":100,"rows":25}),
        false,
    )
    .unwrap();
    request(
        "terminal",
        13,
        json!({"action":"rename","terminal":key,"name":"Native"}),
        false,
    )
    .unwrap();
    let echo = |token, marker: &str, awake| {
        request(
            "terminal",
            token,
            json!({"action":"input","terminal":key,"text":format!("echo {marker}\r")}),
            awake,
        )
        .unwrap();
        let start = Instant::now();
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "missing PTY output"
            );
            match receive(&connection, 20) {
                Update::Service(frame) => {
                    let (token, result) = frame.service_reply();
                    if token != 0 {
                        continue;
                    }
                    let data = result.unwrap();
                    if data["terminal"] == key && data["action"] == "screen" {
                        assert!(data["exitCode"].is_null());
                        if data["lines"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|line| line.as_str().unwrap().trim() == marker)
                        {
                            assert_eq!(data["cols"], 100);
                            break;
                        }
                    }
                }
                Update::Catalog { .. } if !awake => panic!("unexpected sidecar before PTY output"),
                _ => {}
            }
        }
    };
    echo(14, "KETTU_BEFORE", false);
    let search = json!({
        "action":"search", "terminal":key, "query":"KETTU_BEFORE",
        "direction":"current", "caseSensitive":false, "regex":false
    });
    let result = request("terminal", 15, search, false).unwrap();
    assert!(result["total"].as_u64().unwrap() >= 1);
    let manifest = ask(
        &connection,
        "settings",
        103,
        json!({"action":"themeState","icons":["Folder"]}),
        false,
    )
    .unwrap();
    let mut pdf = b"%PDF-1.7\n".to_vec();
    pdf.resize(512 * 1024 + 16, b' ');
    fs::write(folder.join("transfer.pdf"), &pdf).unwrap();
    let start = request(
        "files",
        104,
        json!({"action":"viewerPart","path":"transfer.pdf","offset":0,"stream":null}),
        false,
    )
    .unwrap();
    assert_eq!(start["end"], 512 * 1024);
    discover_sources(&connection, &parent, 16);
    let end = request("files", 105, json!({"action":"viewerPart","path":"transfer.pdf","offset":start["end"],"stream":start["stream"]}), true).unwrap();
    assert_eq!(end["end"], pdf.len());
    assert_eq!(end["stream"], start["stream"]);
    let theme = &manifest["manifest"];
    let preview = ask(
        &connection,
        "settings",
        106,
        json!({"action":"themePreview","id":theme["chosen"],"generation":theme["generation"]}),
        true,
    )
    .unwrap();
    assert_eq!(preview["preview"]["generation"], theme["generation"]);
    let result = request("terminal", 17, json!({"action":"list"}), true).unwrap();
    assert!(
        result["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["terminal"] == key && t["name"] == "Native")
    );
    echo(18, "KETTU_AFTER", true);
    let result = request(
        "terminal",
        19,
        json!({"action":"closeAll","terminals":[key]}),
        true,
    )
    .unwrap();
    assert_eq!(result["closed"], json!([key]));
    finish(connection)
}

#[test]
#[ignore = "uses a temporary Git repository and the real cold desktop broker"]
fn local_writes_are_versioned_and_never_wake_or_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("local writes");
    let parent = tmp.path().join("profile");
    fixture(&parent, &folder);
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&folder)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "fixture command failed: {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "commit.gpgSign", "false"]);
    fs::write(folder.join("later.txt"), "unrelated\n").unwrap();
    git(&["add", "later.txt"]);
    let connection = cold(&parent);
    let request = |token, mut data: Value| {
        data["project"] = json!(folder);
        ask(&connection, "git", token, data, false)
    };
    let status = |token| request(token, json!({"action":"status"})).unwrap();
    let done = |token, data| assert_eq!(request(token, data).unwrap(), json!({"kind":"done"}));
    let old = status(3);
    let commit =
        json!({"action":"commit","version":3,"paths":["story.txt"],"message":"update story"});
    assert_eq!(
        request(
            4,
            json!({"action":"commit","version":3,"paths":["../other"],"message":"denied"})
        )
        .unwrap_err(),
        "invalid_request"
    );
    done(5, commit.clone());
    assert_ne!(old["oid"], git(&["rev-parse", "HEAD"]));
    assert_eq!(git(&["log", "-1", "--format=%s"]), "update story");
    assert_eq!(git(&["show", "HEAD:story.txt"]), "two");
    assert_eq!(git(&["diff", "--cached", "--name-only"]), "later.txt");
    assert_eq!(request(6, commit).unwrap_err(), "invalid_request");
    status(7);
    done(
        8,
        json!({"action":"commit","version":7,"paths":["later.txt"],"message":"commit pending change"}),
    );
    status(9);
    done(
        10,
        json!({"action":"switch","version":9,"branch":"topic","create":true}),
    );
    assert_eq!(status(11)["branch"], "topic");
    let switch = json!({"action":"switch","version":11,"branch":"main"});
    assert_eq!(request(12, switch.clone()).unwrap_err(), "invalid_request");
    let branches = request(13, json!({"action":"branches","version":11})).unwrap();
    assert!(
        branches["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == "main" && b["selectable"] == true)
    );
    done(14, switch);
    assert_eq!(git(&["branch", "--show-current"]), "main");
    let switched = request(
        15,
        json!({"action":"workspaceSwitch","branch":"topic","create":false}),
    )
    .unwrap();
    assert_eq!(switched["ok"], true);
    assert_eq!(switched["branch"], "topic");
    let story = folder.join("story.txt");
    fs::write(&story, "changed\n").unwrap();
    status(16);
    done(
        17,
        json!({"action":"stashPush","version":16,"message":"save changes","includeUntracked":false}),
    );
    assert_eq!(fs::read_to_string(&story).unwrap().trim(), "two");
    status(18);
    let stashes = request(19, json!({"action":"stashes","version":18})).unwrap();
    let oid = &stashes["entries"][0]["oid"];
    assert_eq!(oid, &json!(git(&["rev-parse", "refs/stash"])));
    done(
        20,
        json!({"action":"stashApply","version":18,"ref":"stash@{0}","oid":oid}),
    );
    assert_eq!(fs::read_to_string(&story).unwrap().trim(), "changed");
    status(21);
    request(22, json!({"action":"stashes","version":21})).unwrap();
    let mut drop = json!({"action":"stashDrop","version":21,"ref":"stash@{0}","oid":oid});
    assert_eq!(request(23, drop.clone()).unwrap_err(), "invalid_request");
    drop["confirmed"] = json!(true);
    done(24, drop);
    assert!(git(&["stash", "list"]).is_empty());
    status(25);
    let mut discard = json!({"action":"discard","version":25,"paths":["story.txt"]});
    assert_eq!(request(26, discard.clone()).unwrap_err(), "invalid_request");
    assert_eq!(fs::read_to_string(&story).unwrap().trim(), "changed");
    discard["confirmed"] = json!(true);
    fs::write(&story, "newer\nmore\n").unwrap();
    assert_eq!(
        request(27, discard.clone()).unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(fs::read_to_string(&story).unwrap().trim(), "newer\nmore");
    status(28);
    discard["version"] = json!(28);
    done(29, discard);
    assert_eq!(fs::read_to_string(&story).unwrap().trim(), "two");
    fs::write(&story, "held\n").unwrap();
    status(30);
    fs::write(folder.join(".git/index.lock"), "").unwrap();
    let blocked = json!({"action":"commit","version":30,"paths":["story.txt"],"message":"blocked"});
    assert_eq!(request(31, blocked.clone()).unwrap_err(), "request_failed");
    assert_eq!(request(32, blocked).unwrap_err(), "invalid_request");
    assert_eq!(git(&["log", "-1", "--format=%s"]), "commit pending change");
    finish(connection);
}

#[test]
#[ignore = "uses nested Git repositories and the real cold desktop broker"]
fn history_scans_and_subrepo_diffs_stay_on_the_cold_broker() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    let parent = tmp.path().join("profile");
    let child = root.join("packages").join("nested");
    fixture(&parent, &root);
    fixture(&tmp.path().join("unused"), &child);
    let connection = cold(&parent);
    let request = |token, mut data: Value| {
        data["project"] = json!(root);
        ask(&connection, "git", token, data, false)
    };
    let snapshot = request(3, json!({"action":"status"})).unwrap();
    let page=request(4,json!({"action":"graph","version":3,"limit":20,"skip":0,"stats":true,"requestId":"graph-1"})).unwrap();
    let oid = &snapshot["oid"];
    assert_eq!(&page["headOid"], oid);
    assert_eq!(&page["commits"][0]["oid"], oid);
    assert_eq!(page["commits"][0]["subject"], "start");
    let details = request(5, json!({"action":"details","version":3,"oid":oid})).unwrap();
    assert_eq!(details["files"][0]["path"], "story.txt");
    let past = request(
        6,
        json!({"action":"diff","version":3,"oid":oid,"path":"story.txt"}),
    )
    .unwrap();
    assert!(
        past["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r[2] == "one")
    );
    assert_eq!(request(7,json!({"action":"setEncoding","version":3,"path":"story.txt","oid":oid,"encoding":"utf-8"})).unwrap()["kind"],"done");
    let set = request(
        8,
        json!({"action":"workspaceTemplate","branchTemplate":"feat/{slug}"}),
    )
    .unwrap();
    assert_eq!(set["branchTemplate"], "feat/{slug}");
    assert_eq!(
        request(9, json!({"action":"workspace"})).unwrap()["branchTemplate"],
        "feat/{slug}"
    );
    let scan = request(
        10,
        json!({"action":"deepScanRepositories","version":3,"scanId":"nested-1"}),
    )
    .unwrap();
    assert_eq!(scan["cancelled"], false);
    let handle = scan["repositories"]["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|r| r["handle"].as_str())
        .expect("nested repository");
    let sub = request(
        11,
        json!({"action":"subrepoStatus","version":3,"handle":handle}),
    )
    .unwrap();
    assert_eq!(sub["files"][0]["path"], "story.txt");
    let current = request(
        12,
        json!({"action":"subrepoDiff","version":3,"handle":handle,"path":"story.txt","oid":null}),
    )
    .unwrap();
    assert!(
        current["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r[2] == "two")
    );
    let graph = request(
        13,
        json!({"action":"graph","version":3,"handle":handle,"limit":20,"skip":0}),
    )
    .unwrap();
    let detail=request(14,json!({"action":"subrepoDetails","version":3,"handle":handle,"oid":graph["commits"][0]["oid"]})).unwrap();
    assert_eq!(detail["subject"], "start");
    let discard = json!({"action":"discard","handle":handle,"version":3,"confirmed":true,"paths":["story.txt"]});
    assert_eq!(request(15, discard.clone()).unwrap()["kind"], "done");
    assert_eq!(
        fs::read_to_string(child.join("story.txt")).unwrap().trim(),
        "one"
    );
    assert_eq!(
        fs::read_to_string(root.join("story.txt")).unwrap().trim(),
        "two"
    );
    assert_eq!(request(16, discard).unwrap_err(), "invalid_request");
    request(17, json!({"action":"status"})).unwrap();
    assert!(
        request(
            18,
            json!({"action":"subrepoStatus","version":17,"handle":handle})
        )
        .is_err()
    );
    finish(connection);
}

#[test]
#[ignore = "runs a rejecting hook and a failed signing command in an isolated repository"]
fn failed_amend_rolls_back_and_preserves_the_original_error_without_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("hook-repo");
    let parent = tmp.path().join("profile");
    fixture(&parent, &root);
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "fixture command failed: {args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    for (key, value) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.invalid"),
        ("core.hooksPath", ".git/hooks"),
        ("commit.gpgSign", "false"),
        ("gpg.format", "openpgp"),
        ("gpg.program", "kettu-nonexistent-signer"),
    ] {
        git(&["config", key, value]);
    }
    fs::write(root.join("new.txt"), "new\n").unwrap();
    fs::write(root.join("held.txt"), "staged\n").unwrap();
    git(&["add", "held.txt"]);
    let hook = root.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\necho once >>.git/hook-count\necho 'fixture refused' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let connection = cold(&parent);
    let request = |token, mut data: Value| {
        data["project"] = json!(root);
        ask(&connection, "git", token, data, false)
    };
    let original = request(3, json!({"action":"status"})).unwrap()["oid"].clone();
    let mut amend = json!({"action":"amend","version":3,"expectedHead":original,"paths":["new.txt"],"message":"selected"});
    assert_eq!(request(4, amend.clone()).unwrap_err(), "request_failed");
    assert_eq!(request(5, amend.clone()).unwrap_err(), "invalid_request");
    assert_eq!(
        fs::read_to_string(root.join(".git/hook-count")).unwrap(),
        "once\n"
    );
    assert_eq!(git(&["diff", "--cached", "--name-only"]), "held.txt");
    assert_eq!(
        git(&["ls-files", "--others", "--exclude-standard"]),
        "new.txt"
    );
    assert_eq!(
        request(6, json!({"action":"status"})).unwrap()["oid"],
        original
    );
    let log = request(7, json!({"action":"failureLog","version":6})).unwrap();
    assert_eq!(log["operation"], "amend");
    assert!(log["lines"].to_string().contains("fixture refused"));
    fs::remove_file(&hook).unwrap();
    git(&["config", "commit.gpgSign", "true"]);
    amend["version"] = json!(6);
    assert_eq!(request(8, amend.clone()).unwrap_err(), "request_failed");
    assert_eq!(
        request(9, json!({"action":"status"})).unwrap()["oid"],
        original
    );
    assert_eq!(git(&["diff", "--cached", "--name-only"]), "held.txt");
    git(&["config", "commit.gpgSign", "false"]);
    amend["version"] = json!(9);
    assert_eq!(request(10, amend).unwrap()["kind"], "done");
    assert_ne!(
        request(11, json!({"action":"status"})).unwrap()["oid"],
        original
    );
    assert_eq!(git(&["show", "HEAD:new.txt"]), "new");
    assert_eq!(git(&["show", "HEAD:story.txt"]), "one");
    assert_eq!(git(&["diff", "--cached", "--name-only"]), "held.txt");
    assert_eq!(
        request(12, json!({"action":"failureLog","version":11})).unwrap()["hasLog"],
        false
    );
    finish(connection);
}

#[test]
#[ignore = "uses a real Git repository with the broker's in-flight cancellation queue"]
fn only_the_matching_git_cancel_can_pass_pending_refreshes() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("profile");
    let root = tmp.path().join("history");
    fixture(&parent, &root);
    let profile = resolve_profile(Some(&parent), false).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    let (responses, events) = bounded(32);
    let (sender, requests) = bounded(8);
    let mut inbox = Inbox {
        requests: &requests,
        responses: &responses,
        queued: VecDeque::new(),
    };
    let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
    let catalog = catalog::catalog(&profile).unwrap();
    workspace.directory = Directory::from_catalog(&catalog, &Resume::new(Some(&catalog)));
    let mut ask = |inbox: &mut Inbox, token, mut data: Value| {
        data["project"] = json!(root);
        workspace
            .service(&profile, &json!({}), 7, "git", token, &data, inbox)
            .unwrap()
    };
    assert_eq!(
        ask(&mut inbox, 3, json!({"action":"status"}))["kind"],
        "repo"
    );
    let cancel = |id, token, req: &str| CommandLine {
        v: VERSION,
        id,
        request: Request::Service {
            service: "git",
            token,
            data: json!({"action":"cancelGraph","project":root,"version":3,"requestId":req}),
        },
    };
    let graph = json!({"action":"graph","skip":0,"limit":20,"version":3,"requestId":"active"});
    inbox.queued.push_back(CommandLine {
        v: VERSION,
        id: 7,
        request: Request::Visibility { visible: false },
    });
    inbox.queued.push_back(cancel(8, 5, "active"));
    sender.try_send(cancel(7, 6, "old")).unwrap();
    sender.try_send(cancel(7, 7, "active")).unwrap();
    assert_eq!(ask(&mut inbox, 4, graph.clone())["cancelled"], true);
    let reply = events.try_recv().unwrap().unwrap();
    let Update::Service(frame) = reply.update else {
        panic!("expected cancel response")
    };
    assert_eq!(frame.service_reply(), (7, Ok(json!({"cancelled":true}))));
    assert_eq!(inbox.queued.len(), 3);
    assert!(matches!(
        &inbox.queued[0].request,
        Request::Visibility { .. }
    ));
    assert_eq!(inbox.queued[1].id, 8);
    assert!(matches!(
        &inbox.queued[2].request,
        Request::Service { token: 6, .. }
    ));
    inbox.queued.clear();

    inbox.queued.push_back(CommandLine {
        v: VERSION,
        id: 7,
        request: Request::Detach { epoch: 1 },
    });
    inbox.queued.push_back(cancel(7, 9, "active"));
    assert_eq!(ask(&mut inbox, 8, graph)["commits"][0]["subject"], "start");
    assert_eq!(inbox.queued.len(), 2);
    assert!(events.try_recv().is_err());
    drop(workspace);
    lock.release().unwrap();
}

#[test]
#[ignore = "restores a nested Git view in the real development sidecar"]
fn history_and_subrepo_diffs_survive_the_handoff_to_node() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    let parent = tmp.path().join("profile");
    fixture(&parent, &root);
    fixture(&tmp.path().join("unused"), &root.join("nested"));
    let connection = compat_fixture(&parent);
    let request = |token, mut data: Value, awake| {
        data["project"] = json!(root);
        ask(&connection, "git", token, data, awake)
    };
    let status = request(3, json!({"action":"status"}), false).unwrap();
    let oid = &status["oid"];
    let details = request(4, json!({"action":"details","version":3,"oid":oid}), false).unwrap();
    assert_eq!(details["subject"], "start");
    let repos = request(5, json!({"action":"rescanRepositories","version":3}), false).unwrap();
    let handle = repos["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|r| r["handle"].as_str())
        .expect("nested repository");
    let sub = request(
        6,
        json!({"action":"subrepoStatus","version":3,"handle":handle}),
        false,
    )
    .unwrap();
    let sub_oid = &sub["oid"];
    let child_revision = json!({
        "action":"subrepoDetails","version":3,"handle":handle,"oid":sub_oid
    });
    assert_eq!(
        request(7, child_revision, false).unwrap()["subject"],
        "start"
    );
    discover_sources(&connection, &parent, 8);

    for (token, action, handle, revision, expected) in [
        (9, "diff", None, Some(oid), "one"),
        (10, "subrepoDiff", Some(handle), Some(sub_oid), "one"),
        (11, "subrepoDiff", Some(handle), None, "two"),
    ] {
        let mut query = json!({"action":action,"version":3,"oid":revision,"path":"story.txt"});
        if let Some(handle) = handle {
            query["handle"] = json!(handle);
        }
        let result = request(token, query, true).unwrap();
        assert!(
            result["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row[2] == expected)
        );
    }
    let invalid = json!({
        "action":"subrepoDiff","version":3,"oid":sub_oid,"handle":handle,"path":"outside.txt"
    });
    assert_eq!(request(12, invalid, true).unwrap_err(), "invalid_request");
    finish(connection);
}

// Seed the current production schema before opening the isolated broker.
fn seed_threads(profile: &Path, ids: &[&str]) {
    let status = std::process::Command::new("node")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["--input-type=module", "-e", r#"
import { withHostModules } from './native/desktop/preview/host-import.mjs'
const [file, ...ids] = process.argv.slice(1)
await withHostModules(async load => {
  const { ThreadDb } = await load('../../../src/agent-host/threads/db.ts')
  const { EMPTY_SESSION } = await load('../../../src/agent-host/threads/model.ts')
  const db = ThreadDb.open(file, () => {}, Date.now)
  try {
    const entries = [
      {kind:'user',id:'u1',content:[{type:'text',text:'Check the fixture'}]},
      {kind:'agent',id:'a1',markdown:'Saved response',attachments:[],streaming:false},
      {kind:'turn_end',id:'t1',stopReason:'end_turn',durationMs:1},
    ].map((entry,pos) => ({pos,entry}))
    for (const id of ids) db.write(id, {head:{agentId:'codex',acpSessionId:'saved-session'},session:EMPTY_SESSION,entries})
  } finally {
    db.close()
  }
})
"#])
        .arg(profile.join("state/threads.db"))
        .args(ids)
        .status()
        .unwrap();
    assert!(status.success(), "thread fixture initialization failed");
}

#[test]
#[ignore = "checks worktree view versions across a real local host handoff"]
fn worktree_version_and_scope_survive_the_handoff() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("profile");
    let repo = tmp.path().join("project");
    fixture(&parent, &repo);
    let checkout = tmp.path().join("project-worktrees").join("topic");
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let base = git(&["rev-parse", "HEAD"]);
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "topic",
        checkout.to_str().unwrap(),
    ]);
    let path = resolve_profile(Some(&parent), false).unwrap();
    let lock = ProfileLock::acquire(&path).unwrap();
    let now = now_ms();
    fs::write(
        path.join("state/sessions.json"),
        serde_json::to_vec(&json!({
            "version":1,"sessions":[{
                "id":"worktree-example","agentId":"codex","acpSessionId":"saved-session",
                "origin":"user","parentId":null,"projectPath":repo,"title":"Topic",
                "createdAt":now-2000,"updatedAt":now-1000,"lastViewedAt":now-1000,
                "description":null,"branch":null,
                "worktree":{"path":checkout,"branch":"topic","base":"main","baseOid":base}
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    seed_threads(&path, &["worktree-example"]);
    lock.release().unwrap();
    let connection = compat_fixture(&parent);
    connection
        .commands
        .send_blocking(CommandLine {
            v: VERSION,
            id: 0,
            request: Request::Open {
                epoch: 1,
                session: "worktree-example".into(),
            },
        })
        .unwrap();
    let inspect = ask(
        &connection,
        "worktrees",
        3,
        json!({"action":"inspect"}),
        false,
    )
    .unwrap();
    assert_eq!(inspect["kind"], "worktree");
    let view = &inspect["version"];
    let file = ask(
        &connection,
        "files",
        4,
        json!({"action":"read","path":"story.txt","project":checkout,"editor":true}),
        false,
    )
    .unwrap();
    let checked_out = fs::read_to_string(checkout.join("story.txt")).unwrap();
    assert_eq!(checked_out.lines().collect::<Vec<_>>(), ["one"]);
    assert_eq!(file["text"], checked_out);
    assert_ne!(
        file["text"],
        fs::read_to_string(repo.join("story.txt")).unwrap()
    );
    let log = json!({"action":"setupLog","version":view});
    let local = ask(&connection, "worktrees", 5, log.clone(), false).unwrap();
    discover_sources(&connection, &parent, 6);
    let remote = ask(&connection, "worktrees", 7, log, true).unwrap();
    assert_eq!(&remote["version"], view);
    assert_eq!(local["log"], remote["log"]);
    let fresh = ask(
        &connection,
        "worktrees",
        8,
        json!({"action":"inspect"}),
        true,
    )
    .unwrap();
    assert!(fresh["version"].as_u64().unwrap() > view.as_u64().unwrap());
    assert!(
        ask(
            &connection,
            "worktrees",
            9,
            json!({"action":"setupLog","version":view}),
            true
        )
        .is_err()
    );
    finish(connection);
}

fn seed_archive(path: &Path, folder: &Path, with_active: bool) {
    fs::create_dir_all(folder).unwrap();
    fs::create_dir_all(path.join("state")).unwrap();
    let now = now_ms();
    fs::write(path.join("state/projects.json"), serde_json::to_vec(&json!({
        "version":1,"projects":[{"path":folder,"name":"Fixture","addedAt":now-3000,"lastOpenedAt":now}]
    })).unwrap()).unwrap();
    let session = |id: &str, title: &str, archived_at: Option<i64>| {
        json!({
            "id":id,"agentId":"codex","acpSessionId":"saved-session",
            "origin":"user","parentId":null,"projectPath":folder,"title":title,
            "createdAt":now-2000,"updatedAt":now-1000,"archivedAt":archived_at,
            "lastViewedAt":now-1000,"description":null,"branch":null
        })
    };
    let mut sessions = vec![session("archived-example", "Handoff document", Some(now))];
    let mut ids = vec!["archived-example"];
    if with_active {
        sessions.push(session("active-example", "Local notes", None));
        ids.push("active-example");
    }
    fs::write(
        path.join("state/sessions.json"),
        serde_json::to_vec(&json!({
            "version":1,"sessions":sessions
        }))
        .unwrap(),
    )
    .unwrap();
    seed_threads(path, &ids);
}

#[test]
#[ignore = "hands an archived search result to the real local service"]
fn archive_search_preserves_only_read_access_after_waking_node() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("folder");
    let parent = tmp.path().join("profile");
    let path = resolve_profile(Some(&parent), false).unwrap();
    let lock = ProfileLock::acquire(&path).unwrap();
    fs::write(
        path.join("settings.json"),
        br#"{"version":1,"onboarding":{"done":true,"step":"welcome"}}"#,
    )
    .unwrap();
    seed_archive(&path, &folder, false);
    lock.release().unwrap();
    let connection = compat_fixture(&parent);
    let search = ask(
        &connection,
        "search",
        3,
        json!({
            "action":"search","query":"handoff","includeArchived":true
        }),
        false,
    )
    .unwrap();
    let results = &search["archives"];
    let row = &results["items"][0];
    assert_eq!(row["title"], "Handoff document");
    discover_sources(&connection, &parent, 4);
    let read = ask(&connection, "sessions", 5, json!({
        "action":"archives","request":"read","key":row["key"],"revision":results["revision"],"older":false
    }), true).unwrap();
    assert_eq!(read["key"], row["key"]);
    assert!(read["entries"].to_string().contains("Saved response"));
    assert!(ask(&connection, "sessions", 6, json!({
        "action":"archives","request":"restore","keys":[row["key"]],"revision":results["revision"],"confirmed":true
    }), true).is_err());
    finish(connection);
}

#[test]
fn native_service_snapshots_match_the_desktop_wire() {
    let parent = tempfile::tempdir().unwrap();
    let connection = cold(parent.path());
    let mut token = 2;
    let mut read = |service, action: &str| {
        token += 1;
        ask(&connection, service, token, json!({"action":action}), false)
            .unwrap_or_else(|reason| panic!("{service}.{action}: {reason}"))
    };
    let access: crate::access_live::Snapshot =
        serde_json::from_value(read("access", "list")).unwrap();
    assert!(!access.active_session_bound);
    let providers: crate::providers_live::Snapshot =
        serde_json::from_value(read("providers", "list")).unwrap();
    assert!(providers.revision > 0);
    let bridge: crate::providers_live::BridgeSnapshot =
        serde_json::from_value(read("providerBridge", "status")).unwrap();
    assert!(bridge.revision > 0);
    let published: crate::settings_live::publishing::Status =
        serde_json::from_value(read("settings", "artifactSharing")["status"].take()).unwrap();
    assert!(!published.signed_in);
    assert!(published.published.is_empty());
    assert!(read("roles", "list")["roles"].is_array());
    assert_eq!(read("admin", "storageStats")["stats"]["total"], 0);
    assert_eq!(read("computer", "status")["held"], false);
    finish(connection);
}

#[test]
fn native_services_reject_invalid_requests_before_side_effects() {
    let parent = tempfile::tempdir().unwrap();
    let connection = cold(parent.path());
    let requests = [
        ("options", json!({"action":"list","epoch":1})),
        ("attachments", json!({"action":"stage","selection":null})),
        ("handoff", json!({"action":"inspect"})),
        ("turnundo", json!({"action":"preview","anchor":"bad"})),
        ("rewind", json!({"action":"status"})),
        ("queueundo", json!({"action":"capabilities"})),
        ("sideagents", json!({"action":"list"})),
        ("board", json!({"action":"list"})),
        ("providers", json!({"action":"setKey"})),
        (
            "providerBridge",
            json!({"action":"install","confirmed":false}),
        ),
        ("access", json!({"action":"forgetDevice"})),
        ("roles", json!({"action":"delete","slug":"../escape"})),
        ("admin", json!({"action":"storageClean","categories":[]})),
        ("migration", json!({"action":"migration.importSession"})),
        ("insights", json!({"action":"outline"})),
        ("computer", json!({"action":"takeOver"})),
        ("devices", json!({"action":"input"})),
        (
            "linkpreview",
            json!({"action":"preview","url":"http://127.0.0.1/"}),
        ),
    ];
    let mut unexpected = Vec::new();
    for (i, (service, data)) in requests.into_iter().enumerate() {
        let error = ask(&connection, service, i as u32 + 3, data, false).unwrap_err();
        if !matches!(
            error.as_str(),
            "invalid_request"
                | "invalid_session_id"
                | "session_not_started"
                | "operation_restricted"
                | "unexpected_field"
                | "not_found"
                | "conflict"
                | "invalid_url"
                | "invalid_project"
                | "invalid_argument"
                | "missing_field"
                | "consent_required"
        ) {
            unexpected.push((service, error));
        }
    }
    finish(connection);
    assert!(
        unexpected.is_empty(),
        "unexpected service errors {unexpected:?}"
    );
}

#[test]
fn daily_services_share_the_locked_profile_and_never_wake_node() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("local workspace");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("story.txt"), "first\n").unwrap();
    let parent = temp.path().join("local profile");
    let connection = cold(&parent);
    let token = std::cell::Cell::new(2);
    let request = |service, data| {
        token.set(token.get() + 1);
        ask(&connection, service, token.get(), data, false)
    };
    let added = request("projects", json!({"action":"addProject","path":folder})).unwrap();
    let handle = &added["project"]["handle"];
    let path = &added["project"]["path"];
    assert_eq!(added["project"]["name"], "local workspace");
    let changes = request("projects", json!({"action":"folderChange"})).unwrap();
    assert!(changes["change"]["current"].is_null());
    let agent = request("files", json!({"action":"agentFolder","project":path})).unwrap();
    assert_eq!(agent, json!({"folder":null}));
    let mut pdf = b"%PDF-1.7\n".to_vec();
    pdf.resize(512 * 1024 + 16, b' ');
    fs::write(folder.join("preview.pdf"), &pdf).unwrap();
    let first = request(
        "files",
        json!({"action":"viewerPart","project":path,"path":"preview.pdf","offset":0,"stream":null}),
    )
    .unwrap();
    assert_eq!(first["mimeType"], "application/pdf");
    assert_eq!(first["end"], 512 * 1024);
    let last = request("files", json!({"action":"viewerPart","project":path,"path":"preview.pdf","offset":first["end"],"stream":first["stream"]})).unwrap();
    assert_eq!(last["end"], pdf.len());
    let deleted = request("files",json!({"action":"delete","project":path,"paths":["missing.txt"],"permanently":false,"confirmed":true})).unwrap();
    assert_eq!(deleted["status"], "done");
    assert!(request("files",json!({"action":"delete","project":path,"paths":["story.txt"],"permanently":false,"confirmed":false})).is_err());
    let pinned = request(
        "projects",
        json!({"action":"pin","handle":handle,"pinned":true}),
    )
    .unwrap();
    assert_eq!(&pinned["project"]["handle"], handle);
    assert!(pinned["project"]["pinnedAt"].is_u64());
    let read = request(
        "files",
        json!({"action":"read","project":path,"path":"story.txt","editor":true}),
    )
    .unwrap();
    assert_eq!(read["text"], "first\n");
    let write = json!({"action":"write","project":path,"path":"story.txt","editor":true,"version":read["version"],"text":"second\n"});
    let written = request("files", write.clone()).unwrap();
    assert_eq!(written["size"], 7);
    let changes = request("files", json!({"action":"changes","project":path})).unwrap();
    assert_eq!(changes, json!({"files":[],"truncated":false}));
    assert!(request("files", write).is_err());
    assert_eq!(
        fs::read_to_string(folder.join("story.txt")).unwrap(),
        "second\n"
    );
    request(
        "settings",
        json!({"action":"patch","patch":{"general":{"language":"zh-CN"}}}),
    )
    .unwrap();
    let settings = request("settings", json!({"action":"get"})).unwrap();
    assert_eq!(settings["general"]["language"], "zh-CN");
    let system = request("settings", json!({"action":"systemName"})).unwrap();
    assert!(
        system["system"]
            .as_str()
            .is_some_and(|name| !name.is_empty())
    );
    let visits = request("settings", json!({"action":"siteVisits","op":"load"})).unwrap();
    assert!(visits.is_object());
    let search = request("search", json!({"action":"search","query":"hello"})).unwrap();
    assert_eq!(search["hits"], json!([]));
    let usage = request("usage", json!({"action":"load","range":"7"})).unwrap();
    assert!(usage.is_object());
    for action in ["limits", "externalQuotas"] {
        let cached = request("usage", json!({"action":action})).unwrap();
        assert_eq!(cached["limits"], usage["limits"]);
        assert_eq!(cached["quotaPrefs"], usage["quotaPrefs"]);
    }
    for service in ["sessions", "artifacts", "reminders", "routines"] {
        let data = if service == "sessions" {
            json!({"action":"list","page":0})
        } else {
            json!({"action":"list"})
        };
        let list = request(service, data).unwrap();
        assert_eq!(list["action"], "list", "{service}");
    }
    let vault = request("ssh", json!({"action":"get"})).unwrap();
    assert!(vault.is_object());
    finish(connection);
    let reopened = cold(&parent);
    let settings = ask(&reopened, "settings", 3, json!({"action":"get"}), false).unwrap();
    assert_eq!(settings["general"]["language"], "zh-CN");
    let listed = ask(&reopened, "projects", 4, json!({"action":"list"}), false).unwrap();
    assert_eq!(
        listed["projects"][0]["pinnedAt"],
        pinned["project"]["pinnedAt"]
    );
    finish(reopened);
}

#[test]
fn project_remove_notifies_only_revoked_sessions() {
    let root = tempfile::tempdir().unwrap();
    let profile = resolve_profile(Some(root.path()), false).unwrap();
    let _lock = ProfileLock::acquire(&profile).unwrap();
    let state = profile.join("state");
    fs::create_dir_all(&state).unwrap();
    let names = ["alpha", "beta"];
    let projects = names.map(|name| {
        let folder = root.path().join(name);
        fs::create_dir(&folder).unwrap();
        json!({"path":folder,"name":name,"addedAt":100,"lastOpenedAt":100})
    });
    let sessions = names.map(|name| {
        json!({
            "id":name,"agentId":"codex","acpSessionId":name,"origin":"user","parentId":null,
            "projectPath":root.path().join(name),"title":name,"createdAt":100,"updatedAt":200,
            "lastViewedAt":200,"description":null,"branch":null
        })
    });
    for (name, rows) in [("projects", projects), ("sessions", sessions)] {
        fs::write(
            state.join(format!("{name}.json")),
            json!({"version":1,(name):rows}).to_string(),
        )
        .unwrap();
    }
    let (responses, events) = bounded(8);
    let mut local = Local::load(Target::Live { zh: false }, &profile).unwrap();
    let catalog = catalog::catalog(&profile).unwrap();
    let mut resume = Resume::new(Some(&catalog));
    let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
    workspace.directory = Directory::from_catalog(&catalog, &resume);
    assert!(resume.has_session("alpha") && resume.has_session("beta"));
    let (_, handle) = resume
        .projects
        .iter()
        .find(|(path, _)| Path::new(path).ends_with("alpha"))
        .unwrap();
    let request = json!({"action":"remove","handle":handle});
    let mut remove = |resume: &mut Resume| {
        local.service(
            &profile,
            resume,
            0,
            "projects",
            &request,
            &mut workspace,
            &responses,
        )
    };
    assert_eq!(remove(&mut resume).unwrap()["action"], "remove");
    assert!(!resume.has_session("alpha") && resume.has_session("beta"));
    let Update::Service(frame) = events.try_recv().unwrap().unwrap().update else {
        panic!("missing session removal notification")
    };
    assert_eq!(
        frame.service_reply(),
        (0, Ok(json!({"event":"removed","key":"alpha"})))
    );
    assert_eq!(remove(&mut resume), Err("project_unavailable"));
    assert!(events.is_empty());
}

#[test]
fn opening_a_folder_at_launch_registers_it_without_starting_an_agent_host() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("opened from launch");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("live.txt"), "native").unwrap();
    let connection = cold(&temp.path().join("desktop"));
    for (id, path) in [(3, folder.clone()), (4, folder.join("live.txt"))] {
        connection
            .commands
            .send_blocking(CommandLine {
                v: VERSION,
                id,
                request: Request::AddProject {
                    path: path.to_string_lossy().into_owned(),
                },
            })
            .unwrap();
        match receive(&connection, 10) {
            Update::Project { id: 3, project } => {
                assert_eq!(project.name, "opened from launch");
                assert_eq!(id, 3);
                let read = ask(
                    &connection,
                    "files",
                    4,
                    json!({"action":"read","project":project.path,"path":"live.txt","editor":true}),
                    false,
                )
                .unwrap();
                assert_eq!(read["text"], "native");
            }
            Update::Failure(_) => assert_eq!(id, 4),
            _ => panic!("unexpected sidecar or launch response"),
        }
    }
    let listed = ask(&connection, "projects", 5, json!({"action":"list"}), false).unwrap();
    assert_eq!(listed["projects"].as_array().unwrap().len(), 1);
    finish(connection);
}

#[test]
fn an_overdue_reminder_is_delivered_once_without_starting_a_sidecar() {
    let root = tempfile::tempdir().unwrap();
    let path = resolve_profile(Some(root.path()), false).unwrap();
    let _lock = ProfileLock::acquire(&path).unwrap();
    let state = path.join("state");
    fs::create_dir_all(&state).unwrap();
    let now = now_ms();
    for (name, rows) in [
        (
            "sessions",
            json!([{
                "id":"sess-1", "agentId":"codex", "acpSessionId":"acp-1", "title":"Local", "origin":"user"
            }]),
        ),
        (
            "reminders",
            json!([{
                "id":"due-1","sessionId":"sess-1","at":now-1000, "setAt":now-2000,
                "updatedAt":now-2000,"status":"pending"
            }]),
        ),
    ] {
        fs::write(
            state.join(format!("{name}.json")),
            serde_json::to_vec(&json!({"version":1,(name):rows})).unwrap(),
        )
        .unwrap();
    }
    let (responses, events) = bounded(4);
    let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
    assert!(local.wake.next().is_some_and(|at| at <= now_ms()));
    // Enabling the remote listener must not divert native reminder delivery.
    local.raw["remote"] = json!({"enabled":true});
    local.reschedule(&path);
    assert!(!local.wake.host_due(now_ms()));
    assert!(local.wake.next().is_some_and(|at| at <= now_ms()));
    let mut resume = Resume::new(None);
    let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
    assert!(
        local
            .poll_deadlines(&path, &mut resume, &mut workspace, &responses)
            .unwrap()
    );
    let Update::Service(frame) = events.try_recv().unwrap().unwrap().update else {
        panic!("missing reminder notification")
    };
    let (token, result) = frame.service_reply();
    assert_eq!(token, 0);
    let event = result.unwrap();
    assert_eq!(event["event"], "changed");
    assert_eq!(event["reminder"]["id"], "due-1");
    assert_eq!(event["reminder"]["status"], "due");
    let mut reopened = Local::load(Target::Live { zh: false }, &path).unwrap();
    assert!(reopened.wake.next().is_none());
    assert!(
        reopened
            .dispatch_due(&path, &mut resume, &mut workspace, &responses)
            .unwrap()
    );
    assert!(events.is_empty());
}

#[cfg(feature = "visual-tests")]
impl crate::host::Host {
    /// Drive the real local dispatcher with requests issued by the workbench.
    /// Fail on the first request that the native dispatcher cannot settle.
    pub(crate) fn native_fixture(
        zh: bool,
        with_history: bool,
    ) -> (
        Self,
        Receiver<CommandLine>,
        impl FnMut(
            &mut crate::Workbench,
            &mut gpui::Window,
            &mut gpui::Context<crate::Workbench>,
        ) -> Vec<String>,
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        fs::write(
            path.join("settings.json"),
            br#"{"version":1,"onboarding":{"done":true,"step":"welcome"}}"#,
        )
        .unwrap();
        if with_history {
            seed_archive(&path, &root.path().join("History"), true);
        }
        let (host, requests) = Self::fixture();
        let (responses, events) = bounded(32);
        let mut local = Local::load(Target::Live { zh }, &path).unwrap();
        let catalog = catalog::catalog(&path).unwrap();
        let mut resume = Resume::new(Some(&catalog));
        let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
        workspace.directory = Directory::from_catalog(&catalog, &resume);
        local.agents = Some(agents::agents(&path, &local.registered_agents()).unwrap());
        native(&responses).unwrap();
        for frame in [catalog, local.agents.clone().unwrap()] {
            emit(&responses, serde_json::from_value(frame).unwrap()).unwrap();
        }
        (host, requests.clone(), move |app, window, cx| {
            let _profile = (&lock, &root);
            let mut sent = Vec::new();
            let mut inbox = Inbox {
                requests: &requests,
                responses: &responses,
                queued: VecDeque::new(),
            };
            loop {
                while let Ok(event) = events.try_recv() {
                    app.apply_update(event.unwrap().update, window, cx).unwrap();
                }
                let Some(command) = inbox
                    .queued
                    .pop_front()
                    .or_else(|| requests.try_recv().ok())
                else {
                    break;
                };
                let action = match &command.request {
                    Request::Service { service, data, .. } => {
                        format!("{service}.{}", data["action"].as_str().unwrap_or_default())
                    }
                    _ => serde_json::to_value(&command).unwrap()["op"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                };
                assert!(sent.len() < 100, "repeated request: {action}");
                let replies = local
                    .answer(&lock, &mut resume, &command, &mut workspace, &mut inbox)
                    .unwrap_or_else(|reason| panic!("{action}: {reason}"));
                for reply in replies {
                    if let Update::Service(frame) = &reply.update {
                        assert_eq!(frame.local_error(), None, "{action}");
                    }
                    emit(&responses, reply).unwrap();
                }
                sent.push(action);
            }
            sent
        })
    }
}
