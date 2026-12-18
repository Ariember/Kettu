//! Local GPUI profile persistence and concurrency guards for terminal dock
//! preferences (`terminalDock`: preferred placement and bottom dock height).
//!
//! Only stores validated placement and height inside the local GPUI profile via
//! the dedicated `rememberTerminalDock` service action. Per-session open state
//! stays process-local; restoring this preference never starts a PTY or mutates
//! host settings.
use gpui::Context;
use serde_json::{Map, Value, json};

use crate::{Workbench, layout::TerminalPlacement};

use super::Snapshot;

const DEFAULT_BOTTOM_TERMINAL_HEIGHT: u16 = 260;
const MIN_BOTTOM_TERMINAL_HEIGHT: u16 = 140;
const MAX_BOTTOM_TERMINAL_HEIGHT: u16 = 2400;

fn placement_as_str(placement: TerminalPlacement) -> &'static str {
    match placement {
        TerminalPlacement::Side => "side",
        TerminalPlacement::Bottom => "bottom",
    }
}

fn sanitize_height(height: f32) -> u16 {
    if !height.is_finite() {
        return DEFAULT_BOTTOM_TERMINAL_HEIGHT;
    }
    height.round().clamp(
        f32::from(MIN_BOTTOM_TERMINAL_HEIGHT),
        f32::from(MAX_BOTTOM_TERMINAL_HEIGHT),
    ) as u16
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SavedTerminalDock {
    pub(crate) placement: TerminalPlacement,
    pub(crate) height: u16,
}

impl SavedTerminalDock {
    pub(crate) fn from_fields(placement: TerminalPlacement, height: f32) -> Self {
        Self {
            placement,
            height: sanitize_height(height),
        }
    }

    pub(crate) fn apply_to(self, placement: &mut TerminalPlacement, height: &mut f32) {
        *placement = self.placement;
        *height = f32::from(self.height);
    }

    pub(crate) fn to_wire_value(self) -> Value {
        json!({
            "placement": placement_as_str(self.placement),
            "height": self.height,
        })
    }
}

fn exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|key| obj.contains_key(*key))
}

pub(crate) fn parse_saved_terminal_dock(raw: &Value) -> Option<SavedTerminalDock> {
    let obj = raw.as_object()?;
    if !exact_keys(obj, &["placement", "height"]) {
        return None;
    }
    let placement = match obj.get("placement")?.as_str()? {
        "side" => TerminalPlacement::Side,
        "bottom" => TerminalPlacement::Bottom,
        _ => return None,
    };
    let height = obj.get("height")?.as_f64()?;
    if !height.is_finite()
        || height < f64::from(MIN_BOTTOM_TERMINAL_HEIGHT)
        || height > f64::from(MAX_BOTTOM_TERMINAL_HEIGHT)
    {
        return None;
    }
    Some(SavedTerminalDock {
        placement,
        height: height.round() as u16,
    })
}

/// Extract a fresh external `updated` event's `terminalDock` and revision if
/// not stale relative to `confirmed_revision`.
pub(super) fn external_terminal_dock_update(
    confirmed_revision: Option<u64>,
    event_data: &Value,
) -> Option<(SavedTerminalDock, Option<u64>)> {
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
    let raw = event_data.get("settings")?.get("terminalDock")?;
    Some((parse_saved_terminal_dock(raw)?, incoming_rev))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct InFlightTerminalDock {
    token: u32,
    seq: u64,
    sent: SavedTerminalDock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InitialTerminalDockOutcome {
    Apply(SavedTerminalDock),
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
pub(super) struct LiveTerminalDockState {
    confirmed: Option<SavedTerminalDock>,
    confirmed_rev: Option<u64>,
    local_seq: u64,
    dirty_seq: Option<u64>,
    in_flight: Option<InFlightTerminalDock>,
    failed: bool,
}

impl LiveTerminalDockState {
    fn mark_dirty(&mut self) {
        self.local_seq = self.local_seq.wrapping_add(1).max(1);
        self.dirty_seq = Some(self.local_seq);
    }

    fn next_to_send(&mut self, current: SavedTerminalDock) -> Option<(u64, SavedTerminalDock)> {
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

    fn begin_send(&mut self, token: u32, seq: u64, sent: SavedTerminalDock) {
        self.in_flight = Some(InFlightTerminalDock { token, seq, sent });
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
        ack: Result<(Option<SavedTerminalDock>, Option<u64>), ()>,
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
        incoming: Option<SavedTerminalDock>,
        revision: Option<u64>,
    ) -> InitialTerminalDockOutcome {
        self.confirmed = incoming;
        if let Some(rev) = revision {
            self.confirmed_rev = Some(self.confirmed_rev.map_or(rev, |cur| cur.max(rev)));
        }
        if self.dirty_seq.is_some() {
            return InitialTerminalDockOutcome::FlushLocal;
        }
        match incoming {
            Some(dock) => InitialTerminalDockOutcome::Apply(dock),
            None => InitialTerminalDockOutcome::KeepDefaults,
        }
    }

    fn apply_external_update(
        &mut self,
        incoming: SavedTerminalDock,
        revision: Option<u64>,
    ) -> bool {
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
    fn capture_live_terminal_dock(&self) -> SavedTerminalDock {
        SavedTerminalDock::from_fields(
            self.layout.terminal_placement,
            self.layout.bottom_terminal_height,
        )
    }

    fn install_live_terminal_dock(&mut self, dock: SavedTerminalDock) {
        dock.apply_to(
            &mut self.layout.terminal_placement,
            &mut self.layout.bottom_terminal_height,
        );
    }

    pub(crate) fn remember_live_terminal_dock(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        self.live_settings.terminal_dock.mark_dirty();
        self.flush_live_terminal_dock(cx);
    }

    fn flush_live_terminal_dock(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.live_settings.loaded() {
            return;
        }
        let current = self.capture_live_terminal_dock();
        let Some((seq, payload_dock)) = self.live_settings.terminal_dock.next_to_send(current)
        else {
            return;
        };
        let data = json!({
            "action": "rememberTerminalDock",
            "terminalDock": payload_dock.to_wire_value(),
        });
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings
                .terminal_dock
                .begin_send(token, seq, payload_dock);
        } else {
            self.live_settings.terminal_dock.mark_send_failed(seq);
            self.notice(
                self.theme.tr(
                    "Could not save the terminal dock settings.",
                    "无法保存终端停靠设置。",
                ),
                cx,
            );
        }
    }

    pub(super) fn apply_initial_live_terminal_dock(
        &mut self,
        saved: &Snapshot,
        cx: &mut Context<Self>,
    ) {
        let incoming = saved
            .terminal_dock
            .as_ref()
            .and_then(parse_saved_terminal_dock);
        match self
            .live_settings
            .terminal_dock
            .apply_initial(incoming, saved.revision)
        {
            InitialTerminalDockOutcome::Apply(dock) => {
                self.install_live_terminal_dock(dock);
                cx.notify();
            }
            InitialTerminalDockOutcome::FlushLocal => {
                self.flush_live_terminal_dock(cx);
            }
            InitialTerminalDockOutcome::KeepDefaults => {}
        }
    }

    pub(super) fn handle_remember_terminal_dock_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let ack = match result {
            Ok(data) if data["remembered"] == true => {
                let returned = data.get("terminalDock").and_then(parse_saved_terminal_dock);
                let rev = data.get("revision").and_then(Value::as_u64);
                Ok((returned, rev))
            }
            _ => Err(()),
        };
        match self.live_settings.terminal_dock.finish_save(token, ack) {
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
                    self.flush_live_terminal_dock(cx);
                }
                true
            }
            SaveOutcome::Failed { needs_flush } => {
                self.notice(
                    self.theme.tr(
                        "Could not save the terminal dock settings.",
                        "无法保存终端停靠设置。",
                    ),
                    cx,
                );
                if needs_flush {
                    self.flush_live_terminal_dock(cx);
                }
                true
            }
        }
    }

    pub(super) fn handle_external_terminal_dock_update(
        &mut self,
        dock: SavedTerminalDock,
        revision: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_settings
            .terminal_dock
            .apply_external_update(dock, revision)
        {
            self.install_live_terminal_dock(dock);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn sample(placement: TerminalPlacement, height: u16) -> SavedTerminalDock {
        SavedTerminalDock { placement, height }
    }

    #[test]
    fn parse_validates_strictly_rounds_height_and_sanitizes_captured_bounds() {
        let parsed = parse_saved_terminal_dock(&json!({
            "placement": "bottom",
            "height": 312.6,
        }))
        .expect("valid terminalDock");
        assert_eq!(parsed, sample(TerminalPlacement::Bottom, 313));

        let mut placement = TerminalPlacement::Side;
        let mut height = 260.0;
        parsed.apply_to(&mut placement, &mut height);
        assert_eq!(placement, TerminalPlacement::Bottom);
        assert_eq!(height, 313.0);

        // Capture clamps out-of-range and non-finite heights cleanly.
        assert_eq!(
            SavedTerminalDock::from_fields(TerminalPlacement::Side, f32::NAN),
            sample(TerminalPlacement::Side, 260)
        );
        assert_eq!(
            SavedTerminalDock::from_fields(TerminalPlacement::Bottom, 40.0),
            sample(TerminalPlacement::Bottom, 140)
        );
        assert_eq!(
            SavedTerminalDock::from_fields(TerminalPlacement::Bottom, 9999.0),
            sample(TerminalPlacement::Bottom, 2400)
        );

        for bad in [
            json!(null),
            json!({}),
            json!({ "placement": "bottom" }),
            json!({ "placement": "top", "height": 260 }),
            json!({ "placement": "bottom", "height": 139 }),
            json!({ "placement": "bottom", "height": 2401 }),
            json!({ "placement": "bottom", "height": "260" }),
            json!({ "placement": "side", "height": 260, "open": true }),
        ] {
            assert_eq!(parse_saved_terminal_dock(&bad), None);
        }
    }

    #[test]
    fn rapid_consecutive_edits_coalesce_and_preserve_final_state() {
        let mut state = LiveTerminalDockState::default();
        let a = sample(TerminalPlacement::Bottom, 260);
        let b = sample(TerminalPlacement::Bottom, 320);
        let c = sample(TerminalPlacement::Side, 380);

        state.mark_dirty();
        let (seq_a, sent_a) = state.next_to_send(a).expect("send A");
        assert_eq!(sent_a, a);
        state.begin_send(10, seq_a, sent_a);

        // Consecutive updates while A is in flight coalesce cleanly.
        state.mark_dirty();
        assert_eq!(state.next_to_send(b), None);
        state.mark_dirty();
        assert_eq!(state.next_to_send(c), None);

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
    fn stale_updates_out_of_order_acks_preload_edits_and_failures_behave_safely() {
        let mut state = LiveTerminalDockState::default();
        let v1 = sample(TerminalPlacement::Bottom, 280);
        let v2 = sample(TerminalPlacement::Side, 340);

        // User edits before initial settings load -> local edit wins over disk snapshot.
        state.mark_dirty();
        assert_eq!(
            state.apply_initial(Some(v1), Some(4)),
            InitialTerminalDockOutcome::FlushLocal
        );
        let (seq, sent) = state.next_to_send(v2).expect("flush pre-load edit");
        assert_eq!(sent, v2);
        state.begin_send(20, seq, sent);

        // External update while in flight updates confirmed without overwriting local UI.
        assert!(!state.apply_external_update(v1, Some(5)));
        // Older revision ack triggers re-flush instead of regressing confirmed state.
        assert_eq!(
            state.finish_save(20, Ok((Some(v2), Some(4)))),
            SaveOutcome::Confirmed {
                needs_flush: true,
                revision: Some(4),
            }
        );
        assert_eq!(state.confirmed, Some(v1));

        // Stale external event (rev <= 5) is ignored.
        let stale_event = json!({
            "event": "updated",
            "revision": 5,
            "settings": { "terminalDock": v2.to_wire_value() }
        });
        assert_eq!(external_terminal_dock_update(Some(5), &stale_event), None);

        // Failure is visible and allows explicit retry without silent drop.
        let (seq2, sent2) = state.next_to_send(v2).unwrap();
        state.begin_send(21, seq2, sent2);
        assert_eq!(
            state.finish_save(21, Err(())),
            SaveOutcome::Failed { needs_flush: false }
        );
        assert!(state.failed);
        assert_eq!(
            state.finish_save(999, Ok((Some(v2), Some(6)))),
            SaveOutcome::Ignored
        );
        state.mark_dirty();
        assert!(state.next_to_send(v1).is_some());
    }

    #[test]
    fn corrupt_terminal_dock_does_not_fail_snapshot_deserialization() {
        let mut payload = super::super::capture(&Settings::default());
        payload["terminalDock"] = json!({ "placement": "invalid", "height": -1 });
        let snap: Snapshot = serde_json::from_value(payload).unwrap();
        assert!(snap.terminal_dock.is_some());
        assert_eq!(
            parse_saved_terminal_dock(snap.terminal_dock.as_ref().unwrap()),
            None
        );
    }
}
