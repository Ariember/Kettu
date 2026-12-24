// Grok CLI local usage log reader:
// - TUI and headless sessions live in `<GROK_HOME|~/.grok>/{sessions,archived_sessions}/<encoded cwd>/<id>/`
//   and log one `turn_completed` update per prompt in `updates.jsonl`, read incrementally via the native
//   line scanner; key `grok:<sessionId>:<prompt_id>:<model>`.
// - Agent-host sessions (`agent-host/sessions/<id>/`) and older builds keep a rewritten `usage.json`
//   beside `meta.json`, read via the native Rust host kernel.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { FailedReads, type FileStamp } from '../failed-reads'
import { eachLine, openLog, resumeOffset, tailHash, unchanged } from '../lines'
import {
  normalizeModel,
  type FileCursor,
  type LogReader,
  type ScanContext,
  type UsageRow,
} from '../model'
import { scanGrokSessionNative } from '../native-records'
import { discoverGrokSessionsNative } from '../native-stats'

const AGENT_ID = 'grok'
const STATE_VERSION = 1
/** Per-file read cap (32 MiB) for `usage.json` / `meta.json` to prevent oversized files stalling scans. */
const MAX_JSON_BYTES = 32 * 1024 * 1024

interface GrokCursorState {
  v: typeof STATE_VERSION
  metaMtimeNs: string
}

interface PendingSessionFile {
  usageFile: string
  metaFile: string
  sessionDirName: string
  project: string | null
  size: number
  mtimeNs: bigint
  metaMtimeNs: bigint
}

interface PendingUpdatesFile extends FileStamp {
  file: string
  sessionDirName: string
  project: string | null
  cursor: FileCursor | null
  bytes: number
}

type JsonRecord = Record<string, unknown>

function pathModule(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

function asObject(value: unknown): JsonRecord | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as JsonRecord)
    : null
}

function nonEmpty(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return trimmed ? trimmed : null
}

function nonNegInt(value: unknown): number {
  const parsed = typeof value === 'string' && value.trim() ? Number(value) : value
  if (typeof parsed !== 'number' || !Number.isFinite(parsed) || parsed <= 0) return 0
  return Math.trunc(parsed)
}

function parseTimestamp(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value) && value > 0) {
    return value < 1e12 ? Math.trunc(value * 1000) : Math.trunc(value)
  }
  if (typeof value === 'string') {
    const trimmed = value.trim()
    if (!trimmed) return null
    if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
      const numeric = Number(trimmed)
      if (Number.isFinite(numeric) && numeric > 0) {
        return numeric < 1e12 ? Math.trunc(numeric * 1000) : Math.trunc(numeric)
      }
    }
    const parsed = Date.parse(trimmed)
    return Number.isFinite(parsed) ? parsed : null
  }
  return null
}

/** Resolves the Grok configuration root (`GROK_HOME` when set, otherwise `~/.grok`). */
export function grokHomeDir(env: ScanContext['env'], home: string, platform: Platform): string {
  const p = pathModule(platform)
  const moved = nonEmpty(env.GROK_HOME)
  return moved ? p.resolve(home, moved) : p.join(home, '.grok')
}

/** Returns Grok session usage scan roots (`agent-host/sessions`, `sessions`, and `archived_sessions`). */
export function grokSessionRoots(
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  extraPaths?: readonly string[],
): string[] {
  const p = pathModule(platform)
  const base = grokHomeDir(env, home, platform)
  const roots = [
    p.join(base, 'agent-host', 'sessions'),
    p.join(base, 'sessions'),
    p.join(base, 'archived_sessions'),
  ]
  for (const extra of extraPaths ?? []) {
    const trimmed = extra.trim()
    if (!trimmed) continue
    const resolved = p.resolve(home, trimmed)
    const name = p.basename(resolved)
    if (name === 'sessions' || name === 'archived_sessions') {
      roots.push(resolved)
    } else {
      roots.push(
        p.join(resolved, 'agent-host', 'sessions'),
        p.join(resolved, 'sessions'),
        p.join(resolved, 'archived_sessions'),
        resolved,
      )
    }
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const root of roots) {
    const key = platform === 'win32' ? root.toLowerCase() : root
    if (seen.has(key)) continue
    seen.add(key)
    out.push(root)
  }
  return out
}

function restoreState(raw: string | null | undefined): GrokCursorState | null {
  if (!raw) return null
  try {
    const parsed = JSON.parse(raw) as unknown
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null
    const rec = parsed as Record<string, unknown>
    if (rec.v !== STATE_VERSION || typeof rec.metaMtimeNs !== 'string') return null
    return { v: STATE_VERSION, metaMtimeNs: rec.metaMtimeNs }
  } catch {
    return null
  }
}

interface ExtractedModelUsage {
  model: string
  input: number
  output: number
  cacheRead: number
  cacheWrite: number
}

function extractTokenRow(record: JsonRecord, modelRaw: string | null): ExtractedModelUsage | null {
  const cacheRead = nonNegInt(
    record.cachedReadTokens ??
      record.cached_read_tokens ??
      record.cacheReadTokens ??
      record.cache_read_tokens ??
      record.cacheReadInputTokens ??
      record.cache_read_input_tokens ??
      record.cachedInputTokens ??
      record.cached_input_tokens,
  )
  const cacheWrite = nonNegInt(
    record.cacheCreationTokens ??
      record.cache_creation_tokens ??
      record.cacheWriteTokens ??
      record.cache_write_tokens ??
      record.cacheCreationInputTokens ??
      record.cache_creation_input_tokens,
  )
  const rawInput = nonNegInt(
    record.inputTokens ?? record.input_tokens ?? record.promptTokens ?? record.prompt_tokens,
  )
  const input = Math.max(0, rawInput - cacheRead)
  const output = nonNegInt(
    record.outputTokens ??
      record.output_tokens ??
      record.completionTokens ??
      record.completion_tokens,
  )
  if (input === 0 && output === 0 && cacheRead === 0 && cacheWrite === 0) return null
  return {
    model: modelRaw ? normalizeModel(modelRaw) : '',
    input,
    output,
    cacheRead,
    cacheWrite,
  }
}

/** The rows of one `turn_completed` update line; anything else gives none. */
export function parseGrokUpdateLine(
  json: string,
  options: {
    agentId: AgentId
    sessionDirName: string
    project: string | null
    fallbackAt: number
    /** The offset just past the line, which names a prompt without an id. */
    end: number
  },
): UsageRow[] {
  let record: JsonRecord | null
  try {
    record = asObject(JSON.parse(json))
  } catch {
    return []
  }
  if (!record || record.method !== '_x.ai/session/update') return []
  const params = asObject(record.params)
  const update = asObject(params?.update)
  const kind = update?.sessionUpdate
  if (!update || (kind !== undefined && kind !== 'turn_completed')) return []
  const usage = asObject(update.usage)
  if (!usage) return []
  const sessionId = nonEmpty(params?.sessionId) ?? options.sessionDirName
  const promptId = nonEmpty(update.prompt_id) ?? `off${options.end}`
  const at = parseTimestamp(record.timestamp) ?? options.fallbackAt
  const partial = usage.costIsPartial === true

  const perModel: [string | null, JsonRecord][] = []
  const byModel = asObject(usage.modelUsage)
  if (byModel) {
    for (const [model, counters] of Object.entries(byModel)) {
      const rec = asObject(counters)
      if (rec) perModel.push([model, rec])
    }
  }
  if (perModel.length === 0) perModel.push([null, usage])

  const rows = new Map<string, UsageRow>()
  for (const [modelName, counters] of perModel) {
    const item = extractTokenRow(counters, modelName)
    if (!item) continue
    const key = `grok:${sessionId}:${promptId}:${item.model || 'unknown'}`
    const ticks = nonNegInt(counters.costUsdTicks)
    const confirmed = !partial && counters.costIsPartial !== true && ticks > 0
    const known = rows.get(key)
    if (known) {
      known.input += item.input
      known.output += item.output
      known.cacheRead += item.cacheRead
      known.cacheWrite += item.cacheWrite
      known.cost = known.cost != null && confirmed ? known.cost + ticks / 1e10 : null
      continue
    }
    rows.set(key, {
      key,
      source: 'log',
      agentId: options.agentId,
      sessionId,
      project: options.project,
      model: item.model,
      at,
      input: item.input,
      output: item.output,
      reasoning: null,
      cacheRead: item.cacheRead,
      cacheWrite: item.cacheWrite,
      cacheWrite1h: 0,
      turn: 0,
      cost: confirmed ? ticks / 1e10 : null,
    })
  }
  return [...rows.values()]
}

async function readUpdates(
  item: PendingUpdatesFile,
  agentId: AgentId,
  signal: AbortSignal,
): Promise<{ rows: UsageRow[]; cursor: FileCursor }> {
  const log = await openLog(item.file)
  const start = await resumeOffset(log.source, item.cursor)
  const fallbackAt = Number(log.mtimeNs / 1_000_000n)
  const rows = new Map<string, UsageRow>()
  const offset = await eachLine(
    log.source,
    start,
    (json, end) => {
      for (const row of parseGrokUpdateLine(json, {
        agentId,
        sessionDirName: item.sessionDirName,
        project: item.project,
        fallbackAt,
        end,
      })) {
        rows.set(row.key, row)
      }
    },
    { contains: '"turn_completed"', signal },
  )
  return {
    rows: [...rows.values()],
    cursor: {
      id: item.file,
      agentId,
      size: log.size,
      mtimeNs: log.mtimeNs,
      offset,
      tail: await tailHash(log.source, offset),
      state: null,
    },
  }
}

export function createGrokReader(agentId: AgentId = AGENT_ID): LogReader {
  const failed = new FailedReads()
  return {
    agentId,

    locations(env, home, platform = process.platform, extraPaths) {
      return grokSessionRoots(env, home, platform, extraPaths)
    },

    forAgent: (id) => createGrokReader(id),

    async scan(context) {
      const roots = grokSessionRoots(
        context.env,
        context.home,
        context.platform,
        context.extraPaths,
      )
      const discovered = await discoverGrokSessionsNative(roots, context.platform)
      for (const warning of discovered.warnings) context.log('warn', warning)
      if (!discovered.foundAny) return false

      const pending: PendingSessionFile[] = []
      const updates: PendingUpdatesFile[] = []
      for (const entry of discovered.sessions) {
        const mtimeNs = BigInt(entry.mtimeNs)
        if (entry.kind === 'updates' && entry.updatesFile) {
          const rawCursor = context.cursor(entry.updatesFile)
          const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
          if (unchanged(cursor, entry.size, mtimeNs)) continue
          if (failed.waits(entry.updatesFile, { size: entry.size, mtimeNs })) continue
          const bytes =
            cursor && cursor.offset <= entry.size ? entry.size - cursor.offset : entry.size
          updates.push({
            file: entry.updatesFile,
            size: entry.size,
            mtimeNs,
            sessionDirName: entry.sessionDirName,
            project: entry.project ?? null,
            cursor,
            bytes,
          })
          continue
        }
        const metaMtimeNs = BigInt(entry.metaMtimeNs)
        const rawCursor = context.cursor(entry.usageFile)
        const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
        const state = restoreState(cursor?.state)
        if (unchanged(cursor, entry.size, mtimeNs) && state?.metaMtimeNs === String(metaMtimeNs)) {
          continue
        }
        if (failed.waits(entry.usageFile, { size: entry.size, mtimeNs })) continue
        pending.push({
          usageFile: entry.usageFile,
          metaFile: entry.metaFile,
          sessionDirName: entry.sessionDirName,
          project: entry.project ?? null,
          size: entry.size,
          mtimeNs,
          metaMtimeNs,
        })
      }

      context.plan(
        pending.length + updates.length,
        pending.reduce((sum, item) => sum + item.size, 0) +
          updates.reduce((sum, item) => sum + item.bytes, 0),
      )

      for (const item of pending) {
        context.signal.throwIfAborted()
        const result = await scanGrokSessionNative(
          {
            usageFile: item.usageFile,
            ...(item.metaMtimeNs > 0n ? { metaFile: item.metaFile } : {}),
            agentId,
            fallbackSessionId: item.sessionDirName,
            ...(item.project ? { fallbackProject: item.project } : {}),
            fallbackAt: Number(item.mtimeNs / 1_000_000n),
            platform: context.platform,
            maxBytes: MAX_JSON_BYTES,
          },
          context.signal,
        )
        for (const warning of result.warnings) context.log('warn', warning)
        if (result.parsed) {
          const cursor: FileCursor = {
            id: item.usageFile,
            agentId,
            size: item.size,
            mtimeNs: item.mtimeNs,
            offset: item.size,
            tail: null,
            state: JSON.stringify({
              v: STATE_VERSION,
              metaMtimeNs: String(item.metaMtimeNs),
            } satisfies GrokCursorState),
          }
          context.commit(result.rows, cursor)
        } else await failed.add(item.usageFile, new Error('not readable'), item)
        context.done(item.size)
      }

      for (const item of updates) {
        context.signal.throwIfAborted()
        let read
        try {
          read = await readUpdates(item, agentId, context.signal)
        } catch (error) {
          if (context.signal.aborted) throw error
          await failed.add(item.file, error, item)
          context.log('warn', `Could not read ${item.file}: ${(error as Error).message}`)
        }
        if (read) context.commit(read.rows, read.cursor)
        context.done(item.bytes)
      }

      return true
    },
  }
}

export const grokReader: LogReader = createGrokReader()
