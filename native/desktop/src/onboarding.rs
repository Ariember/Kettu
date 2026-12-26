use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, BoxShadow, ElementId, FocusHandle, Font,
    FontFallbacks, FontWeight, Hsla, KeyDownEvent, MouseButton, ObjectFit, PathBuilder, Pixels,
    Point, SharedString, Transformation, Window, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::*, px, radians, relative,
};

use crate::{
    Workbench,
    settings::LanguagePref,
    shell::glide::bezier,
    ui::{Theme, col, icon, motion::Translate, row, test_target},
};

mod live;
mod pictures;
use pictures::{render_agents_stage, render_browser_stage};

// Read just the launch decision before GPUI starts. The host still owns and
// validates the full settings file when it opens the profile.
pub(crate) fn local_setup_complete(window_state_path: &std::path::Path) -> bool {
    #[derive(serde::Deserialize)]
    struct Setup {
        done: bool,
    }
    #[derive(serde::Deserialize)]
    struct LaunchSettings {
        version: u8,
        #[serde(default = "legacy_setup")]
        onboarding: Setup,
    }
    // LiveSettings.load treats v1 files predating onboarding as completed.
    fn legacy_setup() -> Setup {
        Setup { done: true }
    }
    if !crate::window_bounds::profile_ready_for_write(window_state_path) {
        return false;
    }
    let path = window_state_path.with_file_name("settings.json");
    if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    serde_json::from_reader::<_, LaunchSettings>(std::io::BufReader::new(file))
        .is_ok_and(|settings| settings.version == 1 && settings.onboarding.done)
}

const BOARD_W: f32 = 720.0;
const BOARD_H: f32 = 776.0;
const FOOT_Y: f32 = 702.0;
const NARROW_W: f32 = 820.0;
const TITLE_BAR_H: f32 = 40.0;
const CHOICE_RADIUS: f32 = 18.0;
const EXIT: Duration = Duration::from_millis(440);
const OUT_QUART: [f32; 4] = [0.165, 0.84, 0.44, 1.];

#[derive(Clone, Copy)]
struct ExitFrame {
    left_offset: f32,
    left_opacity: f32,
    stage_opacity: f32,
    opacity: f32,
}

impl ExitFrame {
    fn at(elapsed_ms: f32) -> Self {
        let ease = |p| bezier(p, [0.25, 0.1, 0.25, 1.]);
        Self {
            left_offset: -24. * bezier(elapsed_ms / 260., [0.22, 1., 0.36, 1.]),
            left_opacity: 1. - ease(elapsed_ms / 200.),
            stage_opacity: 1. - ease((elapsed_ms - 60.) / 320.),
            opacity: 1. - bezier((elapsed_ms - 140.) / 300., OUT_QUART),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Welcome,
    Choose,
    SignIn,
    Agents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Account,
    SelfHosted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentKind {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
    Devin,
    Pi,
    Gemini,
    Copilot,
}

impl AgentKind {
    fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Google Antigravity",
            Self::Devin => "Devin",
            Self::Pi => "Pi",
            Self::Gemini => "Gemini CLI",
            Self::Copilot => "GitHub Copilot",
        }
    }

    fn protocol_hint(self, t: Theme) -> &'static str {
        match self {
            Self::Claude => t.tr(
                "Claude Agent SDK · isolated local preview",
                "Claude Agent SDK · 本地隔离预览",
            ),
            Self::Codex => t.tr(
                "codex app-server · isolated local preview",
                "codex app-server · 本地隔离预览",
            ),
            Self::OpenCode => t.tr(
                "OpenCode server / ACP · isolated local preview",
                "OpenCode 服务 / ACP · 本地隔离预览",
            ),
            Self::Pi => t.tr(
                "Pi RPC harness · isolated local preview",
                "Pi RPC 模式 · 本地隔离预览",
            ),
            Self::Devin | Self::Antigravity | Self::Gemini | Self::Copilot => t.tr(
                "Agent Client Protocol · isolated local preview",
                "Agent Client Protocol · 本地隔离预览",
            ),
        }
    }
}

#[derive(Clone, Copy)]
struct BoardGeom {
    ox: f32,
    oy: f32,
    scale: f32,
}

impl BoardGeom {
    fn fit(stage_w: f32, stage_h: f32) -> Self {
        let scale = (stage_w / BOARD_W).min(stage_h / BOARD_H).max(0.2);
        Self {
            ox: (stage_w - BOARD_W * scale) * 0.5,
            oy: stage_h - BOARD_H * scale,
            scale,
        }
    }

    fn s(self, v: f32) -> Pixels {
        px(v * self.scale)
    }

    fn x(self, left: f32) -> Pixels {
        px(self.ox + left * self.scale)
    }

    fn y(self, top: f32) -> Pixels {
        px(self.oy + top * self.scale)
    }
}

/// Discover command files only. Do not launch tools or read their credentials.
fn commands_on_path(path: &std::ffi::OsStr) -> Vec<AgentKind> {
    let names = [
        (AgentKind::Claude, "claude"),
        (AgentKind::Codex, "codex"),
        (AgentKind::OpenCode, "opencode"),
        (AgentKind::Pi, "pi"),
        (AgentKind::Antigravity, "agy"),
        (AgentKind::Devin, "devin"),
        (AgentKind::Gemini, "gemini"),
        (AgentKind::Copilot, "copilot"),
    ];
    let dirs: Vec<_> = std::env::split_paths(path)
        .filter(|p| p.is_absolute() && !p.as_os_str().to_string_lossy().starts_with(r"\\"))
        .collect();
    let suffixes: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ".com"]
    } else {
        &[""]
    };
    names
        .into_iter()
        .filter_map(|(kind, name)| {
            dirs.iter()
                .any(|dir| {
                    suffixes.iter().any(|suffix| {
                        let path = dir.join(format!("{name}{suffix}"));
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            path.metadata()
                                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                        }
                        #[cfg(not(unix))]
                        {
                            path.is_file()
                        }
                    })
                })
                .then_some(kind)
        })
        .collect()
}

struct OptionSpec<'a> {
    value: Choice,
    selected: bool,
    name: &'a str,
    badge: Option<&'a str>,
    desc: &'a str,
    fox_tint: bool,
    items: [(&'static str, &'a str); 4],
    note: (&'static str, &'a str),
}

pub(crate) struct Onboarding {
    step: Step,
    choice: Option<Choice>,
    prev_scene_self_hosted: bool,
    choice_seq: u64,
    step_seq: u64,
    lang_mode: LanguagePref,
    lang_cursor: Option<LanguagePref>,
    system_zh: Option<bool>,
    sign_in_notice: bool,
    guide_notice: Option<(&'static str, &'static str)>,
    leaving: Option<Instant>,
    leave_task: Option<gpui::Task<()>>,
    focus_handle: Option<FocusHandle>,
    welcome_action: Option<FocusHandle>,
    needs_focus: bool,
    agents: Vec<AgentKind>,
    scanning: bool,
    live_first_run: bool,
}

impl Onboarding {
    pub(crate) fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }

    pub(crate) fn is_live_first_run(&self) -> bool {
        self.live_first_run
    }

    pub(crate) fn sync_language(&mut self, language: LanguagePref) {
        self.lang_mode = language;
    }

    fn live_first_run(step: Step, lang_mode: LanguagePref, system_zh: bool) -> Self {
        Self {
            step,
            lang_mode,
            system_zh: Some(system_zh),
            live_first_run: true,
            ..Self::default()
        }
    }
}

impl Default for Onboarding {
    fn default() -> Self {
        Self {
            step: Step::Welcome,
            choice: None,
            prev_scene_self_hosted: false,
            choice_seq: 0,
            step_seq: 0,
            lang_mode: LanguagePref::System,
            lang_cursor: None,
            system_zh: None,
            sign_in_notice: false,
            guide_notice: None,
            leaving: None,
            leave_task: None,
            focus_handle: None,
            welcome_action: None,
            needs_focus: true,
            agents: Vec::new(),
            scanning: false,
            live_first_run: false,
        }
    }
}

impl Workbench {
    pub(crate) fn render_onboarding(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        init_greeting_font(cx);
        let Some(ob) = self.onboarding.as_mut() else {
            return div().into_any_element();
        };
        if ob.system_zh.is_none() {
            if self.live.is_some() {
                ob.lang_mode = self.settings.language;
                ob.system_zh = Some(Theme::system(cx).zh);
            } else {
                ob.system_zh = Some(t.zh);
            }
        }
        let focus = ob
            .focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let welcome = ob
            .welcome_action
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        if ob.needs_focus {
            ob.needs_focus = false;
            window.focus(
                if ob.step == Step::Welcome {
                    &welcome
                } else {
                    &focus
                },
                cx,
            );
        }

        let step = ob.step;
        let step_seq = ob.step_seq;
        let leaving = ob.leaving;
        let lang_open = ob.lang_cursor.is_some();
        let live_first_run = ob.live_first_run;
        let reduce_motion = t.reduce_motion || cx.reduce_motion();

        let step_view = if live_first_run {
            match step {
                Step::Agents => self.render_live_agents_step(width, height, cx),
                _ => self.render_live_welcome_step(width, height, cx),
            }
        } else {
            match step {
                Step::Welcome => self.render_welcome_step(width, height, cx),
                Step::Choose => self.render_choose_step(width, height, cx),
                Step::SignIn => self.render_sign_in_step(width, height, cx),
                Step::Agents => self.render_agents_step(width, height, cx),
            }
        };

        let animated_step: AnyElement = if reduce_motion || step_seq == 0 {
            div()
                .absolute()
                .inset_0()
                .child(step_view)
                .into_any_element()
        } else {
            Translate {
                offset: Default::default(),
                child: step_view,
            }
            .with_animation(
                ElementId::NamedInteger("kob-step-rise".into(), step_seq),
                Animation::new(Duration::from_millis(320)),
                |mut el, p| {
                    let progress = bezier(p, [0.22, 1., 0.36, 1.]);
                    el.offset.y = px(4. * (1. - progress));
                    el.child = div()
                        .absolute()
                        .inset_0()
                        .opacity(progress)
                        .child(el.child)
                        .into_any_element();
                    el
                },
            )
            .into_any_element()
        };

        let root = div()
            .id("kob-root")
            .role(gpui::Role::Dialog)
            .aria_label(t.tr("Set up Kettu", "设置 Kettu"))
            .track_focus(&focus)
            .key_context("Onboarding")
            .capture_key_down(cx.listener(Self::on_onboarding_key_down))
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .text_color(t.c("shell-ink"))
            .text_size(px(t.ui))
            .line_height(relative(1.4))
            .child(animated_step)
            .when(lang_open && step == Step::Welcome, |el| {
                el.child(self.render_language_overlay(width, cx))
            });

        if let Some(start) = leaving
            && !reduce_motion
        {
            let frame = ExitFrame::at(start.elapsed().as_secs_f32() * 1000.);
            if frame.opacity > 0. {
                window.request_animation_frame();
            }
            root.opacity(frame.opacity)
                .child(div().absolute().inset_0().occlude())
                .into_any_element()
        } else {
            root.into_any_element()
        }
    }

    fn set_onboarding_step(&mut self, next: Step, cx: &mut Context<Self>) {
        let Some(ob) = self.onboarding.as_mut() else {
            return;
        };
        if ob.leaving.is_some() || ob.step == next {
            return;
        }
        ob.step = next;
        ob.step_seq = ob.step_seq.wrapping_add(1);
        ob.lang_cursor = None;
        if next != Step::SignIn {
            ob.sign_in_notice = false;
        }
        ob.guide_notice = None;
        ob.needs_focus = true;
        cx.notify();
    }

    fn select_onboarding_choice(&mut self, next: Choice, cx: &mut Context<Self>) {
        let Some(ob) = self.onboarding.as_mut() else {
            return;
        };
        if ob.leaving.is_some() || ob.choice == Some(next) {
            return;
        }
        let was_self = ob.choice == Some(Choice::SelfHosted);
        let now_self = next == Choice::SelfHosted;
        if was_self != now_self {
            ob.prev_scene_self_hosted = was_self;
            ob.choice_seq = ob.choice_seq.wrapping_add(1);
        }
        ob.choice = Some(next);
        cx.notify();
    }

    fn continue_from_choose(&mut self, cx: &mut Context<Self>) {
        let choice = self.onboarding.as_ref().and_then(|ob| ob.choice);
        match choice {
            Some(Choice::Account) => self.set_onboarding_step(Step::SignIn, cx),
            Some(Choice::SelfHosted) => self.set_onboarding_step(Step::Agents, cx),
            None => {}
        }
    }

    fn select_onboarding_language(
        &mut self,
        mode: LanguagePref,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_zh = {
            let Some(ob) = self.onboarding.as_mut() else {
                return;
            };
            if ob.leaving.is_some() {
                return;
            }
            let sys_zh = ob.system_zh.unwrap_or(self.theme.zh);
            ob.lang_mode = mode;
            ob.lang_cursor = None;
            ob.needs_focus = true;
            mode.is_zh(sys_zh)
        };
        if self.theme.zh != target_zh {
            self.theme.zh = target_zh;
            self.apply_theme(window, cx);
        }
        if self.live.is_some() {
            if self
                .onboarding
                .as_ref()
                .is_some_and(Onboarding::is_live_first_run)
                && self.live_settings.loaded()
            {
                self.sync_live_onboarding_language(mode, cx);
            } else {
                self.live_settings.select_welcome_language(mode);
            }
        }
        cx.notify();
    }

    fn trigger_browser_sign_in_notice(&mut self, cx: &mut Context<Self>) {
        if let Some(ob) = self.onboarding.as_mut() {
            if ob.leaving.is_some() {
                return;
            }
            ob.sign_in_notice = true;
        }
        let msg = self.theme.tr(
            "Isolated preview mode: browser OAuth sign-in is disabled so saved accounts stay untouched.",
            "隔离预览模式：已禁用浏览器 OAuth 登录，不会读写已保存的账号或主机数据。",
        );
        self.notice(msg, cx);
        cx.notify();
    }

    fn trigger_isolated_guide_notice(
        &mut self,
        en: &'static str,
        zh: &'static str,
        cx: &mut Context<Self>,
    ) {
        if let Some(ob) = self.onboarding.as_mut() {
            if ob.leaving.is_some() {
                return;
            }
            ob.guide_notice = Some((en, zh));
        }
        self.notice(self.theme.tr(en, zh), cx);
        cx.notify();
    }

    pub(crate) fn begin_finish_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reduce_motion = self.theme.reduce_motion || cx.reduce_motion();
        let Some(ob) = self.onboarding.as_mut() else {
            return;
        };
        if ob.leaving.is_some() {
            return;
        }
        ob.lang_cursor = None;
        if reduce_motion {
            self.finish_onboarding(window, cx);
            return;
        }
        ob.leaving = Some(Instant::now());
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(EXIT).await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.finish_onboarding(window, cx);
                });
            });
        });
        if let Some(ob) = self.onboarding.as_mut() {
            ob.leave_task = Some(task);
        }
        cx.notify();
    }

    fn on_onboarding_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::keys::is_ime_preedit(&event.keystroke) {
            return;
        }
        let Some(ob) = self.onboarding.as_ref() else {
            return;
        };
        if ob.leaving.is_some() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let step = ob.step;
        let choice = ob.choice;
        let sign_in_notice = ob.sign_in_notice;
        let live_first_run = ob.live_first_run;
        let focused = ob.focus_handle.clone();
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }

        if let Some(cursor) = ob.lang_cursor
            && step == Step::Welcome
        {
            let select = match key {
                "enter" | "space" => {
                    window.prevent_default();
                    cx.stop_propagation();
                    self.select_onboarding_language(cursor, window, cx);
                    return;
                }
                "escape" | "tab" => None,
                "up" | "arrowup" => Some(match cursor {
                    LanguagePref::System => LanguagePref::Chinese,
                    LanguagePref::English => LanguagePref::System,
                    LanguagePref::Chinese => LanguagePref::English,
                }),
                "down" | "arrowdown" => Some(match cursor {
                    LanguagePref::System => LanguagePref::English,
                    LanguagePref::English => LanguagePref::Chinese,
                    LanguagePref::Chinese => LanguagePref::System,
                }),
                "home" => Some(LanguagePref::System),
                "end" => Some(LanguagePref::Chinese),
                _ => return,
            };
            if let Some(ob) = self.onboarding.as_mut() {
                ob.lang_cursor = select;
                cx.notify();
            }
            if key != "tab" {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if key == "tab" {
            window.prevent_default();
            cx.stop_propagation();
            if modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            if let Some(focus) = focused
                && !focus.contains_focused(window, cx)
            {
                focus.focus(window, cx);
                window.focus_next(cx);
            }
            return;
        }
        // A focused child will receive its own GPUI keyboard click on key-up.
        if matches!(key, "enter" | "space") && focused.is_some_and(|h| !h.is_focused(window)) {
            return;
        }

        if live_first_run {
            match step {
                Step::Welcome => match key {
                    "enter" => self.advance_live_onboarding_to_agents(cx),
                    "escape" => self.complete_live_onboarding(cx),
                    _ => {}
                },
                Step::Agents => match key {
                    "enter" => self.complete_live_onboarding(cx),
                    "escape" | "backspace" => self.back_live_onboarding_to_welcome(cx),
                    _ => {}
                },
                _ => {}
            }
            return;
        }

        match step {
            Step::Welcome => {
                if key == "enter" {
                    self.start_from_welcome(window, cx);
                }
            }
            Step::Choose => match key {
                "left" | "arrowleft" | "up" | "arrowup" | "1" => {
                    self.select_onboarding_choice(Choice::Account, cx);
                }
                "right" | "arrowright" | "down" | "arrowdown" | "2" => {
                    self.select_onboarding_choice(Choice::SelfHosted, cx);
                }
                "enter" => {
                    self.continue_from_choose(cx);
                }
                "escape" | "backspace" => {
                    self.set_onboarding_step(Step::Welcome, cx);
                }
                _ => {}
            },
            Step::SignIn => match key {
                "enter" => {
                    if sign_in_notice {
                        self.set_onboarding_step(Step::Agents, cx);
                    } else {
                        self.trigger_browser_sign_in_notice(cx);
                    }
                }
                "escape" | "backspace" => {
                    self.set_onboarding_step(Step::Choose, cx);
                }
                _ => {}
            },
            Step::Agents => match key {
                "enter" => {
                    self.begin_finish_onboarding(window, cx);
                }
                "escape" | "backspace" => {
                    let back = if choice == Some(Choice::SelfHosted) {
                        Step::Choose
                    } else {
                        Step::SignIn
                    };
                    self.set_onboarding_step(back, cx);
                }
                _ => {}
            },
        }
    }

    pub(crate) fn scan_commands(&mut self, cx: &mut Context<Self>) {
        let Some(ob) = &mut self.onboarding else {
            return;
        };
        if ob.scanning {
            return;
        }
        ob.scanning = true;
        ob.guide_notice = None;
        let detected = cx.background_executor().spawn(async move {
            std::env::var_os("PATH")
                .map(|p| commands_on_path(&p))
                .unwrap_or_default()
        });
        cx.spawn(async move |view, cx| {
            let agents = detected.await;
            let _ = view.update(cx, |this, cx| {
                if let Some(ob) = &mut this.onboarding {
                    ob.agents = agents;
                    ob.scanning = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ---- Step 1: Welcome

    fn start_from_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ob) = self.onboarding.as_ref() else {
            return;
        };
        if ob.live_first_run {
            self.advance_live_onboarding_to_agents(cx);
            return;
        }
        if self.live.is_some() {
            self.live_settings.onboarding.mark_local_connected();
            self.finish_onboarding(window, cx);
            if self.host.is_none() {
                self.connect_host(window, cx);
            }
        } else {
            self.set_onboarding_step(Step::Choose, cx);
        }
    }

    fn render_welcome_step(&self, width: f32, height: f32, cx: &Context<Self>) -> AnyElement {
        let t = self.theme;
        let local = self.live.is_some();
        let ob = self.onboarding.as_ref();
        let lang_mode = ob.map_or(LanguagePref::System, |o| o.lang_mode);
        let lang_open = ob.is_some_and(|o| o.lang_cursor.is_some());
        let sys_zh = ob.and_then(|o| o.system_zh).unwrap_or(t.zh);

        let body = col()
            .child(div().mb(px(24.)).child(brand_icon(48.0, true, t)))
            .child(title_h1(
                32.0,
                t.tr("Welcome to Kettu", "欢迎使用 Kettu"),
                t,
            ))
            .child(
                div()
                    .max_w(px(390. * t.ui_scale()))
                    .mt(px(11.))
                    .text_size(px(14. * t.ui_scale()))
                    .line_height(relative(1.55))
                    .text_color(t.c("shell-row"))
                    .child(if local {
                        t.tr(
                            "Open a project, chat with your installed coding agents and review changes in one workbench.",
                            "打开项目，使用本机已安装的编码智能体，随时查看文件和代码改动。",
                        )
                    } else { t.tr(
                        "A beautiful home for the coding agents you already use: Claude Code, Codex, OpenCode and Pi, side by side.",
                        "你已经在用的编码智能体的家：Claude Code、Codex、OpenCode 和 Pi 并排在一个窗口里。",
                    ) }),
            )
            .child(
                row()
                    .gap(px(8.))
                    .mt(px(26.))
                    .child(primary_lg_button(
                        "kob-welcome-start",
                        if local { t.tr("Connect to this computer", "连接本机工作台") } else { t.tr("Get started", "开始") },
                        Some("ArrowRight01Icon"),
                        true,
                        ob.and_then(|o| o.welcome_action.as_ref()),
                        t,
                        cx.listener(|this, _, window, cx| {
                            this.start_from_welcome(window, cx);
                        }),
                    )),
            )
            .child(fine_line(
                "SecurityCheckIcon",
                if local { t.tr(
                    "Uses local CLI sign-ins. Sessions are saved in a separate local profile.",
                    "沿用本机命令行登录，会话保存在独立的本机配置中。",
                ) } else { t.tr(
                    "Free and open source. Your work stays on this computer.",
                    "免费、开源，你的工作留在这台电脑上",
                ) },
                t,
            ));

        let foot = div()
            .w(px(220. * t.ui_scale()))
            .max_w_full()
            .child(language_select_trigger(lang_mode, sys_zh, lang_open, t, cx));

        render_split(
            width,
            height,
            None,
            body.into_any_element(),
            foot.into_any_element(),
            |geom| render_fox_stage(geom, t),
            self,
        )
    }

    fn render_language_overlay(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let t = self.theme;
        let ob = self.onboarding.as_ref();
        let lang_mode = ob.map_or(LanguagePref::System, |o| o.lang_mode);
        let cursor = ob.and_then(|o| o.lang_cursor);
        let sys_zh = ob.and_then(|o| o.system_zh).unwrap_or(t.zh);
        let narrow = width <= NARROW_W;
        let menu_left = if narrow {
            ((width - 560.0).max(0.0) * 0.5) + 58.0
        } else {
            58.0
        };

        let sys_label: SharedString = if sys_zh {
            t.tr("System (简体中文)", "跟随系统（简体中文）").into()
        } else {
            t.tr("System (English)", "跟随系统（English）").into()
        };

        let item = |id: &'static str, mode: LanguagePref, lead: AnyElement, label: SharedString| {
            let active = lang_mode == mode;
            test_target(row(), id)
                .id(id)
                .role(gpui::Role::ListBoxOption)
                .aria_label(label.clone())
                .aria_selected(active)
                .w_full()
                .h(px(30. * t.ui_scale()))
                .px(px(9.))
                .gap(px(8.))
                .rounded(px(7.))
                .cursor_pointer()
                .when(cursor == Some(mode), |el| el.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .active(|s| s.bg(t.c("bg-selected")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_onboarding_language(mode, window, cx);
                }))
                .child(lead)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(if active {
                            crate::ui::text_medium(&label)
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(t.c("shell-ink"))
                        .child(label),
                )
                .when(active, |el| {
                    el.child(icon("Tick02Icon", 14.0, t.c("shell-ink")))
                })
        };

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("kob-lang-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(ob) = this.onboarding.as_mut() {
                                ob.lang_cursor = None;
                                ob.needs_focus = true;
                                cx.notify();
                            }
                        }),
                    ),
            )
            .child(crate::ui::motion::enter(
                col()
                    .id("kob-lang-menu")
                    .role(gpui::Role::ListBox)
                    .aria_label(t.tr("Language", "语言"))
                    .occlude()
                    .absolute()
                    .left(px(menu_left))
                    .bottom(px(32. + 34. * t.ui_scale()))
                    .w(px((220. * t.ui_scale())
                        .min(width - menu_left - 48.)
                        .max(1.)))
                    .p(px(4.))
                    .gap(px(2.))
                    .rounded(px(10.))
                    .bg(t.c("bg-surface"))
                    .border(px(0.5))
                    .border_color(t.c("border-default"))
                    .shadow(popover_shadow(t))
                    .child(item(
                        "kob-lang-system",
                        LanguagePref::System,
                        div()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("Globe02Icon", 14.0, t.c("shell-muted")))
                            .into_any_element(),
                        sys_label,
                    ))
                    .child(item(
                        "kob-lang-en",
                        LanguagePref::English,
                        flag_badge(false, t),
                        "English".into(),
                    ))
                    .child(item(
                        "kob-lang-zh",
                        LanguagePref::Chinese,
                        flag_badge(true, t),
                        "简体中文".into(),
                    )),
                "kob-lang-enter",
                (0., 5.),
                180,
                t,
            ))
            .into_any_element()
    }

    // ---- Step 2: Choose

    fn render_choose_step(&self, width: f32, height: f32, cx: &Context<Self>) -> AnyElement {
        let t = self.theme;
        let ob = self.onboarding.as_ref();
        let choice = ob.and_then(|o| o.choice);
        let self_hosted = choice == Some(Choice::SelfHosted);
        let prev_self_hosted = ob.is_some_and(|o| o.prev_scene_self_hosted);
        let choice_seq = ob.map_or(0, |o| o.choice_seq);
        let reduce_motion = t.reduce_motion || cx.reduce_motion();

        let has_band = !cfg!(target_os = "macos");
        let desk_top = if has_band { TITLE_BAR_H + 16.0 } else { 32.0 };
        let card_w = (width - 48.0).clamp(280.0, 745.0);
        let compact_card = card_w <= 600.0;
        let pad_x = if compact_card { 20.0 } else { 33.0 };
        let step_count = if self_hosted { 3 } else { 4 };

        let active_scene = scene_asset(self_hosted, t.dark);
        let prev_scene = scene_asset(prev_self_hosted, t.dark);

        let scene = div()
            .relative()
            .w_full()
            .h(px(204.))
            .flex_none()
            .overflow_hidden()
            .when(!reduce_motion && choice_seq > 0, |el| {
                el.child(choice_picture(prev_scene))
            })
            .child({
                let picture = choice_picture(active_scene);
                if !reduce_motion && choice_seq > 0 {
                    picture
                        .with_animation(
                            ElementId::NamedInteger("kob-scene-fade".into(), choice_seq),
                            Animation::new(Duration::from_millis(450)),
                            |el, delta| el.opacity(bezier(delta, OUT_QUART)),
                        )
                        .into_any_element()
                } else {
                    picture.into_any_element()
                }
            })
            // The card behind the image is opaque. Fade into it over the same
            // 50%–97% interval as the scene's CSS alpha mask.
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.0,
                linear_color_stop(t.c("bg-app").opacity(0.0), 0.50),
                linear_color_stop(t.c("bg-app"), 0.97),
            )));

        let account_opt = render_choice_option(
            "kob-opt-account",
            OptionSpec {
                value: Choice::Account,
                selected: choice == Some(Choice::Account),
                name: t.tr("With a Kettu account", "使用 Kettu 账号"),
                badge: Some(t.tr("Free", "免费")),
                desc: t.tr(
                    "Reach this computer from anywhere.",
                    "在任何地方连回这台电脑",
                ),
                fox_tint: true,
                items: [
                    ("Globe02Icon", t.tr("From any network", "任何网络都能连")),
                    (
                        "Notification01Icon",
                        t.tr("iPhone notifications", "iPhone 上收通知"),
                    ),
                    ("BrowserIcon", t.tr("Kettu on the web", "网页版 Kettu")),
                    ("Link01Icon", t.tr("Share pages by link", "用链接分享页面")),
                ],
                note: (
                    "SquareLock02Icon",
                    t.tr(
                        "End-to-end encrypted, even from Kettu.",
                        "端到端加密，Kettu 也看不到",
                    ),
                ),
            },
            brand_icon(40.0, true, t),
            t,
            cx,
        );

        let local_opt = render_choice_option(
            "kob-opt-local",
            OptionSpec {
                value: Choice::SelfHosted,
                selected: choice == Some(Choice::SelfHosted),
                name: t.tr("Local", "本地"),
                badge: None,
                desc: t.tr(
                    "Nothing goes through Kettu's servers.",
                    "不经过 Kettu 的服务器",
                ),
                fox_tint: false,
                items: [
                    (
                        "Wifi01Icon",
                        t.tr("Same Wi-Fi or Tailscale", "同一 Wi-Fi 或 Tailscale"),
                    ),
                    (
                        "ComputerTerminal01Icon",
                        t.tr("Connect over SSH", "用 SSH 连接"),
                    ),
                    (
                        "CloudIcon",
                        t.tr(
                            "Your own Cloudflare for pages",
                            "页面发布到自己的 Cloudflare",
                        ),
                    ),
                    ("UserCircleIcon", t.tr("No account needed", "不要账号")),
                ],
                note: (
                    "Home01Icon",
                    t.tr(
                        "Everything stays on your own network.",
                        "一切留在你自己的网络里",
                    ),
                ),
            },
            self_hosted_mark(40.0, t),
            t,
            cx,
        );

        let opts = if compact_card {
            col()
                .mt(px(20.))
                .gap(px(11.))
                .child(account_opt)
                .child(local_opt)
                .into_any_element()
        } else {
            row()
                .items_stretch()
                .mt(px(20.))
                .gap(px(11.))
                .child(account_opt)
                .child(local_opt)
                .into_any_element()
        };

        let card = col()
            .w(px(card_w))
            .my_auto()
            .mx_auto()
            .flex_none()
            .overflow_hidden()
            .rounded(px(CHOICE_RADIUS))
            .bg(t.c("bg-app"))
            .shadow(dialog_shadow(t))
            .child(scene)
            .child(
                col()
                    .mt(px(-9.))
                    .px(px(pad_x))
                    .child(div().mb(px(11.)).child(steps_bar(2, step_count, t)))
                    .child(title_h1(
                        27.0,
                        t.tr("How will you use Kettu?", "你想怎么用 Kettu？"),
                        t,
                    ))
                    .child(
                        div()
                            .mt(px(7.))
                            .text_size(px(13.5 * t.ui_scale()))
                            .line_height(relative(1.55))
                            .text_color(t.c("shell-row"))
                            .child(t.tr(
                                "Everything on this computer works either way. You can change this later in Settings.",
                                "两种方式下这台电脑上的功能都一样，以后能在设置里改。",
                            )),
                    )
                    .child(opts),
            )
            .child(
                row()
                    .gap(px(8.))
                    .pt(px(20.))
                    .pb(px(24.))
                    .px(px(pad_x))
                    .child(back_button(
                        "kob-choose-back",
                        t,
                        cx.listener(|this, _, _, cx| {
                            this.set_onboarding_step(Step::Welcome, cx);
                        }),
                    ))
                    .child(div().flex_1())
                    .child(primary_lg_button(
                        "kob-choose-continue",
                        t.tr("Continue", "继续"),
                        None,
                        choice.is_some(),
                        None,
                        t,
                        cx.listener(|this, _, _, cx| {
                            this.continue_from_choose(cx);
                        }),
                    )),
            );

        col()
            .id("kob-desk")
            .w(px(width))
            .h(px(height))
            .overflow_y_scroll()
            .pt(px(desk_top))
            .pb(px(32.))
            .px(px(24.))
            .bg(t.c("bg-sidebar"))
            .child(card)
            .into_any_element()
    }

    // ---- Step 3: Sign in (honest isolated preview UI, never performs OAuth or fakes sign-in)

    fn render_sign_in_step(&self, width: f32, height: f32, cx: &Context<Self>) -> AnyElement {
        let t = self.theme;
        let show_notice = self.onboarding.as_ref().is_some_and(|o| o.sign_in_notice);

        let body = col()
            .child(title_h1(
                32.0,
                t.tr("Sign in to Kettu", "登录 Kettu"),
                t,
            ))
            .child(
                div()
                    .max_w(px(390. * t.ui_scale()))
                    .mt(px(11.))
                    .text_size(px(14. * t.ui_scale()))
                    .line_height(relative(1.55))
                    .text_color(t.c("shell-row"))
                    .child(t.tr(
                        "Use email, GitHub, Google or Apple. It's free.",
                        "用邮箱、GitHub、Google 或 Apple 登录，账号免费。",
                    )),
            )
            .when(show_notice, |el| {
                el.child(warning_notice_card(
                    t.tr(
                        "Account sign-in is disabled in isolated preview",
                        "隔离预览模式下未接入账号登录",
                    ),
                    t.tr(
                        "This native GPUI preview runs on synthetic local data and never opens browser OAuth or modifies saved sign-ins. Continue with Sign in later, or go back and choose Local.",
                        "当前 GPUI 原生预览仅运行在本地隔离数据上，不会启动浏览器 OAuth 或修改已保存的登录状态。请点击“稍后登录”继续，或返回选择“本地”。",
                    ),
                    t,
                ))
            })
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(26.))
                    .child(if show_notice {
                        outline_lg_button(
                            "kob-signin-browser",
                            t.tr("Continue in browser", "在浏览器中继续"),
                            Some("ArrowUpRight01Icon"),
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.trigger_browser_sign_in_notice(cx);
                            }),
                        )
                    } else {
                        primary_lg_button(
                            "kob-signin-browser",
                            t.tr("Continue in browser", "在浏览器中继续"),
                            Some("ArrowUpRight01Icon"),
                            true,
                            None,
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.trigger_browser_sign_in_notice(cx);
                            }),
                        )
                    })
                    .child(if show_notice {
                        primary_lg_button(
                            "kob-signin-later",
                            t.tr("Sign in later", "稍后登录"),
                            Some("ArrowRight01Icon"),
                            true,
                            None,
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.set_onboarding_step(Step::Agents, cx);
                            }),
                        )
                    } else {
                        ghost_lg_button(
                            "kob-signin-later",
                            t.tr("Sign in later", "稍后登录"),
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.set_onboarding_step(Step::Agents, cx);
                            }),
                        )
                    }),
            )
            .when(!show_notice, |el| {
                el.child(fine_line(
                    "InformationCircleIcon",
                    t.tr(
                        "Opens www.kettu.sh in your browser, then brings you back.",
                        "在浏览器里打开 www.kettu.sh，完成后回到这里",
                    ),
                    t,
                ))
            });

        let foot = back_button(
            "kob-signin-back",
            t,
            cx.listener(|this, _, _, cx| {
                this.set_onboarding_step(Step::Choose, cx);
            }),
        );

        render_split(
            width,
            height,
            Some(steps_bar(3, 4, t)),
            body.into_any_element(),
            foot,
            |geom| render_browser_stage(geom, t),
            self,
        )
    }

    // ---- Step 4: Agents

    fn render_agents_step(&self, width: f32, height: f32, cx: &Context<Self>) -> AnyElement {
        let t = self.theme;
        let ob = self.onboarding.as_ref();
        let self_hosted = ob.and_then(|o| o.choice) == Some(Choice::SelfHosted);
        let step_count = if self_hosted { 3 } else { 4 };
        let guide_notice = ob.and_then(|o| o.guide_notice);
        let agents = ob.map_or(&[][..], |ob| ob.agents.as_slice());
        let none = agents.is_empty();

        let body = if ob.is_some_and(|ob| ob.scanning) {
            col().child(title_h1(
                32.,
                t.tr("Looking for agents…", "正在查找智能体…"),
                t,
            ))
        } else if none {
            col()
                .child(title_h1(
                    32.0,
                    t.tr("Add your first agent", "添加第一个智能体"),
                    t,
                ))
                .child(
                    div()
                        .max_w(px(390. * t.ui_scale()))
                        .mt(px(11.))
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(relative(1.55))
                        .text_color(t.c("shell-row"))
                        .child(t.tr(
                            "Install one here, or install it in your terminal and come back to re-detect.",
                            "在这里装一个，或者在终端里装好后回来重新检测。",
                        )),
                )
                .child(self.render_empty_agent_guide(t, cx))
                .when_some(guide_notice, |el, (en, zh)| {
                    el.child(warning_notice_card(
                        t.tr("Isolated preview mode", "隔离预览模式限制"),
                        t.tr(en, zh),
                        t,
                    ))
                })
        } else {
            col()
                .child(title_h1(
                    32.0,
                    t.tr("Agents on this computer", "这台电脑上的智能体"),
                    t,
                ))
                .child(
                    div()
                        .max_w(px(390. * t.ui_scale()))
                        .mt(px(11.))
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(relative(1.55))
                        .text_color(t.c("shell-row"))
                        .child(t.tr(
                            "Kettu found these commands on your PATH. The preview does not run them or access your sign-ins.",
                            "Kettu 在 PATH 里找到了这些命令。预览版不会运行它们或读取登录状态。",
                        )),
                )
                .child(
                    col()
                        .mt(px(24.))
                        .p(px(5.))
                        .rounded(px(13.))
                        .bg(t.c("bg-surface"))
                        .border(px(0.5))
                        .border_color(t.c("border-subtle"))
                        .shadow(card_shadow(t))
                        .children(agents.iter().map(|agent| render_agent_row(*agent, t))),
                )
                .child(fine_line(
                    "CheckmarkCircle02Icon",
                    t.tr(
                        "Add or remove agents any time in Settings › Agents.",
                        "在设置 › 智能体里随时添加或移除",
                    ),
                    t,
                ))
                .child(self.render_onboarding_star_card(t, cx))
        };

        let back_step = if self_hosted {
            Step::Choose
        } else {
            Step::SignIn
        };

        let foot = row()
            .w_full()
            .gap(px(8.))
            .child(back_button(
                "kob-agents-back",
                t,
                cx.listener(move |this, _, _, cx| {
                    this.set_onboarding_step(back_step, cx);
                }),
            ))
            .child(div().flex_1())
            .when(none, |el| {
                el.child(outline_lg_button(
                    "kob-agents-skip",
                    t.tr("Skip for now", "先跳过"),
                    None,
                    t,
                    cx.listener(|this, _, window, cx| {
                        this.begin_finish_onboarding(window, cx);
                    }),
                ))
            })
            .child(primary_lg_button(
                "kob-agents-finish",
                t.tr("Start using Kettu", "开始使用 Kettu"),
                Some("ArrowRight01Icon"),
                !none,
                None,
                t,
                cx.listener(|this, _, window, cx| {
                    this.begin_finish_onboarding(window, cx);
                }),
            ));

        let stage_kinds: Vec<AgentKind> = agents.to_vec();
        render_split(
            width,
            height,
            Some(steps_bar(step_count, step_count, t)),
            body.into_any_element(),
            foot.into_any_element(),
            move |geom| {
                if none {
                    render_no_agents_stage(geom, t)
                } else {
                    render_agents_stage(geom, &stage_kinds, t)
                }
            },
            self,
        )
    }

    fn render_onboarding_star_card(&self, t: Theme, cx: &Context<Self>) -> AnyElement {
        row()
            .mt(px(12.))
            .pt(px(10.))
            .pb(px(10.))
            .pl(px(14.))
            .pr(px(12.))
            .gap(px(11.))
            .rounded(px(13.))
            .bg(t.c("bg-surface"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .shadow(card_shadow(t))
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .bg(t.c("bg-app"))
                    .border(px(0.5))
                    .border_color(t.c("border-default"))
                    .child(icon("GithubIcon", 18.0, t.c("shell-ink"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("shell-ink"))
                            .truncate()
                            .child(t.tr("Kettu is free and open source", "Kettu 免费开源")),
                    )
                    .child(
                        div()
                            .text_size(px(12. * t.ui_scale()))
                            .text_color(t.c("shell-muted"))
                            .truncate()
                            .child(t.tr(
                                "A star on GitHub helps others find it.",
                                "在 GitHub 上点一颗 Star，能帮更多人找到它。",
                            )),
                    ),
            )
            .child(
                setup_action("kob-star-btn", "Star", t)
                    .flex_none()
                    .h(px(28. * t.ui_scale()))
                    .px(px(10.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border(px(0.5))
                    .border_color(t.c("border-default"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-subtle")).border_color(t.c("border-strong")))
                    .active(|s| s.bg(t.c("bg-selected")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let msg = this.theme.tr(
                            "Isolated preview mode: external browser and GitHub CLI actions are disabled (github.com/Ariember/Kettu).",
                            "隔离预览模式：不启动外部浏览器或 GitHub CLI 操作（github.com/Ariember/Kettu）。",
                        );
                        this.notice(msg, cx);
                    }))
                    .child(icon("StarIcon", 13.5, t.c("text-primary")))
                    .child(
                        div()
                            .text_size(px(12.5 * t.ui_scale()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child("Star"),
                    )
                    .child(icon("ArrowUpRight01Icon", 11.0, t.c("shell-faint"))),
            )
            .into_any_element()
    }

    fn render_empty_agent_guide(&self, t: Theme, cx: &Context<Self>) -> AnyElement {
        let items: [(AgentKind, &str, &str); 4] = [
            (
                AgentKind::Claude,
                "Anthropic's terminal coding agent",
                "Anthropic 的终端编码智能体",
            ),
            (
                AgentKind::Codex,
                "OpenAI's local coding agent",
                "OpenAI 的本地编码智能体",
            ),
            (
                AgentKind::OpenCode,
                "Open-source terminal coding agent",
                "开源终端编码智能体",
            ),
            (
                AgentKind::Pi,
                "Minimalist programmable coding harness",
                "轻量可编程编码智能体",
            ),
        ];

        col()
            .mt(px(24.))
            .rounded(px(13.))
            .bg(t.c("bg-surface"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .shadow(card_shadow(t))
            .child(
                col()
                    .p(px(5.))
                    .children(items.into_iter().enumerate().map(|(idx, (kind, en, zh))| {
                        row()
                            .gap(px(11.))
                            .py(px(8.))
                            .px(px(9.))
                            .rounded(px(9.))
                            .child(
                                div()
                                    .size(px(32.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(9.))
                                    .bg(t.c("bg-app"))
                                    .border(px(0.5))
                                    .border_color(t.c("border-default"))
                                    .child(render_agent_mark(kind, 16.0, 0.0, t)),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(t.ui))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(kind.display_name()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12. * t.ui_scale()))
                                            .text_color(t.c("shell-muted"))
                                            .truncate()
                                            .child(t.tr(en, zh)),
                                    ),
                            )
                            .child(
                                setup_action(ElementId::NamedInteger("kob-guide-install".into(), idx as u64), t.tr("Install", "安装"), t)
                                    .h(px(24. * t.ui_scale()))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .bg(t.c("bg-surface"))
                                    .border(px(0.5))
                                    .border_color(t.c("border-default"))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-subtle")).border_color(t.c("border-strong")))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_isolated_guide_notice(
                                            "CLI package installation is disabled in isolated preview mode; use Skip for now to inspect the workbench.",
                                            "隔离预览模式下禁止执行 CLI 安装命令；请点击“先跳过”进入工作台预览。",
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12. * t.ui_scale()))
                                            .font_weight(crate::ui::ui_medium(t))
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr("Install", "安装")),
                                    ),
                            )
                    })),
            )
            .child(
                row()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        setup_action("kob-guide-redetect", t.tr("Re-detect", "重新检测"), t)
                            .h(px(28. * t.ui_scale()))
                            .px(px(9.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scan_commands(cx);
                            }))
                            .child(icon("RefreshIcon", 13.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.5 * t.ui_scale()))
                                    .font_weight(crate::ui::ui_medium(t))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Re-detect", "重新检测")),
                            ),
                    )
                    .child(
                        setup_action("kob-guide-add", t.tr("Add agent", "添加智能体"), t)
                            .h(px(28. * t.ui_scale()))
                            .px(px(9.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_isolated_guide_notice(
                                    "Custom agent registration is unavailable before finishing onboarding in isolated mode.",
                                    "隔离预览模式下暂不写入自定义智能体配置，可先跳过进入工作台查看。",
                                    cx,
                                );
                            }))
                            .child(icon("PlusSignIcon", 13.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.5 * t.ui_scale()))
                                    .font_weight(crate::ui::ui_medium(t))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Add agent", "添加智能体")),
                            ),
                    ),
            )
            .into_any_element()
    }
}

// ---- Split layout & shared UI controls

fn render_split(
    width: f32,
    height: f32,
    head: Option<AnyElement>,
    body: AnyElement,
    foot: AnyElement,
    stage: impl FnOnce(BoardGeom) -> AnyElement,
    app: &Workbench,
) -> AnyElement {
    let t = app.theme;
    let exit = app
        .onboarding
        .as_ref()
        .and_then(|o| o.leaving)
        .map_or(ExitFrame::at(0.), |start| {
            ExitFrame::at(start.elapsed().as_secs_f32() * 1000.)
        });
    let narrow = width <= NARROW_W;
    let has_band = !cfg!(target_os = "macos");
    let left_w = if narrow {
        width
    } else {
        500.0_f32.max(380. * t.ui_scale())
    };

    let wrap_slot = |el: gpui::Div| {
        if narrow {
            el.w_full().max_w(px(560.)).mx_auto()
        } else {
            el.w_full()
        }
    };

    let left_col = col()
        .opacity(exit.left_opacity)
        .w(px(left_w))
        .h(px(height))
        .min_h_0()
        .overflow_hidden()
        .pt(px(58.))
        .pb(px(26.))
        .child(
            wrap_slot(
                div()
                    .flex_none()
                    .min_h(px(18. * t.ui_scale()))
                    .mb(px(12.))
                    .pl(px(58.))
                    .pr(px(48.)),
            )
            .when_some(head, |el, h| el.child(h)),
        )
        .child(
            col()
                .id("kob-body-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    wrap_slot(
                        col()
                            .flex_none()
                            .min_w_0()
                            .my_auto()
                            .pt(px(12.))
                            .pb(px(8.))
                            .pl(px(58.))
                            .pr(px(48.)),
                    )
                    .child(body),
                ),
        )
        .child(
            wrap_slot(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .min_h(px(14. + 36. * t.ui_scale()))
                    .pt(px(14.))
                    .pl(px(58.))
                    .pr(px(48.)),
            )
            .child(foot),
        );

    let left_col = Translate {
        offset: point(px(exit.left_offset), px(0.)),
        child: left_col.into_any_element(),
    };
    if narrow {
        return left_col.into_any_element();
    }

    let stage_top = if has_band { TITLE_BAR_H } else { 11.0 };
    let stage_w = (width - left_w - 11.0).max(160.0);
    let stage_h = (height - stage_top - 11.0).max(160.0);
    let geom = BoardGeom::fit(stage_w, stage_h);

    div()
        .flex()
        .w(px(width))
        .h(px(height))
        .child(left_col)
        .child(render_stage_shell(
            stage_w,
            stage_h,
            stage_top,
            stage(geom),
            t,
            exit.stage_opacity,
        ))
        .into_any_element()
}

fn render_stage_shell(
    stage_w: f32,
    stage_h: f32,
    stage_top: f32,
    content: AnyElement,
    t: Theme,
    opacity: f32,
) -> AnyElement {
    let stars: [(f32, f32, f32); 6] = [
        (0.12, 0.18, 2.4),
        (0.28, 0.09, 2.0),
        (0.47, 0.22, 2.8),
        (0.63, 0.12, 2.0),
        (0.81, 0.26, 2.4),
        (0.91, 0.08, 2.0),
    ];

    div()
        .relative()
        .opacity(opacity)
        .w(px(stage_w))
        .h(px(stage_h))
        .mt(px(stage_top))
        .mr(px(11.))
        .mb(px(11.))
        .overflow_hidden()
        .rounded(px(16.))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(t.c("onboarding-sky-top"), 0.0),
            linear_color_stop(t.c("onboarding-sky-mid"), 1.0),
        ))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(stage_h * 0.45))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(t.c("onboarding-sky-mid").opacity(0.0), 0.0),
                    linear_color_stop(t.c("onboarding-sky-low"), 1.0),
                )),
        )
        .children(stars.into_iter().map(|(rx, ry, sz)| {
            div()
                .absolute()
                .left(px(stage_w * rx))
                .top(px(stage_h * ry))
                .size(px(sz))
                .rounded_full()
                .bg(t.c("onboarding-star"))
        }))
        .child(content)
        .child(render_stage_corner_mask(16.0, t))
        .into_any_element()
}

fn render_stage_corner_mask(radius: f32, t: Theme) -> AnyElement {
    let outside = t.c("bg-app");
    let border = t.c("border-subtle");
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let x0 = bounds.origin.x.as_f32();
            let y0 = bounds.origin.y.as_f32();
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            let x1 = x0 + w;
            let y1 = y0 + h;
            let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
            let k = 0.552_284_8 * r;
            let bleed = 1.5;
            let pt = |x: f32, y: f32| point(px(x), px(y));

            let mut corners = PathBuilder::fill();
            // Top-left spandrel
            corners.move_to(pt(x0 - bleed, y0 - bleed));
            corners.line_to(pt(x0 - bleed, y0 + r));
            corners.line_to(pt(x0, y0 + r));
            corners.cubic_bezier_to(pt(x0 + r, y0), pt(x0, y0 + r - k), pt(x0 + r - k, y0));
            corners.line_to(pt(x0 + r, y0 - bleed));
            corners.close();

            // Top-right spandrel
            corners.move_to(pt(x1 + bleed, y0 - bleed));
            corners.line_to(pt(x1 - r, y0 - bleed));
            corners.line_to(pt(x1 - r, y0));
            corners.cubic_bezier_to(pt(x1, y0 + r), pt(x1 - r + k, y0), pt(x1, y0 + r - k));
            corners.line_to(pt(x1 + bleed, y0 + r));
            corners.close();

            // Bottom-right spandrel
            corners.move_to(pt(x1 + bleed, y1 + bleed));
            corners.line_to(pt(x1 + bleed, y1 - r));
            corners.line_to(pt(x1, y1 - r));
            corners.cubic_bezier_to(pt(x1 - r, y1), pt(x1, y1 - r + k), pt(x1 - r + k, y1));
            corners.line_to(pt(x1 - r, y1 + bleed));
            corners.close();

            // Bottom-left spandrel
            corners.move_to(pt(x0 - bleed, y1 + bleed));
            corners.line_to(pt(x0 + r, y1 + bleed));
            corners.line_to(pt(x0 + r, y1));
            corners.cubic_bezier_to(pt(x0, y1 - r), pt(x0 + r - k, y1), pt(x0, y1 - r + k));
            corners.line_to(pt(x0 - bleed, y1 - r));
            corners.close();

            if let Ok(path) = corners.build() {
                window.paint_path(path, outside);
            }

            let mut rim = PathBuilder::stroke(px(0.5));
            append_centered_rounded_rect(
                &mut rim,
                (w - 0.5).max(1.0),
                (h - 0.5).max(1.0),
                (r - 0.25).max(0.0),
            );
            rim.translate(bounds.center());
            if let Ok(path) = rim.build() {
                window.paint_path(path, border);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

static GREETING_FONT: OnceLock<Font> = OnceLock::new();

fn init_greeting_font(cx: &App) {
    let _ = GREETING_FONT.get_or_init(|| {
        let names = cx.text_system().all_font_names();
        let primary = names
            .iter()
            .find(|n| n.eq_ignore_ascii_case("Source Serif 4"))
            .or_else(|| {
                names
                    .iter()
                    .find(|n| n.to_ascii_lowercase().starts_with("source serif 4"))
            })
            .cloned()
            .unwrap_or_else(|| "Source Serif 4".to_owned());

        // Prefer the renderer's greeting faces. DirectWrite needs a single
        // verified family here to avoid overlapping AddMapping ranges.
        let cjk_candidates = [
            "Noto Serif CJK SC",
            "Source Han Serif SC",
            "Songti SC",
            "STSong",
            "华文宋体",
            "Noto Serif SC",
            "Microsoft YaHei",
            "微软雅黑",
            "SimSun",
            "宋体",
            "NSimSun",
            "新宋体",
        ];
        let chosen_cjk = cjk_candidates
            .into_iter()
            .find_map(|cand| names.iter().find(|n| n.eq_ignore_ascii_case(cand)).cloned())
            .unwrap_or_else(|| "SimSun".to_owned());

        let mut f = gpui::font(primary);
        f.weight = FontWeight::NORMAL;
        f.fallbacks = Some(FontFallbacks::from_fonts(vec![chosen_cjk]));
        f
    });
}

fn greeting_font() -> Font {
    GREETING_FONT.get().cloned().unwrap_or_else(|| {
        let mut f = gpui::font("Source Serif 4");
        f.weight = FontWeight::NORMAL;
        f.fallbacks = Some(FontFallbacks::from_fonts(vec!["SimSun".to_owned()]));
        f
    })
}

fn title_h1(size_px: f32, text: &'static str, t: Theme) -> gpui::Div {
    div()
        .font(greeting_font())
        .text_size(px(size_px * t.ui_scale()))
        .line_height(relative(1.12))
        .text_color(t.c("shell-ink"))
        .child(text)
}

fn steps_bar(at: usize, count: usize, t: Theme) -> AnyElement {
    let label: SharedString = if t.zh {
        format!("第 {at} 步，共 {count} 步").into()
    } else {
        format!("{at} of {count}").into()
    };

    row()
        .h(px(18. * t.ui_scale()))
        .gap(px(6.))
        .children((0..count).map(|idx| {
            let n = idx + 1;
            let (w, color) = if n < at {
                (18.0, t.c("shell-ink").opacity(0.34))
            } else if n == at {
                (29.0, t.c("control-on"))
            } else {
                (18.0, t.c("border-default"))
            };
            div().w(px(w)).h(px(4.)).rounded(px(2.)).bg(color)
        }))
        .child(
            div()
                .ml(px(8.))
                .text_size(px(12. * t.ui_scale()))
                .font_weight(crate::ui::text_medium(&label))
                .text_color(t.c("shell-faint"))
                .child(label),
        )
        .into_any_element()
}

fn fine_line(icon_name: &'static str, text: &'static str, t: Theme) -> gpui::Div {
    row()
        .gap(px(7.))
        .mt(px(14.))
        .text_size(px(12. * t.ui_scale()))
        .text_color(t.c("shell-muted"))
        .child(icon(icon_name, 13.0, t.c("shell-muted")))
        .child(div().min_w_0().child(text))
}

fn warning_notice_card(title: &'static str, body: &'static str, t: Theme) -> gpui::Div {
    row()
        .items_start()
        .gap(px(11.))
        .mt(px(24.))
        .py(px(13.))
        .px(px(15.))
        .rounded(px(13.))
        .bg(t.c("warning-tint"))
        .border(px(0.5))
        .border_color(t.c("warning").opacity(0.3))
        .child(
            div()
                .mt(px(2.))
                .flex_none()
                .child(icon("Alert02Icon", 16.0, t.c("warning"))),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(13.5 * t.ui_scale()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .child(
                    div()
                        .mt(px(3.))
                        .text_size(px(12.5 * t.ui_scale()))
                        .line_height(relative(1.5))
                        .text_color(t.c("shell-row"))
                        .child(body),
                ),
        )
}

fn focus_ring(t: Theme) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color")).spread_radius(px(2.))]
}

fn setup_action(
    id: impl Into<ElementId>,
    label: &'static str,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(focus_ring(t)))
}

fn primary_lg_button(
    id: &'static str,
    label: &'static str,
    trailing_icon: Option<&'static str>,
    enabled: bool,
    focus: Option<&FocusHandle>,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let fg = t.c("primary-foreground");
    let pad_r = if trailing_icon.is_some() { 8.5 } else { 11.0 };
    let btn = test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(px(36. * t.ui_scale()))
        .pl(px(11.))
        .pr(px(pad_r))
        .gap(px(6.))
        .rounded(px(9.6))
        .bg(t.c("primary-from"))
        .text_size(px(t.ui))
        .font_weight(crate::ui::text_medium(label))
        .text_color(fg)
        .child(label)
        .when_some(trailing_icon, |el, ic| el.child(icon(ic, 14.0, fg)));

    if enabled {
        btn.cursor_pointer()
            .focusable()
            .when_some(focus, |btn, handle| btn.track_focus(handle))
            .tab_stop(true)
            .focus_visible(|s| s.shadow(focus_ring(t)))
            .hover(|s| s.bg(t.c("primary-hover-from")))
            .active(|s| s.bg(t.c("primary-hover-from")).opacity(0.88))
            .on_click(on_click)
            .into_any_element()
    } else {
        btn.opacity(0.4).cursor_default().into_any_element()
    }
}

fn outline_lg_button(
    id: &'static str,
    label: &'static str,
    trailing_icon: Option<&'static str>,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let fg = t.c("text-primary");
    test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(focus_ring(t)))
        .h(px(36. * t.ui_scale()))
        .px(px(13.))
        .gap(px(6.))
        .rounded(px(9.6))
        .bg(t.c("bg-surface"))
        .border(px(0.5))
        .border_color(t.c("border-default"))
        .text_size(px(t.ui))
        .font_weight(crate::ui::text_medium(label))
        .text_color(fg)
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-subtle")).border_color(t.c("border-strong")))
        .active(|s| s.bg(t.c("bg-selected")))
        .on_click(on_click)
        .child(label)
        .when_some(trailing_icon, |el, ic| el.child(icon(ic, 14.0, fg)))
        .into_any_element()
}

fn ghost_lg_button(
    id: &'static str,
    label: &'static str,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(focus_ring(t)))
        .h(px(36. * t.ui_scale()))
        .px(px(12.))
        .gap(px(6.))
        .rounded(px(9.6))
        .text_size(px(t.ui))
        .font_weight(crate::ui::text_medium(label))
        .text_color(t.c("text-secondary"))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .active(|s| s.bg(t.c("bg-selected")))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

fn back_button(
    id: &'static str,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(t.tr("Back", "返回"))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(focus_ring(t)))
        .h(px(32. * t.ui_scale()))
        .pl(px(10.))
        .pr(px(12.))
        .gap(px(6.))
        .rounded(px(9.6))
        .text_size(px(t.ui))
        .font_weight(crate::ui::ui_medium(t))
        .text_color(t.c("text-secondary"))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .active(|s| s.bg(t.c("bg-selected")))
        .on_click(on_click)
        .child(icon("ArrowLeft01Icon", 14.0, t.c("text-secondary")))
        .child(t.tr("Back", "返回"))
        .into_any_element()
}

fn language_select_trigger(
    mode: LanguagePref,
    sys_zh: bool,
    open: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> AnyElement {
    let (lead, label): (AnyElement, SharedString) = match mode {
        LanguagePref::System => {
            let text = if sys_zh {
                t.tr("System (简体中文)", "跟随系统（简体中文）")
            } else {
                t.tr("System (English)", "跟随系统（English）")
            };
            (
                div()
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        "Globe02Icon",
                        14.0,
                        if t.dark {
                            t.c("shell-faint")
                        } else {
                            t.c("border-strong")
                        },
                    ))
                    .into_any_element(),
                text.into(),
            )
        }
        LanguagePref::English => (flag_badge(false, t), "English".into()),
        LanguagePref::Chinese => (flag_badge(true, t), "简体中文".into()),
    };

    test_target(row(), "kob-lang-trigger")
        .id("kob-lang-trigger")
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_expanded(open)
        .w_full()
        .h(px(32. * t.ui_scale()))
        .px(px(10.))
        .gap(px(8.))
        .rounded(px(8.))
        .bg(if t.dark {
            t.c("bg-surface")
        } else {
            t.c("bg-app")
        })
        .when(t.dark && !open, |el| {
            el.border(px(0.5)).border_color(t.c("border-subtle"))
        })
        .when(open, |el| {
            el.border(px(0.5)).border_color(t.c("shell-line-strong"))
        })
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(focus_ring(t)))
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if !open
                && matches!(event.keystroke.key.as_str(), "down" | "up" | "f4")
                && !crate::keys::is_ime_preedit(&event.keystroke)
            {
                if let Some(ob) = this.onboarding.as_mut() {
                    ob.lang_cursor = Some(ob.lang_mode);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        }))
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(ob) = this.onboarding.as_mut() {
                ob.lang_cursor = ob.lang_cursor.is_none().then_some(ob.lang_mode);
                cx.notify();
            }
        }))
        .child(lead)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink"))
                .child(label),
        )
        .child(icon("ArrowDown01Icon", 14.0, t.c("shell-row")))
        .into_any_element()
}

fn flag_badge(cn: bool, t: Theme) -> AnyElement {
    if cn {
        div()
            .w(px(16.))
            .h(px(11.))
            .flex_none()
            .relative()
            .overflow_hidden()
            .rounded(px(2.))
            .bg(t.c("tile-pdf"))
            .border(px(0.5))
            .border_color(t.c("border-default"))
            .child(
                div()
                    .absolute()
                    .left(px(2.5))
                    .top(px(2.5))
                    .size(px(3.5))
                    .rounded_full()
                    .bg(t.c("brand-antigravity-yellow")),
            )
            .child(
                div()
                    .absolute()
                    .left(px(7.))
                    .top(px(1.5))
                    .size(px(1.6))
                    .rounded_full()
                    .bg(t.c("brand-antigravity-yellow")),
            )
            .child(
                div()
                    .absolute()
                    .left(px(7.8))
                    .top(px(3.8))
                    .size(px(1.6))
                    .rounded_full()
                    .bg(t.c("brand-antigravity-yellow")),
            )
            .into_any_element()
    } else {
        div()
            .w(px(16.))
            .h(px(11.))
            .flex_none()
            .relative()
            .overflow_hidden()
            .rounded(px(2.))
            .bg(t.c("on-fill"))
            .border(px(0.5))
            .border_color(t.c("border-default"))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(0.))
                    .h(px(2.2))
                    .bg(t.c("tile-pdf")),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(4.4))
                    .h(px(2.2))
                    .bg(t.c("tile-pdf")),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.2))
                    .bg(t.c("tile-pdf")),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(7.5))
                    .h(px(6.6))
                    .bg(t.c("project-icon-blue")),
            )
            .into_any_element()
    }
}

pub(crate) fn brand_icon(size: f32, drop: bool, t: Theme) -> AnyElement {
    // Match kettu-icon.svg's optical squircle inset inside its square box.
    let inner = (size * 0.91).round().max(12.0);
    let radius = inner * 0.235;
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(drop, |el| {
            el.child(div().size(px(inner)).rounded(px(radius)).shadow(vec![
                        BoxShadow::new(
                            px(0.),
                            px(size * 0.125),
                            t.c("onboarding-picture-shadow"),
                        )
                        .blur_radius(px(size * 0.21))
                        .spread_radius(px(-size * 0.03)),
                    ]))
        })
        .child(
            img("kettu-apple-touch-icon.png")
                .when(drop, |el| el.absolute())
                .size(px(inner))
                .rounded(px(radius))
                .object_fit(ObjectFit::Cover),
        )
        .into_any_element()
}

fn self_hosted_mark(size: f32, t: Theme) -> AnyElement {
    let tile = (size * 0.94).round();
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(tile))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(tile * 0.23))
                .bg(t.c("onboarding-snow-tint"))
                .border(px(0.5))
                .border_color(t.c("onboarding-snow-line"))
                .child(icon(
                    "ServerStack02Icon",
                    (size * 0.5).round(),
                    t.c("onboarding-snow-ink"),
                )),
        )
        .into_any_element()
}

fn render_choice_option(
    id: &'static str,
    spec: OptionSpec<'_>,
    hero: AnyElement,
    t: Theme,
    cx: &Context<Workbench>,
) -> AnyElement {
    let value = spec.value;
    let selected = spec.selected;
    let (gt_ink, gt_tint, gt_line) = if spec.fox_tint {
        (
            t.c("onboarding-fox-ink"),
            t.c("onboarding-fox-tint"),
            t.c("onboarding-fox-line"),
        )
    } else {
        (
            t.c("onboarding-snow-ink"),
            t.c("onboarding-snow-tint"),
            t.c("onboarding-snow-line"),
        )
    };

    let dot = if selected {
        div()
            .absolute()
            .top(px(14.))
            .right(px(14.))
            .size(px(16.))
            .rounded_full()
            .bg(t.c("control-on"))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded_full().bg(t.c("bg-surface")))
    } else {
        div()
            .absolute()
            .top(px(14.))
            .right(px(14.))
            .size(px(16.))
            .rounded_full()
            .bg(t.c("bg-surface"))
            .border(px(1.5))
            .border_color(t.c("border-strong"))
    };

    test_target(col(), id)
        .id(id)
        .role(gpui::Role::RadioButton)
        .aria_label(spec.name.to_owned())
        .aria_toggled(selected.into())
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(focus_ring(t)))
        .relative()
        .flex_1()
        .min_w_0()
        .pt(px(14.))
        .pb(px(13.))
        .px(px(15.))
        .rounded(px(13.))
        .bg(t.c("bg-surface"))
        .cursor_pointer()
        .map(|el| {
            if selected {
                el.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("control-on")).spread_radius(px(1.5)),
                    BoxShadow::new(px(0.), px(6.), t.c("control-on").opacity(0.24))
                        .blur_radius(px(18.))
                        .spread_radius(px(-8.)),
                ])
            } else {
                el.shadow(card_shadow(t))
                    .hover(|s| s.shadow(float_shadow(t)))
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_onboarding_choice(value, cx);
        }))
        .child(dot)
        .when(selected, |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(11.5))
                    .bg(t.c("control-on").opacity(0.035)),
            )
        })
        .child(
            row()
                .items_start()
                .gap(px(11.))
                .pr(px(26.))
                .child(hero)
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(7.))
                                .child(
                                    div()
                                        .text_size(px(14. * t.ui_scale()))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("shell-ink"))
                                        .child(spec.name.to_owned()),
                                )
                                .when_some(spec.badge, |el, b| {
                                    el.child(
                                        row()
                                            .h(px(18.))
                                            .px(px(7.))
                                            .rounded(px(6.))
                                            .bg(t.c("control-on").opacity(if t.dark {
                                                0.11
                                            } else {
                                                0.07
                                            }))
                                            .text_size(px(11. * t.ui_scale()))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("control-on"))
                                            .child(b.to_owned()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .mt(px(1.))
                                .text_size(px(12.5 * t.ui_scale()))
                                .text_color(t.c("shell-muted"))
                                .child(spec.desc.to_owned()),
                        ),
                ),
        )
        .child(
            col()
                .gap(px(8.))
                .my(px(14.))
                .children(spec.items.into_iter().map(|(ic, label)| {
                    row()
                        .gap(px(10.))
                        .min_w_0()
                        .child(
                            div()
                                .size(px(24.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.))
                                .bg(gt_tint)
                                .border(px(0.5))
                                .border_color(gt_line)
                                .child(icon(ic, 14.0, gt_ink)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-row"))
                                .child(label.to_owned()),
                        )
                })),
        )
        .child(
            row()
                .gap(px(7.))
                .mt_auto()
                .pt(px(10.))
                .border_t(px(0.5))
                .border_color(t.c("border-default"))
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("shell-muted"))
                .child(icon(spec.note.0, 13.0, t.c("shell-muted")))
                .child(div().min_w_0().truncate().child(spec.note.1.to_owned())),
        )
        .into_any_element()
}

fn render_agent_row(agent: AgentKind, t: Theme) -> gpui::Div {
    let subtitle = agent.protocol_hint(t);
    row()
        .gap(px(11.))
        .py(px(8.))
        .px(px(9.))
        .rounded(px(9.))
        .child(
            div()
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .bg(t.c("bg-app"))
                .border(px(0.5))
                .border_color(t.c("border-default"))
                .child(render_agent_mark(agent, 16.0, 0.0, t)),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(agent.display_name()),
                )
                .child(
                    div()
                        .text_size(px(12. * t.ui_scale()))
                        .text_color(t.c("shell-muted"))
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            row()
                .flex_none()
                .gap(px(6.))
                .text_size(px(12. * t.ui_scale()))
                .font_weight(crate::ui::ui_medium(t))
                .text_color(t.c("thread-done"))
                .child(icon("CheckmarkCircle02Icon", 14.0, t.c("thread-done")))
                .child(t.tr("Detected", "已检测到")),
        )
}

fn choice_picture_bounds(
    scene: Bounds<Pixels>,
    source: gpui::Size<gpui::DevicePixels>,
) -> Bounds<Pixels> {
    // ObjectFit::Cover centers on both axes. CSS object-position: 50% 60%
    // places 60% of the vertical overflow above the visible scene.
    let mut image = ObjectFit::Cover.get_bounds(scene, source);
    image.origin.y = scene.origin.y + (scene.size.height - image.size.height) * 0.60;
    image
}

fn choice_picture(asset: &'static str) -> gpui::Div {
    let resource = gpui::Resource::Embedded(asset.into());
    div().absolute().inset_0().child(
        canvas(
            move |_, window, cx| window.use_asset::<gpui::ImgResourceLoader>(&resource, cx),
            move |bounds, image, window, _| {
                let Some(result) = image else { return };
                let image = match result {
                    Ok(image) if image.frame_count() > 0 => image,
                    Ok(_) => {
                        eprintln!("Empty onboarding scene: {asset}");
                        return;
                    }
                    Err(error) => {
                        eprintln!("Cannot load onboarding scene {asset}: {error}");
                        return;
                    }
                };
                let picture = choice_picture_bounds(bounds, image.size(0));
                let corners = gpui::Corners {
                    top_left: px(CHOICE_RADIUS),
                    top_right: px(CHOICE_RADIUS),
                    ..Default::default()
                };
                if let Err(error) = window.paint_image(bounds, picture, corners, image, 0, false) {
                    eprintln!("Cannot paint onboarding scene: {error}");
                }
            },
        )
        .size_full(),
    )
}

fn scene_asset(self_hosted: bool, dark: bool) -> &'static str {
    match (self_hosted, dark) {
        (false, false) => "onboarding/scene-account-day.webp",
        (false, true) => "onboarding/scene-account-night.webp",
        (true, false) => "onboarding/scene-self-hosted-day.webp",
        (true, true) => "onboarding/scene-self-hosted-night.webp",
    }
}

fn drift_asset(dark: bool) -> &'static str {
    if dark {
        "onboarding/snow-drift-night.webp"
    } else {
        "onboarding/snow-drift-day.webp"
    }
}

// ---- Stage illustrations on the scaled 720 x 776 board

fn render_fox_stage(g: BoardGeom, t: Theme) -> AnyElement {
    let chips: [(AgentKind, f32, f32, f32); 6] = [
        (AgentKind::Claude, 92.0, 150.0, -8.0),
        (AgentKind::Gemini, 226.0, 62.0, 6.0),
        (AgentKind::Copilot, 632.0, 88.0, -5.0),
        (AgentKind::Codex, 584.0, 268.0, 7.0),
        (AgentKind::OpenCode, 66.0, 392.0, 5.0),
        (AgentKind::Pi, 600.0, 452.0, -6.0),
    ];

    div()
        .absolute()
        .inset_0()
        .child(render_snow_drift(g, t.dark))
        .child(render_stage_fox(
            "onboarding/fox-waving.webp",
            406.0,
            460.0,
            360.0,
            g,
            t,
        ))
        .child(
            div()
                .absolute()
                .left(g.x(424.0))
                .top(g.y(176.0))
                .py(g.s(10.0))
                .px(g.s(14.0))
                .rounded_tl(g.s(16.0))
                .rounded_tr(g.s(16.0))
                .rounded_br(g.s(16.0))
                .rounded_bl(g.s(4.0))
                .bg(t.c("bg-surface"))
                .shadow(float_shadow(t))
                .whitespace_nowrap()
                .text_size(g.s(14.0))
                .font_weight(crate::ui::ui_medium(t))
                .text_color(t.c("shell-ink"))
                .child(t.tr("Hi, I'm Kettu", "你好，我是 Kettu")),
        )
        .children(
            chips
                .into_iter()
                .map(|(kind, left, top, turn)| render_floating_chip(kind, left, top, turn, g, t)),
        )
        .into_any_element()
}

fn render_no_agents_stage(g: BoardGeom, t: Theme) -> AnyElement {
    let chips: [(AgentKind, f32, f32, f32); 4] = [
        (AgentKind::Claude, 430.0, 300.0, -6.0),
        (AgentKind::Codex, 540.0, 250.0, 6.0),
        (AgentKind::OpenCode, 596.0, 352.0, -4.0),
        (AgentKind::Pi, 486.0, 398.0, 8.0),
    ];

    div()
        .absolute()
        .inset_0()
        .child(render_snow_drift(g, t.dark))
        .child(
            col()
                .absolute()
                .left(g.x(0.0))
                .top(g.y(120.0))
                .w(g.s(BOARD_W))
                .items_center()
                .gap(g.s(6.0))
                .text_center()
                .child(
                    div()
                        .font(greeting_font())
                        .text_size(g.s(24.0))
                        .line_height(relative(1.2))
                        .text_color(t.c("shell-ink"))
                        .child(t.tr(
                            "Kettu doesn't run models itself",
                            "Kettu 自己不跑模型",
                        )),
                )
                .child(
                    div()
                        .text_size(g.s(t.ui))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "It drives the coding agents you install, signed in with your own accounts.",
                            "它驱动你装的编码智能体，用你自己的账号。",
                        )),
                ),
        )
        .children(
            chips
                .into_iter()
                .map(|(kind, left, top, turn)| render_floating_chip(kind, left, top, turn, g, t)),
        )
        .child(render_stage_fox(
            "onboarding/fox-looking-up.webp",
            330.0,
            330.0,
            300.0,
            g,
            t,
        ))
        .into_any_element()
}

fn render_snow_drift(g: BoardGeom, dark: bool) -> AnyElement {
    img(drift_asset(dark))
        .absolute()
        .left(g.x(-240.0))
        .top(g.y(416.0))
        .w(g.s(1200.0))
        .h(g.s(400.0))
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

fn render_stage_fox(
    src: &'static str,
    width: f32,
    height: f32,
    center_x: f32,
    g: BoardGeom,
    t: Theme,
) -> AnyElement {
    let fox_left = center_x - width * 0.5;
    let fox_top = FOOT_Y - height;
    let glow_center_y = FOOT_Y - height * 0.48;

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left(g.x(center_x - 55.0))
                .top(g.y(glow_center_y - 55.0))
                .size(g.s(110.0))
                .rounded_full()
                .shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("onboarding-glow-warm"))
                        .blur_radius(g.s(115.0))
                        .spread_radius(g.s(45.0)),
                ]),
        )
        .child(
            div()
                .absolute()
                .left(g.x(center_x - width * 0.28))
                .top(g.y(FOOT_Y - height * 0.36))
                .w(g.s(width * 0.62))
                .h(g.s(height * 0.34))
                .rounded_full()
                .shadow(vec![
                    BoxShadow::new(px(0.), g.s(22.0), t.c("onboarding-fox-shadow"))
                        .blur_radius(g.s(28.0)),
                ]),
        )
        .child(
            div()
                .absolute()
                .left(g.x(center_x - width * 0.32))
                .top(g.y(FOOT_Y - 18.0))
                .w(g.s(width * 0.70))
                .h(g.s(20.0))
                .rounded_full()
                .shadow(vec![
                    BoxShadow::new(px(0.), g.s(12.0), t.c("onboarding-fox-shadow"))
                        .blur_radius(g.s(24.0))
                        .spread_radius(g.s(2.0)),
                ]),
        )
        .child(
            img(src)
                .absolute()
                .left(g.x(fox_left))
                .top(g.y(fox_top))
                .w(g.s(width))
                .h(g.s(height))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

fn render_floating_chip(
    kind: AgentKind,
    left: f32,
    top: f32,
    turn_deg: f32,
    g: BoardGeom,
    t: Theme,
) -> AnyElement {
    // Extra 16px margin around the 54 x 54 box keeps rotated corners and drop shadow unclipped.
    let pad = 16.0;
    let box_sz = 54.0 + pad * 2.0;
    let card_sz = 54.0 * g.scale;
    let radius = 15.0 * g.scale;
    let surface = t.c("bg-surface");
    let border = t.c("border-default").opacity(0.72);
    let drop = t
        .c("onboarding-picture-shadow")
        .opacity(if t.dark { 0.9 } else { 1.0 });

    div()
        .absolute()
        .left(g.x(left - pad))
        .top(g.y(top - pad))
        .size(g.s(box_sz))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(g.s(46.0)).rounded(g.s(13.0)).shadow(vec![
                    BoxShadow::new(px(0.), g.s(6.0), drop)
                        .blur_radius(g.s(14.0))
                        .spread_radius(g.s(1.0)),
                ]))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds: Bounds<Pixels>, _, window, _| {
                    paint_rotated_rounded_rect(
                        window,
                        bounds.center(),
                        card_sz,
                        card_sz,
                        radius,
                        turn_deg,
                        surface,
                        Some((0.55 * g.scale, border)),
                    );
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(render_agent_mark(kind, 23.0 * g.scale, turn_deg, t)),
        )
        .into_any_element()
}

fn render_agent_mark(kind: AgentKind, size: f32, turn_deg: f32, t: Theme) -> AnyElement {
    let rotate_svg = |svg: crate::ui::Glyph| {
        if turn_deg.abs() > 0.01 {
            svg.with_transformation(Transformation::rotate(radians(turn_deg.to_radians())))
        } else {
            svg
        }
    };

    match kind {
        AgentKind::Claude => {
            rotate_svg(icon("ClaudeMark", size, t.c("brand-claude"))).into_any_element()
        }
        AgentKind::Codex => {
            rotate_svg(icon("CodexMark", size, t.c("brand-codex-2"))).into_any_element()
        }
        AgentKind::OpenCode => render_opencode_mark(size, turn_deg, t),
        AgentKind::Antigravity => {
            rotate_svg(icon("AntigravityMark", size, t.c("brand-antigravity-blue")))
                .into_any_element()
        }
        AgentKind::Devin => {
            rotate_svg(icon("DevinMark", size, t.c("text-primary"))).into_any_element()
        }
        AgentKind::Copilot => {
            rotate_svg(icon("CopilotMark", size, t.c("text-primary"))).into_any_element()
        }
        AgentKind::Pi => render_pi_mark(size, turn_deg, t),
        AgentKind::Gemini => render_gemini_mark(size, turn_deg, t),
    }
}

fn render_opencode_mark(size: f32, turn_deg: f32, t: Theme) -> AnyElement {
    let fill = t.c("brand-opencode-fill");
    let frame = icon("OpenCodeMark", size, t.c("brand-opencode-frame"));
    let frame = if turn_deg.abs() > 0.01 {
        frame.with_transformation(Transformation::rotate(radians(turn_deg.to_radians())))
    } else {
        frame
    };

    div()
        .relative()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds: Bounds<Pixels>, _, window, _| {
                    let center = bounds.center();
                    let map = |vx: f32, vy: f32| -> Point<Pixels> {
                        point(
                            px((vx - 256.0) / 352.0 * size),
                            px((vy - 256.0) / 352.0 * size),
                        )
                    };
                    let inner = [
                        map(192.0, 224.0),
                        map(320.0, 224.0),
                        map(320.0, 352.0),
                        map(192.0, 352.0),
                    ];
                    let mut b = PathBuilder::fill();
                    b.add_polygon(&inner, true);
                    if turn_deg.abs() > 0.01 {
                        b.rotate(turn_deg);
                    }
                    b.translate(center);
                    if let Ok(path) = b.build() {
                        window.paint_path(path, fill);
                    }
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
        .child(frame)
        .into_any_element()
}

// Pi mark adapted from earendil-works/pi (MIT), Copyright (c) 2025 Mario Zechner, https://pi.dev/logo-auto.svg
fn render_pi_mark(size: f32, turn_deg: f32, t: Theme) -> AnyElement {
    let coral = t.c("brand-pi-coral");
    let blue = t.c("brand-pi-blue");
    let yellow = t.c("brand-pi-yellow");
    let box_sz = size * 1.25;

    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let center = bounds.center();
            let map = |vx: f32, vy: f32| -> Point<Pixels> {
                point(
                    px((vx - 400.0) / 588.0 * size),
                    px((vy - 400.0) / 588.0 * size),
                )
            };
            let paint_poly = |window: &mut Window, verts: &[(f32, f32)], color: Hsla| {
                let pts: Vec<Point<Pixels>> = verts.iter().map(|&(x, y)| map(x, y)).collect();
                let mut b = PathBuilder::fill();
                b.add_polygon(&pts, true);
                if turn_deg.abs() > 0.01 {
                    b.rotate(turn_deg);
                }
                b.translate(center);
                if let Ok(path) = b.build() {
                    window.paint_path(path, color);
                }
            };
            paint_poly(
                window,
                &[
                    (165.29, 165.29),
                    (517.36, 165.29),
                    (517.36, 400.0),
                    (400.0, 400.0),
                    (400.0, 282.65),
                    (165.29, 282.65),
                ],
                coral,
            );
            paint_poly(
                window,
                &[
                    (165.29, 282.65),
                    (282.65, 282.65),
                    (282.65, 400.0),
                    (400.0, 400.0),
                    (400.0, 517.36),
                    (282.65, 517.36),
                    (282.65, 634.72),
                    (165.29, 634.72),
                ],
                blue,
            );
            paint_poly(
                window,
                &[
                    (517.36, 400.0),
                    (634.72, 400.0),
                    (634.72, 634.72),
                    (517.36, 634.72),
                ],
                yellow,
            );
        },
    )
    .size(px(box_sz))
    .flex_none()
    .into_any_element()
}

// Gemini CLI mark adapted from https://geminicli.com/brandassets/gemini-cli-icon_full-color.svg (Apache-2.0), Copyright 2025 Google LLC.
fn render_gemini_mark(size: f32, turn_deg: f32, t: Theme) -> AnyElement {
    let tile = t.c("brand-gemini-tile");
    let grad = linear_gradient(
        90.0 + turn_deg,
        linear_color_stop(t.c("brand-gemini-1"), 0.0),
        linear_color_stop(t.c("brand-gemini-4"), 1.0),
    );
    let box_sz = size * 1.25;

    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let center = bounds.center();
            let outer_r = 93.43 / 512.0 * size;
            let mut outer = PathBuilder::fill();
            append_centered_rounded_rect(&mut outer, size, size, outer_r);
            if turn_deg.abs() > 0.01 {
                outer.rotate(turn_deg);
            }
            outer.translate(center);
            if let Ok(path) = outer.build() {
                window.paint_path(path, grad);
            }

            let border_w = (29.9 / 512.0 * size).max(1.0);
            let inner = (size - border_w * 2.0).max(2.0);
            let inner_r = (outer_r - border_w).max(1.0);
            paint_rotated_rounded_rect(window, center, inner, inner, inner_r, turn_deg, tile, None);

            let map = |vx: f32, vy: f32| -> Point<Pixels> {
                point(
                    px((vx - 256.0) / 512.0 * size),
                    px((vy - 256.0) / 512.0 * size),
                )
            };
            let chevron = [
                map(357.93, 223.13),
                map(357.93, 301.27),
                map(154.75, 398.95),
                map(154.75, 342.30),
                map(321.20, 262.20),
                map(154.75, 182.11),
                map(154.75, 125.45),
            ];
            let mut chev = PathBuilder::fill();
            chev.add_polygon(&chevron, true);
            if turn_deg.abs() > 0.01 {
                chev.rotate(turn_deg);
            }
            chev.translate(center);
            if let Ok(path) = chev.build() {
                window.paint_path(path, grad);
            }
        },
    )
    .size(px(box_sz))
    .flex_none()
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn paint_rotated_rounded_rect(
    window: &mut Window,
    center: Point<Pixels>,
    width: f32,
    height: f32,
    radius: f32,
    turn_deg: f32,
    fill: Hsla,
    stroke: Option<(f32, Hsla)>,
) {
    let mut b = PathBuilder::fill();
    append_centered_rounded_rect(&mut b, width, height, radius);
    if turn_deg.abs() > 0.01 {
        b.rotate(turn_deg);
    }
    b.translate(center);
    if let Ok(path) = b.build() {
        window.paint_path(path, fill);
    }
    if let Some((sw, sc)) = stroke {
        let mut sb = PathBuilder::stroke(px(sw.max(0.5)));
        append_centered_rounded_rect(&mut sb, width, height, radius);
        if turn_deg.abs() > 0.01 {
            sb.rotate(turn_deg);
        }
        sb.translate(center);
        if let Ok(path) = sb.build() {
            window.paint_path(path, sc);
        }
    }
}

fn append_centered_rounded_rect(b: &mut PathBuilder, width: f32, height: f32, radius: f32) {
    let hw = width * 0.5;
    let hh = height * 0.5;
    let r = radius.min(hw).min(hh).max(0.0);
    let k = 0.552_284_8 * r;
    let pt = |x: f32, y: f32| point(px(x), px(y));

    b.move_to(pt(-hw + r, -hh));
    b.line_to(pt(hw - r, -hh));
    b.cubic_bezier_to(pt(hw, -hh + r), pt(hw - r + k, -hh), pt(hw, -hh + r - k));
    b.line_to(pt(hw, hh - r));
    b.cubic_bezier_to(pt(hw - r, hh), pt(hw, hh - r + k), pt(hw - r + k, hh));
    b.line_to(pt(-hw + r, hh));
    b.cubic_bezier_to(pt(-hw, hh - r), pt(-hw + r - k, hh), pt(-hw, hh - r + k));
    b.line_to(pt(-hw, -hh + r));
    b.cubic_bezier_to(pt(-hw + r, -hh), pt(-hw, -hh + r - k), pt(-hw + r - k, -hh));
    b.close();
}

// ---- Elevation helpers derived from theme tokens

fn card_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(
            px(0.),
            px(1.),
            t.c("onboarding-picture-shadow").opacity(0.36),
        )
        .blur_radius(px(2.)),
    ]
}

fn float_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), t.c("border-default").opacity(0.7)).spread_radius(px(0.5)),
        BoxShadow::new(
            px(0.),
            px(5.),
            t.c("onboarding-picture-shadow")
                .opacity(if t.dark { 0.9 } else { 1.0 }),
        )
        .blur_radius(px(14.))
        .spread_radius(px(-1.5)),
    ]
}

fn popover_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(12.), t.c("onboarding-picture-shadow"))
            .blur_radius(px(28.))
            .spread_radius(px(-10.)),
    ]
}

fn dialog_shadow(t: Theme) -> Vec<BoxShadow> {
    let mut shadows = crate::ui::dialog_shadow(t);
    for shadow in &mut shadows {
        if shadow.inset {
            shadow.color = t.c("shell-line-strong");
        }
    }
    shadows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_exit_separates_content_stage_and_cover_timings() {
        let first = ExitFrame::at(0.);
        assert_eq!(
            (
                first.left_offset,
                first.left_opacity,
                first.stage_opacity,
                first.opacity
            ),
            (0., 1., 1., 1.)
        );
        let early = ExitFrame::at(50.);
        assert!(early.left_offset < 0. && early.left_opacity < 1.);
        assert_eq!((early.stage_opacity, early.opacity), (1., 1.));
        let mid = ExitFrame::at(200.);
        assert_eq!(mid.left_opacity, 0.);
        assert!(mid.stage_opacity > 0. && mid.opacity < 1.);
        let end = ExitFrame::at(EXIT.as_millis() as f32);
        assert_eq!(
            (end.left_offset, end.stage_opacity, end.opacity),
            (-24., 0., 0.)
        );
    }
    use gpui::{DevicePixels, size};

    #[test]
    fn local_start_resumes_only_configured_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let window = dir.path().join("window-state.json");
        let settings = dir.path().join("settings.json");
        let legacy = r#"{"version":1,"agents":{}}"#;
        std::fs::write(&settings, legacy).unwrap();
        assert!(!local_setup_complete(&window));
        std::fs::write(dir.path().join(crate::window_bounds::PROFILE_LOCK_FILE), []).unwrap();
        assert!(local_setup_complete(&window));
        for content in [
            r#"{"version":1,"onboarding":{"done":false,"step":"agents"}}"#,
            r#"{"version":1,"onboarding":null}"#,
            r#"{"version":2,"onboarding":{"done":true}}"#,
            "{",
        ] {
            std::fs::write(&settings, content).unwrap();
            assert!(!local_setup_complete(&window));
        }
        std::fs::write(
            &settings,
            r#"{"version":1,"onboarding":{"done":true,"step":"welcome"}}"#,
        )
        .unwrap();
        assert!(local_setup_complete(&window));
    }

    #[test]
    fn choice_scene_uses_each_pictures_own_vertical_overflow() {
        let scene = Bounds::new(point(px(30.), px(50.)), size(px(745.), px(204.)));
        // The day and night images share the same dimensions within each pair.
        for height in [946, 560] {
            let picture =
                choice_picture_bounds(scene, size(DevicePixels(1680), DevicePixels(height)));
            let scaled_height = 745. * height as f32 / 1680.;
            assert_eq!(picture.origin.x, scene.origin.x);
            assert_eq!(picture.size.width, scene.size.width);
            assert!((picture.size.height.as_f32() - scaled_height).abs() < 0.001);
            let top_crop = (scene.origin.y - picture.origin.y).as_f32();
            assert!((top_crop - (scaled_height - 204.) * 0.60).abs() < 0.001);
        }
    }

    #[test]
    fn narrow_choice_scene_keeps_both_pictures_centered_horizontally() {
        let scene = Bounds::new(point(px(24.), px(56.)), size(px(320.), px(204.)));
        for height in [946, 560] {
            let picture =
                choice_picture_bounds(scene, size(DevicePixels(1680), DevicePixels(height)));
            assert_eq!(picture.origin.y, scene.origin.y);
            assert_eq!(picture.size.height, scene.size.height);
            assert!(picture.size.width > scene.size.width);
            assert!((picture.center().x - scene.center().x).as_f32().abs() < 0.001);
        }
    }
}
