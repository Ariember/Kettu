// Run alone with `node native/desktop/preview/live-access.test.mjs` or pass the bundled class.
// Mock-only verification: never touches real user data, remote pairing, or external agents.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_SSH_KEY =
  '-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE=\n-----END OPENSSH PRIVATE KEY-----'
const SECRET_KEY_PATH = '/Users/dev/.ssh/id_ed25519_prod'
const SECRET_CONFIG_HOST = '10.99.88.77:2222'
const SECRET_DEVICE_TOKEN = 'devtok-canary-884210'
const SECRET_RAW_LOG = 'stderr: permission denied (publickey) for root@internal.corp'
const SECRET_PREVIEW_URL = 'http://127.0.0.1:41234/?token=preview-canary-991'
const SECRET_APPROVER = 'private-macbook-pro.local'
const SESSION_ACTIVE = 'sess-user-active-01'
const SESSION_OTHER_VISIBLE = 'sess-user-other-02'
const SESSION_HIDDEN_BOT = 'sess-bot-hidden-99'
const SERVER_ID_1 = 'srv-internal-uuid-01'
const SERVER_ID_2 = 'srv-internal-uuid-02'

function assertNoSecrets(value) {
  const serialized = JSON.stringify(value)
  for (const forbidden of [
    SECRET_SSH_KEY,
    SECRET_KEY_PATH,
    SECRET_CONFIG_HOST,
    SECRET_DEVICE_TOKEN,
    SECRET_RAW_LOG,
    SECRET_PREVIEW_URL,
    SECRET_APPROVER,
    SESSION_ACTIVE,
    SESSION_OTHER_VISIBLE,
    SESSION_HIDDEN_BOT,
    SERVER_ID_1,
    SERVER_ID_2,
    'privateKey',
    'sshConfig',
    'deviceToken',
    'approvedByDevice',
    'previewUrl',
    'serverIds',
    'serverId',
    'sessionId',
    'rawLog',
  ]) {
    assert.ok(
      !serialized.includes(forbidden),
      `Projected payload must never contain sensitive marker: ${forbidden}`,
    )
  }
  return value
}

function makePortError(code, message) {
  const err = new Error(message)
  err.name = 'PortRequestError'
  err.code = code
  return err
}

export async function verifyLiveAccess(AccessService) {
  const calls = []
  const emitted = []
  const listedSessions = new Map([
    [SESSION_ACTIVE, { id: SESSION_ACTIVE, title: 'Deploy API\nservice', agentId: 'codex' }],
    [
      SESSION_OTHER_VISIBLE,
      { id: SESSION_OTHER_VISIBLE, title: 'Inspect staging', agentId: 'claude-code' },
    ],
  ])
  const rowBindings = new Map([
    [0, SESSION_ACTIVE],
    [1, SESSION_OTHER_VISIBLE],
  ])

  let allowedDevices = ['ios-sim:00008110-AAA1', 'android:emulator-5554']
  let leases = [
    {
      id: 'lease-visible-1',
      sessionId: SESSION_ACTIVE,
      agentName: 'Codex',
      serverIds: [SERVER_ID_1],
      serverAliases: ['prod-api-1'],
      groupLabel: 'production',
      tier: 'production',
      level: 'exec',
      createdAt: 1_700_000_000_000,
      expiresAt: 1_700_001_800_000,
      approvedByDevice: SECRET_APPROVER,
      privateKey: SECRET_SSH_KEY,
      sshConfigPath: SECRET_KEY_PATH,
      rawLog: SECRET_RAW_LOG,
    },
    {
      id: 'lease-visible-2',
      sessionId: SESSION_OTHER_VISIBLE,
      agentName: 'Claude Code',
      serverIds: [SERVER_ID_2],
      serverAliases: ['staging-db'],
      tier: 'standard',
      level: 'read',
      createdAt: 1_700_000_010_000,
      expiresAt: null,
      approvedByDevice: SECRET_APPROVER,
    },
    {
      id: 'lease-hidden-bot',
      sessionId: SESSION_HIDDEN_BOT,
      agentName: 'Bot Runner',
      serverIds: [SERVER_ID_1],
      serverAliases: ['secret-bot-node'],
      tier: 'production',
      level: 'exec',
      createdAt: 1_700_000_020_000,
      expiresAt: null,
      approvedByDevice: SECRET_APPROVER,
    },
  ]
  let forwards = [
    {
      id: 'fwd-visible-1',
      sessionId: SESSION_ACTIVE,
      serverId: SERVER_ID_1,
      serverAlias: 'prod-api-1',
      remoteHost: '127.0.0.1',
      remotePort: 8080,
      localHost: '127.0.0.1',
      localPort: 41234,
      previewUrl: SECRET_PREVIEW_URL,
      createdAt: 1_700_000_050_000,
      deviceToken: SECRET_DEVICE_TOKEN,
      host: SECRET_CONFIG_HOST,
    },
    {
      id: 'fwd-hidden-bot',
      sessionId: SESSION_HIDDEN_BOT,
      serverId: SERVER_ID_2,
      serverAlias: 'secret-bot-node',
      remoteHost: 'localhost',
      remotePort: 5432,
      localHost: '127.0.0.1',
      localPort: 45432,
      previewUrl: SECRET_PREVIEW_URL,
      createdAt: 1_700_000_060_000,
    },
  ]

  let failDevices = null
  let failForgetDevice = null
  let forgetDeviceNoop = false
  let failDevicesOnReadback = false
  let failLeases = null
  let failForwards = null
  let revokeLeaseRaceZero = false
  let stopForwardRaceZero = false

  const ctx = {
    profile: '/mock-profile',
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      assert.equal(id, 0)
      emitted.push(assertNoSecrets(data))
    },
    sessionDirectory: {
      get: (sessionId) => listedSessions.get(sessionId),
      has: (sessionId) => listedSessions.has(sessionId),
    },
    listed: (sessionId) => listedSessions.has(sessionId),
    session: (rowId) => {
      const sid = rowBindings.get(rowId)
      if (!sid || !listedSessions.has(sid)) {
        const err = new Error('session_not_started')
        err.name = 'PreviewError'
        err.code = 'session_not_started'
        throw err
      }
      return sid
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'devices.allowed':
            if (failDevices) throw failDevices
            return {
              deviceIds: [...allowedDevices],
              deviceToken: SECRET_DEVICE_TOKEN,
              rawLog: SECRET_RAW_LOG,
            }
          case 'devices.forget': {
            if (failForgetDevice) throw failForgetDevice
            if (!forgetDeviceNoop) {
              allowedDevices = allowedDevices.filter((id) => id !== params.deviceId)
            }
            if (failDevicesOnReadback) {
              failDevices = new Error(SECRET_RAW_LOG)
            }
            return undefined
          }
          case 'devices.revokeAccess':
            return undefined
          case 'ssh.listLeases':
            if (failLeases) throw failLeases
            return leases.map((l) => ({ ...l }))
          case 'ssh.revokeLease': {
            if (revokeLeaseRaceZero) return { revoked: 0 }
            const before = leases.length
            leases = leases.filter((l) => l.id !== params.leaseId)
            return { revoked: before - leases.length }
          }
          case 'ssh.listForwards':
            if (failForwards) throw failForwards
            return forwards.map((f) => ({ ...f }))
          case 'ssh.stopForward': {
            if (stopForwardRaceZero) return { stopped: 0 }
            const before = forwards.length
            forwards = forwards.filter((f) => f.id !== params.id)
            return { stopped: before - forwards.length }
          }
          default:
            throw new Error(`Unexpected host method: ${method}`)
        }
      },
    },
  }

  const service = new AccessService(ctx)
  let token = 0
  const send = async (data, rowId = 0) =>
    assertNoSecrets(await service.handle(rowId, ++token, data))

  // 1. Strict request validation: reject unknown actions, extra fields, unconfirmed mutations, wildcards, and bulk flags.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'enableRemote' }, 'invalid_request'],
    [{ action: 'pairDevice' }, 'invalid_request'],
    [{ action: 'revokeAll', confirmed: true }, 'invalid_request'],
    [{ action: 'stopAll', confirmed: true }, 'invalid_request'],
    [{ action: 'list', sessionId: SESSION_ACTIVE }, 'unexpected_field'],
    [{ action: 'refresh', all: true }, 'unexpected_field'],
    [{ action: 'revokeDevice', deviceId: 'ios-sim:00008110-AAA1' }, 'invalid_request'],
    [
      { action: 'revokeDevice', deviceId: 'ios-sim:00008110-AAA1', confirmed: false },
      'invalid_request',
    ],
    [{ action: 'forgetDevice', deviceId: 'ios-sim:00008110-AAA1' }, 'invalid_request'],
    [
      { action: 'forgetDevice', deviceId: 'ios-sim:00008110-AAA1', confirmed: false },
      'invalid_request',
    ],
    [
      {
        action: 'forgetDevice',
        deviceId: 'ios-sim:00008110-AAA1',
        confirmed: true,
        sessionId: SESSION_ACTIVE,
      },
      'unexpected_field',
    ],
    [
      {
        action: 'forgetDevice',
        deviceId: 'ios-sim:00008110-AAA1',
        confirmed: true,
        all: true,
      },
      'unexpected_field',
    ],
    [{ action: 'forgetDevice', deviceId: '*', confirmed: true }, 'invalid_request'],
    [{ action: 'forgetDevice', deviceId: 'unknown:abc', confirmed: true }, 'invalid_request'],
    [
      {
        action: 'forgetDevice',
        deviceId: 'ios-sim:00008110-AAA1',
        confirmed: true,
        expectedRevision: 0,
      },
      'invalid_request',
    ],
    [
      {
        action: 'revokeDevice',
        deviceId: 'ios-sim:00008110-AAA1',
        confirmed: true,
        sessionId: SESSION_ACTIVE,
      },
      'unexpected_field',
    ],
    [{ action: 'revokeDevice', deviceId: '*', confirmed: true }, 'invalid_request'],
    [{ action: 'revokeDevice', deviceId: 'unknown:abc', confirmed: true }, 'invalid_request'],
    [{ action: 'revokeLease', leaseId: 'lease-visible-1' }, 'invalid_request'],
    [
      { action: 'revokeLease', leaseId: 'lease-visible-1', confirmed: true, all: true },
      'unexpected_field',
    ],
    [{ action: 'revokeLease', leaseId: '*', confirmed: true }, 'invalid_request'],
    [{ action: 'revokeLease', leaseId: 'all', confirmed: true }, 'invalid_request'],
    [{ action: 'revokeLease', leaseId: '', confirmed: true }, 'invalid_request'],
    [{ action: 'stopForward', forwardId: 'fwd-visible-1' }, 'invalid_request'],
    [
      { action: 'stopForward', forwardId: 'fwd-visible-1', confirmed: true, all: true },
      'unexpected_field',
    ],
    [
      {
        action: 'stopForward',
        forwardId: 'fwd-visible-1',
        confirmed: true,
        sessionId: SESSION_ACTIVE,
      },
      'unexpected_field',
    ],
    [{ action: 'stopForward', forwardId: '*', confirmed: true }, 'invalid_request'],
    [{ action: 'stopForward', forwardId: 'ALL', confirmed: true }, 'invalid_request'],
    [
      { action: 'stopForward', forwardId: 'fwd-visible-1', confirmed: true, expectedRevision: 0 },
      'invalid_request',
    ],
  ]) {
    await assert.rejects(() => service.handle(0, ++token, bad), {
      name: 'PreviewError',
      code,
    })
  }
  assert.equal(calls.length, 0)

  // 2. Initial list: filters to current user's visible scope, strips all secrets, exposes truthful remotePairingSupported=false.
  const first = await send({ action: 'list' }, 0)
  assert.equal(first.revision, 1)
  assert.equal(first.activeSessionBound, true)
  assert.equal(first.activeSessionTitle, 'Deploy API service')
  assert.equal(first.remotePairingSupported, false)
  assert.equal(first.devices.status, 'ok')
  assert.deepEqual(first.devices.items, [
    { id: 'ios-sim:00008110-AAA1', platform: 'ios-sim', label: '00008110-AAA1' },
    { id: 'android:emulator-5554', platform: 'android', label: 'emulator-5554' },
  ])
  assert.equal(first.leases.status, 'ok')
  assert.equal(first.leases.items.length, 2)
  assert.equal(first.leases.items[0].id, 'lease-visible-1')
  assert.equal(first.leases.items[0].isCurrentSession, true)
  assert.equal(first.leases.items[0].serverCount, 1)
  assert.equal(first.leases.items[1].id, 'lease-visible-2')
  assert.equal(first.leases.items[1].isCurrentSession, false)
  assert.equal(first.forwards.status, 'ok')
  assert.equal(first.forwards.items.length, 1)
  assert.equal(first.forwards.items[0].id, 'fwd-visible-1')
  assert.equal(first.forwards.items[0].localPort, 41234)
  assert.equal(first.forwards.items[0].remotePort, 8080)

  // 3. Ownership enforcement: attempting to revoke/stop a hidden bot session's lease or forward is rejected.
  await assert.rejects(
    () =>
      send({
        action: 'revokeLease',
        leaseId: 'lease-hidden-bot',
        confirmed: true,
        expectedRevision: first.revision,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      send({
        action: 'stopForward',
        forwardId: 'fwd-hidden-bot',
        confirmed: true,
        expectedRevision: first.revision,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.ok(!calls.some(([m]) => m === 'ssh.revokeLease' || m === 'ssh.stopForward'))

  // 4. Draft / unbound row cannot invoke devices.revokeAccess, but can still read lists cleanly.
  const draftSnap = await send({ action: 'refresh' }, 5)
  assert.equal(draftSnap.activeSessionBound, false)
  assert.equal(draftSnap.activeSessionTitle, null)
  assert.equal(
    draftSnap.leases.items.every((l) => !l.isCurrentSession),
    true,
  )
  await assert.rejects(
    () =>
      service.handle(5, ++token, {
        action: 'revokeDevice',
        deviceId: 'ios-sim:00008110-AAA1',
        confirmed: true,
        expectedRevision: draftSnap.revision,
      }),
    { name: 'PreviewError', code: 'session_not_started' },
  )

  // 5. Stale revision conflict is rejected before mutating host.
  await assert.rejects(
    () =>
      send({
        action: 'revokeLease',
        leaseId: 'lease-visible-1',
        confirmed: true,
        expectedRevision: first.revision,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 6. Exact confirmed single-target mutations work and re-read fresh host state.
  calls.length = 0
  const afterDevice = await send(
    {
      action: 'revokeDevice',
      deviceId: 'ios-sim:00008110-AAA1',
      confirmed: true,
      expectedRevision: draftSnap.revision,
    },
    0,
  )
  assert.equal(afterDevice.revision, draftSnap.revision + 1)
  assert.deepEqual(
    calls.find(([m]) => m === 'devices.revokeAccess'),
    ['devices.revokeAccess', { sessionId: SESSION_ACTIVE, deviceId: 'ios-sim:00008110-AAA1' }],
  )

  calls.length = 0
  const afterLease = await send(
    {
      action: 'revokeLease',
      leaseId: 'lease-visible-1',
      confirmed: true,
      expectedRevision: afterDevice.revision,
    },
    0,
  )
  assert.deepEqual(
    calls.find(([m]) => m === 'ssh.revokeLease'),
    ['ssh.revokeLease', { leaseId: 'lease-visible-1' }],
  )
  assert.deepEqual(
    afterLease.leases.items.map((l) => l.id),
    ['lease-visible-2'],
  )

  calls.length = 0
  const afterForward = await send(
    {
      action: 'stopForward',
      forwardId: 'fwd-visible-1',
      confirmed: true,
      expectedRevision: afterLease.revision,
    },
    0,
  )
  assert.deepEqual(
    calls.find(([m]) => m === 'ssh.stopForward'),
    ['ssh.stopForward', { id: 'fwd-visible-1' }],
  )
  assert.deepEqual(afterForward.forwards.items, [])

  // 7. Race/gone conflicts: target disappearing between snapshot and mutation or returning 0 reports conflict/not_found.
  await assert.rejects(
    () =>
      send({
        action: 'revokeLease',
        leaseId: 'lease-never-existed',
        confirmed: true,
        expectedRevision: afterForward.revision,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  revokeLeaseRaceZero = true
  await assert.rejects(
    () =>
      send({
        action: 'revokeLease',
        leaseId: 'lease-visible-2',
        confirmed: true,
        expectedRevision: afterForward.revision,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  revokeLeaseRaceZero = false

  // Simulate concurrent disappearance of an item that was in the cached snapshot.
  const beforeDisappear = await send({ action: 'refresh' }, 0)
  leases = leases.filter((l) => l.id !== 'lease-visible-2')
  await assert.rejects(
    () =>
      send({
        action: 'revokeLease',
        leaseId: 'lease-visible-2',
        confirmed: true,
        expectedRevision: beforeDisappear.revision,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-add one forward and test stopForward returning stopped=0 -> conflict.
  forwards = [
    {
      id: 'fwd-race-1',
      sessionId: SESSION_ACTIVE,
      serverId: SERVER_ID_1,
      serverAlias: 'prod-api-1',
      remoteHost: '127.0.0.1',
      remotePort: 9000,
      localHost: '127.0.0.1',
      localPort: 49000,
      previewUrl: SECRET_PREVIEW_URL,
      createdAt: 1_700_000_090_000,
    },
  ]
  const withRaceFwd = await send({ action: 'refresh' }, 0)
  stopForwardRaceZero = true
  await assert.rejects(
    () =>
      send({
        action: 'stopForward',
        forwardId: 'fwd-race-1',
        confirmed: true,
        expectedRevision: withRaceFwd.revision,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  stopForwardRaceZero = false

  // 8b. Device not_found vs concurrent disappearance conflict (both revokeDevice and forgetDevice).
  await assert.rejects(
    () =>
      send(
        {
          action: 'revokeDevice',
          deviceId: 'ios:unknown-device-999',
          confirmed: true,
          expectedRevision: withRaceFwd.revision,
        },
        0,
      ),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      send(
        {
          action: 'forgetDevice',
          deviceId: 'ios:unknown-device-999',
          confirmed: true,
          expectedRevision: withRaceFwd.revision,
        },
        5,
      ),
    { name: 'PreviewError', code: 'not_found' },
  )
  allowedDevices = ['android:emulator-5554']
  await assert.rejects(
    () =>
      send(
        {
          action: 'revokeDevice',
          deviceId: 'ios-sim:00008110-AAA1',
          confirmed: true,
          expectedRevision: withRaceFwd.revision,
        },
        0,
      ),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      send(
        {
          action: 'forgetDevice',
          deviceId: 'ios-sim:00008110-AAA1',
          confirmed: true,
          expectedRevision: withRaceFwd.revision,
        },
        5,
      ),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 8b2. Draft / unbound row can forget a single always-allowed device, with stale-revision,
  // host-error, and read-back verification guards.
  allowedDevices = ['ios-sim:00008110-AAA1', 'android:emulator-5554']
  const draftBeforeForget = await send({ action: 'refresh' }, 5)
  assert.equal(draftBeforeForget.activeSessionBound, false)
  assert.equal(draftBeforeForget.devices.status, 'ok')
  assert.equal(draftBeforeForget.devices.items.length, 2)

  // Stale expectedRevision is rejected before calling devices.forget.
  calls.length = 0
  await assert.rejects(
    () =>
      send(
        {
          action: 'forgetDevice',
          deviceId: 'ios-sim:00008110-AAA1',
          confirmed: true,
          expectedRevision: withRaceFwd.revision,
        },
        5,
      ),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.ok(!calls.some(([m]) => m === 'devices.forget'))

  // Host error during devices.forget fails safely without leaking raw details or pretending success.
  failForgetDevice = new Error(SECRET_RAW_LOG)
  await assert.rejects(
    () =>
      send(
        {
          action: 'forgetDevice',
          deviceId: 'ios-sim:00008110-AAA1',
          confirmed: true,
          expectedRevision: draftBeforeForget.revision,
        },
        5,
      ),
    { name: 'PreviewError', code: 'request_failed', message: 'request_failed' },
  )
  failForgetDevice = null
  assert.deepEqual(allowedDevices, ['ios-sim:00008110-AAA1', 'android:emulator-5554'])

  // If host resolves devices.forget without removing the device, read-back refuses fake success.
  forgetDeviceNoop = true
  await assert.rejects(
    () =>
      send(
        {
          action: 'forgetDevice',
          deviceId: 'ios-sim:00008110-AAA1',
          confirmed: true,
          expectedRevision: draftBeforeForget.revision,
        },
        5,
      ),
    { name: 'PreviewError', code: 'request_failed' },
  )
  forgetDeviceNoop = false

  // Fresh revision after noop read-back; genuine forget on draft row removes only the target device.
  const readyForForget = await send({ action: 'refresh' }, 5)
  calls.length = 0
  const afterForget = await send(
    {
      action: 'forgetDevice',
      deviceId: 'ios-sim:00008110-AAA1',
      confirmed: true,
      expectedRevision: readyForForget.revision,
    },
    5,
  )
  assert.equal(afterForget.activeSessionBound, false)
  assert.equal(afterForget.revision, readyForForget.revision + 1)
  assert.deepEqual(
    calls.find(([m]) => m === 'devices.forget'),
    ['devices.forget', { deviceId: 'ios-sim:00008110-AAA1' }],
  )
  assert.ok(!calls.some(([m]) => m === 'devices.revokeAccess'))
  assert.deepEqual(afterForget.devices, {
    status: 'ok',
    items: [{ id: 'android:emulator-5554', platform: 'android', label: 'emulator-5554' }],
  })

  // If devices.allowed fails during read-back right after forget, fail closed instead of faking success.
  failDevicesOnReadback = true
  await assert.rejects(
    () =>
      send(
        {
          action: 'forgetDevice',
          deviceId: 'android:emulator-5554',
          confirmed: true,
          expectedRevision: afterForget.revision,
        },
        5,
      ),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failDevicesOnReadback = false
  failDevices = null
  allowedDevices = ['android:emulator-5554']

  // 8c. Malformed or suspicious host payloads fail closed as section error, never leak or fake empty.
  const badLeases = [
    {
      id: 'lease-bad-1',
      sessionId: SESSION_ACTIVE,
      agentName: 'Codex',
      serverIds: [SERVER_ID_1],
      serverAliases: [SECRET_SSH_KEY],
      tier: 'standard',
      level: 'read',
      createdAt: 1_700_000_000_000,
      expiresAt: null,
      approvedByDevice: SECRET_APPROVER,
    },
  ]
  const badForwards = [
    {
      id: 'fwd-bad-1',
      sessionId: SESSION_ACTIVE,
      serverId: SERVER_ID_1,
      serverAlias: 'prod-api-1',
      remoteHost: '10.0.0.5',
      remotePort: 8080,
      localHost: '127.0.0.1',
      localPort: 41234,
      previewUrl: SECRET_PREVIEW_URL,
      createdAt: 1_700_000_050_000,
    },
  ]
  leases = badLeases
  forwards = badForwards
  const malformedSnap = await send({ action: 'refresh' }, 0)
  assert.equal(malformedSnap.devices.status, 'ok')
  assert.deepEqual(malformedSnap.leases, { status: 'error', error: 'request_failed' })
  assert.deepEqual(malformedSnap.forwards, { status: 'error', error: 'request_failed' })
  leases = []
  forwards = []

  // 8. Partial unavailable / partial error never pretends empty; total failure rejects cleanly with safe code.
  failLeases = makePortError('restricted', SECRET_RAW_LOG)
  failForwards = new Error(SECRET_RAW_LOG)
  const partial = await send({ action: 'refresh' }, 0)
  assert.equal(partial.devices.status, 'ok')
  assert.deepEqual(partial.leases, { status: 'unavailable', error: 'operation_restricted' })
  assert.deepEqual(partial.forwards, { status: 'error', error: 'request_failed' })

  failDevices = new Error(SECRET_RAW_LOG)
  await assert.rejects(() => send({ action: 'refresh' }, 0), {
    name: 'PreviewError',
    code: 'request_failed',
    message: 'request_failed',
  })

  // Retry succeeds once host recovers, and genuine empty state is distinct from errors.
  failDevices = null
  failLeases = null
  failForwards = null
  allowedDevices = []
  leases = []
  forwards = []
  const emptySnap = await send({ action: 'refresh' }, 0)
  assert.deepEqual(emptySnap.devices, { status: 'ok', items: [] })
  assert.deepEqual(emptySnap.leases, { status: 'ok', items: [] })
  assert.deepEqual(emptySnap.forwards, { status: 'ok', items: [] })

  // 9. Push events (`ssh.leases`, `ssh.forwards`) emit sanitized deltas only when visible state changes.
  emitted.length = 0
  service.receive({
    type: 'ssh.leases',
    leases: [
      {
        id: 'lease-hidden-push',
        sessionId: SESSION_HIDDEN_BOT,
        agentName: 'Bot',
        serverIds: [SERVER_ID_1],
        serverAliases: ['hidden-node'],
        tier: 'standard',
        level: 'read',
        createdAt: 1_700_000_100_000,
        expiresAt: null,
        approvedByDevice: SECRET_APPROVER,
      },
    ],
  })
  assert.equal(emitted.length, 0)

  service.receive({
    type: 'ssh.forwards',
    forwards: [
      {
        id: 'fwd-push-1',
        sessionId: SESSION_ACTIVE,
        serverId: SERVER_ID_1,
        serverAlias: 'dev-box',
        remoteHost: 'localhost',
        remotePort: 3000,
        localHost: '127.0.0.1',
        localPort: 43000,
        previewUrl: SECRET_PREVIEW_URL,
        createdAt: 1_700_000_110_000,
      },
    ],
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].forwards.status, 'ok')
  assert.equal(emitted[0].forwards.items[0].id, 'fwd-push-1')
  assert.equal(emitted[0].forwards.items[0].isCurrentSession, true)

  // Duplicate event does not emit noise.
  service.receive({
    type: 'ssh.forwards',
    forwards: [
      {
        id: 'fwd-push-1',
        sessionId: SESSION_ACTIVE,
        serverId: SERVER_ID_1,
        serverAlias: 'dev-box',
        remoteHost: 'localhost',
        remotePort: 3000,
        localHost: '127.0.0.1',
        localPort: 43000,
        previewUrl: SECRET_PREVIEW_URL,
        createdAt: 1_700_000_110_000,
      },
    ],
  })
  assert.equal(emitted.length, 1)

  // 10. Close blocks further requests and push emissions.
  await service.close()
  emitted.length = 0
  service.receive({ type: 'ssh.forwards', forwards: [] })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, ++token, { action: 'list' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-access.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAccess(module.AccessService)
  console.log('Live access checks passed.')
}
