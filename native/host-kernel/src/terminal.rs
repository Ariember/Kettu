//! The PTY reader has its own thread. Never park a libuv worker waiting for
//! output from an idle shell, or a few empty tabs would block every file read.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::thread::{self, Thread};

use napi::Status;
use napi::bindgen_prelude::{AsyncTask, Buffer, Either, Env, Error, Result, Task};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;

use crate::pty::{PtyEvent, PtySession, PtySize};

type Message = Either<Buffer, i32>;
// A full queue backpressures the reader, without ever waiting on the JS thread.
type Listener = ThreadsafeFunction<Message, (), Message, Status, false, true, 4>;

pub struct SpawnTask {
    file: String,
    args: Vec<String>,
    cwd: String,
    env: BTreeMap<String, String>,
    size: PtySize,
}

#[napi]
pub fn spawn_pty(
    file: String,
    args: Vec<String>,
    cwd: String,
    env: BTreeMap<String, String>,
    cols: u16,
    rows: u16,
) -> AsyncTask<SpawnTask> {
    AsyncTask::new(SpawnTask {
        file,
        args,
        cwd,
        env,
        size: PtySize { cols, rows },
    })
}

impl Task for SpawnTask {
    type Output = (PtySession, Receiver<PtyEvent>);
    type JsValue = NativePty;

    fn compute(&mut self) -> Result<Self::Output> {
        PtySession::spawn(
            std::mem::take(&mut self.file),
            std::mem::take(&mut self.args),
            std::mem::take(&mut self.cwd).into(),
            std::mem::take(&mut self.env),
            self.size,
        )
        .map_err(|error| Error::from_reason(format!("Failed to start PTY: {error}")))
    }

    fn resolve(&mut self, _env: Env, (session, events): Self::Output) -> Result<NativePty> {
        Ok(NativePty {
            session,
            events: Some(events),
            paused: Arc::default(),
            reader: None,
        })
    }
}

#[napi]
pub struct NativePty {
    session: PtySession,
    events: Option<Receiver<PtyEvent>>,
    paused: Arc<AtomicBool>,
    reader: Option<Thread>,
}

#[napi]
impl NativePty {
    #[napi(getter)]
    pub fn pid(&self) -> u32 {
        self.session.pid()
    }

    #[napi(getter)]
    pub fn pts_name(&self) -> Option<String> {
        #[cfg(unix)]
        {
            self.session.pts_name()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    #[napi(getter)]
    pub fn process(&self) -> Option<String> {
        #[cfg(unix)]
        {
            self.session.foreground_process()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    #[napi]
    pub fn listen(&mut self, callback: Listener) -> Result<()> {
        let events = self
            .events
            .take()
            .ok_or_else(|| Error::from_reason("PTY already attached"))?;
        let paused = self.paused.clone();
        let reader = thread::Builder::new()
            .name("kettu-pty-events".into())
            .spawn(move || {
                loop {
                    let event = events.recv();
                    while paused.load(Ordering::Acquire) {
                        thread::park();
                    }
                    let message = match event {
                        Ok(PtyEvent::Output(data)) => Either::A(data.into()),
                        Ok(PtyEvent::Exited(code)) => Either::B(code),
                        // A failed platform waiter cannot report a successful shell exit.
                        Err(_) => Either::B(1),
                    };
                    let exited = matches!(message, Either::B(_));
                    let status = callback.call(message, ThreadsafeFunctionCallMode::Blocking);
                    if exited || status != Status::Ok {
                        break;
                    }
                }
            })
            .map_err(|error| {
                self.kill();
                Error::from_reason(error.to_string())
            })?;
        self.reader = Some(reader.thread().clone());
        Ok(())
    }

    #[napi]
    pub fn write(&self, text: String) -> Result<()> {
        if !text.is_empty() && !self.session.write(text.into_bytes()) {
            return Err(Error::from_reason("PTY input is closed or full"));
        }
        Ok(())
    }

    #[napi]
    pub fn resize(&self, cols: u16, rows: u16) {
        self.session.resize(PtySize { cols, rows });
    }

    #[napi]
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Release);
    }

    #[napi]
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
        if let Some(reader) = &self.reader {
            reader.unpark();
        }
    }

    #[napi]
    pub fn kill(&self) {
        self.session.terminate();
        self.resume();
    }
}

impl Drop for NativePty {
    fn drop(&mut self) {
        self.kill();
    }
}
