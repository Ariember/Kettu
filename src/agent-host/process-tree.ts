// Process trees: everything an agent started, found in one listing of the system's processes
// and stopped together. An agent's own process group is not enough on macOS and Linux: Claude
// Code runs each command in a group of its own, and a command whose CLI is killed outlives it.
// Main imports this file too, for the agents of a host that died.

import path from 'node:path'
import type { Platform } from '@shared/platform'
import {
  clampNativeTimeoutMs,
  isValidOsPid,
  killUnixProcessGroup,
  type NativeTerminalProcessKernel,
  type NativeUnixKillGroupResult,
  type NativeWindowsProcessExpectation,
  type UnixKillGroupOptions,
} from '../terminal-host/native-process'
import { t } from './i18n'
import { runNativeExec } from './native-exec'
import { hostKernel } from './native-kernel'

export {
  killUnixProcessGroup,
  type NativeUnixKillGroupResult,
  type UnixKillGroupOptions,
} from '../terminal-host/native-process'

export interface ProcessRow {
  pid: number
  ppid: number
  /** The process group; on Windows, which has none, the pid. */
  pgid: number
  /** Milliseconds since the epoch. */
  startedAt: number
  /** Full command-line text (populated only by command-bearing listings). */
  command?: string
  /** Exact 100ns Win32 FILETIME creation ticks from native snapshot when available. */
  creationTicks?: string
}

/** A process named by its start time as well, so a reused pid is never taken for it. */
export interface ProcessId {
  pid: number
  startedAt: number
}

export interface TreeRoot extends ProcessId {
  /**
   * When it was last known to run. Once it has exited, only what started by then can be its:
   * a process that took its pid later may have started a group or children of its own. Without
   * it, an exited root's group and children are not followed.
   */
  seenAt?: number
  /**
   * POSIX process group this entry belonged to when noted. Used with `excludeDetached` so a
   * recorded descendant that later detached into its own group or session is not reaped.
   */
  pgid?: number
}

export interface TreeOptions {
  /**
   * On POSIX, exempt descendants that explicitly detached into another process group or session
   * (e.g. via `setsid` / `{ detached: true }` or `setpgid`), along with their subtrees.
   * Ignored on Windows, where `pgid` is synthetic (`pgid === pid`).
   */
  excludeDetached?: boolean
}

/** How far two readings of one process's start time may differ: `ps` reports whole seconds. */
export const START_SLACK_MS = 2_000

export function isProcess(row: ProcessRow, id: ProcessId): boolean {
  return row.pid === id.pid && Math.abs(row.startedAt - id.startedAt) <= START_SLACK_MS
}

export interface ToolOptions {
  /** A quit waits for it, which main cuts short: it gets the quit's shorter limit. */
  quitting?: boolean
}

export interface ExpectedWindowsProcess {
  pid: number
  startedAt?: number
  creationTicks?: string
}

/** What a quit aborts a tool's run with, so that the run's stop gets the quit's limits too. */
export const QUIT_REASON = new Error('Kettu is quitting')

export interface ProcessControl {
  platform: Platform
  list(options?: ToolOptions): Promise<ProcessRow[]>
  /** Lists system processes with full command lines for targeted background command matching. */
  listWithCommand?(options?: ToolOptions): Promise<ProcessRow[]>
  signalUnixTree?: NativeTerminalProcessKernel['signalUnixTree']
  stopUnixCommand?: NativeTerminalProcessKernel['stopUnixCommand']
  /** `process.kill`: a negative target addresses a process group; throws `ESRCH` once it is gone. */
  kill(target: number, signal: NodeJS.Signals | 0): void
  /**
   * Safely stops a Unix process group through the native host kernel with PID-reuse checking,
   * self/group protection, optional PID fallback, and abort cancellation.
   */
  killUnixProcessGroup?(
    pid: number,
    options?: Omit<UnixKillGroupOptions, 'kernel'>,
  ): Promise<NativeUnixKillGroupResult>
  /**
   * Terminates each Windows PID and its verified descendants through the native host kernel; one
   * that is already gone is not an error, but a timeout or unverified failure is.
   */
  taskkill(pids: number[], options?: ToolOptions): Promise<void>
  /**
   * Terminates Windows processes while re-verifying their previously observed creation timestamps
   * against the live snapshot to guard against PID reuse between listing and termination.
   */
  taskkillVerified?(
    targets: readonly ExpectedWindowsProcess[],
    options?: ToolOptions,
  ): Promise<void>
  delay(ms: number): Promise<void>
}

/** How long one run of each tool may take before it is killed and its call fails. */
export interface ToolLimits {
  /** A listing: native OS snapshot with platform-specific budgets. */
  listMs: number
  taskkillMs: number
  quitListMs: number
  quitTaskkillMs: number
}

/**
 * Long enough for a slow machine, except while quitting, which main cuts short 6 s after
 * `host:shutdown`; the longest quit adds up to 5.25 s.
 */
export function toolLimits(platform: Platform): ToolLimits {
  return {
    listMs: platform === 'win32' ? 90_000 : 10_000,
    taskkillMs: 10_000,
    quitListMs: platform === 'win32' ? 1_500 : 1_000,
    // Terminating a Windows process tree routinely exceeds 500 ms; quitStopMs (3.5 s) and
    // KILL_WAIT_MS (0.5 s) still bound the overall quit window within main's 6 s shutdown budget.
    quitTaskkillMs: platform === 'win32' ? 1_500 : 500,
  }
}

/** Runs a tool to its end. Past `timeoutMs` it is killed, and the run fails with `ETIMEDOUT`. */
export async function runTool(
  file: string,
  args: string[],
  timeoutMs: number,
  env?: NodeJS.ProcessEnv,
): Promise<string> {
  const output = await runNativeExec({
    command: file,
    args,
    env,
    timeoutMs,
    maxBuffer: 16 * 1024 * 1024,
  })
  if (output.timedOut) throw toolTimedOut(file, timeoutMs)
  if (output.maxBufferExceeded) throw new Error('Process listing exceeded its output limit')
  if (output.code !== 0) {
    throw Object.assign(new Error(output.spawnErrorMessage ?? 'Process tool failed'), {
      code: output.spawnErrorCode ?? output.code,
    })
  }
  return output.stdout
}

function toolTimedOut(file: string, timeoutMs: number): NodeJS.ErrnoException {
  const name = path.win32.basename(file)
  return Object.assign(new Error(t('process.toolTimedOut', { name, ms: timeoutMs })), {
    code: 'ETIMEDOUT',
  })
}

export interface ProcessControlOptions {
  limits?: ToolLimits
  /** Optional native kernel override for unit tests. Defaults to the native host kernel. */
  kernel?: Pick<NativeTerminalProcessKernel, 'listProcessTreeRows' | 'killWindowsProcessTree'> &
    Partial<
      Pick<
        NativeTerminalProcessKernel,
        'createUnixProcessGroupKill' | 'signalUnixTree' | 'stopUnixCommand'
      >
    >
}

/** How long a listing waits for others to share its run with; a quit's does not wait. */
const LIST_BATCH_MS = 50

interface Listings {
  /** Pending batch promises waiting inside the 50 ms coalescing window. */
  next: Map<number, Promise<ProcessRow[]>>
  /** Single-flight in-progress listing per timeout limit to avoid concurrent snapshot storms. */
  inFlight: Map<number, Promise<ProcessRow[]>>
  /** When a listing with that limit last timed out. */
  timedOutAt: Map<number, number>
}

/** Shared listings across every control of the process so one snapshot serves concurrent callers. */
const toolListings: Listings = { next: new Map(), inFlight: new Map(), timedOutAt: new Map() }
const toolCommandListings: Listings = {
  next: new Map(),
  inFlight: new Map(),
  timedOutAt: new Map(),
}

/**
 * Coalesces listings within a 50 ms window and reuses an in-flight snapshot with the same timeout
 * limit so overlapping callers never trigger a stampede of OS process enumerations.
 */
function sharedListing(
  listings: Listings,
  limitMs: number,
  batchMs: number,
  read: () => Promise<ProcessRow[]>,
): Promise<ProcessRow[]> {
  const timedOutAt = listings.timedOutAt.get(limitMs)
  if (timedOutAt !== undefined && Date.now() - timedOutAt < limitMs) {
    return Promise.reject(
      Object.assign(new Error(`The process listing timed out less than ${limitMs} ms ago`), {
        code: 'ETIMEDOUT',
      }),
    )
  }
  const running = listings.inFlight.get(limitMs)
  if (running) return running
  let listing = listings.next.get(limitMs)
  if (!listing) {
    listing = new Promise<void>((resolve) => setTimeout(resolve, batchMs)).then(() => {
      listings.next.delete(limitMs)
      const active = listings.inFlight.get(limitMs)
      if (active) return active
      const run = read()
        .catch((error: unknown) => {
          if ((error as NodeJS.ErrnoException).code === 'ETIMEDOUT') {
            listings.timedOutAt.set(limitMs, Date.now())
          }
          throw error
        })
        .finally(() => {
          if (listings.inFlight.get(limitMs) === run) listings.inFlight.delete(limitMs)
        })
      listings.inFlight.set(limitMs, run)
      return run
    })
    listings.next.set(limitMs, listing)
  }
  return listing
}

function validateKillPids(pids: readonly number[]): number[] {
  const validPids: number[] = []
  for (const pid of pids) {
    if (pid === 0 || (Number.isSafeInteger(pid) && pid < 0)) continue
    if (!isValidOsPid(pid)) {
      throw new RangeError(`Invalid Windows process ID: ${pid}`)
    }
    validPids.push(pid)
  }
  return validPids
}

export function processControl(
  platform: Platform,
  { limits = toolLimits(platform), kernel }: ProcessControlOptions = {},
): ProcessControl {
  const sharedCache = kernel === undefined
  const listings = sharedCache
    ? toolListings
    : { next: new Map(), inFlight: new Map(), timedOutAt: new Map() }
  const commandListings = sharedCache
    ? toolCommandListings
    : { next: new Map(), inFlight: new Map(), timedOutAt: new Map() }

  async function killNativeWindows(
    pids: readonly number[],
    options: ToolOptions = {},
    expected?: NativeWindowsProcessExpectation[],
  ): Promise<void> {
    const limitMs = options.quitting ? limits.quitTaskkillMs : limits.taskkillMs
    const validPids = validateKillPids(pids)
    if (validPids.length === 0) return
    const result = await (kernel ?? hostKernel()).killWindowsProcessTree(
      validPids,
      clampNativeTimeoutMs(limitMs),
      expected && expected.length > 0 ? expected : undefined,
    )
    if (result.timedOut) throw toolTimedOut('taskkill.exe', limitMs)
    if (result.failedPids.length > 0) {
      throw new Error(
        `Failed to verify or terminate Windows process(es): ${result.failedPids.join(', ')}`,
      )
    }
  }

  return {
    platform,
    list({ quitting = false } = {}) {
      const limitMs = quitting ? limits.quitListMs : limits.listMs
      const batchMs = quitting ? 0 : LIST_BATCH_MS
      return sharedListing(listings, limitMs, batchMs, () =>
        listNativeProcesses(kernel ?? hostKernel(), platform, false, limitMs),
      )
    },
    listWithCommand({ quitting = false } = {}) {
      const limitMs = quitting ? limits.quitListMs : limits.listMs
      const batchMs = quitting ? 0 : LIST_BATCH_MS
      return sharedListing(commandListings, limitMs, batchMs, () =>
        listNativeProcesses(kernel ?? hostKernel(), platform, true, limitMs),
      )
    },
    kill: (target, signal) => process.kill(target, signal),
    async signalUnixTree(members, leaders, force) {
      const native = kernel ?? hostKernel()
      if (!native.signalUnixTree) throw new Error('Missing native Unix tree cleanup')
      return native.signalUnixTree(members.map(signalIdentity), leaders, force)
    },
    async stopUnixCommand(subtree, graceMs) {
      const native = kernel ?? hostKernel()
      if (!native.stopUnixCommand) throw new Error('Missing native Unix command cleanup')
      return native.stopUnixCommand(subtree.map(signalIdentity), graceMs)
    },
    killUnixProcessGroup(pid, options) {
      return killUnixProcessGroup(pid, {
        ...options,
        ...(kernel?.createUnixProcessGroupKill
          ? { kernel: { createUnixProcessGroupKill: kernel.createUnixProcessGroupKill } }
          : {}),
      })
    },
    taskkill(pids, options) {
      return killNativeWindows(pids, options)
    },
    taskkillVerified(targets, options) {
      const pids: number[] = []
      const expected: NativeWindowsProcessExpectation[] = []
      for (const target of targets) {
        pids.push(target.pid)
        if (!isValidOsPid(target.pid)) continue
        if (target.creationTicks) {
          expected.push({ pid: target.pid, creationTicks: target.creationTicks })
        } else if (
          target.startedAt !== undefined &&
          Number.isFinite(target.startedAt) &&
          target.startedAt > 0
        ) {
          expected.push({ pid: target.pid, startedAtMs: target.startedAt })
        }
      }
      return killNativeWindows(pids, options, expected)
    },
    delay: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  }
}

/** Reads the OS process table directly through the native host kernel without spawning tools. */
async function listNativeProcesses(
  kernel: Pick<NativeTerminalProcessKernel, 'listProcessTreeRows'>,
  platform: Platform,
  includeCommand: boolean,
  limitMs: number,
): Promise<ProcessRow[]> {
  const pending = kernel.listProcessTreeRows(includeCommand)
  const timeoutLimit = clampNativeTimeoutMs(limitMs)
  let rows
  if (timeoutLimit === 0) {
    rows = await pending
  } else {
    let timer: ReturnType<typeof setTimeout> | null = null
    const timedOut = Symbol('timeout')
    const timeout = new Promise<typeof timedOut>((resolve) => {
      timer = setTimeout(() => resolve(timedOut), timeoutLimit)
      timer.unref?.()
    })
    try {
      const settled = await Promise.race([pending, timeout])
      if (settled === timedOut) {
        void pending.catch(() => undefined)
        throw toolTimedOut(platform === 'win32' ? 'process-snapshot' : 'ps', limitMs)
      }
      rows = settled
    } finally {
      if (timer) clearTimeout(timer)
    }
  }
  return rows.map((row) => ({
    pid: row.pid,
    ppid: row.ppid,
    pgid: row.pgid,
    startedAt: row.startedAt,
    ...(includeCommand ? { command: row.command ?? '' } : {}),
    ...(row.creationTicks ? { creationTicks: row.creationTicks } : {}),
  }))
}

function pickRowsByIndex(rows: readonly ProcessRow[], indices: readonly number[]): ProcessRow[] {
  const out: ProcessRow[] = []
  for (const index of indices) {
    const row = rows[index]
    if (row) out.push(row)
  }
  return out
}

/**
 * The processes in the tree of `root`, the root included while it runs. Delegates tree
 * traversal, PID-reuse start-time checks, and POSIX detached-group exemption to the native
 * host kernel.
 */
export function treeOf(
  rows: ProcessRow[],
  root: TreeRoot,
  platform: Platform,
  options?: TreeOptions,
): ProcessRow[] {
  const indices = hostKernel().analyzeProcessTree(
    rows,
    root,
    platform,
    options?.excludeDetached === true,
    process.pid,
  )
  return pickRowsByIndex(rows, indices)
}

/**
 * The processes started under `pid`, by parent links alone, for a child that shares its parent's
 * process group. A process that started before its listed parent took a reused pid, so it is not
 * followed.
 */
export function descendantsOf(rows: ProcessRow[], pid: number): ProcessRow[] {
  const indices = hostKernel().findProcessDescendants(rows, pid)
  return pickRowsByIndex(rows, indices)
}

/**
 * Where to send a signal on macOS and Linux: each group a root or a member leads, which reaches
 * processes started after the listing too, and a member of a group outside the trees alone.
 * Negative targets are groups.
 */
export function signalTargets(members: ProcessRow[], leaders: ReadonlySet<number>): number[] {
  return hostKernel().selectSignalTargets(members, [...leaders])
}

export interface StopFailure {
  target: number
  error: string
}

export interface Terminated {
  /** Everything in the trees, once each. */
  members: ProcessRow[]
  /** The roots and the members: the groups they lead are the trees'. */
  leaders: ReadonlySet<number>
  failures: StopFailure[]
}

// The OS recheck only needs snapshot identities, never command-line text.
function signalIdentity({
  pid,
  ppid,
  pgid,
  startedAt,
}: Pick<ProcessRow, 'pid' | 'ppid' | 'pgid' | 'startedAt'>): ProcessRow {
  return { pid, ppid, pgid, startedAt }
}

function signalAll(
  control: ProcessControl,
  targets: number[],
  signal: NodeJS.Signals,
  failures: StopFailure[],
): void {
  for (const target of targets) {
    try {
      control.kill(target, signal)
    } catch (error) {
      // ESRCH: already gone, which is the outcome wanted.
      if ((error as NodeJS.ErrnoException).code !== 'ESRCH') {
        failures.push({ target, error: (error as Error).message })
      }
    }
  }
}

/**
 * Asks the trees of `roots` to stop: `SIGTERM` on macOS and Linux, and on Windows, which has no
 * signals, native process-tree termination, which ends them at once.
 */
export async function terminateTrees(
  control: ProcessControl,
  roots: TreeRoot[],
  tools?: ToolOptions,
  options?: TreeOptions,
): Promise<Terminated> {
  const rows = await control.list(tools)
  const excludeDetached = options?.excludeDetached === true && control.platform !== 'win32'
  const members = new Map<number, ProcessRow>()
  const leaders = new Set<number>()
  for (const root of roots) {
    for (const row of treeOf(rows, root, control.platform, options)) members.set(row.pid, row)
    if (!excludeDetached || root.pgid === undefined || root.pgid === root.pid) {
      leaders.add(root.pid)
    }
  }
  for (const pid of members.keys()) leaders.add(pid)
  const terminated: Terminated = { members: [...members.values()], leaders, failures: [] }
  if (members.size === 0) return terminated
  if (control.platform === 'win32') {
    if (control.taskkillVerified) await control.taskkillVerified(terminated.members, tools)
    else await control.taskkill([...members.keys()], tools)
  } else if (control.signalUnixTree) {
    terminated.failures = await control.signalUnixTree(terminated.members, [...leaders], false)
  } else {
    signalAll(control, signalTargets(terminated.members, leaders), 'SIGTERM', terminated.failures)
  }
  return terminated
}

function alive(control: ProcessControl, pid: number): boolean {
  try {
    control.kill(pid, 0)
    return true
  } catch {
    // ESRCH: gone. EPERM: the pid now belongs to a process of someone else, so not to the tree.
    return false
  }
}

/** `SIGKILL` to the members of terminated trees that are still there; Windows has none left. */
export async function killSurvivors(
  control: ProcessControl,
  terminated: Terminated,
): Promise<StopFailure[]> {
  const failures: StopFailure[] = []
  if (control.platform === 'win32') return failures
  if (control.signalUnixTree) {
    return control.signalUnixTree(terminated.members, [...terminated.leaders], true)
  }
  const survivors = terminated.members.filter((row) => alive(control, row.pid))
  signalAll(control, signalTargets(survivors, terminated.leaders), 'SIGKILL', failures)
  return failures
}

/** Stops the trees of `roots`: `SIGTERM`, then `SIGKILL` to what is left after `graceMs`. */
export async function stopTrees(
  control: ProcessControl,
  roots: TreeRoot[],
  graceMs: number,
  options?: TreeOptions,
): Promise<Terminated> {
  const terminated = await terminateTrees(control, roots, undefined, options)
  if (control.platform === 'win32' || terminated.members.length === 0) return terminated
  await control.delay(graceMs)
  terminated.failures.push(...(await killSurvivors(control, terminated)))
  return terminated
}

const STOP_COMMAND_POLL_MS = 100

/**
 * Locates top-level descendant processes matching `command` inside `root`'s process tree
 * using tiered shell/env/runner/JVM/runtime matching implemented in the native host kernel.
 */
export function findCommandRoots(
  rows: ProcessRow[],
  root: TreeRoot,
  platform: Platform,
  command: string,
  startedAt: number,
): ProcessRow[] {
  const indices = hostKernel().findCommandRoots(
    rows,
    root,
    platform,
    command,
    startedAt,
    process.pid,
  )
  return pickRowsByIndex(rows, indices)
}

/**
 * Conservative fallback binding: returns the single newly spawned direct child of `root.pid`
 * within the startup window that is not already in `excludedProcesses`, or `null` when zero or
 * multiple candidates match.
 */
export function findUniqueDirectChild(
  rows: ProcessRow[],
  root: TreeRoot,
  platform: Platform,
  startedAt: number,
  excludedProcesses: readonly ProcessId[] = [],
): ProcessRow | null {
  const index = hostKernel().findUniqueDirectChild(
    rows,
    root,
    platform,
    startedAt,
    excludedProcesses.length > 0 ? [...excludedProcesses] : null,
    process.pid,
  )
  return index !== null && index !== undefined ? (rows[index] ?? null) : null
}

/**
 * Computes safe POSIX signal targets for a single background command subtree: uses `-pgid` only
 * when a subtree process leads that group and no outsider in `allRows` shares it; otherwise
 * signals individual positive PIDs so a shared agent process group is never killed.
 */
export function safeSubtreeSignalTargets(
  subtree: readonly ProcessRow[],
  allRows: readonly ProcessRow[],
): number[] {
  return hostKernel().selectSafeSubtreeSignalTargets([...subtree], [...allRows])
}

export interface StopCommandOptions {
  /** Verified OS process identity bound at launch; checked first and reports `exited` if gone. */
  boundProcess?: ProcessId | null
  /** Grace wait in milliseconds after SIGTERM on macOS/Linux (default 1000 ms). */
  graceMs?: number
}

export type StopCommandResult =
  | { status: 'stopped'; pids: number[]; failures: StopFailure[] }
  | { status: 'exited'; pid: number }
  | { status: 'failed'; pids: number[]; failures: StopFailure[] }
  | { status: 'missing' }
  | { status: 'ambiguous'; pids: number[] }

/**
 * Safely locates and terminates a single background command and its descendants inside an agent's
 * process tree. Uses verified `boundProcess` when provided, refuses ambiguous matches, polls
 * briefly after SIGTERM on POSIX before escalating survivors to SIGKILL, and verifies creation
 * timestamps on Windows.
 */
export async function stopCommandInTree(
  control: ProcessControl,
  root: TreeRoot,
  command: string,
  startedAt: number,
  graceMsOrOptions: number | StopCommandOptions = 1_000,
): Promise<StopCommandResult> {
  if (!control.listWithCommand) return { status: 'missing' }
  const graceMs =
    typeof graceMsOrOptions === 'number' ? graceMsOrOptions : (graceMsOrOptions.graceMs ?? 1_000)
  const boundProcess =
    typeof graceMsOrOptions === 'number' ? null : (graceMsOrOptions.boundProcess ?? null)

  const rows = await control.listWithCommand()
  let targetRoot: ProcessRow

  if (boundProcess) {
    const verified = rows.find(
      (row) =>
        row.pid > 1 &&
        row.pid !== root.pid &&
        row.pid !== process.pid &&
        isProcess(row, boundProcess),
    )
    if (verified) {
      targetRoot = verified
    } else {
      // Bound process exited or its PID was reused; check for a uniquely matching replacement.
      const fallbackRoots = findCommandRoots(rows, root, control.platform, command, startedAt)
      if (fallbackRoots.length === 0) return { status: 'exited', pid: boundProcess.pid }
      if (fallbackRoots.length > 1) {
        return { status: 'ambiguous', pids: fallbackRoots.map((row) => row.pid) }
      }
      targetRoot = fallbackRoots[0]!
    }
  } else {
    const roots = findCommandRoots(rows, root, control.platform, command, startedAt)
    if (roots.length === 0) return { status: 'missing' }
    if (roots.length > 1) return { status: 'ambiguous', pids: roots.map((row) => row.pid) }
    targetRoot = roots[0]!
  }

  const subtree = [targetRoot, ...descendantsOf(rows, targetRoot.pid)].filter(
    (row) => row.pid > 1 && row.pid !== root.pid && row.pid !== process.pid,
  )
  const pids = subtree.map((row) => row.pid)
  if (pids.length === 0) return { status: 'missing' }

  if (control.platform === 'win32') {
    if (control.taskkillVerified) await control.taskkillVerified(subtree)
    else await control.taskkill(pids)
    return { status: 'stopped', pids, failures: [] }
  }

  if (control.stopUnixCommand) {
    const { failed, failures } = await control.stopUnixCommand(
      subtree,
      clampNativeTimeoutMs(graceMs),
    )
    return { status: failed ? 'failed' : 'stopped', pids, failures }
  }

  const failures: StopFailure[] = []
  signalAll(control, safeSubtreeSignalTargets(subtree, rows), 'SIGTERM', failures)

  // Poll in short steps so graceful exits return immediately without blocking user actions.
  let remaining = Math.max(0, graceMs)
  while (remaining > 0) {
    const survivors = subtree.filter((row) => alive(control, row.pid))
    if (survivors.length === 0) return { status: 'stopped', pids, failures }
    const wait = Math.min(STOP_COMMAND_POLL_MS, remaining)
    await control.delay(wait)
    remaining -= wait
  }

  const survivors = subtree.filter((row) => alive(control, row.pid))
  if (survivors.length > 0) {
    signalAll(control, safeSubtreeSignalTargets(survivors, rows), 'SIGKILL', failures)
  }
  const remainingAfterKill = subtree.filter((row) => alive(control, row.pid))
  if (failures.length > 0 && remainingAfterKill.length > 0) {
    return { status: 'failed', pids, failures }
  }
  return { status: 'stopped', pids, failures }
}
