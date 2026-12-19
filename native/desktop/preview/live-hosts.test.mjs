// Run alone with `node native/desktop/preview/live-hosts.test.mjs` or pass the bundled class.
// Mock-only verification: never touches real network, SSH processes, credentials, or user profiles.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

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

export async function verifyLiveHosts(HostsService, pairingLink) {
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
  assert.equal(initial.hosts[0].systemName, 'studio-mac.local')
  assert.equal(initial.hosts[1].id, HOST_B)
  assert.equal(initial.hosts[1].isSsh, true)
  assert.equal(initial.hosts[1].sshTarget, 'dev@build-box')
  assert.equal(initial.hosts[2].stopReason, 'removed')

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
  await verifyLiveHosts(hostsMod.HostsService, pairingMod.pairingLink)
  console.log('Live hosts checks passed.')
}
