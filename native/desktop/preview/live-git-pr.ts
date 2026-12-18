import { randomBytes } from 'node:crypto'
import {
  GITHUB_PULL_REQUEST_URL,
  gitlabHostKey,
  gitlabLoginCommand,
  isSamePullRequestBranch,
  isValidTagName,
  type BranchList,
  type GitStatus,
  type GitTools,
  type PullRequest,
} from '@shared/git'
import { redactLogText as redact } from '@shared/log/process-log'
import { PreviewError } from './protocol'

export const MAX_PR_TITLE_CHARS = 256
export const MAX_PR_BODY_CHARS = 65_536
const MAX_PR_RUNS = 20
const MAX_BASE_CHOICES = 100
const MAX_USED_PR_TOKENS = 500
const OID_RE = /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i
const SAFE_SLUG_RE = /^[\w.-]+$/
const GITLAB_ORIGIN_RE = /^https?:\/\/[a-z0-9.-]+(?::\d{1,5})?$/i
const GITLAB_PATH_RE = /^[a-z0-9._-]+(?:\/[a-z0-9._-]+)+$/i

export type ToolState = 'ready' | 'notInstalled' | 'signedOut'

export type PrBlockReason =
  | 'gitlabReadOnly'
  | 'stale'
  | 'operationInProgress'
  | 'detached'
  | 'notPublished'
  | 'notPushed'
  | 'outOfSync'

export interface PullRequestExpected {
  headBranch: string
  headOid: string
  baseRepo: string
  headRepo: string
  headRef: string
}

export interface PrViewState {
  bases: Set<string>
  target?: PullRequestExpected
  createAllowed: boolean
  confirmToken?: string
}

export function createPrViewState(): PrViewState {
  return {
    bases: new Set(),
    createAllowed: false,
  }
}

export function clearPrViewState(state: PrViewState): void {
  state.bases.clear()
  state.target = undefined
  state.createAllowed = false
  state.confirmToken = undefined
}

export function issuePrConfirmToken(): string {
  return randomBytes(16).toString('hex')
}

export function recordUsedPrToken(used: Set<string>, token: string): void {
  if (used.size >= MAX_USED_PR_TOKENS) {
    const oldest = used.values().next().value
    if (oldest !== undefined) used.delete(oldest)
  }
  used.add(token)
}

export function resolveToolState(tools: GitTools, status: GitStatus): ToolState {
  if (status.remote?.github) {
    if (tools.gh.state === 'ready') return 'ready'
    if (tools.gh.state === 'not-installed') return 'notInstalled'
    return 'signedOut'
  }
  if (status.remote?.gitlab) {
    const glab = tools.glab
    if (!glab || glab.state === 'not-installed') return 'notInstalled'
    const hostKey = gitlabHostKey(status.remote.gitlab)
    const hostState = glab.hosts?.[hostKey]?.state ?? glab.state
    return hostState === 'ready' ? 'ready' : 'signedOut'
  }
  return 'notInstalled'
}

export function loginCommandFor(status: GitStatus): string {
  if (status.remote?.github) return 'gh auth login'
  if (status.remote?.gitlab) {
    const cmd = gitlabLoginCommand(status.remote.gitlab)
    return redact(cmd) === cmd ? cmd : 'glab auth login'
  }
  return 'gh auth login'
}

export function canonicalPrUrl(pr: PullRequest, status: GitStatus): string | null {
  if (!Number.isInteger(pr.number) || pr.number <= 0) return null
  if (pr.provider === 'gitlab') {
    const gitlab = status.remote?.gitlab
    if (
      !gitlab ||
      !GITLAB_ORIGIN_RE.test(gitlab.webOrigin) ||
      !GITLAB_PATH_RE.test(gitlab.projectPath)
    ) {
      return null
    }
    const url = `${gitlab.webOrigin}/${gitlab.projectPath}/-/merge_requests/${pr.number}`
    if (/[@?#\s]/.test(url) || redact(url) !== url) return null
    return url
  }
  if (!SAFE_SLUG_RE.test(pr.owner) || !SAFE_SLUG_RE.test(pr.repo)) return null
  const url = `https://github.com/${pr.owner}/${pr.repo}/pull/${pr.number}`
  if (!GITHUB_PULL_REQUEST_URL.test(url) || redact(url) !== url) return null
  return url
}

export function pullRequestForPane(pr: PullRequest, status: GitStatus) {
  const provider = pr.provider === 'gitlab' ? ('gitlab' as const) : ('github' as const)
  const done = pr.state === 'merged' || pr.state === 'closed'
  return {
    kind: 'pr' as const,
    provider,
    number: pr.number,
    title: redact(pr.title),
    state: pr.state,
    head: redact(pr.head),
    base: redact(pr.base),
    author: pr.author ? redact(pr.author.login) : null,
    review: done ? null : (pr.review ?? null),
    mergeable: pr.mergeable,
    additions: pr.additions,
    deletions: pr.deletions,
    changedFiles: pr.changedFiles,
    canonicalUrl: canonicalPrUrl(pr, status),
    checks: done
      ? { state: 'none' as const, passed: 0, failed: 0, pending: 0, runs: [] }
      : {
          state: pr.checks.state,
          passed: pr.checks.passed,
          failed: pr.checks.failed,
          pending: pr.checks.pending,
          runs: pr.checks.runs.slice(0, MAX_PR_RUNS).map((run) => ({
            name: redact(run.name),
            outcome: run.outcome,
          })),
        },
  }
}

function safeGithubSlug(github: { owner: string; repo: string } | null | undefined): string | null {
  if (!github) return null
  if (!SAFE_SLUG_RE.test(github.owner) || !SAFE_SLUG_RE.test(github.repo)) return null
  const slug = `${github.owner}/${github.repo}`
  return redact(slug) === slug ? slug : null
}

export function collectBaseChoices(status: GitStatus, branchList: BranchList): string[] {
  const seen = new Set<string>()
  const choices: string[] = []
  const add = (candidate: string | null | undefined) => {
    if (!candidate || seen.has(candidate) || choices.length >= MAX_BASE_CHOICES) return
    if (!isValidTagName(candidate) || redact(candidate) !== candidate) return
    seen.add(candidate)
    choices.push(candidate)
  }
  add(status.defaultBranch)
  for (const branch of branchList.branches) {
    add(branch.name)
  }
  const remotePrefix = status.remote?.name ? `${status.remote.name}/` : null
  if (remotePrefix) {
    for (const remoteBranch of branchList.remoteBranches) {
      if (remoteBranch.name.startsWith(remotePrefix)) {
        add(remoteBranch.name.slice(remotePrefix.length))
      }
    }
  }
  return choices
}

export function expectedFromStatus(status: GitStatus): PullRequestExpected | null {
  const baseRepo = safeGithubSlug(status.remote?.github)
  const headBranch = status.head.branch
  const headOid = status.head.oid
  const push = status.push
  if (
    !baseRepo ||
    status.head.detached ||
    !headBranch ||
    !headOid ||
    !OID_RE.test(headOid) ||
    !push ||
    push.kind !== 'remote'
  ) {
    return null
  }
  const headRepo = safeGithubSlug(push.github)
  const headRef = push.branch
  if (
    !headRepo ||
    !headRef ||
    !isValidTagName(headBranch) ||
    !isValidTagName(headRef) ||
    redact(headBranch) !== headBranch ||
    redact(headRef) !== headRef
  ) {
    return null
  }
  return {
    headBranch,
    headOid,
    baseRepo,
    headRepo,
    headRef,
  }
}

export function createBlockReason(status: GitStatus): PrBlockReason | null {
  if (!status.remote?.github) return 'gitlabReadOnly'
  if (status.stale) return 'stale'
  if (status.operation || status.changes.conflicted > 0) return 'operationInProgress'
  if (
    status.head.detached ||
    status.head.branch === null ||
    status.head.oid === null ||
    !OID_RE.test(status.head.oid)
  ) {
    return 'detached'
  }
  if (!status.push || status.push.kind !== 'remote' || !status.push.github) {
    return 'notPublished'
  }
  if (status.push.setUpstream || !status.upstream) {
    return 'notPushed'
  }
  if (status.upstream.ahead > 0 || status.upstream.behind > 0) {
    return 'outOfSync'
  }
  return null
}

export function buildPrNoneView(
  status: GitStatus,
  branchList: BranchList | null,
  prState: PrViewState,
) {
  clearPrViewState(prState)
  const provider = status.remote?.github ? ('github' as const) : ('gitlab' as const)
  if (provider === 'gitlab' || !branchList) {
    return {
      kind: 'none' as const,
      provider,
      canCreate: false,
      blockReason: 'gitlabReadOnly' as const,
      defaultBase: null,
      baseChoices: [] as string[],
      target: null,
      confirmToken: null,
      uncommittedCount: 0,
    }
  }

  const baseChoices = collectBaseChoices(status, branchList)
  for (const base of baseChoices) prState.bases.add(base)
  const blockReason = createBlockReason(status)
  const target = expectedFromStatus(status)
  const headRef = target?.headRef ?? status.head.branch ?? ''
  const preferredBase =
    baseChoices.find((b) => !isSamePullRequestBranch(status, b, headRef)) ?? baseChoices[0] ?? null
  const canCreate = blockReason === null && target !== null && baseChoices.length > 0
  const confirmToken = canCreate ? issuePrConfirmToken() : null
  prState.target = target ?? undefined
  prState.createAllowed = canCreate
  prState.confirmToken = confirmToken ?? undefined

  const uncommittedCount =
    (status.changes.staged ?? 0) + (status.changes.unstaged ?? 0) + (status.changes.untracked ?? 0)

  return {
    kind: 'none' as const,
    provider,
    canCreate,
    blockReason,
    defaultBase: preferredBase,
    baseChoices,
    target,
    confirmToken,
    uncommittedCount,
  }
}

export interface ValidatedCreatePr {
  confirmToken: string
  title: string
  body: string
  base: string
  draft: boolean
  expected: PullRequestExpected
}

export function validateCreatePrRequest(
  req: Record<string, unknown>,
  status: GitStatus,
  prState: PrViewState,
  usedTokens: Set<string>,
): ValidatedCreatePr {
  const { confirmed, confirmToken, title, body, base, draft, expected } = req
  if (
    confirmed !== true ||
    typeof confirmToken !== 'string' ||
    confirmToken.length < 16 ||
    typeof title !== 'string' ||
    typeof body !== 'string' ||
    typeof base !== 'string' ||
    typeof draft !== 'boolean' ||
    typeof expected !== 'object' ||
    expected === null ||
    Array.isArray(expected)
  ) {
    throw new PreviewError('invalid_request')
  }

  const exp = expected as Record<string, unknown>
  const expectedKeys = ['headBranch', 'headOid', 'baseRepo', 'headRepo', 'headRef']
  if (
    Object.keys(exp).length !== expectedKeys.length ||
    !expectedKeys.every((k) => typeof exp[k] === 'string' && (exp[k] as string).length > 0)
  ) {
    throw new PreviewError('invalid_request')
  }

  const trimmedTitle = title.trim()
  if (
    trimmedTitle.length === 0 ||
    trimmedTitle.length > MAX_PR_TITLE_CHARS ||
    /[\0\r\n\ud800-\udfff]/u.test(title) ||
    redact(title) !== title ||
    body.length > MAX_PR_BODY_CHARS ||
    /[\0\ud800-\udfff]/u.test(body) ||
    redact(body) !== body ||
    !isValidTagName(base) ||
    redact(base) !== base ||
    !OID_RE.test(exp.headOid as string)
  ) {
    throw new PreviewError('invalid_request')
  }

  if (
    !prState.createAllowed ||
    !prState.target ||
    !prState.confirmToken ||
    prState.confirmToken !== confirmToken ||
    usedTokens.has(confirmToken) ||
    !prState.bases.has(base)
  ) {
    throw new PreviewError('operation_restricted')
  }

  const target = prState.target
  if (
    exp.headBranch !== target.headBranch ||
    exp.headOid !== target.headOid ||
    exp.baseRepo !== target.baseRepo ||
    exp.headRepo !== target.headRepo ||
    exp.headRef !== target.headRef
  ) {
    throw new PreviewError('operation_restricted')
  }

  if (
    isSamePullRequestBranch(status, base, target.headRef) ||
    (target.baseRepo === target.headRepo && target.headRef === base)
  ) {
    throw new PreviewError('operation_restricted')
  }

  return {
    confirmToken,
    title: trimmedTitle,
    body,
    base,
    draft,
    expected: { ...target },
  }
}

export function verifyFreshCreatePrStatus(
  fresh: GitStatus,
  expected: PullRequestExpected,
  base: string,
): boolean {
  if (createBlockReason(fresh) !== null) return false
  const freshTarget = expectedFromStatus(fresh)
  if (!freshTarget) return false
  if (
    freshTarget.headBranch !== expected.headBranch ||
    freshTarget.headOid !== expected.headOid ||
    freshTarget.baseRepo !== expected.baseRepo ||
    freshTarget.headRepo !== expected.headRepo ||
    freshTarget.headRef !== expected.headRef
  ) {
    return false
  }
  if (
    isSamePullRequestBranch(fresh, base, freshTarget.headRef) ||
    (freshTarget.baseRepo === freshTarget.headRepo && freshTarget.headRef === base)
  ) {
    return false
  }
  return true
}

export function isValidCreatedPullRequest(value: unknown): value is PullRequest {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const pr = value as Record<string, unknown>
  return (
    typeof pr.number === 'number' &&
    Number.isInteger(pr.number) &&
    pr.number > 0 &&
    typeof pr.title === 'string' &&
    typeof pr.head === 'string' &&
    typeof pr.base === 'string' &&
    typeof pr.owner === 'string' &&
    typeof pr.repo === 'string' &&
    typeof pr.checks === 'object' &&
    pr.checks !== null
  )
}
