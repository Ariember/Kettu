//! Consume Servo's typed network events in the renderer. Nothing listens on
//! a TCP port or accepts debugger commands.
use crossbeam_channel::{Receiver, Select, Sender, bounded};
pub use devtools_traits::NetworkEvent;
use devtools_traits::{ChromeToDevtoolsControlMsg as Chrome, DevtoolsControlMsg as Message};
use profile_traits::mem::ProcessReports;
use std::cell::Cell;

thread_local! {
    static SENDER: Cell<Option<Sender<Message>>> = const { Cell::new(None) };
}

pub struct Inbox(Receiver<Message>);

impl Inbox {
    /// Attach the receiver on the thread that will build this tab's Servo.
    pub fn install() -> Self {
        let (tx, rx) = bounded(256);
        SENDER.set(Some(tx));
        Self(rx)
    }

    pub fn register<'a>(&'a self, wait: &mut Select<'a>) {
        wait.recv(&self.0);
    }

    /// Read only events already in the queue. Keep a finite receive budget
    /// even if a page is producing a continuous stream of script messages.
    pub fn drain(&self, mut event: impl FnMut(String, NetworkEvent)) {
        for message in self.0.try_iter().take(self.0.len()) {
            match message {
                Message::FromChrome(Chrome::NetworkEvent(id, data)) => event(id.to_string(), data),
                Message::FromChrome(Chrome::CollectMemoryReport(reply)) => {
                    let _ = reply.0.send(ProcessReports::new(Vec::new()));
                }
                _ => {}
            }
        }
    }
}

/// Called by ServoBuilder only for a networked tab. No socket is created.
pub fn start_server<E, P>(_: E, _: P) -> Sender<Message> {
    SENDER
        .take()
        .expect("Install the event inbox before building a Servo tab")
}
