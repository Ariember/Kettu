//! A built-in tool's approval is bound to the visible transcript and turn.
//! The CLI cannot mint or consume these request IDs.
use super::*;
use runtime::builtin::CancelToken;

pub(super) const PREFIX: &str = "oinas-builtin-";
type Action = Box<
    dyn FnOnce(&mut Local, &Path, &mut Resume, &mut Workspace, &Sender<Event>) -> ResultOf<Value>
        + Send,
>;

struct Approval {
    cancel: CancelToken,
    reply: mpsc::Sender<ResultOf<Value>>,
    action: Action,
}

#[derive(Default)]
pub(super) struct Pending {
    sequence: u64,
    requests: HashMap<String, Approval>,
}

pub(super) struct Decision(Approval, bool);

impl Decision {
    pub(super) fn run(
        self,
        local: &mut Local,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) {
        let Self(approval, allowed) = self;
        let value = if approval.cancel.is_cancelled() {
            Err("cancelled")
        } else if allowed {
            (approval.action)(local, path, resume, workspace, responses).map_err(committed)
        } else {
            Err("permission_denied")
        };
        let _ = approval.reply.send(value);
    }
}

impl Turns {
    pub(in super::super) fn ask_action(
        &mut self,
        generation: u64,
        title: String,
        detail: String,
        resume: &Resume,
        responses: &Sender<Event>,
        cancel: CancelToken,
        action: Action,
    ) -> ResultOf<mpsc::Receiver<ResultOf<Value>>> {
        let active = self.running.get_mut(&generation).ok_or("session_closed")?;
        if active.stopped
            || active.job.is_some()
            || !active.bound(resume)
            || cancel.is_cancelled()
            || active.builtin.is_none()
            || active.driver.is_none()
        {
            return Err("operation_restricted");
        }
        if title.trim().is_empty()
            || title.len() > 200
            || detail.len() > 4000
            || detail.contains('\0')
        {
            return Err("invalid_request");
        }
        let pending = &mut active.approvals;
        if pending.requests.len() >= 16 {
            return Err("session_busy");
        }
        pending.sequence = pending.sequence.checked_add(1).ok_or("request_failed")?;
        let request = format!("{PREFIX}{generation}-{}", pending.sequence);
        let changed = active
            .writer
            .apply(
                &runtime::Event::Permission {
                    request: request.clone(),
                    title,
                    detail,
                    options: vec![
                        json!({"id":"allow","name":"Allow once","kind":"allow_once"}),
                        json!({"id":"deny","name":"Reject","kind":"reject_once"}),
                    ],
                },
                now_ms() as u64,
            )
            .map_err(committed)?;
        active.publish(changed, true, resume, responses)?;
        let (reply, receiver) = mpsc::channel();
        active.approvals.requests.insert(
            request,
            Approval {
                cancel,
                reply,
                action,
            },
        );
        Ok(receiver)
    }
}

impl Active {
    pub(super) fn answer_action(
        &mut self,
        command: &Request,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<Option<Decision>> {
        let Request::Choose {
            entry,
            request,
            binding: Some(binding),
            reply: Reply::Option { option, note: None },
        } = command
        else {
            return Ok(None);
        };
        if !request.starts_with(PREFIX) {
            return Ok(None);
        }
        if self.stopped
            || !self.bound(resume)
            || !self.writer.matches_permission(entry, request)
            || !self.projection.permits(entry, request, binding, option)
            || !self.approvals.requests.contains_key(request)
        {
            return Err("conflict");
        }
        let changed = self
            .writer
            .choose(request, option, now_ms() as u64)
            .map_err(committed)?;
        self.publish(changed, true, resume, responses)?;
        let approval = self.approvals.requests.remove(request).ok_or("conflict")?;
        Ok(Some(Decision(approval, option == "allow")))
    }
}
