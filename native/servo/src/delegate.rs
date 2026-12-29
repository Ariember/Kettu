use crate::{
    controls::{Controls, cursor},
    policy::Policy,
    protocol::{Clipboard, Command, Event, MAX_MESSAGE, Shell},
};
use servo::{
    ConsoleLogLevel, EmbedderControl, EmbedderControlId, JSValue, LoadStatus, NavigationRequest,
    PermissionRequest, ServoDelegate, ServoError, SimpleDialog, WebResourceLoad, WebView,
    WebViewDelegate,
};
use std::{
    cell::{Cell, RefCell},
    fs::File,
    io::BufWriter,
    rc::Rc,
};
use url::Url;

#[derive(Clone)]
pub(crate) struct Output {
    writer: Rc<RefCell<BufWriter<File>>>,
    stopped: Rc<Cell<bool>>,
}

impl Output {
    pub(crate) fn new(file: File) -> Self {
        Self {
            writer: Rc::new(RefCell::new(BufWriter::new(file))),
            stopped: Default::default(),
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped.get()
    }

    pub(crate) fn emit(&self, event: Event) {
        if self.stopped() {
            return;
        }
        if event.write(&mut *self.writer.borrow_mut()).is_err()
            || matches!(event, Event::Closed | Event::Error(_))
        {
            self.stopped.set(true);
        }
    }

    pub(crate) fn fail(&self, error: &'static str) {
        self.emit(Event::Error(error.into()));
    }
}

// History and title callbacks can run while Servo still reports the previous
// load as complete. Only the matching terminal callback may finish a command.
enum Navigation {
    Load { seq: u64 },
    Traverse { seq: u64, id: servo::TraversalId },
}

impl Navigation {
    fn sequence(self) -> u64 {
        match self {
            Self::Load { seq } | Self::Traverse { seq, .. } => seq,
        }
    }
}

pub(crate) struct Delegate {
    pub policy: Policy,
    pub output: Output,
    pub repaint: Cell<bool>,
    pub screenshot: Rc<Cell<bool>>,
    pub watch: Cell<bool>,
    pub network: crate::network::Network,
    pub ready: Cell<bool>,
    pub history: Cell<(bool, bool)>,
    controls: RefCell<Controls>,
    read_pending: Cell<bool>,
    blocked: Cell<bool>,
    navigation: RefCell<Option<Navigation>>,
    clipboard: RefCell<Option<(servo::InputEventId, Clipboard)>>,
}

impl Delegate {
    pub(crate) fn new(policy: Policy, output: Output) -> Self {
        let network = crate::network::Network::new(policy.shell().is_none());
        Self {
            policy,
            output,
            repaint: Cell::new(false),
            screenshot: Default::default(),
            watch: Cell::new(false),
            network,
            ready: Cell::new(false),
            history: Cell::new((false, false)),
            controls: Default::default(),
            read_pending: Cell::new(false),
            blocked: Cell::new(false),
            navigation: Default::default(),
            clipboard: Default::default(),
        }
    }

    pub(crate) fn key_clipboard(&self, id: servo::InputEventId, action: Option<Clipboard>) {
        self.clipboard.replace(action.map(|action| (id, action)));
    }

    pub(crate) fn clear_clipboard(&self) {
        self.clipboard.take();
    }

    pub(crate) fn clipboard_pending(&self) -> bool {
        self.clipboard.borrow().is_some()
    }

    pub(crate) fn answer(&self, command: Command) {
        if let Some(event) = self.controls.borrow_mut().answer(command) {
            self.output.emit(event);
        }
    }

    fn intercept(&self, load: WebResourceLoad) {
        let current = load
            .request()
            .is_for_main_frame
            .then(|| self.network.take_document(&self.output))
            .flatten();
        if !self.policy.intercept(load, current.as_ref()) {
            self.blocked.set(true);
        }
    }

    pub(crate) fn load(&self, seq: u64, page: &WebView, url: Option<Url>) {
        self.clear_clipboard();
        self.navigation.replace(Some(Navigation::Load { seq }));
        if let Some(url) = url {
            page.load(url);
        } else {
            page.reload();
        }
    }

    pub(crate) fn traverse(&self, seq: u64, id: servo::TraversalId) {
        self.navigation
            .replace(Some(Navigation::Traverse { seq, id }));
    }

    pub(crate) fn reject(&self, page: &WebView, seq: u64) {
        self.send_location(page, true, Some(seq));
    }

    fn location(&self, page: &WebView, error: bool) {
        let completed = if error {
            self.network.finish_document(&self.output);
            self.navigation.take().map(Navigation::sequence)
        } else {
            None
        };
        self.send_location(page, error, completed);
    }

    fn send_location(&self, page: &WebView, error: bool, completed: Option<u64>) {
        if self.policy.shell().is_some() {
            return;
        }
        if self.watch.get() {
            self.network.flush(&self.output);
        }
        let Some(url) = page.url() else { return };
        if completed.is_some() {
            self.policy.finish_navigation(&url);
        }
        let loading = self.navigation.borrow().is_some()
            || matches!(
                page.load_status(),
                LoadStatus::Started | LoadStatus::HeadParsed
            );
        if !error && !self.policy.top_level(&url) {
            // The old page is still current until the new history entry commits.
            if !loading && url.as_str() != "about:blank" {
                self.output.fail("operation_restricted");
            }
            return;
        }
        let (back, forward) = self.history.get();
        self.output.emit(Event::Location {
            completed,
            url: url.into(),
            title: page
                .page_title()
                .unwrap_or_default()
                .chars()
                .take(512)
                .collect(),
            back,
            forward,
            loading: loading && !error,
            error,
        });
    }

    pub(crate) fn after_spin(&self, page: &WebView) {
        self.network.flush(&self.output);
        let discarded = self.network.take_discarded();
        if self.blocked.replace(false) || discarded {
            if self.policy.shell().is_none() {
                self.location(page, true);
            } else {
                self.output.fail("operation_restricted");
            }
        }
        let Some(shell) = self.policy.shell().filter(|s| *s != Shell::Capture) else {
            return;
        };
        if !self.read_pending.get() || !page.url().is_some_and(|url| self.policy.top_level(&url)) {
            return;
        }
        self.read_pending.set(false);
        let out = self.output.clone();
        let script = format!(
            "location.href === '{}' && window === top && window.kettuHost.take()",
            shell.url()
        );
        page.evaluate_javascript(script, move |result| {
            let Ok(JSValue::Array(items)) = result else {
                out.fail("operation_restricted");
                return;
            };
            for item in items {
                let JSValue::String(wire) = item else {
                    out.fail("request_failed");
                    return;
                };
                if wire.is_empty() || wire.len() > MAX_MESSAGE {
                    out.fail("request_failed");
                    return;
                }
                out.emit(Event::Message {
                    source: shell.url().into(),
                    wire,
                });
            }
        });
    }

    pub(crate) fn tell(&self, page: &WebView, wire: String) {
        let Some(shell) = self.policy.shell().filter(|s| *s != Shell::Capture) else {
            self.output.fail("operation_restricted");
            return;
        };
        if wire.len() > MAX_MESSAGE || !page.url().is_some_and(|url| self.policy.top_level(&url)) {
            self.output.fail("operation_restricted");
            return;
        }
        let out = self.output.clone();
        let encoded = serde_json::to_string(&wire).expect("JSON string");
        page.evaluate_javascript(
            format!("location.href === '{}' && window === top && window.kettuHost.deliver(JSON.parse({encoded}))",shell.url()),
            move |result| {
                if !matches!(result, Ok(JSValue::Boolean(true))) {
                    out.fail("request_failed");
                }
            },
        );
    }
}

impl ServoDelegate for Delegate {
    fn notify_error(&self, error: ServoError) {
        if matches!(error, ServoError::LostConnectionWithBackend) {
            self.output.fail("agent_unavailable");
        }
    }

    fn load_web_resource(&self, load: WebResourceLoad) {
        self.intercept(load);
    }
}

// Servo never opens the OS clipboard. A foreground GPUI key event supplies
// either a single text payload or a one-shot destination for copied text.
impl servo::ClipboardDelegate for Delegate {
    fn get_text(&self, _: WebView, request: servo::StringRequest) {
        if let Some((_, Clipboard::Paste(text))) = self.clipboard.take() {
            request.success(text);
        } else {
            request.failure("Clipboard access denied".into());
        }
    }

    fn set_text(&self, _: WebView, text: String) {
        if let Some((_, Clipboard::Copy(id))) = self.clipboard.take()
            && text.len() <= MAX_MESSAGE
        {
            self.output.emit(Event::Copy { id, text });
        }
    }
}

impl WebViewDelegate for Delegate {
    fn notify_input_event_handled(
        &self,
        _: WebView,
        event: servo::InputEventId,
        _: servo::InputEventResult,
    ) {
        if self
            .clipboard
            .borrow()
            .as_ref()
            .is_some_and(|(id, _)| *id == event)
        {
            self.clear_clipboard();
        }
    }

    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        self.intercept(load);
    }

    fn request_navigation(&self, page: WebView, request: NavigationRequest) {
        if self.policy.navigation(&request.url) {
            request.allow();
        } else {
            request.deny();
            self.location(&page, true);
        }
    }

    fn request_permission(&self, _: WebView, request: PermissionRequest) {
        request.deny();
    }

    fn notify_closed(&self, _: WebView) {
        self.output.emit(Event::Closed);
    }

    fn notify_crashed(&self, _: WebView, _: String, _: Option<String>) {
        self.output.fail("request_failed");
    }

    fn notify_new_frame_ready(&self, _: WebView) {
        self.repaint.set(true);
    }

    fn notify_load_status_changed(&self, page: WebView, status: LoadStatus) {
        if status == LoadStatus::Complete && !self.ready.replace(true) {
            self.output.emit(Event::Ready);
        }
        if status == LoadStatus::Stopped && !self.ready.get() {
            self.output.fail("request_failed");
            return;
        }
        if status == LoadStatus::Complete {
            let failed = self.network.finish_document(&self.output);
            if matches!(*self.navigation.borrow(), Some(Navigation::Load { .. })) {
                let seq = self.navigation.take().map(Navigation::sequence);
                self.send_location(&page, failed, seq);
                return;
            }
            if failed {
                self.location(&page, true);
                return;
            }
        }
        self.location(&page, status == LoadStatus::Stopped);
    }

    fn notify_page_title_changed(&self, page: WebView, _: Option<String>) {
        self.location(&page, false);
    }

    fn notify_history_changed(&self, page: WebView, entries: Vec<Url>, current: usize) {
        let allowed = |url: &Url| self.policy.top_level(url) && url.as_str() != "about:blank";
        self.history.set((
            current
                .checked_sub(1)
                .and_then(|i| entries.get(i))
                .is_some_and(allowed),
            entries.get(current + 1).is_some_and(allowed),
        ));
        self.location(&page, false);
    }

    fn notify_traversal_complete(&self, page: WebView, traversal: servo::TraversalId) {
        let expected = matches!(&*self.navigation.borrow(),Some(Navigation::Traverse{id,..}) if *id == traversal);
        if expected {
            let seq = self.navigation.take().map(Navigation::sequence);
            self.send_location(&page, false, seq);
        }
    }

    fn show_console_message(&self, _: WebView, level: ConsoleLogLevel, message: String) {
        if self.watch.get() && self.policy.shell().is_none() {
            self.output.emit(Event::Console {
                level: format!("{level:?}").to_ascii_lowercase(),
                text: message.chars().take(8192).collect(),
            });
        }
    }

    fn notify_cursor_changed(&self, _: WebView, style: servo::Cursor) {
        self.output.emit(Event::Cursor(cursor(style)));
    }

    fn show_embedder_control(&self, page: WebView, control: EmbedderControl) {
        match control {
            EmbedderControl::SimpleDialog(dialog) => {
                if matches!(dialog, SimpleDialog::Confirm(_))
                    && matches!(
                        self.policy.shell(),
                        Some(Shell::Card | Shell::Plugin | Shell::Artifact)
                    )
                {
                    match dialog.message() {
                        "kettu:read" => self.read_pending.set(true),
                        "kettu:overflow" => self.output.fail("request_failed"),
                        _ => {}
                    }
                }
                dialog.dismiss();
            }
            EmbedderControl::FilePicker(picker) => picker.dismiss(),
            EmbedderControl::ContextMenu(menu) => menu.dismiss(),
            control => {
                if let Some(event) = self
                    .controls
                    .borrow_mut()
                    .show(control, page.hidpi_scale_factor().get())
                {
                    self.output.emit(event);
                }
            }
        }
    }

    fn hide_embedder_control(&self, _: WebView, id: EmbedderControlId) {
        if let Some(event) = self.controls.borrow_mut().hide(id) {
            self.output.emit(event);
        }
    }
}
