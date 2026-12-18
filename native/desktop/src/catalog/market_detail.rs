mod live;

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, WindowControlArea, div, px};

use crate::Workbench;
use crate::catalog::data::{BUILTIN_TOOL_GROUPS, MarketItem, MarketKind, TileBrand};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, agent_display_name, button_base, card_surface, isolation_pill,
    item_tile, status_pill, text_medium, toggle_switch, ui_medium, verified_badge,
};
use crate::catalog::{MarketSubView, WorkflowEntryOrigin};
use crate::ui::{col, icon, row};

impl Workbench {
    pub(crate) fn render_market_item_detail(
        &mut self,
        item_id: &str,
        width: f32,
        height: f32,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let gutter_r = if width >= 760. { 14. } else { 0. };
        let avail = (width - gutter_r).max(1.);
        let side_margin = if avail >= 680. { 32. } else { 16. };
        let col_w = (avail - side_margin * 2.).clamp(1., 957.);
        let two_cols = avail >= 820.;

        let Some(item) = self
            .catalog
            .market_items
            .iter()
            .find(|x| x.id == item_id)
            .cloned()
        else {
            return div()
                .w(px(width))
                .h(px(height))
                .bg(t.c("bg-app"))
                .p(px(32.))
                .child(
                    button_base(
                        "detail-missing-back",
                        t.tr("Back to Marketplace", "返回市场"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.market_view = MarketSubView::Directory;
                        cx.notify();
                    })),
                )
                .into_any_element();
        };

        let related: Vec<MarketItem> = self
            .catalog
            .market_items
            .iter()
            .filter(|x| x.id != item.id && x.kind == item.kind && x.is_discoverable(self.demo))
            .take(3)
            .cloned()
            .collect();

        let back_lbl = t.tr("Marketplace", "市场");
        let back_bar = row()
            .justify_between()
            .child(
                row()
                    .id("mkt-detail-back")
                    .role(gpui::Role::Button)
                    .aria_label(back_lbl)
                    .h(px(28.))
                    .px(px(8.))
                    .ml(px(-6.))
                    .gap(px(4.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.market_view = MarketSubView::Directory;
                        cx.notify();
                    }))
                    .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
                    .child(back_lbl),
            )
            .child(isolation_pill(t));

        let hero = self.render_item_hero(&item, cx);
        let facts = self.render_item_facts(&item);
        let main_col = self.render_item_main_column(&item, cx);
        let side_col = self.render_item_side_column(&item, &related, cx);

        let columns = if two_cols {
            row()
                .w_full()
                .items_start()
                .gap(px(32.))
                .mt(px(8.))
                .child(main_col.flex_1().min_w_0())
                .child(side_col.w(px(276.)).flex_none())
        } else {
            col()
                .w_full()
                .gap(px(20.))
                .mt(px(8.))
                .child(main_col)
                .child(side_col)
        };

        div()
            .id("catalog-market-detail-scroll")
            .relative()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .overflow_y_scroll()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(40.))
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                div().w_full().pr(px(gutter_r)).child(
                    col()
                        .w(px(col_w))
                        .mx_auto()
                        .pt(px(36.))
                        .pb(px(64.))
                        .gap(px(16.))
                        .child(back_bar)
                        .child(hero)
                        .child(facts)
                        .child(columns),
                ),
            )
            .into_any_element()
    }

    fn render_item_hero(&self, item: &MarketItem, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let item_id = item.id;
        let item_name = item.name(t);

        let workflow_buttons = item.workflow_id.map(|wid| {
            let origin_id = item.id.to_string();
            let origin_id_2 = item.id.to_string();
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button_base(
                        "detail-wf-flowchart",
                        t.tr("Flowchart", "流程图"),
                        Some("FlowIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_workflow_run_preview(
                            wid,
                            WorkflowEntryOrigin::MarketplaceItem(origin_id.clone()),
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    button_base(
                        "detail-wf-editor",
                        t.tr("Edit workflow", "编辑工作流"),
                        Some("PencilEdit02Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_workflow_studio(
                            wid,
                            WorkflowEntryOrigin::MarketplaceItem(origin_id_2.clone()),
                            window,
                            cx,
                        );
                    })),
                )
        });

        let actions = if !item.installed {
            row()
                .flex_wrap()
                .gap(px(8.))
                .when_some(workflow_buttons, |el, wb| el.child(wb))
                .child(
                    button_base(
                        "detail-hero-install",
                        t.tr("Install", "安装"),
                        None,
                        BtnVariant::Primary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.report_host_unavailable(item_name, cx);
                    })),
                )
        } else if item.id == "theme-default" {
            row()
                .gap(px(8.))
                .child(status_pill(t, t.tr("Built-in", "内置"), PillTone::Ok))
        } else {
            row()
                .flex_wrap()
                .gap(px(8.))
                .when_some(workflow_buttons, |el, wb| el.child(wb))
                .child(
                    toggle_switch("detail-hero-switch", item.enabled, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(it) = this
                                .catalog
                                .market_items
                                .iter_mut()
                                .find(|x| x.id == item_id)
                            {
                                it.enabled = !it.enabled;
                            }
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button_base(
                        "detail-hero-uninstall",
                        t.tr("Uninstall…", "卸载…"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.report_host_unavailable(item_name, cx);
                    })),
                )
        };

        row()
            .w_full()
            .items_start()
            .justify_between()
            .flex_wrap()
            .gap(px(16.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(260.))
                    .items_start()
                    .gap(px(16.))
                    .child(item_tile(item.tile, true, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(22.))
                                            .line_height(px(28.))
                                            .font_weight(text_medium(item_name))
                                            .text_color(t.c("shell-strong"))
                                            .child(item_name),
                                    )
                                    .when(item.verified, |el| el.child(verified_badge(t)))
                                    .when(item.installed, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Installed", "已安装"),
                                            PillTone::Ok,
                                        ))
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-muted"))
                                    .child(item.publisher)
                                    .child("·")
                                    .child(item.kind.label(t)),
                            )
                            .child(
                                div()
                                    .mt(px(4.))
                                    .max_w(px(560.))
                                    .text_size(px(13.5))
                                    .line_height(px(21.))
                                    .text_color(t.c("shell-text"))
                                    .child(item.desc(t)),
                            ),
                    ),
            )
            .child(actions)
    }

    fn render_item_facts(&self, item: &MarketItem) -> Div {
        let t = self.theme;
        let works_with = if item.kind == MarketKind::Theme {
            t.tr("Kettu Workbench", "Kettu 工作台")
        } else {
            t.tr("Every agent", "所有智能体")
        };

        let cell = |label: &'static str, val: String, first: bool| {
            let w = text_medium(&val);
            col()
                .gap(px(2.))
                .when(!first, |el| {
                    el.pl(px(20.))
                        .border_l_1()
                        .border_color(t.c("border-subtle"))
                })
                .pr(px(20.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(w)
                        .text_color(t.c("shell-ink"))
                        .child(val),
                )
        };

        row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(cell(
                t.tr("Works with", "适用于"),
                works_with.to_string(),
                true,
            ))
            .child(cell(
                t.tr("How it runs", "运行方式"),
                item.runs(t).to_string(),
                false,
            ))
            .child(cell(
                t.tr("Version", "版本"),
                if item.version.is_empty() {
                    "—".to_owned()
                } else {
                    format!("v{}", item.version)
                },
                false,
            ))
            .child(cell(
                t.tr("Updated", "更新于"),
                item.updated(t).to_string(),
                false,
            ))
    }

    fn render_item_main_column(&self, item: &MarketItem, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let about_lbl = t.tr("About", "关于");
        let mut main = col().gap(px(20.)).child(
            col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(text_medium(about_lbl))
                        .text_color(t.c("shell-ink"))
                        .child(about_lbl),
                )
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(21.))
                        .text_color(t.c("shell-text"))
                        .child(item.desc(t)),
                ),
        );

        if let Some(wf_id) = item.workflow_id
            && let Some(wf) = self.catalog.workflows.iter().find(|w| w.id == wf_id)
        {
            let steps_lbl = t.tr("Steps", "步骤");
            main = main.child(
                col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(text_medium(steps_lbl))
                            .text_color(t.c("shell-ink"))
                            .child(steps_lbl),
                    )
                    .child(card_surface(t).overflow_hidden().children(
                        wf.steps.iter().enumerate().map(|(idx, step)| {
                            let sname = step.name(t);
                            row()
                                .w_full()
                                .px(px(14.))
                                .py(px(10.))
                                .gap(px(12.))
                                .when(idx > 0, |r| {
                                    r.border_t_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    row()
                                        .w(px(22.))
                                        .h(px(22.))
                                        .rounded(px(999.))
                                        .bg(t.c("bg-subtle"))
                                        .justify_center()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-muted"))
                                        .child(format!("{:02}", idx + 1)),
                                )
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(1.))
                                        .child(
                                            row()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .text_size(px(13.5))
                                                        .font_weight(text_medium(sname))
                                                        .text_color(t.c("shell-ink"))
                                                        .child(sname.to_string()),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    step.mode.label(t),
                                                    PillTone::Neutral,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-muted"))
                                                .child(step.prompt(t).to_string()),
                                        ),
                                )
                                .child(
                                    row()
                                        .gap(px(5.))
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(icon(step.agent_mark, 13., t.c("shell-ink")))
                                        .child(step.agent_label(t)),
                                )
                        }),
                    )),
            );
        }

        if item.installed && item.kind != MarketKind::Theme {
            let agents_all = ["ClaudeMark", "CodexMark", "OpenCodeMark"];
            let use_lbl = t.tr("Use in", "用于");
            main = main.child(
                col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(text_medium(use_lbl))
                            .text_color(t.c("shell-ink"))
                            .child(use_lbl),
                    )
                    .child(card_surface(t).overflow_hidden().children(
                        agents_all.into_iter().enumerate().map(|(idx, mark)| {
                            let is_on = item.agents.contains(&mark);
                            let item_id = item.id;
                            row()
                                .w_full()
                                .px(px(14.))
                                .py(px(10.))
                                .justify_between()
                                .when(idx > 0, |r| {
                                    r.border_t_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    row()
                                        .gap(px(10.))
                                        .child(icon(mark, 16., t.c("shell-ink")))
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .child(agent_display_name(mark)),
                                        ),
                                )
                                .child(toggle_switch(("detail-agent-sw", idx), is_on, t).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if let Some(it) = this
                                            .catalog
                                            .market_items
                                            .iter_mut()
                                            .find(|x| x.id == item_id)
                                        {
                                            if let Some(pos) =
                                                it.agents.iter().position(|&m| m == mark)
                                            {
                                                it.agents.remove(pos);
                                            } else {
                                                it.agents.push(mark);
                                            }
                                        }
                                        cx.notify();
                                    }),
                                ))
                        }),
                    )),
            );
        }

        main
    }

    fn render_item_side_column(
        &self,
        item: &MarketItem,
        related: &[MarketItem],
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let endpoint = item.endpoint;

        col()
            .gap(px(16.))
            .child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Publisher", "发布者")),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(item.publisher))
                                    .text_color(t.c("shell-ink"))
                                    .child(item.publisher),
                            )
                            .when(item.verified, |el| el.child(verified_badge(t))),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(t.c("bg-code-block"))
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(endpoint),
                    ),
            )
            .when(!related.is_empty(), |el| {
                el.child(
                    col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Related", "相关项")),
                        )
                        .child(card_surface(t).overflow_hidden().children(
                            related.iter().enumerate().map(|(idx, rel)| {
                                let rel_id = rel.id;
                                let rname = rel.name(t);
                                row()
                                    .id(("detail-rel", idx))
                                    .role(gpui::Role::Button)
                                    .aria_label(rname)
                                    .w_full()
                                    .px(px(12.))
                                    .py(px(9.))
                                    .gap(px(10.))
                                    .cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(move |s| s.bg(t.c("bg-hover")))
                                    .when(idx > 0, |r| {
                                        r.border_t_1().border_color(t.c("border-subtle"))
                                    })
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.catalog.market_view =
                                            MarketSubView::ItemDetail(rel_id.to_string());
                                        cx.notify();
                                    }))
                                    .child(item_tile(rel.tile, false, t))
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.))
                                                    .font_weight(text_medium(rname))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(rname),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(rel.publisher),
                                            ),
                                    )
                            }),
                        )),
                )
            })
    }

    pub(crate) fn render_builtin_kettu_detail(
        &mut self,
        width: f32,
        height: f32,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let gutter_r = if width >= 760. { 14. } else { 0. };
        let avail = (width - gutter_r).max(1.);
        let side_margin = if avail >= 680. { 32. } else { 16. };
        let col_w = (avail - side_margin * 2.).clamp(1., 920.);
        let agents_snap = self.catalog.builtin_kettu_agents;
        let back_lbl = t.tr("Marketplace", "市场");
        let use_hdr = t.tr("Use Kettu's tools in", "在各智能体中使用 Kettu 的工具");

        div()
            .id("catalog-builtin-kettu-scroll")
            .relative()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .overflow_y_scroll()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(40.))
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                div().w_full().pr(px(gutter_r)).child(
                    col()
                        .w(px(col_w))
                        .mx_auto()
                        .pt(px(36.))
                        .pb(px(56.))
                        .gap(px(18.))
                        .child(
                            row()
                                .justify_between()
                                .child(
                                    row()
                                        .id("builtin-back")
                                        .role(gpui::Role::Button)
                                        .aria_label(back_lbl)
                                        .h(px(28.))
                                        .px(px(8.))
                                        .ml(px(-6.))
                                        .gap(px(4.))
                                        .rounded(px(7.))
                                        .cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .focus_visible(move |s| {
                                            s.border_1().border_color(t.c("focus"))
                                        })
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(13.))
                                        .text_color(t.c("shell-muted"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.catalog.market_view = MarketSubView::Directory;
                                            cx.notify();
                                        }))
                                        .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
                                        .child(back_lbl),
                                )
                                .child(isolation_pill(t)),
                        )
                        .child(
                            row()
                                .items_start()
                                .gap(px(16.))
                                .child(item_tile(TileBrand::Kettu, true, t))
                                .child(
                                    col()
                                        .flex_1()
                                        .gap(px(4.))
                                        .child(
                                            row()
                                                .gap(px(8.))
                                                .child(
                                                    div()
                                                        .text_size(px(22.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("shell-strong"))
                                                        .child("Kettu"),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    t.tr("Built-in", "内置"),
                                                    PillTone::Ok,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .line_height(px(20.))
                                                .text_color(t.c("shell-muted"))
                                                .child(t.tr(
                                                    "Artifacts, sessions and the browser are offered to every agent through Kettu's own server.",
                                                    "产物、会话和浏览器都通过 Kettu 自带的服务器提供给每个智能体。",
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            col()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(text_medium(use_hdr))
                                        .text_color(t.c("shell-ink"))
                                        .child(use_hdr),
                                )
                                .child(card_surface(t).overflow_hidden().children(
                                    agents_snap.into_iter().enumerate().map(|(idx, (mark, on))| {
                                        row()
                                            .w_full()
                                            .px(px(14.))
                                            .py(px(10.))
                                            .justify_between()
                                            .when(idx > 0, |r| {
                                                r.border_t_1().border_color(t.c("border-subtle"))
                                            })
                                            .child(
                                                row()
                                                    .gap(px(10.))
                                                    .child(icon(mark, 16., t.c("shell-ink")))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(t.c("shell-ink"))
                                                            .child(agent_display_name(mark)),
                                                    ),
                                            )
                                            .child(
                                                toggle_switch(("builtin-ag-sw", idx), on, t)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.catalog.builtin_kettu_agents[idx].1 =
                                                            !this.catalog.builtin_kettu_agents[idx]
                                                                .1;
                                                        cx.notify();
                                                    })),
                                            )
                                    }),
                                )),
                        )
                        .child(
                            card_surface(t).overflow_hidden().children(
                                BUILTIN_TOOL_GROUPS.iter().enumerate().map(|(idx, grp)| {
                                    let gname = t.tr(grp.name_en, grp.name_zh);
                                    row()
                                        .w_full()
                                        .px(px(14.))
                                        .py(px(11.))
                                        .justify_between()
                                        .when(idx > 0, |r| {
                                            r.border_t_1().border_color(t.c("border-subtle"))
                                        })
                                        .child(
                                            row()
                                                .gap(px(10.))
                                                .child(icon(grp.icon, 16., t.c("send")))
                                                .child(
                                                    div()
                                                        .text_size(px(13.5))
                                                        .font_weight(text_medium(gname))
                                                        .text_color(t.c("shell-ink"))
                                                        .child(gname),
                                                ),
                                        )
                                        .child(status_pill(
                                            t,
                                            if t.zh {
                                                format!("{} 个工具", grp.count)
                                            } else {
                                                format!("{} tools", grp.count)
                                            },
                                            PillTone::Neutral,
                                        ))
                                }),
                            ),
                        ),
                ),
            )
            .into_any_element()
    }
}
