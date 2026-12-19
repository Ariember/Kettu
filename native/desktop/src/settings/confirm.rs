//! Destructive actions stay scoped to the page that requested confirmation.
//! Put focus on Cancel first, and restore the trigger after either outcome.
use gpui::{Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px};

use super::{
    Settings,
    controls::{danger_btn, secondary_btn},
};
use crate::{
    Workbench,
    ui::{col, row},
};

type Apply = Box<dyn FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

pub(super) struct Confirmation {
    title: String,
    description: String,
    action: &'static str,
    apply: Apply,
    previous: Option<FocusHandle>,
    cancel: FocusHandle,
    accept: FocusHandle,
}

impl Settings {
    pub(crate) fn request_confirmation(
        &mut self,
        title: impl Into<String>,
        description: impl Into<String>,
        action: &'static str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
        apply: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        self.open_menu = None;
        self.host_picker_open = false;
        let previous = window.focused(cx);
        let cancel = cx.focus_handle().tab_stop(true);
        cancel.focus(window, cx);
        self.confirmation = Some(Confirmation {
            title: title.into(),
            description: description.into(),
            action,
            apply: Box::new(apply),
            previous,
            cancel,
            accept: cx.focus_handle().tab_stop(true),
        });
        cx.notify();
    }

    pub(crate) fn close_confirmation(&mut self, window: &mut Window, cx: &mut gpui::App) -> bool {
        self.take_confirmation(window, cx).is_some()
    }

    fn take_confirmation(&mut self, window: &mut Window, cx: &mut gpui::App) -> Option<Apply> {
        let request = self.confirmation.take()?;
        if let Some(previous) = request.previous {
            previous.focus(window, cx);
        }
        Some(request.apply)
    }

    pub(super) fn cycle_confirmation(&self, window: &mut Window, cx: &mut gpui::App) -> bool {
        let Some(request) = self.confirmation.as_ref() else {
            return false;
        };
        if request.cancel.is_focused(window) {
            request.accept.focus(window, cx);
        } else {
            request.cancel.focus(window, cx);
        }
        true
    }
}

impl Workbench {
    pub(super) fn settings_alert(&self, cx: &mut Context<Self>) -> Option<Div> {
        let prompt = self.settings.confirmation.as_ref()?;
        let t = self.theme;
        let cancel = secondary_btn(
            t,
            "settings-confirm-cancel",
            t.tr("Cancel", "取消"),
            None,
            cx,
            |this, window, cx| {
                this.settings.close_confirmation(window, cx);
                cx.notify();
            },
        )
        .track_focus(&prompt.cancel);

        let apply = danger_btn(
            t,
            "settings-confirm-apply",
            prompt.action,
            true,
            cx,
            |this, window, cx| {
                if let Some(apply) = this.settings.take_confirmation(window, cx) {
                    apply(this, window, cx);
                }
                cx.notify();
            },
        )
        .track_focus(&prompt.accept);
        #[cfg(feature = "visual-tests")]
        let apply = apply.relative().child(
            gpui::canvas(
                |bounds, _, _| {
                    crate::visual_tests::record_target("settings-confirm-apply", bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        let panel = col()
            .id("settings-confirm")
            .role(gpui::Role::AlertDialog)
            .aria_label(prompt.title.clone())
            .w_full()
            .max_w(px(424.))
            .max_h_full()
            .overflow_y_scroll()
            .rounded(px(14.))
            .bg(t.c("popover"))
            .shadow(crate::ui::dialog_shadow(t))
            .p(px(20.))
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(t.ui + 2.))
                    .line_height(px(22.))
                    .text_color(t.c("shell-strong"))
                    .child(prompt.title.clone()),
            )
            .child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20.))
                    .text_color(t.c("shell-muted"))
                    .child(prompt.description.clone()),
            )
            .child(
                row()
                    .mt(px(12.))
                    .justify_end()
                    .gap(px(8.))
                    .child(cancel)
                    .child(apply),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .p(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
                .child(
                    div()
                        .id("settings-confirm-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(|_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        }),
                )
                .child(panel.occlude()),
        )
    }
}
