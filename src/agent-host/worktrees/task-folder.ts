// Worktree repository requirements, shared project entries and safe container cleanup.

import path from 'node:path'
import { WORKTREE_DEFAULT_REPO_LIMIT } from '@shared/git'
import type { HostTargetProject } from '@shared/host-dispatch'
import type { Platform } from '@shared/platform'
import { folderName, isInside, samePath } from '../paths'
import type { AgentDirCopy } from './agent-copies'
import {
  nativeCountContainerExtraFiles,
  nativeErrnoError,
  nativeRemoveContainerSafely,
  nativeSharePlainEntries,
} from './native'

export const TASK_FOLDER_CONCURRENCY = 4

const api = (platform: Platform): path.PlatformPath =>
  platform === 'win32' ? path.win32 : path.posix

function foldSegment(segment: string, platform: Platform): string {
  return platform === 'win32' ? segment.toLowerCase() : segment
}

function formatRepositoryLabel(repoPath: string, projectRoot: string, platform: Platform): string {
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

type ValidateTargetWorktreeRepositoriesResult = { ok: true } | { ok: false; message: string }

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

interface ShareEntriesResult {
  linked: string[]
  copied: string[]
  failed: string[]
  agentCopies: AgentDirCopy[]
}

/**
 * 已知的项目级轻量 Agent 配置与技能目录名（小写匹配）。
 * 在 Windows 多仓工作树装配中，这些目录优先做带上限护栏的实体复制而非 NTFS Junction，
 * 避免 Antigravity 等 CLI 的目录扫描器跳过 Junction 导致项目级 Skills 漏扫。
 */
const LIGHTWEIGHT_AGENT_CONFIG_DIRS: ReadonlySet<string> = new Set([
  '.agents',
  '.agent',
  '.claude',
  '.opencode',
  '.codex',
  '.gemini',
  '.kilo',
  '.deveco',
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

interface AgentDirCopyLimits {
  /** 单个代理配置目录允许实体复制的最大总字节数（默认 10 MiB）。 */
  maxBytes?: number
  /** 单个代理配置目录允许实体复制的最大文件数（默认 500）。 */
  maxFiles?: number
  /** 实体复制允许递归的最大目录深度（默认 16）。 */
  maxDepth?: number
}

/**
 * Shares non-repository top-level files and folders from a plain project directory into its
 * mapped location inside a task folder. Links entries except .agents on POSIX. Windows copies known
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
    agentCopies: res.agentCopies,
  }
}

const RETRYABLE_RM_CODES = new Set(['EBUSY', 'EPERM', 'ENOTEMPTY', 'EACCES'])
const DEFAULT_RM_RETRY_DELAYS_MS = [100, 200, 400, 800] as const

interface RemoveContainerOptions {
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
  agentCopies?: readonly AgentDirCopy[]
  sharedRoot?: { sourceDir: string; targetDir: string }
  shareMode?: 'posix' | 'win32'
}): Promise<number> {
  return nativeCountContainerExtraFiles({
    containerRoot: input.containerRoot,
    repositoryPaths: [...input.repositoryPaths],
    platform: input.platform,
    ...(input.agentCopies === undefined ? {} : { agentCopies: input.agentCopies }),
    ...(input.sharedRoot === undefined ? {} : { sharedRoot: input.sharedRoot }),
    ...(input.shareMode === undefined ? {} : { shareMode: input.shareMode }),
  })
}
