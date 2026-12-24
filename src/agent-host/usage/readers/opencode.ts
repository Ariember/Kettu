// OpenCode's usage from its SQLite database, read asynchronously in the native host kernel:
// one row per completed assistant or compaction message.
// Ported from cc-switch, https://github.com/farion1231/cc-switch/blob/7da2553/src-tauri/src/services/session_usage_opencode.rs
// Copyright (c) 2025 Jason Young. MIT License.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { FailedReads } from '../failed-reads'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext } from '../model'
import {
  fromNativeUsageRow,
  listOpenCodeSessionsNative,
  scanOpenCodeSessionsNative,
  statSqliteFilesNative,
  type NativeOpenCodeSessionInfo,
} from '../native-stats'

const AGENT_ID = 'opencode'

/** Where an agent built on OpenCode's storage keeps its database, and how its rows are named. */
export interface OpenCodeStore {
  /** The agent the store belongs to: it prefixes the row keys, and its own cursors carry no prefix. */
  agentId: AgentId
  /** The folder in the XDG data home. */
  folder: string
  /** The variable naming the database: a path, or a file in the data folder. */
  variable: string
  file: string
  /** Leaves out messages from before their session was created, which a fork copies in. */
  skipCopied?: boolean
}

const OPENCODE: OpenCodeStore = {
  agentId: AGENT_ID,
  folder: 'opencode',
  variable: 'OPENCODE_DB',
  file: 'opencode.db',
  // A fork copies its parent's settled messages, tokens included, under new ids.
  skipCopied: true,
}

function pathModule(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

/** The database as OpenCode resolves it: `OPENCODE_DB` is taken from its data folder. */
function databasePath(
  store: OpenCodeStore,
  env: ScanContext['env'],
  home: string,
  platform: Platform,
): string | null {
  const p = pathModule(platform)
  const variable = (name: string): string | null => {
    const value = env[name]
    return value && value.trim() !== '' ? value : null
  }
  // A relative XDG_DATA_HOME is taken from the home directory, where agents are spawned.
  const xdg = variable('XDG_DATA_HOME')
  const data = p.join(xdg ? p.resolve(home, xdg) : p.join(home, '.local', 'share'), store.folder)
  const file = variable(store.variable) ?? store.file
  return file === ':memory:' ? null : p.resolve(data, file)
}

function resolveExtraDatabasePath(
  store: OpenCodeStore,
  raw: string,
  home: string,
  platform: Platform,
): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const p = pathModule(platform)
  const resolved = p.resolve(home, trimmed)
  if (resolved.endsWith('.db') || resolved.endsWith('.sqlite')) return resolved
  return p.join(resolved, store.file)
}

function databasePaths(
  store: OpenCodeStore,
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  extraPaths?: readonly string[],
): string[] {
  const list: string[] = []
  const primary = databasePath(store, env, home, platform)
  if (primary) list.push(primary)
  for (const extra of extraPaths ?? []) {
    const resolved = resolveExtraDatabasePath(store, extra, home, platform)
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

function readWatermark(cursor: FileCursor | null): number | null {
  if (!cursor?.state) return null
  try {
    const updated = (JSON.parse(cursor.state) as { updated?: unknown } | null)?.updated
    return typeof updated === 'number' ? updated : null
  } catch {
    return null
  }
}

const cursorIdOf = (store: OpenCodeStore, agentId: AgentId, id: string): string =>
  agentId === store.agentId ? id : `${agentId}:${id}`

const cursorOf = (
  store: OpenCodeStore,
  agentId: AgentId,
  id: string,
  state: string | null,
): FileCursor => ({
  id: cursorIdOf(store, agentId, id),
  agentId,
  size: 0,
  mtimeNs: 0n,
  offset: 0,
  tail: null,
  state,
})

/** Reads the sessions that changed via the native Rust SQLite reader. */
async function readDatabase(
  file: string,
  agentId: AgentId,
  context: ScanContext,
  store: OpenCodeStore,
): Promise<{ complete: boolean; busy: boolean }> {
  const listed = await listOpenCodeSessionsNative(file)
  context.signal.throwIfAborted()
  if (listed.busy) return { complete: false, busy: true }
  if (listed.layout === 0) return { complete: true, busy: false }

  const changed: NativeOpenCodeSessionInfo[] = []
  const prevStates = new Map<string, string | null>()
  const updatedById = new Map<string, number>()

  for (const session of listed.sessions) {
    const id = `${file}#${session.id}`
    const rawCursor = context.cursor(cursorIdOf(store, agentId, id))
    const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
    const read = readWatermark(cursor)
    if (read !== null && session.updated <= read) continue
    changed.push(session)
    prevStates.set(session.id, cursor?.state ?? null)
    updatedById.set(session.id, session.updated)
  }

  if (changed.length === 0) return { complete: true, busy: false }

  const scanned = await scanOpenCodeSessionsNative({
    file,
    agentId,
    layout: listed.layout,
    sessions: changed,
    keyPrefix: store.agentId,
    skipCopied: store.skipCopied === true,
  })
  context.signal.throwIfAborted()
  for (const warning of scanned.warnings) context.log('warn', warning)

  for (const batch of scanned.batches) {
    const id = `${file}#${batch.sessionId}`
    const before = prevStates.get(batch.sessionId) ?? null
    const updated = updatedById.get(batch.sessionId) ?? 0
    const state = batch.incomplete ? before : JSON.stringify({ updated })
    const rows = batch.rows.map((row) => fromNativeUsageRow(row))
    if (rows.length > 0 || state !== before) {
      context.commit(rows, cursorOf(store, agentId, id, state))
    }
  }

  return { complete: scanned.complete, busy: scanned.busy }
}

/** A reader of an OpenCode-style database, such as a fork's that keeps OpenCode's tables. */
export function createOpenCodeStoreReader(
  store: OpenCodeStore,
  agentId: AgentId = store.agentId,
): LogReader {
  const failed = new FailedReads()
  const partly = new FailedReads()
  return {
    agentId,
    locations(env, home, platform = process.platform, extraPaths) {
      return databasePaths(store, env, home, platform, extraPaths)
    },
    forAgent: (id) => createOpenCodeStoreReader(store, id),
    async scan(context) {
      const files = databasePaths(
        store,
        context.env,
        context.home,
        context.platform,
        context.extraPaths,
      )
      const changes = await statSqliteFilesNative(files)
      if (changes.length === 0) return false

      const pending: { file: string; size: number; mtimeNs: bigint; bytes: number }[] = []
      for (const change of changes) {
        const mtimeNs = BigInt(change.mtimeNs)
        const rawCursor = context.cursor(cursorIdOf(store, agentId, change.file))
        const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
        if (unchanged(cursor, change.size, mtimeNs)) continue
        if (partly.waits(change.file, { size: change.size, mtimeNs })) continue
        pending.push({ file: change.file, size: change.size, mtimeNs, bytes: change.bytes })
      }
      if (pending.length === 0) return true

      context.signal.throwIfAborted()
      context.plan(
        pending.length,
        pending.reduce((sum, item) => sum + item.bytes, 0),
      )
      for (const item of pending) {
        context.signal.throwIfAborted()
        try {
          failed.recall(item.file, item)
          const outcome = await readDatabase(item.file, agentId, context, store)
          if (outcome.busy) {
            await partly.add(item.file, new Error('busy'), item)
            context.log('info', `${item.file} is busy; it is read again later`)
          } else if (outcome.complete) {
            context.commit([], {
              ...cursorOf(store, agentId, item.file, null),
              size: item.size,
              mtimeNs: item.mtimeNs,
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

export function createOpenCodeReader(agentId: AgentId = AGENT_ID): LogReader {
  return createOpenCodeStoreReader(OPENCODE, agentId)
}

export const opencodeReader: LogReader = createOpenCodeReader()
