//! Pure-Rust offline frame & thumbnail capture document builder for `openFrame` and
//! `prepareCapture`.
//!
//! Mirrors `native/desktop/preview/live-artifact-frame.ts` and `live-artifacts.ts`
//! (`openArtifactFrame`, `prepareArtifactCapture`) with strict CSP, `srcdoc` neutralization,
//! local asset inlining, Markdown/Slides/Sheet/Diagram HTML rendering, and authenticated
//! `bridgeToken` parent shell.

use std::collections::HashMap;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::content::{
    extract_sheet_content, extract_slides_content, read_canvas_overview, sanitize_thread_wire,
};
use super::db;
use super::diagram::{diagram_cover, parse_diagram_ref, resolve_embedded_diagram_svg};
use super::html::{inspect_html_source, utf16_offset_of_byte};
use super::state::{ProfileContext, read_content_bytes};
use super::types::*;

const ARTIFACT_FRAME_WINDOW_MAX_BYTES: usize = 12 * 1024 * 1024;
const ARTIFACT_FRAME_MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_CAPTURE_WIDTH: i64 = 1_280;
const DEFAULT_CAPTURE_HEIGHT: i64 = 860;

const PARENT_SHELL_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; worker-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'";

const INNER_FRAME_CSP: &str = "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' data: blob:; style-src 'unsafe-inline' data: blob:; font-src data: blob:; img-src data: blob:; media-src data: blob:; connect-src data: blob:; worker-src blob:; object-src 'none'; form-action 'none'; base-uri 'none'";

const IFRAME_ALLOW_DENY: &str = "accelerometer 'none'; autoplay 'none'; bluetooth 'none'; camera 'none'; clipboard-read 'none'; clipboard-write 'none'; display-capture 'none'; encrypted-media 'none'; fullscreen 'none'; geolocation 'none'; gyroscope 'none'; hid 'none'; magnetometer 'none'; microphone 'none'; midi 'none'; payment 'none'; picture-in-picture 'none'; publickey-credentials-get 'none'; screen-wake-lock 'none'; serial 'none'; usb 'none'; xr-spatial-tracking 'none'";

fn random_hex(bytes_len: usize) -> Result<String, &'static str> {
    let mut buf = vec![0u8; bytes_len];
    getrandom::fill(&mut buf).map_err(|_| "request_failed")?;
    let mut out = String::with_capacity(bytes_len * 2);
    for b in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn safe_inline_json(value: &Value) -> Result<String, &'static str> {
    let raw = serde_json::to_string(value).map_err(|_| "request_failed")?;
    Ok(raw
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

fn theme_css_vars(dark: bool) -> &'static str {
    if dark {
        "--bg-app:#141416;--bg-sidebar:#19191b;--bg-surface:#212124;--bg-subtle:#2b2c30;--bg-hover:#323338;--bg-code-block:#1b1c20;--text-primary:#e6e6e8;--text-secondary:#a8a8ae;--text-tertiary:#7e7e85;--border-subtle:#2e2f34;--border-default:#3e4047;--primary-from:#4f78bd;--primary-foreground:#ffffff;--control-on:#5e8ce0;--success:#458a67;--danger:#d96b60;--font-sans:-apple-system,BlinkMacSystemFont,'Segoe UI',system-ui,sans-serif;--font-mono:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace"
    } else {
        "--bg-app:#ffffff;--bg-sidebar:#f7f7f8;--bg-surface:#ffffff;--bg-subtle:#f1f2f4;--bg-hover:#e8eaee;--bg-code-block:#f3f4f6;--text-primary:#1f2328;--text-secondary:#59636e;--text-tertiary:#818b98;--border-subtle:#e5e7eb;--border-default:#d0d7de;--primary-from:#2563eb;--primary-foreground:#ffffff;--control-on:#2563eb;--success:#1a7f37;--danger:#cf222e;--font-sans:-apple-system,BlinkMacSystemFont,'Segoe UI',system-ui,sans-serif;--font-mono:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace"
    }
}

fn legacy_page_css(group: i64, index: i64) -> String {
    let g = group.clamp(0, 9999);
    let idx = index.clamp(1, 9999);
    let page = format!(":nth-child({idx} of [data-page])");
    let reset = "html,body{margin:0!important;padding:0!important}";
    if g == 0 {
        format!(
            "{reset}body>:not({page}){{display:none!important}}body>{page}{{margin:0!important}}"
        )
    } else {
        let row = format!(":nth-child({g} of [data-page-group])");
        format!(
            "{reset}body>:not({row}){{display:none!important}}body>{row}{{display:contents!important}}body>{row}>:not({page}){{display:none!important}}body>{row}>{page}{{margin:0!important}}"
        )
    }
}

fn inject_before_head_end(html: &str, snippet: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let at = lower
        .find("</head")
        .or_else(|| lower.find("<body"))
        .unwrap_or(0);
    let mut out = String::with_capacity(html.len() + snippet.len());
    out.push_str(&html[..at]);
    out.push_str(snippet);
    out.push_str(&html[at..]);
    out
}

fn inject_after_doctype(html: &str, snippet: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let at = if let Some(pos) = lower.find("<!doctype") {
        lower[pos..].find('>').map(|rel| pos + rel + 1).unwrap_or(0)
    } else {
        0
    };
    let mut out = String::with_capacity(html.len() + snippet.len());
    out.push_str(&html[..at]);
    out.push_str(snippet);
    out.push_str(&html[at..]);
    out
}

fn neutralize_srcdoc(html: &str) -> String {
    let re = regex::Regex::new("(?i)srcdoc").unwrap();
    re.replace_all(html, "srcdoc_").into_owned()
}

fn resolve_relative_asset(base_path: &str, raw_ref: &str) -> Option<String> {
    let trimmed = raw_ref.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with('/')
        || trimmed.contains(':')
        || trimmed.contains('\\')
    {
        return None;
    }
    let clean = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let mut parts: Vec<&str> = match base_path.rfind('/') {
        Some(idx) => base_path[..idx]
            .split('/')
            .filter(|s| !s.is_empty())
            .collect(),
        None => Vec::new(),
    };
    for seg in clean.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop()?;
        } else {
            parts.push(seg);
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if artifact_path_problem(&joined).is_some() {
        return None;
    }
    Some(joined)
}

fn encode_data_url(bytes: &[u8], mime: &str) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

fn inline_local_assets(
    profile: &Path,
    found: &FoundVersion,
    base_path: &str,
    html: &str,
) -> String {
    let file_map: HashMap<&str, &StoredFile> =
        found.files.iter().map(|f| (f.path.as_str(), f)).collect();

    // Inline <link rel="stylesheet" href="...">
    let link_re = regex::Regex::new(
        r#"(?is)<link\b[^>]*rel\s*=\s*["']stylesheet["'][^>]*href\s*=\s*["']([^"']+)["'][^>]*>"#,
    )
    .unwrap();
    let mut out = link_re
        .replace_all(html, |caps: &regex::Captures<'_>| {
            let whole = caps.get(0).map_or("", |m| m.as_str());
            let href = caps.get(1).map_or("", |m| m.as_str());
            if let Some(rel) = resolve_relative_asset(base_path, href)
                && let Some(entry) = file_map.get(rel.as_str())
                && entry.size.max(0) as usize <= ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES
                && let Ok(bytes) =
                    read_content_bytes(profile, &entry.hash, ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES)
            {
                let css = String::from_utf8_lossy(&bytes);
                return format!("<style>{}</style>", css.replace("</style", "<\\/style"));
            }
            whole.to_owned()
        })
        .into_owned();

    // Inline <script src="..."></script>
    let script_re = regex::Regex::new(
        r#"(?is)<script\b([^>]*?)\bsrc\s*=\s*["']([^"']+)["']([^>]*)>\s*</script\s*>"#,
    )
    .unwrap();
    out = script_re
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let whole = caps.get(0).map_or("", |m| m.as_str());
            let pre = caps.get(1).map_or("", |m| m.as_str());
            let src = caps.get(2).map_or("", |m| m.as_str());
            let post = caps.get(3).map_or("", |m| m.as_str());
            if let Some(rel) = resolve_relative_asset(base_path, src)
                && let Some(entry) = file_map.get(rel.as_str())
                && entry.size.max(0) as usize <= ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES
                && let Ok(bytes) =
                    read_content_bytes(profile, &entry.hash, ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES)
            {
                let js = String::from_utf8_lossy(&bytes);
                return format!(
                    "<script{pre}{post}>{}</script>",
                    js.replace("</script", "<\\/script")
                );
            }
            whole.to_owned()
        })
        .into_owned();

    // Inline <img src="..."> data URLs for local image files.
    let img_re = regex::Regex::new(r#"(?is)(<img\b[^>]*?\bsrc\s*=\s*)(["'])([^"']+)["']"#).unwrap();
    out = img_re
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let whole = caps.get(0).map_or("", |m| m.as_str());
            let prefix = caps.get(1).map_or("", |m| m.as_str());
            let quote = caps.get(2).map_or("\"", |m| m.as_str());
            let src = caps.get(3).map_or("", |m| m.as_str());
            if let Some(rel) = resolve_relative_asset(base_path, src)
                && let Some(entry) = file_map.get(rel.as_str())
                && entry.size.max(0) as usize <= ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES
                && let Ok(bytes) =
                    read_content_bytes(profile, &entry.hash, ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES)
            {
                let url = encode_data_url(&bytes, artifact_file_type(&rel));
                return format!("{prefix}{quote}{url}{quote}");
            }
            whole.to_owned()
        })
        .into_owned();

    out
}

fn format_inline_md(raw: &str) -> String {
    let escaped = escape_html(raw);
    let code_re = regex::Regex::new(r"`([^`]+)`").unwrap();
    let s = code_re.replace_all(&escaped, "<code>$1</code>");
    let bold_re = regex::Regex::new(r"\*\*([^*]+)\*\*").unwrap();
    let s = bold_re.replace_all(&s, "<strong>$1</strong>");
    let em_re = regex::Regex::new(r"\*([^*]+)\*").unwrap();
    em_re.replace_all(&s, "<em>$1</em>").into_owned()
}

fn render_document_html(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    found: &FoundVersion,
    markdown: &str,
    title: &str,
    dark: bool,
) -> Result<String, &'static str> {
    let file_map: HashMap<&str, &StoredFile> =
        found.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let img_re = regex::Regex::new(r"!\[([^\]]*)\]\(([^)\s]+)\)").unwrap();
    let mut image_chars = 0usize;

    let mut render_inline = |raw: &str| -> Result<String, &'static str> {
        let mut out = String::new();
        let mut cursor = 0usize;
        for cap in img_re.captures_iter(raw) {
            let whole = cap.get(0).unwrap();
            out.push_str(&format_inline_md(&raw[cursor..whole.start()]));
            let alt = escape_html(cap.get(1).map_or("", |m| m.as_str()));
            let raw_target = cap.get(2).map_or("", |m| m.as_str());
            let data_url = if let Some((ref_id, page_id)) = parse_diagram_ref(raw_target) {
                resolve_embedded_diagram_svg(
                    profile,
                    conn,
                    ctx,
                    &found.artifact.project,
                    &ref_id,
                    page_id.as_deref(),
                    dark,
                )
                .map(|svg| encode_data_url(svg.as_bytes(), "image/svg+xml"))
            } else {
                let clean = raw_target
                    .trim_start_matches("./")
                    .split(['?', '#'])
                    .next()
                    .unwrap_or("");
                file_map.get(clean).and_then(|entry| {
                    if entry.size.max(0) as usize > ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES {
                        return None;
                    }
                    let bytes = read_content_bytes(
                        profile,
                        &entry.hash,
                        ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES,
                    )
                    .ok()?;
                    Some(encode_data_url(&bytes, artifact_file_type(&entry.path)))
                })
            };
            if let Some(url) = data_url {
                image_chars = image_chars.saturating_add(url.len());
                if image_chars > ARTIFACT_FRAME_WINDOW_MAX_BYTES {
                    return Err("text_too_long");
                }
                out.push_str(&format!(
                    "<img class=\"kd-img\" src=\"{}\" alt=\"{alt}\" />",
                    escape_html(&url)
                ));
            } else {
                let fallback = if alt.is_empty() {
                    escape_html(raw_target)
                } else {
                    alt
                };
                out.push_str(&format!(
                    "<span class=\"kd-img-missing\">[{fallback}]</span>"
                ));
            }
            cursor = whole.end();
        }
        out.push_str(&format_inline_md(&raw[cursor..]));
        Ok(out)
    };

    let mut parts: Vec<String> = Vec::new();
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut byte_pos = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        let raw_line = lines[i];
        let line_start_u16 = utf16_offset_of_byte(markdown, byte_pos);
        byte_pos += raw_line.len() + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = escape_html(rest.trim());
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() {
                let cur = lines[i];
                byte_pos += cur.len() + 1;
                let ctrim = cur.strip_suffix('\r').unwrap_or(cur);
                if ctrim.trim().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(ctrim);
                i += 1;
            }
            parts.push(format!(
                "<pre data-kettu-src=\"{line_start_u16}\" data-lang=\"{lang}\"><code>{}</code></pre>",
                escape_html(&code_lines.join("\n"))
            ));
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            let html = render_inline(trimmed[hashes + 1..].trim())?;
            parts.push(format!(
                "<h{hashes} data-kettu-src=\"{line_start_u16}\">{html}</h{hashes}>"
            ));
            i += 1;
            continue;
        }
        if trimmed.len() >= 3
            && (trimmed.bytes().all(|b| b == b'-')
                || trimmed.bytes().all(|b| b == b'*')
                || trimmed.bytes().all(|b| b == b'_'))
        {
            parts.push(format!("<hr data-kettu-src=\"{line_start_u16}\" />"));
            i += 1;
            continue;
        }
        if trimmed.starts_with('>') {
            let mut qlines = vec![trimmed.trim_start_matches('>').trim_start().to_owned()];
            i += 1;
            while i < lines.len() {
                let nxt = lines[i].strip_suffix('\r').unwrap_or(lines[i]).trim();
                if !nxt.starts_with('>') {
                    break;
                }
                byte_pos += lines[i].len() + 1;
                qlines.push(nxt.trim_start_matches('>').trim_start().to_owned());
                i += 1;
            }
            let html = render_inline(&qlines.join(" "))?;
            parts.push(format!(
                "<blockquote data-kettu-src=\"{line_start_u16}\">{html}</blockquote>"
            ));
            continue;
        }
        let is_ul =
            trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ");
        let ol_dot = trimmed
            .find(". ")
            .filter(|&d| d > 0 && d <= 4 && trimmed[..d].bytes().all(|b| b.is_ascii_digit()));
        if is_ul || ol_dot.is_some() {
            let ordered = ol_dot.is_some();
            let first_text = if let Some(d) = ol_dot {
                &trimmed[d + 2..]
            } else {
                &trimmed[2..]
            };
            let mut items = vec![format!("<li>{}</li>", render_inline(first_text)?)];
            i += 1;
            while i < lines.len() {
                let nxt = lines[i].strip_suffix('\r').unwrap_or(lines[i]).trim();
                let next_text = if ordered {
                    nxt.find(". ")
                        .filter(|&d| {
                            d > 0 && d <= 4 && nxt[..d].bytes().all(|b| b.is_ascii_digit())
                        })
                        .map(|d| &nxt[d + 2..])
                } else if nxt.starts_with("- ") || nxt.starts_with("* ") || nxt.starts_with("+ ") {
                    Some(&nxt[2..])
                } else {
                    None
                };
                let Some(nt) = next_text else {
                    break;
                };
                byte_pos += lines[i].len() + 1;
                items.push(format!("<li>{}</li>", render_inline(nt)?));
                i += 1;
            }
            let tag = if ordered { "ol" } else { "ul" };
            parts.push(format!(
                "<{tag} data-kettu-src=\"{line_start_u16}\">{}</{tag}>",
                items.join(" ")
            ));
            continue;
        }

        let mut para = vec![trimmed.to_owned()];
        i += 1;
        while i < lines.len() {
            let nxt = lines[i].strip_suffix('\r').unwrap_or(lines[i]).trim();
            if nxt.is_empty()
                || nxt.starts_with('#')
                || nxt.starts_with("```")
                || nxt.starts_with('>')
                || nxt.starts_with("- ")
                || nxt.starts_with("* ")
                || nxt.starts_with("+ ")
            {
                break;
            }
            byte_pos += lines[i].len() + 1;
            para.push(nxt.to_owned());
            i += 1;
        }
        let html = render_inline(&para.join(" "))?;
        parts.push(format!("<p data-kettu-src=\"{line_start_u16}\">{html}</p>"));
    }

    let theme = if dark { "dark" } else { "light" };
    let css_vars = theme_css_vars(dark);
    Ok(format!(
        "<!doctype html><html data-theme=\"{theme}\" style=\"color-scheme:{theme};{css_vars}\"><head><meta charset=\"utf-8\"><title>{}</title><style>*{{box-sizing:border-box}}body{{margin:0;padding:36px 24px 64px;background:var(--bg-app);color:var(--text-primary);font:15px/1.7 var(--font-sans)}}article{{max-width:780px;margin:0 auto}}h1,h2,h3,h4{{color:var(--text-primary);line-height:1.3;margin:1.5em 0 .5em;font-weight:650}}h1{{font-size:2em;margin-top:0;border-bottom:1px solid var(--border-subtle);padding-bottom:.3em}}pre{{background:var(--bg-code-block);padding:12px 14px;border-radius:8px;overflow:auto}}code{{font-family:var(--font-mono);font-size:.88em}}img.kd-img{{max-width:100%;height:auto;border-radius:6px}}blockquote{{margin:1em 0;padding:.25em 1em;border-left:3px solid var(--border-default);color:var(--text-secondary)}}</style></head><body><article>{}</article></body></html>",
        escape_html(title),
        parts.join("\n")
    ))
}

fn render_slides_html(slides_text: &str, files: &[StoredFile], title: &str, dark: bool) -> String {
    let projected = extract_slides_content(slides_text, files);
    let theme = if dark { "dark" } else { "light" };
    let css_vars = theme_css_vars(dark);
    let mut sections = Vec::new();
    if let Some(slides) = projected.get("slides").and_then(Value::as_array) {
        for slide in slides {
            let idx = slide.get("index").and_then(Value::as_i64).unwrap_or(1);
            let stitle = slide
                .get("title")
                .and_then(Value::as_str)
                .map(escape_html)
                .unwrap_or_default();
            let sub = slide
                .get("subtitle")
                .and_then(Value::as_str)
                .map(|s| format!("<p class=\"ks-sub\">{}</p>", escape_html(s)))
                .unwrap_or_default();
            let bullets = slide
                .get("bullets")
                .and_then(Value::as_array)
                .filter(|b| !b.is_empty())
                .map(|arr| {
                    let items: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|b| format!("<li>{}</li>", escape_html(b)))
                        .collect();
                    format!("<ul>{}</ul>", items.join(""))
                })
                .unwrap_or_default();
            sections.push(format!(
                "<section class=\"ks-slide\" data-kettu-src=\"{idx}\"><h1>{stitle}</h1>{sub}{bullets}</section>"
            ));
        }
    }
    format!(
        "<!doctype html><html data-theme=\"{theme}\" style=\"color-scheme:{theme};{css_vars}\"><head><meta charset=\"utf-8\"><title>{}</title><style>*{{box-sizing:border-box}}body{{margin:0;padding:24px;background:var(--bg-app);color:var(--text-primary);font:16px/1.5 var(--font-sans)}}.ks-slide{{max-width:960px;min-height:480px;margin:0 auto 24px;padding:40px;border-radius:12px;background:var(--bg-surface);border:1px solid var(--border-subtle)}}.ks-sub{{color:var(--text-secondary)}}</style></head><body>{}</body></html>",
        escape_html(title),
        sections.join("\n")
    )
}

fn render_sheet_html(sheet_text: &str, title: &str, dark: bool) -> String {
    let projected = extract_sheet_content(sheet_text);
    let theme = if dark { "dark" } else { "light" };
    let css_vars = theme_css_vars(dark);
    let mut tables = Vec::new();
    if let Some(sheets) = projected.get("sheets").and_then(Value::as_array) {
        for (idx, sh) in sheets.iter().enumerate() {
            let name = sh.get("name").and_then(Value::as_str).unwrap_or("Sheet");
            let headers = sh
                .get("headers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|h| format!("<th>{}</th>", escape_html(h)))
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            let rows = sh
                .get("rows")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_array)
                        .map(|r| {
                            let cells: String = r
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|c| format!("<td>{}</td>", escape_html(c)))
                                .collect();
                            format!("<tr>{cells}</tr>")
                        })
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            let offset = (idx as i64) * 100_000;
            tables.push(format!(
                "<section data-kettu-src=\"{offset}\"><h2>{}</h2><table><thead><tr>{headers}</tr></thead><tbody>{rows}</tbody></table></section>",
                escape_html(name)
            ));
        }
    }
    format!(
        "<!doctype html><html data-theme=\"{theme}\" style=\"color-scheme:{theme};{css_vars}\"><head><meta charset=\"utf-8\"><title>{}</title><style>*{{box-sizing:border-box}}body{{margin:0;padding:24px;background:var(--bg-app);color:var(--text-primary);font:13px/1.45 var(--font-sans)}}table{{width:100%;border-collapse:collapse;margin-bottom:24px}}th,td{{border:1px solid var(--border-subtle);padding:6px 10px;text-align:left}}th{{background:var(--bg-subtle);font-weight:600}}</style></head><body>{}</body></html>",
        escape_html(title),
        tables.join("\n")
    )
}

fn build_inner_html(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    found: &FoundVersion,
    kind: &str,
    target_path: &str,
    source_text: &str,
    title: &str,
    dark: bool,
    legacy_page: Option<(i64, i64)>,
) -> Result<String, &'static str> {
    if source_text.len() > ARTIFACT_FRAME_MAX_SOURCE_BYTES {
        return Err("text_too_long");
    }
    match kind {
        "document" => render_document_html(profile, conn, ctx, found, source_text, title, dark),
        "slides" => Ok(render_slides_html(source_text, &found.files, title, dark)),
        "sheet" => Ok(render_sheet_html(source_text, title, dark)),
        _ => {
            let styled = match legacy_page {
                Some((g, idx)) => inject_before_head_end(
                    source_text,
                    &format!("<style>{}</style>", legacy_page_css(g, idx)),
                ),
                None => source_text.to_owned(),
            };
            Ok(inline_local_assets(profile, found, target_path, &styled))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_open_frame(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    head: &FoundVersion,
    found: &FoundVersion,
    kind: &str,
    inline: bool,
    requested_path: Option<&str>,
    theme: &str,
    locale: &str,
    legacy_page: Option<(i64, i64)>,
) -> Result<Value, &'static str> {
    let dark = theme == "dark";
    let zh = locale == "zh";
    let frame_kind = match kind {
        "document" | "slides" | "sheet" | "canvas" => kind,
        _ => "web",
    };

    let mut page_options: Vec<(String, String)> = Vec::new();
    let target_path = match frame_kind {
        "document" => DOCUMENT_ENTRY.to_owned(),
        "slides" => SLIDES_ENTRY.to_owned(),
        "sheet" => SHEET_ENTRY.to_owned(),
        "canvas" => {
            let is_latest =
                head.artifact.deleted_at.is_none() && found.version.version >= head.artifact.head;
            if let Ok(ov) = read_canvas_overview(profile, found, is_latest)
                && let Some(pages) = ov.get("pages").and_then(Value::as_array)
            {
                for p in pages {
                    if let Some(f) = p.get("file").and_then(Value::as_str)
                        && found.files.iter().any(|sf| sf.path == f)
                        && !page_options.iter().any(|(path, _)| path == f)
                    {
                        let label = p
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(f);
                        page_options.push((f.to_owned(), label.to_owned()));
                    }
                }
            }
            match requested_path {
                Some(p) if found.files.iter().any(|f| f.path == p) => p.to_owned(),
                _ => page_options
                    .first()
                    .map(|(p, _)| p.clone())
                    .unwrap_or_else(|| ARTIFACT_ENTRY.to_owned()),
            }
        }
        _ => {
            for f in &found.files {
                if is_html_path(&f.path) {
                    page_options.push((f.path.clone(), f.path.clone()));
                }
            }
            match requested_path {
                Some(p) if found.files.iter().any(|f| f.path == p) => p.to_owned(),
                _ => {
                    if found.files.iter().any(|f| f.path == ARTIFACT_ENTRY) {
                        ARTIFACT_ENTRY.to_owned()
                    } else {
                        page_options
                            .first()
                            .map(|(p, _)| p.clone())
                            .unwrap_or_else(|| ARTIFACT_ENTRY.to_owned())
                    }
                }
            }
        }
    };

    let entry = found
        .files
        .iter()
        .find(|f| f.path == target_path)
        .ok_or("not_found")?;
    if entry.size.max(0) as usize > ARTIFACT_FRAME_MAX_SOURCE_BYTES {
        return Err("text_too_long");
    }
    let raw_bytes = read_content_bytes(profile, &entry.hash, ARTIFACT_FRAME_MAX_SOURCE_BYTES)?;
    let slice = raw_bytes
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(&raw_bytes);
    let source_text = String::from_utf8_lossy(slice);

    let title = {
        let cleaned = sanitize_line(&head.artifact.title, ARTIFACT_TITLE_CHARS);
        if cleaned.is_empty() {
            "Untitled artifact".to_owned()
        } else {
            cleaned
        }
    };

    let params = if matches!(frame_kind, "web" | "canvas") && is_html_path(&target_path) {
        inspect_html_source(&target_path, found.version.version.max(1), &source_text)
            .get("params")
            .cloned()
            .unwrap_or_else(|| json!([]))
    } else {
        json!([])
    };

    let inner_raw = build_inner_html(
        profile,
        conn,
        ctx,
        found,
        frame_kind,
        &target_path,
        &source_text,
        &title,
        dark,
        legacy_page,
    )?;
    // An iframe can dispatch load even when navigation failed. Wait for the
    // sandboxed document itself and keep the host token in the parent.
    let inner_head = format!(
        r#"<meta http-equiv="Content-Security-Policy" content="{INNER_FRAME_CSP}"><meta http-equiv="x-dns-prefetch-control" content="off">
<script>document.addEventListener('DOMContentLoaded', () => {{
  parent.postMessage({{t: 'kettu-artifact-ready'}}, '*');
}}, {{once: true}});</script>"#
    );
    let inner_doc = inject_after_doctype(&neutralize_srcdoc(&inner_raw), &inner_head);

    let strict = db::is_strict_artifact(conn, &head.artifact.id, head.artifact.head)?;
    let frame_id = random_hex(16)?;
    let bridge_token = random_hex(32)?;

    let mut frame_threads = Vec::new();
    if !inline
        && let Ok(raw_threads) = db::read_threads(
            conn,
            &head.artifact.id,
            ctx.account_id.as_deref(),
            &ctx.legacy_owners,
        )
    {
        for (idx, t) in raw_threads.iter().take(MAX_THREADS).enumerate() {
            if let Some(w) = sanitize_thread_wire(t) {
                frame_threads.push(json!({
                    "n": idx + 1,
                    "threadId": w["id"],
                    "src": w["anchorOffset"],
                    "anchorText": w["anchorText"],
                    "anchorPath": w["anchorPath"],
                    "resolved": w["resolved"],
                    "answered": w["comments"].as_array().is_some_and(|a| a.iter().any(|m| m["byAgent"] == true)),
                    "messages": w["comments"],
                }));
            }
        }
    }

    let cfg = json!({
        "frameId": frame_id,
        "bridgeToken": bridge_token,
        "artifactId": head.artifact.id,
        "version": found.version.version.max(1),
        "latestVersion": head.artifact.head.max(1),
        "path": target_path,
        "kind": frame_kind,
        "inline": inline,
        "strict": strict,
        "params": params,
        "threads": frame_threads,
        "innerDoc": inner_doc,
    });
    let cfg_json = safe_inline_json(&cfg)?;

    let shell_script = format!(
        r#"(function(){{
  const CFG = {cfg_json};
  const frame = document.getElementById('kaf-frame');
  window.addEventListener('message', function ready(event) {{
    if (event.source !== frame.contentWindow || event.origin !== 'null' ||
        event.data?.t !== 'kettu-artifact-ready') return;
    window.removeEventListener('message', ready);
    window.chrome.webview.postMessage(JSON.stringify({{token: CFG.bridgeToken, data: {{t: 'live'}}}}));
  }});
  frame.srcdoc = CFG.innerDoc;
}})();"#
    );

    let css_vars = theme_css_vars(dark);
    let root_cls = if inline {
        "kaf-root kaf-inline"
    } else {
        "kaf-root"
    };
    let lang = if zh { "zh-CN" } else { "en" };
    let document = format!(
        "<!doctype html><html lang=\"{lang}\" data-theme=\"{theme}\" style=\"color-scheme:{theme};{css_vars}\"><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{PARENT_SHELL_CSP}\"><meta http-equiv=\"x-dns-prefetch-control\" content=\"off\"><title>{} \u{00b7} v{}</title><style>*{{box-sizing:border-box}}html,body{{margin:0;height:100%;overflow:hidden;background:var(--bg-app);color:var(--text-primary);font:13px/1.4 var(--font-sans)}}.kaf-root{{display:flex;flex-direction:column;height:100%}}.kaf-frame{{flex:1;min-width:0;width:100%;height:100%;border:0;background:var(--bg-surface)}}</style></head><body><div class=\"{root_cls}\"><iframe id=\"kaf-frame\" class=\"kaf-frame\" sandbox=\"allow-scripts\" allow=\"{IFRAME_ALLOW_DENY}\" referrerpolicy=\"no-referrer\" title=\"{}\"></iframe></div><script>{shell_script}</script></body></html>",
        escape_html(&title),
        found.version.version.max(1),
        escape_html(&title),
    );
    if document.len() > ARTIFACT_FRAME_WINDOW_MAX_BYTES {
        return Err("text_too_long");
    }

    Ok(json!({
        "action": "openFrame",
        "frameId": frame_id,
        "bridgeToken": bridge_token,
        "document": document,
        "artifactId": head.artifact.id,
        "title": title,
        "version": found.version.version.max(1),
        "path": target_path,
        "kind": frame_kind,
        "strict": strict,
        "params": params,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_prepare_capture(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    id: &str,
    thread: bool,
    requested_version: Option<i64>,
    requested_path: Option<&str>,
    theme: &str,
    locale: &str,
    requested_width: Option<i64>,
    requested_height: Option<i64>,
    legacy_page: Option<(i64, i64)>,
) -> Result<Value, &'static str> {
    let head = db::get_found_version(
        conn,
        id,
        None,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    let found = match requested_version {
        None => head.clone(),
        Some(v) => db::get_found_version(
            conn,
            id,
            Some(v),
            ctx.account_id.as_deref(),
            &ctx.legacy_owners,
        )?,
    };
    let actual_version = found.version.version.max(1);
    let summary_kind = classify_kind(
        head.type_info.as_ref().map(|t| t.name.as_str()),
        head.version.pages,
        head.files.iter().any(|f| f.path == CANVAS_FILE),
    );
    let frame_kind = match summary_kind {
        "document" | "slides" | "sheet" | "canvas" => summary_kind,
        _ => "web",
    };

    let dark = theme == "dark";
    let mut page_width = requested_width.unwrap_or(DEFAULT_CAPTURE_WIDTH);
    let mut page_height = requested_height.unwrap_or(DEFAULT_CAPTURE_HEIGHT);
    let mut diagram_html: Option<String> = None;

    let target_path = if frame_kind == "document" {
        DOCUMENT_ENTRY.to_owned()
    } else if frame_kind == "slides" {
        page_width = requested_width.unwrap_or(1_280);
        page_height = requested_height.unwrap_or(720);
        SLIDES_ENTRY.to_owned()
    } else if frame_kind == "sheet" {
        SHEET_ENTRY.to_owned()
    } else if summary_kind == "diagram" && requested_path.is_none() {
        let entry = found
            .files
            .iter()
            .find(|f| f.path == DIAGRAM_ENTRY)
            .ok_or("not_found")?;
        if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
            return Err("text_too_long");
        }
        let bytes = read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES)?;
        let text = String::from_utf8_lossy(&bytes);
        let svg = diagram_cover(&text, dark, MAX_STRUCTURED_BYTES).ok_or("invalid_entry")?;
        let svg_url = encode_data_url(svg.as_bytes(), "image/svg+xml");
        diagram_html = Some(format!(
            "<!doctype html><style>body{{margin:0;color-scheme:{theme};background:Canvas}}img{{width:100vw;height:100vh;object-fit:contain}}</style><img src=\"{svg_url}\">"
        ));
        DIAGRAM_ENTRY.to_owned()
    } else if frame_kind == "canvas" {
        let is_latest = head.artifact.deleted_at.is_none() && actual_version >= head.artifact.head;
        let mut chosen: Option<String> = None;
        if let Ok(ov) = read_canvas_overview(profile, &found, is_latest)
            && let Some(pages) = ov.get("pages").and_then(Value::as_array)
            && !pages.is_empty()
        {
            let picked = requested_path
                .and_then(|req_p| {
                    pages.iter().find(|p| {
                        p.get("file").and_then(Value::as_str) == Some(req_p)
                            || p.get("id").and_then(Value::as_str) == Some(req_p)
                            || p.get("name").and_then(Value::as_str) == Some(req_p)
                    })
                })
                .or_else(|| pages.first());
            if let Some(p) = picked
                && let Some(f) = p.get("file").and_then(Value::as_str)
                && found.files.iter().any(|sf| sf.path == f)
            {
                chosen = Some(f.to_owned());
                if requested_width.is_none()
                    && let Some(w) = p.get("width").and_then(Value::as_f64)
                    && w > 0.0
                {
                    page_width = (w.round() as i64).clamp(CAPTURE_MIN_DIM, CAPTURE_MAX_WIDTH);
                }
                if requested_height.is_none()
                    && let Some(h) = p.get("height").and_then(Value::as_f64)
                    && h > 0.0
                {
                    page_height = (h.round() as i64).clamp(CAPTURE_MIN_DIM, CAPTURE_MAX_HEIGHT);
                }
            }
        }
        chosen
            .or_else(|| {
                requested_path
                    .filter(|p| found.files.iter().any(|f| f.path == *p))
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| ARTIFACT_ENTRY.to_owned())
    } else {
        match requested_path {
            Some(p) if found.files.iter().any(|f| f.path == p) => p.to_owned(),
            _ => {
                if found.files.iter().any(|f| f.path == ARTIFACT_ENTRY) {
                    ARTIFACT_ENTRY.to_owned()
                } else {
                    found
                        .files
                        .iter()
                        .find(|f| is_html_path(&f.path))
                        .map(|f| f.path.clone())
                        .unwrap_or_else(|| ARTIFACT_ENTRY.to_owned())
                }
            }
        }
    };

    let source_text = match diagram_html {
        Some(h) => h,
        None => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == target_path)
                .ok_or("not_found")?;
            if entry.size.max(0) as usize > ARTIFACT_FRAME_MAX_SOURCE_BYTES {
                return Err("text_too_long");
            }
            let bytes = read_content_bytes(profile, &entry.hash, ARTIFACT_FRAME_MAX_SOURCE_BYTES)?;
            let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            String::from_utf8_lossy(slice).into_owned()
        }
    };

    let title = {
        let cleaned = sanitize_line(&head.artifact.title, ARTIFACT_TITLE_CHARS);
        if cleaned.is_empty() {
            "Untitled artifact".to_owned()
        } else {
            cleaned
        }
    };
    let _ = locale;

    let raw_html = build_inner_html(
        profile,
        conn,
        ctx,
        &found,
        frame_kind,
        &target_path,
        &source_text,
        &title,
        dark,
        legacy_page,
    )?;
    let capture_head = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{INNER_FRAME_CSP}\"><meta http-equiv=\"x-dns-prefetch-control\" content=\"off\"><style>html,body{{scrollbar-width:none!important}}::-webkit-scrollbar{{display:none!important}}</style>"
    );
    let document = inject_after_doctype(&neutralize_srcdoc(&raw_html), &capture_head);
    if document.len() > ARTIFACT_FRAME_WINDOW_MAX_BYTES {
        return Err("text_too_long");
    }

    let mut out = Map::new();
    out.insert("action".into(), json!("prepareCapture"));
    out.insert("id".into(), json!(id));
    out.insert("version".into(), json!(actual_version));
    if thread {
        let note = found
            .version
            .note
            .as_deref()
            .map(|n| sanitize_line(n, 300))
            .filter(|n| !n.is_empty());
        out.insert(
            "versionInfo".into(),
            json!({
                "version": actual_version,
                "createdAt": found.version.created_at.max(0),
                "byAgent": found.version.author.as_deref().is_some_and(|a| !a.trim().is_empty()),
                "note": note,
                "size": found.version.size.max(0),
            }),
        );
    }
    out.insert("path".into(), json!(target_path));
    out.insert("title".into(), json!(title));
    out.insert("width".into(), json!(page_width));
    out.insert("height".into(), json!(page_height));
    out.insert("document".into(), json!(document));
    Ok(Value::Object(out))
}
