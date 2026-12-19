// Called by live-settings.test.mjs with an isolated private-pipe dispatcher.
import assert from 'node:assert/strict'
import { link, readFile, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'

export async function verifySiteVisits(invoke, profile, LiveSettings) {
  const file = join(profile, 'browser-visits.json')
  const get = { action: 'siteVisits', op: 'load' }
  const clear = { action: 'siteVisits', op: 'clear', confirm: true }
  const marker = (n) => n.toString(16).padStart(64, '0')
  const visit = (n, site = 1) => ({ host: marker(n), site: marker(site) })
  const opened = (entry) => ({ action: 'siteVisits', op: 'opened', visit: entry })
  const canary = 'https://private.invalid/path?value=private'
  const fresh = new LiveSettings(profile, 'en')
  await assert.rejects(() => fresh.handle(0, 1, get), { code: 'operation_restricted' })
  assert.deepEqual((await invoke(get)).data, { visits: [] })
  for (const data of [
    { ...clear, confirm: false },
    { ...clear, site: marker(1) },
    { ...get, op: 'forget', site: canary },
    { ...get, origin: canary },
    opened({ host: canary, site: marker(0) }),
    opened({ ...visit(1), extra: canary }),
    opened({ host: marker(1), site: 'A'.repeat(64) }),
  ]) {
    const response = await invoke(data)
    assert.equal(response.error, 'invalid_request')
    assert(!JSON.stringify(response).includes(canary))
  }
  for (const entry of [visit(1), visit(2), visit(3, 2), visit(1)]) {
    assert.deepEqual((await invoke(opened(entry))).data, { saved: true })
  }
  const ordered = [visit(2), visit(3, 2), visit(1)]
  assert.deepEqual((await invoke(get)).data.visits, ordered)
  assert.deepEqual(JSON.parse(await readFile(file, 'utf8')), ordered)
  const settings = new LiveSettings(profile, 'en')
  await settings.load()
  assert.deepEqual(await settings.handle(0, 1, get), { visits: ordered })
  for (const projection of [settings.snapshot(), await settings.handle(0, 2, { action: 'get' })]) {
    assert(!JSON.stringify(projection).includes(marker(1)))
  }
  assert.deepEqual((await invoke({ ...get, op: 'forget', site: marker(1) })).data, { saved: true })
  assert.deepEqual((await invoke(get)).data.visits, [visit(3, 2)])
  assert.deepEqual((await invoke(clear)).data, { saved: true })
  assert.deepEqual((await invoke(get)).data, { visits: [] })

  const limit = Array.from({ length: 200 }, (_, i) => visit(i))
  await writeFile(file, JSON.stringify(limit))
  await invoke(opened(visit(201)))
  assert.deepEqual((await invoke(get)).data.visits, [...limit.slice(1), visit(201)])
  for (const data of [[visit(0), visit(0)], [...limit, visit(201)], [canary]]) {
    await writeFile(file, JSON.stringify(data))
    const error = await invoke(get)
    assert.equal(error.error, 'request_failed')
    assert(!JSON.stringify(error).includes(canary))
    assert.equal((await invoke(opened(visit(3)))).error, 'request_failed')
  }
  assert.deepEqual((await invoke(clear)).data, { saved: true })
  const protectedFile = join(profile, 'untouched-visit-fixture.txt')
  await writeFile(protectedFile, canary)
  await link(protectedFile, file + '.tmp')
  assert.equal((await invoke(opened(visit(1)))).error, 'request_failed')
  await rm(file + '.tmp')
  await rm(file)
  await link(protectedFile, file)
  assert.equal((await invoke(get)).error, 'request_failed')
  assert.equal((await invoke(clear)).error, 'request_failed')
  assert.equal(await readFile(protectedFile, 'utf8'), canary)
  await rm(file)
  await rm(protectedFile)
}
