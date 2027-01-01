//! Android SDK operations use the connected serial and a closed vocabulary.
//! adb shell concatenates its arguments, so arbitrary strings never reach it.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use kettu_host_core::desktop::runtime::builtin::android_snapshot;

use std::collections::HashSet;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};

struct CancelEntry {
    id: u64,
    serial: String,
    row_id: usize,
    session_id: Option<String>,
    cancel_fn: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct LeasesInner {
    active: HashMap<String, (terminal::Scope, Option<String>)>,
    cancels: Vec<CancelEntry>,
    next_cancel_id: u64,
}

pub(in super::super) struct CancelRegistration {
    leases: Leases,
    id: u64,
}

impl Drop for CancelRegistration {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.leases.0.lock() {
            inner.cancels.retain(|entry| entry.id != self.id);
        }
    }
}

#[derive(Default, Clone)]
pub(in super::super) struct Leases(Arc<Mutex<LeasesInner>>);

impl Leases {
    pub(super) fn app(&self, id: &str, owner: &terminal::Scope) -> ResultOf<String> {
        self.0
            .lock()
            .map_err(|_| "device_busy")?
            .active
            .get(id)
            .filter(|(scope, _)| scope == owner)
            .and_then(|(_, app)| app.clone())
            .ok_or("app_not_open")
    }

    pub(super) fn track_cancel(
        &self,
        serial: &str,
        owner: &terminal::Scope,
        token: &CancelToken,
    ) -> CancelRegistration {
        let token = token.clone();
        self.track_cancel_with(
            serial,
            owner.id,
            owner.session.as_deref(),
            Arc::new(move || token.cancel()),
        )
    }

    fn track_cancel_with(
        &self,
        serial: &str,
        row_id: usize,
        session_id: Option<&str>,
        cancel_fn: Arc<dyn Fn() + Send + Sync>,
    ) -> CancelRegistration {
        let id = if let Ok(mut inner) = self.0.lock() {
            inner.next_cancel_id = inner.next_cancel_id.wrapping_add(1);
            let id = inner.next_cancel_id;
            inner.cancels.push(CancelEntry {
                id,
                serial: serial.to_owned(),
                row_id,
                session_id: session_id.map(str::to_owned),
                cancel_fn,
            });
            id
        } else {
            0
        };
        CancelRegistration {
            leases: self.clone(),
            id,
        }
    }

    pub(in super::super) fn close_row(&self, id: usize) {
        let mut to_cancel = Vec::new();
        if let Ok(mut inner) = self.0.lock() {
            inner.active.retain(|_, (scope, _)| scope.id != id);
            let mut idx = 0;
            while idx < inner.cancels.len() {
                if inner.cancels[idx].row_id == id {
                    to_cancel.push(inner.cancels.swap_remove(idx).cancel_fn);
                } else {
                    idx += 1;
                }
            }
        }
        for cancel in to_cancel {
            cancel();
        }
    }

    pub(in super::super) fn revoke(&self, session_id: Option<&str>, serial: &str) -> bool {
        let mut changed = false;
        let mut to_cancel = Vec::new();
        if let Ok(mut inner) = self.0.lock() {
            let remove_active = inner.active.get(serial).is_some_and(|(scope, _)| {
                session_id.is_none_or(|sid| scope.session.as_deref() == Some(sid))
            });
            if remove_active {
                inner.active.remove(serial);
                changed = true;
            }
            let mut idx = 0;
            while idx < inner.cancels.len() {
                let matches = inner.cancels[idx].serial == serial
                    && session_id
                        .is_none_or(|sid| inner.cancels[idx].session_id.as_deref() == Some(sid));
                if matches {
                    to_cancel.push(inner.cancels.swap_remove(idx).cancel_fn);
                    changed = true;
                } else {
                    idx += 1;
                }
            }
        }
        for cancel in to_cancel {
            cancel();
        }
        changed
    }

    pub(in super::super) fn revoke_others(&self, keep_session_id: &str, serial: &str) -> bool {
        let mut changed = false;
        let mut to_cancel = Vec::new();
        if let Ok(mut inner) = self.0.lock() {
            let remove_active = inner
                .active
                .get(serial)
                .is_some_and(|(scope, _)| scope.session.as_deref() != Some(keep_session_id));
            if remove_active {
                inner.active.remove(serial);
                changed = true;
            }
            let mut idx = 0;
            while idx < inner.cancels.len() {
                let matches = inner.cancels[idx].serial == serial
                    && inner.cancels[idx].session_id.as_deref() != Some(keep_session_id);
                if matches {
                    to_cancel.push(inner.cancels.swap_remove(idx).cancel_fn);
                    changed = true;
                } else {
                    idx += 1;
                }
            }
        }
        for cancel in to_cancel {
            cancel();
        }
        changed
    }

    pub(in super::super) fn sync_rows(
        &self,
        bound_rows: &HashMap<usize, String>,
        live_sessions: &HashSet<String>,
        ended_sessions: &HashSet<String>,
    ) {
        let mut to_cancel = Vec::new();
        if let Ok(mut inner) = self.0.lock() {
            let is_valid = |row_id: usize, session_id: Option<&str>| -> bool {
                let Some(sid) = session_id else {
                    return false;
                };
                !ended_sessions.contains(sid)
                    && live_sessions.contains(sid)
                    && bound_rows.get(&row_id).map(String::as_str) == Some(sid)
            };
            inner
                .active
                .retain(|_, (scope, _)| is_valid(scope.id, scope.session.as_deref()));
            let mut idx = 0;
            while idx < inner.cancels.len() {
                if !is_valid(
                    inner.cancels[idx].row_id,
                    inner.cancels[idx].session_id.as_deref(),
                ) {
                    to_cancel.push(inner.cancels.swap_remove(idx).cancel_fn);
                } else {
                    idx += 1;
                }
            }
        }
        for cancel in to_cancel {
            cancel();
        }
    }

    fn check_available(&self, id: &str, owner: &terminal::Scope) -> ResultOf<()> {
        let inner = self.0.lock().map_err(|_| "device_busy")?;
        if inner
            .active
            .get(id)
            .is_some_and(|(other, _)| other != owner)
        {
            return Err("device_busy");
        }
        Ok(())
    }

    fn claim(
        &self,
        id: &str,
        owner: &terminal::Scope,
        control: &devices::AgentControl,
    ) -> ResultOf<()> {
        let mut inner = self.0.lock().map_err(|_| "device_busy")?;
        // Serialize the last ownership check with local revocation. Once the
        // manager removes a lease no late worker may recreate a local copy.
        if !control.still_owned() {
            return Err(control.map_error("cancelled"));
        }
        if inner
            .active
            .get(id)
            .is_some_and(|(other, _)| other != owner)
        {
            return Err("device_busy");
        }
        inner
            .active
            .entry(id.to_owned())
            .or_insert_with(|| (owner.clone(), None));
        Ok(())
    }

    fn release(&self, id: &str, owner: &terminal::Scope) -> ResultOf<bool> {
        let mut inner = self.0.lock().map_err(|_| "device_busy")?;
        if inner
            .active
            .get(id)
            .is_some_and(|(other, _)| other != owner)
        {
            return Err("device_busy");
        }
        Ok(inner.active.remove(id).is_some())
    }

    fn check(&self, id: &str, owner: &terminal::Scope, name: &str) -> ResultOf<()> {
        let mut inner = self.0.lock().map_err(|_| "device_busy")?;
        if inner
            .active
            .get(id)
            .is_some_and(|(other, _)| other != owner)
        {
            return Err("device_busy");
        }
        match name {
            "device_open" => {
                inner
                    .active
                    .entry(id.to_owned())
                    .or_insert_with(|| (owner.clone(), None));
            }
            "device_close" => {
                inner.active.remove(id).ok_or("device_not_open")?;
            }
            _ => (),
        }
        Ok(())
    }

    #[cfg(test)]
    pub(in super::super) fn claim_for_test(
        &self,
        row_id: usize,
        session_id: &str,
        serial: &str,
        app: Option<&str>,
    ) {
        if let Ok(mut inner) = self.0.lock() {
            inner.active.insert(
                serial.to_owned(),
                (
                    terminal::Scope {
                        id: row_id,
                        session: Some(session_id.to_owned()),
                        project: "project".into(),
                        base: "project".into(),
                    },
                    app.map(str::to_owned),
                ),
            );
        }
    }

    #[cfg(test)]
    pub(in super::super) fn has_lease(&self, serial: &str, session_id: Option<&str>) -> bool {
        self.0.lock().ok().is_some_and(|inner| {
            inner.active.get(serial).is_some_and(|(scope, _)| {
                session_id.is_none_or(|sid| scope.session.as_deref() == Some(sid))
            })
        })
    }

    #[cfg(test)]
    pub(in super::super) fn track_cancel_flag(
        &self,
        serial: &str,
        row_id: usize,
        session_id: Option<&str>,
        flag: Arc<AtomicBool>,
    ) -> CancelRegistration {
        self.track_cancel_with(
            serial,
            row_id,
            session_id,
            Arc::new(move || flag.store(true, Ordering::Release)),
        )
    }
}

pub(super) fn schema(name: &str) -> Option<Value> {
    let coordinate = json!({"type":"integer","minimum":0,"maximum":65535});
    let text = json!({"type":"string","minLength":1,"maxLength":256});
    let (mut fields, mut required) = match name {
        "device_list" => return Some(object(json!({}), vec![])),
        "device_logs" => (
            json!({"lines":{"type":"integer","minimum":1,"maximum":2000}}),
            vec![],
        ),
        "device_install_app" => (
            json!({"path":{"type":"string","minLength":5,"maxLength":512,"description":"Project-relative APK file to install. Existing apps are not replaced."}}),
            vec!["path"],
        ),
        "device_open" | "device_close" | "device_screenshot" | "device_snapshot" => {
            (json!({}), vec![])
        }
        "device_open_url" => (
            json!({"url":{"type":"string","minLength":1,"maxLength":2048,"description":"HTTP(S) URL without credentials, query, or fragment."}}),
            vec!["url"],
        ),
        "device_set_location" => (
            json!({"latitude":{"type":"number","minimum":-90,"maximum":90},"longitude":{"type":"number","minimum":-180,"maximum":180}}),
            vec!["latitude", "longitude"],
        ),
        "device_set_permission" => (
            json!({"app":text,"grant":{"type":"boolean"},"permission":{"type":"string","enum":["camera","microphone","photos","contacts","notifications","calendar","location"]}}),
            vec!["app", "permission", "grant"],
        ),
        "device_tap" => (
            json!({"x":coordinate,"y":coordinate,"ref":{"type":"string","minLength":3,"maxLength":40,"description":"Pass the current device_snapshot ref, or x and y coordinates."},"long":{"type":"boolean"}}),
            vec![],
        ),
        "device_swipe" => (
            json!({"fromX":coordinate,"fromY":coordinate,"toX":coordinate,"toY":coordinate}),
            vec!["fromX", "fromY", "toX", "toY"],
        ),
        "device_scroll" => (
            json!({"direction":{"type":"string","enum":["up","down","left","right"]}}),
            vec!["direction"],
        ),
        "device_press_button" => (
            json!({"button":{"type":"string","enum":["home","back","recents","lock","volumeUp","volumeDown"]}}),
            vec!["button"],
        ),
        "device_rotate" => (
            json!({"orientation":{"type":"string","enum":["portrait","portrait_upside_down","landscape_left","landscape_right"]}}),
            vec!["orientation"],
        ),
        "device_set_appearance" => (
            json!({"mode":{"type":"string","enum":["light","dark"]}}),
            vec!["mode"],
        ),
        "device_launch_app" | "device_terminate_app" => (json!({"app":text}), vec!["app"]),
        "device_fill" => (
            json!({"ref":{"type":"string","minLength":3,"maxLength":40},"text":{"type":"string","maxLength":1000,"description":"Replace a non-password Android EditText with ASCII text. Empty text clears the field."}}),
            vec!["ref", "text"],
        ),
        "device_type" => (
            json!({"text":{"type":"string","minLength":1,"maxLength":1000,"description":"ASCII words, spaces and basic punctuation only. Never enter a password."}}),
            vec!["text"],
        ),
        _ => return None,
    };
    fields["deviceId"] = text;
    required.push("deviceId");
    Some(object(fields, required))
}

fn serial(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 240
        && raw.as_bytes()[0].is_ascii_alphanumeric()
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:@".contains(&c))
}

pub(super) fn target(args: &Value) -> ResultOf<String> {
    if let Some(path) = args["path"].as_str() {
        apk_name(path)?;
    }
    if let Some(uri) = args["url"].as_str() {
        web_address(uri)?;
    }
    if args.get("deviceId").is_none() {
        return Ok(String::new());
    }
    args["deviceId"]
        .as_str()
        .and_then(|id| id.strip_prefix("android:"))
        .filter(|id| serial(id))
        .map(str::to_owned)
        .ok_or("invalid_device")
}

fn apk_name(path: &str) -> ResultOf<()> {
    if !path.ends_with(".apk")
        || path.contains(':')
        || path.contains(char::is_control)
        || path.split(['/', '\\']).any(|s| {
            s.is_empty()
                || s.ends_with(['.', ' '])
                || s.starts_with('.')
                || s.chars()
                    .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        })
    {
        return Err("invalid_request");
    }
    Ok(())
}

fn apk(project: &str, name: &str) -> ResultOf<(PathBuf, std::fs::File)> {
    apk_name(name)?;
    let denied = "operation_restricted";
    let root = std::fs::canonicalize(project).map_err(|_| denied)?;
    let mut path = root.clone();
    for segment in name.split(['/', '\\']) {
        path.push(segment);
        let meta = std::fs::symlink_metadata(&path).map_err(|_| denied)?;
        if meta.is_symlink() {
            return Err(denied);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(denied);
            }
        }
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(1);
    }
    let mut file = open.open(&path).map_err(|_| denied)?;
    let info = file.metadata().map_err(|_| denied)?;
    if !info.is_file()
        || info.len() > 512 * 1024 * 1024
        || std::fs::canonicalize(&path).map_err(|_| denied)? != path
    {
        return Err(denied);
    }
    let mut magic = [0; 4];
    file.read_exact(&mut magic).map_err(|_| denied)?;
    if &magic != b"PK\x03\x04" {
        return Err(denied);
    }
    Ok((path, file))
}

fn web_address(uri: &str) -> ResultOf<String> {
    let url = url::Url::parse(uri).map_err(|_| "invalid_request")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || uri.contains(char::is_control)
        || !url
            .as_str()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~:/%".contains(&b))
    {
        return Err("operation_restricted");
    }
    Ok(url.to_string())
}

fn platform_tools(
    dirs: impl Iterator<Item = PathBuf>,
    owner: &terminal::Scope,
) -> ResultOf<PathBuf> {
    let roots = [&owner.project, &owner.base]
        .map(|p| std::fs::canonicalize(p).map_err(|_| "project_unavailable"));
    let [project, base] = roots;
    let roots = [project?, base?];
    for dir in dirs {
        if !dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("platform-tools"))
            || !local_directory(&dir)
            || !["adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll"]
                .iter()
                .all(|name| regular(&dir.join(name), false))
        {
            continue;
        }
        // A project (including a separate worktree) must never supply the SDK.
        let Ok(actual) = std::fs::canonicalize(&dir) else {
            continue;
        };
        if actual.ancestors().any(|parent| {
            roots
                .iter()
                .any(|root| parent.as_os_str().eq_ignore_ascii_case(root.as_os_str()))
        }) {
            continue;
        }
        return Ok(dir.join("adb.exe"));
    }
    Err("android_sdk_missing")
}

fn adb(owner: &terminal::Scope) -> ResultOf<PathBuf> {
    let dirs = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .chain(std::env::var_os("LOCALAPPDATA").map(|s| PathBuf::from(s).join("Android/Sdk")));
    let paths = std::env::var_os("PATH").unwrap_or_default();
    platform_tools(
        dirs.map(|p| p.join("platform-tools"))
            .chain(std::env::split_paths(&paths)),
        owner,
    )
}

type Adb<'a> = &'a dyn Fn() -> ResultOf<Command>;

fn call(adb: Adb<'_>, id: &str, args: &[&str], cancel: &CancelToken) -> ResultOf<Vec<u8>> {
    let mut cmd = adb()?;
    if !id.is_empty() {
        cmd.args(["-s", id]);
    }
    cmd.args(args);
    execute(cmd, cancel, true, |input, output| {
        drop(input);
        let mut bytes = vec![];
        output
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "driver_disconnected")?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err("response_too_large");
        }
        Ok(bytes)
    })
}

fn devices(bytes: &[u8]) -> ResultOf<Vec<Value>> {
    let data = std::str::from_utf8(bytes).map_err(|_| "invalid_result")?;
    let mut lines = data.lines();
    if lines
        .next()
        .is_none_or(|line| line.trim() != "List of devices attached")
    {
        return Err("invalid_result");
    }
    let mut out = vec![];
    for line in lines.filter(|s| !s.trim().is_empty()) {
        let mut cols = line.split_ascii_whitespace();
        let serial = cols.next().filter(|s| serial(s)).ok_or("invalid_result")?;
        let ready = cols.next().ok_or("invalid_result")? == "device";
        let model = cols
            .find_map(|v| v.strip_prefix("model:"))
            .unwrap_or("Android");
        let emulator = serial.starts_with("emulator-");
        out.push(
            json!({"id":format!("android:{serial}"),"name":model,"platform":"android",
            "kind":if emulator {"emulator"}else{"physical"},
            "state":if !ready {"unavailable"} else if emulator {"booted"}else{"connected"}}),
        );
    }
    Ok(out)
}

fn action(name: &str, args: &Value, size: Option<(u32, u32)>) -> ResultOf<Vec<String>> {
    let text = |field: &str| args[field].as_str().ok_or("invalid_request");
    let point = |field: &str| {
        args[field]
            .as_u64()
            .filter(|v| *v <= 65535)
            .map(|v| v.to_string())
            .ok_or("invalid_request")
    };
    let command = match name {
        "device_press_button" => {
            let code = match text("button")? {
                "home" => "3",
                "back" => "4",
                "recents" => "187",
                "lock" => "223",
                "volumeUp" => "24",
                "volumeDown" => "25",
                _ => return Err("invalid_request"),
            };
            format!("input keyevent {code}")
        }
        "device_tap" => {
            let x = point("x")?;
            let y = point("y")?;
            if args["long"] == true {
                format!("input swipe {x} {y} {x} {y} 800")
            } else {
                format!("input tap {x} {y}")
            }
        }
        "device_swipe" => format!(
            "input swipe {} {} {} {} 300",
            point("fromX")?,
            point("fromY")?,
            point("toX")?,
            point("toY")?
        ),
        "device_scroll" => {
            let (w, h) = size.ok_or("invalid_result")?;
            let (x, y) = (w / 2, h / 2);
            let (x1, y1, x2, y2) = match text("direction")? {
                "up" => (x, h / 4, x, h - h / 4),
                "down" => (x, h - h / 4, x, h / 4),
                "left" => (w / 4, y, w - w / 4, y),
                "right" => (w - w / 4, y, w / 4, y),
                _ => return Err("invalid_request"),
            };
            format!("input swipe {x1} {y1} {x2} {y2} 300")
        }
        "device_rotate" => {
            let rotation = match text("orientation")? {
                "portrait" => 0,
                "landscape_left" => 1,
                "portrait_upside_down" => 2,
                "landscape_right" => 3,
                _ => return Err("invalid_request"),
            };
            format!("wm user-rotation lock {rotation}")
        }
        "device_set_appearance" => match text("mode")? {
            "dark" => "cmd uimode night yes".into(),
            "light" => "cmd uimode night no".into(),
            _ => return Err("invalid_request"),
        },
        "device_open_url" => format!(
            "am start -W -a android.intent.action.VIEW -d {}",
            web_address(text("url")?)?
        ),
        "device_set_location" => {
            let lat = args["latitude"]
                .as_f64()
                .filter(|n| (-90.0..=90.0).contains(n))
                .ok_or("invalid_request")?;
            let lon = args["longitude"]
                .as_f64()
                .filter(|n| (-180.0..=180.0).contains(n))
                .ok_or("invalid_request")?;
            if !text("deviceId")?.starts_with("android:emulator-") {
                return Err("operation_restricted");
            }
            return Ok(vec![
                "emu".into(),
                "geo".into(),
                "fix".into(),
                lon.to_string(),
                lat.to_string(),
            ]);
        }
        "device_launch_app" | "device_terminate_app" | "device_set_permission" => {
            let app = text("app")?;
            if !app.contains('.')
                || !app.split('.').all(|seg| {
                    seg.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                        && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            {
                return Err("invalid_request");
            }
            if name == "device_set_permission" {
                let permission = match text("permission")? {
                    "camera" => "CAMERA",
                    "microphone" => "RECORD_AUDIO",
                    "photos" => "READ_MEDIA_IMAGES",
                    "contacts" => "READ_CONTACTS",
                    "notifications" => "POST_NOTIFICATIONS",
                    "calendar" => "READ_CALENDAR",
                    "location" => "ACCESS_COARSE_LOCATION",
                    _ => return Err("invalid_request"),
                };
                let mode = if args["grant"].as_bool().ok_or("invalid_request")? {
                    "grant"
                } else {
                    "revoke"
                };
                format!("pm {mode} {app} android.permission.{permission}")
            } else if name == "device_launch_app" {
                format!(
                    "am start -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -p {app}"
                )
            } else {
                format!("am force-stop {app}")
            }
        }
        "device_type" => {
            let value = text("text")?;
            if value.is_empty()
                || !value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b" ._:@-".contains(&c))
            {
                return Err("invalid_request");
            }
            format!("input text {}", value.replace(' ', "%s"))
        }
        _ => return Err("unsupported_op"),
    };
    Ok(std::iter::once("shell")
        .chain(command.split_ascii_whitespace())
        .map(str::to_owned)
        .collect())
}

fn screen(exe: Adb<'_>, id: &str, cancel: &CancelToken) -> ResultOf<Vec<Value>> {
    let data = call(
        exe,
        id,
        &["exec-out", "uiautomator", "dump", "/dev/tty"],
        cancel,
    )?;
    android_snapshot(&data, id)
}

// The soft keyboard can move the field when it receives focus. Re-find it by
// package and resource ID instead of writing to the old coordinates.
fn edit_field<'a>(nodes: &'a [Value], target: &Value, focused: bool) -> ResultOf<&'a Value> {
    if target["protected"] != false
        || !target["class"]
            .as_str()
            .is_some_and(|v| v.ends_with("EditText"))
        || !["package", "resource-id"]
            .iter()
            .all(|key| target[*key].as_str().is_some_and(|s| !s.is_empty()))
    {
        return Err("operation_restricted");
    }
    let mut fields = nodes.iter().filter(|row| {
        row["package"] == target["package"] && row["resource-id"] == target["resource-id"]
    });
    let field = fields.next().ok_or("stale_reference")?;
    if fields.next().is_some()
        || field["protected"] != false
        || field["class"] != target["class"]
        || field["x"].is_null()
        || focused && field["focused"] != true
    {
        return Err("stale_reference");
    }
    Ok(field)
}

fn fill(
    exe: Adb<'_>,
    id: &str,
    cancel: &CancelToken,
    args: &Value,
    nodes: &[Value],
) -> ResultOf<Value> {
    let text = args["text"].as_str().ok_or("invalid_request")?;
    let insertion = if text.is_empty() {
        None
    } else {
        Some(action("device_type", args, None)?)
    };
    let target = nodes
        .iter()
        .find(|n| n["ref"] == args["ref"])
        .ok_or("stale_reference")?;
    let input = edit_field(nodes, target, false)?;
    if input["focused"] != true {
        let tap = action("device_tap", input, None)?;
        call(
            exe,
            id,
            &tap.iter().map(String::as_str).collect::<Vec<_>>(),
            cancel,
        )?;
    }
    let current = screen(exe, id, cancel)?;
    let field = edit_field(&current, target, true)?;
    if field["text"] != target["text"] {
        return Err("stale_reference");
    }
    if !field["text"].is_null() {
        // Android's input keycombination command sends Ctrl+A. Older devices
        // with no such command must fail before any deletion is sent.
        let response = call(
            exe,
            id,
            &["shell", "input", "keycombination", "113", "29"],
            cancel,
        )?;
        if !response.is_empty() {
            return Err("device_action_failed");
        }
        call(exe, id, &["shell", "input", "keyevent", "67"], cancel)?;
        let cleared = screen(exe, id, cancel)?;
        if !edit_field(&cleared, target, true)?["text"].is_null() {
            return Err("device_action_failed");
        }
    }
    if let Some(words) = insertion {
        call(
            exe,
            id,
            &words.iter().map(String::as_str).collect::<Vec<_>>(),
            cancel,
        )?;
        let updated = screen(exe, id, cancel)?;
        if edit_field(&updated, target, true)?["text"] != text {
            return Err("device_action_failed");
        }
    }
    Ok(json!({"deviceId":args["deviceId"],"applied":true}))
}

pub(super) fn run(
    name: &str,
    args: Value,
    id: &str,
    cancel: &CancelToken,
    leases: Leases,
    owner: terminal::Scope,
    control: Option<devices::AgentControl>,
) -> ResultOf<Value> {
    if let Some(ctrl) = control.as_ref() {
        ctrl.check_active()?;
    } else if cancel.is_cancelled() {
        return Err("cancelled");
    }
    if name == "device_close" {
        if let Some(ctrl) = control.as_ref() {
            ctrl.begin_action(true)?;
        }
        let released_local = leases.release(id, &owner)?;
        let released_manager = match control.as_ref() {
            Some(ctrl) => ctrl.release_lease()?,
            None => false,
        };
        if !released_local && !released_manager {
            return Err("device_not_open");
        }
        return result(Ok(json!({"deviceId":args["deviceId"],"released":true})))
            .map_err(|_| "invalid_result");
    }
    let exe = adb(&owner)?;
    connected_with_control(
        &|| command(&exe),
        name,
        args,
        id,
        cancel,
        leases,
        owner,
        control,
    )
}

#[cfg(all(test, windows))]
pub(super) fn connected(
    exe: Adb<'_>,
    name: &str,
    args: Value,
    id: &str,
    cancel: &CancelToken,
    leases: Leases,
    owner: terminal::Scope,
) -> ResultOf<Value> {
    connected_with_control(exe, name, args, id, cancel, leases, owner, None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn connected_with_control(
    exe: Adb<'_>,
    name: &str,
    mut args: Value,
    id: &str,
    cancel: &CancelToken,
    leases: Leases,
    owner: terminal::Scope,
    control: Option<devices::AgentControl>,
) -> ResultOf<Value> {
    let map_err = |err: &'static str| match control.as_ref() {
        Some(ctrl) => ctrl.map_error(err),
        None => err,
    };
    if let Some(ctrl) = control.as_ref() {
        ctrl.begin_action(true)?;
    }
    let rows = devices(&call(exe, "", &["devices", "-l"], cancel).map_err(map_err)?)?;
    if name == "device_list" {
        return result(Ok(json!({"devices":rows,"platform":"android"})))
            .map_err(|_| "invalid_result");
    }
    if !rows
        .iter()
        .any(|v| v["id"] == args["deviceId"] && v["state"] != "unavailable")
    {
        return Err("device_unavailable");
    }
    if let Some(ctrl) = control.as_ref() {
        ctrl.check_active()?;
    } else if cancel.is_cancelled() {
        return Err("cancelled");
    }
    if let Some(ctrl) = control.as_ref() {
        leases.check_available(id, &owner)?;
        ctrl.claim_lease()?;
        leases.claim(id, &owner, ctrl)?;
    } else {
        leases.check(id, &owner, name)?;
    }
    if name == "device_open" {
        return result(Ok(json!({"deviceId":args["deviceId"],"claimed":true})))
            .map_err(|_| "invalid_result");
    }
    if name == "device_install_app" {
        let (path, _file) = apk(
            &owner.project,
            args["path"].as_str().ok_or("invalid_request")?,
        )?;
        if let Some(ctrl) = control.as_ref() {
            ctrl.check_active()?;
        }
        let output = call(
            exe,
            id,
            &["install", "-R", path.to_str().ok_or("invalid_request")?],
            cancel,
        )
        .map_err(map_err)?;
        if !String::from_utf8_lossy(&output)
            .lines()
            .any(|l| l.trim() == "Success")
        {
            return Err("device_action_failed");
        }
        if let Some(ctrl) = control.as_ref() {
            ctrl.emit_act(None);
        }
        return result(Ok(json!({"deviceId":args["deviceId"],"installed":true})))
            .map_err(|_| "invalid_result");
    }
    if name == "device_logs" {
        let app = leases.app(id, &owner)?;
        if args["app"] != app {
            return Err("conflict");
        }
        let output = call(exe, id, &["shell", "pidof", &app], cancel).map_err(map_err)?;
        let pid = std::str::from_utf8(&output)
            .map_err(|_| "invalid_result")?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|pid| *pid > 0)
            .ok_or("app_not_open")?;
        let lines = args["lines"].as_u64().unwrap_or(200).to_string();
        let logs = call(
            exe,
            id,
            &["logcat", "-d", &format!("--pid={pid}"), "-t", &lines],
            cancel,
        )
        .map_err(map_err)?;
        if call(exe, id, &["shell", "pidof", &app], cancel).map_err(map_err)? != output {
            return Err("app_not_open");
        }
        let text = std::str::from_utf8(&logs).map_err(|_| "invalid_result")?;
        if text.len() > 1024 * 1024 {
            return Err("response_too_large");
        }
        let logs = kettu_host_core::desktop::runtime::builtin::redact_tool_text(text);
        if let Some(ctrl) = control.as_ref() {
            ctrl.check_active()?;
        }
        return result(Ok(json!({"app":app,"logs":logs}))).map_err(|_| "invalid_result");
    }
    if matches!(name, "device_snapshot" | "device_type" | "device_fill")
        || name == "device_tap" && args.get("ref").is_some()
    {
        let nodes = screen(exe, id, cancel).map_err(map_err)?;
        if name == "device_fill" {
            if let Some(ctrl) = control.as_ref() {
                ctrl.check_active()?;
            }
            let value = fill(exe, id, cancel, &args, &nodes).map_err(map_err)?;
            if let Some(ctrl) = control.as_ref() {
                ctrl.emit_act(None);
            }
            return result(Ok(value)).map_err(|_| "invalid_result");
        }
        if name == "device_snapshot" {
            if let Some(ctrl) = control.as_ref() {
                ctrl.check_active()?;
            }
            return result(Ok(json!({"deviceId":args["deviceId"],"elements":nodes})))
                .map_err(|_| "invalid_result");
        }
        if name == "device_type" {
            if !nodes.iter().any(|n| {
                n["focused"] == true
                    && n["protected"] == false
                    && n["class"]
                        .as_str()
                        .is_some_and(|class| class.ends_with("EditText"))
            }) {
                return Err("operation_restricted");
            }
        } else {
            if args.get("x").is_some() || args.get("y").is_some() {
                return Err("invalid_request");
            }
            let node = nodes
                .iter()
                .find(|n| n["ref"] == args["ref"])
                .ok_or("stale_reference")?;
            args["x"] = node["x"].clone();
            args["y"] = node["y"].clone();
        }
    }
    if name == "device_screenshot" {
        let bytes = call(exe, id, &["exec-out", "screencap", "-p"], cancel).map_err(map_err)?;
        if let Some(ctrl) = control.as_ref() {
            ctrl.check_active()?;
        }
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || !bytes.ends_with(b"IEND\xaeB\x60\x82") {
            return Err("invalid_result");
        }
        return Ok(
            json!({"content":[{"type":"image","data":STANDARD.encode(bytes),"mimeType":"image/png"}]}),
        );
    }
    let size = if name == "device_scroll" {
        let bytes = call(exe, id, &["shell", "wm", "size"], cancel).map_err(map_err)?;
        let value = std::str::from_utf8(&bytes).map_err(|_| "invalid_result")?;
        let (w, h) = value
            .split_ascii_whitespace()
            .last()
            .and_then(|v| v.split_once('x'))
            .ok_or("invalid_result")?;
        Some((
            w.parse().map_err(|_| "invalid_result")?,
            h.parse().map_err(|_| "invalid_result")?,
        ))
    } else {
        None
    };
    let words = action(name, &args, size)?;
    if let Some(ctrl) = control.as_ref() {
        ctrl.check_active()?;
    }
    let params: Vec<_> = words.iter().map(String::as_str).collect();
    let output = call(exe, id, &params, cancel).map_err(map_err)?;
    let text = String::from_utf8(output).map_err(|_| "invalid_result")?;
    if text.lines().any(|line| {
        line.contains("Error:") || line.contains("Exception") || line.contains("Permission denied")
    }) || matches!(name, "device_launch_app" | "device_open_url")
        && !text.lines().any(|line| line.trim() == "Status: ok")
        || name == "device_set_location" && !text.lines().any(|line| line.trim() == "OK")
    {
        return Err("device_action_failed");
    }
    if matches!(name, "device_launch_app" | "device_terminate_app") {
        let mut inner = leases.0.lock().map_err(|_| "device_busy")?;
        if cancel.is_cancelled() || control.as_ref().is_some_and(|ctrl| !ctrl.still_owned()) {
            return Err(map_err("cancelled"));
        }
        if name == "device_launch_app" {
            inner.active.insert(
                id.to_owned(),
                (owner, args["app"].as_str().map(str::to_owned)),
            );
        } else if let Some((_, app)) = inner.active.get_mut(id)
            && app.as_deref() == args["app"].as_str()
        {
            *app = None
        }
    }
    if let Some(ctrl) = control.as_ref() {
        let point = if name == "device_tap" {
            args["x"].as_f64().zip(args["y"].as_f64())
        } else {
            None
        };
        ctrl.emit_act(point);
    }
    result(Ok(json!({"deviceId":args["deviceId"],"applied":true}))).map_err(|_| "invalid_result")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_requires_local_platform_tools_outside_project_and_worktree() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let owner = terminal::Scope {
            id: 1,
            session: Some("one".into()),
            project: root.path().join("worktree").to_str().unwrap().into(),
            base: root.path().join("project").to_str().unwrap().into(),
        };
        let dirs = [
            "worktree/platform-tools",
            "project/platform-tools",
            "bin",
            "sdk/platform-tools",
        ]
        .map(|relative| root.path().join(relative));
        for dir in &dirs {
            fs::create_dir_all(dir).unwrap();
            for file in ["adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll"] {
                fs::write(dir.join(file), b"fixture").unwrap();
            }
        }
        let lookup = || platform_tools(dirs.iter().cloned(), &owner);
        assert_eq!(lookup().unwrap(), dirs[3].join("adb.exe"));
        fs::remove_file(dirs[3].join("AdbWinUsbApi.dll")).unwrap();
        assert_eq!(lookup(), Err("android_sdk_missing"));
        assert!(!local_directory(&dirs[3].join("../platform-tools")));
        assert!(!local_directory(Path::new("platform-tools")));
        #[cfg(windows)]
        assert!(!local_directory(Path::new(
            r"\\example.test\sdk\platform-tools"
        )));
    }
    #[test]
    fn device_fill_requires_one_matching_editable_non_password_field() {
        let field = json!({"class":"android.widget.EditText","package":"org.test","resource-id":"org.test:id/name","x":70,"y":38,"focused":true,"protected":false});
        let mut moved = field.clone();
        moved["y"] = json!(16);
        assert!(edit_field(std::slice::from_ref(&moved), &field, true).is_ok());
        assert!(edit_field(&[moved.clone(), field.clone()], &field, true).is_err());
        for (key, value) in [
            ("focused", json!(false)),
            ("protected", json!(true)),
            ("package", json!("other")),
            ("class", json!("Button")),
        ] {
            let mut changed = moved.clone();
            changed[key] = value;
            assert!(edit_field(&[changed], &field, true).is_err());
        }
    }
    #[test]
    fn apk_requires_regular_project_relative_files() {
        for path in [
            "../evil.apk",
            "C:/outside.apk",
            "//share/drop.apk",
            "bad.apk:stream.apk",
            "a/./b.apk",
            "not_apk.zip",
        ] {
            assert!(apk_name(path).is_err());
        }
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("app.apk"), b"PK\x03\x04").unwrap();
        assert!(apk(root.path().to_str().unwrap(), "app.apk").is_ok());
    }
    #[test]
    fn device_claims_exclude_other_sessions_until_release_or_detach() {
        let leases = Leases::default();
        let a = terminal::Scope {
            id: 1,
            session: Some("a".into()),
            project: "project".into(),
            base: "root".into(),
        };
        let b = terminal::Scope {
            id: 2,
            session: Some("b".into()),
            ..a.clone()
        };
        leases.check("phone", &a, "device_open").unwrap();
        assert_eq!(
            leases.check("phone", &b, "device_close"),
            Err("device_busy")
        );
        assert_eq!(
            leases.check("phone", &b, "device_snapshot"),
            Err("device_busy")
        );
        leases.close_row(1);
        leases.check("phone", &b, "device_open").unwrap();
        leases.check("phone", &b, "device_close").unwrap();
        assert_eq!(
            leases.check("phone", &b, "device_close"),
            Err("device_not_open")
        );
    }

    #[test]
    fn device_actions_restrict_web_links_emulators_and_app_permissions() {
        for url in [
            "javascript:alert(1)",
            "https://host/path;id",
            "https://login:password@host/a",
            "https://host/?token=secret",
        ] {
            assert!(web_address(url).is_err());
        }
        assert_eq!(
            web_address("https://example.test/app").unwrap(),
            "https://example.test/app"
        );
        let mut coords = json!({"deviceId":"android:physical","latitude":12,"longitude":-80});
        assert_eq!(
            action("device_set_location", &coords, None),
            Err("operation_restricted")
        );
        coords["deviceId"] = json!("android:emulator-5554");
        assert_eq!(
            action("device_set_location", &coords, None)
                .unwrap()
                .join(" "),
            "emu geo fix -80 12"
        );
        assert_eq!(
            action(
                "device_set_permission",
                &json!({"app":"org.example","permission":"camera","grant":false}),
                None
            )
            .unwrap()
            .join(" "),
            "shell pm revoke org.example android.permission.CAMERA"
        );
    }

    #[test]
    fn adb_rejects_unavailable_devices_and_shell_syntax() {
        let rows=devices(b"List of devices attached\r\nemulator-5554 device model:Pixel_7\r\nabc unauthorized\r\n").unwrap();
        assert_eq!(rows[0]["state"], "booted");
        assert_eq!(rows[1]["state"], "unavailable");
        assert_eq!(
            target(&json!({"deviceId":"android:--help"})),
            Err("invalid_device")
        );
        assert_eq!(
            action("device_type", &json!({"text":"abc; xyz"}), None),
            Err("invalid_request")
        );
        assert_eq!(
            action("device_terminate_app", &json!({"app":"com.test$(x)"}), None),
            Err("invalid_request")
        );
        assert_eq!(
            action(
                "device_scroll",
                &json!({"direction":"down"}),
                Some((1080, 1920))
            )
            .unwrap()
            .join(" "),
            "shell input swipe 540 1440 540 480 300"
        );
    }

    #[test]
    fn device_leases_revoke_forget_move_and_row_sync_cancel_and_clear_state() {
        let leases = Leases::default();
        let a = terminal::Scope {
            id: 1,
            session: Some("sess-a".into()),
            project: "project".into(),
            base: "project".into(),
        };
        let b = terminal::Scope {
            id: 2,
            session: Some("sess-b".into()),
            ..a.clone()
        };
        leases.claim_for_test(1, "sess-a", "emulator-5554", Some("com.example.a"));
        leases.claim_for_test(2, "sess-b", "emulator-5556", Some("com.example.b"));

        let flag_a = Arc::new(AtomicBool::new(false));
        let flag_b = Arc::new(AtomicBool::new(false));
        let _reg_a = leases.track_cancel_flag("emulator-5554", 1, Some("sess-a"), flag_a.clone());
        let _reg_b = leases.track_cancel_flag("emulator-5556", 2, Some("sess-b"), flag_b.clone());

        // Session-scoped revoke stops only the matching session's lease and cancels its call.
        assert!(!leases.revoke(Some("sess-b"), "emulator-5554"));
        assert!(!flag_a.load(Ordering::Acquire));
        assert!(leases.has_lease("emulator-5554", Some("sess-a")));

        assert!(leases.revoke(Some("sess-a"), "emulator-5554"));
        assert!(flag_a.load(Ordering::Acquire));
        assert!(!flag_b.load(Ordering::Acquire));
        assert!(!leases.has_lease("emulator-5554", None));
        assert_eq!(leases.app("emulator-5554", &a), Err("app_not_open"));
        assert_eq!(leases.app("emulator-5556", &b).unwrap(), "com.example.b");

        // Forget (session_id = None) stops any session's lease and cancels its active call.
        assert!(leases.revoke(None, "emulator-5556"));
        assert!(flag_b.load(Ordering::Acquire));
        assert!(!leases.has_lease("emulator-5556", None));
        assert_eq!(leases.app("emulator-5556", &b), Err("app_not_open"));

        // Move (revoke_others) drops prior session while keeping new owner.
        leases.claim_for_test(1, "sess-a", "emulator-5554", Some("com.example.a"));
        let move_flag = Arc::new(AtomicBool::new(false));
        let _reg_move =
            leases.track_cancel_flag("emulator-5554", 1, Some("sess-a"), move_flag.clone());
        assert!(leases.revoke_others("sess-b", "emulator-5554"));
        assert!(move_flag.load(Ordering::Acquire));
        assert!(!leases.has_lease("emulator-5554", Some("sess-a")));

        // Row sync clears leases and cancels tokens for rebound or ended rows.
        leases.claim_for_test(1, "sess-a", "emulator-5554", None);
        leases.claim_for_test(2, "sess-b", "emulator-5556", None);
        let sync_flag_a = Arc::new(AtomicBool::new(false));
        let sync_flag_b = Arc::new(AtomicBool::new(false));
        let _reg_sa =
            leases.track_cancel_flag("emulator-5554", 1, Some("sess-a"), sync_flag_a.clone());
        let _reg_sb =
            leases.track_cancel_flag("emulator-5556", 2, Some("sess-b"), sync_flag_b.clone());
        let mut bound = HashMap::new();
        bound.insert(1, "sess-other".to_owned());
        bound.insert(2, "sess-b".to_owned());
        let live: HashSet<String> = ["sess-b".to_owned(), "sess-other".to_owned()]
            .into_iter()
            .collect();
        let ended: HashSet<String> = ["sess-a".to_owned()].into_iter().collect();
        leases.sync_rows(&bound, &live, &ended);
        assert!(sync_flag_a.load(Ordering::Acquire));
        assert!(!sync_flag_b.load(Ordering::Acquire));
        assert!(!leases.has_lease("emulator-5554", None));
        assert!(leases.has_lease("emulator-5556", Some("sess-b")));
    }
}
