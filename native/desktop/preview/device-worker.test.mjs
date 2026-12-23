// Run alone with `node native/desktop/preview/device-worker.test.mjs`.
// Verifies the isolated worker_threads device host entry with injected doubles only:
// no real worker threads, no SDKs, no device scanning, no network ports, and no process.exit.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

function makeFakeParentPort() {
  const sent = []
  const listeners = new Map()
  return {
    sent,
    port: {
      postMessage(message) {
        sent.push(message)
      },
      on(event, listener) {
        const list = listeners.get(event) ?? []
        list.push(listener)
        listeners.set(event, list)
      },
    },
    emit(event, payload) {
      for (const listener of listeners.get(event) ?? []) listener(payload)
    },
  }
}

function makeFakeMessagePort() {
  const sent = []
  const listeners = new Map()
  let closed = false
  return {
    sent,
    get closed() {
      return closed
    },
    port: {
      postMessage(message) {
        if (closed) throw new Error('port closed')
        sent.push(message)
      },
      on(event, listener) {
        const list = listeners.get(event) ?? []
        list.push(listener)
        listeners.set(event, list)
      },
      close() {
        if (closed) return
        closed = true
        for (const listener of listeners.get('close') ?? []) listener()
      },
    },
    emit(event, payload) {
      for (const listener of listeners.get(event) ?? []) listener(payload)
    },
  }
}

export async function verifyDeviceWorker(mod) {
  const { attachDeviceWorker, wrapMessagePort } = mod

  // 1. wrapMessagePort buffers early messages, forwards responses, and propagates close once.
  {
    const fake = makeFakeMessagePort()
    const channel = wrapMessagePort(fake.port)
    fake.emit('message', { type: 'request', id: 1, method: 'devices.list', params: {} })

    const received = []
    let closeCount = 0
    channel.onClose(() => {
      closeCount += 1
    })
    channel.onMessage((data) => received.push(data))
    assert.deepEqual(received, [{ type: 'request', id: 1, method: 'devices.list', params: {} }])

    channel.send({ type: 'response', id: 1, result: [] })
    assert.deepEqual(fake.sent, [{ type: 'response', id: 1, result: [] }])

    channel.close()
    channel.close()
    assert.equal(fake.closed, true)
    assert.equal(closeCount, 1)

    // Registering onClose after close still notifies via microtask.
    let lateClose = 0
    channel.onClose(() => {
      lateClose += 1
    })
    await Promise.resolve()
    assert.equal(lateClose, 1)
  }

  // 2. attachDeviceWorker enforces local-only init, rejects pre-init and remote ports,
  //    clamps allowDevices=false while forwarding windowsVisible & endedSessionIds,
  //    and dispatches shutdown idempotently on close.
  {
    const parent = makeFakeParentPort()
    const controlMessages = []
    const connected = []
    let controlSend = null

    const fakeStart = (control) => {
      controlSend = control.send
      control.onMessage((msg) => controlMessages.push(msg))
      return {
        connect(port, windowId, device = null) {
          connected.push({ port, windowId, device })
        },
      }
    }

    attachDeviceWorker(parent.port, fakeStart, '/bundle/dir')

    // Pre-init connect is refused and closed immediately.
    const preInitPort = makeFakeMessagePort()
    parent.emit('message', { type: 'device-host:connect', port: preInitPort.port })
    assert.equal(preInitPort.closed, true)
    assert.equal(connected.length, 0)

    // Init strips socketPath, forces allowDevices=false, preserves windowsVisible=true,
    // sanitizes endedSessionIds, and uses fallback resourcesPath.
    parent.emit('message', {
      type: 'device-host:init',
      platform: 'win32',
      appVersion: '1.0.0',
      locale: 'zh-CN',
      nodeRuntime: { command: 'node', env: { SAFE: '1', BAD: 42 } },
      dataDir: '/isolated/profile',
      resourcesPath: null,
      allowDevices: true,
      windowsVisible: true,
      endedSessionIds: ['s-old-1', '', 'bad\nid', 's-old-1', 's-old-2'],
      socketPath: '/tmp/forbidden.sock',
    })
    assert.equal(controlMessages.length, 1)
    assert.deepEqual(controlMessages[0], {
      type: 'device-host:init',
      platform: 'win32',
      appVersion: '1.0.0',
      locale: 'zh-CN',
      nodeRuntime: { command: 'node', env: { SAFE: '1' } },
      dataDir: '/isolated/profile',
      resourcesPath: '/bundle/dir',
      allowDevices: false,
      windowsVisible: true,
      endedSessionIds: ['s-old-1', 's-old-2'],
    })

    // Duplicate init is ignored.
    parent.emit('message', {
      type: 'device-host:init',
      platform: 'linux',
      appVersion: '2.0.0',
      locale: 'en',
      nodeRuntime: { command: 'node', env: {} },
      dataDir: '/other',
      resourcesPath: '/other',
      allowDevices: false,
    })
    assert.equal(controlMessages.length, 1)

    // Remote device connect is refused and closed immediately.
    const remotePort = makeFakeMessagePort()
    parent.emit('message', {
      type: 'device-host:connect',
      port: remotePort.port,
      device: { id: 'paired-phone-1', name: 'Phone' },
    })
    assert.equal(remotePort.closed, true)
    assert.equal(connected.length, 0)

    // Local connect attaches with device=null.
    const localPort = makeFakeMessagePort()
    parent.emit('message', { type: 'device-host:connect', port: localPort.port })
    assert.equal(localPort.closed, false)
    assert.equal(connected.length, 1)
    assert.equal(connected[0].windowId, 1)
    assert.equal(connected[0].device, null)

    // Remote-allow stays clamped false; windows-visible toggles pass through for local watchList polling.
    parent.emit('message', { type: 'device-host:allow-devices', allowed: true })
    parent.emit('message', { type: 'device-host:windows-visible', visible: true })
    parent.emit('message', { type: 'device-host:windows-visible', visible: false })
    parent.emit('message', { type: 'device-host:locale', locale: 'en' })
    parent.emit('message', { type: 'device-host:turn-ended', sessionId: 's1' })
    parent.emit('message', { type: 'device-host:sessions-ended', sessionIds: ['s1'] })
    parent.emit('message', {
      type: 'device-host:call',
      callId: 7,
      call: { kind: 'list', sessionId: 's1' },
    })

    assert.deepEqual(controlMessages.slice(1), [
      { type: 'device-host:allow-devices', allowed: false },
      { type: 'device-host:windows-visible', visible: true },
      { type: 'device-host:windows-visible', visible: false },
      { type: 'device-host:locale', locale: 'en' },
      { type: 'device-host:turn-ended', sessionId: 's1' },
      { type: 'device-host:sessions-ended', sessionIds: ['s1'] },
      {
        type: 'device-host:call',
        callId: 7,
        call: { kind: 'list', sessionId: 's1' },
      },
    ])

    // Outbound host messages reach parentPort.
    controlSend({ type: 'device-host:ready' })
    assert.deepEqual(parent.sent, [{ type: 'device-host:ready' }])

    // Shutdown + parent close only dispatch device-host:shutdown once.
    parent.emit('message', { type: 'device-host:shutdown' })
    parent.emit('close')
    assert.equal(controlMessages.filter((m) => m.type === 'device-host:shutdown').length, 1)
  }

  // 2b. Explicit windowsVisible=false on init is respected (no forced true).
  {
    const parent = makeFakeParentPort()
    const controlMessages = []
    attachDeviceWorker(
      parent.port,
      (control) => {
        control.onMessage((msg) => controlMessages.push(msg))
        return { connect() {} }
      },
      '/bundle/dir',
    )
    parent.emit('message', {
      type: 'device-host:init',
      platform: 'darwin',
      appVersion: '1.0.0',
      locale: 'en',
      nodeRuntime: { command: 'node', env: {} },
      dataDir: '/isolated/profile',
      resourcesPath: '/bundle/dir',
      allowDevices: false,
      windowsVisible: false,
    })
    assert.equal(controlMessages.length, 1)
    assert.equal(controlMessages[0].windowsVisible, false)
  }

  // 3. Synchronous init failure reports device-host:stopped instead of crashing silently.
  {
    const parent = makeFakeParentPort()
    const throwingStart = (control) => {
      control.onMessage((msg) => {
        if (msg.type === 'device-host:init') throw new Error('init boom')
      })
      return { connect() {} }
    }
    attachDeviceWorker(parent.port, throwingStart, '/bundle/dir')
    parent.emit('message', {
      type: 'device-host:init',
      platform: 'win32',
      appVersion: '1.0.0',
      locale: 'en',
      nodeRuntime: { command: 'node', env: {} },
      dataDir: '/isolated/profile',
      resourcesPath: '/bundle/dir',
      allowDevices: false,
    })
    assert.deepEqual(parent.sent, [{ type: 'device-host:stopped' }])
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
  const { module } = await runnerImport(path.join(import.meta.dirname, 'device-worker.ts'), opts)
  await verifyDeviceWorker(module)
  console.log('Device worker checks passed.')
}
