// Run alone with `node native/desktop/preview/live-provider-bridge.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

export async function verifyLiveProviderBridge(LiveProviderBridgeService) {
  // 1. Host RPC mode: status, direct ensure/install without confirmation, protocolBridge.changed push.
  {
    const emitted = []
    const calls = []
    let ensureResolve = null
    const service = new LiveProviderBridgeService(
      {
        port: {
          async request(method, params) {
            calls.push({ method, params })
            if (method === 'protocolBridge.ensure') {
              return new Promise((resolve) => {
                ensureResolve = resolve
              })
            }
            throw new Error(`unexpected method ${method}`)
          },
        },
        emit(id, data) {
          emitted.push({ id, data })
        },
      },
      undefined,
      { version: '2.0.0' },
    )

    const initial = await service.handle(0, 1, { action: 'status' })
    assert.equal(initial.revision, 1)
    assert.equal(initial.state, 'idle')
    assert.equal(initial.installed, false)
    assert.equal(initial.version, '2.0.0')

    // Neither `ensure` nor `install` requires `confirmed: true` or `revision`.
    const p1 = service.handle(0, 2, { action: 'ensure' })
    const p2 = service.handle(0, 3, { action: 'install' })
    assert.equal(calls.length, 1, 'concurrent ensure/install should deduplicate')
    assert.equal(calls[0].method, 'protocolBridge.ensure')

    service.receive({
      type: 'protocolBridge.changed',
      status: { state: 'downloading', percent: 42 },
    })
    assert.equal(emitted.length, 1)
    assert.equal(emitted[0].id, 0)
    assert.equal(emitted[0].data.state, 'installing')
    assert.equal(emitted[0].data.progress, 0.42)
    assert.equal(emitted[0].data.revision, 2)

    ensureResolve({ state: 'ready' })
    const [r1, r2] = await Promise.all([p1, p2])
    assert.equal(r1.state, 'ready')
    assert.equal(r1.installed, true)
    assert.equal(r2.revision, r1.revision)

    // Failure events project safe codes only (never leaking raw host messages or paths).
    service.receive({
      type: 'protocolBridge.changed',
      status: {
        state: 'failed',
        code: 'network',
        message: 'ECONNREFUSED https://user:pass@secret.example/bin',
      },
    })
    const failPush = emitted.at(-1).data
    assert.equal(failPush.state, 'failed')
    assert.equal(failPush.reason, 'download_failed')
    assert.equal(JSON.stringify(failPush).includes('secret.example'), false)

    // Validation guards.
    await assert.rejects(() => service.handle(1, 4, { action: 'status' }), {
      code: 'invalid_session_id',
    })
    await assert.rejects(() => service.handle(0, 5, { action: 'install', confirmed: false }), {
      code: 'invalid_request',
    })
    await assert.rejects(() => service.handle(0, 6, { action: 'ensure', extra: 1 }), {
      code: 'unexpected_field',
    })

    await service.close()
    await assert.rejects(() => service.handle(0, 7, { action: 'status' }), {
      code: 'operation_restricted',
    })
  }

  // 2. Local native backend mode: ensure/install works without revision or confirmation.
  {
    const emitted = []
    let listener = null
    let rev = 1
    let installed = false
    let cancelCount = 0
    const installedWithRevs = []
    const native = {
      async providerBridgeStatus() {
        return {
          revision: ++rev,
          supported: true,
          installed,
          version: '2.0.0',
          state: installed ? 'ready' : 'idle',
        }
      },
      async installProviderBridge(revision) {
        installedWithRevs.push(revision)
        installed = true
        const snap = {
          revision: ++rev,
          supported: true,
          installed: true,
          version: '2.0.0',
          state: 'ready',
        }
        listener?.(snap)
        return snap
      },
      async cancelProviderBridgeInstall() {
        cancelCount++
        return {
          revision: ++rev,
          supported: true,
          installed,
          version: '2.0.0',
          state: installed ? 'ready' : 'idle',
        }
      },
      subscribeProviderBridge(fn) {
        listener = fn
        return () => {
          listener = null
        }
      },
    }

    const service = new LiveProviderBridgeService(
      {
        port: {
          async request() {
            throw new Error('should not hit port when local native backend is provided')
          },
        },
        emit(id, data) {
          emitted.push({ id, data })
        },
      },
      native,
    )

    // Direct install without revision fetches current status revision first and installs cleanly.
    const res = await service.handle(0, 1, { action: 'install' })
    assert.equal(res.state, 'ready')
    assert.equal(res.installed, true)
    assert.equal(installedWithRevs.length, 1)
    assert.equal(emitted.at(-1).data.state, 'ready')

    // Subsequent ensure when already ready returns immediately without re-installing.
    const again = await service.handle(0, 2, { action: 'ensure' })
    assert.equal(again.state, 'ready')
    assert.equal(installedWithRevs.length, 1)

    await service.close()
    assert.equal(cancelCount, 1)
  }

  // 3. Local native backend with ensureProtocolBridge(): delegates ensure/install (without
  //    revision) to ensureProtocolBridge() and surfaces failed snapshots safely without throwing.
  {
    let rev = 0
    let state = 'idle'
    let reason = undefined
    let ensureCalls = 0
    let explicitRevCalls = []
    let failEnsure = true
    const native = {
      async providerBridgeStatus() {
        return {
          revision: ++rev,
          supported: true,
          installed: state === 'ready',
          version: '2.0.0',
          state,
          ...(reason ? { reason } : {}),
        }
      },
      async ensureProtocolBridge() {
        ensureCalls++
        if (failEnsure) {
          state = 'failed'
          reason = 'signature_invalid'
          throw new Error('forged signature')
        }
        state = 'ready'
        reason = undefined
        return '/managed/kettu-protocol-bridge'
      },
      async installProviderBridge(revision) {
        explicitRevCalls.push(revision)
        state = 'ready'
        reason = undefined
        return this.providerBridgeStatus()
      },
      async cancelProviderBridgeInstall() {
        return this.providerBridgeStatus()
      },
      subscribeProviderBridge() {
        return () => {}
      },
    }

    const service = new LiveProviderBridgeService(
      {
        port: {
          async request() {
            throw new Error('should not hit port when local native backend is provided')
          },
        },
        emit() {},
      },
      native,
    )

    const failed = await service.handle(0, 1, { action: 'ensure' })
    assert.equal(ensureCalls, 1)
    assert.equal(failed.state, 'failed')
    assert.equal(failed.reason, 'signature_invalid')

    failEnsure = false
    const ready = await service.handle(0, 2, { action: 'ensure' })
    assert.equal(ensureCalls, 2)
    assert.equal(ready.state, 'ready')
    assert.equal(ready.installed, true)

    // Explicit revision still delegates to installProviderBridge(revision).
    await service.handle(0, 3, { action: 'install', revision: ready.revision })
    assert.deepEqual(explicitRevCalls, [ready.revision])
    await service.close()
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-provider-bridge.ts'), {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveProviderBridge(module.LiveProviderBridgeService)
  console.log('Live provider bridge checks passed.')
}
