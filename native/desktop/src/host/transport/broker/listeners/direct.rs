//! The broker owns direct TCP and same-origin WebSocket listeners. Only the
//! local authenticated responder can dispatch a desktop stream.
use super::*;
use kettu_host_core::desktop::hosting::{
    Hosting,
    direct::{self, BindFailure, BindReason, Interface, Plan, Server},
};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{SocketAddr, TcpListener as Bound};

pub(in super::super) struct Direct {
    profile: PathBuf,
    plan: Plan,
    web: Option<PathBuf>,
    interfaces: Vec<Interface>,
    pub(in super::super) status: Option<Value>,
    running: Option<Server>,
}

#[derive(Serialize)]
pub(in super::super) struct Handoff {
    port: u16,
    connections: Vec<Value>,
}

pub(in super::super) fn interfaces() -> ResultOf<Vec<Interface>> {
    Ok(if_addrs::get_if_addrs()
        .map_err(|_| "request_failed")?
        .into_iter()
        .filter(|i| i.is_oper_up() || i.is_loopback())
        .map(|i| Interface {
            address: i.ip(),
            internal: i.is_loopback(),
            name: i.name,
        })
        .collect())
}

fn bind_addr(addr: SocketAddr) -> io::Result<Bound> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

impl Direct {
    fn enabled(raw: &Value) -> bool {
        raw.get("hosting")
            .or_else(|| raw.get("remote"))
            .is_some_and(|v| v.get("enabled").is_some_and(|b| b != false))
    }

    fn new(profile: &Path, plan: Plan, interfaces: Vec<Interface>) -> Self {
        Self {
            profile: profile.to_owned(),
            plan,
            interfaces,
            web: None,
            status: None,
            running: None,
        }
    }

    pub(in super::super) fn plan(profile: &Path, raw: &Value) -> ResultOf<Option<Self>> {
        if !Self::enabled(raw) {
            return Ok(None);
        }
        let interfaces = interfaces()?;
        Ok(direct::plan(profile, raw, &interfaces)?
            .map(|plan| Self::new(profile, plan, interfaces)))
    }

    pub(in super::super) fn set_web_root(&mut self, root: Option<PathBuf>) {
        self.web = root.filter(|_| self.plan.web);
    }

    pub(in super::super) fn bound_port(&self) -> u16 {
        if self.plan.direct_enabled && self.server().is_some() {
            self.plan.port
        } else {
            0
        }
    }

    pub(in super::super) fn server(&self) -> Option<&Server> {
        self.running.as_ref().filter(|s| s.listening())
    }

    pub(in super::super) fn start(&mut self, _wake: Sender<Next>) -> ResultOf<()> {
        if self.running.is_some() {
            return Err("conflict");
        }
        let mut sockets = Vec::new();
        let mut bound = Vec::new();
        let mut failures = Vec::new();
        for &addr in &self.plan.bind {
            match bind_addr(addr) {
                Ok(listener) => {
                    bound.push(listener.local_addr().map_err(|_| "listener_bind_failed")?);
                    sockets.push(listener);
                }
                Err(e) => failures.push(BindFailure {
                    addr,
                    reason: BindReason::from_io_error(&e),
                }),
            }
        }
        let status = self.plan.status(&bound, &failures, &self.interfaces)?;
        if sockets.is_empty() && self.plan.direct_enabled {
            return Err("listener_bind_failed");
        }
        let web = self
            .web
            .clone()
            .map(|root| (root, web_response as direct::WebResponder));
        self.running = Some(Server::start(
            &self.profile,
            self.plan.computer_name.clone(),
            status
                .get("addresses")
                .cloned()
                .unwrap_or_else(|| json!([])),
            sockets,
            web,
            self.plan.direct_enabled,
        )?);
        self.status = Some(status);
        Ok(())
    }

    pub(in super::super) fn persist_port(&self, profile: &Path, raw: &Value) -> ResultOf<bool> {
        if self.server().is_none() {
            return Ok(false);
        }
        self.plan.persist_bound_port(profile, raw)
    }

    pub(in super::super) fn handoff(self, _relays: &mut Vec<smol::Task<()>>) -> ResultOf<Handoff> {
        // Only the bound port survives a debug-host restart. Sessions must
        // authenticate again. No sockets, viewer grants or invites cross it.
        Ok(Handoff {
            port: self.plan.port,
            connections: Vec::new(),
        })
    }
}

impl Local {
    pub(in super::super) fn refresh_relays(&self, path: &Path) {
        if let Some(server) = self.direct.as_ref().and_then(Direct::server) {
            server.refresh_relays(path, &self.raw, self.cloud.signing_out);
        }
    }

    fn hosting_snapshot(&mut self, path: &Path, data: &Value) -> ResultOf<Value> {
        let server = self.direct.as_ref().and_then(Direct::server);
        let status = self.direct.as_ref().and_then(|d| d.status.as_ref());
        if status.is_some_and(|s| s["state"] == "listening") && server.is_none() {
            return Err("host_start_failed");
        }
        let mut reply = self
            .hosting
            .service_live(path, &self.raw, data, status, server)?;
        if server.is_none() && reply["state"] == "failed" {
            reply["enabled"] = json!(false);
        }
        Ok(reply)
    }

    fn stop_listener(&mut self, _responses: &Sender<Event>) -> ResultOf<()> {
        self.direct.take();
        Ok(())
    }

    pub(in super::super) fn poll_hosting(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some(direct) = self.direct.as_mut() else {
            return Ok(());
        };
        let changed = if direct.running.is_some() && direct.server().is_none() {
            direct.running.take();
            direct.status =
                Some(json!({"state":"failed","port":direct.plan.port,"reason":"other"}));
            true
        } else {
            direct.server().is_some_and(Server::changed)
        };
        if changed && self.hosting.revision() != 0 {
            match self.hosting_snapshot(path, &json!({"action":"status"})) {
                Ok(status) => services::notify(responses, "hosting", vec![status])?,
                Err(code) => eprintln!("Could not refresh direct hosting ({code})"),
            }
        }
        Ok(())
    }

    pub(in super::super) fn hosting_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if id != 0 {
            return Err("invalid_session_id");
        }
        let action = data["action"].as_str().ok_or("invalid_request")?;
        match action {
            "listenChoices" => {
                if data.as_object().is_none_or(|body| body.len() != 1) {
                    return Err("unexpected_field");
                }
                return Ok(direct::listen_choices(&interfaces()?));
            }
            "start" => {
                let addresses = interfaces()?;
                let activation = self
                    .hosting
                    .prepare_start(path, &self.raw, data, &addresses)?;
                if self.direct.as_ref().and_then(Direct::server).is_some() {
                    if data.get("port").is_some()
                        && self
                            .direct
                            .as_ref()
                            .is_some_and(|d| d.bound_port() != activation.plan.port)
                    {
                        return Err("conflict");
                    }
                    return self.hosting_snapshot(path, &json!({"action":"status"}));
                }
                let mut listener = Direct::new(path, activation.plan.clone(), addresses);
                listener.set_web_root(self.hosting.web_root());
                listener.start(self.turns.wake.clone())?;
                if listener.server().is_none() {
                    return Err("host_start_failed");
                }
                activation.commit(path, &self.raw)?;
                self.direct = Some(listener);
                self.reload_settings(path);
                return self.hosting_snapshot(path, &json!({"action":"status"}));
            }
            "stop" => {
                Hosting::validate_stop(data)?;
                self.stop_listener(responses)?;
                let reply = self.hosting_snapshot(path, data)?;
                self.reload_settings(path);
                return Ok(reply);
            }
            _ => {}
        }
        let result = self.hosting_snapshot(path, data)?;
        if let Some(present) = self.hosting.present() {
            resume.present = Some(present);
        }
        if matches!(action, "configure" | "directWeb") {
            self.reload_settings(path);
            if self.direct.is_some() {
                let next = Direct::plan(path, &self.raw);
                if !matches!((&self.direct, &next), (Some(old), Ok(Some(new))) if old.plan == new.plan)
                {
                    self.stop_listener(responses)?;
                    if let Some(mut listener) = next? {
                        listener.set_web_root(self.hosting.web_root());
                        listener.start(self.turns.wake.clone())?;
                        if listener.persist_port(path, &self.raw)? {
                            self.reload_settings(path);
                        }
                        self.direct = Some(listener);
                        self.refresh_relays(path);
                    }
                    return self.hosting_snapshot(path, &json!({"action":"status"}));
                }
                if action == "configure" {
                    return self.hosting_snapshot(path, &json!({"action":"status"}));
                }
            }
        }
        Ok(result)
    }
}

fn web_response(root: &Path, bytes: &[u8]) -> ResultOf<Option<Vec<u8>>> {
    let mut headers = [httparse::EMPTY_HEADER; 100];
    let mut head = httparse::Request::new(&mut headers);
    if !matches!(head.parse(bytes), Ok(httparse::Status::Complete(_))) {
        return Err("invalid_request");
    }
    let method = head.method.ok_or("invalid_request")?;
    let target = head.path.ok_or("invalid_request")?;
    let fields = head
        .headers
        .iter()
        .map(|h| {
            Ok((
                h.name,
                std::str::from_utf8(h.value).map_err(|_| "invalid_request")?,
            ))
        })
        .collect::<ResultOf<Vec<_>>>()?;
    let hosts = fields
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
        .count();
    if hosts > 1 || (head.version == Some(1) && hosts != 1) {
        return Err("invalid_request");
    }
    direct::web::serve(root, method, target, &fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream as Client;

    fn profile() -> (tempfile::TempDir, u16, Value) {
        let temp = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind((LOOPBACK, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let settings = json!({
            "version":1,"cloud":{"enabled":false},
            "hosting":{"enabled":true,"direct":{"enabled":true,"web":false,
                "listen":[{"address":"127.0.0.1"}],"port":port}}
        });
        (temp, port, settings)
    }

    #[test]
    fn failed_bind_never_creates_an_identity_or_reports_a_live_host() {
        let (temp, port, raw) = profile();
        let blocker = Bound::bind((LOOPBACK, port)).unwrap();
        let mut direct = Direct::plan(temp.path(), &raw).unwrap().unwrap();
        let (wake, _) = bounded(1);
        assert_eq!(direct.start(wake), Err("listener_bind_failed"));
        assert!(direct.server().is_none());
        assert!(direct.status.is_none());
        assert_eq!(direct.bound_port(), 0);
        assert!(!temp.path().join("remote/identity.json").exists());
        drop(blocker);
    }

    #[test]
    fn direct_rejects_untrusted_prefaces_without_forwarding_them() {
        let (temp, port, raw) = profile();
        let mut direct = Direct::plan(temp.path(), &raw).unwrap().unwrap();
        let (wake, changed) = bounded(3);
        direct.start(wake).unwrap();
        assert_eq!(direct.status.as_ref().unwrap()["on"], json!(["127.0.0.1"]));
        let mut invalid = Client::connect((LOOPBACK, port)).unwrap();
        invalid
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        invalid.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let mut response = [0; 16];
        let closed = |r: io::Result<usize>| match r {
            Ok(n) => n == 0,
            Err(e) => matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ),
        };
        assert!(closed(invalid.read(&mut response)));
        assert!(changed.is_empty());
        let mut peer = Client::connect((LOOPBACK, port)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut frame = vec![0; 98];
        frame[1] = 96;
        peer.write_all(&frame).unwrap();
        assert!(closed(peer.read(&mut response)));
        assert!(changed.is_empty());
        let mut relays = Vec::new();
        let grant = direct.handoff(&mut relays).unwrap();
        assert_eq!(grant.port, port);
        assert!(grant.connections.is_empty());
        assert!(relays.is_empty());
        assert!(Client::connect((LOOPBACK, port)).is_err());
    }

    #[test]
    fn scoped_web_files_and_invalid_requests_do_not_activate_a_worker() {
        let (temp, port, mut raw) = profile();
        raw["hosting"]["direct"]["web"] = json!(true);
        let root = temp.path().join("web");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("index.html"),
            b"<!DOCTYPE html><title>Web client</title>",
        )
        .unwrap();
        let (wake, pending) = bounded(4);
        let mut listener = Direct::plan(temp.path(), &raw).unwrap().unwrap();
        listener.set_web_root(Some(root));
        listener.start(wake).unwrap();
        for (method, headers, status) in [
            ("GET", "Host: localhost", "200"),
            ("HEAD", "Host: localhost", "200"),
            ("GET", "Host: localhost\r\nHost: other", "400"),
        ] {
            let mut socket = Client::connect((LOOPBACK, port)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            write!(socket, "{method} / HTTP/1.1\r\n{headers}\r\n\r\n").unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).unwrap();
            assert!(reply.starts_with(&format!("HTTP/1.1 {status}")));
            assert_eq!(
                reply.contains("<title>Web client</title>"),
                method == "GET" && status == "200"
            );
            if status == "200" {
                assert!(
                    reply
                        .to_ascii_lowercase()
                        .contains("content-security-policy:")
                );
            }
        }
        assert!(pending.is_empty());
    }

    #[test]
    fn web_channel_upgrades_natively_without_activating_a_worker() {
        let (temp, port, mut raw) = profile();
        raw["hosting"]["direct"]["web"] = json!(true);
        let (wake, changes) = bounded(4);
        let mut direct = Direct::plan(temp.path(), &raw).unwrap().unwrap();
        direct.set_web_root(Some(temp.path().to_owned()));
        direct.start(wake).unwrap();
        let mut socket = Client::connect((LOOPBACK, port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(socket, "GET /channel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
        let mut response = [0u8; 12];
        let received = socket.read_exact(&mut response);
        drop(socket);
        assert!(changes.is_empty());
        drop(direct);
        received.unwrap();
        assert_eq!(&response, b"HTTP/1.1 101");
        assert!(Client::connect((LOOPBACK, port)).is_err());
    }

    #[test]
    fn broker_pushes_pairing_changes_without_another_status_request() {
        use crate::host::transport::broker::{
            integration::ask,
            tests::{cold, finish, receive},
        };
        let (temp, port, mut raw) = profile();
        raw["hosting"]["direct"]["addresses"] = json!([{"host":"127.0.0.1","port":port}]);
        let path = resolve_profile(Some(temp.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        std::fs::write(path.join("settings.json"), raw.to_string()).unwrap();
        lock.release().unwrap();
        let connection = cold(temp.path());
        let invite = ask(&connection, "hosting", 3, json!({"action":"invite"}), false).unwrap();
        assert_eq!(invite["pairing"]["state"], "waiting");
        let Update::Service(frame) = receive(&connection, 5) else {
            panic!("expected hosting notification")
        };
        let (token, pushed) = frame.service_reply();
        assert_eq!(token, 0);
        let pushed = pushed.unwrap();
        assert_eq!(pushed["pairing"], invite["pairing"]);
        assert!(pushed["revision"].as_u64().unwrap() > invite["revision"].as_u64().unwrap());
        finish(connection);
    }

    #[test]
    fn relay_only_startup_reports_signed_out_without_opening_a_direct_listener() {
        use crate::host::transport::broker::{
            integration::ask,
            tests::{cold, finish},
        };
        let temp = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(temp.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        let raw = json!({
            "version":1, "cloud":{"enabled":true},
            "hosting":{"enabled":true, "direct":{"enabled":false}, "communityRelay":true}
        });
        std::fs::write(path.join("settings.json"), raw.to_string()).unwrap();
        lock.release().unwrap();
        let connection = cold(temp.path());
        let status = ask(&connection, "hosting", 3, json!({"action":"status"}), false).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["directEnabled"], false);
        assert_eq!(status["state"], "off");
        assert!(status.get("port").is_none());
        assert_eq!(status["addresses"], json!([]));
        assert_eq!(status["relay"]["issue"], "signed_out");
        let stopped = ask(&connection, "hosting", 4, json!({"action":"stop"}), false).unwrap();
        assert_eq!(stopped["enabled"], false);
        assert!(stopped["relay"].get("issue").is_none());
        finish(connection);
    }

    #[test]
    fn direct_status_tracks_a_scoped_listener_and_closes_with_the_broker() {
        use crate::host::transport::broker::{
            integration::ask,
            tests::{cold, finish},
        };
        let (temp, port, raw) = profile();
        let path = resolve_profile(Some(temp.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        std::fs::write(path.join("settings.json"), raw.to_string()).unwrap();
        lock.release().unwrap();
        let connection = cold(temp.path());
        let status = ask(&connection, "hosting", 3, json!({"action":"status"}), false).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["state"], "listening");
        assert_eq!(status["port"], port);
        assert_eq!(status["listenOn"], json!(["127.0.0.1"]));
        let mut client = Client::connect((LOOPBACK, port)).unwrap();
        client.write_all(&[0, 2, 1, 2]).unwrap();
        drop(client);
        let again = ask(&connection, "hosting", 4, json!({"action":"status"}), false).unwrap();
        assert_eq!(again["port"], port);
        finish(connection);
        assert!(Client::connect((LOOPBACK, port)).is_err());
    }
}
