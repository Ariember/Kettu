mod live;
mod logs;
mod model;
mod plugin_status;
mod project;
mod rows;
mod sections;
mod state;
mod widgets;

use crate::{
    Pane, Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{AnyElement, Context, FontWeight, Window, div, list, prelude::*, px};
use gpui_component::scroll::Scrollbar;
pub(crate) use state::BoardState;
use state::Row;

#[derive(Default)]
pub(crate) struct ProjectInfo {
    pub(crate) path: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) ahead: usize,
    pub(crate) behind: usize,
    pub(crate) changed: usize,
    pub(crate) insertions: usize,
    pub(crate) deletions: usize,
}

pub(crate) struct DemoArtifact {
    pub(crate) title: String,
    pub(crate) icon: &'static str,
    pub(crate) version: &'static str,
    pub(crate) is_deck: bool,
}

impl Workbench {
    pub(crate) fn render_board(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let active = self.active;
        if self.live.is_some() {
            self.sync_live_board(active, cx);
        }
        let session = &self.sessions[active];
        self.board.sync(active, session, cx);
        let bg_error = if self.live.is_some() {
            let key = self.live_board_row_key(active);
            let row_state = key
                .as_ref()
                .and_then(|k| self.live_board.row_for(active, k));
            let tasks = row_state.map(|r| r.tasks.as_slice()).unwrap_or(&[]);
            let host = self.host.as_ref();
            self.board.sync_background(tasks, |anchor| {
                host.and_then(|h| h.message_index(active, anchor))
            });
            row_state
                .and_then(|r| r.error.as_deref())
                .map(|code| crate::host::live::label(code, t))
        } else {
            self.board.sync_background(&[], |_| None);
            None
        };
        if self.live.is_some() {
            self.sync_live_board_git(active, window, cx);
        } else {
            let session = &self.sessions[active];
            self.board.live_project = None;
            self.board.git_query_key = None;
            self.board.project = self
                .panes
                .board_project(&session.project)
                .unwrap_or_default();
        }
        let session = &self.sessions[active];
        self.board.demo = self.board_demo_artifacts();
        let plugin_status = plugin_status::collect_board_plugin_status(self);
        self.board.sync_plugin_status(plugin_status);
        self.board.prepare_rows(session.progress);
        if self.board.logs.is_some() {
            return self.render_board_logs(width, height, window, cx);
        }

        let mut board = col()
            .w(px(width.max(0.)))
            .h(px(height.max(0.)))
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        if !session.project.is_empty()
            || session.worktree.is_some()
            || !session.messages.is_empty()
            || session.context_percent.is_some()
        {
            board = board.child(self.board_project_card(width, window, cx));
        }
        if let Some(swarm) = session.host_info.swarm.as_ref()
            && (swarm.is_active() || !swarm.members.is_empty())
        {
            let title = if swarm.title.trim().is_empty() {
                t.tr("Agent swarm", "智能体协作群").to_owned()
            } else {
                swarm.title.clone()
            };
            let live_members = swarm.live_member_count().max(swarm.total_members);
            let running = swarm.active_count();
            let badge = if running > 0 {
                if t.zh {
                    format!("{running} 运行中")
                } else {
                    format!("{running} running")
                }
            } else if t.zh {
                format!("{live_members} 成员")
            } else if live_members == 1 {
                "1 member".to_owned()
            } else {
                format!("{live_members} members")
            };
            let (badge_bg, badge_fg) = if running > 0 {
                (t.c("success-tint"), t.c("success"))
            } else {
                (t.c("bg-hover"), t.c("text-secondary"))
            };
            board = board.child(
                div()
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        widgets::trigger("board-open-swarm", title.clone(), t)
                            .w_full()
                            .min_w_0()
                            .px(px(8.))
                            .py(px(6.))
                            .gap(px(8.))
                            .child(widgets::mark("UserMultiple02Icon", badge_bg, badge_fg))
                            .child(widgets::title(title, t))
                            .child(widgets::pill(badge, badge_bg, badge_fg, t))
                            .child(icon("ArrowUpRight01Icon", 12., t.c("text-tertiary")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_pane(Some(Pane::Swarm), cx);
                            })),
                    ),
            );
        }
        if let Some(err) = bg_error {
            board = board.child(
                row()
                    .w_full()
                    .px(px(12.))
                    .py(px(6.))
                    .gap(px(8.))
                    .bg(t.c("danger-tint"))
                    .border_b_1()
                    .border_color(t.c("danger-border"))
                    .child(widgets::hint(err, t).flex_1().text_color(t.c("danger")))
                    .child(
                        widgets::action(
                            "board-bg-error-retry",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_live_board(active, cx);
                        })),
                    ),
            );
        }
        if self.board.revision.is_none() {
            return board
                .child(widgets::hint(t.tr("Loading session…", "正在加载会话…"), t).p(px(14.)))
                .into_any_element();
        }
        if self.board.rows.is_empty() {
            return board.child(empty_board(t)).into_any_element();
        }
        let list_state = self.board.list.clone();
        let items = list(
            list_state.clone(),
            cx.processor(|this, ix: usize, window, cx| this.board_row(ix, window, cx)),
        )
        .size_full();
        board
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pt(px(4.))
                    .overflow_hidden()
                    .child(items)
                    .child(
                        div().absolute().inset_0().child(
                            Scrollbar::vertical(&list_state)
                                .id("board-scrollbar")
                                .viewport_from_layout(),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn board_row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(&row) = self.board.rows.get(ix) else {
            return div().into_any_element();
        };
        let inner = match row {
            Row::Header(id) => self.board_header(id, cx),
            Row::Git => self.board_git(cx),
            Row::BgTask(index) => self.board_bg_task(index, window, cx),
            Row::Item(index) => self.board_item(index, window, cx),
            Row::PluginStatus(index) => self.board_plugin_status_row(index, cx),
            Row::Demo(index) => self.board_demo_row(index, cx),
            Row::Drawer(id) => self.board_drawer(id, cx),
            Row::Plan => self.board_plan(cx),
            Row::Step(index) => self.board_step(index),
        };
        div()
            .w_full()
            .min_w_0()
            .when(
                matches!(
                    row,
                    Row::Git | Row::BgTask(_) | Row::Item(_) | Row::PluginStatus(_) | Row::Demo(_)
                ),
                |d| d.px(px(6.)).pb(px(1.)),
            )
            .when(ix + 1 == self.board.rows.len(), |d| d.pb(px(24.)))
            .child(inner)
            .into_any_element()
    }
}

fn empty_board(t: Theme) -> impl IntoElement {
    col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(20.))
        .text_center()
        .text_color(t.c("text-tertiary"))
        .child(icon("DashboardSquare02Icon", 20., t.c("text-tertiary")))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(t.tr("Nothing here yet", "这里还没有内容")),
        )
        .child(
            div()
                .max_w(px(280.))
                .text_size(px(t.ui - 1.))
                .line_height(px(t.ui + 5.))
                .child(t.tr(
                    "Sub-agents, background commands, GitHub references and artifacts for this session show up here.",
                    "子智能体、后台命令、关联的 GitHub PR/Issue 和这个会话写下的产物会出现在这里。",
                )),
        )
}
