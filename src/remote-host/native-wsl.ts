// Native host-kernel bridge for WSL output decoding, distribution discovery,
// problem classification, one-shot script execution, stdin file transfer,
// loopback bridge forwarding, and keepalive supervision with circuit breaking.

import { Duplex } from 'node:stream'
import type { WslDistro, WslDistroState } from '@shared/remote/hosts'
import type { DirectAddress } from '@shared/remote/protocol'
import type { Transport } from '@shared/remote/transport'
import { mergeExecEnv, type NativeExecKernel } from '../agent-host/native-exec'
import { hostKernel } from '../agent-host/native-kernel'
import { CLOSE_GRACE_MS } from './limits'
import { streamTransport } from './stream-transport'
import type { WslPidListener, WslProblem, WslProgram, WslRun } from './wsl'

export const WSL_PROBE_MAX_BUFFER = 1024 * 1024
export const WSL_DEFAULT_MAX_OUTPUT = 256 * 1024
export const WSL_FORWARD_EXIT_DRAIN_MS = 1_000

const LOOPBACK_IPV4 = '127.0.0.1'
const LOOPBACK_IPV6 = '::1'
const DUPLEX_HIGH_WATER_MARK = 64 * 1024

const SPAWN_ERROR_PREFIX =
  /^(ENOENT|EACCES|EINVAL|EIO|ENOEXEC|ENAMETOOLONG|ENOTDIR|ENOMEM|EAGAIN|EMFILE|ENFILE|EPERM):\s*(.*)$/

export interface NativeWslDistro {
  name: string
  state: string
  version: number
  isDefault: boolean
}

export interface NativeWslRunScriptRequest {
  command: string
  programArgs: string[]
  distro: string
  script: string
  env?: Record<string, string>
  timeoutMs: number
  maxOutputBytes?: number | null
}

export interface NativeWslPipeFileRequest {
  command: string
  programArgs: string[]
  distro: string
  shellCommand: string
  filePath: string
  env?: Record<string, string>
  timeoutMs: number
  maxOutputBytes?: number | null
}

export interface NativeWslRunResult {
  code: number | null
  stdout: string
  stderr: string
  problem: string | null
  cancelled: boolean
  timedOut: boolean
  spawned: boolean
}

export interface NativeWslRunCancelHandle {
  runScript(request: NativeWslRunScriptRequest): Promise<NativeWslRunResult>
  pipeFile(request: NativeWslPipeFileRequest): Promise<NativeWslRunResult>
  cancel(): void
  dispose(): void
}

export interface NativeWslForwardRequest {
  command: string
  programArgs: string[]
  distro: string
  port: number
  env?: Record<string, string>
  maxStderrBytes?: number | null
  exitDrainMs?: number | null
}

export interface NativeWslForwardExitStatus {
  code: number | null
  stderr: string
  problem: string | null
}

export interface NativeWslForwardHandle {
  readonly pid: number
  read(): Promise<Buffer | null>
  write(chunk: Buffer): Promise<void>
  endStdin(): Promise<void>
  stderrTail(): string
  wait(): Promise<NativeWslForwardExitStatus>
  kill(): void
}

export interface NativeWslKeepaliveConfig {
  command: string
  programArgs: string[]
  distro: string
  managedRun: boolean
  env?: Record<string, string>
  circuitWindowMs?: number | null
  circuitMaxExits?: number | null
  useExternalClock?: boolean | null
}

export interface NativeWslKeepaliveSpawn {
  generation: number
  pid: number
}

export interface NativeWslKeepaliveExit {
  generation: number
  pid: number
  reportedAlive: boolean
  code: number | null
  unexpected: boolean
  circuitTripped: boolean
}

export interface NativeWslKeepaliveHandle {
  readonly active: boolean
  readonly isManagedRun: boolean
  readonly hasLiveChildren: boolean
  beginEnsure(): number | null
  setManagedRun(managedRun: boolean): number | null
  stop(): void
  resetCircuit(): void
  recordUnexpectedExit(nowMs: number): boolean
  waitForLiveExits(timeoutMs?: number | null): Promise<boolean>
  runGeneration(generation: number): Promise<NativeWslKeepaliveExit>
}

export interface NativeWslKernel {
  decodeWslOutput(data: Uint8Array): string
  isInternalWslDistro(name: string): boolean
  classifyWslProblem(output: string): string | null
  isWslUnsupportedInstallOutput(output: string): boolean
  classifyWslDiscoveryOutput(output: string): string | null
  parseWslSystemdFlag(stdout: string): boolean | null
  buildWslExecArgs(programArgs: string[], distro: string, command: string[]): string[]
  parseWslQuietList(text: string): string[]
  parseWslVerboseOutput(text: string, runningNames?: string[] | null): NativeWslDistro[]
  createWslRunCancel(): NativeWslRunCancelHandle
  spawnWslForward(request: NativeWslForwardRequest): Promise<NativeWslForwardHandle>
  createWslKeepalive(
    config: NativeWslKeepaliveConfig,
    onSpawn: (event: NativeWslKeepaliveSpawn) => void,
  ): NativeWslKeepaliveHandle
}

export type WslDiscoveryClassification = 'no_distros' | 'wsl_missing'

function uint32Limit(value: number): number {
  if (!Number.isFinite(value) || value < 0 || value > 0xffff_ffff) {
    throw new RangeError('Invalid WSL limit')
  }
  return Math.trunc(value)
}

function toWslDistroState(state: string): WslDistroState {
  if (state === 'running' || state === 'stopped' || state === 'installing') return state
  return 'other'
}

export function toWslProblem(value: string | null): WslProblem | null {
  if (
    value === 'missing' ||
    value === 'not_found' ||
    value === 'uninitialized' ||
    value === 'unsupported_version' ||
    value === 'refused'
  ) {
    return value
  }
  return null
}

function prepareWslEnv(
  env?: NodeJS.ProcessEnv,
  platform: NodeJS.Platform = process.platform,
): Record<string, string> | undefined {
  // Let Rust inherit the host process environment and add WSL_UTF8=1 directly.
  if (!env || env === process.env) return undefined
  return mergeExecEnv([env, { WSL_UTF8: '1' }], platform)
}

function makeBrokenPipeError(): NodeJS.ErrnoException {
  const error: NodeJS.ErrnoException = new Error('WSL bridge stdin pipe closed')
  error.code = 'EPIPE'
  return error
}

/** Validates that a WSL bridge target stays strictly on daemon loopback. */
export function validateWslLoopbackAddress(address: DirectAddress): number {
  if (!Number.isSafeInteger(address.port) || address.port < 1 || address.port > 65_535) {
    throw new RangeError('WSL bridge port must be between 1 and 65535')
  }
  if (address.host !== LOOPBACK_IPV4 && address.host !== LOOPBACK_IPV6) {
    throw new RangeError('WSL bridge destination must be daemon loopback')
  }
  return address.port
}

/** Converts a Rust WSL spawn error into an ErrnoException while leaving kernel errors intact. */
export function normalizeNativeWslSpawnError(error: unknown): {
  error: NodeJS.ErrnoException
  isSpawnError: boolean
} {
  const err = error instanceof Error ? error : new Error(String(error))
  const match = SPAWN_ERROR_PREFIX.exec(err.message)
  if (!match) return { error: err as NodeJS.ErrnoException, isSpawnError: false }
  const errno: NodeJS.ErrnoException = new Error(match[2] || err.message)
  errno.code = match[1]!
  return { error: errno, isSpawnError: true }
}

export function decodeNativeWslOutput(data: Uint8Array, kernel?: NativeWslKernel): string {
  return (kernel ?? hostKernel()).decodeWslOutput(data)
}

export function isNativeInternalWslDistro(name: string, kernel?: NativeWslKernel): boolean {
  return (kernel ?? hostKernel()).isInternalWslDistro(name)
}

export function classifyNativeWslProblem(
  output: string,
  kernel?: NativeWslKernel,
): WslProblem | null {
  return toWslProblem((kernel ?? hostKernel()).classifyWslProblem(output))
}

export function isNativeWslUnsupportedInstallOutput(
  output: string,
  kernel?: NativeWslKernel,
): boolean {
  return (kernel ?? hostKernel()).isWslUnsupportedInstallOutput(output)
}

export function classifyNativeWslDiscoveryOutput(
  output: string,
  kernel?: NativeWslKernel,
): WslDiscoveryClassification | null {
  const result = (kernel ?? hostKernel()).classifyWslDiscoveryOutput(output)
  if (result === 'no_distros' || result === 'wsl_missing') return result
  return null
}

export function parseNativeWslSystemdFlag(
  stdout: string,
  kernel?: NativeWslKernel,
): boolean | null {
  return (kernel ?? hostKernel()).parseWslSystemdFlag(stdout)
}

export function buildNativeWslExecArgs(
  programArgs: readonly string[],
  distro: string,
  command: readonly string[],
  kernel?: NativeWslKernel,
): string[] {
  return (kernel ?? hostKernel()).buildWslExecArgs([...programArgs], distro, [...command])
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

export interface NativeWslRunScriptOptions {
  program: WslProgram
  distro: string
  script: string
  timeoutMs: number
  maxOutputBytes?: number
  signal?: AbortSignal
  kernel?: NativeWslKernel
}

/** Runs a POSIX shell script inside WSL through the Rust host kernel. */
export async function runNativeWslScript(
  options: NativeWslRunScriptOptions,
): Promise<WslRun | null> {
  if (options.signal?.aborted) return null
  const kernel = options.kernel ?? hostKernel()
  const cancel = kernel.createWslRunCancel()
  let aborted = false
  const onAbort = (): void => {
    aborted = true
    cancel.cancel()
  }
  options.signal?.addEventListener('abort', onAbort, { once: true })
  if (options.signal?.aborted) onAbort()

  try {
    const result = await cancel.runScript({
      command: options.program.command,
      programArgs: [...options.program.args],
      distro: options.distro,
      script: options.script,
      env: prepareWslEnv(options.program.env),
      timeoutMs: uint32Limit(options.timeoutMs),
      maxOutputBytes: uint32Limit(options.maxOutputBytes ?? WSL_DEFAULT_MAX_OUTPUT),
    })
    if (aborted || result.cancelled) return null
    return {
      code: result.code,
      stdout: result.stdout,
      stderr: result.stderr,
      problem: toWslProblem(result.problem),
    }
  } finally {
    options.signal?.removeEventListener('abort', onAbort)
    cancel.dispose()
  }
}

export interface NativeWslPipeFileOptions {
  program: WslProgram
  distro: string
  shellCommand: string
  filePath: string
  timeoutMs: number
  maxOutputBytes?: number
  signal?: AbortSignal
  kernel?: NativeWslKernel
}

/** Streams a local file into a WSL command's stdin through the Rust host kernel. */
export async function pipeNativeFileToWsl(
  options: NativeWslPipeFileOptions,
): Promise<WslRun | null> {
  if (options.signal?.aborted) return null
  const kernel = options.kernel ?? hostKernel()
  const cancel = kernel.createWslRunCancel()
  let aborted = false
  const onAbort = (): void => {
    aborted = true
    cancel.cancel()
  }
  options.signal?.addEventListener('abort', onAbort, { once: true })
  if (options.signal?.aborted) onAbort()

  try {
    const result = await cancel.pipeFile({
      command: options.program.command,
      programArgs: [...options.program.args],
      distro: options.distro,
      shellCommand: options.shellCommand,
      filePath: options.filePath,
      env: prepareWslEnv(options.program.env),
      timeoutMs: uint32Limit(options.timeoutMs),
      maxOutputBytes: uint32Limit(options.maxOutputBytes ?? WSL_DEFAULT_MAX_OUTPUT),
    })
    if (aborted || result.cancelled) return null
    return {
      code: result.code,
      stdout: result.stdout,
      stderr: result.stderr,
      problem: toWslProblem(result.problem),
    }
  } finally {
    options.signal?.removeEventListener('abort', onAbort)
    cancel.dispose()
  }
}

export interface NativeWslDuplexCallbacks {
  onExit?: (status: NativeWslForwardExitStatus) => void
}

/**
 * Node Duplex backed by a Tokio-managed `NativeWslForwardHandle`.
 * Pull-based `read()` and Promise-based `write()` propagate backpressure
 * naturally and guarantee every stdout byte arrives before `'close'`.
 */
export class NativeWslDuplex extends Duplex {
  private reading = false
  private readEnded = false
  private exitSeen = false
  private stdinEnded = false

  constructor(
    private readonly handle: NativeWslForwardHandle,
    callbacks: NativeWslDuplexCallbacks = {},
  ) {
    super({
      autoDestroy: false,
      readableHighWaterMark: DUPLEX_HIGH_WATER_MARK,
      writableHighWaterMark: DUPLEX_HIGH_WATER_MARK,
    })

    this.once('end', () => {
      if (this.exitSeen) this.destroy()
    })
    void this.handle.wait().then(
      (status) => {
        this.exitSeen = true
        callbacks.onExit?.({
          code: status.code ?? null,
          stderr: status.stderr,
          problem: status.problem ?? null,
        })
        if (this.readableEnded) this.destroy()
      },
      (error: Error) => {
        callbacks.onExit?.({
          code: null,
          stderr: this.handle.stderrTail(),
          problem: null,
        })
        this.destroy(error)
      },
    )
  }

  private async pumpRead(): Promise<void> {
    try {
      while (!this.destroyed && !this.readEnded) {
        const chunk = await this.handle.read()
        if (this.destroyed || this.readEnded) return
        if (!chunk) {
          this.readEnded = true
          this.push(null)
          return
        }
        const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
        if (!this.push(buf)) {
          this.reading = false
          return
        }
      }
    } catch (error) {
      this.destroy(error instanceof Error ? error : new Error('WSL bridge output read failed'))
    }
  }

  override _read(): void {
    if (this.reading || this.readEnded || this.destroyed) return
    this.reading = true
    void this.pumpRead()
  }

  override _write(
    chunk: Buffer | Uint8Array | string,
    encoding: BufferEncoding,
    callback: (error?: Error | null) => void,
  ): void {
    if (this.stdinEnded || this.destroyed) {
      callback(makeBrokenPipeError())
      return
    }
    const buf = Buffer.isBuffer(chunk)
      ? chunk
      : typeof chunk === 'string'
        ? Buffer.from(chunk, encoding)
        : Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength)
    if (buf.length === 0) {
      callback()
      return
    }
    this.handle.write(buf).then(
      () => callback(),
      () => {
        this.stdinEnded = true
        callback(makeBrokenPipeError())
      },
    )
  }

  override _final(callback: (error?: Error | null) => void): void {
    if (this.stdinEnded) {
      callback()
      return
    }
    this.stdinEnded = true
    this.handle.endStdin().then(
      () => callback(),
      () => callback(),
    )
  }

  override _destroy(error: Error | null, callback: (error?: Error | null) => void): void {
    this.stdinEnded = true
    this.readEnded = true
    if (error || !this.exitSeen) {
      this.handle.kill()
    } else {
      void this.handle.endStdin().catch(() => {})
    }
    callback(error)
  }
}

export interface ConnectNativeWslForwardOptions {
  program: WslProgram
  distro: string
  address: DirectAddress
  signal: AbortSignal
  maxStderrBytes: number
  exitDrainMs?: number
  onPid?: WslPidListener
  onLiveStderr: (reader: (() => string) | null) => void
  onExit: (status: NativeWslForwardExitStatus) => void
  onMissing: () => void
  kernel?: NativeWslKernel
}

/** Opens a WSL loopback bridge through the Rust host kernel and wraps it in `streamTransport`. */
export function connectNativeWslForward(
  options: ConnectNativeWslForwardOptions,
): Promise<Transport> {
  const {
    program,
    distro,
    address,
    signal,
    maxStderrBytes,
    exitDrainMs = WSL_FORWARD_EXIT_DRAIN_MS,
    onPid,
    onLiveStderr,
    onExit,
    onMissing,
  } = options
  if (signal.aborted) return Promise.reject(signal.reason)

  let port: number
  try {
    port = validateWslLoopbackAddress(address)
  } catch (error) {
    return Promise.reject(error)
  }

  const kernel = options.kernel ?? hostKernel()

  return new Promise((resolve, reject) => {
    let settled = false
    let aborted = false
    const onAbort = (): void => {
      aborted = true
      if (settled) return
      settled = true
      reject(signal.reason)
    }
    signal.addEventListener('abort', onAbort, { once: true })

    kernel
      .spawnWslForward({
        command: program.command,
        programArgs: [...program.args],
        distro,
        port,
        env: prepareWslEnv(program.env),
        maxStderrBytes: uint32Limit(maxStderrBytes),
        exitDrainMs: uint32Limit(exitDrainMs),
      })
      .then(
        (handle) => {
          signal.removeEventListener('abort', onAbort)
          if (aborted || signal.aborted) {
            handle.kill()
            if (!settled) {
              settled = true
              reject(signal.reason)
            }
            return
          }

          let trackedPid: number | null = null
          const untrack = (): void => {
            if (trackedPid !== null) {
              const pid = trackedPid
              trackedPid = null
              onPid?.(pid, false)
            }
          }
          if (handle.pid > 0) {
            trackedPid = handle.pid
            onPid?.(trackedPid, true)
          }

          onLiveStderr(() => handle.stderrTail())
          const duplex = new NativeWslDuplex(handle, {
            onExit: (status) => {
              onLiveStderr(null)
              untrack()
              onExit(status)
            },
          })
          const transport = streamTransport(duplex)
          let killTimer: ReturnType<typeof setTimeout> | undefined
          duplex.once('close', () => {
            onLiveStderr(null)
            if (killTimer !== undefined) {
              clearTimeout(killTimer)
              killTimer = undefined
            }
          })

          settled = true
          resolve({
            ...transport,
            close: () => {
              transport.close()
              if (!duplex.destroyed && killTimer === undefined) {
                killTimer = setTimeout(() => duplex.destroy(), CLOSE_GRACE_MS)
                killTimer.unref()
              }
            },
          })
        },
        (rawError) => {
          signal.removeEventListener('abort', onAbort)
          if (settled) return
          settled = true
          const { error, isSpawnError } = normalizeNativeWslSpawnError(rawError)
          if (isSpawnError && error.code === 'ENOENT') onMissing()
          reject(error)
        },
      )
  })
}

export interface CreateNativeWslKeepaliveOptions {
  program: WslProgram
  distro: string
  managedRun: boolean
  circuitWindowMs: number
  circuitMaxExits: number
  useExternalClock: boolean
  platform?: NodeJS.Platform
  kernel?: NativeWslKernel
}

export function createNativeWslKeepalive(
  options: CreateNativeWslKeepaliveOptions,
  onSpawn: (event: NativeWslKeepaliveSpawn) => void,
): NativeWslKeepaliveHandle {
  const kernel = options.kernel ?? hostKernel()
  return kernel.createWslKeepalive(
    {
      command: options.program.command,
      programArgs: [...options.program.args],
      distro: options.distro,
      managedRun: options.managedRun,
      env: prepareWslEnv(options.program.env, options.platform),
      circuitWindowMs: uint32Limit(options.circuitWindowMs),
      circuitMaxExits: uint32Limit(options.circuitMaxExits),
      useExternalClock: options.useExternalClock,
    },
    onSpawn,
  )
}
