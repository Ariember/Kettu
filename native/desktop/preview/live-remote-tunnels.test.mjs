// Isolated unit tests for `native/desktop/preview/live-remote-tunnels.ts`.
// Uses only in-memory doubles (fake MuxStream, fake loopback server, fake RemoteHub):
// never binds real network sockets or connects to any external host.
import assert from 'node:assert/strict'
import console from 'node:console'
import { EventEmitter } from 'node:events'
import path from 'node:path'
import process from 'node:process'
import { runnerImport as viteRunnerImport } from 'vite'

const kernelOverride = process.env.KETTU_TEST_KERNEL_FILE
const runnerImport = kernelOverride
  ? (entry, opts) =>
      viteRunnerImport(entry, {
        ...opts,
        define: { ...opts?.define, __KETTU_KERNEL_FILE__: JSON.stringify(kernelOverride) },
      })
  : (await import('./host-import.mjs')).runnerImport

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

const {
  module: { LiveRemoteTunnelsService },
} = await runnerImport(path.join(import.meta.dirname, 'live-remote-tunnels.ts'), options)
const {
  module: { hostSettingsPart },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/remote/host-admin.ts'),
  options,
)
const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)
const {
  module: { PortRequestError },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'),
  options,
)

function createMockMuxStream(chunks = []) {
  const dataListeners = new Set()
  const endListeners = new Set()
  const closeListeners = new Set()
  let closed = false
  let localEnded = false
  return {
    get closed() {
      return closed
    },
    get localEnded() {
      return localEnded
    },
    sendCredit: 65536,
    onData(fn) {
      dataListeners.add(fn)
      return () => dataListeners.delete(fn)
    },
    onEnd(fn) {
      endListeners.add(fn)
      return () => endListeners.delete(fn)
    },
    onClose(fn) {
      closeListeners.add(fn)
      return () => closeListeners.delete(fn)
    },
    consume() {},
    async write() {},
    async end() {
      localEnded = true
      queueMicrotask(() => {
        if (closed) return
        for (const chunk of chunks) {
          for (const fn of dataListeners) fn(chunk)
        }
        for (const fn of endListeners) fn()
        closed = true
        for (const fn of closeListeners) fn(undefined)
      })
    },
    async cancel() {
      if (closed) return
      closed = true
      for (const fn of closeListeners) fn(undefined)
    },
  }
}

let nextLocalPort = 41000
const createdServers = []
const mockListenLoopback = async (requestedPort) => {
  const port = requestedPort > 0 ? requestedPort : ++nextLocalPort
  const server = new EventEmitter()
  let closed = false
  server.isClosed = () => closed
  server.close = (cb) => {
    closed = true
    cb?.()
    return server
  }
  server.address = () => ({ port, address: '127.0.0.1', family: 'IPv4' })
  createdServers.push(server)
  return { server, port }
}

const HOST_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
const HOST_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
const shown = new Set([HOST_A, HOST_B])
const subscribers = new Set()

const stateByHost = {
  [HOST_A]: {
    generation: 3,
    remoteDataControl: true,
    settings: (() => {
      const s = structuredClone(DEFAULT_SETTINGS)
      s.remote.allowUserForwards = true
      s.remote.allowLanForwards = false
      return s
    })(),
    ports: [
      { host: '127.0.0.1', port: 5173, process: 'vite --secret-token=NEVER' },
      { host: '::1', port: 3000, process: 'node' },
    ],
    listPortsUnsupported: false,
    activeTunnels: [
      {
        id: 'act-1',
        deviceId: 'dev-phone',
        deviceName: 'Phone',
        host: '127.0.0.1',
        port: 5173,
        via: 'direct',
        openedAt: 1_700_000_000_000,
      },
    ],
  },
  [HOST_B]: {
    generation: 2,
    remoteDataControl: false,
    settings: (() => {
      const s = structuredClone(DEFAULT_SETTINGS)
      s.remote.allowUserForwards = false
      s.remote.allowLanForwards = false
      return s
    })(),
    ports: [],
    listPortsUnsupported: true,
    activeTunnels: [],
  },
}

const streamCalls = []
const adminCalls = []

const hub = {
  list() {
    return [
      {
        id: HOST_A,
        name: 'Host A',
        platform: 'linux',
        online: true,
        state: 'online',
        version: '1.0.0',
        via: 'direct',
      },
      {
        id: HOST_B,
        name: 'Host B',
        platform: 'linux',
        online: true,
        state: 'online',
        version: '1.0.0',
        via: 'relay',
      },
    ]
  },
  settingsGeneration(hostId) {
    return stateByHost[hostId]?.generation ?? null
  },
  viaOfHost(hostId) {
    return hostId === HOST_A ? 'direct' : 'relay'
  },
  dataControlPort(hostId) {
    const entry = stateByHost[hostId]
    assert.ok(entry, `unexpected hostId ${hostId}`)
    return {
      generation: entry.generation,
      async info() {
        return {
          name: hostId,
          version: '1.0.0',
          platform: 'linux',
          remoteDataControl: entry.remoteDataControl,
        }
      },
      async settingsGet() {
        return hostSettingsPart(entry.settings)
      },
      async settingsUpdate(patch) {
        adminCalls.push([hostId, 'settings.update', patch])
        if (patch.remote?.allowUserForwards !== undefined) {
          entry.settings.remote.allowUserForwards = patch.remote.allowUserForwards
        }
        if (patch.remote?.allowLanForwards !== undefined) {
          entry.settings.remote.allowLanForwards = patch.remote.allowLanForwards
        }
        return hostSettingsPart(entry.settings)
      },
      async forwardsStatus() {
        return {
          enabled: entry.settings.remote.allowUserForwards,
          activeTunnels: structuredClone(entry.activeTunnels),
        }
      },
      async disconnectAllForwards() {
        adminCalls.push([hostId, 'forwards.disconnectAll'])
        entry.activeTunnels = []
        return { enabled: entry.settings.remote.allowUserForwards, activeTunnels: [] }
      },
      async listHostPorts() {
        adminCalls.push([hostId, 'forwards.listPorts'])
        if (entry.listPortsUnsupported) {
          throw new PortRequestError({ code: 'unknown_method', message: 'not supported' })
        }
        return structuredClone(entry.ports)
      },
      async inboxStatus() {
        throw new Error('not used here')
      },
    }
  },
  async openDataStream(hostId, target, meta) {
    streamCalls.push([hostId, target, meta])
    const entry = stateByHost[hostId]
    if (!entry.settings.remote.allowUserForwards) {
      throw new PortRequestError({ code: 'forbidden', message: 'Port forwarding disabled' })
    }
    if (target.service === 'ports') {
      const payload = new TextEncoder().encode(
        JSON.stringify([{ host: '127.0.0.1', port: 8080, process: 'python3' }]),
      )
      return createMockMuxStream([payload])
    }
    if (target.service === 'forward') {
      if (meta?.port === 9999) {
        throw new PortRequestError({ code: 'forbidden', message: 'Blocked port' })
      }
      return createMockMuxStream()
    }
    throw new PortRequestError({ code: 'unknown_method', message: 'unknown' })
  },
  async openDataStreamForGeneration(hostId, generation, target, meta) {
    if (stateByHost[hostId]?.generation !== generation) {
      throw new PortRequestError({ code: 'unavailable', message: 'stale generation' })
    }
    return this.openDataStream(hostId, target, meta)
  },
  subscribe(listener) {
    subscribers.add(listener)
    return () => subscribers.delete(listener)
  },
}

const service = new LiveRemoteTunnelsService(hub, {
  listenLoopback: mockListenLoopback,
  isBlockedLocalPort: (port) => port === 49999,
})

try {
  // 1. Modern host status discovers sanitized ports (no CLI args) and active forwards.
  const statusA = await service.handle(
    { action: 'hostTunnels', hostId: HOST_A, generation: 3, op: 'status' },
    shown,
  )
  assert.equal(statusA.remoteDataControl, true)
  assert.equal(statusA.allowUserForwards, true)
  assert.equal(statusA.allowLanForwards, false)
  assert.equal(statusA.activeForwards.length, 1)
  assert.deepEqual(statusA.ports, [
    { host: '::1', port: 3000, process: 'node' },
    { host: '127.0.0.1', port: 5173, process: 'vite' },
  ])
  assert.equal(JSON.stringify(statusA).includes('NEVER'), false)

  // Legacy host stays read-only and refuses toggles/disconnectAll.
  const statusB = await service.handle(
    { action: 'hostTunnels', hostId: HOST_B, generation: 2, op: 'status' },
    shown,
  )
  assert.equal(statusB.remoteDataControl, false)
  assert.equal(statusB.allowUserForwards, false)
  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: HOST_B,
        generation: 2,
        op: 'setToggle',
        field: 'allowUserForwards',
        value: true,
      },
      shown,
    ),
    { code: 'operation_restricted' },
  )

  // Unshown host & stale generation are rejected.
  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: 'cccccccccccccccccccccccccccccccc',
        generation: 1,
        op: 'status',
      },
      shown,
    ),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    service.handle({ action: 'hostTunnels', hostId: HOST_A, generation: 2, op: 'status' }, shown),
    { code: 'session_closed' },
  )

  // 2. Fallback to Data Lane `core:ports` when `forwards.listPorts` is unsupported.
  stateByHost[HOST_A].listPortsUnsupported = true
  const fallbackPorts = await service.handle(
    { action: 'hostTunnels', hostId: HOST_A, generation: 3, op: 'refreshPorts' },
    shown,
  )
  assert.deepEqual(fallbackPorts.ports, [{ host: '127.0.0.1', port: 8080, process: 'python3' }])
  stateByHost[HOST_A].listPortsUnsupported = false

  // 3. Open built-in client tunnel from discovered port & custom target; LAN target blocked while LAN off.
  const opened1 = await service.handle(
    { action: 'hostTunnels', hostId: HOST_A, generation: 3, op: 'openTunnel', remotePort: 5173 },
    shown,
  )
  assert.equal(opened1.opened.localHost, '127.0.0.1')
  assert.equal(opened1.opened.remoteHost, '127.0.0.1')
  assert.equal(opened1.opened.remotePort, 5173)
  assert.equal(opened1.opened.via, 'direct')
  assert.equal(opened1.snapshot.clientTunnels.length, 1)

  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: HOST_A,
        generation: 3,
        op: 'openTunnel',
        target: '192.168.1.25:8080',
      },
      shown,
    ),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: HOST_A,
        generation: 3,
        op: 'openTunnel',
        target: 'not-a-port',
      },
      shown,
    ),
    { code: 'invalid_request' },
  )
  // Blocked remote port surfaces operation_restricted (preflight forbidden).
  await assert.rejects(
    service.handle(
      { action: 'hostTunnels', hostId: HOST_A, generation: 3, op: 'openTunnel', remotePort: 9999 },
      shown,
    ),
    { code: 'operation_restricted' },
  )
  // Reserved local port is refused.
  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: HOST_A,
        generation: 3,
        op: 'openTunnel',
        remotePort: 3000,
        localPort: 49999,
      },
      shown,
    ),
    { code: 'operation_restricted' },
  )

  // 4. Enable LAN forwarding, open LAN tunnel, then disable LAN forwarding -> drops only LAN tunnel.
  const lanOn = await service.handle(
    {
      action: 'hostTunnels',
      hostId: HOST_A,
      generation: 3,
      op: 'setToggle',
      field: 'allowLanForwards',
      value: true,
    },
    shown,
  )
  assert.equal(lanOn.allowLanForwards, true)

  const openedLan = await service.handle(
    {
      action: 'hostTunnels',
      hostId: HOST_A,
      generation: 3,
      op: 'openTunnel',
      target: '192.168.1.25:8080',
    },
    shown,
  )
  assert.equal(openedLan.opened.remoteHost, '192.168.1.25')
  assert.equal(openedLan.opened.remotePort, 8080)
  assert.equal(openedLan.snapshot.clientTunnels.length, 2)

  const lanOff = await service.handle(
    {
      action: 'hostTunnels',
      hostId: HOST_A,
      generation: 3,
      op: 'setToggle',
      field: 'allowLanForwards',
      value: false,
    },
    shown,
  )
  assert.equal(lanOff.allowLanForwards, false)
  assert.equal(lanOff.clientTunnels.length, 1)
  assert.equal(lanOff.clientTunnels[0].id, opened1.opened.id)

  // 5. Close tunnel enforces host ownership & closes the local loopback server.
  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: HOST_B,
        generation: 2,
        op: 'closeTunnel',
        tunnelId: opened1.opened.id,
      },
      shown,
    ),
    { code: 'not_found' },
  )
  const closed = await service.handle(
    {
      action: 'hostTunnels',
      hostId: HOST_A,
      generation: 3,
      op: 'closeTunnel',
      tunnelId: opened1.opened.id,
    },
    shown,
  )
  assert.equal(closed.closedId, opened1.opened.id)
  assert.equal(closed.snapshot.clientTunnels.length, 0)

  // 6. disconnectAll requires confirmed: true and drops both remote active & local client tunnels.
  await service.handle(
    { action: 'hostTunnels', hostId: HOST_A, generation: 3, op: 'openTunnel', target: '3000' },
    shown,
  )
  assert.equal(service.listClientTunnels(HOST_A).length, 1)
  await assert.rejects(
    service.handle(
      {
        action: 'hostTunnels',
        hostId: HOST_A,
        generation: 3,
        op: 'disconnectAll',
        confirmed: false,
      },
      shown,
    ),
    { code: 'invalid_request' },
  )
  const disconnectedAll = await service.handle(
    {
      action: 'hostTunnels',
      hostId: HOST_A,
      generation: 3,
      op: 'disconnectAll',
      confirmed: true,
    },
    shown,
  )
  assert.equal(disconnectedAll.activeForwards.length, 0)
  assert.equal(disconnectedAll.clientTunnels.length, 0)

  // 7. Hub closed/resync events automatically close local client tunnels for that host.
  await service.handle(
    { action: 'hostTunnels', hostId: HOST_A, generation: 3, op: 'openTunnel', target: '5173' },
    shown,
  )
  assert.equal(service.listClientTunnels(HOST_A).length, 1)
  for (const fn of subscribers) fn({ type: 'closed', hostId: HOST_A })
  assert.equal(service.listClientTunnels(HOST_A).length, 0)

  // 8. End-to-end LiveServices + live-protocol wiring for the desktop-local `tunnels` service.
  const [{ module: protoMod }, { module: servicesMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-protocol.ts'), {
      ...options,
      plugins: [
        {
          name: 'kettu-test-virtual-page-runtime',
          resolveId(id) {
            return id === 'virtual:kettu-page-runtime' ? '\0virtual:kettu-page-runtime' : null
          },
          load(id) {
            return id === '\0virtual:kettu-page-runtime' ? 'export default ""\n' : null
          },
        },
      ],
    }),
    runnerImport(path.join(import.meta.dirname, 'live-services.ts'), {
      ...options,
      plugins: [
        {
          name: 'kettu-test-virtual-page-runtime',
          resolveId(id) {
            return id === 'virtual:kettu-page-runtime' ? '\0virtual:kettu-page-runtime' : null
          },
          load(id) {
            return id === '\0virtual:kettu-page-runtime' ? 'export default ""\n' : null
          },
        },
      ],
    }),
  ])
  assert.ok(protoMod.services.includes('tunnels'))
  assert.ok(protoMod.DESKTOP_LOCAL_SERVICES.has('tunnels'))
  assert.ok(!protoMod.ALLOWED_REMOTE_SERVICES.has('tunnels'))

  const makeBindings = () => ({
    port: {
      async request(method) {
        throw new Error(`unexpected local port request: ${method}`)
      },
    },
    sessionDirectory: { get: () => undefined, list: () => [] },
    projectForPin: () => undefined,
    restoredProject: async () => undefined,
    listed: () => false,
    activeOptions: () => undefined,
    draftOptions: () => undefined,
    project: () => '',
    workspace: () => '',
    session: () => '',
  })

  // Remote-mode LiveServices must reject `tunnels` as a desktop-local service.
  const remoteFrames = []
  const remoteServices = new servicesMod.LiveServices(
    makeBindings(),
    (frame) => remoteFrames.push(frame),
    undefined,
    true,
  )
  remoteServices.process({
    op: 'service',
    id: 0,
    service: 'tunnels',
    token: 1,
    data: { op: 'status', hostId: HOST_A, generation: 3 },
  })
  await remoteServices.drain()
  assert.equal(remoteFrames.find((f) => f.token === 1)?.error, 'operation_restricted')
  await remoteServices.close()

  // Local-mode LiveServices routes `service: 'tunnels'` end-to-end through TunnelsService.
  const localFrames = []
  const localServices = new servicesMod.LiveServices(
    makeBindings(),
    (frame) => localFrames.push(frame),
    {
      profile: path.join(import.meta.dirname, '.never-used-tunnels-profile'),
      settings: {
        locale: () => 'en',
        cloud: () => false,
        snapshot: () => structuredClone(DEFAULT_SETTINGS),
      },
      agentsReady: async () => {},
      remoteHub: hub,
      tunnelsOptions: {
        listenLoopback: mockListenLoopback,
        isBlockedLocalPort: (p) => p === 54321,
      },
    },
  )
  localServices.process({
    op: 'service',
    id: 1,
    service: 'tunnels',
    token: 10,
    data: { op: 'status', hostId: HOST_A, generation: 3 },
  })
  localServices.process({
    op: 'service',
    id: 0,
    service: 'tunnels',
    token: 11,
    data: { op: 'status', hostId: 'unknown-host', generation: 3 },
  })
  localServices.process({
    op: 'service',
    id: 0,
    service: 'tunnels',
    token: 12,
    data: { op: 'status', hostId: HOST_A, generation: 3 },
  })
  localServices.process({
    op: 'service',
    id: 0,
    service: 'tunnels',
    token: 13,
    data: { op: 'openTunnel', hostId: HOST_A, generation: 3, target: '3000' },
  })
  await localServices.drain()
  assert.equal(localFrames.find((f) => f.token === 10)?.error, 'invalid_session_id')
  assert.equal(localFrames.find((f) => f.token === 11)?.error, 'operation_restricted')
  const wiredStatus = localFrames.find((f) => f.token === 12)?.data
  assert.equal(wiredStatus?.hostId, HOST_A)
  assert.equal(wiredStatus?.remoteDataControl, true)
  const wiredOpen = localFrames.find((f) => f.token === 13)?.data
  assert.equal(wiredOpen?.opened?.remotePort, 3000)
  assert.equal(wiredOpen?.snapshot?.clientTunnels?.length, 1)

  // Closing LiveServices tears down the open tunnel listener before closing RemoteHub.
  await localServices.close()

  assert.ok(
    createdServers.every((s) => s.isClosed()),
    'every mock loopback server must be closed',
  )
  assert.ok(streamCalls.length > 0)
  assert.ok(adminCalls.length > 0)
  console.log('Live remote tunnels & loopback port discovery tests passed.')
} finally {
  service.close()
}
