// Native host-kernel interface for OS process snapshots, busy terminal detection,
// foreground command lines, POSIX TTY mode probing, and Windows process-tree termination.

export const MAX_OS_PID = 0xffff_ffff

export function isValidOsPid(pid: number): boolean {
  return Number.isSafeInteger(pid) && pid > 0 && pid <= MAX_OS_PID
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

export interface NativeTtyModes {
  echo: boolean
  icanon: boolean
}

export interface NativeTerminalProcessKernel {
  findBusyWindowsShells(shellPids: number[]): Promise<number[]>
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
