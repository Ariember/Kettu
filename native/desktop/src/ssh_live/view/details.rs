//! Display-only details from the vault snapshot. Local filenames, key material and
//! connection errors stay on the host. Only public host fingerprints can be copied.
use super::{SshAgentProvider, SshAuthType, SshCredential, SshServer, SshSignIn};
use crate::{
    Workbench,
    settings::controls::{PillTone, secondary_btn, status_pill},
    ui::{Theme, col, row},
};
use gpui::{ClipboardItem, Context, Div, div, prelude::*, px};
use time::OffsetDateTime;

pub(super) fn address(server: &SshServer) -> String {
    let mut text = format!("{}@{}", server.username, server.host);
    if server.port != 22 {
        text.push_str(&format!(":{}", server.port));
    }
    text
}

fn short_algorithm(value: &str) -> String {
    let key = value.to_lowercase();
    for (tag, label) in [
        ("ed25519", "ED25519"),
        ("ecdsa", "ECDSA"),
        ("rsa", "RSA"),
        ("dss", "DSA"),
        ("dsa", "DSA"),
    ] {
        if key.contains(tag) {
            return label.to_owned();
        }
    }
    key.strip_prefix("ssh-")
        .unwrap_or(&key)
        .to_uppercase()
        .chars()
        .take(12)
        .collect()
}

fn checked_ago(t: Theme, timestamp: i64, now: i64) -> Option<String> {
    if timestamp <= 0 {
        return None;
    }
    let seconds = now.saturating_sub(timestamp).max(0) / 1_000;
    let (key, count) = match seconds {
        0..45 => return Some(t.setting("sshServers.time.justNow").to_owned()),
        45..3600 => ("sshServers.time.minutesAgo", seconds / 60),
        3600..86400 => ("sshServers.time.hoursAgo", seconds / 3600),
        86400..172800 if !t.zh => ("sshServers.time.daysAgo_one", 1),
        _ => ("sshServers.time.daysAgo_other", seconds / 86400),
    };
    Some(t.setting(key).replace("{{count}}", &count.to_string()))
}

pub(super) fn subtitle(t: Theme, server: &SshServer) -> String {
    let mut parts = vec![address(server)];
    if let Some(os) = server
        .remote_os_label
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(match server.remote_os.as_deref() {
            Some("linux") => Some("Linux"),
            Some("darwin") => Some("macOS"),
            Some("windows") => Some("Windows"),
            _ => None,
        })
    {
        parts.push(os.to_owned());
    }
    if let Some(ago) = server.checked_at.and_then(|timestamp| {
        checked_ago(
            t,
            timestamp,
            (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
        )
    }) {
        parts.push(
            t.setting("sshServers.edit.checkedAgo")
                .replace("{{ago}}", &ago),
        );
    }
    if let Some(ms) = server.latency_ms.filter(|&ms| ms > 0) {
        parts.push(format!("{ms} ms"));
    }
    parts.join(" · ")
}

fn trust_hint(t: Theme, server: &SshServer) -> String {
    match server.trusted_key.as_ref().map(|key| key.source.as_str()) {
        Some("user_known_hosts") => t
            .setting("sshServers.edit.trustedInKnownHosts")
            .replace("{{path}}", "known_hosts"),
        Some("kettu_known_hosts") => t
            .setting("sshServers.edit.trustedInKettuKnownHosts")
            .to_owned(),
        Some("vault") => t.setting("sshServers.edit.trustedInKettu").to_owned(),
        _ if server.has_host_key => t
            .tr("Fingerprint unavailable.", "无法显示指纹。")
            .to_owned(),
        _ => t.setting("sshServers.edit.hostKeyUnchecked").to_owned(),
    }
}

pub(super) fn host_key(
    t: Theme,
    server: &SshServer,
    font: &'static str,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut line = col().gap(px(5.)).child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-ink"))
            .child(t.setting("sshServers.edit.hostKey")),
    );
    if let Some(key) = server.trusted_key.as_ref() {
        let value = key.fingerprint.clone();
        line = line.child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(status_pill(
                    t,
                    PillTone::Neutral,
                    &short_algorithm(&key.algorithm),
                ))
                .child(
                    div()
                        .font_family(font)
                        .text_color(t.c("shell-ink"))
                        .text_size(px(t.ui - 1.5))
                        .child(value.clone()),
                )
                .child(secondary_btn(
                    t,
                    "ssh-copy-trusted-fingerprint",
                    t.setting("sshServers.actions.copy"),
                    Some("Copy01Icon"),
                    cx,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                        this.notice(t.tr("Fingerprint copied.", "已复制指纹。"), cx);
                    },
                )),
        );
    }
    line.child(
        div()
            .text_size(px(t.ui - 1.5))
            .text_color(t.c("shell-muted"))
            .child(trust_hint(t, server)),
    )
}

pub(super) fn auth_summary(
    t: Theme,
    server: &SshServer,
    credentials: &[SshCredential],
) -> Option<String> {
    if server.sign_in == SshSignIn::SshConfig {
        return None;
    }
    let id = server.credential_id.as_ref()?;
    let cred = credentials.iter().find(|cred| &cred.id == id)?;
    let kind = match cred.auth_type {
        SshAuthType::ManagedPassword => "sshServers.signIn.shortPassword",
        SshAuthType::SshAgent => "sshServers.signIn.shortAgent",
        _ => "sshServers.signIn.shortKey",
    };
    Some(format!("{} · {}", t.setting(kind), cred.name))
}

pub(super) fn credential_badge(t: Theme, cred: &SshCredential, encrypted: bool) -> &'static str {
    match cred.auth_type {
        SshAuthType::SshAgent => t.setting(match cred.agent_provider {
            Some(SshAgentProvider::OnePassword) => "sshServers.credentials.badgeAgent1Password",
            Some(SshAgentProvider::Custom) => "sshServers.credentials.badgeAgentCustom",
            _ => "sshServers.credentials.badgeAgentSystem",
        }),
        SshAuthType::KeyFile => t.setting("sshServers.credentials.badgeLocalFile"),
        _ if encrypted => t.setting("sshServers.credentials.badgeKeychain"),
        _ => t.tr("Unavailable", "不可用"),
    }
}

pub(super) fn used_by(t: Theme, count: usize) -> String {
    t.setting(if count == 1 && !t.zh {
        "sshServers.credentials.usedBy_one"
    } else {
        "sshServers.credentials.usedBy_other"
    })
    .replace("{{count}}", &count.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn detail_shows_only_the_saved_public_key_and_matching_os() {
        let mut entry:SshServer=serde_json::from_value(json!({
            "id":"s", "alias":"console","username":"user","host":"example.test","port":22,
            "signIn":"ssh_config","remoteOs":"linux","hasHostKey":true,
            "trustedKey":{"source":"user_known_hosts","algorithm":"ssh-ed25519","fingerprint":"public"},
        })).unwrap();
        assert_eq!(subtitle(theme(true), &entry), "user@example.test · Linux");
        assert_eq!(trust_hint(theme(true), &entry), "已在 known_hosts 中信任。");
        entry.port = 2222;
        assert_eq!(address(&entry), "user@example.test:2222");
        assert_eq!(short_algorithm("ssh-ed25519"), "ED25519");
        assert_eq!(short_algorithm("ecdsa-sha2-nistp256"), "ECDSA");
        assert_eq!(short_algorithm("rsa-sha2-512"), "RSA");
    }

    #[test]
    fn server_age_and_usage_follow_the_locale() {
        assert_eq!(checked_ago(theme(true), 0, 1), None);
        assert_eq!(checked_ago(theme(true), 10, 1).as_deref(), Some("刚刚"));
        assert_eq!(
            checked_ago(theme(true), 10, 120_010).as_deref(),
            Some("2 分钟前")
        );
        assert_eq!(
            checked_ago(theme(false), 10, 86_400_010).as_deref(),
            Some("1 day ago")
        );
        assert_eq!(used_by(theme(true), 2), "已用于 2 台服务器");
    }
}
