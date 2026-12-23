// Target confirmation and drift protection for git.createPullRequest.

import type { PullRequestExpectedTarget } from '@shared/agent-host'
import {
  GITHUB_LOGIN,
  isRepositoryName,
  isValidStashOid,
  pullRequestTargetOf,
  type GitStatus,
  type PullRequestTarget,
  type PushTarget,
} from '@shared/git'
import { HostError, invalidParams } from '../errors'
import { t } from '../i18n'

const MAX_REF_CHARS = 128
const INVALID_REF_RE = /[\s~^:?*[\\\0]/
const EXPECTED_KEYS = new Set(['headBranch', 'headOid', 'baseRepo', 'headRepo', 'headRef'])

export type GithubRemotePushTarget = Extract<PushTarget, { kind: 'remote' }> & {
  github: { owner: string; repo: string }
}

export interface VerifiedPullRequestTarget {
  base: { owner: string; repo: string }
  to: GithubRemotePushTarget
  target: PullRequestTarget
}

function isValidRefName(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_REF_CHARS &&
    !value.startsWith('-') &&
    !INVALID_REF_RE.test(value)
  )
}

function isGithubOwnerRepo(value: unknown): value is string {
  if (typeof value !== 'string') return false
  const slash = value.indexOf('/')
  if (slash <= 0 || slash !== value.lastIndexOf('/')) return false
  const owner = value.slice(0, slash)
  const repo = value.slice(slash + 1)
  return GITHUB_LOGIN.test(owner) && isRepositoryName(repo)
}

/** Validates an optional expected pull request target without echoing input in error messages. */
export function parsePullRequestExpectedTarget(value: unknown): PullRequestExpectedTarget {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw invalidParams('expected must be an object')
  }
  const record = value as Record<string, unknown>
  for (const key of Object.keys(record)) {
    if (!EXPECTED_KEYS.has(key)) {
      throw invalidParams('expected contains an unexpected field')
    }
  }
  if (!isValidRefName(record.headBranch)) {
    throw invalidParams('expected.headBranch is not a branch name')
  }
  if (typeof record.headOid !== 'string' || !isValidStashOid(record.headOid)) {
    throw invalidParams('expected.headOid must be a full commit id')
  }
  if (!isGithubOwnerRepo(record.baseRepo)) {
    throw invalidParams('expected.baseRepo must be a GitHub owner/repo')
  }
  if (!isGithubOwnerRepo(record.headRepo)) {
    throw invalidParams('expected.headRepo must be a GitHub owner/repo')
  }
  if (!isValidRefName(record.headRef)) {
    throw invalidParams('expected.headRef is not a branch name')
  }
  return {
    headBranch: record.headBranch,
    headOid: record.headOid.toLowerCase(),
    baseRepo: record.baseRepo,
    headRepo: record.headRepo,
    headRef: record.headRef,
  }
}

/**
 * Verifies refreshed repository status against the confirmed pull request target.
 * Rejects stale status, in-progress git operations, non-GitHub remotes, unpublished or unsynced
 * branches, and any branch/commit/repository/ref drift without echoing expected values.
 */
export function assertPullRequestTarget(
  status: GitStatus,
  expected: PullRequestExpectedTarget,
): VerifiedPullRequestTarget {
  const target = parsePullRequestExpectedTarget(expected)
  if (status.stale) {
    throw new HostError('conflict', 'Git status is stale. Refresh and try again.')
  }
  if (!status.repo) {
    throw new Error(t('git.notRepository'))
  }
  if (status.operation) {
    throw new HostError('conflict', t('git.operationInProgress'))
  }
  if (
    status.head.detached ||
    status.head.branch === null ||
    status.head.oid === null ||
    !isValidStashOid(status.head.oid)
  ) {
    throw new HostError('conflict', t('git.noBranch'))
  }
  const base = status.remote?.github
  const push = status.push
  if (!base || push?.kind !== 'remote' || !push.github) {
    throw new Error(t('git.notOnGithub'))
  }
  if (push.setUpstream || status.upstream === null) {
    throw new HostError('conflict', t('git.noUpstream'))
  }
  const expectedUpstream = `${push.remote}/${push.branch}`
  if (status.upstream.name !== expectedUpstream) {
    throw new HostError('conflict', 'Upstream does not match the pull request target.')
  }
  if (status.upstream.ahead > 0 && status.upstream.behind > 0) {
    throw new HostError('conflict', t('git.diverged', { upstream: status.upstream.name }))
  }
  if (status.upstream.behind > 0) {
    throw new HostError('conflict', t('git.pullFirst', { upstream: status.upstream.name }))
  }
  if (status.upstream.ahead > 0) {
    throw new HostError('conflict', 'The branch has unpushed commits. Push before creating a PR.')
  }

  const actualBaseRepo = `${base.owner}/${base.repo}`
  const actualHeadRepo = `${push.github.owner}/${push.github.repo}`
  if (
    status.head.branch !== target.headBranch ||
    status.head.oid.toLowerCase() !== target.headOid ||
    actualBaseRepo.toLowerCase() !== target.baseRepo.toLowerCase() ||
    actualHeadRepo.toLowerCase() !== target.headRepo.toLowerCase() ||
    push.branch !== target.headRef
  ) {
    throw new HostError('conflict', 'Pull request target changed. Refresh and try again.')
  }

  const resolvedTarget = pullRequestTargetOf(status)
  if (!resolvedTarget) {
    throw new Error(t('git.notOnGithub'))
  }

  return {
    base,
    to: { ...push, github: push.github },
    target: resolvedTarget,
  }
}
