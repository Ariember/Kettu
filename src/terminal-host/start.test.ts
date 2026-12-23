// Regression tests for terminal-host shutdown ordering, Windows async process-tree teardown,
// reentrancy protection, timeout fallback, and non-Windows parity (#7049).

import { describe, expect, it, vi } from 'vitest'
import type { MainToTerminalHost, TerminalHostToMain } from '@shared/host-control'
import type { Platform } from '@shared/platform'
import type { ControlChannel, PortChannel } from '@shared/port-channel'
import type { FromPort } from '@shared/port-rpc'
import type { TerminalEvent } from '@shared/terminal-host'
import { ProjectRegistry } from './projects'
import { startTerminalHost } from './start'
import {
  type PtyProcess,
  type PtySpawn,
  TerminalManager,
  WINDOWS_DISPOSE_TIMEOUT_MS,
} from './terminals'

class FakePty implements PtyProcess {
  readonly pid: number
  process: string
  killCalls = 0
  private readonly onKill?: (pid: number) => void

  constructor(pid: number, processName: string, onKill?: (pid: number) => void) {
    this.pid = pid
    this.process = processName
    this.onKill = onKill
  }

  onData() {
    return { dispose: () => undefined }
  }
  onExit() {
    return { dispose: () => undefined }
  }
  write(): void {}
  resize(): void {}
  pause(): void {}
  resume(): void {}
  kill(): void {
    this.killCalls += 1
    this.onKill?.(this.pid)
  }
}

function createFakeControl(onSend?: (message: TerminalHostToMain) => void) {
  const sent: TerminalHostToMain[] = []
  let listener: ((message: MainToTerminalHost) => void) | null = null
  const channel: ControlChannel<MainToTerminalHost, TerminalHostToMain> = {
    send: (message) => {
      sent.push(message)
      onSend?.(message)
    },
    onMessage: (fn) => {
      listener = fn
    },
  }
  return {
    channel,
    sent,
    deliver: (message: MainToTerminalHost) => listener?.(message),
  }
}

function createFakePort(onCloseCallback?: () => void) {
  const received: FromPort<TerminalEvent>[] = []
  let messageListener: ((data: unknown) => void) | null = null
  let closeListener: (() => void) | null = null
  let closed = false

  const port: PortChannel<FromPort<TerminalEvent>> = {
    send: (message) => received.push(message),
    onMessage: (fn) => {
      messageListener = fn
    },
    onClose: (fn) => {
      closeListener = fn
    },
    close: () => {
      if (closed) return
      closed = true
      onCloseCallback?.()
      closeListener?.()
    },
  }

  return {
    port,
    received,
    isClosed: () => closed,
    request: async (id: number, method: string, params: unknown) => {
      messageListener?.({ type: 'request', id, method, params })
      await vi.waitFor(() => {
        expect(
          received.some(
            (msg) => (msg.type === 'response' || msg.type === 'error') && msg.id === id,
          ),
        ).toBe(true)
      })
      return received.find(
        (msg) => (msg.type === 'response' || msg.type === 'error') && msg.id === id,
      )
    },
  }
}

function initMessage(
  platform: Platform,
  projectPath: string,
): Extract<MainToTerminalHost, { type: 'terminal-host:init' }> {
  return {
    type: 'terminal-host:init',
    platform,
    appVersion: '0.1.85',
    locale: 'en',
    settings: { shellPath: null, fontSize: 13, allowDevices: false },
    projects: [projectPath],
    authCommands: [],
  }
}

describe('startTerminalHost shutdown (#7049)', () => {
  it('closes ports, awaits Windows killWindowsTree before pty.kill, then emits stopped and exits', async () => {
    const timeline: string[] = []
    const ptys: FakePty[] = []
    let nextPid = 5100
    let resolveTreeKill: (() => void) | null = null
    const exitCodes: number[] = []

    const control = createFakeControl((msg) => {
      if (msg.type === 'terminal-host:stopped') timeline.push('host:stopped')
    })
    const killWindowsTree = vi.fn((pid: number) => {
      timeline.push(`tree-start:${pid}`)
      return new Promise<void>((resolve) => {
        resolveTreeKill = () => {
          timeline.push(`tree-end:${pid}`)
          resolve()
        }
      })
    })

    const host = startTerminalHost(control.channel, {
      env: { SystemRoot: 'C:\\Windows' },
      findOnPath: async (program) =>
        program === 'pwsh.exe' ? 'C:\\Program Files\\PowerShell\\7\\pwsh.exe' : null,
      canonicalizeProject: async (p) => p,
      killWindowsTree,
      loadPty: async () => () => {
        const pty = new FakePty(nextPid++, 'pwsh.exe', (pid) => timeline.push(`pty-kill:${pid}`))
        ptys.push(pty)
        return pty
      },
      exit: (code) => {
        timeline.push(`exit:${code}`)
        exitCodes.push(code)
      },
    })

    control.deliver(initMessage('win32', 'C:\\work\\app'))
    expect(control.sent).toContainEqual({ type: 'terminal-host:ready' })

    const client = createFakePort(() => timeline.push('port:close'))
    host.connect(client.port, 1)
    const created = await client.request(1, 'terminals.create', {
      projectPath: 'C:\\work\\app',
      cols: 80,
      rows: 24,
    })
    expect(created?.type).toBe('response')
    expect(ptys).toHaveLength(1)

    // Trigger shutdown: ports must close immediately, killWindowsTree starts, but pty.kill,
    // terminal-host:stopped, and process exit must all wait for taskkill completion.
    control.deliver({ type: 'terminal-host:shutdown' })
    expect(client.isClosed()).toBe(true)
    expect(killWindowsTree).toHaveBeenCalledTimes(1)
    expect(killWindowsTree).toHaveBeenCalledWith(5100)
    expect(ptys[0]!.killCalls).toBe(0)
    expect(control.sent.some((m) => m.type === 'terminal-host:stopped')).toBe(false)
    expect(exitCodes).toEqual([])

    // Any late port connecting while async shutdown is in progress is immediately closed.
    const latePort = createFakePort()
    host.connect(latePort.port, 2)
    expect(latePort.isClosed()).toBe(true)

    // Complete killWindowsTree and verify exact teardown order.
    resolveTreeKill!()
    await vi.waitFor(() => expect(exitCodes).toEqual([0]))

    expect(ptys[0]!.killCalls).toBe(1)
    expect(timeline).toEqual([
      'port:close',
      'tree-start:5100',
      'tree-end:5100',
      'pty-kill:5100',
      'host:stopped',
      'exit:0',
    ])
  })

  it('guards against reentrant shutdown messages and emits terminal-host:stopped once', async () => {
    const ptys: FakePty[] = []
    let resolveTreeKill: (() => void) | null = null
    const exitCodes: number[] = []
    const control = createFakeControl()
    const killWindowsTree = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveTreeKill = resolve
        }),
    )

    const host = startTerminalHost(control.channel, {
      env: { SystemRoot: 'C:\\Windows' },
      findOnPath: async (program) =>
        program === 'pwsh.exe' ? 'C:\\Program Files\\PowerShell\\7\\pwsh.exe' : null,
      canonicalizeProject: async (p) => p,
      killWindowsTree,
      loadPty: async () => () => {
        const pty = new FakePty(5200, 'pwsh.exe')
        ptys.push(pty)
        return pty
      },
      exit: (code) => exitCodes.push(code),
    })

    control.deliver(initMessage('win32', 'C:\\work\\app'))
    const client = createFakePort()
    host.connect(client.port, 1)
    await client.request(1, 'terminals.create', {
      projectPath: 'C:\\work\\app',
      cols: 80,
      rows: 24,
    })

    // Deliver duplicate shutdown messages (e.g. IPC shutdown followed by IPC disconnect).
    control.deliver({ type: 'terminal-host:shutdown' })
    control.deliver({ type: 'terminal-host:shutdown' })
    control.deliver({ type: 'terminal-host:busy-request', requestId: 99 })

    expect(killWindowsTree).toHaveBeenCalledTimes(1)
    expect(control.sent.filter((m) => m.type === 'terminal-host:stopped')).toHaveLength(0)
    expect(control.sent.filter((m) => m.type === 'terminal-host:busy')).toHaveLength(0)

    resolveTreeKill!()
    await vi.waitFor(() => expect(exitCodes).toEqual([0]))

    expect(ptys[0]!.killCalls).toBe(1)
    expect(control.sent.filter((m) => m.type === 'terminal-host:stopped')).toHaveLength(1)
    expect(exitCodes).toEqual([0])
  })

  it('still calls pty.kill, emits stopped, and exits when Windows killWindowsTree hangs past the timeout', async () => {
    const ptys: FakePty[] = []
    const exitCodes: number[] = []
    const control = createFakeControl()
    const killWindowsTree = vi.fn(() => new Promise<void>(() => {}))

    const host = startTerminalHost(control.channel, {
      env: { SystemRoot: 'C:\\Windows' },
      findOnPath: async (program) =>
        program === 'pwsh.exe' ? 'C:\\Program Files\\PowerShell\\7\\pwsh.exe' : null,
      canonicalizeProject: async (p) => p,
      killWindowsTree,
      loadPty: async () => () => {
        const pty = new FakePty(5300, 'pwsh.exe')
        ptys.push(pty)
        return pty
      },
      exit: (code) => exitCodes.push(code),
    })

    control.deliver(initMessage('win32', 'C:\\work\\app'))
    const client = createFakePort()
    host.connect(client.port, 1)
    await client.request(1, 'terminals.create', {
      projectPath: 'C:\\work\\app',
      cols: 80,
      rows: 24,
    })

    vi.useFakeTimers()
    try {
      control.deliver({ type: 'terminal-host:shutdown' })
      await vi.advanceTimersByTimeAsync(WINDOWS_DISPOSE_TIMEOUT_MS - 1)
      expect(ptys[0]!.killCalls).toBe(0)
      expect(control.sent.some((m) => m.type === 'terminal-host:stopped')).toBe(false)
      expect(exitCodes).toEqual([])

      await vi.advanceTimersByTimeAsync(1)
      expect(ptys[0]!.killCalls).toBe(1)
      expect(control.sent.filter((m) => m.type === 'terminal-host:stopped')).toHaveLength(1)
      expect(exitCodes).toEqual([0])
    } finally {
      vi.useRealTimers()
    }
  })

  it('exits cleanly if shutdown arrives before init or if sending stopped throws', async () => {
    const exitCodes: number[] = []
    const control = createFakeControl((msg) => {
      if (msg.type === 'terminal-host:stopped') throw new Error('channel closed')
    })

    startTerminalHost(control.channel, {
      exit: (code) => exitCodes.push(code),
    })

    control.deliver({ type: 'terminal-host:shutdown' })
    control.deliver(initMessage('win32', 'C:\\work\\app'))

    await vi.waitFor(() => expect(exitCodes).toEqual([0]))
    expect(control.sent.some((m) => m.type === 'terminal-host:ready')).toBe(false)
  })

  it('keeps non-Windows shutdown synchronous for PTY teardown without invoking killWindowsTree', async () => {
    const ptys: FakePty[] = []
    const exitCodes: number[] = []
    const control = createFakeControl()
    const killWindowsTree = vi.fn(async () => {})

    const host = startTerminalHost(control.channel, {
      env: { SHELL: '/bin/bash' },
      findOnPath: async () => null,
      canonicalizeProject: async (p) => p,
      killWindowsTree,
      loadPty: async () => () => {
        const pty = new FakePty(5400, 'bash')
        ptys.push(pty)
        return pty
      },
      exit: (code) => exitCodes.push(code),
    })

    control.deliver(initMessage('linux', '/work/app'))
    const client = createFakePort()
    host.connect(client.port, 1)
    await client.request(1, 'terminals.create', {
      projectPath: '/work/app',
      cols: 80,
      rows: 24,
    })

    control.deliver({ type: 'terminal-host:shutdown' })
    expect(client.isClosed()).toBe(true)
    expect(killWindowsTree).not.toHaveBeenCalled()
    expect(ptys[0]!.killCalls).toBe(1)

    await vi.waitFor(() => expect(exitCodes).toEqual([0]))
    expect(control.sent.filter((m) => m.type === 'terminal-host:stopped')).toHaveLength(1)
  })

  it('notifies main with terminal-host:device-port-closed when a tracked device port closes or is rejected before init (#8317)', () => {
    const control = createFakeControl()
    const host = startTerminalHost(control.channel, { exit: () => {} })

    // Pre-init rejection still releases the tracked devicePortId immediately.
    const earlyPort = createFakePort()
    host.connect(earlyPort.port, -1, { id: 'dev-early', name: 'Early Phone' }, 41)
    expect(earlyPort.isClosed()).toBe(true)
    expect(control.sent).toContainEqual({
      type: 'terminal-host:device-port-closed',
      devicePortId: 41,
    })

    control.deliver(initMessage('darwin', '/work/app'))
    const devicePort = createFakePort()
    host.connect(devicePort.port, -1, { id: 'dev-1', name: 'Phone' }, 42)
    expect(control.sent.filter((m) => m.type === 'terminal-host:device-port-closed')).toHaveLength(
      1,
    )

    devicePort.port.close()
    expect(control.sent).toContainEqual({
      type: 'terminal-host:device-port-closed',
      devicePortId: 42,
    })

    // Window ports without devicePortId do not emit device-port-closed.
    const windowPort = createFakePort()
    host.connect(windowPort.port, 1)
    windowPort.port.close()
    expect(control.sent.filter((m) => m.type === 'terminal-host:device-port-closed')).toHaveLength(
      2,
    )
  })

  it('routes terminals.signIn through PortServer for registered auth commands only', async () => {
    const control = createFakeControl()
    const spawn: PtySpawn = vi.fn(async () => new FakePty(5500, 'bash'))
    const host = startTerminalHost(control.channel, {
      env: { SHELL: '/bin/bash' },
      findOnPath: async () => null,
      canonicalizeProject: async (p) => p,
      loadPty: async () => spawn,
      exit: () => undefined,
    })

    control.deliver({
      ...initMessage('linux', '/work/app'),
      projects: [],
      authCommands: ['codex login'],
    })
    const client = createFakePort()
    host.connect(client.port, 1)

    const rejected = await client.request(1, 'terminals.signIn', {
      command: 'echo nope',
      cols: 80,
      rows: 24,
    })
    expect(rejected).toMatchObject({ type: 'error', id: 1, error: { code: 'restricted' } })

    const ok = await client.request(2, 'terminals.signIn', {
      command: 'codex login',
      cols: 80,
      rows: 24,
    })
    expect(ok).toMatchObject({
      type: 'response',
      id: 2,
      result: { signIn: true, sessionId: null, owner: null },
    })
    expect(spawn).toHaveBeenCalledTimes(1)
  })
})

describe('native PTY loading and warm-up', () => {
  it('surfaces kernel load errors in warmUp and retries after failure', async () => {
    let calls = 0
    const spawn: PtySpawn = async () => new FakePty(6200, 'bash')
    const manager = new TerminalManager({
      platform: 'linux',
      appVersion: '0.1.85',
      env: {},
      projects: new ProjectRegistry('linux'),
      sink: {
        data: () => undefined,
        replay: () => undefined,
        info: () => undefined,
        removed: () => undefined,
      },
      loadPty: async () => {
        calls += 1
        if (calls === 1)
          throw new Error("version 'GLIBC_2.38' not found (required by kettu-host.node)")
        return spawn
      },
    })

    const error = await manager.warmUp()
    expect(error).toContain("version 'GLIBC_2.38' not found")
    expect(await manager.warmUp()).toBeNull()
    expect(calls).toBe(2)
  })

  it('reports early kernel load failures on init and fails terminals.create', async () => {
    const control = createFakeControl()
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    try {
      const host = startTerminalHost(control.channel, {
        env: { SHELL: '/bin/bash' },
        findOnPath: async () => null,
        canonicalizeProject: async (p) => p,
        loadPty: async () => {
          throw new Error('Cannot find module kettu-host.node')
        },
        exit: () => undefined,
      })

      control.deliver(initMessage('linux', '/work/app'))
      await vi.waitFor(() => {
        expect(errorSpy).toHaveBeenCalledWith(expect.stringContaining('kettu-host.node'))
      })

      const client = createFakePort()
      host.connect(client.port, 1)
      const response = await client.request(1, 'terminals.create', {
        projectPath: '/work/app',
        cols: 80,
        rows: 24,
      })
      expect(response).toMatchObject({
        type: 'error',
        id: 1,
        error: { code: 'internal', message: expect.stringContaining('kettu-host.node') },
      })
    } finally {
      errorSpy.mockRestore()
    }
  })

  it('creates terminals through an async native PtySpawn implementation', async () => {
    const control = createFakeControl()
    const logSpy = vi.spyOn(console, 'log').mockImplementation(() => undefined)
    const spawned = new FakePty(6300, 'bash')
    const spawn: PtySpawn = vi.fn(async () => spawned)
    try {
      const host = startTerminalHost(control.channel, {
        env: { SHELL: '/bin/bash' },
        findOnPath: async () => null,
        canonicalizeProject: async (p) => p,
        loadPty: async () => spawn,
        exit: () => undefined,
      })

      control.deliver(initMessage('linux', '/work/app'))
      await vi.waitFor(() => {
        expect(logSpy).toHaveBeenCalledWith('native pty loaded')
      })

      const client = createFakePort()
      host.connect(client.port, 1)
      const created = await client.request(1, 'terminals.create', {
        projectPath: '/work/app',
        cols: 80,
        rows: 24,
      })
      expect(created?.type).toBe('response')
      expect(spawn).toHaveBeenCalledTimes(1)
    } finally {
      logSpy.mockRestore()
    }
  })
})
