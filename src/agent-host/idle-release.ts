// When idle Claude Code sessions let their agent go: the host's setting, the system's memory read
// once a minute, and the Claude Code versions whose resumes lost the prompt cache.

import os from 'node:os'
import type {
  IdleReleaseRule,
  IdleReleaseState,
  IdleSessionsSettings,
  MemoryState,
} from '@shared/idle-release'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { nativeTask } from './native-kernel'

const MINUTE = 60_000
export const MEMORY_READ_MS = MINUTE
/** About what one idle Claude Code process holds: 173 to 294 MB were measured. */
const PROCESS_BYTES = 300 * 1024 * 1024
/** Idle processes together stay under this share of the memory while it is not critical. */
const MEMORY_SHARE = 0.1
/** Under this share of the context before, a resume's first request missed the cache. */
const MISS_SHARE = 0.5
/** Misses in a row on one version that put it in fallback. */
const MISSES_FOR_FALLBACK = 2

export interface MemoryReading {
  state: MemoryState
  /** The share of memory available, in percent; null when unknown. */
  available: number | null
  /** macOS's pressure level: 1 normal, 2 warning, 4 critical. */
  pressure?: number
}

export interface DetailedMemoryReading extends MemoryReading {
  totalBytes: number | null
  usedBytes: number | null
}

/** Signature compatible with `nativeTask`, injectable for unit tests. */
export type NativeMemoryTaskRunner = <T>(method: string, input: unknown) => Promise<T>

interface NativeMemoryResponse {
  state?: unknown
  available?: unknown
  pressure?: unknown
  totalBytes?: unknown
  usedBytes?: unknown
}

const MEMORY_STATES = new Set<MemoryState>(['plenty', 'tight', 'critical', 'unknown'])
const UNKNOWN: MemoryReading = { state: 'unknown', available: null }

function finiteOrNull(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null
}

function nonNegativeOrNull(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}

/**
 * Reads system memory state and byte totals through the native Rust host kernel
 * (`sysctlbyname` on macOS, `/proc/meminfo` on Linux, `GlobalMemoryStatusEx` on Windows).
 */
export async function readMemoryDetailed(
  platform: Platform,
  runNativeTask: NativeMemoryTaskRunner = nativeTask,
): Promise<DetailedMemoryReading> {
  const raw = await runNativeTask<NativeMemoryResponse>('systemLoad.readMemory', { platform })
  const state =
    typeof raw?.state === 'string' && MEMORY_STATES.has(raw.state as MemoryState)
      ? (raw.state as MemoryState)
      : 'unknown'
  const available = finiteOrNull(raw?.available)
  const pressure = finiteOrNull(raw?.pressure)
  const totalBytes = nonNegativeOrNull(raw?.totalBytes)
  const usedBytes = nonNegativeOrNull(raw?.usedBytes)
  return {
    state,
    available,
    ...(pressure !== null ? { pressure } : {}),
    totalBytes,
    usedBytes,
  }
}

/**
 * The system's own judgment of its memory. macOS's free page count stays near zero while most of
 * it is cache, so there the pressure level and the share available decide.
 */
export async function readMemory(
  platform: Platform,
  runNativeTask: NativeMemoryTaskRunner = nativeTask,
): Promise<MemoryReading> {
  const { state, available, pressure } = await readMemoryDetailed(platform, runNativeTask)
  return {
    state,
    available,
    ...(pressure !== undefined ? { pressure } : {}),
  }
}

/** The rule a setting gives under a memory state; null under Never. */
export function idleRule(
  settings: IdleSessionsSettings,
  memory: MemoryState,
  totalBytes: number,
): IdleReleaseRule | null {
  if (settings.release === 'never') return null
  if (settings.release === 'custom') {
    return {
      outOfView: settings.outOfView,
      inView: settings.inView,
      limit: settings.limit,
      now: false,
    }
  }
  if (memory === 'critical') return { outOfView: 0, inView: 0, limit: 0, now: true }
  // Unknown memory keeps plenty's timings, without the cap it cannot work out.
  const limit =
    memory === 'unknown' ? null : Math.floor((totalBytes * MEMORY_SHARE) / PROCESS_BYTES)
  return memory === 'tight'
    ? { outOfView: 1, inView: 5, limit, now: false }
    : { outOfView: 15, inView: 30, limit, now: false }
}

/** What a resume's first main-thread request read of the prompt cache. */
export interface ResumeRead {
  /** The context before the session was released, in tokens. */
  before: number
  read: number
  written: number
}

/** Whether it missed: it read under half of the context the session had before. */
export function missedCache({ before, read }: ResumeRead): boolean {
  return read < before * MISS_SHARE
}

const readKey = (agentId: AgentId, providerId: string | null, version: string): string =>
  `${agentId}\0${providerId ?? ''}\0${version}`

/**
 * Counts each Claude Code version's misses in a row; a hit sets them back. A version in fallback
 * stays there while an agent still runs it, so an update of Claude Code ends it.
 */
export class CacheGuard {
  private misses = new Map<string, number>()
  private held = new Set<string>()
  private running = new Map<AgentId, string>()
  /** By agent, provider and version, whether the latest resume read the cache. */
  private read = new Map<string, boolean>()

  /** An agent's session attached on this version; true when that ended a fallback. */
  seen(agentId: AgentId, version: string): boolean {
    if (this.running.get(agentId) === version) return false
    this.running.set(agentId, version)
    const used = new Set(this.running.values())
    let ended = false
    for (const held of this.held) {
      if (used.has(held)) continue
      this.held.delete(held)
      this.misses.delete(held)
      ended = true
    }
    return ended
  }

  /** A resume's first request on this version; true when it put the version in fallback. */
  resumed(version: string, missed: boolean): boolean {
    if (!missed) {
      this.misses.delete(version)
      return false
    }
    const misses = (this.misses.get(version) ?? 0) + 1
    this.misses.set(version, misses)
    if (misses < MISSES_FOR_FALLBACK || this.held.has(version)) return false
    this.held.add(version)
    return true
  }

  /** What a resume's first request did, by where the session's requests go. */
  noteRead(agentId: AgentId, providerId: string | null, version: string, missed: boolean): void {
    this.read.set(readKey(agentId, providerId, version), !missed)
  }

  /**
   * Whether a session of the agent is known to read its cache when it resumes: the latest one to
   * resume on the version that runs did. Unknown counts as no.
   */
  confirmed(agentId: AgentId, providerId: string | null): boolean {
    const version = this.running.get(agentId)
    if (version === undefined || this.held.has(version)) return false
    return this.read.get(readKey(agentId, providerId, version)) === true
  }

  holds(version: string | null): boolean {
    return version !== null && this.held.has(version)
  }

  versions(): string[] {
    return [...this.held].sort()
  }
}

export interface IdleReleaseDeps {
  platform: Platform
  settings(): IdleSessionsSettings
  log(level: 'info' | 'warn', message: string): void
  /** The rule, the memory state or the fallback changed. */
  changed(): void
  read?: (platform: Platform) => Promise<MemoryReading>
  totalBytes?: () => number
}

export class IdleRelease {
  readonly guard = new CacheGuard()
  private memory: MemoryReading = UNKNOWN
  private nativeTotalBytes: number | null = null
  private timer: ReturnType<typeof setInterval> | null = null
  private started = false
  private active = false
  private generation = 0
  private inflight: Promise<void> | null = null
  private failed = false
  /** Whether the setting was `auto` when last looked at. */
  private auto = false

  constructor(private readonly deps: IdleReleaseDeps) {}

  /**
   * Enables memory polling; the 60-second timer only runs while at least one local agent session
   * is active and idle release mode is `auto`.
   */
  start(): void {
    if (this.started) return
    this.started = true
    this.auto = this.deps.settings().release === 'auto'
    this.syncTimer()
  }

  stop(): void {
    this.started = false
    this.generation++
    this.stopTimer()
  }

  /** Updates whether at least one local agent session currently holds a running process. */
  setActive(active: boolean): void {
    if (active === this.active) return
    this.active = active
    this.syncTimer()
  }

  memoryState(): MemoryState {
    return this.memory.state
  }

  rule(): IdleReleaseRule | null {
    const total = this.deps.totalBytes?.() ?? this.nativeTotalBytes ?? os.totalmem()
    return idleRule(this.deps.settings(), this.memory.state, total)
  }

  state(): IdleReleaseState {
    return { memory: this.memory.state, rule: this.rule(), fallback: this.guard.versions() }
  }

  /** Reads memory on demand when polling is stopped (e.g. Settings opened while idle). */
  async readState(): Promise<IdleReleaseState> {
    if (this.started && !this.timer && this.deps.settings().release === 'auto') {
      await this.readNow()
    }
    return this.state()
  }

  /**
   * The fallback or the setting changed: polling state and idle sessions are looked at again. A
   * switch to `auto` reads the memory first, since nothing read it under the other modes.
   */
  notify(): void {
    const switched = !this.auto && this.deps.settings().release === 'auto'
    this.auto = this.deps.settings().release === 'auto'
    this.syncTimer()
    if (!this.started || !switched) {
      this.deps.changed()
      return
    }
    void this.readNow().then(() => {
      if (this.started) this.deps.changed()
    })
  }

  private shouldPoll(): boolean {
    return this.started && this.active && this.deps.settings().release === 'auto'
  }

  private syncTimer(): void {
    if (this.shouldPoll()) {
      if (this.timer) return
      this.timer = setInterval(() => void this.readNow(), MEMORY_READ_MS)
      this.timer.unref?.()
      void this.readNow()
    } else {
      this.stopTimer()
    }
  }

  private stopTimer(): void {
    if (this.timer) clearInterval(this.timer)
    this.timer = null
  }

  private readNow(): Promise<void> {
    if (this.inflight) return this.inflight
    const gen = this.generation
    const run = (async () => {
      let next: MemoryReading
      try {
        if (this.deps.read) {
          next = await this.deps.read(this.deps.platform)
        } else {
          const detailed = await readMemoryDetailed(this.deps.platform)
          if (detailed.totalBytes !== null && detailed.totalBytes > 0) {
            this.nativeTotalBytes = detailed.totalBytes
          }
          next = {
            state: detailed.state,
            available: detailed.available,
            ...(detailed.pressure !== undefined ? { pressure: detailed.pressure } : {}),
          }
        }
        this.failed = false
      } catch (error) {
        if (!this.failed) {
          this.deps.log('warn', `Could not read the system's memory: ${(error as Error).message}`)
        }
        this.failed = true
        next = UNKNOWN
      }
      // Stopped meanwhile.
      if (!this.started || gen !== this.generation) return
      const before = this.memory.state
      this.memory = next
      if (next.state === before || !this.timer) return
      const detail =
        next.available === null
          ? ''
          : ` (${Math.round(next.available)}% available${
              next.pressure !== undefined ? `, pressure ${next.pressure}` : ''
            })`
      this.deps.log('info', `Memory is ${next.state}${detail}, was ${before}`)
      this.deps.changed()
    })().finally(() => {
      if (this.inflight === run) this.inflight = null
    })
    this.inflight = run
    return run
  }
}
