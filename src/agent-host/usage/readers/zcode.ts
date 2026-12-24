// ZCode (Desktop / CLI) local SQLite usage log reader:
// Scans `<ZCODE_DATA_BASE_DIR|HOME>/.zcode/cli/db/db.sqlite` (read-only SQLite + WAL) and any
// custom paths configured by the user via the native Rust host kernel.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { getEnv } from '../../find-command'
import { FailedReads } from '../failed-reads'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext } from '../model'
import {
  fromNativeUsageRow,
  listZCodeSessionsNative,
  resolveZCodeInputTokensNative,
  scanZCodeSessionsNative,
  statSqliteFilesNative,
} from '../native-stats'

const AGENT_ID = 'zcode'

function pathModule(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

function defaultDatabasePath(env: ScanContext['env'], home: string, platform: Platform): string {
  const p = pathModule(platform)
  const moved = getEnv(env, 'ZCODE_DATA_BASE_DIR', platform)?.trim()
  const base = moved ? p.resolve(home, moved) : home
  const zcodeDir = p.basename(base) === '.zcode' ? base : p.join(base, '.zcode')
  return p.join(zcodeDir, 'cli', 'db', 'db.sqlite')
}

function resolveExtraDatabasePath(raw: string, home: string, platform: Platform): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const p = pathModule(platform)
  const resolved = p.resolve(home, trimmed)
  if (resolved.endsWith('.sqlite') || resolved.endsWith('.db')) return resolved
  const base = p.basename(resolved)
  if (base === 'db') return p.join(resolved, 'db.sqlite')
  if (base === 'cli') return p.join(resolved, 'db', 'db.sqlite')
  if (base === '.zcode') return p.join(resolved, 'cli', 'db', 'db.sqlite')
  return p.join(resolved, '.zcode', 'cli', 'db', 'db.sqlite')
}

function databasePaths(
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  extraPaths?: readonly string[],
): string[] {
  const list = [defaultDatabasePath(env, home, platform)]
  for (const extra of extraPaths ?? []) {
    const resolved = resolveExtraDatabasePath(extra, home, platform)
    if (resolved) list.push(resolved)
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const file of list) {
    const key = platform === 'win32' ? file.toLowerCase() : file
    if (seen.has(key)) continue
    seen.add(key)
    out.push(file)
  }
  return out
}

/**
 * Splits raw `input_tokens` into non-cached input vs cache read/write without double counting:
 * - OpenAI/BigModel style: `input_tokens` includes `cache_read_input_tokens` (and possibly writes),
 *   so `rawInput + output ~= reportedTotal`.
 * - Anthropic style: `input_tokens` excludes cache, so `rawInput + cacheRead + cacheWrite + output ~= reportedTotal`.
 */
export function resolveZCodeInputTokens(
  rawInput: number,
  output: number,
  cacheRead: number,
  cacheWrite: number,
  reportedTotal: number | null,
): number {
  return resolveZCodeInputTokensNative(rawInput, output, cacheRead, cacheWrite, reportedTotal)
}

function readWatermark(cursor: FileCursor | null): string | null {
  if (!cursor?.state) return null
  try {
    const parsed = JSON.parse(cursor.state) as { watermark?: unknown } | null
    return typeof parsed?.watermark === 'string' ? parsed.watermark : null
  } catch {
    return null
  }
}

function cursorIdOf(agentId: AgentId, id: string): string {
  return agentId === AGENT_ID ? id : `${agentId}:${id}`
}

async function readDatabase(
  file: string,
  agentId: AgentId,
  fallbackAt: number,
  context: ScanContext,
): Promise<{ complete: boolean; busy: boolean }> {
  const listed = await listZCodeSessionsNative(file)
  context.signal.throwIfAborted()
  if (listed.busy) return { complete: false, busy: true }
  if (!listed.hasModelUsage) return { complete: true, busy: false }

  const changedIds: string[] = []
  const prevStates = new Map<string, string | null>()
  const watermarks = new Map<string, string>()

  for (const group of listed.groups) {
    const id = cursorIdOf(agentId, `${file}#${group.sessionId}`)
    const rawCursor = context.cursor(id)
    const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
    const prevWatermark = readWatermark(cursor)
    if (group.runningCount === 0 && prevWatermark === group.watermark) continue
    changedIds.push(group.sessionId)
    prevStates.set(group.sessionId, cursor?.state ?? null)
    watermarks.set(group.sessionId, group.watermark)
  }

  if (changedIds.length === 0) return { complete: true, busy: false }

  const scanned = await scanZCodeSessionsNative({
    file,
    agentId,
    fallbackAt,
    sessionIds: changedIds,
  })
  context.signal.throwIfAborted()
  for (const warning of scanned.warnings) context.log('warn', warning)

  for (const batch of scanned.batches) {
    const id = cursorIdOf(agentId, `${file}#${batch.sessionId}`)
    const before = prevStates.get(batch.sessionId) ?? null
    const watermark = watermarks.get(batch.sessionId) ?? ''
    const nextState = batch.incomplete ? before : JSON.stringify({ watermark })
    const rows = batch.rows.map((row) => fromNativeUsageRow(row))
    if (rows.length > 0 || nextState !== before) {
      context.commit(rows, {
        id,
        agentId,
        size: 0,
        mtimeNs: 0n,
        offset: 0,
        tail: null,
        state: nextState,
      })
    }
  }

  return { complete: scanned.complete, busy: scanned.busy }
}

export function createZCodeReader(agentId: AgentId = AGENT_ID): LogReader {
  const failed = new FailedReads()
  const partly = new FailedReads()
  return {
    agentId,

    locations(env, home, platform = process.platform, extraPaths) {
      return databasePaths(env, home, platform, extraPaths)
    },

    forAgent: (id) => createZCodeReader(id),

    async scan(context) {
      const files = databasePaths(context.env, context.home, context.platform, context.extraPaths)
      const changes = await statSqliteFilesNative(files)
      if (changes.length === 0) return false

      const pending: {
        file: string
        size: number
        mtimeNs: bigint
        bytes: number
        cursorId: string
      }[] = []
      for (const change of changes) {
        const mtimeNs = BigInt(change.mtimeNs)
        const cursorId = cursorIdOf(agentId, change.file)
        const rawCursor = context.cursor(cursorId)
        const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
        if (unchanged(cursor, change.size, mtimeNs)) continue
        if (partly.waits(change.file, { size: change.size, mtimeNs })) continue
        pending.push({
          file: change.file,
          size: change.size,
          mtimeNs,
          bytes: change.bytes,
          cursorId,
        })
      }

      if (pending.length === 0) return true

      context.plan(
        pending.length,
        pending.reduce((sum, item) => sum + item.bytes, 0),
      )

      for (const item of pending) {
        context.signal.throwIfAborted()
        const fallbackAt = Number(item.mtimeNs / 1_000_000n)
        try {
          failed.recall(item.file, item)
          const outcome = await readDatabase(item.file, agentId, fallbackAt, context)
          if (outcome.busy) {
            await partly.add(item.file, new Error('busy'), item)
            context.log('info', `${item.file} is busy; it is read again later`)
          } else if (outcome.complete) {
            context.commit([], {
              id: item.cursorId,
              agentId,
              size: item.size,
              mtimeNs: item.mtimeNs,
              offset: 0,
              tail: null,
              state: null,
            })
          } else await partly.add(item.file, new Error('sessions left out'), item)
        } catch (error) {
          if (!context.signal.aborted) await failed.add(item.file, error, item)
          throw error
        } finally {
          context.done(item.bytes)
        }
      }
      return true
    },
  }
}

export const zcodeReader: LogReader = createZCodeReader()
