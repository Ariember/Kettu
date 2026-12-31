import { createHash } from 'node:crypto'
import type { HostEvent, SessionSummary } from '@shared/agent-host'
import { branchProblem, branchTemplateProblem } from '@shared/branch-name'
import type { DiffLineOp } from '@shared/diff-hunks'
import { resolveWorktreeBranchActions } from '@shared/existing-worktree'
import { isTextEncoding, type ShownDiffEncoding, type TextEncoding } from '@shared/text-encoding'
import { nativeTask } from '../../../src/agent-host/native-kernel'
import { Avatars, type AvatarFetch } from '../../../src/host-services/avatars'
import {
  DEFAULT_BRANCH_TEMPLATE,
  GITHUB_LOGIN,
  GIT_GRAPH_DEFAULT_LIMIT,
  GIT_GRAPH_MAX_LIMIT,
  GIT_GRAPH_MAX_SKIP,
  isChangeStatus,
  isRepositoryName,
  isValidStashOid,
  isValidStashRef,
  isValidTagName,
  MAX_PUSH_TAGS,
  MAX_STASH_ENTRIES,
  MAX_STASH_MESSAGE_LENGTH,
  type BranchGraphPage,
  type ChangedFile,
  type ChangeSelection,
  type FileDiff,
  type GitHubRepository,
  type GitRemote,
  type GitStatus,
  type MergeMethod,
  type RepositoryReferenceItem,
  type RepositoryReferenceSearchResult,
  type RepositoryReferenceUnavailableReason,
  type StashEntry,
} from '@shared/git'
import { redactLogText as redact } from '@shared/log/process-log'
import {
  buildPrNoneView,
  canonicalPrUrl,
  canonicalRepoWebUrl,
  clearPrViewState,
  collectBaseChoices,
  createPrViewState,
  invalidTokenVariableFor,
  isSafeMergeMethod,
  isValidCreatedPullRequest,
  loginCommandFor,
  needsPushBeforeCreatePr,
  parseMergeFailure,
  pullRequestForPane,
  recordUsedPrToken,
  resolveToolState,
  sanitizeGitHubRepo,
  sanitizeMergeOptions,
  sanitizeReferenceSearchResult,
  validateCreatePrRequest,
  verifyFreshCreatePrStatus,
  type PrViewState,
} from './live-git-pr'
import {
  createActiveSubRepo,
  createRepoScope,
  hasCleanAbsolutePath,
  isSubrepoStillAuthorized,
  isValidRepoHandle,
  projectRepositoriesForPane,
  repoPathKey,
  resolveRepoAuthorization,
  sameRepoPath,
  subrepoStatusForPane,
  type ActiveSubRepo,
  type RepoHandleEntry,
  type RepoScope,
} from './live-git-repositories'
import type { DesktopRuntime, ServiceContext } from './live-services'
import type { GitRepoResume, GitResume, NativeGitDraft } from './live-sidecar'
import { PreviewError, toSafeErrorCode } from './protocol'
import { workingPath } from './working'

const watcher = 'gpui-git'
const subrepoWatcher = 'gpui-git-subrepo'
const workspaceWatcher = 'gpui-composer'
const MAX_PATHS = 1_000
// Leave room for UTF-8, escaped fields and the commit message in a 2 MiB pipe request.
const LIST_BUDGET = 512 * 1024
const MAX_PREVIEW_LINES = 200
const MAX_PREVIEW_CHARS = 200_000
const MAX_GRAPH_OIDS = 5_000
const MAX_CONFLICT_FILES = 64
const OID_RE = /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i
const HUNK_HEADER_RE = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/
const LOCAL_CHANGES_RE =
  /your local changes to the following files would be overwritten|would be overwritten by (?:merge|checkout|switch)|untracked working tree files would be overwritten|please commit your changes or stash them|cannot switch branch|overwrite untracked|cannot pull with rebase: (?:you have unstaged changes|your index contains uncommitted changes)/i
const SCAN_ID_RE = /^[a-zA-Z0-9._-]{1,80}$/
const MAX_REF_QUERY_CHARS = 120
const MAX_REF_REPOS = 6
const MAX_REF_ITEMS = 50
const REF_RECENT_CACHE_MS = 60_000
const MAX_REF_RECENT_CACHE = 40
const MAX_COMMIT_AVATARS = 500
const COMMIT_AVATAR_KEY_RE = /^[0-9a-f]{16}$/
const MAX_FAILURE_LOG_CHARS = 128 * 1024
const MAX_FAILURE_LOG_LINES = 2_000
const FAILURE_LOG_DEFAULT_LIMIT = 120
const FAILURE_LOG_MAX_LIMIT = 200
const FAILURE_LOG_PAGE_BUDGET = 32 * 1024
// eslint-disable-next-line no-control-regex
const ANSI_OSC_RE = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g
// eslint-disable-next-line no-control-regex
const ANSI_CSI_RE = /\x1b\[[0-?]*[ -/]*[@-~]/g
// eslint-disable-next-line no-control-regex
const CONTROL_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g
const PEM_KEY_RE =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g
const AUTH_URL_RE = /\b([a-z][a-z0-9+.-]*:\/\/)([^\s/"'<>]+)(@[^\s/"'<>]+)/gi
const AUTH_HEADER_RE = /\b(authorization\s*[:=]\s*(?:basic|bearer|token)\s+)[^\s'",;\r\n]+/gi
const GIT_EXTRAHEADER_RE =
  /\b(http\.extraheader\s*=\s*(?:authorization\s*:\s*(?:basic|bearer|token)\s+)?)[^\r\n]+/gi
const COOKIE_HEADER_RE = /\b((?:set-)?cookie|x-api-key|x-auth-token)(\s*[:=]\s*)[^\r\n]+/gi
const ENV_SECRET_RE =
  /\b([A-Z0-9_]*(?:TOKEN|SECRET|PASSWORD|PASSWD|API_KEY|ACCESS_KEY|PRIVATE_KEY|CREDENTIAL|AUTH)[A-Z0-9_]*)(\s*[:=]\s*)(?:"[^"\r\n]*"|'[^'\r\n]*'|[^\s'"`]+)/gi
const FLAG_SECRET_RE =
  /(--(?:token|password|passwd|api-key|secret|access-token|auth-token|private-key)(?:=|\s+))(?:"[^"\r\n]*"|'[^'\r\n]*'|[^\s'"`]+)/gi
const QUERY_SECRET_RE =
  /([?&](?:token|access_token|api_key|apikey|key|secret|password|passwd|sig|signature|auth)=)[^&\s'"`#]+/gi
const EXTRA_TOKEN_RE =
  /\b(?:npm_[A-Za-z0-9]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{12,}|sk-[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]+|AIza[0-9A-Za-z_-]{30,})\b/g
const GITHUB_NOREPLY_DOMAIN = '@users.noreply.github.com'
const GITHUB_NOREPLY_ID_RE = /^([1-9]\d*)\+[^@\s]+@users\.noreply\.github\.com$/
const GITHUB_NOREPLY_USER_RE =
  /^([a-z0-9](?:[a-z0-9-]{0,37}[a-z0-9])?)@users\.noreply\.github\.com$/
const STANDARD_EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/
const CJK_CHAR_RE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u
const LEADING_NON_ALNUM_RE = /^[^\p{L}\p{N}]+/u
const BOT_SUFFIX_RE = /\[bot\]$/i

function sliceTailSafe(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text
  let start = text.length - maxChars
  const code = text.charCodeAt(start)
  if (code >= 0xdc00 && code <= 0xdfff && start + 1 < text.length) start += 1
  return text.slice(start)
}

/**
 * Redacts credentials, tokens, private keys, and authenticated URLs from Git failure output
 * strictly in memory while preserving actionable Git diagnostics.
 */
export function sanitizeGitFailureLog(raw: string): {
  lines: string[]
  truncated: boolean
} {
  if (!raw) return { lines: [], truncated: false }
  const normalized = raw
    .replace(/\r\n?/g, '\n')
    .replace(ANSI_OSC_RE, '')
    .replace(ANSI_CSI_RE, '')
    .replace(CONTROL_RE, '')
  let clean = redact(normalized)
  clean = clean
    .replace(PEM_KEY_RE, '<redacted-private-key>')
    .replace(GIT_EXTRAHEADER_RE, '$1<redacted>')
    .replace(AUTH_HEADER_RE, '$1<redacted>')
    .replace(COOKIE_HEADER_RE, '$1$2<redacted>')
    .replace(AUTH_URL_RE, '$1<redacted>$3')
    .replace(EXTRA_TOKEN_RE, '<redacted>')
    .replace(ENV_SECRET_RE, '$1$2<redacted>')
    .replace(FLAG_SECRET_RE, '$1<redacted>')
    .replace(QUERY_SECRET_RE, '$1<redacted>')
  let truncated = false
  if (clean.length > MAX_FAILURE_LOG_CHARS) {
    clean = sliceTailSafe(clean, MAX_FAILURE_LOG_CHARS)
    truncated = true
  }
  const trimmed = clean.replace(/^\n+|\n+$/g, '')
  if (!trimmed) return { lines: [], truncated }
  let lines = trimmed.split('\n')
  if (lines.length > MAX_FAILURE_LOG_LINES) {
    lines = lines.slice(lines.length - MAX_FAILURE_LOG_LINES)
    truncated = true
  }
  return { lines, truncated }
}

function extractErrorDiagnostic(error: unknown): string {
  const parts: string[] = []
  if (typeof error === 'object' && error !== null) {
    const data = (error as { data?: unknown }).data
    if (typeof data === 'object' && data !== null && !Array.isArray(data)) {
      const log = (data as { log?: unknown }).log
      if (typeof log === 'string' && log.trim()) parts.push(log)
    }
  }
  if (error instanceof Error && error.message.trim()) {
    if (!parts.some((p) => p.includes(error.message))) {
      parts.push(error.message)
    }
  }
  return parts.join('\n')
}

function resolveCommitAuthorAvatarUrl(email: string | null | undefined): string | null {
  const normalized = (email ?? '').trim().toLowerCase()
  if (!normalized) return null
  if (normalized.endsWith(GITHUB_NOREPLY_DOMAIN)) {
    const idMatch = GITHUB_NOREPLY_ID_RE.exec(normalized)
    if (idMatch) return `https://avatars.githubusercontent.com/u/${idMatch[1]}?s=64`
    const userMatch = GITHUB_NOREPLY_USER_RE.exec(normalized)
    if (userMatch) return `https://github.com/${userMatch[1]}.png?size=64`
    return null
  }
  if (STANDARD_EMAIL_RE.test(normalized)) {
    const hash = createHash('sha256').update(normalized).digest('hex')
    return `https://www.gravatar.com/avatar/${hash}?s=64&d=404`
  }
  return null
}

function cleanAuthorSeed(name: string | null | undefined, email?: string | null): string {
  const trimmedName = (name ?? '').trim().replace(BOT_SUFFIX_RE, '').trim()
  if (trimmedName) return trimmedName
  const trimmedEmail = (email ?? '').trim()
  if (!trimmedEmail) return ''
  const at = trimmedEmail.indexOf('@')
  const local = at >= 0 ? trimmedEmail.slice(0, at) : trimmedEmail
  const plusMatch = /^\d+\+(.+)$/.exec(local)
  return (plusMatch ? plusMatch[1]! : local).replace(BOT_SUFFIX_RE, '').trim()
}

function firstAlnumChar(segment: string): string {
  const stripped = segment.replace(LEADING_NON_ALNUM_RE, '')
  return Array.from(stripped)[0] ?? ''
}

function extractAuthorInitials(name: string | null | undefined, email?: string | null): string {
  const seed = cleanAuthorSeed(name, email)
  if (!seed) return '?'
  const spaceParts = seed.split(/\s+/).map(firstAlnumChar).filter(Boolean)
  const leading = spaceParts[0] ?? Array.from(seed)[0] ?? ''
  if (!leading) return '?'
  if (CJK_CHAR_RE.test(leading)) return leading
  if (spaceParts.length >= 2) {
    return (leading + spaceParts[spaceParts.length - 1]!).toUpperCase()
  }
  const delimitedParts = seed
    .split(/[._-]+/)
    .map(firstAlnumChar)
    .filter(Boolean)
  if (delimitedParts.length >= 2 && !CJK_CHAR_RE.test(delimitedParts[0]!)) {
    return (delimitedParts[0]! + delimitedParts[delimitedParts.length - 1]!).toUpperCase()
  }
  return leading.toUpperCase()
}

function fnv1a32(input: string): number {
  let hash = 0x811c9dc5
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i)
    hash = Math.imul(hash, 0x01000193)
  }
  return hash >>> 0
}

function authorPaletteIndex(name: string | null | undefined, email?: string | null): number {
  const key = (email ?? '').trim().toLowerCase() || (name ?? '').trim().toLowerCase()
  if (!key) return 1 // slate
  return fnv1a32(key) % 8
}

const MAX_CACHED_COMMIT_AUTHORS = 512

type CachedCommitAuthor = {
  author: string
  authorInitials: string
  authorPalette: number
  avatarKey: string | null
  avatarUrl: string | null
}

type StatusCommitWithOptionalAuthor = {
  oid: string
  subject: string
  pushed: boolean
  authoredAt?: number
  authorName?: unknown
  author?: unknown
  authorEmail?: unknown
}

function registerCommitAvatarUrl(cache: Map<string, string>, url: string | null): string | null {
  if (!url) return null
  const key = createHash('sha256').update(url).digest('hex').slice(0, 16)
  if (!cache.has(key)) {
    cache.set(key, url)
    while (cache.size > MAX_COMMIT_AVATARS) {
      const oldest = cache.keys().next().value
      if (oldest === undefined) break
      cache.delete(oldest)
    }
  }
  return key
}

function registerCommitAvatar(
  cache: Map<string, string>,
  email: string | null | undefined,
): string | null {
  return registerCommitAvatarUrl(cache, resolveCommitAuthorAvatarUrl(email))
}

function sanitizeDiffEncoding(raw: FileDiff['encoding']): ShownDiffEncoding | undefined {
  if (!raw || typeof raw !== 'object') return undefined
  const pick = (v: unknown): TextEncoding | null => (isTextEncoding(v) ? v : null)
  return {
    before: pick(raw.before),
    after: pick(raw.after),
    chosen: pick(raw.chosen),
  }
}

function requireValid(ok: unknown): asserts ok {
  if (!ok) throw new PreviewError('invalid_request')
}

function fields(data: Record<string, unknown>, ...names: string[]): void {
  const keys = ['project', 'action', ...names]
  requireValid(
    Object.keys(data).length === keys.length && keys.every((k) => Object.hasOwn(data, k)),
  )
}

function fieldsOpt(
  data: Record<string, unknown>,
  required: readonly string[],
  optional: readonly string[],
): void {
  const reqKeys = ['project', 'action', ...required]
  const allowed = new Set([...reqKeys, ...optional])
  for (const k of reqKeys) requireValid(Object.hasOwn(data, k))
  for (const k of Object.keys(data)) requireValid(allowed.has(k))
}

function requireOptionalConfirmed(value: unknown): void {
  requireValid(value === undefined || value === true)
}

// File and revision arguments are capabilities from the last view of this project.
// In particular, the client cannot ask fileDiff to read an arbitrary tracked file.
function validPath(value: unknown): value is string {
  return workingPath(value) && !value.includes('\\') && !value.startsWith(':')
}

function normalizeFsPath(value: string): string {
  const slashes = value.replaceAll('\\', '/')
  if (/^[A-Za-z]:\/+$/.test(slashes)) return `${slashes[0]}:/`
  if (/^\/+$/.test(slashes)) return '/'
  return slashes.replace(/\/+$/, '')
}

function workspacePrefixForPane(repoRoot: string, project: string): string | null {
  const root = normalizeFsPath(repoRoot)
  const dir = normalizeFsPath(project)
  if (!root || !dir) return null
  const isWindows = /^[A-Za-z]:\//.test(root) || /^[A-Za-z]:\//.test(dir)
  const eq = (a: string, b: string) => (isWindows ? a.toLowerCase() === b.toLowerCase() : a === b)
  if (eq(root, dir)) return null
  const base = root.endsWith('/') ? root : `${root}/`
  if (dir.length <= base.length || !eq(dir.slice(0, base.length), base)) return null
  const rel = dir.slice(base.length)
  return validPath(rel) ? rel : null
}

function filesForPane(changes: ChangedFile[]) {
  const files: ChangedFile[] = []
  let budget = LIST_BUDGET
  for (const { path, oldPath, status, insertions, deletions } of changes) {
    if (!validPath(path) || (oldPath !== null && !validPath(oldPath))) continue
    budget -= path.length + (oldPath?.length ?? 0) + 100
    if (budget < 0) break
    files.push({ path, oldPath, status, insertions, deletions })
  }
  return { files, omitted: changes.length - files.length }
}

interface RepoViewState {
  status: GitStatus
  files: ChangedFile[]
  branches: Set<string>
  remotes: Set<string>
  graphOids: Set<string>
  stashes: Map<string, string>
  pushTags: Set<string>
  commitAvatarUrls: Map<string, string>
  pr: PrViewState
  revision?: { oid: string; files: ChangedFile[] }
}

interface View extends RepoViewState {
  id: number
  project: string
  version: number
}

type RepoTarget =
  | { kind: 'root'; view: View }
  | { kind: 'subrepo'; scope: RepoScope; entry: RepoHandleEntry; active: ActiveSubRepo }

function targetState(target: RepoTarget): RepoViewState {
  return target.kind === 'root' ? target.view : target.active
}

function targetPath(target: RepoTarget): string {
  return target.kind === 'root' ? target.view.project : target.active.root
}

function targetWatcher(target: RepoTarget): string {
  return target.kind === 'root' ? watcher : subrepoWatcher
}

function canWrite(status: GitStatus): boolean {
  return !!status.repo && !status.stale && !status.operation && status.changes.conflicted === 0
}

function hasStashableChanges(status: GitStatus, includeUntracked: boolean): boolean {
  const tracked = (status.changes.staged ?? 0) + (status.changes.unstaged ?? 0)
  const untracked = status.changes.untracked ?? 0
  return tracked > 0 || (includeUntracked && untracked > 0)
}

function fetchTarget(status: GitStatus): string | null {
  if (status.remote && typeof status.remote.name === 'string' && status.remote.name) {
    return status.remote.name
  }
  if (status.push?.kind === 'remote' && status.push.remote) {
    return status.push.remote
  }
  if (status.upstream?.name) {
    const slash = status.upstream.name.indexOf('/')
    if (slash > 0) return status.upstream.name.slice(0, slash)
  }
  return null
}

function remoteForPane(status: GitStatus) {
  const remote = status.remote
  if (!remote || typeof remote.name !== 'string' || !remote.name) return null
  const provider: 'github' | 'gitlab' | null = remote.github
    ? 'github'
    : remote.gitlab
      ? 'gitlab'
      : null
  const webUrl = canonicalRepoWebUrl(status)
  const github = sanitizeGitHubRepo(remote.github)
  return {
    name: redact(remote.name),
    provider,
    ...(webUrl ? { webUrl } : {}),
    ...(github ? { github } : {}),
  }
}

function safeRemoteLabel(remote: GitRemote): string {
  if (remote.github) return redact(`github.com/${remote.github.owner}/${remote.github.repo}`)
  if (remote.gitlab) return redact(`${remote.gitlab.host}/${remote.gitlab.projectPath}`)
  if (typeof remote.url === 'string' && remote.url) {
    const parsed = URL.parse(remote.url)
    if (parsed && parsed.hostname) {
      return redact(`${parsed.hostname}${parsed.pathname}`.replace(/\/+$/, ''))
    }
  }
  return redact(remote.name)
}

function pushForPane(status: GitStatus) {
  const push = status.push
  if (!push) return null
  switch (push.kind) {
    case 'remote': {
      const remote = redact(push.remote)
      const branch = redact(push.branch)
      const allowed =
        remote === push.remote && branch === push.branch && remote.length > 0 && branch.length > 0
      return {
        kind: 'remote' as const,
        remote,
        branch,
        setUpstream: Boolean(push.setUpstream),
        allowed,
      }
    }
    case 'otherName':
      return { kind: 'otherName' as const, upstream: redact(push.upstream) }
    case 'noRemote':
    case 'unknownRemote':
    case 'localUpstream':
      return { kind: push.kind }
  }
}

function graphForPane(
  page: BranchGraphPage,
  graphOids: Set<string>,
  commitAvatarUrls: Map<string, string>,
) {
  const commits = []
  let budget = LIST_BUDGET
  for (const commit of page.commits) {
    if (!OID_RE.test(commit.oid)) continue
    const subject = redact(commit.subject)
    const author = redact(commit.authorName)
    const authorInitials = extractAuthorInitials(author, commit.authorEmail)
    const authorPalette = authorPaletteIndex(author, commit.authorEmail)
    const avatarKey = registerCommitAvatar(commitAvatarUrls, commit.authorEmail)
    const refs = []
    for (const ref of commit.refs.slice(0, 8)) {
      if (
        ref.kind !== 'head' &&
        ref.kind !== 'local' &&
        ref.kind !== 'remote' &&
        ref.kind !== 'tag'
      ) {
        continue
      }
      refs.push({
        name: redact(ref.name),
        kind: ref.kind,
        current: Boolean(ref.current),
        ...(ref.coveredByLocal ? { coveredByLocal: true } : {}),
      })
    }
    const parents = commit.parents.filter((oid) => OID_RE.test(oid))
    const coAuthors = Array.isArray(commit.coAuthors)
      ? commit.coAuthors.slice(0, 8).map((co) => ({
          name: redact(co.name),
          email: redact(co.email),
        }))
      : []
    budget -= subject.length + author.length + parents.length * 44 + refs.length * 48 + 160
    if (budget < 0) break
    if (graphOids.size < MAX_GRAPH_OIDS) graphOids.add(commit.oid)
    commits.push({
      oid: commit.oid,
      shortOid: commit.shortOid || commit.oid.slice(0, 7),
      parents,
      subject,
      author,
      authorInitials,
      authorPalette,
      avatarKey,
      ...(coAuthors.length > 0 ? { coAuthors } : {}),
      ...(typeof commit.insertions === 'number' ? { insertions: commit.insertions } : {}),
      ...(typeof commit.deletions === 'number' ? { deletions: commit.deletions } : {}),
      ...(commit.onRemote === false ? { localOnly: true } : {}),
      authoredAt: typeof commit.authoredAt === 'number' ? commit.authoredAt : 0,
      refs,
    })
  }
  return {
    commits,
    headOid: page.headOid,
    currentBranch: page.currentBranch === null ? null : redact(page.currentBranch),
    detached: Boolean(page.detached),
    hasMore: Boolean(page.hasMore),
    nextSkip: page.nextSkip,
    omitted: page.commits.length - commits.length,
  }
}

function stashesForPane(entries: StashEntry[], allowed: Map<string, string>) {
  allowed.clear()
  const list = []
  let budget = LIST_BUDGET
  const capped = entries.slice(0, MAX_STASH_ENTRIES)
  for (const entry of capped) {
    if (!isValidStashRef(entry.ref) || !isValidStashOid(entry.oid)) continue
    const message = redact(entry.message)
    const branch = entry.branch === null ? null : redact(entry.branch)
    budget -= message.length + (branch?.length ?? 0) + 128
    if (budget < 0) break
    allowed.set(entry.ref, entry.oid)
    list.push({
      index: entry.index,
      ref: entry.ref,
      oid: entry.oid,
      branch,
      message,
      createdAt: typeof entry.createdAt === 'number' ? entry.createdAt : 0,
    })
  }
  return { entries: list, omitted: entries.length - list.length }
}

function uncommittedCount(status: GitStatus): number {
  const c = status.changes
  return (c.staged ?? 0) + (c.unstaged ?? 0) + (c.untracked ?? 0) + (c.conflicted ?? 0)
}

function switchFailureKind(error: unknown): 'busy' | 'localChanges' | 'exists' | 'failed' {
  if (error instanceof PreviewError && error.code === 'session_busy') return 'busy'
  const message = error instanceof Error ? error.message : ''
  if (/already running|another git/i.test(message)) return 'busy'
  if (LOCAL_CHANGES_RE.test(message)) return 'localChanges'
  if (/already exists/i.test(message)) return 'exists'
  return 'failed'
}

function parseConflictFiles(log: string): string[] {
  const files: string[] = []
  const seen = new Set<string>()
  let collecting = false
  for (const rawLine of log.split('\n')) {
    const trimmed = rawLine.trim()
    if (/would be overwritten by (?:merge|checkout|switch):/i.test(trimmed)) {
      collecting = true
      continue
    }
    if (!collecting) continue
    if (
      trimmed === '' ||
      /^(?:please\b|aborting\b|error:|fatal:|hint:)/i.test(trimmed) ||
      !/^\s+/.test(rawLine)
    ) {
      collecting = false
      continue
    }
    const clean = redact(trimmed)
    if (validPath(clean) && !seen.has(clean)) {
      seen.add(clean)
      files.push(clean)
      if (files.length >= MAX_CONFLICT_FILES) break
    }
  }
  return files
}

function validateTags(value: unknown): string[] {
  if (value === undefined || value === null) return []
  requireValid(Array.isArray(value) && value.length <= MAX_PUSH_TAGS)
  const seen = new Set<string>()
  const tags: string[] = []
  for (const item of value) {
    requireValid(
      typeof item === 'string' && isValidTagName(item) && redact(item) === item && !seen.has(item),
    )
    seen.add(item)
    tags.push(item)
  }
  return tags
}

function previewPatch(rawPatch: string) {
  if (rawPatch.length > MAX_PREVIEW_CHARS) return { kind: 'large' as const }
  const safe = redact(rawPatch)
  const masked = safe !== rawPatch
  const rows: [number | null, number | null, string][] = []
  let left = 0
  let right = 0
  let inHunk = false
  let remaining = 64 * 1024
  let truncated = false

  for (const rawLine of safe.split(/\r?\n/)) {
    const hunk = HUNK_HEADER_RE.exec(rawLine)
    if (hunk) {
      left = Number(hunk[1])
      right = Number(hunk[2])
      inHunk = true
      continue
    }
    if (!inHunk) continue
    if (rawLine.startsWith('\\ No newline at end of file')) {
      if (rows.length < MAX_PREVIEW_LINES) rows.push([null, null, ''])
      else {
        truncated = true
        break
      }
      continue
    }
    const prefix = rawLine[0]
    if (prefix !== '+' && prefix !== '-' && prefix !== ' ') continue
    const text = rawLine.slice(1)
    if (text.length > 8192) return { kind: 'large' as const }
    remaining -= text.length
    if (rows.length >= MAX_PREVIEW_LINES || remaining < 0) {
      truncated = true
      break
    }
    if (prefix === '+') {
      rows.push([null, right++, text])
    } else if (prefix === '-') {
      rows.push([left++, null, text])
    } else {
      rows.push([left++, right++, text])
    }
  }

  if (rows.length === 0) return { kind: 'large' as const }
  return { kind: 'text' as const, rows, truncated, masked }
}

// Diff before crossing the pipe. Mask whole sides first, including multi-line keys,
// so that neither raw file contents nor fragments of a redacted key reach GPUI.
async function preview(diff: FileDiff, file: ChangedFile) {
  const encoding = sanitizeDiffEncoding(diff.encoding)
  const withEncoding = <T extends Record<string, unknown>>(payload: T) =>
    encoding ? { ...payload, encoding } : payload
  if (diff.binary) return withEncoding({ kind: 'binary' })
  if (diff.tooLarge) {
    if (typeof diff.patch === 'string' && diff.patch.length > 0) {
      return withEncoding(previewPatch(diff.patch))
    }
    return withEncoding({ kind: 'large' })
  }
  const { oldText, newText } = diff
  if (oldText === newText && file.status === 'renamed') return withEncoding({ kind: 'renamed' })
  if (oldText === null && newText === '') return withEncoding({ kind: 'emptyAdded' })
  if (oldText === '' && newText === null) return withEncoding({ kind: 'emptyDeleted' })
  if (oldText === newText) return withEncoding({ kind: 'same' })
  if ((oldText?.length ?? 0) + (newText?.length ?? 0) > MAX_PREVIEW_CHARS) {
    return withEncoding({ kind: 'large' })
  }

  const before = redact(oldText ?? '')
  const after = redact(newText ?? '')
  const masked = before !== (oldText ?? '') || after !== (newText ?? '')
  if (before === after) return withEncoding({ kind: 'masked' })
  const lines = (s: string) => (s ? s.split(/(?<=\n)/) : [])
  const old = lines(before)
  const next = lines(after)
  // New and deleted files need no edit-distance search.
  const ops =
    !old.length || !next.length
      ? (old.length ? old : next).slice(0, MAX_PREVIEW_LINES + 1).map((line) => ({
          type: old.length ? ('delete' as const) : ('insert' as const),
          line,
        }))
      : await nativeTask<DiffLineOp[] | null>('diff.lines', { oldLines: old, newLines: next })
  if (!ops) return withEncoding({ kind: 'large' })

  const rows: [number | null, number | null, string][] = []
  let left = 0
  let right = 0
  let lastChange = -4
  let remaining = 64 * 1024
  let truncated = false
  for (let i = 0; i < ops.length; ++i) {
    const op = ops[i]!
    const a = op.type === 'insert' ? null : ++left
    const b = op.type === 'delete' ? null : ++right
    if (op.type !== 'equal') lastChange = i
    else if (i - lastChange > 3 && !ops.slice(i + 1, i + 4).some((next) => next.type !== 'equal'))
      continue
    if (op.line.length > 8192) return withEncoding({ kind: 'large' })
    remaining -= op.line.length
    if (rows.length >= MAX_PREVIEW_LINES || remaining < 0) {
      truncated = true
      break
    }
    rows.push([a, b, op.line.replace(/\r?\n$/, '')])
    if (!op.line.endsWith('\n') && op.type !== 'equal') {
      if (rows.length < MAX_PREVIEW_LINES) rows.push([null, null, ''])
      else truncated = true
    }
  }
  return withEncoding({ kind: 'text', rows, truncated, masked })
}

export class GitService {
  private view?: View
  private repoScope?: RepoScope
  private watching?: string
  private subrepoWatching?: string
  private workspaceWatching?: { id: number; project: string }
  private usedPrTokens = new Set<string>()
  private commitAuthors = new Map<string, CachedCommitAuthor>()
  private recentReferences = new Map<
    string,
    { at: number; result: RepositoryReferenceSearchResult }
  >()
  private failureLog?: {
    id: number
    project: string
    handle: string | null
    operation: string
    lines: string[]
    truncated: boolean
  }
  private readonly avatars: Avatars
  private readonly writer?: DesktopRuntime['gitWriter']
  private readonly openPrOnWake = new WeakMap<RepoViewState, NonNullable<GitRepoResume['openPr']>>()
  private pendingDraft?: { state: RepoViewState; draft: NativeGitDraft }
  private writing = false
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    options?: { avatarFetch?: AvatarFetch; writer?: DesktopRuntime['gitWriter'] },
  ) {
    this.writer = options?.writer
    const fetchImpl: AvatarFetch =
      options?.avatarFetch ??
      ((url, init) => fetch(url, { ...init, credentials: 'omit', redirect: 'manual' }))
    this.avatars = new Avatars(fetchImpl)
  }

  private rememberCommitAuthor(
    oid: string,
    rawAuthor: unknown,
    rawEmail: unknown,
    commitAvatarUrls: Map<string, string>,
  ): {
    author: string
    authorInitials: string
    authorPalette: number
    avatarKey: string | null
  } {
    const author = typeof rawAuthor === 'string' ? redact(rawAuthor) : ''
    const email = typeof rawEmail === 'string' ? rawEmail : null
    const authorInitials = extractAuthorInitials(author, email)
    const authorPalette = authorPaletteIndex(author, email)
    const avatarUrl = resolveCommitAuthorAvatarUrl(email)
    const avatarKey = registerCommitAvatarUrl(commitAvatarUrls, avatarUrl)
    if (OID_RE.test(oid) && (author || avatarKey)) {
      this.commitAuthors.delete(oid)
      this.commitAuthors.set(oid, {
        author,
        authorInitials,
        authorPalette,
        avatarKey,
        avatarUrl,
      })
      while (this.commitAuthors.size > MAX_CACHED_COMMIT_AUTHORS) {
        const oldest = this.commitAuthors.keys().next().value
        if (oldest === undefined) break
        this.commitAuthors.delete(oldest)
      }
    }
    return { author, authorInitials, authorPalette, avatarKey }
  }

  private statusCommitForPane(
    commit: StatusCommitWithOptionalAuthor,
    commitAvatarUrls: Map<string, string>,
  ) {
    const base = {
      subject: redact(commit.subject),
      oid: commit.oid,
      pushed: Boolean(commit.pushed),
      ...(typeof commit.authoredAt === 'number' ? { authoredAt: commit.authoredAt } : {}),
    }
    const rawAuthor =
      typeof commit.authorName === 'string'
        ? commit.authorName
        : typeof commit.author === 'string'
          ? commit.author
          : null
    const rawEmail = typeof commit.authorEmail === 'string' ? commit.authorEmail : null
    if (rawAuthor !== null || rawEmail !== null) {
      const meta = this.rememberCommitAuthor(commit.oid, rawAuthor, rawEmail, commitAvatarUrls)
      return {
        ...base,
        ...(meta.author ? { author: meta.author } : {}),
        authorInitials: meta.authorInitials,
        authorPalette: meta.authorPalette,
        avatarKey: meta.avatarKey,
      }
    }
    const cached = this.commitAuthors.get(commit.oid)
    if (cached) {
      const avatarKey = registerCommitAvatarUrl(commitAvatarUrls, cached.avatarUrl)
      return {
        ...base,
        ...(cached.author ? { author: cached.author } : {}),
        authorInitials: cached.authorInitials,
        authorPalette: cached.authorPalette,
        avatarKey,
      }
    }
    return base
  }

  private resolveAuthorizedProject(id: number, rawProject: unknown): string {
    try {
      return this.ctx.workspace(id, rawProject)
    } catch {
      return this.ctx.project(rawProject)
    }
  }

  private resolveTarget(id: number, project: string, req: Record<string, unknown>): RepoTarget {
    const handle = req.handle
    if (handle === undefined || handle === null) {
      const view = this.view
      requireValid(
        view && view.id === id && view.project === project && view.version === req.version,
      )
      return { kind: 'root', view }
    }
    requireValid(isValidRepoHandle(handle))
    const scope = this.repoScope
    requireValid(
      scope && scope.id === id && scope.workspace === project && scope.version === req.version,
    )
    const entry = scope.handles.get(handle)
    const active = scope.activeSubrepo
    requireValid(entry && active && active.handle === handle)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    return { kind: 'subrepo', scope, entry, active }
  }

  private assertRegisteredProjectScope(scope: RepoScope): void {
    let registered: string
    try {
      registered = this.ctx.project(scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (!sameRepoPath(registered, scope.workspace)) {
      throw new PreviewError('operation_restricted')
    }
  }

  sleepGit(): GitResume | undefined {
    const scope = this.repoScope
    if (!scope && !this.workspaceWatching) return
    return {
      workspace: this.workspaceWatching,
      view: scope && { id: scope.id, project: scope.workspace, version: scope.version },
    }
  }

  // Restore capabilities only from a new host read. Never use the incoming
  // file list for a mutation or reuse a version after HEAD or a path changed.
  async restoreGit({ view, workspace, draft }: GitResume): Promise<void> {
    this.pendingDraft = undefined
    if (workspace) {
      const { id, project } = workspace
      try {
        await this.workspaceStatus(id, this.ctx.project(project))
      } catch {
        this.ctx.emit(id, { action: 'workspaceChanged', project })
      }
    }
    if (!view) return
    const { id, project, version } = view
    try {
      const status = await this.status(id, version, this.ctx.workspace(id, project))
      const scope = this.repoScope
      if (!scope || scope.version !== version || scope.id !== id || status.kind !== view.kind)
        throw new PreviewError('operation_restricted')
      if (status.kind === 'repo') {
        const current = this.view
        requireValid(current && current.version === version)
        await this.restoreRepo(view, current, scope)
      } else {
        requireValid(status.kind === 'empty')
      }

      if (view.handles?.length) {
        // Rebuild the allowlist from the project directory before retaining a
        // handle. A stored path alone never makes a repository selectable.
        await this.repositories(scope)
        const handles = new Map(view.handles.map(([handle, root]) => [repoPathKey(root), handle]))
        const rebound = new Map<string, RepoHandleEntry>()
        for (const entry of scope.handles.values()) {
          const handle = handles.get(repoPathKey(entry.root)) ?? entry.handle
          requireValid(isValidRepoHandle(handle) && !rebound.has(handle))
          rebound.set(handle, { ...entry, handle })
        }
        scope.handles = rebound
      }
      if (view.active) {
        const active = view.active
        const entry = scope.handles.get(active.handle)
        requireValid(entry && sameRepoPath(active.root, entry.root))
        await this.subrepoStatus(scope, active.handle)
        const state = scope.activeSubrepo
        requireValid(state && state.handle === active.handle)
        await this.restoreRepo(active, state, scope, active.handle)
      }
      if (this.repoScope !== scope) throw new PreviewError('operation_restricted')
      if (draft && this.writer) {
        const sub = scope.activeSubrepo
        const state = sub && sameRepoPath(sub.root, draft.root) ? sub : this.view
        if (state && sameRepoPath(draft.root, state.status.repo?.root ?? ''))
          this.pendingDraft = { state, draft }
      }
      return
    } catch {
      // The row can disappear while the sidecar is starting.
    }
    this.view = undefined
    this.repoScope = undefined
    this.ctx.emit(id, { action: 'changed', project, version })
  }

  private async restoreRepo(
    seed: GitRepoResume,
    state: RepoViewState,
    scope: RepoScope,
    handle?: string,
  ): Promise<void> {
    const { id, workspace: project, version } = scope
    const { status, files } = state
    requireValid(
      seed.kind === 'repo' &&
        status.head.oid === seed.oid &&
        status.head.branch === seed.branch &&
        (status.operation?.kind ?? null) === seed.operation &&
        Array.isArray(seed.files) &&
        files.length === seed.files.length &&
        seed.files.every(({ path, status, oldPath, insertions, deletions }, index) => {
          const file = files[index]!
          return (
            file.path === path &&
            file.oldPath === oldPath &&
            file.status === status &&
            (insertions === undefined || insertions === file.insertions) &&
            (deletions === undefined || deletions === file.deletions)
          )
        }),
    )
    const target = { project, version, ...(handle ? { handle } : {}) }
    if (seed.branches || seed.remotes) {
      const branches = new Set(seed.branches)
      const remotes = new Set(seed.remotes)
      await this.handle(id, version, { action: 'branches', ...target })
      for (const name of state.branches) if (!branches.has(name)) state.branches.delete(name)
      for (const name of state.remotes) if (!remotes.has(name)) state.remotes.delete(name)
    }
    if (seed.stashes) {
      const stashes = new Map(seed.stashes)
      await this.handle(id, version, { action: 'stashes', ...target })
      for (const [ref, oid] of state.stashes) {
        if (stashes.get(ref) !== oid) state.stashes.delete(ref)
      }
    }
    // Objects are immutable. Re-read the named revision to recover its file
    // capabilities instead of copying paths from the previous service.
    for (const oid of seed.graphOids?.slice(0, MAX_GRAPH_OIDS) ?? [])
      if (OID_RE.test(oid)) state.graphOids.add(oid)
    if (seed.revision)
      await this.handle(id, version, { action: 'details', oid: seed.revision, ...target })
    if (seed.openPr) this.openPrOnWake.set(state, seed.openPr)
    if (seed.createPr && status.repo) {
      const { expected, bases, token } = seed.createPr
      const list = await this.ctx.port.request('git.branches', { projectPath: status.repo.root })
      const fresh = collectBaseChoices(status, list)
      for (const base of bases)
        if (fresh.includes(base) && verifyFreshCreatePrStatus(status, expected, base))
          state.pr.bases.add(base)
      if (state.pr.bases.size && typeof token === 'string' && token.length >= 16) {
        state.pr.createAllowed = true
        state.pr.target = expected
        state.pr.confirmToken = token
      }
    }
  }

  // Waking the agent host should not contact a forge. Recheck a resumed
  // merge dialog against the current pull request on its next use.
  private async restoreOpenPr(target: RepoTarget, merging: boolean): Promise<void> {
    const state = targetState(target)
    const seed = this.openPrOnWake.get(state)
    if (!seed) return
    this.openPrOnWake.delete(state)
    const projectPath = targetPath(target)
    const current = await this.ctx.port.request('git.currentPullRequest', { projectPath })
    if (
      !current ||
      current.state !== 'open' ||
      canonicalPrUrl(current, state.status) !== seed.url ||
      !this.isTargetStillBound(target)
    )
      throw new PreviewError('operation_restricted')
    state.pr.currentPrUrl = seed.url
    state.pr.currentPrState = current.state
    if (merging && seed.merge) {
      const raw = await this.ctx.port.request('git.mergeOptions', { projectPath, url: seed.url })
      const fresh = sanitizeMergeOptions(raw, seed.url)
      if (
        !fresh ||
        fresh.headOid !== seed.merge.headOid ||
        fresh.base !== seed.merge.base ||
        !this.isTargetStillBound(target)
      )
        throw new PreviewError('operation_restricted')
      const shown = new Set(seed.merge.methods)
      state.pr.mergeOptions = {
        ...fresh,
        methods: fresh.methods.filter((method) => shown.has(method)),
      }
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    const pending = this.pendingDraft
    this.pendingDraft = undefined
    try {
      requireValid(!this.closed && Number.isInteger(token) && token > 0 && token <= 0xffff_ffff)
      requireValid(typeof data === 'object' && data !== null && !Array.isArray(data))
      const req = data as Record<string, unknown>
      if (req.action === 'workspace') {
        fields(req)
        return await this.workspaceStatus(id, this.ctx.project(req.project))
      }
      if (req.action === 'workspaceBranches') {
        fieldsOpt(req, [], ['repo'])
        return await this.workspaceBranches(this.ctx.project(req.project), req.repo)
      }
      if (req.action === 'workspaceSwitch') {
        fields(req, 'branch', 'create')
        return await this.workspaceSwitch(this.ctx.project(req.project), req.branch, req.create)
      }
      if (req.action === 'workspaceTemplate') {
        fields(req, 'branchTemplate')
        return await this.workspaceTemplate(this.ctx.project(req.project), req.branchTemplate)
      }
      if (req.action === 'avatarUrl') {
        fields(req, 'login')
        this.resolveAuthorizedProject(id, req.project)
        const login = req.login
        requireValid(typeof login === 'string' && GITHUB_LOGIN.test(login))
        return await this.loadAvatar(login)
      }
      if (req.action === 'searchReferences') {
        fieldsOpt(req, ['query'], ['owner', 'repo', 'version', 'handle'])
        const project = this.resolveAuthorizedProject(id, req.project)
        return await this.searchReferences(id, project, req)
      }
      const project = this.ctx.workspace(id, req.project)
      if (req.action === 'status') {
        fields(req)
        return await this.status(id, token, project)
      }
      if (req.action === 'repositories') {
        fields(req, 'version')
        const scope = this.repoScope
        requireValid(
          scope && scope.id === id && scope.workspace === project && scope.version === req.version,
        )
        return await this.repositories(scope)
      }
      if (req.action === 'rescanRepositories') {
        fields(req, 'version')
        const scope = this.repoScope
        requireValid(
          scope && scope.id === id && scope.workspace === project && scope.version === req.version,
        )
        this.assertRegisteredProjectScope(scope)
        await this.ctx.port.request('projects.rescan', { path: scope.workspace })
        return await this.repositories(scope)
      }
      if (req.action === 'deepScanRepositories') {
        fieldsOpt(req, ['version'], ['scanId'])
        const scope = this.repoScope
        requireValid(
          scope && scope.id === id && scope.workspace === project && scope.version === req.version,
        )
        this.assertRegisteredProjectScope(scope)
        const scanId = req.scanId
        requireValid(
          scanId === undefined || (typeof scanId === 'string' && SCAN_ID_RE.test(scanId)),
        )
        const result = await this.ctx.port.request('projects.deepScan', {
          path: scope.workspace,
          ...(typeof scanId === 'string' ? { scanId } : {}),
        })
        const repositories = result.cancelled ? null : await this.repositories(scope)
        return {
          scannedDirs: result.scannedDirs,
          foundCount: result.foundCount,
          addedCount: result.added.length,
          truncated: Boolean(result.truncated),
          cancelled: Boolean(result.cancelled),
          repositories,
        }
      }
      if (req.action === 'cancelDeepScan') {
        fieldsOpt(req, ['version'], ['scanId'])
        const scope = this.repoScope
        requireValid(
          scope && scope.id === id && scope.workspace === project && scope.version === req.version,
        )
        this.assertRegisteredProjectScope(scope)
        const scanId = req.scanId
        requireValid(
          scanId === undefined || (typeof scanId === 'string' && SCAN_ID_RE.test(scanId)),
        )
        const result = await this.ctx.port.request('projects.cancelDeepScan', {
          path: scope.workspace,
          ...(typeof scanId === 'string' ? { scanId } : {}),
        })
        return { cancelled: Boolean(result.cancelled) }
      }
      if (req.action === 'addRepository') {
        fields(req, 'version', 'repositoryPath')
        const scope = this.repoScope
        requireValid(
          scope && scope.id === id && scope.workspace === project && scope.version === req.version,
        )
        this.assertRegisteredProjectScope(scope)
        const repositoryPath = req.repositoryPath
        requireValid(
          typeof repositoryPath === 'string' &&
            repositoryPath.trim().length > 0 &&
            repositoryPath.length <= 4096 &&
            !repositoryPath.includes('\0'),
        )
        const result = await this.ctx.port.request('projects.addRepository', {
          path: scope.workspace,
          repositoryPath: repositoryPath.trim(),
        })
        const repositories = await this.repositories(scope)
        return {
          alreadyPresent: Boolean(result.alreadyPresent),
          repositories,
        }
      }
      if (req.action === 'subrepoStatus') {
        fields(req, 'version', 'handle')
        const scope = this.repoScope
        requireValid(
          scope &&
            scope.id === id &&
            scope.workspace === project &&
            scope.version === req.version &&
            isValidRepoHandle(req.handle),
        )
        return await this.subrepoStatus(scope, req.handle)
      }
      if (req.action === 'subrepoDetails') {
        fields(req, 'version', 'handle', 'oid')
        const scope = this.repoScope
        requireValid(
          scope &&
            scope.id === id &&
            scope.workspace === project &&
            scope.version === req.version &&
            isValidRepoHandle(req.handle),
        )
        return await this.subrepoDetails(scope, req.handle, req.oid)
      }
      if (req.action === 'subrepoDiff') {
        fields(req, 'version', 'handle', 'path', 'oid')
        const scope = this.repoScope
        requireValid(
          scope &&
            scope.id === id &&
            scope.workspace === project &&
            scope.version === req.version &&
            isValidRepoHandle(req.handle),
        )
        return await this.subrepoDiff(scope, req.handle, req.path, req.oid)
      }

      const target = this.resolveTarget(id, project, req)
      const state = targetState(target)
      const repoPath = targetPath(target)
      const prepared =
        pending?.state === state &&
        pending.draft.token === token &&
        sameRepoPath(pending.draft.root, repoPath)
          ? pending.draft
          : undefined

      switch (req.action) {
        case 'branches': {
          fieldsOpt(req, ['version'], ['handle'])
          const data = await this.ctx.port.request('git.branches', { projectPath: repoPath })
          const worktreeActions = await this.resolveBranchWorktreeActions(data.branches)
          const branches = []
          const remotes = []
          let budget = LIST_BUDGET
          state.branches.clear()
          state.remotes.clear()
          for (const { name, current, worktree, committedAt } of data.branches) {
            budget -= name.length + 64
            if (budget < 0) break
            const safe = redact(name)
            const selectable = !current && !worktree && isValidTagName(name) && safe === name
            if (selectable) state.branches.add(name)
            const worktreeAction = worktreeActions.get(name)
            branches.push({
              name: safe,
              current,
              remote: false,
              selectable,
              committedAt: typeof committedAt === 'number' ? committedAt : null,
              inWorktree: Boolean(worktree),
              ...(worktreeAction ? { worktreeAction } : {}),
            })
          }
          for (const { name, committedAt } of data.remoteBranches) {
            budget -= name.length + 64
            if (budget < 0) break
            branches.push({
              name: redact(name),
              current: false,
              remote: true,
              selectable: false,
              committedAt: typeof committedAt === 'number' ? committedAt : null,
              inWorktree: false,
            })
          }
          for (const remote of data.remotes ?? []) {
            if (typeof remote.name !== 'string' || !remote.name || remote.name.startsWith('-')) {
              continue
            }
            const safe = redact(remote.name)
            if (safe !== remote.name) continue
            state.remotes.add(remote.name)
            remotes.push({ name: safe, label: safeRemoteLabel(remote) })
          }
          return {
            branches,
            remotes,
            omitted: data.branches.length + data.remoteBranches.length - branches.length,
          }
        }
        case 'details': {
          fieldsOpt(req, ['version', 'oid'], ['handle'])
          const oid = req.oid
          requireValid(
            typeof oid === 'string' &&
              OID_RE.test(oid) &&
              (state.status.commits.some((c) => c.oid === oid) || state.graphOids.has(oid)),
          )
          const details = await this.ctx.port.request('git.commit', { projectPath: repoPath, oid })
          requireValid(details.oid === oid)
          const list = filesForPane(details.files)
          state.revision = { oid, files: list.files }
          const meta = this.rememberCommitAuthor(
            details.oid,
            details.authorName,
            details.authorEmail,
            state.commitAvatarUrls,
          )
          return {
            ...list,
            oid: details.oid,
            author: meta.author,
            authorInitials: meta.authorInitials,
            authorPalette: meta.authorPalette,
            avatarKey: meta.avatarKey,
            ...(Array.isArray(details.coAuthors) && details.coAuthors.length > 0
              ? {
                  coAuthors: details.coAuthors.slice(0, 8).map((co) => ({
                    name: redact(co.name),
                    email: redact(co.email),
                  })),
                }
              : {}),
            subject: redact(details.subject),
            body: typeof details.body === 'string' ? redact(details.body) : '',
            authoredAt: typeof details.authoredAt === 'number' ? details.authoredAt : null,
          }
        }
        case 'graph': {
          fieldsOpt(
            req,
            ['version', 'limit', 'skip'],
            ['handle', 'head', 'ref', 'stats', 'filter', 'requestId'],
          )
          const limit = req.limit === null ? GIT_GRAPH_DEFAULT_LIMIT : req.limit
          const skip = req.skip === null ? 0 : req.skip
          requireValid(
            typeof limit === 'number' &&
              Number.isInteger(limit) &&
              limit >= 1 &&
              limit <= GIT_GRAPH_MAX_LIMIT &&
              typeof skip === 'number' &&
              Number.isInteger(skip) &&
              skip >= 0 &&
              skip <= GIT_GRAPH_MAX_SKIP,
          )
          const head = typeof req.head === 'boolean' ? req.head : undefined
          const ref = typeof req.ref === 'string' ? req.ref : undefined
          const stats = typeof req.stats === 'boolean' ? req.stats : undefined
          const requestId =
            typeof req.requestId === 'string' && req.requestId.length <= 128
              ? req.requestId
              : undefined
          const filter =
            req.filter !== undefined && req.filter !== null && typeof req.filter === 'object'
              ? (req.filter as Parameters<ServiceContext['port']['request']>[1] extends never
                  ? never
                  : Record<string, unknown>)
              : undefined
          const page = await this.ctx.port.request('git.graph', {
            projectPath: repoPath,
            limit,
            skip,
            ...(head !== undefined ? { head } : {}),
            ...(ref !== undefined ? { ref } : {}),
            ...(stats !== undefined ? { stats } : {}),
            ...(filter !== undefined ? { filter: filter as never } : {}),
            ...(requestId !== undefined ? { requestId } : {}),
          })
          const result = graphForPane(page, state.graphOids, state.commitAvatarUrls)
          for (const commit of page.commits) {
            this.rememberCommitAuthor(
              commit.oid,
              commit.authorName,
              commit.authorEmail,
              state.commitAvatarUrls,
            )
          }
          return result
        }
        case 'incoming': {
          fieldsOpt(req, ['version', 'from'], ['handle'])
          const from = req.from
          requireValid(from === 'upstream' || from === 'base')
          const list = await this.ctx.port.request('git.incoming', {
            projectPath: repoPath,
            from,
          })
          const commits = []
          let budget = LIST_BUDGET
          for (const commit of list) {
            if (!OID_RE.test(commit.oid)) continue
            const subject = redact(commit.subject)
            const rawEmail = (commit as { authorEmail?: unknown }).authorEmail
            const meta = this.rememberCommitAuthor(
              commit.oid,
              commit.authorName,
              rawEmail,
              state.commitAvatarUrls,
            )
            budget -= subject.length + meta.author.length + 128
            if (budget < 0) break
            commits.push({
              oid: commit.oid,
              subject,
              author: meta.author,
              authorInitials: meta.authorInitials,
              authorPalette: meta.authorPalette,
              avatarKey: meta.avatarKey,
              authoredAt: typeof commit.authoredAt === 'number' ? commit.authoredAt : 0,
              pushed: Boolean(commit.pushed),
            })
          }
          return { commits, omitted: list.length - commits.length }
        }
        case 'stashes': {
          fieldsOpt(req, ['version'], ['handle'])
          const entries = await this.ctx.port.request('git.stashes', { projectPath: repoPath })
          return stashesForPane(entries, state.stashes)
        }
        case 'pushTags': {
          fieldsOpt(req, ['version', 'remote'], ['branch', 'handle'])
          const remote = req.remote
          const branch = req.branch
          requireValid(
            typeof remote === 'string' &&
              remote.length > 0 &&
              !remote.startsWith('-') &&
              redact(remote) === remote &&
              (branch === undefined ||
                branch === null ||
                (typeof branch === 'string' &&
                  branch.length > 0 &&
                  !branch.startsWith('-') &&
                  redact(branch) === branch)),
          )
          const knownRemote =
            state.remotes.has(remote) ||
            state.status.remote?.name === remote ||
            (state.status.push?.kind === 'remote' && state.status.push.remote === remote)
          if (!knownRemote) throw new PreviewError('operation_restricted')
          const found = await this.ctx.port.request('git.pushTags', {
            projectPath: repoPath,
            remote,
            ...(typeof branch === 'string' ? { branch } : {}),
          })
          state.pushTags.clear()
          const tags = []
          for (const item of found.slice(0, MAX_PUSH_TAGS)) {
            if (
              !item ||
              typeof item.name !== 'string' ||
              !isValidTagName(item.name) ||
              redact(item.name) !== item.name ||
              typeof item.oid !== 'string' ||
              !OID_RE.test(item.oid)
            ) {
              continue
            }
            state.pushTags.add(item.name)
            tags.push({
              name: item.name,
              oid: item.oid,
              annotated: Boolean(item.annotated),
            })
          }
          return { tags }
        }
        case 'commitMessage': {
          fieldsOpt(req, ['version', 'paths'], ['handle'])
          const { paths } = req
          requireValid(Array.isArray(paths) && paths.length > 0 && paths.length <= MAX_PATHS)
          const allowed = new Set(
            state.files.filter((f) => f.status !== 'conflicted').map((f) => f.path),
          )
          requireValid(
            new Set(paths).size === paths.length &&
              paths.every((p) => validPath(p) && allowed.has(p)),
          )
          const draft = prepared
          const written =
            this.writer &&
            draft?.action === 'commitMessage' &&
            paths.length === draft.paths.length &&
            paths.every((path, i) => path === draft.paths[i])
              ? await this.writer.writeGitCommitMessage(repoPath, draft.context)
              : await this.ctx.port.request('git.commitMessage', {
                  projectPath: repoPath,
                  paths: [...paths] as string[],
                })
          return { message: typeof written === 'string' ? redact(written) : '' }
        }
        case 'pr': {
          fieldsOpt(req, ['version'], ['handle'])
          this.openPrOnWake.delete(state)
          clearPrViewState(state.pr)
          const remote = state.status.remote
          const provider = remote?.github ? 'github' : remote?.gitlab ? 'gitlab' : null
          if (!provider) return { kind: 'unsupported' }
          const tools = await this.ctx.port.request('git.tools', undefined)
          const toolState = resolveToolState(tools, state.status)
          if (toolState !== 'ready') {
            const invalidTokenVariable =
              toolState === 'signedOut' ? invalidTokenVariableFor(tools, state.status) : null
            return {
              kind: 'toolUnavailable',
              provider,
              state: toolState,
              loginCommand: loginCommandFor(state.status),
              ...(invalidTokenVariable ? { invalidTokenVariable } : {}),
            }
          }
          const pr = await this.ctx.port.request('git.currentPullRequest', {
            projectPath: repoPath,
          })
          if (pr) {
            const safeUrl = canonicalPrUrl(pr, state.status)
            if (safeUrl) {
              state.pr.currentPrUrl = safeUrl
              state.pr.currentPrState = pr.state
            }
            return pullRequestForPane(pr, state.status)
          }
          if (provider === 'gitlab') {
            return buildPrNoneView(state.status, null, state.pr)
          }
          const branchList = await this.ctx.port.request('git.branches', { projectPath: repoPath })
          return buildPrNoneView(state.status, branchList, state.pr)
        }
        case 'mergeOptions': {
          fieldsOpt(req, ['version'], ['handle'])
          await this.restoreOpenPr(target, false)
          const prUrl = state.pr.currentPrUrl
          if (!prUrl || state.pr.currentPrState !== 'open') {
            throw new PreviewError('operation_restricted')
          }
          try {
            const raw = await this.ctx.port.request('git.mergeOptions', {
              projectPath: repoPath,
              url: prUrl,
            })
            const sanitized = sanitizeMergeOptions(raw, prUrl)
            if (!sanitized) throw new PreviewError('request_failed')
            state.pr.mergeOptions = sanitized
            return {
              kind: 'options' as const,
              headOid: sanitized.headOid,
              base: sanitized.base,
              methods: sanitized.methods,
              defaultMethod: sanitized.defaultMethod,
              blocker: sanitized.blocker,
            }
          } catch (error) {
            const code =
              typeof error === 'object' && error !== null && 'code' in error
                ? (error as { code?: unknown }).code
                : undefined
            if (code === 'unknown_method') {
              return { kind: 'unsupported' as const }
            }
            throw error
          }
        }
        case 'mergePr': {
          // Upstream MergeDialog confirmation is strictly required before merging a PR.
          fieldsOpt(req, ['version', 'confirmed', 'headOid', 'base', 'method'], ['handle'])
          const { confirmed, headOid, base, method } = req
          requireValid(
            confirmed === true &&
              typeof headOid === 'string' &&
              OID_RE.test(headOid) &&
              typeof base === 'string' &&
              base.length > 0 &&
              redact(base) === base &&
              isSafeMergeMethod(method),
          )
          await this.restoreOpenPr(target, true)
          const mergeOptions = state.pr.mergeOptions
          if (
            !mergeOptions ||
            mergeOptions.blocker !== null ||
            mergeOptions.headOid !== headOid ||
            mergeOptions.base !== base ||
            !mergeOptions.methods.includes(method)
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.mergePr(target, {
            url: mergeOptions.url,
            headOid,
            base,
            method,
          })
        }
        case 'prDraft': {
          fieldsOpt(req, ['version', 'base'], ['handle'])
          const base = req.base
          requireValid(typeof base === 'string' && isValidTagName(base) && redact(base) === base)
          if (state.pr.bases.size > 0 && !state.pr.bases.has(base)) {
            throw new PreviewError('operation_restricted')
          }
          const draft =
            this.writer && prepared?.action === 'prDraft' && base === prepared.base
              ? await this.writer.writeGitPullRequestDraft(repoPath, prepared.context)
              : await this.ctx.port.request('git.pullRequestDraft', {
                  projectPath: repoPath,
                  base,
                })
          return {
            title: redact(draft.title),
            body: redact(draft.body),
            agent: typeof draft.agent === 'string' ? redact(draft.agent) : null,
            fallbackFrom:
              typeof draft.fallbackFrom === 'string' ? redact(draft.fallbackFrom) : null,
          }
        }
        case 'createPr': {
          fieldsOpt(
            req,
            ['version', 'title', 'body', 'base', 'draft'],
            ['confirmed', 'confirmToken', 'expected', 'handle'],
          )
          const validated = validateCreatePrRequest(req, state.status, state.pr, this.usedPrTokens)
          // Consume PR state and any single-use confirmation token before async preflight.
          this.openPrOnWake.delete(state)
          clearPrViewState(state.pr)
          if (validated.confirmToken !== null) {
            recordUsedPrToken(this.usedPrTokens, validated.confirmToken)
          }
          return await this.createPr(target, validated)
        }
        case 'diff': {
          fieldsOpt(req, ['version', 'path', 'oid'], ['handle'])
          const { path, oid } = req
          requireValid(validPath(path))
          requireValid(oid === null || (typeof oid === 'string' && state.revision?.oid === oid))
          const file = (oid === null ? state.files : state.revision?.files)?.find(
            (f) => f.path === path,
          )
          requireValid(file)
          const diff = await this.ctx.port.request('git.fileDiff', {
            projectPath: repoPath,
            path,
            oldPath: file.oldPath,
            ref: oid,
          })
          requireValid(diff.path === path)
          return await preview(diff, file)
        }
        case 'setEncoding': {
          fieldsOpt(req, ['version', 'path', 'encoding'], ['oid', 'handle'])
          const { path, encoding } = req
          const oid = req.oid === undefined ? null : req.oid
          requireValid(validPath(path))
          requireValid(oid === null || (typeof oid === 'string' && state.revision?.oid === oid))
          requireValid(encoding === null || isTextEncoding(encoding))
          const file = (oid === null ? state.files : state.revision?.files)?.find(
            (f) => f.path === path,
          )
          requireValid(file)
          await this.ctx.port.request('files.setEncoding', {
            projectPath: repoPath,
            path,
            encoding: encoding as TextEncoding | null,
            repository: true,
          })
          return { kind: 'done' }
        }
        case 'commitAvatar': {
          fieldsOpt(req, ['version', 'key'], ['handle'])
          const key = req.key
          requireValid(typeof key === 'string' && COMMIT_AVATAR_KEY_RE.test(key))
          const url = state.commitAvatarUrls.get(key)
          if (!url) return { key, avatar: null }
          const avatar = await this.avatars.load(url)
          return { key, avatar }
        }
        case 'failureLog': {
          fieldsOpt(req, ['version'], ['offset', 'limit', 'handle'])
          const offset = req.offset === undefined || req.offset === null ? 0 : req.offset
          const limit =
            req.limit === undefined || req.limit === null ? FAILURE_LOG_DEFAULT_LIMIT : req.limit
          requireValid(
            typeof offset === 'number' &&
              Number.isInteger(offset) &&
              offset >= 0 &&
              offset <= MAX_FAILURE_LOG_LINES &&
              typeof limit === 'number' &&
              Number.isInteger(limit) &&
              limit >= 1 &&
              limit <= FAILURE_LOG_MAX_LIMIT,
          )
          const handleKey = target.kind === 'subrepo' ? target.entry.handle : null
          const saved = this.failureLog
          if (
            !saved ||
            saved.id !== id ||
            !sameRepoPath(saved.project, project) ||
            saved.handle !== handleKey
          ) {
            return { hasLog: false }
          }
          const totalLines = saved.lines.length
          const clampedOffset = Math.min(offset, totalLines)
          const pageLines: string[] = []
          let budget = FAILURE_LOG_PAGE_BUDGET
          for (let idx = clampedOffset; idx < totalLines && pageLines.length < limit; idx += 1) {
            const line = saved.lines[idx]!
            if (pageLines.length > 0 && budget - line.length < 0) break
            pageLines.push(line.length > 4096 ? `${line.slice(0, 4096)}…` : line)
            budget -= line.length + 1
          }
          const nextOffset = clampedOffset + pageLines.length
          return {
            hasLog: true,
            operation: saved.operation,
            lines: pageLines,
            offset: clampedOffset,
            nextOffset,
            totalLines,
            hasMore: nextOffset < totalLines,
            truncated: saved.truncated,
          }
        }
        case 'commit': {
          fieldsOpt(req, ['version', 'message', 'paths'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const { message, paths } = req
          requireValid(
            typeof message === 'string' &&
              message.trim() &&
              message.length <= 65_536 &&
              !/[\0\ud800-\udfff]/u.test(message) &&
              redact(message) === message,
          )
          requireValid(Array.isArray(paths) && paths.length > 0 && paths.length <= MAX_PATHS)
          const allowed = new Set(
            state.files.filter((f) => f.status !== 'conflicted').map((f) => f.path),
          )
          requireValid(
            new Set(paths).size === paths.length &&
              paths.every((p) => validPath(p) && allowed.has(p)),
          )
          const selected = [...paths] as string[]
          return await this.writeTarget(
            target,
            selected,
            () =>
              this.ctx.port.request('git.commitChanges', {
                projectPath: repoPath,
                message: message.trim(),
                paths: selected,
              }),
            { operation: 'commit' },
          )
        }
        case 'discard': {
          // Destructive action: strictly requires upstream confirmation (`confirmed: true`).
          fieldsOpt(req, ['version', 'confirmed'], ['paths', 'entries', 'handle'])
          requireValid(req.confirmed === true)
          const rawEntries = req.entries
          const rawPaths = req.paths
          requireValid(rawEntries !== undefined || rawPaths !== undefined)

          const entries: ChangeSelection[] = []
          const seenKeys = new Set<string>()
          if (rawEntries !== undefined) {
            requireValid(
              Array.isArray(rawEntries) && rawEntries.length > 0 && rawEntries.length <= MAX_PATHS,
            )
            for (const item of rawEntries) {
              requireValid(typeof item === 'object' && item !== null && !Array.isArray(item))
              const rec = item as Record<string, unknown>
              requireValid(
                Object.keys(rec).length === 2 &&
                  validPath(rec.path) &&
                  isChangeStatus(rec.status) &&
                  rec.status !== 'conflicted',
              )
              const matched = state.files.find(
                (f) => f.path === rec.path && f.status === rec.status,
              )
              requireValid(matched)
              const key = `${matched.status}\0${matched.path}`
              requireValid(!seenKeys.has(key))
              seenKeys.add(key)
              entries.push({ path: matched.path, status: matched.status })
            }
          } else {
            requireValid(
              Array.isArray(rawPaths) && rawPaths.length > 0 && rawPaths.length <= MAX_PATHS,
            )
            const seenPaths = new Set<string>()
            for (const p of rawPaths) {
              requireValid(validPath(p) && !seenPaths.has(p))
              seenPaths.add(p)
              const matches = state.files.filter((f) => f.path === p && f.status !== 'conflicted')
              requireValid(matches.length === 1)
              const matched = matches[0]!
              entries.push({ path: matched.path, status: matched.status })
            }
          }
          const verifyPaths = [...new Set(entries.map((e) => e.path))]
          return await this.writeTarget(
            target,
            verifyPaths,
            () =>
              this.ctx.port.request('git.discardChanges', {
                projectPath: repoPath,
                entries,
              }),
            { operation: 'discard', verifyEntries: entries },
          )
        }
        case 'switch': {
          fieldsOpt(req, ['version', 'branch'], ['create', 'confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const branch = req.branch
          const create = req.create === undefined ? false : req.create
          requireValid(typeof branch === 'string' && typeof create === 'boolean')
          if (create) {
            requireValid(branchProblem(branch) === null && redact(branch) === branch)
          } else {
            requireValid(state.branches.has(branch))
          }
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.switchBranch', {
                projectPath: repoPath,
                branch,
                create,
              }),
            { operation: 'switch', allowDirtyConflict: true },
          )
        }
        case 'stashPush': {
          fieldsOpt(req, ['version', 'message', 'includeUntracked'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const { message, includeUntracked } = req
          requireValid(
            typeof includeUntracked === 'boolean' &&
              (message === null ||
                (typeof message === 'string' &&
                  message.length <= MAX_STASH_MESSAGE_LENGTH &&
                  !/[\0\r\n\ud800-\udfff]/u.test(message) &&
                  redact(message) === message)),
          )
          if (
            state.status.head.oid === null ||
            !hasStashableChanges(state.status, includeUntracked)
          ) {
            throw new PreviewError('operation_restricted')
          }
          const trimmed = typeof message === 'string' ? message.trim() : ''
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.stashPush', {
                projectPath: repoPath,
                ...(trimmed ? { message: trimmed } : {}),
                includeUntracked,
              }),
            {
              operation: 'stashPush',
              verifyFresh: (fresh) =>
                fresh.head.oid !== null && hasStashableChanges(fresh, includeUntracked),
            },
          )
        }
        case 'stashApply':
        case 'stashPop': {
          fieldsOpt(req, ['version', 'ref', 'oid'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const { ref, oid } = req
          requireValid(
            typeof ref === 'string' &&
              isValidStashRef(ref) &&
              typeof oid === 'string' &&
              isValidStashOid(oid) &&
              state.stashes.get(ref) === oid,
          )
          const method = req.action === 'stashPop' ? 'git.stashPop' : 'git.stashApply'
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request(method, {
                projectPath: repoPath,
                ref,
                oid,
              }),
            {
              operation: req.action,
              verifyFresh: async () => {
                const latest = await this.ctx.port.request('git.stashes', {
                  projectPath: repoPath,
                })
                return latest.some((entry) => entry.ref === ref && entry.oid === oid)
              },
            },
          )
        }
        case 'stashDrop': {
          // Destructive action: strictly requires upstream confirmation (`confirmed: true`).
          fieldsOpt(req, ['version', 'confirmed', 'ref', 'oid'], ['handle'])
          const { ref, oid } = req
          requireValid(
            req.confirmed === true &&
              typeof ref === 'string' &&
              isValidStashRef(ref) &&
              typeof oid === 'string' &&
              isValidStashOid(oid) &&
              state.stashes.get(ref) === oid,
          )
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.stashDrop', {
                projectPath: repoPath,
                ref,
                oid,
              }),
            {
              operation: 'stashDrop',
              allowBlocked: true,
              verifyFresh: async () => {
                const latest = await this.ctx.port.request('git.stashes', {
                  projectPath: repoPath,
                })
                return latest.some((entry) => entry.ref === ref && entry.oid === oid)
              },
            },
          )
        }
        case 'fetch': {
          fieldsOpt(req, ['version', 'remote'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const remote = req.remote
          const expected = fetchTarget(state.status)
          requireValid(typeof remote === 'string' && remote.length > 0)
          if (!expected || redact(expected) !== remote) {
            throw new PreviewError('operation_restricted')
          }
          return await this.writeTarget(
            target,
            null,
            () => this.ctx.port.request('git.fetch', { projectPath: repoPath }),
            {
              operation: 'fetch',
              allowBlocked: true,
              verifyFresh: (fresh) => fetchTarget(fresh) === expected,
            },
          )
        }
        case 'pull': {
          fieldsOpt(req, ['version', 'upstream'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const upstream = req.upstream
          requireValid(typeof upstream === 'string' && upstream.length > 0)
          const currentUpstream = state.status.upstream
          if (
            state.status.head.detached ||
            state.status.head.branch === null ||
            state.status.head.oid === null ||
            !currentUpstream ||
            currentUpstream.name !== upstream ||
            redact(upstream) !== upstream ||
            (currentUpstream.ahead > 0 && currentUpstream.behind > 0)
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.writeTarget(
            target,
            null,
            () => this.ctx.port.request('git.pull', { projectPath: repoPath }),
            {
              operation: 'pull',
              allowDirtyConflict: true,
              verifyFresh: (fresh) =>
                !fresh.head.detached &&
                fresh.head.branch !== null &&
                fresh.head.oid !== null &&
                fresh.upstream?.name === upstream &&
                !(fresh.upstream.ahead > 0 && fresh.upstream.behind > 0),
            },
          )
        }
        case 'push': {
          fieldsOpt(req, ['version', 'remote', 'branch'], ['tags', 'confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const { remote, branch } = req
          requireValid(
            typeof remote === 'string' &&
              remote.length > 0 &&
              typeof branch === 'string' &&
              branch.length > 0,
          )
          const tags = validateTags(req.tags)
          const toDefaultBranch =
            state.status.defaultBranch !== null && branch === state.status.defaultBranch
          // Upstream confirms pushing straight to the default branch or atomically pushing tags.
          if ((toDefaultBranch || tags.length > 0) && req.confirmed !== true) {
            throw new PreviewError('invalid_request')
          }
          const pushTarget = state.status.push
          const upstream = state.status.upstream
          if (
            state.status.head.detached ||
            state.status.head.branch === null ||
            state.status.head.oid === null ||
            pushTarget?.kind !== 'remote' ||
            pushTarget.remote !== remote ||
            pushTarget.branch !== branch ||
            redact(remote) !== remote ||
            redact(branch) !== branch ||
            (upstream && upstream.name === `${remote}/${branch}` && upstream.behind > 0)
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.push', {
                projectPath: repoPath,
                remote,
                branch,
                ...(tags.length > 0 ? { tags } : {}),
              }),
            {
              operation: 'push',
              verifyFresh: (fresh) =>
                !fresh.head.detached &&
                fresh.head.branch !== null &&
                fresh.head.oid !== null &&
                fresh.push?.kind === 'remote' &&
                fresh.push.remote === remote &&
                fresh.push.branch === branch &&
                !(
                  fresh.upstream &&
                  fresh.upstream.name === `${remote}/${branch}` &&
                  fresh.upstream.behind > 0
                ),
            },
          )
        }
        case 'publishBranch': {
          // Upstream PublishBranchForm confirmation.
          fieldsOpt(req, ['version', 'confirmed', 'remote'], ['tags', 'handle'])
          const remote = req.remote
          requireValid(
            req.confirmed === true &&
              typeof remote === 'string' &&
              remote.length > 0 &&
              !remote.startsWith('-') &&
              redact(remote) === remote,
          )
          const tags = validateTags(req.tags)
          const knownRemote =
            state.remotes.has(remote) ||
            state.status.remote?.name === remote ||
            (state.status.push?.kind === 'remote' && state.status.push.remote === remote)
          if (
            !knownRemote ||
            state.status.head.detached ||
            state.status.head.branch === null ||
            state.status.head.oid === null ||
            state.status.upstream !== null
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.publishBranch', {
                projectPath: repoPath,
                remote,
                ...(tags.length > 0 ? { tags } : {}),
              }),
            {
              operation: 'publishBranch',
              verifyFresh: (fresh) =>
                !fresh.head.detached &&
                fresh.head.branch !== null &&
                fresh.head.oid !== null &&
                fresh.upstream === null,
            },
          )
        }
        case 'cancelGraph': {
          fieldsOpt(req, ['version', 'requestId'], ['handle'])
          requireValid(typeof req.requestId === 'string' && req.requestId.length > 0)
          return await this.ctx.port.request('git.cancelGraph', {
            projectPath: repoPath,
            requestId: req.requestId as string,
          })
        }
        case 'init': {
          fieldsOpt(req, ['version'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          return await this.writeTarget(
            target,
            null,
            () => this.ctx.port.request('git.init', { projectPath: repoPath }),
            { operation: 'init' },
          )
        }
        case 'amend': {
          fieldsOpt(req, ['version', 'expectedHead', 'message', 'paths'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const { expectedHead, message, paths } = req
          requireValid(
            typeof expectedHead === 'string' &&
              OID_RE.test(expectedHead) &&
              typeof message === 'string' &&
              message.trim() &&
              message.length <= 65_536 &&
              !/[\0\ud800-\udfff]/u.test(message) &&
              redact(message) === message,
          )
          requireValid(Array.isArray(paths) && paths.length <= MAX_PATHS)
          const selected = [...(paths as string[])]
          requireValid(
            new Set(selected).size === selected.length && selected.every((p) => validPath(p)),
          )
          return await this.writeTarget(
            target,
            selected.length > 0 ? selected : null,
            () =>
              this.ctx.port.request('git.amendCommit', {
                projectPath: repoPath,
                expectedHead: expectedHead as string,
                message: (message as string).trim(),
                paths: selected,
              }),
            { operation: 'amend' },
          )
        }
        case 'createBranch': {
          fieldsOpt(req, ['version', 'branch', 'from'], ['checkout', 'confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          requireValid(
            typeof req.branch === 'string' &&
              branchProblem(req.branch) === null &&
              typeof req.from === 'string' &&
              OID_RE.test(req.from),
          )
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.createBranch', {
                projectPath: repoPath,
                branch: req.branch as string,
                from: req.from as string,
                ...(typeof req.checkout === 'boolean' ? { checkout: req.checkout } : {}),
              }),
            { operation: 'createBranch' },
          )
        }
        case 'createTag': {
          fieldsOpt(req, ['version', 'name', 'oid'], ['message', 'confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          requireValid(
            typeof req.name === 'string' &&
              isValidTagName(req.name) &&
              typeof req.oid === 'string' &&
              OID_RE.test(req.oid),
          )
          const message = typeof req.message === 'string' ? req.message : undefined
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.createTag', {
                projectPath: repoPath,
                name: req.name as string,
                oid: req.oid as string,
                ...(message !== undefined ? { message } : {}),
              }),
            { operation: 'createTag' },
          )
        }
        case 'cherryPick': {
          fieldsOpt(req, ['version'], ['oid', 'oids', 'confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const oid = typeof req.oid === 'string' && OID_RE.test(req.oid) ? req.oid : undefined
          const oids =
            Array.isArray(req.oids) &&
            req.oids.length > 0 &&
            req.oids.every((item): item is string => typeof item === 'string' && OID_RE.test(item))
              ? req.oids
              : undefined
          requireValid(oid !== undefined || oids !== undefined)
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.cherryPick', {
                projectPath: repoPath,
                ...(oid !== undefined ? { oid } : {}),
                ...(oids !== undefined ? { oids } : {}),
              }),
            { operation: 'cherryPick' },
          )
        }
        case 'revert': {
          fieldsOpt(req, ['version'], ['oid', 'oids', 'confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          const oid = typeof req.oid === 'string' && OID_RE.test(req.oid) ? req.oid : undefined
          const oids =
            Array.isArray(req.oids) &&
            req.oids.length > 0 &&
            req.oids.every((item): item is string => typeof item === 'string' && OID_RE.test(item))
              ? req.oids
              : undefined
          requireValid(oid !== undefined || oids !== undefined)
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.revert', {
                projectPath: repoPath,
                ...(oid !== undefined ? { oid } : {}),
                ...(oids !== undefined ? { oids } : {}),
              }),
            { operation: 'revert' },
          )
        }
        case 'continueOperation': {
          fieldsOpt(req, ['version', 'kind'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          requireValid(req.kind === 'cherry-pick' || req.kind === 'revert')
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.continueOperation', {
                projectPath: repoPath,
                kind: req.kind as 'cherry-pick' | 'revert',
              }),
            { operation: 'continueOperation' },
          )
        }
        case 'abortOperation': {
          fieldsOpt(req, ['version', 'kind'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          requireValid(req.kind === 'cherry-pick' || req.kind === 'revert')
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.abortOperation', {
                projectPath: repoPath,
                kind: req.kind as 'cherry-pick' | 'revert',
              }),
            { operation: 'abortOperation' },
          )
        }
        case 'prDiscussions': {
          fieldsOpt(req, ['version', 'url'], ['handle'])
          requireValid(typeof req.url === 'string' && req.url.length > 0)
          return await this.ctx.port.request('git.pullRequestDiscussions', {
            projectPath: repoPath,
            url: req.url as string,
          })
        }
        case 'replyPrDiscussion': {
          fieldsOpt(req, ['version', 'url', 'threadId', 'body'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          requireValid(
            typeof req.url === 'string' &&
              typeof req.threadId === 'string' &&
              typeof req.body === 'string' &&
              req.body.trim().length > 0,
          )
          return await this.ctx.port.request('git.replyPullRequestDiscussion', {
            projectPath: repoPath,
            url: req.url as string,
            threadId: req.threadId as string,
            body: req.body as string,
          })
        }
        case 'resolvePrDiscussion': {
          fieldsOpt(req, ['version', 'url', 'threadId', 'resolved'], ['confirmed', 'handle'])
          requireOptionalConfirmed(req.confirmed)
          requireValid(
            typeof req.url === 'string' &&
              typeof req.threadId === 'string' &&
              typeof req.resolved === 'boolean',
          )
          return await this.ctx.port.request('git.resolvePullRequestDiscussion', {
            projectPath: repoPath,
            url: req.url as string,
            threadId: req.threadId as string,
            resolved: req.resolved as boolean,
          })
        }
        case 'prFiles': {
          fieldsOpt(req, ['version', 'url'], ['handle'])
          requireValid(typeof req.url === 'string' && req.url.length > 0)
          return await this.ctx.port.request('git.pullRequestFiles', {
            projectPath: repoPath,
            url: req.url as string,
          })
        }
        case 'publishRepo': {
          // Upstream PublishRepoForm confirmation.
          fieldsOpt(req, ['version', 'confirmed', 'name', 'visibility'], ['handle'])
          const { name, visibility } = req
          requireValid(
            req.confirmed === true &&
              typeof name === 'string' &&
              isRepositoryName(name) &&
              redact(name) === name &&
              (visibility === 'private' || visibility === 'public'),
          )
          if (
            state.status.head.detached ||
            state.status.head.branch === null ||
            state.status.head.oid === null ||
            state.status.push?.kind !== 'noRemote'
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.writeTarget(
            target,
            null,
            () =>
              this.ctx.port.request('git.publish', {
                projectPath: repoPath,
                name,
                visibility,
              }),
            {
              operation: 'publishRepo',
              verifyFresh: async (fresh) => {
                if (
                  fresh.head.detached ||
                  fresh.head.branch === null ||
                  fresh.head.oid === null ||
                  fresh.push?.kind !== 'noRemote'
                ) {
                  return false
                }
                const tools = await this.ctx.port.request('git.tools', undefined)
                if (tools.gh.state !== 'ready') throw new PreviewError('auth_required')
                return true
              },
            },
          )
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async status(id: number, version: number, project: string) {
    if (
      this.failureLog &&
      (this.failureLog.id !== id || !sameRepoPath(this.failureLog.project, project))
    ) {
      this.failureLog = undefined
    }
    this.view = undefined
    this.repoScope = undefined
    if (this.subrepoWatching) await this.unwatchSubrepo()
    if (this.watching && this.watching !== project) await this.unwatch()
    requireValid(!this.closed)
    this.watching = project
    const status = await this.ctx.port.request('git.status', { projectPath: project, watcher })
    if (status.stale) return { kind: 'stale' }
    if (!status.repo) {
      let currentWorkspace: string
      try {
        currentWorkspace = this.ctx.workspace(id, project)
      } catch {
        return { kind: 'stale' }
      }
      if (this.closed || currentWorkspace !== project) return { kind: 'stale' }
      this.repoScope = createRepoScope(id, project, version, false, null)
      return { kind: 'empty' }
    }
    // The host may announce a second edit while it is reading the file list.
    // Publish the version first so that the event can retire this in-flight response.
    const view: View = {
      id,
      project,
      version,
      status,
      files: [],
      branches: new Set(),
      remotes: new Set(),
      graphOids: new Set(),
      stashes: new Map(),
      pushTags: new Set(),
      commitAvatarUrls: new Map(),
      pr: createPrViewState(),
    }
    const scope = createRepoScope(id, project, version, true, status.repo.root)
    this.view = view
    this.repoScope = scope
    let list: ReturnType<typeof filesForPane>
    try {
      list = filesForPane(await this.ctx.port.request('git.changes', { projectPath: project }))
    } catch (error) {
      if (this.view === view) this.view = undefined
      if (this.repoScope === scope) this.repoScope = undefined
      throw error
    }
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(id, project)
    } catch {
      if (this.view === view) this.view = undefined
      if (this.repoScope === scope) this.repoScope = undefined
      return { kind: 'stale' }
    }
    if (this.view !== view || this.repoScope !== scope || currentWorkspace !== project) {
      if (this.view === view) this.view = undefined
      if (this.repoScope === scope) this.repoScope = undefined
      return { kind: 'stale' }
    }
    view.files = list.files
    const { head, operation, upstream, base, changes, commits } = status
    return {
      kind: 'repo',
      workspacePrefix: workspacePrefixForPane(status.repo.root, project),
      branch: head.branch === null ? null : redact(head.branch),
      defaultBranch: status.defaultBranch === null ? null : redact(status.defaultBranch),
      oid: head.oid,
      detached: head.detached,
      upstream: upstream && {
        name: redact(upstream.name),
        ahead: upstream.ahead,
        behind: upstream.behind,
      },
      base: base && {
        name: redact(base.name),
        ahead: base.ahead,
        behind: base.behind,
      },
      remote: remoteForPane(status),
      push: pushForPane(status),
      lastFetchedAt: typeof status.lastFetchedAt === 'number' ? status.lastFetchedAt : null,
      operation: operation?.kind ?? null,
      conflicts: changes.conflicted,
      tracked: (changes.staged ?? 0) + (changes.unstaged ?? 0),
      untracked: changes.untracked ?? 0,
      insertions: changes.insertions,
      deletions: changes.deletions,
      commits: commits.map((commit) => this.statusCommitForPane(commit, view.commitAvatarUrls)),
      ...list,
    }
  }

  private async repositories(scope: RepoScope) {
    const summaries = await this.ctx.port.request('git.repositories', {
      projectPath: scope.workspace,
    })
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (this.closed || this.repoScope !== scope || currentWorkspace !== scope.workspace) {
      throw new PreviewError('operation_restricted')
    }
    const payload = projectRepositoriesForPane(scope, summaries, this.ctx.projectDirectory)
    if (!scope.activeSubrepo && this.subrepoWatching) {
      await this.unwatchSubrepo()
    }
    return payload
  }

  private async subrepoStatus(scope: RepoScope, handle: string) {
    const entry = scope.handles.get(handle)
    requireValid(entry)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    scope.activeSubrepo = undefined
    if (this.subrepoWatching && !sameRepoPath(this.subrepoWatching, entry.root)) {
      await this.unwatchSubrepo()
    }
    requireValid(!this.closed && this.repoScope === scope)
    this.subrepoWatching = entry.root
    const status = await this.ctx.port.request('git.status', {
      projectPath: entry.root,
      watcher: subrepoWatcher,
    })
    if (status.stale) return { kind: 'stale' }
    if (!status.repo) return { kind: 'empty' }
    if (!sameRepoPath(status.repo.root, entry.root)) {
      throw new PreviewError('operation_restricted')
    }
    const active = createActiveSubRepo(entry, status)
    scope.activeSubrepo = active
    let list: ReturnType<typeof filesForPane>
    try {
      list = filesForPane(await this.ctx.port.request('git.changes', { projectPath: entry.root }))
    } catch (error) {
      if (scope.activeSubrepo === active) scope.activeSubrepo = undefined
      throw error
    }
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      if (scope.activeSubrepo === active) scope.activeSubrepo = undefined
      return { kind: 'stale' }
    }
    if (
      this.closed ||
      this.repoScope !== scope ||
      scope.activeSubrepo !== active ||
      scope.handles.get(handle)?.root !== entry.root ||
      currentWorkspace !== scope.workspace ||
      !isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)
    ) {
      if (scope.activeSubrepo === active) scope.activeSubrepo = undefined
      return { kind: 'stale' }
    }
    active.files = list.files
    const subrepoPayload = subrepoStatusForPane(entry, status, list, {
      remote: remoteForPane(status),
      push: pushForPane(status),
    })
    return {
      ...subrepoPayload,
      commits: status.commits.map((commit) =>
        this.statusCommitForPane(commit, active.commitAvatarUrls),
      ),
    }
  }

  private async subrepoDetails(scope: RepoScope, handle: string, oid: unknown) {
    const active = scope.activeSubrepo
    const entry = scope.handles.get(handle)
    requireValid(active && entry && active.handle === handle)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    requireValid(
      typeof oid === 'string' &&
        OID_RE.test(oid) &&
        (active.status.commits.some((commit) => commit.oid === oid) || active.graphOids.has(oid)),
    )
    const details = await this.ctx.port.request('git.commit', {
      projectPath: active.root,
      oid,
    })
    requireValid(details.oid === oid)
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (
      this.closed ||
      this.repoScope !== scope ||
      scope.activeSubrepo !== active ||
      currentWorkspace !== scope.workspace
    ) {
      throw new PreviewError('operation_restricted')
    }
    const list = filesForPane(details.files)
    active.revision = { oid, files: list.files }
    const meta = this.rememberCommitAuthor(
      details.oid,
      details.authorName,
      details.authorEmail,
      active.commitAvatarUrls,
    )
    return {
      ...list,
      oid: details.oid,
      author: meta.author,
      authorInitials: meta.authorInitials,
      authorPalette: meta.authorPalette,
      avatarKey: meta.avatarKey,
      subject: redact(details.subject),
      body: typeof details.body === 'string' ? redact(details.body) : '',
      authoredAt: typeof details.authoredAt === 'number' ? details.authoredAt : null,
    }
  }

  private async subrepoDiff(scope: RepoScope, handle: string, path: unknown, oid: unknown) {
    const active = scope.activeSubrepo
    const entry = scope.handles.get(handle)
    requireValid(active && entry && active.handle === handle)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    requireValid(validPath(path))
    requireValid(oid === null || (typeof oid === 'string' && active.revision?.oid === oid))
    const file = (oid === null ? active.files : active.revision?.files)?.find(
      (item) => item.path === path,
    )
    requireValid(file)
    const diff = await this.ctx.port.request('git.fileDiff', {
      projectPath: active.root,
      path,
      oldPath: file.oldPath,
      ref: oid,
    })
    requireValid(diff.path === path)
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (
      this.closed ||
      this.repoScope !== scope ||
      scope.activeSubrepo !== active ||
      currentWorkspace !== scope.workspace
    ) {
      throw new PreviewError('operation_restricted')
    }
    return preview(diff, file)
  }

  private isTargetStillBound(target: RepoTarget): boolean {
    if (this.closed) return false
    if (target.kind === 'root') {
      if (this.view !== target.view) return false
      try {
        return this.ctx.workspace(target.view.id, target.view.project) === target.view.project
      } catch {
        return false
      }
    }
    const { scope, entry, active } = target
    if (this.repoScope !== scope || scope.activeSubrepo !== active) return false
    if (scope.handles.get(entry.handle)?.root !== entry.root) return false
    try {
      if (this.ctx.workspace(scope.id, scope.workspace) !== scope.workspace) return false
    } catch {
      return false
    }
    return isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)
  }

  private consumeTarget(target: RepoTarget): void {
    if (target.kind === 'root') {
      if (this.view === target.view) {
        this.view = undefined
        if (this.repoScope?.workspace === target.view.project) this.repoScope = undefined
      }
      return
    }
    if (target.scope.activeSubrepo === target.active) {
      target.scope.activeSubrepo = undefined
    }
  }

  private recordFailureLog(target: RepoTarget, operation: string, error: unknown): void {
    if (error instanceof PreviewError) return
    const raw = extractErrorDiagnostic(error)
    const { lines, truncated } = sanitizeGitFailureLog(raw)
    if (lines.length === 0) {
      this.failureLog = undefined
      return
    }
    const id = target.kind === 'root' ? target.view.id : target.scope.id
    const project = target.kind === 'root' ? target.view.project : target.scope.workspace
    const handle = target.kind === 'subrepo' ? target.entry.handle : null
    this.failureLog = { id, project, handle, operation, lines, truncated }
  }

  private async writeTarget(
    target: RepoTarget,
    paths: string[] | null,
    run: () => Promise<unknown>,
    options: {
      operation?: string
      allowBlocked?: boolean
      allowDirtyConflict?: boolean
      verifyEntries?: readonly ChangeSelection[]
      verifyFresh?: (fresh: GitStatus) => boolean | Promise<boolean>
    } = {},
  ) {
    const state = targetState(target)
    const repoPath = targetPath(target)
    const canProceed = (status: GitStatus) =>
      options.allowBlocked ? !!status.repo && !status.stale : canWrite(status)
    if (this.writing || !canProceed(state.status)) throw new PreviewError('operation_restricted')
    this.writing = true
    try {
      const status = await this.ctx.port.request('git.status', {
        projectPath: repoPath,
        watcher: targetWatcher(target),
      })
      // The host also accepts the old name of a rename. Never let a path the
      // user reviewed silently select a different entry after a rename.
      if (options.verifyEntries) {
        const changes = await this.ctx.port.request('git.changes', { projectPath: repoPath })
        for (const entry of options.verifyEntries) {
          const prev = state.files.find(
            (file) => file.path === entry.path && file.status === entry.status,
          )
          const fresh = changes.find(
            (file) => file.path === entry.path && file.status === entry.status,
          )
          if (
            !prev ||
            !fresh ||
            fresh.oldPath !== prev.oldPath ||
            fresh.insertions !== prev.insertions ||
            fresh.deletions !== prev.deletions
          ) {
            throw new PreviewError('operation_restricted')
          }
        }
      } else if (paths) {
        const changes = await this.ctx.port.request('git.changes', { projectPath: repoPath })
        const actual = new Map(changes.map((file) => [file.path, file]))
        const selected = new Set(paths)
        for (const file of state.files) {
          if (!selected.has(file.path)) continue
          const fresh = actual.get(file.path)
          if (
            !fresh ||
            fresh.status !== file.status ||
            fresh.oldPath !== file.oldPath ||
            fresh.insertions !== file.insertions ||
            fresh.deletions !== file.deletions
          )
            throw new PreviewError('operation_restricted')
        }
      }
      if (
        !this.isTargetStillBound(target) ||
        !canProceed(status) ||
        !status.repo?.root ||
        !state.status.repo?.root ||
        !sameRepoPath(status.repo.root, state.status.repo.root) ||
        status.head.oid !== state.status.head.oid ||
        status.head.branch !== state.status.head.branch
      ) {
        throw new PreviewError('operation_restricted')
      }
      if (options.verifyFresh && !(await options.verifyFresh(status))) {
        throw new PreviewError('operation_restricted')
      }
      // Consume this target snapshot before awaiting Git. Never return a GitOperation's log.
      this.consumeTarget(target)
      try {
        await run()
        this.failureLog = undefined
        return { kind: 'done' }
      } catch (error) {
        if (options.allowDirtyConflict && switchFailureKind(error) === 'localChanges') {
          this.failureLog = undefined
          const message = error instanceof Error ? error.message : ''
          return {
            kind: 'dirtyConflict',
            files: parseConflictFiles(message),
            mentionsUntracked: /untracked/i.test(message),
          }
        }
        this.recordFailureLog(target, options.operation ?? 'git', error)
        throw error
      }
    } finally {
      // A failed preflight also needs a fresh snapshot before another attempt.
      this.consumeTarget(target)
      this.writing = false
    }
  }

  private async createPr(
    target: RepoTarget,
    validated: ReturnType<typeof validateCreatePrRequest>,
  ): Promise<unknown> {
    const state = targetState(target)
    const repoPath = targetPath(target)
    if (this.writing || !canWrite(state.status)) throw new PreviewError('operation_restricted')
    this.writing = true
    try {
      const fresh = await this.ctx.port.request('git.status', {
        projectPath: repoPath,
        watcher: targetWatcher(target),
      })
      if (
        !this.isTargetStillBound(target) ||
        !canWrite(fresh) ||
        !fresh.repo?.root ||
        !state.status.repo?.root ||
        !sameRepoPath(fresh.repo.root, state.status.repo.root) ||
        fresh.head.oid !== state.status.head.oid ||
        fresh.head.branch !== state.status.head.branch ||
        !verifyFreshCreatePrStatus(fresh, validated.expected, validated.base)
      ) {
        throw new PreviewError('operation_restricted')
      }
      const tools = await this.ctx.port.request('git.tools', undefined)
      if (resolveToolState(tools, fresh) !== 'ready') {
        throw new PreviewError('auth_required')
      }
      const existing = await this.ctx.port.request('git.currentPullRequest', {
        projectPath: repoPath,
      })
      if (existing !== null) {
        throw new PreviewError('conflict')
      }
      const branchList = await this.ctx.port.request('git.branches', {
        projectPath: repoPath,
      })
      if (!collectBaseChoices(fresh, branchList).includes(validated.base)) {
        throw new PreviewError('operation_restricted')
      }
      if (!this.isTargetStillBound(target)) {
        throw new PreviewError('operation_restricted')
      }
      // Consume this snapshot before dispatching push/publish/create calls.
      this.consumeTarget(target)

      // Match upstream CreatePullRequestForm: push or publish the branch first when needed.
      let statusForPr = fresh
      if (needsPushBeforeCreatePr(fresh) && fresh.push?.kind === 'remote') {
        try {
          const pushOp = fresh.push.setUpstream
            ? await this.ctx.port.request('git.publishBranch', {
                projectPath: repoPath,
                remote: fresh.push.remote,
              })
            : await this.ctx.port.request('git.push', {
                projectPath: repoPath,
                remote: fresh.push.remote,
                branch: fresh.push.branch,
              })
          if (pushOp?.status) {
            statusForPr = pushOp.status
          }
        } catch (error) {
          this.recordFailureLog(target, fresh.push.setUpstream ? 'publishBranch' : 'push', error)
          throw error
        }
      }

      const params = {
        projectPath: repoPath,
        title: validated.title,
        body: validated.body,
        base: validated.base,
        draft: validated.draft,
      }
      try {
        const created = await this.ctx.port.request('git.createPullRequest', params)
        if (!isValidCreatedPullRequest(created)) {
          return { kind: 'uncertain' }
        }
        const existing = Boolean(created.existing)
        return { kind: 'created', pr: pullRequestForPane(created, statusForPr), existing }
      } catch {
        // The external publish request was already dispatched; ask user to refresh and verify.
        return { kind: 'uncertain' }
      }
    } finally {
      this.consumeTarget(target)
      this.writing = false
    }
  }

  private async mergePr(
    target: RepoTarget,
    request: { url: string; headOid: string; base: string; method: MergeMethod },
  ): Promise<unknown> {
    const state = targetState(target)
    const repoPath = targetPath(target)
    if (this.writing || !state.status.repo || state.status.stale) {
      throw new PreviewError('operation_restricted')
    }
    this.writing = true
    try {
      const fresh = await this.ctx.port.request('git.status', {
        projectPath: repoPath,
        watcher: targetWatcher(target),
      })
      if (
        !this.isTargetStillBound(target) ||
        !fresh.repo?.root ||
        fresh.stale ||
        !state.status.repo?.root ||
        !sameRepoPath(fresh.repo.root, state.status.repo.root) ||
        fresh.head.branch !== state.status.head.branch
      ) {
        throw new PreviewError('operation_restricted')
      }
      this.consumeTarget(target)
      try {
        const merged = await this.ctx.port.request('git.mergePullRequest', {
          projectPath: repoPath,
          url: request.url,
          headOid: request.headOid,
          base: request.base,
          method: request.method,
        })
        if (!isValidCreatedPullRequest(merged)) {
          return { kind: 'failed', reason: 'unconfirmed', blocker: null }
        }
        return { kind: 'merged', pr: pullRequestForPane(merged, fresh) }
      } catch (error) {
        const failure = parseMergeFailure(error)
        if (failure) {
          return { kind: 'failed', reason: failure.reason, blocker: failure.blocker }
        }
        return { kind: 'failed', reason: 'unconfirmed', blocker: null }
      }
    } finally {
      this.consumeTarget(target)
      this.writing = false
    }
  }

  private async loadAvatar(login: string) {
    const url = await this.ctx.port.request('git.avatarUrl', { login })
    if (typeof url !== 'string' || !url) {
      return { login, avatar: null }
    }
    const avatar = await this.avatars.load(url)
    return { login, avatar }
  }

  private async authorizedGitHubRepos(
    id: number,
    project: string,
    handle: unknown,
  ): Promise<GitHubRepository[]> {
    const repos: GitHubRepository[] = []
    const seen = new Set<string>()
    const add = (candidate: GitHubRepository | null | undefined) => {
      const safe = sanitizeGitHubRepo(candidate)
      if (!safe) return
      const key = `${safe.owner.toLowerCase()}/${safe.repo.toLowerCase()}`
      if (seen.has(key)) return
      seen.add(key)
      repos.push(safe)
    }

    const scope = this.repoScope
    const sameScope = scope && scope.id === id && sameRepoPath(scope.workspace, project)
    if (
      sameScope &&
      typeof handle === 'string' &&
      isValidRepoHandle(handle) &&
      scope.activeSubrepo &&
      scope.activeSubrepo.handle === handle
    ) {
      add(scope.activeSubrepo.status.remote?.github)
    }
    if (this.view && this.view.id === id && sameRepoPath(this.view.project, project)) {
      add(this.view.status.remote?.github)
    }
    if (sameScope) {
      for (const item of scope.githubRepos) add(item)
    }
    if (repos.length > 0) return repos

    // Fallback for composer `#` queries invoked before the Git pane has loaded status.
    try {
      const status = await this.ctx.port.request('git.status', {
        projectPath: project,
        watcher: workspaceWatcher,
      })
      add(status.remote?.github)
    } catch {
      // Ignore status errors; try repository summaries next.
    }
    try {
      const summaries = await this.ctx.port.request('git.repositories', { projectPath: project })
      for (const summary of summaries) {
        if (summary.github) add(summary.github)
      }
    } catch {
      // Ignore repository summary errors if none exist.
    }
    return repos
  }

  private async searchReferences(
    id: number,
    project: string,
    req: Record<string, unknown>,
  ): Promise<unknown> {
    const query = req.query
    requireValid(
      typeof query === 'string' &&
        query.length <= MAX_REF_QUERY_CHARS &&
        !query.includes('\0') &&
        redact(query) === query,
    )
    const rawOwner = req.owner
    const rawRepo = req.repo
    const hasExplicitRepo = rawOwner !== undefined || rawRepo !== undefined
    if (hasExplicitRepo) {
      requireValid(
        typeof rawOwner === 'string' &&
          GITHUB_LOGIN.test(rawOwner) &&
          typeof rawRepo === 'string' &&
          isRepositoryName(rawRepo),
      )
    }
    if (req.handle !== undefined && req.handle !== null) {
      requireValid(isValidRepoHandle(req.handle))
    }

    const authorized = await this.authorizedGitHubRepos(id, project, req.handle)
    if (authorized.length === 0) {
      return { kind: 'ok', items: [], partialFailure: false }
    }

    let targets: GitHubRepository[]
    if (hasExplicitRepo) {
      const owner = rawOwner as string
      const repo = rawRepo as string
      const matched = authorized.find(
        (r) =>
          r.owner.toLowerCase() === owner.toLowerCase() &&
          r.repo.toLowerCase() === repo.toLowerCase(),
      )
      if (!matched) throw new PreviewError('operation_restricted')
      targets = [matched]
    } else {
      targets = authorized.slice(0, MAX_REF_REPOS)
    }

    const trimmed = query.trim()
    const results = await Promise.all(
      targets.map(async (repo): Promise<RepositoryReferenceSearchResult> => {
        const cacheKey = `${repo.owner.toLowerCase()}/${repo.repo.toLowerCase()}`
        if (trimmed === '') {
          const cached = this.recentReferences.get(cacheKey)
          if (cached && Date.now() - cached.at < REF_RECENT_CACHE_MS) {
            return cached.result
          }
        }
        try {
          const raw = await this.ctx.port.request('git.searchReferences', {
            owner: repo.owner,
            repo: repo.repo,
            query: trimmed,
          })
          const safe = sanitizeReferenceSearchResult(raw)
          if (trimmed === '' && safe.kind === 'ok') {
            this.recentReferences.delete(cacheKey)
            this.recentReferences.set(cacheKey, { at: Date.now(), result: safe })
            while (this.recentReferences.size > MAX_REF_RECENT_CACHE) {
              const oldest = this.recentReferences.keys().next().value
              if (oldest === undefined) break
              this.recentReferences.delete(oldest)
            }
          }
          return safe
        } catch {
          return { kind: 'unavailable', reason: 'failed' }
        }
      }),
    )

    const merged: RepositoryReferenceItem[] = []
    const seenUrls = new Set<string>()
    let okCount = 0
    let firstUnavailable: RepositoryReferenceUnavailableReason | null = null
    for (const res of results) {
      if (res.kind === 'ok') {
        okCount += 1
        for (const item of res.items) {
          if (seenUrls.has(item.url)) continue
          seenUrls.add(item.url)
          merged.push(item)
        }
      } else if (firstUnavailable === null) {
        firstUnavailable = res.reason
      }
    }

    if (okCount === 0 && firstUnavailable !== null) {
      return { kind: 'unavailable', reason: firstUnavailable }
    }
    merged.sort((a, b) => b.updatedAt - a.updatedAt || b.number - a.number)
    return {
      kind: 'ok',
      items: merged.slice(0, MAX_REF_ITEMS),
      partialFailure: okCount > 0 && okCount < results.length,
    }
  }

  private async workspaceStatus(id: number, project: string) {
    if (this.workspaceWatching && this.workspaceWatching.project !== project) {
      await this.unwatchWorkspace()
    }
    requireValid(!this.closed)
    this.workspaceWatching = { id, project }
    const status = await this.ctx.port.request('git.status', {
      projectPath: project,
      watcher: workspaceWatcher,
    })
    const meta = this.ctx.projectDirectory?.get(project)
    const rawRepos = Array.isArray(meta?.repositories) ? meta.repositories : null
    const gitRepos = rawRepos ? rawRepos.filter((r) => r && r.git) : []
    const isSingleRoot =
      rawRepos === null ||
      (gitRepos.length === 1 && gitRepos[0]!.source === 'root' && !gitRepos[0]!.missing)
    const multiRepo = !isSingleRoot
    const rootIsRepo = Boolean(status.repo && status.head.oid !== null)

    if (!multiRepo) {
      if (!rootIsRepo) {
        return status.stale ? { kind: 'stale' } : { kind: 'empty' }
      }
      let branchTemplate = DEFAULT_BRANCH_TEMPLATE
      let defaultWorkspace: 'inherit' | 'local' | 'worktree' = 'inherit'
      let templateFailed = false
      try {
        const settings = await this.ctx.port.request('projects.worktreeSettings', { path: project })
        branchTemplate = settings.branchTemplate || DEFAULT_BRANCH_TEMPLATE
        defaultWorkspace = settings.defaultWorkspace ?? 'inherit'
      } catch {
        templateFailed = true
      }
      return {
        kind: 'repo',
        branch: status.head.branch === null ? null : redact(status.head.branch),
        oid: status.head.oid,
        detached: status.head.detached,
        defaultBranch: status.defaultBranch ? redact(status.defaultBranch) : null,
        uncommitted: uncommittedCount(status),
        branchTemplate: redact(branchTemplate),
        defaultWorkspace,
        templateFailed,
      }
    }

    const summaryByKey = new Map<
      string,
      { branch: string | null; failed?: boolean; unborn?: boolean }
    >()
    let summaryFetchFailed = false
    try {
      const summaries = await this.ctx.port.request('git.repositories', { projectPath: project })
      for (const summary of summaries) {
        if (!summary || !hasCleanAbsolutePath(summary.root)) continue
        summaryByKey.set(repoPathKey(summary.root), {
          branch: typeof summary.branch === 'string' ? summary.branch : null,
          failed: summary.failed,
          unborn: summary.unborn,
        })
      }
    } catch {
      summaryFetchFailed = true
    }

    const candidates: Array<{
      path: string
      name: string
      source: string
      branch: string | null
      isCwd: boolean
    }> = []
    const seen = new Set<string>()
    let anyProbeFailed = summaryFetchFailed
    for (const repo of gitRepos) {
      if (repo.missing || !hasCleanAbsolutePath(repo.path)) continue
      const key = repoPathKey(repo.path)
      if (seen.has(key)) continue
      seen.add(key)

      const isRoot = sameRepoPath(repo.path, project)
      const summary = summaryByKey.get(key)
      if (isRoot && rootIsRepo) {
        // Root git.status succeeded and is non-unborn.
      } else if (isRoot && !status.stale && (!status.repo || status.head.oid === null)) {
        continue
      } else if (summary?.failed) {
        anyProbeFailed = true
        continue
      } else if (summary?.unborn) {
        continue
      } else if (isRoot && status.stale && !summary) {
        anyProbeFailed = true
        continue
      }

      const rawBranch =
        isRoot && rootIsRepo
          ? (status.head.branch ?? status.head.oid?.slice(0, 7) ?? null)
          : (summary?.branch ?? null)
      const fallbackName =
        repo.path
          .replace(/[\\/]+$/, '')
          .split(/[\\/]/)
          .pop() || repo.path
      candidates.push({
        path: repo.path,
        name: redact(repo.name && repo.name.trim() ? repo.name : fallbackName),
        source: repo.source,
        branch: rawBranch === null ? null : redact(rawBranch),
        isCwd: isRoot,
      })
    }

    if (candidates.length === 0) {
      return anyProbeFailed || status.stale ? { kind: 'stale' } : { kind: 'empty' }
    }

    let branchTemplate = DEFAULT_BRANCH_TEMPLATE
    let defaultWorkspace: 'inherit' | 'local' | 'worktree' = 'inherit'
    let defaultRepositories: 'all' | string[] | undefined
    let templateFailed = false
    try {
      const settings = await this.ctx.port.request('projects.worktreeSettings', { path: project })
      branchTemplate = settings.branchTemplate || DEFAULT_BRANCH_TEMPLATE
      defaultWorkspace = settings.defaultWorkspace ?? 'inherit'
      if (settings.repositories === 'all') {
        defaultRepositories = 'all'
      } else if (Array.isArray(settings.repositories)) {
        defaultRepositories = settings.repositories.filter((entry): entry is string =>
          hasCleanAbsolutePath(entry),
        )
      }
    } catch {
      templateFailed = true
    }

    return {
      kind: 'repo',
      branch: rootIsRepo && status.head.branch !== null ? redact(status.head.branch) : null,
      oid: rootIsRepo ? status.head.oid : null,
      detached: rootIsRepo ? status.head.detached : false,
      defaultBranch: rootIsRepo && status.defaultBranch ? redact(status.defaultBranch) : null,
      uncommitted: rootIsRepo ? uncommittedCount(status) : 0,
      branchTemplate: redact(branchTemplate),
      defaultWorkspace,
      templateFailed,
      multiRepo: true,
      plainRoot: !rootIsRepo,
      candidates,
      ...(defaultRepositories !== undefined ? { defaultRepositories } : {}),
    }
  }

  private async resolveBranchWorktreeActions(
    rawBranches: readonly { name: string; worktree?: string | null }[],
  ): Promise<
    Map<
      string,
      {
        mode: 'actions' | 'jump'
        openSessionId: string | null
        openSessionTitle: string | null
        projectPath?: string
        worktreePath?: string
        branch?: string
      }
    >
  > {
    const out = new Map<
      string,
      {
        mode: 'actions' | 'jump'
        openSessionId: string | null
        openSessionTitle: string | null
        projectPath?: string
        worktreePath?: string
        branch?: string
      }
    >()
    const withWorktree = rawBranches.filter(
      (b): b is { name: string; worktree: string } =>
        typeof b.worktree === 'string' && b.worktree.length > 0,
    )
    if (withWorktree.length === 0) return out
    let sessions: SessionSummary[] = []
    try {
      const listed = await this.ctx.port.request('sessions.list', {})
      if (Array.isArray(listed)) sessions = listed
    } catch {
      return out
    }
    for (const branch of withWorktree) {
      const resolution = resolveWorktreeBranchActions({
        branchName: branch.name,
        qualifiedWorktreeFolder: branch.worktree,
        sessions,
        hostSupportsExistingWorktree: true,
      })
      const openSessionId = resolution.openSession?.id ?? null
      const openSessionTitle =
        typeof resolution.openSession?.title === 'string' && resolution.openSession.title.trim()
          ? redact(resolution.openSession.title.trim())
          : null
      if (resolution.mode === 'actions' && resolution.newSessionTarget) {
        out.set(branch.name, {
          mode: 'actions',
          openSessionId,
          openSessionTitle,
          projectPath: resolution.newSessionTarget.projectPath,
          worktreePath: resolution.newSessionTarget.worktreePath,
          branch: redact(resolution.newSessionTarget.branch),
        })
      } else if (openSessionId !== null) {
        out.set(branch.name, {
          mode: 'jump',
          openSessionId,
          openSessionTitle,
        })
      }
    }
    return out
  }

  private async workspaceBranches(project: string, rawRepo?: unknown) {
    let targetRepo = project
    if (rawRepo !== undefined) {
      requireValid(hasCleanAbsolutePath(rawRepo))
      if (!sameRepoPath(rawRepo, project)) {
        const auth = resolveRepoAuthorization(project, this.ctx.projectDirectory)
        const key = repoPathKey(rawRepo)
        const allowed =
          !auth.missingFolders.has(key) &&
          ((auth.authorizedRepos !== null && auth.authorizedRepos.has(key)) ||
            auth.authorizedFolders.has(key))
        if (!allowed) {
          throw new PreviewError('operation_restricted')
        }
      }
      targetRepo = rawRepo
    }
    const data = await this.ctx.port.request('git.branches', { projectPath: targetRepo })
    const worktreeActions = await this.resolveBranchWorktreeActions(data.branches)
    const branches = []
    const remoteBranches = []
    let budget = LIST_BUDGET
    for (const { name, current, oid, committedAt, worktree } of data.branches) {
      budget -= name.length + 96
      if (budget < 0) break
      const worktreeAction = worktreeActions.get(name)
      branches.push({
        name: redact(name),
        current,
        oid,
        committedAt,
        inWorktree: Boolean(worktree),
        ...(worktreeAction ? { worktreeAction } : {}),
      })
    }
    for (const { name, oid, committedAt } of data.remoteBranches) {
      budget -= name.length + 96
      if (budget < 0) break
      remoteBranches.push({
        name: redact(name),
        oid,
        committedAt,
      })
    }
    return {
      branches,
      remoteBranches,
      omitted:
        data.branches.length + data.remoteBranches.length - branches.length - remoteBranches.length,
    }
  }

  private async workspaceSwitch(project: string, branch: unknown, create: unknown) {
    requireValid(
      typeof branch === 'string' &&
        typeof create === 'boolean' &&
        branchProblem(branch) === null &&
        redact(branch) === branch,
    )
    if (this.writing) {
      return { ok: false, kind: 'busy' as const, suggestWorktree: false }
    }
    this.writing = true
    let uncommitted = 0
    try {
      const before = await this.ctx.port.request('git.status', {
        projectPath: project,
        watcher: workspaceWatcher,
      })
      if (!before.repo || before.stale || before.operation || before.changes.conflicted > 0) {
        return { ok: false, kind: 'failed' as const, suggestWorktree: false }
      }
      uncommitted = uncommittedCount(before)
      const result = await this.ctx.port.request('git.switchBranch', {
        projectPath: project,
        branch,
        create,
      })
      if (this.view?.project === project) {
        const stale = this.view
        this.view = undefined
        if (this.repoScope?.workspace === project) this.repoScope = undefined
        this.ctx.emit(stale.id, {
          action: 'changed',
          project: stale.project,
          version: stale.version,
        })
      }
      const next = result.status
      return {
        ok: true,
        branch: next.head.branch === null ? null : redact(next.head.branch),
        oid: next.head.oid,
        detached: next.head.detached,
        uncommitted: uncommittedCount(next),
      }
    } catch (error) {
      const kind = switchFailureKind(error)
      return {
        ok: false,
        kind,
        suggestWorktree: kind !== 'busy' && (kind === 'localChanges' || uncommitted > 0),
      }
    } finally {
      this.writing = false
    }
  }

  private async workspaceTemplate(project: string, branchTemplate: unknown) {
    requireValid(
      typeof branchTemplate === 'string' &&
        branchTemplateProblem(branchTemplate) === null &&
        redact(branchTemplate) === branchTemplate,
    )
    const current = await this.ctx.port.request('projects.worktreeSettings', { path: project })
    const next = { ...current, branchTemplate }
    await this.ctx.port.request('projects.setWorktreeSettings', { path: project, settings: next })
    return { branchTemplate }
  }

  receive(event: HostEvent): void {
    if (event.type === 'projects.deepScanProgress') {
      const scope = this.repoScope
      if (scope && sameRepoPath(event.progress.path, scope.workspace)) {
        this.ctx.emit(scope.id, {
          action: 'deepScanProgress',
          project: scope.workspace,
          version: scope.version,
          scanId: event.progress.scanId,
          scannedDirs: event.progress.scannedDirs,
          maxDirs: event.progress.maxDirs,
          foundCount: event.progress.foundCount,
          currentDepth: event.progress.currentDepth,
          maxDepth: event.progress.maxDepth,
          done: Boolean(event.progress.done),
        })
      }
      return
    }
    if (event.type === 'git.pr') {
      const view = this.view
      if (view && sameRepoPath(event.projectPath, view.project)) {
        this.ctx.emit(view.id, {
          action: 'prChanged',
          project: view.project,
          version: view.version,
          handle: null,
        })
      }
      const scope = this.repoScope
      const activeSubrepo = scope?.activeSubrepo
      if (scope && activeSubrepo && sameRepoPath(event.projectPath, activeSubrepo.root)) {
        this.ctx.emit(scope.id, {
          action: 'prChanged',
          project: scope.workspace,
          version: scope.version,
          handle: activeSubrepo.handle,
        })
      }
      return
    }
    if (event.type !== 'git.changed') return
    const view = this.view
    if (view && event.status.projectPath === view.project) {
      if (event.status.updatedAt !== view.status.updatedAt || event.status.stale) {
        this.view = undefined
        if (this.repoScope?.workspace === view.project) this.repoScope = undefined
        this.ctx.emit(view.id, { action: 'changed', project: view.project, version: view.version })
      }
    } else if (
      !view &&
      this.repoScope &&
      !this.repoScope.rootIsRepo &&
      event.status.projectPath === this.repoScope.workspace &&
      (event.status.repo !== null || event.status.stale)
    ) {
      const scope = this.repoScope
      this.repoScope = undefined
      this.ctx.emit(scope.id, {
        action: 'changed',
        project: scope.workspace,
        version: scope.version,
      })
    }
    const scope = this.repoScope
    const activeSubrepo = scope?.activeSubrepo
    if (scope && activeSubrepo && sameRepoPath(event.status.projectPath, activeSubrepo.root)) {
      if (event.status.updatedAt !== activeSubrepo.status.updatedAt || event.status.stale) {
        const handle = activeSubrepo.handle
        scope.activeSubrepo = undefined
        this.ctx.emit(scope.id, {
          action: 'subrepoChanged',
          project: scope.workspace,
          version: scope.version,
          handle,
        })
      }
    }
    const workspace = this.workspaceWatching
    if (workspace && event.status.projectPath === workspace.project) {
      this.ctx.emit(workspace.id, { action: 'workspaceChanged', project: workspace.project })
    }
  }

  private async unwatch(): Promise<void> {
    if (!this.watching) return
    await this.ctx.port.request('git.unwatch', { projectPath: this.watching, watcher })
    this.watching = undefined
  }

  private async unwatchSubrepo(): Promise<void> {
    if (!this.subrepoWatching) return
    await this.ctx.port.request('git.unwatch', {
      projectPath: this.subrepoWatching,
      watcher: subrepoWatcher,
    })
    this.subrepoWatching = undefined
  }

  private async unwatchWorkspace(): Promise<void> {
    if (!this.workspaceWatching) return
    await this.ctx.port.request('git.unwatch', {
      projectPath: this.workspaceWatching.project,
      watcher: workspaceWatcher,
    })
    this.workspaceWatching = undefined
  }

  async close(): Promise<void> {
    this.closed = true
    this.view = undefined
    this.repoScope = undefined
    this.failureLog = undefined
    this.commitAuthors.clear()
    this.recentReferences.clear()
    this.avatars.resetRetryState()
    try {
      await this.unwatch()
      await this.unwatchSubrepo()
      await this.unwatchWorkspace()
    } catch {
      throw new PreviewError('cleanup_failed')
    }
  }
}
