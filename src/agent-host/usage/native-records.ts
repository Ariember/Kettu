// Native host-kernel bridge for streaming usage log decoding, token extraction,
// and bounded zstd decompression. All host runtimes invoke the Rust N-API module
// directly without a JavaScript fallback.

import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { hostKernel } from '../native-kernel'
import type { SessionTotals, UsageRow } from './model'

export interface NativeUsageRow extends Omit<UsageRow, 'cacheWrite1h' | 'cost' | 'copied'> {
  cacheWriteHour: number
  cost: number | null
  copied?: boolean | null
}

export interface NativeModelTotal {
  model: string
  input: number
  output: number
  cacheRead: number
  cacheWrite: number
  cacheWriteHour: number
}

export interface NativeRunningTotal {
  seq: number
  at: number
  until: number | null
  start: number | null
  base: boolean
  models: NativeModelTotal[]
}

export interface NativeSessionTotals {
  sessionId: string
  agentId: string
  project: string | null
  whole: boolean
  next: number | null
  totals: NativeRunningTotal[]
}

export interface NativeClaudeScanRequest {
  path: string
  agentId: string
  sessionId?: string
  cursorOffset?: number
  cursorTail?: number
  cursorState?: string
  maxInflated?: number
}

export interface NativeClaudeScanResult {
  rows: NativeUsageRow[]
  unknownKeys?: string[]
  size: number
  mtimeNs: string
  offset: number
  tail: number | null
  resumed: boolean
  stateJson?: string | null
  totals?: NativeSessionTotals | null
}

export interface NativeCodexTokens {
  input: number
  cached: number
  cacheWrite: number
  output: number
}

export interface NativeCodexRolloutRequest {
  path: string
  agentId: string
  rolloutId: string
  leadingId?: string
  cursorOffset?: number
  cursorTail?: number
  cursorState?: string
  continuationBaselineResolved?: boolean
  continuationBaseline?: NativeCodexTokens
  maxInflated?: number
}

export type NativeCodexRolloutStatus = 'ok' | 'defer' | 'needs_baseline' | 'needs_replay'

export interface NativeCodexRolloutResult {
  status: NativeCodexRolloutStatus
  rows: NativeUsageRow[]
  size: number
  mtimeNs: string
  offset: number
  tail: number | null
  stateJson: string | null
  resumed: boolean
  deferReason: string | null
  deferDeps: string[] | null
  threadId: string | null
  historyBaseId: string | null
  parentId: string | null
  cutoff: string | null
}

export interface CodexRolloutDependencies {
  resolveBaseline(info: {
    threadId: string | null
    historyBaseId: string | null
  }): Promise<NativeCodexTokens | null>
  resolveParentSignatures(parentId: string, cutoff: bigint): Promise<string[]>
}

export type CodexRolloutScanOutcome =
  | {
      status: 'ok'
      rows: UsageRow[]
      size: number
      mtimeNs: bigint
      offset: number
      tail: number | null
      stateJson: string | null
      resumed: boolean
    }
  | {
      status: 'defer'
      reason: string
      deps: (string | null)[] | null
    }

export interface NativeCodexTimelineRequest {
  path: string
  maxInflated?: number
}

export interface NativeCodexTimelineEvent {
  atNs: string
  sig: string
}

export interface NativeCodexTimelineResult {
  events: NativeCodexTimelineEvent[]
  maxAtNs: string | null
  untimed: boolean
  highWater: NativeCodexTokens | null
}

export interface NativePiScanRequest {
  path: string
  agentId: string
  cursorOffset?: number
  cursorTail?: number
  cursorState?: string
  maxInflated?: number
}

export interface NativePiScanResult {
  rows: NativeUsageRow[]
  size: number
  mtimeNs: string
  offset: number
  tail: number | null
  stateJson: string
  resumed: boolean
}

export interface NativeAntigravityTranscriptRequest {
  path: string
  sessionId: string
  cursorOffset?: number
  cursorTail?: number
  initialLineIndex?: number
  maxInflated?: number
}

export interface NativeAntigravityTranscriptStep {
  stepIndex: number
  at: number
  key: string | null
  model: string | null
  input: number
  output: number
  thinking: number | null
  cacheRead: number
  cacheWrite: number
}

export interface NativeAntigravityTranscriptResult {
  steps: NativeAntigravityTranscriptStep[]
  nextLineIndex: number
  size: number
  mtimeNs: string
  offset: number
  tail: number | null
  resumed: boolean
}

export interface NativeGrokSessionRequest {
  usageFile: string
  metaFile?: string
  agentId: string
  fallbackSessionId: string
  fallbackProject?: string
  fallbackAt: number
  platform: Platform
  maxBytes?: number
}

export interface NativeGrokSessionResult {
  parsed: boolean
  rows: NativeUsageRow[]
  warnings: string[]
}

export interface NativeUsageReaderHandle {
  cancel(): void
  scanClaudeLog(request: NativeClaudeScanRequest): Promise<NativeClaudeScanResult>
  scanCodexRollout(request: NativeCodexRolloutRequest): Promise<NativeCodexRolloutResult>
  finishCodexReplay(parentSignatures: string[]): Promise<NativeCodexRolloutResult>
  scanCodexTimeline(request: NativeCodexTimelineRequest): Promise<NativeCodexTimelineResult>
  scanPiLog(request: NativePiScanRequest): Promise<NativePiScanResult>
  scanAntigravityTranscript(
    request: NativeAntigravityTranscriptRequest,
  ): Promise<NativeAntigravityTranscriptResult>
  scanGrokSession(request: NativeGrokSessionRequest): Promise<NativeGrokSessionResult>
}

export interface NativeZstdStreamHandle {
  readChunk(maxBytes?: number): Promise<Buffer | null>
  cancel(): void
  close(): Promise<void>
}

export interface NativeUsageRecordsKernel {
  createUsageReader(): NativeUsageReaderHandle
  openZstdStream(path: string, maxInflated?: number): Promise<NativeZstdStreamHandle>
}

const USAGE_ERROR_PREFIX = /^USAGE_ERR:([A-Z0-9_]+):(.*)$/s

export function normalizeNativeUsageError(error: unknown): Error {
  if (error instanceof Error) {
    const match = USAGE_ERROR_PREFIX.exec(error.message)
    if (match) {
      const normalized = new Error(match[2] ?? error.message) as NodeJS.ErrnoException
      if (match[1]) normalized.code = match[1]
      return normalized
    }
    return error
  }
  const text = String(error)
  const match = USAGE_ERROR_PREFIX.exec(text)
  if (match) {
    const normalized = new Error(match[2] ?? text) as NodeJS.ErrnoException
    if (match[1]) normalized.code = match[1]
    return normalized
  }
  return new Error(text)
}

function resolveKernel(kernel?: NativeUsageRecordsKernel): NativeUsageRecordsKernel {
  const resolved = kernel ?? hostKernel()
  if (
    typeof resolved.createUsageReader !== 'function' ||
    typeof resolved.openZstdStream !== 'function'
  ) {
    throw new Error('The native host kernel does not expose usage record scanning')
  }
  return resolved
}

async function withReader<T>(
  signal: AbortSignal | undefined,
  run: (reader: NativeUsageReaderHandle) => Promise<T>,
  kernel?: NativeUsageRecordsKernel,
): Promise<T> {
  signal?.throwIfAborted()
  const reader = resolveKernel(kernel).createUsageReader()
  const onAbort = (): void => reader.cancel()
  signal?.addEventListener('abort', onAbort, { once: true })
  try {
    const result = await run(reader)
    signal?.throwIfAborted()
    return result
  } catch (error) {
    if (signal?.aborted) signal.throwIfAborted()
    throw normalizeNativeUsageError(error)
  } finally {
    signal?.removeEventListener('abort', onAbort)
    // A failed parent lookup can leave all the fork's events on the native reader.
    if (!signal?.aborted) reader.cancel()
  }
}

function toUsageRow(row: NativeUsageRow, includeNullCost = false): UsageRow {
  return {
    key: row.key,
    source: row.source,
    agentId: row.agentId,
    sessionId: row.sessionId,
    project: row.project,
    model: row.model,
    at: row.at,
    input: row.input,
    output: row.output,
    reasoning: row.reasoning,
    cacheRead: row.cacheRead,
    cacheWrite: row.cacheWrite,
    cacheWrite1h: row.cacheWriteHour,
    turn: row.turn,
    ...(row.cost !== null || includeNullCost ? { cost: row.cost } : {}),
    ...(row.copied === true ? { copied: true } : {}),
  }
}

function fromNativeSessionTotals(totals: NativeSessionTotals): SessionTotals {
  return {
    sessionId: totals.sessionId,
    agentId: totals.agentId as AgentId,
    project: totals.project ?? null,
    whole: totals.whole,
    next: totals.next ?? null,
    totals: totals.totals.map((item) => ({
      seq: item.seq,
      at: item.at,
      until: item.until ?? null,
      start: item.start ?? null,
      base: item.base,
      models: item.models.map((m) => ({
        model: m.model,
        input: m.input,
        output: m.output,
        cacheRead: m.cacheRead,
        cacheWrite: m.cacheWrite,
        cacheWrite1h: m.cacheWriteHour,
      })),
    })),
  }
}

export async function openNativeZstdStream(
  path: string,
  maxInflated?: number,
  kernel?: NativeUsageRecordsKernel,
): Promise<NativeZstdStreamHandle> {
  const resolved = resolveKernel(kernel)
  try {
    const handle =
      maxInflated === undefined
        ? await resolved.openZstdStream(path)
        : await resolved.openZstdStream(path, maxInflated)
    return {
      async readChunk(maxBytes?: number): Promise<Buffer | null> {
        try {
          return maxBytes === undefined
            ? await handle.readChunk()
            : await handle.readChunk(maxBytes)
        } catch (error) {
          throw normalizeNativeUsageError(error)
        }
      },
      cancel(): void {
        handle.cancel()
      },
      async close(): Promise<void> {
        try {
          await handle.close()
        } catch (error) {
          throw normalizeNativeUsageError(error)
        }
      },
    }
  } catch (error) {
    throw normalizeNativeUsageError(error)
  }
}

export async function scanClaudeLogNative(
  request: NativeClaudeScanRequest,
  signal?: AbortSignal,
  kernel?: NativeUsageRecordsKernel,
): Promise<{
  rows: UsageRow[]
  size: number
  mtimeNs: bigint
  offset: number
  tail: number | null
  resumed: boolean
  stateJson: string | null
  totals: SessionTotals | undefined
}> {
  const res = await withReader(signal, (reader) => reader.scanClaudeLog(request), kernel)
  const flagged = new Set(res.unknownKeys)
  const rows = res.rows.map((row) => {
    const parsed = toUsageRow(row)
    if (flagged.has(row.key)) parsed.usageUnknown = true
    return parsed
  })
  return {
    rows,
    size: res.size,
    mtimeNs: BigInt(res.mtimeNs),
    offset: res.offset,
    tail: res.tail,
    resumed: res.resumed,
    stateJson: res.stateJson ?? null,
    totals: res.totals ? fromNativeSessionTotals(res.totals) : undefined,
  }
}

export async function scanCodexRolloutNative(
  request: NativeCodexRolloutRequest,
  deps: CodexRolloutDependencies,
  signal?: AbortSignal,
  kernel?: NativeUsageRecordsKernel,
): Promise<CodexRolloutScanOutcome> {
  return withReader(
    signal,
    async (reader) => {
      if (typeof reader.finishCodexReplay !== 'function') {
        throw new Error('The native host kernel does not expose Codex replay finalization')
      }

      let res = await reader.scanCodexRollout(request)
      if (res.status === 'needs_baseline') {
        const baseline = await deps.resolveBaseline({
          threadId: res.threadId,
          historyBaseId: res.historyBaseId,
        })
        signal?.throwIfAborted()
        res = await reader.scanCodexRollout({
          ...request,
          continuationBaselineResolved: true,
          ...(baseline ? { continuationBaseline: baseline } : {}),
        })
        if (res.status === 'needs_baseline') {
          throw new Error('Codex rollout requested continuation baseline more than once')
        }
      }

      if (res.status === 'needs_replay') {
        if (!res.parentId || !res.cutoff) {
          throw new Error('Invalid Codex fork replay handoff: missing parentId or cutoff')
        }
        const parentSignatures = await deps.resolveParentSignatures(
          res.parentId,
          BigInt(res.cutoff),
        )
        signal?.throwIfAborted()
        res = await reader.finishCodexReplay(parentSignatures)
        if (res.status !== 'ok') {
          throw new Error(`Unexpected Codex replay finalization status: ${String(res.status)}`)
        }
      }

      if (res.status === 'defer') {
        const deferDeps = res.deferDeps ? res.deferDeps.map((id) => (id === '' ? null : id)) : null
        return {
          status: 'defer',
          reason: res.deferReason ?? 'deferred',
          deps: deferDeps,
        }
      }

      if (res.status === 'ok') {
        return {
          status: 'ok',
          rows: res.rows.map((row) => toUsageRow(row)),
          size: res.size,
          mtimeNs: BigInt(res.mtimeNs),
          offset: res.offset,
          tail: res.tail,
          stateJson: res.stateJson,
          resumed: res.resumed,
        }
      }

      const unexpected: never = res.status
      throw new Error(`Unexpected Codex rollout scan status: ${String(unexpected)}`)
    },
    kernel,
  )
}

export async function scanCodexTimelineNative(
  request: NativeCodexTimelineRequest,
  signal?: AbortSignal,
  kernel?: NativeUsageRecordsKernel,
): Promise<NativeCodexTimelineResult> {
  return withReader(signal, (reader) => reader.scanCodexTimeline(request), kernel)
}

export async function scanPiLogNative(
  request: NativePiScanRequest,
  signal?: AbortSignal,
  kernel?: NativeUsageRecordsKernel,
): Promise<{
  rows: UsageRow[]
  size: number
  mtimeNs: bigint
  offset: number
  tail: number | null
  stateJson: string
  resumed: boolean
}> {
  const res = await withReader(signal, (reader) => reader.scanPiLog(request), kernel)
  return {
    rows: res.rows.map((row) => toUsageRow(row, true)),
    size: res.size,
    mtimeNs: BigInt(res.mtimeNs),
    offset: res.offset,
    tail: res.tail,
    stateJson: res.stateJson,
    resumed: res.resumed,
  }
}

export async function scanAntigravityTranscriptNative(
  request: NativeAntigravityTranscriptRequest,
  signal?: AbortSignal,
  kernel?: NativeUsageRecordsKernel,
): Promise<{
  steps: NativeAntigravityTranscriptStep[]
  nextLineIndex: number
  size: number
  mtimeNs: bigint
  offset: number
  tail: number | null
  resumed: boolean
}> {
  const res = await withReader(
    signal,
    (reader) => reader.scanAntigravityTranscript(request),
    kernel,
  )
  return {
    steps: res.steps,
    nextLineIndex: res.nextLineIndex,
    size: res.size,
    mtimeNs: BigInt(res.mtimeNs),
    offset: res.offset,
    tail: res.tail,
    resumed: res.resumed,
  }
}

export async function scanGrokSessionNative(
  request: NativeGrokSessionRequest,
  signal?: AbortSignal,
  kernel?: NativeUsageRecordsKernel,
): Promise<{ parsed: boolean; rows: UsageRow[]; warnings: string[] }> {
  const res = await withReader(signal, (reader) => reader.scanGrokSession(request), kernel)
  return {
    parsed: res.parsed,
    rows: res.rows.map((row) => toUsageRow(row)),
    warnings: res.warnings,
  }
}
