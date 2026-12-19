//! Exercise the computer selector without connecting to a real machine.
use super::{SectionId, Workbench, frame, wait_for};
use crate::visual_tests::{
    controls::{bounds, hit, settings_query},
    input::{check, key},
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default, Clone)]
pub(super) struct Fixture {
    disabled: Arc<AtomicBool>,
    revoked: Arc<AtomicBool>,
}

impl Fixture {
    pub(super) fn respond(&self, data: &Value) -> Value {
        let host = "00000000000000000000000000000001";
        assert_eq!(data["hostId"], host);
        let mut confirmation = false;
        let fields = match data["section"].as_str().unwrap() {
            "remote" => json!([
                {"key":"remote.remote","value":true},
                {"key":"remote.host-name","display":"Studio Mac"},
                {"key":"remote.inbox-min-free","value":536870912}
            ]),
            "agents" => {
                if let Some(mut edit) = data.get("edit").cloned() {
                    let confirm = edit.as_object_mut().unwrap().remove("confirmedRunning");
                    assert_eq!(
                        edit,
                        json!({"generation":4,"key":"agents.agents","item":"codex","before":true,"value":false})
                    );
                    if let Some(n) = confirm {
                        assert_eq!(n, 1);
                        assert!(!self.disabled.swap(true, Ordering::AcqRel));
                    } else {
                        confirmation = true;
                    }
                }
                json!([
                    {"key":"agents.agents","label":"Claude Code","item":"claude-code","value":true,"editable":true},
                    {"key":"agents.agents","label":"Studio Codex","item":"codex","value":!self.disabled.load(Ordering::Acquire),"editable":true},
                    {"key":"general.default-agent","value":null,"editable":true,"choices":[{"value":null,"label":"Ask"},{"value":"claude-code","label":"Claude Code"}]},
                    {"key":"general.prompt-suggestions","value":false,"editable":true}
                ])
            }
            "permissions" => {
                if let Some(edit) = data.get("edit") {
                    assert_eq!(
                        edit,
                        &json!({"generation":4,"key":"computer-use.allowed-apps","item":"opaque-app-id","before":true,"value":false})
                    );
                    assert!(!self.revoked.swap(true, Ordering::AcqRel));
                }
                if self.revoked.load(Ordering::Acquire) {
                    json!([{"key":"computer-use.allowed-apps","value":false}])
                } else {
                    json!([{"key":"computer-use.allowed-apps","item":"opaque-app-id","label":"TextEdit","display":"com.apple.TextEdit","value":true,"editable":true}])
                }
            }
            section => panic!("Unexpected selected host section {section}"),
        };
        let mut reply =
            json!({"hostId":host,"generation":4,"section":data["section"],"fields":fields});
        if confirmation {
            reply["confirmDisable"] = json!({"item":"codex","running":1});
        }
        reply
    }
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    fixture: &Fixture,
) -> Result<()> {
    hit("btn-settings-host-picker", cx).await?;
    frame(path, "remote-computer-menu", cx).await?;
    hit("settings-host-options-2", cx).await?;
    wait_for("selected host settings", view, cx, |app| {
        app.settings.host_scope.is_some() && bounds("scoped-remote-access-0").is_ok()
    })
    .await?;
    frame(path, "remote-scope", cx).await?;
    let navigate = |section, cx: &mut AsyncWindowContext| {
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.settings.open_section(section);
                cx.notify();
            })
        })
    };
    navigate(SectionId::Agents, cx)?;
    wait_for("selected host agents", view, cx, |_| {
        bounds("scoped-agents-list-1").is_ok()
    })
    .await?;
    settings_query("studio codex", view, cx).await?;
    frame(path, "remote-agent-search", cx).await?;
    hit("setting-result-agents-list", cx).await?;
    check(
        view,
        cx,
        "remote result scrolls to that agent in the selected computer",
        |app, _| {
            app.settings.host_scope.is_some()
                && app.settings.search_query().is_empty()
                && app.settings.subpage.is_none()
                && app.settings.row_state().flashed_item == Some("codex")
        },
    )?;
    frame(path, "remote-agent-selected", cx).await?;
    hit("scoped-agents-list-1", cx).await?;
    wait_for("remote agent disable confirmation", view, cx, |_| {
        bounds("settings-confirm-apply").is_ok()
    })
    .await?;
    frame(path, "remote-agent-confirm", cx).await?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape keeps the remote agent enabled",
        |app, _| {
            app.settings.host_scope.is_some()
                && !fixture.disabled.load(Ordering::Acquire)
                && bounds("settings-confirm-apply").is_err()
        },
    )?;
    hit("scoped-agents-list-1", cx).await?;
    wait_for("repeated disable confirmation", view, cx, |_| {
        bounds("settings-confirm-apply").is_ok()
    })
    .await?;
    hit("settings-confirm-apply", cx).await?;
    wait_for("remote disable saved", view, cx, |_| {
        fixture.disabled.load(Ordering::Acquire) && bounds("settings-confirm-apply").is_err()
    })
    .await?;
    frame(path, "remote-agent-disabled", cx).await?;
    navigate(SectionId::Permissions, cx)?;
    wait_for("remote application allowlist", view, cx, |_| {
        bounds("scoped-perm-cua-apps-0").is_ok()
    })
    .await?;
    frame(path, "remote-app-permission", cx).await?;
    hit("scoped-perm-cua-apps-0", cx).await?;
    wait_for("remote application permission removed", view, cx, |_| {
        fixture.revoked.load(Ordering::Acquire)
    })
    .await?;
    frame(path, "remote-app-removed", cx).await?;
    navigate(SectionId::Remote, cx)?;
    wait_for("remote computer picker", view, cx, |_| {
        bounds("scoped-remote-access-0").is_ok()
    })
    .await?;
    hit("btn-settings-host-picker", cx).await?;
    hit("settings-host-options-0", cx).await?;
    check(
        view,
        cx,
        "return to local remote access without opening a local editor",
        |app, _| {
            app.settings.host_scope.is_none()
                && app.settings.section == SectionId::Remote
                && app.settings.subpage.is_none()
        },
    )
}
