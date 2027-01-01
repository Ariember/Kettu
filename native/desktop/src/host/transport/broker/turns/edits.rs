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
    pub(super) fn retry_turn(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        epoch: u32,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let session = resume.bound(id).ok_or("retry_failed")?;
        if epoch == 0
            || resume.rows[&id.to_string()]["epoch"] != epoch
            || self.turns.owns(session)
            || self.sidechat.owns(session)
        {
            return Err("retry_failed");
        }
        let base = *self.lengths.get(&id).ok_or("retry_failed")?;
        let (writer, prepared) = Writer::open_retry(path, session)?;
        self.start_prepared(
            path, resume, id, epoch, session, base, writer, prepared, responses,
        )?;
        self.refresh_retried(path, session, id, epoch, responses)
    }

    // The dismissed notice belongs to the settled prefix, not the live
    // suffix. Rebase its offsets before streaming the first assistant delta.
    fn refresh_retried(
        &mut self,
        path: &Path,
        session: &str,
        id: usize,
        epoch: u32,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let active = self.turns.editable(session, id)?;
        let page = active
            .projection
            .reattach(path, id, epoch, active.live_start, None)?;
        let frames = self.replay(id, page).ok_or("snapshot_failed")?;
        self.turns.editable(session, id)?.length =
            *self.lengths.get(&id).ok_or("snapshot_failed")?;
        for frame in frames {
            emit(responses, frame)?;
        }
        Ok(())
    }

    pub(in super::super) fn retry_after_limit(
        &mut self,
        path: &Path,
        resume: &Resume,
        session: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.turns.owns(session) || self.sidechat.owns(session) {
            return Err("session_busy");
        }
        let (id, epoch, base) = if let Some((key, row)) = resume
            .rows
            .iter()
            .find(|(_, row)| row["op"] == "open" && row["session"] == session)
        {
            let id = key.parse().map_err(|_| "invalid_session_id")?;
            let epoch = row["epoch"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0)
                .ok_or("invalid_session_id")?;
            if resume.bound(id) != Some(session) {
                return Err("session_closed");
            }
            (
                id,
                epoch,
                *self.lengths.get(&id).ok_or("session_not_started")?,
            )
        } else {
            (0, 1, 0)
        };
        let now = now_ms() as u64;
        let (writer, prepared, sent) = Writer::open_after_limit(path, session, now)?;
        if writer.continuation_due_at() != self.attempted_resets.get(session).copied() {
            return Err("conflict");
        }
        self.start_prepared(
            path, resume, id, epoch, session, base, writer, prepared, responses,
        )?;
        if resume.bound(id) == Some(session) {
            self.refresh_retried(path, session, id, epoch, responses)?;
        }
        if let Some(item) = sent {
            media_queue::release(path, &item, now)?;
            if resume.bound(id) == Some(session) {
                let (_, queue) = read_queue(path, session)?;
                self.turns.publish_queue(session, id, &queue, responses)?;
            }
        }
        self.search.invalidate();
        Ok(())
    }

    fn start_prepared(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        epoch: u32,
        session: &str,
        base: usize,
        writer: Writer,
        prepared: media_queue::Prepared,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let mut media = runtime::attachments::Attachments::default();
        media.files = prepared.files;
        media.images = prepared.images;
        // Use the existing binding, never the user's new-session provider.
        // No MCP servers are granted to a timer-driven continuation.
        let unattended = writer.is_limit_continuation().then(|| Job {
            session: Some(session),
            ..Job::default()
        });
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
            unattended.as_ref(),
        )?;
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
        )
    }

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
        let epoch = resume.rows[&id.to_string()]["epoch"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("invalid_session_id")?;
        let base = *self.lengths.get(&id).ok_or("session_not_started")?;
        self.start_prepared(
            path, resume, id, epoch, session, base, writer, prepared, responses,
        )?;
        self.turns.publish_queue(session, id, &queue, responses)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_rejects_an_expired_binding_before_accessing_the_session() {
        let root = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let _lock = ProfileLock::acquire(&path).unwrap();
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let mut resume = Resume::new(None);
        resume.sessions.push(("s1".to_owned(), "handle".to_owned()));
        resume.rows.insert(
            "1".to_owned(),
            json!({"op":"open","session":"s1","epoch":5}),
        );
        local.lengths.insert(1, 1);
        let (responses, events) = async_channel::unbounded();
        for epoch in [0, 4, 6] {
            assert_eq!(
                local.retry_turn(&path, &resume, 1, epoch, &responses),
                Err("retry_failed")
            );
        }
        assert!(events.is_empty());
        assert!(!local.turns.owns("s1"));
    }
}
