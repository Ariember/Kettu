//! A turn is always driven by an installed agent. The broker owns the
//! transcript, the command channel and the lifetime of the child process.
mod acp;
pub mod attachments;
pub mod branches;
pub mod builtin;
mod codex;
pub mod mcp;
mod opencode;
mod pi;
mod stdio;

use serde_json::Value;
use std::{path::PathBuf, sync::mpsc::Receiver, time::Duration};

pub type DriverResult<T> = Result<T, &'static str>;

pub struct Turn {
    pub provider: Option<crate::desktop::providers::Launch>,
    pub agent: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub resume: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
    pub text: String,
    pub images: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    pub mcp_servers: Vec<Value>,
}

#[derive(Debug, PartialEq)]
pub enum Input {
    Steer(String),
    SteerMedia {
        text: String,
        images: Vec<PathBuf>,
        files: Vec<PathBuf>,
    },
    Message(Value),
    Cancel,
    Choice {
        request: String,
        option: String,
    },
    Timeout,
    Closed,
}

#[derive(Debug, Clone)]
pub enum Event {
    BoardUpdate(Value),
    SteerResult(bool),
    FileChanges {
        id: String,
        items: Vec<Value>,
    },
    TurnRef(String),
    Session(String),
    Text(String),
    Reasoning(String),
    Tool {
        id: String,
        title: String,
        body: String,
        status: String,
    },
    Permission {
        request: String,
        title: String,
        detail: String,
        options: Vec<Value>,
    },
    Usage(Value),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Cancelled,
}

pub trait Channel {
    fn send(&mut self, frame: Value) -> DriverResult<()>;
    fn recv(&mut self, timeout: Duration) -> DriverResult<Input>;
    fn emit(&mut self, event: Event) -> DriverResult<()>;
}

type Driver = fn(&Turn, &mut dyn Channel) -> DriverResult<Outcome>;

impl Turn {
    fn driver(&self) -> Option<Driver> {
        if codex::supports(self) {
            Some(codex::run)
        } else if pi::supports(self) {
            Some(pi::run)
        } else if acp::supports(self) {
            Some(acp::run)
        } else {
            None
        }
    }

    /// Decide ownership before persisting a prompt or launching the agent.
    pub fn supports(&self) -> bool {
        self.program.is_absolute()
            && self.cwd.is_absolute()
            && (opencode::supports(self) || self.driver().is_some())
    }

    pub fn drive(
        &self,
        controls: Receiver<Input>,
        events: impl FnMut(Event) -> DriverResult<()>,
    ) -> DriverResult<Outcome> {
        self.drive_after(None, controls, events)
    }

    pub fn drive_after(
        &self,
        previous: Option<&str>,
        controls: Receiver<Input>,
        mut events: impl FnMut(Event) -> DriverResult<()>,
    ) -> DriverResult<Outcome> {
        if !self.program.is_absolute() || !self.cwd.is_absolute() {
            return Err("invalid_request");
        }
        // All errors after ownership transfer belong to this turn, even if
        // the child fails before reporting its session identifier.
        let result = if let Some(reference) = previous
            && pi::supports(self)
        {
            stdio::drive(self, controls, &mut events, |turn, channel| {
                branches::navigate(turn, channel, reference)?;
                pi::run(turn, channel)
            })
        } else if let Some(reference) = previous {
            if !codex::supports(self) || self.resume.is_none() {
                return Err("operation_restricted");
            }
            stdio::drive(self, controls, &mut events, |turn, channel| {
                codex::run_after(turn, channel, Some(reference))
            })
        } else if opencode::supports(self) {
            opencode::drive(self, controls, &mut events)
        } else {
            let run = self.driver().ok_or("unsupported_agent")?;
            stdio::drive(self, controls, &mut events, run)
        };
        result.map_err(|error| match error {
            "needs_host" => "agent_unavailable",
            other => other,
        })
    }
}
