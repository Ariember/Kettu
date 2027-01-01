//! Use the same profile owner, thread writer and permission bindings as desktop turns.
use super::*;
use crate::host::review::Reply;
use kettu_host_core::desktop::{
    history::live::Projection,
    management::turn::{Writer, user_content},
};

pub(in super::super::super) struct Transcript {
    writer: Writer,
    projection: Projection,
    start: i64,
    binding: Option<(usize, u32)>,
    finished: bool,
}

impl Transcript {
    pub(super) fn start(path: &Path, session: &str, prompt: &str) -> ResultOf<Self> {
        let mut writer = Writer::open_cli(path, session)?;
        let start = writer.next_position();
        let mut first = writer.start(prompt, now_ms() as u64)?;
        first.retain(|row| matches!(row["kind"].as_str(), Some("user" | "takeover")));
        let mut transcript = Self {
            writer,
            start,
            projection: Projection::new(session, 0, 1, 0, false),
            binding: None,
            finished: false,
        };
        transcript.projection.apply(first, true)?;
        Ok(transcript)
    }

    fn bound(&self, session: &str, resume: &Resume) -> bool {
        self.binding.is_some_and(|(id, epoch)| {
            resume.bound(id) == Some(session) && resume.rows[&id.to_string()]["epoch"] == epoch
        })
    }

    pub(in super::super::super) fn attach(
        &mut self,
        path: &Path,
        session: &str,
        resume: &Resume,
        id: usize,
        epoch: u32,
        before: Option<u64>,
    ) -> ResultOf<history::HistoryReplay> {
        if epoch == 0
            || self.bound(session, resume) && self.binding.is_some_and(|(row, _)| row != id)
        {
            return Err("invalid_session_id");
        }
        let page = self
            .projection
            .reattach(path, id, epoch, self.start, before)?;
        self.binding = Some((id, epoch));
        Ok(page)
    }

    fn publish(
        &mut self,
        entries: Vec<Value>,
        running: bool,
        session: &str,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if let Some(frame) = self.projection.apply(entries, running)?
            && self.bound(session, resume)
        {
            emit(
                responses,
                serde_json::from_value(frame).map_err(|_| "snapshot_failed")?,
            )?;
        }
        Ok(())
    }

    pub(super) fn steered(
        &mut self,
        prompt: &str,
        session: &str,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let content = user_content(&json!({"text":prompt}))?;
        let entries = self.writer.steered(content, now_ms() as u64)?;
        self.publish(entries, true, session, resume, responses)
    }

    pub(super) fn record(
        &mut self,
        session: &str,
        event: &RuntimeEvent,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let entries = self.writer.apply(event, now_ms() as u64)?;
        self.publish(entries, true, session, resume, responses)
    }

    pub(super) fn finish(
        &mut self,
        session: &str,
        outcome: &ResultOf<RuntimeOutcome>,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let result = match outcome {
            Ok(RuntimeOutcome::Completed) => Ok(RuntimeOutcome::Completed),
            Ok(RuntimeOutcome::Cancelled) => Ok(RuntimeOutcome::Cancelled),
            Err(reason) => Err(*reason),
        };
        let changed = self.writer.finish(result, now_ms() as u64)?;
        self.finished = true;
        self.publish(changed, false, session, resume, responses)
    }
}

impl Drop for Transcript {
    fn drop(&mut self) {
        if !self.finished
            && let Err(reason) = self
                .writer
                .finish(Ok(RuntimeOutcome::Cancelled), now_ms() as u64)
        {
            eprintln!("Unable to persist cancelled CLI turn ({reason}).");
        }
    }
}

impl State {
    pub(in super::super::super) fn transcript(&mut self, session: &str) -> Option<&mut Transcript> {
        self.sessions
            .get_mut(session)?
            .driver
            .as_mut()?
            .transcript
            .as_mut()
    }

    pub(in super::super::super) fn control(
        &mut self,
        session: &str,
        command: &CommandLine,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let live = self.sessions.get_mut(session).ok_or("session_closed")?;
        let driver = live.driver.as_mut().ok_or("session_closed")?;
        let transcript = driver.transcript.as_mut().ok_or("session_closed")?;
        if !transcript.bound(session, resume)
            || !transcript.binding.is_some_and(|(id, _)| id == command.id)
        {
            return Err("conflict");
        }
        match &command.request {
            Request::Cancel => {
                live.queue.clear();
                driver.stop();
            }
            Request::Choose {
                entry,
                request,
                binding: Some(binding),
                reply: Reply::Option { option, note: None },
            } if transcript.writer.matches_permission(entry, request)
                && transcript
                    .projection
                    .permits(entry, request, binding, option) =>
            {
                let changed = transcript.writer.choose(request, option, now_ms() as u64)?;
                driver
                    .controls
                    .send(RuntimeInput::Choice {
                        request: request.clone(),
                        option: option.clone(),
                    })
                    .map_err(|_| "agent_disconnected")?;
                live.permission_count = live.permission_count.saturating_sub(1);
                if live.permission_count == 0 {
                    live.status = "running";
                }
                transcript.publish(changed, true, session, resume, responses)?;
            }
            _ => return Err("conflict"),
        }
        Ok(())
    }
}

pub(super) fn announce(
    local: &mut Local,
    path: &Path,
    session: &str,
    resume: &mut Resume,
    workspace: &mut Workspace,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    let mut catalog = local.refresh_directory(path, resume, workspace, false);
    let row = catalog["sessions"]
        .as_array_mut()
        .and_then(|rows| rows.iter_mut().find(|row| row["id"] == session))
        .ok_or("snapshot_failed")?;
    if let Some((_, handle)) = resume.sessions.iter().find(|(key, _)| key == session) {
        row["handle"] = json!(handle);
    } else {
        let handle = row["handle"].as_str().ok_or("snapshot_failed")?;
        resume
            .sessions
            .push((session.to_owned(), handle.to_owned()));
    }
    let summary = serde_json::from_value(row.take()).map_err(|_| "snapshot_failed")?;
    emit(
        responses,
        Response {
            v: VERSION,
            update: Update::Summary { session: summary },
        },
    )?;
    if let Some((id, epoch)) = resume.rows.iter().find_map(|(key, row)| {
        if row["session"] != session {
            return None;
        }
        Some((
            key.parse::<usize>().ok()?,
            u32::try_from(row["epoch"].as_u64()?).ok()?,
        ))
    }) && let Some(t) = local.cli.transcript(session)
        && !t.bound(session, resume)
    {
        let page = t.attach(path, session, resume, id, epoch, None)?;
        for frame in local.replay(id, page).ok_or("snapshot_failed")? {
            emit(responses, frame)?;
        }
    }
    Ok(())
}
