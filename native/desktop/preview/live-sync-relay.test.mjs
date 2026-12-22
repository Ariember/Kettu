// Real Data Lane / StreamMux endpoints with in-memory transport, a temporary
// isolated profile and the same fake vault as the manual sync regression suite.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { mkdir, readFile, rename, writeFile } from 'node:fs/promises'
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

async function pairedComputers(accountId, deviceId, encodeSyncItemId) {
  const { StreamMux } = await load('../../../src/shared/remote/stream-mux.ts')
  const { DataLaneRouter } = await load('../../../src/remote-host/data-lane.ts')
  const { LiveSyncRelay } = await load('live-sync-relay.ts')
  const router = new DataLaneRouter()
  const messages = []
  const transport = (peer, capture) => ({
    sendJson: async (value) => queueMicrotask(() => peer().handleMessage({ kind: 'json', value })),
    sendBytes: async (stream, data) => {
      if (capture) messages.push(JSON.parse(new TextDecoder().decode(data)))
      const copy = data.slice()
      queueMicrotask(() => peer().handleMessage({ kind: 'bytes', stream, data: copy }))
    },
  })
  let paired = true
  let generation = 7
  let delay
  const client = new StreamMux({ role: 'initiator', transport: transport(() => server, true) })
  const server = new StreamMux({
    role: 'responder',
    transport: transport(() => client, false),
    onIncoming: (req) =>
      router.dispatch({
        ...req,
        device: { kind: 'desktop', id: 'fixture' },
        via: 'direct',
        accept: (opts) => req.accept(opts),
        reject: (error) => req.reject(error),
      }),
  })
  const relay = new LiveSyncRelay({
    list: () => [
      { id: 'fixture', online: true },
      { id: 'offline', online: false },
      { id: 'no-lane', online: true },
    ],
    settingsGeneration: () => generation,
    client: () => ({
      hostRouteInfo: (id) => ({ supportsDataLane: id === 'fixture' }),
      openDataStream: async (id, target, meta, options) => {
        assert.equal(id, 'fixture')
        assert.deepEqual(target, { kind: 'core', service: 'sync' })
        assert.deepEqual(meta, { action: 'notify' })
        if (delay) await delay()
        return client.openStream(target, { ...options, meta })
      },
    }),
  })
  const detach = relay.attach(router, (device) => paired && device === 'fixture')
  let failures = 0,
    accepted = 0,
    enabled = true
  const identity = {
    accountId,
    deviceId,
    client: false,
    groups: new Set(['general']),
    active: () => enabled,
  }
  const general = {
    domain: 'settings',
    itemId: encodeSyncItemId('general'),
    revision: 7,
    updatedAt: 800,
    deleted: false,
  }
  const notice = {
    accountId,
    sourceDeviceId: deviceId,
    vaultGeneration: 1,
    sentAt: 900,
    changes: [
      { ...general, etag: 'secret', ciphertext: new Uint8Array([123]), value: 'NEVER IN NOTICE' },
      { ...general, domain: 'secrets' },
      { ...general, itemId: encodeSyncItemId('unknown') },
      { ...general, itemId: encodeSyncItemId('usage') },
      { ...general, domain: 'client-prefs', itemId: encodeSyncItemId('prefs:default') },
      { ...general, revision: 'secret' },
    ],
  }
  const local = relay.sender(identity, () => failures++)
  const off = relay.listen({ ...identity, deviceId: 'peer' }, () => accepted++)
  await local.notify(notice)
  assert.equal(accepted, 1)
  assert.deepEqual(messages, [{ version: 1, ...notice, changes: [general] }])
  await local.notify({ ...notice, accountId: 'another-account' })
  await local.notify({ ...notice, sourceDeviceId: 'another-device' })
  assert.equal(messages.length, 1)
  generation++
  await local.notify(notice)
  assert.equal(messages.length, 1, 'stale senders do not attach to a reconnected host')
  const fresh = relay.sender(identity, () => failures++)
  delay = async () => {
    generation++
  }
  await fresh.notify(notice)
  assert.equal(messages.length, 1, 'reconnection while opening must not send bytes')
  delay = undefined
  paired = false
  await relay.sender(identity, () => failures++).notify(notice)
  assert.equal(accepted, 1)
  assert.ok(failures > 0)
  paired = true
  enabled = false
  await fresh.notify(notice)
  off()
  enabled = true
  const workspace = {
    ...identity,
    collections: { commandsRoles: true, routines: true, secrets: true },
  }
  const stop = relay.listen({ ...workspace, deviceId: 'peer' }, () => accepted++)
  await relay
    .sender(workspace, () => failures++)
    .notify({
      ...notice,
      changes: [
        {
          ...general,
          domain: 'commands-roles',
          itemId: encodeSyncItemId('command:sensitive-name'),
        },
        { ...general, domain: 'commands-roles', itemId: encodeSyncItemId('role:sensitive-name') },
        { ...general, domain: 'optional', itemId: encodeSyncItemId('routine:sensitive-id') },
        { ...general, domain: 'optional', itemId: encodeSyncItemId('bot-persona:unselected') },
        { ...general, domain: 'secrets', itemId: encodeSyncItemId('provider-key:hidden-id') },
      ],
    })
  assert.equal(accepted, 2)
  assert.deepEqual(messages.at(-1).changes, [
    { ...general, domain: 'commands-roles', itemId: encodeSyncItemId('collection:changed') },
    { ...general, domain: 'optional', itemId: encodeSyncItemId('routine:changed') },
  ])
  stop()
  const peer = relay.sender({ ...identity, deviceId: 'peer' }, () => failures++)
  const send = () => peer.notify({ ...notice, sourceDeviceId: 'peer' })
  const echo = () => relay.sender(identity, () => failures++).notify(notice)
  return {
    relay,
    send,
    echo,
    messages,
    close: () => {
      detach()
      client.close()
      server.close()
    },
  }
}

export async function verifyRelaySync({
  profile,
  LiveConfigSync,
  settings,
  vault,
  cipher,
  encodeSyncItemId,
  accountHashDir,
  keyFileName,
  encryptSyncJson,
  decryptSyncJson,
}) {
  await mkdir(profile, { recursive: true })
  const accountId = 'fixture-account'
  const deviceId = 'fixture-device'
  const paired = await pairedComputers(accountId, deviceId, encodeSyncItemId)
  let account = accountId
  let cloud = true
  const pushed = []
  const make = () =>
    new LiveConfigSync({
      profile,
      cloud: () => cloud,
      accountId: () => account,
      deviceId: async () => deviceId,
      settings,
      cipher,
      ready: async () => {},
      relay: paired.relay,
      publish: (value) => pushed.push(value),
      backend: (_, owner, signal) => {
        assert.equal(owner, accountId)
        return vault.createBackend(signal)
      },
      copyRecoveryCode: () => assert.fail('unexpected clipboard operation'),
    })
  let sync = make()
  const status = () => sync.handle({ action: 'syncStatus' })
  const configure = (before, preferences) =>
    sync.handle({
      action: 'syncConfigure',
      confirmed: true,
      revision: before.revision,
      preferences,
    })
  const enabled = {
    enabled: true,
    relayPush: true,
    settings: true,
    clientPrefs: false,
    layout: false,
    usage: false,
    terminal: false,
  }
  const waitForUpdate = async () => {
    const count = pushed.length
    await paired.send()
    for (let n = 0; n < 500 && pushed.length === count; n++) await wait(10)
    assert.equal(
      pushed.length,
      count + 1,
      'peer notification must trigger a fresh authenticated sync',
    )
    return pushed.at(-1)
  }
  try {
    await sync.resume()
    const empty = await status()
    assert.equal(empty.hasKey, false)
    assert.equal((await configure(empty, enabled)).hasKey, false)
    assert.equal(vault.listCalls, 0)
    const before = await status()
    const key = await sync.handle({
      action: 'syncCreate',
      revision: before.revision,
      confirmed: true,
    })
    assert.equal(key.hasKey, true)
    assert.equal(key.preferences.enabled, false)
    assert.equal(vault.putCalls, 0)
    for (const invalid of [
      { ...enabled, clientRemote: true },
      { ...enabled, settings: 'true' },
      { ...enabled, settings: false, terminal: true },
      { ...enabled, credentials: true },
    ])
      await assert.rejects(configure(key, invalid), { code: 'invalid_request' })
    await assert.rejects(configure(before, enabled), { code: 'conflict' })
    const active = await configure(key, enabled)
    assert.equal(active.state, 'ready')
    assert.deepEqual(active.preferences, enabled)
    assert.ok(active.statistics.objects > 0)
    assert.equal(active.statistics.domains, 1)
    assert.ok(vault.putCalls > 0, 'first explicit enable performs one sync')
    const prefsFile = path.join(
      profile,
      'sync',
      'accounts',
      accountHashDir(accountId),
      'desktop-preferences.json',
    )
    const saved = await readFile(prefsFile, 'utf8')
    assert.ok(!saved.includes(accountId) && !saved.includes('relayPush'))
    const calls = vault.listCalls
    await paired.echo()
    assert.equal(vault.listCalls, calls, 'ignore local echo')
    settings.set((s) => ({ ...s, general: { ...s.general, language: 'en' } }))
    const peerResult = await waitForUpdate()
    assert.equal(peerResult.state, 'ready')
    assert.ok(vault.listCalls > calls)
    assert.ok(!JSON.stringify(peerResult).includes(accountId))
    assert.ok(!JSON.stringify(paired.messages).includes('ciphertext'))
    const count = vault.listCalls
    const client = await configure(peerResult, { ...enabled, settings: false, clientPrefs: true })
    assert.equal(client.state, 'ready')
    assert.equal(vault.listCalls, count, 'domain changes alone do not send data')
    await paired.send()
    assert.equal(vault.listCalls, count, 'disabled desktop group cannot wake client-only sync')
    const keyFile = path.join(profile, 'sync', keyFileName(accountId))
    const encrypted = JSON.parse(await readFile(keyFile, 'utf8'))
    const decoded = await cipher.decrypt(Buffer.from(encrypted.masterKey, 'base64'))
    const masterKey = Buffer.from(decoded.result, 'base64')
    const settingsGroup = {
      domain: 'settings',
      itemId: encodeSyncItemId('general'),
      accountId,
      masterKey,
      schemaVersion: 1,
    }
    const payload = decryptSyncJson({
      ...settingsGroup,
      ciphertext: vault.getEntry('settings', settingsGroup.itemId).ciphertext,
    })
    const localConfirm = settings.snapshot().general.confirmQuitWhileRunning
    payload.fields['general.confirmQuitWhileRunning'] = {
      value: !localConfirm,
      lamport: 900,
      updatedAt: Date.now(),
      deviceId: 'desktop-peer',
    }
    const remote = encryptSyncJson({
      ...settingsGroup,
      vaultGeneration: vault.vaultGeneration,
      payload,
    })
    vault.seed('settings', settingsGroup.itemId, remote.ciphertext)
    masterKey.fill(0)
    settings.set((s) => ({ ...s, general: { ...s.general, language: 'zh-CN' } }))
    const groupsBefore = [...vault.items]
      .filter(([, item]) => item.domain === 'settings')
      .map(([key, item]) => [key, item.revision])
    const clientSync = await sync.handle({
      action: 'syncNow',
      revision: client.revision,
      confirmed: true,
      extras: ['clientPrefs', 'clientOnly'],
    })
    assert.equal(clientSync.state, 'ready')
    assert.deepEqual(
      [...vault.items]
        .filter(([, item]) => item.domain === 'settings')
        .map(([key, item]) => [key, item.revision]),
      groupsBefore,
    )
    assert.ok(vault.getEntry('client-prefs', encodeSyncItemId('prefs:default')))
    assert.equal(
      settings.snapshot().general.confirmQuitWhileRunning,
      localConfirm,
      'desktop changes stay untouched while off',
    )
    settings.set((s) => ({ ...s, general: { ...s.general, language: 'en' } }))
    const desktop = await configure(clientSync, enabled)
    assert.equal(desktop.state, 'ready')
    const replay = await sync.handle({
      action: 'syncNow',
      revision: desktop.revision,
      confirmed: true,
    })
    assert.equal(replay.state, 'ready')
    assert.equal(
      settings.snapshot().general.confirmQuitWhileRunning,
      !localConfirm,
      'read desktop changes made during client-only sync',
    )
    assert.deepEqual(
      [...vault.items]
        .filter(([, item]) => item.domain === 'settings')
        .map(([key, item]) => [key, item.revision]),
      groupsBefore,
      'do not upload temporary local edits observed only while the desktop domain was off',
    )
    const lastCalls = vault.listCalls
    await sync.close()
    await paired.send()
    assert.equal(vault.listCalls, lastCalls, 'shut down listener retired')
    sync = make()
    await sync.resume()
    assert.equal(vault.listCalls, lastCalls, 'resume must not poll cloud storage')
    const waking = await waitForUpdate()
    assert.deepEqual(waking.preferences, enabled)
    const off = await configure(waking, { ...enabled, enabled: false })
    const afterOff = vault.listCalls
    await paired.send()
    assert.equal(vault.listCalls, afterOff)
    assert.equal(off.preferences.enabled, false)
    const on = await configure(off, enabled)
    assert.equal(on.preferences.enabled, true)
    assert.ok(vault.listCalls > afterOff)
    const last = vault.listCalls
    account = 'new-account'
    sync.invalidate()
    await paired.send()
    assert.equal(vault.listCalls, last)
    const other = await status()
    assert.equal(other.hasKey, false)
    assert.equal(other.preferences, undefined)
    account = accountId
    sync.invalidate()
    await sync.resume()
    cloud = false
    sync.invalidate()
    await paired.send()
    assert.equal(vault.listCalls, last)
    await sync.close()
    cloud = true
    await writeFile(prefsFile, '{"sealed":"corrupt"}')
    sync = make()
    assert.equal((await status()).problem, 'storage')
    await paired.send()
    assert.equal(vault.listCalls, last)
    await sync.close()
    await writeFile(prefsFile, saved)
    await rename(keyFile, keyFile + '.removed')
    sync = make()
    await sync.resume()
    await paired.send()
    assert.equal(vault.listCalls, last, 'missing vault key cannot grant background access')
  } finally {
    await sync.close()
    paired.close()
  }
}
