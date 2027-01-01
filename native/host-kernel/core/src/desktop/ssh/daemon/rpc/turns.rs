use super::*;
use crate::desktop::{
    entries::read_column,
    management::turn::Writer,
    read_database,
    runtime::{
        Event, Input, Turn,
        mcp::{self, router::Pool},
    },
};

struct Live {
    writer: Writer,
    control: mpsc::Sender<Input>,
    pending: Vec<Value>,
}

#[derive(Default)]
pub(super) struct Active {
    by_id: Mutex<HashMap<String, Live>>,
    seq: Mutex<HashMap<String, u64>>,
    pool: Pool,
}

impl Active {
    fn sequence(&self, id: &str, advance: bool) -> ResultOf<u64> {
        let mut seq = self.seq.lock().map_err(|_| FAILED)?;
        let n = seq.entry(id.to_owned()).or_insert(1);
        if advance {
            *n = n.checked_add(1).ok_or(FAILED)?;
        }
        Ok(*n)
    }

    pub(super) fn running(&self, id: &str) -> ResultOf<bool> {
        Ok(self.by_id.lock().map_err(|_| FAILED)?.contains_key(id))
    }

    pub(super) fn status(&self, row: &mut Value) -> ResultOf<()> {
        let running = self.running(text(row, "id")?)?;
        row["status"] = json!(if running { "running" } else { "ready" });
        Ok(())
    }

    pub(super) fn cancel(&self, id: &str) -> ResultOf<Value> {
        let active = self.by_id.lock().map_err(|_| FAILED)?;
        active
            .get(id)
            .ok_or("not_found")?
            .control
            .send(Input::Cancel)
            .map_err(|_| "session_closed")?;
        Ok(Value::Null)
    }
}

impl Daemon {
    fn patches(&self, id: &str, changed: Vec<Value>, status: &str) -> ResultOf<()> {
        let mut patches: Vec<_> = changed
            .into_iter()
            .map(|entry| json!({"op":"entry.add","entry":entry}))
            .collect();
        patches.push(json!({"op":"session.update","changes":{"status":status}}));
        self.publish(id, patches)
    }

    fn publish(&self, id: &str, patches: Vec<Value>) -> ResultOf<()> {
        let seq = self.turns.sequence(id, true)?;
        self.broadcast(
            json!({"type":"session.patches","batch":{"sessionId":id,"seq":seq,"patches":patches}}),
        )
    }

    pub(super) fn choose(&self, id: &str, request: &str, option: &str) -> ResultOf<Value> {
        let mut active = self.turns.by_id.lock().map_err(|_| FAILED)?;
        let turn = active.get_mut(id).ok_or("not_found")?;
        let entries = turn.writer.choose(request, option, now())?;
        turn.control
            .send(Input::Choice {
                request: request.to_owned(),
                option: option.to_owned(),
            })
            .map_err(|_| "session_closed")?;
        self.patches(id, entries, "running")?;
        Ok(Value::Null)
    }

    pub(super) fn launch(self: &Arc<Self>, id: &str, message: String) -> ResultOf<()> {
        if self.turns.running(id)? {
            return Err("session_busy");
        }
        if message.contains('\0')
            || message.trim().is_empty()
            || message.encode_utf16().count() > 256 * 1024
        {
            return Err(INVALID);
        }
        let mut writer = Writer::open_prompt(&self.profile, id)?;
        let config = registered(&self.profile)?;
        let agent = &writer.agent;
        let launch = agents::launch_turn(
            &self.profile,
            &config,
            agent,
            writer.model.as_deref(),
            writer.mode.as_deref(),
            writer.resume.as_deref(),
            true,
        )?;
        let raw = settings::load_settings(&self.profile, false, None)?.0;
        let mut servers = mcp::servers(&self.profile, &raw, agent, &writer.cwd)?;
        let routes = self
            .turns
            .pool
            .bind(&self.profile, agent, &writer.cwd, &mut servers)?;
        routes.activate(id, &writer.cwd)?;
        let turn = Turn {
            environment: launch.environment,
            provider: launch.provider,
            agent: agent.clone(),
            program: launch.program,
            args: launch.args,
            cwd: writer.cwd.clone(),
            resume: writer.resume.clone(),
            model: launch.model,
            mode: writer.mode.clone(),
            effort: writer.effort.clone(),
            text: message,
            images: vec![],
            files: vec![],
            mcp_servers: servers,
        };
        turn.validate()?;
        let (control, rx) = mpsc::channel();
        let (start, ready) = mpsc::channel::<Option<String>>();
        let owner = self.clone();
        let key = id.to_owned();
        let text = turn.text.clone();
        thread::Builder::new()
            .name("remote-agent".into())
            .spawn(move || {
                let Ok(previous) = ready.recv() else {
                    return;
                };
                let outcome = turn.drive_after(previous.as_deref(), rx, |event| {
                    let mut active = owner.turns.by_id.lock().map_err(|_| FAILED)?;
                    let live = active.get_mut(&key).ok_or("session_closed")?;
                    let mut changed = live.writer.apply(&event, now())?;
                    if !changed.is_empty() {
                        // Only streaming text can be ahead of SQLite's batched writes.
                        // Keep one snapshot for a peer opening midway through a turn.
                        let previous = std::mem::take(&mut live.pending);
                        live.pending = changed
                            .iter()
                            .filter(|e| e["streaming"] == true)
                            .cloned()
                            .collect();
                        let mut delta = None;
                        if let [next] = changed.as_slice()
                            && let [prior] = previous.as_slice()
                            && next["id"] == prior["id"]
                            && let (Some(s), Some(prefix)) =
                                (next["markdown"].as_str(), prior["markdown"].as_str())
                            && let Some(chunk) = s.strip_prefix(prefix)
                            && next["streaming"] == true
                        {
                            delta =
                                Some(json!({"op":"entry.appendText","id":next["id"],"text":chunk}));
                        }
                        if let Some(patch) = delta {
                            owner.publish(&key, vec![patch])?;
                        } else {
                            let status = if matches!(event, Event::Permission { .. }) {
                                "awaiting_permission"
                            } else {
                                "running"
                            };
                            owner.patches(&key, std::mem::take(&mut changed), status)?;
                        }
                    }
                    Ok(())
                });
                routes.cancel();
                if let Err(error) = owner.finish(&key, outcome) {
                    eprintln!("Remote turn persistence failed ({error})");
                }
            })
            .map_err(|_| FAILED)?;
        let initial = writer.start(&text, now())?;
        let previous = writer.previous_turn.clone();
        self.turns.by_id.lock().map_err(|_| FAILED)?.insert(
            id.to_owned(),
            Live {
                writer,
                control,
                pending: Vec::new(),
            },
        );
        self.patches(id, initial, "running")?;
        start.send(previous).map_err(|_| FAILED)
    }

    fn finish(
        &self,
        id: &str,
        outcome: ResultOf<crate::desktop::runtime::Outcome>,
    ) -> ResultOf<()> {
        let _write = self.writes.lock().map_err(|_| FAILED)?;
        let mut active = self.turns.by_id.lock().map_err(|_| FAILED)?;
        let mut live = active.remove(id).ok_or("session_closed")?;
        let changed = live.writer.finish(outcome, now())?;
        self.patches(id, changed, "ready")?;
        drop(active);
        self.broadcast(json!({"type":"session.summary","summary":self.summary(id)?}))
    }

    pub(super) fn snapshot(&self, id: &str, before: Option<u64>) -> ResultOf<Value> {
        let _write = self.writes.lock().map_err(|_| FAILED)?;
        let session = self.summary(id)?;
        let active = self.turns.by_id.lock().map_err(|_| FAILED)?;
        let mut entries = Vec::<Value>::new();
        let mut older = None;
        let db = self.profile.join("state/threads.db");
        if db.try_exists().map_err(|_| FAILED)? {
            let conn = read_database(&db)?;
            let zstd:bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries') WHERE name='json_zstd')",[],|row|row.get(0)).map_err(|_|FAILED)?;
            let sql = if zstd {
                "SELECT pos,json,json_zstd FROM entries WHERE session_id=?1 AND pos<?2 ORDER BY pos DESC LIMIT 101"
            } else {
                "SELECT pos,json FROM entries WHERE session_id=?1 AND pos<?2 ORDER BY pos DESC LIMIT 101"
            };
            let mut statement = conn.prepare(sql).map_err(|_| FAILED)?;
            let bound = before
                .map(i64::try_from)
                .transpose()
                .map_err(|_| INVALID)?
                .unwrap_or(i64::MAX);
            let mut cursor = statement
                .query(rusqlite::params![id, bound])
                .map_err(|_| FAILED)?;
            let mut size = 0;
            let mut last = None;
            while let Some(row) = cursor.next().map_err(|_| FAILED)? {
                let decoded = read_column(row, 1, zstd)?;
                size += decoded.len();
                if entries.len() == 100 || (!entries.is_empty() && size > 8 * 1024 * 1024) {
                    older = last;
                    break;
                }
                last = Some(
                    u64::try_from(row.get::<_, i64>(0).map_err(|_| FAILED)?).map_err(|_| FAILED)?,
                );
                entries.push(serde_json::from_str(&decoded).map_err(|_| FAILED)?);
            }
            entries.reverse();
        }
        if before.is_none()
            && let Some(live) = active.get(id)
        {
            for pending in &live.pending {
                if let Some(entry) = entries.iter_mut().find(|e| e["id"] == pending["id"]) {
                    *entry = pending.clone();
                } else {
                    entries.push(pending.clone());
                }
            }
        }
        let seq = self.turns.sequence(id, false)?;
        Ok(json!({"session":session,"entries":entries,"older":older,"seq":seq}))
    }

    pub(super) fn history(&self, id: &str, inspect: bool) -> ResultOf<Value> {
        let summary = self.summary(id)?;
        let agent = text(&summary, "agentId")?;
        let name = agents::catalog::find_harness(agents::catalog::harness_of(agent))
            .map_or(agent, |spec| spec.name);
        let mut turns = Vec::new();
        let mut last_reply = String::new();
        let mut user = None;
        let mut bytes = 0usize;
        let mut finish = |user: String, reply: &str| -> ResultOf<()> {
            if inspect {
                return Ok(());
            }
            let message = format!(
                "The user:\n{user}\n\n{name}:\n{}",
                if reply.is_empty() {
                    "(no reply)"
                } else {
                    reply
                }
            );
            let message = bounded_text(&message, 24 * 1024);
            bytes += message.len();
            if bytes > 8 * 1024 * 1024 || turns.len() >= 8192 {
                return Err("too_large");
            }
            turns.push(
                json!({"number":turns.len()+1,"agentId":agent,"agentName":name,"text":message}),
            );
            Ok(())
        };
        let db = self.profile.join("state/threads.db");
        if db.try_exists().map_err(|_| FAILED)? {
            let conn = read_database(&db)?;
            let zstd:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries') WHERE name='json_zstd')",[],|row|row.get(0)).map_err(|_|FAILED)?;
            let mut stmt = conn
                .prepare(if zstd {
                    "SELECT json,json_zstd FROM entries WHERE session_id=?1 ORDER BY pos"
                } else {
                    "SELECT json FROM entries WHERE session_id=?1 ORDER BY pos"
                })
                .map_err(|_| FAILED)?;
            let mut cursor = stmt.query([id]).map_err(|_| FAILED)?;
            while let Some(row) = cursor.next().map_err(|_| FAILED)? {
                let entry: Value =
                    serde_json::from_str(&read_column(row, 0, zstd)?).map_err(|_| FAILED)?;
                match entry["kind"].as_str() {
                    Some("user") => {
                        if let Some(prior) = user.take() {
                            finish(prior, &last_reply)?;
                        }
                        let message = rows(&entry, "content")?
                            .iter()
                            .filter(|part| part["type"] == "text")
                            .filter_map(|part| part["text"].as_str())
                            .collect::<String>();
                        user = Some(bounded_text(&message, 8 * 1024));
                        last_reply.clear();
                    }
                    Some("agent") if entry["streaming"] != true => {
                        if let Some(markdown) = entry["markdown"].as_str() {
                            last_reply = bounded_text(markdown, 24 * 1024);
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(user) = user {
            finish(user, &last_reply)?;
        }
        if inspect {
            return Ok(json!({"summary":summary,"held":false,"lastReply":last_reply}));
        }
        Ok(json!({"turns":turns}))
    }
}

fn bounded_text(raw: &str, limit: usize) -> String {
    let text = crate::desktop::search::redact_tool_text(raw);
    text[..text.floor_char_boundary(limit.min(text.len()))].to_owned()
}
