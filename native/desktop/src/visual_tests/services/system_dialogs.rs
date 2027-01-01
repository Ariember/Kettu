//! The desktop dialogs must remain local. Fixture responses are deliberately
//! strict so a new upload, screenshot or session attachment cannot slip in.
use super::{frame, wait_for};
use crate::{
    Workbench,
    actions::Overlay,
    settings::SectionId,
    visual_tests::{
        controls::{bounds, hit},
        input::{check, key},
    },
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

pub(super) fn permissions() -> Value {
    json!({
        "driver":false, "driverInvalid":false, "sessionType":null, "enabled":false,
        "allowRemoteAgentAutomation":false, "pauseOnUse":true,
        "stopShortcut":"CommandOrControl+Shift+Escape", "agentPasswords":false,
        "documentProjectFiles":false, "artifactsBuiltinMcp":true,
        "allowedApps":[{"id":"com.example.reader","name":"Fixture Reader"}]
    })
}

pub(super) fn projects() -> Value {
    json!({"action":"projectConsents","revision":1,"items":[{
        "id":"pc_0123456789abcdef","name":"Orbit","folderHint":"workspace/Orbit",
        "status":"skipped","all":false,"allowedCount":0,"skippedCount":1,
        "harnesses":["codex"],"hasMcp":false
    }]})
}

pub(super) fn release_notes(data: &Value) -> Value {
    assert_eq!(*data, json!({"action":"releaseNotes","refresh":false}));
    let version = env!("KETTU_APP_VERSION").trim_start_matches(['v', 'V']);
    json!({
        "version":version,
        "development":version=="0.0.0",
        "highlight":{"title":"Desktop settings","line":"What's new in settings"},
        "items":[{
            "category":"added", "area":"Settings", "lead":"Release notes",
            "body":"View release information without leaving the desktop.", "prs":[42]
        }]
    })
}

#[derive(Clone, Default)]
pub(super) struct Developer {
    applied_limit: Arc<AtomicU8>,
}

impl Developer {
    pub(super) fn observe(&self, data: &Value) {
        if let Some(value) = data["patch"]["git"]["autoFixMaxFailures"].as_u64() {
            assert!((1..=20).contains(&value));
            self.applied_limit.store(value as u8, Ordering::SeqCst);
        }
    }

    pub(super) async fn exercise(
        &self,
        path: &Path,
        view: &Entity<Workbench>,
        cx: &mut AsyncWindowContext,
    ) -> Result<()> {
        let initial = cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.flash_setting("devtools-autofix", cx);
                app.settings.autofix_max_failures
            })
        })?;
        crate::visual_tests::wait_for_frame("reveal automatic repair limit", cx).await?;
        hit("developer-autofix-input", cx).await?;
        key("mod-a", cx).await?;
        key("2", cx).await?;
        key("1", cx).await?;
        key("enter", cx).await?;
        frame(path, "developer-invalid-limit", cx).await?;
        bounds("developer-autofix-invalid")?;
        check(view, cx, "invalid limit does not commit", |app, _| {
            app.settings.autofix_max_failures == initial
                && self.applied_limit.load(Ordering::SeqCst) == 0
        })?;
        for limit in [if initial == 20 { 1 } else { 20 }, initial] {
            hit("developer-autofix-input", cx).await?;
            key("mod-a", cx).await?;
            for digit in limit.to_string().chars() {
                key(&digit.to_string(), cx).await?;
            }
            key("enter", cx).await?;
            wait_for(
                "valid automatic repair limit reached the host",
                view,
                cx,
                |app| {
                    self.applied_limit.load(Ordering::SeqCst) == limit
                        && app.settings.autofix_max_failures == limit
                },
            )
            .await?;
        }
        check(
            view,
            cx,
            "valid limit clears its validation message",
            |_, _| bounds("developer-autofix-invalid").is_err(),
        )
    }
}

#[derive(Clone, Default)]
pub(super) struct Logs;

impl Logs {
    pub(super) fn respond(&self, data: &Value) -> Value {
        let logs = if cfg!(windows) {
            r"C:\KettuFixture\logs"
        } else {
            "/kettu-fixture/logs"
        };
        assert_eq!(*data, json!({"action":"diagnostics","command":"status"}));
        json!({"folder":logs,"verboseUntil":0})
    }

    pub(super) async fn exercise(
        &self,
        view: &Entity<Workbench>,
        cx: &mut AsyncWindowContext,
    ) -> Result<()> {
        wait_for("advanced log status", view, cx, |app| {
            app.live_settings.system.diagnostics.status.is_some()
        })
        .await?;
        check(view, cx, "log status stays on Advanced", |app, _| {
            !app.live_settings.system.diagnostics.failed
                && app.overlay == Some(Overlay::Settings)
                && app.settings.section == SectionId::Advanced
        })
    }
}

pub(super) async fn notes(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    hit("about-whats-new", cx).await?;
    wait_for(
        "installed release notes",
        view,
        cx,
        Workbench::installed_notes_loaded,
    )
    .await?;
    frame(path, "release-notes", cx).await?;
    key("tab", cx).await?;
    key("escape", cx).await?;
    check(view, cx, "Escape returns to About", |app, _| {
        !app.installed_notes_open()
            && app.overlay == Some(Overlay::Settings)
            && app.settings.section == SectionId::About
    })
}