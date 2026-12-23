// Standalone end-to-end verification of `MarketNativeExtensions` using real `LiveNative`,
// `ClientNativePluginHost`, `RemoteDesktopHostService`, and Ed25519 signed manifests with
// mocked HTTP fetcher, mocked `RemoteDesktopPluginBridge`, and mocked `AgentHost` port
// (zero real network, zero real subprocesses, zero real user credentials).
// Run with `node native/desktop/preview/live-market-nativeext.test.mjs`.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { createHash, generateKeyPairSync, sign as cryptoSign } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANARY_SECRET_PATH = '/Users/secret-owner/private-workspace'

function sha256Hex(bytes) {
  return createHash('sha256').update(bytes).digest('hex')
}

function makeSignedChannelManifest(deps, privateKey, pluginId, releases) {
  const unsigned = {
    schemaVersion: 2,
    pluginId,
    releasedAt: '2026-12-20T00:00:00.000Z',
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
      releasedAt: '2026-12-20T00:00:00.000Z',
      plugins,
    },
    privateKey,
  )
}

function makeRemoteDesktopEntry(
  deps,
  { version = '1.0.0', bytes = Buffer.from('signed-rd-v1'), releaseNotes } = {},
) {
  const binaryName = 'kettu-remote-desktop'
  return {
    id: deps.REMOTE_DESKTOP_PLUGIN_ID,
    name: 'Remote Desktop',
    version,
    publisher: '@kettu-labs',
    official: true,
    runtimeTier: 3,
    category: 'desktop',
    headless: false,
    streamBus: true,
    permissions: ['remote.hosts', 'remote.stream', 'desktop.control'],
    platforms: ['darwin'],
    arches: ['arm64'],
    binaryName,
    sizeBytes: bytes.byteLength,
    sha256: sha256Hex(bytes),
    urls: {
      mirror: `https://download.kettu.sh/native-plugins/rd/v${version}/${binaryName}`,
      github: `https://github.com/KettuAI/plugins/releases/download/rd-v${version}/${binaryName}`,
    },
    minProtocolVersion: deps.REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
    maxProtocolVersion: deps.REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
    signingIdentity: 'KettuAI · Team 5PY8L3B2PV',
    license: 'AGPL-3.0',
    notarized: true,
    ...(releaseNotes ? { releaseNotes } : {}),
  }
}

function makeDynamicIslandEntry(
  deps,
  { version = '1.0.0', bytes = Buffer.from('signed-island-v1') } = {},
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
    arches: ['arm64'],
    binaryName,
    sizeBytes: bytes.byteLength,
    sha256: sha256Hex(bytes),
    urls: {
      mirror: `https://download.kettu.sh/native-plugins/island/v${version}/${binaryName}`,
      github: `https://github.com/KettuAI/plugins/releases/download/island-v${version}/${binaryName}`,
    },
    minProtocolVersion: 1,
    maxProtocolVersion: 1,
    signingIdentity: 'KettuAI · Team 5PY8L3B2PV',
    license: 'AGPL-3.0',
    notarized: true,
  }
}

function makeProtocolBridgeEntry(
  deps,
  { version = deps.PROTOCOL_BRIDGE_VERSION, bytes = Buffer.from('signed-bridge-v1') } = {},
) {
  const binaryName = deps.protocolBridgeFile('darwin')
  return {
    id: deps.PROTOCOL_BRIDGE_PLUGIN_ID,
    name: 'Protocol converter',
    version,
    publisher: '@kettu-labs',
    official: true,
    runtimeTier: 3,
    category: 'automation',
    headless: true,
    platforms: ['darwin'],
    arches: ['arm64'],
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

function bytesResponse(bytes) {
  return {
    ok: true,
    status: 200,
    async text() {
      return Buffer.from(bytes).toString('utf8')
    },
    async arrayBuffer() {
      return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
    },
  }
}

function assertNoWireLeaks(payload, profileDir, label) {
  const text = JSON.stringify(payload)
  assert.equal(text.includes(profileDir), false, `profile path leaked in ${label}`)
  assert.equal(text.includes(CANARY_SECRET_PATH), false, `raw projectPath leaked in ${label}`)
  assert.equal(text.includes('https://download.kettu.sh'), false, `download URL leaked in ${label}`)
  assert.equal(text.includes('https://github.com/KettuAI'), false, `github URL leaked in ${label}`)
  assert.equal(text.includes('installedPath'), false, `installedPath key leaked in ${label}`)
}

function createMockBridge({ screenRecording = false, accessibility = true } = {}) {
  const events = new EventEmitter()
  let runState = { state: 'off' }
  let state = {
    version: '1.0.0',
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
  return {
    setPermissions(next) {
      state = { ...state, permissions: { ...next } }
      events.emit('state', structuredClone(state))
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
        runState = { state: 'running' }
        events.emit('runState', runState)
        return structuredClone(state)
      },
      async probe() {
        events.emit('state', structuredClone(state))
        return structuredClone(state)
      },
      async requestPermission(permission) {
        state = { ...state, permissions: { ...state.permissions, [permission]: true } }
        events.emit('state', structuredClone(state))
        return structuredClone(state)
      },
      async openViewerStreams() {
        return {
          close: () => {},
          sendControl: () => {},
          onControl: () => () => {},
          onVideoBytes: () => () => {},
          onClose: () => () => {},
        }
      },
      async disconnectAll() {},
      async stop() {
        runState = { state: 'off' }
        events.emit('runState', runState)
      },
    },
  }
}

function createFakeSettings(deps) {
  const snap = structuredClone(deps.DEFAULT_SETTINGS)
  snap.cloud.enabled = true
  snap.updates.source = 'auto'
  snap.notifications.updates = true
  snap.notifications.planLimits = false
  snap.notifications.islandStyle = 'auto'
  const patches = []
  return {
    patches,
    snapshot() {
      return snap
    },
    async applyExternalPatch(rawPatch) {
      patches.push(structuredClone(rawPatch))
      if (rawPatch?.notifications) {
        if (typeof rawPatch.notifications.updates === 'boolean') {
          snap.notifications.updates = rawPatch.notifications.updates
        }
        if (typeof rawPatch.notifications.planLimits === 'boolean') {
          snap.notifications.planLimits = rawPatch.notifications.planLimits
        }
        if (
          rawPatch.notifications.islandStyle === 'auto' ||
          rawPatch.notifications.islandStyle === 'notch' ||
          rawPatch.notifications.islandStyle === 'pill'
        ) {
          snap.notifications.islandStyle = rawPatch.notifications.islandStyle
        }
      }
      return snap
    },
  }
}

export async function verifyMarketNativeExtensions(deps) {
  const {
    MarketNativeExtensions,
    isNativeExtAction,
    LiveNative,
    REMOTE_DESKTOP_PLUGIN_ID,
    PROTOCOL_BRIDGE_PLUGIN_ID,
    DYNAMIC_ISLAND_PLUGIN_ID,
    REMOVED_PLUGIN_METHODS,
  } = deps

  // 1. Action matcher isolates `nativeext.*` namespace cleanly.
  assert.equal(isNativeExtAction({ action: 'nativeext.overview' }), true)
  assert.equal(isNativeExtAction({ action: 'nativeext.install', pluginId: 'a' }), true)
  assert.equal(isNativeExtAction({ action: 'overview' }), false)
  assert.equal(isNativeExtAction({ action: 'market.plugins' }), false)
  assert.equal(isNativeExtAction(null), false)

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-nativeext-test-'))
  try {
    const profile = path.join(root, 'profile')
    const emitted = []
    const rpcCalls = []
    const removedSet = new Set(REMOVED_PLUGIN_METHODS)

    let ownPluginsResponse = {
      plugins: [
        {
          id: 'linear-helper@anthropic-official',
          harness: 'claude-code',
          agentId: 'claude-code',
          version: '1.4.2',
          scope: 'project',
          enabled: true,
          projectPath: `${CANARY_SECRET_PATH}/my-repo`,
        },
        {
          id: 'codex-lint@local-tools',
          harness: 'codex',
          agentId: 'codex',
          version: '0.3.0',
          scope: 'user',
          enabled: false,
          projectPath: null,
        },
      ],
      errors: [{ agentId: 'codex', message: 'Codex local marketplace took too long' }],
    }

    const ctx = {
      profile,
      locale: () => 'en',
      cloud: () => true,
      emit(id, data) {
        assertNoWireLeaks(data, profile, 'emit')
        emitted.push({ id, data })
      },
      port: {
        async request(method, params) {
          assert.equal(
            removedSet.has(method),
            false,
            `Must never call removed host method: ${method}`,
          )
          rpcCalls.push([method, params])
          if (method === 'market.ownPlugins') {
            return structuredClone(ownPluginsResponse)
          }
          if (method === 'agents.list') {
            return [
              { id: 'claude-code', name: 'Claude Code' },
              { id: 'codex', name: 'Codex CLI' },
            ]
          }
          throw new Error(`Unexpected RPC: ${method}`)
        },
      },
    }

    // 2. Remote / unbound mode (`native === undefined`): ownPlugins still lists read-only,
    // while Tier 3 local operations fail closed with `operation_restricted`.
    {
      const remoteExt = new MarketNativeExtensions(ctx, undefined, undefined)
      const ov = await remoteExt.handle(0, 1, { action: 'nativeext.overview' })
      assertNoWireLeaks(ov, profile, 'remote overview')
      assert.equal(ov.action, 'nativeext.overview')
      assert.equal(ov.localAvailable, false)
      assert.deepEqual(ov.nativePlugins, [])
      assert.equal(ov.ownPlugins.length, 2)
      assert.equal(ov.ownPlugins[0].name, 'linear-helper')
      assert.equal(ov.ownPlugins[0].marketplace, 'anthropic-official')
      assert.equal(ov.ownPlugins[0].agentName, 'Claude Code')
      assert.equal(ov.ownPlugins[0].projectLabel, 'my-repo')
      assert.equal(ov.ownPlugins[1].agentName, 'Codex CLI')
      assert.equal(ov.ownPluginErrors.length, 1)

      rpcCalls.length = 0
      const refreshed = await remoteExt.handle(0, 2, { action: 'nativeext.refreshOwn' })
      assert.deepEqual(rpcCalls[0], ['market.ownPlugins', { refresh: true }])
      assert.equal(refreshed.ownPlugins.length, 2)

      await assert.rejects(
        () =>
          remoteExt.handle(0, 3, {
            action: 'nativeext.install',
            pluginId: REMOTE_DESKTOP_PLUGIN_ID,
            confirmed: true,
          }),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        () =>
          remoteExt.handle(0, 4, {
            action: 'nativeext.detail',
            pluginId: REMOTE_DESKTOP_PLUGIN_ID,
          }),
        { code: 'operation_restricted' },
      )
      await remoteExt.close()
    }

    // 3. Full local Tier 3 lifecycle backed by real LiveNative + ClientNativePluginHost.
    const { publicKey, privateKey } = generateKeyPairSync('ed25519')
    const rawPubKey = deps.exportRawEd25519PublicKey(publicKey)
    const appVersion = '1.2.3'

    const rdV1Bytes = Buffer.from('signed-remote-desktop-binary-v1')
    const rdV2Bytes = Buffer.from('signed-remote-desktop-binary-v2-longer')
    const islandV1Bytes = Buffer.from('signed-dynamic-island-binary-v1')
    const bridgeV1Bytes = Buffer.from('signed-protocol-bridge-binary-v1')

    const rdV1 = makeRemoteDesktopEntry(deps, { version: '1.0.0', bytes: rdV1Bytes })
    const rdV2 = makeRemoteDesktopEntry(deps, {
      version: '1.1.0',
      bytes: rdV2Bytes,
      releaseNotes: { en: 'Faster capture pipeline', 'zh-CN': '更快的画面采集管线' },
    })
    const islandV1 = makeDynamicIslandEntry(deps, { version: '1.0.0', bytes: islandV1Bytes })
    const bridgeV1 = makeProtocolBridgeEntry(deps, { bytes: bridgeV1Bytes })

    let rdChannelReleases = [rdV1]
    const fetchedUrls = []

    const fetcher = async (url) => {
      fetchedUrls.push(url)
      if (
        (url.includes(REMOTE_DESKTOP_PLUGIN_ID) || url.includes('remote-desktop-latest')) &&
        url.endsWith('manifest.json')
      ) {
        return jsonResponse(
          makeSignedChannelManifest(deps, privateKey, REMOTE_DESKTOP_PLUGIN_ID, rdChannelReleases),
        )
      }
      if (
        (url.includes(DYNAMIC_ISLAND_PLUGIN_ID) || url.includes('dynamic-island-latest')) &&
        url.endsWith('manifest.json')
      ) {
        return jsonResponse(
          makeSignedChannelManifest(deps, privateKey, DYNAMIC_ISLAND_PLUGIN_ID, [islandV1]),
        )
      }
      if (url.includes('native-plugins-manifest.json')) {
        return jsonResponse(
          makeSignedReleaseManifest(deps, privateKey, appVersion, [rdV1, islandV1, bridgeV1]),
        )
      }
      if (url.includes('/v1.1.0/kettu-remote-desktop')) return bytesResponse(rdV2Bytes)
      if (url.includes('/v1.0.0/kettu-remote-desktop')) return bytesResponse(rdV1Bytes)
      if (url.includes('/v1.0.0/kettu-island')) return bytesResponse(islandV1Bytes)
      if (url.includes(deps.protocolBridgeFile('darwin'))) return bytesResponse(bridgeV1Bytes)
      return jsonResponse({ error: 'not_found' }, 404)
    }

    const fakeSettings = createFakeSettings(deps)
    const mockBridge = createMockBridge({ screenRecording: false, accessibility: true })
    let islandRunState = { state: 'off' }
    const mockIslandDriver = {
      id: DYNAMIC_ISLAND_PLUGIN_ID,
      async sync(state) {
        islandRunState = state.installed && state.enabled ? { state: 'running' } : { state: 'off' }
      },
      async restart(state) {
        islandRunState = state.installed && state.enabled ? { state: 'running' } : { state: 'off' }
      },
      async stop() {
        islandRunState = { state: 'off' }
      },
      getRunState() {
        return islandRunState
      },
    }

    const native = new LiveNative(profile, fakeSettings, {
      platform: 'darwin',
      arch: 'arm64',
      appVersion,
      keys: [rawPubKey],
      fetcher,
      bridge: mockBridge.bridge,
      drivers: [mockIslandDriver],
      hostName: () => 'Studio Mac',
      writeLog: () => {},
    })

    const ext = new MarketNativeExtensions(ctx, fakeSettings, native)

    // 3a. Strict validation checks.
    await assert.rejects(() => ext.handle(0, 10, { action: 'market.plugins' }), {
      code: 'invalid_request',
    })
    await assert.rejects(
      () =>
        ext.handle(0, 11, {
          action: 'nativeext.overview',
          extraField: true,
        }),
      { code: 'unexpected_field' },
    )
    await assert.rejects(
      () =>
        ext.handle(0, 12, {
          action: 'nativeext.install',
          pluginId: REMOTE_DESKTOP_PLUGIN_ID,
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        ext.handle(0, 13, {
          action: 'nativeext.uninstall',
          pluginId: REMOTE_DESKTOP_PLUGIN_ID,
          confirmed: false,
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        ext.handle(0, 14, {
          action: 'nativeext.detail',
          pluginId: '../escape',
        }),
      { code: 'invalid_request' },
    )

    // 3b. Overview reads local Tier 3 catalog with zero network calls.
    fetchedUrls.length = 0
    const ov = await ext.handle(0, 20, { action: 'nativeext.overview' })
    assertNoWireLeaks(ov, profile, 'local overview')
    assert.equal(fetchedUrls.length, 0, 'overview must not fetch remote manifests')
    assert.equal(ov.localAvailable, true)
    assert.equal(ov.hostName, 'Studio Mac')
    assert.equal(ov.platform, 'darwin')
    const ids = ov.nativePlugins.map((p) => p.id)
    assert.ok(ids.includes(REMOTE_DESKTOP_PLUGIN_ID))
    assert.ok(ids.includes(DYNAMIC_ISLAND_PLUGIN_ID))
    assert.ok(ids.includes(PROTOCOL_BRIDGE_PLUGIN_ID))

    const rdInitial = ov.nativePlugins.find((p) => p.id === REMOTE_DESKTOP_PLUGIN_ID)
    assert.equal(rdInitial.installState, 'not-installed')
    assert.equal(rdInitial.sharesScreen, true)
    assert.equal(rdInitial.onDemand, false)

    const bridgeInitial = ov.nativePlugins.find((p) => p.id === PROTOCOL_BRIDGE_PLUGIN_ID)
    assert.equal(bridgeInitial.onDemand, true)

    // 3c. Install Remote Desktop with confirmation -> signed verify -> installed, enabled=false.
    emitted.length = 0
    const installedRd = await ext.handle(0, 21, {
      action: 'nativeext.install',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
      confirmed: true,
    })
    assertNoWireLeaks(installedRd, profile, 'install rd')
    assert.equal(installedRd.action, 'nativeext.install')
    assert.equal(installedRd.plugin.installState, 'installed')
    assert.equal(installedRd.plugin.installedVersion, '1.0.0')
    assert.equal(installedRd.plugin.enabled, false)
    assert.equal(installedRd.plugin.permissions.sha256Verified, true)
    assert.ok(
      emitted.some((e) => e.data?.event === 'nativeext.changed'),
      'expected live nativeext.changed push during install',
    )

    // 3d. Detail + macOS permission probe & request.
    const rdDetail = await ext.handle(0, 22, {
      action: 'nativeext.detail',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
    })
    assertNoWireLeaks(rdDetail, profile, 'detail rd')
    assert.equal(rdDetail.missing, false)
    assert.equal(rdDetail.remoteDesktopPermissions.screenRecording, false)
    assert.equal(rdDetail.remoteDesktopPermissions.accessibility, true)

    const permGranted = await ext.handle(0, 23, {
      action: 'nativeext.requestPermission',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
      permission: 'screenRecording',
    })
    assert.equal(permGranted.remoteDesktopPermissions.screenRecording, true)
    assert.equal(permGranted.remoteDesktopPermissions.permissionsReady, true)

    // 3e. Toggle enabled & restart Remote Desktop.
    const enabledRd = await ext.handle(0, 24, {
      action: 'nativeext.setEnabled',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
      enabled: true,
    })
    assert.equal(enabledRd.plugin.enabled, true)

    const restartedRd = await ext.handle(0, 25, {
      action: 'nativeext.restart',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
    })
    assert.equal(restartedRd.plugin.enabled, true)

    // 3f. Check for updates -> detects v1.1.0 -> defer/cancel -> update -> rollback.
    rdChannelReleases = [rdV2, rdV1]
    const checked = await ext.handle(0, 26, {
      action: 'nativeext.checkUpdates',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
    })
    assertNoWireLeaks(checked, profile, 'checkUpdates')
    assert.equal(checked.plugin.updateAvailable, true)
    assert.equal(checked.plugin.latestVersion, '1.1.0')
    assert.equal(checked.plugin.updateNotes, 'Faster capture pipeline')

    // Update v1.0.0 -> v1.1.0 in place.
    const updatedRd = await ext.handle(0, 27, {
      action: 'nativeext.update',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
    })
    assertNoWireLeaks(updatedRd, profile, 'update rd')
    assert.equal(updatedRd.needsSessionGuard, false)
    assert.equal(updatedRd.plugin.installedVersion, '1.1.0')
    assert.equal(updatedRd.plugin.previousVersion, '1.0.0')
    assert.equal(updatedRd.plugin.updateAvailable, false)

    // Roll back v1.1.0 -> v1.0.0.
    const rolledRd = await ext.handle(0, 28, {
      action: 'nativeext.rollback',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
    })
    assertNoWireLeaks(rolledRd, profile, 'rollback rd')
    assert.equal(rolledRd.plugin.installedVersion, '1.0.0')
    assert.equal(rolledRd.plugin.rolledBack, true)

    // 3g. Uninstall Remote Desktop.
    const removedRd = await ext.handle(0, 29, {
      action: 'nativeext.uninstall',
      pluginId: REMOTE_DESKTOP_PLUGIN_ID,
      confirmed: true,
    })
    assertNoWireLeaks(removedRd, profile, 'uninstall rd')
    assert.equal(removedRd.plugin.installState, 'not-installed')
    assert.equal(removedRd.plugin.enabled, false)

    // 3h. Protocol converter (on-demand): install succeeds, toggle/restart rejected, uninstall works.
    const installedBridge = await ext.handle(0, 30, {
      action: 'nativeext.install',
      pluginId: PROTOCOL_BRIDGE_PLUGIN_ID,
      confirmed: true,
    })
    assert.equal(installedBridge.plugin.installState, 'installed')
    assert.equal(installedBridge.plugin.onDemand, true)
    assert.equal(installedBridge.plugin.enabled, false)

    await assert.rejects(
      () =>
        ext.handle(0, 31, {
          action: 'nativeext.setEnabled',
          pluginId: PROTOCOL_BRIDGE_PLUGIN_ID,
          enabled: true,
        }),
      { code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        ext.handle(0, 32, {
          action: 'nativeext.restart',
          pluginId: PROTOCOL_BRIDGE_PLUGIN_ID,
        }),
      { code: 'operation_restricted' },
    )

    const removedBridge = await ext.handle(0, 33, {
      action: 'nativeext.uninstall',
      pluginId: PROTOCOL_BRIDGE_PLUGIN_ID,
      confirmed: true,
    })
    assert.equal(removedBridge.plugin.installState, 'not-installed')

    // 3i. Dynamic Island settings patch via LiveSettings.applyExternalPatch (requires installed).
    await assert.rejects(
      () =>
        ext.handle(0, 34, {
          action: 'nativeext.updateSettings',
          pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
          planLimits: true,
        }),
      { code: 'not_found' },
    )
    const installedIsland = await ext.handle(0, 35, {
      action: 'nativeext.install',
      pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
      confirmed: true,
    })
    assert.equal(installedIsland.plugin.installState, 'installed')
    const patchedSettings = await ext.handle(0, 36, {
      action: 'nativeext.updateSettings',
      pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
      updates: false,
      planLimits: true,
      islandStyle: 'pill',
    })
    assert.equal(patchedSettings.settings.updatesAlerts, false)
    assert.equal(patchedSettings.settings.planLimitsAlerts, true)
    assert.equal(patchedSettings.settings.islandStyle, 'pill')
    assert.equal(patchedSettings.settings.writable.islandStyle, true)
    assert.deepEqual(fakeSettings.patches[0], {
      notifications: { updates: false, planLimits: true, islandStyle: 'pill' },
    })

    await assert.rejects(
      () =>
        ext.handle(0, 360, {
          action: 'nativeext.updateSettings',
          pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
          islandStyle: 'floating',
        }),
      { code: 'invalid_request' },
    )

    // 3i-2. Recall enforcement: applying a recall stops the plugin and blocks re-enabling
    // until explicit `acceptRecall` is passed.
    await native.applyNativePluginRecalls({
      version: 1,
      updatedAt: Date.now(),
      recalls: [
        {
          id: 'recall-island-001',
          listingId: DYNAMIC_ISLAND_PLUGIN_ID,
          reason: {
            en: 'A test security advisory affects this version.',
            'zh-CN': '测试安全通告影响了此版本。',
          },
          advice: {
            en: 'Uninstall or wait for a patched build.',
            'zh-CN': '建议卸载或等待修复版本。',
          },
          recalledAt: 1_760_000_000_000,
        },
      ],
    })
    const recalledDetail = await ext.handle(0, 37, {
      action: 'nativeext.detail',
      pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
    })
    assert.equal(recalledDetail.plugin.enabled, false)
    assert.equal(recalledDetail.plugin.recall.id, 'recall-island-001')
    assert.equal(recalledDetail.plugin.recall.stopped, true)
    assert.equal(
      recalledDetail.plugin.recall.reason,
      'A test security advisory affects this version.',
    )

    // Turning on without acceptRecall fails closed.
    await assert.rejects(
      () =>
        ext.handle(0, 38, {
          action: 'nativeext.setEnabled',
          pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
          enabled: true,
        }),
      { code: 'operation_restricted' },
    )

    // Turning on with matching acceptRecall succeeds and clears stopped.
    const reenabledRecalled = await ext.handle(0, 39, {
      action: 'nativeext.setEnabled',
      pluginId: DYNAMIC_ISLAND_PLUGIN_ID,
      enabled: true,
      acceptRecall: 'recall-island-001',
    })
    assert.equal(reenabledRecalled.plugin.enabled, true)
    assert.equal(reenabledRecalled.plugin.recall.stopped, false)

    // 3j. Active session guard on update when a live viewer session exists.
    {
      const guardedNative = {
        nativeHostInfo: () => ({ platform: 'darwin', arch: 'arm64', hostName: 'Studio Mac' }),
        subscribeNativePlugins: () => () => {},
        async listNativePlugins() {
          return [await this.getNativePlugin(REMOTE_DESKTOP_PLUGIN_ID)]
        },
        async getNativePlugin(id) {
          return {
            id,
            manifest: rdV1,
            compatible: true,
            platformLabel: 'macOS',
            installState: 'installed',
            installProgress: null,
            installError: null,
            installedVersion: '1.0.0',
            previousVersion: null,
            latestVersion: '1.1.0',
            updateAvailable: true,
            updateNotes: { en: 'Security fix' },
            checkingUpdate: false,
            updateDeferred: false,
            updateError: null,
            activeSessionCount: 1,
            activeSessionLabel: 'iPhone 16 Pro',
            installedPath: '/secret/should/never/leak',
            diskBytes: rdV1Bytes.byteLength,
            enabled: true,
            runState: { state: 'running' },
            runDetail: null,
            permissions: {
              transport: 'stdio-json',
              tccPermissions: ['Screen Recording', 'Accessibility'],
              notarized: true,
              sha256Verified: true,
              signingIdentity: 'KettuAI · Team 5PY8L3B2PV',
              summary: 'Restricted helper',
            },
            where: [],
            settings: [],
          }
        },
        deferCalledWith: null,
        updateCalled: false,
        async deferNativePluginUpdate(id, defer) {
          this.deferCalledWith = { id, defer }
          const rec = await this.getNativePlugin(id)
          return { ...rec, updateDeferred: defer }
        },
        async updateNativePlugin(id) {
          this.updateCalled = true
          const rec = await this.getNativePlugin(id)
          return {
            ...rec,
            installedVersion: '1.1.0',
            updateAvailable: false,
            activeSessionCount: 0,
          }
        },
      }
      const guardedExt = new MarketNativeExtensions(ctx, fakeSettings, guardedNative)
      const guarded = await guardedExt.handle(0, 40, {
        action: 'nativeext.update',
        pluginId: REMOTE_DESKTOP_PLUGIN_ID,
      })
      assertNoWireLeaks(guarded, '/secret/should/never/leak', 'guarded update')
      assert.equal(guarded.needsSessionGuard, true)
      assert.equal(guardedNative.updateCalled, false)
      assert.equal(guarded.plugin.activeSessionCount, 1)
      assert.equal(guarded.plugin.activeSessionLabel, 'iPhone 16 Pro')

      const deferred = await guardedExt.handle(0, 41, {
        action: 'nativeext.deferUpdate',
        pluginId: REMOTE_DESKTOP_PLUGIN_ID,
        defer: true,
      })
      assert.deepEqual(guardedNative.deferCalledWith, {
        id: REMOTE_DESKTOP_PLUGIN_ID,
        defer: true,
      })
      assert.equal(deferred.plugin.updateDeferred, true)

      const forced = await guardedExt.handle(0, 42, {
        action: 'nativeext.update',
        pluginId: REMOTE_DESKTOP_PLUGIN_ID,
        forceDisconnect: true,
      })
      assert.equal(forced.needsSessionGuard, false)
      assert.equal(guardedNative.updateCalled, true)
      assert.equal(forced.plugin.installedVersion, '1.1.0')
      await guardedExt.close()
    }

    // 3k. Close unsubscribes and blocks subsequent requests.
    await ext.close()
    await assert.rejects(() => ext.handle(0, 50, { action: 'nativeext.overview' }), {
      code: 'operation_restricted',
    })
    await native.close()
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const toImportPath = (filePath) => JSON.stringify(filePath.replace(/\\/g, '/'))

  const { module } = await runnerImport('\0virtual:live-market-nativeext-entry', {
    resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
    plugins: [
      {
        name: 'kettu-test-live-market-nativeext-entry',
        resolveId(source) {
          return source === '\0virtual:live-market-nativeext-entry' ? source : null
        },
        load(id) {
          if (id !== '\0virtual:live-market-nativeext-entry') return null
          return [
            `export { MarketNativeExtensions, isNativeExtAction } from ${toImportPath(path.join(previewDir, 'live-market-nativeext.ts'))}`,
            `export { LiveNative } from ${toImportPath(path.join(previewDir, 'live-native.ts'))}`,
            `export { channelManifestSigningBytes, exportRawEd25519PublicKey, signReleaseManifest } from ${toImportPath(path.join(repoRoot, 'src/host-services/native-plugins/manifest.ts'))}`,
            `export { PROTOCOL_BRIDGE_VERSION } from ${toImportPath(path.join(repoRoot, 'src/host-services/native-plugins/protocol-bridge.ts'))}`,
            `export { REMOVED_PLUGIN_METHODS } from '@shared/agent-host'`,
            `export { REMOTE_DESKTOP_PLUGIN_ID, PROTOCOL_BRIDGE_PLUGIN_ID, DYNAMIC_ISLAND_PLUGIN_ID } from '@shared/native-plugins'`,
            `export { protocolBridgeFile } from '@shared/protocol-bridge'`,
            `export { REMOTE_DESKTOP_IPC_PROTOCOL_VERSION } from '@shared/remote-desktop'`,
            `export { DEFAULT_SETTINGS } from '@shared/settings'`,
          ].join('\n')
        },
      },
    ],
    logLevel: 'silent',
  })
  await verifyMarketNativeExtensions(module)
  console.log('Live market nativeext checks passed.')
}
