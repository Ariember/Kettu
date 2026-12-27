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
        let confirm = bounds("delete-dialog-confirm").unwrap().center();
        h.window.simulate_mouse_move(confirm);
        h.window.simulate_click(confirm, MouseButton::Left);
        h.draw();
        let (row_id, token, data) = request(&commands, "delete");
        assert_eq!(row_id, id);
        assert_eq!(data, json!({"action":"delete","handle":"first"}));
        h.read(|app, _| {
            assert!(app.sessions[id].session_available());
            assert!(app.sessions[id].live.deleting());
            assert!(!app.layout.narrow || app.layout.drawer);
        });
        assert!(
            bounds(&target).is_ok(),
            "waiting for removal at {width}, zh={zh}, dark={dark}"
        );
        assert!(bounds(&dust).is_err());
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
        h.app.advance_clock(Duration::from_millis(530));
        h.update(|_, _, cx| cx.notify());
        h.draw();
        assert!(bounds(&dust).is_err() && bounds(&target).is_err());
    }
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
    h.read(|app, _| assert_eq!(app.toasts.message(), Some("Session deleted.")));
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
