// The search index: the text of finished user messages and agent replies, kept in a file of its
// own beside the thread database. It is derived data: the file can be deleted and built again.
// SQLite access is synchronous, so this runs in the thread workers, never on the host's event loop.

import { mkdirSync, rmSync } from 'node:fs'
import path from 'node:path'
import { MAX_MATCH_SPANS } from '@shared/search-fold'
import {
  openNativeSqlite,
  type NativeSqliteDatabaseHandle,
  type SqliteDatabase,
  type SqliteRow,
} from '../native-sqlite'
import { foldWal, foldWalToClose } from '../wal'
import type { IndexedMessage } from './messages'
import { ASCII_SIMPLE_LOWER } from './native-search'

/** Index schema and storage format version; upgrades use a new file name for safe rebuilds. */
export const INDEX_FORMAT = 5
export const INDEX_FILE = `search-${INDEX_FORMAT}.db`

const asWalDb = (db: SqliteDatabase): Parameters<typeof foldWal>[0] =>
  db as unknown as Parameters<typeof foldWal>[0]

// Cap per-connection page cache at 16 MB and spill temporary tables to disk.
const SEARCH_DB_CACHE_PRAGMAS = 'PRAGMA cache_size = -16000; PRAGMA temp_store = FILE;'
// SQLite PRAGMA auto_vacuum value for INCREMENTAL.
const AUTO_VACUUM_INCREMENTAL = 2
// Maximum freed pages moved per incremental vacuum slice to avoid blocking the writer worker.
const INCREMENTAL_VACUUM_PAGES = 200

const SQLITE_CORRUPT = 11
const SQLITE_NOTADB = 26
const SQLITE_CANTOPEN = 14

export interface NativeSearchUpsertInput {
  pos: number
  entryId: string
  role: 'user' | 'agent'
  isGlobal: boolean
  text: string
  folded?: string
}

export interface NativeSearchSnippetRow {
  sessionId: string
  pos: number
  entryId: string
  role: string
  snippet: string
}

export interface NativeSearchFindInResult {
  matches: {
    pos: number
    entryId: string
    role: string
    occurrences: number
  }[]
  capped: boolean
}

export interface NativeSearchMarkRow {
  sessionId: string
  updatedAt: number
}

export interface NativeSearchPragmas {
  autoVacuum: number
  cacheSize: number
  tempStore: number
  pageCount: number
  freelistCount: number
}

export interface NativeSearchDeferredMark {
  sessionId: string
  baseMark: number | null
}

export interface NativeSearchReconcilePlan {
  staleSessionIds: string[]
  removedSessions: string[]
  deletedRows: number
}

export interface NativeSearchSqliteHandle extends NativeSqliteDatabaseHandle {
  searchFind(words: readonly string[], hasFts: boolean): Candidate[]
  searchFindIn(
    sessionId: string,
    words: readonly string[],
    limit: number,
    maxSpans: number,
    positions?: string,
  ): NativeSearchFindInResult
  searchSnippets(
    word: string,
    picks: readonly SnippetPick[],
    asciiSimpleLower?: boolean,
  ): NativeSearchSnippetRow[]
  searchApply(
    sessionId: string,
    upserts: readonly NativeSearchUpsertInput[],
    removed: readonly number[],
    cut: number | null,
    markMode: number,
    markFrom: number | null,
    markTo: number,
    asciiSimpleLower?: boolean,
  ): void
  searchReplace(
    sessionId: string,
    upserts: readonly NativeSearchUpsertInput[],
    updatedAt: number,
    asciiSimpleLower?: boolean,
  ): number
  searchAdd(
    sessionId: string,
    upserts: readonly NativeSearchUpsertInput[],
    asciiSimpleLower?: boolean,
  ): void
  searchRemove(sessionIds: readonly string[]): number
  searchMarks(): NativeSearchMarkRow[]
  searchMark(sessionId: string): number | null
  searchSetMark(sessionId: string, updatedAt: number): void
  searchClear(sessionId: string): void
  searchBuild(): BuildProgress | null
  searchSetBuild(progress: BuildProgress | null): void
  searchPragmas(): NativeSearchPragmas
  searchIndexThreadWindow(
    threadsDb: NativeSqliteDatabaseHandle,
    sessionId: string,
    from: number,
    to: number,
    asciiSimpleLower?: boolean,
  ): number
  searchReconcilePlan(
    threadsDb: NativeSqliteDatabaseHandle,
    excludedSessionIds: readonly string[],
    deferredMarks: readonly NativeSearchDeferredMark[],
  ): NativeSearchReconcilePlan
}

const REQUIRED_SEARCH_METHODS = [
  'searchFind',
  'searchFindIn',
  'searchSnippets',
  'searchApply',
  'searchReplace',
  'searchAdd',
  'searchRemove',
  'searchMarks',
  'searchMark',
  'searchSetMark',
  'searchClear',
  'searchBuild',
  'searchSetBuild',
  'searchPragmas',
  'searchIndexThreadWindow',
  'searchReconcilePlan',
] as const

export function assertNativeSearchHandle(
  handle: unknown,
): asserts handle is NativeSearchSqliteHandle {
  for (const method of REQUIRED_SEARCH_METHODS) {
    if (
      typeof handle !== 'object' ||
      handle === null ||
      typeof Reflect.get(handle, method) !== 'function'
    ) {
      throw new Error(`The native host kernel SQLite handle does not expose ${method}`)
    }
  }
}

function toNativeUpserts(messages: readonly IndexedMessage[]): NativeSearchUpsertInput[] {
  const out: NativeSearchUpsertInput[] = new Array(messages.length)
  for (let i = 0; i < messages.length; i++) {
    const { pos, entryId, role, text, global } = messages[i]!
    out[i] = { pos, entryId, role, isGlobal: global !== false, text }
  }
  return out
}

// `source` holds when each session's thread last changed as the index last saw it: the index of
// a session is current when that matches the thread database's own mark. `global` is 1 for
// user/agent messages and conversational cards indexed in FTS5, and 0 for in-session-only tool
// steps and thoughts scanned by `findIn` (which only reads `folded`, so `text` stays empty).
const TABLES = `
  CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
  CREATE TABLE source (session_id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL) STRICT, WITHOUT ROWID;
  CREATE TABLE message (
    id         INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL,
    pos        INTEGER NOT NULL,
    entry_id   TEXT NOT NULL,
    role       TEXT NOT NULL,
    global     INTEGER NOT NULL,
    text       TEXT NOT NULL,
    folded     TEXT NOT NULL
  ) STRICT;
  CREATE UNIQUE INDEX message_by_pos ON message (session_id, pos);
`

// The trigram index over globally searchable rows, kept by the triggers as entries come and go.
const FTS = `
  CREATE VIRTUAL TABLE message_fts USING fts5(
    folded, content = 'message', content_rowid = 'id', tokenize = 'trigram');
  CREATE TRIGGER message_ai AFTER INSERT ON message WHEN new.global = 1 BEGIN
    INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
  END;
  CREATE TRIGGER message_ad AFTER DELETE ON message WHEN old.global = 1 BEGIN
    INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
  END;
  CREATE TRIGGER message_au_del BEFORE UPDATE ON message WHEN old.global = 1 BEGIN
    INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
  END;
  CREATE TRIGGER message_au_ins AFTER UPDATE ON message WHEN new.global = 1 BEGIN
    INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
  END;
`

export type IndexLog = (level: 'info' | 'warn' | 'error', message: string) => void

/** A session with messages that hold every word of a search, and its latest such message. */
export interface Candidate {
  sessionId: string
  pos: number
  /** How many of its messages hold every word. */
  matches: number
  /** When its thread last changed, which orders candidates. */
  updatedAt: number
}

export interface SnippetPick {
  sessionId: string
  pos: number
}

export interface Snippet extends SnippetPick {
  entryId: string
  role: 'user' | 'agent'
  snippet: string
}

/** A message of one session that holds every word of a search. */
export interface SessionMatch {
  pos: number
  entryId: string
  role: 'user' | 'agent'
  /** How many matching occurrences appear in this message. */
  occurrences: number
}

/** How far a build of the whole index has come: sessions done of the sessions it started with. */
export interface BuildProgress {
  done: number
  total: number
}

function resultCode(error: unknown): number | null {
  const errcode = (error as { errcode?: unknown } | null)?.errcode
  return typeof errcode === 'number' ? errcode & 0xff : null
}

/** Whether the file is damaged, or not an index of this format: it is built again. */
export function isIndexDamaged(error: unknown): boolean {
  if ((error as { sourceDb?: unknown } | null)?.sourceDb === true) return false
  const code = resultCode(error)
  return code === SQLITE_CORRUPT || code === SQLITE_NOTADB || error instanceof WrongIndexError
}

class WrongIndexError extends Error {}

/**
 * Whether this SQLite build can run the trigram index a file already has. A file made with FTS5
 * can still be read without it, but every write fires a trigger into a module that is not there.
 */
function runsTrigram(db: SqliteDatabase): boolean {
  try {
    db.prepare('SELECT 1 FROM message_fts LIMIT 0')
    return true
  } catch (error) {
    if (/no such (module|tokenizer)/i.test(message(error))) return false
    throw error
  }
}

export class SearchIndex {
  private constructor(
    private readonly db: SqliteDatabase,
    private readonly raw: NativeSearchSqliteHandle,
    private readonly file: string,
    /** Whether the trigram index exists; without it every word is matched by `instr`. */
    readonly hasFts: boolean,
    private readonly readOnly: boolean,
  ) {}

  /**
   * Opens the index for writing, making it when there is none. A file that is damaged or of
   * another format is deleted and made again, which loses nothing: the index is derived.
   */
  static open(file: string, log: IndexLog, options: { fts?: boolean } = {}): SearchIndex {
    mkdirSync(path.dirname(file), { recursive: true })
    const fts = options.fts ?? true
    try {
      return SearchIndex.connect(file, log, fts)
    } catch (error) {
      if (!isIndexDamaged(error)) throw error
      log('warn', `Search index ${path.basename(file)} is unusable, built again: ${message(error)}`)
      SearchIndex.remove(file)
      return SearchIndex.connect(file, log, fts)
    }
  }

  /**
   * Opens the index for reading; null when there is no file, or it is not ready: the writer may
   * be making it, or it is damaged and the writer will make it again.
   */
  static openReader(file: string, log: IndexLog): SearchIndex | null {
    let opened: { db: SqliteDatabase; raw: NativeSearchSqliteHandle } | null = null
    try {
      opened = openNativeSqlite(file, { readOnly: true }, assertNativeSearchHandle)
      opened.db.exec(`PRAGMA busy_timeout = 5000; ${SEARCH_DB_CACHE_PRAGMAS}`)
      const { fts } = SearchIndex.readMeta(opened.db)
      return new SearchIndex(opened.db, opened.raw, file, fts && runsTrigram(opened.db), true)
    } catch (error) {
      opened?.db.close()
      if (resultCode(error) !== SQLITE_CANTOPEN) {
        log('info', `Search index is not readable yet: ${message(error)}`)
      }
      return null
    }
  }

  /** Deletes the file with its journal files. */
  static remove(file: string): void {
    for (const name of [file, `${file}-wal`, `${file}-shm`]) {
      rmSync(name, { force: true, maxRetries: 3, retryDelay: 20 })
    }
  }

  /** Deletes index files left behind by earlier formats in the same directory. */
  static removeObsolete(dir: string): void {
    for (let version = 1; version < INDEX_FORMAT; version++) {
      SearchIndex.remove(path.join(dir, `search-${version}.db`))
    }
  }

  private static readMeta(db: SqliteDatabase): { fts: boolean } {
    let rows: SqliteRow[]
    try {
      rows = db.prepare('SELECT key, value FROM meta').all()
    } catch (error) {
      if (isIndexDamaged(error)) throw error
      throw new WrongIndexError(`no meta table: ${message(error)}`)
    }
    const meta = new Map(rows.map((row) => [String(row.key), String(row.value)]))
    if (meta.get('format') !== String(INDEX_FORMAT)) {
      throw new WrongIndexError(`format ${meta.get('format') ?? 'none'}, not ${INDEX_FORMAT}`)
    }
    return { fts: meta.get('fts') === '1' }
  }

  private static connect(file: string, log: IndexLog, withFts: boolean): SearchIndex {
    const { db, raw } = openNativeSqlite(file, undefined, assertNativeSearchHandle)
    try {
      db.exec('PRAGMA busy_timeout = 5000')
      const empty = db.prepare('SELECT count(*) AS n FROM sqlite_master').get()?.n === 0
      if (!empty) {
        db.exec(
          `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; ${SEARCH_DB_CACHE_PRAGMAS}`,
        )
        const { fts } = SearchIndex.readMeta(db)
        const autoVacuum = Number(db.prepare('PRAGMA auto_vacuum').get()?.auto_vacuum ?? 0)
        if (autoVacuum !== AUTO_VACUUM_INCREMENTAL) {
          throw new WrongIndexError(
            `auto_vacuum is ${autoVacuum}, not incremental (${AUTO_VACUUM_INCREMENTAL})`,
          )
        }
        if (fts && !runsTrigram(db)) {
          throw new WrongIndexError('its trigram index needs an FTS5 this SQLite does not have')
        }
        return new SearchIndex(db, raw, file, fts, false)
      }
      // auto_vacuum takes effect only before the first table and page header are written.
      db.exec('PRAGMA auto_vacuum = INCREMENTAL')
      const autoVacuum = Number(db.prepare('PRAGMA auto_vacuum').get()?.auto_vacuum ?? 0)
      if (autoVacuum !== AUTO_VACUUM_INCREMENTAL) {
        throw new WrongIndexError(
          `empty database has auto_vacuum ${autoVacuum}, not incremental (${AUTO_VACUUM_INCREMENTAL})`,
        )
      }
      db.exec(`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; ${SEARCH_DB_CACHE_PRAGMAS}`)
      db.exec('BEGIN')
      db.exec(TABLES)
      let fts = false
      try {
        if (withFts) db.exec(FTS)
        fts = withFts
      } catch (error) {
        log('warn', `Search index has no trigram index, words are scanned: ${message(error)}`)
      }
      const put = db.prepare('INSERT INTO meta (key, value) VALUES (?, ?)')
      put.run('format', String(INDEX_FORMAT))
      put.run('fts', fts ? '1' : '0')
      db.exec('COMMIT')
      return new SearchIndex(db, raw, file, fts, false)
    } catch (error) {
      db.close()
      throw error
    }
  }

  shrinkMemory(): void {
    this.db.exec('PRAGMA shrink_memory')
  }

  close(): void {
    this.db.close()
  }

  // Writing.

  /**
   * Applies what a write of a session changed: drops entries from `cut` on if set, puts the
   * messages at their positions, and drops the positions that hold none. When `mark` is non-null,
   * the mark moves to `to` only when the session was current at `from` (null for a session the
   * write created), since otherwise changes before it are still missing. Passing `mark = null`
   * leaves `source.updated_at` untouched so deferred streaming writes remain recoverable on crash.
   */
  apply(
    sessionId: string,
    changes: { upserts: readonly IndexedMessage[]; removed: readonly number[]; cut?: number },
    mark: { from: number | null; to: number } | null,
  ): void {
    const hasCut = changes.cut !== undefined
    if (changes.upserts.length === 0 && changes.removed.length === 0 && !hasCut && mark === null) {
      return
    }
    const markMode = mark === null ? 0 : mark.from === null ? 1 : 2
    this.raw.searchApply(
      sessionId,
      toNativeUpserts(changes.upserts),
      changes.removed,
      changes.cut ?? null,
      markMode,
      mark?.from ?? null,
      mark?.to ?? 0,
      ASCII_SIMPLE_LOWER,
    )
  }

  /** Replaces everything a session has with these messages, as after its thread was rewritten. */
  replace(sessionId: string, messages: readonly IndexedMessage[], updatedAt: number): void {
    const deleted = this.raw.searchReplace(
      sessionId,
      toNativeUpserts(messages),
      updatedAt,
      ASCII_SIMPLE_LOWER,
    )
    if (deleted > 0) this.reclaim()
  }

  /** Drops a session's messages before they are read in again; its mark stays until then. */
  clear(sessionId: string): void {
    this.raw.searchClear(sessionId)
  }

  /** Puts messages read from the thread database, idempotently. */
  add(sessionId: string, messages: readonly IndexedMessage[]): void {
    if (messages.length === 0) return
    this.raw.searchAdd(sessionId, toNativeUpserts(messages), ASCII_SIMPLE_LOWER)
  }

  /**
   * Batch-indexes one position window `[from, to)` directly from the open `threads.db` handle
   * into the search index inside Rust without materializing intermediate JS rows.
   */
  indexThreadWindow(
    threadsHandle: NativeSqliteDatabaseHandle,
    sessionId: string,
    from: number,
    to: number,
  ): number {
    return this.raw.searchIndexThreadWindow(threadsHandle, sessionId, from, to, ASCII_SIMPLE_LOWER)
  }

  /**
   * Compares thread and search marks in Rust, drops gone/excluded sessions in one transaction,
   * and returns stale session IDs ordered newest-first.
   */
  reconcilePlan(
    threadsHandle: NativeSqliteDatabaseHandle,
    excludedSessionIds: readonly string[],
    deferredMarks: readonly NativeSearchDeferredMark[],
  ): NativeSearchReconcilePlan {
    const plan = this.raw.searchReconcilePlan(threadsHandle, excludedSessionIds, deferredMarks)
    if (plan.deletedRows > 0) this.reclaim()
    return plan
  }

  setMark(sessionId: string, updatedAt: number): void {
    this.raw.searchSetMark(sessionId, updatedAt)
  }

  remove(sessionIds: readonly string[]): void {
    if (sessionIds.length === 0) return
    const deleted = this.raw.searchRemove(sessionIds)
    if (deleted > 0) this.reclaim()
  }

  /** Incrementally reclaims up to `pages` free pages without blocking the writer worker. */
  reclaim(pages = INCREMENTAL_VACUUM_PAGES): void {
    if (this.readOnly) return
    const count = Math.max(1, Math.trunc(pages))
    this.db.exec(`PRAGMA incremental_vacuum(${count})`)
  }

  /** Folds the WAL back into the main index file and truncates the WAL to zero bytes. */
  checkpointTruncate(): void {
    if (this.readOnly) return
    this.db.exec('PRAGMA wal_checkpoint(TRUNCATE)')
  }

  /** Runs a non-blocking passive WAL checkpoint so reclaimed pages can truncate on disk. */
  checkpointPassive(): void {
    if (this.readOnly) return
    this.db.exec('PRAGMA wal_checkpoint(PASSIVE)')
  }

  /** Folds the WAL into the file once it is over `minBytes`; false when a reader is in the way. */
  foldWal(minBytes?: number): boolean {
    return this.readOnly || foldWal(asWalDb(this.db), this.file, minBytes)
  }

  /** Folds the WAL ahead of the last close, waiting only briefly for a reader. */
  foldWalToClose(): void {
    if (!this.readOnly) foldWalToClose(asWalDb(this.db))
  }

  /** Reads SQLite storage and cache pragmas (auto_vacuum, cache_size, temp_store, page stats). */
  pragmas(): NativeSearchPragmas {
    return this.raw.searchPragmas()
  }

  /** When each indexed session's thread last changed, as the index saw it. */
  marks(): Map<string, number> {
    return new Map(this.raw.searchMarks().map((row) => [row.sessionId, row.updatedAt]))
  }

  mark(sessionId: string): number | null {
    return this.raw.searchMark(sessionId)
  }

  /** Records how far a build is, or that none is under way. */
  setBuild(progress: BuildProgress | null): void {
    this.raw.searchSetBuild(progress)
  }

  // Reading.

  /** The build under way, or null when the index is complete. */
  build(): BuildProgress | null {
    return this.raw.searchBuild()
  }

  /**
   * The sessions with a message that holds every one of `words`, which are folded, most recently
   * changed first, each with its latest such message and how many hold them.
   */
  find(words: readonly string[]): Candidate[] {
    if (words.length === 0) return []
    return this.raw.searchFind(words, this.hasFts)
  }

  /**
   * The messages of one session that hold every one of `words`, which are folded, oldest first.
   * A session holds a few hundred thousand characters at most, so its rows are scanned with
   * `instr` instead of finding the words in the whole index first. With more than `limit`
   * messages the newest are kept and `capped` is true.
   */
  findIn(
    sessionId: string,
    words: readonly string[],
    limit: number,
    among?: ReadonlySet<number>,
  ): { matches: SessionMatch[]; capped: boolean } {
    if (words.length === 0) return { matches: [], capped: false }
    const found = this.raw.searchFindIn(
      sessionId,
      words,
      limit,
      MAX_MATCH_SPANS,
      among ? JSON.stringify([...among]) : undefined,
    )
    return {
      matches: found.matches.map((match): SessionMatch => ({
        pos: match.pos,
        entryId: match.entryId,
        role: match.role === 'user' ? 'user' : 'agent',
        occurrences: match.occurrences,
      })),
      capped: found.capped,
    }
  }

  /** The text around the first of `words` in each of the messages picked. */
  snippets(words: readonly string[], picks: readonly SnippetPick[]): Snippet[] {
    if (words.length === 0 || picks.length === 0) return []
    const word = words[0]!
    const rows = this.raw.searchSnippets(word, picks, ASCII_SIMPLE_LOWER)
    return rows.map((row) => ({
      sessionId: row.sessionId,
      pos: row.pos,
      entryId: row.entryId,
      role: row.role === 'user' ? 'user' : 'agent',
      snippet: row.snippet,
    }))
  }
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
