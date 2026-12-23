// Only synthetic identities, mock encryption and stubbed plugin/HTTP transports.
import assert from 'node:assert/strict'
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
  const pluginId = 'p0123456789ab'
  const plugin = {
    id: 'plugin:' + pluginId + ':cloud',
    pluginId,
    backendId: 'cloud',
    name: 'Local plugin',
    description: 'Test storage',
  }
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
  let available = true
  let invalidations = 0
  let checks = 0
  let calls = 0
  let revoked = false
  let busy
  const methods = []
  const options = {
    profile,
    cipher,
    owner: () => owner,
    remote: () => remote,
    checkStore(file) {
      assert.equal(path.dirname(file), path.join(profile, 'sync'))
      checks++
    },
    plugins: {
      list: () => (available ? [plugin] : []),
      async invoke(call) {
        assert.equal(call.backendId, plugin.id)
        assert.ok(!JSON.stringify(call).includes(sample) && !JSON.stringify(call).includes(key))
        methods.push(call.action)
        if (call.action === 'getStatus') {
          if (busy) await busy.promise
          return {
            ok: true,
            result: {
              generation: 3,
              nextRevision: 0,
              itemCount: 0,
              usedBytes: 0,
              quotaBytes: null,
            },
          }
        }
        if (call.action === 'putItem') {
          assert.deepEqual(Object.keys(call.payload).sort(), [
            'ciphertextBase64',
            'deviceId',
            'domain',
            'expectedEtag',
            'generation',
            'itemId',
            'schemaVersion',
          ])
          assert.equal(call.payload.ciphertextBase64, Buffer.alloc(80, 0x2a).toString('base64'))
          return {
            ok: true,
            result: { ok: true, etag: '1', revision: 1, sizeBytes: 80, updatedAt: 10 },
          }
        }
        throw new Error('unexpected call')
      },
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
    { id: plugin.id },
    { revision: 1, index: -1 },
    { revision: 0, index: 3 },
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
    ['official', 'relay', 'relay', 'plugin'],
  )
  assert.equal(first.items[2].reason, 'missing_access_key')
  assert.equal(picker.scope(owner), owner)
  assert.deepEqual(await readdir(profile), [])
  for (const v of [sample, key, plugin.id, pluginId]) assert.ok(!JSON.stringify(first).includes(v))
  await assert.rejects(select(first, 2), error('operation_restricted'))
  supported = false
  await assert.rejects(select(first, 1), error('conflict'))
  const unavailable = await menu()
  assert.equal(unavailable.items[1].reason, 'sync_unsupported')
  await assert.rejects(select(unavailable, 1), error('operation_restricted'))
  supported = true
  const fresh = await menu()
  await assert.rejects(select(first, 3), error('conflict'))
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
  const during = await select(chosen, 3)
  assert.equal(during.selected, 3)
  assert.equal(invalidations, 2)
  const pluginScope = picker.scope(owner)
  assert.notEqual(pluginScope, relayScope)
  await assert.rejects(relay.status(), error('operation_restricted'))
  assert.throws(
    () => picker.create('device', relayScope, signal.signal),
    error('operation_restricted'),
  )
  const storage = picker.create('device', pluginScope, signal.signal)
  assert.equal((await storage.status()).vaultGeneration, 3)
  await assert.rejects(storage.reset(), error('operation_restricted'))
  await storage.put({
    domain: 'settings',
    itemId: 'general',
    schemaVersion: 1,
    vaultGeneration: 3,
    ciphertext: Buffer.alloc(80, 0x2a),
  })
  assert.deepEqual(methods, ['getStatus', 'putItem'])
  available = false
  await assert.rejects(storage.status(), error('operation_restricted'))
  const removed = await menu()
  assert.equal(removed.selected, null)
  available = true
  busy = Promise.withResolvers()
  const pending = storage.status()
  const selectedCloud = await select(removed, 0)
  busy.resolve()
  await assert.rejects(pending, error('operation_restricted'))
  assert.equal(selectedCloud.selected, 0)
  assert.equal(picker.scope(owner), owner)
  picker.clear()
  owner = null
  const guest = await menu()
  assert.equal(guest.selected, 0)
  assert.equal(guest.relayPush, true)
  const pref = await menu(
    backendRequest({ action: 'syncBackends', revision: guest.revision, relayPush: false }),
  )
  assert.equal(pref.relayPush, false)
  await select(pref, 3)
  assert.equal(picker.relayPush, false)
  const localRestart = new LocalSyncBackends(options)
  await localRestart.load(null)
  assert.equal(localRestart.relayPush, false)
  assert.notEqual(picker.scope(null), pluginScope)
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
    assert.ok(!raw.includes(sample) && !raw.includes(key) && !raw.includes(pluginId))
    await writeFile(path.join(folder, file), '{}')
  }
  picker.clear()
  await assert.rejects(picker.load(owner), error('request_failed'))
  assert.ok(checks >= 6)

  // Live plugin-state subscription invalidates stale menu review and reports currentUnavailable.
  const reactiveProfile = path.join(root, 'backend-selection-reactive')
  await mkdir(reactiveProfile)
  const stateListeners = new Set()
  let liveBackends = [plugin]
  const changeEvents = []
  const reactivePicker = new LocalSyncBackends({
    ...options,
    profile: reactiveProfile,
    checkStore(file) {
      assert.equal(path.dirname(file), path.join(reactiveProfile, 'sync'))
    },
    owner: () => null,
    pluginState: {
      pluginSyncBackends: () => liveBackends,
      subscribeSyncBackends: (listener) => {
        stateListeners.add(listener)
        return () => stateListeners.delete(listener)
      },
    },
    onPluginBackendsChanged: (details) => changeEvents.push(details),
  })
  const firstMenu = await reactivePicker.menu(null, false, () => {})
  await reactivePicker.menu(
    null,
    backendRequest({ action: 'syncBackends', revision: firstMenu.revision, index: 3 }),
    () => {},
  )
  liveBackends = []
  for (const listener of stateListeners) listener([])
  assert.deepEqual(changeEvents, [{ currentUnavailable: true }])
  await assert.rejects(
    reactivePicker.menu(
      null,
      backendRequest({ action: 'syncBackends', revision: firstMenu.revision, index: 3 }),
      () => {},
    ),
    error('conflict'),
  )
  reactivePicker.close()
  assert.equal(stateListeners.size, 0)
}
