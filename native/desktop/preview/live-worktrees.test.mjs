// Run alone with `node native/desktop/preview/live-worktrees.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_TOKEN = 'sk-worktree-canary-secret-1234567890abcdef'
const SECRET_GH = 'ghp_WorktreeSecretCanaryToken9876543210'
const SECRET_NPM = 'npm_WorktreeSecretNpmToken1234567890'
const SECRET_PASS = 'SuperSecretPass9988'
const OTHER_SESSION_ID = 'sess-other-private-id-7741'

function makeWorktree(overrides = {}) {
  return {
    path: '/workspace/.kettu/worktrees/fix-auth',
    branch: 'kettu/fix-auth',
    base: 'main',
    baseOid: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
    state: 'setup-failed',
    failure: {
      stage: 'setup',
      exitCode: 1,
      message: `export OPENAI_API_KEY=${SECRET_TOKEN}\nAuthorization: Bearer ${SECRET_GH}\npostgres://admin:${SECRET_PASS}@db.internal/app\nsetup failed on line 42`,
    },
    repositories: [
      {
        repo: '/workspace/frontend',
        path: '/workspace/.kettu/worktrees/fix-auth/frontend',
        base: 'main',
        baseOid: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
      },
    ],
    kept: [],
    ...overrides,
  }
}

function makeSummary(sessionId, worktree, overrides = {}) {
  return {
    id: sessionId,
    agentId: 'codex',
    projectPath: '/workspace/repo',
    title: 'Fix worktree auth',
    status: 'ready',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    permissionCount: 0,
    pinnedAt: null,
    archivedAt: null,
    origin: 'user',
    ...(worktree !== undefined ? { worktree } : {}),
    ...overrides,
  }
}

function makeInspection(overrides = {}) {
  return {
    exists: true,
    branchExists: true,
    head: 'f0e1d2c3b4a5968778695a4b3c2d1e0f11223344',
    uncommitted: 2,
    unpushed: 1,
    merged: false,
    others: [OTHER_SESSION_ID],
    repositories: [
      {
        repo: '/workspace/frontend',
        path: '/workspace/.kettu/worktrees/fix-auth/frontend',
        exists: true,
        branchExists: true,
        head: 'f0e1d2c3b4a5968778695a4b3c2d1e0f11223344',
        uncommitted: 2,
        unpushed: 1,
        merged: false,
      },
    ],
    ...overrides,
  }
}

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

export async function verifyLiveWorktrees(WorktreesService, PortRequestError) {
  const calls = []
  const emitted = []
  const bindings = new Map()
  const directory = new Map()
  const hostSummaries = new Map()
  const hostInspections = new Map()
  let setupLogHandler = null
  let failInspect = null
  let failSetupAction = null

  const setSession = (rowId, sessionId, summary, inspection) => {
    bindings.set(rowId, sessionId)
    directory.set(sessionId, {
      id: sessionId,
      archivedAt: summary.archivedAt,
      worktree: summary.worktree
        ? {
            branch: summary.worktree.branch,
            path: summary.worktree.path,
            base: summary.worktree.base,
            state: summary.worktree.state,
          }
        : undefined,
    })
    hostSummaries.set(sessionId, summary)
    if (inspection !== undefined) hostInspections.set(sessionId, inspection)
  }

  const ctx = {
    locale: () => 'en',
    emit(id, data) {
      emitted.push({ id, data })
    },
    session(id) {
      const sessionId = bindings.get(id)
      if (!sessionId) {
        const err = new Error('session_not_started')
        err.name = 'PreviewError'
        err.code = 'session_not_started'
        throw err
      }
      return sessionId
    },
    sessionDirectory: {
      get(sessionId) {
        return directory.get(sessionId)
      },
      has(sessionId) {
        const s = directory.get(sessionId)
        return Boolean(s && s.archivedAt == null)
      },
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'sessions.summary': {
            const summary = hostSummaries.get(params.sessionId) ?? null
            return { summary }
          }
          case 'worktrees.inspect': {
            if (failInspect) throw failInspect
            const insp = hostInspections.get(params.sessionId)
            if (!insp) {
              throw makePortError(PortRequestError, {
                code: 'not_found',
                message: `missing ${SECRET_TOKEN}`,
              })
            }
            return insp
          }
          case 'worktrees.setupLog': {
            if (setupLogHandler) return setupLogHandler(params)
            return { log: '', start: 0, end: 0 }
          }
          case 'worktrees.retrySetup': {
            if (failSetupAction) throw failSetupAction
            const cur = hostSummaries.get(params.sessionId)
            if (cur?.worktree) {
              cur.worktree = { ...cur.worktree, state: 'setup', failure: undefined }
              directory.get(params.sessionId).worktree.state = 'setup'
            }
            return undefined
          }
          case 'worktrees.skipSetup': {
            if (failSetupAction) throw failSetupAction
            const cur = hostSummaries.get(params.sessionId)
            if (cur?.worktree) {
              cur.worktree = { ...cur.worktree, state: 'ready', failure: undefined }
              directory.get(params.sessionId).worktree.state = 'ready'
            }
            return undefined
          }
          default:
            throw new Error(`Unexpected host method: ${method}`)
        }
      },
    },
  }

  const service = new WorktreesService(ctx)

  // 1. Inspect bound worktree: whitelist projection, redacts failure, hides other session IDs.
  setSession(1, 'sess-wt-1', makeSummary('sess-wt-1', makeWorktree()), makeInspection())
  const inspected = await service.handle(1, 10, { action: 'inspect' })
  assert.equal(inspected.kind, 'worktree')
  assert.equal(inspected.version, 1)
  assert.equal(inspected.worktree.branch, 'kettu/fix-auth')
  assert.equal(inspected.worktree.base, 'main')
  assert.equal(inspected.worktree.state, 'setup-failed')
  assert.equal(inspected.worktree.uncommitted, 2)
  assert.equal(inspected.worktree.unpushed, 1)
  assert.equal(inspected.worktree.merged, false)
  assert.equal(inspected.worktree.otherSessions, 1)
  assert.equal(inspected.worktree.canRetrySetup, true)
  assert.equal(inspected.worktree.canSkipSetup, true)
  assert.equal(inspected.worktree.canViewSetupLog, true)
  assert.equal(inspected.worktree.repositories.length, 1)
  assert.equal(inspected.worktree.repositories[0].name, 'frontend')
  const inspectedJson = JSON.stringify(inspected)
  assert.ok(!inspectedJson.includes(SECRET_TOKEN))
  assert.ok(!inspectedJson.includes(SECRET_GH))
  assert.ok(!inspectedJson.includes(SECRET_PASS))
  assert.ok(!inspectedJson.includes(OTHER_SESSION_ID))
  assert.ok(!inspectedJson.includes('/workspace/frontend'))
  assert.ok(inspected.worktree.failure.message.includes('<redacted>'))
  assert.ok(inspected.worktree.failure.message.includes('setup failed on line 42'))

  // 2. Rejects forbidden actions, arbitrary paths, sessionIds, shell commands, and unconfirmed writes.
  for (const bad of [
    null,
    'inspect',
    { action: 'remove', version: 1, confirmed: true },
    { action: 'delete', version: 1, confirmed: true },
    { action: 'reset', version: 1, confirmed: true },
    { action: 'addRepository', repositoryPath: '/tmp/repo' },
    { action: 'inspect', sessionId: 'sess-wt-1' },
    { action: 'inspect', path: '/workspace/.kettu/worktrees/fix-auth' },
    { action: 'inspect', command: 'rm -rf /' },
    { action: 'retrySetup', version: 1 },
    { action: 'retrySetup', version: 1, confirmed: false },
    { action: 'retrySetup', version: 1, confirmed: 'yes' },
    { action: 'skipSetup', version: 1, confirmed: false },
    { action: 'setupLog', version: 0 },
    { action: 'setupLog', version: 1, from: -1 },
    { action: 'setupLog', version: 1, path: '/etc/passwd' },
  ]) {
    await assert.rejects(
      () => service.handle(1, 11, bad),
      (err) => {
        assert.equal(err.name, 'PreviewError')
        assert.ok(err.code === 'invalid_request' || err.code === 'unexpected_field')
        return true
      },
    )
  }
  assert.ok(
    calls.every(
      ([method]) => method !== 'worktrees.remove' && method !== 'worktrees.addRepository',
    ),
  )

  // 3. On-demand setupLog: redacts secrets, strips ANSI, caps length/lines keeping tail.
  const longBody = Array.from({ length: 400 }, (_, i) => `line-${i} ok`).join('\n')
  setupLogHandler = ({ from }) => ({
    log:
      from === undefined
        ? `\x1b[31mERROR\x1b[0m NPM_TOKEN=${SECRET_NPM} --token ${SECRET_TOKEN} https://ci.test/run?access_token=${SECRET_PASS}\nCookie: sid=${SECRET_PASS}\n${longBody}\nFINAL_TAIL_MARKER`
        : 'incremental chunk',
    start: from ?? 0,
    end: (from ?? 0) + 1234,
  })
  const logRes = await service.handle(1, 12, { action: 'setupLog', version: inspected.version })
  assert.equal(logRes.version, inspected.version)
  assert.equal(logRes.reset, true)
  assert.equal(logRes.truncated, true)
  assert.ok(logRes.log.includes('FINAL_TAIL_MARKER'))
  assert.ok(logRes.log.length <= 16_000)
  assert.ok(!logRes.log.includes(SECRET_NPM))
  assert.ok(!logRes.log.includes(SECRET_TOKEN))
  assert.ok(!logRes.log.includes(SECRET_PASS))
  assert.ok(!logRes.log.includes('\x1b['))

  const shortSecretLog =
    `NPM_TOKEN=${SECRET_NPM}\n` +
    `--password ${SECRET_PASS}\n` +
    `https://example.com/hook?api_key=${SECRET_PASS}&ok=1\n` +
    `Set-Cookie: session=${SECRET_PASS}\n` +
    `\x1b[32mdone\x1b[0m`
  setupLogHandler = () => ({ log: shortSecretLog, start: 0, end: shortSecretLog.length })
  const redactedShort = await service.handle(1, 13, {
    action: 'setupLog',
    version: inspected.version,
  })
  assert.equal(redactedShort.truncated, false)
  assert.ok(!redactedShort.log.includes(SECRET_NPM))
  assert.ok(!redactedShort.log.includes(SECRET_PASS))
  assert.ok(!redactedShort.log.includes('\x1b['))
  assert.ok(redactedShort.log.includes('<redacted>'))
  assert.ok(redactedShort.log.includes('done'))

  // 4. Stale version, invalid id/token, or unbound row is rejected before touching host.
  await assert.rejects(() => service.handle(-1, 14, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(1, 0, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'invalid_token',
  })
  await assert.rejects(() => service.handle(1, 14, { action: 'setupLog', version: 999 }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  await assert.rejects(() => service.handle(99, 15, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'session_not_started',
  })

  // 5. Confirmed retrySetup re-checks target & state, calls worktrees.retrySetup, returns refreshed state.
  calls.length = 0
  const retried = await service.handle(1, 16, {
    action: 'retrySetup',
    version: inspected.version,
    confirmed: true,
  })
  assert.equal(retried.kind, 'worktree')
  assert.equal(retried.version, 2)
  assert.equal(retried.worktree.state, 'setup')
  assert.equal(retried.worktree.canRetrySetup, false)
  assert.equal(retried.worktree.canSkipSetup, true)
  const retryIdx = calls.findIndex(([m]) => m === 'worktrees.retrySetup')
  assert.ok(retryIdx >= 2, 'must re-check summary and inspect before retrySetup')
  assert.equal(calls[0][0], 'sessions.summary')
  assert.equal(calls[1][0], 'worktrees.inspect')
  assert.equal(calls[retryIdx][1].sessionId, 'sess-wt-1')

  // 6. retrySetup rejected with conflict when live state is no longer setup-failed.
  await assert.rejects(
    () =>
      service.handle(1, 17, { action: 'retrySetup', version: retried.version, confirmed: true }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 7. Re-inspect after conflict, then skipSetup succeeds from `setup` -> `ready`.
  const reinspected = await service.handle(1, 18, { action: 'inspect' })
  assert.equal(reinspected.worktree.state, 'setup')
  const skipped = await service.handle(1, 19, {
    action: 'skipSetup',
    version: reinspected.version,
    confirmed: true,
  })
  assert.equal(skipped.kind, 'worktree')
  assert.equal(skipped.worktree.state, 'ready')
  assert.equal(skipped.worktree.canRetrySetup, false)
  assert.equal(skipped.worktree.canSkipSetup, false)

  // 8. Target drift check: if worktree branch changes on host before skipSetup, conflict blocks mutation.
  setSession(
    2,
    'sess-wt-2',
    makeSummary('sess-wt-2', makeWorktree({ state: 'setup' })),
    makeInspection(),
  )
  const row2 = await service.handle(2, 20, { action: 'inspect' })
  // Simulate host worktree branch drift without updating client view.
  hostSummaries.get('sess-wt-2').worktree.branch = 'kettu/different-branch'
  calls.length = 0
  await assert.rejects(
    () => service.handle(2, 21, { action: 'skipSetup', version: row2.version, confirmed: true }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.ok(!calls.some(([m]) => m === 'worktrees.skipSetup'))

  // 9. Session without a worktree returns explicit empty kind `'none'` (not an error).
  setSession(3, 'sess-plain', makeSummary('sess-plain', undefined), undefined)
  const plain = await service.handle(3, 22, { action: 'inspect' })
  assert.deepEqual(plain, { kind: 'none' })

  // 10. Real host failure never returns `{ kind: 'none' }` and never leaks secrets.
  failInspect = new Error(`git failed with ${SECRET_TOKEN}`)
  await assert.rejects(
    () => service.handle(1, 23, { action: 'inspect' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET_TOKEN))
      return true
    },
  )
  failInspect = null

  // 11. Push events invalidate cached view on state change / removal and stop after close.
  const freshRow1 = await service.handle(1, 24, { action: 'inspect' })
  emitted.length = 0
  service.receive({
    type: 'session.summary',
    summary: makeSummary('sess-wt-1', makeWorktree({ state: 'missing' })),
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].id, 1)
  assert.equal(emitted[0].data.event, 'changed')
  await assert.rejects(
    () => service.handle(1, 25, { action: 'setupLog', version: freshRow1.version }),
    { name: 'PreviewError', code: 'conflict' },
  )

  await service.close()
  emitted.length = 0
  service.receive({ type: 'session.removed', sessionId: 'sess-wt-1' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(1, 26, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: worktreesMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-worktrees.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verifyLiveWorktrees(worktreesMod.WorktreesService, rpcMod.PortRequestError)
  console.log('Live worktrees checks passed.')
}
