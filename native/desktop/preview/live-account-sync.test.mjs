// Isolated tests for live-account-sync.ts: wire validation, response projection,
// locked-down official KettuCloudSyncBackend, and safe local clipboard helper.
// Uses pure mocks only — never touches real accounts, network, or system clipboard.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const { AbortController, AbortSignal, Headers, Response } = globalThis

export async function verifyLiveAccountSync(mod) {
  const {
    OFFICIAL_SYNC_ORIGIN,
    copyRecoveryCodeToClipboard,
    createOfficialSyncBackend,
    parseTakeoverBotRequest,
    projectWireSyncSnapshot,
    projectWireTakeoverBotResult,
    resolveClipboardCandidates,
    validateOfficialSyncUrl,
    validateSyncWireRequest,
  } = mod

  const secretToken = 'sync-access-token-canary-987654'
  const refreshedToken = 'sync-access-token-refreshed-456789'
  const secretCode = 'KTSK-ABCD-EFGH-JKMN-PQRS-TVWX-YZ23-4567'
  const secretAccountId = 'acct-secret-id-canary'
  const invalidReq = { name: 'PreviewError', code: 'invalid_request' }
  const reqFailed = { name: 'PreviewError', code: 'request_failed' }
  const restricted = { name: 'PreviewError', code: 'operation_restricted' }

  const preferences = {
    enabled: true,
    relayPush: true,
    settings: false,
    clientPrefs: true,
    layout: false,
    usage: false,
    terminal: false,
  }
  const configure = { action: 'syncConfigure', confirmed: true, revision: 7, preferences }
  assert.equal(validateSyncWireRequest(configure), 'syncConfigure')
  for (const invalid of [
    { ...configure, confirmed: false },
    { ...configure, preferences: undefined },
    { ...configure, preferences: { ...preferences, credentials: true } },
    { ...configure, preferences: { ...preferences, clientRemote: true } },
    { ...configure, preferences: { ...preferences, terminal: true } },
    { ...configure, preferences: { ...preferences, enabled: 1 } },
    { ...configure, hostId: 'peer' },
  ])
    assert.throws(() => validateSyncWireRequest(invalid), invalidReq)

  const starter = { settings: true, clientPrefs: true, themes: false }
  const fresh = { action: 'syncEnableFresh', revision: 3, confirmed: true, starter }
  assert.equal(validateSyncWireRequest(fresh), 'syncEnableFresh')
  for (const change of [
    { confirmed: false },
    { starter: { ...starter, secrets: true } },
    { account: secretAccountId },
  ])
    assert.throws(() => validateSyncWireRequest({ ...fresh, ...change }), invalidReq)
  for (const action of ['syncResetReview', 'syncResetVault']) {
    const command = { action, confirmed: true, revision: 8 }
    assert.equal(validateSyncWireRequest(command), action)
    for (const extra of [
      { confirmed: false },
      { revision: undefined },
      { force: true },
      { accountId: secretAccountId },
      { backendId: 'kettu-cloud' },
      { vaultGeneration: 2 },
    ])
      assert.throws(() => validateSyncWireRequest({ ...command, ...extra }), invalidReq)
  }
  const reset = {
    action: 'sync',
    state: 'ready',
    revision: 9,
    hasKey: true,
    preferences,
    resetReview: true,
  }
  assert.deepEqual(projectWireSyncSnapshot(reset), reset)
  const pausedReset = {
    ...reset,
    preferences: { ...preferences, enabled: false },
  }
  assert.deepEqual(projectWireSyncSnapshot(pausedReset), pausedReset)
  const genHandoff = {
    action: 'sync',
    state: 'error',
    revision: 11,
    hasKey: true,
    problem: 'generation',
    handoffPeers: ['Workstation'],
  }
  assert.deepEqual(projectWireSyncSnapshot(genHandoff), genHandoff)
  const stats = { objects: 6, domains: 2 }
  assert.deepEqual(
    projectWireSyncSnapshot({ ...reset, statistics: { ...stats, secretAccountId } }).statistics,
    stats,
  )
  assert.throws(
    () => projectWireSyncSnapshot({ ...reset, statistics: { objects: 2, domains: 3 } }),
    reqFailed,
  )
  for (const extra of [
    { preferences: undefined },
    { hasKey: false },
    { problem: 'storage' },
    { resetReview: 'true' },
    { resetCompleted: true },
    { state: 'no-key' },
  ])
    assert.throws(() => projectWireSyncSnapshot({ ...reset, ...extra }), reqFailed)
  const completed = {
    action: 'sync',
    state: 'no-key',
    revision: 10,
    hasKey: false,
    resetCompleted: true,
  }
  assert.deepEqual(projectWireSyncSnapshot(completed), completed)
  for (const extra of [{ problem: 'reset-local' }, { hasKey: true }, { resetCompleted: 'true' }])
    assert.throws(() => projectWireSyncSnapshot({ ...completed, ...extra }), reqFailed)

  // 1b. takeoverBot wire validation and output projection
  assert.equal(parseTakeoverBotRequest(null), null)
  assert.equal(parseTakeoverBotRequest({ action: 'syncStatus' }), null)
  assert.deepEqual(parseTakeoverBotRequest({ action: 'takeoverBot', botId: 'bot-abc12345' }), {
    action: 'takeoverBot',
    botId: 'bot-abc12345',
  })
  assert.deepEqual(
    parseTakeoverBotRequest({ action: 'takeoverBot', botId: 'bot-abc12345', fallback: null }),
    {
      action: 'takeoverBot',
      botId: 'bot-abc12345',
    },
  )
  const parsedFallback = parseTakeoverBotRequest({
    action: 'takeoverBot',
    botId: 'bot-abc12345',
    fallback: {
      name: 'Ops Coordinator',
      handle: 'ops',
      description: 'Watches nightly builds',
      avatar: { kind: 'image', file: 'avatar.png' },
      agentId: 'codex',
      model: 'gpt-5',
      effort: 'high',
      roleMarkdown: '# Ops\nWatch logs.',
      limits: {
        maxConcurrent: 2,
        maxDaily: 50,
        timeLimitMinutes: 30,
        maxUnattendedRounds: 10,
        inactivityLimitMinutes: null,
      },
    },
  })
  assert.equal(parsedFallback.action, 'takeoverBot')
  assert.equal(parsedFallback.botId, 'bot-abc12345')
  assert.deepEqual(parsedFallback.fallback.avatar, {
    kind: 'preset',
    preset: 'fox',
    palette: 'fox',
  })
  assert.equal(parsedFallback.fallback.agentId, 'codex')
  assert.equal(parsedFallback.fallback.limits.maxDaily, 50)
  for (const badTakeover of [
    { action: 'takeoverBot' },
    { action: 'takeoverBot', botId: '../bad-id' },
    { action: 'takeoverBot', botId: 'host-1::bot-abc12345' },
    { action: 'takeoverBot', botId: 'bot_abc123' },
    { action: 'takeoverBot', botId: 'bot-abc12345', hostId: 'spoofed' },
    { action: 'takeoverBot', botId: 'bot-abc12345', confirmed: true },
    { action: 'takeoverBot', botId: 'bot-abc12345', fallback: 'not-an-object' },
    { action: 'takeoverBot', botId: 'bot-abc12345', fallback: [] },
    {
      action: 'takeoverBot',
      botId: 'bot-abc12345',
      fallback: { name: 'Ops', handle: 'ops', agentId: 'unknown-harness' },
    },
    {
      action: 'takeoverBot',
      botId: 'bot-abc12345',
      fallback: { name: '', handle: 'ops', agentId: 'codex' },
    },
  ]) {
    assert.throws(() => parseTakeoverBotRequest(badTakeover), invalidReq)
  }

  assert.deepEqual(
    projectWireTakeoverBotResult({
      action: 'takeoverBot',
      botId: 'bot-abc12345',
      source: 'backup',
      synced: true,
      recoveryCode: secretCode,
      accountId: secretAccountId,
      sync: {
        action: 'sync',
        revision: 4,
        state: 'ready',
        hasKey: true,
        secretAccountId,
      },
    }),
    {
      action: 'takeoverBot',
      botId: 'bot-abc12345',
      source: 'backup',
      synced: true,
      sync: {
        action: 'sync',
        revision: 4,
        state: 'ready',
        hasKey: true,
      },
    },
  )
  for (const badResult of [
    null,
    { action: 'sync', botId: 'bot-abc12345', source: 'backup', synced: true },
    { action: 'takeoverBot', botId: 'bad', source: 'backup', synced: true },
    { action: 'takeoverBot', botId: 'bot-abc12345', source: 'other', synced: true },
    { action: 'takeoverBot', botId: 'bot-abc12345', source: 'fallback', synced: 'yes' },
    {
      action: 'takeoverBot',
      botId: 'bot-abc12345',
      source: 'backup',
      synced: true,
      sync: { action: 'sync', revision: -1, state: 'ready', hasKey: true },
    },
  ]) {
    assert.throws(() => projectWireTakeoverBotResult(badResult), reqFailed)
  }

  // 1. Wire request validation
  assert.equal(validateSyncWireRequest(null), null)
  assert.equal(validateSyncWireRequest([]), null)
  assert.equal(validateSyncWireRequest({}), null)
  assert.equal(validateSyncWireRequest({ action: 'status' }), null)
  assert.equal(validateSyncWireRequest({ action: 'syncReset' }), null)
  assert.equal(validateSyncWireRequest(Object.create({ action: 'syncStatus' })), null)

  assert.equal(validateSyncWireRequest({ action: 'syncStatus' }), 'syncStatus')
  assert.equal(
    validateSyncWireRequest({ action: 'syncCreate', confirmed: true, revision: 0 }),
    'syncCreate',
  )
  assert.equal(
    validateSyncWireRequest({ action: 'syncCopy', confirmed: true, revision: 4 }),
    'syncCopy',
  )
  assert.equal(
    validateSyncWireRequest({ action: 'syncNow', confirmed: true, revision: 12 }),
    'syncNow',
  )
  assert.equal(
    validateSyncWireRequest({
      action: 'syncRestore',
      confirmed: true,
      revision: 3,
      recoveryCode: secretCode,
    }),
    'syncRestore',
  )

  for (const bad of [
    { action: 'syncStatus', extra: true },
    { action: 'syncStatus', confirmed: true },
    { action: 'syncCreate' },
    { action: 'syncCreate', confirmed: false, revision: 1 },
    { action: 'syncCreate', confirmed: 'true', revision: 1 },
    { action: 'syncCreate', confirmed: true, revision: -1 },
    { action: 'syncCreate', confirmed: true, revision: 1.5 },
    { action: 'syncCreate', confirmed: true, revision: Number.NaN },
    { action: 'syncCreate', confirmed: true, revision: 1, extra: 1 },
    { action: 'syncCopy', confirmed: true, revision: 1, recoveryCode: secretCode },
    { action: 'syncNow', confirmed: true, revision: 1, acceptReset: true },
    { action: 'syncNow', confirmed: true, revision: 1, extras: ['unknown'] },
    { action: 'syncNow', confirmed: true, revision: 1, extras: ['clientLocal'] },
    { action: 'syncNow', confirmed: true, revision: 1, extras: ['clientOnly'] },
    {
      action: 'syncNow',
      confirmed: true,
      revision: 1,
      extras: ['clientOnly', 'clientPrefs', 'layout'],
    },
    {
      action: 'syncNow',
      confirmed: true,
      revision: 1,
      extras: ['clientPrefs', 'clientRemote', 'clientLocal'],
    },
    { action: 'syncRollback', confirmed: true, revision: 1, backup: 0, extras: ['clientPrefs'] },
    { action: 'syncNow', confirmed: true, revision: 1, extras: ['usage', 'usage'] },
    { action: 'syncCopy', confirmed: true, revision: 1, extras: ['layout'] },
    { action: 'syncRollback', confirmed: true, revision: 1, backup: '../path' },
    { action: 'syncRollback', confirmed: true, revision: 1, backup: 10 },
    { action: 'syncRollback', confirmed: true, revision: 1 },
    { action: 'syncRestore', confirmed: true, revision: 1 },
    { action: 'syncRestore', confirmed: true, revision: 1, recoveryCode: 123 },
    { action: 'syncRestore', confirmed: true, revision: 1, recoveryCode: 'A'.repeat(1025) },
    { action: 'syncRestore', confirmed: true, revision: 1, recoveryCode: secretCode, extra: 1 },
  ]) {
    assert.throws(() => validateSyncWireRequest(bad), invalidReq)
  }

  // 2. Wire response projection strips unexpected fields (no secrets/PII/accountId)
  const projected = projectWireSyncSnapshot({
    action: 'sync',
    revision: 7,
    state: 'ready',
    hasKey: true,
    lastSyncAt: 1700000000000,
    pulled: 2,
    pushed: 1,
    backupCount: 3,
    copied: true,
    problem: 'clipboard',
    recoveryCode: secretCode,
    accountId: secretAccountId,
    token: secretToken,
    email: 'dev@example.test',
  })
  assert.deepEqual(projected, {
    action: 'sync',
    revision: 7,
    state: 'ready',
    hasKey: true,
    lastSyncAt: 1700000000000,
    pulled: 2,
    pushed: 1,
    backupCount: 3,
    problem: 'clipboard',
    copied: true,
  })
  const configured = { ...projected, preferences, relayAvailable: true, relayFailed: false }
  assert.deepEqual(projectWireSyncSnapshot({ ...configured, token: secretToken }), configured)
  for (const bad of [
    { ...configured, hasKey: false },
    { ...configured, relayAvailable: secretCode },
    { ...configured, preferences: { ...preferences, accountId: secretAccountId } },
    { ...configured, preferences: { ...preferences, clientLocal: true } },
  ])
    assert.throws(() => projectWireSyncSnapshot(bad), reqFailed)
  const rollback = {
    action: 'syncRollback',
    confirmed: true,
    revision: 7,
    backup: 0,
    extras: ['layout', 'usage'],
  }
  assert.equal(validateSyncWireRequest(rollback), 'syncRollback')
  const reviewed = {
    action: 'sync',
    revision: 8,
    state: 'error',
    hasKey: true,
    problem: 'conflict',
    clientConflict: { fields: ['general.language', 'appearance.zoom'], usage: false },
  }
  assert.deepEqual(
    projectWireSyncSnapshot({
      ...reviewed,
      clientConflict: { ...reviewed.clientConflict, remoteValue: secretCode },
    }),
    reviewed,
  )
  for (const fields of [
    ['general.strictPermissions'],
    ['usage.tokenUnit'],
    ['appearance.zoom', 'appearance.zoom'],
    [],
  ]) {
    assert.throws(
      () =>
        projectWireSyncSnapshot({
          ...reviewed,
          clientConflict: { fields, usage: false },
        }),
      reqFailed,
    )
  }
  assert.throws(() => projectWireSyncSnapshot({ ...reviewed, state: 'ready' }), reqFailed)
  assert.equal(
    validateSyncWireRequest({
      action: 'syncNow',
      confirmed: true,
      revision: 8,
      extras: ['terminal', 'clientPrefs', 'clientLocal'],
    }),
    'syncNow',
  )
  const rawMeta = {
    ...projected,
    backupCount: 1,
    backups: [{ createdAt: 12345, sizeBytes: 222, id: secretToken, path: secretAccountId }],
    usedBytes: 125,
    quotaBytes: 130,
    rolledBack: true,
  }
  const projectedMeta = projectWireSyncSnapshot(rawMeta)
  assert.deepEqual(projectedMeta.backups, [{ createdAt: 12345, sizeBytes: 222 }])
  assert.equal(projectedMeta.rolledBack, true)
  assert.equal(projectedMeta.usedBytes, 125)
  assert.equal(projectedMeta.quotaBytes, 130)
  assert.throws(() => projectWireSyncSnapshot({ ...rawMeta, usedBytes: -1 }), reqFailed)
  assert.throws(() => projectWireSyncSnapshot({ ...rawMeta, backupCount: 2 }), reqFailed)
  assert.throws(
    () =>
      projectWireSyncSnapshot({ ...rawMeta, backups: [{ createdAt: secretCode, sizeBytes: 1 }] }),
    reqFailed,
  )
  const projectedJson = JSON.stringify(projected)
  assert.ok(!projectedJson.includes(secretCode))
  assert.ok(!projectedJson.includes(secretAccountId))
  assert.ok(!projectedJson.includes(secretToken))

  for (const state of ['cloud-off', 'signed-out', 'unavailable', 'no-key', 'ready', 'error']) {
    const snap = projectWireSyncSnapshot({ action: 'sync', revision: 1, state, hasKey: false })
    assert.equal(snap.state, state)
  }
  for (const problem of [
    'network',
    'storage',
    'account',
    'key',
    'vault-not-empty',
    'generation',
    'conflict',
    'clipboard',
    'sync',
    'permissions',
  ]) {
    const snap = projectWireSyncSnapshot({
      action: 'sync',
      revision: 1,
      state: 'error',
      hasKey: false,
      problem,
    })
    assert.equal(snap.problem, problem)
  }
  for (const bad of [
    null,
    {},
    { action: 'other', revision: 1, state: 'ready', hasKey: true },
    { action: 'sync', revision: -1, state: 'ready', hasKey: true },
    { action: 'sync', revision: 1, state: 'unknown', hasKey: true },
    { action: 'sync', revision: 1, state: 'ready', hasKey: 'yes' },
    { action: 'sync', revision: 1, state: 'error', hasKey: false, problem: 'boom' },
    { action: 'sync', revision: 1, state: 'ready', hasKey: true, copied: 'true' },
    { action: 'sync', revision: 1, state: 'ready', hasKey: true, pulled: -1 },
  ]) {
    assert.throws(() => projectWireSyncSnapshot(bad), reqFailed)
  }

  // 3. Official sync URL validation
  assert.equal(
    validateOfficialSyncUrl(`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/status`, 'GET'),
    `${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/status`,
  )
  assert.equal(
    validateOfficialSyncUrl(
      `${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items?domain=settings&since=12&includeDeleted=1`,
      'GET',
    ),
    `${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items?domain=settings&since=12&includeDeleted=1`,
  )
  assert.equal(
    validateOfficialSyncUrl(`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/prefs`, 'PUT'),
    `${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/prefs`,
  )
  for (const [url, method] of [
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/reset`, 'POST'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/reset`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/me`, 'GET'],
    ['https://evil.example/api/v1/sync/status', 'GET'],
    ['http://www.kettu.sh/api/v1/sync/status', 'GET'],
    [`https://user:pass@www.kettu.sh/api/v1/sync/status`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/status?foo=1`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/status#frag`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/status`, 'POST'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items?evil=1`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items?domain=invalid-domain`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items?since=-1`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/..`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/%2e%2e`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/a%2fb`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/prefs/extra`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/prefs?q=1`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/unknown/prefs`, 'GET'],
    [`${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/items/settings/prefs`, 'POST'],
  ]) {
    assert.throws(() => validateOfficialSyncUrl(url, method), {
      name: 'SyncBackendError',
      code: 'network',
    })
  }

  // 4. Official KettuCloudSyncBackend wrapper: scoping, 401 refresh, redirect block, reset block, abort/timeout
  assert.throws(
    () =>
      createOfficialSyncBackend({
        deviceId: 'bad\r\ndevice',
        accountId: secretAccountId,
        signal: new AbortController().signal,
        isActive: () => true,
        withAccessToken: async () => {
          throw new Error('should not run')
        },
        request: async () => {
          throw new Error('should not run')
        },
      }),
    restricted,
  )

  {
    const controller = new AbortController()
    let active = true
    let mode = 'ok'
    let authAttempts = 0
    const seenRequests = []
    let tokenRefreshCount = 0

    const backend = createOfficialSyncBackend({
      deviceId: 'dev-001',
      accountId: secretAccountId,
      signal: controller.signal,
      isActive: () => active,
      timeoutMs: 200,
      withAccessToken: async (call, refused) => {
        authAttempts += 1
        try {
          return await call(secretToken)
        } catch (error) {
          if (!refused(error)) throw error
          tokenRefreshCount += 1
          return await call(refreshedToken)
        }
      },
      request: async (url, init) => {
        const headers = new Headers(init.headers)
        seenRequests.push({
          url,
          method: init.method,
          redirect: init.redirect,
          auth: headers.get('authorization'),
          deviceId: headers.get('x-sync-device-id'),
        })
        if (mode === 'refresh-once' && headers.get('authorization') === `Bearer ${secretToken}`) {
          return Response.json({ error: 'unauthorized', message: secretToken }, { status: 401 })
        }
        if (mode === 'always-401') {
          return Response.json({ error: 'unauthorized', message: secretAccountId }, { status: 401 })
        }
        if (mode === 'redirect') {
          return new Response(null, {
            status: 302,
            headers: { location: 'https://evil.example/steal' },
          })
        }
        if (mode === 'server-error-with-secret') {
          return Response.json(
            { error: 'internal', message: `leak ${secretToken} ${secretAccountId}` },
            { status: 500 },
          )
        }
        if (mode === 'hang') {
          return await new Promise((_resolve, reject) => {
            init.signal.addEventListener('abort', () => reject(new Error(`raw ${secretToken}`)), {
              once: true,
            })
          })
        }
        if (mode === 'deactivate-mid-flight') {
          active = false
          return Response.json({
            enabled: true,
            vaultGeneration: 1,
            cursor: 0,
            usedBytes: 0,
            quotaBytes: 1024,
          })
        }
        if (url.endsWith('/status')) {
          return Response.json({
            enabled: true,
            vaultGeneration: 2,
            cursor: 5,
            usedBytes: 128,
            quotaBytes: 4096,
            itemCount: 1,
          })
        }
        if (init.method === 'PUT') {
          return Response.json({
            etag: 'etag-1',
            revision: 6,
            updatedAt: 1700000001000,
            vaultGeneration: 2,
            usedBytes: 256,
          })
        }
        return Response.json({ vaultGeneration: 2, nextCursor: 6, items: [] })
      },
    })

    assert.equal(backend.id, 'kettu-cloud')

    // reset() is strictly blocked with zero token or network calls.
    await assert.rejects(() => backend.reset(), restricted)
    assert.equal(authAttempts, 0)
    assert.equal(seenRequests.length, 0)

    // Normal status() succeeds with official URL, redirect: 'error', and scoped Bearer token.
    const status = await backend.status()
    assert.equal(status.vaultGeneration, 2)
    assert.equal(status.itemCount, 1)
    assert.equal(seenRequests.at(-1).url, `${OFFICIAL_SYNC_ORIGIN}/api/v1/sync/status`)
    assert.equal(seenRequests.at(-1).redirect, 'error')
    assert.equal(seenRequests.at(-1).auth, `Bearer ${secretToken}`)

    // 401 triggers one refresh and retries cleanly on PUT with body intact.
    mode = 'refresh-once'
    const putRes = await backend.put({
      domain: 'settings',
      itemId: 'preferences',
      schemaVersion: 1,
      vaultGeneration: 2,
      ciphertext: new Uint8Array([1, 2, 3, 4]),
    })
    assert.equal(putRes.ok, true)
    assert.equal(tokenRefreshCount, 1)
    assert.equal(seenRequests.at(-1).auth, `Bearer ${refreshedToken}`)
    assert.equal(seenRequests.at(-1).deviceId, 'dev-001')

    // Persistent 401 maps to sanitized SyncBackendError('unauthorized') without leaking server text.
    mode = 'always-401'
    await assert.rejects(
      () => backend.status(),
      (err) =>
        err.name === 'SyncBackendError' &&
        err.code === 'unauthorized' &&
        err.status === 401 &&
        !err.message.includes(secretAccountId),
    )

    // Redirect (302) is blocked and never followed.
    mode = 'redirect'
    await assert.rejects(
      () => backend.status(),
      (err) =>
        err.name === 'SyncBackendError' &&
        err.code === 'network' &&
        !err.message.includes('evil.example'),
    )

    // Server error messages containing secrets are scrubbed.
    mode = 'server-error-with-secret'
    await assert.rejects(
      () => backend.list({ domain: 'settings' }),
      (err) =>
        err.name === 'SyncBackendError' &&
        err.code === 'http_error' &&
        !err.message.includes(secretToken) &&
        !err.message.includes(secretAccountId),
    )

    // Timeout aborts hung request and scrubs raw transport errors.
    mode = 'hang'
    await assert.rejects(
      () => backend.status(),
      (err) =>
        err.name === 'SyncBackendError' &&
        err.code === 'network' &&
        !err.message.includes(secretToken),
    )

    // Deactivation mid-flight rejects instead of committing stale response.
    mode = 'deactivate-mid-flight'
    await assert.rejects(() => backend.status(), {
      name: 'SyncBackendError',
      code: 'unauthorized',
    })
    active = true

    // External AbortSignal cancels hung request immediately with AbortError.
    mode = 'hang'
    const pending = backend.status()
    controller.abort()
    await assert.rejects(() => pending, { name: 'AbortError' })

    // Already-aborted backend never touches token or network.
    const countBefore = seenRequests.length
    await assert.rejects(() => backend.status(), { name: 'AbortError' })
    assert.equal(seenRequests.length, countBefore)
  }

  // 5. Clipboard helper resolution and mock execution (never touches real clipboard)
  assert.deepEqual(resolveClipboardCandidates('win32', { SystemRoot: 'D:\\Windows' }), [
    { command: 'D:\\Windows\\System32\\clip.exe', args: [] },
  ])
  assert.deepEqual(resolveClipboardCandidates('win32', { SystemRoot: '..\\evil' }), [
    { command: 'C:\\Windows\\System32\\clip.exe', args: [] },
  ])
  assert.deepEqual(resolveClipboardCandidates('darwin', {}), [
    { command: '/usr/bin/pbcopy', args: [] },
  ])
  const linuxWaylandX11 = resolveClipboardCandidates('linux', {
    WAYLAND_DISPLAY: 'wayland-0',
    DISPLAY: ':0',
  })
  assert.equal(linuxWaylandX11[0].command, '/usr/bin/wl-copy')
  assert.deepEqual(linuxWaylandX11[0].args, ['--type', 'text/plain;charset=utf-8'])
  assert.ok(linuxWaylandX11.some((c) => c.command === '/usr/bin/xclip'))
  assert.ok(linuxWaylandX11.some((c) => c.command === '/usr/bin/xsel'))
  assert.deepEqual(resolveClipboardCandidates('linux', {}), [])

  // Mock runner verifies stdin-only delivery, no secret in args, Linux fallback, and redacted errors.
  {
    const invoked = []
    await copyRecoveryCodeToClipboard(secretCode, new AbortController().signal, {
      platform: 'linux',
      env: { WAYLAND_DISPLAY: 'wayland-0', DISPLAY: ':0' },
      runner: async (spec, input) => {
        invoked.push({ spec, input })
        assert.ok(!spec.args.join(' ').includes(secretCode))
        assert.equal(input, secretCode)
        if (spec.command.includes('wl-copy')) {
          throw new Error(`wl-copy failed for ${secretCode}`)
        }
      },
    })
    assert.equal(invoked.length, 3)
    assert.equal(invoked[2].spec.command, '/usr/bin/xclip')
  }

  // Failure never leaks the recovery code or raw runner error.
  await assert.rejects(
    () =>
      copyRecoveryCodeToClipboard(secretCode, new AbortController().signal, {
        platform: 'win32',
        env: { SystemRoot: 'C:\\Windows' },
        runner: async () => {
          throw new Error(`clip failed with ${secretCode}`)
        },
      }),
    (err) =>
      err instanceof Error &&
      err.message === 'Clipboard copy failed' &&
      !err.message.includes(secretCode),
  )

  // Headless Linux fails without calling runner.
  let calledHeadless = false
  await assert.rejects(
    () =>
      copyRecoveryCodeToClipboard(secretCode, new AbortController().signal, {
        platform: 'linux',
        env: {},
        runner: async () => {
          calledHeadless = true
        },
      }),
    (err) => err instanceof Error && err.message === 'Clipboard copy failed',
  )
  assert.equal(calledHeadless, false)

  // Invalid recovery codes and aborted signals never invoke runner.
  let calledBad = false
  for (const badCode of ['', 'line1\nline2', 'null\0byte', 'A'.repeat(257)]) {
    await assert.rejects(
      () =>
        copyRecoveryCodeToClipboard(badCode, new AbortController().signal, {
          platform: 'darwin',
          runner: async () => {
            calledBad = true
          },
        }),
      (err) => err instanceof Error && err.message === 'Clipboard copy failed',
    )
  }
  const aborted = new AbortController()
  aborted.abort()
  await assert.rejects(
    () =>
      copyRecoveryCodeToClipboard(secretCode, aborted.signal, {
        platform: 'darwin',
        runner: async () => {
          calledBad = true
        },
      }),
    { name: 'AbortError' },
  )
  assert.equal(calledBad, false)
  // Silence unused AbortSignal check in environments where globalThis check matters.
  assert.ok(typeof AbortSignal === 'function')
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-account-sync.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAccountSync(module)
  console.log('Live account sync helper checks passed.')
}
