//! Streaming `rd/video` packet framing, validation, `H264_CONFIG` caching/replay,
//! and bounded queue backpressure with clean delta-drop-to-keyframe recovery.

use std::collections::VecDeque;

use super::protocol::{MAX_DISPLAY_INDEX, MAX_SAFE_INTEGER};

pub(super) const VIDEO_HEADER_BYTES: usize = 24;
pub(super) const VIDEO_PROTOCOL_VERSION: u8 = 1;
pub(super) const MAX_VIDEO_PAYLOAD_BYTES: usize = 4_194_304;
pub(super) const MAX_VIDEO_PACKET_BYTES: usize = VIDEO_HEADER_BYTES + MAX_VIDEO_PAYLOAD_BYTES;

pub(super) const FRAME_KIND_H264_CONFIG: u8 = 0x01;
pub(super) const FRAME_KIND_H264_KEY: u8 = 0x02;
pub(super) const FRAME_KIND_H264_DELTA: u8 = 0x03;
pub(super) const FRAME_KIND_JPEG: u8 = 0x10;

/// Strict outbound video queue caps matching `REMOTE_DESKTOP_SCTP_MAX_BUFFERED_BYTES`.
pub(super) const MAX_OUTBOUND_VIDEO_PACKETS: usize = 8;
pub(super) const MAX_OUTBOUND_VIDEO_BYTES: usize = 1_572_864;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameKind {
    Config,
    Key,
    Delta,
    Jpeg,
}

impl FrameKind {
    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            FRAME_KIND_H264_CONFIG => Some(Self::Config),
            FRAME_KIND_H264_KEY => Some(Self::Key),
            FRAME_KIND_H264_DELTA => Some(Self::Delta),
            FRAME_KIND_JPEG => Some(Self::Jpeg),
            _ => None,
        }
    }
}

struct CachedConfig {
    seq: u32,
    bytes: Vec<u8>,
}

/// Incremental validator, config cache, and bounded outbound queue for `rd/video`.
#[derive(Default)]
pub(super) struct VideoPipeline {
    pending: Vec<u8>,
    failed: bool,
    queue: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    cached_config: Option<CachedConfig>,
    needs_config_replay: bool,
    last_enqueued_was_config: bool,
    waiting_for_keyframe: bool,
}

/// Signal returned by `VideoPipeline::push_chunk` when backpressure requires a keyframe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VideoPushOutcome {
    pub(super) request_keyframe: bool,
}

impl VideoPipeline {
    pub(super) fn is_backpressured(&self) -> bool {
        self.queue.len() >= MAX_OUTBOUND_VIDEO_PACKETS
            || self.queued_bytes >= MAX_OUTBOUND_VIDEO_BYTES
    }

    pub(super) fn pop(&mut self) -> Option<Vec<u8>> {
        let packet = self.queue.pop_front()?;
        self.queued_bytes = self.queued_bytes.saturating_sub(packet.len());
        Some(packet)
    }

    pub(super) fn on_ack(&mut self, seq: u32) {
        if let Some(cfg) = &self.cached_config
            && seq >= cfg.seq
        {
            self.needs_config_replay = false;
        }
    }

    pub(super) fn on_pause(&mut self) {
        self.clear_queue();
        self.waiting_for_keyframe = true;
        if self.cached_config.is_some() {
            self.needs_config_replay = true;
        }
    }

    pub(super) fn on_resume(&mut self) {
        self.waiting_for_keyframe = true;
        if self.cached_config.is_some() {
            self.needs_config_replay = true;
        }
    }

    pub(super) fn on_video_attached(&mut self, paused: bool) {
        if !paused {
            self.enqueue_cached_config_if_present();
        }
    }

    pub(super) fn on_request_keyframe(&mut self, video_attached: bool, paused: bool) {
        self.waiting_for_keyframe = false;
        if self.cached_config.is_some() {
            self.needs_config_replay = true;
        }
        if video_attached && !paused {
            self.enqueue_cached_config_if_present();
        }
    }

    pub(super) fn push_chunk(
        &mut self,
        chunk: &[u8],
        paused: bool,
    ) -> Result<VideoPushOutcome, &'static str> {
        if self.failed {
            return Err("invalid_frame");
        }
        if chunk.is_empty() {
            return Ok(VideoPushOutcome::default());
        }
        // Cap reassembly buffer to one full maximum packet plus one extra chunk ceiling.
        if self.pending.len().saturating_add(chunk.len()) > MAX_VIDEO_PACKET_BYTES * 2 {
            self.failed = true;
            self.pending.clear();
            return Err("frame_too_large");
        }
        self.pending.extend_from_slice(chunk);

        let mut outcome = VideoPushOutcome::default();
        let mut offset = 0usize;

        while self.pending.len() - offset >= VIDEO_HEADER_BYTES {
            let hdr = &self.pending[offset..offset + VIDEO_HEADER_BYTES];
            if hdr[0] != VIDEO_PROTOCOL_VERSION {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            }
            let Some(kind) = FrameKind::from_byte(hdr[1]) else {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            };
            if hdr[2] > MAX_DISPLAY_INDEX {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            }
            let seq = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
            let timestamp_us = u64::from_be_bytes([
                hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
            ]);
            if timestamp_us > MAX_SAFE_INTEGER {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            }
            let payload_len = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]) as usize;
            if payload_len == 0 {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            }
            if payload_len > MAX_VIDEO_PAYLOAD_BYTES {
                self.failed = true;
                self.pending.clear();
                return Err("frame_too_large");
            }
            let total = VIDEO_HEADER_BYTES + payload_len;
            if self.pending.len() - offset < total {
                break;
            }
            let packet_bytes = self.pending[offset..offset + total].to_vec();
            offset += total;

            self.accept_packet(kind, seq, packet_bytes, paused, &mut outcome);
        }

        if offset > 0 {
            self.pending.drain(..offset);
        }
        Ok(outcome)
    }

    fn accept_packet(
        &mut self,
        kind: FrameKind,
        seq: u32,
        bytes: Vec<u8>,
        paused: bool,
        outcome: &mut VideoPushOutcome,
    ) {
        if kind == FrameKind::Config {
            self.cached_config = Some(CachedConfig {
                seq,
                bytes: bytes.clone(),
            });
            self.needs_config_replay = true;
            if paused {
                return;
            }
            if !self.has_room_for(bytes.len()) {
                self.drop_stale_for_keyframe();
            }
            self.push_queue(FrameKind::Config, bytes);
            return;
        }

        if paused {
            return;
        }

        match kind {
            FrameKind::Jpeg => {
                self.waiting_for_keyframe = false;
                // JPEG frames are self-contained; keep only the freshest frames under load.
                while !self.queue.is_empty() && !self.has_room_for(bytes.len()) {
                    let _ = self.pop();
                }
                self.push_queue(FrameKind::Jpeg, bytes);
            }
            FrameKind::Key => {
                let recovering = self.waiting_for_keyframe;
                self.waiting_for_keyframe = false;
                let replay_cfg_len = if self.needs_config_replay && !self.last_enqueued_was_config {
                    self.cached_config.as_ref().map_or(0, |c| c.bytes.len())
                } else {
                    0
                };
                let extra_packets = usize::from(replay_cfg_len > 0);
                if recovering
                    || (!self.queue.is_empty()
                        && (self.queue.len() + 1 + extra_packets > MAX_OUTBOUND_VIDEO_PACKETS
                            || self
                                .queued_bytes
                                .saturating_add(replay_cfg_len)
                                .saturating_add(bytes.len())
                                > MAX_OUTBOUND_VIDEO_BYTES))
                {
                    self.drop_stale_for_keyframe();
                }
                if replay_cfg_len > 0 {
                    self.enqueue_cached_config_if_present();
                }
                self.push_queue(FrameKind::Key, bytes);
            }
            FrameKind::Delta => {
                if self.waiting_for_keyframe {
                    return;
                }
                if !self.has_room_for(bytes.len()) {
                    self.waiting_for_keyframe = true;
                    if self.cached_config.is_some() {
                        self.needs_config_replay = true;
                    }
                    outcome.request_keyframe = true;
                    return;
                }
                self.push_queue(FrameKind::Delta, bytes);
            }
            FrameKind::Config => unreachable!(),
        }
    }

    fn enqueue_cached_config_if_present(&mut self) {
        let Some(cfg) = &self.cached_config else {
            return;
        };
        if self.last_enqueued_was_config {
            return;
        }
        let bytes = cfg.bytes.clone();
        if !self.has_room_for(bytes.len()) {
            self.drop_stale_for_keyframe();
        }
        self.push_queue(FrameKind::Config, bytes);
    }

    fn has_room_for(&self, packet_len: usize) -> bool {
        if self.queue.is_empty() {
            return true;
        }
        self.queue.len() < MAX_OUTBOUND_VIDEO_PACKETS
            && self.queued_bytes.saturating_add(packet_len) <= MAX_OUTBOUND_VIDEO_BYTES
    }

    fn push_queue(&mut self, kind: FrameKind, bytes: Vec<u8>) {
        self.queued_bytes = self.queued_bytes.saturating_add(bytes.len());
        self.last_enqueued_was_config = kind == FrameKind::Config;
        self.queue.push_back(bytes);
    }

    fn drop_stale_for_keyframe(&mut self) {
        self.clear_queue();
    }

    fn clear_queue(&mut self) {
        self.queue.clear();
        self.queued_bytes = 0;
        self.last_enqueued_was_config = false;
    }
}
