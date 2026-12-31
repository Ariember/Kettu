import { Readable } from 'node:stream'
import { describe, expect, it } from 'vitest'
import {
  connectNativeSshForward,
  formatLoopbackForward,
  runNativeSshCommand,
  type NativeSshExitStatus,
  type NativeSshKernel,
  type NativeSshProcessHandle,
} from './native-ssh'
import { addressArgs, OPTIONS, SshForward, sshProblem, SYSTEM_SSH } from './ssh'

class FakeNativeSshHandle implements NativeSshProcessHandle {
  readonly pid = 4242
  readonly writes: Buffer[] = []
  ended = false
  killed = false
  readCalls = 0
  stderrText = ''
  private stdoutQueue: (Buffer | null)[] = []
  private pendingRead: ((chunk: Buffer | null) => void) | null = null
  private holdNextWrite: (() => void) | null = null
  private releaseWriteGate: (() => void) | null = null
  private resolveExit!: (status: NativeSshExitStatus) => void
  private readonly exitPromise: Promise<NativeSshExitStatus>

  constructor() {
    this.exitPromise = new Promise((resolve) => {
      this.resolveExit = resolve
    })
  }

  pauseNextWrite(): void {
    this.holdNextWrite = () => {}
  }

  releaseWrite(): void {
    this.holdNextWrite = null
    const release = this.releaseWriteGate
    this.releaseWriteGate = null
    release?.()
  }

  pushStdout(chunk: Buffer | null): void {
    if (this.pendingRead) {
      const resolve = this.pendingRead
      this.pendingRead = null
      resolve(chunk)
    } else {
      this.stdoutQueue.push(chunk)
    }
  }

  finishExit(code: number | null, stderr = this.stderrText): void {
    this.stderrText = stderr
    this.resolveExit({ code, stderr })
  }

  read(): Promise<Buffer | null> {
    this.readCalls++
    if (this.stdoutQueue.length > 0) return Promise.resolve(this.stdoutQueue.shift()!)
    return new Promise((resolve) => {
      this.pendingRead = resolve
    })
  }

  async write(chunk: Buffer): Promise<void> {
    if (this.ended || this.killed) throw new Error('EPIPE: SSH stdin pipe closed')
    if (this.holdNextWrite) {
      this.holdNextWrite = null
      await new Promise<void>((resolve) => {
        this.releaseWriteGate = resolve
      })
    }
    this.writes.push(Buffer.from(chunk))
  }

  async endStdin(): Promise<void> {
    this.ended = true
  }

  stderrTail(): string {
    return this.stderrText
  }

  wait(): Promise<NativeSshExitStatus> {
    return this.exitPromise
  }

  kill(): void {
    this.killed = true
    this.releaseWrite()
    this.pushStdout(null)
    this.finishExit(null)
  }
}

function frame(payload: Uint8Array): Buffer {
  const header = Buffer.allocUnsafe(2)
  header.writeUInt16BE(payload.length, 0)
  return Buffer.concat([header, payload])
}

describe('native SSH loopback guard and Tokio Duplex bridge', () => {
  it('never substitutes OpenSSH for an explicitly bound vault credential', () => {
    const managed = { target: 'alice@devbox', serverId: 'server-1' }
    expect(() => addressArgs(managed)).toThrow('Managed SSH requires the native desktop')
  })

  it('restricts ssh -W forward destinations strictly to daemon loopback', async () => {
    expect(formatLoopbackForward({ host: '127.0.0.1', port: 4242 })).toBe('127.0.0.1:4242')
    expect(formatLoopbackForward({ host: '::1', port: 4242 })).toBe('[::1]:4242')

    for (const bad of [
      { host: '0.0.0.0', port: 4242 },
      { host: 'localhost', port: 4242 },
      { host: '10.0.0.5', port: 4242 },
      { host: '127.0.0.1', port: 0 },
      { host: '127.0.0.1', port: 70000 },
    ]) {
      expect(() => formatLoopbackForward(bad)).toThrow(RangeError)
      const forward = new SshForward(SYSTEM_SSH, { target: 'user@host' })
      await expect(forward.connect(bad, new AbortController().signal)).rejects.toThrow(RangeError)
    }
  })

  it('guarantees trailing stdout before close with Promise read/write backpressure', async () => {
    const handle = new FakeNativeSshHandle()
    let spawnCall: unknown[] | null = null
    const kernel: NativeSshKernel = {
      spawnSsh: async (...args) => {
        spawnCall = args
        return handle
      },
    }
    const observed: { liveStderr?: (() => string) | null; exitStatus?: NativeSshExitStatus } = {}

    const transport = await connectNativeSshForward({
      program: SYSTEM_SSH,
      args: [
        ...OPTIONS,
        '-W',
        '127.0.0.1:9001',
        ...addressArgs({ target: 'alice@devbox', sshPort: 2222 }),
      ],
      signal: new AbortController().signal,
      maxStderrBytes: 16 * 1024,
      outputWaitMs: 1_000,
      onLiveStderr: (reader) => {
        observed.liveStderr = reader
      },
      onExit: (status) => {
        observed.exitStatus = status
      },
      onMissing: () => {},
      kernel,
    })

    expect(spawnCall).toEqual([
      'ssh',
      [...OPTIONS, '-W', '127.0.0.1:9001', '-p', '2222', '--', 'alice@devbox'],
      null,
      'daemon',
      16 * 1024,
      1_000,
    ])

    const order: string[] = []
    transport.onMessage((msg) => order.push(`msg:${msg.length}`))
    transport.onClose(() => order.push('close'))

    // Write backpressure: hold first write promise until released, push second frame past HWM.
    handle.pauseNextWrite()
    const payload = new Uint8Array(40 * 1024).fill(7)
    transport.send(payload)
    transport.send(payload)
    expect(transport.buffered()).toBeGreaterThan(0)
    const drained = transport.drained()
    handle.releaseWrite()
    await drained
    expect(handle.writes).toHaveLength(2)
    expect(handle.writes[0]!.subarray(2)).toEqual(Buffer.from(payload))
    expect(handle.writes[1]!.subarray(2)).toEqual(Buffer.from(payload))

    // Live stderr is readable before exit, and trailing stdout arrives strictly before close.
    handle.stderrText = 'Permission denied (publickey).\n'
    expect(observed.liveStderr?.()).toContain('Permission denied')

    // Pause read, let exit arrive first, then resume and verify trailing stdout precedes close.
    transport.pause()
    const tail = new Uint8Array(40 * 1024).fill(3)
    handle.pushStdout(frame(tail))
    handle.pushStdout(frame(tail))
    await new Promise((resolve) => setImmediate(resolve))
    const callsWhilePaused = handle.readCalls
    handle.finishExit(255, handle.stderrText)
    await new Promise((resolve) => setImmediate(resolve))
    expect(order).not.toContain('close')
    expect(handle.readCalls).toBe(callsWhilePaused)

    handle.pushStdout(null)
    transport.resume()
    await new Promise((resolve) => setImmediate(resolve))
    expect(order).toEqual([`msg:${tail.length}`, `msg:${tail.length}`, 'close'])
    expect(observed.liveStderr).toBeNull()
    expect(observed.exitStatus?.code).toBe(255)
    expect(sshProblem(observed.exitStatus?.stderr ?? '')).toBe('auth')
    expect(handle.killed).toBe(false)
  })

  it('kills late-spawning handles on abort and preserves ENOENT and kernel errors', async () => {
    const controller = new AbortController()
    const lateHandle = new FakeNativeSshHandle()
    let releaseSpawn!: (handle: NativeSshProcessHandle) => void
    const pendingKernel: NativeSshKernel = {
      spawnSsh: () =>
        new Promise((resolve) => {
          releaseSpawn = resolve
        }),
    }

    const connectPromise = connectNativeSshForward({
      program: SYSTEM_SSH,
      args: [...OPTIONS, '-W', '127.0.0.1:9001', '--', 'devbox'],
      signal: controller.signal,
      maxStderrBytes: 4096,
      outputWaitMs: 1_000,
      onLiveStderr: () => {},
      onExit: () => {},
      onMissing: () => {},
      kernel: pendingKernel,
    })

    const abortReason = new Error('cancelled')
    controller.abort(abortReason)
    await expect(connectPromise).rejects.toBe(abortReason)
    releaseSpawn(lateHandle)
    await new Promise((resolve) => setImmediate(resolve))
    expect(lateHandle.killed).toBe(true)

    let missing = false
    const err = await connectNativeSshForward({
      program: SYSTEM_SSH,
      args: [...OPTIONS, '-W', '127.0.0.1:9001', '--', 'devbox'],
      signal: new AbortController().signal,
      maxStderrBytes: 4096,
      outputWaitMs: 1_000,
      onLiveStderr: () => {},
      onExit: () => {},
      onMissing: () => {
        missing = true
      },
      kernel: {
        spawnSsh: async () => {
          throw new Error('ENOENT: SSH executable not found')
        },
      },
    }).catch((e: NodeJS.ErrnoException) => e)
    expect((err as NodeJS.ErrnoException).code).toBe('ENOENT')
    expect(missing).toBe(true)
  })

  it('streams uploads through runNativeSshCommand and fails loudly on kernel errors', async () => {
    const handle = new FakeNativeSshHandle()
    handle.pauseNextWrite()

    const runPromise = runNativeSshCommand({
      program: SYSTEM_SSH,
      args: [...OPTIONS, '--', 'devbox', 'sh -s'],
      timeoutMs: 5_000,
      timeoutMessage: 'timed out',
      signal: new AbortController().signal,
      maxOutput: 1024,
      outputWaitMs: 1_000,
      classifyProblem: sshProblem,
      feedStdin: (stdin) => {
        Readable.from([Buffer.from('part-1-'), Buffer.from('part-2')]).pipe(stdin)
      },
      kernel: { spawnSsh: async () => handle },
    })

    await new Promise((resolve) => setImmediate(resolve))
    handle.releaseWrite()
    handle.pushStdout(Buffer.from('ok\n'))
    handle.finishExit(0, '')
    handle.pushStdout(null)

    const run = await runPromise
    expect(run).toEqual({ code: 0, stdout: 'ok\n', stderr: '', problem: null })
    expect(Buffer.concat(handle.writes).toString('utf8')).toBe('part-1-part-2')
    expect(handle.ended).toBe(true)

    await expect(
      runNativeSshCommand({
        program: SYSTEM_SSH,
        args: [...OPTIONS, '--', 'devbox', 'sh -s'],
        timeoutMs: 5_000,
        timeoutMessage: 'timed out',
        signal: new AbortController().signal,
        maxOutput: 1024,
        outputWaitMs: 1_000,
        classifyProblem: sshProblem,
        feedStdin: (stdin) => stdin.end('echo hi\n'),
        kernel: {
          spawnSsh: async () => {
            throw new Error('The native host kernel is not bundled with this host')
          },
        },
      }),
    ).rejects.toThrow('The native host kernel is not bundled with this host')
  })
})
