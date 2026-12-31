//! A byte-only file preview viewer. The document cannot select files, inspect paths,
//! navigate away or invoke host actions.
use super::{
    Document, MediaKind,
    frame_window::{self, PreviewWindowEvent, WindowGuard},
    parse_root_file_tab_id,
};
use crate::Workbench;
use gpui::{Context, Task};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const PART: u64 = 512 * 1024;
pub(crate) const PLAYER_LIMIT: u64 = 128 * 1024 * 1024;
const PDF_LIMIT: u64 = 25_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Audio,
    Video,
    Pdf,
}

impl Kind {
    pub(crate) fn for_document(doc: &Document) -> Option<Self> {
        let (kind, size) = match doc {
            Document::Audio(a) => (Self::Audio, a.size),
            Document::Video(v) => (Self::Video, v.size),
            Document::Pdf(p) => (Self::Pdf, p.size),
            Document::Media(m) => (
                match m.media_kind {
                    MediaKind::Audio => Self::Audio,
                    MediaKind::Video => Self::Video,
                    MediaKind::Document if m.mime_type == "application/pdf" => Self::Pdf,
                    _ => return None,
                },
                m.size,
            ),
            _ => return None,
        };
        (size > 0 && size <= kind.limit()).then_some(kind)
    }
    fn limit(self) -> u64 {
        if self == Self::Pdf {
            PDF_LIMIT
        } else {
            PLAYER_LIMIT
        }
    }
    fn accepts(self, mime: &str) -> bool {
        match self {
            Self::Pdf => mime == "application/pdf",
            Self::Audio => matches!(
                mime,
                "audio/mpeg"
                    | "audio/mp4"
                    | "audio/wav"
                    | "audio/aac"
                    | "audio/ogg"
                    | "audio/flac"
                    | "audio/webm"
            ),
            Self::Video => matches!(
                mime,
                "video/mp4" | "video/quicktime" | "video/webm" | "video/x-matroska"
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    stream: String,
    offset: u64,
    size: u64,
    end: u64,
    mime_type: String,
    data: String,
}

#[derive(Default)]
struct Transfer {
    offset: u64,
    info: Option<(String, u64, String)>,
}

impl Transfer {
    fn accept(&mut self, kind: Kind, part: &Part) -> bool {
        if part.size == 0
            || part.size > kind.limit()
            || self.offset != part.offset
            || part.offset >= part.size
            || part.end != (part.offset + PART).min(part.size)
            || !kind.accepts(&part.mime_type)
            || part.stream.len() != 36
            || part.data.len() as u64 != (part.end - part.offset).div_ceil(3) * 4
        {
            return false;
        }
        let info = (part.stream.clone(), part.size, part.mime_type.clone());
        if self.info.as_ref().is_some_and(|old| *old != info) {
            return false;
        }
        self.info = Some(info);
        self.offset = part.end;
        true
    }
}

pub(crate) struct Viewer {
    pub(crate) id: usize,
    pub(crate) project: String,
    pub(crate) path: String,
    pub(crate) kind: Kind,
    pub(crate) guard: Option<Arc<WindowGuard>>,
    generation: u64,
    pending: Option<u32>,
    transfer: Transfer,
    _events: Task<()>,
}

impl Viewer {
    pub(crate) fn accepts(&self, id: usize, token: u32) -> bool {
        self.id == id && self.pending == Some(token)
    }
}

fn document(kind: Kind, dark: bool, zh: bool, token: &str) -> String {
    let mut html = include_str!("viewer.html")
        .split_once("</body>")
        .expect("viewer shell contains body")
        .0
        .replace("{{lang}}", if zh { "zh-CN" } else { "en" })
        .replace("{{theme}}", if dark { "dark" } else { "light" })
        .replace("{{token}}", token);
    if kind == Kind::Pdf {
        // Ship Mozilla's unmodified modules and their license with the offline document.
        // Preloading the worker allows PDF.js to run without a Worker or network access.
        html.push_str("<script type=\"text/plain\">");
        html.push_str(include_str!("../../../../node_modules/pdfjs-dist/LICENSE"));
        for script in [
            include_str!("../../../../node_modules/pdfjs-dist/legacy/build/pdf.worker.min.mjs"),
            include_str!("../../../../node_modules/pdfjs-dist/legacy/build/pdf.min.mjs"),
        ] {
            html.push_str("</script><script type=\"module\">");
            html.push_str(script);
            html.push('\n');
        }
        html.push_str("</script>");
    }
    html.push_str("<script type=\"module\">startViewer()</script></body></html>");
    html
}

impl Workbench {
    pub(crate) fn open_file_viewer(
        &mut self,
        index: usize,
        path: String,
        kind: Kind,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.file_project_index() != Some(index) || self.demo {
            return;
        }
        let Some(ws) = self.live_files.projects.get(&index) else {
            return;
        };
        if ws.agent_tabs.contains(&path)
            || ws.documents.get(&path).and_then(Kind::for_document) != Some(kind)
        {
            return;
        }
        let id = self.active;
        let Some(project) = self.sessions[id].workspace_folder().map(str::to_owned) else {
            return;
        };
        self.live_files.viewer = None;
        super::stop_audio_preview_playback();
        let dark = self.theme.dark;
        let zh = self.theme.zh;
        let generation = fastrand::u64(..);
        let opening = cx.background_executor().spawn(async move {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
            let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
            let html = document(kind, dark, zh, &token);
            let title = if zh {
                "Oinas · 文件预览"
            } else {
                "Oinas · File preview"
            };
            frame_window::open(title.into(), html, token, zh)
        });
        let events = cx.spawn(async move |this, cx| {
            let Ok((guard, rx)) = opening.await else {
                let _ = this.update(cx, |this, cx| this.close_file_viewer(generation, true, cx));
                return;
            };
            if !this
                .update(cx, |this, cx| {
                    let Some(viewer) = this
                        .live_files
                        .viewer
                        .as_mut()
                        .filter(|v| v.generation == generation)
                    else {
                        return false;
                    };
                    viewer.guard = Some(Arc::new(guard));
                    cx.notify();
                    true
                })
                .unwrap_or(false)
            {
                return;
            }
            while let Ok(event) = rx.recv().await {
                match event {
                    PreviewWindowEvent::Live => {
                        if this
                            .update(cx, |this, cx| this.request_viewer_part(generation, cx))
                            .is_err()
                        {
                            return;
                        }
                    }
                    PreviewWindowEvent::Closed => {
                        let _ = this
                            .update(cx, |this, cx| this.close_file_viewer(generation, false, cx));
                        return;
                    }
                    PreviewWindowEvent::Error(_) => {
                        let _ = this
                            .update(cx, |this, cx| this.close_file_viewer(generation, true, cx));
                        return;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| this.close_file_viewer(generation, true, cx));
        });
        self.live_files.viewer = Some(Viewer {
            id,
            project,
            path,
            kind,
            generation,
            guard: None,
            pending: None,
            transfer: Transfer::default(),
            _events: events,
        });
        cx.notify();
    }

    fn close_file_viewer(&mut self, generation: u64, failed: bool, cx: &mut Context<Self>) {
        if !self
            .live_files
            .viewer
            .as_ref()
            .is_some_and(|v| v.generation == generation)
        {
            return;
        }
        self.live_files.viewer = None;
        if failed {
            self.notice(
                self.theme.tr(
                    "Could not load the file preview. Check the file and try again.",
                    "无法加载文件预览，请检查文件后重试。",
                ),
                cx,
            );
        }
        cx.notify();
    }

    fn request_viewer_part(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(v) = self
            .live_files
            .viewer
            .as_ref()
            .filter(|v| v.generation == generation)
        else {
            return;
        };
        let transfer = &v.transfer;
        if v.pending.is_some()
            || transfer
                .info
                .as_ref()
                .is_some_and(|(_, size, _)| transfer.offset >= *size)
        {
            return;
        }
        let parsed = parse_root_file_tab_id(&v.project, &v.path);
        let mut data = json!({"action":"viewerPart","project":v.project,"path":parsed.path,"offset":transfer.offset,"stream": transfer.info.as_ref().map(|s| &s.0)});
        if parsed.is_external {
            data["root"] = json!(parsed.root)
        }
        if let Some(token) = self.send_service("files", v.id, data, cx) {
            if let Some(v) = &mut self.live_files.viewer {
                v.pending = Some(token)
            }
        } else {
            self.close_file_viewer(generation, true, cx);
        }
    }

    pub(crate) fn receive_viewer_part(
        &mut self,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = &mut self.live_files.viewer else {
            return;
        };
        let generation = v.generation;
        v.pending = None;
        let Some(part) = result
            .ok()
            .and_then(|value| serde_json::from_value::<Part>(value).ok())
            .filter(|p| v.transfer.accept(v.kind, p))
        else {
            self.close_file_viewer(generation, true, cx);
            return;
        };
        let Some(guard) = v.guard.clone() else { return };
        let send = cx.background_executor().spawn(async move {
            guard.tell(&json!({"mime":part.mime_type,"offset":part.offset,"end":part.end,"size":part.size,"data":part.data}))
        });
        cx.spawn(async move |this, cx| {
            if !send.await {
                let _ = this.update(cx, |this, cx| this.close_file_viewer(generation, true, cx));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn recv(rx: &async_channel::Receiver<PreviewWindowEvent>) -> PreviewWindowEvent {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            match rx.try_recv() {
                Ok(event) => return event,
                Err(async_channel::TryRecvError::Closed) => panic!("viewer closed"),
                _ => assert!(Instant::now() < deadline, "viewer timed out"),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires Windows Evergreen WebView2 Runtime"]
    fn hidden_webview2_plays_audio_from_viewer_part() {
        let token = "b".repeat(64);
        let html = document(Kind::Audio, true, true, &token).replace(
            "player.src = url",
            r#"
            let advanced = false
            player.muted = true
            player.addEventListener('timeupdate', () => { advanced ||= player.currentTime > 0 })
            player.addEventListener('ended', () => {
                send(advanced && player.controls && player.duration === 1 ? 'closed' : 'error')
            })
            player.addEventListener('error', () => send('error'))
            player.addEventListener('loadedmetadata', () => send('live'), { once: true })
            document.addEventListener('click', () => player.play().catch(() => send('error')), { once: true })
            player.src = url"#,
        );
        let (guard, rx) = frame_window::open("test".into(), html, token, true).unwrap();
        assert_eq!(recv(&rx), PreviewWindowEvent::Live);
        // One second of mono silence at 8 kHz, 8-bit unsigned PCM.
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0".to_vec();
        wav.resize(44 + 8000, 128);
        assert!(guard.tell(&json!({
            "mime":"audio/wav","size":wav.len(),"offset":0,"end":wav.len(),
            "data":crate::base64::encode_base64(&wav)
        })));
        // WebView2 requires user activation to play audio, even when muted.
        assert_eq!(recv(&rx), PreviewWindowEvent::Live);
        guard.click_for_test();
        assert_eq!(recv(&rx), PreviewWindowEvent::Closed);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires Windows Evergreen WebView2 Runtime"]
    fn hidden_webview2_renders_pdf_page_from_viewer_part() {
        let token = "a".repeat(64);
        let html = document(Kind::Pdf, false, false, &token).replace(
            "startViewer()</script>",
            r#"
            new MutationObserver(() => {
                const canvas = document.querySelector('canvas')
                if (canvas && canvas.width && canvas.height) send('closed')
                else if (statusLine.textContent.includes('Unable')) send('error')
            }).observe(main, {childList:true,subtree:true})
            startViewer()</script>"#,
        );
        let (guard, rx) = frame_window::open("test".into(), html, token, false).unwrap();
        assert_eq!(recv(&rx), PreviewWindowEvent::Live);
        let mut pdf = String::from("%PDF-1.4\n");
        let mut xref = String::from("xref\n0 4\n0000000000 65535 f \n");
        for (index, object) in [
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 240 360] /Resources <<>>>>",
        ]
        .into_iter()
        .enumerate()
        {
            xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
        }
        pdf.push_str(&format!(
            "{xref}trailer\n<</Size 4 /Root 1 0 R>>\nstartxref\n{}\n%%EOF\n",
            pdf.len()
        ));
        assert!(guard.tell(&json!({"mime":"application/pdf","size":pdf.len(),"offset":0,"end":pdf.len(),"data":crate::base64::encode_base64(pdf.as_bytes())})));
        assert_eq!(recv(&rx), PreviewWindowEvent::Closed);
    }

    #[test]
    fn document_embeds_csp_and_parameters_without_pdf_bundle_for_media() {
        let token = "c".repeat(64);
        let html = document(Kind::Audio, true, true, &token);
        assert!(html.contains("<html lang=\"zh-CN\">"));
        assert!(html.contains("color-scheme: dark"));
        assert!(html.contains(&format!("const token = '{token}'")));
        assert!(html.contains("default-src 'none'"));
        assert!(html.ends_with("<script type=\"module\">startViewer()</script></body></html>"));
        assert!(!html.contains("<script type=\"text/plain\">"));
    }

    #[test]
    fn rejects_cross_file_or_replayed_parts() {
        let mut transfer = Transfer::default();
        let mut part = Part {
            stream: "a".repeat(36),
            size: 4,
            offset: 0,
            end: 4,
            mime_type: "audio/wav".into(),
            data: "QUJDRA==".into(),
        };
        assert!(!transfer.accept(Kind::Pdf, &part));
        assert!(transfer.accept(Kind::Audio, &part));
        assert!(!transfer.accept(Kind::Audio, &part));
        part.stream = "b".repeat(36);
        part.offset = 4;
        part.end = 8;
        part.size = 8;
        assert!(!transfer.accept(Kind::Audio, &part));
    }
}
