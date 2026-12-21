import { describe, expect, it, vi } from 'vitest'
import { createSystemResolve, RESOLVE_TIMEOUT_MS } from '../../host-services/ssh-config'
import {
  runNativeBufferedCommand,
  type ActiveCommandHandle,
  type NativeCommandKernel,
  type NativeSshCommandCancel,
  type NativeSshCommandOutput,
  type NativeSshCommandRequest,
} from './native-command'

function makeOutput(overrides: Partial<NativeSshCommandOutput> = {}): NativeSshCommandOutput {
  return {
    code: 0,
    signal: null,
    stdout: Buffer.alloc(0),
    stderr: Buffer.alloc(0),
    truncated: false,
    timedOut: false,
    spawned: true,
    cancelled: false,
    spawnErrorCode: null,
    spawnErrorMessage: null,
    ...overrides,
  }
}

function makeFakeKernel(
  impl: (
    request: NativeSshCommandRequest,
    cancel: NativeSshCommandCancel & { cancelled: boolean; disposed: boolean },
  ) => Promise<NativeSshCommandOutput>,
): {
  kernel: NativeCommandKernel
  cancels: Array<NativeSshCommandCancel & { cancelled: boolean; disposed: boolean }>
  requests: NativeSshCommandRequest[]
} {
  const cancels: Array<NativeSshCommandCancel & { cancelled: boolean; disposed: boolean }> = []
  const requests: NativeSshCommandRequest[] = []
  const kernel: NativeCommandKernel = {
    createSshCommandCancel: () => {
      const state = {
        run(request: NativeSshCommandRequest) {
          requests.push(request)
          return impl(request, state)
        },
        cancelled: false,
        disposed: false,
        cancel() {
          state.cancelled = true
        },
        dispose() {
          state.disposed = true
        },
      }
      cancels.push(state)
      return state
    },
  }
  return { kernel, cancels, requests }
}

describe('native SSH config resolution', () => {
  it('rejects incomplete output and distinguishes a missing client from a failed alias', async () => {
    const stdout = Buffer.from('hostname 127.0.0.1\nport 2208\n')
    const outcomes = [
      makeOutput({ stdout }),
      makeOutput({ stdout, truncated: true }),
      makeOutput({ stdout, timedOut: true }),
      makeOutput({ stdout, code: 255 }),
      makeOutput({ spawned: false, code: null, spawnErrorCode: 'ENOENT' }),
    ]
    const fake = makeFakeKernel(async () => outcomes.shift()!)
    const resolve = createSystemResolve(undefined, 'win32', fake.kernel)
    expect(await resolve('dev')).toEqual({ stdout: stdout.toString() })
    expect(fake.requests[0]).toMatchObject({
      command: 'ssh',
      args: ['-G', '--', 'dev'],
      timeoutMs: RESOLVE_TIMEOUT_MS,
      maxStdoutBytes: 1024 * 1024,
      maxStderrBytes: 1024 * 1024,
    })
    expect(await resolve('dev')).toBe('failed')
    expect(await resolve('dev')).toBe('failed')
    expect(await resolve('dev')).toBe('failed')
    expect(await resolve('dev')).toBe('missing')
  })
})

describe('runNativeBufferedCommand', () => {
  it('forwards bounded request parameters, omits inherited env, and preserves binary stdout', async () => {
    const rawPayload = Buffer.from([0x89, 0x50, 0x00, 0x47])
    const { kernel, cancels, requests } = makeFakeKernel(async () =>
      makeOutput({
        code: 0,
        stdout: rawPayload,
        stderr: Buffer.from('warn\n', 'utf8'),
        truncated: true,
      }),
    )

    const result = await runNativeBufferedCommand({
      command: 'ssh',
      args: ['-o', 'BatchMode=yes', '--', 'prod', 'uname'],
      env: undefined,
      timeoutMs: 15_000,
      maxStdoutBytes: 4096,
      maxStderrBytes: 2048,
      masterFdGraceMs: 250,
      kernel,
    })

    expect(requests).toHaveLength(1)
    expect(requests[0]).toEqual({
      command: 'ssh',
      args: ['-o', 'BatchMode=yes', '--', 'prod', 'uname'],
      timeoutMs: 15_000,
      maxStdoutBytes: 4096,
      maxStderrBytes: 2048,
      masterFdGraceMs: 250,
    })
    expect('env' in requests[0]!).toBe(false)
    expect(cancels[0]!.disposed).toBe(true)
    expect(result.stdout.equals(rawPayload)).toBe(true)
    expect(result.stderr).toBe('warn\n')
    expect(result.truncated).toBe(true)
    expect(result.spawned).toBe(true)
    expect(result.spawnError).toBeUndefined()
  })

  it('serializes custom env without undefined values and maps ENOENT spawn errors', async () => {
    const { kernel, requests } = makeFakeKernel(async () =>
      makeOutput({
        code: null,
        spawned: false,
        spawnErrorCode: 'ENOENT',
        spawnErrorMessage: 'Failed to spawn SSH command (ENOENT)',
      }),
    )

    const result = await runNativeBufferedCommand({
      command: 'ssh',
      args: ['--'],
      env: { CUSTOM: '1', OMITTED: undefined },
      timeoutMs: 5_000,
      maxStdoutBytes: 1024,
      maxStderrBytes: 1024,
      masterFdGraceMs: 250,
      kernel,
    })

    expect(requests[0]?.env).toEqual({ CUSTOM: '1' })
    expect(result.spawned).toBe(false)
    expect(result.spawnError?.code).toBe('ENOENT')
    expect(result.spawnError?.message).toBe('Failed to spawn SSH command (ENOENT)')
  })

  it('cancels early on AbortSignal and skips spawning when already aborted', async () => {
    const preAborted = new AbortController()
    preAborted.abort()
    const unused = makeFakeKernel(async () => makeOutput())
    const skipped = await runNativeBufferedCommand({
      command: 'ssh',
      args: [],
      timeoutMs: 5_000,
      maxStdoutBytes: 1024,
      maxStderrBytes: 1024,
      masterFdGraceMs: 250,
      signal: preAborted.signal,
      kernel: unused.kernel,
    })
    expect(unused.requests).toHaveLength(0)
    expect(skipped).toMatchObject({ aborted: true, spawned: false, killedByTeardown: false })

    const controller = new AbortController()
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const { kernel, cancels } = makeFakeKernel(async (_req, cancel) => {
      await gate
      return makeOutput({
        code: null,
        signal: 'SIGTERM',
        stdout: Buffer.from('partial', 'utf8'),
        spawned: true,
        cancelled: cancel.cancelled,
      })
    })

    const promise = runNativeBufferedCommand({
      command: 'ssh',
      args: ['--', 'prod', 'sleep 60'],
      timeoutMs: 5_000,
      maxStdoutBytes: 1024,
      maxStderrBytes: 1024,
      masterFdGraceMs: 250,
      signal: controller.signal,
      kernel,
    })

    controller.abort()
    expect(cancels[0]!.cancelled).toBe(true)
    release()

    const res = await promise
    expect(res.aborted).toBe(true)
    expect(res.spawned).toBe(true)
    expect(res.signal).toBe('SIGTERM')
    expect(res.stdout.toString('utf8')).toBe('partial')
    expect(cancels[0]!.disposed).toBe(true)
  })

  it('tracks active teardown handles and propagates kernel failures without silent fallback', async () => {
    const rev = makeFakeKernel(async () => makeOutput())
    const rejectedBeforeLaunch = await runNativeBufferedCommand({
      command: 'ssh',
      args: [],
      timeoutMs: 5_000,
      maxStdoutBytes: 1024,
      maxStderrBytes: 1024,
      masterFdGraceMs: 250,
      registerActive: () => false,
      kernel: rev.kernel,
    })
    expect(rev.requests).toHaveLength(0)
    expect(rev.cancels[0]!.disposed).toBe(true)
    expect(rejectedBeforeLaunch).toMatchObject({ killedByTeardown: true, spawned: false })

    let activeHandle: ActiveCommandHandle | null = null
    let killed = false
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const td = makeFakeKernel(async (_req, cancel) => {
      await gate
      return makeOutput({
        code: null,
        signal: 'SIGTERM',
        spawned: true,
        cancelled: cancel.cancelled,
      })
    })
    const tdPromise = runNativeBufferedCommand({
      command: 'ssh',
      args: [],
      timeoutMs: 5_000,
      maxStdoutBytes: 1024,
      maxStderrBytes: 1024,
      masterFdGraceMs: 250,
      registerActive: (handle) => {
        activeHandle = handle
        return true
      },
      unregisterActive: (handle) => {
        expect(handle).toBe(activeHandle)
        return killed
      },
      kernel: td.kernel,
    })
    killed = true
    activeHandle!.kill()
    expect(td.cancels[0]!.cancelled).toBe(true)
    release()
    const tdRes = await tdPromise
    expect(tdRes).toMatchObject({ killedByTeardown: true, spawned: true, signal: 'SIGTERM' })

    const unregister = vi.fn(() => false)
    const fault = makeFakeKernel(async () => {
      throw new Error('native kernel fault')
    })
    await expect(
      runNativeBufferedCommand({
        command: 'ssh',
        args: [],
        timeoutMs: 5_000,
        maxStdoutBytes: 1024,
        maxStderrBytes: 1024,
        masterFdGraceMs: 250,
        registerActive: () => true,
        unregisterActive: unregister,
        kernel: fault.kernel,
      }),
    ).rejects.toThrow('native kernel fault')
    expect(unregister).toHaveBeenCalledTimes(1)
    expect(fault.cancels[0]!.disposed).toBe(true)
  })
})
