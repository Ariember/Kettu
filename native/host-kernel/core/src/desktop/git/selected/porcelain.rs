//! Porcelain v2 `-z` parser and live status verification for selected Git writes.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

use super::fs_guard::same_depth_may_alias;
use super::{HOST, OPERATION_RESTRICTED};

#[derive(Clone, Copy, Debug)]
pub(super) struct OrdinaryEntry<'a> {
    pub(super) xy: &'a str,
    pub(super) sub: &'a str,
    pub(super) mh: &'a str,
    pub(super) mi: &'a str,
    pub(super) mw: &'a str,
    pub(super) index_oid: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RenameEntry<'a> {
    pub(super) xy: &'a str,
    pub(super) sub: &'a str,
    pub(super) mh: &'a str,
    pub(super) mi: &'a str,
    pub(super) mw: &'a str,
    pub(super) index_oid: &'a str,
    pub(super) score: &'a str,
    pub(super) orig_path: &'a str,
}

pub(super) struct PorcelainState<'a> {
    pub(super) ordinary: HashMap<&'a str, Option<OrdinaryEntry<'a>>>,
    pub(super) renames: HashMap<&'a str, Option<RenameEntry<'a>>>,
    pub(super) untracked_files: HashSet<&'a str>,
    pub(super) untracked_dirs: HashSet<&'a str>,
    pub(super) submodules: HashSet<&'a str>,
    pub(super) staged_added: Vec<&'a str>,
    pub(super) active_paths: Vec<&'a str>,
    pub(super) rename_orig_paths: Vec<&'a str>,
    pub(super) entry_count_by_path: HashMap<&'a str, usize>,
}

impl<'a> PorcelainState<'a> {
    pub(super) fn is_submodule_or_nested(&self, path: &str) -> bool {
        path.ends_with('/')
            || self.submodules.contains(path)
            || self.untracked_dirs.contains(path.trim_end_matches('/'))
    }

    pub(super) fn is_staged_deleted(&self, path: &str) -> bool {
        matches!(
            self.ordinary.get(path),
            Some(Some(entry))
                if entry.sub == "N..."
                    && entry.xy == "D."
                    && is_regular_mode(entry.mh)
                    && entry.mi == "000000"
                    && entry.mw == "000000"
        )
    }

    pub(super) fn untracked_candidates_for(&self, path: &str) -> Vec<&'a str> {
        let mut out = Vec::new();
        for &candidate in &self.untracked_files {
            if candidate == path || same_depth_may_alias(candidate, path) {
                out.push(candidate);
            }
        }
        out
    }

    pub(super) fn has_live_entry(&self, path: &str) -> bool {
        self.entry_count_by_path.get(path).copied().unwrap_or(0) > 0
            || self.active_paths.contains(&path)
            || self.rename_orig_paths.contains(&path)
    }
}

pub(super) fn is_regular_mode(mode: &str) -> bool {
    matches!(mode, "100644" | "100755")
}

fn is_submodule_entry(sub: &str, mh: &str, mi: &str, mw: &str) -> bool {
    sub.starts_with('S') || mh == "160000" || mi == "160000" || mw == "160000"
}

pub(super) fn parse_porcelain<'a>(
    raw: &'a str,
    fresh: &Value,
) -> Result<PorcelainState<'a>, &'static str> {
    let mut live_oid: Option<&'a str> = None;
    let mut live_head: Option<&'a str> = None;
    let mut ordinary: HashMap<&'a str, Option<OrdinaryEntry<'a>>> = HashMap::new();
    let mut renames: HashMap<&'a str, Option<RenameEntry<'a>>> = HashMap::new();
    let mut untracked_files: HashSet<&'a str> = HashSet::new();
    let mut untracked_dirs: HashSet<&'a str> = HashSet::new();
    let mut submodules: HashSet<&'a str> = HashSet::new();
    let mut staged_added: Vec<&'a str> = Vec::new();
    let mut active_paths: Vec<&'a str> = Vec::new();
    let mut rename_orig_paths: Vec<&'a str> = Vec::new();
    let mut entry_count_by_path: HashMap<&'a str, usize> = HashMap::new();

    let mut iter = raw.split('\0');
    while let Some(rec) = iter.next() {
        let Some(&tag) = rec.as_bytes().first() else {
            continue;
        };
        match tag {
            b'#' => {
                if let Some(v) = rec.strip_prefix("# branch.oid ") {
                    live_oid = Some(v);
                } else if let Some(v) = rec.strip_prefix("# branch.head ") {
                    live_head = Some(v);
                }
            }
            b'1' => {
                let p: Vec<&str> = rec.splitn(9, ' ').collect();
                if p.len() != 9 || p[0] != "1" || p[8].is_empty() {
                    return Err(HOST);
                }
                let path = p[8];
                let entry = OrdinaryEntry {
                    xy: p[1],
                    sub: p[2],
                    mh: p[3],
                    mi: p[4],
                    mw: p[5],
                    index_oid: p[7],
                };
                if is_submodule_entry(entry.sub, entry.mh, entry.mi, entry.mw) {
                    submodules.insert(path);
                }
                if entry.mh == "000000" {
                    staged_added.push(path);
                }
                active_paths.push(path);
                *entry_count_by_path.entry(path).or_insert(0) += 1;
                ordinary
                    .entry(path)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(entry));
            }
            b'2' => {
                let p: Vec<&str> = rec.splitn(10, ' ').collect();
                if p.len() != 10 || p[0] != "2" || p[9].is_empty() {
                    return Err(HOST);
                }
                let orig = iter.next().filter(|s| !s.is_empty()).ok_or(HOST)?;
                let path = p[9];
                let entry = RenameEntry {
                    xy: p[1],
                    sub: p[2],
                    mh: p[3],
                    mi: p[4],
                    mw: p[5],
                    index_oid: p[7],
                    score: p[8],
                    orig_path: orig,
                };
                if is_submodule_entry(entry.sub, entry.mh, entry.mi, entry.mw) {
                    submodules.insert(path);
                }
                staged_added.push(path);
                active_paths.push(path);
                rename_orig_paths.push(orig);
                *entry_count_by_path.entry(path).or_insert(0) += 1;
                renames
                    .entry(path)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(entry));
            }
            b'u' => return Err(OPERATION_RESTRICTED),
            b'?' => {
                let raw_path = rec.get(2..).filter(|s| !s.is_empty()).ok_or(HOST)?;
                if let Some(dir) = raw_path.strip_suffix('/') {
                    if dir.is_empty() {
                        return Err(HOST);
                    }
                    untracked_dirs.insert(dir);
                    active_paths.push(dir);
                    *entry_count_by_path.entry(dir).or_insert(0) += 1;
                    *entry_count_by_path.entry(raw_path).or_insert(0) += 1;
                } else {
                    untracked_files.insert(raw_path);
                    active_paths.push(raw_path);
                    *entry_count_by_path.entry(raw_path).or_insert(0) += 1;
                }
            }
            b'!' => {
                let path = rec
                    .get(2..)
                    .map(|s| s.trim_end_matches('/'))
                    .filter(|s| !s.is_empty())
                    .ok_or(HOST)?;
                active_paths.push(path);
            }
            _ => return Err(HOST),
        }
    }

    let (Some(oid), Some(head)) = (live_oid, live_head) else {
        return Err(HOST);
    };
    let (live_branch, live_detached) = if head == "(detached)" {
        (None, true)
    } else {
        (Some(head), false)
    };
    if (oid != "(initial)").then_some(oid) != fresh.get("oid").and_then(Value::as_str)
        || live_branch != fresh.get("branch").and_then(Value::as_str)
        || live_detached != (fresh.get("detached").and_then(Value::as_bool) == Some(true))
    {
        return Err(OPERATION_RESTRICTED);
    }

    Ok(PorcelainState {
        ordinary,
        renames,
        untracked_files,
        untracked_dirs,
        submodules,
        staged_added,
        active_paths,
        rename_orig_paths,
        entry_count_by_path,
    })
}
