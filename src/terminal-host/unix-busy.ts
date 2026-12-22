// Unix (Linux / macOS) built-in terminal busy detection: delegates process-tree traversal,
// foreground caller exclusion, and background root aggregation to the native host kernel,
// keeping UI title formatting in JS and preserving Linux `/proc` parsers used by daemon cgroup scans.

import type { BusyTerminal } from '@shared/host-control'
import type { Platform } from '@shared/platform'
import { hostKernel } from '../agent-host/native-kernel'
import { commandTitle } from './command-title'
import {
  BUSY_PROBE_TIMEOUT_MS,
  isValidOsPid,
  type NativeTerminalProcessKernel,
  type NativeUnixBackgroundProcess,
  type NativeUnixBusyTerminalResult,
  waitForBusyProbe,
} from './native-process'

/** Minimal Unix process snapshot shared with daemon Linux cgroup scanning. */
export interface UnixProcess {
  pid: number
  ppid: number
  pgrp: number
  /** Controlling terminal foreground process group ID, or null when unavailable. */
  tpgid: number | null
  /** Process state character(s) (e.g. Linux `/proc/<pid>/stat` single char). */
  state: string
  /** Short process name (from `/proc/<pid>/stat`). */
  comm: string
  /** Full command-line arguments; empty when unreadable. */
  argv: string[]
}

/** Live Unix terminal summary passed to native busy detection. */
export interface LiveUnixTerminal {
  id: string
  projectPath: string
  title: string
  busy: boolean
  shellPid: number
}

/** Whether a Unix process state represents a zombie or exited process. */
export function isDeadUnixState(state: string): boolean {
  const first = state.trim().charAt(0).toUpperCase()
  return first === 'Z' || first === 'X'
}

/**
 * Parses Linux `/proc/<pid>/stat` text (`pid (comm) state ppid pgrp session tty_nr tpgid ...`),
 * handling spaces and parentheses inside `comm`. Shared with `src/daemon/cgroup-processes.ts`.
 */
export function parseLinuxProcStat(
  text: string,
  expectedPid?: number,
): Omit<UnixProcess, 'argv'> | null {
  const open = text.indexOf('(')
  const close = text.lastIndexOf(')')
  if (open <= 0 || close <= open) return null
  const pid = Number(text.slice(0, open).trim())
  if (!Number.isInteger(pid) || pid <= 0) return null
  if (expectedPid !== undefined && pid !== expectedPid) return null
  const comm = text.slice(open + 1, close)
  const fields = text
    .slice(close + 2)
    .trim()
    .split(/\s+/)
  if (fields.length < 6) return null
  const state = fields[0]!
  const ppid = Number(fields[1])
  const pgrp = Number(fields[2])
  const rawTpgid = Number(fields[5])
  if (!Number.isInteger(ppid) || ppid < 0 || !Number.isInteger(pgrp) || pgrp < 0) return null
  const tpgid = Number.isInteger(rawTpgid) && rawTpgid > 0 ? rawTpgid : null
  return { pid, ppid, pgrp, tpgid, state, comm }
}

/** Parses NUL-delimited Linux `/proc/<pid>/cmdline`, falling back to `comm`. */
export function parseLinuxProcCmdline(raw: string, fallbackComm = ''): string[] {
  const argv = raw.split('\0').filter((part) => part.length > 0)
  if (argv.length > 0) return argv
  return fallbackComm ? [fallbackComm] : []
}

function formatBackgroundTitle(proc: NativeUnixBackgroundProcess, fallback: string): string {
  return commandTitle(proc.argv) || proc.comm || fallback || `pid ${proc.pid}`
}

/**
 * Evaluates live Unix terminals in the native host kernel, returning only per-terminal
 * foreground flags and top-level background roots (or null on unsupported platforms / timeout).
 */
export async function detectUnixBusyTerminals(
  platform: Platform,
  terminals: readonly LiveUnixTerminal[],
  excludePids?: readonly number[],
  timeoutMs = BUSY_PROBE_TIMEOUT_MS,
  kernel?: Pick<NativeTerminalProcessKernel, 'collectUnixBusyTerminals'>,
): Promise<readonly NativeUnixBusyTerminalResult[] | null> {
  if (platform !== 'linux' && platform !== 'darwin') return null
  if (terminals.length === 0) return []

  const inputs = terminals.map((terminal) => {
    if (!isValidOsPid(terminal.shellPid)) {
      throw new RangeError(`Invalid Unix process ID: ${terminal.shellPid}`)
    }
    return { shellPid: terminal.shellPid, busy: terminal.busy }
  })

  let validExcludes: number[] | undefined
  if (excludePids && excludePids.length > 0) {
    validExcludes = []
    for (const pid of excludePids) {
      if (pid === 0 || (Number.isSafeInteger(pid) && pid < 0)) continue
      if (!isValidOsPid(pid)) {
        throw new RangeError(`Invalid Unix process ID: ${pid}`)
      }
      validExcludes.push(pid)
    }
  }

  const native = kernel ?? hostKernel()
  return waitForBusyProbe(
    native.collectUnixBusyTerminals(inputs, validExcludes?.length ? validExcludes : undefined),
    timeoutMs,
  )
}

/**
 * Formats native Unix busy summaries into `BusyTerminal` UI entries, falling back to
 * foreground `terminal.busy` when native detection timed out or was unavailable.
 */
export function formatUnixBusyTerminals(
  terminals: readonly LiveUnixTerminal[],
  summaries: readonly NativeUnixBusyTerminalResult[] | null,
  stillAliveIds?: ReadonlySet<string>,
): BusyTerminal[] {
  if (terminals.length === 0) return []
  if (summaries === null) {
    return terminals
      .filter((terminal) => terminal.busy && (!stillAliveIds || stillAliveIds.has(terminal.id)))
      .map(({ id, projectPath, title }) => ({ id, projectPath, title }))
  }

  const results: BusyTerminal[] = []
  for (let i = 0; i < terminals.length; i++) {
    const terminal = terminals[i]!
    if (stillAliveIds && !stillAliveIds.has(terminal.id)) continue
    const summary =
      summaries[i]?.shellPid === terminal.shellPid
        ? summaries[i]
        : summaries.find((item) => item.shellPid === terminal.shellPid)
    if (!summary) {
      if (terminal.busy) {
        results.push({
          id: terminal.id,
          projectPath: terminal.projectPath,
          title: terminal.title,
        })
      }
      continue
    }
    if (summary.reportForeground) {
      results.push({
        id: terminal.id,
        projectPath: terminal.projectPath,
        title: terminal.title,
      })
    }
    for (const root of summary.backgroundRoots) {
      results.push({
        id: `${terminal.id}:bg:${root.pid}`,
        projectPath: terminal.projectPath,
        title: formatBackgroundTitle(root, terminal.title),
        pid: root.pid,
        background: true,
      })
    }
  }
  return results
}
