//! The workbench handles only surfaces and typed commands. Starting, reading,
//! writing, timing out and reaping the renderer all happen off the GPUI thread.
mod document;
mod window;

pub(crate) use document::{Protocol, WindowGuard, capture};

use crate::{
    inline_surface::{Binding, Surface},
    servo_protocol::{Command, Content, Event},
};
use std::{
    io::{BufReader, BufWriter},
    path::PathBuf,
    process::{Child, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const FAILED: &str = "request_failed";
const UNAVAILABLE: &str = "agent_unavailable";
pub(crate) const STARTUP: Duration = Duration::from_secs(30);

fn executable() -> Result<PathBuf, &'static str> {
    #[cfg(feature = "bundled-host")]
    let dir = crate::host::bundled_runtime_dir(
        std::env::current_exe()
            .map_err(|_| UNAVAILABLE)?
            .parent()
            .ok_or(UNAVAILABLE)?,
    )
    .ok_or(UNAVAILABLE)?
    .join("servo");
    #[cfg(not(feature = "bundled-host"))]
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../servo/target")
        .join(if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        });
    #[cfg(all(windows, not(feature = "bundled-host")))]
    {
        let id = std::fs::read_to_string(dir.join("kettu-servo.image")).map_err(|_| UNAVAILABLE)?;
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UNAVAILABLE);
        }
        Ok(dir.join(format!("kettu-servo-{id}.exe")))
    }
    #[cfg(any(not(windows), feature = "bundled-host"))]
    Ok(dir.join(format!("kettu-servo{}", std::env::consts::EXE_SUFFIX)))
}

struct Process(Child);

impl Process {
    fn spawn() -> Result<(Self, tempfile::TempDir), &'static str> {
        let exe = executable()?;
        let profile = tempfile::Builder::new()
            .prefix("kettu-servo-")
            .tempdir()
            .map_err(|_| FAILED)?;
        let mut child = std::process::Command::new(&exe);
        // In particular do not inherit agent secrets, debugging switches, proxy
        // credentials or plugin search paths from the local service environment.
        child.env_clear().current_dir(profile.path());
        for name in [
            "SystemRoot",
            "WINDIR",
            "SystemDrive",
            "LANG",
            "LC_ALL",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(name) {
                child.env(name, value);
            }
        }
        for name in [
            "TEMP",
            "TMP",
            "TMPDIR",
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
        ] {
            child.env(name, profile.path());
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            child.creation_flags(0x08000000); // CREATE_NO_WINDOW
            child
                .env("GST_PLUGIN_SYSTEM_PATH_1_0", "")
                .env("GST_PLUGIN_PATH_1_0", "")
                .env("GST_REGISTRY_FORK", "no")
                .env("GST_REGISTRY_1_0", profile.path().join("plugins.bin"));
        }
        let child = child
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| UNAVAILABLE)?;
        Ok((Self(child), profile))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // A page can be busy in script or wedged inside a driver. Never let
        // either case keep the private renderer alive after its owner closes.
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if self.0.kill().is_err() && !matches!(self.0.try_wait(), Ok(Some(_))) {
            eprintln!("Unable to terminate the Servo renderer");
        }
        if self.0.wait().is_err() {
            eprintln!("Unable to reap the Servo renderer");
        }
    }
}

enum Signal {
    Ready,
    Stop,
    Failed(&'static str),
}

#[derive(Clone)]
struct Control {
    commands: async_channel::Sender<Command>,
    signals: mpsc::Sender<Signal>,
    done: async_channel::Receiver<()>,
}

impl Control {
    fn send(&self, command: Command) -> bool {
        match self.commands.try_send(command) {
            Ok(()) => true,
            Err(async_channel::TrySendError::Full(_)) => {
                // Dropping a key-up or a mutation would leave inconsistent state.
                let _ = self.signals.send(Signal::Failed(FAILED));
                false
            }
            Err(async_channel::TrySendError::Closed(_)) => false,
        }
    }

    fn stop(&self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

pub(crate) struct Page {
    control: Control,
    binding: Option<Arc<Binding>>,
}

type Handler = Arc<dyn Fn(Event) -> bool + Send + Sync>;

impl Page {
    #[cfg(windows)]
    pub(crate) fn browser(
        surface: Surface,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, &'static str> {
        Self::start(Some(surface), Content::Browser, (1024, 768), move |event| {
            on_event(event);
            true
        })
    }

    fn start(
        surface: Option<Surface>,
        content: Content,
        (width, height): (u32, u32),
        on_event: impl Fn(Event) -> bool + Send + Sync + 'static,
    ) -> Result<Self, &'static str> {
        let (commands, rx) = async_channel::bounded(128);
        let (signals, events) = mpsc::channel();
        let (completed, done) = async_channel::bounded(1);
        let control = Control {
            commands,
            signals,
            done,
        };
        let binding = surface.map(|surface| {
            let control = control.clone();
            Arc::new(surface.attach(move |command| control.send(command)))
        });
        let output = binding.clone();
        let channel = control.clone();
        let on_event: Handler = Arc::new(on_event);
        thread::Builder::new()
            .name("servo-session".into())
            .spawn(move || {
                let result = run(
                    Command::Open {
                        content,
                        width,
                        height,
                    },
                    rx,
                    events,
                    &channel,
                    output,
                    &on_event,
                );
                channel.commands.close();
                on_event(match result {
                    Ok(()) => Event::Closed,
                    Err(error) => Event::Error(error.into()),
                });
                completed.close();
            })
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self { control, binding })
    }

    pub(crate) fn send(&self, command: Command) -> bool {
        self.control.send(command)
    }

    #[cfg(windows)]
    pub(crate) fn set_enabled(&self, enabled: bool) {
        if let Some(binding) = &self.binding {
            binding.set_enabled(enabled);
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.control.stop();
    }
}

fn run(
    initial: Command,
    rx: async_channel::Receiver<Command>,
    events: mpsc::Receiver<Signal>,
    control: &Control,
    binding: Option<Arc<Binding>>,
    on_event: &Handler,
) -> Result<(), &'static str> {
    let (mut process, profile) = Process::spawn()?;
    let input = process.0.stdin.take().ok_or(FAILED)?;
    let output = process.0.stdout.take().ok_or(FAILED)?;
    let signals = control.signals.clone();
    let writer = thread::Builder::new()
        .name("servo-send".into())
        .spawn(move || {
            let mut pipe = BufWriter::new(input);
            let mut next = Some(initial);
            while let Some(command) = next.take().or_else(|| rx.recv_blocking().ok()) {
                if command.write(&mut pipe).is_err() {
                    let _ = signals.send(Signal::Failed(FAILED));
                    return;
                }
            }
            let _ = Command::Close.write(&mut pipe);
        })
        .map_err(|_| UNAVAILABLE)?;
    let signals = control.signals.clone();
    let deliver = on_event.clone();
    let reader = thread::Builder::new()
        .name("servo-receive".into())
        .spawn(move || {
            let mut pipe = BufReader::new(output);
            let result = loop {
                match Event::read(&mut pipe) {
                    Ok(Event::Ready) => {
                        if signals.send(Signal::Ready).is_err() || !deliver(Event::Ready) {
                            break Signal::Stop;
                        }
                    }
                    Ok(Event::Closed) => break Signal::Stop,
                    Ok(Event::Error(error)) => {
                        break Signal::Failed(match error.as_str() {
                            "agent_unavailable" => UNAVAILABLE,
                            "operation_restricted" => "operation_restricted",
                            _ => FAILED,
                        });
                    }
                    Ok(Event::Frame(frame)) => {
                        if let Some(binding) = &binding {
                            binding.frame(frame);
                        }
                    }
                    Ok(Event::Copy { id, text }) => {
                        if let Some(binding) = &binding {
                            binding.copy(id, text);
                        }
                    }
                    Ok(Event::Cursor(cursor)) => {
                        if let Some(binding) = &binding {
                            binding.set_cursor(&cursor);
                        }
                    }
                    Ok(Event::Ime(bounds)) => {
                        if let Some(binding) = &binding {
                            binding.set_ime(bounds);
                        }
                    }
                    Ok(Event::Picker(picker)) => {
                        if let Some(binding) = &binding {
                            binding.set_picker(picker);
                        }
                    }
                    Ok(event) => {
                        if !deliver(event) {
                            break Signal::Stop;
                        }
                    }
                    Err(_) => break Signal::Failed(FAILED),
                }
            };
            let _ = signals.send(result);
        })
        .map_err(|_| UNAVAILABLE)?;
    let mut started = false;
    let result = loop {
        let signal = if started {
            events.recv().ok()
        } else {
            events.recv_timeout(STARTUP).ok()
        };
        match signal {
            Some(Signal::Ready) => started = true,
            Some(Signal::Stop) => break Ok(()),
            Some(Signal::Failed(code)) => break Err(code),
            None => break Err(FAILED),
        }
    };
    control.commands.close();
    drop(process);
    let sent = writer.join();
    let received = reader.join();
    if let Err(error) = profile.close() {
        eprintln!("Could not remove temporary Servo data ({:?})", error.kind());
    }
    if sent.is_err() || received.is_err() {
        return Err(FAILED);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servo_protocol::{Clipboard, Shell};

    #[test]
    #[ignore = "requires the Servo renderer"]
    fn hidden_servo_orders_one_shot_clipboard_actions() {
        let document = r#"<!doctype html><input value="start"><script>
            const field = document.querySelector("input")
            field.focus()
            field.select()
            field.onkeydown = e => { if (e.key === "c") e.preventDefault() }
            field.onkeyup = e => window.kettuHost.postMessage(e.key + "=" + field.value)
        </script>"#;
        let (tx, events) = mpsc::channel();
        let page = Page::start(
            None,
            Content::Offline {
                shell: Shell::Card,
                document: document.into(),
            },
            (480, 320),
            move |event| match event {
                Event::Ready => tx.send("ready".to_string()).is_ok(),
                Event::Message { wire, .. } => tx.send(wire).is_ok(),
                Event::Error(error) => tx.send(error).is_ok(),
                Event::Closed => false,
                _ => true,
            },
        )
        .unwrap();
        let next = || {
            events
                .recv_timeout(STARTUP)
                .expect("missing renderer event")
        };
        assert_eq!(next(), "ready");
        assert!(page.send(Command::Focus(true)));
        let shortcut = |key: &str, mut action: Option<Clipboard>| {
            for down in [true, false] {
                assert!(page.send(Command::Key {
                    down,
                    key: key.into(),
                    code: format!("Key{}", key.to_ascii_uppercase()),
                    repeat: false,
                    modifiers: if cfg!(target_os = "macos") { 4 } else { 2 },
                    clipboard: action.take(),
                }));
            }
        };
        shortcut("c", Some(Clipboard::Copy(1)));
        shortcut("v", Some(Clipboard::Paste("first".into())));
        shortcut("v", Some(Clipboard::Paste(" second".into())));
        shortcut("v", None);
        assert_eq!(next(), "c=start");
        assert_eq!(next(), "v=first");
        assert_eq!(next(), "v=first second");
        assert_eq!(next(), "v=first second");
    }
}
