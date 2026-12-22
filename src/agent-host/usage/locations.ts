// Canonicalization and cross-instance deduplication for local usage log folders.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { pathKey } from '../paths'
import {
  canonicalLocationKeyNative,
  deduplicateCanonicalLocationsNative,
  deduplicateReaderLocationsNative,
} from './native-stats'

export type RealpathFn = (value: string) => Promise<string>

function pathApi(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

async function resolveWithCustomRealpath(
  resolved: string,
  p: path.PlatformPath,
  resolveRealpath: RealpathFn,
): Promise<string> {
  const tail: string[] = []
  let current = resolved
  for (;;) {
    try {
      const real = await resolveRealpath(current)
      return tail.length === 0 ? real : p.join(real, ...tail.reverse())
    } catch (error) {
      const code = (error as NodeJS.ErrnoException | null)?.code
      if (code !== 'ENOENT' && code !== 'ENOTDIR') return resolved
      const parent = p.dirname(current)
      if (parent === current) return resolved
      tail.push(p.basename(current))
      current = parent
    }
  }
}

/**
 * Normalizes a log folder path for cross-instance comparison: resolves relative paths against
 * `home`, follows symlinks on the deepest existing ancestor, and applies platform case rules.
 */
export async function canonicalLocationKey(
  rawPath: string,
  home: string,
  platform: Platform,
  resolveRealpath?: RealpathFn,
): Promise<string> {
  if (!resolveRealpath) {
    return canonicalLocationKeyNative(rawPath, home, platform)
  }
  const p = pathApi(platform)
  const resolved = p.resolve(home, rawPath.trim())
  const canonical = await resolveWithCustomRealpath(resolved, p, resolveRealpath)
  return pathKey(canonical, platform)
}

export interface ReaderLocationInput {
  agentId: AgentId
  locations: readonly string[]
}

export interface DedupeResult {
  /** Maps a deduplicated instance to the earlier instance of the same harness that owns its logs. */
  sharedWith: Map<AgentId, AgentId>
  /** Canonical location keys computed for each instance. */
  canonicalKeys: Map<AgentId, string[]>
}

function toDedupeMaps(raw: {
  sharedWith: Record<string, string>
  canonicalKeys: Record<string, string[]>
}): DedupeResult {
  const sharedWith = new Map<AgentId, AgentId>()
  for (const [agent, owner] of Object.entries(raw.sharedWith)) {
    sharedWith.set(agent as AgentId, owner as AgentId)
  }
  const canonicalKeys = new Map<AgentId, string[]>()
  for (const [agent, keys] of Object.entries(raw.canonicalKeys)) {
    canonicalKeys.set(agent as AgentId, keys)
  }
  return { sharedWith, canonicalKeys }
}

/**
 * Deduplicates log locations across instances of the same harness in priority order (default
 * instance first, then added instances in settings order). An instance whose log folders are all
 * already claimed by an earlier instance of the same harness is marked `sharedWith` that owner.
 */
export async function deduplicateReaderLocations(
  entries: readonly ReaderLocationInput[],
  home: string,
  platform: Platform,
  resolveRealpath?: RealpathFn,
): Promise<DedupeResult> {
  if (!resolveRealpath) {
    return toDedupeMaps(await deduplicateReaderLocationsNative(entries, home, platform))
  }
  const canonicalEntries = await Promise.all(
    entries.map(async (entry) => ({
      agentId: entry.agentId,
      locations: await Promise.all(
        entry.locations.map((loc) => canonicalLocationKey(loc, home, platform, resolveRealpath)),
      ),
    })),
  )
  return toDedupeMaps(deduplicateCanonicalLocationsNative(canonicalEntries))
}
