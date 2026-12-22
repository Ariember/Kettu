// Windows ConPTY teardown helper: terminates the shell's full process tree through the
// native host kernel before releasing the ConPTY handle.

import { hostKernel } from '../agent-host/native-kernel'
import {
  clampNativeTimeoutMs,
  isValidOsPid,
  type NativeTerminalProcessKernel,
  type NativeWindowsProcessExpectation,
} from './native-process'

const TASKKILL_TIMEOUT_MS = 5000

/**
 * Terminates a Windows shell PID and all of its verified descendant processes through the native
 * host kernel. Non-positive PIDs and already-exited processes resolve cleanly; out-of-range PIDs
 * (> 0xffff_ffff) or non-integer values are rejected to prevent 32-bit wrap-around.
 */
export async function killWindowsProcessTree(
  pid: number,
  timeoutMs = TASKKILL_TIMEOUT_MS,
  kernel?: Pick<NativeTerminalProcessKernel, 'killWindowsProcessTree'>,
  expected?: NativeWindowsProcessExpectation,
): Promise<void> {
  if (pid === 0 || (Number.isSafeInteger(pid) && pid < 0)) return
  if (!isValidOsPid(pid)) {
    throw new RangeError(`Invalid Windows process ID: ${pid}`)
  }
  const result = await (kernel ?? hostKernel()).killWindowsProcessTree(
    [pid],
    clampNativeTimeoutMs(timeoutMs),
    expected ? [expected] : undefined,
  )
  if (result.timedOut) {
    throw new Error(`Timed out terminating Windows process tree for pid ${pid}`)
  }
  if (result.failedPids.length > 0) {
    throw new Error(
      `Failed to verify or terminate Windows process(es): ${result.failedPids.join(', ')}`,
    )
  }
}
