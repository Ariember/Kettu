// Run alone with `node native/desktop/preview/live-devices.test.mjs`.
// Uses only an in-memory mock device host and an isolated temp downloads directory;
// never spawns workers, scans real devices, opens sockets, or touches real Downloads/SDKs.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

const SECRET_CANARY = 'dev-secret-canary-7731-token'
const LOCAL_PATH_CANARY = 'C:\\Users\\alice\\AppData\\Local\\Android\\Sdk\\platform-tools\\adb.exe'

/** Builds a minimal valid PNG (signature + IHDR + optional extra chunk + IEND) for inspectImageBytes. */
function makePng(width, height, options = {}) {
  const { animated = false, padBytes = 0 } = options
  const chunks = []
  const pushChunk = (type, payload) => {
    const header = Buffer.alloc(8)
    header.writeUInt32BE(payload.length, 0)
    header.write(type, 4, 4, 'ascii')
    const crc = Buffer.alloc(4)
    chunks.push(header, payload, crc)
  }

  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8 // bit depth
  ihdr[9] = 6 // RGBA
  pushChunk('IHDR', ihdr)

  if (animated) {
    const actl = Buffer.alloc(8)
    actl.writeUInt32BE(2, 0)
    pushChunk('acTL', actl)
  }
  if (padBytes > 0) {
    pushChunk('IDAT', Buffer.alloc(padBytes))
  }
  pushChunk('IEND', Buffer.alloc(0))

  return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), ...chunks])
}

/** Builds a minimal valid JPEG header (SOI + SOF0 + EOI) accepted by inspectImageBytes. */
function makeJpeg(width, height) {
  const sof0 = Buffer.alloc(13)
  sof0[0] = 0xff
  sof0[1] = 0xc0
  sof0.writeUInt16BE(11, 2) // segment length
  sof0[4] = 8 // precision
  sof0.writeUInt16BE(height, 5)
  sof0.writeUInt16BE(width, 7)
  sof0[9] = 3 // components
  return Buffer.concat([Buffer.from([0xff, 0xd8]), sof0, Buffer.from([0xff, 0xd9])])
}

function toArrayBuffer(buf) {
  return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength)
}

function makePortError(code, message) {
  const error = new Error(message)
  error.name = 'PortRequestError'
  error.code = code
  return error
}

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

export async function verifyLiveDevices({ DevicesService, PreviewError, muxIsoBmffMp4 }) {
  const tempDownloads = await mkdtemp(path.join(os.tmpdir(), 'kettu-live-devices-test-'))
  try {
    // Mutable in-memory row -> session bindings and session summaries.
    const bindings = new Map([
      [1, 'sess-a'],
      [2, 'sess-b'],
    ])
    const summaries = new Map([
      ['sess-a', { id: 'sess-a', title: 'Session A', status: 'ready', archivedAt: null }],
      ['sess-b', { id: 'sess-b', title: 'Session B', status: 'ready', archivedAt: null }],
      [
        'sess-other',
        { id: 'sess-other', title: 'Checkout Flow', status: 'running', archivedAt: null },
      ],
      [
        'sess-archived',
        {
          id: 'sess-archived',
          title: 'Old Session',
          status: 'closed',
          archivedAt: 1_700_000_000_000,
        },
      ],
    ])
    const emitted = []

    const context = {
      session(rowId) {
        const id = bindings.get(rowId)
        if (!id || !summaries.has(id)) throw new PreviewError('session_not_started')
        return id
      },
      listed(sessionId) {
        return summaries.has(sessionId)
      },
      sessionDirectory: {
        get(sessionId) {
          return summaries.get(sessionId)
        },
      },
      emit(rowId, payload) {
        emitted.push({ rowId, payload })
      },
    }

    let env = {
      platform: 'win32',
      ios: false,
      iosStream: false,
      android: true,
      problems: ['xcode-missing', 'bogus-injected-problem'],
    }

    let devices = [
      {
        id: 'avd:Pixel_8_API_35',
        platform: 'android',
        kind: 'emulator',
        name: 'Pixel 8 API 35',
        osVersion: '15',
        model: 'Pixel 8',
        state: 'shutdown',
        connection: null,
        sessionId: null,
        operator: null,
        problems: [],
        input: false,
        bootedByHost: true,
      },
      {
        id: 'android:R58N1234567',
        platform: 'android',
        kind: 'physical',
        name: 'R58N1234567',
        osVersion: '14',
        model: null,
        state: 'unavailable',
        connection: 'usb',
        sessionId: null,
        operator: null,
        problems: ['usb-debugging-unauthorized', 'not-a-real-problem'],
        input: false,
        bootedByHost: false,
      },
      {
        id: 'ios-sim:00008110-ABCDEF1234',
        platform: 'ios',
        kind: 'simulator',
        name: 'iPhone 16 Pro',
        osVersion: '18.2',
        model: 'iPhone 16 Pro',
        state: 'booted',
        connection: null,
        sessionId: 'sess-other',
        operator: {
          sessionId: 'sess-other',
          agentName: 'Codex',
          user: false,
          control: { kind: 'agent', acting: true },
        },
        problems: [],
        input: true,
        bootedByHost: false,
      },
    ]

    const calls = []
    const eventListeners = new Set()
    const emitHostEvent = (event) => {
      for (const listener of [...eventListeners]) listener(event)
    }
    let screenshotResult = { png: toArrayBuffer(makePng(390, 844)) }
    let currentAppearance = 'dark'
    let hook = null
    let fakeNow = 1_735_000_000_000

    const host = {
      onEvent(listener) {
        eventListeners.add(listener)
        return () => eventListeners.delete(listener)
      },
      async request(method, params) {
        calls.push({ method, params })
        if (hook) {
          const out = await hook(method, params)
          if (out !== undefined) return out
        }
        switch (method) {
          case 'devices.environment':
            return { ...env, problems: [...env.problems] }
          case 'devices.list':
            return devices.map((item) => ({
              ...item,
              problems: [...item.problems],
              operator: item.operator ? { ...item.operator } : null,
            }))
          case 'devices.watchList':
          case 'devices.unwatchList':
          case 'devices.unwatch':
          case 'devices.ack':
            return undefined
          case 'devices.watch': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            return {
              screen: {
                width: 390,
                height: 844,
                orientation: 'portrait',
                codec: 'avc1.640028',
              },
            }
          }
          case 'devices.open': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found) throw makePortError('not_found', `missing ${LOCAL_PATH_CANARY}`)
            if (found.sessionId && found.sessionId !== params.sessionId) {
              throw makePortError('busy', `held by another ${SECRET_CANARY}`)
            }
            if (found.id === 'avd:Pixel_8_API_35') {
              found.id = 'android:emulator-5554'
              found.state = 'booted'
              found.sessionId = params.sessionId
              found.input = false
              found.bootedByHost = true
            } else {
              found.sessionId = params.sessionId
            }
            return { ...found }
          }
          case 'devices.move': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found) throw makePortError('not_found', 'missing')
            found.sessionId = params.sessionId
            found.operator = null
            found.input = true
            return { ...found }
          }
          case 'devices.close': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', `denied ${SECRET_CANARY}`)
            }
            found.sessionId = null
            found.operator = null
            found.input = false
            return undefined
          }
          case 'devices.shutdown': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            if (found.id === 'android:emulator-5554') {
              found.id = 'avd:Pixel_8_API_35'
            }
            found.state = 'shutdown'
            found.operator = null
            found.input = false
            return undefined
          }
          case 'devices.appearance': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            return { appearance: currentAppearance }
          }
          case 'devices.setAppearance': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            currentAppearance = params.appearance
            return undefined
          }
          case 'devices.takeOver': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            found.operator = {
              sessionId: params.sessionId,
              agentName: 'Codex',
              user: true,
              control: { kind: 'you', since: 100 },
            }
            return undefined
          }
          case 'devices.handBack': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            found.operator = {
              sessionId: params.sessionId,
              agentName: 'Codex',
              user: false,
              control: { kind: 'agent', acting: false },
            }
            return undefined
          }
          case 'devices.screenshot': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            found.input = true
            return screenshotResult
          }
          case 'devices.input': {
            const found = devices.find((item) => item.id === params.deviceId)
            if (!found || found.sessionId !== params.sessionId) {
              throw makePortError('forbidden', 'not holder')
            }
            return undefined
          }
          default:
            throw makePortError('unknown_method', `unexpected ${method}`)
        }
      },
    }

    // 1. Construction performs zero automatic scanning or host calls.
    const service = new DevicesService(context, host, {
      downloadsDir: () => tempDownloads,
      frameIntervalMs: 30,
      now: () => fakeNow,
    })
    assert.equal(calls.length, 0)

    // 2. Reject unbound row, archived session, wire sessionId, invalid token/action without host calls.
    await assert.rejects(() => service.handle(99, 1, { action: 'list' }), {
      name: 'PreviewError',
      code: 'session_not_started',
    })
    bindings.set(3, 'sess-archived')
    await assert.rejects(() => service.handle(3, 1, { action: 'list' }), {
      name: 'PreviewError',
      code: 'session_closed',
    })
    await assert.rejects(() => service.handle(1, 1, { action: 'list', sessionId: 'sess-a' }), {
      name: 'PreviewError',
      code: 'unexpected_field',
    })
    await assert.rejects(() => service.handle(1, 0, { action: 'list' }), {
      name: 'PreviewError',
      code: 'invalid_token',
    })
    await assert.rejects(() => service.handle(1, 1, { action: 'bogusAction' }), {
      name: 'PreviewError',
      code: 'unsupported_op',
    })
    assert.equal(calls.length, 0)

    // 3. watchList starts host polling (refcounted) and returns opaque handles + holder metadata.
    const listedA = await service.handle(1, 1, { action: 'watchList' })
    assert.equal(listedA.action, 'watchList')
    assert.equal(listedA.session, 'sess-a')
    assert.equal(listedA.revision, 1)
    assert.equal('frame' in listedA, false)
    assert.equal(calls.filter((c) => c.method === 'devices.watchList').length, 1)
    assert.deepEqual(listedA.environment, {
      android: true,
      ios: false,
      iosStream: false,
      problems: ['xcode-missing'],
    })
    assert.equal(listedA.devices.length, 3)

    const listedJson = JSON.stringify(listedA)
    assert.equal(listedJson.includes('R58N1234567'), false, 'must never leak Android serial')
    assert.equal(listedJson.includes('00008110-ABCDEF1234'), false, 'must never leak iOS UDID')
    assert.equal(listedJson.includes('avd:Pixel_8_API_35'), false, 'must never leak raw AVD id')
    assert.equal(listedJson.includes('sess-other'), false, 'must never leak other session ID')

    const avdItem = listedA.devices.find((d) => d.name === 'Pixel 8 API 35')
    const physItem = listedA.devices.find((d) => d.kind === 'physical')
    const otherItem = listedA.devices.find((d) => d.name === 'iPhone 16 Pro')
    assert.ok(avdItem && /^dev_[0-9a-f]{12}$/.test(avdItem.id))
    assert.equal(avdItem.bootedByHost, true)
    assert.ok(physItem && physItem.name === 'Android device')
    assert.deepEqual(physItem.problems, ['usb-debugging-unauthorized'])
    assert.ok(otherItem)
    assert.equal(otherItem.holder, 'other')
    assert.equal(otherItem.holderTitle, 'Checkout Flow')
    assert.equal(otherItem.holderStatus, 'running')
    assert.equal(otherItem.control, 'idle')
    assert.equal(otherItem.input, false)

    // devices.changed event pushes updated snapshot to watched rows preserving opaque handles.
    const emittedBeforeChange = emitted.length
    emitHostEvent({
      type: 'devices.changed',
      devices: devices.map((item) => ({ ...item })),
    })
    const changePush = emitted.slice(emittedBeforeChange).find((e) => e.payload.event === 'changed')
    assert.ok(changePush)
    assert.equal(changePush.rowId, 1)
    assert.equal(changePush.payload.devices.find((d) => d.name === 'Pixel 8 API 35').id, avdItem.id)
    const revAfterChange = changePush.payload.revision

    // 4. Cross-row isolation: row 2 gets distinct handles and shares host watchList refcount.
    const listedB = await service.handle(2, 1, { action: 'watchList' })
    assert.equal(listedB.session, 'sess-b')
    assert.equal(calls.filter((c) => c.method === 'devices.watchList').length, 1)
    const avdItemB = listedB.devices.find((d) => d.name === 'Pixel 8 API 35')
    assert.ok(avdItemB)
    assert.notEqual(avdItemB.id, avdItem.id)
    await assert.rejects(
      () =>
        service.handle(2, 2, {
          action: 'open',
          deviceId: avdItem.id,
          revision: listedB.revision,
        }),
      { name: 'PreviewError', code: 'not_found' },
    )
    // Unwatching row 2 keeps host watchList active for row 1.
    await service.handle(2, 3, { action: 'unwatchList' })
    assert.equal(calls.filter((c) => c.method === 'devices.unwatchList').length, 0)

    // 5. One-click open (NO confirmed required!) + explicit confirmed: false still rejected.
    await assert.rejects(
      () =>
        service.handle(1, 4, {
          action: 'open',
          deviceId: avdItem.id,
          revision: revAfterChange,
          confirmed: false,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        service.handle(1, 5, {
          action: 'open',
          deviceId: otherItem.id,
          revision: revAfterChange,
        }),
      { name: 'PreviewError', code: 'session_busy' },
    )

    const opened = await service.handle(1, 6, {
      action: 'open',
      deviceId: avdItem.id,
      revision: revAfterChange,
    })
    assert.equal(opened.action, 'open')
    assert.equal('frame' in opened, false, 'only capture may carry frame')
    assert.equal(JSON.stringify(opened).includes('emulator-5554'), false)
    const booted = opened.devices.find((d) => d.id === avdItem.id)
    assert.ok(booted, 'handle should smoothly track AVD -> serial boot transition')
    assert.equal(booted.holder, 'here')
    assert.equal(booted.state, 'booted')
    assert.equal(booted.bootedByHost, true)

    // 6. Cross-session move works immediately (no confirmation required) via devices.move.
    const moved = await service.handle(1, 7, {
      action: 'move',
      deviceId: otherItem.id,
      revision: opened.revision,
    })
    assert.equal(moved.action, 'move')
    const movedIphone = moved.devices.find((d) => d.id === otherItem.id)
    assert.ok(movedIphone && movedIphone.holder === 'here')
    assert.ok(
      calls.some(
        (c) =>
          c.method === 'devices.move' &&
          c.params.deviceId === 'ios-sim:00008110-ABCDEF1234' &&
          c.params.sessionId === 'sess-a',
      ),
    )

    // 7. Appearance query & light/dark toggle.
    const appBefore = await service.handle(1, 8, {
      action: 'appearance',
      deviceId: booted.id,
      revision: moved.revision,
    })
    assert.equal(appBefore.appearance, 'dark')
    const appAfter = await service.handle(1, 9, {
      action: 'setAppearance',
      deviceId: booted.id,
      revision: moved.revision,
      appearance: 'light',
    })
    assert.equal(appAfter.appearance, 'light')
    assert.equal(currentAppearance, 'light')

    // 8. Continuous live streaming: watch -> seed JPEG + H.264 frames + host ack + preview PNG pump + recording + saveScreenshot.
    const watched = await service.handle(1, 10, {
      action: 'watch',
      deviceId: booted.id,
      revision: moved.revision,
    })
    assert.equal(watched.action, 'watch')
    assert.equal(watched.stream.deviceId, booted.id)
    assert.equal(watched.stream.state, 'live')
    assert.equal(watched.stream.screen.codec, 'avc1.640028')
    assert.equal(watched.stream.canRecord, false)

    // Seed JPEG frame arrives immediately as a JPEG preview event + queues host devices.ack.
    const avccConfig = new Uint8Array([
      0x01, 0x64, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x28, 0x01, 0x00, 0x02,
      0x68, 0xee,
    ])
    const keyAu = new Uint8Array([0x00, 0x00, 0x00, 0x04, 0x65, 0x88, 0x84, 0x01])
    const deltaAu = new Uint8Array([0x00, 0x00, 0x00, 0x04, 0x41, 0x9a, 0x02, 0x03])

    emitHostEvent({
      type: 'device.frame',
      deviceId: 'android:emulator-5554',
      seq: 1,
      kind: 'seed',
      data: toArrayBuffer(makeJpeg(390, 844)),
    })
    emitHostEvent({
      type: 'device.frame',
      deviceId: 'android:emulator-5554',
      seq: 2,
      kind: 'description',
      data: toArrayBuffer(avccConfig),
    })
    emitHostEvent({
      type: 'device.frame',
      deviceId: 'android:emulator-5554',
      seq: 3,
      kind: 'key',
      data: toArrayBuffer(keyAu),
    })
    emitHostEvent({
      type: 'device.act',
      deviceId: 'android:emulator-5554',
      at: { x: 0.4, y: 0.6 },
    })

    await delay(50)
    assert.ok(
      calls.some(
        (c) =>
          c.method === 'devices.ack' &&
          c.params.deviceId === 'android:emulator-5554' &&
          c.params.seq === 3,
      ),
      'must acknowledge received video frames to host',
    )
    const jpegPush = emitted.find((e) => e.payload.event === 'frame' && e.payload.format === 'jpeg')
    assert.ok(jpegPush && jpegPush.payload.width === 390 && jpegPush.payload.height === 844)
    const streamRecordablePush = emitted.find(
      (e) => e.payload.event === 'stream' && e.payload.canRecord === true,
    )
    assert.ok(streamRecordablePush)
    const actPush = emitted.find((e) => e.payload.event === 'act')
    assert.deepEqual(actPush.payload.at, { x: 0.4, y: 0.6 })

    // Ack the JPEG seed frame -> backpressure releases and continuous PNG preview frame arrives.
    await service.handle(1, 11, {
      action: 'ack',
      deviceId: booted.id,
      seq: jpegPush.payload.seq,
    })
    await delay(50)
    const pngPush = emitted.find((e) => e.payload.event === 'frame' && e.payload.format === 'png')
    assert.ok(pngPush && pngPush.payload.deviceId === booted.id)
    await service.handle(1, 110, {
      action: 'ack',
      deviceId: booted.id,
      seq: pngPush.payload.seq,
    })

    // Start recording, feed delta frame, stop recording -> valid .mp4 written to isolated tempDownloads!
    const startedRec = await service.handle(1, 12, {
      action: 'startRecording',
      deviceId: booted.id,
      revision: moved.revision,
    })
    assert.ok(startedRec.recording && startedRec.recording.deviceId === booted.id)
    fakeNow += 33
    emitHostEvent({
      type: 'device.frame',
      deviceId: 'android:emulator-5554',
      seq: 4,
      kind: 'delta',
      data: toArrayBuffer(deltaAu),
    })
    fakeNow += 33
    const stoppedRec = await service.handle(1, 13, {
      action: 'stopRecording',
      deviceId: booted.id,
    })
    assert.equal(stoppedRec.recording, null)
    assert.equal(stoppedRec.savedCapture.kind, 'mp4')
    assert.ok(stoppedRec.savedCapture.path.startsWith(tempDownloads))
    const mp4Bytes = await readFile(stoppedRec.savedCapture.path)
    assert.equal(mp4Bytes.subarray(4, 8).toString('ascii'), 'ftyp')
    assert.ok(mp4Bytes.includes(Buffer.from('mdat', 'ascii')))
    assert.ok(mp4Bytes.includes(Buffer.from('moov', 'ascii')))
    assert.ok(mp4Bytes.includes(Buffer.from('avc1', 'ascii')))
    assert.ok(mp4Bytes.includes(Buffer.from('avcC', 'ascii')))
    assert.ok(mp4Bytes.includes(Buffer.from('stss', 'ascii')))

    // Direct HEVC muxer verification.
    const hevcMp4 = muxIsoBmffMp4({
      codec: 'hvc1.1.6.L153.B0',
      description: new Uint8Array([1, 2, 3, 4]),
      width: 1179,
      height: 2556,
      samples: [
        { data: keyAu, key: true, atMs: 1000 },
        { data: deltaAu, key: false, atMs: 1033 },
      ],
    })
    assert.ok(hevcMp4.includes(Buffer.from('hvc1', 'ascii')))
    assert.ok(hevcMp4.includes(Buffer.from('hvcC', 'ascii')))

    // saveScreenshot writes non-overwriting PNG into tempDownloads.
    const shot1 = await service.handle(1, 14, {
      action: 'saveScreenshot',
      deviceId: booted.id,
      revision: moved.revision,
    })
    const shot2 = await service.handle(1, 15, {
      action: 'saveScreenshot',
      deviceId: booted.id,
      revision: moved.revision,
    })
    assert.equal(shot1.savedCapture.kind, 'png')
    assert.notEqual(
      shot1.savedCapture.path,
      shot2.savedCapture.path,
      'must never overwrite capture',
    )
    const savedPng = await readFile(shot1.savedCapture.path)
    assert.equal(savedPng.subarray(0, 8).toString('hex'), '89504e470d0a1a0a')

    // Stop watching cleanly.
    await service.handle(1, 16, { action: 'unwatch', deviceId: booted.id })
    assert.ok(calls.some((c) => c.method === 'devices.unwatch'))

    // 9. Capture returns single-shot bare base64 PNG and validates size/dimensions/pixels/APNG.
    const captured = await service.handle(1, 17, {
      action: 'capture',
      deviceId: booted.id,
      revision: moved.revision,
    })
    assert.equal(captured.action, 'capture')
    assert.ok(captured.frame)
    assert.equal(captured.frame.deviceId, booted.id)
    assert.equal(captured.frame.width, 390)
    assert.equal(captured.frame.height, 844)
    assert.equal(captured.frame.png.startsWith('data:'), false)

    const badShots = [
      { png: toArrayBuffer(Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10])) },
      { png: toArrayBuffer(makePng(320, 240, { animated: true })) },
      { png: toArrayBuffer(makePng(320, 240, { padBytes: 3 * 1024 * 1024 })) },
      { png: toArrayBuffer(makePng(8193, 100)) },
      { png: toArrayBuffer(makePng(4000, 3001)) },
    ]
    for (const [idx, bad] of badShots.entries()) {
      screenshotResult = bad
      await assert.rejects(
        () =>
          service.handle(1, 20 + idx, {
            action: 'capture',
            deviceId: booted.id,
            revision: captured.revision,
          }),
        { name: 'PreviewError', code: 'request_failed' },
      )
    }
    screenshotResult = { png: toArrayBuffer(makePng(390, 844)) }

    // 10. Input validation + tap + scroll + lock button + key + text.
    const badInputs = [
      [{ type: 'tap', x: -0.1, y: 0.5 }, 'invalid_request'],
      [{ type: 'tap', x: 0.5, y: 1.1 }, 'invalid_request'],
      [{ type: 'tap', x: Number.NaN, y: 0.5 }, 'invalid_request'],
      [{ type: 'tap', x: 0.5, y: 0.5, finger: 0 }, 'unexpected_field'],
      [{ type: 'touch', phase: 'cancel', x: 0.5, y: 0.5 }, 'invalid_request'],
      [{ type: 'touch', phase: 'begin', x: 0.5, y: 0.5, finger: 12 }, 'invalid_request'],
      [{ type: 'button', button: 'power' }, 'invalid_request'],
      [{ type: 'text', text: '' }, 'empty_text'],
      [{ type: 'text', text: 'a'.repeat(513) }, 'text_too_long'],
      [{ type: 'text', text: 'hello\nworld' }, 'invalid_request'],
      [{ type: 'key', phase: 'down', code: 'KeyA' }, 'invalid_request'],
    ]
    for (const [idx, [badInput, expectedCode]] of badInputs.entries()) {
      await assert.rejects(
        () =>
          service.handle(1, 30 + idx, {
            action: 'input',
            deviceId: booted.id,
            revision: captured.revision,
            input: badInput,
          }),
        { name: 'PreviewError', code: expectedCode },
      )
    }

    const beforeTap = calls.length
    const afterTap = await service.handle(1, 50, {
      action: 'input',
      deviceId: booted.id,
      revision: captured.revision,
      input: { type: 'tap', x: 0.25, y: 0.75 },
    })
    const tapCalls = calls.slice(beforeTap).filter((c) => c.method === 'devices.input')
    assert.deepEqual(tapCalls, [
      {
        method: 'devices.input',
        params: {
          deviceId: 'android:emulator-5554',
          sessionId: 'sess-a',
          input: { type: 'touch', phase: 'begin', x: 0.25, y: 0.75 },
        },
      },
      {
        method: 'devices.input',
        params: {
          deviceId: 'android:emulator-5554',
          sessionId: 'sess-a',
          input: { type: 'touch', phase: 'end', x: 0.25, y: 0.75 },
        },
      },
    ])

    const afterScroll = await service.handle(1, 51, {
      action: 'input',
      deviceId: booted.id,
      revision: afterTap.revision,
      input: { type: 'scroll', x: 0.5, y: 0.5, dx: 0, dy: -120 },
    })
    assert.deepEqual(calls.filter((c) => c.method === 'devices.input').at(-1).params.input, {
      type: 'scroll',
      x: 0.5,
      y: 0.5,
      dx: 0,
      dy: -120,
    })

    const afterLock = await service.handle(1, 52, {
      action: 'input',
      deviceId: booted.id,
      revision: afterScroll.revision,
      input: { type: 'button', button: 'lock' },
    })
    // Drag / swipe touch sequence: begin -> move -> end.
    const beforeDrag = calls.length
    const dragBegin = await service.handle(1, 520, {
      action: 'input',
      deviceId: booted.id,
      revision: afterLock.revision,
      input: { type: 'touch', phase: 'begin', x: 0.5, y: 0.8 },
    })
    assert.equal(dragBegin.revision, afterLock.revision)
    const dragMove = await service.handle(1, 521, {
      action: 'input',
      deviceId: booted.id,
      revision: dragBegin.revision,
      input: { type: 'touch', phase: 'move', x: 0.5, y: 0.4 },
    })
    assert.equal(dragMove.revision, afterLock.revision)
    const dragEnd = await service.handle(1, 522, {
      action: 'input',
      deviceId: booted.id,
      revision: dragMove.revision,
      input: { type: 'touch', phase: 'end', x: 0.5, y: 0.2 },
    })
    const dragInputs = calls.slice(beforeDrag).filter((c) => c.method === 'devices.input')
    assert.deepEqual(
      dragInputs.map((c) => [c.params.input.phase, c.params.input.y]),
      [
        ['begin', 0.8],
        ['move', 0.4],
        ['end', 0.2],
      ],
    )
    const afterKey = await service.handle(1, 53, {
      action: 'input',
      deviceId: booted.id,
      revision: dragEnd.revision,
      input: { type: 'key', phase: 'down', code: 'Enter' },
    })
    const afterText = await service.handle(1, 54, {
      action: 'input',
      deviceId: booted.id,
      revision: afterKey.revision,
      input: { type: 'text', text: '你好 Kettu!' },
    })
    assert.equal(afterText.action, 'input')
    assert.equal(
      calls.filter((c) => c.method === 'devices.input').at(-1).params.input.text,
      '你好 Kettu!',
    )

    // 11. Agent control blocks input; one-click takeOver & handBack (NO confirmation required!).
    const emu = devices.find((d) => d.id === 'android:emulator-5554')
    emu.operator = {
      sessionId: 'sess-a',
      agentName: 'Codex',
      user: false,
      control: { kind: 'agent', acting: true },
    }
    const agentList = await service.handle(1, 60, { action: 'list' })
    const agentHandle = agentList.devices.find((d) => d.id === booted.id).id
    assert.equal(agentList.devices.find((d) => d.id === agentHandle).control, 'agent')
    assert.equal(agentList.devices.find((d) => d.id === agentHandle).agentName, 'Codex')

    await assert.rejects(
      () =>
        service.handle(1, 61, {
          action: 'input',
          deviceId: agentHandle,
          revision: agentList.revision,
          input: { type: 'button', button: 'back' },
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )

    const takenOver = await service.handle(1, 62, {
      action: 'takeOver',
      deviceId: agentHandle,
      revision: agentList.revision,
    })
    assert.equal(takenOver.devices.find((d) => d.id === agentHandle).control, 'you')

    const handedBack = await service.handle(1, 63, {
      action: 'handBack',
      deviceId: agentHandle,
      revision: takenOver.revision,
    })
    assert.equal(handedBack.devices.find((d) => d.id === agentHandle).control, 'agent')

    // 12. Shutdown simulator/emulator (one-click, no confirmation) tracks AVD lease rebind + one-click close.
    const shut = await service.handle(1, 64, {
      action: 'shutdown',
      deviceId: agentHandle,
      revision: handedBack.revision,
    })
    assert.equal(shut.action, 'shutdown')
    assert.ok(shut.targetDeviceId, 'shutdown should follow AVD handle rebind')
    assert.equal(shut.devices.find((d) => d.id === shut.targetDeviceId).state, 'shutdown')
    assert.equal(shut.devices.find((d) => d.id === shut.targetDeviceId).holder, 'here')
    assert.ok(calls.some((c) => c.method === 'devices.shutdown'))

    const closedDev = await service.handle(1, 65, {
      action: 'close',
      deviceId: shut.targetDeviceId,
      revision: shut.revision,
      shutdown: false,
    })
    assert.equal(closedDev.devices.find((d) => d.id === shut.targetDeviceId).holder, 'free')

    // 13. Concurrency guard rejects duplicate in-flight list; host errors map safely without leaking text.
    const gate = deferred()
    hook = async (method) => {
      if (method === 'devices.list') {
        await gate.promise
        throw makePortError('unavailable', `adb failed at ${LOCAL_PATH_CANARY} ${SECRET_CANARY}`)
      }
      return undefined
    }
    const pendingList = service.handle(1, 70, { action: 'list' })
    await assert.rejects(() => service.handle(1, 71, { action: 'list' }), {
      name: 'PreviewError',
      code: 'session_busy',
    })
    gate.resolve()
    await assert.rejects(
      () => pendingList,
      (error) => {
        assert.equal(error.name, 'PreviewError')
        assert.equal(error.code, 'request_failed')
        assert.equal(error.message.includes(SECRET_CANARY), false)
        assert.equal(error.message.includes(LOCAL_PATH_CANARY), false)
        return true
      },
    )
    hook = null

    // 14. receive(session.removed) cleans up row + stops host watchList when last watcher leaves; close() rejects subsequent requests.
    service.receive({ type: 'session.removed', sessionId: 'sess-a' })
    assert.equal(calls.filter((c) => c.method === 'devices.unwatchList').length, 1)

    // 14b. device.screen rotation & post-input/appearance trigger immediate preview refresh faster than steady interval.
    const slowEmitted = []
    let slowScreenshots = 0
    const slowListeners = new Set()
    const slowService = new DevicesService(
      {
        session: (rowId) => (rowId === 1 ? 'sess-a' : undefined),
        listed: (id) => id === 'sess-a',
        sessionDirectory: new Map([
          ['sess-a', { title: 'Main', status: 'ready', archivedAt: null }],
        ]),
        emit: (rowId, payload) => slowEmitted.push({ rowId, payload }),
      },
      {
        onEvent: (fn) => {
          slowListeners.add(fn)
          return () => slowListeners.delete(fn)
        },
        request: async (method) => {
          switch (method) {
            case 'devices.environment':
              return { android: true, ios: false, iosStream: false, problems: [] }
            case 'devices.list':
              return [
                {
                  id: 'android:emu-fast',
                  name: 'Pixel Fast',
                  platform: 'android',
                  kind: 'emulator',
                  state: 'booted',
                  osVersion: '15',
                  sessionId: 'sess-a',
                  bootedByHost: true,
                  input: true,
                  problems: [],
                },
              ]
            case 'devices.watch':
              return { screen: { width: 1080, height: 2400, orientation: 'portrait' } }
            case 'devices.unwatch':
            case 'devices.setAppearance':
            case 'devices.input':
              return undefined
            case 'devices.screenshot':
              slowScreenshots += 1
              return { png: makePng(4, 4) }
            default:
              return undefined
          }
        },
      },
      { downloadsDir: () => tempDownloads, frameIntervalMs: 5_000 },
    )
    const slowList = await slowService.handle(1, 1, { action: 'list' })
    const slowHandle = slowList.devices[0].id
    await slowService.handle(1, 2, {
      action: 'watch',
      deviceId: slowHandle,
      revision: slowList.revision,
    })
    // Wait for initial frame and ack it so backpressure is clear.
    for (let i = 0; i < 40 && slowScreenshots < 1; i += 1) {
      await delay(15)
    }
    assert.equal(slowScreenshots, 1)
    const firstFrame = slowEmitted.find((e) => e.payload?.event === 'frame')
    assert.ok(firstFrame)
    await slowService.handle(1, 3, {
      action: 'ack',
      deviceId: slowHandle,
      seq: firstFrame.payload.seq,
    })

    // Screen orientation push should immediately pull a fresh preview frame well before 5000ms.
    for (const fn of slowListeners) {
      fn({
        type: 'device.screen',
        deviceId: 'android:emu-fast',
        screen: { width: 2400, height: 1080, orientation: 'landscape' },
      })
    }
    for (let i = 0; i < 40 && slowScreenshots < 2; i += 1) {
      await delay(15)
    }
    assert.equal(slowScreenshots, 2, 'device.screen should trigger immediate preview refresh')
    const secondFrame = slowEmitted.filter((e) => e.payload?.event === 'frame')[1]
    await slowService.handle(1, 4, {
      action: 'ack',
      deviceId: slowHandle,
      seq: secondFrame.payload.seq,
    })

    // User input should trigger a fast follow-up refresh well before 5000ms.
    await slowService.handle(1, 5, {
      action: 'input',
      deviceId: slowHandle,
      revision: slowList.revision,
      input: { type: 'button', button: 'rotate' },
    })
    for (let i = 0; i < 40 && slowScreenshots < 3; i += 1) {
      await delay(15)
    }
    assert.equal(slowScreenshots, 3, 'user input should trigger fast follow-up preview refresh')
    await slowService.close()

    await service.close()
    await assert.rejects(() => service.handle(1, 74, { action: 'list' }), {
      name: 'PreviewError',
      code: 'request_failed',
    })
  } finally {
    await rm(tempDownloads, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const [{ module: devicesMod }, { module: protocolMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-devices.ts'), {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    }),
  ])
  await verifyLiveDevices({
    DevicesService: devicesMod.DevicesService,
    PreviewError: protocolMod.PreviewError,
    muxIsoBmffMp4: devicesMod.muxIsoBmffMp4,
  })
  console.log('Live devices checks passed.')
}
