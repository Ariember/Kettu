use super::{Command, Content, Event, FAILED, Page, STARTUP, Surface};
use crate::servo_protocol::Shell;
use async_channel::Receiver;
use serde_json::Value;
use std::sync::{Mutex, mpsc};

type Encode = fn(&str, &Value) -> Result<String, &'static str>;
type Parse<T> = fn(&str, &str, &str, &str) -> Result<T, &'static str>;

pub(crate) struct Protocol<T> {
    pub shell: Shell,
    pub validate: fn(&str, &str) -> Result<(), &'static str>,
    pub parse: Parse<T>,
    pub encode: Option<Encode>,
    pub closed: fn() -> T,
    pub error: fn(&'static str) -> T,
    pub terminal: fn(&T) -> bool,
    pub capacity: usize,
}

pub(crate) struct WindowGuard {
    pub(super) page: Page,
    surface: Surface,
    token: String,
    encode: Option<Encode>,
}

impl std::fmt::Debug for WindowGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowGuard").finish_non_exhaustive()
    }
}

impl WindowGuard {
    pub(crate) fn open<T: Send + 'static>(
        protocol: &'static Protocol<T>,
        document: String,
        token: String,
        surface: Surface,
    ) -> Result<(Self, Receiver<T>), &'static str> {
        (protocol.validate)(&document, &token)?;
        let expected = token.clone();
        let shell = protocol.shell;
        // Reserve a final slot so a flooded receiver always sees a failure.
        let (tx, rx) = async_channel::bounded(protocol.capacity + 1);
        let page = Page::start(
            Some(surface.clone()),
            Content::Offline { shell, document },
            (920, 720),
            move |event| {
                if tx.is_closed() {
                    return false;
                }
                let message = match event {
                    Event::Message { source, wire } => {
                        match (protocol.parse)(&source, shell.url(), &wire, &expected) {
                            Ok(value) => value,
                            Err(code) => (protocol.error)(code),
                        }
                    }
                    Event::Error(code) => (protocol.error)(match code.as_str() {
                        "agent_unavailable" => super::UNAVAILABLE,
                        "operation_restricted" => "operation_restricted",
                        _ => FAILED,
                    }),
                    Event::Closed => (protocol.closed)(),
                    _ => return true,
                };
                let terminal = (protocol.terminal)(&message);
                if !terminal && tx.len() >= protocol.capacity {
                    let _ = tx.try_send((protocol.error)(FAILED));
                    tx.close();
                    return false;
                }
                if tx.try_send(message).is_err() || terminal {
                    tx.close();
                    return false;
                }
                true
            },
        )?;
        Ok((
            Self {
                page,
                surface,
                token,
                encode: protocol.encode,
            },
            rx,
        ))
    }

    pub(crate) fn surface(&self) -> Surface {
        self.surface.clone()
    }

    pub(crate) fn focus(&self) {
        self.surface.focus();
    }

    pub(crate) fn tell(&self, data: &Value) -> bool {
        self.encode
            .and_then(|encode| encode(&self.token, data).ok())
            .is_some_and(|wire| self.page.send(Command::Tell(wire)))
    }

    pub(crate) fn set_zoom(&self, percent: u16) -> bool {
        self.page.send(Command::Zoom(percent.clamp(25, 500)))
    }

    #[cfg(test)]
    pub(crate) fn show_offscreen(&self) -> bool {
        self.page.send(Command::Visible(true))
    }

    #[cfg(test)]
    pub(crate) fn request_stop(&self) {
        self.page.control.stop();
    }

    #[cfg(test)]
    pub(crate) fn completion(&self) -> Receiver<()> {
        self.page.control.done.clone()
    }

    #[cfg(test)]
    pub(crate) fn wait_closed(&self, timeout: std::time::Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        while !self.page.control.done.is_closed() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.page.control.done.is_closed()
    }
}

pub(crate) fn capture(document: String, size: (u32, u32)) -> Result<Vec<u8>, &'static str> {
    // Thumbnail jobs run on background workers. Limit their GPU and memory
    // footprint independently of the number of open interactive documents.
    static CAPTURE: Mutex<()> = Mutex::new(());
    let _slot = CAPTURE.lock().map_err(|_| FAILED)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let _page = Page::start(
        None,
        Content::Offline {
            shell: Shell::Capture,
            document,
        },
        size,
        move |event| {
            let result = match event {
                Event::Screenshot { id: 0, png } => Ok(png),
                Event::Error(code) if code == super::UNAVAILABLE => Err(super::UNAVAILABLE),
                Event::Error(_) | Event::Closed => Err(FAILED),
                _ => return true,
            };
            let _ = tx.try_send(result);
            false
        },
    )?;
    rx.recv_timeout(STARTUP).map_err(|_| FAILED)?
}
