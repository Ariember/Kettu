// Run alone with `node native/desktop/preview/live-hosts.test.mjs` or pass the bundled class.
// Mock-only verification: never touches real network, SSH processes, credentials, or user profiles.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'

const SECRET_PAIR_SECRET = Uint8Array.from({ length: 32 }, (_, i) => (i + 17) & 0xff)
const SECRET_HOST_KEY = Uint8Array.from({ length: 32 }, (_, i) => (i + 91) & 0xff)
const SECRET_KEY_FILE = '/Users/dev/.ssh/id_ed25519_canary_prod'
const SECRET_PUBLIC_KEY = 'cHVibGljLWtleS1jYW5hcnktODg0MjEwMTIzNDU2Nzg5MA=='
const SECRET_STDERR = 'stderr: Permission denied (publickey) for root@10.99.88.77 /Users/dev/.ssh'
const SECRET_ACCOUNT = 'acct_canary_secret_991'

const HOST_A = '0123456789abcdef0123456789abcdef'
const HOST_B = 'fedcba9876543210fedcba9876543210'
const HOST_REMOVED = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
const HOST_UNKNOWN = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'

function assertNoSecrets(value, extraSecrets = []) {
  const serialized = JSON.stringify(value)
  for (const marker of [
    SECRET_KEY_FILE,
    SECRET_PUBLIC_KEY,
    SECRET_STDERR,
    SECRET_ACCOUNT,
    'identityFile',
    'publicKey',
    'kettu.sh/pair#',
    '-----BEGIN',
    'detail',
    ...extraSecrets,
  ]) {
    assert.ok(
      !serialized.includes(marker),
      `Projected payload must never contain sensitive marker: ${marker}`,
    )
  }
  return value
}

export async function verifyLiveHosts(HostsService, pairingLink, initialPart) {
  const validLink = pairingLink({
    version: 1,
    hostKey: SECRET_HOST_KEY,
    secret: SECRET_PAIR_SECRET,
    addresses: [{ host: '192.168.1.42', port: 44123 }],
  })
  const secretFragment = validLink.slice(validLink.indexOf('#') + 1)

  const calls = []
  const emitted = []
  const listeners = new Set()
  let startCount = 0
  let closeHubCount = 0
  let failStartOnce = true
  let sshReconnectOutcome = { ok: true }
  let failNextPair = false
  let failNextReconnect = false
  let failNextRemove = false

  const hostRows = new Map([
    [
      HOST_A,
      {
        id: HOST_A,
        name: 'Studio Mac',
        platform: 'darwin',
        online: true,
        state: 'online',
        version: '0.9.4',
        via: 'lan',
      },
    ],
    [
      HOST_B,
      {
        id: HOST_B,
        name: 'Build Box',
        platform: 'linux',
        online: false,
        state: 'offline',
        version: '0.9.3',
        via: 'ssh',
      },
    ],
    [
      HOST_REMOVED,
      {
        id: HOST_REMOVED,
        name: 'Old Laptop',
        platform: 'win32',
        online: false,
        state: 'stopped',
        version: '0.9.1',
      },
    ],
  ])

  const hostDetails = new Map([
    [
      HOST_A,
      {
        id: HOST_A,
        publicKey: SECRET_PUBLIC_KEY,
        name: 'Studio Mac',
        systemName: 'studio-mac.local',
        platform: 'darwin',
        version: '0.9.4',
        addresses: [{ host: '192.168.1.10', port: 44123 }],
        deviceName: 'My Desktop',
        addedAt: 1_700_000_000_000,
        lastOnlineAt: 1_700_000_500_000,
        removed: false,
        account: SECRET_ACCOUNT,
        connection: { state: 'online', address: { host: '192.168.1.10', port: 44123 } },
      },
    ],
    [
      HOST_B,
      {
        id: HOST_B,
        publicKey: SECRET_PUBLIC_KEY,
        name: 'Build Box',
        platform: 'linux',
        version: '0.9.3',
        addresses: [],
        deviceName: 'My Desktop',
        addedAt: 1_700_000_100_000,
        lastOnlineAt: 1_700_000_400_000,
        removed: false,
        ssh: { target: 'dev@build-box', sshPort: 2222, identityFile: SECRET_KEY_FILE, port: 41200 },
        connection: { state: 'offline' },
      },
    ],
    [
      HOST_REMOVED,
      {
        id: HOST_REMOVED,
        publicKey: SECRET_PUBLIC_KEY,
        name: 'Old Laptop',
        platform: 'win32',
        version: '0.9.1',
        addresses: [],
        deviceName: 'My Desktop',
        addedAt: 1_700_000_050_000,
        lastOnlineAt: null,
        removed: true,
        connection: { state: 'stopped', reason: 'removed' },
      },
    ],
  ])

  const emitHub = (event) => {
    for (const listener of [...listeners]) listener(event)
  }

  const fakeClient = {
    statusOf(id) {
      return hostDetails.get(id) ?? null
    },
    pair(pairId, payload, model) {
      if (failNextPair) {
        failNextPair = false
        throw new Error(`pair boom: ${SECRET_STDERR}`)
      }
      calls.push({ op: 'pair', pairId, model, hasSecret: payload.secret.length === 32 })
      emitHub({ type: 'pairing', pairId, state: { state: 'connecting' } })
    },
    addSsh(pairId, address, model) {
      calls.push({ op: 'addSsh', pairId, address, model })
      emitHub({ type: 'pairing', pairId, state: { state: 'ssh', step: 'connecting' } })
    },
    closePairing(pairId) {
      calls.push({ op: 'closePairing', pairId })
    },
    async reconnect(id) {
      if (failNextReconnect) {
        failNextReconnect = false
        throw new Error(`reconnect boom: ${SECRET_STDERR}`)
      }
      calls.push({ op: 'reconnect', id })
    },
    async manageSsh(id, action) {
      calls.push({ op: 'manageSsh', id, action })
      return sshReconnectOutcome
    },
    async remove(id) {
      if (failNextRemove) {
        failNextRemove = false
        return false
      }
      calls.push({ op: 'remove', id })
      const existed = hostRows.delete(id)
      hostDetails.delete(id)
      return existed
    },
  }

  const fakeHub = {
    settingsGeneration() {
      return null
    },
    async start() {
      startCount++
      if (failStartOnce) {
        failStartOnce = false
        throw new Error(`keychain error: ${SECRET_STDERR}`)
      }
    },
    list() {
      return [...hostRows.values()]
    },
    client() {
      return fakeClient
    },
    port() {
      throw new Error('HostsService must not call hub.port()')
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    async close() {
      closeHubCount++
    },
  }

  const ctx = {
    profile: 'test-profile',
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      emitted.push({ id, data })
    },
  }

  let token = 0
  const service = new HostsService(ctx, fakeHub)

  // 1. Lazy start: constructor must not start RemoteHub.
  assert.equal(startCount, 0)
  assert.equal(listeners.size, 0)

  // 2. Start failure surfaces safe error code without leaking raw error text, and allows retry.
  await assert.rejects(() => service.handle(0, ++token, { action: 'list' }), {
    name: 'PreviewError',
    code: 'host_start_failed',
  })
  assert.equal(startCount, 1)

  // 2b. Remove/reconnect before any snapshot is shown must be rejected.
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: HOST_A,
        confirmed: true,
        expectedRevision: 1,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(() => service.handle(0, ++token, { action: 'reconnect', hostId: HOST_A }), {
    name: 'PreviewError',
    code: 'not_found',
  })

  // 3. Successful lazy list starts hub once and returns sanitized host snapshot.
  const initial = assertNoSecrets(await service.handle(0, ++token, { action: 'list' }), [
    validLink,
    secretFragment,
  ])
  assert.equal(startCount, 2)
  assert.equal(listeners.size, 1)
  assert.equal(initial.revision, 1)
  assert.equal(initial.pairing, null)
  assert.deepEqual(initial.identity, {
    plainTextKey: false,
    keyFailed: false,
    degraded: false,
  })
  assert.equal(initial.hosts.length, 3)
  assert.equal(initial.hosts[0].id, HOST_A)
  assert.equal(initial.hosts[0].online, true)
  assert.equal(initial.hosts[0].isSsh, false)
  assert.deepEqual(initial.hosts[0].directAddresses, ['192.168.1.10:44123'])
  assert.equal(initial.hosts[0].addedAt, 1_700_000_000_000)
  assert.equal(initial.hosts[1].sshPort, 2222)
  assert.equal(initial.hosts[1].directAddresses, undefined)
  assert.equal(initial.hosts[0].systemName, 'studio-mac.local')
  assert.equal(initial.hosts[1].id, HOST_B)
  assert.equal(initial.hosts[1].isSsh, true)
  assert.equal(initial.hosts[1].sshTarget, 'dev@build-box')
  assert.equal(initial.hosts[1].sshHasIdentityFile, true)
  assert.equal(initial.hosts[1].sshStartup, 'on_launch')
  assert.equal(initial.hosts[1].sshIdleTimeoutMinutes, 0)
  assert.equal(initial.hosts[2].stopReason, 'removed')

  // Expose this device-only preference just for profiles with SSH hosts.
  {
    let snapshot = { remote: { autoUpdateSshDaemons: false, relayPreference: 'auto' } }
    const settings = {
      snapshot: () => snapshot,
      mutate: async (change) => {
        snapshot = change(snapshot)
      },
    }
    const hub = { ...fakeHub, async start() {}, subscribe: () => () => {} }
    const targets = new HostsService(ctx, hub, undefined, settings)
    const send = (data, id = 0) => targets.handle(id, ++token, data)
    const old = await send({ action: 'list' })
    assert.equal(old.autoUpdateSshDaemons, false)
    const action = { action: 'sshAutoUpdate', expectedRevision: old.revision, enabled: true }
    await assert.rejects(() => send(action, 1), { code: 'invalid_session_id' })
    await assert.rejects(() => send({ ...action, enabled: 1 }), { code: 'invalid_request' })
    await assert.rejects(() => send({ ...action, extra: true }), { code: 'unexpected_field' })
    const on = await send(action)
    assert.equal(on.autoUpdateSshDaemons, true)
    assert.equal(snapshot.remote.autoUpdateSshDaemons, true)
    assert.equal(snapshot.remote.relayPreference, 'auto')
    await assert.rejects(() => send({ ...action, enabled: false }), { code: 'conflict' })
    assert.equal(
      (await send({ ...action, expectedRevision: on.revision, enabled: false }))
        .autoUpdateSshDaemons,
      false,
    )
    const local = new HostsService(
      ctx,
      { ...hub, list: () => [hostRows.get(HOST_A)] },
      undefined,
      settings,
    )
    const without = await local.handle(0, ++token, { action: 'list' })
    assert.equal(without.autoUpdateSshDaemons, undefined)
    await assert.rejects(
      () => local.handle(0, ++token, { ...action, expectedRevision: without.revision }),
      { code: 'operation_restricted' },
    )
    await targets.close()
    await local.close()
  }

  // Address changes and relay choices are made locally, against the displayed list.
  {
    const peer = {
      ...hostDetails.get(HOST_A),
      relay: {
        id: 'host',
        urls: ['https://relay.kettu.sh'],
        groups: ['official', 'community'],
        policy: { mode: 'priority', order: ['official', 'community'] },
      },
    }
    let writes = 0
    let persisted = true
    const client = {
      ...fakeClient,
      statusOf: (id) => (id === HOST_A ? peer : fakeClient.statusOf(id)),
      setAddresses(id, addresses) {
        assert.equal(id, HOST_A)
        peer.addresses = addresses
        return true
      },
      setHostRelayRoute(id, next) {
        assert.equal(id, HOST_A)
        peer.relayRoute = next
        return true
      },
      options: {
        hosts: {
          async flushWritten() {
            writes++
            return persisted
          },
        },
      },
    }
    const store = new HostsService(ctx, {
      ...fakeHub,
      async start() {},
      subscribe: () => () => {},
      client: () => client,
    })
    const send = (data, id = 0) => store.handle(id, ++token, data)
    let shown = assertNoSecrets(await send({ action: 'list' }))
    assert.equal(shown.hosts[0].routes.chain.length, 2)
    const action = (selection, overrides = {}, id = 0) =>
      send(
        {
          action: 'hostAddresses',
          hostId: HOST_A,
          expectedRevision: shown.revision,
          selection,
          ...overrides,
        },
        id,
      )
    await assert.rejects(() => action([], {}, 1), { code: 'invalid_session_id' })
    await assert.rejects(() => action(['box:4', 'BOX:4']), { code: 'invalid_request' })
    await assert.rejects(() => action([]), { code: 'invalid_request' })
    await assert.rejects(() => action(['box:70000']), { code: 'invalid_request' })
    await assert.rejects(() => action(['https://example.com:80']), { code: 'invalid_request' })
    await assert.rejects(() => action(['::1:5']), { code: 'invalid_request' })
    await assert.rejects(() => action(Array(65).fill('box:4')), { code: 'invalid_request' })
    await assert.rejects(() => action([], { hostId: HOST_B }), { code: 'operation_restricted' })
    await assert.rejects(() => action([], { hostId: HOST_REMOVED }), {
      code: 'operation_restricted',
    })
    await assert.rejects(() => action({ host: 'box', port: 80 }), { code: 'invalid_request' })
    await assert.rejects(
      () => action('prefer:own:https://elsewhere.invalid', { action: 'hostRoute' }),
      { code: 'invalid_request' },
    )
    await assert.rejects(() => action(2, { action: 'hostRoute' }), { code: 'invalid_request' })
    assert.equal(writes, 0)
    const old = shown.revision
    shown = assertNoSecrets(await action(['box:5000', '[2001:db8::2]:443']))
    assert.deepEqual(shown.hosts[0].directAddresses, ['box:5000', '[2001:db8::2]:443'])
    await assert.rejects(() => action([], { expectedRevision: old }), { code: 'conflict' })
    shown = assertNoSecrets(await action(1, { action: 'hostRoute' }))
    assert.equal(peer.relayRoute, 'prefer:community')
    assert.equal(shown.hosts[0].routes.mode, 'prefer')
    assert.equal(shown.hosts[0].routes.chain[1].preferred, true)
    shown = assertNoSecrets(await action('auto', { action: 'hostRoute' }))
    assert.equal(shown.hosts[0].routes.mode, 'auto')
    shown = assertNoSecrets(await action('follow', { action: 'hostRoute' }))
    assert.equal(shown.hosts[0].routes.mode, 'follow')
    assert.equal(writes, 4)
    peer.addresses = []
    await assert.rejects(() => action(['other:1']), { code: 'conflict' })
    shown = assertNoSecrets(await send({ action: 'refresh' }))
    persisted = false
    await assert.rejects(() => action(['other:2']), { code: 'request_failed' })
    assert.equal(writes, 5)
    await store.close()
  }

  // Rename the host itself, without changing the name of the connecting device.
  {
    let generation = 9
    const writes = []
    let details = { ...hostDetails.get(HOST_A), displayName: 'Legacy alias' }
    const deviceRenames = []
    let drift = false
    const renamed = new HostsService(ctx, {
      ...fakeHub,
      async start() {},
      subscribe() {
        return () => {}
      },
      settingsGeneration() {
        return generation
      },
      settingsPort(id) {
        assert.equal(id, HOST_A)
        return {
          generation,
          async update(patch) {
            writes.push(patch)
            if (drift) generation++
            details = { ...details, name: patch.remote.name ?? details.systemName }
            return { remote: patch.remote }
          },
        }
      },
      client: () => ({
        ...fakeClient,
        statusOf: (id) => (id === HOST_A ? details : hostDetails.get(id)),
        rename(id, value) {
          deviceRenames.push([id, value])
          return true
        },
        setDisplayName(id, name) {
          assert.equal(id, HOST_A)
          assert.equal(name, null)
          delete details.displayName
          return true
        },
      }),
    })
    const send = (data, id = 0) => renamed.handle(id, ++token, data)
    let before = await send({ action: 'list' })
    assert.equal(before.hosts[0].name, 'Legacy alias')
    const request = (extra = {}, id = 0) =>
      send(
        {
          action: 'rename',
          hostId: HOST_A,
          generation: 9,
          expectedRevision: before.revision,
          name: 'Studio',
          ...extra,
        },
        id,
      )
    await assert.rejects(() => request({}, 1), { code: 'invalid_session_id' })
    await assert.rejects(() => request({ hostId: HOST_UNKNOWN }), { code: 'operation_restricted' })
    await assert.rejects(() => request({ generation: 1 }), { code: 'conflict' })
    await assert.rejects(() => request({ expectedRevision: 2 }), { code: 'conflict' })
    await assert.rejects(() => request({ name: 'x'.repeat(65) }), { code: 'invalid_request' })
    await assert.rejects(() => request({ name: 'a\nb' }), { code: 'invalid_request' })
    await assert.rejects(() => request({ patch: {} }), { code: 'unexpected_field' })
    assert.deepEqual(writes, [])
    before = assertNoSecrets(await request())
    assert.equal(before.hosts[0].name, 'Studio')
    assert.equal(details.displayName, undefined)
    assert.equal(details.deviceName, 'My Desktop')
    before = assertNoSecrets(await request({ name: '' }))
    assert.equal(before.hosts[0].name, 'studio-mac.local')
    assert.deepEqual(writes, [{ remote: { name: 'Studio' } }, { remote: { name: null } }])
    await assert.rejects(() => request({ action: 'renameDevice', name: '' }), {
      code: 'invalid_request',
    })
    before = assertNoSecrets(await request({ action: 'renameDevice', name: 'Laptop' }))
    assert.equal(before.hosts[0].deviceName, 'My Desktop')
    assert.deepEqual(deviceRenames, [[HOST_A, 'Laptop']])
    drift = true
    await assert.rejects(() => request(), { code: 'session_closed' })
    await assert.rejects(() => request(), { code: 'conflict' })
    assert.equal(writes.length, 3)
    await renamed.close()
  }

  // A selected computer is a narrow, generation-bound settings scope. The
  // ordinary host list and the remote workspace must keep their own contracts.
  {
    let generation = 5
    let obsolete = false
    const writes = []
    const part = {
      ...structuredClone(initialPart),
      general: {
        ...initialPart.general,
        sessionTitles: false,
        promptSuggestions: false,
        agentPasswords: false,
        defaultAgent: null,
      },
      disabledAgents: [],
      workflow: { ...initialPart.workflow, enabled: true, maxWorkingSteps: 2 },
      remote: {
        ...initialPart.remote,
        enabled: false,
        name: null,
        direct: { enabled: false },
        preventSleep: 'off',
      },
      agentProxies: { private: SECRET_ACCOUNT },
      proxy: { url: SECRET_KEY_FILE },
    }
    const invalidReply = new Map()
    const memories = {
      enabled: true,
      botEnabled: false,
      providers: { defaultBackend: 'built-in' },
      notes: [SECRET_KEY_FILE],
    }
    const workflows = {
      suggest: true,
      agents: [{ agentId: 'codex', allowed: true, byDefault: true }],
      autoModelPool: null,
    }
    const otherWrites = []
    const running = [{ agentId: 'codex', status: 'running', title: SECRET_ACCOUNT }]
    const scoped = new HostsService(ctx, {
      ...fakeHub,
      async start() {},
      subscribe() {
        return () => {}
      },
      updatesPort(hostId) {
        assert.equal(hostId, HOST_A)
        return { generation, info: async () => ({ computerUse: true, system: 'Windows 11 x64' }) }
      },
      settingsPort(hostId) {
        assert.equal(hostId, HOST_A)
        return {
          generation,
          async get() {
            if (obsolete) generation++
            return structuredClone(part)
          },
          async update(patch) {
            writes.push(patch)
            for (const [key, value] of Object.entries(patch)) {
              if (Array.isArray(value)) part[key] = value
              else Object.assign(part[key], value)
            }
            return structuredClone(part)
          },
        }
      },
      port(hostId) {
        assert.equal(hostId, HOST_A)
        return {
          async request(method, params) {
            if (invalidReply.has(method)) return invalidReply.get(method)
            if (method === 'git.tools')
              return { git: { found: true, version: '2.48.1' }, gh: { state: 'signed-out' } }
            if (method === 'bots.list')
              return { bots: [{ name: 'Helper', agentId: 'demo', token: SECRET_ACCOUNT }] }
            if (method === 'agents.list')
              return [
                {
                  id: 'codex',
                  name: 'Default',
                  disabled: part.disabledAgents.includes('codex'),
                  harnessName: 'Codex',
                  harnessId: 'codex',
                  version: '1.0',
                  account: SECRET_ACCOUNT,
                },
              ]
            if (method === 'memory.overview') return structuredClone(memories)
            if (method === 'memory.setEnabled' || method === 'memory.setBotEnabled') {
              otherWrites.push([method, params])
              memories[method === 'memory.setEnabled' ? 'enabled' : 'botEnabled'] = params.enabled
              return
            }
            if (method === 'workflows.settings') return structuredClone(workflows)
            if (method === 'sessions.list') {
              assert.deepEqual(params, { excludeArchived: true })
              return [
                ...running,
                { agentId: 'codex', status: 'idle' },
                { agentId: 'claude-code', status: 'running' },
              ]
            }
            if (method === 'workflows.setSettings') {
              otherWrites.push([method, params])
              if (params.suggest !== undefined) workflows.suggest = params.suggest
              if (params.autoPick !== undefined) workflows.agents[0].allowed = params.autoPick.codex
              return structuredClone(workflows)
            }
            if (method === 'roles.list')
              return { roles: [{ title: 'Reviewer', body: SECRET_ACCOUNT }] }
            if (method === 'usage.status')
              return { logs: [{ agentId: 'claude', rows: 6, dir: SECRET_KEY_FILE }] }
            if (method === 'sessions.archivedStats') return { topLevel: 7 }
            assert.equal(method, 'providers.list')
            return [
              {
                name: 'My provider',
                kind: 'openai',
                headers: { Authorization: SECRET_ACCOUNT },
                endpoints: { url: SECRET_KEY_FILE },
              },
            ]
          },
        }
      },
    })
    const read = { action: 'hostSettings', hostId: HOST_A, section: 'workflows' }
    const send = (data, id = 0) => scoped.handle(id, ++token, data)
    const refused = { name: 'PreviewError', code: 'operation_restricted' }
    const filePage = { action: 'hostFiles', hostId: HOST_A, generation, page: 1, op: 'dismiss' }
    await assert.rejects(() => send(filePage), refused)
    await assert.rejects(() => send(read), refused)
    await send({ action: 'list' })
    await assert.rejects(() => send(filePage, 1), { code: 'invalid_session_id' })
    await assert.rejects(() => send({ ...filePage, hostId: HOST_UNKNOWN }), refused)
    assert.deepEqual(await send(filePage), { kind: 'closed', hostId: HOST_A, generation, page: 1 })
    await assert.rejects(() => send({ ...filePage, op: 'open' }), { code: 'session_closed' })
    await assert.rejects(() => send({ ...read, hostId: HOST_UNKNOWN }), refused)
    await assert.rejects(() => send(read, 1), { code: 'invalid_session_id' })
    await assert.rejects(() => send({ ...read, method: 'settings.get' }), {
      code: 'unexpected_field',
    })
    for (const section of ['general', 'appearance', 'usage']) {
      await assert.rejects(() => send({ ...read, section }), { code: 'invalid_request' })
    }
    const shown = assertNoSecrets(await send(read))
    assert.equal(shown.generation, 5)
    assert.equal(shown.fields.find((field) => field.key === 'agents.workflow-enabled').value, true)
    assert.equal(
      shown.fields.some((field) => field.key.startsWith('agents.bots-')),
      false,
    )
    const edit = { generation, key: 'agents.workflow-enabled', before: true, value: false }
    const change = (overrides) => send({ ...read, edit: { ...edit, ...overrides } })
    await assert.rejects(() => change({ generation: 4 }), refused)
    await assert.rejects(() => change({ before: false }), refused)
    await assert.rejects(() => change({ key: 'remote.remote' }), refused)
    await assert.rejects(() => change({ value: 1 }), { code: 'invalid_request' })
    await assert.rejects(() => change({ key: 'agents.workflow-steps', before: 2, value: 13 }), {
      code: 'invalid_request',
    })
    await assert.rejects(() => change({ patch: { remote: { enabled: true } } }), {
      code: 'unexpected_field',
    })
    await assert.rejects(
      () =>
        send({
          ...read,
          section: 'remote',
          edit: { ...edit, key: 'remote.remote', before: false, value: true },
        }),
      refused,
    )
    assert.deepEqual(writes, [])
    const saved = assertNoSecrets(await change({}))
    assert.equal(saved.fields.find((field) => field.key === 'agents.workflow-enabled').value, false)
    assert.deepEqual(writes, [{ workflow: { enabled: false } }])
    const providers = assertNoSecrets(await send({ ...read, section: 'providers' }))
    assert.deepEqual(providers.fields, [
      { key: 'providers.list', label: 'My provider', value: 'openai' },
    ])
    for (const section of [
      'remote',
      'agents',
      'harnesses',
      'roles',
      'memory',
      'workflows',
      'bots',
      'devtools',
      'permissions',
      'artifacts',
      'storage',
      'advanced',
    ]) {
      const snapshot = await send({ ...read, section })
      if (section === 'remote') {
        assert.equal(snapshot.fields.find((f) => f.key === 'remote.direct')?.value, false)
        assert.equal(
          snapshot.fields.some((f) =>
            ['remote.direct-web', 'remote.direct-port', 'remote.direct-listen'].includes(f.key),
          ),
          false,
        )
      }
      if (section === 'bots') {
        assert.equal(
          snapshot.fields.some((f) => f.key.startsWith('agents.workflow-')),
          false,
        )
        assert.deepEqual(
          snapshot.fields.find((f) => f.key === 'agents.bots-manage'),
          {
            key: 'agents.bots-manage',
            label: 'Helper',
            value: 'demo',
          },
        )
      }
      if (section === 'storage') {
        assert.equal(snapshot.fields.find((f) => f.key === 'storage.archived')?.value, 7)
        assert.deepEqual(
          snapshot.fields.find((f) => f.key === 'usage.logs'),
          {
            key: 'usage.logs',
            label: 'claude',
            value: 6,
          },
        )
      }
      if (section === 'devtools') {
        assert.equal(snapshot.fields.find((f) => f.key === 'git.git')?.display, '2.48.1')
        assert.equal(snapshot.fields.find((f) => f.key === 'git.gh')?.value, 'signed-out')
        assert.equal(snapshot.fields.find((f) => f.key === 'terminal.shell')?.value, 'windows')
      }
      if (section === 'permissions') {
        assert.deepEqual(
          snapshot.fields.find((f) => f.key === 'computer-use.allowed-apps'),
          { key: 'computer-use.allowed-apps', value: false, editable: false },
        )
      }
      if (section === 'advanced') {
        // This catalog ID includes "detail". Require the entire fixed shape.
        assert.deepEqual(snapshot, {
          hostId: HOST_A,
          generation,
          section,
          fields: [{ key: 'advanced.detailed-records', value: false }],
        })
      } else assertNoSecrets(snapshot)
      assert.equal(snapshot.section, section)
      assert.ok(snapshot.fields.length > 0, 'empty section: ' + section)
    }
    // Remote direct.web / direct.port / direct.listen project read-only when direct is active.
    const savedRemote = structuredClone(part.remote)
    part.remote.direct = {
      enabled: true,
      web: true,
      port: 47821,
      addresses: [],
      listen: [{ interface: 'en0' }, { interface: 'wg0', family: 'ipv4' }, { address: '10.0.0.5' }],
    }
    const directPicked = assertNoSecrets(await send({ ...read, section: 'remote' }))
    assert.deepEqual(
      directPicked.fields.find((f) => f.key === 'remote.direct-web'),
      { key: 'remote.direct-web', value: true, editable: false },
    )
    assert.deepEqual(
      directPicked.fields.find((f) => f.key === 'remote.direct-port'),
      { key: 'remote.direct-port', value: '47821', display: '47821', editable: false },
    )
    assert.deepEqual(
      directPicked.fields.find((f) => f.key === 'remote.direct-listen'),
      {
        key: 'remote.direct-listen',
        value: 'picked',
        display: 'en0, wg0/ipv4, 10.0.0.5',
        editable: false,
      },
    )
    await assert.rejects(
      () =>
        send({
          ...read,
          section: 'remote',
          edit: { generation, key: 'remote.direct-web', before: true, value: false },
        }),
      refused,
    )
    part.remote.direct = { enabled: true, web: false, port: null, addresses: [], listen: [] }
    const directNone = assertNoSecrets(await send({ ...read, section: 'remote' }))
    assert.deepEqual(
      directNone.fields.find((f) => f.key === 'remote.direct-web'),
      { key: 'remote.direct-web', value: false, editable: false },
    )
    assert.deepEqual(
      directNone.fields.find((f) => f.key === 'remote.direct-port'),
      { key: 'remote.direct-port', value: 'unset', editable: false },
    )
    assert.deepEqual(
      directNone.fields.find((f) => f.key === 'remote.direct-listen'),
      { key: 'remote.direct-listen', value: 'none', editable: false },
    )
    // Older host omitting web and listen with no relay holds direct active and defaults to web=false, listen=all.
    part.remote.relay = false
    part.remote.ownRelayEnabled = false
    part.remote.direct = { enabled: false, port: 47821, addresses: [] }
    const directLegacy = assertNoSecrets(await send({ ...read, section: 'remote' }))
    assert.deepEqual(
      directLegacy.fields.find((f) => f.key === 'remote.direct-web'),
      { key: 'remote.direct-web', value: false, editable: false },
    )
    assert.deepEqual(
      directLegacy.fields.find((f) => f.key === 'remote.direct-listen'),
      { key: 'remote.direct-listen', value: 'all', editable: false },
    )
    part.remote = savedRemote
    for (const [section, method, payload] of [
      ['memory', 'memory.overview', { enabled: { raw: SECRET_ACCOUNT } }],
      ['storage', 'sessions.archivedStats', { topLevel: { raw: SECRET_KEY_FILE } }],
      ['storage', 'usage.status', { logs: [{ agentId: 'codex', rows: { raw: SECRET_KEY_FILE } }] }],
      ['storage', 'usage.status', { logs: [{ agentId: 'codex', rows: -1 }] }],
      ['roles', 'roles.list', { roles: [{ title: { raw: SECRET_ACCOUNT } }] }],
      ['agents', 'agents.list', [{ name: 'Codex', disabled: 'no' }]],
    ]) {
      invalidReply.set(method, payload)
      await assert.rejects(() => send({ ...read, section }), {
        name: 'PreviewError',
        code: 'request_failed',
      })
      invalidReply.clear()
    }
    const cap = { generation, key: 'agents.bots-max-concurrent', before: null, value: 5 }
    const readBots = { ...read, section: 'bots' }
    await assert.rejects(() => send({ ...read, edit: cap }), refused)
    await assert.rejects(() => send({ ...readBots, edit }), refused)
    await assert.rejects(() => send({ ...readBots, edit: { ...cap, value: 51 } }), {
      code: 'invalid_request',
    })
    const updated = assertNoSecrets(await send({ ...readBots, edit: cap }))
    assert.equal(updated.fields.find((field) => field.key === cap.key).value, 5)
    await send({ ...readBots, edit: { ...cap, before: 5, value: null } })
    await send({
      ...readBots,
      edit: { generation, key: 'agents.bots-allow-handoff', before: true, value: false },
    })
    assert.deepEqual(writes.slice(1), [
      { bots: { maxConcurrent: 5 } },
      { bots: { maxConcurrent: null } },
      { bots: { allowAgentHandoff: false } },
    ])
    delete part.bots
    const older = await send(readBots)
    assert.equal(
      older.fields.some((field) => field.key === cap.key && field.editable),
      false,
    )
    await assert.rejects(() => send({ ...readBots, edit: cap }), refused)
    const update = (section, key, before, value, extra = {}) =>
      send({ ...read, section, edit: { generation, key, before, value, ...extra } })
    const agents = assertNoSecrets(await send({ ...read, section: 'agents' }))
    const menu = agents.fields.find((f) => f.key === 'general.default-agent')
    assert.equal(menu.editable, true)
    assert.equal(menu.value, 'last')
    assert.deepEqual(
      menu.choices.map((c) => c.value),
      ['last', null, 'codex'],
    )
    await assert.rejects(update('agents', 'general.default-agent', 'last', 'claude-code'), refused)
    await assert.rejects(update('agents', 'general.default-agent', null, 'codex'), refused)
    await assert.rejects(
      update('agents', 'agents.agents', true, false, { item: 'missing-account' }),
      refused,
    )
    await assert.rejects(update('memory', 'memory.enabled', false, true), refused)
    await assert.rejects(
      update('workflows', 'agents.workflow-auto', true, false, { item: 'claude-code' }),
      refused,
    )
    await assert.rejects(
      update('workflows', 'agents.workflow-suggest', true, false, { item: 'codex' }),
      { code: 'unexpected_field' },
    )
    assert.deepEqual(otherWrites, [])
    assert.equal(writes.length, 4)
    const defaulted = assertNoSecrets(
      await update('agents', 'general.default-agent', 'last', 'codex'),
    )
    assert.equal(defaulted.fields.find((f) => f.key === menu.key).value, 'codex')
    const askEach = assertNoSecrets(await update('agents', menu.key, 'codex', null))
    assert.equal(askEach.fields.find((f) => f.key === menu.key).value, null)
    const lastUsed = assertNoSecrets(await update('agents', menu.key, null, 'last'))
    assert.equal(lastUsed.fields.find((f) => f.key === menu.key).value, 'last')
    const disable = (extra = {}) =>
      update('agents', 'agents.agents', true, false, { item: 'codex', ...extra })
    assert.deepEqual(assertNoSecrets(await disable()).confirmDisable, { item: 'codex', running: 1 })
    await assert.rejects(disable({ confirmedRunning: 0 }), { code: 'invalid_request' })
    running.push({ agentId: 'codex', status: 'awaiting_permission', title: SECRET_ACCOUNT })
    assert.deepEqual(assertNoSecrets(await disable({ confirmedRunning: 1 })).confirmDisable, {
      item: 'codex',
      running: 2,
    })
    assert.equal(writes.length, 7)
    const disabled = assertNoSecrets(await disable({ confirmedRunning: 2 }))
    assert.deepEqual(
      disabled.fields.find((f) => f.key === menu.key).choices.map((c) => c.value),
      ['last', null],
    )
    assert.equal(disabled.fields.find((f) => f.item === 'codex').value, false)
    await assert.rejects(update('agents', menu.key, 'last', 'codex'), refused)
    await update('agents', 'agents.agents', false, true, { item: 'codex' })
    assert.deepEqual(writes.slice(4), [
      { general: { defaultAgent: 'codex' } },
      { general: { defaultAgent: null, defaultAgentUnset: 'ask' } },
      { general: { defaultAgent: null, defaultAgentUnset: 'last' } },
      { disabledAgents: ['codex'] },
      { disabledAgents: [] },
    ])
    delete part.general.defaultAgentUnset
    const olderUnset = assertNoSecrets(await send({ ...read, section: 'agents' }))
    const olderMenu = olderUnset.fields.find((f) => f.key === menu.key)
    assert.equal(olderMenu.value, null)
    assert.deepEqual(
      olderMenu.choices.map((c) => c.value),
      [null, 'codex'],
    )
    await assert.rejects(update('agents', menu.key, null, 'last'), refused)
    await update('agents', menu.key, null, 'codex')
    await update('agents', menu.key, 'codex', null)
    assert.deepEqual(writes.slice(9), [
      { general: { defaultAgent: 'codex' } },
      { general: { defaultAgent: null } },
    ])
    delete part.general.defaultAgent
    const legacyAgents = await send({ ...read, section: 'agents' })
    assert.equal(
      legacyAgents.fields.some((f) => f.key === menu.key),
      false,
    )
    await assert.rejects(update('agents', menu.key, null, 'codex'), refused)
    assertNoSecrets(await update('workflows', 'agents.workflow-suggest', true, false))
    const picking = assertNoSecrets(
      await update('workflows', 'agents.workflow-auto', true, false, { item: 'codex' }),
    )
    assert.equal(picking.fields.find((f) => f.item === 'codex').value, false)
    const held = assertNoSecrets(await update('memory', 'memory.enabled', true, false))
    assert.equal(held.fields.find((f) => f.key === 'memory.enabled').value, false)
    const botMemory = assertNoSecrets(await update('memory', 'memory.botEnabled', false, true))
    assert.equal(botMemory.fields.find((f) => f.key === 'memory.botEnabled').value, true)
    assert.deepEqual(otherWrites, [
      ['workflows.setSettings', { suggest: false }],
      ['workflows.setSettings', { autoPick: { codex: false } }],
      ['memory.setEnabled', { enabled: false }],
      ['memory.setBotEnabled', { enabled: true }],
    ])
    delete memories.botEnabled
    await assert.rejects(update('memory', 'memory.botEnabled', false, true), refused)
    assert.equal(writes.length, 11)

    // The mode is local to one installed agent. Its private fallback order stays on the host.
    const to = [{ agent: 'claude-code', model: 'private-model-id' }]
    part.atLimit = { codex: { mode: 'wait', to } }
    const readAgents = () => send({ ...read, section: 'agents' })
    const rule = (await readAgents()).fields.find((f) => f.key === 'agents.at-limit')
    assert.equal(rule.item, 'codex')
    assert.equal(rule.value, 'wait')
    assert.deepEqual(
      rule.choices.map((o) => o.value),
      ['wait', 'swap', 'stop'],
    )
    assert.equal(JSON.stringify(rule).includes('private-model-id'), false)
    const setRule = (mode, item = 'codex') =>
      update('agents', 'agents.at-limit', 'wait', mode, { item })
    part.disabledAgents = ['codex']
    assert.equal(
      (await readAgents()).fields.some((f) => f.key === rule.key && f.item === 'codex'),
      false,
    )
    await assert.rejects(setRule('stop'), refused)
    part.disabledAgents = []
    await assert.rejects(setRule('invented'), { code: 'invalid_request' })
    await assert.rejects(setRule('stop', 'claude-code'), refused)
    await assert.rejects(update('agents', 'agents.at-limit', 'wait', 'stop'), {
      code: 'unexpected_field',
    })
    const savedRule = assertNoSecrets(await setRule('stop'))
    assert.equal(savedRule.fields.find((f) => f.key === rule.key).value, 'stop')
    assert.deepEqual(writes.at(-1), { atLimit: { codex: { mode: 'stop', to } } })
    await assert.rejects(setRule('swap'), refused)
    delete part.atLimit
    assert.equal(
      (await readAgents()).fields.some((f) => f.key === rule.key),
      false,
    )
    await assert.rejects(setRule('stop'), refused)
    part.general.toolLoopAbortCap = null
    part.idleSessions = { ...part.idleSessions, compact: true, compactLeadMinutes: 5 }
    await assert.rejects(update('agents', 'general.tool-loop-abort-cap', null, 7), {
      code: 'invalid_request',
    })
    await update('agents', 'general.tool-loop-abort-cap', null, 8)
    await update('agents', 'agents.idle-compact-lead-minutes', 5, 10)
    assert.deepEqual(writes.slice(12), [
      { general: { toolLoopAbortCap: 8 } },
      { idleSessions: { compactLeadMinutes: 10 } },
    ])
    delete part.idleSessions.compactLeadMinutes
    await assert.rejects(update('agents', 'agents.idle-compact-lead-minutes', 10, 15), refused)
    obsolete = true
    await assert.rejects(() => change({ before: false, value: true }), { code: 'session_closed' })
    assert.equal(writes.length, 14)
    assert.equal(otherWrites.length, 4)
    await scoped.close()
  }

  // Code lookup may finish after cancellation, timeout or a change of cloud policy.
  {
    let cloud = true
    let redeemed
    const syncs = []
    const paired = []
    const shortClient = {
      ...fakeClient,
      pair(id, payload, _model, expectedHostId) {
        paired.push({
          id,
          valid: payload.secret.length === 32,
          ...(expectedHostId ? { expectedHostId } : {}),
        })
      },
      closePairing() {},
    }
    const short = new HostsService(
      {
        ...ctx,
        cloud: () => cloud,
        emit(_id, body) {
          syncs.push(assertNoSecrets(body, [validLink, secretFragment, 'K7M9-P4X2']))
        },
      },
      {
        ...fakeHub,
        async start() {},
        client: () => shortClient,
        subscribe() {
          return () => {}
        },
      },
      (code, signal) =>
        new Promise((resolve) => {
          redeemed = { code, signal, resolve }
        }),
    )
    const request = (action, body = {}) => short.handle(0, ++token, { action, ...body })
    const start = async () => {
      const result = assertNoSecrets(await request('pair', { link: ' k7m9 p4x2 ' }), [
        validLink,
        'K7M9-P4X2',
      ])
      assert.equal(result.pairing.phase, 'connecting')
      assert.equal(redeemed.code, 'K7M9-P4X2')
      return result.pairing.pairId
    }
    const tick = () => new Promise((resolve) => queueMicrotask(resolve))
    await assert.rejects(() => request('pair', { link: 'K7M9-P4X0' }), { code: 'invalid_request' })
    cloud = false
    await assert.rejects(() => start(), { code: 'operation_restricted' })
    assert.equal(redeemed, undefined)
    cloud = true
    const id = await start()
    await request('cancelPairing', { pairId: id })
    assert(redeemed.signal.aborted)
    redeemed.resolve({ ok: true, link: validLink, expiresAt: Date.now() + 30000 })
    await tick()
    assert.equal(paired.length, 0)
    for (const [result, reason] of [
      [{ ok: false, reason: 'rate_limited' }, 'code_rate_limited'],
      [{ ok: false, reason: 'not_found' }, 'code_not_found'],
      [{ ok: false, reason: 'unreachable' }, 'code_unavailable'],
      [{ ok: true, link: validLink, expiresAt: 1 }, 'code_not_found'],
    ]) {
      await start()
      redeemed.resolve(result)
      await tick()
      assert.equal(syncs.at(-1).pairing.reason, reason)
      assert.equal(syncs.at(-1).pairing.phase, 'failed')
      assert.equal(paired.length, 0)
    }
    const accepted = await start()
    redeemed.resolve({ ok: true, link: validLink, expiresAt: Date.now() + 30000 })
    await tick()
    assert.deepEqual(paired, [{ id: accepted, valid: true }])
    const stopped = await request('cancelPairing', { pairId: accepted })
    const update = (expectedRevision, hostId = HOST_A, link = validLink) =>
      request('updateRelay', { hostId, link, expectedRevision })
    await assert.rejects(() => request('pair', { link: validLink, hostId: HOST_A }), {
      code: 'unexpected_field',
    })
    await assert.rejects(() => update(stopped.revision - 1), { code: 'conflict' })
    for (const hostId of [HOST_REMOVED, HOST_B]) {
      await assert.rejects(() => update(stopped.revision, hostId), { code: 'operation_restricted' })
    }
    const direct = assertNoSecrets(await update(stopped.revision), [validLink, secretFragment])
    assert.deepEqual(paired[1], { id: direct.pairing.pairId, valid: true, expectedHostId: HOST_A })
    const afterDirect = await request('cancelPairing', { pairId: direct.pairing.pairId })
    await update(afterDirect.revision, HOST_A, 'K7M9-P4X2')
    hostDetails.get(HOST_A).removed = true
    redeemed.resolve({ ok: true, link: validLink, expiresAt: Date.now() + 30000 })
    await tick()
    hostDetails.get(HOST_A).removed = false
    assert.equal(syncs.at(-1).pairing.reason, 'other_host')
    assert.equal(paired.length, 2)
    const retry = await update(syncs.at(-1).revision, HOST_A, 'K7M9-P4X2')
    redeemed.resolve({ ok: true, link: validLink, expiresAt: Date.now() + 30000 })
    await tick()
    assert.deepEqual(paired[2], { id: retry.pairing.pairId, valid: true, expectedHostId: HOST_A })
    await short.close()
  }

  // Subsequent list does not restart hub.
  const refreshed = await service.handle(0, ++token, { action: 'refresh' })
  assert.equal(startCount, 2)
  assert.equal(refreshed.revision, 2)

  // 4. Strict schema validation rejects malformed requests and extra fields.
  await assert.rejects(() => service.handle(-1, ++token, { action: 'list' }), {
    name: 'PreviewError',
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(0, ++token, { action: 'list', extra: true }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })
  await assert.rejects(() => service.handle(0, ++token, { action: 'unknown' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(() => service.handle(0, ++token, { action: 'pair', link: 'not-a-link' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(() => service.handle(0, ++token, { action: 'addSsh', target: 'dev@box' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'addSsh',
        target: '-oProxyCommand=evil',
        confirmedDeploy: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'addSsh',
        target: 'dev@box',
        sshPort: 99999,
        confirmedDeploy: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'addSsh',
        target: 'dev@box',
        identityFile: 'relative/key',
        confirmedDeploy: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(() => service.handle(0, ++token, { action: 'remove', hostId: HOST_A }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () => service.handle(0, ++token, { action: 'remove', hostId: HOST_A, confirmed: true }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: '*',
        confirmed: true,
        expectedRevision: refreshed.revision,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () => service.handle(0, ++token, { action: 'reconnect', hostId: HOST_UNKNOWN }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: HOST_UNKNOWN,
        confirmed: true,
        expectedRevision: refreshed.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  // Unshown host that exists in hub but was never presented in a snapshot cannot be removed or reconnected.
  const UNSHOWN_HOST = 'cccccccccccccccccccccccccccccccc'
  hostRows.set(UNSHOWN_HOST, {
    id: UNSHOWN_HOST,
    name: 'Unshown Box',
    platform: 'linux',
    online: false,
    state: 'offline',
    version: '0.9.4',
  })
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: UNSHOWN_HOST,
        confirmed: true,
        expectedRevision: refreshed.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () => service.handle(0, ++token, { action: 'reconnect', hostId: UNSHOWN_HOST }),
    { name: 'PreviewError', code: 'not_found' },
  )
  hostRows.delete(UNSHOWN_HOST)
  await assert.rejects(() => service.handle(0, ++token, { action: 'cancelPairing', pairId: 999 }), {
    name: 'PreviewError',
    code: 'not_found',
  })

  // 4b. Pair start failure rolls back active pairing cleanly and surfaces safe error.
  failNextPair = true
  await assert.rejects(() => service.handle(0, ++token, { action: 'pair', link: validLink }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 5. Pairing link: validates, never echoes link/secret, receives confirm + added push events.
  emitted.length = 0
  const pairingStart = assertNoSecrets(
    await service.handle(0, ++token, { action: 'pair', link: `  ${validLink}  ` }),
    [validLink, secretFragment],
  )
  assert.equal(pairingStart.pairing.mode, 'link')
  assert.equal(pairingStart.pairing.phase, 'connecting')
  const linkPairId = pairingStart.pairing.pairId
  assert.equal(calls.at(-1).op, 'pair')
  assert.equal(calls.at(-1).hasSecret, true)

  // Concurrent pairing rejected with session_busy.
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'addSsh',
        target: 'dev@box',
        confirmedDeploy: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  // Cannot dismiss an in-flight pairing.
  await assert.rejects(() => service.handle(0, ++token, { action: 'dismissPairing' }), {
    name: 'PreviewError',
    code: 'session_busy',
  })

  // Confirm step emits 6-digit code.
  emitHub({ type: 'pairing', pairId: linkPairId, state: { state: 'confirm', code: '482910' } })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].id, 0)
  assertNoSecrets(emitted[0].data, [validLink, secretFragment])
  assert.equal(emitted[0].data.pairing.phase, 'confirm')
  assert.equal(emitted[0].data.pairing.confirmCode, '482910')

  // Unrelated pairId events are ignored.
  emitHub({ type: 'pairing', pairId: linkPairId + 50, state: { state: 'failed', reason: 'void' } })
  assert.equal(emitted.length, 1)

  // Added event completes pairing.
  const NEW_HOST = '11112222333344445555666677778888'
  hostRows.set(NEW_HOST, {
    id: NEW_HOST,
    name: 'Lab Server',
    platform: 'linux',
    online: true,
    state: 'online',
    version: '0.9.4',
    via: 'direct',
  })
  emitHub({
    type: 'pairing',
    pairId: linkPairId,
    state: {
      state: 'added',
      host: {
        id: NEW_HOST,
        publicKey: SECRET_PUBLIC_KEY,
        name: 'Lab Server',
        platform: 'linux',
        version: '0.9.4',
        addresses: [],
        deviceName: 'My Desktop',
        addedAt: 1_700_000_900_000,
        lastOnlineAt: 1_700_000_900_000,
        removed: false,
        connection: { state: 'online', address: { host: '10.0.0.5', port: 44123 } },
      },
    },
  })
  assert.equal(emitted.length, 2)
  assertNoSecrets(emitted[1].data, [validLink, secretFragment])
  assert.equal(emitted[1].data.pairing.phase, 'added')
  assert.equal(emitted[1].data.pairing.addedHostId, NEW_HOST)
  assert.equal(emitted[1].data.pairing.addedHostName, 'Lab Server')

  // Dismiss clears terminal pairing.
  const dismissed = await service.handle(0, ++token, { action: 'dismissPairing' })
  assert.equal(dismissed.pairing, null)

  // 6. SSH add requires confirmedDeploy, hides identityFile, tracks steps, strips stderr detail on failure.
  emitted.length = 0
  const sshStarted = assertNoSecrets(
    await service.handle(0, ++token, {
      action: 'addSsh',
      target: 'alice@gpu-node',
      sshPort: 2222,
      identityFile: SECRET_KEY_FILE,
      confirmedDeploy: true,
    }),
  )
  const sshPairId = sshStarted.pairing.pairId
  assert.equal(sshStarted.pairing.mode, 'ssh')
  assert.equal(sshStarted.pairing.phase, 'ssh')
  assert.equal(sshStarted.pairing.sshStep, 'connecting')
  assert.equal(sshStarted.pairing.sshTarget, 'alice@gpu-node')

  emitHub({
    type: 'pairing',
    pairId: sshPairId,
    state: { state: 'ssh', step: 'installing', version: '0.9.4' },
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].data.pairing.sshStep, 'installing')
  assert.equal(emitted[0].data.pairing.sshVersion, '0.9.4')

  emitHub({
    type: 'pairing',
    pairId: sshPairId,
    state: { state: 'failed', reason: 'ssh_auth', detail: SECRET_STDERR },
  })
  assert.equal(emitted.length, 2)
  assertNoSecrets(emitted[1].data)
  assert.equal(emitted[1].data.pairing.phase, 'failed')
  assert.equal(emitted[1].data.pairing.reason, 'ssh_auth')

  // 7. Cancel pairing calls closePairing and ignores subsequent late events.
  emitted.length = 0
  const sshRetry = await service.handle(0, ++token, {
    action: 'addSsh',
    target: 'alice@gpu-node',
    confirmedDeploy: true,
  })
  const cancelId = sshRetry.pairing.pairId
  const cancelled = await service.handle(0, ++token, {
    action: 'cancelPairing',
    pairId: cancelId,
  })
  assert.equal(cancelled.pairing.phase, 'cancelled')
  assert.equal(calls.at(-1).op, 'closePairing')
  assert.equal(calls.at(-1).pairId, cancelId)

  emitHub({
    type: 'pairing',
    pairId: cancelId,
    state: { state: 'failed', reason: 'ssh_unreachable', detail: SECRET_STDERR },
  })
  assert.equal(emitted.length, 0)

  const editPolicy = (hostId, policy) =>
    service.handle(0, ++token, { action: 'setSshPolicy', hostId, policy })
  const startup = { kind: 'startup', startup: 'on_demand' }
  await assert.rejects(editPolicy(HOST_A, startup), { code: 'operation_restricted' })
  await assert.rejects(editPolicy(HOST_B, { kind: 'idle_timeout', minutes: 10 }), {
    code: 'operation_restricted',
  })
  await assert.rejects(editPolicy(HOST_B, { kind: 'uninstall', data: true }), {
    code: 'invalid_request',
  })
  assert.deepEqual(await editPolicy(HOST_B, startup), {
    action: 'setSshPolicy',
    hostId: HOST_B,
    ok: true,
  })
  assert.deepEqual(calls.at(-1), { op: 'manageSsh', id: HOST_B, action: startup })
  assert.deepEqual(await service.handle(0, ++token, { action: 'sshRunningWork', hostId: HOST_B }), {
    action: 'sshRunningWork',
    hostId: HOST_B,
    work: null,
  })

  // 8. Reconnect: non-SSH calls client.reconnect, SSH calls client.manageSsh, failures surface safely.
  failNextReconnect = true
  await assert.rejects(() => service.handle(0, ++token, { action: 'reconnect', hostId: HOST_A }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  await service.handle(0, ++token, { action: 'reconnect', hostId: HOST_A })
  assert.equal(calls.at(-1).op, 'reconnect')
  assert.equal(calls.at(-1).id, HOST_A)

  await service.handle(0, ++token, { action: 'reconnect', hostId: HOST_B })
  assert.equal(calls.at(-1).op, 'manageSsh')
  assert.deepEqual(calls.at(-1).action, { kind: 'reconnect' })

  sshReconnectOutcome = { ok: false, reason: 'busy' }
  await assert.rejects(() => service.handle(0, ++token, { action: 'reconnect', hostId: HOST_B }), {
    name: 'PreviewError',
    code: 'session_busy',
  })

  sshReconnectOutcome = { ok: false, reason: 'ssh_unreachable', detail: SECRET_STDERR }
  await assert.rejects(() => service.handle(0, ++token, { action: 'reconnect', hostId: HOST_B }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  await assert.rejects(
    () => service.handle(0, ++token, { action: 'reconnect', hostId: HOST_REMOVED }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 9. Remove checks revision conflict, displayed-host binding, and backend failures.
  const beforeRemove = await service.handle(0, ++token, { action: 'list' })
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: HOST_B,
        confirmed: true,
        expectedRevision: beforeRemove.revision - 1,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  failNextRemove = true
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: HOST_B,
        confirmed: true,
        expectedRevision: beforeRemove.revision,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const afterRemove = await service.handle(0, ++token, {
    action: 'remove',
    hostId: HOST_B,
    confirmed: true,
    expectedRevision: beforeRemove.revision,
  })
  assert.ok(!afterRemove.hosts.some((h) => h.id === HOST_B))

  // Removing already-removed host is rejected because it is no longer in the shown snapshot.
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'remove',
        hostId: HOST_B,
        confirmed: true,
        expectedRevision: afterRemove.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 10. Hub changed events deduplicate and ignore session 'event'.
  emitted.length = 0
  emitHub({ type: 'event', hostId: HOST_A, event: { type: 'sessions.updated' } })
  assert.equal(emitted.length, 0)
  emitHub({ type: 'changed' })
  assert.equal(emitted.length, 0)

  hostRows.set(HOST_A, { ...hostRows.get(HOST_A), online: false, state: 'offline' })
  hostDetails.set(HOST_A, { ...hostDetails.get(HOST_A), connection: { state: 'offline' } })
  emitHub({ type: 'changed' })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].data.hosts.find((h) => h.id === HOST_A).online, false)

  // 10b. Identity status propagation (plaintext degradation and keyFailed blocking) with test injection.
  let injectedIdentity = { plainTextKey: true, keyFailed: false, degraded: true }
  fakeHub.identityStatus = () => ({ ...injectedIdentity })
  const degradedSnap = await service.handle(0, ++token, { action: 'refresh' })
  assert.deepEqual(degradedSnap.identity, {
    plainTextKey: true,
    keyFailed: false,
    degraded: true,
  })

  injectedIdentity = { plainTextKey: false, keyFailed: true, degraded: true }
  const failedKeySnap = await service.handle(0, ++token, { action: 'refresh' })
  assert.deepEqual(failedKeySnap.identity, {
    plainTextKey: false,
    keyFailed: true,
    degraded: true,
  })
  await assert.rejects(() => service.handle(0, ++token, { action: 'pair', link: validLink }), {
    name: 'PreviewError',
    code: 'host_start_failed',
  })
  await assert.rejects(
    () =>
      service.handle(0, ++token, {
        action: 'addSsh',
        target: 'dev@box',
        confirmedDeploy: true,
      }),
    { name: 'PreviewError', code: 'host_start_failed' },
  )
  injectedIdentity = { plainTextKey: false, keyFailed: false, degraded: false }

  // 11. Close cancels in-flight pairing, unsubscribes, blocks further requests, and never closes shared hub.
  const activeBeforeClose = await service.handle(0, ++token, {
    action: 'pair',
    link: validLink,
  })
  await service.close()
  assert.equal(calls.at(-1).op, 'closePairing')
  assert.equal(calls.at(-1).pairId, activeBeforeClose.pairing.pairId)
  assert.equal(listeners.size, 0)
  assert.equal(closeHubCount, 0)
  await assert.rejects(() => service.handle(0, ++token, { action: 'list' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  // 12. Missing hub.relay (legacy mock) rejects every relay action cleanly and omits snapshot.relay.
  {
    const legacyService = new HostsService(ctx, fakeHub)
    const legacySnap = await legacyService.handle(0, ++token, { action: 'list' })
    assert.equal('relay' in legacySnap, false)
    await assert.rejects(
      () =>
        legacyService.handle(0, ++token, {
          action: 'enableRelay',
          confirmed: true,
          revision: legacySnap.revision,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await assert.rejects(() => legacyService.handle(0, ++token, { action: 'refreshRelay' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    await assert.rejects(() => legacyService.handle(0, ++token, { action: 'disableRelay' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    await assert.rejects(
      () =>
        legacyService.handle(0, ++token, {
          action: 'pairRelay',
          candidateId: 'cand-1',
          confirmed: true,
          revision: legacySnap.revision,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await legacyService.close()
  }

  // 13. Relay discovery & pairing: strict validation, secrecy, interruption/stale-op guard,
  // shared pairingId flow, and clean disable without breaking link/SSH.
  {
    const SECRET_RELAY_TOKEN = 'relay_tok_canary_5512'
    const SECRET_RELAY_URL = 'https://evil-relay.example.test/secret?tok=991'
    const relayCalls = []
    const relayEmitted = []
    const relayListeners = new Set()
    let relayStartCount = 0
    let enableGate = null
    let refreshGate = null
    let failNextRelayEnable = false
    let failNextRelayPair = false
    let relayState = { state: 'off', enabled: false, candidates: [] }

    const emitRelayHub = (event) => {
      for (const listener of [...relayListeners]) listener(event)
    }

    const relayController = {
      snapshot() {
        return relayState
      },
      async enable() {
        relayCalls.push({ op: 'enable' })
        relayState = { state: 'loading', enabled: true, candidates: [] }
        emitRelayHub({ type: 'changed' })
        if (enableGate) await enableGate.promise
        if (failNextRelayEnable) {
          failNextRelayEnable = false
          throw new Error(`Bearer ${SECRET_RELAY_TOKEN} ${SECRET_RELAY_URL}`)
        }
        if (!relayState.enabled) return
        relayState = {
          state: 'ready',
          enabled: true,
          candidates: [
            {
              id: 'cand-office-1',
              name: 'Office Mac',
              platform: 'darwin',
              publicKey: SECRET_PUBLIC_KEY,
              relayUrl: SECRET_RELAY_URL,
              token: SECRET_RELAY_TOKEN,
            },
            {
              id: 'https://evil.example/bad',
              name: 'URL ID Should Drop',
              platform: 'linux',
            },
            {
              id: 'cand-sanitized',
              name: `Bearer ${SECRET_RELAY_TOKEN}`,
              platform: 'https://bad-platform.example/x',
            },
          ],
        }
        emitRelayHub({ type: 'changed' })
      },
      async refresh() {
        relayCalls.push({ op: 'refresh' })
        relayState = { ...relayState, state: 'loading' }
        emitRelayHub({ type: 'changed' })
        if (refreshGate) await refreshGate.promise
        if (!relayState.enabled) return
        relayState = {
          state: 'ready',
          enabled: true,
          candidates: [
            { id: 'cand-office-1', name: 'Office Mac', platform: 'darwin' },
            { id: 'cand-lab-2', name: 'Lab Linux', platform: 'linux' },
          ],
        }
        emitRelayHub({ type: 'changed' })
      },
      disable() {
        relayCalls.push({ op: 'disable' })
        relayState = { state: 'off', enabled: false, candidates: [] }
        emitRelayHub({ type: 'changed' })
      },
      pair(pairId, candidateId, model) {
        if (failNextRelayPair) {
          failNextRelayPair = false
          throw new Error(`relay pair failed ${SECRET_RELAY_TOKEN} ${SECRET_PUBLIC_KEY}`)
        }
        relayCalls.push({ op: 'pair', pairId, candidateId, model })
        emitRelayHub({ type: 'pairing', pairId, state: { state: 'connecting' } })
      },
    }

    const relayClient = {
      statusOf(id) {
        return hostDetails.get(id) ?? null
      },
      pair(pairId, payload, model) {
        relayCalls.push({ op: 'linkPair', pairId, model, hasSecret: payload.secret.length === 32 })
        emitRelayHub({ type: 'pairing', pairId, state: { state: 'connecting' } })
      },
      addSsh(pairId, address, model) {
        relayCalls.push({ op: 'addSsh', pairId, address, model })
        emitRelayHub({ type: 'pairing', pairId, state: { state: 'ssh', step: 'connecting' } })
      },
      closePairing(pairId) {
        relayCalls.push({ op: 'closePairing', pairId })
      },
      async reconnect() {},
      async remove() {
        return false
      },
    }

    const relayHub = {
      settingsGeneration() {
        return null
      },
      relay: relayController,
      async start() {
        relayStartCount++
      },
      list() {
        return [...hostRows.values()]
      },
      client() {
        return relayClient
      },
      port() {
        throw new Error('HostsService must not call hub.port()')
      },
      subscribe(listener) {
        relayListeners.add(listener)
        return () => relayListeners.delete(listener)
      },
      async close() {},
    }

    const relayCtx = {
      ...ctx,
      emit(id, data) {
        relayEmitted.push({ id, data })
      },
    }

    const relayService = new HostsService(relayCtx, relayHub)

    {
      let settings = { remote: { relayPreference: 'auto', autoUpdateSshDaemons: false } }
      let ready = true
      let measured = false
      const selected = []
      let relayFailed = false
      let nodeReads = 0
      const accountRelay = {
        ...relayController,
        snapshot: () => {
          if (relayFailed) throw new Error('relay failed ' + SECRET_RELAY_TOKEN)
          return { state: ready ? 'ready' : 'off', enabled: ready, candidates: [] }
        },
      }
      const router = {
        ...relayClient,
        options: { relay: { discovered: { measureClientRelays: async () => {} } } },
        relayNodes: () => {
          nodeReads++
          return {
            preference: 'auto',
            official: [
              { id: 'main', url: 'https://relay.kettu.sh', rtt: null, inUse: false },
              {
                id: 'us',
                name: 'Region West',
                url: 'https://us.kettu.sh',
                group: 'official',
                rtt: measured ? 52 : null,
                inUse: true,
              },
            ],
            own: [{ origin: 'https://private.invalid', rtt: 12, inUse: false }],
          }
        },
        setRelayPreference: (value) => selected.push(value),
        measureRelays: async () => {
          measured = true
        },
      }
      const scoped = new HostsService(
        { ...ctx, cloud: () => true },
        {
          ...fakeHub,
          async start() {},
          subscribe: () => () => {},
          client: () => router,
          relay: accountRelay,
        },
        undefined,
        {
          snapshot: () => settings,
          mutate: async (change) => {
            settings = change(settings)
          },
        },
      )
      const run = (data) => scoped.handle(0, ++token, data)
      let view = await run({ action: 'list' })
      assert.equal(view.relayNodes.length, 2)
      assert.equal(nodeReads, 1)
      assert.equal(view.relayNodes[0].id, 'us')
      assert.doesNotMatch(JSON.stringify(view.relayNodes), /private|https:|kettu\.sh/)
      const next = (selection) =>
        run({ action: 'relayPreference', selection, expectedRevision: view.revision })
      await assert.rejects(() => next('missing'), { code: 'invalid_request' })
      await assert.rejects(() => next('https://elsewhere.invalid'), { code: 'invalid_request' })
      view = await next('us')
      assert.equal(view.relayNodes[0].preferred, true)
      assert.equal(settings.remote.relayPreference, 'official:us')
      view = await run({ action: 'measureNodes', expectedRevision: view.revision })
      assert.equal(view.relayNodes[0].rtt, 52)
      view = await next(null)
      assert.deepEqual(selected, ['official:us', 'auto'])
      settings.remote.relayPreference = 'official:de'
      view = await run({ action: 'refresh' })
      assert.equal(view.relayPreferenceUnavailable, true)
      assert.equal(
        view.relayNodes.some((node) => node.preferred),
        false,
      )
      assert.equal(settings.remote.relayPreference, 'official:de')
      relayFailed = true
      const failed = await run({ action: 'refresh' })
      assert.equal(failed.relay.state, 'failed')
      assert.equal(failed.relayNodes, undefined)
      assert.equal(JSON.stringify(failed).includes(SECRET_RELAY_TOKEN), false)
      relayFailed = false
      view = await run({ action: 'refresh' })
      ready = false
      await assert.rejects(() => next('us'), { code: 'conflict' })
      assert.equal((await run({ action: 'refresh' })).relayNodes, undefined)
      await scoped.close()
    }

    // Strict schema & id=0 checks, and disableRelay before start must not start hub.
    const preStartDisabled = await relayService.handle(0, ++token, { action: 'disableRelay' })
    assert.equal(relayStartCount, 0)
    assert.deepEqual(preStartDisabled.relay, { state: 'off', enabled: false, candidates: [] })
    assert.equal(preStartDisabled.hosts.length, 0)

    const initialRelaySnap = assertNoSecrets(
      await relayService.handle(0, ++token, { action: 'list' }),
      [SECRET_RELAY_TOKEN, SECRET_RELAY_URL],
    )
    assert.equal(relayStartCount, 1)
    assert.deepEqual(initialRelaySnap.relay, { state: 'off', enabled: false, candidates: [] })

    // Invalid id / schema / missing confirmation / extra URL or publicKey fields rejected.
    await assert.rejects(
      () =>
        relayService.handle(1, ++token, {
          action: 'enableRelay',
          confirmed: true,
          revision: initialRelaySnap.revision,
        }),
      { name: 'PreviewError', code: 'invalid_session_id' },
    )
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'enableRelay',
          revision: initialRelaySnap.revision,
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'enableRelay',
          confirmed: true,
          revision: initialRelaySnap.revision,
          relayUrl: SECRET_RELAY_URL,
        }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'enableRelay',
          confirmed: true,
          revision: initialRelaySnap.revision + 99,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    // Refresh cannot implicitly enable relay when disabled.
    await assert.rejects(() => relayService.handle(0, ++token, { action: 'refreshRelay' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'pairRelay',
          candidateId: 'https://evil.example/a',
          confirmed: true,
          revision: initialRelaySnap.revision,
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'pairRelay',
          candidateId: 'cand-office-1',
          confirmed: true,
          revision: initialRelaySnap.revision,
          publicKey: SECRET_PUBLIC_KEY,
        }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )

    // Raw error during enableRelay never leaks token/URL.
    failNextRelayEnable = true
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'enableRelay',
          confirmed: true,
          revision: initialRelaySnap.revision,
        }),
      (err) => {
        assert.equal(err.name, 'PreviewError')
        assert.equal(err.code, 'request_failed')
        assert.equal(String(err.message).includes(SECRET_RELAY_TOKEN), false)
        assert.equal(String(err.message).includes(SECRET_RELAY_URL), false)
        return true
      },
    )
    const afterFailedEnable = await relayService.handle(0, ++token, { action: 'disableRelay' })

    // Enable relay sanitizes candidates: drops URL-shaped id, strips extra publicKey/relayUrl/token,
    // and redacts bearer/URL text in name/platform.
    const enabledSnap = assertNoSecrets(
      await relayService.handle(0, ++token, {
        action: 'enableRelay',
        confirmed: true,
        revision: afterFailedEnable.revision,
      }),
      [SECRET_RELAY_TOKEN, SECRET_RELAY_URL],
    )
    assert.equal(enabledSnap.relay.state, 'ready')
    assert.equal(enabledSnap.relay.enabled, true)
    assert.deepEqual(enabledSnap.relay.candidates, [
      { id: 'cand-office-1', name: 'Office Mac', platform: 'darwin' },
      { id: 'cand-sanitized', name: 'cand-sanitized', platform: 'unknown' },
    ])

    // Unshown candidate rejected with not_found; stale revision rejected with conflict.
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'pairRelay',
          candidateId: 'cand-lab-2',
          confirmed: true,
          revision: enabledSnap.revision,
        }),
      { name: 'PreviewError', code: 'not_found' },
    )
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'pairRelay',
          candidateId: 'cand-office-1',
          confirmed: true,
          revision: enabledSnap.revision - 1,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )

    // Refresh relay reveals new candidate and allows pairing via shared pairingId flow.
    const refreshedRelaySnap = assertNoSecrets(
      await relayService.handle(0, ++token, { action: 'refreshRelay' }),
      [SECRET_RELAY_TOKEN, SECRET_RELAY_URL],
    )
    assert.equal(refreshedRelaySnap.relay.candidates.length, 2)

    // Failed pairRelay rolls back activePairing cleanly and strips raw secrets.
    failNextRelayPair = true
    await assert.rejects(
      () =>
        relayService.handle(0, ++token, {
          action: 'pairRelay',
          candidateId: 'cand-lab-2',
          confirmed: true,
          revision: refreshedRelaySnap.revision,
        }),
      { name: 'PreviewError', code: 'request_failed' },
    )

    // Successful pairRelay enters mode:'relay', surfaces compare as confirm without transcript,
    // and supports standard cancelPairing + dismissPairing.
    relayEmitted.length = 0
    const relayPairingStart = assertNoSecrets(
      await relayService.handle(0, ++token, {
        action: 'pairRelay',
        candidateId: 'cand-lab-2',
        confirmed: true,
        revision: refreshedRelaySnap.revision,
      }),
      [SECRET_RELAY_TOKEN, SECRET_RELAY_URL],
    )
    const relayPairId = relayPairingStart.pairing.pairId
    assert.equal(relayPairingStart.pairing.mode, 'relay')
    assert.equal(relayPairingStart.pairing.phase, 'connecting')
    assert.equal(relayCalls.at(-1).op, 'pair')
    assert.equal(relayCalls.at(-1).candidateId, 'cand-lab-2')

    const transcriptField = 'A'.repeat(43)
    emitRelayHub({
      type: 'pairing',
      pairId: relayPairId,
      state: {
        state: 'compare',
        code: '739201',
        matched: false,
        transcript: {
          hash: transcriptField,
          hostNonce: 'B'.repeat(43),
          deviceNonce: 'C'.repeat(43),
        },
      },
    })
    assert.equal(relayEmitted.length, 1)
    assertNoSecrets(relayEmitted[0].data, [
      transcriptField,
      'hostNonce',
      'deviceNonce',
      'transcript',
    ])
    assert.equal(relayEmitted[0].data.pairing.mode, 'relay')
    assert.equal(relayEmitted[0].data.pairing.phase, 'confirm')
    assert.equal(relayEmitted[0].data.pairing.confirmCode, '739201')

    // Disabling relay while relay pairing is in-flight cancels that pairing cleanly.
    const stoppedDuringPair = await relayService.handle(0, ++token, { action: 'disableRelay' })
    assert.equal(stoppedDuringPair.relay.state, 'off')
    assert.equal(stoppedDuringPair.relay.enabled, false)
    assert.deepEqual(stoppedDuringPair.relay.candidates, [])
    assert.equal(stoppedDuringPair.pairing.mode, 'relay')
    assert.equal(stoppedDuringPair.pairing.phase, 'cancelled')
    assert.equal(relayCalls.at(-1).op, 'closePairing')
    assert.equal(relayCalls.at(-1).pairId, relayPairId)
    await relayService.handle(0, ++token, { action: 'dismissPairing' })

    // Disabling relay during in-flight link pairing must NOT cancel link pairing.
    const linkWhileRelayOff = await relayService.handle(0, ++token, {
      action: 'pair',
      link: validLink,
    })
    const disableDuringLink = await relayService.handle(0, ++token, { action: 'disableRelay' })
    assert.equal(disableDuringLink.pairing.mode, 'link')
    assert.equal(disableDuringLink.pairing.phase, 'connecting')
    await relayService.handle(0, ++token, {
      action: 'cancelPairing',
      pairId: linkWhileRelayOff.pairing.pairId,
    })
    await relayService.handle(0, ++token, { action: 'dismissPairing' })

    // Interruption test: disableRelay during in-flight enableRelay & refreshRelay aborts stale op.
    const beforeInterrupt = await relayService.handle(0, ++token, { action: 'list' })
    enableGate = Promise.withResolvers()
    const inFlightEnable = relayService.handle(0, ++token, {
      action: 'enableRelay',
      confirmed: true,
      revision: beforeInterrupt.revision,
    })
    await Promise.resolve()
    const disabledDuringEnable = await relayService.handle(0, ++token, { action: 'disableRelay' })
    assert.equal(disabledDuringEnable.relay.enabled, false)
    enableGate.resolve()
    enableGate = null
    await assert.rejects(() => inFlightEnable, { name: 'PreviewError', code: 'conflict' })

    const reEnabled = await relayService.handle(0, ++token, {
      action: 'enableRelay',
      confirmed: true,
      revision: disabledDuringEnable.revision,
    })
    refreshGate = Promise.withResolvers()
    const inFlightRefresh = relayService.handle(0, ++token, { action: 'refreshRelay' })
    await Promise.resolve()
    const disabledDuringRefresh = await relayService.handle(0, ++token, { action: 'disableRelay' })
    assert.equal(disabledDuringRefresh.relay.enabled, false)
    refreshGate.resolve()
    refreshGate = null
    await assert.rejects(() => inFlightRefresh, { name: 'PreviewError', code: 'conflict' })

    // Re-enable and verify close() disables relay cleanly without closing hub.
    await relayService.handle(0, ++token, {
      action: 'enableRelay',
      confirmed: true,
      revision: disabledDuringRefresh.revision,
    })
    assert.equal(reEnabled.relay.enabled, true)
    await relayService.close()
    assert.equal(relayState.enabled, false)
    assert.equal(relayCalls.at(-1).op, 'disable')
  }

  // Topology link metadata & explicit host disconnect/reconnect path.
  {
    const disconnectedIds = new Set()
    const topoDetails = new Map([
      [
        HOST_A,
        {
          id: HOST_A,
          name: 'Studio Mac',
          platform: 'darwin',
          version: '0.1.99',
          lastOnlineAt: 1700000900000,
          connection: {
            state: 'online',
            address: { host: '192.168.1.42', port: 47821 },
            rtt: 4,
          },
        },
      ],
      [
        HOST_B,
        {
          id: HOST_B,
          name: 'Cloud Box',
          platform: 'linux',
          version: '0.1.99',
          lastOnlineAt: 1700000800000,
          connection: {
            state: 'online',
            peer: '203.0.113.9:51000',
            rtt: 19,
            standbyRelay: 'https://gz.relay.kettu.sh',
          },
        },
      ],
    ])
    const topoNodes = {
      official: [
        {
          id: 'gz-1',
          group: 'official',
          name: 'Guangzhou 1',
          names: { 'zh-CN': '广州 1' },
          url: 'https://gz.relay.kettu.sh',
          rtt: 14,
          inUse: true,
        },
      ],
      own: [],
    }
    const topoHub = {
      ...fakeHub,
      async start() {},
      subscribe() {
        return () => {}
      },
      relay: {
        snapshot: () => ({ state: 'ready', enabled: true, candidates: [] }),
        enable: async () => {},
        refresh: async () => {},
        disable: () => {},
        pair: () => {},
      },
      list() {
        return [...topoDetails.values()].map((h) => ({
          id: h.id,
          name: h.name,
          platform: h.platform,
          online: h.connection.state === 'online',
          state: h.connection.state,
          version: h.version,
        }))
      },
      client() {
        return {
          ...fakeClient,
          relayNodes: () => topoNodes,
          statusOf: (id) => topoDetails.get(id) ?? null,
          disconnect(id) {
            const entry = topoDetails.get(id)
            if (!entry || entry.connection.state !== 'online') return false
            disconnectedIds.add(id)
            entry.connection = { state: 'offline', disconnected: true }
            return true
          },
          async reconnect(id) {
            const entry = topoDetails.get(id)
            if (!entry) return
            disconnectedIds.delete(id)
            entry.connection = {
              state: 'online',
              address: { host: '203.0.113.55', port: 47821 },
              rtt: 11,
            }
          },
        }
      },
    }
    const topoSvc = new HostsService({ ...ctx, cloud: () => true, locale: () => 'en' }, topoHub)
    const listed = assertNoSecrets(await topoSvc.handle(0, ++token, { action: 'list' }), [
      '203.0.113.9',
    ])
    const hostA = listed.hosts.find((h) => h.id === HOST_A)
    const hostB = listed.hosts.find((h) => h.id === HOST_B)
    assert.deepEqual(hostA.link, {
      via: 'lan-direct',
      path: 'direct',
      rtt: 4,
      rttScope: 'end',
      address: '192.168.1.42',
    })
    assert.deepEqual(hostB.link, {
      via: 'p2p',
      path: 'p2p',
      rtt: 19,
      rttScope: 'end',
      standbyVia: 'official-relay',
      standbyPath: 'official',
      standbyRelayName: 'Guangzhou 1',
      signalRelayName: 'Guangzhou 1',
    })
    assert.equal(hostA.disconnected, undefined)

    // Disconnect requires id=0, confirmed=true, current expectedRevision, and known host.
    await assert.rejects(
      () =>
        topoSvc.handle(1, ++token, {
          action: 'disconnect',
          hostId: HOST_A,
          confirmed: true,
          expectedRevision: listed.revision,
        }),
      { code: 'invalid_session_id' },
    )
    await assert.rejects(
      () =>
        topoSvc.handle(0, ++token, {
          action: 'disconnect',
          hostId: HOST_A,
          expectedRevision: listed.revision,
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        topoSvc.handle(0, ++token, {
          action: 'disconnect',
          hostId: HOST_A,
          confirmed: true,
          expectedRevision: listed.revision + 9,
        }),
      { code: 'conflict' },
    )
    await assert.rejects(
      () =>
        topoSvc.handle(0, ++token, {
          action: 'disconnect',
          hostId: HOST_UNKNOWN,
          confirmed: true,
          expectedRevision: listed.revision,
        }),
      { code: 'not_found' },
    )

    const afterDisconnect = assertNoSecrets(
      await topoSvc.handle(0, ++token, {
        action: 'disconnect',
        hostId: HOST_A,
        confirmed: true,
        expectedRevision: listed.revision,
      }),
    )
    assert.equal(disconnectedIds.has(HOST_A), true)
    const droppedA = afterDisconnect.hosts.find((h) => h.id === HOST_A)
    assert.equal(droppedA.online, false)
    assert.equal(droppedA.disconnected, true)
    assert.equal(droppedA.link, undefined)

    // Reconnecting clears disconnected and strips non-private direct IPs from link.address.
    const afterReconnect = assertNoSecrets(
      await topoSvc.handle(0, ++token, { action: 'reconnect', hostId: HOST_A }),
      ['203.0.113.55'],
    )
    const reconnectedA = afterReconnect.hosts.find((h) => h.id === HOST_A)
    assert.equal(reconnectedA.online, true)
    assert.equal(reconnectedA.disconnected, undefined)
    assert.deepEqual(reconnectedA.link, {
      via: 'direct',
      path: 'direct',
      rtt: 11,
      rttScope: 'end',
    })
    await topoSvc.close()
  }

  // 16. Fleet topology remote.status polling, per-host isolation, sanitization, transient retry,
  //     and invalidation on offline / resync / reconnect / deactivation.
  {
    const waitFor = async (predicate, timeoutMs = 1_500) => {
      const deadline = Date.now() + timeoutMs
      while (Date.now() < deadline) {
        if (predicate()) return
        await new Promise((r) => setTimeout(r, 10))
      }
      throw new Error('timed out waiting for fleet topology condition')
    }

    const HOST_FAST = '000000000000000000000000000000f1'
    const HOST_SLOW = '000000000000000000000000000000f2'
    const HOST_OLD = '000000000000000000000000000000f3'
    const HOST_OFF = '000000000000000000000000000000f4'
    const SELF_DEV_ID = 'ffffffffffffffffffffffffffffffff'

    let fleetHubStarted = false
    const listeners = new Set()
    const emitFleetEvent = (event) => {
      for (const listener of [...listeners]) listener(event)
    }
    const generations = new Map([
      [HOST_FAST, 1],
      [HOST_SLOW, 1],
      [HOST_OLD, 1],
    ])
    const details = new Map([
      [
        HOST_FAST,
        {
          id: HOST_FAST,
          name: 'Fast Studio',
          platform: 'darwin',
          version: '0.1.99',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'online', address: { host: '192.168.1.10', port: 47821 }, rtt: 3 },
        },
      ],
      [
        HOST_SLOW,
        {
          id: HOST_SLOW,
          name: 'Slow Lab',
          platform: 'linux',
          version: '0.1.99',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'online', relay: 'https://gz.relay.kettu.sh', rtt: 22 },
        },
      ],
      [
        HOST_OLD,
        {
          id: HOST_OLD,
          name: 'Old Box',
          platform: 'linux',
          version: '0.1.80',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'online', relay: 'https://own.example.com', own: true, rtt: 15 },
        },
      ],
      [
        HOST_OFF,
        {
          id: HOST_OFF,
          name: 'Offline Box',
          platform: 'win32',
          version: '0.1.99',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'offline' },
        },
      ],
    ])

    const readCounts = new Map()
    const slowGate = Promise.withResolvers()
    let failFastOnce = false
    let returnMalformedFast = false
    let fastRtt = 8

    const fleetEmitted = []
    const fleetHub = {
      async start() {
        fleetHubStarted = true
      },
      subscribe(fn) {
        listeners.add(fn)
        return () => listeners.delete(fn)
      },
      deviceId() {
        return fleetHubStarted ? SELF_DEV_ID : null
      },
      identityStatus() {
        return { plainTextKey: false, keyFailed: false, degraded: false }
      },
      settingsGeneration(id) {
        return details.get(id)?.connection.state === 'online' ? (generations.get(id) ?? null) : null
      },
      list() {
        return [...details.values()].map((d) => ({
          id: d.id,
          name: d.name,
          platform: d.platform,
          online: d.connection.state === 'online',
          state: d.connection.state,
          version: d.version,
        }))
      },
      async readRemoteStatus(hostId) {
        readCounts.set(hostId, (readCounts.get(hostId) ?? 0) + 1)
        const gen = generations.get(hostId)
        if (!gen || details.get(hostId)?.connection.state !== 'online') {
          throw new Error('agent_unavailable')
        }
        if (hostId === HOST_SLOW) {
          return await slowGate.promise
        }
        if (hostId === HOST_OLD) {
          // Older host omits `sessions` -> must project report: 'old'.
          return {
            generation: gen,
            status: {
              state: 'on',
              hostName: 'Old Box',
              systemName: 'old-box',
              devices: [
                {
                  id: 'old-dev',
                  name: 'Old Phone',
                  kind: 'ios',
                  platform: 'iOS 18',
                  addedAt: 1,
                  lastConnectedAt: 5,
                },
              ],
              online: ['old-dev'],
              plainTextKey: false,
              direct: { state: 'off' },
            },
          }
        }
        if (hostId === HOST_FAST) {
          if (failFastOnce) {
            failFastOnce = false
            throw new Error('timeout')
          }
          if (returnMalformedFast) {
            returnMalformedFast = false
            return { generation: gen, status: { state: 'on', devices: 'not-an-array' } }
          }
          return {
            generation: gen,
            status: {
              state: 'on',
              hostName: 'Fast Studio',
              systemName: 'fast-studio',
              devices: [
                {
                  id: 'phone-1',
                  name: 'Phone',
                  kind: 'ios',
                  platform: 'iOS 26',
                  addedAt: 1,
                  lastConnectedAt: 99,
                },
                {
                  id: 'phone-pub',
                  name: 'Public Peer',
                  kind: 'android',
                  platform: 'Android 16',
                  addedAt: 1,
                  lastConnectedAt: 88,
                },
              ],
              online: ['phone-1', 'phone-pub'],
              sessions: [
                {
                  device: 'phone-1',
                  via: 'lan-direct',
                  address: '192.168.1.50',
                  rtt: fastRtt,
                  since: 1_700_000_000_000,
                  bytesIn: 1200,
                  bytesOut: 3400,
                  standby: { via: 'official-relay', relay: 'https://gz.relay.kettu.sh' },
                },
                {
                  device: 'phone-pub',
                  via: 'direct',
                  address: '203.0.113.77',
                  rtt: 14,
                  since: 1_700_000_000_000,
                  bytesIn: 10,
                  bytesOut: 20,
                },
              ],
              ownRelayKeyEnd: '9a8b',
              relay: {
                state: 'on',
                relays: [
                  {
                    url: 'https://gz.relay.kettu.sh/secret?token=abc',
                    group: 'official',
                    name: 'Guangzhou 1',
                    names: { en: 'Guangzhou 1', 'zh-CN': '广州 1' },
                    rtt: 16,
                    connection: { state: 'connected' },
                  },
                ],
                ownRelays: [
                  {
                    url: 'https://relay.local:8443/path?secret=xyz',
                    name: 'Office Relay',
                    pinned: false,
                    version: '1.0.0',
                    rtt: 9,
                    keyEnd: '9a8b',
                    connection: { state: 'connected' },
                  },
                  {
                    url: 'https://user:pass@evil.local:8443',
                    name: 'Credentialed Relay',
                    pinned: false,
                    version: '1.0.0',
                    rtt: 5,
                    keyEnd: '1234',
                    connection: { state: 'connected' },
                  },
                ],
              },
              plainTextKey: false,
              direct: { state: 'off' },
            },
          }
        }
        throw new Error('unexpected_host')
      },
      client() {
        return {
          statusOf: (id) => details.get(id) ?? null,
          relayNodes: () => ({
            official: [
              {
                id: 'gz1',
                url: 'https://gz.relay.kettu.sh',
                group: 'official',
                name: 'Guangzhou 1',
                names: { en: 'Guangzhou 1', 'zh-CN': '广州 1' },
                rtt: 16,
              },
            ],
            own: [],
          }),
          disconnect(id) {
            const entry = details.get(id)
            if (!entry) return false
            entry.connection = { state: 'offline', disconnected: true }
            return true
          },
        }
      },
    }

    const fleetSvc = new HostsService(
      {
        ...ctx,
        cloud: () => true,
        locale: () => 'en',
        emit(id, data) {
          fleetEmitted.push({ id, data })
        },
      },
      fleetHub,
      undefined,
      undefined,
      { fleetPollMs: 40 },
    )

    // Validation guards for fleetTopology action.
    await assert.rejects(
      () => fleetSvc.handle(1, ++token, { action: 'fleetTopology', active: true }),
      { code: 'invalid_session_id' },
    )
    await assert.rejects(
      () => fleetSvc.handle(0, ++token, { action: 'fleetTopology', active: 'yes' }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () => fleetSvc.handle(0, ++token, { action: 'fleetTopology', active: true, extra: 1 }),
      { code: 'unexpected_field' },
    )

    // Activating Fleet before list/start must NOT start RemoteHub or dial any host.
    const preStart = await fleetSvc.handle(0, ++token, { action: 'fleetTopology', active: true })
    assert.deepEqual(preStart, { active: true })
    assert.equal(fleetHubStarted, false)
    assert.equal(readCounts.size, 0)
    await fleetSvc.handle(0, ++token, { action: 'fleetTopology', active: false })

    // Normal start via list: exposes selfDeviceId and omits fleetStatus while Fleet is inactive.
    const listed = await fleetSvc.handle(0, ++token, { action: 'list' })
    assert.equal(listed.selfDeviceId, SELF_DEV_ID)
    assert.equal(listed.hosts.find((h) => h.id === HOST_FAST).fleetStatus, undefined)
    assert.equal(readCounts.size, 0)

    // Activating Fleet polls online hosts independently (HOST_FAST and HOST_OLD succeed even
    // while HOST_SLOW is still hanging; HOST_OFF is never polled).
    fleetEmitted.length = 0
    await fleetSvc.handle(0, ++token, { action: 'fleetTopology', active: true })
    await waitFor(() => {
      const latest = fleetEmitted.at(-1)?.data
      return Boolean(
        latest?.hosts?.find((h) => h.id === HOST_FAST)?.fleetStatus &&
        latest?.hosts?.find((h) => h.id === HOST_OLD)?.fleetStatus,
      )
    })

    const snap1 = assertNoSecrets(fleetEmitted.at(-1).data, [
      '203.0.113.77',
      'user:pass',
      'token=abc',
      '9a8b',
    ])
    assert.equal(readCounts.get(HOST_OFF), undefined)
    assert.equal(readCounts.get(HOST_SLOW), 1)
    assert.equal(snap1.hosts.find((h) => h.id === HOST_SLOW).fleetStatus, undefined)

    const fastStatus = snap1.hosts.find((h) => h.id === HOST_FAST).fleetStatus
    assert.equal(fastStatus.report, 'ok')
    assert.equal(fastStatus.devices.length, 2)
    assert.equal(fastStatus.sessions.length, 2)
    assert.equal(fastStatus.sessions[0].address, '192.168.1.50')
    assert.deepEqual(fastStatus.sessions[0].standby, {
      via: 'official-relay',
      relay: 'Guangzhou 1',
    })
    assert.equal(fastStatus.sessions[1].address, undefined)
    assert.deepEqual(
      fastStatus.relays.map((r) => ({ pool: r.pool, name: r.name, state: r.state })),
      [
        { pool: 'official', name: 'Guangzhou 1', state: 'connected' },
        { pool: 'own', name: 'Office Relay', state: 'connected' },
      ],
    )

    const oldStatus = snap1.hosts.find((h) => h.id === HOST_OLD).fleetStatus
    assert.equal(oldStatus.report, 'old')
    assert.deepEqual(oldStatus.sessions, [])

    // Transient failure + malformed reply keep last valid status while host remains online,
    // then next poll refreshes with updated RTT.
    failFastOnce = true
    const countBeforeRetry = readCounts.get(HOST_FAST)
    await waitFor(() => readCounts.get(HOST_FAST) >= countBeforeRetry + 2)
    assert.equal(
      fleetEmitted.at(-1).data.hosts.find((h) => h.id === HOST_FAST).fleetStatus.sessions[0].rtt,
      8,
    )
    returnMalformedFast = true
    fastRtt = 5
    await waitFor(
      () =>
        fleetEmitted.at(-1).data.hosts.find((h) => h.id === HOST_FAST)?.fleetStatus?.sessions?.[0]
          ?.rtt === 5,
    )

    // Generation bump / stale in-flight reply for HOST_SLOW is discarded cleanly.
    generations.set(HOST_SLOW, 2)
    emitFleetEvent({ type: 'closed', hostId: HOST_SLOW })
    slowGate.resolve({
      generation: 1,
      status: {
        state: 'on',
        hostName: 'Stale Slow Lab',
        systemName: 'slow-lab',
        devices: [{ id: 'stale-dev', name: 'Stale', kind: 'ios', addedAt: 1, lastConnectedAt: 1 }],
        online: ['stale-dev'],
        sessions: [],
        plainTextKey: false,
        direct: { state: 'off' },
      },
    })
    await new Promise((r) => setTimeout(r, 30))
    assert.equal(
      fleetEmitted.at(-1).data.hosts.find((h) => h.id === HOST_SLOW).fleetStatus,
      undefined,
    )

    // Disconnecting HOST_FAST invalidates its cached fleetStatus immediately and stops polling it.
    const latestRev = fleetEmitted.at(-1).data.revision
    const afterDrop = await fleetSvc.handle(0, ++token, {
      action: 'disconnect',
      hostId: HOST_FAST,
      confirmed: true,
      expectedRevision: latestRev,
    })
    assert.equal(afterDrop.hosts.find((h) => h.id === HOST_FAST).fleetStatus, undefined)
    const fastReadsAfterDrop = readCounts.get(HOST_FAST)
    await new Promise((r) => setTimeout(r, 90))
    assert.equal(readCounts.get(HOST_FAST), fastReadsAfterDrop)

    // Deactivating Fleet stops all remaining pollers and clears cached fleetStatus.
    fleetEmitted.length = 0
    await fleetSvc.handle(0, ++token, { action: 'fleetTopology', active: false })
    assert.equal(
      fleetEmitted.at(-1)?.data.hosts.find((h) => h.id === HOST_OLD).fleetStatus,
      undefined,
    )
    const oldReadsAfterStop = readCounts.get(HOST_OLD)
    await new Promise((r) => setTimeout(r, 90))
    assert.equal(readCounts.get(HOST_OLD), oldReadsAfterStop)

    await fleetSvc.close()
  }

  // 17. Multi-host workspacePage aggregation & workspaceChanged push invalidation through HostsService.
  {
    const HOST_1 = '111111111111111111111111111111a1'
    const HOST_2 = '222222222222222222222222222222b2'
    const HOST_OFFLINE = '333333333333333333333333333333c3'

    let wsHubStarted = false
    const wsListeners = new Set()
    const emitWsHub = (event) => {
      for (const listener of [...wsListeners]) listener(event)
    }
    const wsGens = new Map([
      [HOST_1, 1],
      [HOST_2, 1],
    ])
    const wsDetails = new Map([
      [
        HOST_1,
        {
          id: HOST_1,
          name: 'Alpha Box',
          platform: 'darwin',
          version: '0.1.99',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'online', address: { host: '192.168.1.20', port: 47821 }, rtt: 3 },
        },
      ],
      [
        HOST_2,
        {
          id: HOST_2,
          name: 'Beta Box',
          platform: 'linux',
          version: '0.1.99',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'online', address: { host: '192.168.1.21', port: 47821 }, rtt: 5 },
        },
      ],
      [
        HOST_OFFLINE,
        {
          id: HOST_OFFLINE,
          name: 'Offline Box',
          platform: 'win32',
          version: '0.1.99',
          lastOnlineAt: 1_700_000_000_000,
          connection: { state: 'offline' },
        },
      ],
    ])

    let host1SessionCalls = 0
    const host2SlowGate = Promise.withResolvers()
    const host1Port = {
      async request(method) {
        if (method === 'sessions.list') {
          host1SessionCalls += 1
          return [
            {
              id: 'sess-real-alpha-1',
              agentId: 'codex',
              projectPath: '/work/kettu-core',
              scratch: false,
              title: 'Fix multi-host workspace aggregation',
              status: 'ready',
              attention: 'unread',
              permissionCount: 0,
              createdAt: 100,
              updatedAt: 500,
              parentId: null,
              origin: 'user',
              routine: null,
              description: null,
              missing: false,
              branch: 'main',
              pr: null,
              cache: null,
              model: null,
              pinnedAt: null,
              archivedAt: null,
              acpSessionId: null,
            },
          ]
        }
        if (method === 'tasks.list') {
          return [
            {
              id: 'task-real-alpha-1',
              projectPath: '/work/kettu-core',
              title: 'Ship release checklist',
              workflowId: 'ship',
              workflowName: 'Release Flow',
              status: 'running',
              end: null,
              steps: [],
              at: 1,
              needsYou: true,
              error: false,
              running: true,
              branch: 'release',
              worktreePath: null,
              agents: ['codex'],
              pinnedAt: null,
              archivedAt: null,
              unread: true,
              createdAt: 100,
              updatedAt: 600,
            },
          ]
        }
        if (method === 'routines.list') return { routines: [], problem: null }
        if (method === 'artifacts.list') return []
        if (method === 'bots.list') return { bots: [], requests: [], channels: [] }
        if (method === 'sessions.search') return { hits: [] }
        const err = new Error('unknown_method')
        err.name = 'PortRequestError'
        err.code = 'unknown_method'
        throw err
      },
    }
    const host2Port = {
      async request(method) {
        if (method === 'sessions.list') {
          return await host2SlowGate.promise
        }
        return []
      },
    }

    const wsEmitted = []
    const wsHub = {
      async start() {
        wsHubStarted = true
      },
      subscribe(fn) {
        wsListeners.add(fn)
        return () => wsListeners.delete(fn)
      },
      identityStatus() {
        return { plainTextKey: false, keyFailed: false, degraded: false }
      },
      settingsGeneration(id) {
        return wsDetails.get(id)?.connection.state === 'online' ? (wsGens.get(id) ?? null) : null
      },
      workspacePort(id) {
        const gen = this.settingsGeneration(id)
        if (gen === null) {
          const err = new Error('agent_unavailable')
          err.name = 'PreviewError'
          err.code = 'agent_unavailable'
          throw err
        }
        return { generation: gen, port: id === HOST_1 ? host1Port : host2Port }
      },
      list() {
        return [...wsDetails.values()].map((d) => ({
          id: d.id,
          name: d.name,
          platform: d.platform,
          online: d.connection.state === 'online',
          state: d.connection.state,
          version: d.version,
        }))
      },
      client() {
        return {
          statusOf: (id) => wsDetails.get(id) ?? null,
          disconnect(id) {
            const entry = wsDetails.get(id)
            if (!entry) return false
            entry.connection = { state: 'offline', disconnected: true }
            return true
          },
        }
      },
    }

    const wsSvc = new HostsService(
      {
        ...ctx,
        locale: () => 'en',
        emit(id, data) {
          wsEmitted.push({ id, data })
        },
      },
      wsHub,
    )

    // Before list/start: workspacePage never starts RemoteHub and fails closed with agent_unavailable.
    await assert.rejects(
      () => wsSvc.handle(0, ++token, { action: 'workspacePage', hostId: HOST_1, kind: 'sessions' }),
      { code: 'agent_unavailable' },
    )
    assert.equal(wsHubStarted, false)

    await wsSvc.handle(0, ++token, { action: 'list' })

    // Offline host fails closed with agent_unavailable; unknown host fails with not_found.
    await assert.rejects(
      () =>
        wsSvc.handle(0, ++token, {
          action: 'workspacePage',
          hostId: HOST_OFFLINE,
          kind: 'sessions',
        }),
      { code: 'agent_unavailable' },
    )
    await assert.rejects(
      () =>
        wsSvc.handle(0, ++token, {
          action: 'workspacePage',
          hostId: HOST_UNKNOWN,
          kind: 'sessions',
        }),
      { code: 'not_found' },
    )

    // Multiple hosts run in parallel: slow HOST_2 never blocks HOST_1.
    const slowPromise = wsSvc.handle(0, ++token, {
      action: 'workspacePage',
      hostId: HOST_2,
      kind: 'sessions',
    })
    const fastPage = await wsSvc.handle(0, ++token, {
      action: 'workspacePage',
      hostId: HOST_1,
      kind: 'sessions',
    })
    assert.equal(fastPage.action, 'workspacePage')
    assert.equal(fastPage.hostId, HOST_1)
    assert.equal(fastPage.kind, 'sessions')
    assert.equal(fastPage.total, 1)
    assert.equal(fastPage.items[0].id, 'sess-real-alpha-1')
    assert.equal(fastPage.items[0].target, 'sessions')
    assert.equal(fastPage.items[0].unread, true)
    assert.equal(host1SessionCalls, 1)

    host2SlowGate.resolve([])
    const slowPage = await slowPromise
    assert.deepEqual(slowPage.items, [])
    assert.equal(slowPage.total, 0)

    // HostEvent pushes { event: 'workspaceChanged', hostId, kind } and invalidates cache.
    wsEmitted.length = 0
    emitWsHub({ type: 'event', hostId: HOST_1, event: { type: 'session.patches', batch: {} } })
    assert.equal(wsEmitted.length, 0)

    emitWsHub({ type: 'event', hostId: HOST_1, event: { type: 'session.summary', summary: {} } })
    assert.deepEqual(wsEmitted.at(-1)?.data, {
      event: 'workspaceChanged',
      hostId: HOST_1,
      kind: 'sessions',
    })

    // Re-fetching after invalidation hits the remote host again.
    await wsSvc.handle(0, ++token, { action: 'workspacePage', hostId: HOST_1, kind: 'sessions' })
    assert.equal(host1SessionCalls, 2)

    // Closed / disconnect emits host-wide workspaceChanged (without kind).
    wsEmitted.length = 0
    emitWsHub({ type: 'closed', hostId: HOST_1 })
    assert.ok(
      wsEmitted.some(
        (entry) =>
          entry.data?.event === 'workspaceChanged' &&
          entry.data.hostId === HOST_1 &&
          entry.data.kind === undefined,
      ),
    )

    await wsSvc.close()
  }

  // --- WSL discovery, multi-distro adding, and management (isolated, no wsl.exe) ---
  {
    const WSL_HOST = 'dddddddddddddddddddddddddddddddd'
    const wslCalls = []
    const wslListeners = new Set()
    const wslEmitted = []
    const wslDetails = new Map([
      [
        WSL_HOST,
        {
          id: WSL_HOST,
          publicKey: SECRET_PUBLIC_KEY,
          name: 'Ubuntu-24.04',
          platform: 'linux',
          version: '0.9.9',
          addresses: [],
          addedAt: 1_700_000_000_000,
          lastOnlineAt: 1_700_000_900_000,
          removed: false,
          wsl: { distro: 'Ubuntu-24.04', startup: 'on_demand' },
          connection: { state: 'online', address: { host: '127.0.0.1', port: 44123 } },
        },
      ],
    ])
    const wslClient = {
      statusOf: (id) => wslDetails.get(id) ?? null,
      knownHosts: () => [...wslDetails.values()],
      addWsl: (pairId, distro, startup, model) => {
        wslCalls.push({ op: 'addWsl', pairId, distro, startup, model })
      },
      manageWsl: async (hostId, action) => {
        wslCalls.push({ op: 'manageWsl', hostId, action })
        if (action.kind === 'startup') {
          wslDetails.get(hostId).wsl = { distro: 'Ubuntu-24.04', startup: action.startup }
        }
        if (action.kind === 'disconnect') {
          wslDetails.get(hostId).connection = { state: 'offline', wslPaused: 'disconnected' }
        }
        if (action.kind === 'uninstall') {
          wslDetails.delete(hostId)
        }
        return { ok: true }
      },
      closePairing: (pairId) => {
        wslCalls.push({ op: 'closePairing', pairId })
      },
    }
    const wslHub = {
      start: async () => {},
      subscribe: (fn) => {
        wslListeners.add(fn)
        return () => wslListeners.delete(fn)
      },
      list: () =>
        [...wslDetails.values()].map((d) => ({
          id: d.id,
          name: d.name,
          platform: d.platform,
          online: d.connection.state === 'online',
          state: d.connection.state,
          version: d.version,
          via: 'wsl',
        })),
      client: () => wslClient,
      settingsGeneration: (id) => (wslDetails.get(id)?.connection.state === 'online' ? 1 : null),
      deviceId: () => '11111111111111111111111111111111',
      identityStatus: () => ({ plainTextKey: false, keyFailed: false, degraded: false }),
    }
    const wslCtx = {
      profile: 'default',
      locale: () => 'en',
      cloud: () => false,
      emit: (id, data) => wslEmitted.push({ id, data }),
    }

    // Non-Windows fails closed without invoking listWslDistros.
    let listCalled = 0
    const macWslSvc = new HostsService(wslCtx, wslHub, undefined, undefined, {
      platform: 'darwin',
      listWslDistros: async () => {
        listCalled += 1
        return { state: 'ok', distros: [] }
      },
    })
    const macDistros = await macWslSvc.handle(0, ++token, { action: 'wslDistros' })
    assert.equal(listCalled, 0)
    assert.deepEqual(macDistros, {
      action: 'wslDistros',
      distros: { state: 'failed', reason: 'unsupported_platform' },
    })
    await assert.rejects(
      () => macWslSvc.handle(0, ++token, { action: 'addWsl', distro: 'Ubuntu' }),
      {
        code: 'unsupported_op',
      },
    )
    await macWslSvc.close()

    // Windows isolated test with mocked distro list.
    const winWslSvc = new HostsService(wslCtx, wslHub, undefined, undefined, {
      platform: 'win32',
      listWslDistros: async () => ({
        state: 'ok',
        distros: [
          { name: 'Ubuntu-24.04', state: 'running', version: 2, isDefault: true, hostId: WSL_HOST },
          { name: 'Debian', state: 'stopped', version: 2, isDefault: false },
          { name: 'Legacy1', state: 'stopped', version: 1, isDefault: false },
        ],
      }),
    })
    const initialWsl = await winWslSvc.handle(0, ++token, { action: 'list' })
    assert.equal(initialWsl.hosts.length, 1)
    assert.deepEqual(initialWsl.hosts[0].wsl, { distro: 'Ubuntu-24.04', startup: 'on_demand' })
    assert.equal(initialWsl.hosts[0].via, 'wsl')
    assert.equal(initialWsl.wslAdds, undefined)

    // WSL hosts cannot use updateRelay.
    await assert.rejects(
      () =>
        winWslSvc.handle(0, ++token, {
          action: 'updateRelay',
          hostId: WSL_HOST,
          expectedRevision: initialWsl.revision,
          link: validLink,
        }),
      { code: 'operation_restricted' },
    )

    const listed = await winWslSvc.handle(0, ++token, { action: 'wslDistros' })
    assert.equal(listed.action, 'wslDistros')
    assert.equal(listed.distros.state, 'ok')
    assert.equal(listed.distros.distros.length, 3)
    assert.equal(listed.distros.distros[0].hostId, WSL_HOST)

    // Multi-distro addWsl tracks steps, linked-in-place, failure secret redaction, cancel & dismiss.
    const addDebian = await winWslSvc.handle(0, ++token, {
      action: 'addWsl',
      distro: 'Debian',
      startup: 'on_launch',
    })
    assert.equal(addDebian.wslAdds.length, 1)
    const debianPairId = addDebian.wslAdds[0].pairId
    assert.equal(addDebian.wslAdds[0].distro, 'Debian')
    assert.equal(addDebian.wslAdds[0].startup, 'on_launch')
    assert.equal(addDebian.wslAdds[0].phase, 'working')
    assert.equal(addDebian.wslAdds[0].step, 'waking')

    const addArch = await winWslSvc.handle(0, ++token, {
      action: 'addWsl',
      distro: 'Arch',
    })
    assert.equal(addArch.wslAdds.length, 2)
    const archPairId = addArch.wslAdds.find((a) => a.distro === 'Arch').pairId

    // Emit installing -> added (linked) for Debian, and failed (with secret detail) for Arch.
    wslEmitted.length = 0
    for (const fn of wslListeners) {
      fn({
        type: 'pairing',
        pairId: debianPairId,
        state: { state: 'wsl', step: 'installing', version: '0.10.0' },
      })
    }
    assert.equal(
      wslEmitted.at(-1).data.wslAdds.find((a) => a.pairId === debianPairId).step,
      'installing',
    )
    assert.equal(
      wslEmitted.at(-1).data.wslAdds.find((a) => a.pairId === debianPairId).version,
      '0.10.0',
    )

    for (const fn of wslListeners) {
      fn({
        type: 'pairing',
        pairId: debianPairId,
        state: {
          state: 'added',
          updated: true,
          host: {
            id: 'eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee',
            publicKey: SECRET_PUBLIC_KEY,
            name: 'Debian',
            platform: 'linux',
            version: '0.10.0',
            deviceName: 'My Desktop',
            addresses: [],
            addedAt: 1_700_000_000_000,
            lastOnlineAt: 1_700_000_000_000,
            removed: false,
            connection: { state: 'online', address: { host: '127.0.0.1', port: 44123 } },
          },
        },
      })
    }
    const debianDone = assertNoSecrets(wslEmitted.at(-1).data).wslAdds.find(
      (a) => a.pairId === debianPairId,
    )
    assert.equal(debianDone.phase, 'added')
    assert.equal(debianDone.linked, true)

    for (const fn of wslListeners) {
      fn({
        type: 'pairing',
        pairId: archPairId,
        state: { state: 'failed', reason: 'wsl_install', detail: SECRET_STDERR },
      })
    }
    const archFailed = assertNoSecrets(wslEmitted.at(-1).data).wslAdds.find(
      (a) => a.pairId === archPairId,
    )
    assert.equal(archFailed.phase, 'failed')
    assert.equal(archFailed.reason, 'wsl_install')

    const afterDismiss = await winWslSvc.handle(0, ++token, { action: 'dismissWslAdd' })
    assert.equal(afterDismiss.wslAdds, undefined)

    // Management actions: setWslStartup, wakeWsl, disconnectWsl, uninstallWsl.
    const setStartupReply = await winWslSvc.handle(0, ++token, {
      action: 'setWslStartup',
      hostId: WSL_HOST,
      startup: 'manual',
    })
    assert.deepEqual(setStartupReply, { action: 'setWslStartup', hostId: WSL_HOST, ok: true })
    const wakeReply = await winWslSvc.handle(0, ++token, { action: 'wakeWsl', hostId: WSL_HOST })
    assert.deepEqual(wakeReply, { action: 'wakeWsl', hostId: WSL_HOST, ok: true })
    const discReply = await winWslSvc.handle(0, ++token, {
      action: 'disconnectWsl',
      hostId: WSL_HOST,
    })
    assert.deepEqual(discReply, { action: 'disconnectWsl', hostId: WSL_HOST, ok: true })

    // uninstallWsl requires confirmed: true.
    await assert.rejects(
      () => winWslSvc.handle(0, ++token, { action: 'uninstallWsl', hostId: WSL_HOST }),
      { code: 'invalid_request' },
    )
    const uninstallReply = await winWslSvc.handle(0, ++token, {
      action: 'uninstallWsl',
      hostId: WSL_HOST,
      confirmed: true,
      data: true,
    })
    assert.deepEqual(uninstallReply, { action: 'uninstallWsl', hostId: WSL_HOST, ok: true })
    assert.deepEqual(wslCalls.at(-1), {
      op: 'manageWsl',
      hostId: WSL_HOST,
      action: { kind: 'uninstall', data: true },
    })
    await winWslSvc.close()
  }

  // --- connectAll batch pairing, single matchPairing, and groupCodeOf (isolated) ---
  {
    const batchCalls = []
    const batchListeners = new Set()
    const batchEmitted = []
    let batchRelayEnabled = false
    const batchCandidates = [
      { id: 'cand-alpha-1', name: 'Alpha Mac', platform: 'darwin' },
      { id: 'cand-beta-2', name: 'Beta Linux', platform: 'linux' },
    ]
    const relayIdByCandidate = new Map([
      ['cand-alpha-1', 'aaaaaaaaaaaaaaaaaaaaaaaaaa'],
      ['cand-beta-2', 'bbbbbbbbbbbbbbbbbbbbbbbbbb'],
    ])
    const batchRelay = {
      snapshot: () =>
        batchRelayEnabled
          ? { state: 'ready', enabled: true, candidates: batchCandidates }
          : { state: 'off', enabled: false, candidates: [] },
      enable: async () => {
        batchRelayEnabled = true
      },
      refresh: async () => {},
      disable: () => {
        batchRelayEnabled = false
      },
      pair: (pairId, candidateId, model) => {
        batchCalls.push({ op: 'pair', pairId, candidateId, model })
      },
      pairGroup: async (pairs, model) => {
        batchCalls.push({ op: 'pairGroup', pairs, model })
        const map = new Map()
        for (const p of pairs) {
          map.set(p.pairId, relayIdByCandidate.get(p.candidateId))
        }
        return map
      },
    }
    const batchClient = {
      statusOf: () => null,
      matchPairing: (pairId, match, reverse) => {
        batchCalls.push({ op: 'matchPairing', pairId, match, reverse })
        return true
      },
      closePairing: (pairId) => {
        batchCalls.push({ op: 'closePairing', pairId })
      },
    }
    const batchHub = {
      relay: batchRelay,
      start: async () => {},
      subscribe: (fn) => {
        batchListeners.add(fn)
        return () => batchListeners.delete(fn)
      },
      list: () => [],
      client: () => batchClient,
      settingsGeneration: () => null,
      identityStatus: () => ({ plainTextKey: false, keyFailed: false, degraded: false }),
    }
    const batchSvc = new HostsService(
      {
        profile: 'default',
        locale: () => 'en',
        cloud: () => true,
        emit: (id, data) => batchEmitted.push({ id, data }),
      },
      batchHub,
    )
    const snap0 = await batchSvc.handle(0, ++token, { action: 'list' })
    const snapEnabled = await batchSvc.handle(0, ++token, {
      action: 'enableRelay',
      confirmed: true,
      revision: snap0.revision,
    })
    // Enabling relay must never auto-start connectAll or pairRelay.
    assert.equal(batchCalls.length, 0)
    assert.equal(snapEnabled.connectAll, undefined)

    // Single pairRelay + matchPairing(true)
    const singleStart = await batchSvc.handle(0, ++token, {
      action: 'pairRelay',
      candidateId: 'cand-alpha-1',
      confirmed: true,
      revision: snapEnabled.revision,
    })
    const singleId = singleStart.pairing.pairId
    for (const fn of batchListeners) {
      fn({
        type: 'pairing',
        pairId: singleId,
        state: {
          state: 'compare',
          code: '112233',
          matched: false,
          transcript: {
            hash: Buffer.alloc(32, 1).toString('base64url'),
            hostNonce: Buffer.alloc(32, 2).toString('base64url'),
            deviceNonce: Buffer.alloc(32, 3).toString('base64url'),
          },
        },
      })
    }
    const matchedSingle = await batchSvc.handle(0, ++token, {
      action: 'matchPairing',
      pairId: singleId,
      match: true,
    })
    assert.equal(matchedSingle.pairing.matched, true)
    assert.deepEqual(batchCalls.at(-1), {
      op: 'matchPairing',
      pairId: singleId,
      match: true,
      reverse: false,
    })
    await batchSvc.handle(0, ++token, { action: 'cancelPairing', pairId: singleId })
    const afterSingleDismiss = await batchSvc.handle(0, ++token, { action: 'dismissPairing' })

    // Explicit pairRelayAll starts batch via pairGroup and computes unified 6-digit groupCode.
    const batchStart = await batchSvc.handle(0, ++token, {
      action: 'pairRelayAll',
      revision: afterSingleDismiss.revision,
    })
    assert.equal(batchStart.connectAll.entries.length, 2)
    assert.equal(batchCalls.at(-1).op, 'pairGroup')
    const [e1, e2] = batchStart.connectAll.entries

    const t1Hash = Buffer.alloc(32, 11).toString('base64url')
    const t2Hash = Buffer.alloc(32, 22).toString('base64url')
    batchEmitted.length = 0
    for (const fn of batchListeners) {
      fn({
        type: 'pairing',
        pairId: e1.pairId,
        state: {
          state: 'compare',
          code: '445566',
          matched: false,
          transcript: {
            hash: t1Hash,
            hostNonce: Buffer.alloc(32, 12).toString('base64url'),
            deviceNonce: Buffer.alloc(32, 13).toString('base64url'),
          },
        },
      })
      fn({
        type: 'pairing',
        pairId: e2.pairId,
        state: {
          state: 'compare',
          code: '778899',
          matched: false,
          transcript: {
            hash: t2Hash,
            hostNonce: Buffer.alloc(32, 23).toString('base64url'),
            deviceNonce: Buffer.alloc(32, 24).toString('base64url'),
          },
        },
      })
    }
    // Wait a microtask/tick for async SHA-256 groupCodeOf to resolve and emit.
    await new Promise((resolve) => setTimeout(resolve, 25))
    const withGroupCode = assertNoSecrets(batchEmitted.at(-1).data, [
      t1Hash,
      t2Hash,
      'transcript',
      'hostNonce',
      'deviceNonce',
    ])
    assert.match(withGroupCode.connectAll.groupCode, /^\d{6}$/)

    // matchPairingAll confirms both entries.
    const afterMatchAll = await batchSvc.handle(0, ++token, {
      action: 'matchPairingAll',
      match: true,
    })
    assert.equal(
      afterMatchAll.connectAll.entries.every((entry) => entry.matched === true),
      true,
    )

    // Cancel and dismiss batch cleanly.
    const afterCancelAll = await batchSvc.handle(0, ++token, { action: 'cancelPairingAll' })
    assert.equal(
      afterCancelAll.connectAll.entries.every((entry) => entry.phase === 'cancelled'),
      true,
    )
    const afterDismissAll = await batchSvc.handle(0, ++token, { action: 'dismissPairingAll' })
    assert.equal(afterDismissAll.connectAll, undefined)
    await batchSvc.close()
  }

  // --- Headless host remotePair + remote paired devices list (isolated) ---
  {
    const DAEMON_HOST = '12121212121212121212121212121212'
    const DESKTOP_HOST = '34343434343434343434343434343434'
    const SELF_DEV_ID = 'aaaa1111bbbb2222cccc3333dddd4444'
    const OTHER_DEV_ID = 'eeee5555ffff66660000777711118888'
    const adminListeners = new Set()
    const adminEmitted = []
    const adminCalls = []
    let daemonOnline = true
    let selfName = 'My Laptop'

    const daemonPort = {
      request: async (method, params) => {
        adminCalls.push({ host: DAEMON_HOST, method, params })
        switch (method) {
          case 'remote.pair': {
            // Simulate early remote.pairing event arriving BEFORE remote.pair resolves!
            for (const fn of adminListeners) {
              fn({
                type: 'event',
                hostId: DAEMON_HOST,
                event: {
                  type: 'remote.pairing',
                  codeId: 77,
                  pairing: {
                    state: 'waiting',
                    link: validLink,
                    expiresAt: 1_800_000_000_000,
                  },
                },
              })
            }
            return 77
          }
          case 'remote.answerPairing':
            return null
          case 'remote.closePairing':
            return null
          case 'remote.activity':
            return [{ at: 1_700_000_123_000, kind: 'connected', via: 'relay' }]
          case 'remote.renameDevice':
            if (params.id === SELF_DEV_ID) selfName = params.name
            return null
          case 'remote.removeDevice':
            return null
          default:
            throw new Error(`unexpected ${method}`)
        }
      },
    }
    const adminHub = {
      start: async () => {},
      subscribe: (fn) => {
        adminListeners.add(fn)
        return () => adminListeners.delete(fn)
      },
      list: () => [
        {
          id: DAEMON_HOST,
          name: 'Headless Box',
          platform: 'linux',
          online: daemonOnline,
          state: daemonOnline ? 'online' : 'offline',
          version: '0.10.0',
        },
        {
          id: DESKTOP_HOST,
          name: 'Desktop Mac',
          platform: 'darwin',
          online: true,
          state: 'online',
          version: '0.10.0',
        },
      ],
      client: () => ({
        statusOf: (id) => ({
          id,
          publicKey: SECRET_PUBLIC_KEY,
          name: id === DAEMON_HOST ? 'Headless Box' : 'Desktop Mac',
          platform: id === DAEMON_HOST ? 'linux' : 'darwin',
          version: '0.10.0',
          addresses: [],
          addedAt: 1_700_000_000_000,
          lastOnlineAt: 1_700_000_100_000,
          removed: false,
          connection: {
            state: id === DAEMON_HOST && !daemonOnline ? 'offline' : 'online',
            address: { host: '127.0.0.1', port: 44123 },
          },
        }),
      }),
      settingsGeneration: (id) => (id === DAEMON_HOST && !daemonOnline ? null : 3),
      workspacePort: (id) => {
        if (id === DAEMON_HOST && !daemonOnline) throw new Error('offline')
        return { generation: 3, port: daemonPort }
      },
      updatesPort: (id) => ({
        info: async () => ({
          version: '0.10.0',
          platform: id === DAEMON_HOST ? 'linux' : 'darwin',
          arch: 'x64',
          install: 'script',
          service: id === DAEMON_HOST,
          remotePair: id === DAEMON_HOST,
          remoteSwitch: false,
        }),
      }),
      readRemoteStatus: async () => ({
        generation: 3,
        status: {
          state: 'running',
          plainTextKey: false,
          online: [SELF_DEV_ID],
          sessions: [{ device: SELF_DEV_ID, via: 'lan' }],
          account: null,
          devices: [
            {
              id: SELF_DEV_ID,
              name: selfName,
              kind: 'desktop',
              platform: 'win32',
              model: 'Oinas Desktop',
              addedAt: 1_700_000_000_000,
              lastConnectedAt: 1_700_000_900_000,
              account: null,
            },
            {
              id: OTHER_DEV_ID,
              name: 'Phone',
              kind: 'ios',
              platform: 'ios',
              model: 'iPhone',
              addedAt: 1_700_000_000_000,
              lastConnectedAt: 1_700_000_500_000,
              account: null,
            },
          ],
        },
      }),
      deviceId: () => SELF_DEV_ID,
      identityStatus: () => ({ plainTextKey: false, keyFailed: false, degraded: false }),
    }
    const adminSvc = new HostsService(
      {
        profile: 'default',
        locale: () => 'en',
        cloud: () => false,
        emit: (id, data) => adminEmitted.push({ id, data }),
      },
      adminHub,
    )
    await adminSvc.handle(0, ++token, { action: 'list' })

    // Remote devices list shows canPair=true on daemon, false on desktop, and marks selfDevice.
    const daemonDevices = await adminSvc.handle(0, ++token, {
      action: 'remoteDevices',
      hostId: DAEMON_HOST,
    })
    assert.equal(daemonDevices.canPair, true)
    assert.equal(daemonDevices.isDaemon, true)
    assert.equal(daemonDevices.devices.length, 2)
    assert.equal(daemonDevices.devices.find((d) => d.id === SELF_DEV_ID).selfDevice, true)
    assert.equal(daemonDevices.devices.find((d) => d.id === OTHER_DEV_ID).selfDevice, false)

    const desktopDevices = await adminSvc.handle(0, ++token, {
      action: 'remoteDevices',
      hostId: DESKTOP_HOST,
    })
    assert.equal(desktopDevices.canPair, false)

    // Non-daemon host refuses remotePairStart.
    await assert.rejects(
      () => adminSvc.handle(0, ++token, { action: 'remotePairStart', hostId: DESKTOP_HOST }),
      { code: 'operation_restricted' },
    )

    // Headless daemon starts remotePair and captures early 'waiting' event!
    const pairStarted = await adminSvc.handle(0, ++token, {
      action: 'remotePairStart',
      hostId: DAEMON_HOST,
    })
    assert.equal(pairStarted.codeId, 77)
    assert.equal(pairStarted.phase, 'waiting')
    assert.equal(pairStarted.link, validLink)

    // Push confirm -> answer -> added
    adminEmitted.length = 0
    for (const fn of adminListeners) {
      fn({
        type: 'event',
        hostId: DAEMON_HOST,
        event: {
          type: 'remote.pairing',
          codeId: 77,
          pairing: {
            state: 'confirm',
            attempt: 'handshake-2',
            code: '654321',
            device: {
              name: 'iPad Pro',
              kind: 'ios',
              platform: 'ios',
              model: 'iPad Pro',
              known: false,
            },
          },
        },
      })
    }
    assert.equal(adminEmitted.at(-1).data.event, 'remotePair')
    assert.equal(adminEmitted.at(-1).data.session.phase, 'confirm')
    assert.equal(adminEmitted.at(-1).data.session.code, '654321')

    assert.equal(adminEmitted.at(-1).data.session.attempt, 'handshake-2')
    const callsBeforeStale = adminCalls.length
    await assert.rejects(
      () =>
        adminSvc.handle(0, ++token, {
          action: 'remotePairAnswer',
          hostId: DAEMON_HOST,
          codeId: 77,
          attempt: 'handshake-1',
          add: true,
          name: 'Work iPad',
        }),
      { code: 'conflict' },
    )
    assert.equal(adminCalls.length, callsBeforeStale)
    await adminSvc.handle(0, ++token, {
      action: 'remotePairAnswer',
      attempt: 'handshake-2',
      hostId: DAEMON_HOST,
      codeId: 77,
      add: true,
      name: 'Work iPad',
    })
    assert.deepEqual(adminCalls.at(-1), {
      host: DAEMON_HOST,
      method: 'remote.answerPairing',
      params: { codeId: 77, attempt: 'handshake-2', add: true, name: 'Work iPad' },
    })

    // Activity & rename device
    const activity = await adminSvc.handle(0, ++token, {
      action: 'remoteDeviceActivity',
      hostId: DAEMON_HOST,
      deviceId: SELF_DEV_ID,
    })
    assert.equal(activity.events.length, 1)
    assert.equal(activity.events[0].kind, 'connected')

    const renamed = await adminSvc.handle(0, ++token, {
      action: 'remoteRenameDevice',
      hostId: DAEMON_HOST,
      deviceId: SELF_DEV_ID,
      name: 'Studio Laptop',
    })
    assert.equal(renamed.devices.find((d) => d.id === SELF_DEV_ID).name, 'Studio Laptop')

    // Removing another device is rejected with operation_restricted; removing self requires confirmed: true.
    await assert.rejects(
      () =>
        adminSvc.handle(0, ++token, {
          action: 'remoteRemoveDevice',
          hostId: DAEMON_HOST,
          deviceId: OTHER_DEV_ID,
          confirmed: true,
        }),
      { code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        adminSvc.handle(0, ++token, {
          action: 'remoteRemoveDevice',
          hostId: DAEMON_HOST,
          deviceId: SELF_DEV_ID,
        }),
      { code: 'invalid_request' },
    )
    const removedSelf = await adminSvc.handle(0, ++token, {
      action: 'remoteRemoveDevice',
      hostId: DAEMON_HOST,
      deviceId: SELF_DEV_ID,
      confirmed: true,
    })
    assert.equal(removedSelf.removed, true)

    // Disconnect invalidates active pairing session cleanly.
    await adminSvc.handle(0, ++token, { action: 'remotePairStart', hostId: DAEMON_HOST })
    adminEmitted.length = 0
    daemonOnline = false
    for (const fn of adminListeners) {
      fn({ type: 'closed', hostId: DAEMON_HOST })
    }
    assert.ok(
      adminEmitted.some(
        (entry) =>
          entry.data?.event === 'remotePair' &&
          entry.data.session.hostId === DAEMON_HOST &&
          entry.data.session.phase === 'void',
      ),
    )
    await adminSvc.close()
  }

  // --- Remote headless daemon browser pairing links & 8-character short code ---
  {
    const hostSettings = initialPart
    const DAEMON_WEB = 'abababababababababababababababab'
    const listeners = new Set()
    const emitted = []
    let cloudOn = true
    let directWebOn = true
    const mintedCalls = []
    const revokedCodes = []
    const relayUrl = 'https://relay.example.test'
    const pairingWithRelay = pairingLink({
      version: 2,
      hostKey: new Uint8Array(32).fill(7),
      secret: new Uint8Array(32).fill(9),
      addresses: [{ host: '192.168.1.50', port: 44123 }],
      relay: {
        id: 'aaaaaaaaaaaaaaaaaaaaaaaaaa',
        urls: ['https://relay.kettu.sh'],
        own: { url: relayUrl },
      },
    })
    let nextCode = 90
    const daemonPort = {
      request: async (method) => {
        if (method === 'settings.get') {
          return {
            ...hostSettings,
            remote: {
              ...hostSettings.remote,
              direct: {
                ...hostSettings.remote.direct,
                enabled: true,
                web: directWebOn,
                addresses: [],
              },
            },
          }
        }
        if (method === 'remote.pair') {
          const codeId = ++nextCode
          for (const fn of listeners) {
            fn({
              type: 'event',
              hostId: DAEMON_WEB,
              event: {
                type: 'remote.pairing',
                codeId,
                pairing: {
                  state: 'waiting',
                  link: pairingWithRelay,
                  expiresAt: Date.now() + 120_000,
                },
              },
            })
          }
          return codeId
        }
        if (method === 'remote.closePairing') return null
        throw new Error('unexpected method: ' + method)
      },
    }
    const webHub = {
      async start() {},
      subscribe: (fn) => {
        listeners.add(fn)
        return () => listeners.delete(fn)
      },
      list: () => [
        {
          id: DAEMON_WEB,
          name: 'Headless Web Box',
          platform: 'linux',
          state: 'online',
          online: true,
          via: 'lan',
          version: '0.10.0',
        },
      ],
      client: () => ({
        statusOf: (id) => ({
          id,
          publicKey: SECRET_PUBLIC_KEY,
          name: 'Headless Web Box',
          platform: 'linux',
          version: '0.10.0',
          addresses: [],
          addedAt: 1_700_000_000_000,
          lastOnlineAt: 1_700_000_100_000,
          removed: false,
          connection: { state: 'online', address: { host: '127.0.0.1', port: 44123 } },
        }),
      }),
      settingsGeneration: () => 5,
      workspacePort: () => ({ generation: 5, port: daemonPort }),
      updatesPort: () => ({
        info: async () => ({
          version: '0.10.0',
          platform: 'linux',
          arch: 'x64',
          install: 'script',
          service: true,
          remotePair: true,
          remoteSwitch: false,
        }),
      }),
      readRemoteStatus: async () => ({
        generation: 5,
        status: {
          state: 'on',
          hostName: 'Headless Web Box',
          systemName: 'Headless Web Box',
          plainTextKey: false,
          online: [],
          devices: [],
          direct: {
            state: 'listening',
            port: 44123,
            addresses: [{ host: '192.168.1.50', port: 44123 }],
          },
          relay: {
            state: 'on',
            relays: [],
            ownRelays: [
              {
                id: 'office',
                name: 'Office',
                url: relayUrl,
                enabled: true,
                pinned: false,
                version: '0.2.0',
                rtt: 15,
                web: true,
                keyEnd: 'abcd',
              },
            ],
          },
        },
      }),
      deviceId: () => '11111111111111111111111111111111',
      identityStatus: () => ({ plainTextKey: false, keyFailed: false, degraded: false }),
    }
    const shortAccount = {
      issuePairingCode: async (link, expiresAt) => {
        mintedCalls.push({ link, expiresAt })
        return { code: 'K7M9-P4X2', expiresAt }
      },
      revokePairingCode: async (code) => {
        revokedCodes.push(code)
      },
    }
    const webSvc = new HostsService(
      {
        profile: 'default',
        locale: () => 'en',
        cloud: () => cloudOn,
        emit: (id, data) => emitted.push({ id, data }),
      },
      webHub,
      undefined,
      undefined,
      { shortCodes: () => shortAccount },
    )
    await webSvc.handle(0, ++token, { action: 'list' })

    const started = await webSvc.handle(0, ++token, {
      action: 'remotePairStart',
      hostId: DAEMON_WEB,
    })
    assert.equal(started.phase, 'waiting')
    assert.equal(started.canShortCode, true)
    assert.deepEqual(
      started.browsers.map((b) => b.kind),
      ['hosted', 'relay', 'direct'],
    )
    assert.equal(started.browsers[0].origin, 'https://app.kettu.sh')
    assert.equal(started.browsers[1].origin, relayUrl)
    assert.equal(started.browsers[2].origin, 'http://192.168.1.50:44123')

    // Minting an 8-character short code calls local AccountService and caches per active codeId.
    const minted = await webSvc.handle(0, ++token, {
      action: 'remotePairShortCode',
      hostId: DAEMON_WEB,
      codeId: started.codeId,
    })
    assert.equal(minted.action, 'remotePairShortCode')
    assert.equal(minted.code, 'K7M9-P4X2')
    assert.equal(mintedCalls.length, 1)

    const cached = await webSvc.handle(0, ++token, {
      action: 'remotePairShortCode',
      hostId: DAEMON_WEB,
      codeId: started.codeId,
    })
    assert.equal(cached.code, 'K7M9-P4X2')
    assert.equal(mintedCalls.length, 1)

    // Closing pairing revokes the minted short code automatically.
    await webSvc.handle(0, ++token, {
      action: 'remotePairClose',
      hostId: DAEMON_WEB,
      codeId: started.codeId,
    })
    await new Promise((resolve) => setTimeout(resolve, 20))
    assert.deepEqual(revokedCodes, ['K7M9-P4X2'])

    // With direct.web disabled and cloud off: only self-hosted relay web link remains and short code is refused.
    directWebOn = false
    cloudOn = false
    const restricted = await webSvc.handle(0, ++token, {
      action: 'remotePairStart',
      hostId: DAEMON_WEB,
    })
    assert.equal(restricted.canShortCode, false)
    assert.deepEqual(
      restricted.browsers.map((b) => b.kind),
      ['relay'],
    )
    await assert.rejects(
      () =>
        webSvc.handle(0, ++token, {
          action: 'remotePairShortCode',
          hostId: DAEMON_WEB,
          codeId: restricted.codeId,
        }),
      { code: 'operation_restricted' },
    )
    await webSvc.close()
  }

  // Desktop resume handoff: restore revision and shown IDs only before use (no route slots from
  // Rust, fresh auth checks), empty-hosts parking with generation 0, and workflow/transfer guards.
  {
    const makeResumeHarness = (initialHosts = [], options = {}) => {
      let hubStarted = false
      let hubStartCount = 0
      let hubCanSleep = true
      let hubGen = options.generation ?? 0
      let hubDisconnected = [...(options.disconnected ?? [])]
      let relayState = { state: 'off', enabled: false, candidates: [] }
      const rows = new Map(initialHosts.map((entry) => [entry.row.id, { ...entry.row }]))
      const details = new Map(initialHosts.map((entry) => [entry.detail.id, { ...entry.detail }]))
      const hubListeners = new Set()
      const disconnectCalls = []
      const pairCalls = []
      const closePairingCalls = []
      const addWslCalls = []

      const emitHub = (event) => {
        for (const listener of [...hubListeners]) listener(event)
      }

      const client = {
        statusOf(id) {
          return details.get(id) ?? null
        },
        disconnect(id) {
          disconnectCalls.push(id)
          const detail = details.get(id)
          if (!detail || detail.removed) return false
          detail.connection = { state: 'offline', disconnected: true }
          const row = rows.get(id)
          if (row) {
            row.online = false
            row.state = 'offline'
          }
          if (!hubDisconnected.includes(id)) hubDisconnected.push(id)
          return true
        },
        pair(pairId) {
          pairCalls.push(pairId)
        },
        closePairing(pairId) {
          closePairingCalls.push(pairId)
        },
        addWsl(pairId, distro, startup) {
          addWslCalls.push({ pairId, distro, startup })
        },
        async remove(id) {
          const existed = rows.delete(id)
          details.delete(id)
          hubDisconnected = hubDisconnected.filter((item) => item !== id)
          return existed
        },
      }

      const hub = {
        relay: {
          snapshot: () => relayState,
          enable: async () => {
            relayState = { state: 'ready', enabled: true, candidates: [] }
          },
          refresh: async () => {},
          disable: () => {
            relayState = { state: 'off', enabled: false, candidates: [] }
          },
          pair: () => {},
        },
        identityStatus: () => ({ plainTextKey: false, keyFailed: false, degraded: false }),
        deviceId: () => (hubStarted ? 'self0123456789abcdef0123456789ab' : null),
        generation: () => hubGen,
        disconnectedHosts: () => [...hubDisconnected],
        canSleep: () => hubCanSleep,
        settingsGeneration: (id) =>
          details.get(id)?.connection.state === 'online' ? Math.max(1, hubGen) : null,
        port: () => ({
          async request(method) {
            if (method === 'fs.roots') {
              return {
                sep: '/',
                home: '/home/dev',
                roots: [{ label: 'Home', path: '/home/dev', kind: 'home' }],
              }
            }
            if (method === 'fs.stat') {
              return {
                path: '/home/dev',
                name: 'dev',
                kind: 'dir',
                size: 0,
                mtimeMs: 1,
                readable: true,
                writable: true,
              }
            }
            if (method === 'fs.listDir') {
              return { path: '/home/dev', parent: '/home', entries: [], truncated: false }
            }
            if (method === 'host.info') {
              return { remotePair: true }
            }
            if (method === 'remote.pair') {
              return 11
            }
            if (method === 'remote.closePairing') {
              return { ok: true }
            }
            if (method === 'remote.status') {
              return { state: 'on', online: [], devices: [], direct: { state: 'off' } }
            }
            if (method === 'settings.get') {
              return { remote: { direct: { enabled: false, web: false, addresses: [] } } }
            }
            return []
          },
        }),
        workspacePort(id) {
          const gen = this.settingsGeneration(id)
          if (gen === null) throw Object.assign(new Error('offline'), { code: 'agent_unavailable' })
          return { generation: gen, port: this.port(id) }
        },
        async start() {
          hubStartCount += 1
          hubStarted = true
        },
        list: () => [...rows.values()],
        client: () => client,
        subscribe(listener) {
          hubListeners.add(listener)
          return () => hubListeners.delete(listener)
        },
      }

      const svc = new HostsService(
        {
          locale: () => 'en',
          cloud: () => false,
          emit: () => {},
        },
        hub,
        undefined,
        undefined,
        { platform: 'win32' },
      )

      return {
        svc,
        hub,
        emitHub,
        setRelayState(next) {
          relayState = next
        },
        setHubCanSleep(next) {
          hubCanSleep = next
        },
        setHubGen(next) {
          hubGen = next
        },
        get hubStartCount() {
          return hubStartCount
        },
        disconnectCalls,
        closePairingCalls,
        addWslCalls,
      }
    }

    // 1. Cold restore before use, no route slots from Rust, fresh auth checks, monotonic revision.
    const restoredEntry = {
      row: {
        id: HOST_A,
        name: 'Studio Mac',
        platform: 'darwin',
        online: true,
        state: 'online',
        version: '0.9.4',
        via: 'direct',
      },
      detail: {
        id: HOST_A,
        publicKey: SECRET_PUBLIC_KEY,
        name: 'Studio Mac',
        platform: 'darwin',
        version: '0.9.4',
        addresses: [{ host: '192.168.1.10', port: 44123 }],
        deviceName: 'My Desktop',
        addedAt: 1_700_000_000_000,
        lastOnlineAt: 1_700_000_500_000,
        removed: false,
        connection: { state: 'online', address: { host: '192.168.1.10', port: 44123 } },
      },
    }
    const h1 = makeResumeHarness([restoredEntry], { generation: 3, disconnected: [HOST_A] })
    assert.equal(h1.svc.sleepDesktopState(), undefined)
    assert.equal(h1.svc.canSleep(), true)

    h1.svc.restoreDesktopState({
      revision: 4,
      shown: [HOST_A],
      disconnected: [HOST_A],
      generation: 3,
    })
    assert.equal(h1.hubStartCount, 0)
    assert.deepEqual(assertNoSecrets(h1.svc.sleepDesktopState()), {
      revision: 4,
      shown: [HOST_A],
      disconnected: [HOST_A],
      generation: 3,
    })
    assert.throws(
      () =>
        h1.svc.restoreDesktopState({
          revision: 4,
          shown: [HOST_A],
          disconnected: [HOST_A],
          generation: 3,
        }),
      { code: 'conflict' },
    )

    // No route slots or cached display rows were imported from Rust: route/rename edits fail closed.
    await assert.rejects(
      () =>
        h1.svc.handle(0, ++token, {
          action: 'hostRoute',
          hostId: HOST_A,
          selection: 'auto',
          expectedRevision: 4,
        }),
      { code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        h1.svc.handle(0, ++token, {
          action: 'hostAddresses',
          hostId: HOST_A,
          selection: [],
          expectedRevision: 4,
        }),
      { code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        h1.svc.handle(0, ++token, {
          action: 'rename',
          hostId: HOST_A,
          generation: 3,
          expectedRevision: 4,
          name: 'Renamed',
        }),
      { code: 'operation_restricted' },
    )
    // Stale revision and unknown host IDs are rejected against restored revision & shown set.
    await assert.rejects(
      () =>
        h1.svc.handle(0, ++token, {
          action: 'disconnect',
          hostId: HOST_A,
          confirmed: true,
          expectedRevision: 3,
        }),
      { code: 'conflict' },
    )
    await assert.rejects(
      () =>
        h1.svc.handle(0, ++token, {
          action: 'disconnect',
          hostId: HOST_B,
          confirmed: true,
          expectedRevision: 4,
        }),
      { code: 'not_found' },
    )
    // Matching restored revision + shown ID succeeds with fresh live check and increments revision.
    const disconnectedSnap = await h1.svc.handle(0, ++token, {
      action: 'disconnect',
      hostId: HOST_A,
      confirmed: true,
      expectedRevision: 4,
    })
    assert.equal(disconnectedSnap.revision, 5)
    assert.deepEqual(h1.disconnectCalls, [HOST_A])
    assert.deepEqual(assertNoSecrets(h1.svc.sleepDesktopState()), {
      revision: 5,
      shown: [HOST_A],
      disconnected: [HOST_A],
      generation: 3,
    })
    await h1.svc.close()

    // Restoring after any handle() call or after close() is rejected.
    const hUsed = makeResumeHarness([])
    await hUsed.svc.handle(0, ++token, { action: 'fleetTopology', active: false })
    assert.throws(
      () =>
        hUsed.svc.restoreDesktopState({
          revision: 1,
          shown: [],
          disconnected: [],
          generation: 0,
        }),
      { code: 'conflict' },
    )
    await hUsed.svc.close()
    assert.throws(
      () =>
        hUsed.svc.restoreDesktopState({
          revision: 1,
          shown: [],
          disconnected: [],
          generation: 0,
        }),
      { code: 'operation_restricted' },
    )

    // 2. Empty hosts after list allows parking with generation 0; active workflows/transfers block.
    const hEmpty = makeResumeHarness([])
    const emptySnap = await hEmpty.svc.handle(0, ++token, { action: 'list' })
    assert.equal(emptySnap.revision, 1)
    assert.deepEqual(emptySnap.hosts, [])
    assert.equal(hEmpty.svc.canSleep(), true)
    assert.deepEqual(assertNoSecrets(hEmpty.svc.sleepDesktopState()), {
      revision: 1,
      shown: [],
      disconnected: [],
      generation: 0,
    })

    // Pairing workflow blocks until cancelled and dismissed.
    const pairingSnap = await hEmpty.svc.handle(0, ++token, { action: 'pair', link: validLink })
    assert.equal(hEmpty.svc.canSleep(), false)
    await hEmpty.svc.handle(0, ++token, {
      action: 'cancelPairing',
      pairId: pairingSnap.pairing.pairId,
    })
    assert.equal(hEmpty.svc.canSleep(), false)
    await hEmpty.svc.handle(0, ++token, { action: 'dismissPairing' })
    assert.equal(hEmpty.svc.canSleep(), true)

    // Fleet topology polling blocks while active.
    await hEmpty.svc.handle(0, ++token, { action: 'fleetTopology', active: true })
    assert.equal(hEmpty.svc.canSleep(), false)
    await hEmpty.svc.handle(0, ++token, { action: 'fleetTopology', active: false })
    assert.equal(hEmpty.svc.canSleep(), true)

    // Active relay discovery blocks until disabled.
    hEmpty.setRelayState({ state: 'ready', enabled: true, candidates: [] })
    assert.equal(hEmpty.svc.canSleep(), false)
    await hEmpty.svc.handle(0, ++token, { action: 'disableRelay' })
    assert.equal(hEmpty.svc.canSleep(), true)

    // Active WSL add workflow blocks until cancelled and dismissed.
    const wslSnap = await hEmpty.svc.handle(0, ++token, {
      action: 'addWsl',
      distro: 'Ubuntu',
      startup: 'on_demand',
    })
    assert.equal(hEmpty.svc.canSleep(), false)
    await hEmpty.svc.handle(0, ++token, {
      action: 'cancelWslAdd',
      pairId: wslSnap.wslAdds[0].pairId,
    })
    assert.equal(hEmpty.svc.canSleep(), false)
    await hEmpty.svc.handle(0, ++token, { action: 'dismissWslAdd', distro: 'Ubuntu' })
    assert.equal(hEmpty.svc.canSleep(), true)

    // Underlying RemoteHub.canSleep() === false blocks HostsService.canSleep().
    hEmpty.setHubCanSleep(false)
    assert.equal(hEmpty.svc.canSleep(), false)
    hEmpty.setHubCanSleep(true)
    assert.equal(hEmpty.svc.canSleep(), true)
    await hEmpty.svc.close()

    // 3. Active hostFiles browser and remotePair admin sessions block canSleep() until closed.
    const hOnline = makeResumeHarness([restoredEntry], { generation: 2 })
    await hOnline.svc.handle(0, ++token, { action: 'list' })
    assert.equal(hOnline.svc.canSleep(), true)
    await hOnline.svc.handle(0, ++token, {
      action: 'hostFiles',
      hostId: HOST_A,
      generation: 2,
      page: 1,
      op: 'open',
    })
    assert.equal(hOnline.svc.canSleep(), false)
    await hOnline.svc.handle(0, ++token, {
      action: 'hostFiles',
      hostId: HOST_A,
      generation: 2,
      page: 1,
      op: 'dismiss',
    })
    assert.equal(hOnline.svc.canSleep(), true)

    const pairAdmin = await hOnline.svc.handle(0, ++token, {
      action: 'remotePairStart',
      hostId: HOST_A,
    })
    assert.equal(hOnline.svc.canSleep(), false)
    await hOnline.svc.handle(0, ++token, {
      action: 'remotePairClose',
      hostId: HOST_A,
      codeId: pairAdmin.codeId,
    })
    assert.equal(hOnline.svc.canSleep(), true)
    await hOnline.svc.close()
  }
}

export async function verifyHostsDesktopHandoff({ parseResume, LiveClient, RemoteHub }) {
  const baseResume = (extra = {}) => ({
    projects: [],
    sessions: [],
    rows: {},
    visible: true,
    ...extra,
  })

  // 1. Sidecar parseResume validation for optional hosts handoff.
  for (const validHosts of [
    { revision: 0, shown: [], disconnected: [], generation: 0 },
    { revision: 1, shown: [], disconnected: [], generation: 0 },
    { revision: 6, shown: [HOST_A], disconnected: [HOST_A], generation: 4 },
  ]) {
    const parsed = parseResume(JSON.stringify(baseResume({ hosts: validHosts })))
    assert.deepEqual(parsed.hosts, validHosts)
  }
  for (const badHosts of [
    null,
    [],
    { revision: 1, shown: [], disconnected: [] },
    { revision: 1, shown: [], disconnected: [], generation: 0, approved: true },
    { revision: 1, shown: [], disconnected: [], generation: 0, token: 'secret' },
    { revision: 1, shown: [], disconnected: [], generation: 0, routeSlots: ['direct'] },
    { revision: -1, shown: [], disconnected: [], generation: 0 },
    { revision: 1.5, shown: [], disconnected: [], generation: 0 },
    { revision: 0, shown: [HOST_A], disconnected: [], generation: 0 },
    { revision: 1, shown: [], disconnected: [], generation: -1 },
    { revision: 1, shown: [HOST_A, HOST_A], disconnected: [], generation: 0 },
    { revision: 1, shown: [], disconnected: [HOST_A, HOST_A], generation: 0 },
    { revision: 1, shown: ['*'], disconnected: [], generation: 0 },
    { revision: 1, shown: ['all'], disconnected: [], generation: 0 },
    { revision: 1, shown: ['a b'], disconnected: [], generation: 0 },
    { revision: 1, shown: ['a\u0000b'], disconnected: [], generation: 0 },
    { revision: 1, shown: ['x'.repeat(129)], disconnected: [], generation: 0 },
    {
      revision: 1,
      shown: Array.from({ length: 201 }, (_, i) => `host-${i}`),
      disconnected: [],
      generation: 0,
    },
  ]) {
    assert.throws(() => parseResume(JSON.stringify(baseResume({ hosts: badHosts }))), {
      name: 'PreviewError',
      code: 'invalid_request',
    })
  }

  // 2. Lazy LiveServices / LiveClient preserves inactive handoff on park without instantiating
  // HostsService, and applies it seamlessly once HostsService is lazily created.
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-hosts-handoff-'))
  try {
    const profile = path.join(root, 'profile')
    await mkdir(profile)
    const testCipher = {
      available: async () => true,
      plainText: () => false,
      encrypt: async (value) => Buffer.from(`enc:${value}`, 'utf8'),
      decrypt: async (encrypted) => ({
        result: encrypted.toString('utf8').slice(4),
        shouldReEncrypt: false,
      }),
    }
    let capturedDisconnected = null
    let fakeHostClient = null
    let clientCreated = 0
    const hub = new RemoteHub(profile, {
      cipher: testCipher,
      loadPeers: async () => null,
      createClient: (opts) => {
        clientCreated += 1
        capturedDisconnected = opts.disconnected
        let list = [
          {
            id: HOST_A,
            publicKey: SECRET_PUBLIC_KEY,
            name: 'Studio Mac',
            platform: 'darwin',
            version: '0.9.4',
            addresses: [],
            deviceName: 'My Desktop',
            addedAt: 1_700_000_000_000,
            lastOnlineAt: 1_700_000_500_000,
            removed: false,
            connection: { state: 'offline', disconnected: true },
          },
        ]
        fakeHostClient = {
          options: opts,
          start() {},
          list: () => list,
          statusOf: (id) => list.find((item) => item.id === id) ?? null,
          online: (id) => list.find((item) => item.id === id)?.connection.state === 'online',
          setList(next) {
            list = next
          },
          openMainPort: (id) => opts.openMainPort(id),
          async stop() {},
        }
        return fakeHostClient
      },
    })

    const frames = []
    const port = {
      async request(method) {
        if (method === 'projects.list' || method === 'sessions.list') return []
        return null
      },
    }
    const runtime = {
      profile,
      remoteHub: hub,
      agentsReady: async () => {},
      settings: {
        locale: () => 'en',
        cloud: () => false,
        snapshot: () => ({
          remote: {
            enabled: false,
            relayPreference: 'auto',
            autoUpdateSshDaemons: false,
          },
          workflow: { customModels: {} },
          agentOrder: undefined,
        }),
        onCloudDisable: () => () => {},
      },
    }

    const client = new LiveClient(port, (frame) => frames.push(frame), runtime)
    const incomingHosts = {
      revision: 6,
      shown: [HOST_A],
      disconnected: [HOST_A],
      generation: 4,
    }
    await client.start(parseResume(JSON.stringify(baseResume({ hosts: incomingHosts }))))

    // Before any hosts request: HostsService is not created, RemoteHub is not started,
    // and parking preserves the full inactive handoff without discarding state.
    assert.equal(clientCreated, 0)
    assert.equal(hub.isStarted(), false)
    const parkedInactive = client.sleepState()
    assert.ok(parkedInactive)
    assert.deepEqual(assertNoSecrets(parkedInactive.hosts), incomingHosts)

    // Lazily invoking hosts list creates HostsService with restored revision, passes disconnected
    // IDs to HostClient before start(), and increments revision monotonically to 7.
    client.processLine(
      JSON.stringify({
        v: 1,
        op: 'service',
        service: 'hosts',
        id: 0,
        token: 1,
        data: { action: 'list' },
      }),
    )
    await client.drain()
    assert.equal(clientCreated, 1)
    assert.deepEqual(capturedDisconnected, [HOST_A])
    const listFrame = frames.find(
      (f) => f.op === 'service' && f.service === 'hosts' && f.token === 1,
    )
    assert.ok(listFrame && !listFrame.error)
    assert.equal(listFrame.data.revision, 7)

    // Live port allocates generation 5 (> floor 4) and blocks sleep until closed.
    fakeHostClient.setList([
      ...fakeHostClient.list(),
      {
        id: HOST_B,
        publicKey: SECRET_PUBLIC_KEY,
        name: 'Build Box',
        platform: 'linux',
        version: '0.9.4',
        addresses: [],
        deviceName: 'My Desktop',
        addedAt: 1_700_000_000_000,
        lastOnlineAt: 1_700_000_500_000,
        removed: false,
        connection: { state: 'online', address: { host: '10.0.0.2', port: 9000 } },
      },
    ])
    const livePort = await fakeHostClient.openMainPort(HOST_B)
    assert.equal(livePort.generation, 5)
    assert.equal(client.sleepState(), undefined)

    // Closing port and leaving only explicitly disconnected HOST_A allows parking with
    // current shown IDs, revision, disconnected state, and highest generation 5.
    livePort.close()
    fakeHostClient.setList([fakeHostClient.list()[0]])
    client.processLine(
      JSON.stringify({
        v: 1,
        op: 'service',
        service: 'hosts',
        id: 0,
        token: 2,
        data: { action: 'list' },
      }),
    )
    await client.drain()
    const parkedAfterUse = client.sleepState()
    assert.ok(parkedAfterUse)
    // Opening the second port also publishes a token-zero directory update.
    const directories = frames.filter((f) => f.op === 'service' && f.service === 'hosts')
    assert.deepEqual(
      directories.map((f) => [f.token, f.data.revision]),
      [
        [1, 7],
        [0, 8],
        [2, 9],
      ],
    )
    assert.deepEqual(assertNoSecrets(parkedAfterUse.hosts), {
      revision: 9,
      shown: [HOST_A],
      disconnected: [HOST_A],
      generation: 5,
    })

    await client.close()
    await hub.close()
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
  const { module: hostsMod } = await runnerImport(path.join(import.meta.dirname, 'live-hosts.ts'), {
    resolve: { alias },
    logLevel: 'silent',
  })
  const { module: pairingMod } = await runnerImport(
    path.resolve(import.meta.dirname, '../../../src/shared/remote/pairing.ts'),
    { resolve: { alias }, logLevel: 'silent' },
  )
  const shared = alias['@shared']
  const { module: admin } = await runnerImport(path.join(shared, 'remote/host-admin.ts'), {
    resolve: { alias },
    logLevel: 'silent',
  })
  const { module: settings } = await runnerImport(path.join(shared, 'settings.ts'), {
    resolve: { alias },
    logLevel: 'silent',
  })
  await verifyLiveHosts(
    hostsMod.HostsService,
    pairingMod.pairingLink,
    admin.hostSettingsPart(settings.DEFAULT_SETTINGS),
  )
  const prebuiltKernel = process.env.KETTU_TEST_KERNEL_FILE
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(
    async (load) => {
      const { parseResume } = await load('live-sidecar.ts')
      const { LiveClient } = await load('live-client.ts')
      const { RemoteHub } = await load('live-remote-hub.ts')
      await verifyHostsDesktopHandoff({ parseResume, LiveClient, RemoteHub })
    },
    prebuiltKernel ? { define: { __KETTU_KERNEL_FILE__: JSON.stringify(prebuiltKernel) } } : {},
  )
  console.log('Live hosts checks passed.')
}
