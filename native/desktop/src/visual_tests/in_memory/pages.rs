use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::Page;
use gpui::Focusable as _;

fn page(zh: bool, dark: bool, width: f32, height: f32, page: Page) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| app.navigate(page, window, cx));
    h.draw();
    h
}

#[test]
fn usage_tile_tracks_the_pointer_across_days_and_resets_on_leave() {
    use crate::usage_live::LiveUsageView;
    use gpui::{point, px};

    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Usage);
        let text = bounds("live-usg-tile-usage").unwrap();
        let chart = bounds("usage-recent").unwrap();
        let slot = chart.size.width / 30.;
        assert!(bounds("usage-recent-active").is_err());
        for (pos, index, y) in [
            (0.5, 0, chart.top() + px(8.)),
            (19.5, 19, chart.bottom() - px(17.)),
            (18.5, 18, chart.center().y),
            (30.5, 29, chart.center().y),
            (-0.5, 0, chart.center().y),
        ] {
            h.window
                .simulate_mouse_move(point(chart.left() + slot * pos, y));
            h.draw();
            let active = bounds("usage-recent-active").unwrap();
            let expected = chart.left() + slot * (index as f32 + 0.5);
            assert!((active.center().x - expected).abs() <= px(1.));
            assert_eq!(bounds("usage-recent").unwrap(), chart);
        }
        h.window.simulate_mouse_move(text.center());
        h.draw();
        assert!(bounds("usage-recent-active").is_err());

        let quota = bounds("live-usg-tile-quota").unwrap();
        h.window.simulate_click(quota.center(), MouseButton::Left);
        h.draw();
        h.window.simulate_mouse_move(chart.center());
        h.draw();
        assert!(bounds("usage-recent-active").is_ok());
        h.read(|app, _| assert_eq!(app.live_usage.view, LiveUsageView::Quota));
        h.window.simulate_click(chart.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.live_usage.view, LiveUsageView::Usage));
    }
}

#[test]
fn empty_library_tile_starts_a_localized_draft_without_sending() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Artifacts);
        let card = bounds("new-slide-deck").unwrap();
        assert!(card.left() >= gpui::px(0.) && card.right() <= gpui::px(width));
        h.window.simulate_click(card.center(), MouseButton::Left);
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.page, Page::Chat);
            assert!(app.sessions[app.active].messages.is_empty());
            assert_eq!(
                app.composer.value(cx),
                if zh {
                    "做一份幻灯片 artifact："
                } else {
                    "Make a slide deck artifact: "
                }
            );
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
    }
}

#[test]
fn artifact_search_selects_the_query_and_escape_clears_it_in_place() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Artifacts);
        h.update(|app, window, cx| {
            assert!(!app.focus_artifacts_search(window, cx));
            app.sessions = crate::session::examples(app.theme);
            cx.notify();
        });
        h.draw();
        let input = h.read(|app, _| app.artifact_library_search().unwrap().clone());
        for query in ["missing title", "report"] {
            h.window.simulate_keystroke("ctrl-f");
            h.draw();
            h.window.simulate_input(query);
            h.draw();
            h.read(|_, cx| assert_eq!(input.read(cx).value().as_ref(), query));
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        h.update(|app, window, cx| {
            assert!(input.read(cx).value().is_empty());
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(app.page, Page::Artifacts);
            assert!(app.overlay.is_none());
        });
    }
}

#[test]
fn overview_tabs_follow_the_keyboard_and_fit_the_title_row() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Overview);
        let tab = |i| bounds(&format!("segment-ov-tabs-{i}")).unwrap();
        let first = tab(0);
        let last = tab(2);
        assert!(first.left() >= gpui::px(0.) && last.right() <= gpui::px(width));
        assert_eq!(bounds("segment-ov-tabs-pill").unwrap(), tab(1));
        h.window.simulate_click(first.center(), MouseButton::Left);
        h.draw();
        assert_eq!(bounds("segment-ov-tabs-pill").unwrap(), first);
        for (key, selected) in [("end", 2), ("left", 1), ("home", 0)] {
            h.window.simulate_keystroke(key);
            h.draw();
            assert_eq!(bounds("segment-ov-tabs-pill").unwrap(), tab(selected));
            assert_eq!((tab(0), tab(2)), (first, last));
        }
    }
}

#[test]
fn running_card_scrolls_the_jobs_into_view_without_switching_tabs() {
    for (zh, dark, width, height) in CASES {
        let mut h = page(zh, dark, width, height, Page::Overview);
        h.update(|app, _, cx| {
            for i in 0..20 {
                let mut session = crate::session::Session::new(
                    String::new(),
                    "Test",
                    "CodexMark",
                    vec![Message::User(format!("Build {i}"))],
                );
                session.running = true;
                app.sessions.push(session);
            }
            cx.notify();
        });
        h.draw();
        let card = bounds("ov-pulse-running").unwrap();
        let first = bounds("ov-pulse-review").unwrap();
        assert_eq!(card.top(), first.top());
        let before = bounds("ov-running-section").unwrap();
        h.window.simulate_click(card.center(), MouseButton::Left);
        h.draw();
        let after = bounds("ov-running-section").unwrap();
        assert!(after.top() < before.top());
        assert!(after.top() >= gpui::px(0.));
        assert_eq!(
            bounds("segment-ov-tabs-pill").unwrap(),
            bounds("segment-ov-tabs-1").unwrap()
        );
        h.read(|app, _| assert_eq!(app.page, Page::Overview));
    }
}
