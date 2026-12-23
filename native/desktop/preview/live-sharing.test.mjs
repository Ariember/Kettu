// Standalone verification of `LiveSharingService` (`live-sharing.ts`), including
// real `RemoteDesktopHostService.disconnectAll` behavior with synthetic in-memory viewers.
import assert from 'node:assert/strict'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const root = fileURLToPath(new URL('../../..', import.meta.url))
const sharedDir = fileURLToPath(new URL('../../../src/shared', import.meta.url))
const previewDir = import.meta.dirname

function createServiceCtx(emitted) {
  return {
    port: {
      request() {
        throw new Error('Unexpected host port request')
      },
      onEvent() {
        return () => {}
      },
      onNotification() {
        return () => {}
      },
    },
    profile: '/tmp/kettu-live-sharing-test',
    emit(id, data) {
      emitted.push({ id, data })
    },
  }
}

async function expectErrorCode(promise, expectedCode) {
  let caught = null
  try {
    await promise
  } catch (error) {
    caught = error
  }
  assert.ok(caught, `expected error ${expectedCode}`)
  assert.equal(caught.code, expectedCode)
}

export async function verifyLiveSharing({
  LiveSharingService,
  parseSharingRequest,
  RemoteDesktopHostService,
}) {
  // 1. Request parser validation: strict keys, confirmed + positive revision for install/start,
  //    confirmation-free stop and disconnectAll.
  assert.deepEqual(parseSharingRequest({ action: 'status' }), { action: 'status' })
  assert.deepEqual(parseSharingRequest({ action: 'stop' }), { action: 'stop' })
  assert.deepEqual(parseSharingRequest({ action: 'disconnectAll' }), { action: 'disconnectAll' })
  assert.deepEqual(parseSharingRequest({ action: 'install', confirmed: true, revision: 3 }), {
    action: 'install',
    revision: 3,
  })
  assert.deepEqual(parseSharingRequest({ action: 'start', confirmed: true, revision: 4 }), {
    action: 'start',
    revision: 4,
  })

  for (const bad of [
    null,
    {},
    { action: 'unknown' },
    { action: 'install', revision: 1 },
    { action: 'install', confirmed: false, revision: 1 },
    { action: 'install', confirmed: true, revision: 0 },
    { action: 'start', confirmed: true, revision: -2 },
    { action: 'start', confirmed: true, revision: 1.5 },
  ]) {
    assert.throws(
      () => parseSharingRequest(bad),
      (err) => err?.code === 'invalid_request',
    )
  }
  for (const extra of [
    { action: 'status', extra: 1 },
    { action: 'disconnectAll', confirmed: true },
    { action: 'stop', reason: 'user' },
  ]) {
    assert.throws(
      () => parseSharingRequest(extra),
      (err) => err?.code === 'unexpected_field',
    )
  }

  // 2. Real RemoteDesktopHostService backing `disconnectAll`: disconnects active viewers
  //    without turning off local sharing, updates viewerCount 2 -> 0, and transitions
  //    state 'sharing' -> 'ready'.
  let closedReasons = []
  let subscribers = new Set()
  let revision = 1
  let sharingEnabled = true
  let stopCount = 0

  let helperDisconnectCount = 0
  const bridgeState = {
    version: '1.0.0',
    permissions: { screenRecording: true, accessibility: true },
    permissionsReady: true,
    hardwareEncoder: false,
    displays: [
      {
        id: 'disp-1',
        index: 0,
        name: 'Main Display',
        width: 1920,
        height: 1080,
        scaleFactor: 2,
        primary: true,
      },
    ],
  }
  const fakeBridge = {
    get state() {
      return structuredClone(bridgeState)
    },
    get runState() {
      return { state: 'running' }
    },
    onStateChange() {
      return () => {}
    },
    onRunStateChange() {
      return () => {}
    },
    async ensureStarted() {
      return structuredClone(bridgeState)
    },
    async probe() {
      return structuredClone(bridgeState)
    },
    async requestPermission() {
      return structuredClone(bridgeState)
    },
    async openViewerStreams() {
      const closeListeners = new Set()
      let closed = false
      return {
        async sendControl() {},
        onControl() {
          return () => {}
        },
        onVideoBytes() {
          return () => {}
        },
        onClose(listener) {
          closeListeners.add(listener)
          return () => closeListeners.delete(listener)
        },
        async close() {
          if (closed) return
          closed = true
          for (const listener of [...closeListeners]) listener()
        },
      }
    },
    async disconnectAll() {
      helperDisconnectCount += 1
    },
    async stop() {},
  }

  const rdHost = new RemoteDesktopHostService({
    supported: true,
    platform: 'darwin',
    getSettings: () => ({
      enabled: sharingEnabled,
      smartModifierMap: true,
      autoLockOnDisconnect: false,
      defaultQuality: 'auto',
    }),
    getComputerUseEnabled: () => false,
    getAllowRemoteAgentAutomation: () => false,
    getHostName: () => 'Studio Mac',
    getInstalledBinary: () => ({
      installed: true,
      enabled: sharingEnabled,
      binaryPath: '/synthetic/rd-helper',
      version: '1.0.0',
      permissions: ['screen.capture', 'input.inject'],
    }),
    hasPermission: () => sharingEnabled,
    bridge: fakeBridge,
    log: () => {},
  })

  const buildSnapshot = () => {
    const status = rdHost.getStatus()
    const viewerCount = status.viewerCount
    const controller = status.activeController?.deviceName
    return {
      revision: ++revision,
      supported: true,
      listening: true,
      installed: true,
      enabled: sharingEnabled,
      permissionsReady: status.permissionsReady,
      viewerCount,
      ...(controller ? { controller, mode: 'control' } : {}),
      state: !sharingEnabled ? 'off' : viewerCount > 0 ? 'sharing' : 'ready',
    }
  }

  const emitSnapshot = () => {
    const snap = buildSnapshot()
    for (const fn of subscribers) fn(snap)
    return snap
  }

  const backend = {
    subscribe(fn) {
      subscribers.add(fn)
      return () => subscribers.delete(fn)
    },
    async status() {
      return buildSnapshot()
    },
    async install(rev) {
      assert.equal(rev, 10)
      return buildSnapshot()
    },
    async start(rev) {
      assert.equal(rev, 11)
      sharingEnabled = true
      return buildSnapshot()
    },
    async stop() {
      stopCount += 1
      sharingEnabled = false
      await rdHost.disconnectAll('host_disconnected')
      return buildSnapshot()
    },
    async disconnectAllViewers() {
      await rdHost.handleRequest(
        { kind: 'local', deviceId: 'local', deviceName: 'Studio Mac', via: 'local' },
        'remoteDesktop.disconnectAll',
        {},
      )
      return emitSnapshot()
    },
  }

  const emitted = []
  const service = new LiveSharingService(createServiceCtx(emitted), backend)

  // Connect two synthetic viewers via the real RemoteDesktopHostService port bridge.
  function createMockRemotePort(label) {
    let onMessage = null
    let onClose = null
    const pending = new Map()
    let nextId = 1
    const port = {
      send(msg) {
        if (msg?.type === 'response' && pending.has(msg.id)) {
          const { resolve } = pending.get(msg.id)
          pending.delete(msg.id)
          resolve(msg.result)
          return
        }
        if (msg?.type === 'error' && pending.has(msg.id)) {
          const { reject } = pending.get(msg.id)
          pending.delete(msg.id)
          reject(Object.assign(new Error(msg.error?.message ?? 'err'), msg.error))
          return
        }
        if (msg?.type === 'event' && msg.event?.type === 'remoteDesktop.closed') {
          closedReasons.push({ viewer: label, reason: msg.event.reason })
        }
      },
      onMessage(fn) {
        onMessage = fn
      },
      onClose(fn) {
        onClose = fn
      },
      close() {
        onClose?.()
      },
    }
    return {
      port,
      request(method, params) {
        const id = nextId++
        return new Promise((resolve, reject) => {
          pending.set(id, { resolve, reject })
          onMessage?.({ type: 'request', id, method, params })
        })
      },
      close() {
        onClose?.()
      },
    }
  }

  const clientA = createMockRemotePort('A')
  const clientB = createMockRemotePort('B')
  rdHost.connectRemotePort(
    { deviceId: 'dev-a', deviceName: 'Alice MacBook', via: 'direct' },
    clientA.port,
  )
  rdHost.connectRemotePort({ deviceId: 'dev-b', deviceName: 'Bob PC', via: 'p2p' }, clientB.port)

  await clientA.request('remoteDesktop.open', { mode: 'control', quality: 'auto', codec: 'jpeg' })
  await clientB.request('remoteDesktop.open', { mode: 'view', quality: 'auto', codec: 'jpeg' })

  const before = await service.handle(0, 1, { action: 'status' })
  assert.equal(before.state, 'sharing')
  assert.equal(before.enabled, true)
  assert.equal(before.viewerCount, 2)
  assert.equal(before.controller, 'Alice MacBook')

  // Disconnect all viewers: must disconnect both viewers while keeping sharing enabled/ready.
  const afterDisconnect = await service.handle(0, 2, { action: 'disconnectAll' })
  assert.equal(afterDisconnect.state, 'ready')
  assert.equal(afterDisconnect.enabled, true)
  assert.equal(afterDisconnect.viewerCount, 0)
  assert.equal(afterDisconnect.controller, undefined)
  assert.equal(rdHost.getStatus().viewerCount, 0)
  assert.equal(helperDisconnectCount >= 1, true)
  assert.equal(closedReasons.length, 2)
  assert.equal(
    closedReasons.every((item) => item.reason === 'host_disconnected'),
    true,
  )
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].id, 0)
  assert.equal(emitted[0].data.state, 'ready')

  // Calling disconnectAll again when 0 viewers is idempotent.
  const afterRepeat = await service.handle(0, 3, { action: 'disconnectAll' })
  assert.equal(afterRepeat.state, 'ready')
  assert.equal(afterRepeat.viewerCount, 0)

  // Non-zero session id rejected.
  await expectErrorCode(service.handle(1, 4, { action: 'status' }), 'invalid_session_id')

  // Explicit stop disables sharing.
  const stopped = await service.handle(0, 5, { action: 'stop' })
  assert.equal(stopped.state, 'off')
  assert.equal(stopped.enabled, false)
  assert.equal(stopCount, 1)

  // Close is idempotent, unsubscribes pushes, and blocks subsequent calls.
  await Promise.all([service.close(), service.close()])
  assert.equal(stopCount, 2)
  assert.equal(subscribers.size, 0)
  await expectErrorCode(service.handle(0, 6, { action: 'status' }), 'operation_restricted')
  await expectErrorCode(service.handle(0, 7, { action: 'disconnectAll' }), 'operation_restricted')

  clientA.close()
  clientB.close()
  await rdHost.dispose()

  // 3. Backend without disconnectAllViewers fails loudly with unsupported_op (never fakes success).
  const legacyService = new LiveSharingService(createServiceCtx([]), {
    subscribe: () => () => {},
    async status() {
      return {
        revision: 1,
        supported: true,
        listening: true,
        installed: true,
        enabled: true,
        permissionsReady: true,
        viewerCount: 1,
        state: 'sharing',
      }
    },
    async install() {
      throw new Error('unused')
    },
    async start() {
      throw new Error('unused')
    },
    async stop() {
      return {
        revision: 2,
        supported: true,
        listening: true,
        installed: true,
        enabled: false,
        permissionsReady: true,
        viewerCount: 0,
        state: 'off',
      }
    },
  })
  await expectErrorCode(legacyService.handle(0, 1, { action: 'disconnectAll' }), 'unsupported_op')
  await legacyService.close()
}

export async function verifyLiveNativeSharingIntegration({ LiveNative, LiveSharingService }) {
  const profile = await mkdtemp(join(tmpdir(), 'kettu-live-sharing-native-'))
  let computerUseEnabled = false
  let allowRemoteAgentAutomation = false
  let bridgeDisconnectCalls = 0
  let bridgeStopCalls = 0
  let stateListener = null
  const bridgeState = {
    version: '1.0.0',
    permissions: { screenRecording: true, accessibility: true },
    permissionsReady: true,
    hardwareEncoder: false,
    displays: [
      {
        id: 'disp-1',
        index: 0,
        name: 'Main Display',
        width: 1920,
        height: 1080,
        scaleFactor: 2,
        primary: true,
      },
    ],
  }
  const bridge = {
    get state() {
      return structuredClone(bridgeState)
    },
    get runState() {
      return { state: 'running' }
    },
    onStateChange(fn) {
      stateListener = fn
      return () => {
        if (stateListener === fn) stateListener = null
      }
    },
    onRunStateChange() {
      return () => {}
    },
    async ensureStarted() {
      return structuredClone(bridgeState)
    },
    async probe() {
      return structuredClone(bridgeState)
    },
    async requestPermission() {
      return structuredClone(bridgeState)
    },
    async openViewerStreams() {
      return {
        async sendControl() {},
        onControl() {
          return () => {}
        },
        onVideoBytes() {
          return () => {}
        },
        onClose() {
          return () => {}
        },
        async close() {},
      }
    },
    async disconnectAll() {
      bridgeDisconnectCalls += 1
    },
    async stop() {
      bridgeStopCalls += 1
    },
  }

  const fakeSettings = {
    snapshot: () => ({
      remote: { name: 'Studio Mac' },
      remoteDesktop: {
        enabled: false,
        smartModifierMap: true,
        autoLockOnDisconnect: false,
        defaultQuality: 'auto',
      },
      computerUse: {
        enabled: computerUseEnabled,
        allowRemoteAgentAutomation,
      },
      updates: { channel: 'stable' },
    }),
  }

  const native = new LiveNative(profile, fakeSettings, {
    platform: 'darwin',
    arch: 'arm64',
    appVersion: '1.8.0',
    bridge,
    logWriter: () => {},
  })

  try {
    const emitted = []
    const service = new LiveSharingService(createServiceCtx(emitted), native)

    // Initial status & idempotent disconnectAll while off.
    const initial = await service.handle(0, 1, { action: 'status' })
    assert.equal(initial.state, 'off')
    const offDisconnect = await service.handle(0, 2, { action: 'disconnectAll' })
    assert.equal(offDisconnect.state, 'off')
    assert.equal(offDisconnect.enabled, false)
    assert.ok(offDisconnect.revision > initial.revision)

    // Verify LiveNative wires dynamic computerUse & allowRemoteAgentAutomation into RemoteDesktopHostService
    // without extra tightening beyond upstream settings.
    const rdService = native.ensureRemoteDesktopService()
    const agentCaller = {
      agentName: 'Claude',
      sourceSessionId: 'sess-1',
      sourceHostName: 'Remote Mac',
    }
    const offComputerUse = await rdService.handleAgentCall(
      'remote-mac',
      agentCaller,
      'computer_screen_snapshot',
      {},
    )
    assert.equal(offComputerUse.isError, true)
    assert.match(offComputerUse.structuredContent?.message ?? '', /Computer use is turned off/i)

    computerUseEnabled = true
    const offRemoteAuto = await rdService.handleAgentCall(
      'remote-mac',
      agentCaller,
      'computer_screen_snapshot',
      {},
    )
    assert.equal(offRemoteAuto.isError, true)
    assert.match(
      offRemoteAuto.structuredContent?.message ?? '',
      /Remote Agent automation is turned off/i,
    )

    allowRemoteAgentAutomation = true
    const pastPolicyGates = await rdService.handleAgentCall(
      'remote-mac',
      agentCaller,
      'computer_screen_snapshot',
      {},
    )
    assert.doesNotMatch(
      pastPolicyGates.structuredContent?.message ?? '',
      /Computer use is turned off|Remote Agent automation is turned off/i,
    )

    // Concurrent disconnectAll + stop race must leave sharing cleanly stopped (never revived).
    const [discSnap, stopSnap] = await Promise.all([
      service.handle(0, 3, { action: 'disconnectAll' }),
      service.handle(0, 4, { action: 'stop' }),
    ])
    assert.equal(discSnap.enabled, false)
    assert.equal(stopSnap.state, 'off')
    assert.equal(stopSnap.enabled, false)
    assert.ok(bridgeDisconnectCalls >= 1)
    assert.ok(bridgeStopCalls >= 1)

    // Permission revocation on macOS revokes Data Lane and keeps state failed even if disconnectAll runs.
    native.sharingEnabled = true
    native.phase = 'ready'
    native.verifiedRemoteDesktop = {
      version: '1.0.0',
      binaryPath: '/synthetic/rd',
      permissions: ['screen.capture', 'input.inject'],
    }
    let laneUnregistered = false
    native.attachedRouter = {
      register() {
        return () => {}
      },
    }
    native.unregisterDataLane = () => {
      laneUnregistered = true
    }
    bridgeState.permissions.screenRecording = false
    bridgeState.permissionsReady = false
    stateListener?.(structuredClone(bridgeState))
    native.handleRemoteDesktopRuntimeUpdate()
    assert.equal(laneUnregistered, true)
    const afterRevoke = await service.handle(0, 5, { action: 'disconnectAll' })
    assert.equal(afterRevoke.state, 'failed')
    assert.equal(afterRevoke.enabled, false)
    assert.equal(afterRevoke.reason, 'permissions_required')

    // After closing LiveNative, automation callbacks fail closed and sharing rejects requests.
    await service.close()
    await native.close()
    await expectErrorCode(native.disconnectAllViewers(), 'operation_restricted')
  } finally {
    await native.close()
    await rm(profile, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const server = await createServer({
    root: previewDir,
    configFile: false,
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    resolve: { alias: { '@shared': sharedDir } },
  })
  try {
    const mod = await server.ssrLoadModule(
      pathToFileURL(fileURLToPath(new URL('./live-sharing.ts', import.meta.url))).href,
    )
    const nativeMod = await server.ssrLoadModule(
      pathToFileURL(fileURLToPath(new URL('./live-native.ts', import.meta.url))).href,
    )
    const hostMod = await server.ssrLoadModule(
      pathToFileURL(`${root}/src/host-services/remote-desktop/host-service.ts`).href,
    )
    await verifyLiveSharing({
      LiveSharingService: mod.LiveSharingService,
      parseSharingRequest: mod.parseSharingRequest,
      RemoteDesktopHostService: hostMod.RemoteDesktopHostService,
    })
    await verifyLiveNativeSharingIntegration({
      LiveNative: nativeMod.LiveNative,
      LiveSharingService: mod.LiveSharingService,
    })
    console.log('Live sharing service checks passed.')
  } finally {
    await server.close()
  }
}
