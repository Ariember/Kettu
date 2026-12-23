// Live worktrees service for GPUI --live mode. Connects real `worktrees.inspect`,
// on-demand redacted `worktrees.setupLog`, direct `worktrees.retrySetup` /
// `worktrees.skipSetup`, confirmed `worktrees.remove`, and `worktrees.addRepository`
// for the current row's bound session worktree.
import { randomBytes } from 'node:crypto'
import path from 'node:path'
import { platform } from 'node:process'
import type { HostEvent, SessionSummary } from '@shared/agent-host'
import {
  isWorktreeUnreadable,
  type SessionWorktree,
  type WorktreeInspection,
  type WorktreeRepositoryInspection,
  type WorktreeState,
} from '@shared/git'
import { redactLogText } from '@shared/log/process-log'
import type { Platform } from '@shared/platform'
import { PortRequestError } from '@shared/port-rpc'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import { sameProjectPath } from './live-projects'
import type { ServiceContext } from './live-services'
import { parseU32, PreviewError, toSafeErrorCode } from './protocol'

const MAX_BRANCH_CHARS = 240
const MAX_PATH_DISPLAY_CHARS = 320
const MAX_FAILURE_MESSAGE_CHARS = 2_000
const MAX_FAILURE_MESSAGE_LINES = 24
const MAX_SETUP_LOG_CHARS = 16_000
const MAX_SETUP_LOG_LINES = 300
const MAX_SETUP_LOG_OFFSET = 100_000_000
const MAX_REPOSITORIES = 24
const MAX_OTHER_TITLES = 20
const MAX_KEPT_REASONS = 12
const OID_RE = /^[0-9a-f]{7,64}$/i
const REPO_HANDLE_RE = /^[0-9a-f]{32}$/

const WORKTREE_STATES = new Set<WorktreeState>([
  'creating',
  'setup',
  'setup-failed',
  'ready',
  'missing',
  'removed',
  'gone',
])

const INSPECT_KEYS = new Set(['action'])
const SETUP_LOG_KEYS = new Set(['action', 'version', 'from'])
const SETUP_ACTION_KEYS = new Set(['action', 'version', 'confirmed'])
const REMOVE_KEYS = new Set(['action', 'version', 'branch', 'stopOthers'])
const ADD_REPO_KEYS = new Set(['action', 'version', 'repoHandle', 'repositoryPath', 'base'])

// Strip ANSI CSI/OSC sequences and non-layout control characters before display.
// eslint-disable-next-line no-control-regex
const ANSI_OSC_RE = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g
// eslint-disable-next-line no-control-regex
const ANSI_CSI_RE = /\x1b\[[0-9;?]*[ -/]*[@-~]/g
// eslint-disable-next-line no-control-regex
const CONTROL_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g

// Defense-in-depth patterns beyond redactLogText for shell setup command output and git errors.
const PEM_KEY_RE =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g
const AUTH_HEADER_RE = /\b(authorization\s*[:=]\s*(?:basic|bearer|token)\s+)[^\s'",;\r\n]+/gi
const GIT_EXTRAHEADER_RE =
  /\b(http\.extraheader\s*=\s*(?:authorization\s*:\s*(?:basic|bearer|token)\s+)?)[^\r\n]+/gi
const EXTRA_TOKEN_RE =
  /\b(?:npm_[A-Za-z0-9]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{12,}|xox[baprs]-[A-Za-z0-9-]{16,}|AIza[0-9A-Za-z_-]{30,}|AKIA[0-9A-Z]{16})\b/g
const ENV_SECRET_RE =
  /(^|[\s;])((?:export\s+)?[A-Z0-9_]*(?:TOKEN|SECRET|PASSWORD|PASSWD|API_KEY|ACCESS_KEY|PRIVATE_KEY|AUTH|COOKIE|DATABASE_URL|DSN|CREDENTIAL)[A-Z0-9_]*=)("[^"\n]*"|'[^'\n]*'|[^\s"'`;]+)/gi
const FLAG_SECRET_RE =
  /(--(?:token|password|passwd|secret|api-key|auth|header)(?:=|\s+))("[^"\n]*"|'[^'\n]*'|[^\s"'`]+)/gi
const QUERY_SECRET_RE =
  /([?&](?:token|access_token|api_key|apikey|key|secret|password|sig|signature|x-amz-signature|x-amz-security-token)=)([^&#\s"']+)/gi
const COOKIE_HEADER_RE = /(\b(?:set-)?cookie\s*:\s*)([^\r\n]+)/gi
const GENERIC_URL_PASS_RE = /\b([a-z][a-z0-9+.-]*:\/\/)([^\s/"'<>]+)(@[^\s/"'<>]+)/gi

export type WorktreeRemovalChoice = 'branch' | 'worktree' | 'atStake'

type ParsedRequest =
  | { action: 'inspect' }
  | { action: 'setupLog'; version: number; from?: number }
  | { action: 'retrySetup'; version: number }
  | { action: 'skipSetup'; version: number }
  | { action: 'remove'; version: number; branch: 'keep' | 'delete'; stopOthers: boolean }
  | {
      action: 'addRepository'
      version: number
      repoHandle?: string
      repositoryPath?: string
      base?: string
    }

interface AddableRepoTarget {
  handle: string
  path: string
  name: string
  location: string | null
}

interface BoundView {
  id: number
  sessionId: string
  projectPath: string
  version: number
  branch: string
  path: string
  base: string
  state: WorktreeState
  exists: boolean
  others: string[]
  rawInspection: WorktreeInspection
  addableRepos: Map<string, AddableRepoTarget>
}

export interface WireWorktreeFailure {
  stage: 'copy' | 'setup'
  exitCode: number | null
  message: string
  truncated: boolean
}

export interface WireWorktreeRepo {
  name: string
  exists: boolean
  branchExists: boolean
  head: string | null
  uncommitted: number
  unpushed: number
  merged: boolean
}

export interface WireAddableWorktreeRepo {
  handle: string
  name: string
  location: string | null
}

export interface WireWorktreeSnapshot {
  branch: string
  base: string
  baseOid: string | null
  pathDisplay: string
  state: WorktreeState
  exists: boolean
  branchExists: boolean
  head: string | null
  uncommitted: number
  unpushed: number
  merged: boolean
  unsavedHead: boolean
  unlisted: boolean
  otherSessions: number
  otherSessionTitles: string[]
  canRetrySetup: boolean
  canSkipSetup: boolean
  canViewSetupLog: boolean
  canRemove: boolean
  removalChoice: WorktreeRemovalChoice
  failure: WireWorktreeFailure | null
  repositories: WireWorktreeRepo[]
  repositoriesOmitted: number
  addableRepositories: WireAddableWorktreeRepo[]
  keptCount: number
}

export type WireInspectResponse =
  { kind: 'none' } | { kind: 'worktree'; version: number; worktree: WireWorktreeSnapshot }

export type WireRemoveResponse =
  | {
      kind: 'removed'
      branch: string
      state: WorktreeState
      deletedBranch: boolean
      keptReasons: string[]
    }
  | {
      kind: 'gitRefused'
      message: string
      truncated: boolean
    }

export interface WireSetupLogResponse {
  version: number
  log: string
  start: number
  end: number
  reset: boolean
  truncated: boolean
}

function assertKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseVersion(value: unknown): number {
  const version = parseU32(value)
  if (version === undefined || version === 0) throw new PreviewError('invalid_request')
  return version
}

function parseOptionalBranchName(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_BRANCH_CHARS ||
    // eslint-disable-next-line no-control-regex
    /[\x00-\x1f\x7f]/.test(trimmed)
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseRequest(data: unknown): ParsedRequest {
  if (!data || typeof data !== 'object' || Array.isArray(data)) {
    throw new PreviewError('invalid_request')
  }
  const raw = data as Record<string, unknown>
  switch (raw.action) {
    case 'inspect':
      assertKeys(raw, INSPECT_KEYS)
      return { action: 'inspect' }
    case 'setupLog': {
      assertKeys(raw, SETUP_LOG_KEYS)
      const version = parseVersion(raw.version)
      if (raw.from === undefined) return { action: 'setupLog', version }
      const from = parseU32(raw.from)
      if (from === undefined || from > MAX_SETUP_LOG_OFFSET) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'setupLog', version, from }
    }
    case 'retrySetup':
    case 'skipSetup': {
      assertKeys(raw, SETUP_ACTION_KEYS)
      const version = parseVersion(raw.version)
      if (raw.confirmed !== undefined && typeof raw.confirmed !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (raw.confirmed === false) throw new PreviewError('invalid_request')
      return { action: raw.action, version }
    }
    case 'remove': {
      assertKeys(raw, REMOVE_KEYS)
      const version = parseVersion(raw.version)
      if (raw.branch !== 'keep' && raw.branch !== 'delete') {
        throw new PreviewError('invalid_request')
      }
      if (raw.stopOthers !== undefined && typeof raw.stopOthers !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remove',
        version,
        branch: raw.branch,
        stopOthers: raw.stopOthers === true,
      }
    }
    case 'addRepository': {
      assertKeys(raw, ADD_REPO_KEYS)
      const version = parseVersion(raw.version)
      const hasHandle = raw.repoHandle !== undefined
      const hasPath = raw.repositoryPath !== undefined
      if (hasHandle === hasPath) throw new PreviewError('invalid_request')
      let repoHandle: string | undefined
      let repositoryPath: string | undefined
      if (hasHandle) {
        if (typeof raw.repoHandle !== 'string' || !REPO_HANDLE_RE.test(raw.repoHandle)) {
          throw new PreviewError('invalid_request')
        }
        repoHandle = raw.repoHandle
      } else {
        if (
          typeof raw.repositoryPath !== 'string' ||
          raw.repositoryPath.trim().length === 0 ||
          raw.repositoryPath.length > 4096 ||
          // eslint-disable-next-line no-control-regex
          /[\x00-\x1f\x7f]/.test(raw.repositoryPath)
        ) {
          throw new PreviewError('invalid_request')
        }
        repositoryPath = raw.repositoryPath.trim()
      }
      const base = parseOptionalBranchName(raw.base)
      return {
        action: 'addRepository',
        version,
        ...(repoHandle !== undefined ? { repoHandle } : {}),
        ...(repositoryPath !== undefined ? { repositoryPath } : {}),
        ...(base !== undefined ? { base } : {}),
      }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function safeNonNegativeInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) return 0
  return value
}

function safeOid(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return OID_RE.test(trimmed) ? trimmed : null
}

function safeState(value: unknown): WorktreeState {
  if (typeof value === 'string' && WORKTREE_STATES.has(value as WorktreeState)) {
    return value as WorktreeState
  }
  throw new PreviewError('request_failed')
}

function hostErrorCode(error: unknown): string | null {
  if (error instanceof PortRequestError) return error.code
  if (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    'code' in error &&
    typeof (error as { code?: unknown }).code === 'string'
  ) {
    return (error as { code: string }).code
  }
  return null
}

function isGitHostError(error: unknown): error is Error {
  return error instanceof Error && hostErrorCode(error) === 'git_error'
}

function mapHostError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  const code = hostErrorCode(error)
  if (code === 'conflict') return new PreviewError('conflict')
  if (code === 'restricted') return new PreviewError('operation_restricted')
  if (code === 'not_found') return new PreviewError('not_found')
  if (code === 'busy') return new PreviewError('session_busy')
  if (code === 'invalid_params') return new PreviewError('invalid_request')
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function sliceCharsSafe(text: string, maxChars: number, keepTail: boolean): string {
  if (text.length <= maxChars) return text
  if (keepTail) {
    let start = text.length - maxChars
    const code = text.charCodeAt(start)
    if (code >= 0xdc00 && code <= 0xdfff && start + 1 < text.length) start += 1
    return text.slice(start)
  }
  let end = maxChars
  const code = text.charCodeAt(end - 1)
  if (code >= 0xd800 && code <= 0xdbff && end > 0) end -= 1
  return text.slice(0, end)
}

export function sanitizeWorktreeText(
  raw: string,
  maxChars: number,
  maxLines: number,
  keepTail: boolean,
): { text: string; truncated: boolean } {
  const normalized = raw
    .replace(/\r\n?/g, '\n')
    .replace(ANSI_OSC_RE, '')
    .replace(ANSI_CSI_RE, '')
    .replace(CONTROL_RE, '')
  let clean = redactLogText(normalized)
  clean = clean
    .replace(PEM_KEY_RE, '<redacted-private-key>')
    .replace(GIT_EXTRAHEADER_RE, '$1<redacted>')
    .replace(AUTH_HEADER_RE, '$1<redacted>')
    .replace(EXTRA_TOKEN_RE, '<redacted>')
    .replace(ENV_SECRET_RE, '$1$2<redacted>')
    .replace(FLAG_SECRET_RE, '$1<redacted>')
    .replace(QUERY_SECRET_RE, '$1<redacted>')
    .replace(COOKIE_HEADER_RE, '$1<redacted>')
    .replace(GENERIC_URL_PASS_RE, '$1<redacted>$3')

  let truncated = false
  const lines = clean.split('\n')
  if (lines.length > maxLines) {
    clean = (keepTail ? lines.slice(-maxLines) : lines.slice(0, maxLines)).join('\n')
    truncated = true
  }
  if (clean.length > maxChars) {
    clean = sliceCharsSafe(clean, maxChars, keepTail)
    truncated = true
  }
  return { text: clean, truncated }
}

function sanitizeLabel(raw: string, maxChars: number): string {
  return sanitizeWorktreeText(raw, maxChars, 1, false).text.replace(/\s+/g, ' ').trim()
}

function displayRepoName(repoPath: string): string {
  const trimmed = repoPath.replace(/[\\/]+$/, '')
  const base = path.win32.basename(trimmed) || path.posix.basename(trimmed) || 'repository'
  return sanitizeLabel(base, 120) || 'repository'
}

function relativeRepoLocation(
  projectPath: string,
  repoPath: string,
  targetPlatform: Platform,
): string | null {
  const api = targetPlatform === 'win32' ? path.win32 : path.posix
  const base = api.resolve(projectPath)
  const target = api.resolve(repoPath)
  const rel = api.relative(base, target)
  if (!rel || rel === '.' || rel.startsWith('..') || api.isAbsolute(rel)) return null
  return sanitizeLabel(rel.replaceAll('\\', '/'), 160) || null
}

function canRemoveWorktreeState(state: WorktreeState): boolean {
  return state === 'ready' || state === 'setup-failed' || state === 'missing'
}

export function computeRemovalChoice(
  inspection: Pick<
    WorktreeInspection,
    'branchExists' | 'uncommitted' | 'unpushed' | 'merged' | 'unsavedHead' | 'unlisted'
  >,
): WorktreeRemovalChoice {
  const clean =
    inspection.uncommitted === 0 &&
    (inspection.unpushed === 0 || inspection.merged) &&
    !inspection.unsavedHead &&
    !inspection.unlisted
  if (!clean) return 'atStake'
  return inspection.merged && inspection.branchExists ? 'branch' : 'worktree'
}

function cloneExpectedInspection(inspection: WorktreeInspection): WorktreeInspection {
  return {
    exists: Boolean(inspection.exists),
    branchExists: Boolean(inspection.branchExists),
    head: safeOid(inspection.head),
    uncommitted: safeNonNegativeInt(inspection.uncommitted),
    unpushed: safeNonNegativeInt(inspection.unpushed),
    merged: Boolean(inspection.merged),
    ...(inspection.unsavedHead ? { unsavedHead: true as const } : {}),
    ...(inspection.unlisted ? { unlisted: true as const } : {}),
    ...(Array.isArray(inspection.repositories)
      ? {
          repositories: inspection.repositories.map((entry) => ({
            ...entry,
          })),
        }
      : {}),
  }
}

function projectFailure(worktree: SessionWorktree): WireWorktreeFailure | null {
  const failure = worktree.failure
  if (!failure) return null
  const stage = failure.stage === 'copy' ? 'copy' : 'setup'
  const exitCode =
    typeof failure.exitCode === 'number' && Number.isSafeInteger(failure.exitCode)
      ? failure.exitCode
      : null
  const { text, truncated } = sanitizeWorktreeText(
    typeof failure.message === 'string' ? failure.message : '',
    MAX_FAILURE_MESSAGE_CHARS,
    MAX_FAILURE_MESSAGE_LINES,
    true,
  )
  return { stage, exitCode, message: text.trimEnd(), truncated }
}

function projectRepositories(list: WorktreeRepositoryInspection[] | undefined): {
  repositories: WireWorktreeRepo[]
  omitted: number
} {
  if (!Array.isArray(list) || list.length === 0) {
    return { repositories: [], omitted: 0 }
  }
  const capped = list.slice(0, MAX_REPOSITORIES)
  const repositories: WireWorktreeRepo[] = capped.map((entry) => ({
    name: displayRepoName(typeof entry.repo === 'string' ? entry.repo : ''),
    exists: Boolean(entry.exists),
    branchExists: Boolean(entry.branchExists),
    head: safeOid(entry.head),
    uncommitted: safeNonNegativeInt(entry.uncommitted),
    unpushed: safeNonNegativeInt(entry.unpushed),
    merged: Boolean(entry.merged),
  }))
  return { repositories, omitted: Math.max(0, list.length - repositories.length) }
}

function sameWorktreeTarget(view: BoundView, worktree: SessionWorktree): boolean {
  return worktree.path === view.path && worktree.branch === view.branch
}

export interface WorktreesServiceOptions {
  /**
   * Optional host/terminal hook invoked before `worktrees.remove` to close live terminals
   * attached to the worktree folder or any session sharing it (matching upstream `removeWorktree`).
   */
  killWorktreeTerminals?: (worktreePath: string, sessionIds: readonly string[]) => Promise<void>
}

export class WorktreesService {
  private readonly views = new Map<number, BoundView>()
  private nextVersion = 1
  private closed = false

  constructor(
    private readonly context: ServiceContext,
    private readonly options?: WorktreesServiceOptions,
  ) {}

  private get hostPlatform(): Platform {
    return this.context.projectDirectory?.hostPlatform ?? platform
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('request_failed')
    if (!Number.isSafeInteger(id) || id < 0) throw new PreviewError('invalid_session_id')
    if (parseU32(token) === undefined || token === 0) throw new PreviewError('invalid_token')
    const req = parseRequest(data)
    switch (req.action) {
      case 'inspect':
        return this.inspect(id)
      case 'setupLog':
        return this.setupLog(id, req.version, req.from)
      case 'retrySetup':
        return this.runSetupAction(id, req.version, 'retrySetup')
      case 'skipSetup':
        return this.runSetupAction(id, req.version, 'skipSetup')
      case 'remove':
        return this.remove(id, req.version, req.branch, req.stopOthers)
      case 'addRepository':
        return this.addRepository(id, req.version, req.repoHandle, req.repositoryPath, req.base)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'session.removed') {
      for (const [rowId, view] of [...this.views.entries()]) {
        if (view.sessionId !== event.sessionId) continue
        this.views.delete(rowId)
        this.context.emit(rowId, { event: 'invalidated' })
      }
      return
    }
    if (event.type === 'session.summary') {
      const summary = event.summary
      for (const [rowId, view] of [...this.views.entries()]) {
        if (view.sessionId !== summary.id) continue
        const wt = summary.worktree
        if (
          summary.archivedAt != null ||
          !wt ||
          isWorktreeUnreadable(wt) ||
          !sameWorktreeTarget(view, wt)
        ) {
          this.views.delete(rowId)
          this.context.emit(rowId, { event: 'invalidated' })
        } else if (wt.state !== view.state) {
          this.views.delete(rowId)
          this.context.emit(rowId, { event: 'changed', state: wt.state })
        }
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.views.clear()
  }

  private resolveActiveSession(id: number): string {
    const sessionId = this.context.session(id)
    const known = this.context.sessionDirectory.get(sessionId)
    if (!known || known.archivedAt != null) throw new PreviewError('session_closed')
    return sessionId
  }

  private requireView(id: number, version: number): BoundView {
    const sessionId = this.resolveActiveSession(id)
    const view = this.views.get(id)
    if (!view || view.sessionId !== sessionId || view.version !== version) {
      throw new PreviewError('conflict')
    }
    const known = this.context.sessionDirectory.get(sessionId)
    const wt = known?.worktree
    if (!wt || wt.path !== view.path || wt.branch !== view.branch) {
      this.views.delete(id)
      throw new PreviewError('conflict')
    }
    return view
  }

  private projectOtherSessionTitles(others: readonly string[]): string[] {
    const titles: string[] = []
    for (const otherId of others) {
      if (titles.length >= MAX_OTHER_TITLES) break
      const known = this.context.sessionDirectory.get(otherId) as { title?: unknown } | undefined
      const rawTitle = typeof known?.title === 'string' ? known.title : ''
      const label = sanitizeLabel(rawTitle, 120)
      titles.push(label && label !== otherId ? label : 'Session')
    }
    return titles
  }

  private resolveAddableRepositories(
    summary: SessionSummary,
    worktree: SessionWorktree,
  ): Map<string, AddableRepoTarget> {
    const map = new Map<string, AddableRepoTarget>()
    if (!Array.isArray(worktree.repositories) || worktree.repositories.length === 0) {
      return map
    }
    const project = this.context.projectDirectory?.get(summary.projectPath)
    if (!project || !Array.isArray(project.repositories)) return map
    const existing = worktree.repositories
    for (const repo of project.repositories) {
      if (map.size >= MAX_REPOSITORIES) break
      if (!repo || !repo.git || repo.missing || typeof repo.path !== 'string' || !repo.path) {
        continue
      }
      if (!isAbsolutePath(repo.path, this.hostPlatform)) continue
      const alreadyInWorktree = existing.some((entry) =>
        sameProjectPath(entry.repo, repo.path, this.hostPlatform),
      )
      if (alreadyInWorktree) continue
      const handle = randomBytes(16).toString('hex')
      const name = sanitizeLabel(repo.name || displayRepoName(repo.path), 120) || 'repository'
      const location = relativeRepoLocation(project.path, repo.path, this.hostPlatform)
      map.set(handle, { handle, path: repo.path, name, location })
    }
    return map
  }

  private projectSnapshot(
    worktree: SessionWorktree,
    inspection: WorktreeInspection & { others: string[] },
    addableRepos: Map<string, AddableRepoTarget>,
  ): WireWorktreeSnapshot {
    const state = safeState(worktree.state)
    const exists = Boolean(inspection.exists)
    const branchExists = Boolean(inspection.branchExists)
    const uncommitted = safeNonNegativeInt(inspection.uncommitted)
    const unpushed = safeNonNegativeInt(inspection.unpushed)
    const merged = Boolean(inspection.merged)
    const unsavedHead = Boolean(inspection.unsavedHead)
    const unlisted = Boolean(inspection.unlisted)
    const { repositories, omitted } = projectRepositories(inspection.repositories)
    const others = Array.isArray(inspection.others)
      ? inspection.others.filter((id): id is string => typeof id === 'string' && id.length > 0)
      : []
    const keptCount = Array.isArray(worktree.kept) ? worktree.kept.length : 0
    return {
      branch: sanitizeLabel(worktree.branch, MAX_BRANCH_CHARS),
      base: sanitizeLabel(worktree.base, MAX_BRANCH_CHARS),
      baseOid: safeOid(worktree.baseOid),
      pathDisplay: sanitizeLabel(worktree.path, MAX_PATH_DISPLAY_CHARS),
      state,
      exists,
      branchExists,
      head: safeOid(inspection.head),
      uncommitted,
      unpushed,
      merged,
      unsavedHead,
      unlisted,
      otherSessions: others.length,
      otherSessionTitles: this.projectOtherSessionTitles(others),
      canRetrySetup: state === 'setup-failed' && exists,
      canSkipSetup: (state === 'setup' || state === 'setup-failed') && exists,
      canViewSetupLog: state === 'setup' || state === 'setup-failed' || state === 'ready',
      canRemove: canRemoveWorktreeState(state),
      removalChoice: computeRemovalChoice({
        branchExists,
        uncommitted,
        unpushed,
        merged,
        ...(unsavedHead ? { unsavedHead: true as const } : {}),
        ...(unlisted ? { unlisted: true as const } : {}),
      }),
      failure: state === 'setup-failed' ? projectFailure(worktree) : null,
      repositories,
      repositoriesOmitted: omitted,
      addableRepositories: [...addableRepos.values()].map(({ handle, name, location }) => ({
        handle,
        name,
        location,
      })),
      keptCount,
    }
  }

  private async fetchAuthoritative(sessionId: string): Promise<
    | { summary: SessionSummary; worktree: null; inspection: null }
    | {
        summary: SessionSummary
        worktree: SessionWorktree
        inspection: WorktreeInspection & { others: string[] }
      }
  > {
    let summaryResult: { summary: SessionSummary | null }
    try {
      summaryResult = await this.context.port.request('sessions.summary', { sessionId })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('request_failed')
    const summary = summaryResult?.summary
    if (!summary || summary.id !== sessionId || summary.archivedAt != null) {
      throw new PreviewError('session_closed')
    }
    const worktree = summary.worktree
    if (!worktree || isWorktreeUnreadable(worktree)) {
      return { summary, worktree: null, inspection: null }
    }
    let inspection: WorktreeInspection & { others: string[] }
    try {
      inspection = await this.context.port.request('worktrees.inspect', {
        sessionId,
      })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('request_failed')
    return { summary, worktree, inspection }
  }

  private async inspect(id: number): Promise<WireInspectResponse> {
    const sessionId = this.resolveActiveSession(id)
    const state = await this.fetchAuthoritative(sessionId)
    // Verify the row still points to the same session after awaiting the host.
    if (this.context.session(id) !== sessionId) throw new PreviewError('conflict')
    if (!state.worktree || !state.inspection) {
      this.views.delete(id)
      return { kind: 'none' }
    }
    const addableRepos = this.resolveAddableRepositories(state.summary, state.worktree)
    const worktree = this.projectSnapshot(state.worktree, state.inspection, addableRepos)
    const others = Array.isArray(state.inspection.others)
      ? state.inspection.others.filter((x): x is string => typeof x === 'string' && x.length > 0)
      : []
    const version = this.nextVersion++
    this.views.set(id, {
      id,
      sessionId,
      projectPath: state.summary.projectPath,
      version,
      branch: state.worktree.branch,
      path: state.worktree.path,
      base: state.worktree.base,
      state: worktree.state,
      exists: worktree.exists,
      others,
      rawInspection: cloneExpectedInspection(state.inspection),
      addableRepos,
    })
    return { kind: 'worktree', version, worktree }
  }

  private async setupLog(
    id: number,
    version: number,
    from: number | undefined,
  ): Promise<WireSetupLogResponse> {
    const view = this.requireView(id, version)
    if (view.state !== 'setup' && view.state !== 'setup-failed' && view.state !== 'ready') {
      throw new PreviewError('conflict')
    }
    let raw: { log: string; start?: number; end?: number }
    try {
      raw = await this.context.port.request('worktrees.setupLog', {
        sessionId: view.sessionId,
        ...(from !== undefined ? { from } : {}),
      })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('request_failed')
    if (this.context.session(id) !== view.sessionId) throw new PreviewError('conflict')

    const text = typeof raw?.log === 'string' ? raw.log : ''
    const start = safeNonNegativeInt(raw?.start)
    const end =
      typeof raw?.end === 'number' && Number.isSafeInteger(raw.end) && raw.end >= start
        ? raw.end
        : start + text.length
    const reset = from === undefined || raw?.start !== from
    const sanitized = sanitizeWorktreeText(text, MAX_SETUP_LOG_CHARS, MAX_SETUP_LOG_LINES, true)
    return {
      version: view.version,
      log: sanitized.text,
      start,
      end,
      reset,
      truncated: sanitized.truncated,
    }
  }

  private async runSetupAction(
    id: number,
    version: number,
    action: 'retrySetup' | 'skipSetup',
  ): Promise<WireInspectResponse> {
    const view = this.requireView(id, version)
    // Authoritative target & state re-check before mutating setup state.
    const before = await this.fetchAuthoritative(view.sessionId)
    if (this.context.session(id) !== view.sessionId) {
      this.views.delete(id)
      throw new PreviewError('conflict')
    }
    if (
      !before.worktree ||
      !before.inspection ||
      !sameWorktreeTarget(view, before.worktree) ||
      !before.inspection.exists
    ) {
      this.views.delete(id)
      throw new PreviewError('conflict')
    }
    const currentState = safeState(before.worktree.state)
    const allowed =
      action === 'retrySetup'
        ? currentState === 'setup-failed'
        : currentState === 'setup' || currentState === 'setup-failed'
    if (!allowed) {
      this.views.delete(id)
      throw new PreviewError('conflict')
    }

    try {
      if (action === 'retrySetup') {
        await this.context.port.request('worktrees.retrySetup', { sessionId: view.sessionId })
      } else {
        await this.context.port.request('worktrees.skipSetup', { sessionId: view.sessionId })
      }
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('request_failed')
    return this.inspect(id)
  }

  private async remove(
    id: number,
    version: number,
    branch: 'keep' | 'delete',
    stopOthers: boolean,
  ): Promise<WireRemoveResponse> {
    const view = this.requireView(id, version)
    if (!canRemoveWorktreeState(view.state)) {
      this.views.delete(id)
      throw new PreviewError('conflict')
    }
    if (view.others.length > 0 && !stopOthers) {
      throw new PreviewError('invalid_request')
    }
    if (this.options?.killWorktreeTerminals) {
      const affectedSessions = [...new Set([view.sessionId, ...view.others])]
      try {
        await this.options.killWorktreeTerminals(view.path, affectedSessions)
      } catch {
        // Best-effort cleanup before worktrees.remove; host still reports busy errors if locked.
      }
      if (this.closed) throw new PreviewError('request_failed')
    }
    const expected = cloneExpectedInspection(view.rawInspection)
    let next: SessionSummary
    try {
      next = await this.context.port.request('worktrees.remove', {
        sessionId: view.sessionId,
        branch,
        expected,
      })
    } catch (error) {
      if (isGitHostError(error)) {
        const sanitized = sanitizeWorktreeText(
          error.message,
          MAX_FAILURE_MESSAGE_CHARS,
          MAX_FAILURE_MESSAGE_LINES,
          true,
        )
        return {
          kind: 'gitRefused',
          message: sanitized.text,
          truncated: sanitized.truncated,
        }
      }
      const mapped = mapHostError(error)
      if (mapped.code === 'conflict') {
        this.views.delete(id)
      }
      throw mapped
    }
    if (this.closed) throw new PreviewError('request_failed')
    this.views.delete(id)
    const nextWt = next?.worktree
    const nextState = nextWt && !isWorktreeUnreadable(nextWt) ? safeState(nextWt.state) : 'removed'
    const keptReasons = Array.isArray(nextWt?.kept)
      ? nextWt.kept
          .slice(0, MAX_KEPT_REASONS)
          .map((item) => sanitizeLabel(typeof item?.reason === 'string' ? item.reason : '', 240))
          .filter((text) => text.length > 0)
      : []
    return {
      kind: 'removed',
      branch: sanitizeLabel(nextWt?.branch ?? view.branch, MAX_BRANCH_CHARS),
      state: nextState,
      deletedBranch: nextState === 'gone',
      keptReasons,
    }
  }

  private async addRepository(
    id: number,
    version: number,
    repoHandle: string | undefined,
    rawRepositoryPath: string | undefined,
    base: string | undefined,
  ): Promise<WireInspectResponse> {
    const view = this.requireView(id, version)
    let targetRepoPath: string
    if (repoHandle !== undefined) {
      const target = view.addableRepos.get(repoHandle)
      if (!target) throw new PreviewError('conflict')
      targetRepoPath = target.path
    } else if (rawRepositoryPath !== undefined) {
      if (!isAbsolutePath(rawRepositoryPath, this.hostPlatform)) {
        throw new PreviewError('invalid_request')
      }
      const project = this.context.projectDirectory?.get(view.projectPath)
      if (project && Array.isArray(project.repositories)) {
        const allowed = project.repositories.find(
          (repo) =>
            repo &&
            repo.git &&
            !repo.missing &&
            typeof repo.path === 'string' &&
            sameProjectPath(repo.path, rawRepositoryPath, this.hostPlatform),
        )
        if (!allowed) throw new PreviewError('operation_restricted')
        targetRepoPath = allowed.path
      } else {
        targetRepoPath = rawRepositoryPath
      }
    } else {
      throw new PreviewError('invalid_request')
    }

    try {
      await this.context.port.request('worktrees.addRepository', {
        sessionId: view.sessionId,
        repositoryPath: targetRepoPath,
        ...(base !== undefined ? { base } : {}),
      })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('request_failed')
    return this.inspect(id)
  }
}
