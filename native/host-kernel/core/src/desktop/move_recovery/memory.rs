use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use super::fs_safe::{
    ERR_RECOVERY, ERR_RESTRICTED, HOST_IS_WINDOWS, MAX_AUX_JSON_BYTES, MAX_MEMORY_FILE_BYTES,
    ResultOf, check_regular_single_link, probe_rel_entry, read_optional_json,
    read_safe_json_with_style, read_safe_string, serialize_json_like, sorted_dir_names,
};
use super::journal::JournalOp;
use super::rewrite::{
    PathMove, folder_name, move_json, move_path, path_key, project_memory_dir_name,
};

pub(super) const MEMORY_INDEX_FILE: &str = "MEMORY.md";
pub(super) const DELETIONS_FILE: &str = "deleted.json";
const ID_CHARS: usize = 64;

pub(super) struct MemoryFolder {
    pub(super) dir: PathBuf,
    pub(super) dir_name: String,
    pub(super) project: String,
}

#[derive(Clone, Debug)]
struct DeletionEntry {
    at: f64,
    content: String,
}

fn name_key(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

pub(super) fn is_memory_index_file(file_name: &str) -> bool {
    file_name.eq_ignore_ascii_case(MEMORY_INDEX_FILE)
}

fn is_valid_builtin_memory_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > ID_CHARS {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return false;
    }
    !id.eq_ignore_ascii_case("memory")
}

fn parse_deletions(text: &str) -> BTreeMap<String, DeletionEntry> {
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    let Some(deleted) = val.get("deleted").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (id, entry) in deleted {
        if !is_valid_builtin_memory_id(id) {
            continue;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(at) = obj
            .get("at")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
        else {
            continue;
        };
        let Some(content) = obj.get("content").and_then(Value::as_str) else {
            continue;
        };
        out.insert(
            id.clone(),
            DeletionEntry {
                at,
                content: content.to_owned(),
            },
        );
    }
    out
}

fn merged_deletions(
    mut one: BTreeMap<String, DeletionEntry>,
    other: BTreeMap<String, DeletionEntry>,
) -> BTreeMap<String, DeletionEntry> {
    for (id, entry) in other {
        let replace = match one.get(&id) {
            Some(prev) => prev.at < entry.at,
            None => true,
        };
        if replace {
            one.insert(id, entry);
        }
    }
    one
}

fn deletions_bytes(deleted: &BTreeMap<String, DeletionEntry>) -> ResultOf<Vec<u8>> {
    let mut map = serde_json::Map::with_capacity(deleted.len());
    for (id, entry) in deleted {
        let at_val =
            if entry.at.fract() == 0.0 && entry.at >= 0.0 && entry.at <= 9_007_199_254_740_991.0 {
                json!(entry.at as u64)
            } else {
                json!(entry.at)
            };
        map.insert(id.clone(), json!({"at": at_val, "content": entry.content}));
    }
    serialize_json_like(&json!({"version": 1, "deleted": map}), true, true)
}

fn deletions_in(profile: &Path, dir_name: &str) -> ResultOf<BTreeMap<String, DeletionEntry>> {
    let Some((path, meta)) =
        probe_rel_entry(profile, &["memory", "projects", dir_name, DELETIONS_FILE])?
    else {
        return Ok(BTreeMap::new());
    };
    check_regular_single_link(&path, &meta)?;
    let text = read_safe_string(&path, MAX_AUX_JSON_BYTES)?;
    Ok(parse_deletions(&text))
}

fn free_name(name: &str, taken: &HashSet<String>, kept: &HashSet<String>) -> String {
    if name.len() >= 3 && name.as_bytes()[name.len() - 3..].eq_ignore_ascii_case(b".md") {
        let stem = &name[..name.len() - 3];
        for n in 2u64.. {
            let end = format!("-{n}");
            let max_stem = ID_CHARS.saturating_sub(end.len());
            let prefix: String = stem.chars().take(max_stem).collect();
            let next = format!("{prefix}{end}.md");
            let k = name_key(&next);
            if !taken.contains(&k) && !kept.contains(&k) {
                return next;
            }
        }
    }
    let (stem, ext) = match name.rfind('.') {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx..]),
        _ => (name, ""),
    };
    for n in 2u64.. {
        let next = format!("{stem}-{n}{ext}");
        let k = name_key(&next);
        if !taken.contains(&k) && !kept.contains(&k) {
            return next;
        }
    }
    unreachable!()
}

fn index_in(names: &[String]) -> Option<&str> {
    if names.iter().any(|n| n == MEMORY_INDEX_FILE) {
        return Some(MEMORY_INDEX_FILE);
    }
    names
        .iter()
        .find(|n| is_memory_index_file(n))
        .map(String::as_str)
}

fn moved_index(index: &str, from_project: &str, to_project: &str) -> String {
    let head = format!("# Project memory: {}", folder_name(from_project));
    if let Some(rest) = index.strip_prefix(&head)
        && (rest.starts_with('\n') || rest.starts_with("\r\n"))
    {
        format!("# Project memory: {}{rest}", folder_name(to_project))
    } else {
        index.to_owned()
    }
}

fn relink_line(
    line: &str,
    renamed: &HashMap<String, String>,
    any_case: &HashMap<String, &str>,
) -> String {
    if !line.starts_with("- [") {
        return line.to_owned();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel_open) = line[pos..].find("](") else {
            out.push_str(&line[pos..]);
            break;
        };
        let open = pos + rel_open;
        let target_start = open + 2;
        let mut target_end = None;
        for (offset, ch) in line[target_start..].char_indices() {
            if ch == ')' {
                if offset > 0 {
                    target_end = Some(target_start + offset);
                }
                break;
            }
            if ch == '(' {
                break;
            }
        }
        if let Some(end) = target_end {
            let target = &line[target_start..end];
            let replacement = renamed
                .get(target)
                .map(String::as_str)
                .or_else(|| any_case.get(&name_key(target)).copied());
            out.push_str(&line[pos..open]);
            if let Some(next) = replacement {
                out.push_str("](");
                out.push_str(next);
                out.push(')');
            } else {
                out.push_str(&line[open..=end]);
            }
            pos = end + 1;
        } else {
            out.push_str(&line[pos..target_start]);
            pos = target_start;
        }
    }
    out
}

pub(super) fn relinked(index: &str, renamed: &HashMap<String, String>) -> String {
    if renamed.is_empty() {
        return index.to_owned();
    }
    let any_case: HashMap<String, &str> = renamed
        .iter()
        .map(|(from, to)| (name_key(from), to.as_str()))
        .collect();
    let mut out = String::with_capacity(index.len());
    let mut start = 0usize;
    let bytes = index.as_bytes();
    while start < bytes.len() {
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'\n' {
            end += 1;
        }
        let has_nl = end < bytes.len() && bytes[end] == b'\n';
        let cr_end = if end > start && bytes[end - 1] == b'\r' {
            end - 1
        } else {
            end
        };
        out.push_str(&relink_line(&index[start..cr_end], renamed, &any_case));
        if cr_end < end {
            out.push('\r');
        }
        if has_nl {
            out.push('\n');
            start = end + 1;
        } else {
            break;
        }
    }
    out
}

fn index_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| line.starts_with("- ["))
        .collect()
}

pub(super) fn find_memory_folders(profile: &Path, mv: &PathMove) -> ResultOf<Vec<MemoryFolder>> {
    let Some((root, root_meta)) = probe_rel_entry(profile, &["memory", "projects"])? else {
        return Ok(Vec::new());
    };
    if !root_meta.is_dir() {
        return Err(ERR_RESTRICTED);
    }
    let from_dir_name = project_memory_dir_name(&mv.from, mv.is_windows);
    let mut out = Vec::new();
    for dir_name in sorted_dir_names(&root)? {
        let Some((dir, meta)) = probe_rel_entry(profile, &["memory", "projects", &dir_name])?
        else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let known = read_optional_json(
            profile,
            &["memory", "projects", &dir_name, "project.json"],
            MAX_AUX_JSON_BYTES,
        )?
        .and_then(|v| v.get("path").and_then(Value::as_str).map(str::to_owned));
        let project = match known {
            Some(p) => Some(p),
            None if dir_name == from_dir_name => Some(mv.from.clone()),
            None => None,
        };
        if let Some(proj) = project
            && move_path(&proj, mv).is_some()
        {
            out.push(MemoryFolder {
                dir,
                dir_name,
                project: proj,
            });
        }
    }
    Ok(out)
}

fn merge_ops(
    profile: &Path,
    target_name: &str,
    folders: &[MemoryFolder],
    mv: &PathMove,
) -> ResultOf<Vec<JournalOp>> {
    let target_dir = profile.join("memory").join("projects").join(target_name);
    let there = match probe_rel_entry(profile, &["memory", "projects", target_name])? {
        Some((dir, meta)) => {
            if !meta.is_dir() {
                return Err(ERR_RESTRICTED);
            }
            sorted_dir_names(&dir)?
        }
        None => Vec::new(),
    };
    let mut taken: HashSet<String> = there.iter().map(|n| name_key(n)).collect();
    taken.insert(name_key(MEMORY_INDEX_FILE));

    let mut has_project = there.iter().any(|n| n == "project.json");
    let mut deleted = deletions_in(profile, target_name)?;
    let mut sources: Vec<(&MemoryFolder, Vec<String>)> = Vec::with_capacity(folders.len());
    for folder in folders {
        let names = sorted_dir_names(&folder.dir)?;
        deleted = merged_deletions(deleted, deletions_in(profile, &folder.dir_name)?);
        sources.push((folder, names));
    }

    let mut kept: HashSet<String> = deleted
        .keys()
        .map(|id| name_key(&format!("{id}.md")))
        .collect();
    for (_, names) in &sources {
        for n in names {
            kept.insert(name_key(n));
        }
    }

    let merges = !there.is_empty() || folders.len() > 1;
    let known_index = index_in(&there).map(str::to_owned);
    let mut index: Option<String> = match known_index {
        Some(ref idx_name) => {
            let (idx_path, idx_meta) =
                probe_rel_entry(profile, &["memory", "projects", target_name, idx_name])?
                    .ok_or(ERR_RECOVERY)?;
            check_regular_single_link(&idx_path, &idx_meta)?;
            Some(read_safe_string(&idx_path, MAX_MEMORY_FILE_BYTES)?)
        }
        None => None,
    };
    let mut indexed = false;
    let mut ops: Vec<JournalOp> = Vec::new();

    for (folder, names) in sources {
        let moved_project = move_path(&folder.project, mv).ok_or(ERR_RECOVERY)?;
        let own = index_in(&names).map(str::to_owned);
        let mut renamed: HashMap<String, String> = HashMap::new();
        for file_name in &names {
            let (src_path, src_meta) = probe_rel_entry(
                profile,
                &["memory", "projects", &folder.dir_name, file_name],
            )?
            .ok_or(ERR_RECOVERY)?;
            check_regular_single_link(&src_path, &src_meta)?;
            if file_name == "project.json" {
                if !has_project {
                    let (val, pretty, nl) =
                        read_safe_json_with_style(&src_path, MAX_AUX_JSON_BYTES)?;
                    let updated = move_json(&val, mv).unwrap_or(val);
                    let bytes = serialize_json_like(&updated, pretty, nl)?;
                    ops.push(JournalOp::Write {
                        file: target_dir.join(file_name),
                        bytes,
                    });
                    has_project = true;
                }
            } else if own.as_deref() != Some(file_name.as_str())
                && (file_name != DELETIONS_FILE || !merges)
            {
                let next = if taken.contains(&name_key(file_name)) {
                    free_name(file_name, &taken, &kept)
                } else {
                    file_name.clone()
                };
                taken.insert(name_key(&next));
                renamed.insert(file_name.clone(), next.clone());
                ops.push(JournalOp::Copy {
                    from: src_path.clone(),
                    file: target_dir.join(&next),
                });
            }
            ops.push(JournalOp::Remove { file: src_path });
        }
        if let Some(own_name) = own {
            let (own_path, own_meta) = probe_rel_entry(
                profile,
                &["memory", "projects", &folder.dir_name, &own_name],
            )?
            .ok_or(ERR_RECOVERY)?;
            check_regular_single_link(&own_path, &own_meta)?;
            let raw_text = read_safe_string(&own_path, MAX_MEMORY_FILE_BYTES)?;
            let moved_text = relinked(
                &moved_index(&raw_text, &folder.project, &moved_project),
                &renamed,
            );
            index = match index {
                None => Some(moved_text),
                Some(prev) => {
                    let mut combined = prev.trim_end().to_owned();
                    for line in index_lines(&moved_text) {
                        if !combined.is_empty() {
                            combined.push('\n');
                        }
                        combined.push_str(line);
                    }
                    combined.push('\n');
                    Some(combined)
                }
            };
            indexed = true;
        }
    }

    if merges && !deleted.is_empty() {
        let left: BTreeMap<String, DeletionEntry> = deleted
            .into_iter()
            .filter(|(id, _)| !taken.contains(&name_key(&format!("{id}.md"))))
            .collect();
        ops.push(JournalOp::Write {
            file: target_dir.join(DELETIONS_FILE),
            bytes: deletions_bytes(&left)?,
        });
    }
    if indexed && let Some(text) = index {
        ops.push(JournalOp::Write {
            file: target_dir.join(MEMORY_INDEX_FILE),
            bytes: text.into_bytes(),
        });
    }
    Ok(ops)
}

pub(super) fn memory_journal_ops(profile: &Path, mv: &PathMove) -> ResultOf<Vec<JournalOp>> {
    let folders = find_memory_folders(profile, mv)?;
    if folders.is_empty() {
        return Ok(Vec::new());
    }
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (String, Vec<MemoryFolder>)> = HashMap::new();
    for folder in folders {
        let Some(moved_project) = move_path(&folder.project, mv) else {
            continue;
        };
        let target_name = project_memory_dir_name(&moved_project, mv.is_windows);
        let target_key = path_key(&target_name, HOST_IS_WINDOWS);
        let source_key = path_key(&folder.dir_name, HOST_IS_WINDOWS);
        if target_key == source_key {
            continue;
        }
        if let Some((_, list)) = groups.get_mut(&target_key) {
            list.push(folder);
        } else {
            order.push(target_key.clone());
            groups.insert(target_key, (target_name, vec![folder]));
        }
    }
    let mut ops = Vec::new();
    for key in order {
        if let Some((target_name, group)) = groups.remove(&key) {
            ops.extend(merge_ops(profile, &target_name, &group, mv)?);
        }
    }
    Ok(ops)
}

pub(super) fn memory_folders_total_bytes(profile: &Path, mv: &PathMove) -> ResultOf<u64> {
    let mut total = 0u64;
    for folder in find_memory_folders(profile, mv)? {
        for name in sorted_dir_names(&folder.dir)? {
            if let Ok(meta) = fs::symlink_metadata(folder.dir.join(&name)) {
                total = total.saturating_add(meta.len().saturating_mul(2));
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn free_name_handles_multibyte_utf8_without_md_suffix() {
        let taken = HashSet::new();
        let kept = HashSet::new();
        assert_eq!(free_name("测试a", &taken, &kept), "测试a-2");
    }
}
