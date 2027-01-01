use super::*;
use kettu_host_core::desktop::management::turn::edits::{
    queue as media_queue, read_queue, replace_queue,
};

pub(super) struct Steering {
    entry: String,
    content: TurnContent,
    token: u32,
    id: usize,
}

pub(in super::super) fn steer_reply(
    id: usize,
    token: u32,
    result: ResultOf<Value>,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    let update = if token != 0 {
        Update::Service(
            crate::host::services::Frame::local(id, "queueundo", token, || {
                result.map_err(committed)
            })
            .ok_or("invalid_request")?,
        )
    } else if let Err(error) = result {
        return emit(responses, serde_json::from_value(json!({"v":VERSION,"op":"failure","id":id,"action":"sendnow","error":committed(error)})).map_err(|_|"snapshot_failed")?);
    } else {
        return Ok(());
    };
    emit(responses, Response { v: VERSION, update })
}

impl Active {
    pub(super) fn finish_steer(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
        accepted: bool,
    ) -> ResultOf<()> {
        let Some(req) = self.steering.take() else {
            return Ok(());
        };
        let result = (|| {
            if !accepted {
                return Err("sendnow_failed");
            }
            let (_, previous) = read_queue(path, &self.session)?;
            let mut queue = previous.clone();
            let at = queue
                .iter()
                .position(|v| v["id"] == req.entry)
                .ok_or("conflict")?;
            let item = queue.remove(at);
            replace_queue(path, &self.session, &previous, &queue)?;
            self.projection.set_queue(&queue, self.length)?;
            let changed = self.writer.steered(req.content, now_ms() as u64)?;
            self.publish(changed, true, resume, responses)?;
            media_queue::release(path, &item, now_ms() as u64)?;
            Ok(json!({"kind":"steered","entry":req.entry}))
        })();
        steer_reply(req.id, req.token, result, responses)
    }
}

impl Turns {
    fn editable(&mut self, session: &str, id: usize) -> ResultOf<&mut Active> {
        self.running
            .values_mut()
            .find(|a| a.session == session && a.id == id && a.job.is_none())
            .ok_or("session_busy")
    }

    pub(in super::super) fn edit_writer(
        &mut self,
        session: &str,
        id: usize,
    ) -> ResultOf<&mut Writer> {
        Ok(&mut self.editable(session, id)?.writer)
    }

    pub(in super::super) fn publish_queue(
        &mut self,
        session: &str,
        id: usize,
        queue: &[Value],
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let active = self.editable(session, id)?;
        let frame = active.projection.set_queue(queue, active.length)?;
        emit(
            responses,
            serde_json::from_value(frame).map_err(|_| "snapshot_failed")?,
        )
    }

    pub(in super::super) fn queue_busy(&self, session: &str, entry: &str) -> bool {
        self.running.values().any(|a| {
            a.session == session
                && (a.steering.as_ref().is_some_and(|s| s.entry == entry)
                    || a.send_now.as_deref() == Some(entry))
        })
    }

    pub(in super::super) fn interrupt_for(
        &mut self,
        path: &Path,
        session: &str,
        id: usize,
        item: &Value,
        steer: Option<u32>,
    ) -> ResultOf<()> {
        let active = self.editable(session, id)?;
        if active.stopped
            || active.steering.is_some()
            || active.writer.controls()["waiting"] == true
        {
            return Err("session_busy");
        }
        let driver = active.driver.as_ref().ok_or("session_busy")?;
        let entry = item["id"].as_str().ok_or("invalid_entry")?;
        let prepared = media_queue::prepare(path, &active.writer.cwd, item, now_ms() as u64)?;
        if let Some(token) = steer {
            if active.writer.agent != "codex"
                || !active.writer.controls()["pending"]["model"].is_null()
            {
                return Err("operation_restricted");
            }
            driver.send(runtime::Input::SteerMedia {
                text: prepared.text,
                images: prepared.images,
                files: prepared.files,
            })?;
            active.steering = Some(Steering {
                entry: entry.into(),
                content: prepared.content,
                token,
                id,
            });
        } else {
            active.send_now = Some(entry.into());
            active.stop();
        }
        Ok(())
    }
}

impl Local {
    pub(in super::super) fn resume_queued(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        requested: Option<&str>,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let session = resume.bound(id).ok_or("invalid_session_id")?;
        if self.turns.owns(session) {
            return Err("session_busy");
        }
        let (_, mut queue) = read_queue(path, session)?;
        let Some(at) = queue
            .iter()
            .position(|v| requested.is_none_or(|s| v["id"] == s))
        else {
            return if requested.is_some() {
                Err("not_found")
            } else {
                Ok(())
            };
        };
        let item = queue.remove(at);
        let entry = item["id"].as_str().ok_or("invalid_entry")?;
        let writer = Writer::open_queued(path, session, entry)?;
        let prepared = media_queue::prepare(path, &writer.cwd, &item, now_ms() as u64)?;
        let mut media = runtime::attachments::Attachments::default();
        media.files = prepared.files;
        media.images = prepared.images;
        let plan = self.plan_ready(
            path,
            &writer.agent,
            writer.cwd.clone(),
            writer.resume.clone(),
            writer.model.clone(),
            writer.mode.clone(),
            writer.effort.clone(),
            &prepared.text,
            Some(prepared.content),
            media,
            None,
        )?;
        let epoch = resume.rows[&id.to_string()]["epoch"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("invalid_session_id")?;
        let base = *self.lengths.get(&id).ok_or("session_not_started")?;
        self.turns.start(
            writer,
            plan,
            id,
            epoch,
            session,
            base,
            self.older.contains_key(&id),
            None,
            resume,
            responses,
        )?;
        if !queue.is_empty() {
            self.turns.publish_queue(session, id, &queue, responses)?;
        }
        media_queue::release(path, &item, now_ms() as u64)?;
        Ok(())
    }

    pub(super) fn advance_queue(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        requested: Option<&str>,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if let Err(error) = self.resume_queued(path, resume, id, requested, responses) {
            emit(responses,serde_json::from_value(json!({"v":VERSION,"op":"failure","action":"resume","id":id,"error":committed(error)})).map_err(|_|"snapshot_failed")?)?;
        }
        Ok(())
    }
}
