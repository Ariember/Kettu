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

  // 6. Decision cards: projection, visual-preview notice, pick/revise/none/undo, stale version & note guards.
  const BLOB_CANARY = 'e'.repeat(64)
  const decisionV1 = register({
    kind: 'decision',
    id: 'entry-dec-1',
    format: 1,
    version: 1,
    title: 'Choose landing hero layout',
    context: 'Compare the editorial split vs centered card.',
    compare: 'swipe',
    blocking: true,
    status: 'waiting',
    answer: null,
    fallbackMarkdown: 'fallback',
    at: 1_700_000_000_000,
    after: null,
    options: [
      {
        id: 'opt-split',
        label: 'Editorial split',
        summary: 'Left copy, right visual canvas',
        then: 'Apply split grid tokens and update header spacing.',
        recommended: true,
        preview: {
          kind: 'image',
          blob: BLOB_CANARY,
          mimeType: 'image/png',
          width: 720,
          height: 480,
        },
      },
      {
        id: 'opt-card',
        label: 'Centered card',
        summary: 'Single column hero with compact CTA',
        then: 'Keep current layout structure and swap hero typography.',
        role: 'current',
        preview: {
          kind: 'html',
          htmlBlob: BLOB_CANARY,
          pngBlob: BLOB_CANARY,
          width: 640,
          height: 420,
        },
      },
    ],
  })
  assert.ok(decisionV1.projected)
  const decJson = JSON.stringify(decisionV1.projected)
  assert.ok(!decJson.includes(BLOB_CANARY), 'blob hashes must never leak')
  assert.ok(!decJson.includes('entry-dec-1'), 'entryId must never leak')
  assert.equal(decisionV1.projected.review.kind, 'decision')
  assert.equal(decisionV1.projected.review.version, 1)
  assert.equal(decisionV1.projected.review.options.length, 2)
  assert.equal(decisionV1.projected.review.options[0].letter, 'A')
  assert.equal(decisionV1.projected.review.options[0].recommended, true)
  assert.ok(decisionV1.projected.review.options[0].previewNote.includes('720×480'))
  assert.ok(decisionV1.projected.review.warning.includes('not rendered inline'))

  // Reject pick without optionId, with unknown optionId, or without confirmed: true.
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'pick',
        digest: decisionV1.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'pick',
        optionId: 'nonexistent',
        digest: decisionV1.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 22, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'pick',
        optionId: 'opt-split',
        digest: decisionV1.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Reject revise with empty/whitespace note.
  await assert.rejects(
    () =>
      service.handle(0, 23, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'revise',
        note: '   ',
        digest: decisionV1.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'empty_text' },
  )

  // Reject optionId/note on non-decision entries.
  await assert.rejects(
    () =>
      service.handle(0, 24, {
        action: 'decide',
        anchor: validMemory.anchor,
        decision: 'skip',
        note: 'unexpected note',
        digest: validMemory.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  // Execute valid pick with optional note, revise with required note, and none.
  await service.handle(0, 25, {
    action: 'decide',
    anchor: decisionV1.anchor,
    decision: 'pick',
    optionId: 'opt-split',
    note: 'Make CTA contrast stronger',
    digest: decisionV1.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'decisions.answer',
    {
      sessionId,
      entryId: 'entry-dec-1',
      kind: 'pick',
      optionId: 'opt-split',
      note: 'Make CTA contrast stronger',
    },
  ])

  await service.handle(0, 26, {
    action: 'decide',
    anchor: decisionV1.anchor,
    decision: 'revise',
    note: 'Try a darker palette',
    digest: decisionV1.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'decisions.answer',
    {
      sessionId,
      entryId: 'entry-dec-1',
      kind: 'revise',
      note: 'Try a darker palette',
    },
  ])

  await service.handle(0, 27, {
    action: 'decide',
    anchor: decisionV1.anchor,
    decision: 'none',
    digest: decisionV1.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'decisions.answer',
    {
      sessionId,
      entryId: 'entry-dec-1',
      kind: 'none',
    },
  ])

  // Version bump invalidates v1 digest cleanly.
  entries.set(decisionV1.anchor, {
    ...entries.get(decisionV1.anchor),
    version: 2,
  })
  await assert.rejects(
    () =>
      service.handle(0, 28, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'pick',
        optionId: 'opt-split',
        digest: decisionV1.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Answered decision supports undo; expired decision rejects all actions.
  entries.set(decisionV1.anchor, {
    ...entries.get(decisionV1.anchor),
    status: 'answered',
    answer: {
      kind: 'pick',
      optionId: 'opt-split',
      optionLabel: 'A · Editorial split',
      answeredAt: 1_700_000_005_000,
    },
  })
  const decisionAnswered = projectReviewEntry(entries.get(decisionV1.anchor))
  assert.deepEqual(
    decisionAnswered.review.actions.map((a) => a.id),
    ['undo'],
  )
  await service.handle(0, 29, {
    action: 'decide',
    anchor: decisionV1.anchor,
    decision: 'undo',
    digest: decisionAnswered.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), ['decisions.undo', { sessionId, entryId: 'entry-dec-1' }])

  entries.set(decisionV1.anchor, {
    ...entries.get(decisionV1.anchor),
    status: 'expired',
    answer: null,
  })
  const decisionExpired = projectReviewEntry(entries.get(decisionV1.anchor))
  assert.deepEqual(decisionExpired.review.actions, [])
  await assert.rejects(
    () =>
      service.handle(0, 30, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'none',
        digest: decisionExpired.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 7. Blocking waiting cards: trusted summary, no raw command/path/secret leaks, explicit safe decline/skip/stop only.
  const controlAsk = register({
    kind: 'control_ask',
    id: 'entry-ca-1',
    surface: 'browser',
    step: 'sign_in',
    target: `https://alice:pw@login.example.com/auth?token=${SECRET}`,
    reason: 'Complete SSO login',
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(controlAsk.projected).includes(SECRET))
  assert.ok(!JSON.stringify(controlAsk.projected).includes('alice:pw'))
  assert.deepEqual(
    controlAsk.projected.review.actions.map((a) => a.id),
    ['skip'],
  )
  await service.handle(0, 31, {
    action: 'decide',
    anchor: controlAsk.anchor,
    decision: 'skip',
    digest: controlAsk.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'control.answerAsk',
    { sessionId, entryId: 'entry-ca-1', outcome: 'skipped' },
  ])

  const surfaceAccess = register({
    kind: 'surface_access',
    id: 'entry-sa-1',
    surface: 'browser',
    targetId: 'tab-9',
    targetName: 'Upload portal',
    browserUpload: {
      url: `https://bob:pass@upload.example.com/files?key=${SECRET}`,
      files: [{ path: `${ABS_PATH}\\invoice.pdf`, name: 'invoice.pdf', size: 1024 }],
    },
    decision: null,
    after: null,
  })
  assert.ok(!JSON.stringify(surfaceAccess.projected).includes(SECRET))
  assert.ok(!JSON.stringify(surfaceAccess.projected).includes('Alice'))
  assert.deepEqual(
    surfaceAccess.projected.review.actions.map((a) => a.id),
    ['decline'],
  )
  await service.handle(0, 32, {
    action: 'decide',
    anchor: surfaceAccess.anchor,
    decision: 'decline',
    digest: surfaceAccess.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'surfaces.answerAccess',
    { sessionId, entryId: 'entry-sa-1', decision: 'deny' },
  ])

  const deviceAccess = register({
    kind: 'device_access',
    id: 'entry-da-1',
    deviceId: 'dev-secret-id',
    deviceName: 'Pixel 9',
    decision: null,
    after: null,
  })
  assert.ok(!JSON.stringify(deviceAccess.projected).includes('dev-secret-id'))
  await service.handle(0, 33, {
    action: 'decide',
    anchor: deviceAccess.anchor,
    decision: 'decline',
    digest: deviceAccess.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'devices.answerAccess',
    { sessionId, entryId: 'entry-da-1', decision: 'deny' },
  ])

  const computerApp = register({
    kind: 'computer_app',
    id: 'entry-capp-1',
    requestId: 77,
    appId: 'com.example.mail',
    appName: 'Mail',
    decision: null,
    after: null,
  })
  await service.handle(0, 34, {
    action: 'decide',
    anchor: computerApp.anchor,
    decision: 'decline',
    digest: computerApp.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'computer.answerApp',
    { sessionId, entryId: 'entry-capp-1', decision: 'deny' },
  ])

  // Only the host's local projection may offer control. Recheck the active turn,
  // permission epoch and exact pending card after asynchronous driver checks.
  {
    const app = entries.get(computerApp.anchor)
    assert.deepEqual(
      computerApp.projected.review.actions.map((action) => action.id),
      ['decline'],
    )
    let epoch = 7
    let ready = true
    let afterProbe = () => {}
    const computer = {
      generation: () => epoch,
      async canApprove() {
        afterProbe()
        return ready
      },
    }
    const local = new ReviewService(ctx, { computer })
    const scope = { sessionId, generation: epoch }
    const projected = projectReviewEntry(app, scope)
    assert.deepEqual(
      projected.review.actions.map((a) => a.id),
      ['use', 'all', 'decline'],
    )
    assert.ok(!JSON.stringify(projected).includes(app.appId))
    for (const restricted of [
      { device: { id: 'remote' } },
      { decision: 'timeout' },
      { workSessionId: 'other' },
    ]) {
      const restrictedActions = projectReviewEntry({ ...app, ...restricted }, scope).review.actions
      assert.ok(!restrictedActions.some((a) => ['use', 'all'].includes(a.id)))
    }
    const answer = {
      action: 'decide',
      anchor: computerApp.anchor,
      digest: projected.review.digest,
      decision: 'use',
      confirmed: true,
    }
    const before = calls.length
    await assert.rejects(() => service.handle(0, 34, answer), { name: 'PreviewError' })
    await assert.rejects(() => local.handle(0, 34, { ...answer, confirmed: false }), {
      code: 'operation_restricted',
    })
    epoch = undefined
    await assert.rejects(() => local.handle(0, 34, answer), { code: 'conflict' })
    epoch = 7
    ready = false
    await assert.rejects(() => local.handle(0, 34, answer), { code: 'operation_restricted' })
    ready = true
    afterProbe = () => {
      epoch++
    }
    await assert.rejects(() => local.handle(0, 34, answer), { code: 'conflict' })
    epoch = 7
    for (const stale of [
      { decision: 'timeout' },
      { requestId: app.requestId + 1 },
      { appId: 'different' },
    ]) {
      afterProbe = () => entries.set(answer.anchor, { ...app, ...stale })
      await assert.rejects(() => local.handle(0, 34, answer), { code: 'conflict' })
      entries.set(answer.anchor, app)
    }
    assert.equal(calls.length, before)
    afterProbe = () => {}
    for (const [choice, decision] of [
      ['use', 'session'],
      ['all', 'always'],
    ]) {
      await local.handle(0, 34, { ...answer, decision: choice })
      assert.deepEqual(calls.at(-1), [
        'computer.answerApp',
        { sessionId, entryId: app.id, decision },
      ])
    }
    await local.close()
    await assert.rejects(() => local.handle(0, 34, answer), { name: 'PreviewError' })
  }

  const sshAccess = register({
    kind: 'ssh_access',
    id: 'entry-ssha-1',
    targets: [
      { id: 'srv-prod', alias: 'prod-web-1', endpoint: 'root@10.0.0.5:22', tier: 'production' },
    ],
    requestedLevel: 'exec',
    reason: 'Inspect service logs',
    defaultDurationMinutes: 15,
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(sshAccess.projected).includes('10.0.0.5'))
  assert.deepEqual(
    sshAccess.projected.review.actions.map((a) => a.id),
    ['decline'],
  )
  await service.handle(0, 35, {
    action: 'decide',
    anchor: sshAccess.anchor,
    decision: 'decline',
    digest: sshAccess.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshAccess',
    { sessionId, entryId: 'entry-ssha-1', decision: 'deny' },
  ])

  const sshExec = register({
    kind: 'ssh_exec',
    id: 'entry-sshe-1',
    targets: [
      { id: 'srv-prod', alias: 'prod-web-1', endpoint: 'root@10.0.0.5:22', tier: 'production' },
    ],
    command: `rm -rf /var/data && curl -H "Authorization: Bearer ${SECRET}" https://internal`,
    cwd: '/root/secret',
    hasProduction: true,
    highRiskMatches: [{ id: 'rm-rf', label: 'Recursive delete' }],
    defaultCanary: true,
    canaryTargetAlias: 'prod-web-1',
    fullAccessOverride: false,
    expiresAt: 1_900_000_000_000,
    phase: 'pending_exec',
    outcome: null,
    after: null,
  })
  const sshExecJson = JSON.stringify(sshExec.projected)
  assert.ok(!sshExecJson.includes('rm -rf'), 'raw ssh command must never leak')
  assert.ok(!sshExecJson.includes(SECRET), 'secret must never leak')
  assert.ok(!sshExecJson.includes('/root/secret'), 'raw cwd must never leak')
  assert.deepEqual(
    sshExec.projected.review.actions.map((a) => a.id),
    ['decline'],
  )
  await service.handle(0, 36, {
    action: 'decide',
    anchor: sshExec.anchor,
    decision: 'decline',
    digest: sshExec.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshExec',
    { sessionId, entryId: 'entry-sshe-1', decision: 'deny' },
  ])

  // SSH pending_rollout exposes stop only -> sessions.answerSshRollout { decision: 'stop' }.
  entries.set(sshExec.anchor, {
    ...entries.get(sshExec.anchor),
    phase: 'pending_rollout',
  })
  const sshRollout = projectReviewEntry(entries.get(sshExec.anchor))
  assert.deepEqual(
    sshRollout.review.actions.map((a) => a.id),
    ['stop'],
  )
  await service.handle(0, 37, {
    action: 'decide',
    anchor: sshExec.anchor,
    decision: 'stop',
    digest: sshRollout.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshRollout',
    { sessionId, entryId: 'entry-sshe-1', decision: 'stop' },
  ])

  // Legacy project_hooks hides raw shell target and allows no actions.
  const hooksJson = JSON.stringify(hooksLegacy.projected)
  assert.ok(!hooksJson.includes('echo check'), 'raw hook shell target must not leak')
  assert.deepEqual(hooksLegacy.projected.review.actions, [])

  // 8. GenUI cards: Tier-1 declarative spec (save/submit/dismiss/replay), Tier-2 HTML safety,
  // unsupported interactive controls, and sensitive/password field blocking.
  const genuiSpec = register({
    kind: 'genui',
    id: 'entry-genui-1',
    format: 1,
    mode: 'spec',
    title: 'Configure deploy rollout',
    interaction: 'blocking',
    status: 'waiting',
    state: {
      hidden_meta: 'keep-me',
      canary: true,
      region: 'us',
      checks: ['lint'],
      replicas: 2,
      note: 'initial',
    },
    spec: {
      format: 1,
      subtitle: 'Pick rollout targets for {{region}}',
      body: [
        { type: 'metric', label: 'Replicas', expr: 'replicas', suffix: ' pods' },
        { type: 'switch', bind: 'canary', label: 'Canary rollout' },
        {
          type: 'segmented',
          bind: 'region',
          label: 'Region',
          options: [
            { value: 'us', label: 'US' },
            { value: 'eu', label: 'EU' },
          ],
        },
        {
          type: 'checkbox_group',
          bind: 'checks',
          label: 'Pre-flight checks',
          options: [
            { value: 'lint', label: 'Lint' },
            { value: 'e2e', label: 'E2E' },
          ],
        },
        { type: 'slider', bind: 'replicas', label: 'Replica count', min: 1, max: 5, step: 1 },
        { type: 'text_input', bind: 'note', label: 'Release note', maxLength: 120 },
      ],
      footer: {
        summaryTemplate: 'Deploy {{region}} ({{replicas}})',
        actions: [
          { type: 'button', actionId: 'apply', label: 'Apply rollout', variant: 'primary' },
        ],
      },
    },
    after: null,
  })
  assert.ok(genuiSpec.projected)
  assert.equal(genuiSpec.projected.review.kind, 'genui')
  assert.equal(genuiSpec.projected.review.status, 'pending')
  assert.equal(genuiSpec.projected.review.genui.mode, 'spec')
  assert.equal(genuiSpec.projected.review.genui.canSave, true)
  assert.equal(genuiSpec.projected.review.genui.fields.length, 5)
  assert.deepEqual(
    genuiSpec.projected.review.actions.map((a) => [a.id, Boolean(a.confirm)]),
    [
      ['save', false],
      ['submit', true],
      ['dismiss', false],
    ],
  )

  // Reject injected non-editable state key or out-of-range value.
  await assert.rejects(
    () =>
      service.handle(0, 40, {
        action: 'decide',
        anchor: genuiSpec.anchor,
        decision: 'save',
        state: { hidden_meta: 'tampered' },
        digest: genuiSpec.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 41, {
        action: 'decide',
        anchor: genuiSpec.anchor,
        decision: 'save',
        state: { replicas: 99 },
        digest: genuiSpec.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Save draft merges edited fields while preserving authoritative hidden_meta.
  await service.handle(0, 42, {
    action: 'decide',
    anchor: genuiSpec.anchor,
    decision: 'save',
    state: { canary: false, region: 'eu', checks: ['lint', 'e2e'], replicas: 3, note: 'ready' },
    digest: genuiSpec.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'genui.saveState',
    {
      sessionId,
      entryId: 'entry-genui-1',
      state: {
        hidden_meta: 'keep-me',
        canary: false,
        region: 'eu',
        checks: ['lint', 'e2e'],
        replicas: 3,
        note: 'ready',
      },
    },
  ])

  // Submit requires confirmed: true and valid actionId; computes server-side label & summary.
  await assert.rejects(
    () =>
      service.handle(0, 43, {
        action: 'decide',
        anchor: genuiSpec.anchor,
        decision: 'submit',
        actionId: 'apply',
        state: { region: 'eu', replicas: 3 },
        digest: genuiSpec.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await service.handle(0, 44, {
    action: 'decide',
    anchor: genuiSpec.anchor,
    decision: 'submit',
    actionId: 'apply',
    state: { canary: false, region: 'eu', checks: ['lint', 'e2e'], replicas: 3, note: 'go' },
    digest: genuiSpec.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'genui.submit',
    {
      sessionId,
      entryId: 'entry-genui-1',
      action: 'apply',
      label: 'Apply rollout',
      summary: 'Deploy eu (3)',
      state: {
        hidden_meta: 'keep-me',
        canary: false,
        region: 'eu',
        checks: ['lint', 'e2e'],
        replicas: 3,
        note: 'go',
      },
    },
  ])

  // Dismiss works on waiting card, and settled card rejects replay.
  await service.handle(0, 45, {
    action: 'decide',
    anchor: genuiSpec.anchor,
    decision: 'dismiss',
    digest: genuiSpec.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), ['genui.dismiss', { sessionId, entryId: 'entry-genui-1' }])

  entries.set(genuiSpec.anchor, {
    ...entries.get(genuiSpec.anchor),
    status: 'submitted',
    submission: {
      action: 'apply',
      summary: 'Deploy eu (3)',
      state: { region: 'eu', replicas: 3 },
      submittedAt: 1_700_000_010_000,
    },
  })
  await assert.rejects(
    () =>
      service.handle(0, 46, {
        action: 'decide',
        anchor: genuiSpec.anchor,
        decision: 'submit',
        actionId: 'apply',
        state: { region: 'eu' },
        digest: genuiSpec.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Tier-2 HTML card NEVER leaks raw HTML source and only permits dismiss.
  const HTML_CANARY = '<script>window.__evil_payload_9988=1</script>'
  const genuiHtml = register({
    kind: 'genui',
    id: 'entry-genui-html',
    format: 1,
    mode: 'html',
    title: 'Interactive chart',
    interaction: 'blocking',
    status: 'waiting',
    html: `<html><body>${HTML_CANARY}</body></html>`,
    fallbackMarkdown: 'Summary fallback text for GPUI.',
    state: {},
    after: null,
  })
  const htmlJson = JSON.stringify(genuiHtml.projected)
  assert.ok(!htmlJson.includes('__evil_payload_9988'), 'raw HTML must never leak')
  assert.ok(!htmlJson.includes('<script>'), 'raw HTML tags must never leak')
  assert.equal(genuiHtml.projected.review.preview, 'Summary fallback text for GPUI.')
  assert.equal(genuiHtml.projected.review.unsupported, 'unsupported_kind')
  assert.deepEqual(
    genuiHtml.projected.review.actions.map((a) => a.id),
    ['dismiss'],
  )
  await assert.rejects(
    () =>
      service.handle(0, 47, {
        action: 'decide',
        anchor: genuiHtml.anchor,
        decision: 'submit',
        actionId: 'apply',
        state: {},
        digest: genuiHtml.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await service.handle(0, 48, {
    action: 'decide',
    anchor: genuiHtml.anchor,
    decision: 'dismiss',
    digest: genuiHtml.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), ['genui.dismiss', { sessionId, entryId: 'entry-genui-html' }])

  // Spec with interactive multi-select table & chart supports save/submit, re-validates bounds,
  // preserves hidden state, and evaluates disabledWhen + summaryTemplate.
  const genuiTableChart = register({
    kind: 'genui',
    id: 'entry-genui-tbl',
    format: 1,
    mode: 'spec',
    title: 'Pick services & peak day',
    interaction: 'blocking',
    status: 'waiting',
    state: { hidden_ctx: 'untouched', picked: [], day: '' },
    spec: {
      format: 1,
      body: [
        {
          type: 'table',
          columns: [
            { key: 'name', label: 'Service', sortable: true },
            { key: 'ms', label: 'Latency', numeric: true, sortable: true },
          ],
          rows: [
            { id: 'svc-a', name: 'Relay', ms: 14.8, region: 'us' },
            { id: 'svc-b', name: 'Worker', ms: 32.1, region: 'eu' },
          ],
          searchable: true,
          filters: [{ label: 'EU', key: 'region', value: 'eu' }],
          selectable: 'multi',
          bindSelection: 'picked',
          defaultSort: { key: 'ms', desc: true },
        },
        {
          type: 'chart',
          chartType: 'bar',
          unit: 'ms',
          data: [
            { label: 'Mon', value: -5, tone: 'ok', note: 'Improved baseline' },
            { label: 'Tue', value: 18, tone: 'fox', note: 'Peak traffic' },
          ],
          bindSelected: 'day',
        },
      ],
      footer: {
        summaryTemplate: 'Picked {{picked}} on {{day}}',
        actions: [
          {
            type: 'button',
            actionId: 'go',
            label: 'Apply selection',
            disabledWhen: { key: 'picked', truthy: false },
          },
        ],
      },
    },
    after: null,
  })
  assert.equal(genuiTableChart.projected.review.unsupported, undefined)
  assert.equal(genuiTableChart.projected.review.genui.canSave, true)
  assert.equal(genuiTableChart.projected.review.genui.tables.length, 1)
  assert.equal(genuiTableChart.projected.review.genui.tables[0].rows[0].cells.region, 'us')
  assert.equal(genuiTableChart.projected.review.genui.charts.length, 1)
  assert.equal(genuiTableChart.projected.review.genui.submitActions[0].disabled, true)
  assert.deepEqual(genuiTableChart.projected.review.genui.submitActions[0].disabledWhen, {
    key: 'picked',
    truthy: false,
  })
  assert.deepEqual(
    genuiTableChart.projected.review.actions.map((a) => [a.id, Boolean(a.confirm)]),
    [
      ['save', false],
      ['submit', true],
      ['dismiss', false],
    ],
  )

  // Reject unknown table row ID and unknown chart point label.
  await assert.rejects(
    () =>
      service.handle(0, 49, {
        action: 'decide',
        anchor: genuiTableChart.anchor,
        decision: 'save',
        state: { picked: ['svc-unknown'] },
        digest: genuiTableChart.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 50, {
        action: 'decide',
        anchor: genuiTableChart.anchor,
        decision: 'save',
        state: { day: 'Sun' },
        digest: genuiTableChart.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Submit still blocked by disabledWhen when picked remains empty.
  await assert.rejects(
    () =>
      service.handle(0, 51, {
        action: 'decide',
        anchor: genuiTableChart.anchor,
        decision: 'submit',
        actionId: 'go',
        state: { picked: [], day: 'Tue' },
        digest: genuiTableChart.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Save valid multi-row table & chart point selection while preserving hidden_ctx.
  await service.handle(0, 52, {
    action: 'decide',
    anchor: genuiTableChart.anchor,
    decision: 'save',
    state: { picked: ['svc-b', 'svc-a'], day: 'Mon' },
    digest: genuiTableChart.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'genui.saveState',
    {
      sessionId,
      entryId: 'entry-genui-tbl',
      state: { hidden_ctx: 'untouched', picked: ['svc-b', 'svc-a'], day: 'Mon' },
    },
  ])

  // Submit succeeds once picked is non-empty and interpolates summaryTemplate.
  await service.handle(0, 53, {
    action: 'decide',
    anchor: genuiTableChart.anchor,
    decision: 'submit',
    actionId: 'go',
    state: { picked: ['svc-a'], day: 'Tue' },
    digest: genuiTableChart.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'genui.submit',
    {
      sessionId,
      entryId: 'entry-genui-tbl',
      action: 'go',
      label: 'Apply selection',
      summary: 'Picked svc-a on Tue',
      state: { hidden_ctx: 'untouched', picked: ['svc-a'], day: 'Tue' },
    },
  ])

  // Spec asking for password/token blocks collection & submission while allowing dismiss.
  const genuiSecret = register({
    kind: 'genui',
    id: 'entry-genui-sec',
    format: 1,
    mode: 'spec',
    title: 'Enter credentials',
    interaction: 'blocking',
    status: 'waiting',
    state: { api_token: '' },
    spec: {
      format: 1,
      body: [{ type: 'text_input', bind: 'api_token', label: 'API Token' }],
      footer: { actions: [{ type: 'button', actionId: 'go', label: 'Save' }] },
    },
    after: null,
  })
  assert.equal(genuiSecret.projected.review.unsupported, 'incomplete_scope')
  assert.ok(genuiSecret.projected.review.genui.blockedReasons.includes('sensitive_field'))
  assert.deepEqual(
    genuiSecret.projected.review.actions.map((a) => a.id),
    ['dismiss'],
  )

  // Bound table/chart using sensitive key is still blocked.
  const genuiSecretTable = register({
    kind: 'genui',
    id: 'entry-genui-sec-tbl',
    format: 1,
    mode: 'spec',
    title: 'Pick credential',
    interaction: 'blocking',
    status: 'waiting',
    state: { api_token: '' },
    spec: {
      format: 1,
      body: [
        {
          type: 'table',
          columns: [{ key: 'name', label: 'Name' }],
          rows: [{ id: 'r1', name: 'Key A' }],
          selectable: 'single',
          bindSelection: 'api_token',
        },
      ],
      footer: { actions: [{ type: 'button', actionId: 'go', label: 'Use' }] },
    },
    after: null,
  })
  assert.equal(genuiSecretTable.projected.review.unsupported, 'incomplete_scope')
  assert.ok(genuiSecretTable.projected.review.genui.blockedReasons.includes('sensitive_field'))
  assert.deepEqual(
    genuiSecretTable.projected.review.actions.map((a) => a.id),
    ['dismiss'],
  )

  // Read-only `preview` recomputes visibleWhen & dynamic metrics without calling any host RPC,
  // and enforces digest, status, HTML non-execution, and unexpected field restrictions.
  const genuiDynamic = register({
    kind: 'genui',
    id: 'entry-genui-dyn',
    format: 1,
    mode: 'spec',
    title: 'Dynamic rollout',
    interaction: 'blocking',
    status: 'waiting',
    state: { ha: false, backupRegion: 'jp-2', replicas: 2, secret_ctx: 'stay' },
    spec: {
      format: 1,
      subtitle: 'Replicas: {{replicas * (ha ? 2 : 1)}}',
      body: [
        { type: 'metric', label: 'Effective', expr: 'replicas * (ha ? 2 : 1)', suffix: ' pods' },
        { type: 'switch', bind: 'ha', label: 'Failover' },
        {
          type: 'segmented',
          bind: 'backupRegion',
          label: 'Backup region',
          visibleWhen: { key: 'ha', eq: true },
          options: [
            { value: 'jp-2', label: 'Tokyo' },
            { value: 'hk-1', label: 'Hong Kong' },
          ],
        },
        {
          type: 'button',
          actionId: 'apply_ha',
          label: 'Apply failover',
          visibleWhen: { key: 'ha', eq: true },
        },
      ],
    },
    after: null,
  })
  const callsBeforePreview = calls.length
  const prevRes = await service.handle(0, 54, {
    action: 'preview',
    anchor: genuiDynamic.anchor,
    digest: genuiDynamic.projected.review.digest,
    state: { ha: true, backupRegion: 'hk-1' },
  })
  assert.equal(calls.length, callsBeforePreview, 'preview must never invoke any host RPC')
  assert.equal(prevRes.ok, true)
  assert.equal(prevRes.preview, true)
  assert.equal(prevRes.genui.subtitle, 'Replicas: 4')
  assert.equal(prevRes.genui.infoRows[0].value, '4 pods')
  assert.deepEqual(
    prevRes.genui.fields.map((f) => f.key),
    ['ha', 'backupRegion'],
  )
  assert.deepEqual(
    prevRes.genui.submitActions.map((a) => a.actionId),
    ['apply_ha'],
  )

  // Preview rejects hidden field injection, extra keys, HTML card, stale digest, and settled card.
  await assert.rejects(
    () =>
      service.handle(0, 55, {
        action: 'preview',
        anchor: genuiDynamic.anchor,
        digest: genuiDynamic.projected.review.digest,
        state: { secret_ctx: 'tampered' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 56, {
        action: 'preview',
        anchor: genuiDynamic.anchor,
        digest: genuiDynamic.projected.review.digest,
        state: { ha: true },
        decision: 'save',
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 57, {
        action: 'preview',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        state: {},
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 58, {
        action: 'preview',
        anchor: genuiDynamic.anchor,
        digest: 'f'.repeat(64),
        state: { ha: true },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Conditional submit button revealed by ha=true can be submitted explicitly with confirmed=true.
  await service.handle(0, 59, {
    action: 'decide',
    anchor: genuiDynamic.anchor,
    decision: 'submit',
    actionId: 'apply_ha',
    state: { ha: true, backupRegion: 'hk-1' },
    digest: genuiDynamic.projected.review.digest,
    confirmed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'genui.submit',
    {
      sessionId,
      entryId: 'entry-genui-dyn',
      action: 'apply_ha',
      label: 'Apply failover',
      state: { ha: true, backupRegion: 'hk-1', replicas: 2, secret_ctx: 'stay' },
    },
  ])

  // Settled card rejects preview with operation_restricted once re-projected.
  entries.set(genuiDynamic.anchor, { ...entries.get(genuiDynamic.anchor), status: 'submitted' })
  const settledDynProj = projectReviewEntry(entries.get(genuiDynamic.anchor))
  await assert.rejects(
    () =>
      service.handle(0, 60, {
        action: 'preview',
        anchor: genuiDynamic.anchor,
        digest: settledDynProj.review.digest,
        state: { ha: true },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 9. Tier-2 HTML window actions (openHtml / answerHtml / cancelHtml):
  // Default ReviewService without explicit local Windows authorization rejects HTML window actions.
  await assert.rejects(
    () =>
      service.handle(0, 61, {
        action: 'openHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        theme: 'dark',
        locale: 'zh',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 62, {
        action: 'cancelHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: 'a'.repeat(64),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Generic decide must never accept HTML window fields or execute HTML save/submit.
  await assert.rejects(
    () =>
      service.handle(0, 63, {
        action: 'decide',
        anchor: genuiHtml.anchor,
        decision: 'dismiss',
        digest: genuiHtml.projected.review.digest,
        handle: 'a'.repeat(64),
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  // Authorized local Windows ReviewService supports openHtml -> cancelHtml / save / submit / dismiss.
  let htmlNow = 2_000_000
  let htmlCurrentSession = sessionId
  const htmlCalls = []
  let htmlFailNext = null
  const htmlStubCodec = {
    buildGenUiWindow(input) {
      return {
        document: `<!doctype html><html><body>stub:${input.theme}:${input.locale}</body></html>`,
        bridgeToken: '9'.repeat(64),
      }
    },
    parseGenUiWindowResult(raw) {
      if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
      if (raw.kind === 'cancel' || raw.kind === 'dismiss') return { kind: raw.kind }
      if (raw.kind === 'save' && raw.state && typeof raw.state === 'object') {
        return { kind: 'save', state: raw.state }
      }
      if (
        raw.kind === 'submit' &&
        typeof raw.action === 'string' &&
        raw.state &&
        typeof raw.state === 'object'
      ) {
        return {
          kind: 'submit',
          action: raw.action,
          ...(raw.label !== undefined ? { label: raw.label } : {}),
          ...(raw.summary !== undefined ? { summary: raw.summary } : {}),
          state: raw.state,
          ...(raw.payload !== undefined ? { payload: raw.payload } : {}),
        }
      }
      return null
    },
  }
  const htmlService = new ReviewService(
    {
      port: {
        async request(method, params) {
          htmlCalls.push([method, params])
          if (htmlFailNext) {
            const err = htmlFailNext
            htmlFailNext = null
            throw err
          }
          return undefined
        },
      },
      session(id) {
        if (id !== 0) throw new Error('unknown row')
        return htmlCurrentSession
      },
      reviewEntry(id, anchor) {
        if (id !== 0) return undefined
        return entries.get(anchor)
      },
    },
    {
      allowLocalHtmlWindow: true,
      htmlWindow: {
        now: () => htmlNow,
        ttlMs: 30_000,
        maxHandles: 4,
        codec: htmlStubCodec,
      },
    },
  )

  const openSave = await htmlService.handle(0, 70, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  assert.equal(openSave.ok, true)
  assert.equal(openSave.window, true)
  assert.equal(openSave.anchor, genuiHtml.anchor)
  assert.equal(openSave.digest, genuiHtml.projected.review.digest)
  assert.match(openSave.handle, /^[a-f0-9]{64}$/)
  assert.equal(openSave.bridgeToken, '9'.repeat(64))
  assert.ok(openSave.document.includes('stub:dark:zh'))
  assert.equal(htmlCalls.length, 0, 'openHtml must not call host RPC')

  // Unconfirmed answerHtml is rejected without calling host RPC or consuming handle.
  await assert.rejects(
    () =>
      htmlService.handle(0, 71, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openSave.handle,
        confirmed: false,
        result: { kind: 'save', state: { draft: 'v1' } },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(htmlCalls.length, 0)

  // Confirmed save dispatches genui.saveState and consumes handle once.
  const ansSave = await htmlService.handle(0, 72, {
    action: 'answerHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    handle: openSave.handle,
    confirmed: true,
    result: { kind: 'save', state: { draft: 'v1' } },
  })
  assert.deepEqual(ansSave, {
    ok: true,
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    decision: 'save',
  })
  assert.deepEqual(htmlCalls.at(-1), [
    'genui.saveState',
    { sessionId, entryId: 'entry-genui-html', state: { draft: 'v1' } },
  ])
  await assert.rejects(
    () =>
      htmlService.handle(0, 73, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openSave.handle,
        confirmed: true,
        result: { kind: 'save', state: { draft: 'v2' } },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Confirmed submit forwards validated action, label, summary, state, and payload to genui.submit.
  const openSubmit = await htmlService.handle(0, 74, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'light',
    locale: 'en',
  })
  const ansSubmit = await htmlService.handle(0, 75, {
    action: 'answerHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    handle: openSubmit.handle,
    confirmed: true,
    result: {
      kind: 'submit',
      action: 'apply_chart',
      label: 'Apply chart',
      summary: 'Applied range 7d',
      state: { range: '7d' },
      payload: { confirmedCount: 3 },
    },
  })
  assert.deepEqual(ansSubmit, {
    ok: true,
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    decision: 'submit',
  })
  assert.deepEqual(htmlCalls.at(-1), [
    'genui.submit',
    {
      sessionId,
      entryId: 'entry-genui-html',
      action: 'apply_chart',
      label: 'Apply chart',
      summary: 'Applied range 7d',
      state: { range: '7d' },
      payload: { confirmedCount: 3 },
    },
  ])

  // Confirmed dismiss via answerHtml dispatches genui.dismiss.
  const openDismiss = await htmlService.handle(0, 76, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  const ansDismiss = await htmlService.handle(0, 77, {
    action: 'answerHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    handle: openDismiss.handle,
    confirmed: true,
    result: { kind: 'dismiss' },
  })
  assert.deepEqual(ansDismiss, {
    ok: true,
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    decision: 'dismiss',
  })
  assert.deepEqual(htmlCalls.at(-1), ['genui.dismiss', { sessionId, entryId: 'entry-genui-html' }])

  // cancelHtml releases handle with zero host calls and invalidates later answerHtml.
  const openCancel = await htmlService.handle(0, 78, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  const callsBeforeCancel = htmlCalls.length
  const cancelRes = await htmlService.handle(0, 79, {
    action: 'cancelHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    handle: openCancel.handle,
  })
  assert.deepEqual(cancelRes, {
    ok: true,
    cancelled: true,
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
  })
  assert.equal(htmlCalls.length, callsBeforeCancel, 'cancelHtml must never call host RPC')
  await assert.rejects(
    () =>
      htmlService.handle(0, 80, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openCancel.handle,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Changing entry.html or session invalidates an open handle cleanly; host error maps safely.
  const openStale = await htmlService.handle(0, 81, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  htmlCurrentSession = 'sess-switched'
  await assert.rejects(
    () =>
      htmlService.handle(0, 82, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openStale.handle,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  htmlCurrentSession = sessionId

  const origHtmlEntry = entries.get(genuiHtml.anchor)
  entries.set(genuiHtml.anchor, { ...origHtmlEntry, html: '<div>mutated</div>' })
  await assert.rejects(
    () =>
      htmlService.handle(0, 83, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openStale.handle,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  entries.set(genuiHtml.anchor, origHtmlEntry)

  // Host RPC failure surfaces safe code without leaking secrets and does not allow handle replay.
  htmlFailNext = makePortError(PortRequestError, {
    code: 'not_found',
    message: `Already answered ${SECRET}`,
    data: { reason: 'already_answered' },
  })
  await assert.rejects(
    () =>
      htmlService.handle(0, 84, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openStale.handle,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'permission_already_answered')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  await assert.rejects(
    () =>
      htmlService.handle(0, 85, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openStale.handle,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // TTL expiration invalidates handle; close() clears handles and rejects subsequent calls.
  const openExpire = await htmlService.handle(0, 86, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  htmlNow += 30_001
  await assert.rejects(
    () =>
      htmlService.handle(0, 87, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: openExpire.handle,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await htmlService.close()
  await assert.rejects(
    () =>
      htmlService.handle(0, 88, {
        action: 'openHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        theme: 'dark',
        locale: 'zh',
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )

  // Real default codec (B's review-genui-window.ts) integrates cleanly with ReviewService:
  // produces sandboxed parent-shell document + 64-hex bridgeToken, rejects invalid/extra keys,
  // and dispatches validated submit to genui.submit.
  const realCodecCalls = []
  const realHtmlService = new ReviewService(
    {
      port: {
        async request(method, params) {
          realCodecCalls.push([method, params])
          return undefined
        },
      },
      session: (id) => {
        if (id !== 0) throw new Error('unknown row')
        return sessionId
      },
      reviewEntry: (id, anchor) => (id === 0 ? entries.get(anchor) : undefined),
    },
    { allowLocalHtmlWindow: true },
  )
  const realOpened = await realHtmlService.handle(0, 89, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  assert.equal(realOpened.ok, true)
  assert.equal(realOpened.window, true)
  assert.match(realOpened.handle, /^[a-f0-9]{64}$/)
  assert.match(realOpened.bridgeToken, /^[a-f0-9]{64}$/)
  assert.notEqual(realOpened.handle, realOpened.bridgeToken)
  assert.ok(realOpened.document.includes('sandbox="allow-scripts"'))
  assert.ok(realOpened.document.includes('Content-Security-Policy'))
  assert.ok(!realOpened.document.includes(realOpened.handle))

  // Extra unexpected field inside result is rejected by B's strict parser before host RPC.
  await assert.rejects(
    () =>
      realHtmlService.handle(0, 90, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: genuiHtml.projected.review.digest,
        handle: realOpened.handle,
        confirmed: true,
        result: { kind: 'submit', action: 'apply', state: { ok: true }, extra: 1 },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.equal(realCodecCalls.length, 0)

  const realSubmitted = await realHtmlService.handle(0, 91, {
    action: 'answerHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    handle: realOpened.handle,
    confirmed: true,
    result: {
      kind: 'submit',
      action: 'apply_real',
      label: 'Apply',
      summary: 'Confirmed via real codec',
      state: { mode: 'pro', count: 2 },
      payload: { approved: true },
    },
  })
  assert.deepEqual(realSubmitted, {
    ok: true,
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    decision: 'submit',
  })
  assert.deepEqual(realCodecCalls.at(-1), [
    'genui.submit',
    {
      sessionId,
      entryId: 'entry-genui-html',
      action: 'apply_real',
      label: 'Apply',
      summary: 'Confirmed via real codec',
      state: { mode: 'pro', count: 2 },
      payload: { approved: true },
    },
  ])
  await realHtmlService.close()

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
