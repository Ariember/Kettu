import { expect, it, vi } from 'vitest'
import { DRIVERS } from '../drivers'
import '../host'

const { loaded, observe } = vi.hoisted(() => {
  const loaded = new Set<string>()
  return {
    loaded,
    observe: (name: string) => async (original: () => Promise<object>) => {
      loaded.add(name)
      return original()
    },
  }
})

vi.mock('../acp/connection', observe('acp'))
vi.mock('../claude/connection', observe('claude'))
vi.mock('../cline/connection', observe('cline'))
vi.mock('../codex/connection', observe('codex'))
vi.mock('../dsh/connection', observe('dsh'))
vi.mock('../opencode/connection', observe('opencode'))
vi.mock('../pi/connection', observe('pi'))
vi.mock('../zcode/connection', observe('zcode'))

it('loads only the chosen connection and advertises its capabilities before launch', async () => {
  await import('../zcode/options')
  expect(loaded.size).toBe(0)
  const expected = new Set<string>()
  for (const [protocol, entry] of Object.entries(DRIVERS)) {
    if (protocol === 'external') continue
    if (!('load' in entry)) throw new Error(`Eager driver: ${protocol}`)
    const driver = await entry.load()
    expected.add(protocol.split('-')[0]!)
    expect(loaded).toEqual(expected)
    expect(driver.kind).toBe(entry.kind)
    expect(driver.reads).toEqual(entry.reads)
    expect(driver.restoreConfig).toBe(entry.restoreConfig)
  }
})
