//! Rust operations shared by the local desktop host and its workers.
mod detect;
mod diff;
mod edits;
mod files;
mod git;
mod profile;
mod pty;
mod remote;
mod screen;
mod search;
mod sqlite;
mod ssh;
mod ssh_command;
mod terminal;
mod undo;
mod viewport;
mod watch;

pub use edits::{compact_edit, compact_edit_sync};
pub use git::parse_status;
pub use profile::lock_profile;
pub use remote::{NativeStreamFramer, encode_stream_frame};
pub use sqlite::NativeSqliteDatabase;
pub use ssh::spawn_ssh;
pub use ssh_command::create_ssh_command_cancel;
pub use terminal::spawn_pty;
pub use watch::open_watch;

use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task};
use napi_derive::napi;
use serde_json::Value;

pub struct HostTask {
    method: String,
    input: String,
    stdout: Option<String>,
}

#[napi]
pub fn run_task(method: String, input: String, stdout: Option<String>) -> AsyncTask<HostTask> {
    AsyncTask::new(HostTask {
        method,
        input,
        stdout,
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
        }
        let method = self.method.as_str();
        let output = match method.split_once('.').map(|(name, _)| name) {
            Some("git") => git::run(method, input),
            Some("detect") => detect::run(method, input),
            Some("files") => files::run(method, input),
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
