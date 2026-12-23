//! Built-in WAV cues and validated theme sounds. Decode and play off the UI thread.
mod decode;
use crate::{
    Workbench,
    settings::sounds::{Preset, Preview, Scenario},
};
use gpui::Context;
use std::{
    borrow::Cow,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

type Wave = Cow<'static, [u8]>;
static CURRENT: AtomicU64 = AtomicU64::new(0);
static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
static NEXT_LIVE: AtomicU64 = AtomicU64::new(0);
const COOLDOWN_MS: u64 = 250;
const HIGHLIGHT: Duration = Duration::from_millis(360);

fn live_slot(next: &AtomicU64, ms: u64) -> bool {
    next.try_update(Ordering::AcqRel, Ordering::Acquire, |available| {
        (ms >= available).then_some(ms.saturating_add(COOLDOWN_MS))
    })
    .is_ok()
}

#[cfg(windows)]
fn play(samples: Option<Wave>, sequence: u64) -> bool {
    use std::{ptr, sync::Mutex};
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    // WinMM reads SND_MEMORY after return. Keep the last successful buffer
    // alive until WinMM accepts its replacement or stops playing.
    static PLAYER: Mutex<Option<Wave>> = Mutex::new(None);
    let Ok(mut playing) = PLAYER.lock() else {
        return false;
    };
    if CURRENT.load(Ordering::Acquire) != sequence {
        return true;
    }
    let ok = unsafe {
        if let Some(samples) = &samples {
            PlaySoundW(
                samples.as_ptr().cast(),
                ptr::null_mut(),
                SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
            ) != 0
        } else {
            PlaySoundW(ptr::null(), ptr::null_mut(), 0) != 0
        }
    };
    if ok {
        *playing = samples;
    }
    ok
}

#[cfg(not(windows))]
fn play(samples: Option<Wave>, sequence: u64) -> bool {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
        time::Instant,
    };
    let Some(samples) = samples else { return true };
    let Ok(mut file) = tempfile::Builder::new().suffix(".wav").tempfile() else {
        return false;
    };
    if file.write_all(&samples).is_err() {
        return false;
    }
    // Only invoke standard system players, with a private generated file.
    #[cfg(target_os = "macos")]
    let players = ["/usr/bin/afplay"];
    #[cfg(not(target_os = "macos"))]
    let players = ["/usr/bin/pw-play", "/usr/bin/paplay", "/usr/bin/aplay"];
    for player in players {
        if CURRENT.load(Ordering::Acquire) != sequence {
            return true;
        }
        let Ok(mut child) = Command::new(player)
            .arg(file.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return true,
                Ok(Some(_)) => break,
                Ok(None)
                    if CURRENT.load(Ordering::Acquire) == sequence
                        && start.elapsed() < Duration::from_secs(16) =>
                {
                    std::thread::sleep(Duration::from_millis(16));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return CURRENT.load(Ordering::Acquire) != sequence;
                }
            }
        }
    }
    false
}

// A different window may have started a real notification since this preview began.
fn reserve_stop(current: &AtomicU64, preview: u64) -> Option<u64> {
    let stop = preview.wrapping_add(1);
    current
        .compare_exchange(preview, stop, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| stop)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Playback {
    Theme(Duration),
    Preset,
    Fallback,
    Cancelled,
    Failed,
}

fn play_cue(
    theme: Option<Arc<[u8]>>,
    builtin: &'static [u8],
    mut submit: impl FnMut(Wave) -> bool,
    cancelled: impl Fn() -> bool,
) -> Playback {
    let custom = theme.is_some();
    if let Some(data) = theme
        && let Some(decoded) = decode::decode(data, &cancelled)
        && !cancelled()
        && submit(Cow::Owned(decoded.wave))
    {
        return Playback::Theme(decoded.duration);
    }
    if cancelled() {
        Playback::Cancelled
    } else if !submit(Cow::Borrowed(builtin)) {
        Playback::Failed
    } else if custom {
        Playback::Fallback
    } else {
        Playback::Preset
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tone {
    Live,
    Test,
    Preview,
}

impl Tone {
    fn should_play(self, next: &AtomicU64, ms: u64) -> bool {
        self != Self::Live || live_slot(next, ms)
    }
}

impl Workbench {
    fn start_tone(
        &mut self,
        scenario: Scenario,
        preset: Preset,
        source_kind: Tone,
        cx: &mut Context<Self>,
    ) {
        let Some(samples) = preset.samples() else {
            return;
        };
        if !source_kind.should_play(&NEXT_LIVE, CLOCK.elapsed().as_millis() as u64) {
            return;
        }
        let preview = source_kind == Tone::Preview;
        self.settings.sound_preview = None;
        let source = self.settings.theme_sound(scenario);
        let theme = source.clone();
        let sequence = CURRENT.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let started = Instant::now();
        let playback = cx.background_executor().spawn(async move {
            play_cue(
                theme,
                samples,
                |data| play(Some(data), sequence),
                || CURRENT.load(Ordering::Acquire) != sequence,
            )
        });
        let task = cx.spawn(async move |this, cx| {
            let report = playback.await;
            if matches!(report, Playback::Failed | Playback::Fallback)
                && CURRENT.load(Ordering::Acquire) == sequence
            {
                let _ = this.update(cx, |this, cx| {
                    let message = if report == Playback::Fallback {
                        this.theme.tr(
                            "The theme sound failed. Kettu played the built-in sound instead.",
                            "主题提示音播放失败，已改用内置提示音。",
                        )
                    } else {
                        this.theme
                            .tr("Could not play the notification sound.", "无法播放提示音。")
                    };
                    this.notice(message, cx);
                });
            }
            if !preview {
                return;
            }
            // Other platforms wait for the child process. WinMM returns as
            // soon as playback starts, so retain the stop handle for the clip.
            let preset_min = Duration::from_millis(preset.duration_ms()).max(HIGHLIGHT);
            let minimum = preset_min.saturating_sub(started.elapsed());
            let remaining = match report {
                Playback::Theme(duration) if cfg!(windows) => duration.max(minimum),
                Playback::Preset | Playback::Fallback if cfg!(windows) => preset_min,
                _ => minimum,
            };
            cx.background_executor().timer(remaining).await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .settings
                    .sound_preview
                    .as_ref()
                    .is_some_and(|active| active.sequence == sequence)
                {
                    this.settings.sound_preview = None;
                    cx.notify();
                }
            });
        });
        if preview {
            self.settings.sound_preview = Some(Preview {
                scenario,
                preset,
                sequence,
                source,
                _timer: task,
            });
            cx.notify();
        } else {
            task.detach();
        }
    }

    pub(super) fn play_notification_tone(
        &mut self,
        scenario: Scenario,
        preset: Preset,
        cx: &mut Context<Self>,
    ) {
        if self.system_notifications_available() {
            self.start_tone(scenario, preset, Tone::Live, cx);
        }
    }

    pub(super) fn play_test_tone(
        &mut self,
        scenario: Scenario,
        preset: Preset,
        cx: &mut Context<Self>,
    ) {
        // The explicit test uses the preview path without selecting a sound row.
        if self.system_notifications_available() {
            self.start_tone(scenario, preset, Tone::Test, cx);
        }
    }

    pub(crate) fn stop_sound_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.settings.sound_preview.take()
            && let Some(sequence) = reserve_stop(&CURRENT, active.sequence)
        {
            let stop = cx
                .background_executor()
                .spawn(async move { play(None, sequence) });
            cx.spawn(async move |this, cx| {
                if !stop.await && CURRENT.load(Ordering::Acquire) == sequence {
                    let _ = this.update(cx, |this, cx| {
                        this.notice(
                            this.theme
                                .tr("Could not stop the notification sound.", "无法停止提示音。"),
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
    }

    pub(crate) fn preview_notification_sound(
        &mut self,
        scenario: Scenario,
        cx: &mut Context<Self>,
    ) {
        let preset = self.settings.notify_sounds[scenario];
        if !self.settings.showing_sound(scenario, preset) {
            return;
        }
        if !self.system_notifications_available() {
            self.notice(
                self.theme.tr(
                    "Connect to the local service to preview sounds.",
                    "连接本机服务后可试听提示音。",
                ),
                cx,
            );
            return;
        }
        self.start_tone(scenario, preset, Tone::Preview, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_preview_does_not_stop_a_newer_notification() {
        let playing = AtomicU64::new(42);
        assert_eq!(reserve_stop(&playing, 41), None);
        assert_eq!(playing.load(Ordering::Acquire), 42);
        assert_eq!(reserve_stop(&playing, 42), Some(43));
        assert_eq!(reserve_stop(&playing, 42), None);
    }

    #[test]
    fn explicit_test_and_preview_play_immediately_without_moving_live_cooldown() {
        let next = AtomicU64::new(0);
        assert!(Tone::Live.should_play(&next, 1));
        assert!(Tone::Test.should_play(&next, 2));
        assert!(Tone::Test.should_play(&next, 3));
        assert!(Tone::Preview.should_play(&next, 4));
        assert!(!Tone::Live.should_play(&next, COOLDOWN_MS));
        assert!(Tone::Live.should_play(&next, COOLDOWN_MS + 1));
    }

    #[test]
    fn one_live_cue_per_quarter_second() {
        let next = AtomicU64::new(0);
        assert!(live_slot(&next, 0));
        assert!(!live_slot(&next, 10));
        assert!(!live_slot(&next, 249));
        assert!(live_slot(&next, 250));
    }

    #[test]
    fn theme_cues_take_priority_with_one_explicit_preset_fallback() {
        let custom = Preset::Tink.samples().unwrap();
        let preset = Preset::Glass.samples().unwrap();
        let mut sent = Vec::new();
        let result = play_cue(
            Some(custom.into()),
            preset,
            |data| {
                sent.push(data);
                true
            },
            || false,
        );
        assert!(matches!(result, Playback::Theme(_)));
        assert_eq!(sent.as_slice(), &[custom]);
        sent.clear();
        let result = play_cue(
            Some(custom.into()),
            preset,
            |data| {
                sent.push(data);
                sent.len() == 2
            },
            || false,
        );
        assert_eq!(result, Playback::Fallback);
        assert_eq!(sent.as_slice(), &[custom, preset]);
        sent.clear();
        let result = play_cue(
            Some(Arc::from(b"bad".as_slice())),
            preset,
            |data| {
                sent.push(data);
                true
            },
            || false,
        );
        assert_eq!(result, Playback::Fallback);
        assert_eq!(sent.as_slice(), &[preset]);
        let result = play_cue(
            Some(custom.into()),
            preset,
            |_| panic!("stale cue played"),
            || true,
        );
        assert_eq!(result, Playback::Cancelled);
        assert_eq!(
            play_cue(None, preset, |_| false, || false),
            Playback::Failed
        );
    }
}
