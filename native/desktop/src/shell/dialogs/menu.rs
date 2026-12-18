use crate::{
    Page, Pane, Session, Workbench,
    actions::Overlay,
    keys::matches_binding,
    settings::combo_to_caps,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, FontWeight, KeyDownEvent,
    Keystroke, Pixels, Point, Role, ScrollHandle, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::time::{Duration, Instant};

const MENU_PADDING: f32 = 5.;
const TOP_CLEARANCE: f32 = 40.;
const SEPARATOR: f32 = 11.;
const STOP_GUARD: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Rename,
    Regenerate,
    Pin,
    Read,
    Fork,
    ForkSame,
    Handoff,
    NewSession,
    ShowInParent,
    Split,
    Right,
    Below,
    Terminal,
    WorktreeInfo,
    CopyId,
    Export,
    Leave,
    Stop,
    Archive,
    Delete,
}

#[derive(Clone, Copy)]
struct Item {
    command: Command,
    glyph: &'static str,
    title: &'static str,
    binding: Option<&'static str>,
    disabled: Option<&'static str>,
    separator: bool,
}

impl Item {
    fn new(
        command: Command,
        glyph: &'static str,
        title: &'static str,
        binding: Option<&'static str>,
    ) -> Self {
        Self {
            command,
            glyph,
            title,
            binding,
            disabled: None,
            separator: false,
        }
    }

    fn disabled(mut self, reason: Option<&'static str>) -> Self {
        self.disabled = reason;
        self
    }

    fn separated(mut self) -> Self {
        self.separator = true;
        self
    }

    fn caption(self) -> Option<String> {
        let binding = self.binding?;
        if cfg!(target_os = "macos") && binding == "Backspace" {
            return Some("⌫".to_string());
        }
        Some(combo_to_caps(binding).join(if cfg!(target_os = "macos") { "" } else { "+" }))
    }

    fn activated_by(self, stroke: &Keystroke, selected: Option<Command>) -> bool {
        if self.disabled.is_some() {
            return false;
        }
        let matches = |key| matches_binding(stroke, key);
        self.binding.is_some_and(matches)
            || self.command == Command::Below && matches("Shift+Mod+|")
            || selected == Some(self.command)
                && (matches("Enter")
                    || matches("Space")
                    || self.command == Command::Split && matches("Right"))
    }
}

#[derive(Default)]
struct Placement {
    is_live: bool,
    disconnected: bool,
    in_header: bool,
    split: bool,
    shown: bool,
    visible: bool,
    has_older: bool,
    sending: bool,
    parent_session: Option<usize>,
    change_blocked: Option<&'static str>,
    can_split: [bool; 2],
}

struct Menu {
    in_header: bool,
    items: Vec<Item>,
    sides: [Item; 2],
}

impl Menu {
    fn new(app: &Workbench, id: usize, in_header: bool, window: &Window) -> Self {
        let shown = app.active == id || app.split.contains(id);
        Self::for_session(
            &app.sessions[id],
            app.theme,
            Placement {
                is_live: app.live.is_some(),
                disconnected: app.live.is_some() && !app.services_ready(),
                in_header,
                split: app.split.is_split(),
                shown,
                visible: app.page == Page::Chat && shown,
                has_older: app.host.as_ref().is_some_and(|host| host.has_more(id)),
                sending: app.host.as_ref().is_some_and(|host| host.sending(id)),
                parent_session: app.parent_session(id),
                change_blocked: app.session_change_blocker(id),
                can_split: [false, true]
                    .map(|below| !shown && app.can_open_session_in_split(id, below, window)),
            },
        )
    }

    fn for_session(session: &Session, t: Theme, place: Placement) -> Self {
        use Command::*;
        let in_header = place.in_header;
        let running = session.running || session.waiting;
        let unavailable = Some(t.tr(
            "Unavailable in the isolated preview.",
            "隔离预览暂不支持此操作。",
        ));
        let rename = Item::new(
            Rename,
            "PencilEdit02Icon",
            t.tr("Rename…", "重命名…"),
            Some("R"),
        )
        .disabled(place.change_blocked);
        let regenerate_label = if session.live.regenerating() {
            t.tr("Regenerating title…", "正在重新生成标题…")
        } else {
            t.tr("Regenerate title with AI", "用 AI 重新生成标题")
        };
        let regenerate = Item::new(Regenerate, "SparklesIcon", regenerate_label, None).disabled(
            if place.is_live {
                place.change_blocked
            } else {
                unavailable
            },
        );
        let pin = if session.pinned {
            Item::new(Pin, "PinOffIcon", t.tr("Unpin", "取消置顶"), Some("P"))
        } else {
            Item::new(Pin, "PinIcon", t.tr("Pin", "置顶"), Some("P"))
        }
        .disabled(place.change_blocked.or_else(|| {
            (!session.live.can_pin()).then_some(t.tr(
                "Only top-level sessions can be pinned.",
                "只能置顶顶层会话。",
            ))
        }));
        let live_worktree = session.has_live_worktree();
        let fork_disabled = if !place.is_live {
            unavailable
        } else {
            place
                .change_blocked
                .or_else(|| {
                    (!session.live.can_fork()).then_some(t.tr(
                        "Only top-level sessions can be forked.",
                        "只能复制顶层会话。",
                    ))
                })
                .or_else(|| session.fork_blocker(t))
        };
        let fork_label = if session.live.forking() {
            t.tr("Forking session…", "正在复制会话…")
        } else if live_worktree {
            t.tr("Fork in a new worktree", "复制到新工作树")
        } else if in_header {
            t.tr("Fork from here", "从这里另开会话")
        } else {
            t.tr("Fork", "复制为新会话")
        };
        let fork = Item::new(Fork, "GitForkIcon", fork_label, Some("F")).disabled(fork_disabled);
        let fork_same = live_worktree.then(|| {
            Item::new(
                ForkSame,
                "GitForkIcon",
                t.tr("Fork in the same worktree", "复制到当前工作树"),
                None,
            )
            .disabled(fork_disabled)
        });
        let handoff_disabled = if !place.is_live {
            unavailable
        } else {
            place
                .change_blocked
                .or_else(|| {
                    session.archived.then_some(t.tr(
                        "Restore this session before handing off.",
                        "请先恢复归档会话后再交接或切换。",
                    ))
                })
                .or_else(|| {
                    (running
                        || place.sending
                        || session.queue.has_messages()
                        || matches!(
                            session.host_info.status,
                            Some(
                                crate::host::live::Status::Starting
                                    | crate::host::live::Status::Running
                                    | crate::host::live::Status::AwaitingPermission
                            )
                        ))
                    .then_some(t.tr(
                        "Wait for the session to become idle first.",
                        "请等待当前会话静止后再交接或切换分支。",
                    ))
                })
        };
        let handoff = Item::new(
            Handoff,
            "GitCompareIcon",
            t.tr("Handoff & branches…", "交接与分支…"),
            None,
        )
        .disabled(handoff_disabled);
        let copy_disabled = if place.is_live {
            if session.live.is_unlisted() {
                Some(crate::host::live::label("not_found", t))
            } else if session.live.copy_id().is_none() {
                Some(t.tr("Wait for the session to be saved.", "请等待会话保存完成。"))
            } else {
                None
            }
        } else {
            Some(t.tr(
                "This preview has no saved session ID.",
                "预览会话没有已保存的会话 ID。",
            ))
        };
        let copy = Item::new(
            CopyId,
            "Copy01Icon",
            t.tr("Copy session ID", "复制会话 ID"),
            None,
        )
        .disabled(copy_disabled);
        let show_in_parent = place.parent_session.map(|_| {
            Item::new(
                ShowInParent,
                "ArrowTurnBackwardIcon",
                t.tr("Show in parent", "在父会话中显示"),
                None,
            )
        });
        let mut items = Vec::new();
        if in_header {
            items.extend([rename, regenerate, pin, fork]);
            if let Some(same) = fork_same {
                items.push(same);
            }
            items.push(handoff);
            items.push(
                Item::new(
                    Terminal,
                    "ComputerTerminal01Icon",
                    t.tr("Open terminal here", "在此打开终端"),
                    Some("Ctrl+`"),
                )
                .separated(),
            );
            if let Some(parent_item) = show_in_parent {
                items.push(parent_item.separated());
                items.push(copy);
            } else {
                items.push(copy.separated());
            }
        } else {
            let read_label = if session.unread {
                t.tr("Mark as read", "标为已读")
            } else {
                t.tr("Mark as unread", "标为未读")
            };
            items.extend([
                pin,
                Item::new(Read, "ViewIcon", read_label, Some("U")).disabled(
                    place
                        .visible
                        .then_some(t.tr("This session is in view.", "此会话当前可见。"))
                        .or(if place.is_live {
                            place.change_blocked
                        } else {
                            None
                        }),
                ),
                rename,
                regenerate,
                fork.separated(),
            ]);
            if let Some(same) = fork_same {
                items.push(same);
            }
            items.push(handoff);
            items.push(Item::new(
                NewSession,
                "Add01Icon",
                t.tr("New session", "新建会话"),
                None,
            ));
            if !place.shown {
                items.push(
                    Item::new(
                        Split,
                        "Layout2ColumnIcon",
                        t.tr("Open in split view", "在分屏中打开"),
                        None,
                    )
                    .separated(),
                );
                if let Some(parent_item) = show_in_parent {
                    items.push(parent_item);
                }
                items.push(copy);
            } else if let Some(parent_item) = show_in_parent {
                items.push(parent_item.separated());
                items.push(copy);
            } else {
                items.push(copy.separated());
            }
        }
        if let Some(badge) = place
            .is_live
            .then(|| crate::sidebar::tasks::session_worktree_badge(session))
            .flatten()
        {
            let disabled = if session.archived {
                Some(t.tr(
                    "Unarchive this session to inspect its worktree.",
                    "请先取消归档再查看工作树详情。",
                ))
            } else if place.disconnected {
                Some(t.tr("Local host is disconnected.", "本机主机已断开连接。"))
            } else {
                None
            };
            items.push(
                Item::new(WorktreeInfo, badge.icon_name(), badge.menu_label(t), None)
                    .disabled(disabled),
            );
        }
        items.push(
            Item::new(
                Export,
                "Download04Icon",
                t.tr("Export conversation…", "导出对话…"),
                Some("E"),
            )
            .disabled(place.has_older.then_some(t.tr(
                "Load earlier messages before exporting.",
                "请先加载更早的消息再导出。",
            ))),
        );
        let ending = items.len();
        if in_header && !place.split {
            items.push(Item::new(
                Leave,
                "Cancel01Icon",
                t.tr("Leave session", "离开会话"),
                Some("Mod+W"),
            ));
        }
        if running {
            items.push(Item::new(
                Stop,
                "StopCircleIcon",
                t.tr("Stop", "停止"),
                Some("Mod+."),
            ));
        }
        items.push(
            Item::new(Archive, "Archive01Icon", t.tr("Archive", "归档"), Some("A")).disabled(
                place
                    .change_blocked
                    .or_else(|| session.archive_blocker(place.sending, t)),
            ),
        );
        items.push(
            Item::new(
                Delete,
                "Delete02Icon",
                t.tr("Delete…", "删除…"),
                Some("Backspace"),
            )
            .disabled(if place.is_live {
                Some(t.tr(
                    "Use Archive to remove a session from the sidebar.",
                    "请使用“归档”将会话移出侧栏。",
                ))
            } else {
                unavailable
            }),
        );
        items[ending].separator = true;
        let sides = [
            Item::new(
                Right,
                "SidebarRightIcon",
                t.tr("To the right", "放在右侧"),
                Some("Mod+\\"),
            ),
            Item::new(
                Below,
                "SidebarBottomIcon",
                t.tr("Below", "放在下方"),
                Some("Shift+Mod+\\"),
            ),
        ]
        .map(|side| {
            let enabled = place.can_split[usize::from(side.command == Below)];
            side.disabled((!enabled).then_some(t.tr("No room in the window", "窗口空间不足")))
        });
        Self {
            in_header,
            items,
            sides,
        }
    }
}

struct MenuState {
    focus: FocusHandle,
    scroll: ScrollHandle,
    selected: Option<Command>,
    in_split: bool,
    opened: Instant,
}

fn next_item(items: &[Item], current: Option<Command>, backwards: bool) -> Option<Command> {
    let selected = items.iter().position(|item| Some(item.command) == current);
    (0..items.len())
        .map(|i| {
            if backwards {
                (selected.unwrap_or(items.len()) + items.len() - i - 1) % items.len()
            } else {
                (selected.map_or(0, |index| index + 1) + i) % items.len()
            }
        })
        .find_map(|index| {
            items[index]
                .disabled
                .is_none()
                .then_some(items[index].command)
        })
}

#[derive(Clone, Copy)]
struct MenuRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl MenuRect {
    fn fit(at: Point<Pixels>, w: f32, h: f32, width: f32, height: f32) -> Self {
        let width = width.min((w - 2. * MENU_PADDING).max(0.));
        let height = height.min((h - TOP_CLEARANCE - MENU_PADDING).max(0.));
        Self {
            x: at
                .x
                .as_f32()
                .min(w - width - MENU_PADDING)
                .max(MENU_PADDING),
            y: at
                .y
                .as_f32()
                .min(h - height - MENU_PADDING)
                .max(TOP_CLEARANCE),
            width,
            height,
        }
    }

    fn submenu(self, y: f32, w: f32, h: f32, row_height: f32) -> Self {
        let width = 196.;
        let right = self.x + self.width + 2.;
        let x = if right + width + MENU_PADDING <= w {
            right
        } else {
            self.x - 2. - width
        };
        Self::fit(
            gpui::point(px(x), px(y)),
            w,
            h,
            width,
            2. * (row_height + MENU_PADDING),
        )
    }

    fn surface(self, t: Theme) -> gpui::Div {
        col()
            .absolute()
            .left(px(self.x))
            .top(px(self.y))
            .w(px(self.width))
            .h(px(self.height))
            .bg(t.c("popover"))
            .text_color(t.c("popover-foreground"))
            .rounded(px(10.))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
    }
}

impl Workbench {
    pub(crate) fn session_more(
        &mut self,
        id: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A keyboard click already reports the bottom left of the trigger.
        let offset = if event.is_keyboard() {
            gpui::point(px(0.), px(4.))
        } else {
            gpui::point(px(-11.), px(15.))
        };
        let at = event.position() + offset;
        self.overlay = Some(Overlay::SessionMore(id, at));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn run_session_item(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let (id, in_header) = match self.overlay {
            Some(Overlay::Session(id, _)) => (id, false),
            Some(Overlay::SessionMore(id, _)) => (id, true),
            _ => return,
        };
        match command {
            Command::Rename => self.rename_session(id, in_header, window, cx),
            Command::Regenerate => {
                if self.regenerate_live_session_title(id, cx) {
                    self.dismiss(window, cx);
                }
            }
            Command::Pin => {
                self.toggle_session_pin(id, cx);
                self.dismiss(window, cx);
            }
            Command::Read => {
                if self.toggle_session_unread(id, cx) {
                    self.dismiss(window, cx);
                }
            }
            Command::Fork => {
                if self.fork_live_session(id, false, cx) {
                    self.dismiss(window, cx);
                }
            }
            Command::ForkSame => {
                if self.fork_live_session(id, true, cx) {
                    self.dismiss(window, cx);
                }
            }
            Command::Handoff => self.open_handoff(id, window, cx),
            Command::NewSession | Command::Leave => {
                let project = self.sessions[id].project.clone();
                self.new_session(Some(project), window, cx);
            }
            Command::ShowInParent => {
                if let Some(parent_id) = self.parent_session(id) {
                    self.open_session(parent_id, window, cx);
                    self.locate_active_session(cx);
                } else {
                    self.dismiss(window, cx);
                }
            }
            Command::Terminal => {
                self.focus_split(id, window, cx);
                self.dismiss(window, cx);
                self.show_pane(Some(Pane::Terminal), cx);
            }
            Command::WorktreeInfo => {
                self.dismiss(window, cx);
                self.open_session_worktree_info(id, window, cx);
            }
            Command::CopyId => {
                if self.live.is_some()
                    && let Some(key) = self.sessions[id].live.copy_id().map(str::to_owned)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(key));
                    self.notice(self.theme.tr("Copied the session ID", "已复制会话 ID"), cx);
                    self.dismiss(window, cx);
                }
            }
            Command::Right | Command::Below => {
                self.open_session_in_split(id, command == Command::Below, window, cx)
            }
            Command::Stop => {
                self.dismiss(window, cx);
                self.stop_session(id, window, cx);
            }
            Command::Export => {
                self.dismiss(window, cx);
                self.export_conversation(id, window, cx);
            }
            Command::Archive => self.archive(id, window, cx),
            Command::Split | Command::Delete => {}
        }
    }

    fn menu_key(
        &mut self,
        menu: &Menu,
        state: &Entity<MenuState>,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stroke = &event.keystroke;
        let matches = |key| matches_binding(stroke, key);
        cx.stop_propagation();
        window.prevent_default();
        let split = state.read(cx).in_split;
        let items = if split {
            &menu.sides[..]
        } else {
            &menu.items[..]
        };
        let selected = state.read(cx).selected;
        if matches("Esc") || (split && matches("Left")) {
            if split {
                state.update(cx, |s, cx| {
                    s.in_split = false;
                    s.selected = Some(Command::Split);
                    cx.notify();
                });
            } else {
                self.dismiss(window, cx);
            }
            return;
        }
        let backwards = matches("Up") || matches("End") || matches("Shift+Tab");
        if backwards || matches("Down") || matches("Home") || matches("Tab") {
            let from = if matches("Home") || matches("End") {
                None
            } else {
                selected
            };
            let next = next_item(items, from, backwards);
            state.update(cx, |s, cx| {
                s.selected = next;
                if !split
                    && let Some(index) = items.iter().position(|item| Some(item.command) == next)
                {
                    s.scroll.scroll_to_item(index + usize::from(menu.in_header));
                }
                cx.notify();
            });
            return;
        }
        if event.is_held {
            return;
        }
        let Some(item) = items
            .iter()
            .find(|item| item.activated_by(stroke, selected))
        else {
            return;
        };
        if item.command == Command::Split {
            state.update(cx, |s, cx| {
                s.in_split = true;
                s.selected = next_item(&menu.sides, None, false);
                cx.notify();
            });
        } else {
            self.run_session_item(item.command, window, cx);
        }
    }

    pub(super) fn render_session_menu(
        &self,
        id: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let in_header = matches!(self.overlay, Some(Overlay::SessionMore(..)));
        let menu = Menu::new(self, id, in_header, window);
        let viewport = window.viewport_size();
        let (w, h) = (viewport.width.as_f32(), viewport.height.as_f32());
        let state = window.use_keyed_state(("session-menu-state", id), cx, |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            MenuState {
                focus,
                scroll: ScrollHandle::new(),
                selected: None,
                in_split: false,
                opened: Instant::now(),
            }
        });
        let row_h = menu_row_height(t);
        let heading = if in_header { 58. + SEPARATOR } else { 0. };
        let mut height = heading + MENU_PADDING * 2.;
        let mut split_top = 0.;
        for item in &menu.items {
            if item.separator {
                height += SEPARATOR;
            }
            if item.command == Command::Split {
                split_top = height - MENU_PADDING;
            }
            height += row_h;
        }
        let rect = MenuRect::fit(at, w, h, if in_header { 272. } else { 224. }, height);
        let scroll = state.read(cx).scroll.clone();
        let focus = state.read(cx).focus.clone();
        let mut panel = rect
            .surface(t)
            .id("session-menu-list")
            .p(px(MENU_PADDING))
            .overflow_y_scroll()
            .track_scroll(&scroll);
        if in_header {
            let (mark, agent, model) = self.session_agent_model(id);
            panel = panel.child(
                col()
                    .flex_shrink_0()
                    .child(
                        row()
                            .h(px(58.))
                            .gap(px(10.))
                            .px(px(8.))
                            .min_w_0()
                            .child(icon(mark, 28., agent_mark_color(mark, t)))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(agent),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("text-tertiary"))
                                            .child(model),
                                    ),
                            ),
                    )
                    .child(separator(t)),
            );
        }
        for (index, item) in menu.items.iter().copied().enumerate() {
            panel = panel.child(menu_item(item, index, &state, t, cx));
        }

        let mut container = div()
            .absolute()
            .inset_0()
            .id("session-menu-root")
            .role(Role::Menu)
            .aria_label(t.tr("More actions", "更多操作"))
            .track_focus(&focus)
            .child(panel);
        if state.read(cx).in_split {
            let y = rect.y + split_top + scroll.offset().y.as_f32();
            let sub = rect.submenu(y, w, h, row_h);
            let mut panel = sub
                .surface(t)
                .id("split-submenu")
                .role(Role::Menu)
                .aria_label(t.tr("Open in split view", "在分屏中打开"))
                .p(px(MENU_PADDING))
                .overflow_y_scroll();
            for (index, item) in menu.sides.iter().copied().enumerate() {
                panel = panel.child(menu_item(item, menu.items.len() + index, &state, t, cx));
            }
            container = container.child(panel);
        }
        container
            .capture_key_down(cx.listener(move |this, event, window, cx| {
                this.menu_key(&menu, &state, event, window, cx)
            }))
            .into_any_element()
    }
}

fn menu_row_height(t: Theme) -> f32 {
    (t.ui + 13.).max(32.)
}

fn separator(t: Theme) -> gpui::Div {
    div()
        .mx(px(3.))
        .my(px(5.))
        .h(px(1.))
        .flex_shrink_0()
        .bg(t.c("border-soft"))
}

fn menu_item(
    item: Item,
    index: usize,
    state: &Entity<MenuState>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let selected = state.read(cx).selected == Some(item.command);
    let submenu = item.command == Command::Split;
    let expanded = submenu && state.read(cx).in_split;
    let destructive = matches!(item.command, Command::Stop | Command::Delete);
    let glyph_color = if destructive {
        t.c("danger")
    } else {
        t.c("icon-default")
    };
    let side = matches!(item.command, Command::Right | Command::Below);
    let mut button = row()
        .id(("session-menu", index))
        .role(Role::MenuItem)
        .aria_label(item.title)
        .w_full()
        .h(px(menu_row_height(t)))
        .px(px(8.))
        .gap(px(10.))
        .rounded(px(6.))
        .line_height(px(18.))
        .when(destructive, |r| r.text_color(t.c("danger")))
        .when(selected || expanded, |r| r.bg(t.c("bg-hover")))
        .when(selected, |r| r.aria_active_descendant())
        .when(submenu, |r| r.aria_expanded(expanded))
        .child(icon(item.glyph, 15., glyph_color))
        .child(div().min_w_0().flex_1().truncate().child(item.title));
    if submenu {
        button = button.child(icon("ArrowRight01Icon", 14., t.c("icon-default")));
    } else if let Some(caption) = item.caption() {
        button = button.aria_keyshortcuts(caption.clone()).child(
            div()
                .flex_shrink_0()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-tertiary"))
                .child(caption),
        );
    }
    let hover = state.clone();
    button = button.on_mouse_move(move |_, _, cx| {
        let next = item.disabled.is_none().then_some(item.command);
        let split = side || submenu;
        if hover.read(cx).selected != next || hover.read(cx).in_split != split {
            hover.update(cx, |s, cx| {
                s.in_split = split;
                s.selected = next;
                cx.notify();
            });
        }
    });
    if let Some(reason) = item.disabled {
        button = button
            .opacity(0.4)
            .aria_description(reason)
            .tooltip(move |window, cx| Tooltip::new(reason).build(window, cx));
    } else {
        let state = state.clone();
        button = button.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if submenu {
                state.update(cx, |s, cx| {
                    s.in_split = true;
                    s.selected = None;
                    cx.notify();
                });
            } else if item.command != Command::Stop
                || event.is_keyboard()
                || state.read(cx).opened.elapsed() >= STOP_GUARD
            {
                this.run_session_item(item.command, window, cx);
            }
        }));
    }
    col()
        .flex_shrink_0()
        .when(item.separator, |group| group.child(separator(t)))
        .child(button)
}

#[cfg(test)]
mod tests {
    use super::super::sample_theme;
    use super::*;

    fn command(menu: &Menu, keystroke: &'static str) -> Option<Command> {
        let key = Keystroke::parse(keystroke).unwrap();
        menu.items
            .iter()
            .find(|i| i.activated_by(&key, None))
            .map(|i| i.command)
    }

    #[test]
    fn row_and_header_expose_only_their_own_actions() {
        let t = sample_theme(false);
        let session = Session::blank("example".into(), t);
        let row = Menu::for_session(&session, t, Placement::default());
        assert_eq!(command(&row, "u"), Some(Command::Read));
        assert_eq!(command(&row, "p"), Some(Command::Pin));
        assert_eq!(command(&row, "ctrl-p"), None);
        assert!(row.items.iter().any(|i| i.command == Command::Split));
        assert!(!row.items.iter().any(|i| i.command == Command::Terminal));

        let visible = Menu::for_session(
            &session,
            t,
            Placement {
                shown: true,
                visible: true,
                ..Default::default()
            },
        );
        assert_eq!(command(&visible, "u"), None);
        assert!(!visible.items.iter().any(|i| i.command == Command::Split));
        assert_eq!(
            next_item(&visible.items, Some(Command::Pin), false),
            Some(Command::Rename)
        );

        for split in [true, false] {
            let header = Menu::for_session(
                &session,
                t,
                Placement {
                    in_header: true,
                    split,
                    shown: true,
                    visible: true,
                    ..Default::default()
                },
            );
            assert_eq!(header.items[0].command, Command::Rename);
            assert_eq!(command(&header, "r"), Some(Command::Rename));
            assert_eq!(command(&header, "u"), None);
            assert_eq!(
                header.items.iter().any(|i| i.command == Command::Leave),
                !split
            );
            assert!(header.items.iter().any(|i| i.command == Command::Terminal));
        }
    }

    #[test]
    fn pending_changes_disable_management_shortcuts_but_sending_only_blocks_archive() {
        let t = sample_theme(true);
        let session = Session::blank(String::new(), t);
        let saving = Menu::for_session(
            &session,
            t,
            Placement {
                change_blocked: Some("Saving"),
                ..Default::default()
            },
        );
        for key in ["a", "p", "r"] {
            assert_eq!(command(&saving, key), None);
        }
        let sending = Menu::for_session(
            &session,
            t,
            Placement {
                sending: true,
                ..Default::default()
            },
        );
        assert_eq!(command(&sending, "a"), None);
        assert_eq!(command(&sending, "r"), Some(Command::Rename));
        assert_eq!(command(&sending, "p"), Some(Command::Pin));
    }

    #[test]
    fn disabled_actions_cannot_be_invoked_with_accelerators_or_enter() {
        let t = sample_theme(true);
        let mut session = Session::blank(String::new(), t);
        session.waiting = true;
        let pending = Menu::for_session(
            &session,
            t,
            Placement {
                has_older: true,
                can_split: [false, true],
                ..Default::default()
            },
        );
        assert_eq!(command(&pending, "a"), None);
        assert_eq!(command(&pending, "e"), None);
        assert_eq!(command(&pending, "backspace"), None);
        assert_eq!(next_item(&pending.items, None, true), Some(Command::Stop));
        assert_eq!(next_item(&pending.sides, None, false), Some(Command::Below));
        assert!(
            !pending.sides[0]
                .activated_by(&Keystroke::parse("enter").unwrap(), Some(Command::Right))
        );
        session.waiting = false;
        session.queue.pending.insert(0, "draft".into());
        let queued = Menu::for_session(&session, t, Placement::default());
        assert_eq!(command(&queued, "a"), None);
        assert_eq!(command(&queued, "e"), Some(Command::Export));
        session.queue.pending.clear();
        let idle = Menu::for_session(&session, t, Placement::default());
        assert_eq!(command(&idle, "a"), Some(Command::Archive));
        assert_eq!(
            next_item(&idle.items, Some(Command::Archive), false),
            Some(Command::Pin)
        );
        assert_eq!(next_item(&idle.sides, None, true), None);
    }

    #[test]
    fn tall_menus_clear_the_window_controls_and_flip_submenus_at_the_right_edge() {
        let left = MenuRect::fit(gpui::point(px(-2.), px(0.)), 640., 600., 224., 710.);
        assert_eq!((left.x, left.y, left.height), (5., 40., 555.));
        let sub = left.submenu(582., 640., 600., 32.);
        assert!(sub.x > left.x + left.width);
        assert_eq!(sub.y + sub.height, 595.);
        let right = MenuRect::fit(gpui::point(px(930.), px(684.)), 960., 690., 224., 355.);
        assert_eq!(right.x + right.width, 955.);
        assert_eq!(right.y + right.height, 685.);
        let sub = right.submenu(right.y, 960., 690., 32.);
        assert!(sub.x + sub.width < right.x);
    }

    #[test]
    fn live_menu_enables_real_session_actions_without_preview_copy() {
        let t = sample_theme(true);
        let mut session = Session::blank("/project".into(), t);
        let draft = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                change_blocked: Some("请等待会话保存完成。"),
                ..Default::default()
            },
        );
        let find =
            |menu: &Menu, cmd: Command| menu.items.iter().find(|i| i.command == cmd).copied();
        assert_eq!(
            find(&draft, Command::CopyId).unwrap().disabled,
            Some("请等待会话保存完成。")
        );
        assert_eq!(command(&draft, "f"), None);
        assert_eq!(command(&draft, "u"), None);
        assert_eq!(
            find(&draft, Command::Delete).unwrap().disabled,
            Some("请使用“归档”将会话移出侧栏。")
        );

        let saved_row = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                ..Default::default()
            },
        );
        assert_eq!(
            find(&saved_row, Command::Regenerate).unwrap().disabled,
            None
        );
        assert_eq!(command(&saved_row, "f"), Some(Command::Fork));
        assert_eq!(command(&saved_row, "u"), Some(Command::Read));
        assert_eq!(find(&saved_row, Command::Handoff).unwrap().disabled, None);
        assert!(find(&saved_row, Command::ForkSame).is_none());

        session.running = true;
        let busy_row = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                ..Default::default()
            },
        );
        assert!(
            find(&busy_row, Command::Handoff)
                .unwrap()
                .disabled
                .is_some()
        );
        session.running = false;

        session.worktree = Some(crate::composer::worktree::SessionWorktree {
            branch: "kettu/feat".into(),
            path: "/project/.wt".into(),
            cwd: Some("/project/.wt/app".into()),
            base: "main".into(),
            state: "ready".into(),
        });
        assert_eq!(session.workspace_folder(), Some("/project/.wt/app"));
        let wt_header = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                in_header: true,
                ..Default::default()
            },
        );
        assert_eq!(
            find(&wt_header, Command::Fork).unwrap().title,
            "复制到新工作树"
        );
        assert_eq!(
            find(&wt_header, Command::ForkSame).unwrap().title,
            "复制到当前工作树"
        );
        assert_eq!(find(&wt_header, Command::ForkSame).unwrap().disabled, None);
        assert!(find(&wt_header, Command::ShowInParent).is_none());

        let child_menu = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                parent_session: Some(0),
                ..Default::default()
            },
        );
        let parent_item = find(&child_menu, Command::ShowInParent).unwrap();
        assert_eq!(parent_item.title, "在父会话中显示");
        assert_eq!(parent_item.disabled, None);

        let wt_ready = find(&wt_header, Command::WorktreeInfo).unwrap();
        assert_eq!(wt_ready.glyph, "GitForkIcon");
        assert_eq!(wt_ready.title, "工作树详情");
        assert_eq!(wt_ready.disabled, None);

        session.worktree.as_mut().unwrap().state = "setup-failed".into();
        let wt_failed = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                ..Default::default()
            },
        );
        let failed_item = find(&wt_failed, Command::WorktreeInfo).unwrap();
        assert_eq!(failed_item.glyph, "AlertCircleIcon");
        assert_eq!(failed_item.title, "工作树详情（初始化失败）");
        assert_eq!(failed_item.disabled, None);

        let wt_offline = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                disconnected: true,
                ..Default::default()
            },
        );
        assert!(
            find(&wt_offline, Command::WorktreeInfo)
                .unwrap()
                .disabled
                .is_some()
        );

        session.worktree = None;
        let no_wt = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                ..Default::default()
            },
        );
        assert!(find(&no_wt, Command::WorktreeInfo).is_none());
    }
}
