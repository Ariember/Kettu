use super::{
    super::{Channel, DriverResult, Event},
    preflight::MAX_ID_BYTES,
    protocol::{
        non_neg_f64, strip_ansi_and_controls, truncate_utf8, ui_response_cancelled,
        ui_response_confirmed, ui_response_value,
    },
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const MAX_PENDING_DIALOGS: usize = 32;
const MAX_DIALOG_OPTIONS: usize = 64;
const MAX_DIALOG_TEXT_BYTES: usize = 8 * 1024;
const MAX_OPTION_LABEL_BYTES: usize = 256;
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

const CHOICE_PREFIX: &str = "choice-";
const YES_OPTION_ID: &str = "yes";
const NO_OPTION_ID: &str = "no";
const CANCEL_OPTION_ID: &str = "cancel";

// Reserved internal titles used by Kettu's JS Pi extension; never trusted without a host nonce.
const PERMISSION_TITLE: &str = "__kettu_permission__";
const TOOL_CHECK_TITLE: &str = "__kettu_tool_check__";
const PLAN_CHECK_TITLE: &str = "__kettu_plan_mode__";
const EXIT_PLAN_TITLE: &str = "__kettu_exit_plan__";

enum DialogKind {
    Confirm,
    Select { choices: Vec<String> },
}

struct PendingDialog {
    kind: DialogKind,
    deadline: Option<Instant>,
}

pub(super) struct DialogTracker {
    pending: HashMap<String, PendingDialog>,
}

impl DialogTracker {
    pub(super) fn new() -> Self {
        Self {
            pending: HashMap::new(),
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn next_timeout(&self, now: Instant) -> Option<Duration> {
        self.pending
            .values()
            .filter_map(|dialog| dialog.deadline)
            .map(|deadline| deadline.saturating_duration_since(now))
            .min()
    }

    pub(super) fn handle_request(
        &mut self,
        frame: &Value,
        channel: &mut dyn Channel,
        now: Instant,
    ) -> DriverResult<()> {
        let Some(obj) = frame.as_object() else {
            return Ok(());
        };
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return Ok(());
        };

        // Fire-and-forget extension UI notifications never expect an `extension_ui_response`.
        if !matches!(method, "confirm" | "select" | "input" | "editor") {
            return Ok(());
        }

        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            return Ok(());
        };
        if id.is_empty() || id.len() > MAX_ID_BYTES || id.bytes().any(|b| b < 0x20 || b == 0x7F) {
            return Ok(());
        }

        let raw_title = obj.get("title").and_then(Value::as_str).unwrap_or("");
        // Fail closed on spoofed Kettu internal extension gate dialogs since this pure-protocol
        // driver has no per-process Kettu extension nonce.
        if method == "confirm" && matches!(raw_title, PERMISSION_TITLE | PLAN_CHECK_TITLE) {
            return channel.send(ui_response_confirmed(id, false));
        }
        if method == "input" && matches!(raw_title, EXIT_PLAN_TITLE | TOOL_CHECK_TITLE) {
            return channel.send(ui_response_cancelled(id));
        }

        // `Input` carries choices only (no free-text reply); fail closed without fabricating text.
        if matches!(method, "input" | "editor") {
            return channel.send(ui_response_cancelled(id));
        }

        if self.pending.len() >= MAX_PENDING_DIALOGS || self.pending.contains_key(id) {
            return channel.send(ui_response_cancelled(id));
        }

        let deadline = parse_dialog_timeout(obj.get("timeout")).map(|dur| now + dur);

        match method {
            "confirm" => {
                let title = clean_single_line(raw_title, MAX_DIALOG_TEXT_BYTES);
                let detail = clean_multiline(
                    obj.get("message").and_then(Value::as_str).unwrap_or(""),
                    MAX_DIALOG_TEXT_BYTES,
                );
                if title.is_empty() && detail.is_empty() {
                    return channel.send(ui_response_cancelled(id));
                }
                let shown_title = if title.is_empty() {
                    detail.lines().next().unwrap_or("").to_owned()
                } else {
                    title
                };
                let options = vec![
                    json!({
                        "id": YES_OPTION_ID,
                        "name": "Yes",
                        "kind": "allow_once",
                    }),
                    json!({
                        "id": NO_OPTION_ID,
                        "name": "No",
                        "kind": "reject_once",
                    }),
                ];
                channel.emit(Event::Permission {
                    request: id.to_owned(),
                    title: shown_title,
                    detail,
                    options,
                })?;
                self.pending.insert(
                    id.to_owned(),
                    PendingDialog {
                        kind: DialogKind::Confirm,
                        deadline,
                    },
                );
                Ok(())
            }
            "select" => {
                let title = clean_single_line(raw_title, MAX_DIALOG_TEXT_BYTES);
                let raw_choices = obj
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .take(MAX_DIALOG_OPTIONS)
                            .map(stringify_choice)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if title.is_empty() || raw_choices.is_empty() {
                    return channel.send(ui_response_cancelled(id));
                }

                let mut options = Vec::with_capacity(raw_choices.len() + 1);
                for (index, raw_choice) in raw_choices.iter().enumerate() {
                    let (name, description) = shape_choice(raw_choice, index);
                    let mut opt = Map::new();
                    opt.insert(
                        "id".to_owned(),
                        Value::String(format!("{CHOICE_PREFIX}{index}")),
                    );
                    opt.insert("name".to_owned(), Value::String(name));
                    opt.insert("kind".to_owned(), Value::String("allow_once".to_owned()));
                    if let Some(desc) = description {
                        opt.insert("description".to_owned(), Value::String(desc));
                    }
                    options.push(Value::Object(opt));
                }
                options.push(json!({
                    "id": CANCEL_OPTION_ID,
                    "name": "Cancel",
                    "kind": "reject_once",
                }));

                channel.emit(Event::Permission {
                    request: id.to_owned(),
                    title,
                    detail: String::new(),
                    options,
                })?;
                self.pending.insert(
                    id.to_owned(),
                    PendingDialog {
                        kind: DialogKind::Select {
                            choices: raw_choices,
                        },
                        deadline,
                    },
                );
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(super) fn handle_choice(
        &mut self,
        request: &str,
        option: &str,
        channel: &mut dyn Channel,
    ) -> DriverResult<()> {
        let Some(dialog) = self.pending.remove(request) else {
            return Ok(());
        };
        let response = match dialog.kind {
            DialogKind::Confirm => match option {
                YES_OPTION_ID => ui_response_confirmed(request, true),
                NO_OPTION_ID => ui_response_confirmed(request, false),
                _ => ui_response_cancelled(request),
            },
            DialogKind::Select { choices } => {
                if let Some(idx_str) = option.strip_prefix(CHOICE_PREFIX)
                    && let Ok(index) = idx_str.parse::<usize>()
                    && let Some(raw_value) = choices.get(index)
                {
                    ui_response_value(request, raw_value)
                } else {
                    ui_response_cancelled(request)
                }
            }
        };
        channel.send(response)
    }

    pub(super) fn expire_timed_out(
        &mut self,
        now: Instant,
        force_all: bool,
        channel: &mut dyn Channel,
    ) -> DriverResult<bool> {
        let mut expired: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, dialog)| force_all || dialog.deadline.is_some_and(|d| d <= now))
            .map(|(id, _)| id.clone())
            .collect();
        // If `Channel::recv` reported `Timeout` for a timed dialog before wall-clock caught up
        // (e.g., deterministic tests), expire the dialog(s) with the earliest deadline.
        if expired.is_empty()
            && let Some(earliest) = self.pending.values().filter_map(|d| d.deadline).min()
        {
            expired = self
                .pending
                .iter()
                .filter(|(_, dialog)| dialog.deadline == Some(earliest))
                .map(|(id, _)| id.clone())
                .collect();
        }
        if expired.is_empty() {
            return Ok(false);
        }
        expired.sort();
        for id in expired {
            self.pending.remove(&id);
            channel.send(ui_response_cancelled(&id))?;
        }
        Ok(true)
    }

    pub(super) fn cancel_all(&mut self, channel: &mut dyn Channel) -> DriverResult<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut ids: Vec<String> = self.pending.keys().cloned().collect();
        ids.sort();
        for id in ids {
            self.pending.remove(&id);
            channel.send(ui_response_cancelled(&id))?;
        }
        Ok(())
    }
}

/// Mirrors `shapeChoice` in `src/agent-host/pi/dialogs.ts`.
fn shape_choice(raw: &str, index: usize) -> (String, Option<String>) {
    let cleaned = clean_single_line(raw, MAX_OPTION_LABEL_BYTES);
    let stripped = strip_leading_ordinal(&cleaned, index + 1);
    let text = if stripped.is_empty() {
        cleaned.as_str()
    } else {
        stripped
    };
    if let Some(cut) = text.find(" \u{2014} ")
        && cut > 0
    {
        let name = text[..cut].trim();
        let desc = text[cut + " \u{2014} ".len()..].trim();
        if !name.is_empty() && !desc.is_empty() {
            return (
                truncate_utf8(name, MAX_OPTION_LABEL_BYTES),
                Some(truncate_utf8(desc, MAX_OPTION_LABEL_BYTES)),
            );
        }
    }
    (truncate_utf8(text, MAX_OPTION_LABEL_BYTES), None)
}

fn strip_leading_ordinal(text: &str, expected: usize) -> &str {
    let trimmed = text.trim_start();
    let num = expected.to_string();
    let Some(after_num) = trimmed.strip_prefix(&num) else {
        return trimmed;
    };
    let Some(after_punct) = after_num
        .strip_prefix('.')
        .or_else(|| after_num.strip_prefix(')'))
    else {
        return trimmed;
    };
    let rest = after_punct.trim_start();
    if rest.len() == after_punct.len() {
        return trimmed;
    }
    rest.trim()
}

fn stringify_choice(value: &Value) -> String {
    match value {
        Value::String(s) => truncate_utf8(s, MAX_DIALOG_TEXT_BYTES),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_owned(),
        other => truncate_utf8(&other.to_string(), MAX_DIALOG_TEXT_BYTES),
    }
}

fn parse_dialog_timeout(raw: Option<&Value>) -> Option<Duration> {
    let ms = raw.and_then(non_neg_f64)?;
    if ms <= 0.0 {
        return None;
    }
    let clamped = (ms.min(MAX_TIMEOUT_MS as f64)).round() as u64;
    if clamped == 0 {
        None
    } else {
        Some(Duration::from_millis(clamped))
    }
}

fn clean_single_line(raw: &str, max_bytes: usize) -> String {
    let cleaned = strip_ansi_and_controls(raw, false);
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_utf8(&collapsed, max_bytes)
}

fn clean_multiline(raw: &str, max_bytes: usize) -> String {
    let cleaned = strip_ansi_and_controls(raw, true);
    truncate_utf8(cleaned.trim(), max_bytes)
}
