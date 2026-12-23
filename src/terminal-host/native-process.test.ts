// Unit tests for terminal-host native busy detection, foreground command, TTY mode, and Windows kill bridges.

import { describe, expect, it, vi } from 'vitest'
import { readCommandLine } from './command-title'
import {
  killUnixProcessGroup,
  MAX_OS_PID,
  MAX_UNIX_PID,
  type NativeTerminalProcessKernel,
  type NativeUnixBusyTerminalResult,
  type NativeUnixKillGroupResult,
} from './native-process'
import { readTtyModes } from './password'
import { detectUnixBusyTerminals, formatUnixBusyTerminals } from './unix-busy'
import {
  commandProcesses,
  findBusyWindowsShells,
  hasRunningChildProcess,
  isConsoleHelper,
  isRemoteClient,
  listWindowsProcesses,
  type WindowsProcess,
} from './windows-busy'
import { killWindowsProcessTree } from './windows-kill'

function stubKernel(
  overrides: Partial<NativeTerminalProcessKernel> = {},
): NativeTerminalProcessKernel {
  return {
    createUnixProcessGroupKill: vi.fn(() => ({
      run: vi.fn(async () => ({
        signalledTerm: false,
        signalledKill: false,
        exited: true,
        cancelled: false,
        pidReused: false,
        permissionDenied: false,
        usedPidFallback: false,
      })),
      cancel: vi.fn(),
      dispose: vi.fn(),
    })),
    analyzeProcessTree: vi.fn(() => []),
    findProcessDescendants: vi.fn(() => []),
    signalUnixTree: vi.fn(async () => []),
    stopUnixCommand: vi.fn(async () => ({ failed: false, failures: [] })),
    selectSignalTargets: vi.fn(() => []),
    selectSafeSubtreeSignalTargets: vi.fn(() => []),
    findCommandRoots: vi.fn(() => []),
    findUniqueDirectChild: vi.fn(() => null),
    findBusyWindowsShells: vi.fn(async () => []),
    listWindowsProcesses: vi.fn(async () => []),
    collectUnixBusyTerminals: vi.fn(async () => []),
    listProcessTreeRows: vi.fn(async () => []),
    killWindowsProcessTree: vi.fn(async () => ({
      terminated: 0,
      timedOut: false,
      failedPids: [],
    })),
    readForegroundCommandLine: vi.fn(async () => null),
    readTtyModes: vi.fn(async () => null),
    ...overrides,
  }
}

describe('terminal-host native process kernel bridges', () => {
  it('finds busy Windows shells via the native kernel, guards PID overflow, returns null on timeout, and propagates errors', async () => {
    const okKernel = stubKernel({ findBusyWindowsShells: vi.fn(async () => [200]) })
    expect(await findBusyWindowsShells([], 500, okKernel)).toEqual(new Set())
    expect(await findBusyWindowsShells([0, -5], 500, okKernel)).toEqual(new Set())
    expect(okKernel.findBusyWindowsShells).not.toHaveBeenCalled()

    await expect(findBusyWindowsShells([MAX_OS_PID + 1], 500, okKernel)).rejects.toThrow(RangeError)
    await expect(findBusyWindowsShells([1.5], 500, okKernel)).rejects.toThrow(RangeError)
    expect(okKernel.findBusyWindowsShells).not.toHaveBeenCalled()

    const busy = await findBusyWindowsShells([100, 200, 200], 500, okKernel)
    expect(okKernel.findBusyWindowsShells).toHaveBeenCalledWith([100, 200])
    expect(busy).toEqual(new Set([200]))

    const slowKernel = stubKernel({
      findBusyWindowsShells: vi.fn(() => new Promise<number[]>(() => undefined)),
    })
    expect(await findBusyWindowsShells([100], 20, slowKernel)).toBeNull()

    const brokenKernel = stubKernel({
      findBusyWindowsShells: vi.fn(async () => {
        throw new Error('ToolHelp snapshot failed')
      }),
    })
    await expect(findBusyWindowsShells([100], 500, brokenKernel)).rejects.toThrow(
      'ToolHelp snapshot failed',
    )
  })

  it('lists Windows processes via the native kernel, classifies helpers/remote clients, and filters background PIDs', async () => {
    const sample: WindowsProcess[] = [
      { pid: 1000, parentPid: 500, name: 'pwsh.exe' },
      { pid: 1001, parentPid: 1000, name: 'C:\\Windows\\System32\\conhost.exe' },
      { pid: 1002, parentPid: 1001, name: 'conpty_console_list_agent.exe' },
      { pid: 1003, parentPid: 1001, name: 'server.exe' },
      { pid: 1004, parentPid: 1003, name: 'worker.exe' },
      { pid: 1005, parentPid: 1000, name: 'ssh.exe' },
      // Cycle among helpers must terminate safely.
      { pid: 1006, parentPid: 1007, name: 'OpenConsole.EXE' },
      { pid: 1007, parentPid: 1006, name: 'winpty-agent.exe' },
    ]
    const okKernel = stubKernel({ listWindowsProcesses: vi.fn(async () => sample) })
    expect(await listWindowsProcesses(500, okKernel)).toEqual(sample)

    const emptyKernel = stubKernel({ listWindowsProcesses: vi.fn(async () => []) })
    expect(await listWindowsProcesses(500, emptyKernel)).toBeNull()

    const slowKernel = stubKernel({
      listWindowsProcesses: vi.fn(() => new Promise<WindowsProcess[]>(() => undefined)),
    })
    expect(await listWindowsProcesses(20, slowKernel)).toBeNull()

    const brokenKernel = stubKernel({
      listWindowsProcesses: vi.fn(async () => {
        throw new Error('ToolHelp snapshot failed')
      }),
    })
    await expect(listWindowsProcesses(500, brokenKernel)).rejects.toThrow(
      'ToolHelp snapshot failed',
    )

    expect(isConsoleHelper('conpty_console_list_agent.exe')).toBe(true)
    expect(isConsoleHelper('C:\\Tools\\OpenConsole.EXE')).toBe(true)
    expect(isConsoleHelper('node.exe')).toBe(false)

    expect(isRemoteClient('C:\\Windows\\System32\\OpenSSH\\ssh.exe')).toBe(true)
    expect(isRemoteClient('wsl.exe')).toBe(true)
    expect(isRemoteClient('kubectl.exe')).toBe(true)
    expect(isRemoteClient('node.exe')).toBe(false)

    // Excludes console helpers, traverses through them and through background processes.
    expect(commandProcesses(1000, sample).map((p) => p.pid)).toEqual([1005, 1003, 1004])
    expect(commandProcesses(1000, sample, new Set([1003, 1005])).map((p) => p.pid)).toEqual([1004])
    expect(hasRunningChildProcess(1000, sample, new Set([1003, 1004, 1005]))).toBe(false)
    expect(hasRunningChildProcess(1000, sample, new Set([1003, 1005]))).toBe(true)
  })

  it('evaluates Unix busy terminals via the native kernel, formats titles in JS, guards PID overflow, and handles timeout/fallback', async () => {
    const live = [
      { id: 't1', projectPath: '/work/a', title: 'zsh', busy: true, shellPid: 400 },
      { id: 't2', projectPath: '/work/b', title: 'bash', busy: false, shellPid: 500 },
    ]
    const nativeResults: NativeUnixBusyTerminalResult[] = [
      { shellPid: 400, reportForeground: false, backgroundRoots: [] },
      {
        shellPid: 500,
        reportForeground: false,
        backgroundRoots: [
          {
            pid: 700,
            comm: 'node',
            argv: ['/opt/homebrew/bin/node', '/usr/local/bin/pnpm', 'dev'],
          },
        ],
      },
    ]
    const kernel = stubKernel({
      collectUnixBusyTerminals: vi.fn(async () => nativeResults),
    })

    expect(await detectUnixBusyTerminals('win32', live, [900], 500, kernel)).toBeNull()
    expect(await detectUnixBusyTerminals('linux', [], [900], 500, kernel)).toEqual([])
    expect(kernel.collectUnixBusyTerminals).not.toHaveBeenCalled()

    await expect(
      detectUnixBusyTerminals(
        'linux',
        [{ id: 'bad', projectPath: '/work', title: 'sh', busy: false, shellPid: MAX_OS_PID + 1 }],
        undefined,
        500,
        kernel,
      ),
    ).rejects.toThrow(RangeError)
    await expect(
      detectUnixBusyTerminals('darwin', live, [MAX_OS_PID + 1], 500, kernel),
    ).rejects.toThrow(RangeError)
    expect(kernel.collectUnixBusyTerminals).not.toHaveBeenCalled()

    const summaries = await detectUnixBusyTerminals('linux', live, [0, -1, 900], 500, kernel)
    expect(kernel.collectUnixBusyTerminals).toHaveBeenCalledWith(
      [
        { shellPid: 400, busy: true },
        { shellPid: 500, busy: false },
      ],
      [900],
    )
    expect(formatUnixBusyTerminals(live, summaries)).toEqual([
      {
        id: 't2:bg:700',
        projectPath: '/work/b',
        title: 'pnpm dev',
        pid: 700,
        background: true,
      },
    ])

    // Null summaries fall back to foreground busy state only, skipping dead terminals.
    expect(formatUnixBusyTerminals(live, null, new Set(['t1', 't2']))).toEqual([
      { id: 't1', projectPath: '/work/a', title: 'zsh' },
    ])
    expect(formatUnixBusyTerminals(live, summaries, new Set(['t1']))).toEqual([])

    const slowKernel = stubKernel({
      collectUnixBusyTerminals: vi.fn(
        () => new Promise<NativeUnixBusyTerminalResult[]>(() => undefined),
      ),
    })
    expect(await detectUnixBusyTerminals('darwin', live, undefined, 20, slowKernel)).toBeNull()

    const brokenKernel = stubKernel({
      collectUnixBusyTerminals: vi.fn(async () => {
        throw new Error('Failed to read /proc')
      }),
    })
    await expect(
      detectUnixBusyTerminals('linux', live, undefined, 500, brokenKernel),
    ).rejects.toThrow('Failed to read /proc')
  })

  it('kills Windows process trees through the native kernel, rejects >0xffff_ffff PIDs, and surfaces failures', async () => {
    const okKernel = stubKernel({
      killWindowsProcessTree: vi.fn(async () => ({
        terminated: 2,
        timedOut: false,
        failedPids: [],
      })),
    })
    await killWindowsProcessTree(0, 1000, okKernel)
    await killWindowsProcessTree(-5, 1000, okKernel)
    expect(okKernel.killWindowsProcessTree).not.toHaveBeenCalled()

    await expect(killWindowsProcessTree(MAX_OS_PID + 1, 1000, okKernel)).rejects.toThrow(RangeError)
    await expect(killWindowsProcessTree(1.5, 1000, okKernel)).rejects.toThrow(RangeError)
    expect(okKernel.killWindowsProcessTree).not.toHaveBeenCalled()

    await killWindowsProcessTree(1234, 2500, okKernel)
    expect(okKernel.killWindowsProcessTree).toHaveBeenCalledWith([1234], 2500, undefined)

    const timeoutKernel = stubKernel({
      killWindowsProcessTree: vi.fn(async () => ({
        terminated: 1,
        timedOut: true,
        failedPids: [],
      })),
    })
    await expect(killWindowsProcessTree(1234, 500, timeoutKernel)).rejects.toThrow(
      /Timed out terminating Windows process tree/,
    )

    const failedKernel = stubKernel({
      killWindowsProcessTree: vi.fn(async () => ({
        terminated: 0,
        timedOut: false,
        failedPids: [1234],
      })),
    })
    await expect(killWindowsProcessTree(1234, 500, failedKernel)).rejects.toThrow(/1234/)
  })

  it('reads foreground command lines and TTY modes via the native kernel only on supported platforms', async () => {
    const kernel = stubKernel({
      readForegroundCommandLine: vi.fn(async () => ['python3', '-m', 'http.server']),
      readTtyModes: vi.fn(async () => ({ echo: false, icanon: true })),
    })

    expect(await readCommandLine('win32', 123, '/dev/pts/1', kernel)).toBeNull()
    expect(await readCommandLine('linux', 0, '/dev/pts/1', kernel)).toBeNull()
    expect(await readCommandLine('linux', MAX_OS_PID + 1, '/dev/pts/1', kernel)).toBeNull()
    expect(await readCommandLine('darwin', 456, '/dev/ttys003', kernel)).toEqual([
      'python3',
      '-m',
      'http.server',
    ])
    expect(kernel.readForegroundCommandLine).toHaveBeenCalledTimes(1)
    expect(kernel.readForegroundCommandLine).toHaveBeenCalledWith(456)

    expect(await readTtyModes('win32', '/dev/pts/1', kernel)).toBeNull()
    expect(await readTtyModes('linux', '/tmp/not-a-tty', kernel)).toBeNull()
    expect(await readTtyModes('linux', '/dev/pts/1', kernel)).toEqual({
      echo: false,
      icanon: true,
    })
    expect(kernel.readTtyModes).toHaveBeenCalledTimes(1)
    expect(kernel.readTtyModes).toHaveBeenCalledWith('/dev/pts/1')
  })

  it('cleans up Unix process groups through the native handle, validates PIDs, wires AbortSignal cancellation, and disposes', async () => {
    let resolveRun!: (result: NativeUnixKillGroupResult) => void
    const cancel = vi.fn()
    const dispose = vi.fn()
    const run = vi.fn(
      () =>
        new Promise<NativeUnixKillGroupResult>((resolve) => {
          resolveRun = resolve
        }),
    )
    const kernel = stubKernel({
      createUnixProcessGroupKill: vi.fn(() => ({ run, cancel, dispose })),
    })

    // Non-positive PIDs are no-ops without invoking native code.
    expect(await killUnixProcessGroup(0, { kernel })).toMatchObject({
      signalledTerm: false,
      signalledKill: false,
      cancelled: false,
    })
    expect(await killUnixProcessGroup(-42, { kernel })).toMatchObject({
      signalledTerm: false,
      signalledKill: false,
    })
    expect(kernel.createUnixProcessGroupKill).not.toHaveBeenCalled()

    // Oversized or non-integer PIDs throw RangeError before crossing N-API.
    await expect(killUnixProcessGroup(MAX_UNIX_PID + 1, { kernel })).rejects.toThrow(RangeError)
    await expect(killUnixProcessGroup(12.5, { kernel })).rejects.toThrow(RangeError)
    expect(kernel.createUnixProcessGroupKill).not.toHaveBeenCalled()

    // Pre-aborted signal returns cancelled without creating a handle.
    const preAborted = new AbortController()
    preAborted.abort()
    expect(
      await killUnixProcessGroup(1234, { graceMs: 3_000, signal: preAborted.signal, kernel }),
    ).toMatchObject({ cancelled: true })
    expect(kernel.createUnixProcessGroupKill).not.toHaveBeenCalled()

    // In-flight abort calls cancel() and always disposes the native handle.
    const ac = new AbortController()
    const pending = killUnixProcessGroup(4321, {
      graceMs: 3_000,
      expectedStartedAtMs: 1_700_000_000_000,
      fallbackToPid: true,
      signal: ac.signal,
      kernel,
    })
    expect(run).toHaveBeenCalledWith({
      pid: 4321,
      graceMs: 3_000,
      expectedStartedAtMs: 1_700_000_000_000,
      fallbackToPid: true,
    })
    ac.abort()
    expect(cancel).toHaveBeenCalledTimes(1)
    resolveRun({
      signalledTerm: true,
      signalledKill: false,
      exited: false,
      cancelled: true,
      pidReused: false,
      permissionDenied: false,
      usedPidFallback: false,
    })
    expect(await pending).toMatchObject({ signalledTerm: true, cancelled: true })
    expect(dispose).toHaveBeenCalledTimes(1)
  })
})
