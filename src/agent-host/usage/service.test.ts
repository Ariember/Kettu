import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AgentId } from '@shared/thread'
import { inUsageWorker } from '../testing/usage-worker'
import { UsageDb } from './db'
import { resolveStatsKernel, type NativeUsageReads } from './native-stats'
import { UsageManager } from './manager'
import type { LogReader, UsageRow } from './model'
import type { UsageReply } from './protocol'
import { claudeReader } from './readers/claude'
import { opencodeReader } from './readers/opencode'
import { startUsageService, type ScanOutcome } from './service'
import { UsageStore } from './store'

const dirs: string[] = []

function tempDir(prefix = 'kettu-usage-service-'): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix))
  dirs.push(dir)
  return dir
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

function makeRow(
  overrides: Partial<UsageRow> & Pick<UsageRow, 'key' | 'source' | 'agentId'>,
): UsageRow {
  return {
    sessionId: 'sess-1',
    project: '/repo/demo',
    model: 'claude-sonnet-4-6',
    at: Date.UTC(2026, 11, 18, 12, 0, 0),
    input: 1000,
    output: 200,
    reasoning: null,
    cacheRead: 0,
    cacheWrite: 0,
    cacheWrite1h: 0,
    turn: overrides.source === 'kettu' ? 1 : 0,
    ...overrides,
  }
}

describe('idle usage workers', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  function open(
    readers: LogReader[] = [],
    beforeExit?: Promise<void>,
    nativeReads?: NativeUsageReads,
  ) {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const home = tempDir()
    const retiring = Promise.withResolvers<void>()
    const stopped = Promise.withResolvers<void>()
    const log = vi.fn()
    const onStatus = vi.fn()
    const terminate = vi.fn()
    const createWorker = vi.fn((file: string) => {
      const worker = inUsageWorker(file, readers)
      return {
        ...worker,
        async terminate() {
          terminate()
          retiring.resolve()
          try {
            await beforeExit
          } finally {
            await worker.terminate()
            stopped.resolve()
          }
        },
      }
    })
    const store = new UsageStore({
      file: path.join(home, 'usage.db'),
      ...(nativeReads && { nativeReads }),
      createWorker,
      log,
      onChanged: () => {},
      onProgress: () => {},
      onStatus,
    })
    return { store, home, createWorker, terminate, retiring, stopped, log, onStatus }
  }

  it('reads the sidebar through Rust, shares the writer while open and releases it again', async () => {
    const native = resolveStatsKernel()
    const readStats = vi.fn(native.usageReadStats.bind(native))
    const readTotals = vi.fn(native.usageReadTotals.bind(native))
    const { store, home, createWorker, stopped, log } = open([], undefined, {
      usageReadStats: readStats,
      usageReadTotals: readTotals,
    })
    const row = makeRow({ key: 'turn', agentId: 'codex', source: 'kettu' })
    const db = UsageDb.open(path.join(home, 'usage.db'), log)
    db.write([row])
    const from = row.at - 900_000
    const to = row.at + 900_000
    const expected = db.totals(from, to, { codex: 'kettu' })
    db.close()
    const manager = new UsageManager({
      store,
      readers: [],
      fromComputer: false,
      platform: process.platform,
      home,
      env: async () => ({}),
      isScratch: () => false,
      log,
      changed: () => {},
      status: () => {},
    })
    try {
      manager.start()
      await vi.advanceTimersByTimeAsync(10_000)
      expect(readStats).not.toHaveBeenCalled()
      expect(createWorker).not.toHaveBeenCalled()
      const [total, status] = await Promise.all([manager.total(from, to), manager.loadStatus()])
      expect(status.unavailable).toBe(false)
      expect(total.byAgent.codex).toBe(1200)
      expect(readStats).toHaveBeenCalledTimes(1)
      expect(readTotals).toHaveBeenCalledTimes(1)
      expect(await store.totals(from, to, { codex: 'kettu' })).toEqual(expected)
      expect(await store.ready).toBe('ok')
      expect(createWorker).not.toHaveBeenCalled()

      const write = store.write([{ ...row, key: 'next' }])
      const updated = manager.total(from, to)
      expect(await write).toBe(1)
      expect((await updated).byAgent.codex).toBe(2400)
      expect(createWorker).toHaveBeenCalledTimes(1)
      expect(readTotals).toHaveBeenCalledTimes(2)
      await vi.advanceTimersByTimeAsync(150_000)
      await stopped.promise
      expect((await manager.total(from, to)).byAgent.codex).toBe(2400)
      expect(readTotals).toHaveBeenCalledTimes(3)
      expect(createWorker).toHaveBeenCalledTimes(1)
    } finally {
      await manager.close()
    }
  })

  it('forwards cancellation to a scan queued behind a native read without waking an idle worker', async () => {
    const gate = Promise.withResolvers<void>()
    const native = resolveStatsKernel()
    const reader: LogReader = {
      agentId: 'codex',
      locations: () => [],
      async scan({ signal }) {
        await new Promise<void>((resolve) => setImmediate(resolve))
        signal.throwIfAborted()
        return true
      },
    }
    const { store, home, createWorker } = open([reader], undefined, {
      async usageReadStats(file, now) {
        await gate.promise
        return native.usageReadStats(file, now)
      },
      usageReadTotals: native.usageReadTotals.bind(native),
    })
    try {
      const first = store.stats()
      const idleCancel = store.cancel()
      const scan = store.scan({ agents: ['codex'], envs: {}, home, platform: process.platform })
      const cancel = store.cancel()
      expect(createWorker).not.toHaveBeenCalled()
      gate.resolve()
      await Promise.all([first, idleCancel, cancel])
      await expect(scan).resolves.toMatchObject({ cancelled: true, results: [] })
      expect(createWorker).toHaveBeenCalledTimes(1)
    } finally {
      gate.resolve()
      await store.close()
    }
  })

  it('orders writes and shutdown behind a one-shot database open', async () => {
    const gate = Promise.withResolvers<void>()
    const native = resolveStatsKernel()
    const { store, createWorker } = open([], undefined, {
      async usageReadStats(file, now) {
        await gate.promise
        return native.usageReadStats(file, now)
      },
      usageReadTotals: native.usageReadTotals.bind(native),
    })
    const first = store.stats()
    const ready = store.ready
    const write = store.write([makeRow({ key: 'turn', agentId: 'codex', source: 'kettu' })])
    const last = store.stats()
    const close = store.close()
    expect(createWorker).not.toHaveBeenCalled()
    gate.resolve()
    await expect(first).resolves.toEqual([])
    await expect(ready).resolves.toBe('created')
    await expect(write).resolves.toBe(1)
    await expect(last).resolves.toMatchObject([{ agentId: 'codex', rows: 1 }])
    await close
    expect(createWorker).toHaveBeenCalledTimes(1)
    await expect(store.stats()).rejects.toThrow('closed')
  })

  it('reports incompatible schemas and read failures without starting a second owner', async () => {
    const { store, createWorker, log, onStatus } = open([], undefined, {
      async usageReadStats() {
        return { status: 'newer', logs: [{ level: 'warn', message: 'newer schema' }], rows: [] }
      },
      async usageReadTotals() {
        throw new Error('database is locked')
      },
    })
    try {
      await expect(store.stats()).rejects.toThrow('not open')
      expect(await store.ready).toBe('newer')
      expect(onStatus).toHaveBeenCalledWith('newer')
      expect(log).toHaveBeenCalledWith('warn', 'Usage: newer schema')
      await expect(store.totals(0, 1, {})).rejects.toThrow('database is locked')
      expect(onStatus).toHaveBeenCalledWith('unavailable')
      expect(log).toHaveBeenCalledWith('error', expect.stringContaining('database is locked'))
      expect(createWorker).not.toHaveBeenCalled()
    } finally {
      await store.close()
    }
  })

  it('waits for the first scheduled scan before opening an unused database', async () => {
    const scanned = Promise.withResolvers<void>()
    const readers: LogReader[] = [
      {
        agentId: 'codex',
        locations: () => [],
        async scan() {
          scanned.resolve()
          return false
        },
      },
    ]
    const { store, home, createWorker } = open(readers)
    const manager = new UsageManager({
      store,
      readers,
      fromComputer: true,
      platform: process.platform,
      home,
      env: async () => ({}),
      isScratch: () => false,
      log: () => {},
      changed: () => {},
      status: () => {},
      timings: { firstScanMs: 8_000, enableWatcher: false },
    })
    try {
      manager.start()
      await manager.shrinkMemory()
      await vi.advanceTimersByTimeAsync(7_999)
      expect(createWorker).not.toHaveBeenCalled()
      await vi.advanceTimersByTimeAsync(1)
      await scanned.promise
      await manager.sync()
      expect(createWorker).toHaveBeenCalledTimes(1)
      expect(manager.status().logs[0]?.found).toBe(false)
    } finally {
      await manager.close()
    }
  })

  it('closes without spawning a worker when no usage was requested', async () => {
    const { store, createWorker } = open()
    await store.cancel()
    await store.shrinkMemory()
    await store.close()
    expect(await store.ready).toBe('unavailable')
    expect(createWorker).not.toHaveBeenCalled()
  })

  it('preserves cold-start write and read order even on immediate shutdown', async () => {
    const { store, createWorker } = open()
    const write = store.write([makeRow({ key: 'turn', agentId: 'codex', source: 'kettu' })])
    const read = store.projects()
    const [count, projects] = await Promise.all([write, read, store.close()])
    expect(count).toBe(1)
    expect(projects).toContain('/repo/demo')
    expect(createWorker).toHaveBeenCalledTimes(1)
  })

  it('keeps a long scan alive, then releases its worker and reads the saved rows on demand', async () => {
    const scanning = Promise.withResolvers<void>()
    const finish = Promise.withResolvers<void>()
    const reader: LogReader = {
      agentId: 'codex',
      locations: () => [],
      async scan(ctx) {
        scanning.resolve()
        await finish.promise
        ctx.commit([makeRow({ key: 'log', agentId: 'codex', source: 'log' })], {
          id: 'rollout',
          agentId: 'codex',
          size: 10,
          mtimeNs: 1n,
          offset: 10,
          tail: null,
          state: null,
        })
        return true
      },
    }
    const { store, home, createWorker, terminate, stopped, log } = open([reader])
    try {
      await store.ready
      const scan = store.scan({ agents: ['codex'], envs: {}, home, platform: process.platform })
      await scanning.promise
      await store.stats()
      await vi.advanceTimersByTimeAsync(300_000)
      expect(terminate).not.toHaveBeenCalled()
      finish.resolve()
      expect((await scan).results).toEqual([{ agentId: 'codex', found: true, error: null }])
      await vi.advanceTimersByTimeAsync(149_999)
      expect(terminate).not.toHaveBeenCalled()
      await vi.advanceTimersByTimeAsync(1)
      await stopped.promise
      await store.cancel()
      expect(createWorker).toHaveBeenCalledTimes(1)
      const [projects, stats] = await Promise.all([store.projects(), store.stats()])
      expect(projects).toContain('/repo/demo')
      expect(stats).toHaveLength(1)
      expect(createWorker).toHaveBeenCalledTimes(2)
    } finally {
      finish.resolve()
      await store.close()
    }
    expect(terminate).toHaveBeenCalledTimes(2)
    expect(log).not.toHaveBeenCalled()
  })

  it('finishes a checkpoint before waking and drains accepted writes on shutdown', async () => {
    const release = Promise.withResolvers<void>()
    const { store, createWorker, retiring } = open([], release.promise)
    try {
      await store.ready
      await vi.advanceTimersByTimeAsync(150_000)
      await retiring.promise
      const write = store.write([makeRow({ key: 'turn', agentId: 'codex', source: 'kettu' })])
      const projects = store.projects()
      const closing = store.close()
      await expect(store.stats()).rejects.toThrow('closed')
      expect(createWorker).toHaveBeenCalledTimes(1)
      release.resolve()
      expect(await write).toBe(1)
      expect(await projects).toContain('/repo/demo')
      await closing
      await vi.advanceTimersByTimeAsync(300_000)
      expect(createWorker).toHaveBeenCalledTimes(2)
    } finally {
      release.resolve()
      await store.close()
    }
  })

  it('warns once on a stalled checkpoint and still wakes for the next request', async () => {
    const { store, createWorker, stopped, log } = open()
    try {
      await store.ready
      const worker = createWorker.mock.results[0]!.value
      const post = vi.spyOn(worker, 'postMessage').mockImplementationOnce(() => {})
      await vi.advanceTimersByTimeAsync(150_000)
      expect(post).toHaveBeenCalledWith(expect.objectContaining({ op: 'close' }))
      const projects = store.projects()
      await vi.advanceTimersByTimeAsync(2_000)
      await stopped.promise
      expect(await projects).toEqual([])
      expect(log).toHaveBeenCalledTimes(1)
      expect(log).toHaveBeenCalledWith('warn', expect.stringContaining('did not close in time'))
      expect(createWorker).toHaveBeenCalledTimes(2)
    } finally {
      await store.close()
    }
  })

  it('reports a failed termination without opening another writer', async () => {
    const release = Promise.withResolvers<void>()
    const { store, createWorker, retiring, log, onStatus } = open([], release.promise)
    await store.ready
    await vi.advanceTimersByTimeAsync(150_000)
    await retiring.promise
    const query = store.projects()
    release.reject(new Error('termination failed'))
    await expect(query).rejects.toThrow('termination failed')
    expect(onStatus).toHaveBeenCalledWith('unavailable')
    expect(log).toHaveBeenCalledWith('error', expect.stringContaining('idle usage worker'))
    await expect(store.stats()).rejects.toThrow('idle usage worker')
    await expect(store.close()).rejects.toThrow('termination failed')
    expect(createWorker).toHaveBeenCalledTimes(1)
  })
})

describe('usage log scan error handling (#7697)', () => {
  it('returns found: null instead of found: true when reader.scan throws', async () => {
    const root = tempDir()
    const dbFile = path.join(root, 'usage.db')
    const replies: UsageReply[] = []
    let resolveReady!: () => void
    const ready = new Promise<void>((resolve) => {
      resolveReady = resolve
    })
    let resolveScan!: (outcome: ScanOutcome) => void
    const scanDone = new Promise<ScanOutcome>((resolve) => {
      resolveScan = resolve
    })

    const readers: LogReader[] = [
      {
        agentId: 'opencode',
        locations: () => ['/corrupt/opencode.db'],
        async scan() {
          throw new Error('SQLITE_NOTADB: file is not a database')
        },
      },
      {
        agentId: 'claude-code',
        locations: () => ['/missing/claude'],
        async scan() {
          return false
        },
      },
      {
        agentId: 'codex',
        locations: () => ['/empty/codex'],
        async scan() {
          return true
        },
      },
    ]

    const handle = startUsageService(dbFile, readers, (message) => {
      replies.push(message)
      if (message.type === 'ready') resolveReady()
      if (message.type === 'result' && message.id === 1) {
        resolveScan(message.value as ScanOutcome)
      }
    })

    try {
      await ready
      handle({
        id: 1,
        op: 'scan',
        agents: ['opencode', 'claude-code', 'codex'],
        envs: {},
        home: root,
        platform: process.platform,
      })

      const outcome = await scanDone
      expect(outcome.cancelled).toBe(false)
      expect(outcome.results).toEqual([
        { agentId: 'opencode', found: null, error: 'SQLITE_NOTADB: file is not a database' },
        { agentId: 'claude-code', found: false, error: null },
        { agentId: 'codex', found: true, error: null },
      ])
      expect(
        replies.some(
          (msg) =>
            msg.type === 'log' &&
            msg.level === 'warn' &&
            msg.message.includes("Reading opencode's logs failed"),
        ),
      ).toBe(true)
    } finally {
      handle({ id: 2, op: 'close' })
    }
  })

  it('keeps Kettu usage in computer scope when OpenCode SQLite scan fails with no imported log rows', async () => {
    const root = tempDir()
    const home = path.join(root, 'home')
    const xdgData = path.join(root, 'xdg-data')
    const corruptDb = path.join(xdgData, 'opencode', 'opencode.db')
    mkdirSync(path.dirname(corruptDb), { recursive: true })
    writeFileSync(corruptDb, 'not a valid sqlite database', 'utf8')

    const dayStart = Date.UTC(2026, 11, 18, 0, 0, 0)
    const dayEnd = Date.UTC(2026, 11, 19, 0, 0, 0)
    const dbFile = path.join(root, 'state', 'usage.db')
    const readers = [opencodeReader]
    const store = new UsageStore({
      file: dbFile,
      createWorker: (file) => inUsageWorker(file, readers),
      log: () => {},
      onChanged: () => {},
      onProgress: () => {},
      onStatus: () => {},
    })
    const manager = new UsageManager({
      store,
      readers,
      fromComputer: true,
      platform: process.platform,
      home,
      env: async () => ({ XDG_DATA_HOME: xdgData }),
      isScratch: () => false,
      log: () => {},
      changed: () => {},
      status: () => {},
    })

    try {
      await store.ready
      await store.write([
        makeRow({
          key: 'ob:oc-s1:t1:gpt-5.4',
          source: 'kettu',
          agentId: 'opencode',
          model: 'gpt-5.4',
          input: 2500,
          output: 500,
        }),
      ])

      await manager.sync()

      const status = manager.status().logs.find((item) => item.agentId === 'opencode')
      expect(status?.found).toBeNull()
      expect(status?.rows).toBe(0)
      expect(status?.error).toBeTruthy()

      expect(manager.sources('computer').opencode).toBe('kettu')

      const summary = await manager.summary([dayStart, dayEnd], dayStart, dayEnd, 'computer')
      expect(summary.sources.opencode).toBe('kettu')
      expect(summary.days).toHaveLength(1)
      expect(summary.days[0]).toMatchObject({
        agentId: 'opencode',
        input: 2500,
        output: 500,
      })

      const total = await manager.total(dayStart, dayEnd)
      expect(total.total).toBe(3000)
      expect(total.byAgent.opencode).toBe(3000)
    } finally {
      await manager.close()
    }
  })

  it('keeps Kettu usage while a found log folder has given no usage rows', async () => {
    const root = tempDir()
    const home = path.join(root, 'home')
    const projects = path.join(home, '.claude', 'projects', '-repo-demo')
    mkdirSync(projects, { recursive: true })
    // A transcript whose usage is all zeros, as some agents write for their own models.
    writeFileSync(
      path.join(projects, 'zero.jsonl'),
      JSON.stringify({
        type: 'assistant',
        timestamp: '2026-12-18T12:00:00.000Z',
        sessionId: 'sess-zero',
        message: { id: 'msg_zero', model: 'claude-sonnet-4-6', usage: { input_tokens: 0 } },
      }) + '\n',
      'utf8',
    )
    const dayStart = Date.UTC(2026, 11, 18, 0, 0, 0)
    const dayEnd = Date.UTC(2026, 11, 19, 0, 0, 0)
    const readers = [claudeReader]
    const store = new UsageStore({
      file: path.join(root, 'state', 'usage.db'),
      createWorker: (file) => inUsageWorker(file, readers),
      log: () => {},
      onChanged: () => {},
      onProgress: () => {},
      onStatus: () => {},
    })
    const manager = new UsageManager({
      store,
      readers,
      fromComputer: true,
      platform: process.platform,
      home,
      env: async () => ({}),
      isScratch: () => false,
      log: () => {},
      changed: () => {},
      status: () => {},
      timings: { enableWatcher: false },
    })

    try {
      await store.ready
      await store.write([
        makeRow({ key: 'ob:k1:t1:claude-sonnet-4-6', source: 'kettu', agentId: 'claude-code' }),
      ])
      await manager.sync()

      expect(manager.status().logs.find((l) => l.agentId === 'claude-code')?.found).toBe(true)
      expect(manager.sources('computer')['claude-code']).toBe('kettu')
      expect((await manager.total(dayStart, dayEnd)).byAgent['claude-code']).toBe(1200)

      writeFileSync(
        path.join(projects, 'real.jsonl'),
        JSON.stringify({
          type: 'assistant',
          timestamp: '2026-12-18T12:00:00.000Z',
          sessionId: 'sess-real',
          message: {
            id: 'msg_real',
            model: 'claude-sonnet-4-6',
            stop_reason: 'end_turn',
            usage: { input_tokens: 700, output_tokens: 300 },
          },
        }) + '\n',
        'utf8',
      )
      await manager.sync()

      expect(manager.sources('computer')['claude-code']).toBe('log')
      // The logs hold nothing of the turn Kettu recorded, so it counts beside them.
      expect((await manager.total(dayStart, dayEnd)).byAgent['claude-code']).toBe(1000 + 1200)
    } finally {
      await manager.close()
    }
  })

  it('falls back to Kettu after reimport failure and preserves previously imported logs on transient scan error', async () => {
    const root = tempDir()
    const home = path.join(root, 'home')
    const dayStart = Date.UTC(2026, 11, 18, 0, 0, 0)
    const dayEnd = Date.UTC(2026, 11, 19, 0, 0, 0)
    const at = Date.UTC(2026, 11, 18, 12, 0, 0)

    let mode: 'ok' | 'error' = 'ok'
    const flakyReader: LogReader = {
      agentId: 'claude-code',
      locations: () => [path.join(home, '.claude', 'projects')],
      async scan(context) {
        if (mode === 'error') throw new Error('EACCES: permission denied')
        context.commit(
          [
            makeRow({
              key: 'claude:msg-1',
              source: 'log',
              agentId: 'claude-code',
              at,
              input: 5000,
              output: 600,
            }),
          ],
          {
            id: 'claude:file-1',
            agentId: 'claude-code',
            size: 100,
            mtimeNs: 100n,
            offset: 100,
            tail: null,
            state: null,
          },
        )
        return true
      },
    }

    const dbFile = path.join(root, 'state', 'usage.db')
    const store = new UsageStore({
      file: dbFile,
      createWorker: (file) => inUsageWorker(file, [flakyReader]),
      log: () => {},
      onChanged: () => {},
      onProgress: () => {},
      onStatus: () => {},
    })
    const manager = new UsageManager({
      store,
      readers: [flakyReader],
      fromComputer: true,
      platform: process.platform,
      home,
      env: async () => ({}),
      isScratch: () => false,
      log: () => {},
      changed: () => {},
      status: () => {},
    })

    try {
      await store.ready
      await store.write([
        makeRow({
          key: 'ob:cc-s1:t1:claude-sonnet-4-6',
          source: 'kettu',
          agentId: 'claude-code',
          at,
          input: 1200,
          output: 300,
        }),
      ])

      // Initial healthy scan imports log rows and counts from 'log'.
      await manager.sync()
      expect(manager.sources('computer')['claude-code']).toBe('log')
      expect(manager.status().logs[0]).toMatchObject({
        agentId: 'claude-code',
        found: true,
        rows: 1,
        error: null,
      })

      // A transient scan failure while log rows are still stored keeps counting existing logs.
      mode = 'error'
      await manager.sync()
      expect(manager.status().logs[0]).toMatchObject({
        agentId: 'claude-code',
        found: null,
        rows: 1,
        error: 'EACCES: permission denied',
      })
      expect(manager.sources('computer')['claude-code']).toBe('log')
      const duringTransientError = await manager.summary(
        [dayStart, dayEnd],
        dayStart,
        dayEnd,
        'computer',
      )
      expect(duringTransientError.days[0]).toMatchObject({
        agentId: 'claude-code',
        input: 5000,
        output: 600,
      })

      // After reimport clears log rows and the scan still fails, computer scope falls back to Kettu.
      await manager.reimport('claude-code')
      expect(manager.status().logs[0]).toMatchObject({
        agentId: 'claude-code',
        found: null,
        rows: 0,
        error: 'EACCES: permission denied',
      })
      expect(manager.sources('computer')['claude-code']).toBe('kettu')
      const afterFailedReimport = await manager.summary(
        [dayStart, dayEnd],
        dayStart,
        dayEnd,
        'computer',
      )
      expect(afterFailedReimport.days).toHaveLength(1)
      expect(afterFailedReimport.days[0]).toMatchObject({
        agentId: 'claude-code',
        input: 1200,
        output: 300,
      })

      // Once permissions recover, a subsequent scan restores found: true and log usage.
      mode = 'ok'
      await manager.sync()
      expect(manager.status().logs[0]).toMatchObject({
        agentId: 'claude-code',
        found: true,
        rows: 1,
        error: null,
      })
      expect(manager.sources('computer')['claude-code']).toBe('log')
    } finally {
      await manager.close()
    }
  })

  it('preserves normal scan behavior for missing logs, empty logs, and populated logs', async () => {
    const root = tempDir()
    const home = path.join(root, 'home')
    const dayStart = Date.UTC(2026, 11, 18, 0, 0, 0)
    const dayEnd = Date.UTC(2026, 11, 19, 0, 0, 0)
    const at = Date.UTC(2026, 11, 18, 12, 0, 0)

    const missingReader: LogReader = {
      agentId: 'claude-code',
      locations: () => [path.join(home, '.claude', 'projects')],
      async scan() {
        return false
      },
    }
    const emptyLogReader: LogReader = {
      agentId: 'codex',
      locations: () => [path.join(home, '.codex', 'sessions')],
      async scan() {
        return true
      },
    }
    const populatedReader: LogReader = {
      agentId: 'pi',
      locations: () => [path.join(home, '.pi', 'sessions')],
      async scan(context) {
        context.commit(
          [
            makeRow({
              key: 'pi:msg-1',
              source: 'log',
              agentId: 'pi',
              at,
              input: 4000,
              output: 800,
            }),
          ],
          {
            id: 'pi:file-1',
            agentId: 'pi',
            size: 50,
            mtimeNs: 50n,
            offset: 50,
            tail: null,
            state: null,
          },
        )
        return true
      },
    }

    const readers = [missingReader, emptyLogReader, populatedReader]
    const dbFile = path.join(root, 'state', 'usage.db')
    const store = new UsageStore({
      file: dbFile,
      createWorker: (file) => inUsageWorker(file, readers),
      log: () => {},
      onChanged: () => {},
      onProgress: () => {},
      onStatus: () => {},
    })
    const manager = new UsageManager({
      store,
      readers,
      fromComputer: true,
      platform: process.platform,
      home,
      env: async () => ({}),
      isScratch: () => false,
      log: () => {},
      changed: () => {},
      status: () => {},
    })

    try {
      await store.ready
      await store.write([
        makeRow({
          key: 'ob:c:1',
          source: 'kettu',
          agentId: 'claude-code',
          at,
          input: 700,
          output: 100,
        }),
        makeRow({ key: 'ob:x:1', source: 'kettu', agentId: 'codex', at, input: 800, output: 100 }),
        makeRow({ key: 'ob:p:1', source: 'kettu', agentId: 'pi', at, input: 900, output: 100 }),
      ])

      await manager.sync()

      const byStatus = Object.fromEntries(
        manager.status().logs.map((entry) => [entry.agentId, entry]),
      ) as Record<AgentId, ReturnType<UsageManager['status']>['logs'][number]>

      expect(byStatus['claude-code']).toMatchObject({ found: false, rows: 0, error: null })
      expect(byStatus.codex).toMatchObject({ found: true, rows: 0, error: null })
      expect(byStatus.pi).toMatchObject({ found: true, rows: 1, error: null })

      // A found folder without usage rows keeps Kettu's own record counting.
      expect(manager.sources('computer')).toMatchObject({
        'claude-code': 'kettu',
        codex: 'kettu',
        pi: 'log',
      })

      const summary = await manager.summary([dayStart, dayEnd], dayStart, dayEnd, 'computer')
      const byAgent = Object.fromEntries(summary.days.map((d) => [d.agentId, d]))
      expect(byAgent['claude-code']).toMatchObject({ input: 700, output: 100 })
      expect(byAgent.codex).toMatchObject({ input: 800, output: 100 })
      expect(byAgent.pi).toMatchObject({ input: 4000, output: 800 })
    } finally {
      await manager.close()
    }
  })
})

describe('UsageManager scan queue (#8706)', () => {
  /** A manager over a store whose scans finish only when told to. */
  function harness() {
    const scans: { agents: AgentId[]; finish(): Promise<void> }[] = []
    let cancelRunning = (): void => {}
    const settle = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0))
    const store = {
      ready: Promise.resolve('ok'),
      stats: async () => [],
      cancel: async () => cancelRunning(),
      scan: ({ agents }: { agents: AgentId[] }) =>
        new Promise<ScanOutcome>((resolve) => {
          const end = (cancelled: boolean): void =>
            resolve({
              cancelled,
              results: cancelled
                ? []
                : agents.map((agentId) => ({ agentId, found: true, error: null })),
            })
          cancelRunning = () => end(true)
          scans.push({
            agents,
            finish: () => {
              end(false)
              return settle()
            },
          })
        }),
    } as unknown as UsageStore
    const home = tempDir()
    const manager = new UsageManager({
      store,
      readers: (['claude-code', 'codex', 'opencode'] as const).map((agentId) => ({
        agentId,
        locations: () => [path.join(home, agentId)],
        scan: async () => true,
      })),
      fromComputer: true,
      platform: process.platform,
      home,
      env: async () => ({}),
      isScratch: () => false,
      log: () => {},
      changed: () => {},
      status: () => {},
    })
    const started = (count: number) => expect.poll(() => scans.length).toBe(count)
    return { manager, scans, settle, started }
  }
  const ALL = ['claude-code', 'codex', 'opencode']

  it('follows a running partial scan with one full scan, however many ask', async () => {
    const { manager, scans, started } = harness()
    const partial = manager.syncAgents(['codex'])
    await started(1)
    let synced = false
    const full = Promise.all([manager.sync(), manager.sync()]).then(() => {
      synced = true
    })
    const covered = manager.syncAgents(['opencode'])
    await scans[0]!.finish()
    await started(2)
    expect(synced).toBe(false)
    expect(scans.map((scan) => scan.agents)).toEqual([['codex'], ALL])
    await scans[1]!.finish()
    await Promise.all([partial, full, covered])
    expect(scans).toHaveLength(2)
    manager.stop()
  })

  it('widens a waiting partial scan to a full one', async () => {
    const { manager, scans, started } = harness()
    const running = manager.syncAgents(['codex'])
    await started(1)
    const waiting = manager.syncAgents(['claude-code'])
    const full = manager.sync()
    await scans[0]!.finish()
    await started(2)
    expect(scans[1]!.agents).toEqual(ALL)
    await scans[1]!.finish()
    await Promise.all([running, waiting, full])
    expect(scans).toHaveLength(2)
    manager.stop()
  })

  it('joins full scans to a running full scan, with a partial one waiting or not', async () => {
    const { manager, scans, started } = harness()
    const first = manager.sync()
    await started(1)
    const second = manager.sync()
    const partial = manager.syncAgents(['codex'])
    const third = manager.sync()
    await scans[0]!.finish()
    await started(2)
    expect(scans.map((scan) => scan.agents)).toEqual([ALL, ['codex']])
    await scans[1]!.finish()
    await Promise.all([first, second, partial, third])
    expect(scans).toHaveLength(2)
    manager.stop()
  })

  it('runs a full scan after a cancelled one, and none while turned off', async () => {
    const { manager, scans, settle, started } = harness()
    const first = manager.sync()
    await started(1)
    const waiting = manager.syncAgents(['codex'])
    manager.setFromComputer(false)
    manager.setFromComputer(true)
    await started(2)
    expect(scans[1]!.agents).toEqual(ALL)
    const queued = manager.syncAgents(['codex'])
    manager.setFromComputer(false)
    await Promise.all([first, waiting, queued])
    await settle()
    expect(scans).toHaveLength(2)
    manager.stop()
  })
})
