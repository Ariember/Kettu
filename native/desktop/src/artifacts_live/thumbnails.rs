//! Visible gallery and thread cards share the offline capture path with PNG export.
use std::{cell::Cell, collections::HashMap, rc::Rc, sync::Arc, time::Instant};

use gpui::{Context, Div, RenderImage, Task, canvas, div, img, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ArtifactSummary, VersionSummary, artifact_error_label, frame_window};
use crate::{
    Page, Workbench,
    ui::{Theme, icon, row},
};

// Same desktop viewport as the shared thumbnail layout. Keep about 2x the
// displayed card resolution, bounded to 31 MiB of decoded pixels per library.
const VIEWPORT: (u32, u32) = (1280, 800);
const CARD: (u32, u32) = (448, 280);
const CAPACITY: usize = 64;
// At conversation width keep the original pixels. Eight pages take 31.25 MiB.
const THREAD_CAPACITY: usize = 8;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    id: String,
    version: u64,
    dark: bool,
    zh: bool,
    thread: bool,
}

impl Key {
    fn new(item: &ArtifactSummary, version: Option<u64>, t: Theme) -> Self {
        Self {
            id: item.id.clone(),
            version: version.unwrap_or(item.version),
            dark: t.dark,
            zh: t.zh,
            thread: version.is_some(),
        }
    }

    fn current(&self, item: &ArtifactSummary, t: Theme) -> bool {
        self.id == item.id
            && (self.version == item.version
                || (self.thread && self.version > 0 && self.version < item.version))
            && self.dark == t.dark
            && self.zh == t.zh
            && item.supported
            && item.deleted_at.is_none()
    }
}

struct Pending {
    row: usize,
    token: u32,
    key: Key,
}

type Picture = Result<Arc<RenderImage>, String>;

struct Cached {
    picture: Picture,
    version_info: Option<VersionSummary>,
    version_info_error: Option<String>,
    visible_at: Cell<Instant>,
}

#[derive(Default)]
pub(crate) struct Thumbnails {
    entries: HashMap<Key, Rc<Cached>>,
    pending: Option<Pending>,
    rendering: Option<Task<()>>,
}

impl Thumbnails {
    pub(crate) fn matches_token(&self, token: u32) -> bool {
        token != 0 && self.pending.as_ref().is_some_and(|p| p.token == token)
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.rendering.is_some()
    }

    fn insert(
        &mut self,
        key: Key,
        picture: Picture,
        metadata: Metadata,
        now: Instant,
    ) -> Option<Arc<RenderImage>> {
        let mut old = self.entries.insert(
            key.clone(),
            Rc::new(Cached {
                picture,
                version_info: metadata.version_info,
                version_info_error: metadata.version_info_error,
                visible_at: Cell::new(now),
            }),
        );
        let capacity = if key.thread {
            THREAD_CAPACITY
        } else {
            CAPACITY
        };
        if self
            .entries
            .keys()
            .filter(|k| k.thread == key.thread)
            .count()
            > capacity
            && let Some(oldest) = self
                .entries
                .iter()
                .filter(|(k, _)| k.thread == key.thread && **k != key)
                .min_by_key(|(_, entry)| entry.visible_at.get())
                .map(|(key, _)| key.clone())
        {
            old = self.entries.remove(&oldest);
        }
        old.and_then(|entry| entry.picture.as_ref().ok().cloned())
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn seed_thread(
        &mut self,
        item: &ArtifactSummary,
        version: u64,
        t: Theme,
        png: &[u8],
    ) {
        let image = thumbnail(png, true).unwrap();
        self.insert(
            Key::new(item, Some(version), t),
            Ok(image),
            Metadata::default(),
            Instant::now(),
        );
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    version_info: Option<VersionSummary>,
    version_info_error: Option<String>,
}

#[derive(Deserialize)]
struct Capture {
    id: String,
    version: u64,
    document: String,
    width: u32,
    height: u32,
    #[serde(flatten)]
    metadata: Metadata,
}

fn prepared(key: &Key, value: Value) -> Result<Capture, String> {
    let capture: Capture = serde_json::from_value(value).map_err(|_| "invalid_response")?;
    if capture.id != key.id
        || capture.version != key.version
        || (capture.width, capture.height) != VIEWPORT
        || capture
            .metadata
            .version_info
            .as_ref()
            .is_some_and(|v| v.version != key.version)
    {
        return Err("invalid_response".into());
    }
    Ok(capture)
}

fn thumbnail(bytes: &[u8], thread: bool) -> Picture {
    if frame_window::protocol::parse_png_dimensions(bytes) != Some(VIEWPORT) {
        return Err("invalid_response".into());
    }
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|_| "invalid_response")?;
    let mut image = if thread {
        decoded
    } else {
        decoded.thumbnail_exact(CARD.0, CARD.1)
    }
    .into_rgba8();
    // GPUI stores straight BGRA.
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(image)])))
}

impl Workbench {
    pub(crate) fn live_artifact_thumbnail(
        &self,
        item: &ArtifactSummary,
        cx: &mut Context<Self>,
    ) -> Div {
        let layer = div().absolute().inset_0();
        if !frame_window::supports_native_frame_window()
            || !item.supported
            || item.deleted_at.is_some()
            || !self.services_ready()
        {
            return layer;
        }
        self.live_artifacts
            .thumbnails
            .layer(Key::new(item, None, self.theme), self.theme, cx)
    }
}

impl Thumbnails {
    pub(crate) fn thread_preview(
        &self,
        item: &ArtifactSummary,
        version: u64,
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> (Div, Option<&VersionSummary>) {
        let key = Key::new(item, Some(version), t);
        let info = self
            .entries
            .get(&key)
            .and_then(|entry| entry.version_info.as_ref());
        (self.layer(key, t, cx), info)
    }

    fn layer(&self, key: Key, t: Theme, cx: &mut Context<Workbench>) -> Div {
        let layer = div().absolute().inset_0();
        let cached = self.entries.get(&key).cloned();
        let error = cached.as_ref().and_then(|entry| {
            entry
                .picture
                .as_ref()
                .err()
                .or(entry.version_info_error.as_ref())
        });
        let layer = match cached.as_ref().map(|entry| &entry.picture) {
            Some(Ok(image)) => layer.bg(t.c("bg-surface")).rounded(px(6.)).child(
                img(image.clone())
                    .size_full()
                    .rounded(px(6.))
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            None if self.busy() => return layer,
            _ => layer,
        };
        let layer = if let Some(code) = error {
            let label = t.tr("Retry thumbnail", "重新加载缩略图");
            let tip = format!("{} {}", artifact_error_label(code, t), label);
            let retry = key.clone();
            layer.child(
                row()
                    .id((gpui::ElementId::from("retry-thumbnail"), key.id.clone()))
                    .absolute()
                    .when(key.thread, |el| el.top(px(6.)))
                    .when(!key.thread, |el| el.bottom(px(6.)))
                    .right(px(6.))
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(6.))
                    .bg(t.c("bg-surface"))
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(entry) = app.live_artifacts.thumbnails.entries.remove(&retry)
                            && let Ok(image) = &entry.picture
                        {
                            cx.drop_image(image.clone(), None);
                        }
                        cx.notify();
                    }))
                    .child(icon("RefreshIcon", 14., t.c("text-secondary"))),
            )
        } else {
            layer
        };
        let view = cx.weak_entity();
        layer.child(
            canvas(
                move |bounds, window, cx| {
                    if !window.is_visible() || !bounds.intersects(&window.content_mask().bounds) {
                        return;
                    }
                    if let Some(entry) = cached {
                        entry.visible_at.set(cx.background_executor().now());
                    } else {
                        // Captures run serially. Let the next paint choose the next
                        // visible card instead of building up work for rows scrolled away.
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |app, cx| app.request_thumbnail(key, cx));
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }
}

impl Workbench {
    fn thumbnail_current(&self, key: &Key) -> bool {
        let visible = if key.thread {
            self.page == Page::Chat
        } else {
            self.page == Page::Artifacts && self.live_artifacts.selected_id.is_none()
        };
        visible
            && self.services_ready()
            && self
                .live_artifacts
                .items
                .iter()
                .any(|item| key.current(item, self.theme))
    }

    fn request_thumbnail(&mut self, key: Key, cx: &mut Context<Self>) {
        let cache = &self.live_artifacts.thumbnails;
        if cache.busy() || cache.entries.contains_key(&key) || !self.thumbnail_current(&key) {
            return;
        }
        let row = self.active;
        let mut request = json!({
            "action": "prepareCapture", "id": key.id, "version": key.version,
            "theme": if key.dark { "dark" } else { "light" },
            "locale": if key.zh { "zh" } else { "en" },
            "width": VIEWPORT.0, "height": VIEWPORT.1,
        });
        if key.thread {
            request["thread"] = json!(true);
        }
        if let Some(token) = self.send_service("artifacts", row, request, cx) {
            self.live_artifacts.thumbnails.pending = Some(Pending { row, token, key });
        } else {
            self.finish_thumbnail(key, Err("request_failed".into()), Metadata::default(), cx);
        }
    }

    fn finish_thumbnail(
        &mut self,
        key: Key,
        picture: Picture,
        metadata: Metadata,
        cx: &mut Context<Self>,
    ) {
        if self.thumbnail_current(&key)
            && let Some(image) = self.live_artifacts.thumbnails.insert(
                key,
                picture,
                metadata,
                cx.background_executor().now(),
            )
        {
            cx.drop_image(image, None);
        }
        cx.notify();
    }

    pub(crate) fn handle_live_artifact_thumbnail_response(
        &mut self,
        row: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .live_artifacts
            .thumbnails
            .pending
            .take_if(|p| p.token == token)
        else {
            return;
        };
        let key = pending.key;
        if row != pending.row || self.active != row || !self.thumbnail_current(&key) {
            cx.notify();
            return;
        }
        let Capture {
            document, metadata, ..
        } = match result.and_then(|value| prepared(&key, value)) {
            Ok(doc) => doc,
            Err(code) => {
                self.finish_thumbnail(key, Err(code), Metadata::default(), cx);
                return;
            }
        };
        let zh = key.zh;
        let thread = key.thread;
        self.live_artifacts.thumbnails.rendering = Some(cx.spawn(async move |this, cx| {
            let picture = cx
                .background_executor()
                .spawn(async move {
                    frame_window::capture_png(document, VIEWPORT.0, VIEWPORT.1, zh)
                        .map_err(str::to_owned)
                        .and_then(|captured| thumbnail(&captured.png_bytes, thread))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.live_artifacts.thumbnails.rendering = None;
                app.finish_thumbnail(key, picture, metadata, cx);
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn key(version: u64) -> Key {
        Key {
            id: "page".into(),
            version,
            dark: false,
            zh: true,
            thread: false,
        }
    }

    #[test]
    fn rejects_unrelated_responses_and_unexpected_viewports() {
        let version = key(3);
        let capture = json!({
            "id": "page", "version": 3, "document": "<p>3</p>",
            "width": VIEWPORT.0, "height": VIEWPORT.1,
        });
        assert_eq!(
            prepared(&version, capture.clone()).unwrap().document,
            "<p>3</p>"
        );
        assert!(prepared(&key(2), capture.clone()).is_err());
        for (field, bad) in [
            ("id", json!("other")),
            ("width", json!(5000)),
            ("height", json!(0)),
        ] {
            let mut changed = capture.clone();
            changed[field] = bad;
            assert!(prepared(&version, changed).is_err());
        }
        let queue = Thumbnails {
            pending: Some(Pending {
                row: 1,
                token: 9,
                key: version,
            }),
            ..Default::default()
        };
        assert!(queue.busy());
        assert!(queue.matches_token(9));
        assert!(!queue.matches_token(0));
        assert!(!queue.matches_token(10));
    }

    #[test]
    fn thread_version_info_must_match_the_capture() {
        let key = Key {
            thread: true,
            ..key(2)
        };
        let mut capture = json!({
            "id":"page","version":2,"document":"<p>2</p>","width":1280,"height":800,
            "versionInfo":{"version":3,"createdAt":1000,"byAgent":true,"size":20,"note":"Update"}
        });
        assert!(prepared(&key, capture.clone()).is_err());
        capture["versionInfo"]["version"] = json!(2);
        let info = prepared(&key, capture)
            .unwrap()
            .metadata
            .version_info
            .unwrap();
        assert_eq!(info.created_at, 1000);
        assert_eq!(info.note.as_deref(), Some("Update"));
    }

    #[test]
    fn cache_keeps_visible_cards_and_separates_versions_and_themes() {
        let mut cache = Thumbnails::default();
        let start = Instant::now();
        for i in 0..CAPACITY as u64 {
            let _ = cache.insert(
                key(i),
                Err("not_found".into()),
                Metadata::default(),
                start + Duration::from_millis(i),
            );
        }
        let latest = start + Duration::from_secs(1);
        cache.entries[&key(0)].visible_at.set(latest);
        let dark = Key {
            dark: true,
            ..key(0)
        };
        let _ = cache.insert(
            dark.clone(),
            Err("not_found".into()),
            Metadata::default(),
            latest,
        );
        assert_eq!(cache.entries.len(), CAPACITY);
        assert!(cache.entries.contains_key(&dark));
        assert!(cache.entries.contains_key(&key(0)));
        assert!(!cache.entries.contains_key(&key(1)));
        assert!(!cache.entries.contains_key(&Key {
            zh: false,
            ..key(0)
        }));
    }

    #[test]
    fn offline_capture_is_scaled_and_converted_to_bgra() {
        let pixels =
            image::RgbaImage::from_pixel(VIEWPORT.0, VIEWPORT.1, image::Rgba([17, 39, 201, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let card = thumbnail(bytes.get_ref(), false).unwrap();
        let data = card.as_bytes(0).unwrap();
        assert_eq!(data.len(), (CARD.0 * CARD.1 * 4) as usize);
        assert_eq!(&data[..4], &[201, 39, 17, 255]);
        assert!(thumbnail(&bytes.get_ref()[..24], true).is_err());
        assert!(thumbnail(b"not PNG", false).is_err());
        let page = thumbnail(bytes.get_ref(), true).unwrap();
        assert_eq!(
            page.as_bytes(0).unwrap().len(),
            (VIEWPORT.0 * VIEWPORT.1 * 4) as usize
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the installed WebView2 runtime"]
    fn hidden_webview2_gallery_thumbnail_preserves_page_content() {
        let page = "<!doctype html><style>body{background:#1139c9}</style>";
        let png = frame_window::capture_png(page.into(), VIEWPORT.0, VIEWPORT.1, true).unwrap();
        let card = thumbnail(&png.png_bytes, false).unwrap();
        let data = card.as_bytes(0).unwrap();
        assert_eq!(&data[data.len() / 2..][..4], &[201, 57, 17, 255]);
    }
}
