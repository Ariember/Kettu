//! Mount each OpenUI program once per message and route effects through the host.
use super::{Action, Block, Target, View, Workbench, col, row, test_target};
use crate::ui::openui::Appearance;
use gpui::{Context, Div, Entity, Subscription, Window, div, prelude::*, px};
use gpui_intelligent_ui::{AnswerBlock, BlockEvent, Effect, HostEvent, State, UiEvent};
use std::{cell::Cell, rc::Rc};

// A history prepend can move the message while its anchor and inputs stay the same.
pub(super) struct Mounted {
    pub(super) target: Rc<Cell<Target>>,
    answer: Entity<AnswerBlock>,
    appearance: Appearance,
    _events: Subscription,
    _loaded: Subscription,
}

fn remeasure(this: &Workbench, target: Target, cx: &mut Context<Workbench>) {
    let Some(session) = this.sessions.get(target.session) else {
        return;
    };
    if !session
        .reply_cards
        .entries
        .borrow()
        .contains_key(&target.id)
    {
        return;
    }
    session.reply_cards.changed();
    if target.message < session.list.item_count() {
        session
            .list
            .remeasure_items(target.message..target.message + 1);
    }
    this.redraw_chat(cx);
}

fn reply_text(message: &str, context: &serde_json::Value, form: &State) -> String {
    let mut text = message.to_owned();
    if !context.is_null() {
        text.push_str(&format!("\n\n{context}"));
    }
    if !form.is_empty() {
        text.push_str(&format!("\n\n{}", serde_json::Value::Object(form.clone())));
    }
    text
}

fn handle(
    target: Target,
    event: &BlockEvent,
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let action = match &event.event {
        UiEvent::Query(query) => {
            let disabled = this.theme.tr(
                "Data tools are disabled for this card.",
                "此卡片未启用数据工具。",
            );
            let result = event
                .view
                .update(cx, |ui, cx| ui.resolve(query, Err(disabled.to_owned()), cx));
            if let Err(error) = result
                && error != gpui_intelligent_ui::Error::StaleQuery
            {
                this.notice(disabled, cx);
            }
            return;
        }
        UiEvent::Effect(Effect::CopyToClipboard { text }) => Action::Copy(text.clone()),
        UiEvent::Effect(Effect::OpenUrl { url }) => Action::Link(url.clone()),
        UiEvent::Effect(Effect::ToAssistant {
            message,
            context,
            form,
        }) => Action::Preview(Some(reply_text(message, context, form))),
        UiEvent::Changed => {
            if !this.sessions.get(target.session).is_some_and(|s| {
                s.reply_cards
                    .entries
                    .borrow()
                    .get(&target.id)
                    .is_some_and(|state| state.preview.is_some())
            }) {
                return;
            }
            Action::Preview(None)
        }
        // Errors are drawn by the view. Network media services are never enabled.
        UiEvent::Error(_) | UiEvent::Image(_) | UiEvent::Map(_) => return,
    };
    target.apply(&action, this, window, cx);
}

impl Mounted {
    fn new(block: &Block, v: &View<'_>, window: &Window, cx: &mut Context<Workbench>) -> Self {
        let appearance = Appearance::new(v.t, !v.editable);
        let answer = AnswerBlock::from_fence(
            "openui",
            block.source.as_str(),
            None,
            appearance.language,
            cx,
        )
        .expect("OpenUI fence");
        appearance.apply(&answer, cx);
        let target = Rc::new(Cell::new(v.target));
        let slot = target.clone();
        let events = cx.subscribe_in(&answer, window, move |this, _, event, window, cx| {
            handle(slot.get(), event, this, window, cx);
        });
        let slot = target.clone();
        let loaded = cx.subscribe(&answer, move |this, _, event: &HostEvent, cx| {
            if matches!(
                event,
                HostEvent::Resized(_) | HostEvent::PreparationFailed(_)
            ) {
                remeasure(this, slot.get(), cx);
            }
        });
        Self {
            answer,
            target,
            appearance,
            _events: events,
            _loaded: loaded,
        }
    }
}

pub(super) fn render(
    block: &Block,
    v: &mut View<'_>,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = v.t;
    if v.state.openui.is_none() {
        v.state.openui = Some(Mounted::new(block, v, window, cx));
    }
    let mounted = v.state.openui.as_mut().unwrap();
    mounted.target.set(v.target);
    let appearance = Appearance::new(t, !v.editable);
    if mounted.appearance != appearance {
        appearance.apply(&mounted.answer, cx);
        mounted.appearance = appearance;
    }
    let mut body = test_target(
        col()
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .child(mounted.answer.clone()),
        "reply-card-openui",
    );
    if mounted.answer.read(cx).error().is_some() {
        return body.child(
            div()
                .text_color(t.c("text-secondary"))
                .child(block.source.clone()),
        );
    }
    if let Some(answer) = &v.state.preview {
        body = body.child(
            col()
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .border_t_1()
                .border_color(t.c("border-default"))
                .pt(px(8.))
                .child(
                    div()
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Reply preview", "回答预览")),
                )
                .child(div().min_w_0().child(answer.clone()))
                .child(
                    row()
                        .gap(px(6.))
                        .justify_end()
                        .child(v.button(t.tr("Cancel", "取消"), Action::Preview(None), true, cx))
                        .child(v.button(
                            t.tr("Reply", "发送回答"),
                            Action::Submit(answer.clone()),
                            v.editable && !answer.trim().is_empty(),
                            cx,
                        )),
                ),
        );
    }
    body
}
