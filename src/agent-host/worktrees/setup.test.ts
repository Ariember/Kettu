import { describe, expect, it } from 'vitest'
import type { ProcessControl, ProcessRow } from '../process-tree'
import type {
  NativeWorktreeSetupKernel,
  NativeWorktreeSetupOutput,
  NativeWorktreeSetupRequest,
} from './native'
import { runSetup, SETUP_STOP_GRACE_MS, shellCommand } from './setup'

function makeControl(
  platform: 'darwin' | 'linux' | 'win32',
  options: {
    listResults?: ProcessRow[][]
    delayImpl?: (ms: number) => Promise<void>
  } = {},
): {
  control: ProcessControl
  listCalls: number[]
  killCalls: Array<{ target: number; signal: NodeJS.Signals | 0 }>
} {
  let listCount = 0
  const listCalls: number[] = []
  const killCalls: Array<{ target: number; signal: NodeJS.Signals | 0 }> = []
  return {
    listCalls,
    killCalls,
    control: {
      platform,
      list: async () => {
        const idx = listCount
        listCount += 1
        listCalls.push(listCount)
        if (!options.listResults || options.listResults.length === 0) return []
        return options.listResults[Math.min(idx, options.listResults.length - 1)]!
      },
      kill: (target, signal) => {
        killCalls.push({ target, signal })
      },
      taskkill: async () => undefined,
      delay: options.delayImpl ?? (async () => undefined),
    },
  }
}

describe('shellCommand', () => {
  it('builds verbatim cmd.exe command lines on Windows and login shell invocations on POSIX', () => {
    expect(shellCommand('pnpm install && echo "ok"', 'win32', { ComSpec: 'C:\\cmd.exe' })).toEqual({
      file: 'C:\\cmd.exe',
      args: ['/d', '/s', '/c', '"pnpm install && echo "ok""'],
      verbatim: true,
    })
    expect(shellCommand('pnpm install', 'win32', {})).toEqual({
      file: 'cmd.exe',
      args: ['/d', '/s', '/c', '"pnpm install"'],
      verbatim: true,
    })
    expect(shellCommand('pnpm install', 'darwin', { SHELL: '/bin/zsh' })).toEqual({
      file: '/bin/zsh',
      args: ['-l', '-c', 'pnpm install'],
      verbatim: false,
    })
    expect(shellCommand('pnpm install', 'linux', { SHELL: '/bin/tcsh' })).toEqual({
      file: '/bin/tcsh',
      args: ['-c', 'pnpm install'],
      verbatim: false,
    })
  })
})

describe('runSetup', () => {
  it('skips spawning when AbortSignal is already aborted', async () => {
    let spawnCount = 0
    const kernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async () => {
        spawnCount += 1
        throw new Error('should not spawn')
      },
    }
    const abort = new AbortController()
    abort.abort()
    const { control } = makeControl('linux')

    const result = await runSetup(
      'echo hi',
      {
        cwd: '/work/wt',
        projectPath: '/work/project',
        env: { SHELL: '/bin/sh' },
        timeoutMs: 5_000,
        signal: abort.signal,
      },
      { platform: 'linux', control, now: () => 1_000, kernel },
    )
    expect(result).toEqual({ exitCode: null, timedOut: false, tail: '' })
    expect(spawnCount).toBe(0)
  })

  it('forwards KETTU_* env vars, streams chunks via nextChunk, and reports exit status', async () => {
    let captured: NativeWorktreeSetupRequest | undefined
    const chunks = ['step 1\n', 'step 2\n']
    const kernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async (request) => {
        captured = request
        let idx = 0
        return {
          pid: 4242,
          nextChunk: async () => (idx < chunks.length ? chunks[idx++]! : null),
          wait: async () => ({
            exitCode: 0,
            timedOut: false,
            cancelled: false,
            tail: 'step 1\nstep 2\n',
          }),
          cancel: () => undefined,
        }
      },
    }
    const { control } = makeControl('darwin')
    const received: string[] = []

    const result = await runSetup(
      'npm ci',
      {
        cwd: '/work/wt',
        projectPath: '/work/project',
        env: { SHELL: '/bin/zsh', CUSTOM: '1' },
        branch: 'kettu/demo',
        repositories: ['/work/wt/a', '/work/wt/b'],
        timeoutMs: 12_345,
        onOutput: (chunk) => received.push(chunk),
      },
      { platform: 'darwin', control, now: () => 2_000, kernel },
    )

    expect(result).toEqual({ exitCode: 0, timedOut: false, tail: 'step 1\nstep 2\n' })
    expect(received).toEqual(['step 1\n', 'step 2\n'])
    expect(captured).toMatchObject({
      command: '/bin/zsh',
      args: ['-l', '-c', 'npm ci'],
      cwd: '/work/wt',
      windowsVerbatimArguments: false,
      timeoutMs: 12_595,
      stopGraceMs: SETUP_STOP_GRACE_MS,
      streamOutput: true,
    })
    expect(captured?.env).toMatchObject({
      CUSTOM: '1',
      KETTU_PROJECT_PATH: '/work/project',
      KETTU_WORKTREE_PATH: '/work/wt',
      KETTU_WORKTREE_ROOT: '/work/wt',
      KETTU_WORKTREE_BRANCH: 'kettu/demo',
      KETTU_WORKTREE_REPOSITORIES: '/work/wt/a\n/work/wt/b',
    })
  })

  it('cancels the native handle on AbortSignal and never rejects on spawn errors', async () => {
    let cancelled = 0
    let releaseWait!: (output: NativeWorktreeSetupOutput) => void
    const waitPromise = new Promise<NativeWorktreeSetupOutput>((resolve) => {
      releaseWait = resolve
    })
    const kernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async () => ({
        pid: 9001,
        nextChunk: async () => null,
        wait: () => waitPromise,
        cancel: () => {
          cancelled += 1
          releaseWait({ exitCode: null, timedOut: false, cancelled: true, tail: 'partial' })
        },
      }),
    }

    const abort = new AbortController()
    const { control, listCalls } = makeControl('linux')
    const running = runSetup(
      'sleep 60',
      {
        cwd: '/work/wt',
        projectPath: '/work/project',
        env: { SHELL: '/bin/sh' },
        timeoutMs: 60_000,
        signal: abort.signal,
      },
      { platform: 'linux', control, now: () => 3_000, kernel },
    )

    await Promise.resolve()
    abort.abort()
    const result = await running
    expect(cancelled).toBe(1)
    expect(listCalls).toHaveLength(1)
    expect(result).toEqual({ exitCode: null, timedOut: false, tail: 'partial' })

    // Spawn errors are reported in the result without rejecting.
    const failingKernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async () => {
        throw new Error('Failed to start setup command (ENOENT)')
      },
    }
    const failed = await runSetup(
      'missing',
      {
        cwd: '/work/wt',
        projectPath: '/work/project',
        env: {},
        timeoutMs: 5_000,
      },
      {
        platform: 'win32',
        control: makeControl('win32').control,
        now: () => 4_000,
        kernel: failingKernel,
      },
    )
    expect(failed).toEqual({
      exitCode: null,
      timedOut: false,
      tail: 'Failed to start setup command (ENOENT)',
    })
  })

  it('cancels the running command and waits for wait() when onOutput throws', async () => {
    const events: string[] = []
    let releaseWait!: (output: NativeWorktreeSetupOutput) => void
    const waitPromise = new Promise<NativeWorktreeSetupOutput>((resolve) => {
      releaseWait = resolve
    })
    let chunkSent = false
    const kernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async () => ({
        pid: 7777,
        nextChunk: async () => {
          if (!chunkSent) {
            chunkSent = true
            return 'first chunk\n'
          }
          return null
        },
        wait: () => waitPromise,
        cancel: () => {
          events.push('cancel')
        },
      }),
    }

    const { control } = makeControl('win32')
    let settled = false
    const running = runSetup(
      'echo boom',
      {
        cwd: 'C:\\wt',
        projectPath: 'C:\\proj',
        env: {},
        timeoutMs: 30_000,
        onOutput: () => {
          events.push('onOutput:throw')
          throw new Error('output listener exploded')
        },
      },
      { platform: 'win32', control, now: () => 5_000, kernel },
    ).then((res) => {
      settled = true
      return res
    })

    // Allow nextChunk + onOutput throw + cancel to run, while wait() is still pending.
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(events).toEqual(['onOutput:throw', 'cancel'])
    expect(settled).toBe(false)

    releaseWait({ exitCode: null, timedOut: false, cancelled: true, tail: '' })
    const result = await running
    expect(settled).toBe(true)
    expect(result).toEqual({
      exitCode: null,
      timedOut: false,
      tail: 'output listener exploded',
    })
  })

  it('sweeps POSIX process tree on native timeout and avoids SIGKILL on a recycled PID', async () => {
    let releaseDelay!: () => void
    const delayDone = new Promise<void>((resolve) => {
      releaseDelay = resolve
    })
    const { control, listCalls, killCalls } = makeControl('linux', {
      listResults: [
        // First list (during terminateTrees): root 5000 + escaped child 5001 in another group.
        [
          { pid: 5000, ppid: 1, pgid: 5000, startedAt: 10_000 },
          { pid: 5001, ppid: 5000, pgid: 5001, startedAt: 10_100 },
        ],
        // The kernel reports a new start time even when a PID is reused within one second.
        [{ pid: 5001, ppid: 1, pgid: 5001, startedAt: 10_200 }],
      ],
      delayImpl: () => delayDone,
    })

    let cancelled = 0
    const kernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async () => ({
        pid: 5000,
        nextChunk: async () => null,
        wait: async () => ({
          exitCode: null,
          timedOut: true,
          cancelled: false,
          tail: 'timed out',
        }),
        cancel: () => {
          cancelled += 1
        },
      }),
    }

    let settled = false
    const running = runSetup(
      'sleep 60',
      {
        cwd: '/work/wt',
        projectPath: '/work/project',
        env: { SHELL: '/bin/sh' },
        timeoutMs: 60_000,
      },
      { platform: 'linux', control, now: () => 10_000, kernel },
    ).finally(() => {
      settled = true
    })

    await expect.poll(() => cancelled).toBe(1)
    expect(settled).toBe(false)
    expect(cancelled).toBe(1)
    expect(listCalls).toHaveLength(1)
    // SIGTERM targeted the original root group (-5000) and escaped child group (-5001).
    expect(
      killCalls
        .filter((c) => c.signal === 'SIGTERM')
        .map((c) => c.target)
        .sort((a, b) => a - b),
    ).toEqual([-5001, -5000])

    // Complete grace delay: second ps sees recycled PID 5001, so NO SIGKILL is sent.
    releaseDelay()
    expect(await running).toEqual({ exitCode: null, timedOut: true, tail: 'timed out' })
    expect(listCalls).toHaveLength(2)
    expect(killCalls.filter((c) => c.signal === 'SIGKILL')).toEqual([])
  })

  it('SIGKILLs a verified surviving escaped POSIX child after grace expires', async () => {
    const { control, listCalls, killCalls } = makeControl('darwin', {
      listResults: [
        [
          { pid: 6000, ppid: 1, pgid: 6000, startedAt: 20_000 },
          { pid: 6001, ppid: 6000, pgid: 6001, startedAt: 20_050 },
        ],
        // Same PID 6001 with matching startedAt is still alive after grace.
        [{ pid: 6001, ppid: 1, pgid: 6001, startedAt: 20_050 }],
      ],
    })

    let releaseWait!: (output: NativeWorktreeSetupOutput) => void
    const waitPromise = new Promise<NativeWorktreeSetupOutput>((resolve) => {
      releaseWait = resolve
    })
    const kernel: NativeWorktreeSetupKernel = {
      spawnWorktreeSetup: async () => ({
        pid: 6000,
        nextChunk: async () => null,
        wait: () => waitPromise,
        cancel: () => {
          releaseWait({ exitCode: null, timedOut: true, cancelled: false, tail: 'hung' })
        },
      }),
    }

    const result = await runSetup(
      'sleep 60',
      {
        cwd: '/work/wt',
        projectPath: '/work/project',
        env: { SHELL: '/bin/zsh' },
        timeoutMs: 20,
      },
      { platform: 'darwin', control, now: () => 20_000, kernel },
    )

    expect(result).toEqual({ exitCode: null, timedOut: true, tail: 'hung' })
    expect(listCalls).toHaveLength(2)
    expect(killCalls.some((c) => c.signal === 'SIGKILL' && c.target === -6001)).toBe(true)
  })
})
