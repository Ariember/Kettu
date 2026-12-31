pub mod control;
pub mod proxy;
pub mod server;
pub mod translate;

use std::io;
use std::net::IpAddr;

pub const BRIDGE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn is_loopback_listen_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn is_addr_in_use(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::AddrInUse {
        return true;
    }
    is_addr_in_use_message(&err.to_string())
}

pub fn is_addr_in_use_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("address already in use")
        || lower.contains("only one usage of each socket address")
}

pub fn is_bind_permission_denied(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    is_bind_permission_denied_message(&err.to_string())
}

pub fn is_bind_permission_denied_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("permission denied")
        || lower.contains("access a socket in a way forbidden by its access permissions")
}
