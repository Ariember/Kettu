// Antigravity (`agy`) subagent (and nested descendant) usage collector with idempotent
// deduplication into `source = 'kettu'` under deterministic `ob-sub:` keys.
// Descendant discovery across `conversation_summaries.db` runs in the native Rust host kernel.

import type { Platform } from '@shared/platform'
import type { AgentId, TokenTotals } from '@shared/thread'
import type { LogFn } from '../storage'
import type { UsageRow } from './model'
import { discoverAntigravityDescendantsNative } from './native-stats'
import { buildTurnUsage } from './record'
import {
  probeAntigravitySessionUsageSource,
  readAntigravitySessionUsage,
} from './readers/antigravity'

/** Maximum number of seen child file signatures retained in memory. */
const SEEN_CACHE_LIMIT = 2048
/** Default retry delay (ms) when a child session just finished and its WAL/transcript is flushing. */
const DEFAULT_RETRY_DELAY_MS = 150

export interface AntigravitySubagentUsageTarget {
  agentId: AgentId
  configDir?: string | null
  excludeSessionIds: readonly string[]
  parentSessionIds?: readonly string[]
  childSessionIds?: readonly string[]
  project: string | null
  includeDescendants?: boolean
  retryIfEmpty?: boolean
}

export interface DiscoveredAntigravityChild {
  id: string
  normId: string
  appDataDir: string | null
  project: string | null
}

interface SeenChildState {
  file: string
  statSig: string
  project: string | null
  totals: TokenTotals | null
}

export interface AntigravitySessionUsageSnapshot {
  totals: TokenTotals
  costUsd: number | null
}

export interface AntigravitySessionUsageTarget {
  agentId: AgentId
  configDir?: string | null
  acpSessionId: string
  project?: string | null
}

export interface AntigravitySubagentCollectorDeps {
  home: string
  platform: Platform
  write(rows: UsageRow[]): Promise<unknown>
  log: LogFn
  retryDelayMs?: number
}

function touchLru<K, V>(map: Map<K, V>, key: K, value: V, limit: number): V {
  map.delete(key)
  map.set(key, value)
  while (map.size > limit) {
    const oldest = map.keys().next().value
    if (oldest === undefined) break
    map.delete(oldest)
  }
  return value
}

function sleepAbortable(ms: number, signal: AbortSignal): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false)
  if (ms <= 0) return Promise.resolve(true)
  return new Promise((resolve) => {
    const onAbort = (): void => {
      clearTimeout(timer)
      resolve(false)
    }
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', onAbort)
      resolve(!signal.aborted)
    }, ms)
    timer.unref?.()
    signal.addEventListener('abort', onAbort, { once: true })
  })
}

/**
 * Discovers all direct and nested Antigravity subagent descendants via the native Rust
 * `conversation_summaries.db` BFS walker, strictly excluding `excludeSessionIds`.
 */
export async function discoverAntigravityDescendants(options: {
  home: string
  platform: Platform
  excludeSessionIds: readonly string[]
  parentSessionIds?: readonly string[]
  childSessionIds?: readonly string[]
  includeDescendants?: boolean
  log: LogFn
}): Promise<DiscoveredAntigravityChild[]> {
  const res = await discoverAntigravityDescendantsNative({
    home: options.home,
    platform: options.platform,
    excludeSessionIds: [...options.excludeSessionIds],
    ...(options.parentSessionIds ? { parentSessionIds: [...options.parentSessionIds] } : {}),
    ...(options.childSessionIds ? { childSessionIds: [...options.childSessionIds] } : {}),
    ...(options.includeDescendants !== undefined
      ? { includeDescendants: options.includeDescendants }
      : {}),
  })
  for (const warning of res.warnings) options.log('warn', warning)
  return res.descendants
}

/**
 * Collects Antigravity subagent usage idempotently under `ob-sub:<agentId>:<childId>:<stepIndex>`
 * keys, serializing concurrent requests per child and advancing signature caches only after DB commit.
 */
export class AntigravitySubagentUsageCollector {
  private readonly seen = new Map<string, SeenChildState>()
  private readonly chains = new Map<string, Promise<unknown>>()
  private readonly retryDelayMs: number
  private abort = new AbortController()
  private stopped = false

  constructor(private readonly deps: AntigravitySubagentCollectorDeps) {
    this.retryDelayMs = deps.retryDelayMs ?? DEFAULT_RETRY_DELAY_MS
  }

  clear(): void {
    this.seen.clear()
  }

  stop(): void {
    this.stopped = true
    this.abort.abort()
    this.seen.clear()
    this.chains.clear()
  }

  async collect(target: AntigravitySubagentUsageTarget): Promise<Record<string, TokenTotals>> {
    if (this.stopped) return {}
    const home = target.configDir?.trim() ? target.configDir.trim() : this.deps.home
    const children = await discoverAntigravityDescendants({
      home,
      platform: this.deps.platform,
      excludeSessionIds: target.excludeSessionIds,
      parentSessionIds: target.parentSessionIds,
      childSessionIds: target.childSessionIds,
      includeDescendants: target.includeDescendants,
      log: this.deps.log,
    })
    if (children.length === 0 || this.stopped) return {}

    const totalsByChild: Record<string, TokenTotals> = {}
    for (const child of children) {
      if (this.stopped) break
      try {
        const totals = await this.collectChildSerialized(
          target.agentId,
          home,
          child,
          target.project ?? child.project,
          target.retryIfEmpty === true,
        )
        if (totals) totalsByChild[child.normId] = totals
      } catch (error) {
        this.deps.log(
          'warn',
          `Could not collect Antigravity subagent usage for ${child.id}: ${(error as Error).message}`,
        )
      }
    }
    return totalsByChild
  }

  /**
   * Reads one Antigravity session's cumulative on-disk tokens and list-price USD estimate
   * without writing to `usage.db`, so `endTurn()` never double-counts.
   */
  async readSessionSnapshot(
    target: AntigravitySessionUsageTarget,
  ): Promise<AntigravitySessionUsageSnapshot | null> {
    if (this.stopped || !target.acpSessionId.trim()) return null
    const home = target.configDir?.trim() ? target.configDir.trim() : this.deps.home
    const result = await readAntigravitySessionUsage({
      agentId: target.agentId,
      sessionId: target.acpSessionId,
      project: target.project ?? null,
      home,
      platform: this.deps.platform,
      source: 'kettu',
      signal: this.abort.signal,
    })
    if (!result || result.rows.length === 0 || !result.totals) return null
    const built = buildTurnUsage(result.rows)
    return {
      totals: result.totals,
      costUsd: built?.costUsd ?? null,
    }
  }

  private collectChildSerialized(
    agentId: AgentId,
    home: string,
    child: DiscoveredAntigravityChild,
    project: string | null,
    retryIfEmpty: boolean,
  ): Promise<TokenTotals | null> {
    const cacheKey = `${agentId}\0${home}\0${child.normId}`
    const prev = this.chains.get(cacheKey) ?? Promise.resolve()
    const run = prev
      .catch(() => {})
      .then(() => this.collectOne(cacheKey, agentId, home, child, project, retryIfEmpty))
    const tracked = run.finally(() => {
      if (this.chains.get(cacheKey) === tracked) this.chains.delete(cacheKey)
    })
    this.chains.set(cacheKey, tracked)
    return tracked
  }

  private async collectOne(
    cacheKey: string,
    agentId: AgentId,
    home: string,
    child: DiscoveredAntigravityChild,
    project: string | null,
    retryIfEmpty: boolean,
  ): Promise<TokenTotals | null> {
    if (this.stopped) return null
    const signal = this.abort.signal

    const probed = await probeAntigravitySessionUsageSource({
      sessionId: child.id,
      home,
      appDataDir: child.appDataDir,
    })
    const cached = this.seen.get(cacheKey)
    if (
      probed &&
      cached &&
      cached.file === probed.file &&
      cached.statSig === probed.statSig &&
      cached.project === project
    ) {
      touchLru(this.seen, cacheKey, cached, SEEN_CACHE_LIMIT)
      return cached.totals
    }

    const readOnce = () =>
      readAntigravitySessionUsage({
        agentId,
        sessionId: child.id,
        project,
        home,
        appDataDir: child.appDataDir,
        platform: this.deps.platform,
        source: 'kettu',
        signal,
      })

    let result = await readOnce()
    if ((!result || result.rows.length === 0) && retryIfEmpty && !this.stopped) {
      const ok = await sleepAbortable(this.retryDelayMs, signal)
      if (!ok || this.stopped) return cached?.totals ?? null
      result = await readOnce()
    }
    if (!result || result.rows.length === 0 || this.stopped) {
      return cached?.totals ?? null
    }

    // Advance signature cache only after durable usage.db write succeeds.
    await this.deps.write(result.rows)
    if (this.stopped) return result.totals

    touchLru(
      this.seen,
      cacheKey,
      {
        file: result.file,
        statSig: result.statSig,
        project,
        totals: result.totals,
      },
      SEEN_CACHE_LIMIT,
    )
    return result.totals
  }
}
