// Standalone end-to-end verification of `LiveNative` and `SharingService` using real
// `ClientNativePluginHost`, `RemoteDesktopHostService`, `DataLaneRouter`, and Ed25519
// signed manifests with mocked HTTP fetcher and mocked `RemoteDesktopPluginBridge`
// (zero real network, zero real installs, zero subprocesses, zero screen capture).
// Run with `node native/desktop/preview/live-native.test.mjs`.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { createHash, generateKeyPairSync, sign as cryptoSign } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setTimeout } from 'node:timers'

function sha256Hex(bytes) {
  return createHash('sha256').update(bytes).digest('hex')
}

function makeSignedChannelManifest(deps, privateKey, pluginId, releases) {
  const unsigned = {
    schemaVersion: 2,
    pluginId,
    releasedAt: '2026-12-19T00:00:00.000Z',
    releases,
  }
  const payload = deps.channelManifestSigningBytes(unsigned)
  const signature = cryptoSign(null, payload, privateKey).toString('base64')
  return { ...unsigned, signature }
}

function makeSignedReleaseManifest(deps, privateKey, kettuVersion, plugins) {
  return deps.signReleaseManifest(
    {
      kettuVersion,
      releasedAt: '2026-12-19T00:00:00.000Z',
      plugins,
    },
    privateKey,
  )
}

function makeRemoteDesktopEntry(
  deps,
  {
    version = '1.0.0',
    platform = 'darwin',
    arch = 'arm64',
    official = true,
    minProtocolVersion = deps.REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
    maxProtocolVersion = deps.REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
    minKettuVersion,
    bytes = Buffer.from('mock-signed-rd-binary-v1'),
    entryPrivateKey,
  } = {},
) {
  const binaryName = platform === 'win32' ? 'kettu-remote-desktop.exe' : 'kettu-remote-desktop'
  const signature = entryPrivateKey
    ? cryptoSign(null, deps.updateFileMessage(binaryName, bytes), entryPrivateKey).toString(
        'base64',
      )
    : undefined
  return {
    id: deps.REMOTE_DESKTOP_PLUGIN_ID,
    name: 'Remote Desktop',
    version,
    publisher: '@kettu-labs',
    official,
    runtimeTier: 3,
    category: 'desktop',
    headless: false,
    streamBus: true,
    permissions: ['remote.hosts', 'remote.stream', 'desktop.control'],
    platforms: [platform],
    arches: [arch],
    binaryName,
    sizeBytes: bytes.byteLength,
    sha256: sha256Hex(bytes),
    urls: {
      mirror: `https://download.kettu.sh/native-plugins/rd/v${version}/${binaryName}`,
      github: `https://github.com/KettuAI/plugins/releases/download/rd-v${version}/${binaryName}`,
    },
    minProtocolVersion,
    maxProtocolVersion,
    ...(minKettuVersion ? { minKettuVersion } : {}),
    ...(signature ? { signature } : {}),
    signingIdentity: 'KettuAI · Team 5PY8L3B2PV',
    license: 'AGPL-3.0',
    notarized: true,
  }
}

function makeProtocolBridgeEntry(
  deps,
  {
    version = deps.PROTOCOL_BRIDGE_VERSION,
    platform = 'win32',
    arch = 'x64',
    official = true,
    bytes = Buffer.from('signed-protocol-bridge-binary'),
  } = {},
) {
  const binaryName = deps.protocolBridgeFile(platform)
  return {
    id: deps.PROTOCOL_BRIDGE_PLUGIN_ID,
    name: 'Protocol converter',
    version,
    publisher: '@kettu-labs',
    official,
    runtimeTier: 3,
    category: 'automation',
    headless: true,
    platforms: [platform],
    arches: [arch],
    binaryName,
    sizeBytes: bytes.byteLength,
    sha256: sha256Hex(bytes),
    urls: {
      github: `https://github.com/KettuAI/kettu/releases/download/v1.0.0/${binaryName}`,
    },
    minProtocolVersion: 1,
    maxProtocolVersion: 1,
    license: 'AGPL-3.0',
  }
}

function jsonResponse(body, status = 200) {
  const text = JSON.stringify(body)
  return {
    ok: status >= 200 && status < 300,
    status,
    async text() {
      return text
    },
    async arrayBuffer() {
      return Buffer.from(text, 'utf8')
    },
  }
}

function streamBytesResponse(bytes, chunkSize = 8) {
  let offset = 0
  const body = new ReadableStream({
    pull(controller) {
      if (offset >= bytes.byteLength) {
        controller.close()
        return
      }
      const slice = bytes.subarray(offset, Math.min(offset + chunkSize, bytes.byteLength))
      offset += slice.byteLength
      controller.enqueue(new Uint8Array(slice))
    },
  })
  return {
    ok: true,
    status: 200,
    body,
    async text() {
      return Buffer.from(bytes).toString('utf8')
    },
    async arrayBuffer() {
      return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
    },
  }
}

function createFakeSettings(deps, { remoteDesktopEnabled = false } = {}) {
  const snap = structuredClone(deps.DEFAULT_SETTINGS)
  snap.cloud.enabled = true
  snap.updates.source = 'auto'
  snap.remoteDesktop.enabled = remoteDesktopEnabled
  return {
    snapshot() {
      return snap
    },
  }
}

function createServiceCtx(profile, emitted) {
  return {
    profile,
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      emitted.push({ id, data })
    },
  }
}

function createMockBridge({
  version = '1.0.0',
  screenRecording = true,
  accessibility = true,
  failStop = false,
} = {}) {
  const events = new EventEmitter()
  let runState = { state: 'off' }
  let state = {
    version: null,
    hardwareEncoder: true,
    permissions: { screenRecording, accessibility },
    displays: [
      {
        id: 1,
        index: 0,
        name: 'Primary',
        width: 1920,
        height: 1080,
        scaleFactor: 2,
        primary: true,
      },
    ],
  }
  let startCount = 0
  let stopCount = 0
  let disconnectAllCount = 0
  const openedViewers = []

  return {
    get startCount() {
      return startCount
    },
    get stopCount() {
      return stopCount
    },
    get disconnectAllCount() {
      return disconnectAllCount
    },
    get openedViewers() {
      return openedViewers
    },
    setPermissions(next) {
      state = { ...state, permissions: { ...next } }
      events.emit('state', structuredClone(state))
    },
    setVersion(next) {
      version = next
    },
    emitFailure(reason = 'crashed') {
      runState = { state: 'failed', reason, detail: 'RAW_CRASH_SECRET_PATH' }
      events.emit('runState', runState)
    },
    bridge: {
      get runState() {
        return runState
      },
      get state() {
        return structuredClone(state)
      },
      onStateChange(listener) {
        events.on('state', listener)
        return () => events.off('state', listener)
      },
      onRunStateChange(listener) {
        events.on('runState', listener)
        return () => events.off('runState', listener)
      },
      async ensureStarted() {
        startCount++
        state = { ...state, version }
        runState = { state: 'running' }
        events.emit('state', structuredClone(state))
        events.emit('runState', runState)
        return structuredClone(state)
      },
      async probe() {
        state = { ...state, version }
        events.emit('state', structuredClone(state))
        return structuredClone(state)
      },
      async requestPermission() {
        return structuredClone(state)
      },
      async openViewerStreams(params) {
        const controlListeners = new Set()
        const videoListeners = new Set()
        const closeListeners = new Set()
        let closed = false
        const record = { ...params, closed: false, sentControls: [] }
        openedViewers.push(record)
        return {
          async sendControl(msg) {
            record.sentControls.push(msg)
          },
          onControl(listener) {
            controlListeners.add(listener)
            return () => controlListeners.delete(listener)
          },
          onVideoBytes(listener) {
            videoListeners.add(listener)
            return () => videoListeners.delete(listener)
          },
          onClose(listener) {
            closeListeners.add(listener)
            return () => closeListeners.delete(listener)
          },
          async close() {
            if (closed) return
            closed = true
            record.closed = true
            for (const listener of [...closeListeners]) listener()
          },
        }
      },
      async disconnectAll() {
        disconnectAllCount++
      },
      async stop() {
        stopCount++
        runState = { state: 'off' }
        events.emit('runState', runState)
        if (failStop) throw new Error('RAW_HELPER_STOP_ERROR_SECRET')
      },
    },
  }
}

function makeIncomingLaneRequest(
  deps,
  { deviceId = 'dev-alice', deviceName = 'Alice Mac', channel, meta, acceptVia } = {},
) {
  let accepted = false
  let rejectedError = null
  let closed = false
  const dataListeners = new Set()
  const closeListeners = new Set()
  const written = []
  const stream = {
    id: 1,
    target: { kind: 'plugin', pluginId: deps.REMOTE_DESKTOP_PLUGIN_ID, channel },
    get closed() {
      return closed
    },
    async write(chunk) {
      written.push(chunk)
    },
    async end() {
      closed = true
    },
    async cancel() {
      if (closed) return
      closed = true
      for (const listener of [...closeListeners]) listener()
    },
    onData(listener) {
      dataListeners.add(listener)
      return () => dataListeners.delete(listener)
    },
    onEnd() {
      return () => {}
    },
    onClose(listener) {
      closeListeners.add(listener)
      return () => closeListeners.delete(listener)
    },
    consume() {},
    grantCredit() {},
  }
  const request = {
    streamId: 1,
    device: {
      id: deviceId,
      publicKey: '',
      name: deviceName,
      kind: 'desktop',
      platform: 'darwin',
      model: 'Mac',
      addedAt: 0,
      lastConnectedAt: 0,
      account: null,
    },
    via: 'direct',
    ...(acceptVia ? { acceptVia } : {}),
    target: { kind: 'plugin', pluginId: deps.REMOTE_DESKTOP_PLUGIN_ID, channel },
    initWindow: 262_144,
    meta,
    accept() {
      accepted = true
      return stream
    },
    reject(err) {
      rejectedError = err ?? { code: 'unavailable', message: 'rejected' }
    },
  }
  return {
    request,
    get accepted() {
      return accepted
    },
    get rejectedError() {
      return rejectedError
    },
    get closed() {
      return closed
    },
    written,
  }
}

function assertNoLeaks(value, forbidden = []) {
  const text = JSON.stringify(value)
  for (const token of [
    'RAW_CRASH_SECRET_PATH',
    'RAW_HELPER_STOP_ERROR_SECRET',
    'PRIVATE_SECRET_ENV_VALUE',
    ...forbidden,
  ]) {
    if (!token) continue
    assert.ok(!text.includes(token), `Leaked forbidden token: ${token}`)
  }
  return value
}

async function flushMicrotasks() {
  await new Promise((resolve) => {
    setTimeout(resolve, 15)
  })
}

async function writePreinstalledComponent(
  profile,
  pluginId,
  version,
  binaryName,
  bytes,
  { enabled = false, sha256Override, signedManifest } = {},
) {
  const baseDir = path.join(profile, 'native-plugins')
  const pluginDir = path.join(baseDir, pluginId)
  const verDir = path.join(pluginDir, version)
  await mkdir(verDir, { recursive: true })
  const binaryPath = path.join(verDir, binaryName)
  await writeFile(binaryPath, bytes)
  const regPath = path.join(baseDir, 'registry.json')
  let registry = { version: 1, plugins: {} }
  if (existsSync(regPath)) {
    registry = JSON.parse(await readFile(regPath, 'utf8'))
  }
  registry.plugins[pluginId] = {
    installed: true,
    enabled,
    version,
    binaryName,
    sha256: sha256Override ?? sha256Hex(bytes),
    sizeBytes: bytes.byteLength,
    previousVersion: null,
    previousBinaryName: null,
    previousSha256: null,
    previousSizeBytes: null,
    installedAt: 1000,
    updatedAt: 1000,
  }
  await writeFile(regPath, `${JSON.stringify(registry, null, 2)}\n`, 'utf8')
  const manifestPath = path.join(pluginDir, '.signed-manifest.json')
  if (signedManifest !== undefined) {
    await writeFile(manifestPath, `${JSON.stringify(signedManifest, null, 2)}\n`, 'utf8')
  } else if (existsSync(manifestPath)) {
    await rm(manifestPath, { force: true })
  }
  return binaryPath
}

export async function verifyLiveNative(deps) {
  const {
    LiveNative,
    SharingService,
    ProviderBridgeService,
    DataLaneRouter,
    exportRawEd25519PublicKey,
    REMOTE_DESKTOP_PLUGIN_ID,
    PROTOCOL_BRIDGE_PLUGIN_ID,
    PROTOCOL_BRIDGE_VERSION,
    REMOTE_DESKTOP_CONTROL_CHANNEL,
    protocolBridgeFile,
  } = deps

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-native-test-'))
  const { publicKey, privateKey } = generateKeyPairSync('ed25519')
  const { privateKey: wrongPrivateKey } = generateKeyPairSync('ed25519')
  const trustedKey = exportRawEd25519PublicKey(publicKey)
  const prevDevBinEnv = process.env.KETTU_REMOTE_DESKTOP_BIN
  let token = 0

  try {
    // 1. Zero constructor I/O, read-only status, strict validation, and unsupported platform.
    {
      const profile = path.join(root, 'lazy-profile')
      await mkdir(profile)
      let fetchCalls = 0
      const emitted = []
      const mockBridge = createMockBridge()
      const native = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        bridge: mockBridge.bridge,
        fetcher: async () => {
          fetchCalls++
          throw new Error('unexpected network')
        },
        writeLog: () => {},
      })
      assert.equal(
        existsSync(path.join(profile, 'native-plugins')),
        false,
        'constructor must do zero I/O',
      )

      const service = new SharingService(createServiceCtx(profile, emitted), native)
      const snap = assertNoLeaks(await service.handle(0, ++token, { action: 'status' }), [profile])
      assert.equal(snap.revision, 1)
      assert.equal(snap.supported, true)
      assert.equal(snap.listening, false)
      assert.equal(snap.installed, false)
      assert.equal(snap.enabled, false)
      assert.equal(snap.permissionsReady, false)
      assert.equal(snap.viewerCount, 0)
      assert.equal(snap.state, 'off')
      assert.equal(snap.reason, undefined)
      assert.equal(snap.progress, undefined)
      assert.equal(snap.controller, undefined)
      assert.equal(snap.mode, undefined)
      assert.equal(fetchCalls, 0, 'status must not touch network')
      assert.equal(mockBridge.startCount, 0, 'status must not start helper')
      assert.equal(
        existsSync(path.join(profile, 'native-plugins')),
        false,
        'status must not create native-plugins/',
      )

      await assert.rejects(() => service.handle(1, ++token, { action: 'status' }), {
        name: 'PreviewError',
        code: 'invalid_session_id',
      })
      await assert.rejects(() => service.handle(0, ++token, { action: 'install', revision: 1 }), {
        name: 'PreviewError',
        code: 'invalid_request',
      })
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'install', confirmed: false, revision: 1 }),
        { name: 'PreviewError', code: 'invalid_request' },
      )
      await assert.rejects(
        () =>
          service.handle(0, ++token, { action: 'start', confirmed: true, revision: 1, extra: 1 }),
        { name: 'PreviewError', code: 'unexpected_field' },
      )
      await assert.rejects(
        () => service.handle(0, ++token, { action: 'start', confirmed: true, revision: 999 }),
        { name: 'PreviewError', code: 'conflict' },
      )

      await service.close()
      await native.close()

      // Unsupported platform (linux).
      const linuxProfile = path.join(root, 'linux-profile')
      await mkdir(linuxProfile)
      const linuxNative = new LiveNative(linuxProfile, createFakeSettings(deps), {
        platform: 'linux',
        arch: 'x64',
        writeLog: () => {},
      })
      const linuxService = new SharingService(createServiceCtx(linuxProfile, []), linuxNative)
      const linuxSnap = await linuxService.handle(0, ++token, { action: 'status' })
      assert.equal(linuxSnap.supported, false)
      assert.equal(linuxSnap.state, 'off')
      assert.equal(linuxSnap.reason, 'unsupported')
      const linuxStart = await linuxService.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: linuxSnap.revision,
      })
      assert.equal(linuxStart.state, 'failed')
      assert.equal(linuxStart.reason, 'unsupported')
      await linuxService.close()
      await linuxNative.close()
    }

    // 2. Signed official install, cached signed manifest re-verification across restart,
    //    rejection of untrusted / non-official / version-mismatch / offline / tampered SHA-256,
    //    immunity to KETTU_REMOTE_DESKTOP_BIN, and non-silent post-install disable failure.
    {
      const devFakeBin = path.join(root, 'dev-override-bin')
      await writeFile(devFakeBin, Buffer.from('UNTRUSTED_DEV_OVERRIDE_BINARY'))
      process.env.KETTU_REMOTE_DESKTOP_BIN = devFakeBin

      const profile = path.join(root, 'install-profile')
      await mkdir(profile)
      const emitted = []
      const logs = []
      const validBytes = Buffer.from('official-signed-remote-desktop-binary-payload-v1.0.0')
      const validEntry = makeRemoteDesktopEntry(deps, {
        version: '1.0.0',
        platform: 'darwin',
        arch: 'arm64',
        bytes: validBytes,
        entryPrivateKey: privateKey,
      })
      let mode = 'untrusted'
      const fetcher = async (url) => {
        if (mode === 'offline') throw new Error('ECONNREFUSED')
        if (url.endsWith('manifest.json')) {
          if (mode === 'untrusted') {
            return jsonResponse(
              makeSignedChannelManifest(deps, wrongPrivateKey, REMOTE_DESKTOP_PLUGIN_ID, [
                validEntry,
              ]),
            )
          }
          if (mode === 'non-official') {
            const nonOfficial = makeRemoteDesktopEntry(deps, {
              version: '1.0.0',
              platform: 'darwin',
              arch: 'arm64',
              official: false,
              bytes: validBytes,
            })
            return jsonResponse(
              makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [nonOfficial]),
            )
          }
          if (mode === 'version-mismatch') {
            const badProto = makeRemoteDesktopEntry(deps, {
              version: '2.0.0',
              platform: 'darwin',
              arch: 'arm64',
              minProtocolVersion: 99,
              maxProtocolVersion: 99,
              bytes: validBytes,
            })
            return jsonResponse(
              makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [badProto]),
            )
          }
          return jsonResponse(
            makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [validEntry]),
          )
        }
        if (mode === 'bad-sha') {
          return streamBytesResponse(Buffer.from('TAMPERED_BINARY_BYTES_SAME_OR_DIFF_LENGTH'))
        }
        return streamBytesResponse(validBytes, 12)
      }

      const mockBridge = createMockBridge()
      const native = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        fetcher,
        bridge: mockBridge.bridge,
        writeLog: (level, source, code) => logs.push({ level, source, code }),
      })
      const service = new SharingService(createServiceCtx(profile, emitted), native)

      let snap = await service.handle(0, ++token, { action: 'status' })

      // 2a. Untrusted signature rejected (must NOT fall back to KETTU_REMOTE_DESKTOP_BIN).
      mode = 'untrusted'
      snap = await service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'signature_invalid')
      assert.equal(snap.installed, false)
      assert.equal(snap.enabled, false)

      // 2b. Signed manifest with official=false rejected.
      mode = 'non-official'
      snap = await service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'signature_invalid')
      assert.equal(snap.installed, false)

      // 2c. Signed manifest with incompatible protocol version -> version_mismatch.
      mode = 'version-mismatch'
      snap = await service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'version_mismatch')
      assert.equal(snap.installed, false)

      // 2d. Offline -> reason: offline (still must NOT fall back to KETTU_REMOTE_DESKTOP_BIN).
      mode = 'offline'
      snap = await service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'offline')
      assert.equal(snap.installed, false)

      // 2e. Valid signed manifest but tampered binary -> verification_failed.
      mode = 'bad-sha'
      snap = await service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'verification_failed')
      assert.equal(snap.installed, false)

      // 2f. Valid signed manifest + valid binary -> succeeds, caches signed manifest, never auto-enables.
      mode = 'valid'
      emitted.length = 0
      snap = await service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'off')
      assert.equal(snap.installed, true)
      assert.equal(snap.enabled, false, 'install must never auto-enable sharing')
      assert.equal(snap.reason, undefined)
      assert.equal(snap.progress, undefined)
      assert.equal(mockBridge.startCount, 0, 'install must never start helper binary')
      assert.ok(
        emitted.some((e) => e.id === 0 && e.data.state === 'installing'),
        'install must emit progress snapshot',
      )
      assert.equal(
        existsSync(
          path.join(profile, 'native-plugins', REMOTE_DESKTOP_PLUGIN_ID, '.signed-manifest.json'),
        ),
        true,
        'install must cache the raw official signed manifest for offline re-verification',
      )

      const registry = JSON.parse(
        await readFile(path.join(profile, 'native-plugins', 'registry.json'), 'utf8'),
      )
      assert.equal(
        registry.plugins[REMOTE_DESKTOP_PLUGIN_ID].enabled,
        false,
        'registry.json must never persist enabled=true',
      )
      assertNoLeaks(emitted, [profile])
      assertNoLeaks(logs, [profile])

      await service.close()
      await native.close()

      // 2g. Cold restart with zero network re-verifies cached signed manifest + entry signature.
      const coldOffline = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        fetcher: async () => {
          throw new Error('offline restart status must not use network')
        },
        writeLog: () => {},
      })
      const coldSnap = await coldOffline.status()
      assert.equal(coldSnap.installed, true)
      assert.equal(coldSnap.enabled, false)
      assert.equal(coldSnap.state, 'off')
      await coldOffline.close()

      // 2h. Cold restart after host protocol bump rejects old cached signed manifest with version_mismatch.
      const bumpedProto = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        hostProtocolVersion: () => deps.REMOTE_DESKTOP_IPC_PROTOCOL_VERSION + 1,
        writeLog: () => {},
      })
      const bumpedSnap = await bumpedProto.status()
      assert.equal(bumpedSnap.installed, false)
      assert.equal(bumpedSnap.reason, 'version_mismatch')
      await bumpedProto.close()

      // 2i. Post-install disable failure must NOT be silent.
      const failDisableProfile = path.join(root, 'fail-disable-profile')
      await mkdir(failDisableProfile)
      const failDisableLogs = []
      const failDisableNative = new LiveNative(failDisableProfile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        fetcher,
        disableAfterInstall: async () => {
          throw new Error('disk write failed')
        },
        writeLog: (level, source, code) => failDisableLogs.push({ level, source, code }),
      })
      const initialFailDisable = await failDisableNative.status()
      const failedDisableSnap = await failDisableNative.install(initialFailDisable.revision)
      assert.equal(failedDisableSnap.state, 'failed')
      assert.equal(failedDisableSnap.reason, 'install_failed')
      assert.equal(failedDisableSnap.enabled, false)
      assert.equal(failedDisableSnap.installed, false)
      assert.ok(
        failDisableLogs.some((l) => l.code === 'sharing_disable_failed'),
        'post-install disable failure must be explicitly logged and surfaced',
      )
      await failDisableNative.close()
    }

    // 3. Registry-only (no cached signed manifest), forged manifest, minKettuVersion mismatch,
    //    and pre-existing on-disk enabled=true hijack resistance + clean reinstall path.
    {
      const profile = path.join(root, 'trust-anchor-profile')
      await mkdir(profile)
      const rogueBytes = Buffer.from('untrusted-local-binary-dropped-on-disk')
      // Write a matching sha256 into mutable registry.json with enabled=true, but NO signed manifest.
      await writePreinstalledComponent(
        profile,
        REMOTE_DESKTOP_PLUGIN_ID,
        '1.0.0',
        'kettu-remote-desktop',
        rogueBytes,
        { enabled: true },
      )

      const mockBridge = createMockBridge()
      const officialBytes = Buffer.from('official-reinstalled-binary-v1.0.0')
      const officialEntry = makeRemoteDesktopEntry(deps, {
        version: '1.0.0',
        platform: 'darwin',
        arch: 'arm64',
        bytes: officialBytes,
      })
      const officialManifest = makeSignedChannelManifest(
        deps,
        privateKey,
        REMOTE_DESKTOP_PLUGIN_ID,
        [officialEntry],
      )
      const native = new LiveNative(
        profile,
        createFakeSettings(deps, { remoteDesktopEnabled: true }),
        {
          platform: 'darwin',
          arch: 'arm64',
          appVersion: '1.0.0',
          keys: [trustedKey],
          bridge: mockBridge.bridge,
          fetcher: async (url) =>
            url.endsWith('manifest.json')
              ? jsonResponse(officialManifest)
              : streamBytesResponse(officialBytes, 16),
          writeLog: () => {},
        },
      )
      const router = new DataLaneRouter()
      const unbind = native.attach(router)

      // 3a. Registry-only binary is strictly rejected despite matching registry.json sha256 & enabled=true.
      const snapNoManifest = await native.status()
      assert.equal(snapNoManifest.installed, false)
      assert.equal(snapNoManifest.enabled, false, 'on-disk enabled=true must never hijack')
      assert.equal(snapNoManifest.reason, 'signature_invalid')
      assert.equal(mockBridge.startCount, 0)

      const blockedStart = await native.start(snapNoManifest.revision)
      assert.equal(blockedStart.state, 'failed')
      assert.equal(blockedStart.reason, 'signature_invalid')
      assert.equal(blockedStart.enabled, false)
      assert.equal(mockBridge.startCount, 0)

      // 3b. Forged cached signed manifest (wrong Ed25519 key) is rejected.
      await writePreinstalledComponent(
        profile,
        REMOTE_DESKTOP_PLUGIN_ID,
        '1.0.0',
        'kettu-remote-desktop',
        rogueBytes,
        {
          enabled: true,
          signedManifest: makeSignedChannelManifest(
            deps,
            wrongPrivateKey,
            REMOTE_DESKTOP_PLUGIN_ID,
            [
              makeRemoteDesktopEntry(deps, {
                version: '1.0.0',
                platform: 'darwin',
                arch: 'arm64',
                bytes: rogueBytes,
              }),
            ],
          ),
        },
      )
      const snapForged = await native.status()
      assert.equal(snapForged.installed, false)
      assert.equal(snapForged.reason, 'signature_invalid')

      // 3c. Authentic signed manifest whose minKettuVersion exceeds appVersion -> version_mismatch.
      await writePreinstalledComponent(
        profile,
        REMOTE_DESKTOP_PLUGIN_ID,
        '1.0.0',
        'kettu-remote-desktop',
        rogueBytes,
        {
          enabled: true,
          signedManifest: makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [
            makeRemoteDesktopEntry(deps, {
              version: '1.0.0',
              platform: 'darwin',
              arch: 'arm64',
              minKettuVersion: '9.0.0',
              bytes: rogueBytes,
            }),
          ]),
        },
      )
      const snapMinVer = await native.status()
      assert.equal(snapMinVer.installed, false)
      assert.equal(snapMinVer.reason, 'version_mismatch')

      // 3d. Reinstall recovers cleanly, scrubs on-disk enabled=true to false, and verifies signed install.
      const reinstalled = await native.install(snapMinVer.revision)
      assert.equal(reinstalled.state, 'off')
      assert.equal(reinstalled.installed, true)
      assert.equal(reinstalled.enabled, false)
      assert.equal(reinstalled.reason, undefined)
      assert.equal(mockBridge.startCount, 0, 'reinstall must not start helper')
      const regAfter = JSON.parse(
        await readFile(path.join(profile, 'native-plugins', 'registry.json'), 'utf8'),
      )
      assert.equal(regAfter.plugins[REMOTE_DESKTOP_PLUGIN_ID].enabled, false)

      unbind()
      await native.close()
    }

    // 4. Interruptible install via immediate stop (no confirmation required).
    {
      const profile = path.join(root, 'abort-install-profile')
      await mkdir(profile)
      let abortedObserved = false
      let releaseStarted
      const fetchStarted = new Promise((resolve) => {
        releaseStarted = resolve
      })
      const fetcher = async (_url, init) => {
        releaseStarted()
        return await new Promise((_resolve, reject) => {
          const onAbort = () => {
            abortedObserved = true
            reject(new DOMException('Aborted', 'AbortError'))
          }
          if (init?.signal?.aborted) {
            onAbort()
            return
          }
          init?.signal?.addEventListener('abort', onAbort, { once: true })
        })
      }
      const native = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        fetcher,
        writeLog: () => {},
      })
      const emitted = []
      const service = new SharingService(createServiceCtx(profile, emitted), native)
      const initial = await service.handle(0, ++token, { action: 'status' })

      const installPromise = service.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: initial.revision,
      })
      await fetchStarted
      assert.ok(emitted.some((e) => e.data.state === 'installing'))

      const stopped = await service.handle(0, ++token, { action: 'stop' })
      assert.equal(abortedObserved, true, 'stop must immediately abort in-flight install fetch')
      assert.equal(stopped.state, 'off')
      assert.equal(stopped.installed, false)
      assert.equal(stopped.enabled, false)

      const installAfterAbort = await installPromise
      assert.equal(installAfterAbort.state, 'off', 'aborted install must not regress to failed')

      await service.close()
      await native.close()
    }

    // 5. Listening gate, permissions failure, version mismatch, active viewer over DataLaneRouter,
    //    immediate cutoff on stop / unbind / helper protocol failure, and non-persistence across restarts.
    {
      const profile = path.join(root, 'sharing-runtime-profile')
      await mkdir(profile)
      const binaryBytes = Buffer.from('verified-rd-binary-v1.0.0')
      const signedManifest = makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [
        makeRemoteDesktopEntry(deps, {
          version: '1.0.0',
          platform: 'darwin',
          arch: 'arm64',
          bytes: binaryBytes,
        }),
      ])
      const binaryPath = await writePreinstalledComponent(
        profile,
        REMOTE_DESKTOP_PLUGIN_ID,
        '1.0.0',
        'kettu-remote-desktop',
        binaryBytes,
        { signedManifest },
      )

      const mockBridge = createMockBridge({
        version: '1.0.0',
        screenRecording: false,
        accessibility: true,
      })
      const emitted = []
      const settings = createFakeSettings(deps)
      let desktopChanged
      settings.onRemoteDesktopChange = (fn) => {
        desktopChanged = fn
        return () => {
          desktopChanged = undefined
        }
      }
      let reads = 0
      const native = new LiveNative(profile, settings, {
        clipboard: {
          async read() {
            reads++
            return { kind: 'private' }
          },
          async write() {
            assert.fail('No text was sent')
          },
        },
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        bridge: mockBridge.bridge,
        writeLog: () => {},
      })
      const service = new SharingService(createServiceCtx(profile, emitted), native)

      // 5a. Start while not listening fails closed.
      let snap = await service.handle(0, ++token, { action: 'status' })
      assert.equal(snap.installed, true)
      assert.equal(snap.listening, false)
      snap = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'not_listening')
      assert.equal(snap.enabled, false)

      // 5b. Attach listening router: listening becomes true, Data Lane STILL unregistered.
      const router1 = new DataLaneRouter()
      const unbind1 = native.attach(router1)
      const preStartLane = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-pre', mode: 'control' },
      })
      await router1.dispatch(preStartLane.request)
      assert.equal(preStartLane.accepted, false, 'Data Lane must not be registered before start')
      assert.ok(preStartLane.rejectedError)

      // 5c. Start with missing macOS permissions fails closed & stops helper.
      snap = await service.handle(0, ++token, { action: 'status' })
      assert.equal(snap.listening, true)
      snap = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'permissions_required')
      assert.equal(snap.enabled, false)
      assert.equal(snap.permissionsReady, false)
      assert.ok(mockBridge.stopCount >= 1)

      // 5d. Start with helper reporting mismatched version fails closed with version_mismatch.
      mockBridge.setPermissions({ screenRecording: true, accessibility: true })
      mockBridge.setVersion('0.8.0')
      snap = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.reason, 'version_mismatch')
      assert.equal(snap.installed, false)
      assert.equal(snap.enabled, false)

      // 5e. Matching version + ready permissions -> start succeeds and registers Data Lane.
      mockBridge.setVersion('1.0.0')
      snap = await service.handle(0, ++token, { action: 'status' })
      assert.equal(snap.installed, true)
      emitted.length = 0
      snap = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'ready')
      assert.equal(snap.enabled, true)
      assert.equal(snap.permissionsReady, true)
      assert.equal(snap.viewerCount, 0)
      assert.ok(emitted.some((e) => e.data.state === 'starting'))

      // Blocked relay path must still be rejected by RemoteDesktopHostService.
      const relayLane = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-relay', mode: 'control' },
        acceptVia: 'community-relay',
      })
      await router1.dispatch(relayLane.request)
      assert.equal(relayLane.accepted, false)
      assert.equal(relayLane.rejectedError.code, 'restricted')

      // Paired direct viewer connects -> pushes sharing snapshot with controller & mode.
      emitted.length = 0
      const viewer1 = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-1', mode: 'control', clipboard: true },
      })
      assert.equal(reads, 0, 'starting the helper alone must not read the clipboard')
      await router1.dispatch(viewer1.request)
      assert.equal(viewer1.accepted, true)
      await new Promise((resolve) => setTimeout(resolve, 0))
      assert.equal(reads, 1)
      settings.snapshot().remoteDesktop.shareClipboard = false
      desktopChanged()
      settings.snapshot().remoteDesktop.shareClipboard = true
      desktopChanged()
      await new Promise((resolve) => setTimeout(resolve, 0))
      assert.equal(reads, 2, 're-enabling sharing takes a fresh baseline')
      const sharingPush = emitted.find((e) => e.data.state === 'sharing')
      assert.ok(sharingPush, 'viewer connect must emit sharing push')
      assert.equal(sharingPush.data.viewerCount, 1)
      assert.equal(sharingPush.data.controller, 'Alice Mac')
      assert.equal(sharingPush.data.mode, 'control')

      // Stop immediately blocks new connections, disconnects viewer, and returns off.
      const stoppedSnap = await service.handle(0, ++token, { action: 'stop' })
      assert.equal(stoppedSnap.state, 'off')
      assert.equal(stoppedSnap.enabled, false)
      assert.equal(stoppedSnap.viewerCount, 0)
      assert.equal(stoppedSnap.controller, undefined)
      assert.equal(stoppedSnap.mode, undefined)
      assert.equal(viewer1.closed, true, 'stop must close active viewer stream')

      const postStopLane = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-post-stop', mode: 'control' },
      })
      await router1.dispatch(postStopLane.request)
      assert.equal(postStopLane.accepted, false, 'new connections must fail immediately after stop')

      // 5f. Re-start, connect viewer, then synchronous unbind() cuts off immediately.
      snap = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: stoppedSnap.revision,
      })
      assert.equal(snap.state, 'ready')
      const viewer2 = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-2', mode: 'view' },
      })
      await router1.dispatch(viewer2.request)
      assert.equal(viewer2.accepted, true)

      emitted.length = 0
      unbind1()
      unbind1() // idempotent
      const afterUnbindLane = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-after-unbind', mode: 'control' },
      })
      await router1.dispatch(afterUnbindLane.request)
      assert.equal(afterUnbindLane.accepted, false, 'unbind must synchronously revoke Data Lane')
      await flushMicrotasks()
      assert.equal(viewer2.closed, true, 'unbind must disconnect active viewer in background')
      assert.ok(emitted.some((e) => e.data.listening === false && e.data.state === 'off'))

      // 5g. Attach fresh router -> sharing stays off until user re-confirms; helper protocol failure maps to version_mismatch.
      const router2 = new DataLaneRouter()
      const unbind2 = native.attach(router2)
      snap = await service.handle(0, ++token, { action: 'status' })
      assert.equal(snap.listening, true)
      assert.equal(snap.enabled, false)
      assert.equal(snap.state, 'off')
      snap = await service.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: snap.revision,
      })
      assert.equal(snap.state, 'ready')

      emitted.length = 0
      mockBridge.emitFailure('protocol')
      await flushMicrotasks()
      assert.ok(
        emitted.some(
          (e) =>
            e.data.state === 'failed' &&
            e.data.enabled === false &&
            e.data.reason === 'version_mismatch',
        ),
      )
      assertNoLeaks(emitted, [profile])
      const postCrashLane = makeIncomingLaneRequest(deps, {
        channel: REMOTE_DESKTOP_CONTROL_CHANNEL,
        meta: { viewerId: 'v-crash', mode: 'control' },
      })
      await router2.dispatch(postCrashLane.request)
      assert.equal(postCrashLane.accepted, false, 'helper failure must revoke Data Lane')

      unbind2()
      await service.close()
      await native.close()

      assert.equal(desktopChanged, undefined, 'close releases settings listeners')

      // 5h. Restarting LiveNative on same profile always starts off (never persisted).
      const restarted = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        bridge: createMockBridge().bridge,
        writeLog: () => {},
      })
      const restartedSnap = await restarted.status()
      assert.equal(restartedSnap.installed, true)
      assert.equal(restartedSnap.enabled, false)
      assert.equal(restartedSnap.state, 'off')

      // 5i. Tampering installed binary on disk fails verification against signed manifest.
      await writeFile(binaryPath, Buffer.from('TAMPERED_ON_DISK'))
      const tamperedSnap = await restarted.status()
      assert.equal(tamperedSnap.installed, false)
      assert.equal(tamperedSnap.reason, 'verification_failed')
      await restarted.close()
    }

    // 6. Stop succeeds cleanly even when helper stop throws (error recovery).
    {
      const profile = path.join(root, 'stop-error-profile')
      await mkdir(profile)
      const winBytes = Buffer.from('win32-rd-binary')
      const winManifest = makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [
        makeRemoteDesktopEntry(deps, {
          version: '1.0.0',
          platform: 'win32',
          arch: 'x64',
          bytes: winBytes,
        }),
      ])
      await writePreinstalledComponent(
        profile,
        REMOTE_DESKTOP_PLUGIN_ID,
        '1.0.0',
        'kettu-remote-desktop.exe',
        winBytes,
        { signedManifest: winManifest },
      )
      const failBridge = createMockBridge({ version: '1.0.0', failStop: true })
      // A broker confirmation is scoped to the exact verified component and router.
      const resumed = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'win32',
        arch: 'x64',
        keys: [trustedKey],
        bridge: createMockBridge({ version: '1.0.0' }).bridge,
        writeLog: () => {},
      })
      const detach = resumed.attach(new DataLaneRouter())
      resumed.resumeSharing(8, sha256Hex(Buffer.from('different component')))
      await assert.rejects(() => resumed.start(8), { name: 'PreviewError', code: 'conflict' })
      await assert.rejects(() => resumed.start(8), { name: 'PreviewError', code: 'conflict' })
      assert.equal((await resumed.status()).enabled, false)
      resumed.resumeSharing(12, sha256Hex(winBytes))
      await assert.rejects(() => resumed.start(11), { name: 'PreviewError', code: 'conflict' })
      assert.equal((await resumed.start(12)).state, 'ready')
      detach()
      assert.equal((await resumed.status()).enabled, false)
      await resumed.close()

      const native = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'win32',
        arch: 'x64',
        keys: [trustedKey],
        bridge: failBridge.bridge,
        writeLog: () => {},
      })
      const router = new DataLaneRouter()
      const unbind = native.attach(router)
      const snap1 = await native.status()
      assert.equal(snap1.permissionsReady, true)
      const started = await native.start(snap1.revision)
      assert.equal(started.state, 'ready')
      const stopped = await native.stop()
      assert.equal(stopped.state, 'off')
      assert.equal(stopped.enabled, false)
      assertNoLeaks(stopped, [profile])
      unbind()
      await native.close()
    }

    // 7. Symlink/junction protection at <profile>/native-plugins.
    {
      const outside = path.join(root, 'outside-plugins')
      const symProfile = path.join(root, 'sym-profile')
      await mkdir(outside)
      await mkdir(symProfile)
      await symlink(
        outside,
        path.join(symProfile, 'native-plugins'),
        process.platform === 'win32' ? 'junction' : 'dir',
      )
      const native = new LiveNative(symProfile, createFakeSettings(deps), {
        platform: 'darwin',
        arch: 'arm64',
        keys: [trustedKey],
        writeLog: () => {},
      })
      const snap = await native.status()
      assert.equal(snap.installed, false)
      assert.equal(snap.reason, 'verification_failed')
      await native.close()
    }

    // 8. host:protocol-bridge callback (upstream ensureProtocolBridge parity):
    //    auto-installs with Ed25519/SHA-256 verification and 0..100 progress, reuses valid cache
    //    with zero network, replaces corrupt/outdated/forged cache, rejects forged remote
    //    signatures/digests/offline failures, deduplicates concurrent calls, and settles cleanly
    //    on cancel and close.
    {
      const profile = path.join(root, 'bridge-profile')
      await mkdir(profile)
      const bridgeFile = protocolBridgeFile('win32')
      const validBridgeBytes = Buffer.from('signed-protocol-bridge-binary-official-v1')
      const validBridgeEntry = makeProtocolBridgeEntry(deps, {
        platform: 'win32',
        arch: 'x64',
        bytes: validBridgeBytes,
      })
      const validBridgeManifest = makeSignedReleaseManifest(deps, privateKey, '1.0.0', [
        validBridgeEntry,
      ])
      const forgedBridgeManifest = makeSignedReleaseManifest(deps, wrongPrivateKey, '1.0.0', [
        validBridgeEntry,
      ])

      let mode = 'forged-manifest'
      let manifestFetches = 0
      let binaryFetches = 0
      let gateResolve = null
      let gateEnteredResolve = null
      let gateAborted = false
      const resetGate = () => {
        gateAborted = false
        const entered = new Promise((resolve) => {
          gateEnteredResolve = resolve
        })
        const release = new Promise((resolve) => {
          gateResolve = resolve
        })
        return { entered, release }
      }
      let activeGate = null

      const fetcher = async (url, init) => {
        const isManifest = url.endsWith('native-plugins-manifest.json')
        if (isManifest) manifestFetches++
        else binaryFetches++

        if (mode === 'offline') {
          throw new Error('getaddrinfo ENOTFOUND')
        }
        if (mode === 'gated' && !isManifest && activeGate) {
          gateEnteredResolve?.()
          await new Promise((resolve, reject) => {
            const onAbort = () => {
              gateAborted = true
              reject(new DOMException('Aborted', 'AbortError'))
            }
            if (init?.signal?.aborted) {
              onAbort()
              return
            }
            init?.signal?.addEventListener('abort', onAbort, { once: true })
            activeGate.release.then(() => {
              init?.signal?.removeEventListener('abort', onAbort)
              resolve()
            })
          })
          return streamBytesResponse(validBridgeBytes, 10)
        }
        if (isManifest) {
          return jsonResponse(
            mode === 'forged-manifest' ? forgedBridgeManifest : validBridgeManifest,
          )
        }
        if (mode === 'tampered-binary') {
          return streamBytesResponse(Buffer.from('TAMPERED_REMOTE_BINARY_BYTES_12345'), 10)
        }
        return streamBytesResponse(validBridgeBytes, 10)
      }

      const native = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'win32',
        arch: 'x64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        fetcher,
        writeLog: () => {},
      })

      const results = []
      const progressByCall = new Map()
      const waiters = new Map()
      const waitCall = (callId) => {
        const existing = results.find((r) => r.callId === callId)
        if (existing) return Promise.resolve(existing)
        return new Promise((resolve) => waiters.set(callId, resolve))
      }
      const fakeHost = {
        protocolBridgeProgress(callId, percent) {
          const list = progressByCall.get(callId) ?? []
          list.push(percent)
          progressByCall.set(callId, list)
        },
        protocolBridgeResult(callId, answer) {
          const entry = { callId, answer }
          results.push(entry)
          const resolve = waiters.get(callId)
          if (resolve) {
            waiters.delete(callId)
            resolve(entry)
          }
        },
      }

      // Ignores unrelated HostToMain messages.
      assert.equal(
        native.handleEvent(fakeHost, { type: 'host:open-browser', callId: 1, url: 'https://x' }),
        false,
      )

      // 8a. Forged remote release manifest -> untrusted, never downloads binary, nothing installed.
      mode = 'forged-manifest'
      assert.equal(native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 10 }), true)
      const r10 = await waitCall(10)
      assert.equal(r10.answer.path, null)
      assert.equal(r10.answer.error.code, 'untrusted')
      assert.equal(binaryFetches, 0)

      // 8b. Tampered remote binary (SHA-256 mismatch) -> integrity error, never returns path.
      mode = 'tampered-binary'
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 11 })
      const r11 = await waitCall(11)
      assert.equal(r11.answer.path, null)
      assert.equal(r11.answer.error.code, 'integrity')

      // 8c. Offline failure -> network error.
      mode = 'offline'
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 12 })
      const r12 = await waitCall(12)
      assert.equal(r12.answer.path, null)
      assert.equal(r12.answer.error.code, 'network')

      // 8d. First-time valid install -> downloads once, emits monotonic 0..100 progress,
      //     persists enabled=false, caches signed manifest, and returns verified binary path.
      mode = 'valid'
      const binBeforeFirst = binaryFetches
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 13 })
      const r13 = await waitCall(13)
      assert.equal(r13.answer.error, null)
      assert.ok(r13.answer.path.endsWith(bridgeFile))
      assert.deepEqual(await readFile(r13.answer.path), validBridgeBytes)
      assert.equal(binaryFetches, binBeforeFirst + 1)
      const p13 = progressByCall.get(13) ?? []
      assert.ok(p13.length >= 2, `expected progress updates, got ${JSON.stringify(p13)}`)
      assert.equal(p13.at(-1), 100)
      for (let i = 1; i < p13.length; i++) {
        assert.ok(
          p13[i] > p13[i - 1],
          `progress must be strictly monotonic: ${JSON.stringify(p13)}`,
        )
      }

      // 8e. Valid cached install -> returns exact path with ZERO network and ZERO progress.
      const manifestBeforeCache = manifestFetches
      const binBeforeCache = binaryFetches
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 14 })
      const r14 = await waitCall(14)
      assert.equal(r14.answer.error, null)
      assert.equal(r14.answer.path, r13.answer.path)
      assert.equal(manifestFetches, manifestBeforeCache)
      assert.equal(binaryFetches, binBeforeCache)
      assert.equal(progressByCall.get(14), undefined)

      // 8f. Corrupt/tampered binary on disk -> auto-replaces with official verified binary.
      await writePreinstalledComponent(
        profile,
        PROTOCOL_BRIDGE_PLUGIN_ID,
        PROTOCOL_BRIDGE_VERSION,
        bridgeFile,
        Buffer.from('TAMPERED_ON_DISK_BYTES'),
        {
          sha256Override: sha256Hex(validBridgeBytes),
          signedManifest: validBridgeManifest,
        },
      )
      const binBeforeRepair = binaryFetches
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 15 })
      const r15 = await waitCall(15)
      assert.equal(r15.answer.error, null)
      assert.equal(r15.answer.path, r13.answer.path)
      assert.deepEqual(await readFile(r15.answer.path), validBridgeBytes)
      assert.equal(binaryFetches, binBeforeRepair + 1)

      // 8g. Outdated version + forged cached manifest -> auto-replaces with official pinned version.
      const oldBytes = Buffer.from('old-bridge-v0.0.1')
      await writePreinstalledComponent(
        profile,
        PROTOCOL_BRIDGE_PLUGIN_ID,
        '0.0.1',
        bridgeFile,
        oldBytes,
        {
          signedManifest: makeSignedReleaseManifest(deps, wrongPrivateKey, '0.9.0', [
            makeProtocolBridgeEntry(deps, {
              version: '0.0.1',
              platform: 'win32',
              arch: 'x64',
              bytes: oldBytes,
            }),
          ]),
        },
      )
      const binBeforeUpgrade = binaryFetches
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 155 })
      const r155 = await waitCall(155)
      assert.equal(r155.answer.error, null)
      assert.equal(r155.answer.path, r13.answer.path)
      assert.deepEqual(await readFile(r155.answer.path), validBridgeBytes)
      assert.equal(binaryFetches, binBeforeUpgrade + 1)

      // Remove pinned binary so concurrent test 8h also exercises fresh single-flight download.
      await rm(path.join(profile, 'native-plugins', PROTOCOL_BRIDGE_PLUGIN_ID), {
        recursive: true,
        force: true,
      })

      // 8h. Concurrent host:protocol-bridge calls share ONE download, both get progress & path.
      mode = 'gated'
      activeGate = resetGate()
      const binBeforeConcurrent = binaryFetches
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 16 })
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 17 })
      await activeGate.entered
      gateResolve()
      const [r16, r17] = await Promise.all([waitCall(16), waitCall(17)])
      assert.equal(r16.answer.error, null)
      assert.equal(r17.answer.error, null)
      assert.equal(r16.answer.path, r17.answer.path)
      assert.equal(
        binaryFetches,
        binBeforeConcurrent + 1,
        'concurrent calls must share one download',
      )
      assert.equal((progressByCall.get(16) ?? []).at(-1), 100)
      assert.equal((progressByCall.get(17) ?? []).at(-1), 100)

      // 8i. Cancelling an in-flight host:protocol-bridge install aborts download & settles callId.
      await rm(path.join(profile, 'native-plugins', PROTOCOL_BRIDGE_PLUGIN_ID), {
        recursive: true,
        force: true,
      })
      activeGate = resetGate()
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 18 })
      await activeGate.entered
      await native.cancelProviderBridgeInstall()
      const r18 = await waitCall(18)
      assert.equal(gateAborted, true)
      assert.equal(r18.answer.path, null)
      assert.equal(r18.answer.error.code, 'not_found')

      // 8j. Closing LiveNative during in-flight host:protocol-bridge settles immediately once,
      //     and calls after close settle immediately with not_found.
      activeGate = resetGate()
      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 19 })
      await activeGate.entered
      await native.close()
      const r19 = await waitCall(19)
      assert.equal(gateAborted, true)
      assert.equal(r19.answer.path, null)
      assert.equal(r19.answer.error.code, 'not_found')
      assert.equal(results.filter((r) => r.callId === 19).length, 1)

      native.handleEvent(fakeHost, { type: 'host:protocol-bridge', callId: 20 })
      const r20 = await waitCall(20)
      assert.equal(r20.answer.path, null)
      assert.equal(r20.answer.error.code, 'not_found')
    }

    // 9. ProviderBridgeService: read-only status, forged signature rejection, explicit signed
    //    install (0..1 progress, registry coexistence with RD, host:protocol-bridge handoff),
    //    install mutex with sharing without blocking sharing.stop(), and immediate cancel.
    {
      const profile = path.join(root, 'provider-bridge-service-profile')
      await mkdir(profile)
      const rdBytes = Buffer.from('verified-rd-coexist-v1.0.0')
      const rdManifest = makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, [
        makeRemoteDesktopEntry(deps, {
          version: '1.0.0',
          platform: 'win32',
          arch: 'x64',
          bytes: rdBytes,
        }),
      ])
      await writePreinstalledComponent(
        profile,
        REMOTE_DESKTOP_PLUGIN_ID,
        '1.0.0',
        'kettu-remote-desktop.exe',
        rdBytes,
        { signedManifest: rdManifest },
      )

      const bridgeBytes = Buffer.from('official-protocol-bridge-binary-v0.1.0-payload')
      const validBridgeEntry = makeProtocolBridgeEntry(deps, {
        platform: 'win32',
        arch: 'x64',
        bytes: bridgeBytes,
      })
      const validReleaseManifest = makeSignedReleaseManifest(deps, privateKey, '1.0.0', [
        validBridgeEntry,
      ])
      const forgedReleaseManifest = makeSignedReleaseManifest(deps, wrongPrivateKey, '1.0.0', [
        validBridgeEntry,
      ])

      let bridgeMode = 'forged'
      let releaseHang
      let hangStarted = new Promise((resolve) => {
        releaseHang = resolve
      })
      let hangAborted = false
      const fetcher = async (url, init) => {
        if (bridgeMode === 'hang') {
          releaseHang()
          return await new Promise((_resolve, reject) => {
            const onAbort = () => {
              hangAborted = true
              reject(new DOMException('Aborted', 'AbortError'))
            }
            if (init?.signal?.aborted) {
              onAbort()
              return
            }
            init?.signal?.addEventListener('abort', onAbort, { once: true })
          })
        }
        if (url.endsWith('native-plugins-manifest.json')) {
          return jsonResponse(
            bridgeMode === 'forged' ? forgedReleaseManifest : validReleaseManifest,
          )
        }
        return streamBytesResponse(bridgeBytes, 12)
      }

      const mockBridge = createMockBridge({ version: '1.0.0' })
      const native = new LiveNative(profile, createFakeSettings(deps), {
        platform: 'win32',
        arch: 'x64',
        appVersion: '1.0.0',
        keys: [trustedKey],
        fetcher,
        bridge: mockBridge.bridge,
        writeLog: () => {},
      })
      const sharingEmitted = []
      const bridgeEmitted = []
      const sharingService = new SharingService(createServiceCtx(profile, sharingEmitted), native)
      const bridgeService = new ProviderBridgeService(
        createServiceCtx(profile, bridgeEmitted),
        native,
      )

      // 9a. Initial status: missing bridge -> idle, zero network, strict request validation.
      let snap = assertNoLeaks(await bridgeService.handle(0, ++token, { action: 'status' }), [
        profile,
      ])
      assert.equal(snap.revision, 1)
      assert.equal(snap.supported, true)
      assert.equal(snap.installed, false)
      assert.equal(snap.version, PROTOCOL_BRIDGE_VERSION)
      assert.equal(snap.state, 'idle')
      assert.equal(snap.progress, undefined)
      assert.equal(snap.reason, undefined)

      await assert.rejects(() => bridgeService.handle(1, ++token, { action: 'status' }), {
        name: 'PreviewError',
        code: 'invalid_session_id',
      })
      await assert.rejects(
        () =>
          bridgeService.handle(0, ++token, {
            action: 'install',
            confirmed: false,
            revision: snap.revision,
          }),
        { name: 'PreviewError', code: 'invalid_request' },
      )
      await assert.rejects(
        () =>
          bridgeService.handle(0, ++token, {
            action: 'install',
            confirmed: true,
            revision: snap.revision,
            extra: 1,
          }),
        { name: 'PreviewError', code: 'unexpected_field' },
      )
      await assert.rejects(
        () =>
          bridgeService.handle(0, ++token, {
            action: 'install',
            confirmed: true,
            revision: 999,
          }),
        { name: 'PreviewError', code: 'conflict' },
      )

      // 9b. Forged manifest signature fails closed with signature_invalid via both `ensure` and `install`.
      bridgeMode = 'forged'
      snap = await bridgeService.handle(0, ++token, { action: 'ensure' })
      assert.equal(snap.state, 'failed')
      assert.equal(snap.installed, false)
      assert.equal(snap.reason, 'signature_invalid')

      // 9c. In-flight bridge install blocks sharing.install (mutex), never blocks sharing.stop(),
      //     and cancels cleanly back to idle without disturbing sharing.
      const router = new DataLaneRouter()
      const unbind = native.attach(router)
      const sharingReady = await sharingService.handle(0, ++token, { action: 'status' })
      const sharingStarted = await sharingService.handle(0, ++token, {
        action: 'start',
        confirmed: true,
        revision: sharingReady.revision,
      })
      assert.equal(sharingStarted.state, 'ready')

      bridgeMode = 'hang'
      const hangingInstall = bridgeService.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: snap.revision,
      })
      await hangStarted

      // Mutual exclusion with RD install, while sharing.stop() executes immediately.
      const sharingNow = await sharingService.handle(0, ++token, { action: 'status' })
      await assert.rejects(
        () =>
          sharingService.handle(0, ++token, {
            action: 'install',
            confirmed: true,
            revision: sharingNow.revision,
          }),
        { name: 'PreviewError', code: 'session_busy' },
      )
      const stoppedDuringBridgeInstall = await sharingService.handle(0, ++token, {
        action: 'stop',
      })
      assert.equal(stoppedDuringBridgeInstall.state, 'off')
      assert.equal(hangAborted, false, 'sharing.stop must not abort providerBridge install')

      const canceled = await bridgeService.handle(0, ++token, { action: 'cancel' })
      assert.equal(hangAborted, true, 'cancel must abort in-flight providerBridge install')
      assert.equal(canceled.state, 'idle')
      assert.equal(canceled.installed, false)
      const settledHang = await hangingInstall
      assert.equal(settledHang.state, 'idle')

      // 9d. Valid signed install emits 0..1 progress, transitions to ready, preserves RD in
      //     shared registry.json, and enables host:protocol-bridge to return verified binary path.
      bridgeMode = 'valid'
      bridgeEmitted.length = 0
      const installedBridge = await bridgeService.handle(0, ++token, {
        action: 'install',
        confirmed: true,
        revision: canceled.revision,
      })
      assert.equal(installedBridge.state, 'ready')
      assert.equal(installedBridge.installed, true)
      assert.equal(installedBridge.version, PROTOCOL_BRIDGE_VERSION)
      assert.equal(installedBridge.progress, undefined)
      assert.equal(installedBridge.reason, undefined)
      const installingPushes = bridgeEmitted.filter(
        (e) => e.id === 0 && e.data.state === 'installing',
      )
      assert.ok(installingPushes.length > 0, 'bridge install must emit installing progress pushes')
      for (const push of installingPushes) {
        assert.ok(
          typeof push.data.progress === 'number' &&
            push.data.progress >= 0 &&
            push.data.progress <= 1,
          `progress must be within 0..1, got ${push.data.progress}`,
        )
      }

      // Shared registry retains BOTH components with enabled=false.
      const sharedRegistry = JSON.parse(
        await readFile(path.join(profile, 'native-plugins', 'registry.json'), 'utf8'),
      )
      assert.equal(sharedRegistry.plugins[REMOTE_DESKTOP_PLUGIN_ID].installed, true)
      assert.equal(sharedRegistry.plugins[REMOTE_DESKTOP_PLUGIN_ID].enabled, false)
      assert.equal(sharedRegistry.plugins[PROTOCOL_BRIDGE_PLUGIN_ID].installed, true)
      assert.equal(sharedRegistry.plugins[PROTOCOL_BRIDGE_PLUGIN_ID].enabled, false)

      // Desktop sharing status remains intact and unaffected.
      const rdStillInstalled = await sharingService.handle(0, ++token, { action: 'status' })
      assert.equal(rdStillInstalled.installed, true)
      assert.equal(rdStillInstalled.enabled, false)

      // host:protocol-bridge now succeeds over the same cryptographic trust chain with zero network.
      bridgeMode = 'forged'
      const bridgeResults = []
      native.handleEvent(
        {
          protocolBridgeProgress() {
            throw new Error('unexpected progress')
          },
          protocolBridgeResult(callId, answer) {
            bridgeResults.push({ callId, answer })
          },
        },
        { type: 'host:protocol-bridge', callId: 99 },
      )
      await flushMicrotasks()
      assert.equal(bridgeResults.length, 1)
      assert.equal(bridgeResults[0].answer.error, null)
      assert.ok(
        typeof bridgeResults[0].answer.path === 'string' &&
          bridgeResults[0].answer.path.endsWith(protocolBridgeFile('win32')),
      )

      unbind()
      await bridgeService.close()
      await sharingService.close()
      await native.close()
    }
  } finally {
    if (prevDevBinEnv === undefined) delete process.env.KETTU_REMOTE_DESKTOP_BIN
    else process.env.KETTU_REMOTE_DESKTOP_BIN = prevDevBinEnv
    await rm(root, { recursive: true, force: true })
  }
}

function makeDynamicIslandEntry(
  deps,
  { version = '1.0.0', bytes = Buffer.from('mock-signed-island-binary-v1') } = {},
) {
  const binaryName = 'kettu-island'
  return {
    id: deps.DYNAMIC_ISLAND_PLUGIN_ID,
    name: 'Dynamic Island',
    version,
    publisher: '@kettu-labs',
    official: true,
    runtimeTier: 3,
    category: 'desktop',
    headless: false,
    platforms: ['darwin'],
    arches: ['arm64', 'x64'],
    binaryName,
    sizeBytes: bytes.byteLength,
    sha256: sha256Hex(bytes),
    urls: {
      mirror: `https://download.kettu.sh/native-plugins/island/v${version}/${binaryName}`,
      github: `https://github.com/KettuAI/plugins/releases/download/dynamic-island-v${version}/${binaryName}`,
    },
    minProtocolVersion: 1,
    maxProtocolVersion: 1,
    signingIdentity: 'KettuAI · Team 5PY8L3B2PV',
    license: 'AGPL-3.0',
    notarized: true,
  }
}

function createMockIslandHelper() {
  const received = []
  const stdoutListeners = []
  const stderrListeners = []
  const exitListeners = []
  let exited = false
  let killed = false

  const emitExit = (code = 0, signal = null) => {
    if (exited) return
    exited = true
    for (const listener of exitListeners) listener(code, signal)
  }

  return {
    received,
    get exited() {
      return exited
    },
    get killed() {
      return killed
    },
    emitStdout(msg) {
      const payload = Buffer.from(`${JSON.stringify(msg)}\n`, 'utf8')
      for (const listener of stdoutListeners) listener(payload)
    },
    crash() {
      emitExit(1, null)
    },
    process: {
      write(line) {
        const parsed = JSON.parse(line)
        received.push(parsed)
        if (parsed.type === 'quit') {
          setTimeout(() => emitExit(0, null), 5)
        }
      },
      unread: () => 0,
      onStdout: (listener) => stdoutListeners.push(listener),
      onStderr: (listener) => stderrListeners.push(listener),
      onExit: (listener) => exitListeners.push(listener),
      kill() {
        killed = true
        emitExit(null, 'SIGKILL')
      },
    },
  }
}

function createMockIslandAgentHost() {
  const liveActivityToggles = []
  const connectedChannels = []
  const methodsSeen = []

  return {
    liveActivityToggles,
    connectedChannels,
    methodsSeen,
    host: {
      setLiveActivityEnabled(enabled) {
        liveActivityToggles.push(enabled)
      },
      connect(channel, _device, events) {
        connectedChannels.push({ channel, events })
        channel.onMessage((raw) => {
          const msg = raw
          if (msg?.type !== 'request') return
          methodsSeen.push(msg.method)
          let result = []
          if (msg.method === 'agents.options') result = {}
          else if (msg.method === 'sessions.requests') result = []
          else if (msg.method === 'plugins.placed') result = []
          channel.send({ type: 'response', id: msg.id, result })
        })
        return `island-port-${connectedChannels.length}`
      },
    },
  }
}

async function verifyDynamicIslandAndLiveActivity(deps) {
  const { LiveNative, DYNAMIC_ISLAND_PLUGIN_ID, DEFAULT_SETTINGS, exportRawEd25519PublicKey } = deps

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-island-'))
  try {
    const { publicKey, privateKey } = generateKeyPairSync('ed25519')
    const rawPubKey = exportRawEd25519PublicKey(publicKey)
    const islandBytes = Buffer.from('signed-macos-dynamic-island-binary')
    const islandEntry = makeDynamicIslandEntry(deps, { version: '1.2.0', bytes: islandBytes })
    const channelManifest = makeSignedChannelManifest(deps, privateKey, DYNAMIC_ISLAND_PLUGIN_ID, [
      islandEntry,
    ])
    const releaseManifest = makeSignedReleaseManifest(deps, privateKey, '1.2.0', [islandEntry])

    const makeJsonRes = (obj, status = 200) => {
      const buf = Buffer.from(JSON.stringify(obj), 'utf8')
      return {
        ok: status >= 200 && status < 300,
        status,
        headers: { get: () => String(buf.byteLength) },
        text: async () => buf.toString('utf8'),
        arrayBuffer: async () => buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength),
      }
    }
    const makeBytesRes = (buf) => ({
      ok: true,
      status: 200,
      headers: { get: () => String(buf.byteLength) },
      text: async () => '',
      arrayBuffer: async () => buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength),
    })

    const fetcher = async (url) => {
      if (
        (url.includes('dynamic-island-latest') || url.includes(DYNAMIC_ISLAND_PLUGIN_ID)) &&
        url.endsWith('manifest.json')
      ) {
        return makeJsonRes(channelManifest)
      }
      if (url.includes('manifest.json')) {
        return makeJsonRes(releaseManifest)
      }
      if (url.includes('/kettu-island')) {
        return makeBytesRes(islandBytes)
      }
      return makeJsonRes({ error: 'not_found' }, 404)
    }

    // Part A: macOS platform runs Dynamic Island helper, handles style/attention/live-activity/restart/uninstall.
    {
      const profile = path.join(root, 'mac-profile')
      await mkdir(profile, { recursive: true })
      const settingsSnap = structuredClone(DEFAULT_SETTINGS)
      settingsSnap.cloud.enabled = true
      settingsSnap.notifications.island = false
      settingsSnap.notifications.islandStyle = 'auto'
      settingsSnap.notifications.turnEnded = true
      const settingPatches = []
      const fakeSettings = {
        snapshot: () => settingsSnap,
        locale: () => 'en',
        async applyExternalPatch(patch) {
          settingPatches.push(structuredClone(patch))
          if (patch?.notifications) {
            Object.assign(settingsSnap.notifications, patch.notifications)
          }
          return settingsSnap
        },
      }

      const helpers = []
      const stateHistory = []
      const liveActivities = []
      const mockHost = createMockIslandAgentHost()

      const native = new LiveNative(profile, fakeSettings, {
        platform: 'darwin',
        arch: 'arm64',
        appVersion: '1.2.0',
        fetcher,
        keys: [rawPubKey],
        islandSpawn: async (resolveBinary) => {
          const binPath = resolveBinary()
          assert.ok(binPath && binPath.includes(DYNAMIC_ISLAND_PLUGIN_ID))
          const helper = createMockIslandHelper()
          helpers.push(helper)
          return helper.process
        },
        onIslandStateChange: (state) => stateHistory.push(state),
        onLiveActivity: (activity) => liveActivities.push(activity),
      })

      assert.equal(helpers.length, 0, 'constructor must perform zero helper spawns')
      const unbindHost = native.bindHost(mockHost.host)
      await new Promise((resolve) => setTimeout(resolve, 25))
      assert.equal(helpers.length, 0, 'uninstalled Dynamic Island must not spawn helper')

      // Install & enable Dynamic Island via ClientNativePluginHost driver.
      const installed = await native.installNativePlugin(DYNAMIC_ISLAND_PLUGIN_ID)
      assert.equal(installed.installState, 'installed')
      const enabled = await native.setNativePluginEnabled(DYNAMIC_ISLAND_PLUGIN_ID, true)
      assert.equal(enabled.enabled, true)

      // Driver sync updates settings.notifications.island and spawns helper.
      await new Promise((resolve) => setTimeout(resolve, 25))
      assert.equal(settingsSnap.notifications.island, true)
      assert.equal(helpers.length, 1, 'enabling Dynamic Island on macOS must spawn helper')

      const helper1 = helpers[0]
      const hello = helper1.received.find((m) => m.type === 'hello')
      assert.ok(hello, 'IslandBridge must send hello handshake')
      assert.equal(hello.style, 'auto')

      // Helper answers ready -> state transitions to running and sends initial view.
      helper1.emitStdout({ type: 'ready', protocol: hello.protocol, version: '1.2.0' })
      await new Promise((resolve) => setTimeout(resolve, 25))
      assert.deepEqual(native.islandState(), { state: 'running' })
      assert.ok(helper1.received.some((m) => m.type === 'view'))
      assert.ok(mockHost.connectedChannels.length >= 1, 'IslandBridge must connect local AgentHost')

      // Changing islandStyle pushes live `{ type: 'style', style: 'pill' }` to helper.
      settingsSnap.notifications.islandStyle = 'pill'
      native.notifyIslandSettingsChanged()
      assert.ok(
        helper1.received.some((m) => m.type === 'style' && m.style === 'pill'),
        'islandStyle change must push style update to running helper',
      )

      // Non-task host:attention is taken over by Dynamic Island and pops on helper.
      const tookOver = native.handleIslandAttention({
        type: 'host:attention',
        kind: 'turn-ended',
        sessionId: 'sess-1',
        title: 'Build finished',
        body: 'All tests green',
      })
      assert.equal(tookOver, true, 'running macOS Dynamic Island must take over session attention')
      assert.ok(
        helper1.received.some((m) => m.type === 'pop' && m.kind === 'turn-ended'),
        'running helper must receive pop payload for session attention',
      )

      // Workflow task attention is NOT suppressed by island.shows().
      const taskTookOver = native.handleIslandAttention({
        type: 'host:attention',
        kind: 'turn-ended',
        taskId: 'task-1',
        title: 'Workflow done',
        body: 'Done',
      })
      assert.equal(taskTookOver, false)

      // host:live-activity snapshots are forwarded to subscribers and cached.
      const subActivities = []
      const unsubActivity = native.subscribeLiveActivity((act) => subActivities.push(act))
      const sampleActivity = {
        running: [],
        recent: [],
        waitingCount: 0,
        runningCount: 1,
        updatedAt: Date.now(),
      }
      const handledActivity = native.handleEvent(
        {
          protocolBridgeProgress() {},
          protocolBridgeResult() {},
        },
        { type: 'host:live-activity', activity: sampleActivity },
      )
      assert.equal(handledActivity, true)
      assert.equal(liveActivities.length, 1)
      assert.equal(subActivities.length, 1)
      assert.deepEqual(native.latestLiveActivity(), sampleActivity)
      unsubActivity()

      // Restart cleanly quits old helper and spawns a fresh one.
      await native.restartNativePlugin(DYNAMIC_ISLAND_PLUGIN_ID)
      await new Promise((resolve) => setTimeout(resolve, 25))
      assert.equal(helper1.exited, true)
      assert.equal(helpers.length, 2)
      helpers[1].emitStdout({ type: 'ready', protocol: hello.protocol, version: '1.2.0' })
      await new Promise((resolve) => setTimeout(resolve, 15))
      assert.deepEqual(native.islandState(), { state: 'running' })

      // Uninstall stops helper and resets notifications.island to false.
      const removed = await native.uninstallNativePlugin(DYNAMIC_ISLAND_PLUGIN_ID)
      assert.equal(removed.installState, 'not-installed')
      await new Promise((resolve) => setTimeout(resolve, 25))
      assert.equal(helpers[1].exited, true)
      assert.deepEqual(native.islandState(), { state: 'off' })
      assert.equal(settingsSnap.notifications.island, false)

      unbindHost()
      await native.close()
      assert.ok(
        stateHistory.some((s) => s.state === 'running'),
        'state callback must observe running state',
      )
      const snapshotPath = path.join(profile, 'state', 'island-snapshot.json')
      assert.equal(existsSync(snapshotPath), true, 'close must flush offline island snapshot')
      const offlineSnapshot = JSON.parse(await readFile(snapshotPath, 'utf8'))
      assert.equal(offlineSnapshot.hosts[0].online, false)
    }

    // Part B: Windows platform stays strictly isolated (no island helper spawn, attention not suppressed,
    // while live-activity demand still toggles dynamically on remote/subscribers).
    {
      const profile = path.join(root, 'win-profile')
      await mkdir(profile, { recursive: true })
      const settingsSnap = structuredClone(DEFAULT_SETTINGS)
      settingsSnap.remote.enabled = false
      settingsSnap.notifications.island = true
      const fakeSettings = {
        snapshot: () => settingsSnap,
        locale: () => 'en',
      }
      let spawnCount = 0
      const mockHost = createMockIslandAgentHost()
      const native = new LiveNative(profile, fakeSettings, {
        platform: 'win32',
        arch: 'x64',
        appVersion: '1.2.0',
        islandSnapshot: null,
        islandSpawn: async () => {
          spawnCount += 1
          return null
        },
      })

      assert.equal(native.shouldEnableLiveActivity(), false)
      const unbindHost = native.bindHost(mockHost.host)
      await new Promise((resolve) => setTimeout(resolve, 20))
      assert.equal(spawnCount, 0, 'Windows must never spawn Dynamic Island helper')
      assert.deepEqual(native.islandState(), { state: 'off' })
      assert.equal(
        native.handleIslandAttention({
          type: 'host:attention',
          kind: 'turn-ended',
          sessionId: 'sess-win',
          title: 'Done',
          body: 'Win',
        }),
        false,
        'Windows must never suppress desktop notifications via Dynamic Island',
      )

      // Subscribing to live-activity or enabling remote toggles AgentHost live-activity on demand.
      const unsub = native.subscribeLiveActivity(() => {})
      assert.equal(native.shouldEnableLiveActivity(), true)
      assert.equal(mockHost.liveActivityToggles.at(-1), true)
      unsub()
      assert.equal(native.shouldEnableLiveActivity(), false)
      assert.equal(mockHost.liveActivityToggles.at(-1), false)

      settingsSnap.remote.enabled = true
      native.notifyIslandSettingsChanged()
      assert.equal(native.shouldEnableLiveActivity(), true)
      assert.equal(mockHost.liveActivityToggles.at(-1), true)

      unbindHost()
      await native.close()
    }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const toImportPath = (filePath) => JSON.stringify(filePath.replace(/\\/g, '/'))

  const { module } = await runnerImport('\0virtual:live-native-entry', {
    resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
    plugins: [
      {
        name: 'kettu-test-live-native-entry',
        resolveId(source) {
          return source === '\0virtual:live-native-entry' ? source : null
        },
        load(id) {
          if (id !== '\0virtual:live-native-entry') return null
          return [
            `export { LiveNative, SharingService, ProviderBridgeService } from ${toImportPath(path.join(previewDir, 'live-native.ts'))}`,
            `export { DataLaneRouter } from ${toImportPath(path.join(repoRoot, 'src/remote-host/data-lane.ts'))}`,
            `export { channelManifestSigningBytes, exportRawEd25519PublicKey, signReleaseManifest } from ${toImportPath(path.join(repoRoot, 'src/host-services/native-plugins/manifest.ts'))}`,
            `export { updateFileMessage } from ${toImportPath(path.join(repoRoot, 'src/host-services/update-sources.ts'))}`,
            `export { PROTOCOL_BRIDGE_VERSION } from ${toImportPath(path.join(repoRoot, 'src/host-services/native-plugins/protocol-bridge.ts'))}`,
            `export { DYNAMIC_ISLAND_PLUGIN_ID, REMOTE_DESKTOP_PLUGIN_ID, PROTOCOL_BRIDGE_PLUGIN_ID } from '@shared/native-plugins'`,
            `export { protocolBridgeFile } from '@shared/protocol-bridge'`,
            `export { REMOTE_DESKTOP_CONTROL_CHANNEL, REMOTE_DESKTOP_IPC_PROTOCOL_VERSION } from '@shared/remote-desktop'`,
            `export { DEFAULT_SETTINGS } from '@shared/settings'`,
          ].join('\n')
        },
      },
    ],
    logLevel: 'silent',
  })
  await verifyLiveNative(module)
  await verifyDynamicIslandAndLiveActivity(module)
  console.log('Live native & Dynamic Island checks passed.')
}
