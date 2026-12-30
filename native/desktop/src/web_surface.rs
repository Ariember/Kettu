//! Runs WebKit on its native event loop without sharing GPUI's process, display
//! connection or credentials. Both platforms speak web-surface/surface.h.
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

const FAILED: &str = "request_failed";
const UNAVAILABLE: &str = "agent_unavailable";
const MAX_DOCUMENT: usize = 12 * 1024 * 1024;
const MAX_PNG: usize = 6 * 1024 * 1024;
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
const BOOTSTRAP: &str = include_str!("../web-surface/bridge.js");

type Encode = fn(&str, &Value) -> Result<String, &'static str>;
type Validate = fn(&str, &str) -> Result<(), &'static str>;
type Parse<T> = fn(&str, &str, &str, &str) -> Result<T, &'static str>;

pub(crate) struct Protocol<T> {
    pub validate: Validate,
    pub parse: Parse<T>,
    pub encode: Option<Encode>,
    pub closed: fn() -> T,
    pub error: fn(&'static str) -> T,
}

struct Initial {
    title: String,
    document: String,
    token: String,
    size: (u32, u32),
    capture: bool,
}

enum Outgoing {
    Focus,
    Tell(String),
    Reload(String, String, String),
    Close,
}
enum Incoming {
    Message(String),
    Ready,
    Failure(&'static str),
    Image(Vec<u8>),
    Closed,
}

fn send_string(writer: &mut impl Write, s: &str) -> std::io::Result<()> {
    if s.len() > MAX_DOCUMENT || s.as_bytes().contains(&0) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    writer.write_all(&(s.len() as u32).to_be_bytes())?;
    writer.write_all(s.as_bytes())
}

fn send_initial(writer: &mut impl Write, init: &Initial) -> std::io::Result<()> {
    writer.write_all(&[u8::from(init.capture)])?;
    writer.write_all(&init.size.0.to_be_bytes())?;
    writer.write_all(&init.size.1.to_be_bytes())?;
    send_string(writer, &init.title)?;
    send_string(writer, &init.document)?;
    send_string(writer, if init.capture { "" } else { BOOTSTRAP })?;
    writer.flush()
}

fn send_command(writer: &mut impl Write, cmd: &Outgoing) -> std::io::Result<()> {
    match cmd {
        Outgoing::Focus => writer.write_all(&[1])?,
        Outgoing::Tell(script) => {
            writer.write_all(&[2])?;
            send_string(writer, script)?;
        }
        Outgoing::Reload(title, doc, _) => {
            writer.write_all(&[3])?;
            send_string(writer, title)?;
            send_string(writer, doc)?;
        }
        Outgoing::Close => writer.write_all(&[0])?,
    }
    writer.flush()
}

fn read_event(reader: &mut impl Read) -> Result<Incoming, &'static str> {
    let mut header = [0; 5];
    reader.read_exact(&mut header).map_err(|_| FAILED)?;
    let size = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    let valid_size = match header[0] {
        1 => (1..=2 * 1024 * 1024).contains(&size),
        2 | 5 => size == 0,
        3 => size <= 64,
        4 => (1..=MAX_PNG).contains(&size),
        _ => false,
    };
    if !valid_size {
        return Err(FAILED);
    }
    let mut payload = vec![0; size];
    reader.read_exact(&mut payload).map_err(|_| FAILED)?;
    Ok(match header[0] {
        1 => Incoming::Message(String::from_utf8(payload).map_err(|_| FAILED)?),
        2 => Incoming::Ready,
        3 => Incoming::Failure(if payload == UNAVAILABLE.as_bytes() {
            UNAVAILABLE
        } else {
            FAILED
        }),
        4 => Incoming::Image(payload),
        _ => Incoming::Closed,
    })
}

#[cfg(feature = "bundled-host")]
fn executable() -> Result<PathBuf, &'static str> {
    let exe = std::env::current_exe().map_err(|_| UNAVAILABLE)?;
    let root = exe.parent().ok_or(UNAVAILABLE)?;
    let root = if root.file_name().is_some_and(|n| n == "MacOS") {
        root.parent().ok_or(UNAVAILABLE)?.join("Resources")
    } else {
        root.to_owned()
    };
    Ok(root.join("runtime").join("kettu-web-surface"))
}

#[cfg(not(feature = "bundled-host"))]
fn executable() -> Result<PathBuf, &'static str> {
    Ok(PathBuf::from(env!("OUT_DIR")).join("kettu-web-surface"))
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

enum Work {
    Send(Outgoing),
    Received(Incoming),
    Failed,
}

fn run(
    mut command: Command,
    init: Initial,
    input: mpsc::Receiver<Work>,
    events: mpsc::SyncSender<Work>,
    mut deliver: impl FnMut(Incoming, &str) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut process = Process(
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| UNAVAILABLE)?,
    );
    let mut writer = process.0.stdin.take().ok_or(FAILED)?;
    let mut reader = process.0.stdout.take().ok_or(FAILED)?;
    // Pipe reads and writes must never wait for each other, including while
    // transferring a large document or a captured PNG.
    let (tx, rx) = mpsc::sync_channel(32);
    let errors = events.clone();
    thread::Builder::new()
        .name("surface-output".into())
        .spawn(move || {
            while let Ok(event) = read_event(&mut reader) {
                let end = matches!(
                    event,
                    Incoming::Closed | Incoming::Failure(_) | Incoming::Image(_)
                );
                if events.send(Work::Received(event)).is_err() || end {
                    return;
                }
            }
            let _ = events.send(Work::Failed);
        })
        .map_err(|_| FAILED)?;
    let mut token = init.token.clone();
    let capture = init.capture;
    thread::Builder::new()
        .name("surface-input".into())
        .spawn(move || {
            if send_initial(&mut writer, &init).is_err() {
                let _ = errors.send(Work::Failed);
                return;
            }
            drop(init);
            while let Ok(cmd) = rx.recv() {
                if send_command(&mut writer, &cmd).is_err() {
                    let _ = errors.send(Work::Failed);
                    return;
                }
                if matches!(cmd, Outgoing::Close) {
                    break;
                }
            }
        })
        .map_err(|_| FAILED)?;
    let mut timeout = Some(Instant::now() + LOAD_TIMEOUT);
    loop {
        let work = if let Some(deadline) = timeout {
            input
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| FAILED)?
        } else {
            input.recv().map_err(|_| FAILED)?
        };
        match work {
            Work::Send(Outgoing::Close) => {
                let _ = tx.try_send(Outgoing::Close);
                return Ok(());
            }
            Work::Send(cmd) => {
                if let Outgoing::Reload(_, _, replacement) = &cmd {
                    token.clone_from(replacement);
                    timeout = Some(Instant::now() + LOAD_TIMEOUT)
                }
                tx.try_send(cmd).map_err(|_| FAILED)?;
            }
            Work::Received(Incoming::Ready) => {
                if !capture {
                    timeout = None
                }
            }
            Work::Received(Incoming::Failure(reason)) => return Err(reason),
            Work::Received(event) => {
                let done = matches!(event, Incoming::Closed | Incoming::Image(_));
                deliver(event, &token)?;
                if done {
                    return Ok(());
                }
            }
            Work::Failed => return Err(FAILED),
        }
    }
}

pub(crate) struct WindowGuard {
    tx: mpsc::SyncSender<Work>,
    token: Mutex<String>,
    encode: Option<Encode>,
    validate: Validate,
}

impl std::fmt::Debug for WindowGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowGuard")
    }
}

impl WindowGuard {
    pub(crate) fn tell(&self, data: &Value) -> bool {
        let (Some(encode), Ok(token)) = (self.encode, self.token.lock()) else {
            return false;
        };
        let Ok(wire) = encode(&token, data) else {
            return false;
        };
        // Quote the wire payload before evaluating the fixed bridge call.
        let Ok(quoted) = serde_json::to_string(&wire) else {
            return false;
        };
        self.tx
            .try_send(Work::Send(Outgoing::Tell(format!(
                "window.__kettuTell({quoted})"
            ))))
            .is_ok()
    }
    pub(crate) fn focus(&self) -> bool {
        self.tx.try_send(Work::Send(Outgoing::Focus)).is_ok()
    }
    pub(crate) fn reload(
        &self,
        title: String,
        document: String,
        bridge_token: String,
    ) -> Result<(), &'static str> {
        (self.validate)(&document, &bridge_token)?;
        let mut token = self.token.lock().map_err(|_| FAILED)?;
        self.tx
            .try_send(Work::Send(Outgoing::Reload(
                title,
                document,
                bridge_token.clone(),
            )))
            .map_err(|_| FAILED)?;
        *token = bridge_token;
        Ok(())
    }
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        if let Err(mpsc::TrySendError::Full(job)) = self.tx.try_send(Work::Send(Outgoing::Close)) {
            let tx = self.tx.clone();
            let _ = thread::Builder::new()
                .name("surface-close".into())
                .spawn(move || {
                    let _ = tx.send(job);
                });
        }
    }
}

pub(crate) fn open<T: Send + 'static>(
    title: String,
    document: String,
    token: String,
    policy: Protocol<T>,
) -> Result<(WindowGuard, async_channel::Receiver<T>), &'static str> {
    (policy.validate)(&document, &token)?;
    let (tx, input) = mpsc::sync_channel(64);
    let (sender, receiver) = async_channel::bounded(128);
    let guard = WindowGuard {
        tx: tx.clone(),
        token: Mutex::new(token.clone()),
        encode: policy.encode,
        validate: policy.validate,
    };
    let init = Initial {
        title,
        document,
        token,
        size: (960, 720),
        capture: false,
    };
    thread::Builder::new()
        .name("web-surface".into())
        .spawn(move || {
            let result = executable().and_then(|path| {
                run(Command::new(path), init, input, tx, |event, token| {
                    let output = match event {
                        Incoming::Message(wire) => {
                            let Ok(message) =
                                (policy.parse)("about:blank", "about:blank", &wire, token)
                            else {
                                // Ignore unbound JavaScript messages just like WebView2.
                                return Ok(());
                            };
                            message
                        }
                        Incoming::Closed => (policy.closed)(),
                        _ => return Err(FAILED),
                    };
                    sender.try_send(output).map_err(|_| FAILED)
                })
            });
            if let Err(error) = result {
                let _ = sender.try_send((policy.error)(error));
            }
        })
        .map_err(|_| FAILED)?;
    Ok((guard, receiver))
}

pub(crate) fn capture(document: String, size: (u32, u32)) -> Result<Vec<u8>, &'static str> {
    if document.is_empty() || document.len() > MAX_DOCUMENT {
        return Err(FAILED);
    }
    let init = Initial {
        title: String::new(),
        document,
        token: String::new(),
        size,
        capture: true,
    };
    let (tx, input) = mpsc::sync_channel(8);
    let mut result = None;
    run(Command::new(executable()?), init, input, tx, |event, _| {
        if let Incoming::Image(png) = event {
            result = Some(png)
        }
        Ok(())
    })?;
    result.ok_or(FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn validate(doc: &str, token: &str) -> Result<(), &'static str> {
        if doc.is_empty() || token.is_empty() {
            Err(FAILED)
        } else {
            Ok(())
        }
    }

    fn encode(token: &str, data: &Value) -> Result<String, &'static str> {
        Ok(json!({"token":token,"data":data}).to_string())
    }

    fn policy() -> Protocol<String> {
        Protocol {
            validate,
            encode: Some(encode),
            parse: |_, _, wire, _| Ok(wire.to_string()),
            error: |error| error.to_string(),
            closed: || "closed".into(),
        }
    }

    #[test]
    fn invalid_inputs_do_not_start_a_webview() {
        assert!(matches!(
            open("Example".into(), String::new(), "a".into(), policy()),
            Err(FAILED)
        ));
        assert_eq!(capture(String::new(), (120, 120)), Err(FAILED));
        assert!(read_event(&mut [4, 255, 255, 255, 255].as_slice()).is_err());
        assert!(read_event(&mut [5, 0, 0, 0, 1, 0].as_slice()).is_err());
        assert!(read_event(&mut [1, 0, 0, 0, 2, 1].as_slice()).is_err());
        assert!(read_event(&mut [1, 0, 0, 0, 1, 255].as_slice()).is_err());
    }

    fn next_string(data: &mut &[u8]) -> String {
        let mut header = [0; 4];
        data.read_exact(&mut header).unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(header) as usize];
        data.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn captures_do_not_receive_the_interactive_bridge() {
        let init = Initial {
            title: String::new(),
            document: "<p>Preview</p>".to_owned(),
            token: String::new(),
            size: (640, 480),
            capture: true,
        };
        let mut bytes = vec![];
        send_initial(&mut bytes, &init).unwrap();
        assert_eq!(bytes[0], 1);
        let mut input = &bytes[9..];
        assert_eq!(next_string(&mut input), init.title);
        assert_eq!(next_string(&mut input), init.document);
        assert!(next_string(&mut input).is_empty());
        assert!(input.is_empty());
    }

    #[test]
    fn framed_documents_and_replies_preserve_unicode_and_rebind_after_reload() {
        let doc = format!("<p>Hello\n{}</p>", "狐".repeat(800_000));
        let init = Initial {
            title: "插件".into(),
            document: doc.clone(),
            token: "initial".into(),
            size: (960, 720),
            capture: false,
        };
        let mut bytes = vec![];
        send_initial(&mut bytes, &init).unwrap();
        assert_eq!(&bytes[..9], &[0, 0, 0, 3, 192, 0, 0, 2, 208]);
        let mut input = &bytes[9..];
        assert_eq!(next_string(&mut input), init.title);
        assert_eq!(next_string(&mut input), doc);
        assert_eq!(next_string(&mut input), BOOTSTRAP);
        assert!(input.is_empty());
        let (tx, rx) = mpsc::sync_channel(8);
        let guard = WindowGuard {
            tx,
            token: Mutex::new(init.token),
            encode: Some(encode),
            validate,
        };
        assert!(guard.focus());
        assert!(matches!(rx.recv().unwrap(), Work::Send(Outgoing::Focus)));
        assert_eq!(
            guard.reload("new".into(), "".into(), "bad".into()),
            Err(FAILED)
        );
        guard
            .reload("new".into(), "html".into(), "rebound".into())
            .unwrap();
        let Work::Send(cmd @ Outgoing::Reload(..)) = rx.recv().unwrap() else {
            panic!("reload")
        };
        bytes.clear();
        send_command(&mut bytes, &cmd).unwrap();
        assert_eq!(bytes[0], 3);
        let mut input = &bytes[1..];
        assert_eq!(next_string(&mut input), "new");
        assert_eq!(next_string(&mut input), "html");
        let data = json!({"content":"\"\n');js();//"});
        assert!(guard.tell(&data));
        let Work::Send(Outgoing::Tell(script)) = rx.recv().unwrap() else {
            panic!("tell")
        };
        let quoted = script
            .strip_prefix("window.__kettuTell(")
            .unwrap()
            .strip_suffix(')')
            .unwrap();
        let wire: String = serde_json::from_str(quoted).unwrap();
        assert_eq!(wire, encode("rebound", &data).unwrap());
        drop(guard);
        assert!(matches!(rx.recv().unwrap(), Work::Send(Outgoing::Close)));
    }

    #[test]
    fn pipes_deliver_an_interactive_message_and_close_in_order() {
        let mut helper = Command::new("node");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            helper.creation_flags(0x08000000);
        }
        helper.args(["-e",r#"
        const fs=require('node:fs');
        function read(n){const b=Buffer.alloc(n);let p=0;while(p<n){const r=fs.readSync(0,b,p,n-p,null);if(!r)process.exit(2);p+=r}return b}
        function str(){return read(read(4).readUInt32BE()).toString('utf8')}
        if(read(9)[0]!==0 || str()!=='Card'||str()!=='<html/>'||!str().includes('messageHandlers.kettu'))process.exit(3)
        process.stdout.write(Buffer.from([2,0,0,0,0,1,0,0,0,2,123,125,5,0,0,0,0]))
        "#]);
        let (tx, rx) = mpsc::sync_channel(4);
        let mut received = Vec::new();
        let init = Initial {
            title: "Card".into(),
            document: "<html/>".into(),
            token: "initial".into(),
            size: (640, 480),
            capture: false,
        };
        run(helper, init, rx, tx, |event, token| {
            assert_eq!(token, "initial");
            received.push(match event {
                Incoming::Message(s) => s,
                Incoming::Closed => "closed".to_owned(),
                _ => panic!("unexpected event"),
            });
            Ok(())
        })
        .unwrap();
        assert_eq!(received, ["{}", "closed"]);
    }
}
