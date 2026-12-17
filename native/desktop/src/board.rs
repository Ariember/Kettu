mod logs;
mod model;
mod project;
mod rows;
mod sections;
mod state;
mod widgets;

use crate::{
    Workbench,
    ui::{Theme, col, icon},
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
        let session = &self.sessions[self.active];
        self.board.sync(self.active, session, cx);
        self.board.project = self
            .panes
            .board_project(&session.project)
            .unwrap_or_default();
        self.board.demo = self.board_demo_artifacts();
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
            || !session.messages.is_empty()
            || session.context_percent.is_some()
        {
            board = board.child(self.board_project_card(width, cx));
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
            cx.processor(|this, ix: usize, _, cx| this.board_row(ix, cx)),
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

    fn board_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(&row) = self.board.rows.get(ix) else {
            return div().into_any_element();
        };
        let inner = match row {
            Row::Header(id) => self.board_header(id, cx),
            Row::Git => self.board_git(cx),
            Row::Item(index) => self.board_item(index, cx),
            Row::Demo(index) => self.board_demo_row(index, cx),
            Row::Drawer(id) => self.board_drawer(id, cx),
            Row::Plan => self.board_plan(cx),
            Row::Step(index) => self.board_step(index),
        };
        div()
            .w_full()
            .min_w_0()
            .when(matches!(row, Row::Git | Row::Item(_) | Row::Demo(_)), |d| {
                d.px(px(6.)).pb(px(1.))
            })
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
