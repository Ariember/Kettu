//! Compact cell text storage and Unicode extended grapheme cluster helpers.

use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// Maximum UTF-8 byte length stored in a single terminal cell's grapheme cluster.
/// Accommodates standard Unicode emoji ZWJ, tag, skin-tone, and keycap sequences while bounding
/// memory against adversarial combining-mark floods.
pub(super) const MAX_CELL_BYTES: usize = 64;

/// Cell text representation: single Unicode scalars live inline with zero heap allocation;
/// multi-scalar grapheme clusters spill into a heap-allocated `Box<str>` bounded by
/// `MAX_CELL_BYTES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CellText {
    Inline(char),
    Cluster(Box<str>),
}

impl CellText {
    pub(super) const fn inline(ch: char) -> Self {
        Self::Inline(ch)
    }

    pub(super) fn is_blank_space(&self) -> bool {
        matches!(self, Self::Inline(' '))
    }

    pub(super) fn is_ascii(&self) -> bool {
        matches!(self, Self::Inline(ch) if ch.is_ascii())
    }

    pub(super) fn byte_len(&self) -> usize {
        match self {
            Self::Inline(ch) => ch.len_utf8(),
            Self::Cluster(s) => s.len(),
        }
    }

    pub(super) fn push_to(&self, out: &mut String) {
        match self {
            Self::Inline('\0') => {}
            Self::Inline(ch) => out.push(*ch),
            Self::Cluster(s) => out.push_str(s),
        }
    }

    /// Writes the current cell text followed by `ch` into `buf` and returns the combined `&str`
    /// when it fits within `MAX_CELL_BYTES`. Returns `None` if appending would exceed the cap.
    pub(super) fn candidate_with<'a>(
        &self,
        ch: char,
        buf: &'a mut [u8; MAX_CELL_BYTES],
    ) -> Option<&'a str> {
        let existing_len = self.byte_len();
        let next_len = ch.len_utf8();
        let total = existing_len.checked_add(next_len)?;
        if total > MAX_CELL_BYTES {
            return None;
        }
        match self {
            Self::Inline(base) => {
                let mut tmp = [0u8; 4];
                let bytes = base.encode_utf8(&mut tmp).as_bytes();
                buf[..bytes.len()].copy_from_slice(bytes);
            }
            Self::Cluster(s) => {
                buf[..s.len()].copy_from_slice(s.as_bytes());
            }
        }
        let mut tmp = [0u8; 4];
        let ch_bytes = ch.encode_utf8(&mut tmp).as_bytes();
        buf[existing_len..total].copy_from_slice(ch_bytes);
        std::str::from_utf8(&buf[..total]).ok()
    }

    /// Appends `ch` to this cell, upgrading `Inline` to `Cluster` on the first extension.
    /// Callers must verify capacity via `candidate_with` first.
    pub(super) fn push_char(&mut self, ch: char) {
        let mut s = match self {
            Self::Inline(base) => {
                let mut s = String::with_capacity(base.len_utf8() + ch.len_utf8());
                s.push(*base);
                s
            }
            Self::Cluster(existing) => {
                let mut s = String::with_capacity(existing.len() + ch.len_utf8());
                s.push_str(existing);
                s
            }
        };
        s.push(ch);
        *self = Self::Cluster(s.into_boxed_str());
    }
}

fn is_regional_indicator(ch: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&ch)
}

fn is_skin_tone_modifier(ch: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&ch)
}

fn is_vs16_emoji_base(ch: char) -> bool {
    matches!(
        ch,
        '\u{2300}'..='\u{23ff}'
            | '\u{2600}'..='\u{27bf}'
            | '\u{2b00}'..='\u{2bff}'
            | '\u{1f300}'..='\u{1faff}'
    )
}

fn is_emoji_keycap(cluster: &str) -> bool {
    let mut chars = cluster.chars();
    let Some(base) = chars.next() else {
        return false;
    };
    matches!(base, '0'..='9' | '#' | '*')
        && cluster.contains('\u{FE0F}')
        && cluster.contains('\u{20E3}')
}

/// Returns `true` when `candidate` forms exactly one UAX #29 extended grapheme cluster.
pub(super) fn is_single_grapheme(candidate: &str) -> bool {
    let mut iter = candidate.graphemes(true);
    iter.next().is_some() && iter.next().is_none()
}

/// Display width of a single Unicode scalar when starting a new terminal cell.
pub(super) fn scalar_width(ch: char) -> u8 {
    if ch.is_ascii() {
        return u8::from(matches!(ch, ' '..='~'));
    }
    if is_regional_indicator(ch) || is_skin_tone_modifier(ch) {
        return 2;
    }
    ch.width().unwrap_or(0).min(2) as u8
}

/// Display width of a validated single extended grapheme cluster.
/// Never shrinks below `prev_width` so combining marks or VS15 cannot leave orphaned wide gaps.
pub(super) fn grapheme_width(cluster: &str, prev_width: u8) -> u8 {
    let first = cluster.chars().next();
    if is_emoji_keycap(cluster)
        || cluster
            .chars()
            .any(|ch| is_regional_indicator(ch) || is_skin_tone_modifier(ch))
        || (cluster.contains('\u{FE0F}') && first.is_some_and(is_vs16_emoji_base))
    {
        return 2;
    }
    let width = cluster.width().min(2) as u8;
    width.max(prev_width)
}
