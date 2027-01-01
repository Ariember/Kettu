//! `prDraft` context construction (`PullRequestContext`).
//!
//! Mirrors `live-git.ts` (`case 'prDraft'`), `service.ts` (`pullRequestContext`),
//! `pull-request-context.ts` (`resolvePullRequestBaseRef`, `readPullRequestContext`),
//! and the native parsers in `native/host-kernel/src/history.rs`.

use crate::git::{ChangedFile, parse_numstat_map};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

use super::{
    INVALID_REQUEST, OPERATION_RESTRICTED, REQUEST_FAILED, is_valid_tag_name, trim_js,
    validate_repo_root,
};

const COMMITS: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestCommit {
    subject: String,
    body: String,
}

pub(super) fn build<R, S, F, O>(
    root: &Path,
    status: &Value,
    data: &Value,
    run_git: &R,
    safe_text: &S,
    check_fields: &F,
    is_oid: &O,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
    O: Fn(&str) -> bool,
{
    check_fields(data, &["base"], &[])?;
    let base = data
        .get("base")
        .and_then(Value::as_str)
        .filter(|b| is_valid_tag_name(b) && safe_text(b))
        .ok_or(INVALID_REQUEST)?;

    let st = status.as_object().ok_or(REQUEST_FAILED)?;
    match st.get("kind").and_then(Value::as_str) {
        Some("repo") => {}
        Some("empty") => return Err(REQUEST_FAILED),
        _ => return Err(REQUEST_FAILED),
    }

    let oid = match st.get("oid") {
        Some(Value::Null) => return Err(REQUEST_FAILED),
        Some(Value::String(s)) if is_oid(s) => s.as_str(),
        _ => return Err(REQUEST_FAILED),
    };
    let branch = match st.get("branch") {
        Some(Value::String(name)) if !name.is_empty() => {
            if !safe_text(name) {
                return Err(OPERATION_RESTRICTED);
            }
            name.as_str()
        }
        Some(Value::Null) => &oid[..7],
        _ => return Err(REQUEST_FAILED),
    };
    let default_branch = match st.get("defaultBranch") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let remote_base = match st.get("base") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(
            map.get("name")
                .and_then(Value::as_str)
                .ok_or(REQUEST_FAILED)?,
        ),
        Some(_) => return Err(REQUEST_FAILED),
    };

    let _canon_root = validate_repo_root(root)?;

    let base_ref = resolve_base_ref(base, default_branch, remote_base);
    if !is_valid_tag_name(base_ref) || !safe_text(base_ref) {
        return Err(OPERATION_RESTRICTED);
    }

    let limit = COMMITS.to_string();
    let commit_range = format!("{base_ref}..HEAD");
    let diff_range = format!("{base_ref}...HEAD");

    let log_stdout = run_git(
        root,
        &[
            "log",
            "-n",
            &limit,
            "--reverse",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%s%x1f%b%x1e",
            &commit_range,
            "--",
        ],
    )?;
    let names_stdout = run_git(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "-z",
            "-M",
            "--name-status",
            &diff_range,
            "--",
        ],
    )?;
    let numbers_stdout = run_git(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "-z",
            "-M",
            "--numstat",
            &diff_range,
            "--",
        ],
    )?;

    let commits = parse_pull_request_commits(&log_stdout);
    let files = parse_name_status_with_numstat(&names_stdout, &numbers_stdout);

    Ok(json!({
        "branch": branch,
        "base": base,
        "commits": commits,
        "files": files,
    }))
}

fn resolve_base_ref<'a>(
    base: &'a str,
    default_branch: Option<&str>,
    remote_base: Option<&'a str>,
) -> &'a str {
    if default_branch == Some(base) {
        remote_base.unwrap_or(base)
    } else {
        base
    }
}

fn parse_pull_request_commits(output: &str) -> Vec<PullRequestCommit> {
    let mut commits = Vec::new();
    for record in output.split('\x1e') {
        let mut parts = record.split('\x1f');
        let subject = trim_js(parts.next().unwrap_or(""));
        if subject.is_empty() {
            continue;
        }
        let body = trim_js(parts.next().unwrap_or(""));
        commits.push(PullRequestCommit {
            subject: subject.to_owned(),
            body: body.to_owned(),
        });
    }
    commits
}

fn is_status_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_uppercase()
        && bytes[1..].iter().all(|b| b.is_ascii_digit())
}

fn status_of_letter(letter: u8) -> &'static str {
    match letter {
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        b'T' => "typechange",
        b'U' => "conflicted",
        _ => "modified",
    }
}

fn parse_name_status_with_numstat(output: &str, numstat: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut iter = output.split('\0');
    while let Some(record) = iter.next() {
        let code = trim_js(record);
        if !is_status_code(code) {
            continue;
        }
        let status = status_of_letter(code.as_bytes()[0]);
        if status == "renamed" || status == "copied" {
            let old_path = iter.next();
            let path = iter.next();
            if let (Some(old_path), Some(path)) = (old_path, path)
                && !old_path.is_empty()
                && !path.is_empty()
            {
                files.push(ChangedFile {
                    path: path.to_owned(),
                    old_path: Some(old_path.to_owned()),
                    status,
                    insertions: None,
                    deletions: None,
                });
            }
        } else if let Some(path) = iter.next()
            && !path.is_empty()
        {
            files.push(ChangedFile {
                path: path.to_owned(),
                old_path: None,
                status,
                insertions: None,
                deletions: None,
            });
        }
    }

    if !numstat.is_empty() && !files.is_empty() {
        let counts = parse_numstat_map(numstat);
        for file in &mut files {
            if file.status == "untracked" {
                continue;
            }
            if let Some(&(insertions, deletions)) = counts.get(file.path.as_str()) {
                file.insertions = insertions;
                file.deletions = deletions;
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    const OID: &str = "1111111111111111111111111111111111111111";
    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRepo {
        base: PathBuf,
        dir: PathBuf,
        global_cfg: PathBuf,
    }

    impl TempRepo {
        fn new(label: &str) -> Self {
            let base = std::env::temp_dir().join(format!(
                "kettu-drafts-pr-{label}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let dir = base.join("repo");
            let global_cfg = base.join("gitconfig");
            fs::create_dir_all(&dir).expect("mkdir repo");
            fs::write(&global_cfg, "").expect("write global config");
            Self {
                base,
                dir,
                global_cfg,
            }
        }

        fn write(&self, rel: &str, content: &[u8]) {
            let full = self.dir.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("mkdir parent");
            }
            fs::write(full, content).expect("write file");
        }

        fn git_in(&self, cwd: &Path, args: &[&str]) -> Result<String, &'static str> {
            let out = Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &self.global_cfg)
                .env("GIT_AUTHOR_NAME", "Test Author")
                .env("GIT_AUTHOR_EMAIL", "me@example.com")
                .env("GIT_COMMITTER_NAME", "Test Author")
                .env("GIT_COMMITTER_EMAIL", "me@example.com")
                .env("LC_ALL", "C")
                .output()
                .map_err(|_| REQUEST_FAILED)?;
            if !out.status.success() {
                return Err(REQUEST_FAILED);
            }
            String::from_utf8(out.stdout).map_err(|_| REQUEST_FAILED)
        }

        fn git_ok(&self, args: &[&str]) -> String {
            self.git_in(&self.dir, args)
                .expect("git command should succeed")
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        for key in ["action", "project", "version"]
            .into_iter()
            .chain(required.iter().copied())
        {
            if !obj.contains_key(key) {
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

    fn test_is_oid(s: &str) -> bool {
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn safe_ok(s: &str) -> bool {
        !s.contains("SECRET")
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }

    #[test]
    fn parses_commits_and_name_status_with_numstat() {
        assert_eq!(
            parse_pull_request_commits(
                "  Subject 1 \x1f  Body 1  \x1e  \x1f skipped \x1eSubject 2\x1f"
            ),
            vec![
                PullRequestCommit {
                    subject: "Subject 1".into(),
                    body: "Body 1".into(),
                },
                PullRequestCommit {
                    subject: "Subject 2".into(),
                    body: String::new(),
                },
            ]
        );

        let names = "A\0added.ts\0R100\0old.ts\0new.ts\0M\0bin.dat\0D\0gone.ts\0";
        let numstat = "12\t0\tadded.ts\x003\t1\t\0old.ts\0new.ts\0-\t-\tbin.dat\x000\t5\tgone.ts\0";
        let files = parse_name_status_with_numstat(names, numstat);
        assert_eq!(
            serde_json::to_value(files).unwrap(),
            json!([
                { "path": "added.ts", "oldPath": null, "status": "added", "insertions": 12, "deletions": 0 },
                { "path": "new.ts", "oldPath": "old.ts", "status": "renamed", "insertions": 3, "deletions": 1 },
                { "path": "bin.dat", "oldPath": null, "status": "modified", "insertions": null, "deletions": null },
                { "path": "gone.ts", "oldPath": null, "status": "deleted", "insertions": 0, "deletions": 5 },
            ])
        );
    }

    #[test]
    fn validates_base_status_and_resolves_remote_or_detached_branch() {
        let repo = TempRepo::new("mock");
        fs::create_dir_all(repo.dir.join(".git")).expect("mkdir .git");

        let status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": null,
            "defaultBranch": "main",
            "oid": OID,
            "detached": true,
            "base": { "name": "origin/main", "ahead": 1, "behind": 0 },
        });

        for bad_base in ["-inject", "HEAD", "a..b", "feat/SECRET"] {
            let req =
                json!({ "action": "prDraft", "project": "p", "version": 1, "base": bad_base });
            assert_eq!(
                build(
                    &repo.dir,
                    &status,
                    &req,
                    &|_, _| Err(REQUEST_FAILED),
                    &safe_ok,
                    &test_fields,
                    &test_is_oid
                ),
                Err(INVALID_REQUEST)
            );
        }

        // Unborn repo fails with request_failed.
        let unborn =
            json!({ "kind": "repo", "workspacePrefix": null, "branch": "main", "oid": null });
        let req = json!({ "action": "prDraft", "project": "p", "version": 1, "base": "main" });
        assert_eq!(
            build(
                &repo.dir,
                &unborn,
                &req,
                &|_, _| Err(REQUEST_FAILED),
                &safe_ok,
                &test_fields,
                &test_is_oid
            ),
            Err(REQUEST_FAILED)
        );

        // Default branch compares against remote base (`origin/main`), detached branch uses short OID.
        let ctx = build(
            &repo.dir,
            &status,
            &req,
            &|_, args| match args[0] {
                "log" => {
                    assert!(args.contains(&"origin/main..HEAD"));
                    Ok("feat: first\x1fwhy\x1e".to_owned())
                }
                "diff" if args.contains(&"--name-status") => {
                    assert!(args.contains(&"origin/main...HEAD"));
                    Ok("A\0feat.ts\0".to_owned())
                }
                "diff" if args.contains(&"--numstat") => {
                    assert!(args.contains(&"origin/main...HEAD"));
                    Ok("7\t0\tfeat.ts\0".to_owned())
                }
                _ => Err(REQUEST_FAILED),
            },
            &safe_ok,
            &test_fields,
            &test_is_oid,
        )
        .expect("pr context");

        assert_eq!(
            ctx,
            json!({
                "branch": &OID[..7],
                "base": "main",
                "commits": [{ "subject": "feat: first", "body": "why" }],
                "files": [{ "path": "feat.ts", "oldPath": null, "status": "added", "insertions": 7, "deletions": 0 }],
            })
        );
    }

    #[test]
    fn real_repo_pr_context_prefers_remote_default_base_and_keeps_explicit_other_base() {
        let repo = TempRepo::new("real");
        let bare = repo.base.join("remote.git");
        fs::create_dir_all(&bare).expect("mkdir bare");
        repo.git_in(&bare, &["init", "--bare", "-q", "-b", "main"])
            .expect("bare init");

        repo.git_ok(&["init", "-q", "-b", "main"]);
        repo.git_ok(&["remote", "add", "origin", bare.to_str().unwrap()]);
        repo.write("README.md", b"initial\n");
        repo.git_ok(&["add", "."]);
        repo.git_ok(&["commit", "-q", "-m", "chore: initial"]);
        repo.git_ok(&["push", "-q", "-u", "origin", "main"]);

        // Advance local main ahead of origin/main without pushing.
        repo.write("unpushed.txt", b"a\nb\n");
        repo.git_ok(&["add", "."]);
        repo.git_ok(&["commit", "-q", "-m", "feat: local main work"]);

        // Branch feature off local main and add two commits.
        repo.git_ok(&["checkout", "-q", "-b", "feat/demo"]);
        repo.write("feature.txt", b"one\ntwo\nthree\n");
        repo.git_ok(&["add", "."]);
        repo.git_ok(&["commit", "-q", "-m", "feat: add demo", "-m", "Explains why"]);
        repo.git_ok(&["mv", "README.md", "DOCS.md"]);
        repo.git_ok(&["commit", "-q", "-m", "docs: rename readme"]);
        let head = repo.git_ok(&["rev-parse", "HEAD"]).trim().to_owned();

        let status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": "feat/demo",
            "defaultBranch": "main",
            "oid": head,
            "detached": false,
            "base": { "name": "origin/main", "ahead": 3, "behind": 0 },
        });
        let req = json!({
            "action": "prDraft",
            "project": repo.dir.to_str().unwrap(),
            "version": 1,
            "base": "main",
        });

        let ctx = build(
            &repo.dir,
            &status,
            &req,
            &|_, args| repo.git_in(&repo.dir, args),
            &safe_ok,
            &test_fields,
            &test_is_oid,
        )
        .expect("real pr context");

        assert_eq!(ctx["branch"], "feat/demo");
        assert_eq!(ctx["base"], "main");
        assert_eq!(
            ctx["commits"],
            json!([
                { "subject": "feat: local main work", "body": "" },
                { "subject": "feat: add demo", "body": "Explains why" },
                { "subject": "docs: rename readme", "body": "" },
            ])
        );
        let files = ctx["files"].as_array().unwrap();
        assert_eq!(files.len(), 3);
        assert!(files.iter().any(|f| {
            f["path"] == "DOCS.md" && f["oldPath"] == "README.md" && f["status"] == "renamed"
        }));
        assert!(files.iter().any(|f| {
            f["path"] == "feature.txt"
                && f["status"] == "added"
                && f["insertions"] == 3
                && f["deletions"] == 0
        }));

        // Explicit non-default base branch compares directly against that branch.
        repo.git_ok(&["branch", "release", "main"]);
        let rel_req = json!({
            "action": "prDraft",
            "project": repo.dir.to_str().unwrap(),
            "version": 1,
            "base": "release",
        });
        let rel_ctx = build(
            &repo.dir,
            &status,
            &rel_req,
            &|_, args| repo.git_in(&repo.dir, args),
            &safe_ok,
            &test_fields,
            &test_is_oid,
        )
        .expect("explicit base pr context");
        assert_eq!(rel_ctx["base"], "release");
        assert_eq!(
            rel_ctx["commits"],
            json!([
                { "subject": "feat: add demo", "body": "Explains why" },
                { "subject": "docs: rename readme", "body": "" },
            ])
        );
        assert_eq!(rel_ctx["files"].as_array().map(Vec::len), Some(2));
    }
}
