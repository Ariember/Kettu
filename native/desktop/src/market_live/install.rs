//! Unified Smart "+ Add" and "Import from your agents" wizards for Skills, MCP servers,
//! MCP bundles (`.mcpb`), and Workflows.

mod agent_import;
mod wizard;

use gpui::prelude::*;
use gpui::{Context, Div, MouseButton, Stateful, Window, div, px};
use serde_json::Value;

use crate::{Workbench, catalog::widgets::float_shadow, ui::Theme};

#[derive(Clone, Copy, Debug)]
pub(super) struct PendingToken {
    pub(super) id: usize,
    pub(super) token: u32,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) wizard: wizard::WizardState,
    pub(super) agent_import: agent_import::AgentImportState,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.wizard.is_busy() || self.agent_import.is_busy()
    }
}

fn install_dialog(
    t: Theme,
    backdrop: &'static str,
    id: &'static str,
    title: &'static str,
    card: Div,
    dismiss: fn(&mut Workbench, &mut Context<Workbench>),
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let content = card
        .id(id)
        .role(gpui::Role::Dialog)
        .aria_label(title)
        .max_h_full()
        .shadow(float_shadow(t))
        .border_color(t.c("border-default"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation());
    div()
        .id(backdrop)
        .absolute()
        .inset_0()
        .occlude()
        .bg(t.c("scrim"))
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| dismiss(this, cx)))
        .child(crate::ui::motion::enter(
            content,
            "market-add-enter",
            (0., 6.),
            160,
            t,
        ))
}

pub(crate) fn format_bytes_compact(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).round().max(1.0))
    } else {
        format!("{bytes} B")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PastedMarketLink {
    KettuListingId(String),
    KettuHandleSlug { handle: String, slug: String },
    KettuShareCode(String),
    LocalPath(String),
    Github(String),
}

fn strip_matching_quotes(raw: &str) -> &str {
    let s = raw.trim();
    s.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .map_or(s, str::trim)
}

pub(super) fn is_kettu_listing_id(value: &str) -> bool {
    value.len() == 10
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
}

fn is_kettu_marketplace_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    let is_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=32).contains(&bytes.len())
        && is_edge(bytes[0])
        && is_edge(bytes[bytes.len() - 1])
        && bytes.iter().all(|&b| is_edge(b) || b == b'-')
}

fn is_kettu_share_code(value: &str) -> bool {
    (10..=32).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_safe_handle_or_slug(value: &str) -> bool {
    is_kettu_marketplace_name(&value.to_ascii_lowercase())
}

pub(super) fn kettu_shared_address(handle: &str, slug: &str) -> Option<String> {
    let handle = handle.to_ascii_lowercase();
    let slug = slug.to_ascii_lowercase();
    (is_kettu_marketplace_name(&handle) && is_kettu_marketplace_name(&slug))
        .then(|| format!("@{handle}/{slug}"))
}

pub(super) fn kettu_share_code_address(code: &str) -> Option<String> {
    is_kettu_share_code(code).then(|| format!("s/{code}"))
}

fn decode_file_uri_percent(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let byte = ((hi << 4) | lo) as u8;
            if byte == 0 {
                return None;
            }
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(super) fn normalize_pasted_local_path(raw: &str) -> String {
    let stripped = strip_matching_quotes(raw);
    let rest = if let Some(after) = stripped
        .strip_prefix("file://localhost/")
        .or_else(|| stripped.strip_prefix("FILE://localhost/"))
    {
        Some(format!("/{after}"))
    } else {
        stripped
            .strip_prefix("file://")
            .or_else(|| stripped.strip_prefix("FILE://"))
            .map(str::to_owned)
    };
    let Some(uri_path) = rest else {
        return stripped.to_owned();
    };
    let decoded = decode_file_uri_percent(&uri_path).unwrap_or(uri_path);
    if let Some(after_slash) = decoded.strip_prefix('/')
        && after_slash.len() >= 2
        && after_slash.as_bytes()[0].is_ascii_alphabetic()
        && after_slash.as_bytes()[1] == b':'
    {
        after_slash.to_owned()
    } else {
        decoded
    }
}

fn looks_like_local_path(value: &str) -> bool {
    let b = value.as_bytes();
    if value.starts_with("file://") || value.starts_with("FILE://") {
        return true;
    }
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        return true;
    }
    value.starts_with("\\\\") || (value.starts_with('/') && !value.starts_with("//"))
}

fn parse_kettu_marketplace_path(path_part: &str) -> Option<PastedMarketLink> {
    let clean = path_part
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/');
    let segs: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        ["marketplace", "listings", id]
        | ["marketplace", id]
        | ["api", "v1", "marketplace", "listings", id]
            if is_kettu_listing_id(id) =>
        {
            Some(PastedMarketLink::KettuListingId((*id).to_owned()))
        }
        ["marketplace", "s", code] if is_kettu_share_code(code) => {
            Some(PastedMarketLink::KettuShareCode((*code).to_owned()))
        }
        ["marketplace", handle_seg, slug] => {
            let handle = handle_seg.strip_prefix('@')?;
            if is_safe_handle_or_slug(handle) && is_safe_handle_or_slug(slug) {
                Some(PastedMarketLink::KettuHandleSlug {
                    handle: handle.to_owned(),
                    slug: (*slug).to_owned(),
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn parse_pasted_market_link(raw: &str) -> PastedMarketLink {
    let s = strip_matching_quotes(raw);
    if looks_like_local_path(s) {
        return PastedMarketLink::LocalPath(normalize_pasted_local_path(s));
    }
    if let Some(rest) = s
        .strip_prefix("kettu://")
        .or_else(|| s.strip_prefix("KETTU://"))
        && let Some(parsed) = parse_kettu_marketplace_path(rest)
    {
        return parsed;
    }
    if let Some(rest) = s
        .strip_prefix("kettu:")
        .or_else(|| s.strip_prefix("KETTU:"))
        && is_kettu_listing_id(rest)
    {
        return PastedMarketLink::KettuListingId(rest.to_owned());
    }
    if is_kettu_listing_id(s) {
        return PastedMarketLink::KettuListingId(s.to_owned());
    }
    if let Some(after_at) = s.strip_prefix('@')
        && let Some((handle, slug)) = after_at.split_once('/')
        && !slug.contains('/')
        && is_safe_handle_or_slug(handle)
        && is_safe_handle_or_slug(slug)
    {
        return PastedMarketLink::KettuHandleSlug {
            handle: handle.to_owned(),
            slug: slug.to_owned(),
        };
    }
    let without_scheme = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("HTTPS://"))
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("HTTP://"))
        .unwrap_or(s);
    if let Some((host, rest)) = without_scheme.split_once('/')
        && (host.eq_ignore_ascii_case("kettu.sh") || host.eq_ignore_ascii_case("www.kettu.sh"))
        && let Some(parsed) = parse_kettu_marketplace_path(rest)
    {
        return parsed;
    }
    PastedMarketLink::Github(s.to_owned())
}

impl Workbench {
    /// Processes responses belonging to the unified Add wizard and Import from agents modal
    /// (`add.*` actions). Returns `true` when the response token was consumed.
    pub(crate) fn receive_market_add_wizard(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.receive_market_wizard_response(id, token, result, window, cx)
            || self.receive_market_agent_import_response(id, token, result, window, cx)
    }

    /// Renders the unified Smart Add or Import from agents modal overlay when open.
    pub(crate) fn render_market_add_wizard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if let Some(modal) = self.render_smart_add_modal(window, cx) {
            return Some(modal);
        }
        self.render_agent_import_modal(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kettu_links_github_links_and_quoted_or_file_uri_local_paths() {
        assert_eq!(
            parse_pasted_market_link("kettu:plugaaaa23"),
            PastedMarketLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("plugaaaa23"),
            PastedMarketLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link(
                "https://kettu.sh/marketplace/listings/plugaaaa23?ref=share#top"
            ),
            PastedMarketLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("https://www.kettu.sh/marketplace/plugaaaa23/"),
            PastedMarketLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("kettu.sh/marketplace/@kettu-labs/review-kit"),
            PastedMarketLink::KettuHandleSlug {
                handle: "kettu-labs".to_owned(),
                slug: "review-kit".to_owned(),
            }
        );
        assert_eq!(
            parse_pasted_market_link("@kettu-labs/review-kit"),
            PastedMarketLink::KettuHandleSlug {
                handle: "kettu-labs".to_owned(),
                slug: "review-kit".to_owned(),
            }
        );
        assert_eq!(
            parse_pasted_market_link("kettu://marketplace/@kettu-labs/review-kit"),
            PastedMarketLink::KettuHandleSlug {
                handle: "kettu-labs".to_owned(),
                slug: "review-kit".to_owned(),
            }
        );
        assert_eq!(
            parse_pasted_market_link("https://kettu.sh/marketplace/s/8hQ2mK7xLpRt?utm=share"),
            PastedMarketLink::KettuShareCode("8hQ2mK7xLpRt".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("kettu://marketplace/s/8hQ2mK7xLpRt"),
            PastedMarketLink::KettuShareCode("8hQ2mK7xLpRt".to_owned())
        );
        assert_eq!(
            kettu_shared_address("Kettu-Labs", "Review-Kit"),
            Some("@kettu-labs/review-kit".to_owned())
        );
        assert_eq!(kettu_shared_address("alex", ".."), None);
        assert_eq!(
            kettu_share_code_address("8hQ2mK7xLpRt"),
            Some("s/8hQ2mK7xLpRt".to_owned())
        );
        assert_eq!(kettu_share_code_address("short"), None);
        assert_eq!(
            parse_pasted_market_link("s/8hQ2mK7xLpRt"),
            PastedMarketLink::Github("s/8hQ2mK7xLpRt".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("@alex/.."),
            PastedMarketLink::Github("@alex/..".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("https://github.com/acme/demo-skill"),
            PastedMarketLink::Github("https://github.com/acme/demo-skill".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("acme/demo-skill"),
            PastedMarketLink::Github("acme/demo-skill".to_owned())
        );
        assert_eq!(
            parse_pasted_market_link("\"C:\\Users\\dev\\my skill.zip\""),
            PastedMarketLink::LocalPath("C:\\Users\\dev\\my skill.zip".to_owned())
        );
        assert_eq!(
            normalize_pasted_local_path("file:///C:/Users/dev/my%20skill.zip"),
            "C:/Users/dev/my skill.zip"
        );
        assert_eq!(
            normalize_pasted_local_path("file:///tmp/my%20skill.zip"),
            "/tmp/my skill.zip"
        );
    }
}
