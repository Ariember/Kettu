// Multi-repository task-folder layout, repository selection, non-repo entry sharing,
// and safe container cleanup for worktree sessions.

import path from 'node:path'
import { WORKTREE_DEFAULT_REPO_LIMIT } from '@shared/git'
import type { HostTargetProject } from '@shared/host-dispatch'
import type { Platform } from '@shared/platform'
import { folderName, isInside, pathKey, samePath } from '../paths'
import { folderNameFor, insideRoot } from './names'
import {
  nativeCountContainerExtraFiles,
  nativeErrnoError,
  nativeRemoveContainerSafely,
  nativeSharePlainEntries,
} from './native'

export const TASK_FOLDER_CONCURRENCY = 4
const MAX_PROJECT_PREFIX = 24

const api = (platform: Platform): path.PlatformPath =>
  platform === 'win32' ? path.win32 : path.posix

function foldSegment(segment: string, platform: Platform): string {
  return platform === 'win32' ? segment.toLowerCase() : segment
}

function splitPath(value: string, platform: Platform): { root: string; segments: string[] } {
  const p = api(platform)
  const resolved = p.resolve(value)
  const parsed = p.parse(resolved)
  const rest = resolved.slice(parsed.root.length)
  const sep = platform === 'win32' ? /[\\/]+/ : /\/+/
  const segments = rest.split(sep).filter(Boolean)
  return { root: parsed.root, segments }
}

/**
 * Safe single-component container folder name: `<projectName>-<branchSlug>-<hash>`.
 * Reuses `folderNameFor` so branch names remain collision-free and safe on every platform.
 */
export function taskFolderNameFor(projectName: string, branch: string, platform: Platform): string {
  const branchPart = folderNameFor(branch, platform)
  const unsafe = platform === 'win32' ? /[^A-Za-z0-9_-]+/g : /[^A-Za-z0-9._-]+/g
  const trim = (value: string): string => value.replace(/^[.-]+|[.-]+$/g, '')
  const projectPart = trim(
    trim(projectName.replace(unsafe, '-').replace(/-+/g, '-')).slice(0, MAX_PROJECT_PREFIX),
  )
  return projectPart === '' ? branchPart : `${projectPart}-${branchPart}`
}

/**
 * Finds the lowest common ancestor directory of `paths`, or `null` when paths have no common root
 * (for example, different drive letters or UNC shares on Windows).
 */
export function lowestCommonAncestor(paths: readonly string[], platform: Platform): string | null {
  if (paths.length === 0) return null
  const p = api(platform)
  const split = paths.map((value) => splitPath(value, platform))
  const first = split[0]!
  const firstRootKey = foldSegment(first.root, platform)
  if (!first.root) return null
  for (let i = 1; i < split.length; i++) {
    if (foldSegment(split[i]!.root, platform) !== firstRootKey) return null
  }
  const common: string[] = []
  const minLen = Math.min(...split.map((item) => item.segments.length))
  for (let idx = 0; idx < minLen; idx++) {
    const candidate = first.segments[idx]!
    const key = foldSegment(candidate, platform)
    if (split.every((item) => foldSegment(item.segments[idx]!, platform) === key)) {
      common.push(candidate)
    } else {
      break
    }
  }
  return common.length === 0 ? first.root : p.join(first.root, ...common)
}

export interface TaskFolderLayoutInput {
  containerRoot: string
  projectRoot: string
  sessionCwd: string
  repositories: readonly string[]
  platform: Platform
}

export interface TaskFolderLayout {
  mode: 'relative' | 'flat'
  commonRoot: string | null
  containerRoot: string
  projectRoot: string
  cwd: string
  repositories: { repo: string; path: string }[]
}

function uniqueFlatName(desired: string, used: Set<string>, platform: Platform): string {
  const base = desired.replace(/[\\/]+/g, '-').trim() || 'repo'
  const fold = (value: string): string =>
    platform === 'win32' || platform === 'darwin' ? value.toLowerCase() : value
  for (let n = 1; ; n++) {
    const candidate = n === 1 ? base : `${base}-${n}`
    const key = fold(candidate)
    if (!used.has(key)) {
      used.add(key)
      return candidate
    }
  }
}

/**
 * Computes where the project root, session cwd, and each selected repository live inside
 * `containerRoot`. Mirrors the relative directory layout under the lowest common ancestor when a
 * common root exists; falls back to unique basename folders on cross-root layouts (such as Windows
 * drives), while preserving nested paths inside `projectRoot`.
 */
export function computeTaskFolderLayout(input: TaskFolderLayoutInput): TaskFolderLayout {
  const { platform } = input
  const p = api(platform)
  const containerRoot = p.resolve(input.containerRoot)
  const projectRoot = p.resolve(input.projectRoot)
  const sessionCwd = p.resolve(input.sessionCwd)
  const repos = input.repositories.map((repo) => p.resolve(repo))

  const allPaths = [projectRoot, sessionCwd, ...repos]
  const commonRoot = lowestCommonAncestor(allPaths, platform)

  if (commonRoot !== null) {
    const mapRelative = (source: string): string => {
      const rel = p.relative(commonRoot, source)
      if (rel === '') return containerRoot
      const target = p.join(containerRoot, rel)
      if (!insideRoot(containerRoot, target, platform)) {
        throw new Error(`Mapped task folder path escapes container: ${target}`)
      }
      return target
    }
    return {
      mode: 'relative',
      commonRoot,
      containerRoot,
      projectRoot: mapRelative(projectRoot),
      cwd: mapRelative(sessionCwd),
      repositories: repos.map((repo) => ({ repo, path: mapRelative(repo) })),
    }
  }

  // Cross-root fallback (e.g. C:\workspace and D:\extra): flatten top-level roots with unique
  // basenames while preserving relative nesting for paths inside `projectRoot`.
  const used = new Set<string>()
  const assigned = new Map<string, string>()

  const projectBase = uniqueFlatName(folderName(projectRoot, platform), used, platform)
  const mappedProjectRoot = p.join(containerRoot, projectBase)
  assigned.set(pathKey(projectRoot, platform), mappedProjectRoot)

  const mapFlat = (source: string): string => {
    const key = pathKey(source, platform)
    const existing = assigned.get(key)
    if (existing) return existing
    if (isInside(source, projectRoot, platform)) {
      const rel = p.relative(projectRoot, source)
      const target = p.join(mappedProjectRoot, rel)
      assigned.set(key, target)
      return target
    }
    const name = uniqueFlatName(folderName(source, platform), used, platform)
    const target = p.join(containerRoot, name)
    assigned.set(key, target)
    return target
  }

  const mappedCwd = mapFlat(sessionCwd)
  const mappedRepos = repos.map((repo) => ({ repo, path: mapFlat(repo) }))
  return {
    mode: 'flat',
    commonRoot: null,
    containerRoot,
    projectRoot: mappedProjectRoot,
    cwd: mappedCwd,
    repositories: mappedRepos,
  }
}

export interface AddRepositoryPathInput {
  containerRoot: string
  projectRoot: string
  sessionCwd: string
  existingCwd: string
  existingRepos: readonly { repo: string; path: string }[]
  newRepo: string
  platform: Platform
}

/**
 * Resolves the target worktree path inside an existing task folder when adding a repository at
 * runtime. Restores the original relative layout when the added repository shares the inferred
 * ancestor of the task folder, otherwise allocates a unique basename folder inside `containerRoot`.
 */
export function resolveAddedRepositoryPath(input: AddRepositoryPathInput): string {
  const { platform } = input
  const p = api(platform)
  const containerRoot = p.resolve(input.containerRoot)
  const newRepo = p.resolve(input.newRepo)

  // Try to infer the original common ancestor from existing mappings inside the container.
  const anchors: { source: string; target: string }[] = [
    { source: p.resolve(input.sessionCwd), target: p.resolve(input.existingCwd) },
    ...input.existingRepos.map((entry) => ({
      source: p.resolve(entry.repo),
      target: p.resolve(entry.path),
    })),
  ]

  const occupiedKeys = new Set<string>(
    input.existingRepos.map((entry) => pathKey(entry.path, platform)),
  )

  for (const anchor of anchors) {
    const inferred = inferCommonRoot(anchor.source, anchor.target, containerRoot, platform)
    if (inferred === null) continue
    if (samePath(newRepo, inferred, platform) || !isInside(newRepo, inferred, platform)) continue
    const rel = p.relative(inferred, newRepo)
    if (!rel || rel.startsWith('..') || p.isAbsolute(rel)) continue
    const candidate = p.join(containerRoot, rel)
    if (!insideRoot(containerRoot, candidate, platform)) continue
    if (!occupiedKeys.has(pathKey(candidate, platform))) return candidate
  }

  // Fallback: allocate a unique top-level folder under `containerRoot`.
  const usedNames = new Set<string>()
  const fold = (value: string): string =>
    platform === 'win32' || platform === 'darwin' ? value.toLowerCase() : value
  for (const target of [input.existingCwd, ...input.existingRepos.map((r) => r.path)]) {
    if (!insideRoot(containerRoot, target, platform)) continue
    const rel = p.relative(containerRoot, target)
    const firstSegment = rel.split(/[\\/]/)[0]
    if (firstSegment) usedNames.add(fold(firstSegment))
  }
  const name = uniqueFlatName(folderName(newRepo, platform), usedNames, platform)
  return p.join(containerRoot, name)
}

function inferCommonRoot(
  source: string,
  target: string,
  containerRoot: string,
  platform: Platform,
): string | null {
  const p = api(platform)
  if (samePath(target, containerRoot, platform)) return source
  if (!insideRoot(containerRoot, target, platform)) return null
  const rel = p.relative(containerRoot, target)
  const relParts = rel.split(/[\\/]/).filter(Boolean)
  const srcSplit = splitPath(source, platform)
  if (relParts.length === 0 || relParts.length > srcSplit.segments.length) return null
  const offset = srcSplit.segments.length - relParts.length
  for (let i = 0; i < relParts.length; i++) {
    if (
      foldSegment(srcSplit.segments[offset + i]!, platform) !== foldSegment(relParts[i]!, platform)
    ) {
      return null
    }
  }
  const prefix = srcSplit.segments.slice(0, offset)
  return prefix.length === 0 ? srcSplit.root : p.join(srcSplit.root, ...prefix)
}

function stripTrailingRelative(
  target: string,
  relPath: string,
  containerRoot: string,
  platform: Platform,
): string | null {
  const p = api(platform)
  const relParts = relPath.split(/[\\/]/).filter(Boolean)
  if (relParts.length === 0) {
    return samePath(target, containerRoot, platform) || insideRoot(containerRoot, target, platform)
      ? target
      : null
  }
  const targetSplit = splitPath(target, platform)
  if (relParts.length > targetSplit.segments.length) return null
  const offset = targetSplit.segments.length - relParts.length
  for (let i = 0; i < relParts.length; i++) {
    if (
      foldSegment(targetSplit.segments[offset + i]!, platform) !==
      foldSegment(relParts[i]!, platform)
    ) {
      return null
    }
  }
  const prefix = targetSplit.segments.slice(0, offset)
  const candidate = prefix.length === 0 ? targetSplit.root : p.join(targetSplit.root, ...prefix)
  return samePath(candidate, containerRoot, platform) ||
    insideRoot(containerRoot, candidate, platform)
    ? candidate
    : null
}

/**
 * Infers where `projectRoot` maps inside an existing multi-repo task container using the recorded
 * cwd and repository mappings, falling back to `computeTaskFolderLayout`.
 */
export function inferTaskFolderProjectRoot(input: {
  containerRoot: string
  projectRoot: string
  sessionCwd: string
  existingCwd: string
  repositories: readonly { repo: string; path: string }[]
  platform: Platform
}): string {
  const { platform } = input
  const p = api(platform)
  const containerRoot = p.resolve(input.containerRoot)
  const projectRoot = p.resolve(input.projectRoot)
  const sessionCwd = p.resolve(input.sessionCwd)
  const existingCwd = p.resolve(input.existingCwd)

  if (samePath(projectRoot, sessionCwd, platform)) {
    if (
      samePath(existingCwd, containerRoot, platform) ||
      insideRoot(containerRoot, existingCwd, platform)
    ) {
      return existingCwd
    }
  } else if (isInside(sessionCwd, projectRoot, platform)) {
    const inferred = stripTrailingRelative(
      existingCwd,
      p.relative(projectRoot, sessionCwd),
      containerRoot,
      platform,
    )
    if (inferred !== null) return inferred
  }

  for (const entry of input.repositories) {
    const repo = p.resolve(entry.repo)
    const target = p.resolve(entry.path)
    if (samePath(repo, projectRoot, platform)) {
      if (
        samePath(target, containerRoot, platform) ||
        insideRoot(containerRoot, target, platform)
      ) {
        return target
      }
      continue
    }
    if (isInside(repo, projectRoot, platform)) {
      const inferred = stripTrailingRelative(
        target,
        p.relative(projectRoot, repo),
        containerRoot,
        platform,
      )
      if (inferred !== null) return inferred
    }
  }

  return computeTaskFolderLayout({
    containerRoot,
    projectRoot,
    sessionCwd,
    repositories: input.repositories.map((entry) => entry.repo),
    platform,
  }).projectRoot
}

/**
 * Splits items into nesting layers so ancestor directories always run before their descendants
 * when creating worktrees concurrently.
 */
export function groupByNestingLayers<T>(
  items: readonly T[],
  pathOf: (item: T) => string,
  platform: Platform,
): T[][] {
  const remaining = [...items]
  const layers: T[][] = []
  while (remaining.length > 0) {
    const layer: T[] = []
    const next: T[] = []
    for (const item of remaining) {
      const target = pathOf(item)
      const hasParentInRemaining = remaining.some(
        (other) => other !== item && isInside(target, pathOf(other), platform),
      )
      if (hasParentInRemaining) next.push(item)
      else layer.push(item)
    }
    // Defensive fallback in case of unexpected duplicate paths.
    if (layer.length === 0) {
      layers.push(next)
      break
    }
    layers.push(layer)
    remaining.length = 0
    remaining.push(...next)
  }
  return layers
}

/** Orders entries by path depth so deeper nested repositories are removed before their parents. */
export function sortDeepestFirst<T>(
  items: readonly T[],
  pathOf: (item: T) => string,
  platform: Platform,
): T[] {
  const depthOf = (value: string): number => splitPath(value, platform).segments.length
  return [...items].sort((a, b) => depthOf(pathOf(b)) - depthOf(pathOf(a)))
}

export interface SelectRepositoriesInput {
  /** Valid Git repository roots (existing, with at least one commit). */
  available: readonly string[]
  /** Explicit selection supplied by the caller, if any. */
  requested?: readonly string[]
  /** Project-level default selection setting, if any. */
  setting?: 'all' | readonly string[]
  platform: Platform
  /** Threshold at or below which all repositories are selected by default (8). */
  limit?: number
}

export type SelectRepositoriesResult =
  | { ok: true; selected: string[] }
  | { ok: false; reason: 'empty' | 'too_many' | 'invalid'; invalidPath?: string }

/**
 * Resolves which project repositories should be included in a multi-repo worktree:
 * - Explicit `requested`: validates every entry is in `available`.
 * - Otherwise follows `setting` (`'all'` or explicit list).
 * - Otherwise selects all when `available.length <= 8`, and none when `> 8`.
 */
export function selectWorktreeRepositories(
  input: SelectRepositoriesInput,
): SelectRepositoriesResult {
  const { available, requested, setting, platform } = input
  const limit = input.limit ?? WORKTREE_DEFAULT_REPO_LIMIT
  const availableByKey = new Map<string, string>()
  for (const repo of available) {
    const key = pathKey(repo, platform)
    if (!availableByKey.has(key)) availableByKey.set(key, repo)
  }

  if (requested !== undefined) {
    if (requested.length === 0) return { ok: false, reason: 'empty' }
    const seen = new Set<string>()
    const selected: string[] = []
    for (const raw of requested) {
      const key = pathKey(raw, platform)
      const matched = availableByKey.get(key)
      if (!matched) return { ok: false, reason: 'invalid', invalidPath: raw }
      if (seen.has(key)) continue
      seen.add(key)
      selected.push(matched)
    }
    return { ok: true, selected }
  }

  if (available.length === 0) return { ok: false, reason: 'empty' }

  if (setting === 'all') {
    return { ok: true, selected: [...availableByKey.values()] }
  }

  if (Array.isArray(setting)) {
    const seen = new Set<string>()
    const selected: string[] = []
    for (const raw of setting) {
      const key = pathKey(raw, platform)
      const matched = availableByKey.get(key)
      if (!matched || seen.has(key)) continue
      seen.add(key)
      selected.push(matched)
    }
    return selected.length > 0 ? { ok: true, selected } : { ok: false, reason: 'empty' }
  }

  if (availableByKey.size <= limit) {
    return { ok: true, selected: [...availableByKey.values()] }
  }
  return { ok: false, reason: 'too_many' }
}

export type ResolveRequestedRepositoriesResult =
  | { ok: true; resolved: string[] }
  | { ok: false; reason: 'empty' }
  | { ok: false; reason: 'invalid'; input: string }
  | { ok: false; reason: 'ambiguous'; input: string; candidates: string[] }

/** 将子仓库路径格式化为相对于 `projectRoot` 的可读展示路径（位于项目外时保留原路径）。 */
export function formatRepositoryLabel(
  repoPath: string,
  projectRoot: string,
  platform: Platform,
): string {
  const p = api(platform)
  const resolvedRoot = p.resolve(projectRoot)
  const resolvedRepo = p.resolve(repoPath)
  if (samePath(resolvedRepo, resolvedRoot, platform)) return '.'
  if (isInside(resolvedRepo, resolvedRoot, platform)) {
    const rel = p.relative(resolvedRoot, resolvedRepo)
    return platform === 'win32' ? rel.replace(/\\/g, '/') : rel
  }
  return repoPath
}

/**
 * 将调用方传入的 `repositories`（支持绝对路径、相对 `projectRoot` 路径或唯一子仓库目录名）
 * 解析为 `available` 中的规范仓库路径；若存在重名歧义或未命中则返回结构化错误。
 */
export function resolveRequestedRepositories(input: {
  available: readonly string[]
  requested: readonly string[]
  projectRoot: string
  platform: Platform
}): ResolveRequestedRepositoriesResult {
  const { available, requested, projectRoot, platform } = input
  if (requested.length === 0) return { ok: false, reason: 'empty' }
  const p = api(platform)
  const resolvedRoot = p.resolve(projectRoot)
  const availableByKey = new Map<string, string>()
  const byBasename = new Map<string, string[]>()
  for (const repo of available) {
    const key = pathKey(repo, platform)
    if (availableByKey.has(key)) continue
    availableByKey.set(key, repo)
    const baseKey = foldSegment(folderName(repo, platform), platform)
    const bucket = byBasename.get(baseKey)
    if (bucket) bucket.push(repo)
    else byBasename.set(baseKey, [repo])
  }

  const seen = new Set<string>()
  const resolved: string[] = []
  for (const entry of requested) {
    const trimmed = entry.trim()
    if (trimmed === '') return { ok: false, reason: 'invalid', input: entry }

    let matched: string | undefined
    if (p.isAbsolute(trimmed)) {
      matched = availableByKey.get(pathKey(trimmed, platform))
    } else {
      const normalizedRel = trimmed.replace(/[\\/]+$/, '')
      const joined =
        normalizedRel === '' || normalizedRel === '.'
          ? resolvedRoot
          : p.resolve(resolvedRoot, normalizedRel)
      matched = availableByKey.get(pathKey(joined, platform))
      // 相对路径未直接命中且不带目录分隔符时，尝试按唯一子仓库目录名匹配。
      if (!matched && !/[\\/]/.test(normalizedRel)) {
        const candidates = byBasename.get(foldSegment(normalizedRel, platform)) ?? []
        if (candidates.length === 1) {
          matched = candidates[0]
        } else if (candidates.length > 1) {
          return {
            ok: false,
            reason: 'ambiguous',
            input: entry,
            candidates: candidates
              .map((repo) => formatRepositoryLabel(repo, resolvedRoot, platform))
              .sort((a, b) => a.localeCompare(b)),
          }
        }
      }
    }

    if (!matched) return { ok: false, reason: 'invalid', input: entry }
    const key = pathKey(matched, platform)
    if (seen.has(key)) continue
    seen.add(key)
    resolved.push(matched)
  }

  return resolved.length > 0 ? { ok: true, resolved } : { ok: false, reason: 'empty' }
}

const DEFAULT_TOO_MANY_REPOS_SHOWN = 25

/**
 * 构造超过默认多仓库自动全选上限时的可行动报错，包含原本地化提示、可选子仓库列表与
 * `start_session` 的 `repositories` 传参指引，便于 Bot 或 Agent 直接重试解除死锁。
 */
export function formatTooManyReposMessage(input: {
  baseMessage: string
  available: readonly string[]
  projectRoot: string
  platform: Platform
  limit?: number
  maxShown?: number
}): string {
  const limit = input.limit ?? WORKTREE_DEFAULT_REPO_LIMIT
  const maxShown = input.maxShown ?? DEFAULT_TOO_MANY_REPOS_SHOWN
  const labels = [
    ...new Set(
      input.available.map((repo) => formatRepositoryLabel(repo, input.projectRoot, input.platform)),
    ),
  ].sort((a, b) => a.localeCompare(b))
  const total = labels.length
  if (total === 0) return input.baseMessage
  const shown = labels.slice(0, maxShown)
  const remaining = total - shown.length
  const listText =
    remaining > 0 ? `${shown.join(', ')}, ... (+${remaining} more)` : shown.join(', ')
  return (
    `${input.baseMessage} (${total} Git repositories found, exceeding the default limit of ${limit}). ` +
    'Pass `repositories` (relative paths or full paths) to `start_session`, or configure default ' +
    `worktree repositories in project settings. Available repositories: ${listText}.`
  )
}

const MAX_TARGET_WORKTREE_REPOSITORIES = 64

export type ValidateTargetWorktreeRepositoriesResult = { ok: true } | { ok: false; message: string }

/**
 * Validates worktree `repositories` requirements upfront against a target project's discovered
 * multi-repo metadata (before queuing behind `after`, concurrency, or offline-host waits):
 * - When `requested` is omitted: rejects if the target requires explicit `repositories` (e.g. >8
 *   Git repositories without a project default, or an empty configured default), returning an
 *   actionable error listing available repositories.
 * - When `requested` is supplied: rejects empty/oversized/blank/null-byte lists and bare basenames
 *   that ambiguously match multiple known sub-repositories, while allowing explicit relative/full
 *   paths outside shallow discovery (such as deep sub-repositories).
 */
export function validateTargetWorktreeRepositories(input: {
  project: HostTargetProject
  platform: Platform
  requested?: readonly string[]
  baseMessage: string
  limit?: number
}): ValidateTargetWorktreeRepositoriesResult {
  const { project, platform, requested, baseMessage } = input
  const limit = input.limit ?? WORKTREE_DEFAULT_REPO_LIMIT
  const p = api(platform)
  const resolvedRoot = p.resolve(project.path)
  const knownLabels = project.repositories ?? []

  if (requested !== undefined) {
    if (requested.length === 0 || requested.length > MAX_TARGET_WORKTREE_REPOSITORIES) {
      return {
        ok: false,
        message: `repositories must be a non-empty list of 1 to ${MAX_TARGET_WORKTREE_REPOSITORIES} repository paths or names.`,
      }
    }
    const exactKnown = new Set<string>()
    const byBasename = new Map<string, string[]>()
    for (const label of knownLabels) {
      const normalized = label.replace(/\\/g, '/').replace(/\/+$/, '') || '.'
      exactKnown.add(foldSegment(normalized, platform))
      const abs = p.isAbsolute(label)
        ? p.resolve(label)
        : normalized === '.'
          ? resolvedRoot
          : p.resolve(resolvedRoot, normalized)
      const baseKey = foldSegment(folderName(abs, platform), platform)
      const bucket = byBasename.get(baseKey)
      if (bucket) bucket.push(label)
      else byBasename.set(baseKey, [label])
    }
    for (const raw of requested) {
      if (typeof raw !== 'string') {
        return { ok: false, message: 'Each entry in repositories must be a non-empty string.' }
      }
      const trimmed = raw.trim()
      if (trimmed === '' || trimmed.includes('\0')) {
        return {
          ok: false,
          message: 'Each entry in repositories must be a non-empty string without null bytes.',
        }
      }
      if (knownLabels.length > 0 && !p.isAbsolute(trimmed) && !/[\\/]/.test(trimmed)) {
        const normalizedRel = trimmed.replace(/[\\/]+$/, '')
        if (
          normalizedRel !== '' &&
          normalizedRel !== '.' &&
          !exactKnown.has(foldSegment(normalizedRel, platform))
        ) {
          const candidates = byBasename.get(foldSegment(normalizedRel, platform)) ?? []
          if (candidates.length > 1) {
            const sorted = [...new Set(candidates)].sort((a, b) => a.localeCompare(b))
            return {
              ok: false,
              message:
                `Repository "${raw}" matches multiple repositories in this project: ` +
                `${sorted.join(', ')}. Specify a relative path or full path instead.`,
            }
          }
        }
      }
    }
    return { ok: true }
  }

  const requiresExplicit =
    project.defaultWorktreeRepositories === 'explicit_required' ||
    (project.defaultWorktreeRepositories === undefined && knownLabels.length > limit)
  if (!requiresExplicit) return { ok: true }

  if (knownLabels.length > limit) {
    const resolvedAvailable = knownLabels.map((label) =>
      p.isAbsolute(label) ? label : label === '.' ? resolvedRoot : p.resolve(resolvedRoot, label),
    )
    return {
      ok: false,
      message: formatTooManyReposMessage({
        baseMessage,
        available: resolvedAvailable,
        projectRoot: project.path,
        platform,
        limit,
      }),
    }
  }

  const labels = [...new Set(knownLabels)].sort((a, b) => a.localeCompare(b))
  const shown = labels.slice(0, DEFAULT_TOO_MANY_REPOS_SHOWN)
  const remaining = labels.length - shown.length
  const listText =
    remaining > 0 ? `${shown.join(', ')}, ... (+${remaining} more)` : shown.join(', ')
  const suffix = listText ? ` Available repositories: ${listText}.` : ''
  return {
    ok: false,
    message:
      `${baseMessage} (no default worktree repositories are configured for this project). ` +
      'Pass `repositories` (relative paths or full paths) to `start_session`, or configure default ' +
      `worktree repositories in project settings.${suffix}`,
  }
}

export interface ShareEntriesResult {
  linked: string[]
  copied: string[]
  failed: string[]
}

/**
 * 已知的项目级轻量 Agent 配置与技能目录名（小写匹配）。
 * 在 Windows 多仓工作树装配中，这些目录优先做带上限护栏的实体复制而非 NTFS Junction，
 * 避免 Antigravity 等 CLI 的目录扫描器跳过 Junction 导致项目级 Skills 漏扫。
 */
export const LIGHTWEIGHT_AGENT_CONFIG_DIRS: ReadonlySet<string> = new Set([
  '.agents',
  '.agent',
  '.claude',
  '.opencode',
  '.codex',
  '.gemini',
  '.kilo',
  '.cursor',
  '.qwen',
  '.pi',
  '.grok',
  '.factory',
  '.kimi',
  '.qoder',
  '.codebuddy',
  '.cline',
  '.windsurf',
  '.vibe',
])

export function isLightweightAgentConfigDir(name: string): boolean {
  return LIGHTWEIGHT_AGENT_CONFIG_DIRS.has(name.toLowerCase())
}

export interface AgentDirCopyLimits {
  /** 单个代理配置目录允许实体复制的最大总字节数（默认 10 MiB）。 */
  maxBytes?: number
  /** 单个代理配置目录允许实体复制的最大文件数（默认 500）。 */
  maxFiles?: number
  /** 实体复制允许递归的最大目录深度（默认 16）。 */
  maxDepth?: number
}

export const DEFAULT_AGENT_DIR_MAX_BYTES = 10 * 1024 * 1024
export const DEFAULT_AGENT_DIR_MAX_FILES = 500
export const DEFAULT_AGENT_DIR_MAX_DEPTH = 16

/**
 * Shares non-repository top-level files and folders from a plain project directory into its
 * mapped location inside a task folder. Uses symlinks on POSIX; on Windows, materializes known
 * lightweight agent config/skill directories (within size/file-count/depth guardrails, falling
 * back to directory junctions if exceeded) and uses directory junctions + file copies for the
 * rest. Failures are logged and never abort worktree creation.
 */
export async function sharePlainProjectEntries(input: {
  sourceDir: string
  targetDir: string
  repositoryRoots: readonly string[]
  platform: Platform
  /**
   * 覆盖共享策略（默认与 `platform` 一致：`win32` 实体复制轻量代理配置目录 + 其他目录 Junction +
   * 文件复制，非 Windows 走符号链接）；便于在 POSIX CI 环境下覆盖 Windows 实体化与护栏回落逻辑。
   */
  shareMode?: 'posix' | 'win32'
  /** 实体复制单个代理配置目录的安全上限，超限时回落为 Junction 并记录诊断日志。 */
  agentDirCopyLimits?: AgentDirCopyLimits
  log?: (level: 'warn', message: string) => void
}): Promise<ShareEntriesResult> {
  const res = await nativeSharePlainEntries({
    sourceDir: input.sourceDir,
    targetDir: input.targetDir,
    repositoryRoots: [...input.repositoryRoots],
    platform: input.platform,
    ...(input.shareMode === undefined ? {} : { shareMode: input.shareMode }),
    ...(input.agentDirCopyLimits === undefined
      ? {}
      : { agentDirCopyLimits: input.agentDirCopyLimits }),
  })
  for (const warning of res.warnings) {
    input.log?.('warn', warning)
  }
  return {
    linked: res.linked,
    copied: res.copied,
    failed: res.failed,
  }
}

const RETRYABLE_RM_CODES = new Set(['EBUSY', 'EPERM', 'ENOTEMPTY', 'EACCES'])
const DEFAULT_RM_RETRY_DELAYS_MS = [100, 200, 400, 800] as const

export interface RemoveContainerOptions {
  /** 遇到 EBUSY/EPERM/ENOTEMPTY 等短暂句柄占用时的退避间隔列表（毫秒）。 */
  retryDelaysMs?: readonly number[]
  /** 可选注入的删除实现，便于单元测试精确模拟 Windows EBUSY 重试。 */
  removeDir?: (target: string) => Promise<void>
}

function isRetryableFsError(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException | null)?.code
  return typeof code === 'string' && RETRYABLE_RM_CODES.has(code)
}

function sleep(ms: number): Promise<void> {
  return ms <= 0 ? Promise.resolve() : new Promise((resolve) => setTimeout(resolve, ms))
}

/**
 * Removes a worktree container without traversing symlinks or junctions. Schedule retries
 * here so a busy Windows directory never occupies a native worker during backoff.
 * 在 Windows 上遇到短暂句柄占用（EBUSY/EPERM/ENOTEMPTY）时按退避窗口重试，避免共享后台异步释放
 * 目录句柄尚未完成就立即失败。
 */
export async function removeContainerSafely(
  containerRoot: string,
  platform: Platform,
  options: RemoveContainerOptions = {},
): Promise<void> {
  const retryDelays = options.retryDelaysMs ?? DEFAULT_RM_RETRY_DELAYS_MS
  const removeDir =
    options.removeDir ??
    (async (target: string) => {
      const res = await nativeRemoveContainerSafely(target, platform)
      if (!res.ok) throw nativeErrnoError(res.errorCode, res.errorMessage)
    })

  for (let attempt = 0; ; attempt++) {
    try {
      await removeDir(containerRoot)
      return
    } catch (error) {
      if (!isRetryableFsError(error) || attempt >= retryDelays.length) throw error
      await sleep(retryDelays[attempt]!)
    }
  }
}

/**
 * Counts real, non-symlink files living inside a multi-repo task container outside its registered
 * child repositories so removal risk detection does not silently discard container-only files.
 * Symlinks and Windows directory junctions are skipped without traversal, and unmodified Windows
 * copies of shared plain-folder root files are excluded to prevent clean-container false positives.
 */
export function countContainerExtraFiles(input: {
  containerRoot: string
  repositoryPaths: readonly string[]
  platform: Platform
  sharedRoot?: { sourceDir: string; targetDir: string }
  shareMode?: 'posix' | 'win32'
}): Promise<number> {
  return nativeCountContainerExtraFiles({
    containerRoot: input.containerRoot,
    repositoryPaths: [...input.repositoryPaths],
    platform: input.platform,
    ...(input.sharedRoot === undefined ? {} : { sharedRoot: input.sharedRoot }),
    ...(input.shareMode === undefined ? {} : { shareMode: input.shareMode }),
  })
}
