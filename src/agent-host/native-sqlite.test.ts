import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import type { SQLInputValue } from 'node:sqlite'
import { afterEach, describe, expect, it } from 'vitest'
import {
  openSqlite,
  wrapNativeDatabase,
  type NativeSqliteCursorHandle,
  type NativeSqliteDatabaseHandle,
  type SqliteRow,
} from './native-sqlite'
import { transaction } from './sqlite'

const dirs: string[] = []

function tempFile(name: string): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'kettu-native-sqlite-'))
  dirs.push(dir)
  return path.join(dir, name)
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

describe('wrapNativeDatabase', () => {
  it('streams bounded cursor batches, resets batch size on interleaved ops, and closes early', () => {
    const pulls: number[] = []
    const prepared: string[] = []
    const boundParams: SQLInputValue[][] = []
    let cursorCloses = 0
    let cursorOpenCount = 0

    const totalRows: SqliteRow[] = Array.from({ length: 120 }, (_, i) => ({ id: i }))
    const handle: NativeSqliteDatabaseHandle = {
      exec() {},
      prepareSql(sql) {
        prepared.push(sql)
      },
      get(_sql, params) {
        boundParams.push(params)
        return { found: 1 }
      },
      all() {
        return []
      },
      run() {
        return { changes: 1, lastInsertRowid: 1 }
      },
      openCursor(): NativeSqliteCursorHandle {
        cursorOpenCount++
        let offset = 0
        return {
          nextBatch(maxRows) {
            pulls.push(maxRows)
            const rows = totalRows.slice(offset, offset + maxRows)
            offset += rows.length
            return { rows, done: offset >= totalRows.length }
          },
          close() {
            cursorCloses++
          },
        }
      },
      close() {},
    }

    const db = wrapNativeDatabase(handle)
    const scan = db.prepare('SELECT id FROM items')
    const lookup = db.prepare('SELECT 1 FROM blobs WHERE hash = ?')
    expect(scan.sourceSQL).toBe('SELECT id FROM items')
    expect(prepared).toEqual(['SELECT id FROM items', 'SELECT 1 FROM blobs WHERE hash = ?'])

    // Early abort on the first row steps only 1 row and explicitly closes the cursor.
    const seenEarly: number[] = []
    for (const row of scan.iterate()) {
      seenEarly.push(Number(row.id))
      break
    }
    expect(seenEarly).toEqual([0])
    expect(pulls).toEqual([1])
    expect(cursorCloses).toBe(1)

    // Uninterrupted full scan ramps batch sizes (1 -> 4 -> 16 -> 64) without closing twice.
    pulls.length = 0
    cursorCloses = 0
    const allIds = [...scan.iterate()].map((row) => Number(row.id))
    expect(allIds).toHaveLength(120)
    expect(allIds[0]).toBe(0)
    expect(allIds[119]).toBe(119)
    expect(pulls).toEqual([1, 4, 16, 64, 64])
    expect(cursorCloses).toBe(0)

    // Interleaved DB queries keep batch size at 1 so loop-body lookups stay synchronized.
    pulls.length = 0
    const seenInterleaved: number[] = []
    for (const row of scan.iterate()) {
      const view = new Uint16Array([0x1234])
      lookup.get(view)
      seenInterleaved.push(Number(row.id))
      if (seenInterleaved.length === 3) break
    }
    expect(seenInterleaved).toEqual([0, 1, 2])
    expect(pulls).toEqual([1, 1, 1])
    expect(cursorCloses).toBe(1)
    expect(cursorOpenCount).toBe(3)
    expect(boundParams[0]![0]).toBeInstanceOf(Uint8Array)
    expect((boundParams[0]![0] as Uint8Array).byteLength).toBe(2)

    db.close()
  })

  it('forwards readBigInts and propagates native errors without swallowing them', () => {
    const readBigIntCalls: boolean[] = []
    const constraintErr = Object.assign(new Error('UNIQUE constraint failed'), { errcode: 2067 })
    const handle: NativeSqliteDatabaseHandle = {
      exec() {},
      prepareSql() {},
      get(_sql, _params, readBigInts) {
        readBigIntCalls.push(readBigInts)
        return { n: readBigInts ? 1750000000123456789n : 1 }
      },
      all() {
        return []
      },
      run() {
        throw constraintErr
      },
      openCursor() {
        return {
          nextBatch() {
            throw constraintErr
          },
          close() {},
        }
      },
      close() {},
    }

    const db = wrapNativeDatabase(handle)
    const stmt = db.prepare('SELECT n FROM t')
    expect(stmt.get()).toEqual({ n: 1 })
    stmt.setReadBigInts(true)
    expect(stmt.get()).toEqual({ n: 1750000000123456789n })
    expect(readBigIntCalls).toEqual([false, true])
    expect(() => stmt.run()).toThrow(constraintErr)
    expect(() => {
      for (const row of stmt.iterate()) {
        expect(row).toBeUndefined()
      }
    }).toThrow(constraintErr)
    db.close()
  })
})

describe('openSqlite non-native compatibility', () => {
  it('supports WAL, transactions, readOnly, BigInt, blobs, and errcodes', () => {
    const file = tempFile('compat.db')
    const db = openSqlite(file)
    db.exec(`
      PRAGMA journal_mode = WAL;
      CREATE TABLE items (
        id INTEGER PRIMARY KEY,
        big INTEGER NOT NULL,
        data BLOB NOT NULL
      ) STRICT;
    `)
    const big = 1750000000123456789n
    const bytes = new Uint8Array([1, 2, 3, 255])
    transaction(db, () => {
      db.prepare('INSERT INTO items (id, big, data) VALUES (?, ?, ?)').run(1, big, bytes)
    })

    const read = db.prepare('SELECT id, big, data FROM items WHERE id = ?')
    read.setReadBigInts(true)
    const row = read.get(1)
    expect(row?.big).toBe(big)
    expect(Buffer.from(row?.data as Uint8Array)).toEqual(Buffer.from(bytes))
    db.close()

    const ro = openSqlite(file, { readOnly: true })
    expect(ro.prepare('SELECT id FROM items').all()).toEqual([{ id: 1 }])
    expect(() => ro.exec('DELETE FROM items')).toThrow()
    ro.close()

    let missingCode: number | null = null
    try {
      openSqlite(tempFile('missing.db'), { readOnly: true })
    } catch (error) {
      const code = (error as { errcode?: unknown } | null)?.errcode
      missingCode = typeof code === 'number' ? code & 0xff : null
    }
    expect(missingCode).toBe(14)
  })
})
