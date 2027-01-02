//! Local desktop requests are settled exactly once by the profile owner.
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
mod panels;
mod providers;
mod publishing;
mod remote;
mod roles;
mod selection;
mod services;
mod sideagents;
mod sidechat;
mod thread_media;
mod tools;
mod turn_edits;
mod turns;
mod usage_db;
mod webhooks;
mod workspace;
use super::super::Request;
use super::*;
use kettu_host_core::desktop::{
    account, agents, background, catalog, files, history,
    management::{Management, prepared},
    market::oauth as mcp_oauth,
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
            projects: handles("projects", "path"),
            sessions: handles("sessions", "id"),
            archives: Management::default(),
            search_archives: None,
            viewer: None,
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
    last_zone_check: Instant,
    agents: Option<Value>,
    agent_checks: HashMap<(String, String), Value>,
    preview: Option<selection::Preview>,
    draft_agents: HashMap<usize, Value>,
    lengths: HashMap<usize, usize>,
    cli: listeners::cli::State,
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
    panels: panels::State,
    providers: providers::State,
    publishing: publishing::State,
    sideagents: sideagents::State,
    sidechat: sidechat::State,
    turn_edits: turn_edits::State,
    tool_state: tools::State,
    memories: kettu_host_core::desktop::memory::Journal,
    automation: automation::Automation,
    cloud: cloud::Cloud,
    webhooks: webhooks::Hooks,
    star: settings::star::Star,
    returned_drafts: kettu_host_core::desktop::drafts::ReturnedDrafts,
    attempted_resets: HashMap<String, i64>,
    older: HashMap<usize, u64>,
    system_zh: bool,
    launch_zh: Option<bool>,
    worktrees: Worktrees,
    search: Search,
    hosting: kettu_host_core::desktop::hosting::Hosting,
    direct: Option<Direct>,
    listener_status: Option<kettu_host_core::desktop::market::MarketListenerStatus>,
    mcp_login: mcp_oauth::Manager,
    mcp_workers: usize,
    usage_worker: Option<Sender<services::UsageJob>>,
    usage_pending: usize,
    usage_db: usage_db::Queue,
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
            .map_err(|_| "snapshot_failed")?;
        let mut direct = Direct::plan(path, &raw).unwrap_or_else(|reason| {
            // Failure to start the optional inbound listener must not prevent
            // access to the settings that repair it.
            eprintln!("Direct hosting configuration is unavailable ({reason}).");
            None
        });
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
        let wake = background::standalone_deadlines(path, &raw, now, false, false, None)?;
        Ok(Self {
            raw,
            settings,
            wake,
            last_zone_check: Instant::now(),
            agents: None,
            agent_checks: HashMap::new(),
            preview: None,
            draft_agents: HashMap::new(),
            lengths: HashMap::new(),
            cli: Default::default(),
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
            panels: Default::default(),
            providers: Default::default(),
            publishing: Default::default(),
            sideagents: Default::default(),
            sidechat: Default::default(),
            turn_edits: Default::default(),
            tool_state: tools::State::default(),
            memories: Default::default(),
            automation: Default::default(),
            cloud: Default::default(),
            webhooks: Default::default(),
            star: settings::star::Star::default(),
            returned_drafts: kettu_host_core::desktop::drafts::ReturnedDrafts::new(),
            attempted_resets: HashMap::new(),
            older: HashMap::new(),
            system_zh: system,
            launch_zh: launch,
            worktrees: Worktrees::default(),
            search: Search::new(),
            hosting,
            direct,
            listener_status: None,
            mcp_login: Default::default(),
            mcp_workers: 0,
            usage_worker: None,
            usage_pending: 0,
            usage_db: Default::default(),
            ssh: Ssh::default(),
            ssh_check: None,
            hosts: None,
            remote_ports: remote::Ports::default(),
            prepared: json!({}),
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
    ) -> ResultOf<Vec<Response>> {
        let path = lock.profile_dir();
        let id = command.id;
        let key = id.to_string();
        let response = match &command.request {
            Request::Visibility { visible } => {
                resume.visible = *visible;
                return Ok(vec![]);
            }
            Request::Service {
                service,
                token,
                data,
            } if *token != 0 => {
                if *service == "ssh"
                    && let Some(replies) = self.ssh_command(path, resume, id, *token, data)
                {
                    return Ok(replies);
                }
                if *service == "settings" && data["action"] == "builtinReply" {
                    self.tool_state.browser_reply(id, data, inbox.responses);
                    return Ok(vec![]);
                }
                if *service == "account" && self.start_cloud_request(path, id, *token, data) {
                    return Ok(vec![]);
                }
                if *service == "board" && self.start_board_sync(path, resume, id, *token, data) {
                    return Ok(vec![]);
                }
                if *service == "insights" && self.start_insight(path, resume, id, *token, data) {
                    return Ok(vec![]);
                }
                if *service == "providers" && self.start_provider_request(path, id, *token, data) {
                    return Ok(vec![]);
                }
                if *service == "settings" && self.start_publishing_request(path, id, *token, data) {
                    return Ok(vec![]);
                }
                if *service == "sideagents"
                    && self.start_side_steer(path, resume, id, *token, data, inbox.responses)
                {
                    return Ok(vec![]);
                }
                if *service == "queueundo"
                    && self.start_steer(path, resume, id, *token, data, inbox.responses)
                {
                    return Ok(vec![]);
                }
                let started = match *service {
                    "usage" if matches!(data["action"].as_str(), Some("sync" | "load")) => {
                        Some(self.start_usage_query(path, id, *token, service, data))
                    }
                    "settings"
                        if matches!(
                            data["action"].as_str(),
                            Some("sync" | "clearRecord" | "reimport")
                        ) =>
                    {
                        Some(self.start_usage_query(path, id, *token, service, data))
                    }
                    "usage"
                        if data["action"] == "refreshExternalQuotas"
                            || (data["action"] == "limits" && data["refresh"] == true) =>
                    {
                        Some(self.start_usage_refresh(path, id, *token, data))
                    }
                    "market"
                        if data["action"].as_str().is_some_and(|a| {
                            mcp_oauth::needs_worker(a)
                                || kettu_host_core::desktop::market::is_mcp_check(a)
                        }) =>
                    {
                        Some(self.start_mcp_worker(path, id, *token, data, resume.bound(id)))
                    }
                    "migration" if data["action"] == "migration.scan" => {
                        Some(self.start_scan(path, id, *token, data, inbox.responses))
                    }
                    "linkpreview" => Some(self.start_preview(path, resume, id, *token, data)),
                    _ => None,
                };
                if let Some(started) = started {
                    let Err(error) = started else {
                        return Ok(vec![]);
                    };
                    let frame =
                        crate::host::services::Frame::local(id, service, *token, || Err(error))
                            .ok_or("invalid_request")?;
                    return Ok(vec![Response {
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
                    })
                    .ok_or("invalid_request")?;
                return Ok(vec![Response {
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
                return Ok(vec![Response { v: VERSION, update }]);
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
                return Ok(vec![]);
            }
            Request::Open { session, epoch } => {
                if !resume.has_session(session) {
                    return Err("invalid_session_id");
                }
                if self.turns.owns(session) {
                    return self
                        .turn_command(path, resume, command, workspace, inbox)
                        .ok_or("snapshot_failed");
                }
                let page = if let Some(live) = self.cli.transcript(session) {
                    live.attach(path, session, resume, id, *epoch, None)?
                } else {
                    history::open_with_cursor(path, id, u64::from(*epoch), session)?
                };
                let binding = serde_json::to_value(command).map_err(|_| "invalid_request")?;
                let replies = self.replay(id, page).ok_or("snapshot_failed")?;
                self.draft_agents.remove(&id);
                self.worktrees.detach(id);
                workspace.bind(id, Some(session));
                resume.rows.insert(key, binding);
                return Ok(replies);
            }
            Request::Page => {
                let session = resume.bound(id).ok_or("invalid_session_id")?;
                if self.turns.owns(session) {
                    return self
                        .turn_command(path, resume, command, workspace, inbox)
                        .ok_or("snapshot_failed");
                }
                let row = resume.rows.get(&key).ok_or("invalid_session_id")?;
                let before = *self.older.get(&id).ok_or("not_found")?;
                let epoch = row["epoch"].as_u64().ok_or("session_not_started")?;
                let page = if let Some(live) = self.cli.transcript(session) {
                    live.attach(
                        path,
                        session,
                        resume,
                        id,
                        u32::try_from(epoch).map_err(|_| "invalid_session_id")?,
                        Some(before),
                    )?
                } else {
                    history::page_with_cursor(path, id, epoch, session, before)?
                };
                return self.replay(id, page).ok_or("snapshot_failed");
            }
            // The ACP fixture uses these operations. Live rows subscribe via
            // Open, request summaries via Requests, and compare via Git.
            Request::Watch | Request::Records { .. } | Request::WorkingDiff { .. } => {
                return Err("unsupported_op");
            }
            Request::ThreadMedia { .. } => return self.thread_media(path, resume, command),
            Request::Requests { .. } | Request::Context => {
                return self.panel_request(path, resume, command, inbox.responses);
            }
            Request::SideAsk { .. }
            | Request::SideStop { .. }
            | Request::SideClear { .. }
            | Request::SideUnqueue { .. } => {
                return self
                    .side_command(path, resume, command, inbox.responses)
                    .ok_or("request_failed");
            }
            Request::Cancel | Request::Choose { .. }
                if resume
                    .bound(id)
                    .is_some_and(|session| self.cli.transcript(session).is_some()) =>
            {
                self.cli.control(
                    resume.bound(id).ok_or("session_closed")?,
                    command,
                    resume,
                    inbox.responses,
                )?;
                return Ok(vec![]);
            }
            Request::Create { .. }
            | Request::Retry { .. }
            | Request::Prompt { .. }
            | Request::Queue { .. }
            | Request::Unqueue { .. }
            | Request::SendNow { .. }
            | Request::Resume
            | Request::Cancel
            | Request::Choose { .. } => {
                return self
                    .turn_command(path, resume, command, workspace, inbox)
                    .ok_or("request_failed");
            }
            Request::CheckAgent { token, .. } => {
                match self.select_agent(path, resume, workspace, command) {
                    Ok(Some(agent)) => agent,
                    Ok(None) => return Ok(Vec::new()),
                    Err(error) => {
                        json!({"v":VERSION,"op":"failure","action":"checkagent","id":id,"token":token,"error":error})
                    }
                }
            }
            Request::Service { .. } => return Err("invalid_request"),
        };
        Ok(vec![
            serde_json::from_value(response).map_err(|_| "snapshot_failed")?,
        ])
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
    McpLogin(Box<mcp_oauth::Progress>),
    McpWorker(usize, u32, Box<ResultOf<services::McpCompletion>>),
    Usage(usize, u32, ResultOf<usage::Refresh>),
    UsageData(crate::host::services::Frame),
    Scan(usize, u32, ResultOf<Value>),
    AgentCheck((String, String), ResultOf<Value>),
    Tool(tools::Call),
    Cli(listeners::cli::Call),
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
    let result = with_broker(&path, || {
        serve_profile(target, profile, &path, requests, responses)
    });
    // close() shuts the command channel first and releases blocked event senders.
    // A final summary can race that close after the turn was durably committed.
    match result {
        Err(OUTPUT_CLOSED) if requests.is_closed() => Ok(()),
        result => result,
    }
}

fn with_broker(path: &Path, serve: impl FnOnce() -> ResultOf<()>) -> ResultOf<()> {
    let _broker = BrokerLock::acquire(path)?;
    // Unwind the entire session before cleanup. The transport needs an explicit
    // failure because background workers can still hold event senders.
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(serve)).unwrap_or(Err(DISCONNECTED));
    schedules::clear_runtime_state(path);
    kettu_host_core::desktop::jobs::clear_profile_state(path);
    account::take_resume(path);
    result
}

// A request outside the native contract must settle its own UI state. Never
// close a live session or retry a mutation through another runtime.
fn command_error(command: &CommandLine, reason: &'static str) -> ResultOf<Response> {
    let id = command.id;
    let update = match &command.request {
        Request::Service { service, token, .. } => Update::Service(
            crate::host::services::Frame::local(id, service, *token, || Err(reason))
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
                "token":request["token"],"epoch":request["epoch"],"entry":request["entry"],"error":reason
            })).map_err(|_|"invalid_request");
        }
    };
    Ok(Response { v: VERSION, update })
}

fn needs_external_bot_host(path: &Path, request: &Request) -> bool {
    let Request::Service {
        service: "bots",
        token,
        data,
    } = request
    else {
        return false;
    };
    if *token == 0 {
        return false;
    }
    match data["action"].as_str() {
        Some("externalOptions" | "externalConnect") => {
            matches!(data["provider"].as_str(), Some("muse" | "dots"))
        }
        Some(
            "get" | "show" | "chatHistory" | "newChat" | "sendChat" | "externalRetry" | "delete",
        ) => data["botId"]
            .as_str()
            .is_some_and(|id| kettu_host_core::desktop::bots::is_external_bot(path, id)),
        _ => false,
    }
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
        // The debug runner explicitly requests the compatibility worker. A
        // failed load or request must never unlock the profile for a retry.
        let debug = compatible && initial && std::env::args_os().any(|arg| arg == "--debug-run");
        let local = if debug {
            None
        } else {
            if initial {
                // A move journal can restore the session index. Settle it
                // before consuming the interrupted-turn recovery markers.
                kettu_host_core::desktop::move_recovery::recover(path, now_ms())?;
                kettu_host_core::desktop::recovery::recover(path, now_ms())?;
            }
            Some(Local::load(target, path)?)
        };
        let mut raw = json!({});
        if let Some(mut services) = local {
            let data = catalog::catalog(path)?;
            if initial {
                resume = Resume::new(Some(&data));
            }
            workspace.directory = Directory::from_catalog(&data, &resume);
            native(responses)?;
            if initial {
                let response =
                    serde_json::from_value::<Response>(data).map_err(|_| "snapshot_failed")?;
                emit(responses, response)?;
            } else if let Some(seed) = resume.git.take() {
                Workspace::invalidate(responses, seed);
            }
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
            services.agents = Some(agents::agents(path, &services.registered_agents())?);
            let mut publish_agents = initial;
            let mut handoff = false;
            if let Some(direct) = &mut services.direct {
                match direct
                    .start(services.turns.wake.clone())
                    .and_then(|()| direct.persist_port(path, &services.raw))
                {
                    Ok(true) => services.reload_settings(path),
                    Ok(false) => {}
                    Err(reason) => {
                        services.direct = None;
                        eprintln!("Direct hosting could not start ({reason}).");
                    }
                }
            }
            services.refresh_relays(path);
            let mut deferred = VecDeque::new();
            services.resume_publishing(path, responses)?;
            while !requests.is_closed() {
                let config = background::Loopback::from_profile(&services.raw)?;
                if !handoff {
                    match Listeners::reconcile_with_dispatch(
                        &mut listeners,
                        path,
                        config,
                        !compatible,
                        Some(services.turns.wake.clone()),
                    ) {
                        Ok(()) => {}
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
                    .chain(services.turns.tool_ports())
                    .chain(services.turns.routed_ports())
                    .chain(services.cli.routed_ports()),
                );
                if publish_agents {
                    let response = services.agents.clone().ok_or("agent_unavailable")?;
                    emit(
                        responses,
                        serde_json::from_value(response).map_err(|_| "snapshot_failed")?,
                    )?;
                    publish_agents = false;
                }
                services.poll_providers(path, responses)?;
                services.poll_board(path, &resume, responses)?;
                services.poll_insights(path, &resume, responses)?;
                services.poll_hosting(path, responses)?;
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
                if !services.poll_cloud(path, responses, handoff)? {
                    eprintln!("Cloud sync paused after a local service error.");
                }
                if !handoff {
                    if !services.poll_webhooks(path, &mut resume, &mut workspace, responses)? {
                        eprintln!("Webhook delivery is unavailable.");
                    }
                    if !services.poll_deadlines(path, &mut resume, &mut workspace, responses)? {
                        eprintln!("Automatic dispatch is paused until its state changes.");
                        services.wake = background::Deadlines::default();
                    }
                }
                let scheduled = if handoff {
                    services.stop_webhooks(path)?;
                    if !services.worktrees.has_active_setup()
                        && !services.turns.busy()
                        && !services.cli.busy()
                        && services.ssh_check.is_none()
                        && services.agent_checks.is_empty()
                        && !services.hosts.as_ref().is_some_and(|hosts| hosts.checking)
                        && !services.cloud.busy()
                        && !services.board.busy()
                        && !services.providers.busy()
                        && !services.migration.busy()
                        && !services.insights.busy()
                        && services.linkpreview.pending == 0
                        && services.usage_pending == 0
                        && !services.publishing.busy()
                        && !services.sidechat.busy()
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
                        .chain(
                            services
                                .direct
                                .as_ref()
                                .map(|_| now_ms().saturating_add(500)),
                        )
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
                        Next::Cli(call) => {
                            call.dispatch(
                                &mut services,
                                path,
                                &mut resume,
                                &mut workspace,
                                responses,
                            );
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
                                eprintln!("The local webhook request could not be delivered.");
                            }
                            continue;
                        }
                        Next::Scan(id, token, result) => {
                            services.finish_scan(id, token, result, responses)?;
                            continue;
                        }
                        Next::AgentCheck(key, result) => {
                            services.finish_agent_check(&mut resume, key, result, responses)?;
                            continue;
                        }
                        Next::Preview(done) => {
                            services.finish_preview(done, &resume, responses)?;
                            continue;
                        }
                        Next::McpLogin(progress) => {
                            let events =
                                services.mcp_login.progress(path, &services.raw, *progress);
                            services::notify(responses, "market", events)?;
                            continue;
                        }
                        Next::McpWorker(id, token, result) => {
                            services.finish_mcp_worker(path, id, token, *result, responses)?;
                            continue;
                        }
                        Next::UsageData(frame) => {
                            services.usage_pending -= 1;
                            emit(
                                responses,
                                Response {
                                    v: VERSION,
                                    update: Update::Service(frame),
                                },
                            )?;
                            continue;
                        }
                        Next::Usage(id, token, result) => {
                            services.usage_pending -= 1;
                            let frame =
                                crate::host::services::Frame::local(id, "usage", token, || {
                                    let result = result?.apply(path, now_ms(), |tick| {
                                        services::notify(
                                            responses,
                                            "routines",
                                            tick.notifications,
                                        )?;
                                        services.routine_commands(
                                            path,
                                            &mut resume,
                                            &mut workspace,
                                            responses,
                                            tick.host_commands,
                                        )
                                    });
                                    services.reschedule(path);
                                    result
                                })
                                .ok_or("invalid_request")?;
                            emit(
                                responses,
                                Response {
                                    v: VERSION,
                                    update: Update::Service(frame),
                                },
                            )?;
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
                            // Listener activation is limited to compatibility builds.
                            if !compatible {
                                return Err("listener_bind_failed");
                            }
                            handoff = true;
                            continue;
                        }
                        Next::Tick => continue,
                    }
                };
                if requests.is_closed() {
                    break;
                }
                // Reuse the host that owns external accounts. Transfer the profile
                // before dispatch, never replay a request after a failed attempt.
                if !handoff && needs_external_bot_host(path, &command.request) {
                    if !external_bot_host_available(target) {
                        emit(
                            responses,
                            command_error(&command, "external_host_required")?,
                        )?;
                        continue;
                    }
                    if services.turns.busy()
                        || services.cli.busy()
                        || services.mcp_workers != 0
                        || services.mcp_login.busy()
                    {
                        emit(responses, command_error(&command, "session_busy")?)?;
                        continue;
                    }
                    handoff = true;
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
                if let Request::Service {
                    service: "market",
                    token,
                    data,
                } = &command.request
                    && *token != 0
                    && matches!(
                        data["action"].as_str(),
                        Some(
                            "rotateExternalToken"
                                | "retryBuiltinMcp"
                                | "updateExternalMcp"
                                | "updateCliAgents"
                        )
                    )
                {
                    let frame =
                        crate::host::services::Frame::local(command.id, "market", *token, || {
                            Listeners::market_request(&mut listeners, path, &mut services, data)
                        })
                        .ok_or("invalid_request")?;
                    emit(
                        responses,
                        Response {
                            v: VERSION,
                            update: Update::Service(frame),
                        },
                    )?;
                    continue;
                }
                let previous = resume.bound(command.id).map(str::to_owned);
                match services.answer(&lock, &mut resume, &command, &mut workspace, &mut inbox) {
                    Ok(replies) => {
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
                    Err(reason) => {
                        emit(responses, command_error(&command, reason)?)?;
                    }
                }
            }
            services.cloud.close()?;
            services.publishing.close()?;
            services.webhooks.shutdown(path)?;
            services.star.close();
            services.cli.shutdown();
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
                && direct.bound_port() != 0
            {
                resume.direct = Some(direct.handoff(&mut direct_relays)?);
            }
            resume.account = account::take_resume(path);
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
        if !EXTERNAL_BOT_HOST {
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
                    // Close the worker route before the final check. A CLI request
                    // that saw it open must finish on this worker.
                    if let Some(ports) = listeners.as_ref() {
                        ports.set_hot(false);
                        if ports.busy() {
                            ports.set_hot(true);
                            continue;
                        }
                    }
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

    #[test]
    fn profile_worker_panic_reports_disconnect_and_releases_ownership() {
        let parent = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(parent.path()), false).unwrap();
        let result = with_broker(&path, || {
            let _lock = ProfileLock::acquire(&path)?;
            panic!("failed to restore a session")
        });
        assert_eq!(result, Err(DISCONNECTED));
        finish(cold(parent.path()));
    }

    #[test]
    fn only_supported_external_account_requests_wake_the_host() {
        let parent = tempfile::tempdir().unwrap();
        let needs = |data| {
            needs_external_bot_host(
                parent.path(),
                &Request::Service {
                    service: "bots",
                    token: 1,
                    data,
                },
            )
        };
        assert!(needs(json!({"action":"externalOptions","provider":"muse"})));
        assert!(needs(json!({"action":"externalConnect","provider":"dots"})));
        assert!(!needs(json!({"action":"externalConnect","provider":"cue"})));
        assert!(!needs(json!({"action":"list"})));
        assert!(!needs(json!({"action":"get","botId":"bot-missing"})));
    }

    #[cfg(not(feature = "bundled-host"))]
    #[test]
    #[ignore = "starts the desktop service with a temporary profile"]
    fn external_muse_options_reach_the_account_service() {
        let parent = tempfile::tempdir().unwrap();
        let connection = cold(parent.path());
        let reply = integration::ask(
            &connection,
            "bots",
            10,
            json!({"action":"externalOptions","provider":"muse"}),
            true,
        )
        .unwrap();
        assert_eq!(reply["provider"], "muse");
        assert!(reply["options"]["muse"]["available"].is_boolean());
        assert_eq!(reply["options"]["muse"]["installed"], false);
        finish(connection);
    }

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
        assert_eq!(reply.unwrap_err(), "unsupported_op");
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
    fn discovery_does_not_transfer_the_profile_or_restart_the_worker() {
        let root = tempfile::tempdir().unwrap();
        let connection = cold(root.path());
        for token in [3, 4] {
            let choices = integration::ask(
                &connection,
                "settings",
                token,
                json!({"action":"agentAddSources"}),
                false,
            )
            .unwrap();
            assert!(choices.is_array());
            let path = resolve_profile(Some(root.path()), false).unwrap();
            assert!(matches!(ProfileLock::acquire(&path), Err("profile_busy")));
        }
        finish(connection);
    }

    #[cfg(feature = "compat-host")]
    #[test]
    #[ignore = "runs the real development host and waits for its idle timeout"]
    fn local_service_wakes_parks_and_wakes_again() {
        let root = tempfile::tempdir().unwrap();
        let connection = integration::compat_fixture(root.path());
        for cycle in 0..2 {
            let _client = integration::request_compatibility_worker(root.path());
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
