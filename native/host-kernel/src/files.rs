//! Native host-kernel operations for file content search (`files.*`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The same prefix git looks at to call a file binary.
const BINARY_PROBE_BYTES: usize = 8_000;
const FILE_MATCH_ELLIPSIS: &str = "\u{2026}";
/// Keep a short lead before the first match so the keyword stays visible inside narrow one-line rows.
const FILE_MATCH_LEAD_CHARS: usize = 24;
/// Shrink reusable file buffers above this size so one large HTML file does not retain RAM.
const SCRATCH_SHRINK_THRESHOLD: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileMatch {
    path: String,
    line: u64,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileSearch {
    matches: Vec<FileMatch>,
    truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseGrepInput {
    output: String,
    query: String,
    limit: i64,
    match_chars: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanFilesInput {
    root: String,
    paths: Vec<String>,
    query: String,
    #[serde(default)]
    walk_truncated: bool,
    read_limit: i64,
    html_read_limit: i64,
    search_limit: i64,
    match_chars: i64,
    scan_bytes: i64,
}

/// Dispatches `files.*` operations invoked by the host kernel.
pub fn run(op: &str, input: Value) -> Result<Value, String> {
    match op {
        "files.parseGrep" => {
            let req: ParseGrepInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid files.parseGrep input: {err}"))?;
            let limit = clamp_non_negative_usize(req.limit);
            let match_chars = clamp_non_negative_usize(req.match_chars);
            let res = parse_grep(&req.output, &req.query, limit, match_chars);
            serde_json::to_value(res)
                .map_err(|err| format!("failed to serialize files.parseGrep output: {err}"))
        }
        "files.scanFiles" => {
            let req: ScanFilesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid files.scanFiles input: {err}"))?;
            let res = scan_files(&req)?;
            serde_json::to_value(res)
                .map_err(|err| format!("failed to serialize files.scanFiles output: {err}"))
        }
        _ => Err(format!("unknown files operation: {op}")),
    }
}

fn clamp_non_negative_usize(value: i64) -> usize {
    if value <= 0 {
        0
    } else {
        usize::try_from(value).unwrap_or(usize::MAX)
    }
}

fn clamp_non_negative_u64(value: i64) -> u64 {
    if value <= 0 { 0 } else { value as u64 }
}

/// Matches ECMAScript `/\s/` character class exactly (Unicode White_Space minus U+0085, plus U+FEFF).
fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn is_ascii_js_whitespace(byte: u8) -> bool {
    matches!(byte, 0x09..=0x0D | 0x20)
}

fn is_binary(bytes: &[u8]) -> bool {
    let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
    bytes[..probe_len].contains(&0)
}

fn is_html_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let len = bytes.len();
    (len >= 5 && bytes[len - 5..].eq_ignore_ascii_case(b".html"))
        || (len >= 4 && bytes[len - 4..].eq_ignore_ascii_case(b".htm"))
}

fn file_read_limit(path: &str, default_limit: u64, html_limit: u64) -> u64 {
    if is_html_path(path) {
        html_limit
    } else {
        default_limit
    }
}

/// Zero-allocation case-insensitive ASCII substring search where `needle_lower` is already ASCII-lowercased.
fn find_ascii_ignore_case(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    let nlen = needle_lower.len();
    if nlen == 0 {
        return Some(0);
    }
    if nlen > haystack.len() {
        return None;
    }

    let first_lower = needle_lower[0];
    let first_upper = first_lower.to_ascii_uppercase();

    if nlen == 1 {
        return if first_lower == first_upper {
            haystack.iter().position(|&b| b == first_lower)
        } else {
            haystack
                .iter()
                .position(|&b| b == first_lower || b == first_upper)
        };
    }

    let last_idx = nlen - 1;
    let last_lower = needle_lower[last_idx];
    let last_upper = last_lower.to_ascii_uppercase();
    let last_start = haystack.len() - nlen;

    let mut i = 0usize;
    while i <= last_start {
        let first = haystack[i];
        if first == first_lower || first == first_upper {
            let last = haystack[i + last_idx];
            if (last == last_lower || last == last_upper)
                && haystack[i + 1..i + last_idx]
                    .iter()
                    .zip(&needle_lower[1..last_idx])
                    .all(|(&h, &n)| h.to_ascii_lowercase() == n)
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn find_first_match_u16(
    text: &str,
    text_u16_len: usize,
    query: &str,
    lower_query: &str,
) -> Option<(usize, usize)> {
    if query.is_empty() || lower_query.is_empty() {
        return None;
    }
    let lower_text = text.to_lowercase();
    let match_byte_at = lower_text.find(lower_query)?;
    let match_u16_at = lower_text[..match_byte_at].encode_utf16().count();
    let lower_query_u16_len = lower_query.encode_utf16().count();
    let lower_text_u16_len = match_u16_at + lower_text[match_byte_at..].encode_utf16().count();

    if lower_text_u16_len == text_u16_len {
        return Some((
            match_u16_at,
            text_u16_len.min(match_u16_at + lower_query_u16_len),
        ));
    }

    // Map offsets back to `text` when case folding changes UTF-16 length (e.g. U+0130 -> "i\u0307").
    let match_end_in_lower = match_u16_at + lower_query_u16_len;
    let mut lower_offset = 0usize;
    let mut u16_pos = 0usize;
    let mut start: Option<usize> = None;
    let mut end = text_u16_len;

    for ch in text.chars() {
        let step = ch.len_utf16();
        let folded_len: usize = ch.to_lowercase().map(char::len_utf16).sum();
        let next_lower_offset = lower_offset + folded_len;
        if start.is_none() && next_lower_offset > match_u16_at {
            start = Some(u16_pos);
        }
        if start.is_some() && next_lower_offset >= match_end_in_lower {
            end = u16_pos + step;
            break;
        }
        lower_offset = next_lower_offset;
        u16_pos += step;
    }

    start.map(|s| (s, end))
}

fn format_file_match_preview_ascii(text: &str, lower_query: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.len() <= max_chars {
        return text.to_string();
    }
    if max_chars == 1 {
        return FILE_MATCH_ELLIPSIS.to_string();
    }

    let bytes = text.as_bytes();
    let match_span = if !lower_query.is_empty() && lower_query.is_ascii() {
        find_ascii_ignore_case(bytes, lower_query.as_bytes())
            .map(|start| (start, text.len().min(start + lower_query.len())))
    } else {
        None
    };

    let Some((match_start, match_end)) = match_span else {
        let end = max_chars - 1;
        let mut out = String::with_capacity(end + FILE_MATCH_ELLIPSIS.len());
        out.push_str(&text[..end]);
        out.push_str(FILE_MATCH_ELLIPSIS);
        return out;
    };

    let match_len = match_end - match_start;
    let remaining_after_match = text.len() - match_end;
    let max_body_with_leading_only = max_chars - 1;
    let max_body_with_both = max_chars.saturating_sub(2);
    let balanced_lead = if match_len >= max_body_with_both {
        0
    } else {
        FILE_MATCH_LEAD_CHARS.min((max_body_with_both - match_len) / 2)
    };
    let tail_fits_lead = FILE_MATCH_LEAD_CHARS.min(
        max_body_with_leading_only
            .saturating_sub(match_len)
            .saturating_sub(remaining_after_match),
    );
    let lead = balanced_lead.max(tail_fits_lead);

    let mut start = if match_start <= lead + 1 && match_end < max_chars {
        0
    } else {
        match_start.saturating_sub(lead)
    };

    if start > 0 {
        while start < match_start && is_ascii_js_whitespace(bytes[start]) {
            start += 1;
        }
    }

    let has_leading = start > 0;
    let available = max_chars - usize::from(has_leading);
    let mut has_trailing = text.len() - start > available;
    let mut body_limit = available;
    if has_trailing && available >= 2 {
        body_limit = available - 1;
    } else if has_trailing {
        has_trailing = false;
    }

    let mut end = text.len().min(start + body_limit);
    if has_trailing {
        let min_end = end.min(match_end);
        while end > min_end && is_ascii_js_whitespace(bytes[end - 1]) {
            end -= 1;
        }
    }

    let mut out = String::with_capacity(
        (end - start)
            + usize::from(has_leading) * FILE_MATCH_ELLIPSIS.len()
            + usize::from(has_trailing) * FILE_MATCH_ELLIPSIS.len(),
    );
    if has_leading {
        out.push_str(FILE_MATCH_ELLIPSIS);
    }
    out.push_str(&text[start..end]);
    if has_trailing {
        out.push_str(FILE_MATCH_ELLIPSIS);
    }
    out
}

/// Formats a content-search match line within `max_chars` UTF-16 code units, matching
/// `formatFileMatchPreview` in `src/shared/files.ts`.
fn format_file_match_preview(
    line: &str,
    query: &str,
    lower_query: &str,
    max_chars: usize,
) -> String {
    let text = line.strip_suffix('\r').unwrap_or(line);
    if max_chars == 0 {
        return String::new();
    }
    if text.is_ascii() {
        return format_file_match_preview_ascii(text, lower_query, max_chars);
    }
    // UTF-16 code-unit length is always <= UTF-8 byte length.
    if text.len() <= max_chars {
        return text.to_string();
    }
    let text_u16_len = text.encode_utf16().count();
    if text_u16_len <= max_chars {
        return text.to_string();
    }
    if max_chars == 1 {
        return FILE_MATCH_ELLIPSIS.to_string();
    }

    let mut u16_to_byte = Vec::with_capacity(text_u16_len + 1);
    for (byte_idx, ch) in text.char_indices() {
        u16_to_byte.push(Some(byte_idx));
        if ch.len_utf16() == 2 {
            u16_to_byte.push(None);
        }
    }
    u16_to_byte.push(Some(text.len()));

    let Some((match_start, match_end)) =
        find_first_match_u16(text, text_u16_len, query, lower_query)
    else {
        let mut end = max_chars - 1;
        if end > 0 && end < text_u16_len && u16_to_byte[end].is_none() {
            end -= 1;
        }
        let end_byte = u16_to_byte[end].unwrap();
        let mut out = String::with_capacity(end_byte + FILE_MATCH_ELLIPSIS.len());
        out.push_str(&text[..end_byte]);
        out.push_str(FILE_MATCH_ELLIPSIS);
        return out;
    };

    let match_len = match_end - match_start;
    let remaining_after_match = text_u16_len - match_end;
    let max_body_with_leading_only = max_chars - 1;
    let max_body_with_both = max_chars.saturating_sub(2);
    let balanced_lead = if match_len >= max_body_with_both {
        0
    } else {
        FILE_MATCH_LEAD_CHARS.min((max_body_with_both - match_len) / 2)
    };
    let tail_fits_lead = FILE_MATCH_LEAD_CHARS.min(
        max_body_with_leading_only
            .saturating_sub(match_len)
            .saturating_sub(remaining_after_match),
    );
    let lead = balanced_lead.max(tail_fits_lead);

    let mut start = if match_start <= lead + 1 && match_end < max_chars {
        0
    } else {
        match_start.saturating_sub(lead)
    };

    if start > 0 && start < text_u16_len && u16_to_byte[start].is_none() {
        start = if start < match_start {
            start + 1
        } else {
            start - 1
        };
    }

    if start > 0 {
        while start < match_start {
            let start_byte = u16_to_byte[start].unwrap();
            let Some(ch) = text[start_byte..].chars().next() else {
                break;
            };
            if is_js_whitespace(ch) {
                start += ch.len_utf16();
            } else {
                break;
            }
        }
    }

    let has_leading = start > 0;
    let available = max_chars - usize::from(has_leading);
    let mut has_trailing = text_u16_len - start > available;
    let mut body_limit = available;
    if has_trailing && available >= 2 {
        body_limit = available - 1;
    } else if has_trailing {
        // Keep one content code unit instead of returning two adjacent ellipses when `max_chars == 2`.
        has_trailing = false;
    }

    let mut end = text_u16_len.min(start + body_limit);
    if end > start && end < text_u16_len && u16_to_byte[end].is_none() {
        end -= 1;
    }
    if end == start && has_trailing {
        has_trailing = false;
        end = text_u16_len.min(start + available);
        if end > start && end < text_u16_len && u16_to_byte[end].is_none() {
            end -= 1;
        }
    }
    if has_trailing {
        let min_end = end.min(match_end);
        while end > min_end {
            let end_byte = u16_to_byte[end].unwrap();
            let Some(ch) = text[..end_byte].chars().next_back() else {
                break;
            };
            if is_js_whitespace(ch) {
                end -= ch.len_utf16();
            } else {
                break;
            }
        }
    }

    let start_byte = u16_to_byte[start].unwrap();
    let end_byte = u16_to_byte[end].unwrap();
    let mut out = String::with_capacity(
        (end_byte - start_byte)
            + usize::from(has_leading) * FILE_MATCH_ELLIPSIS.len()
            + usize::from(has_trailing) * FILE_MATCH_ELLIPSIS.len(),
    );
    if has_leading {
        out.push_str(FILE_MATCH_ELLIPSIS);
    }
    out.push_str(&text[start_byte..end_byte]);
    if has_trailing {
        out.push_str(FILE_MATCH_ELLIPSIS);
    }
    out
}

/// Parses `git grep -z -n` output: `path NUL line NUL text LF`, in that order.
fn parse_grep(output: &str, query: &str, limit: usize, match_chars: usize) -> FileSearch {
    let mut matches = Vec::new();
    let lower_query = query.to_lowercase();
    let bytes = output.as_bytes();
    let mut at = 0usize;

    while at < bytes.len() {
        let Some(rel_path_end) = bytes[at..].iter().position(|&b| b == b'\0') else {
            break;
        };
        let path_end = at + rel_path_end;

        let line_start = path_end + 1;
        let Some(rel_line_end) = bytes[line_start..].iter().position(|&b| b == b'\0') else {
            break;
        };
        let line_end = line_start + rel_line_end;

        let text_start = line_end + 1;
        let Some(rel_text_end) = bytes[text_start..].iter().position(|&b| b == b'\n') else {
            // The output was cut inside this record.
            break;
        };
        let text_end = text_start + rel_text_end;

        if matches.len() >= limit {
            return FileSearch {
                matches,
                truncated: true,
            };
        }

        let path = &output[at..path_end];
        let line_str = &output[line_start..line_end];
        let text_str = &output[text_start..text_end];
        let line = line_str.trim().parse::<u64>().unwrap_or(0);

        matches.push(FileMatch {
            path: path.to_string(),
            line,
            text: format_file_match_preview(text_str, query, &lower_query, match_chars),
        });

        at = text_end + 1;
    }

    FileSearch {
        matches,
        truncated: false,
    }
}

// The walk can race with a rename. Resolve in-root symlinks first, then
// check the object we actually open before reading even a binary probe.
#[cfg(windows)]
fn open_scanned_file(root: &Path, target: &Path) -> Option<File> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let file = File::open(target).ok()?;
    let mut path = vec![0u16; 512];
    loop {
        // SAFETY: the handle stays live and the buffer covers the stated length.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                path.as_mut_ptr(),
                path.len() as u32,
                0,
            )
        } as usize;
        if n == 0 {
            return None;
        }
        if n < path.len() {
            let opened = PathBuf::from(OsString::from_wide(&path[..n]));
            return opened.starts_with(root).then_some(file);
        }
        path.resize(n + 1, 0);
    }
}

#[cfg(unix)]
fn open_scanned_file(root: &File, relative: &Path) -> Option<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let mut parts = relative.iter().peekable();
    let mut parent = None;
    while let Some(name) = parts.next() {
        let name = CString::new(name.as_bytes()).ok()?;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if parts.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                0
            };
        let dir = parent.as_ref().unwrap_or(root);
        // SAFETY: each component is relative, NUL-terminated and opened under
        // a live directory descriptor. No component can follow a new symlink.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        // SAFETY: openat returned a fresh descriptor owned by this function.
        parent = Some(unsafe { File::from_raw_fd(fd) });
    }
    parent
}

/// Validates and joins a `/`-separated relative path onto `root` one segment at a time.
/// Pushing segments individually ensures Windows verbatim (`\\?\`) paths receive native separators.
fn join_relative_safe(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains('\0') {
        return None;
    }
    if relative.starts_with('/') || (cfg!(windows) && relative.starts_with('\\')) {
        return None;
    }
    let mut full = root.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        if cfg!(windows) && (segment.contains('\\') || segment.contains(':')) {
            return None;
        }
        full.push(segment);
    }
    Some(full)
}

fn read_append_up_to<R: Read>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: u64,
) -> io::Result<usize> {
    let mut total = 0usize;
    let mut remaining = max_bytes;
    let mut chunk = [0u8; 8192];
    while remaining > 0 {
        let to_read = remaining.min(chunk.len() as u64) as usize;
        match reader.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                total += n;
                remaining -= n as u64;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(total)
}

fn is_binary_handle(file: &mut File, size: u64) -> io::Result<bool> {
    let to_read = size.min(BINARY_PROBE_BYTES as u64) as usize;
    let mut probe = Vec::with_capacity(to_read);
    read_append_up_to(file, &mut probe, to_read as u64)?;
    Ok(is_binary(&probe))
}

enum ScanOutcome {
    Done,
    LimitExceeded,
}

fn scan_buffer(
    relative: &str,
    bytes: &[u8],
    query: &str,
    lower_query: &str,
    match_chars: usize,
    search_limit: usize,
    matches: &mut Vec<FileMatch>,
) -> ScanOutcome {
    if lower_query.is_ascii() && bytes.is_ascii() {
        let needle = lower_query.as_bytes();
        let mut search_from = 0usize;
        let mut counted_to = 0usize;
        let mut line_number = 1u64;

        while search_from < bytes.len() {
            let Some(rel_hit) = find_ascii_ignore_case(&bytes[search_from..], needle) else {
                break;
            };
            let hit = search_from + rel_hit;
            line_number += bytes[counted_to..hit]
                .iter()
                .filter(|&&b| b == b'\n')
                .count() as u64;
            let line_start = bytes[..hit]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |pos| pos + 1);
            let line_end = bytes[hit..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |pos| hit + pos);

            if matches.len() >= search_limit {
                return ScanOutcome::LimitExceeded;
            }

            let line = std::str::from_utf8(&bytes[line_start..line_end])
                .expect("ASCII buffer slice is always valid UTF-8");
            matches.push(FileMatch {
                path: relative.to_string(),
                line: line_number,
                text: format_file_match_preview_ascii(
                    line.strip_suffix('\r').unwrap_or(line),
                    lower_query,
                    match_chars,
                ),
            });

            if line_end >= bytes.len() {
                break;
            }
            search_from = line_end + 1;
            counted_to = line_end + 1;
            line_number += 1;
        }
        return ScanOutcome::Done;
    }

    let text = String::from_utf8_lossy(bytes);
    let lower_query_ascii = lower_query.is_ascii();
    let lower_query_bytes = lower_query.as_bytes();
    for (line_number, line) in (1u64..).zip(text.split('\n')) {
        if !line.is_empty() {
            let matched = if lower_query_ascii && line.is_ascii() {
                find_ascii_ignore_case(line.as_bytes(), lower_query_bytes).is_some()
            } else {
                line.to_lowercase().contains(lower_query)
            };
            if matched {
                if matches.len() >= search_limit {
                    return ScanOutcome::LimitExceeded;
                }
                matches.push(FileMatch {
                    path: relative.to_string(),
                    line: line_number,
                    text: format_file_match_preview(line, query, lower_query, match_chars),
                });
            }
        }
    }
    ScanOutcome::Done
}

fn scan_files(req: &ScanFilesInput) -> Result<FileSearch, String> {
    if req.query.is_empty() {
        return Err("query must not be empty".to_string());
    }
    if req.query.contains('\r') || req.query.contains('\n') {
        return Ok(FileSearch {
            matches: Vec::new(),
            truncated: false,
        });
    }

    let canonical_root = fs::canonicalize(&req.root)
        .map_err(|err| format!("failed to canonicalize root '{}': {err}", req.root))?;
    if !canonical_root.is_dir() {
        return Err(format!("search root is not a directory: '{}'", req.root));
    }

    #[cfg(unix)]
    let root_handle =
        File::open(&canonical_root).map_err(|_| "Could not open the workspace root")?;
    let read_limit = clamp_non_negative_u64(req.read_limit);
    let html_read_limit = clamp_non_negative_u64(req.html_read_limit);
    let search_limit = clamp_non_negative_usize(req.search_limit);
    let match_chars = clamp_non_negative_usize(req.match_chars);
    let mut remaining_bytes = clamp_non_negative_u64(req.scan_bytes);

    let lower_query = req.query.to_lowercase();
    let mut matches = Vec::new();
    let mut truncated = req.walk_truncated;
    let mut scratch: Vec<u8> = Vec::new();

    for relative in &req.paths {
        if matches.len() >= search_limit && truncated {
            return Ok(FileSearch {
                matches,
                truncated: true,
            });
        }
        if remaining_bytes == 0 && truncated {
            break;
        }

        let Some(joined) = join_relative_safe(&canonical_root, relative) else {
            continue;
        };
        let Ok(canonical_target) = fs::canonicalize(&joined) else {
            continue;
        };
        if !canonical_target.starts_with(&canonical_root) || canonical_target == canonical_root {
            continue;
        }
        let file_limit = file_read_limit(relative, read_limit, html_read_limit);
        #[cfg(windows)]
        let file = open_scanned_file(&canonical_root, &canonical_target);
        #[cfg(unix)]
        let file = canonical_target
            .strip_prefix(&canonical_root)
            .ok()
            .and_then(|p| open_scanned_file(&root_handle, p));
        #[cfg(not(any(windows, unix)))]
        let file = File::open(&canonical_target).ok();
        let Some(mut file) = file else {
            continue;
        };
        let Ok(handle_meta) = file.metadata() else {
            continue;
        };
        if !handle_meta.is_file() {
            continue;
        }
        let actual_size = handle_meta.len();
        if actual_size == 0 {
            continue;
        }
        if actual_size > file_limit {
            if !truncated {
                let binary = is_binary_handle(&mut file, actual_size).unwrap_or(true);
                if !binary {
                    truncated = true;
                    if matches.len() >= search_limit {
                        return Ok(FileSearch {
                            matches,
                            truncated: true,
                        });
                    }
                    if remaining_bytes == 0 {
                        break;
                    }
                }
            }
            continue;
        }

        scratch.clear();
        let probed_non_binary = if actual_size > BINARY_PROBE_BYTES as u64 {
            let Ok(read_len) =
                read_append_up_to(&mut file, &mut scratch, BINARY_PROBE_BYTES as u64)
            else {
                continue;
            };
            if read_len == 0 || is_binary(&scratch) {
                continue;
            }
            true
        } else {
            false
        };

        if actual_size > remaining_bytes {
            if !truncated {
                if probed_non_binary {
                    truncated = true;
                } else {
                    let binary = is_binary_handle(&mut file, actual_size).unwrap_or(true);
                    if !binary {
                        truncated = true;
                    }
                }
            }
            if matches.len() >= search_limit && truncated {
                return Ok(FileSearch {
                    matches,
                    truncated: true,
                });
            }
            if remaining_bytes == 0 && truncated {
                break;
            }
            continue;
        }

        remaining_bytes -= actual_size;

        let max_to_read = file_limit
            .saturating_add(1)
            .saturating_sub(scratch.len() as u64);
        if actual_size > scratch.len() as u64 {
            let expected_more =
                usize::try_from((actual_size - scratch.len() as u64).min(max_to_read))
                    .unwrap_or(usize::MAX);
            scratch.reserve(expected_more);
        }
        if read_append_up_to(&mut file, &mut scratch, max_to_read).is_err() {
            continue;
        }
        if scratch.len() as u64 > file_limit {
            if !is_binary(&scratch) {
                truncated = true;
                if matches.len() >= search_limit {
                    return Ok(FileSearch {
                        matches,
                        truncated: true,
                    });
                }
            }
            continue;
        }
        if !probed_non_binary && is_binary(&scratch) {
            continue;
        }

        match scan_buffer(
            relative,
            &scratch,
            &req.query,
            &lower_query,
            match_chars,
            search_limit,
            &mut matches,
        ) {
            ScanOutcome::Done => {}
            ScanOutcome::LimitExceeded => {
                return Ok(FileSearch {
                    matches,
                    truncated: true,
                });
            }
        }

        if scratch.capacity() > SCRATCH_SHRINK_THRESHOLD {
            scratch.clear();
            scratch.shrink_to(SCRATCH_SHRINK_THRESHOLD);
        }
    }

    Ok(FileSearch { matches, truncated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "kettu-host-kernel-files-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn preview(line: &str, query: &str, max_chars: usize) -> String {
        let lower_query = query.to_lowercase();
        format_file_match_preview(line, query, &lower_query, max_chars)
    }

    #[test]
    fn preview_handles_utf16_surrogates_unicode_expansion_and_whitespace() {
        // Long indented line skips leading whitespace after leading ellipsis.
        let lost = format!("{}needle", " ".repeat(300));
        assert_eq!(preview(&lost, "needle", 300), "\u{2026}needle");

        // Preserves whitespace belonging to the query itself.
        let leading_space_query = format!("{}needle", " ".repeat(310));
        assert_eq!(
            preview(&leading_space_query, " needle", 300),
            "\u{2026} needle"
        );

        // Middle window strips trailing CR and matches exact 300-char length.
        let middle = format!("{}needle{}\r", "a".repeat(300), "b".repeat(300));
        let middle_out = preview(&middle, "needle", 300);
        assert_eq!(
            middle_out,
            format!(
                "\u{2026}{}needle{}\u{2026}",
                "a".repeat(24),
                "b".repeat(268)
            )
        );
        assert_eq!(middle_out.encode_utf16().count(), 300);

        // U+0130 ('İ') expands to 2 UTF-16 code units under toLowerCase().
        let expanding = format!(
            "{}{}Needle{}",
            "\u{0130}".repeat(200),
            "a".repeat(120),
            "b".repeat(10)
        );
        assert_eq!(
            preview(&expanding, "needle", 300),
            format!("\u{2026}{}Needle{}", "a".repeat(24), "b".repeat(10))
        );

        // Emoji surrogate boundaries stay intact across odd/even UTF-16 limits.
        let emojis = format!(
            "x{}\u{1F680}needle\u{1F680}{}",
            "\u{1F600}".repeat(160),
            "\u{1F389}".repeat(160)
        );
        for max_chars in [18, 19, 20, 21, 22, 23, 24, 299, 300] {
            let out = preview(&emojis, "\u{1F680}needle\u{1F680}", max_chars);
            assert!(out.encode_utf16().count() <= max_chars);
            assert!(out.contains("\u{1F680}needle\u{1F680}"));
        }

        // Tiny limits never emit bare adjacent ellipses or split surrogate pairs.
        assert_eq!(
            preview("aaaaa\u{1F600}b", "\u{1F600}", 3),
            "\u{2026}\u{1F600}"
        );
        assert_eq!(
            preview(&format!("x{}", "\u{1F600}".repeat(20)), "absent", 4),
            "x\u{1F600}\u{2026}"
        );
        assert_eq!(preview("abcdef", "absent", 1), "\u{2026}");
        assert_eq!(preview("abc", "a", 0), "");
    }

    #[test]
    fn parse_grep_preserves_order_limits_and_truncated_records() {
        let raw = format!(
            "a.txt\01\0{}NEEDLE\nb.txt\02\0second needle\nc.txt\03\0cut-record-without-newline",
            " ".repeat(310)
        );
        let parsed = parse_grep(&raw, "needle", 2, 300);
        assert_eq!(
            parsed,
            FileSearch {
                matches: vec![
                    FileMatch {
                        path: "a.txt".to_string(),
                        line: 1,
                        text: "\u{2026}NEEDLE".to_string(),
                    },
                    FileMatch {
                        path: "b.txt".to_string(),
                        line: 2,
                        text: "second needle".to_string(),
                    },
                ],
                truncated: false,
            }
        );

        let limited = parse_grep(&raw, "needle", 1, 300);
        assert_eq!(limited.matches.len(), 1);
        assert!(limited.truncated);
    }

    #[test]
    fn scan_files_enforces_limits_binary_budget_order_and_symlink_confinement() {
        let base = make_temp_dir("scan");
        let root = base.join("project");
        let outside = base.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(
            root.join("a.html"),
            format!("<p>other</p>\n{}", " ".repeat(65)),
        )
        .unwrap();
        fs::write(
            root.join("b.html"),
            format!("<p>target</p>\n{}", " ".repeat(65)),
        )
        .unwrap();
        fs::write(root.join("c.txt"), "target\n").unwrap();
        fs::write(root.join("big.txt"), format!("target\n{}", " ".repeat(120))).unwrap();
        let mut bin = vec![b'x'; 150];
        bin[10] = 0;
        fs::write(root.join("blob.bin"), &bin).unwrap();
        let mut small_bin = vec![b'y'; 40];
        small_bin[0] = 0;
        fs::write(root.join("tail.bin"), &small_bin).unwrap();
        fs::write(outside.join("secret.txt"), "target secret\n").unwrap();

        // Try creating a symlink escaping `root`; skip only if OS privileges disallow symlink creation.
        let escape_link = root.join("escape.txt");
        let symlink_created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(outside.join("secret.txt"), &escape_link).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(outside.join("secret.txt"), &escape_link).is_ok()
            }
        };

        let mut paths = vec![
            "../outside/secret.txt".to_string(),
            "a.html".to_string(),
            "b.html".to_string(),
            "c.txt".to_string(),
            "blob.bin".to_string(),
            "big.txt".to_string(),
        ];
        if symlink_created {
            paths.insert(1, "escape.txt".to_string());
        }

        let res_val = run(
            "files.scanFiles",
            json!({
                "root": root.to_string_lossy(),
                "paths": paths,
                "query": "target",
                "walkTruncated": false,
                "readLimit": 100,
                "htmlReadLimit": 500,
                "searchLimit": 500,
                "matchChars": 300,
                "scanBytes": 120
            }),
        )
        .unwrap();
        let res: FileSearch = serde_json::from_value(res_val).unwrap();
        assert_eq!(
            res,
            FileSearch {
                matches: vec![FileMatch {
                    path: "c.txt".to_string(),
                    line: 1,
                    text: "target".to_string(),
                }],
                truncated: true,
            }
        );

        // Exhausting scanBytes followed only by binary files (both >readLimit and <=readLimit)
        // must not falsely set truncated.
        let exact_val = run(
            "files.scanFiles",
            json!({
                "root": root.to_string_lossy(),
                "paths": ["c.txt", "tail.bin", "blob.bin"],
                "query": "absent",
                "walkTruncated": false,
                "readLimit": 100,
                "htmlReadLimit": 500,
                "searchLimit": 500,
                "matchChars": 300,
                "scanBytes": 7
            }),
        )
        .unwrap();
        let exact: FileSearch = serde_json::from_value(exact_val).unwrap();
        assert_eq!(
            exact,
            FileSearch {
                matches: vec![],
                truncated: false,
            }
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn scan_files_preserves_multibyte_utf8_and_exact_limit_boundary() {
        let base = make_temp_dir("unicode");
        let root = base.join("project");
        fs::create_dir_all(&root).unwrap();

        fs::write(
            root.join("first.txt"),
            format!(
                "{}\u{5173}\u{952E}\u{8BCD}{}\nsecond \u{5173}\u{952E}\u{8BCD}\n",
                "\u{4E2D}\u{6587}\u{524D}\u{7F00}".repeat(20),
                "\u{540E}\u{7EED}\u{6587}\u{672C}".repeat(20)
            ),
        )
        .unwrap();
        fs::write(root.join("second.txt"), "third \u{5173}\u{952E}\u{8BCD}\n").unwrap();

        // Exactly 2 matches with limit=2 and another file having a 3rd match sets truncated=true.
        let limited: FileSearch = serde_json::from_value(
            run(
                "files.scanFiles",
                json!({
                    "root": root.to_string_lossy(),
                    "paths": ["first.txt", "second.txt"],
                    "query": "\u{5173}\u{952E}\u{8BCD}",
                    "walkTruncated": false,
                    "readLimit": 1048576,
                    "htmlReadLimit": 10000000,
                    "searchLimit": 2,
                    "matchChars": 40,
                    "scanBytes": 67108864
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(limited.truncated);
        assert_eq!(limited.matches.len(), 2);
        assert_eq!(limited.matches[0].path, "first.txt");
        assert_eq!(limited.matches[0].line, 1);
        assert!(limited.matches[0].text.encode_utf16().count() <= 40);
        assert!(limited.matches[0].text.contains("\u{5173}\u{952E}\u{8BCD}"));
        assert_eq!(limited.matches[1].line, 2);

        // Exactly 3 matches with limit=3 and no more matches keeps truncated=false.
        let exact: FileSearch = serde_json::from_value(
            run(
                "files.scanFiles",
                json!({
                    "root": root.to_string_lossy(),
                    "paths": ["first.txt", "second.txt"],
                    "query": "\u{5173}\u{952E}\u{8BCD}",
                    "walkTruncated": false,
                    "readLimit": 1048576,
                    "htmlReadLimit": 10000000,
                    "searchLimit": 3,
                    "matchChars": 40,
                    "scanBytes": 67108864
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(!exact.truncated);
        assert_eq!(exact.matches.len(), 3);
        assert_eq!(exact.matches[2].path, "second.txt");

        let _ = fs::remove_dir_all(&base);
    }
}
