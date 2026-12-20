//! Upstream agent marks shared by the session list, model picker and settings.
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnyElement, App, DevicePixels, ImageSource, ParsedSvg, RenderImage, SvgRenderer, SvgSize,
    Window, prelude::*, size,
};

use super::{Theme, icon};

pub(crate) struct Mark {
    harness: &'static str,
    glyph: &'static str,
    source: &'static str,
}

macro_rules! marks {
    ($($id:literal => $glyph:literal),+ $(,)?) => {
        &[$(Mark {
            harness: $id,
            glyph: $glyph,
            source: include_str!(concat!("../../assets/agents/", $id, ".svg")),
        }),+]
    };
}

static ARTWORK: &[Mark] = marks!(
    "agoragentic" => "AgoragenticMark",
    "amp" => "AmpMark",
    "antigravity" => "AntigravityMark",
    "auggie" => "AuggieMark",
    "autohand" => "AutohandMark",
    "bob" => "BobMark",
    "claude-code" => "ClaudeMark",
    "cline" => "ClineMark",
    "codebuddy" => "CodeBuddyMark",
    "codewhale" => "CodewhaleMark",
    "codex" => "CodexMark",
    "copilot" => "CopilotMark",
    "cortex-code" => "CortexCodeMark",
    "corust-agent" => "CorustAgentMark",
    "crow-cli" => "CrowCliMark",
    "cursor" => "CursorMark",
    "deepagents" => "DeepagentsMark",
    "deepseek" => "DeepSeekMark",
    "devin" => "DevinMark",
    "dimcode" => "DimcodeMark",
    "dirac" => "DiracMark",
    "droid" => "DroidMark",
    "fake-agent" => "FakeAgentMark",
    "fast-agent" => "FastAgentMark",
    "gemini" => "GeminiMark",
    "glm" => "GlmMark",
    "goose" => "GooseMark",
    "grok" => "GrokMark",
    "harn" => "HarnMark",
    "hermes" => "HermesMark",
    "junie" => "JunieMark",
    "kilo" => "KiloMark",
    "kimchi" => "KimchiMark",
    "kimi" => "KimiMark",
    "kiro" => "KiroMark",
    "minimax" => "MiniMaxMark",
    "mistral-vibe" => "MistralVibeMark",
    "muse" => "MuseMark",
    "nova" => "NovaMark",
    "omp" => "OmpMark",
    "opencode" => "OpenCodeMark",
    "pi" => "PiMark",
    "poolside" => "PoolsideMark",
    "qoder" => "QoderMark",
    "qwen" => "QwenMark",
    "sigit" => "SigitMark",
    "stakpak" => "StakpakMark",
    "trae" => "TraeMark",
    "vtcode" => "VtcodeMark",
    "zcode" => "ZcodeMark",
);

fn artwork(agent: &str) -> Option<&'static Mark> {
    let harness = agent.split('~').next()?;
    let harness = if harness == "qoder-cn" {
        "qoder"
    } else {
        harness
    };
    ARTWORK.iter().find(|item| item.harness == harness)
}

pub(crate) fn mark(agent: &str) -> &'static str {
    artwork(agent).map_or("ComputerTerminal01Icon", |mark| mark.glyph)
}

pub(crate) fn by_glyph(name: &str) -> Option<&'static Mark> {
    if !name.ends_with("Mark") {
        return None;
    }
    ARTWORK.iter().find(|item| item.glyph == name)
}

pub(crate) fn agent_mark(agent: &str, size: f32, t: Theme) -> AnyElement {
    let glyph = match artwork(agent) {
        Some(mark) => mark.glyph,
        None if agent.split('~').next() == Some("minion") => "AiProgrammingIcon",
        None => "CubeIcon",
    };
    icon(glyph, size, t.c("shell-ink")).into_any_element()
}

impl Mark {
    fn resolve(&self, dark: bool) -> String {
        let color = |token: &str| format!("#{:06x}", Theme::palette(token, dark) >> 8);
        let mut source = self.source.replace("currentColor", &color("shell-ink"));
        while let Some(pos) = source.find("var(--") {
            let from = pos + "var(--".len();
            let end = from + source[from..].find(')').expect("unterminated SVG token");
            let value = color(&source[from..end]);
            source.replace_range(pos..=end, &value);
        }
        source
    }
}

struct Artwork {
    source: String,
    svg: OnceCell<ParsedSvg>,
    frames: RefCell<HashMap<i32, Arc<RenderImage>>>,
}

impl Artwork {
    fn frame(&self, renderer: &SvgRenderer, side: i32) -> Arc<RenderImage> {
        self.frames
            .borrow_mut()
            .entry(side)
            .or_insert_with(|| {
                let svg = self.svg.get_or_init(|| {
                    renderer
                        .parse_svg(self.source.as_bytes())
                        .expect("invalid bundled agent SVG")
                });
                // As for GPUI's SVG masks, sample at twice the physical size. A single
                // 64px texture skips thin strokes at 14px and fractional display scales.
                let edge = DevicePixels(side * 2);
                renderer
                    .render_parsed(svg, SvgSize::ExactSize(size(edge, edge)))
                    .expect("failed to render bundled agent SVG")
            })
            .clone()
    }
}

/// Owned by the installed palette, so changing themes drops the old colored frames.
#[derive(Default)]
pub(crate) struct Cache(RefCell<HashMap<&'static str, Rc<Artwork>>>);

impl Cache {
    fn artwork(&self, mark: &'static Mark, dark: bool) -> Rc<Artwork> {
        self.0
            .borrow_mut()
            .entry(mark.glyph)
            .or_insert_with(|| {
                Rc::new(Artwork {
                    source: mark.resolve(dark),
                    svg: OnceCell::new(),
                    frames: RefCell::default(),
                })
            })
            .clone()
    }

    pub(crate) fn source(&self, mark: &'static Mark, logical: f32, dark: bool) -> ImageSource {
        let art = self.artwork(mark, dark);
        ImageSource::from(move |window: &mut Window, cx: &mut App| {
            let side = (logical * window.scale_factor()).round().max(1.) as i32;
            Some(Ok(art.frame(&cx.svg_renderer(), side)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_marks_preserve_their_brand_colors_and_reuse_each_scale() {
        let renderer = SvgRenderer::new(Arc::new(()));
        for dark in [false, true] {
            let cache = Cache::default();
            let image = |id: &str, side| {
                cache
                    .artwork(by_glyph(mark(id)).unwrap(), dark)
                    .frame(&renderer, side)
            };
            for side in [14, 16, 21, 24] {
                let codex = image("codex", side);
                assert!(Arc::ptr_eq(&codex, &image("codex~work", side)));
                let pixels = codex.as_bytes(0).unwrap().as_chunks::<4>().0;
                let mid = pixels.len() / 2;
                // RenderImage stores BGRA. The top is lavender, the bottom deep blue.
                assert!(
                    pixels[..mid]
                        .iter()
                        .any(|&[b, _, r, a]| a == 255 && b > 240 && r > 150)
                );
                assert!(
                    pixels[mid..]
                        .iter()
                        .any(|&[b, _, r, a]| a == 255 && b > 240 && r < 90)
                );
                let agy = image("antigravity", side);
                let pixels = agy.as_bytes(0).unwrap().as_chunks::<4>().0;
                assert!(pixels.iter().any(|&[b, _, r, a]| a > 180 && b > r));
                assert!(pixels.iter().any(|&[b, _, r, a]| a > 180 && r > b));
                let claude = image("claude-code", side);
                assert!(
                    claude
                        .as_bytes(0)
                        .unwrap()
                        .as_chunks::<4>()
                        .0
                        .contains(&[0x57, 0x77, 0xd9, 255])
                );
            }
        }
    }

    #[test]
    fn bundled_marks_resolve_light_and_dark_tokens_and_paint_pixels() {
        assert_eq!(mark("qoder-cn~work"), mark("qoder"));
        assert_eq!(mark("claude-code~2"), "ClaudeMark");
        assert_eq!(mark("unknown"), "ComputerTerminal01Icon");
        assert!(by_glyph("FolderMark").is_none());
        let renderer = SvgRenderer::new(Arc::new(()));
        for dark in [false, true] {
            let cache = Cache::default();
            for item in ARTWORK {
                let resolved = by_glyph(mark(item.harness)).unwrap();
                assert_eq!(resolved.harness, item.harness);
                let art = cache.artwork(resolved, dark);
                let image = art.frame(&renderer, 16);
                let pixels = image.as_bytes(0).unwrap();
                assert_eq!(pixels.len(), 32 * 32 * 4, "{}", item.harness);
                assert!(
                    pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                    "{}",
                    item.harness
                );
            }
        }
    }
}
