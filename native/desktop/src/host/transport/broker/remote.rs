//! Active workspaces and port forwards stay with their owning transport across
//! worker wakes. Idle links can transfer using revision and generation floors.
use super::*;
use kettu_host_core::desktop::ssh::{
    binding::{self, SavedRow},
    host_files::HostFiles,
    hub::{HubEvent, HubRequestChannel, HubState, SshHostHub, SshHostHubConfig},
    identity,
    tunnels::{LiveRemoteTunnelsOptions, TunnelsService},
    workspace::{self, WorkspaceCapabilities, Workspaces},
};
use std::{collections::BTreeSet, sync::RwLock};
mod checks;
mod pairing;
mod reports;
pub(super) use checks::Check;
pub(super) use reports::Report;

pub(super) enum Message {
    Hub(Box<HubEvent>),
    Paired(u64, ResultOf<Box<binding::pair::Pairing>>),
}

pub(super) async fn next(hosts: Option<&Hosts>) -> ResultOf<Message> {
    match hosts {
        Some(hosts) => hosts.events.recv().await.map_err(|_| DISCONNECTED),
        None => std::future::pending().await,
    }
}

const MAX_SAFE: u64 = (1 << 53) - 1;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct State {
    revision: u64,
    shown: Vec<String>,
    disconnected: BTreeSet<String>,
    generation: u64,
}

#[derive(Clone, Default)]
pub(super) struct Ports(Arc<RwLock<Vec<u16>>>);

impl Ports {
    pub(super) fn blocked(&self, port: u16) -> bool {
        self.0.read().map_or(true, |ports| ports.contains(&port))
    }

    pub fn set(&self, ports: impl IntoIterator<Item = u16>) {
        let mut blocked = self.0.write().unwrap_or_else(|e| e.into_inner());
        blocked.clear();
        blocked.extend(ports.into_iter().filter(|port| *port != 0));
    }
}

struct Link {
    row: SavedRow,
    hub: Arc<SshHostHub>,
    tunnels: Arc<TunnelsService>,
    events: Option<thread::JoinHandle<()>>,
}

impl Link {
    fn new(row: SavedRow, config: SshHostHubConfig, floor: u64, ports: &Ports) -> ResultOf<Self> {
        let hub = Arc::new(SshHostHub::new_after(config, floor).map_err(|e| e.code())?);
        row.project(&hub.snapshot())?;
        let blocked = ports.clone();
        let tunnels = Arc::new(TunnelsService::new(
            hub.clone(),
            LiveRemoteTunnelsOptions {
                is_blocked_local_port: Some(Arc::new(move |port| blocked.blocked(port))),
                ..Default::default()
            },
        ));
        Ok(Self {
            row,
            hub,
            tunnels,
            events: None,
        })
    }

    fn start(&mut self, wake: &Sender<Message>) -> ResultOf<()> {
        if self.events.is_some() {
            return self.hub.reconnect().map_err(|e| e.code());
        }
        let events = self.hub.subscribe();
        let wake = wake.clone();
        let tunnels = self.tunnels.clone();
        self.events = Some(
            thread::Builder::new()
                .name("desktop-remote-events".into())
                .spawn(move || {
                    while let Some(event) = events.recv() {
                        if let Some(event) = event.to_tunnels_event() {
                            tunnels.on_hub_event(&event);
                        }
                        if matches!(
                            event,
                            HubEvent::StateChanged { .. }
                                | HubEvent::Connected { .. }
                                | HubEvent::Disconnected { .. }
                                | HubEvent::Closed { .. }
                                | HubEvent::HostRenamed { .. }
                                | HubEvent::TerminalAccessChanged { .. }
                                | HubEvent::TerminalsRestarted { .. }
                                | HubEvent::HostEvent { .. }
                                | HubEvent::TerminalEvent { .. }
                                | HubEvent::Resync { .. }
                        ) && wake.send_blocking(Message::Hub(Box::new(event))).is_err()
                        {
                            break;
                        }
                    }
                })
                .map_err(|_| "request_failed")?,
        );
        self.hub.start_background().map_err(|e| e.code())
    }

    fn close(&mut self) -> ResultOf<()> {
        self.tunnels.close();
        self.hub.close();
        if let Some(events) = self.events.take() {
            events.join().map_err(|_| "request_failed")?;
        }
        Ok(())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if self.events.is_some() && self.close().is_err() {
            eprintln!("Remote event thread failed during shutdown");
        }
    }
}

pub(super) struct Hosts {
    pairing: pairing::Pairings,
    rd_watched: bool,
    ledger: Arc<workspace::dispatch::Ledger>,
    pub(super) checking: bool,
    check_at: i64,
    links: Vec<Link>,
    device: String,
    state: State,
    events: Receiver<Message>,
    wake: Sender<Message>,
    workspaces: Workspaces,
    files: HostFiles,
    after: Vec<Value>,
    last: Option<Value>,
}

pub(super) struct Destination {
    pub ledger: Arc<workspace::dispatch::Ledger>,
    pub device: String,
    pub host: String,
    pub generation: u64,
    pub platform: workspace::HostPlatform,
    pub channel: HubRequestChannel,
}

impl Hosts {
    pub(super) fn rd_hosts(&self) -> ResultOf<Vec<Value>> {
        self.links
            .iter()
            .take(128)
            .map(|link| {
                let snapshot = link.hub.snapshot();
                let row = link.row.project(&snapshot)?;
                let online =
                    row["online"] == true && !self.state.disconnected.contains(&link.row.id);
                Ok(json!({
                    "id":row["id"],"name":row["name"],"platform":row["platform"],
                    "online":online,"state":if online {"online"} else {"offline"},
                    "version":row["version"],"via":row["via"],
                    "supportsDataLane": online && snapshot.supports_data_lane,
                    "supportsP2p":false,"onBlockedRdRelay":false
                }))
            })
            .collect()
    }

    pub(super) fn desktop_link(&self, host: &str) -> ResultOf<(Arc<SshHostHub>, u64)> {
        let link = self
            .links
            .iter()
            .find(|link| link.row.id == host)
            .ok_or("not_found")?;
        let snapshot = link.hub.snapshot();
        if snapshot.state != HubState::Online
            || snapshot.host_id.as_deref() != Some(host)
            || !snapshot.supports_data_lane
            || self.state.disconnected.contains(host)
        {
            return Err("operation_restricted");
        }
        Ok((link.hub.clone(), snapshot.generation))
    }

    pub(super) fn handoff_hosts(&self, profile: &Path) -> ResultOf<Vec<Value>> {
        let mut targets = Vec::new();
        for link in &self.links {
            let snapshot = link.hub.snapshot();
            if !self.state.shown.contains(&link.row.id)
                || self.state.disconnected.contains(&link.row.id)
                || !link.hub.same_account(profile, snapshot.generation)
            {
                continue;
            }
            let row = link.row.project(&snapshot)?;
            targets.push(
                json!({"hostId":row["id"],"name":row["name"],"platform":row["platform"],
                "availability":"online","selectable":true}),
            );
        }
        Ok(targets)
    }

    pub(super) fn handoff_destination(&mut self, path: &Path, host: &str) -> ResultOf<Destination> {
        let target = self.destination(host)?;
        if !self.link(host)?.hub.same_account(path, target.generation) {
            return Err("operation_restricted");
        }
        Ok(target)
    }

    pub(super) fn tool_targets(&self) -> ResultOf<Vec<Value>> {
        self.links
            .iter()
            .filter(|link| {
                self.state.shown.contains(&link.row.id)
                    && !self.state.disconnected.contains(&link.row.id)
            })
            .map(|link| {
                let row = link.row.project(&link.hub.snapshot())?;
                Ok(
                    json!({"host_id":link.row.id, "self":false, "name":row["name"],
                    "platform":row["platform"],"online":row["online"]}),
                )
            })
            .collect()
    }

    pub(super) fn destination(&mut self, host: &str) -> ResultOf<Destination> {
        if self.state.disconnected.contains(host) {
            return Err("not_found");
        }
        let link = self.link(host)?;
        let snapshot = link.hub.snapshot();
        let via = if link.row.is_ssh { "ssh" } else { "wsl" };
        let caps = WorkspaceCapabilities::from_hub_snapshot(&snapshot, Some(via))?;
        let platform = workspace::resolve_trusted_host_platform(&caps.raw_platform)?;
        let channel = link.hub.request_channel().map_err(|err| err.code())?;
        if channel.generation() != snapshot.generation || channel.host_id() != host {
            return Err("conflict");
        }
        Ok(Destination {
            ledger: self.ledger.clone(),
            device: self.device.clone(),
            host: host.to_owned(),
            generation: snapshot.generation,
            platform,
            channel,
        })
    }

    pub fn open(
        path: &Path,
        _raw: &Value,
        resume: &mut Option<State>,
        ports: &Ports,
    ) -> ResultOf<Self> {
        let key = identity::load_existing_readonly(path)?;
        let rows = binding::connections(path, key.as_ref())?;
        let floor = resume.as_ref().map_or(0, |s| s.generation);
        if floor >= MAX_SAFE || resume.as_ref().is_some_and(|s| s.revision >= MAX_SAFE) {
            return Err("conflict");
        }
        // Existing pairings must be opened with their original identity. Never
        // generate a replacement key while trying an unsupported transport.
        let identity = match key {
            Some(key) => key,
            None if rows.is_empty() => {
                if !cfg!(windows) {
                    return Err("unsupported_platform");
                }
                identity::load_or_create(path)?
            }
            _ => return Err("auth_required"),
        };
        let ledger = Arc::new(workspace::dispatch::Ledger::open(
            path,
            identity.device_id(),
        )?);
        let mut links = Vec::with_capacity(rows.len());
        for (row, config) in rows {
            links.push(Link::new(row, config, floor, ports)?);
        }
        let (wake, events) = bounded(64);
        for link in &mut links {
            if link.row.starts_on_launch()
                && !resume
                    .as_ref()
                    .is_some_and(|s| s.disconnected.contains(&link.row.id))
            {
                if let Err(error) = link.start(&wake) {
                    events.close();
                    return Err(error);
                }
            }
        }
        let mut state = resume.take().unwrap_or_default();
        state
            .disconnected
            .retain(|id| links.iter().any(|link| link.row.id == *id));
        Ok(Self {
            pairing: pairing::Pairings::new(path, ports),
            ledger,
            rd_watched: false,
            checking: false,
            check_at: 0,
            links,
            device: identity.device_id().to_owned(),
            state,
            events,
            wake,
            workspaces: Workspaces::new(),
            files: HostFiles::default(),
            after: Vec::new(),
            last: None,
        })
    }

    fn snapshot(&mut self, force: bool) -> ResultOf<Option<Value>> {
        let mut rows = Vec::with_capacity(self.links.len());
        for link in &self.links {
            let mut snapshot = link.hub.snapshot();
            self.state.generation = self.state.generation.max(snapshot.generation);
            if self.state.disconnected.contains(&link.row.id) {
                snapshot.state = HubState::Disconnected;
                snapshot.last_error = None;
                snapshot.welcome = None;
            }
            rows.push(link.row.project(&snapshot)?);
        }
        let mut body = json!({
            "selfDeviceId":self.device, "hosts":rows, "pairing":self.pairing.ssh(),
            "wslAdds":self.pairing.wsl(),
            "identity":{"plainTextKey":false,"keyFailed":false,"degraded":false},
            "relay":{"enabled":false,"state":"off","candidates":[]}
        });
        // Only advertise the auto-update switch when a daemon updater owns it.
        if !force && self.last.as_ref() == Some(&body) {
            return Ok(None);
        }
        if self.state.revision >= MAX_SAFE {
            return Err("conflict");
        }
        self.state.revision += 1;
        self.state.shown = self.links.iter().map(|link| link.row.id.clone()).collect();
        self.last = Some(body.clone());
        body["revision"] = json!(self.state.revision);
        Ok(Some(body))
    }

    pub fn changed(&mut self, event: Message, responses: &Sender<Event>) -> ResultOf<()> {
        let event = match event {
            Message::Hub(event) => event,
            Message::Paired(id, result) => {
                self.finish_pairing(id, result);
                if let Some(body) = self.snapshot(false)? {
                    services::notify(responses, "hosts", vec![body])?;
                }
                return Ok(());
            }
        };
        self.files.on_hub_event(&event);
        let outcome = self.workspaces.on_hub_event(&event);
        for error in &outcome.cleanup_errors {
            eprintln!("Remote workspace cleanup failed ({error})");
        }
        services::notify(responses, "remote", outcome.notification_values())?;
        if !matches!(
            *event,
            HubEvent::HostEvent { .. }
                | HubEvent::TerminalEvent { .. }
                | HubEvent::TerminalsRestarted { .. }
        ) && let Some(body) = self.snapshot(false)?
        {
            if self.rd_watched {
                services::notify(
                    responses,
                    "rd",
                    vec![json!({"event":"hosts","hosts":self.rd_hosts()?})],
                )?;
            }
            services::notify(responses, "hosts", vec![body])?;
        }
        Ok(())
    }

    fn link(&mut self, id: &str) -> ResultOf<&mut Link> {
        if !self.state.shown.iter().any(|shown| shown == id) {
            return Err("not_found");
        }
        self.links
            .iter_mut()
            .find(|link| link.row.id == id)
            .ok_or("conflict")
    }

    pub fn active(&self) -> bool {
        self.pairing.active()
            || self.ledger.active()
            || self.files.active()
            || self.workspaces.workspace_count() != 0
            || self
                .links
                .iter()
                .any(|link| !link.tunnels.list_client_tunnels(None).is_empty())
    }

    pub fn flush(&mut self, responses: &Sender<Event>) -> ResultOf<()> {
        services::notify(responses, "remote", std::mem::take(&mut self.after))
    }

    pub fn handoff(mut self) -> ResultOf<State> {
        self.events.close();
        self.files.close();
        self.workspaces.close_all()?;
        for link in &mut self.links {
            link.close()?;
            self.state.generation = self.state.generation.max(link.hub.snapshot().generation);
        }
        Ok(std::mem::take(&mut self.state))
    }

    fn workspace(&mut self, data: &Value) -> ResultOf<Value> {
        match data["action"].as_str().ok_or("invalid_request")? {
            "open" => {
                let (host, generation) = self.workspaces.validate_open_request(data)?;
                let host = host.as_str();
                if self.state.disconnected.contains(host) {
                    return Err("not_found");
                }
                let link = self.link(host)?;
                let snapshot = link.hub.snapshot();
                if snapshot.generation != generation {
                    return Err("conflict");
                }
                let via = if link.row.is_ssh { "ssh" } else { "wsl" };
                let capabilities = WorkspaceCapabilities::from_hub_snapshot(&snapshot, Some(via))?;
                let channel = link.hub.request_channel().map_err(|err| err.code())?;
                if channel.generation() != snapshot.generation || channel.host_id() != host {
                    return Err("conflict");
                }
                let opened = self.workspaces.open(channel, capabilities, data)?;
                if let Some(code) = opened.prior_cleanup_error {
                    eprintln!("Remote workspace replacement cleanup failed ({code})");
                }
                self.after.extend(opened.notification_values());
                Ok(opened.reply)
            }
            "send" => {
                let sent = self.workspaces.send(data)?;
                self.after.extend(sent.notification_values());
                Ok(sent.reply)
            }
            "close" => Ok(self.workspaces.close(data)?.reply),
            "loadWatch" => Ok(self.workspaces.load_watch(data)?.reply),
            "loadUnwatch" => self.workspaces.load_unwatch(data),
            "tunnels" => {
                let target = self.workspaces.validate_tunnels_target(data)?;
                let mut request = data.as_object().ok_or("invalid_request")?.clone();
                request.remove("workspaceId");
                request.insert("action".into(), json!("hostTunnels"));
                request.insert("hostId".into(), json!(target.host_id));
                request.insert("generation".into(), json!(target.hub_generation));
                let reply = self
                    .link(&target.host_id)?
                    .tunnels
                    .handle(0, &Value::Object(request))?;
                self.workspaces.validate_tunnels_target(data)?;
                Ok(reply)
            }
            _ => Err("unsupported_op"),
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        // Release relays blocked on a full queue before joining the hub.
        self.events.close();
        self.files.close();
        if !self.workspaces.is_closed()
            && let Err(error) = self.workspaces.close_all()
        {
            eprintln!("Closing remote workspaces failed ({error})");
        }
    }
}

impl Local {
    pub(super) fn rd_directory(
        &mut self,
        path: &Path,
        resume: &mut Resume,
    ) -> ResultOf<&mut Hosts> {
        if self.hosts.is_none() {
            self.hosts = Some(Hosts::open(
                path,
                &self.raw,
                &mut resume.hosts,
                &self.remote_ports,
            )?);
        }
        let hosts = self.hosts.as_mut().ok_or("request_failed")?;
        hosts.rd_watched = true;
        Ok(hosts)
    }

    pub(super) fn remote(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        service: &str,
        data: &Value,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or("invalid_request")?;
        if !owns(service, action) {
            return self
                .ssh
                .handle(path, service, data, &mut resume.ssh_revision);
        }
        validate(id, service, action, data)?;
        if service == "hosts" && action == "bindSshServer" {
            if self.ssh_check.is_some() {
                return Err("session_busy");
            }
            let hosts = self.hosts.as_mut().ok_or("conflict")?;
            let host = data["hostId"].as_str().ok_or("invalid_request")?;
            let server = data["serverId"].as_str();
            if !hosts.state.disconnected.contains(host)
                || hosts.state.revision >= MAX_SAFE
                || data["expectedRevision"].as_u64() != Some(hosts.state.revision)
                || (server.is_some()
                    && data["expectedSshRevision"].as_u64()
                        != Some(resume.ssh_revision.unwrap_or(1)))
            {
                return Err("conflict");
            }
            let key = identity::load_existing_readonly(path)?
                .filter(|key| key.device_id() == hosts.device)
                .ok_or("conflict")?;
            let floor = hosts.state.generation;
            let link = hosts.link(host)?;
            let floor = floor.max(link.hub.snapshot().generation);
            if floor >= MAX_SAFE || !link.row.is_ssh {
                return Err("operation_restricted");
            }
            let (row, config) = binding::bind_server(path, &link.row, server, key)?;
            let replacement = Link::new(row, config, floor, &self.remote_ports)?;
            link.tunnels.close();
            link.hub.close();
            // The relay may be sending its last event to our bounded queue. Do
            // not join it while this broker owns the receiver.
            drop(link.events.take());
            *link = replacement;
            hosts.state.generation = floor;
            return hosts.snapshot(true)?.ok_or("request_failed");
        }
        if self.hosts.is_none() {
            if service == "remote" {
                return Workspaces::new().handle_cold(data);
            }
            let lookup = matches!(action, "list" | "refresh" | "addSsh" | "addWsl");
            if !lookup && resume.hosts.is_none() {
                if action == "hostFiles" {
                    return Err("operation_restricted");
                }
                return Err(if action == "disconnect" {
                    "conflict"
                } else {
                    "not_found"
                });
            }
            self.hosts = Some(Hosts::open(
                path,
                &self.raw,
                &mut resume.hosts,
                &self.remote_ports,
            )?);
        }
        self.hosts
            .as_mut()
            .ok_or("request_failed")?
            .request(id, service, data)
    }
}

fn owns(service: &str, action: &str) -> bool {
    match service {
        "hosts" => matches!(
            action,
            "list"
                | "refresh"
                | "reconnect"
                | "disconnect"
                | "hostFiles"
                | "bindSshServer"
                | "addSsh"
                | "addWsl"
                | "cancelPairing"
                | "dismissPairing"
                | "cancelWslAdd"
                | "dismissWslAdd"
                | "wakeWsl"
                | "disconnectWsl"
        ),
        "tunnels" => matches!(action, "hostTunnels" | "tunnels"),
        "remote" => true,
        _ => false,
    }
}

fn validate(id: usize, service: &str, action: &str, data: &Value) -> ResultOf<()> {
    if id != 0 {
        return Err("invalid_session_id");
    }
    if service == "remote" {
        return Ok(());
    }
    let host = data["hostId"].as_str().unwrap_or_default();
    if !matches!(
        action,
        "list"
            | "refresh"
            | "addSsh"
            | "addWsl"
            | "cancelPairing"
            | "dismissPairing"
            | "cancelWslAdd"
            | "dismissWslAdd"
    ) && (host.trim().is_empty() || host.len() > 160 || host.chars().any(char::is_control))
    {
        return Err("invalid_request");
    }
    if service == "hosts" && action != "hostFiles" {
        let fields = match action {
            "bindSshServer" => &[
                "action",
                "hostId",
                "serverId",
                "expectedRevision",
                "expectedSshRevision",
                "confirmed",
            ][..],
            "disconnect" => &["action", "hostId", "expectedRevision", "confirmed"][..],
            "reconnect" | "wakeWsl" | "disconnectWsl" => &["action", "hostId"][..],
            "addSsh" => &[
                "action",
                "target",
                "sshPort",
                "identityFile",
                "confirmedDeploy",
            ][..],
            "addWsl" => &["action", "distro", "startup"][..],
            "cancelWslAdd" | "cancelPairing" => &["action", "pairId"][..],
            _ => &["action"][..],
        };
        if data
            .as_object()
            .is_none_or(|obj| obj.keys().any(|key| !fields.contains(&key.as_str())))
        {
            return Err("unexpected_field");
        }
        if action == "addSsh" && data["confirmedDeploy"] != true {
            return Err("invalid_request");
        }
        if action == "bindSshServer"
            && (!data
                .get("serverId")
                .is_some_and(|v| v.is_null() || v.is_string())
                || (data["serverId"].is_string()
                    && !data["expectedSshRevision"]
                        .as_u64()
                        .is_some_and(|n| (1..=MAX_SAFE).contains(&n))))
        {
            return Err("invalid_request");
        }
        if matches!(action, "disconnect" | "bindSshServer")
            && (data["confirmed"] != true
                || !data["expectedRevision"]
                    .as_u64()
                    .is_some_and(|n| (1..=MAX_SAFE).contains(&n)))
        {
            return Err("invalid_request");
        }
    }
    Ok(())
}

impl Hosts {
    pub fn intercept(
        &mut self,
        command: &CommandLine,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        let Request::Service {
            service,
            token,
            data,
        } = &command.request
        else {
            return Ok(false);
        };
        let action = data["action"].as_str().unwrap_or_default();
        if *token == 0 || !owns(service, action) {
            return Ok(false);
        }
        let frame = crate::host::services::Frame::local(command.id, service, *token, || {
            validate(command.id, service, action, data)?;
            if action == "bindSshServer" {
                return Err("operation_restricted");
            }
            self.request(command.id, service, data)
        })
        .ok_or("Invalid remote service reply")?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Service(frame),
            },
        )?;
        self.flush(responses)?;
        Ok(true)
    }

    fn request(&mut self, id: usize, service: &str, data: &Value) -> ResultOf<Value> {
        if service == "remote" {
            return self.workspace(data);
        }
        let action = data["action"].as_str().ok_or("invalid_request")?;
        let host = data["hostId"].as_str().unwrap_or_default();
        let hosts = self;
        if service == "hosts" && action == "hostFiles" {
            if !hosts.state.shown.iter().any(|id| id == host) {
                return Err("operation_restricted");
            }
            if hosts.state.disconnected.contains(host) && data["op"] != "dismiss" {
                return Err("session_closed");
            }
            let hub = hosts.link(host)?.hub.clone();
            return hosts.files.handle(hub, data);
        }
        if service == "tunnels" {
            if hosts.state.disconnected.contains(host) {
                return Err("session_closed");
            }
            return hosts.link(host)?.tunnels.handle(id, data);
        }
        if matches!(
            action,
            "addSsh"
                | "addWsl"
                | "cancelPairing"
                | "dismissPairing"
                | "cancelWslAdd"
                | "dismissWslAdd"
        ) {
            hosts.pairing.request(action, data, &hosts.wake)?;
        } else if matches!(action, "wakeWsl" | "disconnectWsl") {
            let wake = hosts.wake.clone();
            let link = hosts.link(host)?;
            if link.row.is_ssh {
                return Err("operation_restricted");
            }
            if action == "wakeWsl" {
                link.start(&wake)?;
                hosts.state.disconnected.remove(host);
            } else {
                link.tunnels.close_host(host);
                link.hub.disconnect();
                hosts.state.disconnected.insert(host.to_owned());
            }
        } else if action == "disconnect" {
            if data["expectedRevision"].as_u64() != Some(hosts.state.revision) {
                return Err("conflict");
            }
            let link = hosts.link(host)?;
            link.tunnels.close_host(host);
            link.hub.disconnect();
            hosts.state.disconnected.insert(host.to_owned());
        } else if action == "reconnect" {
            let wake = hosts.wake.clone();
            hosts.link(host)?.start(&wake)?;
            hosts.state.disconnected.remove(host);
        }
        hosts.snapshot(true)?.ok_or("request_failed")
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::{
        integration::ask,
        tests::{cold, finish},
    };
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use kettu_host_core::desktop::ssh::hub::derive_host_id;
    use std::fs;

    #[test]
    fn interactive_checks_and_stale_replies_stay_in_the_broker() {
        let dir = tempfile::tempdir().unwrap();
        let connection = cold(dir.path());
        let checked = ask(
            &connection,
            "ssh",
            3,
            json!({"action":"probeServers","serverIds":["missing"],"signIn":true}),
            false,
        )
        .unwrap();
        assert_eq!(checked["results"], json!([]));
        let stale = ask(
            &connection,
            "ssh",
            4,
            json!({"action":"claimSignIn","askId":"stale"}),
            false,
        );
        assert_eq!(stale, Err("not_found".to_owned()));
        finish(connection);
    }

    #[test]
    fn initial_workspace_requests_use_the_local_broker() {
        let dir = tempfile::tempdir().unwrap();
        let connection = cold(dir.path());
        let profile = resolve_profile(Some(dir.path()), false).unwrap();
        for (i, (service, data)) in [
            ("hosting", json!({"action":"presence","present":true})),
            ("reminders", json!({"action":"list"})),
            ("sessions", json!({"action":"removeEmpty","keepHandles":[]})),
            ("account", json!({"action":"profile"})),
            ("hosting", json!({"action":"status"})),
            (
                "settings",
                json!({"action":"sessionBrowser","command":"overview"}),
            ),
            (
                "settings",
                json!({"action":"sessionBrowser","command":"state"}),
            ),
            ("settings", json!({"action":"siteVisits","op":"load"})),
            ("settings", json!({"action":"themeState"})),
            ("usage", json!({"action":"limits"})),
            ("settings", json!({"action":"agentsOverview"})),
            ("inbox", json!({"action":"list","status":"all"})),
            ("tasks", json!({"action":"list"})),
            (
                "tasks",
                json!({"action":"checkRoles","text":"name: test\nsteps: []"}),
            ),
            ("settings", json!({"action":"today"})),
            (
                "settings",
                json!({"action":"repositoryStar","operation":"status"}),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let action = data["action"].clone();
            ask(&connection, service, i as u32 + 3, data, false)
                .unwrap_or_else(|err| panic!("{service}.{action}: {err}"));
        }
        let snapshot = ask(&connection, "hosts", 30, json!({"action":"list"}), false).unwrap();
        let key = identity::load_existing_readonly(&profile).unwrap().unwrap();
        assert_eq!(snapshot["selfDeviceId"], key.device_id());
        let parsed: crate::hosts_live::Snapshot = serde_json::from_value(snapshot).unwrap();
        assert_eq!(parsed.revision, 1);
        assert!(parsed.hosts.is_empty());
        let next = ask(&connection, "hosts", 31, json!({"action":"refresh"}), false).unwrap();
        assert_eq!(next["revision"], 2);
        assert_eq!(next["selfDeviceId"], key.device_id());
        finish(connection);
    }

    #[test]
    fn retained_links_keep_confirmation_and_workspace_checks_during_worker_wake() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = Hosts::open(dir.path(), &json!({}), &mut None, &Ports::default()).unwrap();
        let (tx, rx) = bounded(8);
        let request = |service, token, data| CommandLine {
            id: 0,
            v: VERSION,
            request: Request::Service {
                service,
                token,
                data,
            },
        };
        for (service, data, expected) in [
            (
                "hosts",
                json!({"action":"disconnect","hostId":"h","confirmed":false,"expectedRevision":1}),
                "invalid_request",
            ),
            (
                "remote",
                json!({"action":"tunnels","workspaceId":"w","generation":1,"hostId":"h"}),
                "unexpected_field",
            ),
            (
                "remote",
                json!({"action":"loadWatch","workspaceId":"w","generation":1}),
                "session_closed",
            ),
        ] {
            assert!(hosts.intercept(&request(service, 3, data), &tx).unwrap());
            let Update::Service(frame) = rx.try_recv().unwrap().unwrap().update else {
                panic!("service reply")
            };
            assert_eq!(frame.service_reply(), (3, Err(expected.to_owned())));
        }
        assert!(
            !hosts
                .intercept(&request("account", 4, json!({"action":"profile"})), &tx)
                .unwrap()
        );
        hosts
            .after
            .push(json!({"event":"workspace","workspaceId":"w","generation":1}));
        assert!(
            hosts
                .intercept(&request("hosts", 5, json!({"action":"list"})), &tx)
                .unwrap()
        );
        for token in [5, 0] {
            let Update::Service(frame) = rx.try_recv().unwrap().unwrap().update else {
                panic!("service reply")
            };
            assert_eq!(frame.service_reply().0, token);
        }
        assert!(rx.is_empty());
    }

    fn profile_row(byte: u8, startup: &str) -> Value {
        let key = [byte; 32];
        json!({
            "id":derive_host_id(&key),"publicKey":STANDARD.encode(key),
            "name":"Local fixture","platform":"linux","version":"0.1.10",
            "addresses":[],"removed":false,
            "ssh":{"target":"alice@localhost","port":47000,"startup":startup}
        })
    }

    #[test]
    fn vault_binding_requires_disconnect_and_both_snapshot_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        identity::load_or_create(profile).unwrap();
        let row = profile_row(21, "manual");
        let id = row["id"].clone();
        fs::write(
            profile.join("remote/hosts.json"),
            json!({"version":1,"hosts":[row]}).to_string(),
        )
        .unwrap();
        fs::write(profile.join("ssh-servers.json"), json!({
            "version":1,"enabled":true,"configSignInMigrated":true,
            "credentials":[{"id":"agent","name":"agent","authType":"ssh_agent","updatedAt":1}],
            "servers":[{"id":"server-1","alias":"test","host":"localhost","username":"alice",
                "port":22,"groups":[],"tier":"standard","note":"","updatedAt":1,
                "credentialId":"agent","signIn":"credential",
                "hostKey":{"algorithm":"ssh-ed25519","verifiedAt":1,
                "fingerprint":format!("SHA256:{}",STANDARD.encode([42u8;32]).trim_end_matches('='))}}]
        }).to_string()).unwrap();
        let mut resume = Resume::new(None);
        resume.ssh_revision = Some(4);
        let mut local = Local::load(Target::Live { zh: false }, profile).unwrap();
        let mut request = |body: Value| local.remote(profile, &mut resume, 0, "hosts", &body);
        let listed = request(json!({"action":"list"})).unwrap();
        let mut bind = json!({"action":"bindSshServer","serverId":"server-1","confirmed":true,
            "expectedRevision":listed["revision"],"expectedSshRevision":4,"hostId":id});
        assert_eq!(request(bind.clone()), Err("conflict"));
        let closed = request(json!({"action":"disconnect","confirmed":true,
            "hostId":id,"expectedRevision":listed["revision"]}))
        .unwrap();
        bind["expectedRevision"] = closed["revision"].clone();
        bind["expectedSshRevision"] = json!(3);
        assert_eq!(request(bind.clone()), Err("conflict"));
        bind["expectedSshRevision"] = json!(4);
        let bound = request(bind.clone()).unwrap();
        assert_eq!(bound["hosts"][0]["sshServerId"], "server-1");
        assert_eq!(bound["hosts"][0]["disconnected"], true);
        assert!(!bound.to_string().contains("credentialId"));
        assert_eq!(request(bind.clone()), Err("conflict"));
        bind["expectedRevision"] = bound["revision"].clone();
        bind["serverId"] = Value::Null;
        bind.as_object_mut().unwrap().remove("expectedSshRevision");
        let plain = request(bind).unwrap();
        assert!(plain["hosts"][0].get("sshServerId").is_none());
    }

    #[test]
    fn standby_and_manual_links_wait_for_user_intent_and_reject_stale_requests() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let identity = identity::load_or_create(profile).unwrap();
        let rows = [
            profile_row(12, "manual"),
            profile_row(13, "on_demand"),
            profile_row(14, "on_launch"),
        ];
        let manual = rows[0]["id"].as_str().unwrap();
        let paused = rows[2]["id"].as_str().unwrap();
        fs::write(
            profile.join("remote/hosts.json"),
            json!({"version":1,"hosts":rows}).to_string(),
        )
        .unwrap();
        let mut resume = Resume::new(None);
        resume.hosts = Some(State {
            revision: 9,
            disconnected: [paused.to_owned()].into(),
            generation: 27,
            ..Default::default()
        });
        let mut local = Local::load(Target::Live { zh: false }, profile).unwrap();
        let data = local
            .remote(profile, &mut resume, 0, "hosts", &json!({"action":"list"}))
            .unwrap();
        assert_eq!(data["revision"], 10);
        assert_eq!(data["selfDeviceId"], identity.device_id());
        assert_eq!(data["hosts"][0]["sshStartup"], "manual");
        assert_eq!(data["hosts"][1]["standby"], true);
        assert_eq!(data["hosts"][2]["disconnected"], true);
        let _: crate::hosts_live::Snapshot = serde_json::from_value(data).unwrap();
        assert!(
            local
                .hosts
                .as_ref()
                .unwrap()
                .links
                .iter()
                .all(|link| link.events.is_none())
        );
        for (revision, confirmed, reason) in [(9, true, "conflict"), (10, false, "invalid_request")]
        {
            assert_eq!(local.remote(profile,&mut resume,0,"hosts",&json!({
                "action":"disconnect","hostId":manual,"confirmed":confirmed,"expectedRevision":revision
            })),Err(reason));
        }
        let data = local
            .remote(
                profile,
                &mut resume,
                0,
                "hosts",
                &json!({
                    "action":"disconnect","hostId":manual,"confirmed":true,"expectedRevision":10
                }),
            )
            .unwrap();
        assert_eq!(data["hosts"][0]["disconnected"], true);
        let saved = local.hosts.take().unwrap().handoff().unwrap();
        assert_eq!(saved.generation, 27);
        assert_eq!(saved.revision, 11);
        assert_eq!(saved.disconnected, [manual.into(), paused.into()].into());
    }

    #[test]
    fn unsupported_host_cannot_be_omitted_or_replace_a_missing_identity() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("remote")).unwrap();
        let mut unsupported = profile_row(15, "manual");
        unsupported.as_object_mut().unwrap().remove("ssh");
        fs::write(
            dir.path().join("remote/hosts.json"),
            json!({
                "version":1,"hosts":[profile_row(16,"manual"),unsupported]
            })
            .to_string(),
        )
        .unwrap();
        let mut local = Local::load(Target::Live { zh: false }, dir.path()).unwrap();
        assert_eq!(
            local.remote(
                dir.path(),
                &mut Resume::new(None),
                0,
                "hosts",
                &json!({"action":"list"})
            ),
            Err("unsupported_op")
        );
        assert!(!identity::device_key_path(dir.path()).exists());
        assert!(local.hosts.is_none());
    }
}
