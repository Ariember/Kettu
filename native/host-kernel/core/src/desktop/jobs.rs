//! Local pure-Rust desktop services for `"tasks"` and `"inbox"`.
//!
//! Runs synchronously on the broker host thread without starting Node.js,
//! preserving exact persisted schema compatibility with:
//! - `<profile>/state/threads.db` (`PRAGMA user_version == 20`, table `workflow_tasks` and `entries`)
//! - `<profile>/state/agent-inbox.json` (`version: 1`)
//! - `<profile>/overview-layout.json`
//! - `<profile>/state/projects.json`, `<profile>/state/sessions.json`,
//!   `<profile>/state/running-sessions.json`, `<profile>/state/workflows.json`
//!
//! Wire schemas match `native/desktop/preview/live-tasks.ts` and
//! `native/desktop/preview/live-inbox.ts`, enabling GPUI automatic `tasks.list`,
//! `inbox.list`, detail reads, step-session transcript inspection, layout
//! persistence, and settled local management mutations without waking Node.
//!
//! An unowned running workflow task, live session delivery, startup migration or
//! reconciliation, corrupt/unsupported schema, or symlink/reparse entry fails
//! closed with `Err("needs_host")` strictly before any mutation.

mod inbox;
mod locale;
pub(super) mod storage;
mod tasks;
mod tasks_project;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde_json::Value;

/// Handles a local desktop `"tasks"` or `"inbox"` service request synchronously.
///
/// Uses the system clock, `"en"` fallback locale, and authorized non-archived
/// projects read from `<profile>/state/projects.json`.
///
/// For broker integration that also emits `token = 0` push notifications, passes
/// explicit authorized project paths from the active catalog, or supplies the UI
/// locale and wall clock, call [`service_with_events`].
pub fn service(profile: &Path, service: &str, data: &Value) -> Result<Value, &'static str> {
    service_with_events(profile, service, data, None, "en", storage::now_ms())
        .map(|(reply, _)| reply)
}

/// Handles a local desktop `"tasks"` or `"inbox"` service request and returns
/// `(response, notifications)`.
///
/// - `profile`: resolved Oinas profile root directory.
/// - `service`: `"tasks"` or `"inbox"`; any other name returns `Err("needs_host")`.
/// - `data`: raw request JSON payload (`{ "action": ... }`).
/// - `projects`: optional slice of authorized `(project_path, handle)` pairs from
///   the broker catalog; when `None`, non-archived projects are read from
///   `<profile>/state/projects.json`.
/// - `locale`: BCP 47 UI locale (e.g. `"en"`, `"zh-CN"`) for workflow, step, and
///   outcome display localization.
/// - `now_ms`: current wall-clock epoch milliseconds.
///
/// Each notification entry is `(target_service, event_data)` (`"tasks"` or
/// `"inbox"`) ready to emit on `token = 0` after the response commits.
pub fn service_with_events(
    profile: &Path,
    service: &str,
    data: &Value,
    projects: Option<&[(String, String)]>,
    locale: &str,
    now_ms: i64,
) -> Result<(Value, Vec<(&'static str, Value)>), &'static str> {
    match service {
        "tasks" => tasks::handle(profile, data, projects, locale, now_ms, &Default::default()),
        "inbox" => inbox::handle(profile, data, now_ms),
        _ => Err(storage::NEEDS_HOST),
    }
}

/// Include running tasks in read-only projections while the desktop owns them.
/// Mutation paths retain the settled-task checks.
pub fn broker_tasks(
    profile: &Path,
    data: &Value,
    projects: Option<&[(String, String)]>,
    locale: &str,
    now_ms: i64,
    owned: &std::collections::HashSet<String>,
) -> Result<(Value, Vec<(&'static str, Value)>), &'static str> {
    tasks::handle(profile, data, projects, locale, now_ms, owned)
}

/// Clears per-profile in-memory revision, pagination, undo, and known-item caches
/// held by the local `"tasks"` and `"inbox"` services.
pub fn clear_profile_state(profile: &Path) {
    tasks::clear_profile_memory(profile);
    inbox::clear_profile_memory(profile);
}
