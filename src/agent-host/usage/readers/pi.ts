// Pi's usage from its JSONL session logs: one row per assistant model response (or standalone
// usage record) with confirmed token counts, respecting PI_CODING_AGENT_DIR,
// PI_CODING_AGENT_SESSION_DIR and settings.json sessionDir.

import { existsSync, type Dirent } from 'node:fs'
import { readdir, realpath, stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { piSessionsDir, piSessionsLocation } from '../../pi/session-files'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext, UsageRow } from '../model'
import { scanPiLogNative } from '../native-records'

const AGENT_ID = 'pi'
/** Maximum folder depth under the sessions root (sessions/<cwd-folder>/*.jsonl plus one extra). */
const MAX_DEPTH = 3

interface Pending {
  file: string
  cursor: FileCursor | null
  bytes: number
}

function isMissing(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException).code
  return code === 'ENOENT' || code === 'ENOTDIR'
}

/** Collects every `.jsonl` session log under `root`, or null when `root` does not exist. */
async function listLogs(root: string, log: ScanContext['log']): Promise<string[] | null> {
  let rootEntries: Dirent[]
  try {
    rootEntries = await readdir(root, { withFileTypes: true })
  } catch (error) {
    if (isMissing(error)) return null
    throw error
  }

  const files: string[] = []
  const visited = new Set<string>()
  const rootReal = await realpath(root).catch(() => path.resolve(root))
  visited.add(rootReal)

  const walk = async (dir: string, entries: Dirent[], depth: number): Promise<void> => {
    const subdirs: string[] = []
    for (const entry of entries) {
      const full = path.join(dir, entry.name)
      if (entry.name.endsWith('.jsonl') && !entry.isDirectory()) {
        files.push(full)
        continue
      }
      if (depth >= MAX_DEPTH) continue
      if (entry.isDirectory() || entry.isSymbolicLink()) subdirs.push(full)
    }
    await Promise.all(
      subdirs.map(async (sub) => {
        let info
        try {
          info = await stat(sub)
        } catch (error) {
          if (!isMissing(error)) log('warn', `Could not check ${sub}: ${(error as Error).message}`)
          return
        }
        if (!info.isDirectory()) return
        const real = await realpath(sub).catch(() => path.resolve(sub))
        if (visited.has(real)) return
        visited.add(real)
        let children: Dirent[]
        try {
          children = await readdir(sub, { withFileTypes: true })
        } catch (error) {
          if (!isMissing(error)) log('warn', `Could not list ${sub}: ${(error as Error).message}`)
          return
        }
        await walk(sub, children, depth + 1)
      }),
    )
  }

  await walk(root, rootEntries, 0)
  return files
}

async function changedLogs(
  files: readonly string[],
  context: ScanContext,
  agentId: AgentId,
): Promise<Pending[]> {
  const pending = await Promise.all(
    files.map(async (file): Promise<Pending | null> => {
      let info
      try {
        info = await stat(file, { bigint: true })
      } catch (error) {
        if (!isMissing(error)) {
          context.log('warn', `Could not check ${file}: ${(error as Error).message}`)
        }
        return null
      }
      if (!info.isFile()) return null
      const size = Number(info.size)
      const rawCursor = context.cursor(file)
      const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
      if (unchanged(cursor, size, info.mtimeNs)) return null
      const bytes = cursor && cursor.offset <= size ? size - cursor.offset : size
      return { file, cursor, bytes }
    }),
  )
  return pending.filter((item): item is Pending => item !== null)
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
      let foundAny = false
      const seenFiles = new Set<string>()
      const files: string[] = []
      const keyOf = (file: string): string =>
        context.platform === 'win32' ? file.toLowerCase() : file
      for (const root of roots) {
        const listed = await listLogs(root, context.log)
        if (!listed) continue
        foundAny = true
        for (const file of listed) {
          const real = await realpath(file).catch(() => path.resolve(file))
          const key = keyOf(real)
          if (seenFiles.has(key)) continue
          seenFiles.add(key)
          files.push(file)
        }
      }
      if (!foundAny) return false
      const pending = await changedLogs(files, context, agentId)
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
