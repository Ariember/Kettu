use super::{CASES, Harness, bounds};
use crate::{Message, Session};
use gpui::MouseButton;

#[test]
fn welcome_language_preview_can_be_cancelled_or_committed_without_advancing() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, _, cx| {
            app.settings.always_reduce_motion = true;
            app.theme.ui = 16.;
            app.onboarding = Some(Default::default());
            cx.notify();
        });
        h.draw();
        let open = |h: &mut Harness| {
            let trigger = bounds("kob-lang-trigger").unwrap();
            h.window.simulate_click(trigger.center(), MouseButton::Left);
            h.draw();
            assert!(bounds("kob-lang-system").is_ok());
            assert!(bounds("kob-lang-zh").unwrap().bottom() < trigger.top());
        };
        let opposite = if zh { "down" } else { "up" };
        open(&mut h);
        h.window.simulate_keystroke(opposite);
        h.draw();
        h.read(|app, _| assert_eq!(app.theme.zh, zh));
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("kob-lang-system").is_err());
        h.read(|app, _| assert_eq!(app.theme.zh, zh));

        open(&mut h);
        h.window.simulate_keystroke(opposite);
        h.activate();
        h.draw();
        h.read(|app, _| assert_eq!(app.theme.zh, !zh));
        assert!(bounds("kob-lang-system").is_err());
        assert!(bounds("kob-welcome-start").is_ok());
        assert!(bounds("kob-opt-account").is_err());
        h.activate();
        h.draw();
        assert!(bounds("kob-opt-account").is_ok());
        assert!(bounds("kob-opt-local").is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("kob-welcome-start").is_ok());
    }
}

#[test]
fn recent_session_hit_area_disappears_while_typing_and_reopens_the_right_session() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            app.settings.always_reduce_motion = true;
            app.settings.new_session_list = 0;
            app.sessions.push(Session::new(
                "previous".into(),
                "Earlier work",
                "CodexMark",
                vec![Message::User("Earlier work".into())],
            ));
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let first = bounds("start-list-session-1").unwrap();
        h.window.simulate_keystroke("x");
        h.draw();
        assert!(bounds("start-list-session-1").is_err());
        h.read(|app, cx| {
            assert_eq!(app.active, 0);
            assert_eq!(app.composer.value(cx), "x");
        });
        h.window.simulate_keystroke("backspace");
        h.draw();
        let restored = bounds("start-list-session-1").unwrap();
        assert_eq!(first, restored);
        h.window
            .simulate_click(restored.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.active, 1));
    }
}
