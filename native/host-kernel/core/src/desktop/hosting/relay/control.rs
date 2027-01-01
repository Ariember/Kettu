//! One host control socket and its in-flight device upgrades. The supervisor
//! owns the grant, reconnect policy and lifetime of accepted Noise sessions.

mod identity;
#[cfg(test)]
mod tests;
mod tls;

use std::sync::Arc;
use std::time::Duration;

use crate::desktop::account::SecretBytes;
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use rustls::ClientConfig;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub(super) use identity::{Identity, identity};

const TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(30);
const MAX_PENDING: usize = 16;

pub(super) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type ResultOf<T> = Result<T, &'static str>;
type Tokens = watch::Receiver<Arc<SecretBytes>>;

pub(super) enum Event {
    Ready,
    Rtt(u64),
    Accepted(Box<Socket>),
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Reply {
    Challenge { nonce: String },
    Ready,
    Incoming { token: String },
    Replaced,
    Drain,
}

fn valid_nonce(value: &str) -> bool {
    (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn refusal(code: u16) -> &'static str {
    match code {
        1009 => "too_big",
        4400 => "malformed",
        4401 => "unauthorized",
        4403 => "forbidden",
        4404 => "offline",
        4408 => "timeout",
        4409 => "replaced",
        4429 => "too_many",
        _ => "closed",
    }
}

async fn open(url: &str, tls: &Arc<ClientConfig>) -> ResultOf<Socket> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(u16::MAX as usize))
        .max_frame_size(Some(u16::MAX as usize));
    // A single upgrade only. Never follow redirects with an accept token.
    let connect = connect_async_tls_with_config(
        url,
        Some(config),
        true,
        Some(Connector::Rustls(tls.clone())),
    );
    timeout(TIMEOUT, connect)
        .await
        .map_err(|_| "no_answer")?
        .map(|(socket, _)| socket)
        .map_err(|_| "unreachable")
}

async fn next(socket: &mut Socket) -> ResultOf<Option<Reply>> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) if text == "pong" => return Ok(None),
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|_| "malformed");
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Close(Some(frame)))) => return Err(refusal(frame.code.into())),
            Some(Ok(Message::Binary(_))) => return Err("malformed"),
            _ => return Err("closed"),
        }
    }
}

async fn send(socket: &mut Socket, message: Message) -> ResultOf<()> {
    timeout(TIMEOUT, socket.send(message))
        .await
        .map_err(|_| "no_answer")?
        .map_err(|_| "closed")
}

pub(super) async fn run(
    region: &super::grant::Region,
    identity: &Identity,
    token: Tokens,
    events: mpsc::Sender<Event>,
    measure: watch::Receiver<u64>,
) -> ResultOf<()> {
    let origin = region.origin.as_str();
    let host = origin.strip_prefix("https://").ok_or("unreachable")?;
    let url = format!("wss://{host}/v1/hosts/{}", identity.id);
    drive(origin, &url, region.pin, identity, token, events, measure).await
}

async fn drive(
    origin: &str,
    url: &str,
    pin: Option<[u8; 32]>,
    identity: &Identity,
    mut token: Tokens,
    events: mpsc::Sender<Event>,
    mut measure: watch::Receiver<u64>,
) -> ResultOf<()> {
    let tls = tls::config(origin, pin)?;
    let mut socket = open(url, &tls).await?;
    timeout(TIMEOUT, async {
        let Some(Reply::Challenge { nonce }) = next(&mut socket).await? else {
            return Err("malformed");
        };
        if !valid_nonce(&nonce) {
            return Err("malformed");
        }
        token.has_changed().map_err(|_| "closed")?;
        let sign_in = identity.sign_in(
            origin,
            &nonce,
            token
                .borrow_and_update()
                .as_str()
                .map_err(|_| "unauthorized")?,
        );
        send(&mut socket, Message::text(sign_in)).await?;
        match next(&mut socket).await? {
            Some(Reply::Ready) => Ok(()),
            _ => Err("malformed"),
        }
    })
    .await
    .map_err(|_| "no_answer")??;
    events.send(Event::Ready).await.map_err(|_| "closed")?;
    let mut pending = FuturesUnordered::new();
    let mut ping = None;
    let mut deadline = Instant::now();
    loop {
        tokio::select! {
            // A grant may have rotated between sign-in and ready. Renew it
            // before the first ping without dropping any joined devices.
            biased;
            _ = events.closed() => return Err("closed"),
            changed = token.changed() => {
                changed.map_err(|_| "closed")?;
                let update = {
                    let grant = token.borrow_and_update();
                    let text = grant.as_str().map_err(|_| "unauthorized")?;
                    serde_json::json!({"type":"token","token":text}).to_string()
                };
                send(&mut socket, Message::text(update)).await?;
            }
            _ = sleep_until(deadline) => {
                if ping.is_some() {
                    return Err("no_answer");
                }
                let now = Instant::now();
                send(&mut socket, Message::text("ping")).await?;
                ping = Some(now);
                deadline = now + TIMEOUT;
            }
            changed = measure.changed() => {
                changed.map_err(|_| "closed")?;
                if ping.is_none() {
                    deadline = Instant::now();
                }
            }
            next = pending.next(), if !pending.is_empty() => {
                // A peer can withdraw while its upgrade is in flight. This
                // must not retire the host or disconnect other paired peers.
                if let Some(Ok(device)) = next {
                    events.send(Event::Accepted(Box::new(device))).await.map_err(|_| "closed")?;
                }
            }
            message = next(&mut socket) => match message? {
                None => {
                    if let Some(start) = ping.take() {
                        let rtt = start.elapsed().as_millis() as u64;
                        events.send(Event::Rtt(rtt)).await.map_err(|_| "closed")?;
                        deadline = start + PING_INTERVAL;
                    }
                }
                Some(Reply::Incoming { token }) if valid_nonce(&token) => {
                    if pending.len() < MAX_PENDING {
                        let tls = &tls;
                        pending.push(async move { open(&format!("{url}/accept/{token}"), tls).await });
                    }
                }
                Some(Reply::Replaced) => return Err("replaced"),
                Some(Reply::Drain) => return Err("drain"),
                Some(Reply::Ready) => {}
                _ => return Err("malformed"),
            }
        }
    }
}
