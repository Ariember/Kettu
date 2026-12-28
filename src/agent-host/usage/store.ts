// The host's side of the usage database: a promise API over the usage worker.

import type { Worker } from 'node:worker_threads'
import type { AgentId, TurnUsage } from '@shared/thread'
import type { ClockRequest, ScanProgress, TokenParts } from '@shared/usage'
import { isDiskFullText } from '../disk-full'
import { t } from '../i18n'
import { notifyStorageWrite, type LogFn } from '../storage'
import type {
  BucketPage,
  BucketQuery,
  DbSummary,
  DbSummaryFilter,
  SourceMap,
  SourceStats,
  UsageDbStatus,
} from './db'
import type { UsageRow } from './model'
import type { ScanRequest, UsageReply, UsageRequest } from './protocol'
import type { ScanOutcome } from './service'

/** What the store needs of a worker, so tests can run the service in their own thread. */
export interface UsageWorker {
  postMessage(request: UsageRequest): void
  onMessage(listener: (reply: UsageReply) => void): void
  /** Called once when the worker stops, with the error that stopped it, if any. */
  onExit(listener: (error: Error | null) => void): void
  terminate(): Promise<unknown>
}

export type UsageWorkerFactory = (file: string) => UsageWorker

export function nodeUsageWorker(worker: Worker): UsageWorker {
  return {
    postMessage: (request) => worker.postMessage(request),
    onMessage: (listener) => worker.on('message', listener),
    onExit: (listener) => {
      let failure: Error | null = null
      worker.on('error', (error) => {
        failure = error
      })
      worker.on('exit', (code) =>
        listener(
          failure ??
            (code === 0 ? null : new Error(t('git.failure.exitCode', { code: String(code) }))),
        ),
      )
    },
    terminate: () => worker.terminate(),
  }
}

export interface UsageStoreOptions {
  file: string
  createWorker: UsageWorkerFactory
  log: LogFn
  onChanged(): void
  onProgress(progress: ScanProgress | null): void
  /** How the database opened after the worker restarted, or `unavailable` once it stays stopped. */
  onStatus(status: UsageDbStatus): void
  /** How long closing waits for the worker to fold the WAL before stopping it. */
  closeTimeoutMs?: number
}

type Pending = { resolve: (value: unknown) => void; reject: (error: Error) => void }

/** How many times a worker that stopped on its own is started again. */
const RESTARTS = 2
// Keep bursts of queries warm, but release the isolate between ten-minute log scans.
const WORKER_IDLE_MS = 150_000
type WithoutId<T> = T extends unknown ? Omit<T, 'id'> : never

export class UsageStore {
  /** How the database opened; `unavailable` when the worker never got that far. */
  readonly ready: Promise<UsageDbStatus>
  private settleReady: (status: UsageDbStatus) => void = () => {}
  private worker: UsageWorker | null
  private idleTimer: ReturnType<typeof setTimeout> | null = null
  private suspending: Promise<void> | null = null
  private status: UsageDbStatus | null = null
  private restarts = 0
  private readonly pending = new Map<number, Pending>()
  private nextId = 1
  private stopped: string | null = null
  private closing: Promise<void> | null = null

  constructor(private readonly options: UsageStoreOptions) {
    this.ready = new Promise((resolve) => {
      this.settleReady = resolve
    })
    this.worker = this.startWorker()
  }

  private startWorker(): UsageWorker {
    const { options } = this
    const worker = options.createWorker(options.file)
    worker.onMessage((reply) => {
      if (worker !== this.worker) return
      switch (reply.type) {
        case 'ready':
          if (this.restarts > 0 || (this.status !== null && this.status !== reply.status)) {
            options.onStatus(reply.status)
          }
          this.status = reply.status
          this.settleReady(reply.status)
          this.scheduleIdle()
          break
        case 'log':
          options.log(reply.level, `Usage: ${reply.message}`)
          if (reply.level === 'error' && isDiskFullText(reply.message)) {
            notifyStorageWrite(options.file, false, new Error(reply.message))
          }
          break
        case 'progress':
          options.onProgress(reply.progress)
          break
        case 'changed':
          notifyStorageWrite(options.file, true)
          options.onChanged()
          break
        case 'result':
          this.settle(reply.id)?.resolve(reply.value)
          break
        case 'error': {
          const error = new Error(reply.message)
          if (isDiskFullText(reply.message)) notifyStorageWrite(options.file, false, error)
          this.settle(reply.id)?.reject(error)
          break
        }
      }
    })
    worker.onExit((error) => {
      if (worker !== this.worker) return
      this.clearIdle()
      this.worker = null
      if (this.closing || this.suspending) {
        this.failPending('The usage worker exited before replying')
        this.settleReady('unavailable')
        return
      }
      const reason = error
        ? t('usage.workerStoppedWith', { error: error.message })
        : t('usage.workerStopped')
      // What it was doing is lost; the next scan reads from the cursors it committed.
      this.failPending(reason)
      options.onProgress(null)
      if (this.restarts < RESTARTS) {
        this.restarts++
        options.log('warn', `${reason}; starting it again`)
        this.worker = this.startWorker()
        return
      }
      options.log('error', reason)
      this.stop(reason)
      this.settleReady('unavailable')
      options.onStatus('unavailable')
    })
    return worker
  }

  private clearIdle(): void {
    if (this.idleTimer) clearTimeout(this.idleTimer)
    this.idleTimer = null
  }

  private scheduleIdle(): void {
    if (this.pending.size || this.idleTimer || this.closing || this.suspending || !this.worker)
      return
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null
      if (this.pending.size || this.closing || !this.worker) return
      this.suspending = this.closeWorker(this.worker)
      void this.suspending.then(
        () => {
          this.suspending = null
        },
        () => {
          // Never start another writer if termination of the old one failed.
          const reason = 'Could not stop the idle usage worker'
          this.options.log('error', reason)
          this.stop(reason)
          this.options.onStatus('unavailable')
        },
      )
    }, WORKER_IDLE_MS)
    this.idleTimer.unref?.()
  }

  private settle(id: number): Pending | undefined {
    const pending = this.pending.get(id)
    this.pending.delete(id)
    this.scheduleIdle()
    return pending
  }

  private stop(reason: string): void {
    this.clearIdle()
    this.stopped = reason
    this.failPending(reason)
  }

  private failPending(reason: string): void {
    for (const pending of this.pending.values()) pending.reject(new Error(reason))
    this.pending.clear()
  }

  private async request<T>(request: WithoutId<UsageRequest>): Promise<T> {
    if (this.stopped || this.closing) throw new Error(this.stopped ?? 'The usage store is closed')
    // Requests accepted during a checkpoint resume in order, before a subsequent close().
    if (this.suspending) await this.suspending
    if (!this.worker) {
      this.restarts = 0
      this.worker = this.startWorker()
    }
    this.clearIdle()
    return this.send(this.worker, request)
  }

  private send<T>(worker: UsageWorker, request: WithoutId<UsageRequest>): Promise<T> {
    const id = this.nextId++
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject })
      try {
        worker.postMessage({ ...request, id } as UsageRequest)
      } catch (error) {
        this.settle(id)
        reject(error)
      }
    })
  }

  write(rows: UsageRow[]): Promise<number> {
    return this.request({ op: 'write', rows })
  }

  summary(
    dayStarts: number[],
    from: number,
    to: number,
    sources: SourceMap,
    clock?: ClockRequest,
    filter?: DbSummaryFilter,
  ): Promise<DbSummary> {
    return this.request({ op: 'summary', dayStarts, from, to, sources, clock, filter })
  }

  projects(): Promise<string[]> {
    return this.request({ op: 'projects' })
  }

  buckets(query: BucketQuery): Promise<BucketPage> {
    return this.request({ op: 'buckets', query })
  }

  totals(
    from: number,
    to: number,
    sources: SourceMap,
  ): Promise<(TokenParts & { agentId: AgentId })[]> {
    return this.request({ op: 'totals', from, to, sources })
  }

  sessionTurnUsage(
    sessionId: string,
    turnEntryIds?: readonly string[],
  ): Promise<Record<string, TurnUsage>> {
    if (turnEntryIds !== undefined && turnEntryIds.length === 0) return Promise.resolve({})
    return this.request({
      op: 'sessionTurnUsage',
      sessionId,
      ...(turnEntryIds !== undefined ? { turnEntryIds: [...turnEntryIds] } : {}),
    })
  }

  subagentTurnUsage(agentId: AgentId, acpSessionId: string): Promise<TurnUsage | null> {
    if (!agentId || !acpSessionId.trim()) return Promise.resolve(null)
    return this.request({
      op: 'subagentTurnUsage',
      agentId,
      acpSessionId,
    })
  }

  stats(): Promise<SourceStats[]> {
    return this.request({ op: 'stats' })
  }

  /** Reads what is new in the agents' logs; waits for a scan already running. */
  scan(request: ScanRequest): Promise<ScanOutcome> {
    return this.request({ op: 'scan', ...request })
  }

  /** Stops the scan in progress, which then resolves as cancelled. */
  async cancel(): Promise<void> {
    if (this.suspending) await this.suspending
    if (this.worker) await this.request({ op: 'cancel' })
  }

  removeLogs(agentId: AgentId, includeAdded?: boolean): Promise<void> {
    return this.request({
      op: 'removeLogs',
      agentId,
      ...(includeAdded !== undefined ? { includeAdded } : {}),
    })
  }

  clearRecord(): Promise<void> {
    return this.request({ op: 'clearRecord' })
  }

  private async closeWorker(worker: UsageWorker): Promise<void> {
    const closed = this.send<null>(worker, { op: 'close' })
    let timer: ReturnType<typeof setTimeout> | null = null
    const timeout = new Promise<'timeout'>((resolve) => {
      timer = setTimeout(() => resolve('timeout'), this.options.closeTimeoutMs ?? 2_000)
    })
    try {
      if ((await Promise.race([closed, timeout])) === 'timeout') {
        this.options.log('warn', 'The usage database did not close in time; stopping its worker')
      }
    } catch (error) {
      this.options.log('warn', `Closing the usage database failed: ${(error as Error).message}`)
    } finally {
      if (timer) clearTimeout(timer)
    }
    this.failPending('The usage worker is closing')
    await worker.terminate()
    this.worker = null
  }

  /** Stops any scan, folds the WAL into the file and stops the worker. */
  close(): Promise<void> {
    this.closing ??= (async () => {
      this.clearIdle()
      if (this.suspending) await this.suspending
      if (this.worker) await this.closeWorker(this.worker)
      this.stop('The usage store is closed')
    })()
    return this.closing
  }
}
