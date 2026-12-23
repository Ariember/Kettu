// Run alone with `node native/desktop/preview/live-device-host.test.mjs`.
// Verifies LiveDeviceHost lazy start, isolated profile/resourcesPath wiring, exact-once
// AgentHost call settlement, broadcast non-swallowing, error sanitization, timeouts,
// recovery after crash, and clean shutdown using injected doubles only.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate, setTimeout as delay } from 'node:timers/promises'

function createFakeChannel() {
  const listeners1 = new Map()
  const listeners2 = new Map()
  let closed = false

  const emit = (map, event, payload) => {
    for (const fn of [...(map.get(event) ?? [])]) fn(payload)
  }

  const closeBoth = () => {
    if (closed) return
    closed = true
    emit(listeners1, 'close')
    emit(listeners2, 'close')
  }

  const port1 = {
    postMessage(message) {
      if (closed) throw new Error('port closed')
      queueMicrotask(() => {
        if (!closed) emit(listeners2, 'message', structuredClone(message))
      })
    },
    on(event, listener) {
      const list = listeners1.get(event) ?? []
      list.push(listener)
      listeners1.set(event, list)
    },
    close: closeBoth,
  }

  const port2 = {
    postMessage(message) {
      if (closed) throw new Error('port closed')
      queueMicrotask(() => {
        if (!closed) emit(listeners1, 'message', structuredClone(message))
      })
    },
    on(event, listener) {
      const list = listeners2.get(event) ?? []
      list.push(listener)
      listeners2.set(event, list)
    },
    close: closeBoth,
  }

  return { port1, port2 }
}

function createFakeWorker(behavior = {}) {
  const listeners = new Map()
  const received = []
  let attachedPort = null
  let terminated = false
  let exited = false
  let stdoutResumed = false
  let stderrResumed = false

  const emit = (event, payload) => {
    for (const fn of [...(listeners.get(event) ?? [])]) fn(payload)
  }

  const exit = (code = 0) => {
    if (exited) return
    exited = true
    emit('exit', code)
  }

  const worker = {
    stdout: {
      resume() {
        stdoutResumed = true
      },
    },
    stderr: {
      resume() {
        stderrResumed = true
      },
    },
    postMessage(message, transferList) {
      received.push({ message, transferList })
      if (message?.type === 'device-host:init') {
        if (behavior.onInit) {
          behavior.onInit(message, { emit, exit })
        } else if (behavior.autoReady !== false) {
          queueMicrotask(() => emit('message', { type: 'device-host:ready' }))
        }
        return
      }
      if (message?.type === 'device-host:connect') {
        attachedPort = message.port
        attachedPort.on('message', (req) => {
          behavior.onRpc?.(req, attachedPort, { emit, exit })
        })
        return
      }
      if (message?.type === 'device-host:call') {
        behavior.onCall?.(message, { emit, exit })
        return
      }
      if (message?.type === 'device-host:shutdown') {
        if (behavior.onShutdown) {
          behavior.onShutdown({ emit, exit })
        } else {
          queueMicrotask(() => {
            emit('message', { type: 'device-host:stopped' })
            exit(0)
          })
        }
      }
    },
    on(event, listener) {
      const list = listeners.get(event) ?? []
      list.push(listener)
      listeners.set(event, list)
    },
    async terminate() {
      terminated = true
      exit(1)
      return 1
    },
  }

  return {
    worker,
    received,
    emit,
    exit,
    get attachedPort() {
      return attachedPort
    },
    get terminated() {
      return terminated
    },
    get stdoutResumed() {
      return stdoutResumed
    },
    get stderrResumed() {
      return stderrResumed
    },
  }
}

function makeAgentHost() {
  const results = []
  const handedBacks = []
  return {
    results,
    handedBacks,
    host: {
      deviceResult(callId, answer) {
        results.push([callId, answer])
      },
      deviceHandedBack(sessionId, durationMs) {
        handedBacks.push([sessionId, durationMs])
      },
    },
  }
}

function isPreviewError(error, code) {
  return error instanceof Error && error.name === 'PreviewError' && error.code === code
}

function isPortRequestError(error, code) {
  return error instanceof Error && error.name === 'PortRequestError' && error.code === code
}

export async function verifyLiveDeviceHost(mod) {
  const { LiveDeviceHost } = mod

  // 1. Strict lazy start, restricted methods, and non-swallowing broadcast behavior.
  {
    let spawned = 0
    const deviceHost = new LiveDeviceHost('/isolated/gpui-profile', () => 'en', {
      createWorker() {
        spawned += 1
        return createFakeWorker().worker
      },
      createChannel: createFakeChannel,
    })
    const { results, host } = makeAgentHost()

    // Broadcast & lifecycle notifications when idle must not start the worker;
    // host:sessions-ended must return false so other modules also receive it.
    assert.equal(
      deviceHost.handle(host, { type: 'host:sessions-ended', sessionIds: ['s1'] }),
      false,
    )
    assert.equal(deviceHost.handle(host, { type: 'host:device-turn-ended', sessionId: 's1' }), true)
    assert.equal(deviceHost.handle(host, { type: 'host:ready' }), false)
    assert.equal(spawned, 0)

    // Unknown methods and malformed params refuse without spawning.
    await assert.rejects(
      () => deviceHost.request('devices.bogus', {}),
      (error) => isPreviewError(error, 'invalid_request'),
    )
    await assert.rejects(
      () => deviceHost.request('devices.list', ['bad']),
      (error) => isPreviewError(error, 'invalid_request'),
    )
    assert.equal(spawned, 0)

    // Invalid host:device-call settles exact-once with invalid_params without spawning.
    assert.equal(
      deviceHost.handle(host, {
        type: 'host:device-call',
        callId: 42,
        call: { kind: 'bogus', sessionId: 's1' },
      }),
      true,
    )
    assert.equal(spawned, 0)
    assert.equal(results.length, 1)
    assert.equal(results[0][0], 42)
    assert.equal(results[0][1].error.code, 'invalid_params')

    // Closing an idle instance never spawns a worker, and subsequent calls fail cleanly.
    await deviceHost.close()
    await deviceHost.close()
    assert.equal(spawned, 0)

    await assert.rejects(
      () => deviceHost.request('devices.list', {}),
      (error) => isPreviewError(error, 'session_closed'),
    )
    assert.equal(
      deviceHost.handle(host, {
        type: 'host:device-call',
        callId: 43,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    assert.equal(results.length, 2)
    assert.equal(results[1][0], 43)
    assert.equal(results[1][1].error.code, 'unavailable')
  }

  // 2. Active worker: init payload isolation, RPC + ArrayBuffer screenshot, locale sync,
  //    active broadcast forwarding without swallowing, handedBack callback, and PortError sanitization.
  {
    let currentLocale = 'en'
    let activeFake = null
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4])

    const deviceHost = new LiveDeviceHost('/isolated/gpui-profile', () => currentLocale, {
      workerPath: '/bundle/device-worker.cjs',
      resourcesPath: '/bundle',
      platform: 'win32',
      appVersion: '1.2.3',
      createChannel: createFakeChannel,
      createWorker() {
        activeFake = createFakeWorker({
          onRpc(req, port) {
            if (req.method === 'devices.environment') {
              port.postMessage({
                type: 'response',
                id: req.id,
                result: {
                  platform: 'win32',
                  ios: false,
                  iosStream: false,
                  android: true,
                  problems: [],
                },
              })
              return
            }
            if (req.method === 'devices.screenshot') {
              port.postMessage({
                type: 'response',
                id: req.id,
                result: { png: pngBytes.buffer.slice(0) },
              })
              return
            }
            if (
              req.method === 'devices.watchList' ||
              req.method === 'devices.unwatchList' ||
              req.method === 'devices.unwatch' ||
              req.method === 'devices.ack' ||
              req.method === 'devices.shutdown' ||
              req.method === 'devices.close' ||
              req.method === 'devices.setAppearance'
            ) {
              port.postMessage({ type: 'response', id: req.id, result: null })
              return
            }
            if (req.method === 'devices.watch') {
              port.postMessage({
                type: 'response',
                id: req.id,
                result: {
                  screen: {
                    width: 1080,
                    height: 2400,
                    orientation: 'portrait',
                    codec: 'avc1.42e01e',
                  },
                },
              })
              return
            }
            if (req.method === 'devices.move') {
              port.postMessage({
                type: 'response',
                id: req.id,
                result: { id: req.params.deviceId, sessionId: req.params.sessionId },
              })
              return
            }
            if (req.method === 'devices.appearance') {
              port.postMessage({
                type: 'response',
                id: req.id,
                result: { appearance: 'dark' },
              })
              return
            }
            if (req.method === 'devices.open') {
              // Simulate a cross-session busy error carrying another sessionId in data.
              port.postMessage({
                type: 'error',
                id: req.id,
                error: {
                  code: 'busy',
                  message: 'Device busy by another session',
                  log: 'internal log should be dropped',
                  data: { sessionId: 'secret-other-session', limit: 4 },
                },
              })
              return
            }
            if (req.method === 'devices.list') {
              port.postMessage({
                type: 'error',
                id: req.id,
                error: {
                  code: 'internal',
                  message: 'Error: raw stack C:\\Users\\secret\\token=sk-123456',
                },
              })
            }
          },
          onCall(msg, { emit }) {
            queueMicrotask(() => {
              emit('message', {
                type: 'device-host:answer',
                callId: msg.callId,
                answer: { result: { text: 'No devices found.' } },
              })
            })
          },
        })
        return activeFake.worker
      },
    })

    const { results, handedBacks, host } = makeAgentHost()
    const observedEvents = []
    const unsubEvents = deviceHost.onEvent((event) => {
      observedEvents.push(event)
    })
    // Observe host early via an unrelated message (like live-service.ts forwarding host:ready)
    // and buffer an idle sessions-ended notification without spawning.
    assert.equal(deviceHost.handle(host, { type: 'host:ready' }), false)
    assert.equal(
      deviceHost.handle(host, { type: 'host:sessions-ended', sessionIds: ['s-old'] }),
      false,
    )

    const env = await deviceHost.request('devices.environment', {})
    assert.equal(env.android, true)
    assert.equal(activeFake.stdoutResumed, true)
    assert.equal(activeFake.stderrResumed, true)

    // Verify init message carries isolated profile, resourcesPath, allowDevices=false,
    // windowsVisible=true, and buffered endedSessionIds.
    const initEntry = activeFake.received.find((r) => r.message.type === 'device-host:init')
    assert.equal(initEntry.message.dataDir, '/isolated/gpui-profile')
    assert.equal(initEntry.message.resourcesPath, '/bundle')
    assert.equal(initEntry.message.allowDevices, false)
    assert.equal(initEntry.message.windowsVisible, true)
    assert.deepEqual(initEntry.message.endedSessionIds, ['s-old'])

    // Verify upstream lifecycle, polling, streaming, and appearance methods are allowed.
    await deviceHost.request('devices.watchList', {})
    const watchRes = await deviceHost.request('devices.watch', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
    })
    assert.equal(watchRes.screen.codec, 'avc1.42e01e')
    await deviceHost.request('devices.ack', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
      seq: 1,
    })
    await deviceHost.request('devices.unwatch', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
    })
    const moved = await deviceHost.request('devices.move', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
    })
    assert.equal(moved.sessionId, 's1')
    const appRes = await deviceHost.request('devices.appearance', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
    })
    assert.equal(appRes.appearance, 'dark')
    await deviceHost.request('devices.setAppearance', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
      appearance: 'light',
    })
    await deviceHost.request('devices.shutdown', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
    })
    await deviceHost.request('devices.close', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
      shutdown: true,
    })
    await deviceHost.request('devices.unwatchList', {})

    // Device events emitted by the worker port are forwarded to onEvent listeners.
    activeFake.attachedPort.postMessage({
      type: 'event',
      event: { type: 'devices.changed', devices: [] },
    })
    activeFake.attachedPort.postMessage({
      type: 'event',
      event: { type: 'device.stream', deviceId: 'android:emu-5554', state: 'live' },
    })
    activeFake.attachedPort.postMessage({
      type: 'event',
      event: { type: 'bogus.event' },
    })
    await setImmediate()
    assert.deepEqual(observedEvents, [
      { type: 'devices.changed', devices: [] },
      { type: 'device.stream', deviceId: 'android:emu-5554', state: 'live' },
    ])
    unsubEvents()

    // setWindowsVisible forwards device-host:windows-visible to active worker.
    deviceHost.setWindowsVisible(false)
    assert.ok(
      activeFake.received.some(
        (r) => r.message.type === 'device-host:windows-visible' && r.message.visible === false,
      ),
    )

    // Verify MessagePort transfer on connect.
    const connectEntry = activeFake.received.find((r) => r.message.type === 'device-host:connect')
    assert.ok(connectEntry)
    assert.equal(connectEntry.transferList.length, 1)
    assert.equal(connectEntry.transferList[0], connectEntry.message.port)

    // Screenshot preserves ArrayBuffer bytes.
    const shot = await deviceHost.request('devices.screenshot', {
      deviceId: 'android:emu-5554',
      sessionId: 's1',
    })
    assert.ok(shot.png instanceof ArrayBuffer)
    assert.deepEqual(new Uint8Array(shot.png), pngBytes)

    // Locale change pushes device-host:locale on next request.
    currentLocale = 'zh-CN'
    await assert.rejects(
      () => deviceHost.request('devices.open', { deviceId: 'android:emu-5554', sessionId: 's1' }),
      (error) => {
        assert.ok(isPortRequestError(error, 'busy'))
        // Cross-session sessionId must be stripped while safe limit is kept.
        assert.deepEqual(error.data, { limit: 4 })
        return true
      },
    )
    assert.ok(
      activeFake.received.some(
        (r) => r.message.type === 'device-host:locale' && r.message.locale === 'zh-CN',
      ),
    )

    // Internal error message is masked with localized static text (no raw path/token leak).
    await assert.rejects(
      () => deviceHost.request('devices.list', {}),
      (error) => {
        assert.ok(isPortRequestError(error, 'internal'))
        assert.equal(error.message, '设备调用失败。')
        assert.equal(error.message.includes('sk-123456'), false)
        return true
      },
    )

    // Shared host:sessions-ended forwards to active worker AND returns false (never swallows).
    assert.equal(
      deviceHost.handle(host, { type: 'host:sessions-ended', sessionIds: ['s1', 's2'] }),
      false,
    )
    assert.equal(deviceHost.handle(host, { type: 'host:device-turn-ended', sessionId: 's1' }), true)
    assert.ok(
      activeFake.received.some(
        (r) =>
          r.message.type === 'device-host:sessions-ended' &&
          r.message.sessionIds.length === 2 &&
          r.message.sessionIds[0] === 's1',
      ),
    )
    assert.ok(
      activeFake.received.some(
        (r) => r.message.type === 'device-host:turn-ended' && r.message.sessionId === 's1',
      ),
    )

    // device-host:handed-back triggers AgentHost.deviceHandedBack.
    activeFake.emit('message', {
      type: 'device-host:handed-back',
      sessionId: 's1',
      durationMs: 1250,
    })
    // Invalid handed-back payloads are ignored.
    activeFake.emit('message', {
      type: 'device-host:handed-back',
      sessionId: '',
      durationMs: -5,
    })
    assert.deepEqual(handedBacks, [['s1', 1250]])

    // AgentHost host:device-call settles exact-once.
    assert.equal(
      deviceHost.handle(host, {
        type: 'host:device-call',
        callId: 101,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    await setImmediate()
    await setImmediate()
    assert.equal(results.length, 1)
    assert.deepEqual(results[0], [101, { result: { text: 'No devices found.' } }])

    await deviceHost.close()
    assert.ok(activeFake.received.some((r) => r.message.type === 'device-host:shutdown'))
  }

  // 3. Missing worker bundle fails safely without spawning.
  {
    let spawned = 0
    const deviceHost = new LiveDeviceHost('/isolated/profile', () => 'en', {
      checkWorkerExists: async () => {
        throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' })
      },
      createWorker() {
        spawned += 1
        return createFakeWorker().worker
      },
      createChannel: createFakeChannel,
    })
    const { results, host } = makeAgentHost()

    await assert.rejects(
      () => deviceHost.request('devices.environment', {}),
      (error) => isPreviewError(error, 'agent_unavailable'),
    )
    assert.equal(spawned, 0)

    assert.equal(
      deviceHost.handle(host, {
        type: 'host:device-call',
        callId: 55,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    await delay(10)
    assert.equal(results.length, 1)
    assert.equal(results[0][0], 55)
    assert.equal(results[0][1].error.code, 'unavailable')
    await deviceHost.close()
  }

  // 4. Startup timeout, request timeout, agent call timeout, crash + recovery, and forced terminate on hang.
  {
    // 4a. Startup timeout.
    let hangingWorker = null
    const slowHost = new LiveDeviceHost('/isolated/profile', () => 'en', {
      startTimeoutMs: 30,
      createChannel: createFakeChannel,
      createWorker() {
        hangingWorker = createFakeWorker({ autoReady: false })
        return hangingWorker.worker
      },
    })
    await assert.rejects(
      () => slowHost.request('devices.environment', {}),
      (error) => isPreviewError(error, 'startup_timeout'),
    )
    assert.equal(hangingWorker.terminated, true)
    await slowHost.close()

    // 4b. Request timeout + agent call timeout + worker crash + clean lazy restart.
    let workersCreated = 0
    let latestFake = null
    const flakyHost = new LiveDeviceHost('/isolated/profile', () => 'en', {
      requestTimeoutMs: 35,
      callTimeoutMs: 35,
      shutdownTimeoutMs: 30,
      createChannel: createFakeChannel,
      createWorker() {
        workersCreated += 1
        const gen = workersCreated
        latestFake = createFakeWorker({
          onRpc(req, port) {
            if (gen === 1 && req.method === 'devices.list') {
              // Never respond -> triggers request timeout.
              return
            }
            if (gen === 2 && req.method === 'devices.environment') {
              port.postMessage({
                type: 'response',
                id: req.id,
                result: {
                  platform: 'win32',
                  ios: false,
                  iosStream: false,
                  android: false,
                  problems: ['android-sdk-missing'],
                },
              })
            }
          },
          onCall() {
            // Never respond -> triggers call timeout, then late duplicate answer must be ignored.
          },
          onShutdown() {
            // Hang shutdown on gen 2 to verify forced terminate fallback.
          },
        })
        return latestFake.worker
      },
    })

    const { results, host } = makeAgentHost()
    await assert.rejects(
      () => flakyHost.request('devices.list', {}),
      (error) => isPortRequestError(error, 'timeout'),
    )

    assert.equal(
      flakyHost.handle(host, {
        type: 'host:device-call',
        callId: 88,
        call: { kind: 'list', sessionId: 's1' },
      }),
      true,
    )
    await delay(60)
    assert.equal(results.length, 1)
    assert.equal(results[0][0], 88)
    assert.equal(results[0][1].error.code, 'failed')

    // Crash worker 1 while a new request is in flight -> fails with agent_unavailable.
    const crashReq = flakyHost.request('devices.list', {})
    await setImmediate()
    latestFake.exit(1)
    await assert.rejects(
      () => crashReq,
      (error) => isPreviewError(error, 'agent_unavailable'),
    )
    assert.equal(results.length, 1, 'Timed-out call must never settle twice on worker exit')

    // Explicit user retry after crash lazily starts worker 2, emits devices.restarted, and succeeds.
    const restartEvents = []
    flakyHost.onEvent((event) => restartEvents.push(event))
    const recovered = await flakyHost.request('devices.environment', {})
    assert.equal(workersCreated, 2)
    assert.deepEqual(recovered.problems, ['android-sdk-missing'])
    assert.deepEqual(restartEvents, [{ type: 'devices.restarted' }])

    // Shutdown timeout terminates hanging worker 2 cleanly.
    await flakyHost.close()
    assert.equal(latestFake.terminated, true)
  }

  // 5. Malformed worker answer and close() mid-flight settle exact-once.
  {
    let activeFake = null
    const deviceHost = new LiveDeviceHost('/isolated/profile', () => 'en', {
      createChannel: createFakeChannel,
      createWorker() {
        activeFake = createFakeWorker({
          onCall(msg, { emit }) {
            if (msg.call.kind === 'list') {
              queueMicrotask(() => {
                // Malformed answer containing both result and error.
                emit('message', {
                  type: 'device-host:answer',
                  callId: msg.callId,
                  answer: { result: { text: 'ok' }, error: { code: 'failed', message: 'bad' } },
                })
              })
            }
            // 'open' stays pending until close().
          },
        })
        return activeFake.worker
      },
    })
    const { results, host } = makeAgentHost()

    deviceHost.handle(host, {
      type: 'host:device-call',
      callId: 201,
      call: { kind: 'list', sessionId: 's1' },
    })
    deviceHost.handle(host, {
      type: 'host:device-call',
      callId: 202,
      call: { kind: 'open', sessionId: 's1', agentName: 'Claude', deviceId: 'android:1' },
    })
    await delay(20)
    assert.equal(results.length, 1)
    assert.equal(results[0][0], 201)
    assert.equal(results[0][1].error.code, 'failed')

    await deviceHost.close()
    assert.equal(results.length, 2)
    assert.equal(results[1][0], 202)
    assert.equal(results[1][1].error.code, 'unavailable')
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: hostMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-device-host.ts'),
    opts,
  )
  await verifyLiveDeviceHost(hostMod)
  console.log('Live device host checks passed.')
}
