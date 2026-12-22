//! Managed WSL keepalive supervisor and external-termination circuit breaker.
//!
//! Holds one lightweight hidden `wsl.exe` child process per active WSL
//! distribution (`--exec /bin/sleep infinity` with systemd, or
//! `--exec sh -c "... exec \"$k\" run"` without systemd), isolates per-child
//! generation state across overlapping `stop()` / `ensure()` / `setManagedRun()`
//! restarts, reaps every child cleanly without ever calling `wsl --shutdown` or
//! `wsl --terminate`, and trips the circuit breaker after 3 unexpected exits
//! within 30 seconds.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use napi::Status;
use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use tokio::process::Child;
use tokio::sync::watch;

use super::common::{
    build_wsl_command, parse_wsl_distro_name, validate_wsl_command, validate_wsl_env,
    validate_wsl_program_args, wait_true, wsl_kettu_command,
};

const DEFAULT_CIRCUIT_WINDOW_MS: u64 = 30_000;
const DEFAULT_CIRCUIT_MAX_EXITS: usize = 3;

#[derive(Clone)]
#[napi(object, object_from_js = false)]
pub struct WslKeepaliveSpawn {
    pub generation: u32,
    pub pid: u32,
}

#[derive(Clone)]
#[napi(object, object_from_js = false, use_nullable = true)]
pub struct WslKeepaliveExit {
    pub generation: u32,
    pub pid: u32,
    pub reported_alive: bool,
    pub code: Option<i32>,
    pub unexpected: bool,
    pub circuit_tripped: bool,
}

impl WslKeepaliveExit {
    fn skipped(generation: u32) -> Self {
        Self {
            generation,
            pid: 0,
            reported_alive: false,
            code: None,
            unexpected: false,
            circuit_tripped: false,
        }
    }
}

#[napi(object)]
pub struct WslKeepaliveConfig {
    pub command: String,
    pub program_args: Vec<String>,
    pub distro: String,
    pub managed_run: bool,
    pub env: Option<BTreeMap<String, String>>,
    pub circuit_window_ms: Option<u32>,
    pub circuit_max_exits: Option<u32>,
    pub use_external_clock: Option<bool>,
}

type KeepaliveSpawnListener =
    ThreadsafeFunction<WslKeepaliveSpawn, (), WslKeepaliveSpawn, Status, false, true, 0>;

struct CircuitBreaker {
    window_ms: u64,
    max_exits: usize,
    exits: VecDeque<u64>,
    epoch: Instant,
}

impl CircuitBreaker {
    fn new(window_ms: u64, max_exits: usize) -> Self {
        Self {
            window_ms,
            max_exits: max_exits.max(1),
            exits: VecDeque::new(),
            epoch: Instant::now(),
        }
    }

    fn record_monotonic(&mut self) -> bool {
        let now_ms = self.epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.record_at(now_ms)
    }

    fn record_at(&mut self, now_ms: u64) -> bool {
        let window_ms = self.window_ms;
        self.exits
            .retain(|&ts| now_ms.saturating_sub(ts) <= window_ms);
        self.exits.push_back(now_ms);
        self.exits.len() >= self.max_exits
    }

    fn reset(&mut self) {
        self.exits.clear();
    }
}

struct ChildEntry {
    managed_run: bool,
    stopped_intentionally: bool,
    stop_tx: watch::Sender<bool>,
    stop_rx: Option<watch::Receiver<bool>>,
}

struct KeepaliveState {
    next_generation: u32,
    current: Option<u32>,
    managed_run: bool,
    dropped: bool,
    children: HashMap<u32, ChildEntry>,
    circuit: CircuitBreaker,
}

impl KeepaliveState {
    fn allocate_generation(&mut self) -> u32 {
        loop {
            self.next_generation = self.next_generation.wrapping_add(1);
            if self.next_generation != 0 && !self.children.contains_key(&self.next_generation) {
                return self.next_generation;
            }
        }
    }

    fn stop_current(&mut self) {
        if let Some(generation) = self.current.take()
            && let Some(entry) = self.children.get_mut(&generation)
        {
            entry.stopped_intentionally = true;
            entry.stop_tx.send_replace(true);
        }
    }

    fn start_new(&mut self) -> u32 {
        let generation = self.allocate_generation();
        let (stop_tx, stop_rx) = watch::channel(false);
        self.children.insert(
            generation,
            ChildEntry {
                managed_run: self.managed_run,
                stopped_intentionally: false,
                stop_tx,
                stop_rx: Some(stop_rx),
            },
        );
        self.current = Some(generation);
        generation
    }
}

struct KeepaliveInner {
    command: String,
    program_args: Vec<String>,
    distro: String,
    env: Option<BTreeMap<String, String>>,
    use_external_clock: bool,
    state: StdMutex<KeepaliveState>,
    live_count_tx: watch::Sender<usize>,
    on_spawn: StdMutex<Option<KeepaliveSpawnListener>>,
}

fn lock_unpoisoned<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn terminate_keepalive_child(
    child: &mut Child,
    #[cfg(unix)] pid: u32,
    #[cfg(windows)] job: Option<&crate::pty::windows_job::WindowsJobGroup>,
) {
    #[cfg(unix)]
    {
        if let Ok(pgid) = libc::pid_t::try_from(pid)
            && pgid > 0
        {
            // Send SIGTERM (not SIGKILL) so POSIX callers and trapped children
            // observe graceful termination semantics before exiting.
            let res = unsafe { libc::kill(-pgid, libc::SIGTERM) };
            if res != 0 {
                unsafe {
                    let _ = libc::kill(pgid, libc::SIGTERM);
                }
            }
        } else {
            let _ = child.start_kill();
        }
    }

    #[cfg(windows)]
    {
        let job_killed = job.is_some_and(|group| group.terminate().is_ok());
        if !job_killed {
            let _ = child.start_kill();
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = child.start_kill();
    }
}

#[napi]
pub struct NativeWslKeepalive {
    inner: Arc<KeepaliveInner>,
}

#[napi]
pub fn create_wsl_keepalive(
    config: WslKeepaliveConfig,
    on_spawn: KeepaliveSpawnListener,
) -> Result<NativeWslKeepalive> {
    validate_wsl_command(&config.command).map_err(Error::from_reason)?;
    validate_wsl_program_args(&config.program_args).map_err(Error::from_reason)?;
    let Some(distro) = parse_wsl_distro_name(&config.distro) else {
        return Err(Error::from_reason("EINVAL: Invalid WSL distribution name"));
    };
    if let Some(env_map) = &config.env {
        validate_wsl_env(env_map).map_err(Error::from_reason)?;
    }

    let window_ms = config
        .circuit_window_ms
        .map_or(DEFAULT_CIRCUIT_WINDOW_MS, u64::from);
    let max_exits = config
        .circuit_max_exits
        .map_or(DEFAULT_CIRCUIT_MAX_EXITS, |v| v as usize);
    let (live_count_tx, _rx) = watch::channel(0usize);

    Ok(NativeWslKeepalive {
        inner: Arc::new(KeepaliveInner {
            command: config.command,
            program_args: config.program_args,
            distro,
            env: config.env,
            use_external_clock: config.use_external_clock.unwrap_or(false),
            state: StdMutex::new(KeepaliveState {
                next_generation: 0,
                current: None,
                managed_run: config.managed_run,
                dropped: false,
                children: HashMap::new(),
                circuit: CircuitBreaker::new(window_ms, max_exits),
            }),
            live_count_tx,
            on_spawn: StdMutex::new(Some(on_spawn)),
        }),
    })
}

#[napi]
impl NativeWslKeepalive {
    #[napi(getter)]
    pub fn active(&self) -> bool {
        let state = lock_unpoisoned(&self.inner.state);
        state
            .current
            .and_then(|gen_id| state.children.get(&gen_id))
            .is_some_and(|entry| !entry.stopped_intentionally)
    }

    #[napi(getter)]
    pub fn is_managed_run(&self) -> bool {
        lock_unpoisoned(&self.inner.state).managed_run
    }

    #[napi(getter)]
    pub fn has_live_children(&self) -> bool {
        !lock_unpoisoned(&self.inner.state).children.is_empty()
    }

    #[napi]
    pub fn begin_ensure(&self) -> Option<u32> {
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.dropped || state.current.is_some() {
            return None;
        }
        let generation = state.start_new();
        self.inner.live_count_tx.send_replace(state.children.len());
        Some(generation)
    }

    #[napi]
    pub fn set_managed_run(&self, managed_run: bool) -> Option<u32> {
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.dropped || state.managed_run == managed_run {
            return None;
        }
        let was_active = state
            .current
            .and_then(|gen_id| state.children.get(&gen_id))
            .is_some_and(|entry| !entry.stopped_intentionally);
        state.managed_run = managed_run;
        if !was_active {
            return None;
        }
        state.stop_current();
        let generation = state.start_new();
        self.inner.live_count_tx.send_replace(state.children.len());
        Some(generation)
    }

    #[napi]
    pub fn stop(&self) {
        let mut state = lock_unpoisoned(&self.inner.state);
        state.stop_current();
    }

    #[napi]
    pub fn reset_circuit(&self) {
        lock_unpoisoned(&self.inner.state).circuit.reset();
    }

    #[napi]
    pub fn record_unexpected_exit(&self, now_ms: f64) -> bool {
        let ts = if now_ms.is_finite() && now_ms >= 0.0 {
            now_ms.min(u64::MAX as f64) as u64
        } else {
            0
        };
        lock_unpoisoned(&self.inner.state).circuit.record_at(ts)
    }

    #[napi]
    pub fn wait_for_live_exits<'env>(
        &self,
        env: &'env Env,
        timeout_ms: Option<u32>,
    ) -> Result<PromiseRaw<'env, bool>> {
        let mut rx = self.inner.live_count_tx.subscribe();
        env.spawn_future(async move {
            if *rx.borrow_and_update() == 0 {
                return Ok(true);
            }
            match timeout_ms {
                Some(0) => Ok(false),
                Some(ms) => {
                    let duration = Duration::from_millis(u64::from(ms));
                    match tokio::time::timeout(duration, rx.wait_for(|&count| count == 0)).await {
                        Ok(Ok(_)) => Ok(true),
                        _ => Ok(false),
                    }
                }
                None => {
                    let _ = rx.wait_for(|&count| count == 0).await;
                    Ok(true)
                }
            }
        })
    }

    #[napi]
    pub fn run_generation<'env>(
        &self,
        env: &'env Env,
        generation: u32,
    ) -> Result<PromiseRaw<'env, WslKeepaliveExit>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(run_keepalive_generation(inner, generation))
    }
}

impl Drop for NativeWslKeepalive {
    fn drop(&mut self) {
        {
            let mut state = lock_unpoisoned(&self.inner.state);
            state.dropped = true;
            state.current = None;
            for entry in state.children.values_mut() {
                entry.stopped_intentionally = true;
                entry.stop_tx.send_replace(true);
            }
        }
        *lock_unpoisoned(&self.inner.on_spawn) = None;
    }
}

fn finish_skipped_generation(inner: &KeepaliveInner, generation: u32) -> WslKeepaliveExit {
    let mut state = lock_unpoisoned(&inner.state);
    state.children.remove(&generation);
    if state.current == Some(generation) {
        state.current = None;
    }
    inner.live_count_tx.send_replace(state.children.len());
    WslKeepaliveExit::skipped(generation)
}

async fn run_keepalive_generation(
    inner: Arc<KeepaliveInner>,
    generation: u32,
) -> Result<WslKeepaliveExit> {
    let (managed_run, mut stop_rx, already_stopped) = {
        let mut state = lock_unpoisoned(&inner.state);
        let Some(entry) = state.children.get_mut(&generation) else {
            return Ok(WslKeepaliveExit::skipped(generation));
        };
        let Some(rx) = entry.stop_rx.take() else {
            return Err(Error::from_reason(
                "WSL keepalive generation already running",
            ));
        };
        (
            entry.managed_run,
            rx,
            entry.stopped_intentionally || state.dropped,
        )
    };

    if already_stopped {
        return Ok(finish_skipped_generation(&inner, generation));
    }

    let exec_command = if managed_run {
        vec!["sh".to_string(), "-c".to_string(), wsl_kettu_command("run")]
    } else {
        vec!["/bin/sleep".to_string(), "infinity".to_string()]
    };

    let mut cmd = match build_wsl_command(
        &inner.command,
        &inner.program_args,
        &inner.distro,
        &exec_command,
        inner.env.as_ref(),
        false,
    ) {
        Ok(cmd) => cmd,
        Err(_) => return Ok(finish_skipped_generation(&inner, generation)),
    };

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => return Ok(finish_skipped_generation(&inner, generation)),
    };

    let pid = child.id().unwrap_or(0);
    #[cfg(windows)]
    let job = match crate::pty::windows_job::WindowsJobGroup::for_child(&mut child) {
        Ok(job) => job,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(super::common::KILL_REAP_GRACE, child.wait()).await;
            return Ok(finish_skipped_generation(&inner, generation));
        }
    };

    let mut stdin = child.stdin.take();

    let stopped_during_spawn = {
        let state = lock_unpoisoned(&inner.state);
        state.dropped
            || state.current != Some(generation)
            || state
                .children
                .get(&generation)
                .is_none_or(|entry| entry.stopped_intentionally)
    };

    if stopped_during_spawn {
        drop(stdin.take());
        terminate_keepalive_child(
            &mut child,
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            job.as_ref(),
        );
        let _ = child.wait().await;
        return Ok(finish_skipped_generation(&inner, generation));
    }

    let reported_alive = pid > 0;
    if reported_alive && let Some(listener) = lock_unpoisoned(&inner.on_spawn).as_ref() {
        let _ = listener.call(
            WslKeepaliveSpawn { generation, pid },
            ThreadsafeFunctionCallMode::NonBlocking,
        );
    }

    let mut stop_sent = false;
    let exit_status = loop {
        tokio::select! {
            biased;
            _ = wait_true(&mut stop_rx), if !stop_sent => {
                stop_sent = true;
                drop(stdin.take());
                terminate_keepalive_child(
                    &mut child,
                    #[cfg(unix)]
                    pid,
                    #[cfg(windows)]
                    job.as_ref(),
                );
            }
            res = child.wait() => {
                break res.ok();
            }
        }
    };
    drop(stdin);

    let code = exit_status.and_then(|status| status.code());
    let (unexpected, circuit_tripped) = {
        let mut state = lock_unpoisoned(&inner.state);
        let was_stopped = state.dropped
            || state
                .children
                .remove(&generation)
                .is_none_or(|entry| entry.stopped_intentionally);
        if state.current == Some(generation) {
            state.current = None;
        }
        inner.live_count_tx.send_replace(state.children.len());

        if was_stopped {
            (false, false)
        } else if inner.use_external_clock {
            (true, false)
        } else {
            (true, state.circuit.record_monotonic())
        }
    };

    Ok(WslKeepaliveExit {
        generation,
        pid,
        reported_alive,
        code,
        unexpected,
        circuit_tripped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_breaker_enforces_window_and_reset() {
        let mut breaker = CircuitBreaker::new(30_000, 3);
        assert!(!breaker.record_at(1_000));
        assert!(!breaker.record_at(2_000));
        assert!(breaker.record_at(3_000));

        // Exits outside the 30s window are evicted before counting.
        assert!(!breaker.record_at(40_000));
        assert!(!breaker.record_at(41_000));
        assert!(breaker.record_at(42_000));

        breaker.reset();
        assert!(!breaker.record_at(43_000));
        assert!(!breaker.record_at(44_000));
        assert!(breaker.record_at(45_000));
    }

    #[test]
    fn keepalive_state_isolates_generations_across_restarts() {
        let mut state = KeepaliveState {
            next_generation: 0,
            current: None,
            managed_run: false,
            dropped: false,
            children: HashMap::new(),
            circuit: CircuitBreaker::new(30_000, 3),
        };
        let gen1 = state.start_new();
        assert_eq!(state.current, Some(gen1));
        assert!(!state.children[&gen1].stopped_intentionally);

        state.stop_current();
        assert_eq!(state.current, None);
        assert!(state.children[&gen1].stopped_intentionally);
        assert!(*state.children[&gen1].stop_tx.borrow());

        let gen2 = state.start_new();
        assert_ne!(gen1, gen2);
        assert_eq!(state.current, Some(gen2));
        assert!(!state.children[&gen2].stopped_intentionally);
        assert_eq!(state.children.len(), 2);
    }

    #[test]
    fn types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NativeWslKeepalive>();
        assert_send::<WslKeepaliveSpawn>();
        assert_send::<WslKeepaliveExit>();
        assert_send::<WslKeepaliveConfig>();
    }
}
