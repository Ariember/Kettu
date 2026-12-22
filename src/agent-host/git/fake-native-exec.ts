// Fake native host-kernel helpers for testing managed Git/CLI execution without spawning processes.

import { classifyExecPool, type ExecPoolKind } from './exec'
import type {
  NativeExecCancel,
  NativeExecKernel,
  NativeExecOutput,
  NativeExecRequest,
} from '../native-exec'

export type FakeNativeExecCancel = NativeExecCancel & {
  cancelled: boolean
  disposed: boolean
}

export function makeNativeExecOutput(overrides: Partial<NativeExecOutput> = {}): NativeExecOutput {
  return {
    code: 0,
    signal: null,
    stdout: Buffer.alloc(0),
    stderr: Buffer.alloc(0),
    maxBufferExceeded: false,
    timedOut: false,
    spawned: true,
    cancelled: false,
    cwdMissing: false,
    spawnErrorCode: null,
    spawnErrorMessage: null,
    ...overrides,
  }
}

export function createFakeExecKernel(
  impl: (request: NativeExecRequest, cancel: FakeNativeExecCancel) => Promise<NativeExecOutput>,
): {
  kernel: NativeExecKernel
  cancels: FakeNativeExecCancel[]
  requests: NativeExecRequest[]
} {
  const cancels: FakeNativeExecCancel[] = []
  const requests: NativeExecRequest[] = []
  const kernel: NativeExecKernel = {
    createExecCancel: () => {
      const state: FakeNativeExecCancel = {
        cancelled: false,
        disposed: false,
        run(request) {
          requests.push(request)
          return impl(request, state)
        },
        cancel() {
          state.cancelled = true
        },
        dispose() {
          state.disposed = true
        },
      }
      cancels.push(state)
      return state
    },
  }
  return { kernel, cancels, requests }
}

export interface TimedExecEvent {
  kind: ExecPoolKind
  command: string
  args: string[]
  startedAt: number
  cwd?: string
}

/**
 * Simulates timed native kernel executions for Vitest fake-timer tests, enforcing
 * `request.timeoutMs` and cancellation semantics like the Rust host kernel.
 */
export function createTimedGitExecHarness(
  durationFor: (request: NativeExecRequest) => number | 'hang',
) {
  let inFlight = 0
  let maxInFlight = 0
  const inFlightByKind = { status: 0, local: 0, other: 0 }
  const maxInFlightByKind = { status: 0, local: 0, other: 0 }
  const events: TimedExecEvent[] = []
  const startedAt: number[] = []
  const requests: NativeExecRequest[] = []

  const kernel: NativeExecKernel = {
    createExecCancel() {
      let cancelled = false
      let onCancel: (() => void) | null = null
      return {
        cancel() {
          cancelled = true
          onCancel?.()
        },
        dispose() {
          cancelled = true
          onCancel?.()
        },
        run(request) {
          requests.push(request)
          if (cancelled) {
            return Promise.resolve(
              makeNativeExecOutput({ code: null, spawned: false, cancelled: true }),
            )
          }
          const pool = classifyExecPool(request.command, request.args)
          const bucket = pool === 'status' ? 'status' : pool === 'local' ? 'local' : 'other'
          inFlight += 1
          if (inFlight > maxInFlight) maxInFlight = inFlight
          inFlightByKind[bucket] += 1
          if (inFlightByKind[bucket] > maxInFlightByKind[bucket]) {
            maxInFlightByKind[bucket] = inFlightByKind[bucket]
          }
          const now = Date.now()
          startedAt.push(now)
          events.push({
            kind: pool,
            command: request.command,
            args: [...request.args],
            startedAt: now,
            cwd: request.cwd,
          })

          return new Promise<NativeExecOutput>((resolve) => {
            let settled = false
            let runTimer: ReturnType<typeof setTimeout> | undefined

            const finish = (output: NativeExecOutput): void => {
              if (settled) return
              settled = true
              onCancel = null
              if (runTimer !== undefined) clearTimeout(runTimer)
              clearTimeout(timeoutTimer)
              inFlight -= 1
              inFlightByKind[bucket] -= 1
              resolve(output)
            }

            onCancel = () => {
              finish(makeNativeExecOutput({ code: null, cancelled: true }))
            }

            const duration = durationFor(request)
            if (duration !== 'hang') {
              runTimer = setTimeout(() => {
                finish(
                  makeNativeExecOutput({
                    code: 0,
                    stdout: Buffer.from(`ok:${request.args.join(' ')}`, 'utf8'),
                  }),
                )
              }, duration)
            }
            const timeoutTimer = setTimeout(() => {
              finish(makeNativeExecOutput({ code: null, timedOut: true }))
            }, request.timeoutMs)
          })
        },
      }
    },
  }

  return {
    kernel,
    events,
    startedAt,
    requests,
    maxInFlightByKind,
    getMaxInFlight: () => maxInFlight,
  }
}
