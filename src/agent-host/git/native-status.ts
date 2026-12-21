// Native host-kernel bridge for git status porcelain v2 parsing, with JS fallback
// when running outside a native desktop bundle.

import type { ChangedFile } from '@shared/git'
import { hostKernel, nativeHost, nativeTask } from '../native-kernel'
import {
  foldGitPath,
  parseNumstat,
  parsePorcelainFiles,
  parsePorcelainStatus,
  parsePorcelainEntries,
  parsePorcelainStatusSnapshot,
  withLineCounts,
  type PorcelainFiles,
  type PorcelainStatusSnapshot,
} from './parse'

type StatusSummary = Pick<PorcelainStatusSnapshot, 'status' | 'changedCount'>

// A repository list has no need for the full tracked records or stat paths.
export async function parseStatusSummary(output: string): Promise<StatusSummary> {
  if (nativeHost) return hostKernel().parseStatus(output)
  const { paths, untrackedPaths, folders } = parsePorcelainEntries(output)
  return {
    status: parsePorcelainStatus(output),
    changedCount: paths.length + untrackedPaths.length + folders.length,
  }
}

interface NativeChangesOutput {
  files: ChangedFile[]
  submodules: string[]
  stagedDeletedWithUntracked: string[]
  stagedDeletedUntrackedCandidates: [string, string[]][]
  needsUnicodeFold: boolean
  stagedDeletedPaths: string[]
  untrackedPaths: string[]
}

export interface ParseChangesOptions {
  limit: number | null
  numstat: string | null
}

/**
 * Parses `git status --porcelain=v2 --branch -z` into status counts and fingerprint inputs
 * in a single pass, offloading to the native host kernel when bundled.
 */
export async function parseStatusSnapshot(
  porcelain: string,
  fingerprintLimit: number,
): Promise<PorcelainStatusSnapshot> {
  return nativeHost
    ? hostKernel().parseStatus(porcelain, fingerprintLimit)
    : parsePorcelainStatusSnapshot(porcelain, fingerprintLimit)
}

/**
 * Parses `git status --porcelain=v2 -z` and optional `git diff --numstat -z` output,
 * applying any entry limit and line-count merge in the native host kernel when bundled.
 */
export async function parseChangesSnapshot(
  porcelain: string,
  options: ParseChangesOptions,
): Promise<PorcelainFiles> {
  const { limit, numstat } = options
  const nativeLimit = limit !== null && Number.isInteger(limit) && limit >= 0 ? limit : null
  const native = nativeTask<NativeChangesOutput>(
    'git.parseChanges',
    { limit: nativeLimit, numstat },
    porcelain,
  )
  if (native !== undefined) {
    const parsed = await native
    const files =
      limit !== null && nativeLimit === null ? parsed.files.slice(0, limit) : parsed.files
    return materializeChanges(parsed, files)
  }
  const { files, submodules, stagedDeletedWithUntracked, stagedDeletedUntrackedCandidates } =
    parsePorcelainFiles(porcelain)
  const listed = limit === null ? files : files.slice(0, limit)
  return {
    files: numstat !== null ? withLineCounts(listed, parseNumstat(numstat)) : listed,
    submodules,
    stagedDeletedWithUntracked,
    stagedDeletedUntrackedCandidates,
  }
}

function materializeChanges(raw: NativeChangesOutput, files: ChangedFile[]): PorcelainFiles {
  const submodules = new Set(raw.submodules)
  const stagedDeletedWithUntracked = new Set(raw.stagedDeletedWithUntracked)
  let stagedDeletedUntrackedCandidates: Map<string, string[]>

  if (raw.needsUnicodeFold) {
    stagedDeletedUntrackedCandidates = new Map()
    const untrackedByFolded = new Map<string, string[]>()
    for (const path of raw.untrackedPaths) {
      const folded = foldGitPath(path)
      const bucket = untrackedByFolded.get(folded)
      if (bucket) bucket.push(path)
      else untrackedByFolded.set(folded, [path])
    }
    for (const path of raw.stagedDeletedPaths) {
      const candidates = untrackedByFolded.get(foldGitPath(path))
      if (candidates) stagedDeletedUntrackedCandidates.set(path, [...candidates])
    }
  } else {
    stagedDeletedUntrackedCandidates = new Map(raw.stagedDeletedUntrackedCandidates)
  }

  return {
    files,
    submodules,
    stagedDeletedWithUntracked,
    stagedDeletedUntrackedCandidates,
  }
}
