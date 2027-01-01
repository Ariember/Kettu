//! Fast millisecond-level directory existence detection for external coding
//! workbenches (Orca, T3 Code, Paseo).
//!
//! Strictly NEVER opens external SQLite databases, reads config files, or spawns
//! child processes. Mirrors `src/agent-host/migration/detect.ts`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::contract::{DetectedSource, MIGRATION_SOURCE_IDS, source_label};

#[derive(Clone, Debug)]
pub struct DetectEnv {
    pub home_dir: String,
    pub is_windows: bool,
    pub is_macos: bool,
    pub vars: HashMap<String, String>,
}

impl DetectEnv {
    pub fn from_process() -> Self {
        let is_windows = cfg!(windows);
        let is_macos = cfg!(target_os = "macos");
        let mut vars = HashMap::new();
        for (k, v) in std::env::vars() {
            if !v.trim().is_empty() {
                if is_windows {
                    vars.insert(k.to_ascii_uppercase(), v);
                } else {
                    vars.insert(k, v);
                }
            }
        }
        let home_dir = if is_windows {
            vars.get("USERPROFILE")
                .or_else(|| vars.get("HOME"))
                .cloned()
                .unwrap_or_default()
        } else {
            vars.get("HOME")
                .or_else(|| vars.get("USERPROFILE"))
                .cloned()
                .unwrap_or_default()
        };
        Self {
            home_dir,
            is_windows,
            is_macos,
            vars,
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let val = if self.is_windows {
            self.vars.get(&name.to_ascii_uppercase())
        } else {
            self.vars.get(name)
        };
        val.map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

fn join_path(base: &str, parts: &[&str], is_windows: bool) -> String {
    let sep = if is_windows { '\\' } else { '/' };
    let mut out = if is_windows {
        base.replace('/', "\\").trim_end_matches('\\').to_owned()
    } else {
        base.trim_end_matches('/').to_owned()
    };
    for part in parts {
        if out.is_empty() {
            out.push_str(part);
        } else {
            out.push(sep);
            out.push_str(part);
        }
    }
    out
}

pub fn default_workbench_paths(source: &str, env: &DetectEnv) -> Vec<String> {
    let home = env.home_dir.as_str();
    let is_win = env.is_windows;
    match source {
        "orca" => {
            let app_data_dir = if env.is_macos {
                join_path(home, &["Library", "Application Support", "orca"], false)
            } else if is_win {
                let app_data = env
                    .get("APPDATA")
                    .map(str::to_owned)
                    .unwrap_or_else(|| join_path(home, &["AppData", "Roaming"], true));
                join_path(&app_data, &["orca"], true)
            } else {
                let xdg = env
                    .get("XDG_CONFIG_HOME")
                    .map(str::to_owned)
                    .unwrap_or_else(|| join_path(home, &[".config"], false));
                join_path(&xdg, &["orca"], false)
            };
            vec![
                app_data_dir,
                join_path(home, &[".orca", "bots"], is_win),
                join_path(home, &["orca", "workspaces"], is_win),
            ]
        }
        "t3" => {
            let root = join_path(home, &[".t3"], is_win);
            vec![
                join_path(&root, &["userdata"], is_win),
                join_path(&root, &["worktrees"], is_win),
            ]
        }
        _ => {
            let root = join_path(home, &[".paseo"], is_win);
            vec![
                join_path(&root, &["projects"], is_win),
                join_path(&root, &["agents"], is_win),
            ]
        }
    }
}

pub fn detect_external_workbenches(env: &DetectEnv) -> Vec<DetectedSource> {
    detect_external_workbenches_with(env, |dir| {
        fs::metadata(Path::new(dir)).is_ok_and(|meta| meta.is_dir())
    })
}

pub fn detect_external_workbenches_with(
    env: &DetectEnv,
    mut is_dir: impl FnMut(&str) -> bool,
) -> Vec<DetectedSource> {
    MIGRATION_SOURCE_IDS
        .iter()
        .map(|&source| {
            let inspected_paths = default_workbench_paths(source, env);
            let found_paths: Vec<String> = inspected_paths
                .iter()
                .filter(|dir| is_dir(dir))
                .cloned()
                .collect();
            DetectedSource {
                source: source.to_owned(),
                label: source_label(source).to_owned(),
                detected: !found_paths.is_empty(),
                inspected_paths,
                found_paths,
                summary_hint: None,
            }
        })
        .collect()
}
