// Host adapter for Git worktree operations. Multi-repository create, add, recreate, remove,
// rollback, inspect, rename, and linked-worktree resolution run in the Rust host kernel.

import { createHash, randomBytes, randomUUID } from 'node:crypto'
import path from 'node:path'
import { MAX_BRANCH_LENGTH } from '@shared/branch-name'
import {
  SAVED_COMMITS_DAYS,
  type WorktreeKeptRepository,
  type WorktreeRepositoryRecord,
} from '@shared/git'
import type { Platform } from '@shared/platform'
import { HostError, invalidParams, notFound } from '../errors'
import {
  CommandError,
  commandFailureText,
  failureText,
  type Exec,
  type ExecFailure,
  type ExecRunner,
  type NativeGitContext,
  type ExecResult,
} from '../git/exec'
import { t } from '../i18n'
import { folderName, isInside, pathKey, samePath } from '../paths'
import { processControl, type ProcessControl } from '../process-tree'
import type { WorktreeRecord } from '../storage'
import type {
  AddRepositoryRequest,
  BranchRename,
  LinkedWorktreeResolution,
  RecreateWorktreeOptions,
  RemoveWorktreeOptions,
  RemoveWorktreeResult,
  WorktreeGit,
  WorktreeInspection,
  WorktreeRequest,
} from './api'
import type { AgentDirCopy } from './agent-copies'
import { copyLocalFiles } from './copy'
import {
  branchFromTemplate,
  checkWorktreeBase,
  checkWorktreeBranch,
  cleanSlug,
  slugOf,
} from './names'
import {
  nativeEnsureRoot,
  nativeErrnoError,
  nativeIsIntact,
  nativeVerifyDotGit,
  runNativeWorktreeOp,
  type NativeGitExecResult,
  type NativeRemoveWorktreeOutput,
  type NativeWorktreeOpError,
  type NativeWorktreeOpsKernel,
} from './native'
import { runSetup } from './setup'
import { formatTooManyReposMessage, isLightweightAgentConfigDir } from './task-folder'

/** Checking out a large repository takes a while. */
export const WORKTREE_ADD_TIMEOUT_MS = 300_000
export const WORKTREE_REMOVE_TIMEOUT_MS = 120_000

export interface WorktreeGitDeps {
  exec: Exec
  platform: Platform
  homeDir: string
  /** Shares the host's Git capacity and shutdown signal with the native scheduler. */
  withNativeGit?: ExecRunner['withNativeGit']
  control?: ProcessControl
  now?: () => number
  /** Hex for a branch without a usable slug. */
  random?: () => string
  /** Retry backoff intervals in ms for transient Windows EBUSY locks; shortened in tests. */
  removeRetryDelaysMs?: readonly number[]
  /** Waits before retrying `git worktree add` when another worktree's `commondir` is unreadable. */
  addRetryDelaysMs?: readonly number[]
  /** Optional path canonicalization override for cross-platform tests. */
  realpath?: (value: string) => Promise<string>
  /** Optional `.git` pointer reader override for tests. */
  readDotGitPointer?: (dir: string) => Promise<string | null>
  log?: (level: 'info' | 'warn' | 'error', message: string) => void
  /** Optional native kernel override for tests. */
  kernel?: NativeWorktreeOpsKernel
}

/** Extracts the raw `gitdir:` target from a linked worktree `.git` file, stripping UTF-8 BOM. */
export function parseDotGitPointer(content: string): string | null {
  const firstLine =
    content
      .replace(/^\uFEFF/, '')
      .split(/\r?\n/, 1)[0]
      ?.trim() ?? ''
  const match = /^gitdir:\s*(.+)$/i.exec(firstLine)
  const target = match?.[1]?.trim() ?? ''
  return target === '' ? null : target
}

/**
 * Resolves a Git-reported path (from `.git` `gitdir:` or `git rev-parse`) against `baseDir`,
 * normalizing Windows backslashes, mixed separators, relative pointers, and MSYS `/c/...` paths.
 */
export function resolveGitPath(baseDir: string, rawPath: string, platform: Platform): string {
  const p = platform === 'win32' ? path.win32 : path.posix
  let cleaned = rawPath.replace(/^\uFEFF/, '').trim()
  if (platform === 'win32') {
    const msys = /^\/([A-Za-z])(?:\/(.*))?$/.exec(cleaned)
    if (msys) {
      cleaned = `${msys[1]!.toUpperCase()}:/${msys[2] ?? ''}`
    }
  }
  return p.resolve(baseDir, cleaned)
}

/** Verifies that `worktreePath` holds a valid linked-worktree `.git` file pointing to an existing directory. */
export function verifyWorktreeDotGit(
  worktreePath: string,
  platform: Platform,
): Promise<{ ok: true; gitDir: string } | { ok: false; reason: string }> {
  return nativeVerifyDotGit(worktreePath, platform)
}

function toExecResult(raw: NativeGitExecResult): ExecResult {
  return {
    code: raw.code,
    stdout: raw.stdout,
    stderr: raw.stderr,
    failure: (raw.failure as ExecFailure | null) ?? null,
    message: raw.message,
  }
}

function mapWorktreeOpError(error: NativeWorktreeOpError, platform: Platform): Error {
  switch (error.kind) {
    case 'repoUnborn':
      return invalidParams(t('worktree.repoUnborn', { path: error.path }))
    case 'baseNotFound':
      return invalidParams(t('worktree.baseNotFound', { base: JSON.stringify(error.base) }))
    case 'outsideRoot':
      return invalidParams(t('worktree.outsideRoot'))
    case 'namesTaken':
      return new HostError(
        'conflict',
        t('worktree.namesTaken', { first: error.first, last: error.last }),
      )
    case 'tooManyRepos':
      return invalidParams(
        formatTooManyReposMessage({
          baseMessage: t('worktree.tooManyRepos'),
          available: error.available,
          projectRoot: error.projectRoot,
          platform,
        }),
      )
    case 'repoNotInProject':
      return invalidParams(t('worktree.repoNotInProject', { path: error.path }))
    case 'noValidRepos':
      return invalidParams(t('worktree.noValidRepos'))
    case 'ambiguousRepo':
      return invalidParams(
        `Repository "${error.input}" matches multiple repositories in this project: ` +
          `${error.candidates.join(', ')}. Specify a relative path or full path instead.`,
      )
    case 'unusableBranch':
      return invalidParams(
        t('worktree.unusableBranch', {
          name: JSON.stringify(error.name),
          reason: t(`worktree.branchProblem.${error.reason}`, { max: MAX_BRANCH_LENGTH }),
        }),
        { field: 'branch' },
      )
    case 'invalidBase':
      return invalidParams(`${error.field} is not a branch or commit`, {
        field: error.field,
        reason: error.reason,
        max: error.max,
      })
    case 'unsavedCommits':
      return new HostError('conflict', t('worktree.unsavedCommits'))
    case 'changedSinceInspected':
      return new HostError('conflict', t('worktree.changedSinceInspected'))
    case 'notOfProject':
      return new HostError('conflict', t('worktree.notOfProject'))
    case 'notTaskFolder':
      return invalidParams(t('worktree.notTaskFolder'))
    case 'targetExists':
      return new HostError('conflict', t('worktree.targetExists', { path: error.path }))
    case 'branchGone':
      return notFound(t('worktree.branchGone', { branch: error.branch }))
    case 'branchDeleteFailed':
      return new HostError(
        'conflict',
        t('worktree.branchDeleteFailed', {
          branch: error.branch,
          reason: failureText(toExecResult(error.result)),
        }),
      )
    case 'gitCommandFailed':
      return new HostError('git_error', commandFailureText(error.label, toExecResult(error.result)))
    case 'rawGitError':
      return new HostError('git_error', error.message)
    case 'errno':
      return nativeErrnoError(error.code, error.message)
    case 'cancelled':
      return new HostError('git_error', 'Worktree operation was cancelled')
  }
}

export function createWorktreeGit(deps: WorktreeGitDeps): WorktreeGit {
  const { exec, platform, homeDir } = deps
  const p = platform === 'win32' ? path.win32 : path.posix
  const control = deps.control ?? processControl(platform)
  const now = deps.now ?? Date.now
  const random = deps.random ?? (() => randomBytes(3).toString('hex'))
  const mergeCacheId = randomUUID()

  function wantedBranch(
    request: Pick<WorktreeRequest, 'branch' | 'text' | 'template' | 'type' | 'issue'>,
  ): string {
    if (request.branch !== undefined && request.branch.trim() !== '') {
      return checkWorktreeBranch(request.branch.trim())
    }
    const slug = slugOf(request.text) || `session-${random().slice(0, 6)}`
    return checkWorktreeBranch(
      branchFromTemplate(request.template, { slug, type: request.type, issue: request.issue }),
    )
  }

  async function runOp<T>(
    payload: Record<string, unknown>,
    callbacks?: {
      takenByPullRequest?: (branch: string) => boolean
      stillWanted?: () => boolean
    },
  ): Promise<T> {
    const takenByPullRequest = callbacks?.takenByPullRequest
    const stillWanted = callbacks?.stillWanted
    const run = (context?: NativeGitContext) =>
      runNativeWorktreeOp<T>(
        {
          request: {
            platform,
            homeDir,
            mergeCacheId,
            nowMs: now(),
            savedCommitsDays: SAVED_COMMITS_DAYS,
            ...(deps.addRetryDelaysMs === undefined
              ? {}
              : { addRetryDelaysMs: [...deps.addRetryDelaysMs] }),
            ...(deps.removeRetryDelaysMs === undefined
              ? {}
              : { removeRetryDelaysMs: [...deps.removeRetryDelaysMs] }),
            ...(context
              ? {
                  execMode: 'native',
                  gitBinary: context.binary,
                  gitConcurrency: context.concurrency,
                  hostStatus: context.hostStatus,
                }
              : { execMode: 'callback' }),
            hasTakenByPr: takenByPullRequest !== undefined,
            hasStillWanted: stillWanted !== undefined,
            hasCustomRealpath: deps.realpath !== undefined,
            hasCustomReadDotGitPointer: deps.readDotGitPointer !== undefined,
            ...payload,
          },
          gitEnv: context?.env,
          signal: context?.signal,
          exec,
          takenByPullRequest,
          stillWanted,
          realpath: deps.realpath,
          readDotGitPointer: deps.readDotGitPointer,
          log: deps.log,
          kernel: deps.kernel,
        },
        (error) => mapWorktreeOpError(error, platform),
      )
    if (!deps.withNativeGit) return run()
    try {
      return await deps.withNativeGit(run)
    } catch (error) {
      if (error instanceof CommandError) throw new HostError('git_error', error.message)
      throw error
    }
  }

  async function rootFor(projectPath: string, root: string | null): Promise<string> {
    const name = folderName(projectPath, platform)
    const beside = root === null ? p.join(p.dirname(projectPath), `${name}-worktrees`) : undefined
    const fallback =
      root === null
        ? p.join(
            homeDir,
            '.kettu',
            'worktrees',
            `${name}-${createHash('sha256').update(pathKey(projectPath, platform)).digest('hex').slice(0, 8)}`,
          )
        : undefined
    const res = await nativeEnsureRoot({
      root,
      ...(beside === undefined ? {} : { beside }),
      ...(fallback === undefined ? {} : { fallback }),
      platform,
    })
    if (!res.ok || res.root === undefined) {
      throw nativeErrnoError(res.errorCode, res.errorMessage)
    }
    return res.root
  }

  function defaultBase(projectPath: string): Promise<string | null> {
    return runOp<string | null>({ op: 'defaultBase', projectPath })
  }

  function resolveLinkedWorktree(targetPath: string): Promise<LinkedWorktreeResolution> {
    return runOp<LinkedWorktreeResolution>({ op: 'resolveLinkedWorktree', targetPath })
  }

  async function create(request: WorktreeRequest): Promise<WorktreeRecord> {
    if (request.base !== undefined) checkWorktreeBase(request.base)
    const wanted = wantedBranch(request)
    const randomSuffixes = Array.from({ length: 5 }, () => random().slice(0, 6))
    return runOp<WorktreeRecord>(
      {
        op: 'create',
        projectPath: request.projectPath,
        ...(request.projectRoot === undefined ? {} : { projectRoot: request.projectRoot }),
        root: request.root,
        ...(request.base === undefined ? {} : { base: request.base }),
        wantedBranch: wanted,
        randomSuffixes,
        ...(request.repositories === undefined ? {} : { repositories: request.repositories }),
        ...(request.projectRepositories === undefined
          ? {}
          : { projectRepositories: request.projectRepositories }),
        ...(request.ignoreRepositories === undefined
          ? {}
          : { ignoreRepositories: request.ignoreRepositories }),
        ...(request.defaultRepositories === undefined
          ? {}
          : { defaultRepositories: request.defaultRepositories }),
      },
      { takenByPullRequest: request.takenByPullRequest },
    )
  }

  async function renameBranch(request: BranchRename): Promise<string | null> {
    const slug = cleanSlug(request.slug)
    if (slug === '') return null
    const current = checkWorktreeBranch(request.record.branch)
    const wanted = checkWorktreeBranch(
      branchFromTemplate(request.template, { slug, type: request.type, issue: request.issue }),
    )
    return runOp<string | null>(
      {
        op: 'renameBranch',
        projectPath: request.projectPath,
        record: request.record,
        current,
        wanted,
      },
      { takenByPullRequest: request.takenByPullRequest },
    )
  }

  // A session can run in a child repo. Its plain project root also supplied
  // Windows file copies such as AGENTS.md, which must be compared at that root.
  function inspectionContext(projectPath: string, record: WorktreeRecord) {
    if (platform === 'win32' && record.cwd && record.repositories?.length) {
      for (const copy of record.agentCopies ?? []) {
        const source = p.dirname(copy.source)
        const target = p.dirname(copy.path)
        if (
          isLightweightAgentConfigDir(p.basename(copy.path)) &&
          samePath(target, record.path, platform) &&
          isInside(projectPath, source, platform) &&
          samePath(p.join(target, p.relative(source, projectPath)), record.cwd, platform)
        ) {
          return { projectPath: source, record: { ...record, cwd: target } }
        }
      }
    }
    return { projectPath, record }
  }

  function inspect(projectPath: string, record: WorktreeRecord): Promise<WorktreeInspection> {
    return runOp<WorktreeInspection>({ op: 'inspect', ...inspectionContext(projectPath, record) })
  }

  async function remove(
    projectPath: string,
    record: WorktreeRecord,
    options: RemoveWorktreeOptions,
  ): Promise<RemoveWorktreeResult> {
    const raw = await runOp<NativeRemoveWorktreeOutput>(
      {
        op: 'remove',
        ...inspectionContext(projectPath, record),
        branchMode: options.branch,
        expected: options.expected,
        confirmed: options.confirmed === true,
        ...(options.onlySettled ? { onlySettled: true } : {}),
        ...(options.finishLeftover ? { finishLeftover: true } : {}),
      },
      { stillWanted: options.stillWanted },
    )
    const saved = raw.saved?.length ? { saved: raw.saved } : {}
    if (!raw.kept || raw.kept.length === 0) {
      return { branchDeleted: raw.branchDeleted, ...saved }
    }
    const kept: WorktreeKeptRepository[] = raw.kept.map((item) => ({
      repo: item.repo,
      path: item.path,
      reason:
        item.kind === 'uncommitted'
          ? t('worktree.keptUncommitted', { repo: item.repoName, count: item.count ?? 0 })
          : t('worktree.keptNested', { repo: item.repoName }),
    }))
    return { branchDeleted: raw.branchDeleted, ...saved, kept }
  }

  function addRepository(request: AddRepositoryRequest): Promise<WorktreeRepositoryRecord> {
    return runOp<WorktreeRepositoryRecord>({
      op: 'addRepository',
      projectRoot: request.projectRoot,
      sessionCwd: request.sessionCwd,
      record: request.record,
      repositoryPath: request.repositoryPath,
      ...(request.base === undefined ? {} : { base: request.base }),
    })
  }

  async function recreate(
    projectPath: string,
    record: WorktreeRecord,
    options?: RecreateWorktreeOptions,
  ): Promise<AgentDirCopy[]> {
    return runOp<AgentDirCopy[]>({
      op: 'recreate',
      projectPath,
      record,
      ...(options?.projectRoot === undefined ? {} : { projectRoot: options.projectRoot }),
      ...(options?.projectRepositories === undefined
        ? {}
        : { projectRepositories: options.projectRepositories }),
    })
  }

  async function prune(projectPath: string, record?: WorktreeRecord): Promise<void> {
    await runOp<null>({
      op: 'prune',
      projectPath,
      ...(record === undefined ? {} : { record }),
    })
  }

  async function isIntact(record: WorktreeRecord): Promise<boolean> {
    return nativeIsIntact({
      path: record.path,
      ...(record.cwd === undefined ? {} : { cwd: record.cwd }),
      ...(record.repositories && record.repositories.length > 0
        ? { repositories: record.repositories.map((entry) => entry.path) }
        : {}),
      platform,
    })
  }

  return {
    rootFor,
    defaultBase,
    resolveLinkedWorktree,
    create,
    renameBranch,
    copyLocalFiles: (projectPath, worktreePath, extra) =>
      copyLocalFiles(exec, platform, projectPath, worktreePath, extra),
    runSetup: (command, options) => runSetup(command, options, { platform, control, now }),
    inspect,
    remove,
    addRepository,
    recreate,
    prune,
    sweepSaved: async (projectPath) => {
      await runOp<null>({ op: 'sweepSaved', projectPath })
    },
    isIntact,
  }
}
