//! Observe network metadata only during a live subscription. Neither headers
//! nor request or response bodies are forwarded to the desktop.
use crate::{delegate::Output, policy::web_address, protocol::Event};
use content_security_policy::Destination;
use servo_devtools::{Inbox, NetworkEvent};
use std::{cell::RefCell, collections::HashMap, time::SystemTime};
use url::Url;

#[derive(Default)]
struct State {
    since: Option<SystemTime>,
    next_id: u64,
    document: Option<Url>,
    awaiting_response: Option<String>,
    discarded: bool,
    ambiguous: bool,
    active: HashMap<String, Pending>,
    events: Vec<Event>,
}

struct Pending {
    id: u64,
    head: bool,
    status: Option<u16>,
}

pub(crate) struct Network {
    inbox: Option<Inbox>,
    state: RefCell<State>,
}

impl Network {
    pub(crate) fn new(browser: bool) -> Self {
        Self {
            inbox: browser.then(Inbox::install),
            state: Default::default(),
        }
    }

    pub(crate) fn register<'a>(&'a self, wait: &mut crossbeam_channel::Select<'a>) {
        if let Some(inbox) = &self.inbox {
            inbox.register(wait);
        }
    }

    pub(crate) fn watch(&self, enabled: bool) {
        let mut state = self.state.borrow_mut();
        if state.since.is_some() != enabled {
            state.since = enabled.then(SystemTime::now);
            state.active.clear();
            state.events.clear();
        }
    }

    pub(crate) fn flush(&self, output: &Output) {
        let Some(inbox) = &self.inbox else { return };
        let mut state = self.state.borrow_mut();
        inbox.drain(|key, event| match event {
            NetworkEvent::HttpRequest(request) => {
                let url = request.url.as_url();
                // Servo 0.9 queues the current URL before it asks the embedder
                // about a load. The interceptor alone only sees the first URL.
                if request.destination == Destination::Document {
                    state.observe_document(url.clone());
                    state.awaiting_response = web_address(url).then(|| key.clone());
                }
                if !state
                    .since
                    .is_some_and(|since| request.started_date_time >= since)
                    || !web_address(url)
                {
                    return;
                }
                if state.active.len() >= 512 {
                    output.fail("request_failed");
                    return;
                }
                state.next_id += 1;
                let id = state.next_id;
                if let Some(previous) = state.active.insert(
                    key,
                    Pending {
                        id,
                        head: request.method == "HEAD",
                        status: None,
                    },
                ) {
                    state.events.push(Event::RequestDone {
                        id: previous.id,
                        bytes: None,
                    });
                }
                state.events.push(Event::Request {
                    id,
                    url: url.as_str().to_owned(),
                    method: request.method.to_string(),
                    kind: match request.destination {
                        _ if request.is_xhr => "XHR".into(),
                        Destination::None => "Other".into(),
                        destination => format!("{destination:?}"),
                    },
                });
            }
            NetworkEvent::HttpResponse(response) => {
                let status = response.status.raw_code();
                let length = response
                    .headers
                    .as_ref()
                    .and_then(|headers| headers.get("content-length"))
                    .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
                state.response(
                    &key,
                    status,
                    length,
                    response.body.map(|b| b.content_size as u64),
                    response.from_cache,
                );
            }
            _ => {}
        });
        for event in state.events.drain(..) {
            output.emit(event);
        }
    }

    // Servo also completes a generated error document on DNS and transport
    // failures. It has no matching HTTP response, even when its URL is unchanged.
    pub(crate) fn finish_document(&self, output: &Output) -> bool {
        self.flush(output);
        let mut state = self.state.borrow_mut();
        let Some(key) = state.awaiting_response.take() else {
            return false;
        };
        if let Some(request) = state.active.remove(&key) {
            output.emit(Event::RequestFailed { id: request.id });
        }
        true
    }

    pub(crate) fn take_document(&self, output: &Output) -> Option<Url> {
        self.flush(output);
        self.state.borrow_mut().take_document()
    }

    pub(crate) fn take_discarded(&self) -> bool {
        std::mem::take(&mut self.state.borrow_mut().discarded)
    }
}

impl State {
    fn observe_document(&mut self, url: Url) {
        if self.document.replace(url).is_some() {
            self.ambiguous = true;
        }
    }

    fn take_document(&mut self) -> Option<Url> {
        let url = self.document.take();
        if std::mem::take(&mut self.ambiguous) {
            None
        } else {
            url
        }
    }

    fn response(
        &mut self,
        key: &str,
        status: u16,
        length: Option<u64>,
        body: Option<u64>,
        cached: bool,
    ) {
        if status != 0 && self.awaiting_response.as_deref() == Some(key) {
            self.awaiting_response = None;
            // No new page commits for a 204 or 205. Servo never delivers
            // LoadStatus::Complete for these document responses.
            self.discarded = matches!(status, 204 | 205);
        }
        let Some(request) = self.active.get_mut(key) else {
            return;
        };
        let id = request.id;
        if status == 0 {
            self.events.push(Event::RequestFailed { id });
            self.active.remove(key);
            return;
        }
        if request.status.replace(status) != Some(status) {
            self.events.push(Event::Response { id, status });
        }
        let empty = request.head || matches!(status, 204 | 205 | 304) || length == Some(0);
        if body.is_some() || empty || cached {
            let bytes = if cached || empty {
                Some(0)
            } else {
                length.or(body)
            };
            self.events.push(Event::RequestDone { id, bytes });
            self.active.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending() -> State {
        let mut state = State::default();
        state.active.insert(
            "request".into(),
            Pending {
                id: 7,
                head: false,
                status: None,
            },
        );
        state
    }

    #[test]
    fn response_headers_do_not_complete_a_download() {
        let mut state = pending();
        state.response("request", 200, Some(12), None, false);
        assert!(matches!(
            state.events.as_slice(),
            [Event::Response { id: 7, status: 200 }]
        ));
        state.response("request", 200, Some(12), Some(30), false);
        state.response("request", 200, None, None, false);
        assert!(matches!(
            state.events.as_slice(),
            [
                Event::Response { id: 7, status: 200 },
                Event::RequestDone {
                    id: 7,
                    bytes: Some(12)
                }
            ]
        ));
    }

    #[test]
    fn errors_are_distinct_from_empty_or_missing_responses() {
        let mut state = pending();
        state.response("request", 0, None, None, false);
        state.response("other", 204, None, None, false);
        assert!(matches!(
            state.events.as_slice(),
            [Event::RequestFailed { id: 7 }]
        ));
        let mut state = pending();
        state.response("request", 204, None, None, false);
        assert!(matches!(
            state.events.as_slice(),
            [
                Event::Response { id: 7, status: 204 },
                Event::RequestDone {
                    id: 7,
                    bytes: Some(0)
                }
            ]
        ));
    }

    #[test]
    fn only_the_pending_document_can_discard_an_unwatched_navigation() {
        let network = Network::new(false);
        for status in [204, 205] {
            network.state.borrow_mut().awaiting_response = Some("main".into());
            network
                .state
                .borrow_mut()
                .response("icon", status, None, None, false);
            assert!(!network.take_discarded());
            network
                .state
                .borrow_mut()
                .response("main", status, None, None, false);
            assert!(network.take_discarded());
            assert!(!network.take_discarded());
            assert!(network.state.borrow().events.is_empty());
        }
    }

    #[test]
    fn reattaching_never_exposes_previous_requests() {
        let network = Network::new(false);
        network.watch(true);
        network.state.borrow_mut().active = pending().active;
        network.watch(false);
        network.watch(true);
        let mut state = network.state.borrow_mut();
        state.response("request", 200, Some(200), Some(200), false);
        assert!(state.events.is_empty());
    }

    #[test]
    fn competing_document_loads_cannot_authorize_a_redirect() {
        let mut state = State::default();
        let document = Url::parse("https://example.org/doc").unwrap();
        state.observe_document(document.clone());
        state.observe_document(Url::parse("https://other.example/").unwrap());
        assert!(state.take_document().is_none());
        assert!(state.take_document().is_none());
        state.observe_document(document.clone());
        assert_eq!(state.take_document(), Some(document));
        assert!(state.take_document().is_none());
    }
}
