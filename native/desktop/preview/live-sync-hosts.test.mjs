// Exercise the actual locked-profile stores without SSH, external relay calls or a cloud account.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, readdir, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { runnerImport } from './host-import.mjs'

const root = path.resolve(import.meta.dirname, '../../..')
const entry = '\0virtual:sync-hosts-test'
const { module: deps } = await runnerImport(entry, {
  resolve: { alias: { '@shared': path.join(root, 'src/shared') } },
  plugins: [
    {
      name: 'sync-hosts-test',
      resolveId(source) {
        return source === entry ? entry : null
      },
      load(id) {
        if (id !== entry) return null
        return [
          'native/desktop/preview/live-sync-hosts.ts',
          'native/desktop/preview/live-settings.ts',
          'native/desktop/preview/live-ssh.ts',
          'native/desktop/preview/live-hosting.ts',
          'src/host-services/sync/provider.ts',
          'native/desktop/preview/protocol.ts',
        ]
          .map(
            (file) =>
              'export * from ' + JSON.stringify(path.join(root, file).replaceAll('\\', '/')),
          )
          .join('\n')
      },
    },
  ],
  logLevel: 'silent',
})
const {
  LiveSsh,
  LiveSettings,
  HostingService,
  createHostSyncAdapter,
  hostSyncSupport,
  describeHostChange,
  exportPortableWorkspace,
  PreviewError,
} = deps
const enabled = { hostsNetwork: true, sshBookmarks: true }
const domain = 'hosts-network'
const sshOnly = { hostsNetwork: false, sshBookmarks: true }
const profile = await mkdtemp(path.join(tmpdir(), 'kettu-sync-hosts-'))
const cipher = { available: async () => false, plainText: () => true }
const peerId = '1'.repeat(32)
const peers = [
  { id: peerId, displayName: 'Desk', connection: { state: 'online' } },
  {
    id: '2'.repeat(32),
    displayName: 'Removed',
    removed: true,
    connection: { state: 'stopped', reason: 'removed' },
  },
  {
    id: '3'.repeat(32),
    displayName: 'Foreign',
    connection: { state: 'stopped', reason: 'other_account' },
  },
  { id: '4'.repeat(32), connection: { state: 'offline' } },
]
const upsert = (itemId, value, scope = domain) => ({ domain: scope, itemId, value })
const remove = (itemId, scope = domain) => ({ domain: scope, itemId })
const prefs = (changes) => upsert('relay-prefs:default', { kind: 'relay_prefs', ...changes })
const relay = {
  kind: 'own_relay',
  id: 'north',
  name: 'North',
  url: 'https://north.example.com',
  pin: null,
  enabled: true,
}
const bookmark = (id, changes = {}) => ({
  kind: 'ssh_bookmark',
  id,
  host: id + '.example.com',
  port: 22,
  username: 'user',
  alias: id,
  note: '',
  groups: ['Group'],
  tier: 'standard',
  signIn: 'credential',
  ...changes,
})
const credential = { kind: 'ssh_credential', id: 'c1', name: 'Team', authType: 'managed_password' }
let ssh, hosting
try {
  const settings = new LiveSettings(profile, 'en')
  await settings.load()
  await settings.bind(async () => {})
  ssh = await LiveSsh.load(profile, {
    cipher,
    sshConfig: {
      home: profile,
      file: path.join(profile, 'no-config'),
      resolve: async () => assert.fail('must not resolve a config path'),
    },
  })
  const ctx = { profile, locale: () => 'en', cloud: () => false, emit() {} }
  hosting = new HostingService(
    ctx,
    {
      connect() {
        assert.fail('must not start an agent')
      },
    },
    { settings, cipher },
  )
  let alive = true
  const assertAlive = () => {
    if (!alive) throw new PreviewError('session_closed')
  }
  const runtime = { profile, settings, ssh, syncNetwork: hosting.syncNetwork.bind(hosting) }
  assert.deepEqual(hostSyncSupport(runtime), enabled)
  const adapter = createHostSyncAdapter(runtime, enabled, assertAlive)
  const apply = async (upserts, deletes = []) => {
    const out = await adapter.applyRemoteChanges({ settings: {}, upserts, deletes })
    return [...out.upserts, ...out.deletes].map((result) => result.status)
  }
  const exported = async () =>
    exportPortableWorkspace(await adapter.readLocalInput(), {
      optionalDomains: { sshBookmarks: true },
    })
  const unavailable = await exported()
  assert.deepEqual(unavailable.unavailableScopes, ['hostsNetwork.hostAliases'])
  assert.equal(unavailable[domain]['relay-prefs:default'].allowLanForwards, false)
  assert.equal((await readdir(profile)).includes('remote'), false)
  let saves = 0
  let writable = true
  const client = {
    list: () => peers,
    setDisplayName(id, name) {
      assert.equal(id, peerId)
      peers[0].displayName = name
      return true
    },
    setHostRelayRoute(id, route) {
      assert.equal(id, peerId)
      peers[0].relayRoute = route
      return true
    },
    options: {
      hosts: {
        flushWritten: async () => {
          saves++
          return writable
        },
      },
    },
  }
  runtime.remoteHub = { client: () => client, start: () => assert.fail('must not start discovery') }
  const original = await exported()
  assert.deepEqual(
    Object.keys(original[domain]).filter((id) => id.startsWith('host-alias:')),
    ['host-alias:' + peerId],
  )
  const alias = (id, options) =>
    upsert('host-alias:' + id, { kind: 'host_alias', hostId: id, ...options })
  assert.deepEqual(
    await apply([
      alias(peers[2].id, { displayName: 'Foreign' }),
      alias(peerId, { relayRoute: 'bad' }),
      alias(peerId, { displayName: 'Lab', relayRoute: 'prefer:official' }),
    ]),
    ['deferred', 'failed', 'applied'],
  )
  assert.equal(saves, 1)
  assert.equal((await exported())[domain]['host-alias:' + peerId].displayName, 'Lab')
  await adapter.restoreBackupState(unavailable, { domains: [domain] })
  assert.equal(peers[0].displayName, 'Lab')
  assert.deepEqual(await apply([], [remove('host-alias:' + peerId)]), ['applied'])
  assert.equal(peers[0].displayName, null)
  assert.equal(peers[0].relayRoute, 'follow')
  writable = false
  assert.deepEqual(await apply([alias(peerId, { displayName: 'Local' })]), ['failed'])
  writable = true
  assert.deepEqual(
    await apply([
      prefs({
        relayRegions: ['tokyo'],
        relayMode: 'auto',
        allowUserForwards: false,
        inboxRequireConfirm: true,
        webhookRelayId: 'north',
        relayOrder: ['community', 'own:north', 'official'],
      }),
      upsert('own-relay:north', relay),
    ]),
    ['applied', 'applied'],
  )
  assert.deepEqual(settings.snapshot().remote.relayOrder, ['community', 'own:north', 'official'])
  assert.equal(settings.snapshot().remote.webhookRelayId, 'north')
  assert.equal(settings.snapshot().remote.allowUserForwards, false)
  assert.equal(settings.snapshot().remote.inbox.requireConfirm, true)
  assert.equal((await readdir(profile)).includes('remote'), false)
  const reopened = new LiveSettings(profile, 'en')
  await reopened.load()
  assert.deepEqual(reopened.snapshot().remote.relayRegions, ['tokyo'])
  assert.equal(reopened.snapshot().remote.webhookRelayId, 'north')
  assert.equal(reopened.snapshot().remote.enabled, false)
  assert.deepEqual(
    await apply([
      prefs({ allowUserForwards: true }),
      prefs({ allowLanForwards: true }),
      prefs({ inboxRequireConfirm: false }),
      prefs({ direct: { enabled: true } }),
      prefs({ relayMode: 'invalid' }),
      upsert('own-relay:north', { ...relay, url: 'https://north.example.com/path?token=invalid' }),
    ]),
    ['deferred', 'deferred', 'deferred', 'failed', 'failed', 'failed'],
  )
  assert.equal(settings.snapshot().remote.allowUserForwards, false)
  const hasKey = createHostSyncAdapter(
    {
      ...runtime,
      syncNetwork: (_keys, transform) =>
        settings.mutate((current) => transform(current, () => true)),
    },
    enabled,
    assertAlive,
  )
  const denied = await hasKey.applyRemoteChanges({
    settings: {},
    deletes: [remove('own-relay:north')],
    upserts: [upsert('own-relay:north', { ...relay, url: 'https://other.example.com' })],
  })
  assert.equal(denied.deletes[0].status, 'deferred')
  assert.equal(denied.upserts[0].status, 'deferred')
  assert.equal(settings.snapshot().remote.ownRelays[0].url, relay.url)
  assert.deepEqual(
    describeHostChange(domain, 'relay-prefs:default', original[domain]['relay-prefs:default']),
    ['relay', 'webhook', 'forward', 'inbox'],
  )
  assert.deepEqual(describeHostChange('optional', 'ssh-bookmark:server', { credentialId: 'c1' }), [
    'ssh',
    'credential',
  ])
  const disabled = createHostSyncAdapter(
    runtime,
    { hostsNetwork: false, sshBookmarks: false },
    assertAlive,
  )
  assert.deepEqual(await disabled.readLocalInput(), {})
  assert.deepEqual(
    await disabled.applyRemoteChanges({
      settings: {},
      upserts: [prefs({ relayMode: 'priority' })],
      deletes: [],
    }),
    { settings: [], upserts: [], deletes: [] },
  )
  assert.equal(settings.snapshot().remote.relayMode, 'auto')

  assert.deepEqual(
    await apply([
      upsert(
        'ssh-bookmark:child',
        bookmark('child', { jumpServerId: 'bastion', credentialId: 'c1' }),
        'optional',
      ),
      upsert('ssh-credential:c1', credential),
      upsert('ssh-bookmark:bastion', bookmark('bastion')),
    ]),
    ['applied', 'applied', 'applied'],
  )
  const saved = await exported()
  assert.deepEqual(saved.optional['ssh-credential:c1'], credential)
  assert.equal(saved[domain]['ssh-bookmark:child'].jumpServerId, 'bastion')
  assert.equal(saved[domain]['ssh-bookmark:child'].credentialId, 'c1')
  assert.equal((await ssh.readSnapshot()).enabled, false)
  assert.equal((await ssh.readSnapshot()).servers.length, 2)
  assert.deepEqual(
    await apply([
      upsert('ssh-bookmark:invalid', bookmark('invalid', { port: 0 })),
      upsert('ssh-credential:c1', { ...credential, password: 'forbidden' }),
      upsert('ssh-bookmark:bastion', bookmark('bastion', { configFile: 'forbidden' })),
      upsert('ssh-bookmark:pending', bookmark('pending', { credentialId: 'unavailable' })),
      upsert('ssh-bookmark:extra', bookmark('extra')),
    ]),
    ['failed', 'failed', 'failed', 'deferred', 'applied'],
  )
  assert.equal(ssh.syncAvailable(), true)
  assert.equal(JSON.stringify(await adapter.readLocalInput()).includes('forbidden'), false)
  await adapter.restoreBackupState(saved, {
    domains: ['optional'],
    optionalDomains: { sshBookmarks: false },
  })
  assert.equal((await ssh.readSnapshot()).servers.length, 3)
  await adapter.restoreBackupState(saved, {
    domains: ['optional'],
    optionalDomains: { sshBookmarks: true },
  })
  assert.equal((await ssh.readSnapshot()).servers.length, 2)
  const optional = createHostSyncAdapter(runtime, sshOnly, assertAlive)
  assert.equal((await optional.readLocalInput()).hostsNetwork, undefined)
  assert.deepEqual(
    await apply([], [remove('ssh-bookmark:child', 'optional'), remove('ssh-credential:c1')]),
    ['applied', 'applied'],
  )
  assert.equal((await ssh.readSnapshot()).credentials.length, 0)
  assert.deepEqual(
    await apply([
      upsert(
        'ssh-bookmark:trusted',
        bookmark('trusted', {
          hostKey: {
            algorithm: 'ssh-ed25519',
            fingerprint: 'SHA256:' + 'A'.repeat(43),
            verifiedAt: 1,
            trustedFile: 'not-local',
          },
        }),
      ),
    ]),
    ['deferred'],
  )
  assert.equal((await exported())[domain]['ssh-bookmark:trusted'].hostKey, undefined)
  assert.deepEqual(await apply([], [remove('own-relay:north')]), ['applied'])
  assert.equal(settings.snapshot().remote.ownRelays.length, 0)
  alive = false
  await assert.rejects(adapter.readLocalInput(), { code: 'session_closed' })
  await assert.rejects(apply([prefs({ relayMode: 'priority' })]), { code: 'session_closed' })
  assert.equal(settings.snapshot().remote.relayMode, 'auto')
  alive = true
  await ssh.close()
  assert.deepEqual(hostSyncSupport(runtime), { hostsNetwork: false, sshBookmarks: false })
  await assert.rejects(adapter.readLocalInput(), { code: 'operation_restricted' })
  console.log('Host sync checks passed.')
} finally {
  await hosting?.close()
  await ssh?.close()
  await rm(profile, { recursive: true, force: true })
}
