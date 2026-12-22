// Copies a project's local files, such as `.env`, into a new worktree. Every entry is a literal
// path inside the project; nothing is read from outside the project or written outside the
// worktree, and nothing that is already there is overwritten.

import type { Platform } from '@shared/platform'
import { HostError } from '../errors'
import { expectOk, GIT_TIMEOUT_MS, type Exec } from '../git/exec'
import { isAbsolutePath } from '../paths'
import type { CopyResult } from './api'
import { nativeApplyCopyLocalFiles, nativeErrnoError, nativePlanCopyLocalFiles } from './native'

export const INCLUDE_FILE = '.worktreeinclude'

const LS_FILES_BATCH_SIZE = 64

/** The entries of a `.worktreeinclude`: one path per line, `#` starting a comment line. */
export function parseWorktreeInclude(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== '' && !line.startsWith('#'))
}

/** The refused entries' reasons: the words for logs, and a name to say them in the user's language. */
const REFUSALS = {
  nul: 'contains a NUL character',
  glob: 'globs are not supported',
  absolute: 'absolute paths are not allowed',
  colon: 'contains ":"',
  dotdot: '".." is not allowed',
  itself: 'names the project itself',
  git: 'names git metadata',
} as const
export type IncludeProblem = keyof typeof REFUSALS

function refused(problem: IncludeProblem): { reason: string; problem: IncludeProblem } {
  return { reason: REFUSALS[problem], problem }
}

/**
 * The entry as a relative path with `/` separators, or the reason it is refused. Globs are
 * refused rather than read literally, since a user who wrote one expects it to match.
 */
export function checkIncludeEntry(
  entry: string,
  platform: Platform,
): { path: string } | { reason: string; problem: IncludeProblem } {
  if (entry.includes('\0')) return refused('nul')
  if (/[*?[]/.test(entry)) return refused('glob')
  const slashed = platform === 'win32' ? entry.replace(/\\/g, '/') : entry
  if (isAbsolutePath(entry, platform) || slashed.startsWith('/')) return refused('absolute')
  // Drive-relative paths and alternate data streams.
  if (platform === 'win32' && slashed.includes(':')) return refused('colon')
  const parts = slashed.split('/').filter((part) => part !== '' && part !== '.')
  if (parts.includes('..')) return refused('dotdot')
  if (parts.length === 0) return refused('itself')
  if (parts[0]!.toLowerCase() === '.git') return refused('git')
  return { path: parts.join('/') }
}

/** Copies what `.worktreeinclude` and `extra` name; both paths canonical. */
export async function copyLocalFiles(
  exec: Exec,
  platform: Platform,
  projectPath: string,
  worktreePath: string,
  extra: string[],
): Promise<CopyResult> {
  const plan = await nativePlanCopyLocalFiles(projectPath, extra, platform)
  if (!plan.ok) {
    throw nativeErrnoError(plan.errorCode, plan.errorMessage)
  }
  if (plan.candidates.length === 0) {
    return { copied: [], skipped: plan.skipped }
  }

  const tracked = await trackedFilesFor(exec, projectPath, plan.candidates)
  const applied = await nativeApplyCopyLocalFiles({
    projectPath,
    worktreePath,
    candidates: plan.candidates,
    tracked,
    platform,
  })
  if (!applied.ok) {
    throw nativeErrnoError(applied.errorCode, applied.errorMessage)
  }
  return {
    copied: applied.copied,
    skipped: [...plan.skipped, ...applied.skipped],
  }
}

/** The files git tracks at or under `candidates`, as `/`-separated paths relative to the project. */
async function trackedFilesFor(
  exec: Exec,
  projectPath: string,
  candidates: readonly string[],
): Promise<string[]> {
  const tracked = new Set<string>()
  for (let i = 0; i < candidates.length; i += LS_FILES_BATCH_SIZE) {
    const batch = candidates.slice(i, i + LS_FILES_BATCH_SIZE)
    const result = await exec('git', ['--literal-pathspecs', 'ls-files', '-z', '--', ...batch], {
      cwd: projectPath,
      timeoutMs: GIT_TIMEOUT_MS,
    })
    try {
      expectOk('git ls-files', result)
    } catch (error) {
      throw new HostError('git_error', (error as Error).message)
    }
    for (const file of result.stdout.split('\0')) {
      if (file !== '') tracked.add(file)
    }
  }
  return [...tracked]
}
