//! Opt-in captures using GPUI's own swap chain and an in-process host fixture.
use super::{controls::bounds, save_current_frame, wait_for_frame};
use crate::{
    Message, Options, Page, Session, Theme, Workbench,
    artifacts_live::{frame::InlineMode, viewer::Menu},
    host,
    settings::Settings,
    ui,
};
use gpui::{
    App, AppContext as _, AsyncWindowContext, Bounds, Entity, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use serde_json::json;

#[test]
#[ignore = "requires a Windows graphics session and an isolated test process"]
fn capture_artifact_library_and_viewer() {
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_assets(ui::Assets)
        .run(move |cx| open_capture(finished, cx));
    assert!(done.get());
}

fn open_capture(finished: std::rc::Rc<std::cell::Cell<bool>>, cx: &mut App) {
    cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
    ui::register_fonts(cx).unwrap();
    crate::init_components(cx);
    let options = Options::parse(
        ["--demo", "--zh", "--light", "--reduce-motion"]
            .into_iter()
            .map(str::to_owned),
    )
    .unwrap();
    let mut theme = Theme::system(cx);
    theme.zh = true;
    theme.dark = false;
    theme.reduce_motion = true;
    theme.install(&Settings::default(), cx);
    let viewport = size(px(1760.), px(1020.));
    let config = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            viewport,
        ))),
        titlebar: Some(gpui::TitlebarOptions {
            appears_transparent: true,
            ..Default::default()
        }),
        app_owns_titlebar_drag: true,
        window_decorations: Some(gpui::WindowDecorations::Client),
        focus: false,
        show: false,
        ..Default::default()
    };
    let opening = cx.open_window(config, move |window, cx| {
        // Windows defers the placement of a hidden window until first show.
        window.resize(viewport);
        let (mut fixture, requests) = host::Host::fixture();
        fixture.ready = true;
        let view = cx.new(|cx| {
            let mut app = Workbench::new(&options, theme, host::Shutdown::default(), window, cx);
            app.sessions = vec![Session::new(
                String::new(),
                "Artifact review",
                "CodexMark",
                vec![Message::User("Draft".into())],
            )];
            app.active = 0;
            app.pane = None;
            app.settings.usage_local_scan = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            let items = (0..16).map(sample_item).collect::<Vec<_>>();
            app.live_artifacts.apply_list_payload(
                serde_json::from_value(json!({"items":items,"deleted":[]})).unwrap(),
            );
            app.navigate(Page::Artifacts, window, cx);
            app
        });
        let sample = view.clone();
        window
            .spawn(cx, async move |cx| {
                match render(&sample, &requests, cx).await {
                    Ok(()) => finished.set(true),
                    Err(error) => eprintln!("Artifact capture failed: {error:#}"),
                }
                cx.update(|_, cx| cx.quit()).unwrap();
            })
            .detach();
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            eprintln!("Could not start the artifact capture: {error:#}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn sample_item(index: usize) -> serde_json::Value {
    let samples = [
        ("document", "Release notes"),
        ("web", "Performance dashboard"),
        ("slides", "Project overview"),
        ("sheet", "Quarterly budget"),
        ("canvas", "User onboarding"),
        ("diagram", "Sync architecture"),
        ("document", "Migration checklist"),
        ("web", "Desktop layout review"),
    ];
    let (kind, title) = samples[index % samples.len()];
    let now = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
    let updated = now
        - match index {
            0 => 6 * 60_000,
            1 => 4 * 3_600_000,
            n => (n as i64 - 1) * 86_400_000,
        };
    json!({
        "id":format!("art_{index:016}"), "title":title, "project":"C:/sample",
        "kind":kind,"agentId":"codex","version":index % 3 + 1, "updatedAt":updated,
        "size":128,"editing":false,"unseen":index%3!=0,"supported":true
    })
}

async fn frame(dir: &std::path::Path, name: &str, cx: &mut AsyncWindowContext) -> gpui::Result<()> {
    wait_for_frame(name, cx).await?;
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })?;
    save_current_frame(dir, name, cx)?.await
}

async fn render(
    view: &Entity<Workbench>,
    requests: &async_channel::Receiver<host::CommandLine>,
    cx: &mut AsyncWindowContext,
) -> gpui::Result<()> {
    let dir = std::path::Path::new("target/artifact-review");
    frame(dir, "gallery", cx).await?;
    let first = bounds("live-art-card-0")?;
    assert!(first.left() < bounds("live-art-card-3")?.left());
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.open_live_artifact("art_0000000000000000".into(), cx)
        })
    })?;
    let (row, token) = std::iter::from_fn(|| requests.try_recv().ok())
        .find_map(|command| match command.request {
            host::Request::Service {
                service: "artifacts",
                token,
                data,
            } if data["action"] == "read" => Some((command.id, token)),
            _ => None,
        })
        .expect("detail request");
    let response = json!({"detail":{
        "summary":sample_item(0), "title":"Release notes","version":1,"latestVersion":1,
        "content":{
            "kind":"document", "imageCount":0, "truncated":false,
            "markdown":"# Release notes\n\nCheck the status before sharing a new version.\n\n## Next steps\n\n- Review\n- Share"
        },
        "comments":[]
    }});
    cx.update(|w, cx| {
        view.update(cx, |app, cx| {
            app.receive_artifacts(row, token, Ok(response), w, cx);
            app.live_artifacts.viewer.native = true;
            app.live_artifacts.viewer.menu = Some(Menu::Switcher);
        })
    })?;
    frame(dir, "switcher", cx).await?;
    cx.update(|w, cx| {
        view.update(cx, |app, cx| {
            app.artifact_mode(InlineMode::Comment, w, cx);
        })
    })?;
    frame(dir, "comments", cx).await?;
    assert!(bounds("artifact-viewport")?.top() < px(72.));
    assert!(bounds("live-art-new-comment")?.top() < px(200.));
    cx.update(|w, cx| {
        view.update(cx, |app, cx| {
            app.theme.dark = true;
            app.theme.zh = false;
            app.theme.install(&Settings::default(), cx);
            w.resize(size(px(690.), px(670.)));
            app.artifact_mode(InlineMode::Edit, w, cx);
        })
    })?;
    frame(dir, "edit-small", cx).await?;
    assert!(bounds("live-art-doc-edit-save")?.top() < px(160.));
    cx.update(|w, cx| {
        view.update(cx, |app, cx| {
            app.artifact_mode(InlineMode::View, w, cx);
            app.close_live_artifact_detail(cx);
        })
    })?;
    frame(dir, "gallery-small", cx).await
}
