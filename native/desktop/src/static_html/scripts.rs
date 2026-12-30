//! Inspect unsaved file text locally. This classification can offer a button,
//! never a script grant. The artifact host already classifies its own source.
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer,
    states::RawKind,
};
use std::cell::RefCell;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Scripts {
    #[default]
    Off,
    Inline,
    Browser,
}

#[derive(Default)]
struct Scan {
    mode: Scripts,
    script: Option<String>,
}

#[derive(Default)]
struct Inspector(RefCell<Scan>);

impl TokenSink for Inspector {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut scan = self.0.borrow_mut();
        if scan.mode == Scripts::Browser {
            return TokenSinkResult::Continue;
        }
        match token {
            TagToken(tag) if tag.kind == StartTag => {
                if tag.attrs.iter().any(|a| {
                    let key = a.name.local.as_ref();
                    key.starts_with("on")
                        || key.starts_with("data-kettu-")
                        || matches!(key, "srcset" | "contenteditable" | "http-equiv")
                        || (key == "src" && !a.value.starts_with("data:image/"))
                }) {
                    scan.mode = Scripts::Browser;
                }
                match tag.name.as_ref() {
                    "script" => {
                        if tag.attrs.iter().any(|a| {
                            let value = a.value.trim();
                            match a.name.local.as_ref() {
                                "type" => {
                                    !value.is_empty()
                                        && !value.eq_ignore_ascii_case("text/javascript")
                                        && !value.eq_ignore_ascii_case("application/javascript")
                                }
                                "src" | "nomodule" => true,
                                _ => false,
                            }
                        }) {
                            scan.mode = Scripts::Browser;
                        }
                        scan.script = Some(String::new());
                        return TokenSinkResult::RawData(RawKind::ScriptData);
                    }
                    "iframe" | "object" | "embed" | "canvas" | "audio" | "video" | "link"
                    | "form" => {
                        scan.mode = Scripts::Browser;
                    }
                    "style" | "xmp" | "noembed" | "noframes" => {
                        return TokenSinkResult::RawData(RawKind::Rawtext);
                    }
                    "textarea" | "title" => return TokenSinkResult::RawData(RawKind::Rcdata),
                    _ => {}
                }
            }
            CharacterTokens(chunk) => {
                if let Some(script) = &mut scan.script {
                    script.push_str(&chunk);
                }
            }
            TagToken(tag) if tag.name.as_ref() == "script" => {
                if let Some(script) = scan.script.take()
                    && !script.trim().is_empty()
                {
                    scan.mode = if needs_browser(&script) {
                        Scripts::Browser
                    } else {
                        Scripts::Inline
                    };
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

// Catch common browser-only dependencies before a user enables the file.
// Other unsupported calls can still fail at runtime and return to static mode.
fn needs_browser(script: &str) -> bool {
    script
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .any(|word| {
            matches!(
                word,
                "fetch"
                    | "XMLHttpRequest"
                    | "WebSocket"
                    | "Worker"
                    | "MessageChannel"
                    | "localStorage"
                    | "sessionStorage"
                    | "indexedDB"
                    | "innerHTML"
                    | "outerHTML"
                    | "insertAdjacentHTML"
                    | "attachShadow"
                    | "getContext"
                    | "DOMContentLoaded"
                    | "import"
                    | "navigator"
                    | "location"
                    | "postMessage"
                    | "onclick"
            )
        })
}

pub(super) fn inspect(html: &str) -> Scripts {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(Inspector::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let result = tokenizer.sink.0.into_inner();
    if result.script.is_some() {
        Scripts::Browser
    } else {
        result.mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_html_file_script_candidates_require_inline_classic_code() {
        for html in [
            "<!-- <script>1</script> -->",
            "<textarea><script>1</script></textarea>",
            "<script> </script>",
            "<p>plain</p>",
        ] {
            assert_eq!(inspect(html), Scripts::Off);
        }
        assert_eq!(
            inspect(
                "<SCRIPT type='text/javascript'>if (a < b) document.querySelector('p').textContent = 'ok'</SCRIPT>"
            ),
            Scripts::Inline,
        );
        for html in [
            "<script src='./app.js'></script>",
            "<script type='module'>import 'app'</script>",
            "<button onclick='run()'>Run</button>",
            "<script>fetch('/api')</script>",
            "<script>1</script><script>unfinished",
            "<link rel='stylesheet' href='./style.css'><script>1</script>",
            "<script>1</script><script src='x'></script>",
            "<canvas></canvas><script>1</script>",
        ] {
            assert_eq!(inspect(html), Scripts::Browser);
        }
    }
}
