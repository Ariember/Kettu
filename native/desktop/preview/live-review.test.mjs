// Run alone with `node native/desktop/preview/live-review.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import path from 'node:path'

const SECRET = 'sk-review-canary-998877665544'
const ABS_PATH = 'C:\\Users\\Alice\\PrivateRepo\\secret-project'

function anchorOf(sessionId, entryId) {
  return createHash('sha256')
    .update(JSON.stringify([sessionId, entryId]))
    .digest('hex')
}

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

export async function verifyLiveReview(ReviewService, projectReviewEntry, PortRequestError) {
  // 1. Ordinary thread entries must never be claimed by review projection.
  assert.equal(
    projectReviewEntry({ kind: 'user', id: 'u-1', content: [{ type: 'text', text: 'hi' }] }),
    null,
  )
  assert.equal(
    projectReviewEntry({
      kind: 'agent',
      id: 'a-1',
      markdown: 'hello',
      attachments: [],
      streaming: false,
    }),
    null,
  )
  assert.equal(
    projectReviewEntry({
      kind: 'tool',
      id: 't-1',
      toolCallId: 'tc-1',
      title: 'Read file',
      toolKind: 'read',
      status: 'completed',
      locations: [],
      content: [],
      permission: null,
      permissionResult: null,
    }),
    null,
  )
  assert.equal(
    projectReviewEntry({ kind: 'notice', id: 'n-1', severity: 'info', title: 'Notice' }),
    null,
  )

  const sessionId = 'sess-live-review-1'
  const entries = new Map()
  const calls = []
  let failNext = null

  const register = (entry) => {
    const anchor = anchorOf(sessionId, entry.id)
    entries.set(anchor, entry)
    return { anchor, projected: projectReviewEntry(entry) }
  }

  // 2. Projection sanitizes credentials, URL userinfo, and raw absolute paths, and never leaks entry IDs.
  const settingsPending = register({
    kind: 'settings_change',
    id: 'entry-set-1',
    asked: true,
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
    items: [
      {
        id: 'agent.mode',
        place: 'Agent',
        name: 'Permission mode',
        from: { value: 'ask', text: 'Ask' },
        to: { value: 'full-access', text: `Full access (Bearer ${SECRET})` },
        warning: 'Runs commands without asking',
        section: 'agents',
        item: 'codex',
        row: 'mode',
      },
    ],
  })
  assert.ok(settingsPending.projected)
  const serializedSettings = JSON.stringify(settingsPending.projected)
  assert.ok(!serializedSettings.includes(SECRET), 'secret must be masked')
  assert.ok(!serializedSettings.includes('entry-set-1'), 'entryId must not leak to UI')
  assert.equal(settingsPending.projected.review.status, 'pending')
  assert.equal(settingsPending.projected.review.risk, 'high')
  assert.deepEqual(
    settingsPending.projected.review.actions.map((a) => [a.id, Boolean(a.confirm)]),
    [
      ['change', true],
      ['keep', false],
    ],
  )

  const projectMcpPending = register({
    kind: 'project_mcp',
    id: 'entry-pmcp-1',
    files: ['.mcp.json', `${ABS_PATH}\\.claude\\settings.json`],
    servers: [
      {
        name: 'internal-api',
        target: `https://alice:hunter2@mcp.example.com/sse?token=${SECRET}`,
      },
      {
        name: 'local-cli',
        target: `${ABS_PATH}\\bin\\mcp.exe --token ${SECRET}`,
      },
    ],
    items: [{ kind: 'env', target: 'GITHUB_TOKEN' }],
    decision: null,
    after: null,
  })
  assert.ok(projectMcpPending.projected)
  const serializedPmcp = JSON.stringify(projectMcpPending.projected)
  assert.ok(!serializedPmcp.includes(SECRET))
  assert.ok(!serializedPmcp.includes('hunter2'))
  assert.ok(!serializedPmcp.includes('Alice'))
  assert.deepEqual(
    projectMcpPending.projected.review.actions.map((a) => [a.id, Boolean(a.confirm)]),
    [
      ['use', true],
      ['all', true],
      ['skip', false],
    ],
  )

  // 3. Incomplete / overflowing scope must refuse grant actions while keeping safe decline.
  const oversizedMemory = register({
    kind: 'memory',
    id: 'entry-mem-big',
    layer: 'global',
    action: 'remember',
    memoryId: null,
    title: 'Huge note',
    status: 'proposed',
    undo: null,
    draft: {
      title: 'Huge note',
      description: 'Exceeds display bound',
      body: 'x'.repeat(3_000),
    },
    after: null,
  })
  assert.equal(oversizedMemory.projected.review.unsupported, 'incomplete_scope')
  assert.deepEqual(
    oversizedMemory.projected.review.actions.map((a) => a.id),
    ['skip'],
  )

  const validMemory = register({
    kind: 'memory',
    id: 'entry-mem-1',
    layer: 'global',
    action: 'remember',
    memoryId: null,
    title: 'Use pnpm',
    status: 'proposed',
    undo: null,
    draft: {
      title: 'Use pnpm',
      description: 'When installing packages',
      body: 'Always use pnpm instead of npm.',
    },
    after: null,
  })

  const memoryUndoable = register({
    kind: 'memory',
    id: 'entry-mem-2',
    layer: 'project',
    action: 'remember',
    memoryId: 'mem-42',
    title: 'Project rule',
    status: 'written',
    undo: 'undo-token-secret',
    draft: null,
    after: null,
  })
  assert.ok(!JSON.stringify(memoryUndoable.projected).includes('undo-token-secret'))
  assert.deepEqual(
    memoryUndoable.projected.review.actions.map((a) => a.id),
    ['undo'],
  )

  const routinePending = register({
    kind: 'routine_change',
    id: 'entry-rt-1',
    action: 'create',
    routineId: null,
    routine: {
      name: 'Nightly check',
      prompt: 'Run unit tests and report failures.',
      schedule: { kind: 'cron', expression: '0 2 * * *' },
      projectPath: ABS_PATH,
      readRoots: [`${ABS_PATH}\\docs`],
      agentId: 'codex',
      model: 'gpt-5',
      effort: 'high',
      scope: { level: 'commands', web: false },
      timeLimitMinutes: 15,
      enabled: true,
    },
    before: null,
    sessions: null,
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(routinePending.projected).includes('Alice'))

  const botDeletePending = register({
    kind: 'bot_change',
    id: 'entry-bot-1',
    action: 'delete',
    botId: 'bot-1',
    bot: {
      name: 'Release Helper',
      handle: 'release',
      description: 'Assists releases',
      avatar: { style: 'paper', color: 'fox' },
      agentId: 'codex',
      model: null,
      effort: null,
      grants: [{ kind: 'project', hostId: null, path: ABS_PATH, name: 'Kettu', level: 'edit' }],
      targets: [],
      scope: { level: 'edit', web: false },
      limits: {
        maxConcurrent: 1,
        maxDaily: 10,
        timeLimitMinutes: 30,
        maxUnattendedRounds: 5,
      },
    },
    before: null,
    sessions: 4,
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(botDeletePending.projected).includes('Alice'))

  const artifactValid = register({
    kind: 'artifact',
    id: 'entry-art-1',
    artifactId: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3',
    title: 'Design Spec',
    action: 'update',
    version: 3,
    writes: 2,
    after: null,
  })
  assert.ok(!JSON.stringify(artifactValid.projected).includes('art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'))
  assert.deepEqual(
    artifactValid.projected.review.actions.map((a) => a.id),
    ['open'],
  )

  const hooksLegacy = register({
    kind: 'project_hooks',
    id: 'entry-hooks-1',
    hooks: [{ event: 'PreToolUse', target: 'echo check' }],
    decision: null,
    after: null,
  })
  assert.equal(hooksLegacy.projected.review.unsupported, 'legacy_closed')
  assert.deepEqual(hooksLegacy.projected.review.actions, [])

  const botTargetPending = register({
    kind: 'bot_target_access',
    id: 'entry-bta-1',
    botId: 'bot-1',
    botName: 'Release Helper',
    botHandle: 'release',
    hostId: null,
    hostName: 'Workstation',
    platform: 'win32',
    online: true,
    alreadyAuthorizedHost: false,
    requestedProjectPath: ABS_PATH,
    requestedProjectName: 'Kettu',
    availableProjects: [],
    existingProjects: [],
    reason: 'Needs to read changelog',
    level: 'read',
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.equal(botTargetPending.projected.review.unsupported, 'unsupported_kind')
  assert.deepEqual(
    botTargetPending.projected.review.actions.map((a) => a.id),
    ['decline'],
  )

  const mcpSwitchUndoable = register({
    kind: 'mcp_change',
    id: 'entry-mcp-1',
    action: 'switch',
    server: null,
    items: [
      {
        serverId: 'srv-1',
        title: 'Docs MCP',
        target: { kind: 'project', path: ABS_PATH },
        from: false,
        to: true,
      },
    ],
    restore: [{ kind: 'project', serverId: 'srv-1', path: ABS_PATH, from: false, to: true }],
    expiresAt: 1_900_000_000_000,
    outcome: { kind: 'done' },
    after: null,
  })
  assert.ok(!JSON.stringify(mcpSwitchUndoable.projected).includes('Alice'))
  assert.deepEqual(
    mcpSwitchUndoable.projected.review.actions.map((a) => a.id),
    ['undo'],
  )

  const extensionInstallPending = register({
    kind: 'extension_change',
    id: 'entry-ext-1',
    action: 'install',
    install: {
      kind: 'plugin',
      installedId: null,
      listingId: 'list-1',
      name: 'lint-helper',
      title: 'Lint Helper',
      publisher: 'kettu-labs',
      trust: 'verified',
      sourceKind: 'local',
      sourceLabel: ABS_PATH,
      risk: 'caution',
      runtimeTier: 2,
      hasScript: true,
      permissions: [{ permission: 'fs.read', risk: 'normal' }],
    },
    items: [],
    restore: null,
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(extensionInstallPending.projected).includes('Alice'))
  assert.deepEqual(
    extensionInstallPending.projected.review.actions.map((a) => [a.id, Boolean(a.confirm)]),
    [
      ['confirm', true],
      ['decline', false],
    ],
  )

  // 4. ReviewService rejects when ServiceContext.reviewEntry hook is absent.
  const ctxNoHook = {
    port: {
      async request() {
        throw new Error('must not call host without reviewEntry')
      },
    },
    session: () => sessionId,
  }
  const serviceNoHook = new ReviewService(ctxNoHook)
  await assert.rejects(
    () =>
      serviceNoHook.handle(0, 1, {
        action: 'decide',
        anchor: settingsPending.anchor,
        decision: 'keep',
        digest: settingsPending.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 5. Real mock ServiceContext tests.
  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (failNext) {
          const err = failNext
          failNext = null
          throw err
        }
        if (method === 'artifacts.versions') {
          return [{ version: 3, createdAt: 1, byAgent: true, note: null, size: 42 }]
        }
        return undefined
      },
    },
    session(id) {
      if (id !== 0) throw new Error('unknown row')
      return sessionId
    },
    reviewEntry(id, anchor) {
      if (id !== 0) return undefined
      return entries.get(anchor)
    },
  }
  const service = new ReviewService(ctx)

  // Reject unexpected fields like raw entryId / sessionId / method.
  await assert.rejects(
    () =>
      service.handle(0, 1, {
        action: 'decide',
        anchor: settingsPending.anchor,
        decision: 'keep',
        digest: settingsPending.projected.review.digest,
        entryId: 'entry-set-1',
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  // Reject mutating confirm without explicit confirmed: true.
  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'decide',
        anchor: settingsPending.anchor,
        decision: 'change',
        digest: settingsPending.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(calls.length, 0)

  // Reject confirm on incomplete_scope entry.
  await assert.rejects(
    () =>
      service.handle(0, 3, {
        action: 'decide',
        anchor: oversizedMemory.anchor,
        decision: 'remember',
        digest: oversizedMemory.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(calls.length, 0)

  // Reject stale/mismatched digest with conflict.
  await assert.rejects(
    () =>
      service.handle(0, 4, {
        action: 'decide',
        anchor: settingsPending.anchor,
        decision: 'change',
        digest: '0'.repeat(64),
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Execute confirmed settings_change -> settings.answerChange.
  const resSettings = await service.handle(0, 5, {
    action: 'decide',
    anchor: settingsPending.anchor,
    decision: 'change',
    digest: settingsPending.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(resSettings, {
    ok: true,
    anchor: settingsPending.anchor,
    decision: 'change',
    digest: settingsPending.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'settings.answerChange',
    { sessionId, entryId: 'entry-set-1', decision: 'change' },
  ])

  // Once settled in snapshot, stale digest from pending state is rejected with conflict.
  entries.set(settingsPending.anchor, {
    ...entries.get(settingsPending.anchor),
    outcome: { kind: 'changed' },
  })
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'decide',
        anchor: settingsPending.anchor,
        decision: 'change',
        digest: settingsPending.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-projected settled settings_change supports undo.
  const settledSettings = projectReviewEntry(entries.get(settingsPending.anchor))
  await service.handle(0, 7, {
    action: 'decide',
    anchor: settingsPending.anchor,
    decision: 'undo',
    digest: settledSettings.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), ['settings.undoChange', { sessionId, entryId: 'entry-set-1' }])

  // Execute memory remember & undo.
  await service.handle(0, 8, {
    action: 'decide',
    anchor: validMemory.anchor,
    decision: 'remember',
    digest: validMemory.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerMemory',
    { sessionId, entryId: 'entry-mem-1', decision: 'remember' },
  ])

  await service.handle(0, 9, {
    action: 'decide',
    anchor: memoryUndoable.anchor,
    decision: 'undo',
    digest: memoryUndoable.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), ['sessions.undoMemory', { sessionId, entryId: 'entry-mem-2' }])

  // Execute routine confirm, bot delete confirm (keepSessions: true), project_mcp use, bot_target_access decline.
  await service.handle(0, 10, {
    action: 'decide',
    anchor: routinePending.anchor,
    decision: 'confirm',
    digest: routinePending.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'routines.answerChange',
    { sessionId, entryId: 'entry-rt-1', decision: 'confirm' },
  ])

  await service.handle(0, 11, {
    action: 'decide',
    anchor: botDeletePending.anchor,
    decision: 'confirm',
    digest: botDeletePending.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'bots.answerChange',
    { sessionId, entryId: 'entry-bot-1', decision: 'confirm', keepSessions: true },
  ])

  await service.handle(0, 12, {
    action: 'decide',
    anchor: projectMcpPending.anchor,
    decision: 'use',
    digest: projectMcpPending.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerProjectMcp',
    { sessionId, entryId: 'entry-pmcp-1', decision: 'use' },
  ])

  await service.handle(0, 13, {
    action: 'decide',
    anchor: botTargetPending.anchor,
    decision: 'decline',
    digest: botTargetPending.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerBotTargetAccess',
    { sessionId, entryId: 'entry-bta-1', decision: 'decline' },
  ])

  await service.handle(0, 18, {
    action: 'decide',
    anchor: mcpSwitchUndoable.anchor,
    decision: 'undo',
    digest: mcpSwitchUndoable.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), ['market.undoMcpChange', { sessionId, entryId: 'entry-mcp-1' }])

  await service.handle(0, 19, {
    action: 'decide',
    anchor: extensionInstallPending.anchor,
    decision: 'confirm',
    digest: extensionInstallPending.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'market.answerExtensionChange',
    { sessionId, entryId: 'entry-ext-1', decision: 'confirm' },
  ])

  // Open artifact verifies existence on host before returning openArtifactId.
  const openRes = await service.handle(0, 14, {
    action: 'decide',
    anchor: artifactValid.anchor,
    decision: 'open',
    digest: artifactValid.projected.review.digest,
  })
  assert.deepEqual(openRes, {
    ok: true,
    anchor: artifactValid.anchor,
    decision: 'open',
    digest: artifactValid.projected.review.digest,
    openArtifactId: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3',
  })
  assert.deepEqual(calls.at(-1), ['artifacts.versions', { id: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3' }])

  // Host error surfaces safe error code without leaking raw secret message.
  failNext = makePortError(PortRequestError, {
    code: 'conflict',
    message: `Changed since: ${SECRET}`,
  })
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'decide',
        anchor: settledSettings.review.digest ? settingsPending.anchor : '',
        decision: 'undo',
        digest: settledSettings.review.digest,
        confirmed: true,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'conflict')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // Host already_answered maps cleanly.
  failNext = makePortError(PortRequestError, {
    code: 'not_found',
    message: `Already answered ${SECRET}`,
    data: { reason: 'already_answered' },
  })
  await assert.rejects(
    () =>
      service.handle(0, 16, {
        action: 'decide',
        anchor: validMemory.anchor,
        decision: 'skip',
        digest: validMemory.projected.review.digest,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'permission_already_answered')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // Closed service rejects further actions.
  await service.close()
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'decide',
        anchor: validMemory.anchor,
        decision: 'skip',
        digest: validMemory.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: reviewMod }, { module: entriesMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-review.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'review-entries.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verifyLiveReview(
    reviewMod.ReviewService,
    entriesMod.projectReviewEntry,
    rpcMod.PortRequestError,
  )
  console.log('Live review checks passed.')
}
