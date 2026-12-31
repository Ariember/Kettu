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

export async function verifyLiveWorktrees(
  WorktreesService,
  PortRequestError,
  validateWorktreesResume,
) {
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
  assert.equal(service.sleepWorktrees(), undefined)
  assert.throws(() => service.restoreWorktrees({ v: 1, nextVersion: 2 }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 12. Cold <-> Hot resume/restore/sleep handoff, lazy verification, drift & forgery protection.
  const makeHarness = () => {
    const hCalls = []
    const hEmitted = []
    const hKilled = []
    const hBindings = new Map()
    const hDirectory = new Map()
    const hSummaries = new Map()
    const hInspections = new Map()
    let hSetupLog = () => ({ log: 'setup line ok\n', start: 0, end: 14 })
    let hProject = {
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

    hDirectory.set(OTHER_SESSION_ID, {
      id: OTHER_SESSION_ID,
      archivedAt: null,
      title: 'Parallel review session',
    })

    const bind = (rowId, sessionId, summary, inspection) => {
      hBindings.set(rowId, sessionId)
      hDirectory.set(sessionId, {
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
      hSummaries.set(sessionId, summary)
      if (inspection !== undefined) hInspections.set(sessionId, inspection)
    }

    const hCtx = {
      locale: () => 'en',
      emit(id, data) {
        hEmitted.push({ id, data })
      },
      session(id) {
        const sid = hBindings.get(id)
        if (!sid) {
          const err = new Error('session_not_started')
          err.name = 'PreviewError'
          err.code = 'session_not_started'
          throw err
        }
        return sid
      },
      projectDirectory: {
        hostPlatform: process.platform,
        get(targetPath) {
          return targetPath === WORKSPACE_ROOT ? hProject : undefined
        },
      },
      sessionDirectory: {
        get(sessionId) {
          return hDirectory.get(sessionId)
        },
        has(sessionId) {
          const s = hDirectory.get(sessionId)
          return Boolean(s && s.archivedAt == null)
        },
      },
      port: {
        async request(method, params) {
          hCalls.push([method, params])
          switch (method) {
            case 'sessions.summary':
              return { summary: hSummaries.get(params.sessionId) ?? null }
            case 'worktrees.inspect':
              return hInspections.get(params.sessionId)
            case 'worktrees.setupLog':
              return hSetupLog(params)
            case 'worktrees.retrySetup': {
              const cur = hSummaries.get(params.sessionId)
              if (cur?.worktree) {
                cur.worktree = { ...cur.worktree, state: 'setup', failure: undefined }
                hDirectory.get(params.sessionId).worktree.state = 'setup'
              }
              return undefined
            }
            case 'worktrees.skipSetup': {
              const cur = hSummaries.get(params.sessionId)
              if (cur?.worktree) {
                cur.worktree = { ...cur.worktree, state: 'ready', failure: undefined }
                hDirectory.get(params.sessionId).worktree.state = 'ready'
              }
              return undefined
            }
            case 'worktrees.remove': {
              const cur = hSummaries.get(params.sessionId)
              const nextState = params.branch === 'delete' ? 'gone' : 'removed'
              cur.worktree = { ...cur.worktree, state: nextState, kept: [] }
              hDirectory.get(params.sessionId).worktree.state = nextState
              return { ...cur }
            }
            case 'worktrees.addRepository': {
              const cur = hSummaries.get(params.sessionId)
              const addedPath = path.join(WT_ROOT, path.basename(params.repositoryPath))
              cur.worktree = {
                ...cur.worktree,
                repositories: [
                  ...(cur.worktree.repositories ?? []),
                  {
                    repo: params.repositoryPath,
                    path: addedPath,
                    base: params.base ?? 'main',
                    baseOid: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
                  },
                ],
              }
              const insp = hInspections.get(params.sessionId)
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
                    checkout: 'f0e1d2c3b4a5968778695a4b3c2d1e0f11223344',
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

    const svc = new WorktreesService(hCtx, {
      async killWorktreeTerminals(worktreePath, sessionIds) {
        hKilled.push({ worktreePath, sessionIds: [...sessionIds] })
      },
    })

    return {
      svc,
      calls: hCalls,
      emitted: hEmitted,
      killed: hKilled,
      bind,
      summaries: hSummaries,
      inspections: hInspections,
      directory: hDirectory,
      bindings: hBindings,
      setProject: (next) => {
        hProject = next
      },
      setSetupLog: (fn) => {
        hSetupLog = fn
      },
    }
  }

  const checkValidate = (val) => {
    if (validateWorktreesResume) validateWorktreesResume(val)
  }

  // 12a. Pristine service sleeps as undefined; empty views still preserve nextVersion.
  {
    const h = makeHarness()
    assert.equal(h.svc.sleepWorktrees(), undefined)
    h.bind(
      1,
      'sess-empty-ver',
      makeSummary('sess-empty-ver', makeWorktree({ state: 'ready', failure: undefined })),
      makeInspection({ uncommitted: 0, unpushed: 0, merged: true, others: [] }),
    )
    const insp = await h.svc.handle(1, 1, { action: 'inspect' })
    assert.equal(insp.version, 1)
    await h.svc.handle(1, 2, { action: 'remove', version: 1, branch: 'delete' })
    const slept = h.svc.sleepWorktrees()
    assert.deepEqual(slept, { v: 1, nextVersion: 2 })
    checkValidate(slept)

    const h2 = makeHarness()
    h2.bind(
      1,
      'sess-empty-ver',
      makeSummary('sess-empty-ver', makeWorktree({ state: 'ready', failure: undefined })),
      makeInspection({ uncommitted: 0, unpushed: 0, merged: true, others: [] }),
    )
    h2.svc.restoreWorktrees(JSON.parse(JSON.stringify(slept)))
    const next = await h2.svc.handle(1, 3, { action: 'inspect' })
    assert.equal(next.version, 2, 'must never reuse version 1 after empty-view handoff')
  }

  // Helper building a realistic Rust-exported Worktrees::resume() payload.
  const RUST_HANDLE = '0123456789abcdef0123456789abcdef'
  const HEAD_OID = 'f0e1d2c3b4a5968778695a4b3c2d1e0f11223344'
  const BASE_OID = 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678'
  const WT_ROW2 = path.join(WORKSPACE_ROOT, '.kettu', 'worktrees', 'row-two')
  const makeRustResumeSeed = (overrides = {}) => ({
    v: 1,
    nextVersion: 3,
    views: [
      {
        id: 20,
        sessionId: 'sess-row-20',
        projectPath: WORKSPACE_ROOT,
        version: 2,
        branch: 'kettu/row-two',
        path: WT_ROW2,
        base: 'main',
        baseOid: BASE_OID,
        state: 'ready',
        others: [],
        inspection: {
          exists: true,
          branchExists: true,
          head: HEAD_OID,
          uncommitted: 0,
          unpushed: 0,
          merged: true,
          checkout: HEAD_OID,
        },
      },
      {
        id: 10,
        sessionId: 'sess-row-10',
        projectPath: WORKSPACE_ROOT,
        version: 1,
        branch: 'kettu/fix-auth',
        path: WT_ROOT,
        base: 'main',
        baseOid: BASE_OID,
        state: 'setup-failed',
        others: [OTHER_SESSION_ID],
        inspection: {
          exists: true,
          branchExists: true,
          head: HEAD_OID,
          uncommitted: 2,
          unpushed: 1,
          merged: false,
          repositories: [
            {
              repo: FRONTEND_REPO,
              path: path.join(WT_ROOT, 'frontend'),
              exists: true,
              branchExists: true,
              head: HEAD_OID,
              uncommitted: 2,
              unpushed: 1,
              merged: false,
              checkout: HEAD_OID,
            },
          ],
        },
        addable: [[RUST_HANDLE, BACKEND_REPO]],
        ...overrides,
      },
    ],
  })

  const bindBothRows = (h, row10WtOverrides = {}, row10InspOverrides = {}) => {
    h.bind(
      10,
      'sess-row-10',
      makeSummary('sess-row-10', makeWorktree(row10WtOverrides)),
      makeInspection({
        repositories: [
          {
            repo: FRONTEND_REPO,
            path: path.join(WT_ROOT, 'frontend'),
            exists: true,
            branchExists: true,
            head: HEAD_OID,
            uncommitted: 2,
            unpushed: 1,
            merged: false,
            checkout: HEAD_OID,
          },
        ],
        ...row10InspOverrides,
      }),
    )
    h.bind(
      20,
      'sess-row-20',
      makeSummary(
        'sess-row-20',
        makeWorktree({
          path: WT_ROW2,
          branch: 'kettu/row-two',
          state: 'ready',
          failure: undefined,
          repositories: undefined,
        }),
      ),
      {
        exists: true,
        branchExists: true,
        head: HEAD_OID,
        uncommitted: 0,
        unpushed: 0,
        merged: true,
        checkout: HEAD_OID,
        others: [],
      },
    )
  }

  // 12b. Cold -> Hot handoff: lazy verification, retrySetup, skipSetup, addRepository(repoHandle), remove, setupLog, and Hot -> Cold -> Hot round-trip.
  {
    const seed = makeRustResumeSeed()
    checkValidate(seed)

    // setupLog: lazy verification runs once for row 10 only (row 20 untouched), second poll skips re-verify.
    const hLog = makeHarness()
    bindBothRows(hLog)
    hLog.svc.restoreWorktrees(JSON.parse(JSON.stringify(seed)))
    assert.equal(hLog.calls.length, 0, 'restoreWorktrees must be lazy and make zero RPC calls')
    const log1 = await hLog.svc.handle(10, 1, { action: 'setupLog', version: 1 })
    assert.equal(log1.version, 1)
    assert.equal(hLog.calls.filter(([m]) => m === 'worktrees.inspect').length, 1)
    assert.equal(
      hLog.calls.filter(([, p]) => p?.sessionId === 'sess-row-20').length,
      0,
      'must not query other rows during lazy verify',
    )
    hLog.calls.length = 0
    await hLog.svc.handle(10, 2, { action: 'setupLog', version: 1, from: 0 })
    assert.deepEqual(
      hLog.calls.map(([m]) => m),
      ['worktrees.setupLog'],
      'already verified view must not re-fetch summary/inspect on subsequent setupLog',
    )

    // retrySetup after Cold -> Hot: single authoritative verify, then retrySetup + fresh inspect with version 3.
    const hRetry = makeHarness()
    bindBothRows(hRetry)
    hRetry.svc.restoreWorktrees(JSON.parse(JSON.stringify(seed)))
    const retried = await hRetry.svc.handle(10, 3, { action: 'retrySetup', version: 1 })
    assert.equal(retried.kind, 'worktree')
    assert.equal(retried.version, 3)
    assert.equal(retried.worktree.state, 'setup')
    assert.equal(
      hRetry.calls
        .slice(0, 3)
        .map(([m]) => m)
        .join(','),
      'sessions.summary,worktrees.inspect,worktrees.retrySetup',
    )

    // skipSetup after Cold -> Hot: transitions setup-failed -> ready with version 3.
    const hSkip = makeHarness()
    bindBothRows(hSkip)
    hSkip.svc.restoreWorktrees(JSON.parse(JSON.stringify(seed)))
    const skipped = await hSkip.svc.handle(10, 4, { action: 'skipSetup', version: 1 })
    assert.equal(skipped.kind, 'worktree')
    assert.equal(skipped.version, 3)
    assert.equal(skipped.worktree.state, 'ready')

    // addRepository via Rust-minted opaque repoHandle after Cold -> Hot.
    const hAdd = makeHarness()
    bindBothRows(hAdd)
    hAdd.svc.restoreWorktrees(JSON.parse(JSON.stringify(seed)))
    const added = await hAdd.svc.handle(10, 5, {
      action: 'addRepository',
      version: 1,
      repoHandle: RUST_HANDLE,
      base: 'main',
    })
    assert.equal(added.kind, 'worktree')
    assert.equal(added.version, 3)
    assert.equal(added.worktree.repositories.length, 2)
    assert.equal(added.worktree.repositories[1].name, 'backend')
    const addCall = hAdd.calls.find(([m]) => m === 'worktrees.addRepository')
    assert.deepEqual(addCall?.[1], {
      sessionId: 'sess-row-10',
      repositoryPath: BACKEND_REPO,
      base: 'main',
    })

    // remove after Cold -> Hot: passes authoritative expected (with checkout + repositories) and kills terminals.
    const hRem = makeHarness()
    bindBothRows(hRem)
    hRem.svc.restoreWorktrees(JSON.parse(JSON.stringify(seed)))
    const removed = await hRem.svc.handle(10, 6, {
      action: 'remove',
      version: 1,
      branch: 'keep',
      stopOthers: true,
    })
    assert.equal(removed.kind, 'removed')
    assert.equal(hRem.killed.length, 1)
    assert.deepEqual(hRem.killed[0].sessionIds, ['sess-row-10', OTHER_SESSION_ID])
    const remCall = hRem.calls.find(([m]) => m === 'worktrees.remove')
    assert.equal(remCall?.[1].expected.repositories[0].checkout, HEAD_OID)

    // Untouched row 20 survives sleepWorktrees -> JSON -> restoreWorktrees -> remove!
    const slept = hRem.svc.sleepWorktrees()
    checkValidate(slept)
    assert.equal(slept.nextVersion, 3)
    assert.equal(slept.views.length, 1)
    assert.equal(slept.views[0].id, 20)
    const hRem2 = makeHarness()
    bindBothRows(hRem2)
    hRem2.svc.restoreWorktrees(JSON.parse(JSON.stringify(slept)))
    const removed20 = await hRem2.svc.handle(20, 7, {
      action: 'remove',
      version: 2,
      branch: 'delete',
    })
    assert.equal(removed20.kind, 'removed')
    assert.equal(removed20.state, 'gone')
  }

  // 12c. Drift and forgery cases MUST all fail closed with conflict and NEVER mutate or kill terminals!
  const driftCases = [
    {
      name: 'branch drift',
      mutate: (h) => {
        h.summaries.get('sess-row-10').worktree.branch = 'kettu/other-branch'
      },
      req: { action: 'skipSetup', version: 1 },
    },
    {
      name: 'base drift',
      mutate: (h) => {
        h.summaries.get('sess-row-10').worktree.base = 'develop'
      },
      req: { action: 'skipSetup', version: 1 },
    },
    {
      name: 'baseOid drift',
      mutate: (h) => {
        h.summaries.get('sess-row-10').worktree.baseOid = '1111111111111111111111111111111111111111'
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'projectPath drift',
      mutate: (h) => {
        h.summaries.get('sess-row-10').projectPath = ROGUE_REPO
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'state drift',
      mutate: (h) => {
        h.summaries.get('sess-row-10').worktree.state = 'ready'
      },
      req: { action: 'retrySetup', version: 1 },
    },
    {
      name: 'others gained new session (unconfirmed peer)',
      mutate: (h) => {
        h.inspections.get('sess-row-10').others = [OTHER_SESSION_ID, 'sess-new-peer']
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'forged empty others to bypass stopOthers confirmation',
      seedOverrides: { others: [] },
      mutate: () => {},
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: false },
    },
    {
      name: 'forged victim session in others',
      seedOverrides: { others: ['sess-victim-999'] },
      mutate: (h) => {
        h.inspections.get('sess-row-10').others = []
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'uncommitted count drift (dirty state changed)',
      mutate: (h) => {
        h.inspections.get('sess-row-10').uncommitted = 3
        h.inspections.get('sess-row-10').repositories[0].uncommitted = 3
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'unpushed count drift',
      mutate: (h) => {
        h.inspections.get('sess-row-10').unpushed = 2
        h.inspections.get('sess-row-10').repositories[0].unpushed = 2
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'head commit drift',
      mutate: (h) => {
        const nextHead = '2222222222222222222222222222222222222222'
        h.inspections.get('sess-row-10').head = nextHead
        h.inspections.get('sess-row-10').repositories[0].head = nextHead
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'detached checkout drift',
      mutate: (h) => {
        h.inspections.get('sess-row-10').repositories[0].checkout =
          '3333333333333333333333333333333333333333'
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'unsavedHead became true',
      mutate: (h) => {
        h.inspections.get('sess-row-10').unsavedHead = true
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'unlisted became true',
      mutate: (h) => {
        h.inspections.get('sess-row-10').unlisted = true
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'merged status changed',
      mutate: (h) => {
        h.inspections.get('sess-row-10').merged = true
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'repository set drift (extra repo added externally)',
      mutate: (h) => {
        const extraPath = path.join(WT_ROOT, 'backend')
        h.summaries.get('sess-row-10').worktree.repositories.push({
          repo: BACKEND_REPO,
          path: extraPath,
          base: 'main',
          baseOid: BASE_OID,
        })
        h.inspections.get('sess-row-10').repositories.push({
          repo: BACKEND_REPO,
          path: extraPath,
          exists: true,
          branchExists: true,
          head: HEAD_OID,
          uncommitted: 0,
          unpushed: 0,
          merged: false,
          checkout: HEAD_OID,
        })
      },
      req: { action: 'remove', version: 1, branch: 'keep', stopOthers: true },
    },
    {
      name: 'forged repoHandle pointing outside project (rogue repo)',
      seedOverrides: { addable: [[RUST_HANDLE, ROGUE_REPO]] },
      mutate: () => {},
      req: { action: 'addRepository', version: 1, repoHandle: RUST_HANDLE },
    },
    {
      name: 'addable repo became missing in projectDirectory',
      mutate: (h) => {
        h.setProject({
          path: WORKSPACE_ROOT,
          name: 'Repo',
          missing: false,
          archivedAt: null,
          pinnedAt: null,
          repositories: [
            { path: FRONTEND_REPO, name: 'frontend', source: 'discovered', git: true },
            { path: BACKEND_REPO, name: 'backend', source: 'discovered', git: true, missing: true },
          ],
        })
      },
      req: { action: 'addRepository', version: 1, repoHandle: RUST_HANDLE },
    },
    {
      name: 'forged repoHandle pointing to already-attached repo',
      seedOverrides: { addable: [[RUST_HANDLE, FRONTEND_REPO]] },
      mutate: () => {},
      req: { action: 'addRepository', version: 1, repoHandle: RUST_HANDLE },
    },
  ]

  for (const tc of driftCases) {
    const h = makeHarness()
    bindBothRows(h)
    const seed = makeRustResumeSeed(tc.seedOverrides ?? {})
    checkValidate(seed)
    h.svc.restoreWorktrees(JSON.parse(JSON.stringify(seed)))
    tc.mutate(h)
    await assert.rejects(
      () => h.svc.handle(10, 99, tc.req),
      { name: 'PreviewError', code: 'conflict' },
      `drift case must conflict: ${tc.name}`,
    )
    assert.equal(h.killed.length, 0, `must not kill terminals on conflict (${tc.name})`)
    assert.ok(
      !h.calls.some(([m]) =>
        [
          'worktrees.remove',
          'worktrees.retrySetup',
          'worktrees.skipSetup',
          'worktrees.addRepository',
        ].includes(m),
      ),
      `must not invoke mutating RPC on conflict (${tc.name})`,
    )
    // Row 20 must remain completely intact and operational after row 10's conflict!
    const okRow20 = await h.svc.handle(20, 100, { action: 'setupLog', version: 2 })
    assert.equal(okRow20.version, 2, `row 20 must be isolated from row 10 conflict (${tc.name})`)
  }

  // 12d. Push events invalidate unverified restored row without touching sibling rows.
  {
    const h = makeHarness()
    bindBothRows(h)
    h.svc.restoreWorktrees(makeRustResumeSeed())
    h.svc.receive({
      type: 'session.summary',
      summary: makeSummary('sess-row-10', makeWorktree({ state: 'ready' })),
    })
    assert.equal(h.emitted.length, 1)
    assert.equal(h.emitted[0].id, 10)
    assert.equal(h.emitted[0].data.event, 'changed')
    await assert.rejects(() => h.svc.handle(10, 101, { action: 'setupLog', version: 1 }), {
      name: 'PreviewError',
      code: 'conflict',
    })
    const ok20 = await h.svc.handle(20, 102, { action: 'setupLog', version: 2 })
    assert.equal(ok20.version, 2)
  }

  // 12e. validateWorktreesResume & atomic restoreWorktrees reject malformed/oversized inputs.
  {
    const baseSeed = makeRustResumeSeed()
    const baseView = baseSeed.views[1]
    const badResumes = [
      null,
      [],
      'bad',
      { v: 2, nextVersion: 2 },
      { v: 1, nextVersion: 0 },
      { v: 1, nextVersion: 2, extra: true },
      { v: 1, nextVersion: 1, views: [baseView] },
      { v: 1, nextVersion: 3, views: [baseView, { ...baseView, version: 2 }] },
      { v: 1, nextVersion: 3, views: [baseView, { ...baseView, id: 11 }] },
      {
        v: 1,
        nextVersion: 3,
        views: [baseView, { ...baseView, id: 11, version: 2 }],
      }, // duplicate repoHandle across views
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, addable: [['BADHANDLE', BACKEND_REPO]] }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, addable: [[RUST_HANDLE, '/ws/../outside']] }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, others: ['sess-row-10'] }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, others: ['s2', 's2'] }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, branch: 'bad\nbranch' }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, branch: 'bad\ud800surrogate' }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, inspection: { ...baseView.inspection, unsavedHead: false } }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, inspection: { ...baseView.inspection, repositories: [] } }],
      },
      {
        v: 1,
        nextVersion: 3,
        views: [{ ...baseView, extra: 1 }],
      },
      {
        v: 1,
        nextVersion: 100,
        views: Array.from({ length: 65 }, (_, i) => ({
          ...baseSeed.views[0],
          id: i,
          version: i + 1,
        })),
      },
      {
        v: 1,
        nextVersion: 100,
        views: Array.from({ length: 50 }, (_, i) => ({
          ...baseSeed.views[0],
          id: i,
          version: i + 1,
          path: '/' + 'a'.repeat(3500),
          projectPath: '/' + 'a'.repeat(3500),
        })),
      },
    ]

    const h = makeHarness()
    bindBothRows(h)
    const live20 = await h.svc.handle(20, 110, { action: 'inspect' })
    for (const bad of badResumes) {
      assert.throws(() => checkValidate(bad), /Invalid worktrees resume/)
      assert.throws(() => h.svc.restoreWorktrees(bad), /Invalid worktrees resume/)
    }
    // Atomicity: existing live view on row 20 is untouched after rejected restoreWorktrees.
    const still20 = await h.svc.handle(20, 111, { action: 'setupLog', version: live20.version })
    assert.equal(still20.version, live20.version)
  }

  // 12f. sleepWorktrees never truncates oversized others; drops that view while preserving sibling views & nextVersion.
  {
    const h = makeHarness()
    bindBothRows(h, {}, { others: Array.from({ length: 130 }, (_, i) => `peer-${i}`) })
    await h.svc.handle(10, 120, { action: 'inspect' })
    await h.svc.handle(20, 121, { action: 'inspect' })
    const slept = h.svc.sleepWorktrees()
    checkValidate(slept)
    assert.equal(slept.nextVersion, 3)
    assert.equal(slept.views.length, 1)
    assert.equal(slept.views[0].id, 20)
  }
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
  await verifyLiveWorktrees(
    worktreesMod.WorktreesService,
    rpcMod.PortRequestError,
    worktreesMod.validateWorktreesResume,
  )
  console.log('Live worktrees checks passed.')
}
