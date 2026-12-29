//! Capture GPUI's own rendered frame. This never reads the user's desktop.
use gpui::{App, AsyncWindowContext, Entity, Window};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{Page, Pane, Workbench};

#[cfg(all(test, windows))]
mod artifacts;
#[cfg(windows)]
mod browser;
mod completions;
mod controls;
pub(crate) use controls::{clear_targets, record_target};
mod files;
mod host;
#[cfg(test)]
mod in_memory;
mod input;
pub(crate) mod mermaid;
mod panel;
mod remote;
pub(crate) mod reply_cards;
mod services;
mod sidechat;
mod startup;
mod timing;
pub(crate) use timing::paint_sample;
pub(crate) mod split;
mod views;
mod workflows;
mod workspace;

type FormControls = std::collections::BTreeMap<(&'static str, usize), gpui::Point<gpui::Pixels>>;

// Bottom-aligned short lists can report a logical scroll offset at the
// end sentinel. The actual card's prepaint bounds are the click target.
thread_local! {
    static TERMINAL_ACTION:std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>> = const {std::cell::Cell::new(None)};
    static TERMINAL:std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>> = const {std::cell::Cell::new(None)};
    static FORM_CONTROLS: std::cell::RefCell<FormControls> = const {std::cell::RefCell::new(FormControls::new())};
    static APPROVALS:std::cell::RefCell<std::collections::BTreeMap<usize,gpui::Bounds<gpui::Pixels>>>=const{std::cell::RefCell::new(std::collections::BTreeMap::new())};
}

pub(crate) fn record_terminal(bounds: gpui::Bounds<gpui::Pixels>) {
    TERMINAL.set(Some(bounds));
}

pub(crate) fn record_terminal_action(bounds: gpui::Bounds<gpui::Pixels>) {
    TERMINAL_ACTION.set(Some(bounds));
}

pub(crate) fn record_approval(index: usize, bounds: gpui::Bounds<gpui::Pixels>) {
    APPROVALS.with_borrow_mut(|map| map.insert(index, bounds));
}

pub(crate) fn record_form_control(id: (&'static str, usize), position: gpui::Point<gpui::Pixels>) {
    FORM_CONTROLS.with_borrow_mut(|map| map.insert(id, position));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Suite {
    Initial,
    ReplyCards,
    Mermaid,
    Full,
    Settings,
    Usage,
    Accessibility,
    Startup,
    Services,
    Browser,
    Panel,
    Remote,
    Pairing,
    CheckServices,
}

pub(crate) fn capture(
    path: PathBuf,
    view: &Entity<Workbench>,
    suite: Suite,
    window: &mut Window,
    cx: &mut App,
    exit: std::rc::Rc<std::cell::Cell<std::process::ExitCode>>,
) {
    // Closing the window during a suite must not report a passing test.
    exit.set(std::process::ExitCode::FAILURE);
    let view = view.clone();
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = run(&path, view, suite, cx).await {
                eprintln!("GPUI capture failed: {error:#}");
            } else {
                exit.set(std::process::ExitCode::SUCCESS);
            }
            // Return through the application loop so the host is reaped.
            if cx.update(|_, cx| cx.quit()).is_err() {
                exit.set(std::process::ExitCode::FAILURE);
            }
        })
        .detach();
}

async fn frame(dir: &Path, name: &str, cx: &mut AsyncWindowContext) -> gpui::Result<()> {
    wait_for_frame(name, cx).await?;
    save_current_frame(dir, name, cx)?.await
}

async fn wait_for_frame(name: &str, cx: &mut AsyncWindowContext) -> gpui::Result<()> {
    let executor = cx.update(|_, cx| cx.background_executor().clone())?;
    executor
        .timer(Duration::from_millis(
            if matches!(name, "initial" | "routines") {
                // The sixth example starts 175 ms after the first and rises for 420 ms.
                750
            } else if matches!(
                name,
                "board"
                    | "split-start"
                    | "local-tree"
                    | "chat"
                    | "split"
                    | "split-focused"
                    | "choice"
                    | "sign-in"
                    | "agents"
                    | "welcome-complete"
            ) {
                480
            } else {
                260
            },
        ))
        .await;
    Ok(())
}

fn save_current_frame(
    dir: &Path,
    name: &str,
    cx: &mut AsyncWindowContext,
) -> gpui::Result<gpui::Task<gpui::Result<()>>> {
    let target = dir.join(format!("{name}.png"));
    let executor = cx.update(|_, cx| cx.background_executor().clone())?;
    let image = cx.update(|window, _| window.render_to_image())??;
    if matches!(name, "working-diff" | "panel-requests")
        || (name == "initial" && controls::bounds("tab-Deck").is_ok())
    {
        panel::check_tab_edge(&image, cx.update(|window, _| window.scale_factor())?)?;
    }
    // A hit target alone survives a blank SVG. Only inspect icons with
    // their own slot, separate from titles, labels and close buttons.
    let icons: &[&str] = match name {
        "working-diff" => &["tab-Requests", "tab-Diff"],
        "settings-notifications" if controls::bounds("notify-preview-icon").is_ok() => {
            &["notify-preview-icon"]
        }
        _ => &[],
    };
    if !icons.is_empty() {
        let scale = cx.update(|window, _| window.scale_factor())?;
        for &id in icons {
            let slot = controls::bounds(id)?;
            if id == "notify-preview-icon"
                && (slot.top() < gpui::px(0.)
                    || slot.left() < gpui::px(0.)
                    || slot.bottom().as_f32() * scale > image.height() as f32
                    || slot.right().as_f32() * scale > image.width() as f32)
            {
                continue;
            }
            let start = |v: gpui::Pixels| ((v.as_f32() + 1.) * scale).ceil() as u32;
            let end = |v: gpui::Pixels| ((v.as_f32() - 1.) * scale).floor() as u32;
            let mut low = u8::MAX;
            let mut high = u8::MIN;
            for y in start(slot.top())..end(slot.bottom()).min(image.height()) {
                for x in start(slot.left())..end(slot.right()).min(image.width()) {
                    let [r, g, b, _] = image.get_pixel(x, y).0;
                    let light = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
                    low = low.min(light);
                    high = high.max(light);
                }
            }
            if high.saturating_sub(low) < 32 {
                return Err(std::io::Error::other(format!("No visible icon in {id}")).into());
            }
        }
    }
    Ok(executor.spawn(async move {
        std::fs::create_dir_all(target.parent().unwrap())?;
        image.save(&target)?;
        println!("{}x{} {}", image.width(), image.height(), target.display());
        Ok(())
    }))
}

async fn run(
    path: &Path,
    view: Entity<Workbench>,
    suite: Suite,
    cx: &mut AsyncWindowContext,
) -> gpui::Result<()> {
    frame(path, "initial", cx).await?;
    match suite {
        Suite::Initial => return Ok(()),
        Suite::ReplyCards => return reply_cards::exercise(path, &view, cx).await,
        Suite::Mermaid => return mermaid::exercise(path, &view, cx).await,
        Suite::Usage => {
            use crate::usage_live::{LiveMetric, LiveRange, LiveUsageView};
            cx.update(|window, cx| {
                view.update(cx, |app, cx| app.navigate(Page::Usage, window, cx))
            })?;
            frame(path, "usage", cx).await?;
            controls::hit("live-usg-met-req", cx).await?;
            frame(path, "usage-requests", cx).await?;
            input::check(&view, cx, "request chart selected", |app, _| {
                app.live_usage.metric == LiveMetric::Requests
            })?;
            controls::hit("7", cx).await?;
            frame(path, "usage-week", cx).await?;
            input::check(&view, cx, "week selected", |app, _| {
                app.live_usage.range == LiveRange::Days7
            })?;
            controls::hit("live-usg-tile-quota", cx).await?;
            frame(path, "usage-quota", cx).await?;
            input::check(&view, cx, "quota view selected", |app, _| {
                app.live_usage.view == LiveUsageView::Quota
            })?;
            controls::hit("live-usg-tile-usage", cx).await?;
            wait_for_frame("usage", cx).await?;
            return input::check(&view, cx, "usage selection retained", |app, _| {
                app.live_usage.view == LiveUsageView::Usage
                    && app.live_usage.metric == LiveMetric::Requests
                    && app.live_usage.snapshot.is_none()
            });
        }
        Suite::Settings => {
            cx.update(|window, cx| {
                view.update(cx, |app, cx| app.navigate(Page::Settings, window, cx))
            })?;
            frame(path, "settings", cx).await?;
            return views::settings(path, &view, cx).await;
        }
        Suite::Accessibility => return host::accessible_search(path, &view, cx).await,
        Suite::Startup => return startup::exercise(path, &view, cx).await,
        #[cfg(windows)]
        Suite::Browser => return browser::exercise(path, &view, cx).await,
        #[cfg(not(windows))]
        Suite::Browser => {
            return Err(std::io::Error::other("Browser tests require the Windows desktop").into());
        }
        Suite::Panel => return panel::capture_tools(path, &view, cx).await,
        Suite::Services => return services::exercise(path, &view, cx).await,
        Suite::Remote => return remote::exercise(path, &view, cx).await,
        Suite::Pairing => return remote::pairing::exercise(path, &view, cx).await,
        Suite::CheckServices => return workspace::exercise(&view, cx).await,
        Suite::Full => {}
    }
    if cx.update(|_, cx| view.read(cx).host.is_some())? {
        return host::exercise(path, &view, cx).await;
    }
    if cx.update(|_, cx| view.read(cx).onboarding.is_some())? {
        return input::welcome(path, &view, cx).await;
    }
    let original = cx.update(|_, cx| view.read(cx).pane)?;
    if cx.update(|_, cx| view.read(cx).demo)? {
        controls::project_folder(path, &view, cx).await?;
    } else {
        panel::fresh(path, &view, cx).await?;
    }
    if cx.update(|window, cx| {
        view.read(cx).demo && window.viewport_size().width >= gpui::px(1060.)
    })? {
        completions::exercise(path, &view, cx).await?;
        for id in ["nav-new", "nav-overview"] {
            let point = controls::bounds(id)?.center();
            input::hover_at(
                point.x.as_f32(),
                point.y.as_f32(),
                Duration::from_millis(320),
                cx,
            )
            .await?;
            assert!(controls::bounds("sidebar-fill")?.contains(&point));
        }
        let ring = controls::bounds("plan-ring")?.center();
        input::hover_at(
            ring.x.as_f32(),
            ring.y.as_f32(),
            Duration::from_millis(700),
            cx,
        )
        .await?;
        assert!(cx.update(|_, cx| view.read(cx).sidebar.plan_ring_hovered)?);
        save_current_frame(path, "plan-waves", cx)?.await?;
        input::hover_at(10., 10., Duration::from_millis(240), cx).await?;
        assert!(!cx.update(|_, cx| view.read(cx).sidebar.plan_ring_hovered)?);
        split::exercise(path, &view, cx).await?;
    }
    for (name, pane) in [
        ("board", Pane::Board),
        ("files", Pane::Files),
        ("git", Pane::Git),
        ("terminal", Pane::Terminal),
        ("sidechat", Pane::SideChat),
        ("swarm", Pane::Swarm),
    ] {
        cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(Some(pane), cx)))?;
        frame(path, name, cx).await?;
        if pane == Pane::Git
            && cx.update(|window, cx| {
                view.read(cx).demo && window.viewport_size().width >= gpui::px(1060.)
            })?
        {
            controls::commit_diff(path, &view, cx).await?;
        }
        if pane == Pane::Terminal
            && cx.update(|window, cx| {
                view.read(cx).demo && window.viewport_size().width >= gpui::px(1060.)
            })?
        {
            input::terminal(path, &view, cx).await?;
        }
    }
    if cx.update(|window, cx| {
        view.read(cx).demo && window.viewport_size().width >= gpui::px(1060.)
    })? {
        panel::many(path, &view, cx).await?;
    }
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(original, cx)))?;
    for (name, page) in [
        ("overview", Page::Overview),
        ("artifacts", Page::Artifacts),
        ("routines", Page::Routines),
        ("marketplace", Page::Marketplace),
        ("usage", Page::Usage),
        ("bots", Page::Bots),
        ("remote-desktop", Page::RemoteDesktop),
        ("chat", Page::Chat),
        ("settings", Page::Settings),
    ] {
        cx.update(|window, cx| view.update(cx, |app, cx| app.navigate(page, window, cx)))?;
        frame(path, name, cx).await?;
        if page == Page::Overview
            && cx.update(|_, cx| {
                view.read(cx).sessions[0]
                    .messages
                    .iter()
                    .filter(|m| m.pending())
                    .count()
                    >= 3
            })?
        {
            controls::review(path, &view, cx).await?;
        }
    }
    views::settings(path, &view, cx).await?;
    input::exercise(path, &view, cx).await?;
    views::catalog(path, &view, cx).await?;
    files::exercise(path, &view, cx).await?;
    if cx.update(|_, cx| view.read(cx).demo)? {
        controls::edit(path, &view, cx).await?;
    }
    views::artifact_draft(path, &view, cx).await?;
    views::external_link(path, &view, cx).await?;
    views::image_attachment(path, &view, cx).await?;
    Ok(())
}
