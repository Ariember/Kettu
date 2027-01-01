//! Request history and context snapshots scoped to the live row and its epoch.
mod context;
mod readers;
mod redact;
mod requests;
mod session;
#[cfg(test)]
mod tests;

use super::*;
const MAX_PANEL_SLOTS: usize = 64;

struct RowPanelState {
    epoch: u32,
    session_id: String,
    request_pages: requests::LiveRequestPages,
    context_cache: context::ContextCache,
}

#[derive(Default)]
pub(super) struct State {
    slots: VecDeque<(usize, RowPanelState)>,
}

impl State {
    pub(super) fn remove(&mut self, id: usize) {
        self.slots.retain(|(row, _)| *row != id);
    }

    fn take(&mut self, id: usize, epoch: u32, session: &str) -> RowPanelState {
        if let Some(idx) = self.slots.iter().position(|(row, _)| *row == id)
            && let Some((_, state)) = self.slots.remove(idx)
            && state.epoch == epoch
            && state.session_id == session
        {
            return state;
        }
        RowPanelState {
            epoch,
            session_id: session.to_owned(),
            request_pages: Default::default(),
            context_cache: Default::default(),
        }
    }

    fn put(&mut self, id: usize, slot: RowPanelState) {
        self.slots.push_front((id, slot));
        self.slots.truncate(MAX_PANEL_SLOTS);
    }
}

fn bound_row(resume: &Resume, id: usize) -> Option<(String, u32)> {
    let session_id = resume.bound(id)?.to_owned();
    let row = resume.rows.get(&id.to_string())?;
    if row["op"] != "open" {
        return None;
    }
    let epoch = u32::try_from(row["epoch"].as_u64()?).ok()?;
    (epoch > 0).then_some((session_id, epoch))
}

fn panel_failure(
    action: &str,
    id: usize,
    token: Option<u32>,
    error: &'static str,
) -> ResultOf<Response> {
    let mut payload = serde_json::Map::new();
    payload.insert("v".into(), Value::from(VERSION));
    payload.insert("op".into(), Value::String("failure".into()));
    payload.insert("action".into(), Value::String(action.into()));
    payload.insert("id".into(), Value::from(id));
    if let Some(tok) = token {
        payload.insert("token".into(), Value::from(tok));
    }
    payload.insert("error".into(), Value::String(error.into()));
    serde_json::from_value(Value::Object(payload)).map_err(|_| "snapshot_failed")
}

impl Local {
    pub(super) fn panel_request(
        &mut self,
        path: &Path,
        resume: &Resume,
        command: &CommandLine,
        _responses: &Sender<Event>,
    ) -> ResultOf<Vec<Response>> {
        let id = command.id;
        match &command.request {
            Request::Context => {
                let Some((session_id, epoch)) = bound_row(resume, id) else {
                    return Ok(vec![panel_failure(
                        "context",
                        id,
                        None,
                        "session_not_started",
                    )?]);
                };
                let mut slot = self.panels.take(id, epoch, &session_id);
                let replies = context::handle_context(
                    self,
                    path,
                    id,
                    epoch,
                    &session_id,
                    &mut slot.context_cache,
                );
                self.panels.put(id, slot);
                Ok(replies)
            }
            Request::Requests {
                token,
                older,
                refresh,
            } => {
                if older.is_some() && refresh.is_some() {
                    return Err("unexpected_field");
                }
                let Some((session_id, epoch)) = bound_row(resume, id) else {
                    return Ok(vec![panel_failure(
                        "requests",
                        id,
                        Some(*token),
                        "session_not_started",
                    )?]);
                };
                let mut slot = self.panels.take(id, epoch, &session_id);
                let page = requests::handle_requests(
                    self,
                    path,
                    resume,
                    id,
                    epoch,
                    &session_id,
                    *token,
                    *older,
                    *refresh,
                    &mut slot.request_pages,
                );
                self.panels.put(id, slot);
                Ok(vec![Response {
                    v: VERSION,
                    update: Update::Requests {
                        id,
                        epoch: Some(epoch),
                        token: *token,
                        page,
                    },
                }])
            }
            _ => Err("unsupported_op"),
        }
    }
}
