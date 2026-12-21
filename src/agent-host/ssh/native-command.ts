// Native host-kernel bridge for bounded-output system `ssh` commands
// (`exec`, `readFile`, `probe`, and forward warmup) on the live desktop host.

import { hostKernel, normalizeProcessEnv } from '../native-kernel'

export interface NativeSshCommandCancel {
  run(request: NativeSshCommandRequest): Promise<NativeSshCommandOutput>
  cancel(): void
  dispose(): void
}

export interface NativeSshCommandRequest {
  command: string
  args: string[]
  env?: Record<string, string>
  timeoutMs: number
  maxStdoutBytes: number
  maxStderrBytes: number
  masterFdGraceMs?: number
}

export interface NativeSshCommandOutput {
  code: number | null
  signal: string | null
  stdout: Buffer
  stderr: Buffer
  truncated: boolean
  timedOut: boolean
  spawned: boolean
  cancelled: boolean
  spawnErrorCode: string | null
  spawnErrorMessage: string | null
}

export interface NativeCommandKernel {
  createSshCommandCancel(): NativeSshCommandCancel
}

export interface ActiveCommandHandle {
  kill(): void
}

export interface NativeBufferedCommandResult {
  code: number | null
  signal: NodeJS.Signals | null
  stdout: Buffer
  stderr: string
  truncated: boolean
  timedOut: boolean
  spawned: boolean
  aborted: boolean
  killedByTeardown: boolean
  spawnError?: NodeJS.ErrnoException
}

export interface NativeBufferedCommandOptions {
  command: string
  args: string[]
  env?: NodeJS.ProcessEnv
  timeoutMs: number
  maxStdoutBytes: number
  maxStderrBytes: number
  masterFdGraceMs?: number
  signal?: AbortSignal
  /** Registers an active child handle before launch; returning false skips spawning as torn down. */
  registerActive?: (handle: ActiveCommandHandle) => boolean
  /** Removes the active child handle and returns whether teardown triggered the kill. */
  unregisterActive?: (handle: ActiveCommandHandle) => boolean
  /** Optional kernel override for unit tests. Defaults to the live desktop host kernel. */
  kernel?: NativeCommandKernel
}

function limit(value: number): number {
  if (!Number.isFinite(value) || value < 0 || value > 0xffff_ffff) {
    throw new RangeError('Invalid SSH command limit')
  }
  return Math.trunc(value)
}

export function skippedCommand(reason: 'aborted' | 'teardown'): NativeBufferedCommandResult {
  return {
    code: null,
    signal: null,
    stdout: Buffer.alloc(0),
    stderr: '',
    truncated: false,
    timedOut: false,
    spawned: false,
    aborted: reason === 'aborted',
    killedByTeardown: reason === 'teardown',
  }
}

function makeSpawnError(code: string | null, message: string | null): NodeJS.ErrnoException {
  const err = new Error(message ?? 'Failed to spawn SSH command.') as NodeJS.ErrnoException
  if (code) err.code = code
  return err
}

/**
 * Runs a bounded-output system `ssh` command through the Rust host kernel on
 * N-API's shared Tokio runtime. Propagates native kernel errors loudly without
 * silently falling back to Node child processes.
 */
export async function runNativeBufferedCommand(
  options: NativeBufferedCommandOptions,
): Promise<NativeBufferedCommandResult> {
  if (options.signal?.aborted) return skippedCommand('aborted')

  const kernel: NativeCommandKernel = options.kernel ?? hostKernel()
  const cancel = kernel.createSshCommandCancel()
  const handle: ActiveCommandHandle = { kill: () => cancel.cancel() }
  if (options.registerActive && !options.registerActive(handle)) {
    cancel.dispose()
    return skippedCommand('teardown')
  }

  let aborted = false
  const onAbort = (): void => {
    aborted = true
    cancel.cancel()
  }
  options.signal?.addEventListener('abort', onAbort, { once: true })

  if (options.signal?.aborted) {
    onAbort()
  }

  let output: NativeSshCommandOutput
  let killedByTeardown: boolean
  try {
    const env = normalizeProcessEnv(options.env)
    output = await cancel.run({
      command: options.command,
      args: options.args,
      ...(env ? { env } : {}),
      timeoutMs: limit(options.timeoutMs),
      maxStdoutBytes: limit(options.maxStdoutBytes),
      maxStderrBytes: limit(options.maxStderrBytes),
      ...(options.masterFdGraceMs === undefined
        ? {}
        : { masterFdGraceMs: limit(options.masterFdGraceMs) }),
    })
  } finally {
    options.signal?.removeEventListener('abort', onAbort)
    cancel.dispose()
    killedByTeardown = options.unregisterActive?.(handle) ?? false
  }

  const spawnError =
    !output.spawned && (output.spawnErrorCode !== null || output.spawnErrorMessage !== null)
      ? makeSpawnError(output.spawnErrorCode, output.spawnErrorMessage)
      : undefined

  return {
    code: output.code,
    signal: output.signal as NodeJS.Signals | null,
    stdout: output.stdout,
    stderr: output.stderr.toString('utf8'),
    truncated: output.truncated,
    timedOut: output.timedOut,
    spawned: output.spawned,
    aborted: aborted || (output.cancelled && !killedByTeardown),
    killedByTeardown,
    ...(spawnError ? { spawnError } : {}),
  }
}
