//! Protect commits before their last checkout or branch is removed. These refs do not
//! appear in branch lists or go to a remote with push --all or --tags.

use super::git_exec::{HostBridge, WorktreeOpError};
use super::verify::is_commit_oid;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use time::OffsetDateTime;

const SAVED_REFS: &str = "refs/kettu/removed/";
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Commit {
    oid: String,
    subject: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct UnsavedCommits {
    pub(super) branch: Option<String>,
    pub(super) count: usize,
    pub(super) commits: Vec<Commit>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct SavedCommits {
    repo: String,
    #[serde(rename = "ref")]
    reference: String,
    count: usize,
    until: i64,
}

pub(super) struct LeavingCommit<'a> {
    pub(super) oid: &'a str,
    pub(super) branch: &'a str,
    pub(super) goes: bool,
    pub(super) tell: bool,
}

#[derive(Clone)]
pub(crate) struct Retention {
    now_ms: i64,
    keep_ms: i64,
}

impl Retention {
    pub(super) fn new(now_ms: Option<i64>, days: Option<u16>) -> Self {
        Self {
            now_ms: now_ms.unwrap_or_else(|| {
                (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
            }),
            // Direct kernel callers use the same retention as SAVED_COMMITS_DAYS.
            keep_ms: i64::from(days.unwrap_or(30)) * DAY_MS,
        }
    }

    fn stamp(&self, at: i64) -> Result<String, WorktreeOpError> {
        let time = OffsetDateTime::from_unix_timestamp(at.div_euclid(1000)).map_err(|_| {
            WorktreeOpError::RawGitError {
                message: "Invalid saved worktree timestamp".to_owned(),
            }
        })?;
        Ok(format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            time.year(),
            time.month() as u8,
            time.day(),
            time.hour(),
            time.minute(),
            time.second()
        ))
    }

    fn ref_name(&self, branch: &str, oid: &str) -> Result<String, WorktreeOpError> {
        let stamp = self.stamp(self.now_ms)?;
        let mut name = String::new();
        for c in branch.chars() {
            if name.len() == 60 {
                break;
            }
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
            } else if !name.is_empty() && !name.ends_with('-') {
                name.push('-');
            }
        }
        if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
        Ok(format!("{SAVED_REFS}{stamp}-{name}{}", &oid[..12]))
    }
}

fn saved_stamp<'a>(reference: &'a str, oid: &str) -> Option<&'a str> {
    let name = reference.strip_prefix(SAVED_REFS)?;
    let (stamp, suffix) = name.split_once('-')?;
    if stamp.len() != 16
        || !stamp.bytes().enumerate().all(|(i, b)| match i {
            8 => b == b'T',
            15 => b == b'Z',
            _ => b.is_ascii_digit(),
        })
        || !is_commit_oid(oid)
        || suffix.rsplit('-').next()? != &oid[..12]
    {
        return None;
    }
    Some(stamp)
}

impl HostBridge {
    pub(super) async fn checked_git(
        &self,
        repo: &str,
        label: &str,
        args: &[&str],
    ) -> Result<String, WorktreeOpError> {
        let result = self.git_default(repo, args).await?;
        if !result.ok() {
            return Err(WorktreeOpError::git_error(label, result));
        }
        Ok(result.stdout)
    }

    pub(super) async fn revision_count(
        &self,
        repo: &str,
        oid: &str,
        excluded: &[&str],
    ) -> Result<usize, WorktreeOpError> {
        let mut args = vec!["rev-list", "--count", oid, "--not", "--remotes"];
        args.extend_from_slice(excluded);
        let out = self.checked_git(repo, "git rev-list", &args).await?;
        out.trim()
            .parse()
            .map_err(|_| WorktreeOpError::RawGitError {
                message: "Invalid commit count from git rev-list".to_owned(),
            })
    }

    pub(super) async fn list_commits(
        &self,
        repo: &str,
        oid: &str,
        excluded: &[&str],
    ) -> Result<Vec<Commit>, WorktreeOpError> {
        let mut args = vec![
            "log",
            "--no-show-signature",
            "-z",
            "--max-count=20",
            "--format=%H %s",
            oid,
            "--not",
            "--remotes",
        ];
        args.extend_from_slice(excluded);
        let out = self.checked_git(repo, "git log", &args).await?;
        Ok(out
            .split('\0')
            .filter_map(|line| {
                let (oid, subject) = line.split_once(' ')?;
                Some(Commit {
                    oid: oid.to_owned(),
                    subject: subject.trim().to_owned(),
                })
            })
            .collect())
    }

    pub(super) async fn keep_commits(
        &self,
        repo: &str,
        leaving: &[LeavingCommit<'_>],
    ) -> Result<Vec<SavedCommits>, WorktreeOpError> {
        let exclude = leaving
            .iter()
            .find(|e| e.goes)
            .map(|e| format!("--exclude={}", e.branch));
        let mut excluded = Vec::new();
        excluded.extend(exclude.as_deref());
        excluded.extend(["--branches", "--tags"]);
        let mut told = Vec::new();
        let mut seen = HashSet::new();
        for entry in leaving {
            if !seen.insert(entry.oid) {
                continue;
            }
            if !is_commit_oid(entry.oid) {
                return Err(WorktreeOpError::ChangedSinceInspected);
            }
            let count = self.revision_count(repo, entry.oid, &excluded).await?;
            if count == 0 {
                continue;
            }
            let reference = self.retention.ref_name(entry.branch, entry.oid)?;
            self.checked_git(
                repo,
                "git update-ref",
                &[
                    "update-ref",
                    "-m",
                    "kettu: removed worktree",
                    &reference,
                    entry.oid,
                ],
            )
            .await?;
            // Retrying a failed removal should leave just the most recent recovery ref.
            self.drop_saved(repo, Some((entry.oid, &reference))).await?;
            if entry.tell {
                told.push(SavedCommits {
                    repo: repo.to_owned(),
                    reference,
                    count,
                    until: self.retention.now_ms.saturating_add(self.retention.keep_ms),
                });
            }
        }
        Ok(told)
    }

    pub(super) async fn sweep_saved(&self, repo: &str) -> Result<(), WorktreeOpError> {
        self.drop_saved(repo, None).await
    }

    async fn drop_saved(
        &self,
        repo: &str,
        replaced: Option<(&str, &str)>,
    ) -> Result<(), WorktreeOpError> {
        let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
        if let Some((oid, _)) = replaced {
            args.extend(["--points-at", oid]);
        }
        args.push(SAVED_REFS);
        let out = self.checked_git(repo, "git for-each-ref", &args).await?;
        let oldest = self
            .retention
            .stamp(self.retention.now_ms.saturating_sub(self.retention.keep_ms))?;
        for line in out.lines() {
            let Some((oid, reference)) = line.split_once(' ') else {
                continue;
            };
            let Some(stamp) = saved_stamp(reference, oid) else {
                continue;
            };
            let expired = match replaced {
                Some((old_oid, current)) => oid == old_oid && reference != current,
                None => stamp < oldest.as_str(),
            };
            if expired {
                self.checked_git(
                    repo,
                    "git update-ref",
                    &["update-ref", "-d", reference, oid],
                )
                .await?;
            }
        }
        Ok(())
    }
}
