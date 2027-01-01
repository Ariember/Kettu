//! Civil time, IANA/system time zone resolution via `jiff`, 5-field cron matching,
//! and shared schedule evaluation matching `src/shared/schedule.ts`,
//! `src/shared/routines.ts`, and `src/shared/session-reminders.ts`.

use std::cell::OnceCell;

use jiff::Timestamp;
use jiff::civil::DateTime as JiffDateTime;
use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use super::storage::{check_allowed_keys, json_finite_i64, utf16_len};

pub(crate) const MINUTE_MS: i64 = 60_000;
pub(crate) const HOUR_MS: i64 = 60 * MINUTE_MS;
pub(crate) const DAY_MS: i64 = 24 * HOUR_MS;
pub(crate) const SCHEDULE_HORIZON_MS: i64 = 5 * 366 * DAY_MS;
pub(crate) const EVERY_MIN_MINUTES: i64 = 5;
pub(crate) const EVERY_MAX_MINUTES: i64 = 720;
const MIN_GAP_MINUTES: u8 = 5;
const TIME_ZONE_MAX_CHARS: usize = 100;

const ONCE_SCHEDULE_KEYS: &[&str] = &["kind", "at", "timeZone"];
const EVERY_SCHEDULE_KEYS: &[&str] = &["kind", "minutes", "from"];
const WEEKLY_SCHEDULE_KEYS: &[&str] = &["kind", "days", "time", "timeZone"];
const CRON_SCHEDULE_KEYS: &[&str] = &["kind", "expression", "timeZone"];

pub(crate) struct TzResolver {
    kind: TzResolverKind,
}

enum TzResolverKind {
    Local(OnceCell<TimeZone>),
    #[cfg(test)]
    Zone(TimeZone),
    #[cfg(test)]
    Custom(fn(i64) -> Result<i32, ()>),
}

impl TzResolver {
    /// Creates a lazy host-local timezone resolver. The first lookup within a
    /// top-level call flushes jiff's system timezone cache and queries the OS
    /// timezone once, so OS timezone changes are observed immediately without
    /// repeating syscalls inside calendar loops.
    pub(crate) fn local() -> Self {
        Self {
            kind: TzResolverKind::Local(OnceCell::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn utc() -> Self {
        Self {
            kind: TzResolverKind::Zone(TimeZone::UTC),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_iana(name: &str) -> Self {
        Self {
            kind: TzResolverKind::Zone(TimeZone::get(name).expect("valid test IANA time zone")),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_zone(tz: TimeZone) -> Self {
        Self {
            kind: TzResolverKind::Zone(tz),
        }
    }

    #[cfg(test)]
    pub(crate) fn custom(f: fn(i64) -> Result<i32, ()>) -> Self {
        Self {
            kind: TzResolverKind::Custom(f),
        }
    }

    // Only schedules that actually consulted local civil time need a zone watch.
    pub(crate) fn resolved_zone(&self) -> Option<TimeZone> {
        match &self.kind {
            TzResolverKind::Local(cell) => cell.get().cloned(),
            #[cfg(test)]
            TzResolverKind::Zone(zone) => Some(zone.clone()),
            #[cfg(test)]
            TzResolverKind::Custom(_) => None,
        }
    }

    fn resolve_jiff_zone(&self) -> Result<Option<&TimeZone>, &'static str> {
        match &self.kind {
            TzResolverKind::Local(cell) => {
                if let Some(tz) = cell.get() {
                    return Ok(Some(tz));
                }
                jiff::tz::reset_system_time_zone_cache();
                let tz = TimeZone::try_system().map_err(|_| "request_failed")?;
                let _ = cell.set(tz);
                Ok(cell.get())
            }
            #[cfg(test)]
            TzResolverKind::Zone(tz) => Ok(Some(tz)),
            #[cfg(test)]
            TzResolverKind::Custom(_) => Ok(None),
        }
    }

    pub(crate) fn offset_secs_at(&self, utc_ms: i64) -> Result<i32, &'static str> {
        if let Some(tz) = self.resolve_jiff_zone()? {
            let ts = Timestamp::from_millisecond(utc_ms).map_err(|_| "request_failed")?;
            return Ok(tz.to_offset(ts).seconds());
        }
        #[cfg(test)]
        if let TzResolverKind::Custom(f) = &self.kind {
            return f(utc_ms).map_err(|_| "request_failed");
        }
        Err("request_failed")
    }

    /// Returns the real IANA identifier of the host local timezone (matching
    /// JS `Intl.DateTimeFormat().resolvedOptions().timeZone`), or fails closed
    /// instead of faking a fixed offset or `UTC`.
    pub(crate) fn host_iana_name(&self) -> Result<String, &'static str> {
        let Some(tz) = self.resolve_jiff_zone()? else {
            return Err("request_failed");
        };
        let Some(name) = tz.iana_name() else {
            return Err("request_failed");
        };
        if !is_valid_iana_name_for_js(name) {
            return Err("request_failed");
        }
        Ok(name.to_owned())
    }
}

pub(crate) enum ScheduleTz<'a> {
    Zone(TimeZone),
    Fixed(i32),
    Local(&'a TzResolver),
}

impl<'a> ScheduleTz<'a> {
    fn is_utc(&self) -> bool {
        matches!(self, Self::Zone(tz) if *tz == TimeZone::UTC) || matches!(self, Self::Fixed(0))
    }

    fn offset_secs_at(&self, utc_ms: i64) -> Result<i32, &'static str> {
        match self {
            Self::Zone(tz) => {
                let ts = Timestamp::from_millisecond(utc_ms).map_err(|_| "request_failed")?;
                Ok(tz.to_offset(ts).seconds())
            }
            Self::Fixed(secs) => Ok(*secs),
            Self::Local(tz) => tz.offset_secs_at(utc_ms),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ResolvedTimeZone {
    Iana(TimeZone),
    Fixed(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DstShift {
    Gap,
    Overlap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledOccurrence {
    pub at: i64,
    pub shift: Option<DstShift>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrences {
    pub first: ScheduledOccurrence,
    pub last: ScheduledOccurrence,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CivilTime {
    pub(crate) year: i32,
    pub(crate) month: u8,
    pub(crate) day: u8,
    pub(crate) hour: u8,
    pub(crate) minute: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedSchedule {
    Once {
        at: String,
        time_zone: Option<String>,
    },
    Every {
        minutes: i64,
        from: i64,
    },
    Weekly {
        days: Vec<u8>,
        time: String,
        time_zone: Option<String>,
    },
    Cron {
        expression: String,
        time_zone: Option<String>,
    },
}

fn is_valid_iana_name_for_js(name: &str) -> bool {
    !name.eq_ignore_ascii_case("factory") && !name.eq_ignore_ascii_case("etc/unknown")
}

/// Parses ECMA-402 numeric offset timezone identifiers (`+/-HH`, `+/-HHMM`,
/// `+/-HH:MM`, `+/-HHMMSS`, `+/-HH:MM:SS`) into signed seconds east of UTC.
fn parse_numeric_offset_secs(name: &str) -> Option<i32> {
    let b = name.as_bytes();
    if b.len() < 3 || !name.is_ascii() || !matches!(b[0], b'+' | b'-') {
        return None;
    }
    let sign: i32 = if b[0] == b'-' { -1 } else { 1 };
    let rest = &name[1..];
    let (h_str, m_str, s_str) = if rest.contains(':') {
        let mut parts = rest.split(':');
        let h = parts.next()?;
        let m = parts.next()?;
        let s = parts.next();
        if parts.next().is_some() {
            return None;
        }
        (h, Some(m), s)
    } else {
        match rest.len() {
            2 => (rest, None, None),
            4 => (&rest[0..2], Some(&rest[2..4]), None),
            6 => (&rest[0..2], Some(&rest[2..4]), Some(&rest[4..6])),
            _ => return None,
        }
    };
    let parse_two = |s: &str, max: u8| -> Option<i32> {
        if s.len() != 2 || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let v = s.parse::<u8>().ok()?;
        (v <= max).then_some(i32::from(v))
    };
    let h = parse_two(h_str, 23)?;
    let m = match m_str {
        Some(ms) => parse_two(ms, 59)?,
        None => 0,
    };
    let s = match s_str {
        Some(ss) => parse_two(ss, 59)?,
        None => 0,
    };
    Some(sign * (h * 3_600 + m * 60 + s))
}

/// Resolves an explicit `schedule.timeZone` string against jiff's bundled IANA
/// database or ECMA-402 numeric offsets, matching JS `src/shared/routines.ts::isTimeZone`.
pub(crate) fn lookup_time_zone(name: &str) -> Result<ResolvedTimeZone, ()> {
    if name.is_empty()
        || utf16_len(name) > TIME_ZONE_MAX_CHARS
        || name.trim() != name
        || name.chars().any(char::is_control)
    {
        return Err(());
    }
    if let Some(secs) = parse_numeric_offset_secs(name) {
        return Ok(ResolvedTimeZone::Fixed(secs));
    }
    if !is_valid_iana_name_for_js(name) {
        return Err(());
    }
    let Ok(tz) = TimeZone::get(name) else {
        return Err(());
    };
    let Some(canonical) = tz.iana_name() else {
        return Err(());
    };
    if !is_valid_iana_name_for_js(canonical) {
        return Err(());
    }
    Ok(ResolvedTimeZone::Iana(tz))
}

#[test]
fn rejects_non_ascii_offsets_before_slicing() {
    for offset in ["+1界", "-1界12", "+２:３０"] {
        assert!(parse_numeric_offset_secs(offset).is_none());
    }
}

#[cfg(test)]
pub(crate) fn lookup_iana_time_zone(name: &str) -> Result<TimeZone, ()> {
    match lookup_time_zone(name)? {
        ResolvedTimeZone::Iana(tz) => Ok(tz),
        ResolvedTimeZone::Fixed(_) => Err(()),
    }
}

pub(crate) fn resolve_schedule_tz<'a>(
    time_zone: Option<&str>,
    tz: &'a TzResolver,
    invalid_err: &'static str,
) -> Result<ScheduleTz<'a>, &'static str> {
    match time_zone {
        None => Ok(ScheduleTz::Local(tz)),
        Some(name) => match lookup_time_zone(name) {
            Ok(ResolvedTimeZone::Iana(zone)) => Ok(ScheduleTz::Zone(zone)),
            Ok(ResolvedTimeZone::Fixed(secs)) => Ok(ScheduleTz::Fixed(secs)),
            Err(()) => Err(invalid_err),
        },
    }
}

pub(crate) fn detect_host_time_zone(tz: &TzResolver) -> Result<String, &'static str> {
    tz.host_iana_name()
}

// ---------------------------------------------------------------------------
// Shared schedule JSON parsing (aligned with `src/shared/routines.ts`)
// ---------------------------------------------------------------------------

fn parse_optional_time_zone_with(
    v: Option<&Value>,
    invalid_err: &'static str,
) -> Result<Option<String>, &'static str> {
    let Some(val) = v else {
        return Ok(None);
    };
    let s = val.as_str().ok_or(invalid_err)?;
    lookup_time_zone(s).map_err(|_| invalid_err)?;
    Ok(Some(s.to_owned()))
}

/// Parses an API request `schedule` object (strict wire validation for create/update).
pub(crate) fn parse_request_schedule(v: &Value) -> Result<ParsedSchedule, &'static str> {
    parse_schedule_value(v, "invalid_request", true)
}

/// Parses a persisted `trigger.schedule` object from `state/routines.json`.
/// Any corrupt or invalid schedule/timeZone fails closed with `Err("request_failed")`.
pub(crate) fn parse_stored_schedule(v: &Value) -> Result<ParsedSchedule, &'static str> {
    parse_schedule_value(v, "request_failed", false)
}

fn parse_schedule_value(
    v: &Value,
    invalid_err: &'static str,
    strict_keys: bool,
) -> Result<ParsedSchedule, &'static str> {
    let obj = v.as_object().ok_or(invalid_err)?;
    let kind = obj.get("kind").and_then(Value::as_str).ok_or(invalid_err)?;
    match kind {
        "once" => {
            if strict_keys {
                check_allowed_keys(obj, ONCE_SCHEDULE_KEYS)?;
            }
            let at = obj.get("at").and_then(Value::as_str).ok_or(invalid_err)?;
            if parse_once_civil(at).is_none() {
                return Err(invalid_err);
            }
            let time_zone = parse_optional_time_zone_with(obj.get("timeZone"), invalid_err)?;
            Ok(ParsedSchedule::Once {
                at: at.to_owned(),
                time_zone,
            })
        }
        "every" => {
            if strict_keys {
                check_allowed_keys(obj, EVERY_SCHEDULE_KEYS)?;
            } else if obj.contains_key("timeZone") {
                // JS `isSchedule` rejects `every` schedules that carry `timeZone`.
                return Err(invalid_err);
            }
            let minutes = obj
                .get("minutes")
                .and_then(Value::as_i64)
                .ok_or(invalid_err)?;
            if !(EVERY_MIN_MINUTES..=EVERY_MAX_MINUTES).contains(&minutes) {
                return Err(invalid_err);
            }
            let from = json_finite_i64(obj.get("from"))
                .filter(|&t| t >= 0)
                .ok_or(invalid_err)?;
            Ok(ParsedSchedule::Every { minutes, from })
        }
        "weekly" => {
            if strict_keys {
                check_allowed_keys(obj, WEEKLY_SCHEDULE_KEYS)?;
            }
            let days_arr = obj
                .get("days")
                .and_then(Value::as_array)
                .ok_or(invalid_err)?;
            if days_arr.is_empty() || days_arr.len() > 7 {
                return Err(invalid_err);
            }
            let mut mask = 0u8;
            let mut days = Vec::with_capacity(days_arr.len());
            for d in days_arr {
                let day = d.as_i64().ok_or(invalid_err)?;
                if !(0..=6).contains(&day) {
                    return Err(invalid_err);
                }
                let bit = 1u8 << (day as u8);
                if (mask & bit) != 0 {
                    return Err(invalid_err);
                }
                mask |= bit;
                days.push(day as u8);
            }
            if strict_keys {
                days.sort_unstable();
            }
            let time = obj.get("time").and_then(Value::as_str).ok_or(invalid_err)?;
            if parse_clock_hm(time).is_none() {
                return Err(invalid_err);
            }
            let time_zone = parse_optional_time_zone_with(obj.get("timeZone"), invalid_err)?;
            Ok(ParsedSchedule::Weekly {
                days,
                time: time.to_owned(),
                time_zone,
            })
        }
        "cron" => {
            if strict_keys {
                check_allowed_keys(obj, CRON_SCHEDULE_KEYS)?;
            }
            let expr = obj
                .get("expression")
                .and_then(Value::as_str)
                .ok_or(invalid_err)?;
            let trimmed = expr.trim();
            if trimmed.is_empty() || utf16_len(expr) > 200 {
                return Err(invalid_err);
            }
            let time_zone = parse_optional_time_zone_with(obj.get("timeZone"), invalid_err)?;
            Ok(ParsedSchedule::Cron {
                expression: if strict_keys {
                    trimmed.to_owned()
                } else {
                    expr.to_owned()
                },
                time_zone,
            })
        }
        _ => Err(invalid_err),
    }
}

pub(crate) fn schedule_to_value(schedule: &ParsedSchedule) -> Value {
    let mut obj = Map::new();
    match schedule {
        ParsedSchedule::Once { at, time_zone } => {
            obj.insert("kind".into(), Value::String("once".into()));
            obj.insert("at".into(), Value::String(at.clone()));
            if let Some(tz) = time_zone {
                obj.insert("timeZone".into(), Value::String(tz.clone()));
            }
        }
        ParsedSchedule::Every { minutes, from } => {
            obj.insert("kind".into(), Value::String("every".into()));
            obj.insert("minutes".into(), Value::from(*minutes));
            obj.insert("from".into(), Value::from(*from));
        }
        ParsedSchedule::Weekly {
            days,
            time,
            time_zone,
        } => {
            obj.insert("kind".into(), Value::String("weekly".into()));
            obj.insert(
                "days".into(),
                Value::Array(days.iter().map(|&d| Value::from(d)).collect()),
            );
            obj.insert("time".into(), Value::String(time.clone()));
            if let Some(tz) = time_zone {
                obj.insert("timeZone".into(), Value::String(tz.clone()));
            }
        }
        ParsedSchedule::Cron {
            expression,
            time_zone,
        } => {
            obj.insert("kind".into(), Value::String("cron".into()));
            obj.insert("expression".into(), Value::String(expression.clone()));
            if let Some(tz) = time_zone {
                obj.insert("timeZone".into(), Value::String(tz.clone()));
            }
        }
    }
    Value::Object(obj)
}

// ---------------------------------------------------------------------------
// Civil calendar arithmetic & DST resolution
// ---------------------------------------------------------------------------

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's civil-to-days algorithm).
pub(crate) fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of `days_from_civil`: returns `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u8, d as u8)
}

/// Weekday matching JavaScript / schedule.ts: 0 = Sunday .. 6 = Saturday.
fn weekday_of_day(day_num: i64) -> u8 {
    (day_num + 4).rem_euclid(7) as u8
}

fn utc_ms_of_civil(c: CivilTime) -> i64 {
    let days = days_from_civil(c.year, c.month, c.day);
    days * DAY_MS + i64::from(c.hour) * HOUR_MS + i64::from(c.minute) * MINUTE_MS
}

pub(crate) fn parse_once_civil(s: &str) -> Option<CivilTime> {
    let b = s.as_bytes();
    if b.len() != 16 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' {
        return None;
    }
    let year: i32 = s.get(0..4)?.parse().ok()?;
    let month: u8 = s.get(5..7)?.parse().ok()?;
    let day: u8 = s.get(8..10)?.parse().ok()?;
    let hour: u8 = s.get(11..13)?.parse().ok()?;
    let minute: u8 = s.get(14..16)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
    {
        return None;
    }
    Some(CivilTime {
        year,
        month,
        day,
        hour,
        minute,
    })
}

pub(crate) fn parse_clock_hm(s: &str) -> Option<(u8, u8)> {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return None;
    }
    let hour: u8 = s.get(0..2)?.parse().ok()?;
    let minute: u8 = s.get(3..5)?.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

fn offset_ms_at(tz: &ScheduleTz<'_>, utc_ms: i64) -> Result<i64, &'static str> {
    Ok(i64::from(tz.offset_secs_at(utc_ms)?) * 1_000)
}

/// The wall clock at `utc_ms` in `tz`, expressed as UTC epoch ms of the same
/// civil `(year, month, day, hour, minute, second)` fields (matching JS `wallOf`).
fn wall_utc_ms_at(tz: &ScheduleTz<'_>, utc_ms: i64) -> Result<i64, &'static str> {
    let off_ms = offset_ms_at(tz, utc_ms)?;
    let sec_ms = utc_ms
        .div_euclid(1_000)
        .checked_mul(1_000)
        .ok_or("request_failed")?;
    sec_ms.checked_add(off_ms).ok_or("request_failed")
}

fn local_day_of(tz: &ScheduleTz<'_>, utc_ms: i64) -> Result<i64, &'static str> {
    Ok(wall_utc_ms_at(tz, utc_ms)?.div_euclid(DAY_MS))
}

/// Formats an epoch ms timestamp as local wall clock `YYYY-MM-DDTHH:mm`.
pub(crate) fn wall_of(at_ms: i64, tz: &TzResolver) -> Result<String, &'static str> {
    let wall_ms = wall_utc_ms_at(&ScheduleTz::Local(tz), at_ms)?;
    let day = wall_ms.div_euclid(DAY_MS);
    let rem = wall_ms.rem_euclid(DAY_MS);
    let (year, month, d) = civil_from_days(day);
    let hour = (rem / HOUR_MS) as u8;
    let minute = ((rem % HOUR_MS) / MINUTE_MS) as u8;
    Ok(format!("{year:04}-{month:02}-{d:02}T{hour:02}:{minute:02}"))
}

/// Resolves a reminder's local `wall` time matching JS `src/shared/session-reminders.ts::wallTime`
/// (`new Date(year, month - 1, day, hour, minute)` with month/day rollover guard).
///
/// - Fall-back overlap (fold): selects the earlier instant (`Disambiguation::Compatible`).
/// - Spring-forward gap: shifts forward by the gap duration (`Disambiguation::Compatible`),
///   returning `Ok(None)` if the shift crosses into another calendar day.
pub(crate) fn resolve_local_wall_time(
    c: CivilTime,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    if let Some(zone) = tz.resolve_jiff_zone()? {
        let Ok(year) = i16::try_from(c.year) else {
            return Ok(None);
        };
        let Ok(dt) = JiffDateTime::new(
            year,
            c.month as i8,
            c.day as i8,
            c.hour as i8,
            c.minute as i8,
            0,
            0,
        ) else {
            return Ok(None);
        };
        let Ok(ts) = zone.to_ambiguous_timestamp(dt).compatible() else {
            return Ok(None);
        };
        let local = zone.to_datetime(ts);
        if local.year() != year || local.month() as u8 != c.month || local.day() as u8 != c.day {
            return Ok(None);
        }
        return Ok(Some(ts.as_millisecond()));
    }

    // Test-only custom offset callback fallback (same Compatible disambiguation).
    let nominal = utc_ms_of_civil(c);
    let before_off = i64::from(tz.offset_secs_at(nominal.saturating_sub(DAY_MS))?) * 1_000;
    let first = nominal.saturating_sub(before_off);
    let actual_off = i64::from(tz.offset_secs_at(first)?) * 1_000;
    let resolved = if actual_off == before_off {
        first
    } else {
        let adjusted = nominal.saturating_sub(actual_off);
        if i64::from(tz.offset_secs_at(adjusted)?) * 1_000 == actual_off {
            adjusted
        } else {
            first
        }
    };
    let wall_ms = wall_utc_ms_at(&ScheduleTz::Local(tz), resolved)?;
    let (ry, rm, rd) = civil_from_days(wall_ms.div_euclid(DAY_MS));
    if ry != c.year || rm != c.month || rd != c.day {
        return Ok(None);
    }
    Ok(Some(resolved))
}

/// Resolves a civil schedule time in `tz`, matching `src/shared/schedule.ts::resolveCivil`:
/// - Repeated time (DST fall-back overlap): runs once at the earliest instant (`Some(DstShift::Overlap)`).
/// - Missing time (DST spring-forward gap): runs once at the gap's end (`Some(DstShift::Gap)`).
pub(crate) fn resolve_civil_run(
    c: CivilTime,
    tz: &ScheduleTz<'_>,
) -> Result<ScheduledOccurrence, &'static str> {
    let nominal = utc_ms_of_civil(c);
    if tz.is_utc() {
        return Ok(ScheduledOccurrence {
            at: nominal,
            shift: None,
        });
    }

    let mut offsets: Vec<i64> = Vec::with_capacity(7);
    for hours in [-48i64, -24, -12, 0, 12, 24, 48] {
        let off = offset_ms_at(tz, nominal.saturating_add(hours * HOUR_MS))?;
        if !offsets.contains(&off) {
            offsets.push(off);
        }
    }

    let mut exact_instants: Vec<i64> = Vec::with_capacity(2);
    for &off in &offsets {
        let at = nominal.saturating_sub(off);
        if wall_utc_ms_at(tz, at)? == nominal && !exact_instants.contains(&at) {
            exact_instants.push(at);
        }
    }
    if !exact_instants.is_empty() {
        let min_at = exact_instants.iter().copied().min().unwrap();
        let shift = if exact_instants.len() > 1 {
            Some(DstShift::Overlap)
        } else {
            None
        };
        return Ok(ScheduledOccurrence { at: min_at, shift });
    }

    // DST spring-forward gap: binary search for the earliest instant whose wall clock >= nominal.
    let mut candidates: Vec<i64> = offsets
        .iter()
        .map(|&off| nominal.saturating_sub(off))
        .collect();
    candidates.sort_unstable();
    let mut low = *candidates.first().ok_or("request_failed")?;
    let mut high = *candidates.last().ok_or("request_failed")?;
    if wall_utc_ms_at(tz, low)? >= nominal {
        low = nominal.saturating_sub(48 * HOUR_MS);
    }
    for _ in 0..40 {
        if high - low <= 1 {
            break;
        }
        let mid = low + (high - low) / 2;
        if wall_utc_ms_at(tz, mid)? >= nominal {
            high = mid;
        } else {
            low = mid;
        }
    }
    Ok(ScheduledOccurrence {
        at: high,
        shift: Some(DstShift::Gap),
    })
}

/// Resolves a civil schedule time in `tz`, returning the epoch ms instant.
pub(crate) fn resolve_civil_instant(
    c: CivilTime,
    tz: &ScheduleTz<'_>,
) -> Result<i64, &'static str> {
    Ok(resolve_civil_run(c, tz)?.at)
}

fn constant_day_offset(tz: &ScheduleTz<'_>, day_num: i64) -> Result<Option<i64>, &'static str> {
    if tz.is_utc() {
        return Ok(Some(0));
    }
    let midnight = day_num.saturating_mul(DAY_MS);
    let before = offset_ms_at(tz, midnight.saturating_sub(18 * HOUR_MS))?;
    let mid = offset_ms_at(tz, midnight.saturating_add(12 * HOUR_MS))?;
    if mid != before {
        return Ok(None);
    }
    let after = offset_ms_at(tz, midnight.saturating_add(42 * HOUR_MS))?;
    Ok(if after == before { Some(before) } else { None })
}

fn next_every_after(from: i64, step: i64, after: i64, until: Option<i64>) -> Option<i64> {
    if step <= 0 {
        return None;
    }
    if let Some(limit) = until
        && limit <= after
    {
        return None;
    }
    let diff = after.checked_sub(from)?;
    let mut index = if diff < 0 {
        0i64
    } else {
        (diff / step).checked_add(1)?
    };
    loop {
        let offset = index.checked_mul(step)?;
        let at = from.checked_add(offset)?;
        if let Some(limit) = until
            && at > limit
        {
            return None;
        }
        if at > after {
            return Some(at);
        }
        index = index.checked_add(1)?;
    }
}

fn has_every_occurrence_between(from: i64, step: i64, after: i64, until: i64) -> bool {
    if until <= after || step <= 0 {
        return false;
    }
    let floor = after.max(until.saturating_sub(SCHEDULE_HORIZON_MS));
    next_every_after(from, step, floor, Some(until)).is_some()
}

fn find_first_weekly(
    days_mask: u8,
    hour: u8,
    minute: u8,
    after: i64,
    until: i64,
    tz: &ScheduleTz<'_>,
) -> Result<Option<i64>, &'static str> {
    if until <= after || days_mask == 0 {
        return Ok(None);
    }
    let start_day = local_day_of(tz, after)?.saturating_sub(1);
    let end_day = local_day_of(tz, until)?.saturating_add(1);
    for day in start_day..=end_day {
        let wd = weekday_of_day(day);
        if (days_mask & (1u8 << wd)) == 0 {
            continue;
        }
        let (year, month, d) = civil_from_days(day);
        let at = resolve_civil_instant(
            CivilTime {
                year,
                month,
                day: d,
                hour,
                minute,
            },
            tz,
        )?;
        if at <= after {
            continue;
        }
        if at > until {
            return Ok(None);
        }
        return Ok(Some(at));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// 5-field Cron parser & matcher
// ---------------------------------------------------------------------------

pub(crate) struct CronSpec {
    minutes: Vec<u8>,
    hours: Vec<u8>,
    dom_mask: u32,
    month_mask: u16,
    dow_mask: u8,
    dom_star: bool,
    dow_star: bool,
}

impl CronSpec {
    fn day_matches(&self, month: u8, day: u8, day_num: i64) -> bool {
        if (self.month_mask & (1u16 << month)) == 0 {
            return false;
        }
        let dom = (self.dom_mask & (1u32 << day)) != 0;
        let dow = (self.dow_mask & (1u8 << weekday_of_day(day_num))) != 0;
        if self.dom_star || self.dow_star {
            dom && dow
        } else {
            dom || dow
        }
    }
}

pub(crate) fn parse_cron(expression: &str) -> Option<CronSpec> {
    let trimmed = expression.trim();
    let lower = trimmed.to_ascii_lowercase();
    let expanded = match lower.as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        _ => {
            if trimmed.starts_with('@') {
                return None;
            }
            trimmed
        }
    };

    let fields: Vec<&str> = expanded.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }

    let minutes = parse_cron_field(fields[0], 0, 59, CronFieldKind::Number)?;
    let hours = parse_cron_field(fields[1], 0, 23, CronFieldKind::Number)?;
    let doms = parse_cron_field(fields[2], 1, 31, CronFieldKind::Number)?;
    let months = parse_cron_field(fields[3], 1, 12, CronFieldKind::Month)?;
    let dows = parse_cron_field(fields[4], 0, 7, CronFieldKind::DayOfWeek)?;

    let mut dom_mask = 0u32;
    for d in doms {
        dom_mask |= 1u32 << d;
    }
    let mut month_mask = 0u16;
    for m in months {
        month_mask |= 1u16 << m;
    }
    let mut dow_mask = 0u8;
    for w in dows {
        dow_mask |= 1u8 << (if w == 7 { 0 } else { w });
    }

    Some(CronSpec {
        minutes,
        hours,
        dom_mask,
        month_mask,
        dow_mask,
        dom_star: fields[2].contains('*'),
        dow_star: fields[4].contains('*'),
    })
}

#[derive(Clone, Copy)]
enum CronFieldKind {
    Number,
    Month,
    DayOfWeek,
}

fn parse_cron_value(raw: &str, min: u8, max: u8, kind: CronFieldKind) -> Option<u8> {
    let lower = raw.to_ascii_lowercase();
    let named = match kind {
        CronFieldKind::Number => None,
        CronFieldKind::Month => match lower.as_str() {
            "jan" => Some(1),
            "feb" => Some(2),
            "mar" => Some(3),
            "apr" => Some(4),
            "may" => Some(5),
            "jun" => Some(6),
            "jul" => Some(7),
            "aug" => Some(8),
            "sep" => Some(9),
            "oct" => Some(10),
            "nov" => Some(11),
            "dec" => Some(12),
            _ => None,
        },
        CronFieldKind::DayOfWeek => match lower.as_str() {
            "sun" => Some(0),
            "mon" => Some(1),
            "tue" => Some(2),
            "wed" => Some(3),
            "thu" => Some(4),
            "fri" => Some(5),
            "sat" => Some(6),
            _ => None,
        },
    };
    if let Some(v) = named {
        return Some(v);
    }
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: u16 = raw.parse().ok()?;
    if value < u16::from(min) || value > u16::from(max) {
        return None;
    }
    Some(value as u8)
}

fn parse_cron_field(text: &str, min: u8, max: u8, kind: CronFieldKind) -> Option<Vec<u8>> {
    let mut set = [false; 64];
    for term in text.split(',') {
        if term.is_empty() {
            return None;
        }
        let mut slash = term.split('/');
        let body = slash.next()?;
        let step_str = slash.next();
        if slash.next().is_some() {
            return None;
        }
        let step: u32 = if let Some(s) = step_str {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: u32 = s.parse().ok()?;
            if n < 1 {
                return None;
            }
            n
        } else {
            1
        };

        let (from, to) = if body == "*" {
            (min, max)
        } else if let Some((a, b)) = body.split_once('-') {
            if b.contains('-') {
                return None;
            }
            let from = parse_cron_value(a, min, max, kind)?;
            let to = parse_cron_value(b, min, max, kind)?;
            if from > to {
                return None;
            }
            (from, to)
        } else {
            let v = parse_cron_value(body, min, max, kind)?;
            if step_str.is_some() { (v, max) } else { (v, v) }
        };

        let mut cur = u32::from(from);
        let end = u32::from(to);
        while cur <= end {
            let v = cur as u8;
            let norm = if matches!(kind, CronFieldKind::DayOfWeek) && v == 7 {
                0
            } else {
                v
            };
            set[usize::from(norm)] = true;
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    let values: Vec<u8> = (0u8..64).filter(|&i| set[usize::from(i)]).collect();
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

fn find_first_cron(
    cron: &CronSpec,
    after: i64,
    until: i64,
    tz: &ScheduleTz<'_>,
) -> Result<Option<i64>, &'static str> {
    if until <= after {
        return Ok(None);
    }
    let start_day = local_day_of(tz, after)?.saturating_sub(1);
    let end_day = local_day_of(tz, until)?.saturating_add(1);
    let after_wall = wall_utc_ms_at(tz, after)?;

    for day in start_day..=end_day {
        let (year, month, d) = civil_from_days(day);
        if !cron.day_matches(month, d, day) {
            continue;
        }
        let day_offset = constant_day_offset(tz, day)?;
        let mut best_on_day: Option<i64> = None;
        for &hour in &cron.hours {
            for &minute in &cron.minutes {
                let civil = CivilTime {
                    year,
                    month,
                    day: d,
                    hour,
                    minute,
                };
                let nominal = utc_ms_of_civil(civil);
                if nominal < after_wall.saturating_sub(3 * HOUR_MS) {
                    continue;
                }
                let at = match day_offset {
                    Some(off) => nominal.saturating_sub(off),
                    None => resolve_civil_instant(civil, tz)?,
                };
                if at <= after || at > until {
                    continue;
                }
                best_on_day = Some(match best_on_day {
                    Some(prev) => prev.min(at),
                    None => at,
                });
                if day_offset.is_some() {
                    return Ok(best_on_day);
                }
            }
        }
        if best_on_day.is_some() {
            return Ok(best_on_day);
        }
    }
    Ok(None)
}

fn has_consecutive_matching_days(cron: &CronSpec) -> bool {
    let start = days_from_civil(2024, 1, 1);
    let end = days_from_civil(2052, 1, 1);
    let mut prev = false;
    for day in start..=end {
        let (_, month, d) = civil_from_days(day);
        let matched = cron.day_matches(month, d, day);
        if matched && prev {
            return true;
        }
        prev = matched;
    }
    false
}

/// Checks whether a cron expression's civil cadence fires closer than `MIN_GAP_MINUTES` (5m).
pub(crate) fn is_cron_too_frequent(cron: &CronSpec) -> bool {
    for i in 1..cron.minutes.len() {
        if cron.minutes[i] - cron.minutes[i - 1] < MIN_GAP_MINUTES {
            return true;
        }
    }
    let across = 60u8 - cron.minutes[cron.minutes.len() - 1] + cron.minutes[0];
    if across >= MIN_GAP_MINUTES {
        return false;
    }
    for i in 1..cron.hours.len() {
        if cron.hours[i] - cron.hours[i - 1] == 1 {
            return true;
        }
    }
    cron.hours[0] == 0
        && cron.hours[cron.hours.len() - 1] == 23
        && has_consecutive_matching_days(cron)
}

// ---------------------------------------------------------------------------
// Shared schedule evaluation (`routines` + `background`)
// ---------------------------------------------------------------------------

fn days_mask_of(days: &[u8], err: &'static str) -> Result<u8, &'static str> {
    if days.is_empty() || days.len() > 7 {
        return Err(err);
    }
    let mut mask = 0u8;
    for &d in days {
        if d > 6 || (mask & (1u8 << d)) != 0 {
            return Err(err);
        }
        mask |= 1u8 << d;
    }
    Ok(mask)
}

/// Computes the next scheduled instant strictly after `after_ms` for a stored
/// routine schedule, matching `src/shared/schedule.ts::nextRuns(schedule, after, { count: 1 })`.
/// Fails closed if a stored schedule cannot be evaluated locally.
pub(crate) fn next_run_after(
    schedule: &ParsedSchedule,
    after_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let until = after_ms.saturating_add(SCHEDULE_HORIZON_MS);
    match schedule {
        ParsedSchedule::Every { minutes, from } => {
            if !(EVERY_MIN_MINUTES..=EVERY_MAX_MINUTES).contains(minutes) || *from < 0 {
                return Err("request_failed");
            }
            let step = minutes.checked_mul(MINUTE_MS).ok_or("request_failed")?;
            Ok(next_every_after(*from, step, after_ms, None))
        }
        ParsedSchedule::Once { at, time_zone } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let civil = parse_once_civil(at).ok_or("request_failed")?;
            let run_at = resolve_civil_instant(civil, &zone)?;
            Ok((run_at > after_ms).then_some(run_at))
        }
        ParsedSchedule::Weekly {
            days,
            time,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let days_mask = days_mask_of(days, "request_failed")?;
            let (hour, minute) = parse_clock_hm(time).ok_or("request_failed")?;
            find_first_weekly(days_mask, hour, minute, after_ms, until, &zone)
        }
        ParsedSchedule::Cron {
            expression,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let cron = parse_cron(expression).ok_or("request_failed")?;
            find_first_cron(&cron, after_ms, until, &zone)
        }
    }
}

/// Computes the first, last, and total count of scheduled occurrences in `(after_ms, until_ms]`,
/// matching `src/shared/schedule.ts::occurrencesBetween` (including DST gap deduplication,
/// fall-back overlap first-instant selection, and the 5-year horizon floor).
pub(crate) fn occurrences_between(
    schedule: &ParsedSchedule,
    after_ms: i64,
    until_ms: i64,
    tz: &TzResolver,
) -> Result<Option<Occurrences>, &'static str> {
    if until_ms <= after_ms {
        return Ok(None);
    }
    let floor = after_ms.max(until_ms.saturating_sub(SCHEDULE_HORIZON_MS));
    match schedule {
        ParsedSchedule::Once { at, time_zone } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let civil = parse_once_civil(at).ok_or("request_failed")?;
            let run = resolve_civil_run(civil, &zone)?;
            if run.at > after_ms && run.at <= until_ms {
                Ok(Some(Occurrences {
                    first: run,
                    last: run,
                    count: 1,
                }))
            } else {
                Ok(None)
            }
        }
        ParsedSchedule::Every { minutes, from } => {
            if !(EVERY_MIN_MINUTES..=EVERY_MAX_MINUTES).contains(minutes) || *from < 0 {
                return Err("request_failed");
            }
            let step = minutes.checked_mul(MINUTE_MS).ok_or("request_failed")?;
            let Some(first_at) = next_every_after(*from, step, floor, Some(until_ms)) else {
                return Ok(None);
            };
            let first_index = first_at
                .checked_sub(*from)
                .ok_or("request_failed")?
                .div_euclid(step);
            let mut last_index = until_ms
                .checked_sub(*from)
                .ok_or("request_failed")?
                .div_euclid(step);
            if last_index < first_index {
                return Ok(None);
            }
            let mut last_at = from
                .checked_add(last_index.checked_mul(step).ok_or("request_failed")?)
                .ok_or("request_failed")?;
            while last_at > until_ms {
                last_index -= 1;
                if last_index < first_index {
                    return Ok(None);
                }
                last_at -= step;
            }
            let span = (last_index - first_index).saturating_add(1);
            let count = usize::try_from(span).unwrap_or(usize::MAX);
            Ok(Some(Occurrences {
                first: ScheduledOccurrence {
                    at: first_at,
                    shift: None,
                },
                last: ScheduledOccurrence {
                    at: last_at,
                    shift: None,
                },
                count,
            }))
        }
        ParsedSchedule::Weekly {
            days,
            time,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let days_mask = days_mask_of(days, "request_failed")?;
            let (hour, minute) = parse_clock_hm(time).ok_or("request_failed")?;
            let start_day = local_day_of(&zone, floor)?.saturating_sub(1);
            let end_day = local_day_of(&zone, until_ms)?.saturating_add(1);
            let mut first: Option<ScheduledOccurrence> = None;
            let mut last: Option<ScheduledOccurrence> = None;
            let mut last_at = i64::MIN;
            let mut count = 0usize;
            for day in start_day..=end_day {
                if (days_mask & (1u8 << weekday_of_day(day))) == 0 {
                    continue;
                }
                let (year, month, d) = civil_from_days(day);
                let run = resolve_civil_run(
                    CivilTime {
                        year,
                        month,
                        day: d,
                        hour,
                        minute,
                    },
                    &zone,
                )?;
                if run.at <= floor || run.at > until_ms || run.at <= last_at {
                    continue;
                }
                if first.is_none() {
                    first = Some(run);
                }
                last = Some(run);
                last_at = run.at;
                count = count.saturating_add(1);
            }
            Ok(match (first, last) {
                (Some(first), Some(last)) => Some(Occurrences { first, last, count }),
                _ => None,
            })
        }
        ParsedSchedule::Cron {
            expression,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let trimmed = expression.trim();
            if trimmed.is_empty() || utf16_len(expression) > 200 {
                return Err("request_failed");
            }
            let cron = parse_cron(trimmed).ok_or("request_failed")?;
            let start_day = local_day_of(&zone, floor)?.saturating_sub(1);
            let end_day = local_day_of(&zone, until_ms)?.saturating_add(1);
            let per_day = cron.hours.len().saturating_mul(cron.minutes.len());
            let first_hour = cron.hours[0];
            let first_minute = cron.minutes[0];
            let last_hour = cron.hours[cron.hours.len() - 1];
            let last_minute = cron.minutes[cron.minutes.len() - 1];

            let mut first: Option<ScheduledOccurrence> = None;
            let mut last: Option<ScheduledOccurrence> = None;
            let mut last_at = i64::MIN;
            let mut count = 0usize;

            for day in start_day..=end_day {
                let (year, month, d) = civil_from_days(day);
                if !cron.day_matches(month, d, day) {
                    continue;
                }
                let day_offset = constant_day_offset(&zone, day)?;
                let interior = day > start_day.saturating_add(1) && day < end_day.saturating_sub(1);
                if let Some(off) = day_offset
                    && interior
                {
                    let day_first_at = utc_ms_of_civil(CivilTime {
                        year,
                        month,
                        day: d,
                        hour: first_hour,
                        minute: first_minute,
                    })
                    .saturating_sub(off);
                    let day_last_at = utc_ms_of_civil(CivilTime {
                        year,
                        month,
                        day: d,
                        hour: last_hour,
                        minute: last_minute,
                    })
                    .saturating_sub(off);
                    if day_first_at > floor && day_last_at <= until_ms && day_first_at > last_at {
                        let day_first = ScheduledOccurrence {
                            at: day_first_at,
                            shift: None,
                        };
                        let day_last = ScheduledOccurrence {
                            at: day_last_at,
                            shift: None,
                        };
                        if first.is_none() {
                            first = Some(day_first);
                        }
                        last = Some(day_last);
                        last_at = day_last_at;
                        count = count.saturating_add(per_day);
                        continue;
                    }
                }
                for &hour in &cron.hours {
                    for &minute in &cron.minutes {
                        let civil = CivilTime {
                            year,
                            month,
                            day: d,
                            hour,
                            minute,
                        };
                        let run = match day_offset {
                            Some(off) => ScheduledOccurrence {
                                at: utc_ms_of_civil(civil).saturating_sub(off),
                                shift: None,
                            },
                            None => resolve_civil_run(civil, &zone)?,
                        };
                        if run.at <= floor || run.at > until_ms || run.at <= last_at {
                            continue;
                        }
                        if first.is_none() {
                            first = Some(run);
                        }
                        last = Some(run);
                        last_at = run.at;
                        count = count.saturating_add(1);
                    }
                }
            }
            Ok(match (first, last) {
                (Some(first), Some(last)) => Some(Occurrences { first, last, count }),
                _ => None,
            })
        }
    }
}

/// Evaluates an enabled routine schedule against `(checked_through, now_ms]` and
/// future horizon, matching `src/agent-host/routines/scheduler.ts::arm()`.
///
/// - Returns `Ok(Some(now_ms))` if at least one occurrence fell in `(checked_through, now_ms]`.
/// - Returns `Ok(Some(next_at))` (`next_at > now_ms`) for the next future occurrence after `max(checked_through, now_ms)`.
/// - Returns `Ok(None)` if no further occurrences exist (e.g. expired/completed `once`).
pub(crate) fn evaluate_routine_schedule(
    schedule: &ParsedSchedule,
    checked_through: i64,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    match schedule {
        ParsedSchedule::Every { minutes, from } => {
            if !(EVERY_MIN_MINUTES..=EVERY_MAX_MINUTES).contains(minutes) || *from < 0 {
                return Err("request_failed");
            }
            let step = minutes.checked_mul(MINUTE_MS).ok_or("request_failed")?;
            if has_every_occurrence_between(*from, step, checked_through, now_ms) {
                return Ok(Some(now_ms));
            }
            let after = checked_through.max(now_ms);
            Ok(next_every_after(*from, step, after, None))
        }
        ParsedSchedule::Once { at, time_zone } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let civil = parse_once_civil(at).ok_or("request_failed")?;
            let run_at = resolve_civil_instant(civil, &zone)?;
            if run_at > checked_through && run_at <= now_ms {
                return Ok(Some(now_ms));
            }
            let after = checked_through.max(now_ms);
            Ok((run_at > after).then_some(run_at))
        }
        ParsedSchedule::Weekly {
            days,
            time,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let days_mask = days_mask_of(days, "request_failed")?;
            let (hour, minute) = parse_clock_hm(time).ok_or("request_failed")?;
            if now_ms > checked_through {
                let floor = checked_through.max(now_ms.saturating_sub(SCHEDULE_HORIZON_MS));
                if find_first_weekly(days_mask, hour, minute, floor, now_ms, &zone)?.is_some() {
                    return Ok(Some(now_ms));
                }
            }
            let after = checked_through.max(now_ms);
            let until = after.saturating_add(SCHEDULE_HORIZON_MS);
            find_first_weekly(days_mask, hour, minute, after, until, &zone)
        }
        ParsedSchedule::Cron {
            expression,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "request_failed")?;
            let trimmed = expression.trim();
            if trimmed.is_empty() || utf16_len(expression) > 200 {
                return Err("request_failed");
            }
            let cron = parse_cron(trimmed).ok_or("request_failed")?;
            if now_ms > checked_through {
                let floor = checked_through.max(now_ms.saturating_sub(SCHEDULE_HORIZON_MS));
                if find_first_cron(&cron, floor, now_ms, &zone)?.is_some() {
                    return Ok(Some(now_ms));
                }
            }
            let after = checked_through.max(now_ms);
            let until = after.saturating_add(SCHEDULE_HORIZON_MS);
            find_first_cron(&cron, after, until, &zone)
        }
    }
}

/// Validates a schedule for saving/running at `now_ms`, matching `src/shared/schedule.ts::validateSchedule`.
pub(crate) fn validate_schedule(
    schedule: &ParsedSchedule,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    match schedule {
        ParsedSchedule::Once { at, time_zone } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "invalid_request")?;
            let civil = parse_once_civil(at).ok_or("invalid_request")?;
            let run_at = resolve_civil_instant(civil, &zone)?;
            if run_at <= now_ms {
                return Err("invalid_request");
            }
            Ok(())
        }
        ParsedSchedule::Every { minutes, from } => {
            if !(EVERY_MIN_MINUTES..=EVERY_MAX_MINUTES).contains(minutes) || *from < 0 {
                return Err("invalid_request");
            }
            let step = minutes.checked_mul(MINUTE_MS).ok_or("invalid_request")?;
            let until = now_ms.saturating_add(SCHEDULE_HORIZON_MS);
            if next_every_after(*from, step, now_ms, Some(until)).is_none() {
                return Err("invalid_request");
            }
            Ok(())
        }
        ParsedSchedule::Weekly {
            days,
            time,
            time_zone,
        } => {
            let _ = resolve_schedule_tz(time_zone.as_deref(), tz, "invalid_request")?;
            let _ = days_mask_of(days, "invalid_request")?;
            if parse_clock_hm(time).is_none() {
                return Err("invalid_request");
            }
            Ok(())
        }
        ParsedSchedule::Cron {
            expression,
            time_zone,
        } => {
            let zone = resolve_schedule_tz(time_zone.as_deref(), tz, "invalid_request")?;
            let trimmed = expression.trim();
            if trimmed.is_empty() || utf16_len(expression) > 200 {
                return Err("invalid_request");
            }
            let cron = parse_cron(trimmed).ok_or("invalid_request")?;
            let until = now_ms.saturating_add(SCHEDULE_HORIZON_MS);
            if find_first_cron(&cron, now_ms, until, &zone)?.is_none() {
                return Err("invalid_request");
            }
            if is_cron_too_frequent(&cron) {
                return Err("invalid_request");
            }
            Ok(())
        }
    }
}
