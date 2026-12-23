// Shared symlink canonicalization helpers for permission boundary evaluation.
//
// Resolves filesystem paths via `realpath` with a bounded ancestor walk for non-existent tail
// segments (such as files about to be created), while failing closed (`null`) on dangling
// symlinks, symlink loops, or unresolvable filesystem errors.

import { lstatSync, realpathSync } from 'node:fs'
import { lstat, realpath } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'

const MAX_ANCESTOR_DEPTH = 256
const DOT_DOT_SEGMENT = /(?:^|[/\\])\.\.(?:$|[/\\])/

// realpath on Windows can return extended-length prefixes; normalize standard drive/UNC forms
// back to plain paths so callers match project roots consistently.
function stripWindowsPrefix(value: string): string {
  if (/^\\\\\?\\UNC\\/i.test(value)) return `\\\\${value.slice(8)}`
  if (/^\\\\\?\\[A-Za-z]:[/\\]/.test(value)) return value.slice(4)
  return value
}

function isFullyQualified(target: string, isWin: boolean): boolean {
  if (!isWin) return target.startsWith('/')
  return /^[A-Za-z]:\\/.test(target) || /^\\\\[^\\]/.test(target)
}

function stripTrailingSeparators(target: string, isWin: boolean): string {
  const pathApi = isWin ? path.win32 : path.posix
  const root = pathApi.parse(target).root
  let trimmed = target
  while (
    trimmed.length > root.length &&
    (trimmed.endsWith('/') || (isWin && trimmed.endsWith('\\')))
  ) {
    trimmed = trimmed.slice(0, -1)
  }
  return trimmed
}

function qualifyForActiveHost(nativeTarget: string, isWin: boolean): string | null {
  if (isFullyQualified(nativeTarget, isWin)) {
    return stripTrailingSeparators(nativeTarget, isWin)
  }
  if (!isWin) {
    const base = stripTrailingSeparators(process.cwd(), false)
    const joined = base.endsWith('/') ? `${base}${nativeTarget}` : `${base}/${nativeTarget}`
    return stripTrailingSeparators(joined, false)
  }
  if (nativeTarget.startsWith('\\\\')) return null
  if (nativeTarget.startsWith('\\')) {
    const drive = path.win32.parse(process.cwd()).root.slice(0, 2)
    return stripTrailingSeparators(`${drive}${nativeTarget}`, true)
  }
  if (/^[A-Za-z]:/.test(nativeTarget)) {
    const driveBase = stripTrailingSeparators(path.win32.resolve(nativeTarget.slice(0, 2)), true)
    const rest = nativeTarget.slice(2)
    if (rest === '') return driveBase
    const joined = driveBase.endsWith('\\') ? `${driveBase}${rest}` : `${driveBase}\\${rest}`
    return stripTrailingSeparators(joined, true)
  }
  const base = stripTrailingSeparators(process.cwd(), true)
  const joined = base.endsWith('\\') ? `${base}${nativeTarget}` : `${base}\\${nativeTarget}`
  return stripTrailingSeparators(joined, true)
}

async function realpathAncestorWalk(initial: string, isWin: boolean): Promise<string | null> {
  const pathApi = isWin ? path.win32 : path.posix
  let current = stripTrailingSeparators(initial, isWin)
  const tail: string[] = []
  // Guard against malformed or cyclic parent chains.
  for (let depth = 0; depth < MAX_ANCESTOR_DEPTH; depth++) {
    try {
      const rawResolved = await realpath(current)
      const resolved = isWin ? stripWindowsPrefix(rawResolved) : rawResolved
      return tail.length > 0 ? pathApi.join(resolved, ...tail.reverse()) : resolved
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code === 'ENOENT') {
        const info = await lstat(current).catch(() => null)
        if (info?.isSymbolicLink()) return null
      } else if (code !== 'ENOTDIR') {
        return null
      }
      const parent = pathApi.dirname(current)
      if (parent === current) return null
      tail.push(pathApi.basename(current))
      current = parent
    }
  }
  return null
}

// Win32 realpath collapses `<symlink>\..` lexically before touching the filesystem, which would
// mask escapes through symlinked directories. Resolve each prefix before applying `..`.
async function resolveWindowsWithDotDot(initial: string): Promise<string | null> {
  const root = path.win32.parse(initial).root
  if (!root) return null
  const segments = initial
    .slice(root.length)
    .split('\\')
    .filter((seg) => seg !== '' && seg !== '.')
  let current = root
  for (const seg of segments) {
    if (seg === '..') {
      const resolved = await realpathAncestorWalk(current, true)
      if (resolved === null) return null
      current = path.win32.dirname(resolved)
    } else {
      current = path.win32.join(current, seg)
    }
  }
  return realpathAncestorWalk(current, true)
}

function realpathAncestorWalkSync(initial: string, isWin: boolean): string | null {
  const pathApi = isWin ? path.win32 : path.posix
  let current = stripTrailingSeparators(initial, isWin)
  const tail: string[] = []
  for (let depth = 0; depth < MAX_ANCESTOR_DEPTH; depth++) {
    try {
      const rawResolved = realpathSync.native(current)
      const resolved = isWin ? stripWindowsPrefix(rawResolved) : rawResolved
      return tail.length > 0 ? pathApi.join(resolved, ...tail.reverse()) : resolved
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code === 'ENOENT') {
        try {
          if (lstatSync(current).isSymbolicLink()) return null
        } catch {
          // Path segment genuinely does not exist; walk up to the nearest existing ancestor.
        }
      } else if (code !== 'ENOTDIR') {
        return null
      }
      const parent = pathApi.dirname(current)
      if (parent === current) return null
      tail.push(pathApi.basename(current))
      current = parent
    }
  }
  return null
}

function resolveWindowsWithDotDotSync(initial: string): string | null {
  const root = path.win32.parse(initial).root
  if (!root) return null
  const segments = initial
    .slice(root.length)
    .split('\\')
    .filter((seg) => seg !== '' && seg !== '.')
  let current = root
  for (const seg of segments) {
    if (seg === '..') {
      const resolved = realpathAncestorWalkSync(current, true)
      if (resolved === null) return null
      current = path.win32.dirname(resolved)
    } else {
      current = path.win32.join(current, seg)
    }
  }
  return realpathAncestorWalkSync(current, true)
}

/**
 * Resolves symlinks asynchronously for `target`, falling back to the nearest existing ancestor
 * when the tail does not exist yet (for example a new file created by a write tool). Returns
 * `null` on dangling symlinks, symlink loops, or other unresolvable filesystem errors so callers
 * fail closed.
 *
 * Preserves `..` segments before querying `realpath` so paths traversing through a symlinked
 * directory (for example `<cwd>/dirlink/../outside.txt`) resolve via the kernel instead of
 * collapsing lexically.
 */
export async function realpathWithMissingTail(
  target: string,
  platform: Platform = process.platform as Platform,
): Promise<string | null> {
  if (target === '' || target.includes('\0')) return null
  const isWin = platform === 'win32'
  const pathApi = isWin ? path.win32 : path.posix
  const nativeTarget = isWin ? stripWindowsPrefix(target.replace(/\//g, '\\')) : target
  if (isWin !== (process.platform === 'win32')) {
    return pathApi.resolve(nativeTarget)
  }
  const current = qualifyForActiveHost(nativeTarget, isWin)
  if (current === null) return null
  if (isWin && DOT_DOT_SEGMENT.test(current)) {
    return resolveWindowsWithDotDot(current)
  }
  return realpathAncestorWalk(current, isWin)
}

/**
 * Synchronous counterpart to `realpathWithMissingTail` for synchronous policy evaluators.
 * Skips host filesystem calls when evaluating a foreign OS family (for example `win32` fixtures
 * tested on POSIX), and returns `null` when a target is not absolute on the active OS or cannot
 * be resolved cleanly (dangling symlink, symlink loop, or filesystem error).
 */
export function realpathWithMissingTailSync(
  target: string,
  platform: Platform = process.platform as Platform,
): string | null {
  if (target === '' || target.includes('\0')) return null
  const isWin = platform === 'win32'
  const pathApi = isWin ? path.win32 : path.posix
  const nativeTarget = isWin ? stripWindowsPrefix(target.replace(/\//g, '\\')) : target
  if (isWin !== (process.platform === 'win32')) {
    return pathApi.normalize(nativeTarget)
  }
  if (!isFullyQualified(nativeTarget, isWin)) {
    return null
  }
  const current = stripTrailingSeparators(nativeTarget, isWin)
  if (isWin && DOT_DOT_SEGMENT.test(current)) {
    return resolveWindowsWithDotDotSync(current)
  }
  return realpathAncestorWalkSync(current, isWin)
}
