//! Windows isolated bidirectional WebView2 window for custom plugin HTML views.
//!
//! Runs on a dedicated COM STA thread with an exclusive InPrivate profile, offline CDP
//! enforcement, pre-document lockdown script, resource firewall, and authenticated bidirectional
//! `WebMessageReceived` / `PostWebMessageAsJson` messaging.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::mem::size_of;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use serde_json::Value;
use tempfile::TempDir;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, BasicAuthenticationRequestedEventHandler,
    CallDevToolsProtocolMethodCompletedHandler, ClientCertificateRequestedEventHandler,
    ContextMenuRequestedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DownloadStartingEventHandler, FrameChildFrameCreatedEventHandler, FrameCreatedEventHandler,
    FrameNavigationStartingEventHandler, FramePermissionRequestedEventHandler,
    FrameScreenCaptureStartingEventHandler, LaunchingExternalUriSchemeEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, NotificationReceivedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, SaveAsUIShowingEventHandler,
    ScreenCaptureStartingEventHandler, ScriptDialogOpeningEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IStream,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetClientRect, GetParent, GetWindowLongPtrW, IDC_ARROW, IsIconic, IsWindowVisible, LoadCursorW,
    MINMAXINFO, MSG, MsgWaitForMultipleObjects, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW,
    PostThreadMessageW, QS_ALLINPUT, RegisterClassExW, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_GETMINMAXINFO, WM_QUIT, WM_SIZE, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

use super::protocol::{
    self, ERR_AGENT_UNAVAILABLE, ERR_OPERATION_RESTRICTED, ERR_REQUEST_FAILED, FrameWindowEvent,
    SHELL_VIRTUAL_URL, WebResourceKind,
};

const WM_CLOSE_REQUESTED: u32 = WM_APP + 1;
const WM_TELL_PENDING: u32 = WM_APP + 2;
const WM_FOCUS_REQUESTED: u32 = WM_APP + 3;
const WM_RELOAD_REQUESTED: u32 = WM_APP + 4;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_WIDTH_PX: i32 = 960;
const DEFAULT_HEIGHT_PX: i32 = 720;
const MIN_WIDTH_PX: i32 = 420;
const MIN_HEIGHT_PX: i32 = 320;
const MAX_OUTBOUND_QUEUE: usize = 128;
const WINDOW_CLASS_NAME: PCWSTR = w!("KettuPluginFrameIsolatedWindow");

const ISOLATED_BROWSER_ARGS: &str = concat!(
    "--disable-background-networking ",
    "--disable-sync ",
    "--disable-component-update ",
    "--no-first-run ",
    "--disable-features=MediaRouter ",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp ",
    "--host-resolver-rules=\"MAP * ~NOTFOUND\" ",
    "--proxy-server=\"http://127.0.0.1:0\" ",
    "--proxy-bypass-list=\"<-loopback>\""
);

const OFFLINE_LOCKDOWN_SCRIPT: &str = r#"(function () {
  'use strict';
  function disableProp(target, prop) {
    if (!target) return;
    try {
      Object.defineProperty(target, prop, {
        value: undefined,
        writable: false,
        enumerable: false,
        configurable: false
      });
    } catch (_) {}
  }

  var globalDisabled = [
    'RTCPeerConnection',
    'webkitRTCPeerConnection',
    'mozRTCPeerConnection',
    'RTCDataChannel',
    'RTCSessionDescription',
    'RTCIceCandidate',
    'RTCRtpSender',
    'RTCRtpReceiver',
    'RTCRtpTransceiver',
    'RTCPeerConnectionIceEvent',
    'RTCDataChannelEvent',
    'WebSocket',
    'WebTransport',
    'EventSource',
    'Worker',
    'SharedWorker',
    'ServiceWorkerContainer',
    'showOpenFilePicker',
    'showSaveFilePicker',
    'showDirectoryPicker',
    'FileSystemFileHandle',
    'FileSystemDirectoryHandle',
    'FileSystemWritableFileStream'
  ];
  for (var i = 0; i < globalDisabled.length; i++) {
    disableProp(globalThis, globalDisabled[i]);
  }

  var navDisabled = [
    'sendBeacon',
    'mediaDevices',
    'usb',
    'hid',
    'serial',
    'bluetooth',
    'geolocation',
    'credentials',
    'serviceWorker',
    'share'
  ];
  var navProto = typeof Navigator !== 'undefined' ? Navigator.prototype : null;
  for (var j = 0; j < navDisabled.length; j++) {
    disableProp(navProto, navDisabled[j]);
    if (typeof navigator !== 'undefined') {
      disableProp(navigator, navDisabled[j]);
    }
  }
})();"#;

#[derive(Default)]
struct ShutdownTarget {
    surface: crate::inline_surface::Surface,
    hwnd: isize,
    thread_id: u32,
}

struct PendingReload {
    title: String,
    document: String,
    bridge_token: String,
}

pub(crate) struct WindowGuard {
    stop_flag: Arc<AtomicBool>,
    target: Arc<Mutex<ShutdownTarget>>,
    #[cfg_attr(not(test), allow(dead_code))]
    closed: Arc<(Mutex<bool>, Condvar)>,
    outbound: Arc<Mutex<VecDeque<String>>>,
    pending_reload: Arc<Mutex<Option<PendingReload>>>,
    bridge_token: Arc<Mutex<String>>,
}

impl WindowGuard {
    pub(crate) fn surface(&self) -> crate::inline_surface::Surface {
        self.target.lock().unwrap().surface.clone()
    }

    fn post_window_msg(&self, msg: u32) -> bool {
        let (hwnd, thread_id) = match self.target.lock() {
            Ok(guard) => (guard.hwnd, guard.thread_id),
            Err(_) => (0, 0),
        };
        if hwnd != 0 {
            let h = HWND(hwnd as *mut core::ffi::c_void);
            // SAFETY: Posting custom WM_APP message to our live STA HWND.
            unsafe {
                let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
            }
            return true;
        }
        if thread_id != 0 {
            // SAFETY: Posting custom WM_APP message to our live STA thread queue.
            unsafe {
                let _ = PostThreadMessageW(thread_id, msg, WPARAM(0), LPARAM(0));
            }
            return true;
        }
        false
    }

    /// Queues an authenticated JSON payload for delivery into the live WebView2 shell.
    pub(crate) fn tell(&self, data: &Value) -> bool {
        if self.stop_flag.load(Ordering::Acquire) {
            return false;
        }
        let encoded = {
            let Ok(token) = self.bridge_token.lock() else {
                return false;
            };
            let Ok(encoded) = protocol::encode_host_tell(&token, data) else {
                return false;
            };
            encoded
        };
        if let Ok(mut queue) = self.outbound.lock() {
            if queue.len() >= MAX_OUTBOUND_QUEUE {
                queue.pop_front();
            }
            queue.push_back(encoded);
        } else {
            return false;
        }
        self.post_window_msg(WM_TELL_PENDING)
    }

    /// Brings an existing live WebView2 window to the foreground.
    pub(crate) fn focus(&self) -> bool {
        if self.stop_flag.load(Ordering::Acquire) {
            return false;
        }
        self.post_window_msg(WM_FOCUS_REQUESTED)
    }

    /// Reloads the live WebView2 window in-place with a fresh document and bridge token.
    pub(crate) fn reload(
        &self,
        title: String,
        document: String,
        bridge_token: String,
    ) -> Result<(), &'static str> {
        if self.stop_flag.load(Ordering::Acquire) {
            return Err(ERR_REQUEST_FAILED);
        }
        protocol::validate_open_inputs(&document, &bridge_token)?;
        {
            let Ok(mut token_slot) = self.bridge_token.lock() else {
                return Err(ERR_REQUEST_FAILED);
            };
            scrub_string(&mut token_slot);
            *token_slot = bridge_token.clone();
        }
        if let Ok(mut queue) = self.outbound.lock() {
            queue.clear();
        }
        {
            let Ok(mut slot) = self.pending_reload.lock() else {
                return Err(ERR_REQUEST_FAILED);
            };
            if let Some(mut old) = slot.take() {
                scrub_string(&mut old.document);
                scrub_string(&mut old.bridge_token);
            }
            *slot = Some(PendingReload {
                title,
                document,
                bridge_token,
            });
        }
        if !self.post_window_msg(WM_RELOAD_REQUESTED) {
            if let Ok(mut slot) = self.pending_reload.lock()
                && let Some(mut dropped) = slot.take()
            {
                scrub_string(&mut dropped.document);
                scrub_string(&mut dropped.bridge_token);
            }
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(())
    }

    fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        let (hwnd, thread_id) = match self.target.lock() {
            Ok(guard) => (guard.hwnd, guard.thread_id),
            Err(_) => (0, 0),
        };
        if hwnd != 0 {
            let h = HWND(hwnd as *mut core::ffi::c_void);
            // SAFETY: Posting WM_CLOSE_REQUESTED to our STA HWND.
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE_REQUESTED, WPARAM(0), LPARAM(0));
            }
        }
        if thread_id != 0 {
            // SAFETY: Posting WM_CLOSE_REQUESTED to our STA thread queue.
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_CLOSE_REQUESTED, WPARAM(0), LPARAM(0));
            }
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    fn wait_closed(&self, timeout: Duration) {
        let (lock, cvar) = &*self.closed;
        let Ok(mut done) = lock.lock() else {
            return;
        };
        let deadline = Instant::now() + timeout;
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match cvar.wait_timeout(done, deadline - now) {
                Ok((next, _)) => done = next,
                Err(_) => break,
            }
        }
    }
}

impl fmt::Debug for WindowGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginFrameWindowGuard")
            .field("stopped", &self.stop_flag.load(Ordering::Relaxed))
            .finish()
    }
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        self.request_stop();
        if let Ok(mut token) = self.bridge_token.lock() {
            scrub_string(&mut token);
        }
        if let Ok(mut reload) = self.pending_reload.lock()
            && let Some(mut pending) = reload.take()
        {
            scrub_string(&mut pending.document);
            scrub_string(&mut pending.bridge_token);
        }
    }
}

type EventRx = Receiver<FrameWindowEvent>;
type EventTx = Sender<FrameWindowEvent>;

struct WorkerLaunch {
    title: String,
    document: String,
    bridge_token: String,
    zh: bool,
    hidden: bool,
    tx: EventTx,
    stop_flag: Arc<AtomicBool>,
    target: Arc<Mutex<ShutdownTarget>>,
    closed: Arc<(Mutex<bool>, Condvar)>,
    outbound: Arc<Mutex<VecDeque<String>>>,
    pending_reload: Arc<Mutex<Option<PendingReload>>>,
}

pub(crate) fn open(
    title: String,
    document: String,
    bridge_token: String,
    zh: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    open_with_visibility(title, document, bridge_token, zh, true)
}

#[cfg(test)]
fn open_hidden(
    title: String,
    document: String,
    bridge_token: String,
    zh: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    open_with_visibility(title, document, bridge_token, zh, true)
}

fn open_with_visibility(
    title: String,
    document: String,
    bridge_token: String,
    zh: bool,
    hidden: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    protocol::validate_open_inputs(&document, &bridge_token)?;

    let (tx, rx) = async_channel::bounded(512);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(ShutdownTarget::default()));
    let closed = Arc::new((Mutex::new(false), Condvar::new()));
    let outbound = Arc::new(Mutex::new(VecDeque::new()));
    let pending_reload = Arc::new(Mutex::new(None));

    let launch = WorkerLaunch {
        title,
        document,
        bridge_token: bridge_token.clone(),
        zh,
        hidden,
        tx,
        stop_flag: Arc::clone(&stop_flag),
        target: Arc::clone(&target),
        closed: Arc::clone(&closed),
        outbound: Arc::clone(&outbound),
        pending_reload: Arc::clone(&pending_reload),
    };

    thread::Builder::new()
        .name("kettu-plugin-frame-wv2".to_string())
        .spawn(move || {
            run_worker(launch);
        })
        .map_err(|_| ERR_REQUEST_FAILED)?;

    Ok((
        WindowGuard {
            stop_flag,
            target,
            closed,
            outbound,
            pending_reload,
            bridge_token: Arc::new(Mutex::new(bridge_token)),
        },
        rx,
    ))
}

struct ComStaGuard;

impl ComStaGuard {
    fn init() -> Result<Self, &'static str> {
        // SAFETY: Called once on our dedicated worker thread before COM calls.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(Self)
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        // SAFETY: Pairs with `CoInitializeEx` on this exact STA thread.
        unsafe {
            CoUninitialize();
        }
    }
}

struct WindowState {
    tx: EventTx,
    closed_sent: Cell<bool>,
    should_exit: Cell<bool>,
    hidden: Cell<bool>,
    hwnd: Cell<isize>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    outbound: Arc<Mutex<VecDeque<String>>>,
    pending_reload: Arc<Mutex<Option<PendingReload>>>,
    pending_document: RefCell<Option<Vec<u8>>>,
    expected_token: RefCell<String>,
    previous_token: RefCell<Option<String>>,
    nav_pending: Cell<bool>,
    min_width: Cell<i32>,
    min_height: Cell<i32>,
}

impl WindowState {
    fn new(
        tx: EventTx,
        outbound: Arc<Mutex<VecDeque<String>>>,
        pending_reload: Arc<Mutex<Option<PendingReload>>>,
        hidden: bool,
        min_width: i32,
        min_height: i32,
    ) -> Self {
        Self {
            tx,
            closed_sent: Cell::new(false),
            should_exit: Cell::new(false),
            hidden: Cell::new(hidden),
            hwnd: Cell::new(0),
            controller: RefCell::new(None),
            webview: RefCell::new(None),
            outbound,
            pending_reload,
            pending_document: RefCell::new(None),
            expected_token: RefCell::new(String::new()),
            previous_token: RefCell::new(None),
            nav_pending: Cell::new(false),
            min_width: Cell::new(min_width),
            min_height: Cell::new(min_height),
        }
    }

    fn emit(&self, event: FrameWindowEvent) {
        let _ = self.tx.try_send(event);
    }

    fn finish(&self, event: FrameWindowEvent) {
        if !self.closed_sent.replace(true) {
            self.emit(event);
        }
        self.should_exit.set(true);
    }

    fn flush_outbound(&self) {
        let Some(wv) = self.webview.borrow().clone() else {
            return;
        };
        let mut drained = Vec::new();
        if let Ok(mut queue) = self.outbound.lock() {
            while let Some(msg) = queue.pop_front() {
                drained.push(msg);
            }
        }
        for msg in drained {
            let wide = to_wide_null(&msg);
            // SAFETY: STA COM call on live `wv` with NUL-terminated JSON string.
            unsafe {
                let _ = wv.PostWebMessageAsJson(PCWSTR(wide.as_ptr()));
            }
        }
    }

    fn focus_window(&self) {
        if self.hidden.get() {
            let hwnd = HWND(self.hwnd.get() as _);
            // An embedded frame can accept focus only after its panel painted.
            unsafe {
                if !hwnd.is_invalid()
                    && IsWindowVisible(hwnd).as_bool()
                    && GetParent(hwnd).is_ok()
                    && let Some(controller) = self.controller.borrow().as_ref()
                {
                    let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
            }
            return;
        }
        let raw = self.hwnd.get();
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: `hwnd` is owned by this STA thread.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    fn navigate_virtual_shell(&self, document: &mut String) -> Result<(), &'static str> {
        let Some(wv) = self.webview.borrow().clone() else {
            return Err(ERR_REQUEST_FAILED);
        };
        let bytes = document.as_bytes().to_vec();
        scrub_string(document);
        if let Some(mut old) = self.pending_document.borrow_mut().replace(bytes) {
            scrub_bytes(&mut old);
        }
        self.nav_pending.set(true);
        let url_wide = to_wide_null(SHELL_VIRTUAL_URL);
        // SAFETY: STA COM call with NUL-terminated fixed virtual URL intercepted by
        // `WebResourceRequested` via `SHCreateMemStream`.
        let nav_res = unsafe { wv.Navigate(PCWSTR(url_wide.as_ptr())) };
        if nav_res.is_err() {
            self.nav_pending.set(false);
            if let Some(mut leftover) = self.pending_document.borrow_mut().take() {
                scrub_bytes(&mut leftover);
            }
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(())
    }

    fn apply_pending_reload(&self) {
        let pending = match self.pending_reload.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => None,
        };
        let Some(mut req) = pending else {
            return;
        };
        if !req.title.trim().is_empty() {
            let raw = self.hwnd.get();
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                let title_wide = to_wide_null(&req.title);
                // SAFETY: `hwnd` is owned by this STA thread.
                unsafe {
                    let _ = SetWindowTextW(hwnd, PCWSTR(title_wide.as_ptr()));
                }
            }
        }
        {
            let mut cur = self.expected_token.borrow_mut();
            let prev = std::mem::replace(&mut *cur, std::mem::take(&mut req.bridge_token));
            if !prev.is_empty()
                && let Some(mut old_prev) = self.previous_token.borrow_mut().replace(prev)
            {
                scrub_string(&mut old_prev);
            }
        }
        if let Err(code) = self.navigate_virtual_shell(&mut req.document) {
            self.finish(FrameWindowEvent::Error(code));
        }
    }

    fn clear_secrets(&self) {
        if let Some(mut doc) = self.pending_document.borrow_mut().take() {
            scrub_bytes(&mut doc);
        }
        scrub_string(&mut self.expected_token.borrow_mut());
        if let Some(mut prev) = self.previous_token.borrow_mut().take() {
            scrub_string(&mut prev);
        }
    }

    fn resize_controller(&self, hwnd: HWND) {
        if let Some(controller) = self.controller.borrow().as_ref() {
            let mut rect = RECT::default();
            // SAFETY: `hwnd` is owned by this STA thread.
            unsafe {
                if GetClientRect(hwnd, &mut rect).is_ok() {
                    let _ = controller.SetBounds(rect);
                }
            }
        }
    }
}

struct ClosedNotifier {
    closed: Arc<(Mutex<bool>, Condvar)>,
    target: Arc<Mutex<ShutdownTarget>>,
}

impl Drop for ClosedNotifier {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.target.lock() {
            guard.hwnd = 0;
            guard.thread_id = 0;
        }
        let (lock, cvar) = &*self.closed;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
    }
}

fn run_worker(mut launch: WorkerLaunch) {
    let _notifier = ClosedNotifier {
        closed: Arc::clone(&launch.closed),
        target: Arc::clone(&launch.target),
    };
    let state = Rc::new(WindowState::new(
        launch.tx,
        launch.outbound,
        launch.pending_reload,
        launch.hidden,
        MIN_WIDTH_PX,
        MIN_HEIGHT_PX,
    ));

    let mut dummy_msg = MSG::default();
    // SAFETY: Force creation of this thread's Win32 message queue.
    unsafe {
        let _ = PeekMessageW(&mut dummy_msg, None, 0, 0, PM_NOREMOVE);
    }
    // SAFETY: No preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    if let Ok(mut guard) = launch.target.lock() {
        guard.thread_id = thread_id;
    }

    if launch.stop_flag.load(Ordering::Acquire) {
        state.finish(FrameWindowEvent::Closed);
        scrub_string(&mut launch.document);
        scrub_string(&mut launch.bridge_token);
        return;
    }

    let result = run_webview_session(
        &launch.title,
        &mut launch.document,
        &mut launch.bridge_token,
        launch.zh,
        Rc::clone(&state),
        &launch.stop_flag,
        &launch.target,
    );

    state.clear_secrets();
    scrub_string(&mut launch.document);
    scrub_string(&mut launch.bridge_token);

    match result {
        Ok(()) => state.finish(FrameWindowEvent::Closed),
        Err(code) => state.finish(FrameWindowEvent::Error(code)),
    }
}

fn run_webview_session(
    title: &str,
    document: &mut String,
    bridge_token: &mut String,
    zh: bool,
    state: Rc<WindowState>,
    stop_flag: &AtomicBool,
    target: &Mutex<ShutdownTarget>,
) -> Result<(), &'static str> {
    if std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").is_some() {
        return Err(ERR_OPERATION_RESTRICTED);
    }

    let _com = ComStaGuard::init()?;
    verify_webview2_runtime_available()?;

    let user_data_dir = tempfile::Builder::new()
        .prefix("kettu-plugin-frame-wv2-")
        .tempdir()
        .map_err(|_| ERR_REQUEST_FAILED)?;

    let hwnd = create_frame_window(title, zh)?;
    state.hwnd.set(hwnd.0 as isize);
    if let Ok(mut guard) = target.lock() {
        guard.hwnd = hwnd.0 as isize;
    }

    let dpi = get_window_dpi(hwnd);
    state.min_width.set(scale_px(MIN_WIDTH_PX, dpi));
    state.min_height.set(scale_px(MIN_HEIGHT_PX, dpi));

    let state_ptr = Rc::as_ptr(&state) as isize;
    // SAFETY: `state` outlives `GWLP_USERDATA`; cleared before window teardown.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
    }

    let outcome = run_with_hwnd(
        hwnd,
        user_data_dir.path(),
        document,
        bridge_token,
        zh,
        Rc::clone(&state),
        stop_flag,
    )
    .and_then(|_| {
        let surface = target.lock().unwrap().surface.clone();
        let mut worker = surface.attach(hwnd);
        pump_until_exit(stop_flag, &state, &mut worker)
    });

    *state.webview.borrow_mut() = None;
    if let Some(controller) = state.controller.borrow_mut().take() {
        // SAFETY: Close WebView2 controller before destroying HWND.
        unsafe {
            let _ = controller.Close();
        }
    }

    // SAFETY: `hwnd` is owned by this STA thread.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
    state.hwnd.set(0);
    if let Ok(mut guard) = target.lock() {
        guard.hwnd = 0;
    }
    drain_messages_briefly();

    drop(_com);
    cleanup_temp_dir(user_data_dir);

    outcome
}

fn run_with_hwnd(
    hwnd: HWND,
    user_data_dir: &Path,
    document: &mut String,
    bridge_token: &mut String,
    zh: bool,
    state: Rc<WindowState>,
    stop_flag: &AtomicBool,
) -> Result<(), &'static str> {
    if stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }

    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let env = match create_isolated_environment(user_data_dir, zh, deadline, stop_flag, &state) {
        Ok(env) => env,
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    };
    let controller = match create_inprivate_controller(&env, hwnd, deadline, stop_flag, &state) {
        Ok(controller) => controller,
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    };
    *state.controller.borrow_mut() = Some(controller.clone());

    harden_controller(&controller, hwnd)?;
    crate::inline_surface::install_focus_exit(&controller, hwnd)?;
    // SAFETY: `controller` is a valid STA-bound COM pointer.
    let webview = unsafe { controller.CoreWebView2() }.map_err(|_| ERR_OPERATION_RESTRICTED)?;
    *state.webview.borrow_mut() = Some(webview.clone());
    harden_settings(&webview)?;

    let initial_load_done = Rc::new(Cell::new(false));
    let initial_load_ok = Rc::new(Cell::new(false));
    *state.expected_token.borrow_mut() = std::mem::take(bridge_token);

    install_security_guards(
        &env,
        &webview,
        hwnd,
        Rc::clone(&initial_load_done),
        Rc::clone(&initial_load_ok),
        Rc::clone(&state),
    )?;

    match apply_engine_offline_and_file_picker_guards(&webview, deadline, stop_flag, &state) {
        Ok(()) => {}
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    }
    match install_document_lockdown_script(&webview, deadline, stop_flag, &state) {
        Ok(()) => {}
        Err(InitError::Cancelled) => return Ok(()),
        Err(InitError::Failed(code)) => return Err(code),
    }

    state.navigate_virtual_shell(document)?;

    match pump_until(deadline, stop_flag, &state, || initial_load_done.get()) {
        PumpOutcome::Done => {
            if !initial_load_ok.get() {
                return Err(ERR_REQUEST_FAILED);
            }
        }
        PumpOutcome::Cancelled => return Ok(()),
        PumpOutcome::TimedOut => return Err(ERR_REQUEST_FAILED),
    }

    state.flush_outbound();
    Ok(())
}

fn verify_webview2_runtime_available() -> Result<(), &'static str> {
    let mut version = PWSTR::null();
    // SAFETY: Queries system Evergreen WebView2 runtime.
    let res = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    let version_str = take_pwstr(version);
    if res.is_err() || version_str.trim().is_empty() {
        return Err(ERR_AGENT_UNAVAILABLE);
    }
    Ok(())
}

enum InitError {
    Cancelled,
    Failed(&'static str),
}

fn create_isolated_environment(
    user_data_dir: &Path,
    zh: bool,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<ICoreWebView2Environment, InitError> {
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: Exclusively owned before passing into `CreateCoreWebView2EnvironmentWithOptions`.
    unsafe {
        options.set_allow_single_sign_on_using_os_primary_account(false);
        options.set_exclusive_user_data_folder_access(true);
        options.set_are_browser_extensions_enabled(false);
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_enable_tracking_prevention(true);
        options.set_language(if zh {
            "zh-CN".to_string()
        } else {
            "en-US".to_string()
        });
        options.set_additional_browser_arguments(ISOLATED_BROWSER_ARGS.to_string());
    }
    let env_options: ICoreWebView2EnvironmentOptions = options.into();
    let user_data_wide = to_wide_null_os(user_data_dir.as_os_str()).map_err(InitError::Failed)?;

    let slot: Rc<RefCell<Option<Result<ICoreWebView2Environment, &'static str>>>> =
        Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |error_code, env| {
            let outcome = if error_code.is_err() {
                Err(ERR_AGENT_UNAVAILABLE)
            } else {
                env.ok_or(ERR_AGENT_UNAVAILABLE)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        }));

    // SAFETY: Evergreen runtime with isolated temp dir.
    let start_res = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(user_data_wide.as_ptr()),
            &env_options,
            &handler,
        )
    };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_AGENT_UNAVAILABLE));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_REQUEST_FAILED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_REQUEST_FAILED)),
    }
}

fn create_inprivate_controller(
    env: &ICoreWebView2Environment,
    hwnd: HWND,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<ICoreWebView2Controller, InitError> {
    let env10: ICoreWebView2Environment10 = env
        .cast()
        .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    // SAFETY: STA COM call.
    let controller_options = unsafe { env10.CreateCoreWebView2ControllerOptions() }
        .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    // SAFETY: Configure InPrivate mode.
    unsafe {
        controller_options
            .SetIsInPrivateModeEnabled(true)
            .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
        controller_options
            .SetProfileName(w!("kettu-plugin-frame-isolated"))
            .map_err(|_| InitError::Failed(ERR_OPERATION_RESTRICTED))?;
    }

    let slot: Rc<RefCell<Option<Result<ICoreWebView2Controller, &'static str>>>> =
        Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |error_code, controller| {
            let outcome = if error_code.is_err() {
                Err(ERR_OPERATION_RESTRICTED)
            } else {
                controller.ok_or(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: `hwnd` is owned by this STA thread.
    let start_res = unsafe {
        env10.CreateCoreWebView2ControllerWithOptions(hwnd, &controller_options, &handler)
    };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_OPERATION_RESTRICTED));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_REQUEST_FAILED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_REQUEST_FAILED)),
    }
}

fn harden_controller(controller: &ICoreWebView2Controller, hwnd: HWND) -> Result<(), &'static str> {
    let controller4: ICoreWebView2Controller4 =
        controller.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let mut rect = RECT::default();
    // SAFETY: `hwnd` and `controller` are live on this STA thread.
    unsafe {
        controller4
            .SetAllowExternalDrop(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        if GetClientRect(hwnd, &mut rect).is_ok() {
            let _ = controller.SetBounds(rect);
        }
        controller
            .SetIsVisible(true)
            .map_err(|_| ERR_REQUEST_FAILED)?;
    }
    Ok(())
}

fn harden_settings(webview: &ICoreWebView2) -> Result<(), &'static str> {
    // SAFETY: STA COM configuration before any content loads.
    unsafe {
        let settings = webview.Settings().map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsScriptEnabled(true)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsWebMessageEnabled(true)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreDefaultScriptDialogsEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsStatusBarEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreDevToolsEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreDefaultContextMenusEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetAreHostObjectsAllowed(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsZoomControlEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings
            .SetIsBuiltInErrorPageEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;

        let settings3: ICoreWebView2Settings3 =
            settings.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings3
            .SetAreBrowserAcceleratorKeysEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;

        let settings4: ICoreWebView2Settings4 =
            settings.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings4
            .SetIsPasswordAutosaveEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        settings4
            .SetIsGeneralAutofillEnabled(false)
            .map_err(|_| ERR_OPERATION_RESTRICTED)?;

        if let Ok(settings5) = settings.cast::<ICoreWebView2Settings5>() {
            let _ = settings5.SetIsPinchZoomEnabled(false);
        }
        if let Ok(settings6) = settings.cast::<ICoreWebView2Settings6>() {
            let _ = settings6.SetIsSwipeNavigationEnabled(false);
        }
        if let Ok(settings8) = settings.cast::<ICoreWebView2Settings8>() {
            let _ = settings8.SetIsReputationCheckingRequired(false);
        }
    }
    Ok(())
}

fn apply_engine_offline_and_file_picker_guards(
    webview: &ICoreWebView2,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<(), InitError> {
    call_devtools_method(
        webview,
        w!("Page.enable"),
        w!("{}"),
        deadline,
        stop_flag,
        state,
    )?;
    call_devtools_method(
        webview,
        w!("Page.setInterceptFileChooserDialog"),
        w!("{\"enabled\":true}"),
        deadline,
        stop_flag,
        state,
    )?;
    call_devtools_method(
        webview,
        w!("Network.enable"),
        w!("{}"),
        deadline,
        stop_flag,
        state,
    )?;
    call_devtools_method(
        webview,
        w!("Network.emulateNetworkConditions"),
        w!("{\"offline\":true,\"latency\":0,\"downloadThroughput\":0,\"uploadThroughput\":0}"),
        deadline,
        stop_flag,
        state,
    )?;
    Ok(())
}

fn call_devtools_method(
    webview: &ICoreWebView2,
    method_name: PCWSTR,
    params_json: PCWSTR,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<(), InitError> {
    let slot: Rc<RefCell<Option<Result<(), &'static str>>>> = Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |error_code, _result_json| {
            let outcome = if error_code.is_ok() {
                Ok(())
            } else {
                Err(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: In-process COM CDP call on STA-owned `webview`.
    let start_res =
        unsafe { webview.CallDevToolsProtocolMethod(method_name, params_json, &handler) };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_OPERATION_RESTRICTED));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_OPERATION_RESTRICTED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_OPERATION_RESTRICTED)),
    }
}

fn install_document_lockdown_script(
    webview: &ICoreWebView2,
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
) -> Result<(), InitError> {
    let script_wide = to_wide_null(OFFLINE_LOCKDOWN_SCRIPT);
    let slot: Rc<RefCell<Option<Result<(), &'static str>>>> = Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |error_code, _script_id| {
            let outcome = if error_code.is_ok() {
                Ok(())
            } else {
                Err(ERR_OPERATION_RESTRICTED)
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        },
    ));

    // SAFETY: NUL-terminated UTF-16 script installed before document load.
    let start_res = unsafe {
        webview.AddScriptToExecuteOnDocumentCreated(PCWSTR(script_wide.as_ptr()), &handler)
    };
    if start_res.is_err() {
        return Err(InitError::Failed(ERR_OPERATION_RESTRICTED));
    }

    match pump_until(deadline, stop_flag, state, || slot.borrow().is_some()) {
        PumpOutcome::Done => slot
            .borrow_mut()
            .take()
            .unwrap_or(Err(ERR_OPERATION_RESTRICTED))
            .map_err(InitError::Failed),
        PumpOutcome::Cancelled => Err(InitError::Cancelled),
        PumpOutcome::TimedOut => Err(InitError::Failed(ERR_OPERATION_RESTRICTED)),
    }
}

fn install_security_guards(
    env: &ICoreWebView2Environment,
    webview: &ICoreWebView2,
    hwnd: HWND,
    initial_load_done: Rc<Cell<bool>>,
    initial_load_ok: Rc<Cell<bool>>,
    state: Rc<WindowState>,
) -> Result<(), &'static str> {
    let mut event_token = 0i64;

    let state_for_nav_start = Rc::clone(&state);
    let nav_start_handler = NavigationStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut uri_raw = PWSTR::null();
            let mut is_user = BOOL(0);
            let mut is_redirect = BOOL(0);
            // SAFETY: Valid COM event args inside WebView2 STA callback.
            unsafe {
                let _ = args.Uri(&mut uri_raw);
                let _ = args.IsUserInitiated(&mut is_user);
                let _ = args.IsRedirected(&mut is_redirect);
            }
            let uri = take_pwstr(uri_raw);
            // WebView2 may mark a host Navigate call as user initiated. Only the
            // exact target armed by the host can consume this one-shot permit.
            let pending = state_for_nav_start.nav_pending.replace(false)
                && state_for_nav_start.pending_document.borrow().is_some();
            let host_request = pending && uri.eq_ignore_ascii_case(SHELL_VIRTUAL_URL);
            let allow = protocol::is_allowed_initial_top_navigation(
                &uri,
                pending,
                is_user.as_bool() && !host_request,
                is_redirect.as_bool(),
            );
            if !allow {
                // SAFETY: Cancel disallowed top-level navigation.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_NavigationStarting(&nav_start_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let load_done_cb = Rc::clone(&initial_load_done);
    let load_ok_cb = Rc::clone(&initial_load_ok);
    let state_for_done = Rc::clone(&state);
    let nav_done_handler = NavigationCompletedEventHandler::create(Box::new(move |_wv, args| {
        state_for_done.nav_pending.set(false);
        let mut is_success = BOOL(0);
        if let Some(args) = args {
            // SAFETY: Valid COM event args.
            unsafe {
                let _ = args.IsSuccess(&mut is_success);
            }
        }
        if !load_done_cb.get() {
            load_ok_cb.set(is_success.as_bool());
            load_done_cb.set(true);
            if is_success.as_bool() {
                state_for_done.resize_controller(hwnd);
                if !state_for_done.hidden.get() {
                    // SAFETY: `hwnd` is owned by this STA thread.
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
            }
        } else if !is_success.as_bool() {
            state_for_done.emit(FrameWindowEvent::Stopped {
                reason: "failed".to_owned(),
            });
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_NavigationCompleted(&nav_done_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let frame_nav_handler = NavigationStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut uri_raw = PWSTR::null();
            let mut is_redirect = BOOL(0);
            // SAFETY: Valid COM event args.
            unsafe {
                let _ = args.Uri(&mut uri_raw);
                let _ = args.IsRedirected(&mut is_redirect);
            }
            let uri = take_pwstr(uri_raw);
            if !protocol::is_allowed_subframe_navigation(&uri, is_redirect.as_bool()) {
                // SAFETY: Cancel disallowed subframe navigation.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_FrameNavigationStarting(&frame_nav_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let webview4: ICoreWebView2_4 = webview.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let frame_created_handler = FrameCreatedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Valid COM event args.
            if let Ok(frame) = unsafe { args.Frame() } {
                harden_frame(&frame);
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview4.add_FrameCreated(&frame_created_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let download_handler = DownloadStartingEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Cancel and hide all downloads.
            unsafe {
                let _ = args.SetCancel(true);
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview4.add_DownloadStarting(&download_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let new_window_handler = NewWindowRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Block popups.
            unsafe {
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_NewWindowRequested(&new_window_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let dialog_handler =
        ScriptDialogOpeningEventHandler::create(Box::new(move |_wv, _args| Ok(())));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_ScriptDialogOpening(&dialog_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let perm_handler = PermissionRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            // SAFETY: Deny all permission requests.
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                if let Ok(args2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                    let _ = args2.SetHandled(true);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_PermissionRequested(&perm_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let webview18: ICoreWebView2_18 = webview.cast().map_err(|_| ERR_OPERATION_RESTRICTED)?;
    let ext_scheme_handler =
        LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Cancel external protocol launches.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
            Ok(())
        }));
    // SAFETY: STA COM event registration.
    unsafe { webview18.add_LaunchingExternalUriScheme(&ext_scheme_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    if let Ok(webview22) = webview.cast::<ICoreWebView2_22>() {
        // SAFETY: Intercept every resource kind from document and worker sources.
        unsafe {
            webview22
                .AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
                .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        }
    } else {
        // SAFETY: Fallback filter for runtimes prior to ICoreWebView2_22.
        unsafe {
            webview
                .AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
                .map_err(|_| ERR_OPERATION_RESTRICTED)?;
        }
    }
    let env_for_res = env.clone();
    let state_for_res = Rc::clone(&state);
    let web_res_handler = WebResourceRequestedEventHandler::create(Box::new(move |_wv, args| {
        if let Some(args) = args {
            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            let mut uri_raw = PWSTR::null();
            // SAFETY: Valid COM event args.
            unsafe {
                let _ = args.ResourceContext(&mut context);
                if let Ok(req) = args.Request() {
                    let _ = req.Uri(&mut uri_raw);
                }
            }
            let uri = take_pwstr(uri_raw);
            let kind = map_resource_context(context);

            // Serve the isolated shell HTML via an in-memory COM IStream (no ~2 MiB
            // NavigateToString IPC cap), consuming the document bytes once per load/reload.
            if protocol::is_shell_virtual_document_request(&uri, kind) {
                let maybe_bytes = state_for_res.pending_document.borrow_mut().take();
                if let Some(mut bytes) = maybe_bytes {
                    let stream = bytes_to_istream(&bytes);
                    scrub_bytes(&mut bytes);
                    if let Ok(stream) = stream {
                        // SAFETY: Streams owned in-memory HTML response directly to WebView2.
                        unsafe {
                            if let Ok(resp) = env_for_res.CreateWebResourceResponse(
                                &stream,
                                200,
                                w!("OK"),
                                w!(
                                    "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer"
                                ),
                            ) {
                                let _ = args.SetResponse(&resp);
                                return Ok(());
                            }
                        }
                    }
                }
                // SAFETY: Deny unexpected or unpopulated re-fetch of the virtual shell URL.
                unsafe {
                    if let Ok(resp) = env_for_res.CreateWebResourceResponse(
                        None,
                        403,
                        w!("Forbidden"),
                        w!("Content-Type: text/plain\r\nCache-Control: no-store"),
                    ) {
                        let _ = args.SetResponse(&resp);
                    }
                }
                return Ok(());
            }

            if !protocol::is_allowed_web_resource(&uri, kind) {
                // SAFETY: Synthetic 403 empty response blocks network/file egress.
                unsafe {
                    if let Ok(resp) = env_for_res.CreateWebResourceResponse(
                        None,
                        403,
                        w!("Forbidden"),
                        w!("Content-Type: text/plain\r\nCache-Control: no-store"),
                    ) {
                        let _ = args.SetResponse(&resp);
                    }
                }
            }
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_WebResourceRequested(&web_res_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    if let Ok(webview5) = webview.cast::<ICoreWebView2_5>() {
        let cert_handler =
            ClientCertificateRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    // SAFETY: Deny client certificates.
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { webview5.add_ClientCertificateRequested(&cert_handler, &mut event_token) };
    }
    if let Ok(webview10) = webview.cast::<ICoreWebView2_10>() {
        let auth_handler =
            BasicAuthenticationRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    // SAFETY: Cancel HTTP basic auth prompts.
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                }
                Ok(())
            }));
        let _ =
            unsafe { webview10.add_BasicAuthenticationRequested(&auth_handler, &mut event_token) };
    }
    if let Ok(webview11) = webview.cast::<ICoreWebView2_11>() {
        let ctx_handler = ContextMenuRequestedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Suppress context menu.
                unsafe {
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        let _ = unsafe { webview11.add_ContextMenuRequested(&ctx_handler, &mut event_token) };
    }
    if let Ok(webview24) = webview.cast::<ICoreWebView2_24>() {
        let notif_handler = NotificationReceivedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Suppress web notifications.
                unsafe {
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        let _ = unsafe { webview24.add_NotificationReceived(&notif_handler, &mut event_token) };
    }
    if let Ok(webview25) = webview.cast::<ICoreWebView2_25>() {
        let save_as_handler = SaveAsUIShowingEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                // SAFETY: Block Save As UI.
                unsafe {
                    let _ = args.SetCancel(true);
                }
            }
            Ok(())
        }));
        let _ = unsafe { webview25.add_SaveAsUIShowing(&save_as_handler, &mut event_token) };
    }
    if let Ok(webview27) = webview.cast::<ICoreWebView2_27>() {
        let capture_handler =
            ScreenCaptureStartingEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    // SAFETY: Block screen capture.
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { webview27.add_ScreenCaptureStarting(&capture_handler, &mut event_token) };
    }

    let state_for_close = Rc::clone(&state);
    let close_handler = WindowCloseRequestedEventHandler::create(Box::new(move |_wv, _args| {
        state_for_close.finish(FrameWindowEvent::Closed);
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_WindowCloseRequested(&close_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    let state_for_fail = Rc::clone(&state);
    let process_failed_handler = ProcessFailedEventHandler::create(Box::new(move |_wv, _args| {
        state_for_fail.finish(FrameWindowEvent::Error(ERR_REQUEST_FAILED));
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_ProcessFailed(&process_failed_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    // Persistent bidirectional WebMessageReceived: streams validated events to GPUI.
    let state_for_msg = Rc::clone(&state);
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
        if state_for_msg.should_exit.get() {
            return Ok(());
        }
        let Some(args) = args else {
            return Ok(());
        };
        let mut msg_source_raw = PWSTR::null();
        let mut wv_source_raw = PWSTR::null();
        let mut msg_str_raw = PWSTR::null();

        // SAFETY: Valid COM event args inside WebView2 STA callback.
        let (msg_source_res, str_res) = unsafe {
            let s_res = args.Source(&mut msg_source_raw);
            if let Some(wv) = sender.as_ref() {
                let _ = wv.Source(&mut wv_source_raw);
            }
            let m_res = args.TryGetWebMessageAsString(&mut msg_str_raw);
            (s_res, m_res)
        };
        let msg_source = take_pwstr(msg_source_raw);
        let wv_source = take_pwstr(wv_source_raw);
        let raw_message = take_pwstr(msg_str_raw);

        if msg_source_res.is_err() || str_res.is_err() {
            return Ok(());
        }

        let expected_token = state_for_msg.expected_token.borrow().clone();
        match protocol::parse_frame_web_message(
            &msg_source,
            &wv_source,
            &raw_message,
            &expected_token,
        ) {
            Ok(FrameWindowEvent::Closed) => state_for_msg.finish(FrameWindowEvent::Closed),
            Ok(event @ FrameWindowEvent::Stopped { .. }) => {
                // Keep the WebView2 window open so the user sees the stopped banner and can reload.
                state_for_msg.emit(event);
            }
            Ok(FrameWindowEvent::Reload) => {
                state_for_msg.emit(FrameWindowEvent::Reload);
            }
            Ok(event) => {
                if matches!(event, FrameWindowEvent::Live) {
                    if let Some(mut old_prev) = state_for_msg.previous_token.borrow_mut().take() {
                        scrub_string(&mut old_prev);
                    }
                    state_for_msg.flush_outbound();
                }
                state_for_msg.emit(event);
            }
            Err(ERR_OPERATION_RESTRICTED) => {
                // Ignore stale messages signed with the immediately preceding token while an
                // in-place reload is transitioning; kill the window on any foreign token/origin.
                let is_stale_reload_msg = state_for_msg
                    .previous_token
                    .borrow()
                    .as_deref()
                    .is_some_and(|prev| {
                        protocol::parse_frame_web_message(
                            &msg_source,
                            &wv_source,
                            &raw_message,
                            prev,
                        )
                        .is_ok()
                    });
                if !is_stale_reload_msg {
                    state_for_msg.finish(FrameWindowEvent::Error(ERR_OPERATION_RESTRICTED));
                }
            }
            Err(_) => {}
        }
        Ok(())
    }));
    // SAFETY: STA COM event registration.
    unsafe { webview.add_WebMessageReceived(&msg_handler, &mut event_token) }
        .map_err(|_| ERR_OPERATION_RESTRICTED)?;

    Ok(())
}

fn harden_frame(frame: &ICoreWebView2Frame) {
    let mut token = 0i64;
    if let Ok(frame2) = frame.cast::<ICoreWebView2Frame2>() {
        let nav_handler = FrameNavigationStartingEventHandler::create(Box::new(move |_f, args| {
            if let Some(args) = args {
                let mut uri_raw = PWSTR::null();
                let mut is_redirect = BOOL(0);
                // SAFETY: Valid COM event args.
                unsafe {
                    let _ = args.Uri(&mut uri_raw);
                    let _ = args.IsRedirected(&mut is_redirect);
                }
                let uri = take_pwstr(uri_raw);
                if !protocol::is_allowed_subframe_navigation(&uri, is_redirect.as_bool()) {
                    // SAFETY: Cancel disallowed child frame navigation.
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                }
            }
            Ok(())
        }));
        let _ = unsafe { frame2.add_NavigationStarting(&nav_handler, &mut token) };
    }

    if let Ok(frame3) = frame.cast::<ICoreWebView2Frame3>() {
        let perm_handler =
            FramePermissionRequestedEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    // SAFETY: Deny all permissions inside child frames.
                    unsafe {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { frame3.add_PermissionRequested(&perm_handler, &mut token) };
    }

    if let Ok(frame6) = frame.cast::<ICoreWebView2Frame6>() {
        let capture_handler =
            FrameScreenCaptureStartingEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    // SAFETY: Block screen capture inside child frames.
                    unsafe {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { frame6.add_ScreenCaptureStarting(&capture_handler, &mut token) };
    }

    if let Ok(frame7) = frame.cast::<ICoreWebView2Frame7>() {
        let nested_handler =
            FrameChildFrameCreatedEventHandler::create(Box::new(move |_f, args| {
                if let Some(args) = args {
                    // SAFETY: Valid COM event args.
                    if let Ok(child) = unsafe { args.Frame() } {
                        harden_frame(&child);
                    }
                }
                Ok(())
            }));
        let _ = unsafe { frame7.add_FrameCreated(&nested_handler, &mut token) };
    }
}

fn map_resource_context(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> WebResourceKind {
    if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        WebResourceKind::Document
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET {
        WebResourceKind::Stylesheet
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
        WebResourceKind::Script
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE {
        WebResourceKind::Image
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT {
        WebResourceKind::Font
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        WebResourceKind::Media
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_TEXT_TRACK {
        WebResourceKind::TextTrack
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH {
        WebResourceKind::Fetch
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST {
        WebResourceKind::XmlHttpRequest
    } else if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET
        || context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE
        || context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING
        || context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MANIFEST
        || context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT
        || context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SIGNED_EXCHANGE
    {
        WebResourceKind::BlockedNetwork
    } else {
        WebResourceKind::Other
    }
}

fn bytes_to_istream(bytes: &[u8]) -> Result<IStream, &'static str> {
    u32::try_from(bytes.len()).map_err(|_| ERR_REQUEST_FAILED)?;
    // SHCreateMemStream copies the slice into an owned COM stream.
    unsafe { windows::Win32::UI::Shell::SHCreateMemStream(Some(bytes)) }.ok_or(ERR_REQUEST_FAILED)
}

enum PumpOutcome {
    Done,
    Cancelled,
    TimedOut,
}

fn pump_until(
    deadline: Instant,
    stop_flag: &AtomicBool,
    state: &WindowState,
    is_done: impl Fn() -> bool,
) -> PumpOutcome {
    loop {
        if drain_pending_messages(stop_flag, state) {
            return PumpOutcome::Cancelled;
        }
        if is_done() {
            return PumpOutcome::Done;
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            return PumpOutcome::Cancelled;
        }
        let now = Instant::now();
        if now >= deadline {
            return PumpOutcome::TimedOut;
        }
        let wait_ms = (deadline - now).as_millis().min(250) as u32;
        // SAFETY: Waits on this thread's Win32 message queue only.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
        }
    }
}

fn pump_until_exit(
    stop_flag: &AtomicBool,
    state: &WindowState,
    worker: &mut crate::inline_surface::Worker,
) -> Result<(), &'static str> {
    loop {
        if drain_pending_messages(stop_flag, state) {
            break;
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            break;
        }
        worker.sync(state.controller.borrow().as_ref())?;
        // SAFETY: Waits on this thread's Win32 message queue.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, 200, QS_ALLINPUT);
        }
    }
    Ok(())
}

fn drain_pending_messages(stop_flag: &AtomicBool, state: &WindowState) -> bool {
    let mut msg = MSG::default();
    // SAFETY: Standard Win32 STA message pump.
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
        if msg.message == WM_QUIT || msg.message == WM_CLOSE_REQUESTED {
            state.should_exit.set(true);
            return true;
        }
        if msg.message == WM_TELL_PENDING {
            state.flush_outbound();
            continue;
        }
        if msg.message == WM_FOCUS_REQUESTED {
            state.focus_window();
            continue;
        }
        if msg.message == WM_RELOAD_REQUESTED {
            state.apply_pending_reload();
            continue;
        }
        // SAFETY: Standard Win32 dispatch.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if state.should_exit.get() || stop_flag.load(Ordering::Acquire) {
            return true;
        }
    }
    false
}

fn drain_messages_briefly() {
    let deadline = Instant::now() + Duration::from_millis(80);
    let mut msg = MSG::default();
    while Instant::now() < deadline {
        // SAFETY: Drain remaining messages after DestroyWindow.
        if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
            break;
        }
        if msg.message == WM_QUIT {
            break;
        }
        // SAFETY: Standard Win32 dispatch.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn ensure_window_class_registered() -> Result<HINSTANCE, &'static str> {
    static REGISTERED: OnceLock<Result<usize, &'static str>> = OnceLock::new();
    let raw = *REGISTERED.get_or_init(|| {
        // SAFETY: Module handle for current executable.
        let hmodule = unsafe { GetModuleHandleW(None) }.map_err(|_| ERR_REQUEST_FAILED)?;
        let hinstance = HINSTANCE(hmodule.0);
        // SAFETY: Standard arrow cursor.
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut core::ffi::c_void),
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: Valid WNDCLASSEXW structure.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return Err(ERR_REQUEST_FAILED);
        }
        Ok(hinstance.0 as usize)
    });
    raw.map(|ptr| HINSTANCE(ptr as *mut core::ffi::c_void))
}

fn create_frame_window(title: &str, zh: bool) -> Result<HWND, &'static str> {
    let hinstance = ensure_window_class_registered()?;
    let fallback_title = if zh {
        "Kettu 插件页面"
    } else {
        "Kettu Plugin View"
    };
    let effective = if title.trim().is_empty() {
        fallback_title
    } else {
        title
    };
    let title_wide = to_wide_null(effective);
    // SAFETY: Valid registered class, hidden until WebView2 isolation is active.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS_NAME,
            PCWSTR(title_wide.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            DEFAULT_WIDTH_PX,
            DEFAULT_HEIGHT_PX,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|_| ERR_REQUEST_FAILED)?;

    let dpi = get_window_dpi(hwnd);
    if dpi != 96 {
        let scaled_w = scale_px(DEFAULT_WIDTH_PX, dpi);
        let scaled_h = scale_px(DEFAULT_HEIGHT_PX, dpi);
        // SAFETY: DPI-aware initial window sizing before showing.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                None,
                0,
                0,
                scaled_w,
                scaled_h,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
    }

    Ok(hwnd)
}

fn get_window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: `hwnd` is a valid top-level window handle.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

fn scale_px(px: i32, dpi: u32) -> i32 {
    ((i64::from(px) * i64::from(dpi) + 48) / 96) as i32
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` is `0` or a valid `*const WindowState` on this STA thread.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;

    match msg {
        WM_SIZE => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.resize_controller(hwnd);
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO if unsafe { GetParent(hwnd) }.is_err() => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                // SAFETY: Win32 guarantees `lparam` points to `MINMAXINFO`.
                if let Some(mmi) = unsafe { (lparam.0 as *mut MINMAXINFO).as_mut() } {
                    mmi.ptMinTrackSize.x = state.min_width.get();
                    mmi.ptMinTrackSize.y = state.min_height.get();
                }
                return LRESULT(0);
            }
            // SAFETY: Default window procedure fallback.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TELL_PENDING => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.flush_outbound();
            }
            LRESULT(0)
        }
        WM_FOCUS_REQUESTED => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.focus_window();
            }
            LRESULT(0)
        }
        WM_RELOAD_REQUESTED => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.apply_pending_reload();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.finish(FrameWindowEvent::Closed);
                return LRESULT(0);
            }
            // SAFETY: Default window procedure fallback.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE_REQUESTED => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.should_exit.set(true);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(state) = unsafe { state_ptr.as_ref() } {
                state.finish(FrameWindowEvent::Closed);
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: Delegate unhandled messages to `DefWindowProcW`.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn cleanup_temp_dir(temp_dir: TempDir) {
    let path = temp_dir.keep();
    for attempt in 0..30 {
        match fs::remove_dir_all(&path) {
            Ok(()) => return,
            Err(_) if !path.exists() => return,
            Err(_) if attempt + 1 < 30 => thread::sleep(Duration::from_millis(50)),
            Err(_) => return,
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn to_wide_null_os(s: &std::ffi::OsStr) -> Result<Vec<u16>, &'static str> {
    use std::os::windows::ffi::OsStrExt as _;
    let mut wide: Vec<u16> = s.encode_wide().collect();
    if wide.contains(&0) {
        return Err(ERR_REQUEST_FAILED);
    }
    wide.push(0);
    Ok(wide)
}

fn scrub_string(s: &mut String) {
    // SAFETY: Zeroing UTF-8 bytes produces valid all-NUL UTF-8 before clearing.
    unsafe {
        for byte in s.as_bytes_mut() {
            *byte = 0;
        }
    }
    s.clear();
}

fn scrub_bytes(bytes: &mut Vec<u8>) {
    for b in bytes.iter_mut() {
        *b = 0;
    }
    bytes.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build_test_shell_document(
        bridge_token: &str,
        inner_html: &str,
        trigger_flood: bool,
    ) -> String {
        let inner_doc = format!(
            concat!(
                "<!doctype html><html><head><meta charset=\"utf-8\">",
                "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; worker-src 'none'; child-src 'none'; frame-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'\">",
                "<script>(function(){{",
                "var host=window.parent,port=null,unsent=[],onMsg=null;",
                "function say(m){{if(port)port.postMessage(m);else unsent.push(m);}}",
                "window.kettu={{",
                "  postMessage:function(v){{say({{t:'message',json:JSON.stringify(v)}});}},",
                "  onMessage:function(fn){{onMsg=fn;}}",
                "}};",
                "window.addEventListener('message',function(ev){{",
                "  if(port||ev.source!==host)return;",
                "  if(!ev.data||ev.data.t!=='kettu:frame:port'||!ev.ports||!ev.ports[0])return;",
                "  port=ev.ports[0];",
                "  port.onmessage=function(me){{",
                "    var d=me.data;if(!d)return;",
                "    if(d.t==='ping')return say({{t:'pong'}});",
                "    if(d.t==='message'&&onMsg)onMsg(JSON.parse(d.json));",
                "  }};",
                "  for(var i=0;i<unsent.length;i++)port.postMessage(unsent[i]);",
                "  unsent=[];",
                "}},true);",
                "host.postMessage({{t:'kettu:frame:ready'}},'*');",
                "}})();</script></head><body>{inner_html}</body></html>"
            ),
            inner_html = inner_html
        );
        let inner_json = serde_json::to_string(&inner_doc)
            .expect("serialize inner doc")
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026");
        let flood_flag = if trigger_flood { "true" } else { "false" };
        format!(
            concat!(
                "<!doctype html><html><head><meta charset=\"utf-8\">",
                "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; worker-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'\">",
                "</head><body><iframe id=\"f\" sandbox=\"allow-scripts\"></iframe><script>",
                "(function(){{",
                "var TOKEN={token_json};",
                "var DOC={inner_json};",
                "var FLOOD={flood_flag};",
                "var f=document.getElementById('f'),port=null,stopped=false,count=0;",
                "function sendHost(data){{window.chrome.webview.postMessage(JSON.stringify({{token:TOKEN,data:data}}));}}",
                "window.addEventListener('message',function(ev){{",
                "  if(stopped||ev.source!==f.contentWindow)return;",
                "  if(ev.data&&ev.data.t==='kettu:frame:ready'&&!port){{",
                "    var ch=new MessageChannel();port=ch.port1;",
                "    port.onmessage=function(me){{",
                "      if(stopped||!me.data)return;",
                "      if(FLOOD&&++count>200){{stopped=true;f.srcdoc='';sendHost({{t:'stopped',why:'flood'}});return;}}",
                "      if(me.data.t==='message')sendHost({{t:'message',json:me.data.json,clicked:false}});",
                "    }};",
                "    f.contentWindow.postMessage({{t:'kettu:frame:port'}},'*',[ch.port2]);",
                "    sendHost({{t:'live'}});",
                "  }}",
                "}});",
                "window.chrome.webview.addEventListener('message',function(ev){{",
                "  var env=typeof ev.data==='string'?JSON.parse(ev.data):ev.data;",
                "  if(!env||env.token!==TOKEN||!env.data)return;",
                "  if(port&&env.data.t==='message')port.postMessage(env.data);",
                "}});",
                "f.srcdoc=DOC;",
                "}})();</script></body></html>"
            ),
            token_json = serde_json::to_string(bridge_token).expect("serialize token"),
            inner_json = inner_json,
            flood_flag = flood_flag
        )
    }

    fn recv_event(rx: &EventRx, timeout: Duration) -> FrameWindowEvent {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(ev) = rx.try_recv() {
                return ev;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for WebView2 frame event"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Real hidden-window Windows WebView2 integration test verifying:
    /// 1. Streaming a >= 3 MiB HTML document via `WebResourceRequested` `IStream` (bypassing
    ///    `NavigateToString`'s ~2 MiB IPC limit) plus bidirectional `call` round-trip and `data:` script.
    /// 2. Multiple concurrent isolated WebView2 windows coexisting without lock contention.
    /// 3. Non-destructive `Stopped` event keeping the window alive followed by in-place `reload()`.
    ///
    /// Run manually on Windows with WebView2 runtime installed:
    /// `cargo test --locked -p kettu-desktop market_live::views::frame_window::win::tests::webview2_large_3mb_page_roundtrip_reload_and_multi_instance -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn webview2_large_3mb_page_roundtrip_reload_and_multi_instance() {
        let token1 = "1111111111111111111111111111111111111111111111111111111111111111";
        let token2 = "2222222222222222222222222222222222222222222222222222222222222222";
        let token2_reloaded = "3333333333333333333333333333333333333333333333333333333333333333";

        // Build a > 3.2 MiB plugin HTML page with an inline data: script and round-trip call handler.
        let large_padding = "X".repeat(3 * 1024 * 1024 + 256 * 1024);
        let inner_large = format!(
            concat!(
                "<div id=\"blob\" style=\"display:none\">{pad}</div>",
                "<script src=\"data:text/javascript,window.__dataScriptOk=true;\"></script>",
                "<script>",
                "var len=document.getElementById('blob').textContent.length;",
                "window.kettu.onMessage(function(msg){{",
                "  window.kettu.postMessage({{op:'pong',echo:msg.token,bytes:len,dataScript:window.__dataScriptOk===true}});",
                "}});",
                "window.kettu.postMessage({{op:'ping',bytes:len,dataScript:window.__dataScriptOk===true}});",
                "</script>"
            ),
            pad = large_padding
        );
        let doc1 = build_test_shell_document(token1, &inner_large, false);
        assert!(
            doc1.len() > 3 * 1024 * 1024,
            "test document must exceed 3 MiB"
        );

        let (guard1, rx1) = open_hidden("Kettu 3MB Test #1".into(), doc1, token1.into(), false)
            .expect("open hidden 3MB WebView2 window #1");

        assert_eq!(
            recv_event(&rx1, Duration::from_secs(20)),
            FrameWindowEvent::Live
        );
        let ping_ev = recv_event(&rx1, Duration::from_secs(10));
        match ping_ev {
            FrameWindowEvent::Say { json, .. } => {
                let v: Value = serde_json::from_str(&json).expect("valid ping json");
                assert_eq!(v["op"], "ping");
                assert!(
                    v["bytes"].as_u64().unwrap_or(0) >= 3 * 1024 * 1024,
                    "expected >= 3 MiB payload inside renderer, got {v}"
                );
                assert_eq!(v["dataScript"], true);
            }
            other => panic!("expected Say(ping) from 3MB page, got {other:?}"),
        }

        assert!(guard1.tell(&json!({
            "t": "message",
            "json": "{\"token\":\"ack-3mb-1\"}"
        })));
        let pong_ev = recv_event(&rx1, Duration::from_secs(10));
        match pong_ev {
            FrameWindowEvent::Say { json, .. } => {
                let v: Value = serde_json::from_str(&json).expect("valid pong json");
                assert_eq!(v["op"], "pong");
                assert_eq!(v["echo"], "ack-3mb-1");
                assert!(v["bytes"].as_u64().unwrap_or(0) >= 3 * 1024 * 1024);
                assert_eq!(v["dataScript"], true);
            }
            other => panic!("expected Say(pong) from 3MB page, got {other:?}"),
        }

        // Open a second concurrent hidden WebView2 window while window #1 stays live,
        // trigger a flood stop, verify window #2 stays open, then reload in-place.
        let inner_flood = "<script>for(var i=0;i<220;i++)window.kettu.postMessage({n:i});</script>";
        let doc2_flood = build_test_shell_document(token2, inner_flood, true);
        let (guard2, rx2) = open_hidden(
            "Kettu Multi-Instance #2".into(),
            doc2_flood,
            token2.into(),
            false,
        )
        .expect("open concurrent hidden WebView2 window #2");

        let mut saw_stopped = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            match recv_event(&rx2, Duration::from_secs(10)) {
                FrameWindowEvent::Stopped { reason } => {
                    assert_eq!(reason, "flood");
                    saw_stopped = true;
                    break;
                }
                FrameWindowEvent::Live | FrameWindowEvent::Say { .. } => continue,
                other => panic!("unexpected event before Stopped on window #2: {other:?}"),
            }
        }
        assert!(saw_stopped, "expected Stopped(flood) from window #2");

        // Reload window #2 in-place with a brand new token and verify fresh Live + call round-trip.
        let inner_reloaded = concat!(
            "<script>",
            "window.kettu.onMessage(function(m){window.kettu.postMessage({op:'reloaded_pong',echo:m.echo});});",
            "window.kettu.postMessage({op:'reloaded_ready'});",
            "</script>"
        );
        let doc2_reloaded = build_test_shell_document(token2_reloaded, inner_reloaded, false);
        guard2
            .reload(
                "Kettu Multi-Instance #2 Reloaded".into(),
                doc2_reloaded,
                token2_reloaded.into(),
            )
            .expect("in-place reload on stopped window #2 must succeed");

        let mut saw_reloaded_live = false;
        let mut saw_reloaded_ready = false;
        let reload_deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < reload_deadline && (!saw_reloaded_live || !saw_reloaded_ready) {
            match recv_event(&rx2, Duration::from_secs(10)) {
                FrameWindowEvent::Live => saw_reloaded_live = true,
                FrameWindowEvent::Say { json, .. } => {
                    if let Ok(v) = serde_json::from_str::<Value>(&json)
                        && v["op"] == "reloaded_ready"
                    {
                        saw_reloaded_ready = true;
                    }
                }
                FrameWindowEvent::Closed | FrameWindowEvent::Error(_) => {
                    panic!("window #2 closed unexpectedly during in-place reload");
                }
                _ => {}
            }
        }
        assert!(saw_reloaded_live && saw_reloaded_ready);

        assert!(guard2.tell(&json!({
            "t": "message",
            "json": "{\"echo\":\"after-reload\"}"
        })));
        match recv_event(&rx2, Duration::from_secs(10)) {
            FrameWindowEvent::Say { json, .. } => {
                let v: Value = serde_json::from_str(&json).expect("valid reloaded pong json");
                assert_eq!(v["op"], "reloaded_pong");
                assert_eq!(v["echo"], "after-reload");
            }
            other => panic!("expected Say(reloaded_pong), got {other:?}"),
        }

        // Confirm window #1 is STILL alive and responsive alongside window #2.
        assert!(guard1.tell(&json!({
            "t": "message",
            "json": "{\"token\":\"still-alive-1\"}"
        })));
        match recv_event(&rx1, Duration::from_secs(10)) {
            FrameWindowEvent::Say { json, .. } => {
                let v: Value = serde_json::from_str(&json).expect("valid second pong from #1");
                assert_eq!(v["op"], "pong");
                assert_eq!(v["echo"], "still-alive-1");
            }
            other => panic!("expected window #1 to stay alive concurrently, got {other:?}"),
        }

        guard1.request_stop();
        guard2.request_stop();
        guard1.wait_closed(Duration::from_secs(10));
        guard2.wait_closed(Duration::from_secs(10));
    }
}
