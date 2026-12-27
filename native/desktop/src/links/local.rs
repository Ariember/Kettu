//! Pure classification and workspace-boundary resolution for local file and image links
//! inside session Markdown replies and code-block headers.
use crate::ui::Theme;

const MAX_LINK_LEN: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkIntent {
    Web,
    Local(LocalTarget),
    Rejected(RejectReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalTarget {
    pub(crate) path: String,
    pub(crate) line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedWorkspaceFile {
    pub(crate) relative_path: String,
    pub(crate) line: Option<u32>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedAgentFile {
    pub(crate) absolute_path: String,
    pub(crate) relative_path: String,
    pub(crate) line: Option<u32>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutsideTarget {
    pub(crate) path: String,
    pub(crate) line: Option<u32>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkResolution {
    InWorkspace(ResolvedWorkspaceFile),
    InAgentFolder(ResolvedAgentFile),
    OutsideCandidate(OutsideTarget),
    Rejected(RejectReason),
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkClickTarget {
    FilesPane,
    DefaultApp,
}

#[allow(dead_code)]
pub(crate) fn file_link_click_target(local_available: bool, mod_key: bool) -> LinkClickTarget {
    if local_available && mod_key {
        LinkClickTarget::DefaultApp
    } else {
        LinkClickTarget::FilesPane
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RejectReason {
    UnsupportedScheme,
    InvalidPath,
    OutsideWorkspace,
    WorkspaceUnavailable,
}

pub(crate) fn reject_message(reason: RejectReason, t: Theme) -> &'static str {
    match reason {
        RejectReason::UnsupportedScheme => t.tr(
            "Only web addresses and workspace file links can be opened here.",
            "仅支持打开网页地址或当前工作区内的文件链接。",
        ),
        RejectReason::InvalidPath => t.tr(
            "This file link is invalid or uses a blocked path.",
            "该文件链接无效或包含受限路径。",
        ),
        RejectReason::OutsideWorkspace => t.tr(
            "Only files inside the session’s workspace can be opened here.",
            "仅支持打开当前会话工作区内的文件。",
        ),
        RejectReason::WorkspaceUnavailable => t.tr(
            "The session’s workspace is not ready to open local files.",
            "当前会话工作区尚未就绪或不可用，无法打开本地文件。",
        ),
    }
}

fn has_unsafe_chars(value: &str) -> bool {
    value.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
    })
}

fn has_mixed_separators(value: &str) -> bool {
    value.contains('/') && value.contains('\\')
}

fn is_windows_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn is_rooted_windows_drive(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && bytes[3] == b'/'
}

fn split_uri_scheme(value: &str) -> Option<&str> {
    let colon = value.find(':')?;
    if colon == 0 {
        return None;
    }
    let scheme = &value[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')) {
        Some(scheme)
    } else {
        None
    }
}

fn parse_positive_u32(raw: &str) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value = raw.parse::<u32>().ok()?;
    (value >= 1).then_some(value)
}

fn parse_line_fragment(fragment: &str) -> Option<u32> {
    let rest = fragment
        .strip_prefix('L')
        .or_else(|| fragment.strip_prefix('l'))?;
    if let Some((start, end)) = rest.split_once('-') {
        let start_num = parse_positive_u32(start)?;
        let end_clean = end
            .strip_prefix('L')
            .or_else(|| end.strip_prefix('l'))
            .unwrap_or(end);
        let end_num = parse_positive_u32(end_clean)?;
        (end_num >= start_num).then_some(start_num)
    } else {
        parse_positive_u32(rest)
    }
}

fn strip_colon_line_suffix(path: &str) -> (&str, Option<u32>) {
    // Preserve Windows drive colon `C:/...` by only inspecting colons after the last separator.
    let min_pos = path.rfind(['/', '\\']).map_or(0, |idx| idx + 1);
    let tail = &path[min_pos..];
    let Some(first_colon_rel) = tail.find(':') else {
        return (path, None);
    };
    let stem = &tail[..first_colon_rel];
    let after = &tail[first_colon_rel + 1..];
    if stem.is_empty() || after.is_empty() {
        return (path, None);
    }
    let line = if let Some((l, c)) = after.split_once(':') {
        parse_positive_u32(l).filter(|_| parse_positive_u32(c).is_some())
    } else if let Some((l, end)) = after.split_once('-') {
        parse_positive_u32(l)
            .filter(|&start| parse_positive_u32(end).is_some_and(|end| end >= start))
    } else {
        parse_positive_u32(after)
    };
    if let Some(line) = line {
        (&path[..min_pos + first_colon_rel], Some(line))
    } else {
        (path, None)
    }
}

fn is_bare_file_with_line(value: &str) -> bool {
    let (base, line) = strip_colon_line_suffix(value);
    if line.is_none() || base.contains(['/', '\\', '?', '#']) {
        return false;
    }
    let Some((name, ext)) = base.rsplit_once('.') else {
        return false;
    };
    !name.is_empty()
        && !ext.is_empty()
        && ext.len() <= 16
        && !ext.eq_ignore_ascii_case("localhost")
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        && ext.as_bytes()[0].is_ascii_alphabetic()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Strictly decodes `%XX` bytes inside a `file://` URI while rejecting encoded separators,
/// encoded dots, double-encoding (`%25`), control bytes, and invalid UTF-8.
pub(crate) fn decode_file_uri_path(raw: &str) -> Result<String, RejectReason> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(RejectReason::InvalidPath);
            }
            let hi = hex_value(bytes[i + 1]).ok_or(RejectReason::InvalidPath)?;
            let lo = hex_value(bytes[i + 2]).ok_or(RejectReason::InvalidPath)?;
            let decoded = (hi << 4) | lo;
            if decoded < 0x20 || decoded == 0x7f || matches!(decoded, b'/' | b'\\' | b'.' | b'%') {
                return Err(RejectReason::InvalidPath);
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let text = String::from_utf8(out).map_err(|_| RejectReason::InvalidPath)?;
    if has_unsafe_chars(&text) {
        return Err(RejectReason::InvalidPath);
    }
    Ok(text)
}

fn has_blocked_percent_escape(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            let decoded = (hi << 4) | lo;
            if decoded < 0x20 || decoded == 0x7f || matches!(decoded, b'/' | b'\\' | b'.' | b'%') {
                return true;
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    false
}

fn parse_file_uri(raw: &str) -> Result<LocalTarget, RejectReason> {
    let rest = raw
        .get(5..)
        .filter(|_| {
            raw.get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
        })
        .ok_or(RejectReason::UnsupportedScheme)?;
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return Err(RejectReason::UnsupportedScheme);
    };
    if after_slashes.contains('\\') || after_slashes.contains('?') {
        return Err(RejectReason::InvalidPath);
    }
    let (without_frag, frag_line) = match after_slashes.split_once('#') {
        Some((before, frag)) => (
            before,
            Some(parse_line_fragment(frag).ok_or(RejectReason::InvalidPath)?),
        ),
        None => (after_slashes, None),
    };
    let slash_idx = without_frag.find('/').ok_or(RejectReason::InvalidPath)?;
    let authority = &without_frag[..slash_idx];
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return Err(RejectReason::OutsideWorkspace);
    }
    let encoded_path = &without_frag[slash_idx..];
    let decoded = decode_file_uri_path(encoded_path)?;
    let normalized = if is_rooted_windows_drive(&decoded) {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    let (clean_path, colon_line) = strip_colon_line_suffix(normalized);
    if frag_line.is_some() && colon_line.is_some() {
        return Err(RejectReason::InvalidPath);
    }
    Ok(LocalTarget {
        path: clean_path.to_owned(),
        line: frag_line.or(colon_line),
    })
}

pub(crate) fn classify_link(raw: &str) -> LinkIntent {
    if has_unsafe_chars(raw) {
        return LinkIntent::Rejected(RejectReason::InvalidPath);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LINK_LEN || trimmed.contains("<redacted>") {
        return LinkIntent::Rejected(RejectReason::InvalidPath);
    }
    if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return LinkIntent::Web;
    }
    if trimmed.starts_with('#') {
        return LinkIntent::Rejected(RejectReason::UnsupportedScheme);
    }
    if trimmed.starts_with("//") || trimmed.starts_with("\\\\") {
        return LinkIntent::Rejected(RejectReason::InvalidPath);
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        return LinkIntent::Rejected(RejectReason::OutsideWorkspace);
    }
    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        return match parse_file_uri(trimmed) {
            Ok(target) => LinkIntent::Local(target),
            Err(reason) => LinkIntent::Rejected(reason),
        };
    }
    if has_mixed_separators(trimmed) || trimmed.contains('?') || has_blocked_percent_escape(trimmed)
    {
        return LinkIntent::Rejected(RejectReason::InvalidPath);
    }
    if !is_windows_drive_path(trimmed)
        && !is_bare_file_with_line(trimmed)
        && split_uri_scheme(trimmed).is_some()
    {
        return LinkIntent::Rejected(RejectReason::UnsupportedScheme);
    }

    let (without_frag, frag_line) = match trimmed.split_once('#') {
        Some((before, frag)) => match parse_line_fragment(frag) {
            Some(line) => (before, Some(line)),
            None => return LinkIntent::Rejected(RejectReason::InvalidPath),
        },
        None => (trimmed, None),
    };
    let (clean_path, colon_line) = strip_colon_line_suffix(without_frag);
    if frag_line.is_some() && colon_line.is_some() {
        return LinkIntent::Rejected(RejectReason::InvalidPath);
    }
    if clean_path.is_empty() {
        return LinkIntent::Rejected(RejectReason::InvalidPath);
    }
    LinkIntent::Local(LocalTarget {
        path: clean_path.replace('\\', "/"),
        line: frag_line.or(colon_line),
    })
}

fn looks_like_bare_domain(path: &str) -> bool {
    if path.contains('/') {
        return false;
    }
    let Some((_, tld)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        tld.to_ascii_lowercase().as_str(),
        "com" | "org" | "net" | "edu" | "gov" | "io" | "dev" | "app" | "ai" | "co" | "cn"
    )
}

fn validate_relative_segments(rel: &str) -> Result<(), RejectReason> {
    if rel.is_empty()
        || rel.len() > MAX_LINK_LEN
        || rel.contains("<redacted>")
        || has_unsafe_chars(rel)
        || rel.contains('\\')
        || rel
            .chars()
            .any(|ch| matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(RejectReason::InvalidPath);
    }
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(if segment == ".." {
                RejectReason::OutsideWorkspace
            } else {
                RejectReason::InvalidPath
            });
        }
        if segment.ends_with(['.', ' ']) || segment.eq_ignore_ascii_case(".git") {
            return Err(RejectReason::InvalidPath);
        }
    }
    Ok(())
}

/// Accepts a code-block header title only when it clearly identifies a workspace file path
/// (not a version string, plain title, bare domain, URL, or blocked path).
pub(crate) fn parse_explicit_code_file(raw: &str) -> Option<LocalTarget> {
    if has_unsafe_chars(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let LinkIntent::Local(target) = classify_link(trimmed) else {
        return None;
    };
    if looks_like_bare_domain(&target.path) {
        return None;
    }
    let has_sep = target.path.contains('/');
    let has_alpha_ext = target
        .path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 16
                && ext.as_bytes()[0].is_ascii_alphabetic()
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        });
    if !has_sep && !has_alpha_ext {
        return None;
    }
    let rel_preview = target.path.strip_prefix("./").unwrap_or(&target.path);
    let check_part = if is_windows_drive_path(rel_preview) {
        &rel_preview[3..]
    } else if let Some(stripped) = rel_preview.strip_prefix('/') {
        stripped
    } else {
        rel_preview
    };
    validate_relative_segments(check_part).ok()?;
    Some(target)
}

pub(crate) fn is_explicit_code_file_path(raw: &str) -> bool {
    parse_explicit_code_file(raw).is_some()
}

#[allow(dead_code)]
pub(crate) fn resolve_in_workspace(
    target: &LocalTarget,
    workspace_root: &str,
) -> Result<ResolvedWorkspaceFile, RejectReason> {
    resolve_in_workspace_for(target, workspace_root, cfg!(windows))
}

fn resolve_in_workspace_for(
    target: &LocalTarget,
    workspace_root: &str,
    case_insensitive: bool,
) -> Result<ResolvedWorkspaceFile, RejectReason> {
    if has_unsafe_chars(workspace_root) {
        return Err(RejectReason::WorkspaceUnavailable);
    }
    let root_trimmed = workspace_root.trim();
    if root_trimmed.is_empty() {
        return Err(RejectReason::WorkspaceUnavailable);
    }
    let root = root_trimmed.replace('\\', "/");
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return Err(RejectReason::WorkspaceUnavailable);
    }
    let raw_path = target.path.as_str();
    let is_abs = raw_path.starts_with('/') || is_windows_drive_path(raw_path);
    let relative = if is_abs {
        let prefix = raw_path
            .get(..root.len())
            .ok_or(RejectReason::OutsideWorkspace)?;
        let matches = if case_insensitive {
            prefix.eq_ignore_ascii_case(root)
        } else {
            prefix == root
        };
        if !matches {
            return Err(RejectReason::OutsideWorkspace);
        }
        raw_path
            .get(root.len()..)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or(RejectReason::OutsideWorkspace)?
    } else {
        raw_path.strip_prefix("./").unwrap_or(raw_path)
    };

    validate_relative_segments(relative)?;
    let checked = crate::files_live::relative_path(workspace_root, relative)
        .ok_or(RejectReason::InvalidPath)?;
    Ok(ResolvedWorkspaceFile {
        relative_path: checked,
        line: target.line,
    })
}

/// Resolves an absolute or `file://` target inside a session agent's own read-only folder
/// (for example `~/.gemini/antigravity-cli/brain/<sessionId>`). Never traverses out of it.
#[allow(dead_code)]
pub(crate) fn resolve_agent_file(
    target: &LocalTarget,
    agent_folder: &str,
) -> Option<ResolvedAgentFile> {
    resolve_agent_file_for(target, agent_folder, cfg!(windows))
}

#[allow(dead_code)]
fn resolve_agent_file_for(
    target: &LocalTarget,
    agent_folder: &str,
    case_insensitive: bool,
) -> Option<ResolvedAgentFile> {
    if has_unsafe_chars(agent_folder) {
        return None;
    }
    let trimmed = agent_folder.trim();
    if trimmed.is_empty() {
        return None;
    }
    let root = trimmed.replace('\\', "/");
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return None;
    }
    let raw_path = target.path.as_str();
    let is_abs = raw_path.starts_with('/') || is_windows_drive_path(raw_path);
    if !is_abs {
        return None;
    }
    let prefix = raw_path.get(..root.len())?;
    let matches = if case_insensitive {
        prefix.eq_ignore_ascii_case(root)
    } else {
        prefix == root
    };
    if !matches {
        return None;
    }
    let relative = raw_path.get(root.len()..)?.strip_prefix('/')?;
    validate_relative_segments(relative).ok()?;
    Some(ResolvedAgentFile {
        absolute_path: format!("{root}/{relative}"),
        relative_path: relative.to_owned(),
        line: target.line,
    })
}

/// Extracts an outside-project path candidate (`/...`, `C:/...`, `~/...`, `file:///...`)
/// suitable for host `files.statOutside` probing, while rejecting UNC/device/traversal/control paths.
#[allow(dead_code)]
pub(crate) fn parse_outside_target(raw: &str) -> Option<OutsideTarget> {
    if has_unsafe_chars(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LINK_LEN || trimmed.contains("<redacted>") {
        return None;
    }
    if trimmed.starts_with("//")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with(r"\??\")
        || trimmed.contains('?')
        || has_blocked_percent_escape(trimmed)
    {
        return None;
    }
    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        let parsed = parse_file_uri(trimmed).ok()?;
        let normalized = parsed.path;
        if !(normalized.starts_with('/') || is_windows_drive_path(&normalized)) {
            return None;
        }
        let check_part = if is_windows_drive_path(&normalized) {
            &normalized[3..]
        } else {
            normalized.trim_start_matches('/')
        };
        if !check_part.is_empty() {
            validate_relative_segments(check_part.trim_end_matches('/')).ok()?;
        }
        return Some(OutsideTarget {
            path: normalized,
            line: parsed.line,
        });
    }
    if has_mixed_separators(trimmed) {
        return None;
    }
    if !is_windows_drive_path(trimmed) && split_uri_scheme(trimmed).is_some() {
        return None;
    }
    let (without_frag, frag_line) = match trimmed.split_once('#') {
        Some((before, frag)) => (before, Some(parse_line_fragment(frag)?)),
        None => (trimmed, None),
    };
    let (clean_path, colon_line) = strip_colon_line_suffix(without_frag);
    if frag_line.is_some() && colon_line.is_some() {
        return None;
    }
    let normalized = clean_path.replace('\\', "/");
    let is_home = normalized == "~" || normalized.starts_with("~/");
    let is_abs = normalized.starts_with('/') || is_windows_drive_path(&normalized);
    if !is_home && !is_abs {
        return None;
    }
    let check_part = if let Some(rest) = normalized.strip_prefix("~/") {
        rest
    } else if normalized == "~" {
        ""
    } else if is_windows_drive_path(&normalized) {
        &normalized[3..]
    } else {
        normalized.trim_start_matches('/')
    };
    if !check_part.is_empty() {
        validate_relative_segments(check_part.trim_end_matches('/')).ok()?;
    }
    Some(OutsideTarget {
        path: normalized,
        line: frag_line.or(colon_line),
    })
}

/// Classifies a local reference against the workspace root, the optional session agent folder,
/// and validated outside-project candidates.
#[allow(dead_code)]
pub(crate) fn resolve_link_scope(
    raw: &str,
    workspace_root: &str,
    agent_folder: Option<&str>,
) -> LinkResolution {
    resolve_link_scope_for(raw, workspace_root, agent_folder, cfg!(windows))
}

#[allow(dead_code)]
fn resolve_link_scope_for(
    raw: &str,
    workspace_root: &str,
    agent_folder: Option<&str>,
    case_insensitive: bool,
) -> LinkResolution {
    match classify_link(raw) {
        LinkIntent::Local(target) => {
            match resolve_in_workspace_for(&target, workspace_root, case_insensitive) {
                Ok(in_ws) => LinkResolution::InWorkspace(in_ws),
                Err(reason) => {
                    if let Some(af) = agent_folder
                        && let Some(agent_file) =
                            resolve_agent_file_for(&target, af, case_insensitive)
                    {
                        return LinkResolution::InAgentFolder(agent_file);
                    }
                    if reason == RejectReason::OutsideWorkspace
                        && let Some(outside) = parse_outside_target(raw)
                    {
                        return LinkResolution::OutsideCandidate(outside);
                    }
                    LinkResolution::Rejected(reason)
                }
            }
        }
        LinkIntent::Rejected(RejectReason::OutsideWorkspace) => {
            if let Some(outside) = parse_outside_target(raw) {
                LinkResolution::OutsideCandidate(outside)
            } else {
                LinkResolution::Rejected(RejectReason::OutsideWorkspace)
            }
        }
        LinkIntent::Rejected(reason) => LinkResolution::Rejected(reason),
        LinkIntent::Web => LinkResolution::Rejected(RejectReason::UnsupportedScheme),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_explicit_web_urls_and_rejects_unknown_schemes() {
        assert_eq!(classify_link("https://example.org/docs"), LinkIntent::Web);
        assert_eq!(classify_link("HTTP://localhost:3000/a"), LinkIntent::Web);
        assert_eq!(
            classify_link("https://example.org/pic.png"),
            LinkIntent::Web
        );
        for bad in [
            "javascript:alert(1)",
            "vscode:file/E:/code/Kettu/README.md",
            "data:text/html,hi",
            "mailto:user@example.org",
            "cmd:/c calc",
            "ssh://host/path",
            "ftp://example.org/a",
            "file:relative.rs",
            "http:no-slashes",
            "#section-only",
        ] {
            assert_eq!(
                classify_link(bad),
                LinkIntent::Rejected(RejectReason::UnsupportedScheme),
                "expected unsupported scheme for {bad}"
            );
        }
    }

    #[test]
    fn resolves_valid_relative_absolute_file_uri_and_line_links() {
        let cases = [
            ("README.md", "/work/repo", false, "README.md", None),
            (
                "./src/links.rs:42",
                "/work/repo",
                false,
                "src/links.rs",
                Some(42),
            ),
            (
                "src/links.rs:10:5",
                "/work/repo",
                false,
                "src/links.rs",
                Some(10),
            ),
            (
                "src/links.rs#L12-L20",
                "/work/repo",
                false,
                "src/links.rs",
                Some(12),
            ),
            (
                "docs/diagram.png",
                "/work/repo",
                false,
                "docs/diagram.png",
                None,
            ),
            (
                "file:///work/repo/src/main.rs#L9",
                "/work/repo",
                false,
                "src/main.rs",
                Some(9),
            ),
            (
                "file://localhost/work/repo/docs/my%20note.md",
                "/work/repo",
                false,
                "docs/my note.md",
                None,
            ),
            (
                "file:///E:/code/Kettu/src/links.rs#L15-L30",
                r"E:\code\Kettu",
                true,
                "src/links.rs",
                Some(15),
            ),
            (
                r"E:\code\Kettu\src\links.rs:88",
                r"E:\code\Kettu",
                true,
                "src/links.rs",
                Some(88),
            ),
            ("README.md:7", r"E:\code\Kettu", true, "README.md", Some(7)),
        ];
        for (raw, root, ci, expected_path, expected_line) in cases {
            let LinkIntent::Local(target) = classify_link(raw) else {
                panic!("expected Local intent for {raw}");
            };
            let resolved = resolve_in_workspace_for(&target, root, ci)
                .unwrap_or_else(|err| panic!("expected ok for {raw}, got {err:?}"));
            assert_eq!(resolved.relative_path, expected_path, "path for {raw}");
            assert_eq!(resolved.line, expected_line, "line for {raw}");
        }
    }

    #[test]
    fn rejects_traversal_prefix_collision_mixed_paths_encoding_git_and_controls() {
        for raw in [
            "../outside.rs",
            "src/../../outside.rs",
            "src/../secret.rs",
            "/work/repo-other/secret.rs",
            "/etc/passwd",
            "file:///etc/passwd",
            "file://evil.example/work/repo/README.md",
            "~/secret.txt",
            r"\\server\share\file.rs",
            "//evil.example/file.rs",
            r"src/foo\bar.rs",
            r"E:\code/Kettu\src/main.rs",
            r"file:///E:/code/Kettu\src/main.rs",
            "file:///work/repo/%2e%2e/secret.rs",
            "file:///work/repo/src/%2fetc/passwd",
            "file:///work/repo/src/%5c..%5csecret",
            "file:///work/repo/src/%252e%252e/secret",
            "file:///work/repo/src/a%00b.rs",
            "src/%2e%2e/secret.rs",
            "src/main.rs\n",
            "\r\nsrc/main.rs",
            "src/a\0b.rs",
            "src/\u{202E}txt.exe",
            ".git/config",
            ".GIT/HEAD",
            "nested/.git/config",
            "file:///work/repo/.git/config",
            "src/links.rs#L0",
            "src/links.rs#L20-L10",
            "src/links.rs?token=secret",
        ] {
            let outcome = match classify_link(raw) {
                LinkIntent::Local(target) => resolve_in_workspace_for(&target, "/work/repo", false),
                LinkIntent::Rejected(reason) => Err(reason),
                LinkIntent::Web => panic!("unexpected Web intent for {raw}"),
            };
            assert!(outcome.is_err(), "must reject {raw}");
        }
    }

    #[test]
    fn code_block_header_clickable_only_for_explicit_file_paths() {
        for ok in [
            "src/links.rs",
            "src/links.rs:42",
            "README.md",
            "Cargo.toml",
            "docs/arch.png",
        ] {
            assert!(
                is_explicit_code_file_path(ok),
                "expected clickable code file path for {ok}"
            );
        }
        for bad in [
            "",
            "v1.2",
            "3.14",
            "Example 1.0",
            "example.com",
            "https://example.org/a.rs",
            "../escape.rs",
            ".git/config",
            "vscode:file/src/main.rs",
            r"src/foo\bar.rs",
        ] {
            assert!(
                !is_explicit_code_file_path(bad),
                "expected non-clickable code header for {bad}"
            );
        }
    }

    #[test]
    fn resolves_agent_folder_and_outside_candidates_safely() {
        let brain_posix = "/Users/dev/.gemini/antigravity-cli/brain/sess-1";
        assert_eq!(
            resolve_link_scope_for(
                "/Users/dev/.gemini/antigravity-cli/brain/sess-1/plan.md:14",
                "/work/repo",
                Some(brain_posix),
                false,
            ),
            LinkResolution::InAgentFolder(ResolvedAgentFile {
                absolute_path: "/Users/dev/.gemini/antigravity-cli/brain/sess-1/plan.md".into(),
                relative_path: "plan.md".into(),
                line: Some(14),
            })
        );
        let brain_win = r"C:\Users\dev\.gemini\antigravity-cli\brain\sess-2";
        assert_eq!(
            resolve_link_scope_for(
                r"c:\users\dev\.gemini\antigravity-cli\brain\sess-2\walkthrough.md#L5",
                r"E:\code\Kettu",
                Some(brain_win),
                true,
            ),
            LinkResolution::InAgentFolder(ResolvedAgentFile {
                absolute_path: "C:/Users/dev/.gemini/antigravity-cli/brain/sess-2/walkthrough.md"
                    .into(),
                relative_path: "walkthrough.md".into(),
                line: Some(5),
            })
        );
        // Outside absolute and home paths become OutsideCandidate for host statOutside verification.
        assert_eq!(
            resolve_link_scope_for("~/notes/todo.md:8", "/work/repo", Some(brain_posix), false),
            LinkResolution::OutsideCandidate(OutsideTarget {
                path: "~/notes/todo.md".into(),
                line: Some(8),
            })
        );
        assert_eq!(
            resolve_link_scope_for(
                "/opt/docs/guide.pdf",
                "/work/repo",
                Some(brain_posix),
                false,
            ),
            LinkResolution::OutsideCandidate(OutsideTarget {
                path: "/opt/docs/guide.pdf".into(),
                line: None,
            })
        );
        // Traversal, prefix collision, UNC, device paths, and .git stay rejected.
        for bad in [
            "/Users/dev/.gemini/antigravity-cli/brain/sess-1/../sess-2/plan.md",
            "/Users/dev/.gemini/antigravity-cli/brain/sess-10/plan.md",
            r"\\server\share\notes.md",
            r"\??\C:\Windows\System32\cmd.exe",
            "~/../etc/passwd",
            "/opt/repo/.git/config",
        ] {
            let res = resolve_link_scope_for(bad, "/work/repo", Some(brain_posix), false);
            assert!(
                !matches!(res, LinkResolution::InAgentFolder(_)),
                "must not resolve as agent file: {bad}"
            );
            if bad != "/Users/dev/.gemini/antigravity-cli/brain/sess-10/plan.md" {
                assert!(
                    matches!(res, LinkResolution::Rejected(_)),
                    "must reject unsafe outside path: {bad}, got {res:?}"
                );
            }
        }
        assert_eq!(
            file_link_click_target(true, false),
            LinkClickTarget::FilesPane
        );
        assert_eq!(
            file_link_click_target(true, true),
            LinkClickTarget::DefaultApp
        );
        assert_eq!(
            file_link_click_target(false, true),
            LinkClickTarget::FilesPane
        );
    }
}
