// Native host-kernel bridge for Git worktree verification, local-file copying,
// multi-repository task-folder operations, and managed setup command execution.

import type { Platform } from '@shared/platform'
import { hostKernel, nativeTask } from '../native-kernel'
import type { CopyResult } from './api'

export interface NativeWorktreeSetupRequest {
  command: string
  args: string[]
  cwd: string
  env?: Record<string, string>
  windowsVerbatimArguments: boolean
  timeoutMs: number
  stopGraceMs?: number
  drainMs?: number
  tailLimitBytes?: number
  streamOutput?: boolean
}

export interface NativeWorktreeSetupOutput {
  exitCode: number | null
  timedOut: boolean
  cancelled: boolean
  tail: string
}

export interface NativeWorktreeSetupHandle {
  readonly pid: number
  nextChunk(): Promise<string | null>
  wait(): Promise<NativeWorktreeSetupOutput>
  cancel(): void
}

export interface NativeWorktreeKernel {
  spawnWorktreeSetup(request: NativeWorktreeSetupRequest): Promise<NativeWorktreeSetupHandle>
}

export type NativeVerifyDotGitResult = { ok: true; gitDir: string } | { ok: false; reason: string }

export interface NativeListedWorktree {
  path: string
  head: string | null
  branch: string | null
  bare: boolean
  detached: boolean
  prunable: boolean
}

export interface NativePrepareAddTargetResult {
  status: 'missing' | 'unlinked_symlink' | 'empty_dir' | 'conflict' | 'error'
  errorCode?: string
  errorMessage?: string
}

export interface NativeEnsureRootResult {
  ok: boolean
  root?: string
  errorCode?: string
  errorMessage?: string
}

export interface NativePathState {
  exists: boolean
  isDirectory: boolean
  errorCode?: string
  errorMessage?: string
}

export interface NativePlanCopyResult {
  ok: boolean
  candidates: string[]
  skipped: CopyResult['skipped']
  errorCode?: string
  errorMessage?: string
}

export interface NativeApplyCopyResult {
  ok: boolean
  copied: string[]
  skipped: CopyResult['skipped']
  errorCode?: string
  errorMessage?: string
}

export interface NativeSharePlainEntriesResult {
  linked: string[]
  copied: string[]
  failed: string[]
  warnings: string[]
}

export interface NativeRemoveContainerResult {
  ok: boolean
  errorCode?: string
  errorMessage?: string
}

export function nativeErrnoError(code?: string, message?: string): NodeJS.ErrnoException {
  const err = new Error(
    message ?? `Native worktree operation failed (${code ?? 'EIO'})`,
  ) as NodeJS.ErrnoException
  if (code) err.code = code
  return err
}

export function spawnNativeWorktreeSetup(
  request: NativeWorktreeSetupRequest,
  kernel: NativeWorktreeKernel = hostKernel(),
): Promise<NativeWorktreeSetupHandle> {
  return kernel.spawnWorktreeSetup(request)
}

export function nativeVerifyDotGit(
  worktreePath: string,
  platform: Platform,
): Promise<NativeVerifyDotGitResult> {
  return nativeTask<NativeVerifyDotGitResult>('worktrees.verifyDotGit', {
    worktreePath,
    platform,
  })
}

export async function nativeReadDotGitPointer(
  dir: string,
  platform: Platform,
): Promise<string | null> {
  const res = await nativeTask<{ pointer: string | null }>('worktrees.readDotGitPointer', {
    dir,
    platform,
  })
  return res.pointer
}

export async function nativeIsIntact(input: {
  path: string
  cwd?: string
  repositories?: string[]
  platform: Platform
}): Promise<boolean> {
  const res = await nativeTask<{ intact: boolean }>('worktrees.isIntact', input)
  return res.intact
}

export async function nativeIsSafeLeftoverDir(input: {
  canonicalRepo: string
  canonicalRepoRoot: string
  targetPath: string
  homeDir: string
  containerRoot?: string
  platform: Platform
}): Promise<boolean> {
  const res = await nativeTask<{ safe: boolean }>('worktrees.isSafeLeftoverDir', input)
  return res.safe
}

export function nativeParseWorktreeList(
  output: string,
  platform: Platform,
  canonicalize: boolean,
): Promise<NativeListedWorktree[]> {
  return nativeTask<NativeListedWorktree[]>(
    'worktrees.parseWorktreeList',
    { platform, canonicalize },
    output,
  )
}

export async function nativeCountStatusEntries(
  output: string,
  managedChildPaths: string[],
  platform: Platform,
): Promise<number> {
  const res = await nativeTask<{ count: number }>(
    'worktrees.countStatusEntries',
    { managedChildPaths, platform },
    output,
  )
  return res.count
}

export async function nativeProbeExplicitRepo(input: {
  resolved: string
  canonicalOwnerRoot: string
  rawTopLevel: string
  rawGitDir: string
  rawCommonDir: string
  enclosingModuleRoots: string[]
  platform: Platform
}): Promise<boolean> {
  const res = await nativeTask<{ valid: boolean }>('worktrees.probeExplicitRepo', input)
  return res.valid
}

export function nativePrepareAddTarget(
  targetPath: string,
  platform: Platform,
): Promise<NativePrepareAddTargetResult> {
  return nativeTask<NativePrepareAddTargetResult>('worktrees.prepareAddTarget', {
    targetPath,
    platform,
  })
}

export function nativeEnsureRoot(input: {
  root: string | null
  beside?: string
  fallback?: string
  platform: Platform
}): Promise<NativeEnsureRootResult> {
  return nativeTask<NativeEnsureRootResult>('worktrees.ensureRoot', input)
}

export function nativePathState(targetPath: string, platform: Platform): Promise<NativePathState> {
  return nativeTask<NativePathState>('worktrees.pathState', { path: targetPath, platform })
}

export function nativePlanCopyLocalFiles(
  projectPath: string,
  extra: string[],
  platform: Platform,
): Promise<NativePlanCopyResult> {
  return nativeTask<NativePlanCopyResult>('worktrees.planCopyLocalFiles', {
    projectPath,
    extra,
    platform,
  })
}

export function nativeApplyCopyLocalFiles(input: {
  projectPath: string
  worktreePath: string
  candidates: string[]
  tracked: string[]
  platform: Platform
}): Promise<NativeApplyCopyResult> {
  return nativeTask<NativeApplyCopyResult>('worktrees.applyCopyLocalFiles', input)
}

export function nativeSharePlainEntries(input: {
  sourceDir: string
  targetDir: string
  repositoryRoots: string[]
  platform: Platform
  shareMode?: 'posix' | 'win32'
  agentDirCopyLimits?: {
    maxBytes?: number
    maxFiles?: number
    maxDepth?: number
  }
}): Promise<NativeSharePlainEntriesResult> {
  return nativeTask<NativeSharePlainEntriesResult>('worktrees.sharePlainEntries', input)
}

export async function nativeCountContainerExtraFiles(input: {
  containerRoot: string
  repositoryPaths: string[]
  platform: Platform
  sharedRoot?: { sourceDir: string; targetDir: string }
  shareMode?: 'posix' | 'win32'
}): Promise<number> {
  const res = await nativeTask<{ count: number }>('worktrees.countContainerExtraFiles', input)
  return res.count
}

export function nativeRemoveContainerSafely(
  containerRoot: string,
  platform: Platform,
): Promise<NativeRemoveContainerResult> {
  return nativeTask<NativeRemoveContainerResult>('worktrees.removeContainerSafely', {
    containerRoot,
    platform,
  })
}
