// Standalone isolated verification for `native/desktop/preview/live-plugin-remote.ts`.
// Run with `node native/desktop/preview/live-plugin-remote.test.mjs`.
// Uses only temp directories, in-memory Noise_IK/StreamMux transports, and loopback TCP:
// never connects to real devices, relays, SSH hosts, or user profiles.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { randomBytes } from 'node:crypto'
import console from 'node:console'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import net from 'node:net'
import { tmpdir } from 'node:os'
import path from 'node:path'

const PLUGIN_A = 'p00000000000a'
const PLUGIN_B = 'p00000000000b'
const CANARY_TOKEN = 'sk-plugin-remote-secret-canary-772198'
const CANARY_PATH = 'C:\\Users\\secret-owner\\private\\vault.key'

const base64 = (bytes) => Buffer.from(bytes).toString('base64')

function makeTestCipher() {
  return {
    available: async () => true,
    plainText: () => false,
    encrypt: async (value) => Buffer.from(`enc:${value}`, 'utf8'),
    decrypt: async (encrypted) => {
      const text = encrypted.toString('utf8')
      if (!text.startsWith('enc:')) throw new Error('corrupt ciphertext')
      return { result: text.slice(4), shouldReEncrypt: false }
    },
  }
}

function createMockHost(initialSnapshot) {
  const results = new Map()
  const waiters = new Map()
  const inboundMessages = []
  const inboundWaiters = []

  const assertClean = (label, value) => {
    const text = JSON.stringify(value)
    assert.equal(text.includes(CANARY_TOKEN), false, `Secret leaked in ${label}`)
    assert.equal(text.includes(CANARY_PATH), false, `Raw path leaked in ${label}`)
  }

  return {
    results,
    inboundMessages,
    waitResult(callId) {
      const list = results.get(callId)
      if (list && list.length > 0) return Promise.resolve(list[0])
      return new Promise((resolve) => waiters.set(callId, resolve))
    },
    waitInbound(predicate = () => true) {
      const found = inboundMessages.find(predicate)
      if (found) return Promise.resolve(found)
      return new Promise((resolve) => inboundWaiters.push({ predicate, resolve }))
    },
    host: {
      ...(initialSnapshot ? { plugins: initialSnapshot } : {}),
      pluginRemoteResult(callId, answer) {
        assertClean(`pluginRemoteResult(${callId})`, answer)
        const list = results.get(callId) ?? []
        list.push(answer)
        results.set(callId, list)
        const waiter = waiters.get(callId)
        if (waiter) {
          waiters.delete(callId)
          waiter(answer)
        }
      },
      deliverPluginRemoteMessage(pluginId, fromHostId, channel, payload) {
        const msg = { pluginId, fromHostId, channel, payload }
        inboundMessages.push(msg)
        for (let i = inboundWaiters.length - 1; i >= 0; i--) {
          if (inboundWaiters[i].predicate(msg)) {
            const [entry] = inboundWaiters.splice(i, 1)
            entry.resolve(msg)
          }
        }
      },
    },
  }
}

async function startLoopbackEchoServer() {
  const server = net.createServer((socket) => {
    socket.on('data', (chunk) => {
      socket.write(Buffer.concat([Buffer.from('echo:'), chunk]))
    })
  })
  await new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      server.off('error', reject)
      resolve()
    })
  })
  const addr = server.address()
  return {
    port: addr.port,
    close: () => new Promise((resolve) => server.close(() => resolve())),
  }
}

async function tcpRoundTrip(port, payload) {
  return new Promise((resolve, reject) => {
    const socket = net.connect({ host: '127.0.0.1', port })
    const timer = setTimeout(() => {
      socket.destroy()
      reject(new Error('TCP round trip timed out'))
    }, 5_000)
    socket.once('error', (err) => {
      clearTimeout(timer)
      reject(err)
    })
    socket.once('connect', () => socket.write(payload))
    socket.once('data', (chunk) => {
      clearTimeout(timer)
      socket.end()
      resolve(chunk.toString('utf8'))
    })
  })
}

async function waitUntil(predicate, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (predicate()) return
    await new Promise((r) => setTimeout(r, 15))
  }
  throw new Error('Timed out waiting for condition')
}

export async function verifyLivePluginRemote(deps) {
  const {
    LivePluginRemote,
    answerUnboundPluginRemoteCall,
    RemoteHub,
    LiveRemoteCalls,
    RemoteServer,
    DataLaneRouter,
    DeviceStore,
    ActivityLog,
    HostStore,
    PairingCodes,
    UserForwardsService,
    HostInboxService,
    memoryTransports,
    memoryPorts,
    generateKeyPair,
    importKeyPair,
    deviceId,
    DEFAULT_REMOTE_INBOX_SETTINGS,
    REMOTE_DESKTOP_PLUGIN_ID,
    HostingService,
    LocalSyncBackends,
    backendRequest,
    LiveConfigSync,
    DEFAULT_SETTINGS,
    sendBytesToInbox,
    computeBytesSha256,
  } = deps

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-plugin-remote-'))
  const cleanups = []

  try {
    // 1. Unbound fallback refuses host:plugin-remote-call and absorbs state/tunnels-close.
    {
      const mock = createMockHost()
      assert.equal(answerUnboundPluginRemoteCall(mock.host, { type: 'host:ready' }), false)
      assert.equal(
        answerUnboundPluginRemoteCall(mock.host, {
          type: 'host:plugin-state',
          syncBackends: [],
          permissions: {},
        }),
        true,
      )
      assert.equal(
        answerUnboundPluginRemoteCall(mock.host, {
          type: 'host:plugin-tunnels-close',
          pluginId: PLUGIN_A,
        }),
        true,
      )
      assert.equal(
        answerUnboundPluginRemoteCall(mock.host, {
          type: 'host:plugin-remote-call',
          callId: 1,
          pluginId: PLUGIN_A,
          call: { kind: 'hosts.list' },
        }),
        true,
      )
      assert.deepEqual(mock.results.get(1), [
        { ok: false, code: 'unavailable', message: 'Plugin remote bridge is not available.' },
      ])
    }

    // 2. Unstarted RemoteHub: zero auto-start, local state push/dedup, settings inbox fallback,
    //    permission enforcement, and invalid/oversized payload rejection.
    {
      const profile = path.join(root, 'lazy-profile')
      await mkdir(profile)
      let hubStarted = false
      const hub = new RemoteHub(profile, {
        cipher: makeTestCipher(),
        createClient: () => {
          hubStarted = true
          throw new Error('should not start')
        },
      })
      cleanups.push(() => hub.close())

      const stateUpdates = []
      const inboxDir = path.join(root, 'settings-inbox')
      await mkdir(inboxDir)
      const bridge = new LivePluginRemote(hub, {
        settings: {
          snapshot: () => ({
            remote: {
              inbox: {
                ...DEFAULT_REMOTE_INBOX_SETTINGS,
                dir: inboxDir,
                requireConfirm: false,
              },
            },
          }),
        },
        initialState: {
          permissions: { [PLUGIN_A]: ['remote.hosts', 'remote.stream'] },
          titles: { [PLUGIN_A]: 'Sync Drop' },
          syncBackends: [
            {
              id: `plugin:${PLUGIN_A}:s3`,
              pluginId: PLUGIN_A,
              backendId: 's3',
              name: 'S3 Sync',
              description: 'Encrypted bucket',
            },
          ],
        },
        onStateChanged: (next) => stateUpdates.push(next),
      })
      cleanups.push(() => bridge.close())

      const mock = createMockHost()
      bridge.bind(mock.host)
      assert.equal(stateUpdates.length, 1)
      assert.equal(bridge.pluginSyncBackends().length, 1)
      assert.equal(bridge.pluginSyncBackends()[0].id, `plugin:${PLUGIN_A}:s3`)

      // Duplicate host:plugin-state is deduplicated; malformed entries are filtered out.
      assert.equal(
        bridge.handle(mock.host, {
          type: 'host:plugin-state',
          syncBackends: [
            {
              id: `plugin:${PLUGIN_A}:s3`,
              pluginId: PLUGIN_A,
              backendId: 's3',
              name: 'S3 Sync',
              description: 'Encrypted bucket',
            },
            { id: 'bad-id', pluginId: PLUGIN_A, backendId: 'x', name: 'Bad' },
          ],
          permissions: {
            [PLUGIN_A]: ['remote.hosts', 'remote.stream'],
            '../bad/plugin': ['remote.hosts'],
          },
          titles: { [PLUGIN_A]: 'Sync Drop' },
        }),
        true,
      )
      assert.equal(stateUpdates.length, 1)

      // hosts.list returns [] without starting RemoteHub.
      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 10,
        pluginId: PLUGIN_A,
        call: { kind: 'hosts.list' },
      })
      assert.deepEqual(await mock.waitResult(10), { ok: true, result: [] })
      assert.equal(hubStarted, false)

      // inbox.status works locally with settings fallback.
      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 11,
        pluginId: PLUGIN_A,
        call: { kind: 'inbox.status' },
      })
      const inboxAns = await mock.waitResult(11)
      assert.equal(inboxAns.ok, true)
      assert.equal(inboxAns.result.requireConfirm, false)
      assert.deepEqual(inboxAns.result.recent, [])

      // Missing permission (`remote.forward`) is refused.
      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 12,
        pluginId: PLUGIN_A,
        call: { kind: 'forward.list' },
      })
      assert.equal((await mock.waitResult(12)).code, 'forbidden')

      // Invalid call / filePath injection on inbox.send is refused.
      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 13,
        pluginId: PLUGIN_A,
        call: {
          kind: 'inbox.send',
          hostId: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
          fileName: 'a.txt',
          dataBase64: Buffer.from('hi').toString('base64'),
          filePath: CANARY_PATH,
        },
      })
      assert.equal((await mock.waitResult(13)).code, 'invalid_params')

      // stream.send while RemoteHub is stopped returns host_offline without auto-starting.
      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 14,
        pluginId: PLUGIN_A,
        call: {
          kind: 'stream.send',
          hostId: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
          channel: 'ping',
          payload: { ok: true },
        },
      })
      assert.equal((await mock.waitResult(14)).code, 'host_offline')
      assert.equal(hubStarted, false)

      // Closing clears state and notifies state listeners.
      await bridge.close()
      assert.deepEqual(bridge.pluginState(), { syncBackends: [], permissions: {}, titles: {} })
      assert.equal(stateUpdates.length, 2)
    }

    // 3. Full bidirectional end-to-end test over real RemoteHub + RemoteServer (in-memory Noise_IK):
    //    hosts.list, forward.listPorts, forward.open/list/close (real TCP echo),
    //    inbox.send (real HostInboxService + SHA-256), stream.send + inbound remote.message
    //    with cryptographic senderHostProof, LiveNative REMOTE_DESKTOP_PLUGIN_ID non-collision,
    //    and host:plugin-tunnels-close + permission revocation cleanup.
    {
      const echo = await startLoopbackEchoServer()
      cleanups.push(() => echo.close())

      const remoteHostDir = path.join(root, 'remote-host')
      const localProfileDir = path.join(root, 'local-profile')
      const remoteInboxDir = path.join(root, 'remote-inbox')
      await Promise.all([mkdir(remoteHostDir), mkdir(localProfileDir), mkdir(remoteInboxDir)])

      const noopLog = () => {}
      const [remoteDevices, remoteActivity] = await Promise.all([
        DeviceStore.load(remoteHostDir, noopLog),
        ActivityLog.load(remoteHostDir, noopLog),
      ])

      const remoteHostKey = await generateKeyPair()
      const remoteHostId = await deviceId(remoteHostKey.publicKey)
      const localDevicePrivBytes = randomBytes(32)
      const localDeviceKey = await importKeyPair(localDevicePrivBytes)
      const localHostKey = await generateKeyPair()
      const localHostId = await deviceId(localHostKey.publicKey)

      // Pair local desktop device onto remote server.
      await remoteDevices.add({
        publicKey: base64(localDeviceKey.publicKey),
        name: 'LocalDesktop',
        kind: 'desktop',
        platform: process.platform,
        model: 'GPUI',
      })

      const remoteRouter = new DataLaneRouter()
      const remoteForwards = new UserForwardsService({
        allowUserForwards: () => true,
        probeListeningPorts: async () => [
          { host: '127.0.0.1', port: echo.port, process: 'echo-svc' },
        ],
        log: noopLog,
      })
      remoteForwards.register(remoteRouter)

      const remoteInbox = new HostInboxService({
        getConfig: () => ({
          ...DEFAULT_REMOTE_INBOX_SETTINGS,
          dir: remoteInboxDir,
          requireConfirm: false,
        }),
        checkDiskFreeBytes: async () => 1024 * 1024 * 1024,
        log: noopLog,
      })
      remoteInbox.register(remoteRouter)

      // Remote server also runs a LivePluginRemote attached to remoteRouter to receive Tier 2 stream.send!
      const remoteDummyProfile = path.join(root, 'remote-dummy-hub')
      await mkdir(remoteDummyProfile)
      const remoteHubStub = new RemoteHub(remoteDummyProfile, { cipher: makeTestCipher() })
      cleanups.push(() => remoteHubStub.close())

      const remoteMockHost = createMockHost()
      const remotePluginBridge = new LivePluginRemote(remoteHubStub, {
        ownHostIdentity: () => ({ hostId: remoteHostId, keyPair: remoteHostKey }),
        listKnownHosts: () => [
          {
            id: localHostId,
            publicKey: base64(localHostKey.publicKey),
            name: 'LocalDesktop',
            platform: process.platform,
            connection: { state: 'online' },
          },
        ],
      })
      cleanups.push(() => remotePluginBridge.close())
      remotePluginBridge.bind(remoteMockHost.host)
      remotePluginBridge.handle(remoteMockHost.host, {
        type: 'host:plugin-state',
        syncBackends: [],
        permissions: { [PLUGIN_A]: ['remote.stream'] },
        titles: { [PLUGIN_A]: 'Plugin A' },
      })

      // Also register a simulated LiveNative exact plugin handler for REMOTE_DESKTOP_PLUGIN_ID.
      let nativeStreamHits = 0
      const detachNativeStub = remoteRouter.registerPlugin(
        REMOTE_DESKTOP_PLUGIN_ID,
        'video',
        (request) => {
          nativeStreamHits += 1
          request.reject({ code: 'busy', message: 'native_handler_reached' })
        },
      )
      cleanups.push(async () => detachNativeStub())

      const detachRemotePlugin = remotePluginBridge.attach(remoteRouter, {
        ownHostIdentity: () => ({ hostId: remoteHostId, keyPair: remoteHostKey }),
        inboxSnapshot: () => ({
          resolvedDir: remoteInbox.getResolvedDir(),
          config: { ...DEFAULT_REMOTE_INBOX_SETTINGS, dir: remoteInboxDir, requireConfirm: false },
          recent: remoteInbox.listRecent(),
        }),
        isDeviceActive: () => true,
      })
      cleanups.push(async () => detachRemotePlugin())

      const remotePairing = new PairingCodes({
        hostKey: remoteHostKey.publicKey,
        addresses: () => [{ host: '127.0.0.1', port: 47821 }],
        send: () => {},
      })
      const remoteServer = new RemoteServer({
        staticKey: remoteHostKey,
        devices: remoteDevices,
        activity: remoteActivity,
        pairing: remotePairing,
        host: { name: 'BuildBox', platform: process.platform, version: '1.0.0-test' },
        uploads: path.join(remoteHostDir, 'uploads'),
        openAgentPort: async () => memoryPorts()[0],
        dataLaneRouter: remoteRouter,
        changed: () => {},
        log: noopLog,
      })
      cleanups.push(() => remoteServer.stop('stopping'))

      // Local RemoteHub configured with in-memory transport to remoteServer.
      const localHub = new RemoteHub(localProfileDir, {
        cipher: makeTestCipher(),
        loadKey: async () => ({
          privateKey: base64(localDevicePrivBytes),
          plainText: false,
        }),
        loadHosts: async (dir, log) => {
          const store = await HostStore.load(dir, log)
          await store.add({
            publicKey: base64(remoteHostKey.publicKey),
            name: 'BuildBox',
            displayName: 'BuildBox Alias',
            platform: process.platform,
            version: '1.0.0-test',
            addresses: [{ host: '127.0.0.1', port: 47821 }],
            deviceName: 'LocalDesktop',
          })
          return store
        },
        loadPeers: async () => null,
        clientOptions: {
          networkCheckMs: null,
          connect: async () => {
            const [deviceSide, hostSide] = memoryTransports()
            remoteServer.accept(hostSide, 'direct')
            return deviceSide
          },
        },
      })
      cleanups.push(() => localHub.close())

      await localHub.start()
      await waitUntil(() => localHub.list().some((h) => h.id === remoteHostId && h.online))
      assert.equal(localHub.deviceId(), await deviceId(localDeviceKey.publicKey))
      assert.equal(localHub.viaOfHost(remoteHostId), 'direct')

      // Wire LivePluginRemote through LiveRemoteCalls!
      const forwardsChanges = []
      const localPluginRemote = new LivePluginRemote(localHub, {
        ownHostIdentity: () => ({ hostId: localHostId, keyPair: localHostKey }),
        onForwardsChanged: (tunnels) => forwardsChanges.push(tunnels.length),
      })
      const remoteCalls = new LiveRemoteCalls(localHub, { pluginRemote: localPluginRemote })
      cleanups.push(() => remoteCalls.close())

      const localMock = createMockHost()
      const combinedHost = {
        ...localMock.host,
        hostBridgeResult() {},
        hostBridgeEvent() {},
        botRemoteResult() {},
        botRemoteEvent() {},
      }
      remoteCalls.bind(combinedHost)
      assert.equal(
        remoteCalls.handle(combinedHost, {
          type: 'host:plugin-state',
          syncBackends: [],
          permissions: {
            [PLUGIN_A]: ['remote.hosts', 'remote.forward', 'remote.stream'],
            [PLUGIN_B]: ['remote.forward'],
          },
          titles: { [PLUGIN_A]: 'Plugin A', [PLUGIN_B]: 'Plugin B' },
        }),
        true,
      )

      // 3a. hosts.list returns sanitized paired host summary.
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-remote-call',
        callId: 201,
        pluginId: PLUGIN_A,
        call: { kind: 'hosts.list' },
      })
      const hostsAns = await localMock.waitResult(201)
      assert.deepEqual(hostsAns, {
        ok: true,
        result: [
          {
            id: remoteHostId,
            name: 'BuildBox Alias',
            platform: process.platform,
            online: true,
          },
        ],
      })

      // 3b. forward.listPorts discovers probed remote loopback port.
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-remote-call',
        callId: 202,
        pluginId: PLUGIN_A,
        call: { kind: 'forward.listPorts', hostId: remoteHostId },
      })
      assert.deepEqual(await localMock.waitResult(202), {
        ok: true,
        result: [{ port: echo.port, processName: 'echo-svc', protocol: 'tcp' }],
      })

      // 3c. forward.open -> real TCP echo round-trip -> forward.list -> host:plugin-tunnels-close!
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-remote-call',
        callId: 203,
        pluginId: PLUGIN_A,
        call: { kind: 'forward.open', hostId: remoteHostId, remotePort: echo.port },
      })
      const openAns = await localMock.waitResult(203)
      assert.equal(openAns.ok, true)
      const tunnelA = openAns.result
      assert.equal(tunnelA.localHost, '127.0.0.1')
      assert.equal(await tcpRoundTrip(tunnelA.localPort, 'hello-tunnel'), 'echo:hello-tunnel')

      // Open second tunnel under PLUGIN_B to verify per-plugin close isolation.
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-remote-call',
        callId: 204,
        pluginId: PLUGIN_B,
        call: { kind: 'forward.open', hostId: remoteHostId, remotePort: echo.port },
      })
      const tunnelB = (await localMock.waitResult(204)).result
      assert.equal(localPluginRemote.listActiveTunnels().length, 2)

      // Closing PLUGIN_A tunnels leaves PLUGIN_B intact.
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-tunnels-close',
        pluginId: PLUGIN_A,
      })
      assert.equal(localPluginRemote.listActiveTunnels().length, 1)
      assert.equal(await tcpRoundTrip(tunnelB.localPort, 'still-up'), 'echo:still-up')

      // Removing remote.forward permission from PLUGIN_B via host:plugin-state auto-closes tunnelB.
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-state',
        syncBackends: [],
        permissions: { [PLUGIN_A]: ['remote.hosts', 'remote.stream'] },
        titles: { [PLUGIN_A]: 'Plugin A' },
      })
      assert.equal(localPluginRemote.listActiveTunnels().length, 0)
      assert.ok(forwardsChanges.includes(2))
      assert.ok(forwardsChanges.at(-1) === 0)

      // 3d. inbox.send transfers bytes over real DataLane -> HostInboxService + SHA-256 verification.
      const fileBytes = Buffer.from('hello-from-gpui-plugin', 'utf8')
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-remote-call',
        callId: 205,
        pluginId: PLUGIN_A,
        call: {
          kind: 'inbox.send',
          hostId: remoteHostId,
          fileName: 'report.txt',
          dataBase64: fileBytes.toString('base64'),
        },
      })
      const sendAns = await localMock.waitResult(205)
      assert.equal(sendAns.ok, true)
      assert.equal(sendAns.result.status, 'completed')
      assert.equal(sendAns.result.fileName, 'report.txt')
      assert.equal(sendAns.result.sizeBytes, fileBytes.byteLength)
      assert.equal(
        await readFile(path.join(remoteInboxDir, 'report.txt'), 'utf8'),
        'hello-from-gpui-plugin',
      )

      // Remote inbox.status reflects the received item with folded displayDir.
      remotePluginBridge.handle(remoteMockHost.host, {
        type: 'host:plugin-remote-call',
        callId: 301,
        pluginId: PLUGIN_A,
        call: { kind: 'inbox.status' },
      })
      const remoteInboxStatus = await remoteMockHost.waitResult(301)
      assert.equal(remoteInboxStatus.ok, true)
      assert.equal(remoteInboxStatus.result.recent.length, 1)
      assert.equal(remoteInboxStatus.result.recent[0].fileName, 'report.txt')

      // 3e. stream.send delivers Tier 2 remote.message with verified cryptographic senderHostId!
      remoteCalls.handle(combinedHost, {
        type: 'host:plugin-remote-call',
        callId: 206,
        pluginId: PLUGIN_A,
        call: {
          kind: 'stream.send',
          hostId: remoteHostId,
          channel: 'sync.ping',
          payload: { seq: 42 },
        },
      })
      assert.deepEqual(await localMock.waitResult(206), { ok: true, result: null })
      const received = await remoteMockHost.waitInbound((m) => m.channel === 'sync.ping')
      assert.deepEqual(received, {
        pluginId: PLUGIN_A,
        fromHostId: localHostId,
        channel: 'sync.ping',
        payload: { seq: 42 },
      })

      // 3f. Coexistence with LiveNative on shared DataLaneRouter: REMOTE_DESKTOP_PLUGIN_ID hits native handler.
      await assert.rejects(
        () =>
          localHub.openDataStream(remoteHostId, {
            kind: 'plugin',
            pluginId: REMOTE_DESKTOP_PLUGIN_ID,
            channel: 'video',
          }),
        /native_handler_reached/,
      )
      assert.equal(nativeStreamHits, 1)

      await remoteCalls.close()
    }

    // 4. Error redaction and exact-once settlement on close() while call is in flight.
    {
      const profile = path.join(root, 'redact-profile')
      await mkdir(profile)
      const hub = new RemoteHub(profile, { cipher: makeTestCipher() })
      cleanups.push(() => hub.close())

      let releaseStream
      const bridge = new LivePluginRemote(hub, {
        openDataStream: async (_hostId, target) => {
          if (target.kind === 'core' && target.service === 'ports') {
            throw new Error(`secret fail ${CANARY_TOKEN} at ${CANARY_PATH}`)
          }
          await new Promise((resolve) => {
            releaseStream = resolve
          })
          throw new Error('late')
        },
      })
      cleanups.push(() => bridge.close())

      const mock = createMockHost()
      bridge.bind(mock.host)
      bridge.handle(mock.host, {
        type: 'host:plugin-state',
        syncBackends: [],
        permissions: { [PLUGIN_A]: ['remote.forward', 'remote.stream'] },
        titles: { [PLUGIN_A]: 'Plugin A' },
      })

      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 401,
        pluginId: PLUGIN_A,
        call: { kind: 'forward.listPorts', hostId: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' },
      })
      const redactedAns = await mock.waitResult(401)
      assert.equal(redactedAns.ok, false)

      bridge.handle(mock.host, {
        type: 'host:plugin-remote-call',
        callId: 402,
        pluginId: PLUGIN_A,
        call: {
          kind: 'stream.send',
          hostId: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
          channel: 'hang',
          payload: 1,
        },
      })
      const closing = bridge.close()
      assert.deepEqual(mock.results.get(402), [
        { ok: false, code: 'unavailable', message: 'Plugin remote bridge is closed.' },
      ])
      releaseStream?.()
      await closing
      assert.equal(mock.results.get(402).length, 1)
    }

    // 5. HostingService `options.pluginRemote` end-to-end: attach(router, context),
    //    live HostingData.inboxSnapshot() with recent items, HostIdentity (hostId + staticKey),
    //    device revocation blocking inbound streams, disconnectForwards -> closeAllTunnels,
    //    and synchronous detach on stop/close.
    {
      const hostProfile = path.join(root, 'hosting-service-profile')
      const inboxDir = path.join(root, 'hosting-service-inbox')
      const clientDir = path.join(root, 'hosting-service-client')
      await Promise.all([mkdir(hostProfile), mkdir(inboxDir), mkdir(clientDir)])

      let fullSettings = {
        ...DEFAULT_SETTINGS,
        remote: {
          ...DEFAULT_SETTINGS.remote,
          allowUserForwards: true,
          inbox: {
            ...DEFAULT_REMOTE_INBOX_SETTINGS,
            dir: inboxDir,
            requireConfirm: false,
          },
        },
      }
      let attachedServer = null
      let closeAllCalls = 0
      const dummyHubProfile = path.join(root, 'hosting-dummy-hub')
      await mkdir(dummyHubProfile)
      const dummyHub = new RemoteHub(dummyHubProfile, { cipher: makeTestCipher() })
      cleanups.push(() => dummyHub.close())

      const hostedPluginRemote = new LivePluginRemote(dummyHub, {
        settings: { snapshot: () => fullSettings },
      })
      cleanups.push(() => hostedPluginRemote.close())

      const hostedMock = createMockHost()
      hostedPluginRemote.bind(hostedMock.host)
      hostedPluginRemote.handle(hostedMock.host, {
        type: 'host:plugin-state',
        syncBackends: [],
        permissions: { [PLUGIN_A]: ['remote.stream'] },
        titles: { [PLUGIN_A]: 'Hosted Drop' },
      })

      let observedAttach = 0
      let observedDetach = 0
      let latestContext = null
      const wrappedPluginRemote = {
        attach(router, context) {
          observedAttach += 1
          latestContext = context
          const innerDetach = hostedPluginRemote.attach(router, context)
          return () => {
            observedDetach += 1
            innerDetach()
          }
        },
        closeAllTunnels(reason) {
          closeAllCalls += 1
          return hostedPluginRemote.closeAllTunnels(reason)
        },
      }

      const hosting = new HostingService(
        {
          profile: hostProfile,
          locale: () => 'en',
          cloud: () => false,
          emit() {},
        },
        { connect() {} },
        {
          cipher: makeTestCipher(),
          pluginRemote: wrappedPluginRemote,
          settings: {
            snapshot: () => fullSettings,
            mutate: async (fn) => {
              fullSettings = fn(fullSettings)
              return fullSettings
            },
            onCloudChange: () => () => {},
          },
          createListener: (options) => {
            attachedServer = options.server
            let status = { state: 'off' }
            return {
              get status() {
                return status
              },
              async apply(settings) {
                status =
                  settings?.enabled && settings.port !== null
                    ? {
                        state: 'listening',
                        port: settings.port,
                        addresses: [{ host: '127.0.0.1', port: settings.port }],
                      }
                    : { state: 'off' }
                options.server.setAddresses(status.state === 'listening' ? status.addresses : [])
                options.changed()
              },
              stop() {
                status = { state: 'off' }
              },
            }
          },
          writeLog() {},
          pickPort: () => 47891,
          hostName: () => 'HostedDesktop',
          systemName: async () => 'HostedDesktop',
        },
      )
      cleanups.push(() => hosting.close())

      const startedSnap = await hosting.handle(0, 1, { action: 'start', confirmed: true })
      assert.equal(observedAttach, 1)
      assert.equal(observedDetach, 0)
      assert.ok(attachedServer)
      const identity = latestContext.ownHostIdentity()
      assert.ok(identity)
      assert.equal(identity.hostId, await deviceId(identity.keyPair.publicKey))

      // Pair an in-memory client to the HostingService's real RemoteServer.
      const peerPrivBytes = randomBytes(32)
      const peerKey = await importKeyPair(peerPrivBytes)
      const peerDeviceId = await deviceId(peerKey.publicKey)
      await attachedServer.options.devices.add({
        publicKey: base64(peerKey.publicKey),
        name: 'PeerWorkstation',
        kind: 'desktop',
        platform: process.platform,
        model: 'GPUI',
      })
      assert.equal(latestContext.isDeviceActive(peerDeviceId), true)

      const peerHub = new RemoteHub(clientDir, {
        cipher: makeTestCipher(),
        loadKey: async () => ({
          privateKey: base64(peerPrivBytes),
          plainText: false,
        }),
        loadHosts: async (dir, log) => {
          const store = await HostStore.load(dir, log)
          await store.add({
            publicKey: base64(identity.keyPair.publicKey),
            name: 'HostedDesktop',
            platform: process.platform,
            version: '1.0.0-test',
            addresses: [{ host: '127.0.0.1', port: 47891 }],
            deviceName: 'PeerWorkstation',
          })
          return store
        },
        loadPeers: async () => null,
        clientOptions: {
          networkCheckMs: null,
          connect: async () => {
            const [deviceSide, hostSide] = memoryTransports()
            attachedServer.accept(hostSide, 'direct')
            return deviceSide
          },
        },
      })
      cleanups.push(() => peerHub.close())
      await peerHub.start()
      await waitUntil(() => peerHub.list().some((h) => h.id === identity.hostId && h.online))

      // Deliver a real file into HostingData's HostInboxService, then verify hostedPluginRemote inbox.status sees recent!
      const dropBytes = Buffer.from('drop-into-hosting-data', 'utf8')
      await sendBytesToInbox(
        (hostId, target, meta, opts) => peerHub.openDataStream(hostId, target, meta, opts),
        identity.hostId,
        dropBytes,
        {
          transferId: 'tx-hosting-1',
          filename: 'hosted-note.txt',
          sha256: computeBytesSha256(dropBytes),
        },
      )
      hostedPluginRemote.handle(hostedMock.host, {
        type: 'host:plugin-remote-call',
        callId: 501,
        pluginId: PLUGIN_A,
        call: { kind: 'inbox.status' },
      })
      const hostedInbox = await hostedMock.waitResult(501)
      assert.equal(hostedInbox.ok, true)
      assert.equal(hostedInbox.result.recent.length, 1)
      assert.equal(hostedInbox.result.recent[0].fileName, 'hosted-note.txt')

      // Send a Tier 2 stream.send from peer -> HostingService -> hostedPluginRemote -> AgentHost!
      const peerPluginRemote = new LivePluginRemote(peerHub)
      cleanups.push(() => peerPluginRemote.close())
      const peerMock = createMockHost()
      peerPluginRemote.bind(peerMock.host)
      peerPluginRemote.handle(peerMock.host, {
        type: 'host:plugin-state',
        syncBackends: [],
        permissions: { [PLUGIN_A]: ['remote.stream'] },
        titles: { [PLUGIN_A]: 'Peer Drop' },
      })
      peerPluginRemote.handle(peerMock.host, {
        type: 'host:plugin-remote-call',
        callId: 502,
        pluginId: PLUGIN_A,
        call: {
          kind: 'stream.send',
          hostId: identity.hostId,
          channel: 'hosting.ping',
          payload: { ok: true },
        },
      })
      assert.deepEqual(await peerMock.waitResult(502), { ok: true, result: null })
      const hostingMsg = await hostedMock.waitInbound((m) => m.channel === 'hosting.ping')
      assert.equal(hostingMsg.pluginId, PLUGIN_A)
      assert.equal(hostingMsg.fromHostId, peerDeviceId)
      assert.deepEqual(hostingMsg.payload, { ok: true })

      // disconnectForwards triggers pluginRemote.closeAllTunnels.
      const beforeDisconnect = await hosting.handle(0, 2, { action: 'status' })
      await hosting.handle(0, 3, {
        action: 'disconnectForwards',
        confirmed: true,
        revision: beforeDisconnect.revision,
      })
      assert.equal(closeAllCalls, 1)

      // Revoking the device flips isDeviceActive to false immediately.
      const beforeRevoke = await hosting.handle(0, 4, { action: 'status' })
      await hosting.handle(0, 5, {
        action: 'revoke',
        deviceId: peerDeviceId,
        revision: beforeRevoke.revision,
        confirmed: true,
      })
      assert.equal(latestContext.isDeviceActive(peerDeviceId), false)

      // Stopping HostingService detaches pluginRemote synchronously and clears HostIdentity / inboxSnapshot.
      await hosting.handle(0, 6, { action: 'stop' })
      assert.equal(observedDetach, 1)
      assert.equal(latestContext.ownHostIdentity(), null)
      assert.equal(latestContext.inboxSnapshot(), null)
      assert.equal(startedSnap.state, 'listening')
      await hosting.close()
    }

    // 6. Plugin config sync backend linkage: host:plugin-state -> subscribeSyncBackends ->
    //    LocalSyncBackends (review invalidation & currentUnavailable) + LiveConfigSync (active invalidation).
    {
      const syncProfile = path.join(root, 'plugin-sync-profile')
      await mkdir(syncProfile)
      const dummyHub = new RemoteHub(syncProfile, { cipher: makeTestCipher() })
      cleanups.push(() => dummyHub.close())
      const pluginRemote = new LivePluginRemote(dummyHub)
      cleanups.push(() => pluginRemote.close())

      const mockHost = createMockHost()
      pluginRemote.bind(mockHost.host)

      const backendId = `plugin:${PLUGIN_A}:vault`
      const backendInfo = {
        id: backendId,
        pluginId: PLUGIN_A,
        backendId: 'vault',
        name: 'Vault Plugin',
        description: 'Custom E2EE vault',
      }

      const backendEvents = []
      const unsubBackends = pluginRemote.subscribeSyncBackends((list) => backendEvents.push(list))

      // Push initial plugin-state with sync backend.
      pluginRemote.handle(mockHost.host, {
        type: 'host:plugin-state',
        syncBackends: [backendInfo],
        permissions: { [PLUGIN_A]: ['remote.hosts'] },
        titles: { [PLUGIN_A]: 'Vault Plugin' },
      })
      assert.equal(backendEvents.length, 1)
      assert.equal(backendEvents[0][0].id, backendId)

      // Permission-only change (syncBackends unchanged) does NOT spam subscribeSyncBackends.
      pluginRemote.handle(mockHost.host, {
        type: 'host:plugin-state',
        syncBackends: [backendInfo],
        permissions: { [PLUGIN_A]: ['remote.hosts', 'remote.stream'] },
        titles: { [PLUGIN_A]: 'Vault Plugin' },
      })
      assert.equal(backendEvents.length, 1)

      const unavailabilityFlags = []
      const picker = new LocalSyncBackends({
        profile: syncProfile,
        cipher: makeTestCipher(),
        owner: () => 'acct-1',
        remote: () => ({ ...DEFAULT_SETTINGS.remote, ownRelays: [], relayOrder: [] }),
        plugins: {
          list: () => pluginRemote.pluginSyncBackends(),
          invoke: async () => ({
            ok: true,
            result: {
              generation: 1,
              nextRevision: 0,
              itemCount: 0,
              usedBytes: 0,
              quotaBytes: null,
            },
          }),
        },
        keys: async () => ({}),
        checkStore: async () => {},
        pluginState: pluginRemote,
        onPluginBackendsChanged: (d) => unavailabilityFlags.push(d.currentUnavailable),
      })
      cleanups.push(async () => picker.close())

      const listed = await picker.menu('acct-1', false, () => {})
      assert.equal(listed.items.length, 2)
      assert.equal(listed.items[1].kind, 'plugin')
      assert.equal(listed.items[1].name, 'Vault Plugin')

      // Select the plugin sync backend.
      await picker.menu(
        'acct-1',
        backendRequest({ action: 'syncBackends', revision: listed.revision, index: 1 }),
        () => {},
      )
      assert.equal(picker.isOfficial, false)

      // Create LiveConfigSync linked to pluginRemote.subscribeSyncBackends.
      let syncChangedHits = 0
      let releaseStatus
      const sync = new LiveConfigSync({
        profile: syncProfile,
        cipher: makeTestCipher(),
        cloud: () => true,
        accountId: () => 'acct-1',
        deviceId: async () => 'dev-1',
        settings: {
          snapshot: () => DEFAULT_SETTINGS,
          applyExternalPatch: async () => ({}),
        },
        ready: async () => {},
        backend: () => ({
          id: backendId,
          status: () =>
            new Promise((resolve) => {
              releaseStatus = () =>
                resolve({
                  enabled: true,
                  vaultGeneration: 1,
                  cursor: 0,
                  usedBytes: 0,
                })
            }),
          list: async () => ({ items: [], cursor: 0 }),
          get: async () => null,
          put: async () => ({ ok: true, etag: '1', revision: 1 }),
          delete: async () => ({ ok: true, revision: 1 }),
          reset: async () => ({ vaultGeneration: 2 }),
        }),
        copyRecoveryCode: async () => {},
        pluginBackends: pluginRemote,
        onPluginBackendsChanged: () => {
          syncChangedHits += 1
        },
      })
      cleanups.push(() => sync.close())

      // Start an operation using the plugin backend so LiveConfigSync tracks active plugin backendId.
      const initialSyncStatus = await sync.handle({ action: 'syncStatus' })
      const setupOp = sync
        .handle({ action: 'syncCreate', confirmed: true, revision: initialSyncStatus.revision })
        .catch(() => 'aborted')
      await waitUntil(() => releaseStatus !== undefined)
      assert.equal(sync.running, true)

      // Disable the plugin via host:plugin-state: picker flags currentUnavailable, LiveConfigSync aborts & invalidates!
      pluginRemote.handle(mockHost.host, {
        type: 'host:plugin-state',
        syncBackends: [],
        permissions: {},
        titles: {},
      })
      assert.equal(unavailabilityFlags.at(-1), true)
      assert.equal(syncChangedHits, 1)
      assert.equal(sync.running, false)
      releaseStatus()
      await setupOp

      // Stale menu revision from before plugin removal must be rejected with conflict.
      await assert.rejects(
        () =>
          picker.menu(
            'acct-1',
            backendRequest({ action: 'syncBackends', revision: listed.revision, index: 1 }),
            () => {},
          ),
        { code: 'conflict' },
      )

      unsubBackends()
      await sync.close()
      picker.close()
      await pluginRemote.close()
    }
  } finally {
    for (const cleanup of cleanups.reverse()) {
      await cleanup().catch(() => {})
    }
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const entryDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-plugin-remote-entry-'))
  try {
    const entry = path.join(entryDir, 'entry.ts')
    await writeFile(
      entry,
      [
        `export { LivePluginRemote, answerUnboundPluginRemoteCall } from ${JSON.stringify(path.join(import.meta.dirname, 'live-plugin-remote.ts'))}`,
        `export { RemoteHub } from ${JSON.stringify(path.join(import.meta.dirname, 'live-remote-hub.ts'))}`,
        `export { LiveRemoteCalls } from ${JSON.stringify(path.join(import.meta.dirname, 'live-remote-calls.ts'))}`,
        `export { RemoteServer } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/server.ts'))}`,
        `export { DataLaneRouter } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/data-lane.ts'))}`,
        `export { DeviceStore } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/devices.ts'))}`,
        `export { ActivityLog } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/activity.ts'))}`,
        `export { HostStore } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/hosts.ts'))}`,
        `export { PairingCodes } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/pairing.ts'))}`,
        `export { UserForwardsService } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/user-forwards.ts'))}`,
        `export { HostInboxService } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/inbox.ts'))}`,
        `export { memoryTransports, memoryPorts } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/testing/memory.ts'))}`,
        `export { generateKeyPair, importKeyPair } from '@shared/remote/noise'`,
        `export { deviceId } from '@shared/remote/device'`,
        `export { DEFAULT_REMOTE_INBOX_SETTINGS, DEFAULT_SETTINGS } from '@shared/settings'`,
        `export { REMOTE_DESKTOP_PLUGIN_ID } from '@shared/native-plugins'`,
        `export { HostingService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-hosting.ts'))}`,
        `export { LocalSyncBackends, backendRequest } from ${JSON.stringify(path.join(import.meta.dirname, 'live-sync-backends.ts'))}`,
        `export { LiveConfigSync } from ${JSON.stringify(path.join(import.meta.dirname, 'live-config-sync.ts'))}`,
        `export { sendBytesToInbox, computeBytesSha256 } from ${JSON.stringify(path.resolve(import.meta.dirname, '../../../src/remote-host/inbox.ts'))}`,
      ].join('\n') + '\n',
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLivePluginRemote(module)
    console.log('Live plugin remote checks passed.')
  } finally {
    await rm(entryDir, { recursive: true, force: true })
  }
}
