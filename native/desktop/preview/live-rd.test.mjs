// Run alone with `node native/desktop/preview/live-rd.test.mjs` or pass RdService directly.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { EventEmitter } from 'node:events'
import path from 'node:path'
import { setImmediate as nextTurn } from 'node:timers/promises'

const SECRET = 'rd-secret-canary-9981-bearer-token'

/** Builds a minimal valid JPEG byte stream with SOF0 dimensions (width x height). */
function makeMinimalJpeg(width = 640, height = 360, extraPad = 0) {
  const base = [
    0xff,
    0xd8, // SOI
    0xff,
    0xc0, // SOF0
    0x00,
    0x0b, // length 11
    0x08, // precision
    (height >> 8) & 0xff,
    height & 0xff,
    (width >> 8) & 0xff,
    width & 0xff,
    0x01,
    0x01,
    0x11,
    0x00,
    0xff,
    0xd9, // EOI
  ]
  const out = new Uint8Array(base.length + extraPad)
  out.set(base, 0)
  return out
}

export async function verifyLiveRd(RdService) {
  let nowMs = 1_000
  let hubStarts = 0
  let hubUnsubCount = 0
  let localP2pReady = true
  let failListError = null
  const hubListeners = new Set()
  const emitted = []
  const binaryEmitted = []
  const bridgeCalls = []

  const hostRows = [
    {
      id: 'host_mac_1',
      name: 'Studio Mac',
      platform: 'darwin',
      online: true,
      state: 'online',
      version: '1.8.0',
      via: 'lan-direct',
    },
    {
      id: 'host_win_relay',
      name: 'Office PC',
      platform: 'win32',
      online: true,
      state: 'online',
      version: '1.8.0',
      via: 'relay',
    },
    {
      id: 'host_offline',
      name: 'Travel Laptop',
      platform: 'darwin',
      online: false,
      state: 'offline',
      version: '1.7.0',
    },
  ]

  const routeInfoByHost = new Map([
    [
      'host_mac_1',
      {
        online: true,
        supportsDataLane: true,
        supportsP2p: true,
        onOfficialRelay: false,
        onBlockedRdRelay: false,
      },
    ],
    [
      'host_win_relay',
      {
        online: true,
        supportsDataLane: true,
        supportsP2p: true,
        onOfficialRelay: true,
        onBlockedRdRelay: true,
      },
    ],
    [
      'host_offline',
      {
        online: false,
        supportsDataLane: false,
        supportsP2p: false,
        onOfficialRelay: false,
        onBlockedRdRelay: false,
      },
    ],
  ])

  const hub = {
    async start() {
      hubStarts += 1
    },
    p2pAvailable() {
      return localP2pReady
    },
    list() {
      if (failListError) throw failListError
      return hostRows
    },
    client() {
      return {
        hostRouteInfo(hostId) {
          return (
            routeInfoByHost.get(hostId) ?? {
              online: false,
              supportsDataLane: false,
              supportsP2p: false,
              onOfficialRelay: false,
              onBlockedRdRelay: false,
            }
          )
        },
      }
    },
    port() {
      throw new Error('RdService must use binary viewer bridge, not arbitrary host port RPC')
    },
    subscribe(listener) {
      hubListeners.add(listener)
      return () => {
        hubUnsubCount += 1
        hubListeners.delete(listener)
      }
    },
    async close() {},
  }

  const ctx = {
    port: {
      async request() {
        throw new Error('RdService must never call local host port or enable local remote control')
      },
    },
    emit(id, data) {
      const serialized = JSON.stringify(data)
      assert.ok(!serialized.includes(SECRET), 'Emitted rd event leaked secret text')
      emitted.push({ id, data })
    },
    emitBinary(id, data, payload) {
      assert.ok(payload instanceof Uint8Array, 'Binary rd frame payload must be a Uint8Array')
      const serialized = JSON.stringify(data)
      assert.ok(!serialized.includes(SECRET), 'Emitted rd binary metadata leaked secret text')
      assert.equal(
        Object.prototype.hasOwnProperty.call(data, 'jpegBase64'),
        false,
        'Binary rd frame metadata must not carry jpegBase64',
      )
      binaryEmitted.push({ id, data, payload })
    },
  }

  const fakeAttach = (client, hostId, params, port) => {
    const outbound = []
    let closed = false
    port.onMessage((msg) => outbound.push(msg))
    port.onClose(() => {
      closed = true
    })
    bridgeCalls.push({
      client,
      hostId,
      params,
      port,
      outbound,
      isClosed: () => closed,
    })
  }

  const service = new RdService(ctx, hub, {
    attachViewerPort: fakeAttach,
    monotonicMs: () => nowMs,
    minFrameIntervalMs: 50,
    maxUnackedFrames: 2,
    ackStaleMs: 1_500,
    pingIntervalMs: 0,
    statsIntervalMs: 0,
  })

  // 1. Lazy hub startup: constructor must not start hub.
  assert.equal(hubStarts, 0, 'Hub must start lazily on explicit request')

  // 2. Strict request validation (no arbitrary RPC, no missing sessionSeq, no unknown fields).
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'remoteDesktop.open' }, 'unsupported_op'],
    [{ action: 'probePermissions' }, 'unsupported_op'],
    [{ action: 'enableLocalHost' }, 'unsupported_op'],
    [{ action: 'list', extra: 1 }, 'unexpected_field'],
    [{ action: 'open', hostId: '' }, 'invalid_request'],
    [{ action: 'open', hostId: 'host_mac_1', mode: 'control' }, 'unexpected_field'],
    [{ action: 'open', hostId: 'host_mac_1', quality: 'ultra' }, 'invalid_request'],
    [{ action: 'open', hostId: 'host_mac_1', displayIndex: 99 }, 'invalid_request'],
    [{ action: 'setMode', mode: 'control' }, 'invalid_request'],
    [{ action: 'setMode', sessionSeq: 0, mode: 'control' }, 'invalid_request'],
    [{ action: 'setMode', sessionSeq: 1, mode: 'admin' }, 'invalid_request'],
    [{ action: 'takeOver' }, 'invalid_request'],
    [{ action: 'setQuality', sessionSeq: 1, quality: 'raw' }, 'invalid_request'],
    [{ action: 'selectDisplay', sessionSeq: 1, displayIndex: -1 }, 'invalid_request'],
    [{ action: 'input', event: { kind: 'mouseMove', x: 0.5, y: 0.5 } }, 'invalid_request'],
    [{ action: 'input', sessionSeq: 1, event: { kind: 'shell', cmd: 'id' } }, 'invalid_request'],
    [
      { action: 'input', sessionSeq: 1, event: { kind: 'key', code: '../bad', action: 'down' } },
      'invalid_request',
    ],
    [{ action: 'ack', seq: 1 }, 'invalid_request'],
    [{ action: 'ack', sessionSeq: 1, seq: -1 }, 'invalid_request'],
  ]) {
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
  }
  assert.equal(hubStarts, 0, 'Invalid requests must not start RemoteHub')

  // 3. List starts hub lazily and returns sanitized hosts + route info.
  const listRes = await service.handle(0, 2, { action: 'list' })
  assert.equal(hubStarts, 1)
  assert.equal(listRes.action, 'list')
  assert.equal(listRes.hosts.length, 3)
  assert.equal(listRes.hosts[0].id, 'host_mac_1')
  assert.equal(listRes.hosts[0].supportsDataLane, true)
  assert.equal(listRes.hosts[0].onBlockedRdRelay, false)
  assert.equal(listRes.hosts[0].supportsP2p, true)
  assert.equal(listRes.hosts[1].onBlockedRdRelay, true)
  assert.equal(listRes.hosts[1].supportsP2p, true)
  assert.equal(listRes.hosts[2].online, false)

  // 3b. supportsP2p requires BOTH hub.p2pAvailable() AND remote supportsP2p.
  localP2pReady = false
  const listNoP2p = await service.handle(0, 201, { action: 'list' })
  assert.equal(
    listNoP2p.hosts[0].supportsP2p,
    false,
    'supportsP2p must be false when local hub.p2pAvailable() is false',
  )
  assert.equal(
    listNoP2p.hosts[1].supportsP2p,
    false,
    'Restricted relay host must report supportsP2p=false when local P2P is unavailable',
  )
  assert.equal(listNoP2p.hosts[1].onBlockedRdRelay, true)

  // Opening a blocked-relay host when local P2P is unavailable starts in `connecting` (not `p2p`),
  // still allowing direct/LAN/authorized routes via attachRemoteDesktopViewerPort.
  const openNoP2p = await service.handle(0, 202, { action: 'open', hostId: 'host_win_relay' })
  assert.equal(openNoP2p.session.phase, 'connecting')
  await service.handle(0, 203, { action: 'close', sessionSeq: openNoP2p.session.sessionSeq })
  bridgeCalls.length = 0
  localP2pReady = true

  // 3c. hub.list() errors must surface as safe errors (never silently returning []) on both
  // request paths and hub push events, without throwing unobserved exceptions.
  failListError = new Error(`HostStore read error ${SECRET}`)
  await assert.rejects(() => service.handle(0, 204, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  emitted.length = 0
  for (const listener of hubListeners) {
    listener({ type: 'changed' })
  }
  const hostsErrEvt = emitted.find((e) => e.data.event === 'hostsError')
  assert.deepEqual(hostsErrEvt?.data, { event: 'hostsError', error: 'request_failed' })
  assert.equal(
    emitted.some((e) => e.data.event === 'hosts'),
    false,
    'Failed hub.list() push must not overwrite hosts with []',
  )
  failListError = null
  emitted.length = 0

  // 4. Reject opening offline or unknown host.
  await assert.rejects(() => service.handle(0, 3, { action: 'open', hostId: 'missing' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  await assert.rejects(() => service.handle(0, 4, { action: 'open', hostId: 'host_offline' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  // 5. Open always starts strictly read-only with JPEG codec via binary Data Lane bridge.
  const openRes = await service.handle(0, 5, { action: 'open', hostId: 'host_mac_1' })
  assert.equal(openRes.action, 'open')
  assert.equal(openRes.session.mode, 'view')
  const seq1 = openRes.session.sessionSeq
  assert.equal(seq1, 2)
  assert.equal(bridgeCalls.length, 1)
  const call1 = bridgeCalls[0]
  assert.equal(call1.hostId, 'host_mac_1')
  assert.equal(call1.params.mode, 'view')
  assert.equal(call1.params.codec, 'jpeg')
  assert.equal(call1.params.localCursor, false)
  assert.equal(call1.params.clipboard, undefined)

  // 6. Unsolicited remote escalation on BOTH `session.ready` AND `mode.changed` MUST NOT allow input.
  call1.port.send({ type: 'phase', phase: 'live', routeKind: 'lan-direct' })
  call1.port.send({
    type: 'control',
    message: {
      type: 'session.ready',
      viewerId: 'v_1',
      mode: 'control',
      displays: [
        {
          id: 1,
          index: 0,
          name: 'Built-in',
          width: 1920,
          height: 1080,
          scaleFactor: 2,
          primary: true,
        },
        {
          id: 2,
          index: 1,
          name: 'External',
          width: 2560,
          height: 1440,
          scaleFactor: 1,
          primary: false,
        },
      ],
      activeDisplayIndex: 0,
      codec: 'jpeg',
      hardware: true,
      width: 1920,
      height: 1080,
    },
  })
  const readyEvt = emitted.find((e) => e.data.event === 'ready')
  assert.equal(readyEvt?.data.mode, 'view', 'Unsolicited ready mode=control must project as view')
  assert.ok(
    call1.outbound.some(
      (m) =>
        m.type === 'control' && m.message.type === 'session.setMode' && m.message.mode === 'view',
    ),
    'Must reassert view mode if host initially reports control',
  )

  call1.outbound.length = 0
  emitted.length = 0
  call1.port.send({
    type: 'control',
    message: {
      type: 'mode.changed',
      viewerId: 'v_1',
      mode: 'control',
      activeController: {
        viewerId: 'v_1',
        deviceId: 'dev_local',
        deviceName: 'My Desktop',
        via: 'direct',
      },
    },
  })
  assert.equal(
    emitted.at(-1)?.data.mode,
    'view',
    'Unsolicited mode.changed=control must stay read-only when user did not opt in',
  )
  assert.deepEqual(call1.outbound.at(-1), {
    type: 'control',
    message: { type: 'session.setMode', mode: 'view' },
  })
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'input',
        sessionSeq: seq1,
        event: { kind: 'mouseMove', x: 0.5, y: 0.5 },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 7. Dual-gating: explicit user setMode('control') + remote confirmation unlocks sanitized input;
  // remote revocation clears local intent so a later unsolicited escalation is still blocked.
  await service.handle(0, 7, { action: 'setMode', sessionSeq: seq1, mode: 'control' })
  assert.deepEqual(call1.outbound.at(-1), {
    type: 'control',
    message: { type: 'session.setMode', mode: 'control' },
  })
  // Still blocked until host confirms.
  await assert.rejects(
    () =>
      service.handle(0, 8, {
        action: 'input',
        sessionSeq: seq1,
        event: { kind: 'mouseMove', x: 0.5, y: 0.5 },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  call1.port.send({
    type: 'control',
    message: {
      type: 'mode.changed',
      viewerId: 'v_1',
      mode: 'control',
      activeController: {
        viewerId: 'v_1',
        deviceId: 'dev_local',
        deviceName: 'My Desktop',
        via: 'direct',
      },
    },
  })

  // Now sanitized mouse/key inputs pass through and coordinates clamp to [0, 1].
  await service.handle(0, 9, {
    action: 'input',
    sessionSeq: seq1,
    event: { kind: 'mouseMove', x: 1.5, y: -0.2 },
  })
  assert.deepEqual(call1.outbound.at(-1), {
    type: 'control',
    message: { type: 'input', event: { kind: 'mouseMove', x: 1, y: 0 } },
  })

  await service.handle(0, 10, {
    action: 'input',
    sessionSeq: seq1,
    event: { kind: 'key', code: 'KeyA', action: 'down', modifiers: ['ctrl'] },
  })
  assert.deepEqual(call1.outbound.at(-1), {
    type: 'control',
    message: {
      type: 'input',
      event: { kind: 'key', code: 'KeyA', action: 'down', modifiers: ['ctrl'] },
    },
  })

  // Remote revokes control -> releases inputs & clears user intent.
  call1.port.send({
    type: 'control',
    message: {
      type: 'mode.changed',
      viewerId: 'v_1',
      mode: 'view',
      activeController: {
        viewerId: 'v_other',
        deviceId: 'dev_other',
        deviceName: 'Other Laptop',
        via: 'direct',
      },
    },
  })
  assert.ok(
    call1.outbound.some((m) => m.type === 'control' && m.message.type === 'input.releaseAll'),
  )
  // Later unsolicited control escalation after revocation MUST still be rejected!
  call1.port.send({
    type: 'control',
    message: {
      type: 'mode.changed',
      viewerId: 'v_1',
      mode: 'control',
      activeController: null,
    },
  })
  await assert.rejects(
    () =>
      service.handle(0, 101, {
        action: 'input',
        sessionSeq: seq1,
        event: { kind: 'text', text: 'nope' },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // TakeOver sets local intent and waits for remote confirmation.
  await service.handle(0, 102, { action: 'takeOver', sessionSeq: seq1 })
  assert.deepEqual(call1.outbound.at(-1), {
    type: 'control',
    message: { type: 'session.takeOver' },
  })
  call1.port.send({
    type: 'control',
    message: {
      type: 'mode.changed',
      viewerId: 'v_1',
      mode: 'control',
      activeController: null,
    },
  })
  await service.handle(0, 103, {
    action: 'input',
    sessionSeq: seq1,
    event: { kind: 'text', text: 'ok' },
  })

  // Switching back to view releases all inputs and immediately re-blocks input.
  await service.handle(0, 11, { action: 'setMode', sessionSeq: seq1, mode: 'view' })
  assert.deepEqual(call1.outbound.slice(-2), [
    { type: 'control', message: { type: 'input.releaseAll' } },
    { type: 'control', message: { type: 'session.setMode', mode: 'view' } },
  ])
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'input',
        sessionSeq: seq1,
        event: { kind: 'text', text: 'hi' },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 8. Display & quality controls + notice sanitization.
  await service.handle(0, 13, { action: 'selectDisplay', sessionSeq: seq1, displayIndex: 1 })
  assert.deepEqual(call1.outbound.slice(-2), [
    { type: 'control', message: { type: 'input.releaseAll' } },
    { type: 'control', message: { type: 'session.selectDisplay', displayIndex: 1 } },
  ])
  await assert.rejects(
    () => service.handle(0, 14, { action: 'selectDisplay', sessionSeq: seq1, displayIndex: 3 }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  await service.handle(0, 15, { action: 'setQuality', sessionSeq: seq1, quality: 'crisp' })
  assert.deepEqual(call1.outbound.at(-1), {
    type: 'control',
    message: { type: 'session.setQuality', quality: 'crisp' },
  })

  emitted.length = 0
  call1.port.send({
    type: 'control',
    message: { type: 'notice', code: 'uipi_blocked', message: `raw host notice ${SECRET}` },
  })
  assert.deepEqual(emitted.at(-1)?.data, {
    event: 'notice',
    sessionSeq: seq1,
    hostId: 'host_mac_1',
    code: 'uipi_blocked',
  })

  // 9. JPEG validation via inspectImageBytes, dimension/pixel bounds, rate-limiting & ack backpressure.
  emitted.length = 0
  call1.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: false,
      seq: 1,
      timestampUs: 1000,
      width: 640,
      height: 360,
      payload: new Uint8Array([0x00, 0x01, 0x02, 0x03]),
    },
  })
  // Oversized pixel count (>16,777,216 pixels, even when dims <= 8192) dropped by inspectImageBytes.
  call1.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: false,
      seq: 2,
      timestampUs: 2000,
      width: 640,
      height: 360,
      // Packet claims 640x360, but actual JPEG SOF header is 5120x3280 (>16M px) -> must read header first and reject!
      payload: makeMinimalJpeg(5120, 3280),
    },
  })
  // Oversized byte payload (>4 MiB) dropped.
  call1.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: false,
      seq: 3,
      timestampUs: 3000,
      width: 640,
      height: 360,
      payload: makeMinimalJpeg(640, 360, 4 * 1024 * 1024 + 64),
    },
  })
  assert.equal(emitted.filter((e) => e.data.event === 'frame').length, 0)
  assert.equal(binaryEmitted.length, 0)

  // Valid first frame emits immediately via binary channel (never JSON/Base64).
  const validJpeg = makeMinimalJpeg(800, 600)
  nowMs = 2_000
  call1.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: true,
      seq: 10,
      timestampUs: 10_000,
      width: 800,
      height: 600,
      payload: validJpeg,
    },
  })
  assert.equal(emitted.filter((e) => e.data.event === 'frame').length, 0)
  assert.equal(binaryEmitted.length, 1)
  assert.equal(binaryEmitted[0].data.event, 'frame')
  assert.equal(binaryEmitted[0].data.seq, 10)
  assert.equal(binaryEmitted[0].data.width, 800)
  assert.equal(binaryEmitted[0].data.height, 600)
  assert.deepEqual(binaryEmitted[0].payload, validJpeg)

  // Burst frames within 50ms window coalesce strictly to single latest slot.
  nowMs = 2_010
  call1.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: true,
      seq: 11,
      timestampUs: 11_000,
      width: 800,
      height: 600,
      payload: validJpeg,
    },
  })
  nowMs = 2_020
  call1.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: true,
      seq: 12,
      timestampUs: 12_000,
      width: 800,
      height: 600,
      payload: validJpeg,
    },
  })
  assert.equal(binaryEmitted.length, 1)

  nowMs = 2_060
  await service.handle(0, 16, { action: 'ack', sessionSeq: seq1, seq: 10, decodeMs: 4 })
  assert.equal(emitted.filter((e) => e.data.event === 'frame').length, 0)
  assert.equal(binaryEmitted.length, 2)
  assert.equal(binaryEmitted[1].data.seq, 12)
  assert.deepEqual(binaryEmitted[1].payload, validJpeg)

  // 10. Stale sessionSeq isolation after switching hosts: late commands for seq1 MUST NOT affect seq2.
  emitted.length = 0
  const open2 = await service.handle(0, 17, { action: 'open', hostId: 'host_win_relay' })
  const seq2 = open2.session.sessionSeq
  assert.equal(seq2, seq1 + 1)
  assert.equal(call1.isClosed(), true, 'Opening a new host must release the previous session')
  const call2 = bridgeCalls[1]
  call2.port.send({ type: 'phase', phase: 'live', routeKind: 'p2p' })
  const outCountBefore = call2.outbound.length

  // Late close/releaseAll/ack for seq1 must be stale no-ops and keep seq2 alive!
  const staleClose = await service.handle(0, 170, { action: 'close', sessionSeq: seq1 })
  assert.equal(staleClose.closed, false)
  assert.equal(staleClose.stale, true)
  assert.equal(call2.isClosed(), false, 'Stale close for old sessionSeq must not close new session')

  const staleAck = await service.handle(0, 171, { action: 'ack', sessionSeq: seq1, seq: 12 })
  assert.equal(staleAck.stale, true)
  const staleRelease = await service.handle(0, 172, { action: 'releaseAll', sessionSeq: seq1 })
  assert.equal(staleRelease.stale, true)

  // Late setMode / takeOver / input / setQuality / selectDisplay for seq1 must throw session_closed!
  for (const staleCmd of [
    { action: 'setMode', sessionSeq: seq1, mode: 'control' },
    { action: 'takeOver', sessionSeq: seq1 },
    { action: 'setQuality', sessionSeq: seq1, quality: 'native' },
    { action: 'selectDisplay', sessionSeq: seq1, displayIndex: 0 },
    { action: 'input', sessionSeq: seq1, event: { kind: 'mouseMove', x: 0.1, y: 0.1 } },
    { action: 'requestKeyframe', sessionSeq: seq1 },
  ]) {
    await assert.rejects(() => service.handle(0, 173, staleCmd), {
      name: 'PreviewError',
      code: 'session_closed',
    })
  }
  assert.equal(call2.outbound.length, outCountBefore, 'No stale command may reach new host bridge')

  // 11. Relay restriction error never leaks raw message & fallback-rpc fails closed.
  call2.port.send({
    type: 'error',
    error: {
      code: 'restricted',
      message: `Official relay blocked ${SECRET}`,
      officialRelayRestricted: true,
      p2pReason: 'symmetric_nat',
      retryAfterMs: 5_000,
    },
  })
  const errEvt = emitted.find((e) => e.data.event === 'error')
  assert.deepEqual(errEvt?.data.error, {
    code: 'restricted',
    officialRelayRestricted: true,
    p2pReason: 'symmetric_nat',
    retryAfterMs: 5_000,
  })

  emitted.length = 0
  await service.handle(0, 18, { action: 'open', hostId: 'host_mac_1' })
  const call3 = bridgeCalls[2]
  call3.port.send({ type: 'fallback-rpc', routeKind: 'direct' })
  const fallbackEvt = emitted.find((e) => e.data.event === 'error')
  assert.deepEqual(fallbackEvt?.data.error, { code: 'binary_unsupported' })

  // 11b. Repeated oversized initial frames fail visibly with `frame_too_large` instead of waiting forever.
  emitted.length = 0
  await service.handle(0, 180, { action: 'open', hostId: 'host_mac_1' })
  const callTooLarge = bridgeCalls.at(-1)
  callTooLarge.port.send({ type: 'phase', phase: 'live', routeKind: 'direct' })
  const oversizedJpeg = makeMinimalJpeg(5120, 3280)
  for (let i = 1; i <= 5; i++) {
    callTooLarge.port.send({
      type: 'video',
      packet: {
        kind: 'jpeg',
        displayIndex: 0,
        cursorIncluded: true,
        hardwareEncoded: false,
        seq: i,
        timestampUs: i * 1000,
        width: 5120,
        height: 3280,
        payload: oversizedJpeg,
      },
    })
  }
  assert.equal(
    callTooLarge.isClosed(),
    true,
    'Repeated oversized frames must fail instead of stalling',
  )
  assert.deepEqual(emitted.find((e) => e.data.event === 'error')?.data.error, {
    code: 'frame_too_large',
  })

  // 12. Hub host disconnect tears down active viewer & close() releases everything.
  emitted.length = 0
  await service.handle(0, 19, { action: 'open', hostId: 'host_mac_1' })
  const call4 = bridgeCalls[3]
  call4.port.send({ type: 'phase', phase: 'live', routeKind: 'direct' })
  for (const listener of hubListeners) {
    listener({ type: 'closed', hostId: 'host_mac_1' })
  }
  assert.equal(call4.isClosed(), true)
  assert.ok(emitted.some((e) => e.data.event === 'closed' && e.data.reason === 'host_disconnected'))

  // Close service: unsubscribes hub, suppresses post-close hub events without throwing, and rejects requests.
  await service.handle(0, 20, { action: 'open', hostId: 'host_mac_1' })
  const call5 = bridgeCalls.at(-1)
  const capturedListeners = [...hubListeners]
  await service.close()
  assert.equal(call5.isClosed(), true)
  assert.equal(hubUnsubCount, 1)
  emitted.length = 0
  failListError = new Error('closed hub')
  for (const listener of capturedListeners) {
    listener({ type: 'changed' })
  }
  assert.equal(emitted.length, 0, 'Closed service must ignore late hub events without throwing')
  failListError = null
  await assert.rejects(() => service.handle(0, 21, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 13. Missing emitBinary fails closed with binary_unsupported (no silent Base64 fallback).
  const noBinaryEvents = []
  const noBinaryCalls = []
  const noBinaryService = new RdService(
    {
      port: ctx.port,
      emit(id, data) {
        noBinaryEvents.push({ id, data })
      },
    },
    hub,
    {
      attachViewerPort: (client, hostId, params, port) => {
        let closed = false
        port.onMessage(() => {})
        port.onClose(() => {
          closed = true
        })
        noBinaryCalls.push({ port, isClosed: () => closed })
      },
      monotonicMs: () => nowMs,
      pingIntervalMs: 0,
      statsIntervalMs: 0,
    },
  )
  await noBinaryService.handle(0, 22, { action: 'open', hostId: 'host_mac_1' })
  const noBinCall = noBinaryCalls[0]
  noBinCall.port.send({ type: 'phase', phase: 'live', routeKind: 'direct' })
  noBinCall.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: false,
      seq: 1,
      timestampUs: 1_000,
      width: 800,
      height: 600,
      payload: validJpeg,
    },
  })
  assert.equal(noBinCall.isClosed(), true)
  assert.equal(
    noBinaryEvents.some((e) => e.data.event === 'frame'),
    false,
  )
  assert.deepEqual(noBinaryEvents.find((e) => e.data.event === 'error')?.data.error, {
    code: 'binary_unsupported',
  })
  await noBinaryService.close()

  await verifyViewerClipboard(RdService, ctx, hub, fakeAttach, bridgeCalls, emitted)

  // 14. Keep-alive pause/resume, multi-host session pool, revocation while paused,
  //     async idle_timeout expiry, and concurrent request isolation.
  await verifyLiveRdKeepAlivePool(RdService)
}

async function verifyViewerClipboard(RdService, ctx, hub, attachViewerPort, calls, emitted) {
  let enabled = false
  let changed
  let reads = 0
  let readSignal
  let read = async () => ({ kind: 'private' })
  const writes = []
  let write = async (text) => writes.push(text)
  const service = new RdService(ctx, hub, {
    attachViewerPort,
    pingIntervalMs: 0,
    statsIntervalMs: 0,
    clipboard: {
      own: {
        async read(signal) {
          readSignal = signal
          reads++
          return read()
        },
        write: (text, signal) => write(text, signal),
      },
      enabled: () => enabled,
      onChange(listener) {
        changed = listener
        return () => {
          changed = undefined
        }
      },
    },
  })
  const open = async () => {
    const result = await service.handle(0, 1, { action: 'open', hostId: 'host_mac_1' })
    const seq = result.session.sessionSeq
    const { port, params, outbound } = calls.at(-1)
    const ask = (action, extra = {}) => service.handle(0, 1, { action, sessionSeq: seq, ...extra })
    const receive = (message) => port.send({ type: 'control', message })
    const ready = (clipboard) =>
      receive({
        type: 'session.ready',
        mode: 'view',
        viewerId: 'v1',
        codec: 'jpeg',
        displays: [],
        clipboard,
      })
    const mode = (mode) =>
      receive({ type: 'mode.changed', viewerId: 'v1', mode, activeController: null })
    port.send({ type: 'phase', phase: 'live', routeKind: 'lan-direct' })
    return { params, ask, ready, mode, receive, outbound }
  }
  const denied = { code: 'operation_restricted' }
  const part = { type: 'clipboard', id: 4, part: 0, parts: 1, text: SECRET }
  const off = await open()
  assert.equal(off.params.clipboard, undefined)
  off.ready(true)
  await off.ask('setMode', { mode: 'control' })
  off.mode('control')
  enabled = true
  changed()
  await assert.rejects(off.ask('clipboardFocus'), denied)
  const { params, ask, ready, mode, receive, outbound } = await open()
  assert.equal(params.clipboard, true)
  ready(false)
  await ask('setMode', { mode: 'control' })
  mode('control')
  await assert.rejects(ask('clipboardFocus'), denied)
  ready(true)
  mode('control')
  await assert.rejects(ask('clipboardFocus'), denied)
  await ask('setMode', { mode: 'control' })
  await assert.rejects(ask('clipboardFocus'), denied)
  mode('control')
  await assert.rejects(ask('clipboardPaste'), denied)
  await assert.rejects(ask('clipboardPaste', { text: SECRET }), { code: 'unexpected_field' })
  receive(part)
  assert.equal(reads, 0)
  assert.deepEqual(writes, [])

  await ask('clipboardFocus')
  await nextTurn()
  assert.equal(reads, 1)
  assert.equal(
    outbound.some((m) => m.message?.type === 'clipboard'),
    false,
  )
  receive({ ...part, text: 'a'.repeat(10_001) })
  receive({ ...part, paste: true })
  assert.deepEqual(writes, [])
  receive(part)
  await nextTurn()
  assert.deepEqual(writes, [SECRET])

  // A local paste is sent before the following keystroke, with no clipboard text in UI frames.
  let finishRead
  read = () =>
    new Promise((resolve) => {
      finishRead = resolve
    })
  await ask('clipboardPaste')
  await nextTurn()
  await ask('input', { event: { kind: 'key', code: 'Enter', action: 'press' } })
  assert.equal(
    outbound.some((m) => m.message?.type === 'input'),
    false,
  )
  finishRead({ kind: 'text', text: 'paste me' })
  await nextTurn()
  assert.equal(outbound.at(-2).message.text, 'paste me')
  assert.equal(outbound.at(-2).message.paste, true)
  assert.equal(outbound.at(-1).message.event.code, 'Enter')
  await ask('releaseAll')
  receive(part)
  assert.deepEqual(writes, [SECRET])

  // A slow offer cannot escape after a pause, even if the same session resumes.
  await ask('clipboardFocus')
  await nextTurn()
  await ask('pause', { paused: true })
  assert.equal(readSignal.aborted, true)
  await ask('pause', { paused: false })
  finishRead({ kind: 'text', text: SECRET })
  await nextTurn()
  assert.equal(JSON.stringify(outbound).includes(SECRET), false)
  receive(part)
  assert.deepEqual(writes, [SECRET])

  await ask('clipboardFocus')
  await nextTurn()
  await ask('releaseAll')
  assert.equal(readSignal.aborted, true)
  finishRead({ kind: 'text', text: SECRET })
  await nextTurn()
  assert.equal(JSON.stringify(outbound).includes(SECRET), false)

  read = async () => ({ kind: 'text', text: 'public' })
  let signal
  write = async (_text, active) => {
    signal = active
    await new Promise((resolve) => active.addEventListener('abort', resolve, { once: true }))
  }
  for (const revoke of ['preference', 'control', 'blur', 'pause', 'switch']) {
    await ask('clipboardFocus')
    await nextTurn()
    assert.equal(outbound.at(-1).message.text, 'public')
    receive(part)
    assert.equal(signal.aborted, false)
    if (revoke === 'preference') {
      enabled = false
      changed()
      await assert.rejects(ask('clipboardFocus'), denied)
      enabled = true
      changed()
    } else if (revoke === 'control') {
      mode('view')
      await ask('takeOver')
      mode('control')
    } else if (revoke === 'blur') {
      await ask('releaseAll')
    } else if (revoke === 'pause') {
      await ask('pause', { paused: true })
      await ask('pause', { paused: false })
    } else {
      await open()
    }
    assert.equal(signal.aborted, true)
    receive(part)
    assert.equal(signal.aborted, true)
  }
  const active = await open()
  active.ready(true)
  await active.ask('takeOver')
  active.mode('control')
  await active.ask('clipboardFocus')
  write = async () => {
    throw new Error(SECRET)
  }
  active.receive(part)
  await nextTurn()
  assert.equal(emitted.at(-1).data.event, 'clipboardNotice')
  assert.equal(emitted.at(-1).data.code, 'blocked')
  assert.equal(JSON.stringify(emitted).includes(SECRET), false)
  await service.close()
  assert.equal(changed, undefined)
}

export async function verifyLiveRdKeepAlivePool(RdService) {
  let nowMs = 5_000
  const listeners = new Set()
  const emitted = []
  const binaryEmitted = []
  const calls = []
  const hosts = [
    {
      id: 'host_a',
      name: 'Studio Mac',
      platform: 'darwin',
      online: true,
      state: 'online',
      version: '1.8.0',
      via: 'lan-direct',
    },
    {
      id: 'host_b',
      name: 'Office PC',
      platform: 'win32',
      online: true,
      state: 'online',
      version: '1.8.0',
      via: 'direct',
    },
  ]

  const hub = {
    async start() {},
    p2pAvailable: () => true,
    list: () => hosts,
    client: () => ({
      hostRouteInfo: () => ({
        online: true,
        supportsDataLane: true,
        supportsP2p: true,
        onOfficialRelay: false,
        onBlockedRdRelay: false,
      }),
    }),
    subscribe(fn) {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    async close() {},
  }

  const ctx = {
    port: {
      async request() {
        throw new Error('Unexpected local host request')
      },
    },
    emit(id, data) {
      emitted.push({ id, data })
    },
    emitBinary(id, data, payload) {
      binaryEmitted.push({ id, data, payload })
    },
  }

  const fakeAttach = (_client, hostId, params, port) => {
    const outbound = []
    let closed = false
    port.onMessage((msg) => outbound.push(msg))
    port.onClose(() => {
      closed = true
    })
    calls.push({ hostId, params, port, outbound, isClosed: () => closed })
  }

  const service = new RdService(ctx, hub, {
    attachViewerPort: fakeAttach,
    monotonicMs: () => nowMs,
    minFrameIntervalMs: 10,
    maxUnackedFrames: 2,
    ackStaleMs: 1_000,
    pingIntervalMs: 0,
    statsIntervalMs: 0,
    idleSuspendMs: 80,
  })

  // Invalid pause payloads rejected.
  for (const [bad, code] of [
    [{ action: 'pause', sessionSeq: 1 }, 'invalid_request'],
    [{ action: 'pause', sessionSeq: 0, paused: true }, 'invalid_request'],
    [{ action: 'pause', sessionSeq: 1, paused: 'yes' }, 'invalid_request'],
    [{ action: 'pause', sessionSeq: 1, paused: true, extra: 1 }, 'unexpected_field'],
  ]) {
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
  }

  // Open Host A, confirm control mode, then pause it into background keep-alive.
  const openA = await service.handle(0, 2, { action: 'open', hostId: 'host_a' })
  const seqA = openA.session.sessionSeq
  const callA = calls[0]
  // Pausing while still connecting must fail with session_not_started.
  await assert.rejects(
    () => service.handle(0, 3, { action: 'pause', sessionSeq: seqA, paused: true }),
    { name: 'PreviewError', code: 'session_not_started' },
  )

  callA.port.send({ type: 'phase', phase: 'live', routeKind: 'lan-direct' })
  callA.port.send({
    type: 'control',
    message: {
      type: 'session.ready',
      viewerId: 'va',
      mode: 'view',
      displays: [],
      activeDisplayIndex: 0,
      codec: 'jpeg',
      hardware: false,
      width: 800,
      height: 600,
    },
  })
  await service.handle(0, 4, { action: 'setMode', sessionSeq: seqA, mode: 'control' })
  callA.port.send({
    type: 'control',
    message: { type: 'mode.changed', viewerId: 'va', mode: 'control', activeController: null },
  })

  callA.outbound.length = 0
  const pauseA = await service.handle(0, 5, { action: 'pause', sessionSeq: seqA, paused: true })
  assert.equal(pauseA.phase, 'paused')
  assert.equal(pauseA.paused, true)
  assert.deepEqual(callA.outbound.slice(-2), [
    { type: 'control', message: { type: 'input.releaseAll' } },
    { type: 'control', message: { type: 'video.pause', paused: true } },
  ])

  // While paused, inputs are blocked, in-flight video frames are acked but not emitted to GPUI.
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'input',
        sessionSeq: seqA,
        event: { kind: 'mouseMove', x: 0.5, y: 0.5 },
      }),
    { name: 'PreviewError', code: 'session_not_started' },
  )
  const validJpeg = makeMinimalJpeg(640, 360)
  callA.outbound.length = 0
  binaryEmitted.length = 0
  callA.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: false,
      seq: 1,
      timestampUs: 1_000,
      width: 640,
      height: 360,
      payload: validJpeg,
    },
  })
  assert.equal(binaryEmitted.length, 0, 'Paused session must suppress binary frame emission')
  assert.ok(
    callA.outbound.some((m) => m.type === 'control' && m.message.type === 'video.ack'),
    'Paused session must still ack in-flight video packets',
  )

  // Open Host B while Host A is paused -> BOTH coexist in the multi-host keep-alive pool!
  const openB = await service.handle(0, 7, { action: 'open', hostId: 'host_b' })
  const seqB = openB.session.sessionSeq
  const callB = calls[1]
  assert.equal(callA.isClosed(), false, 'Opening Host B must preserve paused Host A')
  callB.port.send({ type: 'phase', phase: 'live', routeKind: 'direct' })

  nowMs += 20
  const listBoth = await service.handle(0, 8, { action: 'list' })
  assert.equal(listBoth.session?.sessionSeq, seqB)
  assert.equal(listBoth.sessions.length, 2)
  const summaryA = listBoth.sessions.find((s) => s.sessionSeq === seqA)
  assert.equal(summaryA?.phase, 'paused')
  assert.equal(summaryA?.mode, 'control', 'Paused session preserves confirmed control mode')
  assert.equal(summaryA?.idleRemainingMs, 60)

  // Resuming Host A while Host B is live automatically pauses Host B and preserves Host A control mode.
  callA.outbound.length = 0
  callB.outbound.length = 0
  const resumeA = await service.handle(0, 9, { action: 'pause', sessionSeq: seqA, paused: false })
  assert.equal(resumeA.phase, 'live')
  assert.ok(
    callB.outbound.some(
      (m) => m.type === 'control' && m.message.type === 'video.pause' && m.message.paused === true,
    ),
    'Resuming Host A must pause previously live Host B',
  )
  assert.deepEqual(callA.outbound.slice(-2), [
    { type: 'control', message: { type: 'video.pause', paused: false } },
    { type: 'control', message: { type: 'video.requestKeyframe' } },
  ])
  // Confirmed control mode works immediately on resume without extra confirmation friction!
  await service.handle(0, 10, {
    action: 'input',
    sessionSeq: seqA,
    event: { kind: 'mouseMove', x: 0.4, y: 0.6 },
  })
  // Resumed video frame emits immediately without waiting for throttle window.
  callA.port.send({
    type: 'video',
    packet: {
      kind: 'jpeg',
      displayIndex: 0,
      cursorIncluded: true,
      hardwareEncoded: false,
      seq: 2,
      timestampUs: 2_000,
      width: 640,
      height: 360,
      payload: validJpeg,
    },
  })
  assert.equal(binaryEmitted.length, 1)

  // Pause Host A again and simulate remote control revocation while paused:
  // resuming afterwards must strictly enforce read-only until user re-opts-in.
  await service.handle(0, 11, { action: 'pause', sessionSeq: seqA, paused: true })
  callA.port.send({
    type: 'control',
    message: {
      type: 'mode.changed',
      viewerId: 'va',
      mode: 'view',
      activeController: {
        viewerId: 'v_other',
        deviceId: 'other',
        deviceName: 'Other Mac',
        via: 'direct',
      },
    },
  })
  await service.handle(0, 12, { action: 'pause', sessionSeq: seqA, paused: false })
  await assert.rejects(
    () =>
      service.handle(0, 13, {
        action: 'input',
        sessionSeq: seqA,
        event: { kind: 'text', text: 'blocked' },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Async idle_timeout: paused Host B expires after idleSuspendMs without closing live Host A!
  emitted.length = 0
  await new Promise((resolve) => setTimeout(resolve, 140))
  assert.equal(callB.isClosed(), true, 'Expired paused Host B must close on idle_timeout')
  assert.equal(callA.isClosed(), false, 'Live Host A must stay open when Host B times out')
  assert.ok(
    emitted.some(
      (e) =>
        e.data.event === 'closed' && e.data.sessionSeq === seqB && e.data.reason === 'idle_timeout',
    ),
  )

  // Concurrent pause + resume + list sequence on Host A stays race-free, and remote stop
  // while paused tears down Host A cleanly.
  const [p1, p2, l1] = await Promise.all([
    service.handle(0, 14, { action: 'pause', sessionSeq: seqA, paused: true }),
    service.handle(0, 15, { action: 'pause', sessionSeq: seqA, paused: false }),
    service.handle(0, 16, { action: 'list' }),
  ])
  assert.equal(p1.phase, 'paused')
  assert.equal(p2.phase, 'live')
  assert.equal(l1.session?.sessionSeq, seqA)

  await service.handle(0, 17, { action: 'pause', sessionSeq: seqA, paused: true })
  emitted.length = 0
  callA.port.send({
    type: 'control',
    message: { type: 'session.closed', reason: 'kicked_by_owner' },
  })
  assert.equal(callA.isClosed(), false) // bridge closed by remote side, session removed from pool
  assert.ok(
    emitted.some(
      (e) =>
        e.data.event === 'closed' &&
        e.data.sessionSeq === seqA &&
        e.data.reason === 'kicked_by_owner',
    ),
  )
  await assert.rejects(
    () => service.handle(0, 18, { action: 'pause', sessionSeq: seqA, paused: false }),
    { name: 'PreviewError', code: 'session_closed' },
  )

  // Service close tears down all paused and live sessions cleanly without lingering idle timers.
  const openA2 = await service.handle(0, 19, { action: 'open', hostId: 'host_a' })
  const callA2 = calls.at(-1)
  callA2.port.send({ type: 'phase', phase: 'live', routeKind: 'lan-direct' })
  await service.handle(0, 20, {
    action: 'pause',
    sessionSeq: openA2.session.sessionSeq,
    paused: true,
  })
  const openB2 = await service.handle(0, 21, { action: 'open', hostId: 'host_b' })
  const callB2 = calls.at(-1)
  callB2.port.send({ type: 'phase', phase: 'live', routeKind: 'direct' })
  assert.ok(openB2.session.sessionSeq > openA2.session.sessionSeq)
  await service.close()
  assert.equal(callA2.isClosed(), true)
  assert.equal(callB2.isClosed(), true)
}

function parseWireStream(raw) {
  const frames = []
  let offset = 0
  while (offset < raw.length) {
    if (raw[offset] === 0x00) {
      assert.ok(offset + 12 <= raw.length, 'Truncated binary header')
      assert.equal(raw[offset + 1], 0x4b)
      assert.equal(raw[offset + 2], 0x42)
      assert.equal(raw[offset + 3], 0x01)
      const metaLen = raw.readUInt32BE(offset + 4)
      const payloadLen = raw.readUInt32BE(offset + 8)
      const metaStart = offset + 12
      const payloadStart = metaStart + metaLen
      const end = payloadStart + payloadLen
      assert.ok(end <= raw.length, 'Truncated binary frame body')
      const meta = JSON.parse(raw.subarray(metaStart, payloadStart).toString('utf8'))
      frames.push({
        kind: 'binary',
        meta,
        payload: new Uint8Array(raw.subarray(payloadStart, end)),
      })
      offset = end
    } else {
      const nl = raw.indexOf(0x0a, offset)
      assert.ok(nl > offset, 'Missing NDJSON newline')
      frames.push({ kind: 'json', frame: JSON.parse(raw.subarray(offset, nl).toString('utf8')) })
      offset = nl + 1
    }
  }
  return frames
}

export async function verifyLiveBinaryPipe(LivePipeWriter, encodeLiveBinaryFrame) {
  const frame = (seq, payload) => ({
    v: 1,
    op: 'binary',
    id: 0,
    service: 'rd',
    token: 0,
    data: { event: 'frame', sessionSeq: 1, hostId: `h-${SECRET}`, seq },
    payload,
  })
  const jpeg1 = makeMinimalJpeg(640, 360)
  const jpeg2 = makeMinimalJpeg(800, 600)
  const jpeg3 = makeMinimalJpeg(1024, 768)
  const invalid = frame(0, new Uint8Array(0))
  assert.equal(encodeLiveBinaryFrame(invalid), null)
  assert.equal(encodeLiveBinaryFrame(frame(1, new Uint8Array(4 * 1024 * 1024 + 1))), null)
  for (const extra of [
    { id: 1 },
    { service: 'files' },
    { token: 1 },
    { data: 'x'.repeat(16384) },
  ]) {
    assert.equal(encodeLiveBinaryFrame({ ...frame(1, jpeg1), ...extra }), null)
  }

  // The writer serializes mixed JSON + binary frames, honors backpressure, coalesces queued
  // binary frames to depth 1, preserves JSON control ordering, and redacts metadata only.
  const chunks = []
  let backpressure = false
  let corkDepth = 0
  const emitter = new EventEmitter()
  const stream = {
    writable: true,
    destroyed: false,
    write(chunk, cb) {
      const bytes = typeof chunk === 'string' ? Buffer.from(chunk, 'utf8') : Buffer.from(chunk)
      if (bytes.length > 0) chunks.push(bytes)
      cb?.(null)
      return !backpressure
    },
    once(event, fn) {
      emitter.once(event, fn)
    },
    off(event, fn) {
      emitter.off(event, fn)
    },
    cork() {
      corkDepth += 1
    },
    uncork() {
      corkDepth -= 1
    },
  }

  let invalidCount = 0
  let overflowCount = 0
  const options = {
    onError: () => assert.fail('Unexpected pipe failure'),
    redact: (s) => s.replaceAll(SECRET, '[redacted]'),
    maxQueuedJsonBytes: 256,
    maxQueuedJsonFrames: 4,
    onInvalidBinary: () => {
      invalidCount += 1
    },
    onOverflow: () => {
      overflowCount += 1
    },
  }
  const writer = new LivePipeWriter(stream, options)

  // Trigger backpressure on the first JSON write.
  backpressure = true
  assert.equal(writer.write({ v: 1, op: 'accepted', id: 0 }), true)
  const writesWhilePaused = chunks.length
  assert.equal(writesWhilePaused, 1)

  // Queue binary seq=1, a JSON control event, then binary seq=2 and seq=3 while paused.
  assert.equal(writer.write(frame(1, jpeg1)), true)
  assert.equal(
    writer.write({
      v: 1,
      op: 'service',
      service: 'rd',
      id: 0,
      token: 0,
      data: { event: 'phase', phase: 'live' },
    }),
    true,
  )
  assert.equal(writer.write(frame(2, jpeg2)), true)
  assert.equal(writer.write(frame(3, jpeg3)), true)
  assert.equal(writer.write(invalid), false)
  assert.equal(invalidCount, 1)
  assert.equal(chunks.length, writesWhilePaused, 'No writes may occur while waiting for drain')
  assert.equal(writer.droppedBinaryFrames, 2)

  // Release backpressure and drain.
  backpressure = false
  emitter.emit('drain')
  await writer.finish()
  assert.equal(corkDepth, 0)

  const parsed = parseWireStream(Buffer.concat(chunks))
  assert.equal(parsed.length, 3)
  assert.deepEqual(parsed[0], { kind: 'json', frame: { v: 1, op: 'accepted', id: 0 } })
  assert.equal(parsed[1].kind, 'json')
  assert.equal(parsed[1].frame.data.event, 'phase')
  assert.equal(parsed[2].kind, 'binary')
  assert.equal(parsed[2].meta.data.seq, 3)
  assert.equal(parsed[2].meta.data.hostId, 'h-[redacted]')
  assert.deepEqual(parsed[2].payload, jpeg3)

  assert.equal(writer.write(frame(4, jpeg1)), false)
  // A new blocked pipe fails visibly when its control queue fills.
  backpressure = true
  const blocked = new LivePipeWriter(stream, options)
  for (let i = 0; i < 7; i++) {
    assert.equal(blocked.write({ v: 1, op: 'accepted', id: i }), i < 5)
  }
  assert.equal(overflowCount, 1)
  await blocked.finish()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: rdMod }, { module: protoMod }, { module: pipeMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-rd.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-protocol.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-pipe.ts'), opts),
  ])
  await verifyLiveRd(rdMod.RdService)
  await verifyLiveBinaryPipe(pipeMod.LivePipeWriter, protoMod.encodeLiveBinaryFrame)
  console.log('Live rd checks passed.')
}
