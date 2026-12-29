//! Bind reusable controls to the current live review. Only the host can submit a decision.
use gpui::{Context, Window};

use super::{GenUiTextEdit, ReviewKind, view::RenderOpts};
use crate::{
    Message, Workbench,
    genui::{self, Event, Target},
};

pub(super) fn component_options(opts: &RenderOpts<'_>, digest: &str) -> genui::RenderOpts {
    genui::RenderOpts {
        target: std::rc::Rc::new(Target {
            session_ix: opts.session_ix,
            msg_ix: opts.msg_ix,
            anchor: opts.anchor.map(str::to_owned),
            digest: digest.to_owned(),
        }),
        focused: opts.focused,
        width: opts.width,
        t: opts.t,
        code_family: opts.code_family,
    }
}

impl genui::Host for Workbench {
    fn on_genui(
        &mut self,
        target: &Target,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_ix = target.session_ix;
        let msg_ix = target.msg_ix;
        if self.active != session_ix {
            return;
        }
        let current = self
            .sessions
            .get(session_ix)
            .and_then(|session| session.messages.get(msg_ix));
        let Some(Message::Tool {
            info: Some(info), ..
        }) = current
        else {
            return;
        };
        let Some(review) = info.review.as_ref() else {
            return;
        };
        if review.kind != ReviewKind::Genui
            || review.digest != target.digest
            || self
                .host
                .as_ref()
                .and_then(|h| h.message_anchor(session_ix, msg_ix))
                != target.anchor.as_deref()
        {
            return;
        }

        if matches!(event, Event::Resized) {
            self.remeasure_thread_item(msg_ix);
            self.redraw_chat(cx);
            return;
        }
        if let Event::Local(action) = event {
            self.live_review
                .genui_views
                .entry(target.view_key())
                .or_default()
                .apply(action, window, cx);
            return;
        }
        let Some(anchor) = target.anchor.clone() else {
            return;
        };
        let digest = target.digest.clone();
        match event {
            Event::Change { key, value } => {
                self.set_genui_value(session_ix, anchor, digest, key, value, cx)
            }
            Event::Edit {
                key,
                initial,
                placeholder,
            } => self.open_genui_text_input(
                GenUiTextEdit {
                    session_ix,
                    anchor,
                    digest,
                    key,
                    initial,
                    placeholder,
                },
                window,
                cx,
            ),
            Event::Submit { action_id } => {
                self.submit_genui(session_ix, msg_ix, anchor, digest, action_id, cx)
            }
            Event::Local(_) | Event::Resized => unreachable!(),
        }
    }
}
