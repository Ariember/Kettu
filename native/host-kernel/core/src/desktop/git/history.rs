//! Native desktop Git commit history (`graph`, `incoming`, `details`,
//! `subrepoDetails`) and status commit author decoration.
//!
//! Mirrors `native/desktop/preview/live-git.ts` backed by
//! `src/agent-host/git/graph.ts`, `graph-filter.ts`, `details.ts`, and
//! `parse.ts`. All Git execution goes through `super::run` with no shell.

mod author;
mod details;
mod filter;
mod graph;
mod parse;
#[cfg(test)]
mod tests;

use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use author::{AuthorMeta, CachedAuthor, remember_author};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";
const LIST_BUDGET: isize = 512 * 1024;
const MAX_GRAPH_OIDS: usize = 5_000;

/// Per-view commit history capabilities, revision snapshot, and author/avatar caches.
#[derive(Default)]
pub(super) struct History {
    pub(super) graph_oids: HashSet<String>,
    pub(super) revision: Option<Value>,
    pub(super) avatars: HashMap<String, String>,
    avatar_order: VecDeque<String>,
    authors: HashMap<String, CachedAuthor>,
    author_order: VecDeque<String>,
}

impl History {
    /// Reads `graph`, `incoming`, `details`, or `subrepoDetails` against `root`
    /// using the flat wire `status` snapshot from `super::status`.
    pub(super) fn read(
        &mut self,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let mut run = |dir: &Path, args: &[&str]| super::run(dir, args);
        self.read_with_redactor(
            root,
            status,
            data,
            &mut run,
            &super::safe_text,
            Some(&super::redact),
            &super::fields,
            &super::is_oid,
        )
    }

    /// Populates `author`, `authorInitials`, `authorPalette`, and `avatarKey`
    /// on `status["commits"]` without exposing raw e-mail addresses.
    pub(super) fn decorate(&mut self, root: &Path, status: &mut Value) -> Result<(), &'static str> {
        let mut run = |dir: &Path, args: &[&str]| super::run(dir, args);
        self.decorate_with_redactor(
            root,
            status,
            &mut run,
            &super::safe_text,
            Some(&super::redact),
            &super::is_oid,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn read_with<R, S, F, O>(
        &mut self,
        root: &Path,
        status: &Value,
        data: &Value,
        run_git: &mut R,
        safe: &S,
        check_fields: &F,
        is_oid: &O,
    ) -> Result<Value, &'static str>
    where
        R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
        S: Fn(&str) -> bool,
        F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
        O: Fn(&str) -> bool,
    {
        self.read_with_redactor(
            root,
            status,
            data,
            run_git,
            safe,
            None,
            check_fields,
            is_oid,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn read_with_redactor<R, S, F, O>(
        &mut self,
        root: &Path,
        status: &Value,
        data: &Value,
        run_git: &mut R,
        safe: &S,
        redact: Option<&dyn Fn(&str) -> String>,
        check_fields: &F,
        is_oid: &O,
    ) -> Result<Value, &'static str>
    where
        R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
        S: Fn(&str) -> bool,
        F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
        O: Fn(&str) -> bool,
    {
        if !root.is_absolute() {
            return Err(OPERATION_RESTRICTED);
        }
        let action = data
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        match action {
            "details" | "subrepoDetails" => {
                check_fields(data, &["oid"], &[])?;
                if status.get("kind").and_then(Value::as_str) != Some("repo") {
                    return Err(INVALID_REQUEST);
                }
                details::read_details(self, root, status, data, run_git, safe, redact, is_oid)
            }
            "incoming" => {
                check_fields(data, &["from"], &[])?;
                if status.get("kind").and_then(Value::as_str) != Some("repo") {
                    return Err(INVALID_REQUEST);
                }
                details::read_incoming(self, root, status, data, run_git, safe, redact, is_oid)
            }
            "graph" => {
                check_fields(
                    data,
                    &["limit", "skip"],
                    &["head", "ref", "stats", "filter", "requestId"],
                )?;
                if status.get("kind").and_then(Value::as_str) != Some("repo") {
                    return Err(INVALID_REQUEST);
                }
                graph::read_graph(self, root, status, data, run_git, safe, redact, is_oid)
            }
            _ => Err(INVALID_REQUEST),
        }
    }

    #[cfg(test)]
    fn decorate_with<R, S, O>(
        &mut self,
        root: &Path,
        status: &mut Value,
        run_git: &mut R,
        safe: &S,
        is_oid: &O,
    ) -> Result<(), &'static str>
    where
        R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
        S: Fn(&str) -> bool,
        O: Fn(&str) -> bool,
    {
        self.decorate_with_redactor(root, status, run_git, safe, None, is_oid)
    }

    fn decorate_with_redactor<R, S, O>(
        &mut self,
        root: &Path,
        status: &mut Value,
        run_git: &mut R,
        safe: &S,
        redact: Option<&dyn Fn(&str) -> String>,
        is_oid: &O,
    ) -> Result<(), &'static str>
    where
        R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
        S: Fn(&str) -> bool,
        O: Fn(&str) -> bool,
    {
        if !root.is_absolute() {
            return Err(OPERATION_RESTRICTED);
        }
        details::decorate_status(self, root, status, run_git, safe, redact, is_oid)
    }

    fn remember_commit_author<O: Fn(&str) -> bool>(
        &mut self,
        oid: &str,
        raw_author: Option<&str>,
        raw_email: Option<&str>,
        is_oid: &O,
    ) -> AuthorMeta {
        remember_author(oid, raw_author, raw_email, self, is_oid)
    }
}
