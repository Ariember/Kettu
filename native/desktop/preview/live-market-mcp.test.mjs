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
  const paired = new MarketService(ctx, undefined, undefined, undefined, {
    getSettings: async () => ({}),
    updateSettings: async () => ({}),
  })
  const remoteStart = await paired.handle(0, 85, {
    action: 'connectMcpOAuth',
    serverId: OAUTH_SERVER_ID,
  })
  assert.equal(remoteStart.oauth.phase, 'waiting')
  assertNoSecrets(remoteStart, 'remote OAuth')
  await paired.handle(0, 86, { action: 'cancelMcpOAuth', serverId: OAUTH_SERVER_ID })
  await paired.close()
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

export async function verifyLiveMarketMcpExtras({
  MarketMcpLifecycle,
  isSafeMcpNoticeId,
  maskExternalMcpToken,
  parseExternalMcpPatch,
  projectExternalMcpStatus,
  DEFAULT_SETTINGS,
}) {
  assert.equal(isSafeMcpNoticeId('notice-uuid-1234'), true)
  assert.equal(isSafeMcpNoticeId(''), false)
  assert.equal(isSafeMcpNoticeId(' has-space'), false)
  assert.equal(isSafeMcpNoticeId('a'.repeat(129)), false)
  assert.equal(maskExternalMcpToken('short'), '••••••••••••••••')
  assert.equal(maskExternalMcpToken('kettu_ext_1234567890abcdef'), 'kettu_ext_12••••••••••••cdef')
  assert.deepEqual(parseExternalMcpPatch({ enabled: true, httpEnabled: true, port: 4568 }), {
    enabled: true,
    httpEnabled: true,
    port: 4568,
  })
  assert.deepEqual(parseExternalMcpPatch({ port: 0 }), { port: 0 })
  assert.throws(() => parseExternalMcpPatch({}), { code: 'invalid_request' })
  assert.throws(() => parseExternalMcpPatch({ port: 80 }), { code: 'invalid_request' })
  assert.throws(() => parseExternalMcpPatch({ port: 70000 }), { code: 'invalid_request' })
  assert.throws(() => parseExternalMcpPatch({ enabled: true, extra: 1 }), {
    code: 'unexpected_field',
  })

  // Non-loopback URLs must be stripped by projection.
  const scrubbed = projectExternalMcpStatus({
    enabled: true,
    httpEnabled: true,
    configuredPort: 4568,
    httpUrl: 'https://evil.example/mcp',
    httpPort: 4568,
    httpToken: 'kettu_ext_token_111122223333',
    httpError: null,
    bridgeCommand: 'kettu',
    bridgeArgs: ['mcp', 'connect', 'kettu'],
    toolCount: 12,
    activeConnections: 1,
  })
  assert.equal(scrubbed.httpUrl, null)
  assert.equal(scrubbed.httpTokenMasked, 'kettu_ext_to••••••••••••3333')

  let profileBound = false
  let tokenCounter = 1
  let currentNotice = 'notice-550e8400-e29b-41d4-a716-446655440000'
  let currentSettings = structuredClone(DEFAULT_SETTINGS)
  currentSettings.mcp.kettu.external = { enabled: true, httpEnabled: true, port: 0 }
  let hostExternal = { enabled: true, httpEnabled: true, configuredPort: 0, httpPort: 4568 }
  let pendingSyncReads = 0
  const rpcCalls = []

  const makeMcpStatus = () => {
    if (pendingSyncReads > 0) {
      pendingSyncReads -= 1
      if (pendingSyncReads === 0) {
        const ext = currentSettings.mcp.kettu.external
        hostExternal = {
          enabled: ext.enabled,
          httpEnabled: ext.httpEnabled,
          configuredPort: ext.port,
          httpPort: ext.port === 0 ? 4568 : ext.port,
        }
      }
    }
    return {
      servers: [
        {
          name: 'kettu',
          title: 'Kettu',
          builtIn: true,
          running: true,
          error: null,
          tools: [
            { name: 'read_kettu_guide', locked: true, group: 'sessions' },
            { name: 'list_artifacts', group: 'artifacts' },
            { name: 'view_artifact', group: 'artifacts' },
            { name: 'browser_navigate', group: 'browser' },
            { name: 'managed_by_plugin', group: 'plugins' },
          ],
        },
      ],
      places: [],
      external: {
        enabled: hostExternal.enabled,
        httpEnabled: hostExternal.httpEnabled,
        configuredPort: hostExternal.configuredPort,
        httpUrl:
          hostExternal.enabled && hostExternal.httpEnabled
            ? `http://127.0.0.1:${hostExternal.httpPort}/mcp`
            : null,
        httpPort: hostExternal.enabled && hostExternal.httpEnabled ? hostExternal.httpPort : null,
        httpToken:
          hostExternal.enabled && hostExternal.httpEnabled
            ? `kettu_ext_secret_token_${tokenCounter}_9999`
            : null,
        httpError: null,
        bridgeCommand: 'kettu',
        bridgeArgs: ['mcp', 'connect', 'kettu'],
        toolCount: 14,
        activeConnections: tokenCounter === 1 ? 2 : 0,
      },
    }
  }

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
    emit: () => {},
    session: () => '',
    listed: () => false,
    port: {
      async request(method, params) {
        rpcCalls.push([method, params])
        switch (method) {
          case 'market.discoverMcp':
            return {
              servers: [
                {
                  id: 'srv-1',
                  name: 'github',
                  spec: { kind: 'stdio', command: 'npx', args: ['-y', 'mcp-gh'] },
                  sources: [
                    {
                      id: 's1',
                      name: 'github',
                      path: '/Users/alice/.claude.json',
                      keys: ['TOKEN'],
                    },
                  ],
                  differentKeys: [],
                  existing: [],
                  nameConflict: false,
                  isNew: currentNotice !== null,
                },
              ],
              errors: [],
              notice: currentNotice,
            }
          case 'market.dismissMcpNotice':
            if (params.id === currentNotice) currentNotice = null
            return undefined
          case 'market.builtinSkills':
            return {
              skills: [
                { name: 'kettu-artifacts', group: 'artifacts', enabled: true },
                { name: 'kettu-browser', group: 'browser', enabled: false, disabledByGroup: true },
              ],
            }
          case 'mcp.status':
            return makeMcpStatus()
          case 'mcp.rotateExternalToken':
            tokenCounter += 1
            return makeMcpStatus()
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const localSettings = {
    snapshot: () => currentSettings,
    async mutate(transform) {
      currentSettings = transform(currentSettings)
      // Simulate host taking one status poll to rebind the HTTP port asynchronously.
      pendingSyncReads = 2
    },
  }

  const lifecycle = new MarketMcpLifecycle(
    ctx,
    {
      isSafeMcpId: () => true,
      sanitizeMultilineText: (v) => String(v ?? ''),
      nonNegInt: (v) => Number(v) || 0,
      projectMcpStatus: () => null,
      projectMcpTool: () => null,
      projectBuiltinMcp: (status) =>
        status?.servers?.[0]
          ? { name: status.servers[0].name, running: status.servers[0].running }
          : null,
    },
    { settings: localSettings },
  )

  // Unbound profile fails closed for both dismissMcpNotice and rotateExternalToken.
  await assert.rejects(() => lifecycle.dismissMcpNotice(currentNotice), {
    code: 'operation_restricted',
  })
  await assert.rejects(() => lifecycle.rotateExternalToken(), {
    code: 'operation_restricted',
  })
  profileBound = true

  // 1. Discovery notice summary hides local file paths and keys.
  const noticeBefore = await lifecycle.loadMcpDiscoveryNotice()
  assert.equal(noticeBefore.notice, currentNotice)
  assert.equal(noticeBefore.newCount, 1)
  assert.equal(noticeBefore.totalCount, 1)
  assert.equal(JSON.stringify(noticeBefore).includes('/Users/alice'), false)

  // 2. Invalid notice id is rejected before hitting host RPC.
  await assert.rejects(() => lifecycle.dismissMcpNotice('bad id\n'), {
    code: 'invalid_request',
  })

  // 3. Valid dismissMcpNotice calls real host RPC and clears the notice.
  const dismissed = await lifecycle.dismissMcpNotice(currentNotice)
  assert.deepEqual(dismissed, {
    action: 'dismissMcpNotice',
    id: 'notice-550e8400-e29b-41d4-a716-446655440000',
    dismissed: true,
  })
  assert.deepEqual(
    rpcCalls.find(([m]) => m === 'market.dismissMcpNotice'),
    ['market.dismissMcpNotice', { id: 'notice-550e8400-e29b-41d4-a716-446655440000' }],
  )
  const noticeAfter = await lifecycle.loadMcpDiscoveryNotice()
  assert.equal(noticeAfter.notice, null)
  assert.equal(noticeAfter.newCount, 0)

  // 4. External MCP status & rotateExternalToken rotate bearer token and return updated status.
  const extBefore = await lifecycle.loadExternalMcpStatus()
  assert.equal(extBefore.external.enabled, true)
  assert.equal(extBefore.external.httpUrl, 'http://127.0.0.1:4568/mcp')
  assert.equal(extBefore.external.httpToken, 'kettu_ext_secret_token_1_9999')
  assert.equal(extBefore.external.activeConnections, 2)

  const rotated = await lifecycle.rotateExternalToken()
  assert.equal(rotated.action, 'rotateExternalToken')
  assert.equal(rotated.builtin.running, true)
  assert.equal(rotated.external.httpToken, 'kettu_ext_secret_token_2_9999')
  assert.notEqual(rotated.external.httpToken, extBefore.external.httpToken)
  assert.equal(rotated.external.activeConnections, 0)
  assert.equal(rotated.canEdit, true)
  assert.ok(rpcCalls.some(([m]) => m === 'mcp.rotateExternalToken'))

  // 5. Local updateExternalMcp validates patch, persists settings, resyncs host port, and updates toggles.
  const updatedPort = await lifecycle.updateExternalMcp({ port: 4789 })
  assert.equal(updatedPort.action, 'updateExternalMcp')
  assert.deepEqual(updatedPort.settings, { enabled: true, httpEnabled: true, port: 4789 })
  assert.equal(updatedPort.external.configuredPort, 4789)
  assert.equal(updatedPort.external.httpUrl, 'http://127.0.0.1:4789/mcp')

  const disabled = await lifecycle.updateExternalMcp({ enabled: false })
  assert.equal(disabled.settings.enabled, false)
  assert.equal(disabled.external.enabled, false)
  assert.equal(disabled.external.httpUrl, null)

  await assert.rejects(() => lifecycle.updateExternalMcp({ port: 999 }), {
    code: 'invalid_request',
  })

  // 5b. Local editBuiltin toggles builtin skills, tools, groups, and presets directly without confirmed.
  assert.deepEqual(
    await lifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'tool',
      group: 'artifacts',
      name: 'list_artifacts',
      enabled: false,
    }),
    { changed: true },
  )
  assert.deepEqual(currentSettings.mcp.kettu.disabledTools, ['list_artifacts'])
  assert.deepEqual(
    await lifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'builtin',
      name: 'kettu-artifacts',
      enabled: false,
    }),
    { changed: true },
  )
  assert.deepEqual(currentSettings.marketplace.disabledBuiltinSkills, ['kettu-artifacts'])
  assert.deepEqual(
    await lifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'preset',
      preset: 'coding',
    }),
    { changed: true },
  )
  assert.deepEqual(currentSettings.mcp.kettu.disabledGroups, ['artifacts'])
  assert.equal(currentSettings.mcp.kettu.external.enabled, false)
  assert.deepEqual(
    await lifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'agent',
      agentId: 'codex',
      enabled: false,
    }),
    { changed: true },
  )
  assert.deepEqual(currentSettings.mcp.kettu.off, ['codex'])
  assert.deepEqual(
    await lifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'agent',
      agentId: 'codex',
      enabled: true,
    }),
    { changed: true },
  )
  assert.deepEqual(currentSettings.mcp.kettu.off, [])
  await assert.rejects(
    () =>
      lifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'agent',
        agentId: 'not-a-real-agent',
        enabled: false,
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      lifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'preset',
        preset: 'nope',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      lifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'preset',
        preset: 'full',
        confirmed: true,
      }),
    { code: 'unexpected_field' },
  )

  lifecycle.close()

  // 6. Remote admin adapter path updates settings via remoteAdmin.updateSettings without local profile.
  profileBound = false
  let remoteExt = { enabled: false, httpEnabled: true, port: 0 }
  let remoteDisabledGroups = ['browser']
  let remoteDisabledTools = []
  let remoteDisabledBuiltinSkills = []
  const remotePatches = []
  const remoteLifecycle = new MarketMcpLifecycle(
    ctx,
    {
      isSafeMcpId: () => true,
      sanitizeMultilineText: (v) => String(v ?? ''),
      nonNegInt: (v) => Number(v) || 0,
      projectMcpStatus: () => null,
      projectMcpTool: () => null,
      projectBuiltinMcp: (status) =>
        status?.servers?.[0]
          ? { name: status.servers[0].name, running: status.servers[0].running }
          : null,
    },
    {
      remoteAdmin: {
        async getSettings() {
          return {
            mcp: {
              kettu: {
                external: { ...remoteExt },
                disabledGroups: [...remoteDisabledGroups],
                disabledTools: [...remoteDisabledTools],
                off: ['codex'],
              },
            },
            marketplace: {
              disabledBuiltinSkills: [...remoteDisabledBuiltinSkills],
            },
          }
        },
        async updateSettings(patch) {
          remotePatches.push(patch)
          if (patch.mcp?.kettu?.external) {
            remoteExt = { ...remoteExt, ...patch.mcp.kettu.external }
            hostExternal = {
              enabled: remoteExt.enabled,
              httpEnabled: remoteExt.httpEnabled,
              configuredPort: remoteExt.port,
              httpPort: remoteExt.port === 0 ? 4568 : remoteExt.port,
            }
          }
          if (patch.mcp?.kettu?.disabledGroups !== undefined) {
            remoteDisabledGroups = [...patch.mcp.kettu.disabledGroups]
          }
          if (patch.mcp?.kettu?.disabledTools !== undefined) {
            remoteDisabledTools = [...patch.mcp.kettu.disabledTools]
          }
          if (patch.marketplace?.disabledBuiltinSkills !== undefined) {
            remoteDisabledBuiltinSkills = [...patch.marketplace.disabledBuiltinSkills]
          }
          return {
            mcp: {
              kettu: {
                external: { ...remoteExt },
                disabledGroups: [...remoteDisabledGroups],
                disabledTools: [...remoteDisabledTools],
              },
            },
            marketplace: {
              disabledBuiltinSkills: [...remoteDisabledBuiltinSkills],
            },
          }
        },
      },
    },
  )

  const remoteUpdated = await remoteLifecycle.updateExternalMcp({
    enabled: true,
    httpEnabled: true,
    port: 4999,
  })
  assert.deepEqual(remotePatches, [
    { mcp: { kettu: { external: { enabled: true, httpEnabled: true, port: 4999 } } } },
  ])
  assert.deepEqual(remoteUpdated.settings, { enabled: true, httpEnabled: true, port: 4999 })
  assert.equal(remoteUpdated.external.httpUrl, 'http://127.0.0.1:4999/mcp')

  // 7. Remote editBuiltin merges ONLY the edited slice via remoteAdmin getSettings/updateSettings.
  remotePatches.length = 0
  assert.deepEqual(
    await remoteLifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'builtin',
      name: 'kettu-artifacts',
      enabled: false,
    }),
    { changed: true },
  )
  assert.deepEqual(remotePatches, [{ marketplace: { disabledBuiltinSkills: ['kettu-artifacts'] } }])
  assert.deepEqual(remoteDisabledBuiltinSkills, ['kettu-artifacts'])

  // Built-in skill disabled by MCP group is rejected on remote host too.
  await assert.rejects(
    () =>
      remoteLifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'builtin',
        name: 'kettu-browser',
        enabled: true,
      }),
    { code: 'operation_restricted' },
  )

  // Locked tool and plugins group are rejected; tool/group/preset patch ONLY disabledGroups & disabledTools.
  await assert.rejects(
    () =>
      remoteLifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'tool',
        group: 'sessions',
        name: 'read_kettu_guide',
        enabled: false,
      }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      remoteLifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'group',
        group: 'plugins',
        enabled: false,
      }),
    { code: 'invalid_request' },
  )

  remotePatches.length = 0
  assert.deepEqual(
    await remoteLifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'tool',
      group: 'artifacts',
      name: 'list_artifacts',
      enabled: false,
    }),
    { changed: true },
  )
  assert.deepEqual(remotePatches, [
    { mcp: { kettu: { disabledGroups: ['browser'], disabledTools: ['list_artifacts'] } } },
  ])
  assert.equal('external' in remotePatches[0].mcp.kettu, false)
  assert.equal('off' in remotePatches[0].mcp.kettu, false)

  remotePatches.length = 0
  assert.deepEqual(
    await remoteLifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'group',
      group: 'artifacts',
      enabled: false,
    }),
    { changed: true },
  )
  assert.deepEqual(remotePatches, [
    {
      mcp: {
        kettu: {
          disabledGroups: ['artifacts', 'browser'],
          disabledTools: ['list_artifacts'],
        },
      },
    },
  ])

  remotePatches.length = 0
  assert.deepEqual(
    await remoteLifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'preset',
      preset: 'full',
    }),
    { changed: true },
  )
  assert.deepEqual(remotePatches, [{ mcp: { kettu: { disabledGroups: [], disabledTools: [] } } }])
  assert.equal(remoteExt.port, 4999, 'preset must not overwrite external MCP settings')

  remotePatches.length = 0
  assert.deepEqual(
    await remoteLifecycle.editBuiltin({
      action: 'editBuiltin',
      operation: 'agent',
      agentId: 'codex',
      enabled: true,
    }),
    { changed: true },
  )
  assert.deepEqual(remotePatches, [{ mcp: { kettu: { off: [] } } }])

  await assert.rejects(
    () =>
      remoteLifecycle.editBuiltin({
        action: 'editBuiltin',
        operation: 'preset',
        preset: 'unknown',
      }),
    { code: 'invalid_request' },
  )

  remoteLifecycle.close()
}

export async function verifyLiveMarketMcpScaleAndCopy({
  MarketMcpLifecycle,
  projectExternalMcpStatus,
}) {
  const SERVER_ID = 'io.example/large-multi-mcp'
  const ACTIVE_SESSION = 'sess-active-42'

  // 1. Copyable external MCP fields: long bridgeCommand, >16 long bridgeArgs, long token, empty args.
  const longCmd = `/opt/${'nested-dir/'.repeat(60)}kettu-bridge`
  assert.ok(longCmd.length > 600)
  const manyArgs = Array.from(
    { length: 22 },
    (_, i) => `--arg-${i}=${'segment/'.repeat(40)}val-${i}`,
  )
  assert.ok(manyArgs[0].length > 300)
  const longToken = `kettu_ext_${'a1b2c3d4e5'.repeat(64)}_tail`
  assert.ok(longToken.length > 600)

  const projectedLong = projectExternalMcpStatus({
    enabled: true,
    httpEnabled: true,
    configuredPort: 4568,
    httpUrl: 'http://127.0.0.1:4568/mcp',
    httpPort: 4568,
    httpToken: longToken,
    httpError: null,
    bridgeCommand: longCmd,
    bridgeArgs: manyArgs,
    toolCount: 48,
    activeConnections: 3,
  })
  assert.equal(projectedLong.bridgeCommand, longCmd, 'bridgeCommand must never truncate')
  assert.equal(projectedLong.bridgeArgs.length, 22, 'bridgeArgs must never cap at 16')
  assert.deepEqual(projectedLong.bridgeArgs, manyArgs, 'each bridge arg must remain intact')
  assert.equal(projectedLong.httpToken, longToken, 'bearer token must never truncate')
  assert.equal(projectedLong.httpTokenMasked.includes('••••••••••••'), true)
  assert.equal(projectedLong.httpTokenMasked.includes(longToken), false)

  // Control characters in a bridge arg are dropped rather than corrupted with ellipsis.
  const projectedBadArg = projectExternalMcpStatus({
    enabled: true,
    httpEnabled: false,
    configuredPort: 0,
    httpUrl: null,
    httpPort: null,
    httpToken: null,
    httpError: null,
    bridgeCommand: '/usr/local/bin/kettu-standalone',
    bridgeArgs: ['--ok', 'bad\narg'],
    toolCount: 5,
    activeConnections: 0,
  })
  assert.deepEqual(projectedBadArg.bridgeArgs, ['--ok'])

  // 2. Multi-instance (>32 instances) and large tool diffs (>40 tools, >800B desc, >2400B schema).
  const manyInstances = Array.from({ length: 45 }, (_, i) => ({
    id: `inst-${i}`,
    sharing: i % 3 === 0 ? 'folder' : i % 3 === 1 ? 'all' : 'session',
    running: i % 5 !== 0,
    sessionId: i === 42 ? ACTIVE_SESSION : `sess-other-${i}`,
    startedAt: 1_700_000_000_000 + i * 1000,
    lastCallAt: 1_700_000_100_000 + i * 1000,
    stopsAt: null,
  }))

  const longDesc = `Detailed tool description: ${'word '.repeat(350)}end.`
  assert.ok(longDesc.length > 1500)
  const bigProperties = Object.fromEntries(
    Array.from({ length: 90 }, (_, k) => [
      `field_${k}`,
      { type: 'string', description: `Parameter description for field_${k} with details.` },
    ]),
  )
  const bigSchema = { type: 'object', properties: bigProperties }
  assert.ok(JSON.stringify(bigSchema, null, 2).length > 5000)

  let currentDiffs = Array.from({ length: 55 }, (_, i) => {
    const name = `tool_item_${i}`
    if (i < 25) {
      return {
        name,
        kind: 'added',
        before: null,
        after: {
          name,
          description: i === 0 ? longDesc : `Added ${i}`,
          inputSchema: i === 0 ? bigSchema : {},
        },
      }
    }
    if (i < 50) {
      return {
        name,
        kind: 'changed',
        before: { name, description: `Old ${i}`, inputSchema: { type: 'object' } },
        after: {
          name,
          description: i === 25 ? longDesc : `New ${i}`,
          inputSchema: i === 25 ? bigSchema : { type: 'object', additionalProperties: false },
        },
      }
    }
    return {
      name,
      kind: 'removed',
      before: { name, description: `Removed ${i}`, inputSchema: {} },
      after: null,
    }
  })

  const addedNames = currentDiffs.filter((d) => d.kind === 'added').map((d) => d.name)
  const changedNames = currentDiffs.filter((d) => d.kind === 'changed').map((d) => d.name)
  const removedNames = currentDiffs.filter((d) => d.kind === 'removed').map((d) => d.name)
  // Also ensure >64 names in a single category are never sliced at 64.
  const extraAddedNames = Array.from({ length: 70 }, (_, i) => `tool_extra_${i}`)
  const acceptedCalls = []
  let sessionRouted = true
  const reconnectedCalls = []

  const ctx = {
    profile: path.resolve(process.cwd(), 'mock-profile'),
    locale: () => 'en',
    cloud: () => false,
    emit: () => {},
    session: (rowId) => (rowId === 0 ? ACTIVE_SESSION : ''),
    listed: (sid) => sid === ACTIVE_SESSION,
    port: {
      async request(method, params) {
        switch (method) {
          case 'market.mcpInsight':
            return [
              {
                serverId: SERVER_ID,
                state: { state: 'running', instances: manyInstances.length },
                tools: currentDiffs.map((d) => ({
                  name: d.name,
                  summary: d.name,
                  off: false,
                  held: d.kind !== 'removed',
                  change: d.kind === 'removed' ? null : d.kind,
                })),
                changes: {
                  serverId: SERVER_ID,
                  guard: 'hold',
                  since: 1_700_000_000_000,
                  added: [...addedNames, ...extraAddedNames],
                  changed: changedNames,
                  removed: removedNames,
                },
                agents: [],
              },
            ]
          case 'market.connections':
          case 'market.mcpChecks':
          case 'market.keys':
            return {}
          case 'market.mcpToolChanges':
            return []
          case 'market.mcpInstances':
            return manyInstances
          case 'market.mcpToolDiff':
            return currentDiffs
          case 'market.acceptMcpTools':
            acceptedCalls.push(params)
            currentDiffs = []
            return undefined
          case 'market.checkMcp':
            return undefined
          case 'sessions.mcpServers':
            return [
              {
                serverId: SERVER_ID,
                state: { state: 'running', instances: 45 },
                tools: 55,
                tokens: 12_000,
                off: false,
                routed: sessionRouted,
                project: false,
              },
            ]
          case 'sessions.mcpServer':
            reconnectedCalls.push(params)
            return undefined
          default:
            throw new Error(`Unexpected RPC in scale test: ${method}`)
        }
      },
    },
  }

  const lifecycle = new MarketMcpLifecycle(ctx, {
    isSafeMcpId: () => true,
    sanitizeMultilineText: (v) => String(v ?? ''),
    nonNegInt: (v) => Math.max(0, Math.floor(Number(v) || 0)),
    projectMcpStatus: (insight) => ({ serverId: insight.serverId }),
    projectMcpTool: (tool) => ({ name: tool.name }),
    projectBuiltinMcp: () => null,
  })

  const detail = await lifecycle.loadMcpDetail(0, SERVER_ID)
  assert.ok(detail)
  assert.equal(detail.instances.length, 45, 'must project all 45 instances without 32 cap')
  assert.equal(detail.instances[42].forCurrentSession, true)
  assert.equal(detail.instances[0].forCurrentSession, false)
  assert.equal(
    detail.addedTools.length,
    addedNames.length + extraAddedNames.length,
    'must not slice addedTools at 64',
  )
  assert.equal(detail.toolDiffTruncated, false, 'large valid diffs must not be marked truncated')
  assert.equal(detail.toolDiffs.length, 55, 'must preserve all 55 tool diffs without 40 cap')
  assert.equal(
    detail.toolDiffs[0].afterDescription,
    longDesc,
    'long diff description must not truncate',
  )
  assert.ok(detail.toolDiffs[0].afterSchema.length > 5000, 'large JSON schema must not truncate')
  assert.equal(detail.toolDiffs[25].beforeDescription, 'Old 25')
  assert.equal(detail.toolDiffs[25].afterDescription, longDesc)
  assert.ok(detail.diffReviewHandle, 'valid diffReviewHandle must be issued for large diffs')

  // Accept all 50 added+changed tools in one atomic call (>40 tools).
  const toAccept = [...addedNames, ...changedNames]
  assert.equal(toAccept.length, 50)
  const accepted = await lifecycle.acceptMcpTools(0, SERVER_ID, detail.diffReviewHandle, toAccept)
  assert.equal(accepted.acceptedNames.length, 50)
  assert.equal(acceptedCalls.length, 1)
  assert.equal(acceptedCalls[0].names.length, 50)
  assert.ok(
    typeof acceptedCalls[0].expectedDiffDigest === 'string' &&
      acceptedCalls[0].expectedDiffDigest.length === 64,
  )

  // Replay of consumed handle is rejected.
  await assert.rejects(
    () => lifecycle.acceptMcpTools(0, SERVER_ID, detail.diffReviewHandle, [addedNames[0]]),
    { code: 'not_found' },
  )

  // Live schema drift between review and accept is rejected with conflict.
  currentDiffs = [
    {
      name: 'drift_tool',
      kind: 'added',
      before: null,
      after: { name: 'drift_tool', description: 'v1', inputSchema: {} },
    },
  ]
  const driftDetail = await lifecycle.loadMcpDetail(0, SERVER_ID)
  assert.ok(driftDetail.diffReviewHandle)
  currentDiffs = [
    {
      name: 'drift_tool',
      kind: 'added',
      before: null,
      after: { name: 'drift_tool', description: 'v2-mutated', inputSchema: {} },
    },
  ]
  await assert.rejects(
    () => lifecycle.acceptMcpTools(0, SERVER_ID, driftDetail.diffReviewHandle, ['drift_tool']),
    { code: 'conflict' },
  )

  // Reconnect works directly when routed, and rejects with conflict when not routed.
  const reconnected = await lifecycle.reconnectSessionMcp(0, SERVER_ID)
  assert.equal(reconnected.action, 'reconnectSessionMcp')
  assert.deepEqual(reconnectedCalls, [
    { sessionId: ACTIVE_SESSION, serverId: SERVER_ID, action: 'reconnect' },
  ])
  sessionRouted = false
  await assert.rejects(() => lifecycle.reconnectSessionMcp(0, SERVER_ID), { code: 'conflict' })

  lifecycle.close()
}

export async function verifyLiveMarketCliAgents({
  MarketMcpLifecycle,
  parseCliAgentsPatch,
  projectCliAgentsCommand,
  desktopFields,
  settingsSchema,
  DEFAULT_SETTINGS,
}) {
  // 1. Desktop settings projection exposes `cli.agents`.
  assert.deepEqual(desktopFields.cli, ['agents'])

  // 2. Patch parser enforces strict boolean `enabled` and rejects unexpected fields.
  assert.deepEqual(parseCliAgentsPatch({ enabled: true }), { enabled: true })
  assert.deepEqual(parseCliAgentsPatch({ enabled: false }), { enabled: false })
  assert.throws(() => parseCliAgentsPatch({}), { code: 'invalid_request' })
  assert.throws(() => parseCliAgentsPatch({ enabled: 'yes' }), { code: 'invalid_request' })
  assert.throws(() => parseCliAgentsPatch({ enabled: true, extra: 1 }), {
    code: 'unexpected_field',
  })

  // 3. Command projection preserves long paths/args intact and rejects control characters atomically.
  const longCmd = `C:\\Program Files\\Kettu\\${'nested\\'.repeat(20)}kettu-mcp-bridge.exe`
  const longArgs = ['agents', '--data', 'C:\\Users\\Alice Smith\\AppData\\Roaming\\Kettu GPUI Dev']
  assert.deepEqual(projectCliAgentsCommand({ command: longCmd, args: longArgs }), {
    command: longCmd,
    args: longArgs,
  })
  assert.equal(projectCliAgentsCommand(null), null)
  assert.equal(projectCliAgentsCommand(undefined), null)
  assert.equal(projectCliAgentsCommand({ command: '', args: ['agents'] }), null)
  assert.equal(projectCliAgentsCommand({ command: 'kettu\n', args: ['agents'] }), null)
  assert.equal(
    projectCliAgentsCommand({ command: 'kettu', args: ['agents', '--data', 'bad\npath'] }),
    null,
    'control characters in any arg must reject the whole command instead of dropping positional flags',
  )

  // 4. Local lifecycle projects status.cli, toggles cli.agents.enabled independently from external MCP.
  let profileBound = false
  let currentSettings = structuredClone(DEFAULT_SETTINGS)
  let hostCli = {
    command: 'C:\\Program Files\\Kettu\\kettu-mcp-bridge.exe',
    args: ['agents', '--data', 'C:\\Users\\Alice\\AppData\\Roaming\\Kettu GPUI Dev'],
  }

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
    emit: () => {},
    session: () => '',
    listed: () => false,
    port: {
      async request(method) {
        if (method === 'mcp.status' || method === 'mcp.retry') {
          return {
            servers: [
              {
                name: 'kettu',
                title: 'Kettu',
                builtIn: true,
                running: true,
                error: null,
                tools: [],
              },
            ],
            places: [],
            external: {
              enabled: currentSettings.mcp.kettu.external?.enabled === true,
              httpEnabled: true,
              configuredPort: 0,
              httpUrl: null,
              httpPort: null,
              httpToken: null,
              httpError: null,
              bridgeCommand: 'kettu',
              bridgeArgs: ['mcp', 'connect', 'kettu'],
              toolCount: 8,
              activeConnections: 0,
            },
            cli: hostCli,
          }
        }
        throw new Error(`Unexpected RPC in CLI agents test: ${method}`)
      },
    },
  }

  const localSettings = {
    snapshot: () => currentSettings,
    async mutate(transform) {
      currentSettings = transform(currentSettings)
    },
  }

  const helpers = {
    isSafeMcpId: () => true,
    sanitizeMultilineText: (v) => String(v ?? ''),
    nonNegInt: (v) => Number(v) || 0,
    projectMcpStatus: () => null,
    projectMcpTool: () => null,
    projectBuiltinMcp: (status) =>
      status?.servers?.[0]
        ? { name: status.servers[0].name, running: status.servers[0].running }
        : null,
  }

  const lifecycle = new MarketMcpLifecycle(ctx, helpers, { settings: localSettings })

  await assert.rejects(() => lifecycle.updateCliAgents({ enabled: true }), {
    code: 'operation_restricted',
  })
  profileBound = true

  const loaded = await lifecycle.loadExternalMcpStatus()
  assert.deepEqual(loaded.cli, hostCli)
  assert.deepEqual(loaded.cliSettings, { enabled: false })
  assert.equal(loaded.canEditCli, true)
  assert.equal(loaded.settings.enabled, false)

  const enabledRes = await lifecycle.updateCliAgents({ enabled: true })
  assert.equal(enabledRes.action, 'updateCliAgents')
  assert.deepEqual(enabledRes.cli, hostCli)
  assert.deepEqual(enabledRes.cliSettings, { enabled: true })
  assert.equal(enabledRes.canEditCli, true)
  assert.equal(currentSettings.cli.agents.enabled, true)
  assert.equal(
    currentSettings.mcp.kettu.external.enabled,
    false,
    'enabling cli.agents must not enable external MCP',
  )

  // Toggling external MCP must keep cli.agents.enabled intact.
  const extRes = await lifecycle.updateExternalMcp({ enabled: true })
  assert.equal(extRes.settings.enabled, true)
  assert.deepEqual(extRes.cliSettings, { enabled: true })
  assert.equal(currentSettings.cli.agents.enabled, true)

  // Missing CLI command (null) is projected as null and turning off still succeeds.
  hostCli = null
  const disabledRes = await lifecycle.updateCliAgents({ enabled: false })
  assert.equal(disabledRes.cli, null)
  assert.deepEqual(disabledRes.cliSettings, { enabled: false })
  assert.equal(currentSettings.cli.agents.enabled, false)
  assert.equal(
    currentSettings.mcp.kettu.external.enabled,
    true,
    'disabling cli.agents must not disable external MCP',
  )

  const retried = await lifecycle.retryBuiltinMcp()
  assert.equal(retried.cli, null)

  lifecycle.close()

  // 5. Paired remote hosts can never view local CLI command or toggle cli.agents.enabled.
  hostCli = { command: 'kettu', args: ['agents'] }
  const remoteLifecycle = new MarketMcpLifecycle(ctx, helpers, {
    remoteAdmin: {
      async getSettings() {
        return { mcp: { kettu: { external: { enabled: false, httpEnabled: true, port: 0 } } } }
      },
      async updateSettings() {
        return {}
      },
    },
  })
  const remoteStatus = await remoteLifecycle.loadExternalMcpStatus()
  assert.equal(remoteStatus.cli, null)
  assert.deepEqual(remoteStatus.cliSettings, { enabled: false })
  assert.equal(remoteStatus.canEditCli, false)
  await assert.rejects(() => remoteLifecycle.updateCliAgents({ enabled: true }), {
    code: 'operation_restricted',
  })
  remoteLifecycle.close()

  // 6. Schema + host propagation contract: cli.agents reaches AgentHost independently from external MCP.
  const baseParsed = settingsSchema.parseSettingsFile({ version: 1 }).settings
  assert.deepEqual(baseParsed.cli, { agents: { enabled: false } })
  const projectedKeys = desktopFields.cli
  assert.deepEqual(projectedKeys, ['agents'])
  const cliPatch = settingsSchema.validateSettingsPatch({ cli: { agents: { enabled: true } } })
  const mergedOn = settingsSchema.mergeSettings(baseParsed, cliPatch)
  const changed = settingsSchema.changedSections(baseParsed, mergedOn)
  assert.equal(changed.has('cli'), true)
  assert.equal(settingsSchema.reachesHost(changed), true)
  assert.deepEqual(settingsSchema.hostSettings(mergedOn, 'en').cli, { agents: { enabled: true } })
  assert.equal(mergedOn.mcp.kettu.external.enabled, false)
  const roundTripped = settingsSchema.parseSettingsFile(JSON.parse(JSON.stringify(mergedOn)))
  assert.deepEqual(roundTripped.settings.cli, { agents: { enabled: true } })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [
    { module: marketMod },
    { module: callsMod },
    { module: mcpMod },
    { module: settingsMod },
    { module: fieldsMod },
    { module: schemaMod },
  ] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-market.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'live-market-calls.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'live-market-mcp.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'live-settings-fields.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(
      path.resolve(import.meta.dirname, '../../../src/host-services/settings-schema.ts'),
      {
        resolve,
        logLevel: 'silent',
      },
    ),
  ])
  await verifyLiveMarketMcpOAuth({
    MarketService: marketMod.MarketService,
    sanitizeDeviceVerificationLocation: callsMod.sanitizeDeviceVerificationLocation,
  })
  await verifyLiveMarketMcpExtras({
    MarketMcpLifecycle: mcpMod.MarketMcpLifecycle,
    isSafeMcpNoticeId: mcpMod.isSafeMcpNoticeId,
    maskExternalMcpToken: mcpMod.maskExternalMcpToken,
    parseExternalMcpPatch: mcpMod.parseExternalMcpPatch,
    projectExternalMcpStatus: mcpMod.projectExternalMcpStatus,
    DEFAULT_SETTINGS: settingsMod.DEFAULT_SETTINGS,
  })
  await verifyLiveMarketMcpScaleAndCopy({
    MarketMcpLifecycle: mcpMod.MarketMcpLifecycle,
    projectExternalMcpStatus: mcpMod.projectExternalMcpStatus,
  })
  await verifyLiveMarketCliAgents({
    MarketMcpLifecycle: mcpMod.MarketMcpLifecycle,
    parseCliAgentsPatch: mcpMod.parseCliAgentsPatch,
    projectCliAgentsCommand: mcpMod.projectCliAgentsCommand,
    desktopFields: fieldsMod.desktopFields,
    settingsSchema: schemaMod,
    DEFAULT_SETTINGS: settingsMod.DEFAULT_SETTINGS,
  })
  console.log('Live market MCP OAuth, extras, scale, copy & CLI agents checks passed.')
}
