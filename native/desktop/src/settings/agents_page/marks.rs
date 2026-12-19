//! Agent artwork from the upstream renderer. Keep the SVG color roles so
//! the native light and dark palettes use the same brand-specific variants.
use std::sync::{Arc, OnceLock};

use gpui::{AnyElement, RenderImage, img, prelude::*, px};

use crate::{
    settings::appearance::render_icon,
    ui::{Theme, icon},
};

struct Mark {
    harness: &'static str,
    source: &'static str,
    frames: [OnceLock<Arc<RenderImage>>; 2],
}

macro_rules! marks {
    ($($id:literal),+ $(,)?) => {
        [$(Mark {
            harness: $id,
            source: include_str!(concat!("../../../assets/agents/", $id, ".svg")),
            frames: [const { OnceLock::new() }; 2],
        }),+]
    };
}

static ARTWORK: [Mark; 50] = marks!(
    "agoragentic",
    "amp",
    "antigravity",
    "auggie",
    "autohand",
    "bob",
    "claude-code",
    "cline",
    "codebuddy",
    "codewhale",
    "codex",
    "copilot",
    "cortex-code",
    "corust-agent",
    "crow-cli",
    "cursor",
    "deepagents",
    "deepseek",
    "devin",
    "dimcode",
    "dirac",
    "droid",
    "fake-agent",
    "fast-agent",
    "gemini",
    "glm",
    "goose",
    "grok",
    "harn",
    "hermes",
    "junie",
    "kilo",
    "kimchi",
    "kimi",
    "kiro",
    "minimax",
    "mistral-vibe",
    "muse",
    "nova",
    "omp",
    "opencode",
    "pi",
    "poolside",
    "qoder",
    "qwen",
    "sigit",
    "stakpak",
    "trae",
    "vtcode",
    "zcode",
);

fn color(t: Theme, token: &str) -> String {
    let c = t.c(token).to_rgb();
    let byte = |channel: f32| (channel * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

impl Mark {
    fn frame(&self, t: Theme) -> Arc<RenderImage> {
        self.frames[usize::from(t.dark)]
            .get_or_init(|| {
                let mut source = self.source.replace("currentColor", &color(t, "shell-ink"));
                while let Some(pos) = source.find("var(--") {
                    let from = pos + "var(--".len();
                    let end = from + source[from..].find(')').expect("unterminated SVG token");
                    let value = color(t, &source[from..end]);
                    source.replace_range(pos..=end, &value);
                }
                render_icon(source.as_bytes(), 64)
            })
            .clone()
    }
}

fn artwork(agent: &str) -> Option<&'static Mark> {
    let harness = agent.split('~').next()?;
    let harness = if harness == "qoder-cn" {
        "qoder"
    } else {
        harness
    };
    ARTWORK.iter().find(|item| item.harness == harness)
}

pub(in crate::settings) fn agent_mark(agent: &str, size: f32, t: Theme) -> AnyElement {
    if let Some(mark) = artwork(agent) {
        return img(mark.frame(t))
            .flex_shrink_0()
            .size(px(size))
            .into_any_element();
    }
    let glyph = if agent.split('~').next() == Some("minion") {
        "AiProgrammingIcon"
    } else {
        "CubeIcon"
    };
    icon(glyph, size, t.c("shell-ink")).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_marks_resolve_light_and_dark_tokens_and_paint_pixels() {
        assert_eq!(artwork("qoder-cn~work").unwrap().harness, "qoder");
        assert_eq!(artwork("claude-code~2").unwrap().harness, "claude-code");
        for dark in [false, true] {
            let t = Theme {
                dark,
                zh: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            for mark in &ARTWORK {
                let image = mark.frame(t);
                let pixels = image.as_bytes(0).unwrap();
                assert_eq!(pixels.len(), 64 * 64 * 4, "{}", mark.harness);
                assert!(
                    pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                    "{}",
                    mark.harness
                );
            }
        }
    }
}
