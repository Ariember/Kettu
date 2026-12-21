import type { SQLInputValue, SQLOutputValue } from 'node:sqlite'
import { hostKernel, nativeHost } from './native-kernel'

export type SqliteRow = Record<string, SQLOutputValue>

export interface SqliteOpenOptions {
  readOnly?: boolean
  timeout?: number
  readBigInts?: boolean
}

export interface SqliteRunResult {
  changes: number | bigint
  lastInsertRowid: number | bigint
}

export interface SqliteStatement {
  readonly sourceSQL: string
  setReadBigInts(enabled: boolean): void
  get(...params: SQLInputValue[]): SqliteRow | undefined
  all(...params: SQLInputValue[]): SqliteRow[]
  run(...params: SQLInputValue[]): SqliteRunResult
  iterate(...params: SQLInputValue[]): IterableIterator<SqliteRow>
}

export interface SqliteDatabase {
  exec(sql: string): void
  prepare(sql: string): SqliteStatement
  close(): void
}

export interface NativeSqliteCursorBatch {
  rows: SqliteRow[]
  done: boolean
}

export interface NativeSqliteCursorHandle {
  nextBatch(maxRows: number, maxBytes: number): NativeSqliteCursorBatch
  close(): void
}

export interface NativeSqliteDatabaseHandle {
  exec(sql: string): void
  prepareSql(sql: string): void
  get(sql: string, params: SQLInputValue[], readBigInts: boolean): SqliteRow | undefined
  all(sql: string, params: SQLInputValue[], readBigInts: boolean): SqliteRow[]
  run(sql: string, params: SQLInputValue[], readBigInts: boolean): SqliteRunResult
  openCursor(sql: string, params: SQLInputValue[], readBigInts: boolean): NativeSqliteCursorHandle
  close(): void
}

export interface NativeSqliteKernel {
  NativeSqliteDatabase: new (
    location: string,
    options?: SqliteOpenOptions,
  ) => NativeSqliteDatabaseHandle
}

const CURSOR_MAX_BATCH_ROWS = 64
const CURSOR_BATCH_BYTES = 256 * 1024

function normalizeParams(params: SQLInputValue[]): SQLInputValue[] {
  if (params.length === 0) return params
  let normalized: SQLInputValue[] | null = null
  for (let i = 0; i < params.length; i++) {
    const value = params[i]!
    if (ArrayBuffer.isView(value) && !(value instanceof Uint8Array)) {
      if (!normalized) normalized = params.slice()
      normalized[i] = new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
    }
  }
  return normalized ?? params
}

/**
 * Wraps a native Rust SQLite handle in the narrowed synchronous interface shared with
 * `node:sqlite`. Cursor iteration streams bounded batches and closes deterministically on early
 * abort without loading large result sets into an array.
 */
export function wrapNativeDatabase(
  handle: NativeSqliteDatabaseHandle,
  defaultBigInts = false,
): SqliteDatabase {
  let opSeq = 0

  return {
    exec(sql: string): void {
      opSeq++
      handle.exec(sql)
    },

    prepare(sql: string): SqliteStatement {
      opSeq++
      handle.prepareSql(sql)
      let readBigInts = defaultBigInts

      return {
        sourceSQL: sql,
        setReadBigInts(enabled: boolean): void {
          readBigInts = Boolean(enabled)
        },
        get(...params: SQLInputValue[]): SqliteRow | undefined {
          opSeq++
          return handle.get(sql, normalizeParams(params), readBigInts)
        },
        all(...params: SQLInputValue[]): SqliteRow[] {
          opSeq++
          return handle.all(sql, normalizeParams(params), readBigInts)
        },
        run(...params: SQLInputValue[]): SqliteRunResult {
          opSeq++
          return handle.run(sql, normalizeParams(params), readBigInts)
        },
        *iterate(...params: SQLInputValue[]): IterableIterator<SqliteRow> {
          opSeq++
          const cursor = handle.openCursor(sql, normalizeParams(params), readBigInts)
          let batchRows = 1
          let done = false
          try {
            while (!done) {
              const seq = opSeq
              const batch = cursor.nextBatch(batchRows, CURSOR_BATCH_BYTES)
              done = batch.done
              yield* batch.rows
              // Scan in larger batches only when the caller isn't querying between rows.
              batchRows = seq === opSeq ? Math.min(batchRows * 4, CURSOR_MAX_BATCH_ROWS) : 1
            }
          } finally {
            if (!done) cursor.close()
          }
        },
      }
    },

    close(): void {
      opSeq++
      handle.close()
    },
  }
}

/**
 * Opens a SQLite database using the bundled Rust host kernel in desktop builds, or Node's
 * `DatabaseSync` in source tests and non-native builds. Native failures always throw loudly and
 * never silently fall back to `node:sqlite`.
 */
export function openSqlite(location: string, options?: SqliteOpenOptions): SqliteDatabase {
  if (nativeHost) {
    const NativeDatabase = hostKernel().NativeSqliteDatabase
    if (typeof NativeDatabase !== 'function') {
      throw new Error('The native host kernel does not provide NativeSqliteDatabase')
    }
    const timeout = options?.timeout ?? 0
    if (!Number.isInteger(timeout) || timeout < 0 || timeout > 0x7fffffff) {
      throw new RangeError('Invalid SQLite busy timeout')
    }
    return wrapNativeDatabase(new NativeDatabase(location, options), options?.readBigInts)
  }
  const { DatabaseSync } = process.getBuiltinModule('node:sqlite')
  return options ? new DatabaseSync(location, options) : new DatabaseSync(location)
}
