// Run alone with `node native/desktop/preview/live-devices.test.mjs`.
// Uses only an in-memory mock device host; never spawns workers, scans real devices,
// opens sockets, or touches external SDKs.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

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

export async function verifyLiveDevices({ DevicesService, PreviewError }) {
  // Mutable in-memory row -> session bindings and session summaries.
  const bindings = new Map([
    [1, 'sess-a'],
    [2, 'sess-b'],
  ])
  const summaries = new Map([
    ['sess-a', { id: 'sess-a', archivedAt: null }],
    ['sess-b', { id: 'sess-b', archivedAt: null }],
    ['sess-archived', { id: 'sess-archived', archivedAt: 1_700_000_000_000 }],
  ])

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
      bootedByHost: false,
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
  let screenshotResult = { png: toArrayBuffer(makePng(390, 844)) }
  let hook = null

  const host = {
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
          } else {
            found.sessionId = params.sessionId
          }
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
  const service = new DevicesService(context, host)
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
  await assert.rejects(() => service.handle(1, 1, { action: 'shutdown' }), {
    name: 'PreviewError',
    code: 'unsupported_op',
  })
  assert.equal(calls.length, 0)

  // 3. Explicit list: returns opaque handles, filters problems, hides serials & other-session control.
  const listedA = await service.handle(1, 1, { action: 'list' })
  assert.equal(listedA.action, 'list')
  assert.equal(listedA.session, 'sess-a')
  assert.equal(listedA.revision, 1)
  assert.equal('frame' in listedA, false)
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

  const avdItem = listedA.devices.find((d) => d.name === 'Pixel 8 API 35')
  const physItem = listedA.devices.find((d) => d.kind === 'physical')
  const otherItem = listedA.devices.find((d) => d.name === 'iPhone 16 Pro')
  assert.ok(avdItem && /^dev_[0-9a-f]{12}$/.test(avdItem.id))
  assert.ok(physItem && physItem.name === 'Android device')
  assert.deepEqual(physItem.problems, ['usb-debugging-unauthorized'])
  assert.ok(otherItem)
  assert.equal(otherItem.holder, 'other')
  assert.equal(otherItem.control, 'idle')
  assert.equal(otherItem.input, false)

  // Raw device ids are rejected as not_found.
  await assert.rejects(
    () =>
      service.handle(1, 2, {
        action: 'open',
        deviceId: 'avd:Pixel_8_API_35',
        revision: listedA.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 4. Cross-row isolation: row 2 gets distinct handles and cannot use row 1's handle or revision.
  const listedB = await service.handle(2, 1, { action: 'list' })
  assert.equal(listedB.session, 'sess-b')
  assert.ok(listedB.revision > listedA.revision)
  const avdItemB = listedB.devices.find((d) => d.name === 'Pixel 8 API 35')
  assert.ok(avdItemB)
  assert.notEqual(avdItemB.id, avdItem.id)
  await assert.rejects(
    () =>
      service.handle(2, 2, {
        action: 'open',
        deviceId: avdItem.id,
        revision: listedB.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      service.handle(2, 3, {
        action: 'open',
        deviceId: avdItemB.id,
        revision: listedA.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 5. Confirmation, lease-steal prevention, and AVD -> serial open transition without frame.
  const callsBeforeGuard = calls.length
  await assert.rejects(
    () =>
      service.handle(1, 3, {
        action: 'open',
        deviceId: avdItem.id,
        revision: listedA.revision,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(1, 4, {
        action: 'open',
        deviceId: avdItem.id,
        revision: listedA.revision,
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(1, 5, {
        action: 'open',
        deviceId: otherItem.id,
        revision: listedA.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  assert.equal(calls.length, callsBeforeGuard, 'guards must block before touching host')

  const opened = await service.handle(1, 6, {
    action: 'open',
    deviceId: avdItem.id,
    revision: listedA.revision,
    confirmed: true,
  })
  assert.equal(opened.action, 'open')
  assert.equal('frame' in opened, false, 'only capture may carry frame')
  assert.equal(JSON.stringify(opened).includes('emulator-5554'), false)
  const booted = opened.devices.find((d) => d.id === avdItem.id)
  assert.ok(booted, 'handle should smoothly track AVD -> serial boot transition')
  assert.equal(booted.holder, 'here')
  assert.equal(booted.state, 'booted')
  assert.equal(
    calls.some((c) => c.method === 'devices.move' || c.method === 'devices.watch'),
    false,
  )

  // 6. Capture returns single-shot bare base64 PNG and validates size/dimensions/pixels/APNG.
  const captured = await service.handle(1, 7, {
    action: 'capture',
    deviceId: booted.id,
    revision: opened.revision,
  })
  assert.equal(captured.action, 'capture')
  assert.ok(captured.frame)
  assert.equal(captured.frame.deviceId, booted.id)
  assert.equal(captured.frame.width, 390)
  assert.equal(captured.frame.height, 844)
  assert.equal(captured.frame.png.startsWith('data:'), false)
  assert.equal(
    Buffer.from(captured.frame.png, 'base64').subarray(0, 8).toString('hex'),
    '89504e470d0a1a0a',
  )
  assert.equal(captured.devices.find((d) => d.id === booted.id)?.input, true)

  // Reject non-PNG, APNG, >3 MiB, >8192 edge, and >12M pixels (4000x3001 = 12,004,000).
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
        service.handle(1, 8 + idx, {
          action: 'capture',
          deviceId: booted.id,
          revision: captured.revision,
        }),
      { name: 'PreviewError', code: 'request_failed' },
    )
  }
  screenshotResult = { png: toArrayBuffer(makePng(390, 844)) }

  // Capture drops frame if lease is lost during screenshot.
  hook = async (method) => {
    if (method === 'devices.screenshot') {
      const target = devices.find((d) => d.id === 'android:emulator-5554')
      target.sessionId = 'sess-other'
      return screenshotResult
    }
    return undefined
  }
  await assert.rejects(
    () =>
      service.handle(1, 20, {
        action: 'capture',
        deviceId: booted.id,
        revision: captured.revision,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  hook = null
  // Restore lease and refresh to continue input/control tests.
  devices.find((d) => d.id === 'android:emulator-5554').sessionId = 'sess-a'
  devices.find((d) => d.id === 'android:emulator-5554').input = true
  const refreshed = await service.handle(1, 21, { action: 'list' })
  const activeHandle = refreshed.devices.find((d) => d.holder === 'here').id

  // 7. Input validation + paired tap (touch begin + end) + button + text (no frame returned).
  const badInputs = [
    [{ type: 'tap', x: -0.1, y: 0.5 }, 'invalid_request'],
    [{ type: 'tap', x: 0.5, y: 1.1 }, 'invalid_request'],
    [{ type: 'tap', x: Number.NaN, y: 0.5 }, 'invalid_request'],
    [{ type: 'tap', x: 0.5, y: 0.5, finger: 0 }, 'unexpected_field'],
    [{ type: 'button', button: 'lock' }, 'invalid_request'],
    [{ type: 'button', button: 'power' }, 'invalid_request'],
    [{ type: 'text', text: '' }, 'empty_text'],
    [{ type: 'text', text: 'a'.repeat(513) }, 'text_too_long'],
    [{ type: 'text', text: 'hello\nworld' }, 'invalid_request'],
    [{ type: 'text', text: 'bad\u0000text' }, 'invalid_request'],
    [{ type: 'key', phase: 'down', code: 'Enter' }, 'invalid_request'],
  ]
  for (const [idx, [badInput, expectedCode]] of badInputs.entries()) {
    await assert.rejects(
      () =>
        service.handle(1, 30 + idx, {
          action: 'input',
          deviceId: activeHandle,
          revision: refreshed.revision,
          input: badInput,
        }),
      { name: 'PreviewError', code: expectedCode },
    )
  }

  const beforeTap = calls.length
  const afterTap = await service.handle(1, 50, {
    action: 'input',
    deviceId: activeHandle,
    revision: refreshed.revision,
    input: { type: 'tap', x: 0.25, y: 0.75 },
  })
  assert.equal('frame' in afterTap, false)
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

  const afterButton = await service.handle(1, 51, {
    action: 'input',
    deviceId: activeHandle,
    revision: afterTap.revision,
    input: { type: 'button', button: 'home' },
  })
  const afterText = await service.handle(1, 52, {
    action: 'input',
    deviceId: activeHandle,
    revision: afterButton.revision,
    input: { type: 'text', text: '你好 Kettu!' },
  })
  assert.equal(
    calls.filter((c) => c.method === 'devices.input').at(-1).params.input.text,
    '你好 Kettu!',
  )

  // 8. Mid-tap row switch / detach stops immediately and NEVER sends touch end.
  const beforeAbortTap = calls.length
  hook = async (method, params) => {
    if (method === 'devices.input' && params.input.phase === 'begin') {
      bindings.set(1, 'sess-b')
      return undefined
    }
    return undefined
  }
  await assert.rejects(
    () =>
      service.handle(1, 53, {
        action: 'input',
        deviceId: activeHandle,
        revision: afterText.revision,
        input: { type: 'tap', x: 0.5, y: 0.5 },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  hook = null
  const abortTapInputs = calls.slice(beforeAbortTap).filter((c) => c.method === 'devices.input')
  assert.equal(abortTapInputs.length, 1, 'must not send touch end after row switched')
  assert.equal(abortTapInputs[0].params.input.phase, 'begin')
  bindings.set(1, 'sess-a')

  // 9. Agent control blocks input; takeOver enables input; handBack returns to agent.
  const emu = devices.find((d) => d.id === 'android:emulator-5554')
  emu.operator = {
    sessionId: 'sess-a',
    agentName: 'Codex',
    user: false,
    control: { kind: 'agent', acting: true },
  }
  const agentList = await service.handle(1, 60, { action: 'list' })
  const agentHandle = agentList.devices.find((d) => d.holder === 'here').id
  assert.equal(agentList.devices.find((d) => d.id === agentHandle).control, 'agent')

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
  await assert.rejects(
    () =>
      service.handle(1, 62, {
        action: 'handBack',
        deviceId: agentHandle,
        revision: agentList.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  const takenOver = await service.handle(1, 63, {
    action: 'takeOver',
    deviceId: agentHandle,
    revision: agentList.revision,
    confirmed: true,
  })
  assert.equal(takenOver.devices.find((d) => d.id === agentHandle).control, 'you')

  // Live pre-flight check catches lost control right before input and invalidates stale revision.
  emu.operator = {
    sessionId: 'sess-a',
    agentName: 'Codex',
    user: false,
    control: { kind: 'agent', acting: true },
  }
  const beforeRevokedInput = calls.length
  await assert.rejects(
    () =>
      service.handle(1, 64, {
        action: 'input',
        deviceId: agentHandle,
        revision: takenOver.revision,
        input: { type: 'button', button: 'back' },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(
    calls.slice(beforeRevokedInput).some((c) => c.method === 'devices.input'),
    false,
    'must not dispatch input once live control belongs to agent',
  )
  // Stale revision is now invalidated until explicit refresh.
  await assert.rejects(
    () =>
      service.handle(1, 65, {
        action: 'capture',
        deviceId: agentHandle,
        revision: takenOver.revision,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Refresh, takeOver, then handBack cleanly.
  const reList = await service.handle(1, 66, { action: 'list' })
  const reHandle = reList.devices.find((d) => d.holder === 'here').id
  const reTake = await service.handle(1, 67, {
    action: 'takeOver',
    deviceId: reHandle,
    revision: reList.revision,
    confirmed: true,
  })
  const handedBack = await service.handle(1, 68, {
    action: 'handBack',
    deviceId: reHandle,
    revision: reTake.revision,
    confirmed: true,
  })
  assert.equal(handedBack.devices.find((d) => d.id === reHandle).control, 'agent')

  // 10. Close always passes shutdown: false (never devices.shutdown).
  const beforeClose = calls.length
  const closedDev = await service.handle(1, 69, {
    action: 'close',
    deviceId: reHandle,
    revision: handedBack.revision,
    confirmed: true,
  })
  const closeCall = calls.slice(beforeClose).find((c) => c.method === 'devices.close')
  assert.deepEqual(closeCall, {
    method: 'devices.close',
    params: { deviceId: 'android:emulator-5554', sessionId: 'sess-a', shutdown: false },
  })
  assert.equal(
    calls.some((c) => c.method === 'devices.shutdown'),
    false,
  )
  assert.equal(closedDev.devices.find((d) => d.id === reHandle).holder, 'free')

  // 11. Concurrency guard rejects duplicate in-flight actions; host errors map safely without leaking text.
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
  // Retry after failure succeeds.
  const retried = await service.handle(1, 72, { action: 'list' })
  assert.equal(retried.action, 'list')

  // 12. receive(session.removed) invalidates row revision; close() rejects subsequent requests.
  service.receive({ type: 'session.removed', sessionId: 'sess-a' })
  await assert.rejects(
    () =>
      service.handle(1, 73, {
        action: 'open',
        deviceId: retried.devices[0].id,
        revision: retried.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  await service.close()
  await assert.rejects(() => service.handle(1, 74, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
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
  })
  console.log('Live devices checks passed.')
}
