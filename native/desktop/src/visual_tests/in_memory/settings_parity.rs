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
        press(&mut h, "up");
        assert_eq!(bounds("settings-focused-result").unwrap(), result);
        press(&mut h, "down");
        press(&mut h, "down");
        let first = bounds("settings-focused-result").unwrap();
        assert!(first.top() > px(0.) && first.bottom() <= bottom);
        press(&mut h, "up");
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
    let first = bounds("settings-host-options-0").unwrap();
    assert_eq!(first.size.width + px(8.), picker.size.width);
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

fn click(h: &mut Harness, id: &str) {
    h.window
        .simulate_click(bounds(id).unwrap().center(), MouseButton::Left);
    h.draw();
}

fn reveal(h: &mut Harness, id: &'static str) {
    h.update(|app, _, cx| app.flash_setting(id, cx));
    h.draw();
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    h.draw();
}

#[test]
fn settings_passwords_require_confirmation_to_turn_on_only() {
    let mut h = open(true, false, 1200., 900., SectionId::Permissions);
    reveal(&mut h, "perm-agent-passwords");
    let control = "switch-perm-agent-passwords-1";
    click(&mut h, control);
    assert!(bounds("settings-confirm-apply").is_ok());
    assert!(!h.read(|app, _| app.settings.agent_passwords));
    press(&mut h, "escape");
    assert!(!h.read(|app, _| app.settings.agent_passwords));
    click(&mut h, control);
    click(&mut h, "settings-confirm-apply");
    assert!(h.read(|app, _| app.settings.agent_passwords));
    click(&mut h, control);
    assert!(bounds("settings-confirm-apply").is_err());
    assert!(!h.read(|app, _| app.settings.agent_passwords));
}

#[test]
fn settings_agent_checks_do_not_change_desktop_or_extension_updates() {
    let mut h = open(false, true, 1200., 900., SectionId::Updates);
    reveal(&mut h, "updates-check-agents");
    let before = h.read(|app, _| (app.settings.release, app.settings.auto_update_extensions));
    assert!(h.read(|app, _| app.settings.check_agents));
    click(&mut h, "switch-sw-updates-check-agents");
    assert!(!h.read(|app, _| app.settings.check_agents));
    assert_eq!(
        h.read(|app, _| (app.settings.release, app.settings.auto_update_extensions)),
        before
    );
}

#[test]
fn settings_number_field_accepts_presets_custom_values_and_unlimited() {
    fn cap(h: &Harness) -> serde_json::Value {
        h.read(|app, _| json!(app.settings.bot_policy)["maxConcurrent"].clone())
    }
    for (zh, dark, width, height) in CASES {
        let mut h = open(zh, dark, width, height, SectionId::Bots);
        reveal(&mut h, "bots-autonomy");
        assert_eq!(cap(&h), json!(null));
        click(&mut h, "bots-max-concurrent-open");
        assert!(bounds("bots-max-concurrent-preset-0").is_ok());
        click(&mut h, "bots-max-concurrent-preset-2");
        assert_eq!(cap(&h), json!(2));
        assert_eq!(h.read(|app, _| app.settings.open_menu), None);
        click(&mut h, "bots-max-concurrent-input");
        press(&mut h, "ctrl-a");
        h.window.simulate_input("51");
        h.draw();
        press(&mut h, "enter");
        assert_eq!(cap(&h), json!(2));
        assert!(bounds("bots-max-concurrent-invalid").is_ok());
        click(&mut h, "bots-max-concurrent-input");
        press(&mut h, "ctrl-a");
        h.window.simulate_input("17");
        h.draw();
        press(&mut h, "enter");
        assert_eq!(cap(&h), json!(17));
        assert!(bounds("bots-max-concurrent-invalid").is_err());
        click(&mut h, "bots-max-concurrent-input");
        press(&mut h, "down");
        press(&mut h, "escape");
        assert_eq!(h.read(|app, _| app.settings.open_menu), None);
        assert_eq!(cap(&h), json!(17));
        press(&mut h, "down");
        press(&mut h, "home");
        press(&mut h, "enter");
        assert_eq!(cap(&h), json!(null));
    }
}
