//! Build presentation order from stable session indices. Sidebar actions,
//! split panes and the host all keep their original session IDs.

use std::cmp::Reverse;

use super::{FolderStats, SessionSortMode, session_is_running};
use crate::Session;

// src/shared/sidebar-reveal.ts::SIDEBAR_ROWS_SHOWN
pub(super) const ROWS_SHOWN: usize = 5;

/// Folders and Activity count sessions. The Overview badge counts requests.
pub(super) fn visible_rows(sessions: &[Session]) -> (Vec<usize>, FolderStats, usize) {
    let mut ids = Vec::new();
    let mut stats = FolderStats::default();
    let mut approvals = 0;
    for (id, session) in sessions.iter().enumerate() {
        if session.archived || session.is_draft() {
            continue;
        }
        ids.push(id);
        stats.record(session);
        // Avoid walking long histories on every streamed token.
        if session.live.permissions > 0 {
            approvals += session.live.permissions;
        } else if session.waiting {
            approvals += session
                .messages
                .iter()
                .filter(|entry| entry.pending())
                .count();
        }
    }
    (ids, stats, approvals)
}

pub(super) fn badge_text(waiting: usize) -> String {
    if waiting > 99 {
        "99+".into()
    } else {
        waiting.to_string()
    }
}

fn timestamps(session: &Session) -> (Option<i128>, Option<i128>) {
    let created = session
        .started_at
        .map(|time| time.unix_timestamp_nanos().div_euclid(1_000_000));
    // Locally created sessions have a first-send time but no host summary yet.
    (
        session.host_info.updated_at.map(i128::from).or(created),
        created,
    )
}

/// Equivalent to session-pin.ts for the two modes exposed here. The example
/// sessions' construction times are incidental, so keep their authored order.
pub(super) fn sort_rows(
    ids: &mut [usize],
    sessions: &[Session],
    mode: SessionSortMode,
    demo: bool,
) {
    match mode {
        SessionSortMode::Title => ids.sort_by_cached_key(|&id| sessions[id].title.to_lowercase()),
        SessionSortMode::Activity if !demo => {
            ids.sort_by_key(|&id| (Reverse(timestamps(&sessions[id])), id))
        }
        SessionSortMode::Activity => {}
    }
}

/// Activity keeps the status buckets separate. Their tie-breaker is the
/// row ID directly, without the project view's creation-time tie-breaker.
pub(super) fn sort_activity(ids: &mut [usize], sessions: &[Session], demo: bool) {
    if !demo {
        ids.sort_by_key(|&id| (Reverse(timestamps(&sessions[id]).0), id));
    }
}

/// Match sidebar-drafts.ts::limitSidebarRows / keepInSight. Limiting a
/// folder must never put a request, active run, visible chat or draft out of reach.
pub(super) fn limit_rows(ids: &mut Vec<usize>, sessions: &[Session], active: Option<usize>) {
    let mut position = 0;
    ids.retain(|&id| {
        let session = &sessions[id];
        position += 1;
        position <= ROWS_SHOWN
            || Some(id) == active
            || session.waiting
            || session_is_running(session)
            || !session.draft.trim().is_empty()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn chat(title: &str, created: i64, updated: Option<i64>) -> Session {
        let mut session = Session::new(
            String::new(),
            title,
            FAKE_AGENT,
            vec![Message::User("hello".into())],
        );
        session.started_at = Some(
            time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(created) * 1_000_000)
                .unwrap(),
        );
        session.host_info.updated_at = updated;
        session
    }

    fn permission(approved: Option<bool>) -> Message {
        Message::Permission {
            title: "Review".into(),
            detail: String::new(),
            approved,
        }
    }

    #[test]
    fn badge_counts_unanswered_requests_once_across_non_archived_chats() {
        let mut chat = chat("Concurrent approvals", 1, None);
        chat.messages.extend([
            permission(None),
            permission(Some(false)),
            permission(None),
            permission(Some(true)),
            permission(None),
        ]);
        chat.waiting = true;
        chat.running = true;
        let (_, stats, approvals) = visible_rows(std::slice::from_ref(&chat));
        assert_eq!((stats.waiting, stats.running, approvals), (1, 0, 3));
        chat.messages[1] = permission(Some(true));
        assert_eq!(visible_rows(std::slice::from_ref(&chat)).2, 2);
        let mut archived = Session::new(
            String::new(),
            "Archived",
            FAKE_AGENT,
            vec![permission(None)],
        );
        archived.archived = true;
        let active = Session::new(String::new(), "New", FAKE_AGENT, vec![permission(None)]);
        let blank = Session::new(String::new(), "Blank", FAKE_AGENT, vec![]);
        let (rows, stats, approvals) = visible_rows(&[chat, archived, active, blank]);
        assert_eq!(rows, [0, 2]);
        assert_eq!((stats.waiting, approvals), (2, 3));
        assert_eq!(badge_text(99), "99");
        assert_eq!(badge_text(100), "99+");
    }

    #[test]
    fn activity_orders_by_update_then_creation_without_reassigning_session_ids() {
        let sessions = [
            chat("first", 10, Some(40)),
            chat("second", 20, Some(40)),
            chat("third", 45, None),
            chat("fourth", 15, Some(50)),
            chat("other folder", 41, Some(70)),
        ];
        let mut group = [0, 1, 2, 3];
        sort_rows(&mut group, &sessions, SessionSortMode::Activity, false);
        assert_eq!(group, [3, 2, 1, 0]);
        assert_eq!(sessions[group[0]].title, "fourth");
        assert_eq!(sessions[0].title, "first");
        sort_activity(&mut group, &sessions, false);
        assert_eq!(group, [3, 2, 0, 1]);
        sort_rows(&mut group, &sessions, SessionSortMode::Title, false);
        assert_eq!(group, [0, 3, 1, 2]);
        sort_rows(&mut group, &sessions, SessionSortMode::Activity, true);
        assert_eq!(group, [0, 3, 1, 2]);
    }

    #[test]
    fn limited_folders_retain_lower_priority_live_rows_in_order() {
        let mut sessions: Vec<_> = (0..11).map(|id| chat("test", id, None)).collect();
        sessions[6].running = true;
        sessions[7].waiting = true;
        sessions[8].draft = "unsent".into();
        let mut ids: Vec<_> = (0..sessions.len()).collect();
        limit_rows(&mut ids, &sessions, Some(10));
        assert_eq!(ids, [0, 1, 2, 3, 4, 6, 7, 8, 10]);
    }
}
