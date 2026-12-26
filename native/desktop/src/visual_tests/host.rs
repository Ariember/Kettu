//! The same scenarios as preview/verify.mjs, this time driving the GPUI client.
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

use gpui::{AsyncWindowContext, Entity, Result};

use super::frame;
use crate::{Message, Workbench, host::Request};

pub(super) async fn wait_for(
    name: &str,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    done: impl Fn(&Workbench) -> bool,
) -> Result<()> {
    let executor = cx.update(|_, cx| cx.background_executor().clone())?;
    let start = Instant::now();
    loop {
        if cx.update(|_, cx| done(view.read(cx)))? {
            return Ok(());
        }
        if cx.update(|_, cx| {
            view.read(cx)
                .host
                .as_ref()
                .is_some_and(|h| h.disconnected())
        })? {
            return Err(io::Error::other(format!("Test host disconnected during {name}")).into());
        }
        if start.elapsed() > Duration::from_secs(45) {
            return Err(
                io::Error::new(io::ErrorKind::TimedOut, format!("Waiting for {name}")).into(),
            );
        }
        executor.timer(Duration::from_millis(20)).await;
    }
}

fn send(text: &str, view: &Entity<Workbench>, cx: &mut AsyncWindowContext) -> Result<usize> {
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            if !app.sessions[app.active].messages.is_empty() || app.sessions[app.active].running {
                app.new_session(None, window, cx);
            }
            app.composer.set_value(text.into(), window, cx);
            if !app.submit(text.into(), false, window, cx) {
                return Err(io::Error::other("Prompt was not accepted").into());
            }
            Ok(app.active)
        })
    })?
}

fn answer_state(messages: &[Message]) -> Vec<Option<bool>> {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::Permission { approved, .. } => Some(*approved),
            _ => None,
        })
        .collect()
}

// Sample only the interval in which GPUI receives keystrokes during a live
// reply. The profiler measures through present, not physical monitor latency.
// A throttled or inactive window may produce no valid timing samples.
async fn type_during_reply(
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    bytes: impl Fn(&Workbench) -> usize,
) -> Result<serde_json::Value> {
    let snapshot = |cx: &mut AsyncWindowContext| {
        cx.update(|window, cx| {
            let frames = window.frame_duration_snapshot();
            let mut counts = [0u64; 4];
            for group in &frames.by_refresh_interval {
                counts[0] += group.frames_on_time;
                counts[1] += group.frames_late;
                counts[2] += group.missed_refreshes;
                counts[3] += group.frames_unmeasured;
            }
            (
                bytes(view.read(cx)),
                counts,
                [
                    (
                        "inputToPresent",
                        window.input_latency_snapshot().latency_histogram,
                    ),
                    ("draw", frames.draw_duration_histogram),
                    ("dirtyToPresent", frames.dirty_to_present_histogram),
                    ("presentInterval", frames.present_interval_histogram),
                ],
            )
        })
    };
    let active_at_start = cx.update(|window, _| window.is_window_active())?;
    let (start, before, base) = snapshot(cx)?;
    let draft = "nativeinputduringstream";
    for (index, ch) in draft.chars().enumerate() {
        super::timing::key(index + 1);
        super::input::key(&ch.to_string(), cx).await?;
    }
    wait_for("paint of the final typed character", view, cx, |_| {
        super::timing::complete()
    })
    .await?;
    let (end, after, histograms) = snapshot(cx)?;
    let (matches_draft, length, running, active) = cx.update(|window, cx| {
        let app = view.read(cx);
        let input = app.composer.value(cx);
        (
            input == draft,
            input.chars().count(),
            app.sessions[app.active].running,
            window.is_window_active(),
        )
    })?;
    if end <= start || !matches_draft || !running {
        return Err(io::Error::other(format!(
            "Typing during streaming failed: bytes {start}..{end}, running={running}, \
             draft matches={matches_draft} ({length}/{} chars), window active={active}",
            draft.len()
        ))
        .into());
    }
    let mut metrics = serde_json::json!({
        "activeAtStart": active_at_start,
        "activeAtEnd": active,
        "receivedBytes": end - start,
        "keys": draft.len(),
        "typedKeyToPaint": super::timing::take(),
        "framesOnTime": after[0]-before[0],
        "framesLate": after[1]-before[1],
        "missedRefreshes": after[2]-before[2],
        "framesUnmeasured": after[3]-before[3],
    });
    for ((name, mut histogram), (_, initial)) in histograms.into_iter().zip(base) {
        histogram.subtract(&initial)?;
        let ms = |q| (!histogram.is_empty()).then(|| histogram.value_at_quantile(q) as f64 / 1e6);
        metrics[name] =
            serde_json::json!({"samples": histogram.len(), "p50Ms": ms(0.50),"p95Ms":ms(0.95)});
    }
    println!("Stream metrics {metrics}");
    Ok(metrics)
}

async fn reuse_command(
    path: &Path,
    id: usize,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use super::{
        controls::{bounds, hit},
        input::{check, click},
    };
    use gpui::{point, px};
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.sessions[id].list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            app.composer.set_value("--count 2".to_string(), window, cx);
            cx.notify();
        })
    })?;
    frame(path, "command-source", cx).await?;
    let target = bounds("user-command")?;
    let arguments = point(target.right() + px(18.), target.center().y);
    click(arguments, cx).await?;
    check(view, cx, "argument text is not a command", |a, cx| {
        a.composer.value(cx) == "--count 2"
    })?;
    super::split::drag(target.center(), arguments, cx).await?;
    check(
        view,
        cx,
        "dragging selects the command without changing the draft",
        |a, cx| a.composer.value(cx) == "--count 2" && a.thread.selected_text_visible(),
    )?;
    frame(path, "command-selection", cx).await?;
    click(arguments, cx).await?;
    hit("user-command", cx).await?;
    check(
        view,
        cx,
        "command click prepends without sending",
        |a, cx| a.composer.value(cx) == "/tool-storm --count 2" && !a.sessions[id].running,
    )?;
    frame(path, "command-reused", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.set_value(String::new(), window, cx);
            app.jump_thread_to_bottom(cx);
        })
    })?;
    Ok(())
}

async fn usage_and_requests(
    path: &Path,
    id: usize,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use super::{
        controls::{bounds, hit},
        input::check,
    };
    wait_for("model-specific plan windows", view, cx, |app| {
        app.sessions[id]
            .host_info
            .plan
            .as_ref()
            .is_some_and(|p| p.limits.iter().any(|w| w.scope.as_deref() == Some("Fake")))
    })
    .await?;
    hit("composer-context", cx).await?;
    wait_for("context read completed", view, cx, |app| {
        !app.sessions[id].reading_context
    })
    .await?;
    frame(path, "context-usage", cx).await?;
    bounds("composer-suggestion")?;
    check(
        view,
        cx,
        "the menu disarms the visible suggestion",
        |app, cx| app.active_suggestion(cx).is_none(),
    )?;
    check(
        view,
        cx,
        "fake agent refreshed context snapshot",
        |app, _| {
            let info = &app.sessions[id].host_info;
            info.context_used == Some(25_000)
                && info.context_size == Some(200_000)
                && app.sessions[id].context_percent == Some(13)
                && info
                    .context
                    .as_ref()
                    .is_some_and(|r| !r.error && !r.loading && r.categories.len() == 7)
        },
    )?;
    for name in [
        "composer-context-counts",
        "composer-session-totals",
        "composer-last-request",
    ] {
        bounds(name)?;
    }
    check(
        view,
        cx,
        "hosted session cost and token counts",
        |app, _| {
            let usage = app.sessions[id].host_info.usage.as_ref();
            usage
                .and_then(|u| u.tokens.as_ref())
                .is_some_and(|t| t.total == 2720)
                && usage
                    .and_then(|u| u.cost.as_ref())
                    .is_some_and(|c| c.amount == 0.036)
                && app.usage_view() == Some((false, false))
        },
    )?;
    hit("composer-plan-left", cx).await?;
    check(view, cx, "remaining plan view", |app, _| {
        app.usage_view() == Some((false, true))
    })?;
    frame(path, "context-remaining", cx).await?;
    hit("composer-plan-used", cx).await?;
    hit("composer-context-details", cx).await?;
    check(view, cx, "context details", |app, _| {
        app.usage_view() == Some((true, false))
    })?;
    let mcp_bounds = bounds("composer-context-mcp")?;
    cx.update(|window, cx| window.simulate_mouse_move(mcp_bounds.center(), cx))?;
    wait_for("highlight MCP in both list and meter", view, cx, |app| {
        app.usage_highlight() == Some(3)
    })
    .await?;
    frame(path, "context-hover", cx).await?;
    cx.update(|window, cx| {
        window.simulate_mouse_move(gpui::point(gpui::px(122.), gpui::px(16.)), cx)
    })?;
    wait_for("restore the context summary", view, cx, |app| {
        app.usage_highlight().is_none()
    })
    .await?;
    frame(path, "context-detail", cx).await?;
    bounds("composer-context-breakdown")?;
    for (control, category, list, shot) in [
        (
            "composer-context-memory",
            "Memory files",
            "composer-context-memory-items",
            "context-memory",
        ),
        (
            "composer-context-mcp",
            "MCP tools",
            "composer-context-mcp-items",
            "context-items",
        ),
    ] {
        hit(control, cx).await?;
        check(view, cx, category, |app, _| {
            app.usage_category() == Some(category)
        })?;
        frame(path, shot, cx).await?;
        bounds(list)?;
        hit(control, cx).await?;
        check(view, cx, "collapse the context category", |app, _| {
            app.usage_category().is_none()
        })?;
    }
    hit("composer-context-details", cx).await?;
    hit("composer-requests", cx).await?;
    check(
        view,
        cx,
        "open Requests from the usage popover",
        |app, _| app.usage_view().is_none() && app.pane == Some(crate::Pane::Requests),
    )?;
    wait_for("request page", view, cx, |app| !app.requests.loading).await?;
    check(
        view,
        cx,
        "the active agent reports exactly one ACP turn",
        |app, _| {
            !app.requests.failed
                && app.requests.rows.len() == 1
                && app.requests.rows[0].prompt == "/tool-storm --count 40"
                && app.requests.rows[0].records > 120
                && app.requests.rows[0].tools == 35
                && app.requests.rows[0].token_total() == Some(2720)
        },
    )?;
    frame(path, "requests", cx).await?;
    hit("request-turn-0", cx).await?;
    check(view, cx, "expand the first ACP turn", |app, _| {
        app.requests.expanded.is_some()
    })?;
    wait_for("sanitized ACP exchange", view, cx, |app| {
        matches!(
            app.requests.raw,
            crate::requests::Raw::Ready { .. } | crate::requests::Raw::Failed
        )
    })
    .await?;
    check(
        view,
        cx,
        "only the redacted protocol structure reaches the inspector",
        |app, _| {
            let crate::requests::Raw::Ready { text, omitted } = &app.requests.raw else {
                return false;
            };
            *omitted == 0
                && !text.contains("/tool-storm")
                && text.contains("session/prompt")
                && serde_json::from_str::<Vec<serde_json::Value>>(text)
                    .is_ok_and(|rows| rows.len() as u64 == app.requests.rows[0].records)
        },
    )?;
    frame(path, "request-detail", cx).await?;
    bounds("request-detail")?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.requests.scroll.scroll_to_bottom();
            cx.notify();
        })
    })?;
    frame(path, "request-records", cx).await?;
    bounds("request-raw")?;
    bounds("request-raw-copy")?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.requests
                .scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
            cx.notify();
        })
    })?;
    wait_for("return to the turn heading", view, cx, |_| {
        bounds("request-turn-0").is_ok_and(|b| b.top() > gpui::px(64.))
    })
    .await?;
    hit("request-turn-0", cx).await?;
    check(view, cx, "collapse the first ACP turn", |app, _| {
        app.requests.expanded.is_none()
    })?;
    hit("close-side-panel", cx).await?;
    wait_for("request sheet to release input", view, cx, |app| {
        app.pane.is_none() && app.glide.held().is_none()
    })
    .await
}

async fn verify_changes(
    path: &Path,
    id: usize,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use super::{controls::hit, input::check};
    let (first, last) = cx.update(|_, cx| {
        let messages = &view.read(cx).sessions[id].messages;
        let first = messages
            .iter()
            .position(|m| matches!(m, Message::Tool { .. }));
        (first, messages.len() - 1)
    })?;
    let first = first.ok_or_else(|| io::Error::other("Missing tool row"))?;
    check(
        view,
        cx,
        "six files, six additions and six deletions",
        |app, _| {
            let changes = crate::thread::turn_changes(&app.sessions[id].messages[..last]);
            changes.len() == 6
                && changes.iter().all(|change| {
                    change.additions == 1
                        && change.deletions == 1
                        && change.preview.contains("+ const value")
                })
        },
    )?;
    for (control, state, capture) in [
        ("changes-more", (false, true, 0), Some("changes-more")),
        ("changes-more", (false, false, 0), None),
        ("changes-file", (false, false, 1), Some("changes-diff")),
        ("changes-toggle", (true, false, 0), Some("changes-folded")),
        ("changes-toggle", (false, false, 0), None),
    ] {
        hit(control, cx).await?;
        check(view, cx, control, |app, _| {
            app.displayed_changes_state(id, last) == state
        })?;
        if let Some(name) = capture {
            frame(path, name, cx).await?;
        }
    }
    hit("changes-review", cx).await?;
    // The fake agent reports six patches, but never modifies clock.ts on disk.
    wait_for(
        "compare current file independently of reported edits",
        view,
        cx,
        |app| app.working_title() == Some("clock.ts") && app.working_diff_same(id, last),
    )
    .await?;
    frame(path, "working-diff", cx).await?;
    hit("working-turn", cx).await?;
    check(
        view,
        cx,
        "review opens on the first changed file",
        |app, _| {
            app.turn_review_state() == Some((id, last, 6, 1))
                && app.turn_review_title() == Some("clock.ts")
        },
    )?;
    frame(path, "turn-review", cx).await?;
    for (control, expanded) in [
        ("turn-review-file", 0),
        ("turn-review-all", 6),
        ("turn-review-all", 0),
    ] {
        hit(control, cx).await?;
        check(view, cx, control, |app, _| {
            app.turn_review_state() == Some((id, last, 6, expanded))
        })?;
    }
    hit("turn-review-back", cx).await?;
    check(view, cx, "back to Git clears the review", |app, _| {
        app.turn_review_state().is_none() && app.pane == Some(crate::Pane::Git)
    })?;
    hit("tab-Diff", cx).await?;
    wait_for("refresh the working file on return", view, cx, |app| {
        app.working_diff_same(id, last)
    })
    .await?;
    hit("tab-close", cx).await?;
    check(view, cx, "close only the file tab", |app, _| {
        app.working_title().is_none()
            && app.pane == Some(crate::Pane::Git)
            && app.sessions[id].panel.tabs == [crate::Pane::Requests, crate::Pane::Git]
    })?;
    hit("background-tab-close", cx).await?;
    check(
        view,
        cx,
        "close a neighboring tab without switching",
        |app, _| {
            app.pane == Some(crate::Pane::Git) && app.sessions[id].panel.tabs == [crate::Pane::Git]
        },
    )?;
    // Bring the summary back into view after resizing the footer on short windows.
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.show_pane(None, cx);
            app.sessions[id].reveal(first);
            cx.notify();
        })
    })?;
    // In a narrow window the sheet fades out before it releases its hit
    // region. A fixed wait can race the first frame of the close animation.
    wait_for("review sheet to release input", view, cx, |app| {
        app.pane.is_none() && app.glide.held().is_none()
    })
    .await?;
    frame(path, "tools-top", cx).await?;
    hit("tool-group-summary", cx).await?;
    check(view, cx, "open the complete tool run", |app, _| {
        app.thread.open_groups.get(&(id, first)) == Some(&true)
    })?;
    // Align the first step with the reference capture after opening the run.
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.sessions[id].list.scroll_to(gpui::ListOffset {
                item_ix: first,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        })
    })?;
    frame(path, "tools-unfolded", cx).await?;
    check(
        view,
        cx,
        "consecutive steps share the same rail",
        |app, _| {
            let list = &app.sessions[id].list;
            list.bounds_for_item(first + 1)
                .zip(list.bounds_for_item(first + 2))
                .is_some_and(|(a, b)| (b.top() - a.top() - gpui::px(30.)).abs() < gpui::px(1.))
        },
    )?;
    hit("tool-group-open", cx).await?;
    check(view, cx, "collapse the tool run again", |app, _| {
        !tool_group_is_open(app, id, first)
    })?;
    for (control, capture) in [
        ("tool-group-sticky", "tools-sticky"),
        ("tool-group-end", "tools-end"),
    ] {
        hit("tool-group-summary", cx).await?;
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                if control == "tool-group-sticky" {
                    app.sessions[id].list.scroll_to(gpui::ListOffset {
                        item_ix: first + 12,
                        offset_in_item: gpui::px(5.),
                    });
                } else {
                    app.jump_thread_to_bottom(cx);
                }
                cx.notify();
            })
        })?;
        frame(path, capture, cx).await?;
        super::controls::bounds("tool-group-sticky")?;
        hit(control, cx).await?;
        check(
            view,
            cx,
            "close a run while reading its later steps",
            |app, _| !tool_group_is_open(app, id, first),
        )?;
    }
    verify_tool_search(path, id, first, false, view, cx).await
}

// Run this with the Windows UI Automation client attached. Keep it separate
// from the streaming benchmark so AT queries don't affect its timing.
pub(super) async fn accessible_search(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    wait_for("test host startup", view, cx, |app| {
        app.host.as_ref().is_some_and(|h| h.ready)
    })
    .await?;
    let id = send("/tool-storm --count 40", view, cx)?;
    wait_for("accessible tool group", view, cx, |app| {
        let session = &app.sessions[id];
        !session.running
            && session
                .messages
                .iter()
                .filter(|m| matches!(m, Message::Tool { .. }))
                .count()
                == 40
    })
    .await?;
    let first = cx
        .update(|_, cx| {
            view.read(cx).sessions[id]
                .messages
                .iter()
                .position(|m| matches!(m, Message::Tool { .. }))
        })?
        .ok_or_else(|| io::Error::other("Missing tool group"))?;
    frame(path, "tools", cx).await?;
    super::controls::bounds("tool-group-summary")?;
    verify_tool_search(path, id, first, true, view, cx).await
}

async fn verify_tool_search(
    path: &Path,
    id: usize,
    first: usize,
    require_accessibility: bool,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use super::{controls::hit, input::check};
    // The 34th step exists only in the 40-tool run. A global jump
    // dismisses the search overlay before its target is laid out.
    let target = first + 33;
    check(view, cx, "distinct collapsed tool body", |app, _| {
        matches!(&app.sessions[id].messages[target],
            Message::Tool {body, ..} if body.contains("Line 34:") && body.contains("issueToken"))
    })?;
    super::input::key("mod-k", cx).await?;
    check(
        view,
        cx,
        "global search after collapsing a tool group",
        |app, _| app.overlay == Some(crate::actions::Overlay::Find(crate::search::Mode::Global)),
    )?;
    for stroke in [
        "i", "s", "s", "u", "e", "t", "o", "k", "e", "n", "space", "3", "4",
    ] {
        super::input::key(stroke, cx).await?;
    }
    frame(path, "tool-search", cx).await?;
    if require_accessibility && !cx.update(|window, _| window.is_a11y_active())? {
        return Err(io::Error::other("Accessibility inactive before opening the tool").into());
    }
    super::input::key("enter", cx).await?;
    frame(path, "tool-result", cx).await?;
    if require_accessibility && !cx.update(|window, _| window.is_a11y_active())? {
        return Err(io::Error::other("Accessibility inactive after opening the tool").into());
    }
    cx.update(|window, cx| {
        let list = &view.read(cx).sessions[id].list;
        let top = list.viewport_bounds().top();
        let offset = list.bounds_for_item(target).map(|r| r.top() - top);
        println!(
            "Tool result offset {offset:?}, accessibility active {}",
            window.is_a11y_active()
        );
    })?;
    check(
        view,
        cx,
        "search unfolds a tool and reveals its output",
        |app, _| {
            let list = &app.sessions[id].list;
            let viewport = list.viewport_bounds();
            app.active == id
                && app.overlay.is_none()
                && app.thread.open_groups.get(&(id, first)) == Some(&true)
                && app.thread.manual_tools.get(&(id, target)) == Some(&true)
                && list.bounds_for_item(target).is_some_and(|row| {
                    row.top() >= viewport.top() + gpui::px(31.)
                        && row.top() + gpui::px(45.) <= viewport.bottom()
                        && row.size.height > gpui::px(30.)
                })
        },
    )?;
    hit("tool-group-sticky", cx).await?;
    check(view, cx, "collapse a tool search result", |app, _| {
        !tool_group_is_open(app, id, first)
    })?;
    Ok(())
}

fn tool_group_is_open(app: &Workbench, id: usize, first: usize) -> bool {
    let messages = &app.sessions[id].messages;
    let mut end = first;
    while matches!(
        messages.get(end),
        Some(crate::Message::Tool { info, .. })
            if !info.as_deref().is_some_and(|i| i.review.is_some())
    ) {
        end += 1;
    }
    let any_pinned = (first..end).any(|ix| {
        if let Some(&choice) = app.thread.manual_tools.get(&(id, ix)) {
            choice
        } else {
            matches!(
                messages.get(ix),
                Some(crate::Message::Tool { expanded: true, .. })
            )
        }
    });
    match app.thread.open_groups.get(&(id, first)).copied() {
        Some(true) => true,
        Some(false) | None => any_pinned,
    }
}

async fn composer_approvals(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use super::input::{check, key};
    let id = send("/approvals", view, cx)?;
    wait_for("one sequential request", view, cx, |app| {
        answer_state(&app.sessions[id].messages) == [None]
    })
    .await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.focus(window, cx);
            app.composer.simulate_preedit("你好", window, cx);
        })
    })?;
    key("enter", cx).await?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "committing preedit and escaping a written draft cannot answer a review",
        |app, cx| {
            app.composer.value(cx) == "你好" && answer_state(&app.sessions[id].messages) == [None]
        },
    )?;
    key("enter", cx).await?;
    wait_for("follow-up queued while waiting", view, cx, |app| {
        app.sessions[id]
            .queue
            .items
            .first()
            .is_some_and(|item| item.text == "你好")
    })
    .await?;
    check(
        view,
        cx,
        "queue cannot bypass a pending approval",
        |app, cx| {
            app.composer.value(cx).is_empty() && answer_state(&app.sessions[id].messages) == [None]
        },
    )?;
    frame(path, "approval-queue", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let entry = app.sessions[id].queue.items[0].entry.clone();
            app.remove_queued(&entry, false, window, cx);
        })
    })?;
    wait_for("withdraw follow-up before deciding", view, cx, |app| {
        app.sessions[id].queue.items.is_empty()
    })
    .await?;
    frame(path, "approval-composer", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "ordinary Enter cannot authorize the cache deletion",
        |app, _| {
            let s = &app.sessions[id];
            answer_state(&s.messages) == [None]
                && s.messages
                    .iter()
                    .position(Message::pending)
                    .and_then(|index| app.host.as_ref()?.review_card(id, index))
                    .is_some_and(|c| !c.sending)
        },
    )?;
    key("mod-enter", cx).await?;
    wait_for(
        "modifier Enter grants the visible request once",
        view,
        cx,
        |app| answer_state(&app.sessions[id].messages) == [Some(true), None],
    )
    .await?;
    frame(path, "approval-followup", cx).await?;
    cx.update(|window, cx| -> Result<()> {
        let keystroke = gpui::Keystroke::parse_with_os("secondary-enter", cx.platform_info().os)?;
        window.dispatch_event(
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke,
                is_held: true,
                prefer_character_input: false,
            }),
            cx,
        );
        Ok(())
    })??;
    check(
        view,
        cx,
        "holding Enter cannot approve a later request",
        |app, _| {
            let s = &app.sessions[id];
            answer_state(&s.messages) == [Some(true), None]
                && s.messages
                    .iter()
                    .position(Message::pending)
                    .and_then(|i| app.host.as_ref()?.review_card(id, i))
                    .is_some_and(|c| !c.sending)
        },
    )?;
    key("escape", cx).await?;
    wait_for("Esc declines only the next request", view, cx, |app| {
        let s = &app.sessions[id];
        !s.running && !s.waiting && answer_state(&s.messages) == [Some(true), Some(false)]
    })
    .await?;
    let single = send("/approvals single", view, cx)?;
    wait_for("one plain request", view, cx, |app| {
        answer_state(&app.sessions[single].messages) == [None]
    })
    .await?;
    frame(path, "approval-single", cx).await?;
    key("enter", cx).await?;
    wait_for(
        "ordinary Enter grants a single-use approval",
        view,
        cx,
        |app| {
            let s = &app.sessions[single];
            !s.running
                && !s.waiting
                && answer_state(&s.messages) == [Some(true)]
                && s.messages
                    .iter()
                    .any(|m| matches!(m, Message::Assistant(body) if body.contains("allow-once")))
        },
    )
    .await?;
    Ok(())
}

async fn complete_long_reply(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<usize> {
    // The first stream exercises cancellation. This time let the entire
    // answer arrive, including updates while the reader is at the beginning.
    let id = send("/long-stream --size 120k --rate 120", view, cx)?;
    wait_for("a reply taller than several screens", view, cx, |app| {
        app.sessions[id].messages.iter().any(|m| {
            matches!(
                m, Message::Assistant(body) if body.len() >= 24 * 1024
            )
        })
    })
    .await?;
    let skipped = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            let skipped = app.skipped_blocks(id);
            app.sessions[id].reveal(0);
            cx.notify();
            skipped
        })
    })?;
    frame(path, "stream-start", cx).await?;
    super::input::check(
        view,
        cx,
        "scrolling up restores selectable Markdown",
        |app, _| {
            let session = &app.sessions[id];
            session.running
                && !session.list.is_following_tail()
                && app.skipped_blocks(id) == 0
                && app.thread.painted_in_thread("1. Session lifecycle")
        },
    )?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.jump_thread_to_bottom(cx)))?;
    wait_for(
        "follow new paragraphs after reading the first page",
        view,
        cx,
        |app| {
            app.sessions[id].list.is_following_tail()
                && (skipped == 0 || app.skipped_blocks(id) > 0)
        },
    )
    .await?;
    wait_for("complete 120 KiB reply", view, cx, |app| {
        !app.sessions[id].running && app.skipped_blocks(id) == 0
    })
    .await?;
    frame(path, "stream-complete", cx).await?;
    cx.update(|_, cx| {
        let session = &view.read(cx).sessions[id];
        let Some(Message::Assistant(body)) = session.messages.last() else {
            return Err(io::Error::other("Missing final Markdown reply").into());
        };
        let mut headings = 0;
        for line in body.lines().filter_map(|line| line.strip_prefix("## ")) {
            headings += 1;
            if !line.starts_with(&format!("{headings}. ")) {
                return Err(io::Error::other("Reordered section in the long reply").into());
            }
        }
        if body.len() != 120 * 1024 || headings < 180 || !session.list.is_following_tail() {
            return Err(io::Error::other("Incomplete reply or detached scroll anchor").into());
        }
        println!(
            "Received {} bytes in {headings} Markdown sections",
            body.len()
        );
        Ok(body.len())
    })?
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use super::input::check;

    wait_for("test host startup", view, cx, |app| {
        app.host.as_ref().is_some_and(|h| h.ready)
    })
    .await?;
    let stream = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.focus(window, cx);
            app.composer
                .set_value("/long-stream --size 120k --rate 120".to_owned(), window, cx);
            app.active
        })
    })?;
    super::input::key("enter", cx).await?;
    check(
        view,
        cx,
        "Enter submitted the streaming prompt",
        |app, cx| {
            app.active == stream
                && app.composer.value(cx).is_empty()
                && (app.sessions[stream].running || !app.sessions[stream].messages.is_empty())
        },
    )?;
    let bytes = |app: &Workbench| {
        app.sessions[stream]
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::Assistant(s) => Some(s.len()),
                _ => None,
            })
            .sum::<usize>()
    };
    wait_for("incremental Markdown", view, cx, |app| {
        app.sessions[stream].running && bytes(app) > 2000
    })
    .await?;
    let mut metrics = type_during_reply(view, cx, bytes).await?;
    for followup in ["第一条", "第二条"] {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.composer.set_value(followup.into(), window, cx);
            })
        })?;
        super::input::key("enter", cx).await?;
    }
    wait_for("two queued prompts", view, cx, |app| {
        let q = &app.sessions[stream].queue;
        q.pending.is_empty()
            && q.items
                .iter()
                .map(|it| it.text.as_str())
                .eq(["第一条", "第二条"])
    })
    .await?;
    frame(path, "queued", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let entries = app.sessions[stream].queue.items.clone();
            app.composer.set_value("保留这段草稿".into(), window, cx);
            app.remove_queued(&entries[0].entry, false, window, cx);
            app.remove_queued(&entries[1].entry, true, window, cx);
        })
    })?;
    wait_for("unqueue and edit acknowledgement", view, cx, |app| {
        !app.sessions[stream].queue.has_messages()
    })
    .await?;
    frame(path, "stream", cx).await?;
    let skipped = cx.update(|_, cx| view.read(cx).skipped_blocks(stream))?;
    println!("Reused heights of {skipped} offscreen Markdown blocks");
    metrics["reusedBlocks"] = serde_json::json!(skipped);
    let cancelling = Instant::now();
    cx.update(|window, cx| view.update(cx, |app, cx| app.stop(window, cx)))?;
    wait_for("cancellation", view, cx, |app| {
        !app.sessions[stream].running
    })
    .await?;
    let cancel_ms = cancelling.elapsed().as_secs_f64() * 1000.;
    let partial = cx.update(|_, cx| bytes(view.read(cx)))?;
    if !(2000..120 * 1024).contains(&partial) {
        return Err(io::Error::other("Expected a partial reply").into());
    }

    wait_for("restore full Markdown after stopping", view, cx, |app| {
        app.skipped_blocks(stream) == 0
    })
    .await?;
    let requesting = Instant::now();
    let approvals = send("/parallel-permissions", view, cx)?;
    wait_for("three pending approvals", view, cx, |app| {
        answer_state(&app.sessions[approvals].messages) == [None; 3]
    })
    .await?;
    let approvals_ms = requesting.elapsed().as_secs_f64() * 1000.;
    frame(path, "approvals", cx).await?;
    super::input::check(
        view,
        cx,
        "test host supplies conversation and model labels",
        |app, _| {
            let s = &app.sessions[approvals];
            s.title == "Three approvals at once"
                && s.host_info.model.as_deref() == Some("Fake Balanced")
                && s.host_info.effort.as_deref() == Some("Medium")
                && s.host_info.mode.as_deref() == Some("Ask")
        },
    )?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(Some(crate::Pane::Board), cx)))?;
    frame(path, "board", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(None, cx)))?;
    frame(path, "split-start", cx).await?;
    let storm = send("/tool-storm --count 32 --pace 80", view, cx)?;
    let below = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let below = !app.can_open_session_in_split(approvals, false, window);
            app.open_session_in_split(approvals, below, window, cx);
            below
        })
    })?;
    super::input::check(view, cx, "split focuses the approval session", |a, _| {
        a.active == approvals && a.split.contains(storm) && a.split.contains(approvals)
    })?;
    let tool_count = |app: &Workbench| {
        app.sessions[storm]
            .messages
            .iter()
            .filter(|m| matches!(m, Message::Tool { .. }))
            .count()
    };
    wait_for("tools in the other pane", view, cx, |app| {
        tool_count(app) > 0
    })
    .await?;
    let before_review = cx.update(|_, cx| tool_count(view.read(cx)))?;
    frame(
        path,
        if below {
            "approval-stack"
        } else {
            "approval-split"
        },
        cx,
    )
    .await?;
    let indices: Vec<_> = cx.update(|_, cx| {
        view.read(cx).sessions[approvals]
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| matches!(m, Message::Permission { approved: None, .. }))
            .map(|(i, _)| i)
            .collect()
    })?;
    for (order, index) in indices.into_iter().enumerate() {
        super::APPROVALS.with_borrow_mut(|map| map.clear());
        let executor = cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.sessions[approvals].reveal(index);
                cx.notify();
            });
            cx.background_executor().clone()
        })?;
        executor.timer(Duration::from_millis(150)).await;
        frame(path, &format!("request-{order}"), cx).await?;
        let bounds = super::APPROVALS
            .with_borrow_mut(|map| map.remove(&index))
            .ok_or_else(|| io::Error::other("Requested approval card is not visible"))?;
        super::input::click(
            bounds.origin + gpui::point(gpui::px(26.), gpui::px(24.)),
            cx,
        )
        .await?;
        println!("Review {} at {:?}", order + 1, bounds.origin);
        if order == 0 {
            use crate::host::review::Outcome;
            super::input::key("2", cx).await?;
            super::input::key("enter", cx).await?;
            super::input::check(
                view,
                cx,
                "number picks an option, Enter alone cannot commit a permanent grant",
                |app, _| {
                    app.host
                        .as_ref()
                        .and_then(|h| h.review_card(approvals, index))
                        .is_some_and(|card| {
                            !card.sending
                                && card
                                    .selected
                                    .and_then(|i| card.review.options.get(i))
                                    .is_some_and(|o| o.kind == Outcome::AllowAlways)
                        })
                },
            )?;
            frame(path, "approval-scope", cx).await?;
            super::input::key("1", cx).await?;
        }
        if order == 2 {
            super::input::key("enter", cx).await?;
            let protected = cx.update(|_, cx| {
                let a = view.read(cx);
                a.host
                    .as_ref()
                    .is_some_and(|host| host.permission(approvals, index).is_some())
            })?;
            if !protected {
                return Err(io::Error::other("Plain Enter accepted a destructive action").into());
            }
            frame(path, "destructive", cx).await?;
        }
        super::input::key(["enter", "escape", "mod-enter"][order], cx).await?;
        let expected = order != 1;
        wait_for("focused permission key",view,cx,|app|{
            matches!(&app.sessions[approvals].messages[index],Message::Permission{approved:Some(choice),..} if *choice==expected)
        }).await?;
    }
    wait_for("approval results", view, cx, |app| {
        let s = &app.sessions[approvals];
        !s.running
            && !s.waiting
            && answer_state(&s.messages) == [Some(true), Some(false), Some(true)]
    })
    .await?;
    frame(path, "resolved", cx).await?;
    super::input::check(
        view,
        cx,
        "the approval was only for this request",
        |app, _| {
            app.host
                .as_ref()
                .and_then(|host| {
                    (0..app.sessions[approvals].messages.len())
                        .find_map(|i| host.review(approvals, i))
                })
                .is_some_and(|r| r.result == Some(crate::host::review::Outcome::AllowOnce))
        },
    )?;
    super::input::check(
        view,
        cx,
        "tool events during approval stay in their own session",
        |a, _| {
            a.active == approvals
                && tool_count(a) > before_review
                && answer_state(&a.sessions[storm].messages).is_empty()
        },
    )?;
    super::input::key("mod-w", cx).await?;
    super::input::check(
        view,
        cx,
        "closing the approval pane focuses the tool stream",
        |a, _| !a.split.is_split() && a.active == storm,
    )?;
    wait_for("split tool stream completion", view, cx, |app| {
        !app.sessions[storm].running && tool_count(app) == 32
    })
    .await?;
    frame(path, "split-tools", cx).await?;

    let history = send("/large-history", view, cx)?;
    // Like preview/verify.mjs, wait for the import to attach before starting
    // the foreground turn. A late attachment would suppress its suggestion.
    wait_for("large-history attachment", view, cx, |app| {
        app.older_page_state(history).has_more
    })
    .await?;
    let tools = send("/tool-storm --count 40", view, cx)?;
    wait_for("concurrent history and tool updates", view, cx, |app| {
        let s = &app.sessions[tools];
        !s.running
            && s.messages
                .iter()
                .filter(|m| matches!(m, Message::Tool { .. }))
                .count()
                == 40
            && !app.sessions[history].running
            && app.sessions[history].messages.len() >= 60
    })
    .await?;
    wait_for("test host follow-up suggestion", view, cx, |app| {
        app.sessions[tools].host_info.suggestion.is_some()
    })
    .await?;
    let expected = "Run the tests to verify the fix";
    check(view, cx, "actual next message from the host", |app, cx| {
        app.active_suggestion(cx) == Some(expected)
    })?;
    frame(path, "tools", cx).await?;
    check(
        view,
        cx,
        "short conversations start at the top",
        |app, _| {
            let list = &app.sessions[tools].list;
            let viewport = list.viewport_bounds();
            viewport.size.height < gpui::px(510.)
                || viewport.size.width < gpui::px(800.)
                || list
                    .bounds_for_item(0)
                    .is_some_and(|user| (user.top() - viewport.top()).abs() < gpui::px(2.))
        },
    )?;
    check(
        view,
        cx,
        "real usage counts for the context ring",
        |app, _| {
            let info = &app.sessions[tools].host_info;
            info.context_used
                .zip(info.context_size)
                .is_some_and(|(used, size)| used > 0 && size > used)
        },
    )?;
    super::sidechat::exercise(path, tools, view, cx).await?;
    usage_and_requests(path, tools, view, cx).await?;
    super::controls::hit("composer-suggestion", cx).await?;
    check(
        view,
        cx,
        "clicking the suggestion only fills a draft",
        |app, cx| app.composer.value(cx) == expected && !app.sessions[tools].running,
    )?;
    reuse_command(path, tools, view, cx).await?;
    frame(path, "tools-bottom", cx).await?;
    verify_changes(path, tools, view, cx).await?;
    cx.update(|window, cx| view.update(cx, |app, cx| app.composer.focus(window, cx)))?;
    super::input::key("tab", cx).await?;
    check(
        view,
        cx,
        "Tab fills the suggestion without sending",
        |app, cx| {
            app.composer.value(cx) == expected
                && app.active_suggestion(cx).is_none()
                && !app.sessions[tools].running
        },
    )?;
    frame(path, "suggestion-applied", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.set_value(String::new(), window, cx);
            cx.notify();
        })
    })?;
    check(
        view,
        cx,
        "clearing a draft restores the suggestion",
        |app, cx| app.active_suggestion(cx) == Some(expected),
    )?;
    super::input::key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape hides a suggestion without changing the host",
        |app, cx| {
            app.composer.value(cx).is_empty()
                && app.active_suggestion(cx).is_none()
                && app.sessions[tools].host_info.suggestion.as_deref() == Some(expected)
        },
    )?;
    cx.update(|window, cx| view.update(cx, |app, cx| app.open_session(history, window, cx)))?;
    wait_for("first page", view, cx, Workbench::has_older_page).await?;
    frame(path, "history-tail", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.sessions[history].list.scroll_to(gpui::ListOffset {
                item_ix: 12,
                offset_in_item: gpui::px(6.),
            });
            cx.notify();
        })
    })?;
    frame(path, "anchor-before", cx).await?;
    let (anchor, offset) = cx.update(|_, cx| {
        let s = &view.read(cx).sessions[history];
        let top = s.list.logical_scroll_top();
        (s.messages.get(top.item_ix).cloned(), top.offset_in_item)
    })?;
    if anchor.is_none() {
        return Err(io::Error::other("No visible history anchor").into());
    }
    let mut pages = 0;
    while cx.update(|_, cx| view.read(cx).has_older_page())? {
        pages += 1;
        if pages > 30 {
            return Err(io::Error::other("Pagination did not terminate").into());
        }
        let count = cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                let n = app.sessions[history].messages.len();
                app.send_host(Request::Page, cx);
                n
            })
        })?;
        wait_for("older page", view, cx, |app| {
            app.sessions[history].messages.len() > count
        })
        .await?;
    }
    frame(path, "anchor-after", cx).await?;
    if !cx.update(|_, cx| {
        let s = &view.read(cx).sessions[history];
        let top = s.list.logical_scroll_top();
        s.messages.get(top.item_ix) == anchor.as_ref()
            && (top.offset_in_item - offset).abs() <= gpui::px(1.)
    })? {
        return Err(io::Error::other("Loading older pages moved the visible message").into());
    }
    let ok=cx.update(|window,cx|view.update(cx,|app,cx|{
        let s=&app.sessions[history];
        let complete=s.messages.len()==1002&&s.list.item_count()==1002&&matches!(s.messages.first(),Some(Message::User(text)) if text=="Question 1: what does step 1 do?");
        app.jump_to_message(history,0,window,cx);
        complete
    }))?;
    if !ok {
        return Err(io::Error::other("History was reordered or incomplete").into());
    }
    frame(path, "history-head", cx).await?;
    let preserved = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_session(stream, window, cx);
            app.composer.value(cx) == "第二条\n保留这段草稿" && bytes(app) == partial
        })
    })?;
    if !preserved {
        return Err(io::Error::other(
            "Switching sessions lost a draft or changed a cancelled reply",
        )
        .into());
    }
    frame(path, "restored", cx).await?;
    composer_approvals(path, view, cx).await?;
    metrics["completeBytes"] = serde_json::json!(complete_long_reply(path, view, cx).await?);
    let target = path.join("metrics.json");
    cx.update(|_, cx| cx.background_executor().clone())?
        .spawn(async move {
            std::fs::write(
                target,
                serde_json::to_vec_pretty(
                    &serde_json::json!({"stream":metrics,"historyPages":pages,"cancelObservedMs":cancel_ms,"approvalsObservedMs":approvals_ms, "splitTools":32}),
                )?,
            )
        })
        .await?;
    println!(
        "Queued, removed and edited prompts, cancelled a partial response, resolved 3 approvals alongside 32 tool calls, received 40 more tools and 1002 messages across {pages} older pages."
    );
    Ok(())
}
