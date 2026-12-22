// Claude Code's usage from its session logs: one row per API message, taken from the assistant
// lines that carry the message's usage.
// Ported from cc-switch, https://github.com/farion1231/cc-switch/blob/7da2553/src-tauri/src/services/session_usage.rs
// Copyright (c) 2025 Jason Young. MIT License.

import { existsSync, type Dirent } from 'node:fs'
import { readdir, realpath, stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { configLocations } from '../../agent-details'
import { getEnv } from '../../find-command'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext, UsageRow } from '../model'
import { scanClaudeLogNative } from '../native-records'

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

function isMissing(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException).code
  return code === 'ENOENT' || code === 'ENOTDIR'
}

// Symlinks are kept as candidates, since cc-switch follows them; stat and readdir sort them out.
const isLog = (entry: Dirent): boolean => entry.name.endsWith('.jsonl') && !entry.isDirectory()
const mayBeFolder = (entry: Dirent): boolean => entry.isDirectory() || entry.isSymbolicLink()

async function entries(folder: string, log: ScanContext['log']): Promise<Dirent[]> {
  try {
    return await readdir(folder, { withFileTypes: true })
  } catch (error) {
    if (!isMissing(error)) log('warn', `Could not list ${folder}: ${(error as Error).message}`)
    return []
  }
}

/** A project's sessions, their subagents and workflow subagents, at cc-switch's fixed depths. */
async function projectLogs(project: string, log: ScanContext['log']): Promise<string[]> {
  const files: string[] = []
  for (const entry of await entries(project, log)) {
    const session = path.join(project, entry.name)
    if (isLog(entry)) {
      files.push(session)
      continue
    }
    if (!mayBeFolder(entry)) continue
    const subagents = path.join(session, 'subagents')
    for (const child of await entries(subagents, log)) {
      const childPath = path.join(subagents, child.name)
      if (isLog(child)) files.push(childPath)
      else if (child.name === 'workflows' && mayBeFolder(child)) {
        for (const workflow of await entries(childPath, log)) {
          if (!mayBeFolder(workflow)) continue
          const workflowPath = path.join(childPath, workflow.name)
          for (const file of await entries(workflowPath, log)) {
            if (isLog(file)) files.push(path.join(workflowPath, file.name))
          }
        }
      }
    }
  }
  return files
}

/** Every log under `root`, or null when there is no such folder. */
async function listLogs(root: string, log: ScanContext['log']): Promise<string[] | null> {
  let projects: Dirent[]
  try {
    projects = await readdir(root, { withFileTypes: true })
  } catch (error) {
    if (isMissing(error)) return null
    throw error
  }
  const found = await Promise.all(
    projects.filter(mayBeFolder).map((project) => projectLogs(path.join(root, project.name), log)),
  )
  return found.flat()
}

/** The files that changed since their cursors, with the bytes left to read in each. */
async function changedLogs(
  files: string[],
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
      // Ignore a cursor committed under a different agentId so ownership transfers re-attribute rows.
      const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
      if (unchanged(cursor, size, info.mtimeNs)) return null
      const bytes = cursor && cursor.offset <= size ? size - cursor.offset : size
      return { file, cursor, bytes }
    }),
  )
  return pending.filter((item) => item !== null)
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
