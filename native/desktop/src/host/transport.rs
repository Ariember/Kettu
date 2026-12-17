//! Only the opt-in test client launches a process. Its command and entry point
//! are fixed, and none of the session data is passed on the command line.
use async_channel::{Receiver, Sender, bounded};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::{CommandLine, Response, VERSION};

pub(super) type Event = Result<Response, &'static str>;
const MAX_FRAME: u64 = 16 * 1024 * 1024;

pub(super) struct Connection {
    pub commands: Sender<CommandLine>,
    pub events: Receiver<Event>,
    pub exited: Receiver<()>,
}

pub(super) fn connect() -> Connection {
    let (commands, requests) = bounded(32);
    let (responses, events) = bounded(64);
    let (done, exited) = bounded(1);
    thread::spawn(move || {
        if let Err(error) = serve(requests, &responses) {
            let _ = responses.send_blocking(Err(error));
        }
        done.close();
    });
    Connection {
        commands,
        events,
        exited,
    }
}

fn read_frame(input: &mut impl BufRead, line: &mut Vec<u8>) -> Event {
    line.clear();
    let n = input
        .take(MAX_FRAME)
        .read_until(b'\n', line)
        .map_err(|_| "Test host read failed")?;
    if n == 0 {
        return Err("Test host disconnected");
    }
    if line.last() != Some(&b'\n') {
        return Err("Incomplete or oversized test host frame");
    }
    let frame: Response = serde_json::from_slice(line).map_err(|_| "Invalid test host frame")?;
    if frame.v != VERSION {
        return Err("Incompatible test host version");
    }
    Ok(frame)
}

fn write_frame(output: &mut impl Write, request: &CommandLine) -> io::Result<()> {
    serde_json::to_writer(&mut *output, request)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn serve(requests: Receiver<CommandLine>, responses: &Sender<Event>) -> Result<(), &'static str> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut node = Command::new("node");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        node.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = node
        .current_dir(root)
        .arg("native/desktop/preview/run.mjs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not start the Node test host")?;
    let mut input = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut output = child.stdin.take().expect("piped stdin");
    let pending = requests.clone();
    let tx = responses.clone();
    let reader = thread::spawn(move || {
        let mut line = Vec::new();
        loop {
            let event = read_frame(&mut input, &mut line);
            if pending.is_closed() {
                break;
            }
            let stop = event.is_err();
            if tx.send_blocking(event).is_err() || stop {
                break;
            }
        }
        pending.close();
    });
    while let Ok(request) = requests.recv_blocking() {
        if write_frame(&mut output, &request).is_err() {
            requests.close();
            let _ = responses.send_blocking(Err("Test host write failed"));
            break;
        }
    }
    // EOF asks the harness to release its temporary project and sessions.
    drop(output);
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                child.wait().map_err(|_| "Could not stop test host")?;
                break;
            }
        }
    }
    reader
        .join()
        .map_err(|_| "Test host reader stopped unexpectedly")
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
}
