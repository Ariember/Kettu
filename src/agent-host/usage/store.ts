// Short desktop reads use the native async pool. A live worker owns all access while it is open.
// The worker shuts down gracefully after an idle period and respawns transparently on demand so
// its isolated V8 heap does not stay resident when usage queries and scans are inactive.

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
import {
  fromNativeStats,
  fromNativeTotals,
  normalizeDbStatus,
  toSourceRecord,
  type NativeUsageRead,
  type NativeUsageReads,
} from './native-stats'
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

/** Default idle period (2.5 min) before the usage worker exits to free its V8 isolate. */
export const DEFAULT_USAGE_WORKER_IDLE_MS = 150_000

export interface UsageStoreOptions {
  file: string
  createWorker: UsageWorkerFactory
  nativeReads?: NativeUsageReads
  log: LogFn
  onChanged(): void
  onProgress(progress: ScanProgress | null): void
  /** How the database opened after the worker restarted, or `unavailable` once it stays stopped. */
  onStatus(status: UsageDbStatus): void
  /** How long closing waits for the worker to fold the WAL before stopping it. */
  closeTimeoutMs?: number
  /**
   * Idle duration (ms) with zero in-flight requests before gracefully terminating the worker.
   * Defaults to 150 s; set `null` or `<= 0` to keep the worker resident.
   */
  idleTimeoutMs?: number | null
}

type Pending = { resolve: (value: unknown) => void; reject: (error: Error) => void }

/** How many times a worker that stopped on its own is started again. */
const RESTARTS = 2
type WithoutId<T> = T extends unknown ? Omit<T, 'id'> : never

export class UsageStore {
  private readonly initial = Promise.withResolvers<UsageDbStatus>()
  private status: UsageDbStatus | null = null
  private worker: UsageWorker | null = null
  private workerReady = false
  private restarts = 0
  private readonly pending = new Map<number, Pending>()
  private nextId = 1
  private stopped: string | null = null
  private closing: Promise<void> | null = null
  private idleTimer: ReturnType<typeof setTimeout> | null = null
  private idleDeadline: number | null = null
  private suspending: Promise<void> | null = null
  private reading: Promise<void> | null = null
  private readonly idleTimeoutMs: number

  constructor(private readonly options: UsageStoreOptions) {
    this.idleTimeoutMs =
      options.idleTimeoutMs === undefined
        ? DEFAULT_USAGE_WORKER_IDLE_MS
        : (options.idleTimeoutMs ?? 0)
  }

  /** Opens the database on first use. Reading the initial status again does not wake it. */
  get ready(): Promise<UsageDbStatus> {
    if (this.status === null && !this.closing && !this.reading && !this.stopped) {
      this.ensureWorker()
    }
    return this.initial.promise
  }

  /** Whether the usage worker thread is currently live. */
  get workerActive(): boolean {
    return this.worker !== null && !this.suspending && !this.closing && !this.stopped
  }

  private ensureWorker(): UsageWorker | null {
    if (!this.worker && !this.stopped && !this.suspending) {
      this.restarts = 0
      this.worker = this.startWorker()
    }
    return this.worker
  }

  private startWorker(): UsageWorker | null {
    const { options } = this
    this.workerReady = false
    let worker: UsageWorker
    try {
      worker = options.createWorker(options.file)
    } catch (error) {
      this.unavailable(`Could not start the usage worker: ${(error as Error).message}`)
      return null
    }
    worker.onMessage((reply) => {
      if (this.worker !== worker) return
      switch (reply.type) {
        case 'ready':
          this.workerReady = true
          if (
            this.restarts > 0 ||
            (this.status !== null && this.status !== reply.status) ||
            reply.status === 'unavailable' ||
            reply.status === 'newer'
          ) {
            options.onStatus(reply.status)
          }
          this.status = reply.status
          this.initial.resolve(reply.status)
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
      if (this.worker !== worker) return
      this.worker = null
      this.workerReady = false
      this.idleDeadline = null
      this.clearIdleTimer()
      const reason = error
        ? t('usage.workerStoppedWith', { error: error.message })
        : t('usage.workerStopped')
      // What it was doing is lost; the next scan reads from the cursors it committed.
      this.failPending(reason)
      if (this.closing || this.suspending) return
      options.onProgress(null)
      if (this.restarts < RESTARTS) {
        this.restarts++
        options.log('warn', `${reason}; starting it again`)
        this.worker = this.startWorker()
        return
      }
      this.unavailable(reason)
    })
    return worker
  }

  private clearIdleTimer(): void {
    if (!this.idleTimer) return
    clearTimeout(this.idleTimer)
    this.idleTimer = null
  }

  private scheduleIdle(reset = true): void {
    if (
      this.idleTimeoutMs <= 0 ||
      this.closing ||
      this.stopped ||
      !this.worker ||
      !this.workerReady ||
      this.suspending ||
      this.pending.size > 0
    ) {
      return
    }
    this.clearIdleTimer()
    const now = Date.now()
    if (reset || this.idleDeadline === null) {
      this.idleDeadline = now + this.idleTimeoutMs
    }
    const delay = Math.max(0, this.idleDeadline - now)
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null
      this.suspendIdleWorker()
    }, delay)
    this.idleTimer.unref?.()
  }

  private suspendIdleWorker(): void {
    if (this.closing || this.stopped || !this.worker || this.suspending || this.pending.size > 0) {
      return
    }
    this.idleDeadline = null
    this.suspending = this.stopWorkerGracefully(this.worker)
    void this.suspending.then(
      () => {
        this.suspending = null
      },
      (error: unknown) => {
        // Never start another writer if termination of the old one failed.
        this.unavailable(`Could not stop the idle usage worker: ${(error as Error).message}`)
      },
    )
  }

  private async stopWorkerGracefully(worker: UsageWorker): Promise<void> {
    const closed = this.send(worker, { op: 'close' })
    let timer: ReturnType<typeof setTimeout> | null = null
    try {
      const timeout = new Promise<'timeout'>((resolve) => {
        timer = setTimeout(() => resolve('timeout'), this.options.closeTimeoutMs ?? 2_000)
        timer.unref?.()
      })
      const outcome = await Promise.race([closed, timeout])
      if (outcome === 'timeout') {
        this.options.log('warn', 'The usage database did not close in time; stopping its worker')
      }
    } catch (error) {
      this.options.log('warn', `Closing the usage database failed: ${(error as Error).message}`)
    } finally {
      if (timer) clearTimeout(timer)
    }
    if (this.worker === worker) {
      this.worker = null
      this.workerReady = false
    }
    this.failPending('The usage worker is closing')
    await worker.terminate()
  }

  private settle(id: number): Pending | undefined {
    const pending = this.pending.get(id)
    this.pending.delete(id)
    if (this.pending.size === 0) this.scheduleIdle(this.idleDeadline === null)
    return pending
  }

  private stop(reason: string): void {
    this.workerReady = false
    this.idleDeadline = null
    this.clearIdleTimer()
    this.stopped = reason
    this.initial.resolve('unavailable')
    this.failPending(reason)
  }

  private unavailable(reason: string): void {
    this.options.log('error', reason)
    this.stop(reason)
    this.options.onStatus('unavailable')
  }

  private failPending(reason: string): void {
    for (const pending of this.pending.values()) pending.reject(new Error(reason))
    this.pending.clear()
  }

  private async readRows<Row>(read: () => Promise<NativeUsageRead<Row>>): Promise<Row[]> {
    let result: NativeUsageRead<Row>
    try {
      result = await Promise.resolve().then(read)
    } catch (error) {
      const message = (error as Error).message
      if (isDiskFullText(message)) notifyStorageWrite(this.options.file, false, error as Error)
      this.options.log('error', `Could not read the usage database: ${message}`)
      this.status = 'unavailable'
      this.initial.resolve(this.status)
      this.options.onStatus(this.status)
      throw error
    }
    for (const { level, message } of result.logs) this.options.log(level, `Usage: ${message}`)
    const status = normalizeDbStatus(result.status)
    const previous = this.status
    this.status = status
    this.initial.resolve(status)
    if (status === 'newer' || status === 'unavailable') {
      if (status !== previous) this.options.onStatus(status)
      throw new Error('The usage database is not open')
    }
    if (
      previous === 'newer' ||
      previous === 'unavailable' ||
      (previous && status === 'recovered')
    ) {
      this.options.onStatus(status)
    }
    return result.rows
  }

  private async request<T>(
    request: WithoutId<UsageRequest>,
    options?: { resetIdle?: boolean; read?: (kernel: NativeUsageReads) => Promise<T> },
  ): Promise<T> {
    if (this.stopped || this.closing) {
      throw new Error(this.stopped ?? 'The usage store is closed')
    }
    // A one-shot open can migrate or recover the file. Never overlap it with a writer or
    // checkpoint. Waiters resume in arrival order, including calls accepted before close().
    while (this.suspending || this.reading) await (this.suspending ?? this.reading)
    if (!this.worker && !this.stopped && this.options.nativeReads && options?.read) {
      const read = options.read(this.options.nativeReads)
      const done = (): void => {
        this.reading = null
      }
      this.reading = read.then(done, done)
      return read
    }
    const worker = this.ensureWorker()
    if (!worker) throw new Error(this.stopped ?? 'The usage worker is unavailable')
    if (options?.resetIdle !== false) this.idleDeadline = null
    this.clearIdleTimer()
    return this.send(worker, request)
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
    return this.request(
      { op: 'totals', from, to, sources },
      {
        read: async (kernel) =>
          fromNativeTotals(
            await this.readRows(() =>
              kernel.usageReadTotals(
                this.options.file,
                from,
                to,
                toSourceRecord(sources),
                Date.now(),
              ),
            ),
          ),
      },
    )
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
    return this.request(
      { op: 'stats' },
      {
        read: async (kernel) =>
          fromNativeStats(
            await this.readRows(() => kernel.usageReadStats(this.options.file, Date.now())),
          ),
      },
    )
  }

  /** Reads what is new in the agents' logs; waits for a scan already running. */
  scan(request: ScanRequest): Promise<ScanOutcome> {
    return this.request({ op: 'scan', ...request })
  }

  /** Stops the scan in progress, which then resolves as cancelled. */
  async cancel(): Promise<void> {
    if (this.closing || this.stopped) return
    // A scan accepted before cancel may still be queued behind a one-shot read.
    while (this.suspending || this.reading) await (this.suspending ?? this.reading)
    if (!this.worker || this.closing || this.stopped) return
    return this.request({ op: 'cancel' })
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

  /** Shrinks SQLite page cache only when the worker is already running; never wakes an idle one. */
  async shrinkMemory(): Promise<void> {
    if (!this.worker || this.suspending || this.closing || this.stopped) return
    await this.request<null>({ op: 'shrinkMemory' }, { resetIdle: false }).catch(() => undefined)
  }

  /** Stops any scan, folds the WAL into the file and stops the worker. */
  close(): Promise<void> {
    this.closing ??= (async () => {
      this.clearIdleTimer()
      while (this.suspending || this.reading) await (this.suspending ?? this.reading)
      if (this.worker) await this.stopWorkerGracefully(this.worker)
      this.stop('The usage store is closed')
    })()
    return this.closing
  }
}
