// Exercise the actual locked-profile stores with synthetic data and no network calls.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, readFile, writeFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { runnerImport } from './host-import.mjs'

const root = path.resolve(import.meta.dirname, '../../..')
const entry = '\0virtual:sync-secrets-test'
const { module: deps } = await runnerImport(entry, {
  resolve: { alias: { '@shared': path.join(root, 'src/shared') } },
  plugins: [
    {
      name: 'sync-secrets-test',
      resolveId(source) {
        return source === entry ? entry : null
      },
      load(id) {
        if (id !== entry) return null
        return [
          'native/desktop/preview/live-sync-hosts.ts',
          'native/desktop/preview/live-credentials.ts',
          'native/desktop/preview/live-sync-secrets.ts',
          'native/desktop/preview/live-artifact-sharing.ts',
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
  LiveCredentials,
  LiveArtifactSharing,
  createHostSyncAdapter,
  createSecretSyncAdapter,
  secretSyncSupported,
  exportPortableWorkspace,
  PreviewError,
} = deps
const profile = await mkdtemp(path.join(tmpdir(), 'kettu-sync-vault-'))
const mock = 'example-only-' + 'x'.repeat(24)
const events = []
let available = true,
  alive = true,
  ambiguous = false
const cipher = {
  available: async () => available,
  plainText: () => false,
  encrypt: async (value) => Buffer.from(value).reverse(),
  decrypt: async (bytes) => ({
    result: Buffer.from(bytes).reverse().toString(),
    shouldReEncrypt: false,
  }),
}
const ctx = { profile, locale: () => 'en', cloud: () => false, emit: (_id, v) => events.push(v) }
const assertAlive = () => {
  if (!alive) throw new PreviewError('session_closed')
}
const account = {
  sharingAccess: async () => ({
    account: () => null,
    base: 'https://example.invalid',
    withToken: () => assert.fail(),
  }),
  onRelayAccountChange: () => () => {},
}
const sharing = new LiveArtifactSharing(ctx, {
  cipher,
  account: () => account,
  host: { artifacts: async () => [], content: async () => ({ kind: 'not_found' }) },
  fetch: async (url, init) => {
    assert.equal(new URL(url).origin, 'https://api.cloudflare.com')
    assert.equal(init.redirect, 'error')
    assert(!url.includes(mock))
    const choices = [{ id: 'a'.repeat(32), name: 'First' }]
    if (ambiguous) choices.push({ id: 'b'.repeat(32), name: 'Second' })
    const result = url.includes('/workers/subdomain') ? { subdomain: 'fixture' } : choices
    return Response.json({ success: true, result })
  },
})
const domain = 'secrets'
const change = (itemId, value) => ({ domain, itemId, value })
const ids = [
  change('provider-key:studio', {
    kind: 'provider_key',
    providerId: 'studio',
    apiKey: mock,
    addresses: ['https://a.example.com', 'https://b.example.com'],
  }),
  change('mcp-values:local', { kind: 'mcp_values', serverId: 'local', values: { TOKEN: mock } }),
  change('mcp-oauth:local', {
    kind: 'mcp_oauth',
    serverId: 'local',
    state: JSON.stringify({ token: mock }),
  }),
  change('agent-env:codex', { kind: 'agent_env', agentId: 'codex', env: { TOKEN: mock } }),
  change('bot-webhook-secret:abcdefghijklmnop', {
    kind: 'bot_webhook_secret',
    entryId: 'abcdefghijklmnop',
    secret: mock,
  }),
  change('bot-channel-secret:bcc_12345678', {
    kind: 'bot_channel_secret',
    connectionId: 'bcc_12345678',
    values: { app: mock },
  }),
  change('ssh-secret:c1', { kind: 'ssh_secret', credentialId: 'c1', secret: { password: mock } }),
  change('service:own-relay-key:north', {
    kind: 'own_relay_key',
    relayId: 'north',
    accessKey: mock,
  }),
  change('service:cloudflare-token', { kind: 'cloudflare_token', apiToken: mock }),
]
let ssh, hosting, credentials
try {
  const settings = new LiveSettings(profile, 'en')
  await settings.load()
  await settings.bind(async () => {})
  credentials = await LiveCredentials.load({ profile, cipher, servers: () => [] })
  ssh = await LiveSsh.load(profile, {
    cipher,
    sshConfig: {
      home: profile,
      file: path.join(profile, 'disabled-config'),
      resolve: async () => assert.fail(),
    },
  })
  hosting = new HostingService(
    ctx,
    {
      connect() {
        assert.fail()
      },
    },
    { settings, cipher },
  )
  const runtime = {
    profile,
    settings,
    ssh,
    syncNetwork: hosting.syncNetwork.bind(hosting),
    syncRelaySecrets: hosting.syncRelaySecrets.bind(hosting),
    syncMarketSecrets: credentials.syncSecrets.bind(credentials),
    syncCloudflare: sharing.syncCloudflare.bind(sharing),
  }
  assert.equal(secretSyncSupported(runtime), true)
  assert.equal(secretSyncSupported({ ...runtime, syncRelaySecrets: undefined }), false)
  const host = createHostSyncAdapter(
    runtime,
    { hostsNetwork: true, sshBookmarks: false },
    assertAlive,
  )
  const relay = {
    kind: 'own_relay',
    id: 'north',
    name: 'North',
    url: 'https://north.example.com',
    pin: null,
    enabled: false,
  }
  const credential = {
    kind: 'ssh_credential',
    id: 'c1',
    name: 'Team',
    authType: 'managed_password',
  }
  const metadata = await host.applyRemoteChanges({
    settings: {},
    upserts: [
      { domain: 'hosts-network', itemId: 'own-relay:north', value: relay },
      { domain: 'hosts-network', itemId: 'ssh-credential:c1', value: credential },
    ],
    deletes: [],
  })
  assert.deepEqual(
    metadata.upserts.map((v) => v.status),
    ['applied', 'applied'],
  )
  const vault = createSecretSyncAdapter(runtime, assertAlive)
  const apply = (upserts, deletes = []) =>
    vault.applyRemoteChanges({ settings: {}, upserts, deletes })
  const read = async () => exportPortableWorkspace(await vault.readLocalInput(), {}).secrets
  assert.deepEqual(await read(), {})
  const reject = async (entry) => {
    await assert.rejects(apply([ids[0], entry]), { code: 'invalid_request' })
    assert.deepEqual(await read(), {})
  }
  await reject({ ...ids[1], domain: 'optional' })
  await reject({ ...ids[1], itemId: 'mcp-values:other' })
  await reject({ ...ids[1], value: { ...ids[1].value, backupKey: mock } })
  await reject({
    ...ids[1],
    value: { ...ids[1].value, values: JSON.parse('{"__proto__":"fixture"}') },
  })
  await reject(change('provider-key:bad', { kind: 'provider_key', providerId: 'bad', apiKey: {} }))
  await reject(
    change('provider-key:bad-addr', {
      kind: 'provider_key',
      providerId: 'bad-addr',
      apiKey: mock,
      addresses: [''],
    }),
  )
  await reject(
    change('ssh-secret:c1', {
      kind: 'ssh_secret',
      credentialId: 'c1',
      secret: { password: mock, privateKey: mock },
    }),
  )
  await reject(
    change('service:own-relay-key:north', {
      kind: 'own_relay_key',
      relayId: 'south',
      accessKey: mock,
    }),
  )
  await reject(change('service:backup-key', { kind: 'backup_key', key: mock }))
  await reject(ids[0])
  await assert.rejects(vault.restoreBackupState({ secrets: {} }), { code: 'operation_restricted' })
  const wrong = await apply([
    change('ssh-secret:missing', {
      kind: 'ssh_secret',
      credentialId: 'missing',
      secret: { password: mock },
    }),
  ])
  assert.equal(wrong.upserts[0].status, 'deferred')
  ambiguous = true
  assert.equal((await apply([ids.at(-1)])).upserts[0].status, 'deferred')
  ambiguous = false
  const legacyPluginSecret = change('plugin-secret:p0123456789ab', {
    kind: 'plugin_secret',
    pluginId: 'p0123456789ab',
    values: { KEY: mock },
  })
  const legacyUpsert = await apply([legacyPluginSecret])
  assert.deepEqual(
    legacyUpsert.upserts.map((v) => v.status),
    ['applied'],
  )
  assert.deepEqual(await read(), {})
  const legacyDelete = await apply([], [{ domain, itemId: legacyPluginSecret.itemId }])
  assert.deepEqual(
    legacyDelete.deletes.map((v) => v.status),
    ['applied'],
  )
  const writes = await apply(ids)
  assert.deepEqual(
    writes.upserts.map((v) => v.status),
    ids.map(() => 'applied'),
  )
  const actual = await read()
  assert.deepEqual(Object.keys(actual).sort(), ids.map((entry) => entry.itemId).sort())
  for (const entry of ids)
    assert(JSON.stringify(actual[entry.itemId]) === JSON.stringify(entry.value))
  for (const file of [
    'market-keys.json',
    'ssh-secrets.json',
    'remote/relay-access-key.json',
    'published-artifacts.json',
  ]) {
    const saved = await readFile(path.join(profile, file), 'utf8')
    assert(!saved.includes(mock))
  }
  assert(!JSON.stringify([await ssh.readSnapshot(), writes, events]).includes(mock))
  assert.equal(
    (
      await apply([
        change('mcp-oauth:local', { kind: 'mcp_oauth', serverId: 'local', state: 'incomplete' }),
      ])
    ).upserts[0].status,
    'failed',
  )
  assert((await read())['mcp-oauth:local'].state === ids[2].value.state)
  const offline = createSecretSyncAdapter(
    {
      ...runtime,
      ssh: undefined,
      syncMarketSecrets: () => {
        throw new Error(mock)
      },
      syncCloudflare: undefined,
    },
    assertAlive,
  )
  const partial = await offline.readLocalInput()
  assert.deepEqual(partial.unavailableScopes, [
    'secrets.marketKeys',
    'secrets.ssh',
    'secrets.cloudflare',
  ])
  assert(!Object.hasOwn(partial.secretsVault, 'providerKeys'))
  assert.equal(
    (
      await offline.applyRemoteChanges({
        settings: {},
        upserts: [],
        deletes: [{ itemId: ids[0].itemId, domain }],
      })
    ).deletes[0].status,
    'deferred',
  )
  const deletions = await apply(
    [],
    ids.map(({ itemId }) => ({ domain, itemId })),
  )
  assert.deepEqual(
    deletions.deletes.map((v) => v.status),
    ids.map(() => 'applied'),
  )
  assert.deepEqual(await read(), {})
  const moved = await host.applyRemoteChanges({
    settings: {},
    upserts: [
      {
        domain: 'hosts-network',
        itemId: 'own-relay:north',
        value: { ...relay, url: 'https://updated.example.com' },
      },
    ],
    deletes: [],
  })
  assert.equal(moved.upserts[0].status, 'applied')
  assert.equal((await apply([ids[7]])).upserts[0].status, 'deferred')
  available = false
  await assert.rejects(read(), { code: 'request_failed' })
  available = true
  const relayFile = path.join(profile, 'remote/relay-access-key.json')
  await writeFile(relayFile, '{')
  await assert.rejects(read(), { code: 'request_failed' })
  assert((await readFile(relayFile, 'utf8')) === '{')
  alive = false
  await assert.rejects(read(), { code: 'session_closed' })
  await assert.rejects(apply(ids), { code: 'session_closed' })
  console.log('Encrypted sync scope checks passed.')
} finally {
  await sharing.close()
  await hosting?.close()
  await credentials?.close()
  await ssh?.close()
  await rm(profile, { recursive: true, force: true })
}
