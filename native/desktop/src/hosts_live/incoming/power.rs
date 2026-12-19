//! Hold a system idle assertion only for the lifetime of confirmed remote access.
//! The worker owns the assertion. A host disconnect drops the sender and wakes it.
use std::{sync::mpsc, time::Duration};

use gpui::Context;

use crate::Workbench;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    #[default]
    Off,
    WaitingForAc,
    Active,
    Failed,
}

#[derive(Default)]
pub(super) struct Inhibitor {
    request: Option<bool>,
    stop: Option<mpsc::Sender<()>>,
    pub(super) state: State,
}

impl Workbench {
    pub(super) fn sync_hosting_power(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        let request = state.snapshot.as_ref().filter(|s| s.enabled).and_then(|s| {
            match s.prevent_sleep.as_str() {
                "always" => Some(false),
                "ac" => Some(true),
                _ => None,
            }
        });
        if state.power.request == request {
            return;
        }
        state.power_task = None;
        state.power = Inhibitor {
            request,
            ..Inhibitor::default()
        };
        let Some(ac_only) = request else { return };
        let (stop, stopped) = mpsc::channel();
        let (send, receive) = async_channel::unbounded();
        if std::thread::Builder::new()
            .name("kettu-remote-power".into())
            .spawn(move || {
                let mut previous = State::Off;
                let mut guard = platform::Guard::default();
                loop {
                    let status = guard.apply(ac_only);
                    if previous != status && send.try_send(status).is_err() {
                        break;
                    }
                    previous = status;
                    if !matches!(
                        stopped.recv_timeout(Duration::from_secs(15)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })
            .is_err()
        {
            state.power.state = State::Failed;
            return;
        }
        state.power.stop = Some(stop);
        state.power_task = Some(cx.spawn(async move |app, cx| {
            while let Ok(status) = receive.recv().await {
                if app
                    .update(cx, |app, cx| {
                        app.live_hosts.incoming.power.state = status;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}

fn target(ac_only: bool, on_ac: impl FnOnce() -> Option<bool>) -> State {
    if !ac_only {
        return State::Active;
    }
    match on_ac() {
        Some(true) => State::Active,
        Some(false) => State::WaitingForAc,
        None => State::Failed,
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_SYSTEM_REQUIRED, GetSystemPowerStatus, SYSTEM_POWER_STATUS,
        SetThreadExecutionState,
    };

    use super::State;

    #[derive(Default)]
    pub(super) struct Guard(bool);
    impl Guard {
        pub(super) fn apply(&mut self, ac_only: bool) -> State {
            let target = super::target(ac_only, || {
                let mut power = SYSTEM_POWER_STATUS::default();
                // SAFETY: the OS writes a single initialized SYSTEM_POWER_STATUS.
                match (
                    unsafe { GetSystemPowerStatus(&mut power) },
                    power.ACLineStatus,
                ) {
                    (0, _) => None,
                    (_, 1) => Some(true),
                    (_, 0) => Some(false),
                    _ => None,
                }
            });
            let hold = target == State::Active;
            if hold != self.0 {
                let flags = if hold {
                    ES_CONTINUOUS | ES_SYSTEM_REQUIRED
                } else {
                    ES_CONTINUOUS
                };
                // SAFETY: applies only to this worker. Display sleep and explicit suspend stay available.
                if unsafe { SetThreadExecutionState(flags) } == 0 {
                    return State::Failed;
                }
                self.0 = hold;
            }
            target
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: release on the thread that acquired the assertion.
                unsafe {
                    SetThreadExecutionState(ES_CONTINUOUS);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::{
        fs,
        process::{Child, Command, Stdio},
    };

    use super::State;

    fn on_ac() -> Option<bool> {
        if cfg!(target_os = "macos") {
            let output = Command::new("/usr/bin/pmset")
                .args(["-g", "batt"])
                .env("LC_ALL", "C")
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let line = std::str::from_utf8(&output.stdout).ok()?.lines().next()?;
            return if line.contains("AC Power") {
                Some(true)
            } else if line.contains("Battery Power") || line.contains("UPS Power") {
                Some(false)
            } else {
                None
            };
        }
        let mut battery = false;
        let mut connected = None;
        for entry in fs::read_dir("/sys/class/power_supply").ok()? {
            let path = entry.ok()?.path();
            // Ignore batteries in peripherals such as mice.
            if fs::read_to_string(path.join("scope")).is_ok_and(|s| s.trim() == "Device") {
                continue;
            }
            let kind = fs::read_to_string(path.join("type")).ok()?;
            if kind.trim() == "Battery" {
                battery = true;
            } else if let Ok(online) = fs::read_to_string(path.join("online")) {
                match online.trim() {
                    "1" => return Some(true),
                    "0" => connected = Some(false),
                    _ => {}
                }
            }
        }
        // A desktop with no battery or switchable supply runs on mains.
        connected.or_else(|| (!battery).then_some(true))
    }

    #[derive(Default)]
    pub(super) struct Guard {
        child: Option<Child>,
        failed: bool,
    }

    impl Guard {
        fn release(&mut self) {
            if let Some(mut child) = self.child.take() {
                // EOF also releases the inhibitor if the desktop process exits abruptly.
                drop(child.stdin.take());
                let _ = child.wait();
            }
        }

        pub(super) fn apply(&mut self, ac_only: bool) -> State {
            if self.failed {
                return State::Failed;
            }
            let target = super::target(ac_only, on_ac);
            if target != State::Active {
                self.release();
                return target;
            }
            if let Some(child) = &mut self.child {
                if matches!(child.try_wait(), Ok(None)) {
                    return State::Active;
                }
                self.release();
                self.failed = true;
                return State::Failed;
            }
            let mut command = if cfg!(target_os = "macos") {
                let mut command = Command::new("/usr/bin/caffeinate");
                command.arg("-i");
                command
            } else {
                let mut command = Command::new("/usr/bin/systemd-inhibit");
                command.args([
                    "--what=idle",
                    "--mode=block",
                    "--who=Kettu",
                    "--why=Remote access",
                ]);
                command
            };
            // The helper holds only idle sleep for the lifetime of this pipe.
            self.child = command
                .arg("/bin/cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
            self.failed = self.child.is_none();
            if self.failed {
                State::Failed
            } else {
                State::Active
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{State, target};

    #[test]
    fn ac_only_holds_idle_sleep_only_on_confirmed_mains_power() {
        assert!(target(true, || Some(true)) == State::Active);
        assert!(target(true, || Some(false)) == State::WaitingForAc);
        assert!(target(true, || None) == State::Failed);
        assert!(target(false, || panic!("Always is independent of power source")) == State::Active);
    }
}
