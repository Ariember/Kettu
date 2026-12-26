use super::*;
use crate::ui::{
    motion::{Fill, GlideFill},
    test_target,
};
use gpui::{Context, FocusHandle, KeyDownEvent, MouseButton, Role, Window};

const OWNERS: [RoutineOwnerFilter; 3] = [
    RoutineOwnerFilter::All,
    RoutineOwnerFilter::Standalone,
    RoutineOwnerFilter::Bot,
];

fn owner_key(index: usize, key: &str) -> Option<usize> {
    let count = OWNERS.len();
    match key {
        "left" | "arrowleft" => Some((index + count - 1) % count),
        "right" | "arrowright" => Some((index + 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

impl Workbench {
    fn select_routine_owner(&mut self, filter: RoutineOwnerFilter, cx: &mut Context<Self>) {
        if self.live.is_some() {
            self.live_routines.filter = Some(filter);
            if filter != RoutineOwnerFilter::Bot {
                self.live_routines.bot_filter = None;
            }
        } else {
            self.catalog.routine_filter = filter;
        }
        cx.notify();
    }

    pub(super) fn routine_owner_tabs(
        &self,
        current: RoutineOwnerFilter,
        counts: [usize; 3],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let labels = [
            t.tr("All", "全部"),
            t.tr("Standalone", "独立任务"),
            t.tr("Bot routines", "Bot 定时任务"),
        ];
        let focus = window.use_keyed_state("routine-owner-tabs", cx, |_, cx| {
            std::array::from_fn::<FocusHandle, 3, _>(|_| cx.focus_handle())
        });
        let fill = GlideFill::default();
        let track = row()
            .id("routine-owner-filter")
            .role(Role::TabList)
            .aria_label(t.tr("Filter routines by owner", "按归属筛选定时任务"))
            .relative()
            .min_w_0()
            .max_w_full()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.c("segment-track"))
            .border(px(0.5))
            .border_color(t.c("segment-track-border"))
            .child(fill.layer(Fill::Segment(t.c("segment-thumb-border")), t));
        track.children(OWNERS.into_iter().enumerate().map(|(index, value)| {
            let focus = focus.clone();
            let target = focus.read(cx)[index].clone();
            let selected = current == value;
            let title = labels[index];
            let count = counts[index];
            let id = [
                "routine-owner-all",
                "routine-owner-standalone",
                "routine-owner-bot",
            ][index];
            test_target(row(), id)
                .id(id)
                .role(Role::Tab)
                .aria_label(format!("{title} {count}"))
                .aria_selected(selected)
                .track_focus(&target)
                .tab_stop(selected)
                .cursor_pointer()
                .min_w_0()
                .h(px(26. * t.ui_scale()))
                .px(px(10.))
                .gap(px(5.))
                .rounded(px(8.))
                .focus_visible(|s| s.shadow(super::focus_shadow(t)))
                .text_size(px(12.5 * t.ui_scale()))
                .font_weight(ui_medium(t))
                .text_color(t.c(if selected {
                    "segment-text-active"
                } else {
                    "segment-text"
                }))
                .hover(|s| s.text_color(t.c("segment-text-active")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |app, _, window, cx| {
                    target.focus(window, cx);
                    app.select_routine_owner(value, cx);
                }))
                .on_key_down(cx.listener(move |app, event: &KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if crate::keys::is_ime_preedit(key) || key.modifiers.modified() {
                        return;
                    }
                    if let Some(target) = owner_key(index, key.key.as_str()) {
                        window.prevent_default();
                        cx.stop_propagation();
                        let handle = focus.read(cx)[target].clone();
                        handle.focus(window, cx);
                        app.select_routine_owner(OWNERS[target], cx);
                    }
                }))
                .when(selected, |el| el.child(fill.target()))
                .child(div().min_w_0().truncate().child(title))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.5 * t.ui_scale()))
                        .text_color(t.c("shell-faint"))
                        .child(count.to_string()),
                )
        }))
    }
}

pub(super) fn no_matches(
    owner: RoutineOwnerFilter,
    narrowed: bool,
    t: Theme,
) -> impl IntoElement + use<> {
    let (title, detail) = match (owner, narrowed) {
        (RoutineOwnerFilter::Standalone, false) => (
            t.tr("No standalone routines", "没有独立定时任务"),
            t.tr(
                "Standalone routines run without a Bot. Click New routine to create one.",
                "独立定时任务不归属任何 Bot，点击右上角「新建定时任务」即可创建。",
            ),
        ),
        (RoutineOwnerFilter::Bot, false) => (
            t.tr("No Bot routines", "没有 Bot 定时任务"),
            t.tr(
                "Create a Bot routine in the Bot’s settings.",
                "可在 Bot 的设置中创建专属定时任务。",
            ),
        ),
        _ => (
            t.tr("No matching routines", "没有匹配的定时任务"),
            t.tr(
                "Try a different search or filter.",
                "试试其他关键词或筛选条件。",
            ),
        ),
    };
    test_target(card_surface(t), "routine-no-matches")
        .id("routine-no-matches")
        .role(Role::Status)
        .items_center()
        .text_center()
        .py(px(28.))
        .px(px(20.))
        .gap(px(4.))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(ui_medium(t))
                .text_color(t.c("shell-strong"))
                .child(title),
        )
        .child(
            div()
                .max_w(px(420. * t.ui_scale()))
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("shell-muted"))
                .child(detail),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_tabs_wrap_and_leave_unrelated_keys_alone() {
        assert_eq!(owner_key(0, "left"), Some(2));
        assert_eq!(owner_key(2, "right"), Some(0));
        assert_eq!(owner_key(1, "home"), Some(0));
        assert_eq!(owner_key(1, "end"), Some(2));
        assert_eq!(owner_key(2, "enter"), None);
    }
}
