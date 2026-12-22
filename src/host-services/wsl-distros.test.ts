import { describe, expect, it, vi } from 'vitest'
import type { KnownHost } from '@shared/remote/hosts'
import type { NativeExecKernel, NativeExecRequest } from '../agent-host/native-exec'
import { execNativeWslProbe } from '../remote-host/native-wsl'
import {
  isInternalWslDistro,
  listWslDistros,
  parseWslVerboseOutput,
  type WslExecFn,
} from './wsl-distros'
import { decodeWslOutput, resolveWslExecutable } from '../remote-host/wsl-program'

function utf16le(text: string, bom = false): Buffer {
  const body = Buffer.from(text, 'utf16le')
  return bom ? Buffer.concat([Buffer.from([0xff, 0xfe]), body]) : body
}

describe('wsl-distros discovery', () => {
  it('decodes UTF-16LE with/without BOM and UTF-8 outputs cleanly', () => {
    const sample =
      '  NAME            STATE           VERSION\r\n* Ubuntu-24.04    Running         2\r\n'
    expect(decodeWslOutput(utf16le(sample, true))).toBe(sample.replace(/\r\n/g, '\n'))
    expect(decodeWslOutput(utf16le(sample, false))).toBe(sample.replace(/\r\n/g, '\n'))
    expect(decodeWslOutput(Buffer.from(sample, 'utf8'))).toBe(sample.replace(/\r\n/g, '\n'))
  })

  it('parses localized Chinese headers, names with spaces, WSL1/2, and filters internal distros', () => {
    const output = [
      '  名称                    状态           版本',
      '* Ubuntu 24.04 LTS        正在运行       2',
      '  kali-linux              已停止         2',
      '  Debian-Old              已停止         1',
      '  docker-desktop          正在运行       2',
      '  docker-desktop-data     已停止         2',
    ].join('\n')

    const parsed = parseWslVerboseOutput(output)
    expect(parsed).toEqual([
      { name: 'Ubuntu 24.04 LTS', state: 'running', version: 2, isDefault: true },
      { name: 'kali-linux', state: 'stopped', version: 2, isDefault: false },
      { name: 'Debian-Old', state: 'stopped', version: 1, isDefault: false },
    ])
    expect(isInternalWslDistro('Docker-Desktop-Data')).toBe(true)
  })

  it('reconciles unknown localized state words via --list --running --quiet', async () => {
    const exec: WslExecFn = async (args) => {
      if (args.includes('--verbose')) {
        return {
          code: 0,
          stdout: utf16le(
            '  NAAM        STATUS         VERSIE\r\n* Ubuntu      Actief         2\r\n  Kali        Gestopt        2\r\n',
          ),
          stderr: Buffer.alloc(0),
        }
      }
      return {
        code: 0,
        stdout: utf16le('Ubuntu\r\n'),
        stderr: Buffer.alloc(0),
      }
    }

    const result = await listWslDistros({ platform: 'win32', exec })
    expect(result).toEqual({
      state: 'ok',
      distros: [
        { name: 'Ubuntu', state: 'running', version: 2, isDefault: true },
        { name: 'Kali', state: 'stopped', version: 2, isDefault: false },
      ],
    })
  })

  it('annotates already-added WSL hosts case-insensitively and ignores removed hosts', async () => {
    const exec: WslExecFn = async () => ({
      code: 0,
      stdout: Buffer.from(
        '  NAME            STATE           VERSION\n  kali-linux      Stopped         2\n* Ubuntu-24.04    Running         2\n',
        'utf8',
      ),
      stderr: Buffer.alloc(0),
    })

    const known: KnownHost[] = [
      {
        id: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        publicKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
        name: 'ubuntu',
        platform: 'linux',
        version: '0.1.70',
        addresses: [],
        deviceName: 'Win',
        addedAt: 1,
        lastOnlineAt: 1,
        removed: false,
        wsl: { distro: 'ubuntu-24.04', port: 41234, startup: 'on_launch' },
      },
      {
        id: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        publicKey: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=',
        name: 'kali',
        platform: 'linux',
        version: '0.1.70',
        addresses: [],
        deviceName: 'Win',
        addedAt: 1,
        lastOnlineAt: 1,
        removed: true,
        wsl: { distro: 'kali-linux', port: 41235, startup: 'on_demand' },
      },
    ]

    const result = await listWslDistros({ platform: 'win32', exec, known })
    expect(result).toEqual({
      state: 'ok',
      distros: [
        {
          name: 'Ubuntu-24.04',
          state: 'running',
          version: 2,
          isDefault: true,
          hostId: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        },
        {
          name: 'kali-linux',
          state: 'stopped',
          version: 2,
          isDefault: false,
        },
      ],
    })
  })

  it('handles non-Windows, missing wsl.exe, and empty distro messages cleanly', async () => {
    expect(await listWslDistros({ platform: 'darwin' })).toEqual({
      state: 'failed',
      reason: 'unsupported_platform',
    })

    const missingExec: WslExecFn = async () => ({
      code: null,
      stdout: Buffer.alloc(0),
      stderr: Buffer.alloc(0),
      missing: true,
    })
    expect(await listWslDistros({ platform: 'win32', exec: missingExec })).toEqual({
      state: 'failed',
      reason: 'wsl_missing',
    })

    const emptyExec: WslExecFn = async () => ({
      code: 1,
      stdout: utf16le('适用于 Linux 的 Windows 子系统没有已安装的分发。\r\n'),
      stderr: Buffer.alloc(0),
    })
    expect(await listWslDistros({ platform: 'win32', exec: emptyExec })).toEqual({
      state: 'ok',
      distros: [],
    })
  })

  it('always uses the system path, even when the project has its own wsl.exe', () => {
    expect(resolveWslExecutable({ SystemRoot: 'D:\\Windows' })).toBe(
      'D:\\Windows\\System32\\wsl.exe',
    )
    expect(resolveWslExecutable({ WINDIR: 'E:\\Win' })).toBe('E:\\Win\\System32\\wsl.exe')
    expect(resolveWslExecutable({ PATH: '.' })).toBe('C:\\Windows\\System32\\wsl.exe')
  })

  it('surfaces timeout, cancellation, and max-buffer failures observably', async () => {
    const timedOutExec: WslExecFn = async () => ({
      code: null,
      stdout: Buffer.alloc(0),
      stderr: Buffer.alloc(0),
      timedOut: true,
    })
    expect(await listWslDistros({ platform: 'win32', exec: timedOutExec })).toEqual({
      state: 'failed',
      reason: 'failed',
      detail: 'Timed out waiting for wsl.exe',
    })

    const overflowExec: WslExecFn = async () => ({
      code: 1,
      stdout: Buffer.alloc(0),
      stderr: Buffer.alloc(0),
      maxBufferExceeded: true,
    })
    expect(await listWslDistros({ platform: 'win32', exec: overflowExec })).toEqual({
      state: 'failed',
      reason: 'failed',
      detail: 'wsl.exe output exceeded limit',
    })

    const controller = new AbortController()
    controller.abort()
    expect(await listWslDistros({ platform: 'win32', signal: controller.signal })).toEqual({
      state: 'failed',
      reason: 'failed',
      detail: 'WSL discovery cancelled',
    })
  })

  it('execNativeWslProbe reuses createExecCancel with WSL_UTF8=1 and propagates ENOENT, timeout, and cancel', async () => {
    const requests: NativeExecRequest[] = []
    const cancelSpy = vi.fn()
    const disposeSpy = vi.fn()
    const makeKernel = (
      result: Partial<Awaited<ReturnType<ReturnType<NativeExecKernel['createExecCancel']>['run']>>>,
    ): NativeExecKernel => ({
      createExecCancel: () => ({
        run: async (req) => {
          requests.push(req)
          return {
            code: 0,
            signal: null,
            stdout: Buffer.alloc(0),
            stderr: Buffer.alloc(0),
            maxBufferExceeded: false,
            timedOut: false,
            spawned: true,
            cancelled: false,
            cwdMissing: false,
            spawnErrorCode: null,
            spawnErrorMessage: null,
            ...result,
          }
        },
        cancel: cancelSpy,
        dispose: disposeSpy,
      }),
    })

    const missing = await execNativeWslProbe({
      program: 'C:\\Windows\\System32\\wsl.exe',
      args: ['--list', '--verbose'],
      timeoutMs: 5_000,
      env: { SystemRoot: 'C:\\Windows' },
      platform: 'win32',
      kernel: makeKernel({ spawned: false, spawnErrorCode: 'ENOENT' }),
    })
    expect(missing.missing).toBe(true)
    expect(requests[0]?.env?.WSL_UTF8).toBe('1')
    expect(disposeSpy).toHaveBeenCalledTimes(1)

    const timedOut = await execNativeWslProbe({
      program: 'C:\\Windows\\System32\\wsl.exe',
      args: ['--list', '--verbose'],
      timeoutMs: 500,
      env: { SystemRoot: 'C:\\Windows' },
      platform: 'win32',
      kernel: makeKernel({ code: null, timedOut: true }),
    })
    expect(timedOut.timedOut).toBe(true)
    expect(timedOut.code).toBeNull()

    const abort = new AbortController()
    const cancelKernel: NativeExecKernel = {
      createExecCancel: () => ({
        run: async () => {
          abort.abort()
          return {
            code: null,
            signal: null,
            stdout: Buffer.alloc(0),
            stderr: Buffer.alloc(0),
            maxBufferExceeded: false,
            timedOut: false,
            spawned: true,
            cancelled: true,
            cwdMissing: false,
            spawnErrorCode: null,
            spawnErrorMessage: null,
          }
        },
        cancel: cancelSpy,
        dispose: disposeSpy,
      }),
    }
    const cancelled = await execNativeWslProbe({
      program: 'C:\\Windows\\System32\\wsl.exe',
      args: ['--list', '--verbose'],
      timeoutMs: 5_000,
      signal: abort.signal,
      kernel: cancelKernel,
    })
    expect(cancelled.cancelled).toBe(true)
    expect(cancelSpy).toHaveBeenCalledTimes(1)
  })
})
