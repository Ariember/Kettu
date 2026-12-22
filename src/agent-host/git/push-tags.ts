// On-demand detection of local tags (both lightweight and annotated) pointing to commits about
// to be pushed that do not yet exist on the target remote. Never called during status polling.

import type { PushTag } from '@shared/git'
import { expectOk, failureText, GIT_TIMEOUT_MS, type Exec, type ExecResult } from './exec'
import { parseLocalTags, parseOidLines, parseRemoteTagNames } from './parse'

const UNPUSHED_COMMIT_LIMIT = 1000
const LS_REMOTE_TIMEOUT_MS = 15_000
const LS_REMOTE_PATTERN_LIMIT = 50
const TAGS_PREFIX = 'refs/tags/'

export interface ReadUnpushedTagsOptions {
  /** Local branch being pushed, without refs/heads/. */
  branch: string
  /** Target remote name. */
  remote: string
  /** Target branch name on the remote, without refs/heads/. */
  remoteBranch: string
  /** Optional callback invoked if the remote ls-remote lookup fails. */
  onRemoteError?: (message: string) => void
}

function checkName(kind: string, value: string): string {
  if (value === '' || value.startsWith('-')) {
    throw new Error(`Unusable ${kind} name: ${value}`)
  }
  return value
}

function git(
  exec: Exec,
  cwd: string,
  args: string[],
  timeoutMs = GIT_TIMEOUT_MS,
): Promise<ExecResult> {
  return exec('git', args, { cwd, timeoutMs })
}

/** Reads all local tags pointing to commits, newest creator date first. */
async function readLocalTags(exec: Exec, cwd: string): Promise<PushTag[]> {
  const result = await git(exec, cwd, [
    'for-each-ref',
    '--sort=-creatordate',
    '--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objectname)%00%(*objecttype)',
    'refs/tags',
  ])
  return parseLocalTags(expectOk('git for-each-ref', result).stdout)
}

async function refExists(exec: Exec, cwd: string, ref: string): Promise<boolean> {
  const result = await git(exec, cwd, ['rev-parse', '--verify', '--quiet', ref])
  if (result.failure === null && result.code === 1) return false
  expectOk('git rev-parse', result)
  return true
}

/**
 * Lists unpushed commit OIDs (newest first, bounded by UNPUSHED_COMMIT_LIMIT).
 * Uses `refs/remotes/<remote>/<remoteBranch>..refs/heads/<branch>` when the remote-tracking
 * branch exists; otherwise uses `refs/heads/<branch> --not --remotes=<remote>/*` so a brand-new
 * branch excludes commits already reachable on the target remote without scanning full history.
 */
async function readUnpushedCommitOids(
  exec: Exec,
  cwd: string,
  branch: string,
  remote: string,
  remoteBranch: string,
): Promise<string[]> {
  const trackingRef = `refs/remotes/${remote}/${remoteBranch}`
  const hasTracking = await refExists(exec, cwd, trackingRef)
  const args = hasTracking
    ? [
        'rev-list',
        `--max-count=${UNPUSHED_COMMIT_LIMIT}`,
        `${trackingRef}..refs/heads/${branch}`,
        '--',
      ]
    : [
        'rev-list',
        `--max-count=${UNPUSHED_COMMIT_LIMIT}`,
        `refs/heads/${branch}`,
        '--not',
        `--remotes=${remote}/*`,
        '--',
      ]
  const result = await git(exec, cwd, args)
  return parseOidLines(expectOk('git rev-list', result).stdout)
}

/** Queries the remote for existing tags among `candidates`; returns null on remote/network error. */
async function readRemoteTagNames(
  exec: Exec,
  cwd: string,
  remote: string,
  candidates: readonly PushTag[],
  onRemoteError?: (message: string) => void,
): Promise<Set<string> | null> {
  const patterns =
    candidates.length <= LS_REMOTE_PATTERN_LIMIT
      ? candidates.map((tag) => `${TAGS_PREFIX}${tag.name}`)
      : []
  const result = await git(
    exec,
    cwd,
    ['ls-remote', '--tags', '--', remote, ...patterns],
    LS_REMOTE_TIMEOUT_MS,
  )
  if (result.failure !== null || result.code !== 0) {
    onRemoteError?.(failureText(result))
    return null
  }
  return parseRemoteTagNames(result.stdout)
}

/**
 * Finds local tags (both lightweight and annotated) on commits that are about to be pushed and
 * do not yet exist on `remote`. Only contacts the remote when local unpushed commits carry tags.
 */
export async function readUnpushedTags(
  exec: Exec,
  cwd: string,
  options: ReadUnpushedTagsOptions,
): Promise<PushTag[]> {
  const branch = checkName('branch', options.branch)
  const remote = checkName('remote', options.remote)
  const remoteBranch = checkName('branch', options.remoteBranch)

  const localTags = await readLocalTags(exec, cwd)
  if (localTags.length === 0) return []

  const unpushedOids = await readUnpushedCommitOids(exec, cwd, branch, remote, remoteBranch)
  if (unpushedOids.length === 0) return []

  const oidRank = new Map<string, number>()
  for (let i = 0; i < unpushedOids.length; i++) {
    oidRank.set(unpushedOids[i]!, i)
  }

  const candidates = localTags
    .filter((tag) => oidRank.has(tag.oid))
    .sort((a, b) => oidRank.get(a.oid)! - oidRank.get(b.oid)!)

  if (candidates.length === 0) return []

  const remoteTags = await readRemoteTagNames(exec, cwd, remote, candidates, options.onRemoteError)
  if (remoteTags === null) return []

  return candidates.filter((tag) => !remoteTags.has(tag.name))
}
