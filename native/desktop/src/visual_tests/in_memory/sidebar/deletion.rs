//! The session service broadcasts removals separately from the write replies.
use super::{CASES, Harness, MouseButton, bounds};
use crate::host::{CommandLine, Host, Request};
use async_channel::Receiver;
use serde_json::{Value, json};
use std::time::Duration;

fn setup(
    zh: bool,
    dark: bool,
    width: f32,
    height: f32,
) -> (Harness, Receiver<CommandLine>, [usize; 3]) {
    let mut h = Harness::new(zh, dark, width, height, vec![]);
    let (host, commands) = Host::fixture();
    let ids = h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        let keys = ["first", "second", "third"];
        let sessions = keys.map(|id| json!({
            "id":id, "handle":id, "projectPath":"example", "agentId":"codex",
            "title":id, "createdAt":100, "updatedAt":500, "permissionCount":0, "status":"closed"
        }));
        app.fixture_update(json!({
            "op":"catalog","projects":[{"path":"example","name":"Example","missing":false,"handle":"example"}],
            "sessions":sessions
        }),window,cx);
        if app.layout.narrow && !app.layout.drawer {
            app.toggle_sidebar(cx);
        }
        keys.map(|key| app.session_index_by_key(key).unwrap())
    });
    h.draw();
    (h, commands, ids)
}

fn request(commands: &Receiver<CommandLine>, action: &str) -> (usize, u32, Value) {
    std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|line| match line.request {
            Request::Service {
                service: "sessions",
                token,
                data,
            } if data["action"] == action => Some((line.id, token, data)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {action} request"))
}

fn reply(h: &mut Harness, id: usize, token: u32, data: Value) {
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({"op":"service","service":"sessions","id":id,"token":token,
            "data":data}),
            window,
            cx,
        );
    });
    h.draw();
}

fn inspect(h: &mut Harness, commands: &Receiver<CommandLine>) {
    inspected(h, request(commands, "inspectDelete"), true);
}

fn inspected(h: &mut Harness, (id, token, data): (usize, u32, Value), quick: bool) {
    reply(
        h,
        id,
        token,
        json!({"action":"inspectDelete", "handles":data["handles"],
        "rootHandles":data["handles"], "descendantCount":0, "folders":[],
        "runningWork":{"items":[],"unverified":false}, "worktrees":[], "canDeleteAtOnce":quick}),
    );
}

fn removed(h: &mut Harness, key: &str) {
    reply(h, 0, 0, json!({"event":"removed","key":key}));
}

#[test]
fn project_remove_from_sidebar_confirms_without_opening_the_git_pane() {
    use super::{open_project_menu, projects_click};

    for (zh, dark, width, height) in CASES {
        let (mut h, commands, ids) = setup(zh, dark, width, height);
        h.update(|app, window, cx| {
            if dark {
                app.open_session(ids[0], window, cx);
            } else {
                app.select_live_project("example".into(), window, cx);
            }
            if app.layout.narrow && !app.layout.drawer {
                app.toggle_sidebar(cx);
            }
            if !dark {
                app.composer.focus(window, cx);
            }
        });
        h.draw();
        if !dark {
            h.window.simulate_input("keep this draft");
            h.draw();
            h.read(|app, cx| assert_eq!(app.composer.value(cx), "keep this draft"));
        }
        let original_pane = h.read(|app, _| app.pane);
        let project_requests = || {
            std::iter::from_fn(|| commands.try_recv().ok())
                .filter_map(|line| match line.request {
                    Request::Service {
                        service: "projects",
                        token,
                        data,
                    } => Some((line.id, token, data)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // Discard startup list and folder status requests.
        let _ = project_requests();
        for cancel in [true, false] {
            open_project_menu(&mut h);
            projects_click(&mut h, "proj-menu-remove");
            h.read(|app, _| {
                assert_eq!(app.pane, original_pane);
                assert!(!app.live_worktrees.visible);
                assert!(app.has_blocking_non_overlay_popup());
                assert!(!app.sidebar.has_popup());
            });
            assert!(bounds("project-remove-confirm").is_ok());
            if cancel {
                projects_click(&mut h, "project-remove-cancel");
            } else {
                h.window.simulate_keystroke("tab");
                h.draw();
                h.window.simulate_keystroke("shift-tab");
                h.draw();
                h.window.simulate_keystroke("escape");
                h.draw();
            }
            assert!(bounds("project-remove-confirm").is_err());
            h.update(|app, window, cx| assert!(app.focus.contains_focused(window, cx)));
            assert!(bounds("folder-btn:example").is_ok());
            assert!(project_requests().is_empty());
        }

        open_project_menu(&mut h);
        projects_click(&mut h, "proj-menu-remove");
        projects_click(&mut h, "project-remove-confirm");
        projects_click(&mut h, "project-remove-confirm");
        h.window.simulate_keystroke("escape");
        h.draw();
        let requests = project_requests();
        assert_eq!(requests.len(), 1);
        let (id, token, data) = &requests[0];
        assert_eq!(*id, 0);
        assert_eq!(*data, json!({"action":"remove","handle":"example"}));
        assert!(bounds("project-remove-confirm").is_ok());
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({"op":"service","service":"projects","id":0,"token":token,"error":"session_busy"}),
                window, cx,
            );
        });
        h.draw();
        assert!(bounds("project-remove-error").is_ok());
        assert!(bounds("folder-btn:example").is_ok());
        projects_click(&mut h, "project-remove-confirm");
        let retry = project_requests();
        assert_eq!(retry.len(), 1);
        assert_ne!(retry[0].1, *token);
        assert_eq!(retry[0].2, *data);
        for key in ["first", "second", "third"] {
            removed(&mut h, key);
        }
        let background = h.update(|app, window, cx| {
            let mut draft = crate::Session::blank("example".into(), app.theme);
            draft.draft = "unsent".into();
            let background = app.sessions.len();
            app.sessions.push(draft);
            app.fixture_update(
                json!({"op":"service","service":"projects","id":0,"token":retry[0].1,
                    "data":{"action":"remove","removedPath":"example"}}),
                window,
                cx,
            );
            background
        });
        h.draw();
        assert!(bounds("project-remove-confirm").is_err());
        assert!(bounds("folder-btn:example").is_err());
        h.read(|app, cx| {
            assert_eq!(app.pane, original_pane);
            assert!(app.live.as_ref().unwrap().project("example").is_none());
            assert!(ids.iter().all(|&id| !app.sessions[id].session_available()));
            assert!(app.sessions[app.active].is_draft());
            assert!(app.sessions[app.active].project.is_empty());
            assert_eq!(app.sessions[background].draft, "unsent");
            assert!(app.sessions[background].project.is_empty());
            if !dark {
                assert_eq!(app.composer.value(cx), "keep this draft");
            }
        });
    }
}

#[test]
fn native_delete_inspection_displays_queue_and_keeps_unverified_worktree() {
    use kettu_host_core::desktop::catalog::management::Management;
    use std::fs;

    let profile = tempfile::tempdir().unwrap();
    let state = profile.path().join("state");
    fs::create_dir(&state).unwrap();
    fs::write(
        state.join("sessions.json"),
        json!({"version":1, "sessions":[{
            "id":"first", "agentId":"codex", "projectPath":profile.path(),
            "origin":"user", "title":"Refactor", "acpSessionId":"",
            "parentId":null,"lastViewedAt":100,"branch":null,"description":null,
            "createdAt":100, "updatedAt":500,
            "queue":[{"id":"q1","text":"queued"},{"id":"q2","text":"queued"}],
            "worktree":{"path":profile.path().join("feature"), "branch":"fix",
                "base":"main", "baseOid":"a".repeat(40)}
        }]})
        .to_string(),
    )
    .unwrap();
    for (zh, dark, width, height) in CASES {
        let (mut h, commands, [id, ..]) = setup(zh, dark, width, height);
        h.update(|app, window, cx| app.request_delete_sessions(vec![id], true, window, cx));
        let (row, token, data) = request(&commands, "inspectDelete");
        let inspection = Management::default()
            .sessions(
                profile.path(),
                &data,
                &[],
                &[("first".into(), "first".into())],
                501,
            )
            .unwrap();
        reply(&mut h, row, token, inspection);
        h.read(|app, _| {
            let dialog = app.session_delete_dialog().unwrap();
            assert!(!dialog.inspect_failed);
            assert!(dialog.running_work.unverified);
            let item = &dialog.running_work.items[0];
            assert_eq!(item.kind, "queued");
            assert_eq!(item.name, "Refactor");
            assert_eq!(item.count, 2);
            assert_eq!(dialog.worktrees[0].folder_name, "feature");
            assert_eq!(dialog.folders[0].branch.as_deref(), Some("fix"));
            assert!(dialog.worktrees[0].inspect_failed);
            assert!(!dialog.has_solo_worktrees());
        });
        h.window.simulate_keystroke("escape");
        h.read(|app, _| assert!(app.session_delete_dialog().is_none()));
    }
}

#[test]
fn delete_from_menu_waits_for_inspection_and_plays_once_after_confirmation() {
    for (zh, dark, width, height) in CASES {
        let (mut h, commands, [id, ..]) = setup(zh, dark, width, height);
        if zh {
            h.update(|app, window, cx| {
                app.open_session(id, window, cx);
                if app.layout.narrow && !app.layout.drawer {
                    app.toggle_sidebar(cx);
                }
                assert_eq!(app.active, id);
            });
            h.draw();
        }
        let target = format!("sidebar-session-{id}");
        let dust = format!("delete-dust-{id}");
        let row = bounds(&target).unwrap();
        h.window.simulate_mouse_move(row.center());
        h.window.simulate_click(row.center(), MouseButton::Right);
        h.draw();
        h.window.simulate_keystroke("backspace");
        h.draw();
        h.read(|app, _| assert!(app.session_delete_dialog().unwrap().inspecting));
        h.window.simulate_keystroke("enter");
        inspect(&mut h, &commands);
        h.read(|app, _| assert!(!app.session_delete_dialog().unwrap().inspecting));
        let motion = zh == dark;
        if motion {
            h.update(|app, _, cx| {
                app.settings.set_system_motion(false);
                app.settings.always_reduce_motion = false;
                app.settings.background_motion = true;
                cx.set_reduce_motion(false);
                cx.notify();
            });
            h.draw();
        }
        let confirm = bounds("delete-dialog-confirm").unwrap().center();
        h.window.simulate_mouse_move(confirm);
        h.window.simulate_click(confirm, MouseButton::Left);
        h.draw();
        let (row_id, token, data) = request(&commands, "delete");
        assert_eq!(row_id, id);
        assert_eq!(data, json!({"action":"delete","handle":"first"}));
        h.read(|app, _| {
            assert!(!app.sessions[id].session_available());
            assert!(app.sessions[id].live.deleting());
            assert!(!app.sessions[id].live.is_unlisted());
            assert_eq!(app.sessions[id].live.live_handle(), Some("first"));
            assert_ne!(app.active, id);
            assert!(!app.layout.narrow || app.layout.drawer);
        });
        assert!(
            bounds(&target).is_err(),
            "still visible before host confirmation at {width}, zh={zh}, dark={dark}"
        );
        assert_eq!(bounds(&dust).is_ok(), motion);
        h.app.advance_clock(Duration::from_millis(200));
        removed(&mut h, "first");
        assert!(bounds(&target).is_err());
        assert_eq!(bounds(&dust).is_ok(), motion);
        h.read(|app, _| {
            assert!(!app.sessions[id].session_available());
            assert_ne!(app.active, id);
            assert!(!app.layout.narrow || app.layout.drawer);
            assert!(app.sessions[id].live.deleting());
        });
        h.app.advance_clock(Duration::from_millis(170));
        reply(
            &mut h,
            id,
            token,
            json!({"action":"delete","key":"first","deleted":["first"]}),
        );
        h.read(|app, _| {
            assert!(!app.sessions[id].live.deleting());
            assert_eq!(
                app.toasts.message(),
                Some(app.theme.tr("Session deleted.", "已删除会话。"))
            );
        });
        removed(&mut h, "first");
        h.app.advance_clock(Duration::from_millis(330));
        h.update(|_, _, cx| cx.notify());
        h.draw();
        assert!(bounds(&dust).is_err() && bounds(&target).is_err());
    }
}

#[test]
fn pending_tree_keeps_drafts_and_only_restores_rows_still_on_the_host() {
    let (mut h, commands, [parent, child, other]) = setup(false, true, 1280., 840.);
    h.update(|app, window, cx| {
        app.sessions[child]
            .live
            .bind_test_hierarchy("second", Some("first"), false);
        app.sessions[child].draft = "keep me".into();
        app.request_delete_sessions(vec![parent], false, window, cx);
    });
    let (id, token, data) = request(&commands, "inspectDelete");
    reply(
        &mut h,
        id,
        token,
        json!({"action":"inspectDelete","handles":data["handles"],"rootHandles":data["handles"],
            "descendantCount":1,"folders":[],"runningWork":{"items":[]},"worktrees":[]}),
    );
    h.update(|app, window, cx| app.confirm_session_delete(window, cx));
    let (_, token, _) = request(&commands, "delete");
    h.update(|app, window, cx| {
        assert!(!app.sessions[parent].session_available());
        assert!(!app.sessions[child].session_available());
        assert_eq!(app.sessions[child].live.parent_key(), Some("first"));
        app.open_session(other, window, cx);
    });
    reply(
        &mut h,
        parent,
        token,
        json!({"action":"delete","key":"first","deleted":["first"],"alreadyGone":true}),
    );
    h.read(|app, _| {
        assert!(app.sessions[parent].live.is_unlisted());
        assert!(app.sessions[child].session_available());
        assert_eq!(app.sessions[child].live.parent_key(), None);
        assert_eq!(app.sessions[child].draft, "keep me");
        assert_eq!(app.active, other);
        assert_eq!(app.toasts.message(), Some("Session was already gone."));
    });
}

#[test]
fn pending_delete_rolls_back_on_disconnect_but_never_revives_a_confirmed_removal() {
    let (mut h, commands, [a, b, ..]) = setup(false, false, 1280., 840.);
    h.update(|app, window, cx| app.request_delete_sessions(vec![a, b], true, window, cx));
    inspect(&mut h, &commands);
    let (_, ta, _) = request(&commands, "delete");
    let (_, tb, _) = request(&commands, "delete");
    removed(&mut h, "first");
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({"op":"service","service":"sessions","id":a,"token":ta,"error":"request_failed"}),
            window,
            cx,
        );
        assert!(app.sessions[a].live.is_unlisted());
        assert!(!app.sessions[b].session_available());
        app.disconnect_sessions();
        assert!(!app.sessions[a].session_available());
        assert!(app.sessions[b].session_available());
        assert!(!app.sessions[b].live.deleting());
    });
    reply(
        &mut h,
        b,
        tb,
        json!({"action":"delete","key":"second","deleted":["second"]}),
    );
    h.read(|app, _| assert!(app.sessions[b].session_available()));
}

#[test]
fn quick_checks_complete_out_of_order_without_replacing_or_reviving_a_dialog() {
    let (mut h, commands, [a, b, c]) = setup(false, false, 1280., 840.);
    let launch = |h: &mut Harness, id, quick| {
        h.update(|app, window, cx| app.request_delete_sessions(vec![id], quick, window, cx));
        request(&commands, "inspectDelete")
    };
    let first = launch(&mut h, a, true);
    let second = launch(&mut h, b, true);
    let third = launch(&mut h, c, false);
    inspected(&mut h, second, true);
    assert_eq!(request(&commands, "delete").0, b);
    inspected(&mut h, first, false);
    h.read(|app, _| {
        let dialog = app.session_delete_dialog().unwrap();
        assert_eq!(dialog.targets, [c]);
        assert!(dialog.inspecting);
    });
    h.window.simulate_keystroke("escape");
    inspected(&mut h, third, true);
    h.read(|app, _| {
        let dialog = app.session_delete_dialog().unwrap();
        assert_eq!(dialog.targets, [a]);
        assert!(!dialog.inspecting);
        assert!(!app.sessions[c].live.changing());
    });
    h.update(|app, window, cx| app.confirm_session_delete(window, cx));
    assert_eq!(request(&commands, "delete").0, a);
    h.read(|app, _| assert!(app.session_delete_dialog().is_none()));
}

#[test]
fn delete_batches_report_independently_and_keep_the_failed_row_for_retry() {
    let (mut h, commands, [a, b, c]) = setup(false, false, 1280., 840.);
    let launch = |h: &mut Harness, ids| {
        h.update(|app, window, cx| app.request_delete_sessions(ids, true, window, cx));
        inspect(h, &commands);
    };
    launch(&mut h, vec![a, b]);
    let (_, ta, _) = request(&commands, "delete");
    let (_, tb, _) = request(&commands, "delete");
    launch(&mut h, vec![c]);
    let (_, tc, _) = request(&commands, "delete");
    h.read(|app, _| {
        for id in [a, b, c] {
            assert!(!app.sessions[id].session_available());
        }
    });
    removed(&mut h, "first");
    reply(
        &mut h,
        a,
        ta,
        json!({"action":"delete","key":"first","deleted":["first"]}),
    );
    reply(
        &mut h,
        c,
        tc,
        json!({"action":"delete","key":"third","deleted":["third"]}),
    );
    h.read(|app, _| {
        assert_eq!(app.toasts.message(), Some("Session deleted."));
        assert!(!app.sessions[b].session_available());
    });
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({"op":"service","service":"sessions","id":b,
            "token":tb,"error":"session_busy"}),
            window,
            cx,
        );
        assert!(app.sessions[b].session_available());
        assert!(!app.sessions[b].live.changing());
        assert_eq!(
            app.toasts.message(),
            Some("Deleted 1 of 2 sessions: Stop the running session before deleting.")
        );
    });
    h.draw();
    assert!(bounds(&format!("sidebar-session-{b}")).is_ok());
    launch(&mut h, vec![b]);
    let (_, retry, _) = request(&commands, "delete");
    reply(
        &mut h,
        b,
        retry,
        json!({"action":"delete","key":"second","deleted":["second"]}),
    );
    h.read(|app, _| assert!(!app.sessions[b].session_available()));
}
