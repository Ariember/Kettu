// Grok CLI local usage log reader:
// Scans `~/.grok/agent-host/sessions/*/usage.json` (and legacy `~/.grok/sessions/*/usage.json`),
// pairing each with sibling `meta.json` via the native Rust host kernel.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { unchanged } from '../lines'
import type { FileCursor, LogReader, ScanContext } from '../model'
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
  size: number
  mtimeNs: bigint
  metaMtimeNs: bigint
}

function pathModule(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

function nonEmpty(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return trimmed ? trimmed : null
}

/** Resolves the Grok configuration root (`GROK_HOME` when set, otherwise `~/.grok`). */
export function grokHomeDir(env: ScanContext['env'], home: string, platform: Platform): string {
  const p = pathModule(platform)
  const moved = nonEmpty(env.GROK_HOME)
  return moved ? p.resolve(home, moved) : p.join(home, '.grok')
}

/** Returns Grok session usage scan roots (`agent-host/sessions` plus legacy TUI `sessions`). */
export function grokSessionRoots(
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  extraPaths?: readonly string[],
): string[] {
  const p = pathModule(platform)
  const base = grokHomeDir(env, home, platform)
  const roots = [p.join(base, 'agent-host', 'sessions'), p.join(base, 'sessions')]
  for (const extra of extraPaths ?? []) {
    const trimmed = extra.trim()
    if (!trimmed) continue
    const resolved = p.resolve(home, trimmed)
    if (p.basename(resolved) === 'sessions') {
      roots.push(resolved)
    } else {
      roots.push(p.join(resolved, 'agent-host', 'sessions'), p.join(resolved, 'sessions'), resolved)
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

export function createGrokReader(agentId: AgentId = AGENT_ID): LogReader {
  return {
    agentId,

    locations(env, home, platform = process.platform, extraPaths) {
      const p = pathModule(platform)
      const roots = [grokSessionRoots(env, home, platform)[0]!]
      for (const extra of extraPaths ?? []) {
        const trimmed = extra.trim()
        if (!trimmed) continue
        const resolved = p.resolve(home, trimmed)
        if (!roots.includes(resolved)) roots.push(resolved)
      }
      return roots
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
      for (const entry of discovered.sessions) {
        const mtimeNs = BigInt(entry.mtimeNs)
        const metaMtimeNs = BigInt(entry.metaMtimeNs)
        const rawCursor = context.cursor(entry.usageFile)
        const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
        const state = restoreState(cursor?.state)
        if (unchanged(cursor, entry.size, mtimeNs) && state?.metaMtimeNs === String(metaMtimeNs)) {
          continue
        }
        pending.push({
          usageFile: entry.usageFile,
          metaFile: entry.metaFile,
          sessionDirName: entry.sessionDirName,
          size: entry.size,
          mtimeNs,
          metaMtimeNs,
        })
      }

      context.plan(
        pending.length,
        pending.reduce((sum, item) => sum + item.size, 0),
      )

      for (const item of pending) {
        context.signal.throwIfAborted()
        const result = await scanGrokSessionNative(
          {
            usageFile: item.usageFile,
            ...(item.metaMtimeNs > 0n ? { metaFile: item.metaFile } : {}),
            agentId,
            fallbackSessionId: item.sessionDirName,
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
        }
        context.done(item.size)
      }

      return true
    },
  }
}

export const grokReader: LogReader = createGrokReader()
