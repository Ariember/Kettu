//! Remote host connection status badge, CPU sparkline chart, and performance
//! metrics popover for remote workspace windows (mirroring upstream
//! `host-load.tsx` / `host-load-text.ts`).
use gpui::{
    Context, Div, FontWeight, Hsla, PathBuilder, Role, div, point, prelude::*, px, relative,
};

use super::{
    RemoteConnectionStatus,
    protocol::{HostLoad, HostLoadBattery, HostLoadPower},
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

const GB_DECIMAL: u64 = 1_000_000_000;
const DISK_WARN_BYTES: u64 = 10 * GB_DECIMAL;
const DISK_CRITICAL_BYTES: u64 = 2 * GB_DECIMAL;
const BATTERY_WARN_PERCENT: f32 = 20.0;
const BATTERY_CRITICAL_PERCENT: f32 = 10.0;
const NARROW_POPOVER_WIDTH: f32 = 310.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadLevel {
    Ok,
    Warn,
    Bad,
}

impl LoadLevel {
    fn color(self, t: Theme, fallback: &'static str) -> Hsla {
        match self {
            Self::Ok => t.c(fallback),
            Self::Warn => t.c("tone-amber"),
            Self::Bad => t.c("danger"),
        }
    }
}

pub(super) fn whole_percent(value: f32) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0%".to_owned();
    }
    if value < 1.0 {
        return "<1%".to_owned();
    }
    format!("{}%", value.round() as u64)
}

pub(super) fn memory_share(load: &HostLoad) -> f32 {
    if load.memory.total == 0 {
        return 0.0;
    }
    ((load.memory.used as f64 / load.memory.total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

pub(super) fn memory_level(load: &HostLoad) -> LoadLevel {
    match load.memory.state.as_str() {
        "critical" => LoadLevel::Bad,
        "tight" => LoadLevel::Warn,
        _ => LoadLevel::Ok,
    }
}

pub(super) fn disk_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0usize;
    while unit < UNITS.len() - 1 && (value * 10.0).round() / 10.0 >= 1000.0 {
        value /= 1000.0;
        unit += 1;
    }
    let digits = if unit == 0 || value >= 100.0 { 0 } else { 1 };
    let formatted = format!("{value:.digits$}");
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed} {}", UNITS[unit])
}

pub(super) fn memory_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0usize;
    while unit < UNITS.len() - 1 && (value * 10.0).round() / 10.0 >= 1000.0 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if unit < 2 || value >= 100.0 { 0 } else { 1 };
    let formatted = format!("{value:.digits$}");
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed} {}", UNITS[unit])
}

pub(super) fn rate_text(n: Option<u64>) -> String {
    match n {
        Some(v) => format!("{}/s", disk_bytes(v)),
        None => "–".to_owned(),
    }
}

pub(super) fn disk_level(free: u64) -> LoadLevel {
    if free < DISK_CRITICAL_BYTES {
        LoadLevel::Bad
    } else if free < DISK_WARN_BYTES {
        LoadLevel::Warn
    } else {
        LoadLevel::Ok
    }
}

pub(super) fn battery_level(battery: &HostLoadBattery) -> LoadLevel {
    if !battery.on_battery {
        return LoadLevel::Ok;
    }
    let Some(pct) = battery.percent else {
        return LoadLevel::Ok;
    };
    if pct <= BATTERY_CRITICAL_PERCENT {
        LoadLevel::Bad
    } else if pct <= BATTERY_WARN_PERCENT {
        LoadLevel::Warn
    } else {
        LoadLevel::Ok
    }
}

pub(super) fn watts_text(watts: f32) -> String {
    let rounded = (watts * 10.0).round() / 10.0;
    let clean = if rounded == 0.0 { 0.0 } else { rounded };
    let formatted = format!("{clean:.1}");
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed} W")
}

/// Returns `(is_cpu_only, watts)` following upstream `primaryPowerReading`:
/// whole-system watts first, otherwise CPU package watts; never battery alone.
pub(super) fn primary_power(power: &HostLoadPower) -> Option<(bool, f32)> {
    if let Some(w) = power.system_watts.filter(|v| v.is_finite() && *v >= 0.0) {
        return Some((false, w));
    }
    if let Some(w) = power.cpu_watts.filter(|v| v.is_finite() && *v >= 0.0) {
        return Some((true, w));
    }
    None
}

/// Projects `(timestamp_ms, cpu_percent)` samples into local canvas coordinates.
pub(super) fn sparkline_points(samples: &[(i64, f32)], width: f32, height: f32) -> Vec<(f32, f32)> {
    if samples.len() < 2 || width <= 0.0 || height <= 4.0 {
        return Vec::new();
    }
    let start = samples[0].0;
    let end = samples[samples.len() - 1].0;
    let span = (end - start).max(1) as f64;
    let usable_h = (height - 4.0).max(1.0);
    samples
        .iter()
        .map(|&(at, cpu)| {
            let x = (((at - start).max(0) as f64 / span) as f32).clamp(0.0, 1.0) * width;
            let pct = if cpu.is_finite() {
                cpu.clamp(0.0, 100.0)
            } else {
                0.0
            };
            let y = height - 2.0 - (pct / 100.0) * usable_h;
            (x, y)
        })
        .collect()
}

fn memory_state_label(state: &str, t: Theme) -> Option<&'static str> {
    match state {
        "normal" => Some(t.tr("Normal", "正常")),
        "tight" => Some(t.tr("Tight", "紧张")),
        "critical" => Some(t.tr("Critical", "严重")),
        _ => None,
    }
}

fn format_minutes(minutes: u32, zh: bool) -> String {
    let h = minutes / 60;
    let m = minutes % 60;
    if h > 0 {
        if zh {
            format!("{h} 小时 {m} 分钟")
        } else {
            format!("{h}h {m}m")
        }
    } else if zh {
        format!("{m} 分钟")
    } else {
        format!("{m} min")
    }
}

fn progress_bar(value_pct: f32, fill: Hsla, t: Theme) -> Div {
    let frac = (value_pct / 100.0).clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(4.))
        .rounded(px(2.))
        .bg(t.c("bg-subtle"))
        .overflow_hidden()
        .child(div().h_full().w(relative(frac)).rounded(px(2.)).bg(fill))
}

fn cpu_sparkline(samples: Vec<(i64, f32)>, t: Theme) -> Div {
    let line_color = t.c("shell-accent");
    let fill_color = line_color.opacity(0.14);
    let baseline_color = t.c("border-subtle");
    div()
        .w_full()
        .h(px(40.))
        .mt(px(4.))
        .rounded(px(6.))
        .bg(t.c("bg-subtle"))
        .overflow_hidden()
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let ox = bounds.origin.x / px(1.0);
                    let oy = bounds.origin.y / px(1.0);
                    let w = bounds.size.width / px(1.0);
                    let h = bounds.size.height / px(1.0);
                    if w <= 2.0 || h <= 4.0 {
                        return;
                    }
                    // Midline guide at 50% CPU.
                    let mut guide = PathBuilder::stroke(px(1.0));
                    guide.move_to(point(px(ox), px(oy + h * 0.5)));
                    guide.line_to(point(px(ox + w), px(oy + h * 0.5)));
                    if let Ok(path) = guide.build() {
                        window.paint_path(path, baseline_color);
                    }

                    let pts = sparkline_points(&samples, w, h);
                    if pts.len() < 2 {
                        return;
                    }
                    let mut area = PathBuilder::fill();
                    area.move_to(point(px(ox + pts[0].0), px(oy + h)));
                    for &(x, y) in &pts {
                        area.line_to(point(px(ox + x), px(oy + y)));
                    }
                    area.line_to(point(px(ox + pts[pts.len() - 1].0), px(oy + h)));
                    area.close();
                    if let Ok(path) = area.build() {
                        window.paint_path(path, fill_color);
                    }

                    let mut line = PathBuilder::stroke(px(1.5));
                    line.move_to(point(px(ox + pts[0].0), px(oy + pts[0].1)));
                    for &(x, y) in pts.iter().skip(1) {
                        line.line_to(point(px(ox + x), px(oy + y)));
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, line_color);
                    }
                },
            )
            .size_full(),
        )
}

fn metric_card(
    glyph: &'static str,
    title: &str,
    end: Option<String>,
    value: String,
    sub: String,
    t: Theme,
) -> Div {
    col()
        .min_w_0()
        .flex_1()
        .p(px(8.))
        .gap(px(3.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(5.))
                .child(icon(glyph, 12.5, t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(title.to_owned()),
                )
                .when_some(end, |r, text| {
                    r.child(
                        div()
                            .ml_auto()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(text),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(value),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(sub),
        )
}

fn skeleton_tile(t: Theme) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .p(px(8.))
        .gap(px(6.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .h(px(10.))
                .w(relative(0.45))
                .rounded(px(4.))
                .bg(t.c("bg-subtle")),
        )
        .child(
            div()
                .h(px(16.))
                .w(relative(0.6))
                .rounded(px(4.))
                .bg(t.c("bg-subtle")),
        )
        .child(
            div()
                .h(px(10.))
                .w(relative(0.8))
                .rounded(px(4.))
                .bg(t.c("bg-subtle")),
        )
}

fn status_colors(status: RemoteConnectionStatus, t: Theme) -> (Hsla, &'static str) {
    match status {
        RemoteConnectionStatus::Online => (t.c("success"), t.tr("Live", "实时")),
        RemoteConnectionStatus::Connecting => (t.c("tone-amber"), t.tr("Connecting…", "连接中…")),
        RemoteConnectionStatus::Disconnected => (t.c("danger"), t.tr("Disconnected", "已断开")),
    }
}

impl Workbench {
    /// Compact status indicator shown inside the sidebar host switcher for remote windows:
    /// colored connection dot plus live CPU% when readings are active and space allows.
    pub(crate) fn render_remote_host_status_badge(&self, compact: bool) -> Div {
        let t = self.theme;
        let status = self.remote_connection_status();
        let (dot_color, _) = status_colors(status, t);
        let cpu_pill = (!compact && status == RemoteConnectionStatus::Online)
            .then(|| self.remote_host_load())
            .flatten()
            .map(|load| whole_percent(load.cpu.percent));

        row()
            .flex_shrink_0()
            .gap(px(5.))
            .items_center()
            .child(div().size(px(7.)).rounded(px(999.)).bg(dot_color))
            .when_some(cpu_pill, |r, pct| {
                r.child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(t.c("bg-subtle"))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(pct),
                )
            })
    }

    /// Popover content for a remote workspace window's host switcher:
    /// connection status, reconnect action, battery/power badges, CPU sparkline,
    /// memory/disk/network metrics, and narrow-width responsive layout.
    pub(crate) fn render_remote_host_popover(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let narrow = width < NARROW_POPOVER_WIDTH;
        let status = self.remote_connection_status();
        let (dot_color, status_label) = status_colors(status, t);
        let load = self.remote_host_load();
        let history = self.remote_host_load_history();
        let unsupported = self.remote_host_load_unsupported();
        let load_error = self.remote_host_load_error();

        let header = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .gap(px(6.))
            .px(px(6.))
            .py(px(4.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(self.sidebar.host_name.clone()),
                    )
                    .child(
                        row()
                            .gap(px(5.))
                            .items_center()
                            .child(div().size(px(6.5)).rounded(px(999.)).bg(dot_color))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-muted"))
                                    .child(status_label),
                            ),
                    ),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .when(status != RemoteConnectionStatus::Connecting, |r| {
                        let reconnect = status == RemoteConnectionStatus::Disconnected;
                        r.child(
                            row()
                                .id("remote-host-action")
                                .role(Role::Button)
                                .h(px(24.))
                                .px(px(8.))
                                .gap(px(4.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(if reconnect {
                                    t.c("tone-amber-edge")
                                } else {
                                    t.c("border-default")
                                })
                                .bg(if reconnect {
                                    t.c("tone-amber-fill")
                                } else {
                                    t.c("bg-app")
                                })
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if reconnect {
                                    t.c("tone-amber")
                                } else {
                                    t.c("shell-ink")
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if reconnect {
                                        this.reconnect_remote_workspace(window, cx);
                                    } else {
                                        this.watch_remote_host_load(cx);
                                    }
                                }))
                                .child(icon(
                                    "RefreshIcon",
                                    11.5,
                                    if reconnect {
                                        t.c("tone-amber")
                                    } else {
                                        t.c("shell-muted")
                                    },
                                ))
                                .child(if reconnect {
                                    t.tr("Reconnect", "重连")
                                } else {
                                    t.tr("Refresh", "刷新")
                                }),
                        )
                    })
                    .child(
                        row()
                            .id("remote-host-popover-close")
                            .role(Role::Button)
                            .size(px(24.))
                            .justify_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.close_popups();
                                this.unwatch_remote_host_load(cx);
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 12., t.c("shell-muted"))),
                    ),
            );

        let mut body = col().w_full().min_w_0().p(px(4.)).gap(px(6.)).child(header);

        if let Some(load) = load {
            let mut badges = row().w_full().flex_wrap().gap(px(6.)).px(px(6.));
            let mut has_badges = false;
            if let Some(power) = load.power.as_ref()
                && let Some((cpu_only, watts)) = primary_power(power)
            {
                has_badges = true;
                let text = if cpu_only {
                    format!("CPU {}", watts_text(watts))
                } else {
                    watts_text(watts)
                };
                badges = badges.child(
                    row()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(t.c("bg-subtle"))
                        .gap(px(4.))
                        .child(icon("Activity01Icon", 11., t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(t.c("text-secondary"))
                                .child(text),
                        ),
                );
            }
            if let Some(battery) = load.battery.as_ref() {
                has_badges = true;
                let level = battery_level(battery);
                let fg = level.color(t, "text-secondary");
                let mut parts: Vec<String> = Vec::new();
                if battery.on_battery {
                    parts.push(t.tr("On battery", "电池供电").to_owned());
                    if let Some(pct) = battery.percent {
                        parts.push(format!("{}%", pct.round() as u32));
                    }
                    if let Some(mins) = battery.minutes_left {
                        let left = format_minutes(mins, t.zh);
                        parts.push(if t.zh {
                            format!("剩余 {left}")
                        } else {
                            format!("{left} left")
                        });
                    }
                } else {
                    if let Some(pct) = battery.percent {
                        parts.push(if t.zh {
                            format!("电池 {}%", pct.round() as u32)
                        } else {
                            format!("Battery {}%", pct.round() as u32)
                        });
                    } else {
                        parts.push(t.tr("Battery", "电池").to_owned());
                    }
                    parts.push(
                        if battery.charging {
                            t.tr("Charging", "充电中")
                        } else {
                            t.tr("Plugged in", "已接电源")
                        }
                        .to_owned(),
                    );
                }
                badges = badges.child(
                    row()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(t.c("bg-subtle"))
                        .gap(px(4.))
                        .child(icon("Clock01Icon", 11., fg))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(fg)
                                .child(parts.join(" · ")),
                        ),
                );
            }
            if has_badges {
                body = body.child(badges);
            }
        }

        match status {
            RemoteConnectionStatus::Disconnected => {
                let reason = self.remote_disconnect_reason().unwrap_or_else(|| {
                    t.tr(
                        "Connection to this remote host was lost.",
                        "与该远端主机的连接已断开。",
                    )
                });
                body = body.child(
                    col()
                        .w_full()
                        .p(px(10.))
                        .gap(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("tone-amber-fill"))
                        .border_1()
                        .border_color(t.c("tone-amber-edge"))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(icon("AlertCircleIcon", 14., t.c("tone-amber")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.5))
                                        .text_color(t.c("composer-ink"))
                                        .child(reason.to_owned()),
                                ),
                        )
                        .child(
                            row()
                                .id("remote-host-reconnect-primary")
                                .role(Role::Button)
                                .h(px(28.))
                                .px(px(10.))
                                .gap(px(5.))
                                .justify_center()
                                .rounded(px(7.))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("tone-amber-edge"))
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("tone-amber"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reconnect_remote_workspace(window, cx);
                                }))
                                .child(icon("RefreshIcon", 12., t.c("tone-amber")))
                                .child(t.tr("Reconnect remote host", "重新连接远端主机")),
                        ),
                );
            }
            RemoteConnectionStatus::Online if unsupported => {
                body = body.child(
                    row()
                        .w_full()
                        .p(px(10.))
                        .gap(px(7.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "This host runs an older Kettu build that does not report live load.",
                                    "该主机运行较旧版本的 Kettu，暂不支持实时负载上报。",
                                )),
                        ),
                );
            }
            _ => {
                if let Some(load) = load {
                    let cpu_sub = if load.container == Some(true) {
                        if t.zh {
                            format!("{} 核容器配额", load.cpu.cores)
                        } else {
                            format!("{} cores limit", load.cpu.cores)
                        }
                    } else if t.zh {
                        format!("{} 核", load.cpu.cores)
                    } else {
                        format!("{} cores", load.cpu.cores)
                    };
                    let cpu_tile = metric_card(
                        "Activity01Icon",
                        t.tr("CPU", "CPU"),
                        None,
                        whole_percent(load.cpu.percent),
                        cpu_sub,
                        t,
                    )
                    .child(cpu_sparkline(history.to_vec(), t));

                    let mem_pct = memory_share(load);
                    let mem_level = memory_level(load);
                    let mut mem_sub = format!(
                        "{} / {}",
                        memory_bytes(load.memory.used),
                        memory_bytes(load.memory.total)
                    );
                    if let Some(state_label) = memory_state_label(&load.memory.state, t) {
                        mem_sub.push_str(" · ");
                        mem_sub.push_str(state_label);
                    }
                    let mem_tile = metric_card(
                        "Layers01Icon",
                        t.tr("Memory", "内存"),
                        None,
                        whole_percent(mem_pct),
                        mem_sub,
                        t,
                    )
                    .child(progress_bar(
                        mem_pct,
                        mem_level.color(t, "shell-accent"),
                        t,
                    ));

                    let (disk_val, disk_sub, disk_name, disk_pct_bar) =
                        if let Some(disk) = load.disk.as_ref() {
                            let used_pct = if disk.total > 0 {
                                ((disk.total.saturating_sub(disk.free) as f64 / disk.total as f64)
                                    * 100.0)
                                    .clamp(0.0, 100.0) as f32
                            } else {
                                0.0
                            };
                            let val = if t.zh {
                                format!("{} 可用", disk_bytes(disk.free))
                            } else {
                                format!("{} free", disk_bytes(disk.free))
                            };
                            let sub = if t.zh {
                                format!(
                                    "共 {} · 读 {} · 写 {}",
                                    disk_bytes(disk.total),
                                    rate_text(load.io.as_ref().map(|i| i.read_per_second)),
                                    rate_text(load.io.as_ref().map(|i| i.write_per_second)),
                                )
                            } else {
                                format!(
                                    "of {} · R {} · W {}",
                                    disk_bytes(disk.total),
                                    rate_text(load.io.as_ref().map(|i| i.read_per_second)),
                                    rate_text(load.io.as_ref().map(|i| i.write_per_second)),
                                )
                            };
                            (
                                val,
                                sub,
                                Some(disk.name.clone()),
                                Some((used_pct, disk_level(disk.free))),
                            )
                        } else {
                            ("–".to_owned(), "–".to_owned(), None, None)
                        };
                    let disk_tile = metric_card(
                        "Folder01Icon",
                        t.tr("Disk", "磁盘"),
                        disk_name,
                        disk_val,
                        disk_sub,
                        t,
                    )
                    .when_some(disk_pct_bar, |tile, (pct, lvl)| {
                        tile.child(progress_bar(pct, lvl.color(t, "shell-muted"), t))
                    });

                    let net_val = format!(
                        "↓ {}  ↑ {}",
                        rate_text(load.network.as_ref().map(|n| n.receive_per_second)),
                        rate_text(load.network.as_ref().map(|n| n.send_per_second)),
                    );
                    let net_tile = metric_card(
                        "ArrowUpDownIcon",
                        t.tr("Network", "网络"),
                        None,
                        net_val,
                        t.tr("Host throughput", "主机吞吐速率").to_owned(),
                        t,
                    );

                    if narrow {
                        body = body
                            .child(cpu_tile)
                            .child(mem_tile)
                            .child(disk_tile)
                            .child(net_tile);
                    } else {
                        body = body
                            .child(row().w_full().gap(px(6.)).child(cpu_tile).child(mem_tile))
                            .child(row().w_full().gap(px(6.)).child(disk_tile).child(net_tile));
                    }
                } else if let Some(err) = load_error {
                    body = body.child(
                        row()
                            .w_full()
                            .p(px(8.))
                            .gap(px(6.))
                            .rounded(px(8.))
                            .bg(t.c("tone-amber-fill"))
                            .border_1()
                            .border_color(t.c("tone-amber-edge"))
                            .child(icon("AlertCircleIcon", 13.5, t.c("tone-amber")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .text_color(t.c("composer-ink"))
                                    .child(crate::host::live::label(err, t)),
                            ),
                    );
                } else if narrow {
                    body = body.child(skeleton_tile(t)).child(skeleton_tile(t));
                } else {
                    body = body
                        .child(
                            row()
                                .w_full()
                                .gap(px(6.))
                                .child(skeleton_tile(t))
                                .child(skeleton_tile(t)),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(px(6.))
                                .child(skeleton_tile(t))
                                .child(skeleton_tile(t)),
                        );
                }
            }
        }

        body.child(
            div()
                .px(px(6.))
                .pt(px(2.))
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Live telemetry streams every 2s while this panel is open.",
                    "此面板打开期间每 2 秒更新实时负载，关闭后自动停止订阅。",
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::remote::protocol::{HostLoadCpu, HostLoadMemory};

    fn sample_load(cpu: f32, used: u64, total: u64, state: &str) -> HostLoad {
        HostLoad {
            at: 10_000,
            cpu: HostLoadCpu {
                percent: cpu,
                cores: 8,
            },
            memory: HostLoadMemory {
                used,
                total,
                state: state.to_owned(),
            },
            disk: None,
            io: None,
            network: None,
            battery: None,
            power: None,
            container: None,
        }
    }

    #[test]
    fn percent_and_byte_formatters_match_upstream_host_load_text() {
        assert_eq!(whole_percent(0.0), "0%");
        assert_eq!(whole_percent(0.4), "<1%");
        assert_eq!(whole_percent(42.6), "43%");
        assert_eq!(disk_bytes(500), "500 B");
        assert_eq!(disk_bytes(6_400_000_000), "6.4 GB");
        assert_eq!(disk_bytes(994_000_000_000), "994 GB");
        assert_eq!(memory_bytes(820 * 1024 * 1024), "820 MB");
        assert_eq!(memory_bytes(16 * 1024 * 1024 * 1024), "16 GB");
        assert_eq!(rate_text(None), "–");
        assert_eq!(rate_text(Some(12_000_000)), "12 MB/s");
        assert_eq!(watts_text(10.34), "10.3 W");
        assert_eq!(watts_text(30.0), "30 W");
    }

    #[test]
    fn threshold_levels_and_primary_power_selection_match_upstream() {
        assert_eq!(
            memory_level(&sample_load(10.0, 1, 2, "normal")),
            LoadLevel::Ok
        );
        assert_eq!(
            memory_level(&sample_load(10.0, 1, 2, "tight")),
            LoadLevel::Warn
        );
        assert_eq!(
            memory_level(&sample_load(10.0, 1, 2, "critical")),
            LoadLevel::Bad
        );

        assert_eq!(disk_level(12 * GB_DECIMAL), LoadLevel::Ok);
        assert_eq!(disk_level(5 * GB_DECIMAL), LoadLevel::Warn);
        assert_eq!(disk_level(GB_DECIMAL), LoadLevel::Bad);

        assert_eq!(
            battery_level(&HostLoadBattery {
                percent: Some(15.0),
                charging: false,
                on_battery: true,
                minutes_left: Some(45),
            }),
            LoadLevel::Warn
        );
        assert_eq!(
            battery_level(&HostLoadBattery {
                percent: Some(8.0),
                charging: false,
                on_battery: true,
                minutes_left: Some(15),
            }),
            LoadLevel::Bad
        );
        assert_eq!(
            battery_level(&HostLoadBattery {
                percent: Some(8.0),
                charging: true,
                on_battery: false,
                minutes_left: None,
            }),
            LoadLevel::Ok
        );

        assert_eq!(
            primary_power(&HostLoadPower {
                system_watts: Some(18.5),
                cpu_watts: Some(9.2),
                battery_watts: Some(5.0),
                battery_state: Some("discharging".into()),
            }),
            Some((false, 18.5))
        );
        assert_eq!(
            primary_power(&HostLoadPower {
                system_watts: None,
                cpu_watts: Some(9.2),
                battery_watts: Some(5.0),
                battery_state: None,
            }),
            Some((true, 9.2))
        );
        assert_eq!(
            primary_power(&HostLoadPower {
                system_watts: None,
                cpu_watts: None,
                battery_watts: Some(5.0),
                battery_state: None,
            }),
            None
        );
    }

    #[test]
    fn sparkline_points_scale_and_clamp_cpu_samples() {
        assert!(sparkline_points(&[], 160.0, 40.0).is_empty());
        assert!(sparkline_points(&[(1_000, 20.0)], 160.0, 40.0).is_empty());
        let pts = sparkline_points(&[(1_000, 0.0), (2_000, 50.0), (3_000, 120.0)], 100.0, 44.0);
        assert_eq!(pts.len(), 3);
        assert!((pts[0].0 - 0.0).abs() < 0.01);
        assert!((pts[0].1 - 42.0).abs() < 0.01);
        assert!((pts[1].0 - 50.0).abs() < 0.01);
        assert!((pts[1].1 - 22.0).abs() < 0.01);
        assert!((pts[2].0 - 100.0).abs() < 0.01);
        assert!((pts[2].1 - 2.0).abs() < 0.01);
    }
}
