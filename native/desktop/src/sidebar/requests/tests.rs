use super::*;
use crate::inbox_live::{InboxKind, InboxStatus};
use serde_json::json;

fn session(key: &str, parent: Option<&str>) -> Session {
    let mut session = Session::new("project".into(), key, "CodexMark", Vec::new());
    session.live.bind_test_hierarchy(key, parent, false);
    session
}

fn handoff(session_id: &str) -> InboxItem {
    serde_json::from_value(json!({
        "id": "item",
        "sessionId": session_id,
        "title": "Review",
        "kind": "hand_off",
        "renderKind": "approval",
        "createdAt": 1,
        "updatedAt": 2,
        "unread": true,
        "status": "open"
    }))
    .unwrap()
}

#[test]
fn nested_requests_and_handoffs_use_their_owning_workflow_or_routine() {
    let mut sessions = vec![
        session("root", None),
        session("worker", Some("root")),
        session("child", Some("worker")),
        session("routine", None),
    ];
    sessions[0].live.source.task_id = Some("task".into());
    sessions[3].live.source.routine_id = Some("schedule".into());
    let index = SessionIndex::new(&sessions);
    let mut item = handoff("child");
    assert_eq!(index.key(2), "task:task");
    assert_eq!(index.inbox_key(&item), index.key(0));
    item.session_id = "missing".into();
    assert_eq!(index.inbox_key(&item), "session:missing");
    item.routine_id = Some("schedule".into());
    assert_eq!(index.inbox_key(&item), index.key(3));
    item.task_id = Some("different".into());
    assert_eq!(index.inbox_key(&item), "task:different");
    assert_eq!(inbox_signal(&item, false, 100), Some(InboxSignal::Waiting));
    item.kind = InboxKind::Failed;
    assert_eq!(inbox_signal(&item, false, 100), Some(InboxSignal::Waiting));
    item.kind = InboxKind::Report;
    assert_eq!(inbox_signal(&item, false, 100), Some(InboxSignal::Unread));
    item.kind = InboxKind::DefaultChosen;
    assert_eq!(inbox_signal(&item, false, 100), Some(InboxSignal::Unread));
}

#[test]
fn sidebar_respects_mute_snooze_and_unanswered_questions() {
    let mut item = handoff("session");
    assert_eq!(inbox_signal(&item, true, 100), None);
    item.kind = InboxKind::Report;
    item.details.items = serde_json::from_value(json!([{
        "id":"one", "title":"Which plan?", "choices":[]
    }]))
    .unwrap();
    item.later_at = Some(120);
    assert_eq!(inbox_signal(&item, false, 100), None);
    assert_eq!(inbox_signal(&item, false, 120), Some(InboxSignal::Waiting));
    item.status = InboxStatus::Done;
    assert_eq!(inbox_signal(&item, false, 120), Some(InboxSignal::Unread));
    assert_eq!(inbox_signal(&item, true, 120), None);
    item.unread = false;
    assert_eq!(inbox_signal(&item, false, 120), None);
}

#[test]
fn an_incomplete_or_cyclic_hierarchy_never_redirects_to_an_unrelated_session() {
    let sessions = [
        session("a", Some("b")),
        session("b", Some("a")),
        session("c", Some("other")),
    ];
    let index = SessionIndex::new(&sessions);
    assert_eq!(index.key(0), "session:a");
    assert_eq!(index.key(1), "session:b");
    assert_eq!(index.key(2), "session:c");
}

#[test]
fn overview_prefers_answerable_requests_and_separates_unread_from_waiting() {
    let mut targets = HashMap::new();
    for (key, destination, updated_at) in [
        ("task:a", Destination::Task("a".into()), 10),
        ("task:a", Destination::Session(3), 2),
        ("task:a", Destination::Inbox("link".into()), 12),
        ("task:b", Destination::Task("b".into()), 4),
        ("session:c", Destination::Inbox("other".into()), 13),
    ] {
        put(
            &mut targets,
            WaitingTarget {
                key: key.into(),
                title: key.into(),
                updated_at,
                mark: "CodexMark",
                destination,
            },
        );
    }
    let overview = Overview::finish(targets, 7);
    assert_eq!(overview.counts(), (3, 7));
    assert_eq!(overview.inline_count(), 2);
    assert_eq!(overview.waiting[0].key, "task:b");
    assert_eq!(overview.waiting[1].destination, Destination::Session(3));
    assert_eq!(overview.waiting[2].key, "session:c");
}
