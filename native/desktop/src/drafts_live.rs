//! Persistent plain-text draft and manual prompt stash recovery for established
//! live sessions (`service: "drafts"`). Rust performs no local disk I/O; all
//! storage, redaction, and cleanup live in the Node host adapter.
use std::{cell::RefCell, collections::BTreeMap, time::Duration};

use gpui::{Context, Task, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Workbench, host::live, session::FAKE_AGENT, ui::Theme};

pub(crate) const MAX_ITEM_BYTES: usize = 32 * 1024;
pub(crate) const MAX_STASH_ITEMS: usize = 50;
pub(crate) const MAX_TOTAL_BYTES: usize = 128 * 1024;
const DEBOUNCE_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SkipReason {
    Disabled,
    Sensitive,
    Command,
    TooLarge,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadResponse {
    action: String,
    enabled: bool,
    #[serde(default)]
    draft: Option<String>,
    #[serde(default)]
    stash: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveResponse {
    action: String,
    #[serde(default)]
    saved: bool,
    #[serde(default)]
    skipped: Option<SkipReason>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearDraftResponse {
    action: String,
    cleared: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupFailedEvent {
    event: String,
    error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadPhase {
    Unloaded,
    Loading { token: u32 },
    Loaded,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteKind {
    Save { fingerprint: (u64, usize) },
    ClearDraft,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingWrite {
    token: u32,
    kind: WriteKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreparedSave {
    draft: String,
    stash: Vec<String>,
    fingerprint: (u64, usize),
    local_skipped: Option<SkipReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubmitClear {
    AwaitingAccept(u64),
    ReadyToClear(u64),
}

struct RowDraftState {
    session_key: String,
    phase: LoadPhase,
    local_edited: bool,
    submitted_since_load: bool,
    submit_clear: Option<SubmitClear>,
    dirty: bool,
    edit_seq: u64,
    debounce: Option<Task<()>>,
    pending_write: Option<PendingWrite>,
    last_synced: Option<(u64, usize)>,
    last_notice_key: Option<String>,
}

impl RowDraftState {
    fn new(session_key: String) -> Self {
        Self {
            session_key,
            phase: LoadPhase::Unloaded,
            local_edited: false,
            submitted_since_load: false,
            submit_clear: None,
            dirty: false,
            edit_seq: 0,
            debounce: None,
            pending_write: None,
            last_synced: None,
            last_notice_key: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ReceiveOutcome {
    Ignored,
    ApplyLoaded {
        draft: Option<String>,
        stash: Vec<String>,
        should_flush_local: bool,
    },
    Saved {
        notice: Option<NoticeKind>,
        should_flush_again: bool,
    },
    Cleared {
        notice: Option<NoticeKind>,
        should_flush_again: bool,
    },
    Failed {
        notice: Option<NoticeKind>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NoticeKind {
    Skipped(SkipReason),
    CleanupFailed,
    Error(String),
}

#[derive(Default)]
pub(crate) struct State {
    rows: BTreeMap<usize, RowDraftState>,
    scheduled_loads: RefCell<BTreeMap<usize, String>>,
    suppress_change: bool,
}

impl State {
    pub(crate) fn writing(&self) -> bool {
        self.rows.values().any(|row| row.pending_write.is_some())
    }

    pub(crate) fn on_restore_disabled(&mut self) {
        self.rows.clear();
        self.scheduled_loads.borrow_mut().clear();
    }

    pub(crate) fn drop_row(&mut self, id: usize) {
        self.rows.remove(&id);
        self.scheduled_loads.borrow_mut().remove(&id);
    }

    fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.scheduled_loads.borrow().is_empty()
    }

    fn needs_load(&self, id: usize, session_key: &str) -> bool {
        if self
            .scheduled_loads
            .borrow()
            .get(&id)
            .is_some_and(|key| key == session_key)
        {
            return false;
        }
        match self.rows.get(&id) {
            None => true,
            Some(row) if row.session_key != session_key => true,
            Some(row) => matches!(row.phase, LoadPhase::Unloaded),
        }
    }

    fn mark_load_scheduled(&self, id: usize, session_key: String) {
        self.scheduled_loads.borrow_mut().insert(id, session_key);
    }

    fn clear_load_scheduled(&self, id: usize) {
        self.scheduled_loads.borrow_mut().remove(&id);
    }

    fn ensure_row(&mut self, id: usize, session_key: &str) -> &mut RowDraftState {
        let replace = self
            .rows
            .get(&id)
            .is_none_or(|row| row.session_key != session_key);
        if replace {
            self.rows
                .insert(id, RowDraftState::new(session_key.to_owned()));
        }
        self.rows.get_mut(&id).expect("row inserted")
    }

    fn begin_load(&mut self, id: usize, session_key: &str, token: u32) -> bool {
        self.clear_load_scheduled(id);
        if token == 0 {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        if !matches!(row.phase, LoadPhase::Unloaded) {
            return false;
        }
        row.phase = LoadPhase::Loading { token };
        true
    }

    fn mark_edited(&mut self, id: usize, session_key: &str) -> u64 {
        let row = self.ensure_row(id, session_key);
        row.local_edited = true;
        row.submit_clear = None;
        row.dirty = true;
        row.edit_seq = row.edit_seq.wrapping_add(1);
        row.edit_seq
    }

    fn cancel_debounce_on_submit(&mut self, id: usize, session_key: &str, immediate: bool) {
        let row = self.ensure_row(id, session_key);
        row.debounce = None;
        row.dirty = false;
        row.submitted_since_load = true;
        row.edit_seq = row.edit_seq.wrapping_add(1);
        row.submit_clear = Some(if immediate {
            SubmitClear::ReadyToClear(row.edit_seq)
        } else {
            SubmitClear::AwaitingAccept(row.edit_seq)
        });
    }

    fn accept_submit_clear(&mut self, id: usize, session_key: &str) -> bool {
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|r| r.session_key == session_key)
        else {
            return false;
        };
        if let Some(SubmitClear::AwaitingAccept(seq)) = row.submit_clear {
            if seq == row.edit_seq {
                row.submit_clear = Some(SubmitClear::ReadyToClear(seq));
            } else {
                row.submit_clear = None;
            }
        }
        row.pending_write.is_none()
            && row.submit_clear == Some(SubmitClear::ReadyToClear(row.edit_seq))
    }

    fn can_clear_draft_now(&self, id: usize, session_key: &str) -> bool {
        self.rows.get(&id).is_some_and(|row| {
            row.session_key == session_key
                && row.pending_write.is_none()
                && row.submit_clear == Some(SubmitClear::ReadyToClear(row.edit_seq))
        })
    }

    fn can_send_save(&self, id: usize, session_key: &str, has_local_content: bool) -> bool {
        let Some(row) = self.rows.get(&id).filter(|r| r.session_key == session_key) else {
            return false;
        };
        if row.pending_write.is_some() || row.submit_clear.is_some() {
            return false;
        }
        match row.phase {
            LoadPhase::Loaded => true,
            // Never overwrite an unread disk draft with empty text before load settles.
            LoadPhase::Unloaded | LoadPhase::Loading { .. } | LoadPhase::Failed => {
                row.local_edited && has_local_content
            }
        }
    }

    fn should_skip_unchanged(&self, id: usize, session_key: &str, fp: (u64, usize)) -> bool {
        self.rows
            .get(&id)
            .filter(|r| r.session_key == session_key)
            .is_some_and(|r| r.last_synced == Some(fp) && !r.dirty)
    }

    fn begin_save(
        &mut self,
        id: usize,
        session_key: &str,
        token: u32,
        fingerprint: (u64, usize),
    ) -> bool {
        if token == 0 {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        if row.pending_write.is_some() || row.submit_clear.is_some() {
            return false;
        }
        row.debounce = None;
        row.dirty = false;
        row.pending_write = Some(PendingWrite {
            token,
            kind: WriteKind::Save { fingerprint },
        });
        true
    }

    fn begin_clear_draft(&mut self, id: usize, session_key: &str, token: u32) -> bool {
        if token == 0 || !self.can_clear_draft_now(id, session_key) {
            return false;
        }
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|r| r.session_key == session_key)
        else {
            return false;
        };
        row.submit_clear = None;
        row.pending_write = Some(PendingWrite {
            token,
            kind: WriteKind::ClearDraft,
        });
        true
    }

    fn dedup_notice(row: &mut RowDraftState, key: &str, notice: NoticeKind) -> Option<NoticeKind> {
        if row.last_notice_key.as_deref() == Some(key) {
            None
        } else {
            row.last_notice_key = Some(key.to_owned());
            Some(notice)
        }
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        current_key: Option<&str>,
        restore_enabled: bool,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        if token == 0 {
            return ReceiveOutcome::Ignored;
        }
        let Some(row) = self.rows.get_mut(&id) else {
            return ReceiveOutcome::Ignored;
        };
        let is_load =
            matches!(row.phase, LoadPhase::Loading { token: pending } if pending == token);
        let write = row.pending_write.filter(|pending| pending.token == token);
        if !is_load && write.is_none() {
            return ReceiveOutcome::Ignored;
        }
        if current_key != Some(row.session_key.as_str()) {
            self.rows.remove(&id);
            self.clear_load_scheduled(id);
            return ReceiveOutcome::Ignored;
        }

        if is_load {
            if !restore_enabled {
                row.phase = LoadPhase::Loaded;
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(value) => match serde_json::from_value::<LoadResponse>(value) {
                    Ok(resp) if resp.action == "load" => {
                        row.phase = LoadPhase::Loaded;
                        row.last_notice_key = None;
                        if !resp.enabled {
                            return ReceiveOutcome::Ignored;
                        }
                        let draft = resp.draft.and_then(sanitize_loaded_item);
                        let stash = sanitize_loaded_stash(resp.stash);
                        let should_flush_local = row.local_edited && row.dirty;
                        let apply_draft = if row.local_edited || row.submitted_since_load {
                            None
                        } else {
                            draft
                        };
                        row.submitted_since_load = false;
                        ReceiveOutcome::ApplyLoaded {
                            draft: apply_draft,
                            stash,
                            should_flush_local,
                        }
                    }
                    _ => {
                        row.phase = LoadPhase::Failed;
                        let notice = Self::dedup_notice(
                            row,
                            "load:request_failed",
                            NoticeKind::Error("request_failed".into()),
                        );
                        ReceiveOutcome::Failed { notice }
                    }
                },
                Err(code) => {
                    row.phase = LoadPhase::Failed;
                    let code = normalize_error_code(code);
                    let notice_key = format!("load:{code}");
                    let notice = Self::dedup_notice(row, &notice_key, NoticeKind::Error(code));
                    ReceiveOutcome::Failed { notice }
                }
            };
        }

        let write = write.expect("checked above");
        row.pending_write = None;
        match write.kind {
            WriteKind::Save { fingerprint } => match result {
                Ok(value) => match serde_json::from_value::<SaveResponse>(value) {
                    Ok(resp) if resp.action == "save" => {
                        let clear_pending = matches!(
                            row.submit_clear,
                            Some(SubmitClear::AwaitingAccept(seq) | SubmitClear::ReadyToClear(seq))
                                if seq == row.edit_seq
                        );
                        if resp.saved {
                            row.last_synced = if clear_pending {
                                None
                            } else {
                                Some(fingerprint)
                            };
                            row.last_notice_key = None;
                            ReceiveOutcome::Saved {
                                notice: None,
                                should_flush_again: !clear_pending && row.dirty && restore_enabled,
                            }
                        } else {
                            let notice = match resp.skipped {
                                Some(SkipReason::Disabled) => {
                                    row.dirty = false;
                                    None
                                }
                                Some(SkipReason::Command) => None,
                                Some(reason @ (SkipReason::Sensitive | SkipReason::TooLarge)) => {
                                    let key = format!("skip:{reason:?}");
                                    Self::dedup_notice(row, &key, NoticeKind::Skipped(reason))
                                }
                                None => Self::dedup_notice(
                                    row,
                                    "save:request_failed",
                                    NoticeKind::Error("request_failed".into()),
                                ),
                            };
                            ReceiveOutcome::Saved {
                                notice,
                                should_flush_again: false,
                            }
                        }
                    }
                    _ => {
                        let notice = Self::dedup_notice(
                            row,
                            "save:request_failed",
                            NoticeKind::Error("request_failed".into()),
                        );
                        ReceiveOutcome::Failed { notice }
                    }
                },
                Err(code) => {
                    let code = normalize_error_code(code);
                    let notice_key = format!("save:{code}");
                    let notice = Self::dedup_notice(row, &notice_key, NoticeKind::Error(code));
                    ReceiveOutcome::Failed { notice }
                }
            },
            WriteKind::ClearDraft => match result {
                Ok(value) => match serde_json::from_value::<ClearDraftResponse>(value) {
                    Ok(resp) if resp.action == "clearDraft" => {
                        let _ = resp.cleared;
                        row.last_synced = None;
                        row.last_notice_key = None;
                        ReceiveOutcome::Cleared {
                            notice: None,
                            should_flush_again: row.dirty && restore_enabled,
                        }
                    }
                    _ => {
                        let notice = Self::dedup_notice(
                            row,
                            "clear:request_failed",
                            NoticeKind::Error("request_failed".into()),
                        );
                        ReceiveOutcome::Failed { notice }
                    }
                },
                Err(code) => {
                    let code = normalize_error_code(code);
                    let notice_key = format!("clear:{code}");
                    let notice = Self::dedup_notice(row, &notice_key, NoticeKind::Error(code));
                    ReceiveOutcome::Failed { notice }
                }
            },
        }
    }
}

struct SessionEligibility<'a> {
    live_mode: bool,
    settings_loaded: bool,
    restore_enabled: bool,
    available: bool,
    is_draft: bool,
    current: bool,
    changing: bool,
    parent_key: Option<&'a str>,
    can_fork: bool,
    agent_mark: &'a str,
    agent_id: &'a str,
    session_key: Option<&'a str>,
}

fn eligible_key(info: SessionEligibility<'_>) -> Option<&str> {
    if !info.live_mode
        || !info.settings_loaded
        || !info.restore_enabled
        || !info.available
        || info.is_draft
        || !info.current
        || info.changing
        || info.parent_key.is_some()
        || !info.can_fork
        || info.agent_mark == FAKE_AGENT
        || info.agent_id.starts_with("fake-agent")
    {
        return None;
    }
    info.session_key.filter(|k| !k.is_empty())
}

fn is_slash_command(text: &str) -> bool {
    text.trim_start().starts_with('/')
}

fn sanitize_loaded_item(text: String) -> Option<String> {
    if text.trim().is_empty()
        || text.len() > MAX_ITEM_BYTES
        || text.contains('\0')
        || is_slash_command(&text)
    {
        return None;
    }
    Some(text)
}

fn sanitize_loaded_stash(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut total = 0usize;
    for item in items {
        if out.len() >= MAX_STASH_ITEMS {
            break;
        }
        let Some(clean) = sanitize_loaded_item(item) else {
            continue;
        };
        if total.saturating_add(clean.len()) > MAX_TOTAL_BYTES {
            break;
        }
        total += clean.len();
        out.push(clean);
    }
    out
}

fn prepare_save_payload(raw_draft: &str, manual_stash: &[String]) -> PreparedSave {
    let mut local_skipped = None;
    let draft = if raw_draft.trim().is_empty() || raw_draft.contains('\0') {
        String::new()
    } else if is_slash_command(raw_draft) {
        local_skipped = Some(SkipReason::Command);
        String::new()
    } else if raw_draft.len() > MAX_ITEM_BYTES {
        local_skipped = Some(SkipReason::TooLarge);
        String::new()
    } else {
        raw_draft.to_owned()
    };

    let mut total = draft.len();
    let mut stash = Vec::new();
    for item in manual_stash {
        if stash.len() >= MAX_STASH_ITEMS {
            local_skipped.get_or_insert(SkipReason::TooLarge);
            break;
        }
        if item.trim().is_empty() || item.contains('\0') {
            continue;
        }
        if is_slash_command(item) {
            local_skipped.get_or_insert(SkipReason::Command);
            continue;
        }
        if item.len() > MAX_ITEM_BYTES || total.saturating_add(item.len()) > MAX_TOTAL_BYTES {
            local_skipped.get_or_insert(SkipReason::TooLarge);
            continue;
        }
        total += item.len();
        stash.push(item.clone());
    }

    let fingerprint = payload_fingerprint(&draft, &stash);
    PreparedSave {
        draft,
        stash,
        fingerprint,
        local_skipped,
    }
}

fn payload_fingerprint(draft: &str, stash: &[String]) -> (u64, usize) {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    mix(draft.as_bytes());
    let mut total = draft.len();
    for item in stash {
        mix(item.as_bytes());
        total = total.saturating_add(item.len());
    }
    (hash, total)
}

fn normalize_error_code(code: String) -> String {
    if code.trim().is_empty() {
        "request_failed".to_owned()
    } else {
        code
    }
}

fn parse_cleanup_failed_event(result: &Result<Value, String>) -> bool {
    let Ok(value) = result else {
        return false;
    };
    let Ok(parsed) = serde_json::from_value::<CleanupFailedEvent>(value.clone()) else {
        return false;
    };
    parsed.event == "cleanupFailed" && !parsed.error.trim().is_empty()
}

fn notice_label(notice: &NoticeKind, t: Theme) -> &'static str {
    match notice {
        NoticeKind::Skipped(SkipReason::Sensitive) => t.tr(
            "Sensitive draft content was not saved to disk.",
            "草稿包含敏感信息，未写入本地持久化。",
        ),
        NoticeKind::Skipped(SkipReason::TooLarge) => t.tr(
            "Draft exceeds the saved size limit (32 KiB per item / 128 KiB total).",
            "草稿超出持久化上限（单条 32 KiB / 单会话 128 KiB），已跳过保存。",
        ),
        NoticeKind::Skipped(SkipReason::Command) => t.tr(
            "Slash commands are not persisted as saved drafts.",
            "斜杠命令不会作为草稿持久化保存。",
        ),
        NoticeKind::Skipped(SkipReason::Disabled) => {
            t.tr("Draft persistence is turned off.", "草稿持久化已关闭。")
        }
        NoticeKind::CleanupFailed => t.tr(
            "Could not clean up saved drafts for an archived or removed session.",
            "未能清理已归档或已移除会话的本地保存草稿。",
        ),
        NoticeKind::Error(code) => match code.as_str() {
            "request_failed" => t.tr(
                "Could not sync saved draft with local host.",
                "未能与本机服务同步已保存草稿。",
            ),
            other => live::label(other, t),
        },
    }
}

impl Workbench {
    fn eligible_draft_session_key(&self, id: usize) -> Option<String> {
        let session = self.sessions.get(id)?;
        eligible_key(SessionEligibility {
            live_mode: self.live.is_some(),
            settings_loaded: self.live_settings.loaded(),
            restore_enabled: self.settings.restore_last_session,
            available: session.session_available(),
            is_draft: session.is_draft(),
            current: session.live.current(),
            changing: session.live.changing(),
            parent_key: session.live.parent_key(),
            can_fork: session.live.can_fork(),
            agent_mark: session.agent,
            agent_id: &session.live.agent_id,
            session_key: session.live.session_key(),
        })
        .map(str::to_owned)
    }

    fn sync_draft_restore_setting(&mut self) -> bool {
        if !self.settings.restore_last_session {
            if !self.live_drafts.is_empty() {
                self.live_drafts.on_restore_disabled();
            }
            return false;
        }
        true
    }

    pub(crate) fn with_suppressed_draft_change<R>(
        &mut self,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let prev = self.live_drafts.suppress_change;
        self.live_drafts.suppress_change = true;
        let out = run(self);
        self.live_drafts.suppress_change = prev;
        out
    }

    pub(crate) fn schedule_live_draft_load(&self, index: usize, cx: &mut Context<Self>) {
        if index != self.active || !self.services_ready() {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(index) else {
            return;
        };
        if !self.live_drafts.needs_load(index, &session_key) {
            return;
        }
        self.live_drafts
            .mark_load_scheduled(index, session_key.clone());
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                this.live_drafts.clear_load_scheduled(index);
                if this.active == index {
                    this.ensure_live_draft_loaded(index, cx);
                }
            });
        });
    }

    pub(crate) fn ensure_live_draft_loaded(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() || !self.services_ready() {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(id) else {
            return;
        };
        if !self.live_drafts.needs_load(id, &session_key) {
            return;
        }
        let Some(token) = self.send_service("drafts", id, json!({ "action": "load" }), cx) else {
            return;
        };
        self.live_drafts.begin_load(id, &session_key, token);
    }

    pub(crate) fn note_live_draft_edited(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live_drafts.suppress_change || !self.sync_draft_restore_setting() {
            return;
        }
        if id == self.active && self.composer.is_composing(cx) {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(id) else {
            return;
        };
        let seq = self.live_drafts.mark_edited(id, &session_key);
        if !self.services_ready() {
            return;
        }
        let key_for_timer = session_key.clone();
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(DEBOUNCE_DELAY).await;
            let _ = weak.update(cx, |this, cx| {
                let matches = this
                    .live_drafts
                    .rows
                    .get(&id)
                    .is_some_and(|row| row.session_key == key_for_timer && row.edit_seq == seq);
                if matches {
                    this.flush_live_draft(id, cx);
                }
            });
        });
        if let Some(row) = self.live_drafts.rows.get_mut(&id)
            && row.session_key == session_key
        {
            row.debounce = Some(task);
        }
    }

    pub(crate) fn note_live_draft_recovered(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() {
            return;
        }
        self.note_live_draft_edited(id, cx);
    }

    pub(crate) fn live_draft_on_submit(&mut self, id: usize, queued: bool, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(id) else {
            self.live_drafts.drop_row(id);
            return;
        };
        self.live_drafts
            .cancel_debounce_on_submit(id, &session_key, queued);
        if queued {
            self.clear_live_draft_after_submit(id, cx);
        }
    }

    pub(crate) fn clear_live_draft_after_submit(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() || !self.services_ready() {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(id) else {
            return;
        };
        if !self.live_drafts.accept_submit_clear(id, &session_key) {
            return;
        }
        let Some(token) = self.send_service("drafts", id, json!({ "action": "clearDraft" }), cx)
        else {
            return;
        };
        self.live_drafts.begin_clear_draft(id, &session_key, token);
    }

    pub(crate) fn flush_live_draft_after_stash(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(id) else {
            return;
        };
        let _ = self.live_drafts.mark_edited(id, &session_key);
        self.flush_live_draft(id, cx);
    }

    pub(crate) fn flush_live_draft(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() || !self.services_ready() {
            return;
        }
        if id == self.active && self.composer.is_composing(cx) {
            return;
        }
        let Some(session_key) = self.eligible_draft_session_key(id) else {
            return;
        };

        let raw_draft = if id == self.active {
            self.composer.value(cx)
        } else {
            self.sessions[id].draft.clone()
        };
        let manual_stash = self.sessions[id].stash.manual_plain_texts();
        let has_local_content = !raw_draft.trim().is_empty() || !manual_stash.is_empty();

        if !self
            .live_drafts
            .can_send_save(id, &session_key, has_local_content)
        {
            return;
        }

        let prepared = prepare_save_payload(&raw_draft, &manual_stash);
        if self
            .live_drafts
            .should_skip_unchanged(id, &session_key, prepared.fingerprint)
        {
            return;
        }

        if let Some(reason @ SkipReason::TooLarge) = prepared.local_skipped
            && let Some(row) = self.live_drafts.rows.get_mut(&id)
            && row.session_key == session_key
            && let Some(notice) =
                State::dedup_notice(row, "local:too_large", NoticeKind::Skipped(reason))
        {
            self.notice(notice_label(&notice, self.theme), cx);
        }

        let payload = json!({
            "action": "save",
            "draft": prepared.draft,
            "stash": prepared.stash,
        });
        let Some(token) = self.send_service("drafts", id, payload, cx) else {
            return;
        };
        self.live_drafts
            .begin_save(id, &session_key, token, prepared.fingerprint);
    }

    pub(crate) fn flush_all_live_drafts(&mut self, cx: &mut Context<Self>) {
        if !self.sync_draft_restore_setting() || !self.services_ready() {
            return;
        }
        let mut ids: Vec<usize> = self.live_drafts.rows.keys().copied().collect();
        if !ids.contains(&self.active) {
            ids.push(self.active);
        }
        for id in ids {
            let needs_flush = self
                .live_drafts
                .rows
                .get(&id)
                .is_some_and(|row| row.dirty || row.debounce.is_some());
            if needs_flush {
                self.flush_live_draft(id, cx);
            }
        }
    }

    pub(crate) fn receive_drafts(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0 {
            if parse_cleanup_failed_event(&result) {
                self.notice(notice_label(&NoticeKind::CleanupFailed, self.theme), cx);
            }
            return;
        }
        let current_key = self.eligible_draft_session_key(id);
        let restore_enabled = self.settings.restore_last_session;
        let outcome = self.live_drafts.apply_response(
            id,
            token,
            current_key.as_deref(),
            restore_enabled,
            result,
        );
        match outcome {
            ReceiveOutcome::Ignored => {}
            ReceiveOutcome::ApplyLoaded {
                draft,
                stash,
                should_flush_local,
            } => {
                let mut changed = false;
                if let Some(loaded_draft) = draft {
                    let can_apply = if id == self.active {
                        !self.composer.is_composing(cx)
                            && self.composer.value(cx).trim().is_empty()
                            && !self.composer.has_active_text_draft(cx)
                            && !self.composer.has_session_draft(self.active, id)
                    } else {
                        self.sessions[id].draft.trim().is_empty()
                            && !self.composer.has_session_draft(self.active, id)
                    };
                    if can_apply {
                        if id == self.active {
                            self.with_suppressed_draft_change(|this| {
                                this.composer.set_value(loaded_draft, window, cx);
                            });
                        } else {
                            self.sessions[id].draft = loaded_draft;
                        }
                        changed = true;
                    }
                }
                if !stash.is_empty() && self.sessions[id].stash.restore_persisted_manual(stash) > 0
                {
                    changed = true;
                }
                if let Some(key) = current_key.as_deref()
                    && !should_flush_local
                {
                    let cur_draft = if id == self.active {
                        self.composer.value(cx)
                    } else {
                        self.sessions[id].draft.clone()
                    };
                    let cur_stash = self.sessions[id].stash.manual_plain_texts();
                    let fp = prepare_save_payload(&cur_draft, &cur_stash).fingerprint;
                    if let Some(row) = self.live_drafts.rows.get_mut(&id)
                        && row.session_key == key
                        && row.submit_clear.is_none()
                    {
                        row.last_synced = Some(fp);
                    }
                }
                if should_flush_local {
                    self.flush_live_draft(id, cx);
                }
                if changed {
                    cx.notify();
                }
            }
            ReceiveOutcome::Saved {
                notice,
                should_flush_again,
            }
            | ReceiveOutcome::Cleared {
                notice,
                should_flush_again,
            } => {
                if let Some(notice) = notice {
                    self.notice(notice_label(&notice, self.theme), cx);
                }
                if current_key
                    .as_deref()
                    .is_some_and(|key| self.live_drafts.can_clear_draft_now(id, key))
                {
                    self.clear_live_draft_after_submit(id, cx);
                } else if should_flush_again {
                    self.flush_live_draft(id, cx);
                }
            }
            ReceiveOutcome::Failed { notice } => {
                if let Some(notice) = notice {
                    self.notice(notice_label(&notice, self.theme), cx);
                }
                if current_key
                    .as_deref()
                    .is_some_and(|key| self.live_drafts.can_clear_draft_now(id, key))
                {
                    self.clear_live_draft_after_submit(id, cx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eligible_session<'a>(key: &'a str) -> SessionEligibility<'a> {
        SessionEligibility {
            live_mode: true,
            settings_loaded: true,
            restore_enabled: true,
            available: true,
            is_draft: false,
            current: true,
            changing: false,
            parent_key: None,
            can_fork: true,
            agent_mark: "CodexMark",
            agent_id: "codex",
            session_key: Some(key),
        }
    }

    #[test]
    fn eligibility_isolates_demo_disabled_child_draft_unsynced_and_fake() {
        assert_eq!(eligible_key(eligible_session("sess-1")), Some("sess-1"));

        let mut demo = eligible_session("sess-1");
        demo.live_mode = false;
        assert_eq!(eligible_key(demo), None);

        let mut off = eligible_session("sess-1");
        off.restore_enabled = false;
        assert_eq!(eligible_key(off), None);

        let mut unloaded_settings = eligible_session("sess-1");
        unloaded_settings.settings_loaded = false;
        assert_eq!(eligible_key(unloaded_settings), None);

        let mut archived = eligible_session("sess-1");
        archived.available = false;
        assert_eq!(eligible_key(archived), None);

        let mut draft = eligible_session("sess-1");
        draft.is_draft = true;
        assert_eq!(eligible_key(draft), None);

        let mut unsynced = eligible_session("sess-1");
        unsynced.current = false;
        assert_eq!(eligible_key(unsynced), None);

        let mut child_parent = eligible_session("sess-1");
        child_parent.parent_key = Some("parent-1");
        assert_eq!(eligible_key(child_parent), None);

        let mut child_flag = eligible_session("sess-1");
        child_flag.can_fork = false;
        assert_eq!(eligible_key(child_flag), None);

        let mut fake_mark = eligible_session("sess-1");
        fake_mark.agent_mark = FAKE_AGENT;
        assert_eq!(eligible_key(fake_mark), None);

        let mut fake_id = eligible_session("sess-1");
        fake_id.agent_id = "fake-agent~1";
        assert_eq!(eligible_key(fake_id), None);
    }

    #[test]
    fn prepare_save_filters_commands_oversize_and_enforces_quotas() {
        let cmd = prepare_save_payload("  /compact", &["keep me".into(), "/help".into()]);
        assert_eq!(cmd.draft, "");
        assert_eq!(cmd.stash, vec!["keep me".to_owned()]);
        assert_eq!(cmd.local_skipped, Some(SkipReason::Command));

        let huge = "a".repeat(MAX_ITEM_BYTES + 1);
        let over = prepare_save_payload(&huge, &["ok".into()]);
        assert_eq!(over.draft, "");
        assert_eq!(over.stash, vec!["ok".to_owned()]);
        assert_eq!(over.local_skipped, Some(SkipReason::TooLarge));

        // Total budget <= 128 KiB and max 50 items.
        let chunk = "b".repeat(MAX_ITEM_BYTES);
        let total_over = prepare_save_payload(
            &chunk,
            &[chunk.clone(), chunk.clone(), chunk.clone(), chunk.clone()],
        );
        assert_eq!(total_over.draft.len(), MAX_ITEM_BYTES);
        assert_eq!(total_over.stash.len(), 3);
        assert_eq!(total_over.local_skipped, Some(SkipReason::TooLarge));

        let many: Vec<String> = (0..60).map(|i| format!("item {i}")).collect();
        let capped = prepare_save_payload("draft", &many);
        assert_eq!(capped.stash.len(), MAX_STASH_ITEMS);
        assert_eq!(capped.local_skipped, Some(SkipReason::TooLarge));
    }

    #[test]
    fn never_overwrites_unread_disk_draft_with_empty_before_load() {
        let mut state = State::default();
        assert!(state.needs_load(0, "sess-1"));
        assert!(!state.can_send_save(0, "sess-1", false));

        assert!(state.begin_load(0, "sess-1", 10));
        assert!(!state.needs_load(0, "sess-1"));
        assert!(!state.can_send_save(0, "sess-1", false));

        // After load completes, clearing to empty is allowed.
        let out = state.apply_response(
            0,
            10,
            Some("sess-1"),
            true,
            Ok(json!({
                "action": "load",
                "enabled": true,
                "draft": "saved text",
                "stash": ["s1", "/cmd", "s2"]
            })),
        );
        assert_eq!(
            out,
            ReceiveOutcome::ApplyLoaded {
                draft: Some("saved text".into()),
                stash: vec!["s1".into(), "s2".into()],
                should_flush_local: false,
            }
        );
        assert!(state.can_send_save(0, "sess-1", false));
    }

    #[test]
    fn local_edits_during_load_preserve_user_text_and_flush_after_load() {
        let mut state = State::default();
        assert!(state.begin_load(0, "sess-1", 12));
        let _ = state.mark_edited(0, "sess-1");

        let out = state.apply_response(
            0,
            12,
            Some("sess-1"),
            true,
            Ok(json!({
                "action": "load",
                "enabled": true,
                "draft": "older disk draft",
                "stash": ["disk stash"]
            })),
        );
        assert_eq!(
            out,
            ReceiveOutcome::ApplyLoaded {
                draft: None,
                stash: vec!["disk stash".into()],
                should_flush_local: true,
            }
        );
    }

    #[test]
    fn stale_tokens_and_session_switches_are_rejected_and_failures_surface() {
        let mut state = State::default();
        assert!(state.begin_load(0, "sess-a", 20));
        // Wrong token ignored.
        assert_eq!(
            state.apply_response(
                0,
                19,
                Some("sess-a"),
                true,
                Ok(json!({ "action": "load", "enabled": true, "draft": "wrong", "stash": [] }))
            ),
            ReceiveOutcome::Ignored
        );
        // Session switched before reply returns -> dropped cleanly.
        assert_eq!(
            state.apply_response(
                0,
                20,
                Some("sess-b"),
                true,
                Ok(json!({ "action": "load", "enabled": true, "draft": "stale", "stash": [] }))
            ),
            ReceiveOutcome::Ignored
        );
        assert!(state.needs_load(0, "sess-b"));

        // Save skipped due to sensitive text surfaces deduplicated notice without looping.
        assert!(state.begin_load(1, "sess-c", 21));
        let _ = state.apply_response(
            1,
            21,
            Some("sess-c"),
            true,
            Ok(json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })),
        );
        let fp = payload_fingerprint("sk-secret", &[]);
        assert!(state.begin_save(1, "sess-c", 22, fp));
        assert_eq!(
            state.apply_response(
                1,
                22,
                Some("sess-c"),
                true,
                Ok(json!({ "action": "save", "saved": false, "skipped": "sensitive" }))
            ),
            ReceiveOutcome::Saved {
                notice: Some(NoticeKind::Skipped(SkipReason::Sensitive)),
                should_flush_again: false,
            }
        );

        // ClearDraft failure still surfaces real error.
        state.cancel_debounce_on_submit(1, "sess-c", true);
        assert!(state.begin_clear_draft(1, "sess-c", 23));
        assert_eq!(
            state.apply_response(1, 23, Some("sess-c"), true, Err("request_failed".into())),
            ReceiveOutcome::Failed {
                notice: Some(NoticeKind::Error("request_failed".into())),
            }
        );
    }

    #[test]
    fn late_accepted_never_clears_post_submit_edits_in_flight_saves_or_saved_new_drafts() {
        let mut state = State::default();
        assert!(state.begin_load(0, "sess-1", 10));
        let _ = state.apply_response(
            0,
            10,
            Some("sess-1"),
            true,
            Ok(json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })),
        );

        // 1. User submits, then edits BEFORE Update::Accepted arrives (still debouncing).
        // Before any post-submit edit, a session-switch flush must not overwrite disk with empty.
        state.cancel_debounce_on_submit(0, "sess-1", false);
        assert!(!state.can_send_save(0, "sess-1", false));
        let _ = state.mark_edited(0, "sess-1");
        assert!(state.can_send_save(0, "sess-1", true));
        assert!(!state.accept_submit_clear(0, "sess-1"));
        assert!(!state.begin_clear_draft(0, "sess-1", 11));
        assert!(state.rows[&0].dirty);

        // 2. New edit save is in flight when late Accepted arrives -> pending_write untouched.
        let new_fp = payload_fingerprint("new draft", &[]);
        assert!(state.begin_save(0, "sess-1", 12, new_fp));
        assert!(!state.accept_submit_clear(0, "sess-1"));
        assert!(!state.begin_clear_draft(0, "sess-1", 13));
        assert_eq!(
            state.apply_response(
                0,
                12,
                Some("sess-1"),
                true,
                Ok(json!({ "action": "save", "saved": true }))
            ),
            ReceiveOutcome::Saved {
                notice: None,
                should_flush_again: false,
            }
        );
        assert_eq!(state.rows[&0].last_synced, Some(new_fp));

        // 3. Already-saved new draft is not deleted by a late Accepted either.
        assert!(!state.accept_submit_clear(0, "sess-1"));
        assert!(!state.can_clear_draft_now(0, "sess-1"));

        // 4. Pre-submit save in flight when submit + Accepted arrive -> does not overwrite
        // pending_write; clears cleanly once the pre-submit save settles.
        let old_fp = payload_fingerprint("submitted text", &[]);
        let _ = state.mark_edited(0, "sess-1");
        assert!(state.begin_save(0, "sess-1", 14, old_fp));
        state.cancel_debounce_on_submit(0, "sess-1", false);
        // Before Accepted: save finishing does NOT trigger premature clear.
        assert!(!state.can_clear_draft_now(0, "sess-1"));
        // Accepted arrives while save(14) is still in flight -> promotes to ReadyToClear without overwriting write.
        assert!(!state.accept_submit_clear(0, "sess-1"));
        assert!(state.writing());
        assert_eq!(
            state.apply_response(
                0,
                14,
                Some("sess-1"),
                true,
                Ok(json!({ "action": "save", "saved": true }))
            ),
            ReceiveOutcome::Saved {
                notice: None,
                should_flush_again: false,
            }
        );
        assert!(state.can_clear_draft_now(0, "sess-1"));
        assert!(state.begin_clear_draft(0, "sess-1", 15));
        assert_eq!(
            state.apply_response(
                0,
                15,
                Some("sess-1"),
                true,
                Ok(json!({ "action": "clearDraft", "cleared": true }))
            ),
            ReceiveOutcome::Cleared {
                notice: None,
                should_flush_again: false,
            }
        );

        // 5. Old load settling after submit + edit + clear never backfills submitted text.
        let mut fresh = State::default();
        assert!(fresh.begin_load(2, "sess-2", 50));
        fresh.cancel_debounce_on_submit(2, "sess-2", false);
        let _ = fresh.mark_edited(2, "sess-2");
        assert_eq!(
            fresh.apply_response(
                2,
                50,
                Some("sess-2"),
                true,
                Ok(json!({
                    "action": "load",
                    "enabled": true,
                    "draft": "already submitted",
                    "stash": []
                }))
            ),
            ReceiveOutcome::ApplyLoaded {
                draft: None,
                stash: vec![],
                should_flush_local: true,
            }
        );

        // 6. Disconnect wipes submit_clear so stale Accepted after reconnect cannot fire.
        fresh = State::default();
        assert!(!fresh.accept_submit_clear(2, "sess-2"));
    }

    #[test]
    fn clear_draft_idempotent_false_succeeds_without_false_error_while_real_errors_surface() {
        let mut state = State::default();
        assert!(state.begin_load(0, "sess-fast", 60));
        let _ = state.apply_response(
            0,
            60,
            Some("sess-fast"),
            true,
            Ok(json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })),
        );

        // Fast send (<300ms debounce): host has no saved draft and returns cleared: false.
        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 61));
        assert_eq!(
            state.apply_response(
                0,
                61,
                Some("sess-fast"),
                true,
                Ok(json!({ "action": "clearDraft", "cleared": false }))
            ),
            ReceiveOutcome::Cleared {
                notice: None,
                should_flush_again: false,
            }
        );

        // Editing while clearDraft is in flight still flushes the new edit even when cleared: false.
        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 62));
        let _ = state.mark_edited(0, "sess-fast");
        assert_eq!(
            state.apply_response(
                0,
                62,
                Some("sess-fast"),
                true,
                Ok(json!({ "action": "clearDraft", "cleared": false }))
            ),
            ReceiveOutcome::Cleared {
                notice: None,
                should_flush_again: true,
            }
        );

        // Real IO error and malformed response still surface explicit error notices.
        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 63));
        assert_eq!(
            state.apply_response(0, 63, Some("sess-fast"), true, Err("cleanup_failed".into())),
            ReceiveOutcome::Failed {
                notice: Some(NoticeKind::Error("cleanup_failed".into())),
            }
        );

        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 64));
        assert_eq!(
            state.apply_response(
                0,
                64,
                Some("sess-fast"),
                true,
                Ok(json!({ "action": "wrong", "cleared": false }))
            ),
            ReceiveOutcome::Failed {
                notice: Some(NoticeKind::Error("request_failed".into())),
            }
        );

        // Consecutive identical `clear:request_failed` is still Failed but deduplicated to one notice.
        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 65));
        assert_eq!(
            state.apply_response(
                0,
                65,
                Some("sess-fast"),
                true,
                Ok(json!({ "action": "clearDraft" }))
            ),
            ReceiveOutcome::Failed { notice: None }
        );

        // A valid idempotent clearDraft resets the notice dedup key, so a subsequent malformed
        // response missing `cleared` surfaces its explicit error notice again.
        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 66));
        assert_eq!(
            state.apply_response(
                0,
                66,
                Some("sess-fast"),
                true,
                Ok(json!({ "action": "clearDraft", "cleared": false }))
            ),
            ReceiveOutcome::Cleared {
                notice: None,
                should_flush_again: false,
            }
        );

        state.cancel_debounce_on_submit(0, "sess-fast", true);
        assert!(state.begin_clear_draft(0, "sess-fast", 67));
        assert_eq!(
            state.apply_response(
                0,
                67,
                Some("sess-fast"),
                true,
                Ok(json!({ "action": "clearDraft" }))
            ),
            ReceiveOutcome::Failed {
                notice: Some(NoticeKind::Error("request_failed".into())),
            }
        );
    }

    #[test]
    fn cleanup_failed_push_event_is_strictly_parsed_and_isolated_from_row_state() {
        assert!(parse_cleanup_failed_event(&Ok(json!({
            "event": "cleanupFailed",
            "error": "cleanup_failed"
        }))));
        // Unknown events, extra fields, empty error codes, and Err frames are ignored.
        assert!(!parse_cleanup_failed_event(&Ok(json!({
            "event": "otherEvent",
            "error": "cleanup_failed"
        }))));
        assert!(!parse_cleanup_failed_event(&Ok(json!({
            "event": "cleanupFailed",
            "error": "cleanup_failed",
            "sessionId": "sess-secret"
        }))));
        assert!(!parse_cleanup_failed_event(&Ok(json!({
            "event": "cleanupFailed",
            "error": "   "
        }))));
        assert!(!parse_cleanup_failed_event(&Err("cleanup_failed".into())));

        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        let en_label = notice_label(&NoticeKind::CleanupFailed, en);
        let zh_label = notice_label(&NoticeKind::CleanupFailed, zh);
        assert!(!en_label.is_empty() && !en_label.contains("cleanup_failed"));
        assert!(!zh_label.is_empty() && !zh_label.contains("cleanup_failed"));

        // Pushing token=0 never alters another session's in-flight load/write state or tokens.
        let mut state = State::default();
        assert!(state.begin_load(0, "sess-a", 31));
        assert!(state.begin_save(1, "sess-b", 32, payload_fingerprint("keep", &[])));
        assert_eq!(
            state.apply_response(
                0,
                0,
                Some("sess-a"),
                true,
                Ok(json!({ "event": "cleanupFailed", "error": "cleanup_failed" }))
            ),
            ReceiveOutcome::Ignored
        );
        assert!(state.writing());
        assert_eq!(
            state.apply_response(
                0,
                31,
                Some("sess-a"),
                true,
                Ok(json!({ "action": "load", "enabled": true, "draft": "restored", "stash": [] }))
            ),
            ReceiveOutcome::ApplyLoaded {
                draft: Some("restored".into()),
                stash: vec![],
                should_flush_local: false,
            }
        );
        assert_eq!(
            state.apply_response(
                1,
                32,
                Some("sess-b"),
                true,
                Ok(json!({ "action": "save", "saved": true }))
            ),
            ReceiveOutcome::Saved {
                notice: None,
                should_flush_again: false,
            }
        );
        assert!(!state.writing());
    }
}
