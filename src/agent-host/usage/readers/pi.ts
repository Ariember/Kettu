// Pi's usage from its JSONL session logs: one row per assistant model response (or standalone
// usage record) with confirmed token counts, respecting PI_CODING_AGENT_DIR,
// PI_CODING_AGENT_SESSION_DIR and settings.json sessionDir.

import { existsSync } from 'node:fs'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { piSessionsDir, piSessionsLocation } from '../../pi/session-files'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, UsageRow } from '../model'
import { scanPiLogNative } from '../native-records'
import { discoverPiLogsNative } from '../native-stats'

const AGENT_ID = 'pi'

interface Pending {
  file: string
  cursor: FileCursor | null
  bytes: number
}

async function readLog(
  file: string,
  cursor: FileCursor | null,
  signal: AbortSignal,
  agentId: AgentId,
): Promise<{ rows: UsageRow[]; cursor: FileCursor }> {
  const result = await scanPiLogNative(
    {
      path: file,
      agentId,
      ...(cursor && cursor.offset > 0 && cursor.tail !== null && cursor.state !== null
        ? { cursorOffset: cursor.offset, cursorTail: cursor.tail, cursorState: cursor.state }
        : {}),
    },
    signal,
  )
  return {
    rows: result.rows,
    cursor: {
      id: file,
      agentId,
      size: result.size,
      mtimeNs: result.mtimeNs,
      offset: result.offset,
      tail: result.tail,
      state: result.stateJson,
    },
  }
}

function resolveExtraPiRoot(raw: string, home: string, platform: Platform): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const p = platform === 'win32' ? path.win32 : path.posix
  const resolved = p.resolve(home, trimmed)
  const nested = p.join(resolved, 'sessions')
  if (p.basename(resolved) !== 'sessions' && existsSync(nested)) return nested
  return resolved
}

export function createPiReader(agentId: AgentId = AGENT_ID): LogReader {
  return {
    agentId,

    locations(env, home, platform = process.platform, extraPaths) {
      const roots = [piSessionsLocation(env, home, platform)]
      for (const extra of extraPaths ?? []) {
        const resolved = resolveExtraPiRoot(extra, home, platform)
        if (resolved && !roots.includes(resolved)) roots.push(resolved)
      }
      return roots
    },

    forAgent: (id) => createPiReader(id),

    async scan(context) {
      const primary = await piSessionsDir(context.env, context.home, context.platform)
      const roots = [primary]
      for (const extra of context.extraPaths ?? []) {
        const resolved = resolveExtraPiRoot(extra, context.home, context.platform)
        if (resolved && !roots.includes(resolved)) roots.push(resolved)
      }
      const discovered = await discoverPiLogsNative(roots, context.platform)
      for (const warning of discovered.warnings) context.log('warn', warning)
      if (!discovered.foundAny) return false

      const pending: Pending[] = []
      for (const entry of discovered.files) {
        const mtimeNs = BigInt(entry.mtimeNs)
        const rawCursor = context.cursor(entry.path)
        const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
        if (unchanged(cursor, entry.size, mtimeNs)) continue
        const bytes =
          cursor && cursor.offset <= entry.size ? entry.size - cursor.offset : entry.size
        pending.push({ file: entry.path, cursor, bytes })
      }

      context.plan(
        pending.length,
        pending.reduce((sum, item) => sum + item.bytes, 0),
      )
      for (const item of pending) {
        context.signal.throwIfAborted()
        let read
        try {
          read = await readLog(item.file, item.cursor, context.signal, agentId)
        } catch (error) {
          if (context.signal.aborted) throw error
          context.log('warn', `Could not read ${item.file}: ${(error as Error).message}`)
        }
        if (read) context.commit(read.rows, read.cursor)
        context.done(item.bytes)
      }
      return true
    },
  }
}

export const piReader: LogReader = createPiReader()
