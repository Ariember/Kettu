//! A plugin click can prefill a new draft, but can never submit it. Keep the offer
//! and its undo bound to the original draft, even when the active split changes.
use super::model::{ComposeProject, ComposeRequest};
use super::{BtnSize, BtnVariant, Page, Workbench, button_base, col, icon, row};
use gpui::{Context, Div, Task, Window, div, prelude::*, px};
use std::time::Duration;

#[derive(Default)]
pub(super) struct ComposeState {
    offer: Option<Offer>,
    timer: Option<Task<()>>,
    generation: u64,
}

struct Offer {
    index: usize,
    project: String,
    title: String,
    before: String,
    incoming: String,
    focus: bool,
    undo: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Append,
    Replace,
    Undo,
    Dismiss,
}

impl Offer {
    fn next_text(&self, current: &str, choice: Choice) -> Option<String> {
        match choice {
            Choice::Undo if self.undo && current == self.incoming => Some(self.before.clone()),
            Choice::Replace if !self.undo && current == self.before => Some(self.incoming.clone()),
            Choice::Append if !self.undo => {
                let prefix = current.trim_end();
                Some(if prefix.is_empty() {
                    self.incoming.clone()
                } else {
                    format!("{prefix}\n\n{}", self.incoming)
                })
            }
            _ => None,
        }
    }
}

impl Workbench {
    pub(super) fn open_plugin_compose(
        &mut self,
        title: String,
        request: ComposeRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live.is_none() || !self.services_ready() {
            self.notice(
                t.tr("This computer is unavailable.", "这台电脑不可用。"),
                cx,
            );
            return;
        }
        if self.composer.is_composing(cx)
            || self.overlay == Some(crate::actions::Overlay::Settings)
            || self.plugin_confirmation_visible()
            || self.live_market.publish.has_overlay()
        {
            self.notice(
                t.tr(
                    "Finish editing before opening a new draft.",
                    "请先完成当前编辑，再打开新草稿。",
                ),
                cx,
            );
            return;
        }
        if request
            .text
            .as_deref()
            .is_some_and(|s| s.trim().is_empty() || s.encode_utf16().count() > 100_000)
            || request
                .workflow_id
                .as_deref()
                .is_some_and(|id| id.trim().is_empty() || id.encode_utf16().count() > 200)
        {
            self.notice(t.tr("Invalid draft request.", "草稿请求无效。"), cx);
            return;
        }
        let project = match request.project_path {
            ComposeProject::Current => self.new_session_shortcut_project(),
            ComposeProject::Scratch => None,
            ComposeProject::Folder(path) => {
                let Some(known) = self
                    .live
                    .as_ref()
                    .and_then(|live| live.project(&path))
                    .filter(|p| !p.missing)
                else {
                    self.notice(
                        t.tr(
                            "That project isn’t available on this computer",
                            "这个项目在这台电脑上不可用",
                        ),
                        cx,
                    );
                    return;
                };
                Some(known.path.clone())
            }
        };
        if self.is_market_views_open() {
            self.close_market_views(cx);
        }
        self.new_session(project.clone(), window, cx);
        if self.page != Page::Chat
            || !self.sessions.get(self.active).is_some_and(|session| {
                session.is_draft() && session.project == project.as_deref().unwrap_or_default()
            })
        {
            self.notice(
                t.tr("Could not open the requested draft.", "无法打开指定草稿。"),
                cx,
            );
            return;
        }
        if let Some(workflow) = request.workflow_id {
            if project.is_some() && self.settings.workflow.enabled {
                self.choose_plugin_workflow(workflow, cx);
            } else if project.is_none() {
                self.notice(
                    t.tr(
                        "Choose a project to use this workflow",
                        "请先选择一个项目以使用该工作流",
                    ),
                    cx,
                );
            } else {
                self.notice(t.tr("Workflows are turned off.", "工作流已关闭。"), cx);
            }
        }
        if request.focus {
            self.composer.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        let Some(incoming) = request.text else {
            return;
        };
        if self.composer.has_pending_input(cx) {
            self.offer_plugin_draft(
                Offer {
                    index: self.active,
                    project: project.unwrap_or_default(),
                    title,
                    before: self.composer.value(cx),
                    incoming,
                    focus: request.focus,
                    undo: false,
                },
                cx,
            );
        } else {
            self.live_market.views.compose = Default::default();
            self.write_plugin_draft(incoming, request.focus, window, cx);
        }
    }

    fn write_plugin_draft(
        &mut self,
        text: String,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sessions[self.active].draft = text.clone();
        self.composer.set_value(text, window, cx);
        if focus {
            self.composer.focus(window, cx);
        }
        cx.notify();
    }

    fn offer_plugin_draft(&mut self, offer: Offer, cx: &mut Context<Self>) {
        let duration = Duration::from_secs(if offer.undo { 5 } else { 20 });
        let state = &mut self.live_market.views.compose;
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.offer = Some(offer);
        state.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.live_market.views.compose;
                if state.generation == generation {
                    state.offer = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn apply_compose_choice(
        &mut self,
        generation: u64,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_compose_prompt() || generation != self.live_market.views.compose.generation {
            return;
        }
        let state = &mut self.live_market.views.compose;
        let Some(mut offer) = state.offer.take() else {
            return;
        };
        state.timer = None;
        cx.notify();
        if choice == Choice::Dismiss {
            return;
        }
        let current = self.composer.value(cx);
        let Some(next) = offer
            .next_text(&current, choice)
            .filter(|_| !self.composer.is_composing(cx))
        else {
            self.notice(
                self.theme.tr(
                    "Draft changed. Your edits were kept.",
                    "草稿已变更，已保留你的输入。",
                ),
                cx,
            );
            return;
        };
        self.write_plugin_draft(next, offer.focus, window, cx);
        if choice == Choice::Replace {
            offer.undo = true;
            self.offer_plugin_draft(offer, cx);
        }
    }

    pub(super) fn has_compose_prompt(&self) -> bool {
        self.page == Page::Chat
            && self.overlay.is_none()
            && self
                .live_market
                .views
                .compose
                .offer
                .as_ref()
                .is_some_and(|offer| {
                    offer.index == self.active
                        && self
                            .sessions
                            .get(self.active)
                            .is_some_and(|s| s.is_draft() && s.project == offer.project)
                })
    }

    pub(super) fn compose_prompt_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.has_compose_prompt() {
            return None;
        }
        let state = &self.live_market.views.compose;
        let offer = state.offer.as_ref()?;
        let generation = state.generation;
        let t = self.theme;
        let has_text = !offer.before.trim().is_empty();
        let words = if offer.undo {
            t.tr("Draft replaced", "已替换草稿").to_owned()
        } else if t.zh {
            format!("“{}”想填入草稿", offer.title)
        } else {
            format!("{} wants to fill the draft", offer.title)
        };
        let button = |id: &'static str, label: &'static str, style, choice| {
            button_base(id, label, None, style, BtnSize::Sm, t).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.apply_compose_choice(generation, choice, window, cx);
                },
            ))
        };
        let mut buttons = row().flex_wrap().gap(px(6.)).justify_end().child(button(
            "plugin-compose-dismiss",
            t.tr("Dismiss", "关闭"),
            BtnVariant::Ghost,
            Choice::Dismiss,
        ));
        if offer.undo {
            buttons = buttons.child(button(
                "plugin-compose-undo",
                t.tr("Undo", "撤销"),
                BtnVariant::Primary,
                Choice::Undo,
            ));
        } else {
            if has_text {
                buttons = buttons.child(button(
                    "plugin-compose-replace",
                    t.tr("Replace", "替换"),
                    BtnVariant::Secondary,
                    Choice::Replace,
                ));
            }
            let label = if has_text {
                t.tr("Append", "追加")
            } else {
                t.tr("Insert", "填入")
            };
            buttons = buttons.child(button(
                "plugin-compose-append",
                label,
                BtnVariant::Primary,
                Choice::Append,
            ));
        }
        Some(
            col()
                .w_full()
                .p(px(14.))
                .gap(px(8.))
                .rounded(px(12.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon("PuzzleIcon", 16., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-strong"))
                                .child(words),
                        ),
                )
                .when(!offer.undo, |el| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "This draft already has unsent content.",
                                "这个草稿里已有未发送的内容。",
                            )),
                    )
                })
                .child(buttons),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::PluginUiRequest;
    use super::*;
    use serde_json::json;

    #[test]
    fn omitted_null_and_explicit_projects_are_distinct() {
        for (fields, expected) in [
            (json!({}), ComposeProject::Current),
            (json!({"projectPath":null}), ComposeProject::Scratch),
            (
                json!({"projectPath":"/project"}),
                ComposeProject::Folder("/project".into()),
            ),
        ] {
            let mut data = fields;
            data["kind"] = json!("compose");
            data["focus"] = json!(false);
            let PluginUiRequest::Compose(req) = serde_json::from_value(data).unwrap() else {
                panic!()
            };
            assert_eq!(req.project_path, expected);
            assert!(!req.focus);
        }
        assert!(
            serde_json::from_value::<PluginUiRequest>(
                json!({"kind":"compose","focus":true,"autoSend":true})
            )
            .is_err()
        );
    }

    #[test]
    fn append_uses_latest_text_and_replace_or_undo_require_the_original_draft() {
        let mut offer = Offer {
            index: 1,
            project: String::new(),
            title: String::new(),
            before: "first".into(),
            incoming: "second".into(),
            focus: true,
            undo: false,
        };
        assert_eq!(
            offer.next_text("changed  ", Choice::Append).as_deref(),
            Some("changed\n\nsecond")
        );
        assert_eq!(
            offer.next_text("", Choice::Append).as_deref(),
            Some("second")
        );
        assert_eq!(offer.next_text("changed", Choice::Replace), None);
        assert_eq!(
            offer.next_text("first", Choice::Replace).as_deref(),
            Some("second")
        );
        offer.undo = true;
        assert_eq!(offer.next_text("changed", Choice::Undo), None);
        assert_eq!(
            offer.next_text("second", Choice::Undo).as_deref(),
            Some("first")
        );
    }
}
