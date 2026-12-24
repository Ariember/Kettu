//! Incremental Antigravity conversation scans. Each scan reads a single
//! SQLite snapshot. Custom host key functions receive compact steps before deduplication.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::agy_wire::{Detail, Generation, ModelUsage, Step, generation, step};
use super::discovery::{
    NativeAgyStepInput, NativeAgyStepsBuildResult, usage_build_antigravity_step_rows,
    usage_dedupe_antigravity_rows,
};
use super::pricing::{is_agy_placeholder_model, resolve_static_agy_placeholder};
use super::sqlite_readers::with_agy_readonly;
use crate::js_text::trim_js;
use crate::usage_records::common::normalize_model;

type Placeholders = BTreeMap<String, (String, bool)>;

fn clean(model: Option<&str>) -> Option<&str> {
    model.map(trim_js).filter(|v| {
        !matches!(
            v.to_ascii_lowercase().as_str(),
            "" | "none" | "null" | "undefined" | "unspecified" | "model_unspecified"
        )
    })
}

pub(crate) fn transcript_model(
    server: Option<&str>,
    model: Option<&str>,
    display: Option<&str>,
) -> Option<String> {
    resolve_model(server, model, None, display, None)
        .filter(|name| !name.is_empty())
        .map(|name| normalize_model(Some(&name)))
}

fn response(model: Option<&str>) -> Option<&str> {
    clean(model).filter(|v| {
        !is_agy_placeholder_model(v)
            && !v.strip_prefix("MODEL_").is_some_and(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            })
    })
}

fn display_slug(name: &str) -> Option<String> {
    let name = if let Some(rest) = name.strip_suffix(')')
        && let Some((prefix, suffix)) = rest.split_once('(')
        && !suffix.contains(')')
    {
        trim_js(prefix)
    } else {
        name
    };
    if name.is_empty() {
        return None;
    }
    let mut slug = String::new();
    let mut separator = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '.' {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(c);
            separator = false;
        } else {
            separator = true;
        }
    }
    Some(slug)
}

fn resolve_model(
    server: Option<&str>,
    model: Option<&str>,
    extra: Option<&str>,
    display: Option<&str>,
    placeholders: Option<&Placeholders>,
) -> Option<String> {
    if let Some(value) = response(server) {
        return Some(value.to_owned());
    }
    let candidates = [clean(model), clean(extra), clean(server)];
    for value in candidates.into_iter().flatten() {
        let key = value.to_uppercase();
        if let Some((resolved, _)) = placeholders.and_then(|m| m.get(&key))
            && !resolved.is_empty()
            && !is_agy_placeholder_model(resolved)
        {
            return Some(resolved.clone());
        }
        if let Some(resolved) = resolve_static_agy_placeholder(&key) {
            return Some(resolved.to_owned());
        }
        if !key.starts_with("MODEL_") {
            return Some(value.to_owned());
        }
    }
    clean(display)
        .and_then(display_slug)
        .or_else(|| candidates.into_iter().flatten().next().map(str::to_owned))
}

#[napi(object, object_to_js = false)]
pub struct NativeAgyModelHints {
    pub response_model: Option<String>,
    pub model: Option<String>,
    pub extra_model_enum: Option<String>,
    pub display_name: Option<String>,
    pub known: Option<HashMap<String, String>>,
}

#[napi]
pub fn agy_resolve_model(hints: NativeAgyModelHints) -> Option<String> {
    let known = hints
        .known
        .map(|map| map.into_iter().map(|(k, v)| (k, (v, false))).collect());
    resolve_model(
        hints.response_model.as_deref(),
        hints.model.as_deref(),
        hints.extra_model_enum.as_deref(),
        hints.display_name.as_deref(),
        known.as_ref(),
    )
}

#[napi]
pub fn agy_resolve_response(model: String) -> Option<String> {
    response(Some(&model)).map(str::to_owned)
}

#[napi]
pub fn agy_is_placeholder(model: String) -> bool {
    is_agy_placeholder_model(&model)
}

#[napi(object, object_to_js = false, use_nullable = true)]
pub struct NativeAgyMatchUsage {
    pub request_id: Option<String>,
    pub input_tokens: f64,
    pub output_tokens: f64,
    pub cache_read_tokens: f64,
}

impl From<&ModelUsage> for NativeAgyMatchUsage {
    fn from(usage: &ModelUsage) -> Self {
        Self {
            request_id: usage.request_id.clone(),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
        }
    }
}

#[napi]
pub fn agy_usage_matches(step: NativeAgyMatchUsage, candidate: NativeAgyMatchUsage) -> bool {
    if let (Some(x), Some(y)) = (step.request_id, candidate.request_id)
        && !x.is_empty()
        && !y.is_empty()
    {
        return x == y;
    }
    (step.input_tokens > 0.0 || step.output_tokens > 0.0 || step.cache_read_tokens > 0.0)
        && step.input_tokens == candidate.input_tokens
        && step.output_tokens == candidate.output_tokens
        && step.cache_read_tokens == candidate.cache_read_tokens
}

fn learn_model(meta: &Generation, placeholders: &mut Placeholders) -> bool {
    let server = meta.response_model.as_deref();
    let model = meta.model.as_deref();
    let used = meta.usage.as_ref().and_then(|u| u.model.as_deref());
    let extra = meta.extra_meta.get("model_enum").map(String::as_str);
    let Some(resolved) = resolve_model(
        server,
        used.or(model),
        extra,
        meta.model_display_name.as_deref(),
        None,
    )
    .filter(|m| !m.is_empty() && !is_agy_placeholder_model(m)) else {
        return false;
    };
    let authoritative = response(server).is_some();
    let mut changed = false;
    for raw in [extra, model, used]
        .into_iter()
        .flatten()
        .filter(|v| is_agy_placeholder_model(v))
    {
        let key = trim_js(raw).to_ascii_uppercase();
        if let Some((old, trusted)) = placeholders.get(&key) {
            if *trusted || !authoritative {
                continue;
            }
            changed |= old != &resolved;
        } else {
            changed = true;
        }
        placeholders.insert(key, (resolved.clone(), authoritative));
    }
    changed
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    v: u8,
    last_step_idx: i64,
    step_count: i64,
    total_steps: i64,
    last_gen_idx: i64,
    gen_count: i64,
    last_resolved_model: Option<String>,
    #[serde(default)]
    placeholders: Placeholders,
    #[serde(default)]
    has_unresolved: bool,
    #[serde(default)]
    has_inferred_steps: bool,
    project: Option<String>,
}

#[napi(object, object_to_js = false, use_nullable = true)]
pub struct NativeAgyConversationRequest {
    pub file: String,
    pub agent_id: String,
    pub session_id: String,
    pub project: Option<String>,
    pub fallback_at: f64,
    pub previous: Option<String>,
    pub source: Option<String>,
    pub key_prefix: Option<String>,
    pub summarize: bool,
    pub custom_keys: bool,
}

#[napi(object, object_from_js = false)]
pub struct NativeAgyConversation {
    pub usage: Option<NativeAgyStepsBuildResult>,
    pub steps: Option<Vec<NativeAgyStepInput>>,
    pub state: String,
    pub has_steps: bool,
}

struct Snapshot {
    step_count: i64,
    last_step_idx: i64,
    gen_count: i64,
    last_gen_idx: i64,
    has_gen_table: bool,
}

impl Snapshot {
    fn read(db: &Connection) -> rusqlite::Result<Self> {
        let (step_count, last_step_idx) = db.query_row(
            "SELECT count(*), coalesce(max(idx), -1) FROM steps WHERE metadata IS NOT NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let has_gen_table: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='gen_metadata' COLLATE NOCASE AND type IN ('table','view'))",
            [], |row| row.get(0))?;
        let (gen_count, last_gen_idx) = if has_gen_table {
            db.query_row(
                "SELECT count(*), coalesce(max(idx), -1) FROM gen_metadata",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        } else {
            (0, -1)
        };
        Ok(Self {
            step_count,
            last_step_idx,
            gen_count,
            last_gen_idx,
            has_gen_table,
        })
    }

    fn can_append(&self, prev: &Cursor) -> bool {
        !prev.has_unresolved
            && prev.step_count >= 0
            && prev.gen_count >= 0
            && prev.v == 2
            && prev.total_steps >= prev.step_count
            && self.step_count >= prev.total_steps
            && self.last_step_idx >= prev.last_step_idx
            && self.gen_count >= prev.gen_count
            && self.last_gen_idx >= prev.last_gen_idx
            && (self.step_count > prev.step_count || self.last_step_idx == prev.last_step_idx)
            && (self.gen_count > prev.gen_count || self.last_gen_idx == prev.last_gen_idx)
    }
}

fn extract(
    step: Step,
    candidate: Option<&Generation>,
    hints: &Placeholders,
    fallback: f64,
) -> Option<NativeAgyStepInput> {
    let usage = step.model_usage?;
    if usage.input_tokens == 0.0 && usage.output_tokens == 0.0 && usage.cache_read_tokens == 0.0 {
        return None;
    }
    // A checkpoint can point at the next planner call. Require matching
    // request ids, or matching nonzero token counts when the ids are absent.
    let matched = candidate.filter(|g| {
        g.usage
            .as_ref()
            .is_some_and(|u| agy_usage_matches((&usage).into(), u.into()))
    });
    let model = resolve_model(
        matched.and_then(|m| m.response_model.as_deref()),
        usage
            .model
            .as_deref()
            .or(step.generator_model.as_deref())
            .or_else(|| matched.and_then(|m| m.model.as_deref())),
        matched.and_then(|m| m.extra_meta.get("model_enum").map(String::as_str)),
        matched.and_then(|m| m.model_display_name.as_deref()),
        Some(hints),
    )
    .filter(|m| !m.is_empty())
    .map(|m| normalize_model(Some(&m)));
    Some(NativeAgyStepInput {
        step_index: f64::from(step.step_index),
        key: None,
        at: step
            .finished_generating_at_ms
            .or(step.completed_at_ms)
            .or(step.created_at_ms)
            .unwrap_or(fallback),
        model,
        input: usage.input_tokens,
        output: usage.output_tokens,
        thinking: usage
            .thinking_output_tokens
            .or_else(|| matched.and_then(|g| g.usage.as_ref()?.thinking_output_tokens)),
        cache_read: usage.cache_read_tokens,
        cache_write: 0.0,
    })
}

fn read_generation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Generation>> {
    Ok(row
        .get_ref(0)?
        .as_blob()
        .ok()
        .and_then(|bytes| generation(bytes, Detail::Usage)))
}

// Antigravity can fill a model step's usage in place after inserting later steps.
// Keep a bounded window of potential resume points before these pending calls.
const MAX_REREAD_STEPS: i64 = 500;
const STOPPED_AFTER_MS: f64 = 10.0 * 60_000.0;

#[derive(Clone, Copy)]
struct StepMark {
    idx: i64,
    count: i64,
    used: usize,
}

fn scan(
    db: &Connection,
    req: &NativeAgyConversationRequest,
    snapshot: &Snapshot,
    previous: Option<Cursor>,
) -> rusqlite::Result<Option<NativeAgyConversation>> {
    let incremental = previous.is_some();
    let mut cursor = previous.unwrap_or_else(|| Cursor {
        v: 2,
        last_step_idx: -1,
        last_gen_idx: -1,
        project: req.project.clone(),
        ..Default::default()
    });
    let mut gens = HashMap::new();
    if snapshot.has_gen_table && snapshot.gen_count > cursor.gen_count {
        let mut query =
            db.prepare("SELECT data, idx FROM gen_metadata WHERE idx > ? ORDER BY idx")?;
        let mut rows = query.query([cursor.last_gen_idx])?;
        let mut count = cursor.gen_count;
        while let Some(row) = rows.next()? {
            count += 1;
            if let Some(meta) = read_generation(row)? {
                if learn_model(&meta, &mut cursor.placeholders) && cursor.has_inferred_steps {
                    // A concrete model can replace a guess on an older step.
                    return Ok(None);
                }
                let idx: i64 = row.get(1)?;
                gens.insert(idx, Some(meta));
            }
        }
        if incremental && count != snapshot.gen_count {
            return Ok(None);
        }
    }

    let mut steps = Vec::new();
    let mut mark = StepMark {
        idx: cursor.last_step_idx,
        count: cursor.step_count,
        used: 0,
    };
    let mut waiting = VecDeque::<StepMark>::new();
    let mut missing_gen = false;
    // Some older stores only have metadata and no step type.
    let has_type: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('steps') WHERE name='step_type' COLLATE NOCASE)",
        [],
        |row| row.get(0),
    )?;
    let mut query = db.prepare(if has_type {
        "SELECT idx, metadata, step_type FROM steps WHERE idx > ? AND metadata IS NOT NULL ORDER BY idx"
    } else {
        "SELECT idx, metadata, NULL FROM steps WHERE idx > ? AND metadata IS NOT NULL ORDER BY idx"
    })?;
    let mut rows = query.query([cursor.last_step_idx])?;
    while let Some(row) = rows.next()? {
        let before = mark;
        mark.idx = row.get(0)?;
        mark.count += 1;
        while waiting
            .front()
            .is_some_and(|first| mark.count - first.count > MAX_REREAD_STEPS)
        {
            waiting.pop_front();
        }
        let Ok(raw) = row.get_ref(1)?.as_blob() else {
            continue;
        };
        let decoded = step(raw, row.get(0)?, false);
        if decoded
            .origin_cascade_id
            .as_deref()
            .is_some_and(|id| id != req.session_id)
        {
            continue;
        }
        if !decoded.model_usage.as_ref().is_some_and(|usage| {
            usage.input_tokens > 0.0 || usage.output_tokens > 0.0 || usage.cache_read_tokens > 0.0
        }) {
            // PLANNER_RESPONSE and CHECKPOINT can still receive usage. Tool steps cannot.
            if matches!(row.get_ref(2)?.as_i64(), Ok(15 | 23)) {
                waiting.push_back(before);
            }
            continue;
        }
        // Proto3 omits the default index on the first call. An incremental
        // batch may reference an older generation outside the newly read range.
        let idx = i64::from(decoded.gen_metadata_idx.unwrap_or(0));
        if snapshot.has_gen_table
            && incremental
            && idx <= cursor.last_gen_idx
            && let std::collections::hash_map::Entry::Vacant(entry) = gens.entry(idx)
        {
            let meta = db
                .prepare_cached("SELECT data FROM gen_metadata WHERE idx=?")?
                .query_row(params![idx], read_generation)
                .optional()?
                .flatten();
            entry.insert(meta);
        }
        let candidate = gens.get(&idx).and_then(Option::as_ref);
        let pending =
            candidate.is_none() && (decoded.gen_metadata_idx.is_some() || snapshot.gen_count == 0);
        if let Some(input) = extract(decoded, candidate, &cursor.placeholders, req.fallback_at) {
            if input.at <= req.fallback_at - STOPPED_AFTER_MS {
                waiting.clear();
            }
            mark.used += 1;
            missing_gen |= pending;
            steps.push(input);
        }
    }
    if incremental && mark.count != snapshot.step_count {
        return Ok(None);
    }

    if req.custom_keys {
        // A caller-supplied key may merge unrelated indices. It must run on
        // each input, before deciding the winner and summing its tokens.
        return Ok(Some(NativeAgyConversation {
            usage: None,
            steps: Some(steps),
            state: String::new(),
            has_steps: snapshot.step_count > 0,
        }));
    }
    let usage = if req.summarize {
        usage_dedupe_antigravity_rows(
            steps,
            req.agent_id.clone(),
            req.session_id.clone(),
            req.project.clone(),
            req.source.clone(),
            req.key_prefix.clone(),
        )
    } else {
        usage_build_antigravity_step_rows(
            steps,
            req.agent_id.clone(),
            req.session_id.clone(),
            req.project.clone(),
            cursor.last_resolved_model.clone(),
            req.source.clone(),
            req.key_prefix.clone(),
        )
    };
    let resume = waiting.front().copied().unwrap_or(mark);
    cursor.step_count = resume.count;
    cursor.total_steps = snapshot.step_count;
    cursor.gen_count = snapshot.gen_count;
    cursor.last_step_idx = resume.idx;
    cursor.last_gen_idx = snapshot.last_gen_idx;
    // A later model switch must not change the seed for a pending step.
    if let Some(row) = usage
        .rows
        .iter()
        .take(resume.used)
        .rev()
        .find(|row| !row.model.is_empty() && !is_agy_placeholder_model(&row.model))
    {
        cursor.last_resolved_model = Some(row.model.clone());
    }
    cursor.has_unresolved = missing_gen || usage.has_unresolved;
    cursor.has_inferred_steps |= usage.has_inferred_steps;
    let state = serde_json::to_string(&cursor)
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
    Ok(Some(NativeAgyConversation {
        usage: Some(usage),
        steps: None,
        state,
        has_steps: snapshot.step_count > 0,
    }))
}

fn read_snapshot(
    db: &Connection,
    req: &NativeAgyConversationRequest,
) -> rusqlite::Result<NativeAgyConversation> {
    let tx = db.unchecked_transaction()?;
    let snapshot = Snapshot::read(&tx)?;
    let prev = req
        .previous
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Cursor>(raw).ok())
        .filter(|c| {
            !req.summarize && !req.custom_keys && c.project == req.project && snapshot.can_append(c)
        });
    let result = match scan(&tx, req, &snapshot, prev)? {
        Some(result) => result,
        None => scan(&tx, req, &snapshot, None)?.ok_or(rusqlite::Error::InvalidQuery)?,
    };
    tx.commit()?;
    Ok(result)
}

#[napi]
pub fn usage_read_agy_conversation<'env>(
    env: &'env Env,
    req: NativeAgyConversationRequest,
) -> Result<PromiseRaw<'env, Option<NativeAgyConversation>>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || {
            with_agy_readonly(Path::new(&req.file), |db| read_snapshot(db, &req))
        })
        .await
        .map_err(|_| Error::from_reason("Antigravity usage scan failed"))?
        .map_err(Error::from_reason)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> NativeAgyConversationRequest {
        NativeAgyConversationRequest {
            file: String::new(),
            session_id: "session".into(),
            agent_id: "antigravity".into(),
            fallback_at: 1234.0,
            project: Some("project".into()),
            previous: None,
            source: None,
            key_prefix: None,
            summarize: false,
            custom_keys: false,
        }
    }

    fn make_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE steps(idx INTEGER PRIMARY KEY, metadata BLOB);
            CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB);
            INSERT INTO steps VALUES (0, X'4A021003');",
        )
        .unwrap();
        db
    }

    fn insert_generation(db: &Connection, tokens: u8) {
        // Chat model usage (4) and response model (19). The first generation
        // has no explicit reference in proto3 step metadata.
        let model = b"gemini-4-neon";
        let mut bytes = vec![
            10,
            7 + model.len() as u8,
            34,
            2,
            16,
            tokens,
            154,
            1,
            model.len() as u8,
        ];
        bytes.extend_from_slice(model);
        db.execute("INSERT INTO gen_metadata VALUES(0, ?)", params![bytes])
            .unwrap();
    }

    #[test]
    fn late_generation_repairs_usage_and_next_scan_only_emits_new_steps() {
        let db = make_db();
        let mut req = request();
        let before = read_snapshot(&db, &req).unwrap();
        assert_eq!(before.usage.as_ref().unwrap().rows.len(), 1);
        assert!(before.usage.as_ref().unwrap().has_unresolved);
        assert_eq!(before.usage.as_ref().unwrap().rows[0].at, req.fallback_at);
        req.previous = Some(before.state);
        insert_generation(&db, 3);
        let repaired = read_snapshot(&db, &req).unwrap();
        assert_eq!(
            repaired.usage.as_ref().unwrap().rows[0].key,
            before.usage.as_ref().unwrap().rows[0].key
        );
        assert_eq!(
            repaired.usage.as_ref().unwrap().rows[0].model,
            "gemini-4-neon"
        );
        assert!(!repaired.usage.as_ref().unwrap().has_unresolved);
        req.previous = Some(repaired.state);
        assert!(
            read_snapshot(&db, &req)
                .unwrap()
                .usage
                .as_ref()
                .unwrap()
                .rows
                .is_empty()
        );

        db.execute_batch(
            "INSERT INTO steps VALUES(1, X'4A021003');
            INSERT INTO steps VALUES(2, X'4A021003A2010522036F6C64');",
        )
        .unwrap();
        let next = read_snapshot(&db, &req).unwrap();
        assert_eq!(next.usage.as_ref().unwrap().rows.len(), 1);
        assert_eq!(next.usage.as_ref().unwrap().rows[0].model, "gemini-4-neon");
        assert_eq!(
            next.usage.as_ref().unwrap().rows[0].key,
            "antigravity:session:1"
        );
        let cursor: Cursor = serde_json::from_str(&next.state).unwrap();
        assert_eq!(
            (cursor.step_count, cursor.last_step_idx, cursor.gen_count),
            (3, 2, 1)
        );
        req.previous = Some(next.state);
        req.project = Some("moved".to_string());
        let moved = read_snapshot(&db, &req).unwrap();
        assert_eq!(moved.usage.as_ref().unwrap().rows.len(), 2);
        assert_eq!(
            moved.usage.as_ref().unwrap().rows[0].project.as_deref(),
            Some("moved")
        );
    }

    #[test]
    fn mismatched_generation_cannot_label_a_checkpoint_and_duplicate_indices_count_once() {
        let db = make_db();
        insert_generation(&db, 12);
        let mut req = request();
        let one = read_snapshot(&db, &req).unwrap();
        assert_eq!(one.usage.as_ref().unwrap().rows[0].model, "");
        db.execute_batch("INSERT INTO steps VALUES(1, X'4A021007A201021000');")
            .unwrap();
        req.summarize = true;
        req.previous = Some(one.state);
        req.key_prefix = Some("ob-sub:agent:session".into());
        req.source = Some("kettu".into());
        let result = read_snapshot(&db, &req).unwrap();
        assert_eq!(result.usage.as_ref().unwrap().rows.len(), 1);
        let row = &result.usage.as_ref().unwrap().rows[0];
        assert_eq!(row.key, "ob-sub:agent:session:0");
        assert_eq!(row.source, "kettu");
        assert_eq!(row.input, 7.0);
        req.custom_keys = true;
        let raw = read_snapshot(&db, &req).unwrap();
        assert!(raw.usage.is_none());
        assert_eq!(raw.steps.unwrap().len(), 2);
        assert_eq!(
            result
                .usage
                .as_ref()
                .unwrap()
                .totals
                .as_ref()
                .unwrap()
                .total,
            7.0
        );
    }
}
