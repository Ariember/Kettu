import { randomBytes } from 'node:crypto'
import {
  GITHUB_LOGIN,
  GITHUB_PULL_REQUEST_URL,
  MERGE_METHODS,
  defaultBranchPendingWork,
  gitlabFullPath,
  gitlabHostKey,
  gitlabLoginCommand,
  isRepositoryName,
  isSamePullRequestBranch,
  isValidTagName,
  suggestPrBranchName,
  type BranchList,
  type GhTokenVariable,
  type GitHubRepository,
  type GitStatus,
  type GitTools,
  type IssueState,
  type MergeBlocker,
  type MergeFailure,
  type MergeMethod,
  type MergeOptions,
  type PullRequest,
  type PullRequestState,
  type RepositoryReferenceItem,
  type RepositoryReferenceSearchResult,
  type RepositoryReferenceUnavailableReason,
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

const MERGE_METHOD_SET = new Set<string>(MERGE_METHODS)

const MERGE_BLOCKERS = new Set<string>([
  'notOpen',
  'draft',
  'conflicts',
  'checksFailed',
  'checksPending',
  'checksUnknown',
  'changesRequested',
  'reviewRequired',
  'discussions',
  'behind',
  'permission',
  'queued',
  'queue',
  'methods',
  'blocked',
  'unknown',
])

const MERGE_FAILURE_REASONS = new Set<string>([
  'stale',
  'blocked',
  'method',
  'permission',
  'rejected',
  'unconfirmed',
])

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
  currentPrUrl?: string
  currentPrState?: PullRequest['state']
  mergeOptions?: MergeOptions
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
  state.currentPrUrl = undefined
  state.currentPrState = undefined
  state.mergeOptions = undefined
}

export function isSafeMergeMethod(value: unknown): value is MergeMethod {
  return typeof value === 'string' && MERGE_METHOD_SET.has(value)
}

export function invalidTokenVariableFor(
  tools: GitTools,
  status: GitStatus,
): GhTokenVariable | null {
  if (!status.remote?.github) return null
  const variable = tools.gh.invalidTokenVariable
  return variable === 'GH_TOKEN' || variable === 'GITHUB_TOKEN' ? variable : null
}

export function sanitizeMergeOptions(raw: MergeOptions, expectedUrl: string): MergeOptions | null {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return null
  if (typeof raw.base !== 'string' || !raw.base || redact(raw.base) !== raw.base) return null
  const headOid = typeof raw.headOid === 'string' && OID_RE.test(raw.headOid) ? raw.headOid : null
  const rawMethods = Array.isArray(raw.methods) ? raw.methods : []
  const methods: MergeMethod[] = []
  for (const m of rawMethods) {
    if (isSafeMergeMethod(m) && !methods.includes(m)) methods.push(m)
  }
  const defaultMethod =
    isSafeMergeMethod(raw.defaultMethod) && methods.includes(raw.defaultMethod)
      ? raw.defaultMethod
      : (methods[0] ?? null)
  const blocker =
    typeof raw.blocker === 'string' && MERGE_BLOCKERS.has(raw.blocker)
      ? (raw.blocker as MergeBlocker)
      : null
  return {
    url: expectedUrl,
    headOid,
    base: raw.base,
    methods,
    defaultMethod,
    blocker,
  }
}

export function parseMergeFailure(error: unknown): {
  reason: MergeFailure['reason']
  blocker: MergeBlocker | null
} | null {
  if (typeof error !== 'object' || error === null || !('data' in error)) return null
  const data = (error as { data?: unknown }).data
  if (typeof data !== 'object' || data === null || Array.isArray(data)) return null
  const rec = data as Record<string, unknown>
  if (typeof rec.reason !== 'string' || !MERGE_FAILURE_REASONS.has(rec.reason)) return null
  const blocker =
    typeof rec.blocker === 'string' && MERGE_BLOCKERS.has(rec.blocker)
      ? (rec.blocker as MergeBlocker)
      : null
  return {
    reason: rec.reason as MergeFailure['reason'],
    blocker,
  }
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
    const fullPath = gitlab ? gitlabFullPath(gitlab) : ''
    if (!gitlab || !GITLAB_ORIGIN_RE.test(gitlab.webOrigin) || !GITLAB_PATH_RE.test(fullPath)) {
      return null
    }
    const url = `${gitlab.webOrigin}/${fullPath}/-/merge_requests/${pr.number}`
    if (/[@?#\s]/.test(url) || redact(url) !== url) return null
    return url
  }
  if (!SAFE_SLUG_RE.test(pr.owner) || !SAFE_SLUG_RE.test(pr.repo)) return null
  const url = `https://github.com/${pr.owner}/${pr.repo}/pull/${pr.number}`
  if (!GITHUB_PULL_REQUEST_URL.test(url) || redact(url) !== url) return null
  return url
}

export function canonicalRepoWebUrl(status: GitStatus): string | null {
  if (status.remote?.github) {
    const slug = safeGithubSlug(status.remote.github)
    if (!slug) return null
    const url = `https://github.com/${slug}`
    return redact(url) === url ? url : null
  }
  const gitlab = status.remote?.gitlab
  const fullPath = gitlab ? gitlabFullPath(gitlab) : ''
  if (gitlab && GITLAB_ORIGIN_RE.test(gitlab.webOrigin) && GITLAB_PATH_RE.test(fullPath)) {
    const url = `${gitlab.webOrigin}/${fullPath}`
    if (!/[@?#\s]/.test(url) && redact(url) === url) return url
  }
  return null
}

export function canonicalCheckRunUrl(
  raw: string | null | undefined,
  status: GitStatus,
): string | null {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > 2048) return null
  const parsed = URL.parse(raw)
  if (
    !parsed ||
    parsed.protocol !== 'https:' ||
    parsed.username ||
    parsed.password ||
    parsed.search ||
    parsed.hash
  ) {
    return null
  }
  const repoUrl = canonicalRepoWebUrl(status)
  if (!repoUrl) return null
  const href = `${parsed.origin}${parsed.pathname}`
  if (!href.startsWith(`${repoUrl}/`)) return null
  return redact(href) === href ? href : null
}

export function pullRequestForPane(pr: PullRequest, status: GitStatus) {
  const provider = pr.provider === 'gitlab' ? ('gitlab' as const) : ('github' as const)
  const done = pr.state === 'merged' || pr.state === 'closed'
  const headOid = typeof pr.headOid === 'string' && OID_RE.test(pr.headOid) ? pr.headOid : null
  return {
    kind: 'pr' as const,
    provider,
    number: pr.number,
    title: redact(pr.title),
    state: pr.state,
    head: redact(pr.head),
    base: redact(pr.base),
    headOid,
    author: pr.author ? redact(pr.author.login) : null,
    authorBot: Boolean(pr.author?.bot),
    review: done ? null : (pr.review ?? null),
    mergeable: pr.mergeable,
    additions: pr.additions,
    deletions: pr.deletions,
    changedFiles: pr.changedFiles,
    canonicalUrl: canonicalPrUrl(pr, status),
    createdAt: typeof pr.createdAt === 'number' ? pr.createdAt : 0,
    updatedAt: typeof pr.updatedAt === 'number' ? pr.updatedAt : 0,
    mergedAt: typeof pr.mergedAt === 'number' ? pr.mergedAt : null,
    closedAt: typeof pr.closedAt === 'number' ? pr.closedAt : null,
    checks: done
      ? { state: 'none' as const, unknown: false, passed: 0, failed: 0, pending: 0, runs: [] }
      : {
          state: pr.checks.state,
          unknown: Boolean(pr.checks.unknown),
          passed: pr.checks.passed,
          failed: pr.checks.failed,
          pending: pr.checks.pending,
          runs: pr.checks.runs.slice(0, MAX_PR_RUNS).map((run) => ({
            name: redact(run.name),
            outcome: run.outcome,
            startedAt: typeof run.startedAt === 'number' ? run.startedAt : null,
            completedAt: typeof run.completedAt === 'number' ? run.completedAt : null,
            canonicalUrl: canonicalCheckRunUrl(run.url, status),
          })),
        },
  }
}

function safeGithubSlug(github: { owner: string; repo: string } | null | undefined): string | null {
  const safe = sanitizeGitHubRepo(github)
  return safe ? `${safe.owner}/${safe.repo}` : null
}

export function sanitizeGitHubRepo(
  github: { owner?: unknown; repo?: unknown } | null | undefined,
): GitHubRepository | null {
  if (!github || typeof github.owner !== 'string' || typeof github.repo !== 'string') return null
  if (!GITHUB_LOGIN.test(github.owner) || !isRepositoryName(github.repo)) return null
  if (redact(github.owner) !== github.owner || redact(github.repo) !== github.repo) return null
  return { owner: github.owner, repo: github.repo }
}

const VALID_ISSUE_STATES = new Set<string>(['open', 'completed', 'not_planned'])
const VALID_PR_STATES = new Set<string>(['open', 'draft', 'merged', 'closed'])
const VALID_REF_UNAVAILABLE = new Set<RepositoryReferenceUnavailableReason>([
  'gh-missing',
  'gh-signed-out',
  'timeout',
  'failed',
])

function isIssueState(value: unknown): value is IssueState {
  return typeof value === 'string' && VALID_ISSUE_STATES.has(value)
}

function isPullRequestState(value: unknown): value is PullRequestState {
  return typeof value === 'string' && VALID_PR_STATES.has(value)
}

export function sanitizeReferenceItem(raw: unknown): RepositoryReferenceItem | null {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return null
  const rec = raw as Record<string, unknown>
  const kind = rec.kind === 'issue' || rec.kind === 'pull' ? rec.kind : null
  if (!kind) return null
  const repo = sanitizeGitHubRepo({ owner: rec.owner, repo: rec.repo })
  if (!repo) return null
  const number = rec.number
  if (typeof number !== 'number' || !Number.isSafeInteger(number) || number < 1) return null
  const title = typeof rec.title === 'string' ? redact(rec.title).slice(0, 300) : ''
  const updatedAt =
    typeof rec.updatedAt === 'number' && Number.isFinite(rec.updatedAt) ? rec.updatedAt : 0
  const segment = kind === 'pull' ? 'pull' : 'issues'
  const url = `https://github.com/${repo.owner}/${repo.repo}/${segment}/${number}`
  if (redact(url) !== url) return null
  if (kind === 'issue') {
    if (!isIssueState(rec.state)) return null
    return {
      kind: 'issue',
      owner: repo.owner,
      repo: repo.repo,
      number,
      title,
      url,
      state: rec.state,
      updatedAt,
    }
  }
  if (!isPullRequestState(rec.state)) return null
  return {
    kind: 'pull',
    owner: repo.owner,
    repo: repo.repo,
    number,
    title,
    url,
    state: rec.state,
    updatedAt,
  }
}

export function sanitizeReferenceSearchResult(
  raw: RepositoryReferenceSearchResult | unknown,
): RepositoryReferenceSearchResult {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    return { kind: 'unavailable', reason: 'failed' }
  }
  const rec = raw as Record<string, unknown>
  if (rec.kind === 'unavailable') {
    const reason =
      typeof rec.reason === 'string' &&
      VALID_REF_UNAVAILABLE.has(rec.reason as RepositoryReferenceUnavailableReason)
        ? (rec.reason as RepositoryReferenceUnavailableReason)
        : 'failed'
    return { kind: 'unavailable', reason }
  }
  if (rec.kind === 'ok' && Array.isArray(rec.items)) {
    const items: RepositoryReferenceItem[] = []
    for (const entry of rec.items.slice(0, 60)) {
      const safe = sanitizeReferenceItem(entry)
      if (safe) items.push(safe)
    }
    return { kind: 'ok', items }
  }
  return { kind: 'unavailable', reason: 'failed' }
}

export interface WireSessionPullRequest {
  url: string
  owner: string
  repo: string
  number: number
  state: PullRequestState | null
  failing: boolean
}

const MAX_SESSION_PRS = 32

function parseGithubPullUrl(url: unknown): { owner: string; repo: string; number: number } | null {
  if (typeof url !== 'string' || !GITHUB_PULL_REQUEST_URL.test(url) || redact(url) !== url) {
    return null
  }
  const match = /^https:\/\/github\.com\/([^/]+)\/([^/]+)\/pull\/(\d+)$/.exec(url)
  if (!match) return null
  const repo = sanitizeGitHubRepo({ owner: match[1], repo: match[2] })
  const number = Number(match[3])
  if (!repo || !Number.isSafeInteger(number) || number < 1) return null
  return { owner: repo.owner, repo: repo.repo, number }
}

/**
 * Projects a SessionSummary's `prs` (or legacy single `pr`) into canonical, secret-free
 * GitHub PR badge records for the GPUI sidebar, mirroring upstream `session-prs.ts`.
 */
export function sanitizeSessionPullRequests(summary: {
  prs?: readonly unknown[]
  pr?: unknown
}): WireSessionPullRequest[] | undefined {
  const out: WireSessionPullRequest[] = []
  const seen = new Set<string>()
  const push = (
    owner: unknown,
    repo: unknown,
    number: unknown,
    state: unknown,
    failing: boolean,
  ): void => {
    if (out.length >= MAX_SESSION_PRS) return
    const safeRepo = sanitizeGitHubRepo({ owner, repo })
    if (!safeRepo || typeof number !== 'number' || !Number.isSafeInteger(number) || number < 1) {
      return
    }
    const url = `https://github.com/${safeRepo.owner}/${safeRepo.repo}/pull/${number}`
    if (seen.has(url) || redact(url) !== url) return
    seen.add(url)
    out.push({
      url,
      owner: safeRepo.owner,
      repo: safeRepo.repo,
      number,
      state: isPullRequestState(state) ? state : null,
      failing,
    })
  }

  if (Array.isArray(summary.prs)) {
    for (const raw of summary.prs) {
      if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) continue
      const rec = raw as Record<string, unknown>
      const fromUrl = parseGithubPullUrl(rec.url)
      const owner = typeof rec.owner === 'string' ? rec.owner : fromUrl?.owner
      const repo = typeof rec.repo === 'string' ? rec.repo : fromUrl?.repo
      const number = typeof rec.number === 'number' ? rec.number : fromUrl?.number
      push(owner, repo, number, rec.state, rec.failing === true)
    }
    return out.length > 0 ? out : undefined
  }

  if (typeof summary.pr === 'object' && summary.pr !== null && !Array.isArray(summary.pr)) {
    const rec = summary.pr as Record<string, unknown>
    const parsed = parseGithubPullUrl(rec.url)
    if (parsed && (rec.number === undefined || rec.number === parsed.number)) {
      push(parsed.owner, parsed.repo, parsed.number, rec.state, false)
    }
  }
  return out.length > 0 ? out : undefined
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

export function needsPushBeforeCreatePr(status: GitStatus): boolean {
  if (!status.push || status.push.kind !== 'remote' || !status.push.github) return false
  if (status.push.setUpstream || !status.upstream) return true
  return status.upstream.ahead > 0 && status.upstream.behind === 0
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
  if (status.upstream && status.upstream.behind > 0) {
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
  const remoteWebUrl = canonicalRepoWebUrl(status)
  const defaultBranch = status.defaultBranch ? redact(status.defaultBranch) : null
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
      committableCount: 0,
      aheadCount: 0,
      pushesFirst: false,
      defaultBranch,
      isDefaultBranch: false,
      canGuideDefault: false,
      suggestedBranch: null,
      remoteWebUrl,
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
  const pending = defaultBranchPendingWork(status)
  const pushesFirst = canCreate && needsPushBeforeCreatePr(status)
  const isDefaultBranch =
    status.defaultBranch !== null &&
    status.head.branch !== null &&
    status.head.branch === status.defaultBranch
  const canGuideDefault =
    isDefaultBranch &&
    !status.stale &&
    !pending.hasConflicts &&
    !pending.hasOperation &&
    (pending.committableCount > 0 || pending.aheadCount > 0)
  const suggestedBranch = canGuideDefault
    ? redact(
        suggestPrBranchName(
          status,
          branchList.branches.map((branch) => branch.name),
        ),
      )
    : null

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
    committableCount: pending.committableCount,
    aheadCount: pending.aheadCount,
    pushesFirst,
    defaultBranch,
    isDefaultBranch,
    canGuideDefault,
    suggestedBranch,
    remoteWebUrl,
  }
}

export interface ValidatedCreatePr {
  confirmToken: string | null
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
    (confirmed !== undefined && confirmed !== true) ||
    (confirmToken !== undefined &&
      confirmToken !== null &&
      (typeof confirmToken !== 'string' || confirmToken.length < 16)) ||
    typeof title !== 'string' ||
    typeof body !== 'string' ||
    typeof base !== 'string' ||
    typeof draft !== 'boolean'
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
    redact(base) !== base
  ) {
    throw new PreviewError('invalid_request')
  }

  let expectedObj: Record<string, unknown> | null = null
  if (expected !== undefined && expected !== null) {
    if (typeof expected !== 'object' || Array.isArray(expected)) {
      throw new PreviewError('invalid_request')
    }
    const exp = expected as Record<string, unknown>
    const expectedKeys = ['headBranch', 'headOid', 'baseRepo', 'headRepo', 'headRef']
    if (
      Object.keys(exp).length !== expectedKeys.length ||
      !expectedKeys.every((k) => typeof exp[k] === 'string' && (exp[k] as string).length > 0) ||
      !OID_RE.test(exp.headOid as string)
    ) {
      throw new PreviewError('invalid_request')
    }
    expectedObj = exp
  }

  if (!prState.createAllowed || !prState.target || !prState.bases.has(base)) {
    throw new PreviewError('operation_restricted')
  }

  if (typeof confirmToken === 'string') {
    if (
      !prState.confirmToken ||
      prState.confirmToken !== confirmToken ||
      usedTokens.has(confirmToken)
    ) {
      throw new PreviewError('operation_restricted')
    }
  }

  const target = prState.target
  if (
    expectedObj &&
    (expectedObj.headBranch !== target.headBranch ||
      expectedObj.headOid !== target.headOid ||
      expectedObj.baseRepo !== target.baseRepo ||
      expectedObj.headRepo !== target.headRepo ||
      expectedObj.headRef !== target.headRef)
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
    confirmToken: typeof confirmToken === 'string' ? confirmToken : null,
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
