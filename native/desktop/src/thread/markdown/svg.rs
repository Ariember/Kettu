//! Static SVG diagrams in chat. Untrusted markup only goes to the offline rasterizer.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, OnceLock},
};

use gpui::{
    Context, Div, EntityId, Global, Hsla, IntoElement, ObjectFit, RenderImage, SharedString,
    canvas, div, img, prelude::*, px,
};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{self, fontdb, roxmltree},
};

use super::{CodeBlockData, MarkdownRenderCtx, mermaid};
use crate::{
    Workbench,
    pages::kit::mix,
    ui::{Theme, col, row, test_target},
};

const MAX_BYTES: usize = 256 * 1024;
const MAX_NODES: u32 = 8192;
const MAX_WIDTH: f32 = 1600.;
const MAX_HEIGHT: f32 = 1200.;
const CACHE_BYTES: usize = 48 * 1024 * 1024;
type BlockKey = (usize, usize, usize);

pub(super) fn is_svg_fence(code: &CodeBlockData) -> bool {
    code.is_fenced && code.lang.as_str() == "svg"
}

#[derive(Clone, PartialEq)]
struct Palette {
    text: Hsla,
    muted: Hsla,
    edge: Hsla,
    background: Hsla,
    hues: [(&'static str, Hsla, Hsla); 8],
}

fn hex(color: Hsla) -> String {
    format!("#{:06x}", u32::from(color.to_rgb()) >> 8)
}

impl Palette {
    fn new(t: Theme) -> Self {
        let background = t.c("bg-app");
        let teal = mix(t.c("diagram-green-line"), t.c("diagram-blue-line"), 0.4);
        let coral = mix(t.c("diagram-red-line"), t.c("diagram-amber-line"), 0.3);
        Self {
            text: t.c("text-primary"),
            muted: t.c("text-secondary"),
            edge: t.c("diagram-edge"),
            background,
            hues: [
                ("blue", t.c("diagram-blue-fill"), t.c("diagram-blue-line")),
                (
                    "violet",
                    t.c("diagram-violet-fill"),
                    t.c("diagram-violet-line"),
                ),
                ("teal", mix(background, teal, 0.15), teal),
                ("coral", mix(background, coral, 0.15), coral),
                (
                    "green",
                    t.c("diagram-green-fill"),
                    t.c("diagram-green-line"),
                ),
                (
                    "amber",
                    t.c("diagram-amber-fill"),
                    t.c("diagram-amber-line"),
                ),
                ("red", t.c("diagram-red-fill"), t.c("diagram-red-line")),
                ("gray", t.c("diagram-gray-fill"), t.c("diagram-gray-line")),
            ],
        }
    }

    fn token(&self, name: &str) -> Option<Hsla> {
        match name {
            "text" => Some(self.text),
            "muted" => Some(self.muted),
            "edge" => Some(self.edge),
            _ => {
                let (hue, role) = name.split_once('-')?;
                let &(_, fill, stroke) = self.hues.iter().find(|(h, ..)| *h == hue)?;
                match role {
                    "fill" => Some(fill),
                    "stroke" => Some(stroke),
                    "text" => Some(mix(self.text, stroke, 0.25)),
                    "wash" => Some(mix(self.background, fill, 0.5)),
                    _ => None,
                }
            }
        }
    }

    fn resolve(&self, mut source: &str) -> String {
        let mut result = String::with_capacity(source.len());
        while let Some((prefix, rest)) = source.split_once("var(--kettu-")
            && let Some((name, suffix)) = rest.split_once(')')
        {
            result.push_str(prefix);
            if let Some(color) = self.token(name.trim()) {
                result.push_str(&hex(color));
            } else {
                result.push_str("var(--kettu-");
                result.push_str(name);
                result.push(')');
            }
            source = suffix;
        }
        result.push_str(source);
        result
    }
}

#[derive(Clone)]
struct Preview {
    image: Arc<RenderImage>,
    max_width: f32,
    paper: bool,
}

fn fonts() -> Arc<fontdb::Database> {
    static FONTS: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_font_data(include_bytes!(concat!(env!("OUT_DIR"), "/inter.ttf")).to_vec());
            db.load_system_fonts();
            db.set_sans_serif_family("Inter");
            Arc::new(db)
        })
        .clone()
}

// usvg expands each <use> into its own subtree before rendering. Account for
// copies of long path data as well as the number of expanded XML nodes.
fn check_expansion(doc: &roxmltree::Document<'_>) -> Option<()> {
    let mut ids = HashMap::new();
    for node in doc.descendants() {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node);
        }
    }
    let mut nodes = MAX_NODES;
    let mut bytes = 4 * MAX_BYTES;
    let mut stack = vec![(doc.root_element(), 0)];
    while let Some((root, depth)) = stack.pop() {
        if depth > 8 {
            return None;
        }
        bytes = bytes.checked_sub(root.range().len())?;
        for node in root.descendants() {
            nodes = nodes.checked_sub(1)?;
            if node.tag_name().name() == "use" {
                let href = node
                    .attribute("href")
                    .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))?;
                stack.push((*ids.get(href.strip_prefix('#')?)?, depth + 1));
            }
        }
    }
    Some(())
}

fn rasterize(source: &str, palette: &Palette) -> Option<Preview> {
    if source.len() > MAX_BYTES {
        return None;
    }
    let paper = !source.contains("var(--kettu-") && !source.contains("currentColor");
    let resolved = palette.resolve(source);
    let doc = roxmltree::Document::parse_with_options(
        &resolved,
        roxmltree::ParsingOptions {
            nodes_limit: MAX_NODES,
            ..Default::default()
        },
    )
    .ok()?;
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        font_family: "Inter".into(),
        style_sheet: (!doc.root_element().has_attribute("color"))
            .then(|| format!("svg {{ color: {}; }}", hex(palette.text))),
        ..Default::default()
    };
    let mut has_text = false;
    let mut has_use = false;
    for node in doc.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "script" | "foreignObject" | "image" | "feImage" => return None,
            // These effects can allocate independent full-size or tiled surfaces.
            "filter" | "pattern" => return None,
            "text" => has_text = true,
            "use" => has_use = true,
            _ => {}
        }
        if node.ancestors().count() > 64
            || node.attributes().any(|attr| {
                attr.name().starts_with("on")
                    || (attr.name() == "href" && !attr.value().starts_with('#'))
            })
        {
            return None;
        }
    }
    if has_use {
        check_expansion(&doc)?;
    }
    if has_text {
        options.fontdb = fonts();
    }
    let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let responsive = doc
        .root_element()
        .attribute("width")
        .is_none_or(|width| width.trim_end().ends_with('%'));
    let scale = (MAX_WIDTH / w).min(MAX_HEIGHT / h).min(2.);
    let width = (w * scale).round() as u32;
    let height = (h * scale).round() as u32;
    let mut canvas = Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut canvas.as_mut(),
    );
    let mut pixels = canvas.take_demultiplied();
    if pixels.chunks_exact(4).all(|pixel| pixel[3] == 0) {
        return None;
    }
    // GPUI expects straight BGRA.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let image = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Preview {
        image: Arc::new(RenderImage::new([image::Frame::new(image)])),
        max_width: if responsive {
            MAX_WIDTH * 0.5
        } else {
            w.min(MAX_WIDTH * 0.5)
        },
        paper,
    })
}

#[derive(Clone, PartialEq)]
struct Request {
    owner: EntityId,
    block: BlockKey,
    source: SharedString,
    palette: Palette,
}

#[derive(Default)]
struct Cache {
    pending: Vec<Request>,
    entries: VecDeque<(Request, Option<Preview>)>,
}

impl Global for Cache {}

enum State {
    Loading,
    Failed,
    Ready(Preview),
}

impl Cache {
    fn get(&mut self, request: &Request) -> State {
        if let Some(index) = self.entries.iter().position(|(key, _)| key == request)
            && let Some(entry) = self.entries.remove(index)
        {
            let state = entry.1.clone().map_or(State::Failed, State::Ready);
            self.entries.push_back(entry);
            return state;
        }
        State::Loading
    }

    fn evict(&mut self) -> Vec<Arc<RenderImage>> {
        // Tiny previews and failed parses should not evict a screenful of diagrams.
        let mut bytes = 0;
        let keep = self
            .entries
            .iter()
            .rev()
            .take(128)
            .take_while(|(key, preview)| {
                bytes += key.source.len();
                if let Some(preview) = preview
                    && let Some(pixels) = preview.image.as_bytes(0)
                {
                    bytes += pixels.len();
                }
                bytes <= CACHE_BYTES
            })
            .count();
        self.entries
            .drain(..self.entries.len() - keep)
            .filter_map(|(_, preview)| preview.map(|p| p.image))
            .collect()
    }
}

fn request_preview(request: Request, cx: &mut Context<Workbench>) {
    let cache = cx.default_global::<Cache>();
    if cache.entries.iter().any(|(key, _)| *key == request)
        || cache.pending.contains(&request)
        || cache
            .pending
            .iter()
            .filter(|key| key.owner == request.owner)
            .count()
            >= 2
    {
        return;
    }
    cache.pending.push(request.clone());
    let input = request.clone();
    let task = cx
        .background_executor()
        .spawn(async move { rasterize(&input.source, &input.palette) });
    cx.spawn(async move |view, cx| {
        let result = task.await;
        cx.update(|cx| {
            let cache = cx.default_global::<Cache>();
            cache.pending.retain(|key| *key != request);
            let (session, message, _) = request.block;
            cache.entries.push_back((request, result));
            for image in cache.evict() {
                cx.drop_image(image, None);
            }
            let _ = view.update(cx, |app, cx| {
                app.thread.mermaid_revision = app.thread.mermaid_revision.wrapping_add(1);
                if let Some(session) = app.sessions.get(session)
                    && message < session.list.item_count()
                {
                    session.list.remeasure_items(message..message + 1);
                }
                app.redraw_chat(cx);
            });
        });
    })
    .detach();
}

pub(super) fn render(
    key: BlockKey,
    source: &SharedString,
    incomplete: bool,
    copy: impl IntoElement,
    rctx: &MarkdownRenderCtx<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = rctx.theme;
    let request = Request {
        owner: cx.entity_id(),
        block: key,
        source: source.clone(),
        palette: Palette::new(t),
    };
    let state = if incomplete {
        State::Loading
    } else if source.len() > MAX_BYTES {
        State::Failed
    } else {
        cx.default_global::<Cache>().get(&request)
    };
    let header = row()
        .w_full()
        .gap(px(5.))
        .text_size(px(12.))
        .text_color(t.c("text-secondary"));
    let (label, target) = match state {
        State::Loading => (t.tr("Drawing SVG…", "正在绘制 SVG…"), "svg-loading"),
        State::Failed => (
            t.tr("Could not preview SVG.", "无法预览 SVG。"),
            "svg-error",
        ),
        State::Ready(_) => ("SVG", "svg-preview"),
    };
    let header = header
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(mermaid::render_mermaid_source_toggle_button(
            key, false, t, cx,
        ))
        .child(copy);
    let stage = col().w_full().min_w_0().items_center().child(header);
    if let State::Ready(preview) = state {
        let size = preview.image.size(0);
        let ratio = size.width.0 as f32 / size.height.0 as f32;
        stage.child(
            test_target(div(), target)
                .w_full()
                .max_w(px((MAX_HEIGHT * 0.5 * ratio).min(preview.max_width)))
                .aspect_ratio(ratio)
                .when(preview.paper, |d| d.bg(t.c("svg-paper")))
                .child(
                    img(preview.image)
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
        )
    } else if matches!(state, State::Loading) && !incomplete {
        // A virtual list measures offscreen rows too. Only draw visible diagrams.
        let view = cx.weak_entity();
        test_target(stage, target).relative().child(
            canvas(
                move |bounds, window, cx| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |_, cx| request_preview(request, cx));
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    } else {
        test_target(stage, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::markdown::build_code_block_data;

    fn palette(dark: bool) -> Palette {
        Palette::new(Theme {
            dark,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        })
    }

    #[test]
    fn only_svg_fences_get_a_preview() {
        let code = build_code_block_data("SVG", "<svg/>");
        assert!(is_svg_fence(&code));
        assert!(!is_svg_fence(&CodeBlockData {
            is_fenced: false,
            ..code
        }));
        assert!(!is_svg_fence(&build_code_block_data("xml", "<svg/>")));
    }

    #[test]
    fn rejects_recursive_or_excessive_expansion_before_rasterizing() {
        let nodes = "<path d='M1 1L2 2'/>".repeat(100);
        let copies = "<use href='#group'/>".repeat(100);
        let svg = format!("<svg><defs><g id='group'>{nodes}</g></defs>{copies}</svg>");
        for source in [&svg[..], "<svg><use id='loop' href='#loop'/></svg>"] {
            let doc = roxmltree::Document::parse(source).unwrap();
            assert!(check_expansion(&doc).is_none());
        }
    }

    #[test]
    fn responsive_diagram_resolves_use_clipping_and_theme_colors() {
        let svg = r##"<svg viewBox="0 0 600 220" xmlns="http://www.w3.org/2000/svg" width="100%">
            <defs>
                <clipPath id="middle"><rect x="230" y="0" width="140" height="180"/></clipPath>
                <rect id="mainlobe" width="600" height="180"/>
            </defs>
            <g fill="currentColor" clip-path="url(#middle)"><use href="#mainlobe"/></g>
            <rect y="180" width="600" height="40" fill="var(--kettu-blue-fill)"/>
        </svg>"##;
        for dark in [false, true] {
            let palette = palette(dark);
            let result = rasterize(svg, &palette).expect("responsive SVG");
            assert!(!result.paper);
            let size = result.image.size(0);
            assert_eq!((size.width.0, size.height.0), (1200, 440));
            let pixels = result.image.as_bytes(0).unwrap();
            let pixel = |x: usize, y: usize| {
                let i = (1200 * y + x) * 4;
                [pixels[i + 2], pixels[i + 1], pixels[i], pixels[i + 3]]
            };
            assert_eq!(pixel(100, 100), [0; 4]);
            assert_eq!(
                pixel(600, 100),
                u32::from(palette.text.to_rgb()).to_be_bytes()
            );
            let fill = palette.token("blue-fill").unwrap();
            assert_eq!(pixel(600, 400), u32::from(fill.to_rgb()).to_be_bytes());
        }
    }

    #[test]
    fn labels_paint_and_large_dimensions_stay_bounded() {
        let colors = palette(false);
        let label = r#"<svg viewBox="0 0 120 30"><text x="12" y="18" font-family="Microsoft YaHei,sans-serif">Label</text></svg>"#;
        assert!(rasterize(label, &colors).is_some());
        let huge = r#"<svg width="80000" height="60000"><rect width="100%" height="100%"/></svg>"#;
        let size = rasterize(huge, &colors).unwrap().image.size(0);
        assert_eq!((size.width.0, size.height.0), (1600, 1200));
    }

    #[test]
    fn invalid_empty_or_external_content_has_no_preview() {
        for source in [
            "<svg>",
            "<svg/>",
            "<svg><script>alert(1)</script><circle r='20'/></svg>",
            "<svg onload='alert(1)'><circle r='20'/></svg>",
            "<svg><filter id='blur'/><circle r='20'/></svg>",
            "<svg><image href='file:///tmp/image.png'/><circle r='20'/></svg>",
            "<svg><use href='https://example.com/image.svg#icon'/><circle r='20'/></svg>",
            "<!DOCTYPE svg [<!ENTITY x 'text'>]><svg><text>&x;</text></svg>",
        ] {
            assert!(rasterize(source, &palette(false)).is_none(), "{source}");
        }
    }
}
