// Runs a project's setup command in a new worktree, through the user's shell, on the Rust host
// kernel's Tokio runtime and stops its whole process tree when it runs out of time or is cancelled.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import { LOG_LIMIT } from '../git/operations'
import { mergeExecEnv } from '../native-exec'
import { killSurvivors, terminateTrees, type ProcessControl } from '../process-tree'
import { defaultShell } from '../shell-env'
import type { SetupOptions, SetupRun } from './api'
import {
  spawnNativeWorktreeSetup,
  type NativeWorktreeSetupHandle,
  type NativeWorktreeSetupKernel,
  type NativeWorktreeSetupOutput,
} from './native'

/** How long a stopped command gets after `SIGTERM` before `SIGKILL`. */
export const SETUP_STOP_GRACE_MS = 3_000
/** How long output may still arrive after the command exits, from what it left running. */
const DRAIN_MS = 1_000
/** Upper bound before calling `handle.cancel()` if POSIX `ps` listing is slow. */
const TREE_LIST_CANCEL_DELAY_MS = 250
const GONE_POLL_MS = 50
const GONE_WAIT_MS = 5_000

async function waitForExit(
  control: ProcessControl,
  members: readonly { pid: number }[],
): Promise<void> {
  const alive = ({ pid }: { pid: number }): boolean => {
    try {
      control.kill(pid, 0)
      return true
    } catch {
      return false
    }
  }
  for (let waited = 0; waited < GONE_WAIT_MS && members.some(alive); waited += GONE_POLL_MS) {
    await control.delay(GONE_POLL_MS)
  }
}

export interface ShellCommand {
  file: string
  args: string[]
  /** cmd.exe parses its own command line, so the quotes are written as it expects. */
  verbatim: boolean
}

export function shellCommand(
  command: string,
  platform: Platform,
  env: NodeJS.ProcessEnv,
): ShellCommand {
  if (platform === 'win32') {
    const file = env.ComSpec ?? env.COMSPEC ?? 'cmd.exe'
    return { file, args: ['/d', '/s', '/c', `"${command}"`], verbatim: true }
  }
  const file = defaultShell(platform, env)
  const name = path.posix.basename(file)
  // csh and tcsh accept `-l` only as their sole flag.
  const args = name === 'tcsh' || name === 'csh' ? ['-c', command] : ['-l', '-c', command]
  return { file, args, verbatim: false }
}

export interface SetupDeps {
  platform: Platform
  control: ProcessControl
  now: () => number
  /** Optional kernel override for unit tests. Defaults to the native host kernel. */
  kernel?: NativeWorktreeSetupKernel
}

function clampMs(value: number): number {
  if (!Number.isFinite(value) || value < 0) return 0
  return Math.min(Math.trunc(value), 0xffff_ffff)
}

/** Never rejects: a command that fails, cannot start or is stopped is in the result. */
export async function runSetup(
  command: string,
  options: SetupOptions,
  deps: SetupDeps,
): Promise<SetupRun> {
  if (options.signal?.aborted) return { exitCode: null, timedOut: false, tail: '' }
  const rawEnv: NodeJS.ProcessEnv = {
    ...options.env,
    KETTU_PROJECT_PATH: options.projectPath,
    KETTU_WORKTREE_PATH: options.cwd,
    KETTU_WORKTREE_ROOT: options.cwd,
    ...(options.branch !== undefined ? { KETTU_WORKTREE_BRANCH: options.branch } : {}),
    ...(options.repositories !== undefined
      ? { KETTU_WORKTREE_REPOSITORIES: options.repositories.join('\n') }
      : {}),
  }
  const shell = shellCommand(command, deps.platform, rawEnv)
  const env = mergeExecEnv([rawEnv], deps.platform)
  const timeoutMs = clampMs(options.timeoutMs)

  let handle: NativeWorktreeSetupHandle
  try {
    handle = await spawnNativeWorktreeSetup(
      {
        command: shell.file,
        args: shell.args,
        cwd: options.cwd,
        env,
        windowsVerbatimArguments: shell.verbatim,
        // Allow the POSIX timer to snapshot escaped descendants before native group teardown.
        timeoutMs:
          deps.platform === 'win32' ? timeoutMs : clampMs(timeoutMs + TREE_LIST_CANCEL_DELAY_MS),
        stopGraceMs: SETUP_STOP_GRACE_MS,
        drainMs: DRAIN_MS,
        tailLimitBytes: LOG_LIMIT,
        streamOutput: options.onOutput !== undefined,
      },
      deps.kernel,
    )
  } catch (error) {
    return {
      exitCode: null,
      timedOut: false,
      tail: error instanceof Error ? error.message : String(error),
    }
  }

  const startedAt = deps.now()
  const state = {
    stopped: false,
    timedOutByTimer: false,
    waitSettled: false,
    stopPromise: Promise.resolve(),
  }

  const stop = (sweepTree = true): void => {
    if (state.stopped) return
    state.stopped = true
    const seenAt = deps.now()
    if (sweepTree && deps.platform !== 'win32' && handle.pid > 0) {
      let cancelledNative = false
      const cancelNative = (): void => {
        if (cancelledNative) return
        cancelledNative = true
        handle.cancel()
      }
      // Snapshot the POSIX process tree before cancelling so descendants that moved into another
      // process group are discovered before reparenting; bound the wait so slow `ps` never stalls
      // cancellation.
      const cancelTimer = setTimeout(cancelNative, TREE_LIST_CANCEL_DELAY_MS)
      cancelTimer.unref?.()
      state.stopPromise = terminateTrees(deps.control, [{ pid: handle.pid, startedAt, seenAt }])
        .then((terminated) => {
          clearTimeout(cancelTimer)
          cancelNative()
          if (terminated.members.length === 0) return
          // Re-verify process start times after grace before SIGKILLing survivors so a recycled
          // PID is never signalled.
          return deps.control
            .delay(SETUP_STOP_GRACE_MS)
            .then(async () => {
              if (deps.control.signalUnixTree) {
                await killSurvivors(deps.control, terminated)
                await waitForExit(deps.control, terminated.members)
                return
              }
              const after = await deps.control.list().catch(() => null)
              // Both timestamps come from kernel snapshots, not an estimated JS launch time.
              // If the second snapshot failed, only native group termination is safe.
              if (after === null) return
              const starts = new Map(terminated.members.map((row) => [row.pid, row.startedAt]))
              const verified = after.filter(
                (row) => row.startedAt > 0 && starts.get(row.pid) === row.startedAt,
              )
              if (verified.length === 0) return
              await killSurvivors(deps.control, { ...terminated, members: verified })
              await waitForExit(deps.control, verified)
            })
            .catch(() => undefined)
        })
        .catch(() => {
          clearTimeout(cancelTimer)
          cancelNative()
        })
    } else {
      handle.cancel()
    }
  }

  const onAbort = (): void => stop(!state.waitSettled)
  options.signal?.addEventListener('abort', onAbort, { once: true })
  // The Windows job has its own deadline. On POSIX a shell that exited on
  // time may still have open pipes while its background children run.
  const timer =
    deps.platform === 'win32'
      ? undefined
      : setTimeout(() => {
          if (state.waitSettled || state.stopped || handle.exited) return
          state.timedOutByTimer = true
          stop(true)
        }, timeoutMs)
  timer?.unref?.()
  if (options.signal?.aborted) stop(true)

  const drainOutput: Promise<{ error: unknown | null }> = options.onOutput
    ? (async () => {
        const emit = options.onOutput!
        for (;;) {
          const chunk = await handle.nextChunk()
          if (chunk === null) break
          if (chunk !== '') emit(chunk)
        }
        return { error: null }
      })().catch((error: unknown) => {
        stop(!state.waitSettled)
        return { error }
      })
    : Promise.resolve({ error: null })

  const waitRun: Promise<
    { ok: true; output: NativeWorktreeSetupOutput } | { ok: false; error: unknown }
  > = handle.wait().then(
    (output) => {
      state.waitSettled = true
      return { ok: true as const, output }
    },
    (error: unknown) => {
      state.waitSettled = true
      stop(true)
      return { ok: false as const, error }
    },
  )

  try {
    const [waited, drained] = await Promise.all([waitRun, drainOutput])
    // If the native timeout fired slightly ahead of the JS timer on POSIX, still sweep any
    // descendants that escaped the root process group (bounded by `startedAt` and `seenAt`).
    if (waited.ok && waited.output.timedOut && !state.stopped) {
      stop(true)
    }
    await state.stopPromise
    const callbackError = drained.error
    if (waited.ok) {
      const timedOut = waited.output.timedOut || state.timedOutByTimer
      const failed = state.stopped || waited.output.cancelled || timedOut || callbackError !== null
      const fallbackMessage =
        callbackError instanceof Error
          ? callbackError.message
          : callbackError !== null
            ? String(callbackError)
            : ''
      return {
        exitCode: failed ? null : waited.output.exitCode,
        timedOut,
        tail: waited.output.tail || fallbackMessage,
      }
    }
    const err = waited.error ?? callbackError
    return {
      exitCode: null,
      timedOut: state.timedOutByTimer,
      tail: err instanceof Error ? err.message : String(err),
    }
  } finally {
    clearTimeout(timer)
    options.signal?.removeEventListener('abort', onAbort)
  }
}
