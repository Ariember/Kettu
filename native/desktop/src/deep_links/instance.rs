//! Profile-scoped single-instance rendezvous and deep-link forwarding.
//!
//! Isolation invariants:
//! - Demo scenes, `--test-host`, and `--capture*` runs NEVER join, bind, or forward to a live
//!   instance.
//! - Real-host runs (`Scene::Local` / `Scene::Live`) are scoped strictly by canonical profile
//!   directory (`KETTU_GPUI_DATA_DIR` / OS app data dir + `Kettu GPUI Dev`) and build channel
//!   (`bundled` vs `dev`).
//! - Rendezvous files live in `std::env::temp_dir()` (never inside the profile directory) so they
//!   never disturb `live-service.ts`'s fresh-profile `gpui-lock.sqlite` guard, and never touch OS
//!   registries or real user configs.

use async_channel::{Receiver, Sender, bounded};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const PROTOCOL_VERSION: u32 = 1;
const PROFILE_LEAF: &str = "Kettu GPUI Dev";
const MAX_LINE_BYTES: usize = 32 * 1024;
const MAX_URLS_PER_FORWARD: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const IO_TIMEOUT: Duration = Duration::from_millis(1_500);
const FORWARD_LOCK_WAIT: Duration = Duration::from_millis(1_500);
const FORWARD_RETRY_INTERVAL: Duration = Duration::from_millis(25);
const CHANNEL_CAPACITY: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForwardedLaunch {
    pub urls: Vec<String>,
    pub safe_theme: bool,
    pub activate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileIdentity {
    pub profile_hash: String,
    pub rendezvous_path: PathBuf,
    pub lock_path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForwardResult {
    Forwarded,
    NotRunning,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RendezvousFile {
    v: u32,
    profile_hash: String,
    pid: u32,
    port: u16,
    token: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForwardWireMessage {
    v: u32,
    token: String,
    profile_hash: String,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    safe_theme: bool,
    #[serde(default = "default_true")]
    activate: bool,
}

#[derive(Serialize, Deserialize)]
struct ForwardWireReply {
    ok: bool,
}

fn default_true() -> bool {
    true
}

impl ProfileIdentity {
    /// Resolves the single-instance identity for a live/local launch, matching
    /// `native/desktop/preview/live-service.ts`. Returns `None` if the parent directory is
    /// missing or relative (fail closed).
    pub(crate) fn for_live_launch() -> Option<Self> {
        let parent = match env::var_os("KETTU_GPUI_DATA_DIR") {
            Some(override_dir) => {
                let path = PathBuf::from(override_dir);
                if !path.is_absolute() {
                    return None;
                }
                path
            }
            None => default_app_data_dir()?,
        };
        let channel = if cfg!(feature = "bundled-host") {
            "bundled"
        } else {
            "dev"
        };
        Some(Self::from_parent_and_rendezvous_dir(
            &parent,
            channel,
            &env::temp_dir(),
        ))
    }

    pub(crate) fn from_parent_and_rendezvous_dir(
        parent: &Path,
        channel: &str,
        rendezvous_dir: &Path,
    ) -> Self {
        let canonical_parent = canonicalize_best_effort(parent);
        let profile_dir = canonical_parent.join(PROFILE_LEAF);
        let normalized = normalize_profile_key(&profile_dir);
        let mut hasher = Sha256::new();
        hasher.update(channel.as_bytes());
        hasher.update([0]);
        hasher.update(normalized.as_bytes());
        let profile_hash = hex_encode(&hasher.finalize());
        let rendezvous_path =
            rendezvous_dir.join(format!("kettu-gpui-instance-{}.json", &profile_hash[..16]));
        let lock_path =
            rendezvous_dir.join(format!("kettu-gpui-instance-{}.lock", &profile_hash[..16]));
        Self {
            profile_hash,
            rendezvous_path,
            lock_path,
        }
    }
}

fn default_app_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("APPDATA").map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && parent != path
    {
        return canonicalize_best_effort(parent).join(name);
    }
    path.to_path_buf()
}

fn normalize_profile_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let slashed = stripped.replace('\\', "/");
    let trimmed = slashed.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn generate_token() -> Option<String> {
    let mut entropy = [0u8; 32];
    getrandom::fill(&mut entropy).ok()?;
    Some(hex_encode(&entropy))
}

fn read_rendezvous(path: &Path) -> Option<RendezvousFile> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() > 4_096 {
        return None;
    }
    let parsed: RendezvousFile = serde_json::from_slice(&bytes).ok()?;
    if parsed.v != PROTOCOL_VERSION || parsed.port == 0 || parsed.token.len() != 64 {
        return None;
    }
    Some(parsed)
}

fn open_lock_file(path: &Path, create: bool) -> std::io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true);
    if create {
        opts.create(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if create {
            opts.mode(0o600);
        }
    }
    opts.open(path)
}

/// Acquires the OS-level exclusive lock for this profile's single-instance slot.
/// Returns `None` if another live process already owns the slot, preventing a starting or
/// transient secondary process from overwriting the existing instance's rendezvous entry.
fn acquire_instance_lock(lock_path: &Path) -> Option<fs::File> {
    let file = open_lock_file(lock_path, true).ok()?;
    file.try_lock().ok().map(|()| file)
}

/// Non-creating check for whether another live process currently owns `lock_path`.
fn is_instance_lock_held(lock_path: &Path) -> bool {
    let Ok(file) = open_lock_file(lock_path, false) else {
        return false;
    };
    matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
}

fn write_rendezvous_atomically(path: &Path, data: &RendezvousFile) -> std::io::Result<()> {
    let payload = serde_json::to_vec(data)?;
    let suffix = &data.token[..data.token.len().min(8)];
    let tmp = path.with_extension(format!("tmp-{}-{suffix}", std::process::id()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&payload)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp)?;
        file.write_all(&payload)?;
        file.sync_all()?;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(path);
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }
    Ok(())
}

fn try_forward_once(profile: &ProfileIdentity, urls: &[String], safe_theme: bool) -> ForwardResult {
    let Some(entry) = read_rendezvous(&profile.rendezvous_path) else {
        return ForwardResult::NotRunning;
    };
    if entry.pid == 0 || !constant_time_eq(&entry.profile_hash, &profile.profile_hash) {
        return ForwardResult::NotRunning;
    }
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), entry.port);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return ForwardResult::NotRunning;
    };
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let msg = ForwardWireMessage {
        v: PROTOCOL_VERSION,
        token: entry.token,
        profile_hash: profile.profile_hash.clone(),
        urls: urls.iter().take(MAX_URLS_PER_FORWARD).cloned().collect(),
        safe_theme,
        activate: true,
    };
    let Ok(mut encoded) = serde_json::to_vec(&msg) else {
        return ForwardResult::NotRunning;
    };
    encoded.push(b'\n');
    if encoded.len() > MAX_LINE_BYTES || stream.write_all(&encoded).is_err() {
        return ForwardResult::NotRunning;
    }
    let _ = stream.flush();

    let mut reply_buf = String::new();
    let mut reader = BufReader::new(stream.take(1_024));
    if reader.read_line(&mut reply_buf).is_err() {
        return ForwardResult::NotRunning;
    }
    match serde_json::from_str::<ForwardWireReply>(reply_buf.trim()) {
        Ok(reply) if reply.ok => ForwardResult::Forwarded,
        _ => ForwardResult::NotRunning,
    }
}

fn try_forward_to_existing_with_wait(
    profile: &ProfileIdentity,
    urls: &[String],
    safe_theme: bool,
    max_lock_wait: Duration,
) -> ForwardResult {
    if try_forward_once(profile, urls, safe_theme) == ForwardResult::Forwarded {
        return ForwardResult::Forwarded;
    }
    if !is_instance_lock_held(&profile.lock_path) {
        return ForwardResult::NotRunning;
    }
    // Another live process holds the profile lock (e.g. starting up and about to publish its
    // rendezvous descriptor). Wait briefly for it to accept forwards instead of racing it.
    let deadline = Instant::now() + max_lock_wait;
    while Instant::now() < deadline {
        thread::sleep(FORWARD_RETRY_INTERVAL);
        if try_forward_once(profile, urls, safe_theme) == ForwardResult::Forwarded {
            return ForwardResult::Forwarded;
        }
        if !is_instance_lock_held(&profile.lock_path) {
            break;
        }
    }
    ForwardResult::NotRunning
}

/// Attempts to forward a launch (optional `kettu://` deep links + activation) to an already
/// running instance sharing the exact same `ProfileIdentity`.
pub(crate) fn try_forward_to_existing(
    profile: &ProfileIdentity,
    urls: &[String],
    safe_theme: bool,
) -> ForwardResult {
    try_forward_to_existing_with_wait(profile, urls, safe_theme, FORWARD_LOCK_WAIT)
}

pub(crate) struct InstanceGuard {
    rendezvous_path: PathBuf,
    token: String,
    port: u16,
    stopped: Arc<AtomicBool>,
    // Kept as the last field so the OS exclusive lock stays held until `Drop::drop` finishes
    // removing `rendezvous_path` (never unlink `lock_path` so POSIX flock inodes stay stable).
    _lock_file: fs::File,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port);
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(50));
        if let Some(current) = read_rendezvous(&self.rendezvous_path)
            && constant_time_eq(&current.token, &self.token)
        {
            let _ = fs::remove_file(&self.rendezvous_path);
        }
    }
}

fn bind_instance_listener_with_lock(
    profile: &ProfileIdentity,
    tx: Sender<ForwardedLaunch>,
    lock_file: fs::File,
) -> Option<InstanceGuard> {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = generate_token()?;
    let entry = RendezvousFile {
        v: PROTOCOL_VERSION,
        profile_hash: profile.profile_hash.clone(),
        pid: std::process::id(),
        port,
        token: token.clone(),
    };
    write_rendezvous_atomically(&profile.rendezvous_path, &entry).ok()?;

    let stopped = Arc::new(AtomicBool::new(false));
    let thread_stopped = stopped.clone();
    let expected_hash = profile.profile_hash.clone();
    let expected_token = token.clone();

    if thread::Builder::new()
        .name("kettu-instance-ipc".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                if thread_stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else { continue };
                handle_connection(stream, &expected_token, &expected_hash, &tx);
            }
        })
        .is_err()
    {
        if let Some(current) = read_rendezvous(&profile.rendezvous_path)
            && constant_time_eq(&current.token, &token)
        {
            let _ = fs::remove_file(&profile.rendezvous_path);
        }
        return None;
    }

    Some(InstanceGuard {
        rendezvous_path: profile.rendezvous_path.clone(),
        token,
        port,
        stopped,
        _lock_file: lock_file,
    })
}

/// Binds a profile-scoped loopback listener and publishes its rendezvous descriptor,
/// forwarding incoming launches into `tx`. Returns `None` without modifying `rendezvous_path`
/// if another live instance already holds the profile's exclusive lock.
pub(crate) fn bind_instance_listener_into(
    profile: &ProfileIdentity,
    tx: Sender<ForwardedLaunch>,
) -> Option<InstanceGuard> {
    let lock_file = acquire_instance_lock(&profile.lock_path)?;
    bind_instance_listener_with_lock(profile, tx, lock_file)
}

/// Binds a profile-scoped loopback listener with its own bounded receiver channel.
#[cfg(test)]
pub(crate) fn bind_instance_listener(
    profile: &ProfileIdentity,
) -> Option<(InstanceGuard, Receiver<ForwardedLaunch>)> {
    let (tx, rx) = bounded::<ForwardedLaunch>(CHANNEL_CAPACITY);
    let guard = bind_instance_listener_into(profile, tx)?;
    Some((guard, rx))
}

pub(crate) fn launch_channel() -> (Sender<ForwardedLaunch>, Receiver<ForwardedLaunch>) {
    bounded(CHANNEL_CAPACITY)
}

fn handle_connection(
    mut stream: TcpStream,
    expected_token: &str,
    expected_hash: &str,
    tx: &async_channel::Sender<ForwardedLaunch>,
) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut line = String::new();
    let mut limited = BufReader::new((&stream).take((MAX_LINE_BYTES + 1) as u64));
    if limited.read_line(&mut line).is_err() || line.len() > MAX_LINE_BYTES {
        let _ = stream.write_all(b"{\"ok\":false}\n");
        return;
    }
    let Ok(msg) = serde_json::from_str::<ForwardWireMessage>(line.trim()) else {
        let _ = stream.write_all(b"{\"ok\":false}\n");
        return;
    };
    if msg.v != PROTOCOL_VERSION
        || !constant_time_eq(&msg.token, expected_token)
        || !constant_time_eq(&msg.profile_hash, expected_hash)
    {
        let _ = stream.write_all(b"{\"ok\":false}\n");
        return;
    }
    let urls: Vec<String> = msg
        .urls
        .into_iter()
        .take(MAX_URLS_PER_FORWARD)
        .filter(|u| super::parse::is_kettu_deep_link(u))
        .collect();
    let launch = ForwardedLaunch {
        urls,
        safe_theme: msg.safe_theme,
        activate: msg.activate,
    };
    if tx.try_send(launch).is_ok() {
        let _ = stream.write_all(b"{\"ok\":true}\n");
    } else {
        let _ = stream.write_all(b"{\"ok\":false}\n");
    }
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_deep_links_only_within_matching_profile_and_channel() {
        let dir = tempfile::tempdir().unwrap();
        let parent_a = dir.path().join("profile-a");
        let parent_b = dir.path().join("profile-b");
        let rendezvous_dir = dir.path().join("ipc");
        fs::create_dir_all(&parent_a).unwrap();
        fs::create_dir_all(&parent_b).unwrap();
        fs::create_dir_all(&rendezvous_dir).unwrap();

        let prof_a =
            ProfileIdentity::from_parent_and_rendezvous_dir(&parent_a, "dev", &rendezvous_dir);
        let prof_b =
            ProfileIdentity::from_parent_and_rendezvous_dir(&parent_b, "dev", &rendezvous_dir);
        let prof_a_bundled =
            ProfileIdentity::from_parent_and_rendezvous_dir(&parent_a, "bundled", &rendezvous_dir);

        assert_ne!(prof_a.profile_hash, prof_b.profile_hash);
        assert_ne!(prof_a.profile_hash, prof_a_bundled.profile_hash);
        assert_eq!(
            try_forward_to_existing(&prof_a, &["kettu://session/s1".into()], false),
            ForwardResult::NotRunning
        );

        let (guard, rx) = bind_instance_listener(&prof_a).expect("bind listener");
        // Profile directory itself stays untouched (safe for fresh-profile gpui-lock.sqlite).
        assert_eq!(fs::read_dir(&parent_a).unwrap().count(), 0);

        // Other profile and other build channel do not collide.
        assert_eq!(
            try_forward_to_existing(&prof_b, &["kettu://session/s1".into()], false),
            ForwardResult::NotRunning
        );
        assert_eq!(
            try_forward_to_existing(&prof_a_bundled, &["kettu://session/s1".into()], false),
            ForwardResult::NotRunning
        );

        // Same profile forwards cleanly and preserves deep link + safe_theme flag.
        assert_eq!(
            try_forward_to_existing(
                &prof_a,
                &[
                    "kettu://session/sess_9".into(),
                    "https://ignored.example".into()
                ],
                true,
            ),
            ForwardResult::Forwarded
        );
        let received = rx.recv_blocking().expect("receive forwarded launch");
        assert_eq!(received.urls, vec!["kettu://session/sess_9".to_owned()]);
        assert!(received.safe_theme);
        assert!(received.activate);

        drop(guard);
        assert!(!prof_a.rendezvous_path.exists());
    }

    #[test]
    fn recovers_from_stale_rendezvous_file() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("profile");
        let rendezvous_dir = dir.path().join("ipc");
        fs::create_dir_all(&parent).unwrap();
        fs::create_dir_all(&rendezvous_dir).unwrap();

        let prof = ProfileIdentity::from_parent_and_rendezvous_dir(&parent, "dev", &rendezvous_dir);
        // Bind and immediately drop a temporary listener to obtain an unused port.
        let closed_port = {
            let tmp = TcpListener::bind("127.0.0.1:0").unwrap();
            tmp.local_addr().unwrap().port()
        };
        let stale = RendezvousFile {
            v: PROTOCOL_VERSION,
            profile_hash: prof.profile_hash.clone(),
            pid: 999_999,
            port: closed_port,
            token: "0".repeat(64),
        };
        write_rendezvous_atomically(&prof.rendezvous_path, &stale).unwrap();

        assert_eq!(
            try_forward_to_existing(&prof, &["kettu://project/Kettu".into()], false),
            ForwardResult::NotRunning
        );
        let (guard, rx) = bind_instance_listener(&prof).expect("take over stale rendezvous");
        assert_eq!(
            try_forward_to_existing(&prof, &["kettu://project/Kettu".into()], false),
            ForwardResult::Forwarded
        );
        let received = rx.recv_blocking().expect("receive after takeover");
        assert_eq!(received.urls, vec!["kettu://project/Kettu".to_owned()]);
        drop(guard);
    }

    #[test]
    fn secondary_process_cannot_hijack_existing_instance_entry() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("profile");
        let rendezvous_dir = dir.path().join("ipc");
        fs::create_dir_all(&parent).unwrap();
        fs::create_dir_all(&rendezvous_dir).unwrap();

        let prof = ProfileIdentity::from_parent_and_rendezvous_dir(&parent, "dev", &rendezvous_dir);
        let (guard, rx) = bind_instance_listener(&prof).expect("primary binds listener");
        let original = read_rendezvous(&prof.rendezvous_path).expect("primary rendezvous");

        // A competing process attempting to bind while the primary is alive must fail closed
        // without overwriting the existing rendezvous descriptor.
        assert!(bind_instance_listener(&prof).is_none());
        let after_compete = read_rendezvous(&prof.rendezvous_path).expect("still primary");
        assert_eq!(after_compete.port, original.port);
        assert_eq!(after_compete.token, original.token);

        // Even if the primary's bounded channel is temporarily full so forwarding fails,
        // a secondary process still cannot steal or overwrite the live instance's entry.
        for i in 0..CHANNEL_CAPACITY {
            assert_eq!(
                try_forward_to_existing(&prof, &[format!("kettu://session/s-{i}")], false),
                ForwardResult::Forwarded
            );
        }
        assert_eq!(
            try_forward_to_existing_with_wait(
                &prof,
                &["kettu://session/overflow".into()],
                false,
                Duration::from_millis(60),
            ),
            ForwardResult::NotRunning
        );
        assert!(bind_instance_listener(&prof).is_none());
        let after_backpressure =
            read_rendezvous(&prof.rendezvous_path).expect("unchanged after backpressure");
        assert_eq!(after_backpressure.port, original.port);
        assert_eq!(after_backpressure.token, original.token);

        // Draining the primary allows subsequent forwards to reach the original instance.
        for _ in 0..CHANNEL_CAPACITY {
            let _ = rx.recv_blocking().expect("drain queued launch");
        }
        assert_eq!(
            try_forward_to_existing(&prof, &["kettu://session/after-drain".into()], false),
            ForwardResult::Forwarded
        );
        let received = rx.recv_blocking().expect("receive after drain");
        assert_eq!(
            received.urls,
            vec!["kettu://session/after-drain".to_owned()]
        );

        drop(guard);
        assert!(!prof.rendezvous_path.exists());
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
    }

    #[test]
    fn waits_for_starting_instance_to_publish_rendezvous_instead_of_hijacking() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("profile");
        let rendezvous_dir = dir.path().join("ipc");
        fs::create_dir_all(&parent).unwrap();
        fs::create_dir_all(&rendezvous_dir).unwrap();

        let prof = ProfileIdentity::from_parent_and_rendezvous_dir(&parent, "dev", &rendezvous_dir);
        let lock = acquire_instance_lock(&prof.lock_path).expect("primary acquires lock");
        // While primary holds lock before publishing `.json`, another process cannot hijack.
        assert!(bind_instance_listener(&prof).is_none());

        let prof_for_secondary = prof.clone();
        let secondary = thread::spawn(move || {
            try_forward_to_existing_with_wait(
                &prof_for_secondary,
                &["kettu://session/s-race".into()],
                false,
                Duration::from_millis(800),
            )
        });

        thread::sleep(Duration::from_millis(60));
        let (tx, rx) = launch_channel();
        let guard =
            bind_instance_listener_with_lock(&prof, tx, lock).expect("primary publishes listener");

        assert_eq!(secondary.join().unwrap(), ForwardResult::Forwarded);
        let received = rx.recv_blocking().expect("primary receives raced launch");
        assert_eq!(received.urls, vec!["kettu://session/s-race".to_owned()]);
        drop(guard);
    }

    #[test]
    fn releases_lock_cleanly_when_primary_exits_before_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("profile");
        let rendezvous_dir = dir.path().join("ipc");
        fs::create_dir_all(&parent).unwrap();
        fs::create_dir_all(&rendezvous_dir).unwrap();

        let prof = ProfileIdentity::from_parent_and_rendezvous_dir(&parent, "dev", &rendezvous_dir);
        {
            let _unstarted_lock =
                acquire_instance_lock(&prof.lock_path).expect("primary acquires lock");
            assert!(is_instance_lock_held(&prof.lock_path));
        }
        // Once the failed starter drops its lock, the next instance takes over cleanly.
        assert!(!is_instance_lock_held(&prof.lock_path));
        let (guard, rx) = bind_instance_listener(&prof).expect("next instance binds cleanly");
        assert_eq!(
            try_forward_to_existing(&prof, &["kettu://session/s-next".into()], false),
            ForwardResult::Forwarded
        );
        let received = rx.recv_blocking().expect("receive launch");
        assert_eq!(received.urls, vec!["kettu://session/s-next".to_owned()]);
        drop(guard);
    }

    #[test]
    fn generates_distinct_high_entropy_tokens_and_normalizes_profile_paths() {
        let a = generate_token().expect("token a");
        let b = generate_token().expect("token b");
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(a, b);

        let key_slash = normalize_profile_key(Path::new("/tmp/Kettu GPUI Dev/"));
        let key_plain = normalize_profile_key(Path::new("/tmp/Kettu GPUI Dev"));
        assert_eq!(key_slash, key_plain);
        if cfg!(windows) {
            let unc = normalize_profile_key(Path::new(r"\\?\E:\Users\Dev\Kettu GPUI Dev\"));
            let plain = normalize_profile_key(Path::new(r"e:/users/dev/kettu gpui dev"));
            assert_eq!(unc, plain);
        }
    }
}
