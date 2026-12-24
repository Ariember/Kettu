// Native host-kernel bridge for Git worktree orchestration, verification, local-file copying,
// multi-repository task-folder operations, and managed setup command execution.

import type { BranchProblem } from '@shared/branch-name'
import type { WorktreeSavedCommits } from '@shared/git'
import type { Platform } from '@shared/platform'
import { GIT_TIMEOUT_MS, type Exec, type ExecResult } from '../git/exec'
import { hostKernel, nativeTask } from '../native-kernel'
import type { AgentDirCopy } from './agent-copies'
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
  readonly exited?: boolean
  nextChunk(): Promise<string | null>
  wait(): Promise<NativeWorktreeSetupOutput>
  cancel(): void
}

export interface NativeWorktreeHostCall {
  id: number
  kind: 'git' | 'takenByPullRequest' | 'stillWanted' | 'realpath' | 'readDotGitPointer'
  cwd: string | null
  args: string[] | null
  timeoutMs: number | null
  value: string | null
}

export interface NativeWorktreeOpHandle {
  nextCall(): Promise<NativeWorktreeHostCall | null>
  respond(id: number, payloadJson: string): void
  finish(): Promise<string>
  cancel(): void
}

export interface NativeWorktreeSetupKernel {
  spawnWorktreeSetup(request: NativeWorktreeSetupRequest): Promise<NativeWorktreeSetupHandle>
}

export interface NativeWorktreeOpsKernel {
  startWorktreeOp(
    requestJson: string,
    gitEnv?: Record<string, string> | null,
  ): Promise<NativeWorktreeOpHandle>
}

export interface NativeWorktreeKernel extends NativeWorktreeSetupKernel, NativeWorktreeOpsKernel {}

export interface NativeGitExecResult {
  code: number | null
  stdout: string
  stderr: string
  failure: string | null
  message: string
}

export type NativeWorktreeOpError =
  | { kind: 'repoUnborn'; path: string }
  | { kind: 'baseNotFound'; base: string }
  | { kind: 'outsideRoot' }
  | { kind: 'namesTaken'; first: string; last: string }
  | { kind: 'tooManyRepos'; available: string[]; projectRoot: string }
  | { kind: 'repoNotInProject'; path: string }
  | { kind: 'noValidRepos' }
  | { kind: 'ambiguousRepo'; input: string; candidates: string[] }
  | { kind: 'unusableBranch'; name: string; reason: BranchProblem }
  | { kind: 'invalidBase'; field: string; reason: string; max: number }
  | { kind: 'unsavedCommits' }
  | { kind: 'changedSinceInspected' }
  | { kind: 'notOfProject' }
  | { kind: 'notTaskFolder' }
  | { kind: 'targetExists'; path: string }
  | { kind: 'branchGone'; branch: string }
  | { kind: 'branchDeleteFailed'; branch: string; result: NativeGitExecResult }
  | { kind: 'gitCommandFailed'; label: string; result: NativeGitExecResult }
  | { kind: 'rawGitError'; message: string }
  | { kind: 'errno'; code: string; message: string }
  | { kind: 'cancelled' }

export interface NativeKeptRepository {
  repo: string
  path: string
  kind: 'uncommitted' | 'nested'
  repoName: string
  count?: number
}

export interface NativeRemoveWorktreeOutput {
  branchDeleted: boolean
  kept?: NativeKeptRepository[]
  saved?: WorktreeSavedCommits[]
}

export type NativeVerifyDotGitResult = { ok: true; gitDir: string } | { ok: false; reason: string }

export interface NativeEnsureRootResult {
  ok: boolean
  root?: string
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
  agentCopies: AgentDirCopy[]
  warnings: string[]
}

export interface NativeRemoveContainerResult {
  ok: boolean
  errorCode?: string
  errorMessage?: string
}

interface WorktreeOpOutcome<T> {
  ok: boolean
  result?: T
  error?: NativeWorktreeOpError
  warnings: string[]
}

export interface RunNativeWorktreeOpOptions {
  request: Record<string, unknown>
  gitEnv?: Record<string, string> | null
  exec?: Exec
  signal?: AbortSignal
  takenByPullRequest?: (branch: string) => boolean
  stillWanted?: () => boolean
  realpath?: (value: string) => Promise<string>
  readDotGitPointer?: (dir: string) => Promise<string | null>
  log?: (level: 'info' | 'warn' | 'error', message: string) => void
  kernel?: NativeWorktreeOpsKernel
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
  kernel: NativeWorktreeSetupKernel = hostKernel(),
): Promise<NativeWorktreeSetupHandle> {
  return kernel.spawnWorktreeSetup(request)
}

export async function runNativeWorktreeOp<T>(
  options: RunNativeWorktreeOpOptions,
  mapError: (error: NativeWorktreeOpError) => Error,
): Promise<T> {
  const kernel: NativeWorktreeOpsKernel = options.kernel ?? hostKernel()
  if (options.signal?.aborted) throw mapError({ kind: 'cancelled' })
  const handle = await kernel.startWorktreeOp(
    JSON.stringify(options.request),
    options.gitEnv ?? null,
  )

  const cancel = () => handle.cancel()
  if (options.signal?.aborted) cancel()
  else options.signal?.addEventListener('abort', cancel, { once: true })

  const dispatchCall = async (call: NativeWorktreeHostCall): Promise<void> => {
    try {
      if (call.kind === 'git') {
        if (!options.exec) {
          handle.respond(
            call.id,
            JSON.stringify({
              code: null,
              stdout: '',
              stderr: '',
              failure: 'spawn',
              message: 'Host git executor is unavailable',
            }),
          )
          return
        }
        const res: ExecResult = await options.exec('git', call.args ?? [], {
          ...(call.cwd !== null ? { cwd: call.cwd } : {}),
          timeoutMs: call.timeoutMs ?? GIT_TIMEOUT_MS,
          signal: options.signal,
        })
        handle.respond(
          call.id,
          JSON.stringify({
            code: res.code,
            stdout: res.stdout,
            stderr: res.stderr,
            failure: res.failure,
            message: res.message,
          }),
        )
        return
      }
      if (call.kind === 'takenByPullRequest') {
        const taken = Boolean(options.takenByPullRequest?.(call.value ?? ''))
        handle.respond(call.id, JSON.stringify({ taken }))
        return
      }
      if (call.kind === 'stillWanted') {
        const wanted = options.stillWanted ? Boolean(options.stillWanted()) : true
        handle.respond(call.id, JSON.stringify({ wanted }))
        return
      }
      if (call.kind === 'realpath') {
        if (!options.realpath) {
          handle.respond(
            call.id,
            JSON.stringify({ ok: false, code: 'EINVAL', message: 'realpath unavailable' }),
          )
          return
        }
        try {
          const resolved = await options.realpath(call.value ?? '')
          handle.respond(call.id, JSON.stringify({ ok: true, path: resolved }))
        } catch (error) {
          const code = (error as NodeJS.ErrnoException | null)?.code ?? 'ENOENT'
          const message = error instanceof Error ? error.message : String(error)
          handle.respond(call.id, JSON.stringify({ ok: false, code, message }))
        }
        return
      }
      if (call.kind === 'readDotGitPointer') {
        const pointer = options.readDotGitPointer
          ? await options.readDotGitPointer(call.value ?? '')
          : null
        handle.respond(call.id, JSON.stringify({ pointer }))
        return
      }
      handle.respond(call.id, JSON.stringify({}))
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (call.kind === 'git') {
        handle.respond(
          call.id,
          JSON.stringify({
            code: null,
            stdout: '',
            stderr: '',
            failure: 'spawn',
            message,
          }),
        )
      } else {
        handle.respond(call.id, JSON.stringify({ ok: false, message }))
      }
    }
  }

  let finished = false
  const dispatchError = Promise.withResolvers<never>()
  const pump = (async () => {
    for (;;) {
      const call = await handle.nextCall()
      if (call === null) break
      // Do not await individual calls in the pump loop so concurrent nesting-layer git commands run in parallel.
      void dispatchCall(call).catch(dispatchError.reject)
    }
  })()

  try {
    const [, rawOutcome] = await Promise.race([
      Promise.all([pump, handle.finish()]),
      dispatchError.promise,
    ])
    finished = true
    const outcome = JSON.parse(rawOutcome) as WorktreeOpOutcome<T>
    for (const warning of outcome.warnings) {
      options.log?.('warn', warning)
    }
    if (!outcome.ok) {
      throw mapError(
        outcome.error ?? { kind: 'rawGitError', message: 'Native worktree operation failed' },
      )
    }
    return outcome.result as T
  } finally {
    options.signal?.removeEventListener('abort', cancel)
    if (!finished) {
      handle.cancel()
    }
  }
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

export async function nativeIsIntact(input: {
  path: string
  cwd?: string
  repositories?: string[]
  platform: Platform
}): Promise<boolean> {
  const res = await nativeTask<{ intact: boolean }>('worktrees.isIntact', input)
  return res.intact
}

export function nativeEnsureRoot(input: {
  root: string | null
  beside?: string
  fallback?: string
  platform: Platform
}): Promise<NativeEnsureRootResult> {
  return nativeTask<NativeEnsureRootResult>('worktrees.ensureRoot', input)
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
  agentCopies?: readonly AgentDirCopy[]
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
