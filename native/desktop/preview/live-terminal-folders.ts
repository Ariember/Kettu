// Pure helpers for multi-folder and multi-repository terminal folder selection,
// mirroring upstream `features/terminal/terminal-folders.ts` and `stores/project-repos.ts`
// without renderer dependencies. Used by both local TerminalService and outbound
// RemoteTerminalService so local and remote `+` menus share identical semantics.
import { createHash } from 'node:crypto'
import type { Project } from '@shared/agent-host'
import type { ProjectRepositorySource } from '@shared/git'
import type { Platform } from '@shared/platform'
import { redactTerminalText } from './live-terminal-screen'

export interface TerminalFolderCandidate {
  /** Deterministic opaque key sent over the wire for `create` (`folderKey`). */
  key: string
  /** Absolute path on the host (never serialized verbatim over the wire). */
  path: string
  /** Display name (repository name or folder basename). */
  name: string
  /** Relative subpath inside project or compact external path (`~/...`). */
  hint: string
  source: ProjectRepositorySource
  /** True when this folder matches the current session's active workspace. */
  isCurrent: boolean
  /** Registered project folder path to pass as `projectPath` to `terminals.create`. */
  targetProjectPath: string
  /** Optional relative subfolder inside `targetProjectPath` for `terminals.create`. */
  relativeFolder?: string
}

export interface WireTerminalFolderOption {
  key: string
  name: string
  hint: string
  source: ProjectRepositorySource
  isCurrent: boolean
}

export interface ResolvedTerminalFolders {
  /** Authoritative multi-folder/multi-repo candidates; empty for single-folder or linked worktrees. */
  candidates: TerminalFolderCandidate[]
  /** Projected wire options safe to send to GPUI. */
  options: WireTerminalFolderOption[]
  /** All non-missing registered roots allowed for this session's terminals (always includes `workspace`). */
  allowedRoots: string[]
}

const FOLDER_KEY_RE = /^[a-f0-9]{16}$/

export const IGNORED_SUBFOLDERS: ReadonlySet<string> = new Set([
  '.git',
  'node_modules',
  'target',
  'dist',
  'out',
  '.next',
  '.nuxt',
  '__pycache__',
])

export const MAX_LIST_FOLDERS = 24
const MAX_LABEL_CHARS = 128

function isWindowsStylePath(value: string, platform: Platform): boolean {
  return platform === 'win32' || value.includes('\\') || /^[A-Za-z]:\//.test(value)
}

export function normalizeFolderPathKey(value: string, platform: Platform): string {
  const windows = isWindowsStylePath(value, platform)
  let slashed = value.replace(/\\/g, '/')
  if (slashed.length > 1 && !/^[A-Za-z]:\/$/.test(slashed)) {
    slashed = slashed.replace(/\/+$/, '')
  }
  return windows ? slashed.toLowerCase() : slashed
}

export function sameFolderPath(
  a: string | null | undefined,
  b: string | null | undefined,
  platform: Platform,
): boolean {
  if (!a || !b) return false
  return normalizeFolderPathKey(a, platform) === normalizeFolderPathKey(b, platform)
}

export function isFolderWithin(target: string, root: string, platform: Platform): boolean {
  const targetKey = normalizeFolderPathKey(target, platform)
  const rootKey = normalizeFolderPathKey(root, platform)
  if (targetKey === rootKey) return true
  const prefix = rootKey.endsWith('/') ? rootKey : `${rootKey}/`
  return targetKey.startsWith(prefix)
}

export function folderBasename(value: string): string {
  const trimmed = value.replace(/[\\/]+$/, '')
  if (!trimmed) return value
  const slash = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return slash >= 0 ? trimmed.slice(slash + 1) : trimmed
}

export function compactDisplayPath(value: string): string {
  const unixHome = /^\/(?:Users|home)\/[^/]+(\/.*)?$/.exec(value)
  if (unixHome) return `~${unixHome[1] ?? ''}`
  const winHome = /^[A-Za-z]:\\Users\\[^\\]+(\\.*)?$/i.exec(value)
  if (winHome) return `~${(winHome[1] ?? '').replace(/\\/g, '/')}`
  const winSlashHome = /^[A-Za-z]:\/Users\/[^/]+(\/.*)?$/i.exec(value)
  if (winSlashHome) return `~${winSlashHome[1] ?? ''}`
  return value
}

function relativeSubpath(root: string, target: string, platform: Platform): string | null {
  if (!isFolderWithin(target, root, platform) || sameFolderPath(target, root, platform)) return null
  const rawRoot = root.replace(/\\/g, '/').replace(/\/+$/, '')
  const rawTarget = target.replace(/\\/g, '/').replace(/\/+$/, '')
  const rel = rawTarget.slice(rawRoot.length).replace(/^\/+/, '')
  return rel || null
}

function sanitizeLabel(value: string, fallback: string): string {
  const cleaned = redactTerminalText(value)
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, ' ')
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/\s+/g, ' ')
    .trim()
  if (!cleaned) return fallback
  const chars = Array.from(cleaned)
  return chars.length <= MAX_LABEL_CHARS ? cleaned : chars.slice(0, MAX_LABEL_CHARS).join('')
}

function projectFoldersList(
  project: Pick<Project, 'path' | 'folders'>,
  platform: Platform,
): string[] {
  const result: string[] = []
  const seen = new Set<string>()
  const push = (folder: unknown) => {
    if (typeof folder !== 'string' || !folder.trim()) return
    const key = normalizeFolderPathKey(folder, platform)
    if (seen.has(key)) return
    seen.add(key)
    result.push(folder)
  }
  push(project.path)
  if (Array.isArray(project.folders)) {
    for (const folder of project.folders) push(folder)
  }
  return result
}

function isProjectFolderMissing(
  project: Pick<Project, 'path' | 'missing' | 'missingFolders'>,
  folder: string,
  platform: Platform,
): boolean {
  if (sameFolderPath(folder, project.path, platform)) return Boolean(project.missing)
  return (
    Array.isArray(project.missingFolders) &&
    project.missingFolders.some(
      (missing) => typeof missing === 'string' && sameFolderPath(missing, folder, platform),
    )
  )
}

function findMatchingProject(
  projects: readonly Project[],
  workspace: string,
  baseProject: string,
  platform: Platform,
): Project | undefined {
  // Prefer an exact match on workspace or baseProject, then associated folders/repositories,
  // then deepest containing project root.
  for (const target of [workspace, baseProject]) {
    if (!target) continue
    const exact = projects.find(
      (project) =>
        project &&
        typeof project.path === 'string' &&
        !project.archivedAt &&
        sameFolderPath(project.path, target, platform),
    )
    if (exact) return exact
  }
  for (const target of [workspace, baseProject]) {
    if (!target) continue
    const associated = projects.find((project) => {
      if (!project || typeof project.path !== 'string' || project.archivedAt) return false
      if (projectFoldersList(project, platform).some((f) => sameFolderPath(f, target, platform))) {
        return true
      }
      return (
        Array.isArray(project.repositories) &&
        project.repositories.some(
          (repo) =>
            repo && typeof repo.path === 'string' && sameFolderPath(repo.path, target, platform),
        )
      )
    })
    if (associated) return associated
  }
  let best: { project: Project; len: number } | undefined
  for (const project of projects) {
    if (!project || typeof project.path !== 'string' || project.archivedAt) continue
    for (const root of projectFoldersList(project, platform)) {
      if (!isFolderWithin(workspace, root, platform)) continue
      const len = normalizeFolderPathKey(root, platform).length
      if (!best || len > best.len) best = { project, len }
    }
  }
  return best?.project
}

function makeFolderKey(
  source: ProjectRepositorySource,
  folderPath: string,
  platform: Platform,
): string {
  return createHash('sha256')
    .update(`${source}\0${normalizeFolderPathKey(folderPath, platform)}`)
    .digest('hex')
    .slice(0, 16)
}

export function parseFolderKey(raw: unknown): string | undefined {
  if (raw === undefined || raw === null) return undefined
  if (typeof raw !== 'string' || !FOLDER_KEY_RE.test(raw)) return ''
  return raw
}

/**
 * Resolves multi-folder / multi-repo terminal targets for `workspace` against the host's
 * `projects.list`, matching upstream `terminalFolderOptions`:
 * - Linked worktree sessions outside the project's known roots stay strictly single-root.
 * - Single-folder single-repo projects return empty `options`.
 * - Multi-folder / multi-repo projects return root + discovered sub-repos + added folders.
 */
export function resolveTerminalFolders(
  workspace: string,
  baseProject: string,
  projects: readonly Project[],
  platform: Platform,
): ResolvedTerminalFolders {
  const single: ResolvedTerminalFolders = {
    candidates: [],
    options: [],
    allowedRoots: [workspace],
  }
  if (!Array.isArray(projects) || projects.length === 0) return single
  const project = findMatchingProject(projects, workspace, baseProject, platform)
  if (!project) return single

  const registeredFolders = projectFoldersList(project, platform)
  const repoPaths = Array.isArray(project.repositories)
    ? project.repositories
        .filter((repo) => repo && typeof repo.path === 'string' && repo.path.trim().length > 0)
        .map((repo) => repo.path)
    : []
  const knownRoots = [...registeredFolders, ...repoPaths]

  // Linked worktree sessions live outside the project's registered folders and discovered repos:
  // keep them strictly single-root so terminals stay inside the worktree.
  if (!knownRoots.some((root) => isFolderWithin(workspace, root, platform))) {
    return single
  }

  const rawCandidates: { path: string; name: string; source: ProjectRepositorySource }[] = []
  const seen = new Set<string>()
  const add = (folderPath: string, name: string, source: ProjectRepositorySource) => {
    const key = normalizeFolderPathKey(folderPath, platform)
    if (seen.has(key)) return
    seen.add(key)
    rawCandidates.push({
      path: folderPath,
      name: sanitizeLabel(name || folderBasename(folderPath), 'folder'),
      source,
    })
  }

  if (!isProjectFolderMissing(project, project.path, platform)) {
    add(project.path, folderBasename(project.path), 'root')
  }
  if (Array.isArray(project.repositories)) {
    for (const repo of project.repositories) {
      if (!repo || typeof repo.path !== 'string' || !repo.path.trim()) continue
      if (repo.source !== 'discovered' || repo.missing) continue
      add(repo.path, typeof repo.name === 'string' ? repo.name : '', 'discovered')
    }
  }
  for (const folder of registeredFolders) {
    if (sameFolderPath(folder, project.path, platform)) continue
    if (isProjectFolderMissing(project, folder, platform)) continue
    add(folder, folderBasename(folder), 'added')
  }

  const allowedRoots: string[] = []
  const seenRoots = new Set<string>()
  const addAllowedRoot = (root: string) => {
    const key = normalizeFolderPathKey(root, platform)
    if (seenRoots.has(key)) return
    seenRoots.add(key)
    allowedRoots.push(root)
  }
  addAllowedRoot(workspace)
  for (const folder of registeredFolders) {
    if (!isProjectFolderMissing(project, folder, platform)) {
      addAllowedRoot(folder)
    }
  }

  if (rawCandidates.length <= 1) {
    return { candidates: [], options: [], allowedRoots }
  }

  const candidates: TerminalFolderCandidate[] = rawCandidates.map((item) => {
    const isCurrent = sameFolderPath(item.path, workspace, platform)
    const relFromProject =
      item.source === 'root' || sameFolderPath(item.path, project.path, platform)
        ? null
        : relativeSubpath(project.path, item.path, platform)
    const rawHint =
      item.source === 'root' || sameFolderPath(item.path, project.path, platform)
        ? compactDisplayPath(item.path)
        : (relFromProject ?? compactDisplayPath(item.path))
    const hint = sanitizeLabel(rawHint, '')

    // Prefer opening via `folder` inside `workspace` when inside current workspace; otherwise,
    // if `item` is a discovered sub-repo inside a registered project root, target that registered
    // root + relative subpath so ProjectRegistry always authorizes the cwd cleanly.
    const insideCurrent = !isCurrent ? relativeSubpath(workspace, item.path, platform) : null
    let targetProjectPath: string
    let relativeFolder: string | undefined
    if (insideCurrent) {
      targetProjectPath = workspace
      relativeFolder = insideCurrent
    } else if (item.source === 'discovered') {
      const parentRoot = registeredFolders.find(
        (root) =>
          !isProjectFolderMissing(project, root, platform) &&
          isFolderWithin(item.path, root, platform),
      )
      const relFromParent = parentRoot ? relativeSubpath(parentRoot, item.path, platform) : null
      if (parentRoot && relFromParent) {
        targetProjectPath = parentRoot
        relativeFolder = relFromParent
      } else {
        targetProjectPath = item.path
      }
    } else {
      targetProjectPath = item.path
    }
    addAllowedRoot(targetProjectPath)

    return {
      key: makeFolderKey(item.source, item.path, platform),
      path: item.path,
      name: item.name,
      hint,
      source: item.source,
      isCurrent,
      targetProjectPath,
      ...(relativeFolder ? { relativeFolder } : {}),
    }
  })

  const options: WireTerminalFolderOption[] = candidates.map(
    ({ key, name, hint, source, isCurrent }) => ({
      key,
      name,
      hint,
      source,
      isCurrent,
    }),
  )

  return { candidates, options, allowedRoots }
}
