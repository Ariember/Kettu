use super::*;

pub(super) enum Change {
    Answer(InboxAnswer),
    Later(i64),
}

impl Change {
    fn finishes(&self, item: &InboxItem) -> bool {
        match self {
            Self::Answer(InboxAnswer::Reply(reply)) => item.details.items.iter().all(|sub| {
                sub.answered.is_some() || reply.items.iter().any(|answer| answer.item_id == sub.id)
            }),
            Self::Answer(InboxAnswer::Action(_)) | Self::Later(_) => true,
        }
    }
}

pub(super) struct Pending {
    item: InboxItem,
    change: Change,
    ready: bool,
    _timer: gpui::Task<()>,
}

fn same_request(before: &InboxItem, current: &InboxItem) -> bool {
    if current.status != InboxStatus::Open {
        return false;
    }
    if before == current {
        return true;
    }
    // Marking an item read also bumps its revision, without changing the question.
    if before.unread == current.unread {
        return false;
    }
    let mut read = before.clone();
    read.unread = current.unread;
    read.updated_at = current.updated_at;
    read == *current
}

impl State {
    pub(crate) fn matches_inbox_snapshot(&self, before: &InboxItem) -> bool {
        self.item(&before.id)
            .is_some_and(|current| same_request(before, current))
    }

    pub(crate) fn pending_resolution(&self, item: &InboxItem) -> bool {
        self.committing.as_deref() == Some(item.id.as_str())
            || self.queued_changes.iter().any(|pending| {
                pending.item.id == item.id
                    && pending.change.finishes(item)
                    && same_request(&pending.item, item)
            })
    }

    pub(crate) fn undoable_inbox_change(&self) -> Option<(&str, &str, bool)> {
        self.queued_changes
            .iter()
            .rev()
            .find(|p| !p.ready)
            .map(|p| {
                (
                    p.item.id.as_str(),
                    p.item.title.as_str(),
                    matches!(p.change, Change::Later(_)),
                )
            })
    }

    pub(crate) fn has_pending_change(&self, id: &str) -> bool {
        self.queued_changes.iter().any(|p| p.item.id == id)
    }

    pub(crate) fn undo_inbox_change(&mut self, id: &str) -> bool {
        let Some(i) = self
            .queued_changes
            .iter()
            .position(|p| p.item.id == id && !p.ready)
        else {
            return false;
        };
        self.queued_changes.remove(i);
        true
    }
}

impl Workbench {
    pub(super) fn queue_inbox_change(
        &mut self,
        item: InboxItem,
        change: Change,
        cx: &mut Context<Self>,
    ) {
        if self.live_inbox.has_pending_change(&item.id) {
            return;
        }
        let id = item.id.clone();
        let timer = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(6))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(pending) = this
                    .live_inbox
                    .queued_changes
                    .iter_mut()
                    .find(|p| p.item.id == id)
                {
                    pending.ready = true;
                    this.flush_inbox_changes(cx);
                    cx.notify();
                }
            });
        });
        self.live_inbox.queued_changes.push_back(Pending {
            item,
            change,
            ready: false,
            _timer: timer,
        });
        cx.notify();
    }

    pub(super) fn flush_inbox_changes(&mut self, cx: &mut Context<Self>) {
        while !self.live_inbox.bulk_busy()
            && self
                .live_inbox
                .queued_changes
                .front()
                .is_some_and(|p| p.ready)
        {
            let Some(pending) = self.live_inbox.queued_changes.pop_front() else {
                break;
            };
            let id = pending.item.id.clone();
            if !self.services_ready() || self.live.is_none() {
                self.notice(error_label("request_failed", self.theme), cx);
                continue;
            }
            if !self
                .live_inbox
                .item(&id)
                .is_some_and(|item| same_request(&pending.item, item))
            {
                self.notice(
                    self.theme.tr(
                        "This message changed. Review it before retrying.",
                        "消息有变动，请确认后再试。",
                    ),
                    cx,
                );
                continue;
            }
            let committing = pending.change.finishes(&pending.item).then(|| id.clone());
            match pending.change {
                Change::Answer(answer) => self.send_inbox_answer(id, answer, cx),
                Change::Later(at) => self.send_inbox_later(id, Some(at), cx),
            }
            if self.live_inbox.bulk_busy() {
                self.live_inbox.committing = committing;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_read_change_can_overtake_a_pending_answer() {
        let before: InboxItem = serde_json::from_value(json!({
            "id":"msg", "sessionId":"s", "title":"Question", "kind":"hand_off",
            "renderKind":"question", "createdAt":1,"updatedAt":1,"status":"open","unread":true
        }))
        .unwrap();
        let mut other = before.clone();
        other.unread = false;
        other.updated_at = 2;
        assert!(same_request(&before, &other));
        other.title = "Another question".to_owned();
        assert!(!same_request(&before, &other));
        other = before.clone();
        other.status = InboxStatus::Done;
        assert!(!same_request(&before, &other));
    }
}
