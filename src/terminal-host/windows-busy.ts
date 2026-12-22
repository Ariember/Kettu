// Detects which Windows shells have at least one non-console-helper descendant process,
// delegating snapshot enumeration and tree traversal to the native Rust host kernel.

import { hostKernel } from '../agent-host/native-kernel'
import {
  BUSY_PROBE_TIMEOUT_MS,
  isValidOsPid,
  type NativeTerminalProcessKernel,
  waitForBusyProbe,
} from './native-process'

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
