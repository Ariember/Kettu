//! The real transcript, image host requests and lightbox, without opening a native window.
use super::{
    CASES, Harness, MouseButton, bounds,
    host::{CommandLine, Host, Request},
    px,
};
use crate::{actions::Overlay, base64::encode_base64, thread::images::Source};
use async_channel::Receiver;
use serde_json::{Value, json};

pub(super) fn connect(h: &mut Harness, messages: Value) -> (Receiver<CommandLine>, u32) {
    let (mut host, requests) = Host::fixture();
    host.ready = true;
    let epoch = h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        app.sessions[0]
            .live
            .bind_test_hierarchy("images", None, false);
        app.sync_live_sessions(cx);
        let epoch = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::Open { epoch, .. } => Some(epoch),
                _ => None,
            })
            .unwrap();
        app.fixture_update(
            json!({
                "op":"thread","id":0,"epoch":epoch,"from":0,"messages":messages,
                "info":{"status":"ready","model":"Codex"},"running":false,
                "more":false,"queue":[],"paused":false
            }),
            window,
            cx,
        );
        cx.notify();
        epoch
    });
    h.draw();
    (requests, epoch)
}

fn pending(requests: &Receiver<CommandLine>) -> Vec<(u32, String)> {
    std::iter::from_fn(|| requests.try_recv().ok())
        .filter_map(|line| match line.request {
            Request::ThreadMedia {
                token,
                source: Source::File { path },
            } => {
                assert_eq!(line.id, 0);
                Some((token, path))
            }
            _ => None,
        })
        .collect()
}

fn respond(h: &mut Harness, epoch: u32, token: u32, result: Value) {
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({"op":"threadmedia","id":0,"epoch":epoch,"token":token,"result":result}),
            window,
            cx,
        );
    });
    h.draw();
}

fn image() -> Value {
    let mut output = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(80, 48, image::Rgba([0, 116, 220, 255]))
        .write_to(&mut output, image::ImageFormat::Png)
        .unwrap();
    let bytes = output.into_inner();
    json!({"status":"ready","mimeType":"image/png","width":80,"height":48,
        "size":bytes.len(),"base64":encode_base64(&bytes)})
}

fn load_visible(h: &mut Harness, requests: &Receiver<CommandLine>, epoch: u32) -> Vec<String> {
    let mut loaded = Vec::new();
    let data = image();
    loop {
        let batch = pending(requests);
        if batch.is_empty() {
            break;
        }
        assert!(batch.len() <= 2);
        for (token, path) in batch {
            assert!(!loaded.contains(&path), "duplicate request: {path}");
            loaded.push(path);
            respond(h, epoch, token, data.clone());
        }
    }
    loaded.sort();
    loaded
}

#[test]
fn reply_card_images_belong_to_the_current_session_and_epoch() {
    let mut h = Harness::new(false, false, 1120., 820., vec![]);
    let (requests, epoch) = connect(
        &mut h,
        json!([{
            "kind":"assistant","text":"```ui compare\nimages: before.png, after.png\n```"
        }]),
    );
    assert_eq!(
        load_visible(&mut h, &requests, epoch),
        ["after.png", "before.png"]
    );
    // A different session can refer to the same file names.
    h.update(|app, window, cx| {
        let mut session = crate::Session::new(String::new(), "Other", "CodexMark", vec![]);
        session.live.bind_test_hierarchy("other", None, false);
        app.sessions.push(session);
        app.active = 1;
        app.sync_live_sessions(cx);
        let epoch = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::Open { epoch, .. } if line.id == 1 => Some(epoch),
                _ => None,
            })
            .expect("second subscription");
        let messages = json!([{
            "kind": "assistant",
            "text": "```ui compare\nimages: before.png, after.png\n```"
        }]);
        app.fixture_update(
            json!({
                "op": "thread", "id": 1, "epoch": epoch, "from": 0, "messages": messages,
                "info": {"status": "ready", "model": "Codex"}, "running": false,
                "more": false, "queue": [], "paused": false
            }),
            window,
            cx,
        );
        cx.notify();
    });
    h.draw();
    let mut paths: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok())
        .filter_map(|line| match line.request {
            Request::ThreadMedia {
                source: Source::File { path },
                ..
            } => {
                assert_eq!(line.id, 1);
                Some(path)
            }
            _ => None,
        })
        .collect();
    paths.sort();
    assert_eq!(paths, ["after.png", "before.png"]);
}

#[test]
fn reply_cards_gallery_loads_authorized_local_files_only() {
    let mut h = Harness::new(true, true, 1120., 820., vec![]);
    let (requests, epoch) = connect(
        &mut h,
        json!([{
            "kind":"assistant","text":"```ui gallery\n|File|Caption|\n|new.png|After|\n|https://example.org/no.png|External|\n```"
        }]),
    );
    assert_eq!(load_visible(&mut h, &requests, epoch), ["new.png"]);
    assert!(bounds("thread-image-0-0-0-0").is_ok());
}

fn sized_image(w: u32, h: u32) -> Value {
    let mut output = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(w, h, image::Rgba([0, 116, 220, 255]))
        .write_to(&mut output, image::ImageFormat::Png)
        .unwrap();
    let bytes = output.into_inner();
    json!({"status":"ready","mimeType":"image/png","width":w,"height":h,
        "size":bytes.len(),"base64":encode_base64(&bytes)})
}

#[test]
fn reply_cards_gallery_renders_multi_row_uncropped_grid_with_lightbox_and_enlarge() {
    let mut h = Harness::new(true, false, 1200., 820., vec![]);
    let card = concat!(
        "```ui gallery\n",
        "title: 原生界面实测截图\n",
        "| File | Caption | Detail |\n",
        "|---|---|---|\n",
        "| out/start-zh.png | 新建会话 | 浅色 |\n",
        "| out/gallery-zh.png | 基础组件库 | |\n",
        "| out/forms-zh-dark.png | 深色表单控件 | 深色 |\n",
        "| out/icons-zh.png | 图标库 | |\n",
        "| out/thread-zh.png | 会话与 Git 面板 | |\n",
        "```"
    );
    let (requests, epoch) = connect(&mut h, json!([{"kind":"assistant","text":card}]));
    let data = sized_image(160, 90);
    let mut loaded = Vec::new();
    loop {
        let batch = pending(&requests);
        if batch.is_empty() {
            break;
        }
        assert!(batch.len() <= 2);
        for (token, path) in batch {
            loaded.push(path);
            respond(&mut h, epoch, token, data.clone());
        }
    }
    loaded.sort();
    assert_eq!(
        loaded,
        [
            "out/forms-zh-dark.png",
            "out/gallery-zh.png",
            "out/icons-zh.png",
            "out/start-zh.png",
            "out/thread-zh.png",
        ]
    );
    let tiles: Vec<_> = (0..5)
        .map(|i| bounds(&format!("thread-image-0-0-0-{i}")).unwrap())
        .collect();
    // Row 1 holds 3 equal-height tiles; Row 2 holds 2 larger tiles below Row 1.
    assert!((tiles[0].top() - tiles[1].top()).abs() <= px(1.));
    assert!((tiles[1].top() - tiles[2].top()).abs() <= px(1.));
    assert!((tiles[0].size.height - tiles[2].size.height).abs() <= px(1.));
    assert!(tiles[0].right() < tiles[1].left() && tiles[1].right() < tiles[2].left());
    assert!(tiles[3].top() > tiles[0].bottom() + px(10.));
    assert!((tiles[3].top() - tiles[4].top()).abs() <= px(1.));
    assert!(tiles[3].size.width > tiles[0].size.width + px(20.));
    // No raw file-path action button under the gallery.
    assert!(bounds("reply-card-out/start-zh.png").is_err());

    // Clicking the 4th tile opens the lightbox on that image.
    h.window
        .simulate_click(tiles[3].center(), MouseButton::Left);
    h.draw();
    h.read(|app, _| {
        assert_eq!(app.overlay, Some(Overlay::ImagePreview));
        assert_eq!(app.composer.lightbox.as_ref().unwrap().name, "icons-zh.png");
    });
    h.window.simulate_keystroke("escape");
    h.draw();

    // Enlarging switches the gallery to larger tiles without dumping a table.
    let enlarge = bounds("reply-card-放大").unwrap();
    h.window.simulate_click(enlarge.center(), MouseButton::Left);
    h.draw();
    let enlarged_first = bounds("thread-image-0-0-0-0").unwrap();
    assert!(enlarged_first.size.width > tiles[0].size.width + px(20.));
    assert!(bounds("reply-card-恢复大小").is_ok());
}

#[test]
fn reply_cards_gallery_retries_missing_and_boosts_portrait_rows() {
    let mut h = Harness::new(false, true, 1200., 820., vec![]);
    let card = concat!(
        "```ui gallery\n",
        "title: Mobile shots\n",
        "| File | Caption |\n",
        "|---|---|\n",
        "| mobile-a.png | Home |\n",
        "| mobile-b.png | Details |\n",
        "```"
    );
    let (requests, epoch) = connect(&mut h, json!([{"kind":"assistant","text":card}]));
    let batch = pending(&requests);
    assert_eq!(batch.len(), 2);
    let portrait = sized_image(45, 98);
    let mut missing_idx = None;
    for (token, path) in batch {
        if path == "mobile-a.png" {
            missing_idx = Some(0usize);
            respond(&mut h, epoch, token, json!({"status":"not_found"}));
        } else {
            respond(&mut h, epoch, token, portrait.clone());
        }
    }
    assert!(missing_idx.is_some());
    // Clicking the missing tile triggers a retry and loads the portrait image.
    let retry_tile = bounds("thread-image-0-0-0-0").unwrap();
    h.window
        .simulate_click(retry_tile.center(), MouseButton::Left);
    h.draw();
    let retry_batch = pending(&requests);
    assert_eq!(retry_batch.len(), 1);
    assert_eq!(retry_batch[0].1, "mobile-a.png");
    respond(&mut h, epoch, retry_batch[0].0, portrait);
    let first = bounds("thread-image-0-0-0-0").unwrap();
    let second = bounds("thread-image-0-0-0-1").unwrap();
    assert!((first.top() - second.top()).abs() <= px(1.));
    // Portrait rows get extra vertical room above the 280 px landscape cap.
    assert!(first.size.height > px(280.));
}

#[test]
fn image_only_prompt_and_generated_output_keep_their_own_rows() {
    let mut h = Harness::new(true, false, 1000., 800., vec![]);
    let (requests, epoch) = connect(
        &mut h,
        json!([
            {"kind":"user", "text":"", "images":[{"source":{"kind":"file","path":"input.png"}}]},
            {"kind":"tool", "title":"Read", "body":"done"},
            {"kind":"tool", "title":"Generate image", "body":"done",
             "info":{"kind":"other","status":"completed","changes":[], "generatedImages":true,
                     "images":[{"source":{"kind":"file","path":"result.png"}}]}}
        ]),
    );
    assert_eq!(
        load_visible(&mut h, &requests, epoch),
        ["input.png", "result.png"]
    );
    assert!(bounds("tool-group-summary").is_err());
    for row in [0, 2] {
        let target = bounds(&format!("thread-image-0-{row}-0-0")).unwrap();
        assert_eq!(target.size, gpui::size(px(80.), px(48.)));
    }
}

#[test]
fn image_generation_waits_without_media_and_replaces_the_slot_on_completion() {
    for (zh, dark, width, height) in [(false, false, 1120., 800.), (true, true, 680., 640.)] {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let call =
            |info: Value| json!({"kind":"tool","title":"Generate image","body":"","info":info});
        let waiting =
            call(json!({"kind":"other","status":"in_progress","changes":[],"drawing":"drawing"}));
        let (requests, epoch) = connect(
            &mut h,
            json!([{"kind":"tool","title":"Read","body":"done"}, waiting]),
        );
        let place = bounds("drawn-wait").unwrap();
        assert_eq!(place.size.width, place.size.height);
        assert!(bounds("tool-group-summary").is_err());
        assert!(bounds("thread-image-0-1-0-0").is_err());
        let replace = |h: &mut Harness, entry: Value| {
            h.update(|app, window, cx| {
                app.fixture_update(
                    json!({
                        "op":"thread","id":0,"epoch":epoch,"from":1,"messages":[entry],
                        "info":{"status":"ready","model":"Codex"},"running":false,
                        "more":false,"queue":[],"paused":false
                    }),
                    window,
                    cx,
                );
                cx.notify();
            });
            h.draw();
        };
        replace(
            &mut h,
            call(json!({"kind":"other","status":"failed","changes":[],"drawing":"timeout"})),
        );
        assert!(bounds("drawn-wait").is_err());
        assert_eq!(bounds("drawn-failed").unwrap().size, place.size);
        replace(
            &mut h,
            call(json!({"kind":"other","status":"cancelled","changes":[],"drawing":"drawing"})),
        );
        assert!(bounds("drawn-failed").is_err());
        assert!(bounds("drawn-wait").is_err());
        replace(&mut h, waiting);
        assert!(bounds("drawn-wait").is_ok());
        assert!(
            !std::iter::from_fn(|| requests.try_recv().ok())
                .any(|line| matches!(line.request, Request::ThreadMedia { .. }))
        );
        replace(
            &mut h,
            call(json!({"kind":"other","status":"completed","changes":[],
            "generatedImages":true,"images":[{"source":{"kind":"file","path":"result.png"}}]})),
        );
        assert!(bounds("drawn-wait").is_err());
        assert_eq!(load_visible(&mut h, &requests, epoch), ["result.png"]);
        assert_eq!(
            bounds("thread-image-0-1-0-0").unwrap().size,
            gpui::size(px(80.), px(48.))
        );
    }
}

#[test]
fn generated_gallery_expands_in_place_then_returns_to_two_rows() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let images = (0..12)
            .map(|i| json!({"source":{"kind":"file","path":format!("generated-{i}.png")}}))
            .collect::<Vec<_>>();
        let (_requests, _) = connect(
            &mut h,
            json!([
                {"kind":"tool","title":"Generate image","body":"done",
                 "info":{"kind":"other","status":"completed","changes":[],
                         "generatedImages":true,"images":images}}
            ]),
        );
        let first = bounds("thread-image-0-0-0-0").unwrap();
        let third = bounds("thread-image-0-0-0-2").unwrap();
        let last = bounds("thread-image-0-0-0-5").unwrap();
        assert_eq!(first.top(), third.top());
        assert!(first.bottom() < last.top());
        assert!(third.right() - first.left() <= px(601.));
        assert!(bounds("thread-image-0-0-0-6").is_err());
        let more = bounds("drawn-more").unwrap().center();
        assert!(last.contains(&more));
        h.window.simulate_click(more, MouseButton::Left);
        h.draw();
        h.read(|app, _| assert!(app.overlay.is_none()));
        assert!(bounds("drawn-more").is_err());
        h.update(|app, _, cx| app.jump_thread_to_bottom(cx));
        h.draw();
        let less = bounds("drawn-less").unwrap().center();
        assert!(bounds("thread-image-0-0-0-11").unwrap().bottom() < less.y);
        h.window.simulate_click(less, MouseButton::Left);
        h.draw();
        assert!(bounds("drawn-more").is_ok());
        assert!(bounds("thread-image-0-0-0-6").is_err());
        assert!(bounds("drawn-less").is_err());
    }
}

#[test]
fn folded_tools_open_the_latest_images_without_toggling_the_group() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let images = (0..12)
            .map(|i| json!({"source":{"kind":"file","path":format!("shot-{i}.jpg")}}))
            .collect::<Vec<_>>();
        let (requests, epoch) = connect(
            &mut h,
            json!([
                {"kind":"tool","title":"Read","body":"done","info":{"kind":"read","status":"completed","changes":[],"images":images}},
                {"kind":"tool","title":"Test","body":"failed","info":{"kind":"execute","status":"failed","changes":[]}},
                {"kind":"assistant","text":"Done"}
            ]),
        );
        assert_eq!(
            load_visible(&mut h, &requests, epoch),
            ["shot-10.jpg", "shot-11.jpg", "shot-9.jpg"]
        );
        let first = bounds("thread-image-0-0-0-9").unwrap();
        let last = bounds("thread-image-0-0-0-11").unwrap();
        assert_eq!(first.size, gpui::size(px(38.), px(26.)));
        assert!(first.right() < last.left() && last.right() <= px(width));
        h.window.simulate_click(first.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.overlay, Some(Overlay::ImagePreview));
            let lb = app.composer.lightbox.as_ref().unwrap();
            assert_eq!(lb.name, "shot-9.jpg");
            assert_eq!(lb.preview().unwrap().dimensions(), Some((80, 48)));
        });
        h.window.simulate_keystroke("left");
        h.draw();
        assert_eq!(load_visible(&mut h, &requests, epoch), ["shot-8.jpg"]);
        h.read(|app, _| assert_eq!(app.composer.lightbox.as_ref().unwrap().name, "shot-8.jpg"));
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("tool-group-summary").is_ok());
        assert!(bounds("tool-group-open").is_err());
    }
}

#[test]
fn linked_grid_loads_the_fourth_on_demand_and_recovers_from_failure() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, epoch) = connect(
            &mut h,
            json!([
                {"kind":"assistant","text":"[Lake](lake.png) · [Sun](sun.png) · [Road](road.png) · [Arch](arch.png)\n\nAfter"}
            ]),
        );
        assert_eq!(
            load_visible(&mut h, &requests, epoch),
            ["lake.png", "road.png", "sun.png"]
        );
        let first = bounds("thread-image-0-0-0-0").unwrap();
        let last = bounds("thread-image-0-0-0-2").unwrap();
        assert_eq!(first.size.height, px(96.));
        assert!((first.size.width - last.size.width).abs() <= px(1.));
        assert!(first.size.width > px(40.) && last.right() - first.left() <= px(601.));
        h.window.simulate_click(last.center(), MouseButton::Left);
        h.draw();
        h.window
            .simulate_click(bounds("lightbox-next").unwrap().center(), MouseButton::Left);
        h.draw();
        let batch = pending(&requests);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].1, "arch.png");
        respond(&mut h, epoch + 1, batch[0].0, image());
        h.read(|app, _| assert!(app.composer.lightbox.as_ref().unwrap().preview().is_none()));
        respond(&mut h, epoch, batch[0].0, json!({"status":"not_found"}));
        h.window.simulate_click(
            bounds("lightbox-retry").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        assert_eq!(load_visible(&mut h, &requests, epoch), ["arch.png"]);
        h.read(|app, _| {
            let lb = app.composer.lightbox.as_ref().unwrap();
            assert_eq!(lb.name, "arch.png");
            assert!(lb.preview().is_some());
        });
    }
}
