//! The vault accepts bare hosts. The separate SSH deployment form also accepts SSH URIs.
use super::{ServerDraft, ServerFormMode, Snapshot, SshServer};
use std::net::Ipv6Addr;

pub(super) fn has_scheme(raw: &str) -> bool {
    raw.trim().split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
    })
}

fn host_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

pub(super) fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('-') {
        return false;
    }
    if !host.contains(':') {
        return host.bytes().all(host_char);
    }
    let addr = if let Some((addr, zone)) = host.split_once('%') {
        if zone.len() > 64
            || !zone.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !zone.bytes().all(host_char)
        {
            return false;
        }
        addr
    } else {
        host
    };
    addr.parse::<Ipv6Addr>().is_ok()
}

pub(super) fn parse_port(raw: &str) -> Option<u16> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u16>().ok().filter(|p| *p != 0)
}

// The host applies the Unicode category and default-ignorable checks before probing or saving.
pub(super) fn valid_label(value: &str, group: bool) -> bool {
    use unicode_script::{Script, UnicodeScript as _};
    (group || (!value.is_empty() && !value.starts_with('-')))
        && value.chars().count() <= if group { 48 } else { 64 }
        && value.chars().enumerate().all(|(i, c)| {
            !matches!(c, '\u{034f}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}' | '\u{200b}'..='\u{200f}')
                && (c.is_alphanumeric()
                    || matches!(c, '.' | '_' | '-')
                    || (i > 0 && c.script() == Script::Inherited))
        })
}

/// Only return a replacement when a pasted or completed value actually changes the form.
pub(super) fn split_address(raw: &str) -> Option<(Option<String>, String, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_scheme(trimmed) || trimmed.contains(['\r', '\n']) {
        return None;
    }
    let mut target = trimmed;
    let mut flag_port = None;
    let mut words = trimmed.split_whitespace();
    if let Some(cmd) = words.next()
        && cmd.eq_ignore_ascii_case("ssh")
        && cmd != trimmed
    {
        let mut found = None;
        while let Some(word) = words.next() {
            if word == "-p" {
                flag_port = Some(parse_port(words.next()?)?);
            } else if !word.starts_with('-') && found.replace(word).is_some() {
                return None;
            }
        }
        target = found?;
    }
    let (username, rest) = match target.rsplit_once('@') {
        Some((user, host)) if valid_label(user, false) => (Some(user.to_owned()), host),
        Some(_) => return None,
        None => (None, target),
    };
    let (host, port) = if let Some(open) = rest.strip_prefix('[') {
        let (host, suffix) = open.split_once(']')?;
        if !host.contains(':') {
            return None;
        }
        let port = if suffix.is_empty() {
            None
        } else {
            Some(parse_port(suffix.strip_prefix(':')?)?)
        };
        (host, port)
    } else if rest.matches(':').count() == 1 {
        let (host, port) = rest.split_once(':')?;
        (host, Some(parse_port(port)?))
    } else {
        (rest, None)
    };
    if !valid_host(host)
        || (flag_port.is_some() && port.is_some() && flag_port != port)
        || host == trimmed
    {
        return None;
    }
    Some((username, host.to_owned(), port.or(flag_port)))
}

impl ServerDraft {
    pub(super) fn editing_id(&self) -> Option<&str> {
        match &self.mode {
            ServerFormMode::Add => None,
            ServerFormMode::Edit(id) => Some(id),
        }
    }

    pub(super) fn duplicate<'a>(
        &self,
        snap: &'a Snapshot,
        host: &str,
        port: u16,
        user: &str,
    ) -> Option<&'a SshServer> {
        snap.servers.iter().find(|s| {
            !self.from_config
                && self.editing_id() != Some(s.id.as_str())
                && s.host.eq_ignore_ascii_case(host)
                && s.port == port
                && s.username == user
        })
    }

    pub(super) fn name_conflict<'a>(
        &self,
        snap: &'a Snapshot,
        name: &str,
    ) -> Option<&'a SshServer> {
        let current = snap
            .servers
            .iter()
            .find(|s| Some(s.id.as_str()) == self.editing_id());
        let current_name = current.and_then(|s| s.name.as_deref()).unwrap_or_default();
        let normalize = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(40)
                .collect::<String>()
        };
        if normalize(name) == normalize(current_name) {
            return None;
        }
        let name = if name.trim().is_empty() {
            current?.alias.to_lowercase()
        } else {
            normalize(name).trim_end().to_lowercase()
        };
        snap.servers.iter().find(|s| {
            self.editing_id() != Some(s.id.as_str())
                && (s.alias.to_lowercase() == name || s.display_name().to_lowercase() == name)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_address_normalizes_ipv6_and_ssh_commands_without_accepting_urls() {
        assert_eq!(split_address("[::1]"), Some((None, "::1".into(), None)));
        assert_eq!(
            split_address("ssh -p 2022 开发@[fe80::1%eth0]"),
            Some((Some("开发".into()), "fe80::1%eth0".into(), Some(2022)))
        );
        assert_eq!(
            split_address("ssh dev@demo -p 22"),
            Some((Some("dev".into()), "demo".into(), Some(22)))
        );
        assert!(has_scheme(" SSH://host"));
        for bad in [
            "ssh://dev@host:22",
            "https://site",
            "[name]:22",
            "x:y:z",
            "user@a:b:c",
            "ssh x:21 -p 22",
            "ssh -p +22 host",
            "-u@host",
            "root@[::1%bad zone]",
            "dev@host:65536",
        ] {
            assert_eq!(split_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn vault_host_port_and_names_use_the_same_rules_for_add_edit_and_probe() {
        for host in ["example.net", "lab_1", "fe80::1%12", "::ffff:192.0.2.1"] {
            assert!(valid_host(host), "{host}");
        }
        for host in [
            "a:b:c", "host:22", "[::1]", "fe80::1%", "::1%_", "::1%a%b", "-opt", "x/",
        ] {
            assert!(!valid_host(host), "{host}");
        }
        assert!(valid_label("部署", false));
        assert!(valid_label("测试组", true));
        assert!(!valid_label("x\u{200b}y", false));
        assert!(!valid_label("user;id", false));
        assert_eq!(parse_port("+22"), None);
    }
}
