//! Local desktop `settings.theme*` service handler.
//!
//! Supports cold profiles, persisted custom standalone JSON themes, format 2
//! theme packages (raster images, fonts, audio, code JSON), per-theme tweaks
//! (`theme-tweaks/<id>/tweak.json`), `theme-sources.json`, safe-mode sessions
//! (`safeMode` / `themeExitSafeMode`), resource paging, preview projection,
//! declarative editing (`themeEdit`, `themeOptions`), theme selection/mixing
//! (`themeChoose`, `themeMix`), reset, removal, OS reveal (`themeReveal`),
//! and standalone JSON export.

mod colors;
mod edit;
mod project;
mod store;
pub(crate) use store::sync_theme_manifest;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

use self::edit::{apply_theme_edit, apply_theme_option};
use self::project::{ThemeAssets, export_theme_file, project_native_themes};
use self::store::{
    BUILTIN_THEME_ID, LoadedThemeStore, clear_tweak, load_theme_store, remove_theme,
};
use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::{is_symlink_or_reparse, is_theme_id, json_i64_opt};

const MAX_ICONS: usize = 4096;
const MAX_ICON_NAME_LEN: usize = 96;
const ACTIVE_GENERATION: u64 = 1;

/// Listing extensions must not replace the desktop's active theme preview.
pub fn installed_themes(profile: &Path) -> Result<Vec<Value>, &'static str> {
    let store = load_theme_store(profile)?;
    let mut themes =
        vec![json!({"kind":"theme","id":BUILTIN_THEME_ID,"name":"Kettu","source":"builtin"})];
    themes.extend(
        store
            .installed
            .iter()
            .map(|t| json!({"kind":"theme","id":t.id,"name":t.theme.name})),
    );
    Ok(themes)
}

struct ThemeSession {
    initialized: bool,
    icon_names: Vec<String>,
    chosen_id: String,
    safe_mode: Option<String>,
    store: LoadedThemeStore,
    active_assets: ThemeAssets,
    preview: Option<(String, ThemeAssets)>,
}

fn sessions() -> &'static Mutex<HashMap<PathBuf, ThemeSession>> {
    static SESSIONS: OnceLock<Mutex<HashMap<PathBuf, ThemeSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn is_theme_action(action: &str) -> bool {
    matches!(
        action,
        "themeState"
            | "themeAssets"
            | "themePreview"
            | "themePreviewAssets"
            | "themeChoose"
            | "themeMix"
            | "themeOptions"
            | "themeEdit"
            | "themeReset"
            | "themeRemove"
            | "themeExport"
            | "themeInstall"
            | "themeReplace"
            | "themeInspectGithub"
            | "themeInspectLocal"
            | "themeReveal"
            | "themeExitSafeMode"
            | "themeCssOpen"
            | "themeCssSave"
            | "themePicture"
            | "themePackagePrepare"
            | "themePackagePage"
            | "themePackageRelease"
    )
}

fn only_keys(data: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    if data
        .keys()
        .any(|k| k != "action" && !allowed.contains(&k.as_str()))
    {
        return Err("unexpected_field");
    }
    Ok(())
}

fn current_color_theme(snapshot: &Value) -> &str {
    snapshot
        .get("appearance")
        .and_then(|a| a.get("colorTheme"))
        .and_then(Value::as_str)
        .filter(|id| is_theme_id(id))
        .unwrap_or(BUILTIN_THEME_ID)
}

fn resolve_locale(snapshot: &Value, system_zh: bool, launch_zh: Option<bool>) -> &'static str {
    match snapshot
        .get("general")
        .and_then(|g| g.get("language"))
        .and_then(Value::as_str)
    {
        Some("zh-CN") => "zh-CN",
        Some("en") => "en",
        _ => {
            if launch_zh.unwrap_or(system_zh) {
                "zh-CN"
            } else {
                "en"
            }
        }
    }
}

fn check_generation(data: &Map<String, Value>) -> Result<(), &'static str> {
    match data.get("generation").and_then(Value::as_u64) {
        Some(ACTIVE_GENERATION) => Ok(()),
        _ => Err("conflict"),
    }
}

fn installed_id<'a>(
    store: &LoadedThemeStore,
    input: Option<&'a Value>,
) -> Result<&'a str, &'static str> {
    let id = input.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_theme_id(id) {
        return Err("invalid_request");
    }
    if id != BUILTIN_THEME_ID && store.theme_by_id(id).is_none() {
        return Err("not_found");
    }
    Ok(id)
}

fn validate_theme_state_request(
    data: &Map<String, Value>,
) -> Result<Option<Vec<String>>, &'static str> {
    only_keys(data, &["icons", "safeMode"])?;
    if let Some(reason) = data.get("safeMode") {
        let s = reason.as_str().ok_or("invalid_request")?;
        if s != "flag" && s != "shortcut" {
            return Err("invalid_request");
        }
    }
    let Some(icons_val) = data.get("icons") else {
        return Ok(None);
    };
    let arr = icons_val.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_ICONS {
        return Err("invalid_request");
    }
    let mut deduped = Vec::with_capacity(arr.len());
    let mut seen = std::collections::HashSet::with_capacity(arr.len());
    for item in arr {
        let name = item.as_str().ok_or("invalid_request")?;
        if name.is_empty()
            || name.len() > MAX_ICON_NAME_LEN
            || !name.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err("invalid_request");
        }
        if seen.insert(name) {
            deduped.push(name.to_owned());
        }
    }
    Ok(Some(deduped))
}

fn set_appearance_field(
    raw: &mut Map<String, Value>,
    snap: &mut Map<String, Value>,
    key: &str,
    value: Value,
) {
    let raw_app = raw
        .entry("appearance")
        .or_insert_with(|| Value::Object(Map::new()));
    if !raw_app.is_object() {
        *raw_app = Value::Object(Map::new());
    }
    if let Some(obj) = raw_app.as_object_mut() {
        obj.insert(key.to_owned(), value.clone());
    }

    let snap_app = snap
        .entry("appearance")
        .or_insert_with(|| Value::Object(Map::new()));
    if !snap_app.is_object() {
        *snap_app = Value::Object(Map::new());
    }
    if let Some(obj) = snap_app.as_object_mut() {
        obj.insert(key.to_owned(), value);
    }

    let next_rev = json_i64_opt(snap.get("revision"))
        .unwrap_or(0)
        .saturating_add(1);
    snap.insert("revision".into(), Value::from(next_rev));
}

fn projected_mix(
    store: &LoadedThemeStore,
    current_mix: Option<&Map<String, Value>>,
    part: Option<&Value>,
    choice: Option<&Value>,
) -> Result<Map<String, Value>, &'static str> {
    let part = part.and_then(Value::as_str).ok_or("invalid_request")?;
    let choice = choice.ok_or("invalid_request")?;
    let mut next = current_mix.cloned().unwrap_or_default();

    if part == "themeIcons" {
        let enabled = choice.as_bool().ok_or("invalid_request")?;
        next.insert("appIcon".into(), Value::Bool(enabled));
        next.insert("trayIcon".into(), Value::Bool(enabled));
        return Ok(next);
    }
    if part == "appIcon" || part == "trayIcon" {
        let enabled = choice.as_bool().ok_or("invalid_request")?;
        next.insert(part.to_owned(), Value::Bool(enabled));
        return Ok(next);
    }
    if !matches!(part, "backgrounds" | "fileIcons" | "sounds" | "code") {
        return Err("invalid_request");
    }
    let choice_str = choice.as_str().ok_or("invalid_request")?;
    if choice_str == "theme" {
        next.remove(part);
    } else if choice_str == "builtin" || choice_str == BUILTIN_THEME_ID {
        next.insert(part.to_owned(), Value::String("builtin".to_owned()));
    } else {
        let id = installed_id(store, Some(choice))?;
        let effective = store.effective_theme(id, true);
        if !effective.as_ref().is_some_and(|t| t.has_mix_part(part)) {
            return Err("operation_restricted");
        }
        next.insert(part.to_owned(), Value::String(id.to_owned()));
    }
    Ok(next)
}

fn reveal_theme_path(target: &Path) -> Result<(), &'static str> {
    let meta = fs::symlink_metadata(target).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&meta) || (!meta.is_dir() && !meta.is_file()) {
        return Err("operation_restricted");
    }
    #[cfg(windows)]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(target.as_os_str());
        Command::new("explorer.exe")
            .arg(arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| REQUEST_FAILED)?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| REQUEST_FAILED)?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = target.parent().unwrap_or(target);
        Command::new("xdg-open")
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| REQUEST_FAILED)?;
        Ok(())
    }
}

pub(super) fn handle_theme_action(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    action: &str,
    data: &Map<String, Value>,
    system_zh: bool,
    launch_zh: Option<bool>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let locale = resolve_locale(snapshot, system_zh, launch_zh);
    let color_theme = current_color_theme(snapshot);

    if action == "themeState" {
        let icons = validate_theme_state_request(data)?;
        let safe_mode = data
            .get("safeMode")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let store = load_theme_store(profile)?;
        let mut guard = sessions().lock().unwrap_or_else(|e| e.into_inner());
        let icon_names = match icons {
            Some(list) => list,
            None => guard
                .get(profile)
                .map(|s| s.icon_names.clone())
                .unwrap_or_default(),
        };
        let effective_safe_mode =
            safe_mode.or_else(|| guard.get(profile).and_then(|s| s.safe_mode.clone()));
        let (manifest, active_assets) = project_native_themes(
            profile,
            &store,
            snapshot.get("appearance"),
            locale,
            &icon_names,
            None,
            effective_safe_mode.as_deref(),
        )?;
        guard.insert(
            profile.to_path_buf(),
            ThemeSession {
                initialized: true,
                icon_names,
                chosen_id: color_theme.to_owned(),
                safe_mode: effective_safe_mode,
                store,
                active_assets,
                preview: None,
            },
        );
        return Ok((json!({ "manifest": manifest }), None));
    }

    let mut guard = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = guard.get_mut(profile) else {
        return Err("conflict");
    };
    if !session.initialized || session.chosen_id != color_theme {
        return Err("conflict");
    }
    check_generation(data)?;

    if action != "themeAssets" && session.safe_mode.is_some() != (action == "themeExitSafeMode") {
        return Err("operation_restricted");
    }

    match action {
        "themeInstall"
        | "themeReplace"
        | "themeInspectGithub"
        | "themeInspectLocal"
        | "themeCssOpen"
        | "themeCssSave"
        | "themePicture"
        | "themePackagePrepare"
        | "themePackagePage"
        | "themePackageRelease" => Err("unsupported_op"),
        "themeExitSafeMode" => {
            only_keys(data, &["generation", "keepBuiltin"])?;
            let keep_builtin = data
                .get("keepBuiltin")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let mut next_state = None;
            let mut next_snap_appearance = snapshot.get("appearance").cloned();
            if keep_builtin {
                let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
                set_appearance_field(
                    &mut next_raw,
                    &mut next_snap,
                    "colorTheme",
                    Value::String(BUILTIN_THEME_ID.to_owned()),
                );
                let next_raw_val = Value::Object(next_raw);
                let next_snap_val = Value::Object(next_snap);
                if write_settings_json(profile, &next_raw_val).is_err() {
                    return Ok((json!({ "issue": "preference" }), None));
                }
                session.chosen_id = BUILTIN_THEME_ID.to_owned();
                next_snap_appearance = next_snap_val.get("appearance").cloned();
                next_state = Some((next_raw_val, next_snap_val));
            }
            session.safe_mode = None;
            let (manifest, active_assets) = project_native_themes(
                profile,
                &session.store,
                next_snap_appearance.as_ref(),
                locale,
                &session.icon_names,
                None,
                None,
            )?;
            session.active_assets = active_assets;
            session.preview = None;
            Ok((json!({ "manifest": manifest }), next_state))
        }
        "themeReveal" => {
            only_keys(data, &["generation", "id", "confirmed"])?;
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            if data.get("confirmed") != Some(&Value::Bool(true)) || id == BUILTIN_THEME_ID {
                return Err("operation_restricted");
            }
            let target = if session
                .store
                .theme_by_id(&id)
                .is_some_and(|item| item.is_package)
            {
                profile.join("themes").join(&id)
            } else {
                profile.join("themes").join(format!("{id}.json"))
            };
            reveal_theme_path(&target)?;
            Ok((json!({ "revealed": true }), None))
        }
        "themeAssets" => {
            only_keys(data, &["generation", "offset"])?;
            let offset = data
                .get("offset")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("invalid_request")?;
            let mut page = session
                .active_assets
                .page(profile, &session.store, offset)?;
            if let Some(obj) = page.as_object_mut() {
                obj.insert("generation".into(), Value::from(ACTIVE_GENERATION));
            }
            Ok((page, None))
        }
        "themePreview" => {
            only_keys(data, &["generation", "id"])?;
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            let (manifest, assets) = project_native_themes(
                profile,
                &session.store,
                snapshot.get("appearance"),
                locale,
                &[],
                Some(&id),
                None,
            )?;
            session.preview = Some((id, assets));
            Ok((json!({ "preview": manifest }), None))
        }
        "themePreviewAssets" => {
            only_keys(data, &["generation", "id", "offset"])?;
            let id = installed_id(&session.store, data.get("id"))?;
            let offset = data
                .get("offset")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("invalid_request")?;
            let Some((preview_id, preview_assets)) = session.preview.as_ref() else {
                return Err("conflict");
            };
            if preview_id != id {
                return Err("conflict");
            }
            let mut page = preview_assets.page(profile, &session.store, offset)?;
            if let Some(obj) = page.as_object_mut() {
                obj.insert("generation".into(), Value::from(ACTIVE_GENERATION));
            }
            Ok((page, None))
        }
        "themeExport" => {
            only_keys(data, &["generation", "id"])?;
            let id = installed_id(&session.store, data.get("id"))?;
            let effective = session.store.effective_theme(id, true);
            let payload = export_theme_file(effective.as_ref(), id == BUILTIN_THEME_ID)?;
            Ok((payload, None))
        }
        "themeChoose" => {
            only_keys(data, &["generation", "id"])?;
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
            set_appearance_field(
                &mut next_raw,
                &mut next_snap,
                "colorTheme",
                Value::String(id.clone()),
            );
            let next_raw_val = Value::Object(next_raw);
            let next_snap_val = Value::Object(next_snap);
            match write_settings_json(profile, &next_raw_val) {
                Ok(()) => {
                    session.chosen_id = id;
                    let (manifest, active_assets) = project_native_themes(
                        profile,
                        &session.store,
                        next_snap_val.get("appearance"),
                        locale,
                        &session.icon_names,
                        None,
                        None,
                    )?;
                    session.active_assets = active_assets;
                    session.preview = None;
                    Ok((
                        json!({ "manifest": manifest }),
                        Some((next_raw_val, next_snap_val)),
                    ))
                }
                Err(_) => {
                    let (manifest, active_assets) = project_native_themes(
                        profile,
                        &session.store,
                        snapshot.get("appearance"),
                        locale,
                        &session.icon_names,
                        None,
                        None,
                    )?;
                    session.active_assets = active_assets;
                    session.preview = None;
                    Ok((json!({ "manifest": manifest, "issue": "preference" }), None))
                }
            }
        }
        "themeMix" => {
            only_keys(data, &["generation", "part", "choice"])?;
            let current_mix = snapshot
                .get("appearance")
                .and_then(|a| a.get("themeMix"))
                .and_then(Value::as_object);
            let next_mix = projected_mix(
                &session.store,
                current_mix,
                data.get("part"),
                data.get("choice"),
            )?;
            let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
            set_appearance_field(
                &mut next_raw,
                &mut next_snap,
                "themeMix",
                Value::Object(next_mix),
            );
            let next_raw_val = Value::Object(next_raw);
            let next_snap_val = Value::Object(next_snap);
            write_settings_json(profile, &next_raw_val)?;
            let (manifest, active_assets) = project_native_themes(
                profile,
                &session.store,
                next_snap_val.get("appearance"),
                locale,
                &session.icon_names,
                None,
                None,
            )?;
            session.active_assets = active_assets;
            session.preview = None;
            Ok((
                json!({ "manifest": manifest }),
                Some((next_raw_val, next_snap_val)),
            ))
        }
        "themeOptions" => {
            only_keys(data, &["generation", "id", "option", "value"])?;
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            apply_theme_option(profile, &mut session.store, &id, data)?;
            let (manifest, active_assets) = project_native_themes(
                profile,
                &session.store,
                snapshot.get("appearance"),
                locale,
                &session.icon_names,
                None,
                None,
            )?;
            session.active_assets = active_assets;
            session.preview = None;
            Ok((json!({ "manifest": manifest }), None))
        }
        "themeEdit" => {
            only_keys(
                data,
                &["generation", "id", "mode", "region", "field", "value"],
            )?;
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            apply_theme_edit(profile, &mut session.store, &id, data)?;
            let (manifest, active_assets) = project_native_themes(
                profile,
                &session.store,
                snapshot.get("appearance"),
                locale,
                &session.icon_names,
                None,
                None,
            )?;
            session.active_assets = active_assets;
            session.preview = None;
            Ok((json!({ "manifest": manifest }), None))
        }
        "themeReset" => {
            only_keys(data, &["generation", "id", "confirmed"])?;
            if data.get("confirmed") != Some(&Value::Bool(true)) {
                return Err("invalid_request");
            }
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            clear_tweak(profile, &mut session.store, &id)?;
            let (manifest, active_assets) = project_native_themes(
                profile,
                &session.store,
                snapshot.get("appearance"),
                locale,
                &session.icon_names,
                None,
                None,
            )?;
            session.active_assets = active_assets;
            session.preview = None;
            Ok((json!({ "manifest": manifest }), None))
        }
        "themeRemove" => {
            only_keys(data, &["generation", "id", "confirmed"])?;
            let id = installed_id(&session.store, data.get("id"))?.to_owned();
            if data.get("confirmed") != Some(&Value::Bool(true)) || id == BUILTIN_THEME_ID {
                return Err("operation_restricted");
            }
            let was_chosen = id == session.chosen_id;
            // Validate write eligibility BEFORE deleting theme files on disk.
            let prepared = if was_chosen {
                Some(prepare_raw_for_write(profile, raw, snapshot)?)
            } else {
                None
            };
            remove_theme(profile, &mut session.store, &id)?;

            if let Some((mut next_raw, mut next_snap)) = prepared {
                set_appearance_field(
                    &mut next_raw,
                    &mut next_snap,
                    "colorTheme",
                    Value::String(BUILTIN_THEME_ID.to_owned()),
                );
                let next_raw_val = Value::Object(next_raw);
                let next_snap_val = Value::Object(next_snap);
                match write_settings_json(profile, &next_raw_val) {
                    Ok(()) => {
                        session.chosen_id = BUILTIN_THEME_ID.to_owned();
                        let (manifest, active_assets) = project_native_themes(
                            profile,
                            &session.store,
                            next_snap_val.get("appearance"),
                            locale,
                            &session.icon_names,
                            None,
                            None,
                        )?;
                        session.active_assets = active_assets;
                        session.preview = None;
                        Ok((
                            json!({ "manifest": manifest }),
                            Some((next_raw_val, next_snap_val)),
                        ))
                    }
                    Err(_) => {
                        let (manifest, active_assets) = project_native_themes(
                            profile,
                            &session.store,
                            snapshot.get("appearance"),
                            locale,
                            &session.icon_names,
                            None,
                            None,
                        )?;
                        session.active_assets = active_assets;
                        session.preview = None;
                        Ok((json!({ "manifest": manifest, "issue": "preference" }), None))
                    }
                }
            } else {
                let (manifest, active_assets) = project_native_themes(
                    profile,
                    &session.store,
                    snapshot.get("appearance"),
                    locale,
                    &session.icon_names,
                    None,
                    None,
                )?;
                session.active_assets = active_assets;
                session.preview = None;
                Ok((json!({ "manifest": manifest }), None))
            }
        }
        _ => Err("invalid_request"),
    }
}
