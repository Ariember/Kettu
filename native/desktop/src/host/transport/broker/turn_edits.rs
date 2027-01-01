//! Menu selections and edit handles live only for this desktop connection.
use super::*;
use kettu_host_core::desktop::management::turn::{Writer, edits};

mod options;
mod queue;
use queue::Held;

#[derive(Default)]
pub(super) struct State {
    menus: HashMap<(usize, bool), (String, Value)>,
    pub(super) selections: HashMap<String, Value>,
    held: HashMap<String, Held>,
    previews: edits::undo::Previews,
}

fn handle() -> ResultOf<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn fields(data: &Value, allowed: &[&str]) -> ResultOf<()> {
    if data
        .as_object()
        .ok_or("invalid_request")?
        .keys()
        .any(|key| key != "action" && !allowed.contains(&key.as_str()))
    {
        return Err("unexpected_field");
    }
    Ok(())
}

fn uint(v: &Value) -> ResultOf<u32> {
    v.as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or("invalid_request")
}

impl Local {
    pub(super) fn refresh_edit(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let session = resume.bound(id).ok_or("invalid_session_id")?;
        let epoch = uint(&resume.rows[&id.to_string()]["epoch"])?;
        let page = history::open_with_cursor(path, id, epoch.into(), session)?;
        for frame in self.replay(id, page).ok_or("snapshot_failed")? {
            emit(responses, frame)?;
        }
        self.insights.notify_stale(session, true, true, responses)?;
        Ok(())
    }

    pub(super) fn turn_edit(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        service: &str,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let result = self.edit_request(path, resume, id, service, data, workspace, responses);
        result.map_err(|e| {
            if e == "needs_host" {
                "request_failed"
            } else {
                e
            }
        })
    }

    fn edit_request(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        service: &str,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if service == "options" {
            return self.options(path, resume, id, data, responses);
        }
        let session = resume.bound(id).ok_or("invalid_session_id")?;
        let running = self.turns.owns(session);
        match service {
            "queueundo" => self.queue_service(path, resume, id, session, data, responses),
            "rewind" => {
                let reply = edits::rewind(path, session, data, running, now_ms() as u64)?;
                if reply["kind"] == "rewound" || reply["alreadyCleared"] == false {
                    self.refresh_edit(path, resume, id, responses)?;
                }
                Ok(reply)
            }
            "turnundo" if running => Err("session_busy"),
            "turnundo" => {
                let reply =
                    self.turn_edits
                        .previews
                        .service(path, id, session, data, now_ms() as u64)?;
                if reply["kind"] == "applied" {
                    self.refresh_edit(path, resume, id, responses)?;
                }
                Ok(reply)
            }
            _ => Err("unsupported_op"),
        }
    }
}
