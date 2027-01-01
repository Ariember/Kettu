//! Session browser state, focus tracking, and local DevToolsActivePort discovery.
//! Built-in WebView2 tabs are handled by `tools::browser::State`; external extension
//! and direct CDP tab actions fail closed with domain errors when no external browser
//! host is connected.
use super::*;
use std::io::Read;

const MAX_TARGET_ID_LEN: usize = 256;

const EXTENSION_UNAVAILABLE: &str = concat!(
    "Kettu browser extension is not connected. Install Kettu Browser Connector in Chrome or Edge ",
    "(or open your browser profile), or switch this session to Chrome direct / Oinas built-in browser."
);

const EXTERNAL_UNAVAILABLE: &str = concat!(
    "External Chrome is not connected. Open Chrome 144+, enable remote debugging at ",
    "chrome://inspect/#remote-debugging, or switch this session back to Oinas built-in browser."
);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Focus {
    row_id: usize,
    session: String,
    title: Option<String>,
    agent_name: Option<String>,
    read_only: bool,
}

fn label(value: &Value, limit: usize) -> Option<String> {
    let text: String = value
        .as_str()?
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .take(limit)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn active_port(raw: &str) -> Option<u16> {
    let mut lines = raw.lines().map(str::trim).filter(|s| !s.is_empty());
    let port = lines.next()?;
    if port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let key = lines.next()?.strip_prefix("/devtools/browser/")?;
    if key.is_empty()
        || key.contains("..")
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return None;
    }
    port.parse::<u16>().ok().filter(|n| *n != 0)
}

fn candidates() -> Vec<(&'static str, PathBuf)> {
    let (base, dirs): (Option<PathBuf>, &[(&str, &str)]) = if cfg!(windows) {
        (
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|home| home.join("AppData/Local"))),
            &[
                ("Google Chrome", "Google/Chrome/User Data"),
                ("Microsoft Edge", "Microsoft/Edge/User Data"),
                ("Brave", "BraveSoftware/Brave-Browser/User Data"),
                ("Vivaldi", "Vivaldi/User Data"),
                ("Chromium", "Chromium/User Data"),
            ],
        )
    } else if cfg!(target_os = "macos") {
        (
            std::env::home_dir().map(|home| home.join("Library/Application Support")),
            &[
                ("Google Chrome", "Google/Chrome"),
                ("Google Chrome Beta", "Google/Chrome Beta"),
                ("Google Chrome Canary", "Google/Chrome Canary"),
                ("Microsoft Edge", "Microsoft Edge"),
                ("Brave", "BraveSoftware/Brave-Browser"),
                ("Vivaldi", "Vivaldi"),
                ("Chromium", "Chromium"),
            ],
        )
    } else {
        (
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|home| home.join(".config"))),
            &[
                ("Google Chrome", "google-chrome"),
                ("Google Chrome Beta", "google-chrome-beta"),
                ("Microsoft Edge", "microsoft-edge"),
                ("Brave", "BraveSoftware/Brave-Browser"),
                ("Vivaldi", "vivaldi"),
                ("Chromium", "chromium"),
            ],
        )
    };
    let Some(base) = base.filter(|base| base.is_absolute()) else {
        return Vec::new();
    };
    dirs.iter()
        .map(|(name, path)| (*name, base.join(path)))
        .collect()
}

fn discover(dirs: &[(&'static str, PathBuf)]) -> Option<(&'static str, u16)> {
    dirs.iter().find_map(|(name, dir)| {
        let path = dir.join("DevToolsActivePort");
        // Missing and inaccessible browser profiles are normal during discovery.
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > 4096 {
            return None;
        }
        let mut raw = String::new();
        let size = std::fs::File::open(path)
            .ok()?
            .take(4097)
            .read_to_string(&mut raw)
            .ok()?;
        if size > 4096 {
            return None;
        }
        active_port(&raw).map(|port| (*name, port))
    })
}

fn valid_id(value: Option<&Value>, max_len: usize) -> Option<&str> {
    let text = value?.as_str()?;
    (!text.is_empty() && text.len() <= max_len && !text.chars().any(char::is_control))
        .then_some(text)
}

fn allowed_fields(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> ResultOf<()> {
    if obj
        .keys()
        .all(|key| matches!(key.as_str(), "action" | "command") || allowed.contains(&key.as_str()))
    {
        Ok(())
    } else {
        Err("invalid_request")
    }
}

fn default_engine(raw: &Value) -> &'static str {
    match raw
        .pointer("/browser/defaultEngine")
        .and_then(Value::as_str)
    {
        Some("extension") => "extension",
        Some("autoconnect") => "autoconnect",
        _ => "builtin",
    }
}

fn snapshot(id: usize, engine: &str) -> Value {
    let error = match engine {
        "extension" => Some(EXTENSION_UNAVAILABLE),
        "autoconnect" => Some(EXTERNAL_UNAVAILABLE),
        _ => None,
    };
    json!({
        "action": "sessionBrowser",
        "rowId": id,
        "sessionId": format!("row:{id}"),
        "engine": engine,
        "connected": false,
        "browserName": null,
        "browserVersion": null,
        "profileName": null,
        "instanceId": null,
        "control": {"kind": "idle"},
        "agentTab": null,
        "tabs": [],
        "privateTabCount": 0,
        "error": error,
        "profiles": [],
    })
}

impl Resume {
    pub(super) fn validate_browser_focus(&mut self) {
        if self
            .browser_focus
            .as_ref()
            .is_some_and(|focus| self.bound(focus.row_id) != Some(&focus.session))
        {
            self.browser_focus = None;
        }
    }

    pub(super) fn session_browser(
        &mut self,
        id: usize,
        raw: &Value,
        data: &Value,
    ) -> ResultOf<Value> {
        let obj = data.as_object().ok_or("invalid_request")?;
        if obj.get("action").is_some_and(|v| v != "sessionBrowser") {
            return Err("invalid_request");
        }
        match obj
            .get("command")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?
        {
            "overview" => {
                allowed_fields(obj, &[])?;
                let active = discover(&candidates());
                Ok(json!({
                    "action": "sessionBrowser",
                    "command": "overview",
                    "profiles": [],
                    "directConnected": false,
                    "directBrowser": active.map(|(name, _)| name),
                    "directPort": active.map(|(_, port)| port),
                    "pendingShared": false,
                }))
            }
            "state" => {
                allowed_fields(obj, &[])?;
                Ok(snapshot(id, default_engine(raw)))
            }
            "focusSession" => {
                allowed_fields(obj, &["focused", "title", "agentName", "readOnly"])?;
                if obj.get("focused").is_some_and(|v| !v.is_boolean())
                    || obj.get("readOnly").is_some_and(|v| !v.is_boolean())
                    || obj
                        .get("title")
                        .is_some_and(|v| !v.is_null() && !v.is_string())
                    || obj
                        .get("agentName")
                        .is_some_and(|v| !v.is_null() && !v.is_string())
                {
                    return Err("invalid_request");
                }
                self.browser_focus =
                    self.bound(id)
                        .filter(|_| data["focused"] != false)
                        .map(|session| Focus {
                            row_id: id,
                            session: session.to_owned(),
                            title: label(&data["title"], 200),
                            agent_name: label(&data["agentName"], 80),
                            read_only: data["readOnly"] == true,
                        });
                Ok(json!({"action": "sessionBrowser", "command": "focusSession", "ok": true}))
            }
            "setEngine" => {
                allowed_fields(obj, &["engine", "instanceId"])?;
                let engine = obj
                    .get("engine")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                let instance_id = match obj.get("instanceId") {
                    None | Some(Value::Null) => None,
                    other => Some(valid_id(other, MAX_TARGET_ID_LEN).ok_or("invalid_request")?),
                };
                match engine {
                    "builtin" => {
                        if instance_id.is_some() {
                            return Err("invalid_request");
                        }
                        Ok(snapshot(id, "builtin"))
                    }
                    "extension" | "autoconnect" => Err("browser_target_unavailable"),
                    _ => Err("invalid_request"),
                }
            }
            "listTabs" => {
                allowed_fields(obj, &[])?;
                Err("browser_unavailable")
            }
            "shareTab" => {
                allowed_fields(obj, &["targetId", "makeActive"])?;
                valid_id(obj.get("targetId"), MAX_TARGET_ID_LEN).ok_or("invalid_request")?;
                if obj.get("makeActive").is_some_and(|v| !v.is_boolean()) {
                    return Err("invalid_request");
                }
                Err("browser_unavailable")
            }
            "revokeTab" | "focusTab" | "closeTab" => {
                allowed_fields(obj, &["targetId"])?;
                valid_id(obj.get("targetId"), MAX_TARGET_ID_LEN).ok_or("invalid_request")?;
                Err("operation_restricted")
            }
            "takeOver" | "handBack" => {
                allowed_fields(obj, &["tabId"])?;
                if let Some(tab_id) = obj.get("tabId").filter(|v| !v.is_null()) {
                    valid_id(Some(tab_id), MAX_TARGET_ID_LEN).ok_or("invalid_request")?;
                }
                Err("browser_unavailable")
            }
            "answerAsk" => {
                allowed_fields(obj, &["outcome", "tabId"])?;
                if !matches!(
                    obj.get("outcome").and_then(Value::as_str),
                    Some("done" | "skipped")
                ) {
                    return Err("invalid_request");
                }
                if let Some(tab_id) = obj.get("tabId").filter(|v| !v.is_null()) {
                    valid_id(Some(tab_id), MAX_TARGET_ID_LEN).ok_or("invalid_request")?;
                }
                Err("browser_unavailable")
            }
            "builtin" => Err("unsupported_op"),
            _ => Err("invalid_request"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_validates_browser_ports_and_keeps_the_endpoint_private() {
        let root = tempfile::tempdir().unwrap();
        let specs = [
            ("Chrome", root.path().join("one")),
            ("Edge", root.path().join("two")),
        ];
        for (_, dir) in &specs {
            std::fs::create_dir(dir).unwrap();
        }
        std::fs::write(
            specs[0].1.join("DevToolsActivePort"),
            "9222\n/devtools/browser/../tab",
        )
        .unwrap();
        std::fs::write(
            specs[1].1.join("DevToolsActivePort"),
            "\r\n 3456 \r\n/devtools/browser/abcd-12.3_a\n",
        )
        .unwrap();
        assert_eq!(discover(&specs), Some(("Edge", 3456)));
        for port in ["0", "+1", "123456", "65536", "1 2"] {
            assert_eq!(
                active_port(&format!("{port}\n/devtools/browser/test")),
                None
            );
        }
        for path in [
            "",
            "/devtools/browser/",
            "ws://localhost:1",
            "/devtools/browser/abc?q",
            "/devtools/page/a",
        ] {
            assert_eq!(active_port(&format!("123\n{path}")), None);
        }
    }

    #[test]
    fn only_the_current_bound_row_can_transfer_browser_focus() {
        let mut resume = Resume::new(None);
        let focus = json!({"command":"focusSession","title":" \u{202a} Name ","readOnly":true});
        resume.session_browser(2, &Value::Null, &focus).unwrap();
        assert!(resume.browser_focus.is_none());
        resume.sessions.push(("real".to_owned(), "s1".to_owned()));
        resume
            .rows
            .insert("2".to_owned(), json!({"op":"open","session":"real"}));
        resume.session_browser(2, &Value::Null, &focus).unwrap();
        assert_eq!(
            resume.browser_focus.as_ref().unwrap().title.as_deref(),
            Some("Name")
        );
        let prefs = json!({"browser":{"defaultEngine":"extension"}});
        let state = resume
            .session_browser(2, &prefs, &json!({"command":"state"}))
            .unwrap();
        assert_eq!(state["sessionId"], "row:2");
        assert_eq!(state["error"], EXTENSION_UNAVAILABLE);
        assert!(crate::browser_live::SessionSnapshot::parse(&state).is_some());

        let auto_prefs = json!({"browser":{"defaultEngine":"autoconnect"}});
        let auto_state = resume
            .session_browser(2, &auto_prefs, &json!({"command":"state"}))
            .unwrap();
        assert_eq!(auto_state["error"], EXTERNAL_UNAVAILABLE);
        assert!(crate::browser_live::SessionSnapshot::parse(&auto_state).is_some());

        assert_eq!(
            resume.session_browser(2, &prefs, &json!({"command":"builtin"})),
            Err("unsupported_op")
        );
        resume.rows.clear();
        resume.validate_browser_focus();
        assert!(resume.browser_focus.is_none());
    }

    #[test]
    fn session_browser_validates_payloads_and_rejects_missing_external_grants() {
        let mut resume = Resume::new(None);
        let prefs = json!({"browser":{"defaultEngine":"builtin"}});

        // Builtin engine selection returns a valid disconnected snapshot without error.
        let builtin = resume
            .session_browser(
                3,
                &prefs,
                &json!({"action":"sessionBrowser","command":"setEngine","engine":"builtin"}),
            )
            .unwrap();
        assert_eq!(builtin["engine"], "builtin");
        assert_eq!(builtin["rowId"], 3);
        assert!(builtin["error"].is_null());
        assert!(crate::browser_live::SessionSnapshot::parse(&builtin).is_some());

        // External engines without a connected browser host report target unavailability.
        for req in [
            json!({"command":"setEngine","engine":"extension"}),
            json!({"command":"setEngine","engine":"extension","instanceId":"chrome-1"}),
            json!({"command":"setEngine","engine":"autoconnect"}),
        ] {
            assert_eq!(
                resume.session_browser(3, &prefs, &req),
                Err("browser_target_unavailable")
            );
        }

        // External tab operations require a connected browser or active tab grant.
        assert_eq!(
            resume.session_browser(3, &prefs, &json!({"command":"listTabs"})),
            Err("browser_unavailable")
        );
        assert_eq!(
            resume.session_browser(
                3,
                &prefs,
                &json!({"command":"shareTab","targetId":"tab-1","makeActive":true})
            ),
            Err("browser_unavailable")
        );
        for cmd in ["revokeTab", "focusTab", "closeTab"] {
            assert_eq!(
                resume.session_browser(3, &prefs, &json!({"command":cmd,"targetId":"tab-1"})),
                Err("operation_restricted"),
                "{cmd} must refuse ungranted tab"
            );
        }
        for req in [
            json!({"command":"takeOver"}),
            json!({"command":"handBack","tabId":"tab-1"}),
            json!({"command":"answerAsk","outcome":"done"}),
            json!({"command":"answerAsk","outcome":"skipped","tabId":"tab-1"}),
        ] {
            assert_eq!(
                resume.session_browser(3, &prefs, &req),
                Err("browser_unavailable")
            );
        }

        // Malformed inputs, control characters, wrong action, and unknown commands fail with invalid_request.
        let oversized = "a".repeat(MAX_TARGET_ID_LEN + 1);
        for bad in [
            json!("not-an-object"),
            json!({"action":"other","command":"state"}),
            json!({"command":"bogus"}),
            json!({"command":"state","extra":true}),
            json!({"command":"focusSession","focused":"yes"}),
            json!({"command":"focusSession","title":123}),
            json!({"command":"setEngine","engine":"safari"}),
            json!({"command":"setEngine","engine":"builtin","instanceId":"chrome-1"}),
            json!({"command":"setEngine","engine":"extension","instanceId":"bad\nid"}),
            json!({"command":"shareTab","targetId":""}),
            json!({"command":"shareTab","targetId":oversized}),
            json!({"command":"shareTab","targetId":"tab-1","makeActive":"yes"}),
            json!({"command":"focusTab","targetId":"bad\x07id"}),
            json!({"command":"closeTab"}),
            json!({"command":"answerAsk","outcome":"maybe"}),
            json!({"command":"takeOver","tabId":"bad\nid"}),
        ] {
            assert_eq!(
                resume.session_browser(3, &prefs, &bad),
                Err("invalid_request"),
                "must reject {bad}"
            );
        }
    }
}
