//! Local code editors & IDEs detection and safe launching for `desktop::files`.
//!
//! Mirrors `native/desktop/preview/live-editors.ts`: real executable paths remain strictly
//! host-side; the UI only references editor IDs. Persisted state lives at `<profile>/editors.json`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::outside::os_home_dir;
use super::platform::{
    close_file, is_rename_refused, is_taken_io, open_exclusive_file, unique_hex_token,
    validate_local_action_path,
};
use super::roots;
use super::{
    check_optional_fields, is_symlink_or_reparse, resolve_strict, sha256_hex, validate_root,
};

const PATH_MAX_CHARS: usize = 4_096;
const ID_MAX_CHARS: usize = 256;
const NAME_MAX_CHARS: usize = 256;
const MAX_CUSTOM: usize = 10;
const MAX_EDITORS_JSON_BYTES: usize = 256 * 1024;
const DETECTION_TTL: Duration = Duration::from_secs(60);
const CUSTOM_PREFIX: &str = "custom:";

struct KnownEditor {
    id: &'static str,
    name: &'static str,
    bundles: &'static [&'static str],
    command: Option<&'static str>,
    win_commands: &'static [&'static str],
    win_kind: WinKnownKind,
}

#[derive(Clone, Copy)]
enum WinKnownKind {
    None,
    VsCode,
    VsCodeInsiders,
    Cursor,
    Windsurf,
    Zed,
    SublimeText,
}

const KNOWN_EDITORS: &[KnownEditor] = &[
    KnownEditor {
        id: "vscode",
        name: "Visual Studio Code",
        bundles: &["Visual Studio Code"],
        command: Some("code"),
        win_commands: &["code.cmd", "Code.exe"],
        win_kind: WinKnownKind::VsCode,
    },
    KnownEditor {
        id: "vscode-insiders",
        name: "VS Code Insiders",
        bundles: &["Visual Studio Code - Insiders"],
        command: Some("code-insiders"),
        win_commands: &["code-insiders.cmd", "Code - Insiders.exe"],
        win_kind: WinKnownKind::VsCodeInsiders,
    },
    KnownEditor {
        id: "cursor",
        name: "Cursor",
        bundles: &["Cursor"],
        command: Some("cursor"),
        win_commands: &["cursor.cmd", "Cursor.exe"],
        win_kind: WinKnownKind::Cursor,
    },
    KnownEditor {
        id: "windsurf",
        name: "Windsurf",
        bundles: &["Windsurf"],
        command: Some("windsurf"),
        win_commands: &["windsurf.cmd", "Windsurf.exe"],
        win_kind: WinKnownKind::Windsurf,
    },
    KnownEditor {
        id: "zed",
        name: "Zed",
        bundles: &["Zed"],
        command: Some("zed"),
        win_commands: &["zed.exe"],
        win_kind: WinKnownKind::Zed,
    },
    KnownEditor {
        id: "sublime-text",
        name: "Sublime Text",
        bundles: &["Sublime Text"],
        command: Some("subl"),
        win_commands: &["subl.exe", "sublime_text.exe"],
        win_kind: WinKnownKind::SublimeText,
    },
    KnownEditor {
        id: "xcode",
        name: "Xcode",
        bundles: &["Xcode"],
        command: None,
        win_commands: &[],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "nova",
        name: "Nova",
        bundles: &["Nova"],
        command: None,
        win_commands: &[],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "bbedit",
        name: "BBEdit",
        bundles: &["BBEdit"],
        command: None,
        win_commands: &[],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "textmate",
        name: "TextMate",
        bundles: &["TextMate"],
        command: None,
        win_commands: &[],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "intellij-idea",
        name: "IntelliJ IDEA",
        bundles: &[
            "IntelliJ IDEA",
            "IntelliJ IDEA Ultimate",
            "IntelliJ IDEA CE",
            "IntelliJ IDEA Community Edition",
        ],
        command: Some("idea"),
        win_commands: &["idea64.exe", "idea.cmd"],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "webstorm",
        name: "WebStorm",
        bundles: &["WebStorm"],
        command: Some("webstorm"),
        win_commands: &["webstorm64.exe", "webstorm.cmd"],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "pycharm",
        name: "PyCharm",
        bundles: &[
            "PyCharm",
            "PyCharm Professional Edition",
            "PyCharm CE",
            "PyCharm Community Edition",
        ],
        command: Some("pycharm"),
        win_commands: &["pycharm64.exe", "pycharm.cmd"],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "goland",
        name: "GoLand",
        bundles: &["GoLand"],
        command: Some("goland"),
        win_commands: &["goland64.exe", "goland.cmd"],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "rustrover",
        name: "RustRover",
        bundles: &["RustRover"],
        command: Some("rustrover"),
        win_commands: &["rustrover64.exe", "rustrover.cmd"],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "android-studio",
        name: "Android Studio",
        bundles: &["Android Studio"],
        command: None,
        win_commands: &["studio64.exe"],
        win_kind: WinKnownKind::None,
    },
    KnownEditor {
        id: "fleet",
        name: "Fleet",
        bundles: &["Fleet"],
        command: None,
        win_commands: &["fleet.exe"],
        win_kind: WinKnownKind::None,
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct DetectedEditor {
    id: String,
    name: String,
    program: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CustomEditorEntry {
    id: String,
    name: String,
    path: String,
}

#[derive(Default, Clone, Debug)]
struct EditorsFileState {
    last: Option<String>,
    custom: Vec<CustomEditorEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EditorLaunchSpec {
    pub executable: String,
    pub args: Vec<String>,
}

pub(super) trait EditorRuntime {
    fn is_dir(&self, path: &str) -> bool;
    fn is_executable(&self, path: &str) -> bool;
    fn launch(&self, spec: &EditorLaunchSpec) -> bool;
}

struct SystemEditorRuntime;

impl EditorRuntime for SystemEditorRuntime {
    fn is_dir(&self, path: &str) -> bool {
        fs::metadata(path).is_ok_and(|m| m.is_dir())
    }

    fn is_executable(&self, path: &str) -> bool {
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            (meta.permissions().mode() & 0o111) != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    fn launch(&self, spec: &EditorLaunchSpec) -> bool {
        let mut cmd = Command::new(&spec.executable);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, _) in std::env::vars() {
            let upper = k.to_ascii_uppercase();
            if upper.starts_with("ELECTRON_") || upper == "CHROME_DESKTOP" {
                cmd.env_remove(k);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        if cfg!(target_os = "macos") && spec.executable == "/usr/bin/open" {
            return cmd.status().is_ok_and(|s| s.success());
        }
        cmd.spawn().is_ok()
    }
}

/// Cached editor detection state held on `Files`.
#[derive(Default)]
pub(super) struct EditorsStore {
    detected: Option<(Instant, Vec<DetectedEditor>)>,
}

impl EditorsStore {
    pub(super) fn clear(&mut self) {
        self.detected = None;
    }

    fn detect_cached(&mut self, runtime: &dyn EditorRuntime) -> Vec<DetectedEditor> {
        let now = Instant::now();
        if let Some((at, ref cached)) = self.detected
            && now.duration_since(at) < DETECTION_TTL
        {
            return cached.clone();
        }
        let found = detect_installed_editors(runtime);
        self.detected = Some((now, found.clone()));
        found
    }
}

fn custom_editor_id(program: &str) -> String {
    let key = if cfg!(windows) {
        program.to_lowercase()
    } else {
        program.to_owned()
    };
    let digest = sha256_hex(key.as_bytes());
    format!("{CUSTOM_PREFIX}{}", &digest[..12])
}

fn app_display_name(program: &str) -> String {
    let trimmed = program.trim_end_matches(['/', '\\']);
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let ext = if cfg!(target_os = "macos") {
        ".app"
    } else if cfg!(windows) {
        ".exe"
    } else {
        ""
    };
    if !ext.is_empty()
        && base.len() > ext.len()
        && base[base.len() - ext.len()..].eq_ignore_ascii_case(ext)
    {
        base[..base.len() - ext.len()].to_owned()
    } else {
        base.to_owned()
    }
}

fn valid_program(program: &str, runtime: &dyn EditorRuntime) -> bool {
    if cfg!(target_os = "macos")
        && program.len() > 4
        && program.as_bytes()[program.len() - 4..].eq_ignore_ascii_case(b".app")
    {
        return runtime.is_dir(program);
    }
    runtime.is_executable(program)
}

fn build_editor_launch_spec(program: &str, target: &str) -> EditorLaunchSpec {
    if cfg!(target_os = "macos")
        && program.len() > 4
        && program.as_bytes()[program.len() - 4..].eq_ignore_ascii_case(b".app")
    {
        return EditorLaunchSpec {
            executable: "/usr/bin/open".to_owned(),
            args: vec!["-a".to_owned(), program.to_owned(), target.to_owned()],
        };
    }
    if cfg!(windows) {
        let lower = program.to_ascii_lowercase();
        if lower.ends_with(".cmd") || lower.ends_with(".bat") {
            return EditorLaunchSpec {
                executable: r"C:\Windows\System32\cmd.exe".to_owned(),
                args: vec![
                    "/d".to_owned(),
                    "/s".to_owned(),
                    "/c".to_owned(),
                    program.to_owned(),
                    target.to_owned(),
                ],
            };
        }
    }
    EditorLaunchSpec {
        executable: program.to_owned(),
        args: vec![target.to_owned()],
    }
}

fn win_known_paths(kind: WinKnownKind, home: &str) -> Vec<String> {
    let local_app = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!(r"{home}\AppData\Local"));
    let prog_files = std::env::var("ProgramFiles")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| r"C:\Program Files".to_owned());
    match kind {
        WinKnownKind::None => Vec::new(),
        WinKnownKind::VsCode => vec![
            format!(r"{local_app}\Programs\Microsoft VS Code\Code.exe"),
            format!(r"{prog_files}\Microsoft VS Code\Code.exe"),
        ],
        WinKnownKind::VsCodeInsiders => vec![
            format!(r"{local_app}\Programs\Microsoft VS Code Insiders\Code - Insiders.exe"),
            format!(r"{prog_files}\Microsoft VS Code Insiders\Code - Insiders.exe"),
        ],
        WinKnownKind::Cursor => vec![
            format!(r"{local_app}\Programs\cursor\Cursor.exe"),
            format!(r"{local_app}\Programs\Cursor\Cursor.exe"),
            format!(r"{prog_files}\cursor\Cursor.exe"),
        ],
        WinKnownKind::Windsurf => vec![format!(r"{local_app}\Programs\Windsurf\Windsurf.exe")],
        WinKnownKind::Zed => vec![format!(r"{local_app}\Programs\Zed\Zed.exe")],
        WinKnownKind::SublimeText => vec![format!(r"{prog_files}\Sublime Text\sublime_text.exe")],
    }
}

fn search_dirs_for_platform(home: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |dir: String| {
        if dir.is_empty() {
            return;
        }
        let key = if cfg!(windows) {
            dir.to_lowercase()
        } else {
            dir.clone()
        };
        if seen.insert(key) {
            dirs.push(dir);
        }
    };

    if let Ok(path_env) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for entry in path_env.split(sep) {
            let trimmed = entry.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                push(trimmed.to_owned());
            }
        }
    }

    if cfg!(windows) {
        let local_app = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!(r"{home}\AppData\Local"));
        for extra in [
            format!(r"{local_app}\JetBrains\Toolbox\scripts"),
            format!(r"{local_app}\Programs\Microsoft VS Code\bin"),
            format!(r"{local_app}\Programs\Microsoft VS Code Insiders\bin"),
            format!(r"{local_app}\Programs\cursor\resources\app\bin"),
            format!(r"{local_app}\Programs\Cursor\resources\app\bin"),
            format!(r"{local_app}\Programs\Windsurf\bin"),
        ] {
            push(extra);
        }
    } else if !cfg!(target_os = "macos") {
        for extra in [
            format!("{home}/.local/bin"),
            format!("{home}/.local/share/JetBrains/Toolbox/scripts"),
            "/usr/local/bin".to_owned(),
            "/snap/bin".to_owned(),
        ] {
            push(extra);
        }
    }
    dirs
}

fn find_in_dirs(cmd: &str, dirs: &[String], runtime: &dyn EditorRuntime) -> Option<String> {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    for dir in dirs {
        let candidate = if dir.ends_with(sep) {
            format!("{dir}{cmd}")
        } else {
            format!("{dir}{sep}{cmd}")
        };
        if runtime.is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn detect_installed_editors(runtime: &dyn EditorRuntime) -> Vec<DetectedEditor> {
    let home = os_home_dir().unwrap_or_default();
    let dirs = search_dirs_for_platform(&home);
    let mut out = Vec::new();
    for entry in KNOWN_EDITORS {
        let program = if cfg!(target_os = "macos") {
            let mut found = None;
            let app_roots = ["/Applications".to_owned(), format!("{home}/Applications")];
            'bundles: for bundle in entry.bundles {
                for root in &app_roots {
                    let cand = format!("{root}/{bundle}.app");
                    if runtime.is_dir(&cand) {
                        found = Some(cand);
                        break 'bundles;
                    }
                }
            }
            found.or_else(|| entry.command.and_then(|c| find_in_dirs(c, &dirs, runtime)))
        } else if cfg!(windows) {
            let mut found = win_known_paths(entry.win_kind, &home)
                .into_iter()
                .find(|p| runtime.is_executable(p));
            if found.is_none() {
                for cmd in entry.win_commands {
                    if let Some(p) = find_in_dirs(cmd, &dirs, runtime) {
                        found = Some(p);
                        break;
                    }
                }
            }
            found
        } else {
            entry.command.and_then(|c| find_in_dirs(c, &dirs, runtime))
        };
        if let Some(program) = program {
            out.push(DetectedEditor {
                id: entry.id.to_owned(),
                name: entry.name.to_owned(),
                program,
            });
        }
    }
    out
}

fn parse_editors_state(raw: &Value) -> EditorsFileState {
    let mut state = EditorsFileState::default();
    let Some(obj) = raw.as_object() else {
        return state;
    };
    if let Some(last) = obj.get("last").and_then(Value::as_str)
        && !last.is_empty()
        && last.len() <= ID_MAX_CHARS
    {
        state.last = Some(last.to_owned());
    }
    let Some(custom) = obj.get("custom").and_then(Value::as_array) else {
        return state;
    };
    for item in custom {
        if state.custom.len() >= MAX_CUSTOM {
            break;
        }
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(program) = rec.get("path").and_then(Value::as_str) else {
            continue;
        };
        if program.is_empty()
            || program.len() > PATH_MAX_CHARS
            || program.contains('\0')
            || !Path::new(program).is_absolute()
        {
            continue;
        }
        let id = custom_editor_id(program);
        if state.custom.iter().any(|e| e.id == id) {
            continue;
        }
        let name = rec
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= NAME_MAX_CHARS)
            .map(str::to_owned)
            .unwrap_or_else(|| app_display_name(program));
        state.custom.push(CustomEditorEntry {
            id,
            name,
            path: program.to_owned(),
        });
    }
    state
}

fn load_editors_state(profile: &Path) -> EditorsFileState {
    let Ok(prof_meta) = fs::symlink_metadata(profile) else {
        return EditorsFileState::default();
    };
    if is_symlink_or_reparse(&prof_meta) || !prof_meta.is_dir() {
        return EditorsFileState::default();
    }
    let file_path = profile.join("editors.json");
    let Ok(meta) = fs::symlink_metadata(&file_path) else {
        return EditorsFileState::default();
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_EDITORS_JSON_BYTES as u64
    {
        return EditorsFileState::default();
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let Ok(file) = opts.open(&file_path) else {
        return EditorsFileState::default();
    };
    let mut buf = Vec::new();
    if file
        .take((MAX_EDITORS_JSON_BYTES as u64) + 1)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() > MAX_EDITORS_JSON_BYTES
    {
        return EditorsFileState::default();
    }
    let Ok(raw) = serde_json::from_slice::<Value>(&buf) else {
        return EditorsFileState::default();
    };
    parse_editors_state(&raw)
}

fn save_editors_state(profile: &Path, state: &EditorsFileState) {
    let Ok(prof_meta) = fs::symlink_metadata(profile) else {
        return;
    };
    if is_symlink_or_reparse(&prof_meta) || !prof_meta.is_dir() {
        return;
    }
    let target = profile.join("editors.json");
    if let Ok(meta) = fs::symlink_metadata(&target)
        && (is_symlink_or_reparse(&meta) || !meta.is_file())
    {
        return;
    }
    let custom_wire: Vec<Value> = state
        .custom
        .iter()
        .map(|c| json!({ "id": c.id, "name": c.name, "path": c.path }))
        .collect();
    let payload = json!({
        "last": state.last,
        "custom": custom_wire,
    });
    let Ok(bytes) = serde_json::to_vec_pretty(&payload) else {
        return;
    };
    for _ in 0..4 {
        let tmp = profile.join(format!(".editors-{}.tmp", unique_hex_token(8)));
        match open_exclusive_file(&tmp, 0o600) {
            Ok(mut file) => {
                if file.write_all(&bytes).is_ok()
                    && file.sync_all().is_ok()
                    && close_file(file).is_ok()
                {
                    if let Err(err) = fs::rename(&tmp, &target) {
                        let _ = fs::remove_file(&tmp);
                        if cfg!(windows) && is_rename_refused(&err) {
                            let mut opts = OpenOptions::new();
                            opts.write(true).create(true);
                            #[cfg(windows)]
                            {
                                use std::os::windows::fs::OpenOptionsExt;
                                opts.custom_flags(
                                    windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
                                );
                            }
                            if let Ok(mut existing) = opts.open(&target)
                                && existing
                                    .metadata()
                                    .is_ok_and(|m| !is_symlink_or_reparse(&m) && m.is_file())
                            {
                                let _ = existing.set_len(0);
                                let _ = existing.write_all(&bytes);
                                let _ = existing.sync_all();
                            }
                        }
                    }
                    return;
                }
                let _ = fs::remove_file(&tmp);
                return;
            }
            Err(err) if is_taken_io(&err) => continue,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(_) => return,
        }
    }
}

fn resolve_available(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    runtime: &dyn EditorRuntime,
) -> (Vec<DetectedEditor>, EditorsFileState) {
    let known = store.detect_cached(runtime);
    let state = profile.map(load_editors_state).unwrap_or_default();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut known_programs: HashSet<String> = HashSet::new();
    let mut editors: Vec<DetectedEditor> = Vec::new();
    for item in known {
        let pkey = if cfg!(windows) {
            item.program.to_lowercase()
        } else {
            item.program.clone()
        };
        known_programs.insert(pkey);
        if !by_id.contains_key(&item.id) {
            by_id.insert(item.id.clone(), editors.len());
            editors.push(item);
        }
    }
    for custom in &state.custom {
        let pkey = if cfg!(windows) {
            custom.path.to_lowercase()
        } else {
            custom.path.clone()
        };
        if known_programs.contains(&pkey) || by_id.contains_key(&custom.id) {
            continue;
        }
        if valid_program(&custom.path, runtime) {
            by_id.insert(custom.id.clone(), editors.len());
            editors.push(DetectedEditor {
                id: custom.id.clone(),
                name: custom.name.clone(),
                program: custom.path.clone(),
            });
        }
    }
    (editors, state)
}

fn resolve_editor_target(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<String, &'static str> {
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let raw_path = body
        .get("path")
        .and_then(Value::as_str)
        .ok_or("invalid_path")?;
    let canonical_root = validate_root(&target_root)?;
    let target_path = if raw_path.is_empty() {
        canonical_root.path
    } else {
        if !super::is_safe_path(raw_path) {
            return Err("invalid_path");
        }
        resolve_strict(&canonical_root, raw_path, true, true)?.canonical
    };
    super::trash::canonical_to_local_action_path(&target_path).ok_or("operation_restricted")
}

pub(super) fn handle_editors_list(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_editors_list_with_runtime(store, profile, body, allow_local, &SystemEditorRuntime)
}

pub(super) fn handle_editors_list_with_runtime(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    body: &Map<String, Value>,
    allow_local: bool,
    runtime: &dyn EditorRuntime,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &[], &[])?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let (editors, state) = resolve_available(store, profile, runtime);
    let last = state
        .last
        .filter(|id| editors.iter().any(|item| item.id == *id));
    let wire: Vec<Value> = editors
        .iter()
        .map(|item| {
            json!({
                "id": item.id,
                "name": item.name,
                "kind": "editor",
                "icon": Value::Null,
            })
        })
        .collect();
    Ok(json!({
        "editors": wire,
        "last": last,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_editors_open(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_editors_open_with_runtime(
        store,
        profile,
        base,
        workspace_root,
        project,
        body,
        allow_local,
        &SystemEditorRuntime,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_editors_open_with_runtime(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
    runtime: &dyn EditorRuntime,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["editorId", "path"], &["root"])?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let editor_id = body
        .get("editorId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= ID_MAX_CHARS)
        .ok_or("invalid_request")?;
    let target = resolve_editor_target(profile, base, workspace_root, project, body)?;
    let (editors, mut state) = resolve_available(store, profile, runtime);
    let chosen = editors
        .iter()
        .find(|item| item.id == editor_id)
        .ok_or("request_failed")?;
    let spec = build_editor_launch_spec(&chosen.program, &target);
    if !runtime.launch(&spec) {
        return Err("request_failed");
    }
    state.last = Some(chosen.id.clone());
    if let Some(prof) = profile {
        save_editors_state(prof, &state);
    }
    Ok(json!({
        "editorId": chosen.id,
        "last": chosen.id,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_editors_choose(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_editors_choose_with_runtime(
        store,
        profile,
        base,
        workspace_root,
        project,
        body,
        allow_local,
        &SystemEditorRuntime,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_editors_choose_with_runtime(
    store: &mut EditorsStore,
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
    runtime: &dyn EditorRuntime,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["programPath", "path"], &["root"])?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let raw_program = body
        .get("programPath")
        .and_then(Value::as_str)
        .ok_or("invalid_path")?;
    let valid_prog = validate_local_action_path(raw_program).ok_or("invalid_path")?;
    let target = resolve_editor_target(profile, base, workspace_root, project, body)?;
    if !valid_program(&valid_prog, runtime) {
        return Err("request_failed");
    }
    let (editors, state) = resolve_available(store, profile, runtime);
    let key = if cfg!(windows) {
        valid_prog.to_lowercase()
    } else {
        valid_prog.clone()
    };
    let existing = editors.iter().find(|item| {
        let ik = if cfg!(windows) {
            item.program.to_lowercase()
        } else {
            item.program.clone()
        };
        ik == key
    });
    let (id, name, is_existing) = match existing {
        Some(item) => (item.id.clone(), item.name.clone(), true),
        None => (
            custom_editor_id(&valid_prog),
            app_display_name(&valid_prog),
            false,
        ),
    };
    let spec = build_editor_launch_spec(&valid_prog, &target);
    if !runtime.launch(&spec) {
        return Err("request_failed");
    }
    let next_custom = if is_existing {
        state.custom
    } else {
        let mut next = Vec::with_capacity(MAX_CUSTOM);
        next.push(CustomEditorEntry {
            id: id.clone(),
            name,
            path: valid_prog,
        });
        for item in state.custom {
            if item.id != id && next.len() < MAX_CUSTOM {
                next.push(item);
            }
        }
        next
    };
    let next_state = EditorsFileState {
        last: Some(id.clone()),
        custom: next_custom,
    };
    if let Some(prof) = profile {
        save_editors_state(prof, &next_state);
    }
    let list_body = json!({ "action": "editorsList", "project": project });
    let mut listed = handle_editors_list_with_runtime(
        store,
        profile,
        list_body.as_object().expect("object"),
        allow_local,
        runtime,
    )?;
    if let Some(obj) = listed.as_object_mut() {
        obj.insert("editorId".to_owned(), json!(id));
    }
    Ok(listed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockEditorRuntime {
        executables: HashSet<String>,
        dirs: HashSet<String>,
        launched: Mutex<Vec<EditorLaunchSpec>>,
    }

    impl EditorRuntime for MockEditorRuntime {
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.contains(path)
        }

        fn is_executable(&self, path: &str) -> bool {
            self.executables.contains(path)
        }

        fn launch(&self, spec: &EditorLaunchSpec) -> bool {
            self.launched.lock().unwrap().push(spec.clone());
            true
        }
    }

    #[test]
    fn editors_choose_list_and_open_persist_state_and_block_sensitive_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(ws.join(".env"), "SECRET=1\n").unwrap();

        let fake_editor = tmp
            .path()
            .join(if cfg!(windows) { "myed.exe" } else { "myed" });
        fs::write(&fake_editor, b"bin").unwrap();
        let fake_editor_str =
            super::super::outside::canonical_display(&fs::canonicalize(&fake_editor).unwrap());
        let ws_str = ws.to_string_lossy().into_owned();

        let mut executables = HashSet::new();
        executables.insert(fake_editor_str.clone());
        let rt = MockEditorRuntime {
            executables,
            dirs: HashSet::new(),
            launched: Mutex::new(Vec::new()),
        };

        let mut store = EditorsStore::default();
        let list_req = json!({ "action": "editorsList", "project": ws_str });
        assert_eq!(
            handle_editors_list_with_runtime(
                &mut store,
                Some(&profile),
                list_req.as_object().unwrap(),
                false,
                &rt,
            ),
            Err("operation_restricted")
        );

        let choose_req = json!({
            "action": "editorsChoose",
            "project": ws_str,
            "programPath": fake_editor_str,
            "path": "main.rs",
        });
        let chosen = handle_editors_choose_with_runtime(
            &mut store,
            Some(&profile),
            &ws,
            &ws,
            &ws_str,
            choose_req.as_object().unwrap(),
            true,
            &rt,
        )
        .unwrap();
        let editor_id = chosen["editorId"].as_str().unwrap().to_owned();
        assert!(editor_id.starts_with("custom:"));
        assert_eq!(chosen["last"], editor_id);
        assert_eq!(rt.launched.lock().unwrap().len(), 1);

        // Opening `.env` is blocked before spawning any editor.
        let env_req = json!({
            "action": "editorsOpen",
            "project": ws_str,
            "editorId": editor_id,
            "path": ".env",
        });
        assert_eq!(
            handle_editors_open_with_runtime(
                &mut store,
                Some(&profile),
                &ws,
                &ws,
                &ws_str,
                env_req.as_object().unwrap(),
                true,
                &rt,
            ),
            Err("operation_restricted")
        );
        assert_eq!(rt.launched.lock().unwrap().len(), 1);

        // Opening workspace root (`path: ""`) succeeds.
        let root_req = json!({
            "action": "editorsOpen",
            "project": ws_str,
            "editorId": chosen["editorId"],
            "path": "",
        });
        let opened = handle_editors_open_with_runtime(
            &mut store,
            Some(&profile),
            &ws,
            &ws,
            &ws_str,
            root_req.as_object().unwrap(),
            true,
            &rt,
        )
        .unwrap();
        assert_eq!(opened["last"], chosen["editorId"]);
        assert_eq!(rt.launched.lock().unwrap().len(), 2);
    }
}
