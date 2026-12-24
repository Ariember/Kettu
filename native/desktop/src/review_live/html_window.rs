//! An isolated HTML window for interactive GenUI cards.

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

/// Renders an isolated decision-card HTML document to a validated PNG offscreen.
pub(crate) fn render_decision_html_png(
    document: String,
    width: u32,
    height: u32,
    zh: bool,
) -> Result<crate::artifacts_live::frame_window::CapturedPng, &'static str> {
    crate::artifacts_live::frame_window::capture_png(document, width, height, zh)
}
