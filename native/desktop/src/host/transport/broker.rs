//! One desktop connection survives any number of local sidecar lifetimes.
//! Only the host thread touches the profile, SQLite, or the child pipes.
mod services;
mod workspace;
use super::super::Request;
use super::*;
use kettu_host_core::desktop::{
    agents, background, catalog, files, history,
    management::Management,
    profile::{BrokerLock, ProfileLock, resolve_profile},
    schedules,
    search::Search,
    settings, usage,
    worktrees::Worktrees,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use workspace::{Bridge, Directory, Workspace};

type ResultOf<T> = Result<T, &'static str>;
const DISCONNECTED: &str = "Agent host disconnected";

#[derive(Deserialize, Serialize)]
struct Resume {
    projects: Vec<(String, String)>,
    sessions: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Management::is_empty")]
    archives: Management,
    #[serde(
        default,
        rename = "searchArchives",
        skip_serializing_if = "Option::is_none"
    )]
    search_archives: Option<Value>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    viewer: Option<Value>,
    #[serde(
        default,
        rename = "nativeThemeIcons",
        skip_serializing_if = "Option::is_none"
    )]
    native_theme_icons: Option<Vec<String>>,
    rows: HashMap<String, Value>,
    visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktrees: Option<Value>,
    #[serde(
        default,
        rename = "sshRevision",
        skip_serializing_if = "Option::is_none"
    )]
    ssh_revision: Option<u64>,
}

impl Resume {
    fn new(catalog: Option<&Value>) -> Self {
        let handles = |kind: &str, key: &str| {
            catalog
                .and_then(|v| v.get(kind)?.as_array())
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    Some((
                        row.get(key)?.as_str()?.to_owned(),
                        row.get("handle")?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        };
        Self {
            projects: handles("projects", "path"),
            sessions: handles("sessions", "id"),
            archives: Management::default(),
            search_archives: None,
            viewer: None,
            native_theme_icons: None,
            rows: HashMap::new(),
            visible: true,
            git: None,
            worktrees: None,
            ssh_revision: None,
        }
    }

    fn has_session(&self, key: &str) -> bool {
        self.sessions.iter().any(|(id, _)| id == key)
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

struct Local {
    raw: Value,
    settings: Value,
    wake: background::Deadlines,
    last_zone_check: Instant,
    agents: Option<Value>,
    recovery_revision: u64,
    older: HashMap<usize, u64>,
    system_zh: bool,
    launch_zh: Option<bool>,
    worktrees: Worktrees,
    search: Search,
}

impl Local {
    fn load(target: Target, path: &Path) -> ResultOf<Self> {
        let (system, launch) = match target {
            Target::Live { zh } => (zh, None),
            Target::LiveWithLanguage {
                system_zh,
                launch_zh,
            } => (system_zh, Some(launch_zh)),
            Target::Test => unreachable!(),
        };
        let (raw, settings) = settings::load_settings(path, system, launch)?;
        serde_json::from_value::<crate::settings_live::Snapshot>(settings.clone())
            .map_err(|_| "needs_host")?;
        if raw.pointer("/hosting/enabled").and_then(Value::as_bool) == Some(true) {
            return Err("needs_host");
        }
        let now = now_ms();
        let wake = background::deadlines(path, &raw, now)?;
        if wake.host_due(now) {
            return Err("needs_host");
        }
        Ok(Self {
            raw,
            settings,
            wake,
            last_zone_check: Instant::now(),
            agents: None,
            recovery_revision: 0,
            older: HashMap::new(),
            system_zh: system,
            launch_zh: launch,
            worktrees: Worktrees::default(),
            search: Search::new(),
        })
    }

    fn registered_agents(&self) -> Value {
        let mut input = self.raw.clone();
        let mut entries = json!({"codex":{"enabled":true},"antigravity":{"enabled":true}});
        if let Some(ids) = input["detected"].as_array() {
            for id in ids.iter().filter_map(Value::as_str) {
                entries[id] = json!({"enabled":true});
            }
        }
        if let Some(overrides) = input["agentOverrides"].as_object() {
            for (id, entry) in overrides {
                if let Some(fields) = entry.as_object() {
                    for (key, value) in fields {
                        entries[id][key] = value.clone();
                    }
                }
            }
        }
        if let Some(binaries) = input["agentBinaries"].as_object() {
            for (id, path) in binaries {
                entries[id]["binaryPath"] = path.clone();
            }
        }
        input["agents"] = entries;
        input["general"] = self.settings["general"].clone();
        input
    }

    fn replay(&mut self, id: usize, page: history::HistoryReplay) -> Option<Vec<Response>> {
        if page.frames.is_empty() {
            return None;
        }
        let replies = page
            .frames
            .into_iter()
            .map(|v| serde_json::from_value(v).ok())
            .collect::<Option<Vec<Response>>>()?;
        self.older.remove(&id);
        if let Some(before) = page.older {
            self.older.insert(id, before);
        }
        Some(replies)
    }

    fn answer(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        command: &CommandLine,
        workspace: &mut Workspace,
        inbox: &mut Inbox,
    ) -> Option<Vec<Response>> {
        let id = command.id;
        let key = id.to_string();
        let response = match &command.request {
            Request::Visibility { visible } => {
                resume.visible = *visible;
                return Some(vec![]);
            }
            Request::Service {
                service,
                token,
                data,
            } if *token != 0 => {
                let frame =
                    crate::host::services::Frame::local(id, service, *token, || match *service {
                        "git" | "terminal" | "files" => {
                            workspace.service(path, &self.raw, id, service, *token, data, inbox)
                        }
                        _ => self.service(
                            path,
                            resume,
                            id,
                            service,
                            data,
                            workspace,
                            inbox.responses,
                        ),
                    })?;
                return Some(vec![Response {
                    v: VERSION,
                    update: Update::Service(frame),
                }]);
            }
            Request::AddProject { path: folder } => {
                let data = json!({"action":"addProject","path":folder});
                let result = self.service(
                    path,
                    resume,
                    0,
                    "projects",
                    &data,
                    workspace,
                    inbox.responses,
                );
                let update = match result {
                    Err("needs_host") => return None,
                    Err(reason) => {
                        Update::Failure(crate::host::live::Failure::add_project(id, reason))
                    }
                    Ok(mut result) => match serde_json::from_value(result["project"].take()) {
                        Ok(project) => Update::Project { id, project },
                        Err(_) => Update::Failure(crate::host::live::Failure::add_project(
                            id,
                            "project_add_failed",
                        )),
                    },
                };
                return Some(vec![Response { v: VERSION, update }]);
            }
            Request::Detach { epoch } => {
                if resume
                    .rows
                    .get(&key)
                    .is_some_and(|row| row["epoch"] == *epoch)
                {
                    workspace.bind(id, None);
                    self.worktrees.detach(id);
                    resume.rows.remove(&key);
                    self.older.remove(&id);
                }
                return Some(vec![]);
            }
            Request::Open { session, epoch } if resume.has_session(session) => {
                let page = history::open_with_cursor(path, id, u64::from(*epoch), session).ok()?;
                let replies = self.replay(id, page)?;
                self.worktrees.detach(id);
                workspace.bind(id, Some(session));
                resume.rows.insert(key, serde_json::to_value(command).ok()?);
                return Some(replies);
            }
            Request::Page => {
                let row = resume.rows.get(&key)?;
                let before = *self.older.get(&id)?;
                let page = history::page_with_cursor(
                    path,
                    id,
                    row["epoch"].as_u64()?,
                    row["session"].as_str()?,
                    before,
                )
                .ok()?;
                return self.replay(id, page);
            }
            Request::CheckAgent {
                agent,
                token,
                preview: false,
                accept: None,
                ..
            } => {
                let found = self
                    .agents
                    .as_ref()?
                    .get("agents")?
                    .as_array()?
                    .iter()
                    .find(|row| {
                        row["id"] == *agent
                            && (row["state"] == "available" || row["state"] == "unchecked")
                    })?;
                self.worktrees.detach(id);
                workspace.bind(id, None);
                let reply = json!({"v":VERSION,"op":"agent","id":id,"token":token,"agent":found});
                resume.rows.insert(key, serde_json::to_value(command).ok()?);
                reply
            }
            _ => return None,
        };
        Some(vec![serde_json::from_value(response).ok()?])
    }
}

// No periodic polling when there is no scheduled work. Recheck wall time
// after sleep/resume or a clock change while a deadline is outstanding.
fn next_command(
    requests: &Receiver<CommandLine>,
    wake: Option<i64>,
    viewer: Option<Instant>,
) -> Option<CommandLine> {
    let clock = wake
        .map(|when| Duration::from_millis(when.saturating_sub(now_ms()).clamp(0, 30_000) as u64));
    let expiry = viewer.map(|when| when.saturating_duration_since(Instant::now()));
    let Some(wait) = clock.into_iter().chain(expiry).min() else {
        return requests.recv_blocking().ok();
    };
    if wait.is_zero() {
        return None;
    }
    // Return to the broker even for an early timeout so it can detect a
    // change to the system time zone while a wall-clock alarm is pending.
    smol::block_on(smol::future::race(
        async { requests.recv().await.ok() },
        async {
            smol::Timer::after(wait).await;
            None
        },
    ))
}

fn emit(responses: &Sender<Event>, response: Response) -> ResultOf<()> {
    responses
        .send_blocking(Ok(response))
        .map_err(|_| DISCONNECTED)
}

fn native(responses: &Sender<Event>) -> ResultOf<()> {
    emit(
        responses,
        Response {
            v: VERSION,
            update: Update::Native,
        },
    )
}

pub(super) fn run(
    target: Target,
    profile: Option<PathBuf>,
    requests: &Receiver<CommandLine>,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    let path = resolve_profile(profile.as_deref(), cfg!(feature = "bundled-host"))?;
    let _broker = BrokerLock::acquire(&path)?;
    let mut resume = Resume::new(None);
    let mut initial = true;
    let terminals = Workspace::terminals(responses);
    while !requests.is_closed() {
        let lock = ProfileLock::acquire(&path)?;
        let mut inbox = Inbox {
            requests,
            responses,
            queued: VecDeque::new(),
        };
        let mut workspace = Workspace::new(responses, terminals.clone());
        let mut local = Local::load(target, &path).ok();
        let mut raw = local
            .as_ref()
            .map(|l| l.raw.clone())
            .unwrap_or_else(|| json!({}));
        if initial && std::env::args_os().any(|arg| arg == "--debug-run") {
            local = None;
        }
        if initial && local.is_some() {
            let initial_data = catalog::catalog(&path).ok().and_then(|data| {
                let resume = Resume::new(Some(&data));
                workspace.directory = Directory::from_catalog(&data, &resume);
                let response = serde_json::from_value::<Response>(data).ok()?;
                Some((resume, response))
            });
            if let Some((seed, catalog)) = initial_data {
                resume = seed;
                native(responses)?;
                emit(responses, catalog)?;
            } else {
                local = None;
            }
        } else if local.is_some() {
            if let Ok(data) = catalog::catalog(&path) {
                workspace.directory = Directory::from_catalog(&data, &resume);
                native(responses)?;
                if let Some(seed) = resume.git.take() {
                    Workspace::invalidate(responses, seed)
                }
            } else {
                local = None
            }
        }
        if let Some(mut services) = local {
            if let Some(state) = resume.worktrees.take() {
                services.worktrees.restore(state)?;
            }
            services.agents = agents::agents(&path, &services.registered_agents()).ok();
            let mut ready = !initial;
            if initial
                && let Some(data) = &services.agents
                && let Ok(response) = serde_json::from_value(data.clone())
            {
                emit(responses, response)?;
                ready = true;
            }
            while ready && !requests.is_closed() {
                if !services.poll_deadlines(&path, responses)? {
                    break;
                }
                let viewer_deadline = workspace.files.viewer_deadline(Instant::now());
                let Some(command) = inbox
                    .queued
                    .pop_front()
                    .or_else(|| next_command(requests, services.wake.next(), viewer_deadline))
                else {
                    // The clock expired or the sender closed. Recheck both
                    // before deciding whether the sidecar is needed.
                    continue;
                };
                if requests.is_closed() {
                    break;
                }
                match services.answer(&path, &mut resume, &command, &mut workspace, &mut inbox) {
                    Some(replies) => {
                        for reply in replies {
                            emit(responses, reply)?;
                        }
                    }
                    None => {
                        inbox.queued.push_front(command);
                        break;
                    }
                }
            }
            resume.worktrees = services.worktrees.resume();
            resume.search_archives = services.search.export_archives(now_ms() as u64);
            raw = services.raw;
        }
        if !requests.is_closed() {
            resume.viewer = workspace.files.take_viewer(now_ms() as u64);
        }
        resume.git = workspace.git.resume();
        drop(workspace);
        lock.release()?;
        if requests.is_closed() {
            break;
        }
        let Some(state) = sidecar(
            target,
            profile.as_deref(),
            &path,
            requests,
            responses,
            resume,
            inbox.queued,
            Arc::new(Bridge::new(&path, raw, terminals.clone())),
        )?
        else {
            break;
        };
        resume = state;
        initial = false;
    }
    Ok(())
}

struct Inbox<'a> {
    requests: &'a Receiver<CommandLine>,
    responses: &'a Sender<Event>,
    queued: VecDeque<CommandLine>,
}

impl Inbox<'_> {
    // Only input on existing PTYs and cancellation of an active Git request
    // may overtake workspace I/O. Binding changes and handoffs stay ordered.
    fn during_workspace_io(
        &mut self,
        read: impl FnOnce() -> ResultOf<Value> + Send,
        mut input: impl FnMut(&CommandLine) -> Option<Response>,
    ) -> ResultOf<Value> {
        enum Next {
            Done(ResultOf<Value>),
            Command(Option<CommandLine>),
        }
        // A refresh or visibility notification can precede the matching
        // cancel. Stop looking at any command that can rebind this row.
        let can_wait = |cmd: &CommandLine| {
            matches!(
                &cmd.request,
                Request::Visibility { .. } | Request::Service { service: "git", .. }
            )
        };
        let limit = self.requests.capacity().unwrap_or(1);
        let mut index = 0;
        while let Some(command) = self.queued.get(index).filter(|cmd| can_wait(cmd)) {
            if let Some(reply) = input(command) {
                self.queued.remove(index);
                emit(self.responses, reply)?;
            } else {
                index += 1;
            }
        }
        if index != self.queued.len() || index >= limit {
            return read();
        }
        thread::scope(|scope| {
            let (tx, done) = bounded(1);
            scope.spawn(move || {
                let _ = tx.send_blocking(read());
            });
            loop {
                let next = smol::block_on(smol::future::race(
                    async { Next::Done(done.recv().await.unwrap_or(Err("request_failed"))) },
                    async { Next::Command(self.requests.recv().await.ok()) },
                ));
                match next {
                    Next::Done(result) => return result,
                    Next::Command(Some(command)) => {
                        let defer = can_wait(&command);
                        if (self.queued.is_empty() || defer)
                            && let Some(reply) = input(&command)
                        {
                            emit(self.responses, reply)?;
                            continue;
                        }
                        self.queued.push_back(command);
                        if defer && self.queued.len() < limit {
                            continue;
                        }
                    }
                    Next::Command(None) => {}
                }
                return done.recv_blocking().unwrap_or(Err("request_failed"));
            }
        })
    }
}

enum Input {
    Command(CommandLine),
    Idle(u64, Value),
    Failed(&'static str),
    Closed,
}

fn write_requests(
    output: &mut impl Write,
    requests: &Receiver<CommandLine>,
    control: &Receiver<Input>,
    resume: Resume,
    first: impl IntoIterator<Item = CommandLine>,
    target: Target,
    path: &Path,
    bridge: Option<&Bridge>,
) -> ResultOf<Option<Resume>> {
    let mut seen = 0;
    let header = serde_json::to_vec(&resume).map_err(|_| "Invalid desktop state")?;
    if header.len() > 7 * 1024 * 1024 {
        return Err("Oversized desktop state");
    }
    output
        .write_all(&header)
        .and_then(|_| output.write_all(b"\n"))
        .and_then(|_| output.flush())
        .map_err(|_| "Agent host write failed")?;
    drop(header);
    drop(resume);
    let mut first = first.into_iter();
    while !requests.is_closed() {
        let input = if let Some(request) = first.next() {
            Input::Command(request)
        } else {
            smol::block_on(smol::future::race(
                async {
                    requests
                        .recv()
                        .await
                        .map(Input::Command)
                        .unwrap_or(Input::Closed)
                },
                async { control.recv().await.unwrap_or(Input::Failed(DISCONNECTED)) },
            ))
        };
        if requests.is_closed() {
            break;
        }
        match input {
            Input::Command(command) => {
                if let Some(bridge) = bridge {
                    bridge.remember(&command)?;
                }
                write_frame(output, &command).map_err(|_| "Agent host write failed")?;
                seen += 1;
            }
            Input::Idle(ack, state) => {
                // Ignore stale receipts and keep JS running for enabled listeners
                // or a profile which requires migrations before native access.
                if ack == seen
                    && requests.is_empty()
                    && Local::load(target, path)
                        .is_ok_and(|services| services.wake.next().is_none_or(|at| at > now_ms()))
                {
                    return serde_json::from_value(state)
                        .map(Some)
                        .map_err(|_| "Invalid desktop state");
                }
            }
            Input::Closed => break,
            Input::Failed(error) => return Err(error),
        }
    }
    Ok(None)
}

fn sidecar(
    target: Target,
    profile: Option<&Path>,
    path: &Path,
    requests: &Receiver<CommandLine>,
    responses: &Sender<Event>,
    resume: Resume,
    first: VecDeque<CommandLine>,
    bridge: Arc<Bridge>,
) -> ResultOf<Option<Resume>> {
    let mut child = spawn(target, profile, true)?;
    let mut input = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut output = BufWriter::new(child.stdin.take().expect("piped stdin"));
    let (signals, control) = bounded(2);
    let tx = responses.clone();
    let incoming = bridge.clone();
    let reader = thread::spawn(move || {
        let mut line = Vec::new();
        while !signals.is_closed() && !tx.is_closed() {
            match read_frame(&mut input, &mut line, true) {
                Ok(Response {
                    update: Update::Quiescent { seen, resume },
                    ..
                }) => {
                    let _ = signals.try_send(Input::Idle(seen, resume));
                }
                Ok(mut response) => {
                    if let Err(reason) = incoming.receive(&mut response) {
                        let _ = signals.send_blocking(Input::Failed(reason));
                        break;
                    }
                    if tx.send_blocking(Ok(response)).is_err() {
                        break;
                    }
                }
                Err(reason) => {
                    let _ = signals.send_blocking(Input::Failed(reason));
                    break;
                }
            }
        }
        drop(signals);
        io::copy(&mut input, &mut io::sink()).map_err(|_| "Failed to drain agent host output")?;
        Ok(())
    });
    let result = write_requests(
        &mut output,
        requests,
        &control,
        resume,
        first,
        target,
        path,
        Some(&bridge),
    );
    control.close();
    drop(output.into_parts());
    let stopped = reap(target, child, reader);
    let next = result?;
    stopped?;
    Ok(next)
}

#[cfg(test)]
mod integration;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn receive(connection: &Connection, seconds: u64) -> Update {
        smol::block_on(smol::future::race(
            async {
                connection
                    .events
                    .recv()
                    .await
                    .expect("host channel")
                    .expect("host event")
                    .update
            },
            async {
                smol::Timer::after(Duration::from_secs(seconds)).await;
                panic!("host event timed out")
            },
        ))
    }

    fn service(connection: &Connection, action: &str, token: u32) {
        connection
            .commands
            .send_blocking(CommandLine {
                v: VERSION,
                id: 0,
                request: Request::Service {
                    service: "settings",
                    token,
                    data: json!({"action":action}),
                },
            })
            .unwrap();
    }

    pub(super) fn cold(parent: &Path) -> Connection {
        let path = resolve_profile(Some(parent), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        let local = Local::load(Target::Live { zh: false }, &path).expect("read native settings");
        let agents = agents::agents(&path, &local.registered_agents()).expect("native agents");
        serde_json::from_value::<Response>(agents).expect("agents wire shape");
        let catalog = catalog::catalog(&path).expect("native catalog");
        serde_json::from_value::<Response>(catalog).expect("catalog wire shape");
        lock.release().unwrap();
        let connection = connect_command(Target::Live { zh: false }, Some(parent.to_owned()));
        assert!(matches!(receive(&connection, 5), Update::Native));
        assert!(matches!(receive(&connection, 5), Update::Catalog { .. }));
        assert!(matches!(receive(&connection, 5), Update::Agents { .. }));
        for (i, action) in ["get", "today"].into_iter().enumerate() {
            service(&connection, action, i as u32 + 1);
            assert!(matches!(receive(&connection, 5), Update::Service(_)));
        }
        assert!(matches!(BrokerLock::acquire(&path), Err("profile_busy")));
        connection
    }

    pub(super) fn finish(connection: Connection) {
        connection.close();
        connection.exited.recv_blocking().unwrap().unwrap();
    }

    #[test]
    fn cold_and_reopened_profiles_read_locally_and_keep_exclusive_ownership() {
        let root = tempfile::tempdir().unwrap();
        finish(cold(root.path()));
        let path = resolve_profile(Some(root.path()), false).unwrap();
        std::fs::write(path.join("settings.json"), r#"{"version":1,"onboarding":{"done":true,"step":"agents"},"general":{"language":"zh-CN"}}"#).unwrap();
        finish(cold(root.path()));
    }

    #[test]
    fn idle_receipt_crossing_a_new_command_cannot_retire_the_host() {
        let root = tempfile::tempdir().unwrap();
        let (tx, rx) = bounded(1);
        let (control, events) = bounded(2);
        control.try_send(Input::Idle(0, Value::Null)).ok().unwrap();
        control.try_send(Input::Closed).ok().unwrap();
        let first = CommandLine {
            v: VERSION,
            id: 0,
            request: Request::Visibility { visible: false },
        };
        let mut output = vec![];
        let reply = write_requests(
            &mut output,
            &rx,
            &events,
            Resume::new(None),
            Some(first),
            Target::Live { zh: false },
            root.path(),
            None,
        )
        .unwrap();
        assert!(reply.is_none());
        assert_eq!(output.iter().filter(|&&c| c == b'\n').count(), 2);
        drop(tx);
    }

    #[test]
    #[ignore = "runs the real development host and waits for its idle timeout"]
    fn local_service_wakes_parks_and_wakes_again() {
        let root = tempfile::tempdir().unwrap();
        let connection = cold(root.path());
        for cycle in 0..2 {
            service(&connection, "workflowSettings", cycle + 3);
            loop {
                match receive(&connection, 150) {
                    Update::Catalog { .. } => break,
                    Update::Error { error, .. } => panic!("sidecar startup: {error}"),
                    _ => {}
                }
            }
            eprintln!("sidecar {} connected", cycle + 1);
            let expected = cycle + 1;
            let saved = integration::ask(
                &connection,
                "ssh",
                20 + cycle,
                json!({
                    "action": "setEnabled", "enabled": false, "expectedRevision": expected,
                }),
                true,
            )
            .unwrap();
            assert_eq!(saved["revision"], expected + 1);
            if cycle == 0 {
                let start = Instant::now();
                loop {
                    assert!(start.elapsed() < Duration::from_secs(105));
                    if matches!(receive(&connection, 95), Update::Native) {
                        break;
                    }
                }
                eprintln!("native ownership reacquired after {:?}", start.elapsed());
                let current = integration::ask(
                    &connection,
                    "ssh",
                    30,
                    json!({
                        "action": "refresh"
                    }),
                    false,
                )
                .unwrap();
                assert_eq!(current["revision"], saved["revision"]);
                let path = resolve_profile(Some(root.path()), false).unwrap();
                assert!(matches!(ProfileLock::acquire(&path), Err("profile_busy")));
            }
        }
        finish(connection);
    }
}
