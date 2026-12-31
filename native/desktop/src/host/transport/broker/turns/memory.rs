use super::*;
use kettu_host_core::desktop::management::turn;

impl Turns {
    pub(in super::super) fn add_memory(
        &mut self,
        generation: u64,
        entry: Value,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let active = self.running.get_mut(&generation).ok_or("session_closed")?;
        let entry = active
            .writer
            .add_memory(entry, now_ms() as u64)
            .map_err(committed)?;
        active.publish(vec![entry], true, resume, responses)
    }
}

impl Local {
    pub(in super::super) fn review_memory(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let session = resume.bound(id).ok_or("invalid_session_id")?;
        if !resume.has_session(session) {
            return Err("operation_restricted");
        }
        let epoch = resume.rows[&id.to_string()]["epoch"]
            .as_u64()
            .ok_or("invalid_session_id")?;
        if data["action"] == "botLink" {
            return turn::open_memory(path, &resume.projects, session, data);
        }
        if data["decision"] == "remember" && self.raw["memory"]["enabled"] == false {
            return Err("operation_restricted");
        }
        let entry = turn::review_memory(path, &resume.projects, session, data, &mut self.memories)?;
        if let Some(active) = self
            .turns
            .running
            .values_mut()
            .find(|a| a.session == session)
        {
            if active
                .projection
                .contains_entry(entry["id"].as_str().ok_or("snapshot_failed")?)
            {
                active.publish(vec![entry], true, resume, responses)?;
            } else {
                let page = active
                    .projection
                    .reattach(path, id, active.epoch, active.live_start, None)
                    .map_err(committed)?;
                for frame in self.replay(id, page).ok_or("snapshot_failed")? {
                    emit(responses, frame)?;
                }
            }
        } else {
            let page = history::open_with_cursor(path, id, epoch, session).map_err(committed)?;
            for frame in self.replay(id, page).ok_or("snapshot_failed")? {
                emit(responses, frame)?;
            }
        }
        Ok(
            json!({"ok":true,"anchor":data["anchor"],"digest":data["digest"],"decision":data["decision"]}),
        )
    }
}
