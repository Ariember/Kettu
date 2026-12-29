//! One mailbox per tab. Page startup, script waits and image encoding stay off GPUI.
mod capture;
mod cdp;
#[cfg(test)]
mod tests;

use crate::{
    host::CommandLine,
    inline_surface::Surface,
    servo_protocol::{Command, Event},
    servo_surface::Page,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

const CDP_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_REPLY: usize = 6 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Closed,
    Denied,
    Invalid,
    Navigation,
    Stale,
    Timeout,
    Unavailable,
}

impl Failure {
    fn code(self) -> &'static str {
        match self {
            Self::Closed | Self::Unavailable => "unavailable",
            Self::Denied => "not_allowed",
            Self::Invalid => "invalid",
            Self::Navigation => "navigation_failed",
            Self::Stale => "stale_ref",
            Self::Timeout => "timeout",
        }
    }
}

type Result<T> = std::result::Result<T, Failure>;

enum Incoming {
    Host(Value),
    Page(Event),
    Stop,
}

struct Inbox {
    tx: SyncSender<Incoming>,
    stopped: AtomicBool,
    overflow: AtomicBool,
}

impl Inbox {
    fn post(&self, message: Incoming) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        if self.tx.try_send(message).is_err() {
            // Never keep acting on a tab whose commands or events have been lost.
            self.overflow.store(true, Ordering::Release);
            return false;
        }
        true
    }

    fn check(&self) -> Result<()> {
        if self.stopped.load(Ordering::Acquire) || self.overflow.load(Ordering::Acquire) {
            return Err(Failure::Closed);
        }
        Ok(())
    }
}

pub(super) struct Tab {
    pub(super) surface: Surface,
    inbox: Arc<Inbox>,
}

impl Tab {
    pub(super) fn open(
        host: async_channel::WeakSender<CommandLine>,
        row: usize,
        generation: u64,
        data: &Value,
    ) -> Option<Self> {
        let seq = data["seq"].as_u64().filter(|n| *n != 0)?;
        let private = data["private"] == true;
        let (tx, rx) = mpsc::sync_channel(256);
        let inbox = Arc::new(Inbox {
            tx,
            stopped: AtomicBool::new(false),
            overflow: AtomicBool::new(false),
        });
        let surface = Surface::default();
        let tab = Self {
            surface: surface.clone(),
            inbox: inbox.clone(),
        };
        let endpoint = Endpoint {
            host,
            row,
            generation,
        };
        let worker = endpoint.clone();
        let started = thread::Builder::new()
            .name("browser-tab".into())
            .spawn(move || {
                let events = inbox.clone();
                let page = Page::browser(surface, move |event| {
                    events.post(Incoming::Page(event));
                });
                if let Ok(page) = page {
                    page.set_enabled(private);
                    let mut session = Session {
                        page,
                        endpoint: worker.clone(),
                        inbox: inbox.clone(),
                        rx,
                        opening: Some(seq),
                        shared: false,
                        agent: false,
                        watching: false,
                        navigation: None,
                        origin: None,
                        url: String::new(),
                        loading: false,
                        document: 0,
                        next_id: 0,
                        scope: format!("__kettu_{:016x}", fastrand::u64(..)),
                    };
                    session.run();
                }
                if !inbox.stopped.load(Ordering::Acquire) {
                    worker.failed();
                }
            });
        if started.is_err() {
            if let Some(host) = endpoint.host.upgrade() {
                let _ = host.try_send(endpoint.frame(json!({"seq":seq, "error":"unavailable"})));
            }
            return None;
        }
        Some(tab)
    }

    pub(super) fn send(&self, data: Value) -> bool {
        self.inbox.post(Incoming::Host(data))
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.inbox.stopped.store(true, Ordering::Release);
        // A full inbox already wakes the worker. It checks stopped before the next command.
        let _ = self.inbox.tx.try_send(Incoming::Stop);
    }
}

#[derive(Clone)]
struct Endpoint {
    host: async_channel::WeakSender<CommandLine>,
    row: usize,
    generation: u64,
}

impl Endpoint {
    fn frame(&self, mut data: Value) -> CommandLine {
        data["action"] = json!("builtinReply");
        data["generation"] = json!(self.generation);
        CommandLine::browser_reply(self.row, data)
    }

    fn reply(&self, data: Value) -> Result<()> {
        self.host
            .upgrade()
            .ok_or(Failure::Closed)?
            .send_blocking(self.frame(data))
            .map_err(|_| Failure::Closed)
    }

    fn failed(&self) {
        // The host retires this generation and rejects all outstanding sequences.
        let _ = self.reply(json!({"seq":0, "error":"unavailable"}));
    }
}

struct Session {
    page: Page,
    endpoint: Endpoint,
    inbox: Arc<Inbox>,
    rx: Receiver<Incoming>,
    opening: Option<u64>,
    shared: bool,
    agent: bool,
    watching: bool,
    navigation: Option<u64>,
    origin: Option<String>,
    url: String,
    loading: bool,
    document: u64,
    next_id: u64,
    scope: String,
}

fn origin(url: &str) -> Option<String> {
    if url.len() > 8192 {
        return None;
    }
    let url = url::Url::parse(url).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.origin().ascii_serialization())
}

fn request_event(id: &str, document: u64, url: String, method: String) -> Option<Value> {
    origin(&url)?;
    Some(json!({
        "requestId":id, "loaderId":document.to_string(), "frameId":"main",
        "request":{"url":url, "method":method}
    }))
}

impl Session {
    fn run(&mut self) {
        while let Ok(message) = self.rx.recv() {
            if self.inbox.check().is_err() || self.process(message).is_err() {
                break;
            }
        }
    }

    fn process(&mut self, message: Incoming) -> Result<()> {
        match message {
            Incoming::Stop => Err(Failure::Closed),
            Incoming::Page(event) => self.event(event),
            Incoming::Host(data) if data["op"] == "ownership" => self.ownership(&data),
            Incoming::Host(data) => {
                let seq = data["seq"]
                    .as_u64()
                    .filter(|n| *n != 0)
                    .ok_or(Failure::Closed)?;
                let result = if self.opening.is_some() {
                    Err(Failure::Unavailable)
                } else if data["op"] == "cdp" {
                    self.cdp(&data, Instant::now() + CDP_TIMEOUT).map(Some)
                } else {
                    self.navigate(seq, &data).map(|_| None)
                };
                match result {
                    Ok(None) => Ok(()), // A navigation completes on Location.
                    Ok(Some(value)) => {
                        if serde_json::to_vec(&value).is_ok_and(|v| v.len() <= MAX_REPLY) {
                            let mut reply = json!({"seq":seq});
                            reply["value"] = value;
                            self.endpoint.reply(reply)
                        } else {
                            self.endpoint.reply(json!({"seq":seq, "error":"invalid"}))
                        }
                    }
                    Err(Failure::Closed) => Err(Failure::Closed),
                    Err(error) => self
                        .endpoint
                        .reply(json!({"seq":seq, "error":error.code()})),
                }
            }
        }
    }

    fn send(&self, command: Command) -> Result<()> {
        self.inbox.check()?;
        self.page.send(command).then_some(()).ok_or(Failure::Closed)
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn ownership(&mut self, data: &Value) -> Result<()> {
        self.shared = data["shared"] == true;
        let agent = self.shared && data["agent"] == true;
        self.page.set_enabled(!agent);
        if self.agent != agent {
            self.agent = agent;
            self.send(Command::Focus(agent))?;
        }
        if !self.shared && self.watching {
            self.watching = false;
            self.send(Command::Watch(false))?;
        }
        Ok(())
    }

    fn emit(&self, method: &str, value: Value) -> Result<()> {
        if self.shared && self.watching {
            self.endpoint
                .reply(json!({"method":method, "value":value}))?;
        }
        Ok(())
    }

    fn frame(&self, url: &str) -> Value {
        json!({"id":"main", "loaderId":self.document.to_string(), "url":url})
    }

    fn start_load(&mut self, url: &str) -> Result<()> {
        self.loading = true;
        self.document += 1;
        self.emit("Page.frameStartedLoading", json!({"frameId":"main"}))?;
        self.emit("Page.frameNavigated", json!({"frame":self.frame(url)}))
    }

    fn navigate(&mut self, seq: u64, data: &Value) -> Result<()> {
        if self.navigation.is_some() {
            return Err(Failure::Unavailable);
        }
        let url = data["url"].as_str().unwrap_or_default();
        let command = match data["op"].as_str() {
            Some("navigate") => {
                self.origin = Some(origin(url).ok_or(Failure::Denied)?);
                Command::Navigate {
                    seq,
                    url: url.to_owned(),
                }
            }
            Some("back") if self.origin.is_some() => Command::Back(seq),
            Some("forward") if self.origin.is_some() => Command::Forward(seq),
            Some("reload") if self.origin.is_some() => Command::Reload(seq),
            _ => return Err(Failure::Navigation),
        };
        self.navigation = Some(seq);
        self.send(command)?;
        self.start_load(url)
    }

    fn location(&mut self, event: Event) -> Result<()> {
        let Event::Location {
            completed,
            url,
            title,
            back,
            forward,
            loading,
            error,
        } = event
        else {
            unreachable!();
        };
        if completed.is_some() && completed != self.navigation {
            return Err(Failure::Closed);
        }
        if self.navigation.is_some() && completed.is_none() && !loading {
            // An update already in the pipe cannot satisfy the next navigation.
            return Ok(());
        }
        // The initial empty document is never a history destination or an agent target.
        if url == "about:blank" && !error && self.url.is_empty() {
            return Ok(());
        }
        if error {
            self.origin = origin(&url).or_else(|| origin(&self.url));
            self.loading = false;
            self.emit("Page.frameStoppedLoading", json!({"frameId":"main"}))?;
            return self.endpoint.reply(json!({
                "seq":self.navigation.take().unwrap_or(0), "blocked":true,
                "loading":false, "error":"navigation_failed"
            }));
        }
        if self.origin.is_none() || origin(&url) != self.origin {
            if loading && self.navigation.is_some() && url == self.url {
                return Ok(());
            }
            // Servo must block an unapproved origin before commit. A mismatched
            // commit here means we can no longer safely control this renderer.
            return Err(Failure::Closed);
        }
        if !self.loading && (loading || url != self.url) {
            self.start_load(&url)?;
        }
        self.url = url;
        let mut state = json!({
            "url":self.url, "title":title.chars().take(512).collect::<String>(),
            "canGoBack":back, "canGoForward":forward, "loading":loading
        });
        if completed.is_some() || (!loading && self.loading) {
            self.loading = false;
            self.emit("Page.frameStoppedLoading", json!({"frameId":"main"}))?;
            if let Some(seq) = self.navigation.take() {
                state["seq"] = json!(seq);
            }
        }
        self.endpoint.reply(state)
    }

    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Ready => {
                if let Some(seq) = self.opening.take() {
                    self.endpoint.reply(json!({"seq":seq}))?;
                }
            }
            event @ Event::Location { .. } => self.location(event)?,
            Event::Console { level, text } if self.watching => {
                let kind = match level.as_str() {
                    "warn" | "warning" => "warning",
                    "error" => "error",
                    "info" => "info",
                    "debug" => "debug",
                    _ => "log",
                };
                self.emit("Runtime.consoleAPICalled", json!({
                    "type":kind, "args":[{"type":"string", "value":text.chars().take(8192).collect::<String>()}],
                    "stackTrace":{"callFrames":[{"url":self.url}]}
                }))?;
            }
            Event::Request {
                id,
                url,
                method,
                kind,
            } if self.watching => {
                if let Some(mut request) =
                    request_event(&id.to_string(), self.document, url, method)
                {
                    request["type"] = Value::String(kind);
                    self.emit("Network.requestWillBeSent", request)?;
                }
            }
            Event::Response { id, status } if self.watching => {
                self.emit(
                    "Network.responseReceived",
                    json!({
                        "requestId":id.to_string(), "frameId":"main", "response":{"status":status}
                    }),
                )?;
            }
            Event::RequestDone { id, bytes } if self.watching => {
                self.emit(
                    "Network.loadingFinished",
                    json!({
                        "requestId":id.to_string(), "encodedDataLength":bytes
                    }),
                )?;
            }
            Event::RequestFailed { id } if self.watching => {
                self.emit("Network.loadingFailed", json!({"requestId":id.to_string()}))?;
            }
            Event::Closed | Event::Error(_) => return Err(Failure::Closed),
            _ => {}
        }
        Ok(())
    }

    // A tab has one tool call in flight. Keep consuming lifecycle and ownership
    // changes while awaiting its renderer, including while polling a JS promise.
    fn wait(&mut self, id: u64, deadline: Instant) -> Result<Event> {
        let document = self.document;
        loop {
            self.inbox.check()?;
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or(Failure::Timeout)?;
            let message = self.rx.recv_timeout(left).map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => Failure::Timeout,
                mpsc::RecvTimeoutError::Disconnected => Failure::Closed,
            })?;
            self.inbox.check()?;
            match message {
                Incoming::Page(
                    event @ (Event::Evaluated { id: n, .. } | Event::Screenshot { id: n, .. }),
                ) if n == id => return Ok(event),
                Incoming::Host(data) if data["op"] != "ownership" => {
                    self.endpoint
                        .reply(json!({"seq":data["seq"], "error":"unavailable"}))?;
                }
                other => self.process(other)?,
            }
            if !self.watching || !self.agent {
                return Err(Failure::Denied);
            }
            if self.document != document {
                return Err(Failure::Stale);
            }
        }
    }

    fn evaluate(&mut self, script: String, deadline: Instant) -> Result<Value> {
        let id = self.id();
        self.send(Command::Evaluate { id, script })?;
        match self.wait(id, deadline)? {
            Event::Evaluated { value, .. } => value.map_err(|_| Failure::Invalid),
            _ => Err(Failure::Closed),
        }
    }
}
