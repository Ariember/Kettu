import { expect, it, vi } from 'vitest'
import { findCommand, windowsPathProbe } from './find-command'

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
