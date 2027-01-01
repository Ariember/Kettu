use super::*;
use std::sync::Mutex;
use tokio::sync::{Notify, oneshot};

const ANSWER_TIMEOUT_MS: u64 = 120_000;

struct Prompt {
    id: String,
    ask: Value,
    claimed: bool,
    reply: oneshot::Sender<Option<Vec<String>>>,
}

/// Single-use channels. No sign-in answer enters a persisted or replayable request.
pub struct Dialogue {
    draft: Option<String>,
    cancelled: AtomicBool,
    cancel_notify: Notify,
    prompt: Mutex<Option<Prompt>>,
    notify: Box<dyn Fn(Value) + Send + Sync>,
}

impl Dialogue {
    pub fn new(data: &Value, notify: impl Fn(Value) + Send + Sync + 'static) -> Self {
        Self {
            draft: data["requestId"].as_str().map(|s| s.trim().to_owned()),
            cancelled: AtomicBool::new(false),
            cancel_notify: Notify::new(),
            prompt: Mutex::new(None),
            notify: Box::new(notify),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancel_notify.notify_waiters();
        if let Some(p) = self.prompt.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.ended(&p.id, "closed");
        }
    }

    pub fn control(&self, data: &Value) -> Result<Value, &'static str> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        guard(action, data.as_object().ok_or(INVALID)?)?;
        if action == "cancelDraftProbe" {
            let matches = self.draft.as_deref() == data["requestId"].as_str().map(str::trim);
            if matches {
                self.cancel();
            }
            return Ok(json!({"cancelled":matches}));
        }
        let id = data["askId"].as_str().ok_or(INVALID)?;
        let mut pending = self.prompt.lock().map_err(|_| FAILED)?;
        let current = pending.as_mut().filter(|p| p.id == id).ok_or(CONFLICT)?;
        match action {
            "claimSignIn" => {
                if current.claimed {
                    return Err(CONFLICT);
                }
                current.claimed = true;
                let event = json!({"event":"signInAsk","ask":current.ask});
                drop(pending);
                (self.notify)(event);
                Ok(json!({"taken":true}))
            }
            "answerSignIn" => {
                if !current.claimed || current.ask["round"] != data["round"] {
                    return Err(CONFLICT);
                }
                let answers: Option<Vec<String>> =
                    serde_json::from_value(data["answers"].clone()).map_err(|_| INVALID)?;
                if answers.as_ref().is_some_and(|a| {
                    a.len() != current.ask["prompts"].as_array().map_or(0, Vec::len)
                }) {
                    return Err(INVALID);
                }
                pending
                    .take()
                    .ok_or(CONFLICT)?
                    .reply
                    .send(answers)
                    .map_err(|_| CONFLICT)?;
                Ok(json!({"accepted":true}))
            }
            _ => Err(INVALID),
        }
    }

    fn ended(&self, id: &str, reason: &str) {
        (self.notify)(json!({"event":"signInEnded","askId":id,"reason":reason}));
    }

    pub(super) async fn ask(&self, mut ask: Value) -> Result<Vec<String>, &'static str> {
        let id = vault::generate_uuid_v4()?;
        let (reply, rx) = oneshot::channel();
        ask["askId"] = json!(&id);
        ask["waitMs"] = json!(ANSWER_TIMEOUT_MS);
        {
            let mut pending = self.prompt.lock().map_err(|_| FAILED)?;
            if self.stopped() || pending.is_some() {
                return Err(CANCELLED);
            }
            *pending = Some(Prompt {
                id: id.clone(),
                ask,
                claimed: false,
                reply,
            });
        }
        (self.notify)(json!({"event":"signInOffer","askId":id}));
        match tokio::time::timeout(Duration::from_millis(ANSWER_TIMEOUT_MS), rx).await {
            Ok(Ok(Some(answers))) => {
                self.ended(&id, "done");
                Ok(answers)
            }
            Ok(Ok(None)) => {
                self.ended(&id, "cancelled");
                Err(CANCELLED)
            }
            Ok(Err(_)) => Err(CANCELLED),
            Err(_) => {
                self.prompt.lock().map_err(|_| FAILED)?.take();
                self.ended(&id, "timeout");
                Err("timeout")
            }
        }
    }

    pub(super) fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) async fn cancelled(&self) {
        loop {
            let notified = self.cancel_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.stopped() {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn claims_and_answers_are_scoped_to_the_current_round_and_single_use() {
        let (tx, rx) = std::sync::mpsc::channel();
        let dialog = Dialogue::new(&json!({"requestId":"test"}), move |v| tx.send(v).unwrap());
        std::thread::scope(|s| {
            let task = s.spawn(|| {
                runtime().unwrap().block_on(
                    dialog.ask(json!({"round":2,"prompts":[{"text":"Code","echo":false}]})),
                )
            });
            let offer = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(offer["event"], "signInOffer");
            let mut answer = json!({"action":"answerSignIn","askId":offer["askId"],"round":2,"answers":["test-answer"]});
            assert_eq!(dialog.control(&answer), Err(CONFLICT));
            assert!(
                dialog
                    .control(&json!({"action":"claimSignIn","askId":offer["askId"]}))
                    .is_ok()
            );
            assert_eq!(rx.recv().unwrap()["event"], "signInAsk");
            answer["round"] = json!(1);
            assert_eq!(dialog.control(&answer), Err(CONFLICT));
            answer["round"] = json!(2);
            assert_eq!(dialog.control(&answer).unwrap(), json!({"accepted":true}));
            assert_eq!(dialog.control(&answer), Err(CONFLICT));
            assert_eq!(task.join().unwrap().unwrap(), vec!["test-answer"]);
            let end = rx.recv().unwrap();
            assert_eq!(end["event"], "signInEnded");
            assert!(!end.to_string().contains("test-answer"));
        });
    }

    #[test]
    fn cancel_draft_probe_wakes_cancelled_waiter_promptly() {
        let dialog = Dialogue::new(&json!({"requestId":"draft-cancel"}), |_| {});
        std::thread::scope(|s| {
            let waiter = s.spawn(|| {
                runtime().unwrap().block_on(async {
                    tokio::time::timeout(Duration::from_secs(2), dialog.cancelled())
                        .await
                        .expect("cancel must wake promptly");
                });
            });
            assert_eq!(
                dialog.control(&json!({"action":"cancelDraftProbe","requestId":"other"})),
                Ok(json!({"cancelled":false}))
            );
            assert!(!dialog.stopped());
            assert_eq!(
                dialog.control(&json!({"action":"cancelDraftProbe","requestId":"draft-cancel"})),
                Ok(json!({"cancelled":true}))
            );
            assert!(dialog.stopped());
            waiter.join().unwrap();
        });
    }
}
