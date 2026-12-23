//! Root-level global active desktop sharing indicator with immediate one-click Stop.
use gpui::{
    BoxShadow, Context, Div, ElementId, FontWeight, MouseButton, Role, SharedString, Stateful,
    Window, div, prelude::*, px,
};

use super::{SharingPhase, progress_percent};
use crate::{
    Workbench,
    layout::{BAND, HEADER},
    ui::{Theme, icon, row},
};

fn stop_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let bg = t.c("danger");
    let fg = t.c("on-fill");
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::new(label))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
        .h(px(28.))
        .px(px(10.))
        .gap(px(5.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(bg)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .hover(|s| s.opacity(0.88))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

impl Workbench {
    /// Root-level global indicator shown whenever desktop sharing is active, starting, installing,
    /// or enabled, ensuring one-click immediate Stop remains reachable from any screen.
    pub(crate) fn render_live_sharing_indicator(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let snapshot = self.live_sharing.snapshot.as_ref()?;
        if !snapshot.show_global_indicator() {
            return None;
        }
        let t = self.theme;
        let label = match snapshot.state {
            SharingPhase::Sharing => {
                if let Some(ctrl) = snapshot.controller.as_deref() {
                    if t.zh {
                        format!("桌面共享中 · {ctrl} 控制中")
                    } else {
                        format!("Desktop sharing · controlled by {ctrl}")
                    }
                } else if t.zh {
                    format!("桌面共享中 · {} 位查看者", snapshot.viewer_count)
                } else {
                    format!("Desktop sharing · {} viewer(s)", snapshot.viewer_count)
                }
            }
            SharingPhase::Ready => t
                .tr(
                    "Desktop sharing active (paired devices can view & control)",
                    "桌面共享已开启（已配对设备可查看与控制）",
                )
                .to_owned(),
            SharingPhase::Starting => t
                .tr("Starting desktop sharing…", "正在开启桌面共享…")
                .to_owned(),
            SharingPhase::Installing => match progress_percent(snapshot.progress) {
                Some(pct) if t.zh => format!("正在安装远程桌面组件 ({pct}%)…"),
                Some(pct) => format!("Installing Remote Desktop ({pct}%)…"),
                None => t
                    .tr("Installing Remote Desktop…", "正在安装远程桌面组件…")
                    .to_owned(),
            },
            SharingPhase::Failed | SharingPhase::Off => t
                .tr("Desktop sharing active", "桌面共享处于活动状态")
                .to_owned(),
        };

        let top = BAND.max(HEADER) + 8.;
        let max_w = (width - 32.).clamp(200., 520.);
        Some(
            row()
                .id("live-sharing-global-indicator")
                .absolute()
                .top(px(top))
                .right(px(16.))
                .max_w(px(max_w))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .px(px(10.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .shadow_md()
                .child(icon("ComputerIcon", 14., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("danger"))
                        .child(SharedString::from(label)),
                )
                .child(stop_btn(
                    t,
                    "live-sharing-global-stop",
                    if self.live_sharing.is_stopping() {
                        t.tr("Stopping…", "正在停止…")
                    } else {
                        t.tr("Stop", "停止共享")
                    },
                    cx,
                    |this, _, cx| this.stop_live_sharing(cx),
                )),
        )
    }
}
