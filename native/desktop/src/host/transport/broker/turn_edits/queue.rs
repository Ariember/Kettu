use super::*;
use edits::queue::{enqueue, queued_text, release};

const WINDOW_MS: u64 = 8000;

pub(super) struct Held {
    row: usize,
    profile: PathBuf,
    session: String,
    item: Value,
    position: usize,
    expires: Instant,
}

fn entry(v: &Value) -> ResultOf<&str> {
    v.as_str()
        .filter(|s| {
            !s.trim().is_empty()
                && !s.chars().any(char::is_control)
                && s.encode_utf16().count() <= 256
        })
        .ok_or("invalid_entry")
}

fn immediate<'a>(queue: &'a [Value], data: &Value) -> ResultOf<&'a Value> {
    let target = if data["action"] == "sendFirst" {
        fields(data, &["expectedEntry", "mode"])?;
        if !matches!(data["mode"].as_str(), Some("steer" | "sendNow")) {
            return Err("invalid_request");
        }
        let first = queue
            .iter()
            .find(|v| queued_text(v).is_some())
            .ok_or("not_found")?;
        if first["id"] != entry(&data["expectedEntry"])? {
            return Err("conflict");
        }
        first
    } else {
        fields(data, &["entry"])?;
        let key = entry(&data["entry"])?;
        queue.iter().find(|v| v["id"] == key).ok_or("not_found")?
    };
    entry(&target["id"])?;
    queued_text(target).ok_or("operation_restricted")?;
    Ok(target)
}

fn push(id: usize, data: Value, responses: &Sender<Event>) -> ResultOf<()> {
    emit(
        responses,
        serde_json::from_value(
            json!({"v":VERSION,"op":"service","service":"queueundo","token":0,"id":id,"data":data}),
        )
        .map_err(|_| "snapshot_failed")?,
    )
}

impl Local {
    pub(in super::super) fn expire_queue(
        &mut self,
        id: usize,
        key: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if let Some(held) = self.turn_edits.held.get(key).filter(|h| h.row == id) {
            release(&held.profile, &held.item, now_ms() as u64)?;
            self.turn_edits.held.remove(key);
            push(id, json!({"kind":"expired","handle":key}), responses)?;
        }
        Ok(())
    }

    fn queue_changed(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        session: &str,
        queue: &[Value],
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.turns.owns(session) {
            self.turns.publish_queue(session, id, queue, responses)?;
        } else {
            self.refresh_edit(path, resume, id, responses)?;
        }
        push(id, json!({"kind":"capabilitiesChanged"}), responses)
    }

    pub(in super::super) fn queue_command(
        &mut self,
        path: &Path,
        resume: &Resume,
        command: &CommandLine,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let id = command.id;
        let session = resume.bound(id).ok_or("invalid_session_id")?;
        match &command.request {
            Request::Queue { text, token, now } => {
                if *token == 0 || text.reply_card.is_some() {
                    return Err("operation_restricted");
                }
                let key = handle()?;
                let mut submission = serde_json::to_value(text).map_err(|_| "invalid_request")?;
                // Quick reply is a delivery hint, never part of the persisted prompt.
                let quick = submission
                    .as_object_mut()
                    .ok_or("invalid_request")?
                    .remove("quickReply")
                    .is_some();
                if quick && !*now {
                    return Err("invalid_request");
                }
                let queue = enqueue(path, session, &key, &submission, now_ms() as u64)?;
                emit(
                    responses,
                    Response {
                        v: VERSION,
                        update: Update::Queued {
                            id,
                            token: *token,
                            entry: Some(key.clone()),
                        },
                    },
                )?;
                self.queue_changed(path, resume, id, session, &queue, responses)?;
                if *now
                    && let Err(e) = self.turns.interrupt_for(
                        path,
                        session,
                        id,
                        queue.last().ok_or("invalid_entry")?,
                        Some(0),
                    )
                {
                    turns::steer_reply(id, 0, Err(e), responses)?;
                }
                Ok(())
            }
            Request::Unqueue { entry } => {
                self.queue_service(
                    path,
                    resume,
                    id,
                    session,
                    &json!({"action":"remove","entry":entry}),
                    responses,
                )?;
                emit(
                    responses,
                    Response {
                        v: VERSION,
                        update: Update::Removed {
                            id,
                            entry: entry.clone(),
                        },
                    },
                )
            }
            Request::SendNow { entry } => self
                .queue_service(
                    path,
                    resume,
                    id,
                    session,
                    &json!({"action":"sendNow","entry":entry}),
                    responses,
                )
                .map(|_| ()),
            Request::Resume => self.resume_queued(path, resume, id, None, responses),
            _ => Err("unsupported_op"),
        }
    }

    pub(in super::super) fn start_steer(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: u32,
        data: &Value,
        responses: &Sender<Event>,
    ) -> bool {
        if data["action"] != "steer" && !(data["action"] == "sendFirst" && data["mode"] == "steer")
        {
            return false;
        }
        let result = (|| {
            let session = resume.bound(id).ok_or("invalid_session_id")?;
            let (_, queue) = edits::read_queue(path, session)?;
            let item = immediate(&queue, data)?;
            self.turns
                .interrupt_for(path, session, id, item, Some(token))
        })();
        if let Err(error) = result {
            let _ = turns::steer_reply(id, token, Err(error), responses);
        }
        true
    }

    pub(super) fn queue_service(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        session: &str,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let (agent, previous) = edits::read_queue(path, session)?;
        let mut queue = previous.clone();
        let reply = match data["action"].as_str() {
            Some("capabilities") => {
                fields(data, &[])?;
                let first = queue
                    .iter()
                    .find(|item| queued_text(item).is_some())
                    .map(|item| &item["id"]);
                let active = self
                    .turns
                    .edit_writer(session, id)
                    .is_ok_and(|w| w.controls()["waiting"] != true);
                return Ok(
                    json!({"kind":"capabilities","agentId":agent,"steering":agent=="codex",
                    "heldOutside":false,"canInterruptOrSteer":true,"activeRunning":active,"firstSendableEntry":first}),
                );
            }
            Some("sendNow" | "sendFirst") => {
                let item = immediate(&queue, data)?;
                if data["action"] == "sendFirst" && data["mode"] != "sendNow" {
                    return Err("operation_restricted");
                }
                self.turns.interrupt_for(path, session, id, item, None)?;
                return Ok(json!({"kind":"sentNow","entry":item["id"]}));
            }
            Some("remove") => {
                fields(data, &["entry"])?;
                let target = entry(&data["entry"])?;
                if self.turns.queue_busy(session, target) {
                    return Err("session_busy");
                }
                let position = queue
                    .iter()
                    .position(|v| v["id"] == target && v["approval"] != true)
                    .ok_or("not_found")?;
                let item = queue.remove(position);
                let count = item["content"]
                    .as_array()
                    .ok_or("invalid_entry")?
                    .iter()
                    .filter(|part| part["ref"]["kind"] == "attachment")
                    .count();
                let key = handle()?;
                for old in self
                    .turn_edits
                    .held
                    .values()
                    .filter(|h| h.session == session)
                {
                    release(&old.profile, &old.item, now_ms() as u64)?;
                }
                self.turn_edits.held.retain(|_, h| h.session != session);
                edits::replace_queue(path, session, &previous, &queue)?;
                self.turn_edits.held.insert(
                    key.clone(),
                    Held {
                        row: id,
                        profile: path.to_path_buf(),
                        session: session.into(),
                        item,
                        position,
                        expires: Instant::now() + Duration::from_millis(WINDOW_MS),
                    },
                );
                let sender = self.turns.wake.clone();
                let expiry = Next::QueueExpiry(id, key.clone());
                smol::spawn(async move {
                    smol::Timer::after(Duration::from_millis(WINDOW_MS)).await;
                    let _ = sender.send(expiry).await;
                })
                .detach();
                json!({"kind":"removed","handle":key,"windowMs":WINDOW_MS,"attachmentCount":count})
            }
            Some(action @ ("restore" | "discard")) => {
                fields(data, &["handle"])?;
                let key = if let Some(h) = data.get("handle") {
                    h.as_str()
                        .filter(|s| {
                            s.len() == 48
                                && s.bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        })
                        .ok_or("invalid_request")?
                        .to_owned()
                } else if action == "discard" {
                    let Some((key, _)) = self
                        .turn_edits
                        .held
                        .iter()
                        .find(|(_, v)| v.row == id && v.session == session)
                    else {
                        return Ok(json!({"kind":"discarded","discarded":false}));
                    };
                    key.clone()
                } else {
                    return Err("invalid_request");
                };
                let held = self.turn_edits.held.get(&key);
                if held.is_some_and(|h| h.row != id || h.session != session) {
                    return Err("conflict");
                }
                if action == "discard" {
                    if let Some(held) = held {
                        release(path, &held.item, now_ms() as u64)?;
                    }
                    let discarded = self.turn_edits.held.remove(&key).is_some();
                    return Ok(json!({"kind":"discarded","handle":key,"discarded":discarded}));
                }
                let held = held
                    .filter(|h| h.expires > Instant::now())
                    .ok_or("not_found")?;
                if queue.iter().any(|v| v["id"] == held.item["id"]) {
                    return Err("conflict");
                }
                queue.insert(held.position.min(queue.len()), held.item.clone());
                edits::replace_queue(path, session, &previous, &queue)?;
                self.turn_edits.held.remove(&key);
                json!({"kind":"restored","handle":key,"restored":true})
            }
            _ => return Err("unsupported_op"),
        };
        self.queue_changed(path, resume, id, session, &queue, responses)?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_sendable_is_fenced_and_preserves_provenance() {
        let items = json!([{"id":"a","from":{"id":"remote"},"content":[{"type":"text","text":"remote"}]},
            {"id":"b","content":[{"type":"text","text":"send"}]}]);
        let q = items.as_array().unwrap();
        let mut data = json!({"action":"sendFirst","mode":"steer","expectedEntry":"a"});
        assert_eq!(immediate(q, &data), Err("conflict"));
        data["expectedEntry"] = json!("b");
        assert_eq!(immediate(q, &data), Ok(&q[1]));
    }
}
