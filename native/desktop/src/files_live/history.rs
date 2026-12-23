//! Per-file Git commit history state and parser.

use super::{ChangeStatus, Failure};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileCommitEntry {
    pub oid: String,
    pub short_oid: String,
    pub subject: String,
    pub author_name: String,
    pub authored_at: u64,
    pub status: ChangeStatus,
    pub path: String,
    #[serde(default)]
    pub old_path: Option<String>,
    #[serde(default)]
    pub insertions: Option<u32>,
    #[serde(default)]
    pub deletions: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedFileHistory {
    pub commits: Vec<FileCommitEntry>,
    #[serde(default)]
    pub next_skip: u32,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default = "default_true")]
    pub is_repo: bool,
}

fn default_true() -> bool {
    true
}

pub(crate) fn parse_file_history(value: Value) -> Result<ParsedFileHistory, Failure> {
    serde_json::from_value::<ParsedFileHistory>(value).map_err(|_| Failure::Failed)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FileHistoryState {
    pub tab_id: String,
    pub open: bool,
    pub commits: Vec<FileCommitEntry>,
    pub loading: bool,
    pub has_more: bool,
    pub next_skip: u32,
    pub is_repo: bool,
    pub error: Option<Failure>,
    pub selected_oid: Option<String>,
}

impl FileHistoryState {
    pub(crate) fn reset_for_tab(&mut self, tab_id: String) {
        self.tab_id = tab_id;
        self.commits.clear();
        self.loading = true;
        self.has_more = false;
        self.next_skip = 0;
        self.is_repo = true;
        self.error = None;
        self.selected_oid = None;
    }

    pub(crate) fn clear(&mut self) {
        self.open = false;
        self.tab_id.clear();
        self.commits.clear();
        self.loading = false;
        self.has_more = false;
        self.next_skip = 0;
        self.is_repo = true;
        self.error = None;
        self.selected_oid = None;
    }

    pub(crate) fn apply_page(&mut self, page: ParsedFileHistory, append: bool) {
        self.loading = false;
        self.error = None;
        self.is_repo = page.is_repo;
        self.has_more = page.has_more;
        self.next_skip = page.next_skip;
        if append {
            for commit in page.commits {
                if !self
                    .commits
                    .iter()
                    .any(|existing| existing.oid == commit.oid)
                {
                    self.commits.push(commit);
                }
            }
        } else {
            self.commits = page.commits;
        }
    }
}

pub(crate) fn format_commit_time(authored_at_ms: u64, now_ms: u64, zh: bool) -> String {
    if authored_at_ms == 0 || now_ms < authored_at_ms {
        return if zh { "刚刚".into() } else { "now".into() };
    }
    let secs = (now_ms - authored_at_ms) / 1000;
    if secs < 60 {
        return if zh {
            "刚刚".into()
        } else {
            "just now".into()
        };
    }
    let mins = secs / 60;
    if mins < 60 {
        return if zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        };
    }
    let days = hours / 24;
    if days < 30 {
        return if zh {
            format!("{days} 天前")
        } else {
            format!("{days}d ago")
        };
    }
    let months = days / 30;
    if months < 12 {
        return if zh {
            format!("{months} 个月前")
        } else {
            format!("{months}mo ago")
        };
    }
    let years = months / 12;
    if zh {
        format!("{years} 年前")
    } else {
        format!("{years}y ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_file_history_and_deduplicates_appended_pages() {
        let raw = json!({
            "commits": [
                {
                    "oid": "1111111111111111111111111111111111111111",
                    "shortOid": "1111111",
                    "subject": "Fix parser",
                    "authorName": "Alice",
                    "authoredAt": 1700000000000u64,
                    "status": "modified",
                    "path": "src/lib.rs",
                    "oldPath": null,
                    "insertions": 5,
                    "deletions": 2
                }
            ],
            "nextSkip": 10,
            "hasMore": true,
            "isRepo": true
        });
        let page = parse_file_history(raw).expect("parse history");
        let mut state = FileHistoryState::default();
        state.apply_page(page.clone(), false);
        assert_eq!(state.commits.len(), 1);
        assert!(state.has_more);
        state.apply_page(page, true);
        assert_eq!(state.commits.len(), 1);
    }

    #[test]
    fn formats_relative_commit_times() {
        let now = 1_700_000_000_000u64;
        assert_eq!(format_commit_time(now - 30_000, now, false), "just now");
        assert_eq!(format_commit_time(now - 300_000, now, true), "5 分钟前");
        assert_eq!(format_commit_time(now - 7_200_000, now, false), "2h ago");
        assert_eq!(
            format_commit_time(now - 3 * 86_400_000, now, true),
            "3 天前"
        );
    }
}
