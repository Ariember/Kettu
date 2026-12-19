//! The local store validates the generated JSON. Only the native save dialog
//! can supply a destination, and the service never receives its path.
use super::*;
use crate::export::{save, suggested_name_stem};
use std::{io, path::PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    name: String,
    text: String,
}

impl Export {
    fn checked(data: Value) -> Option<Self> {
        let file: Self = serde_json::from_value(data).ok()?;
        if file.text.len() > 256 * 1024 || file.name.trim().is_empty() {
            return None;
        }
        let theme: Value = serde_json::from_str(&file.text).ok()?;
        (theme["kettuTheme"] == 2
            && theme["name"].as_str() == Some(file.name.as_str())
            && ["light", "dark"]
                .iter()
                .any(|mode| theme[*mode]["colors"].is_object()))
        .then_some(file)
    }

    fn file_name(&self) -> String {
        format!("{}.json", suggested_name_stem(&self.name))
    }

    fn save(self, mut path: PathBuf) -> io::Result<PathBuf> {
        if path.extension().is_none() {
            path.set_extension("json");
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            return Err(io::Error::other("Expected a JSON file"));
        }
        save(&path, &self.text)?;
        Ok(path)
    }
}

impl Workbench {
    pub(super) fn export_native_theme(&mut self, data: Value, cx: &mut Context<Self>) {
        let (Some(file), Some(home)) = (Export::checked(data), std::env::home_dir()) else {
            self.theme_notice("export", cx);
            return;
        };
        let downloads = home.join("Downloads");
        let folder = if downloads.is_dir() { downloads } else { home };
        let manager = &mut self.settings.appearance.themes.manager;
        let key = manager.open_picker();
        let dialog = cx.prompt_for_new_path(&folder, Some(&file.file_name()));
        cx.spawn(async move |view, cx| {
            let selected = dialog.await;
            let active = view.update(cx, |this, cx| {
                if !this.settings.appearance.themes.manager.close_picker(&key) {
                    return false;
                }
                cx.notify();
                this.live.is_some() && !this.is_remote_workspace() && this.page == Page::Marketplace
            });
            if !matches!(active, Ok(true)) {
                return;
            }
            let result = match selected {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move { file.save(path) })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err(io::Error::other("File dialog unavailable")),
            };
            let _ = view.update(cx, |this, cx| {
                let t = this.theme;
                match result {
                    Ok(path) => {
                        let file = path.file_name().unwrap_or_default().to_string_lossy();
                        let folder = path
                            .parent()
                            .unwrap_or_else(|| std::path::Path::new(""))
                            .to_string_lossy();
                        this.notice(
                            t.setting("appearance.theme.exported")
                                .replace("{{folder}}", &folder)
                                .replace("{{file}}", &file),
                            cx,
                        )
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => this.notice(
                        t.tr(
                            "Choose a new filename. The existing file was left unchanged.",
                            "请另存为新文件，已有文件未更改。",
                        ),
                        cx,
                    ),
                    Err(_) => this.theme_notice("export", cx),
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response() -> Value {
        json!({"name":"My Theme","text":json!({
            "kettuTheme": 2, "name":"My Theme", "dark":{"colors":{"bg-app":"#121212"}}
        }).to_string()})
    }

    #[test]
    fn export_response_is_bounded_and_cannot_choose_a_file() {
        let valid = response();
        assert_eq!(
            Export::checked(valid.clone()).unwrap().file_name(),
            "My Theme.json"
        );
        for (key, value) in [
            ("path", json!("not-user-selected.json")),
            ("name", json!("other")),
            ("text", json!("not a theme")),
            (
                "text",
                json!(format!(
                    "{}{}",
                    valid["text"].as_str().unwrap(),
                    " ".repeat(256 * 1024)
                )),
            ),
        ] {
            let mut data = valid.clone();
            data[key] = value;
            assert!(Export::checked(data).is_none());
        }
        assert!(RequestKind::for_action(&json!("themeState")) != RequestKind::Export);
        assert!(RequestKind::for_action(&json!("themeExport")) == RequestKind::Export);
    }

    #[test]
    fn expired_picker_cannot_cancel_or_commit_a_newer_request() {
        let mut manager = manager::Manager::default();
        let old = manager.open_picker();
        manager.reconcile(&wire::Manifest::default());
        let active = manager.open_picker();
        assert!(!manager.close_picker(&old));
        assert!(manager.close_picker(&active));
        assert!(!manager.close_picker(&active));
    }

    #[test]
    fn saving_json_never_overwrites_an_existing_file() {
        let root = std::env::temp_dir().join(format!(
            "kettu-theme-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let valid = || Export::checked(response()).unwrap();
        assert!(valid().save(root.join("other.exe")).is_err());
        let file = valid().save(root.join("profile")).unwrap();
        assert_eq!(file, root.join("profile.json"));
        assert_eq!(
            valid().save(file.clone()).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), valid().text);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
