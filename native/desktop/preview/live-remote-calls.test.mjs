// Standalone verification for `native/desktop/preview/live-remote-calls.ts`.
// Run with `node native/desktop/preview/live-remote-calls.test.mjs`.
// Uses only temp directories and in-memory doubles: never touches real user profiles,
// real network sockets, SSH, accounts, or real credentials.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANARY_TOKEN = 'sk-remote-bridge-secret-canary-9918273645'
const CANARY_PATH = 'C:\\Users\\secret-owner\\private\\vault.key'
const HOST_ONLINE = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
const HOST_LEGACY = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
const HOST_OFFLINE = 'cccccccccccccccccccccccccccccccc'
const HOST_REMOVED = 'dddddddddddddddddddddddddddddddd'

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

function makeHostStatus(overrides) {
  return {
    id: HOST_ONLINE,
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

function makeFakeHostClient(options) {
  let hostList = []
  return {
    options,
    setHosts(next) {
      hostList = next
    },
    start() {},
    list() {
      return hostList
    },
    statusOf(id) {
      return hostList.find((h) => h.id === id) ?? null
    },
    online(id) {
      return hostList.find((h) => h.id === id)?.connection.state === 'online'
    },
    async stop() {},
    emitChanged() {
      options.changed()
    },
    async openMainPort(hostId) {
      return options.openMainPort(hostId)
    },
    notifyPortClosed(hostId) {
      options.hostPortClosed?.(hostId)
    },
  }
}

function createMockHost() {
  const bridgeResults = new Map()
  const botResults = new Map()
  const bridgeEvents = []
  const botEvents = []
  const bridgeWaiters = new Map()
  const botWaiters = new Map()

  const assertClean = (label, value) => {
    const serialized = JSON.stringify(value)
    assert.equal(serialized.includes(CANARY_TOKEN), false, `Token leaked in ${label}`)
    assert.equal(serialized.includes(CANARY_PATH), false, `Raw path leaked in ${label}`)
  }

  const record = (map, waiters, callId, answer) => {
    const list = map.get(callId) ?? []
    list.push(answer)
    map.set(callId, list)
    const waiter = waiters.get(callId)
    if (waiter) {
      waiters.delete(callId)
      waiter(answer)
    }
  }

  return {
    bridgeResults,
    botResults,
    bridgeEvents,
    botEvents,
    waitBridge(callId) {
      const existing = bridgeResults.get(callId)?.[0]
      if (existing !== undefined) return Promise.resolve(existing)
      return new Promise((resolve) => {
        bridgeWaiters.set(callId, resolve)
      })
    },
    waitBot(callId) {
      const existing = botResults.get(callId)?.[0]
      if (existing !== undefined) return Promise.resolve(existing)
      return new Promise((resolve) => {
        botWaiters.set(callId, resolve)
      })
    },
    host: {
      hostBridgeResult(callId, answer) {
        assertClean(`hostBridgeResult(${callId})`, answer)
        record(bridgeResults, bridgeWaiters, callId, answer)
      },
      hostBridgeEvent(event) {
        assertClean('hostBridgeEvent', event)
        bridgeEvents.push(event)
      },
      botRemoteResult(callId, answer) {
        assertClean(`botRemoteResult(${callId})`, answer)
        record(botResults, botWaiters, callId, answer)
      },
      botRemoteEvent(event) {
        assertClean('botRemoteEvent', event)
        botEvents.push(event)
      },
    },
  }
}

function attachPortHandler(port, handler) {
  port.onMessage((raw) => {
    if (!raw || typeof raw !== 'object' || raw.type !== 'request') return
    void Promise.resolve(handler(raw.method, raw.params, raw.id)).then(
      (reply) => {
        if (reply === undefined) return
        if (reply && typeof reply === 'object' && '__error' in reply) {
          port.send({ type: 'error', id: raw.id, error: reply.__error })
        } else {
          port.send({ type: 'response', id: raw.id, result: reply })
        }
      },
      (err) => {
        port.send({
          type: 'error',
          id: raw.id,
          error: { code: 'internal', message: err instanceof Error ? err.message : String(err) },
        })
      },
    )
  })
}

export async function verifyLiveRemoteCalls({
  LiveRemoteCalls,
  answerUnboundRemoteCall,
  RemoteHub,
  SESSION_SCOPE_FEATURE,
  OwnRelayCapabilities,
  AccountService,
  HostingService,
  saveAccessKeys,
}) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-remote-calls-test-'))
  const cleanups = []

  try {
    // 1. Unbound fallback refuses bridge and bot remote calls explicitly and absorbs event flags.
    {
      const mock = createMockHost()
      assert.equal(
        answerUnboundRemoteCall(mock.host, {
          type: 'host:bridge-call',
          callId: 1,
          call: { kind: 'list_targets' },
        }),
        true,
      )
      assert.equal(
        answerUnboundRemoteCall(mock.host, {
          type: 'host:bot-remote-call',
          callId: 2,
          call: { kind: 'account_context' },
        }),
        true,
      )
      assert.equal(
        answerUnboundRemoteCall(mock.host, { type: 'host:bridge-events', needed: true }),
        true,
      )
      assert.equal(
        answerUnboundRemoteCall(mock.host, { type: 'host:bot-remote-events', needed: true }),
        true,
      )
      assert.equal(
        answerUnboundRemoteCall(mock.host, {
          type: 'host:bridge-call',
          callId: Number.NaN,
          call: { kind: 'list_targets' },
        }),
        true,
      )
      assert.equal(answerUnboundRemoteCall(mock.host, { type: 'host:projects', paths: [] }), false)
      assert.deepEqual(mock.bridgeResults.get(1), [
        { ok: false, code: 'offline', message: 'Remote host bridge is not available.' },
      ])
      assert.deepEqual(mock.botResults.get(2), [
        { ok: false, code: 'offline', message: 'Remote host bridge is not available.' },
      ])
      assert.equal(mock.bridgeResults.size, 1)
    }

    // 2. Unstarted RemoteHub: never auto-starts hub, refuses remote targets & desktop screen control,
    //    and serves upstream unauthenticated account_context without touching credentials.
    {
      const profile = path.join(root, 'lazy-hub')
      await mkdir(profile)
      let clientCreated = false
      const hub = new RemoteHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          clientCreated = true
          return makeFakeHostClient(opts)
        },
      })
      cleanups.push(() => hub.close())

      const calls = new LiveRemoteCalls(hub, { hostName: () => 'workstation-gpui' })
      cleanups.push(() => calls.close())
      const mock = createMockHost()

      // Unrelated message returns false and never starts hub.
      assert.equal(calls.handle(mock.host, { type: 'host:projects', paths: [] }), false)

      assert.equal(
        calls.handle(mock.host, {
          type: 'host:bridge-call',
          callId: 10,
          call: { kind: 'list_targets' },
        }),
        true,
      )
      assert.deepEqual(await mock.waitBridge(10), { ok: true, data: [] })

      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 11,
        call: { kind: 'list_targets' },
      })
      assert.deepEqual(await mock.waitBot(11), { ok: true, data: [] })

      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 12,
        call: { kind: 'list_sessions', hostId: HOST_ONLINE },
      })
      const offlineBridge = await mock.waitBridge(12)
      assert.equal(offlineBridge.ok, false)
      assert.equal(offlineBridge.code, 'offline')

      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 13,
        call: { kind: 'session_state', hostId: HOST_ONLINE, sessionId: 'sess-1' },
      })
      const offlineBot = await mock.waitBot(13)
      assert.equal(offlineBot.ok, false)
      assert.equal(offlineBot.code, 'offline')

      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 14,
        call: { kind: 'account_context' },
      })
      assert.deepEqual(await mock.waitBot(14), {
        ok: true,
        data: {
          hostId: 'workstation-gpui',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })

      // Local remote desktop screen automation must stay disabled without starting desktop control.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 15,
        call: {
          kind: 'remote_desktop_agent_call',
          deviceId: 'local',
          caller: { sessionId: 's1' },
          tool: 'computer_screen_shot',
          input: {},
        },
      })
      const rdCall = await mock.waitBridge(15)
      assert.equal(rdCall.ok, false)
      assert.equal(rdCall.code, 'failed')

      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 16,
        call: {
          kind: 'remote_desktop_agent_control',
          deviceId: 'local',
          sourceSessionId: 's1',
          action: 'release',
        },
      })
      assert.deepEqual(await mock.waitBridge(16), { ok: true, data: { hold: null } })

      // Malformed / unknown kinds and invalid hostIds are explicitly refused (never undefined).
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 17,
        call: { kind: 'not_a_real_kind', hostId: HOST_ONLINE },
      })
      assert.deepEqual(await mock.waitBridge(17), {
        ok: false,
        code: 'invalid',
        message: 'Unsupported remote host bridge call.',
      })

      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 18,
        call: { kind: 'not_a_real_bot_kind', hostId: HOST_ONLINE },
      })
      assert.deepEqual(await mock.waitBot(18), {
        ok: false,
        code: 'failed',
        message: 'Unsupported remote Bot call.',
      })

      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 19,
        call: { kind: 'list_sessions', hostId: '' },
      })
      assert.deepEqual(await mock.waitBridge(19), {
        ok: false,
        code: 'invalid',
        message: 'Invalid remote host identifier.',
      })

      assert.equal(clientCreated, false)
      assert.equal(existsSync(path.join(profile, 'remote')), false)
      await calls.close()
      await hub.close()
    }

    // 3. Explicit user hub.start(): online discovery, RPC routing, legacy fallback, scope guard,
    //    secret redaction, generation fencing, real event forwarding, and pre-hub close().
    {
      const profile = path.join(root, 'active-hub')
      await mkdir(profile)
      let fakeClient = null
      const hub = new RemoteHub(profile, {
        cipher: makeTestCipher(),
        createClient: (opts) => {
          fakeClient = makeFakeHostClient(opts)
          return fakeClient
        },
      })
      cleanups.push(() => hub.close())

      const calls = new LiveRemoteCalls(hub, { perHostTimeoutMs: 1_000 })
      cleanups.push(() => calls.close())
      const mock = createMockHost()
      // Attach via handle() (without explicit bind()) to match live-service.ts send() wiring.
      assert.equal(calls.handle(mock.host, { type: 'host:projects', paths: [] }), false)

      await hub.start()
      assert.ok(fakeClient)

      fakeClient.setHosts([
        makeHostStatus({
          id: HOST_ONLINE,
          name: 'Studio Mac',
          platform: 'darwin',
          connection: {
            state: 'online',
            address: { host: '10.0.0.2', port: 9000 },
            features: [SESSION_SCOPE_FEATURE],
          },
        }),
        makeHostStatus({
          id: HOST_LEGACY,
          name: 'Old Linux',
          platform: 'linux',
          connection: {
            state: 'online',
            address: { host: '10.0.0.3', port: 9000 },
            features: [],
          },
        }),
        makeHostStatus({
          id: HOST_OFFLINE,
          name: 'Offline Box',
          platform: 'linux',
          connection: { state: 'offline' },
        }),
        makeHostStatus({
          id: HOST_REMOVED,
          name: 'Removed Box',
          platform: 'linux',
          removed: true,
          connection: { state: 'offline' },
        }),
      ])

      const onlinePortGen1 = await fakeClient.openMainPort(HOST_ONLINE)
      const legacyPort = await fakeClient.openMainPort(HOST_LEGACY)
      assert.ok(onlinePortGen1)
      assert.ok(legacyPort)

      let legacyCreateCalled = false
      let releaseStep1 = null
      const gen1Calls = []
      attachPortHandler(onlinePortGen1, (method, params) => {
        gen1Calls.push([method, params])
        if (method === 'projects.list') {
          return [{ path: '/work/kettu', name: 'kettu', missing: false, archivedAt: null }]
        }
        if (method === 'agents.list') {
          return [
            {
              id: 'codex',
              name: 'Codex',
              harnessId: 'codex',
              harnessName: 'Codex',
              state: 'ready',
              registered: true,
            },
          ]
        }
        if (method === 'sessions.list') {
          return [{ id: 's-run', status: 'running', origin: 'user', archivedAt: null }]
        }
        if (method === 'sessions.toolInspect') {
          if (params.sessionId === 'gen-fence-session') {
            return new Promise((resolve) => {
              releaseStep1 = () =>
                resolve({
                  __error: {
                    code: 'unknown_method',
                    message: 'unknown method sessions.toolInspect',
                  },
                })
            })
          }
          return {
            __error: { code: 'unknown_method', message: 'unknown method sessions.toolInspect' },
          }
        }
        if (method === 'sessions.snapshot') {
          return {
            session: {
              id: params.sessionId,
              title: 'Legacy Inspect',
              agentId: 'codex',
              projectPath: '/work/kettu',
              parentId: null,
              origin: 'user',
              routine: null,
              bot: null,
              status: 'idle',
              createdAt: 1,
              updatedAt: 2,
              acpSessionId: null,
              config: [],
              queuePaused: false,
              queue: [],
            },
            entries: [{ kind: 'agent', markdown: 'Hello from remote' }],
          }
        }
        if (method === 'sessions.create') {
          return { id: 'remote-work-1', branch: 'bot/fix' }
        }
        if (method === 'sessions.requests') {
          return {
            __error: {
              code: 'internal',
              message: `Remote store failed token=${CANARY_TOKEN}`,
            },
          }
        }
        if (method === 'sessions.toolStop') {
          // Intentionally never resolves to test pre-hub close() settlement.
          return new Promise(() => {})
        }
        return null
      })

      attachPortHandler(legacyPort, (method) => {
        if (method === 'projects.list') return []
        if (method === 'agents.list') return []
        if (method === 'sessions.list') return []
        if (method === 'sessions.create') {
          legacyCreateCalled = true
          return { id: 'should-not-happen', branch: null }
        }
        return null
      })

      // Online transitions should be emitted to both bridge and bot event receivers.
      assert.deepEqual(
        mock.bridgeEvents.filter((e) => e.kind === 'host_online'),
        [
          { kind: 'host_online', hostId: HOST_ONLINE, hostName: 'Studio Mac' },
          { kind: 'host_online', hostId: HOST_LEGACY, hostName: 'Old Linux' },
        ],
      )
      assert.deepEqual(
        mock.botEvents.filter((e) => e.kind === 'host_online'),
        [
          { kind: 'host_online', hostId: HOST_ONLINE, hostName: 'Studio Mac' },
          { kind: 'host_online', hostId: HOST_LEGACY, hostName: 'Old Linux' },
        ],
      )

      // 3a. list_targets returns online + offline paired hosts and filters out removed hosts.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 100,
        call: { kind: 'list_targets' },
      })
      const targetsRes = await mock.waitBridge(100)
      assert.equal(targetsRes.ok, true)
      assert.deepEqual(
        targetsRes.data.map((t) => [t.hostId, t.online, t.load?.workingSessions ?? null]),
        [
          [HOST_ONLINE, true, 1],
          [HOST_LEGACY, true, 0],
          [HOST_OFFLINE, false, null],
        ],
      )

      // 3b. inspect_session legacy fallback works via handleHostBridgeCall.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 101,
        call: { kind: 'inspect_session', hostId: HOST_ONLINE, sessionId: 'sess-legacy' },
      })
      const inspectRes = await mock.waitBridge(101)
      assert.equal(inspectRes.ok, true)
      assert.equal(inspectRes.data.lastReply, 'Hello from remote')

      // 3c. Bot restricted-scope dispatch succeeds on capable host and fails closed on legacy host.
      const restrictedDispatch = {
        kind: 'dispatch_session',
        hostId: HOST_ONLINE,
        projectPath: '/work/kettu',
        agentId: 'codex',
        prompt: 'Check tests',
        title: 'Check',
        scope: { level: 'read', paths: ['/work/kettu'] },
        bot: { botId: 'bot-1', sourceKind: 'channel' },
      }
      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 102,
        call: restrictedDispatch,
      })
      assert.deepEqual(await mock.waitBot(102), {
        ok: true,
        data: { sessionId: 'remote-work-1', branch: 'bot/fix' },
      })

      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 103,
        call: { ...restrictedDispatch, hostId: HOST_LEGACY },
      })
      const legacyBlocked = await mock.waitBot(103)
      assert.equal(legacyBlocked.ok, false)
      assert.equal(legacyBlocked.code, 'failed')
      assert.match(legacyBlocked.message, /Upgrade Kettu/i)
      assert.equal(legacyCreateCalled, false)

      // 3d. Secret redaction in remote RPC errors.
      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 104,
        call: { kind: 'read_work_requests', hostId: HOST_ONLINE, sessionId: 'work-1' },
      })
      const redactedErr = await mock.waitBot(104)
      assert.equal(redactedErr.ok, false)
      assert.equal(redactedErr.code, 'failed')
      assert.equal(redactedErr.message.includes('<redacted>'), true)

      // 3e. Event gating: session.summary / session.removed only flow when needed=true;
      //     botDeliveryAt maps to deliveryAt; non-session events are ignored; host_renamed emits.
      const sampleSummary = {
        id: 'work-remote-1',
        status: 'awaiting_permission',
        permissionCount: 1,
        title: 'Deploy check',
        branch: 'bot/deploy',
        archivedAt: null,
        workPending: false,
        lastTurn: { endedAt: 1234, reason: 'end_turn', error: null },
        botDeliveryAt: 5678,
      }
      onlinePortGen1.send({
        type: 'event',
        event: { type: 'session.summary', summary: sampleSummary },
      })
      assert.equal(
        mock.botEvents.some((e) => e.kind === 'session_update'),
        false,
      )
      assert.equal(
        mock.bridgeEvents.some((e) => e.kind === 'session_update'),
        false,
      )

      calls.handle(mock.host, { type: 'host:bot-remote-events', needed: true })
      onlinePortGen1.send({
        type: 'event',
        event: { type: 'session.summary', summary: sampleSummary },
      })
      onlinePortGen1.send({ type: 'event', event: { type: 'browser.call', callId: 1 } })
      const botUpdates = mock.botEvents.filter((e) => e.kind === 'session_update')
      assert.equal(botUpdates.length, 1)
      assert.equal(botUpdates[0].deliveryAt, 5678)
      assert.equal(botUpdates[0].hostId, HOST_ONLINE)
      assert.equal(
        mock.bridgeEvents.some((e) => e.kind === 'session_update'),
        false,
      )

      calls.handle(mock.host, { type: 'host:bridge-events', needed: true })
      onlinePortGen1.send({
        type: 'event',
        event: { type: 'session.removed', sessionId: 'work-remote-1' },
      })
      assert.deepEqual(
        mock.bridgeEvents.filter((e) => e.kind === 'session_removed'),
        [{ kind: 'session_removed', hostId: HOST_ONLINE, sessionId: 'work-remote-1' }],
      )
      assert.deepEqual(
        mock.botEvents.filter((e) => e.kind === 'session_removed'),
        [{ kind: 'session_removed', hostId: HOST_ONLINE, sessionId: 'work-remote-1' }],
      )

      // Host rename emits host_renamed on botRemoteEvent.
      fakeClient.setHosts(
        fakeClient
          .list()
          .map((h) => (h.id === HOST_ONLINE ? { ...h, displayName: 'Studio Pro' } : h)),
      )
      fakeClient.emitChanged()
      assert.deepEqual(
        mock.botEvents.filter((e) => e.kind === 'host_renamed'),
        [{ kind: 'host_renamed', hostId: HOST_ONLINE, hostName: 'Studio Pro' }],
      )

      // 3f. Host generation fencing: an in-flight call pinned to gen 1 fails offline when
      //     gen 2 replaces it, never crossing into gen 2.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 105,
        call: { kind: 'inspect_session', hostId: HOST_ONLINE, sessionId: 'gen-fence-session' },
      })
      await new Promise((resolve) => setTimeout(resolve, 10))
      assert.ok(releaseStep1)

      let gen2Calls = 0
      const onlinePortGen2 = await fakeClient.openMainPort(HOST_ONLINE)
      assert.ok(onlinePortGen2)
      attachPortHandler(onlinePortGen2, (method) => {
        gen2Calls += 1
        if (method === 'sessions.list') return []
        if (method === 'sessions.toolStop') return new Promise(() => {})
        return null
      })
      releaseStep1()

      const fencedRes = await mock.waitBridge(105)
      assert.equal(fencedRes.ok, false)
      assert.equal(fencedRes.code, 'offline')
      assert.equal(gen2Calls, 0)
      assert.equal(
        mock.bridgeEvents.some((e) => e.kind === 'host_offline' && e.hostId === HOST_ONLINE),
        true,
      )

      // New call after gen 2 opens succeeds on gen 2.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 106,
        call: { kind: 'list_sessions', hostId: HOST_ONLINE },
      })
      assert.deepEqual(await mock.waitBridge(106), { ok: true, data: [] })
      assert.equal(gen2Calls, 1)

      // 3g. close() BEFORE hub.close() immediately settles in-flight calls once and unbinds events.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 107,
        call: { kind: 'stop_session', hostId: HOST_ONLINE, sessionId: 's-hang', cascade: true },
      })
      calls.handle(mock.host, {
        type: 'host:bot-remote-call',
        callId: 108,
        call: { kind: 'stop_session', hostId: HOST_ONLINE, sessionId: 's-hang' },
      })
      await new Promise((resolve) => setTimeout(resolve, 10))

      const botEventCountBeforeClose = mock.botEvents.length
      const bridgeEventCountBeforeClose = mock.bridgeEvents.length
      await calls.close()
      await calls.close()

      assert.deepEqual(mock.bridgeResults.get(107), [
        { ok: false, code: 'offline', message: 'Remote host bridge is closed.' },
      ])
      assert.deepEqual(mock.botResults.get(108), [
        { ok: false, code: 'offline', message: 'Remote host bridge is closed.' },
      ])

      // Closing hub afterwards must not duplicate replies or push post-close events.
      await hub.close()
      assert.equal(mock.bridgeResults.get(107).length, 1)
      assert.equal(mock.botResults.get(108).length, 1)
      assert.equal(mock.botEvents.length, botEventCountBeforeClose)
      assert.equal(mock.bridgeEvents.length, bridgeEventCountBeforeClose)

      // Post-close calls refuse immediately.
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 109,
        call: { kind: 'list_targets' },
      })
      assert.deepEqual(mock.bridgeResults.get(109), [
        { ok: false, code: 'offline', message: 'Remote host bridge is closed.' },
      ])
    }

    // 4. Raw unexpected exceptions from a port are sanitized and never leak internal paths/details.
    {
      const mock = createMockHost()
      const fakeHub = {
        list: () => [],
        client: () => ({
          list: () => [
            makeHostStatus({
              id: HOST_ONLINE,
              name: 'Broken Box',
              connection: { state: 'online', address: { host: '10.0.0.2', port: 9000 } },
            }),
          ],
        }),
        port: () => ({
          request: async () => {
            throw new Error(`EACCES open ${CANARY_PATH} with ${CANARY_TOKEN}`)
          },
        }),
        subscribe: () => () => {},
      }
      const calls = new LiveRemoteCalls(fakeHub)
      cleanups.push(() => calls.close())
      calls.handle(mock.host, {
        type: 'host:bridge-call',
        callId: 201,
        call: { kind: 'list_sessions', hostId: HOST_ONLINE },
      })
      assert.deepEqual(await mock.waitBridge(201), {
        ok: false,
        code: 'failed',
        message: 'Remote host request failed.',
        remoteCode: 'internal',
      })
      await calls.close()
    }

    // 5. Unbound fallback & optional LivePluginRemote composition preserve existing behavior.
    {
      const pluginReplies = []
      const hostWithPlugin = {
        ...createMockHost().host,
        pluginRemoteResult(callId, answer) {
          pluginReplies.push({ callId, answer })
        },
        deliverPluginRemoteMessage() {},
      }
      assert.equal(
        answerUnboundRemoteCall(hostWithPlugin, {
          type: 'host:plugin-remote-call',
          callId: 301,
          pluginId: 'p00000000000a',
          call: { kind: 'hosts.list' },
        }),
        true,
      )
      assert.equal(
        answerUnboundRemoteCall(hostWithPlugin, {
          type: 'host:plugin-state',
          syncBackends: [],
          permissions: {},
        }),
        true,
      )
      assert.equal(
        answerUnboundRemoteCall(hostWithPlugin, {
          type: 'host:plugin-tunnels-close',
          pluginId: 'p00000000000a',
        }),
        true,
      )
      assert.deepEqual(pluginReplies, [
        {
          callId: 301,
          answer: {
            ok: false,
            code: 'unavailable',
            message: 'Plugin remote bridge is not available.',
          },
        },
      ])

      const delegated = []
      let pluginBound = false
      let pluginClosed = false
      const fakeHub = {
        list: () => [],
        client: () => ({ list: () => [] }),
        subscribe: () => () => {},
      }
      const calls = new LiveRemoteCalls(fakeHub, {
        pluginRemote: {
          bind() {
            pluginBound = true
          },
          handle(_host, message) {
            if (
              message.type === 'host:plugin-state' ||
              message.type === 'host:plugin-tunnels-close' ||
              message.type === 'host:plugin-remote-call'
            ) {
              delegated.push(message.type)
              return true
            }
            return false
          },
          async close() {
            pluginClosed = true
          },
        },
      })
      calls.bind(hostWithPlugin)
      assert.equal(pluginBound, true)
      assert.equal(
        calls.handle(hostWithPlugin, {
          type: 'host:plugin-state',
          syncBackends: [],
          permissions: {},
        }),
        true,
      )
      assert.equal(
        calls.handle(hostWithPlugin, {
          type: 'host:plugin-tunnels-close',
          pluginId: 'p00000000000a',
        }),
        true,
      )
      assert.deepEqual(delegated, ['host:plugin-state', 'host:plugin-tunnels-close'])
      await calls.close()
      assert.equal(pluginClosed, true)
    }

    // 6. Bot `account_context` + `resolveBotWebhookRoute`: cloud off, signed out, signed in,
    //    self-hosted relays (single, multi, legacy, timeout, upgrade required), strict credential
    //    isolation, real AccountService + HostingService.syncRelaySecrets integration, and close/unbind fencing.
    {
      const OAUTH_FIXTURE = 'oauth-token-fixture-value-112233'
      const OWN_KEY_A = 'krk_own_relay_a_secret_key_1234567890'
      const OWN_KEY_B = 'krk_own_relay_b_secret_key_0987654321'
      const OWN_PIN_A = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
      const OWN_URL_A = 'https://relay-a.example.test'
      const OWN_URL_B = 'https://relay-b.example.test'
      const CONNECTORS_URL = 'https://connectors.kettu.sh'

      const fakeHub = {
        list: () => [],
        client: () => ({ list: () => [] }),
        subscribe: () => () => {},
      }
      const makeSettingsSnapshot = (overrides = {}) => ({
        cloud: { enabled: false, ...(overrides.cloud ?? {}) },
        remote: {
          name: null,
          relay: true,
          officialRelay: true,
          communityRelay: true,
          ownRelayEnabled: false,
          ownRelay: null,
          ownRelays: [],
          relayOrder: ['official', 'community'],
          webhookRelayId: null,
          ...(overrides.remote ?? {}),
        },
      })

      // 6a. Matrix over cloud / sign-in / own-relay / multi-relay / webhookRelayId / timeout / isolation.
      let currentSettings = makeSettingsSnapshot()
      let currentAccountState = { signedIn: false, accessToken: null }
      let currentOwnKeys = {}
      let accountResolverCalls = 0
      let ownKeyReaderCalls = 0
      const probeCalls = []
      let probeResponses = new Map()
      const caps = new OwnRelayCapabilities(async (url, pin) => {
        probeCalls.push({ url, pin: pin ?? null })
        const entry = probeResponses.get(url)
        if (typeof entry === 'function') return entry(url, pin)
        return entry ?? null
      })

      const calls = new LiveRemoteCalls(fakeHub, {
        hostName: () => 'host-fallback',
        settings: { snapshot: () => currentSettings },
        ownRelayCapabilities: caps,
        ownRelayProbeWaitMs: 60,
        officialConnectorsUrl: () => CONNECTORS_URL,
      })
      cleanups.push(() => calls.close())
      const mock = createMockHost()

      const askContext = async (callId) => {
        calls.handle(mock.host, {
          type: 'host:bot-remote-call',
          callId,
          call: { kind: 'account_context' },
        })
        return mock.waitBot(callId)
      }

      // Before bindAccountContext: returns hostId (preferring remote.name) with zero credentials.
      currentSettings = makeSettingsSnapshot({ remote: { name: 'Studio Mac' } })
      assert.deepEqual(await askContext(400), {
        ok: true,
        data: {
          hostId: 'Studio Mac',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })

      const unbind = calls.bindAccountContext({
        account: () => {
          accountResolverCalls += 1
          return {
            cloudEnabled: () => currentSettings.cloud.enabled === true,
            isClosed: () => false,
            botAccountToken: async () => currentAccountState,
          }
        },
        ownRelayKeys: async (assertAlive) => {
          ownKeyReaderCalls += 1
          assertAlive()
          return currentOwnKeys
        },
      })

      // Cloud OFF + no own relay: zero account calls, zero hosting key reads, zero probes.
      currentSettings = makeSettingsSnapshot({ cloud: { enabled: false } })
      currentAccountState = { signedIn: true, accessToken: CANARY_TOKEN }
      assert.deepEqual(await askContext(401), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })
      assert.equal(accountResolverCalls, 0)
      assert.equal(ownKeyReaderCalls, 0)
      assert.equal(probeCalls.length, 0)

      // Cloud OFF + own relay WITH webhooks: Local Mode routes strictly with own-relay key, zero account calls.
      currentSettings = makeSettingsSnapshot({
        cloud: { enabled: false },
        remote: {
          relay: false,
          ownRelayEnabled: true,
          ownRelay: { url: OWN_URL_A, pin: OWN_PIN_A },
          ownRelays: [{ id: 'r1', name: 'Office', url: OWN_URL_A, pin: OWN_PIN_A, enabled: true }],
          relayOrder: ['own:r1'],
        },
      })
      currentOwnKeys = { r1: OWN_KEY_A }
      probeResponses = new Map([
        [
          `${OWN_URL_A}/v1`,
          { relay: 'kettu', protocol: 1, version: '0.2.0', features: ['access-key', 'webhooks'] },
        ],
      ])
      assert.deepEqual(await askContext(402), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: {
            kind: 'own-relay',
            url: OWN_URL_A,
            token: OWN_KEY_A,
            pin: OWN_PIN_A,
          },
          webhookUnavailable: null,
        },
      })
      assert.equal(accountResolverCalls, 0)
      assert.equal(ownKeyReaderCalls, 1)
      assert.equal(probeCalls.length, 1)

      // Cloud OFF + own relay WITHOUT webhooks: reports own_relay_upgrade_required.
      caps.clear()
      probeResponses = new Map([
        [
          `${OWN_URL_A}/v1`,
          { relay: 'kettu', protocol: 1, version: '0.1.0', features: ['access-key'] },
        ],
      ])
      assert.deepEqual(await askContext(403), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: 'own_relay_upgrade_required',
        },
      })

      // Cloud OFF + unreachable own relay probe times out within bounded probeWaitMs without hanging.
      caps.clear()
      const slowProbe = Promise.withResolvers()
      probeResponses = new Map([[`${OWN_URL_A}/v1`, () => slowProbe.promise]])
      const keepAlive = globalThis.setTimeout(() => {}, 1_000)
      let timedOutCtx
      try {
        timedOutCtx = await askContext(404)
      } finally {
        globalThis.clearTimeout(keepAlive)
        slowProbe.resolve(null)
      }
      assert.deepEqual(timedOutCtx, {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })

      // Cloud OFF + own relay enabled but no access key stored: skips capability probe completely.
      caps.clear()
      probeCalls.length = 0
      currentOwnKeys = {}
      assert.deepEqual(await askContext(405), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })
      assert.equal(probeCalls.length, 0)

      // Cloud ON + signed OUT + no own relay -> unauthenticated.
      currentSettings = makeSettingsSnapshot({ cloud: { enabled: true } })
      currentAccountState = { signedIn: false, accessToken: null }
      const ownKeysBeforeSignedOut = ownKeyReaderCalls
      assert.deepEqual(await askContext(406), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })
      assert.equal(ownKeyReaderCalls, ownKeysBeforeSignedOut)

      // Cloud ON + signed IN + no own relay -> official connectors with OAuth token, zero hosting reads.
      currentAccountState = { signedIn: true, accessToken: OAUTH_FIXTURE }
      const summaries = []
      const readsBeforeSummary = accountResolverCalls
      await calls.refreshWebhookRoute(true, (info) => summaries.push(info))
      assert.deepEqual(summaries, [
        { mode: 'official', baseUrl: CONNECTORS_URL + '/hooks/', unavailable: null },
      ])
      assert.equal(accountResolverCalls, readsBeforeSummary)
      assert.deepEqual(await askContext(407), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: OAUTH_FIXTURE,
          webhookRoute: {
            kind: 'official',
            url: CONNECTORS_URL,
            token: OAUTH_FIXTURE,
            pin: null,
          },
          webhookUnavailable: null,
        },
      })
      assert.equal(ownKeyReaderCalls, ownKeysBeforeSignedOut)

      // Cloud ON + signed IN + own relay WITH webhooks -> strict credential isolation:
      // webhookRoute.token is ONLY own-relay key, accessToken is ONLY OAuth token.
      caps.clear()
      currentSettings = makeSettingsSnapshot({
        cloud: { enabled: true },
        remote: {
          relay: true,
          ownRelayEnabled: true,
          ownRelay: { url: OWN_URL_A, pin: OWN_PIN_A },
          ownRelays: [{ id: 'r1', name: 'Office', url: OWN_URL_A, pin: OWN_PIN_A, enabled: true }],
          relayOrder: ['own:r1', 'official'],
        },
      })
      currentOwnKeys = { r1: OWN_KEY_A }
      probeResponses = new Map([
        [
          `${OWN_URL_A}/v1`,
          { relay: 'kettu', protocol: 1, version: '0.2.0', features: ['access-key', 'webhooks'] },
        ],
      ])
      const isolatedCtx = await askContext(408)
      assert.deepEqual(isolatedCtx, {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: OAUTH_FIXTURE,
          webhookRoute: {
            kind: 'own-relay',
            url: OWN_URL_A,
            token: OWN_KEY_A,
            pin: OWN_PIN_A,
          },
          webhookUnavailable: null,
        },
      })
      assert.notEqual(isolatedCtx.data.webhookRoute.token, isolatedCtx.data.accessToken)

      // Cloud ON + signed IN + own relay WITHOUT webhooks:
      // falls back to official when remote.relay is true, reports upgrade_required when false.
      caps.clear()
      probeResponses = new Map([
        [
          `${OWN_URL_A}/v1`,
          { relay: 'kettu', protocol: 1, version: '0.1.0', features: ['access-key'] },
        ],
      ])
      assert.deepEqual(await askContext(409), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: OAUTH_FIXTURE,
          webhookRoute: {
            kind: 'official',
            url: CONNECTORS_URL,
            token: OAUTH_FIXTURE,
            pin: null,
          },
          webhookUnavailable: null,
        },
      })

      currentSettings = makeSettingsSnapshot({
        cloud: { enabled: true },
        remote: {
          relay: false,
          officialRelay: false,
          communityRelay: false,
          ownRelayEnabled: true,
          ownRelay: { url: OWN_URL_A, pin: OWN_PIN_A },
          ownRelays: [{ id: 'r1', name: 'Office', url: OWN_URL_A, pin: OWN_PIN_A, enabled: true }],
          relayOrder: ['own:r1'],
        },
      })
      assert.deepEqual(await askContext(410), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: OAUTH_FIXTURE,
          webhookRoute: null,
          webhookUnavailable: 'own_relay_upgrade_required',
        },
      })

      // Multi own-relay priority + explicit webhookRelayId selection.
      caps.clear()
      currentSettings = makeSettingsSnapshot({
        cloud: { enabled: false },
        remote: {
          relay: false,
          ownRelayEnabled: true,
          ownRelay: { url: OWN_URL_A, pin: OWN_PIN_A },
          ownRelays: [
            { id: 'r1', name: 'Old', url: OWN_URL_A, pin: OWN_PIN_A, enabled: true },
            { id: 'r2', name: 'New', url: OWN_URL_B, pin: null, enabled: true },
          ],
          relayOrder: ['own:r1', 'own:r2'],
          webhookRelayId: null,
        },
      })
      currentOwnKeys = { r1: OWN_KEY_A, r2: OWN_KEY_B }
      probeResponses = new Map([
        [
          `${OWN_URL_A}/v1`,
          { relay: 'kettu', protocol: 1, version: '0.1.0', features: ['access-key'] },
        ],
        [
          `${OWN_URL_B}/v1`,
          { relay: 'kettu', protocol: 1, version: '0.2.0', features: ['access-key', 'webhooks'] },
        ],
      ])
      assert.deepEqual(await askContext(411), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: {
            kind: 'own-relay',
            url: OWN_URL_B,
            token: OWN_KEY_B,
            pin: null,
          },
          webhookUnavailable: null,
        },
      })

      // Explicit webhookRelayId pinned to r1 scopes strictly to r1 (upgrade required).
      currentSettings.remote.webhookRelayId = 'r1'
      assert.deepEqual(await askContext(412), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: 'own_relay_upgrade_required',
        },
      })

      // Legacy single ownRelay (ownRelays: []) resolves via 'default' key.
      caps.clear()
      currentSettings = makeSettingsSnapshot({
        cloud: { enabled: false },
        remote: {
          relay: false,
          ownRelayEnabled: true,
          ownRelay: { url: OWN_URL_B, pin: null },
          ownRelays: [],
          relayOrder: [],
          webhookRelayId: null,
        },
      })
      currentOwnKeys = { default: OWN_KEY_B }
      assert.deepEqual(await askContext(413), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: {
            kind: 'own-relay',
            url: OWN_URL_B,
            token: OWN_KEY_B,
            pin: null,
          },
          webhookUnavailable: null,
        },
      })

      // Unbinding clears account context safely and idempotently.
      unbind()
      unbind()
      currentSettings = makeSettingsSnapshot({ cloud: { enabled: true } })
      currentAccountState = { signedIn: true, accessToken: CANARY_TOKEN }
      assert.deepEqual(await askContext(414), {
        ok: true,
        data: {
          hostId: 'host-fallback',
          accessToken: null,
          webhookRoute: null,
          webhookUnavailable: null,
        },
      })

      // 6b. Real AccountService + real HostingService.syncRelaySecrets end-to-end integration
      //     (isolated temp profile, encrypted keys, mock HTTP, zero real network).
      if (AccountService && HostingService && saveAccessKeys) {
        const realProfile = path.join(root, 'real-bot-context')
        await mkdir(path.join(realProfile, 'remote'), { recursive: true })
        await writeFile(
          path.join(realProfile, 'remote', 'account.json'),
          JSON.stringify({
            version: 1,
            profile: { id: 'acct-bot-1', email: 'bot@example.test', name: 'Bot', avatarUrl: null },
            subscription: 'active',
            token: 'refresh-fixture-token',
            encrypted: false,
            plainText: true,
          }),
          'utf8',
        )
        const testCipher = makeTestCipher()
        await saveAccessKeys(realProfile, testCipher, { r1: OWN_KEY_A }, { encryptedOnly: true })

        let realCloud = true
        let realSettings = makeSettingsSnapshot({
          cloud: { enabled: true },
          remote: {
            name: 'Desktop Host',
            relay: true,
            ownRelayEnabled: true,
            ownRelay: { url: OWN_URL_A, pin: OWN_PIN_A },
            ownRelays: [
              { id: 'r1', name: 'Office', url: OWN_URL_A, pin: OWN_PIN_A, enabled: true },
            ],
            relayOrder: ['own:r1', 'official'],
          },
        })
        let oauthGate
        class RealBotAccount extends AccountService {
          async request(url) {
            const parsed = new globalThis.URL(url)
            if (parsed.pathname === '/api/oauth/token') {
              if (oauthGate) {
                const g = oauthGate
                oauthGate = undefined
                g.entered.resolve()
                await g.resume.promise
              }
              return globalThis.Response.json({
                access_token: OAUTH_FIXTURE,
                refresh_token: 'refresh-fixture-token',
                expires_in: 3600,
              })
            }
            throw new Error(`Unexpected account request: ${parsed.pathname}`)
          }
        }
        const realAccount = new RealBotAccount({
          profile: realProfile,
          locale: () => 'en',
          cloud: () => realCloud,
          emit: () => {},
          port: { request: async () => [] },
        })
        cleanups.push(() => realAccount.close())

        const realHosting = new HostingService(
          {
            profile: realProfile,
            locale: () => 'en',
            cloud: () => realCloud,
            emit: () => {},
            port: { request: async () => [] },
          },
          { connect: () => {} },
          {
            cipher: testCipher,
            settings: {
              snapshot: () => realSettings,
              mutate: async (fn) => {
                realSettings = fn(realSettings)
                return realSettings
              },
              onCloudChange: () => () => {},
            },
          },
        )
        cleanups.push(() => realHosting.close())

        const realCaps = new OwnRelayCapabilities(async (url) => {
          if (url === `${OWN_URL_A}/v1`) {
            return {
              relay: 'kettu',
              protocol: 1,
              version: '0.2.0',
              features: ['access-key', 'webhooks'],
            }
          }
          return null
        })
        const realCalls = new LiveRemoteCalls(fakeHub, {
          settings: { snapshot: () => realSettings },
          ownRelayCapabilities: realCaps,
          officialConnectorsUrl: () => CONNECTORS_URL,
        })
        cleanups.push(() => realCalls.close())
        const realUnbind = realCalls.bindAccountContext({
          account: () => realAccount,
          ownRelayKeys: (assertAlive) => realHosting.syncRelaySecrets(assertAlive),
        })

        // Both real AccountService OAuth token & real HostingService encrypted own-relay key resolve cleanly.
        realCalls.handle(mock.host, {
          type: 'host:bot-remote-call',
          callId: 420,
          call: { kind: 'account_context' },
        })
        assert.deepEqual(await mock.waitBot(420), {
          ok: true,
          data: {
            hostId: 'Desktop Host',
            accessToken: OAUTH_FIXTURE,
            webhookRoute: {
              kind: 'own-relay',
              url: OWN_URL_A,
              token: OWN_KEY_A,
              pin: OWN_PIN_A,
            },
            webhookUnavailable: null,
          },
        })

        // Disabling cloud mid-flight discards official OAuth token while still serving own-relay key.
        await realAccount.close()
        const realAccount2 = new RealBotAccount({
          profile: realProfile,
          locale: () => 'en',
          cloud: () => realCloud,
          emit: () => {},
          port: { request: async () => [] },
        })
        cleanups.push(() => realAccount2.close())
        realUnbind()
        const realUnbind2 = realCalls.bindAccountContext({
          account: () => realAccount2,
          ownRelayKeys: (assertAlive) => realHosting.syncRelaySecrets(assertAlive),
        })
        const inflightOAuthGate = {
          entered: Promise.withResolvers(),
          resume: Promise.withResolvers(),
        }
        oauthGate = inflightOAuthGate
        realCalls.handle(mock.host, {
          type: 'host:bot-remote-call',
          callId: 421,
          call: { kind: 'account_context' },
        })
        await inflightOAuthGate.entered.promise
        realCloud = false
        realSettings = { ...realSettings, cloud: { enabled: false } }
        inflightOAuthGate.resume.resolve()
        assert.deepEqual(await mock.waitBot(421), {
          ok: true,
          data: {
            hostId: 'Desktop Host',
            accessToken: null,
            webhookRoute: {
              kind: 'own-relay',
              url: OWN_URL_A,
              token: OWN_KEY_A,
              pin: OWN_PIN_A,
            },
            webhookUnavailable: null,
          },
        })

        // Seeding own-relay capabilities immediately updates webhook routing without waiting for TTL,
        // and invalidating clears the cache so the next call re-probes live capabilities.
        realCalls.seedOwnRelayCapabilities(OWN_URL_A, OWN_PIN_A, ['access-key'])
        realCalls.handle(mock.host, {
          type: 'host:bot-remote-call',
          callId: 422,
          call: { kind: 'account_context' },
        })
        assert.deepEqual(await mock.waitBot(422), {
          ok: true,
          data: {
            hostId: 'Desktop Host',
            accessToken: null,
            webhookRoute: null,
            webhookUnavailable: 'own_relay_upgrade_required',
          },
        })
        realCalls.invalidateOwnRelayCapabilities()
        realCalls.handle(mock.host, {
          type: 'host:bot-remote-call',
          callId: 423,
          call: { kind: 'account_context' },
        })
        assert.deepEqual(await mock.waitBot(423), {
          ok: true,
          data: {
            hostId: 'Desktop Host',
            accessToken: null,
            webhookRoute: {
              kind: 'own-relay',
              url: OWN_URL_A,
              token: OWN_KEY_A,
              pin: OWN_PIN_A,
            },
            webhookUnavailable: null,
          },
        })

        // Unbinding during close() clears bindings cleanly.
        realUnbind2()
        await realCalls.close()
      }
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
  const entryDir = await mkdtemp(path.join(tmpdir(), 'kettu-remote-calls-entry-'))
  try {
    const entry = path.join(entryDir, 'entry.ts')
    await writeFile(
      entry,
      [
        `export { LiveRemoteCalls, answerUnboundRemoteCall } from ${JSON.stringify(path.join(import.meta.dirname, 'live-remote-calls.ts'))}`,
        `export { RemoteHub } from ${JSON.stringify(path.join(import.meta.dirname, 'live-remote-hub.ts'))}`,
        `export { AccountService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-account.ts'))}`,
        `export { HostingService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-hosting.ts'))}`,
        `export { saveAccessKeys } from ${JSON.stringify(path.join(import.meta.dirname, '../../../src/host-services/remote-identity.ts'))}`,
        `export { OwnRelayCapabilities } from ${JSON.stringify(path.join(import.meta.dirname, '../../../src/host-services/webhook-route.ts'))}`,
        `export { SESSION_SCOPE_FEATURE } from '@shared/remote/protocol'`,
      ].join('\n') + '\n',
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveRemoteCalls(module)
    console.log('Live remote calls checks passed.')
  } finally {
    await rm(entryDir, { recursive: true, force: true })
  }
}
