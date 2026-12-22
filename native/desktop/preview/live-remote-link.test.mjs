// Standalone end-to-end verification of `RemoteHub` + `HostsService` over real
// `HostClient`, `HostStore`, `PairingCodes`, and `RemoteServer` using only in-memory
// `memoryTransports` and `memoryPorts` (zero network, zero sockets, zero real credentials).
// Run with `node native/desktop/preview/live-remote-link.test.mjs`.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setTimeout } from 'node:timers'

const TEST_ADDR = { host: '127.0.0.1', port: 47822 }
const UNKNOWN_HOST_ID = 'ffffffffffffffffffffffffffffffff'
const SILENT_LOG = () => {}

const FAKE_PROJECTS = [
  {
    path: '/workspace/demo',
    name: 'demo',
    missing: false,
    pinnedAt: null,
    archivedAt: null,
  },
]

const FAKE_SESSIONS = [
  {
    id: 'sess-remote-1',
    agentId: 'codex',
    projectPath: '/workspace/demo',
    title: 'Remote Session',
    createdAt: 1_700_000_100_000,
    updatedAt: 1_700_000_200_000,
    permissionCount: 0,
    status: 'ready',
    origin: 'user',
    pinnedAt: null,
    archivedAt: null,
  },
]

const FAKE_AGENTS = [
  {
    id: 'codex',
    name: 'Codex',
    state: 'ready',
    registered: true,
  },
]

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

function assertNoSecrets(value, extraSecrets = []) {
  const serialized = JSON.stringify(value)
  for (const marker of [
    'kettu.sh/pair#',
    'publicKey',
    'identityFile',
    '-----BEGIN',
    'detail',
    ...extraSecrets,
  ]) {
    if (!marker) continue
    assert.ok(!serialized.includes(marker), `Payload must never leak sensitive marker`)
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

function tryPort(hub, hostId) {
  try {
    return hub.port(hostId)
  } catch {
    return null
  }
}

function waitForOnlinePort(hub, hostId, label) {
  return waitFor(
    () => {
      const onlineRow = hub.list().some((h) => h.id === hostId && h.online)
      if (!onlineRow) return null
      const client = hub.client()
      if (typeof client.online === 'function' && !client.online(hostId)) return null
      return tryPort(hub, hostId)
    },
    { label },
  )
}

export async function verifyLiveRemoteLink(deps) {
  const {
    RemoteHub,
    HostsService,
    RemoteWorkspaceService,
    RemoteServer,
    ActivityLog,
    DeviceStore,
    PairingCodes,
    memoryPorts,
    memoryTransports,
    generateKeyPair,
    deviceId,
  } = deps

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-remote-link-test-'))
  const hostDir = path.join(root, 'host')
  const clientProfile = path.join(root, 'client-profile')
  await mkdir(hostDir, { recursive: true })
  await mkdir(clientProfile, { recursive: true })

  const cleanups = []
  let serverStopped = false

  try {
    const [devices, activity, hostKey] = await Promise.all([
      DeviceStore.load(hostDir, SILENT_LOG),
      ActivityLog.load(hostDir, SILENT_LOG),
      generateKeyPair(),
    ])
    const expectedHostId = await deviceId(hostKey.publicKey)

    const serverPairingStates = []
    const pairing = new PairingCodes({
      hostKey: hostKey.publicKey,
      addresses: () => [TEST_ADDR],
      send: (codeId, state) => {
        serverPairingStates.push({ codeId, state })
      },
    })

    const receivedRpcs = []
    const agentPorts = []
    const server = new RemoteServer({
      staticKey: hostKey,
      devices,
      activity,
      pairing,
      host: {
        name: 'LabBox',
        platform: 'linux',
        version: '0.0.0-test',
      },
      uploads: path.join(hostDir, 'uploads'),
      resumeMs: 100,
      openAgentPort: async (device) => {
        const [remoteEnd, agentEnd] = memoryPorts()
        const record = { closed: false, device }
        agentPorts.push(record)
        agentEnd.onClose(() => {
          record.closed = true
        })
        agentEnd.onMessage((data) => {
          if (!data || typeof data !== 'object' || data.type !== 'request') return
          const { id, method, params } = data
          if (typeof id !== 'number' || typeof method !== 'string') return
          receivedRpcs.push({ method, params })
          if (method === 'projects.list') {
            agentEnd.send({ type: 'response', id, result: FAKE_PROJECTS })
            return
          }
          if (method === 'sessions.list') {
            agentEnd.send({ type: 'response', id, result: FAKE_SESSIONS })
            return
          }
          if (method === 'agents.list' || method === 'agents.check') {
            agentEnd.send({ type: 'response', id, result: FAKE_AGENTS })
            return
          }
          if (method === 'agents.options') {
            agentEnd.send({ type: 'response', id, result: [] })
            return
          }
          if (method === 'agents.readOptions' || method === 'agents.readFirstOptions') {
            agentEnd.send({ type: 'response', id, result: null })
            return
          }
          agentEnd.send({
            type: 'error',
            id,
            error: { code: 'unknown_method', message: 'unsupported test method' },
          })
        })
        return remoteEnd
      },
      changed: () => {},
      log: SILENT_LOG,
    })
    cleanups.push(async () => {
      serverStopped = true
      await server.stop('stopping')
    })

    const connect = async (address, signal) => {
      if (
        serverStopped ||
        signal.aborted ||
        address.host !== TEST_ADDR.host ||
        address.port !== TEST_ADDR.port
      ) {
        throw new Error('unreachable')
      }
      const [deviceSide, hostSide] = memoryTransports()
      server.accept(hostSide, 'direct')
      return deviceSide
    }

    const createClientStack = () => {
      const emitted = []
      const hubEvents = []
      const hub = new RemoteHub(clientProfile, {
        cipher: makeTestCipher(),
        requestTimeoutMs: 2_000,
        clientOptions: {
          networkCheckMs: null,
          retryDelay: () => 25,
          connect,
        },
      })
      const unsubHub = hub.subscribe((event) => hubEvents.push(event))
      const service = new HostsService(
        {
          profile: clientProfile,
          locale: () => 'en',
          cloud: () => false,
          emit(id, data) {
            emitted.push({ id, data })
          },
        },
        hub,
      )
      cleanups.push(async () => {
        unsubHub()
        await service.close().catch(() => {})
        await hub.close().catch(() => {})
      })
      return { hub, service, emitted, hubEvents }
    }

    // 1. Pair through real HostsService -> RemoteHub -> HostClient -> RemoteServer -> PairingCodes.
    const stack1 = createClientStack()
    let token = 0

    const initial = await stack1.service.handle(0, ++token, { action: 'list' })
    assert.equal(initial.revision, 1)
    assert.deepEqual(initial.hosts, [])
    assert.equal(initial.pairing, null)
    await assert.rejects(
      () => stack1.service.handle(0, ++token, { action: 'reconnect', hostId: UNKNOWN_HOST_ID }),
      { name: 'PreviewError', code: 'not_found' },
    )

    pairing.open(1)
    const waitingState = serverPairingStates.find(
      (entry) => entry.codeId === 1 && entry.state.state === 'waiting',
    )
    assert.ok(waitingState && waitingState.state.link, 'PairingCodes must emit waiting link')
    const link = waitingState.state.link
    const secretFragment = link.slice(link.indexOf('#') + 1)

    const pairStart = assertNoSecrets(
      await stack1.service.handle(0, ++token, { action: 'pair', link }),
      [link, secretFragment],
    )
    assert.equal(pairStart.pairing?.mode, 'link')
    assert.equal(pairStart.pairing?.phase, 'connecting')

    const serverConfirm = await waitFor(
      () =>
        serverPairingStates.find((entry) => entry.codeId === 1 && entry.state.state === 'confirm')
          ?.state ?? null,
      { label: 'server confirm state' },
    )
    const clientConfirm = await waitFor(
      () =>
        stack1.emitted.find((entry) => entry.data.pairing?.phase === 'confirm')?.data.pairing ??
        null,
      { label: 'client confirm state' },
    )
    assert.equal(typeof serverConfirm.code, 'string')
    assert.equal(serverConfirm.code.length, 6)
    assert.equal(clientConfirm.confirmCode, serverConfirm.code)
    for (const entry of stack1.emitted) {
      assertNoSecrets(entry.data, [link, secretFragment])
    }

    // Accept pairing on the host side and wait for client added + online + active main port.
    pairing.answer(1, { add: true, name: 'Test Desktop' })

    const addedSnap = await waitFor(
      () =>
        stack1.emitted.find(
          (entry) =>
            entry.data.pairing?.phase === 'added' &&
            entry.data.hosts.some((h) => h.id === expectedHostId && h.online),
        )?.data ?? null,
      { label: 'client added & online snapshot' },
    )
    assertNoSecrets(addedSnap, [link, secretFragment])
    assert.equal(addedSnap.pairing.addedHostId, expectedHostId)
    assert.equal(addedSnap.pairing.addedHostName, 'LabBox')
    const pairedHost = addedSnap.hosts.find((h) => h.id === expectedHostId)
    assert.equal(pairedHost.online, true)
    assert.equal(pairedHost.state, 'online')
    assert.equal(pairedHost.via, 'direct')

    // HostStore persisted the paired host under the temporary client profile, and DeviceStore recorded this desktop.
    assert.equal(devices.list().length, 1)
    const persistedHosts = JSON.parse(
      await readFile(path.join(clientProfile, 'remote', 'hosts.json'), 'utf8'),
    )
    assert.equal(
      persistedHosts.hosts.some((h) => h.id === expectedHostId),
      true,
    )

    // Snapshot-bound known-ID checks reject unknown IDs and stale revisions.
    const dismissed = assertNoSecrets(
      await stack1.service.handle(0, ++token, { action: 'dismissPairing' }),
      [link, secretFragment],
    )
    assert.equal(dismissed.pairing, null)
    await assert.rejects(
      () => stack1.service.handle(0, ++token, { action: 'reconnect', hostId: UNKNOWN_HOST_ID }),
      { name: 'PreviewError', code: 'not_found' },
    )
    await assert.rejects(
      () =>
        stack1.service.handle(0, ++token, {
          action: 'remove',
          hostId: expectedHostId,
          confirmed: true,
          expectedRevision: dismissed.revision - 1,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )

    // 2. Read remote `projects.list` and `sessions.list` over the real Noise-encrypted link.
    const req1 = await waitForOnlinePort(stack1.hub, expectedHostId, 'initial online main port')
    const projects1 = await req1.request('projects.list', undefined)
    assert.deepEqual(projects1, FAKE_PROJECTS)

    const listParams = { projectPath: '/workspace/demo', excludeArchived: true }
    const sessions1 = await req1.request('sessions.list', listParams)
    assert.deepEqual(sessions1, FAKE_SESSIONS)

    assert.equal(receivedRpcs.length, 2)
    assert.equal(receivedRpcs[0].method, 'projects.list')
    assert.equal(receivedRpcs[1].method, 'sessions.list')
    assert.deepEqual(receivedRpcs[1].params, listParams)
    // Side browser stays disabled on GPUI RemoteHub.
    assert.equal(agentPorts[0].device.browser, undefined)

    // 3. Closing client side makes further RPCs and port lookups fail cleanly.
    await stack1.service.close()
    await stack1.hub.close()
    await assert.rejects(() => req1.request('projects.list', undefined), {
      name: 'PreviewError',
      code: 'session_closed',
    })
    assert.throws(() => stack1.hub.port(expectedHostId), {
      name: 'PreviewError',
      code: 'session_closed',
    })
    await assert.rejects(() => stack1.service.handle(0, ++token, { action: 'list' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })

    // 4. Reloading from the same profile binds the persisted known host ID without re-pairing,
    // serves RPCs over Noise IK, and fails RPCs once the remote server closes.
    const stack2 = createClientStack()
    const reloaded = await stack2.service.handle(0, ++token, { action: 'list' })
    assert.equal(
      reloaded.hosts.some((h) => h.id === expectedHostId),
      true,
    )

    const req2 = await waitForOnlinePort(
      stack2.hub,
      expectedHostId,
      'known-ID reconnect online main port',
    )
    assert.deepEqual(await req2.request('projects.list', undefined), FAKE_PROJECTS)
    assert.deepEqual(await req2.request('sessions.list', {}), FAKE_SESSIONS)
    assert.equal(receivedRpcs.length, 4)

    // Optional real RemoteWorkspaceService check when available in the worktree.
    const workspaceEvents = []
    let workspace = null
    let openedWorkspaceId = null
    if (RemoteWorkspaceService) {
      let localPortTouched = false
      workspace = new RemoteWorkspaceService(
        {
          profile: clientProfile,
          locale: () => 'en',
          cloud: () => false,
          port: {
            request() {
              localPortTouched = true
              return Promise.reject(new Error('local port must never be called'))
            },
          },
          emit(id, data) {
            workspaceEvents.push({ id, data })
          },
        },
        stack2.hub,
      )
      cleanups.push(async () => {
        await workspace.close().catch(() => {})
      })

      const opened = await workspace.handle(0, ++token, {
        action: 'open',
        hostId: expectedHostId,
        generation: 1,
      })
      assert.equal(opened.action, 'open')
      assert.equal(opened.host.id, expectedHostId)
      openedWorkspaceId = opened.workspaceId

      await workspace.drain()
      assert.equal(localPortTouched, false)
      const frames = workspaceEvents
        .filter((e) => e.data?.event === 'frame' && e.data.workspaceId === openedWorkspaceId)
        .map((e) => e.data.frame)
      const catalogFrame = frames.find((f) => f.op === 'catalog')
      assert.ok(catalogFrame, 'RemoteWorkspaceService must emit remote catalog frame')
      assert.equal(catalogFrame.projects[0]?.path, '/workspace/demo')
      assert.equal(catalogFrame.sessions[0]?.projectPath, '/workspace/demo')
      assert.equal(catalogFrame.sessions[0]?.title, 'Remote Session')
    }

    serverStopped = true
    await server.stop('stopping')

    await waitFor(
      () => stack2.hubEvents.some((ev) => ev.type === 'closed' && ev.hostId === expectedHostId),
      { label: 'server close propagation' },
    )
    if (workspace && openedWorkspaceId) {
      await waitFor(
        () =>
          workspaceEvents.some(
            (e) =>
              e.data?.event === 'closed' &&
              e.data.workspaceId === openedWorkspaceId &&
              e.data.reason === 'host_disconnected',
          ),
        { label: 'RemoteWorkspaceService disconnect notification' },
      )
      await assert.rejects(
        () =>
          workspace.handle(0, ++token, {
            action: 'send',
            workspaceId: openedWorkspaceId,
            generation: 1,
            request: {
              v: 1,
              op: 'service',
              service: 'sessions',
              id: 0,
              token: 1,
              data: { action: 'list' },
            },
          }),
        { name: 'PreviewError', code: 'session_closed' },
      )
    }
    await assert.rejects(() => req2.request('sessions.list', {}), {
      name: 'PreviewError',
      code: 'session_closed',
    })
    assert.throws(() => stack2.hub.port(expectedHostId), {
      name: 'PreviewError',
      code: 'agent_unavailable',
    })
    assert.equal(
      agentPorts.every((p) => p.closed),
      true,
    )
  } finally {
    for (const cleanup of cleanups.splice(0).reverse()) {
      await cleanup().catch(() => {})
    }
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const cipherPath = path.join(previewDir, 'live-identity-cipher.ts')
  const workspacePath = path.join(previewDir, 'live-remote-workspace.ts')
  const toImportPath = (filePath) => JSON.stringify(filePath.replace(/\\/g, '/'))

  const plugins = [
    {
      name: 'kettu-test-remote-link-entry',
      resolveId(source, importer) {
        if (source === '\0virtual:live-remote-link-entry') return source
        if (
          !existsSync(cipherPath) &&
          source === './live-identity-cipher' &&
          importer?.endsWith('live-remote-hub.ts')
        ) {
          return '\0virtual:live-identity-cipher'
        }
        return null
      },
      load(id) {
        if (id === '\0virtual:live-remote-link-entry') {
          return [
            `export { RemoteHub } from ${toImportPath(path.join(previewDir, 'live-remote-hub.ts'))}`,
            `export { HostsService } from ${toImportPath(path.join(previewDir, 'live-hosts.ts'))}`,
            existsSync(workspacePath)
              ? `export { RemoteWorkspaceService } from ${toImportPath(workspacePath)}`
              : `export const RemoteWorkspaceService = null`,
            `export { RemoteServer } from ${toImportPath(path.join(repoRoot, 'src/remote-host/server.ts'))}`,
            `export { ActivityLog } from ${toImportPath(path.join(repoRoot, 'src/remote-host/activity.ts'))}`,
            `export { DeviceStore } from ${toImportPath(path.join(repoRoot, 'src/remote-host/devices.ts'))}`,
            `export { PairingCodes } from ${toImportPath(path.join(repoRoot, 'src/remote-host/pairing.ts'))}`,
            `export { memoryPorts, memoryTransports } from ${toImportPath(path.join(repoRoot, 'src/remote-host/testing/memory.ts'))}`,
            `export { generateKeyPair } from '@shared/remote/noise'`,
            `export { deviceId } from '@shared/remote/device'`,
          ].join('\n')
        }
        if (id === '\0virtual:live-identity-cipher') {
          return `export const liveIdentityCipher = {
            available: async () => false,
            encrypt: async () => { throw new Error('stub') },
            decrypt: async () => { throw new Error('stub') },
            plainText: () => true,
          }\n`
        }
        return null
      },
    },
  ]

  const { module } = await runnerImport('\0virtual:live-remote-link-entry', {
    resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
    plugins,
    logLevel: 'silent',
  })
  await verifyLiveRemoteLink(module)
  console.log('Live remote link checks passed.')
}
