//! Local browser grants drive the same WebView2 and ownership controls as the desktop.
//! Only the MCP connection waits for replies. The broker routes replies by row, tab and sequence.
mod cdp;
mod upload;
use super::*;
use kettu_host_core::desktop::runtime::builtin::redact_tool_text;
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;
use url::Url;

pub(super) fn schema(name: &str) -> Option<Value> {
    let text = json!({"type":"string","maxLength":20_000});
    let flag = json!({"type":"boolean"});
    let element = json!({"type":"string","maxLength":200});
    let node = json!({"type":"string","minLength":2,"maxLength":24,"description":"Element ref from the latest snapshot, such as e7."});
    let (fields, required) = match name {
        "browser_targets" | "browser_snapshot" | "browser_reload" | "browser_navigate_back" => {
            (json!({}), vec![])
        }
        "browser_select_target" => (
            json!({"target":{"type":"string","enum":["builtin"]}}),
            vec!["target"],
        ),
        "browser_tabs" => (
            json!({"action":{"type":"string","enum":["list","new","select","close"]},"index":{"type":"integer","minimum":0,"maximum":49}}),
            vec!["action"],
        ),
        "browser_navigate" => (
            json!({"url":{"type":"string","minLength":1,"maxLength":8192}}),
            vec!["url"],
        ),
        "browser_click" => (
            json!({"ref":node,"element":element,"double":flag,"button":{"type":"string","enum":["left","middle","right"]}}),
            vec!["ref"],
        ),
        "browser_type" => (
            json!({"ref":node,"element":element,"text":text,"submit":flag,"slowly":flag}),
            vec!["ref", "text"],
        ),
        "browser_press_key" => (
            json!({"key":{"type":"string","minLength":1,"maxLength":64}}),
            vec!["key"],
        ),
        "browser_select_option" => (
            json!({"ref":node,"element":element,"values":{"type":"array","minItems":1,"maxItems":50,"items":text}}),
            vec!["ref", "values"],
        ),
        "browser_upload_file" => (
            json!({"ref":node,"selector":{"type":"string","minLength":1,"maxLength":500},"element":element,"paths":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"string","minLength":1,"maxLength":512},"description":"Project-relative paths of public images or text files, at most 4 MiB combined. Requires approval. Give either ref or selector."}}),
            vec!["paths"],
        ),
        "browser_resize" => (
            json!({"size":{"type":"string","enum":["desktop","tablet","phone"]},"width":{"type":"integer","minimum":320,"maximum":2560},"height":{"type":"integer","minimum":320,"maximum":2560}}),
            vec![],
        ),
        "browser_scroll" => (
            json!({"ref":node,"direction":{"type":"string","enum":["up","down","left","right"]},"amount":{"type":"integer","minimum":1,"maximum":10000}}),
            vec!["direction"],
        ),
        "browser_wait_for" => (
            json!({"time":{"type":"number","minimum":0,"maximum":30},"text":text,"text_gone":text}),
            vec![],
        ),
        "browser_evaluate" => (json!({"function":text,"ref":node}), vec!["function"]),
        "browser_take_screenshot" => (json!({"full_page":flag,"ref":node}), vec![]),
        "browser_network_requests" | "browser_console_messages" => {
            (json!({"since_navigation":flag}), vec![])
        }
        "browser_ask_user" => (
            json!({"step":{"type":"string","enum":["sign_in","code","check","other"]},"reason":{"type":"string","minLength":1,"maxLength":500}}),
            vec!["reason", "step"],
        ),
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false}),
    )
}

fn url(raw: &str) -> ResultOf<Url> {
    let parsed = Url::parse(raw).map_err(|_| "invalid_request")?;
    if raw.len() > 8192
        || raw.contains(char::is_control)
        || !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.host().is_none()
    {
        return Err("operation_restricted");
    }
    Ok(parsed)
}

fn local_site(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Domain(name)) => {
            name == "localhost" || name.ends_with(".localhost") || name.ends_with(".test")
        }
        None => false,
    }
}

fn public_address(raw: &str) -> String {
    let Ok(mut target) = url(raw) else {
        return String::new();
    };
    target.set_query(None);
    target.set_fragment(None);
    redact_tool_text(target.as_str())
}

fn next() -> u64 {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(in super::super) struct State {
    rows: HashMap<usize, Tabs>,
    pub(super) devices: hardware::device::Leases,
}

#[derive(Default)]
struct Tabs {
    session: Option<String>,
    selected: Option<u64>,
    pages: Vec<Arc<Mutex<Page>>>,
    builtin: bool,
}

#[derive(Default)]
struct Page {
    id: usize,
    generation: u64,
    owned: bool,
    created: bool,
    closed: bool,
    control: &'static str,
    reason: String,
    completed_step: Option<String>,
    busy: bool,
    loading: bool,
    failed: bool,
    url: String,
    origin: String,
    title: String,
    back: bool,
    forward: bool,
    pending: Option<(u64, mpsc::SyncSender<ResultOf<Value>>)>,
    nodes: HashMap<String, u64>,
    requests: VecDeque<Value>,
    console: VecDeque<Value>,
    document: u64,
}

fn lock(page: &Mutex<Page>) -> ResultOf<MutexGuard<'_, Page>> {
    page.lock().map_err(|_| "browser_unavailable")
}

impl Page {
    fn send(&self, responses: &Sender<Event>, mut data: Value) -> ResultOf<()> {
        data["event"] = json!("builtinBrowser");
        data["generation"] = json!(self.generation);
        let value = json!({"v":VERSION,"op":"service","service":"settings","token":0,"id":self.id,"data":data});
        let response = serde_json::from_value(value).map_err(|_| "invalid_request")?;
        responses
            .try_send(Ok(response))
            .map_err(|_| "browser_unavailable")
    }

    fn show(&self, responses: &Sender<Event>) -> ResultOf<()> {
        self.send(responses,json!({"op":"state","control":self.control,"url":self.url,"title":self.title,
            "reason":self.reason,"canGoBack":self.back,"canGoForward":self.forward,"error":self.failed,"loading":self.loading}))
    }

    fn set_control(&mut self, control: &'static str, responses: &Sender<Event>) -> ResultOf<()> {
        if control != "asks" {
            self.reason.clear()
        }
        if matches!(control, "private" | "you" | "asks") {
            self.completed_step = None;
            self.pending = None;
            self.nodes.clear();
            self.console.clear();
            self.requests.clear();
        }
        self.control = control;
        if self.created {
            self.send(
                responses,
                json!({"op":"ownership","shared":control=="agent","agent":control=="agent"}),
            )?;
        }
        self.show(responses)
    }

    fn close(&mut self, responses: &Sender<Event>) -> ResultOf<()> {
        self.closed = true;
        self.pending = None;
        self.send(responses, json!({"op":"close","error":self.failed}))
    }

    fn receive(&mut self, data: &Value, responses: &Sender<Event>) -> ResultOf<()> {
        if self.closed {
            return Ok(());
        }
        if let Some(method) = data["method"].as_str() {
            if self.control == "agent" {
                self.record(method, &data["value"])
            }
            return Ok(());
        }
        let seq = data["seq"].as_u64().unwrap_or(0);
        let mut changed = false;
        if let Some(raw) = data["url"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != "about:blank")
        {
            if data["error"].is_null() {
                if url(raw).is_err() || url(raw)?.origin().ascii_serialization() != self.origin {
                    if self.loading && seq == 0 && raw == self.url {
                        return Ok(());
                    }
                    self.failed = true;
                    return self.close(responses);
                }
                self.url = raw.to_owned();
                self.title = data["title"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(400)
                    .collect();
                self.back = data["canGoBack"] == true;
                self.forward = data["canGoForward"] == true;
                changed = true;
            }
        }
        if let Some(loading) = data["loading"].as_bool() {
            changed = true;
            self.loading = loading;
            if loading {
                self.nodes.clear();
                self.document += 1;
                self.failed = false;
            }
        }
        if !data["error"].is_null() || data["blocked"] == true {
            self.failed = true;
            self.loading = false;
            changed = true;
            if seq == 0 && data["error"] == "unavailable" {
                return self.close(responses);
            }
        }
        if self.pending.as_ref().is_some_and(|(id, _)| *id == seq) {
            let (_, tx) = self.pending.take().unwrap();
            let reply = if !data["error"].is_null() {
                Err("browser_action_failed")
            } else {
                Ok(data["value"].clone())
            };
            let _ = tx.try_send(reply);
        }
        if changed {
            self.show(responses)?
        }
        Ok(())
    }
}

impl Tabs {
    fn find(&self, generation: u64) -> ResultOf<Arc<Mutex<Page>>> {
        self.pages
            .iter()
            .find(|p| {
                p.lock()
                    .is_ok_and(|p| p.generation == generation && !p.closed)
            })
            .cloned()
            .ok_or("no_page")
    }

    fn add(&mut self, id: usize, owned: bool) -> ResultOf<Arc<Mutex<Page>>> {
        self.pages.retain(|p| p.lock().is_ok_and(|p| !p.closed));
        if self.pages.len() >= 50 {
            return Err("tab_limit");
        }
        let generation = next();
        let page = Arc::new(Mutex::new(Page {
            id,
            generation,
            owned,
            control: if owned { "idle" } else { "private" },
            ..Page::default()
        }));
        self.pages.push(page.clone());
        if owned {
            self.selected = Some(generation)
        }
        Ok(page)
    }

    fn list(&self) -> ResultOf<Value> {
        let mut tabs = vec![];
        for page in &self.pages {
            let p = lock(page)?;
            if p.closed || p.control == "private" {
                continue;
            }
            if matches!(p.control, "you" | "asks") {
                tabs.push(json!({"index":tabs.len(),"active":Some(p.generation)==self.selected,"userHasControl":true}));
                continue;
            }
            tabs.push(json!({"index":tabs.len(),"url":public_address(&p.url),"title":redact_tool_text(&p.title),"active":Some(p.generation)==self.selected,"opener":if p.owned {"agent"} else {"user"}}));
        }
        Ok(json!({"tabs":tabs}))
    }

    fn select(&mut self, args: &Value, responses: &Sender<Event>) -> ResultOf<Value> {
        let index = args["index"].as_u64();
        let active = self.selected.and_then(|g| self.find(g).ok());
        let target = if let Some(index) = index {
            self.pages
                .iter()
                .filter(|p| p.lock().is_ok_and(|p| !p.closed && p.control != "private"))
                .nth(index as usize)
                .cloned()
        } else if args["action"] == "close" {
            active
        } else {
            None
        }
        .ok_or("invalid_request")?;
        let mut page = lock(&target)?;
        if page.busy || page.control != "idle" {
            return Err("operation_restricted");
        }
        if args["action"] == "close" {
            if !page.owned {
                return Err("operation_restricted");
            }
            page.close(responses)?;
            if self.selected == Some(page.generation) {
                self.selected = None;
            }
        } else {
            page.send(responses, json!({"op":"select","reveal":true}))?;
            self.selected = Some(page.generation);
        }
        drop(page);
        self.list()
    }
}

impl State {
    pub(in super::super) fn revoke_device_lease(
        &self,
        session_id: Option<&str>,
        serial: &str,
    ) -> bool {
        self.devices.revoke(session_id, serial)
    }

    pub(in super::super) fn revoke_other_device_leases(
        &self,
        keep_session_id: &str,
        serial: &str,
    ) -> bool {
        self.devices.revoke_others(keep_session_id, serial)
    }

    pub(in super::super) fn sync_device_rows(
        &self,
        bound_rows: &HashMap<usize, String>,
        live_sessions: &std::collections::HashSet<String>,
        ended_sessions: &std::collections::HashSet<String>,
    ) {
        self.devices
            .sync_rows(bound_rows, live_sessions, ended_sessions);
    }

    #[cfg(test)]
    pub(in super::super) fn claim_device_for_test(
        &self,
        row_id: usize,
        session_id: &str,
        serial: &str,
        app: Option<&str>,
    ) {
        self.devices.claim_for_test(row_id, session_id, serial, app);
    }

    #[cfg(test)]
    pub(in super::super) fn has_device_lease(
        &self,
        serial: &str,
        session_id: Option<&str>,
    ) -> bool {
        self.devices.has_lease(serial, session_id)
    }

    #[cfg(test)]
    pub(in super::super) fn track_device_cancel_for_test(
        &self,
        serial: &str,
        row_id: usize,
        session_id: Option<&str>,
        flag: Arc<std::sync::atomic::AtomicBool>,
    ) -> Box<dyn std::any::Any> {
        Box::new(
            self.devices
                .track_cancel_flag(serial, row_id, session_id, flag),
        )
    }

    pub(in super::super) fn browser_reply(
        &mut self,
        id: usize,
        data: &Value,
        responses: &Sender<Event>,
    ) {
        if let Some(tabs) = self.rows.get(&id)
            && let Some(g) = data["generation"].as_u64()
            && let Ok(page) = tabs.find(g)
            && let Ok(mut p) = page.lock()
            && p.receive(data, responses).is_err()
        {
            p.closed = true;
            p.pending = None;
        }
    }

    pub(in super::super) fn close_row(&mut self, id: usize, responses: &Sender<Event>) {
        self.devices.close_row(id);
        if let Some(tabs) = self.rows.remove(&id) {
            for page in tabs.pages {
                if let Ok(mut p) = page.lock()
                    && !p.closed
                    && p.close(responses).is_err()
                {
                    eprintln!("Could not release browser tab");
                }
            }
        }
    }

    fn tabs(&mut self, id: usize, session: Option<&str>, responses: &Sender<Event>) -> &mut Tabs {
        if self
            .rows
            .get(&id)
            .is_some_and(|t| t.session.as_deref() != session)
        {
            self.close_row(id, responses)
        }
        self.rows.entry(id).or_insert_with(|| Tabs {
            session: session.map(str::to_owned),
            ..Tabs::default()
        })
    }

    pub(in super::super) fn user_browser(
        &mut self,
        id: usize,
        resume: &Resume,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let session = resume.bound(id);
        if session.is_none() && data["draft"] != true {
            return Err("session_closed");
        }
        let tabs = self.tabs(id, session, responses);
        let op = data["op"].as_str().ok_or("invalid_request")?;
        let generation = data["generation"].as_u64().ok_or("invalid_request")?;
        let reply = json!({"action":"sessionBrowser","command":"builtin","ok":true});
        let page = if op == "new" || (generation == 0 && op == "navigate") {
            let page = tabs.add(id, false)?;
            if op == "new" {
                lock(&page)?.send(responses, json!({"op":"blank"}))?;
                return Ok(reply);
            }
            page
        } else {
            tabs.find(generation)?
        };
        let mut p = lock(&page)?;
        match op {
            "close" => {
                p.close(responses)?;
                if tabs.selected == Some(generation) {
                    tabs.selected = None
                }
            }
            "takeOver" if p.control == "agent" => p.set_control("you", responses)?,
            "handBack" if p.control == "you" => p.set_control("idle", responses)?,
            "done" if p.control == "asks" => {
                p.completed_step = Some(p.reason.clone());
                p.set_control("idle", responses)?;
            }
            "share" if session.is_some() && !p.busy && p.control == "private" && p.created => {
                p.set_control("idle", responses)?;
                tabs.selected = Some(generation);
            }
            "private" if !p.busy && p.control == "idle" => {
                p.owned = false;
                p.set_control("private", responses)?;
                if tabs.selected == Some(generation) {
                    tabs.selected = None
                }
            }
            "navigate" | "reload" | "back" | "forward" if p.control != "agent" && !p.loading => {
                let mut cmd = json!({"op":op,"seq":next()});
                if op == "navigate" {
                    let raw = data["url"].as_str().ok_or("invalid_request")?;
                    let target = if raw.contains("://") {
                        url(raw)?
                    } else {
                        url(&format!("https://{raw}"))?
                    };
                    if !p.created {
                        p.send(responses, json!({"op":"create","private":true}))?;
                        p.created = true;
                    }
                    if p.control == "idle" {
                        p.owned = false;
                        p.set_control("private", responses)?;
                        if tabs.selected == Some(generation) {
                            tabs.selected = None
                        }
                    }
                    p.origin = target.origin().ascii_serialization();
                    cmd["url"] = json!(target.as_str());
                }
                if !p.created {
                    return Err("no_page");
                }
                p.send(responses, cmd)?;
                p.loading = true;
                p.show(responses)?;
            }
            _ => return Err("operation_restricted"),
        }
        Ok(reply)
    }

    pub(super) fn prepare(
        &mut self,
        scope: terminal::Scope,
        raw: &Value,
        name: &str,
        args: Value,
        cancel: CancelToken,
        responses: &Sender<Event>,
        ports: &remote::Ports,
        upload: Option<(Sender<Next>, u64, ToolCallRequest)>,
        approval: &mut impl FnMut(String) -> ResultOf<mpsc::Receiver<ResultOf<Value>>>,
    ) -> ResultOf<Deferred> {
        let id = scope.id;
        let tabs = self.tabs(id, scope.session.as_deref(), responses);
        let default = raw
            .pointer("/browser/defaultEngine")
            .and_then(Value::as_str)
            .unwrap_or("builtin");
        if name == "browser_select_target" {
            tabs.builtin = true
        }
        if name == "browser_targets" || name == "browser_select_target" {
            let engine = if tabs.builtin { "builtin" } else { default };
            let data = json!({"engine":engine,"defaultEngine":default,"overridden":tabs.builtin,"current":{"id":engine,"engine":engine,"online":engine=="builtin"},"targets":[]});
            return Ok(Box::new(move || result(Ok(data))));
        }
        if default != "builtin" && !tabs.builtin {
            return Err("browser_target_unavailable");
        }
        let create = name == "browser_tabs" && args["action"] == "new";
        if name == "browser_tabs" && !create {
            let value = if args["action"] == "list" {
                tabs.list()?
            } else {
                tabs.select(&args, responses)?
            };
            return Ok(Box::new(move || result(Ok(value))));
        }
        let current = tabs.selected.and_then(|g| tabs.find(g).ok());
        let mut requested_origin = None;
        let address = if create {
            None
        } else if name == "browser_navigate" {
            Some(url(args["url"].as_str().ok_or("invalid_request")?)?)
        } else if let Some(p) = &current {
            let p = lock(p)?;
            if !p.url.is_empty() {
                Some(url(&p.url)?)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(target) = &address {
            if local_site(target) {
                if target
                    .port_or_known_default()
                    .is_some_and(|port| ports.blocked(port))
                {
                    return Err("operation_restricted");
                }
            } else if raw
                .pointer("/general/strictPermissions")
                .is_some_and(|v| v == true)
            {
                requested_origin = Some(target.origin().ascii_serialization());
            }
        }
        let page = if create || current.is_none() && name == "browser_navigate" {
            tabs.add(id, true)?
        } else {
            current.ok_or("no_page")?
        };
        let mut state = lock(&page)?;
        if state.busy || state.loading {
            return Err("browser_busy");
        }
        if !matches!(state.control, "idle" | "asks")
            || state.control == "asks" && name != "browser_ask_user"
        {
            return Err("user_has_control");
        }
        state.busy = true;
        let document = state.document;
        drop(state);
        let name = name.to_owned();
        let mut op = Operation {
            page,
            cancel,
            responses: responses.clone(),
            document,
        };
        let list = if create { Some(tabs.list()?) } else { None };
        let pending = requested_origin.map(approval).transpose()?;
        Ok(Box::new(move || {
            if let Some(wait) = pending
                && let Err(code) = await_action(wait, &op.cancel)
            {
                return result(Err(code));
            }
            if let Err(code) = op.acquire() {
                return result(Err(code));
            }
            if let Some(value) = list {
                return result(Ok(value));
            }
            if let Some((wake, generation, request)) = upload {
                return result(op.upload(&args, scope, wake, generation, request));
            }
            op.run(&name, &args)
        }))
    }
}

struct Operation {
    page: Arc<Mutex<Page>>,
    cancel: CancelToken,
    responses: Sender<Event>,
    document: u64,
}

impl Operation {
    fn active(&self) -> ResultOf<MutexGuard<'_, Page>> {
        let state = lock(&self.page)?;
        if self.cancel.is_cancelled() || state.closed || !state.busy || state.control != "agent" {
            return Err("browser_stopped");
        }
        Ok(state)
    }

    fn acquire(&mut self) -> ResultOf<()> {
        let created = {
            let mut p = lock(&self.page)?;
            if p.closed
                || p.document != self.document
                || self.cancel.is_cancelled()
                || !matches!(p.control, "idle" | "asks")
            {
                return Err("browser_stopped");
            }
            if p.control == "asks" {
                return Ok(());
            }
            p.control = "agent";
            let created = p.created;
            if !created {
                p.created = true;
            }
            created
        };
        if !created {
            if let Err(error) = self.request(json!({"op":"create","reveal":true})) {
                lock(&self.page)?.close(&self.responses)?;
                return Err(error);
            }
        }
        let mut p = self.active()?;
        p.set_control("agent", &self.responses)?;
        Ok(())
    }

    fn request(&self, mut data: Value) -> ResultOf<Value> {
        let seq = next();
        data["seq"] = json!(seq);
        let (reply, rx) = mpsc::sync_channel(1);
        {
            let mut p = self.active()?;
            if let Some(target) = data["url"].as_str() {
                p.origin = url(target)?.origin().ascii_serialization();
            }
            p.send(&self.responses, data)?;
            p.pending = Some((seq, reply));
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if self.cancel.is_cancelled() {
                return Err("cancelled");
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(value) => return value,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err("browser_stopped"),
            }
        }
        Err("timeout")
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if let Ok(mut p) = self.page.lock() {
            p.busy = false;
            p.pending = None;
            if p.closed {
                return;
            }
            if !p.created {
                p.closed = true;
                return;
            }
            if p.control == "agent" && p.set_control("idle", &self.responses).is_err() {
                eprintln!("Could not release browser control");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_navigation_rejects_local_files_and_credentials() {
        for raw in [
            "file:///C:/temp/test",
            "https://user:pass@example.test",
            "javascript:alert(1)",
            "data:text/plain,hi",
        ] {
            assert!(url(raw).is_err());
        }
        assert!(local_site(&url("http://127.0.0.1:3000").unwrap()));
        assert!(!local_site(&url("https://localhost.example.org").unwrap()));
        assert_eq!(
            public_address("https://example.test/auth?token=private#secret"),
            "https://example.test/auth"
        );
    }

    #[test]
    fn browser_events_require_row_generation_and_request_match() {
        let (tx, _events) = async_channel::unbounded();
        let mut state = State::default();
        let page = state.tabs(1, Some("s"), &tx).add(1, true).unwrap();
        let generation = lock(&page).unwrap().generation;
        let (reply, answer) = mpsc::sync_channel(1);
        lock(&page).unwrap().pending = Some((10, reply));
        for (id, g, seq) in [
            (2, generation, 10),
            (1, generation + 1, 10),
            (1, generation, 11),
        ] {
            state.browser_reply(id, &json!({"generation":g,"seq":seq,"value":"wrong"}), &tx);
            assert!(answer.try_recv().is_err());
        }
        state.browser_reply(
            1,
            &json!({"generation":generation,"seq":10,"value":"good"}),
            &tx,
        );
        assert_eq!(answer.try_recv().unwrap().unwrap(), "good");
        state.tabs(1, Some("other"), &tx);
        assert!(lock(&page).unwrap().closed);
        assert!(state.rows[&1].find(generation).is_err());
    }

    #[test]
    fn browser_takeover_interrupts_work_and_private_pages_do_not_leak() {
        let (tx, _events) = async_channel::unbounded();
        let mut tabs = Tabs::default();
        let user = tabs.add(1, false).unwrap();
        lock(&user).unwrap().url = "https://private.test/".into();
        let agent = tabs.add(1, true).unwrap();
        let mut p = lock(&agent).unwrap();
        p.control = "agent";
        p.created = true;
        let (reply, answer) = mpsc::sync_channel(1);
        p.pending = Some((11, reply));
        p.nodes.insert("e2".into(), 123);
        p.receive(&json!({"method":"Network.requestWillBeSent","value":{"request":{"url":"https://example.test/a?secret=sensitive","headers":{"Cookie":"sensitive"}}}}),&tx).unwrap();
        assert_eq!(p.requests[0]["url"], "https://example.test/a");
        assert!(!p.requests[0].to_string().contains("sensitive"));
        p.set_control("you", &tx).unwrap();
        assert!(answer.recv().is_err());
        assert!(p.nodes.is_empty() && p.requests.is_empty());
        drop(p);
        let list = tabs.list().unwrap();
        assert_eq!(list["tabs"].as_array().unwrap().len(), 1);
        assert!(!list.to_string().contains("private.test"));
        assert!(
            tabs.select(&json!({"action":"close","index":0}), &tx)
                .is_err()
        );
    }
}
