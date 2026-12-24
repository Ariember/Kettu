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
import { FailedReads, type FileStamp } from '../failed-reads'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext, SessionTotals, UsageRow } from '../model'
import { scanClaudeLogNative } from '../native-records'
import { discoverClaudeLogsNative } from '../native-stats'
import { discoverExtraClaudeHomes } from './discovery'

const AGENT_ID = 'claude-code'

interface Pending extends FileStamp {
  file: string
  cursor: FileCursor | null
  /** What `plan` counted for it. */
  bytes: number
}

/** `chosen` is an agent's own configuration folder, which wins over the environment's. */
function configFolder(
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
  return config
}

/** `chosen` is an agent's own configuration folder, which wins over the environment's. */
export function projectsFolder(
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  chosen: string | null = null,
): string {
  const config = configFolder(env, home, platform, chosen)
  return (platform === 'win32' ? path.win32 : path.posix).join(config, 'projects')
}

/** The session a log belongs to, which names its file; null for a sub-agent's log. */
function sessionOf(file: string): string | null {
  if (/[\\/]subagents[\\/]/.test(file)) return null
  return file.endsWith('.jsonl.zst')
    ? path.basename(file, '.jsonl.zst')
    : path.basename(file, '.jsonl')
}

async function readLog(
  file: string,
  cursor: FileCursor | null,
  signal: AbortSignal,
  agentId: AgentId,
): Promise<{ rows: UsageRow[]; cursor: FileCursor; totals: SessionTotals | undefined }> {
  const sessionId = sessionOf(file)
  const result = await scanClaudeLogNative(
    {
      path: file,
      agentId,
      ...(sessionId ? { sessionId } : {}),
      ...(cursor && cursor.offset > 0 && cursor.tail !== null
        ? { cursorOffset: cursor.offset, cursorTail: cursor.tail }
        : {}),
      ...(cursor?.state ? { cursorState: cursor.state } : {}),
    },
    signal,
  )
  return {
    rows: result.rows,
    totals: result.totals,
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

function resolveExtraClaudeRoot(raw: string, home: string, platform: Platform): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const p = platform === 'win32' ? path.win32 : path.posix
  const resolved = p.resolve(home, trimmed)
  if (p.basename(resolved) === 'projects') return resolved
  const nested = p.join(resolved, 'projects')
  return existsSync(nested) ? nested : resolved
}

function claudeProjectRoots(
  agentId: AgentId,
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  extraPaths?: readonly string[],
  excludePaths?: readonly string[],
): string[] {
  const p = platform === 'win32' ? path.win32 : path.posix
  const primaryConfig = configFolder(env, home, platform)
  const roots = [p.join(primaryConfig, 'projects')]
  if (agentId === AGENT_ID) {
    for (const extraHome of discoverExtraClaudeHomes(
      primaryConfig,
      env,
      home,
      platform,
      excludePaths,
    )) {
      const candidate = p.join(extraHome, 'projects')
      if (!roots.includes(candidate)) roots.push(candidate)
    }
  }
  for (const extra of extraPaths ?? []) {
    const resolved = resolveExtraClaudeRoot(extra, home, platform)
    if (resolved && !roots.includes(resolved)) roots.push(resolved)
  }
  return roots
}

export function createClaudeReader(agentId: AgentId = AGENT_ID): LogReader {
  const failed = new FailedReads()
  return {
    agentId,

    locations(env, home, platform = process.platform, extraPaths, excludePaths) {
      return claudeProjectRoots(agentId, env, home, platform, extraPaths, excludePaths)
    },

    forAgent: (id) => createClaudeReader(id),

    async scan(context) {
      const roots = claudeProjectRoots(
        agentId,
        context.env,
        context.home,
        context.platform,
        context.extraPaths,
        context.excludePaths,
      )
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
        if (failed.waits(entry.path, { size: entry.size, mtimeNs })) continue
        const bytes =
          cursor && cursor.offset <= entry.size ? entry.size - cursor.offset : entry.size
        pending.push({ file: entry.path, cursor, bytes, size: entry.size, mtimeNs })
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
          await failed.add(item.file, error, item)
          context.log('warn', `Could not read ${item.file}: ${(error as Error).message}`)
        }
        if (read) context.commit(read.rows, read.cursor, read.totals)
        context.done(item.bytes)
      }
      return true
    },
  }
}

export const claudeReader: LogReader = createClaudeReader()
