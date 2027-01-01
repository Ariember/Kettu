//! Profile edits are serialized by the local broker's ProfileLock. Never
//! rewrite a malformed store, a newer schema or a redirected state file.

use super::{safe_text, switch, workspace};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const STORE_LIMIT: usize = 8 * 1024 * 1024;
const FAILED: &str = "request_failed";
const RESTRICTED: &str = "operation_restricted";

fn store_path(profile: &Path, name: &str) -> Result<PathBuf, &'static str> {
    let state = profile.join("state");
    if !workspace::safe_symlink_meta(&state)?.is_some_and(|m| m.is_dir()) {
        return Err(FAILED);
    }
    Ok(state.join(name))
}

fn save(path: &Path, value: &Value) -> Result<(), &'static str> {
    let data = serde_json::to_vec(value).map_err(|_| FAILED)?;
    if data.len() > STORE_LIMIT {
        return Err(FAILED);
    }
    let nonce = getrandom::u64().map_err(|_| FAILED)?;
    let tmp = path.with_extension(format!("{nonce:x}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|_| FAILED)?;
    let result = file.write_all(&data).and_then(|_| file.sync_all());
    drop(file);
    if result.and_then(|_| fs::rename(&tmp, path)).is_err() {
        let _ = fs::remove_file(tmp);
        return Err(FAILED);
    }
    Ok(())
}

pub(super) fn update_project(
    profile: &Path,
    base: &Path,
    edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let path = store_path(profile, "projects.json")?;
    let mut data = workspace::read_safe_json(&path, STORE_LIMIT)?.ok_or(FAILED)?;
    if data["version"] != 1 {
        return Err(FAILED);
    }
    let key = workspace::path_key(base.to_str().ok_or(RESTRICTED)?, cfg!(windows));
    let mut entries = data["projects"]
        .as_array_mut()
        .ok_or(FAILED)?
        .iter_mut()
        .filter(|entry| {
            entry["path"]
                .as_str()
                .is_some_and(|p| workspace::path_key(p, cfg!(windows)) == key)
        });
    let entry = entries.next().ok_or(RESTRICTED)?;
    if entries.next().is_some() {
        return Err(FAILED);
    }
    edit(entry)?;
    save(&path, &data)
}

pub(super) fn valid_template(template: &str) -> bool {
    if template.encode_utf16().count() > 200 || !safe_text(template) {
        return false;
    }
    if template.trim().is_empty() {
        return true;
    }
    let Ok(placeholders) = regex::Regex::new(r"\{([^{}]*)\}") else {
        return false;
    };
    if placeholders
        .captures_iter(template)
        .any(|c| !matches!(&c[1], "slug" | "type" | "issue"))
    {
        return false;
    }
    let filled = template.replace("{slug}", "slug").replace("{type}", "feat");
    let Ok(optional_issue) = regex::Regex::new(r"\{issue\}-|-\{issue\}|\{issue\}") else {
        return false;
    };
    switch::is_valid_ref_name(&filled.replace("{issue}", "1"), 100)
        && switch::is_valid_ref_name(&optional_issue.replace_all(&filled, ""), 100)
}

pub(super) fn template(
    profile: &Path,
    project: &Path,
    data: &Value,
) -> Result<Value, &'static str> {
    let template = data["branchTemplate"]
        .as_str()
        .filter(|v| valid_template(v))
        .ok_or("invalid_request")?;
    update_project(profile, project, |entry| {
        if entry["worktree"].is_null() {
            entry["worktree"] = json!({});
        }
        let wt = entry["worktree"].as_object_mut().ok_or(FAILED)?;
        if template == workspace::DEFAULT_BRANCH_TEMPLATE {
            wt.remove("branchTemplate");
        } else {
            wt.insert("branchTemplate".into(), json!(template));
        }
        if wt.is_empty() {
            entry.as_object_mut().ok_or(FAILED)?.remove("worktree");
        }
        Ok(())
    })?;
    Ok(json!({"branchTemplate":template}))
}

fn trim_oldest(entries: &mut serde_json::Map<String, Value>, max: usize) {
    if entries.len() <= max {
        return;
    }
    let mut times: Vec<_> = entries
        .iter()
        .map(|(key, entry)| (entry["at"].as_u64().unwrap_or_default(), key.clone()))
        .collect();
    times.sort_unstable();
    for (_, name) in times.into_iter().take(entries.len() - max) {
        entries.remove(&name);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Preference<'a> {
    pub file: Option<&'a str>,
    pub project: Option<&'a str>,
    pub insisted: bool,
}

pub(super) struct EncodingStore {
    path: PathBuf,
    data: Value,
    project: String,
    file: String,
}

fn relative_from_prefix(prefix: &str, repo_rel: &str, ignore_case: bool) -> String {
    let from: Vec<&str> = prefix.split('/').filter(|s| !s.is_empty()).collect();
    let to: Vec<&str> = repo_rel.split('/').filter(|s| !s.is_empty()).collect();
    let mut common = 0usize;
    while common < from.len() && common < to.len() {
        let same = if ignore_case {
            from[common].to_lowercase() == to[common].to_lowercase()
        } else {
            from[common] == to[common]
        };
        if !same {
            break;
        }
        common += 1;
    }
    let mut parts: Vec<&str> = Vec::with_capacity((from.len() - common) + (to.len() - common));
    for _ in common..from.len() {
        parts.push("..");
    }
    parts.extend_from_slice(&to[common..]);
    parts.join("/")
}

impl EncodingStore {
    pub(super) fn open(
        profile: &Path,
        base: &Path,
        workspace_root: &Path,
        root: &Path,
        name: &str,
        workspace_prefix: Option<&str>,
    ) -> Result<Self, &'static str> {
        let path = store_path(profile, "file-encodings.json")?;
        let data = workspace::read_safe_json(&path, STORE_LIMIT)?
            .unwrap_or_else(|| json!({"version":1,"projects":{}}));
        if data["version"] != 1 || !data["projects"].is_object() {
            return Err(FAILED);
        }
        // A worktree shares the source project's settings. A nested repository
        // contributes its path relative to the workspace to the file key, while a
        // subfolder workspace resolves the repo-relative path against `workspacePrefix`
        // to match `AgentHost.encodingPlace`.
        let (project, relative) = match root.strip_prefix(workspace_root) {
            Ok(relative) => (base, relative),
            Err(_) => (root, Path::new("")),
        };
        let project = workspace::path_key(project.to_str().ok_or(RESTRICTED)?, cfg!(windows));
        let mut file = if relative.as_os_str().is_empty()
            && let Some(prefix) = workspace_prefix.filter(|p| !p.is_empty())
        {
            relative_from_prefix(prefix, name, cfg!(windows))
        } else {
            relative
                .join(name)
                .to_str()
                .ok_or(RESTRICTED)?
                .replace('\\', "/")
        };
        if cfg!(windows) {
            file = file.to_lowercase();
        }
        Ok(Self {
            path,
            data,
            project,
            file,
        })
    }

    pub(super) fn choice(&self) -> Preference<'_> {
        let kept = &self.data["projects"][&self.project];
        let own = &kept["files"][&self.file];
        Preference {
            file: own["encoding"]
                .as_str()
                .filter(|s| super::diff::valid_encoding(s)),
            project: kept["encoding"]
                .as_str()
                .filter(|s| super::diff::valid_encoding(s)),
            insisted: own["insisted"] == true,
        }
    }

    pub(super) fn set(
        mut self,
        encoding: Option<&str>,
        insisted: bool,
    ) -> Result<Value, &'static str> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| FAILED)?
            .as_millis() as u64;
        let projects = self.data["projects"].as_object_mut().ok_or(FAILED)?;
        let mut record = projects
            .remove(&self.project)
            .unwrap_or_else(|| json!({"encoding":null,"files":{}}));
        if !record.is_object() {
            return Err(FAILED);
        }
        let files = record["files"].as_object_mut().ok_or(FAILED)?;
        let was = files.remove(&self.file);
        if let Some(enc) = encoding {
            let mut item = json!({"encoding":enc,"at":now});
            if insisted || was.is_some_and(|prev| prev["encoding"] == enc) {
                item["insisted"] = json!(true);
            }
            files.insert(self.file, item);
            trim_oldest(files, 500);
        }
        if !encoding.is_some_and(|enc| enc.starts_with("utf-")) {
            record["encoding"] = json!(encoding);
        }
        record["at"] = json!(now);
        if !record["encoding"].is_null()
            || !record["files"].as_object().is_some_and(|f| f.is_empty())
        {
            projects.insert(self.project, record);
        }
        trim_oldest(projects, 200);
        save(&self.path, &self.data)?;
        Ok(json!({"kind":"done"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_preserves_other_settings_and_encoding_is_shared_across_worktrees() {
        let tmp =
            std::env::temp_dir().join(format!("kettu-git-prefs-{}", getrandom::u64().unwrap()));
        let state = tmp.join("state");
        fs::create_dir_all(&state).unwrap();
        let path = state.join("projects.json");
        fs::write(&path,json!({"version":1,"projects":[{"path":tmp, "worktree":{"defaultWorkspace":"local"},"name":"saved"}]}).to_string()).unwrap();
        for invalid in [
            "{other}/{slug}",
            "test/{issue}/{slug}",
            "-abc",
            ".bad",
            "bad..name",
            "bad.lock",
        ] {
            assert_eq!(
                template(&tmp, &tmp, &json!({"branchTemplate":invalid})),
                Err("invalid_request")
            );
        }
        template(
            &tmp,
            &tmp,
            &json!({"branchTemplate":"{type}/{issue}-{slug}"}),
        )
        .unwrap();
        let data = workspace::read_safe_json(&path, STORE_LIMIT)
            .unwrap()
            .unwrap();
        assert_eq!(
            data["projects"][0]["worktree"],
            json!({"defaultWorkspace":"local","branchTemplate":"{type}/{issue}-{slug}"})
        );
        let worktree = tmp.join("tree");
        let store =
            |root: &Path| EncodingStore::open(&tmp, &tmp, root, root, "src/test", None).unwrap();
        store(&worktree).set(Some("gb18030"), false).unwrap();
        assert_eq!(
            store(&tmp).choice(),
            Preference {
                file: Some("gb18030"),
                project: Some("gb18030"),
                insisted: false
            }
        );
        store(&tmp).set(Some("gb18030"), false).unwrap();
        assert!(store(&worktree).choice().insisted);
        store(&tmp).set(Some("utf-8"), false).unwrap();
        assert_eq!(
            store(&worktree).choice(),
            Preference {
                file: Some("utf-8"),
                project: Some("gb18030"),
                insisted: false
            }
        );
        store(&tmp).set(None, false).unwrap();
        assert_eq!(store(&worktree).choice(), Preference::default());
        fs::write(&path, b"{bad").unwrap();
        assert!(template(&tmp, &tmp, &json!({"branchTemplate":"topic"})).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{bad");
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn subfolder_encoding_keys_match_workspace_relative_paths() {
        let tmp =
            std::env::temp_dir().join(format!("kettu-git-subpref-{}", getrandom::u64().unwrap()));
        let state = tmp.join("state");
        fs::create_dir_all(&state).unwrap();
        let workspace = tmp.join("repo").join("packages").join("app");
        fs::create_dir_all(&workspace).unwrap();

        EncodingStore::open(
            &tmp,
            &workspace,
            &workspace,
            &workspace,
            "packages/app/src/index.ts",
            Some("packages/app"),
        )
        .unwrap()
        .set(Some("gb18030"), false)
        .unwrap();

        EncodingStore::open(
            &tmp,
            &workspace,
            &workspace,
            &workspace,
            "shared/types.ts",
            Some("packages/app"),
        )
        .unwrap()
        .set(Some("shift_jis"), false)
        .unwrap();

        let saved = workspace::read_safe_json(&state.join("file-encodings.json"), STORE_LIMIT)
            .unwrap()
            .unwrap();
        let key = workspace::path_key(workspace.to_str().unwrap(), cfg!(windows));
        let files = saved["projects"][&key]["files"].as_object().unwrap();
        assert_eq!(files["src/index.ts"]["encoding"], "gb18030");
        assert_eq!(files["../../shared/types.ts"]["encoding"], "shift_jis");
        fs::remove_dir_all(tmp).unwrap();
    }
}
