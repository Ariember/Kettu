// The usage database: Kettu's record and the imported log rows, summed per quarter hour.
// SQLite access runs in the native Rust engine owned by the usage worker, never on the host's event loop.

import type { AgentId, TurnUsage } from '@shared/thread'
import type { ClockRequest, TokenParts, UsageSource, UsageSummary } from '@shared/usage'
import { QUARTER_MS, type FileCursor, type SessionTotals, type UsageRow } from './model'
import {
  fromNativeBucketPage,
  fromNativeCursor,
  fromNativeTurnUsage,
  normalizeDbStatus,
  normalizeDbSummary,
  openUsageDbNative,
  toNativeBucketQuery,
  toNativeCursorInput,
  toNativeSessionTotals,
  toNativeSummaryRequest,
  toNativeUsageRowInput,
  type NativeUsageDbHandle,
} from './native-stats'

export const SCHEMA_VERSION = 11

export { QUARTER_MS }

const INCREMENTAL_VACUUM_PAGES = 500

export type UsageDbStatus = 'ok' | 'created' | 'recovered' | 'newer' | 'unavailable'
export type UsageDbLog = (level: 'info' | 'warn' | 'error', message: string) => void

export interface UsageReclaimResult {
  autoVacuum: number
  before: number
  after: number
}

/** Which source counts for each agent; an agent left out counts nothing. */
export type SourceMap = Partial<Record<AgentId, UsageSource>>

export type DbSummary = Omit<UsageSummary, 'sources' | 'first' | 'agents' | 'projects'> & {
  projects: Omit<UsageSummary['projects'][number], 'scratch'>[]
}

/** Optional drill-down filters applied by `UsageDb.summary`. */
export interface DbSummaryFilter {
  /** Model id, matching rows stored under its aliases too, or '' for rows without a model. */
  model?: string
  /** Raw `buckets.project` values to include ('' stands for no project). */
  projects?: readonly string[]
}

/** Which quarter hours to read, by their number since the epoch, and of what. */
export interface BucketQuery {
  /** The first quarter hour. */
  from: number
  /** The first one after them. */
  to: number
  agentId?: AgentId
  source?: UsageSource
  /** Raw `buckets.project` values to include ('' stands for no project). */
  projects?: readonly string[]
  limit: number
}

/** The use of one model by one agent in one folder within a quarter hour. */
export interface BucketRow {
  quarter: number
  source: UsageSource
  agentId: AgentId
  model: string
  /** As it was stored; '' for none. */
  project: string
  requests: number
  turns: number
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  cacheWrite1h: number
  /** In USD; null when no price is known. */
  cost: number | null
}

export interface BucketPage {
  rows: BucketRow[]
  /** The quarter hour the next page starts at; null after the last. */
  next: number | null
}

/** What one agent's rows from one source hold, for Settings and the page's first day. */
export interface SourceStats {
  agentId: AgentId
  source: UsageSource
  rows: number
  first: number
  last: number
}

function toSourceRecord(sources: SourceMap): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(sources)) {
    if (v !== undefined) out[k] = v
  }
  return out
}

export class UsageDb {
  private native: NativeUsageDbHandle
  status: UsageDbStatus = 'ok'

  private constructor(
    native: NativeUsageDbHandle,
    private readonly log: UsageDbLog,
    private readonly now: () => number,
  ) {
    this.native = native
    this.syncState()
  }

  /** Opens the file, creating it, or moving a damaged one aside and starting empty. */
  static open(file: string, log: UsageDbLog, now: () => number = Date.now): UsageDb {
    const native = openUsageDbNative(file, now())
    return new UsageDb(native, log, now)
  }

  get open(): boolean {
    return this.native.open
  }

  private syncState(): void {
    for (const entry of this.native.drainLogs()) {
      this.log(entry.level, entry.message)
    }
    this.status = normalizeDbStatus(this.native.status)
  }

  private run<T>(fn: (native: NativeUsageDbHandle) => T): T {
    try {
      return fn(this.native)
    } finally {
      this.syncState()
    }
  }

  /**
   * Stores rows, adding each new one to its bucket and moving a grown one by the difference, with
   * the running totals read beside them and the cursor they were read up to, in one transaction.
   * Returns how many rows changed.
   */
  write(
    rows: readonly UsageRow[],
    cursor: FileCursor | null = null,
    totals: SessionTotals | null = null,
  ): number {
    return this.run((native) =>
      native.write(
        rows.map(toNativeUsageRowInput),
        cursor ? toNativeCursorInput(cursor) : null,
        totals ? toNativeSessionTotals(totals) : null,
        this.now(),
      ),
    )
  }

  cursor(id: string): FileCursor | null {
    return this.run((native) => {
      const raw = native.cursor(id, this.now())
      return raw ? fromNativeCursor(raw) : null
    })
  }

  /** Distinct raw project paths stored in buckets ('' stands for no project). */
  projects(): string[] {
    return this.run((native) => native.projects(this.now()))
  }

  /**
   * The stored quarter hours of a range, oldest first. A page never ends inside one, so what it
   * holds of a quarter hour is all of it; it is larger than `limit` only when a single one is.
   */
  buckets(query: BucketQuery): BucketPage {
    return this.run((native) =>
      fromNativeBucketPage(native.buckets(toNativeBucketQuery(query, this.now()))),
    )
  }

  /**
   * Sums per period and agent over `dayStarts`, local days or a day's hours (n periods take n + 1
   * ascending boundaries, each on a quarter hour), per model and per project over [from, to), and
   * with `clock`, per local hour of the day and agent over its range.
   */
  summary(
    dayStarts: readonly number[],
    from: number,
    to: number,
    sources: SourceMap,
    clock?: ClockRequest,
    filter?: DbSummaryFilter,
  ): DbSummary {
    return this.run((native) =>
      normalizeDbSummary(
        native.summary(
          toNativeSummaryRequest(dayStarts, from, to, sources, clock, filter, this.now()),
        ),
      ),
    )
  }

  /** Each agent's sums over [from, to), for the counted sources. */
  totals(from: number, to: number, sources: SourceMap): (TokenParts & { agentId: AgentId })[] {
    return this.run((native) =>
      native.totals(from, to, toSourceRecord(sources), this.now()).map((row) => ({
        agentId: row.agentId as AgentId,
        input: row.input,
        output: row.output,
        reasoning: row.reasoning,
        cacheRead: row.cacheRead,
        cacheWrite: row.cacheWrite,
        requests: row.requests,
        ...(row.unknownRequests && { unknownRequests: row.unknownRequests }),
        turns: row.turns,
        cost: row.cost ?? null,
        unpricedTokens: row.unpricedTokens,
        cacheSaved: row.cacheSaved,
      })),
    )
  }

  stats(): SourceStats[] {
    return this.run((native) =>
      native.stats(this.now()).map((row) => ({
        agentId: row.agentId as AgentId,
        source: row.source as UsageSource,
        rows: row.rows,
        first: row.first,
        last: row.last,
      })),
    )
  }

  /**
   * Returns per-turn usage breakdowns recorded by Kettu for one session, keyed by `turnEntryId`.
   * Uses a primary-key prefix range scan (`ob:<sessionId>:`) for fast hydration of legacy threads.
   */
  sessionTurnUsage(sessionId: string, turnEntryIds?: readonly string[]): Record<string, TurnUsage> {
    if (!sessionId) return {}
    if (turnEntryIds !== undefined && turnEntryIds.length === 0) return {}
    return this.run((native) => {
      const raw = native.sessionTurnUsage(
        sessionId,
        turnEntryIds !== undefined ? [...turnEntryIds] : null,
        this.now(),
      )
      const out: Record<string, TurnUsage> = {}
      for (const [turnId, usage] of Object.entries(raw)) {
        out[turnId] = fromNativeTurnUsage(usage)
      }
      return out
    })
  }

  /**
   * Returns aggregated Kettu-recorded usage for an Antigravity subagent stored under
   * `ob-sub:<agentId>:<acpSessionId>:` keys, enabling cost estimation in `sessions.usages()`.
   */
  subagentTurnUsage(agentId: AgentId, acpSessionId: string): TurnUsage | null {
    if (!agentId || !acpSessionId.trim()) return null
    return this.run((native) => {
      const raw = native.subagentTurnUsage(agentId, acpSessionId, this.now())
      return raw ? fromNativeTurnUsage(raw) : null
    })
  }

  /**
   * Works out what the messages of up to `limit` changed sessions leave out of their usage, and
   * brings the rows that hold it up to date. Returns how many rows changed and whether more
   * sessions wait. An agent no log was read for is left alone: Kettu's own record counts for it.
   */
  settle(limit: number): { changed: number; more: boolean } {
    return this.run((native) => native.settle(limit, this.now()))
  }

  /**
   * Shows the requests Kettu made of an agent for itself among the agent's logs, where those do not
   * hold them. Returns how many rows changed.
   */
  settleHidden(agentId: AgentId): number {
    return this.run((native) => native.settleHidden(agentId, this.now()))
  }

  /** The files a harness has read, its added instances' included. */
  cursorsOf(harness: string): { id: string; agentId: AgentId }[] {
    return this.run((native) =>
      native.cursorsOf(harness, this.now()).map((row) => ({
        id: row.id,
        agentId: row.agentId as AgentId,
      })),
    )
  }

  /**
   * Removes the rows an agent stored from `files`, which belong to another now, and returns how
   * many. A row can stand for a request copied into a file the agent keeps, so all its files but
   * the `unread` ones are read again, which restores such a row.
   */
  releaseLogs(
    agentId: AgentId,
    files: readonly string[],
    keys: Iterable<string>,
    unread: ReadonlySet<string>,
  ): number {
    return this.run((native) =>
      native.releaseLogs(agentId, [...files], [...keys], [...unread], this.now()),
    )
  }

  /** Forgets an agent's imported rows and cursors, so the next scan reads its logs afresh. */
  removeLogs(agentId: AgentId, includeAdded = !agentId.includes('~')): void {
    this.run((native) => native.removeLogs(agentId, includeAdded, this.now()))
  }

  /** Deletes Kettu's own record; the imported logs stay. */
  clearRecord(): void {
    this.run((native) => native.clearRecord(this.now()))
  }

  /**
   * Reclaims up to `pages` freelist pages incrementally when `auto_vacuum = INCREMENTAL` (2),
   * returning the auto_vacuum mode and freelist page counts before and after.
   */
  reclaim(pages = INCREMENTAL_VACUUM_PAGES): UsageReclaimResult {
    return this.run((native) => native.reclaim(pages, this.now()))
  }

  shrinkMemory(): void {
    this.run((native) => native.shrinkMemory(this.now()))
  }

  /** Runs a non-blocking passive WAL checkpoint so reclaimed pages can truncate on disk. */
  checkpointPassive(): void {
    this.run((native) => native.checkpointPassive(this.now()))
  }

  /** Folds the WAL into the file once it is over `minBytes`; false when a reader is in the way. */
  foldWal(minBytes?: number): boolean {
    return this.run((native) => native.foldWal(minBytes ?? null, this.now()))
  }

  /** Reads SQLite page and auto_vacuum metrics for diagnostics and tests. */
  pragmas(): { autoVacuum: number; pageCount: number; freelistCount: number } {
    return this.run((native) => native.pragmas(this.now()))
  }

  close(checkpoint = true): void {
    this.run((native) => native.close(checkpoint))
  }
}
