import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

const listingId = 'abcdefgh23'
const url = 'https://github.com/kettu-fixture/workflows/blob/main/notes.yaml'
const hash = '6'.repeat(64)
const marker = 'host-workflow-field-not-for-ui'
const entry = {
  id: 'release-notes',
  name: 'Release',
  source: 'community',
  workflow: { name: 'Release', description: marker },
  problems: [],
  approval: 'approved',
  hash,
  file: marker,
  origin: { kind: 'community', listingId, version: '1.0.0' },
}

async function verifyExpiry() {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-installed-workflows.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  let now = 0
  let duringList
  const port = {
    async request(method) {
      assert.equal(method, 'workflows.list')
      duringList?.()
      return [entry]
    },
  }
  const items = new module.InstalledWorkflows({ port, cloud: () => true }, () => now)
  const snapshot = () => items.inventory({ workflows: [entry] })[0].key
  const disable = (key) => items.handle({ operation: 'workflowEnable', enabled: false, key })
  const before = snapshot()
  now += 5 * 60_000
  await assert.rejects(disable(before), { code: 'conflict' })
  duringList = () => {
    now += 5 * 60_000
  }
  await assert.rejects(disable(snapshot()), { code: 'conflict' })
  duringList = snapshot
  await assert.rejects(disable(snapshot()), { code: 'conflict' })
  duringList = () => items.close()
  await assert.rejects(disable(snapshot()), { code: 'conflict' })
  assert.throws(snapshot, { code: 'operation_restricted' })
}

export async function verifyInstalledWorkflows(LiveSettings, LiveClient) {
  await verifyExpiry()
  const profile = await mkdtemp(join(tmpdir(), 'gpui-installed-workflows-'))
  const settings = new LiveSettings(profile, 'en')
  const frames = []
  const calls = []
  let current = structuredClone(entry)
  let github = { ...entry, id: 'github-notes', source: 'github', origin: { kind: 'github', url } }
  const githubPrivate = {
    ...github,
    id: 'private-notes',
    origin: { kind: 'github', url: url + '?' + marker },
  }
  let changed = false
  let client
  let token = 0
  const port = {
    async request(method, params) {
      switch (method) {
        case 'plugins.list':
        case 'plugins.checkUpdates':
          return { plugins: [] }
        case 'workflows.list':
          return structuredClone([current, github, githubPrivate])
        case 'market.communityInstalled':
          assert.deepEqual(params, { refresh: true })
          return {
            standings: {
              [listingId]: { state: 'listed', current: '1.0.1', versions: ['1.0.0', '1.0.1'] },
            },
          }
        case 'workflows.setEnabled':
          calls.push(method)
          assert.deepEqual(params, { workflowId: entry.id, enabled: false })
          current = { ...current, enabled: false }
          return current
        case 'market.addCommunityWorkflow':
          calls.push(method)
          assert.deepEqual(params, {
            id: listingId,
            reviewed: { workflowId: entry.id, hash, fromVersion: '1.0.0', toVersion: '1.0.1' },
          })
          current = {
            ...current,
            approval: 'changed',
            hash: 'c'.repeat(64),
            origin: { ...current.origin, version: '1.0.1' },
          }
          return current
        case 'workflows.update':
          calls.push(method)
          assert.deepEqual(params, {
            workflowId: github.id,
            reviewed: { hash, sourceHash: createHash('sha256').update(url).digest('hex') },
          })
          if (changed) github = { ...github, approval: 'changed', hash: 'd'.repeat(64) }
          return { entry: github, changed }
        default:
          assert.fail('Unexpected workflow action')
      }
    },
  }
  const send = async (data) => {
    client.processLine(
      JSON.stringify({ v: 1, op: 'service', service: 'settings', id: 2, token: ++token, data }),
    )
    await client.drain()
    assert.equal(frames.length, 1)
    const result = frames.pop()
    for (const str of [marker, url, hash, listingId]) assert(!JSON.stringify(result).includes(str))
    return result
  }
  const snapshot = async () =>
    (await send({ action: 'checkExtensionUpdates' })).data.inventory.workflows
  const update = (key, extra = {}) =>
    send({ action: 'installedItem', operation: 'workflowUpdate', key, confirmed: true, ...extra })
  const disable = (key) =>
    send({ action: 'installedItem', operation: 'workflowEnable', key, enabled: false })
  try {
    await settings.load()
    await settings.bind(async () => {})
    client = new LiveClient(port, (frame) => frames.push(frame), {
      settings,
      profile,
      agentsReady: async () => {},
    })
    const [row, git, privateGit] = await snapshot()
    assert.equal(row.id, entry.id)
    assert.equal(row.listingKey, createHash('sha256').update(listingId).digest('hex'))
    assert.equal(git.listingKey, null)
    assert.equal(privateGit.listingKey, null)
    assert.equal(row.version, '1.0.0')
    assert.equal(row.update, '1.0.1')
    assert.equal(git.github, true)
    assert.equal(privateGit.github, false)
    assert.equal((await update(privateGit.key)).error, 'operation_restricted')
    assert.equal((await update(row.key, { confirmed: false })).error, 'operation_restricted')
    for (const forged of [
      { url },
      { workflowId: github.id },
      { approve: true },
      { reviewed: { hash } },
    ]) {
      assert.equal((await update(row.key, forged)).error, 'unexpected_field')
    }
    current = { ...current, hash: 'f'.repeat(64) }
    assert.equal((await update(row.key)).error, 'conflict')
    current = structuredClone(entry)
    assert.equal((await disable(row.key)).error, 'conflict')
    const [toDisable] = await snapshot()
    assert.equal((await update(git.key)).error, 'conflict')
    assert.deepEqual(calls, [])
    assert.equal((await disable(toDisable.key)).data.changed, true)
    assert.equal((await disable(toDisable.key)).error, 'conflict')
    const [toUpdate, toCheck] = await snapshot()
    assert.equal(toUpdate.on, false)
    assert.deepEqual((await update(toCheck.key)).data, { changed: false, workflow: 'current' })
    assert.deepEqual((await update(toUpdate.key)).data, { changed: true, workflow: 'review' })
    assert.equal((await update(toUpdate.key)).error, 'conflict')
    const [updated, nextGit] = await snapshot()
    assert.equal(updated.version, '1.0.1')
    assert.equal(updated.review, true)
    assert.equal(updated.on, false)
    assert.equal(updated.update, null)
    assert.equal((await update(updated.key)).error, 'operation_restricted')
    changed = true
    assert.deepEqual((await update(nextGit.key)).data, { changed: true, workflow: 'review' })
    current = structuredClone(entry)
    const [beforeOff] = await snapshot()
    await settings.mutate((s) => ({ ...s, cloud: { enabled: false } }))
    const cloudChange = frames.shift()
    assert.equal(cloudChange.token, 0)
    assert.deepEqual(cloudChange.data, { event: 'desktopUpdate' })
    assert.equal((await update(beforeOff.key)).error, 'operation_restricted')
    assert.equal((await snapshot())[0].update, null)
    assert.deepEqual(calls, [
      'workflows.setEnabled',
      'workflows.update',
      'market.addCommunityWorkflow',
      'workflows.update',
    ])
  } finally {
    await client?.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}
