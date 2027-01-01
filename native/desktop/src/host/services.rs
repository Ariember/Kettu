//! Desktop services share the live pipe, but never require an active chat replica.
//! A nonzero token identifies the request. Zero identifies a subscription event.
use super::Request;
use crate::Workbench;
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Service {
    Access,
    Account,
    Admin,
    Artifacts,
    Attachments,
    Board,
    Bots,
    Commands,
    Computer,
    Devices,
    Drafts,
    Files,
    Git,
    Handoff,
    Hosting,
    Hosts,
    Inbox,
    Insights,
    Linkpreview,
    Market,
    Memory,
    Migration,
    Options,
    Projects,
    #[serde(rename = "providerBridge")]
    ProviderBridge,
    Providers,
    Queueundo,
    Rd,
    Recovery,
    Reminders,
    Remote,
    Review,
    Rewind,
    Roles,
    Routines,
    Search,
    Sessions,
    Settings,
    Sharing,
    Sideagents,
    Ssh,
    Tasks,
    Terminal,
    Tunnels,
    Turnundo,
    Usage,
    Workflows,
    Worktrees,
}

#[derive(Deserialize)]
pub(super) struct Frame {
    id: usize,
    service: Service,
    token: u32,
    #[serde(default)]
    data: Value,
    error: Option<String>,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum BinaryService {
    Rd,
}

pub(super) struct BinaryFrame {
    pub(super) id: usize,
    pub(super) service: BinaryService,
    pub(super) data: Value,
    pub(super) payload: Vec<u8>,
}

impl Frame {
    // Validate the wire name before invoking a mutation. Once invoked, both
    // success and failure belong to this request and its original token.
    pub(super) fn local(
        id: usize,
        service: &str,
        token: u32,
        run: impl FnOnce() -> Result<Value, &'static str>,
    ) -> Option<Self> {
        let service = serde_json::from_value(Value::String(service.to_owned())).ok()?;
        let (data, error) = match run() {
            Ok(data) => (data, None),
            Err(reason) => (Value::Null, Some(reason.to_owned())),
        };
        Some(Self {
            id,
            service,
            token,
            data,
            error,
        })
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(super) fn local_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(super) fn service_reply(self) -> (u32, Result<Value, String>) {
        (self.token, self.error.map_or(Ok(self.data), Err))
    }

    pub(super) fn terminal_parts(
        &mut self,
    ) -> Option<(usize, u32, &mut Value, &mut Option<String>)> {
        matches!(self.service, Service::Terminal).then_some((
            self.id,
            self.token,
            &mut self.data,
            &mut self.error,
        ))
    }
}

impl Workbench {
    pub(crate) fn services_ready(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.error.is_none())
            && self
                .host
                .as_ref()
                .is_some_and(|h| h.ready && !h.disconnected())
    }

    pub(crate) fn send_service(
        &mut self,
        service: &'static str,
        id: usize,
        data: Value,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        if id >= self.sessions.len() || !self.services_ready() {
            return None;
        }
        let token = self.live.as_mut()?.token();
        let request = Request::Service {
            service,
            token,
            data,
        };
        self.send_host_for(id, request, cx).then_some(token)
    }

    pub(super) fn receive_service(
        &mut self,
        frame: Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.live.is_none() || !self.host.as_ref().is_some_and(|h| h.ready) {
            return Err("unsupported_version");
        }
        let Frame {
            id,
            service,
            token,
            data,
            error,
        } = frame;
        if id >= self.sessions.len() {
            return Err("invalid_session_id");
        }
        let result = error.map_or(Ok(data), Err);
        match service {
            Service::Access => self.receive_access(id, token, result, window, cx),
            Service::Account => self.receive_account(id, token, result, window, cx),
            Service::Admin => self.receive_admin(id, token, result, window, cx),
            Service::Artifacts => self.receive_artifacts(id, token, result, window, cx),
            Service::Attachments => self.receive_attachments_service(id, token, result, cx),
            Service::Board => self.receive_board(id, token, result, window, cx),
            Service::Bots => self.receive_bots(id, token, result, window, cx),
            Service::Commands => self.receive_commands(id, token, result, window, cx),
            Service::Devices => self.receive_devices(id, token, result, window, cx),
            Service::Drafts => self.receive_drafts(id, token, result, window, cx),
            Service::Files => self.receive_files(id, token, result, window, cx),
            Service::Git => self.receive_git(id, token, result, window, cx),
            Service::Handoff => self.receive_handoff(id, token, result, window, cx),
            Service::Hosting => self.receive_hosting(id, token, result, window, cx),
            Service::Hosts => self.receive_hosts(id, token, result, window, cx),
            Service::Inbox => self.receive_inbox(id, token, result, window, cx),
            Service::Linkpreview => self.receive_linkpreview(id, token, result, window, cx),
            Service::Market => self.receive_market(id, token, result, window, cx),
            Service::Memory => self.receive_memory(id, token, result, window, cx),
            Service::Options => self.receive_options(id, token, result, window, cx),
            Service::Projects => self.receive_projects(id, token, result, cx),
            Service::ProviderBridge => self.receive_provider_bridge(id, token, result, window, cx),
            Service::Providers => self.receive_providers(id, token, result, window, cx),
            Service::Queueundo => self.receive_queueundo(id, token, result, window, cx),
            Service::Rd => self.receive_rd(id, token, result, window, cx),
            Service::Recovery => self.receive_recovery(id, token, result, window, cx),
            Service::Reminders => self.receive_reminders(id, token, result, window, cx),
            Service::Remote => self.receive_remote(id, token, result, window, cx),
            Service::Review => self.receive_review(id, token, result, window, cx),
            Service::Rewind => self.receive_rewind(id, token, result, window, cx),
            Service::Roles => self.receive_roles(id, token, result, window, cx),
            Service::Routines => self.receive_routines(id, token, result, window, cx),
            Service::Search => self.receive_search(id, token, result, window, cx),
            Service::Computer => {
                self.receive_computer_control(token, &result, cx);
            }
            Service::Insights => {
                self.receive_thread_insights(id, token, &result, window, cx);
            }
            Service::Sessions => {
                if !self.receive_linked_session(id, token, &result, window, cx)
                    && !self.receive_session_controls(id, token, &result, window, cx)
                {
                    self.receive_sessions(id, token, result, window, cx);
                }
            }
            Service::Migration => {
                self.receive_migration(id, token, &result, window, cx);
            }
            Service::Settings => {
                if !self.receive_migration(id, token, &result, window, cx)
                    && !self.receive_session_browser(id, token, &result, window, cx)
                {
                    self.receive_settings(id, token, result, window, cx);
                }
            }
            Service::Sharing => self.receive_sharing(id, token, result, window, cx),
            Service::Sideagents => self.receive_sideagents(id, token, result, window, cx),
            Service::Ssh => self.receive_ssh(id, token, result, window, cx),
            Service::Tasks => self.receive_tasks(id, token, result, window, cx),
            Service::Terminal => self.receive_terminal(id, token, result, window, cx),
            Service::Tunnels => self.receive_tunnels(id, token, result, cx),
            Service::Turnundo => self.receive_turnundo(id, token, result, window, cx),
            Service::Usage => self.receive_usage(id, token, result, window, cx),
            Service::Workflows => self.receive_workflows(id, token, result, window, cx),
            Service::Worktrees => self.receive_worktrees(id, token, result, window, cx),
        }
        Ok(())
    }

    pub(super) fn receive_service_binary(
        &mut self,
        frame: BinaryFrame,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.live.is_none() || !self.host.as_ref().is_some_and(|h| h.ready) {
            return Err("unsupported_version");
        }
        let BinaryFrame {
            id,
            service,
            data,
            payload,
        } = frame;
        if id >= self.sessions.len() {
            return Err("invalid_session_id");
        }
        match service {
            BinaryService::Rd => self.receive_rd_binary(data, payload, cx),
        }
        Ok(())
    }

    pub(super) fn disconnect_services(&mut self) {
        if let Some(scope) = self.settings.host_scope.as_mut() {
            scope.disconnected();
        }
        self.disconnect_search();
        self.disconnect_options();
        self.disconnect_projects();
        self.disconnect_sessions();
        self.live_settings.disconnected();
        self.disconnect_native_themes();
        self.live_account = Default::default();
        self.live_git = Default::default();
        self.composer.worktree.disconnect();
        self.disconnect_attachments_service();
        self.live_files.disconnect();
        self.live_terminal = Default::default();
        self.live_usage = Default::default();
        self.live_inbox = Default::default();
        self.reset_overview_connection();
        self.live_artifacts = Default::default();
        self.live_routines = Default::default();
        self.live_market = Default::default();
        if self.is_remote_workspace() {
            self.live_bots.clear_pending_for_offline();
        } else {
            self.live_bots.clear_for_disconnect();
        }
        self.live_workflows = Default::default();
        self.live_tasks = Default::default();
        self.live_roles = Default::default();
        self.live_memory = Default::default();
        self.live_providers = Default::default();
        self.disconnect_provider_bridge();
        self.live_access = Default::default();
        self.live_worktrees = Default::default();
        self.live_recovery = Default::default();
        self.live_reminders = Default::default();
        self.reset_migration();
        self.session_controls.disconnect();
        self.session_browser.disconnect();
        self.thread_insights.disconnect();
        self.live_review = Default::default();
        self.live_handoff = Default::default();
        self.live_turnundo = Default::default();
        self.live_sideagents = Default::default();
        self.live_admin = Default::default();
        self.live_commands = Default::default();
        self.live_drafts = Default::default();
        self.live_rewind = Default::default();
        self.live_queueundo = Default::default();
        self.live_board = Default::default();
        self.live_linkpreview = Default::default();
        self.live_hosts = Default::default();
        self.init_workspace_selection();
        self.live_ssh = Default::default();
        self.live_sharing = Default::default();
        self.disconnect_remote();
        self.disconnect_rd();
        self.disconnect_devices();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{CommandLine, Response, Update, VERSION};
    use serde_json::json;

    #[test]
    fn a_local_error_keeps_its_request_identity_and_is_never_replayed() {
        let mut calls = 0;
        assert!(
            Frame::local(23, "invalid", 83, || {
                calls += 1;
                Ok(Value::Null)
            })
            .is_none()
        );
        assert_eq!(calls, 0);
        let frame = Frame::local(23, "settings", 84, || {
            calls += 1;
            Err("unavailable")
        })
        .expect("a handler failure must produce a reply");
        assert_eq!(calls, 1);
        assert_eq!(frame.id, 23);
        assert!(frame.data.is_null());
        assert_eq!(frame.service_reply(), (84, Err("unavailable".into())));
    }

    #[test]
    fn service_pipe_keeps_request_identity_separate_from_push_events() {
        let request = CommandLine {
            v: VERSION,
            id: 7,
            request: Request::Service {
                service: "files",
                token: 31,
                data: json!({"action":"list"}),
            },
        };
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            json!({
                "v":1, "op":"service", "service":"files", "id":7, "token":31, "data":{"action":"list"}
            })
        );
        let mut response = json!({"v":1, "op":"service", "service":"terminal", "id":7, "token":0, "data":{"text":"ok"}});
        let frame: Response = serde_json::from_value(response.clone()).unwrap();
        assert!(matches!(
            frame.update,
            Update::Service(Frame {
                service: Service::Terminal,
                token: 0,
                id: 7,
                ..
            })
        ));
        response["service"] = json!("sessions.prompt");
        assert!(serde_json::from_value::<Response>(response).is_err());
        let failure: Response = serde_json::from_value(json!({"v":1,"op":"service","service":"files","id":7,"token":31,"error":"invalid_path"})).unwrap();
        assert!(
            matches!(failure.update, Update::Service(Frame{token:31,error:Some(e),..}) if e == "invalid_path")
        );
    }

    #[test]
    fn service_pipe_accepts_new_live_services_and_rejects_unlisted_names() {
        for (name, expected) in [
            ("inbox", Service::Inbox),
            ("artifacts", Service::Artifacts),
            ("routines", Service::Routines),
            ("market", Service::Market),
            ("bots", Service::Bots),
            ("workflows", Service::Workflows),
            ("tasks", Service::Tasks),
            ("roles", Service::Roles),
            ("memory", Service::Memory),
            ("migration", Service::Migration),
            ("providers", Service::Providers),
            ("access", Service::Access),
            ("worktrees", Service::Worktrees),
            ("recovery", Service::Recovery),
            ("reminders", Service::Reminders),
            ("review", Service::Review),
            ("handoff", Service::Handoff),
            ("turnundo", Service::Turnundo),
            ("sideagents", Service::Sideagents),
            ("admin", Service::Admin),
            ("commands", Service::Commands),
            ("devices", Service::Devices),
            ("rewind", Service::Rewind),
            ("queueundo", Service::Queueundo),
            ("board", Service::Board),
            ("drafts", Service::Drafts),
            ("linkpreview", Service::Linkpreview),
            ("hosts", Service::Hosts),
            ("hosting", Service::Hosting),
            ("tunnels", Service::Tunnels),
            ("remote", Service::Remote),
            ("rd", Service::Rd),
            ("ssh", Service::Ssh),
            ("sharing", Service::Sharing),
            ("providerBridge", Service::ProviderBridge),
        ] {
            let frame: Response = serde_json::from_value(json!({
                "v": 1,
                "op": "service",
                "service": name,
                "id": 0,
                "token": 9,
                "data": {"ok": true}
            }))
            .unwrap();
            assert!(matches!(
                frame.update,
                Update::Service(Frame { service, token: 9, id: 0, error: None, .. }) if service == expected
            ));
        }
        for bad in [
            "inbox.list",
            "bots.create",
            "workflows.list",
            "tasks.start",
            "marketplace",
            "remote_desktop",
            "worktrees.inspect",
            "devices.allowed",
            "sessions.resumeInterrupted",
            "reminders.set",
            "sessions.undoTurn",
            "sessions.switchAgent",
            "sessions.sideAgents",
            "commands.list",
            "admin.reset",
            "sessions.rewind",
            "sessions.restoreUnqueued",
            "sessions.taskLog",
            "sessions.taskOutput",
            "sessions.stopTask",
            "links.preview",
            "hosts.pair",
            "hosting.start",
            "tunnels.open",
            "remote.open",
            "rd.connect",
            "ssh.probe",
            "sharing.start",
            "providerBridge.install",
            "providerbridge",
        ] {
            assert!(
                serde_json::from_value::<Response>(json!({
                    "v": 1,
                    "op": "service",
                    "service": bad,
                    "id": 0,
                    "token": 1,
                    "data": {}
                }))
                .is_err()
            );
        }
        for forged in [
            json!({
                "v": 1,
                "op": "servicebinary",
                "service": "rd",
                "id": 0,
                "token": 0,
                "data": {}
            }),
            json!({
                "v": 1,
                "op": "binary",
                "service": "rd",
                "id": 0,
                "token": 0,
                "data": {}
            }),
        ] {
            assert!(serde_json::from_value::<Response>(forged).is_err());
        }
    }
}
