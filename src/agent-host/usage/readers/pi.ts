// Pi's usage from its JSONL session logs: one row per assistant model response (or standalone
// usage record) with confirmed token counts, respecting PI_CODING_AGENT_DIR,
// PI_CODING_AGENT_SESSION_DIR and settings.json sessionDir.

import { existsSync } from 'node:fs'
import { realpath } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { piSessionsDir, piSessionsLocation } from '../../pi/session-files'
import { FailedReads, type FileStamp } from '../failed-reads'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, UsageRow } from '../model'
import { scanPiLogNative } from '../native-records'
import { discoverPiLogsNative } from '../native-stats'
import { logPathKey, ompSessionsFolder, opensWithOmpTitleSlot, peerListing } from './omp'

const AGENT_ID = 'pi'

interface Pending extends FileStamp {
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
  const failed = new FailedReads()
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

    async rowKeys(file, signal) {
      return (await readLog(file, null, signal, agentId)).rows.map((row) => row.key)
    },

    async scan(context) {
      const primary = await piSessionsDir(context.env, context.home, context.platform)
      const roots = [primary]
      for (const extra of context.extraPaths ?? []) {
        const resolved = resolveExtraPiRoot(extra, context.home, context.platform)
        if (resolved && !roots.includes(resolved)) roots.push(resolved)
      }
      const ompPrimary = ompSessionsFolder(context.env, context.home, context.platform)
      const listedByOmp = await peerListing(context, ompPrimary)

      let foundAny = false
      const seenFiles = new Set<string>()
      const pending: Pending[] = []
      const keyOf = (file: string): string => logPathKey(file, context.platform)
      for (const root of roots) {
        const discovered = await discoverPiLogsNative([root], context.platform)
        for (const warning of discovered.warnings) context.log('warn', warning)
        if (!discovered.foundAny) continue
        foundAny = true
        const rootReal = await realpath(root).catch(() => path.resolve(root))
        for (const entry of discovered.files) {
          const real = await realpath(entry.path).catch(() => path.resolve(entry.path))
          const key = keyOf(real)
          const listedKey = keyOf(path.join(rootReal, path.relative(root, entry.path)))
          // Where a folder is shared with Oh My Pi, title-slot files are left to it.
          if ((listedByOmp(key) || listedByOmp(listedKey)) && opensWithOmpTitleSlot(entry.path)) {
            continue
          }
          if (seenFiles.has(key)) continue
          seenFiles.add(key)
          const mtimeNs = BigInt(entry.mtimeNs)
          const rawCursor = context.cursor(entry.path)
          const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
          if (unchanged(cursor, entry.size, mtimeNs)) continue
          if (failed.waits(entry.path, { size: entry.size, mtimeNs })) continue
          const bytes =
            cursor && cursor.offset <= entry.size ? entry.size - cursor.offset : entry.size
          pending.push({ file: entry.path, cursor, bytes, size: entry.size, mtimeNs })
        }
      }
      if (!foundAny) return false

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

export const piReader: LogReader = createPiReader()
