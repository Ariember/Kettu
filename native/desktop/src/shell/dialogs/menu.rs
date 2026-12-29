mod delete_dialog;

use crate::{
    Page, Pane, Session, Workbench,
    actions::Overlay,
    host::live::Status,
    keys::matches_binding,
    market_live::slots::Entry as SlotEntry,
    settings::combo_to_caps,
    sidebar::{
        agent_mark_color,
        selection::{
            PinScope, session_pin_scope, supports_project_pin, unselected_listed_subsession_count,
        },
    },
    ui::{
        MENU_PADDING, Theme, col, icon,
        motion::{self, Fill, GlideFill},
        row,
    },
};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, FontWeight, KeyDownEvent,
    Keystroke, MouseButton, Pixels, Point, Role, ScrollHandle, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const TOP_CLEARANCE: f32 = 40.;
const SEPARATOR: f32 = 11.;
const STOP_GUARD: Duration = Duration::from_millis(250);
const INLINE_PLUGIN_FITS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Submenu {
    Pin,
    Split,
    SplitPane,
    ExportAs,
    PluginMore,
}

impl Submenu {
    fn trigger(self) -> Command {
        match self {
            Self::Pin => Command::PinMenu,
            Self::Split => Command::Split,
            Self::SplitPane => Command::SplitPane,
            Self::ExportAs => Command::ExportAs,
            Self::PluginMore => Command::PluginMore,
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Pin => 204.,
            Self::Split => 196.,
            Self::SplitPane => 216.,
            Self::ExportAs | Self::PluginMore => 236.,
        }
    }

    fn aria_label(self, t: Theme) -> &'static str {
        match self {
            Self::Pin => t.tr("Pin", "置顶"),
            Self::Split => t.tr("Open in split view", "在分屏中打开"),
            Self::SplitPane => t.tr("Split pane", "分屏窗格"),
            Self::ExportAs => t.tr("Export as", "导出为"),
            Self::PluginMore => t.tr("More from plugins", "更多插件操作"),
        }
    }

    fn element_id(self) -> &'static str {
        match self {
            Self::Pin => "pin-submenu",
            Self::Split => "split-submenu",
            Self::SplitPane => "split-pane-submenu",
            Self::ExportAs => "export-submenu",
            Self::PluginMore => "plugin-actions-submenu",
        }
    }

    fn scroll_id(self) -> &'static str {
        match self {
            Self::Pin => "pin-submenu-scroll",
            Self::Split => "split-submenu-scroll",
            Self::SplitPane => "split-pane-submenu-scroll",
            Self::ExportAs => "export-submenu-scroll",
            Self::PluginMore => "plugin-actions-submenu-scroll",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Open,
    Retry,
    Rename,
    Regenerate,
    Pin,
    PinMenu,
    PinProject,
    PinGlobal,
    Unpin,
    Read,
    Remind,
    Fork,
    ForkSame,
    Handoff,
    NewSession,
    ShowInParent,
    Split,
    Right,
    Below,
    SplitPane,
    SplitNext,
    SplitPrev,
    SplitSwap,
    SplitCloseOthers,
    SplitClose,
    Terminal,
    WorktreeInfo,
    NewInWorktree,
    RemoveWorktree,
    Insights,
    RestartAgent,
    RefreshModels,
    CopyId,
    Export,
    ExportAs,
    PluginExport(usize),
    PluginMore,
    PluginAction(usize),
    Leave,
    Stop,
    Restore,
    Archive,
    ArchiveAll,
    ArchiveAlone,
    Delete,
    QuickDelete,
    // Multi-session commands
    MultiRead,
    MultiUnread,
    MultiPin,
    MultiPinProject,
    MultiPinGlobal,
    MultiUnpin,
    MultiStop,
    MultiArchive,
    MultiArchiveAll,
    MultiArchiveAlone,
    MultiDelete,
    MultiQuickDelete,
}

impl Command {
    fn opens_submenu(self) -> Option<Submenu> {
        match self {
            Self::PinMenu => Some(Submenu::Pin),
            Self::Split => Some(Submenu::Split),
            Self::SplitPane => Some(Submenu::SplitPane),
            Self::ExportAs => Some(Submenu::ExportAs),
            Self::PluginMore => Some(Submenu::PluginMore),
            _ => None,
        }
    }

    fn is_destructive(self) -> bool {
        matches!(
            self,
            Self::Stop
                | Self::Delete
                | Self::QuickDelete
                | Self::MultiStop
                | Self::MultiDelete
                | Self::MultiQuickDelete
        )
    }

    fn is_stop(self) -> bool {
        matches!(self, Self::Stop | Self::MultiStop)
    }

    fn quick_delete_variant(self) -> Option<Self> {
        match self {
            Self::Delete => Some(Self::QuickDelete),
            Self::MultiDelete => Some(Self::MultiQuickDelete),
            _ => None,
        }
    }
}

#[derive(Clone)]
struct Item {
    command: Command,
    glyph: &'static str,
    title: SharedString,
    trailing: Option<SharedString>,
    description: Option<SharedString>,
    binding: Option<&'static str>,
    disabled: Option<&'static str>,
    separator: bool,
}

impl Item {
    fn new(
        command: Command,
        glyph: &'static str,
        title: impl Into<SharedString>,
        binding: Option<&'static str>,
    ) -> Self {
        Self {
            command,
            glyph,
            title: title.into(),
            trailing: None,
            description: None,
            binding,
            disabled: None,
            separator: false,
        }
    }

    fn trailing(mut self, label: Option<SharedString>) -> Self {
        self.trailing = label;
        self
    }

    fn description(mut self, desc: Option<SharedString>) -> Self {
        self.description = desc;
        self
    }

    fn disabled(mut self, reason: Option<&'static str>) -> Self {
        self.disabled = reason;
        self
    }

    fn separated(mut self) -> Self {
        self.separator = true;
        self
    }

    fn caption(&self) -> Option<String> {
        let binding = self.binding?;
        if cfg!(target_os = "macos") && binding == "Backspace" {
            return Some("⌫".to_string());
        }
        Some(combo_to_caps(binding).join(if cfg!(target_os = "macos") { "" } else { "+" }))
    }

    fn matches_quick_delete(&self, stroke: &Keystroke) -> bool {
        self.disabled.is_none()
            && self.command.quick_delete_variant().is_some()
            && (matches_binding(stroke, "Mod+Backspace") || matches_binding(stroke, "Mod+Delete"))
    }

    fn activated_by(&self, stroke: &Keystroke, selected: Option<Command>) -> bool {
        if self.disabled.is_some()
            || (self.command == Command::Open && selected.is_some_and(|item| item != self.command))
        {
            return false;
        }
        let matches = |key| matches_binding(stroke, key);
        self.binding.is_some_and(matches)
            || self.binding == Some("Backspace") && matches("Delete")
            || self.command == Command::Below && matches("Shift+Mod+|")
            || selected == Some(self.command)
                && (matches("Enter")
                    || matches("Space")
                    || self.command.opens_submenu().is_some() && matches("Right"))
    }
}

#[derive(Default)]
struct Placement {
    is_live: bool,
    can_remind: bool,
    disconnected: bool,
    in_header: bool,
    split: bool,
    shown: bool,
    visible: bool,
    export_blocked: Option<&'static str>,
    sending: bool,
    sub_sessions: usize,
    parent_session: Option<usize>,
    change_blocked: Option<&'static str>,
    can_split: [bool; 2],
    export_formats: Vec<SlotEntry>,
    plugin_actions: Vec<SlotEntry>,
}

struct Menu {
    in_header: bool,
    header_label: Option<SharedString>,
    multi_targets: Vec<usize>,
    items: Vec<Item>,
    pin_items: Vec<Item>,
    sides: [Item; 2],
    split_pane_items: Vec<Item>,
    export_items: Vec<Item>,
    plugin_more_items: Vec<Item>,
    export_formats: Vec<SlotEntry>,
    plugin_actions: Vec<SlotEntry>,
}

fn reusable_worktree(
    session: &Session,
) -> Option<crate::composer::worktree::ExistingWorktreeSelection> {
    if session.live.is_child()
        || session.live.is_scratch()
        || !matches!(
            session.live.source.origin.as_deref(),
            None | Some("user" | "routine")
        )
    {
        return None;
    }
    let worktree = session
        .worktree
        .as_ref()
        .filter(|tree| tree.is_usable_existing())?;
    Some(crate::composer::worktree::ExistingWorktreeSelection {
        path: worktree.path.clone(),
        branch: worktree.branch.clone(),
    })
}

fn can_remove_worktree(session: &Session) -> bool {
    session.has_live_worktree()
        && session
            .worktree
            .as_ref()
            .is_some_and(|wt| matches!(wt.state.as_str(), "ready" | "setup-failed" | "missing"))
}

fn build_pin_items(session: &Session, t: Theme, disabled: Option<&'static str>) -> Vec<Item> {
    use Command::*;
    if !session.live.can_pin() {
        return vec![
            Item::new(Pin, "PinIcon", t.tr("Pin", "置顶"), Some("P")).disabled(disabled.or_else(
                || {
                    Some(t.tr(
                        "Only top-level sessions can be pinned.",
                        "只能置顶顶层会话。",
                    ))
                },
            )),
        ];
    }
    if !supports_project_pin(session) {
        let item = if session.pinned {
            Item::new(Pin, "PinOffIcon", t.tr("Unpin", "取消置顶"), Some("P"))
        } else {
            Item::new(Pin, "PinIcon", t.tr("Pin", "置顶"), Some("P"))
        };
        return vec![item.disabled(disabled)];
    }
    match session_pin_scope(session) {
        Some(PinScope::Project) => vec![
            Item::new(Unpin, "PinOffIcon", t.tr("Unpin", "取消置顶"), Some("P")).disabled(disabled),
            Item::new(
                PinGlobal,
                "PinIcon",
                t.tr("Pin to top", "全局置顶"),
                Some("Shift+P"),
            )
            .disabled(disabled),
        ],
        Some(PinScope::Global) => vec![
            Item::new(Unpin, "PinOffIcon", t.tr("Unpin", "取消置顶"), Some("P")).disabled(disabled),
            Item::new(
                PinProject,
                "FolderPinIcon",
                t.tr("Pin to project", "置顶到项目"),
                Some("Shift+P"),
            )
            .disabled(disabled),
        ],
        None => vec![
            Item::new(
                PinProject,
                "FolderPinIcon",
                t.tr("Pin to project", "置顶到项目"),
                Some("P"),
            )
            .disabled(disabled),
            Item::new(
                PinGlobal,
                "PinIcon",
                t.tr("Pin to top", "全局置顶"),
                Some("Shift+P"),
            )
            .disabled(disabled),
        ],
    }
}

fn build_split_items(t: Theme, can_split: [bool; 2]) -> [Item; 2] {
    use Command::*;
    [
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
        let enabled = can_split[usize::from(side.command == Below)];
        side.disabled((!enabled).then_some(t.tr("No room in the window", "窗口空间不足")))
    })
}

fn build_split_pane_items(t: Theme) -> Vec<Item> {
    use Command::*;
    vec![
        Item::new(
            SplitNext,
            "ArrowRight01Icon",
            t.tr("Focus next pane", "切换到下一窗格"),
            None,
        ),
        Item::new(
            SplitPrev,
            "ArrowLeft01Icon",
            t.tr("Focus previous pane", "切换到上一窗格"),
            None,
        ),
        Item::new(
            SplitSwap,
            "ArrowDataTransferHorizontalIcon",
            t.tr("Swap with other pane", "与另一窗格交换"),
            None,
        ),
        Item::new(
            SplitCloseOthers,
            "Maximize01Icon",
            t.tr("Close other panes", "关闭其他分屏"),
            None,
        )
        .separated(),
        Item::new(
            SplitClose,
            "Cancel01Icon",
            t.tr("Close pane", "关闭当前分屏"),
            None,
        ),
    ]
}

impl Menu {
    fn submenu_items(&self, submenu: Submenu) -> &[Item] {
        match submenu {
            Submenu::Pin => &self.pin_items,
            Submenu::Split => &self.sides,
            Submenu::SplitPane => &self.split_pane_items,
            Submenu::ExportAs => &self.export_items,
            Submenu::PluginMore => &self.plugin_more_items,
        }
    }

    fn new(app: &Workbench, id: usize, in_header: bool, window: &Window) -> Self {
        if !in_header
            && app.sessions[id].live.source.origin.as_deref() != Some("subagent")
            && let Some(targets) = app.multi_session_targets_for(id)
        {
            return Self::for_multi(app, targets);
        }
        let shown = app.active == id || app.split.contains(id);
        let sub_sessions = unselected_listed_subsession_count(&[id], &app.sessions);
        Self::for_session(
            &app.sessions[id],
            app.theme,
            Placement {
                is_live: app.live.is_some(),
                can_remind: app.can_set_sidebar_reminder(id),
                disconnected: app.live.is_some() && !app.services_ready(),
                in_header,
                split: app.split.is_split(),
                shown,
                visible: app.page == Page::Chat && shown,
                export_blocked: app.conversation_export_blocker(id),
                sending: app.host.as_ref().is_some_and(|host| host.sending(id)),
                sub_sessions,
                parent_session: app.parent_session(id),
                change_blocked: app.session_change_blocker(id),
                can_split: [false, true]
                    .map(|below| !shown && app.can_open_session_in_split(id, below, window)),
                export_formats: app.conversation_export_formats(),
                plugin_actions: app.session_menu_plugin_items(id),
            },
        )
    }

    fn for_multi(app: &Workbench, targets: Vec<usize>) -> Self {
        let sessions: Vec<&Session> = targets
            .iter()
            .filter_map(|&idx| app.sessions.get(idx))
            .collect();
        let all_visible = targets
            .iter()
            .all(|&idx| app.page == Page::Chat && (app.active == idx || app.split.contains(idx)));
        let any_sending = targets
            .iter()
            .any(|&idx| app.host.as_ref().is_some_and(|h| h.sending(idx)));
        let any_blocked = targets
            .iter()
            .find_map(|&idx| app.session_change_blocker(idx));
        let sub_sessions = unselected_listed_subsession_count(&targets, &app.sessions);
        Self::for_multi_sessions(
            &sessions,
            targets,
            app.theme,
            app.live.is_some(),
            all_visible,
            any_sending,
            any_blocked,
            sub_sessions,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn for_multi_sessions(
        sessions: &[&Session],
        targets: Vec<usize>,
        t: Theme,
        is_live: bool,
        all_visible: bool,
        any_sending: bool,
        change_blocked: Option<&'static str>,
        sub_sessions: usize,
    ) -> Self {
        use Command::*;
        let count = sessions.len();
        let header_label = Some(SharedString::from(if t.zh {
            format!("已选 {count} 个会话")
        } else {
            format!("{count} sessions")
        }));
        let mut items = Vec::new();

        // Group 1: Read/Unread + Pinning (only what applies to every selected session).
        let all_unread = !sessions.is_empty() && sessions.iter().all(|s| s.unread);
        let read_item = if all_unread {
            Item::new(
                MultiRead,
                "ViewIcon",
                t.tr("Mark as read", "标为已读"),
                Some("U"),
            )
        } else {
            Item::new(
                MultiUnread,
                "ViewIcon",
                t.tr("Mark as unread", "标为未读"),
                Some("U"),
            )
        }
        .disabled(
            all_visible
                .then_some(t.tr("Selected sessions are in view.", "所选会话当前均可见。"))
                .or(if is_live { change_blocked } else { None }),
        );
        items.push(read_item);

        let all_top_level = !sessions.is_empty() && sessions.iter().all(|s| s.live.can_pin());
        if all_top_level {
            let all_project = sessions.iter().all(|s| supports_project_pin(s));
            let all_pinned = sessions.iter().all(|s| session_pin_scope(s).is_some());
            let all_unpinned = sessions.iter().all(|s| session_pin_scope(s).is_none());
            if all_pinned {
                items.push(
                    Item::new(MultiUnpin, "PinOffIcon", t.tr("Unpin", "取消置顶"), None)
                        .disabled(change_blocked),
                );
                if all_project
                    && sessions
                        .iter()
                        .all(|s| session_pin_scope(s) == Some(PinScope::Project))
                {
                    items.push(
                        Item::new(
                            MultiPinGlobal,
                            "PinIcon",
                            t.tr("Pin to top", "全局置顶"),
                            None,
                        )
                        .disabled(change_blocked),
                    );
                } else if all_project
                    && sessions
                        .iter()
                        .all(|s| session_pin_scope(s) == Some(PinScope::Global))
                {
                    items.push(
                        Item::new(
                            MultiPinProject,
                            "FolderPinIcon",
                            t.tr("Pin to project", "置顶到项目"),
                            None,
                        )
                        .disabled(change_blocked),
                    );
                }
            } else if all_unpinned {
                if all_project {
                    items.push(
                        Item::new(
                            MultiPinProject,
                            "FolderPinIcon",
                            t.tr("Pin to project", "置顶到项目"),
                            None,
                        )
                        .disabled(change_blocked),
                    );
                    items.push(
                        Item::new(
                            MultiPinGlobal,
                            "PinIcon",
                            t.tr("Pin to top", "全局置顶"),
                            None,
                        )
                        .disabled(change_blocked),
                    );
                } else {
                    items.push(
                        Item::new(MultiPin, "PinIcon", t.tr("Pin", "置顶"), None)
                            .disabled(change_blocked),
                    );
                }
            }
        }

        // Group 2: Stop / Archive / Delete.
        let ending = items.len();
        let all_running = !sessions.is_empty() && sessions.iter().all(|s| s.running || s.waiting);
        let none_running =
            !sessions.is_empty() && sessions.iter().all(|s| !s.running && !s.waiting);

        if all_running {
            let stop_label = if t.zh {
                format!("停止 {count} 个会话")
            } else {
                format!("Stop {count} sessions")
            };
            items.push(Item::new(
                MultiStop,
                "StopCircleIcon",
                stop_label,
                Some("Mod+."),
            ));
        }

        let archive_blocked = change_blocked.or_else(|| {
            sessions
                .iter()
                .find_map(|s| s.archive_blocker(any_sending, t))
        });
        if sub_sessions > 0 {
            items.push(
                Item::new(
                    MultiArchiveAll,
                    "Archive01Icon",
                    t.tr("Archive all", "归档全部"),
                    Some("A"),
                )
                .disabled(archive_blocked),
            );
            let alone_label = if t.zh {
                format!("仅归档这 {count} 个")
            } else {
                format!("Archive {count} alone")
            };
            items.push(
                Item::new(
                    MultiArchiveAlone,
                    "Archive01Icon",
                    alone_label,
                    Some("Shift+A"),
                )
                .disabled(archive_blocked),
            );
        } else {
            let archive_label = if t.zh {
                format!("归档 {count} 个会话")
            } else {
                format!("Archive {count} sessions")
            };
            items.push(
                Item::new(MultiArchive, "Archive01Icon", archive_label, Some("A"))
                    .disabled(archive_blocked),
            );
        }

        if none_running {
            let delete_blocked = change_blocked.or_else(|| {
                sessions
                    .iter()
                    .find_map(|s| s.delete_blocker(any_sending, t))
            });
            let delete_label = if t.zh {
                format!("删除 {count} 个会话…")
            } else {
                format!("Delete {count} sessions…")
            };
            items.push(
                Item::new(MultiDelete, "Delete02Icon", delete_label, Some("Backspace"))
                    .disabled(delete_blocked),
            );
        }

        if ending < items.len() {
            items[ending].separator = true;
        }

        Self {
            in_header: false,
            header_label,
            multi_targets: targets,
            items,
            pin_items: Vec::new(),
            sides: build_split_items(t, [false; 2]),
            split_pane_items: Vec::new(),
            export_items: Vec::new(),
            plugin_more_items: Vec::new(),
            export_formats: Vec::new(),
            plugin_actions: Vec::new(),
        }
    }

    fn for_session(session: &Session, t: Theme, place: Placement) -> Self {
        use Command::*;
        let in_header = place.in_header;
        let running = session.running || session.waiting;
        if session.live.source.origin.as_deref() == Some("subagent") {
            let mut items = vec![
                Item::new(
                    Open,
                    "LinkSquare01Icon",
                    t.tr("Open", "打开"),
                    Some("Enter"),
                )
                .disabled(place.visible.then_some(t.tr("Already open", "已打开"))),
            ];
            if place.parent_session.is_some() {
                items.push(
                    Item::new(
                        ShowInParent,
                        "ArrowTurnBackwardIcon",
                        t.tr("Show in parent", "在父会话中显示"),
                        None,
                    )
                    .separated(),
                );
            }
            if place.visible {
                let leave = if place.split { SplitClose } else { Leave };
                items.push(
                    Item::new(
                        leave,
                        "Cancel01Icon",
                        t.tr("Leave session", "离开会话"),
                        Some("Mod+W"),
                    )
                    .separated(),
                );
            }
            return Self {
                in_header,
                items,
                header_label: None,
                multi_targets: vec![],
                pin_items: vec![],
                sides: build_split_items(t, [false; 2]),
                split_pane_items: vec![],
                export_items: vec![],
                plugin_more_items: vec![],
                export_formats: vec![],
                plugin_actions: vec![],
            };
        }
        let unavailable = Some(t.tr(
            "Unavailable in the isolated preview.",
            "隔离预览暂不支持此操作。",
        ));
        let retry_item = (place.is_live
            && !running
            && !session.archived
            && matches!(
                session.host_info.status,
                Some(Status::Failed | Status::AuthRequired)
            ))
        .then(|| {
            Item::new(Retry, "RefreshIcon", t.tr("Retry", "重试"), Some("T")).disabled(
                place
                    .disconnected
                    .then_some(t.tr("Host disconnected", "主机已断开")),
            )
        });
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
        let built_pins = build_pin_items(session, t, place.change_blocked);
        let pin_submenu_items = if !in_header && built_pins.len() > 1 {
            built_pins.clone()
        } else {
            Vec::new()
        };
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
                            Some(Status::Starting | Status::Running | Status::AwaitingPermission)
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
        let split_pane_items = if place.split && place.shown {
            build_split_pane_items(t)
        } else {
            Vec::new()
        };

        let mut items = Vec::new();
        if let Some(retry) = retry_item {
            items.push(retry);
        }
        let had_retry = !items.is_empty();
        if in_header {
            let mut first_rename = rename;
            if had_retry {
                first_rename = first_rename.separated();
            }
            items.push(first_rename);
            items.push(regenerate);
            items.extend(built_pins);
            items.push(fork);
            if let Some(same) = fork_same {
                items.push(same);
            }
            items.push(handoff);
            if !split_pane_items.is_empty() {
                items.push(
                    Item::new(
                        SplitPane,
                        "Layout2ColumnIcon",
                        t.tr("Split pane", "分屏窗格"),
                        None,
                    )
                    .separated(),
                );
                items.push(Item::new(
                    Terminal,
                    "ComputerTerminal01Icon",
                    t.tr("Open terminal here", "在此打开终端"),
                    Some("Ctrl+`"),
                ));
            } else {
                items.push(
                    Item::new(
                        Terminal,
                        "ComputerTerminal01Icon",
                        t.tr("Open terminal here", "在此打开终端"),
                        Some("Ctrl+`"),
                    )
                    .separated(),
                );
            }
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
            let mut pin_entry = if pin_submenu_items.is_empty() {
                built_pins
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| Item::new(Pin, "PinIcon", t.tr("Pin", "置顶"), Some("P")))
            } else {
                Item::new(PinMenu, "PinIcon", t.tr("Pin", "置顶"), None)
                    .disabled(place.change_blocked)
            };
            if had_retry {
                pin_entry = pin_entry.separated();
            }
            items.extend([
                pin_entry,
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
            ]);
            if place.can_remind {
                items.push(Item::new(
                    Remind,
                    "Clock01Icon",
                    t.tr("Remind me later", "稍后提醒"),
                    None,
                ));
            }
            items.push(fork.separated());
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
            } else if !split_pane_items.is_empty() {
                items.push(
                    Item::new(
                        SplitPane,
                        "Layout2ColumnIcon",
                        t.tr("Split pane", "分屏窗格"),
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
        if place.is_live && !session.live.is_draft() && !session.archived {
            let unavailable = place
                .disconnected
                .then_some(t.tr("Host disconnected", "主机已断开"));
            items.push(
                Item::new(
                    Insights,
                    "ChartLineData01Icon",
                    t.tr("Session details", "会话详情"),
                    None,
                )
                .separated()
                .disabled(unavailable),
            );
            items.push(
                Item::new(
                    RefreshModels,
                    "RefreshIcon",
                    t.tr("Refresh models", "刷新模型"),
                    None,
                )
                .disabled(unavailable),
            );
            items.push(
                Item::new(
                    RestartAgent,
                    "RepeatIcon",
                    t.tr("Restart agent", "重启智能体"),
                    None,
                )
                .disabled(unavailable),
            );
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
            if reusable_worktree(session).is_some() {
                items.push(
                    Item::new(
                        NewInWorktree,
                        "Add01Icon",
                        t.tr("New session in this worktree", "在此工作树中新建会话"),
                        None,
                    )
                    .disabled(
                        place
                            .disconnected
                            .then_some(t.tr("Host disconnected.", "主机已断开连接。")),
                    ),
                );
            }
            if !session.archived && can_remove_worktree(session) {
                items.push(
                    Item::new(
                        RemoveWorktree,
                        "FolderRemoveIcon",
                        t.tr("Remove worktree…", "移除工作树…"),
                        None,
                    )
                    .disabled(
                        place
                            .disconnected
                            .then_some(t.tr("Local host is disconnected.", "本机主机已断开连接。")),
                    ),
                );
            }
        }
        items.push(
            Item::new(
                Export,
                "Download04Icon",
                t.tr("Export conversation…", "导出对话…"),
                Some("E"),
            )
            .disabled(place.export_blocked),
        );
        let export_items: Vec<Item> = place
            .export_formats
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let trailing = (!entry.plugin_name.trim().is_empty())
                    .then(|| SharedString::from(entry.plugin_name.clone()));
                let desc = entry
                    .description
                    .as_deref()
                    .filter(|d| !d.trim().is_empty())
                    .map(|d| SharedString::from(d.to_owned()));
                Item::new(
                    PluginExport(idx),
                    crate::export::plugin_export_icon_glyph(entry.icon.as_deref()),
                    entry.title.clone(),
                    None,
                )
                .trailing(trailing)
                .description(desc)
                .disabled(place.export_blocked)
            })
            .collect();
        if !export_items.is_empty() {
            items.push(
                Item::new(
                    ExportAs,
                    "FileExportIcon",
                    t.tr("Export as", "导出为"),
                    None,
                )
                .disabled(place.export_blocked),
            );
        }

        let plugin_action_disabled = place
            .disconnected
            .then_some(t.tr("Host disconnected", "主机已断开"));
        let mut built_plugin_items: Vec<Item> = place
            .plugin_actions
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let trailing = (!entry.plugin_name.trim().is_empty())
                    .then(|| SharedString::from(entry.plugin_name.clone()));
                let desc = entry
                    .description
                    .as_deref()
                    .filter(|d| !d.trim().is_empty())
                    .map(|d| SharedString::from(d.to_owned()));
                Item::new(
                    PluginAction(idx),
                    crate::sidebar::plugins::plugin_icon_glyph(entry.icon.as_deref()),
                    entry.title.clone(),
                    None,
                )
                .trailing(trailing)
                .description(desc)
                .disabled(plugin_action_disabled)
            })
            .collect();
        let plugin_more_items = if built_plugin_items.is_empty() {
            Vec::new()
        } else if built_plugin_items.len() <= INLINE_PLUGIN_FITS {
            built_plugin_items[0].separator = true;
            items.extend(built_plugin_items);
            Vec::new()
        } else {
            items.push(
                Item::new(
                    PluginMore,
                    "PuzzleIcon",
                    t.tr("More from plugins", "更多插件操作"),
                    None,
                )
                .separated()
                .disabled(plugin_action_disabled),
            );
            built_plugin_items
        };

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
        let archive_disabled = place
            .change_blocked
            .or_else(|| session.archive_blocker(place.sending, t));
        if !session.archived {
            if place.sub_sessions > 0 {
                items.push(
                    Item::new(
                        ArchiveAll,
                        "Archive01Icon",
                        t.tr("Archive all", "归档全部"),
                        Some("A"),
                    )
                    .disabled(archive_disabled),
                );
                items.push(
                    Item::new(
                        ArchiveAlone,
                        "Archive01Icon",
                        t.tr("Archive alone", "仅归档此会话"),
                        Some("Shift+A"),
                    )
                    .disabled(archive_disabled),
                );
            } else {
                items.push(
                    Item::new(Archive, "Archive01Icon", t.tr("Archive", "归档"), Some("A"))
                        .disabled(archive_disabled),
                );
            }
        } else if place.is_live {
            items.push(
                Item::new(Restore, "Undo02Icon", t.tr("Restore", "恢复"), Some("A")).disabled(
                    place
                        .disconnected
                        .then_some(t.tr("Connect to local services first.", "请先连接本机服务。"))
                        .or(place.change_blocked),
                ),
            );
        }
        let delete_disabled = if place.is_live {
            if session.is_draft() {
                None
            } else if place.disconnected {
                Some(t.tr("Connect to local services first.", "请先连接本机服务。"))
            } else {
                session
                    .delete_blocker(place.sending, t)
                    .or(place.change_blocked)
            }
        } else {
            session.delete_blocker(place.sending, t)
        };
        let delete_label = if session.is_draft() {
            t.tr("Clear draft…", "清除草稿…")
        } else {
            t.tr("Delete…", "删除…")
        };
        items.push(
            Item::new(Delete, "Delete02Icon", delete_label, Some("Backspace"))
                .disabled(delete_disabled),
        );
        items[ending].separator = true;
        let sides = build_split_items(t, place.can_split);
        Self {
            in_header,
            header_label: None,
            multi_targets: Vec::new(),
            items,
            pin_items: pin_submenu_items,
            sides,
            split_pane_items,
            export_items,
            plugin_more_items,
            export_formats: place.export_formats,
            plugin_actions: place.plugin_actions,
        }
    }
}

struct MenuState {
    focus: FocusHandle,
    scroll: ScrollHandle,
    sub_scroll: ScrollHandle,
    highlight: GlideFill,
    sub_highlight: GlideFill,
    selected: Option<Command>,
    submenu: Option<Submenu>,
    opened: Instant,
}

fn next_item(items: &[Item], current: Option<Command>, backwards: bool) -> Option<Command> {
    if items.is_empty() {
        return None;
    }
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

    fn submenu(self, y: f32, w: f32, h: f32, width: f32, natural_height: f32) -> Self {
        let right = self.x + self.width + 2.;
        let x = if right + width + MENU_PADDING <= w {
            right
        } else {
            self.x - 2. - width
        };
        let height = natural_height.max(MENU_PADDING * 2.);
        Self::fit(gpui::point(px(x), px(y)), w, h, width, height)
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
            .rounded(crate::ui::menu_radius())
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

    fn run_session_item(
        &mut self,
        command: Command,
        menu: &Menu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, in_header) = match self.overlay {
            Some(Overlay::Session(id, _)) => (id, false),
            Some(Overlay::SessionMore(id, _)) => (id, true),
            _ => return,
        };
        match command {
            Command::Retry => {
                self.retry_failed_session(id, window, cx);
            }
            Command::Insights => {
                self.dismiss(window, cx);
                if self.active != id || self.page != Page::Chat {
                    self.open_session(id, window, cx);
                }
                self.toggle_thread_insights(id, cx);
            }
            Command::RestartAgent => {
                self.dismiss(window, cx);
                self.request_session_restart(id, cx);
            }
            Command::RefreshModels => {
                self.dismiss(window, cx);
                self.refresh_session_models(id, cx);
            }
            Command::Rename => self.rename_session(id, in_header, window, cx),
            Command::Remind => {
                if let Some(Overlay::Session(_, at)) = self.overlay {
                    // The reminder popup belongs to the sidebar. Dismiss would also close the drawer.
                    self.overlay = None;
                    self.open_sidebar_reminder(id, at, cx);
                }
            }
            Command::Regenerate => {
                if self.regenerate_live_session_title(id, cx) {
                    self.dismiss(window, cx);
                }
            }
            Command::Pin => {
                self.toggle_session_pin(id, cx);
                self.dismiss(window, cx);
            }
            Command::PinProject => {
                self.pin_session_with_scope(id, true, Some(PinScope::Project), cx);
                self.dismiss(window, cx);
            }
            Command::PinGlobal => {
                self.pin_session_with_scope(id, true, Some(PinScope::Global), cx);
                self.dismiss(window, cx);
            }
            Command::Unpin => {
                self.pin_session_with_scope(id, false, None, cx);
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
            Command::NewInWorktree => {
                if let Some(selection) = reusable_worktree(&self.sessions[id]) {
                    self.dismiss(window, cx);
                    self.open_new_session_in_worktree(
                        self.sessions[id].project.clone(),
                        selection,
                        window,
                        cx,
                    );
                }
            }
            Command::Handoff => self.open_handoff(id, window, cx),
            Command::NewSession | Command::Leave => {
                let project = self.sessions[id].project.clone();
                self.new_session(Some(project), window, cx);
            }
            Command::Open => self.open_session(id, window, cx),
            Command::ShowInParent => self.show_in_parent(id, window, cx),
            Command::Terminal => {
                self.focus_split(id, window, cx);
                self.dismiss(window, cx);
                self.show_pane(Some(Pane::Terminal), cx);
            }
            Command::WorktreeInfo => {
                self.dismiss(window, cx);
                self.open_session_worktree_info(id, window, cx);
            }
            Command::RemoveWorktree => {
                self.dismiss(window, cx);
                self.open_session_worktree_remove(id, window, cx);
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
            Command::SplitNext => {
                self.dismiss(window, cx);
                self.focus_split_step(1, window, cx);
            }
            Command::SplitPrev => {
                self.dismiss(window, cx);
                self.focus_split_step(-1, window, cx);
            }
            Command::SplitSwap => {
                let size = window.viewport_size();
                let rect =
                    self.layout
                        .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
                let visible = self.visible_split_sessions(rect.content, rect.height);
                let target = if id != self.active && visible.contains(&self.active) {
                    Some(self.active)
                } else {
                    visible.iter().position(|&s| s == id).and_then(|pos| {
                        (visible.len() > 1).then(|| visible[(pos + 1) % visible.len()])
                    })
                };
                self.dismiss(window, cx);
                if let Some(other) = target {
                    self.swap_split_sessions(id, other, cx);
                }
            }
            Command::SplitCloseOthers => {
                self.close_other_splits(id, window, cx);
            }
            Command::SplitClose => {
                self.close_split(id, window, cx);
            }
            Command::Stop => {
                self.dismiss(window, cx);
                self.stop_session(id, window, cx);
            }
            Command::Export => {
                self.dismiss(window, cx);
                self.export_conversation(id, window, cx);
            }
            Command::PluginExport(idx) => {
                if let Some(entry) = menu.export_formats.get(idx).cloned() {
                    self.dismiss(window, cx);
                    self.export_conversation_in_plugin_format(id, entry, window, cx);
                }
            }
            Command::PluginAction(idx) => {
                if let Some(entry) = menu.plugin_actions.get(idx).cloned()
                    && let Some(host_session_id) = self
                        .sessions
                        .get(id)
                        .and_then(|s| s.live.session_key())
                        .map(str::to_owned)
                {
                    self.dismiss(window, cx);
                    let subject = crate::sidebar::plugins::session_menu_subject(&host_session_id);
                    self.invoke_plugin_slot(entry, subject, window, cx);
                }
            }
            Command::Restore => {
                self.dismiss(window, cx);
                self.restore_live_session(id, cx);
            }
            Command::Archive | Command::ArchiveAlone => {
                self.archive_session_with_subs(id, false, window, cx);
            }
            Command::ArchiveAll => {
                self.archive_session_with_subs(id, true, window, cx);
            }
            Command::Delete => {
                self.request_delete_sessions(vec![id], false, window, cx);
            }
            Command::QuickDelete => {
                self.request_delete_sessions(vec![id], true, window, cx);
            }
            // Multi-session actions
            Command::MultiRead => {
                self.batch_mark_unread_sessions(&menu.multi_targets, false, cx);
                self.dismiss(window, cx);
            }
            Command::MultiUnread => {
                self.batch_mark_unread_sessions(&menu.multi_targets, true, cx);
                self.dismiss(window, cx);
            }
            Command::MultiPin => {
                self.batch_pin_sessions(&menu.multi_targets, true, None, cx);
                self.dismiss(window, cx);
            }
            Command::MultiPinProject => {
                self.batch_pin_sessions(&menu.multi_targets, true, Some(PinScope::Project), cx);
                self.dismiss(window, cx);
            }
            Command::MultiPinGlobal => {
                self.batch_pin_sessions(&menu.multi_targets, true, Some(PinScope::Global), cx);
                self.dismiss(window, cx);
            }
            Command::MultiUnpin => {
                self.batch_pin_sessions(&menu.multi_targets, false, None, cx);
                self.dismiss(window, cx);
            }
            Command::MultiStop => {
                self.batch_stop_sessions(&menu.multi_targets, window, cx);
            }
            Command::MultiArchive | Command::MultiArchiveAll => {
                self.batch_archive_sessions(&menu.multi_targets, true, window, cx);
            }
            Command::MultiArchiveAlone => {
                self.batch_archive_sessions(&menu.multi_targets, false, window, cx);
            }
            Command::MultiDelete => {
                self.request_delete_sessions(menu.multi_targets.clone(), false, window, cx);
            }
            Command::MultiQuickDelete => {
                self.request_delete_sessions(menu.multi_targets.clone(), true, window, cx);
            }
            Command::PinMenu
            | Command::Split
            | Command::SplitPane
            | Command::ExportAs
            | Command::PluginMore => {}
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
        let active_submenu = state.read(cx).submenu;
        let items = match active_submenu {
            Some(sub) => menu.submenu_items(sub),
            None => &menu.items[..],
        };
        let selected = state.read(cx).selected;
        if matches("Esc") || (active_submenu.is_some() && matches("Left")) {
            let drawer_escape = self.layout.drawer
                && matches!(self.overlay, Some(Overlay::Session(..)))
                && matches("Esc");
            if drawer_escape
                && (event.is_held
                    || self.dismiss_session_delete_dialog(cx)
                    || self.dismiss_session_controls_dialog(cx)
                    || self.close_session_browser_panel(cx))
            {
                return;
            }
            if let Some(sub) = active_submenu {
                state.update(cx, |s, cx| {
                    s.submenu = None;
                    s.selected = Some(sub.trigger());
                    cx.notify();
                });
            } else if drawer_escape {
                self.overlay = None;
                if let Some(drawer) = &self.layout.sidebar_focus {
                    drawer.focus(window, cx);
                }
                cx.notify();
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
                if let Some(index) = items.iter().position(|item| Some(item.command) == next) {
                    if active_submenu.is_some() {
                        s.sub_scroll.scroll_to_item(index);
                    } else {
                        let offset = usize::from(menu.in_header || menu.header_label.is_some());
                        s.scroll.scroll_to_item(index + offset);
                    }
                }
                cx.notify();
            });
            return;
        }
        if event.is_held {
            return;
        }
        // Quick delete (`Mod+Backspace` / `Mod+Delete`) takes priority over plain `Backspace`.
        if let Some(quick_cmd) = items.iter().find_map(|item| {
            item.matches_quick_delete(stroke)
                .then(|| item.command.quick_delete_variant())
                .flatten()
        }) {
            self.run_session_item(quick_cmd, menu, window, cx);
            return;
        }
        // Top-level pin accelerators (`P` / `Shift+P`) run directly even when folded in Pin submenu.
        if active_submenu.is_none()
            && !menu.pin_items.is_empty()
            && let Some(pin_item) = menu
                .pin_items
                .iter()
                .find(|item| item.disabled.is_none() && item.binding.is_some_and(matches))
        {
            self.run_session_item(pin_item.command, menu, window, cx);
            return;
        }
        let Some(item) = items
            .iter()
            .find(|item| item.activated_by(stroke, selected))
        else {
            return;
        };
        if let Some(sub) = item.command.opens_submenu() {
            let sub_items = menu.submenu_items(sub);
            state.update(cx, |s, cx| {
                s.submenu = Some(sub);
                s.selected = next_item(sub_items, None, false);
                s.sub_scroll.scroll_to_item(0);
                cx.notify();
            });
        } else {
            self.run_session_item(item.command, menu, window, cx);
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
        let menu = Arc::new(Menu::new(self, id, in_header, window));
        let viewport = window.viewport_size();
        let (w, h) = (viewport.width.as_f32(), viewport.height.as_f32());
        let state_key = if in_header {
            ("session-more-menu-state", id)
        } else {
            ("session-menu-state", id)
        };
        let state = window.use_keyed_state(state_key, cx, |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            MenuState {
                focus,
                scroll: ScrollHandle::new(),
                sub_scroll: ScrollHandle::new(),
                highlight: GlideFill::default(),
                sub_highlight: GlideFill::default(),
                selected: None,
                submenu: None,
                opened: Instant::now(),
            }
        });
        let row_h = menu_row_height(t);
        let heading = if in_header {
            58. + SEPARATOR
        } else if menu.header_label.is_some() {
            28.
        } else {
            0.
        };
        let mut height = heading + MENU_PADDING * 2.;
        let mut pin_top = 0.;
        let mut split_top = 0.;
        let mut split_pane_top = 0.;
        let mut export_as_top = 0.;
        let mut plugin_more_top = 0.;
        for item in &menu.items {
            if item.separator {
                height += SEPARATOR;
            }
            match item.command {
                Command::PinMenu => pin_top = height - MENU_PADDING,
                Command::Split => split_top = height - MENU_PADDING,
                Command::SplitPane => split_pane_top = height - MENU_PADDING,
                Command::ExportAs => export_as_top = height - MENU_PADDING,
                Command::PluginMore => plugin_more_top = height - MENU_PADDING,
                _ => {}
            }
            height += row_h;
        }
        let width = if in_header { 272. } else { 228. };
        let rect = MenuRect::fit(at, w, h, width * t.ui_scale(), height);
        let main_overflows = height > rect.height + 1.;
        let scroll = state.read(cx).scroll.clone();
        let sub_scroll = state.read(cx).sub_scroll.clone();
        let focus = state.read(cx).focus.clone();
        let mut list = col()
            .id("session-menu-list")
            .size_full()
            .p(px(MENU_PADDING))
            .when(main_overflows, |el| {
                el.pr(px(MENU_PADDING + crate::ui::SCROLLBAR_WIDTH))
            })
            .overflow_y_scroll()
            .track_scroll(&scroll);
        if in_header {
            let (mark, agent, model) = self.session_agent_model(id);
            let session = &self.sessions[id];
            let model = if session.live.source.origin.as_deref() == Some("subagent") {
                session
                    .host_info
                    .usage
                    .as_ref()
                    .and_then(|usage| usage.tokens.as_ref())
                    .map(|tok| tok.total)
                    .or(session.host_info.context_used)
                    .map(|n| {
                        format!(
                            "{} tokens",
                            crate::composer::format_live_tokens(
                                n,
                                t.zh,
                                self.settings.usage_token_unit
                            )
                        )
                    })
                    .unwrap_or_else(|| t.tr("Subagent", "子智能体").into())
            } else {
                model
            };
            list = list.child(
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
        } else if let Some(label) = menu.header_label.clone() {
            list = list.child(
                row()
                    .flex_shrink_0()
                    .h(px(28.))
                    .px(px(8.))
                    .text_size(px(t.ui - 1.5))
                    .font_weight(crate::ui::text_medium(&label))
                    .text_color(t.c("text-tertiary"))
                    .child(label),
            );
        }
        for (index, item) in menu.items.iter().cloned().enumerate() {
            list = list.child(menu_item(item, index, None, &menu, &state, t, cx));
        }

        let panel = rect
            .surface(t)
            .id("session-menu-panel")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(state.read(cx).highlight.layer(Fill::Menu, t))
            .child(list)
            .when(main_overflows, |el| {
                el.child(crate::ui::scrollbar("session-menu-scroll", &scroll, t))
            });

        let mut container = div()
            .absolute()
            .inset_0()
            .id("session-menu-root")
            .role(Role::Menu)
            .aria_label(t.tr("More actions", "更多操作"))
            .track_focus(&focus)
            .child(motion::enter(
                panel,
                ("session-menu-enter", id),
                (0., -4.),
                150,
                t,
            ));
        if let Some(active_sub) = state.read(cx).submenu {
            let sub_items = menu.submenu_items(active_sub);
            if !sub_items.is_empty() {
                let trigger_top = match active_sub {
                    Submenu::Pin => pin_top,
                    Submenu::Split => split_top,
                    Submenu::SplitPane => split_pane_top,
                    Submenu::ExportAs => export_as_top,
                    Submenu::PluginMore => plugin_more_top,
                };
                let extra_h = sub_items.iter().filter(|i| i.separator).count() as f32 * SEPARATOR;
                let y = rect.y + trigger_top + scroll.offset().y.as_f32();
                let sub_natural_h = sub_items.len() as f32 * row_h + extra_h + MENU_PADDING * 2.;
                let sub = rect.submenu(y, w, h, active_sub.width() * t.ui_scale(), sub_natural_h);
                let sub_overflows = sub_natural_h > sub.height + 1.;
                let mut sub_list = col()
                    .id(active_sub.element_id())
                    .size_full()
                    .p(px(MENU_PADDING))
                    .when(sub_overflows, |el| {
                        el.pr(px(MENU_PADDING + crate::ui::SCROLLBAR_WIDTH))
                    })
                    .overflow_y_scroll()
                    .track_scroll(&sub_scroll);
                for (index, item) in sub_items.iter().cloned().enumerate() {
                    sub_list = sub_list.child(menu_item(
                        item,
                        menu.items.len() + index,
                        Some(active_sub),
                        &menu,
                        &state,
                        t,
                        cx,
                    ));
                }
                let sub_panel = sub
                    .surface(t)
                    .id("session-submenu")
                    .role(Role::Menu)
                    .aria_label(active_sub.aria_label(t))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(state.read(cx).sub_highlight.layer(Fill::Menu, t))
                    .child(sub_list)
                    .when(sub_overflows, |el| {
                        el.child(crate::ui::scrollbar(active_sub.scroll_id(), &sub_scroll, t))
                    });
                let dx = if sub.x < rect.x { 4. } else { -4. };
                container = container.child(motion::enter(
                    sub_panel,
                    ("session-submenu-enter", active_sub as usize),
                    (dx, 0.),
                    150,
                    t,
                ));
            }
        }
        let menu_for_keys = menu.clone();
        container
            .capture_key_down(cx.listener(move |this, event, window, cx| {
                this.menu_key(&menu_for_keys, &state, event, window, cx)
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
    in_submenu: Option<Submenu>,
    menu: &Arc<Menu>,
    state: &Entity<MenuState>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let selected = state.read(cx).selected == Some(item.command);
    let opens_sub = item.command.opens_submenu();
    let expanded = opens_sub.is_some() && state.read(cx).submenu == opens_sub;
    let destructive = item.command.is_destructive();
    let glyph_color = if destructive {
        t.c("danger")
    } else {
        t.c("icon-default")
    };
    let line = if item.command == Command::ShowInParent {
        crate::ui::test_target(row(), "session-show-in-parent")
    } else {
        row()
    };
    let mut button = line
        .id(("session-menu", index))
        .role(Role::MenuItem)
        .aria_label(item.title.clone())
        .w_full()
        .h(px(menu_row_height(t)))
        .px(px(8.))
        .gap(px(10.))
        .rounded(crate::ui::menu_item_radius())
        .line_height(px(18.))
        .when(item.disabled.is_none(), |r| r.cursor_pointer())
        .when(destructive, |r| r.text_color(t.c("danger")))
        .when(selected || expanded, |r| {
            let state = state.read(cx);
            let fill = if in_submenu.is_some() {
                &state.sub_highlight
            } else {
                &state.highlight
            };
            r.child(fill.target())
        })
        .when(selected, |r| r.aria_active_descendant())
        .when(opens_sub.is_some(), |r| r.aria_expanded(expanded))
        .child(icon(item.glyph, 15., glyph_color))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(item.title.clone()),
        );
    if opens_sub.is_some() {
        button = button.child(icon("ArrowRight01Icon", 14., t.c("icon-default")));
    } else if let Some(trailing) = item.trailing.clone() {
        button = button.child(
            div()
                .flex_shrink_0()
                .max_w(px(84.))
                .truncate()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("text-tertiary"))
                .child(trailing),
        );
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
    let item_cmd = item.command;
    let item_disabled = item.disabled;
    button = button.on_mouse_move(move |_, _, cx| {
        let next = item_disabled.is_none().then_some(item_cmd);
        let next_sub =
            in_submenu.or_else(|| item_disabled.is_none().then_some(opens_sub).flatten());
        if hover.read(cx).selected != next || hover.read(cx).submenu != next_sub {
            hover.update(cx, |s, cx| {
                if s.submenu != next_sub {
                    s.sub_scroll.scroll_to_item(0);
                }
                s.submenu = next_sub;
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
        if let Some(desc) = item.description.clone() {
            button = button.tooltip(move |window, cx| Tooltip::new(desc.clone()).build(window, cx));
        }
        let state = state.clone();
        let menu = menu.clone();
        button = button.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if let Some(sub) = opens_sub {
                let sub_items = menu.submenu_items(sub);
                state.update(cx, |s, cx| {
                    s.submenu = Some(sub);
                    s.selected = next_item(sub_items, None, false);
                    s.sub_scroll.scroll_to_item(0);
                    cx.notify();
                });
            } else if !item_cmd.is_stop()
                || event.is_keyboard()
                || state.read(cx).opened.elapsed() >= STOP_GUARD
            {
                let effective = if (event.modifiers().platform || event.modifiers().control)
                    && let Some(quick) = item_cmd.quick_delete_variant()
                {
                    quick
                } else {
                    item_cmd
                };
                this.run_session_item(effective, &menu, window, cx);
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
        if let Some(quick) = menu.items.iter().find_map(|i| {
            i.matches_quick_delete(&key)
                .then(|| i.command.quick_delete_variant())
                .flatten()
        }) {
            return Some(quick);
        }
        if let Some(pin) = menu
            .pin_items
            .iter()
            .find(|i| i.disabled.is_none() && i.binding.is_some_and(|b| matches_binding(&key, b)))
        {
            return Some(pin.command);
        }
        menu.items
            .iter()
            .find(|i| i.activated_by(&key, None))
            .map(|i| i.command)
    }

    #[test]
    fn reminders_are_available_in_supported_sidebar_menus_only() {
        let t = sample_theme(false);
        let session = Session::new("example".into(), "Example", "CodexMark", Vec::new());
        for (can_remind, in_header, expected) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let menu = Menu::for_session(
                &session,
                t,
                Placement {
                    is_live: true,
                    can_remind,
                    in_header,
                    ..Default::default()
                },
            );
            assert_eq!(
                menu.items
                    .iter()
                    .any(|item| item.command == Command::Remind),
                expected
            );
        }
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
            assert_eq!(command(&header, "e"), Some(Command::Export));
            assert_eq!(command(&header, "u"), None);
            assert_eq!(
                header.items.iter().any(|i| i.command == Command::Leave),
                !split
            );
            assert_eq!(
                header.items.iter().any(|i| i.command == Command::SplitPane),
                split
            );
            assert!(header.items.iter().any(|i| i.command == Command::Terminal));
        }
    }

    #[test]
    fn split_pane_submenu_exposes_focus_swap_and_close_actions() {
        let t = sample_theme(true);
        let session = Session::blank("/project".into(), t);
        let menu = Menu::for_session(
            &session,
            t,
            Placement {
                split: true,
                shown: true,
                visible: true,
                ..Default::default()
            },
        );
        assert!(menu.items.iter().any(|i| i.command == Command::SplitPane));
        assert!(!menu.items.iter().any(|i| i.command == Command::Split));
        let sub_cmds: Vec<Command> = menu.split_pane_items.iter().map(|i| i.command).collect();
        assert_eq!(
            sub_cmds,
            vec![
                Command::SplitNext,
                Command::SplitPrev,
                Command::SplitSwap,
                Command::SplitCloseOthers,
                Command::SplitClose,
            ]
        );
    }

    #[test]
    fn pending_changes_disable_management_shortcuts_but_sending_only_blocks_archive_and_delete() {
        let t = sample_theme(true);
        let mut session = Session::blank("/project".into(), t);
        session.live.bind_test_hierarchy("s1", None, false);
        let saving = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                change_blocked: Some("Saving"),
                ..Default::default()
            },
        );
        for key in ["a", "p", "r", "backspace"] {
            assert_eq!(command(&saving, key), None);
        }
        let sending = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                sending: true,
                ..Default::default()
            },
        );
        assert_eq!(command(&sending, "a"), None);
        assert_eq!(command(&sending, "backspace"), None);
        assert_eq!(command(&sending, "r"), Some(Command::Rename));
        assert_eq!(command(&sending, "p"), Some(Command::PinProject));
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
                export_blocked: Some("请先加载更早的消息再导出。"),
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
        assert_eq!(command(&idle, "backspace"), Some(Command::Delete));
        assert_eq!(command(&idle, "delete"), Some(Command::Delete));
        let quick_key = if cfg!(target_os = "macos") {
            "cmd-backspace"
        } else {
            "ctrl-backspace"
        };
        assert_eq!(command(&idle, quick_key), Some(Command::QuickDelete));
        assert_eq!(
            next_item(&idle.items, Some(Command::Archive), false),
            Some(Command::Delete)
        );
        assert_eq!(
            next_item(&idle.items, Some(Command::Delete), false),
            Some(Command::Pin)
        );
        assert_eq!(next_item(&idle.sides, None, true), None);
    }

    #[test]
    fn tall_menus_clear_the_window_controls_and_flip_submenus_at_the_right_edge() {
        let left = MenuRect::fit(gpui::point(px(-2.), px(0.)), 640., 600., 224., 710.);
        assert_eq!((left.x, left.y, left.height), (5., 40., 555.));
        let sub = left.submenu(
            582.,
            640.,
            600.,
            Submenu::Split.width(),
            2. * 32. + MENU_PADDING * 2.,
        );
        assert!(sub.x > left.x + left.width);
        assert_eq!(sub.y + sub.height, 595.);
        let right = MenuRect::fit(gpui::point(px(930.), px(684.)), 960., 690., 224., 355.);
        assert_eq!(right.x + right.width, 955.);
        assert_eq!(right.y + right.height, 685.);
        let sub = right.submenu(
            right.y,
            960.,
            690.,
            Submenu::Split.width(),
            2. * 32. + MENU_PADDING * 2.,
        );
        assert!(sub.x + sub.width < right.x);

        // Tall plugin submenus clamp within the viewport so scrolling kicks in cleanly.
        let tall_sub = left.submenu(
            40.,
            640.,
            400.,
            Submenu::ExportAs.width(),
            20. * 32. + MENU_PADDING * 2.,
        );
        assert_eq!(tall_sub.y, TOP_CLEARANCE);
        assert_eq!(tall_sub.height, 400. - TOP_CLEARANCE - MENU_PADDING);
    }

    #[test]
    fn live_menu_enables_real_session_actions_including_delete_subsessions_and_worktree_remove() {
        let t = sample_theme(true);
        let mut session = Session::blank("/project".into(), t);
        let find =
            |menu: &Menu, cmd: Command| menu.items.iter().find(|i| i.command == cmd).cloned();

        // Draft sessions can still be cleared via Delete even while save-dependent ops are disabled.
        let draft = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                change_blocked: Some("请等待会话保存完成。"),
                ..Default::default()
            },
        );
        assert_eq!(
            find(&draft, Command::CopyId).unwrap().disabled,
            Some("请等待会话保存完成。")
        );
        assert_eq!(command(&draft, "f"), None);
        assert_eq!(command(&draft, "u"), None);
        assert_eq!(find(&draft, Command::Delete).unwrap().disabled, None);
        assert_eq!(find(&draft, Command::Delete).unwrap().title, "清除草稿…");

        session.live.bind_test_hierarchy("saved-1", None, false);
        let saved_row = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                sub_sessions: 2,
                ..Default::default()
            },
        );
        assert_eq!(
            find(&saved_row, Command::Regenerate).unwrap().disabled,
            None
        );
        assert_eq!(command(&saved_row, "f"), Some(Command::Fork));
        assert_eq!(command(&saved_row, "u"), Some(Command::Read));
        assert_eq!(command(&saved_row, "p"), Some(Command::PinProject));
        assert_eq!(command(&saved_row, "shift-p"), Some(Command::PinGlobal));
        assert_eq!(command(&saved_row, "a"), Some(Command::ArchiveAll));
        assert_eq!(command(&saved_row, "shift-a"), Some(Command::ArchiveAlone));
        assert_eq!(command(&saved_row, "backspace"), Some(Command::Delete));
        assert_eq!(find(&saved_row, Command::Delete).unwrap().disabled, None);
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
        assert!(find(&busy_row, Command::Delete).unwrap().disabled.is_some());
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
        assert_eq!(
            find(&wt_header, Command::NewInWorktree).unwrap().disabled,
            None
        );
        let selection = reusable_worktree(&session).unwrap();
        assert_eq!(selection.path, "/project/.wt");
        assert_eq!(selection.branch, "kettu/feat");
        assert_eq!(
            find(&wt_header, Command::RemoveWorktree).unwrap().disabled,
            None
        );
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
        assert!(
            find(&wt_offline, Command::Delete)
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
        assert!(find(&no_wt, Command::RemoveWorktree).is_none());
        assert!(find(&no_wt, Command::NewInWorktree).is_none());

        // Archived session menu offers Restore + Delete without Archive.
        session.archived = true;
        let archived_menu = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                ..Default::default()
            },
        );
        assert!(find(&archived_menu, Command::Archive).is_none());
        assert_eq!(
            find(&archived_menu, Command::Restore).unwrap().disabled,
            None
        );
        assert_eq!(
            find(&archived_menu, Command::Delete).unwrap().disabled,
            None
        );
        assert_eq!(command(&archived_menu, "a"), Some(Command::Restore));
        assert_eq!(command(&archived_menu, "backspace"), Some(Command::Delete));
    }

    #[test]
    fn multi_session_menu_exposes_shared_batch_actions_and_shortcuts() {
        let t = sample_theme(false);
        let mut s1 = Session::blank("/proj".into(), t);
        s1.live.bind_test_hierarchy("k1", None, false);
        s1.unread = true;
        let mut s2 = Session::blank("/proj".into(), t);
        s2.live.bind_test_hierarchy("k2", None, false);
        s2.unread = true;

        let menu =
            Menu::for_multi_sessions(&[&s1, &s2], vec![0, 1], t, true, false, false, None, 2);
        assert_eq!(menu.header_label.as_deref(), Some("2 sessions"));
        assert_eq!(command(&menu, "u"), Some(Command::MultiRead));
        assert!(
            menu.items
                .iter()
                .any(|i| i.command == Command::MultiPinProject)
        );
        assert!(
            menu.items
                .iter()
                .any(|i| i.command == Command::MultiPinGlobal)
        );
        assert_eq!(command(&menu, "a"), Some(Command::MultiArchiveAll));
        assert_eq!(command(&menu, "shift-a"), Some(Command::MultiArchiveAlone));
        assert_eq!(command(&menu, "backspace"), Some(Command::MultiDelete));
        let quick_key = if cfg!(target_os = "macos") {
            "cmd-backspace"
        } else {
            "ctrl-backspace"
        };
        assert_eq!(command(&menu, quick_key), Some(Command::MultiQuickDelete));

        // When all selected sessions are running, Stop appears and Delete hides.
        s1.running = true;
        s2.running = true;
        let running_menu =
            Menu::for_multi_sessions(&[&s1, &s2], vec![0, 1], t, true, false, false, None, 0);
        assert!(
            running_menu
                .items
                .iter()
                .any(|i| i.command == Command::MultiStop)
        );
        assert!(
            !running_menu
                .items
                .iter()
                .any(|i| i.command == Command::MultiDelete)
        );
    }

    #[test]
    fn conversation_export_formats_add_export_as_submenu_beside_markdown_export() {
        let t = sample_theme(false);
        let session = Session::blank("/project".into(), t);
        let fmt = SlotEntry {
            plugin_id: "acme.pdf".to_owned(),
            plugin_name: "PDF Tools".to_owned(),
            slot: "export.format".to_owned(),
            id: "pdf".to_owned(),
            key: "acme.pdf/pdf".to_owned(),
            title: "PDF (.pdf)".to_owned(),
            description: Some("Export transcript as PDF".to_owned()),
            icon: Some("file".to_owned()),
            ..Default::default()
        };
        let menu = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                export_formats: vec![fmt.clone()],
                ..Default::default()
            },
        );
        assert_eq!(command(&menu, "e"), Some(Command::Export));
        let export_ix = menu
            .items
            .iter()
            .position(|i| i.command == Command::Export)
            .unwrap();
        assert_eq!(menu.items[export_ix + 1].command, Command::ExportAs);
        assert_eq!(menu.export_items.len(), 1);
        assert_eq!(menu.export_items[0].command, Command::PluginExport(0));
        assert_eq!(menu.export_items[0].title, "PDF (.pdf)");
        assert_eq!(menu.export_items[0].trailing.as_deref(), Some("PDF Tools"));
        assert!(
            menu.items[export_ix + 1]
                .activated_by(&Keystroke::parse("right").unwrap(), Some(Command::ExportAs))
        );

        let reason = Some("Load earlier messages before exporting.");
        let blocked = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                export_blocked: reason,
                export_formats: vec![fmt],
                ..Default::default()
            },
        );
        assert_eq!(command(&blocked, "e"), None);
        assert_eq!(blocked.items[export_ix].command, Command::Export);
        assert_eq!(blocked.items[export_ix + 1].command, Command::ExportAs);
        assert_eq!(blocked.items[export_ix].disabled, reason);
        assert_eq!(blocked.items[export_ix + 1].disabled, reason);
        assert_eq!(blocked.export_items[0].disabled, reason);
        assert!(!blocked.export_items[0].activated_by(
            &Keystroke::parse("enter").unwrap(),
            Some(Command::PluginExport(0))
        ));
    }

    #[test]
    fn session_plugin_menu_items_inline_up_to_three_and_collapse_overflow() {
        let t = sample_theme(true);
        let session = Session::blank("/project".into(), t);
        let mk = |n: usize| SlotEntry {
            plugin_id: format!("acme.p{n}"),
            plugin_name: format!("Plugin {n}"),
            slot: "menu.item".to_owned(),
            id: format!("act-{n}"),
            key: format!("acme.p{n}/act-{n}"),
            title: format!("Action {n}"),
            icon: Some("sparkles".to_owned()),
            ..Default::default()
        };

        let inline_menu = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                plugin_actions: vec![mk(1), mk(2), mk(3)],
                ..Default::default()
            },
        );
        assert!(inline_menu.plugin_more_items.is_empty());
        let first_ix = inline_menu
            .items
            .iter()
            .position(|i| i.command == Command::PluginAction(0))
            .unwrap();
        assert!(inline_menu.items[first_ix].separator);
        assert_eq!(
            inline_menu.items[first_ix + 2].command,
            Command::PluginAction(2)
        );
        assert_eq!(inline_menu.items[first_ix + 3].command, Command::Archive);
        assert!(inline_menu.items[first_ix + 3].separator);

        let overflow_menu = Menu::for_session(
            &session,
            t,
            Placement {
                is_live: true,
                plugin_actions: vec![mk(1), mk(2), mk(3), mk(4)],
                ..Default::default()
            },
        );
        let more_item = overflow_menu
            .items
            .iter()
            .find(|i| i.command == Command::PluginMore)
            .expect("overflow collapses into PluginMore");
        assert!(more_item.separator);
        assert_eq!(overflow_menu.plugin_more_items.len(), 4);
        assert!(more_item.activated_by(
            &Keystroke::parse("right").unwrap(),
            Some(Command::PluginMore)
        ));

        let subject = crate::sidebar::plugins::session_menu_subject("sess_real_42");
        assert_eq!(
            subject,
            serde_json::json!({ "kind": "session", "id": "sess_real_42" })
        );
    }
}
