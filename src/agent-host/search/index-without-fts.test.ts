import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { queryWords } from '@shared/search-fold'
import { INDEX_FILE, SearchIndex, type NativeSearchSqliteHandle } from './index'
import type { IndexedMessage } from './messages'

// Stands in for a SQLite built without FTS5: anything that names the trigram table or the module
// fails the way SQLite does when FTS5 is absent.
const sqlite = vi.hoisted(() => ({ fts5: true }))

vi.mock('../native-kernel', async () => {
  const actual = await vi.importActual<typeof import('../native-kernel')>('../native-kernel')
  const check = (sql: string): void => {
    if (!sqlite.fts5 && /fts5|message_fts/i.test(sql)) {
      throw Object.assign(new Error('no such module: fts5'), { errcode: 1 })
    }
  }
  const realKernel = actual.hostKernel()
  const RealDatabase = realKernel.NativeSqliteDatabase
  class MockNativeSqliteDatabase {
    constructor(...args: ConstructorParameters<typeof RealDatabase>) {
      const inner = new RealDatabase(...args)
      return new Proxy(inner, {
        get(target, prop) {
          if (prop === 'exec') {
            return (sql: string) => {
              check(sql)
              return target.exec(sql)
            }
          }
          if (prop === 'prepareSql') {
            return (sql: string) => {
              check(sql)
              return target.prepareSql(sql)
            }
          }
          if (prop === 'searchFind') {
            return (words: readonly string[], hasFts: boolean) => {
              if (!sqlite.fts5 && hasFts) {
                throw Object.assign(new Error('no such module: fts5'), { errcode: 1 })
              }
              const searchTarget: Partial<NativeSearchSqliteHandle> = target
              if (typeof searchTarget.searchFind !== 'function') {
                throw new Error('The native host kernel SQLite handle does not expose searchFind')
              }
              return searchTarget.searchFind(words, hasFts)
            }
          }
          const value = Reflect.get(target, prop, target) as unknown
          return typeof value === 'function' ? value.bind(target) : value
        },
      }) as unknown as MockNativeSqliteDatabase
    }
  }
  const wrappedKernel = new Proxy(realKernel, {
    get(target, prop) {
      if (prop === 'NativeSqliteDatabase') return MockNativeSqliteDatabase
      const value = Reflect.get(target, prop, target) as unknown
      return typeof value === 'function' ? value.bind(target) : value
    },
  })
  return {
    ...actual,
    hostKernel: () => wrappedKernel,
  }
})

const dirs: string[] = []
const logs: { level: string; message: string }[] = []
const log = (level: 'info' | 'warn' | 'error', message: string): void => {
  logs.push({ level, message })
}

afterEach(() => {
  sqlite.fts5 = true
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
  logs.length = 0
})

function tempFile(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'kettu-search-no-fts-'))
  dirs.push(dir)
  return path.join(dir, INDEX_FILE)
}

const message = (pos: number, text: string): IndexedMessage => ({
  pos,
  entryId: `e${pos}`,
  role: 'agent',
  text,
})

const find = (index: SearchIndex, query: string) =>
  index.find(queryWords(query)).map((c) => [c.sessionId, c.pos, c.matches])

const warnings = () => logs.filter((entry) => entry.level === 'warn')

describe('the search index where SQLite has no FTS5', () => {
  it('builds without the trigram index, scans every word and says so once', () => {
    sqlite.fts5 = false
    const file = tempFile()
    const index = SearchIndex.open(file, log)
    expect(index.hasFts).toBe(false)
    expect(index.pragmas()).toMatchObject({
      autoVacuum: 2,
      cacheSize: -16_000,
      tempStore: 1,
    })
    index.replace('s1', [message(0, 'a needle in a haystack'), message(1, 'only hay')], 5)
    expect(find(index, 'needle haystack')).toEqual([['s1', 0, 1]])
    expect(find(index, 'ne')).toEqual([['s1', 0, 1]])
    expect(index.findIn('s1', queryWords('hay'), 10).matches.map((m) => m.pos)).toEqual([0, 1])
    index.close()
    expect(warnings()).toHaveLength(1)
    expect(warnings()[0]!.message).toMatch(/no trigram index/)

    const again = SearchIndex.open(file, log)
    expect(again.hasFts).toBe(false)
    expect(find(again, 'needle')).toEqual([['s1', 0, 1]])
    again.close()
    expect(warnings()).toHaveLength(1)
  })

  it('builds a file made where FTS5 exists again, instead of failing on its triggers', () => {
    const file = tempFile()
    const made = SearchIndex.open(file, log)
    made.replace('s1', [message(0, 'text that was indexed')], 1)
    made.close()

    sqlite.fts5 = false
    const index = SearchIndex.open(file, log)
    expect(index.hasFts).toBe(false)
    index.replace('s1', [message(0, 'text that was indexed again')], 2)
    expect(find(index, 'indexed')).toEqual([['s1', 0, 1]])
    index.close()
    expect(warnings().length).toBeGreaterThan(0)
  })

  it('reads a file made where FTS5 exists by scanning its messages', () => {
    const file = tempFile()
    const made = SearchIndex.open(file, log)
    made.replace('s1', [message(0, 'text that was indexed')], 1)
    made.close()

    sqlite.fts5 = false
    const reader = SearchIndex.openReader(file, log)!
    expect(reader.hasFts).toBe(false)
    expect(reader.pragmas()).toMatchObject({
      autoVacuum: 2,
      cacheSize: -16_000,
      tempStore: 1,
    })
    expect(find(reader, 'indexed')).toEqual([['s1', 0, 1]])
    reader.close()
  })
})
