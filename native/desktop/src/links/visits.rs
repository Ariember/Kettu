//! The first-visit check matches a host and explicit port across HTTP(S).
//! The separate “Always open” rule matches a registrable site. Send only
//! digests to the local host so neither record needs a URL or page title.
use std::collections::{BTreeMap, VecDeque};

use gpui::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::Prompt;
use crate::Workbench;

const MAX_VISITS: usize = 200;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Visit {
    host: String,
    site: String,
}

fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

impl Visit {
    fn new(prompt: &Prompt) -> Self {
        Self {
            host: digest(&prompt.host),
            site: digest(&prompt.domain),
        }
    }
}

#[derive(Default)]
pub(super) struct Visits(VecDeque<Visit>);

impl Visits {
    pub(super) fn contains(&self, host: &str) -> bool {
        let key = digest(host);
        self.0.iter().any(|v| v.host == key)
    }

    fn push(&mut self, visit: Visit) {
        self.0.retain(|entry| entry.host != visit.host);
        if self.0.len() == MAX_VISITS {
            self.0.pop_front();
        }
        self.0.push_back(visit);
    }

    pub(super) fn opened(&mut self, prompt: &Prompt) {
        if !prompt.userinfo {
            self.push(Visit::new(prompt));
        }
    }

    pub(super) fn forget(&mut self, site: &str) {
        let key = digest(site);
        self.0.retain(|visit| visit.site != key);
    }

    fn restore(&mut self, data: &Value) -> bool {
        let Some(entries) = data
            .get("visits")
            .and_then(Value::as_array)
            .filter(|entries| entries.len() <= MAX_VISITS)
        else {
            return false;
        };
        let valid =
            |id: &str| id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9'|b'a'..=b'f'));
        let mut restored = Visits::default();
        for entry in entries {
            let Ok(visit) = serde_json::from_value::<Visit>(entry.clone()) else {
                return false;
            };
            if !valid(&visit.host)
                || !valid(&visit.site)
                || restored.0.iter().any(|v| v.host == visit.host)
            {
                return false;
            }
            restored.0.push_back(visit);
        }
        // A click made while loading the profile is newer than its stored visits.
        for local in self.0.drain(..) {
            restored.push(local);
        }
        *self = restored;
        true
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Load,
    Save,
    Clear,
}

#[derive(Default)]
pub(crate) struct VisitRequests(BTreeMap<u32, Request>);

impl VisitRequests {
    fn invalidate_load(&mut self) {
        self.0.retain(|_, request| *request != Request::Load);
    }
}

impl Workbench {
    fn request_visits(&mut self, kind: Request, data: Value, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings.site_visit_requests.0.insert(token, kind);
        } else {
            self.visit_error(kind, cx);
        }
    }

    pub(crate) fn load_site_visits(&mut self, cx: &mut Context<Self>) {
        self.live_settings.site_visit_requests.invalidate_load();
        self.links.visited = Visits::default();
        self.request_visits(
            Request::Load,
            json!({"action":"siteVisits","op":"load"}),
            cx,
        );
    }

    pub(super) fn save_site_visit(&mut self, prompt: &Prompt, cx: &mut Context<Self>) {
        if !prompt.userinfo {
            self.request_visits(
                Request::Save,
                json!({"action":"siteVisits","op":"opened","visit":Visit::new(prompt)}),
                cx,
            );
        }
    }

    pub(crate) fn forget_site_visits(&mut self, site: &str, cx: &mut Context<Self>) {
        self.live_settings.site_visit_requests.invalidate_load();
        self.links.visited.forget(site);
        self.request_visits(
            Request::Save,
            json!({"action":"siteVisits","op":"forget","site":digest(site)}),
            cx,
        );
    }

    pub(crate) fn can_clear_site_visits(&self) -> bool {
        !self.is_remote_workspace()
            && (self.live.is_none()
                || (self.services_ready()
                    && self.live_settings.loaded()
                    && !self
                        .live_settings
                        .site_visit_requests
                        .0
                        .values()
                        .any(|r| *r == Request::Clear)))
    }

    pub(crate) fn clear_site_visits(&mut self, cx: &mut Context<Self>) {
        if !self.can_clear_site_visits() {
            self.visit_error(Request::Clear, cx);
            return;
        }
        self.live_settings.site_visit_requests.invalidate_load();
        self.links.visited = Visits::default();
        if self.live.is_some() {
            self.request_visits(
                Request::Clear,
                json!({"action":"siteVisits","op":"clear","confirm":true}),
                cx,
            );
        } else {
            self.notice(self.theme.setting("browser.clearData.cleared"), cx);
        }
        cx.notify();
    }

    fn visit_error(&mut self, request: Request, cx: &mut Context<Self>) {
        let t = self.theme;
        let message = match request {
            Request::Load => t.tr(
                "Could not load previously opened sites. First visits will ask again.",
                "无法读取已访问的站点，首次打开时将再次确认。",
            ),
            Request::Save => t.tr(
                "Could not save the list of visited sites.",
                "无法保存已访问的站点记录。",
            ),
            Request::Clear => t.tr(
                "Could not clear visited sites from this computer.",
                "无法清除本机的站点访问记录。",
            ),
        };
        self.notice(message, cx);
    }

    pub(crate) fn receive_site_visits(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(request) = self.live_settings.site_visit_requests.0.remove(&token) else {
            return false;
        };
        let ok = result.as_ref().is_ok_and(|reply| match request {
            Request::Load => self.links.visited.restore(reply),
            Request::Save | Request::Clear => reply["saved"] == true,
        });
        if !ok {
            self.visit_error(request, cx);
        } else if request == Request::Clear {
            self.notice(self.theme.setting("browser.clearData.cleared"), cx);
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_visits_match_the_normalized_host_but_not_other_subdomains_or_ports() {
        let mut visits = Visits::default();
        let source =
            Prompt::parse("https://docs.example.com:443/private?key=hidden#anchor", 0).unwrap();
        visits.opened(&source);
        visits.opened(&Prompt::parse("https://alice@hidden.example.com/", 0).unwrap());
        let payload = json!({"visits":visits.0});
        assert_eq!(payload["visits"].as_array().unwrap().len(), 1);
        let wire = payload.to_string();
        for part in ["example", "docs", "private", "alice", "hidden", "anchor"] {
            assert!(!wire.contains(part));
        }
        let mut restored = Visits::default();
        restored.opened(&Prompt::parse("https://already-opened.invalid", 0).unwrap());
        assert!(restored.restore(&payload));
        assert!(restored.contains("already-opened.invalid"));
        assert!(restored.contains(&Prompt::parse("http://docs.example.com/", 0).unwrap().host));
        assert!(!restored.contains("docs.example.com:8443"));
        assert!(!restored.contains("cdn.example.com"));
        restored.forget("example.com");
        assert!(!restored.contains("docs.example.com"));
        assert!(restored.contains("already-opened.invalid"));
    }

    #[test]
    fn invalid_or_stale_hosts_cannot_suppress_first_visit_prompts() {
        let mut visits = Visits::default();
        let first = Visit::new(&Prompt::parse("https://test.invalid", 0).unwrap());
        assert!(!visits.restore(&json!({"visits":[first,first]})));
        assert!(!visits.restore(&json!({"visits":[first,{"host":"invalid","site":"invalid"}]})));
        assert!(visits.is_empty());
        let mut requests = VisitRequests::default();
        requests.0.insert(1, Request::Load);
        requests.0.insert(2, Request::Save);
        requests.invalidate_load();
        assert!(!requests.0.contains_key(&1));
        assert!(requests.0.contains_key(&2));
        for i in 0..=MAX_VISITS {
            visits.opened(&Prompt::parse(&format!("https://host-{i}.invalid"), 0).unwrap());
        }
        assert_eq!(visits.0.len(), MAX_VISITS);
        assert!(!visits.contains("host-0.invalid"));
        assert!(visits.contains("host-1.invalid"));
    }
}
