use super::*;
use crate::desktop::{files as local, git::Git, ssh::host_files::is_sensitive};
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

fn contains(root: &Path, path: &Path) -> ResultOf<bool> {
    #[cfg(windows)]
    {
        let key = |p: &Path| {
            p.to_str()
                .map(|s| PathBuf::from(s.to_lowercase()))
                .ok_or(RESTRICTED)
        };
        Ok(key(path)?.starts_with(key(root)?))
    }
    #[cfg(not(windows))]
    Ok(path.starts_with(root))
}

fn safe(profile: &Path, path: &Path, project: bool) -> ResultOf<PathBuf> {
    let root = profile
        .parent()
        .ok_or(RESTRICTED)?
        .canonicalize()
        .map_err(|_| FAILED)?;
    if !path.is_absolute() || is_sensitive(path.to_str().ok_or(INVALID)?) {
        return Err(RESTRICTED);
    }
    let real = path.canonicalize().map_err(|_| "not_found")?;
    if contains(&root, &real)?
        || (project && (contains(&real, &root)? || !real.is_dir()))
        || is_sensitive(real.to_str().ok_or(INVALID)?)
    {
        return Err(RESTRICTED);
    }
    Ok(real)
}

pub(super) fn authorize_path(profile: &Path, path: &Path) -> ResultOf<()> {
    safe(profile, path, true).map(drop)
}

fn entry(path: &Path) -> ResultOf<Value> {
    let meta = path.symlink_metadata().map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() && !meta.is_file() {
        return Err(RESTRICTED);
    }
    let name = path.file_name().and_then(|s| s.to_str()).ok_or(INVALID)?;
    let modified = meta
        .modified()
        .map_err(|_| FAILED)?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    Ok(
        json!({"path":path,"name":name,"kind":if meta.is_dir() {"dir"} else {"file"},
        "size":meta.len(),"mtimeMs":modified,"hidden":name.starts_with('.'),"readable":true,"writable":false}),
    )
}

pub(super) fn browse(profile: &Path, method: &str, p: &Value) -> ResultOf<Value> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .ok_or(RESTRICTED)?;
    let home = safe(profile, &home, false)?;
    if method == "fs.roots" {
        return Ok(
            json!({"home":home,"sep":std::path::MAIN_SEPARATOR_STR,"roots":[{"kind":"home","path":home,"label":"Home"}]}),
        );
    }
    let target = Path::new(text(p, "path")?);
    let real = safe(profile, target, false)?;
    if !real.starts_with(&home) || real != target {
        return Err(RESTRICTED);
    }
    if method == "fs.stat" {
        return entry(target);
    }
    if method == "fs.read" {
        let relative = real.strip_prefix(&home).map_err(|_| RESTRICTED)?;
        let mut file = local::files(
            &home,
            &json!({"action":"read","project":home,"path":relative}),
        )?;
        file["path"] = json!(target);
        file["editable"] = json!(false);
        return Ok(file);
    }
    let limit = p["limit"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(INVALID)?
        .min(5000) as usize;
    let mut entries = Vec::new();
    let mut truncated = false;
    for item in fs::read_dir(target).map_err(|_| RESTRICTED)? {
        let path = item.map_err(|_| FAILED)?.path();
        if is_sensitive(path.to_str().ok_or(INVALID)?)
            || profile.starts_with(&path) && profile.parent() == Some(&path)
        {
            continue;
        }
        let row = match entry(&path) {
            Ok(row) => row,
            Err(RESTRICTED | "not_found") => continue,
            Err(code) => return Err(code),
        };
        if row["hidden"] == true && p["includeHidden"] != true {
            continue;
        }
        if entries.len() >= limit {
            truncated = true;
            break;
        }
        entries.push(row);
    }
    Ok(json!({"path":target,"parent":target.parent(),"entries":entries,"truncated":truncated}))
}

fn registered_project<'a>(profile: &Path, p: &'a Value) -> ResultOf<&'a str> {
    let path = text(p, "projectPath")?;
    let root = Path::new(path);
    if !rows(&catalog::catalog(profile)?, "projects")?
        .iter()
        .any(|row| row["path"] == path && row["missing"] != true)
    {
        return Err(RESTRICTED);
    }
    authorize_path(profile, root)?;
    Ok(path)
}

// A watch belongs to one authenticated connection. Coalesce notifications
// until the transport drains them, including watcher rescan requests.
#[derive(Default)]
pub(in super::super) struct Watches {
    projects: HashMap<String, (RecommendedWatcher, mpsc::Receiver<()>)>,
}

impl Watches {
    pub(in super::super) fn update(
        &mut self,
        daemon: &Daemon,
        method: &str,
        p: &Value,
    ) -> ResultOf<Value> {
        let path = text(p, "projectPath")?;
        if method == "files.unwatch" {
            self.projects.remove(path);
            return Ok(Value::Null);
        }
        let path = registered_project(&daemon.profile, p)?;
        if self.projects.contains_key(path) {
            return Ok(Value::Null);
        }
        if self.projects.len() >= 32 {
            return Err(RESTRICTED);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {
                if !matches!(event, Ok(e) if matches!(e.kind,EventKind::Access(_))) {
                    let _ = tx.try_send(());
                }
            },
            Config::default(),
        )
        .map_err(|_| "watch_failed")?;
        watcher
            .watch(Path::new(path), RecursiveMode::Recursive)
            .map_err(|_| "watch_failed")?;
        self.projects.insert(path.to_owned(), (watcher, rx));
        Ok(Value::Null)
    }

    pub(in super::super) fn events(&self) -> impl Iterator<Item = Value> + '_ {
        self.projects.iter().filter_map(|(path, (_, rx))| {
            rx.try_recv()
                .ok()
                .map(|_| json!({"type":"files.changed","projectPath":path}))
        })
    }
}

pub(super) fn project(profile: &Path, method: &str, p: &Value) -> ResultOf<Value> {
    let path = registered_project(profile, p)?;
    let root = Path::new(path);
    if method == "git.status" {
        let status = Git::new(|_, _| {}).handle(
            profile,
            root,
            0,
            1,
            &json!({"action":"status","project":path}),
        )?;
        if status["kind"] == "not_repo" {
            return Ok(json!({"repo":null}));
        }
        if status["kind"] != "repo" {
            return Err("git_error");
        }
        return Ok(
            json!({"repo":{"root":path},"head":{"branch":status["branch"],"detached":status["detached"]},
            "changes":{"tracked":status["tracked"],"untracked":status["untracked"],"conflicted":status["conflicts"],
                "insertions":status["insertions"],"deletions":status["deletions"]},"stale":false}),
        );
    }
    let action = method.split_once('.').ok_or(INVALID)?.1;
    let mut data = json!({"project":path,"action":action});
    for key in [
        "path", "version", "text", "kind", "from", "to", "paths", "folder",
    ] {
        if let Some(value) = p.get(key) {
            data[key] = value.clone();
        }
    }
    let mut result = local::handle_scoped(profile, root, root, &data)?;
    if matches!(action, "copy" | "move") {
        rows(&result, "paths")?;
        return Ok(result["paths"].take());
    }
    if action == "read" {
        result["path"] = p["path"].clone();
        result["editable"] = json!(result["version"].is_string() && result["redacted"] != true);
    }
    Ok(result)
}
