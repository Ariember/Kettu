import { hostKernel } from './native-kernel'

export type SqliteInputValue = null | number | bigint | string | ArrayBufferView
export type SqliteOutputValue = null | number | bigint | string | Uint8Array
export type SqliteRow = Record<string, SqliteOutputValue>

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
  get(...params: SqliteInputValue[]): SqliteRow | undefined
  all(...params: SqliteInputValue[]): SqliteRow[]
  run(...params: SqliteInputValue[]): SqliteRunResult
  iterate(...params: SqliteInputValue[]): IterableIterator<SqliteRow>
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
  get(sql: string, params: SqliteInputValue[], readBigInts: boolean): SqliteRow | undefined
  all(sql: string, params: SqliteInputValue[], readBigInts: boolean): SqliteRow[]
  run(sql: string, params: SqliteInputValue[], readBigInts: boolean): SqliteRunResult
  openCursor(
    sql: string,
    params: SqliteInputValue[],
    readBigInts: boolean,
  ): NativeSqliteCursorHandle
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

function normalizeParams(params: SqliteInputValue[]): SqliteInputValue[] {
  if (params.length === 0) return params
  let normalized: SqliteInputValue[] | null = null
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
 * Wraps a native Rust SQLite handle in the narrowed synchronous database interface. Cursor
 * iteration streams bounded batches and closes deterministically on early abort without loading
 * large result sets into an array.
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
        get(...params: SqliteInputValue[]): SqliteRow | undefined {
          opSeq++
          return handle.get(sql, normalizeParams(params), readBigInts)
        },
        all(...params: SqliteInputValue[]): SqliteRow[] {
          opSeq++
          return handle.all(sql, normalizeParams(params), readBigInts)
        },
        run(...params: SqliteInputValue[]): SqliteRunResult {
          opSeq++
          return handle.run(sql, normalizeParams(params), readBigInts)
        },
        *iterate(...params: SqliteInputValue[]): IterableIterator<SqliteRow> {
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
 * Opens a SQLite database using the Rust host kernel and returns both the wrapped database and
 * the underlying native handle. When `assertHandle` is provided, verifies the handle's extended
 * native methods before returning and closes the handle on failure.
 */
export function openNativeSqlite(
  location: string,
  options?: SqliteOpenOptions,
): { db: SqliteDatabase; raw: NativeSqliteDatabaseHandle }
export function openNativeSqlite<T extends NativeSqliteDatabaseHandle>(
  location: string,
  options: SqliteOpenOptions | undefined,
  assertHandle: (handle: NativeSqliteDatabaseHandle) => asserts handle is T,
): { db: SqliteDatabase; raw: T }
export function openNativeSqlite(
  location: string,
  options?: SqliteOpenOptions,
  assertHandle?: (handle: NativeSqliteDatabaseHandle) => void,
): { db: SqliteDatabase; raw: NativeSqliteDatabaseHandle } {
  const NativeDatabase = hostKernel().NativeSqliteDatabase
  if (typeof NativeDatabase !== 'function') {
    throw new Error('The native host kernel does not provide NativeSqliteDatabase')
  }
  const timeout = options?.timeout ?? 0
  if (!Number.isInteger(timeout) || timeout < 0 || timeout > 0x7fffffff) {
    throw new RangeError('Invalid SQLite busy timeout')
  }
  const raw: NativeSqliteDatabaseHandle = new NativeDatabase(location, options)
  if (assertHandle) {
    try {
      assertHandle(raw)
    } catch (error) {
      try {
        raw.close()
      } catch {
        // Preserve the capability-check error.
      }
      throw error
    }
  }
  return { db: wrapNativeDatabase(raw, options?.readBigInts), raw }
}

/**
 * Opens a SQLite database using the Rust host kernel.
 */
export function openSqlite(location: string, options?: SqliteOpenOptions): SqliteDatabase {
  return openNativeSqlite(location, options).db
}
