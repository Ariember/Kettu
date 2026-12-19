//! Short, sanitized text is requested only by the Compare button and owned by
//! one dialog. Closing it drops its pending token and any received text.
use super::{
    collections::Collection,
    sync::{DialogKind, SyncContext, SyncSnapshot},
};
use crate::{Workbench, actions::Overlay, settings::SubPage};
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) enum Comparison {
    #[default]
    None,
    Pending {
        id: usize,
        token: u32,
        context: SyncContext,
    },
    Failed,
    Ready(Vec<Pair>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snippet {
    pub(super) text: String,
    pub(super) truncated: bool,
}

impl Snippet {
    fn valid(&self) -> bool {
        self.text.len() <= 1024
            && self.text.split('\n').count() <= 24
            && !self.text.chars().any(|c| {
                c.is_control() && c != '\n'
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Pair {
    index: usize,
    reference: String,
    pub(super) detected_at: i64,
    pub(super) local: Option<Snippet>,
    pub(super) remote: Option<Snippet>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    action: String,
    revision: u64,
    items: Vec<Pair>,
}

fn authorized(snap: &SyncSnapshot) -> Vec<(usize, &str)> {
    let Some(prefs) = snap.preferences.filter(|p| p.enabled && snap.has_key) else {
        return vec![];
    };
    let Some(summary) = snap.workspace.as_ref() else {
        return vec![];
    };
    summary
        .conflicts
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            (item.documents.is_some()
                && matches!(
                    item.collection,
                    Collection::CommandsRoles | Collection::Workflows
                )
                && prefs.collections.has(item.collection))
            .then_some((index, item.reference.as_str()))
        })
        .collect()
}

fn request(snap: &SyncSnapshot) -> Option<Value> {
    let ticket = snap.workspace.as_ref()?.compare_ticket.as_ref()?;
    let entries = authorized(snap)
        .into_iter()
        .map(|(index, reference)| json!({"index":index,"reference":reference}))
        .collect::<Vec<_>>();
    (!entries.is_empty()).then(|| {
        json!({
            "action":"syncCompare","revision":snap.revision,"ticket":ticket,"entries":entries
        })
    })
}

fn parse(snap: &SyncSnapshot, reply: &Value) -> Option<Vec<Pair>> {
    let reply = Reply::deserialize(reply).ok()?;
    let expected = authorized(snap);
    if reply.action != "syncCompare"
        || reply.revision != snap.revision
        || expected.is_empty()
        || reply.items.len() != expected.len()
        || !reply
            .items
            .iter()
            .zip(expected)
            .all(|(p, (index, reference))| {
                p.index == index
                    && p.reference == reference
                    && p.detected_at >= 0
                    && p.local.as_ref().is_none_or(Snippet::valid)
                    && p.remote.as_ref().is_none_or(Snippet::valid)
            })
    {
        return None;
    }
    Some(reply.items)
}

impl Comparison {
    pub(super) fn pair(&self, index: usize) -> Option<&Pair> {
        match self {
            Self::Ready(items) => items.iter().find(|pair| pair.index == index),
            _ => None,
        }
    }
}

impl Workbench {
    fn comparison_allowed(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.subpage == Some(SubPage::CloudSync)
            && self.settings.host_scope.is_none()
            && self.live_sync_context().eligible_for_actions()
            && self.services_ready()
            && !self.live_account.sync.is_busy()
    }

    pub(super) fn compare_sync_changes(
        &mut self,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_account.sync.dialog.is_some() {
            return;
        }
        self.open_sync_review(DialogKind::Conflicts, revision, window, cx);
        if self
            .live_account
            .sync
            .dialog
            .as_ref()
            .is_none_or(|d| d.kind != DialogKind::Conflicts || d.revision != revision)
            || !self.comparison_allowed()
        {
            return;
        }
        let Some(data) = self.live_account.sync.snapshot().and_then(request) else {
            return;
        };
        let context = self.live_sync_context();
        let id = self.active;
        let token = self.send_service("account", id, data, cx);
        if let Some(dialog) = &mut self.live_account.sync.dialog {
            dialog.comparison = match token {
                Some(token) => Comparison::Pending { id, token, context },
                None => Comparison::Failed,
            };
        }
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn install_comparison_capture(&mut self, cx: &mut Context<Self>) {
        assert!(self.demo && self.live.is_none() && !self.services_ready());
        let snap = self
            .live_account
            .sync
            .snapshot()
            .expect("demo sync snapshot");
        let items=parse(snap,&json!({
            "action":"syncCompare", "revision":snap.revision,
            "items":[{"index":0,"reference":"a19cc432","detectedAt":1767225700000_i64,
                "local":{"text":"Review open issues.\nSummarize the findings.","truncated":false},
                "remote":{"text":"Review open issues.\nGroup the findings by project.\nInclude a summary.","truncated":false}}]
        })).expect("isolated comparison fixture");
        let dialog = self
            .live_account
            .sync
            .dialog
            .as_mut()
            .expect("demo conflict dialog");
        assert!(
            dialog.kind == DialogKind::Conflicts && matches!(dialog.comparison, Comparison::None)
        );
        dialog.comparison = Comparison::Ready(items);
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn comparison_is_displayed(&self) -> bool {
        self.live_account
            .sync
            .dialog
            .as_ref()
            .is_some_and(|d| d.comparison.pair(0).is_some())
    }

    pub(super) fn receive_comparison(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.live_account.sync.dialog.as_ref() else {
            return false;
        };
        let Comparison::Pending {
            id: expected,
            token: pending,
            context,
        } = dialog.comparison
        else {
            return false;
        };
        if id != expected || token != pending {
            return false;
        }
        let next = if self.comparison_allowed()
            && self.live_sync_context() == context
            && self.active == id
            && dialog.kind == DialogKind::Conflicts
            && let Some(snap) = self
                .live_account
                .sync
                .snapshot()
                .filter(|s| s.revision == dialog.revision)
            && let Ok(raw) = result
            && let Some(items) = parse(snap, raw)
        {
            Comparison::Ready(items)
        } else {
            Comparison::Failed
        };
        if let Some(dialog) = &mut self.live_account.sync.dialog {
            dialog.comparison = next;
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_live::sync::parse_sync_snapshot;
    fn snap() -> SyncSnapshot {
        parse_sync_snapshot(json!({
            "action":"sync","revision":7,"state":"ready","hasKey":true,
            "preferences":{"enabled":true,"relayPush":false,"settings":true,"clientPrefs":false,
                "terminal":false,"layout":false,"usage":false,"collections":{"workflows":true,"secrets":true}},
            "workspace":{"supported":["workflows","secrets"],"compareTicket":"f".repeat(32),
              "conflicts":[{"collection":"secrets","reference":"00000001","risks":["credential"]},
                {"collection":"workflows","reference":"5fc02aa3","risks":[],
                "documents":{"localLines":1,"localBytes":5,"remoteLines":1,"remoteBytes":5,"localAt":1,"remoteAt":2}}]}
        })).expect("valid scoped snapshot")
    }

    #[test]
    fn only_displayed_documents_can_be_compared_on_this_revision() {
        let mut snap = snap();
        let action = request(&snap).unwrap();
        assert_eq!(
            action["entries"],
            json!([{"index":1,"reference":"5fc02aa3"}])
        );
        let reply = json!({"action":"syncCompare","revision":7,"items":[{"index":1,"reference":"5fc02aa3","detectedAt":2,
                    "local":{"text":"hello","truncated":false},"remote":null}]});
        assert!(parse(&snap, &reply).is_some());
        let mut stale = reply.clone();
        stale["revision"] = json!(8);
        assert!(parse(&snap, &stale).is_none());
        let mut wrong = reply.clone();
        wrong["items"][0]["index"] = json!(0);
        assert!(parse(&snap, &wrong).is_none());
        for value in ["a".repeat(1025), "x\n".repeat(24), "\u{202e}".into()] {
            let mut invalid = reply.clone();
            invalid["items"][0]["local"]["text"] = json!(value);
            assert!(parse(&snap, &invalid).is_none());
        }
        snap.preferences.as_mut().unwrap().enabled = false;
        assert!(request(&snap).is_none());
        assert!(parse(&snap, &reply).is_none());
    }
}
