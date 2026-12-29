use super::super::{FormError, MAX_SSH_TARGET_CHARS};

fn port(value: &str) -> Result<u16, FormError> {
    if !value.bytes().all(|c| c.is_ascii_digit()) {
        return Err(FormError::InvalidSshPort);
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|n| *n != 0)
        .ok_or(FormError::InvalidSshPort)
}

// OpenSSH accepts brackets inside a URI but needs the bare IPv6 address and -p otherwise.
// Keep this split aligned with normalizeSshAddressTarget in @shared/remote/hosts.
pub(in crate::hosts_live) fn normalize(
    raw: &str,
    explicit: &str,
) -> Result<(String, Option<u16>), FormError> {
    let target = raw.trim();
    if target.is_empty() {
        return Err(FormError::MissingSshTarget);
    }
    if target.encode_utf16().count() > MAX_SSH_TARGET_CHARS
        || target.starts_with('-')
        || target.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(FormError::InvalidSshTarget);
    }
    let uri = target
        .get(..6)
        .is_some_and(|value| value.eq_ignore_ascii_case("ssh://"));
    let address = if uri {
        target[6..].strip_suffix('/').unwrap_or(&target[6..])
    } else {
        target
    };
    let (prefix, host) = address
        .rfind('@')
        .map_or(("", address), |i| address.split_at(i + 1));
    if host.is_empty()
        || prefix == "@"
        || prefix.contains(':')
        || (uri && address.contains(['/', '?', '#']))
    {
        return Err(FormError::InvalidSshTarget);
    }
    let mut normalized = target.to_owned();
    let mut embedded = None;
    if let Some(bracketed) = host.strip_prefix('[') {
        let Some((inner, tail)) = bracketed.split_once(']') else {
            return Err(FormError::InvalidSshTarget);
        };
        if inner.is_empty()
            || inner.contains('[')
            || (!uri && (!inner.contains(':') || inner.contains(['/', '?', '#'])))
        {
            return Err(FormError::InvalidSshTarget);
        }
        if !tail.is_empty() {
            let value = tail.strip_prefix(':').ok_or(FormError::InvalidSshTarget)?;
            if value.contains(':') {
                return Err(FormError::InvalidSshTarget);
            }
            let number = port(value)?;
            if !uri {
                embedded = Some(number);
            }
        }
        if !uri {
            normalized = format!("{prefix}{inner}");
        }
    } else if host.contains(['[', ']'])
        || host.starts_with('/')
        || (host.starts_with(':') && (uri || !host.starts_with("::")))
    {
        return Err(FormError::InvalidSshTarget);
    } else if uri && let Some((_, value)) = host.split_once(':') {
        if value.contains(':') {
            return Err(FormError::InvalidSshTarget);
        }
        port(value)?;
    }
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        if embedded.is_some() {
            return Err(FormError::InvalidSshPort);
        }
        embedded = Some(port(explicit)?);
    }
    Ok((normalized, embedded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_bare_ipv6_but_keeps_uri_intact() {
        assert_eq!(
            normalize("lin@[2001:db8::2]:2222", ""),
            Ok(("lin@2001:db8::2".into(), Some(2222)))
        );
        assert_eq!(normalize("[::1]", "22"), Ok(("::1".into(), Some(22))));
        assert_eq!(normalize("::1", ""), Ok(("::1".into(), None)));
        let uri = "SSH://lin@[2001:db8::2]:2222/";
        assert_eq!(normalize(uri, ""), Ok((uri.into(), None)));
        assert_eq!(
            normalize("a@b@machine", ""),
            Ok(("a@b@machine".into(), None))
        );
    }

    #[test]
    fn invalid_address_and_duplicate_port_never_reach_confirmation() {
        for value in [
            "@box",
            "lin@",
            "[box]",
            "[::1",
            ":22",
            "ssh://",
            "ssh://user:pass@box",
            "ssh://box/path",
            "ssh://box?q",
            "ssh://::1",
        ] {
            assert_eq!(
                normalize(value, ""),
                Err(FormError::InvalidSshTarget),
                "{value}"
            );
        }
        for value in ["[::1]:", "lin@[::1]:0", "ssh://box:abc", "ssh://host:65536"] {
            assert_eq!(normalize(value, ""), Err(FormError::InvalidSshPort));
        }
        assert_eq!(
            normalize("lin@[::1]:22", "22"),
            Err(FormError::InvalidSshPort)
        );
    }
}
