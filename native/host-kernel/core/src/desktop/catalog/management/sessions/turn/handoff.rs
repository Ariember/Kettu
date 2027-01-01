//! Load only catalog-authorized user sessions. A switch becomes durable together
//! with the new user prompt, never during inspection or launch preflight.
use super::*;
use std::collections::VecDeque;

impl Writer {
    pub fn preflight_pi_branch(&self) -> ResultOf<()> {
        let connection = db::open_threads_read(&self.profile)?.ok_or("conflict")?;
        self.checked_pi_head(&connection).map(|_| ())
    }

    fn checked_pi_head(&self, tx: &Connection) -> ResultOf<db::StoredThreadData> {
        let session = &self.session_id;
        db::check_thread_row_idle(tx, session)?;
        // Preserve rich Kettu-only history if Pi cannot represent it losslessly.
        let head = db::visit_thread(tx, session, |entry, _| {
            let v = entry.value;
            match entry.kind.as_str() {
                "user"
                    if v["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().all(|p| p["type"] == "text"))
                        && v["from"].is_null()
                        && v["approval"].is_null()
                        && v["kettu"].is_null() =>
                {
                    Ok(())
                }
                "agent" if v["attachments"].as_array().is_none_or(|a| a.is_empty()) => Ok(()),
                "turn_end" => Ok(()),
                _ => Err(RESTRICTED),
            }
        })?
        .ok_or("conflict")?;
        if head.updated_at != self.thread_updated_at
            || head.agent_id != "pi"
            || head.acp_session_id != self.acp_session_id
        {
            return Err("conflict");
        }
        Ok(head)
    }

    pub fn replace_pi_branch(
        &self,
        leaf: &str,
        transcript: &[(String, String)],
        now: u64,
    ) -> ResultOf<()> {
        if self.agent != "pi"
            || self.resume.is_none()
            || transcript.is_empty()
            || self.phase != TurnPhase::Ready
            || sanitize_id(leaf).is_none()
            || now > MAX_SAFE_INT
        {
            return Err(RESTRICTED);
        }
        let session = &self.session_id;
        let mut index = Index::sessions(&self.profile)?;
        let row = index.value["sessions"]
            .as_array_mut()
            .ok_or(FAILED)?
            .iter_mut()
            .find(|r| {
                r["id"] == *session
                    && r["agentId"] == "pi"
                    && r["acpSessionId"] == self.acp_session_id
            })
            .ok_or("conflict")?;
        let mut conn = db::open_threads_write(&self.profile)?.ok_or(FAILED)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let head = self.checked_pi_head(&tx)?;
        tx.execute("DELETE FROM entries WHERE session_id=?1", [session])
            .map_err(|_| FAILED)?;
        if db::table_exists(&tx, "outline_titles")? {
            tx.execute("DELETE FROM outline_titles WHERE session_id=?1", [session])
                .map_err(|_| FAILED)?;
        }
        let mut turn = 0;
        for (pos, (role, text)) in transcript.iter().enumerate() {
            if text.len() > MAX_ENTRY_TEXT_BYTES || text.contains('\0') {
                return Err(RESTRICTED);
            }
            let id = format!("pi-{}", pos + 1);
            let entry = match role.as_str() {
                "user" => {
                    turn = pos;
                    json!({"id":id,"kind":"user","content":[{"type":"text","text":text}]})
                }
                "assistant" | "summary" => {
                    json!({"id":id,"kind":"agent","markdown":text,"attachments":[],"streaming":false})
                }
                _ => return Err(RESTRICTED),
            };
            tx.execute("INSERT INTO entries(session_id,pos,turn,entry_id,kind,json) VALUES (?1,?2,?3,?4,?5,?6)",
                params![session,pos as i64,turn as i64,id,entry["kind"].as_str().ok_or(FAILED)?,entry.to_string()]).map_err(|_|FAILED)?;
        }
        let mut state = head.session_json;
        for k in ["context", "lastRequest", "turnCache", "usage"] {
            state[k] = Value::Null;
        }
        tx.execute(
            "UPDATE threads SET next_pos=?1, updated_at=?2, session_json=?3 WHERE session_id=?4",
            params![
                transcript.len() as i64,
                (now as i64).max(head.updated_at.saturating_add(1)),
                state.to_string(),
                session
            ],
        )
        .map_err(|_| FAILED)?;
        row["branchLeafId"] = json!(leaf);
        row["updatedAt"] = json!(now);
        for key in ["lastTurn", "memorySentTo", "memorySentAt"] {
            forget(row, key);
        }
        parse_sessions_file(&index.value)?;
        index.save()?;
        if tx.commit().is_err() {
            let mut rollback = Index::sessions(&self.profile)?;
            if rollback.value == index.value {
                rollback.value = serde_json::from_slice(index.original.as_deref().ok_or(FAILED)?)
                    .map_err(|_| FAILED)?;
                rollback.save()?;
            }
            return Err(FAILED);
        }
        Ok(())
    }

    pub fn handoff_info(profile: &Path, session: &str) -> ResultOf<Value> {
        let index = Index::sessions(profile)?;
        let records = parse_sessions_file(&index.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        let record = directory.records.get(session).ok_or("not_found")?;
        if record.origin != SessionOrigin::User || record.has_side {
            return Err(RESTRICTED);
        }
        if is_archived_session(record, &directory.records) {
            return Err("session_closed");
        }
        if !directory.listed(record) {
            return Err(RESTRICTED);
        }
        let row = index.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .find(|r| r["id"] == session)
            .ok_or("not_found")?;
        let queued = ["queue", "pendingInterSession", "waitingDecisions"]
            .iter()
            .any(|k| row[*k].as_array().is_some_and(|items| !items.is_empty()));
        Ok(json!({
            "id": session, "title": record.custom_title.as_ref().or(record.title.as_ref()),
            "agentId":record.agent_id, "child":record.parent_id.is_some(),
            "updatedAt":row["updatedAt"], "queued":queued, "rewound":!row["rewound"].is_null(),
            "worktree":record.worktree.is_some(), "project":record.project_path,
            "mode":row["config"]["mode"], "stillRunning":!row["stillRunning"].is_null(),
            "branchLeafId":row["branchLeafId"]
        }))
    }

    pub fn handoff_context(profile: &Path, session: &str, preview: bool) -> ResultOf<String> {
        Self::handoff_info(profile, session)?;
        let Some(conn) = db::open_threads_read(profile)? else {
            return Ok(String::new());
        };
        let mut messages = VecDeque::new();
        let mut total = 0;
        let limit = if preview { 3_000 } else { 96_000 };
        db::visit_thread(&conn, session, |item, _| {
            let v = item.value;
            let (label, text) = match item.kind.as_str() {
                "user"
                    if v["approval"].is_null() && v["from"].is_null() && v["event"].is_null() =>
                {
                    let parts = v["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|p| p["type"] == "text")
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>();
                    ("User", parts.join("\n"))
                }
                "agent" => ("Assistant", v["markdown"].as_str().unwrap_or("").to_owned()),
                _ => return Ok(()),
            };
            if text.trim().is_empty() {
                return Ok(());
            }
            let line = format!(
                "{label}: {}",
                text.trim()
                    .chars()
                    .take(if preview { 600 } else { 16_000 })
                    .collect::<String>()
            );
            total += line.len();
            messages.push_back(line);
            while total > limit || (preview && messages.len() > 8) {
                if let Some(old) = messages.pop_front() {
                    total -= old.len();
                } else {
                    break;
                }
            }
            Ok(())
        })?;
        Ok(messages.into_iter().collect::<Vec<_>>().join("\n"))
    }

    pub fn prepare_handoff(
        &mut self,
        agent: &str,
        mode: &str,
        context: &str,
        summarize: bool,
    ) -> ResultOf<()> {
        if self.phase != TurnPhase::Ready
            || self.handoff_from.is_some()
            || self.agent == agent
            || !valid_live_agent_id(agent)
        {
            return Err("conflict");
        }
        let settings = read_safe_json(&self.profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)?;
        validate_settings_agent_enabled(settings.as_ref(), agent)?;
        self.handoff_from = Some(std::mem::replace(&mut self.agent, agent.to_owned()));
        self.resume = None;
        self.previous_turn = None;
        let id = self.alloc_entry_id();
        self.takeover = Some(json!({"kind":"takeover","id":id,"agentId":agent,
            "turns":context.lines().filter(|s|s.starts_with("User: ")).count(),
            "omitted":0,"carried":context,"summarize":summarize,"after":self.last_agent_entry_id}));
        self.acp_session_id.clear();
        self.mode = Some(mode.to_owned());
        self.model = None;
        self.effort = None;
        let title = self.stored_session["title"].take();
        self.stored_session =
            serde_json::from_str(db::EMPTY_STORED_SESSION_JSON).map_err(|_| FAILED)?;
        self.stored_session["title"] = title;
        self.session_usage = None;
        Ok(())
    }
}
