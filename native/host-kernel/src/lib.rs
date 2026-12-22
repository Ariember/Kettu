//! Rust operations shared by the desktop, daemon and their workers.
mod archive;
mod detect;
mod diff;
mod edits;
mod entry_codec;
mod exec;
mod file_list;
mod files;
mod git;
mod git_metadata;
mod history;
mod host_paths;
mod js_text;
mod message_diff;
mod network;
mod process_status;
mod profile;
mod pty;
mod remote;
mod repositories;
mod screen;
mod search;
mod sqlite;
mod ssh;
mod ssh_command;
mod state_file;
mod terminal;
mod undo;
mod usage_lines;
mod viewport;
mod watch;
mod zip_archive;

pub use archive::{NativeTarReader, open_tar_buffer, open_tar_file};
pub use edits::{compact_edit, compact_edit_sync, diff_counts};
pub use entry_codec::{decode_entry_json, encode_entry_json};
pub use exec::{create_exec_cancel, windows_code_pages};
pub use git::parse_status;
pub use message_diff::{extract_message_diff_lines, extract_structured_message_diff_lines};
pub use profile::lock_profile;
pub use remote::{NativeStreamFramer, encode_stream_frame};
pub use sqlite::NativeSqliteDatabase;
pub use ssh::spawn_ssh;
pub use ssh_command::create_ssh_command_cancel;
pub use state_file::{quarantine_state_file, read_state_file, write_state_file_atomic};
pub use terminal::spawn_pty;
pub use usage_lines::NativeLineScanner;
pub use watch::open_watch;
pub use zip_archive::{NativeZipReader, open_zip_file};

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
            Some("diff") => diff::run(method, input),
            Some("undo") => undo::run(method, input),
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
