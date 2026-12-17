use super::{MONO_FONT, TermSide, icon_tool_btn, is_double_click, pane_btn, selection};
use crate::{
    Workbench,
    terminal_live::{Action, Panel, TextInput},
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementInputHandler, FontWeight, HighlightStyle, Hsla,
    KeyDownEvent, Role, ScrollEvent, Window, canvas, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _, Size,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use serde_json::json;

const STRIP: f32 = 34.;
const PADDING: f32 = 8.;
const SPLIT_MIN: f32 = 360.;

#[derive(Clone, Copy)]
struct Metrics {
    font: f32,
    cell: f32,
    line: f32,
}

impl Metrics {
    fn new(font: f32, window: &Window) -> Self {
        let mut run = window.text_style().to_run(1);
        run.font.family = MONO_FONT.into();
        let cell = window
            .text_system()
            .shape_line("M".into(), px(font), &[run], None)
            .width
            .as_f32();
        Self {
            font,
            cell,
            line: (font * 1.3).ceil(),
        }
    }

    fn size(self, width: f32, height: f32) -> (u16, u16) {
        let cols = ((width - PADDING * 2.) / self.cell).floor().clamp(2., 400.);
        let rows = ((height - STRIP - PADDING * 2.) / self.line)
            .floor()
            .clamp(1., 160.);
        (cols as u16, rows as u16)
    }
}

fn unavailable(this: &Workbench) -> Option<&'static str> {
    let t = this.theme;
    let row = &this.sessions[this.active];
    if !this.services_ready() {
        return Some(
            if this.live.as_ref().is_some_and(|live| live.error.is_some()) {
                t.tr("Terminal host disconnected.", "终端宿主已断开。")
            } else {
                t.tr("Connecting…", "正在连接…")
            },
        );
    }
    if row.project.is_empty() {
        return Some(t.tr(
            "Select a project to open a terminal.",
            "选择项目后即可打开终端。",
        ));
    }
    if !this.live.as_ref().is_some_and(|live| {
        live.projects
            .iter()
            .any(|p| p.path == row.project && !p.missing)
    }) {
        return Some(t.tr("Project folder unavailable.", "项目目录不可用。"));
    }
    if !row.live.is_draft() && !row.live.current() {
        return Some(if row.live.error.is_some() {
            t.tr("Could not open this session.", "无法打开此会话。")
        } else {
            t.tr("Loading conversation…", "正在载入会话…")
        });
    }
    None
}

impl Workbench {
    pub(super) fn create_live_terminal(&mut self, split: bool, cx: &mut Context<Self>) {
        if unavailable(self).is_some() {
            return;
        }
        self.load_terminals(cx);
        let Some(panel) = self.live_terminal.panels.get_mut(&self.active) else {
            return;
        };
        if panel.creating() || panel.error == Some(Action::List) {
            return;
        }
        // A keyboard shortcut can precede the pane's first layout and list.
        if !panel.loaded || panel.size.is_none() {
            panel.new_requested = true;
            cx.notify();
            return;
        }
        let (cols, rows) = panel.size.unwrap();
        panel.error = None;
        self.terminal_request(
            Action::Create { split },
            None,
            json!({"cols": cols, "rows": rows}),
            cx,
        );
        cx.notify();
    }

    pub(super) fn close_live_terminal(
        &mut self,
        target: Option<usize>,
        close_panel: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.live_terminal.panels.get_mut(&self.active) else {
            return false;
        };
        let Some(id) = target.or_else(|| panel.focused()) else {
            return panel.creating();
        };
        let Some(tab) = panel.tab(id) else {
            return false;
        };
        if tab.info.busy {
            panel.confirm = Some((id, close_panel));
        } else {
            self.terminal_request(Action::Kill { close_panel }, Some(id), json!({}), cx);
        }
        cx.notify();
        true
    }

    fn rename_live_terminal(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.active;
        let Some(panel) = self.live_terminal.panels.get_mut(&owner) else {
            return;
        };
        let Some(target) = panel.tab(tab) else { return };
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(self.theme.tr("Terminal name", "终端名称"))
        });
        input.update(cx, |state, cx| {
            state.set_value(target.info.name.clone(), window, cx);
            state.focus(window, cx);
        });
        let subscription = cx.subscribe(
            &input,
            move |this: &mut Workbench, input, event: &InputEvent, cx| {
                if owner != this.active || input.read(cx).is_composing() {
                    return;
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().trim().to_owned();
                    if let Some(panel) = this.live_terminal.panels.get_mut(&owner) {
                        panel.rename = None;
                        panel.focus_requested = true;
                    }
                    this.terminal_request(Action::Rename, Some(tab), json!({"name": name}), cx);
                    cx.notify();
                }
            },
        );
        panel.rename = Some((tab, input, subscription));
        cx.notify();
    }
}

fn empty(t: Theme, label: &'static str) -> Div {
    col()
        .flex_1()
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .p(px(16.))
        .text_size(px(t.ui))
        .text_color(t.c("text-secondary"))
        .child(icon("ComputerTerminal01Icon", 20., t.c("text-disabled")))
        .child(label)
}

fn tabbar(panel: &Panel, t: Theme, width: f32, cx: &mut Context<Workbench>) -> Div {
    let mut strip = row().h_full().gap(px(3.));
    for tab in &panel.tabs {
        let id = tab.id;
        let name = tab.info.name.clone();
        if let Some((_, input, _)) = panel.rename.as_ref().filter(|(target, _, _)| *target == id) {
            strip = strip.child(
                row()
                    .w(px(144.))
                    .gap(px(3.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(input).with_size(Size::XSmall)),
                    )
                    .child(
                        icon_tool_btn("term-live-rename-cancel", "Cancel01Icon", false, false, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active)
                                {
                                    panel.rename = None;
                                    panel.focus_requested = true;
                                }
                                cx.notify();
                            })),
                    ),
            );
            continue;
        }
        let focused = panel.focused() == Some(id);
        let fg = t.c(if focused {
            "text-primary"
        } else {
            "text-tertiary"
        });
        let close = format!("{} {name}", t.tr("Close", "关闭"));
        strip = strip.child(
            row()
                .id(("live-terminal-tab", id))
                .flex_none()
                .h(px(26.))
                .max_w(px(168.))
                .gap(px(5.))
                .pl(px(8.))
                .pr(px(5.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(fg)
                .text_size(px(12.))
                .when(focused, |d| {
                    d.bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                })
                .when(!focused, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.is_middle_click() {
                        this.close_live_terminal(Some(id), false, cx);
                    } else if is_double_click(event) {
                        this.rename_live_terminal(id, window, cx);
                    } else if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                        panel.select(id);
                        cx.notify();
                    }
                }))
                .child(icon("ComputerTerminal01Icon", 13.5, fg))
                .child(div().min_w_0().truncate().child(name))
                .when(tab.info.busy, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .size(px(5.))
                            .rounded_full()
                            .bg(t.c("control-on")),
                    )
                })
                .child(
                    row()
                        .id(("live-terminal-close", id))
                        .role(Role::Button)
                        .aria_label(close)
                        .flex_none()
                        .size(px(16.))
                        .justify_center()
                        .rounded(px(4.))
                        .hover(|s| s.bg(t.c("pane-tab-x-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_live_terminal(Some(id), false, cx);
                        }))
                        .child(icon("Cancel01Icon", 10.5, t.c("text-tertiary"))),
                ),
        );
    }
    let split = panel.split.is_some();
    let creating = panel.creating();
    row()
        .flex_none()
        .w_full()
        .h(px(STRIP))
        .px(px(6.))
        .gap(px(4.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_x_scrollbar()
                .child(strip),
        )
        .when(creating, |d| {
            d.child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Starting…", "正在启动…")),
            )
        })
        .when(width >= SPLIT_MIN && !panel.tabs.is_empty(), |d| {
            d.child(
                icon_tool_btn("term-live-split", "Layout2ColumnIcon", split, creating, t)
                    .role(Role::Button)
                    .aria_label(if split {
                        t.tr("Unsplit", "取消拆分")
                    } else {
                        t.tr("Split", "拆分")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Some(panel) = this.live_terminal.panels.get_mut(&this.active) else {
                            return;
                        };
                        if panel.creating() {
                            return;
                        }
                        if panel.split.take().is_some() {
                            panel.right = false;
                            panel.focus_requested = true;
                        } else if let Some(other) =
                            panel.tabs.iter().find(|tab| Some(tab.id) != panel.selected)
                        {
                            panel.split = Some(other.id);
                            panel.right = true;
                            panel.focus_requested = true;
                        } else {
                            this.create_live_terminal(true, cx);
                        }
                        cx.notify();
                    })),
            )
        })
        .child(
            icon_tool_btn("term-live-new", "PlusSignIcon", false, creating, t)
                .role(Role::Button)
                .aria_label(t.tr("New terminal", "新建终端"))
                .on_click(cx.listener(|this, _, _, cx| this.create_live_terminal(false, cx))),
        )
}

fn ansi(code: i32, t: Theme) -> Option<Hsla> {
    const PALETTE: [&str; 16] = [
        "ansi-black",
        "ansi-red",
        "ansi-green",
        "ansi-yellow",
        "ansi-blue",
        "ansi-magenta",
        "ansi-cyan",
        "ansi-white",
        "ansi-bright-black",
        "ansi-bright-red",
        "ansi-bright-green",
        "ansi-bright-yellow",
        "ansi-bright-blue",
        "ansi-bright-magenta",
        "ansi-bright-cyan",
        "ansi-bright-white",
    ];
    if (256..=0x00ff_ffff + 256).contains(&code) {
        return Some(gpui::rgb((code - 256) as u32).into());
    }
    PALETTE
        .get(usize::try_from(code).ok()?)
        .map(|name| t.c(name))
}

#[allow(clippy::too_many_arguments)]
fn viewport(
    this: &mut Workbench,
    project: usize,
    tab: usize,
    side: TermSide,
    metrics: Metrics,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let id = this.active;
    let t = this.theme;
    let panel = this.live_terminal.panels.get_mut(&id).unwrap();
    let selected = panel.focused() == Some(tab);
    let Some(target) = panel.tabs.iter_mut().find(|target| target.id == tab) else {
        return div();
    };
    let focus = target
        .focus
        .get_or_insert_with(|| cx.focus_handle())
        .clone();
    let workbench = cx.weak_entity();
    let input = target
        .input
        .get_or_insert_with(|| {
            cx.new(|_| TextInput {
                workbench,
                row: id,
                tab,
                focus: focus.clone(),
                marked: String::new(),
            })
        })
        .clone();
    if selected && panel.focus_requested && this.overlay.is_none() {
        panel.focus_requested = false;
        focus.focus(window, cx);
    }
    let screen = target.screen.clone();
    let exit = target.info.exit_code;
    let typing = selected && focus.is_focused(window) && exit.is_none();
    let marked = input.read(cx).marked.clone();
    let mut output = selection::Output::live(&screen.lines, focus.clone());
    let selection = this.panes.terminal.selection.as_ref().filter(|_| selected);
    let mut buffer = col()
        .relative()
        .w_full()
        .h_full()
        .overflow_hidden()
        .p(px(PADDING))
        .font_family(MONO_FONT)
        .text_size(px(metrics.font))
        .line_height(px(metrics.line))
        .text_color(t.c("text-primary"));
    let mut runs = screen.runs.iter().peekable();
    for (y, line) in screen.lines.iter().enumerate() {
        let mut styles = Vec::new();
        while let Some(&&(row, start, end, fg, bg, bold)) = runs.peek() {
            if row > y {
                break;
            }
            runs.next();
            let end = end.min(line.len());
            if row != y || start >= end || line.get(start..end).is_none() {
                continue;
            }
            styles.push((
                start..end,
                HighlightStyle {
                    color: ansi(fg, t),
                    background_color: ansi(bg, t),
                    font_weight: bold.then_some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
        }
        buffer = buffer.child(
            div()
                .flex_none()
                .w_full()
                .h(px(metrics.line))
                .whitespace_nowrap()
                .child(output.render_styled_line(y, selection, t, styles)),
        );
    }
    let left = PADDING + screen.cursor_x as f32 * metrics.cell;
    let top =
        PADDING + screen.cursor_y.min(screen.lines.len().saturating_sub(1)) as f32 * metrics.line;
    if typing && screen.cursor_y < screen.lines.len() {
        buffer = buffer.child(
            div()
                .absolute()
                .top(px(top))
                .left(px(left))
                .h(px(metrics.line))
                .min_w(px(2.))
                .bg(t.c("text-primary"))
                .text_color(t.c("bg-code-block"))
                .child(marked),
        );
    }
    let input_focus = focus.clone();
    let handler = div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(metrics.cell))
        .h(px(metrics.line))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if exit.is_none() {
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, input.clone()),
                            cx,
                        );
                    }
                },
            )
            .size_full(),
        );
    let body = output.interactive(buffer, handler, project, tab, side, this, cx);
    let mut view = col()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(t.c("bg-code-block"))
        .track_focus(&focus)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            this.live_terminal_key(id, tab, event, window, cx);
        }))
        .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
            if this.active != id {
                return;
            }
            let dy = event.delta.pixel_delta(px(metrics.line)).y.as_f32();
            if dy != 0. {
                let lines = -(dy / metrics.line)
                    .abs()
                    .ceil()
                    .copysign(dy)
                    .clamp(-10000., 10000.) as i32;
                this.terminal_request(Action::Scroll, Some(tab), json!({"lines": lines}), cx);
                cx.stop_propagation();
            }
        }))
        .child(body);
    if screen.top < screen.base {
        view = view.child(
            div()
                .absolute()
                .right(px(2.))
                .top(px(PADDING))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(format!("↑ {}", screen.base - screen.top)),
        );
    }
    if let Some(code) = exit {
        view = view.child(
            row()
                .absolute()
                .bottom_0()
                .w_full()
                .h(px(30.))
                .px(px(10.))
                .bg(t.c("bg-surface"))
                .text_size(px(12.))
                .text_color(t.c("text-secondary"))
                .child(format!(
                    "{} {code}",
                    t.tr("Exited with code", "已退出，退出码")
                )),
        );
    }
    view
}

fn error_strip(action: Action, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let message = match action {
        Action::List => t.tr("Could not load terminals.", "无法载入终端列表。"),
        Action::Create { .. } => t.tr("Could not start the shell.", "无法启动 Shell。"),
        Action::Input => t.tr("Could not send input.", "无法发送终端输入。"),
        Action::Resize => t.tr("Could not resize terminal.", "无法调整终端大小。"),
        Action::Scroll => t.tr("Could not scroll terminal.", "无法滚动终端。"),
        Action::Kill { .. } => t.tr("Could not stop terminal.", "无法停止终端。"),
        Action::Rename => t.tr("Could not rename terminal.", "无法重命名终端。"),
    };
    let retry = matches!(action, Action::List | Action::Resize);
    row()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .px(px(8.))
        .py(px(4.))
        .text_color(t.c("danger"))
        .text_size(px(12.))
        .child(div().flex_1().child(message))
        .child(
            pane_btn(
                "term-live-clear-error",
                None,
                if retry {
                    t.tr("Retry", "重试")
                } else {
                    t.tr("Dismiss", "关闭")
                },
                false,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                    panel.error = None;
                    panel.new_requested = false;
                    cx.notify();
                }
            })),
        )
}

fn confirm_stop(tab: usize, close_panel: bool, t: Theme, cx: &mut Context<Workbench>) -> Div {
    col()
        .absolute()
        .inset_0()
        .occlude()
        .justify_center()
        .items_center()
        .gap(px(10.))
        .bg(t.c("bg-surface"))
        .text_size(px(t.ui))
        .text_color(t.c("text-primary"))
        .child(t.tr("End this running terminal?", "结束正在运行的终端？"))
        .child(
            row()
                .gap(px(6.))
                .child(
                    pane_btn(
                        "term-live-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                            panel.confirm = None;
                            cx.notify();
                        }
                    })),
                )
                .child(
                    pane_btn(
                        "term-live-confirm",
                        None,
                        t.tr("End process", "结束进程"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                            panel.confirm = None;
                            this.terminal_request(
                                Action::Kill { close_panel },
                                Some(tab),
                                json!({}),
                                cx,
                            );
                            cx.notify();
                        }
                    })),
                ),
        )
}

pub(super) fn render(
    this: &mut Workbench,
    project: usize,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = this.theme;
    let mut pane = col()
        .relative()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .bg(t.c("bg-app"));
    if let Some(message) = unavailable(this) {
        return pane.child(empty(t, message)).into_any_element();
    }
    this.load_terminals(cx);
    this.sync_terminal_selection(window, cx);
    let id = this.active;
    let metrics = Metrics::new(f32::from(this.settings.terminal_font_size), window);
    let Some(panel) = this.live_terminal.panels.get_mut(&id) else {
        return pane.into_any_element();
    };
    if let Some(error) = panel.error {
        pane = pane.child(error_strip(error, t, cx));
    }
    if !panel.loaded {
        return pane
            .when(panel.error.is_none(), |p| {
                p.child(empty(t, t.tr("Loading terminals…", "正在载入终端…")))
            })
            .into_any_element();
    }
    if width < SPLIT_MIN {
        panel.right = false;
    }
    let right = panel.split.filter(|_| width >= SPLIT_MIN);
    let side_width = if right.is_some() {
        (width - 1.) / 2.
    } else {
        width
    };
    let (cols, rows) = metrics.size(side_width, height);
    panel.size = Some((cols, rows));
    if std::mem::take(&mut panel.new_requested) {
        this.create_live_terminal(false, cx);
    }
    let panel = &this.live_terminal.panels[&id];
    pane = pane.child(tabbar(panel, t, width, cx));
    let Some(left) = panel.selected else {
        let body = if panel.creating() {
            empty(t, t.tr("Starting…", "正在启动…"))
        } else {
            empty(
                t,
                t.tr("No terminal in this project.", "此项目还没有终端。"),
            )
            .child(
                pane_btn(
                    "term-live-empty-new",
                    Some("PlusSignIcon"),
                    t.tr("New terminal", "新建终端"),
                    true,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| this.create_live_terminal(false, cx))),
            )
        };
        return pane.child(body).into_any_element();
    };
    let confirm = panel.confirm;
    let mut stage = row()
        .w_full()
        .flex_1()
        .min_h_0()
        .items_stretch()
        .overflow_hidden();
    for (side, tab) in [(TermSide::Left, Some(left)), (TermSide::Right, right)] {
        let Some(tab) = tab else { continue };
        let panel = &this.live_terminal.panels[&id];
        if panel.error != Some(Action::Resize)
            && panel.tab(tab).is_some_and(|target| {
                target.info.exit_code.is_none()
                    && (target.info.cols, target.info.rows) != (cols, rows)
            })
        {
            this.terminal_request(
                Action::Resize,
                Some(tab),
                json!({"cols": cols, "rows": rows}),
                cx,
            );
        }
        if side == TermSide::Right {
            stage = stage.child(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h_full()
                    .bg(t.c("border-default")),
            );
        }
        stage = stage.child(viewport(this, project, tab, side, metrics, window, cx));
    }
    pane.child(stage)
        .when_some(confirm, |d, (tab, close_panel)| {
            d.child(confirm_stop(tab, close_panel, t, cx))
        })
        .into_any_element()
}
