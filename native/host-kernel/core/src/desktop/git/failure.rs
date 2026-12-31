//! Keep a single bounded diagnostic for the row and repository that failed.
//! Only sanitized lines can outlive a failed command.

use super::{fields, redact};
use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAX_LINES: usize = 2000;
const MAX_CHARS: usize = 128 * 1024;
const PAGE_BUDGET: usize = 32 * 1024;

pub(super) struct Failure {
    pub(super) id: usize,
    pub(super) project: PathBuf,
    repo: PathBuf,
    operation: String,
    lines: Vec<String>,
    truncated: bool,
}

pub(super) fn clean(raw: &str) -> String {
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]|[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]"
    ).unwrap()
    });
    static KEYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?is)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)"
    ).unwrap()
    });
    static HEADERS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)\b(?:http\.[^\s=]*extraheader|authorization|(?:set-)?cookie|x-api-key|x-auth-token)\s*[:=]\s*[^\r\n]+"
    ).unwrap()
    });
    static CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)(?:\b\w*(?:token|secret|password|passwd|api[_-]?key|access_key|private_key|credential|auth)\w*\s*[:=]\s*|--(?:token|password|passwd|api-key|secret|access-token|auth-token|private-key)(?:=|\s+)|[?&](?:key|sig|signature)=)(?:"[^"\n]*"|'[^'\n]*'|[^\s]+)"#
    ).unwrap()
    });
    static URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)([a-z][a-z0-9+.-]*://)[^\s/"'<>]+@"#).unwrap());
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\b(?:npm_[A-Za-z0-9]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{12,}|sk-[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]+|AIza[0-9A-Za-z_-]{30,})\b"
    ).unwrap()
    });
    let text = raw.replace("\r\n", "\n").replace('\r', "\n");
    let text = ESCAPES.replace_all(&text, "");
    let text = KEYS.replace_all(&text, "<redacted>");
    let text = HEADERS.replace_all(&text, "<redacted>");
    let text = URL.replace_all(&text, "$1<redacted>@");
    let text = CREDENTIALS.replace_all(&text, "<redacted>");
    redact(&TOKENS.replace_all(&text, "<redacted>"))
}

pub(super) fn conflict(raw: &str) -> Option<Value> {
    let lower = raw.to_ascii_lowercase();
    if ![
        "would be overwritten by merge",
        "would be overwritten by checkout",
        "would be overwritten by switch",
        "untracked working tree files would be overwritten",
        "please commit your changes or stash them",
        "cannot switch branch",
        "overwrite untracked",
        "cannot pull with rebase: you have unstaged changes",
        "cannot pull with rebase: your index contains uncommitted changes",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return None;
    }
    let mut files = Vec::new();
    let mut collecting = false;
    for line in clean(raw).lines() {
        if line
            .to_ascii_lowercase()
            .contains("would be overwritten by ")
        {
            collecting = true;
        } else if collecting {
            let path = line.trim();
            if !line.starts_with(char::is_whitespace) || path.is_empty() {
                collecting = false;
            } else if path.len() <= 4096
                && !path.starts_with([':', '/'])
                && !path.contains('\\')
                && !path.split('/').any(|part| matches!(part, ".." | "." | ""))
                && !files.iter().any(|v| v == path)
            {
                files.push(path.to_owned());
                if files.len() >= 64 {
                    break;
                }
            }
        }
    }
    Some(
        json!({"kind":"dirtyConflict","files":files,"mentionsUntracked":lower.contains("untracked")}),
    )
}

impl Failure {
    pub(super) fn new(
        id: usize,
        project: &Path,
        repo: &Path,
        operation: &str,
        raw: &str,
    ) -> Option<Self> {
        let clean = clean(raw);
        let text = clean.trim_matches('\n');
        if text.is_empty() {
            return None;
        }
        let mut left = MAX_CHARS;
        let mut start = text.len();
        for (i, c) in text.char_indices().rev() {
            if c.len_utf16() > left {
                break;
            }
            left -= c.len_utf16();
            start = i;
        }
        let mut parts = text[start..].rsplit('\n');
        let mut lines = parts
            .by_ref()
            .take(MAX_LINES)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let truncated = start != 0 || parts.next().is_some();
        lines.reverse();
        Some(Self {
            id,
            project: project.into(),
            repo: repo.into(),
            operation: operation.into(),
            lines,
            truncated,
        })
    }

    pub(super) fn page(
        saved: Option<&Self>,
        id: usize,
        project: &Path,
        repo: &Path,
        data: &Value,
    ) -> Result<Value, &'static str> {
        fields(data, &[], &["offset", "limit"])?;
        let param = |key: &str, default: usize, min: usize, max: usize| {
            if data[key].is_null() {
                return Ok(default);
            }
            data[key]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .filter(|v| (min..=max).contains(v))
                .ok_or("invalid_request")
        };
        let offset = param("offset", 0, 0, MAX_LINES)?;
        let limit = param("limit", 120, 1, 200)?;
        let Some(log) = saved.filter(|s| s.id == id && s.project == project && s.repo == repo)
        else {
            return Ok(json!({"hasLog":false}));
        };
        let offset = offset.min(log.lines.len());
        let mut budget = PAGE_BUDGET;
        let mut lines = Vec::new();
        for line in log.lines[offset..].iter().take(limit) {
            let length = line.encode_utf16().count();
            if !lines.is_empty() && length > budget {
                break;
            }
            budget = budget.saturating_sub(length + 1);
            if length > 4096 {
                let mut used = 0;
                let mut head: String = line
                    .chars()
                    .take_while(|c| {
                        used += c.len_utf16();
                        used <= 4096
                    })
                    .collect();
                head.push('\u{2026}');
                lines.push(head);
            } else {
                lines.push(line.clone());
            }
        }
        let next = offset + lines.len();
        Ok(
            json!({"hasLog":true,"operation":log.operation,"lines":lines,"offset":offset,"nextOffset":next,
            "totalLines":log.lines.len(),"hasMore":next<log.lines.len(),"truncated":log.truncated}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_before_truncation_and_binds_pages_to_the_failing_repo() {
        let path = Path::new("project");
        let raw = "git failed\n\x1b[31mhttps://user:dummy@host/repo\x1b[0m\nAuthorization: Basic dummy\n--password dummy\napi_token=dummy\n-----BEGIN PRIVATE KEY-----\ndummy\n-----END PRIVATE KEY-----";
        let failure = Failure::new(2, path, path, "push", raw).unwrap();
        let data = json!({"project":"project","version":7,"action":"failureLog","limit":1});
        let page = Failure::page(Some(&failure), 2, path, path, &data).unwrap();
        assert_eq!(page["lines"], json!(["git failed"]));
        assert_eq!(page["hasMore"], true);
        assert!(!failure.lines.join("\n").contains("dummy"));
        assert_eq!(
            Failure::page(Some(&failure), 2, path, Path::new("other"), &data).unwrap()["hasLog"],
            false
        );
        assert_eq!(
            Failure::page(Some(&failure), 3, path, path, &data).unwrap()["hasLog"],
            false
        );
        assert!(
            Failure::new(2, path, path, "pull", &"abc\n".repeat(2001))
                .unwrap()
                .truncated
        );
    }
}
