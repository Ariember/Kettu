//! Read the text layer of a bounded document without parsing or inflating it on the host loop.
mod container;
mod text;

use crate::js_text::is_js_whitespace;
use container::MAX_STREAM_BYTES;
use napi::bindgen_prelude::{AsyncTask, Buffer, Env, Result, Task};
use napi_derive::napi;

const MAX_FILE_BYTES: usize = 25_000_000;
const MAX_PAGES: usize = 40;
const MAX_STREAMS: usize = MAX_PAGES * 128;
// Charge even streams without text, including failed attempts to inflate a stream.
const DECODE_BUDGET: usize = MAX_STREAM_BYTES * MAX_PAGES;
// Allow one entire Latin-1 stream expanded to UTF-8. Also account for the cost
// of constructing a JS value for each line before the host can redact it.
const TEXT_BUDGET: usize = 2 * MAX_STREAM_BYTES;
const LINE_OVERHEAD: usize = 64;

// ECMAScript whitespace in the Latin-1 range includes VT and NBSP.
fn space(byte: u8) -> bool {
    matches!(byte, b'\t'..=b'\r' | b' ' | 0xa0)
}

fn skip_space(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|&&b| space(b)).count()..]
}

// Only the host can apply its current redactor. Preserve complete text blocks
// and metadata candidates, never a prefix cut in the middle of a secret.
#[napi(object, object_from_js = false)]
pub struct PdfText {
    pub version: String,
    pub encrypted: bool,
    pub page_count: u32,
    pub title: Vec<String>,
    pub author: Vec<String>,
    pub pages: Vec<Vec<String>>,
    pub truncated: bool,
}

pub struct PdfTask(Buffer);

#[napi]
pub fn pdf_preview(bytes: Buffer) -> AsyncTask<PdfTask> {
    AsyncTask::new(PdfTask(bytes))
}

impl Task for PdfTask {
    type Output = Option<PdfText>;
    type JsValue = Option<PdfText>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(extract(&self.0))
    }

    fn resolve(&mut self, _env: Env, preview: Self::Output) -> Result<Self::JsValue> {
        Ok(preview)
    }
}

fn blank(line: &str) -> bool {
    line.chars().all(|ch| {
        is_js_whitespace(ch)
            || ch.is_control()
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn extract(bytes: &[u8]) -> Option<PdfText> {
    if bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    let header = container::header(bytes)?;
    let mut pdf = PdfText {
        version: header.version,
        encrypted: header.encrypted,
        page_count: header.page_count,
        title: Vec::new(),
        author: Vec::new(),
        pages: Vec::new(),
        truncated: header.page_count > MAX_PAGES as u32,
    };
    if !header.encrypted {
        pdf.title = text::info(bytes, b"Title");
        pdf.author = text::info(bytes, b"Author");
        extract_pages(bytes, &mut pdf, DECODE_BUDGET, TEXT_BUDGET);
    }
    Some(pdf)
}

fn extract_pages(bytes: &[u8], pdf: &mut PdfText, mut decode_left: usize, mut text_left: usize) {
    // Do not let a collection of tiny streams trigger unbounded decoder setup.
    for (index, stream) in container::streams(bytes).enumerate() {
        if pdf.pages.len() >= MAX_PAGES || decode_left == 0 || index >= MAX_STREAMS {
            pdf.truncated = true;
            break;
        }
        let decoded = match stream.decode() {
            Ok(None) => continue,
            Ok(Some(decoded)) => decoded,
            Err(()) => {
                decode_left = decode_left.saturating_sub(MAX_STREAM_BYTES);
                continue;
            }
        };
        let Some(left) = decode_left.checked_sub(decoded.len()) else {
            pdf.truncated = true;
            break;
        };
        decode_left = left;
        let mut lines = Vec::new();
        let complete = text::visit_lines(&decoded, |line| {
            if blank(&line) {
                return true;
            }
            let Some(left) = text_left.checked_sub(line.len() + LINE_OVERHEAD) else {
                return false;
            };
            text_left = left;
            lines.push(line);
            true
        });
        if !lines.is_empty() {
            pdf.pages.push(lines);
        }
        if !complete {
            pdf.truncated = true;
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "%PDF-1.7\n<</Type/Pages /Count 2 /Title (Spec) /Author (Writer)>>\n";
    const PAGE: &str = "<<>>stream\nBT (one) Tj ET BT (two) Tj ET\nendstream\n";

    #[test]
    fn encrypted_documents_never_expose_metadata_or_text() {
        let pdf = extract(format!("{HEAD}{PAGE}/Encrypt 9 0 R").as_bytes()).unwrap();
        assert!(pdf.encrypted);
        assert_eq!(pdf.version, "1.7");
        assert_eq!(pdf.page_count, 2);
        assert!(pdf.author.is_empty() && pdf.title.is_empty() && pdf.pages.is_empty());
    }

    #[test]
    fn limits_apply_to_complete_lines_and_all_decoded_streams() {
        let mut pdf = extract(HEAD.as_bytes()).unwrap();
        assert_eq!(pdf.author, ["Writer"]);
        assert_eq!(pdf.title, ["Spec"]);
        extract_pages(PAGE.as_bytes(), &mut pdf, DECODE_BUDGET, LINE_OVERHEAD + 5);
        assert!(pdf.truncated);
        assert_eq!(pdf.pages[0], ["one"]);
        let mut pdf = extract(HEAD.as_bytes()).unwrap();
        let streams = format!("<<>>stream\nno text\nendstream\n{PAGE}");
        extract_pages(streams.as_bytes(), &mut pdf, 7, TEXT_BUDGET);
        assert!(pdf.truncated && pdf.pages.is_empty());
        let broken = format!("<</Filter /FlateDecode>>stream\nbad\nendstream\n{PAGE}");
        let mut pdf = extract(HEAD.as_bytes()).unwrap();
        extract_pages(broken.as_bytes(), &mut pdf, MAX_STREAM_BYTES, TEXT_BUDGET);
        assert!(pdf.truncated && pdf.pages.is_empty());
    }

    #[test]
    fn skipped_streams_still_count_toward_the_scan_limit() {
        let image = "<</Subtype/Image>>stream\nx\nendstream\n";
        let bytes = format!("{HEAD}{}{PAGE}", image.repeat(MAX_STREAMS));
        let pdf = extract(bytes.as_bytes()).unwrap();
        assert!(pdf.pages.is_empty() && pdf.truncated);
    }

    #[test]
    fn blank_text_does_not_displace_visible_pages() {
        let hidden = "<<>>stream\nBT (\\000\\t ) Tj ET BT <feff202a2066> Tj ET\nendstream\n";
        for (n, truncated) in [(MAX_PAGES, false), (MAX_PAGES + 1, true)] {
            let bytes = format!("{HEAD}{hidden}{}", PAGE.repeat(n));
            let pdf = extract(bytes.as_bytes()).unwrap();
            assert_eq!(pdf.pages.len(), MAX_PAGES);
            assert_eq!(pdf.pages[0], ["one", "two"]);
            assert_eq!(pdf.truncated, truncated);
        }
    }
}
