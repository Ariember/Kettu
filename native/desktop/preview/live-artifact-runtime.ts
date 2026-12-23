// Local desktop bridge for `AgentHost.artifactRuntime` / `AgentHost.artifactRuntimeCancel`
// and `host:artifact-runtime-answer` HostToMain messages.
//
// Mirrors upstream `src/main/agent-host.ts` (`artifactRuntime`, `host:artifact-runtime-answer`,
// and host stop cleanup) so local GPUI artifact pages and typed-content edits reach the
// host runtime without going over the paired-device-only `artifacts.runtime` port RPC.

import {
  errorAnswer,
  isLastAnswer,
  isRuntimeAnswer,
  messageHeader,
  parseRuntimeMessage,
  type RuntimeAnswer,
} from '@shared/artifact-capabilities'
import type { HostToMain } from '@shared/host-control'
import type { AgentHost } from '../../../src/agent-host/host'

/** Minimal host surface required by `LiveArtifactRuntime` (structurally satisfied by `AgentHost`). */
export type LocalArtifactRuntimeHost = Pick<AgentHost, 'artifactRuntime' | 'artifactRuntimeCancel'>

export interface LiveArtifactRuntimeOptions {
  /** Timeout for single-answer calls (`use` / `call`). Default: 60s (above 9s consent wait). */
  callTimeoutMs?: number
  /** Idle timeout between stream events (`stream`). Default: 120s. */
  streamIdleTimeoutMs?: number
}

export interface LiveArtifactRuntimeRequestOptions {
  /** Optional cancellation signal; aborting invokes `host.artifactRuntimeCancel`. */
  signal?: AbortSignal
  /** Optional per-request timeout override in milliseconds. */
  timeoutMs?: number
}

const DEFAULT_CALL_TIMEOUT_MS = 60_000
const DEFAULT_STREAM_IDLE_TIMEOUT_MS = 120_000
const MIN_TIMEOUT_MS = 1

interface PendingRuntimeEntry {
  readonly requestId: number
  readonly host: LocalArtifactRuntimeHost
  readonly artifactId: string
  readonly streamKey: string | null
  readonly header: { v: number; id: string }
  readonly timeoutMs: number
  readonly emit?: (value: RuntimeAnswer) => void
  readonly resolve: (answer: RuntimeAnswer) => void
  timer: ReturnType<typeof setTimeout> | null
  cleanupSignal: (() => void) | null
}

function normalizeTimeout(value: number | undefined, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.max(MIN_TIMEOUT_MS, Math.trunc(value))
}

function safeCancelOnHost(host: LocalArtifactRuntimeHost, requestId: number): void {
  try {
    host.artifactRuntimeCancel(requestId)
  } catch {
    // Host may already be stopping or closed; cleanup must never throw.
  }
}

function streamKeyOf(artifactId: string, messageId: string): string {
  return `${artifactId}\0${messageId}`
}

export class LiveArtifactRuntime {
  private readonly pending = new Map<number, PendingRuntimeEntry>()
  private readonly byStreamKey = new Map<string, number>()
  private activeHost: LocalArtifactRuntimeHost | null = null
  private nextRequestId = 1
  private readonly callTimeoutMs: number
  private readonly streamIdleTimeoutMs: number

  constructor(options?: LiveArtifactRuntimeOptions) {
    this.callTimeoutMs = normalizeTimeout(options?.callTimeoutMs, DEFAULT_CALL_TIMEOUT_MS)
    this.streamIdleTimeoutMs = normalizeTimeout(
      options?.streamIdleTimeoutMs,
      DEFAULT_STREAM_IDLE_TIMEOUT_MS,
    )
  }

  /** Number of currently in-flight local artifact runtime requests. */
  get pendingCount(): number {
    return this.pending.size
  }

  /**
   * Handles `host:artifact-runtime-answer` messages emitted by `AgentHost`.
   * Returns `true` when the message belongs to the artifact runtime channel, `false` otherwise.
   */
  handle(message: HostToMain): boolean {
    if (message.type !== 'host:artifact-runtime-answer') return false
    const entry = this.pending.get(message.requestId)
    if (!entry) return true

    if (!isRuntimeAnswer(message.answer)) {
      safeCancelOnHost(entry.host, entry.requestId)
      this.settle(entry.requestId, errorAnswer(entry.header, 'failed', 'Kettu could not answer.'))
      return true
    }

    const answer = message.answer
    if (!isLastAnswer(answer)) {
      this.armTimer(entry)
      if (entry.emit) {
        try {
          entry.emit(answer)
        } catch {
          safeCancelOnHost(entry.host, entry.requestId)
          this.settle(
            entry.requestId,
            errorAnswer(entry.header, 'failed', 'Kettu could not deliver the stream event.'),
          )
        }
      }
      return true
    }

    this.settle(entry.requestId, answer)
    return true
  }

  /**
   * Sends a local page runtime message through `host.artifactRuntime` and resolves with its
   * terminal `RuntimeAnswer`, streaming any intermediate `event` answers to `emit`.
   */
  request(
    host: LocalArtifactRuntimeHost,
    artifactId: string,
    message: unknown,
    emit?: (value: RuntimeAnswer) => void,
    options?: LiveArtifactRuntimeRequestOptions,
  ): Promise<RuntimeAnswer> {
    const header = messageHeader(message)
    if (!host || typeof host.artifactRuntime !== 'function') {
      return Promise.resolve(errorAnswer(header, 'failed', 'Kettu cannot answer right now.'))
    }

    // Switching to a new AgentHost cancels and settles every pending request from the prior host.
    if (this.activeHost !== null && this.activeHost !== host) {
      this.failAll('Kettu stopped before it answered.')
    }
    this.activeHost = host

    if (options?.signal?.aborted) {
      return Promise.resolve(errorAnswer(header, 'failed', 'The request was cancelled.'))
    }

    const parsed = parseRuntimeMessage(message)

    // A `cancel` runtime message targeting a known in-flight stream cancels it directly on host.
    if (parsed?.kind === 'cancel') {
      const key = streamKeyOf(artifactId, parsed.id)
      const targetId = this.byStreamKey.get(key)
      if (targetId !== undefined) {
        this.cancel(targetId)
        return Promise.resolve({ v: header.v, id: header.id, done: true })
      }
    }

    const isStream = parsed?.kind === 'stream'
    const streamKey = isStream && parsed ? streamKeyOf(artifactId, parsed.id) : null
    if (streamKey !== null) {
      const existingId = this.byStreamKey.get(streamKey)
      if (existingId !== undefined) {
        this.cancel(existingId)
      }
    }

    const requestId = this.nextRequestId++
    const timeoutMs = normalizeTimeout(
      options?.timeoutMs,
      isStream ? this.streamIdleTimeoutMs : this.callTimeoutMs,
    )

    return new Promise<RuntimeAnswer>((resolve) => {
      const entry: PendingRuntimeEntry = {
        requestId,
        host,
        artifactId,
        streamKey,
        header,
        timeoutMs,
        emit,
        resolve,
        timer: null,
        cleanupSignal: null,
      }

      this.pending.set(requestId, entry)
      if (streamKey !== null) {
        this.byStreamKey.set(streamKey, requestId)
      }

      if (options?.signal) {
        const signal = options.signal
        const onAbort = (): void => {
          this.cancel(requestId)
        }
        signal.addEventListener('abort', onAbort, { once: true })
        entry.cleanupSignal = () => signal.removeEventListener('abort', onAbort)
      }

      this.armTimer(entry)

      try {
        host.artifactRuntime(requestId, artifactId, message)
      } catch {
        this.settle(requestId, errorAnswer(header, 'failed', 'Kettu cannot answer right now.'))
      }
    })
  }

  /** Cancels a single in-flight request by its bridge `requestId`. */
  cancel(requestId: number): boolean {
    const entry = this.pending.get(requestId)
    if (!entry) return false
    safeCancelOnHost(entry.host, requestId)
    this.settle(requestId, errorAnswer(entry.header, 'failed', 'The request was cancelled.'))
    return true
  }

  /** Cancels all in-flight requests associated with `artifactId`. */
  cancelArtifact(artifactId: string): number {
    let cancelled = 0
    for (const [requestId, entry] of [...this.pending.entries()]) {
      if (entry.artifactId !== artifactId) continue
      if (this.cancel(requestId)) cancelled += 1
    }
    return cancelled
  }

  /** Cancels and settles every pending request and clears timers and host binding. */
  close(): void {
    this.failAll('Kettu stopped before it answered.')
    this.activeHost = null
  }

  private armTimer(entry: PendingRuntimeEntry): void {
    if (entry.timer !== null) {
      clearTimeout(entry.timer)
      entry.timer = null
    }
    entry.timer = setTimeout(() => {
      if (this.pending.get(entry.requestId) !== entry) return
      safeCancelOnHost(entry.host, entry.requestId)
      this.settle(entry.requestId, errorAnswer(entry.header, 'failed', 'The request timed out.'))
    }, entry.timeoutMs)
  }

  private settle(requestId: number, answer: RuntimeAnswer): void {
    const entry = this.pending.get(requestId)
    if (!entry) return
    this.pending.delete(requestId)
    if (entry.streamKey !== null && this.byStreamKey.get(entry.streamKey) === requestId) {
      this.byStreamKey.delete(entry.streamKey)
    }
    if (entry.timer !== null) {
      clearTimeout(entry.timer)
      entry.timer = null
    }
    if (entry.cleanupSignal !== null) {
      const cleanup = entry.cleanupSignal
      entry.cleanupSignal = null
      cleanup()
    }
    entry.resolve(answer)
  }

  private failAll(reason: string): void {
    for (const [requestId, entry] of [...this.pending.entries()]) {
      safeCancelOnHost(entry.host, requestId)
      this.settle(requestId, errorAnswer(entry.header, 'failed', reason))
    }
    this.byStreamKey.clear()
  }
}
