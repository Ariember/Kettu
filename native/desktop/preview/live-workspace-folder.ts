// Shared workspace folder resolution for GPUI --live sessions.
// Keeps `Session.project` for sidebar grouping and draft defaults while scoping
// Files, Git, and Terminal requests to each bound row's active working folder.
import path from 'node:path'
import { platform } from 'node:process'
import { isWorktreeUnreadable, type WorktreeState } from '@shared/git'
import type { Platform } from '@shared/platform'
import { isAbsolutePath, isInside, pathKey, samePath } from '../../../src/agent-host/paths'
import type { LiveWorktree } from './live-protocol'
import { parseU32, PreviewError } from './protocol'

export interface WorkspaceSummary {
  id: string
  projectPath: string
  archivedAt: number | null
  origin?: string
  botId?: string
  scratch?: true
  worktree?: LiveWorktree
}

export interface WorkspaceResolverContext {
  boundKey(id: number): string | undefined
  session(key: string): WorkspaceSummary | undefined
  hasActiveSession(key: string): boolean
  project(path: string): string
}

function hasParentTraversal(value: string, targetPlatform: Platform): boolean {
  const parts = targetPlatform === 'win32' ? value.split(/[\\/]+/) : value.split(/\/+/)
  return parts.includes('..')
}

function isSafeAbsolutePath(value: unknown, targetPlatform: Platform = platform): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= 32_768 &&
    isAbsolutePath(value, targetPlatform) &&
    !/[\p{Cc}\ud800-\udfff]/u.test(value)
  )
}

function isBareRoot(value: string, targetPlatform: Platform): boolean {
  const api = targetPlatform === 'win32' ? path.win32 : path.posix
  const key = pathKey(value, targetPlatform)
  const parsedRoot = api.parse(key).root
  return !parsedRoot || key === pathKey(parsedRoot, targetPlatform)
}

function isSafeWorktreePath(value: unknown, targetPlatform: Platform): value is string {
  return (
    isSafeAbsolutePath(value, targetPlatform) &&
    value.trim().length > 0 &&
    !hasParentTraversal(value, targetPlatform) &&
    !isBareRoot(value, targetPlatform)
  )
}

/**
 * Lexical containment check for `worktree.cwd` against `worktree.path` (no disk I/O):
 * allows `cwd` equal to `worktree.path` or a strict descendant, rejecting sibling prefix
 * collisions, parent traversal (`..`), cross-root/drive mismatches, and bare roots.
 */
export function isWorktreeCwdWithinPath(
  cwd: string,
  worktreePath: string,
  targetPlatform: Platform = platform,
): boolean {
  if (
    !isSafeWorktreePath(worktreePath, targetPlatform) ||
    !isSafeWorktreePath(cwd, targetPlatform)
  ) {
    return false
  }
  return samePath(cwd, worktreePath, targetPlatform) || isInside(cwd, worktreePath, targetPlatform)
}

/**
 * Resolves the active working folder for a session summary, mirroring Rust
 * `Session::workspace_folder` and upstream `session-folder.ts`:
 * - Without a worktree: non-empty `projectPath` (unless scratch).
 * - With a worktree: ONLY when `state === 'ready'`, `path` and `branch` are readable,
 *   and optional `cwd` is lexically equal to or inside `path`; returns `cwd ?? path`.
 * - Creating, setup, setup-failed, missing, removed, gone, corrupted, or escaped-cwd
 *   worktrees NEVER silently fall back to `projectPath` (returns `null`).
 */
export function sessionWorkspaceFolder(
  summary: Pick<WorkspaceSummary, 'projectPath' | 'scratch' | 'worktree'>,
  targetPlatform: Platform = platform,
): string | null {
  if (summary.worktree !== undefined) {
    const wt = summary.worktree
    if (wt.state !== ('ready' satisfies WorktreeState)) return null
    if (isWorktreeUnreadable(wt) || !wt.branch.trim() || /[\p{Cc}\ud800-\udfff]/u.test(wt.branch)) {
      return null
    }
    if (!isSafeWorktreePath(wt.path, targetPlatform)) return null
    if (wt.cwd !== undefined) {
      if (!isWorktreeCwdWithinPath(wt.cwd, wt.path, targetPlatform)) return null
      return wt.cwd
    }
    return wt.path
  }
  if (summary.scratch) return null
  return isSafeAbsolutePath(summary.projectPath, targetPlatform) ? summary.projectPath : null
}

/**
 * Validates and resolves the workspace directory for desktop row `id` and requested `path`.
 * - Unbound new draft rows may only access active registered main projects via `project()`.
 * - Bound rows resolve strictly against the row's active `SessionSummary` (surviving navigation
 *   `detach` so in-flight/close writes keep working, while rejecting archived, removed, missing,
 *   scratch, non-ready, corrupted, escaped-cwd, or mismatched workspaces without global allowlisting).
 */
export function resolveWorkspacePath(
  ctx: WorkspaceResolverContext,
  id: number,
  requested: unknown,
  targetPlatform: Platform = platform,
  terminalSession?: string,
): string {
  if (parseU32(id) === undefined) throw new PreviewError('invalid_session_id')
  if (
    !isSafeAbsolutePath(requested, targetPlatform) ||
    hasParentTraversal(requested, targetPlatform)
  ) {
    throw new PreviewError('invalid_path')
  }

  const key = ctx.boundKey(id)
  if (key === undefined) {
    return ctx.project(requested)
  }

  const summary = ctx.session(key)
  if (!summary || summary.archivedAt != null || !ctx.hasActiveSession(key)) {
    throw new PreviewError('session_closed')
  }

  if (summary.worktree !== undefined) {
    const folder = sessionWorkspaceFolder(summary, targetPlatform)
    if (!folder || !samePath(requested, folder, targetPlatform)) {
      throw new PreviewError('project_unavailable')
    }
    return folder
  }

  if (
    summary.scratch ||
    !summary.projectPath ||
    !samePath(requested, summary.projectPath, targetPlatform)
  ) {
    throw new PreviewError('project_unavailable')
  }
  // A main Bot chat runs in its own host-owned folder outside the project catalog.
  // Only a terminal on the currently attached row may use that exact folder.
  if (terminalSession === key && summary.id === key && summary.origin === 'bot_main') {
    if (!summary.botId || !isSafeWorktreePath(summary.projectPath, targetPlatform)) {
      throw new PreviewError('project_unavailable')
    }
    return summary.projectPath
  }
  return ctx.project(summary.projectPath)
}
