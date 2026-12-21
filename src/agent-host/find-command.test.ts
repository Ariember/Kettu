import { afterEach, expect, it, vi } from 'vitest'
import type { Platform } from '@shared/platform'
import {
  executableProbe,
  findCommand,
  findCommands,
  isExecutableFile,
  pathProbe,
  resolveCommandCandidates,
  windowsPathProbe,
} from './find-command'

const mockNativeTask = vi.hoisted(() =>
  vi.fn<(...args: unknown[]) => Promise<unknown>>(() =>
    Promise.reject(new Error('unexpected nativeTask call')),
  ),
)

vi.mock('./native-kernel', () => ({
  nativeTask: (...args: unknown[]) => mockNativeTask(...args),
}))

afterEach(() => {
  mockNativeTask.mockReset()
  mockNativeTask.mockImplementation(() => Promise.reject(new Error('unexpected nativeTask call')))
})

const env = { PATH: 'C:\\bin;D:\\Tools', PATHEXT: '.EXE;.CMD' }

it('shares directory reads across Windows agents while preserving PATH and PATHEXT order', async () => {
  const list = vi.fn(async () => ['CODEX.EXE', 'codex.cmd', 'agy.exe'])
  const check = vi.fn(async (file: string) => file !== 'C:\\bin\\codex.exe')
  const isExecutable = windowsPathProbe(env, list, check)
  const lookup = (name: string) => findCommand(name, { env, platform: 'win32', isExecutable })
  expect(await Promise.all([lookup('codex'), lookup('agy'), lookup('missing')])).toEqual([
    'C:\\bin\\codex.cmd',
    'C:\\bin\\agy.exe',
    null,
  ])
  expect(list.mock.calls).toEqual([['C:\\bin'], ['D:\\Tools']])
  expect(check).toHaveBeenCalledTimes(3)
})

it('checks files directly in restricted folders and does not cache a miss across scans', async () => {
  const list = vi.fn(async (dir: string) => {
    if (dir === 'C:\\bin') throw Object.assign(new Error(), { code: 'EACCES' })
    return ['agy.exe']
  })
  const check = vi.fn(async () => true)
  const probe = windowsPathProbe(env, list, check)
  expect(await probe('C:\\bin\\agy.exe')).toBe(true)
  expect(await probe('E:\\override\\custom.exe')).toBe(true)
  expect(await probe('D:\\Tools\\new.exe')).toBe(false)
  expect(check).toHaveBeenCalledTimes(2)
  list.mockResolvedValueOnce(['new.exe'])
  expect(await windowsPathProbe(env, list, check)('D:\\Tools\\new.exe')).toBe(true)
})

it('batches requested commands and candidates in one native call without leaking env secrets', async () => {
  const host = process.platform as Platform
  const binDir = host === 'win32' ? 'C:\\bin' : '/usr/local/bin'
  const extraScript = host === 'win32' ? 'C:\\zcode\\zcode.cjs' : '/opt/zcode/zcode.cjs'
  const codexHit = host === 'win32' ? 'C:\\bin\\codex.cmd' : '/usr/local/bin/codex'
  const agyHit = host === 'win32' ? 'C:\\bin\\agy.exe' : '/usr/local/bin/agy'
  const secretEnv = {
    PATH: binDir,
    ...(host === 'win32' ? { PATHEXT: '.EXE;.CMD' } : {}),
    ANTHROPIC_API_KEY: 'sk-ant-secret-must-not-cross',
    OPENAI_API_KEY: 'sk-openai-secret-must-not-cross',
  }

  mockNativeTask.mockImplementation(async (method: unknown, input: unknown) => {
    expect(method).toBe('detect.scan_batch')
    const serialized = JSON.stringify(input)
    expect(serialized).not.toContain('sk-ant-secret')
    expect(serialized).not.toContain('sk-openai-secret')
    expect(serialized).not.toContain('ANTHROPIC_API_KEY')
    return {
      commands: { codex: [codexHit], agy: [agyHit] },
      candidates: [extraScript],
      executables: [],
    }
  })

  const probe = pathProbe(secretEnv, host)

  const [codex, agyList, combined] = await Promise.all([
    findCommand('codex', { env: secretEnv, platform: host, isExecutable: probe }),
    (async () => {
      const out: string[] = []
      for await (const f of findCommands('agy', {
        env: secretEnv,
        platform: host,
        isExecutable: probe,
      })) {
        out.push(f)
      }
      return out
    })(),
    resolveCommandCandidates('codex', [extraScript], {
      env: secretEnv,
      platform: host,
      isExecutable: probe,
    }),
  ])

  expect(mockNativeTask).toHaveBeenCalledTimes(1)
  expect(codex).toBe(codexHit)
  expect(agyList).toEqual([agyHit])
  expect(combined).toEqual([codexHit, extraScript])
})

it('coalesces concurrent lookups on a shared pathProbe into one native batch', async () => {
  const host = process.platform as Platform
  const binDir = host === 'win32' ? 'C:\\bin' : '/usr/local/bin'
  const hitA = host === 'win32' ? 'C:\\bin\\a.exe' : '/usr/local/bin/a'
  const hostEnv = { PATH: binDir, ...(host === 'win32' ? { PATHEXT: '.EXE' } : {}) }

  mockNativeTask.mockImplementation(async () => ({
    commands: { a: [hitA], b: [] },
    candidates: [],
    executables: [true],
  }))

  const probe = pathProbe(hostEnv, host)
  const [a, b, override] = await Promise.all([
    findCommand('a', { env: hostEnv, platform: host, isExecutable: probe }),
    findCommand('b', { env: hostEnv, platform: host, isExecutable: probe }),
    probe(hitA),
  ])
  expect(override).toBe(true)
  expect(await probe(hitA)).toBe(true)
  expect(mockNativeTask.mock.calls[0]?.[1]).toMatchObject({
    commands: ['a', 'b'],
    executables: [hitA],
  })

  expect(mockNativeTask).toHaveBeenCalledTimes(1)
  expect(a).toBe(hitA)
  expect(b).toBeNull()
})

it('checks individual program paths through the host kernel', async () => {
  const platform = process.platform as Platform
  mockNativeTask.mockResolvedValueOnce({ results: [true] })
  expect(await isExecutableFile(process.execPath, platform)).toBe(true)
  expect(mockNativeTask).toHaveBeenCalledWith('detect.check_executables', {
    platform,
    paths: [process.execPath],
  })
  mockNativeTask.mockRejectedValueOnce(new Error('kernel fault'))
  await expect(isExecutableFile(process.execPath, platform)).rejects.toThrow('kernel fault')
})

it('propagates native kernel errors instead of faking missing executables', async () => {
  const host = process.platform as Platform
  const binDir = host === 'win32' ? 'C:\\bin' : '/usr/local/bin'
  const hostEnv = { PATH: binDir, ...(host === 'win32' ? { PATHEXT: '.EXE' } : {}) }

  mockNativeTask.mockImplementationOnce(() => Promise.reject(new Error('kernel fault')))
  await expect(
    findCommand('codex', { env: hostEnv, platform: host, isExecutable: executableProbe(host) }),
  ).rejects.toThrow('kernel fault')

  mockNativeTask.mockImplementationOnce(() => {
    throw new Error('sync kernel fault')
  })
  const probe = pathProbe(hostEnv, host)
  await expect(
    findCommand('codex', { env: hostEnv, platform: host, isExecutable: probe }),
  ).rejects.toThrow('sync kernel fault')
})

it('never calls native kernel for simulated platforms or injected isExecutable', async () => {
  const simulated: Platform = process.platform === 'win32' ? 'darwin' : 'win32'
  const simEnv =
    simulated === 'win32' ? { PATH: 'C:\\bin', PATHEXT: '.EXE' } : { PATH: '/usr/local/bin' }

  mockNativeTask.mockImplementation(() => {
    throw new Error('must not call native kernel')
  })

  expect(
    await findCommand('codex', {
      env: simEnv,
      platform: simulated,
      isExecutable: executableProbe(simulated),
    }),
  ).toBeNull()

  const host = process.platform as Platform
  const hostDir = host === 'win32' ? 'C:\\bin' : '/usr/local/bin'
  const injectedHit = host === 'win32' ? 'C:\\bin\\codex.exe' : '/usr/local/bin/codex'
  expect(
    await findCommand('codex', {
      env: { PATH: hostDir, ...(host === 'win32' ? { PATHEXT: '.EXE' } : {}) },
      platform: host,
      isExecutable: async (file) => file === injectedHit,
    }),
  ).toBe(injectedHit)
  expect(mockNativeTask).not.toHaveBeenCalled()
})
