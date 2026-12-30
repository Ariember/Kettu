//! Platform-independent window geometry persistence, display-aware placement,
//! and startup restoration for GPUI desktop windows.
//!
//! Mirrors upstream `src/main/window-bounds.ts` and `WindowStateStore` in
//! `src/main/window.ts` while keeping demo, `--test-host`, visual-test, and
//! isolated preview scenes strictly off disk (never touching real user profiles).

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{App, Bounds, Context, DisplayId, Pixels, Task, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

use crate::Workbench;

/// Default unmaximized window size in logical pixels (matching upstream `DEFAULT_WINDOW_SIZE`).
pub(crate) const DEFAULT_WINDOW_SIZE: Size = Size {
    width: 1280.0,
    height: 820.0,
};

/// Minimum window size in logical pixels (matching upstream `MIN_WINDOW_SIZE`).
pub(crate) const MIN_WINDOW_SIZE: Size = Size {
    width: 640.0,
    height: 600.0,
};

/// File name inside the GPUI profile directory (matching upstream `window-state.json`).
pub(crate) const WINDOW_STATE_FILE: &str = "window-state.json";

/// Profile lock file created by `live-service.ts::lockProfile`. Never populate an
/// uninitialized profile directory before this file exists, or `lockProfile` will
/// treat the directory as non-empty foreign data and refuse to start.
pub(crate) const PROFILE_LOCK_FILE: &str = "gpui-lock.sqlite";

const WINDOW_STATE_VERSION: u32 = 1;
const MAX_STATE_FILE_BYTES: u64 = 16 * 1024;
const CAPTURE_DEBOUNCE: Duration = Duration::from_millis(120);

// How much of the title bar strip must stay on a display for a saved position to be reused.
const VISIBLE_STRIP_WIDTH: f64 = 100.0;
const VISIBLE_STRIP_HEIGHT: f64 = 20.0;
const VISIBLE_STRIP_DEPTH: f64 = 40.0;
const POSITION_DRIFT_TOLERANCE: f64 = 2.0;

// Logical pixel step when cascading secondary local/remote windows.
const CASCADE_STEP: f64 = 28.0;
const CASCADE_MARGIN: f64 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Size {
    pub(crate) width: f64,
    pub(crate) height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Rect {
    pub(crate) fn from_gpui(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: f64::from(bounds.origin.x.as_f32()),
            y: f64::from(bounds.origin.y.as_f32()),
            width: f64::from(bounds.size.width.as_f32()),
            height: f64::from(bounds.size.height.as_f32()),
        }
    }

    pub(crate) fn to_gpui(self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.x as f32), px(self.y as f32)),
            size(px(self.width as f32), px(self.height as f32)),
        )
    }

    pub(crate) fn size(self) -> Size {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SavedWindowState {
    pub(crate) bounds: Rect,
    pub(crate) maximized: bool,
    /// Last observed display scale factor (for diagnostics & DPI-change awareness).
    pub(crate) scale_factor: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlacedBounds {
    pub(crate) x: Option<f64>,
    pub(crate) y: Option<f64>,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WindowPlacement {
    pub(crate) bounds: PlacedBounds,
    pub(crate) maximized: bool,
    /// Index into the supplied `work_areas` slice when anchored to a connected display.
    pub(crate) display_index: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CaptureWindowStateInput<'a> {
    pub(crate) current_bounds: Rect,
    pub(crate) normal_bounds: Rect,
    pub(crate) last_normal_bounds: Option<Rect>,
    pub(crate) maximized: bool,
    pub(crate) work_areas: &'a [Rect],
    pub(crate) is_macos: bool,
    pub(crate) min: Size,
    pub(crate) scale_factor: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CaptureWindowStateResult {
    pub(crate) state: SavedWindowState,
    pub(crate) next_last_normal_bounds: Rect,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WindowStateFile {
    version: u32,
    bounds: Rect,
    maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale_factor: Option<f64>,
}

fn overlap(a: Rect, b: Rect) -> Size {
    let width = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let height = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    Size {
        width: width.max(0.0),
        height: height.max(0.0),
    }
}

fn overlap_area(a: Rect, b: Rect) -> f64 {
    let ov = overlap(a, b);
    ov.width * ov.height
}

fn clamp_size(wanted: Size, area: Rect, min: Size) -> Size {
    // On extreme HiDPI scaling where a display's logical work area is smaller than `min`,
    // cap the lower bound to the display work area so the window never overflows off-screen.
    let eff_min_w = min.width.min(area.width.max(1.0));
    let eff_min_h = min.height.min(area.height.max(1.0));
    Size {
        width: wanted.width.min(area.width).max(eff_min_w),
        height: wanted.height.min(area.height).max(eff_min_h),
    }
}

fn clamp_f64(value: f64, low: f64, high: f64) -> f64 {
    value.min(high).max(low)
}

pub(crate) fn round_rect(rect: Rect) -> Rect {
    Rect {
        x: rect.x.round(),
        y: rect.y.round(),
        width: rect.width.round(),
        height: rect.height.round(),
    }
}

fn valid_scale_factor(scale: Option<f64>) -> Option<f64> {
    scale
        .filter(|s| s.is_finite() && *s > 0.0 && *s <= 16.0)
        .map(|s| (s * 100.0).round() / 100.0)
}

/// Index of the display work area that contains the largest portion of `rect`,
/// or `None` when `rect` does not intersect any connected display.
pub(crate) fn matching_work_area(rect: Rect, work_areas: &[Rect]) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut best_area = 0.0;
    for (idx, &area) in work_areas.iter().enumerate() {
        let area_overlap = overlap_area(rect, area);
        if area_overlap > best_area {
            best_area = area_overlap;
            best = Some(idx);
        }
    }
    best
}

/// Fits saved `bounds` inside `home`, keeping cross-monitor spanning positions when both
/// ends of the title bar remain visible on connected displays.
fn fit_into(home_idx: usize, bounds: Rect, work_areas: &[Rect], min: Size) -> Rect {
    let home = work_areas[home_idx];
    let sz = clamp_size(bounds.size(), home, min);
    let kept = Rect {
        x: bounds.x,
        y: home.y.max(bounds.y),
        width: sz.width,
        height: sz.height,
    };
    let spans = work_areas
        .iter()
        .enumerate()
        .any(|(idx, &area)| idx != home_idx && overlap_area(kept, area) > 0.0);
    let title_bar_visible = [kept.x, kept.x + kept.width - 1.0].into_iter().all(|x| {
        let end = Rect {
            x,
            y: kept.y,
            width: 1.0,
            height: VISIBLE_STRIP_DEPTH,
        };
        work_areas.iter().any(|&area| {
            let visible = overlap(end, area);
            visible.width > 0.0 && visible.height >= VISIBLE_STRIP_HEIGHT
        })
    });
    if spans && title_bar_visible {
        return kept;
    }
    Rect {
        x: clamp_f64(bounds.x, home.x, home.x.max(home.x + home.width - sz.width)),
        y: clamp_f64(
            bounds.y,
            home.y,
            home.y.max(home.y + home.height - sz.height),
        ),
        width: sz.width,
        height: sz.height,
    }
}

/// Computes startup placement from optional saved state and current display work areas.
/// Mirrors upstream `placeWindow` including negative-x side monitors, macOS menu bar/notch
/// drift fallback, and clean fallback to `primary` when a saved monitor is disconnected.
pub(crate) fn place_window(
    saved: Option<&SavedWindowState>,
    work_areas: &[Rect],
    primary: Rect,
    defaults: Size,
    min: Size,
) -> WindowPlacement {
    let Some(saved) = saved else {
        let sz = clamp_size(defaults, primary, min);
        return WindowPlacement {
            bounds: PlacedBounds {
                x: None,
                y: None,
                width: sz.width,
                height: sz.height,
            },
            maximized: false,
            display_index: None,
        };
    };

    let bounds = saved.bounds;
    let strip = Rect {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: VISIBLE_STRIP_DEPTH,
    };
    let min_visible_width = VISIBLE_STRIP_WIDTH.min(bounds.width);

    let mut home_idx: Option<usize> = None;
    let mut best_body_area = -1.0;
    let mut best_strip_area = -1.0;
    for (idx, &area) in work_areas.iter().enumerate() {
        let visible = overlap(strip, area);
        if visible.width < min_visible_width || visible.height < VISIBLE_STRIP_HEIGHT {
            continue;
        }
        let body_area = overlap_area(bounds, area);
        let strip_area = visible.width * visible.height;
        if body_area > best_body_area
            || (body_area == best_body_area && strip_area > best_strip_area)
        {
            home_idx = Some(idx);
            best_body_area = body_area;
            best_strip_area = strip_area;
        }
    }

    if let Some(idx) = home_idx {
        let fitted = fit_into(idx, bounds, work_areas, min);
        return WindowPlacement {
            bounds: PlacedBounds {
                x: Some(fitted.x),
                y: Some(fitted.y),
                width: fitted.width,
                height: fitted.height,
            },
            maximized: saved.maximized,
            display_index: Some(idx),
        };
    }

    // Fallback for windows whose body sits on a still-connected monitor while the top edge
    // drifted above a menu bar or notch (e.g. y=0 when workArea.y is 25-38px on macOS).
    if let Some(idx) = matching_work_area(bounds, work_areas) {
        let body_visible = overlap(bounds, work_areas[idx]);
        if body_visible.width >= min_visible_width
            && body_visible.height >= VISIBLE_STRIP_DEPTH.min(bounds.height)
        {
            let fitted = fit_into(idx, bounds, work_areas, min);
            return WindowPlacement {
                bounds: PlacedBounds {
                    x: Some(fitted.x),
                    y: Some(fitted.y),
                    width: fitted.width,
                    height: fitted.height,
                },
                maximized: saved.maximized,
                display_index: Some(idx),
            };
        }
    }

    let sz = clamp_size(bounds.size(), primary, min);
    WindowPlacement {
        bounds: PlacedBounds {
            x: None,
            y: None,
            width: sz.width,
            height: sz.height,
        },
        maximized: saved.maximized,
        display_index: None,
    }
}

/// Captures the next state to persist on move, resize, maximize, or close.
/// Mirrors upstream `captureWindowState` including macOS zoomed-window normal-bounds handling
/// and cross-display re-anchoring when maximized on a different monitor.
pub(crate) fn capture_window_state(input: CaptureWindowStateInput<'_>) -> CaptureWindowStateResult {
    let current = round_rect(input.current_bounds);
    let scale_factor = valid_scale_factor(input.scale_factor);
    if !input.maximized {
        return CaptureWindowStateResult {
            state: SavedWindowState {
                bounds: current,
                maximized: false,
                scale_factor,
            },
            next_last_normal_bounds: current,
        };
    }

    let preferred = if input.is_macos {
        input
            .last_normal_bounds
            .filter(|r| r.is_valid())
            .or_else(|| {
                input
                    .normal_bounds
                    .is_valid()
                    .then_some(input.normal_bounds)
            })
    } else {
        input
            .normal_bounds
            .is_valid()
            .then_some(input.normal_bounds)
            .or_else(|| input.last_normal_bounds.filter(|r| r.is_valid()))
    };
    let candidate = preferred.map_or(current, round_rect);
    let current_home_idx = matching_work_area(current, input.work_areas);
    if current_home_idx.is_none()
        || matching_work_area(candidate, input.work_areas) == current_home_idx
    {
        return CaptureWindowStateResult {
            state: SavedWindowState {
                bounds: candidate,
                maximized: true,
                scale_factor,
            },
            next_last_normal_bounds: candidate,
        };
    }

    let home = input.work_areas[current_home_idx.expect("checked above")];
    let sz = clamp_size(candidate.size(), home, input.min);
    let anchored = Rect {
        x: (home.x + (home.width - sz.width) / 2.0).round(),
        y: (home.y + (home.height - sz.height) / 2.0).round(),
        width: sz.width,
        height: sz.height,
    };
    CaptureWindowStateResult {
        state: SavedWindowState {
            bounds: anchored,
            maximized: true,
            scale_factor,
        },
        next_last_normal_bounds: anchored,
    }
}

/// Whether `actual` drifted onto a different display or position than `expected`.
#[allow(dead_code)]
pub(crate) fn bounds_need_reapply(
    actual: Rect,
    expected: &PlacedBounds,
    work_areas: &[Rect],
) -> bool {
    let (Some(x), Some(y)) = (expected.x, expected.y) else {
        return false;
    };
    let target = Rect {
        x,
        y,
        width: expected.width,
        height: expected.height,
    };
    let expected_home = matching_work_area(target, work_areas);
    let actual_home = matching_work_area(actual, work_areas);
    if expected_home.is_some() && actual_home != expected_home {
        return true;
    }
    (actual.x - target.x).abs() > POSITION_DRIFT_TOLERANCE
        || (actual.y - target.y).abs() > POSITION_DRIFT_TOLERANCE
}

/// Computes cascaded bounds for opening an additional independent window without stacking
/// invisibly on top of `anchor`, clamped inside `work_area`.
pub(crate) fn cascade_rect(anchor: Rect, work_area: Rect, step_index: usize, min: Size) -> Rect {
    let sz = clamp_size(anchor.size(), work_area, min);
    let offset = CASCADE_STEP * (step_index.max(1) as f64);
    let max_x = work_area.x + (work_area.width - sz.width).max(0.0);
    let max_y = work_area.y + (work_area.height - sz.height).max(0.0);
    let mut x = anchor.x + offset;
    let mut y = anchor.y + offset;
    if x > max_x || y > max_y {
        x = (work_area.x + CASCADE_MARGIN).min(max_x);
        y = (work_area.y + CASCADE_MARGIN).min(max_y);
    }
    round_rect(Rect {
        x: clamp_f64(x, work_area.x, max_x),
        y: clamp_f64(y, work_area.y, max_y),
        width: sz.width,
        height: sz.height,
    })
}

/// Parses `window-state.json` text (compatible with upstream v1 schema), returning `None`
/// on malformed, non-finite, zero/negative size, or unsupported-version payloads.
pub(crate) fn parse_window_state(raw_json: &str) -> Option<SavedWindowState> {
    let parsed: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    let obj = parsed.as_object()?;
    if obj.get("version")?.as_u64()? != u64::from(WINDOW_STATE_VERSION) {
        return None;
    }
    let bounds_obj = obj.get("bounds")?.as_object()?;
    let x = bounds_obj.get("x")?.as_f64()?;
    let y = bounds_obj.get("y")?.as_f64()?;
    let width = bounds_obj.get("width")?.as_f64()?;
    let height = bounds_obj.get("height")?.as_f64()?;
    let maximized = obj.get("maximized")?.as_bool()?;
    let raw = Rect {
        x,
        y,
        width,
        height,
    };
    if !raw.is_valid() {
        return None;
    }
    let rounded = round_rect(raw);
    if !rounded.is_valid() {
        return None;
    }
    let scale_factor = match obj.get("scaleFactor") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(valid_scale_factor(v.as_f64())?),
    };
    Some(SavedWindowState {
        bounds: rounded,
        maximized,
        scale_factor,
    })
}

/// Serializes `SavedWindowState` in upstream v1 `window-state.json` format.
pub(crate) fn serialize_window_state(state: &SavedWindowState) -> Option<String> {
    if !state.bounds.is_valid() {
        return None;
    }
    let file = WindowStateFile {
        version: WINDOW_STATE_VERSION,
        bounds: round_rect(state.bounds),
        maximized: state.maximized,
        scale_factor: valid_scale_factor(state.scale_factor),
    };
    serde_json::to_string_pretty(&file).ok()
}

/// Platform app-data parent directory matching `native/desktop/preview/live-service.ts::appData`.
fn platform_app_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir));
        }
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join("AppData").join("Roaming"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
            })
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
    }
}

fn canonical_best_effort(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && parent != path
    {
        return canonical_best_effort(parent).join(name);
    }
    path.to_path_buf()
}

fn same_or_inside(candidate: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let c = candidate.to_string_lossy().to_ascii_lowercase();
        let r = root.to_string_lossy().to_ascii_lowercase();
        let r_trimmed = r.trim_end_matches(['\\', '/']);
        let c_trimmed = c.trim_end_matches(['\\', '/']);
        if c_trimmed == r_trimmed {
            return true;
        }
        c_trimmed
            .strip_prefix(r_trimmed)
            .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    }
    #[cfg(not(windows))]
    {
        candidate == root || candidate.starts_with(root)
    }
}

/// Window state and launch forwarding must share the host's profile (live-service.ts).
pub(crate) fn resolve_profile_dir() -> Option<PathBuf> {
    let app_data = platform_app_data_dir()?;
    let env_override = std::env::var_os("KETTU_GPUI_DATA_DIR");
    let reserved_user_data = std::env::var_os("KETTU_USER_DATA").filter(|v| !v.is_empty());
    resolve_profile_dir_with(
        env_override.as_deref().map(Path::new),
        &app_data,
        reserved_user_data.as_deref().map(Path::new),
        cfg!(feature = "bundled-host"),
    )
}

fn resolve_profile_dir_with(
    env_override: Option<&Path>,
    app_data: &Path,
    reserved_user_data: Option<&Path>,
    bundled: bool,
) -> Option<PathBuf> {
    let parent = env_override.unwrap_or(app_data);
    if !parent.is_absolute() {
        return None;
    }
    let profile_dir = canonical_best_effort(parent).join(if bundled || env_override.is_some() {
        "Oinas"
    } else {
        "Oinas Dev"
    });
    let mut reserved = vec![
        canonical_best_effort(&app_data.join("Kettu")),
        canonical_best_effort(&app_data.join("Kettu Dev")),
    ];
    if let Some(user_data) = reserved_user_data
        && user_data.is_absolute()
    {
        reserved.push(canonical_best_effort(user_data));
    }
    if reserved
        .iter()
        .any(|root| same_or_inside(&profile_dir, root))
    {
        return None;
    }
    if let Ok(meta) = fs::symlink_metadata(&profile_dir)
        && meta.file_type().is_symlink()
    {
        return None;
    }
    Some(profile_dir)
}

/// Whether a launch configuration is allowed to read/write real profile window state.
/// Demo, `--test-host`, empty/welcome/history/permissions scenes, and visual test captures
/// are strictly isolated and return `false`.
pub(crate) fn persistence_allowed(
    is_live_or_local_scene: bool,
    is_visual_capture: bool,
    is_remote_window: bool,
) -> bool {
    is_live_or_local_scene && !is_visual_capture && !is_remote_window
}

/// Reads and validates `<profile>/window-state.json` with a strict size cap.
/// Intended to be called once before opening the first window when `persistence_allowed(...)`.
pub(crate) fn load_saved_state(path: &Path) -> Option<SavedWindowState> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_STATE_FILE_BYTES {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    parse_window_state(&raw)
}

/// Whether a profile directory has been initialized by `live-service.ts` (`gpui-lock.sqlite`).
pub(crate) fn profile_ready_for_write(state_path: &Path) -> bool {
    let Some(dir) = state_path.parent() else {
        return false;
    };
    fs::symlink_metadata(dir.join(PROFILE_LOCK_FILE))
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_file())
}

/// Atomically writes `window-state.json` using a sibling temporary file in the profile dir.
/// Runs off the UI thread (called from `cx.background_executor()`).
pub(crate) fn write_saved_state_atomic(path: &Path, state: &SavedWindowState) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "window state path has no parent directory",
        ));
    };
    let Some(payload) = serialize_window_state(state) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid window bounds",
        ));
    };
    fs::create_dir_all(parent)?;
    if fs::symlink_metadata(parent)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to write window state into symlinked profile directory",
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to overwrite symlinked window-state.json",
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    io::Write::write_all(&mut temp, payload.as_bytes())?;
    io::Write::write_all(&mut temp, b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// Collects connected display work areas (`visible_bounds`) and primary work area from GPUI.
pub(crate) fn collect_gpui_displays(cx: &App) -> (Vec<(DisplayId, Rect)>, Rect) {
    let displays: Vec<(DisplayId, Rect)> = cx
        .displays()
        .into_iter()
        .filter_map(|display| {
            let rect = Rect::from_gpui(display.visible_bounds());
            rect.is_valid().then_some((display.id(), rect))
        })
        .collect();
    let primary = cx
        .primary_display()
        .map(|d| Rect::from_gpui(d.visible_bounds()))
        .filter(|r| r.is_valid())
        .or_else(|| displays.first().map(|(_, r)| *r))
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        });
    (displays, primary)
}

/// Resolves GPUI `display_id` + `WindowBounds` for startup `WindowOptions`.
/// When `explicit_size` is provided (e.g. CLI `--size`), it overrides saved geometry.
pub(crate) fn resolve_gpui_startup_bounds(
    saved: Option<&SavedWindowState>,
    explicit_size: Option<Size>,
    cx: &App,
) -> (Option<DisplayId>, WindowBounds, PlacedBounds) {
    let (displays, primary) = collect_gpui_displays(cx);
    let work_areas: Vec<Rect> = displays.iter().map(|(_, r)| *r).collect();

    if let Some(forced) = explicit_size {
        let clamped = clamp_size(forced, primary, MIN_WINDOW_SIZE);
        let centered = Bounds::centered(
            None,
            size(px(clamped.width as f32), px(clamped.height as f32)),
            cx,
        );
        return (
            None,
            WindowBounds::Windowed(centered),
            PlacedBounds {
                x: None,
                y: None,
                width: clamped.width,
                height: clamped.height,
            },
        );
    }

    let placement = place_window(
        saved,
        &work_areas,
        primary,
        DEFAULT_WINDOW_SIZE,
        MIN_WINDOW_SIZE,
    );
    let display_id = placement
        .display_index
        .and_then(|idx| displays.get(idx).map(|(id, _)| *id));
    let restore_rect = match (placement.bounds.x, placement.bounds.y) {
        (Some(x), Some(y)) => Rect {
            x,
            y,
            width: placement.bounds.width,
            height: placement.bounds.height,
        }
        .to_gpui(),
        _ => Bounds::centered(
            display_id,
            size(
                px(placement.bounds.width as f32),
                px(placement.bounds.height as f32),
            ),
            cx,
        ),
    };
    let gpui_bounds = if placement.maximized {
        WindowBounds::Maximized(restore_rect)
    } else {
        WindowBounds::Windowed(restore_rect)
    };
    (display_id, gpui_bounds, placement.bounds)
}

/// Resolves cascaded GPUI `WindowBounds` for opening a secondary local or remote window
/// relative to `anchor_window`.
pub(crate) fn resolve_gpui_cascaded_bounds(
    anchor_window: &Window,
    existing_window_count: usize,
    cx: &App,
) -> (Option<DisplayId>, WindowBounds) {
    let anchor = Rect::from_gpui(anchor_window.window_bounds().get_bounds());
    let display = anchor_window.display(cx).or_else(|| cx.primary_display());
    let Some(display) = display else {
        let bounds = Bounds::centered(
            None,
            size(
                px(DEFAULT_WINDOW_SIZE.width as f32),
                px(DEFAULT_WINDOW_SIZE.height as f32),
            ),
            cx,
        );
        return (None, WindowBounds::Windowed(bounds));
    };
    let work_area = Rect::from_gpui(display.visible_bounds());
    let base = if anchor.is_valid() {
        anchor
    } else {
        Rect {
            x: work_area.x + CASCADE_MARGIN,
            y: work_area.y + CASCADE_MARGIN,
            width: DEFAULT_WINDOW_SIZE.width,
            height: DEFAULT_WINDOW_SIZE.height,
        }
    };
    let cascaded = cascade_rect(
        base,
        work_area,
        existing_window_count.max(1),
        MIN_WINDOW_SIZE,
    );
    (
        Some(display.id()),
        WindowBounds::Windowed(cascaded.to_gpui()),
    )
}

// A single writer keeps consecutive resizes ordered. Join it after GPUI exits so
// the final window position survives even when the host shuts down immediately.
pub(crate) struct WindowStateWriter {
    sender: std::sync::mpsc::Sender<Option<SavedWindowState>>,
    worker: std::thread::JoinHandle<()>,
}

impl WindowStateWriter {
    pub(crate) fn start(path: PathBuf) -> io::Result<Self> {
        let (sender, rx) = std::sync::mpsc::channel::<Option<SavedWindowState>>();
        let worker = std::thread::Builder::new()
            .name("window-state".into())
            .spawn(move || {
                while let Ok(Some(state)) = rx.recv() {
                    if profile_ready_for_write(&path)
                        && let Err(error) = write_saved_state_atomic(&path, &state)
                    {
                        eprintln!("Could not save the window position ({:?})", error.kind());
                    }
                }
            })?;
        Ok(Self { sender, worker })
    }
    pub(crate) fn finish(self) {
        let _ = self.sender.send(None);
        if self.worker.join().is_err() {
            eprintln!("The window position writer stopped unexpectedly");
        }
    }
}

#[derive(Default)]
pub(crate) struct Tracker {
    writer: Option<std::sync::mpsc::Sender<Option<SavedWindowState>>>,
    last_normal: Option<Rect>,
    last_saved: Option<SavedWindowState>,
    restoring: bool,
    pending_debounce: Option<Task<()>>,
}

impl Tracker {
    /// Creates an isolated no-op tracker (for demo, test-host, visual tests, remote windows).
    pub(crate) fn isolated() -> Self {
        Self::default()
    }

    /// Creates a profile-backed tracker that persists to `path` off the UI thread.
    pub(crate) fn for_profile(
        writer: &WindowStateWriter,
        initial: Option<SavedWindowState>,
    ) -> Self {
        Self {
            writer: Some(writer.sender.clone()),
            last_normal: initial.map(|s| s.bounds),
            last_saved: initial,
            restoring: true,
            pending_debounce: None,
        }
    }

    pub(crate) fn is_persistent(&self) -> bool {
        self.writer.is_some()
    }

    /// Marks initial startup restoration complete so subsequent user moves/resizes persist.
    pub(crate) fn finish_restore(&mut self) {
        self.restoring = false;
    }

    /// Snapshots `window` geometry and queues an atomic write when
    /// changed. Safe to call on resize or maximize toggle.
    pub(crate) fn capture_now(&mut self, window: &Window, cx: &App) {
        self.capture_inner(window, false, cx);
    }

    /// Forces a final non-blocking snapshot before window close, bypassing in-memory dedupe
    /// in case an earlier resize happened before `gpui-lock.sqlite` was initialized.
    pub(crate) fn flush_on_close(&mut self, window: &Window, cx: &App) {
        self.capture_inner(window, true, cx);
    }

    fn capture_inner(&mut self, window: &Window, force: bool, cx: &App) {
        self.pending_debounce = None;
        let Some(writer) = self.writer.as_ref() else {
            return;
        };
        if self.restoring || window.is_fullscreen() {
            return;
        }
        let wb = window.window_bounds();
        let maximized = window.is_maximized() || matches!(wb, WindowBounds::Maximized(_));
        let current_bounds = Rect::from_gpui(window.bounds());
        let normal_bounds = Rect::from_gpui(wb.get_bounds());
        if !current_bounds.is_valid() && !normal_bounds.is_valid() {
            return;
        }
        let (displays, _) = collect_gpui_displays(cx);
        let work_areas: Vec<Rect> = displays.iter().map(|(_, r)| *r).collect();
        let captured = capture_window_state(CaptureWindowStateInput {
            current_bounds: if current_bounds.is_valid() {
                current_bounds
            } else {
                normal_bounds
            },
            normal_bounds,
            last_normal_bounds: self.last_normal,
            maximized,
            work_areas: &work_areas,
            is_macos: cfg!(target_os = "macos"),
            min: MIN_WINDOW_SIZE,
            scale_factor: Some(f64::from(window.scale_factor())),
        });
        self.last_normal = Some(captured.next_last_normal_bounds);
        if !force && self.last_saved == Some(captured.state) {
            return;
        }
        self.last_saved = Some(captured.state);
        if writer.send(Some(captured.state)).is_err() {
            self.writer = None;
            eprintln!("Could not queue the window position");
        }
    }

    /// Schedules a debounced capture (120 ms) while keeping `last_normal` fresh on macOS
    /// so maximizing right after dragging never persists stale coordinates.
    pub(crate) fn schedule_capture(
        &mut self,
        window: &Window,
        cx: &mut Context<Workbench>,
        on_fire: impl FnOnce(&mut Workbench, &Window, &mut Context<Workbench>) + 'static,
    ) {
        if self.writer.is_none() || self.restoring || window.is_fullscreen() {
            return;
        }
        if cfg!(target_os = "macos") && !window.is_maximized() {
            let current = Rect::from_gpui(window.bounds());
            if current.is_valid() {
                self.last_normal = Some(round_rect(current));
            }
        }
        self.pending_debounce = Some(cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor().timer(CAPTURE_DEBOUNCE).await;
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    on_fire(this, window, cx);
                });
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_state_writer_flushes_the_latest_resize_before_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(WINDOW_STATE_FILE);
        fs::write(dir.path().join(PROFILE_LOCK_FILE), []).unwrap();
        let writer = WindowStateWriter::start(path.clone()).unwrap();
        let mut state = SavedWindowState {
            bounds: Rect {
                x: 50.,
                y: 30.,
                width: 900.,
                height: 700.,
            },
            maximized: false,
            scale_factor: Some(1.0),
        };
        writer.sender.send(Some(state)).unwrap();
        state.bounds.x = 128.;
        state.maximized = true;
        writer.sender.send(Some(state)).unwrap();
        writer.finish();
        assert_eq!(load_saved_state(&path), Some(state));
    }

    const MIDDLE_PRIMARY: Rect = Rect {
        x: 0.0,
        y: 25.0,
        width: 2560.0,
        height: 1415.0,
    };
    const LEFT_SIDE: Rect = Rect {
        x: -1920.0,
        y: 25.0,
        width: 1920.0,
        height: 1055.0,
    };
    const RIGHT_SIDE: Rect = Rect {
        x: 2560.0,
        y: 25.0,
        width: 1920.0,
        height: 1055.0,
    };
    const THREE_MONITORS: [Rect; 3] = [MIDDLE_PRIMARY, LEFT_SIDE, RIGHT_SIDE];

    fn saved(x: f64, y: f64, width: f64, height: f64, maximized: bool) -> SavedWindowState {
        SavedWindowState {
            bounds: Rect {
                x,
                y,
                width,
                height,
            },
            maximized,
            scale_factor: None,
        }
    }

    #[test]
    fn place_window_restores_negative_and_positive_side_monitors() {
        let left = saved(-1760.0, 120.0, 1400.0, 900.0, false);
        assert_eq!(
            place_window(
                Some(&left),
                &THREE_MONITORS,
                MIDDLE_PRIMARY,
                DEFAULT_WINDOW_SIZE,
                MIN_WINDOW_SIZE,
            ),
            WindowPlacement {
                bounds: PlacedBounds {
                    x: Some(-1760.0),
                    y: Some(120.0),
                    width: 1400.0,
                    height: 900.0,
                },
                maximized: false,
                display_index: Some(1),
            }
        );

        let right = saved(2720.0, 100.0, 1500.0, 920.0, true);
        assert_eq!(
            place_window(
                Some(&right),
                &THREE_MONITORS,
                MIDDLE_PRIMARY,
                DEFAULT_WINDOW_SIZE,
                MIN_WINDOW_SIZE,
            ),
            WindowPlacement {
                bounds: PlacedBounds {
                    x: Some(2720.0),
                    y: Some(100.0),
                    width: 1500.0,
                    height: 920.0,
                },
                maximized: true,
                display_index: Some(2),
            }
        );
    }

    #[test]
    fn place_window_handles_spanning_notch_drift_and_disconnected_monitor() {
        // Spanning window mostly on LEFT_SIDE clamps to LEFT_SIDE height (1055).
        let spanning = saved(-1280.0, 100.0, 1400.0, 1120.0, false);
        let placed = place_window(
            Some(&spanning),
            &THREE_MONITORS,
            MIDDLE_PRIMARY,
            DEFAULT_WINDOW_SIZE,
            MIN_WINDOW_SIZE,
        );
        assert_eq!(
            placed.bounds,
            PlacedBounds {
                x: Some(-1280.0),
                y: Some(100.0),
                width: 1400.0,
                height: 1055.0,
            }
        );

        // macOS menu bar / notch drift (y=0 when workArea.y=37) stays on the side monitor.
        let notched_left = Rect {
            x: -1728.0,
            y: 37.0,
            width: 1728.0,
            height: 1080.0,
        };
        let drifted = saved(-1600.0, 0.0, 1280.0, 820.0, false);
        let placed_notch = place_window(
            Some(&drifted),
            &[MIDDLE_PRIMARY, notched_left, RIGHT_SIDE],
            MIDDLE_PRIMARY,
            DEFAULT_WINDOW_SIZE,
            MIN_WINDOW_SIZE,
        );
        assert_eq!(
            placed_notch.bounds,
            PlacedBounds {
                x: Some(-1600.0),
                y: Some(37.0),
                width: 1280.0,
                height: 820.0,
            }
        );

        // Disconnected left monitor falls back to primary without keeping off-screen coordinates.
        let left_only = saved(-1760.0, 120.0, 1400.0, 900.0, false);
        let fallback = place_window(
            Some(&left_only),
            &[MIDDLE_PRIMARY],
            MIDDLE_PRIMARY,
            DEFAULT_WINDOW_SIZE,
            MIN_WINDOW_SIZE,
        );
        assert_eq!(
            fallback,
            WindowPlacement {
                bounds: PlacedBounds {
                    x: None,
                    y: None,
                    width: 1400.0,
                    height: 900.0,
                },
                maximized: false,
                display_index: None,
            }
        );
    }

    #[test]
    fn place_window_handles_extreme_dpi_small_logical_work_area() {
        // e.g. 250% scaling on a compact laptop screen yields a small logical work area.
        let tiny_hidpi = Rect {
            x: 0.0,
            y: 0.0,
            width: 580.0,
            height: 500.0,
        };
        let big = saved(100.0, 80.0, 1280.0, 820.0, false);
        let placed = place_window(
            Some(&big),
            &[tiny_hidpi],
            tiny_hidpi,
            DEFAULT_WINDOW_SIZE,
            MIN_WINDOW_SIZE,
        );
        assert_eq!(
            placed.bounds,
            PlacedBounds {
                x: Some(0.0),
                y: Some(0.0),
                width: 580.0,
                height: 500.0,
            }
        );
    }

    #[test]
    fn maximized_window_prefers_windows_restore_bounds_and_reanchors_across_monitors() {
        let stale_primary = Rect {
            x: 640.0,
            y: 300.0,
            width: 1280.0,
            height: 820.0,
        };
        let restore_on_left = Rect {
            x: -1760.0,
            y: 120.0,
            width: 1320.0,
            height: 860.0,
        };

        let captured = capture_window_state(CaptureWindowStateInput {
            current_bounds: LEFT_SIDE,
            normal_bounds: restore_on_left,
            last_normal_bounds: Some(stale_primary),
            maximized: true,
            work_areas: &THREE_MONITORS,
            is_macos: false,
            min: MIN_WINDOW_SIZE,
            scale_factor: Some(2.0),
        });
        assert_eq!(captured.state.bounds, restore_on_left);
        assert!(captured.state.maximized);
        assert_eq!(captured.state.scale_factor, Some(2.0));

        // Maximized window moved onto RIGHT_SIDE re-anchors normal bounds inside RIGHT_SIDE.
        let moved_max = capture_window_state(CaptureWindowStateInput {
            current_bounds: RIGHT_SIDE,
            normal_bounds: stale_primary,
            last_normal_bounds: Some(stale_primary),
            maximized: true,
            work_areas: &THREE_MONITORS,
            is_macos: false,
            min: MIN_WINDOW_SIZE,
            scale_factor: Some(1.5),
        });
        assert!(moved_max.state.maximized);
        assert_eq!(
            matching_work_area(moved_max.state.bounds, &THREE_MONITORS),
            Some(2)
        );
        assert!(moved_max.state.bounds.x >= RIGHT_SIDE.x);
        assert!(
            moved_max.state.bounds.x + moved_max.state.bounds.width
                <= RIGHT_SIDE.x + RIGHT_SIDE.width
        );
    }

    #[test]
    fn parse_serialize_and_atomic_disk_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(WINDOW_STATE_FILE);
        let state = SavedWindowState {
            bounds: Rect {
                x: -1760.4,
                y: 119.6,
                width: 1280.0,
                height: 820.0,
            },
            maximized: true,
            scale_factor: Some(1.25),
        };
        write_saved_state_atomic(&path, &state).expect("write");
        let loaded = load_saved_state(&path).expect("loaded");
        assert_eq!(
            loaded,
            SavedWindowState {
                bounds: Rect {
                    x: -1760.0,
                    y: 120.0,
                    width: 1280.0,
                    height: 820.0,
                },
                maximized: true,
                scale_factor: Some(1.25),
            }
        );

        // Upstream v1 JSON without scaleFactor parses cleanly.
        let upstream_json =
            r#"{"version":1,"bounds":{"x":40,"y":60,"width":1200,"height":800},"maximized":false}"#;
        assert_eq!(
            parse_window_state(upstream_json),
            Some(saved(40.0, 60.0, 1200.0, 800.0, false))
        );

        // Reject invalid versions, non-positive sizes, and bogus scale factors.
        assert!(
            parse_window_state(
                r#"{"version":2,"bounds":{"x":0,"y":0,"width":800,"height":600},"maximized":false}"#
            )
            .is_none()
        );
        assert!(
            parse_window_state(
                r#"{"version":1,"bounds":{"x":0,"y":0,"width":0,"height":600},"maximized":false}"#
            )
            .is_none()
        );
        assert!(
            parse_window_state(
                r#"{"version":1,"bounds":{"x":0,"y":0,"width":800,"height":600},"maximized":false,"scaleFactor":-1}"#
            )
            .is_none()
        );
    }

    #[test]
    fn profile_path_and_isolation_policy_protect_real_user_data() {
        assert!(!persistence_allowed(false, false, false));
        assert!(!persistence_allowed(true, true, false));
        assert!(!persistence_allowed(true, false, true));
        assert!(persistence_allowed(true, false, false));

        let root = tempfile::tempdir().expect("root");
        let app_data = root.path().join("AppData");
        fs::create_dir_all(&app_data).unwrap();

        // Reject relative KETTU_GPUI_DATA_DIR override.
        assert!(
            resolve_profile_dir_with(Some(Path::new("relative")), &app_data, None, false).is_none()
        );

        // Reject reserved Electron Kettu profile directories.
        for name in ["Kettu", "Kettu Dev"] {
            let reserved_electron = app_data.join(name);
            fs::create_dir_all(&reserved_electron).unwrap();
            assert!(
                resolve_profile_dir_with(Some(&reserved_electron), &app_data, None, false)
                    .is_none()
            );
        }

        let custom_parent = root.path().join("Custom Parent");
        fs::create_dir_all(&custom_parent).unwrap();
        let profile =
            resolve_profile_dir_with(Some(&custom_parent), &app_data, None, false).expect("path");
        assert_eq!(profile, canonical_best_effort(&custom_parent).join("Oinas"));
        assert_eq!(
            resolve_profile_dir_with(Some(&custom_parent), &app_data, None, true),
            Some(profile.clone())
        );
        let resolved = profile.join(WINDOW_STATE_FILE);

        // Uninitialized profile directory (missing gpui-lock.sqlite) refuses writes until live-service creates the lock.
        assert!(!profile_ready_for_write(&resolved));
        fs::create_dir_all(resolved.parent().unwrap()).unwrap();
        assert!(!profile_ready_for_write(&resolved));
        fs::write(resolved.parent().unwrap().join(PROFILE_LOCK_FILE), b"").unwrap();
        assert!(profile_ready_for_write(&resolved));
    }

    #[test]
    fn profile_defaults_keep_source_builds_out_of_the_installed_profile() {
        let root = tempfile::tempdir().unwrap();
        let app_data = fs::canonicalize(root.path()).unwrap();
        let installed = resolve_profile_dir_with(None, &app_data, None, true).unwrap();
        let source = resolve_profile_dir_with(None, &app_data, None, false).unwrap();
        assert_eq!(installed, app_data.join("Oinas"));
        assert_eq!(source, app_data.join("Oinas Dev"));
        assert!(!installed.exists() && !source.exists());
        fs::create_dir_all(&source).unwrap();
        assert_eq!(
            resolve_profile_dir_with(None, &app_data, None, false),
            Some(source)
        );
    }

    #[test]
    fn profile_defaults_ignore_existing_legacy_window_state() {
        let root = tempfile::tempdir().unwrap();
        let app_data = fs::canonicalize(root.path()).unwrap();
        let old = saved(60., 40., 900., 700., false);
        let new = saved(120., 80., 1280., 800., true);
        for (bundled, legacy_parent) in [
            (true, app_data.clone()),
            (false, app_data.join("Kettu Source")),
        ] {
            let legacy = legacy_parent.join("Kettu GPUI Dev");
            let old_path = legacy.join(WINDOW_STATE_FILE);
            write_saved_state_atomic(&old_path, &old).unwrap();
            fs::write(legacy.join(PROFILE_LOCK_FILE), []).unwrap();

            let profile = resolve_profile_dir_with(None, &app_data, None, bundled).unwrap();
            let state = profile.join(WINDOW_STATE_FILE);
            assert_eq!(load_saved_state(&state), None);
            assert!(!profile_ready_for_write(&state));
            fs::create_dir_all(&profile).unwrap();
            fs::write(profile.join(PROFILE_LOCK_FILE), []).unwrap();
            write_saved_state_atomic(&state, &new).unwrap();
            assert_eq!(load_saved_state(&state), Some(new));
            assert_eq!(load_saved_state(&old_path), Some(old));
        }
    }

    #[test]
    fn cascade_rect_offsets_and_wraps_inside_work_area() {
        let anchor = Rect {
            x: 100.0,
            y: 100.0,
            width: 1280.0,
            height: 820.0,
        };
        let next = cascade_rect(anchor, MIDDLE_PRIMARY, 1, MIN_WINDOW_SIZE);
        assert_eq!(next.x, 128.0);
        assert_eq!(next.y, 128.0);

        // Near bottom-right corner wraps back inside work area.
        let corner = Rect {
            x: 1270.0,
            y: 610.0,
            width: 1280.0,
            height: 820.0,
        };
        let wrapped = cascade_rect(corner, MIDDLE_PRIMARY, 2, MIN_WINDOW_SIZE);
        assert_eq!(wrapped.x, MIDDLE_PRIMARY.x + CASCADE_MARGIN);
        assert_eq!(wrapped.y, MIDDLE_PRIMARY.y + CASCADE_MARGIN);
    }

    #[test]
    fn bounds_need_reapply_detects_monitor_mismatch_and_drift() {
        let expected = PlacedBounds {
            x: Some(-1760.0),
            y: Some(120.0),
            width: 1280.0,
            height: 820.0,
        };
        let on_middle = Rect {
            x: 640.0,
            y: 300.0,
            width: 1280.0,
            height: 820.0,
        };
        let on_target = Rect {
            x: -1760.0,
            y: 121.0,
            width: 1280.0,
            height: 820.0,
        };
        assert!(bounds_need_reapply(on_middle, &expected, &THREE_MONITORS));
        assert!(!bounds_need_reapply(on_target, &expected, &THREE_MONITORS));
    }
}
