// Detects Windows shell child processes and command-level activity using the native Rust host
// kernel's ToolHelp32 snapshot instead of spawning PowerShell.

import { hostKernel } from '../agent-host/native-kernel'
import {
  BUSY_PROBE_TIMEOUT_MS,
  isValidOsPid,
  type NativeTerminalProcessKernel,
  type NativeWindowsProcess,
  waitForBusyProbe,
} from './native-process'

export type WindowsProcess = NativeWindowsProcess

// Console infrastructure processes attached to ConPTY or WinPTY sessions are not user commands.
const CONSOLE_HELPERS = new Set([
  'conhost',
  'openconsole',
  'winpty-agent',
  'conpty_console_list_agent',
])

const REMOTE_CLIENTS = new Set(['ssh', 'plink', 'wsl', 'docker', 'podman', 'kubectl'])

function normalizedProcessName(name: string): string {
  const base = name.trim().toLowerCase().split(/[\\/]/).pop() ?? ''
  return base.replace(/\.(exe|com|cmd|bat)$/i, '')
}

/** Whether `name` is a Windows console host helper rather than a command running in the shell. */
export function isConsoleHelper(name: string): boolean {
  return CONSOLE_HELPERS.has(normalizedProcessName(name))
}

/** Whether `name` is a client whose commands run elsewhere, out of Windows' process table. */
export function isRemoteClient(name: string): boolean {
  return REMOTE_CLIENTS.has(normalizedProcessName(name))
}

/**
 * The descendants of `shellPid` other than Windows console helpers and those in `background`. Both
 * are traversed transparently so commands underneath them are still detected, and cycles caused by
 * PID reuse terminate safely.
 */
export function commandProcesses(
  shellPid: number,
  processes: readonly WindowsProcess[],
  background?: ReadonlySet<number>,
): WindowsProcess[] {
  const found: WindowsProcess[] = []
  if (!Number.isSafeInteger(shellPid) || shellPid <= 0) return found
  const childrenByParent = new Map<number, WindowsProcess[]>()
  for (const proc of processes) {
    if (!Number.isSafeInteger(proc.pid) || proc.pid <= 0) continue
    if (!Number.isSafeInteger(proc.parentPid) || proc.parentPid <= 0) continue
    if (proc.pid === proc.parentPid) continue
    const list = childrenByParent.get(proc.parentPid)
    if (list) list.push(proc)
    else childrenByParent.set(proc.parentPid, [proc])
  }
  const visited = new Set<number>([shellPid])
  const queue: number[] = [shellPid]
  for (let head = 0; head < queue.length; head++) {
    for (const child of childrenByParent.get(queue[head]!) ?? []) {
      if (visited.has(child.pid)) continue
      visited.add(child.pid)
      queue.push(child.pid)
      if (!isConsoleHelper(child.name) && !background?.has(child.pid)) found.push(child)
    }
  }
  return found
}

/** Whether `shellPid` runs anything besides console helpers and what is in `background`. */
export function hasRunningChildProcess(
  shellPid: number,
  processes: readonly WindowsProcess[],
  background?: ReadonlySet<number>,
): boolean {
  return commandProcesses(shellPid, processes, background).length > 0
}

/**
 * Lists lightweight Windows process entries (`pid`, `parentPid`, `name`) via the native Rust host
 * kernel, or returns null when the probe times out or returns no entries.
 */
export async function listWindowsProcesses(
  timeoutMs = BUSY_PROBE_TIMEOUT_MS,
  kernel?: Pick<NativeTerminalProcessKernel, 'listWindowsProcesses'>,
): Promise<WindowsProcess[] | null> {
  const native = kernel ?? hostKernel()
  const processes = await waitForBusyProbe(native.listWindowsProcesses(), timeoutMs)
  return processes && processes.length > 0 ? processes : null
}

/**
 * Returns the subset of `shellPids` that currently have a running non-console-helper descendant
 * process, or null when the native probe times out. Out-of-range PIDs (> 0xffff_ffff) or
 * non-integers are rejected before crossing N-API.
 */
export async function findBusyWindowsShells(
  shellPids: readonly number[],
  timeoutMs = BUSY_PROBE_TIMEOUT_MS,
  kernel?: Pick<NativeTerminalProcessKernel, 'findBusyWindowsShells'>,
): Promise<ReadonlySet<number> | null> {
  const validPids: number[] = []
  const seen = new Set<number>()
  for (const pid of shellPids) {
    if (pid === 0 || (Number.isSafeInteger(pid) && pid < 0)) continue
    if (!isValidOsPid(pid)) {
      throw new RangeError(`Invalid Windows process ID: ${pid}`)
    }
    if (!seen.has(pid)) {
      seen.add(pid)
      validPids.push(pid)
    }
  }
  if (validPids.length === 0) return new Set()

  const native = kernel ?? hostKernel()
  const busy = await waitForBusyProbe(native.findBusyWindowsShells(validPids), timeoutMs)
  return busy === null ? null : new Set(busy)
}
