use super::*;
use crate::desktop::market::text::frontmatter_scalars;
use regex::Regex;
use std::{fs, io::Write, sync::OnceLock};

const INDEX_NOTE: &str =
    "Oinas writes this list from the entry files beside it; change those, not this file.";
const MAX_ENTRY_BYTES: u64 = 128 * 1024;
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
const TOMBSTONE_TTL: i64 = 90 * 24 * 60 * 60 * 1000;

pub(super) fn project_name(project: &str) -> ResultOf<String> {
    let path = Path::new(project);
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(DENIED);
    }
    let cleaned: PathBuf = path.components().collect();
    let raw = cleaned.to_str().ok_or(DENIED)?;
    let key = if cfg!(windows) {
        let native = raw.replace('/', "\\");
        if let Some(unc) = native.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}").to_lowercase()
        } else {
            native
                .strip_prefix(r"\\?\")
                .unwrap_or(&native)
                .to_lowercase()
        }
    } else {
        raw.to_owned()
    };
    let base = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    static INVALID_CHARS: OnceLock<Regex> = OnceLock::new();
    let base = INVALID_CHARS
        .get_or_init(|| Regex::new("[^A-Za-z0-9._-]+").unwrap())
        .replace_all(base, "-");
    let base = base.trim_start_matches(['.', '-']);
    let base = if base.is_empty() {
        "project"
    } else {
        &base[..base.len().min(40)]
    };
    Ok(format!(
        "{base}-{}",
        &store::sha256_hex(key.as_bytes())[..12]
    ))
}

fn one_line(text: &str) -> String {
    text.split(|ch: char| ch.is_whitespace() || ch.is_control())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn body(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = text
        .split('\n')
        .skip_while(|line| line.trim_matches([' ', '\t']).is_empty());
    let Some(first) = lines.next() else {
        return String::new();
    };
    std::iter::once(first)
        .chain(lines)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_owned()
}

fn secret(text: &str) -> bool {
    static KEYS: OnceLock<Regex> = OnceLock::new();
    static POSSIBLE: OnceLock<Regex> = OnceLock::new();
    KEYS.get_or_init(||Regex::new(concat!(
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|\b(?:gh[opsur]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}",
        r"|xox[abpr]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[0-9A-Z]{16}\b|AIza[0-9A-Za-z_-]{35}|glpat-[A-Za-z0-9_-]{20,}",
        r"|eyJ[A-Za-z0-9_-]{8,1024}\.eyJ[A-Za-z0-9_-]{8,}\.)"
    )).unwrap()).is_match(text) ||
    POSSIBLE.get_or_init(||Regex::new(concat!(
        r"(?i)\b(sk-[A-Za-z0-9_-]{20,})|\bBearer\s+([A-Za-z0-9._~+/-]{20,})|",
        r#"\b[A-Za-z_]*(?:password|passwd|secret|token|api[_-]?key)["']?\s*[:=]\s*["'\x60]?([A-Za-z0-9._~+/-]{12,})"#
    )).unwrap()).captures_iter(text).any(|m|m.iter().skip(1).flatten().any(|v|{
        v.as_str().bytes().any(|b|b.is_ascii_digit()) && v.as_str().bytes().any(|b|b.is_ascii_alphabetic())
    }))
}

fn filename(title: &str, dir: &Path) -> ResultOf<String> {
    let folded = folded(title);
    let slug = folded
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let mut base = slug[..slug.len().min(56)].trim_end_matches('-').to_owned();
    if slug.len() > 56
        && let Some(i) = base.rfind('-').filter(|i| *i > 28)
    {
        base.truncate(i);
    }
    if base.is_empty() {
        let mut random = [0; 4];
        getrandom::fill(&mut random).map_err(|_| FAILED)?;
        base = format!("m-{:08x}", u32::from_be_bytes(random));
    }
    let taken = fs::read_dir(dir)
        .map_err(|_| FAILED)?
        .map(|e| e.map(|f| f.file_name().to_string_lossy().to_lowercase()))
        .collect::<std::io::Result<std::collections::HashSet<_>>>()
        .map_err(|_| FAILED)?;
    for n in 1..=taken.len() + 2 {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        if valid_id(&id) && !taken.contains(&format!("{id}.md")) {
            return Ok(id);
        }
    }
    Err("conflict")
}

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) body: String,
    pub(super) created: i64,
    pub(super) updated: i64,
    pub(super) raw: String,
}

impl Entry {
    fn checked(&self) -> ResultOf<()> {
        if self.title.is_empty()
            || self.title.chars().count() > TITLE
            || self.description.chars().count() > DESCRIPTION
            || self.body.chars().count() > BODY
            || self.body.contains('\0')
        {
            return Err(INVALID);
        }
        if secret(&format!(
            "{}\n{}\n{}",
            self.title, self.description, self.body
        )) {
            return Err("secret");
        }
        Ok(())
    }

    fn format(&self, caller: &Caller<'_>) -> ResultOf<String> {
        let created = jiff::Timestamp::from_millisecond(self.created).map_err(|_| FAILED)?;
        let updated = jiff::Timestamp::from_millisecond(self.updated).map_err(|_| FAILED)?;
        Ok(format!(
            "---\ntitle: {}\ndescription: {}\ncreated: {created:.3}\nupdated: {updated:.3}\nagent: {}\nsession: {}\n---\n\n{}\n",
            json!(self.title),
            json!(self.description),
            json!(caller.agent),
            json!(caller.session),
            self.body
        ))
    }
}

fn text(path: &Path, limit: u64) -> ResultOf<Option<String>> {
    store::read_checked_file(path, limit)
        .map_err(|_| FAILED)?
        .map(|bytes| String::from_utf8(bytes).map_err(|_| FAILED))
        .transpose()
}

fn exclusive(path: &Path, bytes: &[u8]) -> ResultOf<()> {
    let mut staged =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(FAILED)?).map_err(|_| FAILED)?;
    staged.write_all(bytes).map_err(|_| FAILED)?;
    staged.as_file().sync_all().map_err(|_| FAILED)?;
    staged.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            "conflict"
        } else {
            FAILED
        }
    })?;
    Ok(())
}

impl Layer<'_> {
    pub(super) fn validate(&self, profile: &Path) -> ResultOf<()> {
        let mut dir = profile.to_owned();
        for part in self
            .dir
            .strip_prefix(profile)
            .map_err(|_| DENIED)?
            .components()
        {
            dir.push(part);
            if !store::check_dir_or_missing(&dir).map_err(|_| DENIED)? {
                return Ok(());
            }
        }
        if let Some(project) = self.project
            && let Some(meta) = text(&self.dir.join("project.json"), MAX_METADATA_BYTES)?
        {
            let parsed: Value = serde_json::from_str(&meta).map_err(|_| FAILED)?;
            if parsed["version"] != 1
                || parsed["path"].as_str().and_then(|p| project_name(p).ok())
                    != Some(project_name(project)?)
            {
                return Err(DENIED);
            }
        }
        Ok(())
    }

    pub(super) fn deletion_revision(&self, id: &str) -> ResultOf<String> {
        let raw = text(&self.dir.join("deleted.json"), MAX_METADATA_BYTES)?.ok_or("conflict")?;
        let meta: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
        let marker = &meta["deleted"][id];
        if meta["version"] != 1 || !marker.is_object() {
            return Err("conflict");
        }
        Ok(store::sha256_hex(marker.to_string().as_bytes()))
    }

    pub(super) fn read(&self, id: &str) -> ResultOf<Option<Entry>> {
        if !valid_id(id) {
            return Err(INVALID);
        }
        let path = self.dir.join(format!("{id}.md"));
        let Some(raw) = text(&path, MAX_ENTRY_BYTES)? else {
            return Ok(None);
        };
        self.parse_entry(id, raw, None).map(Some)
    }

    pub(super) fn parse_entry(
        &self,
        id: &str,
        raw: String,
        fallback: Option<i64>,
    ) -> ResultOf<Entry> {
        if raw.len() as u64 > MAX_ENTRY_BYTES {
            return Err(INVALID);
        }
        let path = self.dir.join(format!("{id}.md"));
        let fields = frontmatter_scalars(&raw);
        let clean = raw.trim_start_matches('\u{feff}');
        let mut lines = clean.split_inclusive('\n');
        let mut content = clean;
        if let Some(first) = lines.next().filter(|s| s.trim() == "---") {
            let mut n = first.len();
            for line in lines {
                n += line.len();
                if matches!(line.trim_end(), "---" | "...") {
                    content = &clean[n..];
                    break;
                }
            }
        }
        let body = body(content);
        let title = fields
            .get("title")
            .map(|s| one_line(s))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                body.lines().find_map(|line| {
                    let stripped = line.trim_start_matches('#');
                    ((1..=6).contains(&(line.len() - stripped.len())) && stripped.starts_with(' '))
                        .then(|| one_line(stripped))
                })
            })
            .unwrap_or_else(|| id.replace('-', " "));
        let time = |key: &str| {
            fields
                .get(key)
                .and_then(|v| v.parse::<jiff::Timestamp>().ok())
                .map(|t| t.as_millisecond())
        };
        let created = match time("created").or(fallback) {
            Some(t) => t,
            None => fs::metadata(&path)
                .and_then(|m| m.modified())
                .map_err(|_| FAILED)?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| FAILED)?
                .as_millis() as i64,
        };
        let entry = Entry {
            id: id.to_owned(),
            title,
            description: fields
                .get("description")
                .map(|v| one_line(v))
                .unwrap_or_default(),
            body,
            created,
            updated: time("updated").unwrap_or(created),
            raw,
        };
        entry.checked()?;
        Ok(entry)
    }

    pub(super) fn entries(&self) -> ResultOf<Vec<Entry>> {
        let mut entries = Vec::new();
        if !store::check_dir_or_missing(&self.dir).map_err(|_| DENIED)? {
            return Ok(entries);
        }
        for file in fs::read_dir(&self.dir).map_err(|_| FAILED)? {
            let name = file.map_err(|_| FAILED)?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_suffix(".md"))
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            if entries.len() >= LIMIT {
                return Err("full");
            }
            entries.push(self.read(id)?.ok_or("conflict")?);
        }
        entries.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        Ok(entries)
    }

    fn index(&self, entries: &mut [Entry]) -> String {
        let heading = match self.project {
            None => "Global memory".to_owned(),
            Some(p) => format!(
                "Project memory: {}",
                one_line(
                    Path::new(p)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(p)
                )
            ),
        };
        entries.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        let mut out = format!("# {heading}\n\n{INDEX_NOTE}\n\n");
        for e in entries {
            let label = if e.description.is_empty() {
                e.title.clone()
            } else {
                format!("{}: {}", e.title, e.description)
            };
            out.push_str(&format!("- [{label}]({}.md)\n", e.id));
        }
        out
    }

    pub(super) fn prepare(
        &self,
        action: &str,
        id: Option<&str>,
        args: &Map<String, Value>,
    ) -> ResultOf<(Option<Entry>, Option<Entry>)> {
        let mut entries = self.entries()?;
        let previous = if let Some(id) = id {
            let i = entries.iter().position(|e| e.id == id).ok_or("not_found")?;
            Some(entries.remove(i))
        } else {
            if entries.len() >= LIMIT {
                return Err("full");
            }
            None
        };
        let now = jiff::Timestamp::now().as_millisecond();
        let entry = if action == "forget_memory" {
            None
        } else {
            let old = previous.as_ref();
            if action == "update_memory"
                && !["title", "description", "body"]
                    .iter()
                    .any(|k| args.contains_key(*k))
            {
                return Err(INVALID);
            }
            let title = one_line(
                value(args, "title")?
                    .or(old.map(|e| e.title.as_str()))
                    .ok_or(INVALID)?,
            );
            if old.is_none_or(|e| e.title.to_lowercase() != title.to_lowercase())
                && entries
                    .iter()
                    .any(|e| e.title.to_lowercase() == title.to_lowercase())
            {
                return Err("conflict");
            }
            let new = Entry {
                id: String::new(),
                title,
                description: one_line(
                    value(args, "description")?
                        .or(old.map(|e| e.description.as_str()))
                        .ok_or(INVALID)?,
                ),
                body: body(
                    value(args, "body")?
                        .or(old.map(|e| e.body.as_str()))
                        .ok_or(INVALID)?,
                ),
                created: old.map_or(now, |e| e.created),
                updated: now,
                raw: String::new(),
            };
            new.checked()?;
            Some(new)
        };
        Ok((previous, entry))
    }

    pub(super) fn commit(
        &self,
        profile: &Path,
        caller: &Caller<'_>,
        action: &str,
        id: Option<&str>,
        previous: Option<Entry>,
        mut entry: Option<Entry>,
    ) -> ResultOf<(Value, String)> {
        let now = jiff::Timestamp::now().as_millisecond();
        let mut entries = self.entries()?;
        if let Some(id) = id {
            entries.retain(|e| e.id != id);
        }
        if let Some(new) = &entry {
            if entries.len() >= LIMIT {
                return Err("full");
            }
            if entries
                .iter()
                .any(|e| e.title.to_lowercase() == new.title.to_lowercase())
            {
                return Err("conflict");
            }
        }
        store::ensure_private_dir(profile, &self.dir)?;
        if let Some(project) = self.project {
            let meta = self.dir.join("project.json");
            if !store::check_regular_file_or_missing(&meta).map_err(|_| DENIED)? {
                exclusive(
                    &meta,
                    json!({"version":1,"path":project}).to_string().as_bytes(),
                )?;
            }
        }
        self.validate(profile)?;
        let id = match id {
            Some(id) => id.to_owned(),
            None => filename(&entry.as_ref().ok_or(INVALID)?.title, &self.dir)?,
        };
        let target = self.dir.join(format!("{id}.md"));
        let index = self.dir.join("MEMORY.md");
        let deleted = self.dir.join("deleted.json");
        let old_index = text(&index, MAX_METADATA_BYTES)?;
        if old_index.as_ref().is_some_and(|s| !s.contains(INDEX_NOTE)) {
            return Err("conflict");
        }
        let old_deletions = text(&deleted, MAX_METADATA_BYTES)?;
        let mut meta: Value = match &old_deletions {
            Some(raw) => serde_json::from_str(raw).map_err(|_| FAILED)?,
            None => json!({"version":1,"deleted":{}}),
        };
        if meta["version"] != 1 {
            return Err(FAILED);
        }
        let tombstones = meta["deleted"].as_object_mut().ok_or(FAILED)?;
        tombstones.retain(|_, v| v["at"].as_i64().is_none_or(|t| t > now - TOMBSTONE_TTL));
        if let Some(ref mut new) = entry {
            new.id = id.clone();
            if action != "undo" {
                new.updated = now;
                new.raw = new.format(caller)?;
            }
            tombstones.remove(&id);
        } else {
            let old = previous.as_ref().ok_or("not_found")?;
            let digest = store::sha256_hex(format!("{}\0{}", old.title, old.body).as_bytes());
            tombstones.insert(id.clone(), json!({"at":now,"content":digest}));
        }
        let new_raw = entry.as_ref().map(|e| e.raw.clone());
        let revision = match &new_raw {
            Some(raw) => store::sha256_hex(raw.as_bytes()),
            None => store::sha256_hex(tombstones[&id].to_string().as_bytes()),
        };
        if let Some(e) = entry {
            entries.push(e)
        }
        let new_index = self.index(&mut entries);
        let update_meta = old_deletions.is_some() || !tombstones.is_empty();
        let encoded = meta.to_string();
        if encoded.len() > MAX_METADATA_BYTES as usize {
            return Err("full");
        }
        // The profile lock excludes the Node host. Recheck edits made outside
        // Oinas and publish the entry last so metadata errors leave it intact.
        if text(&target, MAX_ENTRY_BYTES)?.as_ref() != previous.as_ref().map(|e| &e.raw) {
            return Err("conflict");
        }
        store::write_file_atomic(&index, new_index.as_bytes())?;
        let mut wrote_meta = false;
        let result = (|| {
            if update_meta {
                store::write_file_atomic(&deleted, encoded.as_bytes())?;
                wrote_meta = true;
            }
            match (&new_raw, &previous) {
                (Some(raw), None) => exclusive(&target, raw.as_bytes()),
                (Some(raw), Some(_)) => store::write_file_atomic(&target, raw.as_bytes()),
                (None, Some(_)) => fs::remove_file(&target).map_err(|_| FAILED),
                _ => Err(INVALID),
            }
        })();
        if let Err(reason) = result {
            let restore = |file: &Path, old: Option<&String>| match old {
                Some(raw) => store::write_file_atomic(file, raw.as_bytes()),
                None => fs::remove_file(file).map_err(|_| FAILED),
            };
            let restored = restore(&index, old_index.as_ref());
            if wrote_meta {
                restore(&deleted, old_deletions.as_ref())?
            }
            restored?;
            return Err(reason);
        }
        Ok((
            json!({"id":id,"layer":self.name,"action":action,"updatedAt":now}),
            revision,
        ))
    }
}
