use super::{Harness, Message, MouseButton, Session, bounds, host};
use crate::settings::sounds::ToastDuration;
use gpui::{KeyDownEvent, Keystroke};
use std::time::Duration;

#[test]
fn foreground_duration_only_applies_to_new_attention_events() {
    let mut h = Harness::new(false, true, 1120., 800., vec![Message::User("Here".into())]);
    let (host, _commands) = host::Host::fixture();
    h.update(|app, _, cx| {
        app.host = Some(host);
        app.live = Some(Default::default());
        let mut other = Session::new(
            String::new(),
            "Other",
            "CodexMark",
            vec![Message::User("Other".into())],
        );
        other.live.bind_test_hierarchy("other", None, false);
        app.sessions.push(other);
        app.settings.toast_duration = ToastDuration::Manual;
        assert_eq!(app.capture_foreground_notice("other", cx), 1);
        app.settings.toast_duration = ToastDuration::Fifteen;
        app.notice("Copied", cx);
    });
    h.draw();
    h.app.advance_clock(Duration::from_secs(31));
    h.draw();
    h.read(|app, _| assert!(app.toasts.message().is_none()));
    assert!(bounds("foreground-notice-close").is_ok());
    h.update(|app, _, cx| assert_eq!(app.capture_foreground_notice("other", cx), 1));
    h.app.advance_clock(Duration::from_secs(14));
    h.draw();
    assert!(bounds("foreground-notice-close").is_ok());
    h.app.advance_clock(Duration::from_secs(1));
    h.draw();
    assert!(bounds("foreground-notice-close").is_err());
}

#[test]
fn opening_a_merged_notice_leaves_other_targets_until_they_are_seen() {
    let mut h = Harness::new(
        true,
        false,
        1120.,
        800.,
        vec![Message::User("Current".into())],
    );
    let (host, _commands) = host::Host::fixture();
    h.update(|app, _, cx| {
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.toast_duration = ToastDuration::Manual;
        for key in ["first", "latest"] {
            let mut session = Session::new(
                String::new(),
                key,
                "CodexMark",
                vec![Message::User(key.into())],
            );
            session.live.bind_test_hierarchy(key, None, false);
            app.sessions.push(session);
            app.capture_foreground_notice(key, cx);
        }
    });
    h.draw();
    h.window.simulate_click(
        bounds("foreground-notice-open").unwrap().center(),
        MouseButton::Left,
    );
    h.draw();
    h.read(|app, _| assert_eq!(app.active, 2));
    assert!(bounds("foreground-notice-close").is_ok());
    h.update(|app, window, cx| app.open_session(1, window, cx));
    h.draw();
    assert!(bounds("foreground-notice-close").is_err());
    h.update(|app, window, cx| app.open_session(2, window, cx));
    h.draw();
    assert!(bounds("foreground-notice-close").is_err());
}

#[test]
fn held_escape_never_completes_a_pair_and_a_new_shortcut_takes_effect_immediately() {
    let mut h = Harness::new(
        true,
        true,
        1060.,
        750.,
        vec![Message::User("Request".into())],
    );
    h.update(|app, window, cx| {
        app.sessions[0].running = true;
        app.settings.shortcuts.set_stop_session("double-esc");
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    h.window.simulate_keystroke("escape");
    h.window.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    h.draw();
    h.read(|app, _| {
        assert!(app.sessions[0].running);
        assert!(app.stop_session_armed(0));
        assert_eq!(app.stop_session_hint().as_deref(), Some("双击 Esc"));
    });
    h.app.advance_clock(Duration::from_millis(801));
    h.draw();
    h.read(|app, _| assert!(!app.stop_session_armed(0)));
    h.window.simulate_keystroke("escape");
    h.window.simulate_keystroke("ctrl-a");
    h.read(|app, _| assert!(!app.stop_session_armed(0)));
    h.window.simulate_keystroke("escape");
    h.window.simulate_keystroke("escape");
    h.read(|app, _| assert!(!app.sessions[0].running));
    h.update(|app, window, cx| {
        app.sessions[0].running = true;
        app.settings.shortcuts.set_stop_session("off");
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    h.window.simulate_keystroke("escape");
    h.read(|app, _| {
        assert!(app.sessions[0].running);
        assert!(app.stop_session_hint().is_none());
    });
    h.update(|app, _, cx| {
        app.settings.shortcuts.set_stop_session("F8");
        cx.notify();
    });
    h.draw();
    h.window.simulate_keystroke("escape");
    h.read(|app, _| assert!(app.sessions[0].running));
    h.window.simulate_keystroke("f8");
    h.read(|app, _| assert!(!app.sessions[0].running));
}

#[test]
fn draft_glow_switch_stays_available_with_motion_reduced() {
    let mut h = Harness::new(false, false, 1080., 720., vec![]);
    for expected in [false, true] {
        let toggle = bounds("start-glow-switch-0").unwrap();
        h.window.simulate_click(toggle.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.settings.new_session_glow, expected);
            assert!(app.settings.reduce_motion());
        });
    }
    h.update(|app, _, cx| {
        app.sessions[0]
            .live
            .bind_test_hierarchy("saved", None, false);
        cx.notify();
    });
    h.draw();
    assert!(bounds("start-glow-switch-0").is_err());
}
