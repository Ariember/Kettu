//! A dormant broker owns no browser connections. Browser commands that need
//! one transfer to the live service before creating a tab or changing a binding.
use super::*;
use std::io::Read;

const EXTENSION_UNAVAILABLE: &str = concat!(
    "Kettu browser extension is not connected. Install Kettu Browser Connector in Chrome or Edge ",
    "(or open your browser profile), or switch this session to Chrome direct / Oinas built-in browser."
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
        match data["command"].as_str().ok_or("invalid_request")? {
            "overview" => {
                let active = discover(&candidates());
                Ok(
                    json!({"action":"sessionBrowser","command":"overview","profiles":[],
                    "directConnected":false,"directBrowser":active.map(|(name,_)|name),
                    "directPort":active.map(|(_,port)|port),"pendingShared":false}),
                )
            }
            "state" => {
                let engine = match raw
                    .pointer("/browser/defaultEngine")
                    .and_then(Value::as_str)
                {
                    Some(engine @ ("extension" | "autoconnect")) => engine,
                    _ => "builtin",
                };
                Ok(
                    json!({"action":"sessionBrowser","rowId":id,"sessionId":format!("row:{id}"),
                    "engine":engine,"connected":false,"browserName":null,"browserVersion":null,
                    "profileName":null,"instanceId":null,"control":{"kind":"idle"},"agentTab":null,
                    "tabs":[],"privateTabCount":0,"error":(engine=="extension").then_some(EXTENSION_UNAVAILABLE),
                    "profiles":[]}),
                )
            }
            "focusSession" => {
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
                Ok(json!({"action":"sessionBrowser","command":"focusSession","ok":true}))
            }
            _ => Err("needs_host"),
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
        assert_eq!(
            resume.session_browser(2, &prefs, &json!({"command":"builtin"})),
            Err("needs_host")
        );
        resume.rows.clear();
        resume.validate_browser_focus();
        assert!(resume.browser_focus.is_none());
    }
}
