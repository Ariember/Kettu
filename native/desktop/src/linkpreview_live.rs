//! Live state for explicit, user-initiated plain-text web link previews inside the
//! external link confirmation dialog. Never fetches automatically on render or dialog open.
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, links::Prompt, ui::Theme};

const MAX_TITLE_CHARS: usize = 160;
const MAX_DESC_CHARS: usize = 280;
const MAX_SITE_CHARS: usize = 80;
const MAX_HOST_CHARS: usize = 120;
const MAX_KIND_CHARS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextPreview {
    pub(crate) title: String,
    pub(crate) description: Option<String>,
    pub(crate) site_name: Option<String>,
    pub(crate) host: String,
    pub(crate) kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Loading,
    Ready(TextPreview),
    Unavailable,
    Failed(String),
}

struct ActivePreview {
    session: usize,
    url: String,
    token: Option<u32>,
    status: Status,
}

#[derive(Default)]
pub(crate) struct State {
    active: Option<ActivePreview>,
}

impl State {
    pub(crate) fn clear(&mut self) {
        self.active = None;
    }

    pub(crate) fn status_for(&self, session: usize, url: &str) -> Option<&Status> {
        let active = self.active.as_ref()?;
        (active.session == session && active.url == url).then_some(&active.status)
    }

    fn begin(&mut self, session: usize, url: String, token: u32) {
        self.active = Some(ActivePreview {
            session,
            url,
            token: Some(token),
            status: Status::Loading,
        });
    }

    fn is_loading(&self, session: usize, url: &str) -> bool {
        self.active.as_ref().is_some_and(|a| {
            a.session == session && a.url == url && matches!(a.status, Status::Loading)
        })
    }

    fn apply_reply(
        &mut self,
        session: usize,
        token: u32,
        expected_url: &str,
        result: Result<Value, String>,
        t: Theme,
    ) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if active.session != session || active.token != Some(token) || active.url != expected_url {
            return false;
        }
        active.token = None;
        active.status = match result {
            Ok(value) => match parse_reply(value) {
                Ok(Some(preview)) => Status::Ready(preview),
                Ok(None) => Status::Unavailable,
                Err(code) => Status::Failed(error_message(code, t).to_owned()),
            },
            Err(code) => Status::Failed(error_message(&code, t).to_owned()),
        };
        true
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePreview {
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    site_name: Option<String>,
    host: String,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct WireReply {
    status: String,
    #[serde(default)]
    preview: Option<WirePreview>,
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn sanitize_plain_text(raw: &str, max_chars: usize) -> Option<String> {
    let no_tags = strip_html_tags(raw);
    let mut collapsed = String::with_capacity(no_tags.len().min(max_chars));
    let mut prev_space = true;
    let mut count = 0usize;
    for ch in no_tags.chars() {
        let is_bad =
            ch.is_control() || matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        let mapped = if is_bad || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space && count < max_chars {
                collapsed.push(' ');
                count += 1;
            }
            prev_space = true;
        } else if count < max_chars {
            collapsed.push(mapped);
            count += 1;
            prev_space = false;
        } else {
            break;
        }
    }
    let trimmed = collapsed.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn parse_reply(value: Value) -> Result<Option<TextPreview>, &'static str> {
    let wire: WireReply = serde_json::from_value(value).map_err(|_| "invalid_reply")?;
    match wire.status.as_str() {
        "unavailable" => Ok(None),
        "ok" => {
            let Some(preview) = wire.preview else {
                return Err("invalid_reply");
            };
            let Some(title) = sanitize_plain_text(&preview.title, MAX_TITLE_CHARS) else {
                return Ok(None);
            };
            let Some(host) = sanitize_plain_text(&preview.host, MAX_HOST_CHARS) else {
                return Ok(None);
            };
            let description = preview
                .description
                .as_deref()
                .and_then(|d| sanitize_plain_text(d, MAX_DESC_CHARS))
                .filter(|d| d != &title);
            let site_name = preview
                .site_name
                .as_deref()
                .and_then(|s| sanitize_plain_text(s, MAX_SITE_CHARS));
            let kind = preview
                .kind
                .as_deref()
                .and_then(|k| sanitize_plain_text(k, MAX_KIND_CHARS))
                .filter(|k| {
                    k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-')
                });
            Ok(Some(TextPreview {
                title,
                description,
                site_name,
                host,
                kind,
            }))
        }
        _ => Err("invalid_reply"),
    }
}

fn error_message(code: &str, t: Theme) -> &'static str {
    match code {
        "operation_restricted" => t.tr(
            "Web link previews are turned off.",
            "网页链接预览已在设置中关闭。",
        ),
        "session_not_started" => t.tr(
            "This session is not ready to fetch a preview.",
            "当前会话尚未就绪，无法获取页面摘要。",
        ),
        "invalid_request" => t.tr(
            "This link is not eligible for a preview.",
            "该链接不符合安全预览条件。",
        ),
        _ => t.tr(
            "Could not fetch a page summary right now.",
            "暂时无法获取该页面的摘要。",
        ),
    }
}

impl Workbench {
    pub(crate) fn can_request_link_preview(&self, prompt: &Prompt) -> bool {
        if !prompt.from_thread || prompt.preview_url.is_none() {
            return false;
        }
        if !self.settings.web_link_previews || self.live.is_none() || !self.services_ready() {
            return false;
        }
        if prompt.session != self.active {
            return false;
        }
        self.sessions.get(prompt.session).is_some_and(|session| {
            !session.archived
                && session.session_available()
                && session.live.current()
                && !session.live.changing()
        })
    }

    pub(crate) fn has_preview_action(&self, prompt: &Prompt) -> bool {
        if !self.can_request_link_preview(prompt) {
            return false;
        }
        let Some(url) = prompt.preview_url.as_deref() else {
            return false;
        };
        !matches!(
            self.live_linkpreview.status_for(prompt.session, url),
            Some(Status::Loading | Status::Ready(_))
        )
    }

    pub(crate) fn request_link_preview(&mut self, cx: &mut Context<Self>) {
        let Some((session, url)) = self.links.pending_preview_target().and_then(|(s, u)| {
            self.links
                .pending_ref()
                .filter(|p| self.can_request_link_preview(p))
                .map(|_| (s, u.to_owned()))
        }) else {
            return;
        };
        if self.live_linkpreview.is_loading(session, &url) {
            return;
        }
        let Some(token) = self.send_service(
            "linkpreview",
            session,
            json!({ "action": "preview", "url": url }),
            cx,
        ) else {
            return;
        };
        self.live_linkpreview.begin(session, url, token);
        cx.notify();
    }

    pub(crate) fn receive_linkpreview(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0 || !self.settings.web_link_previews || self.active != id {
            return;
        }
        let Some((prompt_session, expected_url)) = self.links.pending_preview_target() else {
            self.live_linkpreview.clear();
            return;
        };
        if prompt_session != id {
            return;
        }
        let expected_url = expected_url.to_owned();
        if self
            .live_linkpreview
            .apply_reply(id, token, &expected_url, result, self.theme)
        {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_text_reply_and_strips_html_and_controls() {
        let parsed = parse_reply(json!({
            "status": "ok",
            "preview": {
                "title": "<b>Rust Guide</b>\u{0007}",
                "description": "<script>x</script> Safe systems language.",
                "siteName": "Rust Docs",
                "host": "docs.rust-lang.org",
                "kind": "Article"
            }
        }))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.title, "Rust Guide");
        assert_eq!(
            parsed.description.as_deref(),
            Some("x Safe systems language.")
        );
        assert_eq!(parsed.site_name.as_deref(), Some("Rust Docs"));
        assert_eq!(parsed.host, "docs.rust-lang.org");
        assert_eq!(parsed.kind.as_deref(), Some("Article"));

        assert_eq!(
            parse_reply(json!({ "status": "unavailable" })).unwrap(),
            None
        );
        assert_eq!(
            parse_reply(json!({
                "status": "ok",
                "preview": { "title": "<i></i>", "host": "example.org" }
            }))
            .unwrap(),
            None
        );
        assert!(parse_reply(json!({ "status": "bogus" })).is_err());
    }

    #[test]
    fn discards_mismatched_token_session_or_url_responses() {
        let theme = Theme {
            dark: true,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut state = State::default();
        state.begin(0, "https://example.org/docs".to_owned(), 42);

        // Wrong token, wrong session, or wrong URL must be ignored.
        assert!(!state.apply_reply(
            0,
            41,
            "https://example.org/docs",
            Ok(json!({ "status": "unavailable" })),
            theme
        ));
        assert!(!state.apply_reply(
            1,
            42,
            "https://example.org/docs",
            Ok(json!({ "status": "unavailable" })),
            theme
        ));
        assert!(!state.apply_reply(
            0,
            42,
            "https://example.org/other",
            Ok(json!({ "status": "unavailable" })),
            theme
        ));
        assert!(matches!(
            state.status_for(0, "https://example.org/docs"),
            Some(Status::Loading)
        ));

        // Exact match updates state and clears token so duplicate delivery is ignored.
        assert!(state.apply_reply(
            0,
            42,
            "https://example.org/docs",
            Ok(json!({
                "status": "ok",
                "preview": { "title": "Example Docs", "host": "example.org" }
            })),
            theme
        ));
        assert!(matches!(
            state.status_for(0, "https://example.org/docs"),
            Some(Status::Ready(p)) if p.title == "Example Docs"
        ));
        assert!(!state.apply_reply(
            0,
            42,
            "https://example.org/docs",
            Err("request_failed".to_owned()),
            theme
        ));

        state.clear();
        assert_eq!(state.status_for(0, "https://example.org/docs"), None);
    }
}
