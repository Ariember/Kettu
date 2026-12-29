//! All loads pass through the same policy, including requests that Servo cannot
//! associate with a view. Only the initial GET can consume the in-memory shell.
use crate::protocol::{Content, MAX_DOCUMENT, Shell};
use content_security_policy::Destination;
use http::{HeaderValue, Method, header};
use servo::{WebResourceLoad, WebResourceResponse};
use std::cell::RefCell;
use url::{Origin, Url};

pub(crate) enum Policy {
    Offline {
        shell: Shell,
        body: RefCell<Option<Vec<u8>>>,
    },
    Browser {
        origin: RefCell<Option<Origin>>,
        pending: RefCell<Option<Origin>>,
    },
}

pub(crate) fn web_address(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= 8192
}

fn embedded_document(url: &Url) -> bool {
    matches!(url.as_str(), "about:srcdoc" | "about:blank")
}

fn local_resource(shell: Shell, url: &Url, destination: Destination) -> bool {
    use Destination::*;
    let data_type = || {
        if url.scheme() == "data" {
            url.path().split([';', ',']).next().unwrap_or_default()
        } else {
            ""
        }
    };
    match destination {
        IFrame | Frame => embedded_document(url),
        Image => {
            url.scheme() == "blob"
                || data_type()
                    .get(..6)
                    .is_some_and(|s| s.eq_ignore_ascii_case("image/"))
        }
        Font => {
            let mime = data_type();
            mime.get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("font/"))
                || [
                    "application/font-woff",
                    "application/x-font-ttf",
                    "application/x-font-opentype",
                    "application/octet-stream",
                ]
                .iter()
                .any(|s| mime.eq_ignore_ascii_case(s))
        }
        Audio | Video | Track | Style => {
            shell != Shell::Card && matches!(url.scheme(), "blob" | "data")
        }
        Script => {
            shell != Shell::Card
                && [
                    "text/javascript",
                    "application/javascript",
                    "application/ecmascript",
                    "text/ecmascript",
                ]
                .iter()
                .any(|s| data_type().eq_ignore_ascii_case(s))
        }
        _ => false,
    }
}

impl Policy {
    pub(crate) fn new(content: Content) -> Result<Self, &'static str> {
        match content {
            Content::Browser => Ok(Self::Browser {
                origin: RefCell::new(None),
                pending: RefCell::new(None),
            }),
            Content::Offline { shell, document } => {
                if document.len() > MAX_DOCUMENT
                    || document.trim().is_empty()
                    || document.contains('\0')
                {
                    return Err("request_failed");
                }
                Ok(Self::Offline {
                    shell,
                    body: RefCell::new(Some(document.into_bytes())),
                })
            }
        }
    }

    pub(crate) fn shell(&self) -> Option<Shell> {
        match self {
            Self::Offline { shell, .. } => Some(*shell),
            Self::Browser { .. } => None,
        }
    }

    pub(crate) fn navigate(&self, url: &Url) -> bool {
        if let Self::Browser { pending, .. } = self
            && web_address(url)
        {
            *pending.borrow_mut() = Some(url.origin());
            true
        } else {
            false
        }
    }

    // A cancelled navigation can leave the previous document on screen.
    // Keep its own origin in force unless the approved destination committed.
    pub(crate) fn finish_navigation(&self, url: &Url) {
        if let Self::Browser { origin, pending } = self
            && let Some(approved) = pending.take()
            && web_address(url)
            && url.origin() == approved
        {
            origin.replace(Some(approved));
        }
    }

    pub(crate) fn top_level(&self, url: &Url) -> bool {
        match self {
            Self::Browser { origin, pending } => {
                match pending.borrow().as_ref().or(origin.borrow().as_ref()) {
                    Some(origin) => web_address(url) && *origin == url.origin(),
                    None => url.as_str() == "about:blank",
                }
            }
            Self::Offline { shell, .. } => url.as_str() == shell.url(),
        }
    }

    pub(crate) fn navigation(&self, url: &Url) -> bool {
        match self {
            Self::Offline { body, .. } => {
                embedded_document(url) || (self.top_level(url) && body.borrow().is_some())
            }
            Self::Browser { .. } => self.top_level(url),
        }
    }

    // A false result denotes a blocked top-level navigation. Blocked subresources
    // must not make the rest of an offline document fail.
    pub(crate) fn intercept(&self, load: WebResourceLoad, current: Option<&Url>) -> bool {
        let request = load.request();
        let url = request.url.as_url();
        let main = request.is_for_main_frame;
        let allowed = match self {
            Self::Offline { shell, body } => {
                if main
                    && !request.is_redirect
                    && request.method == Method::GET
                    && self.top_level(url)
                    && let Some(data) = body.borrow_mut().take()
                {
                    let mut response = WebResourceResponse::new(url.clone());
                    response.headers.insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/html; charset=utf-8"),
                    );
                    response
                        .headers
                        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                    response.headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
                        "default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline' data: blob:; img-src data: blob:; media-src data: blob:; font-src data:; frame-src 'self' about:; worker-src 'none'; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
                    ));
                    let mut stream = load.intercept(response);
                    stream.send_body_data(data);
                    stream.finish();
                    return true;
                }
                !main && !request.is_redirect && local_resource(*shell, url, request.destination)
            }
            Self::Browser { .. } if main => {
                self.top_level(url)
                    && (!request.is_redirect
                        || current.is_some_and(|destination| self.top_level(destination)))
            }
            Self::Browser { .. } => {
                web_address(url)
                    || matches!(url.scheme(), "data" | "blob")
                    || embedded_document(url)
            }
        };
        if !allowed {
            let response = WebResourceResponse::new(url.clone());
            if main && self.shell().is_none() {
                // A cancelled redirect leaves a pending pipeline in Servo 0.9.
                // An empty navigation response discards it without committing
                // the destination. The delegate separately reports the denial.
                let response = response
                    .status_code(http::StatusCode::NO_CONTENT)
                    .status_message(b"No Content".to_vec());
                load.intercept(response).finish();
            } else {
                load.intercept(response).cancel();
            }
        }
        allowed || !main
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_documents_cannot_authorize_a_network_or_local_file() {
        for shell in [Shell::Card, Shell::Plugin, Shell::Artifact, Shell::Capture] {
            let policy = Policy::new(Content::Offline {
                shell,
                document: "<p>ok".into(),
            })
            .unwrap();
            let trusted = Url::parse(shell.url()).unwrap();
            assert!(policy.top_level(&trusted));
            assert!(policy.navigation(&Url::parse("about:srcdoc").unwrap()));
            for address in [
                "file:///C:/local",
                "https://example.com",
                "http://127.0.0.1/",
                "data:text/html,unsafe",
                "ws://localhost:9222/",
                "about:config",
            ] {
                let url = Url::parse(address).unwrap();
                assert!(!policy.navigate(&url));
                assert!(!policy.navigation(&url));
                for destination in [
                    Destination::Document,
                    Destination::IFrame,
                    Destination::Image,
                    Destination::None,
                    Destination::Worker,
                    Destination::Script,
                    Destination::Font,
                ] {
                    assert!(
                        !local_resource(shell, &url, destination),
                        "{destination:?}: {url}"
                    );
                }
            }
            let Policy::Offline { body, .. } = &policy else {
                unreachable!()
            };
            assert!(body.take().is_some());
            assert!(!policy.navigation(&trusted));
            assert!(!local_resource(shell, &trusted, Destination::Document));
        }
    }

    #[test]
    fn explicit_navigation_pins_the_scheme_host_and_port() {
        let policy = Policy::new(Content::Browser).unwrap();
        let initial = Url::parse("https://example.com/a").unwrap();
        assert!(!policy.navigation(&initial));
        assert!(policy.navigate(&initial));
        policy.finish_navigation(&initial);
        assert!(policy.navigation(&initial.join("/b").unwrap()));
        let second = Url::parse("https://other.example/").unwrap();
        assert!(policy.navigate(&second));
        assert!(!policy.navigation(&initial));
        policy.finish_navigation(&initial);
        assert!(policy.navigation(&initial));
        for url in [
            "http://example.com/",
            "https://example.com:8443/",
            "https://other.example/",
            "https://user@example.com/",
            "file:///C:/file",
            "about:blank",
        ] {
            assert!(!policy.top_level(&Url::parse(url).unwrap()));
        }
        assert!(!policy.navigate(&Url::parse("file:///C:/file").unwrap()));
        assert!(policy.top_level(&initial));
    }

    #[test]
    fn only_permitted_local_resources_can_load() {
        let data = Url::parse("data:text/javascript,0").unwrap();
        let image = Url::parse("data:image/png;base64,AA").unwrap();
        let blob = Url::parse("blob:null/1234").unwrap();
        let font = Url::parse("data:font/woff2;base64,AA").unwrap();
        assert!(local_resource(Shell::Card, &font, Destination::Font));
        assert!(local_resource(Shell::Card, &image, Destination::Image));
        assert!(local_resource(Shell::Card, &blob, Destination::Image));
        assert!(!local_resource(Shell::Card, &data, Destination::Image));
        assert!(!local_resource(Shell::Card, &data, Destination::Script));
        assert!(local_resource(Shell::Plugin, &data, Destination::Script));
        assert!(!local_resource(Shell::Plugin, &blob, Destination::Script));
        assert!(local_resource(Shell::Plugin, &blob, Destination::Video));
        assert!(!local_resource(Shell::Plugin, &blob, Destination::None));
    }
}
