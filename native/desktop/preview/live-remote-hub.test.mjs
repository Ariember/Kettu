// Standalone verification for `native/desktop/preview/live-remote-hub.ts`.
// Run with `node native/desktop/preview/live-remote-hub.test.mjs`.
// Uses only temp directories and in-memory doubles: never touches real user profiles,
// real network sockets, SSH, or real credentials.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { existsSync } from 'node:fs'
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'

function makeTestCipher({ available = true, plainText = false, failDecrypt = false } = {}) {
  return {
    available: async () => available,
    plainText: () => plainText,
    encrypt: async (value) => Buffer.from(`enc:${value}`, 'utf8'),
    decrypt: async (encrypted) => {
      if (failDecrypt) throw new Error('DPAPI_SECRET_FAILURE_PATH_C:\\Users\\secret')
      const text = encrypted.toString('utf8')
      if (!text.startsWith('enc:')) throw new Error('corrupt ciphertext')
      return { result: text.slice(4), shouldReEncrypt: false }
    },
  }
}

function makeFakeHostClient(options) {
  let hostList = []
  let started = false
  let stopped = false
  return {
    options,
    get started() {
      return started
    },
    get stopped() {
      return stopped
    },
    setHosts(next) {
      hostList = next
    },
    setOnline(id, online, terminal = false) {
      const existing = hostList.find((h) => h.id === id)
      const connection = online
        ? {
            state: 'online',
            address: { host: '10.0.0.2', port: 9000 },
            ...(terminal ? { terminal: true } : {}),
          }
        : { state: 'offline' }
      if (existing) {
        hostList = hostList.map((h) => (h.id === id ? { ...h, connection } : h))
      } else {
        hostList = [...hostList, makeHostStatus({ id, connection })]
      }
    },
    start() {
      started = true
    },
    list() {
      return hostList
    },
    statusOf(id) {
      return hostList.find((h) => h.id === id) ?? null
    },
    online(id) {
      return hostList.find((h) => h.id === id)?.connection.state === 'online'
    },
    async stop() {
      stopped = true
    },
    emitChanged() {
      options.changed()
    },
    emitPairing(pairId, state) {
      options.pairing(pairId, state)
    },
    async openMainPort(hostId) {
      return options.openMainPort(hostId)
    },
    notifyPortClosed(hostId) {
      options.hostPortClosed?.(hostId)
    },
  }
}

function makeHostStatus(overrides) {
  return {
    id: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    publicKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
    name: 'dev-box',
    platform: 'linux',
    version: '1.2.3',
    addresses: [],
    deviceName: 'local',
    addedAt: 1_700_000_000_000,
    lastOnlineAt: 1_700_000_000_000,
    removed: false,
    connection: { state: 'offline' },
    ...overrides,
  }
}

export async function verifyLiveRemoteHub(RemoteHub, logHelpers) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-remote-hub-test-'))
  const logDir = path.join(root, 'logs')
  if (logHelpers) {
    await mkdir(logDir)
    logHelpers.openProcessLog({ dir: logDir, name: 'remote-hub-test', level: 'info', echo: false })
  }
  const readProcessLog = async () => {
    if (!logHelpers) return ''
    logHelpers.flushLogSync()
    const files = (await readdir(logDir)).filter((name) => name.endsWith('.log'))
    return (await Promise.all(files.map((name) => readFile(path.join(logDir, name), 'utf8')))).join(
      '\n',
    )
  }
  const hubs = []
  const track = (hub) => {
    hubs.push(hub)
    return hub
  }
  const makeHub = (profile, opts = {}) =>
    track(new RemoteHub(profile, { loadPeers: async () => null, ...opts }))

  try {
    // 1. Lazy startup: constructing RemoteHub touches nothing and fails closed before start().
    {
      const profile = path.join(root, 'lazy-profile')
      await mkdir(profile)
      let clientCreated = false
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          clientCreated = true
          return makeFakeHostClient(opts)
        },
      })
      assert.equal(clientCreated, false)
      assert.equal(existsSync(path.join(profile, 'remote')), false)
      assert.deepEqual(hub.list(), [])
      assert.deepEqual(hub.identityStatus(), {
        plainTextKey: false,
        keyFailed: false,
        degraded: false,
      })
      assert.throws(() => hub.client(), { name: 'PreviewError', code: 'session_not_started' })
      assert.throws(() => hub.port('host-1'), { name: 'PreviewError', code: 'agent_unavailable' })
      assert.throws(() => hub.port(''), { name: 'PreviewError', code: 'invalid_request' })
      await hub.close()
    }

    // 2. Real HostStore + loadDeviceKey + encrypted / degraded / failed identity storage.
    {
      const profileEnc = path.join(root, 'enc-profile')
      await mkdir(profileEnc)
      let capturedOptions = null
      const hubEnc = makeHub(profileEnc, {
        cipher: makeTestCipher({ available: true, plainText: false }),
        createClient: (opts) => {
          capturedOptions = opts
          return makeFakeHostClient(opts)
        },
      })
      // Concurrent start() calls share a single initialization.
      let createdCount = 0
      const profileSingle = path.join(root, 'single-flight')
      await mkdir(profileSingle)
      const hubSingle = makeHub(profileSingle, {
        cipher: makeTestCipher({ available: true, plainText: false }),
        createClient: (opts) => {
          createdCount++
          return makeFakeHostClient(opts)
        },
      })
      await Promise.all([hubSingle.start(), hubSingle.start()])
      assert.equal(createdCount, 1)
      await hubSingle.close()

      await hubEnc.start()
      assert.ok(capturedOptions)
      assert.equal(capturedOptions.browser, false)
      assert.equal(capturedOptions.client.kind, 'desktop')
      assert.ok(capturedOptions.key.publicKey instanceof Uint8Array)
      assert.equal(capturedOptions.key.publicKey.length, 32)
      assert.deepEqual(hubEnc.identityStatus(), {
        plainTextKey: false,
        keyFailed: false,
        degraded: false,
      })
      const rawKeyFile = JSON.parse(
        await readFile(path.join(profileEnc, 'remote', 'device-key.json'), 'utf8'),
      )
      assert.equal(rawKeyFile.encrypted, true)
      assert.equal(rawKeyFile.plainText, false)
      await hubEnc.close()

      // Failing decrypt on an encrypted key MUST fail explicitly, never silently overwrite or fall back.
      const beforeFail = await readFile(path.join(profileEnc, 'remote', 'device-key.json'), 'utf8')
      const hubFail = makeHub(profileEnc, {
        cipher: makeTestCipher({ available: true, plainText: false, failDecrypt: true }),
        createClient: (opts) => makeFakeHostClient(opts),
      })
      await assert.rejects(
        () => hubFail.start(),
        (err) => {
          assert.equal(err.name, 'PreviewError')
          assert.equal(err.code, 'host_start_failed')
          assert.ok(!err.message.includes('DPAPI_SECRET_FAILURE'))
          return true
        },
      )
      assert.deepEqual(hubFail.identityStatus(), {
        plainTextKey: false,
        keyFailed: true,
        degraded: true,
      })
      const afterFail = await readFile(path.join(profileEnc, 'remote', 'device-key.json'), 'utf8')
      assert.equal(afterFail, beforeFail)
      await hubFail.close()

      // Plaintext storage must explicitly surface plainTextKey + degraded flags.
      const profilePlain = path.join(root, 'plain-profile')
      await mkdir(profilePlain)
      const hubPlain = makeHub(profilePlain, {
        cipher: makeTestCipher({ available: false, plainText: true }),
        createClient: (opts) => makeFakeHostClient(opts),
      })
      await hubPlain.start()
      assert.deepEqual(hubPlain.identityStatus(), {
        plainTextKey: true,
        keyFailed: false,
        degraded: true,
      })
      await hubPlain.close()
    }

    // 3. Path safety: relative profile or symlinked remote folder rejected with operation_restricted.
    {
      const relHub = makeHub('relative/profile', {
        cipher: makeTestCipher(),
        createClient: (opts) => makeFakeHostClient(opts),
      })
      await assert.rejects(() => relHub.start(), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      await relHub.close()

      const targetDir = path.join(root, 'outside-remote')
      const symProfile = path.join(root, 'symlink-profile')
      await mkdir(targetDir)
      await mkdir(symProfile)
      await symlink(
        targetDir,
        path.join(symProfile, 'remote'),
        process.platform === 'win32' ? 'junction' : 'dir',
      )
      const symHub = makeHub(symProfile, {
        cipher: makeTestCipher(),
        createClient: (opts) => makeFakeHostClient(opts),
      })
      await assert.rejects(() => symHub.start(), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      await symHub.close()
    }

    // 4. Real HostClient construction (zero network because hosts.json is empty and networkCheckMs=null).
    {
      const profileReal = path.join(root, 'real-client-profile')
      await mkdir(profileReal)
      const hubReal = makeHub(profileReal, {
        cipher: makeTestCipher(),
        clientOptions: { networkCheckMs: null },
      })
      await hubReal.start()
      const client = hubReal.client()
      assert.equal(typeof client.pair, 'function')
      assert.equal(typeof client.addSsh, 'function')
      assert.equal(typeof client.remove, 'function')
      assert.equal(typeof client.reconnect, 'function')
      assert.equal(typeof client.hostRouteInfo, 'function')
      assert.deepEqual(hubReal.list(), [])
      await hubReal.close()
    }

    // 5. list() projection, pairing forwarding, and subscriber isolation.
    {
      const profile = path.join(root, 'list-and-pairing')
      await mkdir(profile)
      let fakeClient = null
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          fakeClient = makeFakeHostClient(opts)
          return fakeClient
        },
      })
      await hub.start()

      const events = []
      const unsubThrowing = hub.subscribe(() => {
        throw new Error('RAW_SECRET_SUBSCRIBER_PATH_C:\\Users\\secret')
      })
      const unsub = hub.subscribe((ev) => events.push(ev))
      fakeClient.options.log('warn', 'RAW_CLIENT_HOST_ID_SECRET_10.0.0.99')
      fakeClient.setHosts([
        makeHostStatus({
          id: '11111111111111111111111111111111',
          name: 'mac-mini',
          displayName: 'Studio Mac',
          platform: 'darwin',
          version: '2.0.0',
          connection: { state: 'online', address: { host: '10.0.0.2', port: 9000 } },
        }),
        makeHostStatus({
          id: '22222222222222222222222222222222',
          name: 'gpu-ssh',
          platform: 'linux',
          version: '2.0.1',
          ssh: { target: 'gpu.internal', port: 9001 },
          connection: { state: 'online', address: { host: '127.0.0.1', port: 9001 } },
        }),
        makeHostStatus({
          id: '33333333333333333333333333333333',
          name: 'p2p-box',
          platform: 'win32',
          version: '2.0.2',
          connection: { state: 'online', peer: true },
        }),
        makeHostStatus({
          id: '44444444444444444444444444444444',
          name: 'own-relay-box',
          platform: 'linux',
          version: '2.0.3',
          connection: { state: 'online', relay: 'https://relay.example', own: true },
        }),
        makeHostStatus({
          id: '55555555555555555555555555555555',
          name: 'cloud-relay-box',
          platform: 'linux',
          version: '2.0.4',
          connection: { state: 'online', relay: 'https://relay.kettu.dev' },
        }),
        makeHostStatus({
          id: '66666666666666666666666666666666',
          name: 'offline-box',
          platform: 'linux',
          version: '2.0.5',
          connection: { state: 'offline' },
        }),
        makeHostStatus({
          id: '77777777777777777777777777777777',
          name: 'removed-box',
          platform: 'linux',
          version: '2.0.6',
          removed: true,
          connection: { state: 'stopped', reason: 'removed' },
        }),
      ])

      assert.deepEqual(hub.list(), [
        {
          id: '11111111111111111111111111111111',
          name: 'Studio Mac',
          platform: 'darwin',
          online: true,
          state: 'online',
          version: '2.0.0',
          via: 'direct',
        },
        {
          id: '22222222222222222222222222222222',
          name: 'gpu-ssh',
          platform: 'linux',
          online: true,
          state: 'online',
          version: '2.0.1',
          via: 'ssh',
        },
        {
          id: '33333333333333333333333333333333',
          name: 'p2p-box',
          platform: 'win32',
          online: true,
          state: 'online',
          version: '2.0.2',
          via: 'p2p',
        },
        {
          id: '44444444444444444444444444444444',
          name: 'own-relay-box',
          platform: 'linux',
          online: true,
          state: 'online',
          version: '2.0.3',
          via: 'own-relay',
        },
        {
          id: '55555555555555555555555555555555',
          name: 'cloud-relay-box',
          platform: 'linux',
          online: true,
          state: 'online',
          version: '2.0.4',
          via: 'relay',
        },
        {
          id: '66666666666666666666666666666666',
          name: 'offline-box',
          platform: 'linux',
          online: false,
          state: 'offline',
          version: '2.0.5',
        },
        {
          id: '77777777777777777777777777777777',
          name: 'removed-box',
          platform: 'linux',
          online: false,
          state: 'stopped',
          version: '2.0.6',
        },
      ])

      fakeClient.emitChanged()
      fakeClient.emitPairing(7, { state: 'confirm', code: '123456' })
      fakeClient.emitPairing(8, { state: 'ssh', step: 'connecting' })
      assert.deepEqual(events, [
        { type: 'changed' },
        { type: 'pairing', pairId: 7, state: { state: 'confirm', code: '123456' } },
        { type: 'pairing', pairId: 8, state: { state: 'ssh', step: 'connecting' } },
      ])

      unsubThrowing()
      unsub()
      fakeClient.emitChanged()
      assert.equal(events.length, 3)
      if (logHelpers) {
        const logText = await readProcessLog()
        assert.ok(logText.includes('remote_subscriber_failed:request_failed'))
        assert.ok(logText.includes('remote_client_warning'))
        assert.ok(!logText.includes('RAW_SECRET_SUBSCRIBER_PATH'))
        assert.ok(!logText.includes('RAW_CLIENT_HOST_ID_SECRET'))
      }
      await hub.close()
    }

    // 6. openMainPort bounded HostRequester, cross-host isolation, generation isolation, resync, closed.
    {
      const profile = path.join(root, 'ports-and-generations')
      await mkdir(profile)
      let fakeClient = null
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        maxInFlight: 2,
        maxPreListenerQueue: 1,
        requestTimeoutMs: 60,
        createClient: (opts) => {
          fakeClient = makeFakeHostClient(opts)
          return fakeClient
        },
      })
      await hub.start()

      const events = []
      hub.subscribe((ev) => events.push(ev))

      const hostA = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
      const hostB = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'

      // Host online before openMainPort finishes initialization still rejects port().
      fakeClient.setOnline(hostA, true)
      fakeClient.setOnline(hostB, true)
      assert.throws(() => hub.port(hostA), { name: 'PreviewError', code: 'agent_unavailable' })

      // Open port for hostA (gen 1), test pre-listener queue before onMessage attaches.
      const portA1 = await fakeClient.openMainPort(hostA)
      assert.ok(portA1)
      const reqA1 = hub.port(hostA)
      // Facade must not leak PortChannel internals.
      assert.deepEqual(Object.keys(reqA1), ['request'])

      const preQueued = reqA1.request('sessions.list', { seq: 'live' })
      // Pre-listener queue cap is 1 -> second request before onMessage must reject session_busy.
      await assert.rejects(() => reqA1.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'session_busy',
      })
      const seenA1 = []
      portA1.onMessage((msg) => seenA1.push(msg))
      assert.equal(seenA1.length, 1)
      assert.equal(seenA1[0].type, 'request')
      assert.equal(seenA1[0].method, 'sessions.list')
      assert.deepEqual(seenA1[0].params, { seq: 'live' })

      // Open port for hostB concurrently; same RPC id (1) on hostB must never cross with hostA.
      const portB1 = await fakeClient.openMainPort(hostB)
      const seenB1 = []
      portB1.onMessage((msg) => seenB1.push(msg))
      const reqB1 = hub.port(hostB)
      const rpcB = reqB1.request('sessions.list', {})
      assert.equal(seenB1.length, 1)
      assert.equal(seenB1[0].id, seenA1[0].id)

      portB1.send({ type: 'response', id: seenB1[0].id, result: { host: 'B' } })
      portA1.send({ type: 'response', id: seenA1[0].id, result: { host: 'A' } })
      assert.deepEqual(await rpcB, { host: 'B' })
      assert.deepEqual(await preQueued, { host: 'A' })

      // Ordinary writes keep their existing wire shape. Removing a displayed
      // grant includes the exact list the host must still have at commit.
      const adminA = hub.settingsPort(hostA)
      const ordinary = { git: { backgroundFetch: true } }
      const removal = { computerUse: { allowedApps: [] } }
      const expectedComputerApps = [{ id: 'editor.exe', name: 'Text Editor' }]
      for (const params of [{ patch: ordinary }, { patch: removal, expectedComputerApps }]) {
        const updating = adminA.update(params.patch, params.expectedComputerApps)
        const sent = seenA1.at(-1)
        assert.equal(sent.method, 'settings.update')
        assert.deepEqual(sent.params, params)
        portA1.send({ type: 'response', id: sent.id, result: params.patch })
        assert.deepEqual(await updating, params.patch)
      }
      assert.equal(seenB1.length, 1)

      // Error normalization (PortRequestError) and already_answered data preservation.
      const errRpc = reqA1.request('sessions.open', { sessionId: 's1' })
      const errId = seenA1[seenA1.length - 1].id
      portA1.send({
        type: 'error',
        id: errId,
        error: { code: 'not_found', message: 'gone', data: { reason: 'already_answered' } },
      })
      await assert.rejects(
        () => errRpc,
        (err) => {
          assert.equal(err.name, 'PortRequestError')
          assert.equal(err.code, 'not_found')
          assert.deepEqual(err.data, { reason: 'already_answered' })
          return true
        },
      )

      // Bounded in-flight cap (maxInFlight = 2) + timeout freeing slots.
      const slow1 = reqA1.request('sessions.list', {})
      const slow2 = reqA1.request('sessions.list', {})
      await assert.rejects(() => reqA1.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'session_busy',
      })
      await assert.rejects(() => slow1, { name: 'PreviewError', code: 'request_failed' })
      await assert.rejects(() => slow2, { name: 'PreviewError', code: 'request_failed' })

      // Unclonable params reject cleanly with invalid_request.
      await assert.rejects(() => reqA1.request('sessions.list', { fn: () => {} }), {
        name: 'PreviewError',
        code: 'invalid_request',
      })

      // Events & resync forwarding; browser.call is defensively ignored.
      events.length = 0
      portA1.send({ type: 'event', event: { type: 'browser.call', id: 'drop-me' } })
      portA1.send({ type: 'event', event: { type: 'session.removed', sessionId: 's1' } })
      portA1.send({ type: 'resync' })
      assert.deepEqual(events, [
        { type: 'event', hostId: hostA, event: { type: 'session.removed', sessionId: 's1' } },
        { type: 'resync', hostId: hostA },
      ])

      // Resumable disconnect: host goes offline while portA1 is still open -> both hub.port()
      // and already-obtained reqA1.request() immediately fail with agent_unavailable.
      const beforeOfflineCount = seenA1.length
      fakeClient.setOnline(hostA, false)
      assert.throws(() => hub.port(hostA), { name: 'PreviewError', code: 'agent_unavailable' })
      await assert.rejects(() => reqA1.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })
      assert.equal(seenA1.length, beforeOfflineCount)

      // Resumed on same generation -> reqA1 works again.
      fakeClient.setOnline(hostA, true)
      const resumedRpc = reqA1.request('sessions.list', {})
      portA1.send({ type: 'response', id: seenA1[seenA1.length - 1].id, result: { resumed: true } })
      assert.deepEqual(await resumedRpc, { resumed: true })

      // Disconnect hostA (session lost / port closed): in-flight RPC rejects session_closed;
      // single closed event even if both close() + hostPortClosed run.
      events.length = 0
      const inFlightOnDrop = reqA1.request('sessions.list', {})
      fakeClient.setOnline(hostA, false)
      portA1.close()
      fakeClient.notifyPortClosed(hostA)
      await assert.rejects(() => inFlightOnDrop, { name: 'PreviewError', code: 'session_closed' })
      assert.deepEqual(events, [{ type: 'closed', hostId: hostA }])
      assert.throws(() => hub.port(hostA), { name: 'PreviewError', code: 'agent_unavailable' })
      // Closed gen 1 requester keeps session_closed even while hostA is offline.
      assert.throws(() => adminA.update(removal, expectedComputerApps), {
        name: 'PreviewError',
        code: 'session_closed',
      })
      await assert.rejects(() => reqA1.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'session_closed',
      })

      // HostB stays healthy while hostA dropped.
      const rpcB2 = reqB1.request('sessions.list', {})
      portB1.send({ type: 'response', id: seenB1[seenB1.length - 1].id, result: { ok: true } })
      assert.deepEqual(await rpcB2, { ok: true })

      // Reconnect hostA (gen 2): old gen 1 requester MUST NOT route to gen 2; stale gen 1 messages MUST be dropped.
      events.length = 0
      fakeClient.setOnline(hostA, true)
      const portA2 = await fakeClient.openMainPort(hostA)
      const seenA2 = []
      portA2.onMessage((msg) => seenA2.push(msg))
      await assert.rejects(() => reqA1.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'session_closed',
      })
      assert.equal(seenA2.length, 0)

      events.length = 0
      portA1.send({ type: 'event', event: { type: 'session.removed', sessionId: 'stale' } })
      portA1.send({ type: 'resync' })
      assert.deepEqual(events, [])

      const reqA2 = hub.port(hostA)
      const rpcA2 = reqA2.request('sessions.list', {})
      assert.equal(seenA2.length, 1)
      // Stale response on portA1 with same numeric id must never resolve gen 2 RPC.
      portA1.send({ type: 'response', id: seenA2[0].id, result: { stale: true } })
      portA2.send({ type: 'response', id: seenA2[0].id, result: { gen: 2 } })
      assert.deepEqual(await rpcA2, { gen: 2 })

      // Discarded openMainPort (HostLink immediately calls port.close()): leaves hostA offline cleanly.
      const portA3 = await fakeClient.openMainPort(hostA)
      portA3.close()
      assert.throws(() => hub.port(hostA), { name: 'PreviewError', code: 'agent_unavailable' })
      await assert.rejects(() => reqA2.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'session_closed',
      })

      // Timed-out pre-listener request is evicted from preListenerQueue, frees capacity, and is never sent.
      const portA4 = await fakeClient.openMainPort(hostA)
      const reqA4 = hub.port(hostA)
      const timedOutPre = reqA4.request('sessions.list', { seq: 'expired' })
      await assert.rejects(() => reqA4.request('sessions.list', {}), {
        name: 'PreviewError',
        code: 'session_busy',
      })
      await assert.rejects(() => timedOutPre, { name: 'PreviewError', code: 'request_failed' })
      const liveAfterExpiry = reqA4.request('sessions.list', { seq: 'fresh' })
      const seenA4 = []
      portA4.onMessage((msg) => seenA4.push(msg))
      assert.equal(seenA4.length, 1)
      assert.deepEqual(seenA4[0].params, { seq: 'fresh' })
      portA4.send({ type: 'response', id: seenA4[0].id, result: { fresh: true } })
      assert.deepEqual(await liveAfterExpiry, { fresh: true })
      portA4.close()

      // Offline drop while request is queued before onMessage attaches -> rejected on attach, never sent.
      const portA5 = await fakeClient.openMainPort(hostA)
      const reqA5 = hub.port(hostA)
      const queuedBeforeDrop = reqA5.request('sessions.list', { seq: 'dropped-offline' })
      fakeClient.setOnline(hostA, false)
      const seenA5 = []
      portA5.onMessage((msg) => seenA5.push(msg))
      await assert.rejects(() => queuedBeforeDrop, {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })
      assert.equal(seenA5.length, 0)
      portA5.close()

      // close() rejects remaining in-flight RPCs on hostB, emits closed, stops HostClient, and is idempotent.
      events.length = 0
      const pendingBOnClose = reqB1.request('sessions.list', {})
      await hub.close()
      await hub.close()
      await assert.rejects(() => pendingBOnClose, { name: 'PreviewError', code: 'session_closed' })
      assert.equal(fakeClient.stopped, true)
      assert.deepEqual(events, [{ type: 'closed', hostId: hostB }])
      assert.deepEqual(hub.list(), [])
      assert.throws(() => hub.client(), { name: 'PreviewError', code: 'session_closed' })
      assert.throws(() => hub.port(hostB), { name: 'PreviewError', code: 'session_closed' })
      await assert.rejects(() => hub.start(), { name: 'PreviewError', code: 'session_closed' })
    }

    // 7. close() racing with in-flight start() aborts cleanly without starting HostClient.
    {
      const profile = path.join(root, 'close-during-start')
      await mkdir(profile)
      let gateResolve
      const gate = new Promise((resolve) => {
        gateResolve = resolve
      })
      let clientCreated = false
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        loadKey: async () => {
          await gate
          return { privateKey: Buffer.alloc(32, 7).toString('base64'), plainText: false }
        },
        createClient: (opts) => {
          clientCreated = true
          return makeFakeHostClient(opts)
        },
      })
      const startPromise = hub.start()
      await delay(5)
      const closePromise = hub.close()
      gateResolve()
      await assert.rejects(() => startPromise, { name: 'PreviewError', code: 'session_closed' })
      await closePromise
      assert.equal(clientCreated, false)
    }

    // 8. Future-version device-key.json fails closed without overwriting or leaking raw error text.
    {
      const profile = path.join(root, 'future-key-version')
      const keyFile = path.join(profile, 'remote', 'device-key.json')
      await mkdir(path.join(profile, 'remote'), { recursive: true })
      const futureBody = '{"version":999,"privateKey":"AA==","encrypted":false,"plainText":true}\n'
      await writeFile(keyFile, futureBody)
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => makeFakeHostClient(opts),
      })
      await assert.rejects(() => hub.start(), { name: 'PreviewError', code: 'host_start_failed' })
      assert.deepEqual(hub.identityStatus(), {
        plainTextKey: false,
        keyFailed: true,
        degraded: true,
      })
      assert.equal(await readFile(keyFile, 'utf8'), futureBody)
      await hub.close()
    }

    // 9. Future-version or unwritable hosts.json fails closed without overwriting or fake read-only empty state.
    {
      const profile = path.join(root, 'future-hosts-version')
      const hostsFile = path.join(profile, 'remote', 'hosts.json')
      await mkdir(path.join(profile, 'remote'), { recursive: true })
      const futureHosts = '{"version":999,"hosts":[{"id":"secret-host-canary"}]}\n'
      await writeFile(hostsFile, futureHosts)
      let clientCreated = false
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          clientCreated = true
          return makeFakeHostClient(opts)
        },
      })
      await assert.rejects(() => hub.start(), { name: 'PreviewError', code: 'host_start_failed' })
      assert.equal(clientCreated, false)
      assert.throws(() => hub.client(), { name: 'PreviewError', code: 'session_not_started' })
      assert.equal(await readFile(hostsFile, 'utf8'), futureHosts)
      if (logHelpers) {
        const logText = await readProcessLog()
        assert.ok(logText.includes('remote_hosts_store_incompatible'))
        assert.ok(!logText.includes('secret-host-canary'))
      }
      await hub.close()

      // Read-only hosts.json is also rejected rather than allowing silent non-persisting writes.
      const roProfile = path.join(root, 'readonly-hosts')
      const roFile = path.join(roProfile, 'remote', 'hosts.json')
      await mkdir(path.join(roProfile, 'remote'), { recursive: true })
      const validHosts = '{"version":1,"hosts":[]}\n'
      await writeFile(roFile, validHosts)
      await chmod(roFile, 0o444)
      const roHub = makeHub(roProfile, {
        cipher: makeTestCipher(),
        createClient: (opts) => makeFakeHostClient(opts),
      })
      try {
        await assert.rejects(() => roHub.start(), {
          name: 'PreviewError',
          code: 'host_start_failed',
        })
        assert.equal(await readFile(roFile, 'utf8'), validHosts)
      } finally {
        await chmod(roFile, 0o600).catch(() => {})
        await roHub.close()
      }
    }

    // 10. Dedicated RemoteTerminalPort: same online connection, strict 9-method whitelist (no command,
    // no takeOver/handBack), terminal authorization lifecycle, bounded events isolated from HostEvent.
    {
      const profile = path.join(root, 'remote-terminal-port')
      await mkdir(profile)
      let fakeClient = null
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          fakeClient = makeFakeHostClient(opts)
          return fakeClient
        },
      })
      await hub.start()

      const hostA = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
      const hubEvents = []
      hub.subscribe((ev) => hubEvents.push(ev))

      // Offline host cannot yield a terminalPort.
      assert.throws(() => hub.terminalPort(hostA), {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })

      // Online host without terminal authorization: terminalPort() succeeds with allowed() === false.
      fakeClient.setOnline(hostA, true, false)
      const port1 = await fakeClient.openMainPort(hostA)
      const wire1 = []
      port1.onMessage((msg) => wire1.push(msg))

      const hostReq = hub.port(hostA)
      const termPort = hub.terminalPort(hostA)
      assert.deepEqual(Object.keys(termPort).sort(), [
        'allowed',
        'onAllowedChange',
        'onEvent',
        'request',
      ])
      assert.equal(termPort.allowed(), false)

      const allowedChanges = []
      const unsubAllowed = termPort.onAllowedChange((v) => allowedChanges.push(v))
      const termEvents = []
      const unsubTermEvents = termPort.onEvent((ev) => termEvents.push(ev))

      // While unauthorized, terminal requests reject operation_restricted and send nothing.
      await assert.rejects(() => termPort.request('terminals.list', {}), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      assert.equal(wire1.length, 0)

      // Terminal events arriving while unauthorized are dropped and NEVER enter HostEvent.
      hubEvents.length = 0
      port1.send({ type: 'event', event: { type: 'terminal.data', id: 't1', data: 'early' } })
      assert.deepEqual(termEvents, [])
      assert.deepEqual(hubEvents, [])

      // Grant terminal permission -> onAllowedChange(true), allowed() === true.
      fakeClient.setOnline(hostA, true, true)
      fakeClient.emitChanged()
      assert.equal(termPort.allowed(), true)
      assert.deepEqual(allowedChanges, [true])

      // Ordinary HostRequester must NEVER allow terminals.* methods even when authorized.
      await assert.rejects(() => hostReq.request('terminals.list', {}), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      assert.equal(wire1.length, 0)

      // Disallowed methods and terminals.create with command are strictly rejected.
      for (const [method, params] of [
        ['terminals.takeOver', { id: 't1' }],
        ['terminals.handBack', { id: 't1' }],
        ['terminals.assign', { projectPath: '/p', sessionId: 's1' }],
        ['terminals.rename', { id: 't1', name: 'x' }],
        ['sessions.list', {}],
        [
          'terminals.create',
          { projectPath: '/p', cols: 80, rows: 24, command: { text: 'id', run: true } },
        ],
        ['terminals.create', { projectPath: '/p', cols: 80, rows: 24, command: undefined }],
      ]) {
        await assert.rejects(() => termPort.request(method, params), {
          name: 'PreviewError',
          code: 'operation_restricted',
        })
      }
      // Oversized input (> 64 KiB) rejected with invalid_request.
      await assert.rejects(
        () => termPort.request('terminals.input', { id: 't1', data: 'x'.repeat(65 * 1024) }),
        { name: 'PreviewError', code: 'invalid_request' },
      )
      assert.equal(wire1.length, 0)

      // Allowed 9-method whitelist shares the exact same underlying connection (wire1).
      const createPromise = termPort.request('terminals.create', {
        projectPath: '/repo',
        cols: 80,
        rows: 24,
      })
      assert.equal(wire1.length, 1)
      assert.equal(wire1[0].method, 'terminals.create')
      port1.send({ type: 'response', id: wire1[0].id, result: { id: 't1' } })
      assert.deepEqual(await createPromise, { id: 't1' })

      for (const [method, params] of [
        ['terminals.list', {}],
        ['terminals.attach', { id: 't1' }],
        ['terminals.input', { id: 't1', data: 'ls\r' }],
        ['terminals.resize', { id: 't1', cols: 100, rows: 30 }],
        ['terminals.ack', { id: 't1', chars: 12 }],
        ['terminals.restart', { id: 't1' }],
        ['terminals.detach', { id: 't1' }],
        ['terminals.kill', { id: 't1' }],
      ]) {
        const rpc = termPort.request(method, params)
        const sent = wire1[wire1.length - 1]
        assert.equal(sent.method, method)
        port1.send({ type: 'response', id: sent.id, result: null })
        await rpc
      }

      // Terminal events are bounded-checked, stripped of unexpected fields, and strictly isolated from HostEvent.
      hubEvents.length = 0
      termEvents.length = 0
      const validInfo = {
        id: 't1',
        projectPath: '/repo',
        sessionId: null,
        shell: 'zsh',
        title: 'zsh',
        name: null,
        namedBy: null,
        busy: false,
        exitCode: null,
        createdAt: 1_700_000_000_000,
        owner: null,
        agentAllowed: false,
        control: { kind: 'idle' },
        waiting: null,
        extraSmuggled: 'must-strip',
      }
      port1.send({ type: 'event', event: { type: 'terminal.data', id: 't1', data: 'hi\x1b[0m' } })
      port1.send({ type: 'event', event: { type: 'terminal.replay', id: 't1', replay: 'buf' } })
      port1.send({ type: 'event', event: { type: 'terminal.info', info: validInfo } })
      port1.send({ type: 'event', event: { type: 'terminal.removed', id: 't1' } })
      port1.send({ type: 'terminals.restarted', ids: ['t2', 'bad\x00id'] })
      // Malformed/oversized terminal events are dropped and never enter HostEvent.
      port1.send({
        type: 'event',
        event: { type: 'terminal.data', id: 't1', data: 'a'.repeat(300 * 1024) },
      })
      port1.send({ type: 'event', event: { type: 'terminal.data', id: 'bad\nid', data: 'x' } })
      port1.send({ type: 'event', event: { type: 'terminal.info', info: { id: 't1' } } })
      port1.send({ type: 'event', event: { type: 'terminal.unknown', id: 't1' } })
      // Regular HostEvent goes only to hubEvents, never to termEvents.
      port1.send({ type: 'event', event: { type: 'session.removed', sessionId: 's9' } })

      assert.deepEqual(hubEvents, [
        { type: 'event', hostId: hostA, event: { type: 'session.removed', sessionId: 's9' } },
      ])
      assert.equal(termEvents.length, 5)
      assert.deepEqual(termEvents[0], { type: 'terminal.data', id: 't1', data: 'hi\x1b[0m' })
      assert.deepEqual(termEvents[1], { type: 'terminal.replay', id: 't1', replay: 'buf' })
      assert.equal(termEvents[2].type, 'terminal.info')
      assert.equal('extraSmuggled' in termEvents[2].info, false)
      assert.deepEqual(termEvents[3], { type: 'terminal.removed', id: 't1' })
      assert.deepEqual(termEvents[4], { type: 'terminal.removed', id: 't2' })

      // Revoking terminal permission rejects in-flight terminal RPCs, notifies onAllowedChange(false),
      // blocks subsequent requests, and drops late terminal events.
      const inFlightOnRevoke = termPort.request('terminals.list', {})
      fakeClient.setOnline(hostA, true, false)
      fakeClient.emitChanged()
      await assert.rejects(() => inFlightOnRevoke, {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      assert.equal(termPort.allowed(), false)
      assert.deepEqual(allowedChanges, [true, false])
      termEvents.length = 0
      port1.send({ type: 'event', event: { type: 'terminal.data', id: 't1', data: 'after' } })
      assert.deepEqual(termEvents, [])

      // Re-grant, then drop offline (resumable window) -> notifies false and rejects agent_unavailable.
      fakeClient.setOnline(hostA, true, true)
      fakeClient.emitChanged()
      assert.deepEqual(allowedChanges, [true, false, true])
      const inFlightOnOffline = termPort.request('terminals.list', {})
      fakeClient.setOnline(hostA, false, false)
      fakeClient.emitChanged()
      await assert.rejects(() => inFlightOnOffline, {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })
      assert.deepEqual(allowedChanges, [true, false, true, false])
      await assert.rejects(() => termPort.request('terminals.list', {}), {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })

      // Re-grant, then switch identity / close generation -> notifies false once, clears listeners,
      // and old terminalPort permanently rejects session_closed even after gen 2 comes online.
      fakeClient.setOnline(hostA, true, true)
      fakeClient.emitChanged()
      assert.deepEqual(allowedChanges, [true, false, true, false, true])
      port1.close()
      assert.deepEqual(allowedChanges, [true, false, true, false, true, false])
      assert.equal(termPort.allowed(), false)

      const port2 = await fakeClient.openMainPort(hostA)
      const wire2 = []
      port2.onMessage((msg) => wire2.push(msg))
      await assert.rejects(() => termPort.request('terminals.detach', { id: 't1' }), {
        name: 'PreviewError',
        code: 'session_closed',
      })
      assert.equal(wire2.length, 0)
      // Old listeners are cleared and re-subscribing on closed gen 1 is a no-op.
      const noopUnsub = termPort.onAllowedChange(() => {
        throw new Error('must not fire')
      })
      noopUnsub()
      unsubAllowed()
      unsubTermEvents()

      // Fresh gen 2 terminalPort works independently.
      const termPort2 = hub.terminalPort(hostA)
      assert.equal(termPort2.allowed(), true)
      const list2 = termPort2.request('terminals.list', {})
      assert.equal(wire2.length, 1)
      port2.send({ type: 'response', id: wire2[0].id, result: [] })
      assert.deepEqual(await list2, [])
      await hub.close()
    }

    // 11. Lazy P2P backend (loadPeers + HostClientOptions.peers + selectStunServers + p2pAvailable):
    // never proactively opens WebRTC or queries external STUN, uses [] when no signed regional STUN exists,
    // and degrades cleanly with fixed safe error code when RTC is unavailable.
    {
      const profile = path.join(root, 'p2p-available')
      await mkdir(profile)
      let loadPeersCalls = 0
      let rtcCreateCalls = 0
      let capturedOptions = null
      const fakeFactory = (config) => {
        rtcCreateCalls++
        return { config, close() {} }
      }
      const hub = track(
        new RemoteHub(profile, {
          cipher: makeTestCipher(),
          loadPeers: async () => {
            loadPeersCalls++
            return fakeFactory
          },
          createClient: (opts) => {
            capturedOptions = opts
            return makeFakeHostClient(opts)
          },
        }),
      )
      assert.equal(hub.p2pAvailable(), false)
      assert.equal(loadPeersCalls, 0)

      await hub.start()
      assert.equal(loadPeersCalls, 1)
      assert.equal(rtcCreateCalls, 0)
      assert.equal(hub.p2pAvailable(), true)
      const system = capturedOptions.peers()
      assert.ok(system)
      assert.equal(system.create, fakeFactory)
      // No signed regional STUN -> strictly [] (LAN/VPN host candidates only, never hardcoded public STUN).
      assert.deepEqual(system.stun(), [])
      assert.equal(rtcCreateCalls, 0)

      await hub.close()
      assert.equal(hub.p2pAvailable(), false)
      assert.equal(capturedOptions.peers(), null)

      // Authorized signed regional STUN passes through selectStunServers (strips TURN/invalid URLs).
      const signedProfile = path.join(root, 'p2p-signed-stun')
      await mkdir(signedProfile)
      let signedOpts = null
      const signedHub = track(
        new RemoteHub(signedProfile, {
          cipher: makeTestCipher(),
          loadPeers: async () => fakeFactory,
          stunServers: () => ['turn:blocked.example:3478', 'stun:signed-region.example:3478'],
          createClient: (opts) => {
            signedOpts = opts
            return makeFakeHostClient(opts)
          },
        }),
      )
      await signedHub.start()
      assert.equal(signedHub.p2pAvailable(), true)
      assert.deepEqual(signedOpts.peers().stun(), ['stun:signed-region.example:3478'])
      await signedHub.close()

      // Missing/failing RTC backend disables P2P cleanly without breaking direct/SSH startup or leaking raw text.
      const missingProfile = path.join(root, 'p2p-missing')
      await mkdir(missingProfile)
      let missingOpts = null
      const missingHub = track(
        new RemoteHub(missingProfile, {
          cipher: makeTestCipher(),
          loadPeers: async (log) => {
            log('warn', 'RAW_GLIBC_SECRET_PATH_/lib/x86_64/libc.so.6')
            return null
          },
          createClient: (opts) => {
            missingOpts = opts
            return makeFakeHostClient(opts)
          },
        }),
      )
      await missingHub.start()
      assert.equal(missingHub.p2pAvailable(), false)
      assert.equal(missingOpts.peers(), null)
      if (logHelpers) {
        const logText = await readProcessLog()
        assert.ok(logText.includes('remote_p2p_unavailable'))
        assert.ok(!logText.includes('RAW_GLIBC_SECRET_PATH'))
      }
      await missingHub.close()

      // Throwing loadPeers also degrades cleanly with remote_p2p_unavailable.
      const throwingProfile = path.join(root, 'p2p-throw')
      await mkdir(throwingProfile)
      let throwingOpts = null
      const throwingHub = track(
        new RemoteHub(throwingProfile, {
          cipher: makeTestCipher(),
          loadPeers: async () => {
            throw new Error('RAW_ADDON_CRASH_SECRET')
          },
          createClient: (opts) => {
            throwingOpts = opts
            return makeFakeHostClient(opts)
          },
        }),
      )
      await throwingHub.start()
      assert.equal(throwingHub.p2pAvailable(), false)
      assert.equal(throwingOpts.peers(), null)
      if (logHelpers) {
        const logText = await readProcessLog()
        assert.ok(!logText.includes('RAW_ADDON_CRASH_SECRET'))
      }
      await throwingHub.close()
    }

    // 12. Outbound official relay wiring: zero-I/O readonly hub.relay, gated clientOptions (blocks
    // relay access & STUN when disabled, enforces autoHealMs=null & no own-relay), changed forwarding,
    // and strict close order (relay.close() with live client BEFORE hostClient.stop()).
    {
      const profile = path.join(root, 'relay-wiring')
      await mkdir(profile)
      let relayEnabled = false
      let relayToken = 'relay-short-grant-token'
      let relayAccountId = 'acct-123'
      let relayStun = ['turn:blocked.example:3478', 'stun:official-region.example:3478']
      let openSocketCalls = 0
      let fetchJsonCalls = 0
      const order = []
      let relayChanged = null
      let relayClientGetter = null
      let capturedOptions = null

      const fakeRelay = {
        bindAccount: () => () => {},
        clientOptions: () => ({
          relay: {
            main: 'https://relay.kettu.dev',
            token: () => (relayEnabled ? relayToken : null),
            openSocket: (url) => {
              openSocketCalls++
              return { url }
            },
            fetchJson: async (url) => {
              fetchJsonCalls++
              return { status: 200, body: { url } }
            },
            ownRelay: () => ({ url: 'https://own.example', pin: null, key: 'forbidden' }),
            ownRelays: () => [{ url: 'https://own.example', pin: null, key: 'forbidden' }],
          },
          account: () => (relayEnabled ? relayAccountId : null),
        }),
        stunServers: () => relayStun,
        snapshot: () => ({
          state: relayEnabled ? 'ready' : 'off',
          enabled: relayEnabled,
          candidates: [],
        }),
        enable: async () => {},
        refresh: async () => {},
        disable: () => {
          relayEnabled = false
          relayChanged?.()
        },
        pair: () => {},
        close: () => {
          order.push('relay.close')
          const c = relayClientGetter?.()
          if (c) {
            c.leaveRelay()
          }
          relayEnabled = false
          relayChanged?.()
        },
      }

      const fakeFactory = (config) => ({ config, close() {} })
      const hub = track(
        new RemoteHub(profile, {
          cipher: makeTestCipher(),
          loadPeers: async () => fakeFactory,
          createRelay: (getClient, onChanged) => {
            relayClientGetter = getClient
            relayChanged = onChanged
            return fakeRelay
          },
          createClient: (opts) => {
            capturedOptions = opts
            const base = makeFakeHostClient(opts)
            return {
              ...base,
              leaveRelay() {
                order.push('client.leaveRelay')
              },
              async stop() {
                order.push('client.stop')
                await base.stop()
              },
            }
          },
        }),
      )

      // Constructor is pure in-memory: exposes hub.relay without creating remote/ or touching hostClient.
      assert.equal(hub.relay, fakeRelay)
      assert.equal(existsSync(path.join(profile, 'remote')), false)
      assert.equal(relayClientGetter(), null)

      const events = []
      hub.subscribe((ev) => events.push(ev))
      await hub.start()
      assert.equal(relayClientGetter(), hub.client())

      // autoHealMs is strictly null (no background auto discovery).
      assert.equal(capturedOptions.autoHealMs, null)

      // While relay is disabled: token/account are null, openSocket/fetchJson reject, ownRelay blocked, STUN is [].
      assert.equal(capturedOptions.relay.token(), null)
      assert.equal(capturedOptions.account(), null)
      assert.equal(capturedOptions.relay.ownRelay(), null)
      assert.deepEqual(capturedOptions.relay.ownRelays(), [])
      assert.throws(() => capturedOptions.relay.openSocket('wss://relay.kettu.dev'), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      await assert.rejects(
        () => capturedOptions.relay.fetchJson('https://relay.kettu.dev/v1/hosts'),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      assert.equal(openSocketCalls, 0)
      assert.equal(fetchJsonCalls, 0)
      assert.deepEqual(capturedOptions.peers().stun(), [])

      // Enable relay: changed event forwarded, token/account/socket/fetchJson/verified STUN become active.
      events.length = 0
      relayEnabled = true
      relayChanged()
      assert.deepEqual(events, [{ type: 'changed' }])
      assert.equal(capturedOptions.relay.token(), relayToken)
      assert.equal(capturedOptions.account(), relayAccountId)
      assert.equal(capturedOptions.relay.ownRelay(), null)
      assert.deepEqual(capturedOptions.relay.ownRelays(), [])
      assert.deepEqual(capturedOptions.relay.openSocket('wss://relay.kettu.dev'), {
        url: 'wss://relay.kettu.dev',
      })
      assert.deepEqual(await capturedOptions.relay.fetchJson('https://relay.kettu.dev/v1/hosts'), {
        status: 200,
        body: { url: 'https://relay.kettu.dev/v1/hosts' },
      })
      assert.equal(openSocketCalls, 1)
      assert.equal(fetchJsonCalls, 1)
      assert.deepEqual(capturedOptions.peers().stun(), ['stun:official-region.example:3478'])

      // Empty verified STUN list stays strictly [].
      relayStun = []
      assert.deepEqual(capturedOptions.peers().stun(), [])

      // Close order: relay.close() runs FIRST while client() is still live (can call leaveRelay()),
      // suppresses spurious changed during close, then stops hostClient, and gates subsequent relay calls.
      events.length = 0
      await hub.close()
      assert.deepEqual(order, ['relay.close', 'client.leaveRelay', 'client.stop'])
      assert.deepEqual(events, [])
      assert.equal(relayClientGetter(), null)
      assert.equal(capturedOptions.relay.token(), null)
      assert.equal(capturedOptions.account(), null)
      assert.equal(capturedOptions.peers(), null)
      assert.throws(() => capturedOptions.relay.openSocket('wss://relay.kettu.dev'), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      await assert.rejects(
        () => capturedOptions.relay.fetchJson('https://relay.kettu.dev/v1/hosts'),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
    }

    // 14. Read-only plugin/data-lane helpers (`deviceId`, `knownHosts`, `viaOfHost`, `openDataStream`)
    //     never auto-start RemoteHub, enforce online guards, and clear cleanly on close().
    {
      const profile = path.join(root, 'plugin-helpers')
      await mkdir(profile)
      let fakeClient
      const streamCalls = []
      const hub = new RemoteHub(profile, {
        cipher: makeTestCipher(),
        loadPeers: async () => null,
        createClient: (options) => {
          fakeClient = makeFakeHostClient(options)
          fakeClient.openDataStream = async (hostId, target, meta) => {
            streamCalls.push({ hostId, target, meta })
            return { closed: false }
          }
          return fakeClient
        },
      })
      hubs.push(hub)

      assert.equal(hub.deviceId(), null)
      assert.deepEqual(hub.knownHosts(), [])
      assert.equal(hub.viaOfHost('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), 'relay')
      await assert.rejects(
        () =>
          hub.openDataStream('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', {
            kind: 'core',
            service: 'ports',
          }),
        { name: 'PreviewError', code: 'agent_unavailable' },
      )

      await hub.start()
      assert.match(hub.deviceId(), /^[0-9a-f]{32}$/)
      fakeClient.setOnline('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', true)
      assert.equal(hub.knownHosts().length, 1)
      assert.equal(hub.viaOfHost('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), 'direct')

      const stream = await hub.openDataStream(
        'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        { kind: 'plugin', pluginId: 'p00000000000a', channel: 'sync' },
        { senderHostId: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb' },
      )
      assert.deepEqual(stream, { closed: false })
      assert.equal(streamCalls.length, 1)

      await hub.close()
      assert.equal(hub.deviceId(), null)
      assert.deepEqual(hub.knownHosts(), [])
      await assert.rejects(
        () =>
          hub.openDataStream('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', {
            kind: 'core',
            service: 'ports',
          }),
        { name: 'PreviewError', code: 'session_closed' },
      )
    }

    // 10. readRemoteStatus reads `remote.status` only from an already-online host without starting
    //     RemoteHub or dialing, tracks port generation, and fails closed on disconnect / close.
    {
      const profile = path.join(root, 'remote-status-profile')
      await mkdir(profile)
      let client = null
      let startCalls = 0
      const hub = makeHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          startCalls += 1
          client = makeFakeHostClient(opts)
          return client
        },
      })

      // Before start(): rejects without creating or starting HostClient.
      await assert.rejects(() => hub.readRemoteStatus('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })
      assert.equal(startCalls, 0)

      await hub.start()
      assert.equal(startCalls, 1)

      // Invalid hostId and offline host fail closed without dialing.
      await assert.rejects(() => hub.readRemoteStatus(''), {
        name: 'PreviewError',
        code: 'invalid_request',
      })
      client.setOnline('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', false)
      await assert.rejects(() => hub.readRemoteStatus('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })

      // Online host with active port answers `remote.status` with its port generation.
      client.setOnline('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', true)
      const port1 = await client.openMainPort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      const seenRequests = []
      port1.onMessage((frame) => {
        seenRequests.push(frame)
        if (frame.method === 'remote.status') {
          port1.send({
            type: 'response',
            id: frame.id,
            result: {
              state: 'on',
              hostName: 'Dev Box',
              systemName: 'dev-box',
              devices: [
                {
                  id: 'dev-1',
                  name: 'Phone',
                  kind: 'ios',
                  platform: 'iOS 26',
                  addedAt: 1,
                  lastConnectedAt: 2,
                },
              ],
              online: ['dev-1'],
              sessions: [],
              plainTextKey: false,
              direct: { state: 'off' },
            },
          })
        }
      })

      const reply1 = await hub.readRemoteStatus('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      assert.equal(seenRequests.length, 1)
      assert.equal(seenRequests[0].method, 'remote.status')
      assert.equal(seenRequests[0].params, undefined)
      assert.equal(reply1.generation, hub.settingsGeneration('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'))
      assert.equal(reply1.status.hostName, 'Dev Box')

      // Mid-flight port close rejects with session_closed; reconnect bumps generation.
      const port2 = await client.openMainPort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      let heldFrame = null
      port2.onMessage((frame) => {
        heldFrame = frame
      })
      const inFlight = hub.readRemoteStatus('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      await delay(5)
      assert.equal(heldFrame?.method, 'remote.status')
      client.notifyPortClosed('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      await assert.rejects(() => inFlight, { name: 'PreviewError', code: 'session_closed' })

      const port3 = await client.openMainPort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      port3.onMessage((frame) => {
        port3.send({
          type: 'response',
          id: frame.id,
          result: {
            state: 'on',
            hostName: 'Dev Box 2',
            systemName: 'dev-box',
            devices: [],
            online: [],
            plainTextKey: false,
            direct: { state: 'off' },
          },
        })
      })
      const reply3 = await hub.readRemoteStatus('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      assert.ok(reply3.generation > reply1.generation)
      assert.equal(reply3.status.hostName, 'Dev Box 2')

      // workspacePort returns the active generation + HostRequester without starting or dialing.
      const bound = hub.workspacePort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      assert.equal(bound.generation, reply3.generation)
      const seenWs = []
      port3.onMessage((frame) => {
        seenWs.push(frame)
        if (frame.method === 'sessions.list') {
          port3.send({ type: 'response', id: frame.id, result: [] })
        }
      })
      const sessions = await bound.port.request('sessions.list', { excludeArchived: true })
      assert.deepEqual(sessions, [])
      assert.equal(seenWs.at(-1)?.method, 'sessions.list')

      // dataControlPort exposes fixed host-admin tunnel/data RPCs on the active generation,
      // and openDataStreamForGeneration fences Data Lane opens to the exact online generation.
      const dataPort = hub.dataControlPort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')
      assert.equal(dataPort.generation, reply3.generation)
      const seenDataMethods = []
      port3.onMessage((frame) => {
        if (
          frame.method === 'host.info' ||
          frame.method === 'settings.get' ||
          frame.method === 'settings.update' ||
          frame.method === 'forwards.status' ||
          frame.method === 'forwards.disconnectAll' ||
          frame.method === 'forwards.listPorts' ||
          frame.method === 'inbox.status'
        ) {
          seenDataMethods.push(frame.method)
          const resultByMethod = {
            'host.info': { remoteDataControl: true },
            'settings.get': { remote: { allowUserForwards: true, allowLanForwards: false } },
            'settings.update': { remote: { allowUserForwards: true, allowLanForwards: true } },
            'forwards.status': { enabled: true, activeTunnels: [] },
            'forwards.disconnectAll': { disconnected: 0 },
            'forwards.listPorts': [{ port: 3000, host: '127.0.0.1', process: 'vite' }],
            'inbox.status': { dir: '/tmp/inbox', freeBytes: 1024, recent: [] },
          }
          port3.send({ type: 'response', id: frame.id, result: resultByMethod[frame.method] })
        }
      })
      assert.equal((await dataPort.info()).remoteDataControl, true)
      assert.equal((await dataPort.settingsGet()).remote.allowUserForwards, true)
      assert.equal(
        (await dataPort.settingsUpdate({ remote: { allowLanForwards: true } })).remote
          .allowLanForwards,
        true,
      )
      assert.equal((await dataPort.forwardsStatus()).enabled, true)
      assert.equal((await dataPort.disconnectAllForwards()).disconnected, 0)
      assert.deepEqual(await dataPort.listHostPorts(), [
        { port: 3000, host: '127.0.0.1', process: 'vite' },
      ])
      assert.equal((await dataPort.inboxStatus()).dir, '/tmp/inbox')
      assert.deepEqual(seenDataMethods, [
        'host.info',
        'settings.get',
        'settings.update',
        'forwards.status',
        'forwards.disconnectAll',
        'forwards.listPorts',
        'inbox.status',
      ])

      let dataStreamCalls = 0
      client.openDataStream = async (hostId, target) => {
        dataStreamCalls++
        return { hostId, target, closed: false }
      }
      await assert.rejects(
        () =>
          hub.openDataStreamForGeneration('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 0, {
            kind: 'core:ports',
          }),
        { name: 'PreviewError', code: 'invalid_request' },
      )
      await assert.rejects(
        () =>
          hub.openDataStreamForGeneration(
            'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
            reply3.generation + 99,
            { kind: 'core:ports' },
          ),
        { name: 'PreviewError', code: 'session_closed' },
      )
      assert.equal(dataStreamCalls, 0)
      const fencedStream = await hub.openDataStreamForGeneration(
        'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        reply3.generation,
        { kind: 'core:ports' },
      )
      assert.equal(dataStreamCalls, 1)
      assert.equal(fencedStream.target.kind, 'core:ports')

      await hub.close()
      await assert.rejects(() => hub.readRemoteStatus('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), {
        name: 'PreviewError',
        code: 'session_closed',
      })
      assert.throws(() => hub.workspacePort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), {
        name: 'PreviewError',
        code: 'session_closed',
      })
      assert.throws(() => hub.dataControlPort('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), {
        name: 'PreviewError',
        code: 'session_closed',
      })
    }

    // 17. Desktop resume handoff: disconnected list before HostClient.start(), generation floor,
    // empty-host sleepability, active traffic/stream/relay blocking, and stale-rejection state.
    {
      const HOST_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
      const HOST_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
      const HOST_C = 'cccccccccccccccccccccccccccccccc'

      // 17a. Generation 0 allowed on cold resume; unstarted hub preserves handoff and can sleep.
      const profileZero = path.join(root, 'resume-zero')
      await mkdir(profileZero)
      const hubZero = makeHub(profileZero, {
        cipher: makeTestCipher(),
        desktopResume: { disconnected: [], generation: 0 },
      })
      assert.equal(hubZero.isStarted(), false)
      assert.equal(hubZero.generation(), 0)
      assert.deepEqual(hubZero.disconnectedHosts(), [])
      assert.equal(hubZero.canSleep(), true)
      await hubZero.close()

      // 17b. Validation rejects malformed or over-limit resume payloads before start.
      const profileBad = path.join(root, 'resume-bad')
      await mkdir(profileBad)
      const hubBad = makeHub(profileBad, { cipher: makeTestCipher() })
      for (const bad of [
        null,
        [],
        { disconnected: [], generation: -1 },
        { disconnected: [], generation: 1.5 },
        { disconnected: [], generation: Number.MAX_SAFE_INTEGER + 1 },
        { disconnected: [], generation: 0, token: 'secret' },
        { revision: 1, shown: [], disconnected: [], generation: 0, routeSlots: [] },
        { revision: 0, shown: [HOST_A], disconnected: [], generation: 0 },
        { disconnected: [HOST_A, HOST_A], generation: 0 },
        { disconnected: ['*'], generation: 0 },
        { disconnected: ['all'], generation: 0 },
        { disconnected: ['bad id'], generation: 0 },
        { disconnected: ['bad\u0000id'], generation: 0 },
        { disconnected: ['x'.repeat(129)], generation: 0 },
        {
          disconnected: Array.from({ length: 201 }, (_, i) => `host-${i}`),
          generation: 0,
        },
      ]) {
        assert.throws(() => hubBad.restoreDesktopState(bad), {
          name: 'PreviewError',
          code: 'invalid_request',
        })
      }
      await hubBad.close()

      // 17c. Seeded disconnected list reaches HostClient before start(); nextGen starts at floor.
      const profileSeeded = path.join(root, 'resume-seeded')
      await mkdir(profileSeeded)
      let capturedDisconnectedAtCreate = null
      let startedBeforeCreate = null
      let client = null
      const hubSeeded = makeHub(profileSeeded, {
        cipher: makeTestCipher(),
        desktopResume: {
          revision: 3,
          shown: [HOST_A],
          disconnected: [HOST_A],
          generation: 7,
        },
        createClient: (opts) => {
          capturedDisconnectedAtCreate = opts.disconnected
          client = makeFakeHostClient(opts)
          startedBeforeCreate = client.started
          return client
        },
      })
      assert.equal(hubSeeded.isStarted(), false)
      assert.equal(hubSeeded.generation(), 7)
      assert.deepEqual(hubSeeded.disconnectedHosts(), [HOST_A])
      assert.equal(hubSeeded.canSleep(), true)

      await hubSeeded.start()
      assert.equal(hubSeeded.isStarted(), true)
      assert.ok(hubSeeded.deviceId())
      assert.equal(startedBeforeCreate, false)
      assert.deepEqual(capturedDisconnectedAtCreate, [HOST_A])
      assert.throws(() => hubSeeded.restoreDesktopState({ disconnected: [], generation: 9 }), {
        name: 'PreviewError',
        code: 'conflict',
      })

      // Empty hosts must allow sleeping even though deviceId() is populated.
      client.setHosts([])
      assert.equal(hubSeeded.canSleep(), true)
      assert.deepEqual(hubSeeded.disconnectedHosts(), [])

      // Online host and open port block sleep; generation increments strictly above floor 7.
      client.setHosts([
        makeHostStatus({ id: HOST_A, connection: { state: 'offline', disconnected: true } }),
        makeHostStatus({
          id: HOST_B,
          connection: { state: 'online', address: { host: '10.0.0.2', port: 9000 } },
        }),
      ])
      assert.equal(hubSeeded.canSleep(), false)
      const port = await client.openMainPort(HOST_B)
      assert.equal(port.generation, 8)
      assert.equal(hubSeeded.generation(), 8)

      // Open data stream blocks sleep until closed.
      let closeDataStream = null
      const fakeStream = {
        target: { kind: 'core:ports' },
        closed: false,
        onClose(cb) {
          closeDataStream = cb
        },
      }
      client.openDataStream = async () => fakeStream
      await hubSeeded.openDataStream(HOST_B, { kind: 'core:ports' })
      client.setHosts([])
      assert.equal(hubSeeded.canSleep(), false)
      port.close()
      assert.equal(hubSeeded.canSleep(), false)
      fakeStream.closed = true
      closeDataStream()
      assert.equal(hubSeeded.canSleep(), true)
      assert.equal(hubSeeded.generation(), 8)

      // Connecting, retrying, or non-disconnected offline hosts keep blocking sleep.
      for (const blockingConn of [
        { state: 'connecting' },
        { state: 'offline' },
        { state: 'offline', disconnected: true, retrying: true },
        { state: 'offline', wslPaused: 'idle' },
        { state: 'offline', sshPaused: 'idle' },
      ]) {
        client.setHosts([makeHostStatus({ id: HOST_A, connection: blockingConn })])
        assert.equal(
          hubSeeded.canSleep(),
          false,
          `expected canSleep=false for ${JSON.stringify(blockingConn)}`,
        )
      }

      // Explicitly disconnected and stopped hosts allow parking with exact disconnected IDs.
      client.setHosts([
        makeHostStatus({ id: HOST_A, connection: { state: 'offline', disconnected: true } }),
        makeHostStatus({
          id: HOST_B,
          connection: { state: 'offline', wslPaused: 'disconnected' },
        }),
        makeHostStatus({
          id: HOST_C,
          removed: true,
          connection: { state: 'stopped', reason: 'removed' },
        }),
      ])
      assert.equal(hubSeeded.canSleep(), true)
      assert.deepEqual(hubSeeded.disconnectedHosts(), [HOST_A, HOST_B])

      await hubSeeded.close()
      assert.equal(hubSeeded.canSleep(), false)
      assert.throws(() => hubSeeded.restoreDesktopState({ disconnected: [], generation: 0 }), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })

      // 17d. Active relay discovery or live relay token blocks RemoteHub.canSleep().
      const profileRelay = path.join(root, 'resume-relay')
      await mkdir(profileRelay)
      let relaySnap = { state: 'off', enabled: false, candidates: [] }
      let relayToken = null
      const hubRelay = makeHub(profileRelay, {
        cipher: makeTestCipher(),
        createClient: (opts) => makeFakeHostClient(opts),
        createRelay: () => ({
          bindAccount: () => () => {},
          clientOptions: () => ({
            relay: {
              main: 'https://relay.kettu.sh',
              token: () => relayToken,
              openSocket: () => {
                throw new Error('unused')
              },
            },
          }),
          stunServers: () => [],
          snapshot: () => relaySnap,
          enable: async () => {},
          refresh: async () => {},
          disable: () => {
            relaySnap = { state: 'off', enabled: false, candidates: [] }
            relayToken = null
          },
          pair: () => {},
          close: () => {},
        }),
      })
      await hubRelay.start()
      assert.equal(hubRelay.canSleep(), true)
      relaySnap = { state: 'ready', enabled: true, candidates: [] }
      assert.equal(hubRelay.canSleep(), false)
      relaySnap = { state: 'loading', enabled: false, candidates: [] }
      assert.equal(hubRelay.canSleep(), false)
      relaySnap = { state: 'failed', enabled: false, reason: 'unavailable', candidates: [] }
      assert.equal(hubRelay.canSleep(), false)
      relaySnap = { state: 'off', enabled: false, candidates: [] }
      relayToken = 'live-relay-token'
      assert.equal(hubRelay.canSleep(), false)
      relayToken = null
      assert.equal(hubRelay.canSleep(), true)
      await hubRelay.close()
    }
  } finally {
    for (const hub of hubs) await hub.close().catch(() => {})
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const prebuiltKernel = process.env.KETTU_TEST_KERNEL_FILE
  const { withHostModules } = await import('./host-import.mjs')
  const entryDir = await mkdtemp(path.join(tmpdir(), 'kettu-remote-hub-entry-'))
  try {
    const entry = path.join(entryDir, 'entry.ts')
    await writeFile(
      entry,
      `export { RemoteHub } from ${JSON.stringify(
        path.join(import.meta.dirname, 'live-remote-hub.ts'),
      )}\n` + `export { openProcessLog, flushLogSync } from '@shared/log/process-log'\n`,
    )
    const relayPath = path.join(import.meta.dirname, 'live-remote-relay.ts')
    const plugins = existsSync(relayPath)
      ? []
      : [
          {
            name: 'kettu-test-virtual-remote-relay',
            resolveId(source, importer) {
              if (source === './live-remote-relay' && importer?.endsWith('live-remote-hub.ts')) {
                return '\0virtual:live-remote-relay'
              }
              return null
            },
            load(id) {
              if (id === '\0virtual:live-remote-relay') {
                return `export class LiveRemoteRelay {
                  constructor(client, changed) { this._client = client; this._changed = changed }
                  bindAccount() { return () => {} }
                  clientOptions() { return {} }
                  stunServers() { return [] }
                  snapshot() { return { state: 'off', enabled: false, candidates: [] } }
                  async enable() {}
                  async refresh() {}
                  disable() {}
                  pair() {}
                  close() {}
                }\n`
              }
              return null
            },
          },
        ]
    await withHostModules(
      async (load) => {
        const module = await load(entry)
        await verifyLiveRemoteHub(module.RemoteHub, {
          openProcessLog: module.openProcessLog,
          flushLogSync: module.flushLogSync,
        })
      },
      {
        plugins,
        ...(prebuiltKernel && {
          define: { __KETTU_KERNEL_FILE__: JSON.stringify(prebuiltKernel) },
        }),
      },
    )
    console.log('Live remote hub checks passed.')
  } finally {
    await rm(entryDir, { recursive: true, force: true })
  }
}
