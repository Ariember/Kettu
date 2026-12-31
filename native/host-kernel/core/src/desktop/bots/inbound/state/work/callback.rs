use super::*;
use crate::desktop::bots::inbound::{SystemCredentialCipher, read_secret};
use reqwest::{Url, blocking::Client, redirect::Policy};

pub(super) fn url(hook: &Value) -> Option<Url> {
    let raw = hook["callbackUrl"].as_str()?;
    if raw.len() > 8192 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

pub struct Callback {
    bot: String,
    hook: String,
    request: String,
    delivery: String,
    endpoint: String,
    policy: String,
    body: Vec<u8>,
}

pub(super) fn prepare(work: &Work) -> Option<Callback> {
    let record = &work.record;
    let body = json!({
        "deliveryId":work.source("deliveryId"), "entryId":work.source("webhookId"),
        "key": record["source"]["webhookKey"],
        "status":if record["status"]=="delivered" {"done"} else {work.field("status")},
        "result": record["summary"],"error":record["error"],"finishedAt":record["endedAt"],
    });
    Some(Callback {
        bot: work.field("botId").to_owned(),
        hook: work.source("webhookId").to_owned(),
        request: work.field("id").to_owned(),
        delivery: work.source("deliveryId").to_owned(),
        endpoint: work.callback.clone()?,
        policy: work.policy.clone()?,
        body: body.to_string().into_bytes(),
    })
}

impl Callback {
    // Resolve the key and destination from current local settings on every attempt.
    // No connector, tool request or untrusted delivery can supply the destination.
    fn attempt(&self, profile: &Path, client: &Client) -> ResultOf<Option<bool>> {
        let raw = read_safe_json(
            profile,
            &["bots", &self.bot, "bot.json"],
            MAX_SMALL_JSON_BYTES,
        )?
        .ok_or(CONFLICT)?;
        let hook = raw["webhooks"]
            .as_array()
            .and_then(|hooks| hooks.iter().find(|h| h["id"] == self.hook))
            .ok_or(CONFLICT)?;
        let bot = parse_stored_bot(&raw, &self.bot, &[])?;
        verify_hook(&bot, hook)?;
        if bot.paused
            || bot.collab.private
            || hook["enabled"] == false
            || hook["callbackUrl"] != self.endpoint
            || policy_digest(&raw, hook).as_ref() != Some(&self.policy)
        {
            return Err(CONFLICT);
        }
        let key = read_secret(profile, &self.hook, &SystemCredentialCipher)?.ok_or(CONFLICT)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| FAILED)?
            .as_secs()
            .to_string();
        let signature: String =
            hmac_sha256(key.as_bytes(), &[timestamp.as_bytes(), b".", &self.body])
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
        let response = client
            .post(url(hook).ok_or(CONFLICT)?)
            .header("content-type", "application/json")
            .header("x-kettu-timestamp", timestamp)
            .header("x-kettu-signature", format!("sha256={signature}"))
            .body(self.body.clone())
            .send();
        match response.map(|r| r.status()) {
            Ok(status) if status.is_success() => Ok(Some(true)),
            Ok(status) if !status.is_server_error() && status.as_u16() != 429 => Ok(Some(false)),
            _ => Ok(None),
        }
    }

    /// Run only on the callback worker, outside the broker and profile transactions.
    pub fn deliver(&self, profile: &Path, stop: &std::sync::mpsc::Receiver<()>) -> bool {
        let Ok(client) = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
        else {
            return false;
        };
        for seconds in [0, 2, 10] {
            // The broker must keep the profile locked until the receipt is recorded.
            // A shutdown interrupts backoff and never starts another HTTP attempt.
            if !matches!(
                stop.recv_timeout(Duration::from_secs(seconds)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                return false;
            }
            match self.attempt(profile, &client) {
                Ok(Some(sent)) => return sent,
                Ok(None) => continue,
                Err(_) => return false,
            }
        }
        false
    }

    pub fn record(self, profile: &Path, sent: bool) -> ResultOf<()> {
        let tx = db(profile)?;
        let current: String = tx
            .conn
            .query_row(
                "SELECT json FROM webhook_calls WHERE webhook_id=?1 AND id=?2 AND bot_id=?3",
                params![self.hook, self.delivery, self.bot],
                |row| row.get(0),
            )
            .map_err(|_| FAILED)?;
        let mut call: Value = serde_json::from_str(&current).map_err(|_| FAILED)?;
        if call["requestId"] != self.request
            || call["webhookId"] != self.hook
            || call["id"] != self.delivery
            || call["result"].is_null()
            || !call["callback"].is_null()
        {
            return Err(CONFLICT);
        }
        call["callback"] = json!(if sent { "sent" } else { "failed" });
        if tx.conn.execute("UPDATE webhook_calls SET json=?1 WHERE webhook_id=?2 AND id=?3 AND bot_id=?4 AND json=?5",
            params![call.to_string(),self.hook,self.delivery,self.bot,current]).map_err(|_|FAILED)?!=1{return Err(CONFLICT);}
        tx.commit().map_err(StateError::code)
    }
}
