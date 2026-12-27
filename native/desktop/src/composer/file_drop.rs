use super::ATTACHMENT_LIMIT;
use crate::{
    Workbench,
    host::live::Status,
    ui::{col, icon},
};
use gpui::{
    Context, Div, ExternalPaths, FontWeight, InputEvent as _, Stateful, Window, div, prelude::*, px,
};

#[derive(Clone, Copy)]
enum DropTarget {
    Draft,
    Starting,
    TextOnly,
}

impl Workbench {
    fn file_drop_target(&self, index: usize) -> Option<DropTarget> {
        let session = self.sessions.get(index)?;
        if !session.session_available()
            || (self.live.is_some() && !session.is_draft() && !session.live.current())
        {
            return None;
        }
        match session.live.source.origin.as_deref() {
            Some("bot_work") => return None,
            Some("subagent") => {
                let worker = session.host_info.swarm.as_ref()?.worker.as_ref()?;
                if !worker.direct_promptable || worker.killed {
                    return None;
                }
            }
            _ => {}
        }
        Some(if self.is_workflow_text_only(index) {
            DropTarget::TextOnly
        } else if session.host_info.status == Some(Status::Starting) {
            DropTarget::Starting
        } else {
            DropTarget::Draft
        })
    }

    pub(crate) fn session_file_drop(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let target = self.file_drop_target(index)?;
        // Keep this hitbox above the inactive pane's click guard, without occluding it.
        Some(
            div()
                .id(("session-file-drop", index))
                .absolute()
                .inset_0()
                .on_drag_move::<ExternalPaths>(|event, window, cx| {
                    // GPUI converts FileDrop to mouse events after choosing the input
                    // modality. Keyboard mode suppresses both drag_over and on_drop.
                    if window.last_input_was_keyboard()
                        && event.bounds.contains(&event.event.position)
                    {
                        window.dispatch_event(event.event.clone().to_platform_input(), cx);
                    }
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    this.drop_attachment_paths(index, paths, window, cx);
                }))
                .when(
                    cx.has_active_drag() && !matches!(target, DropTarget::TextOnly),
                    |layer| {
                        layer.child(
                            self.file_drop_overlay(index, matches!(target, DropTarget::Starting)),
                        )
                    },
                ),
        )
    }

    fn file_drop_overlay(&self, index: usize, starting: bool) -> Stateful<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let accent = t.c("control-on");
        let ink = if starting {
            t.c("text-secondary")
        } else {
            accent
        };
        let title = if starting {
            let agent = crate::terminal_live::reply::session_agent_label(self, index);
            if t.zh {
                format!("等 {agent} 启动后再添加")
            } else {
                format!("Wait for {agent} to start")
            }
        } else {
            t.tr("Drop to attach", "松手即可添加").to_owned()
        };
        let panel = col()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(6. * scale))
            .px(px(8.))
            .rounded(px(14.))
            .border(px(1.5))
            .border_dashed()
            .border_color(if starting {
                t.c("border-strong")
            } else {
                accent
            })
            .when(!starting, |d| d.bg(accent.opacity(0.06)))
            .text_center()
            .text_color(ink)
            .child(icon("Download04Icon", 20. * scale, ink))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!starting, |d| {
                let hint = if t.zh {
                    format!("图片、文件和文件夹 · 一次最多 {ATTACHMENT_LIMIT} 个")
                } else {
                    format!("Images, files and folders · up to {ATTACHMENT_LIMIT} at once")
                };
                d.child(
                    div()
                        .text_size(px(12. * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(hint),
                )
            });
        let overlay = div()
            .id("file-drop-overlay")
            .size_full()
            .p(px(18.))
            .bg(t.c("bg-app"))
            .invisible()
            .drag_over::<ExternalPaths>(|style, _, _, _| style.visible())
            .child(panel);
        // Prepaint also runs for hidden overlays. Only record the painted target.
        #[cfg(all(test, feature = "visual-tests"))]
        let overlay = overlay.child(
            gpui::canvas(
                |_, _, _| (),
                |bounds, _, _, _| crate::visual_tests::record_target("file-drop-overlay", bounds),
            )
            .absolute()
            .inset_0(),
        );
        overlay
    }

    fn drop_attachment_paths(
        &mut self,
        index: usize,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.file_drop_target(index) {
            None | Some(DropTarget::Starting) => return,
            Some(DropTarget::TextOnly) => {
                self.notice(
                    self.theme.tr(
                        "A task takes text only: remove the attachments to send it.",
                        "需求只能是文字：工作流模式下不支持添加附件。",
                    ),
                    cx,
                );
                return;
            }
            Some(DropTarget::Draft) => {}
        }
        let paths = paths.paths();
        if paths.is_empty() {
            return;
        }
        self.focus_split(index, window, cx);
        if self.active != index {
            return;
        }
        let remaining =
            ATTACHMENT_LIMIT.saturating_sub(self.composer.drafts.current.attachments.len());
        if paths.len() > remaining {
            self.notice(
                self.theme.tr(
                    "Only 20 attachments fit in one message",
                    "一条消息最多带 20 个附件",
                ),
                cx,
            );
        }
        self.attach_paths(index, paths.iter().take(remaining).cloned().collect(), cx);
        self.reveal_composer(window, cx);
    }
}
