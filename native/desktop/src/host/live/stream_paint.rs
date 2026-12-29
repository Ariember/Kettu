//! Host frames always update the replica in order. Only defer the repaint,
//! so input and permission actions can still read the latest state.
use super::{Status, Summary, Workbench};
use gpui::{Context, Task};
use std::time::{Duration, Instant};

const GAP: Duration = Duration::from_millis(200);

impl Summary {
    pub(in crate::host) fn is_streaming(&self, app: &Workbench) -> bool {
        self.status == Status::Running
            && self.permission_count == 0
            && self.archived_at.is_none()
            && app
                .live
                .as_ref()
                .and_then(|live| live.rows.get(&self.id))
                .and_then(|&id| app.sessions.get(id))
                .is_some_and(|row| {
                    row.running
                        && !row.waiting
                        && !row.archived
                        && row.live.agent_id == self.agent_id
                })
    }
}

#[derive(Default)]
pub(crate) struct StreamPaint {
    last: Option<Instant>,
    full: bool,
    timer: Option<Task<()>>,
}

impl StreamPaint {
    fn request(&mut self, now: Instant, full: bool) -> Duration {
        self.full |= full;
        self.last.map_or(Duration::ZERO, |last| {
            GAP.saturating_sub(now.saturating_duration_since(last))
        })
    }

    pub(in crate::host) fn clear_pending(&mut self) {
        self.full = false;
        self.timer = None;
    }

    fn flush(&mut self, now: Instant) -> bool {
        self.last = Some(now);
        let full = self.full;
        self.clear_pending();
        full
    }
}

impl Workbench {
    pub(in crate::host) fn redraw_stream(&mut self, full: bool, cx: &mut Context<Self>) {
        let delay = self
            .stream_paint
            .request(cx.background_executor().now(), full);
        if delay.is_zero() {
            self.flush_stream_paint(cx);
        } else if self.stream_paint.timer.is_none() {
            let timer = cx.background_executor().timer(delay);
            self.stream_paint.timer = Some(cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |app, cx| app.flush_stream_paint(cx));
            }));
        }
    }

    fn flush_stream_paint(&mut self, cx: &mut Context<Self>) {
        if self.stream_paint.flush(cx.background_executor().now()) {
            cx.notify();
        } else {
            self.redraw_chat(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_frame_is_immediate_and_a_summary_upgrades_the_next_chat_frame() {
        let mut pace = StreamPaint::default();
        let start = Instant::now();
        assert!(pace.request(start, false).is_zero());
        assert!(!pace.flush(start));
        assert_eq!(
            pace.request(start + Duration::from_millis(20), true),
            Duration::from_millis(180)
        );
        assert_eq!(
            pace.request(start + Duration::from_millis(180), false),
            Duration::from_millis(20)
        );
        assert!(pace.flush(start + GAP));
        assert!(pace.request(start + GAP * 2, false).is_zero());
        assert!(!pace.flush(start + GAP * 2));
    }

    #[test]
    fn immediate_host_frame_clears_the_pending_sidebar_refresh() {
        let mut pace = StreamPaint::default();
        let start = Instant::now();
        pace.flush(start);
        pace.request(start, true);
        pace.clear_pending();
        assert!(!pace.flush(start + GAP));
    }
}
