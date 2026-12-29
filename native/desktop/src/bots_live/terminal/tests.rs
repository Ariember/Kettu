use super::*;
use crate::terminal_live::Tab;
use serde_json::json;

fn panel() -> Panel {
    let mut panel = Panel::default();
    panel.loaded = true;
    for id in [1, 2] {
        panel.tabs.push(Tab {
            id,
            info: serde_json::from_value(json!({
                "terminal": format!("pty-{id}"),
                "name": "sh",
                "cols": 80,
                "rows": 24,
                "busy": false,
                "exitCode": null,
                "waitingPassword": id == 2
            }))
            .unwrap(),
            screen: Default::default(),
            focus: None,
            input: None,
            sign_in_status: None,
        });
    }
    panel
}

#[test]
fn bot_terminal_reveals_password_once_and_respects_manual_hide() {
    let mut state = BotTerminal::default();
    let mut panel = panel();
    state.watch(Some(7));
    state.sync(&mut panel, true);
    assert!(state.open);
    assert_eq!(panel.focused(), Some(2));
    state.toggle(&mut panel);
    state.sync(&mut panel, true);
    assert!(!state.open);
    assert!(state.activity);
    state.toggle(&mut panel);
    assert_eq!(panel.focused(), Some(2));
    assert!(!state.activity);
    state.toggle(&mut panel);
    panel.tabs[1].info.waiting_password = false;
    state.sync(&mut panel, false);
    panel.tabs[1].info.waiting_password = true;
    state.sync(&mut panel, false);
    assert!(state.open);
}

#[test]
fn bot_terminal_drops_state_on_switch_revocation_and_last_tab_close() {
    let mut state = BotTerminal::default();
    let mut panel = panel();
    state.watch(Some(1));
    state.sync(&mut panel, true);
    assert!(state.open);
    state.watch(Some(2));
    assert!(!state.open);
    assert_eq!(state.password, None);
    panel.tabs[1].info.exit_code = Some(0);
    state.sync(&mut panel, true);
    assert!(!state.open);
    assert!(state.activity);
    state.toggle(&mut panel);
    assert_eq!(panel.focused(), Some(1));
    panel.restricted = true;
    state.sync(&mut panel, false);
    assert!(!state.open);
    assert!(!state.activity);
    panel.restricted = false;
    state.toggle(&mut panel);
    panel.tabs.clear();
    state.sync(&mut panel, true);
    assert!(!state.open);
    assert!(!state.activity);
}
