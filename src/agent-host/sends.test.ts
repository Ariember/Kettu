import { mkdtemp, readFile, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Sends, SENDS_KEPT_MAX, SENDS_KEPT_MS, sendsFile } from './sends'

const dirs: string[] = []

afterEach(async () => {
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })))
})

async function folder(): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'kettu-sends-'))
  dirs.push(dir)
  return dir
}

describe('Sends', () => {
  it('runs a send once and answers its repeats alike, while it runs and after', async () => {
    const sends = new Sends(null)
    let finish!: (answer: string) => void
    const send = vi.fn(() => new Promise<string>((resolve) => (finish = resolve)))
    const first = sends.once('s1', 'r1', send)
    const second = sends.once('s1', 'r1', send)
    const asked = sends.ran('s1', 'r1')
    finish('item')
    expect(await Promise.all([first, second, asked])).toEqual(['item', 'item', true])
    expect(await sends.once('s1', 'r1', send)).toBe('item')
    expect(send).toHaveBeenCalledTimes(1)
  })

  it('runs a send again after it failed, and those of another id, place or none', async () => {
    const sends = new Sends(null)
    const send = vi.fn(async () => null)
    await expect(
      sends.once('s1', 'r1', async () => {
        throw new Error('busy')
      }),
    ).rejects.toThrow('busy')
    expect(await sends.ran('s1', 'r1')).toBe(false)
    await sends.once('s1', 'r1', send)
    await sends.once('s1', 'r2', send)
    await sends.once('s2', 'r1', send)
    await sends.once('s1', undefined, send)
    await sends.once('s1', undefined, send)
    expect(send).toHaveBeenCalledTimes(5)
  })

  it('knows a send after the host restarted', async () => {
    const dir = await folder()
    const before = new Sends(sendsFile(dir, () => {}))
    await before.load()
    await before.once('s1', 'r1', async () => 'item')
    await before.flush()

    const after = new Sends(sendsFile(dir, () => {}))
    await after.load()
    const send = vi.fn(async () => 'other')
    expect(await after.ran('s1', 'r1')).toBe(true)
    expect(await after.once('s1', 'r1', send)).toBe('item')
    expect(send).not.toHaveBeenCalled()
  })

  it('answers a repeat as the first, over a restart, and runs it again once that is gone', async () => {
    const dir = await folder()
    const before = new Sends(sendsFile(dir, () => {}))
    await before.load()
    const send = vi.fn(async () => ({ outcome: 'queued', itemId: 'i1' }))
    await before.onceSame('s1', 'r1', send)
    const make = vi.fn(async () => ({ id: 'made' }))
    const start = (sends: Sends, there: boolean) =>
      sends.onceFor(
        'tasks.start',
        'r1',
        make,
        (id) => ({ id: id! }),
        ({ id }) => id,
        () => there,
      )
    await start(before, true)
    await before.flush()

    const after = new Sends(sendsFile(dir, () => {}))
    await after.load()
    expect(await after.onceSame('s1', 'r1', send)).toEqual({ outcome: 'queued', itemId: 'i1' })
    expect(send).toHaveBeenCalledTimes(1)
    expect(await start(after, true)).toEqual({ id: 'made' })
    expect(make).toHaveBeenCalledTimes(1)
    await start(after, false)
    expect(make).toHaveBeenCalledTimes(2)
  })

  it('forgets old sends, the oldest past its limit and those to what is gone', async () => {
    let now = 1_000
    const sends = new Sends(null, () => now)
    await sends.once('s1', 'old', async () => null)
    now += SENDS_KEPT_MS + 1
    expect(await sends.ran('s1', 'old')).toBe(false)
    for (let i = 0; i <= SENDS_KEPT_MAX; i++) await sends.once('s1', `r${i}`, async () => null)
    expect(await sends.ran('s1', 'r0')).toBe(false)
    expect(await sends.ran('s1', 'r1')).toBe(true)
    sends.forget('s1')
    expect(await sends.ran('s1', 'r1')).toBe(false)
  })

  it('answers pending within waitMs when an in-flight send is still running instead of hanging checkSend (#11278)', async () => {
    const sends = new Sends(null)
    let finish!: (answer: string) => void
    const running = sends.once('s1', 'stuck-1', () => new Promise<string>((r) => (finish = r)))
    // Must settle quickly with pending: true while the original send is wedged.
    expect(await sends.check('s1', 'stuck-1', 20)).toEqual({ sent: false, pending: true })
    expect(await sends.check('s1', 'unknown-1', 20)).toEqual({ sent: false })
    finish('item-1')
    await running
    expect(await sends.check('s1', 'stuck-1', 20)).toEqual({ sent: true })
  })

  it('distinguishes null and empty-string answers from missing across restarts', async () => {
    const dir = await folder()
    let now = 5_000
    const before = new Sends(
      sendsFile(dir, () => {}),
      () => now,
    )
    await before.load()
    const sendNull = vi.fn(async () => null)
    const sendEmpty = vi.fn(async () => '')
    expect(await before.once('s1', 'n1', sendNull)).toBeNull()
    now += 10
    expect(await before.once('s1', 'e1', sendEmpty)).toBe('')
    expect(await before.once('s1', 'n1', sendNull)).toBeNull()
    expect(await before.once('s1', 'e1', sendEmpty)).toBe('')
    expect(sendNull).toHaveBeenCalledTimes(1)
    expect(sendEmpty).toHaveBeenCalledTimes(1)
    await before.flush()

    const raw = await readFile(path.join(dir, 'state', 'sends.json'), 'utf8')
    expect(raw).toBe(
      '{"version":1,"sends":[{"scope":"s1","id":"n1","answer":null,"at":5000},{"scope":"s1","id":"e1","answer":"","at":5010}]}\n',
    )

    const after = new Sends(
      sendsFile(dir, () => {}),
      () => now,
    )
    await after.load()
    // Repeated load is idempotent.
    await after.load()
    expect(await after.once('s1', 'n1', sendNull)).toBeNull()
    expect(await after.once('s1', 'e1', sendEmpty)).toBe('')
    expect(await after.ran('s1', 'missing')).toBe(false)
    expect(sendNull).toHaveBeenCalledTimes(1)
    expect(sendEmpty).toHaveBeenCalledTimes(1)
  })

  it('does not alias scope and id pairs containing NUL characters', async () => {
    const sends = new Sends(null)
    const first = vi.fn(async () => 'first')
    const second = vi.fn(async () => 'second')
    expect(await sends.once('a\0b', 'c', first)).toBe('first')
    expect(await sends.ran('a', 'b\0c')).toBe(false)
    expect(await sends.once('a', 'b\0c', second)).toBe('second')
    expect(await sends.once('a\0b', 'c', second)).toBe('first')
    expect(await sends.once('a', 'b\0c', first)).toBe('second')
    expect(first).toHaveBeenCalledTimes(1)
    expect(second).toHaveBeenCalledTimes(1)

    sends.forget('a')
    expect(await sends.ran('a', 'b\0c')).toBe(false)
    expect(await sends.ran('a\0b', 'c')).toBe(true)
  })

  it('handles synchronous callback re-entry and synchronous throws safely', async () => {
    const sends = new Sends(null)
    let finish!: (answer: string) => void
    let nestedOnce!: Promise<string | null>
    let nestedCheck!: Promise<{ sent: boolean; pending?: true }>

    const first = sends.once('s1', 'reenter', () => {
      nestedOnce = sends.once('s1', 'reenter', async () => 'unexpected')
      nestedCheck = sends.check('s1', 'reenter', 20)
      return new Promise<string>((resolve) => {
        finish = resolve
      })
    })
    expect(await nestedCheck).toEqual({ sent: false, pending: true })
    finish('outer')
    expect(await Promise.all([first, nestedOnce])).toEqual(['outer', 'outer'])

    // Synchronous throw releases the in-flight slot so a retry runs.
    await expect(
      sends.once('s1', 'sync-fail', () => {
        throw new Error('sync boom')
      }),
    ).rejects.toThrow('sync boom')
    expect(await sends.ran('s1', 'sync-fail')).toBe(false)
    expect(await sends.once('s1', 'sync-fail', async () => 'recovered')).toBe('recovered')
  })

  it('propagates transient in-flight failure to waiters and settles check as not sent', async () => {
    const sends = new Sends(null)
    let failSend!: (error: Error) => void
    const first = sends.once(
      's1',
      'flaky',
      () =>
        new Promise<string>((_resolve, reject) => {
          failSend = reject
        }),
    )
    const second = sends.once('s1', 'flaky', async () => 'never')
    const checkPromise = sends.check('s1', 'flaky', 2_000)
    const ranPromise = sends.ran('s1', 'flaky')

    failSend(new Error('transient'))
    await expect(first).rejects.toThrow('transient')
    await expect(second).rejects.toThrow('transient')
    expect(await checkPromise).toEqual({ sent: false })
    expect(await ranPromise).toBe(false)

    expect(await sends.once('s1', 'flaky', async () => 'ok')).toBe('ok')
  })

  it('evaluates onceFor kept predicate on null answers and keeps in-flight unaffected by forget', async () => {
    const sends = new Sends(null)
    let alive = true
    const run = vi.fn(async () => ({ ok: true }))
    const again = vi.fn(() => ({ ok: false }))
    const kept = vi.fn(() => alive)

    expect(await sends.onceFor('s1', 'null-kept', run, again, () => null, kept)).toEqual({
      ok: true,
    })
    expect(await sends.onceFor('s1', 'null-kept', run, again, () => null, kept)).toEqual({
      ok: false,
    })
    expect(kept).toHaveBeenCalledWith(null)

    alive = false
    expect(await sends.onceFor('s1', 'null-kept', run, again, () => null, kept)).toEqual({
      ok: true,
    })
    expect(run).toHaveBeenCalledTimes(2)

    let finish!: (answer: string) => void
    const inFlight = sends.once(
      's1',
      'live',
      () =>
        new Promise<string>((resolve) => {
          finish = resolve
        }),
    )
    sends.forget('s1')
    expect(await sends.ran('s1', 'null-kept')).toBe(false)
    expect(await sends.check('s1', 'live', 20)).toEqual({ sent: false, pending: true })
    finish('done')
    expect(await inFlight).toBe('done')
    expect(await sends.ran('s1', 'live')).toBe(true)
  })
})
