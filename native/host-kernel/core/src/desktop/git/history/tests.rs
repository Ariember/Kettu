use super::author::{
    MAX_CACHED_COMMIT_AUTHORS, MAX_COMMIT_AVATARS, extract_initials, palette_index,
    resolve_avatar_url,
};
use super::filter::{format_iso8601_utc_ms, is_valid_graph_ref, unquote_git_path};
use super::parse::{parse_commit_co_authors, valid_pane_path_structural};
use super::*;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kettu-git-history-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let target = self.path.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(target, bytes).expect("write fixture file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git_cmd(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
    for &(k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_real_git(dir: &Path, args: &[&str]) -> Result<String, &'static str> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .map_err(|_| REQUEST_FAILED)?;
    if !out.status.success() {
        return Err(REQUEST_FAILED);
    }
    String::from_utf8(out.stdout).map_err(|_| REQUEST_FAILED)
}

fn test_is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn test_safe(s: &str) -> bool {
    !s.contains("SECRET_TOKEN")
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    for base in ["action", "project", "version"] {
        if !obj.contains_key(base) {
            return Err(INVALID_REQUEST);
        }
    }
    for req in required {
        if !obj.contains_key(*req) {
            return Err(INVALID_REQUEST);
        }
    }
    for key in obj.keys() {
        let k = key.as_str();
        if !matches!(k, "action" | "project" | "version")
            && !required.contains(&k)
            && !optional.contains(&k)
        {
            return Err(INVALID_REQUEST);
        }
    }
    Ok(())
}

fn init_repo(dir: &Path) {
    git_cmd(dir, &["init", "-b", "main"], &[]);
    git_cmd(dir, &["config", "user.name", "Alice Chen"], &[]);
    git_cmd(
        dir,
        &[
            "config",
            "user.email",
            "12345+alice@users.noreply.github.com",
        ],
        &[],
    );
}

fn commit_file(
    tmp: &TempDir,
    rel: &str,
    content: &[u8],
    message: &str,
    author: (&str, &str),
    ts: &str,
) -> String {
    tmp.write(rel, content);
    git_cmd(&tmp.path, &["add", "--", rel], &[]);
    let env = [
        ("GIT_AUTHOR_NAME", author.0),
        ("GIT_AUTHOR_EMAIL", author.1),
        ("GIT_COMMITTER_NAME", author.0),
        ("GIT_COMMITTER_EMAIL", author.1),
        ("GIT_AUTHOR_DATE", ts),
        ("GIT_COMMITTER_DATE", ts),
    ];
    git_cmd(&tmp.path, &["commit", "-m", message], &env);
    git_cmd(&tmp.path, &["rev-parse", "HEAD"], &[])
        .trim()
        .to_owned()
}

fn repo_status(oid: Option<&str>, branch: Option<&str>, detached: bool, commits: Value) -> Value {
    json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": branch,
        "defaultBranch": "main",
        "oid": oid,
        "detached": detached,
        "upstream": null,
        "base": null,
        "remote": null,
        "push": null,
        "lastFetchedAt": null,
        "operation": null,
        "conflicts": 0,
        "tracked": 0,
        "untracked": 0,
        "insertions": 0,
        "deletions": 0,
        "commits": commits,
        "files": [],
        "omitted": 0,
    })
}

#[test]
fn real_repo_graph_pagination_refs_local_only_and_stats() {
    let remote = TempDir::new("remote");
    git_cmd(&remote.path, &["init", "--bare", "-b", "main"], &[]);

    let repo = TempDir::new("graph");
    init_repo(&repo.path);
    let remote_str = remote.path.to_str().expect("remote path");
    git_cmd(&repo.path, &["remote", "add", "origin", remote_str], &[]);

    let c1 = commit_file(
        &repo,
        "src/app.rs",
        b"fn main() {}\n",
        "feat: initial commit",
        ("Alice Chen", "12345+alice@users.noreply.github.com"),
        "1700000100 +0000",
    );
    git_cmd(&repo.path, &["push", "-u", "origin", "main"], &[]);
    git_cmd(
        &repo.path,
        &["tag", "-a", "v1.0.0", "-m", "release v1.0.0"],
        &[
            ("GIT_COMMITTER_NAME", "Alice Chen"),
            (
                "GIT_COMMITTER_EMAIL",
                "12345+alice@users.noreply.github.com",
            ),
            ("GIT_COMMITTER_DATE", "1700000150 +0000"),
        ],
    );

    let c2 = commit_file(
        &repo,
        "src/app.rs",
        b"fn main() {\n    println!(\"hi\");\n}\n",
        "feat: local update\n\nBody paragraph.\n\nCo-authored-by: Bob Lin <bob@example.com>",
        ("Alice Chen", "12345+alice@users.noreply.github.com"),
        "1700000200 +0000",
    );

    git_cmd(&repo.path, &["checkout", "-b", "feat/side", &c1], &[]);
    let c3 = commit_file(
        &repo,
        "docs/notes.md",
        b"# Notes\n",
        "docs: side branch note",
        ("Bob Lin", "bob@example.com"),
        "1700000300 +0000",
    );
    git_cmd(&repo.path, &["checkout", "main"], &[]);

    let status = repo_status(Some(&c2), Some("main"), false, json!([]));
    let project = repo.path.to_str().expect("repo path");
    let mut history = History::default();

    // Page 1: limit 2, stats enabled.
    let page1 = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 2,
                "skip": 0,
                "stats": true
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("graph page 1");

    assert_eq!(page1["headOid"], c2);
    assert_eq!(page1["currentBranch"], "main");
    assert_eq!(page1["detached"], false);
    assert_eq!(page1["hasMore"], true);
    assert_eq!(page1["nextSkip"], 2);
    assert_eq!(page1["omitted"], 0);
    // Raw author email must never appear on the wire.
    assert!(!page1.to_string().contains("alice@users.noreply.github.com"));

    let commits1 = page1["commits"].as_array().expect("commits array");
    assert_eq!(commits1.len(), 2);
    assert_eq!(commits1[0]["oid"], c3);
    assert_eq!(commits1[0]["author"], "Bob Lin");
    assert_eq!(commits1[0]["authorInitials"], "BL");
    assert_eq!(commits1[0]["localOnly"], true);
    assert_eq!(commits1[0]["insertions"], 1);
    assert_eq!(commits1[0]["deletions"], 0);
    assert!(commits1[0]["avatarKey"].as_str().is_some());

    assert_eq!(commits1[1]["oid"], c2);
    assert_eq!(commits1[1]["localOnly"], true);
    assert_eq!(commits1[1]["coAuthors"][0]["name"], "Bob Lin");
    assert_eq!(commits1[1]["coAuthors"][0]["email"], "bob@example.com");
    let c2_key = commits1[1]["avatarKey"].as_str().expect("c2 avatarKey");
    assert_eq!(
        history.avatars.get(c2_key).map(String::as_str),
        Some("https://avatars.githubusercontent.com/u/12345?s=64")
    );

    // Page 2: skip 2 gets c1 (on remote, annotated tag v1.0.0, coveredByLocal on origin/main).
    let page2 = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 10,
                "skip": 2,
                "stats": true
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("graph page 2");

    assert_eq!(page2["hasMore"], false);
    assert_eq!(page2["nextSkip"], 3);
    let commits2 = page2["commits"].as_array().expect("commits2");
    assert_eq!(commits2.len(), 1);
    assert_eq!(commits2[0]["oid"], c1);
    assert!(commits2[0].get("localOnly").is_none());
    let refs = commits2[0]["refs"].as_array().expect("c1 refs");
    assert!(refs.iter().any(|r| r["kind"] == "remote"
        && r["name"] == "origin/main"
        && r["coveredByLocal"] == true));
    assert!(
        refs.iter()
            .any(|r| r["kind"] == "tag" && r["name"] == "v1.0.0")
    );

    // Graph granted capability for c1, c2, c3.
    assert!(history.graph_oids.contains(&c1));
    assert!(history.graph_oids.contains(&c2));
    assert!(history.graph_oids.contains(&c3));

    // Scoped to HEAD first-parent excludes side branch commit c3.
    let head_only = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "head": true
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("head graph");
    let head_oids: Vec<&str> = head_only["commits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["oid"].as_str())
        .collect();
    assert_eq!(head_oids, vec![c2.as_str(), c1.as_str()]);

    // Nonexistent ref returns empty page cleanly.
    let missing_ref = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "ref": "refs/heads/does-not-exist"
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("missing ref graph");
    assert_eq!(missing_ref["commits"], json!([]));
    assert_eq!(missing_ref["hasMore"], false);
}

#[test]
fn real_repo_graph_filters_message_author_coauthor_multipath_pickaxe_and_dates() {
    let repo = TempDir::new("filter");
    init_repo(&repo.path);

    let c1 = commit_file(
        &repo,
        "src/alpha.rs",
        b"const A: &str = \"one\";\n",
        "feat: alpha setup",
        ("Alice Chen", "alice@example.com"),
        "1700001000 +0000",
    );

    repo.write("src/alpha.rs", b"const A: &str = \"-needle-token\";\n");
    repo.write("docs/caf\u{00e9}.md", b"multi-path unicode doc\n");
    git_cmd(
        &repo.path,
        &["add", "--", "src/alpha.rs", "docs/caf\u{00e9}.md"],
        &[],
    );
    let env2 = [
        ("GIT_AUTHOR_NAME", "Alice Chen"),
        ("GIT_AUTHOR_EMAIL", "alice@example.com"),
        ("GIT_COMMITTER_NAME", "Alice Chen"),
        ("GIT_COMMITTER_EMAIL", "alice@example.com"),
        ("GIT_AUTHOR_DATE", "1700002000 +0000"),
        ("GIT_COMMITTER_DATE", "1700002000 +0000"),
    ];
    git_cmd(
        &repo.path,
        &[
            "commit",
            "-m",
            "fix: pair work\n\nCo-authored-by: Bob Lin <bob@example.com>",
        ],
        &env2,
    );
    let c2 = git_cmd(&repo.path, &["rev-parse", "HEAD"], &[])
        .trim()
        .to_owned();

    let c3 = commit_file(
        &repo,
        "docs/caf\u{00e9}.md",
        b"only doc changed\n",
        "docs: update cafe",
        ("Bob Lin", "bob@example.com"),
        "1700003000 +0000",
    );

    let status = repo_status(Some(&c3), Some("main"), false, json!([]));
    let project = repo.path.to_str().expect("repo path");
    let mut history = History::default();

    // Author + co-author intersection finds only c2 (Alice authored, Bob co-authored).
    let by_both_authors = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "filter": { "authors": ["Alice", "Bob"] }
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("author intersection");
    let author_oids: Vec<&str> = by_both_authors["commits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["oid"].as_str())
        .collect();
    assert_eq!(author_oids, vec![c2.as_str()]);

    // Multi-path AND filter (including non-ASCII path) finds only c2.
    let by_paths = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "stats": true,
                "filter": { "paths": ["alpha.rs", "caf\u{00e9}.md"] }
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("multi-path filter");
    let path_commits = by_paths["commits"].as_array().unwrap();
    assert_eq!(path_commits.len(), 1);
    assert_eq!(path_commits[0]["oid"], c2);
    assert_eq!(path_commits[0]["insertions"], 2);
    assert_eq!(path_commits[0]["deletions"], 1);

    // Pickaxe `-S` with leading dash safely finds c2 without flag injection.
    let by_pickaxe = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "filter": { "text": "-needle-token" }
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("pickaxe filter");
    assert_eq!(by_pickaxe["commits"].as_array().unwrap().len(), 1);
    assert_eq!(by_pickaxe["commits"][0]["oid"], c2);

    // Message + date range filter finds c1.
    let by_msg_date = history
        .read_with(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "filter": {
                    "messages": ["ALPHA"],
                    "since": 1_700_000_500_000i64,
                    "until": 1_700_001_500_000i64
                }
            }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("message/date filter");
    assert_eq!(by_msg_date["commits"].as_array().unwrap().len(), 1);
    assert_eq!(by_msg_date["commits"][0]["oid"], c1);
}

#[test]
fn real_repo_details_subrepo_details_capability_and_revision() {
    let repo = TempDir::new("details");
    init_repo(&repo.path);

    let c1 = commit_file(
        &repo,
        "old.txt",
        b"line1\nline2\nline3\nline4\n",
        "feat: base file",
        ("Alice Chen", "12345+alice@users.noreply.github.com"),
        "1700010000 +0000",
    );

    git_cmd(&repo.path, &["mv", "old.txt", "renamed.txt"], &[]);
    repo.write("bin.dat", &[0, 1, 2, 3, 0, 255]);
    git_cmd(&repo.path, &["add", "bin.dat"], &[]);
    git_cmd(
        &repo.path,
        &[
            "commit",
            "-m",
            "refactor: rename and add binary\n\nDetailed notes.\n\nCo-authored-by: Bob Lin <bob@example.com>",
        ],
        &[
            ("GIT_AUTHOR_NAME", "Alice Chen"),
            ("GIT_AUTHOR_EMAIL", "12345+alice@users.noreply.github.com"),
            ("GIT_COMMITTER_NAME", "Alice Chen"),
            (
                "GIT_COMMITTER_EMAIL",
                "12345+alice@users.noreply.github.com",
            ),
            ("GIT_AUTHOR_DATE", "1700010100 +0000"),
            ("GIT_COMMITTER_DATE", "1700010100 +0000"),
        ],
    );
    let c2 = git_cmd(&repo.path, &["rev-parse", "HEAD"], &[])
        .trim()
        .to_owned();

    let status = repo_status(
        Some(&c2),
        Some("main"),
        false,
        json!([{ "oid": c2, "subject": "refactor: rename and add binary", "pushed": false, "authoredAt": 1700010100000i64 }]),
    );
    let project = repo.path.to_str().expect("repo path");
    let mut history = History::default();

    // Unauthorized OID (c1 is neither in status.commits nor graph_oids) must fail.
    let unauthorized = history.read_with(
        &repo.path,
        &status,
        &json!({ "action": "details", "project": project, "version": 1, "oid": c1 }),
        &mut run_real_git,
        &test_safe,
        &test_fields,
        &test_is_oid,
    );
    assert_eq!(unauthorized, Err(INVALID_REQUEST));
    assert!(history.revision.is_none());

    // Status-listed OID succeeds via `details` and saves `history.revision`.
    let detail = history
        .read_with(
            &repo.path,
            &status,
            &json!({ "action": "details", "project": project, "version": 1, "oid": c2 }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("details for c2");
    assert_eq!(detail["oid"], c2);
    assert_eq!(detail["author"], "Alice Chen");
    assert_eq!(detail["authorInitials"], "AC");
    assert_eq!(detail["subject"], "refactor: rename and add binary");
    assert_eq!(detail["body"], "Detailed notes.");
    assert_eq!(
        detail["coAuthors"],
        json!([{ "name": "Bob Lin", "email": "bob@example.com" }])
    );
    assert_eq!(detail["authoredAt"], 1_700_010_100_000i64);
    assert!(
        !detail
            .to_string()
            .contains("alice@users.noreply.github.com")
    );

    let files = detail["files"].as_array().expect("detail files");
    assert_eq!(files.len(), 2);
    let renamed = files
        .iter()
        .find(|f| f["path"] == "renamed.txt")
        .expect("renamed");
    assert_eq!(renamed["status"], "renamed");
    assert_eq!(renamed["oldPath"], "old.txt");
    let binary = files
        .iter()
        .find(|f| f["path"] == "bin.dat")
        .expect("binary");
    assert_eq!(binary["status"], "added");
    assert!(binary["insertions"].is_null());
    assert!(binary["deletions"].is_null());
    assert_eq!(history.revision.as_ref(), Some(&detail));

    // Grant capability via graph_oids and read via `subrepoDetails`.
    history.graph_oids.insert(c1.clone());
    let sub_detail = history
        .read_with(
            &repo.path,
            &status,
            &json!({ "action": "subrepoDetails", "project": project, "version": 1, "oid": c1 }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("subrepoDetails for c1");
    assert_eq!(sub_detail["oid"], c1);
    assert!(sub_detail.get("coAuthors").is_none());
    assert_eq!(
        history.revision.as_ref().and_then(|v| v["oid"].as_str()),
        Some(c1.as_str())
    );
}

#[test]
fn real_repo_incoming_from_upstream_and_base() {
    let remote = TempDir::new("incoming-remote");
    git_cmd(&remote.path, &["init", "--bare", "-b", "main"], &[]);
    let remote_str = remote.path.to_str().expect("remote path");

    let repo_a = TempDir::new("incoming-a");
    init_repo(&repo_a.path);
    git_cmd(&repo_a.path, &["remote", "add", "origin", remote_str], &[]);
    let c1 = commit_file(
        &repo_a,
        "a.txt",
        b"v1\n",
        "init",
        ("Alice Chen", "12345+alice@users.noreply.github.com"),
        "1700020000 +0000",
    );
    git_cmd(&repo_a.path, &["push", "-u", "origin", "main"], &[]);

    let repo_b = TempDir::new("incoming-b");
    git_cmd(&repo_b.path, &["clone", remote_str, "."], &[]);
    let c2 = commit_file(
        &repo_b,
        "b.txt",
        b"remote change\n",
        "feat: remote commit",
        ("Remote Dev", "54321+remotedev@users.noreply.github.com"),
        "1700020500 +0000",
    );
    git_cmd(&repo_b.path, &["push", "origin", "main"], &[]);

    git_cmd(&repo_a.path, &["fetch", "origin"], &[]);

    let mut status = repo_status(Some(&c1), Some("main"), false, json!([]));
    status["upstream"] = json!({ "name": "origin/main", "ahead": 0, "behind": 1 });
    status["base"] = json!({ "name": "origin/main", "ahead": 0, "behind": 1 });
    let project = repo_a.path.to_str().expect("repo_a path");
    let mut history = History::default();

    let incoming = history
        .read_with(
            &repo_a.path,
            &status,
            &json!({ "action": "incoming", "project": project, "version": 1, "from": "upstream" }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("incoming upstream");
    assert_eq!(incoming["omitted"], 0);
    assert!(
        !incoming
            .to_string()
            .contains("remotedev@users.noreply.github.com")
    );
    let list = incoming["commits"].as_array().expect("incoming commits");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["oid"], c2);
    assert_eq!(list[0]["subject"], "feat: remote commit");
    assert_eq!(list[0]["author"], "Remote Dev");
    assert_eq!(list[0]["authorInitials"], "RD");
    assert_eq!(list[0]["pushed"], true);
    let key = list[0]["avatarKey"].as_str().expect("incoming avatar key");
    assert_eq!(
        history.avatars.get(key).map(String::as_str),
        Some("https://avatars.githubusercontent.com/u/54321?s=64")
    );

    // Missing upstream/base or unborn repo yields empty list without running git.
    let no_ref_status = repo_status(Some(&c1), Some("main"), false, json!([]));
    let empty_inc = history
        .read_with(
            &repo_a.path,
            &no_ref_status,
            &json!({ "action": "incoming", "project": project, "version": 1, "from": "base" }),
            &mut |_, _| Err("should_not_run"),
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("empty incoming");
    assert_eq!(empty_inc, json!({ "commits": [], "omitted": 0 }));
}

#[test]
fn real_repo_decorate_status_fetches_caches_and_strips_raw_email() {
    let repo = TempDir::new("decorate");
    init_repo(&repo.path);
    let c1 = commit_file(
        &repo,
        "f.txt",
        b"one\n",
        "feat: one",
        ("Alice Wu", "67890+alicewu@users.noreply.github.com"),
        "1700030000 +0000",
    );

    let mut status = repo_status(
        Some(&c1),
        Some("main"),
        false,
        json!([
            { "oid": c1, "subject": "feat: one", "pushed": false, "authoredAt": 1700030000000i64 }
        ]),
    );
    let mut history = History::default();
    history
        .decorate_with(
            &repo.path,
            &mut status,
            &mut run_real_git,
            &test_safe,
            &test_is_oid,
        )
        .expect("decorate first pass");

    assert!(
        !status
            .to_string()
            .contains("alicewu@users.noreply.github.com")
    );
    let first = &status["commits"][0];
    assert_eq!(first["author"], "Alice Wu");
    assert_eq!(first["authorInitials"], "AW");
    let key = first["avatarKey"].as_str().expect("avatar key").to_owned();
    assert_eq!(
        history.avatars.get(&key).map(String::as_str),
        Some("https://avatars.githubusercontent.com/u/67890?s=64")
    );

    // Calling decorate again on already-decorated status is idempotent and does not shell out.
    history
        .decorate_with(
            &repo.path,
            &mut status,
            &mut |_, _| Err("should_not_run"),
            &test_safe,
            &test_is_oid,
        )
        .expect("decorate idempotent");
    assert_eq!(status["commits"][0]["avatarKey"], key);

    // Fresh status with inline authorName + authorEmail strips raw email and registers avatar.
    let c2 = "2222222222222222222222222222222222222222";
    let mut status2 = repo_status(
        Some(&c1),
        Some("main"),
        false,
        json!([
            {
                "oid": c2,
                "subject": "inline",
                "pushed": false,
                "authorName": "Grace Hopper",
                "authorEmail": "octocat@users.noreply.github.com"
            },
            { "oid": c1, "subject": "cached", "pushed": true }
        ]),
    );
    history
        .decorate_with(
            &repo.path,
            &mut status2,
            &mut |_, _| Err("should_not_run"),
            &test_safe,
            &test_is_oid,
        )
        .expect("decorate inline + cached");
    assert!(status2["commits"][0].get("authorEmail").is_none());
    assert!(status2["commits"][0].get("authorName").is_none());
    assert_eq!(status2["commits"][0]["author"], "Grace Hopper");
    assert_eq!(status2["commits"][0]["authorInitials"], "GH");
    let key2 = status2["commits"][0]["avatarKey"].as_str().expect("key2");
    assert_eq!(
        history.avatars.get(key2).map(String::as_str),
        Some("https://github.com/octocat.png?size=64")
    );
    assert_eq!(status2["commits"][1]["author"], "Alice Wu");
    assert_eq!(status2["commits"][1]["avatarKey"], key);
}

#[test]
fn real_repo_unborn_and_detached_head_graph() {
    let unborn = TempDir::new("unborn");
    init_repo(&unborn.path);
    let project = unborn.path.to_str().expect("path");
    let mut history = History::default();
    let unborn_status = repo_status(None, Some("main"), false, json!([]));

    let page = history
        .read_with(
            &unborn.path,
            &unborn_status,
            &json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0 }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("unborn graph");
    assert_eq!(page["commits"], json!([]));
    assert!(page["headOid"].is_null());
    assert_eq!(page["currentBranch"], "main");
    assert_eq!(page["detached"], false);

    // Commit and detach HEAD.
    let c1 = commit_file(
        &unborn,
        "a.txt",
        b"hi\n",
        "init",
        ("Alice Chen", "alice@example.com"),
        "1700040000 +0000",
    );
    git_cmd(&unborn.path, &["checkout", "--detach", &c1], &[]);
    let detached_status = repo_status(Some(&c1), None, true, json!([]));
    let detached_page = history
        .read_with(
            &unborn.path,
            &detached_status,
            &json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0 }),
            &mut run_real_git,
            &test_safe,
            &test_fields,
            &test_is_oid,
        )
        .expect("detached graph");
    assert_eq!(detached_page["headOid"], c1);
    assert!(detached_page["currentBranch"].is_null());
    assert_eq!(detached_page["detached"], true);
    assert_eq!(detached_page["commits"][0]["refs"][0]["kind"], "head");
    assert_eq!(detached_page["commits"][0]["refs"][0]["current"], true);
}

#[test]
fn rejects_invalid_inputs_and_unsafe_text_without_mutating_state() {
    let root = std::env::temp_dir();
    let project = root.to_str().expect("root");
    let oid = "1111111111111111111111111111111111111111";
    let status = repo_status(
        Some(oid),
        Some("main"),
        false,
        json!([{ "oid": oid, "subject": "ok", "pushed": false }]),
    );
    let mut history = History::default();

    for bad in [
        json!({ "action": "graph", "project": project, "version": 1, "limit": 0, "skip": 0 }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 201, "skip": 0 }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": -1 }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 100_001 }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0, "ref": "--all" }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0, "filter": [] }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0, "filter": { "unknown": 1 } }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0, "filter": { "messages": ["   "] } }),
        json!({ "action": "graph", "project": project, "version": 1, "limit": 20, "skip": 0, "filter": { "since": -1 } }),
        json!({ "action": "incoming", "project": project, "version": 1, "from": "other" }),
        json!({ "action": "details", "project": project, "version": 1, "oid": "HEAD" }),
    ] {
        let res = history.read_with(
            &root,
            &status,
            &bad,
            &mut |_, _| Err("should_not_run"),
            &test_safe,
            &test_fields,
            &test_is_oid,
        );
        assert_eq!(res, Err(INVALID_REQUEST), "expected invalid for {bad}");
    }

    // Non-repo status rejects graph/details/incoming.
    let empty_status = json!({ "kind": "empty" });
    assert_eq!(
        history.read_with(
            &root,
            &empty_status,
            &json!({ "action": "incoming", "project": project, "version": 1, "from": "upstream" }),
            &mut |_, _| Err("should_not_run"),
            &test_safe,
            &test_fields,
            &test_is_oid,
        ),
        Err(INVALID_REQUEST)
    );

    // Redaction-sensitive subject fails before mutating `revision`.
    let mut mock_git = |_dir: &Path, args: &[&str]| -> Result<String, &'static str> {
        if args.contains(&"-s") {
            Ok(format!(
                "{oid}\0\0Alice\0alice@example.com\x001700000000\0leak SECRET_TOKEN"
            ))
        } else {
            Ok(String::new())
        }
    };
    let unsafe_res = history.read_with(
        &root,
        &status,
        &json!({ "action": "details", "project": project, "version": 1, "oid": oid }),
        &mut mock_git,
        &test_safe,
        &test_fields,
        &test_is_oid,
    );
    assert_eq!(unsafe_res, Err(REQUEST_FAILED));
    assert!(history.revision.is_none());
}

#[test]
fn author_helpers_parsers_and_cache_bounds_match_contract() {
    assert_eq!(
        resolve_avatar_url(Some("12345+octocat@users.noreply.github.com")).as_deref(),
        Some("https://avatars.githubusercontent.com/u/12345?s=64")
    );
    assert_eq!(
        resolve_avatar_url(Some("octocat@users.noreply.github.com")).as_deref(),
        Some("https://github.com/octocat.png?size=64")
    );
    assert!(
        resolve_avatar_url(Some("Alice@Example.COM"))
            .expect("gravatar")
            .starts_with("https://www.gravatar.com/avatar/")
    );
    assert!(resolve_avatar_url(Some("not-an-email")).is_none());

    assert_eq!(extract_initials(Some("Alice Chen"), None), "AC");
    assert_eq!(extract_initials(Some("dependabot[bot]"), None), "D");
    assert_eq!(extract_initials(Some("alice-wu"), None), "AW");
    assert_eq!(extract_initials(Some("\u{5f20}\u{4e09}"), None), "\u{5f20}");
    assert_eq!(
        extract_initials(Some(""), Some("123+octocat@users.noreply.github.com")),
        "O"
    );
    assert_eq!(extract_initials(Some(""), Some("")), "?");

    assert_eq!(palette_index(None, None), 1);
    assert!(palette_index(Some("Alice"), Some("alice@example.com")) < 8);

    // Bounded avatar & author caches evict oldest entries.
    let mut history = History::default();
    for i in 0..(MAX_CACHED_COMMIT_AUTHORS + 20) {
        let oid = format!("{i:040x}");
        let email = format!("user{i}@example.com");
        history.remember_commit_author(&oid, Some("User"), Some(&email), &test_is_oid);
    }
    assert_eq!(history.avatars.len(), MAX_COMMIT_AVATARS);
    assert_eq!(history.authors.len(), MAX_CACHED_COMMIT_AUTHORS);

    // Ref, path, co-author, octal unquoting, and ISO-8601 helpers.
    assert!(is_valid_graph_ref("refs/heads/feat/rust"));
    assert!(is_valid_graph_ref("refs/remotes/origin/main"));
    assert!(is_valid_graph_ref("refs/tags/v1.0.0"));
    assert!(!is_valid_graph_ref("refs/remotes/origin"));
    assert!(!is_valid_graph_ref("refs/heads/-bad"));
    assert!(!is_valid_graph_ref("HEAD"));

    assert!(valid_pane_path_structural("src/lib.rs"));
    assert!(!valid_pane_path_structural(".git/config"));
    assert!(!valid_pane_path_structural("CON.txt"));
    assert!(!valid_pane_path_structural(":magic"));
    assert!(!valid_pane_path_structural("a\\b.rs"));

    assert_eq!(
        unquote_git_path("\"docs/caf\\303\\251.md\""),
        "docs/caf\u{00e9}.md"
    );
    assert_eq!(format_iso8601_utc_ms(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(
        format_iso8601_utc_ms(8_640_000_000_000_000),
        "+275760-09-13T00:00:00.000Z"
    );

    let (body, co_authors) = parse_commit_co_authors(
        "Summary paragraph.\n\nSigned-off-by: Lead <lead@example.com>\nCo-authored-by: Alice <alice@example.com>\nCo-authored-by: \"Bob Lin\" <bob@example.com>\nCo-authored-by: Bob Duplicate <BOB@example.com>",
        "alice@example.com",
    );
    assert_eq!(
        body,
        "Summary paragraph.\n\nSigned-off-by: Lead <lead@example.com>"
    );
    assert_eq!(co_authors.len(), 1);
    assert_eq!(co_authors[0].name, "Bob Lin");
    assert_eq!(co_authors[0].email, "bob@example.com");
}

#[test]
fn real_repo_end_to_end_via_super_run_and_fields() {
    let repo = TempDir::new("e2e");
    init_repo(&repo.path);
    let c1 = commit_file(
        &repo,
        "hello.rs",
        b"pub fn hi() {}\n",
        "feat: hello world\n\nBody text.",
        ("Alice Chen", "12345+alice@users.noreply.github.com"),
        "1700050000 +0000",
    );
    let project = repo.path.to_str().expect("repo path");
    let mut status = repo_status(
        Some(&c1),
        Some("main"),
        false,
        json!([{ "oid": c1, "subject": "feat: hello world", "pushed": false, "authoredAt": 1700050000000i64 }]),
    );

    let mut history = History::default();
    history
        .decorate(&repo.path, &mut status)
        .expect("decorate via super::run");
    assert_eq!(status["commits"][0]["author"], "Alice Chen");
    assert_eq!(status["commits"][0]["authorInitials"], "AC");
    assert!(status["commits"][0]["avatarKey"].as_str().is_some());

    let graph = history
        .read(
            &repo.path,
            &status,
            &json!({
                "action": "graph",
                "project": project,
                "version": 1,
                "limit": 20,
                "skip": 0,
                "stats": true
            }),
        )
        .expect("graph via super::run");
    assert_eq!(graph["commits"][0]["oid"], c1);
    assert_eq!(graph["commits"][0]["insertions"], 1);
    assert!(history.graph_oids.contains(&c1));

    let detail = history
        .read(
            &repo.path,
            &status,
            &json!({
                "action": "details",
                "project": project,
                "version": 1,
                "oid": c1
            }),
        )
        .expect("details via super::run");
    assert_eq!(detail["oid"], c1);
    assert_eq!(detail["body"], "Body text.");
    assert_eq!(detail["files"][0]["path"], "hello.rs");
    assert_eq!(history.revision.as_ref(), Some(&detail));
}
