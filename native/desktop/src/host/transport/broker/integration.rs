use super::{
    tests::{cold, finish, receive},
    *,
};
use std::fs;

fn ask(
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

fn fixture(parent: &Path, repo: &Path) {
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
    let result = inbox.during_git(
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
    let connection = cold(&parent);
    let request = |service, token, mut data: Value, awake| {
        data["project"] = json!(folder);
        ask(&connection, service, token, data, awake)
    };
    let status = request("git", 3, json!({"action":"status"}), false).unwrap();
    assert_eq!(status["kind"], "repo");
    assert_eq!(status["branch"], "main");
    assert_eq!(status["files"][0]["path"], "story.txt");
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
    ask(
        &connection,
        "settings",
        16,
        json!({"action":"siteVisits","op":"load"}),
        true,
    )
    .unwrap();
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
