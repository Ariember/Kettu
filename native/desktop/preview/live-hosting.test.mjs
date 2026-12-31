// Standalone end-to-end verification of `HostingService` over real `RemoteServer`,
// `PairingCodes`, `DeviceStore`, `ActivityLog`, `loadIdentity`, `HostClient`, and a
// production `worker_threads` `MessageChannel` bridge. Network tests are isolated
// to a loopback socket and in-memory relays. No real credentials are used.
// Run with `node native/desktop/preview/live-hosting.test.mjs`.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { createECDH, randomBytes } from 'node:crypto'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import { connect, createServer } from 'node:net'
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
    assert.ok(
      !serialized.includes(marker),
      'Payload or log contains private pairing or identity data',
    )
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
      get hasPendingWork() {
        return controller.hasPendingWork ?? false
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

function createClientPort() {
  let onMsg = null
  let onClosed = null
  const pending = new Map()
  let reqId = 1
  return {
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
    LiveSettings,
    HostClient,
    HostStore,
    memoryTransports,
    generateKeyPair,
    parsePairingLink,
    DIRECT_PAIRING_VERSION,
  } = deps

  const root = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-live-hosting-test-')))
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
      assert.equal(snap.webAvailable, false)
      assert.equal(snap.webEnabled, false)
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

    {
      const profile = path.join(root, 'web-profile')
      const webRoot = path.join(root, 'web-resources')
      await mkdir(path.join(profile, 'remote'), { recursive: true })
      const config = path.join(profile, 'remote', 'gpui-web.json')
      const service = new HostingService(createCtx(profile, []), createFakeAgentHost().host, {
        cipher: makeTestCipher(),
        webRoot,
      })
      cleanups.push(() => service.close())
      const status = async () =>
        assertNoSecrets(await service.handle(0, ++token, { action: 'status' }))
      assert.equal((await status()).webAvailable, false)
      await mkdir(path.join(webRoot, 'assets'), { recursive: true })
      await writeFile(path.join(webRoot, 'index.html'), 'test app')
      assert.equal((await status()).webAvailable, true)
      await writeFile(config, JSON.stringify({ version: 2, enabled: true }))
      const unknown = await status()
      assert.equal(unknown.webEnabled, false)
      assert.equal(unknown.webError, true)
      assert.deepEqual(JSON.parse(await readFile(config, 'utf8')), { version: 2, enabled: true })
      await writeFile(config, '{')
      const malformed = await status()
      assert.equal(malformed.webEnabled, false)
      assert.equal(malformed.webError, true)
      await rm(config)
      const recovered = await status()
      assert.equal(recovered.webError, false)
      assert.equal(recovered.webEnabled, false)

      // Legacy gpui-web.json opt-in migrates into real settings.json (`remote.direct.web`),
      // offline toggles persist to both files, and a fresh restart recovers from settings.json alone.
      const legacyProfile = path.join(root, 'web-migrate-profile')
      await mkdir(path.join(legacyProfile, 'remote'), { recursive: true })
      const legacyConfig = path.join(legacyProfile, 'remote', 'gpui-web.json')
      await writeFile(legacyConfig, JSON.stringify({ version: 1, enabled: true }))
      const migratedSettings = new LiveSettings(legacyProfile, 'en')
      await migratedSettings.load()
      await migratedSettings.bind(async () => {})
      assert.equal(migratedSettings.snapshot().remote.direct.web, false)
      const migratedService = new HostingService(
        createCtx(legacyProfile, []),
        createFakeAgentHost().host,
        { settings: migratedSettings, cipher: makeTestCipher(), webRoot },
      )
      cleanups.push(() => migratedService.close())
      const migratedStatus = await migratedService.handle(0, ++token, { action: 'status' })
      assert.equal(migratedStatus.webEnabled, true)
      assert.equal(migratedSettings.snapshot().remote.direct.web, true)
      const turnedOff = await migratedService.handle(0, ++token, {
        action: 'configure',
        field: 'directWeb',
        value: false,
        confirmed: true,
      })
      assert.equal(turnedOff.webEnabled, false)
      assert.equal(migratedSettings.snapshot().remote.direct.web, false)
      assert.equal(JSON.parse(await readFile(legacyConfig, 'utf8')).enabled, false)
      await migratedService.close()

      // Restart with settings.json holding `remote.direct.web: false` stays disabled.
      const reloadedOff = new LiveSettings(legacyProfile, 'en')
      await reloadedOff.load()
      await reloadedOff.bind(async () => {})
      assert.equal(reloadedOff.snapshot().remote.direct.web, false)
      const reopenedOff = new HostingService(
        createCtx(legacyProfile, []),
        createFakeAgentHost().host,
        { settings: reloadedOff, cipher: makeTestCipher(), webRoot },
      )
      cleanups.push(() => reopenedOff.close())
      assert.equal((await reopenedOff.handle(0, ++token, { action: 'status' })).webEnabled, false)

      // Restart from settings.json with `remote.direct.web: true` and no legacy gpui-web.json recovers enabled.
      await rm(legacyConfig)
      await reloadedOff.mutate((cur) => ({
        ...cur,
        remote: { ...cur.remote, direct: { ...cur.remote.direct, web: true } },
      }))
      const fromSettings = new HostingService(
        createCtx(legacyProfile, []),
        createFakeAgentHost().host,
        { settings: reloadedOff, cipher: makeTestCipher(), webRoot },
      )
      cleanups.push(() => fromSettings.close())
      assert.equal((await fromSettings.handle(0, ++token, { action: 'status' })).webEnabled, true)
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
          clientMainPort = createClientPort()
          return clientMainPort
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
          requestId: hostConfirmReject.requestId,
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

      await service.handle(0, ++token, {
        action: 'answer',
        codeId: acceptCodeId,
        requestId: hostConfirm.requestId,
        accept: true,
      })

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
      const joins = () => emitted.filter(({ data }) => data.event === 'deviceJoined')
      assert.equal(joins().length, 1)
      const joined = joins()[0].data
      assert.deepEqual(Object.keys(joined).sort(), ['deviceId', 'event', 'revision'])
      assert.equal(joined.deviceId, pairedDeviceId)
      assert.ok(
        emitted.some(
          ({ data }) =>
            data.revision === joined.revision && data.devices?.some((d) => d.id === pairedDeviceId),
        ),
      )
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

      // Verify disabled capabilities: unconfigured storage admin returns unavailable (upstream
      // HostAdmin contract), host-only admin actions return forbidden, terminal RPC is refused,
      // and none of them ever reach AgentHost.connect.
      await assert.rejects(
        () => clientMainPort.call('storage.scan', {}),
        (err) => err && err.code === 'unavailable',
      )
      await assert.rejects(
        () => clientMainPort.call('remote.reset', undefined),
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
      assert.equal(joins().length, 1, 'reconnecting a paired device must not re-notify')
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
    await verifyInboundRelay(deps, root, cleanups)
    await verifyLoopbackPairing(deps, root, cleanups)
    await verifyWebPushAndAdmin(deps, root, cleanups)
    await verifyPresenceAndOnlyAway(deps, root, cleanups)
    await verifyDesktopHandoffAndSleep(deps, root, cleanups)
    await verifyLazyHostingRuntime(deps, root)
  } finally {
    for (const cleanup of cleanups.splice(0).reverse()) {
      await cleanup().catch(() => {})
    }
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const [
      { HostingService },
      { HostingNotificationFeed },
      { LiveServices },
      { AccountService },
      { LiveSettings },
      { idleRelay },
      { FakeRelays },
      { RELAY_URL },
      { checkOwnRelay },
      { sendBytesToInbox },
      { pushFileToHost },
      { HostClient },
      { DirectListener, connectTransport },
      { HostStore },
      { memoryTransports },
      { generateKeyPair },
      { deviceId },
      { DIRECT_PAIRING_VERSION, parsePairingLink },
    ] = await Promise.all([
      load('live-hosting.ts'),
      load('live-hosting-notifications.ts'),
      load('live-services.ts'),
      load('live-account.ts'),
      load('live-settings.ts'),
      load('live-hosting-relay.ts'),
      load('../../../src/shared/remote/fake-relay.ts'),
      load('../../../src/shared/remote/relay.ts'),
      load('../../../src/shared/remote/own-relay.ts'),
      load('../../../src/remote-host/inbox.ts'),
      load('../../../src/remote-host/file-transfer.ts'),
      load('../../../src/remote-host/client.ts'),
      load('../../../src/remote-host/direct.ts'),
      load('../../../src/remote-host/hosts.ts'),
      load('../../../src/remote-host/testing/memory.ts'),
      load('../../../src/shared/remote/noise.ts'),
      load('../../../src/shared/remote/device.ts'),
      load('../../../src/shared/remote/pairing.ts'),
    ])
    await verifyLiveHosting({
      HostingService,
      HostingNotificationFeed,
      LiveServices,
      AccountService,
      LiveSettings,
      idleRelay,
      FakeRelays,
      RELAY_URL,
      checkOwnRelay,
      sendBytesToInbox,
      pushFileToHost,
      HostClient,
      DirectListener,
      connectTransport,
      HostStore,
      memoryTransports,
      generateKeyPair,
      deviceId,
      DIRECT_PAIRING_VERSION,
      parsePairingLink,
    })
  })
  console.log('Live hosting checks passed.')
}

async function verifyInboundRelay(deps, root, cleanups) {
  const {
    HostingService,
    LiveSettings,
    FakeRelays,
    HostClient,
    HostStore,
    generateKeyPair,
    parsePairingLink,
    RELAY_URL,
    checkOwnRelay,
  } = deps
  const profile = path.join(root, 'relay-host')
  await mkdir(profile)
  const settings = new LiveSettings(profile, 'en')
  await settings.load()
  await settings.bind(async () => {})
  const network = new FakeRelays()
  const region = {
    id: 'tokyo',
    group: 'official',
    name: 'Tokyo',
    url: 'https://192.0.2.45',
    pin: 'A'.repeat(43),
  }
  const premium = network.relay(region.url)
  let entitled = false
  let haveList = false
  let failFlush = false
  let measured = 0
  const main = network.relay(RELAY_URL)
  const credential = 'restricted-host-token-canary'
  const refusedCredential = 'retired-host-token-canary'
  const ownKey = 'private-owner-key-canary'
  network.accounts.set(credential, 'family')
  network.accounts.set('test-phone', 'family')
  const ownUrl = 'https://relay.example.org'
  const own = network.relay(ownUrl)
  own.useAccessKey(ownKey)
  const emitted = []
  const logs = []
  const controller = { applies: [], stops: 0, current: null }
  const host = createFakeAgentHost()
  const listeners = new Set()
  let accountId = 'family'
  let grants = 0
  let rejectNextGrant = false
  let pending = null
  const account = {
    relayAccountId: () => accountId,
    onRelayAccountChange: (fn) => {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    relayGrant: async () => {
      grants++
      if (pending) await pending.promise
      const token = rejectNextGrant ? refusedCredential : credential
      rejectNextGrant = false
      return {
        token,
        account: 'family',
        expiresAt: Date.now() + 3600000,
        groups: entitled ? ['community', 'official'] : ['community'],
      }
    },
  }
  const minted = []
  const revoked = []
  const desktopRoutes = new Set()
  let delayCode
  let probe
  const cipher = makeTestCipher()
  const service = new HostingService(
    { ...createCtx(profile, emitted), cloud: () => settings.cloud() },
    host.host,
    {
      account: () => account,
      settings,
      native: {
        attach(router) {
          assert.equal(desktopRoutes.size, 0)
          desktopRoutes.add(router)
          return () => desktopRoutes.delete(router)
        },
      },
      shortCodes: () => ({
        issuePairingCode: async (link, expiresAt, signal) => {
          assert.ok(parsePairingLink(link))
          minted.push(signal)
          if (delayCode) await delayCode.promise
          return { code: delayCode ? 'ABCD-2345' : 'GHJK-6789', expiresAt: expiresAt + 60000 }
        },
        revokePairingCode: async (code) => {
          revoked.push(code)
        },
      }),
      createListener: createMockListenerFactory(controller),
      interfaces: () => ({
        en0: [
          {
            address: '192.168.1.42',
            netmask: '255.255.255.0',
            family: 'IPv4',
            mac: '00:00:00:00:00:00',
            internal: false,
            cidr: '192.168.1.42/24',
          },
          {
            address: 'fe80::1',
            netmask: 'ffff:ffff:ffff:ffff::',
            family: 'IPv6',
            mac: '00:00:00:00:00:00',
            internal: false,
            cidr: 'fe80::1/64',
            scopeid: 1,
          },
        ],
        tailscale0: [
          {
            address: '100.64.0.9',
            netmask: '255.192.0.0',
            family: 'IPv4',
            mac: '00:00:00:00:00:00',
            internal: false,
            cidr: '100.64.0.9/10',
          },
        ],
      }),
      openSocket: network.openSocket,
      fetchInfo: network.fetchInfo,
      loadRegions: async (options) =>
        entitled
          ? {
              get offered() {
                return haveList
              },
              planOfficial: () => (haveList ? [region] : []),
              planCommunity: () => null,
              regionGroup: (url) => (url === region.url ? 'official' : 'main'),
              availableRegions: (connections) => connections,
              update() {
                options.planOfficial(haveList ? [region] : [])
                options.planCommunity(null)
              },
              async measureNow() {
                measured++
                haveList = true
                options.planOfficial([region])
              },
              hostMeasured() {},
              hostConnected() {},
              regionFailed() {},
              hostDrained() {},
              seen() {},
              preferred() {},
              regionsMessage: () => null,
              async stop() {
                if (failFlush) throw new Error('region cache flush failed')
              },
            }
          : null,
      checkOwnRelay: (options) => {
        if (probe) {
          probe.started = true
          return probe.done.promise
        }
        return checkOwnRelay({
          ...options,
          openSocket: network.openSocket,
          fetchInfo: network.fetchInfo,
        })
      },
      cipher,
      pickPort: () => 52477,
      hostName: () => 'Office',
      systemName: async () => 'Test OS',
      writeLog: (...args) => logs.push(args),
    },
  )
  cleanups.push(() => service.close())
  let seq = 0
  const send = (action, params = {}) => service.handle(0, ++seq, { action, ...params })
  const configure = (field, value, slot) =>
    send('configure', { confirmed: true, field, value, ...(slot ? { slot } : {}) })
  const status = () => send('status')
  const idle = await status()
  assert.equal(idle.enabled, false)
  assert.equal(grants, 0)
  assert.equal(main.sockets.length, 0)
  await assert.rejects(() => send('configure', { field: 'direct', value: false }), {
    code: 'invalid_request',
  })
  await assert.rejects(() => configure('pool', true, 'own:bad/slot'), { code: 'invalid_request' })
  await assert.rejects(() => configure('name', '\nBad'), { code: 'invalid_request' })
  for (const value of ['https://example.org:6600', 'host', '[::1]:65536', 'abc:0', 1234]) {
    await assert.rejects(() => configure('addAddress', value), { code: 'invalid_request' })
  }
  await configure('addAddress', 'Direct.Example.org:5033')
  const addresses = await configure('addAddress', '[2001:db8::2]:5833')
  assert.deepEqual(addresses.ownAddresses, ['Direct.Example.org:5033', '[2001:db8::2]:5833'])
  await assert.rejects(() => configure('addAddress', 'direct.example.org:5033'), {
    code: 'conflict',
  })
  await assert.rejects(() => configure('removeAddress', 'direct.example.org:5034'), {
    code: 'not_found',
  })
  assert.deepEqual((await configure('removeAddress', 'direct.example.org:5033')).ownAddresses, [
    '[2001:db8::2]:5833',
  ])
  const choices = await send('listenChoices')
  assert.deepEqual(choices, {
    choices: [
      { name: 'en0', addresses: ['192.168.1.42'] },
      { name: 'tailscale0', addresses: ['100.64.0.9'] },
    ],
  })
  for (const badListen of [
    123,
    [{ address: '0.0.0.0' }],
    [{ interface: 'bad/name' }],
    [{ interface: 'en0' }, { interface: 'en0' }],
  ]) {
    await assert.rejects(() => configure('listen', badListen), { code: 'invalid_request' })
  }
  const pickedListen = await configure('listen', [{ interface: 'en0' }, { address: '100.64.0.9' }])
  assert.deepEqual(pickedListen.listen, [{ interface: 'en0' }, { address: '100.64.0.9' }])
  assert.deepEqual(settings.snapshot().remote.direct.listen, [
    { interface: 'en0' },
    { address: '100.64.0.9' },
  ])
  const allListen = await configure('listen', null)
  assert.equal(allListen.listen, undefined)
  assert.equal(settings.snapshot().remote.direct.listen, null)
  await configure('name', 'Studio')
  await configure('port', 52488)
  await configure('direct', false)
  await configure('pool', true, 'official')
  await assert.rejects(() => configure('relayMode', 'any'), { code: 'invalid_request' })
  const priority = await configure('relayMode', 'priority')
  const automatic = await configure('relayMode', 'auto')
  assert.equal(priority.relay.mode, 'priority')
  assert.equal(automatic.relay.mode, 'auto')
  assert.equal(settings.snapshot().remote.relayMode, 'auto')
  await assert.rejects(
    () =>
      send('configure', {
        field: 'pool',
        slot: 'official',
        value: false,
        confirmed: true,
        revision: priority.revision,
      }),
    { code: 'conflict' },
  )
  assert.equal(settings.snapshot().remote.officialRelay, true)
  await configure('relayMode', 'priority')
  await configure('move', -1, 'community')
  assert.equal(grants, 0)
  assert.equal(main.sockets.length, 0)
  assert.equal(controller.applies.length, 0)
  const start = await send('start', { confirmed: true })
  assert.equal(start.enabled, true)
  assert.equal(start.state, 'off')
  assert.equal(start.name, 'Studio')
  const listed = () => main.listHosts('test-phone').body.hosts
  await waitFor(() => listed().length === 1, { label: 'host registration on sponsored pool' })
  assert.equal(listed()[0].name, 'Studio')
  const connected = await status()
  assert.equal(connected.relay.pools[0].slot, 'community')
  assert.equal(connected.relay.pools[0].state, 'connected')
  assert.equal(connected.relay.pools[1].state, 'upgrade')
  assert.equal(connected.relay.listed, true)
  assert.equal(desktopRoutes.size, 0, 'sponsored relay cannot carry desktop video')
  assert.equal(connected.addresses.length, 0)
  assert.equal(grants, 1)
  assert.equal(connected.configuredPort, 52488)
  assert.deepEqual(connected.ownAddresses, ['[2001:db8::2]:5833'])
  const removedAddress = await configure('removeAddress', '[2001:db8::2]:5833')
  assert.equal(removedAddress.ownAddresses, undefined)
  assert.equal(removedAddress.directEnabled, false)
  assert.deepEqual(controller.applies.at(-1).addresses, [])
  await configure('name', 'Office PC')
  await waitFor(() => listed()[0]?.name === 'Office PC', { label: 'profile rename' })
  await configure('discoverable', false)
  await waitFor(() => listed().length === 0, { label: 'unpublish host profile' })
  await configure('discoverable', true)
  await waitFor(() => listed().length === 1, { label: 'republish host profile' })
  const createPhone = async (kind, id = kind) => {
    const folder = path.join(root, 'phone-' + id)
    await mkdir(folder)
    const hosts = await HostStore.load(folder, () => {})
    const events = []
    let currentPort
    const client = new HostClient({
      key: await generateKeyPair(),
      hosts,
      client: {
        kind,
        version: '1.0.0',
        platform: { ios: 'iOS 18', android: 'Android 15', harmonyos: 'HarmonyOS 5' }[kind],
      },
      openMainPort: async () => {
        currentPort = createClientPort()
        return currentPort
      },
      name: () => kind + ' phone',
      networkCheckMs: null,
      changed: () => {},
      pairing: (_, state) => events.push(state),
      log: () => {},
      account: () => 'family',
      relay: {
        main: RELAY_URL,
        token: () => 'test-phone',
        openSocket: network.openSocket,
        fetchJson: network.fetchJson,
      },
      timeoutMs: 5000,
    })
    client.start()
    cleanups.push(() => client.stop())
    const port = () => waitFor(() => currentPort, { label: kind + ' session channel' })
    return { client, events, hosts, port }
  }
  const { client, events, hosts, port } = await createPhone('ios')
  const staleId = (await send('invite')).pairing.codeId
  delayCode = Promise.withResolvers()
  const late = send('shortCode', { codeId: staleId, confirmed: true })
  await assert.rejects(() => send('shortCode', { codeId: staleId, confirmed: true }), {
    code: 'session_busy',
  })
  await send('cancel', { codeId: staleId })
  assert.equal(minted[0].aborted, true)
  delayCode.resolve()
  await assert.rejects(late, { code: 'conflict' })
  assert.deepEqual(revoked, ['ABCD-2345'])
  delayCode = undefined
  const invite = await send('invite')
  const codeId = invite.pairing.codeId
  const copy = await send('copy', { codeId })
  assert.deepEqual(await send('display', { codeId }), copy)
  assert.equal(minted.length, 1)
  await assert.rejects(() => send('shortCode', { codeId }), { code: 'invalid_request' })
  await assert.rejects(() => send('display', { codeId: staleId }), { code: 'not_found' })
  const short = await send('shortCode', { codeId, confirmed: true })
  assert.equal(short.expiresAt, invite.pairing.expiresAt)
  assert.deepEqual(await send('shortCode', { codeId, confirmed: true }), short)
  assert.equal(minted.length, 2)
  assert.ok(!JSON.stringify([emitted, logs, await status()]).includes(short.code))
  assert.ok(!JSON.stringify([emitted, logs, await status()]).includes(copy.link))
  const payload = parsePairingLink(copy.link)
  assert.deepEqual(payload.addresses, [])
  assert.deepEqual(payload.relay.urls, [RELAY_URL])
  assert.equal(payload.relay.id, listed()[0].id)
  client.pair(1, payload, 'iPhone')
  const question = await waitFor(
    () => emitted.find(({ data }) => data.pairing?.state === 'confirm')?.data.pairing,
    { label: 'iOS relay pairing question' },
  )
  const phoneCode = await waitFor(() => events.find((event) => event.state === 'confirm'), {
    label: 'phone verification',
  })
  assert.equal(question.kind, 'ios')
  assert.deepEqual(revoked, ['ABCD-2345', 'GHJK-6789'])
  await assert.rejects(() => send('shortCode', { codeId, confirmed: true }), { code: 'conflict' })
  assert.equal(question.code, phoneCode.code)
  assert.equal(host.connections.length, 0)
  await send('answer', { codeId, requestId: question.requestId, accept: true })
  await waitFor(() => events.find((event) => event.state === 'added'), {
    label: 'paired via relay',
  })
  const paired = await status()
  assert.equal(paired.devices[0].kind, 'ios')
  assert.equal(paired.devices[0].model, 'iPhone')
  assert.ok(paired.devices[0].addedAt > 0)
  assert.deepEqual(await (await port()).call('projects.list'), FAKE_PROJECTS)
  const second = await createPhone('android')
  const discovery = await second.client.discover(null)
  assert.equal(discovery.state, 'ok')
  second.client.pairDiscovered(1, discovery.hosts[0].relayId, null, 'Pixel')
  const compare = await waitFor(() => second.events.find((event) => event.state === 'compare'), {
    label: 'device account request',
  })
  const ask = await waitFor(() => emitted.find(({ data }) => data.discovery)?.data.discovery, {
    label: 'host account request',
  })
  assert.equal(ask.kind, 'android')
  assert.equal(ask.code, compare.code)
  await assert.rejects(() => send('discovery', { requestId: ask.requestId + 1, accept: true }), {
    code: 'conflict',
  })
  const accepted = await send('discovery', { requestId: ask.requestId, accept: true })
  assert.equal(accepted.discovery.approved, true)
  assert.equal(accepted.devices.length, 1, 'both sides must confirm')
  second.client.matchPairing(1, true)
  await waitFor(() => second.events.find((event) => event.state === 'added'), {
    label: 'account pairing complete',
  })
  assert.equal((await status()).devices.length, 2)
  assert.equal((await status()).discovery, undefined)
  const confirmed = emitted.find(
    ({ data }) => data.discovery?.requestId === ask.requestId && data.discovery.deviceConfirmed,
  )
  assert.equal(confirmed?.data.discovery.approved, true, 'phone confirmation preserves approval')
  const added = emitted.filter(({ data }) => data.event === 'deviceJoined')
  assert.equal(added.length, 2)
  assert.equal(new Set(added.map(({ data }) => data.deviceId)).size, 2)
  assert.deepEqual(await (await second.port()).call('projects.list'), FAKE_PROJECTS)

  // Connect from the account list without minting an invitation. Only the approver can
  // withdraw while waiting for the joining phone to compare the six digits.
  const ios = await createPhone('ios', 'new-iphone')
  const available = await ios.client.discover(null)
  assert.equal(available.state, 'ok')
  const connect = async (id) => {
    const first = emitted.length
    ios.events.length = 0
    ios.client.pairDiscovered(id, available.hosts[0].relayId, null, 'iPhone 16')
    const device = await waitFor(() => ios.events.find((e) => e.state === 'compare'))
    const prompt = await waitFor(() => emitted.slice(first).find(({ data }) => data.discovery))
    const request = prompt.data.discovery
    assert.equal(request.kind, 'ios')
    assert.match(request.code, /^\d{6}$/)
    assert.equal(request.code, device.code)
    assert.equal(request.approved, false)
    const pending = await (await port()).call('remote.pendingDiscovery')
    assert.equal(pending.request.code, device.code)
    const { requestId } = request
    const desktop = (accept) => send('discovery', { requestId, accept })
    const other = async (peer, add) =>
      (await peer()).call('remote.answerDiscovery', {
        requestId: pending.requestId,
        add,
        name: 'New phone',
      })
    return { desktop, other, requestId }
  }
  const rejected = async () => {
    await waitFor(() => ios.events.at(-1)?.state === 'failed')
    assert.equal(ios.events.at(-1).reason, 'rejected')
    assert.equal(ios.hosts.list().length, 0)
    assert.equal((await status()).devices.length, 2)
  }
  const localApproval = await connect(1)
  assert.equal((await localApproval.desktop(true)).discovery.approved, true)
  await assert.rejects(() => localApproval.desktop(true), { code: 'conflict' })
  assert.equal(await localApproval.other(port, false), 'gone')
  assert.equal((await localApproval.desktop(false)).discovery, undefined)
  await rejected()

  const remoteApproval = await connect(2)
  assert.equal(await remoteApproval.other(port, true), null)
  assert.equal((await status()).discovery, undefined)
  await assert.rejects(() => remoteApproval.desktop(false), { code: 'conflict' })
  assert.equal(await remoteApproval.other(second.port, false), 'gone')
  assert.equal(await remoteApproval.other(port, false), null)
  await rejected()

  const phoneFirst = await connect(3)
  await assert.rejects(() => localApproval.desktop(true), { code: 'conflict' })
  ios.client.matchPairing(3, true)
  await waitFor(() =>
    emitted.some(
      ({ data }) =>
        data.discovery?.requestId === phoneFirst.requestId && data.discovery.deviceConfirmed,
    ),
  )
  assert.equal((await status()).devices.length, 2)
  await phoneFirst.desktop(true)
  assert.deepEqual(await (await ios.port()).call('projects.list'), FAKE_PROJECTS)
  const joined = await status()
  assert.equal(joined.discovery, undefined)
  assert.equal(joined.devices.length, 3)
  assert.equal(minted.length, 2)
  await send('revoke', {
    deviceId: joined.devices.find((device) => device.model === 'iPhone 16').id,
    confirmed: true,
    revision: joined.revision,
  })
  await ios.client.stop()

  // HarmonyOS tablets use the same mobile link, verification and session protocol.
  const tablet = await createPhone('harmonyos')
  const tabletId = (await send('invite')).pairing.codeId
  const qr = await send('display', { codeId: tabletId })
  tablet.client.pair(1, parsePairingLink(qr.link), 'MatePad')
  const matching = await waitFor(
    () =>
      emitted.find(
        ({ data }) => data.pairing?.codeId === tabletId && data.pairing.state === 'confirm',
      )?.data.pairing,
    { label: 'HarmonyOS approval' },
  )
  const shown = await waitFor(() => tablet.events.find((event) => event.state === 'confirm'), {
    label: 'HarmonyOS code',
  })
  assert.equal(matching.kind, 'harmonyos')
  assert.equal(matching.code, shown.code)
  await send('answer', { codeId: tabletId, requestId: matching.requestId, accept: true })
  const tabletPort = await tablet.port()
  assert.deepEqual(await tabletPort.call('projects.list'), FAKE_PROJECTS)
  await assert.rejects(() => tabletPort.call('terminals.list', {}), {
    code: 'terminal_not_allowed',
  })
  const allDevices = await status()
  const pad = allDevices.devices.find((d) => d.kind === 'harmonyos')
  assert.equal(pad.model, 'MatePad')
  assert.equal(pad.online, true)
  const afterRevoke = await send('revoke', {
    deviceId: pad.id,
    confirmed: true,
    revision: allDevices.revision,
  })
  assert.equal(afterRevoke.devices.length, 2)
  await waitFor(() => host.connections.find((c) => c.device.id === pad.id)?.closed, {
    label: 'tablet channel revoked',
  })
  await tablet.client.stop()
  await send('measure')
  await configure('addRelay', ownUrl + '#key=' + ownKey)
  await waitFor(() => own.hosts.size === 1, { label: 'self-hosted control connection' })
  await waitFor(() => desktopRoutes.size === 1, {
    label: 'private relay permits separate sharing approval',
  })
  const withOwn = await status()
  const ownSlot = withOwn.relay.pools.find(({ slot }) => slot.startsWith('own:')).slot
  const editRelay = (params) =>
    configure('updateRelay', { id: ownSlot.slice(4), address: ownUrl, name: 'Studio', ...params })
  const renamed = await editRelay({ key: null })
  const privateRoute = renamed.relay.pools.find(({ slot }) => slot === ownSlot)
  assert.equal(privateRoute.name, 'Studio')
  assert.equal(privateRoute.url, ownUrl)
  assert.equal(privateRoute.pinned, false)
  assertNoSecrets(renamed, [ownKey])
  await assert.rejects(editRelay({ address: 'https://other.example.org' }), {
    code: 'auth_required',
  })
  await assert.rejects(editRelay({ name: 'a'.repeat(65) }), { code: 'invalid_request' })
  await assert.rejects(editRelay({ address: 'https://user@other.example.org' }), {
    code: 'invalid_request',
  })
  await assert.rejects(editRelay({ key: 'access-denied-example' }), { code: 'relay_key_refused' })
  await assert.rejects(editRelay({ key: 'access-denied-#-example' }), { code: 'relay_key_refused' })
  await assert.rejects(editRelay({ address: 'http://other.example.org', key: ownKey }), {
    code: 'relay_http',
  })
  await assert.rejects(editRelay({ key: 'https://other.example.org/#key=' + ownKey }), {
    code: 'invalid_request',
  })
  await assert.rejects(configure('addRelay', ownUrl + '#key=' + ownKey), {
    code: 'relay_duplicate',
  })
  assert.equal(settings.snapshot().remote.ownRelays[0].url, ownUrl)
  assertNoSecrets(await editRelay({ key: ownKey, name: null }), [ownKey])
  assert.equal(main.hosts.size, 1)
  await assert.rejects(() => configure('move', 'own:bad/slot', 'official'), {
    code: 'invalid_request',
  })
  await assert.rejects(() => configure('move', ownSlot, ownSlot), { code: 'conflict' })
  // A new private relay is inserted just before the sponsored pool. Drop it
  // across both cloud rows and back, preserving the untouched rows' order.
  assert.deepEqual(
    withOwn.relay.pools.map(({ slot }) => slot),
    [ownSlot, 'community', 'official'],
  )
  const movedDown = await configure('move', 'official', ownSlot)
  assert.deepEqual(
    movedDown.relay.pools.map(({ slot }) => slot),
    ['community', 'official', ownSlot],
  )
  const dragged = await configure('move', 'community', ownSlot)
  assert.deepEqual(
    dragged.relay.pools.map(({ slot }) => slot),
    [ownSlot, 'community', 'official'],
  )
  assert.equal(own.hosts.size, 1)
  assert.equal(main.hosts.size, 1)
  const disk = await readFile(path.join(profile, 'settings.json'), 'utf8')
  assertNoSecrets(disk, [credential, refusedCredential, ownKey])
  const restored = new LiveSettings(profile, 'en')
  await restored.load()
  assert.equal(restored.snapshot().remote.name, 'Office PC')
  await settings.mutate((current) => ({
    ...current,
    remote: { ...current.remote, autoUpdateSshDaemons: true },
  }))
  const updated = new LiveSettings(profile, 'en')
  await updated.load()
  assert.equal(updated.snapshot().remote.autoUpdateSshDaemons, true)
  assert.equal(updated.snapshot().remote.enabled, true, 'remote access stays on across launches')
  assert.equal(restored.snapshot().remote.direct.enabled, false)
  assert.equal(restored.snapshot().remote.direct.port, 52488)
  assert.equal(restored.snapshot().remote.enabled, true)
  assert.deepEqual(restored.snapshot().remote.relayOrder, settings.snapshot().remote.relayOrder)
  await configure('removeRelay', ownSlot.slice(4))
  await waitFor(() => own.hosts.size === 0, { label: 'remove self-hosted relay' })
  await assert.rejects(() => configure('move', ownSlot, 'official'), { code: 'conflict' })
  assert.equal(desktopRoutes.size, 0, 'removing the only video route revokes sharing')
  assert.equal(existsSync(path.join(profile, 'remote', 'relay-access-key.json')), false)
  // On a deliberate change, the last cloud connection must deliver the new
  // route to an already paired phone before the relay is disconnected.
  await configure('pool', false, 'official')
  await configure('pool', false, 'community')
  await waitFor(() => main.hosts.size === 0, { label: 'last cloud pool retired' })
  await waitFor(() => !hosts.list()[0].relay, { label: 'phone received relay removal' })
  await configure('pool', true, 'community')
  await waitFor(() => main.hosts.size === 1, { label: 'resume sponsored relay' })
  pending = Promise.withResolvers()
  await send('retryRelay')
  assert.equal(grants, 3)
  await settings.mutate((before) => ({ ...before, cloud: { enabled: false } }))
  pending.resolve()
  await waitFor(() => main.hosts.size === 0, { label: 'cloud disable disconnects sockets' })
  assert.equal((await status()).relay.issue, 'cloud_disabled')
  await assert.rejects(() => send('invite'), { code: 'host_start_failed' })
  // A LAN invite opened before cloud authorization completes must gain the
  // relay without replacing the secret or extending the original deadline.
  await configure('direct', true)
  pending = Promise.withResolvers()
  await settings.mutate((before) => ({ ...before, cloud: { enabled: true } }))
  const local = (await send('invite')).pairing
  const lan = await send('display', { codeId: local.codeId })
  const near = parsePairingLink(lan.link)
  assert.equal(near.addresses.length, 1)
  assert.ok(!near.relay)
  pending.resolve()
  await waitFor(() => main.hosts.size === 1, { label: 'resume current account' })
  const remote = await send('display', { codeId: local.codeId })
  assert.equal(remote.expiresAt, lan.expiresAt)
  assert.ok(remote.linkRevision > lan.linkRevision)
  assert.equal(lan.browsers, undefined)
  assert.equal(remote.browsers[0].kind, 'hosted')
  assert.equal(remote.browsers[0].origin, 'https://app.kettu.sh')
  await assert.rejects(
    () =>
      send('display', { codeId: local.codeId, linkRevision: lan.linkRevision, browserIndex: 0 }),
    { code: 'conflict' },
  )
  const hosted = await send('display', {
    codeId: local.codeId,
    linkRevision: remote.linkRevision,
    browserIndex: 0,
  })
  assert.equal(hosted.link.startsWith('https://app.kettu.sh/pair#'), true)
  assert.equal(new URL(hosted.link).hash === new URL(remote.link).hash, true)
  const far = parsePairingLink(remote.link)
  assert.equal(far.relay.id, payload.relay.id)
  assert.ok(Buffer.from(far.secret).equals(near.secret))
  assert.ok(!JSON.stringify(emitted).includes(remote.link))
  pending = null
  accountId = 'other'
  for (const fn of listeners) fn()
  await waitFor(() => main.hosts.size === 0, { label: 'account switch revokes old grant' })
  assert.equal((await status()).relay.issue, 'account_changed')
  assert.equal((await status()).pairing.state, 'void')
  await send('stop')
  assert.equal(listeners.size, 0)
  assert.equal(settings.snapshot().remote.enabled, false, 'turning remote access off persists')
  // A 4401 during the initial sign-in must retire the refused credential and
  // get a new one without requiring the user to switch the pool off and on.
  accountId = 'family'
  await configure('direct', false)
  const beforeRefresh = grants
  rejectNextGrant = true
  await send('start', { confirmed: true })
  await waitFor(() => main.hosts.size === 1, { label: 'automatic refresh after relay refusal' })
  assert.equal(grants, beforeRefresh + 2)
  assert.ok(emitted.some(({ data }) => data.relay?.issue === 'unauthorized'))
  const refreshed = await status()
  assert.equal(refreshed.relay.issue, undefined)
  assert.equal(refreshed.relay.pools[0].state, 'connected')
  await send('stop')
  await waitFor(() => main.hosts.size === 0, { label: 'stop refreshed credential' })
  // A premium-only deployment can have exclusively pinned IP regions. Clients
  // must resolve their own trusted list, never receive the bare IP as a URL.
  entitled = true
  await configure('pool', true, 'official')
  await configure('pool', false, 'community')
  await send('start', { confirmed: true })
  await waitFor(
    () =>
      emitted.some(({ data }) =>
        data.relay?.pools.some(
          (pool) => pool.slot === 'official' && pool.state === 'awaiting_regions',
        ),
      ),
    { label: 'waiting for premium list' },
  )
  assert.equal(main.hosts.size, 0)
  assert.equal(premium.hosts.size, 0)
  await assert.rejects(() => send('invite'), { code: 'host_start_failed' })
  await send('measure')
  await waitFor(() => premium.hosts.size === 1, { label: 'pinned premium registration' })
  await waitFor(() => desktopRoutes.size === 1, {
    label: 'verified premium route permits sharing approval',
  })
  assert.ok([...network.pins.values()].includes(region.pin))
  assert.equal(main.hosts.size, 0)
  const premiumPool = (await status()).relay.pools.find(({ slot }) => slot === 'official')
  assert.equal(premiumPool.connected, 1)
  assert.equal(premiumPool.nodes[0].name, region.name)
  assert.equal(measured, 1)
  const paid = (await send('invite')).pairing
  const paidLink = await send('display', { codeId: paid.codeId })
  const route = parsePairingLink(paidLink.link).relay
  assert.deepEqual(route.groups, ['official'])
  assert.deepEqual(route.urls, [])
  assert.deepEqual(route.policy.order, ['official'])
  await configure('pool', true, 'community')
  await waitFor(() => main.hosts.size === 1, { label: 'both pools active' })
  assert.equal((await status()).pairing.state, 'void')
  await configure('move', -1, 'official')
  const both = (await send('invite')).pairing
  const bothLink = await send('display', { codeId: both.codeId })
  const combined = parsePairingLink(bothLink.link).relay
  assert.deepEqual(combined.policy.order, ['official', 'community'])
  assert.deepEqual(combined.urls, [RELAY_URL])
  await configure('addRelay', ownUrl + '#key=' + ownKey)
  await waitFor(() => own.hosts.size === 1, { label: 'private relay reconnected' })
  const privateId = settings.snapshot().remote.ownRelays[0].id
  const decrypt = cipher.decrypt
  cipher.decrypt = makeTestCipher({ failDecrypt: true }).decrypt
  await assert.rejects(() => configure('removeRelay', privateId), { code: 'request_failed' })
  cipher.decrypt = decrypt
  assert.equal(own.hosts.size, 0)
  assert.equal(settings.snapshot().remote.ownRelays.length, 0)
  assert.ok((await status()).relay.pools.every(({ slot }) => !slot.startsWith('own:')))
  assert.equal(premium.hosts.size, 1)
  assert.equal(main.hosts.size, 1)
  assert.equal(desktopRoutes.size, 1)

  // Teardown must stop accepting relay connections before an in-flight
  // probe settles. A late successful probe cannot restore a removed route.
  probe = { started: false, done: Promise.withResolvers() }
  const adding = assert.rejects(configure('addRelay', ownUrl + '#key=' + ownKey), {
    code: 'session_closed',
  })
  const server = controller.current.options.server
  const stop = server.stop.bind(server)
  let stoppedReason
  server.stop = async (reason) => {
    await stop(reason)
    stoppedReason = reason
  }
  let closing
  try {
    await waitFor(() => probe.started, { label: 'private relay probe started' })
    failFlush = true
    closing = assert.rejects(service.close(), /region cache flush failed/)
    assert.equal(
      desktopRoutes.size,
      0,
      'closing the service detaches the native router immediately',
    )
    await waitFor(() => premium.hosts.size === 0 && main.hosts.size === 0, {
      label: 'close relay connections while probing',
    })
  } finally {
    probe.done.resolve({ ok: true })
    await Promise.all([adding, closing])
  }
  assert.equal(stoppedReason, 'stopping', 'the server must still stop when the region cache fails')
  assert.equal(settings.snapshot().remote.ownRelays.length, 0)
  assertNoSecrets(
    [emitted, logs],
    [
      credential,
      refusedCredential,
      ownKey,
      copy.link,
      copy.link.split('#')[1],
      paidLink.link,
      bothLink.link,
      qr.link,
    ],
  )
}

async function verifyLoopbackPairing(deps, root, cleanups) {
  const {
    HostingService,
    LiveSettings,
    DirectListener,
    connectTransport,
    HostClient,
    HostStore,
    generateKeyPair,
    parsePairingLink,
  } = deps
  const profile = path.join(root, 'direct-host')
  const phone = path.join(root, 'direct-mobile')
  await Promise.all([mkdir(profile), mkdir(phone)])
  const webRoot = path.join(root, 'test-client')
  await mkdir(path.join(webRoot, 'assets'), { recursive: true })
  await writeFile(path.join(webRoot, 'index.html'), 'test client')
  await writeFile(path.join(webRoot, 'assets', 'entry.js'), '// application')
  await writeFile(path.join(webRoot, 'host.cjs'), 'not a web asset')
  const settings = new LiveSettings(profile, 'en')
  await settings.load()
  let binding
  let created = 0
  const emitted = []
  const logs = []
  const host = createFakeAgentHost()
  const service = new HostingService(createCtx(profile, emitted), host.host, {
    settings,
    prepareSettings: () => (binding ??= settings.bind(async () => {})),
    webRoot,
    probeListeningPorts: async () => [
      { host: '127.0.0.1', port: 3409, process: 'Preview' },
      { host: '::1', port: 3410 },
      { host: '127.0.0.1', port: 3409 },
      { host: '192.0.2.2', port: 3411 },
      { host: '127.0.0.1', port: 70000 },
    ],
    cipher: makeTestCipher(),
    systemName: async () => 'Test OS',
    writeLog: (...args) => logs.push(args),
    createListener(options) {
      created++
      // Bind an OS-selected port to loopback only. A synthetic private interface
      // is advertised, and the client maps that single address back to loopback.
      const listener = new DirectListener({
        ...options,
        host: '127.0.0.1',
        interfaces: () => ({ lan: [{ internal: false, address: '192.168.2.7' }] }),
      })
      return {
        get status() {
          return listener.status
        },
        apply: (direct) => listener.apply({ ...direct, port: 0 }),
        stop: () => listener.stop(),
      }
    },
  })
  cleanups.push(() => service.close())
  let token = 0
  const send = (action, params = {}) => service.handle(0, ++token, { action, ...params })
  assert.equal((await send('status')).enabled, false)
  assert.equal(binding, undefined)
  assert.equal(created, 0)
  const started = await send('start', { confirmed: true })
  assert.equal(started.state, 'listening')
  assert.equal(created, 1)
  assert.ok(binding)
  assert.deepEqual(started.addresses, ['192.168.2.7:' + started.port])
  const page = (route, opts) =>
    globalThis.fetch('http://127.0.0.1:' + started.port + route, {
      signal: AbortSignal.timeout(3000),
      ...opts,
    })
  assert.equal(started.webEnabled, false)
  assert.equal(started.webAvailable, true)
  await assert.rejects(() => page('/'), { name: 'TypeError' })
  const web = (enabled, revision) => send('directWeb', { enabled, confirmed: true, revision })
  await assert.rejects(() => send('directWeb', { enabled: true, revision: started.revision }), {
    code: 'invalid_request',
  })
  await assert.rejects(() => web(true, 1), { code: 'conflict' })
  const on = await web(true, (await send('status')).revision)
  assert.equal(on.webEnabled, true)
  assert.equal(settings.snapshot().remote.direct.web, true)
  const landing = await page('/pair')
  assert.equal(landing.status, 200)
  assert.match(landing.headers.get('content-security-policy'), /frame-ancestors 'none'/)
  assert.equal(await landing.text(), 'test client')
  assert.equal(await (await page('/assets/entry.js')).text(), '// application')
  assert.equal((await page('/assets/missing.js')).status, 404)
  assert.equal((await page('/', { method: 'POST' })).status, 405)
  assert.equal((await page('/host.cjs')).status, 404)
  assert.equal((await page('/frame/unknown')).status, 404)
  assert.equal((await web(false, (await send('status')).revision)).webEnabled, false)
  assert.equal(settings.snapshot().remote.direct.web, false)
  await assert.rejects(() => page('/'), { name: 'TypeError' })
  assert.equal((await web(true, (await send('status')).revision)).webEnabled, true)
  assert.equal(settings.snapshot().remote.direct.web, true)
  const { pairing } = await send('invite')
  await assert.rejects(() => send('shortCode', { codeId: pairing.codeId, confirmed: true }), {
    code: 'operation_restricted',
  })
  const link = await send('display', { codeId: pairing.codeId })
  const payload = parsePairingLink(link.link)
  assert.equal(payload.relay, undefined)
  assert.equal(link.browsers.length, 1)
  assert.equal(link.browsers[0].kind, 'direct')
  assert.equal(link.browsers[0].label, '192.168.2.7:' + started.port)
  const selectBrowser = { codeId: pairing.codeId, linkRevision: link.linkRevision, browserIndex: 0 }
  const browser = await send('display', selectBrowser)
  assert.equal(browser.link.startsWith('http://192.168.2.7:' + started.port + '/pair#'), true)
  assert.equal(new URL(browser.link).hash === new URL(link.link).hash, true)
  assert.equal((await send('copy', selectBrowser)).link === browser.link, true)
  assert.equal(JSON.stringify(emitted).includes(browser.link), false)
  await assert.rejects(() => send('display', { ...selectBrowser, browserIndex: 2 }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    () => send('display', { ...selectBrowser, origin: 'https://elsewhere.invalid' }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () => send('copy', { ...selectBrowser, linkRevision: link.linkRevision + 1 }),
    { code: 'conflict' },
  )
  await verifyShortCodeApi(deps.AccountService, profile, link)
  const events = []
  const local = { host: '127.0.0.1', port: started.port }
  const client = new HostClient({
    key: await generateKeyPair(),
    hosts: await HostStore.load(phone, () => {}),
    client: { kind: 'android', version: '1.0.0', platform: 'Android' },
    name: () => 'Test phone',
    networkCheckMs: null,
    timeoutMs: 5000,
    changed: () => {},
    log: () => {},
    connect: (address, signal) => {
      assert.deepEqual(address, { host: '192.168.2.7', port: started.port })
      return connectTransport(local, signal)
    },
    pairing: (_, state) => events.push(state),
  })
  client.start()
  cleanups.push(() => client.stop())
  client.pair(1, payload, 'Android phone')
  const asked = await waitFor(
    () => emitted.find(({ data }) => data.pairing?.state === 'confirm')?.data.pairing,
    { label: 'loopback host question' },
  )
  const compared = await waitFor(() => events.find((event) => event.state === 'confirm'), {
    label: 'loopback mobile question',
  })
  assert.match(asked.code, /^\d{6}$/)
  assert.equal(asked.code, compared.code)
  assert.equal(host.connections.length, 0)
  client.closePairing(1)
  await waitFor(
    () =>
      emitted.some(
        ({ data }) =>
          data.pairing?.state === 'waiting' &&
          data.pairing.codeId === asked.codeId &&
          data.pairing.linkRevision > link.linkRevision,
      ),
    { label: 'release after disconnect' },
  )
  events.length = 0
  client.pair(2, payload, 'Android phone')
  const next = await waitFor(
    () =>
      emitted.find(
        ({ data }) =>
          data.pairing?.state === 'confirm' && data.pairing.requestId !== asked.requestId,
      )?.data.pairing,
    { label: 'second handshake with the same QR' },
  )
  const phoneQuestion = await waitFor(() => events.find((event) => event.state === 'confirm'), {
    label: 'second phone verification',
  })
  assert.equal(next.codeId, asked.codeId)
  assert.equal(next.code, phoneQuestion.code)
  await assert.rejects(
    () => send('answer', { codeId: asked.codeId, requestId: asked.requestId, accept: true }),
    { code: 'conflict' },
  )
  assert.equal(host.connections.length, 0)
  const answer = await send('answer', {
    codeId: next.codeId,
    requestId: next.requestId,
    accept: true,
  })
  assert.equal(answer.pairing.approved, true)
  await assert.rejects(
    () => send('answer', { codeId: next.codeId, requestId: next.requestId, accept: true }),
    {
      code: 'conflict',
    },
  )
  await waitFor(() => events.find((event) => event.state === 'added'), {
    label: 'loopback pair success',
  })
  await waitFor(() => host.connections.length === 1, {
    label: 'loopback agent port after approval',
  })
  const active = await send('status')
  assert.ok(active.devices[0].online)
  assert.equal(active.devices[0].kind, 'android')
  assert.equal(active.sessions?.length, 1)
  assert.equal(active.sessions[0].device, active.devices[0].id)
  assert.ok(active.sessions[0].via === 'lan-direct' || active.sessions[0].via === 'direct')
  const measured = await send('measure')
  assert.equal(measured.sessions?.length, 1)
  const deviceId = active.devices[0].id
  assert.equal(active.devices[0].name, 'Test phone')
  const nameChange = { deviceId, revision: measured.revision, name: 'Renamed phone' }
  for (const name of ['', 'A'.repeat(65), 'broken\rvalue', '-----BEGIN KEY-----']) {
    await assert.rejects(() => send('renameDevice', { ...nameChange, name }), {
      code: 'invalid_request',
    })
  }
  await assert.rejects(() => send('renameDevice', { ...nameChange, revision: 1 }), {
    code: 'conflict',
  })
  const renamed = await send('renameDevice', nameChange)
  assert.equal(renamed.devices[0].name, 'Renamed phone')
  const eventsView = await send('deviceActivity', { deviceId })
  assert.equal(eventsView.deviceId, deviceId)
  assert.ok(
    eventsView.events.some(
      (e) =>
        e.kind === 'renamed' &&
        e.from === 'Test phone' &&
        e.to === 'Renamed phone' &&
        e.by === 'owner',
    ),
  )
  assert.ok(eventsView.events.some((e) => e.kind === 'paired'))
  assert.ok(
    eventsView.events.every((event) => !('projectPath' in event) && !('sessionId' in event)),
  )
  await verifyHostedData({ send, profile, root, client, emitted, deps })
  const beforeDisconnect = await send('status')
  await assert.rejects(
    () => send('disconnectDevice', { deviceId, revision: beforeDisconnect.revision }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      send('disconnectDevice', {
        deviceId,
        revision: beforeDisconnect.revision - 1,
        confirmed: true,
      }),
    { code: 'conflict' },
  )
  await assert.rejects(
    () =>
      send('disconnectDevice', {
        deviceId: UNKNOWN_DEVICE_ID,
        revision: beforeDisconnect.revision,
        confirmed: true,
      }),
    { code: 'not_found' },
  )
  const disconnected = await send('disconnectDevice', {
    deviceId,
    revision: beforeDisconnect.revision,
    confirmed: true,
  })
  assert.equal(disconnected.devices[0].online, false)
  assert.equal(disconnected.sessions, undefined)
  const stopped = await send('stop')
  assert.equal(stopped.data, undefined)
  await assert.rejects(() => send('answerInbox', { requestId: 1, accept: true }), {
    code: 'session_not_started',
  })
  assert.equal(stopped.enabled, false)
  assert.equal(stopped.devices.length, 1)
  assert.equal(stopped.devices[0].online, false)
  await client.stop()
  await assert.rejects(() => connectTransport(local, AbortSignal.timeout(3000)), {
    code: 'ECONNREFUSED',
  })
  await assert.rejects(() => send('reset', { revision: stopped.revision, confirmed: true }), {
    code: 'session_not_started',
  })
  const changedOffline = await send('renameDevice', {
    deviceId,
    revision: stopped.revision,
    name: 'Offline rename',
  })
  assert.equal(changedOffline.devices[0].name, 'Offline rename')
  const stored = await send('deviceActivity', { deviceId })
  assert.ok(stored.events.some((e) => e.kind === 'renamed' && e.to === 'Offline rename'))
  const identityPath = path.join(profile, 'remote', 'identity.json')
  const outgoingPath = path.join(profile, 'remote', 'device-key.json')
  const before = await readFile(identityPath)
  await writeFile(outgoingPath, 'independent outgoing device', { flag: 'wx' })
  const reopened = await send('start', { confirmed: true })
  assert.equal(reopened.devices[0].name, 'Offline rename')
  assert.equal(reopened.webEnabled, true)
  assert.equal(
    await (
      await globalThis.fetch('http://127.0.0.1:' + reopened.port + '/', {
        signal: AbortSignal.timeout(3000),
      })
    ).text(),
    'test client',
  )
  await assert.rejects(() => send('reset', { revision: reopened.revision }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    () => send('reset', { revision: changedOffline.revision, confirmed: true }),
    { code: 'conflict' },
  )
  assert.ok(before.equals(await readFile(identityPath)))
  const ready = await send('status')
  const reset = await send('reset', { revision: ready.revision, confirmed: true })
  assert.equal(reset.enabled, true)
  assert.deepEqual(reset.devices, [])
  assert.ok(!(await readFile(identityPath)).equals(before))
  assert.equal(await readFile(outgoingPath, 'utf8'), 'independent outgoing device')
  assert.ok((await readFile(path.join(profile, 'remote', 'relay-key.json'))).length > 0)
  await assert.rejects(() => send('deviceActivity', { deviceId }), { code: 'not_found' })
  assert.deepEqual((await send('stop')).devices, [])
  assertNoSecrets([emitted, logs], [link.link.split('#')[1]])
}

async function verifyHostedData({ send, profile, root, client, emitted, deps }) {
  const configure = (field, value) => send('configure', { field, value, confirmed: true })
  const dir = path.join(root, 'drop')
  const other = path.join(root, 'other')
  await Promise.all([mkdir(dir), mkdir(other)])
  for (const [field, value] of [
    ['inboxDir', 'relative'],
    ['inboxDir', dir + path.sep + '..'],
    ['inboxDir', path.join(root, 'missing')],
    ['inboxConfirm', 'true'],
    ['allowLanForwards', 1],
    ['inboxMinFree', -1],
    ['inboxMinFree', 2 ** 41],
  ])
    await assert.rejects(() => configure(field, value), { code: 'invalid_request' })
  await configure('inboxDir', dir)
  await configure('inboxConfirm', true)
  await configure('inboxMinFree', 2 ** 28)
  await assert.rejects(() => send('refreshPorts', { host: 'external' }), {
    code: 'unexpected_field',
  })
  assert.deepEqual((await send('refreshPorts')).data.ports, [
    { port: 3409, process: 'Preview' },
    { port: 3410 },
  ])
  await configure('allowUserForwards', false)
  await assert.rejects(() => send('refreshPorts'), { code: 'operation_restricted' })
  const initial = await send('status')
  assert.equal(initial.data.ports, undefined)
  assert.equal(initial.data.directory, dir)
  assert.equal(initial.inboxCustomDir, true)
  assert.equal(initial.allowUserForwards, false)
  assert.equal(initial.allowLanForwards, false)
  assert.deepEqual(initial.data.active, [])
  await assert.rejects(() => send('disconnectForwards', { revision: initial.revision }), {
    code: 'invalid_request',
  })
  const current = await send('status')
  await assert.rejects(
    () => send('disconnectForwards', { revision: initial.revision, confirmed: true }),
    { code: 'conflict' },
  )
  assert.deepEqual(
    (await send('disconnectForwards', { revision: current.revision, confirmed: true })).data.active,
    [],
  )
  const reopened = new deps.LiveSettings(profile, 'en')
  await reopened.load()
  const remote = reopened.snapshot().remote
  assert.equal(remote.allowUserForwards, false)
  assert.deepEqual(remote.inbox, { dir, requireConfirm: true, minFreeBytes: 2 ** 28 })
  const bytes = Buffer.from('paired test device')
  const transfer = (filename) =>
    deps.sendBytesToInbox(client.openDataStream.bind(client), client.list()[0].id, bytes, {
      filename,
    })
  const question = (filename) =>
    waitFor(
      () =>
        emitted.find(({ data }) => data.data?.pending?.filename === filename)?.data.data.pending,
      { label: 'inbox offer ' + filename },
    )
  const decline = assert.rejects(transfer('move.txt'), { code: 'declined' })
  const old = await question('move.txt')
  await configure('inboxDir', other)
  await decline
  await assert.rejects(() => send('answerInbox', { requestId: old.id, accept: true }), {
    code: 'conflict',
  })
  assert.equal(existsSync(path.join(dir, 'move.txt')), false)
  const receive = transfer('received.txt')
  const pending = await question('received.txt')
  assert.equal(pending.size, bytes.byteLength)
  assert.equal(existsSync(path.join(other, 'received.txt')), false)
  await send('answerInbox', { requestId: pending.id, accept: true })
  assert.equal((await receive).bytesWritten, bytes.length)
  assert.deepEqual(await readFile(path.join(other, 'received.txt')), bytes)
  const after = await send('status')
  assert.equal(after.data.recent.verified, true)
  assert.equal(after.data.recent.filename, 'received.txt')
  assert.equal(after.data.pending, undefined)

  // Sender cancelling an in-flight inbox offer withdraws the pending confirmation prompt immediately.
  const cancelController = new AbortController()
  const cancelledTransfer = assert.rejects(
    deps.sendBytesToInbox(client.openDataStream.bind(client), client.list()[0].id, bytes, {
      filename: 'cancelled.txt',
      signal: cancelController.signal,
    }),
  )
  const cancelledPending = await question('cancelled.txt')
  assert.equal(cancelledPending.filename, 'cancelled.txt')
  cancelController.abort()
  await cancelledTransfer
  await waitFor(() => emitted.at(-1)?.data?.data?.pending === undefined, {
    label: 'inbox offer withdrawal after sender cancel',
  })
  assert.equal((await send('status')).data.pending, undefined)
  assert.equal(existsSync(path.join(other, 'cancelled.txt')), false)

  // core:file-transfer push-file into inbox shares the same receive confirmation flow.
  if (deps.pushFileToHost) {
    const pushSrc = path.join(root, 'push-source.txt')
    const pushBytes = Buffer.from('pushed over core:file-transfer')
    await writeFile(pushSrc, pushBytes)
    const pushPromise = deps.pushFileToHost(
      client.openDataStream.bind(client),
      client.list()[0].id,
      pushSrc,
      { filename: 'pushed.txt' },
    )
    const pushedPending = await question('pushed.txt')
    assert.equal(pushedPending.size, pushBytes.byteLength)
    assert.equal(existsSync(path.join(other, 'pushed.txt')), false)
    await send('answerInbox', { requestId: pushedPending.id, accept: true })
    const pushDone = await pushPromise
    assert.equal(pushDone.bytesWritten, pushBytes.byteLength)
    assert.deepEqual(await readFile(path.join(other, 'pushed.txt')), pushBytes)
    assert.equal((await send('status')).data.pending, undefined)
  }

  const reset = await configure('inboxDir', null)
  assert.equal(reset.inboxCustomDir, false)
  assert.notEqual(reset.data.directory, other)
}

async function verifyShortCodeApi(AccountService, profile, invite) {
  let enabled = false
  const calls = []
  const code = 'K7M9-P4X2'
  class TestAccount extends AccountService {
    async request(url, init) {
      const { origin, pathname } = new URL(url)
      const body = JSON.parse(init.body)
      calls.push({
        origin,
        pathname,
        method: init.method,
        redirect: init.redirect,
        ok: pathname.endsWith('/revoke')
          ? body.code === code && Object.keys(body).length === 1
          : body.link === invite.link && body.expiresAt === invite.expiresAt,
      })
      return Response.json({ code: 'k7m9p4x2', expiresAt: invite.expiresAt })
    }
  }
  const account = new TestAccount({ ...createCtx(profile, []), cloud: () => enabled })
  try {
    const issue = () =>
      account.issuePairingCode(invite.link, invite.expiresAt, new AbortController().signal)
    await assert.rejects(issue, { code: 'operation_restricted' })
    assert.equal(calls.length, 0)
    enabled = true
    const result = await issue()
    assert.ok(result?.code === code)
    assert.equal(result.expiresAt, invite.expiresAt)
    await account.revokePairingCode(result.code)
    assert.deepEqual(
      calls,
      ['/api/v1/pairing-codes', '/api/v1/pairing-codes/revoke'].map((pathname) => ({
        origin: 'https://www.kettu.sh',
        pathname,
        method: 'POST',
        redirect: 'error',
        ok: true,
      })),
    )
  } finally {
    await account.close()
  }
}

function makeVapidPair() {
  const ecdh = createECDH('prime256v1')
  ecdh.generateKeys()
  const raw = ecdh.getPrivateKey()
  const priv = Buffer.alloc(32)
  raw.copy(priv, 32 - raw.length)
  return {
    publicKey: ecdh.getPublicKey().toString('base64url'),
    privateKey: priv.toString('base64url'),
  }
}

function makeWebPushSubscription(endpoint, vapid = makeVapidPair()) {
  const ecdh = createECDH('prime256v1')
  ecdh.generateKeys()
  return {
    endpoint,
    p256dh: ecdh.getPublicKey().toString('base64url'),
    auth: randomBytes(16).toString('base64url'),
    vapid,
  }
}

function createPortBridge() {
  let listener = null
  let closed = null
  const pending = new Map()
  const events = []
  let nextId = 1
  const port = {
    send(payload) {
      if (
        payload &&
        typeof payload === 'object' &&
        (payload.type === 'response' || payload.type === 'error') &&
        typeof payload.id === 'number'
      ) {
        const entry = pending.get(payload.id)
        if (entry) {
          pending.delete(payload.id)
          entry.resolve(payload)
          return
        }
      }
      events.push(payload)
    },
    onMessage(cb) {
      listener = cb
    },
    onClose(cb) {
      closed = cb
    },
    close() {
      listener = null
      const notify = closed
      closed = null
      notify?.()
      for (const entry of pending.values()) {
        entry.reject(new Error('port closed'))
      }
      pending.clear()
    },
  }
  return {
    port,
    events,
    sendRaw(message) {
      assert.ok(listener, 'port must be connected before sending raw message')
      listener(message)
    },
    async call(method, params) {
      assert.ok(listener, 'port must be connected before calling ' + method)
      const id = nextId++
      const reply = new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject })
      })
      listener({ type: 'request', id, method, params })
      return reply
    },
  }
}

async function verifyWebPushAndAdmin(deps, root, cleanups) {
  const {
    HostingService,
    HostingNotificationFeed,
    LiveSettings,
    HostClient,
    HostStore,
    DirectListener,
    connectTransport,
    generateKeyPair,
    parsePairingLink,
  } = deps
  const cipher = makeTestCipher()

  // 1. Disabling direct.web succeeds even when webRoot is absent; enabling it still rejects.
  {
    const profile = path.join(root, 'web-absent-host')
    await mkdir(profile, { recursive: true })
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    await settings.mutate((current) => ({
      ...current,
      remote: {
        ...current.remote,
        direct: { ...current.remote.direct, web: true },
      },
    }))
    const emitted = []
    const host = createFakeAgentHost()
    const service = new HostingService(createCtx(profile, emitted), host.host, {
      settings,
      cipher,
      createListener: createMockListenerFactory({ applies: [], stops: 0 }),
    })
    cleanups.push(() => service.close())
    let token = 1
    const send = (action, extra = {}) => service.handle(0, ++token, { action, ...extra })
    const started = await send('start', { confirmed: true, port: 56110 })
    assert.equal(started.webAvailable, false)
    assert.equal(started.webEnabled, false)
    await assert.rejects(
      () => send('directWeb', { enabled: true, confirmed: true, revision: started.revision }),
      { code: 'operation_restricted' },
    )
    const disabled = await send('directWeb', {
      enabled: false,
      confirmed: true,
      revision: (await send('status')).revision,
    })
    assert.equal(disabled.webEnabled, false)
    assert.equal(settings.snapshot().remote.direct.web, false)
    await service.close()
  }

  // 2. Default GPUI desktop: Web Push end-to-end + desktop HostAdmin lockouts.
  {
    const profile = path.join(root, 'web-push-desktop-host')
    const webClientDir = path.join(root, 'web-push-client')
    await mkdir(profile, { recursive: true })
    await mkdir(webClientDir, { recursive: true })
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    // Even if settings.json sets webRemoteAdmin: true, desktop HostingService never honors it.
    await settings.mutate((current) => ({
      ...current,
      remote: { ...current.remote, webRemoteAdmin: true },
    }))
    const emitted = []
    const host = createFakeAgentHost()
    const feed = new HostingNotificationFeed()
    const pushedRequests = []
    const pushFetch = async (url, init) => {
      pushedRequests.push({
        url: String(url),
        method: init?.method,
        headers: init?.headers,
        bodyLen: init?.body ? (init.body.byteLength ?? init.body.length) : 0,
      })
      return new Response(null, { status: 201 })
    }
    const service = new HostingService(createCtx(profile, emitted), host.host, {
      settings,
      cipher,
      notificationFeed: feed,
      pushFetch,
      pushMergeMs: 10,
      createListener(options) {
        const listener = new DirectListener({
          ...options,
          host: '127.0.0.1',
          interfaces: () => ({ lan: [{ internal: false, address: '192.168.2.8' }] }),
        })
        return {
          get status() {
            return listener.status
          },
          apply: (direct) => listener.apply({ ...direct, port: 0 }),
          stop: () => listener.stop(),
        }
      },
    })
    cleanups.push(() => {
      feed.close()
      return service.close()
    })
    let token = 1
    const send = (action, extra = {}) => service.handle(0, ++token, { action, ...extra })
    const started = await send('start', { confirmed: true })
    assert.equal(started.state, 'listening')
    assert.equal(started.webPushReady, true)

    const { pairing } = await send('invite')
    const link = await send('display', { codeId: pairing.codeId })
    const payload = parsePairingLink(link.link)
    const bridge = createPortBridge()
    let connectedHostId = null
    const client = new HostClient({
      key: await generateKeyPair(),
      hosts: await HostStore.load(webClientDir, () => {}),
      client: { kind: 'web', version: '1.0.0', platform: 'Web' },
      name: () => 'Browser Client',
      networkCheckMs: null,
      timeoutMs: 5000,
      changed: () => {},
      log: () => {},
      openMainPort: async (hostId) => {
        connectedHostId = hostId
        return bridge.port
      },
      connect: (_, signal) => connectTransport({ host: '127.0.0.1', port: started.port }, signal),
      pairing: () => {},
    })
    client.start()
    cleanups.push(() => client.stop())
    client.pair(1, payload, 'Browser Client')
    const confirm = await waitFor(
      () => emitted.find(({ data }) => data.pairing?.state === 'confirm')?.data.pairing,
      { label: 'web client pairing confirm' },
    )
    await send('answer', { codeId: confirm.codeId, requestId: confirm.requestId, accept: true })
    await waitFor(() => connectedHostId !== null, { label: 'web client main port ready' })

    // Verify HostAdmin default desktop capabilities & lockouts.
    const info = await bridge.call('host.info')
    assert.equal(info.type, 'response')
    assert.equal(info.result.remoteSwitch, true)
    assert.equal(info.result.remotePair, false)
    assert.equal(info.result.webRemoteAdmin, false)
    assert.equal(info.result.ownRelay, true)
    assert.equal(info.result.multiRelay, true)
    assert.equal(info.result.storage, false)

    // Without a storage cleanup service bound, storage.scan/clean return unavailable (upstream contract).
    const noStorageScan = await bridge.call('storage.scan')
    assert.equal(noStorageScan.type, 'error')
    assert.equal(noStorageScan.error.code, 'unavailable')
    const noStorageClean = await bridge.call('storage.clean', { categories: ['caches'] })
    assert.equal(noStorageClean.type, 'error')
    assert.equal(noStorageClean.error.code, 'unavailable')

    const gotSettings = await bridge.call('settings.get')
    assert.equal(gotSettings.type, 'response')
    assert.equal(gotSettings.result.remote.webRemoteAdmin, false)

    const remoteStatus = await bridge.call('remote.status')
    assert.equal(remoteStatus.type, 'response')
    assert.equal(remoteStatus.result.state, 'on')
    assert.equal(remoteStatus.result.devices.length, 1)

    const renameHost = await bridge.call('settings.update', {
      patch: { remote: { name: 'Studio Desktop' } },
    })
    assert.equal(renameHost.type, 'response')
    assert.equal(settings.snapshot().remote.name, 'Studio Desktop')

    for (const readOnlyPatch of [
      { remote: { direct: { web: true } } },
      { remote: { webRemoteAdmin: true } },
      { remote: { discoverable: false } },
    ]) {
      const denied = await bridge.call('settings.update', { patch: readOnlyPatch })
      assert.equal(denied.type, 'error')
      assert.equal(denied.error.code, 'invalid_params')
    }
    for (const [method, params] of [
      ['remote.pair', undefined],
      ['remote.addOwnRelay', { url: 'https://relay.example.test', key: 'k'.repeat(32), pin: null }],
      ['remote.reorderRelays', { order: ['community', 'official'] }],
      ['remote.setRelayMode', { mode: 'auto' }],
      ['remote.reset', undefined],
      ['remote.removeDevice', { id: UNKNOWN_DEVICE_ID }],
    ]) {
      const denied = await bridge.call(method, params)
      assert.equal(denied.type, 'error', `${method} must be forbidden on default desktop`)
      assert.equal(denied.error.code, 'forbidden')
    }

    // Verify Web Push registration, invalid VAPID rejection, push delivery, and withdrawal.
    const beforePush = await bridge.call('notifications.get')
    assert.equal(beforePush.type, 'response')
    assert.equal(beforePush.result.web, null)

    const badVapid = makeVapidPair()
    const otherVapid = makeVapidPair()
    const badSub = makeWebPushSubscription('https://fcm.googleapis.com/fcm/send/sub-bad', {
      publicKey: badVapid.publicKey,
      privateKey: otherVapid.privateKey,
    })
    const rejectedSub = await bridge.call('notifications.set', { web: badSub })
    assert.equal(rejectedSub.type, 'error')
    assert.equal(rejectedSub.error.code, 'invalid_params')

    const validSub = makeWebPushSubscription('https://fcm.googleapis.com/fcm/send/sub-1')
    const savedSub = await bridge.call('notifications.set', {
      web: validSub,
      choices: { device: true, turnEnded: true, details: true, onlyAway: false },
    })
    assert.equal(savedSub.type, 'response')
    assert.equal(savedSub.result.web?.endpoint, 'https://fcm.googleapis.com/fcm/send/sub-1')

    // Put the browser tab into background pace so Web Push delivers while the channel stays open.
    bridge.sendRaw({ type: 'pace', ms: 60_000 })
    await new Promise((resolve) => setTimeout(resolve, 40))

    feed.handle({
      type: 'host:attention',
      sessionId: 'sess-web-push-1',
      kind: 'turn-ended',
      title: 'Build finished',
      body: 'All checks passed',
    })
    await waitFor(() => pushedRequests.length >= 1, { label: 'encrypted web push POST' })
    assert.equal(pushedRequests[0].url, 'https://fcm.googleapis.com/fcm/send/sub-1')
    assert.equal(pushedRequests[0].method, 'POST')
    assert.ok(pushedRequests[0].bodyLen > 0)

    feed.handle({
      type: 'host:seen',
      sessionId: 'sess-web-push-1',
    })
    await waitFor(
      () =>
        bridge.events.some(
          (ev) =>
            ev?.type === 'notifications.withdrawn' && Array.isArray(ev.tags) && ev.tags.length > 0,
        ),
      { label: 'web push withdrawn event' },
    )

    await client.stop()
    await service.close()
  }

  // 3. Delegated webRemoteAdmin & ownRelay lifecycle + non-web isolation + live revocation.
  {
    const profile = path.join(root, 'web-admin-delegated-host')
    const webDir = path.join(root, 'web-admin-browser')
    const iosDir = path.join(root, 'web-admin-ios')
    await Promise.all([
      mkdir(profile, { recursive: true }),
      mkdir(webDir, { recursive: true }),
      mkdir(iosDir, { recursive: true }),
    ])
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    const emitted = []
    const host = createFakeAgentHost()
    const probedFeatures = []
    let ownRelaysChangedCount = 0
    const fakeScan = {
      scannedAt: 1_700_000_000_000,
      totalBytes: 2048,
      cleanableBytes: 1024,
      protectedBytes: 1024,
      categories: [
        { id: 'caches', bytes: 1024, fileCount: 2, protected: false, cleanable: true },
        { id: 'threads', bytes: 1024, fileCount: 1, protected: true, cleanable: false },
      ],
    }
    const cleanedCalls = []
    const service = new HostingService(createCtx(profile, emitted), host.host, {
      settings,
      cipher,
      allowWebRemoteAdmin: true,
      remotePair: true,
      storage: {
        scan: async () => fakeScan,
        clean: async (categories) => {
          cleanedCalls.push([...categories])
          return {
            cleanedAt: 1_700_000_001_000,
            freedBytes: 1024,
            removedFiles: 2,
            items: [
              {
                id: 'caches',
                beforeBytes: 1024,
                afterBytes: 0,
                freedBytes: 1024,
                removedFiles: 2,
                ok: true,
              },
            ],
            scan: { ...fakeScan, totalBytes: 1024, cleanableBytes: 0 },
          }
        },
      },
      checkOwnRelay: async ({ url, pin }) => ({
        ok: true,
        url,
        pin,
        version: '0.2.0',
        features: ['access-key', 'web', 'webhooks'],
      }),
      onOwnRelayFeatures: (url, pin, features) => probedFeatures.push({ url, pin, features }),
      onOwnRelaysChanged: () => {
        ownRelaysChangedCount++
      },
      createListener(options) {
        const listener = new DirectListener({
          ...options,
          host: '127.0.0.1',
          interfaces: () => ({ lan: [{ internal: false, address: '192.168.2.9' }] }),
        })
        return {
          get status() {
            return listener.status
          },
          apply: (direct) => listener.apply({ ...direct, port: 0 }),
          stop: () => listener.stop(),
        }
      },
    })
    cleanups.push(() => service.close())
    let token = 1
    const send = (action, extra = {}) => service.handle(0, ++token, { action, ...extra })
    const started = await send('start', { confirmed: true })
    assert.equal(started.state, 'listening')

    const pairClient = async (dir, kind, label) => {
      const { pairing } = await send('invite')
      const link = await send('display', { codeId: pairing.codeId })
      const payload = parsePairingLink(link.link)
      const bridge = createPortBridge()
      let ready = false
      const client = new HostClient({
        key: await generateKeyPair(),
        hosts: await HostStore.load(dir, () => {}),
        client: { kind, version: '1.0.0', platform: kind === 'web' ? 'Web' : 'iOS' },
        name: () => label,
        networkCheckMs: null,
        timeoutMs: 5000,
        changed: () => {},
        log: () => {},
        openMainPort: async () => {
          ready = true
          return bridge.port
        },
        connect: (_, signal) => connectTransport({ host: '127.0.0.1', port: started.port }, signal),
        pairing: () => {},
      })
      client.start()
      cleanups.push(() => client.stop())
      client.pair(1, payload, label)
      const confirm = await waitFor(
        () =>
          emitted.find(
            ({ data }) =>
              data.pairing?.state === 'confirm' && data.pairing.codeId === pairing.codeId,
          )?.data.pairing,
        { label: `confirm ${label}` },
      )
      await send('answer', { codeId: confirm.codeId, requestId: confirm.requestId, accept: true })
      await waitFor(() => ready, { label: `port ready ${label}` })
      return { client, bridge }
    }

    const webClient = await pairClient(webDir, 'web', 'Admin Web')
    const iosClient = await pairClient(iosDir, 'ios', 'Phone iOS')

    // With storage cleanup bound, storage.scan/clean route through HostAdmin and reject protected categories.
    const adminInfo = await webClient.bridge.call('host.info')
    assert.equal(adminInfo.type, 'response')
    assert.equal(adminInfo.result.storage, true)
    const scanned = await webClient.bridge.call('storage.scan')
    assert.equal(scanned.type, 'response')
    assert.deepEqual(scanned.result, fakeScan)
    const cleaned = await webClient.bridge.call('storage.clean', {
      categories: ['caches', 'caches'],
    })
    assert.equal(cleaned.type, 'response')
    assert.deepEqual(cleanedCalls, [['caches']])
    for (const badClean of [
      {},
      { categories: [] },
      { categories: ['threads'] },
      { categories: ['caches', 'threads'] },
    ]) {
      const rejectedClean = await webClient.bridge.call('storage.clean', badClean)
      assert.equal(rejectedClean.type, 'error')
      assert.equal(rejectedClean.error.code, 'invalid_params')
    }
    assert.equal(cleanedCalls.length, 1)

    // Locked while settings.remote.webRemoteAdmin is false.
    const lockedAdd = await webClient.bridge.call('remote.addOwnRelay', {
      url: 'https://own-a.example.test',
      key: 'a'.repeat(32),
      pin: null,
      name: 'Relay A',
    })
    assert.equal(lockedAdd.type, 'error')
    assert.equal(lockedAdd.error.code, 'forbidden')

    // Authorize webRemoteAdmin on the host.
    await settings.mutate((current) => ({
      ...current,
      remote: { ...current.remote, webRemoteAdmin: true },
    }))
    // Trigger settings broadcast via a harmless host setting write.
    const toggledDiscoverable = await webClient.bridge.call('settings.update', {
      patch: { remote: { discoverable: false } },
    })
    assert.equal(toggledDiscoverable.type, 'response')
    assert.equal(settings.snapshot().remote.discoverable, false)

    // Non-web client stays forbidden from webRemoteAdmin actions.
    const iosDenied = await iosClient.bridge.call('remote.addOwnRelay', {
      url: 'https://own-ios.example.test',
      key: 'b'.repeat(32),
      pin: null,
    })
    assert.equal(iosDenied.type, 'error')
    assert.equal(iosDenied.error.code, 'forbidden')

    // Authorized web client manages own relays end-to-end.
    const added = await webClient.bridge.call('remote.addOwnRelay', {
      url: 'https://own-a.example.test',
      key: 'a'.repeat(32),
      pin: null,
      name: 'Relay A',
    })
    assert.equal(added.type, 'response')
    assert.equal(added.result.ok, true)
    const relayId = added.result.id
    assert.ok(relayId)
    assert.equal(settings.snapshot().remote.ownRelays.length, 1)
    assert.equal(settings.snapshot().remote.ownRelays[0].id, relayId)
    assert.equal(probedFeatures.length, 1)
    assert.ok(ownRelaysChangedCount >= 1)

    const updated = await webClient.bridge.call('remote.updateOwnRelay', {
      id: relayId,
      name: 'Relay A Renamed',
    })
    assert.equal(updated.type, 'response')
    assert.equal(updated.result.ok, true)
    assert.equal(settings.snapshot().remote.ownRelays[0].name, 'Relay A Renamed')

    const reordered = await webClient.bridge.call('remote.reorderRelays', {
      order: ['own:' + relayId, 'community', 'official'],
    })
    assert.equal(reordered.type, 'response')
    assert.equal(settings.snapshot().remote.relayOrder[0], 'own:' + relayId)

    const modeChanged = await webClient.bridge.call('remote.setRelayMode', { mode: 'auto' })
    assert.equal(modeChanged.type, 'response')
    assert.equal(settings.snapshot().remote.relayMode, 'auto')

    // Local hosting configure supports webhookRelayId selection, reset to Auto, and invalidation.
    const countBeforeWebhook = ownRelaysChangedCount
    const setWebhook = await send('configure', {
      field: 'webhookRelayId',
      value: relayId,
      confirmed: true,
    })
    assert.equal(setWebhook.relay.webhookRelayId, relayId)
    assert.equal(settings.snapshot().remote.webhookRelayId, relayId)
    assert.ok(ownRelaysChangedCount > countBeforeWebhook)

    const resetWebhook = await send('configure', {
      field: 'webhookRelayId',
      value: null,
      confirmed: true,
    })
    assert.equal(resetWebhook.relay.webhookRelayId, null)
    assert.equal(settings.snapshot().remote.webhookRelayId, null)

    await assert.rejects(
      () => send('configure', { field: 'webhookRelayId', value: 'bad/id', confirmed: true }),
      { code: 'invalid_request' },
    )

    // direct.web and webRemoteAdmin itself stay locked even when webRemoteAdmin is enabled.
    const directWebDenied = await webClient.bridge.call('settings.update', {
      patch: { remote: { direct: { web: true } } },
    })
    assert.equal(directWebDenied.type, 'error')
    assert.equal(directWebDenied.error.code, 'invalid_params')
    const selfToggleDenied = await webClient.bridge.call('settings.update', {
      patch: { remote: { webRemoteAdmin: false } },
    })
    assert.equal(selfToggleDenied.type, 'error')
    assert.equal(selfToggleDenied.error.code, 'invalid_params')

    // Authorized web client can open a remote pairing code, and revoking webRemoteAdmin closes it.
    const openedPair = await webClient.bridge.call('remote.pair')
    assert.equal(openedPair.type, 'response')
    assert.equal(typeof openedPair.result, 'number')
    await waitFor(
      () =>
        webClient.bridge.events.some(
          (ev) =>
            ev?.type === 'event' &&
            ev.event?.type === 'remote.pairing' &&
            ev.event.event?.codeId === openedPair.result &&
            ev.event.event?.pairing?.state === 'waiting',
        ),
      { label: 'remote.pairing waiting event for web admin' },
    )

    // Remove the added own relay before revoking.
    const removed = await webClient.bridge.call('remote.removeOwnRelay', { id: relayId })
    assert.equal(removed.type, 'response')
    assert.equal(settings.snapshot().remote.ownRelays.length, 0)

    // Revoking webRemoteAdmin closes the open pairing code and denies subsequent ownRelay writes.
    await settings.mutate((current) => ({
      ...current,
      remote: { ...current.remote, webRemoteAdmin: false },
    }))
    // Trigger settings refresh via benign rename.
    await webClient.bridge.call('settings.update', { patch: { remote: { name: 'After Revoke' } } })
    const afterRevoke = await webClient.bridge.call('remote.setRelayMode', { mode: 'priority' })
    assert.equal(afterRevoke.type, 'error')
    assert.equal(afterRevoke.error.code, 'forbidden')

    await Promise.all([webClient.client.stop(), iosClient.client.stop()])
    await service.close()
  }

  // Paired devices whose stored account differs from the host's current account report
  // `otherAccount: true` without ever exposing raw account IDs on the wire.
  {
    const dir = await mkdtemp(path.join(tmpdir(), 'kettu-hosting-other-account-'))
    let hostAccountId = 'acct-owner-a'
    try {
      await mkdir(path.join(dir, 'remote'), { recursive: true })
      const devOther = '0123456789abcdef0123456789abcdef'
      const devSame = 'fedcba9876543210fedcba9876543210'
      await writeFile(
        path.join(dir, 'remote', 'devices.json'),
        JSON.stringify({
          version: 1,
          devices: [
            {
              id: devOther,
              publicKey: 'AAAA',
              name: 'Other Phone',
              kind: 'ios',
              platform: 'iOS 18',
              model: 'iPhone',
              addedAt: 1_700_000_000_000,
              lastConnectedAt: 1_700_000_100_000,
              account: 'acct-other-b',
            },
            {
              id: devSame,
              publicKey: 'BBBB',
              name: 'Same Phone',
              kind: 'android',
              platform: 'Android 15',
              model: 'Pixel',
              addedAt: 1_700_000_000_000,
              lastConnectedAt: 1_700_000_200_000,
              account: 'acct-owner-a',
            },
          ],
        }),
      )
      const service = new HostingService(
        {
          ...createCtx(dir, []),
          cloud: () => true,
        },
        createFakeAgentHost().host,
        {
          account: () => ({
            relayAccountId: () => hostAccountId,
            onRelayAccountChange: () => () => {},
            relayGrant: async () => null,
          }),
          cipher: makeTestCipher(),
        },
      )
      const first = await service.handle(0, 1, { action: 'status' })
      const byId = new Map(first.devices.map((d) => [d.id, d]))
      assert.equal(byId.get(devOther)?.otherAccount, true)
      assert.equal(byId.get(devSame)?.otherAccount, undefined)
      assert.equal(JSON.stringify(first).includes('acct-other-b'), false)
      assert.equal(JSON.stringify(first).includes('acct-owner-a'), false)

      hostAccountId = 'acct-other-b'
      const switched = await service.handle(0, 2, { action: 'status' })
      const byIdSwitched = new Map(switched.devices.map((d) => [d.id, d]))
      assert.equal(byIdSwitched.get(devOther)?.otherAccount, undefined)
      assert.equal(byIdSwitched.get(devSame)?.otherAccount, true)
      await service.close()
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }
}

async function verifyPresenceAndOnlyAway(deps, root, cleanups) {
  const {
    HostingService,
    HostingNotificationFeed,
    LiveServices,
    LiveSettings,
    HostClient,
    HostStore,
    DirectListener,
    connectTransport,
    generateKeyPair,
    parsePairingLink,
  } = deps
  const cipher = makeTestCipher()

  // 1. LiveServices routes hosting:presence without instantiating HostingService,
  //    rejects remote workspaces & malformed payloads, and resets to away on close().
  if (LiveServices) {
    const profile = path.join(root, 'presence-services')
    await mkdir(profile, { recursive: true })
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    const feed = new HostingNotificationFeed()
    const replies = []
    const bindings = {
      port: { request: async () => [] },
      sessionDirectory: { beginCreation: () => () => {} },
      projectForPin: async () => null,
      restoredProject: async () => undefined,
      listed: () => false,
      activeOptions: () => undefined,
    }
    const localServices = new LiveServices(bindings, (frame) => replies.push(frame), {
      profile,
      settings,
      hostingNotifications: feed,
    })
    cleanups.push(() => {
      feed.close()
      return localServices.close()
    })

    assert.equal(localServices.sleepPresence(), undefined)
    localServices.resumeHosting(false)
    assert.equal(feed.currentPresent, false)
    assert.equal(localServices.sleepPresence(), false)
    localServices.process({
      id: 0,
      token: 1,
      service: 'hosting',
      data: { action: 'presence', present: true },
    })
    await localServices.drain()
    assert.deepEqual(replies.at(-1)?.data, { ok: true, present: true })
    assert.equal(feed.currentPresent, true)
    assert.equal(localServices.sleepPresence(), true)

    localServices.process({
      id: 0,
      token: 2,
      service: 'hosting',
      data: { action: 'presence', present: 'bad' },
    })
    localServices.process({
      id: 0,
      token: 3,
      service: 'hosting',
      data: { action: 'presence', present: true, extra: 1 },
    })
    localServices.process({
      id: 1,
      token: 4,
      service: 'hosting',
      data: { action: 'presence', present: false },
    })
    await localServices.drain()
    assert.equal(replies.find((f) => f.token === 2)?.error, 'invalid_request')
    assert.equal(replies.find((f) => f.token === 3)?.error, 'unexpected_field')
    assert.equal(replies.find((f) => f.token === 4)?.error, 'invalid_session_id')
    assert.equal(feed.currentPresent, true)

    // Remote workspace LiveServices must never update local desktop presence.
    const remoteReplies = []
    const remoteServices = new LiveServices(
      bindings,
      (frame) => remoteReplies.push(frame),
      { profile, settings, hostingNotifications: feed },
      true,
    )
    remoteServices.process({
      id: 0,
      token: 5,
      service: 'hosting',
      data: { action: 'presence', present: false },
    })
    await remoteServices.drain()
    assert.equal(remoteReplies.find((f) => f.token === 5)?.error, 'operation_restricted')
    assert.equal(feed.currentPresent, true)
    await remoteServices.close()

    // Closing local LiveServices marks the desktop away immediately.
    await localServices.close()
    assert.equal(feed.currentPresent, false)
  }

  // 2. End-to-end onlyAway Web Push: pre-start present=true replays on attach(),
  //    holds back notifications while active, and delivers catchup once present=false.
  {
    const profile = path.join(root, 'presence-only-away-host')
    const clientDir = path.join(root, 'presence-only-away-web')
    await Promise.all([mkdir(profile, { recursive: true }), mkdir(clientDir, { recursive: true })])
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    const emitted = []
    const host = createFakeAgentHost()
    const feed = new HostingNotificationFeed()
    // Report present=true BEFORE HostingService starts to verify attach() replay.
    feed.setPresent(true)
    const pushedRequests = []
    const pushFetch = async (url, init) => {
      pushedRequests.push({
        url: String(url),
        method: init?.method,
        bodyLen: init?.body ? (init.body.byteLength ?? init.body.length) : 0,
      })
      return new Response(null, { status: 201 })
    }
    const service = new HostingService(createCtx(profile, emitted), host.host, {
      settings,
      cipher,
      notificationFeed: feed,
      pushFetch,
      pushMergeMs: 10,
      createListener(options) {
        const listener = new DirectListener({
          ...options,
          host: '127.0.0.1',
          interfaces: () => ({ lan: [{ internal: false, address: '192.168.2.10' }] }),
        })
        return {
          get status() {
            return listener.status
          },
          apply: (direct) => listener.apply({ ...direct, port: 0 }),
          stop: () => listener.stop(),
        }
      },
    })
    cleanups.push(() => {
      feed.close()
      return service.close()
    })
    let token = 1
    const send = (action, extra = {}) => service.handle(0, ++token, { action, ...extra })

    // Direct HostingService validation for presence action.
    await assert.rejects(() => send('presence', { present: 'nope' }), { code: 'invalid_request' })
    await assert.rejects(() => send('presence', { present: true, extra: 1 }), {
      code: 'unexpected_field',
    })
    await assert.rejects(() => service.handle(1, ++token, { action: 'presence', present: true }), {
      code: 'invalid_session_id',
    })

    const started = await send('start', { confirmed: true })
    assert.equal(started.webPushReady, true)
    const { pairing } = await send('invite')
    const link = await send('display', { codeId: pairing.codeId })
    const payload = parsePairingLink(link.link)
    const bridge = createPortBridge()
    let ready = false
    const client = new HostClient({
      key: await generateKeyPair(),
      hosts: await HostStore.load(clientDir, () => {}),
      client: { kind: 'web', version: '1.0.0', platform: 'Web' },
      name: () => 'Away Browser',
      networkCheckMs: null,
      timeoutMs: 5000,
      changed: () => {},
      log: () => {},
      openMainPort: async () => {
        ready = true
        return bridge.port
      },
      connect: (_, signal) => connectTransport({ host: '127.0.0.1', port: started.port }, signal),
      pairing: () => {},
    })
    client.start()
    cleanups.push(() => client.stop())
    client.pair(1, payload, 'Away Browser')
    const confirm = await waitFor(
      () => emitted.find(({ data }) => data.pairing?.state === 'confirm')?.data.pairing,
      { label: 'onlyAway browser confirm' },
    )
    await send('answer', { codeId: confirm.codeId, requestId: confirm.requestId, accept: true })
    await waitFor(() => ready, { label: 'onlyAway browser port ready' })

    const sub = makeWebPushSubscription('https://fcm.googleapis.com/fcm/send/sub-only-away')
    const saved = await bridge.call('notifications.set', {
      web: sub,
      choices: { device: true, turnEnded: true, details: true, onlyAway: true },
    })
    assert.equal(saved.type, 'response')
    bridge.sendRaw({ type: 'pace', ms: 60_000 })
    await new Promise((resolve) => setTimeout(resolve, 40))

    // Desktop is present=true (replayed from pre-start feed), so onlyAway holds the push back.
    feed.handle({
      type: 'host:attention',
      sessionId: 'sess-only-away-1',
      kind: 'turn-ended',
      title: 'Tests done',
      body: 'All suites passed',
    })
    await new Promise((resolve) => setTimeout(resolve, 120))
    assert.equal(pushedRequests.length, 0, 'onlyAway must hold push while desktop is present')

    // User leaves / hides desktop (present=false): catchup push delivers immediately.
    const awayReply = await send('presence', { present: false })
    assert.deepEqual(awayReply, { ok: true, present: false })
    assert.equal(feed.currentPresent, false)
    await waitFor(() => pushedRequests.length === 1, { label: 'onlyAway catchup push on away' })
    assert.equal(pushedRequests[0].url, 'https://fcm.googleapis.com/fcm/send/sub-only-away')

    // User returns (present=true): new attention is again held back.
    assert.deepEqual(await send('presence', { present: true }), { ok: true, present: true })
    feed.handle({
      type: 'host:attention',
      sessionId: 'sess-only-away-2',
      kind: 'turn-ended',
      title: 'Second run',
      body: 'Done',
    })
    await new Promise((resolve) => setTimeout(resolve, 120))
    assert.equal(pushedRequests.length, 1, 'onlyAway must hold push again once desktop returns')

    await client.stop()
    await service.close()
  }
}

async function verifyDesktopHandoffAndSleep(deps, root, cleanups) {
  const {
    HostingService,
    LiveSettings,
    DirectListener,
    HostClient,
    HostStore,
    connectTransport,
    generateKeyPair,
    parsePairingLink,
  } = deps

  async function allocateFreePort() {
    const srv = createServer()
    await new Promise((resolve) => srv.listen({ host: '127.0.0.1', port: 0 }, resolve))
    const addr = srv.address()
    const port = typeof addr === 'object' && addr ? addr.port : 0
    await new Promise((resolve) => srv.close(() => resolve()))
    return port
  }

  async function openLoopbackPair() {
    let resolveBroker
    const brokerReady = new Promise((resolve) => {
      resolveBroker = resolve
    })
    const pipeServer = createServer((socket) => {
      socket.on('error', () => {})
      resolveBroker(socket)
    })
    await new Promise((resolve) => pipeServer.listen({ host: '127.0.0.1', port: 0 }, resolve))
    const addr = pipeServer.address()
    const handed = connect({ host: '127.0.0.1', port: addr.port })
    handed.on('error', () => {})
    await new Promise((resolve, reject) => {
      handed.once('connect', resolve)
      handed.once('error', reject)
    })
    const broker = await brokerReady
    return {
      broker,
      handed,
      close: async () => {
        broker.destroy()
        handed.destroy()
        await new Promise((resolve) => pipeServer.close(() => resolve()))
      },
    }
  }

  // 1. resume(preferredPort): uses preferredPort only for previously-random port and never mutates
  // an explicit persisted port on mismatch.
  {
    const randomProfile = path.join(root, 'resume-random')
    await mkdir(randomProfile)
    const settings = new LiveSettings(randomProfile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    await settings.mutate((cur) => ({
      ...cur,
      remote: {
        ...cur.remote,
        enabled: true,
        communityRelay: false,
        officialRelay: false,
        direct: { ...cur.remote.direct, enabled: true, port: null },
      },
    }))
    const ctrl = { applies: [], stops: 0, current: null }
    const service = new HostingService(createCtx(randomProfile, []), createFakeAgentHost().host, {
      settings,
      cipher: makeTestCipher(),
      createListener: createMockListenerFactory(ctrl),
      pickPort: () => 59991,
    })
    cleanups.push(() => service.close())
    assert.equal(service.canSleep(), false, 'enabled settings before resume must not sleep')
    await service.resume(54321)
    const snap = await service.handle(0, 1, { action: 'status' })
    assert.equal(snap.state, 'listening')
    assert.equal(snap.port, 54321)
    assert.equal(settings.snapshot().remote.direct.port, 54321)
    assert.equal(service.canSleep(), true)
    await service.close()
    assert.equal(service.canSleep(), false, 'closed service must not sleep')
  }

  {
    const explicitProfile = path.join(root, 'resume-explicit')
    await mkdir(explicitProfile)
    const settings = new LiveSettings(explicitProfile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    await settings.mutate((cur) => ({
      ...cur,
      remote: {
        ...cur.remote,
        enabled: true,
        communityRelay: false,
        officialRelay: false,
        direct: { ...cur.remote.direct, enabled: true, port: 55111 },
      },
    }))
    const ctrl = { applies: [], stops: 0, current: null }
    const service = new HostingService(
      createCtx(explicitProfile, []),
      createFakeAgentHost().host,
      {
        settings,
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory(ctrl),
        pickPort: () => 59992,
      },
    )
    cleanups.push(() => service.close())
    await service.resume(54322)
    const snap = await service.handle(0, 1, { action: 'status' })
    assert.equal(snap.state, 'listening')
    assert.equal(snap.port, 55111, 'explicit port must override mismatched preferredPort')
    assert.equal(settings.snapshot().remote.direct.port, 55111)
    const reloaded = new LiveSettings(explicitProfile, 'en')
    await reloaded.load()
    assert.equal(reloaded.snapshot().remote.direct.port, 55111, 'persisted port must not change on mismatch')
    await service.close()
  }

  {
    const invalidPortProfile = path.join(root, 'resume-invalid-preferred')
    await mkdir(invalidPortProfile)
    const settings = new LiveSettings(invalidPortProfile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    await settings.mutate((cur) => ({
      ...cur,
      remote: {
        ...cur.remote,
        enabled: true,
        communityRelay: false,
        officialRelay: false,
        direct: { ...cur.remote.direct, enabled: true, port: null },
      },
    }))
    const service = new HostingService(
      createCtx(invalidPortProfile, []),
      createFakeAgentHost().host,
      {
        settings,
        cipher: makeTestCipher(),
        createListener: createMockListenerFactory({ applies: [], stops: 0, current: null }),
        pickPort: () => 59123,
      },
    )
    cleanups.push(() => service.close())
    await service.resume(80)
    const snap = await service.handle(0, 1, { action: 'status' })
    assert.equal(snap.port, 59123, 'invalid privileged preferredPort must be ignored')
    await service.close()
  }

  // 2. Real DirectListener handoff, fail-closed checks, HTTP/web & Noise peer IP propagation,
  // no wire action, and complete canSleep() coverage.
  {
    const profile = path.join(root, 'desktop-handoff')
    const phone = path.join(root, 'desktop-handoff-phone')
    const webRoot = path.join(root, 'desktop-handoff-web')
    await mkdir(profile)
    await mkdir(phone)
    await mkdir(path.join(webRoot, 'assets'), { recursive: true })
    await writeFile(path.join(webRoot, 'index.html'), 'desktop handoff web')

    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    const emitted = []
    let cloudEnabled = false
    const ctx = {
      profile,
      locale: () => 'en',
      cloud: () => cloudEnabled,
      emit(id, data) {
        emitted.push({ id, data })
      },
    }
    const host = createFakeAgentHost()
    const service = new HostingService(ctx, host.host, {
      settings,
      webRoot,
      cipher: makeTestCipher(),
      createListener: (options) =>
        new DirectListener({
          ...options,
          host: '127.0.0.1',
          interfaces: () => ({ lan: [{ internal: false, address: '192.168.2.7' }] }),
        }),
    })
    cleanups.push(() => service.close())

    let token = 0
    const send = (action, params = {}) => service.handle(0, ++token, { action, ...params })

    // No wire action exists for acceptDesktopSocket.
    await assert.rejects(() => send('acceptDesktopSocket'), { code: 'invalid_request' })

    // Disabled service can sleep and fails closed on acceptDesktopSocket.
    assert.equal(service.canSleep(), true)
    const whileOff = await openLoopbackPair()
    cleanups.push(() => whileOff.close())
    service.acceptDesktopSocket(whileOff.handed, '203.0.113.1', '127.0.0.1', 55000)
    assert.equal(whileOff.handed.destroyed, true)

    // Enable and resume with a previously-random direct port on a real DirectListener.
    const freePort = await allocateFreePort()
    await settings.mutate((cur) => ({
      ...cur,
      remote: {
        ...cur.remote,
        enabled: true,
        communityRelay: false,
        officialRelay: false,
        direct: { ...cur.remote.direct, enabled: true, port: null },
      },
    }))
    await service.resume(freePort)
    const started = await send('status')
    assert.equal(started.state, 'listening')
    assert.equal(started.port, freePort)
    assert.equal(service.canSleep(), true)

    // Fail closed on wrong port, wrong local binding, invalid IP, and non-loopback origin.
    const badPort = await openLoopbackPair()
    cleanups.push(() => badPort.close())
    service.acceptDesktopSocket(badPort.handed, '203.0.113.2', '127.0.0.1', freePort + 1)
    assert.equal(badPort.handed.destroyed, true)

    const badLocal = await openLoopbackPair()
    cleanups.push(() => badLocal.close())
    service.acceptDesktopSocket(badLocal.handed, '203.0.113.2', '192.168.2.7', freePort)
    assert.equal(badLocal.handed.destroyed, true)

    const badPeer = await openLoopbackPair()
    cleanups.push(() => badPeer.close())
    service.acceptDesktopSocket(badPeer.handed, 'not-an-ip', '127.0.0.1', freePort)
    assert.equal(badPeer.handed.destroyed, true)

    const nonLoop = await openLoopbackPair()
    cleanups.push(() => nonLoop.close())
    Object.defineProperty(nonLoop.handed, 'remoteAddress', {
      configurable: true,
      get: () => '203.0.113.9',
    })
    service.acceptDesktopSocket(nonLoop.handed, '203.0.113.2', '127.0.0.1', freePort)
    assert.equal(nonLoop.handed.destroyed, true)
    assert.equal(service.canSleep(), true)

    // Open direct socket blocks canSleep(); HTTP rejected while directWeb is false.
    const httpOff = await openLoopbackPair()
    cleanups.push(() => httpOff.close())
    service.acceptDesktopSocket(httpOff.handed, '203.0.113.42', '127.0.0.1', freePort)
    assert.equal(httpOff.handed.destroyed, false)
    assert.equal(service.canSleep(), false, 'open direct socket must block sleep')
    const offClosed = new Promise((resolve) => httpOff.handed.once('close', resolve))
    httpOff.broker.write('GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n')
    await offClosed
    assert.equal(service.canSleep(), true)

    // Enable directWeb and serve HTTP over handed-off socket, ignoring X-Forwarded-For.
    const curSnap = await send('status')
    const webOn = await send('directWeb', {
      enabled: true,
      confirmed: true,
      revision: curSnap.revision,
    })
    assert.equal(webOn.webEnabled, true)
    const httpOn = await openLoopbackPair()
    cleanups.push(() => httpOn.close())
    service.acceptDesktopSocket(httpOn.handed, '203.0.113.43', '127.0.0.1', freePort)
    assert.equal(service.canSleep(), false)
    let httpBody = ''
    const httpDone = new Promise((resolve) => {
      httpOn.broker.on('data', (chunk) => {
        httpBody += chunk.toString('utf8')
      })
      httpOn.broker.once('end', resolve)
      httpOn.broker.once('close', resolve)
    })
    httpOn.broker.write(
      'GET /pair HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 127.0.0.1\r\nConnection: close\r\n\r\n',
    )
    await httpDone
    assert.match(httpBody, /200 OK/)
    assert.match(httpBody, /desktop handoff web/)
    await waitFor(() => service.canSleep(), { label: 'canSleep after HTTP close' })

    // Active pairing link blocks canSleep(); cancelling restores canSleep().
    const invited = await send('invite')
    assert.equal(service.canSleep(), false, 'active pairing link must block sleep')
    await send('cancel', { codeId: invited.pairing.codeId })
    assert.equal(service.canSleep(), true)

    // Relay enabled in settings blocks canSleep().
    cloudEnabled = true
    await settings.mutate((cur) => ({ ...cur, remote: { ...cur.remote, communityRelay: true } }))
    assert.equal(service.canSleep(), false, 'enabled cloud relay must block sleep')
    cloudEnabled = false
    await settings.mutate((cur) => ({ ...cur, remote: { ...cur.remote, communityRelay: false } }))
    assert.equal(service.canSleep(), true)

    await settings.mutate((cur) => ({
      ...cur,
      remote: {
        ...cur.remote,
        ownRelays: [
          {
            id: 'own1',
            url: 'https://relay.example.org',
            pin: null,
            name: 'Own',
            enabled: true,
          },
        ],
      },
    }))
    assert.equal(service.canSleep(), false, 'enabled own relay must block sleep')
    await settings.mutate((cur) => ({ ...cur, remote: { ...cur.remote, ownRelays: [] } }))
    assert.equal(service.canSleep(), true)

    // Full end-to-end Noise pairing & session over handed-off desktop socket propagates peer IP.
    const { pairing } = await send('invite')
    const link = await send('display', { codeId: pairing.codeId })
    const payload = parsePairingLink(link.link)
    const brokerPeerIp = '192.168.1.77'
    const broker = createServer((peerEnd) => {
      service.acceptDesktopSocket(peerEnd, brokerPeerIp, '127.0.0.1', freePort)
    })
    await new Promise((resolve) => broker.listen({ host: '127.0.0.1', port: 0 }, resolve))
    cleanups.push(() => new Promise((resolve) => broker.close(() => resolve())))
    const brokerPort = broker.address().port

    const client = new HostClient({
      key: await generateKeyPair(),
      hosts: await HostStore.load(phone, () => {}),
      client: { kind: 'android', version: '1.0.0', platform: 'Android' },
      name: () => 'Handoff Phone',
      networkCheckMs: null,
      timeoutMs: 5000,
      changed: () => {},
      log: () => {},
      connect: (_, signal) => connectTransport({ host: '127.0.0.1', port: brokerPort }, signal),
      pairing: () => {},
    })
    client.start()
    cleanups.push(() => client.stop())
    client.pair(1, payload, 'Handoff Phone')
    const confirm = await waitFor(
      () => emitted.find(({ data }) => data.pairing?.state === 'confirm')?.data.pairing,
      { label: 'handoff pairing confirm' },
    )
    await send('answer', { codeId: confirm.codeId, requestId: confirm.requestId, accept: true })
    const connectedSnap = await waitFor(
      () => {
        const entry = emitted
          .slice()
          .reverse()
          .find(({ data }) => Array.isArray(data.sessions) && data.sessions.length > 0)
        return entry?.data
      },
      { label: 'handoff session online' },
    )
    assert.equal(connectedSnap.sessions[0].via, 'lan-direct')
    assert.equal(
      connectedSnap.sessions[0].address,
      '192.168.1.77',
      'LAN peer IP must propagate instead of loopback 127.0.0.1',
    )
    assert.equal(service.canSleep(), false, 'active paired device must block sleep')

    // Revoking device and stopping client returns service to idle sleepable state.
    const latest = await send('status')
    await send('revoke', {
      deviceId: latest.devices[0].id,
      confirmed: true,
      revision: latest.revision,
    })
    await client.stop()
    await waitFor(() => service.canSleep(), { label: 'canSleep after revoke' })

    // Stop disables hosting; canSleep() is true and acceptDesktopSocket fails closed.
    await send('stop')
    assert.equal(service.canSleep(), true)
    const afterStop = await openLoopbackPair()
    cleanups.push(() => afterStop.close())
    service.acceptDesktopSocket(afterStop.handed, '203.0.113.55', '127.0.0.1', freePort)
    assert.equal(afterStop.handed.destroyed, true)

    await service.close()
    assert.equal(service.canSleep(), false)
  }
}

async function verifyLazyHostingRuntime(deps, root) {
  const { withHostModules } = await import('./host-import.mjs')
  const { LiveSettings, idleRelay } = deps

  // 1. Idle startup (`status`, disabled `resume`, `listenChoices`, `presence`) must not load
  // listen-only runtime modules, while preserving exact `idleRelay` wire shape.
  {
    const loaded = new Set()
    const profile = path.join(root, 'lazy-idle-host')
    await mkdir(profile, { recursive: true })
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    await settings.mutate((current) => ({
      ...current,
      remote: {
        ...current.remote,
        discoverable: true,
        webhookRelayId: 'north',
        ownRelays: [
          {
            id: 'north',
            url: 'https://north.example.org',
            pin: 'A'.repeat(43),
            name: 'North',
            enabled: true,
          },
          {
            id: 'south',
            url: 'https://south.example.org',
            pin: null,
            name: null,
            enabled: false,
          },
        ],
        relayOrder: ['own:north', 'official', 'community', 'own:south'],
      },
    }))

    await withHostModules(
      async (load) => {
        const { HostingService: IsolatedHostingService } = await load('live-hosting.ts')
        const emitted = []
        const service = new IsolatedHostingService(
          createCtx(profile, emitted),
          { connect() {} },
          {
            settings,
            cipher: makeTestCipher(),
            webRoot: path.join(root, 'missing-web-root'),
          },
        )
        try {
          const status = await service.handle(0, 1, { action: 'status' })
          assert.equal(status.enabled, false)
          assert.equal(status.state, 'off')
          assert.deepEqual(status.relay, idleRelay(settings.snapshot().remote))
          assert.deepEqual(
            status.relay.pools.map(({ slot, state, connected }) => [slot, state, connected]),
            settings.snapshot().remote.relayOrder.map((slot) => [slot, 'off', 0]),
          )
          await service.resume()
          const choices = await service.handle(0, 2, { action: 'listenChoices' })
          assert.ok(Array.isArray(choices.choices))
          assert.deepEqual(await service.handle(0, 3, { action: 'presence', present: true }), {
            ok: true,
            present: true,
          })

          const deferred = [
            '/src/remote-host/server.ts',
            '/src/remote-host/direct.ts',
            '/src/remote-host/web.ts',
            '/src/remote-host/notifications.ts',
            '/src/remote-host/web-push.ts',
            '/src/remote-host/devices.ts',
            '/src/remote-host/activity.ts',
            '/src/remote-host/discovery.ts',
            '/src/remote-host/pairing.ts',
            '/src/remote-host/uploads.ts',
            '/src/remote-host/node-channel.ts',
            '/src/remote-host/relay-regions.ts',
            '/src/host-services/own-relay.ts',
            '/native/desktop/preview/live-hosting-relay.ts',
            '/native/desktop/preview/live-hosting-data.ts',
            '/native/desktop/preview/live-hosting-admin.ts',
            '/native/desktop/preview/live-hosting-runtime.ts',
          ]
          for (const suffix of deferred) {
            assert.equal(
              [...loaded].some((id) => id.endsWith(suffix)),
              false,
              `Idle hosting.status must not load ${suffix}`,
            )
          }
        } finally {
          await service.close()
        }
      },
      {
        plugins: [
          {
            name: 'kettu-test-track-hosting-loads',
            load(id) {
              loaded.add(id.replace(/\\/g, '/'))
              return null
            },
          },
        ],
      },
    )
  }

  // 2. Dynamic import failure during handleStart must surface `host_start_failed` cleanly
  // without leaking partial active state or breaking subsequent `status` / `close()`.
  {
    const profile = path.join(root, 'lazy-import-fail-host')
    await mkdir(profile, { recursive: true })
    await withHostModules(
      async (load) => {
        const { HostingService: FailingHostingService } = await load('live-hosting.ts')
        const emitted = []
        const service = new FailingHostingService(
          createCtx(profile, emitted),
          { connect() {} },
          { cipher: makeTestCipher() },
        )
        try {
          const before = await service.handle(0, 1, { action: 'status' })
          assert.equal(before.enabled, false)
          assert.equal(before.state, 'off')
          await assert.rejects(
            () => service.handle(0, 2, { action: 'start', confirmed: true, port: 56111 }),
            { code: 'host_start_failed' },
          )
          const after = await service.handle(0, 3, { action: 'status' })
          assert.equal(after.enabled, false)
          assert.equal(after.state, 'off')
        } finally {
          await service.close()
        }
      },
      {
        plugins: [
          {
            name: 'kettu-test-fail-remote-server-import',
            load(id) {
              if (id.replace(/\\/g, '/').endsWith('/src/remote-host/server.ts')) {
                throw new Error('simulated remote-host server load failure')
              }
              return null
            },
          },
        ],
      },
    )
  }
}
