//! Local direct-web preference and installed bundle inspection.
//! Mirrors `native/desktop/preview/live-hosting-web.ts`.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Value, json};

use super::fs_safe::{
    JsonRead, MAX_SMALL_JSON_BYTES, OPERATION_RESTRICTED, check_profile_path, has_single_link,
    is_symlink_or_reparse, read_json_file, tmp_sibling, write_file_atomic,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct WebSnapshot {
    pub(super) web_enabled: bool,
    pub(super) web_available: bool,
    pub(super) web_error: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct HostingWeb {
    installed: bool,
    allowed: bool,
    legacy_allowed: Option<bool>,
    unreadable: bool,
}

impl HostingWeb {
    pub(super) fn snapshot(&self) -> WebSnapshot {
        WebSnapshot {
            web_enabled: self.allowed && self.installed,
            web_available: self.installed,
            web_error: self.unreadable,
        }
    }

    /// Inspects `<profile>/remote/gpui-web.json` and `web_root` without mutating disk.
    /// Returns `true` when a legacy `gpui-web.json` opt-in should migrate into `settings.json`.
    pub(super) fn load(
        &mut self,
        profile: &Path,
        web_root: Option<&Path>,
        setting_web: Option<bool>,
    ) -> bool {
        self.installed = false;
        self.allowed = false;
        self.legacy_allowed = None;
        self.unreadable = false;

        let Some(root) = web_root else {
            return false;
        };

        let config_path = profile.join("remote").join("gpui-web.json");
        if check_profile_path(&config_path, false).is_err() {
            self.unreadable = true;
            return false;
        }
        match read_json_file(&config_path, MAX_SMALL_JSON_BYTES) {
            JsonRead::Missing => {}
            JsonRead::Invalid => {
                self.unreadable = true;
                return false;
            }
            JsonRead::Ok(value) => {
                let Some(obj) = value.as_object() else {
                    self.unreadable = true;
                    return false;
                };
                let version_ok = obj.get("version").and_then(Value::as_i64) == Some(1)
                    || obj.get("version").and_then(Value::as_f64) == Some(1.0);
                let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) else {
                    self.unreadable = true;
                    return false;
                };
                if !version_ok {
                    self.unreadable = true;
                    return false;
                }
                self.legacy_allowed = Some(enabled);
            }
        }

        let root_meta = match fs::symlink_metadata(root) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return false,
            Err(_) => {
                self.unreadable = true;
                return false;
            }
        };
        let index_path = root.join("index.html");
        let index_meta = match fs::symlink_metadata(&index_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return false,
            Err(_) => {
                self.unreadable = true;
                return false;
            }
        };
        let assets_path = root.join("assets");
        let assets_meta = match fs::symlink_metadata(&assets_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return false,
            Err(_) => {
                self.unreadable = true;
                return false;
            }
        };

        self.installed = !is_symlink_or_reparse(&root_meta)
            && root_meta.is_dir()
            && !is_symlink_or_reparse(&assets_meta)
            && assets_meta.is_dir()
            && has_single_link(&index_path, &index_meta)
            && index_meta.len() > 0;

        if !self.installed {
            self.unreadable = true;
            return false;
        }

        if setting_web == Some(true) || self.legacy_allowed == Some(true) {
            self.allowed = true;
        } else {
            self.allowed = false;
        }

        self.legacy_allowed == Some(true) && setting_web == Some(false)
    }

    pub(super) fn set(&mut self, profile: &Path, enabled: bool) -> Result<(), &'static str> {
        if self.unreadable || (enabled && !self.installed) {
            return Err(OPERATION_RESTRICTED);
        }
        let config_path = profile.join("remote").join("gpui-web.json");
        check_profile_path(&config_path, false)?;
        check_profile_path(&tmp_sibling(&config_path), false)?;
        let mut payload = serde_json::to_string(&json!({ "version": 1, "enabled": enabled }))
            .map_err(|_| super::fs_safe::REQUEST_FAILED)?;
        payload.push('\n');
        write_file_atomic(&config_path, payload.as_bytes())?;
        self.allowed = enabled;
        self.legacy_allowed = Some(enabled);
        Ok(())
    }
}
