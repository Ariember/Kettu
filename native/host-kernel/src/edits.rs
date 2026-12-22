//! Pass large file bodies directly through N-API without JSON-escaping them
//! on the event loop. Only the compact, verified hunks travel back.
use crate::diff::{CompactDiffOptions, DiffHunk, compact_diff};
use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task, Utf16String};
use napi_derive::napi;
use serde::Serialize;

#[napi(object, object_from_js = false)]
pub struct DiffCounts {
    pub added: u32,
    pub removed: u32,
}

#[napi]
pub fn diff_counts(before: Utf16String, after: Utf16String) -> Option<DiffCounts> {
    let (added, removed) = crate::diff::digest_counts(&before, &after)?;
    Some(DiffCounts {
        added: added.try_into().ok()?,
        removed: removed.try_into().ok()?,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Edit {
    hunks: Vec<DiffHunk>,
    old_line_count: usize,
    new_line_count: usize,
}

pub struct EditTask {
    before: String,
    after: String,
    options: Option<CompactDiffOptions>,
}

impl Task for EditTask {
    type Output = Option<String>;
    type JsValue = Option<String>;

    fn compute(&mut self) -> Result<Self::Output> {
        let Some(hunks) = compact_diff(&self.before, &self.after, self.options.as_ref()) else {
            return Ok(None);
        };
        let edit = Edit {
            hunks,
            old_line_count: self.before.lines().count(),
            new_line_count: self.after.lines().count(),
        };
        serde_json::to_string(&edit)
            .map(Some)
            .map_err(|_| Error::from_reason("Could not encode edit hunks"))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi]
pub fn compact_edit(before: String, after: String) -> AsyncTask<EditTask> {
    AsyncTask::new(EditTask {
        before,
        after,
        options: None,
    })
}

#[napi]
pub fn compact_edit_sync(
    before: String,
    after: String,
    options: Option<CompactDiffOptions>,
) -> Result<Option<String>> {
    EditTask {
        before,
        after,
        options,
    }
    .compute()
}
