import { describe, expect, it, vi } from 'vitest'
import type { SessionSummary } from '@shared/agent-host'
import {
  FAILED_RUN_STATUSES,
  RECENT_RUNS,
  runDigest,
  WORKING_RUNS,
  type Routine,
  type RoutineRun,
  type RoutineView,
} from '@shared/routines'
import type { JsonFile, RoutinesFile } from '../storage'
import type { ThreadStore } from '../threads/store'
import type { RoutineCallName, RoutineCalls, RoutineRunStats } from './calls'
import type { RoutineSessions, RoutineSessionStart, RunTurnResult } from './hooks'
import { RoutinesManager, type RoutineRunClaim } from './manager'

const R1 = 'r-000000000001'
const R2 = 'r-000000000002'
const R3 = 'r-000000000003'
const R4 = 'r-000000000004'
const NOW = Date.UTC(2026, 10, 25, 12, 0)
const ACTIVE = new Set<RoutineRun['status']>(['queued', 'starting', 'running', 'waiting'])

const ENDED: RunTurnResult = {
  stopReason: 'end_turn',
  error: null,
  output: 'Done',
  usage: null,
  changedFiles: [],
}

function makeRoutine(id: string, overrides?: Partial<Routine>): Routine {
  return {
    id,
    name: `Routine ${id.slice(-1)}`,
    prompt: 'Check status',
    agentId: 'claude-code',
    projectPath: '/p',
    options: [],
    trigger: { kind: 'schedule', schedule: { kind: 'weekly', days: [1], time: '09:00' } },
    scope: { level: 'read', web: false },
    timeLimitMinutes: 60,
    keptRunSessions: 100,
    enabled: true,
    createdAt: NOW,
    updatedAt: NOW,
    checkedThrough: NOW,
    ...overrides,
  }
}

function makeRun(id: string, routineId: string, overrides?: Partial<RoutineRun>): RoutineRun {
  return {
    id,
    routineId,
    trigger: 'manual',
    scheduledFor: null,
    count: 1,
    status: 'starting',
    reason: null,
    sessionId: null,
    startedAt: NOW - 2_000,
    endedAt: null,
    workingMs: 0,
    stopReason: null,
    error: null,
    output: null,
    usage: null,
    changedFiles: [],
    seen: false,
    ...overrides,
  }
}

async function settle(): Promise<void> {
  for (let i = 0; i < 20; i++) await new Promise((done) => setImmediate(done))
}

class FakeRuns {
  readonly runs = new Map<string, RoutineRun>()
  readonly puts: RoutineRun[] = []
  activeError: Error | null = null

  seed(...runs: RoutineRun[]): void {
    for (const run of runs) this.runs.set(run.id, { ...run, changedFiles: [...run.changedFiles] })
  }

  async routine<K extends RoutineCallName>(
    name: K,
    params: RoutineCalls[K]['params'],
  ): Promise<RoutineCalls[K]['result']> {
    await Promise.resolve()
    const of = (routineId: string): RoutineRun[] =>
      [...this.runs.values()].filter((run) => run.routineId === routineId)
    switch (name) {
      case 'active': {
        if (this.activeError) throw this.activeError
        return [...this.runs.values()]
          .filter((run) => ACTIVE.has(run.status))
          .map((run) => ({
            ...run,
            changedFiles: [...run.changedFiles],
          })) as RoutineCalls[K]['result']
      }
      case 'put': {
        const { run } = params as RoutineCalls['put']['params']
        const copy: RoutineRun = { ...run, changedFiles: [...run.changedFiles] }
        this.runs.set(run.id, copy)
        this.puts.push(copy)
        return { seq: this.runs.size } as RoutineCalls[K]['result']
      }
      case 'stats': {
        const runs = of((params as RoutineCalls['stats']['params']).routineId)
        const stats: RoutineRunStats = {
          runs: runs.length,
          sessions: runs.filter((run) => run.sessionId !== null).length,
          unseenFailed: runs.filter((run) => !run.seen && FAILED_RUN_STATUSES.includes(run.status))
            .length,
          unseenEnded: runs.filter((run) => !run.seen && !ACTIVE.has(run.status)).length,
          last: runs.at(-1) ?? null,
          active: runs.find((run) => ACTIVE.has(run.status)) ?? null,
          recent: runs.slice(-RECENT_RUNS).reverse().map(runDigest),
        }
        return stats as RoutineCalls[K]['result']
      }
      case 'beyond':
        return [] as RoutineCalls[K]['result']
      case 'clearSession':
        return [] as RoutineCalls[K]['result']
      case 'page':
        return { runs: [], older: null } as RoutineCalls[K]['result']
      case 'markSeen':
        return [] as RoutineCalls[K]['result']
      case 'deliver':
        return null as RoutineCalls[K]['result']
      case 'remove':
        return null as RoutineCalls[K]['result']
    }
  }
}

function setup(overrides?: {
  routines?: Routine[]
  threads?: ThreadStore | null
  now?: number
  timings?: { minuteMs: number }
  timeZone?: () => string
  onCancel?: (sessionId: string, manager: RoutinesManager) => Promise<void> | void
}) {
  const store = new FakeRuns()
  const saved: RoutinesFile[] = []
  const file = {
    status: 'ok' as const,
    backupPath: null,
    load: async () => ({
      version: 1 as const,
      routines: (overrides?.routines ?? [makeRoutine(R1)]).map((r) => structuredClone(r)),
    }),
    save: (data: RoutinesFile) => saved.push(structuredClone(data)),
    flush: async () => {},
    flushWritten: async () => true,
  } as unknown as JsonFile<RoutinesFile>
  let now = overrides?.now ?? NOW
  let timer: (() => void) | null = null
  const createdRuns: RoutineSessionStart[] = []
  const cancelledSessions: string[] = []
  const workingEvents: boolean[] = []
  const attention: { kind: string; sessionId: string; body: string }[] = []
  const shown = new Map<string, RoutineView>()
  const live = new Set<string>()
  let seq = 0
  let createGate: Promise<void> = Promise.resolve()

  const sessions: RoutineSessions = {
    createRun: async (params) => {
      createdRuns.push(params)
      await createGate
      const id = `s-${++seq}`
      live.add(id)
      manager.hooks.sessionCreated(id, params.routine)
      return { id, branch: null } as SessionSummary
    },
    cancel: async (sessionId) => {
      cancelledSessions.push(sessionId)
      await overrides?.onCancel?.(sessionId, manager)
    },
    delete: async (sessionId) => {
      live.delete(sessionId)
      manager.hooks.sessionGone(sessionId)
    },
    has: (sessionId) => live.has(sessionId),
    runHold: () => null,
    settledRunHold: async () => null,
    summary: () => null,
  }

  const manager: RoutinesManager = new RoutinesManager({
    userDataPath: '/data',
    file,
    threads:
      overrides && 'threads' in overrides
        ? (overrides.threads ?? null)
        : (store as unknown as ThreadStore),
    sessions,
    agents: {
      limits: () => [],
      modelOption: () => undefined,
      readLimits: async () => {},
      name: () => 'Claude Code',
    },
    ...(overrides?.timings ? { timings: overrides.timings } : {}),
    ...(overrides?.timeZone ? { timeZone: overrides.timeZone } : {}),
    log: () => {},
    events: {
      changed: (view) => shown.set(view.id, view),
      removed: (routineId) => shown.delete(routineId),
      run: () => {},
      working: (working) => workingEvents.push(working),
      attention: (kind, sessionId, _title, body) => attention.push({ kind, sessionId, body }),
      paused: () => {},
    },
    resolveProject: async (folder) => folder,
    clock: {
      now: () => now,
      setTimeout: (callback) => {
        timer = callback
        return 1
      },
      clearTimeout: () => {
        timer = null
      },
    },
  })

  const holdCreate = (): (() => void) => {
    let release!: () => void
    createGate = new Promise<void>((done) => {
      release = done
    })
    return release
  }

  const advance = (at: number): void => {
    now = at
    const fire = timer
    timer = null
    fire?.()
  }

  return {
    manager,
    store,
    saved,
    createdRuns,
    cancelledSessions,
    workingEvents,
    attention,
    shown,
    live,
    holdCreate,
    advance,
    setNow: (at: number) => {
      now = at
    },
  }
}

describe('RoutinesManager native startup claim reconciliation', () => {
  it('adopts fresh starting claim without persisting twice and interrupts others', async () => {
    const h = setup({ routines: [makeRoutine(R1), makeRoutine(R2), makeRoutine(R3)] })
    h.store.seed(
      makeRun('run-claim-1', R1, { status: 'starting', startedAt: NOW - 3_000 }),
      makeRun('run-leftover-1', R2, { status: 'running', sessionId: 's-old' }),
      makeRun('run-leftover-2', R3, { status: 'starting', startedAt: NOW - 1_000 }),
    )
    const releaseCreate = h.holdCreate()

    await h.manager.load({ deferActiveReconcile: true })
    await h.manager.reconcileActiveRuns([{ runId: 'run-claim-1', routineId: R1 }])
    await settle()

    expect(h.store.runs.get('run-leftover-1')?.status).toBe('interrupted')
    expect(h.store.runs.get('run-leftover-1')?.endedAt).toBe(NOW)
    expect(h.store.runs.get('run-leftover-2')?.status).toBe('interrupted')
    expect(h.store.puts.filter((run) => run.id === 'run-claim-1')).toEqual([])
    expect(h.createdRuns).toHaveLength(1)
    expect(h.createdRuns[0]?.routine).toMatchObject({ runId: 'run-claim-1', routineId: R1 })
    expect(h.workingEvents).toEqual([true])

    releaseCreate()
    await settle()
    const sid = [...h.live][0]!
    expect(h.store.runs.get('run-claim-1')?.sessionId).toBe(sid)
    expect(h.store.runs.get('run-claim-1')?.startedAt).toBe(NOW - 3_000)

    h.manager.hooks.turnStarted(sid)
    h.manager.hooks.turnEnded(sid, ENDED)
    await settle()
    expect(h.store.runs.get('run-claim-1')?.status).toBe('succeeded')
  })

  it('rejects invalid, non-fresh, launched, unknown, and duplicate claims', async () => {
    const h = setup({ routines: [makeRoutine(R1), makeRoutine(R2)] })
    h.store.seed(
      makeRun('run-valid', R1, { status: 'starting', startedAt: NOW - 1_000 }),
      makeRun('run-dup-routine', R1, { status: 'queued', startedAt: null }),
      makeRun('run-wrong-routine', R2, { status: 'starting', startedAt: NOW - 1_000 }),
      makeRun('run-running', R2, { status: 'running', startedAt: NOW - 1_000 }),
      makeRun('run-waiting', R2, { status: 'waiting', startedAt: NOW - 1_000 }),
      makeRun('run-has-session', R2, { status: 'starting', sessionId: 's-already' }),
      makeRun('run-stale', R2, { status: 'starting', startedAt: NOW - 11 * 60_000 }),
      makeRun('run-future', R2, { status: 'starting', startedAt: NOW + 120_000 }),
      makeRun('run-dirty-ms', R2, { status: 'starting', workingMs: 100 }),
      makeRun('run-dirty-out', R2, { status: 'starting', output: 'partial' }),
      makeRun('run-dirty-files', R2, { status: 'starting', changedFiles: ['a.ts'] }),
      makeRun('run-queued-started', R2, { status: 'queued', startedAt: NOW - 500 }),
      makeRun('run-unknown', 'r-999999999999', { status: 'starting', startedAt: NOW - 1_000 }),
      makeRun('run-conflict', R2, { status: 'starting', startedAt: NOW - 1_000 }),
    )
    const claims: RoutineRunClaim[] = [
      { runId: 'run-valid', routineId: R1 },
      { runId: 'run-dup-routine', routineId: R1 },
      { runId: 'run-wrong-routine', routineId: R1 },
      { runId: 'run-running', routineId: R2 },
      { runId: 'run-waiting', routineId: R2 },
      { runId: 'run-has-session', routineId: R2 },
      { runId: 'run-stale', routineId: R2 },
      { runId: 'run-future', routineId: R2 },
      { runId: 'run-dirty-ms', routineId: R2 },
      { runId: 'run-dirty-out', routineId: R2 },
      { runId: 'run-dirty-files', routineId: R2 },
      { runId: 'run-queued-started', routineId: R2 },
      { runId: 'run-unknown', routineId: 'r-999999999999' },
      { runId: 'run-conflict', routineId: R2 },
      { runId: 'run-conflict', routineId: R1 },
    ]

    await h.manager.load({ deferActiveReconcile: true })
    await h.manager.reconcileActiveRuns(claims)
    await settle()

    expect(h.createdRuns.map((call) => call.routine.runId)).toEqual(['run-valid'])
    for (const [id, run] of h.store.runs) {
      if (id === 'run-valid') expect(run.status).toBe('running')
      else expect(run.status).toBe('interrupted')
    }
  })

  it('respects WORKING_RUNS, drains queued-only claims, and ignores repeats', async () => {
    const h = setup({
      routines: [makeRoutine(R1), makeRoutine(R2), makeRoutine(R3), makeRoutine(R4)],
    })
    h.store.seed(
      makeRun('run-old', R4, { status: 'running', sessionId: 's-stale' }),
      makeRun('run-q1', R1, { status: 'queued', startedAt: null }),
      makeRun('run-q2', R2, { status: 'queued', startedAt: null }),
      makeRun('run-q3', R3, { status: 'queued', startedAt: null }),
    )
    const claims: RoutineRunClaim[] = [
      { runId: 'run-q1', routineId: R1 },
      { runId: 'run-q2', routineId: R2 },
      { runId: 'run-q3', routineId: R3 },
    ]
    const releaseCreate = h.holdCreate()

    await h.manager.load({ deferActiveReconcile: true })
    await h.manager.reconcileActiveRuns(claims)
    await settle()

    expect(WORKING_RUNS).toBe(2)
    expect(h.store.runs.get('run-old')?.status).toBe('interrupted')
    expect(h.createdRuns.map((call) => call.routine.runId)).toEqual(['run-q1', 'run-q2'])
    expect(h.store.puts.filter((run) => run.id === 'run-q1').map((run) => run.status)).toEqual([
      'starting',
    ])
    expect(h.store.puts.filter((run) => run.id === 'run-q2').map((run) => run.status)).toEqual([
      'starting',
    ])
    expect(h.store.puts.filter((run) => run.id === 'run-q3')).toEqual([])
    expect(h.store.runs.get('run-q3')?.status).toBe('queued')

    // Repeated reconciliation must not duplicate live runs, queue entries, or interrupt them.
    await h.manager.reconcileActiveRuns(claims)
    await h.manager.reconcileActiveRuns()
    await settle()
    expect(h.createdRuns.map((call) => call.routine.runId)).toEqual(['run-q1', 'run-q2'])
    expect(h.store.runs.get('run-q3')?.status).toBe('queued')

    releaseCreate()
    await settle()
    const firstSession = h.store.runs.get('run-q1')!.sessionId!
    h.manager.hooks.turnStarted(firstSession)
    h.manager.hooks.turnEnded(firstSession, ENDED)
    await settle()

    expect(h.createdRuns.map((call) => call.routine.runId)).toEqual(['run-q1', 'run-q2', 'run-q3'])
    expect(h.store.runs.get('run-q3')?.status).toBe('running')

    // Excess claimed starting runs beyond WORKING_RUNS are demoted to queued until a slot frees.
    const hCap = setup({ routines: [makeRoutine(R1), makeRoutine(R2), makeRoutine(R3)] })
    hCap.store.seed(
      makeRun('run-s1', R1, { status: 'starting', startedAt: NOW - 1_000 }),
      makeRun('run-s2', R2, { status: 'starting', startedAt: NOW - 1_000 }),
      makeRun('run-s3', R3, { status: 'starting', startedAt: NOW - 1_000 }),
    )
    const releaseCap = hCap.holdCreate()
    await hCap.manager.load({ deferActiveReconcile: true })
    await hCap.manager.reconcileActiveRuns([
      { runId: 'run-s1', routineId: R1 },
      { runId: 'run-s2', routineId: R2 },
      { runId: 'run-s3', routineId: R3 },
    ])
    await settle()
    expect(hCap.createdRuns.map((call) => call.routine.runId)).toEqual(['run-s1', 'run-s2'])
    expect(hCap.store.puts.filter((run) => run.id === 'run-s1')).toEqual([])
    expect(hCap.store.puts.filter((run) => run.id === 'run-s2')).toEqual([])
    expect(hCap.store.runs.get('run-s3')?.status).toBe('queued')
    releaseCap()
    await settle()
  })

  it('adds no extra hold beyond routineHoldOf and preserves permissions and timers', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const ownerRoutine = makeRoutine(R1, {
        scope: { level: 'commands', web: true },
        permissionMode: 'full-access',
        readRoots: ['/extra'],
        timeLimitMinutes: 15,
      })
      const heldRoutine = makeRoutine(R2, {
        scope: { level: 'commands', web: true },
        permissionMode: 'full-access',
        hold: { outside: true, level: 'read' },
        startedOutside: true,
        timeLimitMinutes: 60,
      })
      const h = setup({
        routines: [ownerRoutine, heldRoutine],
        timings: { minuteMs: 100 },
        onCancel: (sessionId, manager) => {
          manager.hooks.turnEnded(sessionId, {
            stopReason: 'cancelled',
            error: null,
            output: null,
            usage: null,
            changedFiles: [],
          })
        },
      })
      // 10 of 15 scaled minutes already elapsed on ownerRoutine -> 500ms remain.
      h.store.seed(
        makeRun('run-owner', R1, { status: 'starting', startedAt: NOW - 10 * 100 }),
        makeRun('run-held', R2, { status: 'starting', startedAt: NOW - 100 }),
      )

      await h.manager.load({ deferActiveReconcile: true })
      await h.manager.reconcileActiveRuns([
        { runId: 'run-owner', routineId: R1 },
        { runId: 'run-held', routineId: R2 },
      ])
      await settle()

      const ownerCall = h.createdRuns.find((call) => call.routine.runId === 'run-owner')!
      const heldCall = h.createdRuns.find((call) => call.routine.runId === 'run-held')!
      expect(ownerCall.startedOutside).toBeUndefined()
      expect(ownerCall.routine.outside).toBeUndefined()
      expect(ownerCall.scope).toEqual({ level: 'commands', web: true })
      expect(ownerCall.permissionMode).toBe('full-access')
      expect(ownerCall.readRoots).toEqual(['/extra'])

      expect(heldCall.startedOutside).toBe(true)
      expect(heldCall.routine.outside).toBe('read')
      expect(heldCall.scope).toEqual({ level: 'read', web: true })
      expect(heldCall.permissionMode).toBe('ask')

      // Approvals work normally on adopted sessions.
      const heldSid = h.store.runs.get('run-held')!.sessionId!
      h.manager.hooks.turnStarted(heldSid)
      h.manager.hooks.waiting(heldSid, true, 'Run command')
      await settle()
      expect(h.store.runs.get('run-held')?.status).toBe('waiting')
      expect(h.attention.some((a) => a.kind === 'permission' && a.sessionId === heldSid)).toBe(true)
      h.manager.hooks.waiting(heldSid, false)
      await settle()
      expect(h.store.runs.get('run-held')?.status).toBe('running')

      // Wall-clock timeout respects the original Rust startedAt (500ms left, not 1500ms).
      const ownerSid = h.store.runs.get('run-owner')!.sessionId!
      h.manager.hooks.turnStarted(ownerSid)
      await settle()
      h.setNow(NOW + 400)
      await vi.advanceTimersByTimeAsync(400)
      await settle()
      expect(h.cancelledSessions).toEqual([])
      expect(h.store.runs.get('run-owner')?.status).toBe('running')

      h.setNow(NOW + 550)
      await vi.advanceTimersByTimeAsync(150)
      await settle()
      expect(h.cancelledSessions).toEqual([ownerSid])
      expect(h.store.runs.get('run-owner')?.status).toBe('timed_out')
    } finally {
      vi.clearAllTimers()
      vi.useRealTimers()
    }
  })

  it('does not re-trigger missed instants or prematurely disable once routines', async () => {
    const startAt = Date.UTC(2026, 10, 25, 10, 0)
    const nowAt = Date.UTC(2026, 10, 25, 10, 25)
    const recurring = makeRoutine(R1, {
      trigger: { kind: 'schedule', schedule: { kind: 'every', minutes: 10, from: startAt } },
      checkedThrough: startAt,
    })
    const once = makeRoutine(R2, {
      trigger: {
        kind: 'schedule',
        schedule: { kind: 'once', at: '2026-11-25T10:15', timeZone: 'UTC' },
      },
      checkedThrough: Date.UTC(2026, 10, 25, 10, 15),
    })
    const h = setup({ routines: [recurring, once], now: nowAt, timeZone: () => 'UTC' })
    h.store.seed(
      makeRun('run-catchup', R1, {
        trigger: 'catch-up',
        scheduledFor: startAt + 10 * 60_000,
        count: 2,
        status: 'starting',
        startedAt: nowAt - 1_000,
      }),
      makeRun('run-once', R2, {
        trigger: 'schedule',
        scheduledFor: Date.UTC(2026, 10, 25, 10, 15),
        count: 1,
        status: 'starting',
        startedAt: nowAt - 1_000,
      }),
    )

    await h.manager.load({ deferActiveReconcile: true })
    await h.manager.reconcileActiveRuns([
      { runId: 'run-catchup', routineId: R1 },
      { runId: 'run-once', routineId: R2 },
    ])
    h.manager.start()
    await settle()

    // Scheduler must not record an overlap skip or start duplicate runs for 10:10 / 10:20 / 10:15.
    expect([...h.store.runs.keys()].sort()).toEqual(['run-catchup', 'run-once'])
    expect(h.createdRuns.map((call) => call.routine.runId)).toEqual(['run-catchup', 'run-once'])

    // Once disables after completion; recurring triggers next only at 10:30.
    const catchupSid = h.store.runs.get('run-catchup')!.sessionId!
    const onceSid = h.store.runs.get('run-once')!.sessionId!
    h.manager.hooks.turnStarted(catchupSid)
    h.manager.hooks.turnEnded(catchupSid, ENDED)
    h.manager.hooks.turnStarted(onceSid)
    h.manager.hooks.turnEnded(onceSid, ENDED)
    await settle()

    const list = await h.manager.list()
    expect(list.routines.find((r) => r.id === R2)?.enabled).toBe(false)
    expect(list.routines.find((r) => r.id === R1)?.checkedThrough).toBe(startAt + 20 * 60_000)

    h.advance(startAt + 30 * 60_000)
    await settle()
    expect(h.createdRuns).toHaveLength(3)
    expect(h.createdRuns[2]?.routine.scheduledFor).toBe(startAt + 30 * 60_000)
  })

  it('surfaces active() failures instead of silently swallowing them', async () => {
    const h = setup({ routines: [makeRoutine(R1)] })
    h.store.activeError = Object.assign(new Error('database is locked'), { code: 'SQLITE_BUSY' })
    await h.manager.load({ deferActiveReconcile: true })

    await expect(h.manager.reconcileActiveRuns()).rejects.toThrow('database is locked')
    await expect(
      h.manager.reconcileActiveRuns([{ runId: 'run-1', routineId: R1 }]),
    ).rejects.toThrow('database is locked')

    const hNoDb = setup({ routines: [makeRoutine(R1)], threads: null })
    await hNoDb.manager.load({ deferActiveReconcile: true })
    await expect(hNoDb.manager.reconcileActiveRuns()).resolves.toBeUndefined()
    await expect(
      hNoDb.manager.reconcileActiveRuns([{ runId: 'run-1', routineId: R1 }]),
    ).rejects.toThrow()
  })
})
