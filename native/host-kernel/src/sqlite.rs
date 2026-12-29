//! The thread, search and usage workers each own their SQLite connections.
//! Keep statements and streaming cursors on that same worker.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use napi::bindgen_prelude::{
    Array, BigInt, BufferSlice, Either, Either6, Env, Error, JsValue, Null, Object, Result, Status,
    Uint8ArraySlice, Undefined, i64n,
};
use napi_derive::napi;
use rusqlite::config::DbConfig;
use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Batch, CachedStatement, Connection, OpenFlags, Row, Rows, Statement};

use crate::search::{
    DualDbError, NativeIndexedMessage, SearchBuildProgress, SearchCandidate, SearchDeferredMark,
    SearchFindInResult, SearchMarkRow, SearchPragmas, SearchReconcilePlan, SearchSessionMatch,
    SearchSnippetPick, SearchSnippetRow, SearchUpsertInput,
};
use crate::thread_query::{
    BackfillError, EncodedThreadResult, NativeKtgzBackfillBatch, NativeLatestTurnReply,
    NativeOutlineTitleInput, NativeThreadEntriesRead, NativeThreadEntryRead, NativeThreadHistory,
    NativeThreadLoadRead, NativeThreadMark, NativeThreadOutline, NativeThreadOutputs,
    NativeThreadPageRead, NativeThreadPageWindowRead, NativeThreadState, NativeThreadUsageRow,
};
use crate::thread_write::NativeThreadEntryWrite;

const STATEMENT_CACHE_CAPACITY: usize = 256;
const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const MIN_SAFE_INT: i64 = -9_007_199_254_740_991;
const MAX_BATCH_ROWS: usize = 256;
const MAX_BATCH_BYTES: usize = 4 * 1024 * 1024;

type JsSqlParam<'env> =
    Either6<Null, f64, BigInt, String, BufferSlice<'env>, Uint8ArraySlice<'env>>;

fn sqlite_error(env: &Env, error: rusqlite::Error) -> Error {
    sqlite_error_tagged(env, error, false)
}

fn sqlite_error_tagged(env: &Env, error: rusqlite::Error, source_db: bool) -> Error {
    // The stores use the low byte of errcode for conflicts and recovery. Never
    // include the SQL, bound values or database path in the JS exception.
    let (code, message) = match error {
        rusqlite::Error::SqliteFailure(err, message) => (err, message),
        rusqlite::Error::SqlInputError { error, msg, .. } => (error, Some(msg)),
        rusqlite::Error::InvalidParameterCount(given, expected) => {
            return Error::from_reason(format!(
                "SQLite expected {expected} parameters, got {given}"
            ));
        }
        _ => return Error::from_reason("SQLite operation failed"),
    };
    let reason = match message.as_deref() {
        Some(message) if message.starts_with("no such module: fts5") => {
            "no such module: fts5".to_owned()
        }
        Some(message) if message.starts_with("no such tokenizer: trigram") => {
            "no such tokenizer: trigram".to_owned()
        }
        _ => code.to_string(),
    };
    let Ok(mut object) = env.create_error(Error::from_reason(reason.clone())) else {
        return Error::from_reason(reason);
    };
    if let Err(err) = object.set("errcode", code.extended_code) {
        return err;
    }
    if source_db && let Err(err) = object.set("sourceDb", true) {
        return err;
    }
    Error::from(object.to_unknown())
}

fn dual_db_error(env: &Env, error: DualDbError) -> Error {
    match error {
        DualDbError::Source(err) => sqlite_error_tagged(env, err, true),
        DualDbError::Target(err) => sqlite_error_tagged(env, err, false),
    }
}

#[napi(object)]
pub struct NativeSqliteOpenOptions {
    pub read_only: Option<bool>,
    pub timeout: Option<u32>,
}

// The rows borrow their statement, which borrows the connection. Dropping the
// cursor resets the statement and returns it to the cache in that order.
#[ouroboros::self_referencing]
struct Query {
    conn: Rc<Connection>,
    #[borrows(conn)]
    #[not_covariant]
    inner: ActiveRows<'this>,
}

#[ouroboros::self_referencing]
struct ActiveRows<'db> {
    stmt: CachedStatement<'db>,
    #[borrows(mut stmt)]
    #[not_covariant]
    rows: Rows<'this>,
}

impl Query {
    fn read<T>(&mut self, f: impl FnOnce(&mut Rows<'_>) -> T) -> T {
        self.with_inner_mut(|cursor| cursor.with_rows_mut(f))
    }
}

type Cursor = RefCell<Option<Query>>;

#[napi]
pub struct NativeSqliteDatabase {
    conn: Option<Rc<Connection>>,
    cursors: Vec<Weak<Cursor>>,
}

#[napi]
pub struct NativeSqliteCursor {
    query: Rc<Cursor>,
    read_bigints: bool,
}

fn open_connection(location: &str, read_only: bool, timeout: u32) -> rusqlite::Result<Connection> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let conn = Connection::open_with_flags(location, flags)?;
    conn.busy_timeout(Duration::from_millis(timeout.into()))?;
    // Match DatabaseSync defaults for constraints and quoted SQL identifiers.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
    conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
    crate::search::register(&conn)?;
    Ok(conn)
}

fn parse_params(params: &Array<'_>) -> Result<Vec<SqlValue>> {
    let len = params.len();
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let Some(param) = params.get::<JsSqlParam>(i)? else {
            return Err(Error::new(
                Status::InvalidArg,
                "Provided value cannot be bound to SQLite parameter",
            ));
        };
        let value = match param {
            Either6::A(Null) => SqlValue::Null,
            // DatabaseSync binds JS Numbers as REAL. SQLite applies affinity
            // when inserting into typed columns. Only BigInt binds as INTEGER.
            Either6::B(n) => SqlValue::Real(n),
            Either6::C(bi) => {
                let (v, lossless) = bi.get_i64();
                if !lossless {
                    return Err(Error::new(
                        Status::InvalidArg,
                        "BigInt value is out of 64-bit signed integer range",
                    ));
                }
                SqlValue::Integer(v)
            }
            Either6::D(s) => SqlValue::Text(s),
            Either6::E(buf) => SqlValue::Blob(buf.as_ref().to_vec()),
            Either6::F(bytes) => SqlValue::Blob(bytes.as_ref().to_vec()),
        };
        out.push(value);
    }
    Ok(out)
}

fn bind_params(stmt: &mut Statement<'_>, params: &[SqlValue]) -> rusqlite::Result<()> {
    stmt.clear_bindings();
    for (idx, value) in params.iter().enumerate() {
        stmt.raw_bind_parameter(idx + 1, value)?;
    }
    Ok(())
}

fn prepare_bound<'a>(
    conn: &'a Connection,
    sql: &str,
    params: &[SqlValue],
) -> rusqlite::Result<CachedStatement<'a>> {
    let mut stmt = conn.prepare_cached(sql)?;
    bind_params(&mut stmt, params)?;
    Ok(stmt)
}

fn check_safe_i64(value: i64) -> Result<f64> {
    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&value) {
        Ok(value as f64)
    } else {
        Err(Error::new(
            Status::InvalidArg,
            "SQLite integer value exceeds JavaScript safe integer range; enable setReadBigInts(true)",
        ))
    }
}

fn write_value_ref(
    env: &Env,
    obj: &mut Object<'_>,
    name: &str,
    value: ValueRef<'_>,
    read_bigints: bool,
) -> Result<()> {
    match value {
        ValueRef::Null => obj.set(name, Null),
        ValueRef::Integer(v) => {
            if read_bigints {
                obj.set(name, i64n(v))
            } else {
                obj.set(name, check_safe_i64(v)?)
            }
        }
        ValueRef::Real(v) => obj.set(name, v),
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(s) => obj.set(name, s),
            Err(_) => obj.set(name, String::from_utf8_lossy(bytes).into_owned()),
        },
        ValueRef::Blob(bytes) => {
            let view = Uint8ArraySlice::copy_from(env, bytes)?;
            obj.set(name, view)
        }
    }
}

fn read_row<'env>(
    env: &'env Env,
    row: &Row<'_>,
    read_bigints: bool,
) -> Result<(Object<'env>, usize)> {
    let mut obj = Object::new(env)?;
    // SQLite rows have no prototype, including when a mirrored schema has
    // columns named "constructor" or "__proto__".
    obj.set("__proto__", Null)?;
    let mut bytes = 0;
    for (idx, col) in row.as_ref().column_names().enumerate() {
        let value = row.get_ref(idx).map_err(|err| sqlite_error(env, err))?;
        bytes += match value {
            ValueRef::Blob(data) | ValueRef::Text(data) => data.len(),
            _ => 8,
        };
        write_value_ref(env, &mut obj, col, value, read_bigints)?;
    }
    Ok((obj, bytes))
}

fn drain(stmt: &mut Statement<'_>) -> rusqlite::Result<()> {
    let mut rows = stmt.raw_query();
    while rows.next()?.is_some() {}
    Ok(())
}

fn exec_batch(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    // execute_batch steps each statement only once. Some pragmas, notably
    // incremental_vacuum, perform work on every subsequent step.
    let mut batch = Batch::new(conn, sql);
    while let Some(mut stmt) = batch.next()? {
        drain(&mut stmt)?;
    }
    Ok(())
}

fn run(conn: &Connection, sql: &str, params: &[SqlValue]) -> rusqlite::Result<(u64, i64)> {
    let mut stmt = prepare_bound(conn, sql, params)?;
    drain(&mut stmt)?;
    Ok((conn.changes(), conn.last_insert_rowid()))
}

impl NativeSqliteDatabase {
    fn connection(&self) -> Result<&Rc<Connection>> {
        self.conn
            .as_ref()
            .ok_or_else(|| Error::from_reason("SQLite database is closed"))
    }

    fn cursor(
        &mut self,
        sql: &str,
        params: &[SqlValue],
        read_bigints: bool,
    ) -> rusqlite::Result<NativeSqliteCursor> {
        let conn = self.conn.as_ref().ok_or(rusqlite::Error::InvalidQuery)?;
        let query = Query::try_new(Rc::clone(conn), |db| {
            let stmt = prepare_bound(db, sql, params)?;
            Ok::<_, rusqlite::Error>(ActiveRows::new(stmt, |stmt| stmt.raw_query()))
        })?;
        let query = Rc::new(RefCell::new(Some(query)));
        self.cursors.retain(|cursor| cursor.strong_count() != 0);
        self.cursors.push(Rc::downgrade(&query));
        Ok(NativeSqliteCursor {
            query,
            read_bigints,
        })
    }

    fn shutdown(&mut self) -> rusqlite::Result<()> {
        for cursor in self.cursors.drain(..).filter_map(|cursor| cursor.upgrade()) {
            cursor.borrow_mut().take();
        }
        if let Some(conn) = self.conn.take() {
            let conn = Rc::try_unwrap(conn).map_err(|_| rusqlite::Error::InvalidQuery)?;
            conn.close().map_err(|(_, err)| err)?;
        }
        Ok(())
    }
}

fn encode_thread_result_to_js<'env>(
    env: &'env Env,
    result: EncodedThreadResult,
) -> Result<Object<'env>> {
    let mut out = Object::new(env)?;
    out.set("agentId", result.agent_id)?;
    out.set("acpSessionId", result.acp_session_id)?;
    out.set("sessionJson", result.session_json)?;

    // Copy chunks into V8-managed Uint8Arrays so worker_threads / structuredClone can transfer
    // them with zero copy (external ArrayBuffers backed by Rust allocators are not detachable).
    let mut chunks = env.create_array(0)?;
    for chunk in &result.entry_chunks {
        let view = Uint8ArraySlice::copy_from(env, chunk)?;
        chunks.insert(view)?;
    }
    out.set("entryChunks", chunks)?;
    out.set("entryCount", check_safe_i64(result.entry_count)?)?;
    out.set("totalBytes", check_safe_i64(result.total_bytes)?)?;

    let mut set_aside = env.create_array(0)?;
    for item in result.set_aside {
        let mut row = Object::new(env)?;
        row.set("pos", check_safe_i64(item.pos)?)?;
        row.set("json", item.json)?;
        set_aside.insert(row)?;
    }
    out.set("setAside", set_aside)?;

    match result.window_from {
        Some(from) => out.set("windowFrom", check_safe_i64(from)?)?,
        None => out.set("windowFrom", Null)?,
    }

    let mut window_left = env.create_array(0)?;
    for (entry_id, pos) in result.window_left {
        let mut pair = env.create_array(0)?;
        pair.insert(entry_id)?;
        pair.insert(check_safe_i64(pos)?)?;
        window_left.insert(pair)?;
    }
    out.set("windowLeft", window_left)?;

    match result.failed_pos {
        Some(pos) => out.set("failedPos", check_safe_i64(pos)?)?,
        None => out.set("failedPos", Null)?,
    }
    let mut failed_set_aside = env.create_array(0)?;
    for pos in result.failed_set_aside_positions {
        failed_set_aside.insert(check_safe_i64(pos)?)?;
    }
    out.set("failedSetAsidePositions", failed_set_aside)?;
    let mut warnings = env.create_array(0)?;
    for warning in result.warnings {
        warnings.insert(warning)?;
    }
    out.set("warnings", warnings)?;
    Ok(out)
}

#[napi]
impl NativeSqliteDatabase {
    #[napi(constructor)]
    pub fn new(
        env: &Env,
        location: String,
        options: Option<NativeSqliteOpenOptions>,
    ) -> Result<Self> {
        let read_only = options.as_ref().and_then(|o| o.read_only).unwrap_or(false);
        let timeout = options.and_then(|o| o.timeout).unwrap_or_default();
        if timeout > i32::MAX as u32 {
            return Err(Error::from_reason("Invalid SQLite busy timeout"));
        }
        let conn =
            open_connection(&location, read_only, timeout).map_err(|err| sqlite_error(env, err))?;
        Ok(Self {
            conn: Some(Rc::new(conn)),
            cursors: Vec::new(),
        })
    }

    #[napi]
    pub fn exec(&self, env: &Env, sql: String) -> Result<()> {
        exec_batch(self.connection()?, &sql).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn prepare_sql(&self, env: &Env, sql: String) -> Result<()> {
        self.connection()?
            .prepare_cached(&sql)
            .map_err(|err| sqlite_error(env, err))?;
        Ok(())
    }

    #[napi]
    pub fn get<'env>(
        &self,
        env: &'env Env,
        sql: String,
        params: Array<'env>,
        read_bigints: bool,
    ) -> Result<Either<Object<'env>, Undefined>> {
        let mut stmt = prepare_bound(self.connection()?, &sql, &parse_params(&params)?)
            .map_err(|err| sqlite_error(env, err))?;
        let mut rows = stmt.raw_query();
        match rows.next().map_err(|err| sqlite_error(env, err))? {
            Some(row) => Ok(Either::A(read_row(env, row, read_bigints)?.0)),
            None => Ok(Either::B(())),
        }
    }

    #[napi]
    pub fn all<'env>(
        &self,
        env: &'env Env,
        sql: String,
        params: Array<'env>,
        read_bigints: bool,
    ) -> Result<Array<'env>> {
        let mut stmt = prepare_bound(self.connection()?, &sql, &parse_params(&params)?)
            .map_err(|err| sqlite_error(env, err))?;
        let mut rows = stmt.raw_query();
        let mut out = env.create_array(0)?;
        while let Some(row) = rows.next().map_err(|err| sqlite_error(env, err))? {
            out.insert(read_row(env, row, read_bigints)?.0)?;
        }
        Ok(out)
    }

    #[napi]
    pub fn run<'env>(
        &self,
        env: &'env Env,
        sql: String,
        params: Array<'env>,
        read_bigints: bool,
    ) -> Result<Object<'env>> {
        let (changes, last_id) = run(self.connection()?, &sql, &parse_params(&params)?)
            .map_err(|err| sqlite_error(env, err))?;
        let changes = i64::try_from(changes)
            .map_err(|_| Error::from_reason("SQLite change count overflow"))?;
        let mut out = Object::new(env)?;
        if read_bigints {
            out.set("changes", i64n(changes))?;
            out.set("lastInsertRowid", i64n(last_id))?;
        } else {
            out.set("changes", check_safe_i64(changes)?)?;
            // Match DatabaseSync.run(): an already committed INSERT must not
            // appear to have failed simply because the caller reads Numbers.
            out.set("lastInsertRowid", last_id as f64)?;
        }
        Ok(out)
    }

    #[napi]
    pub fn open_cursor(
        &mut self,
        env: &Env,
        sql: String,
        params: Array<'_>,
        read_bigints: bool,
    ) -> Result<NativeSqliteCursor> {
        self.connection()?;
        self.cursor(&sql, &parse_params(&params)?, read_bigints)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn close(&mut self, env: &Env) -> Result<()> {
        self.shutdown().map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_find(
        &self,
        env: &Env,
        words: Vec<String>,
        has_fts: bool,
    ) -> Result<Vec<SearchCandidate>> {
        crate::search::find(self.connection()?, &words, has_fts)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_find_in(
        &self,
        env: &Env,
        session_id: String,
        words: Vec<String>,
        limit: i32,
        max_spans: u32,
        positions: Option<String>,
    ) -> Result<SearchFindInResult> {
        crate::search::find_in(
            self.connection()?,
            &session_id,
            &words,
            limit,
            max_spans,
            positions.as_deref(),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_snippets(
        &self,
        env: &Env,
        word: String,
        picks: Vec<SearchSnippetPick>,
        ascii_simple_lower: Option<bool>,
    ) -> Result<Vec<SearchSnippetRow>> {
        crate::search::snippets(
            self.connection()?,
            &word,
            &picks,
            ascii_simple_lower.unwrap_or(true),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn search_apply(
        &self,
        env: &Env,
        session_id: String,
        upserts: Vec<SearchUpsertInput>,
        removed: Vec<i64>,
        cut: Option<i64>,
        mark_mode: u32,
        mark_from: Option<i64>,
        mark_to: i64,
        ascii_simple_lower: Option<bool>,
    ) -> Result<()> {
        crate::search::apply(
            self.connection()?,
            &session_id,
            &upserts,
            &removed,
            cut,
            mark_mode,
            mark_from,
            mark_to,
            ascii_simple_lower.unwrap_or(true),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_replace(
        &self,
        env: &Env,
        session_id: String,
        upserts: Vec<SearchUpsertInput>,
        updated_at: i64,
        ascii_simple_lower: Option<bool>,
    ) -> Result<i64> {
        crate::search::replace(
            self.connection()?,
            &session_id,
            &upserts,
            updated_at,
            ascii_simple_lower.unwrap_or(true),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_add(
        &self,
        env: &Env,
        session_id: String,
        upserts: Vec<SearchUpsertInput>,
        ascii_simple_lower: Option<bool>,
    ) -> Result<()> {
        crate::search::add(
            self.connection()?,
            &session_id,
            &upserts,
            ascii_simple_lower.unwrap_or(true),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_remove(&self, env: &Env, session_ids: Vec<String>) -> Result<i64> {
        crate::search::remove(self.connection()?, &session_ids)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_marks(&self, env: &Env) -> Result<Vec<SearchMarkRow>> {
        crate::search::marks(self.connection()?).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_mark(&self, env: &Env, session_id: String) -> Result<Option<i64>> {
        crate::search::mark(self.connection()?, &session_id).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_set_mark(&self, env: &Env, session_id: String, updated_at: i64) -> Result<()> {
        crate::search::set_mark(self.connection()?, &session_id, updated_at)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_clear(&self, env: &Env, session_id: String) -> Result<()> {
        crate::search::clear(self.connection()?, &session_id).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_build(&self, env: &Env) -> Result<Option<SearchBuildProgress>> {
        crate::search::build(self.connection()?).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_set_build(&self, env: &Env, progress: Option<SearchBuildProgress>) -> Result<()> {
        crate::search::set_build(self.connection()?, progress.as_ref())
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_pragmas(&self, env: &Env) -> Result<SearchPragmas> {
        crate::search::pragmas(self.connection()?).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn search_index_thread_window(
        &self,
        env: &Env,
        threads_db: &NativeSqliteDatabase,
        session_id: String,
        from: i64,
        to: i64,
        ascii_simple_lower: Option<bool>,
    ) -> Result<u32> {
        crate::search::index_thread_window(
            self.connection()?,
            threads_db.connection()?,
            &session_id,
            from,
            to,
            ascii_simple_lower.unwrap_or(true),
        )
        .map_err(|err| dual_db_error(env, err))
    }

    #[napi]
    pub fn search_reconcile_plan(
        &self,
        env: &Env,
        threads_db: &NativeSqliteDatabase,
        excluded_session_ids: Vec<String>,
        deferred_marks: Vec<SearchDeferredMark>,
    ) -> Result<SearchReconcilePlan> {
        crate::search::reconcile_plan(
            self.connection()?,
            threads_db.connection()?,
            &excluded_session_ids,
            &deferred_marks,
        )
        .map_err(|err| dual_db_error(env, err))
    }

    #[napi]
    pub fn thread_mentions(&self, env: &Env, session_id: String, text: String) -> Result<bool> {
        crate::thread_query::thread_mentions(self.connection()?, &session_id, &text)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_outputs(
        &self,
        env: &Env,
        session_id: String,
        account_id: Option<String>,
        cached_updated_at: Option<i64>,
    ) -> Result<Option<NativeThreadOutputs>> {
        crate::thread_query::thread_outputs(
            self.connection()?,
            &session_id,
            account_id.as_deref(),
            cached_updated_at,
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_usages(
        &self,
        env: &Env,
        session_ids: Vec<String>,
    ) -> Result<Vec<NativeThreadUsageRow>> {
        crate::thread_query::thread_usages(self.connection()?, &session_ids)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_outline(
        &self,
        env: &Env,
        session_id: String,
        max_chars: u32,
    ) -> Result<Option<NativeThreadOutline>> {
        crate::thread_query::thread_outline(self.connection()?, &session_id, max_chars)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_latest_turn_reply(
        &self,
        env: &Env,
        session_id: String,
    ) -> Result<Option<NativeLatestTurnReply>> {
        crate::thread_query::thread_latest_turn_reply(self.connection()?, &session_id)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_title_entries(
        &self,
        env: &Env,
        session_id: String,
        max_recent_turns: u32,
    ) -> Result<Option<NativeThreadEntriesRead>> {
        crate::thread_query::thread_title_entries(self.connection()?, &session_id, max_recent_turns)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_read_by_kind(
        &self,
        env: &Env,
        session_id: String,
        kind: String,
    ) -> Result<Option<NativeThreadEntriesRead>> {
        crate::thread_query::thread_read_by_kind(self.connection()?, &session_id, &kind)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_history(
        &self,
        env: &Env,
        session_id: String,
        before: Option<i64>,
        limit: i64,
        cut_at: Option<String>,
    ) -> Result<Option<NativeThreadHistory>> {
        crate::thread_query::thread_history(
            self.connection()?,
            &session_id,
            before,
            limit,
            cut_at.as_deref(),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn thread_read_page(
        &self,
        env: &Env,
        session_id: String,
        before: Option<i64>,
        reach: Option<i64>,
        page_entries: u32,
        page_limit: u32,
        inline_images: bool,
    ) -> Result<Option<NativeThreadPageRead>> {
        crate::thread_query::thread_read_page(
            self.connection()?,
            &session_id,
            before,
            reach,
            page_entries,
            page_limit,
            inline_images,
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn thread_read_page_window(
        &self,
        env: &Env,
        session_id: String,
        before: i64,
        from: Option<i64>,
        entry_id: Option<String>,
        align_turn: bool,
        page_entries: u32,
        page_limit: u32,
        inline_images: bool,
    ) -> Result<Option<NativeThreadPageWindowRead>> {
        crate::thread_query::thread_read_page_window(
            self.connection()?,
            &session_id,
            before,
            from,
            entry_id.as_deref(),
            align_turn,
            page_entries,
            page_limit,
            inline_images,
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_read_tail(
        &self,
        env: &Env,
        session_id: String,
        from: i64,
        inline_images: bool,
    ) -> Result<Option<NativeThreadPageRead>> {
        crate::thread_query::thread_read_tail(self.connection()?, &session_id, from, inline_images)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_read_load(
        &self,
        env: &Env,
        session_id: String,
    ) -> Result<Option<NativeThreadLoadRead>> {
        crate::thread_query::thread_read_load(self.connection()?, &session_id)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_explain_query_plan(
        &self,
        env: &Env,
        name: String,
    ) -> Result<Option<Vec<String>>> {
        crate::thread_query::thread_explain_query_plan(self.connection()?, &name)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_read_entry(
        &self,
        env: &Env,
        session_id: String,
        entry_id: String,
        inline_images: bool,
    ) -> Result<Option<NativeThreadEntryRead>> {
        crate::thread_query::thread_read_entry(
            self.connection()?,
            &session_id,
            &entry_id,
            inline_images,
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_encode_load<'env>(
        &self,
        env: &'env Env,
        session_id: String,
        chunk_target_bytes: u32,
    ) -> Result<Either<Object<'env>, Null>> {
        let Some(encoded) = crate::thread_query::thread_encode_load(
            self.connection()?,
            &session_id,
            chunk_target_bytes,
        )
        .map_err(|err| sqlite_error(env, err))?
        else {
            return Ok(Either::B(Null));
        };
        Ok(Either::A(encode_thread_result_to_js(env, encoded)?))
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn thread_encode_window<'env>(
        &self,
        env: &'env Env,
        session_id: String,
        linkless: bool,
        links_before: i64,
        page_limit: u32,
        window_turns: u32,
        chunk_target_bytes: u32,
    ) -> Result<Either<Object<'env>, Null>> {
        let Some(encoded) = crate::thread_query::thread_encode_window(
            self.connection()?,
            &session_id,
            linkless,
            links_before,
            page_limit,
            window_turns,
            chunk_target_bytes,
        )
        .map_err(|err| sqlite_error(env, err))?
        else {
            return Ok(Either::B(Null));
        };
        Ok(Either::A(encode_thread_result_to_js(env, encoded)?))
    }

    #[napi]
    pub fn thread_messages_in(
        &self,
        env: &Env,
        session_id: String,
        from: i64,
        to: i64,
    ) -> Result<Vec<NativeIndexedMessage>> {
        crate::thread_query::thread_messages_in(self.connection()?, &session_id, from, to)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn thread_messages_in_matching(
        &self,
        env: &Env,
        session_id: String,
        from: i64,
        to: i64,
        words: Vec<String>,
        max_spans: u32,
        ascii_simple_lower: Option<bool>,
    ) -> Result<Vec<SearchSessionMatch>> {
        crate::thread_query::thread_messages_in_matching(
            self.connection()?,
            &session_id,
            from,
            to,
            &words,
            max_spans,
            ascii_simple_lower.unwrap_or(true),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn thread_find_in(
        &self,
        env: &Env,
        session_id: String,
        words: Vec<String>,
        limit: i32,
        max_spans: u32,
        ascii_simple_lower: Option<bool>,
        messages_only: Option<bool>,
    ) -> Result<SearchFindInResult> {
        crate::thread_query::thread_find_in(
            self.connection()?,
            &session_id,
            &words,
            limit,
            max_spans,
            ascii_simple_lower.unwrap_or(true),
            messages_only.unwrap_or(false),
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_marks(&self, env: &Env) -> Result<Vec<NativeThreadMark>> {
        crate::thread_query::thread_marks(self.connection()?).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_state(&self, env: &Env, session_id: String) -> Result<Option<NativeThreadState>> {
        crate::thread_query::thread_state(self.connection()?, &session_id)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_count(&self, env: &Env) -> Result<i64> {
        crate::thread_query::thread_count(self.connection()?).map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_configure_storage(&self, env: &Env, blobs_dir: Option<String>) -> Result<()> {
        crate::thread_storage::configure(self.connection()?, blobs_dir)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_write_entries(
        &self,
        env: &Env,
        session_id: String,
        mut entries: Vec<NativeThreadEntryWrite>,
    ) -> Result<()> {
        let conn = self.connection()?;
        for entry in &mut entries {
            if entry.compress
                && let Some(encoded) = crate::entry_codec::compress_entry(&entry.json)?
            {
                entry.json = encoded;
            }
        }
        crate::thread_write::write_entries(conn, &session_id, &entries)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_remove(&self, env: &Env, session_ids: Vec<String>) -> Result<()> {
        crate::thread_query::thread_remove(self.connection()?, &session_ids)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_set_outline_titles(
        &self,
        env: &Env,
        session_id: String,
        titles: Vec<NativeOutlineTitleInput>,
    ) -> Result<bool> {
        crate::thread_query::thread_set_outline_titles(self.connection()?, &session_id, &titles)
            .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_next_session_ids(
        &self,
        env: &Env,
        after_session_id: Option<String>,
        limit: i64,
    ) -> Result<Vec<String>> {
        crate::thread_query::thread_next_session_ids(
            self.connection()?,
            after_session_id.as_deref(),
            limit,
        )
        .map_err(|err| sqlite_error(env, err))
    }

    #[napi]
    pub fn thread_backfill_ktgz_batch(
        &self,
        env: &Env,
        session_id: String,
        kind: String,
        after_pos: i64,
        limit: u32,
        min_chars: u32,
    ) -> Result<NativeKtgzBackfillBatch> {
        crate::thread_query::thread_backfill_ktgz_batch(
            self.connection()?,
            &session_id,
            &kind,
            after_pos,
            limit,
            min_chars,
        )
        .map_err(|err| match err {
            BackfillError::Sqlite(sql_err) => sqlite_error(env, sql_err),
            BackfillError::Encode(napi_err) => napi_err,
        })
    }
}

#[napi]
impl NativeSqliteCursor {
    #[napi]
    pub fn next_batch<'env>(
        &self,
        env: &'env Env,
        max_rows: u32,
        max_bytes: u32,
    ) -> Result<Object<'env>> {
        let max_rows = (max_rows as usize).clamp(1, MAX_BATCH_ROWS);
        let max_bytes = (max_bytes as usize).clamp(1, MAX_BATCH_BYTES);
        let mut out = Object::new(env)?;
        let mut batch = env.create_array(0)?;
        // Taking ownership also resets the cursor on EOF or conversion failure.
        let mut done = true;
        if let Some(mut query) = self.query.take() {
            done = query.read(|rows| -> Result<bool> {
                let mut bytes = 0;
                for _ in 0..max_rows {
                    let Some(row) = rows.next().map_err(|err| sqlite_error(env, err))? else {
                        return Ok(true);
                    };
                    let (object, size) = read_row(env, row, self.read_bigints)?;
                    batch.insert(object)?;
                    bytes += size;
                    if bytes >= max_bytes {
                        break;
                    }
                }
                Ok(false)
            })?;
            if !done {
                self.query.replace(Some(query));
            }
        }
        out.set("rows", batch)?;
        out.set("done", done)?;
        Ok(out)
    }

    #[napi]
    pub fn close(&self) {
        self.query.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_db_path(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "kettu-sqlite-{name}-{}-{nanos}.db",
            std::process::id()
        ))
    }

    #[test]
    fn batch_finishes_vacuum_before_running_the_next_statement() {
        let conn = Connection::open_in_memory().unwrap();
        exec_batch(
            &conn,
            "PRAGMA auto_vacuum = INCREMENTAL;
             CREATE TABLE data(payload BLOB);
             INSERT INTO data VALUES(zeroblob(262144));
             DELETE FROM data;",
        )
        .unwrap();
        let free_pages = || {
            conn.query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        let before = free_pages();
        assert!(before > 4);
        exec_batch(
            &conn,
            "PRAGMA incremental_vacuum(4); PRAGMA incremental_vacuum(1);",
        )
        .unwrap();
        assert_eq!(free_pages(), before - 5);
    }

    #[test]
    fn supports_strict_types_transactions_wal_readonly_and_fts5_trigram() {
        let path = unique_db_path("features");
        let path_str = path.to_string_lossy();
        let conn = open_connection(&path_str, false, 0).expect("open rw");
        conn.execute_batch("PRAGMA journal_mode = WAL;
             CREATE TABLE items(id INTEGER PRIMARY KEY, big INTEGER NOT NULL, note TEXT, payload BLOB NOT NULL) STRICT;
             CREATE VIRTUAL TABLE items_fts USING fts5(note, tokenize = 'trigram');").expect("schema");
        let big = 1_750_000_000_123_456_789_i64;
        let blob = vec![0_u8, 1, 2, 255];
        let params = [
            SqlValue::Integer(1),
            SqlValue::Integer(big),
            SqlValue::Text("alpha needle beta".to_owned()),
            SqlValue::Blob(blob.clone()),
        ];
        let sql = "INSERT INTO items VALUES (?, ?, ?, ?)";
        assert_eq!(run(&conn, sql, &params).unwrap(), (1, 1));
        let err = run(&conn, sql, &params).unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
        conn.execute_batch(
            "BEGIN; INSERT INTO items SELECT 2, big, note, payload FROM items; ROLLBACK",
        )
        .unwrap();
        let row = conn
            .query_row("SELECT count(*), big, payload FROM items", [], |row| {
                Ok((
                    row.get::<_, i32>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })
            .unwrap();
        assert_eq!(row, (1, big, blob));
        conn.execute_batch("INSERT INTO items_fts SELECT note FROM items")
            .unwrap();
        let hits: i32 = conn
            .query_row(
                "SELECT kettu_match_count(note, ?, ?) FROM items_fts WHERE items_fts MATCH ?",
                rusqlite::params![r#"["needle"]"#, 10, "\"needle\""],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
        conn.close().unwrap();

        let ro = open_connection(&path_str, true, 0).unwrap();
        assert_eq!(
            ro.query_row("SELECT id FROM items", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            ro.execute_batch("DELETE FROM items")
                .unwrap_err()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::ReadOnly)
        );
        ro.close().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            open_connection(&path_str, true, 0)
                .unwrap_err()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::CannotOpen)
        );
        for suffix in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{path_str}{suffix}"));
        }
    }

    #[test]
    fn cursors_allow_interleaved_queries_early_close_and_database_shutdown() {
        let conn = open_connection(":memory:", false, 0).unwrap();
        conn.execute_batch("CREATE TABLE items(id INTEGER); INSERT INTO items VALUES(1), (2), (3)")
            .unwrap();
        let mut db = NativeSqliteDatabase {
            conn: Some(Rc::new(conn)),
            cursors: Vec::new(),
        };
        let sql = "SELECT id FROM items ORDER BY id";
        let next = |cursor: &NativeSqliteCursor| {
            cursor
                .query
                .borrow_mut()
                .as_mut()
                .unwrap()
                .read(|rows| rows.next().unwrap().unwrap().get::<_, i32>(0).unwrap())
        };
        let a = db.cursor(sql, &[], false).unwrap();
        assert_eq!(next(&a), 1);
        let b = db.cursor(sql, &[], false).unwrap();
        assert_eq!(next(&a), 2);
        assert_eq!(next(&b), 1);
        assert_eq!(
            db.connection()
                .unwrap()
                .query_row("SELECT count(*) FROM items", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            3
        );
        a.close();
        assert_eq!(next(&b), 2);
        drop(b);
        db.connection()
            .unwrap()
            .execute_batch("DROP TABLE items")
            .unwrap();
        let live = db
            .cursor("SELECT ?", &[SqlValue::Integer(17)], false)
            .unwrap();
        assert_eq!(next(&live), 17);
        db.shutdown().unwrap();
        assert!(live.query.borrow().is_none());
        assert!(db.connection().is_err());
    }

    #[test]
    fn strict_integer_columns_apply_affinity_to_number_parameters() {
        let conn = open_connection(":memory:", false, 0).unwrap();
        conn.execute_batch("CREATE TABLE ints(n INTEGER NOT NULL) STRICT")
            .unwrap();
        let sql = "INSERT INTO ints VALUES(?)";
        for n in [0.0, -0.0, 42.0, MAX_SAFE_INT as f64] {
            assert_eq!(run(&conn, sql, &[SqlValue::Real(n)]).unwrap().0, 1);
        }
        for n in [1.5, f64::NAN] {
            assert_eq!(
                run(&conn, sql, &[SqlValue::Real(n)])
                    .unwrap_err()
                    .sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation)
            );
        }
        assert_eq!(
            conn.query_row("SELECT max(n) FROM ints", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            MAX_SAFE_INT
        );
    }
}
