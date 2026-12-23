// Two independent profiles and a real pair of StreamMux endpoints. The lane
// never opens a network socket and the UI never sees a key or host identity.
import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import path from 'node:path'
import { setTimeout as wait } from 'node:timers/promises'
import { runnerImport } from './host-import.mjs'

const shared = path.resolve(import.meta.dirname, '../../../src/shared')
const load = async (file) =>
  (
    await runnerImport(path.resolve(import.meta.dirname, file), {
      resolve: { alias: { '@shared': shared } },
      logLevel: 'silent',
    })
  ).module

export async function verifyHandoff({ root, settings, vault, cipher }) {
  const { StreamMux } = await load('../../../src/shared/remote/stream-mux.ts')
  const { DataLaneRouter } = await load('../../../src/remote-host/data-lane.ts')
  const entry = '\0virtual:config-sync-pair'
  const {
    module: { LiveSyncRelay, LiveConfigSync, projectWireSyncSnapshot, validateSyncWireRequest },
  } = await runnerImport(entry, {
    resolve: { alias: { '@shared': shared } },
    logLevel: 'silent',
    plugins: [
      {
        name: 'sync-pair',
        resolveId(source) {
          return source === entry ? entry : null
        },
        load(id) {
          if (id !== entry) return null
          return ['live-config-sync.ts', 'live-sync-relay.ts', 'live-account-sync.ts']
            .map(
              (file) =>
                'export * from ' +
                JSON.stringify(path.resolve(import.meta.dirname, file).replaceAll('\\', '/')),
            )
            .join('\n')
        },
      },
    ],
  })
  const router = new DataLaneRouter()
  const transport = (peer) => ({
    sendJson: async (value) => queueMicrotask(() => peer().handleMessage({ kind: 'json', value })),
    sendBytes: async (stream, data) => {
      const copy = data.slice()
      queueMicrotask(() => peer().handleMessage({ kind: 'bytes', stream, data: copy }))
    },
  })
  const account = 'same-profile-owner'
  const device = { id: 'paired-laptop', name: 'New notebook', kind: 'desktop', account }
  let generation = 5,
    paired = true
  const client = new StreamMux({ role: 'initiator', transport: transport(() => server) })
  const server = new StreamMux({
    role: 'responder',
    transport: transport(() => client),
    onIncoming: (req) =>
      router.dispatch({
        ...req,
        device,
        via: 'direct',
        accept: (opts) => req.accept(opts),
        reject: (error) => req.reject(error),
      }),
  })
  const recipient = new LiveSyncRelay({
    list: () => [
      { id: 'paired-station', name: 'Old workstation', online: true },
      { id: 'no-lane', online: true },
      { id: 'offline', online: false },
    ],
    settingsGeneration: () => generation,
    client: () => ({
      hostRouteInfo: (id) => ({ supportsDataLane: id === 'paired-station' }),
      openDataStream: async (id, target, meta, options) => {
        assert.equal(id, 'paired-station')
        assert.deepEqual(target, { kind: 'core', service: 'sync' })
        assert.deepEqual(meta, { action: 'key-handoff-request' })
        return client.openStream(target, { ...options, meta })
      },
    }),
  })
  const origin = new LiveSyncRelay({ list: () => [] })
  const detach = origin.attach(router, (id) => id === device.id && paired)
  const changes = []
  const codes = new Map()
  const make = async (label, relay) => {
    const profile = path.join(root, label)
    await mkdir(profile, { recursive: true })
    return new LiveConfigSync({
      profile,
      settings,
      cipher,
      relay,
      cloud: () => true,
      accountId: () => account,
      deviceId: async () => label,
      ready: async () => {},
      backend: (_device, _account, signal) => vault.createBackend(signal),
      publish: (frame) => changes.push({ ...projectWireSyncSnapshot(frame), label }),
      copyRecoveryCode: async (code) => {
        codes.set(label, code)
      },
    })
  }
  const source = await make('Source', origin)
  const destination = await make('Destination', recipient)
  const fallback = await make('Third', recipient)
  const status = (s) => s.handle({ action: 'syncStatus' })
  const run = (s, before, action, extra = {}) => {
    const payload = { action, revision: before.revision, confirmed: true, ...extra }
    assert.equal(validateSyncWireRequest(payload), action)
    return s.handle(payload)
  }
  const decide = (s, before, choice) => run(s, before, 'syncHandoff', { choice, index: 0 })
  const waitFor = async (label, after) => {
    for (let i = 0; i < 500; i++) {
      const frame = changes
        .slice(after)
        .find((v) => v.label === label && v.handoff?.status === 'pending')
      if (frame) return frame
      await wait(10)
    }
    assert.fail('No pending transfer for ' + label)
  }
  try {
    const a = await run(source, await status(source), 'syncCreate')
    assert.equal(a.hasKey, true)
    const prefs = { ...a.preferences, enabled: true, autoTrustHandoff: false, executableGate: true }
    const ready = await run(source, a, 'syncConfigure', { preferences: prefs })
    assert.equal(ready.preferences.autoTrustHandoff, false)
    let target = await status(destination)
    assert.deepEqual(target.handoffPeers, ['Old workstation'])
    assert.throws(
      () =>
        validateSyncWireRequest({
          action: 'syncHandoff',
          confirmed: true,
          revision: 1,
          choice: 'request',
          index: 0,
          hostId: 'outside',
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(decide(source, ready, 'approve'), { code: 'conflict' })
    generation++
    const stale = await decide(destination, target, 'request')
    assert.equal(stale.hasKey, false)
    target = await status(destination)
    paired = false
    assert.equal((await decide(destination, target, 'request')).hasKey, false)
    paired = true
    device.account = 'elsewhere'
    assert.equal((await decide(destination, await status(destination), 'request')).hasKey, false)
    device.account = account
    let mark = changes.length
    const declined = decide(destination, await status(destination), 'request')
    const first = await waitFor('Source', mark)
    const outgoing = await waitFor('Destination', mark)
    assert.equal(first.handoff.code, outgoing.handoff.code)
    assert.equal(first.handoff.name, device.name)
    assert.equal(outgoing.handoff.name, 'Old workstation')
    await decide(source, first, 'reject')
    assert.equal((await declined).hasKey, false)
    await assert.rejects(decide(source, first, 'approve'), { code: 'conflict' })
    mark = changes.length
    const interrupted = decide(destination, await status(destination), 'request')
    const next = await waitFor('Source', mark)
    generation++
    await decide(source, next, 'approve')
    assert.equal((await interrupted).hasKey, false)
    mark = changes.length
    const accepted = decide(destination, await status(destination), 'request')
    await decide(source, await waitFor('Source', mark), 'approve')
    const received = await accepted
    assert.equal(received.hasKey, true)
    assert.equal(received.handoff.status, 'completed')
    assert.equal(received.handoffPeers, undefined)
    assert.equal(codes.size, 0)
    await run(destination, received, 'syncCopy')
    await run(source, await status(source), 'syncCopy')
    assert(codes.get('Source') && codes.get('Destination') === codes.get('Source'))
    const trusted = await run(source, await status(source), 'syncConfigure', {
      preferences: { ...prefs, autoTrustHandoff: true },
    })
    assert.equal(trusted.preferences.autoTrustHandoff, true)
    const third = await decide(fallback, await status(fallback), 'request')
    assert.equal(third.hasKey, true)
    for (const forbidden of [
      account,
      device.id,
      'paired-station',
      'KTSK-',
      codes.get('Source'),
      'masterKey',
      'envelope',
      'nonce',
    ]) {
      assert(!JSON.stringify([changes, received, third]).includes(forbidden))
    }
    await assert.rejects(decide(destination, await status(destination), 'request'), {
      code: 'conflict',
    })

    // Vault generation reset -> destination hits 'generation', exposes handoffPeers, and recovers via peer handoff.
    const syncedDest = await run(destination, await status(destination), 'syncNow')
    assert.equal(syncedDest.state, 'ready')
    vault.vaultGeneration += 1
    const genErr = await run(destination, syncedDest, 'syncNow')
    assert.equal(genErr.state, 'error')
    assert.equal(genErr.hasKey, true)
    assert.equal(genErr.problem, 'generation')
    assert.deepEqual(genErr.handoffPeers, ['Old workstation'])
    const recoveredViaHandoff = await decide(destination, genErr, 'request')
    assert.equal(recoveredViaHandoff.hasKey, true)
    assert.equal(recoveredViaHandoff.handoff.status, 'completed')
    const resyncedDest = await run(destination, recoveredViaHandoff, 'syncNow')
    assert.equal(resyncedDest.state, 'ready')
    assert.equal(resyncedDest.hasKey, true)
  } finally {
    await Promise.all([source.close(), destination.close(), fallback.close()])
    detach()
    client.close()
    server.close()
  }
}
