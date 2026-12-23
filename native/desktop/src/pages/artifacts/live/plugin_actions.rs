//! Real `artifact.action` plugin buttons & overflow menu for the live artifact viewer bar
//! (`pages/artifacts/live.rs`), aligned with upstream `features/artifacts/viewer-bar.tsx` and
//! `features/slots/slot-buttons.tsx`.

use gpui::{
    Anchor, AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, anchored,
    deferred, div, point, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    artifacts_live::ArtifactDetail,
    catalog::widgets::float_shadow,
    composer::plugin_actions::{
        SlotFacts, artifact_slot_type, artifact_subject, plugin_slot_icon_name, slot_matches_when,
    },
    market_live::slots::Entry,
    pages::kit::action_btn,
    ui::{col, icon, row},
};

const ARTIFACT_ACTIONS_FIT: usize = 2;

fn entry_tooltip(entry: &Entry) -> SharedString {
    match entry
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        Some(desc) => {
            SharedString::from(format!("{} · {} — {desc}", entry.title, entry.plugin_name))
        }
        None => SharedString::from(format!("{} · {}", entry.title, entry.plugin_name)),
    }
}

impl Workbench {
    /// Renders `artifact.action` entries matching `detail.summary.kind` (`when.types`).
    /// Shows up to 2 buttons inline; > 2 collapse into a `PuzzleIcon` dropdown popover.
    pub(super) fn render_live_artifact_plugin_actions(
        &self,
        detail: &ArtifactDetail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let art_type = artifact_slot_type(detail.summary.kind);
        let facts = SlotFacts::artifact(art_type);
        let actions: Vec<Entry> = self
            .plugin_slots("artifact.action")
            .filter(|entry| slot_matches_when(entry, &facts))
            .cloned()
            .collect();
        if actions.is_empty() {
            return Vec::new();
        }

        let t = self.theme;
        let art_id = detail.summary.id.clone();

        if actions.len() <= ARTIFACT_ACTIONS_FIT {
            return actions
                .into_iter()
                .enumerate()
                .map(|(ix, entry)| {
                    let glyph = plugin_slot_icon_name(entry.icon.as_deref());
                    let label = entry.title.clone();
                    let tip = entry_tooltip(&entry);
                    let id = art_id.clone();
                    action_btn(
                        SharedString::from(format!("live-art-plug-act-{ix}")),
                        Some(glyph),
                        label,
                        false,
                        t,
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_artifacts.plugin_menu_open = false;
                        this.invoke_plugin_slot(entry.clone(), artifact_subject(&id), window, cx);
                    }))
                    .into_any_element()
                })
                .collect();
        }

        let open = self.live_artifacts.plugin_menu_open;
        let more_label = t.tr("Plugins", "插件");
        let mut panel = col()
            .id("live-art-plug-menu-panel")
            .w(px(236.0))
            .max_h(px(300.0))
            .overflow_y_scroll()
            .p(px(4.0))
            .gap(px(2.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(float_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.live_artifacts.plugin_menu_open {
                    this.live_artifacts.plugin_menu_open = false;
                    cx.notify();
                }
            }));

        for (ix, entry) in actions.into_iter().enumerate() {
            let glyph = plugin_slot_icon_name(entry.icon.as_deref());
            let title = entry.title.clone();
            let plugin = entry.plugin_name.clone();
            let id = art_id.clone();
            panel = panel.child(
                row()
                    .id(("live-art-plug-menu-row", ix as u64))
                    .role(gpui::Role::MenuItem)
                    .w_full()
                    .h(px(30.0))
                    .px(px(8.0))
                    .gap(px(8.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_artifacts.plugin_menu_open = false;
                        this.invoke_plugin_slot(entry.clone(), artifact_subject(&id), window, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(16.0))
                            .flex_shrink_0()
                            .justify_center()
                            .child(icon(glyph, 14.5, t.c("text-secondary"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(88.0))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(plugin),
                    ),
            );
        }

        vec![
            div()
                .relative()
                .child(
                    action_btn(
                        "live-art-plug-more",
                        Some("PuzzleIcon"),
                        more_label,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.plugin_menu_open =
                            !this.live_artifacts.plugin_menu_open;
                        cx.notify();
                    })),
                )
                .when(open, |el| {
                    el.child(
                        div().absolute().top_full().right_0().child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::TopRight)
                                    .offset(point(px(0.0), px(6.0)))
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(panel),
                            )
                            .with_priority(100),
                        ),
                    )
                })
                .into_any_element(),
        ]
    }
}
