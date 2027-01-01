//! Defense-in-depth secret scanning and credential path guards for external
//! workbench migration and offline Bot packages.
//!
//! Mirrors `src/agent-host/migration/secret-scan.ts` and `src/agent-host/memory/secrets.ts`.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

use super::contract::{MigrationPlanV1, SkippedItem};

const BINARY_SAMPLE_BYTES: usize = 8 * 1024;

const CREDENTIAL_SEGMENTS: &[&str] = &[
    "codex-accounts",
    "claude-accounts",
    "auth.json",
    "credentials.json",
    "tokens.json",
    "cookies",
    "keychain",
    ".env",
    ".npmrc",
    ".netrc",
];

fn memory_secret_kind(text: &str) -> Option<&'static str> {
    static DEFINITE: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    static POSSIBLE: OnceLock<Regex> = OnceLock::new();
    let definite = DEFINITE.get_or_init(|| {
        vec![
            (
                "private-key",
                Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").unwrap(),
            ),
            (
                "github-token",
                Regex::new(r"\b(?:gh[opsur]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})\b")
                    .unwrap(),
            ),
            (
                "slack-token",
                Regex::new(r"\bxox[abpr]-[A-Za-z0-9-]{10,}\b").unwrap(),
            ),
            (
                "aws-key",
                Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
            ),
            (
                "google-api-key",
                Regex::new(r"\bAIza[0-9A-Za-z_-]{35}\b").unwrap(),
            ),
            (
                "gitlab-token",
                Regex::new(r"\bglpat-[A-Za-z0-9_-]{20,}\b").unwrap(),
            ),
            (
                "jwt",
                Regex::new(r"\beyJ[A-Za-z0-9_-]{8,1024}\.eyJ[A-Za-z0-9_-]{8,}\.").unwrap(),
            ),
        ]
    });
    for (name, re) in definite {
        if re.is_match(text) {
            return Some(name);
        }
    }
    let possible = POSSIBLE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(sk-[A-Za-z0-9_-]{20,})|\bBearer\s+([A-Za-z0-9._~+/-]{20,})|",
            r#"\b[A-Za-z_]*(?:password|passwd|secret|token|api[_-]?key)["']?\s*[:=]\s*["'\x60]?([A-Za-z0-9._~+/-]{12,})"#
        ))
        .unwrap()
    });
    for caps in possible.captures_iter(text) {
        for m in caps.iter().skip(1).flatten() {
            let s = m.as_str();
            if s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().any(|b| b.is_ascii_alphabetic()) {
                return Some("secret-token");
            }
        }
    }
    None
}

fn extra_secret_patterns() -> &'static [(&'static str, Regex)] {
    static PATTERNS: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            (
                "private-key-block",
                Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").unwrap(),
            ),
            (
                "anthropic-api-key",
                Regex::new(r"\bsk-ant-[A-Za-z0-9_-]{20,}\b").unwrap(),
            ),
            (
                "openai-api-key",
                Regex::new(r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{24,}\b").unwrap(),
            ),
            (
                "github-pat",
                Regex::new(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b").unwrap(),
            ),
            (
                "github-fine-grained-pat",
                Regex::new(r"\bgithub_pat_[A-Za-z0-9_]{24,}\b").unwrap(),
            ),
            (
                "slack-token",
                Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{16,}\b").unwrap(),
            ),
            (
                "aws-access-key",
                Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
            ),
            (
                "google-api-key",
                Regex::new(r"\bAIza[0-9A-Za-z_-]{35}\b").unwrap(),
            ),
            (
                "linear-api-key",
                Regex::new(r"\blin_api_[A-Za-z0-9]{24,}\b").unwrap(),
            ),
            (
                "bearer-token",
                Regex::new(r"\bBearer\s+[A-Za-z0-9._~+/=-]{24,}\b").unwrap(),
            ),
            (
                "generic-secret-assignment",
                Regex::new(
                    r#"(?i)\b(?:api[_-]?key|secret[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret)\s*[:=]\s*['"]?[A-Za-z0-9._~+/-]{16,}['"]?"#,
                )
                .unwrap(),
            ),
        ]
    })
}

/// Returns a descriptive secret category when `text` appears to hold a credential,
/// API key, private key, or token; returns `None` when the text is clean.
pub fn scan_migration_text_for_secrets(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        return None;
    }
    if let Some(kind) = memory_secret_kind(text) {
        return Some(kind);
    }
    for (name, re) in extra_secret_patterns() {
        if re.is_match(text) {
            return Some(name);
        }
    }
    None
}

/// Scans a file's raw bytes for secrets. Recognizes UTF-16 LE/BE BOMs and treats
/// NUL-containing non-BOM files as binary.
pub fn scan_migration_file_for_secrets(data: &[u8]) -> Option<&'static str> {
    if data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe {
        let words: Vec<u16> = data[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let text = String::from_utf16_lossy(&words);
        return scan_migration_text_for_secrets(&text);
    }
    if data.len() >= 2 && data[0] == 0xfe && data[1] == 0xff {
        let words: Vec<u16> = data[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        let text = String::from_utf16_lossy(&words);
        return scan_migration_text_for_secrets(&text);
    }
    let sample_len = data.len().min(BINARY_SAMPLE_BYTES);
    if data[..sample_len].contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    scan_migration_text_for_secrets(&text)
}

/// Returns true if `file_path` refers to an isolated auth directory, credential
/// file, or key file that must never be read or migrated.
pub fn is_migration_credential_path(file_path: &str) -> bool {
    let normalized = file_path.replace('\\', "/").to_ascii_lowercase();
    for part in normalized.split('/').filter(|s| !s.is_empty()) {
        if CREDENTIAL_SEGMENTS.contains(&part) {
            return true;
        }
        if part.ends_with(".pem") || part.ends_with(".key") || part.ends_with(".p12") {
            return true;
        }
        if part.starts_with(".env.") {
            return true;
        }
    }
    false
}

/// Defense-in-depth sanitizer run over any validated `MigrationPlanV1`.
pub fn sanitize_migration_plan_secrets(plan: MigrationPlanV1) -> MigrationPlanV1 {
    let mut skipped = plan.skipped;
    let mut seen_keys: HashSet<String> = skipped
        .iter()
        .map(|item| {
            format!(
                "{}\0{}\0{}\0{}",
                item.source,
                item.category,
                item.label,
                item.path.as_deref().unwrap_or("")
            )
        })
        .collect();
    let mut record_skip = |item: SkippedItem| {
        let key = format!(
            "{}\0{}\0{}\0{}",
            item.source,
            item.category,
            item.label,
            item.path.as_deref().unwrap_or("")
        );
        if seen_keys.insert(key) {
            skipped.push(item);
        }
    };

    let mut clean_bots = Vec::with_capacity(plan.bots.len());
    for mut bot in plan.bots {
        if is_migration_credential_path(&bot.source_path) {
            record_skip(SkippedItem {
                source: bot.source.clone(),
                category: "credential".to_owned(),
                label: bot.name.clone(),
                reason: "Bot source path falls inside a restricted credential directory".to_owned(),
                path: Some(bot.source_path.clone()),
            });
            continue;
        }
        if let Some(secret) = scan_migration_text_for_secrets(&bot.role_markdown) {
            record_skip(SkippedItem {
                source: bot.source.clone(),
                category: "secret-memory".to_owned(),
                label: format!("{} (ROLE.md)", bot.name),
                reason: format!("Skipped role text containing suspected secret ({secret})"),
                path: Some(bot.source_path.clone()),
            });
            bot.role_markdown.clear();
        }
        let mut clean_memories = Vec::with_capacity(bot.memories.len());
        for mem in bot.memories {
            if is_migration_credential_path(&mem.filename) {
                record_skip(SkippedItem {
                    source: bot.source.clone(),
                    category: "credential".to_owned(),
                    label: format!("{}/{}", bot.name, mem.filename),
                    reason: "Credential file excluded from migration".to_owned(),
                    path: Some(mem.filename),
                });
                continue;
            }
            if let Some(secret) = scan_migration_text_for_secrets(&mem.content) {
                record_skip(SkippedItem {
                    source: bot.source.clone(),
                    category: "secret-memory".to_owned(),
                    label: format!("{}/{}", bot.name, mem.filename),
                    reason: format!(
                        "Memory skipped because it contains suspected secret ({secret})"
                    ),
                    path: Some(mem.filename),
                });
                continue;
            }
            clean_memories.push(mem);
        }
        bot.memories = clean_memories;
        // Always keep migrated routines paused.
        for routine in &mut bot.routines {
            routine.enabled = false;
        }
        clean_bots.push(bot);
    }

    let mut clean_sessions = Vec::with_capacity(plan.sessions.len());
    for mut session in plan.sessions {
        if is_migration_credential_path(&session.cwd)
            || is_migration_credential_path(&session.project_root)
        {
            let label = if session.title.is_empty() {
                session.dedupe_key.clone()
            } else {
                session.title.clone()
            };
            record_skip(SkippedItem {
                source: session.source.clone(),
                category: "auth-home".to_owned(),
                label,
                reason: "Session references a restricted credential path".to_owned(),
                path: Some(session.cwd.clone()),
            });
            continue;
        }
        if let Some(turns) = session.transcript.take() {
            let mut dropped = false;
            let mut clean_turns = Vec::with_capacity(turns.len());
            for turn in turns {
                if scan_migration_text_for_secrets(&turn.text).is_some() {
                    dropped = true;
                } else {
                    clean_turns.push(turn);
                }
            }
            if dropped {
                let label = if session.title.is_empty() {
                    session.dedupe_key.clone()
                } else {
                    session.title.clone()
                };
                record_skip(SkippedItem {
                    source: session.source.clone(),
                    category: "secret-memory".to_owned(),
                    label,
                    reason: "Removed transcript turn(s) containing suspected credentials"
                        .to_owned(),
                    path: None,
                });
            }
            session.transcript = Some(clean_turns);
        }
        clean_sessions.push(session);
    }

    let mut clean_scripts = Vec::with_capacity(plan.repo_init_scripts.len());
    for mut script in plan.repo_init_scripts {
        if is_migration_credential_path(&script.file_path) {
            record_skip(SkippedItem {
                source: script.source.clone(),
                category: "credential".to_owned(),
                label: script.filename.clone(),
                reason: "Credential file excluded from repo init scripts".to_owned(),
                path: Some(script.file_path.clone()),
            });
            continue;
        }
        if let Some(secret) = scan_migration_text_for_secrets(&script.preview) {
            record_skip(SkippedItem {
                source: script.source.clone(),
                category: "credential".to_owned(),
                label: script.filename.clone(),
                reason: format!(
                    "Init script preview skipped because it contains suspected secret ({secret})"
                ),
                path: Some(script.file_path.clone()),
            });
            continue;
        }
        script.default_selected = false;
        clean_scripts.push(script);
    }

    MigrationPlanV1 {
        schema_version: plan.schema_version,
        migrator_version: plan.migrator_version,
        generated_at: plan.generated_at,
        sources: plan.sources,
        projects: plan.projects,
        sessions: clean_sessions,
        bots: clean_bots,
        repo_init_scripts: clean_scripts,
        skipped,
        warnings: plan.warnings,
    }
}
