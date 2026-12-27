use super::{ComposerMenu, inset_ring};
use crate::{
    Workbench,
    host::live::options::{Collaboration, Group, Kind, Phase},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{Anchor, Context, Div, Role, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

impl Collaboration {
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Default => t.tr("Default", "默认"),
            Self::Plan => t.tr("Plan", "计划"),
        }
    }
}

impl Workbench {
    pub(super) fn collaboration_saving_notice(&self, index: usize) -> Option<&'static str> {
        let state = self.sessions.get(index)?.option_state()?;
        matches!(state.phase, Phase::Saving(pick) if pick.kind == Kind::Collaboration).then(|| {
            self.theme
                .tr("Applying collaboration mode…", "正在应用协作模式…")
        })
    }

    pub(super) fn render_collaboration_trigger(
        &self,
        mode: Collaboration,
        focused: bool,
        compact: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kind = ComposerMenu::Collaboration;
        let open = focused && self.composer.open_menu == Some(kind);
        let label = mode.label(t);
        let title = t.tr("Collaboration mode", "协作模式");
        let tip = format!("{title} · {label}");
        let button = self
            .toolbar_menu_button("composer-collaboration-btn", kind, tip.clone(), focused, cx)
            .rounded_full()
            .text_color(if open {
                t.c("composer-ink")
            } else {
                t.c("composer-muted")
            })
            .when(
                focused && !open && self.locked_controls(kind).is_none(),
                |d| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            )
            .when(compact, |d| {
                d.w(px(28.)).justify_center().child(icon(
                    "SlidersHorizontalIcon",
                    16.,
                    t.c("icon-default"),
                ))
            })
            .when(!compact, |d| {
                d.px(px(8.))
                    .gap(px(5.))
                    .text_size(px(t.ui))
                    .child(label)
                    .child(icon("ArrowDown01Icon", 12., t.c("composer-faint")))
            });
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .when(open, |d| {
                let panel = col()
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(12. * t.ui_scale()))
                            .text_color(t.c("text-tertiary"))
                            .child(title),
                    )
                    .child(self.render_mode_options(Kind::Collaboration, cx));
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .child(self.render_popup_surface(
                            kind,
                            "composer-collaboration-menu",
                            Anchor::BottomLeft,
                            (width - 16.).min(256. * t.ui_scale()).max(210.),
                            panel,
                            cx,
                        )),
                )
            })
    }

    pub(super) fn render_collaboration_group(
        &self,
        group: &Group,
        token: u32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let id = self.active;
        let mut list = col().gap(px(2.));
        if group.disabled {
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Available when the agent is idle.", "智能体空闲后可选。")),
            );
        }
        for (index, choice) in group.choices.iter().enumerate() {
            let Some(mode) = Collaboration::from_choice(choice) else {
                continue;
            };
            let label = mode.label(t);
            let description = (mode == Collaboration::Plan)
                .then(|| t.tr("Plan before making changes", "先做计划再改动"));
            let target = match mode {
                Collaboration::Default => "composer-collaboration-default",
                Collaboration::Plan => "composer-collaboration-plan",
            };
            let button = test_target(row(), target)
                .id(target)
                .px(px(8.))
                .py(px(6.))
                .gap(px(6.))
                .rounded(px(6.))
                .aria_label(label)
                .aria_selected(choice.selected)
                .when_some(description, |d, text| d.aria_description(text))
                .when(self.composer.mode_highlight == Some(index), |d| {
                    d.bg(t.c("bg-hover"))
                })
                .when(group.disabled, |d| d.role(Role::Group).opacity(0.5))
                .when(!group.disabled, |d| {
                    d.role(Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .active(|s| s.opacity(0.85))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active == id
                                && this.composer.open_menu == Some(ComposerMenu::Collaboration)
                                && this.sessions[id]
                                    .option_state()
                                    .is_some_and(|s| s.token == token)
                            {
                                this.pick_live_mode_index(index, window, cx);
                            }
                        }))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui))
                        .line_height(px(17. * t.ui_scale()))
                        .child(label)
                        .when_some(description, |d, text| {
                            d.child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12. * t.ui_scale()))
                                    .text_color(t.c("text-tertiary"))
                                    .child(text),
                            )
                        }),
                )
                .when(choice.pending, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Queued", "待切换")),
                    )
                })
                .when(choice.selected, |d| {
                    d.child(icon("Tick02Icon", 15., t.c("composer-ink")))
                });
            list = list.child(button);
        }
        list
    }
}
