use super::{Event, Host, LocalAction, RenderOpts, ViewState, chart, fields, model::*, table};
use crate::ui::{col, icon, row, test_target};
use gpui::{Context, Div, FontWeight, MouseButton, Role, prelude::*, px};

pub(crate) fn render_submit_button(
    action: &GenUiSubmitAction,
    opts: &RenderOpts,
    disabled: bool,
    idx: usize,
    cx: &mut Context<impl Host>,
) -> gpui::Stateful<Div> {
    let t = opts.t;
    let effective_disabled = disabled;
    let (bg, fg, border) = match action.variant {
        GenUiButtonVariant::Primary => (
            t.c("control-on"),
            t.c("primary-foreground"),
            t.c("control-on"),
        ),
        GenUiButtonVariant::Danger => (t.c("danger"), t.c("primary-foreground"), t.c("danger")),
        GenUiButtonVariant::Ghost => (t.c("bg-surface"), t.c("text-primary"), t.c("border-subtle")),
        GenUiButtonVariant::Subtle | GenUiButtonVariant::SubtleFallback => {
            (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
        }
    };
    let key =
        ((opts.target.session_ix as u64) << 32) | ((opts.target.msg_ix as u64) << 8) | (idx as u64);
    let target = opts.target.clone();
    let action_id = action.action_id.clone();

    test_target(row(), "genui-submit")
        .id(("rv-g-sub", key))
        .role(Role::Button)
        .aria_label(action.label.clone())
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(effective_disabled, |d| d.opacity(0.45))
        .when(!effective_disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .when(opts.focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.on_genui(
                        &target,
                        Event::Submit {
                            action_id: action_id.clone(),
                        },
                        window,
                        cx,
                    );
                }))
        })
        .child(icon("Tick02Icon", 13.0, fg))
        .child(action.label.clone())
}

pub(crate) struct CardView<'a> {
    pub card: &'a GenUiCard,
    pub view: Option<&'a ViewState>,
    pub draft: Option<&'a GenUiDraft>,
    pub pending: bool,
    pub interactive: bool,
    pub show_tab_actions: bool,
    pub actions_disabled: bool,
    pub opts: &'a RenderOpts,
}

impl CardView<'_> {
    pub(crate) fn render(&self, cx: &mut Context<impl Host>) -> Option<Div> {
        self.render_scope(&[], cx)
    }

    fn render_scope(&self, scope: &[GenUiTabScope], cx: &mut Context<impl Host>) -> Option<Div> {
        if scope.len() > 8 {
            return None;
        }
        let opts = self.opts;
        let t = opts.t;
        let genui = self.card;
        let draft = self.draft;
        let mut section = col().w_full().min_w_0().gap(px(8.0));
        let mut has_any = false;

        if let Some(info_box) =
            fields::render_info_rows(genui, scope, self.pending, opts.width < 460.0, opts)
        {
            section = section.child(info_box);
            has_any = true;
        }
        if let Some(fields_box) =
            fields::render_fields(genui, draft, self.interactive, scope, opts, cx)
        {
            section = section.child(fields_box);
            has_any = true;
        }
        if let Some(tables_box) =
            table::render_tables(genui, self.view, draft, self.interactive, scope, opts, cx)
        {
            section = section.child(tables_box);
            has_any = true;
        }
        if let Some(charts_box) =
            chart::render_charts(genui, self.view, draft, self.interactive, scope, opts, cx)
        {
            section = section.child(charts_box);
            has_any = true;
        }

        for (g_idx, group) in genui.tab_groups.iter().enumerate() {
            if group.tab_scope.as_slice() != scope || group.tabs.is_empty() {
                continue;
            }
            let active_id = active_tab_for(group, self.view);
            let tab_base_key = ((opts.target.session_ix as u64) << 36)
                | ((opts.target.msg_ix as u64) << 18)
                | ((g_idx as u64) << 8);

            let mut tab_bar = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(3.0))
                .p(px(3.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"));

            for (t_idx, tab) in group.tabs.iter().enumerate() {
                let is_active = active_id == Some(tab.id.as_str());
                let target = opts.target.clone();
                let click_group = group.id.clone();
                let click_tab = tab.id.clone();
                tab_bar = tab_bar.child(
                    row()
                        .id(("rv-g-tab", tab_base_key + t_idx as u64))
                        .role(Role::Button)
                        .aria_label(tab.label.clone())
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .items_center()
                        .cursor_pointer()
                        .bg(if is_active {
                            t.c("bg-raised")
                        } else {
                            t.c("bg-subtle")
                        })
                        .when(is_active, |d| {
                            d.border_1().border_color(t.c("border-default"))
                        })
                        .text_size(px(t.ui - 1.0))
                        .font_weight(if is_active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if is_active {
                            t.c("text-primary")
                        } else {
                            t.c("text-secondary")
                        })
                        .when(!is_active, |d| {
                            d.hover(|s| s.text_color(t.c("text-primary")))
                        })
                        .when(opts.focused, |b| {
                            b.focusable().tab_stop(true).focus_visible(|s| {
                                s.border_1().border_color(t.c("focus-ring-color"))
                            })
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.on_genui(
                                &target,
                                Event::Local(LocalAction::Tab {
                                    group: click_group.clone(),
                                    tab: click_tab.clone(),
                                }),
                                window,
                                cx,
                            );
                        }))
                        .child(tab.label.clone()),
                );
            }

            let mut group_col = col().w_full().min_w_0().gap(px(8.0)).child(tab_bar);
            if let Some(active_tab_id) = active_id {
                let mut next_scope = scope.to_vec();
                next_scope.push(GenUiTabScope {
                    group_id: group.id.clone(),
                    tab_id: active_tab_id.to_owned(),
                });
                if let Some(panel) = self.render_scope(&next_scope, cx) {
                    group_col = group_col.child(panel);
                }
            }
            section = section.child(group_col);
            has_any = true;
        }

        if !scope.is_empty() && self.show_tab_actions {
            let mut tab_bar_actions = row().w_full().flex_wrap().justify_end().gap(px(8.0));
            let mut any_btn = false;
            for (idx, sub_action) in genui.submit_actions.iter().enumerate() {
                if sub_action.tab_scope.as_slice() != scope {
                    continue;
                }
                let action_disabled = self.actions_disabled
                    || is_submit_action_disabled(sub_action, genui, draft, cx);
                tab_bar_actions = tab_bar_actions.child(render_submit_button(
                    sub_action,
                    opts,
                    action_disabled,
                    idx,
                    cx,
                ));
                any_btn = true;
            }
            if any_btn {
                section = section.child(tab_bar_actions);
                has_any = true;
            }
        }

        has_any.then_some(section)
    }
}
