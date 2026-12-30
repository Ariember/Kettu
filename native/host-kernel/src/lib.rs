//! Rust operations shared by the desktop, daemon and their workers.
mod agent_wire;
mod archive;
mod detect;
mod diff;
mod digest;
#[cfg(windows)]
mod dpapi;
mod edits;
mod entry_codec;
mod exec;
mod export_write;
mod file_diff;
mod file_io;
mod file_list;
mod files;
mod git;
mod git_metadata;
mod history;
mod host_paths;
mod js_text;
mod mcp_config;
mod message_diff;
mod network;
mod pdf_preview;
#[cfg(windows)]
mod power;
mod process_status;
mod process_tree;
mod profile;
use kettu_host_core::pty;
mod remote;
#[cfg(windows)]
mod remote_clipboard;
mod remote_codec;
mod repositories;
mod search;
mod send_ledger;
mod send_recovery;
mod sqlite;
mod ssh;
mod ssh_command;
mod state_file;
mod system_load;
mod terminal;
mod terminal_process;
mod thread_query;
mod thread_storage;
mod thread_write;
mod transfer;
mod turn_dispatch;
mod turn_lifecycle;
mod undo;
mod usage_lines;
mod usage_records;
mod usage_stats;
mod viewport;
mod watch;
#[cfg(windows)]
mod windows_environment;
mod worktrees;
mod wsl;
mod zip_archive;
mod zip_stream;
mod zip_write;

pub use agent_wire::NativeAgentDecoder;
pub use archive::{NativeTarReader, open_tar_buffer, open_tar_file};
pub use digest::{crc32_update, sha256};
#[cfg(windows)]
pub use dpapi::{dpapi_protect, dpapi_unprotect};
pub use edits::{compact_edit, compact_edit_sync, diff_counts};
pub use entry_codec::{decode_entry_json, encode_entry_json};
pub use exec::{create_exec_cancel, windows_code_pages};
pub use export_write::{
    ExportWriteCancel, NativeExportStream, copy_export_file_atomic, create_export_write_cancel,
    open_export_stream, write_export_file_atomic,
};
pub use file_diff::file_diff_preview;
pub use file_io::{
    file_io_commit_rename, file_io_create, file_io_delete, file_io_execute_copy,
    file_io_execute_move, file_io_file_stamp, file_io_inspect_file, file_io_locate,
    file_io_plan_move_locks, file_io_prepare_rename, file_io_read_bytes, file_io_read_content,
    file_io_read_project_file, file_io_resolve_folder, file_io_resolve_inside, file_io_save_bytes,
    file_io_stat, file_io_upload_bytes, file_io_upload_path, file_io_write_text,
};
pub use git::parse_status;
pub use mcp_config::{
    parse_mcp_config_jsonc, parse_mcp_config_names_jsonc, parse_mcp_paste_native,
    read_mcp_config_names, resolve_mcp_watch_targets, scan_mcp_configs,
};
pub use message_diff::{extract_message_diff_lines, extract_structured_message_diff_lines};
pub use pdf_preview::pdf_preview;
#[cfg(windows)]
pub use power::{NativePowerMonitor, monitor_power, set_idle_sleep_blocked};
pub use process_tree::*;
pub use profile::lock_profile;
pub use remote::{NativeStreamFramer, encode_stream_frame};
#[cfg(windows)]
pub use remote_clipboard::remote_desktop_clipboard;
pub use remote_codec::{deflate_raw, inflate_raw};
pub use search::{
    build_search_snippet, count_search_match_spans, extract_search_indexed_message,
    extract_search_message_changes, extract_search_message_text, fold_search_text,
    is_search_deferred_entry, is_search_global_tool_card, match_search_spans_utf16,
};
pub use send_ledger::*;
pub use send_recovery::*;
pub use sqlite::NativeSqliteDatabase;
pub use ssh::spawn_ssh;
pub use ssh_command::create_ssh_command_cancel;
pub use state_file::{quarantine_state_file, read_state_file, write_state_file_atomic};
pub use terminal::spawn_pty;
pub use terminal_process::*;
pub use transfer::*;
pub use turn_dispatch::*;
pub use turn_lifecycle::*;
pub use undo::{
    NativeTurnUndoSession, turn_undo_apply, turn_undo_collect_ops, turn_undo_diff_digests,
    turn_undo_open_apply, turn_undo_preview,
};
pub use usage_lines::NativeLineScanner;
pub use usage_records::*;
pub use usage_stats::*;
pub use watch::open_watch;
#[cfg(windows)]
pub use windows_environment::windows_environment;
pub use worktrees::{
    NativeWorktreeOp, NativeWorktreeSetup, WorktreeHostCall, WorktreeSetupOutput,
    WorktreeSetupRequest, spawn_worktree_setup, start_worktree_op,
};
pub use wsl::*;
pub use zip_archive::{NativeZipReader, open_zip_buffer, open_zip_file};
pub use zip_stream::*;
pub use zip_write::write_zip_buffer;

use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task};
use napi_derive::napi;
use serde_json::Value;

pub struct HostTask {
    method: String,
    input: String,
    stdout: Option<String>,
    numstat: Option<String>,
}

#[napi]
pub fn run_task(
    method: String,
    input: String,
    stdout: Option<String>,
    numstat: Option<String>,
) -> AsyncTask<HostTask> {
    AsyncTask::new(HostTask {
        method,
        input,
        stdout,
        numstat,
    })
}

impl Task for HostTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<String> {
        let mut input: Value = serde_json::from_str(&self.input)
            .map_err(|_| Error::from_reason("Invalid host kernel input"))?;
        if let Some(stdout) = self.stdout.take() {
            let fields = input
                .as_object_mut()
                .ok_or_else(|| Error::from_reason("Invalid command output metadata"))?;
            fields.insert("output".to_string(), Value::String(stdout));
            if let Some(numstat) = self.numstat.take() {
                fields.insert("numstat".to_string(), Value::String(numstat));
            }
        }
        let method = self.method.as_str();
        let output = match method.split_once('.').map(|(name, _)| name) {
            Some("git") => git::run(method, input),
            Some("gitMetadata") => git_metadata::run(method, input),
            Some("history") => history::run(method, input),
            Some("detect") => detect::run(method, input),
            Some("files") => files::run(method, input),
            Some("fileList") => file_list::run(method, input),
            Some("repositories") => repositories::run(method, input),
            Some("network") => network::run(method, input),
            Some("systemLoad") => system_load::run(method, input),
            Some("diff") => diff::run(method, input),
            Some("undo") => undo::run(method, input),
            Some("worktrees") => worktrees::run(method, input),
            _ => Err("Unsupported host operation".to_string()),
        }
        // Serde diagnostics can quote the input. Keep file contents, paths and
        // command output out of the exception propagated to host logs.
        .map_err(|_| Error::from_reason(format!("Host kernel operation failed: {method}")))?;
        serde_json::to_string(&output)
            .map_err(|_| Error::from_reason("Could not encode host kernel result"))
    }

    fn resolve(&mut self, _env: Env, output: String) -> Result<String> {
        Ok(output)
    }
}
