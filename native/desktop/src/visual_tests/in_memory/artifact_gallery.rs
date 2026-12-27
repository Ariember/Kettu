use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::{
    Page,
    artifacts_live::{LiveArrange, LiveKind},
    host::{Host, Request},
};
use gpui::{point, px};
use serde_json::{Value, json};

fn item(i: usize) -> Value {
    json!({
        "id": format!("art_{i:016}"),
        "title": if i == 1 { "Alpha".to_owned() } else { format!("Report {i}") },
        "kind": if i == 1 { "diagram" } else { "web" },
        "agentId": "codex",
        "project": "C:/repo", "projectName": "repo",
        "version": 1, "size": 128, "updatedAt": 1000 - i,
        "unseen": i == 1, "editing": false, "supported": false
    })
}

type Command = (usize, u32, Value);

fn gallery(zh: bool, dark: bool, width: f32, height: f32) -> (Harness, impl Fn() -> Vec<Command>) {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Original".into())],
    );
    let (mut host, requests) = Host::fixture();
    host.ready = true;
    h.update(|app, window, cx| {
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        app.live_artifacts.loaded = true;
        app.live_artifacts.items = (0..100)
            .map(|i| serde_json::from_value(item(i)).unwrap())
            .collect();
        app.navigate(Page::Artifacts, window, cx);
        cx.notify();
    });
    h.draw();
    (h, move || {
        std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|command| match command.request {
                Request::Service {
                    service: "artifacts",
                    data,
                    token,
                } => Some((command.id, token, data)),
                _ => None,
            })
            .collect()
    })
}

fn scroll(h: &mut Harness, delta: f32) {
    let viewport = h.update(|_, window, _| window.viewport_size());
    let p = point(viewport.width * 0.75, viewport.height * 0.5);
    // GPUI routes a scroll through the hitboxes under the last mouse move.
    h.window.simulate_mouse_move(p);
    h.draw();
    h.window.simulate_scroll(p, point(px(0.), px(delta)));
    h.draw();
}

fn click(h: &mut Harness, target: &str) {
    let viewport = h.update(|_, window, _| window.viewport_size());
    // On narrow windows a selection or rename bar can push row one below the fold.
    if target.starts_with("live-art-card-")
        && bounds(target)
            .ok()
            .is_none_or(|r| r.center().y >= viewport.height)
    {
        scroll(h, -220.);
    }
    let p = bounds(target).unwrap().center();
    assert!(
        p.x >= px(0.) && p.x < viewport.width && p.y >= px(0.) && p.y < viewport.height,
        "{target} at {p:?}"
    );
    h.window.simulate_mouse_move(p);
    h.draw();
    h.window.simulate_click(p, MouseButton::Left);
    h.draw();
}

fn title(index: usize) -> String {
    format!("live-art-title-art_{index:016}")
}

#[test]
fn live_gallery_filters_searches_sorts_and_selects_without_opening() {
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = gallery(zh, dark, width, height);
        let first = bounds("live-art-card-0").unwrap();
        let second = bounds("live-art-card-1").unwrap();
        assert!(first.left() >= px(0.) && second.right() <= px(width));
        assert!(bounds("live-art-card-99").is_err());
        assert!(bounds(&title(0)).unwrap().left() < bounds(&title(1)).unwrap().left());

        click(&mut h, "live-arts-filter");
        click(&mut h, "live-arts-menu-changed");
        assert!(bounds(&title(0)).is_err());
        assert!(bounds(&title(1)).is_ok());
        click(&mut h, "live-arts-only-changed");
        click(
            &mut h,
            &format!("live-arts-tab-{}", LiveKind::Diagram.idx()),
        );
        h.read(|app, _| assert_eq!(app.live_artifacts.kind_filter, Some(LiveKind::Diagram)));
        assert!(bounds(&title(0)).is_err());
        click(&mut h, "live-arts-tab-all");

        h.window.simulate_keystroke("ctrl-f");
        h.draw();
        h.window.simulate_input("ALPHA");
        h.draw();
        assert!(bounds(&title(1)).is_ok());
        assert!(bounds(&title(0)).is_err());
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds(&title(0)).is_ok());

        click(&mut h, "live-arts-arrange");
        click(&mut h, "live-arts-menu-name");
        h.read(|app, _| assert_eq!(app.live_artifacts.arrange, LiveArrange::Name));
        assert!(bounds(&title(1)).unwrap().left() < bounds(&title(0)).unwrap().left());
        click(&mut h, "live-arts-select");
        click(&mut h, "live-art-card-0");
        assert!(bounds("live-art-checked-0").is_ok());
        assert!(bounds("live-art-checked-1").is_err());
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("live-art-checked-0").is_err());
        h.read(|app, _| assert!(app.live_artifacts.selected_id.is_none()));
        assert!(requests().is_empty());
    }
}

#[test]
fn bulk_move_requires_confirmation_and_stops_on_the_first_failed_response() {
    let (mut h, requests) = gallery(true, false, 1380., 860.);
    click(&mut h, "live-arts-select");
    for i in 0..3 {
        click(&mut h, &format!("live-art-card-{i}"));
    }
    click(&mut h, "live-arts-bulk-trash");
    assert!(requests().is_empty());
    click(&mut h, "live-arts-bulk-trash");
    let [(id, token, first)]: [Command; 1] = requests().try_into().unwrap();
    assert_eq!(first["action"], "trash");
    assert_eq!(first["id"], item(0)["id"]);
    click(&mut h, "live-art-card-3");
    h.window.simulate_keystroke("ctrl-a");
    h.draw();
    click(&mut h, "live-arts-select");
    assert!(bounds("live-art-checked-0").is_ok());
    assert!(bounds("live-art-checked-3").is_err());
    assert!(requests().is_empty());
    let mut deleted = item(0);
    deleted["deletedAt"] = json!(1001);
    let response = json!({"items": [item(1), item(2), item(3)], "deleted": [deleted]});
    h.update(|app, w, cx| app.receive_artifacts(id, token, Ok(response), w, cx));
    h.draw();
    let [(id, token, second)]: [Command; 1] = requests().try_into().unwrap();
    assert_eq!(second["action"], "trash");
    assert_eq!(second["id"], item(1)["id"]);
    h.update(|app, w, cx| app.receive_artifacts(id, token, Err("conflict".into()), w, cx));
    h.draw();
    assert!(requests().is_empty());
    h.read(|app, _| {
        let s = &app.live_artifacts;
        assert_eq!(s.action_error.as_deref(), Some("conflict"));
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.deleted.len(), 1);
    });
    assert!(bounds("live-art-checked-0").is_ok());
    assert!(bounds("live-art-checked-1").is_ok());
    assert!(bounds("live-art-checked-2").is_err());
}

#[test]
fn live_gallery_keeps_a_rename_draft_when_another_card_is_clicked() {
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = gallery(zh, dark, width, height);
        let card = bounds("live-art-card-0").unwrap().center();
        h.window.simulate_mouse_move(card);
        h.draw();
        click(&mut h, "live-art-more-0");
        click(&mut h, "live-arts-menu-rename");
        let name = if zh {
            "未保存的新名称"
        } else {
            "Unsaved title"
        };
        h.window.simulate_input(name);
        h.draw();
        h.read(|app, cx| {
            let draft = app.live_artifacts.renaming.as_ref().unwrap();
            assert_eq!(draft.input.read(cx).value().as_ref(), name);
        });
        click(&mut h, "live-art-card-1");
        h.read(|app, cx| {
            assert!(app.live_artifacts.selected_id.is_none());
            assert!(
                app.toasts.message().is_some(),
                "the blocked navigation should explain why"
            );
            let draft = app.live_artifacts.renaming.as_ref().unwrap();
            assert_eq!(draft.id, "art_0000000000000000");
            assert_eq!(draft.input.read(cx).value().as_ref(), name);
        });
        click(&mut h, "live-art-more-1");
        click(&mut h, "live-arts-menu-rename");
        click(
            &mut h,
            &format!("live-arts-make-{}", LiveKind::Document.idx()),
        );
        h.read(|app, cx| {
            assert_eq!(app.page, Page::Artifacts);
            let draft = app.live_artifacts.renaming.as_ref().unwrap();
            assert_eq!(draft.id, "art_0000000000000000");
            assert_eq!(draft.input.read(cx).value().as_ref(), name);
        });
        assert!(requests().is_empty());
    }
}

#[test]
fn live_gallery_recycles_rows_and_starts_a_localized_diagram_draft() {
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = gallery(zh, dark, width, height);
        assert!(bounds("live-art-card-0").is_ok());
        scroll(&mut h, -50000.);
        let last = bounds("live-art-card-99").unwrap();
        assert!(last.top() >= px(0.) && last.bottom() <= px(height));
        assert!(
            bounds("live-art-card-0")
                .ok()
                .is_none_or(|r| r.bottom() < px(0.))
        );
        h.window.simulate_keystroke("ctrl-f");
        h.draw();
        click(
            &mut h,
            &format!("live-arts-make-{}", LiveKind::Diagram.idx()),
        );
        h.read(|app, cx| {
            assert_eq!(app.page, Page::Chat);
            assert_eq!(
                app.composer.value(cx),
                if zh {
                    "画一张图 artifact："
                } else {
                    "Make a diagram artifact: "
                }
            );
            assert!(app.sessions[app.active].messages.is_empty());
        });
        assert!(requests().is_empty());
    }
}
