// Run alone with `node native/desktop/preview/live-worktrees.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_TOKEN = 'sk-worktree-canary-secret-1234567890abcdef'
const SECRET_GH = 'ghp_WorktreeSecretCanaryToken9876543210'
const SECRET_NPM = 'npm_WorktreeSecretNpmToken1234567890'
const SECRET_PASS = 'SuperSecretPass9988'
const OTHER_SESSION_ID = 'sess-other-private-id-7741'

const WORKSPACE_ROOT = path.resolve('workspace', 'repo')
const FRONTEND_REPO = path.join(WORKSPACE_ROOT, 'frontend')
const BACKEND_REPO = path.join(WORKSPACE_ROOT, 'backend')
const ROGUE_REPO = path.resolve('outside', 'rogue')
const WT_ROOT = path.join(WORKSPACE_ROOT, '.kettu', 'worktrees', 'fix-auth')

function makeWorktree(overrides = {}) {
  return {
    path: WT_ROOT,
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
        repo: FRONTEND_REPO,
        path: path.join(WT_ROOT, 'frontend'),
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
    projectPath: WORKSPACE_ROOT,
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
        repo: FRONTEND_REPO,
        path: path.join(WT_ROOT, 'frontend'),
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
  let removeHandler = null
  let addRepoHandler = null

  directory.set(OTHER_SESSION_ID, {
    id: OTHER_SESSION_ID,
    archivedAt: null,
    title: 'Parallel review session',
  })

  const projectRecord = {
    path: WORKSPACE_ROOT,
    name: 'Repo',
    missing: false,
    archivedAt: null,
    pinnedAt: null,
    repositories: [
      { path: FRONTEND_REPO, name: 'frontend', source: 'discovered', git: true },
      { path: BACKEND_REPO, name: 'backend', source: 'discovered', git: true },
    ],
  }

  const setSession = (rowId, sessionId, summary, inspection) => {
    bindings.set(rowId, sessionId)
    directory.set(sessionId, {
      id: sessionId,
      archivedAt: summary.archivedAt,
      title: summary.title,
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
    projectDirectory: {
      hostPlatform: process.platform,
      get(targetPath) {
        return targetPath === WORKSPACE_ROOT ? projectRecord : undefined
      },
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
          case 'worktrees.remove': {
            if (removeHandler) return removeHandler(params)
            const cur = hostSummaries.get(params.sessionId)
            const nextState = params.branch === 'delete' ? 'gone' : 'removed'
            cur.worktree = { ...cur.worktree, state: nextState, kept: [] }
            directory.get(params.sessionId).worktree.state = nextState
            return { ...cur }
          }
          case 'worktrees.addRepository': {
            if (addRepoHandler) return addRepoHandler(params)
            const cur = hostSummaries.get(params.sessionId)
            const addedPath = path.join(WT_ROOT, path.basename(params.repositoryPath))
            const nextRepo = {
              repo: params.repositoryPath,
              path: addedPath,
              base: params.base ?? 'main',
              baseOid: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
            }
            cur.worktree = {
              ...cur.worktree,
              repositories: [...(cur.worktree.repositories ?? []), nextRepo],
            }
            const insp = hostInspections.get(params.sessionId)
            if (insp) {
              insp.repositories = [
                ...(insp.repositories ?? []),
                {
                  repo: params.repositoryPath,
                  path: addedPath,
                  exists: true,
                  branchExists: true,
                  head: 'f0e1d2c3b4a5968778695a4b3c2d1e0f11223344',
                  uncommitted: 0,
                  unpushed: 0,
                  merged: false,
                },
              ]
            }
            return cur.worktree
          }
          default:
            throw new Error(`Unexpected host method: ${method}`)
        }
      },
    },
  }

  const killedWorktreeTerminals = []
  const service = new WorktreesService(ctx, {
    async killWorktreeTerminals(worktreePath, sessionIds) {
      killedWorktreeTerminals.push({ worktreePath, sessionIds: [...sessionIds] })
    },
  })

  // 1. Inspect bound worktree: whitelist projection, redacts failure, hides other session IDs,
  // exposes removalChoice, canRemove, and addableRepositories via opaque handle.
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
  assert.deepEqual(inspected.worktree.otherSessionTitles, ['Parallel review session'])
  assert.equal(inspected.worktree.canRetrySetup, true)
  assert.equal(inspected.worktree.canSkipSetup, true)
  assert.equal(inspected.worktree.canViewSetupLog, true)
  assert.equal(inspected.worktree.canRemove, true)
  assert.equal(inspected.worktree.removalChoice, 'atStake')
  assert.equal(inspected.worktree.repositories.length, 1)
  assert.equal(inspected.worktree.repositories[0].name, 'frontend')
  assert.equal(inspected.worktree.addableRepositories.length, 1)
  assert.equal(inspected.worktree.addableRepositories[0].name, 'backend')
  assert.equal(inspected.worktree.addableRepositories[0].location, 'backend')
  const inspectedJson = JSON.stringify(inspected)
  assert.ok(!inspectedJson.includes(SECRET_TOKEN))
  assert.ok(!inspectedJson.includes(SECRET_GH))
  assert.ok(!inspectedJson.includes(SECRET_PASS))
  assert.ok(!inspectedJson.includes(OTHER_SESSION_ID))
  assert.ok(!inspectedJson.includes(FRONTEND_REPO))
  assert.ok(!inspectedJson.includes(BACKEND_REPO))
  assert.ok(inspected.worktree.failure.message.includes('<redacted>'))
  assert.ok(inspected.worktree.failure.message.includes('setup failed on line 42'))

  // 2. Rejects invalid actions, arbitrary paths, sessionIds, shell commands, and invalid inputs.
  for (const bad of [
    null,
    'inspect',
    { action: 'delete', version: 1 },
    { action: 'reset', version: 1 },
    { action: 'inspect', sessionId: 'sess-wt-1' },
    { action: 'inspect', path: WT_ROOT },
    { action: 'inspect', command: 'rm -rf /' },
    { action: 'retrySetup', version: 1, confirmed: false },
    { action: 'retrySetup', version: 1, confirmed: 'yes' },
    { action: 'skipSetup', version: 1, confirmed: false },
    { action: 'remove', version: 1, branch: 'force' },
    { action: 'remove', version: 1, branch: 'keep', stopOthers: 'yes' },
    { action: 'remove', version: 1, branch: 'keep', extra: true },
    { action: 'addRepository', version: 1 },
    {
      action: 'addRepository',
      version: 1,
      repoHandle: 'not-hex',
    },
    {
      action: 'addRepository',
      version: 1,
      repoHandle: inspected.worktree.addableRepositories[0].handle,
      repositoryPath: BACKEND_REPO,
    },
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

  // 2b. Rejects removing when other sessions share the worktree without stopOthers: true.
  await assert.rejects(
    () => service.handle(1, 11, { action: 'remove', version: 1, branch: 'keep' }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // 2c. Rejects addRepository for an unauthorized path outside the project's repositories.
  await assert.rejects(
    () =>
      service.handle(1, 11, {
        action: 'addRepository',
        version: 1,
        repositoryPath: ROGUE_REPO,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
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

  // 5. Direct retrySetup (no extra GPUI confirmation required) re-checks target & state,
  // calls worktrees.retrySetup, and returns refreshed state.
  calls.length = 0
  const retried = await service.handle(1, 16, {
    action: 'retrySetup',
    version: inspected.version,
  })
  assert.equal(retried.kind, 'worktree')
  assert.equal(retried.version, 2)
  assert.equal(retried.worktree.state, 'setup')
  assert.equal(retried.worktree.canRetrySetup, false)
  assert.equal(retried.worktree.canSkipSetup, true)
  assert.equal(retried.worktree.canRemove, false)
  const retryIdx = calls.findIndex(([m]) => m === 'worktrees.retrySetup')
  assert.ok(retryIdx >= 2, 'must re-check summary and inspect before retrySetup')
  assert.equal(calls[0][0], 'sessions.summary')
  assert.equal(calls[1][0], 'worktrees.inspect')
  assert.equal(calls[retryIdx][1].sessionId, 'sess-wt-1')

  // 6. retrySetup rejected with conflict when live state is no longer setup-failed.
  await assert.rejects(
    () => service.handle(1, 17, { action: 'retrySetup', version: retried.version }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 7. Re-inspect after conflict, then direct skipSetup succeeds from `setup` -> `ready`.
  const reinspected = await service.handle(1, 18, { action: 'inspect' })
  assert.equal(reinspected.worktree.state, 'setup')
  const skipped = await service.handle(1, 19, {
    action: 'skipSetup',
    version: reinspected.version,
  })
  assert.equal(skipped.kind, 'worktree')
  assert.equal(skipped.worktree.state, 'ready')
  assert.equal(skipped.worktree.canRetrySetup, false)
  assert.equal(skipped.worktree.canSkipSetup, false)
  assert.equal(skipped.worktree.canRemove, true)

  // 7b. addRepository adds an authorized repository via opaque handle and refreshes snapshot.
  const backendHandle = skipped.worktree.addableRepositories[0].handle
  calls.length = 0
  const withBackend = await service.handle(1, 20, {
    action: 'addRepository',
    version: skipped.version,
    repoHandle: backendHandle,
    base: 'main',
  })
  assert.equal(withBackend.kind, 'worktree')
  assert.equal(withBackend.worktree.repositories.length, 2)
  assert.equal(withBackend.worktree.repositories[1].name, 'backend')
  assert.equal(withBackend.worktree.addableRepositories.length, 0)
  const addCall = calls.find(([m]) => m === 'worktrees.addRepository')
  assert.deepEqual(addCall?.[1], {
    sessionId: 'sess-wt-1',
    repositoryPath: BACKEND_REPO,
    base: 'main',
  })

  // 7c. remove sends exact expected WorktreeInspection and handles conflict + success.
  setSession(
    4,
    'sess-wt-clean',
    makeSummary('sess-wt-clean', makeWorktree({ state: 'ready', failure: undefined })),
    makeInspection({ uncommitted: 0, unpushed: 0, merged: true, others: [] }),
  )
  const cleanInsp = await service.handle(4, 21, { action: 'inspect' })
  assert.equal(cleanInsp.worktree.removalChoice, 'branch')
  assert.equal(cleanInsp.worktree.canRemove, true)
  removeHandler = () => {
    throw makePortError(PortRequestError, { code: 'conflict', message: 'worktree changed' })
  }
  await assert.rejects(
    () =>
      service.handle(4, 22, {
        action: 'remove',
        version: cleanInsp.version,
        branch: 'delete',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // After conflict, view is invalidated and must be re-inspected before removing.
  removeHandler = null
  const reinspClean = await service.handle(4, 23, { action: 'inspect' })

  // 7d. git_error during remove returns sanitized gitRefused failure (not treated as removed)
  // and keeps the bound view alive so the user can retry after closing locking processes.
  removeHandler = () => {
    throw makePortError(PortRequestError, {
      code: 'git_error',
      message:
        `fatal: failed to delete directory: Device or resource busy\n` +
        `https://alice@corp.com:${SECRET_PASS}@github.com/org/repo.git\n` +
        `Authorization: Bearer ${SECRET_NPM}\n` +
        `-----BEGIN OPENSSH PRIVATE KEY-----\nsecretkeybody\n-----END OPENSSH PRIVATE KEY-----\n` +
        `\x1b[31mpermission denied\x1b[0m`,
    })
  }
  const refused = await service.handle(4, 24, {
    action: 'remove',
    version: reinspClean.version,
    branch: 'delete',
  })
  assert.equal(refused.kind, 'gitRefused')
  assert.equal(refused.truncated, false)
  assert.ok(refused.message.includes('Device or resource busy'))
  assert.ok(refused.message.includes('permission denied'))
  assert.ok(refused.message.includes('github.com/org/repo.git'))
  assert.ok(!refused.message.includes(SECRET_PASS))
  assert.ok(!refused.message.includes('alice@corp.com'))
  assert.ok(!refused.message.includes(SECRET_NPM))
  assert.ok(!refused.message.includes('secretkeybody'))
  assert.ok(!refused.message.includes('\x1b['))

  // Non-git_error failure (e.g. restricted external worktree) preserves original rejection path.
  removeHandler = () => {
    throw makePortError(PortRequestError, { code: 'restricted', message: 'external worktree' })
  }
  await assert.rejects(
    () =>
      service.handle(4, 25, {
        action: 'remove',
        version: reinspClean.version,
        branch: 'delete',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Retry after gitRefused with the same inspected version succeeds once unlocked.
  removeHandler = null
  calls.length = 0
  const removed = await service.handle(4, 26, {
    action: 'remove',
    version: reinspClean.version,
    branch: 'delete',
  })
  assert.deepEqual(removed, {
    kind: 'removed',
    branch: 'kettu/fix-auth',
    state: 'gone',
    deletedBranch: true,
    keptReasons: [],
  })
  const removeCall = calls.find(([m]) => m === 'worktrees.remove')
  assert.equal(removeCall?.[1].sessionId, 'sess-wt-clean')
  assert.equal(removeCall?.[1].branch, 'delete')
  assert.equal(removeCall?.[1].expected.merged, true)
  assert.equal(removeCall?.[1].expected.uncommitted, 0)

  // 7d. remove with shared sessions succeeds when stopOthers: true and triggers terminal cleanup.
  killedWorktreeTerminals.length = 0
  const sharedInsp = await service.handle(1, 25, { action: 'inspect' })
  const sharedRemoved = await service.handle(1, 26, {
    action: 'remove',
    version: sharedInsp.version,
    branch: 'keep',
    stopOthers: true,
  })
  assert.equal(sharedRemoved.kind, 'removed')
  assert.equal(sharedRemoved.state, 'removed')
  assert.equal(sharedRemoved.deletedBranch, false)
  assert.equal(killedWorktreeTerminals.length, 1)
  assert.equal(killedWorktreeTerminals[0].worktreePath, WT_ROOT)
  assert.deepEqual(killedWorktreeTerminals[0].sessionIds, ['sess-wt-1', OTHER_SESSION_ID])

  // 8. Target drift check: if worktree branch changes on host before skipSetup, conflict blocks mutation.
  setSession(
    2,
    'sess-wt-2',
    makeSummary('sess-wt-2', makeWorktree({ state: 'setup' })),
    makeInspection(),
  )
  const row2 = await service.handle(2, 27, { action: 'inspect' })
  // Simulate host worktree branch drift without updating client view.
  hostSummaries.get('sess-wt-2').worktree.branch = 'kettu/different-branch'
  calls.length = 0
  await assert.rejects(
    () => service.handle(2, 28, { action: 'skipSetup', version: row2.version }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.ok(!calls.some(([m]) => m === 'worktrees.skipSetup'))

  // 9. Session without a worktree returns explicit empty kind `'none'` (not an error).
  setSession(3, 'sess-plain', makeSummary('sess-plain', undefined), undefined)
  const plain = await service.handle(3, 29, { action: 'inspect' })
  assert.deepEqual(plain, { kind: 'none' })

  // 10. Real host failure never returns `{ kind: 'none' }` and never leaks secrets.
  setSession(
    5,
    'sess-wt-fail',
    makeSummary('sess-wt-fail', makeWorktree({ state: 'ready', failure: undefined })),
    makeInspection(),
  )
  failInspect = new Error(`git failed with ${SECRET_TOKEN}`)
  await assert.rejects(
    () => service.handle(5, 30, { action: 'inspect' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET_TOKEN))
      return true
    },
  )
  failInspect = null

  // 11. Push events invalidate cached view on state change / removal and stop after close.
  const freshRow5 = await service.handle(5, 31, { action: 'inspect' })
  emitted.length = 0
  service.receive({
    type: 'session.summary',
    summary: makeSummary('sess-wt-fail', makeWorktree({ state: 'missing' })),
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].id, 5)
  assert.equal(emitted[0].data.event, 'changed')
  await assert.rejects(
    () => service.handle(5, 32, { action: 'setupLog', version: freshRow5.version }),
    { name: 'PreviewError', code: 'conflict' },
  )

  await service.close()
  emitted.length = 0
  service.receive({ type: 'session.removed', sessionId: 'sess-wt-fail' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(5, 33, { action: 'inspect' }), {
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
