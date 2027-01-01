//! scrcpy v5.1 binary video/control wire protocol (Apache-2.0), H.264 Annex B to
//! AVCC (`avcC`) converter, and length+tag stdio framing + HID key maps for iOS helpers.
//! Adapted from https://github.com/Genymobile/scrcpy/blob/v5.1/doc/develop.md

use super::protocol::{KeyPhase, TouchPhase, WireDeviceButton};
use super::*;

pub(super) const SCRCPY_VERSION: &str = "5.1";
pub(super) const SCRCPY_CODEC_H264: u32 = 0x6832_3634;
pub(super) const SCRCPY_MAX_TEXT_BYTES: usize = 300;
const DEVICE_NAME_BYTES: usize = 64;
const HEADER_BYTES: usize = 12;
const FLAG_SESSION: u8 = 0x80;
const FLAG_CONFIG: u8 = 0x40;
const FLAG_KEY: u8 = 0x20;
const MAX_PACKET_BYTES: usize = 32 * 1024 * 1024;

const TYPE_INJECT_KEYCODE: u8 = 0;
const TYPE_INJECT_TEXT: u8 = 1;
const TYPE_INJECT_TOUCH: u8 = 2;
const TYPE_INJECT_SCROLL: u8 = 3;
const TYPE_BACK_OR_SCREEN_ON: u8 = 4;
const TYPE_SET_CLIPBOARD: u8 = 9;
const TYPE_ROTATE_DEVICE: u8 = 11;
const TYPE_RESET_VIDEO: u8 = 17;

pub(super) const FRAME_TAG_DESCRIPTION: u8 = 0x01;
pub(super) const FRAME_TAG_KEYFRAME: u8 = 0x02;
pub(super) const FRAME_TAG_DELTA: u8 = 0x03;
pub(super) const FRAME_TAG_SEED: u8 = 0x04;
pub(super) const FRAME_TAG_TOUCH: u8 = 0x03;
pub(super) const FRAME_TAG_BUTTON: u8 = 0x04;
pub(super) const FRAME_TAG_KEY: u8 = 0x06;
pub(super) const FRAME_TAG_REQUEST_KEYFRAME: u8 = 0x08;
pub(super) const FRAME_TAG_SCREEN: u8 = 0x10;
pub(super) const FRAME_TAG_STATUS: u8 = 0x11;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ScrcpyVideoEvent {
    Meta(String),
    Codec(u32),
    Disabled {
        error: bool,
    },
    Session {
        width: u32,
        height: u32,
    },
    Packet {
        config: bool,
        key: bool,
        data: Vec<u8>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReaderStage {
    Dummy,
    Meta,
    Codec,
    Packets,
}

pub(super) struct ScrcpyVideoReader {
    buffer: Vec<u8>,
    stage: ReaderStage,
}

impl ScrcpyVideoReader {
    pub(super) fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(64 * 1024),
            stage: ReaderStage::Dummy,
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) -> ResultOf<Vec<ScrcpyVideoEvent>> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut offset = 0usize;
        loop {
            let available = self.buffer.len() - offset;
            match self.stage {
                ReaderStage::Dummy => {
                    if available < 1 {
                        break;
                    }
                    offset += 1;
                    self.stage = ReaderStage::Meta;
                }
                ReaderStage::Meta => {
                    if available < DEVICE_NAME_BYTES {
                        break;
                    }
                    let raw = &self.buffer[offset..offset + DEVICE_NAME_BYTES];
                    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                    let name = String::from_utf8_lossy(&raw[..end]).into_owned();
                    events.push(ScrcpyVideoEvent::Meta(name));
                    offset += DEVICE_NAME_BYTES;
                    self.stage = ReaderStage::Codec;
                }
                ReaderStage::Codec => {
                    if available < 4 {
                        break;
                    }
                    let codec = u32::from_be_bytes([
                        self.buffer[offset],
                        self.buffer[offset + 1],
                        self.buffer[offset + 2],
                        self.buffer[offset + 3],
                    ]);
                    offset += 4;
                    if codec == 0 || codec == 1 {
                        events.push(ScrcpyVideoEvent::Disabled { error: codec == 1 });
                        self.buffer.clear();
                        return Ok(events);
                    }
                    events.push(ScrcpyVideoEvent::Codec(codec));
                    self.stage = ReaderStage::Packets;
                }
                ReaderStage::Packets => {
                    if available < HEADER_BYTES {
                        break;
                    }
                    let first = self.buffer[offset];
                    let read_u32 = |rel: usize| {
                        u32::from_be_bytes([
                            self.buffer[offset + rel],
                            self.buffer[offset + rel + 1],
                            self.buffer[offset + rel + 2],
                            self.buffer[offset + rel + 3],
                        ])
                    };
                    if first & FLAG_SESSION != 0 {
                        events.push(ScrcpyVideoEvent::Session {
                            width: read_u32(4),
                            height: read_u32(8),
                        });
                        offset += HEADER_BYTES;
                        continue;
                    }
                    let size = read_u32(8) as usize;
                    if size > MAX_PACKET_BYTES {
                        return Err("invalid_result");
                    }
                    if available < HEADER_BYTES + size {
                        break;
                    }
                    events.push(ScrcpyVideoEvent::Packet {
                        config: first & FLAG_CONFIG != 0,
                        key: first & FLAG_KEY != 0,
                        data: self.buffer[offset + HEADER_BYTES..offset + HEADER_BYTES + size]
                            .to_vec(),
                    });
                    offset += HEADER_BYTES + size;
                }
            }
        }
        if offset > 0 {
            self.buffer.drain(..offset);
        }
        Ok(events)
    }
}

const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const NAL_AUD: u8 = 9;
const NAL_IDR: u8 = 5;

pub(super) fn split_nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, 3));
                i += 3;
                continue;
            } else if data[i + 2] == 0 && i + 3 < data.len() && data[i + 3] == 1 {
                starts.push((i, 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut units = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let begin = starts[idx].0 + starts[idx].1;
        let end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            data.len()
        };
        if end > begin {
            units.push(&data[begin..end]);
        }
    }
    units
}

pub(super) fn avc_codec_string(sps: &[u8]) -> String {
    if sps.len() < 4 {
        return "avc1.42e01e".to_owned();
    }
    format!("avc1.{:02x}{:02x}{:02x}", sps[1], sps[2], sps[3])
}

pub(super) fn avc_decoder_config(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(11 + sps.len() + pps.len());
    out.push(1);
    out.push(sps.get(1).copied().unwrap_or(0));
    out.push(sps.get(2).copied().unwrap_or(0));
    out.push(sps.get(3).copied().unwrap_or(0));
    out.push(0xff); // 4-byte NAL length prefix
    out.push(0xe1); // 1 SPS
    out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    out.extend_from_slice(sps);
    out.push(1); // 1 PPS
    out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    out.extend_from_slice(pps);
    out
}

pub(super) struct AvccDescription {
    pub(super) config: Vec<u8>,
    pub(super) codec: String,
}

pub(super) struct AvccUnit {
    pub(super) description: Option<AvccDescription>,
    pub(super) data: Vec<u8>,
    pub(super) key: bool,
}

#[derive(Default)]
pub(super) struct AnnexBToAvcc {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    announced: Option<Vec<u8>>,
}

impl AnnexBToAvcc {
    pub(super) fn reset(&mut self) {
        self.sps = None;
        self.pps = None;
        self.announced = None;
    }

    pub(super) fn push(&mut self, packet: &[u8]) -> AvccUnit {
        let mut kept: Vec<&[u8]> = Vec::new();
        let mut key = false;
        for unit in split_nal_units(packet) {
            let nal_type = unit[0] & 0x1f;
            match nal_type {
                NAL_SPS => self.sps = Some(unit.to_vec()),
                NAL_PPS => self.pps = Some(unit.to_vec()),
                NAL_AUD => {}
                _ => {
                    if nal_type == NAL_IDR {
                        key = true;
                    }
                    kept.push(unit);
                }
            }
        }
        let description = match (&self.sps, &self.pps) {
            (Some(sps), Some(pps)) => {
                let config = avc_decoder_config(sps, pps);
                if self.announced.as_deref() != Some(config.as_slice()) {
                    self.announced = Some(config.clone());
                    Some(AvccDescription {
                        codec: avc_codec_string(sps),
                        config,
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        let total: usize = kept.iter().map(|u| 4 + u.len()).sum();
        let mut data = Vec::with_capacity(total);
        for unit in kept {
            data.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            data.extend_from_slice(unit);
        }
        AvccUnit {
            description,
            data,
            key,
        }
    }
}

pub(super) fn keycode_for_web_code(code: &str) -> Option<u32> {
    Some(match code {
        "Enter" | "NumpadEnter" => 66,
        "Backspace" => 67,
        "Delete" => 112,
        "Tab" => 61,
        "Escape" => 4,
        "ArrowUp" => 19,
        "ArrowDown" => 20,
        "ArrowLeft" => 21,
        "ArrowRight" => 22,
        "Home" => 122,
        "End" => 123,
        "PageUp" => 92,
        "PageDown" => 93,
        "Space" => 62,
        _ => return None,
    })
}

pub(super) fn keycode_for_button(button: WireDeviceButton) -> Option<u32> {
    Some(match button {
        WireDeviceButton::Home => 3,
        WireDeviceButton::Back => 4,
        WireDeviceButton::Recents => 187,
        WireDeviceButton::Lock => 26,
        WireDeviceButton::VolumeUp => 24,
        WireDeviceButton::VolumeDown => 25,
        WireDeviceButton::Rotate => return None,
    })
}

pub(super) fn keycode_message(phase: KeyPhase, keycode: u32) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[0] = TYPE_INJECT_KEYCODE;
    out[1] = if phase == KeyPhase::Down { 0 } else { 1 };
    out[2..6].copy_from_slice(&keycode.to_be_bytes());
    out
}

pub(super) fn text_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if current.len() + ch.len_utf8() > max_bytes && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

pub(super) fn text_message(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(5 + bytes.len());
    out.push(TYPE_INJECT_TEXT);
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

pub(super) fn touch_message(
    phase: TouchPhase,
    pointer_id: u64,
    x: f64,
    y: f64,
    width: u32,
    height: u32,
) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0] = TYPE_INJECT_TOUCH;
    out[1] = match phase {
        TouchPhase::Begin => 0,
        TouchPhase::End => 1,
        TouchPhase::Move => 2,
    };
    out[2..10].copy_from_slice(&pointer_id.to_be_bytes());
    let px = (x * f64::from(width)).round() as i32;
    let py = (y * f64::from(height)).round() as i32;
    out[10..14].copy_from_slice(&px.to_be_bytes());
    out[14..18].copy_from_slice(&py.to_be_bytes());
    out[18..20].copy_from_slice(&(width as u16).to_be_bytes());
    out[20..22].copy_from_slice(&(height as u16).to_be_bytes());
    let pressure: u16 = if phase == TouchPhase::End { 0 } else { 0xffff };
    out[22..24].copy_from_slice(&pressure.to_be_bytes());
    out
}

pub(super) fn scroll_message(
    x: f64,
    y: f64,
    width: u32,
    height: u32,
    dx: f64,
    dy: f64,
) -> [u8; 21] {
    let mut out = [0u8; 21];
    out[0] = TYPE_INJECT_SCROLL;
    let px = (x * f64::from(width)).round() as i32;
    let py = (y * f64::from(height)).round() as i32;
    out[1..5].copy_from_slice(&px.to_be_bytes());
    out[5..9].copy_from_slice(&py.to_be_bytes());
    out[9..11].copy_from_slice(&(width as u16).to_be_bytes());
    out[11..13].copy_from_slice(&(height as u16).to_be_bytes());
    let fixed = |delta: f64| -> i16 {
        let notches = (-delta / 40.0).clamp(-16.0, 16.0);
        let normalized = (notches / 16.0).clamp(-1.0, 1.0);
        if normalized >= 1.0 {
            0x7fff
        } else {
            (normalized * 32768.0).round() as i16
        }
    };
    out[13..15].copy_from_slice(&fixed(dx).to_be_bytes());
    out[15..17].copy_from_slice(&fixed(dy).to_be_bytes());
    out
}

pub(super) fn back_message(phase: KeyPhase) -> [u8; 2] {
    [
        TYPE_BACK_OR_SCREEN_ON,
        if phase == KeyPhase::Down { 0 } else { 1 },
    ]
}

pub(super) fn clipboard_message(sequence: u64, text: &str, paste: bool) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(14 + bytes.len());
    out.push(TYPE_SET_CLIPBOARD);
    out.extend_from_slice(&sequence.to_be_bytes());
    out.push(u8::from(paste));
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

pub(super) fn rotate_message() -> [u8; 1] {
    [TYPE_ROTATE_DEVICE]
}

pub(super) fn reset_video_message() -> [u8; 1] {
    [TYPE_RESET_VIDEO]
}

/// Length+tag stdio framing used by `kettu-ios-device` and `kettu-ios-usb-capture`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TaggedFrame {
    pub(super) tag: u8,
    pub(super) payload: Vec<u8>,
}

pub(super) struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    pub(super) fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(64 * 1024),
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) -> ResultOf<Vec<TaggedFrame>> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut offset = 0usize;
        while self.buffer.len() - offset >= 4 {
            let size = u32::from_be_bytes([
                self.buffer[offset],
                self.buffer[offset + 1],
                self.buffer[offset + 2],
                self.buffer[offset + 3],
            ]) as usize;
            if size > MAX_PACKET_BYTES {
                return Err("invalid_result");
            }
            if self.buffer.len() - offset - 4 < size {
                break;
            }
            if size >= 1 {
                frames.push(TaggedFrame {
                    tag: self.buffer[offset + 4],
                    payload: self.buffer[offset + 5..offset + 4 + size].to_vec(),
                });
            }
            offset += 4 + size;
        }
        if offset > 0 {
            self.buffer.drain(..offset);
        }
        Ok(frames)
    }
}

pub(super) fn encode_json_frame(tag: u8, value: &Value) -> Vec<u8> {
    let payload = value.to_string();
    let bytes = payload.as_bytes();
    let mut out = Vec::with_capacity(5 + bytes.len());
    out.extend_from_slice(&((bytes.len() + 1) as u32).to_be_bytes());
    out.push(tag);
    out.extend_from_slice(bytes);
    out
}

pub(super) fn hid_usage(code: &str) -> Option<u8> {
    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
        && letter.as_bytes()[0].is_ascii_uppercase()
    {
        return Some(0x04 + (letter.as_bytes()[0] - b'A'));
    }
    if let Some(digit) = code.strip_prefix("Digit")
        && digit.len() == 1
    {
        let b = digit.as_bytes()[0];
        if (b'1'..=b'9').contains(&b) {
            return Some(0x1e + (b - b'1'));
        }
        if b == b'0' {
            return Some(0x27);
        }
    }
    Some(match code {
        "Enter" | "NumpadEnter" => 0x28,
        "Escape" => 0x29,
        "Backspace" => 0x2a,
        "Tab" => 0x2b,
        "Space" => 0x2c,
        "Minus" => 0x2d,
        "Equal" => 0x2e,
        "BracketLeft" => 0x2f,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "Home" => 0x4a,
        "PageUp" => 0x4b,
        "Delete" => 0x4c,
        "End" => 0x4d,
        "PageDown" => 0x4e,
        "ArrowRight" => 0x4f,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        _ => return None,
    })
}

pub(super) fn ascii_key(ch: char) -> Option<(u8, bool)> {
    match ch {
        'a'..='z' => Some((0x04 + (ch as u8 - b'a'), false)),
        'A'..='Z' => Some((0x04 + (ch as u8 - b'A'), true)),
        '1'..='9' => Some((0x1e + (ch as u8 - b'1'), false)),
        '0' => Some((0x27, false)),
        ' ' => Some((0x2c, false)),
        '\n' => Some((0x28, false)),
        '\t' => Some((0x2b, false)),
        '-' => Some((0x2d, false)),
        '=' => Some((0x2e, false)),
        '[' => Some((0x2f, false)),
        ']' => Some((0x30, false)),
        '\\' => Some((0x31, false)),
        ';' => Some((0x33, false)),
        '\'' => Some((0x34, false)),
        '`' => Some((0x35, false)),
        ',' => Some((0x36, false)),
        '.' => Some((0x37, false)),
        '/' => Some((0x38, false)),
        '!' => Some((0x1e, true)),
        '@' => Some((0x1f, true)),
        '#' => Some((0x20, true)),
        '$' => Some((0x21, true)),
        '%' => Some((0x22, true)),
        '^' => Some((0x23, true)),
        '&' => Some((0x24, true)),
        '*' => Some((0x25, true)),
        '(' => Some((0x26, true)),
        ')' => Some((0x27, true)),
        '_' => Some((0x2d, true)),
        '+' => Some((0x2e, true)),
        '{' => Some((0x2f, true)),
        '}' => Some((0x30, true)),
        '|' => Some((0x31, true)),
        ':' => Some((0x33, true)),
        '"' => Some((0x34, true)),
        '~' => Some((0x35, true)),
        '<' => Some((0x36, true)),
        '>' => Some((0x37, true)),
        '?' => Some((0x38, true)),
        _ => None,
    }
}
