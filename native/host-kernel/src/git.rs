use kettu_host_core::git::{self as parser, parse_status_snapshot};
pub(crate) use kettu_host_core::git::{parse_numstat_map, run};
use napi::{Env, Task, bindgen_prelude::AsyncTask};
use napi_derive::napi;

pub struct StatusTask {
    output: String,
    fingerprint_limit: Option<usize>,
}

// The fingerprint contains nearly all the original porcelain records. Returning
// the strings directly avoids escaping, parsing and copying the whole listing.
#[napi]
pub fn parse_status(output: String, fingerprint_limit: Option<u32>) -> AsyncTask<StatusTask> {
    AsyncTask::new(StatusTask {
        output,
        fingerprint_limit: fingerprint_limit.map(|n| n as usize),
    })
}

impl Task for StatusTask {
    type Output = parser::StatusSnapshotOutput;
    type JsValue = StatusSnapshotOutput;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        Ok(parse_status_snapshot(&self.output, self.fingerprint_limit))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        let status = output.status;
        Ok(StatusSnapshotOutput {
            status: PorcelainStatus {
                oid: status.oid,
                branch: status.branch,
                detached: status.detached,
                upstream: status.upstream,
                ahead: status.ahead,
                behind: status.behind,
                staged: status.staged,
                unstaged: status.unstaged,
                untracked: status.untracked,
                conflicted: status.conflicted,
            },
            changed_count: output.changed_count,
            records_blob: output.records_blob,
            tracked_stat_paths: output.tracked_stat_paths,
            tracked_tail_blob: output.tracked_tail_blob,
            untracked_stat_paths: output.untracked_stat_paths,
            untracked_tail_blob: output.untracked_tail_blob,
            folders: output.folders,
            untracked_paths: output.untracked_paths,
        })
    }
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct PorcelainStatus {
    pub oid: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: Option<i64>,
    pub behind: i64,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

#[napi(object, object_from_js = false)]
pub struct StatusSnapshotOutput {
    pub status: PorcelainStatus,
    pub changed_count: u32,
    pub records_blob: String,
    pub tracked_stat_paths: Vec<String>,
    pub tracked_tail_blob: String,
    pub untracked_stat_paths: Vec<String>,
    pub untracked_tail_blob: String,
    pub folders: Vec<String>,
    pub untracked_paths: Vec<String>,
}
