// Claude Code's usage from its session logs: one row per API message, taken from the assistant
// lines that carry the message's usage.
// Ported from cc-switch, https://github.com/farion1231/cc-switch/blob/7da2553/src-tauri/src/services/session_usage.rs
// Copyright (c) 2025 Jason Young. MIT License.

import { existsSync } from 'node:fs'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { configLocations } from '../../agent-details'
import { getEnv } from '../../find-command'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext, UsageRow } from '../model'
import { scanClaudeLogNative } from '../native-records'
import { discoverClaudeLogsNative } from '../native-stats'

const AGENT_ID = 'claude-code'

interface Pending {
  file: string
  cursor: FileCursor | null
  /** What `plan` counted for it. */
  bytes: number
}

/** `chosen` is an agent's own configuration folder, which wins over the environment's. */
export function projectsFolder(
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  chosen: string | null = null,
): string {
  const config = configLocations(
    AGENT_ID,
    (name) => getEnv(env, name, platform)?.trim(),
    home,
    platform,
    chosen,
  ).find((item) => item.id === 'folder')?.candidates[0]
  if (!config) throw new Error('Claude Code has no configuration folder')
  return (platform === 'win32' ? path.win32 : path.posix).join(config, 'projects')
}

async function readLog(
  file: string,
  cursor: FileCursor | null,
  signal: AbortSignal,
  agentId: AgentId,
): Promise<{ rows: UsageRow[]; cursor: FileCursor }> {
  const result = await scanClaudeLogNative(
    {
      path: file,
      agentId,
      ...(cursor && cursor.offset > 0 && cursor.tail !== null
        ? { cursorOffset: cursor.offset, cursorTail: cursor.tail }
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
      state: null,
    },
  }
}

function resolveExtraClaudeRoot(raw: string, home: string, platform: Platform): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const p = platform === 'win32' ? path.win32 : path.posix
  const resolved = p.resolve(home, trimmed)
  if (p.basename(resolved) === 'projects') return resolved
  const nested = p.join(resolved, 'projects')
  return existsSync(nested) ? nested : resolved
}

export function createClaudeReader(agentId: AgentId = AGENT_ID): LogReader {
  return {
    agentId,

    locations(env, home, platform = process.platform, extraPaths) {
      const roots = [projectsFolder(env, home, platform)]
      for (const extra of extraPaths ?? []) {
        const resolved = resolveExtraClaudeRoot(extra, home, platform)
        if (resolved && !roots.includes(resolved)) roots.push(resolved)
      }
      return roots
    },

    forAgent: (id) => createClaudeReader(id),

    async scan(context) {
      const roots = [projectsFolder(context.env, context.home, context.platform)]
      for (const extra of context.extraPaths ?? []) {
        const resolved = resolveExtraClaudeRoot(extra, context.home, context.platform)
        if (resolved && !roots.includes(resolved)) roots.push(resolved)
      }
      const discovered = await discoverClaudeLogsNative(roots, context.platform)
      for (const warning of discovered.warnings) context.log('warn', warning)
      if (!discovered.foundAny) return false

      const pending: Pending[] = []
      for (const entry of discovered.files) {
        const mtimeNs = BigInt(entry.mtimeNs)
        const rawCursor = context.cursor(entry.path)
        // Ignore a cursor committed under a different agentId so ownership transfers re-attribute rows.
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
          // Not committed, so the next scan tries the file again.
          context.log('warn', `Could not read ${item.file}: ${(error as Error).message}`)
        }
        if (read) context.commit(read.rows, read.cursor)
        context.done(item.bytes)
      }
      return true
    },
  }
}

export const claudeReader: LogReader = createClaudeReader()
