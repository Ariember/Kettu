//! Claude log scans and database reconciliation use the same session-level
//! context-spike detector, including spikes with nonzero reported output.
use super::common::canonical_model;
use std::collections::HashMap;

pub(crate) const SPIKE_MIN: i64 = 20_000;
const MIN_CACHE: i64 = 10_000;
const TRAILING_MIN: i64 = 50_000;

#[derive(Clone, Copy)]
pub(crate) struct Observation<'a> {
    pub model: &'a str,
    pub at: i64,
    pub input: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub unknown: bool,
}

impl Observation<'_> {
    fn context(self) -> f64 {
        self.input as f64 + self.cache_read as f64 + self.cache_write as f64
    }
}

pub(crate) fn detect<'a, T: 'a>(
    messages: &'a [T],
    project: impl Fn(&'a T) -> Observation<'a>,
) -> Vec<bool> {
    let mut by_model: HashMap<String, Vec<usize>> = HashMap::new();
    let mut unknown = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        let row = project(message);
        by_model
            .entry(canonical_model(row.model))
            .or_default()
            .push(index);
        unknown.push(row.unknown);
    }
    for mut indices in by_model.into_values() {
        indices.sort_by_key(|&i| project(&messages[i]).at);
        let mut previous = Vec::with_capacity(indices.len());
        let mut last_cache = 0;
        for &i in &indices {
            previous.push(last_cache);
            if !unknown[i] {
                last_cache = project(&messages[i]).cache_read;
            }
        }
        // Work backwards so consecutive spikes compare to the next normal row.
        let mut next: Option<Observation<'_>> = None;
        for (&i, prior_cache) in indices.iter().zip(previous).rev() {
            if unknown[i] {
                continue;
            }
            let row = project(&messages[i]);
            if let Some(later) = next {
                let preserved = |cache: i64| {
                    cache >= MIN_CACHE && later.cache_read as f64 >= cache as f64 * 0.8
                };
                if (preserved(row.cache_read) || preserved(prior_cache))
                    && row.input >= SPIKE_MIN
                    && row.input as f64 > later.context() * 1.5
                    && row.input as f64 > later.input as f64 * 4.0
                {
                    unknown[i] = true;
                    continue;
                }
            }
            next = Some(row);
        }

        let mut last: Option<Observation<'_>> = None;
        let mut after_unknown = false;
        for i in indices {
            if unknown[i] {
                after_unknown = true;
                continue;
            }
            let row = project(&messages[i]);
            if let Some(prior) = last
                && after_unknown
                && row.input >= TRAILING_MIN
                && row.input as f64 > prior.context() * 2.0
                && row.cache_read >= MIN_CACHE
                && row.cache_read as f64 >= prior.cache_read as f64 * 0.8
                && row.cache_read as f64 <= prior.context().max(1.0) * 1.25
            {
                unknown[i] = true;
                continue;
            }
            last = Some(row);
            after_unknown = false;
        }
    }
    unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: i64, input: i64) -> Observation<'static> {
        Observation {
            model: "claude-opus-4",
            at,
            input,
            cache_read: 20_000,
            cache_write: 0,
            unknown: false,
        }
    }

    #[test]
    fn later_normal_context_reclassifies_a_spike_without_crossing_models() {
        let mut messages = vec![sample(1, 100), sample(2, 60_000)];
        let classify = |rows: &[Observation<'static>]| detect(rows, |row| *row);
        assert_eq!(classify(&messages), [false, false]);
        messages.push(Observation {
            model: "claude-sonnet-4",
            ..sample(3, 200)
        });
        assert_eq!(classify(&messages), [false, false, false]);
        messages.push(sample(4, 200));
        assert_eq!(classify(&messages), [false, true, false, false]);
        messages[3].cache_read = 0;
        assert_eq!(classify(&messages), [false, false, false, false]);
    }

    #[test]
    fn trailing_spikes_follow_explicit_unknowns_in_time_order() {
        let rows = [
            sample(3, 80_000),
            sample(1, 100),
            Observation {
                unknown: true,
                ..sample(2, 0)
            },
        ];
        assert_eq!(detect(&rows, |row| *row), [true, false, true]);
    }
}
