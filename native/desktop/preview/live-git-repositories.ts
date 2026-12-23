import { randomBytes } from 'node:crypto'
import type { ChangedFile, GitHubRepository, GitStatus, RepositorySummary } from '@shared/git'
import { redactLogText as redact } from '@shared/log/process-log'
import { createPrViewState, sanitizeGitHubRepo, type PrViewState } from './live-git-pr'
import type { ProjectDirectory } from './live-projects'
import { PreviewError } from './protocol'

const MAX_REPOSITORIES = 128
const REPOSITORY_BUDGET = 256 * 1024
const HANDLE_RE = /^[0-9a-f]{32}$/

export interface RepoHandleEntry {
  handle: string
  root: string
  name: string
  location: string | null
  source: 'discovered' | 'added'
}

export interface ActiveSubRepo {
  handle: string
  root: string
  name: string
  location: string | null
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

export function createActiveSubRepo(entry: RepoHandleEntry, status: GitStatus): ActiveSubRepo {
  return {
    handle: entry.handle,
    root: entry.root,
    name: entry.name,
    location: entry.location,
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
}

export interface RepoScope {
  id: number
  workspace: string
  version: number
  rootIsRepo: boolean
  rootRepoRoot: string | null
  handles: Map<string, RepoHandleEntry>
  githubRepos: GitHubRepository[]
  activeSubrepo?: ActiveSubRepo
}

export interface SafeRepositoryEntry {
  handle: string | null
  name: string
  location: string | null
  source: 'root' | 'discovered' | 'added'
  isRoot: boolean
  branch: string | null
  upstream: string | null
  ahead: number
  behind: number
  changed: number
  unborn: boolean
  failed: boolean
  github: GitHubRepository | null
}

export interface SafeRepositoriesPayload {
  rootIsRepo: boolean
  showSwitcher: boolean
  repositories: SafeRepositoryEntry[]
  omitted: number
}

export function normalizeRepoPath(value: string): string {
  const slashes = value.replaceAll('\\', '/')
  if (/^[A-Za-z]:\/+$/.test(slashes)) return `${slashes[0]}:/`
  if (/^\/+$/.test(slashes)) return '/'
  return slashes.replace(/\/+$/, '')
}

export function repoPathKey(value: string): string {
  const norm = normalizeRepoPath(value)
  return /^[A-Za-z]:\//.test(norm) ? norm.toLowerCase() : norm
}

export function sameRepoPath(a: string, b: string): boolean {
  const normA = normalizeRepoPath(a)
  const normB = normalizeRepoPath(b)
  if (!normA || !normB) return false
  const isWin = /^[A-Za-z]:\//.test(normA) || /^[A-Za-z]:\//.test(normB)
  return isWin ? normA.toLowerCase() === normB.toLowerCase() : normA === normB
}

export function hasCleanAbsolutePath(value: unknown): value is string {
  if (typeof value !== 'string' || !value || value.includes('\0')) return false
  const norm = value.replaceAll('\\', '/')
  const isAbs = norm.startsWith('/') || /^[A-Za-z]:\//.test(norm)
  if (!isAbs) return false
  const segments = norm.split('/')
  return !segments.some((segment) => segment === '..' || segment === '.')
}

export function relativeSubrepoLocation(workspace: string, repoRoot: string): string | null {
  if (!hasCleanAbsolutePath(workspace) || !hasCleanAbsolutePath(repoRoot)) return null
  const baseNorm = normalizeRepoPath(workspace)
  const targetNorm = normalizeRepoPath(repoRoot)
  if (!baseNorm || !targetNorm) return null
  const isWin = /^[A-Za-z]:\//.test(baseNorm) || /^[A-Za-z]:\//.test(targetNorm)
  const eq = (a: string, b: string) => (isWin ? a.toLowerCase() === b.toLowerCase() : a === b)
  if (eq(baseNorm, targetNorm)) return null
  const prefix = baseNorm.endsWith('/') ? baseNorm : `${baseNorm}/`
  if (targetNorm.length <= prefix.length || !eq(targetNorm.slice(0, prefix.length), prefix)) {
    return null
  }
  const rel = targetNorm.slice(prefix.length)
  if (!rel || rel.startsWith('/') || rel.split('/').some((s) => !s || s === '.' || s === '..')) {
    return null
  }
  return rel
}

export function isValidRepoHandle(value: unknown): value is string {
  return typeof value === 'string' && HANDLE_RE.test(value)
}

export function createRepoScope(
  id: number,
  workspace: string,
  version: number,
  rootIsRepo: boolean,
  rootRepoRoot: string | null,
): RepoScope {
  return {
    id,
    workspace,
    version,
    rootIsRepo,
    rootRepoRoot,
    handles: new Map(),
    githubRepos: [],
  }
}

interface AuthorizationContext {
  // Undefined when projectDirectory has no entry for this workspace (e.g. a worktree)
  // or when projectDirectory is absent.
  isRegisteredProject: boolean
  // Defined when the host's Project.repositories list is populated on this project.
  authorizedRepos: Set<string> | null
  // Authorized external added folders when Project.repositories is not populated yet.
  authorizedFolders: Set<string>
  missingFolders: Set<string>
}

export function resolveRepoAuthorization(
  workspace: string,
  projectDirectory?: ProjectDirectory,
): AuthorizationContext {
  const project = projectDirectory?.get(workspace)
  if (!project) {
    return {
      isRegisteredProject: false,
      authorizedRepos: null,
      authorizedFolders: new Set(),
      missingFolders: new Set(),
    }
  }
  if (project.missing || (project.archivedAt !== undefined && project.archivedAt !== null)) {
    throw new PreviewError('operation_restricted')
  }
  const missingFolders = new Set(
    (project.missingFolders ?? [])
      .filter((folder) => hasCleanAbsolutePath(folder))
      .map((folder) => repoPathKey(folder)),
  )
  const authorizedFolders = new Set(
    (project.folders ?? [])
      .filter((folder) => hasCleanAbsolutePath(folder))
      .map((folder) => repoPathKey(folder))
      .filter((key) => !missingFolders.has(key)),
  )
  let authorizedRepos: Set<string> | null = null
  if (Array.isArray(project.repositories)) {
    authorizedRepos = new Set()
    for (const item of project.repositories) {
      if (!item || !item.git || item.missing || !hasCleanAbsolutePath(item.path)) continue
      const key = repoPathKey(item.path)
      if (!missingFolders.has(key)) {
        authorizedRepos.add(key)
      }
    }
  }
  return {
    isRegisteredProject: true,
    authorizedRepos,
    authorizedFolders,
    missingFolders,
  }
}

export function isSubrepoStillAuthorized(
  workspace: string,
  entry: RepoHandleEntry,
  projectDirectory?: ProjectDirectory,
): boolean {
  if (!hasCleanAbsolutePath(entry.root)) return false
  let auth: AuthorizationContext
  try {
    auth = resolveRepoAuthorization(workspace, projectDirectory)
  } catch {
    return false
  }
  const key = repoPathKey(entry.root)
  if (auth.missingFolders.has(key)) return false
  const insideWorkspace = relativeSubrepoLocation(workspace, entry.root) !== null
  if (!auth.isRegisteredProject) {
    // Worktrees and unregistered workspaces can only inspect discovered repos inside the workspace.
    return entry.source === 'discovered' && insideWorkspace
  }
  if (auth.authorizedRepos !== null) {
    if (!auth.authorizedRepos.has(key)) return false
    return entry.source === 'added' || insideWorkspace
  }
  if (entry.source === 'added') {
    return insideWorkspace || auth.authorizedFolders.has(key)
  }
  return insideWorkspace
}

function safeName(rawName: unknown, fallback: string): string {
  const base = typeof rawName === 'string' && rawName.trim() ? rawName.trim() : fallback
  return redact(base).slice(0, 120) || fallback
}

function safeCount(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? Math.floor(value) : 0
}

export function projectRepositoriesForPane(
  scope: RepoScope,
  summaries: RepositorySummary[],
  projectDirectory?: ProjectDirectory,
): SafeRepositoriesPayload {
  const auth = resolveRepoAuthorization(scope.workspace, projectDirectory)
  const existingByKey = new Map<string, string>()
  for (const entry of scope.handles.values()) {
    existingByKey.set(repoPathKey(entry.root), entry.handle)
  }

  const nextHandles = new Map<string, RepoHandleEntry>()
  const nextGithubRepos: GitHubRepository[] = []
  const seenGithub = new Set<string>()
  const recordGithub = (raw: RepositorySummary['github']) => {
    const safe = sanitizeGitHubRepo(raw)
    if (!safe) return null
    const key = `${safe.owner.toLowerCase()}/${safe.repo.toLowerCase()}`
    if (!seenGithub.has(key)) {
      seenGithub.add(key)
      nextGithubRepos.push(safe)
    }
    return safe
  }
  const seen = new Set<string>()
  const repositories: SafeRepositoryEntry[] = []
  let budget = REPOSITORY_BUDGET
  let validCount = 0

  for (const item of summaries) {
    if (!item || typeof item !== 'object' || !hasCleanAbsolutePath(item.root)) continue
    if (item.source !== 'root' && item.source !== 'discovered' && item.source !== 'added') {
      continue
    }
    const key = repoPathKey(item.root)
    if (seen.has(key)) continue

    const matchesWorkspace = sameRepoPath(item.root, scope.workspace)
    const matchesRootRepo =
      scope.rootRepoRoot !== null && sameRepoPath(item.root, scope.rootRepoRoot)
    const isRoot = scope.rootIsRepo && (matchesWorkspace || matchesRootRepo)

    if (!isRoot) {
      // Never expose the workspace root or its enclosing root repo as a sub-repo handle.
      if (matchesWorkspace || matchesRootRepo || item.source === 'root') continue
      if (auth.missingFolders.has(key)) continue
      const relLocation = relativeSubrepoLocation(scope.workspace, item.root)
      if (!auth.isRegisteredProject) {
        if (item.source !== 'discovered' || relLocation === null) continue
      } else if (auth.authorizedRepos !== null) {
        if (!auth.authorizedRepos.has(key)) continue
        if (item.source !== 'added' && relLocation === null) continue
      } else if (item.source === 'added') {
        if (relLocation === null && !auth.authorizedFolders.has(key)) continue
      } else if (relLocation === null) {
        continue
      }

      seen.add(key)
      validCount += 1
      const location = relLocation === null ? null : redact(relLocation)
      const name = safeName(item.name, location ?? 'repository')
      const branch = typeof item.branch === 'string' && item.branch ? redact(item.branch) : null
      const upstream =
        typeof item.upstream === 'string' && item.upstream ? redact(item.upstream) : null

      budget -=
        name.length +
        (location?.length ?? 0) +
        (branch?.length ?? 0) +
        (upstream?.length ?? 0) +
        128
      if (repositories.length >= MAX_REPOSITORIES || budget < 0) continue

      const handle = existingByKey.get(key) ?? randomBytes(16).toString('hex')
      const github = recordGithub(item.github)
      nextHandles.set(handle, {
        handle,
        root: item.root,
        name,
        location,
        source: item.source,
      })
      repositories.push({
        handle,
        name,
        location,
        source: item.source,
        isRoot: false,
        branch,
        upstream,
        ahead: safeCount(item.ahead),
        behind: safeCount(item.behind),
        changed: safeCount(item.changed),
        unborn: Boolean(item.unborn),
        failed: Boolean(item.failed),
        github,
      })
      continue
    }

    seen.add(key)
    validCount += 1
    const name = safeName(item.name, 'root')
    const branch = typeof item.branch === 'string' && item.branch ? redact(item.branch) : null
    const upstream =
      typeof item.upstream === 'string' && item.upstream ? redact(item.upstream) : null
    const github = recordGithub(item.github)

    budget -= name.length + (branch?.length ?? 0) + (upstream?.length ?? 0) + 128
    if (repositories.length >= MAX_REPOSITORIES || budget < 0) continue

    repositories.push({
      handle: null,
      name,
      location: null,
      source: 'root',
      isRoot: true,
      branch,
      upstream,
      ahead: safeCount(item.ahead),
      behind: safeCount(item.behind),
      changed: safeCount(item.changed),
      unborn: Boolean(item.unborn),
      failed: Boolean(item.failed),
      github,
    })
  }

  scope.handles = nextHandles
  scope.githubRepos = nextGithubRepos
  if (scope.activeSubrepo && !nextHandles.has(scope.activeSubrepo.handle)) {
    scope.activeSubrepo = undefined
  }

  const subrepoCount = repositories.filter((entry) => !entry.isRoot).length
  const showSwitcher = subrepoCount >= 1
  return {
    rootIsRepo: scope.rootIsRepo,
    showSwitcher,
    repositories,
    omitted: Math.max(0, validCount - repositories.length),
  }
}

export function subrepoStatusForPane(
  entry: RepoHandleEntry,
  status: GitStatus,
  list: { files: ChangedFile[]; omitted: number },
  extras: {
    remote: {
      name: string
      provider: 'github' | 'gitlab' | null
      webUrl?: string
      github?: GitHubRepository
    } | null
    push: unknown
  },
) {
  const { head, operation, upstream, base, changes, commits } = status
  return {
    kind: 'repo' as const,
    handle: entry.handle,
    name: entry.name,
    location: entry.location,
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
    remote: extras.remote,
    push: extras.push,
    lastFetchedAt: typeof status.lastFetchedAt === 'number' ? status.lastFetchedAt : null,
    operation: operation?.kind ?? null,
    conflicts: changes.conflicted,
    tracked: (changes.staged ?? 0) + (changes.unstaged ?? 0),
    untracked: changes.untracked ?? 0,
    insertions: changes.insertions,
    deletions: changes.deletions,
    commits: commits.map(({ subject, oid, pushed }) => ({
      subject: redact(subject),
      oid,
      pushed,
    })),
    ...list,
  }
}
