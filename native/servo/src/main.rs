//! One renderer per private browser tab or offline document. Nothing here owns
//! workbench state, file paths, user credentials or a visible native window.
mod controls;
mod delegate;
mod input;
mod network;
mod platform;
mod policy;
use kettu_servo_protocol as protocol;

use crossbeam_channel::{Receiver, Select, Sender, bounded};
use delegate::{Delegate, Output};
use dpi::PhysicalSize;
use image::{ImageEncoder, codecs::png::PngEncoder};
use input::Input;
use platform::Graphics;
use policy::Policy;
use protocol::{Command, Event, Shell, frame_len};
use serde_json::Value;
use servo::{
    DeviceIntPoint, DeviceIntRect, DeviceIntSize, EventLoopWaker, JSValue, Opts, Preferences,
    ServoBuilder, Theme, UserContentManager, UserScript, WebView, WebViewBuilder,
};
use std::{
    io::{self, BufReader},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use url::Url;

const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

// Stay on cadence across small wake-up delays, but never chase frames
// missed while the page was idle or its renderer was busy.
fn upcoming_frame(target: Instant, now: Instant) -> Instant {
    if target > now {
        target
    } else {
        now + FRAME_INTERVAL
    }
}

#[derive(Clone)]
struct Wake(Sender<()>);

impl EventLoopWaker for Wake {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.0.try_send(());
    }
}

fn commands() -> io::Result<Receiver<Command>> {
    let (tx, rx) = bounded(64);
    thread::Builder::new()
        .name("servo-input".into())
        .spawn(move || {
            let mut input = BufReader::new(io::stdin().lock());
            loop {
                let Ok(command) = Command::read(&mut input) else {
                    // The parent disappeared. Even a stalled script must not orphan an engine.
                    std::process::exit(1);
                };
                let close = matches!(command, Command::Close);
                if tx.send(command).is_err() {
                    return;
                }
                if close {
                    return;
                }
            }
        })?;
    Ok(rx)
}

fn json_value(js: JSValue) -> Result<Value, String> {
    Ok(match js {
        JSValue::Undefined | JSValue::Null => Value::Null,
        JSValue::Boolean(value) => Value::Bool(value),
        JSValue::String(value) => Value::String(value),
        JSValue::Number(value) if value.fract() == 0. && value.abs() <= 9_007_199_254_740_991. => {
            Value::from(value as i64)
        }
        JSValue::Number(value) => Value::from(value),
        JSValue::Array(items) => Value::Array(
            items
                .into_iter()
                .map(json_value)
                .collect::<Result<_, _>>()?,
        ),
        JSValue::Object(items) => Value::Object(
            items
                .into_iter()
                .map(|(k, v)| json_value(v).map(|v| (k, v)))
                .collect::<Result<_, _>>()?,
        ),
        _ => return Err("invalid_result".into()),
    })
}

fn screenshot(page: &WebView, state: &Delegate, id: u64) {
    let active = state.screenshot.clone();
    if active.replace(true) {
        state.output.fail("request_failed");
        return;
    }
    // A hidden tab still needs a WebRender paint to fulfill a screenshot.
    // Keep those frames off the GPUI pipe until the tab is actually visible.
    page.show();
    state.repaint.set(true);
    let out = state.output.clone();
    page.take_screenshot(None, move |result| {
        active.set(false);
        let Ok(img) = result else {
            out.fail("request_failed");
            return;
        };
        let mut png = Vec::new();
        if PngEncoder::new(&mut png)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .is_err()
        {
            out.fail("request_failed");
            return;
        }
        out.emit(Event::Screenshot { id, png });
    });
}

fn browser_command(command: Command, state: &Delegate, page: &WebView) {
    match command {
        Command::Navigate { seq, url: address } => {
            if let Ok(url) = Url::parse(&address)
                && state.policy.navigate(&url)
            {
                state.load(seq, page, Some(url));
            } else {
                state.reject(page, seq);
            }
        }
        Command::Back(seq) if state.history.get().0 => state.traverse(seq, page.go_back(1)),
        Command::Forward(seq) if state.history.get().1 => state.traverse(seq, page.go_forward(1)),
        Command::Reload(seq) => state.load(seq, page, None),
        Command::Evaluate { id, script } if state.watch.get() => {
            let out = state.output.clone();
            page.evaluate_javascript(script, move |result| {
                let value = result
                    .map_err(|_| "evaluation_failed".to_owned())
                    .and_then(json_value);
                out.emit(Event::Evaluated { id, value });
            });
        }
        Command::Screenshot { id } if state.watch.get() => screenshot(page, state, id),
        Command::Back(seq) | Command::Forward(seq) => state.reject(page, seq),
        _ => state.output.fail("operation_restricted"),
    }
}

fn run(out: Output) -> Result<(), &'static str> {
    let rx = commands().map_err(|_| "agent_unavailable")?;
    let Ok(Command::Open {
        content,
        width,
        height,
    }) = rx.recv()
    else {
        return Err("request_failed");
    };
    frame_len(width, height).map_err(|_| "request_failed")?;
    let policy = Policy::new(content)?;
    let shell = policy.shell();
    let capture = shell == Some(Shell::Capture);
    let graphics = Graphics::new(PhysicalSize::new(width, height))?;
    graphics
        .context
        .make_current()
        .map_err(|_| "agent_unavailable")?;
    let state = Rc::new(Delegate::new(policy, out.clone()));
    let (wake, updates) = bounded(1);
    #[cfg(windows)]
    let mut clock = platform::FrameClock::new(wake.clone());
    let preferences = Preferences {
        embedder_name: "Kettu".into(),
        // DirectWrite lists YaHei under a localized name on Chinese Windows.
        // Its UI family keeps the same name across locales. Servo consults
        // fonts_default for missing glyphs even with an explicit CSS family.
        #[cfg(windows)]
        fonts_default: "Microsoft YaHei UI".into(),
        // The local network-observer crate replaces the debugger server.
        devtools_server_enabled: shell.is_none(),
        devtools_network_response_body_limit: 0,
        network_local_directory_listing_enabled: false,
        dom_async_clipboard_enabled: false,
        dom_notification_enabled: false,
        dom_serviceworker_enabled: false,
        dom_webrtc_enabled: false,
        dom_webrtc_transceiver_enabled: false,
        media_glvideo_enabled: false,
        ..Default::default()
    };
    let servo = ServoBuilder::default()
        .event_loop_waker(Box::new(Wake(wake)))
        .opts(Opts {
            temporary_storage: true,
            ..Default::default()
        })
        .preferences(preferences)
        .build();
    servo.set_delegate(state.clone());
    let mut builder = WebViewBuilder::new(&servo, graphics.context.clone())
        .delegate(state.clone())
        .clipboard_delegate(state.clone());
    if let Some(shell) = shell {
        let content = Rc::new(UserContentManager::new(&servo));
        // Screenshot HTML may itself be untrusted. Install the offline guards
        // without exposing a host bridge in that document.
        let script = include_str!("offline.js")
            .replace("__KETTU_SHELL__", if capture { "" } else { shell.url() });
        content.add_script(Rc::new(UserScript::from(script)));
        builder = builder
            .user_content_manager(content)
            .url(Url::parse(shell.url()).expect("fixed shell URL"));
    }
    let page = builder.build();
    page.show();
    let mut input = Input::default();
    let mut visible = false;
    let mut capture_started = false;
    let mut screenshot_visible = false;
    let mut next_frame = Instant::now();
    let mut startup = Some(Instant::now() + Duration::from_secs(30));
    let mut wait = Select::new();
    wait.recv(&updates);
    let mut commands = Some(wait.recv(&rx));
    state.network.register(&mut wait);
    loop {
        let _ = updates.try_recv();
        // Give the engine time to respond between bursts of pointer events.
        let budget = if commands.is_some() { 64 } else { 0 };
        for command in rx.try_iter().take(budget) {
            match command {
                Command::Close => return Ok(()),
                Command::Open { .. } => return Err("operation_restricted"),
                Command::Resize {
                    width,
                    height,
                    scale,
                } => {
                    frame_len(width, height).map_err(|_| "request_failed")?;
                    if !scale.is_finite() || scale <= 0. {
                        return Err("request_failed");
                    }
                    page.set_hidpi_scale_factor(euclid::Scale::new(scale));
                    page.resize(PhysicalSize::new(width, height));
                    state.repaint.set(true);
                }
                Command::Visible(show) => {
                    visible = show;
                    if show {
                        page.show();
                        state.repaint.set(true);
                    } else if !state.screenshot.get() && !state.watch.get() {
                        page.hide();
                    }
                }
                Command::Watch(enabled) if shell.is_none() => {
                    state.network.watch(enabled);
                    state.watch.set(enabled);
                    // An attached tab must remain hit-testable even if GPUI is
                    // displaying a different tab. Only visible views send pixels.
                    if enabled {
                        page.show();
                        state.repaint.set(true);
                    } else if !visible && !state.screenshot.get() {
                        page.hide();
                    }
                }
                Command::Theme(dark) => {
                    page.notify_theme_change(if dark { Theme::Dark } else { Theme::Light })
                }
                Command::Zoom(percent) => {
                    page.set_page_zoom(f32::from(percent.clamp(25, 500)) / 100.)
                }
                Command::Tell(wire) => state.tell(&page, wire),
                Command::Color { .. } | Command::Select { .. } => state.answer(command),
                Command::Pointer { .. }
                | Command::Key { .. }
                | Command::Wheel { .. }
                | Command::Ime { .. }
                | Command::Focus(_) => input.dispatch(&page, &state, command),
                _ if shell.is_none() => browser_command(command, &state, &page),
                _ => return Err("operation_restricted"),
            }
            // A clipboard callback has no event ID. Finish this keystroke
            // before another input can replace its one-shot permission.
            if state.clipboard_pending() {
                break;
            }
        }
        servo.spin_event_loop();
        state.after_spin(&page);
        match (state.clipboard_pending(), commands) {
            (true, Some(index)) => {
                wait.remove(index);
                commands = None;
            }
            (false, None) => commands = Some(wait.recv(&rx)),
            _ => {}
        }
        if out.stopped() {
            return Ok(());
        }
        let now = Instant::now();
        if state.ready.get() {
            startup = None;
            if capture && !capture_started {
                capture_started = true;
                screenshot(&page, &state, 0);
            }
        } else if startup.is_some_and(|deadline| now >= deadline) {
            return Err("request_failed");
        }
        let drawing = visible || state.screenshot.get();
        if screenshot_visible && !drawing && !state.watch.get() {
            page.hide();
        }
        screenshot_visible = state.screenshot.get();
        if drawing && state.repaint.get() && now >= next_frame {
            state.repaint.set(false);
            page.paint();
            if visible {
                let size = graphics.context.size();
                let rect = DeviceIntRect::from_origin_and_size(
                    DeviceIntPoint::zero(),
                    DeviceIntSize::new(size.width as i32, size.height as i32),
                );
                let pixels = graphics
                    .context
                    .read_to_image(rect)
                    .ok_or("request_failed")?;
                out.emit(Event::Frame(pixels));
            }
            graphics.context.present();
            next_frame = upcoming_frame(next_frame + FRAME_INTERVAL, now);
        }
        // Wait for the engine, network events or commands. Static pages do
        // not poll, and a full command batch cannot strand a queued event.
        let frame_deadline = (drawing
            && (state.repaint.get() || state.screenshot.get() || page.animating()))
        .then(|| upcoming_frame(next_frame, now));
        #[cfg(windows)]
        if let Some(deadline) = frame_deadline {
            clock.arm(deadline)?;
        }
        if let Some(deadline) = frame_deadline.or(startup) {
            let _ = wait.ready_deadline(deadline);
        } else {
            wait.ready();
        }
    }
}

fn main() {
    let Ok(pipe) = platform::take_output() else {
        std::process::exit(1);
    };
    let out = Output::new(pipe);
    match run(out.clone()) {
        Ok(()) => out.emit(Event::Closed),
        Err(message) => out.fail(message),
    }
}

#[test]
fn frame_deadlines_resist_drift_and_do_not_replay_missed_frames() {
    let start = Instant::now();
    let target = start + FRAME_INTERVAL;
    let late = start + Duration::from_millis(2);
    assert_eq!(upcoming_frame(target, late), target);
    assert_eq!(upcoming_frame(target, target), target + FRAME_INTERVAL);
    let resumed = start + Duration::from_secs(10);
    assert_eq!(upcoming_frame(target, resumed), resumed + FRAME_INTERVAL);
}
