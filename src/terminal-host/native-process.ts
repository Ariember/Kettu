// Native host-kernel interface for OS process snapshots, busy terminal detection,
// foreground command lines, POSIX TTY mode probing, process-tree analysis,
// command-line matching, and safe Unix/Windows process termination.

import { hostKernel } from '../agent-host/native-kernel'

export const MAX_OS_PID = 0xffff_ffff
export const MAX_UNIX_PID = 0x7fff_ffff

export function isValidOsPid(pid: number): boolean {
  return Number.isSafeInteger(pid) && pid > 0 && pid <= MAX_OS_PID
}

export function isValidUnixPid(pid: number): boolean {
  return Number.isSafeInteger(pid) && pid > 0 && pid <= MAX_UNIX_PID
}

export interface NativeWindowsProcess {
  pid: number
  parentPid: number
  name: string
}

export interface NativeUnixBusyTerminalInput {
  shellPid: number
  busy: boolean
}

export interface NativeUnixBackgroundProcess {
  pid: number
  comm: string
  argv: string[]
}

export interface NativeUnixBusyTerminalResult {
  shellPid: number
  reportForeground: boolean
  backgroundRoots: NativeUnixBackgroundProcess[]
}

export interface NativeProcessRow {
  pid: number
  ppid: number
  pgid: number
  startedAt: number
  command: string | null
  creationTicks?: string | null
}

export interface NativeProcessRowInput {
  pid: number
  ppid: number
  pgid: number
  startedAt: number
  command?: string | null
}

export interface NativeTreeRootInput {
  pid: number
  startedAt: number
  seenAt?: number | null
  pgid?: number | null
}

export interface NativeProcessIdInput {
  pid: number
  startedAt: number
}

export interface NativeWindowsProcessExpectation {
  pid: number
  creationTicks?: string
  startedAtMs?: number
}

export interface NativeKillTreeResult {
  terminated: number
  timedOut: boolean
  failedPids: number[]
}

export interface NativeUnixKillGroupRequest {
  pid: number
  graceMs: number
  forceOnly?: boolean
  termOnly?: boolean
  expectedStartedAtMs?: number
  fallbackToPid?: boolean
}

export interface NativeUnixKillGroupResult {
  signalledTerm: boolean
  signalledKill: boolean
  exited: boolean
  cancelled: boolean
  pidReused: boolean
  permissionDenied: boolean
  usedPidFallback: boolean
}

export interface NativeUnixProcessGroupKill {
  run(request: NativeUnixKillGroupRequest): Promise<NativeUnixKillGroupResult>
  cancel(): void
  dispose(): void
}

export interface NativeTtyModes {
  echo: boolean
  icanon: boolean
}

export interface NativeSignalFailure {
  target: number
  error: string
}

export interface NativeProcessTreeKernel {
  signalUnixTree(
    members: NativeProcessRowInput[],
    leaders: number[],
    force: boolean,
  ): Promise<NativeSignalFailure[]>
  stopUnixCommand(
    subtree: NativeProcessRowInput[],
    graceMs: number,
  ): Promise<{ failed: boolean; failures: NativeSignalFailure[] }>
  createUnixProcessGroupKill(): NativeUnixProcessGroupKill
  analyzeProcessTree(
    rows: NativeProcessRowInput[],
    root: NativeTreeRootInput,
    platform: string,
    excludeDetached?: boolean | null,
    selfPid?: number | null,
  ): number[]
  findProcessDescendants(rows: NativeProcessRowInput[], pid: number): number[]
  selectSignalTargets(members: NativeProcessRowInput[], leaders: number[]): number[]
  selectSafeSubtreeSignalTargets(
    subtree: NativeProcessRowInput[],
    allRows: NativeProcessRowInput[],
  ): number[]
  findCommandRoots(
    rows: NativeProcessRowInput[],
    root: NativeTreeRootInput,
    platform: string,
    command: string,
    startedAt: number,
    selfPid?: number | null,
  ): number[]
  findUniqueDirectChild(
    rows: NativeProcessRowInput[],
    root: NativeTreeRootInput,
    platform: string,
    startedAt: number,
    excludedProcesses?: NativeProcessIdInput[] | null,
    selfPid?: number | null,
  ): number | null
}

export interface NativeTerminalProcessKernel extends NativeProcessTreeKernel {
  findBusyWindowsShells(shellPids: number[]): Promise<number[]>
  listWindowsProcesses(): Promise<NativeWindowsProcess[]>
  collectUnixBusyTerminals(
    terminals: NativeUnixBusyTerminalInput[],
    excludePids?: number[],
  ): Promise<NativeUnixBusyTerminalResult[]>
  listProcessTreeRows(includeCommand: boolean): Promise<NativeProcessRow[]>
  killWindowsProcessTree(
    pids: number[],
    timeoutMs: number,
    expected?: NativeWindowsProcessExpectation[],
  ): Promise<NativeKillTreeResult>
  readForegroundCommandLine(shellPid: number): Promise<string[] | null>
  readTtyModes(device: string): Promise<NativeTtyModes | null>
}

export function clampNativeTimeoutMs(timeoutMs: number): number {
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) return 0
  return Math.min(0xffff_ffff, Math.trunc(timeoutMs))
}

export interface UnixKillGroupOptions {
  /** Grace period in ms between SIGTERM and SIGKILL when neither forceOnly nor termOnly is set. */
  graceMs?: number
  /** Send SIGKILL immediately without SIGTERM or grace wait. */
  forceOnly?: boolean
  /** Send SIGTERM only and never escalate to SIGKILL. */
  termOnly?: boolean
  /** Expected leader start time (Unix epoch ms) to guard against PID reuse. */
  expectedStartedAtMs?: number
  /** Fall back to signaling `pid` directly when `-pid` returns ESRCH while `pid` is live. */
  fallbackToPid?: boolean
  /** Cancels the grace wait and suppresses SIGKILL escalation when aborted. */
  signal?: AbortSignal
  /** Optional native kernel override for unit tests. Defaults to the native host kernel. */
  kernel?: Pick<NativeProcessTreeKernel, 'createUnixProcessGroupKill'>
}

const EMPTY_UNIX_KILL_RESULT: NativeUnixKillGroupResult = {
  signalledTerm: false,
  signalledKill: false,
  exited: false,
  cancelled: false,
  pidReused: false,
  permissionDenied: false,
  usedPidFallback: false,
}

/**
 * Safely terminates a Unix process group through the native host kernel with PID-reuse
 * verification, self/group protection, optional single-PID fallback, and abort cancellation.
 * Non-positive PIDs resolve to a no-op; invalid or > 0x7fff_ffff PIDs throw RangeError.
 */
export async function killUnixProcessGroup(
  pid: number,
  options: UnixKillGroupOptions = {},
): Promise<NativeUnixKillGroupResult> {
  if (pid === 0 || (Number.isSafeInteger(pid) && pid < 0)) {
    return { ...EMPTY_UNIX_KILL_RESULT }
  }
  if (!isValidUnixPid(pid)) {
    throw new RangeError(`Invalid Unix process ID: ${pid}`)
  }
  if (options.signal?.aborted) {
    return { ...EMPTY_UNIX_KILL_RESULT, cancelled: true }
  }
  const handle = (options.kernel ?? hostKernel()).createUnixProcessGroupKill()
  const onAbort = (): void => {
    handle.cancel()
  }
  options.signal?.addEventListener('abort', onAbort, { once: true })
  if (options.signal?.aborted) {
    onAbort()
  }
  try {
    return await handle.run({
      pid,
      graceMs: clampNativeTimeoutMs(options.graceMs ?? 0),
      ...(options.forceOnly !== undefined ? { forceOnly: options.forceOnly } : {}),
      ...(options.termOnly !== undefined ? { termOnly: options.termOnly } : {}),
      ...(options.expectedStartedAtMs !== undefined &&
      Number.isFinite(options.expectedStartedAtMs) &&
      options.expectedStartedAtMs > 0
        ? { expectedStartedAtMs: options.expectedStartedAtMs }
        : {}),
      ...(options.fallbackToPid !== undefined ? { fallbackToPid: options.fallbackToPid } : {}),
    })
  } finally {
    options.signal?.removeEventListener('abort', onAbort)
    handle.dispose()
  }
}

// Leave enough time for the host to answer QuitFlow's two-second busy check.
export const BUSY_PROBE_TIMEOUT_MS = 1500

export async function waitForBusyProbe<T>(
  pending: Promise<T>,
  timeoutMs: number,
): Promise<T | null> {
  const limit = clampNativeTimeoutMs(timeoutMs)
  if (limit === 0) return pending
  let timer: NodeJS.Timeout | undefined
  const timeout = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), Math.min(limit, 0x7fff_ffff))
    timer.unref?.()
  })
  try {
    return await Promise.race([pending, timeout])
  } finally {
    clearTimeout(timer)
  }
}
