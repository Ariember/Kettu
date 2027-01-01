//! Session-index and transcript mutations for the profile owner's edit services.
use super::*;

pub mod queue;
mod retry;
mod rewind;
pub use rewind::rewind;
mod settings_undo;
pub(crate) use settings_undo::setting_patches;
pub use settings_undo::{SETTING_FIELDS, SettingsReview, undo_settings};
pub mod undo;

pub fn cached_options(profile: &Path, agent: &str) -> ResultOf<Value> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "agent-options.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(Value::Null);
    };
    if raw["version"] != 1 {
        return Err(FAILED);
    }
    Ok(raw["agents"][agent].clone())
}

struct SessionIndex<'a> {
    store: Index<'a>,
    position: usize,
    workspace: Option<PathBuf>,
}

impl<'a> SessionIndex<'a> {
    fn open(profile: &'a Path, session: &str) -> ResultOf<Self> {
        let store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        let &record = directory.records.get(session).ok_or("session_closed")?;
        if !directory.listed(record)
            || is_archived_session(record, &directory.records)
            || record.has_side
            || record.archived_at.is_some()
        {
            return Err(RESTRICTED);
        }
        let position = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .position(|v| v["id"] == session)
            .ok_or("session_closed")?;
        let row = &store.value["sessions"][position];
        if row["prepared"] == true
            || row["heldOutside"] == true
            || row["importInfo"]["tier"] == "replica"
        {
            return Err(RESTRICTED);
        }
        let owner = projects::owning_project(record, &owners.projects);
        let registered =
            directory
                .scratch
                .is_scratch_record(record, &directory.records, HOST_IS_WINDOWS)
                || owner.is_some_and(|project| {
                    let folder = path_key(&record.project_path, HOST_IS_WINDOWS);
                    project.archived_at.is_none()
                        && (path_key(&project.path, HOST_IS_WINDOWS) == folder
                            || project
                                .folders
                                .iter()
                                .any(|f| path_key(f, HOST_IS_WINDOWS) == folder))
                });
        let workspace = match &record.worktree {
            _ if !registered => None,
            Some(tree) if tree.pending || tree.removed.is_some() => None,
            Some(tree) => {
                let cwd = PathBuf::from(tree.cwd.as_deref().unwrap_or(&tree.path));
                cwd.starts_with(&tree.path).then_some(cwd)
            }
            None => Some(PathBuf::from(&record.project_path)),
        };
        Ok(Self {
            store,
            position,
            workspace,
        })
    }

    fn row(&mut self) -> &mut Value {
        &mut self.store.value["sessions"][self.position]
    }

    fn save(&self) -> ResultOf<()> {
        parse_sessions_file(&self.store.value)?;
        self.store.save()
    }
}

fn check_edit_thread(row: &Value, thread: &db::StoredThreadData) -> ResultOf<()> {
    check_turn_state(&thread.session_json)?;
    if thread.session_json["background"]
        .as_array()
        .is_some_and(|a| a.iter().any(|task| task["status"] == "running"))
    {
        return Err("session_busy");
    }
    if row["agentId"] != thread.agent_id
        || row["acpSessionId"] != thread.acp_session_id
        || thread.next_pos < 0
        || thread.updated_at < 0
        || thread.entries.iter().any(|e| {
            e.pos < 0
                || e.pos >= thread.next_pos
                || parse_entry_id(&e.entry_id).is_none()
                || e.value["id"] != e.entry_id
                || e.value["kind"] != e.kind
        })
    {
        return Err("conflict");
    }
    Ok(())
}

pub fn read_queue(profile: &Path, session: &str) -> ResultOf<(String, Vec<Value>)> {
    let mut index = SessionIndex::open(profile, session)?;
    let row = index.row();
    let agent = row["agentId"].as_str().ok_or(FAILED)?.to_owned();
    let queue = if row["queue"].is_null() {
        Vec::new()
    } else {
        row["queue"].as_array().ok_or(FAILED)?.clone()
    };
    Ok((agent, queue))
}

pub fn replace_queue(
    profile: &Path,
    session: &str,
    previous: &[Value],
    next: &[Value],
) -> ResultOf<()> {
    let mut index = SessionIndex::open(profile, session)?;
    let row = index.row();
    if row["queue"].as_array().map_or(&[][..], Vec::as_slice) != previous {
        return Err("conflict");
    }
    if next.is_empty() {
        forget(row, "queue")
    } else {
        row["queue"] = json!(next)
    }
    index.save()
}

impl Writer {
    pub fn has_pending_controls(&self) -> bool {
        !self.pending_options.is_empty()
    }

    pub fn steered(&mut self, content: TurnContent, now: u64) -> ResultOf<Vec<Value>> {
        if self.phase != TurnPhase::Running || content.items.is_empty() || now > MAX_SAFE_INT {
            return Err(INVALID);
        }
        let mut changed = Vec::new();
        self.close_streams(now, &mut changed);
        self.queued_media.extend(content.queued_media);
        self.pending_blobs.extend(content.blobs);
        let user = json!({"kind":"user","id":self.alloc_entry_id(),"at":now,"steered":true,"content":content.items});
        let pos = self.alloc_pos();
        self.stage_entry(pos, user.clone());
        self.flush_db(now)?;
        changed.push(user);
        Ok(changed)
    }

    pub fn controls(&self) -> Value {
        json!({"agent":self.agent,"model":self.model,"mode":self.mode,"effort":self.effort,
            "pending":self.pending_options,"config":self.stored_session["config"],
            "running":self.phase==TurnPhase::Running, "waiting":self.waiting_for_user})
    }

    pub fn set_control(&mut self, kind: &str, value: &str, now: u64) -> ResultOf<bool> {
        if !matches!(kind, "model" | "mode" | "effort")
            || sanitize_id(value).is_none()
            || now > MAX_SAFE_INT
        {
            return Err(INVALID);
        }
        if kind == "model" {
            let current = self
                .model
                .as_deref()
                .and_then(|id| id.strip_prefix("kettu-provider:"))
                .and_then(|id| id.split_once('/'))
                .map(|(id, _)| id);
            let launch =
                crate::desktop::providers::resolve_launch(&self.profile, &self.agent, Some(value))?;
            if current
                != launch
                    .as_ref()
                    .and_then(|p| p.selection["providerId"].as_str())
            {
                return Err(RESTRICTED);
            }
        }
        self.pending_options.insert(kind.into(), value.into());
        // A running turn retains its original permission grant until its driver exits.
        if self.phase == TurnPhase::Running {
            return Ok(true);
        }
        self.commit_pending_options();
        crate::desktop::threads::create_if_missing(&self.profile)?;
        self.conn = Some(db::open_threads_write(&self.profile)?.ok_or(FAILED)?);
        self.dirty_header = true;
        self.flush_db(now)?;
        self.save_session_index(now, IndexUpdate::MetadataOnly)?;
        Ok(false)
    }

    pub(super) fn commit_pending_options(&mut self) {
        for (key, slot) in [
            ("model", &mut self.model),
            ("mode", &mut self.mode),
            ("effort", &mut self.effort),
        ] {
            if let Some(value) = self.pending_options.remove(key) {
                *slot = Some(value)
            }
        }
        sync_config_controls(
            &mut self.stored_session,
            self.model.as_deref(),
            self.mode.as_deref(),
            self.effort.as_deref(),
        );
    }
}
