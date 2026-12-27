use super::{Harness, Message, MouseButton, bounds, px};
use crate::{Page, actions::Overlay};
use gpui::point;
use std::time::Duration;

fn populated(zh: bool, dark: bool, width: f32, height: f32) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| {
        for _ in 0..7 {
            app.navigate(Page::Usage, window, cx);
            app.navigate(Page::Overview, window, cx);
        }
        app.navigate(Page::Chat, window, cx);
        app.composer.set_value("Draft".into(), window, cx);
        app.composer.focus(window, cx);
    });
    h.draw();
    h
}

#[test]
fn history_menu_keeps_its_footer_in_bounds_and_search_opens_the_right_visit() {
    for (zh, dark, width, height) in [(true, false, 1090., 390.), (false, true, 1400., 860.)] {
        let mut h = populated(zh, dark, width, height);
        let back = bounds("corner-history-back").unwrap();
        h.window.simulate_click(back.center(), MouseButton::Right);
        h.draw();
        h.read(|app, _| {
            assert!(matches!(app.overlay, Some(Overlay::HistoryMenu(true, _))));
            assert_eq!(app.history_rows("").len(), 12);
        });
        let top = bounds("history-place-0").unwrap();
        let all = bounds("history-all").unwrap();
        assert!(top.top() > back.bottom());
        assert!(all.bottom() < px(height) && all.top() > top.bottom());
        h.window.simulate_keystroke("end");
        h.window.simulate_keystroke("up");
        h.draw();
        h.draw();
        let last = bounds("history-place-11").unwrap();
        assert!(last.top() >= top.top() && last.bottom() < all.top());
        h.window.simulate_keystroke("end");
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, _| assert_eq!(app.overlay, Some(Overlay::History)));
        let title = h.read(|app, _| crate::sidebar::page_label(Page::Usage, app.theme));
        h.window.simulate_input(title);
        h.draw();
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.page, Page::Usage);
            assert!(app.can_forward() && app.overlay.is_none());
            assert_eq!(app.composer.value(cx), "Draft");
        });
    }
}

#[test]
fn history_hold_does_not_step_on_release_even_when_escape_closed_the_menu() {
    let mut h = populated(false, true, 1240., 800.);
    let back = bounds("corner-history-back").unwrap().center();
    h.window.simulate_mouse_move(back);
    h.window.simulate_mouse_down(back, MouseButton::Left);
    h.app.advance_clock(Duration::from_millis(100));
    h.draw();
    h.read(|app, _| assert!(app.overlay.is_none()));
    h.app.advance_clock(Duration::from_millis(400));
    h.draw();
    h.read(|app, _| assert!(matches!(app.overlay, Some(Overlay::HistoryMenu(true, _)))));
    h.window.simulate_keystroke("escape");
    h.draw();
    h.window.simulate_mouse_up(back, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert!(app.page == Page::Chat && app.overlay.is_none()));
    h.window.simulate_click(back, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert_eq!(app.page, Page::Overview));
    let next = bounds("corner-history-forward").unwrap().center();
    h.window.simulate_click(next, MouseButton::Left);
    h.draw();
    h.window.simulate_mouse_move(point(px(1050.), px(640.)));
    h.update(|app, window, cx| {
        app.composer.focus(window, cx);
        app.history_menu(true, window, cx);
    });
    h.draw();
    assert!(bounds("history-place-0").unwrap().left() < px(120.));
    h.window.simulate_keystroke("escape");
    h.draw();
    h.update(|app, window, cx| assert!(app.composer.editor_focused(window, cx)));
}
