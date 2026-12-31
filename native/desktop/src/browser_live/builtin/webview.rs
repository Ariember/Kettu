//! One STA and one ephemeral environment while the desktop has open pages. Each tab
//! gets its own InPrivate profile. COM objects never leave the message loop.
use crate::{
    host::CommandLine,
    inline_surface::{self, Surface},
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Threading::GetCurrentThreadId,
        },
        UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w},
};

struct Command {
    id: usize,
    generation: u64,
    surface: Option<Surface>,
    data: Value,
}

pub(super) struct Worker {
    tx: async_channel::Sender<Command>,
    thread: Arc<AtomicU32>,
}

impl Worker {
    pub(super) fn start(host: async_channel::WeakSender<CommandLine>) -> Self {
        // The UI is the sole producer. Keep the normal backlog bounded in
        // send(), but always admit a close for a previously accepted tab.
        let (tx, rx) = async_channel::unbounded();
        let (output, replies) = mpsc::sync_channel::<Reply>(128);
        // Keep JSON processing and backpressure off the window thread.
        thread::spawn(move || {
            for reply in replies {
                let Some(host) = host.upgrade() else { break };
                if host.send_blocking(reply.frame()).is_err() {
                    break;
                }
            }
        });
        let thread = Arc::new(AtomicU32::new(0));
        let tid = thread.clone();
        thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                return;
            }
            let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
            tid.store(GetCurrentThreadId(), Ordering::Release);
            let folder = tempfile::Builder::new().prefix("kettu-web-").tempdir();
            run(rx, output, folder.as_ref().ok().map(|dir| dir.path()));
            tid.store(0, Ordering::Release);
            CoUninitialize();
            if let Ok(folder) = folder {
                inline_surface::cleanup_profile(folder);
            }
        });
        Self { tx, thread }
    }

    pub(super) fn send(
        &self,
        id: usize,
        generation: u64,
        surface: Option<Surface>,
        data: Value,
    ) -> bool {
        if self.tx.len() >= 64 && data["op"] != "close" {
            return false;
        }
        if self
            .tx
            .try_send(Command {
                id,
                generation,
                surface,
                data,
            })
            .is_err()
        {
            return false;
        }
        self.wake();
        true
    }

    pub(super) fn close(&self, id: usize, generation: u64) {
        self.send(id, generation, None, json!({"op":"close"}));
    }

    fn wake(&self) {
        let tid = self.thread.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Disconnect before waking the pump, including during startup.
        self.tx.close();
        self.wake();
    }
}

struct Reply {
    id: usize,
    data: Value,
    raw: Option<String>,
}

impl Reply {
    fn frame(mut self) -> CommandLine {
        if let Some(raw) = self.raw {
            let parsed = (raw.len() <= 6 * 1024 * 1024)
                .then(|| serde_json::from_str::<Value>(&raw).ok())
                .flatten();
            if let Some(mut value) = parsed {
                // The host only needs request metadata. Never forward headers or bodies.
                for key in ["request", "response", "redirectResponse"] {
                    if let Some(map) = value.get_mut(key).and_then(Value::as_object_mut) {
                        map.retain(|k, _| {
                            matches!(
                                k.as_str(),
                                "url" | "status" | "method" | "encodedDataLength"
                            )
                        });
                    }
                }
                self.data["value"] = value;
            } else {
                self.data["error"] = json!("invalid_result");
            }
        }
        CommandLine::browser_reply(self.id, self.data)
    }
}

#[derive(Clone)]
struct Endpoint {
    id: usize,
    generation: u64,
    out: mpsc::SyncSender<Reply>,
}

impl Endpoint {
    fn reply(&self, mut data: Value, raw: Option<String>) {
        data["action"] = json!("builtinReply");
        data["generation"] = json!(self.generation);
        if self
            .out
            .try_send(Reply {
                id: self.id,
                data,
                raw,
            })
            .is_err()
        {
            // Do not continue acting on a page whose events could not be delivered.
            unsafe {
                PostQuitMessage(1);
            }
        }
    }
    fn fail(&self, seq: u64) {
        self.reply(json!({"seq":seq,"error":"unavailable"}), None)
    }
}

fn run(
    rx: async_channel::Receiver<Command>,
    out: mpsc::SyncSender<Reply>,
    folder: Option<&std::path::Path>,
) {
    let mut env = None;
    let mut tabs = HashMap::<(usize, u64), Tab>::new();
    loop {
        loop {
            // A closed window no longer needs queued navigations or a new runtime.
            if rx.is_closed() {
                return;
            }
            let cmd = match rx.try_recv() {
                Ok(c) => c,
                Err(async_channel::TryRecvError::Empty) => break,
                Err(_) => return,
            };
            let op = cmd.data["op"].as_str().unwrap_or_default();
            let seq = cmd.data["seq"].as_u64().unwrap_or(0);
            let ep = Endpoint {
                id: cmd.id,
                generation: cmd.generation,
                out: out.clone(),
            };
            let key = (cmd.id, cmd.generation);
            if op == "create" {
                if env.is_none() {
                    env = folder.and_then(|path| environment(path).ok());
                }
                let tab = env
                    .as_ref()
                    .zip(cmd.surface)
                    .and_then(|(env, surface)| Tab::open(env, surface, ep.clone()).ok());
                if let Some(tab) = tab {
                    tabs.insert(key, tab);
                    ep.reply(json!({"seq":seq}), None);
                } else {
                    ep.fail(seq);
                }
                continue;
            }
            let Some(tab) = tabs.get_mut(&key) else {
                if seq != 0 {
                    ep.fail(seq)
                }
                continue;
            };
            if op == "close" {
                tabs.remove(&key);
            } else if tab.command(op, seq, &cmd.data).is_err() {
                ep.fail(seq);
            }
        }
        let mut msg = MSG::default();
        unsafe {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                return;
            }
            // Surface geometry changes post WM_NULL. CDP traffic and mouse moves
            // must not force layout checks across every background session.
            let idle = msg.message == WM_TIMER && msg.wParam.0 == inline_surface::IDLE_TIMER;
            if (msg.message == WM_NULL || idle) && !msg.hwnd.is_invalid() {
                tabs.retain(|_, tab| {
                    if tab.window.0 != msg.hwnd || tab.sync().is_ok() {
                        return true;
                    }
                    tab.endpoint.fail(0);
                    false
                });
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn environment(path: &std::path::Path) -> webview2_com::Result<ICoreWebView2Environment> {
    let (tx, rx) = mpsc::channel();
    let opts = CoreWebView2EnvironmentOptions::default();
    unsafe {
        opts.set_are_browser_extensions_enabled(false);
        opts.set_allow_single_sign_on_using_os_primary_account(false);
        opts.set_exclusive_user_data_folder_access(true);
        let opts: ICoreWebView2EnvironmentOptions = opts.into();
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(path.as_os_str()),
            &opts,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                let _ = tx.send(hr.ok().and(env));
                Ok(())
            })),
        )?;
    }
    wait_with_pump(rx)?.ok_or(Error::TaskCanceled)
}

struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct Tab {
    endpoint: Endpoint,
    controller: ICoreWebView2Controller,
    view: ICoreWebView2,
    slot: inline_surface::Worker,
    window: Window,
    allowed: Rc<RefCell<Option<String>>>,
    pending: Rc<Cell<u64>>,
    agent: bool,
    bounds: RECT,
    shared: Rc<Cell<bool>>,
}

impl Drop for Tab {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.Close();
        }
    }
}

fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.origin().ascii_serialization())
}

fn cdp_allowed(method: &str) -> bool {
    matches!(
        method,
        "Page.enable"
            | "Page.getFrameTree"
            | "Page.getLayoutMetrics"
            | "Page.captureScreenshot"
            | "Accessibility.enable"
            | "Accessibility.getFullAXTree"
            | "DOM.enable"
            | "DOM.describeNode"
            | "DOM.focus"
            | "DOM.resolveNode"
            | "DOM.scrollIntoViewIfNeeded"
            | "Emulation.setDeviceMetricsOverride"
            | "Input.dispatchKeyEvent"
            | "Input.dispatchMouseEvent"
            | "Input.insertText"
            | "Runtime.enable"
            | "Runtime.evaluate"
            | "Runtime.callFunctionOn"
            | "Network.enable"
            | "Log.enable"
    )
}

impl Tab {
    fn open(
        env: &ICoreWebView2Environment,
        surface: Surface,
        endpoint: Endpoint,
    ) -> webview2_com::Result<Self> {
        let (tx, rx) = mpsc::channel();
        // The static host starts hidden. Surface::sync reparents it at first paint.
        let window = Window(unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1024,
                768,
                None,
                None,
                None,
                None,
            )?
        });
        unsafe {
            let env = env.cast::<ICoreWebView2Environment10>()?;
            let options = env.CreateCoreWebView2ControllerOptions()?;
            options.SetIsInPrivateModeEnabled(true)?;
            options.SetProfileName(&HSTRING::from(format!(
                "tab-{}-{}",
                endpoint.id, endpoint.generation
            )))?;
            env.CreateCoreWebView2ControllerWithOptions(
                window.0,
                &options,
                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl| {
                    let _ = tx.send(hr.ok().and(ctrl));
                    Ok(())
                })),
            )?;
        }
        let controller = wait_with_pump(rx)?.ok_or(Error::TaskCanceled)?;
        let view = unsafe { controller.CoreWebView2()? };
        let slot = surface.attach(window.0);
        let mut tab = Self {
            endpoint,
            controller,
            view,
            slot,
            window,
            allowed: Default::default(),
            pending: Default::default(),
            agent: false,
            bounds: RECT::default(),
            shared: Default::default(),
        };
        inline_surface::install_focus_exit(&tab.controller, tab.window.0)
            .map_err(|_| Error::TaskCanceled)?;
        tab.configure()?;
        tab.sync()?;
        Ok(tab)
    }

    fn sync(&mut self) -> webview2_com::Result<()> {
        self.sync_at(std::time::Instant::now())
    }

    fn sync_at(&mut self, now: std::time::Instant) -> webview2_com::Result<()> {
        let hwnd = self.window.0;
        let was_idle = self.slot.idle();
        self.slot
            .sync_at(Some(&self.controller), self.agent, now)
            .map_err(|_| Error::TaskCanceled)?;
        if !was_idle && self.slot.idle() && !self.shared.get() && self.pending.get() == 0 {
            self.suspend_if_quiet();
        }
        unsafe {
            let mut bounds = RECT::default();
            GetClientRect(hwnd, &mut bounds)?;
            if self.bounds != bounds {
                self.controller.SetBounds(bounds)?;
                self.bounds = bounds;
            }
        }
        Ok(())
    }

    fn suspend_if_quiet(&self) {
        // IsVisible(true) resumes the document, including when an agent
        // takes control. Never suspend active media or shared automation.
        unsafe {
            let Ok(view) = self.view.cast::<ICoreWebView2_8>() else {
                return;
            };
            let mut playing = BOOL::default();
            if view.IsDocumentPlayingAudio(&mut playing).is_err() || playing.as_bool() {
                return;
            }
            // The runtime can decline suspension, e.g. for a busy document.
            let completed = TrySuspendCompletedHandler::create(Box::new(|status, _| {
                if let Err(error) = status {
                    eprintln!("WebView2 suspend failed ({:?})", error.code());
                }
                Ok(())
            }));
            if let Err(error) = view.TrySuspend(&completed) {
                eprintln!("WebView2 suspend unavailable ({:?})", error.code());
            }
        }
    }

    fn configure(&self) -> webview2_com::Result<()> {
        let view = &self.view;
        let mut token = 0;
        unsafe {
            self.controller
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            let settings = view.Settings()?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetAreDevToolsEnabled(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            settings
                .cast::<ICoreWebView2Settings3>()?
                .SetAreBrowserAcceleratorKeysEnabled(false)?;
            let settings = settings.cast::<ICoreWebView2Settings4>()?;
            settings.SetIsPasswordAutosaveEnabled(false)?;
            settings.SetIsGeneralAutofillEnabled(false)?;
            let notice = self.endpoint.clone();
            view.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(a) = args {
                        a.SetHandled(true)?;
                        notice.reply(json!({"blocked":true}), None);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            view.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(a) = args {
                        a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            view.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(|_, args| {
                    if let Some(a) = args {
                        a.SetCancel(true)?;
                        a.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            view.cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                        if let Some(a) = args {
                            a.SetCancel(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            view.cast::<ICoreWebView2_10>()?
                .add_BasicAuthenticationRequested(
                    &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
                        if let Some(a) = args {
                            a.SetCancel(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            let ep = self.endpoint.clone();
            view.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    ep.fail(0);
                    Ok(())
                })),
                &mut token,
            )?;
            let allowed = self.allowed.clone();
            let ep = self.endpoint.clone();
            view.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(a) = args {
                        let mut raw = PWSTR::null();
                        a.Uri(&mut raw)?;
                        let next = origin(&take_pwstr(raw));
                        if next.is_none() || next != *allowed.borrow() {
                            a.SetCancel(true)?;
                            ep.reply(json!({"blocked":true}), None);
                        } else {
                            ep.reply(json!({"loading":true}), None);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let ep = self.endpoint.clone();
            view.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |view, _| {
                    if let Some(v) = view {
                        ep.reply(location(&v)?, None);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let pending = self.pending.clone();
            let ep = self.endpoint.clone();
            view.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |view, args| {
                    if let (Some(v), Some(a)) = (view, args) {
                        let mut ok = BOOL::default();
                        a.IsSuccess(&mut ok)?;
                        let mut data = location(&v)?;
                        data["seq"] = json!(pending.replace(0));
                        data["loading"] = json!(false);
                        if !ok.as_bool() {
                            data["error"] = json!("navigation_failed");
                        }
                        ep.reply(data, None);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let ep = self.endpoint.clone();
            view.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |view, _| {
                    if let Some(v) = view {
                        ep.reply(location(&v)?, None);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let ep = self.endpoint.clone();
            view.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |view, _| {
                    if let Some(v) = view {
                        ep.reply(location(&v)?, None);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            for method in [
                "Page.frameStartedLoading",
                "Page.frameStoppedLoading",
                "Page.frameNavigated",
                "Network.requestWillBeSent",
                "Network.responseReceived",
                "Network.loadingFinished",
                "Network.loadingFailed",
                "Runtime.consoleAPICalled",
                "Log.entryAdded",
            ] {
                let ep = self.endpoint.clone();
                let shared = self.shared.clone();
                let receiver = view.GetDevToolsProtocolEventReceiver(&HSTRING::from(method))?;
                receiver.add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                        if shared.get()
                            && let Some(args) = args
                        {
                            let mut raw = PWSTR::null();
                            args.ParameterObjectAsJson(&mut raw)?;
                            ep.reply(json!({"method":method}), Some(take_pwstr(raw)));
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
            let (tx, rx) = mpsc::channel();
            view.CallDevToolsProtocolMethod(
                w!("Page.setInterceptFileChooserDialog"),
                w!("{\"enabled\":true}"),
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, _| {
                    let _ = tx.send(hr);
                    Ok(())
                })),
            )?;
            wait_with_pump(rx)??;
        }
        Ok(())
    }

    fn command(&mut self, op: &str, seq: u64, data: &Value) -> webview2_com::Result<()> {
        let ep = self.endpoint.clone();
        unsafe {
            match op {
                "ownership" => {
                    self.shared.set(data["shared"] == true);
                    self.agent = data["agent"] == true;
                    let _ = EnableWindow(self.window.0, !self.agent);
                    self.sync()?;
                }
                "cdp" => {
                    let method = data["method"]
                        .as_str()
                        .filter(|m| self.shared.get() && cdp_allowed(m))
                        .ok_or(Error::TaskCanceled)?;
                    self.view.CallDevToolsProtocolMethod(
                        &HSTRING::from(method),
                        &HSTRING::from(data["params"].to_string()),
                        &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                            move |hr, raw| {
                                if hr.is_ok() {
                                    ep.reply(json!({"seq":seq}), Some(raw));
                                } else {
                                    ep.fail(seq);
                                }
                                Ok(())
                            },
                        )),
                    )?;
                }
                "navigate" | "back" | "forward" | "reload" => {
                    if self.pending.get() != 0 {
                        return Err(Error::TaskCanceled);
                    }
                    self.pending.set(seq);
                    let result = match op {
                        "navigate" => {
                            let url = data["url"].as_str().unwrap_or_default();
                            let Some(next) = origin(url) else {
                                self.pending.set(0);
                                return Err(Error::TaskCanceled);
                            };
                            self.allowed.replace(Some(next));
                            self.view.Navigate(&HSTRING::from(url))
                        }
                        "back" => self.view.GoBack(),
                        "forward" => self.view.GoForward(),
                        _ => self.view.Reload(),
                    };
                    if result.is_err() {
                        self.pending.set(0);
                    }
                    result?;
                }
                _ => return Err(Error::TaskCanceled),
            }
        }
        Ok(())
    }
}

fn location(view: &ICoreWebView2) -> windows::core::Result<Value> {
    let mut url = PWSTR::null();
    let mut title = PWSTR::null();
    let mut back = BOOL::default();
    let mut forward = BOOL::default();
    unsafe {
        view.CanGoBack(&mut back)?;
        view.CanGoForward(&mut forward)?;
        view.Source(&mut url)?;
        let url = take_pwstr(url);
        view.DocumentTitle(&mut title)?;
        Ok(
            json!({"url":url,"title":take_pwstr(title),"canGoBack":back.as_bool(),"canGoForward":forward.as_bool()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Request;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::{Duration, Instant},
    };

    #[test]
    #[ignore = "requires WebView2, Node dependencies and loopback access"]
    fn builtin_browser_webview2_tools_roundtrip() {
        let result = std::process::Command::new("node")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .arg("preview/check-browser-webview.mjs")
            .arg(std::env::current_exe().unwrap())
            .status()
            .expect("run the browser tool fixture");
        assert!(result.success(), "browser tool fixture failed");
    }

    // The scripted and opt-in live checks provide a pipe. The test never starts an agent.
    #[test]
    #[ignore = "WebView2 pipe for the browser fixtures"]
    fn browser_agent_pipe() {
        if std::env::var_os("KETTU_BROWSER_TEST_PIPE").is_none() {
            return;
        }
        let (tx, rx) = async_channel::bounded::<CommandLine>(128);
        let worker = Worker::start(tx.downgrade());
        let replies = thread::spawn(move || {
            while let Ok(reply) = rx.recv_blocking() {
                println!("KETTU_REPLY {}", serde_json::to_string(&reply).unwrap());
            }
        });
        for line in std::io::stdin().lines() {
            let mut frame: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let id = frame["id"].as_u64().unwrap() as usize;
            let data = frame["data"].take();
            let generation = data["generation"].as_u64().unwrap();
            assert!(worker.send(id, generation, Some(Surface::default()), data));
        }
        drop(worker);
        drop(tx);
        replies.join().unwrap();
    }

    #[test]
    fn builtin_browser_limits_navigation_and_devtools() {
        assert_eq!(
            origin("http://localhost:5173/test").as_deref(),
            Some("http://localhost:5173")
        );
        for url in [
            "javascript:alert(0)",
            "data:text/html,hi",
            "file:///C:/temp",
            "about:blank",
            "https://user@example.org",
        ] {
            assert_eq!(origin(url), None);
        }
        for method in [
            "DOM.setFileInputFiles",
            "Network.getAllCookies",
            "Browser.close",
            "Target.createTarget",
        ] {
            assert!(!cdp_allowed(method));
        }
        assert!(cdp_allowed("Accessibility.getFullAXTree"));
        assert!(cdp_allowed("Emulation.setDeviceMetricsOverride"));
    }

    #[test]
    fn builtin_browser_omits_headers_and_request_bodies() {
        let frame=Reply{id:1,data:json!({}),raw:Some(json!({"request":{"method":"POST","headers":{"X-Test":"private"},"postData":"private"}}).to_string())}.frame();
        let Request::Service { data, .. } = frame.request else {
            panic!()
        };
        assert_eq!(data["value"]["request"], json!({"method":"POST"}));
    }

    #[test]
    #[ignore = "requires Windows Evergreen WebView2 Runtime"]
    fn idle_webview_restores_rendering_and_releases_its_process() {
        use windows::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        };
        let folder = tempfile::tempdir().unwrap();
        // This test owns its private STA, profile and process handle.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let env = environment(folder.path()).unwrap();
            let (out, _rx) = mpsc::sync_channel(128);
            let mut tab = Tab::open(
                &env,
                Surface::default(),
                Endpoint {
                    id: 0,
                    generation: 1,
                    out,
                },
            )
            .unwrap();
            let mut pid = 0;
            tab.view.BrowserProcessId(&mut pid).unwrap();
            let process = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).unwrap();
            let view = tab.view.cast::<ICoreWebView2_19>().unwrap();
            let level = || {
                let mut target = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL;
                view.MemoryUsageTargetLevel(&mut target).unwrap();
                target
            };
            let mut visible = BOOL::default();
            tab.controller.IsVisible(&mut visible).unwrap();
            assert!(!visible.as_bool());
            assert_eq!(level(), COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            tab.sync_at(Instant::now() + Duration::from_secs(60))
                .unwrap();
            assert_eq!(level(), COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            tab.command("ownership", 0, &json!({"agent": true, "shared": true}))
                .unwrap();
            tab.controller.IsVisible(&mut visible).unwrap();
            assert!(visible.as_bool());
            assert_eq!(level(), COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            drop(view);
            drop(tab);
            drop(env);
            CoUninitialize();
            let outcome = WaitForSingleObject(process, 10_000);
            CloseHandle(process).unwrap();
            assert_eq!(outcome, WAIT_OBJECT_0);
        }
        folder.close().unwrap();
    }

    #[test]
    #[ignore = "opens two hidden WebView2 controllers against a loopback fixture"]
    fn builtin_browser_webview2_smoke() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let stop = Arc::new(std::sync::atomic::AtomicBool::default());
        let done = stop.clone();
        server.set_nonblocking(true).unwrap();
        let server_thread = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if let Ok((mut conn, _)) = server.accept() {
                    let _ = conn.set_read_timeout(Some(Duration::from_secs(1)));
                    if conn.read(&mut [0; 4096]).unwrap_or_default() > 0 {
                        let html = r#"<!doctype html><title>Test</title><input autofocus aria-label="Name"><button onclick="document.title=document.querySelector('input').value">Save</button>"#;
                        let _ = write!(
                            conn,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                    }
                } else {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });
        let (tx, rx) = async_channel::bounded::<CommandLine>(128);
        let worker = Worker::start(tx.downgrade());
        let send = |generation: u64, seq, mut data: Value| {
            let id = if generation == 3 {
                1
            } else {
                generation as usize
            };
            data["seq"] = json!(seq);
            assert!(worker.send(id, generation, Some(Surface::default()), data));
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                assert!(Instant::now() < deadline, "timeout on command {seq}");
                if let Ok(cmd) = rx.try_recv() {
                    let Request::Service { data, .. } = cmd.request else {
                        panic!()
                    };
                    if cmd.id == id && data["generation"] == generation && data["seq"] == seq {
                        assert!(
                            data["error"].is_null(),
                            "command {seq} failed: {}",
                            data["error"]
                        );
                        break data;
                    }
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let cdp = |id, seq, method: &str, params: Value| {
            send(id, seq, json!({"op":"cdp","method":method,"params":params}))["value"].clone()
        };
        for id in [1, 2, 3] {
            send(id, 1, json!({"op":"create"}));
            assert!(worker.send(
                if id == 3 { 1 } else { id as usize },
                id,
                None,
                json!({"op":"ownership","shared":true,"agent":true})
            ));
            cdp(id, 2, "Page.enable", json!({}));
            let page = send(id, 3, json!({"op":"navigate","url":url}));
            assert_eq!(page["url"], url);
            let tree = cdp(id, 4, "Accessibility.getFullAXTree", json!({}));
            assert!(
                tree["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|n| n["name"]["value"] == "Save")
            );
            let result = cdp(
                id,
                5,
                "Runtime.evaluate",
                json!({"expression":"localStorage.getItem('test')"}),
            );
            assert_eq!(result["result"]["subtype"], "null");
            cdp(
                id,
                6,
                "Runtime.evaluate",
                json!({"expression":"localStorage.setItem('test','value');document.querySelector('input').focus()"}),
            );
            cdp(id, 7, "Input.insertText", json!({"text":"Kettu"}));
            let position = cdp(
                id,
                8,
                "Runtime.evaluate",
                json!({
                    "expression":"(()=>{const r=document.querySelector('button').getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]})()",
                    "returnByValue":true
                }),
            );
            let point = &position["result"]["value"];
            for (seq, kind, buttons) in [
                (11, "mouseMoved", 0),
                (12, "mousePressed", 1),
                (13, "mouseReleased", 0),
            ] {
                cdp(
                    id,
                    seq,
                    "Input.dispatchMouseEvent",
                    json!({
                        "type":kind,"x":point[0],"y":point[1],"button":"left","buttons":buttons,"clickCount":1
                    }),
                );
            }
            let result = cdp(
                id,
                14,
                "Runtime.evaluate",
                json!({"expression":"document.title"}),
            );
            assert_eq!(result["result"]["value"], "Kettu");
            let image = cdp(id, 9, "Page.captureScreenshot", json!({"format":"jpeg"}));
            assert!(image["data"].as_str().is_some_and(|s| s.len() > 512));
        }
        stop.store(true, Ordering::Relaxed);
        server_thread.join().unwrap();
        worker.close(1, 1);
        let title = cdp(
            3,
            10,
            "Runtime.evaluate",
            json!({"expression":"document.title"}),
        );
        assert_eq!(title["result"]["value"], "Kettu");
        worker.close(1, 3);
        worker.close(2, 2);
        let sta = Arc::downgrade(&worker.thread);
        drop(worker);
        let deadline = Instant::now() + Duration::from_secs(10);
        while sta.upgrade().is_some() {
            assert!(
                Instant::now() < deadline,
                "the WebView2 worker did not retire"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}
