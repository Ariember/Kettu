// Windows ConPTY teardown helper: terminates the shell's full process tree via taskkill before
// releasing the ConPTY handle.

import { execFile } from 'node:child_process'
import { win32 } from 'node:path'
import { type Environment, readEnv } from './shell'

const TASKKILL_TIMEOUT_MS = 5000

type ExecFileRunner = (
  file: string,
  args: readonly string[],
  options: { timeout: number; windowsHide: boolean },
  callback: (error: Error | null) => void,
) => void

/**
 * Terminates a Windows shell PID and all of its descendant processes using `taskkill /T /F` with
 * `windowsHide: true`. Invalid PIDs and already-exited processes resolve cleanly.
 */
export function killWindowsProcessTree(
  pid: number,
  env: Environment = process.env,
  timeoutMs = TASKKILL_TIMEOUT_MS,
  runExecFile: ExecFileRunner = execFile,
): Promise<void> {
  if (!Number.isSafeInteger(pid) || pid <= 0) return Promise.resolve()
  const systemRoot =
    readEnv(env, 'SystemRoot', 'win32') ?? readEnv(env, 'windir', 'win32') ?? 'C:\\Windows'
  const taskkill = win32.join(systemRoot, 'System32', 'taskkill.exe')
  return new Promise((resolve) => {
    runExecFile(
      taskkill,
      ['/PID', String(pid), '/T', '/F'],
      { timeout: timeoutMs, windowsHide: true },
      () => resolve(),
    )
  })
}
