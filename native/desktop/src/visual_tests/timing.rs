//! GPUI attributes only key events that invalidate a view during dispatch
//! to the input profiler. Simulated IME commits happen after dispatch. Sample
//! those separately through the paint pass containing the updated draft.
use crate::Workbench;
use gpui::{AnyElement, App, canvas, prelude::*, px};
use std::{cell::RefCell, time::Instant};

#[derive(Default)]
struct Samples {
    pending: Vec<(usize, Instant)>,
    millis: Vec<f64>,
}
thread_local! {
    static SAMPLES:RefCell<Samples>=RefCell::default();
}

pub(super) fn key(expected_ascii_len: usize) {
    SAMPLES.with_borrow_mut(|s| s.pending.push((expected_ascii_len, Instant::now())));
}

pub(crate) fn paint_sample(app: &Workbench, cx: &App) -> Option<AnyElement> {
    if SAMPLES.with_borrow(|s| s.pending.is_empty()) {
        return None;
    }
    let len = app.composer.value(cx).len();
    Some(
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                let now = Instant::now();
                SAMPLES.with_borrow_mut(|s| {
                    let Samples { pending, millis } = s;
                    pending.retain(|(expected, start)| {
                        if *expected > len {
                            return true;
                        }
                        millis.push(now.duration_since(*start).as_secs_f64() * 1000.);
                        false
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size(px(1.))
        .into_any_element(),
    )
}

pub(super) fn complete() -> bool {
    SAMPLES.with_borrow(|s| s.pending.is_empty())
}

pub(super) fn take() -> serde_json::Value {
    let mut samples = SAMPLES.take().millis;
    samples.sort_by(f64::total_cmp);
    let value = |quantile: f64| {
        samples
            .get(((samples.len() as f64 * quantile).ceil() as usize).saturating_sub(1))
            .copied()
    };
    serde_json::json!({
        "samples":samples.len(), "p50Ms":value(0.5), "p95Ms":value(0.95),
    })
}
