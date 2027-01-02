//! Native desktop PTY manager for session and draft terminals.
mod agent;
use super::{
    catalog::random_uuid_v4, files::redact_log_text, shell, terminal_metadata, terminal_view::View,
};
use crate::pty::{PtyEvent, PtySession, PtySize};
use crate::screen::{TerminalScreen, TerminalSize};
pub use agent::agent_schema;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type ResultOf<T> = Result<T, &'static str>;
type Emit = Arc<dyn Fn(usize, Value) + Send + Sync>;
const SCROLLBACK: usize = 10_000;
const INVALID: &str = "invalid_request";
const MAX_TERMINAL_COMMAND_U16: usize = 16 * 1024;
const MAX_CREATE_FOLDER_U16: usize = 512;
const READY_QUIET: Duration = Duration::from_millis(150);
const READY_LIMIT: Duration = Duration::from_secs(3);
const EMPTY_LINE_LIMIT: Duration = Duration::from_secs(15);
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

fn frame_wait(next: &mut Option<Instant>, now: Instant) -> Duration {
    let deadline = next.get_or_insert(now + FRAME_INTERVAL);
    let wait = deadline.saturating_duration_since(now);
    if wait.is_zero() {
        *deadline = now + FRAME_INTERVAL;
    }
    wait
}

#[derive(Clone, Eq, PartialEq)]
pub struct Scope {
    pub id: usize,
    pub project: String,
    pub base: String,
    pub session: Option<String>,
}

impl Scope {
    fn matches(&self, other: &Self) -> bool {
        self.id == other.id && self.session == other.session && self.project == other.project
    }

    fn header(&self, action: &str) -> Value {
        json!({"project": self.project, "session": self.session, "action":action})
    }
}

struct PendingCommand {
    text: String,
    run: bool,
    started_at: Instant,
    last_output_at: Option<Instant>,
}

fn dimensions(data: &Value) -> ResultOf<PtySize> {
    let number = |name: &str, min, max| {
        data[name]
            .as_u64()
            .filter(|v| (min..=max).contains(v))
            .map(|v| v as u16)
            .ok_or(INVALID)
    };
    Ok(PtySize {
        cols: number("cols", 2, 400)?,
        rows: number("rows", 1, 160)?,
    })
}

fn fields(data: &Value, allowed: &[&str]) -> ResultOf<()> {
    if data.as_object().is_some_and(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "action" | "project") || allowed.contains(&k.as_str()))
    }) {
        Ok(())
    } else {
        Err(INVALID)
    }
}

fn merge(target: &mut Value, other: Value) {
    if let (Some(dst), Value::Object(src)) = (target.as_object_mut(), other) {
        dst.extend(src);
    }
}

fn parse_create_folder(raw: Option<&Value>) -> ResultOf<Option<String>> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let s = val.as_str().ok_or(INVALID)?;
    if s.is_empty() {
        return Ok(None);
    }
    if s.encode_utf16().count() > MAX_CREATE_FOLDER_U16
        || s.chars()
            .any(|c| c.is_control() || matches!(c, '\u{E0000}'..='\u{E007F}'))
    {
        return Err(INVALID);
    }
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let bytes = trimmed.as_bytes();
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return Err(INVALID);
    }
    let mut parts = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(INVALID);
        }
        parts.push(seg);
    }
    Ok((!parts.is_empty()).then(|| parts.join("/")))
}

fn parse_folder_key(raw: Option<&Value>) -> ResultOf<Option<String>> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let s = val.as_str().ok_or(INVALID)?;
    if s.len() != 16 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(INVALID);
    }
    Ok(Some(s.to_owned()))
}

fn normalize_reply_command(raw: &str) -> Option<String> {
    let normalized = raw.replace("\r\n", "\n");
    let stripped = normalized.strip_suffix('\n').unwrap_or(&normalized);
    if stripped.trim().is_empty() || stripped.encode_utf16().count() > MAX_TERMINAL_COMMAND_U16 {
        return None;
    }
    if stripped.chars().any(|c| {
        matches!(
            c,
            '\u{0000}'..='\u{0008}'
                | '\u{000b}'..='\u{001f}'
                | '\u{007f}'..='\u{009f}'
                | '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{E0000}'..='\u{E007F}'
        )
    }) {
        return None;
    }
    Some(stripped.to_owned())
}

fn parse_put_command(raw: Option<&Value>) -> ResultOf<Option<String>> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(INVALID)?;
    if obj.keys().any(|k| k != "text" && k != "run") {
        return Err(INVALID);
    }
    if obj.get("run") != Some(&Value::Bool(false)) {
        return Err(INVALID);
    }
    let raw_text = obj.get("text").and_then(Value::as_str).ok_or(INVALID)?;
    let text = normalize_reply_command(raw_text).ok_or(INVALID)?;
    Ok(Some(text))
}

fn validate_terminal_id(raw: &Value) -> ResultOf<&str> {
    raw.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .ok_or(INVALID)
}

fn validate_sign_in_payload(raw: &Value) -> ResultOf<()> {
    let obj = raw.as_object().ok_or(INVALID)?;
    let key = obj.get("key").and_then(Value::as_str).ok_or(INVALID)?;
    let agent = obj.get("agentId").and_then(Value::as_str).ok_or(INVALID)?;
    if agent.is_empty()
        || agent.len() > 128
        || key.len() != 64
        || !key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || obj.get("confirmed") != Some(&Value::Bool(true))
    {
        return Err(INVALID);
    }
    Ok(())
}

fn cursor_line_text(screen: &TerminalScreen) -> String {
    let Some(row) = screen.line(screen.base() + screen.cursor().row) else {
        return String::new();
    };
    let mut text = String::new();
    for cell in &row.cells {
        cell.push_text(&mut text);
    }
    text.trim_end().to_owned()
}

fn asks_choice(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    for (idx, ch) in lower.char_indices() {
        if !matches!(ch, '[' | '(' | '\u{ff08}') {
            continue;
        }
        let rest = lower[idx + ch.len_utf8()..].trim_start();
        let after_yes = rest
            .strip_prefix("yes")
            .or_else(|| rest.strip_prefix('y'))
            .or_else(|| rest.strip_prefix('\u{662f}'));
        let Some(after_yes) = after_yes else {
            continue;
        };
        let sep_rest = after_yes.trim_start();
        let Some(after_sep) = sep_rest
            .strip_prefix('/')
            .or_else(|| sep_rest.strip_prefix('|'))
            .or_else(|| sep_rest.strip_prefix(','))
        else {
            continue;
        };
        let no_rest = after_sep.trim_start();
        if no_rest.starts_with("no") || no_rest.starts_with('n') || no_rest.starts_with('\u{5426}')
        {
            return true;
        }
    }
    false
}

fn asks_question(line: &str) -> bool {
    let trimmed = line.trim_end();
    asks_choice(trimmed) || trimmed.ends_with(['?', '\u{ff1f}', ':', '\u{ff1a}'])
}

fn looks_like_prompt(line: &str) -> bool {
    let trimmed = line.trim_end();
    if trimmed.is_empty() || asks_choice(trimmed) {
        return false;
    }
    let Some(last) = trimmed.chars().last() else {
        return false;
    };
    if matches!(
        last,
        '$' | '#' | '>' | '\u{276f}' | '\u{279c}' | '\u{03bb}' | '\u{00bb}' | '\u{203a}'
    ) {
        return true;
    }
    if last == '%' {
        let before = &trimmed[..trimmed.len() - 1];
        return !before.chars().last().is_some_and(|c| c.is_ascii_digit());
    }
    false
}

fn format_pending_command_bytes(text: &str, run: bool, bracketed_paste: bool) -> Option<Vec<u8>> {
    if !text.contains('\n') {
        let mut out = text.as_bytes().to_vec();
        if run {
            out.push(b'\r');
        }
        return Some(out);
    }
    if !bracketed_paste {
        return None;
    }
    let pasted = text.replace("\r\n", "\r").replace('\n', "\r");
    let mut out = Vec::with_capacity(pasted.len() + 14);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(pasted.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    if run {
        out.push(b'\r');
    }
    Some(out)
}

struct Tab {
    owner: Option<String>,
    held: bool,
    last_output: Instant,
    scope: Scope,
    cwd_root: String,
    key: String,
    folder: Option<String>,
    name: String,
    shell: String,
    created: u64,
    exit: Option<i32>,
    busy: bool,
    detached: bool,
    pending_command: Option<PendingCommand>,
    screen: TerminalScreen,
    view: View,
    pty: PtySession,
    dirty: mpsc::SyncSender<()>,
    next_frame: Option<Instant>,
}

impl Tab {
    fn summary(&self) -> Value {
        let size = self.screen.size();
        let title = self
            .screen
            .title()
            .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.contains(char::is_control))
            .unwrap_or(&self.shell);
        json!({
            "terminal":self.key,"name":self.name,"title":redact_log_text(title),
            "exitCode":self.exit,"busy":self.busy,"cols":size.cols,"rows":size.rows,
            "createdAt":self.created,"opener":if self.owner.is_some() {"agent"} else {"user"},"ownerAgentId":self.owner,
            "agentAllowed":self.owner.is_some(),"agentAsks":false,
            "control":if self.held {"you"} else if self.owner.is_some() && self.exit.is_none() {"agent"} else {"idle"},
            "waitingPassword":self.password(),
            "localUrl":null,"signIn":false
        })
    }

    fn schedule(&self) {
        if !self.detached {
            let _ = self.dirty.try_send(());
        }
    }

    fn schedule_with_response(&mut self) {
        // The response creates, rebinds or clears the client tab. Preserve the
        // coalescing window for its first frame, even after a long startup.
        self.next_frame = None;
        self.schedule();
    }

    fn frame(&mut self) -> Value {
        let mut data = self.scope.header("screen");
        merge(&mut data, self.summary());
        merge(&mut data, self.view.render(&self.screen));
        data
    }

    fn spawn(
        scope: Scope,
        settings: &Value,
        folder: Option<String>,
        size: PtySize,
        emit: Emit,
    ) -> ResultOf<Arc<Mutex<Self>>> {
        let cwd_root = scope.project.clone();
        Self::spawn_with_options(scope, cwd_root, settings, folder, None, size, emit)
    }

    fn spawn_with_options(
        scope: Scope,
        cwd_root: String,
        settings: &Value,
        folder: Option<String>,
        pending_command: Option<PendingCommand>,
        size: PtySize,
        emit: Emit,
    ) -> ResultOf<Arc<Mutex<Self>>> {
        let mut launch = shell::resolve(Path::new(&cwd_root), settings, folder.as_deref())?;
        if pending_command.is_some() {
            launch
                .env
                .entry("DISABLE_AUTO_UPDATE".to_owned())
                .or_insert_with(|| "true".to_owned());
        }
        let key = format!("native-{}", random_uuid_v4()?);
        let (dirty, pending) = mpsc::sync_channel(1);
        let (pty, events) =
            PtySession::spawn(launch.file, launch.args, launch.cwd, launch.env, size)
                .map_err(|_| "terminal_unavailable")?;
        let tab = Arc::new(Mutex::new(Self {
            owner: None,
            held: false,
            last_output: Instant::now(),
            key,
            scope,
            cwd_root,
            folder,
            pty,
            dirty,
            next_frame: None,
            name: redact_log_text(&launch.name),
            shell: launch.name,
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            exit: None,
            busy: false,
            detached: false,
            pending_command,
            screen: TerminalScreen::new(TerminalSize::new(size.cols, size.rows), SCROLLBACK),
            view: View::default(),
        }));
        let weak = Arc::downgrade(&tab);
        thread::Builder::new()
            .name("kettu-pty-events".into())
            .spawn(move || Self::pump(weak, events))
            .map_err(|_| "terminal_unavailable")?;
        let weak = Arc::downgrade(&tab);
        thread::Builder::new()
            .name("kettu-pty-view".into())
            .spawn(move || {
                // At most one pending frame. Never hold a tab lock across client backpressure.
                'frames: while pending.recv().is_ok() {
                    let (id, data) = loop {
                        let Some(handle) = weak.upgrade() else { return };
                        let Ok(mut tab) = handle.lock() else { return };
                        if tab.detached {
                            continue 'frames;
                        }
                        let wait = frame_wait(&mut tab.next_frame, Instant::now());
                        if wait.is_zero() {
                            let _ = pending.try_recv();
                            break (tab.scope.id, tab.frame());
                        }
                        drop(tab);
                        drop(handle);
                        thread::sleep(wait);
                    };
                    emit(id, data);
                }
            })
            .map_err(|_| "terminal_unavailable")?;
        Ok(tab)
    }

    fn maybe_flush_pending_command(&mut self) {
        let Some(pending) = &self.pending_command else {
            return;
        };
        if self.exit.is_some() {
            self.pending_command = None;
            return;
        }
        let line = cursor_line_text(&self.screen);
        let bracketed = self.screen.modes().bracketed_paste;
        let ready = if bracketed {
            pending
                .last_output_at
                .is_some_and(|t| t.elapsed() >= READY_QUIET)
                || looks_like_prompt(&line)
        } else if asks_question(&line) {
            false
        } else if looks_like_prompt(&line) {
            pending
                .last_output_at
                .is_some_and(|t| t.elapsed() >= READY_QUIET)
        } else {
            let limit = if line.is_empty() {
                EMPTY_LINE_LIMIT
            } else {
                READY_LIMIT
            };
            pending.started_at.elapsed() >= limit
        };
        if !ready {
            return;
        }
        let Some(cmd) = self.pending_command.take() else {
            return;
        };
        if let Some(bytes) = format_pending_command_bytes(&cmd.text, cmd.run, bracketed) {
            let _ = self.pty.write(bytes);
        }
    }

    fn pump(weak: Weak<Mutex<Self>>, events: mpsc::Receiver<PtyEvent>) {
        let mut sample = Instant::now();
        loop {
            let wait = weak
                .upgrade()
                .and_then(|t| t.lock().ok().map(|tab| tab.pending_command.is_some()))
                .unwrap_or(false);
            let timeout = if wait {
                Duration::from_millis(50)
            } else {
                Duration::from_millis(500)
            };
            let event = events.recv_timeout(timeout);
            let Some(tab) = weak.upgrade() else { return };
            let Ok(mut tab) = tab.lock() else { return };
            if sample.elapsed() >= Duration::from_millis(500) {
                sample = Instant::now();
                #[cfg(any(windows, unix))]
                {
                    #[cfg(windows)]
                    let busy = tab.pty.has_children();
                    #[cfg(unix)]
                    let busy = tab.pty.has_foreground_job();
                    if busy != tab.busy {
                        tab.busy = busy;
                        tab.schedule();
                    }
                }
            }
            match event {
                Ok(PtyEvent::Output(bytes)) => {
                    let now = Instant::now();
                    tab.last_output = now;
                    if let Some(pending) = &mut tab.pending_command {
                        pending.last_output_at = Some(now);
                    }
                    tab.screen.process_bytes(&bytes);
                    tab.view.changed();
                    for reply in tab.screen.take_pending_replies() {
                        if !tab.pty.write(reply) {
                            tab.pty.terminate();
                            break;
                        }
                    }
                    tab.maybe_flush_pending_command();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    tab.maybe_flush_pending_command();
                    continue;
                }
                end => {
                    tab.exit = Some(if let Ok(PtyEvent::Exited(code)) = end {
                        code
                    } else {
                        -1
                    });
                    tab.busy = false;
                    tab.pending_command = None;
                    tab.schedule();
                    return;
                }
            }
            tab.schedule();
        }
    }

    fn apply(&mut self, action: &str, data: &Value, result: &mut Value) -> ResultOf<()> {
        match action {
            "input" => {
                fields(data, &["terminal", "text"])?;
                let text = data["text"]
                    .as_str()
                    .filter(|t| !t.is_empty() && t.len() <= 64 * 1024)
                    .ok_or(INVALID)?;
                if self.exit.is_some() {
                    return Err("session_closed");
                }
                self.pending_command = None;
                if !self.pty.write(text.as_bytes().to_vec()) {
                    return Err("terminal_unavailable");
                }
                // The PTY's own echo (if any) schedules its screen update.
                if !self.view.scroll(&self.screen, i32::MAX) {
                    return Ok(());
                }
            }
            "resize" => {
                fields(data, &["terminal", "cols", "rows"])?;
                let size = dimensions(data)?;
                self.pty.resize(size);
                self.screen.resize(TerminalSize::new(size.cols, size.rows));
                self.view.changed();
            }
            "scroll" => {
                fields(data, &["terminal", "lines"])?;
                let lines = data["lines"]
                    .as_i64()
                    .filter(|v| v.unsigned_abs() <= SCROLLBACK as u64)
                    .ok_or(INVALID)?;
                if !self.view.scroll(&self.screen, lines as i32) {
                    return Ok(());
                }
            }
            "search" => {
                fields(
                    data,
                    &["terminal", "query", "caseSensitive", "regex", "direction"],
                )?;
                merge(result, self.view.search(&self.screen, data)?);
            }
            "clear" => {
                fields(data, &["terminal"])?;
                self.screen = TerminalScreen::new(self.screen.size(), SCROLLBACK);
                self.view.changed();
                self.view.scroll(&self.screen, i32::MAX);
                self.schedule_with_response();
                return Ok(());
            }
            "rename" => {
                fields(data, &["terminal", "name"])?;
                let name = data["name"]
                    .as_str()
                    .filter(|s| !s.contains(char::is_control))
                    .ok_or(INVALID)?
                    .trim();
                if name.encode_utf16().count() > 40 {
                    return Err(INVALID);
                }
                self.name = redact_log_text(if name.is_empty() { &self.shell } else { name });
            }
            "takeOver" | "handBack" if self.owner.is_some() => {
                fields(data, &["terminal"])?;
                self.held = action == "takeOver";
                result["tab"] = self.summary();
            }
            "revokeAccess" => {
                fields(data, &["terminal"])?;
                if self.scope.session.is_none() {
                    return Err("session_not_started");
                }
                if self.owner.is_some() {
                    return Err("operation_restricted");
                }
                result["tab"] = self.summary();
            }
            "takeOver" | "handBack" => return Err("operation_restricted"),
            _ => return Err(INVALID),
        }
        self.schedule();
        Ok(())
    }
}

/// One manager per desktop connection. A tab is reachable only from a
/// validated workspace and row. Handles are never resolved as paths.
pub struct Terminals {
    tabs: Vec<Arc<Mutex<Tab>>>,
    emit: Emit,
}

impl Terminals {
    pub fn new(emit: impl Fn(usize, Value) + Send + Sync + 'static) -> Self {
        Self {
            tabs: Vec::new(),
            emit: Arc::new(emit),
        }
    }

    pub fn has_tabs(&self) -> bool {
        !self.tabs.is_empty()
    }

    pub fn detach(&mut self, id: usize) {
        self.tabs.retain(|tab| {
            let Ok(mut tab) = tab.lock() else {
                return false;
            };
            if tab.scope.id != id {
                return true;
            }
            tab.detached = true;
            tab.exit.is_none()
        });
    }

    pub fn merge_list(&mut self, scope: &Scope, result: &mut Value) {
        let mut reclaimed = 0;
        let mut preserved = 0;
        let Some(tabs) = result["tabs"].as_array_mut() else {
            return;
        };
        self.tabs.retain(|tab| {
            let Ok(mut tab) = tab.lock() else {
                return false;
            };
            if scope.session.is_none() {
                if tab.scope.session.is_some() || tab.scope.project != scope.project {
                    return true;
                }
                if tab.detached {
                    if tab.exit.is_some() {
                        return false;
                    }
                    tab.scope = scope.clone();
                    tab.detached = false;
                    reclaimed += 1;
                }
            } else {
                if tab.scope.id == scope.id
                    && tab.scope.project != scope.project
                    && tab.scope.session.is_none()
                {
                    tab.detached = true;
                }
                if tab.detached
                    && tab.scope.session.is_none()
                    && tab.scope.base == scope.base
                    && tab.scope.project != scope.project
                    && tab.exit.is_none()
                {
                    preserved += 1;
                }
                if tab.scope.session == scope.session {
                    if tab.scope.project != scope.project {
                        return false;
                    }
                    tab.scope = scope.clone();
                    tab.detached = false;
                } else if !tab.detached
                    && tab.scope.id == scope.id
                    && tab.scope.project == scope.project
                    && tab.scope.session.is_none()
                {
                    tab.scope = scope.clone();
                }
            }
            if !tab.detached && tab.scope == *scope {
                tabs.push(tab.summary());
                tab.schedule_with_response();
            }
            true
        });
        for (key, delta) in [
            ("preservedDraftCount", preserved),
            ("reclaimedCount", reclaimed),
        ] {
            result[key] = json!(result[key].as_u64().unwrap_or_default() + delta);
        }
    }

    pub fn close_all(&mut self, scope: &Scope, data: &Value, result: &mut Value) -> ResultOf<()> {
        fields(data, &["terminals"])?;
        let filter = if let Some(ids) = data.get("terminals") {
            Some(
                ids.as_array()
                    .filter(|a| {
                        a.len() <= 64
                            && a.iter().all(|v| {
                                v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 128)
                            })
                    })
                    .ok_or(INVALID)?,
            )
        } else {
            None
        };
        let closed = result["closed"].as_array_mut().ok_or(INVALID)?;
        self.tabs.retain(|tab| {
            let Ok(tab) = tab.lock() else { return false };
            if tab.detached
                || !tab.scope.matches(scope)
                || filter.is_some_and(|ids| !ids.iter().any(|i| i == &tab.key))
            {
                return true;
            }
            tab.pty.terminate();
            closed.push(json!(tab.key));
            false
        });
        Ok(())
    }

    pub fn handle(
        &mut self,
        profile: &Path,
        settings: &Value,
        scope: &Scope,
        data: &Value,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        if data["project"] != scope.project {
            return Err("operation_restricted");
        }
        let mut result = scope.header(action);
        match action {
            "list" => {
                fields(data, &[])?;
                let info = terminal_metadata::metadata(
                    profile,
                    Path::new(&scope.base),
                    Path::new(&scope.project),
                )?;
                merge(&mut result, info);
                result["tabs"] = json!([]);
                self.merge_list(scope, &mut result);
            }
            "create" => {
                fields(
                    data,
                    &["cols", "rows", "signIn", "folder", "folderKey", "command"],
                )?;
                let size = dimensions(data)?;
                let create_folder = parse_create_folder(data.get("folder"))?;
                let folder_key = parse_folder_key(data.get("folderKey"))?;
                let put_command = parse_put_command(data.get("command"))?;
                if data.get("signIn").is_some()
                    && (put_command.is_some() || create_folder.is_some() || folder_key.is_some())
                {
                    return Err(INVALID);
                }
                if folder_key.is_some() && create_folder.is_some() {
                    return Err(INVALID);
                }
                if let Some(sign_in) = data.get("signIn") {
                    validate_sign_in_payload(sign_in)?;
                    return Err("operation_restricted");
                }
                if self.tabs.len() >= 64 {
                    return Err("operation_restricted");
                }
                let (cwd_root, folder) = if let Some(fk) = folder_key {
                    let Some((target_root, rel_folder)) = terminal_metadata::resolve_folder_key(
                        profile,
                        Path::new(&scope.base),
                        Path::new(&scope.project),
                        &fk,
                    )?
                    else {
                        return Err("create_failed");
                    };
                    (target_root, rel_folder)
                } else {
                    (scope.project.clone(), create_folder)
                };
                let pending_command = put_command.map(|text| PendingCommand {
                    text,
                    run: false,
                    started_at: Instant::now(),
                    last_output_at: None,
                });
                let tab = Tab::spawn_with_options(
                    scope.clone(),
                    cwd_root,
                    settings,
                    folder,
                    pending_command,
                    size,
                    self.emit.clone(),
                )?;
                {
                    let mut state = tab.lock().map_err(|_| "session_closed")?;
                    result["tab"] = state.summary();
                    state.schedule_with_response();
                }
                self.tabs.push(tab);
            }
            "runProjectScript" => {
                fields(data, &["scriptId"])?;
                let script_id = data["scriptId"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
                    .ok_or(INVALID)?;
                if scope.session.is_none() {
                    return Err("session_not_started");
                }
                let Some((script_name, script_cmd)) = terminal_metadata::find_project_script(
                    profile,
                    Path::new(&scope.base),
                    script_id,
                )?
                else {
                    return Err("not_found");
                };
                if self.tabs.len() >= 64 {
                    return Err("operation_restricted");
                }
                let pending_command = Some(PendingCommand {
                    text: script_cmd,
                    run: true,
                    started_at: Instant::now(),
                    last_output_at: None,
                });
                let tab = Tab::spawn_with_options(
                    scope.clone(),
                    scope.project.clone(),
                    settings,
                    None,
                    pending_command,
                    PtySize {
                        cols: 100,
                        rows: 24,
                    },
                    self.emit.clone(),
                )?;
                {
                    let mut state = tab.lock().map_err(|_| "session_closed")?;
                    state.name = redact_log_text(&script_name);
                    result["tab"] = state.summary();
                    state.schedule_with_response();
                }
                self.tabs.push(tab);
            }
            "signIn" => {
                fields(data, &["cols", "rows", "signIn"])?;
                let _ = dimensions(data)?;
                let sign_in = data.get("signIn").ok_or(INVALID)?;
                validate_sign_in_payload(sign_in)?;
                return Err("operation_restricted");
            }
            "runReply" => {
                fields(data, &["anchor", "command", "notify", "confirmed"])?;
                if data
                    .get("confirmed")
                    .is_some_and(|v| *v != Value::Bool(true))
                {
                    return Err(INVALID);
                }
                if !data["notify"].is_boolean() {
                    return Err(INVALID);
                }
                let anchor = data["anchor"]
                    .as_str()
                    .filter(|s| {
                        !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
                    })
                    .ok_or(INVALID)?;
                let _ = anchor;
                let raw_cmd = data["command"].as_str().ok_or(INVALID)?;
                let _ = normalize_reply_command(raw_cmd).ok_or(INVALID)?;
                if scope.session.is_none() {
                    return Err("session_not_started");
                }
                return Err("operation_restricted");
            }
            "closeAll" => {
                result["closed"] = json!([]);
                self.close_all(scope, data, &mut result)?;
            }
            "input" | "resize" | "scroll" | "search" | "rename" | "restart" | "clear" | "kill"
            | "takeOver" | "handBack" | "revokeAccess" => {
                let key = validate_terminal_id(&data["terminal"])?;
                let index = self
                    .tabs
                    .iter()
                    .position(|t| {
                        t.lock().is_ok_and(|tab| {
                            tab.key == key && tab.scope.matches(scope) && !tab.detached
                        })
                    })
                    .ok_or("not_found")?;
                result["terminal"] = json!(key);
                match action {
                    "kill" => {
                        fields(data, &["terminal"])?;
                        let tab = self.tabs.remove(index);
                        let mut tab = tab.lock().map_err(|_| "session_closed")?;
                        tab.detached = true;
                        tab.pty.terminate();
                    }
                    "restart" => {
                        fields(data, &["terminal"])?;
                        let (cwd_root, folder, size, name) = {
                            let old = self.tabs[index].lock().map_err(|_| "session_closed")?;
                            if old.exit.is_none() {
                                return Err("operation_restricted");
                            }
                            let size = old.screen.size();
                            (
                                old.cwd_root.clone(),
                                old.folder.clone(),
                                PtySize {
                                    cols: size.cols,
                                    rows: size.rows,
                                },
                                old.name.clone(),
                            )
                        };
                        let next = Tab::spawn_with_options(
                            scope.clone(),
                            cwd_root,
                            settings,
                            folder,
                            None,
                            size,
                            self.emit.clone(),
                        )?;
                        {
                            let mut tab = next.lock().map_err(|_| "session_closed")?;
                            tab.name = name;
                            result["tab"] = tab.summary();
                            tab.schedule_with_response();
                        }
                        self.tabs[index] = next;
                    }
                    _ => self.tabs[index]
                        .lock()
                        .map_err(|_| "session_closed")?
                        .apply(action, data, &mut result)?,
                }
            }
            _ => return Err(INVALID),
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn frame_pacing_coalesces_bursts_without_delaying_idle_output() {
        let start = Instant::now();
        let mut next = None;
        let first = start + FRAME_INTERVAL;
        assert_eq!(frame_wait(&mut next, start), FRAME_INTERVAL);
        assert!(frame_wait(&mut next, first).is_zero());
        assert_eq!(frame_wait(&mut next, first), FRAME_INTERVAL);
        assert_eq!(
            frame_wait(&mut next, first + FRAME_INTERVAL / 2),
            FRAME_INTERVAL / 2
        );
        assert!(frame_wait(&mut next, first + FRAME_INTERVAL).is_zero());
        let idle = first + Duration::from_secs(1);
        assert!(frame_wait(&mut next, idle).is_zero());
        assert_eq!(frame_wait(&mut next, idle), FRAME_INTERVAL);
        next = None;
        assert_eq!(
            frame_wait(&mut next, idle + Duration::from_secs(1)),
            FRAME_INTERVAL
        );
    }

    #[test]
    fn validates_create_folder_folder_key_and_put_command() {
        assert_eq!(parse_create_folder(None), Ok(None));
        assert_eq!(parse_create_folder(Some(&json!(""))), Ok(None));
        assert_eq!(parse_create_folder(Some(&json!("."))), Ok(None));
        assert_eq!(
            parse_create_folder(Some(&json!(r"packages\api"))),
            Ok(Some("packages/api".to_owned()))
        );
        assert_eq!(parse_create_folder(Some(&json!("../out"))), Err(INVALID));
        assert_eq!(parse_create_folder(Some(&json!("/etc"))), Err(INVALID));

        assert_eq!(parse_folder_key(None), Ok(None));
        assert_eq!(
            parse_folder_key(Some(&json!("0123456789abcdef"))),
            Ok(Some("0123456789abcdef".to_owned()))
        );
        assert_eq!(parse_folder_key(Some(&json!("short"))), Err(INVALID));
        assert_eq!(
            parse_folder_key(Some(&json!("0123456789ABCDEF"))),
            Err(INVALID)
        );

        assert_eq!(
            parse_put_command(Some(&json!({ "text": "echo hi\r\n", "run": false }))),
            Ok(Some("echo hi".to_owned()))
        );
        assert_eq!(
            parse_put_command(Some(&json!({ "text": "echo hi", "run": true }))),
            Err(INVALID)
        );
        assert_eq!(
            parse_put_command(Some(&json!({ "text": "echo\x07hi", "run": false }))),
            Err(INVALID)
        );
        assert_eq!(
            parse_put_command(Some(&json!({ "text": "   ", "run": false }))),
            Err(INVALID)
        );
    }

    #[test]
    fn formats_pending_commands_and_detects_prompts_safely() {
        assert_eq!(
            format_pending_command_bytes("echo hi", false, false),
            Some(b"echo hi".to_vec())
        );
        assert_eq!(
            format_pending_command_bytes("echo hi", true, false),
            Some(b"echo hi\r".to_vec())
        );
        assert_eq!(
            format_pending_command_bytes("echo a\necho b", false, false),
            None
        );
        assert_eq!(
            format_pending_command_bytes("echo a\r\necho b", false, true),
            Some(b"\x1b[200~echo a\recho b\x1b[201~".to_vec())
        );
        assert_eq!(
            format_pending_command_bytes("echo a\necho b", true, true),
            Some(b"\x1b[200~echo a\recho b\x1b[201~\r".to_vec())
        );

        assert!(looks_like_prompt("user@host:~/app$"));
        assert!(looks_like_prompt("PS C:\\repo>"));
        assert!(!looks_like_prompt("Progress 50%"));
        assert!(asks_question("Continue? [y/N]"));
        assert!(asks_question("Overwrite file?"));
        assert!(!asks_question("user@host:~/app$"));
    }

    #[test]
    fn handle_returns_domain_errors_and_multi_root_list_metadata() {
        let dir = TempDir::new().unwrap();
        let profile = dir.path().join("profile");
        let main_app = dir.path().join("app");
        let extra = dir.path().join("lib");
        fs::create_dir_all(profile.join("state")).unwrap();
        fs::create_dir_all(&main_app).unwrap();
        fs::create_dir_all(&extra).unwrap();
        fs::write(
            profile.join("state").join("projects.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "projects": [{
                    "path": main_app.to_str().unwrap(),
                    "name": "app",
                    "folders": [extra.to_str().unwrap()],
                    "addedAt": 1,
                    "lastOpenedAt": 1,
                    "scripts": [{
                        "id": "dev",
                        "name": "Dev",
                        "command": "API_KEY=secret123 pnpm dev"
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let project = main_app.to_str().unwrap().to_owned();
        let scope = Scope {
            id: 1,
            project: project.clone(),
            base: project.clone(),
            session: Some("s1".to_owned()),
        };
        let mut terminals = Terminals::new(|_, _| {});

        let listed = terminals
            .handle(
                &profile,
                &json!({}),
                &scope,
                &json!({ "action": "list", "project": project }),
            )
            .expect("multi-root list");
        assert_eq!(listed["folderOptions"].as_array().unwrap().len(), 2);
        assert!(
            listed["scripts"][0]["command"]
                .as_str()
                .unwrap()
                .contains("<redacted>")
        );

        // Unknown tab IDs return not_found cleanly.
        assert_eq!(
            terminals.handle(
                &profile,
                &json!({}),
                &scope,
                &json!({ "action": "input", "project": project, "terminal": "other-id", "text": "a" }),
            ),
            Err("not_found")
        );

        // Unknown folderKey returns create_failed; conflicting folder+folderKey returns invalid_request.
        assert_eq!(
            terminals.handle(
                &profile,
                &json!({}),
                &scope,
                &json!({
                    "action": "create",
                    "project": project,
                    "cols": 80,
                    "rows": 24,
                    "folderKey": "0000000000000000"
                }),
            ),
            Err("create_failed")
        );
        assert_eq!(
            terminals.handle(
                &profile,
                &json!({}),
                &scope,
                &json!({
                    "action": "create",
                    "project": project,
                    "cols": 80,
                    "rows": 24,
                    "folder": "sub",
                    "folderKey": "0000000000000000"
                }),
            ),
            Err(INVALID)
        );

        // runProjectScript validates session and script existence.
        let draft_scope = Scope {
            session: None,
            ..scope.clone()
        };
        assert_eq!(
            terminals.handle(
                &profile,
                &json!({}),
                &draft_scope,
                &json!({ "action": "runProjectScript", "project": project, "scriptId": "dev" }),
            ),
            Err("session_not_started")
        );
        assert_eq!(
            terminals.handle(
                &profile,
                &json!({}),
                &scope,
                &json!({ "action": "runProjectScript", "project": project, "scriptId": "missing" }),
            ),
            Err("not_found")
        );

        // Unknown action returns invalid_request.
        assert_eq!(
            terminals.handle(
                &profile,
                &json!({}),
                &scope,
                &json!({ "action": "unknownOp", "project": project }),
            ),
            Err(INVALID)
        );
    }
}
