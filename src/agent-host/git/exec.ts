// Runs git, gh, glab, and related child processes through the Rust host kernel:
// never through a shell, always with a timeout and bounded output.

import { execFile as runFile, type ChildProcess } from 'node:child_process'
import { access } from 'node:fs/promises'
import { getEnv as getEnvVariable } from '../find-command'
import { t, tEnglish } from '../i18n'
import { hostKernel } from '../native-kernel'
import { findWindowsExecutable } from './executable'
import {
  mergeExecEnv,
  runNativeExec,
  type ActiveExecHandle,
  type NativeExecKernel,
  type NativeExecResult,
} from '../native-exec'
import {
  appendGitConfig,
  BASE_GIT_OVERRIDES,
  hardenGitExec,
  isGitExecutable,
  NETWORK_GIT_SUBCOMMANDS,
  parseGitInvocation,
} from './safe-config'

export type ExecFailure =
  'not-found' | 'cwd-missing' | 'timeout' | 'max-buffer' | 'killed' | 'spawn'

export interface ExecResult {
  /** The exit code; null when the process did not exit on its own (see `failure`). */
  code: number | null
  stdout: string
  stderr: string
  /** The output as the command wrote it, when `bytes` asked for it. */
  stdoutBytes?: Buffer
  /** Why there is no exit code, or null when the process ran to its end. */
  failure: ExecFailure | null
  message: string
  /** Wall-clock execution time of the child process in ms, excluding pool queue wait. */
  durationMs?: number
}

export type ExecPriority = 'normal' | 'low'

export interface ExecOptions {
  cwd?: string
  timeoutMs: number
  /** Optional wait limit in the pool queue; when set (or for `gh` / `git status`), kept separate from `timeoutMs`. */
  queueTimeoutMs?: number
  /** Queue scheduling priority; `'normal'` runs ahead of queued `'low'` background tasks. */
  priority?: ExecPriority
  /** Merged over the base environment. */
  env?: NodeJS.ProcessEnv
  maxBuffer?: number
  /** Also keeps the output's bytes, for a file's contents, which may not be UTF-8. */
  bytes?: boolean
  /** Optional input bytes written to stdin before closing it (e.g. `git hash-object --stdin`). */
  stdin?: Buffer | string
  /** Optional abort signal respected while queued and while running. */
  signal?: AbortSignal
}

/** Never rejects: every outcome is in the result. */
export type Exec = (
  file: string,
  args: readonly string[],
  options: ExecOptions,
) => Promise<ExecResult>

export interface NativeGitContext {
  binary: string
  env: Record<string, string>
  concurrency: number
  hostStatus: boolean
  signal: AbortSignal
}

const execEnvs = new WeakMap<Exec, () => NodeJS.ProcessEnv>()

/** Returns the base environment supplier for an `Exec` built by `createExec`, if known. */
export function execBaseEnv(exec: Exec): NodeJS.ProcessEnv | undefined {
  return execEnvs.get(exec)?.()
}

export interface ExecRunner {
  exec: Exec
  withNativeGit<T>(run: (context: NativeGitContext) => Promise<T>): Promise<T>
  /** Terminates every running child tree and makes later results report `killed`. */
  killAll(): Promise<void>
}

// No locale: the few human-readable outputs that are matched (shortstat, error
// messages) must not be translated. The rest keeps git, gh, and glab from waiting for input.
export const CHILD_ENV: NodeJS.ProcessEnv = {
  GIT_OPTIONAL_LOCKS: '0',
  GIT_TERMINAL_PROMPT: '0',
  GIT_PAGER: 'cat',
  GCM_INTERACTIVE: 'never',
  GH_PROMPT_DISABLED: '1',
  GH_NO_UPDATE_NOTIFIER: '1',
  GLAB_CHECK_UPDATE: 'false',
  NO_PROMPT: '1',
  LC_ALL: 'C',
}

const DEFAULT_MAX_BUFFER = 32 * 1024 * 1024
/** Default concurrency fallback when a single shared pool is requested. */
export const DEFAULT_EXEC_MAX_CONCURRENCY = 8
export const LOCAL_GIT_POOL_LIMIT = 6
/** Dedicated low-concurrency cap for heavy filesystem-scanning `git status` commands. */
export const STATUS_GIT_POOL_LIMIT = 2
const NETWORK_GIT_POOL_LIMIT = 2
const GH_POOL_LIMIT = 3
/** Multiplies `timeoutMs` for `gh` pool queue waiting so bursts do not expire before running. */
export const GH_QUEUE_TIMEOUT_MULTIPLIER = 6
/** Multiplies `timeoutMs` for `git status` queue waiting so queued scans do not starve behind a slow repo. */
export const STATUS_QUEUE_TIMEOUT_MULTIPLIER = 6

export type ExecPoolKind = 'local' | 'status' | 'network' | 'gh'

/** Separates heavy `git status`, network git, and `gh`/`glab` from fast local git commands. */
export function classifyExecPool(file: string, args: readonly string[]): ExecPoolKind {
  const base = file.replace(/^.*[\\/]/, '').toLowerCase()
  if (base === 'gh' || base === 'gh.exe' || base === 'glab' || base === 'glab.exe') return 'gh'
  if (isGitExecutable(file)) {
    const { subcommand } = parseGitInvocation(args, undefined)
    if (subcommand === 'status') return 'status'
    if (subcommand !== null && NETWORK_GIT_SUBCOMMANDS.has(subcommand)) return 'network'
  }
  return 'local'
}

export interface CreateExecOptions {
  platform?: NodeJS.Platform
  /** Replaces the Windows lookup, for tests. */
  find?: (name: string, env: NodeJS.ProcessEnv) => Promise<string | null>
  /** Replaces the native host kernel, for tests. */
  kernel?: NativeExecKernel
  /** Single shared concurrency limit; falls back to per-kind pools when omitted or <= 0. */
  maxConcurrency?: number
  /** Waited for before a command that reaches the network, so it gets the environment of now. */
  ready?: () => Promise<void>
}

interface ActiveNativeExecution {
  cancel(): void
  done: Promise<void>
}

function controlledNativeErrorMessage(error: unknown): string {
  if (error instanceof RangeError) return 'Invalid command execution limit'
  return 'Failed to run native command'
}

export function createExec(
  getEnv: () => NodeJS.ProcessEnv,
  {
    platform = process.platform,
    find = findWindowsExecutable,
    kernel,
    maxConcurrency,
    ready,
  }: CreateExecOptions = {},
): ExecRunner {
  const explicitLimit =
    typeof maxConcurrency === 'number' && Number.isFinite(maxConcurrency) && maxConcurrency >= 1
      ? Math.trunc(maxConcurrency)
      : null
  const activeNative = new Set<ActiveNativeExecution>()
  const resolved = new Map<string, string>()
  let stopped = false
  let stopping: Promise<void> | null = null

  interface SlotWaiter {
    priority: ExecPriority
    settled: boolean
    grant(): void
    cancel(result: ExecResult): void
  }

  interface ExecPool {
    limit: number
    active: number
    waiters: SlotWaiter[]
  }

  const singlePool: ExecPool | null =
    explicitLimit !== null ? { limit: explicitLimit, active: 0, waiters: [] } : null
  const pools: Record<ExecPoolKind, ExecPool> = {
    local: singlePool ?? { limit: LOCAL_GIT_POOL_LIMIT, active: 0, waiters: [] },
    status: singlePool ?? { limit: STATUS_GIT_POOL_LIMIT, active: 0, waiters: [] },
    network: singlePool ?? { limit: NETWORK_GIT_POOL_LIMIT, active: 0, waiters: [] },
    gh: singlePool ?? { limit: GH_POOL_LIMIT, active: 0, waiters: [] },
  }
  const allPools: ExecPool[] = singlePool
    ? [singlePool]
    : [pools.local, pools.status, pools.network, pools.gh]

  function cancelledResult(signal: AbortSignal | undefined): ExecResult | null {
    if (stopped) return failed('killed', 'The git service was disposed')
    if (signal?.aborted) return failed('killed', 'The command was aborted')
    return null
  }

  function releaseSlot(pool: ExecPool): void {
    if (pool.active > 0) pool.active -= 1
    while (pool.active < pool.limit && pool.waiters.length > 0) {
      const next = pool.waiters.shift()!
      if (next.settled) continue
      pool.active += 1
      next.grant()
      return
    }
  }

  /**
   * Acquires a concurrency slot, waiting asynchronously when full while honoring
   * `signal`, queue deadline, and `killAll()` so no path leaks slots or deadlocks.
   */
  function acquireSlot(
    pool: ExecPool,
    timeoutMs: number,
    deadline: number,
    signal: AbortSignal | undefined,
    priority: ExecPriority,
  ): Promise<{ granted: true; release(): void } | { granted: false; result: ExecResult }> {
    const cancelled = cancelledResult(signal)
    if (cancelled) return Promise.resolve({ granted: false, result: cancelled })
    const makeRelease = (): (() => void) => {
      let released = false
      return () => {
        if (released) return
        released = true
        releaseSlot(pool)
      }
    }
    if (pool.active < pool.limit) {
      pool.active += 1
      return Promise.resolve({ granted: true, release: makeRelease() })
    }
    const waitMs = deadline - Date.now()
    if (waitMs <= 0) {
      return Promise.resolve({
        granted: false,
        result: failed('timeout', `timed out after ${timeoutMs} ms`),
      })
    }

    return new Promise((resolve) => {
      let timer: ReturnType<typeof setTimeout> | undefined
      const cleanup = (): void => {
        if (timer !== undefined) {
          clearTimeout(timer)
          timer = undefined
        }
        signal?.removeEventListener('abort', onAbort)
      }
      const removeFromQueue = (): void => {
        const idx = pool.waiters.indexOf(waiter)
        if (idx >= 0) pool.waiters.splice(idx, 1)
      }
      const waiter: SlotWaiter = {
        priority,
        settled: false,
        grant() {
          if (waiter.settled) {
            releaseSlot(pool)
            return
          }
          waiter.settled = true
          cleanup()
          resolve({ granted: true, release: makeRelease() })
        },
        cancel(result) {
          if (waiter.settled) return
          waiter.settled = true
          cleanup()
          removeFromQueue()
          resolve({ granted: false, result })
        },
      }
      const onAbort = (): void => {
        waiter.cancel(failed('killed', 'The command was aborted'))
      }
      if (signal) signal.addEventListener('abort', onAbort, { once: true })
      timer = setTimeout(() => {
        waiter.cancel(failed('timeout', `timed out after ${timeoutMs} ms`))
      }, waitMs)
      timer.unref?.()
      if (priority === 'low') {
        pool.waiters.push(waiter)
      } else {
        const firstLow = pool.waiters.findIndex((entry) => entry.priority === 'low')
        if (firstLow >= 0) pool.waiters.splice(firstLow, 0, waiter)
        else pool.waiters.push(waiter)
      }
    })
  }

  // On Windows the command is found here, because CreateProcess looks in the working
  // directory first and the working directory is a repository we do not trust.
  async function commandPath(file: string, env: Record<string, string>): Promise<string | null> {
    if (platform !== 'win32') return file
    const key = `${file}\0${getEnvVariable(env, 'PATH', 'win32') ?? ''}\0${getEnvVariable(env, 'PATHEXT', 'win32') ?? '.COM;.EXE'}`
    const known = resolved.get(key)
    if (known !== undefined) return known
    const found = await find(file, env)
    // A miss is not cached: the command may be installed a moment later.
    if (found !== null) resolved.set(key, found)
    return found
  }

  async function runNative(
    command: string,
    args: readonly string[],
    cwd: string | undefined,
    env: Record<string, string>,
    execTimeoutMs: number,
    messageTimeoutMs: number,
    maxBuffer: number,
    keepBytes: boolean,
    signal: AbortSignal | undefined,
  ): Promise<ExecResult> {
    const execStartedAt = Date.now()
    let resolveDone!: () => void
    const done = new Promise<void>((resolve) => {
      resolveDone = resolve
    })
    let registered: ActiveNativeExecution | null = null
    let capturedStdout: Buffer | undefined
    const execKernel: NativeExecKernel | undefined = keepBytes
      ? {
          createExecCancel() {
            const inner = (kernel ?? hostKernel()).createExecCancel()
            return {
              async run(request) {
                const output = await inner.run(request)
                capturedStdout = output.stdout
                return output
              },
              cancel() {
                inner.cancel()
              },
              dispose() {
                inner.dispose()
              },
            }
          },
        }
      : kernel
    const finishActive = (): boolean => {
      if (registered) {
        activeNative.delete(registered)
        registered = null
      }
      resolveDone()
      return stopped
    }

    try {
      const outcome = await runNativeExec({
        command,
        args: [...args],
        cwd,
        env,
        envNormalized: true,
        platform,
        timeoutMs: execTimeoutMs,
        maxBuffer,
        signal,
        kernel: execKernel,
        registerActive: (handle: ActiveExecHandle) => {
          if (stopped) return false
          registered = { cancel: handle.kill, done }
          activeNative.add(registered)
          return true
        },
        unregisterActive: finishActive,
      })
      const durationMs = Math.max(0, Date.now() - execStartedAt)
      return toExecResult(
        outcome,
        messageTimeoutMs,
        durationMs,
        () => resolved.clear(),
        capturedStdout,
      )
    } catch (error) {
      finishActive()
      const durationMs = Math.max(0, Date.now() - execStartedAt)
      return failed('spawn', controlledNativeErrorMessage(error), durationMs)
    }
  }

  const exec: Exec = async (file, args, options) => {
    const earlyCancel = cancelledResult(options.signal)
    if (earlyCancel) return earlyCancel
    const poolKind = classifyExecPool(file, args)
    if (ready && (poolKind === 'network' || poolKind === 'gh')) await ready()
    const startedAt = Date.now()
    const baseEnv = mergeExecEnv([getEnv(), CHILD_ENV, options.env], platform)
    let command: string | null
    try {
      command = await commandPath(file, baseEnv)
    } catch (error) {
      return cancelledResult(options.signal) ?? failed('spawn', controlledNativeErrorMessage(error))
    }
    const afterLookupCancel = cancelledResult(options.signal)
    if (afterLookupCancel) return afterLookupCancel
    if (command === null) return failed('not-found', 'Command was not found on PATH')

    // Separate queue wait from per-command execution timeout for `gh` and `git status`
    // (or explicit `queueTimeoutMs`) so queued bursts do not consume their execution budget.
    const separateQueueTimeout =
      poolKind === 'gh' || poolKind === 'status' || options.queueTimeoutMs !== undefined
    const queueTimeoutMs =
      options.queueTimeoutMs ??
      (poolKind === 'gh'
        ? options.timeoutMs * GH_QUEUE_TIMEOUT_MULTIPLIER
        : poolKind === 'status'
          ? options.timeoutMs * STATUS_QUEUE_TIMEOUT_MULTIPLIER
          : options.timeoutMs)
    const queueDeadline = (separateQueueTimeout ? Date.now() : startedAt) + queueTimeoutMs
    const pool = pools[poolKind]
    const priority: ExecPriority = options.priority ?? 'normal'
    const slot = await acquireSlot(pool, queueTimeoutMs, queueDeadline, options.signal, priority)
    if (!slot.granted) return slot.result

    try {
      const afterSlotCancel = cancelledResult(options.signal)
      if (afterSlotCancel) return afterSlotCancel
      let execArgs = args
      let env = baseEnv
      if (isGitExecutable(file)) {
        // Inspect only granted commands, after queueing, so a burst cannot start unbounded
        // config/index scans and a queued command sees the latest repository settings.
        try {
          const hardened = await hardenGitExec(args, baseEnv, options.cwd, options.env)
          execArgs = hardened.args
          env = mergeExecEnv([hardened.env], platform)
        } catch (error) {
          return (
            cancelledResult(options.signal) ?? failed('spawn', controlledNativeErrorMessage(error))
          )
        }
        const afterConfigCancel = cancelledResult(options.signal)
        if (afterConfigCancel) return afterConfigCancel
      }
      let execTimeoutMs: number
      if (separateQueueTimeout) {
        execTimeoutMs = options.timeoutMs
      } else {
        const remainingMs = queueDeadline - Date.now()
        if (remainingMs <= 0) {
          return failed('timeout', `timed out after ${options.timeoutMs} ms`)
        }
        // Grant at least half the timeout window after waiting so a newly started child is not killed early.
        execTimeoutMs = Math.max(
          remainingMs,
          Math.min(options.timeoutMs, Math.ceil(options.timeoutMs * 0.5)),
        )
      }

      if (options.stdin !== undefined) {
        return await runWithStdin(
          command,
          execArgs,
          options.cwd,
          env,
          execTimeoutMs,
          options.timeoutMs,
          options.maxBuffer ?? DEFAULT_MAX_BUFFER,
          options.bytes === true,
          options.stdin,
          options.signal,
        )
      }

      return await runNative(
        command,
        execArgs,
        options.cwd,
        env,
        execTimeoutMs,
        options.timeoutMs,
        options.maxBuffer ?? DEFAULT_MAX_BUFFER,
        options.bytes === true,
        options.signal,
      )
    } finally {
      slot.release()
    }
  }

  async function runWithStdin(
    command: string,
    args: readonly string[],
    cwd: string | undefined,
    env: Record<string, string>,
    execTimeoutMs: number,
    messageTimeoutMs: number,
    maxBuffer: number,
    keepBytes: boolean,
    stdinPayload: Buffer | string,
    signal: AbortSignal | undefined,
  ): Promise<ExecResult> {
    const execStartedAt = Date.now()
    let resolveDone!: () => void
    const done = new Promise<void>((resolve) => {
      resolveDone = resolve
    })
    return await new Promise<ExecResult>((resolve) => {
      const elapsedMs = (): number => Math.max(0, Date.now() - execStartedAt)
      let child: ChildProcess | null = null
      let timer: ReturnType<typeof setTimeout> | undefined
      let timedOut = false
      let aborted = false
      let registered: ActiveNativeExecution | null = null
      const finish = (result: ExecResult): void => {
        if (timer !== undefined) {
          clearTimeout(timer)
          timer = undefined
        }
        signal?.removeEventListener('abort', onAbort)
        if (registered) {
          activeNative.delete(registered)
          registered = null
        }
        resolveDone()
        resolve(result)
      }
      const killChild = (): void => {
        try {
          child?.kill()
        } catch {
          // ignore
        }
      }
      const onAbort = (): void => {
        aborted = true
        killChild()
      }
      if (stopped) {
        finish(failed('killed', 'The git service was disposed', elapsedMs()))
        return
      }
      if (signal?.aborted) {
        finish(failed('killed', 'The command was aborted', elapsedMs()))
        return
      }
      try {
        child = runFile(
          command,
          [...args],
          {
            cwd,
            env,
            maxBuffer,
            windowsHide: true,
            encoding: keepBytes ? 'buffer' : 'utf8',
          },
          (error, out, err) => {
            const stdout = out.toString()
            const stderr = err.toString()
            const kept = typeof out === 'string' ? {} : { stdoutBytes: out }
            const durationMs = elapsedMs()
            if (aborted) {
              finish({
                code: null,
                stdout,
                stderr,
                failure: 'killed',
                message: 'The command was aborted',
                durationMs,
              })
              return
            }
            if (stopped) {
              finish({
                code: null,
                stdout,
                stderr,
                failure: 'killed',
                message: 'The git service was disposed',
                durationMs,
              })
              return
            }
            if (!error) {
              finish({
                code: 0,
                stdout,
                stderr,
                ...kept,
                failure: null,
                message: '',
                durationMs,
              })
              return
            }
            if (timedOut) {
              finish({
                code: null,
                stdout,
                stderr,
                failure: 'timeout',
                message: `timed out after ${messageTimeoutMs} ms`,
                durationMs,
              })
              return
            }
            const code: unknown = (error as NodeJS.ErrnoException & { code?: unknown }).code
            if (typeof code === 'number') {
              finish({ code, stdout, stderr, failure: null, message: error.message, durationMs })
              return
            }
            if (code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') {
              finish({
                code: null,
                stdout,
                stderr,
                ...kept,
                failure: 'max-buffer',
                message: error.message,
                durationMs,
              })
              return
            }
            const checkCwd =
              code === 'ENOENT' && cwd
                ? access(cwd)
                    .then(() => 'not-found' as const)
                    .catch(() => 'cwd-missing' as const)
                : Promise.resolve(code === 'ENOENT' ? ('not-found' as const) : ('spawn' as const))
            void checkCwd.then((failure) => {
              if (failure === 'not-found') resolved.clear()
              finish({
                code: null,
                stdout,
                stderr,
                ...kept,
                failure,
                message: error.message,
                durationMs,
              })
            })
          },
        )
      } catch (error) {
        finish(failed('spawn', error instanceof Error ? error.message : String(error), elapsedMs()))
        return
      }
      registered = { cancel: killChild, done }
      activeNative.add(registered)
      if (signal) {
        if (signal.aborted) onAbort()
        else signal.addEventListener('abort', onAbort, { once: true })
      }
      timer = setTimeout(() => {
        timedOut = true
        killChild()
      }, execTimeoutMs)
      child.stdin?.on('error', () => {})
      child.stdin?.end(stdinPayload)
    })
  }

  // One native worktree operation may issue several independent local Git
  // commands. Claim one normal slot, then borrow only currently idle slots.
  // A single operation can use at most half the pool, rounded up.
  async function withNativeGit<T>(run: (context: NativeGitContext) => Promise<T>): Promise<T> {
    const early = cancelledResult(undefined)
    if (early) throw new CommandError('git', early)
    const deadline = Date.now() + GIT_TIMEOUT_MS
    const baseEnv = mergeExecEnv([getEnv(), CHILD_ENV], platform)
    const env = mergeExecEnv([appendGitConfig(baseEnv, BASE_GIT_OVERRIDES)], platform)
    let binary: string | null
    try {
      binary = await commandPath('git', env)
    } catch (error) {
      throw new CommandError(
        'git',
        cancelledResult(undefined) ?? failed('spawn', controlledNativeErrorMessage(error)),
      )
    }
    if (binary === null)
      throw new CommandError('git', failed('not-found', 'Command was not found on PATH'))
    const pool = pools.local
    const slot = await acquireSlot(pool, GIT_TIMEOUT_MS, deadline, undefined, 'normal')
    if (!slot.granted) throw new CommandError('git', slot.result)
    const extra = pool.waiters.length
      ? 0
      : Math.min(Math.ceil(pool.limit / 2) - 1, pool.limit - pool.active)
    pool.active += extra
    const controller = new AbortController()
    const done = Promise.withResolvers<void>()
    const active = { cancel: () => controller.abort(), done: done.promise }
    try {
      const afterSlot = cancelledResult(undefined)
      if (afterSlot) throw new CommandError('git', afterSlot)
      activeNative.add(active)
      return await run({
        binary,
        env,
        concurrency: 1 + extra,
        hostStatus: pools.status !== pool,
        signal: controller.signal,
      })
    } finally {
      activeNative.delete(active)
      slot.release()
      for (let i = 0; i < extra; i++) releaseSlot(pool)
      done.resolve()
    }
  }

  execEnvs.set(exec, getEnv)

  return {
    exec,
    withNativeGit,
    killAll() {
      stopped = true
      for (const pool of allPools) {
        for (const waiter of pool.waiters.splice(0)) {
          waiter.cancel(failed('killed', 'The git service was disposed'))
        }
      }
      const pending: Promise<void>[] = []
      for (const entry of activeNative) {
        entry.cancel()
        pending.push(entry.done)
      }
      if (pending.length === 0) return stopping ?? Promise.resolve()
      const current = Promise.allSettled(pending).then(() => undefined)
      stopping = stopping ? Promise.all([stopping, current]).then(() => undefined) : current
      return stopping
    },
  }
}

function toExecResult(
  outcome: NativeExecResult,
  timeoutMs: number,
  durationMs: number,
  onNotFound: () => void,
  stdoutBytes?: Buffer,
): ExecResult {
  const { stdout, stderr } = outcome
  const kept = stdoutBytes !== undefined ? { stdoutBytes } : {}
  const fail = (failure: ExecFailure, message: string, withBytes = false): ExecResult => ({
    code: null,
    stdout,
    stderr,
    ...(withBytes ? kept : {}),
    failure,
    message,
    durationMs,
  })
  if (outcome.aborted) return fail('killed', 'The command was aborted')
  if (outcome.killedByTeardown) return fail('killed', 'The git service was disposed')
  if (outcome.maxBufferExceeded)
    return fail('max-buffer', 'Command output exceeded maxBuffer', true)
  if (outcome.timedOut) return fail('timeout', `timed out after ${timeoutMs} ms`)
  if (!outcome.spawned) {
    if (outcome.cwdMissing) return fail('cwd-missing', 'Working directory does not exist', true)
    if (outcome.spawnErrorCode === 'ENOENT' || outcome.spawnErrorCode === 'ENOTDIR') {
      // The cached location may be stale, such as after an uninstall.
      onNotFound()
      return fail(
        'not-found',
        outcome.spawnErrorMessage ?? 'Failed to spawn command (ENOENT)',
        true,
      )
    }
    return fail('spawn', outcome.spawnErrorMessage ?? 'Failed to spawn command', true)
  }
  if (outcome.code !== null) {
    return {
      code: outcome.code,
      stdout,
      stderr,
      ...(outcome.code === 0 ? kept : {}),
      failure: null,
      message: '',
      durationMs,
    }
  }
  return fail(
    'killed',
    outcome.signal
      ? `Command terminated by signal ${outcome.signal}`
      : 'The command was terminated',
    true,
  )
}

function failed(failure: ExecFailure, message: string, durationMs?: number): ExecResult {
  return {
    code: null,
    stdout: '',
    stderr: '',
    failure,
    message,
    ...(durationMs !== undefined ? { durationMs } : {}),
  }
}

function failureLine(result: ExecResult, say: typeof t): string {
  const detail = result.stderr.trim() || result.message
  switch (result.failure) {
    case 'timeout':
      return say('git.failure.timeout')
    case 'not-found':
      return say('git.failure.notFound')
    case 'cwd-missing':
      return say('git.failure.cwdMissing')
    case null:
      return detail || say('git.failure.exitCode', { code: String(result.code) })
    default:
      return detail || result.failure
  }
}

/** The result as one line for logs, always in English. */
export function describeFailure(result: ExecResult): string {
  return failureLine(result, tEnglish)
}

/** The result as one line for the user, in their language; git's own words stay as it wrote them. */
export function failureText(result: ExecResult): string {
  return failureLine(result, t)
}

/** A failed command as one line for the user: the command, then why. */
export function commandFailureText(command: string, result: ExecResult): string {
  return t('git.failure.command', { command, detail: failureText(result) })
}

export const GIT_TIMEOUT_MS = 10_000
export const FETCH_TIMEOUT_MS = 60_000
export const GH_TIMEOUT_MS = 10_000

/** A command that ran but did not succeed, or did not run at all. */
export class CommandError extends Error {
  /** The message in English, for logs; `message` is in the user's language. */
  readonly log: string

  constructor(
    readonly label: string,
    readonly result: ExecResult,
  ) {
    super(commandFailureText(label, result))
    this.name = 'CommandError'
    this.log = `${label}: ${describeFailure(result)}`
  }
}

/** Returns the result when the command exited with code 0, else throws a CommandError. */
export function expectOk(label: string, result: ExecResult): ExecResult {
  if (result.failure !== null || result.code !== 0) throw new CommandError(label, result)
  return result
}
