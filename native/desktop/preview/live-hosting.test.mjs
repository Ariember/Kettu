// Standalone end-to-end verification of `HostingService` over real `RemoteServer`,
// `PairingCodes`, `DeviceStore`, `ActivityLog`, `loadIdentity`, `HostClient`, and a
// production `worker_threads` `MessageChannel` bridge using only a mock listener and
// `memoryTransports` (zero real sockets, zero real network ports, zero real credentials).
// Run with `node native/desktop/preview/live-hosting.test.mjs`.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setTimeout } from 'node:timers'

const UNKNOWN_DEVICE_ID = 'ffffffffffffffffffffffffffffffff'
const FAKE_PROJECTS = [
  {
    path: '/workspace/local-demo',
    name: 'local-demo',
    missing: false,
    pinnedAt: null,
    archivedAt: null,
  },
]

function makeTestCipher({ available = true, plainText = false, failDecrypt = false } = {}) {
  return {
    available: async () => available,
    plainText: () => plainText,
    encrypt: async (value) => Buffer.from(`enc:${value}`, 'utf8'),
    decrypt: async (encrypted) => {
      if (failDecrypt) throw new Error('DPAPI_SECRET_FAILURE_RAW_DETAIL')
      const text = encrypted.toString('utf8')
      if (!text.startsWith('enc:')) throw new Error('corrupt ciphertext')
      return { result: text.slice(4), shouldReEncrypt: false }
    },
  }
}

function assertNoSecrets(value, extraSecrets = []) {
  const serialized = JSON.stringify(value)
  for (const marker of [
    'kettu.sh/pair#',
    'privateKey',
    'publicKey',
    '-----BEGIN',
    'DPAPI_SECRET_FAILURE_RAW_DETAIL',
    ...extraSecrets,
  ]) {
    if (!marker) continue
    assert.ok(!serialized.includes(marker), `Payload/log leaked forbidden marker: ${marker}`)
  }
  return value
}

async function waitFor(
  predicate,
  { timeoutMs = 4_000, intervalMs = 10, label = 'condition' } = {},
) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const result = predicate()
    if (result) return result
    if (Date.now() >= deadline) {
      throw new Error(`Timed out waiting for ${label}`)
    }
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, intervalMs)
      timer.unref?.()
    })
  }
}

function createMockListenerFactory(controller) {
  return (options) => {
    let status = { state: 'off' }
    let stopped = false
    const setStatus = (next) => {
      status = next
      options.server.setAddresses(next.state === 'listening' ? next.addresses : [])
      options.changed()
    }
    const listener = {
      get status() {
        return status
      },
      async apply(settings) {
        controller.applies.push(settings)
        if (stopped) return
        if (!settings || settings.enabled !== true || settings.port === null) {
          setStatus({ state: 'off' })
          return
        }
        const outcome = controller.onBind
          ? controller.onBind(settings.port, options)
          : {
              state: 'listening',
              port: settings.port,
              addresses: [{ host: '192.168.1.42', port: settings.port }],
            }
        if (outcome.state === 'failed') {
          options.log(
            'warn',
            `Direct connections cannot listen on port ${settings.port}: EADDRINUSE`,
          )
        }
        setStatus(outcome)
      },
      stop() {
        stopped = true
        controller.stops++
        status = { state: 'off' }
        options.server.setAddresses([])
      },
    }
    controller.current = { options, listener, setStatus }
    return listener
  }
}

function createFakeAgentHost() {
  const connections = []
  const receivedRpcs = []
  return {
    connections,
    receivedRpcs,
    host: {
      connect(channel, device) {
        const record = { device, closed: false, channel }
        connections.push(record)
        channel.onClose(() => {
          record.closed = true
        })
        channel.onMessage((data) => {
          if (!data || typeof data !== 'object' || data.type !== 'request') return
          const { id, method, params } = data
          if (typeof id !== 'number' || typeof method !== 'string') return
          receivedRpcs.push({ device, method, params })
          if (method === 'projects.list') {
            channel.send({ type: 'response', id, result: FAKE_PROJECTS })
            return
          }
          channel.send({
            type: 'error',
            id,
            error: { code: 'unknown_method', message: 'unsupported test method' },
          })
        })
        return `port-${connections.length}`
      },
    },
  }
}

function createCtx(profile, emitted) {
  return {
    profile,
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      emitted.push({ id, data })
    },
  }
}

export async function verifyLiveHosting(deps) {
  const {
    HostingService,
    HostClient,
    HostStore,
    memoryTransports,
    generateKeyPair,
    parsePairingLink,
    DIRECT_PAIRING_VERSION,
  } = deps

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-hosting-test-'))
  const cleanups = []
  let token = 0

  try {
    // 1. Lazy status: factory off, zero files/keys created, strict schema & confirmation checks.
    {
      const profile = path.join(root, 'lazy-profile')
      await mkdir(profile)
      const emitted = []
      const logs = []
      const ctrl = { applies: [], stops: 0, current: null }
      const fakeHost = createFakeAgentHost()
      const service = new HostingService(createCtx(profile, emitted), fakeHost.host, {
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory(ctrl),
        writeLog: (level, source, code) => logs.push({ level, source, code }),
        pickPort: () => 51234,
      })
      cleanups.push(() => service.close())

      const snap = assertNoSecrets(await service.handle(0, ++token, { action: 'status' }))
      assert.equal(snap.revision, 1)
      assert.equal(snap.state, 'off')
      assert.equal(snap.port, undefined)
      assert.equal(snap.reason, undefined)
      assert.equal(snap.plainTextKey, false)
      assert.deepEqual(snap.addresses, [])
      assert.deepEqual(snap.devices, [])
      assert.equal(snap.pairing, null)
      assert.equal(
        existsSync(path.join(profile, 'remote')),
        false,
        'status must not create remote/',
      )
      assert.equal(ctrl.applies.length, 0, 'status must not bind listener')

      await assert.rejects(() => service.handle(1, ++token, { action: 'status' }), {
        name: 'PreviewError',
        code: 'invalid_session_id',
      })
      await assert.rejects(() => service.handle(0, ++token, { action: 'start' }), {
        name: 'PreviewError',
        code: 'invalid_request',
      })
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'start', confirmed: false }),
        {
          name: 'PreviewError',
          code: 'invalid_request',
        },
      )
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'start', confirmed: true, port: 80 }),
        { name: 'PreviewError', code: 'invalid_request' },
      )
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'start', confirmed: true, extra: 1 }),
        { name: 'PreviewError', code: 'unexpected_field' },
      )
      await assert.rejects(() => service.handle(0, ++token, { action: 'invite' }), {
        name: 'PreviewError',
        code: 'session_not_started',
      })
      await assert.rejects(() => service.handle(0, ++token, { action: 'copy', codeId: 1 }), {
        name: 'PreviewError',
        code: 'session_not_started',
      })
      assert.equal(existsSync(path.join(profile, 'remote')), false)
      assert.equal(logs.length, 0)
      await service.close()
    }

    // 2. Profile safety (symlink/relative), identity anti-rewrite on decrypt failure, newer devices.json guard.
    {
      const outside = path.join(root, 'outside-dir')
      const symProfile = path.join(root, 'symlink-profile')
      await mkdir(outside)
      await mkdir(symProfile)
      await symlink(
        outside,
        path.join(symProfile, 'remote'),
        process.platform === 'win32' ? 'junction' : 'dir',
      )
      const symService = new HostingService(createCtx(symProfile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory({ applies: [], stops: 0, current: null }),
        writeLog: () => {},
      })
      await assert.rejects(
        () => symService.handle(0, ++token, { action: 'start', confirmed: true, port: 52001 }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      await symService.close()

      // Encrypted identity decrypt failure must NEVER rewrite identity.json and must log safe code only.
      const idProfile = path.join(root, 'identity-profile')
      await mkdir(idProfile)
      const ctrlOk = { applies: [], stops: 0, current: null }
      const s1 = new HostingService(createCtx(idProfile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher({ available: true, plainText: false }),
        createListener: createMockListenerFactory(ctrlOk),
        writeLog: () => {},
      })
      const started = await s1.handle(0, ++token, { action: 'start', confirmed: true, port: 52002 })
      assert.equal(started.state, 'listening')
      assert.equal(started.plainTextKey, false)
      await s1.close()

      const idPath = path.join(idProfile, 'remote', 'identity.json')
      const beforeId = await readFile(idPath, 'utf8')
      const failLogs = []
      const sFail = new HostingService(createCtx(idProfile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher({ available: true, plainText: false, failDecrypt: true }),
        createListener: createMockListenerFactory({ applies: [], stops: 0, current: null }),
        writeLog: (level, source, code) => failLogs.push({ level, source, code }),
      })
      await assert.rejects(
        () => sFail.handle(0, ++token, { action: 'start', confirmed: true, port: 52002 }),
        { name: 'PreviewError', code: 'host_start_failed' },
      )
      assert.equal(await readFile(idPath, 'utf8'), beforeId, 'failed decrypt must not rewrite key')
      assert.deepEqual(failLogs, [
        { level: 'error', source: 'hosting', code: 'hosting_identity_failed' },
      ])
      assertNoSecrets(failLogs)
      const afterFailStatus = await sFail.handle(0, ++token, { action: 'status' })
      assert.equal(afterFailStatus.state, 'off')
      await sFail.close()

      // Newer schema devices.json (version 2) must refuse start instead of pretending persistence works.
      const newerProfile = path.join(root, 'newer-devices-profile')
      await mkdir(path.join(newerProfile, 'remote'), { recursive: true })
      const newerRaw = JSON.stringify({ version: 2, devices: [], removed: [] })
      await writeFile(path.join(newerProfile, 'remote', 'devices.json'), newerRaw, 'utf8')
      const newerLogs = []
      const sNewer = new HostingService(createCtx(newerProfile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory({ applies: [], stops: 0, current: null }),
        writeLog: (level, source, code) => newerLogs.push({ level, source, code }),
      })
      const newerStatus = await sNewer.handle(0, ++token, { action: 'status' })
      assert.equal(newerStatus.state, 'off')
      assert.deepEqual(newerStatus.devices, [])
      await assert.rejects(
        () => sNewer.handle(0, ++token, { action: 'start', confirmed: true, port: 52003 }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      assert.ok(
        newerLogs.some((entry) => entry.code === 'hosting_storage_newer_version'),
        'must log fixed newer-version code',
      )
      assert.equal(
        await readFile(path.join(newerProfile, 'remote', 'devices.json'), 'utf8'),
        newerRaw,
        'newer devices.json must remain untouched',
      )
      await sNewer.close()
    }

    // 3. Bind failure -> retry -> default port from settings.json -> no-address refusal -> plaintext flag.
    {
      const profile = path.join(root, 'bind-retry-profile')
      await mkdir(profile)
      await writeFile(
        path.join(profile, 'settings.json'),
        JSON.stringify({ remote: { direct: { port: 54321 } } }),
        'utf8',
      )
      const bindLogs = []
      let mode = 'fail'
      const ctrl = {
        applies: [],
        stops: 0,
        current: null,
        onBind: (port) => {
          if (mode === 'fail') return { state: 'failed', port, reason: 'port_in_use' }
          if (mode === 'no-addr') return { state: 'listening', port, addresses: [] }
          return { state: 'listening', port, addresses: [{ host: '10.0.0.8', port }] }
        },
      }
      const service = new HostingService(createCtx(profile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher({ available: false, plainText: true }),
        createListener: createMockListenerFactory(ctrl),
        writeLog: (level, source, code) => bindLogs.push({ level, source, code }),
      })
      cleanups.push(() => service.close())

      const failed = await service.handle(0, ++token, { action: 'start', confirmed: true })
      assert.equal(failed.state, 'failed')
      assert.equal(failed.port, 54321, 'default port should honor configured remote.direct.port')
      assert.equal(failed.reason, 'port_in_use')
      assert.equal(failed.plainTextKey, true)
      assert.deepEqual(failed.addresses, [])
      assert.ok(bindLogs.some((entry) => entry.code === 'hosting_listener_bind_failed'))
      await assert.rejects(() => service.handle(0, ++token, { action: 'invite' }), {
        name: 'PreviewError',
        code: 'host_start_failed',
      })

      mode = 'no-addr'
      const noAddr = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        port: 54322,
      })
      assert.equal(noAddr.state, 'listening')
      assert.equal(noAddr.port, 54322)
      assert.deepEqual(noAddr.addresses, [])
      await assert.rejects(() => service.handle(0, ++token, { action: 'invite' }), {
        name: 'PreviewError',
        code: 'agent_unavailable',
      })

      mode = 'ok'
      const listening = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        port: 54323,
      })
      assert.equal(listening.state, 'listening')
      assert.deepEqual(listening.addresses, ['10.0.0.8:54323'])
      await service.close()
    }

    // 4. Full E2E direct invite -> copy secret isolation -> reject -> accept -> real MessageChannel RPC
    //    -> capability isolation (no terminal/admin/browser) -> stop/close invalidates pendingLink -> revoke.
    {
      const hostProfile = path.join(root, 'host-e2e')
      const clientProfile = path.join(root, 'client-e2e')
      await mkdir(hostProfile)
      await mkdir(clientProfile)

      let fakeNow = 1_700_000_000_000
      const emitted = []
      const logs = []
      const ctrl = { applies: [], stops: 0, current: null }
      const fakeHost = createFakeAgentHost()

      const service = new HostingService(createCtx(hostProfile, emitted), fakeHost.host, {
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory(ctrl),
        writeLog: (level, source, code) => logs.push({ level, source, code }),
        hostName: () => 'LocalStudio',
        platform: 'darwin',
        systemName: async () => 'macOS 15 (arm64)',
        version: '0.0.0-test',
        now: () => fakeNow,
        ttlMs: 60_000,
        resumeMs: 100,
      })
      cleanups.push(() => service.close())

      const started = assertNoSecrets(
        await service.handle(0, ++token, { action: 'start', confirmed: true, port: 55001 }),
      )
      assert.equal(started.state, 'listening')
      assert.equal(started.port, 55001)
      assert.deepEqual(started.addresses, ['192.168.1.42:55001'])

      // Invite returns waiting metadata without link; copy returns valid direct-only link once requested.
      const inv1 = assertNoSecrets(await service.handle(0, ++token, { action: 'invite' }))
      assert.equal(inv1.pairing?.codeId, 1)
      assert.equal(inv1.pairing?.state, 'waiting')
      assert.equal(inv1.pairing?.expiresAt, fakeNow + 60_000)

      const copied1 = await service.handle(0, ++token, { action: 'copy', codeId: 1 })
      assert.equal(copied1.codeId, 1)
      assert.equal(copied1.expiresAt, fakeNow + 60_000)
      assert.ok(copied1.link.startsWith('https://kettu.sh/pair#'))
      const parsedPayload1 = parsePairingLink(copied1.link)
      assert.ok(parsedPayload1, 'copied link must parse with upstream parser')
      assert.equal(parsedPayload1.version, DIRECT_PAIRING_VERSION)
      assert.equal(parsedPayload1.relay, undefined, 'direct hosting link must not carry relay')
      assert.deepEqual(parsedPayload1.addresses, [{ host: '192.168.1.42', port: 55001 }])

      // Wrong codeId rejected.
      await assert.rejects(() => service.handle(0, ++token, { action: 'copy', codeId: 99 }), {
        name: 'PreviewError',
        code: 'not_found',
      })
      await assert.rejects(() => service.handle(0, ++token, { action: 'cancel', codeId: 99 }), {
        name: 'PreviewError',
        code: 'not_found',
      })

      // Cancel voids invite and invalidates pendingLink immediately.
      const cancelled = assertNoSecrets(
        await service.handle(0, ++token, { action: 'cancel', codeId: 1 }),
        [copied1.link],
      )
      assert.equal(cancelled.pairing?.codeId, 1)
      assert.equal(cancelled.pairing?.state, 'void')
      assert.equal(cancelled.pairing?.reason, 'closed')
      await assert.rejects(() => service.handle(0, ++token, { action: 'copy', codeId: 1 }), {
        name: 'PreviewError',
        code: 'conflict',
      })

      // Expiry check via advancing clock: copy must fail and mark code void/expired.
      const invExp = await service.handle(0, ++token, { action: 'invite' })
      assert.equal(invExp.pairing?.codeId, 2)
      fakeNow += 60_001
      await assert.rejects(() => service.handle(0, ++token, { action: 'copy', codeId: 2 }), {
        name: 'PreviewError',
        code: 'conflict',
      })

      // Set up a real HostClient to test manual confirm (reject, then accept) + RPCs.
      const clientKey = await generateKeyPair()
      const clientHosts = await HostStore.load(clientProfile, () => {})
      const clientPairEvents = []
      let clientMainPort = null
      const client = new HostClient({
        key: clientKey,
        hosts: clientHosts,
        client: { kind: 'desktop', version: '0.0.0-test', platform: 'Windows 11' },
        browser: true,
        name: () => 'PeerLaptop',
        networkCheckMs: null,
        retryDelay: () => 25,
        connect: async (address, signal) => {
          const active = ctrl.current
          if (
            !active ||
            active.listener.status.state !== 'listening' ||
            signal.aborted ||
            address.host !== '192.168.1.42' ||
            address.port !== active.listener.status.port
          ) {
            throw new Error('unreachable')
          }
          const [deviceSide, hostSide] = memoryTransports()
          active.options.server.accept(hostSide, 'direct')
          return deviceSide
        },
        openMainPort: async () => {
          let onMsg = null
          let onClosed = null
          const pending = new Map()
          let reqId = 1
          const port = {
            send(message) {
              if (message && (message.type === 'response' || message.type === 'error')) {
                const entry = pending.get(message.id)
                if (!entry) return
                pending.delete(message.id)
                if (message.type === 'response') entry.resolve(message.result)
                else entry.reject(message.error)
              }
            },
            onMessage(listener) {
              onMsg = listener
            },
            onClose(listener) {
              onClosed = listener
            },
            close() {
              onClosed?.()
            },
            call(method, params) {
              const id = reqId++
              return new Promise((resolve, reject) => {
                pending.set(id, { resolve, reject })
                onMsg({ type: 'request', id, method, params })
              })
            },
          }
          clientMainPort = port
          return port
        },
        changed: () => {},
        pairing: (pairId, state) => clientPairEvents.push({ pairId, state }),
        log: () => {},
      })
      client.start()
      cleanups.push(() => client.stop())

      // First try: invite -> dial -> confirm -> explicit REJECT -> device NOT added.
      const invReject = await service.handle(0, ++token, { action: 'invite' })
      const rejectCodeId = invReject.pairing.codeId
      const rejectCopy = await service.handle(0, ++token, { action: 'copy', codeId: rejectCodeId })
      client.pair(1, parsePairingLink(rejectCopy.link), 'Desktop')

      const hostConfirmReject = await waitFor(
        () =>
          emitted.find(
            (e) => e.data.pairing?.codeId === rejectCodeId && e.data.pairing?.state === 'confirm',
          )?.data.pairing ?? null,
        { label: 'host confirm (reject path)' },
      )
      assert.equal(hostConfirmReject.name, 'PeerLaptop')
      assert.match(hostConfirmReject.code, /^\d{6}$/)
      // Copy must fail once claimed into confirm state, and no auto-approval may occur.
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'copy', codeId: rejectCodeId }),
        { name: 'PreviewError', code: 'conflict' },
      )
      assert.equal(fakeHost.connections.length, 0, 'must not auto-approve before answer')

      const rejectedSnap = assertNoSecrets(
        await service.handle(0, ++token, {
          action: 'answer',
          codeId: rejectCodeId,
          accept: false,
        }),
        [rejectCopy.link],
      )
      assert.equal(rejectedSnap.pairing?.state, 'void')
      assert.equal(rejectedSnap.pairing?.reason, 'rejected')
      assert.deepEqual(rejectedSnap.devices, [])
      assert.equal(fakeHost.connections.length, 0)

      // Second try: invite -> dial -> confirm -> explicit ACCEPT -> real MessageChannel RPC.
      const invAccept = await service.handle(0, ++token, { action: 'invite' })
      const acceptCodeId = invAccept.pairing.codeId
      const acceptCopy = await service.handle(0, ++token, { action: 'copy', codeId: acceptCodeId })
      const acceptSecret = acceptCopy.link.slice(acceptCopy.link.indexOf('#') + 1)
      client.pair(2, parsePairingLink(acceptCopy.link), 'Desktop')

      const hostConfirm = await waitFor(
        () =>
          emitted.find(
            (e) => e.data.pairing?.codeId === acceptCodeId && e.data.pairing?.state === 'confirm',
          )?.data.pairing ?? null,
        { label: 'host confirm (accept path)' },
      )
      const clientConfirm = await waitFor(
        () =>
          clientPairEvents.find((e) => e.pairId === 2 && e.state.state === 'confirm')?.state ??
          null,
        { label: 'client confirm (accept path)' },
      )
      assert.equal(hostConfirm.code, clientConfirm.code)

      await service.handle(0, ++token, { action: 'answer', codeId: acceptCodeId, accept: true })

      const onlineSnap = await waitFor(
        () =>
          emitted.find(
            (e) =>
              e.data.pairing?.codeId === acceptCodeId &&
              e.data.pairing?.state === 'added' &&
              e.data.devices.length === 1 &&
              e.data.devices[0].online === true,
          )?.data ?? null,
        { label: 'paired device online' },
      )
      assertNoSecrets(onlineSnap, [acceptCopy.link, acceptSecret])
      const pairedDeviceId = onlineSnap.devices[0].id
      assert.equal(onlineSnap.devices[0].name, 'PeerLaptop')
      assert.equal(fakeHost.connections.length, 1)
      // Side browser must be stripped even though client requested browser: true.
      assert.equal(fakeHost.connections[0].device.id, pairedDeviceId)
      assert.equal(fakeHost.connections[0].device.browser, undefined)

      // Verify real session RPC over Noise -> RemoteServer -> worker_threads MessageChannel -> AgentHost.connect.
      await waitFor(() => clientMainPort !== null, { label: 'client main port' })
      const projects = await clientMainPort.call('projects.list', undefined)
      assert.deepEqual(projects, FAKE_PROJECTS)
      assert.equal(fakeHost.receivedRpcs.length, 1)
      assert.equal(fakeHost.receivedRpcs[0].method, 'projects.list')

      // Verify disabled capabilities: terminal & admin RPC must be refused, never reaching host.connect.
      await assert.rejects(
        () => clientMainPort.call('storage.scan', {}),
        (err) => err && err.code === 'forbidden',
      )
      await assert.rejects(
        () => clientMainPort.call('terminals.list', {}),
        (err) => err && err.code === 'terminal_not_allowed',
      )
      assert.equal(
        fakeHost.receivedRpcs.length,
        1,
        'refused admin/terminal calls must not hit AgentHost',
      )

      // Open a fresh invite, then call stop(): must invalidate pendingLink and close active connections/ports.
      const invBeforeStop = await service.handle(0, ++token, { action: 'invite' })
      const stopCodeId = invBeforeStop.pairing.codeId
      const stopCopy = await service.handle(0, ++token, { action: 'copy', codeId: stopCodeId })
      assert.ok(stopCopy.link.startsWith('https://kettu.sh/pair#'))

      const stoppedSnap = assertNoSecrets(await service.handle(0, ++token, { action: 'stop' }), [
        stopCopy.link,
        acceptCopy.link,
      ])
      assert.equal(stoppedSnap.state, 'off')
      assert.deepEqual(stoppedSnap.addresses, [])
      assert.equal(stoppedSnap.pairing, null)
      assert.equal(stoppedSnap.devices.length, 1)
      assert.equal(stoppedSnap.devices[0].online, false)
      await waitFor(() => fakeHost.connections[0].closed === true, {
        label: 'MessageChannel port closed on stop',
      })
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'copy', codeId: stopCodeId }),
        {
          name: 'PreviewError',
          code: 'session_not_started',
        },
      )

      // Restart hosting, let device reconnect, then verify stale/unknown revoke checks & real revoke.
      const restarted = await service.handle(0, ++token, { action: 'start', confirmed: true })
      assert.equal(restarted.state, 'listening')
      assert.equal(restarted.port, 55001, 'restart without port reuses last port')
      await waitFor(() => fakeHost.connections.length === 2, {
        label: 'paired device reconnected after restart',
      })
      const currentSnap = await service.handle(0, ++token, { action: 'status' })
      assert.equal(currentSnap.devices[0].online, true)

      await assert.rejects(
        () =>
          service.handle(0, ++token, {
            action: 'revoke',
            deviceId: pairedDeviceId,
            confirmed: true,
            revision: currentSnap.revision - 1,
          }),
        { name: 'PreviewError', code: 'conflict' },
      )
      await assert.rejects(
        () =>
          service.handle(0, ++token, {
            action: 'revoke',
            deviceId: UNKNOWN_DEVICE_ID,
            confirmed: true,
            revision: currentSnap.revision,
          }),
        { name: 'PreviewError', code: 'not_found' },
      )

      const revokedSnap = await service.handle(0, ++token, {
        action: 'revoke',
        deviceId: pairedDeviceId,
        confirmed: true,
        revision: currentSnap.revision,
      })
      assert.deepEqual(revokedSnap.devices, [])
      await waitFor(() => fakeHost.connections[1].closed === true, {
        label: 'MessageChannel port closed on revoke',
      })
      // Second revoke of already-removed device must not fake-succeed.
      await assert.rejects(
        () =>
          service.handle(0, ++token, {
            action: 'revoke',
            deviceId: pairedDeviceId,
            confirmed: true,
            revision: revokedSnap.revision,
          }),
        { name: 'PreviewError', code: 'not_found' },
      )

      // Open invite and close() service: must invalidate pendingLink, stop listener, refuse further calls.
      const invClose = await service.handle(0, ++token, { action: 'invite' })
      await service.close()
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'copy', codeId: invClose.pairing.codeId }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      await assert.rejects(() => service.handle(0, ++token, { action: 'status' }), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      // Verify no emitted snapshots or logs ever leaked any pairing links or secrets.
      for (const entry of emitted) {
        assert.equal(entry.id, 0)
        assertNoSecrets(entry.data, [
          copied1.link,
          rejectCopy.link,
          acceptCopy.link,
          acceptSecret,
          stopCopy.link,
        ])
      }
      assertNoSecrets(logs, [
        copied1.link,
        rejectCopy.link,
        acceptCopy.link,
        acceptSecret,
        stopCopy.link,
      ])
    }

    // 5. Offline revoke + invalid-device revoke refusal (no fake success) on a fresh instance.
    {
      const profile = path.join(root, 'offline-revoke-profile')
      await mkdir(path.join(profile, 'remote'), { recursive: true })
      const fakeKey = await generateKeyPair()
      const fakeKeyB64 = Buffer.from(fakeKey.publicKey).toString('base64')
      const { deviceId } = deps
      const validId = await deviceId(fakeKey.publicKey)
      const bogusId = '11111111111111111111111111111111'
      await writeFile(
        path.join(profile, 'remote', 'devices.json'),
        JSON.stringify({
          version: 1,
          devices: [
            {
              id: validId,
              publicKey: fakeKeyB64,
              name: 'SavedPhone',
              kind: 'ios',
              platform: 'iOS 18',
              model: 'iPhone',
              addedAt: 1_700_000_000_000,
              lastConnectedAt: null,
              account: null,
            },
            {
              id: bogusId,
              publicKey: fakeKeyB64,
              name: 'Tampered',
              kind: 'ios',
              platform: 'iOS 18',
              model: 'iPhone',
              addedAt: 1_700_000_000_000,
              lastConnectedAt: null,
              account: null,
            },
          ],
          removed: [],
        }),
        'utf8',
      )

      const service = new HostingService(createCtx(profile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory({ applies: [], stops: 0, current: null }),
        writeLog: () => {},
      })
      cleanups.push(() => service.close())

      const snap = await service.handle(0, ++token, { action: 'status' })
      assert.equal(snap.state, 'off')
      assert.equal(snap.devices.length, 2)

      // Bogus id whose publicKey does not match its id is dropped by DeviceStore.load -> must fail with conflict.
      await assert.rejects(
        () =>
          service.handle(0, ++token, {
            action: 'revoke',
            deviceId: bogusId,
            confirmed: true,
            revision: snap.revision,
          }),
        { name: 'PreviewError', code: 'conflict' },
      )

      // Valid persisted device can be revoked while off and persists to disk.
      const afterRevoke = await service.handle(0, ++token, {
        action: 'revoke',
        deviceId: validId,
        confirmed: true,
        revision: snap.revision,
      })
      assert.deepEqual(afterRevoke.devices, [])
      const persisted = JSON.parse(
        await readFile(path.join(profile, 'remote', 'devices.json'), 'utf8'),
      )
      assert.equal(persisted.devices.length, 0)
      assert.equal(
        persisted.removed.some((d) => d.id === validId),
        true,
      )
      await service.close()
    }

    // 6. options.native attach/unbind lifecycle: only on real listening, sync unbind on
    //    failure/port-change/stop/close, fresh router & closed old ports on port change,
    //    and strictly no auto-sharing or extra attach on invite.
    {
      const profile = path.join(root, 'native-lifecycle-profile')
      await mkdir(profile)
      const events = []
      const routers = []
      const activeRouters = new Set()
      let bindMode = 'fail'
      const ctrl = {
        applies: [],
        stops: 0,
        current: null,
        onBind: (port) => {
          if (bindMode === 'fail') return { state: 'failed', port, reason: 'port_in_use' }
          return { state: 'listening', port, addresses: [{ host: '192.168.1.99', port }] }
        },
      }
      const native = {
        attach(router) {
          const idx = routers.length + 1
          routers.push(router)
          activeRouters.add(router)
          events.push(`attach:${idx}`)
          let unbound = false
          return () => {
            assert.equal(unbound, false, 'unbind must not be called twice for the same attach')
            unbound = true
            activeRouters.delete(router)
            events.push(`unbind:${idx}`)
          }
        },
      }

      const service = new HostingService(createCtx(profile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory(ctrl),
        writeLog: () => {},
        native,
      })
      cleanups.push(() => service.close())

      // Lazy status and failed initial bind must never attach native.
      await service.handle(0, ++token, { action: 'status' })
      assert.deepEqual(events, [])
      const failedStart = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        port: 56001,
      })
      assert.equal(failedStart.state, 'failed')
      assert.deepEqual(events, [], 'failed bind must not attach native')

      // Same-port retry succeeding attaches once; idempotent start & invite do not re-attach or auto-share.
      bindMode = 'ok'
      const listening1 = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        port: 56001,
      })
      assert.equal(listening1.state, 'listening')
      assert.deepEqual(events, ['attach:1'])
      assert.equal(activeRouters.size, 1)
      assert.equal(routers[0], ctrl.current.options.server.dataLaneRouter)

      await service.handle(0, ++token, { action: 'start', confirmed: true, port: 56001 })
      await service.handle(0, ++token, { action: 'invite' })
      assert.deepEqual(events, ['attach:1'], 'idempotent start and invite must not re-attach')

      // Runtime transition to failed synchronously unbinds; recovery to listening re-attaches.
      ctrl.current.setStatus({ state: 'failed', port: 56001, reason: 'other' })
      assert.deepEqual(events, ['attach:1', 'unbind:1'])
      assert.equal(activeRouters.size, 0)
      ctrl.current.setStatus({
        state: 'listening',
        port: 56001,
        addresses: [{ host: '192.168.1.99', port: 56001 }],
      })
      assert.deepEqual(events, ['attach:1', 'unbind:1', 'attach:2'])
      assert.equal(activeRouters.size, 1)

      // Port change synchronously unbinds old router and binds a fresh server/router (no old connection reuse).
      const oldServer = ctrl.current.options.server
      const listening2 = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        port: 56002,
      })
      assert.equal(listening2.state, 'listening')
      assert.equal(listening2.port, 56002)
      assert.deepEqual(events, ['attach:1', 'unbind:1', 'attach:2', 'unbind:2', 'attach:3'])
      assert.notEqual(
        ctrl.current.options.server,
        oldServer,
        'port change must replace RemoteServer so old connections cannot be reused',
      )
      assert.notEqual(routers[2], routers[1], 'port change must attach a fresh dataLaneRouter')

      // Port change to a failing port unbinds previous attachment and stays unbound.
      bindMode = 'fail'
      const failedPortChange = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        port: 56003,
      })
      assert.equal(failedPortChange.state, 'failed')
      assert.deepEqual(events, [
        'attach:1',
        'unbind:1',
        'attach:2',
        'unbind:2',
        'attach:3',
        'unbind:3',
      ])
      assert.equal(activeRouters.size, 0)

      // Recover to listening, then stop() synchronously unbinds.
      bindMode = 'ok'
      await service.handle(0, ++token, { action: 'start', confirmed: true, port: 56003 })
      assert.deepEqual(events.slice(-1), ['attach:4'])
      await service.handle(0, ++token, { action: 'stop' })
      assert.deepEqual(events.slice(-1), ['unbind:4'])
      assert.equal(activeRouters.size, 0)

      // Start again, then close() synchronously invokes unbind before awaiting close() and is idempotent.
      await service.handle(0, ++token, { action: 'start', confirmed: true, port: 56004 })
      assert.deepEqual(events.slice(-1), ['attach:5'])
      const closing = service.close()
      assert.deepEqual(events.slice(-1), ['unbind:5'], 'close() must call unbind synchronously')
      assert.equal(activeRouters.size, 0)
      await closing
      await service.close()
      assert.equal(events.length, 10)
    }
  } finally {
    for (const cleanup of cleanups.splice(0).reverse()) {
      await cleanup().catch(() => {})
    }
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const toImportPath = (filePath) => JSON.stringify(filePath.replace(/\\/g, '/'))

  const { module } = await runnerImport('\0virtual:live-hosting-entry', {
    resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
    plugins: [
      {
        name: 'kettu-test-live-hosting-entry',
        resolveId(source) {
          return source === '\0virtual:live-hosting-entry' ? source : null
        },
        load(id) {
          if (id !== '\0virtual:live-hosting-entry') return null
          return [
            `export { HostingService } from ${toImportPath(path.join(previewDir, 'live-hosting.ts'))}`,
            `export { HostClient } from ${toImportPath(path.join(repoRoot, 'src/remote-host/client.ts'))}`,
            `export { HostStore } from ${toImportPath(path.join(repoRoot, 'src/remote-host/hosts.ts'))}`,
            `export { memoryTransports } from ${toImportPath(path.join(repoRoot, 'src/remote-host/testing/memory.ts'))}`,
            `export { generateKeyPair } from '@shared/remote/noise'`,
            `export { deviceId } from '@shared/remote/device'`,
            `export { DIRECT_PAIRING_VERSION, parsePairingLink } from '@shared/remote/pairing'`,
          ].join('\n')
        },
      },
    ],
    logLevel: 'silent',
  })
  await verifyLiveHosting(module)
  console.log('Live hosting checks passed.')
}
