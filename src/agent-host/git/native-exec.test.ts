import { describe, expect, it, vi } from 'vitest'
import { CHILD_ENV, createExec, GIT_TIMEOUT_MS } from './exec'
import { createFakeExecKernel, makeNativeExecOutput } from './fake-native-exec'
import {
  mergeExecEnv,
  normalizeExecEnv,
  runNativeExec,
  type ActiveExecHandle,
} from '../native-exec'

const makeOutput = makeNativeExecOutput
const makeFakeKernel = createFakeExecKernel

describe('normalizeExecEnv', () => {
  it('omits undefined entries, strips Windows drive vars, and deduplicates Windows keys', () => {
    expect(normalizeExecEnv(undefined, 'linux')).toBeUndefined()
    expect(normalizeExecEnv({}, 'linux')).toEqual({})
    expect(
      normalizeExecEnv(
        { Path: 'C:\\old', '=C:': 'C:\\repo', PATH: 'C:\\new', KEEP: '1', DROP: undefined },
        'win32',
      ),
    ).toEqual({ PATH: 'C:\\new', KEEP: '1' })
    const cleared = normalizeExecEnv({ Path: 'C:\\old', PATH: undefined, KEEP: '1' }, 'win32')
    expect(cleared).toEqual({ KEEP: '1' })
  })

  it('merges env layers in Windows override order and clears undefined entries', () => {
    const winMerged = mergeExecEnv(
      [
        { PATH: 'C:\\first', Path: 'C:\\second', '=C:': 'C:\\repo', KEEP: 'base' },
        { LC_ALL: 'C' },
        { PATH: 'C:\\override', lc_all: 'en_US', keep: undefined },
      ],
      'win32',
    )
    expect(winMerged).toEqual({ PATH: 'C:\\override', lc_all: 'en_US' })

    const posixMerged = mergeExecEnv(
      [{ FOO: '1', BAR: '2' }, { LC_ALL: 'C' }, { FOO: undefined, BAR: '3' }],
      'linux',
    )
    expect(posixMerged).toEqual({ BAR: '3', LC_ALL: 'C' })
  })
})

describe('runNativeExec', () => {
  it('forwards bounded request parameters, decodes UTF-8 output, and disposes handles', async () => {
    const { kernel, cancels, requests } = makeFakeKernel(async () =>
      makeOutput({
        code: 0,
        stdout: Buffer.from('main\n', 'utf8'),
        stderr: Buffer.from('note\n', 'utf8'),
      }),
    )

    const result = await runNativeExec({
      command: 'git',
      args: ['rev-parse', '--abbrev-ref', 'HEAD'],
      cwd: '/repo',
      env: { LC_ALL: 'C', OMIT: undefined },
      platform: 'linux',
      timeoutMs: 10_000,
      maxBuffer: 4096,
      kernel,
    })

    expect(requests).toEqual([
      {
        command: 'git',
        args: ['rev-parse', '--abbrev-ref', 'HEAD'],
        cwd: '/repo',
        env: { LC_ALL: 'C' },
        timeoutMs: 10_000,
        maxStdoutBytes: 4096,
        maxStderrBytes: 4096,
      },
    ])
    expect(cancels[0]!.disposed).toBe(true)
    expect(result).toMatchObject({
      code: 0,
      stdout: 'main\n',
      stderr: 'note\n',
      spawned: true,
      maxBufferExceeded: false,
      timedOut: false,
      aborted: false,
      killedByTeardown: false,
    })
  })

  it('cancels on AbortSignal, skips pre-aborted calls, and propagates kernel faults', async () => {
    const preAborted = new AbortController()
    preAborted.abort()
    const unused = makeFakeKernel(async () => makeOutput())
    const skipped = await runNativeExec({
      command: 'git',
      args: ['status'],
      timeoutMs: 5_000,
      maxBuffer: 1024,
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
    const live = makeFakeKernel(async (_req, cancel) => {
      await gate
      return makeOutput({
        code: null,
        signal: 'SIGKILL',
        stdout: Buffer.from('partial', 'utf8'),
        cancelled: cancel.cancelled,
      })
    })
    const running = runNativeExec({
      command: 'git',
      args: ['fetch'],
      timeoutMs: 5_000,
      maxBuffer: 1024,
      signal: controller.signal,
      kernel: live.kernel,
    })
    controller.abort()
    expect(live.cancels[0]!.cancelled).toBe(true)
    release()
    const aborted = await running
    expect(aborted).toMatchObject({
      aborted: true,
      spawned: true,
      stdout: 'partial',
      signal: 'SIGKILL',
    })
    expect(live.cancels[0]!.disposed).toBe(true)

    const unregister = vi.fn(() => false)
    const fault = makeFakeKernel(async () => {
      throw new Error('native kernel fault')
    })
    await expect(
      runNativeExec({
        command: 'git',
        args: ['status'],
        timeoutMs: 5_000,
        maxBuffer: 1024,
        registerActive: () => true,
        unregisterActive: unregister,
        kernel: fault.kernel,
      }),
    ).rejects.toThrow('native kernel fault')
    expect(unregister).toHaveBeenCalledTimes(1)
    expect(fault.cancels[0]!.disposed).toBe(true)
  })

  it('tracks active teardown handles and validates limits before running', async () => {
    let activeHandle: ActiveExecHandle | null = null
    let disposed = false
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const fake = makeFakeKernel(async (_req, cancel) => {
      await gate
      return makeOutput({ code: null, cancelled: cancel.cancelled })
    })

    const promise = runNativeExec({
      command: 'gh',
      args: ['pr', 'view'],
      timeoutMs: 5_000,
      maxBuffer: 1024,
      registerActive: (handle) => {
        activeHandle = handle
        return true
      },
      unregisterActive: () => disposed,
      kernel: fake.kernel,
    })
    disposed = true
    activeHandle!.kill()
    expect(fake.cancels[0]!.cancelled).toBe(true)
    release()
    const outcome = await promise
    expect(outcome).toMatchObject({ killedByTeardown: true, aborted: false })

    const unregisterInvalid = vi.fn(() => false)
    const invalid = makeFakeKernel(async () => makeOutput())
    await expect(
      runNativeExec({
        command: 'git',
        args: [],
        timeoutMs: -1,
        maxBuffer: 1024,
        registerActive: () => true,
        unregisterActive: unregisterInvalid,
        kernel: invalid.kernel,
      }),
    ).rejects.toThrow(RangeError)
    expect(unregisterInvalid).toHaveBeenCalledTimes(1)
    expect(invalid.cancels[0]!.disposed).toBe(true)
  })
})

describe('createExec on the native kernel path', () => {
  it('supports git, gh, glab, and custom commands with priority and env overrides', async () => {
    const gates: Array<() => void> = []
    const fake = makeFakeKernel(async (request) => {
      await new Promise<void>((resolve) => gates.push(resolve))
      return makeOutput({ stdout: Buffer.from(`ran:${request.command}:${request.args[0] ?? ''}`) })
    })
    const runner = createExec(() => ({ BASE: '1', Path: 'C:\\old' }), {
      platform: 'win32',
      find: async (name) => `C:\\Tools\\${name}.exe`,
      kernel: fake.kernel,
      maxConcurrency: 1,
    })

    const first = runner.exec('git', ['status'], {
      cwd: 'C:\\repo',
      timeoutMs: GIT_TIMEOUT_MS,
      env: { PATH: 'C:\\new', SECRET: 'top-secret' },
    })
    const low = runner.exec('glab', ['mr', 'list'], {
      timeoutMs: GIT_TIMEOUT_MS,
      priority: 'low',
    })
    const high = runner.exec('custom-tool', ['--version'], {
      timeoutMs: GIT_TIMEOUT_MS,
      priority: 'normal',
    })

    await vi.waitFor(() => expect(gates).toHaveLength(1))
    gates[0]!()
    await vi.waitFor(() => expect(gates).toHaveLength(2))
    gates[1]!()
    await vi.waitFor(() => expect(gates).toHaveLength(3))
    gates[2]!()

    const results = await Promise.all([first, low, high])
    expect(results.map((r) => r.stdout)).toEqual([
      'ran:C:\\Tools\\git.exe:status',
      'ran:C:\\Tools\\glab.exe:mr',
      'ran:C:\\Tools\\custom-tool.exe:--version',
    ])
    expect(fake.requests.map((r) => r.command)).toEqual([
      'C:\\Tools\\git.exe',
      'C:\\Tools\\custom-tool.exe',
      'C:\\Tools\\glab.exe',
    ])
    expect(fake.requests[0]!.env).toMatchObject({
      ...CHILD_ENV,
      BASE: '1',
      PATH: 'C:\\new',
      SECRET: 'top-secret',
    })
    expect('Path' in fake.requests[0]!.env!).toBe(false)
  })

  it('classifies max-buffer, cwd-missing, not-found, unexecutable, and stale cache', async () => {
    const outcomes = [
      makeOutput({
        code: null,
        stdout: Buffer.from('partial-stdout', 'utf8'),
        stderr: Buffer.from('partial-stderr', 'utf8'),
        maxBufferExceeded: true,
      }),
      makeOutput({
        code: null,
        spawned: false,
        cwdMissing: true,
        spawnErrorCode: 'ENOTDIR',
        spawnErrorMessage: 'Working directory does not exist',
      }),
      makeOutput({
        code: null,
        spawned: false,
        cwdMissing: false,
        spawnErrorCode: 'ENOENT',
        spawnErrorMessage: 'Failed to spawn command (ENOENT)',
      }),
      makeOutput({
        code: null,
        spawned: false,
        cwdMissing: false,
        spawnErrorCode: 'EACCES',
        spawnErrorMessage: 'Failed to spawn command (EACCES)',
      }),
      makeOutput({
        code: 0,
        stdout: Buffer.from('recovered', 'utf8'),
      }),
    ]
    const fake = makeFakeKernel(async () => outcomes.shift()!)
    const find = vi
      .fn<(name: string, env: NodeJS.ProcessEnv) => Promise<string | null>>()
      .mockResolvedValueOnce('C:\\Git\\cmd\\git.exe')
      .mockResolvedValueOnce('C:\\Git2\\cmd\\git.exe')

    const runner = createExec(() => ({ PATH: 'C:\\Git\\cmd', TOKEN: 'do-not-leak' }), {
      platform: 'win32',
      find,
      kernel: fake.kernel,
    })

    const maxBuf = await runner.exec('git', ['diff', '--secret-arg'], {
      cwd: 'C:\\repo',
      timeoutMs: GIT_TIMEOUT_MS,
      maxBuffer: 14,
    })
    expect(maxBuf).toMatchObject({
      code: null,
      failure: 'max-buffer',
      stdout: 'partial-stdout',
      stderr: 'partial-stderr',
    })
    expect(maxBuf.message).not.toContain('--secret-arg')
    expect(maxBuf.message).not.toContain('do-not-leak')
    expect(find).toHaveBeenCalledTimes(1)

    // cwd-missing must not evict the cached Windows executable path.
    const missingCwd = await runner.exec('git', ['status'], {
      cwd: 'C:\\missing-repo',
      timeoutMs: GIT_TIMEOUT_MS,
    })
    expect(missingCwd.failure).toBe('cwd-missing')
    expect(missingCwd.message).not.toContain('missing-repo')
    expect(find).toHaveBeenCalledTimes(1)

    // not-found evicts the stale cached path so the next call re-probes PATH.
    const stale = await runner.exec('git', ['status'], {
      cwd: 'C:\\repo',
      timeoutMs: GIT_TIMEOUT_MS,
    })
    expect(stale.failure).toBe('not-found')

    const unexec = await runner.exec('git', ['status'], {
      cwd: 'C:\\repo',
      timeoutMs: GIT_TIMEOUT_MS,
    })
    expect(find).toHaveBeenCalledTimes(2)
    expect(unexec.failure).toBe('spawn')
    expect(unexec.message).toBe('Failed to spawn command (EACCES)')

    const ok = await runner.exec('git', ['status'], {
      cwd: 'C:\\repo',
      timeoutMs: GIT_TIMEOUT_MS,
    })
    expect(find).toHaveBeenCalledTimes(2)
    expect(ok).toMatchObject({ code: 0, failure: null, stdout: 'recovered' })
    expect(fake.requests[4]!.command).toBe('C:\\Git2\\cmd\\git.exe')
  })

  it('shares local Git slots, Windows resolution and disposal with native worktrees', async () => {
    const started = Promise.withResolvers<void>()
    const release = Promise.withResolvers<void>()
    const kernel = makeFakeKernel(async () => makeOutput({ code: 0 }))
    const runner = createExec(() => ({ Path: 'C:\\tools', GIT_TERMINAL_PROMPT: '1' }), {
      platform: 'win32',
      find: async () => 'C:\\tools\\git.exe',
      maxConcurrency: 1,
      kernel: kernel.kernel,
    })
    const job = runner.withNativeGit(async (context) => {
      started.resolve()
      expect(context.binary).toBe('C:\\tools\\git.exe')
      expect(context.env.GIT_TERMINAL_PROMPT).toBe('0')
      expect(context.concurrency).toBe(1)
      expect(context.hostStatus).toBe(false)
      await release.promise
      return context.signal.aborted
    })
    await started.promise
    const queued = runner.exec('git', ['rev-parse', 'HEAD'], { timeoutMs: GIT_TIMEOUT_MS })
    const another = runner.withNativeGit(async () => 'unexpected')
    await Promise.resolve()
    const stopped = vi.fn()
    const stopping = runner.killAll().then(stopped)
    await expect(queued).resolves.toMatchObject({ failure: 'killed' })
    await expect(another).rejects.toMatchObject({ result: { failure: 'killed' } })
    expect(stopped).not.toHaveBeenCalled()
    release.resolve()
    await expect(job).resolves.toBe(true)
    await stopping
    expect(stopped).toHaveBeenCalledOnce()
  })

  it('returns native Git slots on failure and separates status scans', async () => {
    const fake = makeFakeKernel(async () => makeOutput({ code: 0 }))
    const runner = createExec(() => ({}), { platform: 'linux', kernel: fake.kernel })
    await expect(
      runner.withNativeGit(async ({ hostStatus, concurrency }) => {
        expect(hostStatus).toBe(true)
        expect(concurrency).toBeGreaterThan(1)
        throw new Error('failed checkout')
      }),
    ).rejects.toThrow('failed checkout')
    const capacity = await runner.withNativeGit(async ({ concurrency }) => concurrency)
    expect(capacity).toBe(3)
    await runner.killAll()
  })

  it('killAll cancels queued and running native commands and waits for release', async () => {
    let releaseRunning!: () => void
    const gate = new Promise<void>((resolve) => {
      releaseRunning = resolve
    })
    const fake = makeFakeKernel(async (_req, cancel) => {
      await gate
      return makeOutput({
        code: null,
        stdout: Buffer.from('before-kill', 'utf8'),
        cancelled: cancel.cancelled,
      })
    })
    const runner = createExec(() => ({}), {
      platform: 'linux',
      kernel: fake.kernel,
      maxConcurrency: 1,
    })

    const running = runner.exec('git', ['fetch'], { timeoutMs: GIT_TIMEOUT_MS })
    const queued = runner.exec('git', ['status'], { timeoutMs: GIT_TIMEOUT_MS })
    await vi.waitFor(() => expect(fake.requests).toHaveLength(1))

    let killResolved = false
    const killing = runner.killAll().then(() => {
      killResolved = true
    })
    const killingAgain = runner.killAll()

    // Queued waiter resolves immediately, while killAll waits for the active child to release.
    expect(await queued).toMatchObject({
      code: null,
      failure: 'killed',
      message: 'The git service was disposed',
    })
    expect(fake.cancels[0]!.cancelled).toBe(true)
    await Promise.resolve()
    expect(killResolved).toBe(false)

    releaseRunning()
    await Promise.all([killing, killingAgain])
    expect(killResolved).toBe(true)

    expect(await running).toMatchObject({
      code: null,
      failure: 'killed',
      message: 'The git service was disposed',
      stdout: 'before-kill',
    })

    const afterStop = await runner.exec('git', ['status'], { timeoutMs: GIT_TIMEOUT_MS })
    expect(afterStop).toMatchObject({
      code: null,
      failure: 'killed',
      message: 'The git service was disposed',
    })
    expect(fake.requests).toHaveLength(1)
  })

  it('reports a failed native Windows lookup without leaking paths or attempting to spawn', async () => {
    const fake = makeFakeKernel(async () => makeOutput())
    const runner = createExec(() => ({}), {
      platform: 'win32',
      find: async () => {
        throw new Error('lookup failed at private-path')
      },
      kernel: fake.kernel,
    })
    await expect(
      runner.exec('git', ['status'], { timeoutMs: GIT_TIMEOUT_MS }),
    ).resolves.toMatchObject({
      code: null,
      failure: 'spawn',
      message: 'Failed to run native command',
    })
    expect(fake.requests).toHaveLength(0)
  })

  it('returns controlled spawn failure without rejecting on native kernel faults', async () => {
    const fake = makeFakeKernel(async () => {
      throw new Error('kernel exploded with /secret/path and TOKEN=abc')
    })
    const runner = createExec(() => ({ TOKEN: 'abc' }), {
      platform: 'linux',
      kernel: fake.kernel,
    })

    const result = await runner.exec('git', ['push', 'https://user:pass@example.com/repo.git'], {
      cwd: '/secret/path',
      timeoutMs: GIT_TIMEOUT_MS,
    })

    expect(result).toMatchObject({
      code: null,
      failure: 'spawn',
      message: 'Failed to run native command',
    })
    expect(result.message).not.toContain('pass')
    expect(result.message).not.toContain('secret')
    expect(result.message).not.toContain('TOKEN')
  })

  it('maps non-zero exits, signals, AbortSignal aborts, and invalid limits', async () => {
    const outcomes = [
      makeOutput({ code: 128, stderr: Buffer.from('fatal: not a git repository\n', 'utf8') }),
      makeOutput({ code: null, signal: 'SIGTERM' }),
    ]
    let releaseAbort!: () => void
    const abortGate = new Promise<void>((resolve) => {
      releaseAbort = resolve
    })
    const fake = makeFakeKernel(async (_req, cancel) => {
      if (outcomes.length > 0) return outcomes.shift()!
      await abortGate
      return makeOutput({ code: null, cancelled: cancel.cancelled })
    })
    const runner = createExec(() => ({ PATH: 'C:\\first', Path: 'C:\\second' }), {
      platform: 'win32',
      find: async () => 'C:\\Git\\cmd\\git.exe',
      kernel: fake.kernel,
    })

    const exitFail = await runner.exec('git', ['status'], {
      timeoutMs: GIT_TIMEOUT_MS,
      env: { PATH: 'C:\\override' },
    })
    expect(exitFail).toMatchObject({
      code: 128,
      failure: null,
      stderr: 'fatal: not a git repository\n',
    })
    expect(fake.requests[0]!.env?.PATH).toBe('C:\\override')
    expect('Path' in fake.requests[0]!.env!).toBe(false)

    const signalled = await runner.exec('git', ['fetch'], { timeoutMs: GIT_TIMEOUT_MS })
    expect(signalled).toMatchObject({
      code: null,
      failure: 'killed',
      message: 'Command terminated by signal SIGTERM',
    })

    const controller = new AbortController()
    const aborting = runner.exec('git', ['fetch'], {
      timeoutMs: GIT_TIMEOUT_MS,
      signal: controller.signal,
    })
    await vi.waitFor(() => expect(fake.requests).toHaveLength(3))
    controller.abort()
    releaseAbort()
    expect(await aborting).toMatchObject({
      code: null,
      failure: 'killed',
      message: 'The command was aborted',
    })

    const badLimit = await runner.exec('git', ['status'], {
      timeoutMs: GIT_TIMEOUT_MS,
      maxBuffer: -1,
    })
    expect(badLimit).toMatchObject({
      code: null,
      failure: 'spawn',
      message: 'Invalid command execution limit',
    })
  })

  it('preserves exact stdoutBytes when bytes is requested, including max-buffer samples', async () => {
    const gbkBytes = Buffer.from([0xc4, 0xe3, 0xba, 0xc3, 0x0a])
    const truncatedBytes = Buffer.from([0x80, 0x81, 0x82, 0x83])
    const outcomes = [
      makeOutput({ code: 0, stdout: gbkBytes }),
      makeOutput({ code: null, stdout: truncatedBytes, maxBufferExceeded: true }),
      makeOutput({ code: 0, stdout: gbkBytes }),
      makeOutput({ code: null, stdout: truncatedBytes, timedOut: true }),
    ]
    const fake = makeFakeKernel(async () => outcomes.shift()!)
    const runner = createExec(() => ({}), { platform: 'linux', kernel: fake.kernel })

    const rawOk = await runner.exec('git', ['cat-file', 'blob', 'HEAD:file.txt'], {
      timeoutMs: GIT_TIMEOUT_MS,
      bytes: true,
    })
    expect(rawOk.code).toBe(0)
    expect(rawOk.stdoutBytes).toEqual(gbkBytes)

    const rawTruncated = await runner.exec('git', ['cat-file', 'blob', 'HEAD:big.txt'], {
      timeoutMs: GIT_TIMEOUT_MS,
      maxBuffer: 4,
      bytes: true,
    })
    expect(rawTruncated.failure).toBe('max-buffer')
    expect(rawTruncated.stdoutBytes).toEqual(truncatedBytes)

    const textOnly = await runner.exec('git', ['cat-file', 'blob', 'HEAD:file.txt'], {
      timeoutMs: GIT_TIMEOUT_MS,
    })
    expect(textOnly.stdoutBytes).toBeUndefined()

    const timedOut = await runner.exec('git', ['cat-file', 'blob', 'HEAD:slow.txt'], {
      timeoutMs: GIT_TIMEOUT_MS,
      bytes: true,
    })
    expect(timedOut.failure).toBe('timeout')
    expect(timedOut.stdoutBytes).toBeUndefined()
  })
})
