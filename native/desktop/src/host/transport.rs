//! Only opt-in clients start a child process. Project paths, agent choices and
//! prompts travel on the private pipe, never on the command line.
use async_channel::{Receiver, Sender, bounded};
use std::{
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::{CommandLine, Response, VERSION};

pub(super) type Event = Result<Response, &'static str>;
const MAX_FRAME: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Target {
    Test,
    Live { zh: bool },
}

impl Target {
    fn command(self) -> Command {
        let mut node = Command::new("node");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            node.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        node.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        match self {
            Self::Test => {
                node.arg("native/desktop/preview/run.mjs");
            }
            Self::Live { zh } => {
                node.arg("native/desktop/preview/run-live.mjs")
                    .arg(if zh { "zh-CN" } else { "en" })
                    .stderr(Stdio::null());
            }
        }
        node
    }

    fn shutdown_timeout(self) -> Duration {
        // The persistent host must also flush its thread store and stop real agents.
        Duration::from_secs(match self {
            Self::Test => 3,
            Self::Live { .. } => 10,
        })
    }
}

pub(super) struct Connection {
    pub commands: Sender<CommandLine>,
    pub events: Receiver<Event>,
    pub exited: Receiver<()>,
}

impl Connection {
    pub fn close(&self) {
        self.commands.close();
        // Release a reader waiting for space even if the UI has stopped draining events.
        self.events.close();
    }
}

pub(super) fn connect(target: Target) -> Connection {
    connect_command(target, target.command())
}

#[cfg(feature = "visual-tests")]
pub(super) fn isolated(profile: &Path, zh: bool) -> Connection {
    let target = Target::Live { zh };
    let mut node = target.command();
    node.env("KETTU_GPUI_DATA_DIR", profile);
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            node.env_remove(key);
        }
    }
    connect_command(target, node)
}

fn connect_command(target: Target, command: Command) -> Connection {
    let (commands, requests) = bounded(32);
    let (responses, events) = bounded(64);
    let (done, exited) = bounded(1);
    thread::spawn(move || {
        if let Err(error) = serve(target, command, &requests, &responses) {
            fail(&requests, &responses, error);
        }
        done.close();
    });
    Connection {
        commands,
        events,
        exited,
    }
}

// A broken pipe can wake both threads. Only the first failure is actionable.
// A user-initiated close must not turn the resulting EOF into a second error.
fn fail(requests: &Receiver<CommandLine>, responses: &Sender<Event>, reason: &'static str) {
    if requests.close() {
        let _ = responses.send_blocking(Err(reason));
    }
}

fn read_frame(input: &mut impl BufRead, line: &mut Vec<u8>) -> Event {
    line.clear();
    let n = input
        .take(MAX_FRAME)
        .read_until(b'\n', line)
        .map_err(|_| "Agent host read failed")?;
    if n == 0 {
        return Err("Agent host disconnected");
    }
    if line.last() != Some(&b'\n') {
        return Err("Incomplete or oversized agent host frame");
    }
    let frame: Response = serde_json::from_slice(line).map_err(|_| "Invalid agent host frame")?;
    if frame.v != VERSION {
        return Err("Incompatible agent host version");
    }
    Ok(frame)
}

fn write_frame(output: &mut impl Write, request: &CommandLine) -> io::Result<()> {
    serde_json::to_writer(&mut *output, request)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn serve(
    target: Target,
    mut command: Command,
    requests: &Receiver<CommandLine>,
    responses: &Sender<Event>,
) -> Result<(), &'static str> {
    let mut child = command
        .spawn()
        .map_err(|_| "Could not start the Node agent host")?;
    let mut input = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut output = BufWriter::new(child.stdin.take().expect("piped stdin"));
    let pending = requests.clone();
    let tx = responses.clone();
    let reader = thread::spawn(move || {
        let mut line = Vec::new();
        while !pending.is_closed() {
            match read_frame(&mut input, &mut line) {
                Ok(frame) => {
                    if tx.send_blocking(Ok(frame)).is_err() {
                        pending.close();
                        break;
                    }
                }
                Err(error) => {
                    fail(&pending, &tx, error);
                    break;
                }
            }
        }
    });
    while let Ok(request) = requests.recv_blocking() {
        // Closing a channel leaves queued commands readable. Never send these
        // into a session after closing or on a partially failed connection.
        if requests.is_closed() {
            break;
        }
        if write_frame(&mut output, &request).is_err() {
            fail(requests, responses, "Agent host write failed");
            break;
        }
    }
    // Each frame has already flushed. Drop unsent bytes on write failure
    // instead of letting BufWriter retry during drop.
    drop(output.into_parts());
    let end = Instant::now() + target.shutdown_timeout();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                child.wait().map_err(|_| "Could not stop agent host")?;
                break;
            }
        }
    }
    reader
        .join()
        .map_err(|_| "Agent host reader stopped unexpectedly")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{Request, Update};

    #[test]
    fn requires_the_protocol_version_and_a_complete_frame() {
        let mut input =
            &b"{\"v\":1,\"op\":\"ready\"}\n{\"v\":2,\"op\":\"ready\"}\n{\"v\":1,\"op\":\"ready\"}"
                [..];
        let mut buf = Vec::new();
        assert!(matches!(
            read_frame(&mut input, &mut buf).unwrap().update,
            Update::Ready
        ));
        assert!(read_frame(&mut input, &mut buf).is_err());
        assert!(read_frame(&mut input, &mut buf).is_err());
    }

    #[test]
    fn prompt_newlines_cannot_form_commands() {
        let mut buf = Vec::new();
        let text = "hello\n{\"op\":\"cancel\"}\n你好";
        write_frame(
            &mut buf,
            &CommandLine {
                v: VERSION,
                id: 3,
                request: Request::Prompt { text: text.into() },
            },
        )
        .unwrap();
        assert_eq!(buf.iter().filter(|&&c| c == b'\n').count(), 1);
        let data = serde_json::from_slice::<serde_json::Value>(&buf).unwrap();
        assert_eq!(
            data,
            serde_json::json!({"v":1,"op":"prompt","id":3,"text":text})
        );
    }

    #[test]
    fn only_live_launches_the_real_host_with_a_known_locale() {
        for (target, args) in [
            (Target::Test, vec!["native/desktop/preview/run.mjs"]),
            (
                Target::Live { zh: true },
                vec!["native/desktop/preview/run-live.mjs", "zh-CN"],
            ),
            (
                Target::Live { zh: false },
                vec!["native/desktop/preview/run-live.mjs", "en"],
            ),
        ] {
            let command = target.command();
            assert_eq!(command.get_program(), "node");
            assert_eq!(command.get_args().collect::<Vec<_>>(), args);
        }
    }

    #[test]
    fn a_broken_pipe_reports_once_and_a_normal_close_reports_nothing() {
        let (commands, requests) = bounded(1);
        let (responses, events) = bounded(2);
        fail(&requests, &responses, "read");
        fail(&requests, &responses, "write");
        assert!(commands.is_closed());
        assert!(matches!(events.try_recv(), Ok(Err("read"))));
        assert!(events.is_empty());
        let (commands, requests) = bounded(1);
        commands.close();
        fail(&requests, &responses, "eof");
        assert!(events.is_empty());
    }
}
