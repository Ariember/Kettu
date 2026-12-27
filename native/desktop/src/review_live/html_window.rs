//! An isolated HTML window for interactive GenUI cards.

#[cfg_attr(not(windows), allow(dead_code))]
mod protocol;
#[cfg(windows)]
mod win;

#[cfg(windows)]
pub(super) fn resize_height(message: &str) -> Option<u16> {
    if message.len() > 64 {
        return None;
    }
    let data: serde_json::Value = serde_json::from_str(message).ok()?;
    if data.as_object()?.len() != 2 || data.get("kind")? != "resize" {
        return None;
    }
    let height = data.get("height")?.as_u64()?;
    (160..=808).contains(&height).then_some(height as u16)
}

#[cfg(windows)]
pub(super) use win::{WindowGuard, open, open_inline};

#[cfg(not(windows))]
pub(super) use open as open_inline;

/// Renders an isolated decision-card HTML document to a validated PNG offscreen.
pub(crate) fn render_decision_html_png(
    document: String,
    width: u32,
    height: u32,
    zh: bool,
) -> Result<crate::artifacts_live::frame_window::CapturedPng, &'static str> {
    crate::artifacts_live::frame_window::capture_png(document, width, height, zh)
}

#[cfg(not(windows))]
pub(super) use crate::web_surface::WindowGuard;

#[cfg(not(windows))]
type EventRx = async_channel::Receiver<Result<String, &'static str>>;

#[cfg(not(windows))]
pub(super) fn open(
    document: String,
    bridge_token: String,
    zh: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    crate::web_surface::open(
        if zh {
            "Kettu · 交互卡片"
        } else {
            "Kettu · Interactive card"
        }
        .into(),
        document,
        bridge_token,
        crate::web_surface::Protocol {
            validate: protocol::validate_open_inputs,
            parse: |source, current, wire, token| {
                protocol::parse_web_message(source, current, wire, token).map(Ok)
            },
            encode: None,
            closed: || Ok(protocol::CANCEL_JSON.to_owned()),
            error: Err,
        },
    )
}
