//! Focused behavioral tests for `desktop::settings::star`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

struct TempProfile(PathBuf);

impl TempProfile {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "oinas-settings-star-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write_star(&self, content: &str) {
        let target = self.0.join(STATE_DIR_NAME).join(STAR_FILE_NAME);
        fs::create_dir_all(target.parent().unwrap()).expect("create state dir");
        fs::write(target, content).expect("write star file");
    }

    fn read_star_json(&self) -> Value {
        let text =
            fs::read_to_string(self.0.join(STATE_DIR_NAME).join(STAR_FILE_NAME)).expect("read");
        serde_json::from_str(&text).expect("valid star json")
    }

    fn star_exists(&self) -> bool {
        self.0.join(STATE_DIR_NAME).join(STAR_FILE_NAME).exists()
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FakeRunner {
    check_calls: AtomicUsize,
    add_calls: AtomicUsize,
    check_gate: Mutex<Option<mpsc::Receiver<StarCheck>>>,
    default_check: Mutex<StarCheck>,
    add_result: Mutex<bool>,
    on_add: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl FakeRunner {
    fn new(check: StarCheck, add_ok: bool) -> Arc<Self> {
        Arc::new(Self {
            check_calls: AtomicUsize::new(0),
            add_calls: AtomicUsize::new(0),
            check_gate: Mutex::new(None),
            default_check: Mutex::new(check),
            add_result: Mutex::new(add_ok),
            on_add: Mutex::new(None),
        })
    }

    fn gated(add_ok: bool) -> (Arc<Self>, mpsc::Sender<StarCheck>) {
        let (tx, rx) = mpsc::channel();
        let runner = Arc::new(Self {
            check_calls: AtomicUsize::new(0),
            add_calls: AtomicUsize::new(0),
            check_gate: Mutex::new(Some(rx)),
            default_check: Mutex::new(StarCheck::Unavailable),
            add_result: Mutex::new(add_ok),
            on_add: Mutex::new(None),
        });
        (runner, tx)
    }

    fn set_add_result(&self, ok: bool) {
        *self.add_result.lock().unwrap() = ok;
    }

    fn set_check_result(&self, check: StarCheck) {
        *self.default_check.lock().unwrap() = check;
    }

    fn set_check_gate(&self, rx: mpsc::Receiver<StarCheck>) {
        *self.check_gate.lock().unwrap() = Some(rx);
    }
}

impl GhRunner for FakeRunner {
    fn check_starred(&self, cancel: &AtomicBool) -> StarCheck {
        self.check_calls.fetch_add(1, Ordering::SeqCst);
        let rx = self.check_gate.lock().unwrap().take();
        if let Some(rx) = rx {
            loop {
                if cancel.load(Ordering::Acquire) {
                    return StarCheck::Unavailable;
                }
                match rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(v) => return v,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return StarCheck::Unavailable,
                }
            }
        }
        *self.default_check.lock().unwrap()
    }

    fn star_repository(&self, _cancel: &AtomicBool) -> bool {
        self.add_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = self.on_add.lock().unwrap().take() {
            hook();
        }
        *self.add_result.lock().unwrap()
    }
}

fn make_star(runner: Arc<FakeRunner>, now_ms: Arc<AtomicI64>) -> Star {
    let clock: ClockFn = Arc::new(move || now_ms.load(Ordering::SeqCst));
    Star::with_runner_and_clock(runner, clock)
}

fn req(operation: &str) -> Value {
    json!({ "action": "repositoryStar", "operation": operation })
}

#[test]
fn status_and_prompt_do_not_block_on_gh_and_match_wire_schemas() {
    let dir = TempProfile::new("fast-status");
    dir.write_star(
        &json!({
            "version": 1,
            "days": ["2026-01-01", "2026-01-02", "2026-01-03"],
            "turns": 20,
            "starred": false,
            "opened": false,
            "dismissals": 0,
            "dismissedAt": null,
            "turnsAtDismissal": 0,
            "cardDue": true
        })
        .to_string(),
    );

    let (runner, probe_tx) = FakeRunner::gated(true);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);
    let (woke_tx, woke_rx) = mpsc::channel();
    star.on_changed(move || {
        let _ = woke_tx.send(());
    });

    // 1. Legacy status returns strictly { gh, starred, revision } without waiting on gh.
    let started = Instant::now();
    let (status, events) = star.service(dir.path(), &req("status")).unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        status,
        json!({ "gh": null, "starred": false, "revision": 1 })
    );
    assert!(events.is_empty());

    // 2. Prompt returns card/line flags with the same revision while gh is still pending.
    let (prompt, events) = star.service(dir.path(), &req("prompt")).unwrap();
    assert_eq!(
        prompt,
        json!({ "gh": null, "starred": false, "card": true, "line": true, "revision": 1 })
    );
    assert!(events.is_empty());

    // 3. When background probe resolves, poll_notifications emits both events and bumps revision.
    probe_tx.send(StarCheck::NotStarred).unwrap();
    woke_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let events = star.poll_notifications(dir.path()).unwrap();
    assert_eq!(
        events,
        vec![
            json!({
                "event": "repositoryStar",
                "gh": true,
                "starred": false,
                "revision": 2,
            }),
            json!({
                "event": "repositoryStarPrompt",
                "gh": true,
                "starred": false,
                "card": true,
                "line": true,
                "revision": 2,
            }),
        ]
    );
    assert_eq!(runner.check_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn validation_consent_revision_and_close_guards_fail_closed() {
    let dir = TempProfile::new("guards");
    let (runner, probe_tx) = FakeRunner::gated(true);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);
    let (woke_tx, woke_rx) = mpsc::channel();
    star.on_changed(move || {
        let _ = woke_tx.send(());
    });

    // Invalid action / operation / unexpected fields.
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "other", "operation": "status" })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        star.service(dir.path(), &req("bogus")),
        Err("invalid_request")
    );
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "status", "url": "https://evil" })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "dismiss", "repo": "evil/repo" })
        ),
        Err("unexpected_field")
    );

    // Add before status fails closed without touching gh.
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "add", "confirmed": true })
        ),
        Err("operation_restricted")
    );
    assert_eq!(runner.add_calls.load(Ordering::SeqCst), 0);

    // Establish revision 1 with gh: null.
    let (unknown, _) = star.service(dir.path(), &req("status")).unwrap();
    assert_eq!(
        unknown,
        json!({ "gh": null, "starred": false, "revision": 1 })
    );

    // Add while gh is null is rejected.
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "add", "revision": 1, "confirmed": true })
        ),
        Err("operation_restricted")
    );

    // Probe completes with gh available -> revision 2.
    probe_tx.send(StarCheck::NotStarred).unwrap();
    woke_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let rev2_events = star.poll_notifications(dir.path()).unwrap();
    assert_eq!(rev2_events.len(), 1);
    assert_eq!(rev2_events[0]["revision"], 2);

    // Missing confirmed, stale revision, extra field, and opened while gh == true all fail.
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "add", "revision": 2 })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "add", "revision": 1, "confirmed": true })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        star.service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": 2,
                "confirmed": true,
                "command": "evil"
            })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        star.service(
            dir.path(),
            &json!({ "action": "repositoryStar", "operation": "opened", "revision": 2, "confirmed": true })
        ),
        Err("operation_restricted")
    );
    assert_eq!(runner.add_calls.load(Ordering::SeqCst), 0);

    // Closed handler fails closed.
    star.close();
    assert_eq!(
        star.service(dir.path(), &req("dismiss")),
        Err("operation_restricted")
    );
    assert_eq!(
        star.service(dir.path(), &req("status")),
        Err("operation_restricted")
    );
}

#[test]
fn add_fallback_to_browser_then_opened_never_marks_starred() {
    let dir = TempProfile::new("browser-fallback");
    let runner = FakeRunner::new(StarCheck::NotStarred, false);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);

    // Probe synchronously to establish gh: true, revision 1.
    let _ = star.service(dir.path(), &req("prompt")).unwrap();
    let events = star.probe_now(dir.path()).unwrap();
    let rev = events[0]["revision"].as_u64().unwrap();
    assert_eq!(events[0]["gh"], true);

    // Confirmed add fails in gh -> returns browser: true, gh: false, starred: false, bumped revision.
    let (fallback, _) = star
        .service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": rev,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(fallback["browser"], true);
    assert_eq!(fallback["starred"], false);
    assert_eq!(fallback["gh"], false);
    let next_rev = fallback["revision"].as_u64().unwrap();
    assert!(next_rev > rev);

    // Recording browser opened succeeds for the new revision and persists opened=true, starred=false.
    let (recorded, events) = star
        .service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "opened",
                "revision": next_rev,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(recorded, json!({ "recorded": true }));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "repositoryStarPrompt");
    assert_eq!(events[0]["card"], false);
    assert_eq!(events[0]["line"], false);

    let disk = dir.read_star_json();
    assert_eq!(disk["opened"], true);
    assert_eq!(disk["starred"], false);
    assert_eq!(disk["cardDue"], false);
}

#[test]
fn add_success_persists_star_clears_prompts_and_rejects_repeat() {
    let dir = TempProfile::new("add-success");
    dir.write_star(
        &json!({
            "version": 1,
            "days": ["2026-01-01", "2026-01-02", "2026-01-03"],
            "turns": 25,
            "starred": false,
            "opened": false,
            "dismissals": 0,
            "dismissedAt": null,
            "turnsAtDismissal": 0,
            "cardDue": true
        })
        .to_string(),
    );
    let runner = FakeRunner::new(StarCheck::NotStarred, true);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);

    let _ = star.service(dir.path(), &req("prompt")).unwrap();
    let events = star.probe_now(dir.path()).unwrap();
    let rev = events[0]["revision"].as_u64().unwrap();

    let (added, events) = star
        .service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": rev,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(added["gh"], true);
    assert_eq!(added["starred"], true);
    assert_eq!(added["browser"], false);
    assert!(added["revision"].as_u64().unwrap() > rev);

    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "repositoryStarPrompt");
    assert_eq!(events[0]["starred"], true);
    assert_eq!(events[0]["card"], false);
    assert_eq!(events[0]["line"], false);

    let disk = dir.read_star_json();
    assert_eq!(disk["starred"], true);
    assert_eq!(disk["cardDue"], false);

    // Repeating add with either old or new revision fails closed without running gh again.
    assert_eq!(
        star.service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": rev,
                "confirmed": true
            }),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        star.service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": added["revision"],
                "confirmed": true
            }),
        ),
        Err("operation_restricted")
    );
    assert_eq!(runner.add_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn raced_starred_probe_outweighs_failed_add() {
    let dir = TempProfile::new("raced-add");
    let runner = FakeRunner::new(StarCheck::NotStarred, false);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);

    let _ = star.service(dir.path(), &req("status")).unwrap();
    let events = star.probe_now(dir.path()).unwrap();
    let rev = events[0]["revision"].as_u64().unwrap();

    // Start a recheck that will resolve to Starred right as `star_repository` executes.
    let (done_tx, done_rx) = mpsc::channel();
    star.on_changed(move || {
        let _ = done_tx.send(());
    });
    let (gate_tx, gate_rx) = mpsc::channel();
    runner.set_check_gate(gate_rx);
    star.recheck();

    *runner.on_add.lock().unwrap() = Some(Box::new(move || {
        let _ = gate_tx.send(StarCheck::Starred);
        let _ = done_rx.recv_timeout(Duration::from_secs(2));
    }));

    let (reply, events) = star
        .service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": rev,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(reply["gh"], true);
    assert_eq!(reply["starred"], true);
    assert_eq!(reply["browser"], false);
    assert!(reply["revision"].as_u64().unwrap() > rev);
    assert!(events.iter().any(|e| e["event"] == "repositoryStar"));
    assert_eq!(dir.read_star_json()["starred"], true);
}

#[test]
fn dismiss_is_idempotent_and_second_prompt_recurs_after_pause_and_turns() {
    let dir = TempProfile::new("dismiss-cycle");
    let runner = FakeRunner::new(StarCheck::NotStarred, true);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), Arc::clone(&now));

    // Use across 3 distinct local days and 21 turns -> card and line become due.
    for _day in 0..3 {
        now.fetch_add(DAY_MS, Ordering::SeqCst);
        for _turn in 0..7 {
            let _ = star.turn_completed(dir.path()).unwrap();
        }
    }
    let (prompt, _) = star.service(dir.path(), &req("prompt")).unwrap();
    assert_eq!(prompt["card"], true);
    assert_eq!(prompt["line"], true);

    // Dismissing twice only counts as 1 dismissal.
    let (d1, ev1) = star.service(dir.path(), &req("dismiss")).unwrap();
    assert_eq!(d1["dismissed"], true);
    assert_eq!(d1["card"], false);
    assert_eq!(d1["line"], false);
    assert_eq!(ev1.last().unwrap()["event"], "repositoryStarPrompt");

    let _ = star.service(dir.path(), &req("dismiss")).unwrap();
    assert_eq!(dir.read_star_json()["dismissals"], 1);

    // Advance 30 days + 20 more turns -> card becomes due again, line stays off.
    now.fetch_add(30 * DAY_MS, Ordering::SeqCst);
    let mut prompt_events = Vec::new();
    for _ in 0..20 {
        prompt_events.extend(star.turn_completed(dir.path()).unwrap());
    }
    assert!(
        prompt_events
            .iter()
            .any(|e| e["event"] == "repositoryStarPrompt"
                && e["card"] == true
                && e["line"] == false)
    );
    // Prompt-only change must NOT emit legacy `repositoryStar`.
    assert!(!prompt_events.iter().any(|e| e["event"] == "repositoryStar"));

    // Second dismissal reaches MAX_DISMISSALS=2 and permanently ends prompts.
    let _ = star.service(dir.path(), &req("dismiss")).unwrap();
    assert_eq!(dir.read_star_json()["dismissals"], 2);
}

#[test]
fn newer_version_file_is_read_only_and_never_overwritten() {
    let dir = TempProfile::new("newer-version");
    let raw_newer = json!({
        "version": 99,
        "days": ["2026-01-01", "2026-01-02", "2026-01-03"],
        "turns": 50,
        "starred": true,
        "futureField": "keep-me"
    })
    .to_string();
    dir.write_star(&raw_newer);

    let runner = FakeRunner::new(StarCheck::NotStarred, true);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);

    let (prompt, _) = star.service(dir.path(), &req("prompt")).unwrap();
    assert_eq!(prompt["starred"], false);
    assert_eq!(prompt["card"], false);
    assert_eq!(prompt["line"], false);

    // Mutations must leave the newer-version file completely untouched on disk.
    let _ = star.turn_completed(dir.path()).unwrap();
    let _ = star.service(dir.path(), &req("dismiss")).unwrap();
    let _ = star.probe_now(dir.path()).unwrap();
    let on_disk = fs::read_to_string(dir.path().join(STATE_DIR_NAME).join(STAR_FILE_NAME)).unwrap();
    assert_eq!(on_disk, raw_newer);
}

#[test]
fn damaged_fields_sanitize_safely_and_corrupt_file_backs_up_on_write() {
    let dir = TempProfile::new("sanitize");
    dir.write_star(
        &json!({
            "version": 1,
            "days": ["bad", "2026-01-01", "2026-01-02", "2026-01-01", "2026-01-03", "2026-01-04"],
            "turns": 5_000_000,
            "starred": "yes",
            "opened": 1,
            "dismissals": 99,
            "dismissedAt": "nope",
            "turnsAtDismissal": -5,
            "cardDue": true
        })
        .to_string(),
    );

    let loaded = load_star_file(dir.path()).unwrap();
    assert!(!loaded.read_only);
    assert!(!loaded.corrupt);
    assert_eq!(
        loaded.file.days,
        vec!["2026-01-02", "2026-01-03", "2026-01-04"]
    );
    assert_eq!(loaded.file.turns, MAX_COUNT);
    assert!(!loaded.file.starred);
    assert!(!loaded.file.opened);
    assert_eq!(loaded.file.dismissals, MAX_DISMISSALS);
    assert_eq!(loaded.file.dismissed_at, None);
    assert_eq!(loaded.file.turns_at_dismissal, 0);
    assert!(loaded.file.card_due);

    // Corrupt JSON does not mutate disk on read, and backs up aside on write.
    let corrupt_dir = TempProfile::new("corrupt");
    corrupt_dir.write_star("{not-json");
    // Keep the status revision stable until the confirmed write finishes.
    let (runner, _probe_tx) = FakeRunner::gated(false);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(runner, now);

    let (status, _) = star.service(corrupt_dir.path(), &req("status")).unwrap();
    assert_eq!(
        status,
        json!({ "gh": null, "starred": false, "revision": 1 })
    );
    // Read must not have renamed or touched the corrupt file.
    assert_eq!(
        fs::read_to_string(corrupt_dir.path().join(STATE_DIR_NAME).join(STAR_FILE_NAME)).unwrap(),
        "{not-json"
    );

    // Writing `opened` backs up the corrupt file and persists clean v1 JSON.
    let (rec, _) = star
        .service(
            corrupt_dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "opened",
                "revision": 1,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(rec, json!({ "recorded": true }));
    assert_eq!(corrupt_dir.read_star_json()["opened"], true);
    let has_backup = fs::read_dir(corrupt_dir.path().join(STATE_DIR_NAME))
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("github-star.json.corrupt-")
        });
    assert!(has_backup);
}

#[test]
fn gh_output_and_path_helpers_enforce_safety() {
    assert_eq!(
        classify_check_output(Some(0), "", false),
        StarCheck::Starred
    );
    assert_eq!(
        classify_check_output(Some(1), "gh: Not Found (HTTP 404)\n", false),
        StarCheck::NotStarred
    );
    assert_eq!(
        classify_check_output(Some(1), "gh: Unauthorized (HTTP 401)\n", false),
        StarCheck::Unavailable
    );
    assert_eq!(
        classify_check_output(Some(0), "", true),
        StarCheck::Unavailable
    );

    // Windows PATH parsing rejects relative, UNC, traversal, and non-native shims.
    let win_dirs = parse_safe_path_dirs(
        r".;..\bin;\\server\share;C:\Program Files\GitHub CLI;C:\bad\..\dir;C:\tools",
        true,
    );
    assert_eq!(win_dirs, vec![r"C:\Program Files\GitHub CLI", r"C:\tools"]);
    assert_eq!(
        windows_native_pathext(Some(".CMD;.BAT;.EXE;.PS1;.COM")),
        vec![".exe", ".com"]
    );
    assert!(is_windows_native_exe(Path::new(r"C:\bin\gh.exe")));
    assert!(!is_windows_native_exe(Path::new(r"C:\bin\gh.cmd")));

    // Unix PATH parsing rejects relative and traversal entries.
    let unix_dirs = parse_safe_path_dirs(".:/usr/bin:/opt/../bad:/usr/local/bin", false);
    assert_eq!(unix_dirs, vec!["/usr/bin", "/usr/local/bin"]);

    // Fixed repository arguments never change.
    assert_eq!(STAR_CHECK_ARGS, ["api", "user/starred/Ariember/Oinas"]);
    assert_eq!(
        STAR_ADD_ARGS,
        ["api", "--method", "PUT", "user/starred/Ariember/Oinas"]
    );
}

#[test]
fn missing_profile_reads_cleanly_without_creating_files() {
    let dir = TempProfile::new("missing");
    let runner = FakeRunner::new(StarCheck::Unavailable, false);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(runner, now);

    let (status, events) = star.service(dir.path(), &req("status")).unwrap();
    assert_eq!(
        status,
        json!({ "gh": null, "starred": false, "revision": 1 })
    );
    assert!(events.is_empty());
    assert!(!dir.star_exists());

    // Empty profile path fails closed with an error.
    assert_eq!(
        star.service(Path::new(""), &req("status")),
        Err(REQUEST_FAILED)
    );
}

#[test]
fn recheck_updates_after_failure_and_allows_confirmed_retry() {
    let dir = TempProfile::new("recheck-retry");
    let runner = FakeRunner::new(StarCheck::NotStarred, false);
    let now = Arc::new(AtomicI64::new(1_767_268_800_000));
    let mut star = make_star(Arc::clone(&runner), now);

    let _ = star.service(dir.path(), &req("status")).unwrap();
    let events = star.probe_now(dir.path()).unwrap();
    let rev1 = events[0]["revision"].as_u64().unwrap();

    // First confirmed add fails -> gh flips to false and browser: true.
    let (failed, _) = star
        .service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": rev1,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(failed["gh"], false);
    assert_eq!(failed["starred"], false);
    assert_eq!(failed["browser"], true);

    // User signs back into gh -> recheck restores gh: true and retry succeeds.
    runner.set_check_result(StarCheck::NotStarred);
    runner.set_add_result(true);
    let events = star.probe_now(dir.path()).unwrap();
    let rev2 = events[0]["revision"].as_u64().unwrap();
    assert_eq!(events[0]["gh"], true);

    let (starred, _) = star
        .service(
            dir.path(),
            &json!({
                "action": "repositoryStar",
                "operation": "add",
                "revision": rev2,
                "confirmed": true
            }),
        )
        .unwrap();
    assert_eq!(starred["gh"], true);
    assert_eq!(starred["starred"], true);
    assert_eq!(starred["browser"], false);
    assert_eq!(dir.read_star_json()["starred"], true);
}
