use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::{
    Page,
    artifacts_live::{
        LiveKind,
        frame::{FrameStatus, InlineMode},
        viewer::{Menu, PageWidth},
    },
    host::{CommandLine, Host, Request},
};
use gpui::px;
use serde_json::{Value, json};

const FIRST: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
const SECOND: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4";

fn item(id: &str, version: u64) -> Value {
    json!({
        "id":id, "kind":"document", "title":if id == FIRST { "A long project document with a version history" } else { "Notes" },
        "agentId":"codex", "version":version, "size":48, "updatedAt":if id == FIRST { 2000 } else { 1500 },
        "unseen":false, "editing":false, "supported":true, "project":"C:/repo", "projectName":"repo"
    })
}

fn detail(version: u64, latest: u64) -> Value {
    json!({
        "summary":item(FIRST,latest), "version":version, "latestVersion":latest,
        "title":"A long project document with a version history", "comments":[],
        "versions":(1..=latest).rev().map(|n| json!({"version":n,"byAgent":true,"createdAt":2000,"size":48})).collect::<Vec<_>>(),
        "content":{"kind":"document","markdown":if version == 1 { "# Plan" } else { "# Revised" },"truncated":false,"imageCount":0}
    })
}

type Requests = async_channel::Receiver<CommandLine>;

fn command(rx: &Requests, action: &str) -> (usize, u32, Value) {
    std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|cmd| match cmd.request {
            Request::Service {
                service: "artifacts",
                token,
                data,
            } if data["action"] == action => Some((cmd.id, token, data)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing artifact request: {action}"))
}

fn click(h: &mut Harness, name: &str) {
    let center = bounds(name).unwrap().center();
    h.window.simulate_mouse_move(center);
    h.draw();
    h.window.simulate_click(center, MouseButton::Left);
    h.draw();
}

fn receive(h: &mut Harness, id: usize, token: u32, result: Result<Value, String>) {
    h.update(|app, w, cx| app.receive_artifacts(id, token, result, w, cx));
    h.draw();
}

fn open(zh: bool, dark: bool, width: f32, height: f32) -> (Harness, Requests) {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Artifact review".into())],
    );
    let (mut host, rx) = Host::fixture();
    host.ready = true;
    h.update(|app, window, cx| {
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        app.live_artifacts.apply_list_payload(
            serde_json::from_value(json!({
                "items":[item(FIRST,1),item(SECOND,1)], "deleted":[]
            }))
            .unwrap(),
        );
        app.navigate(Page::Artifacts, window, cx);
        cx.notify();
    });
    h.draw();
    click(&mut h, "live-art-card-0");
    let (id, token, req) = command(&rx, "read");
    assert_eq!(req["id"], FIRST);
    assert_eq!(req["markSeen"], true);
    receive(&mut h, id, token, Ok(json!({"detail":detail(1,1)})));
    let (_, _, req) = command(&rx, "openFrame");
    assert_eq!(req["inline"], true);
    assert_eq!(req["id"], FIRST);
    assert_eq!(req["theme"], if dark { "dark" } else { "light" });
    assert_eq!(req["locale"], if zh { "zh" } else { "en" });
    (h, rx)
}

#[test]
fn card_opens_inline_and_switcher_returns_to_gallery() {
    for (zh, dark, width, height) in CASES {
        let (mut h, rx) = open(zh, dark, width, height);
        let viewport = bounds("artifact-viewport").unwrap();
        assert!(
            viewport.top() < px(72.) && viewport.bottom() > px(height - 32.),
            "{viewport:?}"
        );
        let mut last = px(0.);
        for name in [
            "live-art-back",
            "artifact-switcher",
            "artifact-mode-view",
            "artifact-mode-comment",
            "artifact-mode-edit",
            "artifact-more",
        ] {
            let rect = bounds(name).unwrap();
            assert!(
                rect.left() >= last && rect.right() < px(width),
                "{name} {rect:?} after {last:?} at {width}"
            );
            last = rect.right();
        }
        click(&mut h, "artifact-mode-edit");
        assert!(bounds("artifact-viewport").unwrap().top() < px(72.));
        h.read(|app, cx| {
            assert!(app.live_artifacts.doc_edit.is_some());
            assert!(!app.live_artifacts.typed_edits_dirty(cx));
        });
        click(&mut h, "artifact-mode-view");
        assert!(h.read(|app, _| app.live_artifacts.doc_edit.is_none()));
        click(&mut h, "artifact-mode-comment");
        let draft = bounds("live-art-new-comment").unwrap();
        assert!(bounds("artifact-viewport").unwrap().top() < px(72.));
        assert!(draft.bottom() < px(height) && draft.right() < px(width));
        click(&mut h, "artifact-mode-view");
        if bounds("artifact-export").is_ok() {
            click(&mut h, "artifact-export");
        } else {
            click(&mut h, "artifact-more");
            click(&mut h, "artifact-more-export");
        }
        assert!(bounds("live-art-copy-md").is_ok());
        assert!(bounds("live-art-export-1").unwrap().right() < px(width));
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(h.read(|a, _| a.live_artifacts.viewer.menu.is_none()));
        click(&mut h, "artifact-switcher");
        assert_eq!(
            h.read(|a, _| a.live_artifacts.viewer.menu),
            Some(Menu::Switcher)
        );
        assert!(bounds("artifact-switch-1").unwrap().bottom() < px(height));
        click(&mut h, "artifact-switch-1");
        assert_eq!(command(&rx, "read").2["id"], SECOND);
        assert!(h.read(|a, _| a.live_artifacts.detail.is_none()));
        click(&mut h, "live-art-back");
        assert!(h.read(|a, _| a.live_artifacts.selected_id.is_none()));
        assert!(bounds("live-art-card-0").is_ok());
    }
}

#[test]
fn embedded_page_dock_changes_the_viewport_and_reloads_the_same_artifact() {
    for (zh, dark, width, height) in [(true, false, 1730., 980.), (false, true, 680., 640.)] {
        let (mut h, rx) = open(zh, dark, width, height);
        h.update(|app, _, cx| {
            let state = &mut app.live_artifacts;
            let detail = state.detail.as_mut().unwrap();
            detail.summary.kind = LiveKind::Web;
            detail.content = serde_json::from_value(json!({
                "kind":"web", "entryPath":"index.html", "headings":[], "fileCount":1, "totalBytes":128
            })).unwrap();
            state.frame.status = FrameStatus::Live;
            cx.notify();
        });
        h.draw();
        for (id, preset) in [
            ("artifact-width-desktop", PageWidth::Desktop),
            ("artifact-width-tablet", PageWidth::Tablet),
            ("artifact-width-phone", PageWidth::Phone),
            ("artifact-width-fill", PageWidth::Fill),
        ] {
            click(&mut h, id);
            assert_eq!(h.read(|a, _| a.live_artifacts.viewer.width), preset);
        }
        click(&mut h, "artifact-zoom-in");
        assert_eq!(h.read(|a, _| a.live_artifacts.viewer.zoom), 110);
        click(&mut h, "artifact-zoom-reset");
        assert_eq!(h.read(|a, _| a.live_artifacts.viewer.zoom), 100);
        click(&mut h, "artifact-mode-comment");
        assert!(
            bounds("artifact-ask").unwrap().bottom()
                < bounds("live-art-new-comment").unwrap().top()
                || bounds("artifact-zoom-in").unwrap().right()
                    < bounds("live-art-new-comment").unwrap().left()
        );
        click(&mut h, "artifact-mode-view");
        click(&mut h, "artifact-reload");
        let (_, _, req) = command(&rx, "openFrame");
        assert_eq!(req["id"], FIRST);
        assert_eq!(req["inline"], true);
    }
}

#[test]
fn presentation_takes_keyboard_focus_and_returns_to_the_selected_slide() {
    let (mut h, _rx) = open(false, false, 1380., 860.);
    h.update(|app, _, cx| {
        let detail = app.live_artifacts.detail.as_mut().unwrap();
        detail.summary.kind = LiveKind::Slides;
        detail.content = serde_json::from_value(json!({
            "kind":"slides", "deckTitle":"Plan", "aspect":"16:9", "totalSlides":2,
            "truncated":false, "slides":[
                {"index":1,"layout":"title","title":"First"},
                {"index":2,"layout":"title","title":"Next"}
            ]
        }))
        .unwrap();
        cx.notify();
    });
    h.draw();
    click(&mut h, "artifact-more");
    click(&mut h, "artifact-present");
    assert!(h.read(|a, _| a.live_artifacts.slides_presenting));
    h.window.simulate_keystroke("right");
    h.draw();
    assert_eq!(h.read(|a, _| a.live_artifacts.selected_slide), 1);
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| {
        assert!(!app.live_artifacts.slides_presenting);
        assert_eq!(app.live_artifacts.selected_slide, 1);
    });
    click(&mut h, "artifact-more");
    click(&mut h, "artifact-present");
    click(&mut h, "artifact-mode-comment");
    assert!(!h.read(|a, _| a.live_artifacts.slides_presenting));
    assert!(bounds("live-art-new-comment").is_ok());
}

#[test]
fn failed_save_keeps_text_and_comment_cannot_be_lost_to_another_card() {
    let (mut h, rx) = open(true, false, 1380., 860.);
    click(&mut h, "artifact-mode-edit");
    h.update(|app, window, cx| {
        let draft = &app.live_artifacts.doc_edit.as_ref().unwrap().input;
        draft.update(cx, |state, cx| state.set_value("# Revised", window, cx));
    });
    h.draw();
    assert!(h.read(|a, cx| a.live_artifacts.typed_edits_dirty(cx)));
    h.window.simulate_keystroke("ctrl-s");
    h.draw();
    let (id, token, req) = command(&rx, "writeContent");
    assert_eq!(req["id"], FIRST);
    assert_eq!(req["baseVersion"], 1);
    assert_eq!(req["text"], "# Revised");
    receive(&mut h, id, token, Err("conflict".into()));
    click(&mut h, "artifact-mode-view");
    assert_eq!(
        h.read(|a, _| a.live_artifacts.viewer.mode),
        InlineMode::Edit
    );
    h.read(|a, cx| {
        assert_eq!(a.live_artifacts.action_error.as_deref(), Some("conflict"));
        assert_eq!(
            a.live_artifacts
                .doc_edit
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()
                .as_ref(),
            "# Revised"
        );
    });
    click(&mut h, "live-art-doc-edit-save");
    let (id, token, _) = command(&rx, "writeContent");
    receive(
        &mut h,
        id,
        token,
        Ok(json!({"items":[item(FIRST,2),item(SECOND,1)],"deleted":[],"detail":detail(2,2)})),
    );
    h.read(|a, _| {
        assert_eq!(a.live_artifacts.detail.as_ref().unwrap().version, 2);
        assert!(a.live_artifacts.doc_edit.is_none());
        assert_eq!(a.live_artifacts.viewer.mode, InlineMode::View);
    });
    click(&mut h, "artifact-mode-comment");
    click(&mut h, "live-art-new-comment");
    h.window.simulate_input("请更新说明");
    h.draw();
    click(&mut h, "artifact-switcher");
    click(&mut h, "artifact-switch-1");
    h.read(|a, cx| {
        assert_eq!(a.live_artifacts.selected_id.as_deref(), Some(FIRST));
        assert_eq!(
            a.live_artifacts
                .new_comment
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()
                .as_ref(),
            "请更新说明"
        );
    });
    click(&mut h, "live-art-comment-submit");
    let (id, token, req) = command(&rx, "comment");
    assert_eq!(req["body"], "请更新说明");
    assert_eq!(req["id"], FIRST);
    assert!(req.get("anchor").is_none());
    let thread = json!({"id":"thread-1","resolved":false,"anchorText":"","anchorPath":"","anchorVersion":2,
         "comments":[{"byAgent":false,"createdAt":2000,"body":"请更新说明"}]});
    receive(&mut h, id, token, Ok(json!({"id":FIRST,"thread":thread})));
    h.read(|a, _| {
        assert!(a.live_artifacts.new_comment.is_none());
        let threads = a
            .live_artifacts
            .detail
            .as_ref()
            .unwrap()
            .comments
            .as_ref()
            .unwrap();
        assert_eq!(threads[0].comments[0].body, "请更新说明");
    });
    click(&mut h, "artifact-version");
    click(&mut h, "live-art-ver-1");
    let (id, token, req) = command(&rx, "read");
    assert_eq!(req["version"], 1);
    receive(&mut h, id, token, Ok(json!({"detail":detail(1,2)})));
    click(&mut h, "artifact-mode-edit");
    click(&mut h, "artifact-mode-comment");
    assert!(
        h.read(|a, _| a.live_artifacts.viewer.mode == InlineMode::View
            && a.live_artifacts.doc_edit.is_none())
    );
    click(&mut h, "live-art-back");
    assert!(bounds("live-art-card-0").is_ok());
}

#[test]
fn late_detail_and_unknown_comment_results_cannot_replace_the_active_artifact() {
    let (mut h, rx) = open(false, true, 1380., 860.);
    click(&mut h, "artifact-mode-comment");
    click(&mut h, "live-art-new-comment");
    h.window.simulate_input("Keep this note");
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    let (id, token, _) = command(&rx, "comment");
    receive(
        &mut h,
        id,
        token,
        Ok(
            json!({"id":SECOND,"thread":{"id":"stray","resolved":false,"anchorText":"","anchorPath":"","anchorVersion":1}}),
        ),
    );
    h.read(|app, cx| {
        assert_eq!(
            app.live_artifacts.action_error.as_deref(),
            Some("invalid_response")
        );
        assert_eq!(
            app.live_artifacts
                .new_comment
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()
                .as_ref(),
            "Keep this note"
        );
    });
    h.update(|app, _, cx| {
        app.live_artifacts.new_comment = None;
        app.open_live_artifact(SECOND.into(), cx);
    });
    let (row, read, _) = command(&rx, "read");
    h.update(|app, _, cx| app.close_live_artifact_detail(cx));
    let mut stale = detail(1, 1);
    stale["summary"] = item(SECOND, 1);
    receive(&mut h, row, read, Ok(json!({"detail":stale})));
    assert!(
        h.read(|a, _| a.live_artifacts.detail.is_none() && a.live_artifacts.selected_id.is_none())
    );
    assert!(bounds("live-art-card-0").is_ok());
}
