//! Opt-in macOS `.app` bundle icon synchronization via AppKit's
//! `NSWorkspace.setIcon(_:forFile:options:)`, matching upstream's
//! `src/main/mac-bundle-icon.ts`. Runs in a short-lived JXA subprocess on the
//! background executor so signed bundles stay untouched unless explicitly
//! opted in on a real packaged macOS installation.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const STAMP_FILE: &str = "bundle-icon.json";
const STAGED_PNG_FILE: &str = "bundle-icon.png";
#[cfg(target_os = "macos")]
const CUSTOM_ICON_ENTRY: &str = "Icon\r";

#[cfg(target_os = "macos")]
const OSASCRIPT_BIN: &str = "/usr/bin/osascript";
#[cfg(target_os = "macos")]
const OSASCRIPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

// Fixed JXA script: receives the `.app` bundle path as argv[0] and the icon
// image path as argv[1] (empty string resets the custom icon). Paths are
// always passed via argv, never interpolated.
#[cfg(target_os = "macos")]
const MAC_SET_BUNDLE_ICON_JXA: &str = "\
ObjC.import('AppKit');
ObjC.import('Foundation');
function run(argv) {
  var target = argv[0];
  var imagePath = argv[1] || '';
  if (!target) return 'error:missing-target';
  var fm = $.NSFileManager.defaultManager;
  if (!fm.isWritableFileAtPath(target)) return 'error:unwritable';
  var ws = $.NSWorkspace.sharedWorkspace;
  if (!imagePath) {
    return ws.setIconForFileOptions($(), target, 0) ? 'reset:ok' : 'reset:fail';
  }
  var img = $.NSImage.alloc.initWithContentsOfFile(imagePath);
  if (!img || img.isNil()) return 'error:image-unreadable';
  return ws.setIconForFileOptions(img, target, 0) ? 'set:ok' : 'set:fail';
}";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(dead_code)]
pub(super) enum BundleStatus {
    #[default]
    Idle,
    NotPackaged,
    Applied,
    Reset,
    Unwritable,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stamp {
    pub(super) bundle_path: String,
    pub(super) source_key: String,
    pub(super) app_version: String,
}

/// Extracts the outer `.app` bundle path from a macOS executable path such as
/// `/Applications/Kettu.app/Contents/MacOS/kettu-desktop`.
pub(super) fn resolve_mac_app_bundle_path(exec_path: &Path) -> Option<PathBuf> {
    let macos_dir = exec_path.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let bundle_path = contents_dir.parent()?;
    let bundle_name = bundle_path.file_name()?.to_str()?;
    if !bundle_name.ends_with(".app") || bundle_name == ".app" {
        return None;
    }
    Some(bundle_path.to_path_buf())
}

/// Returns true when macOS Gatekeeper App Translocation mounted the bundle read-only.
pub(super) fn is_app_translocated_path(bundle_path: &Path) -> bool {
    bundle_path
        .to_string_lossy()
        .replace('\\', "/")
        .contains("/AppTranslocation/")
}

pub(super) fn parse_stamp(raw: &str) -> Option<Stamp> {
    let stamp: Stamp = serde_json::from_str(raw).ok()?;
    if stamp.bundle_path.is_empty() || stamp.source_key.is_empty() || stamp.app_version.is_empty() {
        return None;
    }
    Some(stamp)
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct IconPayload {
    pub(super) key: String,
    pub(super) png_bytes: Vec<u8>,
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn icon_payload(
    app: AppIcon,
    artwork: Option<&image::RgbaImage>,
) -> Result<Option<IconPayload>, String> {
    if let Some(image) = artwork {
        let mut digest = Sha256::new();
        digest.update(image.width().to_le_bytes());
        digest.update(image.height().to_le_bytes());
        digest.update(image.as_raw());
        let hash = format!("{:x}", digest.finalize());
        let mut bytes = Vec::new();
        let mut cursor = io::Cursor::new(&mut bytes);
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        return Ok(Some(IconPayload {
            key: format!("theme:{hash}"),
            png_bytes: bytes,
        }));
    }
    if app == AppIcon::Kettu {
        return Ok(None);
    }
    Ok(Some(IconPayload {
        key: format!("builtin:{}", app.wire_name()),
        png_bytes: app.png().to_vec(),
    }))
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn write_file_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid file name"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = dir.join(format!(".{name}.tmp.{}.{stamp}", std::process::id()));
    if let Err(error) = fs::write(&temp, content) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn remove_if_exists(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) struct SyncInput {
    pub(super) packaged: bool,
    pub(super) exec_path: PathBuf,
    pub(super) state_dir: PathBuf,
    pub(super) app_version: String,
    pub(super) enabled: bool,
    pub(super) applied_in_session: bool,
    pub(super) payload: Option<IconPayload>,
}

#[derive(Debug, Eq, PartialEq)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) struct SyncOutcome {
    pub(super) status: BundleStatus,
    pub(super) applied_in_session: bool,
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn process_sync(
    input: SyncInput,
    has_custom_icon: impl FnOnce(&Path) -> bool,
    run_set_icon: impl FnOnce(&Path, Option<&Path>) -> Result<String, String>,
) -> SyncOutcome {
    if !input.packaged {
        return SyncOutcome {
            status: BundleStatus::NotPackaged,
            applied_in_session: input.applied_in_session,
        };
    }
    let Some(bundle_path) = resolve_mac_app_bundle_path(&input.exec_path) else {
        return SyncOutcome {
            status: BundleStatus::NotPackaged,
            applied_in_session: input.applied_in_session,
        };
    };
    let stamp_path = input.state_dir.join(STAMP_FILE);
    let staged_png = input.state_dir.join(STAGED_PNG_FILE);
    let has_custom_icon = has_custom_icon(&bundle_path);
    let stamp = fs::read_to_string(&stamp_path)
        .ok()
        .and_then(|raw| parse_stamp(&raw));
    let managed_by_kettu = input.applied_in_session || stamp.is_some();
    let bundle_str = bundle_path.to_string_lossy().into_owned();

    if !input.enabled || input.payload.is_none() {
        if !managed_by_kettu {
            return SyncOutcome {
                status: BundleStatus::Idle,
                applied_in_session: false,
            };
        }
        if !has_custom_icon {
            remove_if_exists(&stamp_path);
            remove_if_exists(&staged_png);
            return SyncOutcome {
                status: BundleStatus::Reset,
                applied_in_session: false,
            };
        }
        if is_app_translocated_path(&bundle_path) {
            return SyncOutcome {
                status: BundleStatus::Unwritable,
                applied_in_session: input.applied_in_session,
            };
        }
        return match run_set_icon(&bundle_path, None) {
            Ok(ref out) if out == "reset:ok" => {
                remove_if_exists(&stamp_path);
                remove_if_exists(&staged_png);
                SyncOutcome {
                    status: BundleStatus::Reset,
                    applied_in_session: false,
                }
            }
            Ok(ref out) if out == "error:unwritable" => SyncOutcome {
                status: BundleStatus::Unwritable,
                applied_in_session: input.applied_in_session,
            },
            _ => SyncOutcome {
                status: BundleStatus::Failed,
                applied_in_session: input.applied_in_session,
            },
        };
    }

    let payload = input.payload.expect("checked above");
    let stamp_matches = has_custom_icon
        && stamp.as_ref().is_some_and(|saved| {
            saved.bundle_path == bundle_str
                && saved.source_key == payload.key
                && saved.app_version == input.app_version
        });
    if stamp_matches {
        return SyncOutcome {
            status: BundleStatus::Applied,
            applied_in_session: true,
        };
    }
    if is_app_translocated_path(&bundle_path) {
        return SyncOutcome {
            status: BundleStatus::Unwritable,
            applied_in_session: input.applied_in_session,
        };
    }
    if write_file_atomic(&staged_png, &payload.png_bytes).is_err() {
        return SyncOutcome {
            status: BundleStatus::Failed,
            applied_in_session: input.applied_in_session,
        };
    }
    match run_set_icon(&bundle_path, Some(&staged_png)) {
        Ok(ref out) if out == "set:ok" => {
            let next_stamp = Stamp {
                bundle_path: bundle_str,
                source_key: payload.key,
                app_version: input.app_version,
            };
            if let Ok(json) = serde_json::to_string(&next_stamp) {
                let _ = write_file_atomic(&stamp_path, format!("{json}\n").as_bytes());
            }
            SyncOutcome {
                status: BundleStatus::Applied,
                applied_in_session: true,
            }
        }
        Ok(ref out) if out == "error:unwritable" => SyncOutcome {
            status: BundleStatus::Unwritable,
            applied_in_session: input.applied_in_session,
        },
        _ => SyncOutcome {
            status: BundleStatus::Failed,
            applied_in_session: input.applied_in_session,
        },
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, PartialEq, Eq)]
struct RequestKey {
    enabled: bool,
    app: AppIcon,
    artwork: Option<Arc<image::RgbaImage>>,
}

#[cfg(target_os = "macos")]
impl RequestKey {
    fn current(this: &Workbench) -> Self {
        Self {
            enabled: this.settings.mac_sync_app_bundle_icon,
            app: this.settings.app_icon_style,
            artwork: this.settings.theme_app(this.theme.dark),
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) struct Icons {
    status: BundleStatus,
    applied_in_session: bool,
    in_flight: Option<RequestKey>,
    last_synced: Option<RequestKey>,
    pending_rerun: bool,
}

#[cfg(target_os = "macos")]
impl Icons {
    pub(super) fn status(&self) -> BundleStatus {
        self.status
    }
}

#[cfg(target_os = "macos")]
fn real_profile_eligible(this: &Workbench) -> bool {
    cfg!(feature = "bundled-host")
        && this.system_notifications_available()
        && !this.is_remote_workspace()
        && std::env::var_os("KETTU_GPUI_DATA_DIR").is_none()
        && this.live_settings.loaded()
}

#[cfg(target_os = "macos")]
fn default_state_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())?;
    Some(home.join("Library/Application Support/Kettu GPUI"))
}

#[cfg(target_os = "macos")]
fn run_osascript(bundle_path: &Path, image_path: Option<&Path>) -> Result<String, String> {
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::Instant,
    };
    let mut child = Command::new(OSASCRIPT_BIN)
        .arg("-l")
        .arg("JavaScript")
        .arg("-e")
        .arg(MAC_SET_BUNDLE_ICON_JXA)
        .arg("--")
        .arg(bundle_path)
        .arg(image_path.map_or_else(std::ffi::OsString::new, |p| p.as_os_str().to_os_string()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let start = Instant::now();
    loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) => {
                let mut stdout = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut stdout);
                }
                if !status.success() {
                    let mut stderr = String::new();
                    if let Some(mut err) = child.stderr.take() {
                        let _ = err.read_to_string(&mut stderr);
                    }
                    return Err(stderr.trim().to_owned());
                }
                return Ok(stdout.trim().to_owned());
            }
            None if start.elapsed() >= OSASCRIPT_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("osascript timed out".to_owned());
            }
            None => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn apply(this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if !real_profile_eligible(this) {
        if !cfg!(feature = "bundled-host") {
            this.settings.appearance.icons.macos.status = BundleStatus::NotPackaged;
        }
        return;
    }
    let key = RequestKey::current(this);
    let state = &mut this.settings.appearance.icons.macos;
    if state.in_flight.is_some() {
        if state.in_flight.as_ref() != Some(&key) {
            state.pending_rerun = true;
        }
        return;
    }
    if state.last_synced.as_ref() == Some(&key) {
        return;
    }
    let Ok(exec_path) = std::env::current_exe() else {
        state.status = BundleStatus::NotPackaged;
        return;
    };
    let Some(state_dir) = default_state_dir() else {
        state.status = BundleStatus::Failed;
        return;
    };
    let applied_in_session = state.applied_in_session;
    state.in_flight = Some(key.clone());
    state.pending_rerun = false;
    let request = key.clone();
    let task = cx.background_executor().spawn(async move {
        let payload = match icon_payload(request.app, request.artwork.as_deref()) {
            Ok(payload) => payload,
            Err(_) => {
                return SyncOutcome {
                    status: BundleStatus::Failed,
                    applied_in_session,
                };
            }
        };
        process_sync(
            SyncInput {
                packaged: cfg!(feature = "bundled-host"),
                exec_path,
                state_dir,
                app_version: env!("KETTU_APP_VERSION").to_owned(),
                enabled: request.enabled,
                applied_in_session,
                payload,
            },
            |bundle| bundle.join(CUSTOM_ICON_ENTRY).exists(),
            run_osascript,
        )
    });
    cx.spawn_in(window, async move |view, cx| {
        let outcome = task.await;
        let _ = cx.update(|window, cx| {
            let _ = view.update(cx, |this, cx| {
                let state = &mut this.settings.appearance.icons.macos;
                if state.in_flight.as_ref() != Some(&key) {
                    return;
                }
                state.in_flight = None;
                state.status = outcome.status;
                state.applied_in_session = outcome.applied_in_session;
                state.last_synced = Some(key);
                let rerun = std::mem::take(&mut state.pending_rerun);
                cx.notify();
                if rerun {
                    apply(this, window, cx);
                }
            });
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_bundle(dir: &Path) -> (PathBuf, PathBuf) {
        let bundle = dir.join("Applications").join("Kettu.app");
        let exec = bundle.join("Contents").join("MacOS").join("kettu-desktop");
        fs::create_dir_all(exec.parent().unwrap()).unwrap();
        (bundle, exec)
    }

    #[test]
    fn resolves_only_valid_macos_app_bundle_executables() {
        assert_eq!(
            resolve_mac_app_bundle_path(Path::new("/Applications/Kettu.app/Contents/MacOS/Kettu")),
            Some(PathBuf::from("/Applications/Kettu.app"))
        );
        assert_eq!(
            resolve_mac_app_bundle_path(Path::new("/usr/local/bin/kettu")),
            None
        );
        assert_eq!(
            resolve_mac_app_bundle_path(Path::new("/.app/Contents/MacOS/Kettu")),
            None
        );
        assert!(is_app_translocated_path(Path::new(
            "/private/var/folders/xx/AppTranslocation/ABC/d/Kettu.app"
        )));
        assert!(!is_app_translocated_path(Path::new(
            "/Applications/Kettu.app"
        )));
    }

    #[test]
    fn opt_in_bundle_icon_sync_skips_unpackaged_and_untouched_disabled_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let (_bundle, exec) = fake_bundle(tmp.path());
        let state_dir = tmp.path().join("state");
        let payload = icon_payload(AppIcon::Ink, None).unwrap();
        let mut calls = 0usize;

        let unpackaged = process_sync(
            SyncInput {
                packaged: false,
                exec_path: exec.clone(),
                state_dir: state_dir.clone(),
                app_version: "0.1.90".into(),
                enabled: true,
                applied_in_session: false,
                payload: payload.clone(),
            },
            |_| false,
            |_, _| {
                calls += 1;
                Ok("set:ok".into())
            },
        );
        assert_eq!(unpackaged.status, BundleStatus::NotPackaged);
        assert_eq!(calls, 0);

        // Opt-in disabled with no prior Kettu stamp leaves the signed bundle untouched.
        let untouched = process_sync(
            SyncInput {
                packaged: true,
                exec_path: exec,
                state_dir,
                app_version: "0.1.90".into(),
                enabled: false,
                applied_in_session: false,
                payload,
            },
            |_| false,
            |_, _| {
                calls += 1;
                Ok("reset:ok".into())
            },
        );
        assert_eq!(untouched.status, BundleStatus::Idle);
        assert_eq!(calls, 0);
    }

    #[test]
    fn applies_dedupes_by_stamp_and_resets_when_disabled_or_defaulted() {
        let tmp = tempfile::tempdir().unwrap();
        let (_bundle, exec) = fake_bundle(tmp.path());
        let state_dir = tmp.path().join("state");
        let payload = icon_payload(AppIcon::OrigamiNight, None).unwrap();
        let has_icon = std::cell::Cell::new(false);

        let mut called_with = Vec::new();
        let applied = process_sync(
            SyncInput {
                packaged: true,
                exec_path: exec.clone(),
                state_dir: state_dir.clone(),
                app_version: "0.1.90".into(),
                enabled: true,
                applied_in_session: false,
                payload: payload.clone(),
            },
            |_| has_icon.get(),
            |target, img| {
                called_with.push((target.to_path_buf(), img.map(Path::to_path_buf)));
                has_icon.set(true);
                Ok("set:ok".into())
            },
        );
        assert_eq!(applied.status, BundleStatus::Applied);
        assert!(applied.applied_in_session);
        assert_eq!(called_with.len(), 1);
        assert!(state_dir.join(STAMP_FILE).exists());
        assert!(state_dir.join(STAGED_PNG_FILE).exists());

        // Matching version + source + custom icon entry skips redundant osascript invocation.
        let mut second_calls = 0usize;
        let deduped = process_sync(
            SyncInput {
                packaged: true,
                exec_path: exec.clone(),
                state_dir: state_dir.clone(),
                app_version: "0.1.90".into(),
                enabled: true,
                applied_in_session: false,
                payload: payload.clone(),
            },
            |_| has_icon.get(),
            |_, _| {
                second_calls += 1;
                Ok("set:ok".into())
            },
        );
        assert_eq!(deduped.status, BundleStatus::Applied);
        assert_eq!(second_calls, 0);

        // Auto-update version bump re-applies the icon automatically.
        let mut bump_calls = 0usize;
        let updated = process_sync(
            SyncInput {
                packaged: true,
                exec_path: exec.clone(),
                state_dir: state_dir.clone(),
                app_version: "0.1.91".into(),
                enabled: true,
                applied_in_session: true,
                payload: payload.clone(),
            },
            |_| has_icon.get(),
            |_, _| {
                bump_calls += 1;
                Ok("set:ok".into())
            },
        );
        assert_eq!(updated.status, BundleStatus::Applied);
        assert_eq!(bump_calls, 1);

        // Turning off opt-in resets the bundle icon and clears the stamp.
        let mut reset_arg = Some(PathBuf::new());
        let reset = process_sync(
            SyncInput {
                packaged: true,
                exec_path: exec,
                state_dir: state_dir.clone(),
                app_version: "0.1.91".into(),
                enabled: false,
                applied_in_session: true,
                payload,
            },
            |_| has_icon.get(),
            |_, img| {
                reset_arg = img.map(Path::to_path_buf);
                has_icon.set(false);
                Ok("reset:ok".into())
            },
        );
        assert_eq!(reset.status, BundleStatus::Reset);
        assert!(!reset.applied_in_session);
        assert_eq!(reset_arg, None);
        assert!(!state_dir.join(STAMP_FILE).exists());
        assert!(!has_icon.get());
    }

    #[test]
    fn reports_unwritable_on_translocated_or_readonly_bundles_and_supports_theme_icons() {
        let tmp = tempfile::tempdir().unwrap();
        let translocated = tmp
            .path()
            .join("AppTranslocation")
            .join("UUID")
            .join("Kettu.app");
        let exec = translocated
            .join("Contents")
            .join("MacOS")
            .join("kettu-desktop");
        fs::create_dir_all(exec.parent().unwrap()).unwrap();
        let theme_img = image::RgbaImage::from_pixel(32, 32, image::Rgba([0xfa, 0x56, 0x15, 0xff]));
        let payload = icon_payload(AppIcon::Kettu, Some(&theme_img)).unwrap();
        assert!(
            payload
                .as_ref()
                .is_some_and(|p| p.key.starts_with("theme:") && p.png_bytes.starts_with(b"\x89PNG"))
        );
        assert!(icon_payload(AppIcon::Kettu, None).unwrap().is_none());

        let outcome = process_sync(
            SyncInput {
                packaged: true,
                exec_path: exec,
                state_dir: tmp.path().join("state"),
                app_version: "0.1.90".into(),
                enabled: true,
                applied_in_session: false,
                payload,
            },
            |_| false,
            |_, _| panic!("translocated bundle must not spawn osascript"),
        );
        assert_eq!(outcome.status, BundleStatus::Unwritable);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_osascript_binary_exists_on_host() {
        assert!(Path::new(OSASCRIPT_BIN).exists());
    }
}
