// Native host-kernel bridge for WSL output decoding, distribution discovery
// parsing, and bounded `wsl.exe` discovery probes backed by `createExecCancel`.

import type { WslDistro, WslDistroState } from '@shared/remote/hosts'
import { mergeExecEnv, type NativeExecKernel } from '../agent-host/native-exec'
import { hostKernel } from '../agent-host/native-kernel'

export const WSL_PROBE_MAX_BUFFER = 1024 * 1024

export interface NativeWslDistro {
  name: string
  state: string
  version: number
  isDefault: boolean
}

export interface NativeWslKernel {
  decodeWslOutput(data: Uint8Array): string
  parseWslQuietList(text: string): string[]
  parseWslVerboseOutput(text: string, runningNames?: string[] | null): NativeWslDistro[]
}

function uint32Limit(value: number): number {
  if (!Number.isFinite(value) || value < 0 || value > 0xffff_ffff) {
    throw new RangeError('Invalid WSL probe limit')
  }
  return Math.trunc(value)
}

function toWslDistroState(state: string): WslDistroState {
  if (state === 'running' || state === 'stopped' || state === 'installing') return state
  return 'other'
}

export function decodeNativeWslOutput(data: Uint8Array, kernel?: NativeWslKernel): string {
  return (kernel ?? hostKernel()).decodeWslOutput(data)
}

export function parseNativeWslQuietList(text: string, kernel?: NativeWslKernel): string[] {
  return (kernel ?? hostKernel()).parseWslQuietList(text)
}

export function parseNativeWslVerboseOutput(
  text: string,
  runningNames?: ReadonlySet<string>,
  kernel?: NativeWslKernel,
): WslDistro[] {
  const rows = (kernel ?? hostKernel()).parseWslVerboseOutput(
    text,
    runningNames ? [...runningNames] : null,
  )
  return rows.map((row) => ({
    name: row.name,
    state: toWslDistroState(row.state),
    version: row.version === 1 ? 1 : 2,
    isDefault: row.isDefault,
  }))
}

export interface WslProbeExecResult {
  code: number | null
  stdout: Buffer
  stderr: Buffer
  missing?: boolean
  timedOut?: boolean
  cancelled?: boolean
  maxBufferExceeded?: boolean
  spawnErrorMessage?: string
}

export interface ExecNativeWslProbeOptions {
  program: string
  args: string[]
  timeoutMs: number
  maxBuffer?: number
  env?: NodeJS.ProcessEnv
  platform?: NodeJS.Platform
  signal?: AbortSignal
  kernel?: NativeExecKernel
}

/**
 * Runs a bounded `wsl.exe` discovery probe via the host kernel's shared
 * `createExecCancel()`, returning raw stdout/stderr buffers for Rust decoding
 * without falling back to Node's child_process.
 */
export async function execNativeWslProbe(
  options: ExecNativeWslProbeOptions,
): Promise<WslProbeExecResult> {
  if (options.signal?.aborted) {
    return { code: null, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0), cancelled: true }
  }

  const kernel: NativeExecKernel = options.kernel ?? hostKernel()
  const cancel = kernel.createExecCancel()
  let aborted = false
  const onAbort = (): void => {
    aborted = true
    cancel.cancel()
  }
  options.signal?.addEventListener('abort', onAbort, { once: true })
  if (options.signal?.aborted) onAbort()

  try {
    const maxBuffer = uint32Limit(options.maxBuffer ?? WSL_PROBE_MAX_BUFFER)
    const env = mergeExecEnv([options.env ?? process.env, { WSL_UTF8: '1' }], options.platform)
    const output = await cancel.run({
      command: options.program,
      args: options.args,
      env,
      timeoutMs: uint32Limit(options.timeoutMs),
      maxStdoutBytes: maxBuffer,
      maxStderrBytes: maxBuffer,
    })

    if (aborted || output.cancelled) {
      return {
        code: null,
        stdout: output.stdout,
        stderr: output.stderr,
        cancelled: true,
      }
    }
    if (!output.spawned) {
      if (output.spawnErrorCode === 'ENOENT') {
        return { code: null, stdout: output.stdout, stderr: output.stderr, missing: true }
      }
      return {
        code: 1,
        stdout: output.stdout,
        stderr: output.stderr,
        ...(output.spawnErrorMessage ? { spawnErrorMessage: output.spawnErrorMessage } : {}),
      }
    }
    if (output.timedOut) {
      return {
        code: null,
        stdout: output.stdout,
        stderr: output.stderr,
        timedOut: true,
      }
    }
    if (output.maxBufferExceeded) {
      return {
        code: 1,
        stdout: output.stdout,
        stderr: output.stderr,
        maxBufferExceeded: true,
      }
    }
    return {
      code: output.code ?? 1,
      stdout: output.stdout,
      stderr: output.stderr,
    }
  } finally {
    options.signal?.removeEventListener('abort', onAbort)
    cancel.dispose()
  }
}
