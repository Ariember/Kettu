//! One desktop connection survives any number of local sidecar lifetimes.
//! Only the host thread touches the profile, SQLite, or the child pipes.
mod access;
mod admin;
mod attachments;
mod automation;
mod board;
mod bridge_install;
mod browser;
mod cloud;
mod computer;
mod devices;
mod handoff;
mod insights;
mod linkpreview;
mod listeners;
mod migration;
mod providers;
mod publishing;
mod rd;
mod remote;
mod roles;
mod selection;
mod services;
mod sharing;
mod sideagents;
mod sidechat;
mod tools;
mod turn_edits;
mod turns;
mod webhooks;
mod workspace;
use super::super::Request;
use super::*;
use kettu_host_core::desktop::{
    account, agents, background, catalog, files, history,
    management::{Management, prepared},
    profile::{BrokerLock, ProfileLock, resolve_profile},
    schedules,
    search::Search,
    settings,
    ssh::Ssh,
    usage,
    worktrees::Worktrees,
};
use listeners::{Listeners, direct::Direct};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use workspace::{Bridge, Directory, Workspace};

type ResultOf<T> = Result<T, &'static str>;
const DISCONNECTED: &str = "Agent host disconnected";
const OUTPUT_CLOSED: &str = "Desktop event channel closed";

#[derive(Deserialize, Serialize)]
struct Resume {
    #[serde(
        skip_deserializing,
        rename = "routineRuns",
        skip_serializing_if = "Vec::is_empty"
    )]
    routine_runs: Vec<schedules::RoutineClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<account::DesktopResume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prepared: Option<prepared::PreparedResume>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<Value>,
    visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    present: Option<bool>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    loopback: Option<listeners::Ports>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    direct: Option<listeners::direct::Handoff>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hosts: Option<remote::State>,
    #[serde(
        default,
        rename = "browserFocus",
        skip_serializing_if = "Option::is_none"
    )]
    browser_focus: Option<browser::Focus>,
}

impl Resume {
    fn preparation_scope<'a>(&'a self, raw: &'a Value) -> prepared::Restrictions<'a> {
        prepared::Restrictions {
            projects: &self.projects,
            sessions: &self.sessions,
            management: Some(&self.archives),
            settings: Some(raw),
        }
    }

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
            account: None,
            prepared: None,
            routine_runs: Vec::new(),
            projects: handles("projects", "path"),
            sessions: handles("sessions", "id"),
            archives: Management::default(),
            search_archives: None,
            viewer: None,
            native_theme_icons: None,
            rows: HashMap::new(),
            preview: None,
            visible: true,
            present: None,
            loopback: None,
            direct: None,
            git: None,
            worktrees: None,
            ssh_revision: None,
            hosts: None,
            browser_focus: None,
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

fn registered_agents(raw: &Value) -> Value {
    let mut input = raw.clone();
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
    input
}

struct Local {
    raw: Value,
    settings: Value,
    wake: background::Deadlines,
    routine_runs: Vec<schedules::RoutineClaim>,
    last_zone_check: Instant,
    agents: Option<Value>,
    preview: Option<selection::Preview>,
    draft_agents: HashMap<usize, Value>,
    lengths: HashMap<usize, usize>,
    turns: turns::Turns,
    access: access::State,
    admin: admin::State,
    attachments: attachments::State,
    board: board::State,
    board_live: board::live::LiveRegistry,
    bridge_install: bridge_install::State,
    computer: computer::State,
    permissions: settings::permissions::Permissions,
    devices: devices::State,
    handoff: handoff::State,
    insights: insights::State,
    linkpreview: linkpreview::State,
    migration: migration::State,
    providers: providers::State,
    publishing: publishing::State,
    rd: rd::State,
    sharing: sharing::State,
    sideagents: sideagents::State,
    sidechat: sidechat::State,
    turn_edits: turn_edits::State,
    tool_state: tools::State,
    memories: kettu_host_core::desktop::memory::Journal,
    automation: automation::Automation,
    cloud: cloud::Cloud,
    webhooks: webhooks::Hooks,
    star: settings::star::Star,
    recovery_revision: u64,
    older: HashMap<usize, u64>,
    system_zh: bool,
    launch_zh: Option<bool>,
    worktrees: Worktrees,
    search: Search,
    hosting: kettu_host_core::desktop::hosting::Hosting,
    direct: Option<Direct>,
    listener_status: Option<kettu_host_core::desktop::market::MarketListenerStatus>,
    ssh: Ssh,
    ssh_check: Option<remote::Check>,
    hosts: Option<remote::Hosts>,
    remote_ports: remote::Ports,
    prepared: Value,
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
        let mut direct = Direct::plan(path, &raw)?;
        let mut hosting = kettu_host_core::desktop::hosting::Hosting::default();
        let web_root = if cfg!(feature = "bundled-host") {
            std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.join("runtime/web")))
        } else {
            let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../out");
            let root = out.join("web");
            Some(if root.is_dir() {
                root
            } else {
                out.join("desktop-web")
            })
        };
        if let Some(listener) = &mut direct {
            listener.set_web_root(web_root.clone());
        }
        hosting.set_web_root(web_root);
        let now = now_ms();
        let wake = if cfg!(feature = "compat-host") {
            background::broker_deadlines(path, &raw, now)?
        } else {
            background::standalone_deadlines(path, &raw, now, false, false, None)?
        };
        if wake.host_due(now) {
            return Err("needs_host");
        }
        Ok(Self {
            raw,
            settings,
            wake,
            last_zone_check: Instant::now(),
            agents: None,
            preview: None,
            draft_agents: HashMap::new(),
            lengths: HashMap::new(),
            turns: turns::Turns::default(),
            access: Default::default(),
            admin: Default::default(),
            attachments: Default::default(),
            board: Default::default(),
            board_live: Default::default(),
            bridge_install: Default::default(),
            computer: Default::default(),
            permissions: Default::default(),
            devices: Default::default(),
            handoff: Default::default(),
            insights: Default::default(),
            linkpreview: Default::default(),
            migration: Default::default(),
            providers: Default::default(),
            publishing: Default::default(),
            rd: Default::default(),
            sharing: Default::default(),
            sideagents: Default::default(),
            sidechat: Default::default(),
            turn_edits: Default::default(),
            tool_state: tools::State::default(),
            memories: Default::default(),
            automation: Default::default(),
            cloud: Default::default(),
            webhooks: Default::default(),
            star: settings::star::Star::default(),
            recovery_revision: 0,
            older: HashMap::new(),
            system_zh: system,
            launch_zh: launch,
            worktrees: Worktrees::default(),
            search: Search::new(),
            hosting,
            direct,
            listener_status: None,
            ssh: Ssh::default(),
            ssh_check: None,
            hosts: None,
            remote_ports: remote::Ports::default(),
            prepared: json!({}),
            routine_runs: Vec::new(),
        })
    }

    fn registered_agents(&self) -> Value {
        let mut input = registered_agents(&self.raw);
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
        if let Some(count) = replies.iter().find_map(|response| match &response.update {
            Update::Thread { messages, from, .. } => Some(*from + messages.len()),
            _ => None,
        }) {
            self.lengths.insert(id, count);
        }
        if let Some(before) = page.older {
            self.older.insert(id, before);
        }
        Some(replies)
    }

    fn answer(
        &mut self,
        lock: &ProfileLock,
        resume: &mut Resume,
        command: &CommandLine,
        workspace: &mut Workspace,
        inbox: &mut Inbox,
    ) -> Option<Vec<Response>> {
        let path = lock.profile_dir();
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
                if *service == "ssh"
                    && let Some(replies) = self.ssh_command(path, resume, id, *token, data)
                {
                    return Some(replies);
                }
                if *service == "settings" && data["action"] == "builtinReply" {
                    self.tool_state.browser_reply(id, data, inbox.responses);
                    return Some(vec![]);
                }
                if *service == "account" && self.start_cloud_request(path, id, *token, data) {
                    return Some(vec![]);
                }
                if *service == "board" && self.start_board_sync(path, resume, id, *token, data) {
                    return Some(vec![]);
                }
                if *service == "insights" && self.start_insight(path, resume, id, *token, data) {
                    return Some(vec![]);
                }
                if *service == "sharing" && self.start_sharing_install(path, id, *token, data) {
                    return Some(vec![]);
                }
                if *service == "providers" && self.start_provider_request(path, id, *token, data) {
                    return Some(vec![]);
                }
                if *service == "settings" && self.start_publishing_request(path, id, *token, data) {
                    return Some(vec![]);
                }
                if *service == "sideagents"
                    && self.start_side_steer(path, resume, id, *token, data, inbox.responses)
                {
                    return Some(vec![]);
                }
                if *service == "queueundo"
                    && self.start_steer(path, resume, id, *token, data, inbox.responses)
                {
                    return Some(vec![]);
                }
                let started = match *service {
                    "migration" if data["action"] == "migration.scan" => {
                        Some(self.start_scan(path, id, *token, data, inbox.responses))
                    }
                    "linkpreview" => Some(self.start_preview(path, resume, id, *token, data)),
                    _ => None,
                };
                if let Some(started) = started {
                    let Err(error) = started else {
                        return Some(vec![]);
                    };
                    let frame =
                        crate::host::services::Frame::local(id, service, *token, || Err(error))?;
                    return Some(vec![Response {
                        v: VERSION,
                        update: Update::Service(frame),
                    }]);
                }
                let frame =
                    crate::host::services::Frame::local(id, service, *token, || match *service {
                        "git" | "terminal" | "files" => {
                            workspace.service(path, &self.raw, id, service, *token, data, inbox)
                        }
                        "search" => self.search.service_owned(
                            lock,
                            data,
                            resume.bound(id),
                            &resume.sessions,
                            now_ms() as u64,
                            None,
                        ),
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
                self.draft_agents.remove(&id);
                if resume.preview.as_ref().is_some_and(|req| req["id"] == id) {
                    resume.preview = None;
                    self.preview = None;
                }
                if resume
                    .rows
                    .get(&key)
                    .is_some_and(|row| row["epoch"] == *epoch)
                {
                    self.tool_state.close_row(id, inbox.responses);
                    self.detach_services(id);
                    workspace.bind(id, None);
                    self.worktrees.detach(id);
                    resume.rows.remove(&key);
                    self.older.remove(&id);
                    self.lengths.remove(&id);
                }
                return Some(vec![]);
            }
            Request::Open { session, epoch } if resume.has_session(session) => {
                if self.turns.owns(session) {
                    return self.turn_command(path, resume, command, workspace, inbox);
                }
                let page = history::open_with_cursor(path, id, u64::from(*epoch), session).ok()?;
                let replies = self.replay(id, page)?;
                self.draft_agents.remove(&id);
                self.worktrees.detach(id);
                workspace.bind(id, Some(session));
                resume.rows.insert(key, serde_json::to_value(command).ok()?);
                return Some(replies);
            }
            Request::Page => {
                if resume
                    .bound(id)
                    .is_some_and(|session| self.turns.owns(session))
                {
                    return self.turn_command(path, resume, command, workspace, inbox);
                }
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
            Request::SideAsk { .. }
            | Request::SideStop { .. }
            | Request::SideClear { .. }
            | Request::SideUnqueue { .. } => {
                return self.side_command(path, resume, command, inbox.responses);
            }
            Request::Create { .. }
            | Request::Prompt { .. }
            | Request::Queue { .. }
            | Request::Unqueue { .. }
            | Request::SendNow { .. }
            | Request::Resume
            | Request::Cancel
            | Request::Choose { .. } => {
                return self.turn_command(path, resume, command, workspace, inbox);
            }
            Request::CheckAgent { token, .. } => {
                match self.select_agent(path, resume, workspace, command) {
                    Ok(agent) => agent,
                    Err("needs_host") => return None,
                    Err(error) => {
                        json!({"v":VERSION,"op":"failure","action":"checkagent","id":id,"token":token,"error":error})
                    }
                }
            }
            _ => return None,
        };
        Some(vec![serde_json::from_value(response).ok()?])
    }
}

// No periodic polling when there is no scheduled work. Recheck wall time
// after sleep/resume or a clock change while a deadline is outstanding.
enum Next {
    Command(CommandLine),
    Worktree(String),
    Hosts(remote::Message),
    Ssh(Option<Value>),
    RemoteReport(remote::Report),
    Star,
    Turn(u64),
    QueueExpiry(usize, String),
    Preview(linkpreview::Completion),
    Scan(usize, u32, ResultOf<Value>),
    Tool(tools::Call),
    Webhook(webhooks::Call),
    Tick,
    Activate,
}

fn next_command(
    requests: &Receiver<CommandLine>,
    changes: &Receiver<Next>,
    hosts: Option<&remote::Hosts>,
    wake: Option<i64>,
    viewer: Option<Instant>,
    listeners: Option<&mut Listeners>,
) -> ResultOf<Next> {
    let clock = wake
        .map(|when| Duration::from_millis(when.saturating_sub(now_ms()).clamp(0, 30_000) as u64));
    let expiry = viewer.map(|when| when.saturating_duration_since(Instant::now()));
    let wait = clock.into_iter().chain(expiry).min();
    if wait.is_some_and(|w| w.is_zero()) {
        return Ok(Next::Tick);
    }
    // Return to the broker even for an early timeout so it can detect a
    // change to the system time zone while a wall-clock alarm is pending.
    smol::block_on(smol::future::race(
        smol::future::race(
            async {
                Ok(requests
                    .recv()
                    .await
                    .map(Next::Command)
                    .unwrap_or(Next::Tick))
            },
            smol::future::race(
                async { changes.recv().await.map_err(|_| DISCONNECTED) },
                async { remote::next(hosts).await.map(Next::Hosts) },
            ),
        ),
        async {
            let tick = async {
                if let Some(wait) = wait {
                    smol::Timer::after(wait).await;
                    Ok(Next::Tick)
                } else {
                    std::future::pending().await
                }
            };
            match listeners {
                Some(ports) => {
                    smol::future::race(tick, async {
                        ports.wake().await?;
                        Ok(Next::Activate)
                    })
                    .await
                }
                None => tick.await,
            }
        },
    ))
}

fn emit(responses: &Sender<Event>, response: Response) -> ResultOf<()> {
    responses
        .send_blocking(Ok(response))
        .map_err(|_| OUTPUT_CLOSED)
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
    let result = serve_profile(target, profile, &path, requests, responses);
    schedules::clear_runtime_state(&path);
    kettu_host_core::desktop::jobs::clear_profile_state(&path);
    account::take_resume(&path);
    // close() shuts the command channel first and releases blocked event senders.
    // A final summary can race that close after the turn was durably committed.
    match result {
        Err(OUTPUT_CLOSED) if requests.is_closed() => Ok(()),
        result => result,
    }
}

// A request outside the native contract must settle its own UI state. Never
// close a live session or retry a mutation through another runtime.
fn unsupported(command: &CommandLine) -> ResultOf<Response> {
    let id = command.id;
    let update = match &command.request {
        Request::Service { service, token, .. } => Update::Service(
            crate::host::services::Frame::local(id, service, *token, || Err("unsupported_op"))
                .ok_or("invalid_request")?,
        ),
        Request::Records { token, .. } => Update::Records {
            id,
            token: *token,
            text: None,
            omitted: 0,
        },
        Request::WorkingDiff { token, .. } => Update::WorkingDiff {
            id,
            token: *token,
            result: crate::thread::WorkingDiff::Failed,
        },
        _ => {
            let request = serde_json::to_value(command).map_err(|_| "invalid_request")?;
            return serde_json::from_value(json!({
                "v":VERSION,"op":"failure","id":id,"action":request["op"],
                "token":request["token"],"epoch":request["epoch"],"entry":request["entry"],"error":"unsupported_op"
            })).map_err(|_|"invalid_request");
        }
    };
    Ok(Response { v: VERSION, update })
}

fn serve_profile(
    target: Target,
    profile: Option<PathBuf>,
    path: &Path,
    requests: &Receiver<CommandLine>,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    let mut resume = Resume::new(None);
    let mut initial = true;
    let mut listeners = None;
    let mut resident: Option<remote::Hosts> = None;
    let ports = remote::Ports::default();
    let terminals = Workspace::terminals(responses);
    while !requests.is_closed() {
        let lock = ProfileLock::acquire(path)?;
        let mut inbox = Inbox {
            requests,
            responses,
            queued: VecDeque::new(),
        };
        let mut workspace = Workspace::new(responses, terminals.clone());
        let mut direct_relays = Vec::new();
        let compatible = cfg!(feature = "compat-host");
        let mut local = match Local::load(target, path) {
            Ok(local) => Some(local),
            Err(_) if compatible => None,
            Err("needs_host") => return Err("unsupported_op"),
            Err(reason) => return Err(reason),
        };
        let mut raw = local
            .as_ref()
            .map(|l| l.raw.clone())
            .unwrap_or_else(|| json!({}));
        if compatible && initial && std::env::args_os().any(|arg| arg == "--debug-run") {
            local = None;
        }
        if initial && local.is_some() {
            let initial_data = catalog::catalog(path).ok().and_then(|data| {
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
            if let Ok(data) = catalog::catalog(path) {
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
            services.remote_ports = ports.clone();
            if let Some(hosts) = resident.take() {
                services.hosts = Some(hosts);
                resume.hosts = None;
            }
            if let Some(held) = resume.prepared.take() {
                services.prepared =
                    prepared::restore_local_state(held, &resume.preparation_scope(&services.raw))?;
            }
            if let Some(state) = resume.account.take() {
                account::restore_resume(path, state)?;
            }
            let star_events = services.turns.wake.clone();
            services.star.on_changed(move || {
                let _ = star_events.try_send(Next::Star);
            });
            let changes = services.turns.wake.clone();
            let pending = services.turns.pending.clone();
            services.worktrees.on_setup_changed(move |worktree| {
                let _ = changes.try_send(Next::Worktree(worktree));
            });
            if let Some(state) = resume.worktrees.take() {
                services.worktrees.restore(state)?;
            }
            services.agents = agents::agents(path, &services.registered_agents()).ok();
            let mut publish_agents = initial;
            let mut handoff = false;
            if let Some(direct) = &mut services.direct {
                match direct.start(services.turns.wake.clone()) {
                    Ok(()) => {
                        if direct.persist_port(path, &services.raw)? {
                            services.reload_settings(path);
                        }
                    }
                    Err("listener_bind_failed" | "needs_host") if compatible => handoff = true,
                    Err("listener_bind_failed" | "needs_host") => {
                        eprintln!("Direct hosting could not bind its configured listener.");
                        services.direct = None;
                    }
                    Err(error) => return Err(error),
                }
            }
            let mut deferred = VecDeque::new();
            services.resume_publishing(path, responses)?;
            while !requests.is_closed() {
                let config = background::Loopback::from_profile(&services.raw)?;
                if !handoff {
                    match Listeners::reconcile(&mut listeners, path, config, !compatible) {
                        Ok(()) => {}
                        // Let the service report a port conflict and perform its
                        // bounded bind retries. No request has been dispatched.
                        Err("listener_bind_failed") if compatible => handoff = true,
                        Err("listener_bind_failed") => {
                            eprintln!("The local CLI or MCP port is unavailable.")
                        }
                        Err(error) => return Err(error),
                    }
                }
                if let Some(ports) = &listeners {
                    ports.set_hot(false);
                }
                services.listener_status = listeners.as_ref().map(Listeners::market_status);
                if services.turns.tool_ports().next().is_some() {
                    services
                        .listener_status
                        .get_or_insert_with(Default::default)
                        .builtin_running = true;
                }
                services.remote_ports.set(
                    [
                        listeners.as_ref().map_or(0, Listeners::bound_port),
                        services
                            .listener_status
                            .as_ref()
                            .and_then(|s| s.external_http_port)
                            .unwrap_or(0),
                        services.direct.as_ref().map_or(0, Direct::bound_port),
                    ]
                    .into_iter()
                    .chain(services.turns.tool_ports()),
                );
                if publish_agents {
                    let Some(response) = services
                        .agents
                        .clone()
                        .and_then(|v| serde_json::from_value(v).ok())
                    else {
                        break;
                    };
                    emit(responses, response)?;
                    publish_agents = false;
                }
                services.poll_providers(path, responses)?;
                services.poll_board(path, &resume, responses)?;
                services.poll_insights(path, &resume, responses)?;
                services.poll_sharing(path, responses)?;
                services.sync_rd_settings();
                if services
                    .board_live
                    .next_deadline_ms()
                    .is_some_and(|when| when <= now_ms())
                {
                    services
                        .board_live
                        .sweep_all(&mut services.board, now_ms() as u64);
                }
                services.poll_publishing(path, responses, handoff)?;
                services.poll_side(path, &resume, responses)?;
                services.computer.settle(&services.turns, responses)?;
                if !services.poll_cloud(path, responses, handoff)?
                    || (!handoff
                        && !services.poll_webhooks(path, &mut resume, &mut workspace, responses)?)
                    || (!handoff
                        && !services.poll_deadlines(
                            path,
                            &mut resume,
                            &mut workspace,
                            responses,
                        )?)
                {
                    if compatible {
                        handoff = true;
                    } else {
                        eprintln!(
                            "A background operation needs an unavailable service. Pausing automatic dispatch."
                        );
                        services.wake = background::Deadlines::default();
                    }
                }
                let scheduled = if handoff {
                    services.stop_webhooks(path)?;
                    if !services.worktrees.has_active_setup()
                        && !services.turns.busy()
                        && services.ssh_check.is_none()
                        && !services.hosts.as_ref().is_some_and(|hosts| hosts.checking)
                        && !services.cloud.busy()
                        && !services.board.busy()
                        && !services.providers.busy()
                        && !services.migration.busy()
                        && !services.insights.busy()
                        && !services.sharing.busy()
                        && services.linkpreview.pending == 0
                        && !services.publishing.busy()
                        && !services.sidechat.busy()
                        && !services.rd.active()
                        && !services.webhooks.busy()
                    {
                        break;
                    }
                    services.poll_active_routines()?
                } else {
                    services.wake.next()
                };
                let viewer_deadline = workspace.files.viewer_deadline(Instant::now());
                let report_deadline = if handoff {
                    None
                } else {
                    services.poll_reports()?
                };
                let command = if let Some(command) = inbox.queued.pop_front() {
                    command
                } else {
                    let wake = scheduled
                        .into_iter()
                        .chain(services.cloud.deadline().filter(|_| !handoff))
                        .chain(services.publishing.deadline().filter(|_| !handoff))
                        .chain(services.webhooks.deadline())
                        .chain(services.board_live.next_deadline_ms())
                        .chain(report_deadline)
                        .min();
                    let ports = if handoff { None } else { listeners.as_mut() };
                    match next_command(
                        requests,
                        &pending,
                        services.hosts.as_ref(),
                        wake,
                        viewer_deadline,
                        ports,
                    )? {
                        Next::Command(command) => command,
                        Next::RemoteReport(report) => {
                            services.remote_report(path, &resume, responses, report, handoff)?;
                            continue;
                        }
                        Next::Ssh(event) => {
                            services.ssh_event(&mut resume, responses, event)?;
                            continue;
                        }
                        Next::Star => {
                            services.star_changed(path, responses, false)?;
                            continue;
                        }
                        Next::Hosts(event) => {
                            if let Some(hosts) = &mut services.hosts {
                                hosts.changed(event, responses)?;
                            }
                            continue;
                        }
                        Next::Tool(call) => {
                            call.dispatch(
                                &mut services,
                                path,
                                &mut resume,
                                &mut workspace,
                                responses,
                            );
                            continue;
                        }
                        Next::Webhook(call) => {
                            if !services.webhook_call(
                                path,
                                &mut resume,
                                &mut workspace,
                                responses,
                                call,
                            )? {
                                handoff = true;
                            }
                            continue;
                        }
                        Next::Scan(id, token, result) => {
                            services.finish_scan(id, token, result, responses)?;
                            continue;
                        }
                        Next::Preview(done) => {
                            services.finish_preview(done, &resume, responses)?;
                            continue;
                        }
                        Next::QueueExpiry(id, handle) => {
                            services.expire_queue(id, &handle, responses)?;
                            continue;
                        }
                        Next::Turn(generation) => {
                            services.turn_event(
                                generation,
                                path,
                                &mut resume,
                                &mut workspace,
                                responses,
                            )?;
                            continue;
                        }
                        Next::Worktree(folder) => {
                            services.worktree_changed(
                                path,
                                &mut resume,
                                &mut workspace,
                                &folder,
                                responses,
                            )?;
                            continue;
                        }
                        Next::Activate => {
                            handoff = true;
                            continue;
                        }
                        Next::Tick => continue,
                    }
                };
                if requests.is_closed() {
                    break;
                }
                let linked = matches!(&command.request, Request::Service {service:"sessions", data, ..}
                    if data["action"] == "openLinked" && data["sessionId"].as_str().is_some_and(|id| services.turns.interactive_job(id)));
                if handoff
                    && !linked
                    && !matches!(&command.request, Request::Service {service:"migration",data,..} if data["action"]=="migration.cancelScan")
                    && !matches!(&command.request, Request::Service {service:"ssh",data,..}
                        if matches!(data["action"].as_str(), Some("claimSignIn"|"answerSignIn"|"cancelDraftProbe")))
                    && !matches!(&command.request, Request::Service {service:"settings",data,..}
                        if data["action"] == "builtinReply" || data["action"] == "sessionBrowser" && data["command"] == "builtin")
                    && !matches!(
                        command.request,
                        Request::Service {
                            service: "worktrees" | "rd" | "computer" | "sharing",
                            ..
                        } | Request::SideStop { .. }
                            | Request::Cancel
                            | Request::Choose { .. }
                            | Request::Detach { .. }
                            | Request::Open { .. }
                            | Request::Page
                    )
                {
                    deferred.push_back(command);
                    continue;
                }
                let previous = resume.bound(command.id).map(str::to_owned);
                match services.answer(&lock, &mut resume, &command, &mut workspace, &mut inbox) {
                    Some(replies) => {
                        if previous.as_deref() != resume.bound(command.id) {
                            services.detach_services(command.id);
                            services.sync_device_rows(path, &resume, responses);
                        }
                        for reply in replies {
                            emit(responses, reply)?;
                        }
                        if let Some(hosts) = services.hosts.as_mut() {
                            hosts.flush(responses)?;
                        }
                    }
                    None if !compatible => {
                        emit(responses, unsupported(&command)?)?;
                    }
                    None => {
                        deferred.push_back(command);
                        handoff = true;
                    }
                }
            }
            services.cloud.close()?;
            services.publishing.close()?;
            services.webhooks.shutdown(path)?;
            services.star.close();
            services.turns.shutdown()?;
            services.board_live.shutdown(&mut services.board);
            resume.validate_browser_focus();
            if let Some(hosts) = services.hosts.take() {
                if !requests.is_closed() && hosts.active() {
                    resident = Some(hosts);
                } else {
                    resume.hosts = Some(hosts.handoff()?);
                }
            }
            if !requests.is_closed() {
                services.worktrees.wait_for_setup_idle()?;
                while let Ok(signal) = pending.try_recv() {
                    if let Next::Worktree(folder) = signal {
                        services.worktree_changed(
                            path,
                            &mut resume,
                            &mut workspace,
                            &folder,
                            responses,
                        )?;
                    }
                }
            }
            deferred.append(&mut inbox.queued);
            inbox.queued = deferred;
            resume.worktrees = services.worktrees.resume();
            if !requests.is_closed() {
                resume.prepared = services.export_preparation(&resume, responses)?;
            }
            if !requests.is_closed()
                && let Some(direct) = services.direct.take()
            {
                resume.direct = Some(direct.handoff(&mut direct_relays)?);
            }
            resume.account = account::take_resume(path);
            services.include_queued_runs(path)?;
            resume.routine_runs = services.routine_runs;
            schedules::clear_runtime_state(path);
            kettu_host_core::desktop::jobs::clear_profile_state(path);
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
        if !compatible {
            return Err("unsupported_op");
        }
        let Some(state) = sidecar(
            target,
            profile.as_deref(),
            path,
            requests,
            responses,
            resume,
            inbox.queued,
            Arc::new(Bridge::new(path, raw, terminals.clone())),
            resident.as_mut(),
            listeners.as_mut(),
        )?
        else {
            break;
        };
        resume = state;
        drop(direct_relays);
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
    Remote(remote::Message),
    Socket(listeners::Invitation),
    Idle(u64, Value),
    Failed(&'static str),
    Closed,
}

fn write_requests(
    output: &mut impl Write,
    requests: &Receiver<CommandLine>,
    control: &Receiver<Input>,
    mut resume: Resume,
    first: impl IntoIterator<Item = CommandLine>,
    target: Target,
    path: &Path,
    bridge: Option<&Bridge>,
    mut resident: Option<(&mut remote::Hosts, &Sender<Event>)>,
    mut listeners: Option<&mut Listeners>,
) -> ResultOf<Option<Resume>> {
    let mut seen = 0;
    if let Some(ports) = listeners.as_ref() {
        ports.set_hot(true);
        resume.loopback = Some(ports.ports());
    }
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
                async {
                    let message = smol::future::race(
                        async { control.recv().await.unwrap_or(Input::Failed(DISCONNECTED)) },
                        async {
                            remote::next(resident.as_ref().map(|(hosts, _)| &**hosts))
                                .await
                                .map(Input::Remote)
                                .unwrap_or_else(Input::Failed)
                        },
                    );
                    match listeners.as_deref_mut() {
                        Some(ports) => {
                            smol::future::race(message, async {
                                ports
                                    .next()
                                    .await
                                    .map(Input::Socket)
                                    .unwrap_or_else(Input::Failed)
                            })
                            .await
                        }
                        None => message.await,
                    }
                },
            ))
        };
        if requests.is_closed() {
            break;
        }
        match input {
            Input::Remote(event) => {
                if let Some((hosts, tx)) = &mut resident {
                    hosts.changed(event, tx)?;
                }
            }
            Input::Socket(invite) => {
                write_frame(output, &invite).map_err(|_| "Agent host write failed")?;
                seen += 1;
            }
            Input::Command(command) => {
                if let Some((hosts, tx)) = &mut resident
                    && hosts.intercept(&command, tx)?
                {
                    continue;
                }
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
                    && !listeners.as_ref().is_some_and(|ports| ports.busy())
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
    resident: Option<&mut remote::Hosts>,
    listeners: Option<&mut Listeners>,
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
        resident.map(|hosts| (hosts, responses)),
        listeners,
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

    #[cfg(not(feature = "compat-host"))]
    #[test]
    fn native_profile_rejects_unhandled_requests_without_losing_ownership() {
        let parent = tempfile::tempdir().unwrap();
        let connection = cold(parent.path());
        service(&connection, "unknownOperation", 3);
        let Update::Service(rejection) = receive(&connection, 5) else {
            panic!("expected error")
        };
        let (token, reply) = rejection.service_reply();
        assert_eq!(token, 3);
        assert!(reply.is_err());
        service(&connection, "get", 4);
        let Update::Service(settings) = receive(&connection, 5) else {
            panic!("broker was replaced")
        };
        let (token, reply) = settings.service_reply();
        assert_eq!(token, 4);
        assert!(reply.is_ok());
        finish(connection);
    }

    #[test]
    fn closing_while_the_catalog_is_blocked_is_an_orderly_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let (commands, requests) = bounded(1);
        let (responses, events) = bounded(1);
        let profile = dir.path().to_owned();
        let worker = thread::spawn(move || {
            run(
                Target::Live { zh: false },
                Some(profile),
                &requests,
                &responses,
            )
        });
        let until = Instant::now() + Duration::from_secs(5);
        while events.is_empty() {
            assert!(Instant::now() < until && !worker.is_finished());
            thread::sleep(Duration::from_millis(5));
        }
        commands.close();
        events.close();
        worker.join().unwrap().unwrap();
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
            None,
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
            service(&connection, "agentAddSources", cycle + 3);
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
