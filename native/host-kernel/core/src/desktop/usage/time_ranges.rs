//! Local timezone calendar math, DST-aware day/hour boundary generation,
//! comparison spans, and clock zone discovery matching `native/desktop/preview/live-usage.ts`.

use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use super::QUARTER_MS;

pub(super) const DAY_MS: i64 = 86_400_000;
pub(super) const HOUR_MS: i64 = 3_600_000;
pub(super) const HEATMAP_WEEKS: i64 = 53;
pub(super) const CLOCK_DAYS: i64 = 30;
pub(super) const MAX_USAGE_DAYS: usize = 18_263;
const MAX_CLOCK_ZONES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeKind {
    Day1,
    Days7,
    Days30,
    Days90,
    Days365,
    All,
    Custom,
}

impl RangeKind {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "1" => Some(Self::Day1),
            "7" => Some(Self::Days7),
            "30" => Some(Self::Days30),
            "90" => Some(Self::Days90),
            "365" => Some(Self::Days365),
            "all" => Some(Self::All),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub(super) fn as_wire(self) -> &'static str {
        match self {
            Self::Day1 => "1",
            Self::Days7 => "7",
            Self::Days30 => "30",
            Self::Days90 => "90",
            Self::Days365 => "365",
            Self::All => "all",
            Self::Custom => "custom",
        }
    }

    fn fixed_days(self) -> Option<i64> {
        match self {
            Self::Day1 => Some(1),
            Self::Days7 => Some(7),
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::Days365 => Some(365),
            Self::All | Self::Custom => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DayRange {
    pub(super) from: i64,
    pub(super) to: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompareKind {
    Before,
    SameTime,
    Since,
}

impl CompareKind {
    pub(super) fn as_wire(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::SameTime => "sameTime",
            Self::Since => "since",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Comparison {
    pub(super) kind: CompareKind,
    pub(super) from: i64,
    pub(super) to: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ClockZone {
    pub(super) from: i64,
    /// Minutes east of UTC, snapped to a multiple of 15 in [-720, 840].
    pub(super) offset_minutes: i64,
}

pub(super) fn local_offset(dt: OffsetDateTime) -> Result<UtcOffset, &'static str> {
    if let Ok(offset) = UtcOffset::local_offset_at(dt) {
        return Ok(offset);
    }
    let ts = jiff::Timestamp::from_second(dt.unix_timestamp()).map_err(|_| "request_failed")?;
    let tz = jiff::tz::TimeZone::try_system().map_err(|_| "request_failed")?;
    let secs = tz.to_offset(ts).seconds();
    UtcOffset::from_whole_seconds(secs).map_err(|_| "request_failed")
}

pub(super) fn ms_to_utc(ms: i64) -> Result<OffsetDateTime, &'static str> {
    let nanos = i128::from(ms)
        .checked_mul(1_000_000)
        .ok_or("request_failed")?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(|_| "request_failed")
}

pub(super) fn utc_to_ms(dt: OffsetDateTime) -> Result<i64, &'static str> {
    let ms = dt.unix_timestamp_nanos().div_euclid(1_000_000);
    i64::try_from(ms).map_err(|_| "request_failed")
}

pub(super) fn now_ms() -> Result<i64, &'static str> {
    utc_to_ms(OffsetDateTime::now_utc())
}

pub(super) fn local_datetime_ms_with<F>(
    naive: PrimitiveDateTime,
    offset_at: &F,
) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let o1 = offset_at(naive.assume_utc())?;
    let i1 = naive.assume_offset(o1);
    let o2 = offset_at(i1)?;
    if o2 == o1 {
        return utc_to_ms(i1);
    }
    let i2 = naive.assume_offset(o2);
    let o3 = offset_at(i2)?;
    if o3 == o2 {
        return utc_to_ms(i2);
    }
    // Spring-forward gap (naive wall clock does not exist): match JS `new Date(...)`
    // by advancing past the gap using the pre-transition offset `o1`.
    if o3 == o1 {
        return utc_to_ms(i1);
    }
    utc_to_ms(naive.assume_offset(o3))
}

pub(super) fn local_midnight_ms_with<F>(date: Date, offset_at: &F) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    local_datetime_ms_with(date.midnight(), offset_at)
}

pub(super) fn local_date_of_with<F>(at_ms: i64, offset_at: &F) -> Result<Date, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let dt = ms_to_utc(at_ms)?;
    let offset = offset_at(dt)?;
    Ok(dt.to_offset(offset).date())
}

pub(super) fn day_of_with<F>(at_ms: i64, offset_at: &F) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let date = local_date_of_with(at_ms, offset_at)?;
    local_midnight_ms_with(date, offset_at)
}

pub(super) fn add_days_with<F>(day_ms: i64, n: i64, offset_at: &F) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let date = local_date_of_with(day_ms, offset_at)?;
    let target = date
        .checked_add(Duration::days(n))
        .ok_or("request_failed")?;
    local_midnight_ms_with(target, offset_at)
}

pub(super) fn local_day_bounds_with<F>(
    now_utc: OffsetDateTime,
    offset_at: F,
) -> Result<(i64, i64), &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let now_offset = offset_at(now_utc)?;
    let local_date = now_utc.to_offset(now_offset).date();
    let next_date = local_date.next_day().ok_or("request_failed")?;
    let from_ms = local_midnight_ms_with(local_date, &offset_at)?;
    let to_ms = local_midnight_ms_with(next_date, &offset_at)?;
    if to_ms <= from_ms {
        return Err("request_failed");
    }
    Ok((from_ms, to_ms))
}

pub(super) fn week_start_of_with<F>(
    day_ms: i64,
    first_day: u8,
    offset_at: &F,
) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let date = local_date_of_with(day_ms, offset_at)?;
    let dow = i64::from(date.weekday().number_days_from_sunday());
    let delta = (dow - i64::from(first_day)).rem_euclid(7);
    let target = date
        .checked_sub(Duration::days(delta))
        .ok_or("request_failed")?;
    local_midnight_ms_with(target, offset_at)
}

pub(super) fn heatmap_range_with<F>(
    today_ms: i64,
    first_day: u8,
    offset_at: &F,
) -> Result<DayRange, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let week_start = week_start_of_with(today_ms, first_day, offset_at)?;
    let from = add_days_with(week_start, -(HEATMAP_WEEKS - 1) * 7, offset_at)?;
    let to = add_days_with(today_ms, 1, offset_at)?;
    Ok(DayRange { from, to })
}

pub(super) fn range_of_with<F>(
    kind: RangeKind,
    today_ms: i64,
    first_ms: Option<i64>,
    custom: Option<DayRange>,
    offset_at: &F,
) -> Result<DayRange, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    if kind == RangeKind::Custom
        && let Some(c) = custom
    {
        return Ok(DayRange {
            from: day_of_with(c.from, offset_at)?,
            to: add_days_with(day_of_with(c.to, offset_at)?, 1, offset_at)?,
        });
    }
    let to = add_days_with(today_ms, 1, offset_at)?;
    if kind == RangeKind::All {
        let earliest_allowed = add_days_with(today_ms, -(MAX_USAGE_DAYS as i64 - 1), offset_at)?;
        let raw_from = match first_ms {
            None => today_ms,
            Some(first) => day_of_with(first, offset_at)?.min(today_ms),
        };
        return Ok(DayRange {
            from: raw_from.max(earliest_allowed),
            to,
        });
    }
    let n = kind.fixed_days().ok_or("request_failed")?;
    let from = add_days_with(today_ms, 1 - n, offset_at)?;
    Ok(DayRange { from, to })
}

pub(super) fn is_one_local_day_with<F>(span: DayRange, offset_at: &F) -> Result<bool, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    Ok(day_of_with(span.from, offset_at)? == span.from
        && add_days_with(span.from, 1, offset_at)? == span.to)
}

/// Generates local midnight boundaries for `span` up to `MAX_USAGE_DAYS`, ending with `span.to`.
/// Uses 7-day uniform-offset chunking so 50-year `all` spans avoid tens of thousands of OS
/// timezone lookups while staying exact across every DST transition.
pub(super) fn day_starts_with<F>(span: DayRange, offset_at: &F) -> Result<Vec<i64>, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    if span.to <= span.from {
        return Ok(vec![span.to]);
    }
    let est_days = ((span.to - span.from) / DAY_MS).clamp(1, MAX_USAGE_DAYS as i64) as usize;
    let mut starts = Vec::with_capacity(est_days + 2);

    let mut cur_date = local_date_of_with(span.from, offset_at)?;
    let mut cur_ms = span.from;

    // Fast chunking step: if the UTC offset at `cur_ms` equals the offset at `cur_ms + 7d`
    // and at the chunk midpoint, all 7 intervening days are standard 24-hour days.
    const CHUNK_DAYS: i64 = 7;

    while cur_ms < span.to && starts.len() < MAX_USAGE_DAYS {
        let remaining_cap = MAX_USAGE_DAYS - starts.len();
        if remaining_cap >= CHUNK_DAYS as usize
            && cur_ms
                .checked_add(CHUNK_DAYS * DAY_MS)
                .is_some_and(|end| end <= span.to)
        {
            let o_start = offset_at(ms_to_utc(cur_ms)?)?;
            let mid_ms = cur_ms + 3 * DAY_MS;
            let end_ms = cur_ms + CHUNK_DAYS * DAY_MS;
            let o_mid = offset_at(ms_to_utc(mid_ms)?)?;
            let o_end = offset_at(ms_to_utc(end_ms)?)?;
            if o_start == o_mid && o_mid == o_end {
                let next_date = cur_date
                    .checked_add(Duration::days(CHUNK_DAYS))
                    .ok_or("request_failed")?;
                let check_end = local_midnight_ms_with(next_date, offset_at)?;
                if check_end == end_ms {
                    for k in 0..CHUNK_DAYS {
                        starts.push(cur_ms + k * DAY_MS);
                    }
                    cur_date = next_date;
                    cur_ms = end_ms;
                    continue;
                }
            }
        }

        starts.push(cur_ms);
        cur_date = cur_date.next_day().ok_or("request_failed")?;
        let next_ms = local_midnight_ms_with(cur_date, offset_at)?;
        if next_ms <= cur_ms {
            return Err("request_failed");
        }
        cur_ms = next_ms;
    }

    starts.push(span.to);
    Ok(starts)
}

/// Generates local hour boundaries for a single local day (23, 24, or 25 hours across DST),
/// matching `hourStarts` in `native/desktop/preview/live-usage.ts`.
pub(super) fn hour_starts_with<F>(range: DayRange, offset_at: &F) -> Result<Vec<i64>, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let base_date = local_date_of_with(range.from, offset_at)?;
    let mut starts = Vec::with_capacity(27);
    starts.push(range.from);
    let mut last = range.from;
    for hour in 1i64..=48 {
        if last >= range.to {
            break;
        }
        let extra_days = hour.div_euclid(24);
        let h = hour.rem_euclid(24) as u8;
        let date = base_date
            .checked_add(Duration::days(extra_days))
            .ok_or("request_failed")?;
        let time = Time::from_hms(h, 0, 0).map_err(|_| "request_failed")?;
        let local = local_datetime_ms_with(PrimitiveDateTime::new(date, time), offset_at)?;
        let next = local.min(range.to);
        while next - last > HOUR_MS {
            last += HOUR_MS;
            starts.push(last);
        }
        if next > last {
            starts.push(next);
            last = next;
        }
    }
    Ok(starts)
}

pub(super) fn comparison_with<F>(
    kind: RangeKind,
    range: DayRange,
    today_ms: i64,
    now_ms: i64,
    offset_at: &F,
) -> Result<Comparison, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    if matches!(kind, RangeKind::Days365 | RangeKind::All) {
        return Ok(Comparison {
            kind: CompareKind::Since,
            from: range.from,
            to: range.to,
        });
    }
    if kind == RangeKind::Day1 {
        let from = add_days_with(today_ms, -1, offset_at)?;
        let now_utc = ms_to_utc(now_ms)?;
        let now_local = now_utc.to_offset(offset_at(now_utc)?);
        let yest_date = now_local.date().previous_day().ok_or("request_failed")?;
        let same_time = Time::from_hms(now_local.hour(), now_local.minute(), 0)
            .map_err(|_| "request_failed")?;
        let same = local_datetime_ms_with(PrimitiveDateTime::new(yest_date, same_time), offset_at)?;
        let plus_one = same.checked_add(1).ok_or("request_failed")?;
        let q_ceil =
            plus_one.div_euclid(QUARTER_MS) + i64::from(plus_one.rem_euclid(QUARTER_MS) > 0);
        let to = q_ceil
            .checked_mul(QUARTER_MS)
            .ok_or("request_failed")?
            .max(from + QUARTER_MS)
            .min(today_ms);
        return Ok(Comparison {
            kind: CompareKind::SameTime,
            from,
            to,
        });
    }
    let days = (day_starts_with(range, offset_at)?.len().saturating_sub(1)).max(1) as i64;
    if kind == RangeKind::Custom && days > 365 {
        return Ok(Comparison {
            kind: CompareKind::Since,
            from: range.from,
            to: range.to,
        });
    }
    Ok(Comparison {
        kind: CompareKind::Before,
        from: add_days_with(range.from, -days, offset_at)?,
        to: range.from,
    })
}

fn quarter_offset_with<F>(at_ms: i64, offset_at: &F) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let offset = offset_at(ms_to_utc(at_ms)?)?;
    // `whole_seconds()` is positive east of UTC, matching `-new Date(at).getTimezoneOffset() * 60`.
    let raw_minutes = f64::from(offset.whole_seconds()) / 60.0;
    let snapped = (raw_minutes / 15.0).round() as i64 * 15;
    Ok(snapped.clamp(-720, 840))
}

pub(super) fn clock_zones_with<F>(
    from: i64,
    to: i64,
    offset_at: &F,
) -> Result<Vec<ClockZone>, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let mut zones = vec![ClockZone {
        from: from.div_euclid(QUARTER_MS) * QUARTER_MS,
        offset_minutes: quarter_offset_with(from, offset_at)?,
    }];
    let mut at = from;
    while at < to && zones.len() < MAX_CLOCK_ZONES {
        let next = (at + DAY_MS).min(to);
        let current = zones.last().unwrap().offset_minutes;
        if quarter_offset_with(next, offset_at)? != current {
            let mut low = at.div_euclid(QUARTER_MS);
            let mut high = next.div_euclid(QUARTER_MS) + i64::from(next.rem_euclid(QUARTER_MS) > 0);
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                if quarter_offset_with(middle * QUARTER_MS, offset_at)? == current {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let change_at = high * QUARTER_MS;
            if change_at > zones.last().unwrap().from {
                zones.push(ClockZone {
                    from: change_at,
                    offset_minutes: quarter_offset_with(change_at, offset_at)?,
                });
            }
        }
        at = next;
    }
    Ok(zones)
}
