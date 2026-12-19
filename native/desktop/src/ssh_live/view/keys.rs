//! Display the observed key of one saved endpoint. The user compares the
//! fingerprint before the local vault can record or replace it.
use gpui::{
    ClipboardItem, Context, Div, FontWeight, PromptButton, PromptLevel, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::{
    Workbench,
    actions::Overlay,
    settings::{
        SectionId, SubPage,
        controls::{ghost_btn, secondary_btn},
    },
    ssh_live::{KeyReview, Snapshot, SshServer},
    ui::{Theme, col, row},
};

fn reviewed_payload(snapshot: &Snapshot, server: &SshServer, revision: u64) -> Option<Value> {
    let review = server.key_review.as_ref()?;
    if snapshot.revision != revision || !snapshot.servers.iter().any(|s| s == server) {
        return None;
    }
    Some(
        json!({"action":"trustKey","serverId":server.id,"algorithm":review.algorithm,
        "fingerprint":review.fingerprint,"expected":review.expected,
        "expectedRevision":revision,"confirmed":true}),
    )
}

fn pair(t: Theme, review: &KeyReview) -> String {
    let received = format!(
        "{} · {} {}",
        t.setting("sshServers.fingerprint.received"),
        review.algorithm,
        review.fingerprint
    );
    match &review.expected {
        Some(expected) => format!(
            "{} · {expected}\n{received}",
            t.setting("sshServers.fingerprint.expected")
        ),
        None => received,
    }
}

impl Workbench {
    fn confirm_ssh_key(
        &mut self,
        server: &SshServer,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_ssh.busy() || !self.local_ssh_available() {
            return;
        }
        let Some(review) = &server.key_review else {
            return;
        };
        let t = self.theme;
        let replacing = review.expected.is_some();
        let heading = if replacing {
            t.setting("sshServers.fix.changedTitle")
        } else {
            t.setting("sshServers.fingerprint.title")
        };
        let message = if replacing {
            t.setting("sshServers.fingerprint.mismatchHint")
        } else {
            t.setting("sshServers.fingerprint.description")
        };
        let user_action = if replacing {
            t.setting("sshServers.fix.trustNewKey")
        } else {
            t.setting("sshServers.fix.trust")
        };
        let details = format!(
            "{} · {}@{}:{}\n\n{}\n\n{message}",
            server.alias,
            server.username,
            server.host,
            server.port,
            pair(t, review)
        );
        let prompt = window.prompt(
            PromptLevel::Warning,
            heading,
            Some(&details),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(user_action),
            ],
            cx,
        );
        let server = server.clone();
        let page = self.settings.scroll_epoch;
        cx.spawn(async move |this, cx| {
            if !matches!(prompt.await, Ok(1)) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.overlay != Some(Overlay::Settings)
                    || this.settings.section != SectionId::Devtools
                    || this.settings.subpage != Some(SubPage::SshServers)
                    || this.settings.scroll_epoch != page
                    || this.live_ssh.busy()
                    || !this.local_ssh_available()
                {
                    return;
                }
                let payload = this
                    .live_ssh
                    .snapshot
                    .as_ref()
                    .and_then(|s| reviewed_payload(s, &server, revision));
                if let Some(payload) = payload {
                    this.dispatch_ssh_mutation(payload, cx);
                } else {
                    this.live_ssh.notice = Some((false, "conflict".into()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn ssh_key_review(
        &self,
        index: usize,
        server: &SshServer,
        revision: u64,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let review = server.key_review.as_ref()?;
        if self.live_ssh.dismissed_keys.contains(&server.id) {
            return None;
        }
        let t = self.theme;
        let replacing = review.expected.is_some();
        let title = if replacing {
            t.setting("sshServers.fix.changedTitle").to_owned()
        } else {
            t.setting("sshServers.fix.newKeyDesc")
                .replace("{{alias}}", &server.alias)
                .replace("<code>", "")
                .replace("</code>", "")
        };
        let action = if replacing {
            t.setting("sshServers.fix.trustNewKey")
        } else {
            t.setting("sshServers.fix.trust")
        };
        let display = pair(t, review);
        let saved = server.clone();
        let id = server.id.clone();
        let mut buttons = row().gap(px(8.)).flex_wrap().child(secondary_btn(
            t,
            ("ssh-trust-key", index),
            action,
            None,
            cx,
            move |this, window, cx| this.confirm_ssh_key(&saved, revision, window, cx),
        ));
        if replacing {
            let value = display.clone();
            buttons = buttons.child(secondary_btn(
                t,
                ("ssh-copy-both", index),
                t.setting("sshServers.fix.copyBoth"),
                Some("Copy01Icon"),
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                    this.notice(this.theme.setting("sshServers.toast.copiedBoth"), cx);
                },
            ));
        } else {
            buttons = buttons.child(ghost_btn(
                t,
                ("ssh-dismiss-key", index),
                t.setting("sshServers.fix.notNow"),
                cx,
                move |this, _, cx| {
                    this.live_ssh.dismissed_keys.insert(id.clone());
                    cx.notify();
                },
            ));
        }
        let mut panel = col()
            .p(px(12.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("settings-warn-bg"))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-ink"))
            .child(div().font_weight(FontWeight::MEDIUM).child(title));
        if replacing {
            panel = panel.child(t.setting("sshServers.fingerprint.mismatchHint"));
        }
        let wrapped = display
            .replace("SHA256:", "SHA256:\u{200b}")
            .chars()
            .enumerate()
            .fold(String::new(), |mut s, (i, ch)| {
                if i > 0 && i % 20 == 0 {
                    s.push('\u{200b}');
                }
                s.push(ch);
                s
            });
        Some(
            panel
                .child(div().font_family("JetBrains Mono").child(wrapped))
                .child(buttons),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_is_bound_to_the_reviewed_fingerprint_endpoint_and_revision() {
        let server:SshServer=serde_json::from_value(json!({"id":"one","alias":"test","host":"test.example","port":22,"username":"u",
            "signIn":"credential","keyReview":{"algorithm":"ssh-ed25519","fingerprint":"new","expected":"old"}})).unwrap();
        let mut snapshot = Snapshot {
            revision: 5,
            servers: vec![server.clone()],
            ..Snapshot::default()
        };
        let data = reviewed_payload(&snapshot, &server, 5).unwrap();
        assert_eq!(data["expected"], "old");
        assert_eq!(data["fingerprint"], "new");
        assert!(data.get("publicKeyBase64").is_none());
        assert!(data.get("host").is_none());
        assert!(reviewed_payload(&snapshot, &server, 6).is_none());
        snapshot.servers[0].port = 2222;
        assert!(reviewed_payload(&snapshot, &server, 5).is_none());
        snapshot.servers[0].port = 22;
        snapshot.servers[0].key_review = None;
        assert!(reviewed_payload(&snapshot, &server, 5).is_none());
    }
}
