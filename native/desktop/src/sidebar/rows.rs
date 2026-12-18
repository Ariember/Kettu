//! Build presentation order from stable session indices. Sidebar actions,
//! split panes and the host all keep their original session IDs.

use std::cmp::Reverse;
use std::collections::HashSet;

use super::{FolderStats, SessionSortMode, session_is_running};
use crate::{Session, host::live::Live};

// src/shared/sidebar-reveal.ts::SIDEBAR_ROWS_SHOWN
pub(super) const ROWS_SHOWN: usize = 5;

pub(super) struct ProjectRows<'a> {
    pub pinned_projects: Vec<&'a str>,
    pub unpinned_projects: Vec<&'a str>,
    pub pinned_sessions: Vec<usize>,
}

pub(super) fn globally_pinned(session: &Session) -> bool {
    session.pinned && session.live.project_pinned_at.is_none()
}

pub(super) fn in_folder(session: &Session, path: &str, include_pinned: bool) -> bool {
    session.project == path && (include_pinned || !globally_pinned(session))
}

/// Live projects exist independently of their sessions. A global session pin
/// stays in Pinned even when its project moves there too.
pub(super) fn project_rows<'a>(
    live: Option<&'a Live>,
    local_pins: &'a [String],
    sessions: &'a [Session],
    ids: &[usize],
) -> ProjectRows<'a> {
    let mut seen = HashSet::new();
    let mut pinned = Vec::new();
    let mut unpinned_projects = Vec::new();
    let mut pinned_sessions = Vec::new();
    if let Some(live) = live {
        for project in &live.projects {
            let path = project.path.as_str();
            seen.insert(path);
            if let Some(at) = project.pinned_at() {
                pinned.push((at, path));
            } else {
                unpinned_projects.push(path);
            }
        }
    }
    for &id in ids {
        let session = &sessions[id];
        let local_pin = live.is_none() && local_pins.contains(&session.project);
        if globally_pinned(session) && !local_pin {
            pinned_sessions.push(id);
        } else if seen.insert(session.project.as_str()) && !local_pin {
            unpinned_projects.push(session.project.as_str());
        }
    }
    let pinned_projects = if live.is_some() {
        pinned.sort_unstable();
        pinned.into_iter().map(|(_, path)| path).collect()
    } else {
        local_pins
            .iter()
            .map(String::as_str)
            .filter(|path| seen.contains(path))
            .collect()
    };
    ProjectRows {
        pinned_projects,
        unpinned_projects,
        pinned_sessions,
    }
}

/// Folders and Activity count sessions. The Overview badge counts requests.
pub(super) fn visible_rows(sessions: &[Session]) -> (Vec<usize>, FolderStats, usize) {
    let mut ids = Vec::new();
    let mut stats = FolderStats::default();
    let mut approvals = 0;
    for (id, session) in sessions.iter().enumerate() {
        if !session.session_available() || session.is_draft() {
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
    if ids
        .iter()
        .any(|&id| sessions[id].live.project_pinned_at.is_some())
    {
        // Stable sort leaves the selected order intact below project-scoped pins.
        ids.sort_by_key(|&id| {
            let slot = &sessions[id].live;
            let at = slot.project_pinned_at;
            (at.is_none(), at, at.and(slot.session_key()))
        });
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
    fn empty_live_projects_use_the_host_pin_order_without_local_pins() {
        let mut live = Live::default();
        for (path, at) in [
            ("/z", Some(9)),
            ("/ordinary", None),
            ("/earliest", Some(0)),
            ("/a", Some(9)),
        ] {
            live.projects.push(
                serde_json::from_value(serde_json::json!({
                    "path":path, "name":path, "missing":at == Some(0), "pinnedAt":at
                }))
                .unwrap(),
            );
        }
        let local = ["/ordinary".into()];
        let rows = project_rows(Some(&live), &local, &[], &[]);
        assert_eq!(rows.pinned_projects, ["/earliest", "/a", "/z"]);
        assert_eq!(rows.unpinned_projects, ["/ordinary"]);
        assert!(rows.pinned_sessions.is_empty());
    }

    #[test]
    fn global_and_project_session_pins_keep_their_scope_when_the_folder_moves() {
        let mut sessions = [
            chat("Global", 1, None),
            chat("Active", 9, None),
            chat("Earlier pin", 2, None),
            chat("Later pin", 3, None),
        ];
        for s in &mut sessions {
            s.project = "/a".into();
        }
        sessions[0].pinned = true;
        for (id, at) in [(2, 4), (3, 5)] {
            sessions[id].pinned = true;
            sessions[id].live.project_pinned_at = Some(at);
        }
        let mut live = Live::default();
        for at in [Some(8), None] {
            live.projects = serde_json::from_value(serde_json::json!([
                {"path":"/a","name":"A","missing":false,"pinnedAt":at}
            ]))
            .unwrap();
            let ids = [0, 1, 2, 3];
            let rows = project_rows(Some(&live), &[], &sessions, &ids);
            assert_eq!(rows.pinned_projects.is_empty(), at.is_none());
            assert_eq!(rows.unpinned_projects.is_empty(), at.is_some());
            assert_eq!(rows.pinned_sessions, [0]);
            let mut folder: Vec<_> = ids
                .into_iter()
                .filter(|&id| in_folder(&sessions[id], "/a", false))
                .collect();
            for mode in [SessionSortMode::Activity, SessionSortMode::Title] {
                sort_rows(&mut folder, &sessions, mode, false);
                assert_eq!(folder, [2, 3, 1]);
            }
        }
        let local = ["/a".into()];
        let rows = project_rows(None, &local, &sessions, &[0, 1]);
        assert_eq!(rows.pinned_projects, ["/a"]);
        assert!(rows.pinned_sessions.is_empty());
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
