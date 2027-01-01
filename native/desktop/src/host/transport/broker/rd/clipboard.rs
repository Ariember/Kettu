//! Clipboard text lives solely on the viewer worker. Each focus interval has
//! a separate assembler, so a late chunk cannot complete a previous transfer.
use super::*;

#[cfg(windows)]
mod windows;

const MAX_UNITS: usize = 1_000_000;
const PART_UNITS: usize = 10_000;
const MAX_PARTS: usize = MAX_UNITS.div_ceil(PART_UNITS - 1);

pub(super) fn enabled(raw: &Value) -> bool {
    // DEFAULT_REMOTE_DESKTOP_SETTINGS.shareClipboard is true.
    cfg!(windows)
        && raw
            .pointer("/remoteDesktop/shareClipboard")
            .is_none_or(|value| value == true)
}

pub(super) fn read(current: impl Fn() -> bool) -> ResultOf<Option<String>> {
    #[cfg(windows)]
    return windows::read(current);
    #[cfg(not(windows))]
    {
        let _ = current;
        Err("private")
    }
}

pub(super) fn write(text: &str, current: impl Fn() -> bool) -> ResultOf<()> {
    #[cfg(windows)]
    return windows::write(text, current);
    #[cfg(not(windows))]
    {
        let _ = (text, current);
        Err("blocked")
    }
}

pub(super) fn split(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (offset, c) in text.char_indices() {
        if units + c.len_utf16() > PART_UNITS {
            parts.push(&text[start..offset]);
            start = offset;
            units = 0;
        }
        units += c.len_utf16();
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

#[derive(Default)]
pub(super) struct Transfer {
    pub(super) next_id: u32,
    incoming: Option<Incoming>,
}

struct Incoming {
    epoch: u64,
    id: u64,
    next: usize,
    parts: usize,
    units: usize,
    text: String,
}

impl Transfer {
    pub(super) fn receive(&mut self, epoch: u64, msg: &Value) -> Option<String> {
        let id = msg["id"].as_u64().filter(|n| *n < (1 << 53) - 1)?;
        let parts = usize::try_from(msg["parts"].as_u64()?)
            .ok()
            .filter(|n| (1..=MAX_PARTS).contains(n))?;
        let part = usize::try_from(msg["part"].as_u64()?)
            .ok()
            .filter(|n| *n < parts)?;
        let text = msg["text"]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains('\0'))?;
        let units = text.encode_utf16().count();
        if units > PART_UNITS || msg["paste"] == true {
            return None;
        }
        if part == 0 {
            self.incoming = Some(Incoming {
                epoch,
                id,
                next: 0,
                parts,
                units: 0,
                text: String::new(),
            });
        }
        let incoming = self.incoming.as_mut()?;
        if incoming.epoch != epoch
            || incoming.id != id
            || incoming.next != part
            || incoming.parts != parts
            || incoming.units + units > MAX_UNITS
        {
            self.incoming = None;
            return None;
        }
        incoming.next += 1;
        incoming.units += units;
        incoming.text.push_str(text);
        if incoming.next == parts {
            self.incoming.take().map(|part| part.text)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_never_cuts_surrogate_pairs_or_overflows_the_control_frame() {
        let text = format!("{}\u{1f600}{}", "a".repeat(9999), "\u{1}".repeat(9998));
        let parts = split(&text);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts.concat(), text);
        for (part, piece) in parts.iter().enumerate() {
            let packet =
                json!({"type":"clipboard","id":1,"part":part,"parts":2,"text":piece,"paste":true});
            assert!(wire::encode(&packet).is_ok());
        }
    }

    #[test]
    fn receiving_requires_a_single_focus_interval_and_ordered_parts() {
        let mut transfer = Transfer::default();
        let first = json!({"id":1,"part":0,"parts":2,"text":"a"});
        let last = json!({"id":1,"part":1,"parts":2,"text":"b"});
        assert_eq!(transfer.receive(1, &first), None);
        assert_eq!(transfer.receive(2, &last), None);
        assert_eq!(transfer.receive(2, &first), None);
        assert_eq!(transfer.receive(2, &last).as_deref(), Some("ab"));
        assert_eq!(transfer.receive(2, &last), None);
        assert_eq!(
            transfer.receive(
                2,
                &json!({"id":2,"part":0,"parts":1,"text":"bad", "paste":true})
            ),
            None
        );
    }
}
