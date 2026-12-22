// Unit tests for terminal-host native busy detection, foreground command, TTY mode, and Windows kill bridges.

import { describe, expect, it, vi } from 'vitest'
import { readCommandLine } from './command-title'
import {
  MAX_OS_PID,
  type NativeTerminalProcessKernel,
  type NativeUnixBusyTerminalResult,
} from './native-process'
import { readTtyModes } from './password'
import { detectUnixBusyTerminals, formatUnixBusyTerminals } from './unix-busy'
import { findBusyWindowsShells } from './windows-busy'
import { killWindowsProcessTree } from './windows-kill'

function stubKernel(
  overrides: Partial<NativeTerminalProcessKernel> = {},
): NativeTerminalProcessKernel {
  return {
    findBusyWindowsShells: vi.fn(async () => []),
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
})
