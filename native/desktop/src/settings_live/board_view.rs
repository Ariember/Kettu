//! Local GPUI profile persistence and concurrency guards for board view
//! preferences (`boardView`: placement, new-session mode, and last open state).
//!
//! Only stores validated view preferences inside the local GPUI profile via the
//! dedicated `rememberBoardView` service action. Never mutates host settings
//! and never performs legacy migrations.
use gpui::Context;
use serde_json::{Map, Value, json};

use crate::Workbench;

use super::Snapshot;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BoardPlacement {
    Floating,
    Side,
}

impl BoardPlacement {
    fn as_str(self) -> &'static str {
        match self {
            Self::Floating => "floating",
            Self::Side => "side",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NewSessionBoard {
    Off,
    Wide,
    Last,
}

impl NewSessionBoard {
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Wide => "wide",
            Self::Last => "last",
        }
    }

    fn to_index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Wide => 1,
            Self::Last => 2,
        }
    }

    fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Wide,
            2 => Self::Last,
            _ => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SavedBoardView {
    pub(crate) placement: BoardPlacement,
    pub(crate) new_session: NewSessionBoard,
    pub(crate) last_open: bool,
    width: Option<u16>,
}

impl SavedBoardView {
    pub(crate) fn from_fields(
        board_placement_floating: bool,
        new_session_board: usize,
        board_last_open: bool,
    ) -> Self {
        Self {
            placement: if board_placement_floating {
                BoardPlacement::Floating
            } else {
                BoardPlacement::Side
            },
            new_session: NewSessionBoard::from_index(new_session_board),
            last_open: board_last_open,
            width: None,
        }
    }

    pub(crate) fn apply_to(
        self,
        board_placement_floating: &mut bool,
        new_session_board: &mut usize,
        board_last_open: &mut bool,
    ) {
        *board_placement_floating = matches!(self.placement, BoardPlacement::Floating);
        *new_session_board = self.new_session.to_index();
        *board_last_open = self.last_open;
    }

    pub(crate) fn to_wire_value(self) -> Value {
        let mut value = json!({
            "placement": self.placement.as_str(),
            "newSession": self.new_session.as_str(),
            "lastOpen": self.last_open,
        });
        if let Some(width) = self.width {
            value["width"] = width.into();
        }
        value
    }
}

fn exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|key| obj.contains_key(*key))
}

pub(crate) fn parse_saved_board_view(raw: &Value) -> Option<SavedBoardView> {
    let obj = raw.as_object()?;
    if !exact_keys(obj, &["placement", "newSession", "lastOpen"])
        && !exact_keys(obj, &["placement", "newSession", "lastOpen", "width"])
    {
        return None;
    }
    let width = match obj.get("width") {
        None => None,
        Some(value) => Some(value.as_u64().filter(|n| (260..=560).contains(n))? as u16),
    };
    let placement = match obj.get("placement")?.as_str()? {
        "floating" => BoardPlacement::Floating,
        "side" => BoardPlacement::Side,
        _ => return None,
    };
    let new_session = match obj.get("newSession")?.as_str()? {
        "off" => NewSessionBoard::Off,
        "wide" => NewSessionBoard::Wide,
        "last" => NewSessionBoard::Last,
        _ => return None,
    };
    let last_open = obj.get("lastOpen")?.as_bool()?;
    Some(SavedBoardView {
        placement,
        new_session,
        last_open,
        width,
    })
}

/// Extract a fresh external `updated` event's `boardView` and revision if not
/// stale relative to `confirmed_revision`.
pub(super) fn external_board_view_update(
    confirmed_revision: Option<u64>,
    event_data: &Value,
) -> Option<(SavedBoardView, Option<u64>)> {
    let incoming_rev = event_data
        .get("revision")
        .and_then(Value::as_u64)
        .or_else(|| {
            event_data
                .get("settings")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_u64)
        });
    if matches!((confirmed_revision, incoming_rev), (Some(cur), Some(rev)) if rev <= cur) {
        return None;
    }
    let raw = event_data.get("settings")?.get("boardView")?;
    Some((parse_saved_board_view(raw)?, incoming_rev))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct InFlightBoardView {
    token: u32,
    seq: u64,
    sent: SavedBoardView,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InitialBoardViewOutcome {
    Apply(SavedBoardView),
    FlushLocal,
    KeepDefaults,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SaveOutcome {
    Ignored,
    Confirmed {
        needs_flush: bool,
        revision: Option<u64>,
    },
    Failed {
        needs_flush: bool,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct LiveBoardViewState {
    confirmed: Option<SavedBoardView>,
    confirmed_rev: Option<u64>,
    local_seq: u64,
    dirty_seq: Option<u64>,
    in_flight: Option<InFlightBoardView>,
    failed: bool,
}

impl LiveBoardViewState {
    fn mark_dirty(&mut self) {
        self.local_seq = self.local_seq.wrapping_add(1).max(1);
        self.dirty_seq = Some(self.local_seq);
    }

    fn next_to_send(&mut self, current: SavedBoardView) -> Option<(u64, SavedBoardView)> {
        if self.in_flight.is_some() {
            return None;
        }
        let seq = self.dirty_seq?;
        if !self.failed && self.confirmed == Some(current) {
            self.dirty_seq = None;
            return None;
        }
        Some((seq, current))
    }

    fn begin_send(&mut self, token: u32, seq: u64, sent: SavedBoardView) {
        self.in_flight = Some(InFlightBoardView { token, seq, sent });
    }

    fn mark_send_failed(&mut self, seq: u64) {
        self.failed = true;
        if self.dirty_seq == Some(seq) {
            self.dirty_seq = None;
        }
    }

    fn finish_save(
        &mut self,
        token: u32,
        ack: Result<(Option<SavedBoardView>, Option<u64>), ()>,
    ) -> SaveOutcome {
        let Some(pending) = self.in_flight.take_if(|item| item.token == token) else {
            return SaveOutcome::Ignored;
        };
        match ack {
            Ok((returned, rev)) => {
                let stale = matches!((self.confirmed_rev, rev), (Some(cur), Some(r)) if r < cur);
                if !stale {
                    self.confirmed = Some(returned.unwrap_or(pending.sent));
                    if let Some(r) = rev {
                        self.confirmed_rev = Some(self.confirmed_rev.map_or(r, |cur| cur.max(r)));
                    }
                }
                self.failed = false;
                let has_newer_local = self.dirty_seq.is_some_and(|dirty| dirty > pending.seq);
                if !has_newer_local && !stale {
                    self.dirty_seq = None;
                }
                SaveOutcome::Confirmed {
                    needs_flush: has_newer_local || stale,
                    revision: rev,
                }
            }
            Err(()) => {
                self.failed = true;
                let has_newer_local = self.dirty_seq.is_some_and(|dirty| dirty > pending.seq);
                if !has_newer_local {
                    self.dirty_seq = None;
                }
                SaveOutcome::Failed {
                    needs_flush: has_newer_local,
                }
            }
        }
    }

    fn apply_initial(
        &mut self,
        incoming: Option<SavedBoardView>,
        revision: Option<u64>,
    ) -> InitialBoardViewOutcome {
        self.confirmed = incoming;
        if let Some(rev) = revision {
            self.confirmed_rev = Some(self.confirmed_rev.map_or(rev, |cur| cur.max(rev)));
        }
        if self.dirty_seq.is_some() {
            return InitialBoardViewOutcome::FlushLocal;
        }
        match incoming {
            Some(view) => InitialBoardViewOutcome::Apply(view),
            None => InitialBoardViewOutcome::KeepDefaults,
        }
    }

    fn apply_external_update(&mut self, incoming: SavedBoardView, revision: Option<u64>) -> bool {
        if matches!((self.confirmed_rev, revision), (Some(cur), Some(rev)) if rev <= cur) {
            return false;
        }
        self.confirmed = Some(incoming);
        if let Some(rev) = revision {
            self.confirmed_rev = Some(rev);
        }
        self.in_flight.is_none() && self.dirty_seq.is_none()
    }

    pub(super) fn disconnected(&mut self) {
        self.in_flight = None;
        self.dirty_seq = None;
    }
}

impl Workbench {
    fn capture_live_board_view(&self) -> SavedBoardView {
        let mut view = SavedBoardView::from_fields(
            self.settings.board_placement_floating,
            self.settings.new_session_board,
            self.layout.board_last_open,
        );
        view.width = self.layout.board_width;
        view
    }

    fn install_live_board_view(&mut self, view: SavedBoardView) {
        self.layout.board_width = view.width;
        view.apply_to(
            &mut self.settings.board_placement_floating,
            &mut self.settings.new_session_board,
            &mut self.layout.board_last_open,
        );
    }

    pub(crate) fn remember_live_board_view(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        self.live_settings.board_view.mark_dirty();
        self.flush_live_board_view(cx);
    }

    fn flush_live_board_view(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.live_settings.loaded() {
            return;
        }
        let current = self.capture_live_board_view();
        let Some((seq, payload_view)) = self.live_settings.board_view.next_to_send(current) else {
            return;
        };
        let data = json!({
            "action": "rememberBoardView",
            "boardView": payload_view.to_wire_value(),
        });
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings
                .board_view
                .begin_send(token, seq, payload_view);
        } else {
            self.live_settings.board_view.mark_send_failed(seq);
            self.notice(
                self.theme.tr(
                    "Could not save the board view settings.",
                    "无法保存看板视图设置。",
                ),
                cx,
            );
        }
    }

    pub(super) fn apply_initial_live_board_view(
        &mut self,
        saved: &Snapshot,
        cx: &mut Context<Self>,
    ) {
        let incoming = saved.board_view.as_ref().and_then(parse_saved_board_view);
        match self
            .live_settings
            .board_view
            .apply_initial(incoming, saved.revision)
        {
            InitialBoardViewOutcome::Apply(view) => {
                self.install_live_board_view(view);
                cx.notify();
            }
            InitialBoardViewOutcome::FlushLocal => {
                self.flush_live_board_view(cx);
            }
            InitialBoardViewOutcome::KeepDefaults => {}
        }
    }

    pub(super) fn handle_remember_board_view_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let ack = match result {
            Ok(data) if data["remembered"] == true => {
                let returned = data.get("boardView").and_then(parse_saved_board_view);
                let rev = data.get("revision").and_then(Value::as_u64);
                Ok((returned, rev))
            }
            _ => Err(()),
        };
        match self.live_settings.board_view.finish_save(token, ack) {
            SaveOutcome::Ignored => false,
            SaveOutcome::Confirmed {
                needs_flush,
                revision,
            } => {
                if let Some(rev) = revision {
                    self.live_settings.confirmed_revision = Some(
                        self.live_settings
                            .confirmed_revision
                            .map_or(rev, |cur| cur.max(rev)),
                    );
                }
                if needs_flush {
                    self.flush_live_board_view(cx);
                }
                true
            }
            SaveOutcome::Failed { needs_flush } => {
                self.notice(
                    self.theme.tr(
                        "Could not save the board view settings.",
                        "无法保存看板视图设置。",
                    ),
                    cx,
                );
                if needs_flush {
                    self.flush_live_board_view(cx);
                }
                true
            }
        }
    }

    pub(super) fn handle_external_board_view_update(
        &mut self,
        view: SavedBoardView,
        revision: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_settings
            .board_view
            .apply_external_update(view, revision)
        {
            self.install_live_board_view(view);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn sample(
        placement: BoardPlacement,
        new_session: NewSessionBoard,
        last_open: bool,
    ) -> SavedBoardView {
        SavedBoardView {
            placement,
            new_session,
            last_open,
            width: None,
        }
    }

    #[test]
    fn custom_board_width_is_optional_and_validated_at_both_limits() {
        let old = SavedBoardView::from_fields(true, 1, false);
        assert!(old.to_wire_value().get("width").is_none());
        for width in [260, 384, 560] {
            let view = SavedBoardView {
                width: Some(width),
                ..old
            };
            assert_eq!(parse_saved_board_view(&view.to_wire_value()), Some(view));
        }
        for width in [
            json!(259),
            json!(561),
            json!(300.5),
            json!("380"),
            Value::Null,
        ] {
            let mut data = old.to_wire_value();
            data["width"] = width;
            assert!(parse_saved_board_view(&data).is_none());
        }
    }

    #[test]
    fn parse_validates_strictly_and_roundtrips_all_field_mappings() {
        for (floating, mode_idx, last_open) in [
            (true, 0, false),
            (true, 1, true),
            (false, 2, true),
            (false, 0, false),
        ] {
            let bv = SavedBoardView::from_fields(floating, mode_idx, last_open);
            let parsed = parse_saved_board_view(&bv.to_wire_value()).expect("valid boardView");
            assert_eq!(parsed, bv);
            let (mut out_floating, mut out_mode, mut out_open) = (!floating, 99, !last_open);
            parsed.apply_to(&mut out_floating, &mut out_mode, &mut out_open);
            assert_eq!(
                (out_floating, out_mode, out_open),
                (floating, mode_idx, last_open)
            );
        }

        for bad in [
            json!(null),
            json!({}),
            json!({ "placement": "side", "newSession": "last" }),
            json!({ "placement": "bottom", "newSession": "last", "lastOpen": true }),
            json!({ "placement": "floating", "newSession": "always", "lastOpen": true }),
            json!({ "placement": "floating", "newSession": "wide", "lastOpen": "true" }),
            json!({ "placement": "floating", "newSession": "wide", "lastOpen": false, "extra": 1 }),
        ] {
            assert_eq!(parse_saved_board_view(&bad), None);
        }
    }

    #[test]
    fn rapid_consecutive_edits_coalesce_and_never_lose_final_state() {
        let mut state = LiveBoardViewState::default();
        let a = sample(BoardPlacement::Side, NewSessionBoard::Wide, false);
        let b = sample(BoardPlacement::Side, NewSessionBoard::Last, true);
        let c = sample(BoardPlacement::Floating, NewSessionBoard::Off, false);

        state.mark_dirty();
        let (seq_a, sent_a) = state.next_to_send(a).expect("send A");
        assert_eq!(sent_a, a);
        state.begin_send(10, seq_a, sent_a);

        // Rapid edits B and C while A is in flight must coalesce.
        state.mark_dirty();
        assert_eq!(state.next_to_send(b), None);
        state.mark_dirty();
        assert_eq!(state.next_to_send(c), None);

        // Ack for A triggers flush of final state C.
        assert_eq!(
            state.finish_save(10, Ok((Some(a), Some(2)))),
            SaveOutcome::Confirmed {
                needs_flush: true,
                revision: Some(2),
            }
        );
        let (seq_c, sent_c) = state.next_to_send(c).expect("flush final C");
        assert_eq!(sent_c, c);
        state.begin_send(11, seq_c, sent_c);

        assert_eq!(
            state.finish_save(11, Ok((Some(c), Some(3)))),
            SaveOutcome::Confirmed {
                needs_flush: false,
                revision: Some(3),
            }
        );
        assert_eq!(state.confirmed, Some(c));
        assert_eq!(state.next_to_send(c), None);
    }

    #[test]
    fn out_of_order_and_stale_updates_preserve_latest_state() {
        let mut state = LiveBoardViewState::default();
        let v1 = sample(BoardPlacement::Side, NewSessionBoard::Last, true);
        let v2 = sample(BoardPlacement::Floating, NewSessionBoard::Off, false);

        assert_eq!(
            state.apply_initial(Some(v1), Some(5)),
            InitialBoardViewOutcome::Apply(v1)
        );

        // Stale external update (rev <= 5) is ignored.
        let stale_event = json!({
            "event": "updated",
            "revision": 4,
            "settings": { "boardView": v2.to_wire_value() }
        });
        assert_eq!(external_board_view_update(Some(5), &stale_event), None);
        assert!(!state.apply_external_update(v2, Some(5)));
        assert_eq!(state.confirmed, Some(v1));

        // Fresh external update while idle merges cleanly.
        let fresh_event = json!({
            "event": "updated",
            "revision": 6,
            "settings": { "boardView": v2.to_wire_value() }
        });
        let (ext_view, ext_rev) = external_board_view_update(Some(5), &fresh_event).unwrap();
        assert!(state.apply_external_update(ext_view, ext_rev));
        assert_eq!(state.confirmed, Some(v2));

        // External update while local edit is in flight does not overwrite local edit.
        state.mark_dirty();
        let (seq, sent) = state.next_to_send(v1).unwrap();
        state.begin_send(20, seq, sent);
        assert!(!state.apply_external_update(v2, Some(7)));

        // Out-of-order older ack (rev 6 < confirmed_rev 7) triggers re-flush rather than regressing.
        assert_eq!(
            state.finish_save(20, Ok((Some(v1), Some(6)))),
            SaveOutcome::Confirmed {
                needs_flush: true,
                revision: Some(6),
            }
        );
        assert_eq!(state.confirmed, Some(v2));
        assert!(state.next_to_send(v1).is_some());
    }

    #[test]
    fn save_failure_is_visible_and_preload_edit_wins_over_initial_snapshot() {
        let mut state = LiveBoardViewState::default();
        let disk = sample(BoardPlacement::Side, NewSessionBoard::Off, false);
        let local = sample(BoardPlacement::Floating, NewSessionBoard::Last, true);

        // User edited before initial settings load finished.
        state.mark_dirty();
        assert_eq!(
            state.apply_initial(Some(disk), Some(1)),
            InitialBoardViewOutcome::FlushLocal
        );
        let (seq, sent) = state.next_to_send(local).expect("flush pre-load edit");
        assert_eq!(sent, local);
        state.begin_send(30, seq, sent);

        // Save fails -> confirmed stays disk, failed flag allows retry on next call.
        assert_eq!(
            state.finish_save(30, Err(())),
            SaveOutcome::Failed { needs_flush: false }
        );
        assert_eq!(state.confirmed, Some(disk));
        assert!(state.failed);

        // Unknown/stale token is ignored cleanly.
        assert_eq!(
            state.finish_save(999, Ok((Some(local), Some(2)))),
            SaveOutcome::Ignored
        );

        // Retrying even with `disk` value succeeds because `failed == true`.
        state.mark_dirty();
        assert!(state.next_to_send(disk).is_some());
    }

    #[test]
    fn corrupt_board_view_does_not_fail_snapshot_deserialization() {
        let mut payload = super::super::capture(&Settings::default());
        payload["boardView"] = json!({ "placement": "broken", "extra": 1 });
        let snap: Snapshot = serde_json::from_value(payload).unwrap();
        assert!(snap.board_view.is_some());
        assert_eq!(
            parse_saved_board_view(snap.board_view.as_ref().unwrap()),
            None
        );
    }

    #[test]
    fn defaults_unknown_indices_and_missing_or_invalid_config_fall_back_to_off_while_preserving_saved_modes()
     {
        let defaults = Settings::default();
        let layout_defaults = crate::layout::Layout::default();
        assert!(defaults.board_placement_floating);
        assert_eq!(defaults.new_session_board, 0);
        assert!(!layout_defaults.board_last_open);
        assert_eq!(
            SavedBoardView::from_fields(
                defaults.board_placement_floating,
                defaults.new_session_board,
                layout_defaults.board_last_open,
            ),
            sample(BoardPlacement::Floating, NewSessionBoard::Off, false)
        );

        // Unknown indices fall back to Off (0), matching upstream readNewSessionBoardMode.
        for unknown in [3usize, 99, usize::MAX] {
            let bv = SavedBoardView::from_fields(true, unknown, false);
            assert_eq!(bv.new_session, NewSessionBoard::Off);
            assert_eq!(bv.to_wire_value()["newSession"], json!("off"));
        }

        // Missing or invalid persisted boardView keeps default Off (0).
        let mut state = LiveBoardViewState::default();
        assert_eq!(
            state.apply_initial(None, Some(1)),
            InitialBoardViewOutcome::KeepDefaults
        );
        let invalid = parse_saved_board_view(&json!({
            "placement": "floating",
            "newSession": "unknown",
            "lastOpen": true,
        }));
        assert_eq!(invalid, None);
        assert_eq!(
            state.apply_initial(invalid, Some(2)),
            InitialBoardViewOutcome::KeepDefaults
        );

        // User-saved wide (1) and last (2) modes are preserved and restored cleanly.
        for (mode_str, expected_mode, expected_idx, last_open) in [
            ("wide", NewSessionBoard::Wide, 1usize, false),
            ("last", NewSessionBoard::Last, 2usize, true),
        ] {
            let parsed = parse_saved_board_view(&json!({
                "placement": "side",
                "newSession": mode_str,
                "lastOpen": last_open,
            }))
            .expect("saved user mode");
            let mut reload = LiveBoardViewState::default();
            assert_eq!(
                reload.apply_initial(Some(parsed), Some(3)),
                InitialBoardViewOutcome::Apply(sample(
                    BoardPlacement::Side,
                    expected_mode,
                    last_open,
                ))
            );
            let mut floating = defaults.board_placement_floating;
            let mut mode = defaults.new_session_board;
            let mut open = layout_defaults.board_last_open;
            parsed.apply_to(&mut floating, &mut mode, &mut open);
            assert!(!floating);
            assert_eq!(mode, expected_idx);
            assert_eq!(open, last_open);
        }
    }
}
