//! The pasted text is short lived. Only the local vault parses it. A review
//! token names one immutable, validated batch without echoing private input.
use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

use super::{ServerFormMode, State};
use crate::Workbench;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AddTab {
    Config,
    Manual,
    Csv,
}

#[derive(Deserialize)]
pub(super) struct LineIssue {
    pub line: usize,
    pub code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Preview {
    import_token: Option<String>,
    revision: u64,
    pub ready: usize,
    pub skipped: usize,
    pub errors: Vec<LineIssue>,
}

impl Preview {
    pub(super) fn current(&self, revision: u64) -> bool {
        self.revision == revision
            && self.ready > 0
            && self
                .import_token
                .as_deref()
                .is_some_and(|token| token.starts_with("ssh_csv_"))
    }
}

pub(super) struct Csv {
    pub input: Entity<TextareaState>,
    _subscription: Subscription,
    generation: usize,
    pending: Option<u32>,
    pub credential_id: Option<String>,
    pub preview: Option<Preview>,
    pub failure: Option<String>,
}

impl State {
    pub(super) fn add_tab(&self) -> Option<AddTab> {
        if self.csv.is_some() {
            Some(AddTab::Csv)
        } else if self.config_open || self.import_batch.is_some() {
            Some(AddTab::Config)
        } else if self
            .server_draft
            .as_ref()
            .is_some_and(|d| d.mode == ServerFormMode::Add)
        {
            Some(AddTab::Manual)
        } else {
            None
        }
    }

    pub(super) fn close_add(&mut self) {
        self.csv = None;
        self.config_open = false;
        self.import_batch = None;
        self.server_draft = None;
        self.inline_login = None;
        self.draft_probe = None;
        self.trusted_draft_key = None;
        self.split_note = None;
        self.more_open = false;
        self.clear_transient();
    }

    pub(super) fn receive_csv(&mut self, token: u32, result: &Result<Value, String>) -> bool {
        let Some(draft) = self
            .csv
            .as_mut()
            .filter(|draft| draft.pending == Some(token))
        else {
            return false;
        };
        draft.pending = None;
        match result {
            Ok(data) => match serde_json::from_value::<Preview>(data.clone()) {
                Ok(preview)
                    if self
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.revision == preview.revision) =>
                {
                    draft.preview = Some(preview)
                }
                Ok(_) => draft.failure = Some("conflict".into()),
                Err(_) => draft.failure = Some("request_failed".into()),
            },
            Err(error) => draft.failure = Some(error.clone()),
        }
        true
    }
}

impl Workbench {
    pub(super) fn ssh_add_tab(&mut self, tab: AddTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.local_ssh_available()
            || self.live_ssh.busy()
            || self.live_ssh.add_tab() == Some(tab)
        {
            return;
        }
        self.cancel_ssh_draft_probe(cx);
        self.live_ssh.close_add();
        self.live_ssh.cred_draft = None;
        self.live_ssh.notice = None;
        self.settings.open_menu = None;
        match tab {
            AddTab::Config => self.live_ssh.config_open = true,
            AddTab::Manual => self.open_ssh_server_form(None, window, cx),
            AddTab::Csv => {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx).auto_grow(5, 5).placeholder(
                        "prod-web-01, deploy@web.example:22, Cloud, production\nops@lab.example",
                    )
                });
                let subscription =
                    cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                        if !matches!(event, InputEvent::Change) {
                            return;
                        }
                        let Some(draft) = this.live_ssh.csv.as_mut().filter(|d| &d.input == input)
                        else {
                            return;
                        };
                        draft.generation = draft.generation.wrapping_add(1);
                        draft.pending = None;
                        draft.preview = None;
                        draft.failure = None;
                        let generation = draft.generation;
                        let value = input.read(cx).value();
                        if value.len() > 65536 || value.contains('\0') {
                            draft.failure = Some("batch_size".into());
                        } else if !value.trim().is_empty() {
                            let key = input.entity_id();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(160))
                                    .await;
                                let _ = this.update(cx, |this, cx| {
                                    if !this.local_ssh_available() || this.live_ssh.busy() {
                                        return;
                                    }
                                    let Some(draft) = &this.live_ssh.csv else {
                                        return;
                                    };
                                    if draft.generation != generation
                                        || draft.input.entity_id() != key
                                    {
                                        return;
                                    }
                                    let text = draft.input.read(cx).value().to_string();
                                    let token = this.send_service(
                                        "ssh",
                                        0,
                                        json!({"action":"previewCsv","text":text}),
                                        cx,
                                    );
                                    if let Some(draft) = &mut this.live_ssh.csv {
                                        draft.pending = token;
                                        if token.is_none() {
                                            draft.failure = Some("request_failed".into());
                                        }
                                    }
                                    cx.notify();
                                });
                            })
                            .detach();
                        }
                        cx.notify();
                    });
                input.update(cx, |state, cx| state.focus(window, cx));
                self.live_ssh.csv = Some(Csv {
                    input,
                    _subscription: subscription,
                    generation: 0,
                    pending: None,
                    credential_id: None,
                    preview: None,
                    failure: None,
                });
            }
        }
        cx.notify();
    }

    pub(super) fn submit_ssh_csv(&mut self, cx: &mut Context<Self>) {
        let (Some(draft), Some(snapshot)) = (&self.live_ssh.csv, &self.live_ssh.snapshot) else {
            return;
        };
        let Some(preview) = draft
            .preview
            .as_ref()
            .filter(|p| p.current(snapshot.revision))
        else {
            return;
        };
        let payload = json!({"action":"importCsv", "importToken":preview.import_token, "credentialId":draft.credential_id,
            "expectedRevision":preview.revision});
        self.dispatch_ssh_mutation(payload, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_csv_commit_needs_a_current_preview_with_new_servers() {
        let mut preview:Preview=serde_json::from_value(json!({
            "importToken":"ssh_csv_one","revision":7,"ready":3,"skipped":1,"errors":[{"line":5,"code":"port"}]
        })).unwrap();
        assert!(preview.current(7));
        assert!(!preview.current(8));
        preview.ready = 0;
        assert!(!preview.current(7));
        preview.ready = 1;
        preview.import_token = Some("ssh_imp_config".to_owned());
        assert!(!preview.current(7));
    }
}
