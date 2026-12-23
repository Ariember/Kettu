//! Rich native preview models for Office documents (DOCX/XLSX/PPTX), PDF, audio, video,
//! outside-path inspection, and companion chat attachments.
use super::media_audio::{MAX_AUDIO_PREVIEW_BYTES, decode_audio_preview};
use crate::base64::decode_base64;
use gpui::SharedString;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OfficeArtifactFormat {
    Docx,
    Pptx,
    Xlsx,
    Csv,
}

impl OfficeArtifactFormat {
    pub(crate) fn kind_label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Docx, true) => "文档",
            (Self::Docx, false) => "Document",
            (Self::Pptx, true) => "幻灯片",
            (Self::Pptx, false) => "Slides",
            (Self::Xlsx | Self::Csv, true) => "电子表格",
            (Self::Xlsx | Self::Csv, false) => "Sheet",
        }
    }
}

pub(crate) fn office_artifact_format(path: &str) -> Option<OfficeArtifactFormat> {
    let (_, ext) = path.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "docx" => Some(OfficeArtifactFormat::Docx),
        "pptx" => Some(OfficeArtifactFormat::Pptx),
        "xlsx" => Some(OfficeArtifactFormat::Xlsx),
        "csv" => Some(OfficeArtifactFormat::Csv),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct DocxBlock {
    #[serde(default)]
    pub heading: u8,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocxPreview {
    pub size: u64,
    pub blocks: Vec<DocxBlock>,
    pub tables: Vec<Vec<Vec<String>>>,
    pub headings: usize,
    pub table_count: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SheetPreview {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    #[serde(default)]
    pub total_rows: usize,
    #[serde(default)]
    pub total_cols: usize,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct XlsxPreview {
    pub size: u64,
    pub sheets: Vec<SheetPreview>,
    pub active_sheet: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct SlidePreview {
    #[allow(dead_code)]
    pub index: usize,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub blocks: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PptxPreview {
    pub size: u64,
    pub slides: Vec<SlidePreview>,
    pub total_slides: usize,
    pub active_slide: usize,
    pub show_notes: bool,
    pub truncated: bool,
}

impl PptxPreview {
    pub(crate) fn step_slide(&mut self, forward: bool) {
        let len = self.slides.len();
        if len == 0 {
            self.active_slide = 0;
            return;
        }
        if forward {
            if self.active_slide + 1 < len {
                self.active_slide += 1;
            }
        } else {
            self.active_slide = self.active_slide.saturating_sub(1);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OfficeDoc {
    Docx(DocxPreview),
    Xlsx(XlsxPreview),
    Pptx(PptxPreview),
}

impl OfficeDoc {
    pub(crate) fn format(&self) -> OfficeArtifactFormat {
        match self {
            Self::Docx(_) => OfficeArtifactFormat::Docx,
            Self::Xlsx(_) => OfficeArtifactFormat::Xlsx,
            Self::Pptx(_) => OfficeArtifactFormat::Pptx,
        }
    }

    pub(crate) fn size(&self) -> u64 {
        match self {
            Self::Docx(d) => d.size,
            Self::Xlsx(x) => x.size,
            Self::Pptx(p) => p.size,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct PdfPage {
    pub number: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PdfDoc {
    pub size: u64,
    pub version: Option<SharedString>,
    pub title: Option<SharedString>,
    pub author: Option<SharedString>,
    pub page_count: usize,
    pub pages: Vec<PdfPage>,
    pub active_page: usize,
    pub encrypted: bool,
    pub truncated: bool,
}

impl PdfDoc {
    pub(crate) fn step_page(&mut self, forward: bool) {
        let len = self.pages.len();
        if len == 0 {
            self.active_page = 0;
            return;
        }
        if forward {
            if self.active_page + 1 < len {
                self.active_page += 1;
            }
        } else {
            self.active_page = self.active_page.saturating_sub(1);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AudioDoc {
    pub mime_type: SharedString,
    pub size: u64,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub peaks: Vec<f32>,
    pub wav: Arc<[u8]>,
    pub clipped: bool,
    pub playing_seq: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VideoDoc {
    pub mime_type: SharedString,
    pub size: u64,
    pub dimensions: Option<(u32, u32)>,
    pub duration_ms: Option<u64>,
    pub video_codec: Option<SharedString>,
    pub audio_codec: Option<SharedString>,
    pub container: SharedString,
}

pub(crate) fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

pub(crate) fn decode_audio_wire(mime_type: String, size: u64, data: String) -> Option<AudioDoc> {
    let raw = decode_base64(&data, MAX_AUDIO_PREVIEW_BYTES)?;
    let decoded = decode_audio_preview(raw)?;
    Some(AudioDoc {
        mime_type: mime_type.into(),
        size,
        duration_ms: decoded.duration_ms,
        sample_rate: decoded.sample_rate,
        channels: decoded.channels,
        peaks: decoded.peaks,
        wav: decoded.wav,
        clipped: decoded.clipped,
        playing_seq: None,
    })
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttachmentMeta {
    pub path: String,
    #[serde(default)]
    pub absolute_path: Option<String>,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub is_directory: bool,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub embed_mode: String,
    #[serde(default)]
    pub within_limit: bool,
    #[serde(default)]
    pub local_openable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_duration_handles_minutes_and_hours() {
        assert_eq!(format_duration_ms(0), "00:00");
        assert_eq!(format_duration_ms(4_500), "00:04");
        assert_eq!(format_duration_ms(125_000), "02:05");
        assert_eq!(format_duration_ms(3_661_000), "1:01:01");
    }

    #[test]
    fn pdf_and_pptx_step_clamps_bounds() {
        let mut pdf = PdfDoc {
            size: 100,
            version: Some("1.7".into()),
            title: None,
            author: None,
            page_count: 2,
            pages: vec![
                PdfPage {
                    number: 1,
                    text: "p1".into(),
                },
                PdfPage {
                    number: 2,
                    text: "p2".into(),
                },
            ],
            active_page: 0,
            encrypted: false,
            truncated: false,
        };
        pdf.step_page(false);
        assert_eq!(pdf.active_page, 0);
        pdf.step_page(true);
        assert_eq!(pdf.active_page, 1);
        pdf.step_page(true);
        assert_eq!(pdf.active_page, 1);

        let mut pptx = PptxPreview {
            size: 100,
            slides: vec![
                SlidePreview {
                    index: 1,
                    title: Some("A".into()),
                    blocks: vec![],
                    notes: None,
                },
                SlidePreview {
                    index: 2,
                    title: Some("B".into()),
                    blocks: vec![],
                    notes: None,
                },
            ],
            total_slides: 2,
            active_slide: 0,
            show_notes: false,
            truncated: false,
        };
        pptx.step_slide(true);
        assert_eq!(pptx.active_slide, 1);
        pptx.step_slide(false);
        assert_eq!(pptx.active_slide, 0);
    }

    #[test]
    fn office_artifact_format_classifies_supported_extensions() {
        assert_eq!(
            office_artifact_format("docs/a.DOCX"),
            Some(OfficeArtifactFormat::Docx)
        );
        assert_eq!(
            office_artifact_format("deck.pptx"),
            Some(OfficeArtifactFormat::Pptx)
        );
        assert_eq!(
            office_artifact_format("data.xlsx"),
            Some(OfficeArtifactFormat::Xlsx)
        );
        assert_eq!(
            office_artifact_format("table.csv"),
            Some(OfficeArtifactFormat::Csv)
        );
        assert_eq!(office_artifact_format("spec.pdf"), None);
    }
}
