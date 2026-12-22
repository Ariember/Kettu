// Native host-kernel bridge for bounded Git commands and system probes.

import { isAbsolute } from 'node:path'
import { hostKernel } from './native-kernel'

export interface NativeExecRequest {
  command: string
  args: string[]
  cwd?: string
  env?: Record<string, string>
  timeoutMs: number
  maxStdoutBytes: number
  maxStderrBytes: number
}

export interface NativeExecOutput {
  code: number | null
  signal: string | null
  stdout: Buffer
  stderr: Buffer
  maxBufferExceeded: boolean
  timedOut: boolean
  spawned: boolean
  cancelled: boolean
  cwdMissing: boolean
  spawnErrorCode: string | null
  spawnErrorMessage: string | null
}

export interface NativeExecCancel {
  run(request: NativeExecRequest): Promise<NativeExecOutput>
  cancel(): void
  dispose(): void
}

export interface NativeExecKernel {
  createExecCancel(): NativeExecCancel
}

export interface ActiveExecHandle {
  kill(): void
}

export interface NativeExecResult {
  code: number | null
  signal: string | null
  stdout: string
  stderr: string
  maxBufferExceeded: boolean
  timedOut: boolean
  spawned: boolean
  aborted: boolean
  killedByTeardown: boolean
  cwdMissing: boolean
  spawnErrorCode: string | null
  spawnErrorMessage: string | null
}

export interface NativeExecOptions {
  command: string
  args: string[]
  cwd?: string
  env?: NodeJS.ProcessEnv
  /** Set when `env` was already normalized via `mergeExecEnv` / `normalizeExecEnv`. */
  envNormalized?: boolean
  platform?: NodeJS.Platform
  timeoutMs: number
  maxBuffer: number
  signal?: AbortSignal
  /** Registers an active child handle before launch; returning false skips spawning as torn down. */
  registerActive?: (handle: ActiveExecHandle) => boolean
  /** Removes the active child handle and returns whether teardown triggered the kill. */
  unregisterActive?: (handle: ActiveExecHandle) => boolean
  /** Optional kernel override for unit tests. Defaults to the native host kernel. */
  kernel?: NativeExecKernel
}

function limit(value: number): number {
  if (!Number.isFinite(value) || value < 0 || value > 0xffff_ffff) {
    throw new RangeError('Invalid command execution limit')
  }
  return Math.trunc(value)
}

/**
 * Merges environment layers in order for Rust `Command::env_clear().envs(...)`.
 * On Windows, strips hidden drive-directory entries (`=C:`) and deduplicates keys
 * case-insensitively in override order so later layers win over `BTreeMap` key order.
 */
export function mergeExecEnv(
  sources: readonly (NodeJS.ProcessEnv | undefined)[],
  platform: NodeJS.Platform = process.platform,
): Record<string, string> {
  const out: Record<string, string> = Object.create(null)
  const keysByLower = platform === 'win32' ? new Map<string, string>() : null
  for (const source of sources) {
    if (!source) continue
    for (const [key, value] of Object.entries(source)) {
      if (keysByLower) {
        if (key.startsWith('=')) continue
        const lower = key.toLowerCase()
        const previous = keysByLower.get(lower)
        if (previous !== undefined && previous !== key) {
          delete out[previous]
        }
        if (value === undefined) {
          delete out[key]
          keysByLower.delete(lower)
        } else {
          out[key] = value
          keysByLower.set(lower, key)
        }
      } else if (value === undefined) {
        delete out[key]
      } else {
        out[key] = value
      }
    }
  }
  return out
}

/** Normalizes a single Node environment object for native command execution. */
export function normalizeExecEnv(
  env?: NodeJS.ProcessEnv,
  platform: NodeJS.Platform = process.platform,
): Record<string, string> | undefined {
  return env === undefined ? undefined : mergeExecEnv([env], platform)
}

export function skippedExec(reason: 'aborted' | 'teardown'): NativeExecResult {
  return {
    code: null,
    signal: null,
    stdout: '',
    stderr: '',
    maxBufferExceeded: false,
    timedOut: false,
    spawned: false,
    aborted: reason === 'aborted',
    killedByTeardown: reason === 'teardown',
    cwdMissing: false,
    spawnErrorCode: null,
    spawnErrorMessage: null,
  }
}

/**
 * Runs a bounded-output child command through the Rust host kernel on N-API's
 * shared Tokio runtime. Propagates native kernel errors loudly without silently
 * falling back to Node child processes.
 */
export async function runNativeExec(options: NativeExecOptions): Promise<NativeExecResult> {
  if (options.signal?.aborted) return skippedExec('aborted')

  const kernel: NativeExecKernel = options.kernel ?? hostKernel()
  const cancel = kernel.createExecCancel()
  const handle: ActiveExecHandle = { kill: () => cancel.cancel() }
  if (options.registerActive && !options.registerActive(handle)) {
    cancel.dispose()
    return skippedExec('teardown')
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

  let output: NativeExecOutput
  let killedByTeardown: boolean
  try {
    const maxBuffer = limit(options.maxBuffer)
    const env = options.envNormalized
      ? (options.env as Record<string, string> | undefined)
      : normalizeExecEnv(options.env, options.platform)
    output = await cancel.run({
      command: options.command,
      args: options.args,
      ...(options.cwd !== undefined ? { cwd: options.cwd } : {}),
      ...(env !== undefined ? { env } : {}),
      timeoutMs: limit(options.timeoutMs),
      maxStdoutBytes: maxBuffer,
      maxStderrBytes: maxBuffer,
    })
  } finally {
    options.signal?.removeEventListener('abort', onAbort)
    cancel.dispose()
    killedByTeardown = options.unregisterActive?.(handle) ?? false
  }

  return {
    code: output.code,
    signal: output.signal,
    stdout: output.stdout.toString('utf8'),
    stderr: output.stderr.toString('utf8'),
    maxBufferExceeded: output.maxBufferExceeded,
    timedOut: output.timedOut,
    spawned: output.spawned,
    aborted: aborted || (output.cancelled && !killedByTeardown),
    killedByTeardown,
    cwdMissing: output.cwdMissing,
    spawnErrorCode: output.spawnErrorCode,
    spawnErrorMessage: output.spawnErrorMessage,
  }
}

/** Run an absolute system tool with the caller's existing environment and output limits. */
export async function runSystemCommand(
  file: string,
  args: readonly string[],
  options: { timeoutMs: number; maxBuffer?: number; env?: NodeJS.ProcessEnv },
): Promise<{ stdout: string; stderr: string }> {
  if (!isAbsolute(file)) throw new Error('System command requires an absolute path')
  const output = await runNativeExec({
    command: file,
    args: [...args],
    timeoutMs: options.timeoutMs,
    // System probes previously used execFile's default 1 MiB limit per pipe.
    maxBuffer: options.maxBuffer ?? 1024 * 1024,
    env: options.env,
  })
  if (output.timedOut) throw new Error('System command timed out')
  if (output.maxBufferExceeded) throw new Error('System command exceeded its output limit')
  if (!output.spawned || output.code !== 0) {
    // The macOS xattr probe uses stderr to recognize unsupported volumes.
    // Keep arguments and output out of the message shown in host logs.
    throw Object.assign(new Error(output.spawnErrorMessage ?? 'System command failed'), {
      code: output.spawnErrorCode ?? output.code,
      stderr: output.stderr,
    })
  }
  return { stdout: output.stdout, stderr: output.stderr }
}
