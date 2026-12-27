use super::{CASES, Harness, Message, MouseButton, bounds, px};
use crate::{Page, settings::SectionId};
use gpui::Focusable as _;
use serde_json::json;

fn open(zh: bool, dark: bool, width: f32, height: f32, section: SectionId) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| {
        app.settings.open_section(section);
        app.navigate(Page::Settings, window, cx);
    });
    h.draw();
    h
}

fn press(h: &mut Harness, key: &str) {
    h.window.simulate_keystroke(key);
    h.draw();
}

#[test]
fn tab_stops_once_per_segmented_group_and_arrows_change_only_that_group() {
    for (zh, dark, width, height) in CASES {
        let mut h = open(zh, dark, width, height, SectionId::Conversation);
        let enter = bounds("segment-seg-send-key-0").unwrap();
        h.window.simulate_click(enter.center(), MouseButton::Left);
        h.draw();
        let queue = h.read(|app, _| app.settings.queue_while_running);
        press(&mut h, "tab");
        press(&mut h, "right");
        h.read(|app, _| {
            assert!(app.settings.send_with_enter);
            assert_eq!(app.settings.queue_while_running, !queue);
        });
        press(&mut h, "shift-tab");
        press(&mut h, "right");
        h.read(|app, _| {
            assert!(!app.settings.send_with_enter);
            assert_eq!(app.settings.queue_while_running, !queue);
        });
    }
}

#[test]
fn reverse_tab_from_search_reveals_the_last_control_or_result() {
    for (zh, dark, width, _) in CASES {
        let height = 480.;
        let mut h = open(zh, dark, width, height, SectionId::General);
        let bottom = px(height - if width < 760. { 12. } else { 56. });
        let confirm = h.read(|app, _| app.settings.confirm_quit);
        press(&mut h, "ctrl-f");
        let input = h.read(|app, cx| app.settings.search_field().read(cx).focus_handle(cx));
        h.update(|_, window, _| assert!(input.is_focused(window)));
        press(&mut h, "shift-tab");
        press(&mut h, "shift-tab");
        let after_tab = bounds("switch-sw-confirm-quit").unwrap();
        h.draw();
        let switch = bounds("switch-sw-confirm-quit").unwrap();
        assert!(
            switch.top() > px(0.) && switch.bottom() <= bottom,
            "switch {switch:?}, bottom {bottom:?}, width {width}, zh {zh}, dark {dark}"
        );
        assert_eq!(
            after_tab, switch,
            "Tab should reveal the switch in one frame"
        );
        h.activate();
        h.draw();
        assert_eq!(h.read(|app, _| app.settings.confirm_quit), !confirm);

        press(&mut h, "ctrl-f");
        h.window.simulate_input("agent");
        h.draw();
        press(&mut h, "shift-tab");
        press(&mut h, "shift-tab");
        let result = bounds("settings-focused-result").unwrap();
        assert!(result.top() > px(0.) && result.bottom() <= bottom);
        press(&mut h, "down");
        h.update(|_, window, _| assert!(input.is_focused(window)));
    }
}

#[test]
fn host_picker_skips_offline_computers_and_disabled_add_action() {
    let mut h = open(false, true, 1380., 860., SectionId::General);
    h.update(|app, _, cx| {
        app.live_hosts.snapshot = Some(
            serde_json::from_value(json!({
                "revision": 1,
                "identity": { "keyFailed": true },
                "hosts": [
                    {"id":"a", "name":"A", "platform":"linux", "state":"offline", "online":false},
                    {"id":"b", "name":"B", "platform":"linux", "state":"online", "online":true}
                ]
            }))
            .unwrap(),
        );
        cx.notify();
    });
    h.draw();
    let picker = bounds("btn-settings-host-picker").unwrap();
    h.window.simulate_click(picker.center(), MouseButton::Left);
    h.draw();
    for (key, index) in [("down", 2), ("down", 0), ("end", 2), ("up", 0)] {
        press(&mut h, key);
        assert_eq!(
            bounds("settings-host-options-focus").unwrap(),
            bounds(&format!("settings-host-options-{index}")).unwrap()
        );
    }
    press(&mut h, "down");
    h.update(|app, _, cx| {
        let host = &mut app.live_hosts.snapshot.as_mut().unwrap().hosts[1];
        host.online = false;
        host.state = crate::hosts_live::HostConnState::Offline;
        cx.notify();
    });
    h.draw();
    assert_eq!(
        bounds("settings-host-options-focus").unwrap(),
        bounds("settings-host-options-0").unwrap()
    );
}
