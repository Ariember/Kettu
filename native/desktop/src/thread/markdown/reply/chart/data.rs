use crate::reply_cards::ReplyCard;

/// Read a card option by key.
pub(super) fn opt<'a>(card: &'a ReplyCard, key: &str) -> &'a str {
    card.option(key)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChartKind {
    Bar,
    Column,
    Line,
    Area,
    Stacked,
    Share,
    Scatter,
}

impl ChartKind {
    pub(super) fn from_card(card: &ReplyCard) -> Self {
        match opt(card, "kind").trim().to_ascii_lowercase().as_str() {
            "column" => Self::Column,
            "line" => Self::Line,
            "area" => Self::Area,
            "stacked" => Self::Stacked,
            "share" | "pie" | "donut" => Self::Share,
            "scatter" => Self::Scatter,
            _ => Self::Bar,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ParsedNumber {
    pub value: f64,
    pub unit: String,
}

#[derive(Clone, Debug)]
pub(super) struct ChartSeries {
    pub name: String,
    pub values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChartMark {
    pub index: usize,
    pub label: String,
    pub note: String,
}

#[derive(Clone, Debug)]
pub(super) struct ChartData {
    pub row_names: Vec<String>,
    pub series: Vec<ChartSeries>,
    pub unit: String,
    pub base_series: Option<usize>,
    pub focus_row: Option<usize>,
    pub focus_series: Option<usize>,
    pub mark: Option<ChartMark>,
    pub goal: Option<f64>,
    pub explicit_min: Option<f64>,
    pub explicit_max: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChangeTone {
    Neutral,
    Ok,
    Warn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub text: String,
    pub tone: ChangeTone,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CubicSeg {
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub p1: (f32, f32),
}

#[derive(Clone, Debug)]
pub(super) struct ScatterPoint {
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub size: Option<f64>,
    pub series_idx: usize,
    pub row_idx: usize,
}

#[derive(Clone, Debug)]
pub(super) struct ScatterData {
    pub x_label: String,
    pub y_label: String,
    pub x_unit: String,
    pub y_unit: String,
    pub series_names: Vec<String>,
    pub points: Vec<ScatterPoint>,
    pub size_label: Option<String>,
    pub focus_row: Option<usize>,
    pub goal: Option<f64>,
}

fn clean_label(raw: &str) -> String {
    raw.replace('`', "").trim().to_owned()
}

fn strip_cell_decorations(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        let next = if let Some(inner) = s.strip_prefix("**").and_then(|v| v.strip_suffix("**")) {
            inner.trim()
        } else if let Some(inner) = s.strip_prefix("__").and_then(|v| v.strip_suffix("__")) {
            inner.trim()
        } else if let Some(inner) = s.strip_prefix('`').and_then(|v| v.strip_suffix('`')) {
            inner.trim()
        } else if let Some(inner) = s.strip_prefix('*').and_then(|v| v.strip_suffix('*')) {
            inner.trim()
        } else {
            break;
        };
        if next.len() == s.len() {
            break;
        }
        s = next;
    }
    s
}

fn currency_prefix(s: &str) -> Option<(&'static str, &str)> {
    for sym in [
        "US$", "HK$", "NT$", "CN¥", "$", "€", "£", "¥", "￥", "₹", "₩",
    ] {
        if let Some(rest) = s.strip_prefix(sym) {
            return Some((sym, rest));
        }
    }
    None
}

fn is_missing_sentinel(lower: &str) -> bool {
    matches!(
        lower,
        "" | "-"
            | "--"
            | "–"
            | "—"
            | "n/a"
            | "na"
            | "null"
            | "none"
            | "nil"
            | "nan"
            | "inf"
            | "+inf"
            | "-inf"
            | "infinity"
            | "-infinity"
            | "?"
            | "无"
            | "暂无"
            | "缺失"
    )
}

fn parse_sign(s: &str) -> (Option<f64>, &str) {
    if let Some(rest) = s.strip_prefix('-') {
        (Some(-1.0), rest)
    } else if let Some(rest) = s.strip_prefix('\u{2212}') {
        (Some(-1.0), rest)
    } else if let Some(rest) = s.strip_prefix('\u{2013}') {
        (Some(-1.0), rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (Some(1.0), rest)
    } else {
        (None, s)
    }
}

/// Parse a scalar number and optional unit from a table cell.
/// Rejects missing sentinels, non-finite values, dates, times, versions, and ranges.
pub(super) fn parse_cell_number(raw: &str) -> Option<ParsedNumber> {
    let trimmed = strip_cell_decorations(raw);
    let lower = trimmed.to_ascii_lowercase();
    if is_missing_sentinel(&lower) {
        return None;
    }

    let s = trimmed
        .trim_start_matches(['~', '≈', '≃', '∼'])
        .trim_start();
    let (mut sign, mut rest) = parse_sign(s);
    rest = rest.trim_start();

    let mut prefix_unit = "";
    if let Some((sym, after_sym)) = currency_prefix(rest) {
        prefix_unit = sym;
        rest = after_sym.trim_start();
        if sign.is_none() {
            let (after_sign, after_rest) = parse_sign(rest);
            if after_sign.is_some() {
                sign = after_sign;
                rest = after_rest.trim_start();
            }
        }
    }

    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    // Scan integer and fractional digits with optional grouping separators.
    let mut i = 0usize;
    let mut digits = 0usize;
    let mut saw_dot = false;
    let mut num_buf = String::with_capacity(24);
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            num_buf.push(b as char);
            digits += 1;
            i += 1;
        } else if (b == b',' || b == b'_') && digits > 0 && !saw_dot {
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 1;
            } else {
                break;
            }
        } else if b == b'.' && !saw_dot {
            // Reject range operators like `10..50`.
            if i + 1 < bytes.len() && bytes[i + 1] == b'.' {
                return None;
            }
            saw_dot = true;
            num_buf.push('.');
            i += 1;
        } else {
            break;
        }
    }

    if digits == 0 {
        return None;
    }

    // Optional scientific exponent (`1.5e-3`, `2E6`).
    let saved_i = i;
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < bytes.len() && matches!(bytes[j], b'+' | b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            num_buf.push_str(&rest[i..j]);
            i = j;
        } else {
            i = saved_i;
        }
    }

    let tail = &rest[i..];
    let had_space = tail.starts_with(char::is_whitespace);
    let tail_trimmed = tail.trim();

    // Reject dates (`2025-01-15`), ranges (`10-20`), times (`09:30`), versions (`1.2.3`), ratios (`3/5`).
    if let Some(first) = tail_trimmed.chars().next() {
        let next_digit = tail_trimmed
            .chars()
            .nth(1)
            .is_some_and(|c| c.is_ascii_digit());
        if first == ':'
            || (matches!(first, '-' | '\u{2013}' | '\u{2212}' | '.' | '/') && next_digit)
        {
            return None;
        }
    }

    let mut value: f64 = num_buf.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    if sign == Some(-1.0) {
        value = -value;
    }

    let mut suffix_unit = String::new();
    if !tail_trimmed.is_empty() {
        let (scale, rem) = parse_magnitude_suffix(tail_trimmed, had_space);
        value *= scale;
        if !value.is_finite() {
            return None;
        }
        if !rem.is_empty() {
            // Reject multi-word prose sentences masquerading as numeric cells.
            if rem.len() > 20
                || rem.split_whitespace().count() > 2
                || rem.chars().any(|c| c.is_ascii_digit())
            {
                return None;
            }
            suffix_unit = rem.to_owned();
        }
    }

    let unit = if !prefix_unit.is_empty() {
        prefix_unit.to_owned()
    } else {
        suffix_unit
    };

    Some(ParsedNumber { value, unit })
}

fn parse_magnitude_suffix(tail: &str, had_space: bool) -> (f64, &str) {
    if let Some(rem) = tail.strip_prefix('万') {
        return (1e4, rem.trim());
    }
    if let Some(rem) = tail.strip_prefix('亿') {
        return (1e8, rem.trim());
    }
    if tail.eq_ignore_ascii_case("k") {
        return (1e3, "");
    }
    if tail == "M" {
        return (1e6, "");
    }
    if !had_space && tail == "B" {
        return (1e9, "");
    }
    if !had_space && tail == "T" {
        return (1e12, "");
    }
    (1.0, tail)
}

pub(super) fn is_prefix_currency(unit: &str) -> bool {
    matches!(
        unit.trim(),
        "$" | "€" | "£" | "¥" | "￥" | "₹" | "₩" | "US$" | "HK$" | "NT$" | "CN¥"
    )
}

fn is_tight_suffix(unit: &str) -> bool {
    let u = unit.trim();
    if u.is_empty() {
        return true;
    }
    if matches!(u, "%" | "°" | "°C" | "°F" | "x" | "×") {
        return true;
    }
    u.chars().next().is_some_and(|c| !c.is_ascii())
}

pub(super) fn with_unit(num: &str, unit: &str) -> String {
    let u = unit.trim();
    if u.is_empty() || num == "—" {
        return num.to_owned();
    }
    if is_prefix_currency(u) {
        if let Some(pos) = num.strip_prefix('\u{2212}') {
            return format!("\u{2212}{u}{pos}");
        }
        return format!("{u}{num}");
    }
    if is_tight_suffix(u) {
        format!("{num}{u}")
    } else {
        format!("{num} {u}")
    }
}

fn add_thousands(int_part: &str) -> String {
    let bytes = int_part.as_bytes();
    if bytes.len() <= 3 {
        return int_part.to_owned();
    }
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn trim_decimal(raw: String) -> String {
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Format a number cleanly with typographic minus and adaptive precision.
pub(super) fn format_number(value: f64, compact_thousands: bool) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let clean = if value.abs() < 1e-12 { 0.0 } else { value };
    let neg = clean < 0.0;
    let abs = clean.abs();
    let sign = if neg { "\u{2212}" } else { "" };

    let body = if abs >= 1e12 {
        format!("{}T", trim_decimal(format!("{:.2}", abs / 1e12)))
    } else if abs >= 1e9 {
        format!("{}B", trim_decimal(format!("{:.2}", abs / 1e9)))
    } else if abs >= 1e6 {
        format!("{}M", trim_decimal(format!("{:.2}", abs / 1e6)))
    } else if compact_thousands && abs >= 1e4 {
        format!("{}K", trim_decimal(format!("{:.1}", abs / 1e3)))
    } else if abs >= 1000.0 {
        let formatted = trim_decimal(format!("{abs:.1}"));
        if let Some((int_p, frac_p)) = formatted.split_once('.') {
            format!("{}.{frac_p}", add_thousands(int_p))
        } else {
            add_thousands(&formatted)
        }
    } else if abs >= 1.0 || abs == 0.0 {
        trim_decimal(format!("{abs:.2}"))
    } else if abs >= 1e-4 {
        trim_decimal(format!("{abs:.4}"))
    } else {
        format!("{abs:.1e}")
    };

    format!("{sign}{body}")
}

pub(super) fn is_less_is_better(unit: &str) -> bool {
    let lower = unit.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    matches!(
        lower.as_str(),
        "ms" | "us"
            | "μs"
            | "ns"
            | "s"
            | "sec"
            | "secs"
            | "min"
            | "mins"
            | "h"
            | "hr"
            | "hrs"
            | "b"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "kib"
            | "mib"
            | "gib"
            | "$"
            | "€"
            | "£"
            | "¥"
            | "￥"
            | "usd"
            | "cny"
            | "eur"
    ) || [
        "latency", "time", "cost", "price", "error", "err", "fail", "size", "mem", "ram", "耗时",
        "延迟", "错误", "费用", "成本", "内存", "体积",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

pub(super) fn change_of(from: f64, to: f64, unit: &str) -> Option<Change> {
    if !from.is_finite() || !to.is_finite() || from.abs() < 1e-12 {
        return None;
    }
    let pct = ((to - from) / from.abs()) * 100.0;
    if !pct.is_finite() {
        return None;
    }
    let rounded = pct.round() as i64;
    let text = if rounded == 0 {
        "0%".to_owned()
    } else if rounded > 0 {
        format!("+{rounded}%")
    } else {
        format!("\u{2212}{}%", rounded.unsigned_abs())
    };
    let tone = if pct.abs() < 2.5 || !is_less_is_better(unit) {
        ChangeTone::Neutral
    } else if pct < 0.0 {
        ChangeTone::Ok
    } else {
        ChangeTone::Warn
    };
    Some(Change { text, tone })
}

fn header_unit(header: &str) -> Option<String> {
    let trimmed = header.trim();
    let (open, close) = if trimmed.ends_with(')') {
        ('(', ')')
    } else if trimmed.ends_with('）') {
        ('（', '）')
    } else {
        return None;
    };
    let start = trimmed.rfind(open)?;
    let inner = trimmed[start + open.len_utf8()..trimmed.len() - close.len_utf8()].trim();
    if inner.is_empty() || inner.len() > 14 {
        return None;
    }
    Some(inner.to_owned())
}

fn strip_header_unit(header: &str) -> String {
    let trimmed = clean_label(header);
    for (open, close) in [('(', ')'), ('（', '）')] {
        if trimmed.ends_with(close)
            && let Some(start) = trimmed.rfind(open)
        {
            let before = trimmed[..start].trim();
            if !before.is_empty() {
                return before.to_owned();
            }
        }
    }
    trimmed
}

fn extract_parenthetical_note(label: &str) -> Option<(String, String)> {
    let trimmed = label.trim();
    let (open, close) = if trimmed.ends_with(')') {
        ('(', ')')
    } else if trimmed.ends_with('）') {
        ('（', '）')
    } else {
        return None;
    };
    let start = trimmed.rfind(open)?;
    let base = trimmed[..start].trim();
    let note = trimmed[start + open.len_utf8()..trimmed.len() - close.len_utf8()].trim();
    if base.is_empty() || note.is_empty() {
        return None;
    }
    // Skip short unit-like or plain-year parentheticals such as `(ms)` or `(2025)`.
    if note.chars().all(|c| c.is_ascii_digit()) || note.len() <= 2 {
        return None;
    }
    Some((base.to_owned(), note.to_owned()))
}

fn parse_mark(raw_mark: &str, names: &[String]) -> Option<ChartMark> {
    let mark = raw_mark.trim();
    if mark.is_empty() {
        return None;
    }
    if let Some((at, note)) = mark.split_once('\t') {
        let idx = names.iter().position(|n| n == at.trim())?;
        return Some(ChartMark {
            index: idx,
            label: names[idx].clone(),
            note: note.trim().to_owned(),
        });
    }
    // Match the longest row name first so multi-word labels like "Dec 18" win.
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by(|&a, &b| names[b].len().cmp(&names[a].len()));
    for idx in order {
        let name = &names[idx];
        if name.is_empty() {
            continue;
        }
        if let Some(rest) = mark.strip_prefix(name.as_str()) {
            let note = rest
                .trim_start_matches(|c: char| {
                    c.is_whitespace() || matches!(c, ':' | '：' | ',' | '，' | '-' | '–' | '—')
                })
                .trim()
                .to_owned();
            return Some(ChartMark {
                index: idx,
                label: name.clone(),
                note,
            });
        }
    }
    None
}

impl ChartData {
    pub(super) fn extract(card: &ReplyCard, kind: ChartKind) -> Self {
        let mut row_names: Vec<String> = (0..card.rows.len())
            .map(|r| clean_label(card.cell(r, 0)))
            .collect();

        // Check for a single inline parenthetical mark on time/category series when `mark:` is unset.
        let mut mark = parse_mark(opt(card, "mark"), &row_names);
        if mark.is_none()
            && matches!(kind, ChartKind::Line | ChartKind::Area | ChartKind::Column)
            && row_names.len() >= 3
        {
            let candidates: Vec<(usize, String, String)> = row_names
                .iter()
                .enumerate()
                .filter_map(|(i, name)| {
                    extract_parenthetical_note(name).map(|(clean, note)| (i, clean, note))
                })
                .collect();
            if candidates.len() == 1 {
                let (idx, clean, note) = candidates.into_iter().next().unwrap();
                row_names[idx] = clean.clone();
                mark = Some(ChartMark {
                    index: idx,
                    label: clean,
                    note,
                });
            }
        }

        let max_cols = card
            .head
            .len()
            .max(card.rows.iter().map(Vec::len).max().unwrap_or(0));

        let mut series = Vec::new();
        let mut inferred_unit: Option<String> = None;
        let mut mixed_units = false;

        for c in 1..max_cols {
            let raw_name = card.head.get(c).map(String::as_str).unwrap_or("");
            let name = {
                let cleaned = clean_label(raw_name);
                if cleaned.is_empty() {
                    format!("S{c}")
                } else {
                    cleaned
                }
            };
            let mut values = Vec::with_capacity(card.rows.len());
            let mut has_finite = false;
            for r in 0..card.rows.len() {
                if let Some(parsed) = parse_cell_number(card.cell(r, c)) {
                    has_finite = true;
                    if !parsed.unit.is_empty() {
                        match &inferred_unit {
                            None => inferred_unit = Some(parsed.unit),
                            Some(prev) if prev != &parsed.unit => mixed_units = true,
                            _ => {}
                        }
                    }
                    values.push(Some(parsed.value));
                } else {
                    values.push(None);
                }
            }
            if has_finite || card.rows.is_empty() {
                series.push(ChartSeries { name, values });
            }
        }

        let explicit_unit = opt(card, "unit").trim();
        let unit = if !explicit_unit.is_empty() {
            explicit_unit.to_owned()
        } else if !mixed_units {
            inferred_unit.unwrap_or_default()
        } else {
            String::new()
        };

        let base_key = opt(card, "base").trim();
        let base_series = if base_key.is_empty() {
            None
        } else {
            series
                .iter()
                .position(|s| s.name.eq_ignore_ascii_case(base_key))
        };

        let focus_key = opt(card, "focus").trim();
        let mut focus_row = if !focus_key.is_empty() {
            row_names
                .iter()
                .position(|n| n == focus_key || n.eq_ignore_ascii_case(focus_key))
        } else {
            None
        };
        let focus_series = if focus_row.is_none() && !focus_key.is_empty() {
            series
                .iter()
                .position(|s| s.name == focus_key || s.name.eq_ignore_ascii_case(focus_key))
        } else {
            None
        };

        if focus_row.is_none() && focus_key.is_empty() {
            let title = opt(card, "title");
            if !title.is_empty() {
                let matched: Vec<usize> = row_names
                    .iter()
                    .enumerate()
                    .filter(|(_, name)| name.chars().count() > 1 && title.contains(name.as_str()))
                    .map(|(i, _)| i)
                    .collect();
                if matched.len() == 1 {
                    focus_row = Some(matched[0]);
                }
            }
        }

        let goal = [opt(card, "goal"), opt(card, "target")]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .and_then(parse_cell_number)
            .map(|p| p.value);
        let explicit_min = parse_cell_number(opt(card, "min")).map(|p| p.value);
        let explicit_max = parse_cell_number(opt(card, "max")).map(|p| p.value);

        Self {
            row_names,
            series,
            unit,
            base_series,
            focus_row,
            focus_series,
            mark,
            goal,
            explicit_min,
            explicit_max,
        }
    }

    pub(super) fn row_count(&self) -> usize {
        self.row_names.len()
    }

    pub(super) fn has_any_finite(&self) -> bool {
        self.series
            .iter()
            .any(|s| s.values.iter().any(Option::is_some))
    }

    pub(super) fn primary_series_index(&self) -> usize {
        if let Some(fs) = self.focus_series {
            return fs;
        }
        if let Some(base) = self.base_series
            && self.series.len() >= 2
        {
            return (0..self.series.len()).find(|&i| i != base).unwrap_or(0);
        }
        0
    }

    pub(super) fn sorted_order(&self, card: &ReplyCard) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.row_count()).collect();
        let mode = opt(card, "sort").trim().to_ascii_lowercase();
        if mode != "asc" && mode != "desc" {
            return order;
        }
        let s_idx = self.primary_series_index();
        let Some(series) = self.series.get(s_idx) else {
            return order;
        };
        order.sort_by(|&a, &b| {
            let va = series.values.get(a).copied().flatten();
            let vb = series.values.get(b).copied().flatten();
            match (va, vb) {
                (Some(x), Some(y)) => {
                    if mode == "desc" {
                        y.total_cmp(&x)
                    } else {
                        x.total_cmp(&y)
                    }
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.cmp(&b),
            }
        });
        order
    }

    pub(super) fn format_val(&self, v: f64) -> String {
        with_unit(&format_number(v, false), &self.unit)
    }

    pub(super) fn format_opt(&self, v: Option<f64>) -> String {
        match v {
            Some(val) => self.format_val(val),
            None => "—".to_owned(),
        }
    }

    pub(super) fn format_tick(&self, v: f64) -> String {
        let compact = format_number(v, true);
        if is_prefix_currency(&self.unit) || self.unit.trim() == "%" {
            with_unit(&compact, &self.unit)
        } else {
            compact
        }
    }
}

impl ScatterData {
    pub(super) fn extract(card: &ReplyCard) -> Option<Self> {
        let max_cols = card
            .head
            .len()
            .max(card.rows.iter().map(Vec::len).max().unwrap_or(0));
        if card.rows.is_empty() || max_cols < 2 {
            return None;
        }

        let col_stats = |col: usize| -> (usize, usize, Option<String>) {
            let mut non_empty = 0usize;
            let mut numeric = 0usize;
            let mut unit: Option<String> = None;
            let mut mixed = false;
            for r in 0..card.rows.len() {
                let raw = card.cell(r, col).trim();
                if raw.is_empty() {
                    continue;
                }
                non_empty += 1;
                if let Some(p) = parse_cell_number(raw) {
                    numeric += 1;
                    if !p.unit.is_empty() {
                        match &unit {
                            None => unit = Some(p.unit),
                            Some(prev) if prev != &p.unit => mixed = true,
                            _ => {}
                        }
                    }
                }
            }
            (non_empty, numeric, if mixed { None } else { unit })
        };

        let (c0_non_empty, c0_num, c0_unit) = col_stats(0);
        let (_, c1_num, c1_unit) = col_stats(1);
        let (_, c2_num, c2_unit) = if max_cols >= 3 {
            col_stats(2)
        } else {
            (0, 0, None)
        };

        let c0_is_numeric = c0_non_empty > 0 && c0_num * 2 >= c0_non_empty;
        // Format B (`| X | Y |` or `| X | Series A | Series B |`) when col 0 is numeric
        // and either there are only 2 columns or cols 1 & 2 share compatible units.
        let col0_is_x = c0_is_numeric
            && (max_cols == 2
                || (c1_num > 0
                    && (c2_num == 0
                        || c1_unit.is_none()
                        || c2_unit.is_none()
                        || c1_unit == c2_unit)));

        let fallback_unit = opt(card, "unit").trim().to_owned();
        let focus_key = opt(card, "focus").trim();
        let goal = [opt(card, "goal"), opt(card, "target")]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .and_then(parse_cell_number)
            .map(|p| p.value);

        if col0_is_x {
            let raw_x_head = card.head.first().map(String::as_str).unwrap_or("X");
            let x_label = strip_header_unit(raw_x_head);
            let x_unit = header_unit(raw_x_head).or(c0_unit).unwrap_or_default();

            let mut series_cols = Vec::new();
            let mut series_names = Vec::new();
            let mut y_unit_cand: Option<String> = None;
            let mut y_mixed = false;
            for c in 1..max_cols {
                let (_, num, u) = col_stats(c);
                if num == 0 {
                    continue;
                }
                let raw_h = card.head.get(c).map(String::as_str).unwrap_or("");
                let name = if raw_h.trim().is_empty() {
                    format!("Y{c}")
                } else {
                    strip_header_unit(raw_h)
                };
                if let Some(hu) = header_unit(raw_h).or(u) {
                    match &y_unit_cand {
                        None => y_unit_cand = Some(hu),
                        Some(prev) if prev != &hu => y_mixed = true,
                        _ => {}
                    }
                }
                series_cols.push(c);
                series_names.push(name);
            }
            if series_cols.is_empty() {
                return None;
            }
            let y_label = if series_names.len() == 1 {
                series_names[0].clone()
            } else {
                String::new()
            };
            let y_unit = if !fallback_unit.is_empty() {
                fallback_unit
            } else if !y_mixed {
                y_unit_cand.unwrap_or_default()
            } else {
                String::new()
            };

            let mut points = Vec::new();
            for r in 0..card.rows.len() {
                let Some(px) = parse_cell_number(card.cell(r, 0)) else {
                    continue;
                };
                for (s_idx, &col) in series_cols.iter().enumerate() {
                    if let Some(py) = parse_cell_number(card.cell(r, col)) {
                        points.push(ScatterPoint {
                            label: clean_label(card.cell(r, 0)),
                            x: px.value,
                            y: py.value,
                            size: None,
                            series_idx: s_idx,
                            row_idx: r,
                        });
                    }
                }
            }
            if points.is_empty() {
                return None;
            }
            return Some(Self {
                x_label,
                y_label,
                x_unit,
                y_unit,
                series_names,
                points,
                size_label: None,
                focus_row: None,
                goal,
            });
        }

        // Format A: col 0 = label, col 1 = X, col 2 = Y, optional extra cols = Group / Size.
        if max_cols < 3 || c1_num == 0 || c2_num == 0 {
            return None;
        }
        let raw_x_head = card.head.get(1).map(String::as_str).unwrap_or("X");
        let raw_y_head = card.head.get(2).map(String::as_str).unwrap_or("Y");
        let x_label = strip_header_unit(raw_x_head);
        let y_label = strip_header_unit(raw_y_head);
        let x_unit = header_unit(raw_x_head).or(c1_unit).unwrap_or_default();
        let y_unit = header_unit(raw_y_head).or(c2_unit).unwrap_or(fallback_unit);

        let mut group_col: Option<usize> = None;
        let mut size_col: Option<usize> = None;
        for c in 3..max_cols {
            let (non_empty, num, _) = col_stats(c);
            if non_empty == 0 {
                continue;
            }
            if num * 2 >= non_empty && size_col.is_none() {
                size_col = Some(c);
            } else if num * 2 < non_empty && group_col.is_none() {
                group_col = Some(c);
            }
        }

        let mut series_names: Vec<String> = Vec::new();
        if group_col.is_none() {
            series_names.push(y_label.clone());
        }

        let mut points = Vec::new();
        let mut focus_row = None;
        for r in 0..card.rows.len() {
            let Some(px) = parse_cell_number(card.cell(r, 1)) else {
                continue;
            };
            let Some(py) = parse_cell_number(card.cell(r, 2)) else {
                continue;
            };
            let label = clean_label(card.cell(r, 0));
            if !focus_key.is_empty()
                && (label == focus_key || label.eq_ignore_ascii_case(focus_key))
            {
                focus_row = Some(r);
            }
            let series_idx = if let Some(gc) = group_col {
                let g = clean_label(card.cell(r, gc));
                let g_name = if g.is_empty() { "—".to_owned() } else { g };
                if let Some(pos) = series_names.iter().position(|n| n == &g_name) {
                    pos
                } else {
                    series_names.push(g_name);
                    series_names.len() - 1
                }
            } else {
                0
            };
            let size = size_col
                .and_then(|sc| parse_cell_number(card.cell(r, sc)))
                .map(|p| p.value.abs())
                .filter(|&v| v.is_finite() && v > 0.0);
            points.push(ScatterPoint {
                label,
                x: px.value,
                y: py.value,
                size,
                series_idx,
                row_idx: r,
            });
        }

        if points.is_empty() {
            return None;
        }

        if focus_row.is_none() && focus_key.is_empty() {
            let title = opt(card, "title");
            if !title.is_empty() {
                let matched: Vec<usize> = points
                    .iter()
                    .filter(|p| p.label.chars().count() > 1 && title.contains(p.label.as_str()))
                    .map(|p| p.row_idx)
                    .collect();
                if matched.len() == 1 {
                    focus_row = Some(matched[0]);
                }
            }
        }

        let size_label = size_col.map(|sc| {
            let h = card.head.get(sc).map(String::as_str).unwrap_or("");
            strip_header_unit(h)
        });

        Some(Self {
            x_label,
            y_label,
            x_unit,
            y_unit,
            series_names,
            points,
            size_label,
            focus_row,
            goal,
        })
    }
}

/// Round axis tick values covering `[low, high]`, optionally anchored at zero.
pub(super) fn nice_ticks(
    mut low: f64,
    mut high: f64,
    target_count: usize,
    anchor_zero: bool,
) -> Vec<f64> {
    if !low.is_finite() || !high.is_finite() {
        return vec![0.0, 0.5, 1.0];
    }
    if low > high {
        std::mem::swap(&mut low, &mut high);
    }
    if anchor_zero {
        low = low.min(0.0);
        high = high.max(0.0);
    }
    if (high - low).abs() < 1e-12 {
        if low.abs() < 1e-12 {
            return vec![0.0, 0.5, 1.0];
        }
        let pad = (low.abs() * 0.2).max(1.0);
        if anchor_zero {
            if low > 0.0 {
                low = 0.0;
                high += pad;
            } else {
                low -= pad;
                high = 0.0;
            }
        } else {
            low -= pad;
            high += pad;
        }
    }

    let count = target_count.clamp(2, 8) as f64;
    let span = high - low;
    let raw_step = span / count;
    let power = 10f64.powf(raw_step.log10().floor());
    let steps = [1.0, 2.0, 2.5, 5.0, 10.0];
    let mult = steps
        .iter()
        .copied()
        .find(|&k| span / (k * power) <= count + 0.2)
        .unwrap_or(10.0);
    let step = (mult * power).max(1e-12);

    let mut from = (low / step).floor() * step;
    let mut to = ((high / step) - 1e-9).ceil() * step;
    if anchor_zero {
        if low >= 0.0 {
            from = 0.0;
        }
        if high <= 0.0 {
            to = 0.0;
        }
    }

    let mut marks = Vec::new();
    let mut i = 0usize;
    while i < 20 {
        let v = from + step * (i as f64);
        let clean = if v.abs() < step * 1e-9 { 0.0 } else { v };
        marks.push(clean);
        if clean >= to - step * 1e-6 {
            break;
        }
        i += 1;
    }
    if marks.len() < 2 {
        marks = vec![from, to.max(from + step)];
    }
    marks
}

/// Split a series into contiguous runs of finite `(row_index, value)` points so gaps break lines cleanly.
pub(super) fn finite_runs(values: &[Option<f64>]) -> Vec<Vec<(usize, f64)>> {
    let mut runs = Vec::new();
    let mut current = Vec::new();
    for (idx, &val) in values.iter().enumerate() {
        if let Some(v) = val.filter(|v| v.is_finite()) {
            current.push((idx, v));
        } else if !current.is_empty() {
            runs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

/// Fritsch-Carlson monotone cubic Hermite segments matching upstream `series.ts` `curve()`.
pub(super) fn monotone_cubic_segments(pts: &[(f32, f32)]) -> Vec<CubicSeg> {
    let n = pts.len();
    if n < 2 {
        return Vec::new();
    }
    if n == 2 {
        let (x0, y0) = pts[0];
        let (x1, y1) = pts[1];
        let dx = x1 - x0;
        let dy = y1 - y0;
        return vec![CubicSeg {
            c1: (x0 + dx / 3.0, y0 + dy / 3.0),
            c2: (x1 - dx / 3.0, y1 - dy / 3.0),
            p1: (x1, y1),
        }];
    }

    let mut dx = vec![0.0_f32; n - 1];
    let mut slope = vec![0.0_f32; n - 1];
    for i in 0..n - 1 {
        let d = pts[i + 1].0 - pts[i].0;
        dx[i] = d;
        slope[i] = if d.abs() > 1e-4 {
            (pts[i + 1].1 - pts[i].1) / d
        } else {
            0.0
        };
    }

    let mut tangent = vec![0.0_f32; n];
    tangent[0] = slope[0];
    tangent[n - 1] = slope[n - 2];
    for i in 1..n - 1 {
        let before = slope[i - 1];
        let after = slope[i];
        if before * after <= 0.0 || before.abs() < 1e-6 || after.abs() < 1e-6 {
            tangent[i] = 0.0;
        } else {
            let a = dx[i - 1];
            let b = dx[i];
            let denom = (2.0 * b + a) / before + (b + 2.0 * a) / after;
            tangent[i] = if denom.abs() > 1e-6 {
                (3.0 * (a + b)) / denom
            } else {
                0.0
            };
        }
    }

    let mut segs = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        let third = dx[i] / 3.0;
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        segs.push(CubicSeg {
            c1: (x0 + third, y0 + tangent[i] * third),
            c2: (x1 - third, y1 - tangent[i + 1] * third),
            p1: (x1, y1),
        });
    }
    segs
}

/// Decide whether X-axis label `idx` should be rendered without crowding neighbours.
pub(super) fn x_label_visible(
    idx: usize,
    len: usize,
    max_labels: usize,
    pinned: Option<usize>,
) -> bool {
    if len <= 1 || len <= max_labels {
        return true;
    }
    let last = len - 1;
    if pinned == Some(idx) {
        return true;
    }
    let stride = len.div_ceil(max_labels.max(2)).max(1);
    if let Some(pin) = pinned
        && idx != pin
        && idx.abs_diff(pin) < stride.div_ceil(2)
    {
        return false;
    }
    if idx == last {
        return true;
    }
    idx.is_multiple_of(stride) && (last - idx) >= stride.div_ceil(2)
}
