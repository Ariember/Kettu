//! A saved destination is not permission to send. Without a live paired
//! channel and its receipt the broker may only refuse the run.
use super::routines::StoredRoutine;
use super::storage::{has_control_chars, utf16_len};
use serde_json::{Value, json};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Destination {
    bot: String,
    channel: String,
    chat: String,
    direct: bool,
    channel_title: String,
    chat_title: Option<String>,
}

fn text(value: &Value, limit: usize) -> Option<String> {
    let s = value.as_str()?;
    (!s.is_empty() && s.trim() == s && !has_control_chars(s) && utf16_len(s) <= limit)
        .then(|| s.to_owned())
}

impl Destination {
    pub(super) fn read(routine: &StoredRoutine) -> Option<Self> {
        let to = routine.raw.get("deliverTo")?;
        let bot = text(&to["botId"], 300)?;
        if routine.bot_id.as_ref() != Some(&bot) {
            return None;
        }
        Some(Self {
            bot,
            channel: text(&to["channelKey"], 300)?,
            chat: text(&to["chatId"], 200)?,
            direct: to["direct"].as_bool()?,
            channel_title: text(&to["channelTitle"], 300).unwrap_or_else(|| "Bot".into()),
            chat_title: text(&to["chatTitle"], 300),
        })
    }

    pub(super) fn failed(&self, now: i64) -> Value {
        json!({"state":"failed","at":now,"direct":self.direct,"channelTitle":self.channel_title,
            "chatTitle":self.chat_title,"error":"bot_channel_unavailable"})
    }
}
