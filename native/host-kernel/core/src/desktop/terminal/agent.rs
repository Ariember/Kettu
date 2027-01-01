//! Agent tabs share the visible PTY manager. A handle alone never grants access.
use super::*;

pub fn agent_schema(name: &str) -> Option<Value> {
    let id = json!({"type":"string","minLength":1,"maxLength":128});
    let label = json!({"type":"string","maxLength":40});
    let flag = json!({"type":"boolean"});
    let (fields, required) = match name {
        "terminal_list" => (json!({}), vec![]),
        "terminal_run" => (
            json!({"command":{"type":"string","minLength":1,"maxLength":16384},"terminalId":id,"name":label}),
            vec!["command"],
        ),
        "terminal_input" => (
            json!({"text":{"type":"string","maxLength":16384},"enter":flag,"terminalId":id}),
            vec!["terminalId", "text"],
        ),
        "terminal_read" | "terminal_wait" => (
            json!({"lines":{"type":"integer","minimum":1,"maximum":2000},"terminalId":id}),
            vec!["terminalId"],
        ),
        "terminal_stop" => (json!({"terminalId":id,"close":flag}), vec!["terminalId"]),
        "terminal_rename" => (
            json!({"terminalId":id,"name":label,"userAsked":flag}),
            vec!["terminalId", "name"],
        ),
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false}),
    )
}

fn password_prompt(screen: &TerminalScreen) -> bool {
    let Some(row) = screen.line(screen.base() + screen.cursor().row) else {
        return false;
    };
    let mut text = String::new();
    for cell in &row.cells {
        cell.push_text(&mut text)
    }
    let text = text.trim_end().to_ascii_lowercase();
    text.ends_with([':', '：'])
        && [
            "password",
            "passphrase",
            "pass phrase",
            "passcode",
            "\u{5bc6}\u{7801}",
            "\u{53e3}\u{4ee4}",
        ]
        .iter()
        .any(|p| text.contains(p))
}

impl Tab {
    pub(super) fn password(&self) -> bool {
        self.owner.is_some() && self.exit.is_none() && password_prompt(&self.screen)
    }

    fn agent_info(&self, agent: &str) -> Value {
        let summary = self.summary();
        json!({"id":self.key,"title":summary["title"],"name":self.name,"busy":self.busy,
            "exitCode":self.exit,"password":summary["waitingPassword"],"held":self.held,
            "opener":summary["opener"],"usable":self.owner.as_deref() == Some(agent) && !self.held})
    }

    fn reusable(&self) -> bool {
        !self.busy
            && self.exit.is_none()
            && !self.held
            && !self.password()
            && self.last_output.elapsed() >= Duration::from_millis(600)
    }
}

impl Terminals {
    /// Runs on the MCP connection thread. Never hold a manager or tab lock while waiting.
    pub fn agent(
        manager: &Mutex<Self>,
        settings: &Value,
        scope: &Scope,
        agent: &str,
        name: &str,
        args: &Value,
        cancelled: impl Fn() -> bool,
    ) -> ResultOf<Value> {
        let mut tabs = manager.lock().map_err(|_| "terminal_unavailable")?;
        if cancelled() || scope.session.is_none() || agent.is_empty() {
            return Err("operation_restricted");
        }
        let key = args["terminalId"].as_str();
        let mut found = None;
        let mut list = vec![];
        let mut total = 0;
        let mut count = 0;
        for (index, tab) in tabs.tabs.iter().enumerate() {
            let tab = tab.lock().map_err(|_| "terminal_unavailable")?;
            total += usize::from(tab.owner.is_some());
            if !tab.scope.matches(scope) || tab.detached {
                continue;
            }
            count += usize::from(tab.owner.is_some());
            if name == "terminal_list" {
                list.push(tab.agent_info(agent));
            }
            if tab.owner.as_deref() == Some(agent)
                && (key == Some(&tab.key)
                    || (key.is_none() && name == "terminal_run" && tab.reusable()))
            {
                found = Some(index);
            }
        }
        if name == "terminal_list" {
            return Ok(json!({"terminals":list}));
        }
        let command = if name == "terminal_run" {
            let text = args["command"].as_str().filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 16384 &&
                !s.chars().any(|c| c.is_control() || matches!(c, '\u{ad}'|'\u{61c}'|'\u{180e}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))).ok_or(INVALID)?;
            Some(format!("{text}\r"))
        } else {
            None
        };
        let label = args
            .get("name")
            .map(|name| {
                name.as_str()
                    .filter(|s| s.encode_utf16().count() <= 40 && !s.contains(char::is_control))
                    .ok_or(INVALID)
            })
            .transpose()?;
        let created = found.is_none() && command.is_some() && key.is_none();
        let tab = if created {
            if tabs.tabs.len() >= 64 || count >= 6 || total >= 16 {
                return Err("terminal_limit");
            }
            Tab::spawn(
                scope.clone(),
                settings,
                None,
                PtySize {
                    cols: 100,
                    rows: 30,
                },
                tabs.emit.clone(),
            )?
        } else {
            tabs.tabs[found.ok_or("not_found")?].clone()
        };
        let mut state = tab.lock().map_err(|_| "session_closed")?;
        if cancelled() {
            return Err("session_closed");
        }
        if created {
            state.owner = Some(agent.to_owned())
        }
        if state.held {
            return Ok(json!({"held":true}));
        }
        if matches!(name, "terminal_read" | "terminal_wait") {
            let lines = args["lines"].as_u64().unwrap_or(200);
            if !(1..=2000).contains(&lines) {
                return Err(INVALID);
            }
            drop(tabs);
            let start = Instant::now();
            let was_busy = state.busy;
            let reason = loop {
                if cancelled() || state.detached || !state.scope.matches(scope) || state.held {
                    return Err("operation_restricted");
                }
                if name == "terminal_read" {
                    break None;
                }
                if state.exit.is_some() {
                    break Some("exited");
                }
                if state.password() {
                    break Some("password");
                }
                if !state.busy && state.last_output.elapsed() >= Duration::from_millis(600) {
                    break Some(if was_busy { "ended" } else { "idle" });
                }
                if state.last_output.elapsed() >= Duration::from_secs(3) {
                    break Some("quiet");
                }
                if start.elapsed() >= Duration::from_secs(20) {
                    break Some("timeout");
                }
                drop(state);
                thread::sleep(Duration::from_millis(70));
                state = tab.lock().map_err(|_| "session_closed")?;
            };
            let mut response = json!({"terminal":state.agent_info(agent),"output":View::agent_output(&state.screen, lines as usize)});
            if let Some(reason) = reason {
                response["reason"] = json!(reason)
            }
            return Ok(response);
        }
        if state.password() && name != "terminal_rename" {
            return Ok(json!({"held":true,"password":true}));
        }
        let mut answer = json!({});
        let input = match name {
            "terminal_run" => {
                if !created && !state.reusable() {
                    return Err("terminal_busy");
                }
                answer["reused"] = json!(!created);
                command
            }
            "terminal_stop" if args["close"] == true => {
                state.detached = true;
                state.pty.terminate();
                tabs.tabs.remove(found.ok_or("not_found")?);
                let emit = tabs.emit.clone();
                let mut event = scope.header("removed");
                event["terminal"] = json!(state.key);
                drop(state);
                drop(tabs);
                emit(scope.id, event);
                return Ok(json!({"closed":true}));
            }
            "terminal_stop" => Some("\u{3}".to_owned()),
            "terminal_input" => {
                let mut text = args["text"]
                    .as_str()
                    .filter(|t| t.len() <= 65535 && !t.contains('\0'))
                    .ok_or(INVALID)?
                    .to_string();
                if args["enter"] != false {
                    text.push('\r')
                }
                Some(text)
            }
            "terminal_rename" if label.is_some() => None,
            _ => return Err(INVALID),
        };
        if let Some(text) = input {
            state.apply("input", &json!({"text":text}), &mut answer)?;
            state.last_output = Instant::now();
        }
        if let Some(label) = label {
            state.apply("rename", &json!({"name":label}), &mut answer)?;
        }
        answer["terminal"] = state.agent_info(agent);
        if created {
            let mut event = scope.header("opened");
            event["tab"] = state.summary();
            let emit = tabs.emit.clone();
            tabs.tabs.push(tab.clone());
            drop(state);
            drop(tabs);
            emit(scope.id, event);
            if let Ok(state) = tab.lock() {
                state.schedule()
            }
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_output_preserves_viewport_and_masks_wrapped_credentials() {
        let mut s = TerminalScreen::new(TerminalSize::new(20, 4), 1000);
        s.process_bytes(b"previous\r\nAuthorization: Bearer abcdefghijklmnop\r\nPassword: ");
        let text = View::agent_output(&s, 200);
        assert!(text.contains("previous"));
        assert!(!text.contains("abcdefghij"));
        assert!(password_prompt(&s));
        assert_eq!(View::agent_output(&s, 1), "Password:");
    }

    #[test]
    #[cfg(unix)]
    fn quiet_foreground_job_blocks_reuse_and_reports_busy_to_the_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, events) = mpsc::channel();
        let manager = Mutex::new(Terminals::new(move |_, event| {
            let _ = tx.send(event);
        }));
        let scope = Scope {
            id: 1,
            project: dir.path().to_string_lossy().to_string(),
            base: dir.path().to_string_lossy().to_string(),
            session: Some("quiet".into()),
        };
        let run = |name, args| {
            Terminals::agent(
                &manager,
                &json!({"terminal":{"shellPath":"/bin/bash"}}),
                &scope,
                "codex",
                name,
                &args,
                || false,
            )
        };
        let first = run("terminal_run", json!({"command":"sleep 30"})).unwrap();
        let id = &first["terminal"]["id"];
        let await_busy = |busy| {
            let until = Instant::now() + Duration::from_secs(6);
            loop {
                let event = events
                    .recv_timeout(until.saturating_duration_since(Instant::now()))
                    .unwrap();
                if event["terminal"] == *id && event["action"] == "screen" && event["busy"] == busy
                {
                    assert!(event["exitCode"].is_null());
                    break;
                }
            }
        };
        await_busy(true);
        let wait = run("terminal_wait", json!({"terminalId":id})).unwrap();
        assert_eq!(wait["reason"], "quiet");
        assert_eq!(wait["terminal"]["busy"], true);
        assert_eq!(
            run(
                "terminal_run",
                json!({"command":"echo test","terminalId":id})
            ),
            Err("terminal_busy")
        );
        let second = run("terminal_run", json!({"command":"echo test"})).unwrap();
        assert_eq!(second["reused"], false);
        run("terminal_stop", json!({"terminalId":id})).unwrap();
        await_busy(false);
    }

    #[test]
    fn agent_pty_roundtrip_enforces_owner_scope_and_user_control() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, events) = mpsc::channel();
        let manager = Mutex::new(Terminals::new(move |id, event| {
            let _ = tx.send((id, event));
        }));
        let scope = Scope {
            id: 1,
            project: dir.path().to_string_lossy().to_string(),
            base: dir.path().to_string_lossy().to_string(),
            session: Some("a".into()),
        };
        let run = |scope: &Scope, agent: &str, name: &str, args: Value| {
            Terminals::agent(&manager, &json!({}), scope, agent, name, &args, || false)
        };
        assert_eq!(
            run(
                &scope,
                "codex",
                "terminal_run",
                json!({"command":"echo a\recho b"})
            ),
            Err(INVALID)
        );
        let res = run(
            &scope,
            "codex",
            "terminal_run",
            json!({"command":"echo native-pty-check","name":"check"}),
        )
        .unwrap();
        let id = &res["terminal"]["id"];
        assert!(id.as_str().unwrap().starts_with("native-"));
        assert!(
            events.try_iter().any(|(row, v)| row == 1
                && v["action"] == "opened"
                && v["tab"]["opener"] == "agent")
        );
        let req = json!({"terminalId":id});
        assert_eq!(
            run(&scope, "pi", "terminal_read", req.clone()),
            Err("not_found")
        );
        assert_eq!(
            run(
                &Scope {
                    session: Some("b".into()),
                    ..scope.clone()
                },
                "codex",
                "terminal_read",
                req.clone()
            ),
            Err("not_found")
        );
        let mut request = json!({"action":"takeOver","terminal":id,"project":scope.project});
        manager
            .lock()
            .unwrap()
            .handle(dir.path(), &Value::Null, &scope, &request)
            .unwrap();
        assert_eq!(
            run(
                &scope,
                "codex",
                "terminal_input",
                json!({"terminalId":id,"text":"echo blocked"})
            )
            .unwrap()["held"],
            true
        );
        request["action"] = json!("handBack");
        manager
            .lock()
            .unwrap()
            .handle(dir.path(), &Value::Null, &scope, &request)
            .unwrap();
        let start = Instant::now();
        loop {
            let got = run(&scope, "codex", "terminal_wait", req.clone()).unwrap();
            if got["output"].as_str().unwrap().contains("native-pty-check") {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(15));
        }
        assert_eq!(
            run(
                &scope,
                "codex",
                "terminal_stop",
                json!({"terminalId":id,"close":true})
            )
            .unwrap()["closed"],
            true
        );
        assert_eq!(
            run(&scope, "codex", "terminal_list", json!({})).unwrap()["terminals"],
            json!([])
        );
    }
}
