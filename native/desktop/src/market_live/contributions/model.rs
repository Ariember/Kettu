//! Wire models, link-pattern matching, URL extraction, draft mention reference helpers,
//! and icon/error mapping for installed plugin contributions (`plugins.refs`,
//! `plugins.mentionSearch`, `plugins.linkCard`, and `plugins.resources`).
use std::collections::HashSet;
use std::io::Cursor;
use std::ops::Range;
use std::sync::Arc;

use gpui::{Image, ImageFormat};
use serde::{Deserialize, Serialize};

use crate::{base64::decode_base64, ui::Theme};

pub(crate) const MAX_MENTIONS_PER_MESSAGE: usize = 10;
pub(crate) const MAX_MENTION_QUERY_CHARS: usize = 200;
const LINK_TITLE_CLIP_CHARS: usize = 48;
const MAX_CONTRIB_IMAGE_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionMentionDecl {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) icon: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionLinkDecl {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) patterns: Vec<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionRefSource {
    pub(crate) plugin_id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) mentions: Vec<ContributionMentionDecl>,
    #[serde(default)]
    pub(crate) links: Vec<ContributionLinkDecl>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionError {
    pub(crate) code: String,
    #[serde(default)]
    pub(crate) detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionMentionItem {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) end: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    pub(crate) word: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionLinkBadge {
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) tone: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionLinkField {
    pub(crate) label: String,
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) mono: bool,
    #[serde(default)]
    pub(crate) tone: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionLinkMedia {
    pub(crate) src: String,
    #[serde(default)]
    pub(crate) alt: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionLinkFooter {
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) secondary: Option<String>,
    #[serde(default)]
    pub(crate) image: Option<String>,
    #[serde(default)]
    pub(crate) tag: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionLinkCard {
    #[serde(default = "default_link_template")]
    pub(crate) template: String,
    #[serde(default)]
    pub(crate) label: Option<String>,
    #[serde(default)]
    pub(crate) end: Option<String>,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) badges: Vec<ContributionLinkBadge>,
    #[serde(default)]
    pub(crate) fields: Vec<ContributionLinkField>,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) media: Option<ContributionLinkMedia>,
    #[serde(default)]
    pub(crate) footer: Option<ContributionLinkFooter>,
}

fn default_link_template() -> String {
    "summary".to_owned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum ResourceKind {
    #[default]
    Commands,
    Roles,
    Themes,
    Templates,
}

impl ResourceKind {
    pub(crate) const ALL: [Self; 4] = [Self::Commands, Self::Roles, Self::Themes, Self::Templates];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Commands => "commands",
            Self::Roles => "roles",
            Self::Themes => "themes",
            Self::Templates => "templates",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Commands => t.tr("Commands", "命令"),
            Self::Roles => t.tr("Roles", "角色"),
            Self::Themes => t.tr("Themes", "主题"),
            Self::Templates => t.tr("Templates", "模板"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContributionResource {
    pub(crate) plugin_title: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) file_label: String,
    #[serde(default)]
    pub(crate) qualified_command: Option<String>,
}

/// Plugin mention reference attached to a composer draft / outgoing user message,
/// matching `@shared/plugin-refs`'s `PluginMentionRef` and `UserContent` `ref` shape.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginMentionRef {
    pub(crate) plugin_id: String,
    pub(crate) source: String,
    pub(crate) item: String,
    pub(crate) word: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatchedPluginLink {
    pub(crate) plugin_id: String,
    pub(crate) plugin_title: String,
    pub(crate) plugin_icon: Option<String>,
    pub(crate) link_id: String,
    pub(crate) default_icon: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum LinkCardEntry {
    Loading,
    Ready(Box<ContributionLinkCard>),
    Failed(ContributionError),
}

#[derive(Clone, Debug)]
pub(crate) struct MentionSourceAnswer {
    pub(crate) query: String,
    pub(crate) items: Vec<ContributionMentionItem>,
    pub(crate) truncated: bool,
    pub(crate) error: Option<ContributionError>,
}

#[derive(Clone, Debug)]
pub(crate) struct MentionGroupView {
    pub(crate) plugin_id: String,
    pub(crate) plugin_title: String,
    pub(crate) plugin_icon: Option<String>,
    pub(crate) source_id: String,
    pub(crate) source_title: String,
    pub(crate) default_icon: Option<String>,
    pub(crate) items: Vec<ContributionMentionItem>,
    pub(crate) truncated: bool,
    pub(crate) searching: bool,
    pub(crate) error: Option<ContributionError>,
}

/// Decodes a bounded `data:image/(png|jpeg|webp);base64,...` payload off the UI thread
/// into a static PNG `Arc<gpui::Image>` scaled to fit `(max_w, max_h)`.
pub(crate) fn decode_contribution_image(
    data_url: &str,
    max_w: u32,
    max_h: u32,
    square_crop: bool,
) -> Option<Arc<Image>> {
    let (header, encoded) = data_url.split_once(',')?;
    let format = match header {
        "data:image/png;base64" => image::ImageFormat::Png,
        "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
        "data:image/webp;base64" => image::ImageFormat::WebP,
        _ => return None,
    };
    let bytes = decode_base64(encoded, MAX_CONTRIB_IMAGE_BYTES)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode().ok()?;
    if source.width() == 0 || source.height() == 0 {
        return None;
    }
    let resized = if square_crop {
        let side = source.width().min(source.height());
        let cropped = source.crop_imm(
            (source.width() - side) / 2,
            (source.height() - side) / 2,
            side,
            side,
        );
        cropped.thumbnail(max_w.max(1), max_h.max(1))
    } else {
        source.thumbnail(max_w.max(1), max_h.max(1))
    };
    let mut png = Cursor::new(Vec::new());
    resized.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png.into_inner(),
    )))
}

pub(crate) fn contribution_icon_name(token: Option<&str>, fallback: &'static str) -> &'static str {
    match token {
        Some("alert") => "Alert02Icon",
        Some("bell") => "Notification01Icon",
        Some("branch") => "GitBranchIcon",
        Some("bug") => "Bug01Icon",
        Some("calendar") => "Calendar01Icon",
        Some("chart") => "ChartLineData01Icon",
        Some("check") => "Tick02Icon",
        Some("clock") => "Clock01Icon",
        Some("code") => "CodeIcon",
        Some("comment") => "Comment01Icon",
        Some("database") => "DatabaseIcon",
        Some("file") => "File01Icon",
        Some("flag") => "Flag01Icon",
        Some("folder") => "Folder01Icon",
        Some("globe") => "GlobeIcon",
        Some("info") => "InformationCircleIcon",
        Some("link") => "Link01Icon",
        Some("list") => "ListViewIcon",
        Some("lock") => "LockIcon",
        Some("mail") => "Mail01Icon",
        Some("play") => "PlayIcon",
        Some("plus") => "PlusSignIcon",
        Some("pull-request") => "GitPullRequestIcon",
        Some("reload") => "ArrowReloadHorizontalIcon",
        Some("rocket") => "RocketIcon",
        Some("search") => "Search01Icon",
        Some("settings") => "Settings01Icon",
        Some("sparkles") => "SparklesIcon",
        Some("star") => "StarIcon",
        Some("tag") => "Tag01Icon",
        Some("tool") => "Wrench01Icon",
        Some("trash") => "Delete02Icon",
        Some("user") => "UserIcon",
        _ => fallback,
    }
}

pub(crate) fn contribution_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "timeout" => t.tr("Plugin took too long to answer.", "插件响应超时。"),
        "disabled" => t.tr("Plugin is turned off.", "插件已关闭。"),
        "crashed" => t.tr(
            "Plugin script stopped unexpectedly.",
            "插件脚本已停止运行。",
        ),
        "unavailable" => t.tr("Plugin is unavailable right now.", "插件当前不可用。"),
        "invalid" => t.tr(
            "Plugin returned an unexpected answer.",
            "插件返回了无效数据。",
        ),
        "not_found" => t.tr("Source not found.", "未找到该数据源。"),
        "request_failed" => t.tr("Couldn't reach the plugin.", "无法连接到插件。"),
        _ => t.tr("Plugin couldn't answer.", "插件未能返回结果。"),
    }
}

pub(crate) fn clip_link_title(title: &str) -> String {
    let chars: Vec<char> = title.chars().collect();
    if chars.len() > LINK_TITLE_CLIP_CHARS {
        let mut s: String = chars[..LINK_TITLE_CLIP_CHARS - 1].iter().collect();
        s.push('…');
        s
    } else {
        title.to_owned()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PatternSegment<'a> {
    Literal(&'a str),
    Any,
    Capture,
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedPattern<'a> {
    host: String,
    segments: Vec<PatternSegment<'a>>,
    rest: bool,
}

fn parse_link_pattern(text: &str) -> Option<ParsedPattern<'_>> {
    if text.len() > 200 {
        return None;
    }
    let rest = text.strip_prefix("https://")?;
    if rest
        .chars()
        .any(|c| matches!(c, '?' | '#' | '\\') || c.is_whitespace())
    {
        return None;
    }
    let (host_raw, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => (rest, ""),
    };
    let host = host_raw.to_ascii_lowercase();
    if host.is_empty() || host.contains(':') || host.contains('@') {
        return None;
    }
    let mut parts: Vec<&str> = if path_raw.is_empty() {
        Vec::new()
    } else {
        path_raw.split('/').collect()
    };
    if parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    if parts.len() > 12 {
        return None;
    }
    let mut segments = Vec::with_capacity(parts.len());
    let mut tail = false;
    for (idx, part) in parts.iter().enumerate() {
        if *part == "**" {
            if idx + 1 != parts.len() {
                return None;
            }
            tail = true;
        } else if *part == "*" {
            segments.push(PatternSegment::Any);
        } else if part.starts_with('{') && part.ends_with('}') && part.len() >= 3 {
            segments.push(PatternSegment::Capture);
        } else if !part.is_empty() && *part != "." && *part != ".." {
            segments.push(PatternSegment::Literal(part));
        } else {
            return None;
        }
    }
    Some(ParsedPattern {
        host,
        segments,
        rest: tail,
    })
}

fn domain_covers(pattern_host: &str, url_host: &str) -> bool {
    if let Some(suffix) = pattern_host.strip_prefix("*.") {
        url_host.len() > suffix.len() + 1
            && url_host.ends_with(suffix)
            && url_host.as_bytes()[url_host.len() - suffix.len() - 1] == b'.'
    } else {
        pattern_host == url_host
    }
}

/// Pure Rust mirror of `@shared/plugin-refs`'s `matchLinkPattern`:
/// HTTPS only, no credentials or explicit port, host/wildcard match, exact or `**` path match.
pub(crate) fn match_link_pattern(pattern_text: &str, url: &str) -> bool {
    let Some(pattern) = parse_link_pattern(pattern_text) else {
        return false;
    };
    let Some(after_scheme) = url.strip_prefix("https://") else {
        return false;
    };
    if after_scheme
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let without_frag = after_scheme.split('#').next().unwrap_or(after_scheme);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let (authority, path_raw) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx + 1..]),
        None => (without_query, ""),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    if !domain_covers(&pattern.host, &host) {
        return false;
    }
    let mut parts: Vec<&str> = if path_raw.is_empty() {
        Vec::new()
    } else {
        path_raw.split('/').collect()
    };
    if parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    if parts.len() < pattern.segments.len() {
        return false;
    }
    if !pattern.rest && parts.len() != pattern.segments.len() {
        return false;
    }
    for (idx, seg) in pattern.segments.iter().enumerate() {
        let part = parts[idx];
        if part.is_empty() {
            return false;
        }
        if let PatternSegment::Literal(lit) = seg
            && *lit != part
        {
            return false;
        }
    }
    true
}

pub(crate) fn match_plugin_link(
    sources: &[ContributionRefSource],
    url: &str,
) -> Option<MatchedPluginLink> {
    for source in sources {
        for link in &source.links {
            if link.patterns.iter().any(|pat| match_link_pattern(pat, url)) {
                return Some(MatchedPluginLink {
                    plugin_id: source.plugin_id.clone(),
                    plugin_title: source.title.clone(),
                    plugin_icon: source.icon.clone(),
                    link_id: link.id.clone(),
                    default_icon: link.icon.clone(),
                });
            }
        }
    }
    None
}

/// Extracts unique `https://` URLs from markdown/plain reply text (up to 16), trimming
/// trailing sentence punctuation and closing markdown delimiters.
pub(crate) fn extract_https_urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("https://") {
        let start = cursor + rel;
        let rest = &text[start..];
        let mut end = rest.len();
        for (idx, ch) in rest.char_indices() {
            if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`' | '[' | ']') {
                end = idx;
                break;
            }
        }
        let mut candidate = &rest[..end];
        while let Some(last) = candidate.chars().last() {
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')' | '}') {
                if last == ')' {
                    let opens = candidate.chars().filter(|&c| c == '(').count();
                    let closes = candidate.chars().filter(|&c| c == ')').count();
                    if closes <= opens {
                        break;
                    }
                }
                candidate = &candidate[..candidate.len() - last.len_utf8()];
            } else {
                break;
            }
        }
        if candidate.len() > "https://a.b".len() && seen.insert(candidate.to_owned()) {
            out.push(candidate.to_owned());
            if out.len() >= 16 {
                break;
            }
        }
        cursor = start + end.max(8);
        if cursor >= text.len() {
            break;
        }
    }
    out
}

pub(crate) fn card_cache_key(plugin_id: &str, link_id: &str, url: &str) -> String {
    format!("{plugin_id}\n{link_id}\n{url}")
}

pub(crate) fn active_draft_mentions(
    refs: &[PluginMentionRef],
    text: &str,
) -> Vec<PluginMentionRef> {
    refs.iter()
        .filter(|r| {
            text.contains(&format!("@{}", r.word)) || text.contains(&format!("＠{}", r.word))
        })
        .cloned()
        .collect()
}

/// Records a plugin mention in the draft, mirroring upstream `addDraftMention`:
/// keeps the existing word if the same item is already attached, suffixes `-2`/`-3`
/// on word collision, and returns `None` when `MAX_MENTIONS_PER_MESSAGE` is reached.
pub(crate) fn add_draft_mention(
    existing: &mut Vec<PluginMentionRef>,
    text: &str,
    plugin_id: String,
    source: String,
    item: String,
    name: String,
    wanted_word: &str,
) -> Option<String> {
    *existing = active_draft_mentions(existing, text);
    if let Some(same) = existing
        .iter()
        .find(|r| r.plugin_id == plugin_id && r.source == source && r.item == item)
    {
        return Some(same.word.clone());
    }
    if existing.len() >= MAX_MENTIONS_PER_MESSAGE {
        return None;
    }
    let words: HashSet<&str> = existing.iter().map(|r| r.word.as_str()).collect();
    let mut word = wanted_word.to_owned();
    let mut suffix = 2usize;
    while words.contains(word.as_str()) {
        word = format!("{wanted_word}-{suffix}");
        suffix += 1;
    }
    existing.push(PluginMentionRef {
        plugin_id,
        source,
        item,
        word: word.clone(),
        name,
    });
    Some(word)
}

/// Replaces the active mid-sentence `@query` at `selection` with `@word `,
/// preserving prefix & suffix and returning `(updated_text, new_caret)`.
pub(crate) fn replace_mention_word_at(
    text: &str,
    selection: Range<usize>,
    word: &str,
) -> Option<(String, usize)> {
    let span = crate::composer::mentions::active_mention_in_selection(text, selection)?;
    let prefix = &text[..span.start];
    let suffix = &text[span.end..];
    let token = format!("@{word}");
    let mut updated = String::with_capacity(prefix.len() + token.len() + 1 + suffix.len());
    updated.push_str(prefix);
    updated.push_str(&token);
    let caret = if suffix.starts_with(' ') {
        let pos = updated.len() + 1;
        updated.push_str(suffix);
        pos
    } else {
        updated.push(' ');
        let pos = updated.len();
        updated.push_str(suffix);
        pos
    };
    Some((updated, caret))
}

/// Replaces the active `@query` at the end of `text` (or appends `@word `) with `@word `.
pub(crate) fn replace_trailing_mention(text: &str, word: &str) -> String {
    if let Some(span) = crate::composer::mentions::mention_at(text, text.len()) {
        let prefix = &text[..span.start];
        format!("{prefix}@{word} ")
    } else if text.is_empty() || text.ends_with(char::is_whitespace) {
        format!("{text}@{word} ")
    } else {
        format!("{text} @{word} ")
    }
}

/// Removes `@word` (and full-width `＠word`) occurrences from draft text cleanly.
pub(crate) fn remove_mention_word_from_text(text: &str, word: &str) -> String {
    let ascii = format!("@{word}");
    let fullwidth = format!("＠{word}");
    text.replace(&format!("{ascii} "), "")
        .replace(&ascii, "")
        .replace(&format!("{fullwidth} "), "")
        .replace(&fullwidth, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_plugin_link_patterns_like_shared_plugin_refs() {
        assert!(match_link_pattern(
            "https://linear.app/{team}/issue/{key}/**",
            "https://linear.app/eng/issue/ENG-42/fix-gpui?tab=comments#top"
        ));
        assert!(match_link_pattern(
            "https://linear.app/{team}/issue/{key}/**",
            "https://linear.app/eng/issue/ENG-42/"
        ));
        assert!(match_link_pattern(
            "https://*.atlassian.net/browse/{key}",
            "https://acme.atlassian.net/browse/PROJ-123"
        ));
        assert!(!match_link_pattern(
            "https://*.atlassian.net/browse/{key}",
            "https://atlassian.net/browse/PROJ-123"
        ));
        assert!(!match_link_pattern(
            "https://linear.app/{team}/issue/{key}",
            "http://linear.app/eng/issue/ENG-42"
        ));
        assert!(!match_link_pattern(
            "https://linear.app/{team}/issue/{key}",
            "https://linear.app:8443/eng/issue/ENG-42"
        ));
        assert!(!match_link_pattern(
            "https://linear.app/{team}/issue/{key}",
            "https://user:pass@linear.app/eng/issue/ENG-42"
        ));
    }

    #[test]
    fn extracts_urls_and_strips_markdown_punctuation() {
        let md = "See [ENG-42](https://linear.app/eng/issue/ENG-42/fix), and https://acme.atlassian.net/browse/PROJ-9.";
        let urls = extract_https_urls(md);
        assert_eq!(
            urls,
            vec![
                "https://linear.app/eng/issue/ENG-42/fix",
                "https://acme.atlassian.net/browse/PROJ-9"
            ]
        );
    }

    #[test]
    fn draft_mentions_deduplicate_and_enforce_limit() {
        let mut refs = Vec::new();
        let w1 = add_draft_mention(
            &mut refs,
            "check @ENG-42",
            "p1".into(),
            "issues".into(),
            "id-1".into(),
            "First".into(),
            "ENG-42",
        );
        assert_eq!(w1.as_deref(), Some("ENG-42"));

        // Different item with same wanted word gets -2 suffix.
        let w2 = add_draft_mention(
            &mut refs,
            "check @ENG-42 @",
            "p1".into(),
            "issues".into(),
            "id-2".into(),
            "Second".into(),
            "ENG-42",
        );
        assert_eq!(w2.as_deref(), Some("ENG-42-2"));

        // Same item re-picked keeps its existing word.
        let w1_again = add_draft_mention(
            &mut refs,
            "check @ENG-42 @ENG-42-2",
            "p1".into(),
            "issues".into(),
            "id-1".into(),
            "First".into(),
            "ENG-42",
        );
        assert_eq!(w1_again.as_deref(), Some("ENG-42"));
        assert_eq!(refs.len(), 2);

        // Removing @word from text prunes it on next active check.
        assert_eq!(active_draft_mentions(&refs, "check @ENG-42").len(), 1);
    }

    #[test]
    fn replace_trailing_mention_preserves_prefix() {
        assert_eq!(
            replace_trailing_mention("please inspect @eng", "ENG-42"),
            "please inspect @ENG-42 "
        );
        assert_eq!(
            replace_trailing_mention("hello", "ENG-42"),
            "hello @ENG-42 "
        );
        assert_eq!(
            replace_mention_word_at("see @eng please", 8..8, "ENG-42"),
            Some(("see @ENG-42 please".to_owned(), 12))
        );
    }

    #[test]
    fn decodes_valid_data_url_images_and_rejects_unsafe_inputs() {
        const PNG_1X1: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        assert!(decode_contribution_image(PNG_1X1, 136, 136, false).is_some());
        assert!(decode_contribution_image(PNG_1X1, 48, 48, true).is_some());
        assert!(decode_contribution_image("javascript:alert(1)", 48, 48, true).is_none());
        assert!(
            decode_contribution_image("data:image/svg+xml;base64,PHN2Zz4=", 48, 48, true).is_none()
        );
        assert!(
            decode_contribution_image("data:image/png;base64,not-base64!", 48, 48, false).is_none()
        );
    }
}
