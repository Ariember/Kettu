// Run alone with `node native/desktop/preview/live-market-mcp.test.mjs`.
// Focused mock-only verification for MCP OAuth lifecycle, secret scrubbing, and guards.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import process from 'node:process'

const OAUTH_SERVER_ID = 'io.github.github/github-mcp-server'
const NON_OAUTH_SERVER_ID = 'io.example/plain-mcp'
const STALE_SERVER_ID = 'io.example/removed-mcp'
const CANARY_LOGIN_ID = '11111111-2222-4333-8444-555555555555'
const CANARY_LOGIN_ID_2 = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee'
const CANARY_AUTH_URL =
  'https://auth.example.com/oauth/authorize?state=secret-state-9182&code_challenge=xyz'
const CANARY_SECRET = 'secret-oauth-canary-7331'

function assertNoSecrets(value, label) {
  const serialized = JSON.stringify(value)
  assert.equal(serialized.includes(CANARY_LOGIN_ID), false, `loginId leaked in ${label}`)
  assert.equal(serialized.includes(CANARY_LOGIN_ID_2), false, `loginId2 leaked in ${label}`)
  assert.equal(serialized.includes(CANARY_AUTH_URL), false, `auth url leaked in ${label}`)
  assert.equal(serialized.includes('secret-state-9182'), false, `state leaked in ${label}`)
  assert.equal(serialized.includes(CANARY_SECRET), false, `secret leaked in ${label}`)
}

export async function verifyLiveMarketMcpOAuth({
  MarketService,
  sanitizeDeviceVerificationLocation,
}) {
  // 1. Device verification location validation strips query/hash and blocks unsafe URLs.
  assert.equal(
    sanitizeDeviceVerificationLocation('https://github.com/login/device?user_code=SECRET#frag'),
    'https://github.com/login/device',
  )
  assert.equal(
    sanitizeDeviceVerificationLocation('http://127.0.0.1:8787/device?token=123'),
    'http://127.0.0.1:8787/device',
  )
  assert.equal(sanitizeDeviceVerificationLocation('http://github.com/login/device'), null)
  assert.equal(
    sanitizeDeviceVerificationLocation('https://user:pass@github.com/login/device'),
    null,
  )
  assert.equal(sanitizeDeviceVerificationLocation('javascript:alert(1)'), null)

  let profileBound = false
  let installed = new Set([OAUTH_SERVER_ID, NON_OAUTH_SERVER_ID])
  let connection = { state: 'disconnected' }
  let connectBehavior = () => ({
    loginId: CANARY_LOGIN_ID,
    kind: 'browser',
    url: CANARY_AUTH_URL,
    openedOnHost: true,
  })
  let reopenBehavior = () => ({ opened: true })
  const rpcCalls = []
  const emitted = []

  const ctx = {
    get profile() {
      if (!profileBound) {
        const err = new Error('operation_restricted')
        err.name = 'PreviewError'
        err.code = 'operation_restricted'
        throw err
      }
      return path.resolve(process.cwd(), 'mock-profile')
    },
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      assertNoSecrets(data, 'emit')
      emitted.push({ id, data })
    },
    session: () => '',
    listed: () => false,
    port: {
      async request(method, params) {
        rpcCalls.push([method, params])
        switch (method) {
          case 'market.mcpInsight': {
            const sid = params?.serverId
            if (!installed.has(sid)) return []
            return [
              {
                serverId: sid,
                state: {
                  state: connection.state === 'connected' ? 'running' : 'needs-sign-in',
                  instances: 0,
                },
                tools: null,
                changes: null,
                agents: [],
              },
            ]
          }
          case 'market.connections':
            return installed.has(OAUTH_SERVER_ID) ? { [OAUTH_SERVER_ID]: connection } : {}
          case 'market.mcpChecks':
          case 'market.keys':
            return {}
          case 'market.mcpToolChanges':
          case 'market.mcpInstances':
            return []
          case 'market.connect':
            return connectBehavior(params)
          case 'market.openConnect':
            return reopenBehavior(params)
          case 'market.cancelConnect':
            return undefined
          case 'market.disconnect':
            connection = { state: 'disconnected' }
            return undefined
          case 'market.checkMcp':
            return undefined
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const service = new MarketService(ctx)

  // 2. Unbound profile and arbitrary client fields/URLs are strictly rejected.
  await assert.rejects(
    () => service.handle(0, 1, { action: 'connectMcpOAuth', serverId: OAUTH_SERVER_ID }),
    { code: 'operation_restricted' },
  )
  profileBound = true

  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'connectMcpOAuth',
        serverId: OAUTH_SERVER_ID,
        url: 'https://evil.example/oauth',
      }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 3, {
        action: 'reopenMcpOAuth',
        serverId: OAUTH_SERVER_ID,
        loginId: CANARY_LOGIN_ID,
      }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () => service.handle(0, 4, { action: 'connectMcpOAuth', serverId: NON_OAUTH_SERVER_ID }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    () => service.handle(0, 5, { action: 'connectMcpOAuth', serverId: STALE_SERVER_ID }),
    { code: 'not_found' },
  )
  await assert.rejects(
    () => service.handle(0, 6, { action: 'disconnectMcpOAuth', serverId: OAUTH_SERVER_ID }),
    { code: 'invalid_request' },
  )

  // 3. Browser OAuth flow: openOnHost=true, reopen uses internal loginId, never leaks url/loginId.
  rpcCalls.length = 0
  const browserStart = await service.handle(0, 7, {
    action: 'connectMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assertNoSecrets(browserStart, 'browserStart')
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.connect'),
    ['market.connect', { serverId: OAUTH_SERVER_ID, openOnHost: true }],
  )
  assert.equal(browserStart.oauth.phase, 'waiting')
  assert.equal(browserStart.oauth.kind, 'browser')
  assert.equal(browserStart.oauth.openedOnHost, true)
  assert.equal(browserStart.oauth.userCode, null)
  assert.equal(browserStart.oauth.verificationLocation, null)

  // Reopen uses Node's stored loginId; handles opened=true, opened=false, and host not_found expiry.
  rpcCalls.length = 0
  const reopenedOk = await service.handle(0, 8, {
    action: 'reopenMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assertNoSecrets(reopenedOk, 'reopenedOk')
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.openConnect'),
    ['market.openConnect', { loginId: CANARY_LOGIN_ID }],
  )
  assert.equal(reopenedOk.opened, true)

  reopenBehavior = () => ({ opened: false })
  const reopenedFail = await service.handle(0, 9, {
    action: 'reopenMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assert.equal(reopenedFail.opened, false)
  assert.equal(reopenedFail.oauth.openedOnHost, false)
  assert.equal(reopenedFail.oauth.errorCode, 'browser_unavailable')

  // Cancel sends market.cancelConnect with internal loginId and clears state.
  rpcCalls.length = 0
  const cancelled = await service.handle(0, 10, {
    action: 'cancelMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assertNoSecrets(cancelled, 'cancelled')
  assert.equal(cancelled.cancelled, true)
  assert.equal(cancelled.oauth, null)
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.cancelConnect'),
    ['market.cancelConnect', { loginId: CANARY_LOGIN_ID }],
  )

  // Reopen after cancel fails with not_found.
  await assert.rejects(
    () => service.handle(0, 11, { action: 'reopenMcpOAuth', serverId: OAUTH_SERVER_ID }),
    { code: 'not_found' },
  )

  // 4. Device flow: displays validated short userCode + sanitized verificationLocation, auto-expires.
  connectBehavior = () => ({
    loginId: CANARY_LOGIN_ID_2,
    kind: 'device',
    userCode: 'ABCD-1234',
    verificationUri: `https://github.com/login/device?token=${CANARY_SECRET}#frag`,
    expiresAt: Date.now() + 60,
  })
  emitted.length = 0
  const deviceStart = await service.handle(0, 12, {
    action: 'connectMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assertNoSecrets(deviceStart, 'deviceStart')
  assert.equal(deviceStart.oauth.phase, 'waiting')
  assert.equal(deviceStart.oauth.kind, 'device')
  assert.equal(deviceStart.oauth.userCode, 'ABCD-1234')
  assert.equal(deviceStart.oauth.verificationLocation, 'https://github.com/login/device')

  // Wait for expiry timer -> wipes userCode, cancels on host, emits expired push.
  rpcCalls.length = 0
  await new Promise((resolve) => setTimeout(resolve, 110))
  const expiredPush = emitted.find((e) => e.data?.event === 'mcpOAuth')
  assert.ok(expiredPush, 'Expected mcpOAuth expired push event')
  assert.equal(expiredPush.data.oauth.phase, 'expired')
  assert.equal(expiredPush.data.oauth.userCode, null)
  assert.equal(expiredPush.data.oauth.verificationLocation, null)
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.cancelConnect'),
    ['market.cancelConnect', { loginId: CANARY_LOGIN_ID_2 }],
  )

  // Unsafe device verificationUri is rejected and cancelled immediately.
  connectBehavior = () => ({
    loginId: CANARY_LOGIN_ID_2,
    kind: 'device',
    userCode: 'ABCD-1234',
    verificationUri: 'http://evil.example/device',
    expiresAt: Date.now() + 60_000,
  })
  rpcCalls.length = 0
  const badDevice = await service.handle(0, 13, {
    action: 'connectMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assertNoSecrets(badDevice, 'badDevice')
  assert.equal(badDevice.oauth.phase, 'failed')
  assert.equal(badDevice.oauth.errorCode, 'oauth_invalid_response')
  assert.equal(badDevice.oauth.userCode, null)
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.cancelConnect'),
    ['market.cancelConnect', { loginId: CANARY_LOGIN_ID_2 }],
  )

  // 5. Connection state change -> connected clears device code, triggers checkMcp; confirmed disconnect works.
  connectBehavior = () => ({
    loginId: CANARY_LOGIN_ID,
    kind: 'device',
    userCode: 'WXYZ-9876',
    verificationUri: 'https://github.com/login/device',
    expiresAt: Date.now() + 60_000,
  })
  await service.handle(0, 14, { action: 'connectMcpOAuth', serverId: OAUTH_SERVER_ID })
  emitted.length = 0
  rpcCalls.length = 0
  connection = { state: 'connected', account: CANARY_SECRET }
  service.receive({
    type: 'market.connectionChanged',
    serverId: OAUTH_SERVER_ID,
    connection,
    loginId: CANARY_LOGIN_ID,
  })
  const connectedPush = emitted.find((e) => e.data?.event === 'mcpOAuth')
  assert.ok(connectedPush)
  assert.equal(connectedPush.data.connectionState, 'connected')
  assert.equal(connectedPush.data.oauth, null)
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.checkMcp'),
    ['market.checkMcp', { serverId: OAUTH_SERVER_ID }],
  )

  // Confirmed disconnect removes OAuth session cleanly.
  const disconnected = await service.handle(0, 15, {
    action: 'disconnectMcpOAuth',
    serverId: OAUTH_SERVER_ID,
    confirm: true,
  })
  assertNoSecrets(disconnected, 'disconnected')
  assert.equal(disconnected.status.connectionState, 'disconnected')
  assert.equal(disconnected.oauth, null)

  // Failed OAuth callback scrubs raw error strings.
  connectBehavior = () => ({
    loginId: CANARY_LOGIN_ID,
    kind: 'browser',
    url: CANARY_AUTH_URL,
    openedOnHost: true,
  })
  await service.handle(0, 16, { action: 'connectMcpOAuth', serverId: OAUTH_SERVER_ID })
  emitted.length = 0
  connection = { state: 'error', message: `access_denied ${CANARY_SECRET}` }
  service.receive({
    type: 'market.connectionChanged',
    serverId: OAUTH_SERVER_ID,
    connection,
    loginId: CANARY_LOGIN_ID,
    error: `access_denied ${CANARY_SECRET}`,
  })
  const failedPush = emitted.find((e) => e.data?.event === 'mcpOAuth')
  assert.ok(failedPush)
  assert.equal(failedPush.data.oauth.phase, 'failed')
  assert.equal(failedPush.data.oauth.errorCode, 'oauth_denied')

  // close() cancels any active OAuth flow.
  await service.handle(0, 17, { action: 'connectMcpOAuth', serverId: OAUTH_SERVER_ID })
  rpcCalls.length = 0
  await service.close()
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.cancelConnect'),
    ['market.cancelConnect', { loginId: CANARY_LOGIN_ID }],
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [{ module: marketMod }, { module: callsMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-market.ts'), { resolve, logLevel: 'silent' }),
    runnerImport(path.join(import.meta.dirname, 'live-market-calls.ts'), {
      resolve,
      logLevel: 'silent',
    }),
  ])
  await verifyLiveMarketMcpOAuth({
    MarketService: marketMod.MarketService,
    sanitizeDeviceVerificationLocation: callsMod.sanitizeDeviceVerificationLocation,
  })
  console.log('Live market MCP OAuth checks passed.')
}
