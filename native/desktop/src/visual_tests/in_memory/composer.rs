use super::{CASES, Harness, bounds};
use crate::Message;
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

#[test]
fn dragging_the_prompt_edge_keeps_the_toolbar_fixed_and_double_click_restores_auto_height() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.composer
                .set_value_with_selection("draft".into(), 2..2, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let edge = bounds("composer-resize").unwrap().center();
        let plus = bounds("composer-plus-btn").unwrap().center();
        h.window.simulate_mouse_move(edge);
        h.window.simulate_mouse_down(edge, MouseButton::Left);
        // GPUI starts a drag on the first move and then dispatches DragMove.
        for up in [6., 76.] {
            h.window.simulate_event(MouseMoveEvent {
                position: point(edge.x, edge.y - px(up)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.draw();
        }
        let position = point(edge.x, edge.y - px(76.));
        h.window.simulate_mouse_up(position, MouseButton::Left);
        h.draw();
        let resized = bounds("composer-resize").unwrap().center();
        assert!(
            (resized.y - position.y).abs() <= px(2.),
            "{edge:?} -> {resized:?}"
        );
        assert_eq!(bounds("composer-plus-btn").unwrap().center(), plus);

        h.window.simulate_mouse_move(resized);
        h.window.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: resized,
            modifiers: Default::default(),
            click_count: 2,
            first_mouse: false,
        });
        h.window.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: resized,
            modifiers: Default::default(),
            click_count: 2,
        });
        h.draw();
        assert_eq!(bounds("composer-resize").unwrap().center(), edge);
        h.read(|app, cx| {
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 2..2);
        });
    }
}
