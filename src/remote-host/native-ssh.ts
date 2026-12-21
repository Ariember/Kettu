// Native Rust SSH subprocess bridge for the live desktop host. Wraps the
// host kernel's Tokio-managed system `ssh` child process in a Node Duplex
// using Promise-based read/write backpressure so `SshForward` keeps using
// `streamTransport` unchanged and `runSsh`/`pipeFileOverSsh` share the same
// lifecycle and cancellation semantics.

import { Duplex, type Writable } from 'node:stream'
import { StringDecoder } from 'node:string_decoder'
import type { DirectAddress } from '@shared/remote/protocol'
import type { Transport } from '@shared/remote/transport'
import { hostKernel, normalizeProcessEnv } from '../agent-host/native-kernel'
import { CLOSE_GRACE_MS } from './limits'
import type { SshProblem, SshProgram, SshRun } from './ssh'
import { streamTransport } from './stream-transport'

const LOOPBACK_IPV4 = '127.0.0.1'
const LOOPBACK_IPV6 = '::1'
const DUPLEX_HIGH_WATER_MARK = 64 * 1024

export interface NativeSshExitStatus {
  code: number | null
  stderr: string
}

export interface NativeSshProcessHandle {
  readonly pid: number
  read(): Promise<Buffer | null>
  write(chunk: Buffer): Promise<void>
  endStdin(): Promise<void>
  stderrTail(): string
  wait(): Promise<NativeSshExitStatus>
  kill(): void
}

export interface NativeSshKernel {
  spawnSsh(
    command: string,
    args: string[],
    env: Record<string, string> | null,
    purpose: 'daemon' | 'managed' | 'command',
    maxStderrBytes?: number | null,
    exitDrainMs?: number | null,
  ): Promise<NativeSshProcessHandle>
}

export interface NativeSshDuplexCallbacks {
  onExit?: (status: NativeSshExitStatus) => void
}

const SPAWN_ERROR_PREFIX = /^(ENOENT|EACCES|EINVAL|EIO):\s*(.*)$/

/** Formats and restricts an `ssh -W` target to the remote daemon's loopback only. */
export function formatLoopbackForward(address: DirectAddress): string {
  if (!Number.isSafeInteger(address.port) || address.port < 1 || address.port > 65535) {
    throw new RangeError('SSH tunnel port must be between 1 and 65535')
  }
  if (address.host === LOOPBACK_IPV4) return `${LOOPBACK_IPV4}:${address.port}`
  if (address.host === LOOPBACK_IPV6) return `[${LOOPBACK_IPV6}]:${address.port}`
  throw new RangeError('SSH tunnel destination must be daemon loopback')
}

function makeBrokenPipeError(): NodeJS.ErrnoException {
  const error: NodeJS.ErrnoException = new Error('SSH stdin pipe closed')
  error.code = 'EPIPE'
  return error
}

/** Converts a Rust SSH spawn error into an ErrnoException while leaving kernel errors intact. */
export function normalizeNativeSshSpawnError(error: unknown): {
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

/**
 * Node Duplex backed by a Tokio-managed `NativeSshProcessHandle`.
 * Pull-based `read()` and Promise-based `write()` propagate backpressure
 * naturally and guarantee every stdout byte arrives before `'close'`.
 */
export class NativeSshDuplex extends Duplex {
  private reading = false
  private readEnded = false
  private exitSeen = false
  private stdinEnded = false

  constructor(
    private readonly handle: NativeSshProcessHandle,
    callbacks: NativeSshDuplexCallbacks = {},
  ) {
    super({
      // Keep the duplex alive until wait() has delivered the actual exit code
      // and every queued stdout byte has been read, in either order.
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
        callbacks.onExit?.({ code: status.code ?? null, stderr: status.stderr })
        if (this.readableEnded) this.destroy()
      },
      (error: Error) => {
        callbacks.onExit?.({ code: null, stderr: this.handle.stderrTail() })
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
      this.destroy(error instanceof Error ? error : new Error('SSH output read failed'))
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

export interface NativeSshForwardOptions {
  program: SshProgram
  args: string[]
  signal: AbortSignal
  maxStderrBytes: number
  outputWaitMs: number
  onLiveStderr: (reader: (() => string) | null) => void
  onExit: (status: NativeSshExitStatus) => void
  onMissing: () => void
  kernel?: NativeSshKernel
}

/** Opens an `ssh -W` loopback tunnel through the Rust host kernel and wraps it in `streamTransport`. */
export function connectNativeSshForward(options: NativeSshForwardOptions): Promise<Transport> {
  const { program, args, signal, maxStderrBytes, outputWaitMs, onLiveStderr, onExit, onMissing } =
    options
  if (signal.aborted) return Promise.reject(signal.reason)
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
      .spawnSsh(
        program.command,
        args,
        normalizeProcessEnv(program.env),
        'daemon',
        maxStderrBytes,
        outputWaitMs,
      )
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
          onLiveStderr(() => handle.stderrTail())
          const duplex = new NativeSshDuplex(handle, {
            onExit: (status) => {
              onLiveStderr(null)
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
              // The end of its input closes the forward; ssh that lingers is stopped.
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
          const { error, isSpawnError } = normalizeNativeSshSpawnError(rawError)
          if (isSpawnError && error.code === 'ENOENT') onMissing()
          reject(error)
        },
      )
  })
}

export interface NativeSshCommandOptions {
  program: SshProgram
  args: string[]
  timeoutMs: number
  timeoutMessage: string
  signal: AbortSignal
  maxOutput: number
  outputWaitMs: number
  classifyProblem: (stderr: string) => SshProblem | null
  feedStdin: (stdin: Writable, fail: (message: string) => void) => void
  kernel?: NativeSshKernel
}

const keepTail = (kept: string, chunk: string, limit: number): string => {
  const next = kept + chunk
  return next.length > limit ? next.slice(-limit) : next
}

/** Runs a one-shot SSH script or streamed archive upload through the Rust host kernel. */
export function runNativeSshCommand(options: NativeSshCommandOptions): Promise<SshRun | null> {
  const {
    program,
    args,
    timeoutMs,
    timeoutMessage,
    signal,
    maxOutput,
    outputWaitMs,
    classifyProblem,
    feedStdin,
  } = options
  if (signal.aborted) return Promise.resolve(null)
  const kernel = options.kernel ?? hostKernel()

  return new Promise((resolve, reject) => {
    let stdout = ''
    let stderr = ''
    let exitCode: number | null = null
    let done = false
    let handle: NativeSshProcessHandle | null = null
    let duplex: NativeSshDuplex | null = null
    const stdoutDecoder = new StringDecoder('utf8')

    const finish = (run: SshRun | null): void => {
      if (done) return
      done = true
      clearTimeout(timer)
      signal.removeEventListener('abort', onAbort)
      if (duplex && !duplex.destroyed) duplex.destroy()
      resolve(run)
    }

    const onAbort = (): void => {
      handle?.kill()
      finish(null)
    }

    const timer = setTimeout(() => {
      stderr = keepTail(handle?.stderrTail() ?? stderr, `\n${timeoutMessage}\n`, maxOutput)
      handle?.kill()
      finish({ code: null, stdout, stderr, problem: null })
    }, timeoutMs)

    signal.addEventListener('abort', onAbort, { once: true })

    kernel
      .spawnSsh(
        program.command,
        args,
        normalizeProcessEnv(program.env),
        'command',
        maxOutput,
        outputWaitMs,
      )
      .then(
        (spawned) => {
          handle = spawned
          if (done || signal.aborted) {
            spawned.kill()
            finish(null)
            return
          }
          duplex = new NativeSshDuplex(spawned, {
            onExit: (status) => {
              exitCode = status.code
              stderr =
                status.stderr.length > maxOutput ? status.stderr.slice(-maxOutput) : status.stderr
            },
          })

          // ssh that exits before reading all of stdin breaks the pipe; its exit says why.
          duplex.on('error', (error: NodeJS.ErrnoException) => {
            if (error.code === 'EPIPE') return
            stderr = keepTail(spawned.stderrTail(), `\n${error.message}\n`, maxOutput)
            finish({ code: null, stdout, stderr, problem: null })
          })
          duplex.on('data', (chunk: Buffer) => {
            const text = stdoutDecoder.write(chunk)
            if (text) stdout = keepTail(stdout, text, maxOutput)
          })
          duplex.once('close', () => {
            const rest = stdoutDecoder.end()
            if (rest) stdout = keepTail(stdout, rest, maxOutput)
            finish({
              code: exitCode,
              stdout,
              stderr,
              problem: exitCode === 255 ? classifyProblem(stderr) : null,
            })
          })

          const failed = (message: string): void => {
            stderr = keepTail(spawned.stderrTail(), `${message}\n`, maxOutput)
            spawned.kill()
            finish({ code: 1, stdout, stderr, problem: null })
          }
          try {
            feedStdin(duplex, failed)
          } catch (error) {
            failed(error instanceof Error ? error.message : 'SSH input failed')
          }
        },
        (rawError) => {
          if (done) return
          const { error, isSpawnError } = normalizeNativeSshSpawnError(rawError)
          if (!isSpawnError) {
            // Surface missing/broken native bindings loudly instead of masking them as SSH failure.
            done = true
            clearTimeout(timer)
            signal.removeEventListener('abort', onAbort)
            reject(error)
            return
          }
          finish({
            code: null,
            stdout,
            stderr: error.message,
            problem: error.code === 'ENOENT' ? 'missing' : null,
          })
        },
      )
  })
}
