// Only synthetic identities, mock encryption and stubbed HTTP transports.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { runnerImport } from './host-import.mjs'

export async function verifyBackendPicker({ root, cipher }) {
  const {
    module: { LocalSyncBackends, backendRequest },
  } = await runnerImport(path.join(import.meta.dirname, 'live-sync-backends.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  const profile = path.join(root, 'backend-selection')
  await mkdir(profile)
  const sample = 'mock-owner-private-value'
  const key = 'mock-relay-private-value'
  const a = {
    id: 'studio',
    url: 'https://relay.example.org',
    pin: null,
    name: 'Studio relay',
    enabled: true,
  }
  const disabled = { ...a, id: 'disabled', url: 'https://disabled.example.org', enabled: false }
  const missing = { ...a, id: 'missing', url: 'https://missing.example.org', name: 'Missing' }
  const remote = {
    ownRelays: [a, disabled, missing],
    relayOrder: ['own:studio', 'own:disabled', 'own:missing'],
  }
  let owner = sample
  let supported = true
  let invalidations = 0
  let checks = 0
  let calls = 0
  let revoked = false
  const options = {
    profile,
    cipher,
    owner: () => owner,
    remote: () => remote,
    checkStore(file) {
      assert.equal(path.dirname(file), path.join(profile, 'sync'))
      checks++
    },
    async keys(alive) {
      alive()
      return revoked ? {} : { studio: key }
    },
    features: {
      async ensure(url, pin) {
        assert.equal(url, 'https://relay.example.org')
        assert.equal(pin, null)
        return supported ? ['sync'] : []
      },
    },
    relayFetch: (pin) => async (url, init) => {
      calls++
      assert.equal(pin, null)
      assert.equal(url, 'https://relay.example.org/v1/sync/status')
      assert.equal(init.redirect, 'error')
      assert.ok(new globalThis.Headers(init.headers).get('authorization') === 'Bearer ' + key)
      return globalThis.Response.json({
        enabled: true,
        vaultGeneration: 4,
        cursor: 0,
        usedBytes: 0,
      })
    },
  }
  const picker = new LocalSyncBackends(options)
  const menu = (selection = false) => picker.menu(owner, selection, () => invalidations++)
  const select = (snapshot, index) => menu({ revision: snapshot.revision, index })
  const error = (code) => ({ name: 'PreviewError', code })
  for (const extra of [
    { id: 'own:studio' },
    { revision: 1, index: -1 },
    { revision: 0, index: 2 },
    { index: 0, revision: 1, key },
  ]) {
    assert.throws(
      () => backendRequest({ action: 'syncBackends', ...extra }),
      error('invalid_request'),
    )
  }
  assert.equal(backendRequest({ action: 'syncStatus' }), undefined)
  assert.equal(backendRequest({ action: 'syncBackends' }), false)
  const first = await menu()
  assert.equal(first.selected, 0)
  assert.deepEqual(
    first.items.map((x) => x.kind),
    ['official', 'relay', 'relay'],
  )
  assert.equal(first.items[2].reason, 'missing_access_key')
  assert.equal(picker.scope(owner), owner)
  assert.deepEqual(await readdir(profile), [])
  for (const v of [sample, key]) assert.ok(!JSON.stringify(first).includes(v))
  await assert.rejects(select(first, 2), error('operation_restricted'))
  supported = false
  await assert.rejects(select(first, 1), error('conflict'))
  const unavailable = await menu()
  assert.equal(unavailable.items[1].reason, 'sync_unsupported')
  await assert.rejects(select(unavailable, 1), error('operation_restricted'))
  supported = true
  const fresh = await menu()
  await assert.rejects(select(first, 1), error('conflict'))
  const chosen = await select(fresh, 1)
  assert.equal(chosen.selected, 1)
  assert.equal(invalidations, 1)
  const relayScope = picker.scope(owner)
  assert.notEqual(relayScope, owner)
  const signal = new globalThis.AbortController()
  const relay = picker.create('device', relayScope, signal.signal)
  assert.equal((await relay.status()).vaultGeneration, 4)
  assert.equal(calls, 1)
  await assert.rejects(relay.reset(), error('operation_restricted'))
  revoked = true
  await assert.rejects(relay.status(), error('operation_restricted'))
  revoked = false
  a.url = 'https://changed.example.org'
  await assert.rejects(relay.status(), error('operation_restricted'))
  assert.equal(calls, 1)
  a.url = 'https://relay.example.org'
  const restarted = new LocalSyncBackends(options)
  await restarted.load(owner)
  assert.equal(restarted.scope(owner), relayScope)
  const selectedCloud = await select(chosen, 0)
  assert.equal(selectedCloud.selected, 0)
  assert.equal(invalidations, 2)
  assert.equal(picker.scope(owner), owner)
  await assert.rejects(relay.status(), error('operation_restricted'))
  assert.throws(
    () => picker.create('device', relayScope, signal.signal),
    error('operation_restricted'),
  )
  picker.clear()
  owner = null
  const guest = await menu()
  assert.equal(guest.selected, 0)
  assert.equal(guest.relayPush, true)
  const pref = await menu(
    backendRequest({ action: 'syncBackends', revision: guest.revision, relayPush: false }),
  )
  assert.equal(pref.relayPush, false)
  await select(pref, 1)
  assert.equal(picker.relayPush, false)
  const localRestart = new LocalSyncBackends(options)
  await localRestart.load(null)
  assert.equal(localRestart.relayPush, false)
  assert.notEqual(picker.scope(null), relayScope)
  const guestStorage = picker.create('device', picker.scope(null), signal.signal)
  owner = 'newly-signed-in'
  await picker.load(owner)
  assert.equal(picker.relayPush, false)
  assert.equal(picker.isOfficial, true)
  assert.equal(picker.scope(owner), owner)
  owner = sample
  await assert.rejects(guestStorage.status(), error('operation_restricted'))
  await picker.load(owner)
  assert.equal(picker.scope(owner), sample)
  assert.equal(picker.relayPush, true)
  const folder = path.join(profile, 'sync')
  const files = await readdir(folder)
  assert.equal(files.length, 2)
  for (const file of files) {
    const raw = await readFile(path.join(folder, file), 'utf8')
    assert.ok(!raw.includes(sample) && !raw.includes(key))
  }
  // A retired backend is still wrapped in an account-bound grant.
  const digest = createHash('sha256')
    .update(JSON.stringify(['sync-storage', owner]))
    .digest('hex')
  const legacyFile = path.join(folder, 'backend-' + digest + '.json')
  assert.ok(files.includes(path.basename(legacyFile)))
  const legacyCiphertext = (
    await cipher.encrypt(
      JSON.stringify({
        version: 1,
        accountId: 'desktop-backend:' + digest,
        preferences: {
          location: { id: 'plugin:p0123456789ab:cloud', destination: '' },
          relayPush: false,
        },
      }),
    )
  ).toString('base64')
  const grant = JSON.stringify({ sealed: legacyCiphertext })
  await writeFile(legacyFile, grant)
  const legacyPicker = new LocalSyncBackends(options)
  await legacyPicker.load(owner)
  assert.equal(legacyPicker.isOfficial, true)
  assert.equal(legacyPicker.scope(owner), owner)
  assert.equal(legacyPicker.relayPush, false)
  assert.equal(await readFile(legacyFile, 'utf8'), grant)
  assert.equal((await readdir(folder)).length, 2)
  for (const file of files) {
    await writeFile(path.join(folder, file), '{}')
  }
  picker.clear()
  await assert.rejects(picker.load(owner), error('request_failed'))
  assert.ok(checks >= 6)
}
