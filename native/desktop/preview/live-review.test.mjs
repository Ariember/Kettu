// Run alone with `node native/desktop/preview/live-review.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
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

export async function verifyLiveReview(
  ReviewService,
  projectReviewEntry,
  PortRequestError,
  LiveDiagnostics,
) {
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
      ['change', false],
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
      ['use', false],
      ['all', false],
      ['skip', false],
    ],
  )
  assert.deepEqual(projectMcpPending.projected.review.projectMcp, {
    mode: 'settings',
    decision: null,
    files: ['.mcp.json', 'settings.json'],
    items: [
      { kind: 'server', name: 'internal-api', target: 'https://mcp.example.com/sse' },
      { kind: 'server', name: 'local-cli', target: '<path>/mcp.exe --token [redacted]' },
      { kind: 'env', name: 'GITHUB_TOKEN' },
    ],
  })

  const projectMcpInstructions = register({
    kind: 'project_mcp',
    id: 'entry-pmcp-instructions',
    files: ['AGENTS.md'],
    servers: [],
    items: [{ kind: 'setting', target: 'AGENTS.md' }],
    instructions: true,
    decision: null,
    after: null,
  })
  assert.equal(projectMcpInstructions.projected.review.projectMcp?.mode, 'instructions')
  assert.deepEqual(
    projectMcpInstructions.projected.review.actions.map((a) => a.id),
    ['use', 'skip'],
  )

  const projectMcpFolderTrust = register({
    kind: 'project_mcp',
    id: 'entry-pmcp-trust',
    files: [],
    servers: [],
    items: [],
    folderTrust: true,
    decision: null,
    after: null,
  })
  assert.equal(projectMcpFolderTrust.projected.review.unsupported, undefined)
  assert.equal(projectMcpFolderTrust.projected.review.projectMcp?.mode, 'folder_trust')
  assert.deepEqual(
    projectMcpFolderTrust.projected.review.actions.map((a) => a.id),
    ['use', 'skip'],
  )

  const projectMcpSettled = register({
    kind: 'project_mcp',
    id: 'entry-pmcp-settled',
    files: ['AGENTS.md'],
    servers: [],
    items: [{ kind: 'setting', target: 'AGENTS.md' }],
    decision: 'all',
    device: { id: 'dev-1', name: 'iPad Pro' },
    after: null,
  })
  assert.deepEqual(projectMcpSettled.projected.review.projectMcp, {
    mode: 'settings',
    decision: 'all',
    files: ['AGENTS.md'],
    items: [{ kind: 'setting', name: 'AGENTS.md' }],
    deviceName: 'iPad Pro',
  })

  const projectMcpNotice = register({
    kind: 'project_mcp',
    id: 'entry-pmcp-notice',
    files: ['.mcp.json'],
    servers: [{ name: 'local', target: 'npx local-mcp' }],
    notice: true,
    decision: null,
    after: null,
  })
  assert.equal(projectMcpNotice.projected.review.status, 'info')
  assert.equal(projectMcpNotice.projected.review.projectMcp?.mode, 'notice')
  assert.deepEqual(projectMcpNotice.projected.review.actions, [])

  // 3. Incomplete / overflowing scope must refuse grant actions while keeping safe decline.
  // Valid bodies up to MEMORY_BODY_CHARS (8,000) remain grantable; only >8,000 truncates.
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
      body: 'x'.repeat(8_500),
    },
    after: null,
  })
  assert.equal(oversizedMemory.projected.review.unsupported, 'incomplete_scope')
  assert.deepEqual(
    oversizedMemory.projected.review.actions.map((a) => a.id),
    ['skip'],
  )

  const longValidMemory = register({
    kind: 'memory',
    id: 'entry-mem-long-ok',
    layer: 'global',
    action: 'remember',
    memoryId: null,
    title: 'Detailed note',
    status: 'proposed',
    undo: null,
    draft: {
      title: 'Detailed note',
      description: 'Within MEMORY_BODY_CHARS (8,000)',
      body: 'x'.repeat(3_500),
    },
    after: null,
  })
  assert.equal(longValidMemory.projected.review.unsupported, undefined)
  assert.deepEqual(
    longValidMemory.projected.review.actions.map((a) => a.id),
    ['remember', 'skip'],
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

  assert.deepEqual(validMemory.projected.review.memory, {
    layer: 'global',
    title: 'Use pnpm',
    step: false,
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
  assert.deepEqual(memoryUndoable.projected.review.memory, {
    layer: 'project',
    title: 'Project rule',
    step: true,
  })
  const withoutUndo = projectReviewEntry({ ...entries.get(memoryUndoable.anchor), undo: null })
  assert.equal(withoutUndo.review.memory.step, true)
  assert.deepEqual(withoutUndo.review.actions, [])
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
  assert.equal(artifactValid.projected.title, 'Design Spec')
  assert.deepEqual(artifactValid.projected.review.artifact, {
    key: createHash('sha256').update('art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3').digest('hex'),
    version: 3,
    writes: 2,
  })
  const deleted = projectReviewEntry({
    kind: 'artifact',
    id: 'entry-art-deleted',
    artifactId: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3',
    title: 'Design Spec',
    action: 'delete',
    version: null,
    writes: 1,
    after: null,
  })
  assert.equal(deleted.review.artifact.key, artifactValid.projected.review.artifact.key)
  assert.equal(deleted.review.artifact.version, null)
  assert.deepEqual(deleted.review.actions, [])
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
  assert.equal(botTargetPending.projected.review.unsupported, undefined)
  assert.deepEqual(
    botTargetPending.projected.review.actions.map((a) => a.id),
    ['use', 'all', 'decline'],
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
      ['confirm', false],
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

  // Reject obsolete secondary-confirmation `confirmed` field on decide requests.
  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'decide',
        anchor: settingsPending.anchor,
        decision: 'change',
        digest: settingsPending.projected.review.digest,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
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
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Execute direct 1-click settings_change without secondary confirmation -> settings.answerChange.
  const resSettings = await service.handle(0, 5, {
    action: 'decide',
    anchor: settingsPending.anchor,
    decision: 'change',
    digest: settingsPending.projected.review.digest,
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
  })
  assert.deepEqual(calls.at(-1), ['settings.undoChange', { sessionId, entryId: 'entry-set-1' }])

  // Execute memory remember & undo.
  await service.handle(0, 8, {
    action: 'decide',
    anchor: validMemory.anchor,
    decision: 'remember',
    digest: validMemory.projected.review.digest,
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
  })
  assert.deepEqual(calls.at(-1), ['sessions.undoMemory', { sessionId, entryId: 'entry-mem-2' }])

  // In-session memory links: written/accepted/undone-forget resolve openMemory; proposed/standing-forget reject.
  assert.deepEqual(memoryUndoable.projected.review.botLinks, [
    {
      key: 'open_memory',
      kind: 'memory',
      label: 'Project rule',
      meta: 'Project',
      clickable: true,
    },
  ])
  const memGlobalAccepted = register({
    kind: 'memory',
    id: 'entry-mem-global-ok',
    layer: 'global',
    action: 'remember',
    memoryId: 'global-9',
    title: 'Global preference',
    status: 'accepted',
    undo: null,
    draft: null,
    after: null,
  })
  assert.equal(memGlobalAccepted.projected.review.memory.step, false)
  assert.equal(memGlobalAccepted.projected.review.botLinks?.[0]?.key, 'open_memory')
  const memBotWritten = register({
    kind: 'memory',
    id: 'entry-mem-bot-ok',
    layer: 'bot',
    action: 'update',
    memoryId: 'bot-doc-3',
    title: 'Bot note',
    status: 'written',
    undo: 'undo-bot-1',
    draft: null,
    after: null,
  })
  const memForgetStanding = register({
    kind: 'memory',
    id: 'entry-mem-forget-done',
    layer: 'project',
    action: 'forget',
    memoryId: 'gone-1',
    title: 'Removed fact',
    status: 'written',
    undo: 'undo-forget-1',
    draft: null,
    after: null,
  })
  assert.equal(memForgetStanding.projected.review.botLinks, undefined)
  const memForgetUndone = register({
    kind: 'memory',
    id: 'entry-mem-forget-undone',
    layer: 'project',
    action: 'forget',
    memoryId: 'restored-1',
    title: 'Restored fact',
    status: 'undone',
    undo: null,
    draft: null,
    after: null,
  })
  assert.equal(memForgetUndone.projected.review.memory.step, true)
  assert.equal(memForgetUndone.projected.review.botLinks?.[0]?.key, 'open_memory')

  const memLinkEntries = new Map([
    [memGlobalAccepted.anchor, entries.get(memGlobalAccepted.anchor)],
    [memoryUndoable.anchor, entries.get(memoryUndoable.anchor)],
    [memBotWritten.anchor, entries.get(memBotWritten.anchor)],
    [memForgetStanding.anchor, entries.get(memForgetStanding.anchor)],
    [memForgetUndone.anchor, entries.get(memForgetUndone.anchor)],
  ])
  const memLinkService = new ReviewService({
    port: {
      async request(method) {
        if (method === 'sessions.summary') {
          return {
            summary: {
              id: sessionId,
              projectPath: '/repo/authorized',
              bot: { botId: 'bot-mem-1' },
            },
          }
        }
        throw new Error(`unexpected: ${method}`)
      },
    },
    project(raw) {
      assert.equal(raw, '/repo/authorized')
      return '/repo/authorized'
    },
    session: () => sessionId,
    reviewEntry: (_id, anchor) => memLinkEntries.get(anchor),
  })
  const openGlobalRes = await memLinkService.handle(0, 91, {
    action: 'botLink',
    anchor: memGlobalAccepted.anchor,
    digest: memGlobalAccepted.projected.review.digest,
    target: 'open_memory',
  })
  assert.deepEqual(openGlobalRes.openMemory, { layer: 'global', entryId: 'global-9' })
  const openProjRes = await memLinkService.handle(0, 92, {
    action: 'botLink',
    anchor: memoryUndoable.anchor,
    digest: memoryUndoable.projected.review.digest,
    target: 'open_memory',
  })
  assert.deepEqual(openProjRes.openMemory, {
    layer: 'project',
    project: '/repo/authorized',
    entryId: 'mem-42',
  })
  const openBotRes = await memLinkService.handle(0, 93, {
    action: 'botLink',
    anchor: memBotWritten.anchor,
    digest: memBotWritten.projected.review.digest,
    target: 'open_memory',
  })
  assert.deepEqual(openBotRes.openMemory, {
    layer: 'bot',
    botId: 'bot-mem-1',
    entryId: 'bot-doc-3',
  })
  const openRestoredRes = await memLinkService.handle(0, 94, {
    action: 'botLink',
    anchor: memForgetUndone.anchor,
    digest: memForgetUndone.projected.review.digest,
    target: 'open_memory',
  })
  assert.deepEqual(openRestoredRes.openMemory, {
    layer: 'project',
    project: '/repo/authorized',
    entryId: 'restored-1',
  })
  await assert.rejects(
    () =>
      memLinkService.handle(0, 95, {
        action: 'botLink',
        anchor: memForgetStanding.anchor,
        digest: memForgetStanding.projected.review.digest,
        target: 'open_memory',
      }),
    { code: 'operation_restricted' },
  )
  await memLinkService.close()

  // Execute routine confirm, bot delete confirm (keepSessions: true), project_mcp use, bot_target_access decline.
  await service.handle(0, 10, {
    action: 'decide',
    anchor: routinePending.anchor,
    decision: 'confirm',
    digest: routinePending.projected.review.digest,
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
  })
  assert.deepEqual(calls.at(-1), ['market.undoMcpChange', { sessionId, entryId: 'entry-mcp-1' }])

  await service.handle(0, 19, {
    action: 'decide',
    anchor: extensionInstallPending.anchor,
    decision: 'confirm',
    digest: extensionInstallPending.projected.review.digest,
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
  assert.equal(decisionV1.projected.review.options[0].canLoadMedia, true)
  assert.equal(decisionV1.projected.review.options[1].canOpenHtml, true)
  assert.equal(decisionV1.projected.review.options[1].canLoadMedia, true)

  // Reject pick without optionId or with unknown optionId.
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'decide',
        anchor: decisionV1.anchor,
        decision: 'pick',
        digest: decisionV1.projected.review.digest,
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
      }),
    { name: 'PreviewError', code: 'invalid_request' },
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
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 7. Blocking waiting cards: sanitized scope, no raw path/secret leaks, full upstream actions.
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
    ['confirm', 'skip'],
  )
  await service.handle(0, 31, {
    action: 'decide',
    anchor: controlAsk.anchor,
    decision: 'confirm',
    digest: controlAsk.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'control.answerAsk',
    { sessionId, entryId: 'entry-ca-1', outcome: 'done' },
  ])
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
    ['use', 'decline'],
  )
  await service.handle(0, 32, {
    action: 'decide',
    anchor: surfaceAccess.anchor,
    decision: 'use',
    digest: surfaceAccess.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'surfaces.answerAccess',
    { sessionId, entryId: 'entry-sa-1', decision: 'allow' },
  ])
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
  assert.deepEqual(
    deviceAccess.projected.review.actions.map((a) => a.id),
    ['use', 'all', 'decline'],
  )
  await service.handle(0, 33, {
    action: 'decide',
    anchor: deviceAccess.anchor,
    decision: 'use',
    digest: deviceAccess.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'devices.answerAccess',
    { sessionId, entryId: 'entry-da-1', decision: 'session' },
  ])
  await service.handle(0, 33, {
    action: 'decide',
    anchor: deviceAccess.anchor,
    decision: 'all',
    digest: deviceAccess.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'devices.answerAccess',
    { sessionId, entryId: 'entry-da-1', decision: 'always' },
  ])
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
    }
    const before = calls.length
    await assert.rejects(() => service.handle(0, 34, answer), { name: 'PreviewError' })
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
  assert.deepEqual(
    sshAccess.projected.review.actions.map((a) => a.id),
    ['confirm', 'use', 'decline'],
  )
  assert.equal(sshAccess.projected.review.sshAccess?.defaultDuration, 15)
  assert.equal(sshAccess.projected.review.sshAccess?.allowReadOnly, true)
  await service.handle(0, 35, {
    action: 'decide',
    anchor: sshAccess.anchor,
    decision: 'confirm',
    digest: sshAccess.projected.review.digest,
    durationMinutes: 30,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshAccess',
    { sessionId, entryId: 'entry-ssha-1', decision: 'allow', durationMinutes: 30 },
  ])
  await service.handle(0, 35, {
    action: 'decide',
    anchor: sshAccess.anchor,
    decision: 'use',
    digest: sshAccess.projected.review.digest,
    durationMinutes: 0,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshAccess',
    { sessionId, entryId: 'entry-ssha-1', decision: 'allow_readonly', durationMinutes: 0 },
  ])
  await assert.rejects(
    () =>
      service.handle(0, 35, {
        action: 'decide',
        anchor: sshAccess.anchor,
        decision: 'confirm',
        digest: sshAccess.projected.review.digest,
        durationMinutes: 45,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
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
      { id: 'srv-prod-1', alias: 'prod-web-1', endpoint: 'root@10.0.0.5:22', tier: 'production' },
      { id: 'srv-prod-2', alias: 'prod-web-2', endpoint: 'root@10.0.0.6:22', tier: 'production' },
    ],
    command: `rm -rf /var/data && curl -H "Authorization: Bearer ${SECRET}" https://internal`,
    cwd: '/srv/app',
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
  assert.ok(sshExecJson.includes('rm -rf /var/data'), 'sanitized command is shown for review')
  assert.ok(!sshExecJson.includes(SECRET), 'secret must never leak')
  assert.deepEqual(
    sshExec.projected.review.actions.map((a) => a.id),
    ['confirm', 'decline'],
  )
  assert.equal(sshExec.projected.review.sshExec?.canCanary, true)
  await service.handle(0, 36, {
    action: 'decide',
    anchor: sshExec.anchor,
    decision: 'confirm',
    digest: sshExec.projected.review.digest,
    canary: true,
    canaryAlias: 'prod-web-2',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshExec',
    {
      sessionId,
      entryId: 'entry-sshe-1',
      decision: 'run',
      canary: true,
      canaryAlias: 'prod-web-2',
    },
  ])
  await assert.rejects(
    () =>
      service.handle(0, 36, {
        action: 'decide',
        anchor: sshExec.anchor,
        decision: 'confirm',
        digest: sshExec.projected.review.digest,
        canary: true,
        canaryAlias: 'unknown-host',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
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

  // SSH pending_rollout with failed canary puts stop primary and confirm danger.
  entries.set(sshExec.anchor, {
    ...entries.get(sshExec.anchor),
    phase: 'pending_rollout',
    canaryResult: {
      serverId: 'srv-prod-1',
      alias: 'prod-web-1',
      status: 'failed',
      exitCode: 1,
      durationMs: 420,
      stderr: 'permission denied',
    },
  })
  const sshRollout = projectReviewEntry(entries.get(sshExec.anchor))
  assert.deepEqual(
    sshRollout.review.actions.map((a) => [a.id, a.style]),
    [
      ['stop', 'primary'],
      ['confirm', 'danger'],
    ],
  )
  assert.equal(sshRollout.review.sshExec?.canaryFailed, true)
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
  await service.handle(0, 37, {
    action: 'decide',
    anchor: sshExec.anchor,
    decision: 'confirm',
    digest: sshRollout.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerSshRollout',
    { sessionId, entryId: 'entry-sshe-1', decision: 'continue' },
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
      ['submit', false],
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

  // Submit works directly in 1 click with valid actionId (no secondary confirmed flag needed) and computes server-side label & summary.
  await assert.rejects(
    () =>
      service.handle(0, 43, {
        action: 'decide',
        anchor: genuiSpec.anchor,
        decision: 'submit',
        actionId: 'unknown_action',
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
      ['submit', false],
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

  // Conditional submit button revealed by ha=true can be submitted directly in 1 click.
  await service.handle(0, 59, {
    action: 'decide',
    anchor: genuiDynamic.anchor,
    decision: 'submit',
    actionId: 'apply_ha',
    state: { ha: true, backupRegion: 'hk-1' },
    digest: genuiDynamic.projected.review.digest,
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

  // Direct save from isolated HTML window dispatches genui.saveState without secondary confirmed flag and consumes handle once.
  const ansSave = await htmlService.handle(0, 72, {
    action: 'answerHtml',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
    handle: openSave.handle,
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
        result: { kind: 'save', state: { draft: 'v2' } },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Direct submit forwards validated action, label, summary, state, and payload to genui.submit.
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

  // Direct dismiss via answerHtml dispatches genui.dismiss without secondary confirmation.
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
    result: {
      kind: 'submit',
      action: 'apply_real',
      label: 'Apply',
      summary: 'Submitted via real codec',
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

  // Settled HTML GenUI card opens read-only via openHtml (no save button) and refuses answerHtml.
  const settledHtmlEntry = { ...entries.get(genuiHtml.anchor), status: 'submitted' }
  entries.set(genuiHtml.anchor, settledHtmlEntry)
  const settledHtmlProj = projectReviewEntry(settledHtmlEntry, {
    sessionId,
    generation: undefined,
    allowLocalHtmlWindow: true,
  })
  assert.equal(settledHtmlProj.review.unsupported, undefined)
  const openedSettledHtml = await realHtmlService.handle(0, 92, {
    action: 'openHtml',
    anchor: genuiHtml.anchor,
    digest: settledHtmlProj.review.digest,
    theme: 'dark',
    locale: 'zh',
  })
  assert.equal(openedSettledHtml.ok, true)
  assert.equal(openedSettledHtml.readOnly, true)
  assert.ok(!openedSettledHtml.document.includes('id="save-btn"'))
  await assert.rejects(
    () =>
      realHtmlService.handle(0, 93, {
        action: 'answerHtml',
        anchor: genuiHtml.anchor,
        digest: settledHtmlProj.review.digest,
        handle: openedSettledHtml.handle,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await realHtmlService.handle(0, 94, {
    action: 'cancelHtml',
    anchor: genuiHtml.anchor,
    digest: settledHtmlProj.review.digest,
    handle: openedSettledHtml.handle,
  })
  entries.set(genuiHtml.anchor, origHtmlEntry)
  assert.deepEqual(realCodecCalls.at(-1), [
    'genui.submit',
    {
      sessionId,
      entryId: 'entry-genui-html',
      action: 'apply_real',
      label: 'Apply',
      summary: 'Submitted via real codec',
      state: { mode: 'pro', count: 2 },
      payload: { approved: true },
    },
  ])
  await realHtmlService.close()

  // 10. Promote HTML GenUI card to artifact and open promoted GenUI artifact.
  const promotedId = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
  const promoteCalls = []
  const promoteService = new ReviewService({
    session: () => sessionId,
    reviewEntry: (_id, anchor) => entries.get(anchor),
    port: {
      request: async (method, params) => {
        promoteCalls.push([method, params])
        if (method === 'genui.promote') return { artifactId: promotedId, version: 1 }
        if (method === 'artifacts.versions') return [{ version: 1 }]
        return { ok: true }
      },
    },
  })
  const promotedRes = await promoteService.handle(0, 92, {
    action: 'promoteGenUi',
    anchor: genuiHtml.anchor,
    digest: genuiHtml.projected.review.digest,
  })
  assert.deepEqual(promotedRes, {
    ok: true,
    anchor: genuiHtml.anchor,
    decision: 'open',
    digest: genuiHtml.projected.review.digest,
    openArtifactId: promotedId,
  })
  assert.deepEqual(promoteCalls.at(-1), [
    'genui.promote',
    { sessionId, entryId: 'entry-genui-html' },
  ])
  // Non-HTML GenUI card without artifactId rejects promoteGenUi.
  const currentSpecProj = projectReviewEntry(entries.get(genuiSpec.anchor))
  await assert.rejects(
    () =>
      promoteService.handle(0, 93, {
        action: 'promoteGenUi',
        anchor: genuiSpec.anchor,
        digest: currentSpecProj.review.digest,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  // Stale digest rejects promoteGenUi.
  await assert.rejects(
    () =>
      promoteService.handle(0, 94, {
        action: 'promoteGenUi',
        anchor: genuiHtml.anchor,
        digest: '0'.repeat(64),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // Once artifactId is recorded on the GenUI entry, decide open verifies artifact and returns openArtifactId.
  const promotedEntry = {
    ...entries.get(genuiHtml.anchor),
    status: 'submitted',
    artifactId: promotedId,
  }
  entries.set(genuiHtml.anchor, promotedEntry)
  const promotedProj = projectReviewEntry(promotedEntry)
  const openPromoted = await promoteService.handle(0, 95, {
    action: 'decide',
    anchor: genuiHtml.anchor,
    decision: 'open',
    digest: promotedProj.review.digest,
  })
  assert.deepEqual(openPromoted, {
    ok: true,
    anchor: genuiHtml.anchor,
    decision: 'open',
    digest: promotedProj.review.digest,
    openArtifactId: promotedId,
  })
  assert.deepEqual(promoteCalls.at(-1), ['artifacts.versions', { id: promotedId }])
  await promoteService.close()

  // 11. Round 2 real approval cards: browser_origin, bot_ssh_access, bot_target_access (handoff/multi/register),
  // bot_channel_reply, bot_work_request, market_publish, file_access, computer_setup, problem_report, decision history+artifact.
  const browserOrigin = register({
    kind: 'browser_origin',
    id: 'entry-bo-1',
    requestId: 12,
    origin: 'https://docs.example.com',
    decision: null,
    after: null,
  })
  assert.deepEqual(
    browserOrigin.projected.review.actions.map((a) => a.id),
    ['use', 'all', 'decline'],
  )
  await service.handle(0, 101, {
    action: 'decide',
    anchor: browserOrigin.anchor,
    decision: 'all',
    digest: browserOrigin.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'browser.answerOrigin',
    { sessionId, entryId: 'entry-bo-1', decision: 'project' },
  ])

  const botSsh = register({
    kind: 'bot_ssh_access',
    id: 'entry-bssh-1',
    botId: 'bot-1',
    botName: 'Ops Bot',
    serverId: 'srv-1',
    alias: 'api-01',
    endpoint: 'deploy@10.0.1.9:22',
    production: true,
    current: 'none',
    level: 'exec',
    reason: 'Check nginx status',
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.deepEqual(
    botSsh.projected.review.actions.map((a) => a.id),
    ['use', 'all', 'decline'],
  )
  await service.handle(0, 102, {
    action: 'decide',
    anchor: botSsh.anchor,
    decision: 'use',
    digest: botSsh.projected.review.digest,
    level: 'read',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerBotSshAccess',
    { sessionId, entryId: 'entry-bssh-1', decision: 'allow_once', level: 'read' },
  ])
  const botSshReadOnly = register({
    ...entries.get(botSsh.anchor),
    id: 'entry-bssh-2',
    level: 'read',
  })
  await assert.rejects(
    () =>
      service.handle(0, 103, {
        action: 'decide',
        anchor: botSshReadOnly.anchor,
        decision: 'all',
        digest: botSshReadOnly.projected.review.digest,
        level: 'exec',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Bot handoff ask
  const botHandoff = register({
    kind: 'bot_target_access',
    id: 'entry-bta-handoff',
    botId: 'bot-1',
    botName: 'Triage Bot',
    botHandle: 'triage',
    hostId: null,
    hostName: 'Workstation',
    platform: 'win32',
    online: true,
    alreadyAuthorizedHost: false,
    requestedProjectPath: null,
    requestedProjectName: null,
    availableProjects: [],
    existingProjects: [],
    reason: 'Escalate bug fix',
    handoff: { botId: 'bot-2', name: 'Fixer', handle: 'fixer', text: 'Fix login redirect' },
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.deepEqual(
    botHandoff.projected.review.actions.map((a) => a.id),
    ['use', 'decline'],
  )
  await service.handle(0, 104, {
    action: 'decide',
    anchor: botHandoff.anchor,
    decision: 'use',
    digest: botHandoff.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerBotTargetAccess',
    {
      sessionId,
      entryId: 'entry-bta-handoff',
      decision: 'allow_once',
      projectMode: 'all_projects',
      projectPaths: [],
    },
  ])

  // Bot target multi-project selection maps indices back to authoritative paths without leaking paths
  const botTargetMulti = register({
    kind: 'bot_target_access',
    id: 'entry-bta-multi',
    botId: 'bot-1',
    botName: 'Release Helper',
    botHandle: 'release',
    hostId: 'host-2',
    hostName: 'Mac Studio',
    platform: 'darwin',
    online: true,
    alreadyAuthorizedHost: false,
    requestedProjectPath: null,
    requestedProjectName: null,
    availableProjects: [
      { path: '/Users/alice/secret/repo-a', name: 'Repo A' },
      { path: '/Users/alice/secret/repo-b', name: 'Repo B' },
    ],
    existingProjects: ['/Users/alice/secret/repo-a'],
    reason: 'Build release notes',
    level: 'write',
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(botTargetMulti.projected).includes('/Users/alice/secret'))
  assert.equal(botTargetMulti.projected.review.botTarget?.canLowerToRead, true)
  assert.equal(botTargetMulti.projected.review.botTarget?.projects?.length, 2)
  await assert.rejects(
    () =>
      service.handle(0, 105, {
        action: 'decide',
        anchor: botTargetMulti.anchor,
        decision: 'use',
        digest: botTargetMulti.projected.review.digest,
        projectMode: 'selected_projects',
        projectIndices: [],
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 106, {
        action: 'decide',
        anchor: botTargetMulti.anchor,
        decision: 'use',
        digest: botTargetMulti.projected.review.digest,
        projectMode: 'all_projects',
        level: 'full',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await service.handle(0, 107, {
    action: 'decide',
    anchor: botTargetMulti.anchor,
    decision: 'all',
    digest: botTargetMulti.projected.review.digest,
    projectMode: 'selected_projects',
    projectIndices: [1],
    level: 'read',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerBotTargetAccess',
    {
      sessionId,
      entryId: 'entry-bta-multi',
      decision: 'allow_permanent',
      projectMode: 'selected_projects',
      projectPaths: ['/Users/alice/secret/repo-b'],
      level: 'read',
    },
  ])

  // Bot registerProjectOnly enforces allow_permanent + registerProject: true
  const botRegister = register({
    kind: 'bot_target_access',
    id: 'entry-bta-reg',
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
    registerProjectOnly: true,
    availableProjects: [],
    existingProjects: [],
    reason: 'Register folder',
    level: 'write',
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.deepEqual(
    botRegister.projected.review.actions.map((a) => a.id),
    ['all', 'decline'],
  )
  await service.handle(0, 108, {
    action: 'decide',
    anchor: botRegister.anchor,
    decision: 'all',
    digest: botRegister.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerBotTargetAccess',
    {
      sessionId,
      entryId: 'entry-bta-reg',
      decision: 'allow_permanent',
      projectMode: 'selected_projects',
      projectPaths: [ABS_PATH],
      level: 'write',
      registerProject: true,
    },
  ])

  // Bot channel reply: hides botId/replyId, supports edited text & keep
  const channelReply = register({
    kind: 'bot_channel_reply',
    id: 'entry-bcr-1',
    botId: 'bot-secret-id',
    replyId: 'reply-secret-id',
    channelKey: 'feishu',
    channelTitle: 'Feishu',
    chatTitle: 'Release Group',
    sendAs: 'Release Bot',
    ask: { senderLabel: 'Bob', text: 'Is v2 ready?' },
    body: 'Yes, v2 is ready.',
    files: [{ name: 'notes.md', size: 512, kind: 'file' }],
    state: 'waiting',
    after: null,
  })
  const bcrJson = JSON.stringify(channelReply.projected)
  assert.ok(!bcrJson.includes('bot-secret-id'))
  assert.ok(!bcrJson.includes('reply-secret-id'))
  assert.deepEqual(
    channelReply.projected.review.actions.map((a) => a.id),
    ['confirm', 'keep'],
  )
  await service.handle(0, 109, {
    action: 'decide',
    anchor: channelReply.anchor,
    decision: 'confirm',
    digest: channelReply.projected.review.digest,
    text: 'Yes, v2.1 is ready!',
  })
  assert.deepEqual(calls.at(-1), [
    'bots.channelReplyAnswer',
    {
      botId: 'bot-secret-id',
      replyId: 'reply-secret-id',
      action: 'send',
      text: 'Yes, v2.1 is ready!',
    },
  ])
  await service.handle(0, 110, {
    action: 'decide',
    anchor: channelReply.anchor,
    decision: 'keep',
    digest: channelReply.projected.review.digest,
  })
  assert.deepEqual(calls.at(-1), [
    'bots.channelReplyAnswer',
    { botId: 'bot-secret-id', replyId: 'reply-secret-id', action: 'keep' },
  ])

  // Bot work request: filters destructive allow_always, forwards permissions.respond with authoritative requestId
  const botWork = register({
    kind: 'bot_work_request',
    id: 'entry-bwr-1',
    workSessionId: 'work-sess-1',
    workSessionTitle: 'Cleanup job',
    workAgentId: 'codex',
    workHostId: null,
    workHostName: null,
    toolTitle: 'Delete build cache',
    toolKind: 'execute',
    locations: [{ path: `${ABS_PATH}\\dist`, line: 1 }],
    permission: {
      requestId: 'perm-req-secret-9',
      risk: 'destructive',
      options: [
        { id: 'opt-once', name: 'Allow once', kind: 'allow_once', preferred: true },
        { id: 'opt-always', name: 'Always allow', kind: 'allow_always' },
        { id: 'opt-deny', name: 'Deny', kind: 'reject_once', note: true },
      ],
    },
    permissionResult: undefined,
    after: null,
  })
  assert.ok(!JSON.stringify(botWork.projected).includes('perm-req-secret-9'))
  assert.deepEqual(
    botWork.projected.review.workOptions?.map((o) => o.id),
    ['opt-once', 'opt-deny'],
  )
  await assert.rejects(
    () =>
      service.handle(0, 111, {
        action: 'decide',
        anchor: botWork.anchor,
        decision: 'pick',
        digest: botWork.projected.review.digest,
        optionId: 'opt-always',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await service.handle(0, 112, {
    action: 'decide',
    anchor: botWork.anchor,
    decision: 'pick',
    digest: botWork.projected.review.digest,
    optionId: 'opt-deny',
    note: 'Keep dist folder',
  })
  assert.deepEqual(calls.at(-1), [
    'permissions.respond',
    {
      sessionId,
      requestId: 'perm-req-secret-9',
      optionId: 'opt-deny',
      note: 'Keep dist folder',
    },
  ])

  // Marketplace publish: visibility + notes + handle validation
  const marketPub = register({
    kind: 'market_publish',
    id: 'entry-mpub-1',
    action: 'publish',
    item: {
      name: 'Code Helper',
      slug: 'code-helper',
      kind: 'skill',
      harness: null,
      description: 'Helpful skill',
    },
    listingId: null,
    version: '1.0.0',
    previous: null,
    installs: 0,
    visibility: 'public',
    notes: 'Initial release',
    adds: ['skill'],
    runs: [],
    manifest: 'SKILL.md',
    folder: 'skills/code-helper',
    files: [{ path: 'SKILL.md', size: 200 }],
    bytes: 200,
    changes: null,
    publisher: { suggested: 'kettu-dev' },
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.equal(marketPub.projected.review.marketPublish?.canChooseVisibility, true)
  await service.handle(0, 113, {
    action: 'decide',
    anchor: marketPub.anchor,
    decision: 'confirm',
    digest: marketPub.projected.review.digest,
    visibility: 'link',
    notes: 'First beta',
    handle: 'kettu-dev',
  })
  assert.deepEqual(calls.at(-1), [
    'market.answerPublish',
    {
      sessionId,
      entryId: 'entry-mpub-1',
      decision: 'confirm',
      visibility: 'link',
      notes: 'First beta',
      handle: 'kettu-dev',
    },
  ])
  await assert.rejects(
    () =>
      service.handle(0, 114, {
        action: 'decide',
        anchor: marketPub.anchor,
        decision: 'confirm',
        digest: marketPub.projected.review.digest,
        handle: 'INVALID HANDLE!',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // File access: pickFile uses authoritative path; probe rejects when not granted, completes fallback when granted
  let probeGranted = false
  let pickCancelled = false
  const fileCalls = []
  const fileService = new ReviewService(
    {
      session: () => sessionId,
      reviewEntry: (_id, anchor) => entries.get(anchor),
      port: {
        async request(method, params) {
          fileCalls.push([method, params])
          if (method === 'fileAccess.pickFile') return { cancelled: pickCancelled }
          if (method === 'fileAccess.probe') return { granted: probeGranted }
          if (method === 'fileAccess.completeFallback') return { sent: true }
          return undefined
        },
      },
    },
    {
      enableComputerUse: async () => {
        fileCalls.push(['custom.enableComputerUse', {}])
      },
      submitProblemReport: async (input) => {
        fileCalls.push(['custom.submitProblemReport', input])
      },
    },
  )
  const fileAccess = register({
    kind: 'file_access',
    id: 'entry-fa-1',
    source: 'fallback',
    requestId: 0,
    paths: [`${ABS_PATH}\\Desktop\\report.pdf`],
    access: 'read',
    reason: 'Read report',
    hasDirectory: false,
    outcome: null,
    after: null,
  })
  assert.ok(!JSON.stringify(fileAccess.projected).includes('Alice'))
  assert.deepEqual(
    fileAccess.projected.review.actions.map((a) => a.id),
    ['use', 'confirm', 'decline'],
  )
  pickCancelled = true
  await assert.rejects(
    () =>
      fileService.handle(0, 115, {
        action: 'decide',
        anchor: fileAccess.anchor,
        decision: 'use',
        digest: fileAccess.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'permission_failed' },
  )
  pickCancelled = false
  await fileService.handle(0, 116, {
    action: 'decide',
    anchor: fileAccess.anchor,
    decision: 'use',
    digest: fileAccess.projected.review.digest,
  })
  assert.deepEqual(fileCalls.at(-1), [
    'fileAccess.pickFile',
    { sessionId, entryId: 'entry-fa-1', path: `${ABS_PATH}\\Desktop\\report.pdf` },
  ])
  probeGranted = false
  await assert.rejects(
    () =>
      fileService.handle(0, 117, {
        action: 'decide',
        anchor: fileAccess.anchor,
        decision: 'confirm',
        digest: fileAccess.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'permission_failed' },
  )
  probeGranted = true
  await fileService.handle(0, 118, {
    action: 'decide',
    anchor: fileAccess.anchor,
    decision: 'confirm',
    digest: fileAccess.projected.review.digest,
  })
  assert.deepEqual(fileCalls.slice(-2), [
    ['fileAccess.probe', { sessionId, entryId: 'entry-fa-1' }],
    ['fileAccess.completeFallback', { sessionId, entryId: 'entry-fa-1' }],
  ])

  // Computer setup & problem report hooks (enabled only when host hook is supplied)
  const compSetup = register({
    kind: 'computer_setup',
    id: 'entry-cs-1',
    requestId: 9,
    steps: ['enable'],
    done: [],
    outcome: null,
    after: null,
  })
  assert.deepEqual(
    compSetup.projected.review.actions.map((a) => a.id),
    ['decline'],
  )
  const compSetupWithHook = projectReviewEntry(entries.get(compSetup.anchor), {
    sessionId,
    generation: undefined,
    canEnableComputerUse: true,
  })
  assert.deepEqual(
    compSetupWithHook.review.actions.map((a) => a.id),
    ['confirm', 'decline'],
  )
  await fileService.handle(0, 119, {
    action: 'decide',
    anchor: compSetup.anchor,
    decision: 'confirm',
    digest: compSetupWithHook.review.digest,
  })
  assert.deepEqual(fileCalls.at(-1), ['custom.enableComputerUse', {}])

  const probReport = register({
    kind: 'problem_report',
    id: 'entry-pr-1',
    title: 'Host crash',
    details: 'Stack trace details',
    error: 'EPIPE',
    at: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  const probWithHook = projectReviewEntry(entries.get(probReport.anchor), {
    sessionId,
    generation: undefined,
    canSubmitProblemReport: true,
  })
  await fileService.handle(0, 120, {
    action: 'decide',
    anchor: probReport.anchor,
    decision: 'confirm',
    digest: probWithHook.review.digest,
  })
  assert.deepEqual(fileCalls.at(-1), [
    'custom.submitProblemReport',
    { sessionId, entryId: 'entry-pr-1' },
  ])
  await fileService.close()

  // Decision version history & artifact option open without leaking artifactId
  const decArtId = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
  const decHist = register({
    kind: 'decision',
    id: 'entry-dec-hist',
    format: 1,
    version: 2,
    title: 'Layout choice',
    context: 'Compare v2 layouts',
    compare: 'side-by-side',
    blocking: true,
    status: 'waiting',
    answer: null,
    options: [
      {
        id: 'opt-art',
        label: 'Canvas A',
        summary: 'Interactive canvas',
        then: 'Apply A',
        recommended: true,
        preview: {
          kind: 'artifact',
          artifactId: decArtId,
          artifactVersion: 2,
          width: 1200,
          height: 800,
        },
      },
      {
        id: 'opt-img',
        label: 'Mockup B',
        summary: 'Static mockup',
        then: 'Apply B',
        preview: { kind: 'image', width: 800, height: 600 },
      },
    ],
    history: [
      {
        version: 1,
        title: 'Layout v1',
        context: 'Initial',
        compare: 'side-by-side',
        status: 'answered',
        answer: { kind: 'revise', note: 'Wider sidebar', answeredAt: 1_900_000_000_000 },
        options: [
          {
            id: 'opt-old',
            label: 'Old A',
            summary: 'Narrow',
            then: 'Apply',
            preview: { kind: 'image' },
          },
          {
            id: 'opt-old-b',
            label: 'Old B',
            summary: 'Wide',
            then: 'Apply',
            preview: { kind: 'image' },
          },
        ],
        fallbackMarkdown: '',
        at: 1_900_000_000_000,
      },
    ],
    fallbackMarkdown: '',
    after: null,
    at: 1_900_000_000_000,
  })
  assert.ok(!JSON.stringify(decHist.projected).includes(decArtId))
  assert.equal(decHist.projected.review.decisionVersions?.length, 1)
  assert.equal(decHist.projected.review.options?.[0]?.canOpenArtifact, true)
  assert.equal(decHist.projected.review.options?.[0]?.previewDims, '1200×800')
  const openDecArt = await service.handle(0, 121, {
    action: 'decide',
    anchor: decHist.anchor,
    decision: 'open',
    optionId: 'opt-art',
    digest: decHist.projected.review.digest,
  })
  assert.deepEqual(openDecArt, {
    ok: true,
    anchor: decHist.anchor,
    decision: 'open',
    digest: decHist.projected.review.digest,
    openArtifactId: decArtId,
  })

  // 12. Round 3: bot_work_request nested questions & MCP elicitation (form + url),
  // file_access openSettings/reopen (macOS vs non-macOS), and decision blob/HTML media previews.
  const botWorkQ = register({
    kind: 'bot_work_request',
    id: 'entry-bwr-q',
    workSessionId: 'work-sess-q',
    workSessionTitle: 'Migration job',
    workAgentId: 'codex',
    workHostId: null,
    workHostName: null,
    toolTitle: 'Ask user',
    toolKind: 'other',
    locations: [],
    permission: {
      requestId: 'req-work-q-1',
      options: [{ id: 'deny-q', name: 'Cancel', kind: 'reject_once' }],
      questions: [
        {
          header: 'Database',
          question: 'Which engine?',
          multiSelect: false,
          options: [{ label: 'Postgres' }, { label: 'SQLite' }],
          allowsText: true,
          secret: false,
        },
      ],
    },
    permissionResult: undefined,
    after: null,
  })
  assert.equal(botWorkQ.projected.review.workQuestions?.length, 1)
  assert.deepEqual(
    botWorkQ.projected.review.actions.map((a) => a.id),
    ['submit', 'decline'],
  )
  await assert.rejects(
    () =>
      service.handle(0, 130, {
        action: 'decide',
        anchor: botWorkQ.anchor,
        decision: 'submit',
        digest: botWorkQ.projected.review.digest,
        answers: [{ question: 0, choices: [0, 1] }],
      }),
    { name: 'PreviewError', code: 'invalid_permission_answers' },
  )
  await service.handle(0, 131, {
    action: 'decide',
    anchor: botWorkQ.anchor,
    decision: 'submit',
    digest: botWorkQ.projected.review.digest,
    answers: [{ question: 0, choices: [0], text: 'v16' }],
  })
  assert.deepEqual(calls.at(-1), [
    'permissions.respond',
    {
      sessionId,
      requestId: 'req-work-q-1',
      answers: [{ question: 0, choices: [0], text: 'v16' }],
    },
  ])

  const botWorkForm = register({
    kind: 'bot_work_request',
    id: 'entry-bwr-form',
    workSessionId: 'work-sess-f',
    workSessionTitle: 'Linear sync',
    workAgentId: 'codex',
    workHostId: null,
    workHostName: null,
    toolTitle: 'MCP form',
    toolKind: 'other',
    locations: [],
    permission: {
      requestId: 'req-work-f-1',
      options: [{ id: 'deny-f', name: 'Decline', kind: 'reject_once' }],
      elicitation: {
        kind: 'form',
        server: 'Linear',
        message: 'Configure sync',
        fields: [
          {
            key: 'team',
            title: 'Team',
            required: true,
            type: 'choice',
            choices: [{ value: 'eng', label: 'Eng' }],
          },
          {
            key: 'limit',
            title: 'Limit',
            required: true,
            type: 'number',
            integer: true,
            minimum: 1,
            maximum: 100,
          },
          { key: 'dryRun', title: 'Dry run', required: false, type: 'boolean', default: true },
        ],
      },
    },
    permissionResult: undefined,
    after: null,
  })
  assert.equal(botWorkForm.projected.review.workElicitation?.kind, 'form')
  await assert.rejects(
    () =>
      service.handle(0, 132, {
        action: 'decide',
        anchor: botWorkForm.anchor,
        decision: 'submit',
        digest: botWorkForm.projected.review.digest,
        values: { team: 'eng', limit: 1.5 },
      }),
    { name: 'PreviewError', code: 'invalid_permission_form' },
  )
  await service.handle(0, 133, {
    action: 'decide',
    anchor: botWorkForm.anchor,
    decision: 'submit',
    digest: botWorkForm.projected.review.digest,
    values: { team: 'eng', limit: 25, dryRun: false },
  })
  assert.deepEqual(calls.at(-1), [
    'permissions.respond',
    {
      sessionId,
      requestId: 'req-work-f-1',
      values: { team: 'eng', limit: 25, dryRun: false },
    },
  ])

  // Bot work request URL elicitation: safe origin only, honest permission_browser_failed
  const openedUrls = []
  let failBrowser = false
  let settingsOpened = 0
  let reopenOk = true
  const r3Calls = []
  const png1x1 = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64',
  )
  const blobImgHash = '5'.repeat(64)
  const blobHtmlHash = '6'.repeat(64)
  const r3Service = new ReviewService(
    {
      session: () => sessionId,
      reviewEntry: (_id, anchor) => entries.get(anchor),
      port: {
        async request(method, params) {
          r3Calls.push([method, params])
          if (method === 'fileAccess.reopen') return { ok: reopenOk }
          if (method === 'sessions.blob' && params.hash === blobImgHash) {
            return { mimeType: 'image/png', bytes: png1x1 }
          }
          if (method === 'sessions.blob' && params.hash === blobHtmlHash) {
            return { mimeType: 'text/html', bytes: Buffer.from('<main>Hi</main>') }
          }
          return undefined
        },
      },
    },
    {
      platform: 'darwin',
      allowLocalHtmlWindow: true,
      openFileAccessSettings: async () => {
        settingsOpened++
      },
      openExternalUrl: async (url) => {
        if (failBrowser) throw new Error('spawn failed')
        openedUrls.push(url)
      },
    },
  )

  const botWorkUrl = register({
    kind: 'bot_work_request',
    id: 'entry-bwr-url',
    workSessionId: 'work-sess-u',
    workSessionTitle: 'OAuth job',
    workAgentId: 'codex',
    workHostId: null,
    workHostName: null,
    toolTitle: 'Authorize Linear',
    toolKind: 'other',
    locations: [],
    permission: {
      requestId: 'req-work-u-1',
      options: [
        { id: 'allow-u', name: 'Open', kind: 'allow_once' },
        { id: 'deny-u', name: 'Decline', kind: 'reject_once' },
      ],
      elicitation: {
        kind: 'url',
        server: 'Linear',
        message: 'Sign in to Linear',
        url: `https://auth.linear.app/oauth?state=${SECRET}`,
      },
    },
    permissionResult: undefined,
    after: null,
  })
  const urlJson = JSON.stringify(botWorkUrl.projected)
  assert.ok(!urlJson.includes(SECRET), 'raw OAuth query token must not leak')
  assert.equal(botWorkUrl.projected.review.workElicitation?.origin, 'https://auth.linear.app')
  await r3Service.handle(0, 134, {
    action: 'decide',
    anchor: botWorkUrl.anchor,
    decision: 'use',
    digest: botWorkUrl.projected.review.digest,
  })
  assert.deepEqual(r3Calls.at(-1), [
    'permissions.respond',
    { sessionId, requestId: 'req-work-u-1', optionId: 'allow-u' },
  ])
  assert.equal(openedUrls.at(-1), `https://auth.linear.app/oauth?state=${SECRET}`)

  failBrowser = true
  await assert.rejects(
    () =>
      r3Service.handle(0, 135, {
        action: 'decide',
        anchor: botWorkUrl.anchor,
        decision: 'use',
        digest: botWorkUrl.projected.review.digest,
      }),
    { name: 'PreviewError', code: 'permission_browser_failed' },
  )
  failBrowser = false

  // macOS file_access openSettings & reopen
  const macFileEntry = register({
    kind: 'file_access',
    id: 'entry-fa-mac',
    source: 'tool',
    requestId: 3,
    paths: ['/Users/alice/Desktop/notes.txt'],
    access: 'write',
    reason: 'Edit desktop file',
    hasDirectory: false,
    outcome: null,
    after: null,
  })
  const macProj = projectReviewEntry(entries.get(macFileEntry.anchor), {
    sessionId,
    generation: undefined,
    platform: 'darwin',
    canOpenFileAccessSettings: true,
  })
  assert.equal(macProj.review.fileAccess?.canOpenSettings, true)
  assert.equal(macProj.review.fileAccess?.canReopen, true)
  const settingsRes = await r3Service.handle(0, 136, {
    action: 'fileAccessOp',
    anchor: macFileEntry.anchor,
    digest: macProj.review.digest,
    op: 'openSettings',
  })
  assert.equal(settingsRes.fileAccessOp, 'openSettings')
  assert.equal(settingsOpened, 1)
  const reopenRes = await r3Service.handle(0, 137, {
    action: 'fileAccessOp',
    anchor: macFileEntry.anchor,
    digest: macProj.review.digest,
    op: 'reopen',
  })
  assert.equal(reopenRes.fileAccessOp, 'reopen')
  assert.deepEqual(r3Calls.at(-1), ['fileAccess.reopen', { sessionId, entryId: 'entry-fa-mac' }])
  reopenOk = false
  await assert.rejects(
    () =>
      r3Service.handle(0, 138, {
        action: 'fileAccessOp',
        anchor: macFileEntry.anchor,
        digest: macProj.review.digest,
        op: 'reopen',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  // Non-macOS explicitly rejects fileAccessOp with unsupported_op.
  const winFileService = new ReviewService(
    {
      session: () => sessionId,
      reviewEntry: (_id, a) => entries.get(a),
      port: { request: async () => undefined },
    },
    { platform: 'win32' },
  )
  const winProj = projectReviewEntry(entries.get(macFileEntry.anchor), {
    sessionId,
    generation: undefined,
    platform: 'win32',
  })
  assert.equal(winProj.review.fileAccess?.isMacOs, false)
  await assert.rejects(
    () =>
      winFileService.handle(0, 139, {
        action: 'fileAccessOp',
        anchor: macFileEntry.anchor,
        digest: winProj.review.digest,
        op: 'reopen',
      }),
    { name: 'PreviewError', code: 'unsupported_op' },
  )
  await winFileService.close()

  // Decision card media & HTML blob preview via ReviewService
  const decMedia = register({
    kind: 'decision',
    id: 'entry-dec-media',
    format: 1,
    version: 1,
    title: 'Mockups',
    context: 'Pick visual style',
    compare: 'side-by-side',
    blocking: true,
    status: 'waiting',
    answer: null,
    options: [
      {
        id: 'opt-m1',
        label: 'Raster A',
        summary: 'PNG mockup',
        then: 'Build A',
        preview: {
          kind: 'image',
          blob: blobImgHash,
          mimeType: 'image/png',
          width: 640,
          height: 480,
        },
      },
      {
        id: 'opt-m2',
        label: 'HTML B',
        summary: 'Interactive HTML',
        then: 'Build B',
        preview: { kind: 'html', htmlBlob: blobHtmlHash, pngBlob: blobImgHash },
      },
    ],
    fallbackMarkdown: '',
    after: null,
    at: 1_900_000_000_000,
  })
  const decMediaJson = JSON.stringify(decMedia.projected)
  assert.ok(!decMediaJson.includes(blobImgHash), 'blob hash must never leak to UI')
  assert.ok(!decMediaJson.includes(blobHtmlHash), 'htmlBlob hash must never leak to UI')
  assert.equal(decMedia.projected.review.options?.[0]?.canLoadMedia, true)
  assert.equal(decMedia.projected.review.options?.[1]?.canOpenHtml, true)
  const loadedMedia = await r3Service.handle(0, 140, {
    action: 'loadDecisionMedia',
    anchor: decMedia.anchor,
    digest: decMedia.projected.review.digest,
    optionId: 'opt-m1',
  })
  assert.equal(loadedMedia.media, true)
  assert.equal(loadedMedia.mimeType, 'image/png')
  assert.equal(loadedMedia.dataBase64, png1x1.toString('base64'))
  const loadedHtml = await r3Service.handle(0, 141, {
    action: 'openDecisionHtml',
    anchor: decMedia.anchor,
    digest: decMedia.projected.review.digest,
    optionId: 'opt-m2',
    theme: 'dark',
    locale: 'zh',
  })
  assert.equal(loadedHtml.decisionHtml, true)
  assert.ok(loadedHtml.document.includes('sandbox="allow-scripts"'))
  await r3Service.close()

  // 13. problem_report end-to-end with LiveDiagnostics + reportAccess (cloud sent,
  // unsigned-in/offline local save fallback, cancel/failure never fakes success, remote blocked).
  if (LiveDiagnostics) {
    const prProfile = await mkdtemp(path.join(tmpdir(), 'gpui-review-pr-'))
    const diagnostics = new LiveDiagnostics(
      prProfile,
      () => ({
        general: { language: 'en' },
        appearance: { theme: 'dark', zoom: 1 },
        terminal: { fontSize: 13 },
        git: { autoFixMaxFailures: 3 },
        proxy: { mode: 'system' },
        updates: { autoUpdateSafeExtensions: true },
      }),
      () => 1_900_000_000_000,
    )
    try {
      await diagnostics.start(false)
      const prEntry = {
        kind: 'problem_report',
        id: 'entry-pr-diag-1',
        title: 'Agent stuck on build',
        details: 'Process exited with code 137',
        error: 'OOM killed',
        at: 1_900_000_000_000,
        outcome: null,
        after: null,
      }
      const prReg = register(prEntry)
      const prNoScope = projectReviewEntry(prEntry)
      const prAllowScope = projectReviewEntry(prEntry, {
        sessionId,
        generation: undefined,
        canSubmitProblemReport: true,
      })
      const prDenyScope = projectReviewEntry(prEntry, {
        sessionId,
        generation: undefined,
        canSubmitProblemReport: false,
      })
      assert.equal(prNoScope.review.digest, prAllowScope.review.digest)
      assert.equal(prNoScope.review.digest, prDenyScope.review.digest)
      assert.deepEqual(
        prNoScope.review.actions.map((a) => a.id),
        ['confirm', 'skip'],
      )
      assert.deepEqual(
        prDenyScope.review.actions.map((a) => a.id),
        ['skip'],
      )
      assert.ok(prNoScope.review.rows.some((r) => r.label === 'Includes'))

      // (a) Signed-in cloud submit -> sessions.answerReport({ outcome: { kind: 'sent', reportId } })
      const prCalls = []
      const makePrContext = () => ({
        session: () => sessionId,
        reviewEntry: (_id, anchor) => entries.get(anchor),
        port: {
          request: async (method, params) => {
            prCalls.push([method, params])
            return {}
          },
        },
      })
      const cloudService = new ReviewService(makePrContext(), {
        diagnostics,
        reportAccess: async () => async () => ({ ok: true, id: 'KR-7F3K2Q' }),
      })
      const sentRes = await cloudService.handle(0, 150, {
        action: 'decide',
        anchor: prReg.anchor,
        decision: 'confirm',
        digest: prNoScope.review.digest,
      })
      assert.deepEqual(sentRes, {
        ok: true,
        anchor: prReg.anchor,
        decision: 'confirm',
        digest: prNoScope.review.digest,
        reportOutcome: 'sent',
        reportId: 'KR-7F3K2Q',
      })
      assert.deepEqual(prCalls.at(-1), [
        'sessions.answerReport',
        { sessionId, entryId: 'entry-pr-diag-1', outcome: { kind: 'sent', reportId: 'KR-7F3K2Q' } },
      ])
      await cloudService.close()

      // (b) Unsigned-in -> save_required (NO answerReport yet) -> completeProblemReportSave -> saved
      prCalls.length = 0
      const offlineService = new ReviewService(makePrContext(), {
        diagnostics,
        reportAccess: async () => null,
      })
      const saveReq = await offlineService.handle(0, 151, {
        action: 'decide',
        anchor: prReg.anchor,
        decision: 'confirm',
        digest: prNoScope.review.digest,
      })
      assert.equal(saveReq.ok, true)
      assert.equal(saveReq.reportOutcome, 'save_required')
      assert.equal(saveReq.fallbackReason, 'signed_out')
      assert.match(saveReq.saveToken, /^[0-9a-f]{64}$/)
      assert.equal(
        Buffer.from(saveReq.zipBase64, 'base64').subarray(0, 4).toString('hex'),
        '504b0304',
      )
      assert.equal(prCalls.length, 0, 'save_required must not call sessions.answerReport yet')
      const savedDone = await offlineService.handle(0, 152, {
        action: 'completeProblemReportSave',
        anchor: prReg.anchor,
        digest: prNoScope.review.digest,
        saveToken: saveReq.saveToken,
      })
      assert.equal(savedDone.reportOutcome, 'saved')
      assert.deepEqual(prCalls, [
        [
          'sessions.answerReport',
          { sessionId, entryId: 'entry-pr-diag-1', outcome: { kind: 'saved' } },
        ],
      ])
      // One-time token replay must fail closed.
      await assert.rejects(
        () =>
          offlineService.handle(0, 153, {
            action: 'completeProblemReportSave',
            anchor: prReg.anchor,
            digest: prNoScope.review.digest,
            saveToken: saveReq.saveToken,
          }),
        { name: 'PreviewError', code: 'conflict' },
      )
      await offlineService.close()

      // (c) Cloud network error -> fallback save_required -> cancelProblemReportSave leaves pending
      prCalls.length = 0
      const netFallbackService = new ReviewService(makePrContext(), {
        diagnostics,
        reportAccess: async () => async () => ({ ok: false, reason: 'network' }),
      })
      const netReq = await netFallbackService.handle(0, 154, {
        action: 'decide',
        anchor: prReg.anchor,
        decision: 'confirm',
        digest: prNoScope.review.digest,
      })
      assert.equal(netReq.reportOutcome, 'save_required')
      assert.equal(netReq.fallbackReason, 'network')
      assert.equal(prCalls.length, 0)
      const cancelled = await netFallbackService.handle(0, 155, {
        action: 'cancelProblemReportSave',
        anchor: prReg.anchor,
        digest: prNoScope.review.digest,
        saveToken: netReq.saveToken,
      })
      assert.deepEqual(cancelled, {
        ok: true,
        cancelled: true,
        anchor: prReg.anchor,
        digest: prNoScope.review.digest,
      })
      assert.equal(prCalls.length, 0, 'cancelled save must never call sessions.answerReport')
      await assert.rejects(
        () =>
          netFallbackService.handle(0, 156, {
            action: 'completeProblemReportSave',
            anchor: prReg.anchor,
            digest: prNoScope.review.digest,
            saveToken: netReq.saveToken,
          }),
        { name: 'PreviewError', code: 'conflict' },
      )
      await netFallbackService.close()

      // (d) Hard cloud error (rate_limited) rejects and never fakes success.
      prCalls.length = 0
      const failService = new ReviewService(makePrContext(), {
        diagnostics,
        reportAccess: async () => async () => ({ ok: false, reason: 'rate_limited' }),
      })
      await assert.rejects(
        () =>
          failService.handle(0, 157, {
            action: 'decide',
            anchor: prReg.anchor,
            decision: 'confirm',
            digest: prNoScope.review.digest,
          }),
        { name: 'PreviewError', code: 'request_failed' },
      )
      assert.equal(prCalls.length, 0)
      await failService.close()

      // (e) Remote workspace blocks confirm, allows skip -> skipped.
      prCalls.length = 0
      const remotePrService = new ReviewService(makePrContext(), {
        remoteWorkspace: true,
        diagnostics,
      })
      await assert.rejects(
        () =>
          remotePrService.handle(0, 158, {
            action: 'decide',
            anchor: prReg.anchor,
            decision: 'confirm',
            digest: prNoScope.review.digest,
          }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      await remotePrService.handle(0, 159, {
        action: 'decide',
        anchor: prReg.anchor,
        decision: 'skip',
        digest: prNoScope.review.digest,
      })
      assert.deepEqual(prCalls, [
        [
          'sessions.answerReport',
          { sessionId, entryId: 'entry-pr-diag-1', outcome: { kind: 'skipped' } },
        ],
      ])
      await remotePrService.close()
    } finally {
      await diagnostics.close()
      await rm(prProfile, { recursive: true, force: true, maxRetries: 3 })
    }
  }

  // 14. Full-session Bot entries parity: bot_delivery, bot_dispatch, bot_target_access
  // (folder promote + migration), bot_change (long ROLE.md + open_bot), bot_handoff,
  // bot_work_request (long plan + open_session), bot_receipt, and bot_notice.
  {
    const botCalls = []
    const botService = new ReviewService({
      session: () => sessionId,
      reviewEntry: (_id, anchor) => entries.get(anchor),
      port: {
        request: async (method, params) => {
          botCalls.push([method, params])
          if (method === 'bots.copyAsMySession') {
            return { sessionId: 'sess-copied-from-bot' }
          }
          return {}
        },
      },
    })

    // (a) bot_delivery waiting -> merge / push_pr / discard + open_session
    const dlWait = register({
      kind: 'bot_delivery',
      id: 'entry-bdl-wait',
      botId: 'bot-dl-1',
      requestId: 'req-dl-1',
      title: 'Fix flaky parser test',
      projectName: 'Kettu',
      projectPath: ABS_PATH,
      targetHostId: null,
      branch: 'bot/fix-parser',
      sessionId: 'sess-work-dl-1',
      delivery: {
        summary: 'Fixed parser edge case',
        checks: [{ name: 'vitest', ok: true, count: 42 }],
        checksMs: 2_500,
        rule: null,
        steps: [],
        base: 'refs/heads/main',
        added: 14,
        removed: 3,
        files: 2,
        reportedAt: 1_900_000_000_000,
      },
      after: null,
    })
    assert.ok(!JSON.stringify(dlWait.projected).includes('sess-work-dl-1'))
    assert.ok(!JSON.stringify(dlWait.projected).includes('bot-dl-1'))
    assert.equal(dlWait.projected.review.status, 'pending')
    assert.equal(dlWait.projected.review.botDelivery?.base, 'main')
    assert.equal(dlWait.projected.review.botDelivery?.waits, true)
    assert.equal(dlWait.projected.review.botDelivery?.noRule, true)
    assert.deepEqual(
      dlWait.projected.review.actions.map((a) => a.id),
      ['confirm', 'use', 'decline'],
    )
    await botService.handle(0, 160, {
      action: 'decide',
      anchor: dlWait.anchor,
      decision: 'confirm',
      digest: dlWait.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), [
      'bots.deliveryAction',
      { requestId: 'req-dl-1', action: 'merge' },
    ])
    await botService.handle(0, 161, {
      action: 'decide',
      anchor: dlWait.anchor,
      decision: 'use',
      digest: dlWait.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), [
      'bots.deliveryAction',
      { requestId: 'req-dl-1', action: 'push_pr' },
    ])
    await botService.handle(0, 162, {
      action: 'decide',
      anchor: dlWait.anchor,
      decision: 'decline',
      digest: dlWait.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), [
      'bots.deliveryAction',
      { requestId: 'req-dl-1', action: 'discard' },
    ])
    const dlOpen = await botService.handle(0, 163, {
      action: 'botLink',
      anchor: dlWait.anchor,
      digest: dlWait.projected.review.digest,
      target: 'open_session',
    })
    assert.deepEqual(dlOpen, {
      ok: true,
      botLink: true,
      anchor: dlWait.anchor,
      digest: dlWait.projected.review.digest,
      openSessionId: 'sess-work-dl-1',
      openBotId: 'bot-dl-1',
    })

    // (b) bot_delivery active pipeline -> hold / continue
    const dlHold = register({
      kind: 'bot_delivery',
      id: 'entry-bdl-hold',
      botId: 'bot-dl-1',
      requestId: 'req-dl-2',
      title: 'Auto PR pipeline',
      projectName: 'Kettu',
      projectPath: ABS_PATH,
      targetHostId: null,
      branch: 'bot/auto-pr',
      sessionId: 'sess-work-dl-2',
      delivery: {
        summary: 'Opening PR and waiting CI',
        checks: [],
        checksMs: null,
        rule: 'Open PR then merge after CI',
        steps: [
          { kind: 'push', state: 'done' },
          { kind: 'pr', state: 'done', pr: 91 },
          { kind: 'ci', state: 'running', passed: 2, total: 3 },
          { kind: 'merge', state: 'todo', into: 'main' },
        ],
        base: 'main',
        added: 5,
        removed: 1,
        files: 1,
        reportedAt: 1_900_000_000_000,
      },
      after: null,
    })
    assert.deepEqual(
      dlHold.projected.review.actions.map((a) => a.id),
      ['stop'],
    )
    await botService.handle(0, 164, {
      action: 'decide',
      anchor: dlHold.anchor,
      decision: 'stop',
      digest: dlHold.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), [
      'bots.deliveryAction',
      { requestId: 'req-dl-2', action: 'hold' },
    ])

    const dlHeld = register({
      ...entries.get(dlHold.anchor),
      id: 'entry-bdl-held',
      delivery: { ...entries.get(dlHold.anchor).delivery, held: true },
    })
    assert.deepEqual(
      dlHeld.projected.review.actions.map((a) => a.id),
      ['confirm'],
    )
    await botService.handle(0, 165, {
      action: 'decide',
      anchor: dlHeld.anchor,
      decision: 'confirm',
      digest: dlHeld.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), [
      'bots.deliveryAction',
      { requestId: 'req-dl-2', action: 'continue' },
    ])

    // (c) bot_dispatch -> retryPending / cancelRequest / open_session / copy_session
    const dispEntry = register({
      kind: 'bot_dispatch',
      id: 'entry-bdisp-1',
      requestId: 'req-disp-1',
      botId: 'bot-disp-1',
      title: 'Run release verification',
      targetHostId: null,
      targetHostName: 'Workstation',
      targetPlatform: 'win32',
      projectPath: ABS_PATH,
      projectName: 'Kettu',
      agentId: 'codex',
      model: 'gpt-5',
      branch: 'main',
      scope: { level: 'commands', web: false },
      sessionId: 'sess-work-disp-1',
      status: 'waiting_host',
      sourceKind: 'webhook',
      sourceLabel: 'GitHub CI',
      summary: null,
      error: null,
      after: null,
    })
    assert.ok(!JSON.stringify(dispEntry.projected).includes('sess-work-disp-1'))
    assert.deepEqual(
      dispEntry.projected.review.actions.map((a) => a.id),
      ['confirm', 'stop'],
    )
    await botService.handle(0, 166, {
      action: 'decide',
      anchor: dispEntry.anchor,
      decision: 'confirm',
      digest: dispEntry.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), ['bots.retryPending', { requestId: 'req-disp-1' }])
    await botService.handle(0, 167, {
      action: 'decide',
      anchor: dispEntry.anchor,
      decision: 'stop',
      digest: dispEntry.projected.review.digest,
    })
    assert.deepEqual(botCalls.at(-1), ['bots.cancelRequest', { requestId: 'req-disp-1' }])
    const dispCopy = await botService.handle(0, 168, {
      action: 'botLink',
      anchor: dispEntry.anchor,
      digest: dispEntry.projected.review.digest,
      target: 'copy_session',
    })
    assert.deepEqual(botCalls.at(-1), ['bots.copyAsMySession', { sessionId: 'sess-work-disp-1' }])
    assert.deepEqual(dispCopy, {
      ok: true,
      botLink: true,
      anchor: dispEntry.anchor,
      digest: dispEntry.projected.review.digest,
      copied: true,
      openSessionId: 'sess-copied-from-bot',
    })

    // (d) bot_target_access folder promote + folder-to-project migration
    const folderPromote = register({
      kind: 'bot_target_access',
      id: 'entry-bta-promote',
      botId: 'bot-1',
      botName: 'Builder',
      botHandle: 'builder',
      hostId: null,
      hostName: 'This computer',
      platform: 'win32',
      online: true,
      alreadyAuthorizedHost: false,
      requestedProjectPath: `${ABS_PATH}\\scratch`,
      requestedProjectName: 'scratch',
      requestedFolder: true,
      availableProjects: [],
      existingProjects: [],
      reason: 'Inspect build scripts',
      level: 'full',
      expiresAt: 1_900_000_000_000,
      outcome: null,
      after: null,
    })
    assert.equal(folderPromote.projected.review.botTarget?.canPromoteProject, true)
    assert.deepEqual(
      folderPromote.projected.review.actions.map((a) => a.id),
      ['use', 'all', 'confirm', 'decline'],
    )
    await botService.handle(0, 169, {
      action: 'decide',
      anchor: folderPromote.anchor,
      decision: 'confirm',
      digest: folderPromote.projected.review.digest,
      level: 'read',
    })
    assert.deepEqual(botCalls.at(-1), [
      'sessions.answerBotTargetAccess',
      {
        sessionId,
        entryId: 'entry-bta-promote',
        decision: 'allow_permanent',
        projectMode: 'selected_projects',
        projectPaths: [`${ABS_PATH}\\scratch`],
        level: 'read',
        registerProject: true,
      },
    ])

    const folderMigrate = register({
      kind: 'bot_target_access',
      id: 'entry-bta-migrate',
      botId: 'bot-1',
      botName: 'Builder',
      botHandle: 'builder',
      hostId: null,
      hostName: 'This computer',
      platform: 'win32',
      online: true,
      alreadyAuthorizedHost: true,
      requestedProjectPath: ABS_PATH,
      requestedProjectName: 'Kettu',
      existingFolderGrantLevel: 'read',
      availableProjects: [{ path: ABS_PATH, name: 'Kettu' }],
      existingProjects: [],
      reason: 'Edit project files',
      level: 'full',
      expiresAt: 1_900_000_000_000,
      outcome: null,
      after: null,
    })
    assert.equal(folderMigrate.projected.review.op, 'migrate_project')
    assert.equal(folderMigrate.projected.review.botTarget?.isFolderMigration, true)
    assert.equal(folderMigrate.projected.review.botTarget?.migrationRaisesLevel, true)
    assert.equal(folderMigrate.projected.review.botTarget?.existingFolderLevel, 'read')
    assert.equal(folderMigrate.projected.review.botTarget?.migrationTargetLevel, 'write')
    assert.deepEqual(
      folderMigrate.projected.review.actions.map((a) => a.id),
      ['all', 'use', 'decline'],
    )

    // (e) bot_change with long ROLE.md (> 2400 chars) must stay approvable + expose open_bot
    const longRoleBotChange = register({
      kind: 'bot_change',
      id: 'entry-bc-long-role',
      action: 'update',
      botId: 'bot-long-1',
      bot: {
        name: 'Reviewer',
        handle: 'reviewer',
        description: 'Reviews PRs',
        avatar: { kind: 'monogram', text: 'R', palette: 'fox' },
        agentId: 'codex',
        model: null,
        effort: null,
        grants: [],
        targets: [],
        scope: { level: 'read', web: false },
        limits: {
          maxConcurrent: 1,
          maxDaily: 10,
          timeLimitMinutes: 30,
          maxUnattendedRounds: 5,
        },
        roleMarkdown: '# Role\n' + 'Rule line.\n'.repeat(400),
      },
      before: null,
      sessions: null,
      expiresAt: 1_900_000_000_000,
      outcome: null,
      after: null,
    })
    assert.equal(longRoleBotChange.projected.review.unsupported, undefined)
    assert.deepEqual(
      longRoleBotChange.projected.review.actions.map((a) => a.id),
      ['confirm', 'decline'],
    )
    const openChangedBot = await botService.handle(0, 170, {
      action: 'botLink',
      anchor: longRoleBotChange.anchor,
      digest: longRoleBotChange.projected.review.digest,
      target: 'open_bot',
    })
    assert.equal(openChangedBot.openBotId, 'bot-long-1')

    // (f) bot_handoff with dispatches + bot_work_request with long plan + open_session
    const handoffEntry = register({
      kind: 'bot_handoff',
      id: 'entry-bho-1',
      botId: 'bot-ho-1',
      botName: 'Ops Bot',
      botHandle: 'ops',
      botSessionId: 'sess-bot-main',
      prompt: 'Check staging latency and report back',
      status: 'completed',
      summary: 'Latency stabilized at 42ms',
      dispatches: [
        {
          requestId: 'req-ho-1',
          title: 'Inspect staging metrics',
          status: 'delivered',
          sessionId: 'sess-ho-work-1',
          targetHostId: null,
          projectPath: ABS_PATH,
          projectName: 'Kettu',
        },
        {
          requestId: 'req-ho-2',
          title: 'Queued follow-up',
          status: 'queued',
          sessionId: null,
          targetHostId: null,
          projectPath: ABS_PATH,
          projectName: 'Kettu',
        },
      ],
      after: null,
    })
    assert.ok(!JSON.stringify(handoffEntry.projected).includes('sess-ho-work-1'))
    assert.equal(handoffEntry.projected.review.botLinks?.length, 3)
    assert.equal(handoffEntry.projected.review.botLinks?.[1]?.clickable, true)
    assert.equal(handoffEntry.projected.review.botLinks?.[2]?.clickable, false)
    const openHoDispatch = await botService.handle(0, 171, {
      action: 'botLink',
      anchor: handoffEntry.anchor,
      digest: handoffEntry.projected.review.digest,
      target: 'dispatch:0',
    })
    assert.equal(openHoDispatch.openSessionId, 'sess-ho-work-1')

    const longPlanWorkReq = register({
      kind: 'bot_work_request',
      id: 'entry-bwr-long-plan',
      workSessionId: 'sess-plan-work-1',
      workSessionTitle: 'Refactor auth layer',
      workAgentId: 'claude',
      workHostId: null,
      workHostName: 'This computer',
      toolTitle: 'Review plan',
      toolKind: 'other',
      locations: [],
      permission: {
        requestId: 'req-plan-1',
        options: [
          { id: 'opt-go', name: 'Approve plan', kind: 'allow_once', preferred: true },
          { id: 'opt-no', name: 'Reject', kind: 'reject_once' },
        ],
        plan: { markdown: '# Plan\n' + 'Step details.\n'.repeat(300) },
      },
      permissionResult: null,
      after: null,
    })
    assert.equal(longPlanWorkReq.projected.review.unsupported, undefined)
    assert.deepEqual(
      longPlanWorkReq.projected.review.actions.map((a) => a.id),
      ['pick'],
    )
    const openWorkSess = await botService.handle(0, 172, {
      action: 'botLink',
      anchor: longPlanWorkReq.anchor,
      digest: longPlanWorkReq.projected.review.digest,
      target: 'open_session',
    })
    assert.equal(openWorkSess.openSessionId, 'sess-plan-work-1')

    // (g) bot_receipt (empty -> null, non-empty -> job links) & bot_notice
    assert.equal(
      projectReviewEntry({
        kind: 'bot_receipt',
        id: 'entry-brec-empty',
        botId: 'bot-r1',
        jobs: [],
        after: null,
      }),
      null,
    )
    const receiptEntry = register({
      kind: 'bot_receipt',
      id: 'entry-brec-1',
      botId: 'bot-r1',
      jobs: [
        {
          requestId: 'req-r1',
          title: 'Audit dependencies',
          agentId: 'codex',
          targetHostId: null,
          targetHostName: 'This computer',
          projectPath: ABS_PATH,
          projectName: 'Kettu',
          branch: 'main',
          sessionId: 'sess-rec-1',
          status: 'running',
        },
        {
          requestId: 'req-r2',
          title: 'Queued doc pass',
          agentId: 'claude',
          targetHostId: null,
          targetHostName: 'This computer',
          projectPath: ABS_PATH,
          projectName: 'Kettu',
          branch: null,
          level: 'read',
          sessionId: null,
          status: 'queued',
          waitsFor: 'req-r1',
        },
      ],
      after: null,
    })
    assert.equal(receiptEntry.projected.review.kind, 'bot_receipt')
    assert.ok(!JSON.stringify(receiptEntry.projected).includes('sess-rec-1'))
    const openRecJob0 = await botService.handle(0, 173, {
      action: 'botLink',
      anchor: receiptEntry.anchor,
      digest: receiptEntry.projected.review.digest,
      target: 'job:0',
    })
    assert.equal(openRecJob0.openSessionId, 'sess-rec-1')
    assert.equal(openRecJob0.openBotId, 'bot-r1')
    const openRecJob1 = await botService.handle(0, 174, {
      action: 'botLink',
      anchor: receiptEntry.anchor,
      digest: receiptEntry.projected.review.digest,
      target: 'job:1',
    })
    assert.equal(openRecJob1.openSessionId, undefined)
    assert.equal(openRecJob1.openBotId, 'bot-r1')

    const noticeEntry = register({
      kind: 'bot_notice',
      id: 'entry-bnot-1',
      botId: 'bot-n1',
      requestId: 'req-n1',
      sourceKind: 'webhook',
      sourceLabel: 'GitHub PR Hook',
      senderLabel: 'octocat',
      asked: 'Please review PR #42',
      job: {
        requestId: 'req-n1',
        title: 'Review PR #42',
        agentId: 'codex',
        targetHostId: null,
        targetHostName: 'This computer',
        projectPath: ABS_PATH,
        projectName: 'Kettu',
        branch: 'pr-42',
        level: 'read',
        sessionId: 'sess-not-1',
        status: 'running',
      },
      after: null,
    })
    assert.equal(noticeEntry.projected.review.kind, 'bot_notice')
    assert.ok(!JSON.stringify(noticeEntry.projected).includes('sess-not-1'))
    const openNotJob = await botService.handle(0, 175, {
      action: 'botLink',
      anchor: noticeEntry.anchor,
      digest: noticeEntry.projected.review.digest,
      target: 'job:0',
    })
    assert.equal(openNotJob.openSessionId, 'sess-not-1')
    assert.equal(openNotJob.openBotId, 'bot-n1')

    // (h) bot_change action:'create' -> edit_create prefill; update/settled reject edit_create
    const createBotChange = register({
      kind: 'bot_change',
      id: 'entry-bc-create-prefill',
      action: 'create',
      botId: null,
      bot: {
        name: 'Release Guard',
        handle: 'release-guard',
        description: 'Checks release artifacts',
        avatar: { kind: 'preset', preset: 'owl', palette: 'indigo' },
        agentId: 'codex',
        model: 'gpt-5',
        effort: 'high',
        grants: [{ kind: 'project', hostId: null, path: ABS_PATH, name: 'Kettu', level: 'read' }],
        targets: [],
        scope: { level: 'read', web: false },
        limits: {
          maxConcurrent: 2,
          maxDaily: 20,
          timeLimitMinutes: 15,
          maxUnattendedRounds: 4,
        },
        roleMarkdown: '# Release Guard\nVerify changelog and builds.',
        showWorkInProjects: true,
      },
      before: null,
      sessions: null,
      proposer: {
        botId: 'bot-lead',
        botName: 'Lead Bot',
        createdBy: {
          kind: 'bot',
          at: 1_700_000_000_000,
          botId: 'bot-lead',
          botName: 'Lead Bot',
          sessionId,
          request: 'Create Release Guard',
        },
      },
      expiresAt: 1_900_000_000_000,
      outcome: null,
      after: null,
    })
    assert.ok(
      createBotChange.projected.review.botLinks?.some(
        (l) => l.key === 'edit_create' && l.kind === 'edit_bot_create' && l.clickable,
      ),
    )
    const prefillRes = await botService.handle(0, 176, {
      action: 'botLink',
      anchor: createBotChange.anchor,
      digest: createBotChange.projected.review.digest,
      target: 'edit_create',
    })
    assert.equal(prefillRes.ok, true)
    assert.equal(prefillRes.botLink, true)
    assert.equal(prefillRes.editBotCreate?.sessionId, sessionId)
    assert.equal(prefillRes.editBotCreate?.entryId, 'entry-bc-create-prefill')
    assert.equal(prefillRes.editBotCreate?.name, 'Release Guard')
    assert.equal(prefillRes.editBotCreate?.handle, 'release-guard')
    assert.equal(prefillRes.editBotCreate?.avatar?.preset, 'owl')
    assert.equal(prefillRes.editBotCreate?.agentId, 'codex')
    assert.equal(prefillRes.editBotCreate?.showWorkInProjects, true)
    assert.equal(prefillRes.editBotCreate?.grants?.length, 1)
    assert.equal(prefillRes.editBotCreate?.createdBy?.kind, 'bot')
    assert.equal(prefillRes.editBotCreate?.createdBy?.botId, 'bot-lead')
    await assert.rejects(
      () =>
        botService.handle(0, 177, {
          action: 'botLink',
          anchor: longRoleBotChange.anchor,
          digest: longRoleBotChange.projected.review.digest,
          target: 'edit_create',
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )

    // (i) user entry with from.handoff -> HandoffResultCard + open_bot + handoff_file reveal/fallback
    let revealOk = true
    const handoffCalls = []
    const handoffService = new ReviewService({
      session: () => sessionId,
      reviewEntry: (_id, anchor) => entries.get(anchor),
      port: {
        request: async (method, params) => {
          handoffCalls.push([method, params])
          if (method === 'bots.workspaceReveal') return { ok: revealOk }
          return {}
        },
      },
    })
    const handoffUserEntry = register({
      kind: 'user',
      id: 'entry-user-ho-res',
      content: [{ type: 'text', text: 'raw hidden report' }],
      from: {
        sessionId: 'sess-bot-main-ho',
        title: 'Ops Bot',
        ended: { agentName: 'Codex', stopReason: 'end_turn' },
        handoff: {
          id: 'ho-res-1',
          botId: 'bot-ops-res',
          name: 'Ops Bot',
          title: 'Analyze prod metrics',
          status: 'completed',
          result: 'Error rate dropped below 0.1%.',
          tookMs: 14_500,
          files: [
            { name: 'summary.md', path: '/out\\summary.md', bytes: 2048 },
            { name: 'graph.png', path: 'out/graph.png', bytes: 8192 },
            { name: 'escape.txt', path: '../escape.txt', bytes: 128 },
          ],
        },
      },
    })
    assert.equal(handoffUserEntry.projected.review.kind, 'bot_handoff_result')
    assert.equal(handoffUserEntry.projected.review.status, 'applied')
    assert.equal(handoffUserEntry.projected.review.botHandoffResult?.botName, 'Ops Bot')
    assert.equal(handoffUserEntry.projected.review.botHandoffResult?.files?.length, 3)
    assert.equal(handoffUserEntry.projected.review.botHandoffResult?.files?.[1]?.isImage, true)
    assert.ok(!JSON.stringify(handoffUserEntry.projected).includes('bot-ops-res'))
    assert.ok(!JSON.stringify(handoffUserEntry.projected).includes('out/summary.md'))
    const hrOpenBot = await handoffService.handle(0, 178, {
      action: 'botLink',
      anchor: handoffUserEntry.anchor,
      digest: handoffUserEntry.projected.review.digest,
      target: 'open_bot',
    })
    assert.equal(hrOpenBot.openBotId, 'bot-ops-res')
    const hrRevealOk = await handoffService.handle(0, 179, {
      action: 'botLink',
      anchor: handoffUserEntry.anchor,
      digest: handoffUserEntry.projected.review.digest,
      target: 'handoff_file:0',
    })
    assert.deepEqual(handoffCalls.at(-1), [
      'bots.workspaceReveal',
      { botId: 'bot-ops-res', path: 'out/summary.md' },
    ])
    assert.equal(hrRevealOk.revealedFile, 'summary.md')
    revealOk = false
    const hrRevealFallback = await handoffService.handle(0, 180, {
      action: 'botLink',
      anchor: handoffUserEntry.anchor,
      digest: handoffUserEntry.projected.review.digest,
      target: 'handoff_file:1',
    })
    assert.equal(hrRevealFallback.openBotId, 'bot-ops-res')
    assert.equal(hrRevealFallback.openBotSpacePath, 'out/graph.png')
    await assert.rejects(
      () =>
        handoffService.handle(0, 181, {
          action: 'botLink',
          anchor: handoffUserEntry.anchor,
          digest: handoffUserEntry.projected.review.digest,
          target: 'handoff_file:2',
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await handoffService.close()

    // task_delivery: exposes Open task, deliverables (PR, artifact, external link, non-clickable file),
    // and Save/Publish workflow actions when the agent wrote a workflow.
    const tdCalls = []
    const tdService = new ReviewService({
      session: () => sessionId,
      reviewEntry: (_id, anchor) => entries.get(anchor),
      port: {
        request: async (method, params) => {
          tdCalls.push([method, params])
          if (method === 'tasks.saveWorkflow') {
            return {
              id: 'wf-saved-1',
              name: 'Release helper',
              approval: 'approved',
              enabled: true,
              problems: [],
              workflow: { format: 2, name: 'Release helper', steps: [] },
            }
          }
          if (method === 'tasks.publishWorkflow') return { ok: true }
          throw new Error(`unexpected ${method}`)
        },
      },
    })
    const tdWritten = register({
      kind: 'task_delivery',
      id: 'td-1',
      taskId: 't-rel-42',
      title: 'Ship v2.1',
      status: 'done',
      steps: 3,
      durationMs: 92_000,
      deliverables: [
        { kind: 'pull_request', url: 'https://github.com/org/app/pull/42' },
        { kind: 'document', artifactId: 'art-doc-7', version: 2, title: 'Release notes' },
        { kind: 'link', title: 'Preview', url: 'javascript:alert(1)', detail: 'Blocked' },
        { kind: 'file', title: 'CHANGELOG.md', detail: 'Updated' },
      ],
      written: { agentId: 'claude-code' },
      after: null,
    })
    assert.equal(tdWritten.projected.review.kind, 'task_delivery')
    assert.deepEqual(
      tdWritten.projected.review.botLinks?.map((l) => [l.key, l.kind, l.clickable]),
      [
        ['open_task', 'task', true],
        ['deliverable:0', 'external_url', true],
        ['deliverable:1', 'artifact', true],
        ['deliverable:2', 'external_url', false],
        ['deliverable:3', 'file_deliverable', false],
        ['save_workflow', 'save_workflow', true],
        ['publish_workflow', 'publish_workflow', true],
      ],
    )
    const tdOpenTask = await tdService.handle(0, 201, {
      action: 'botLink',
      anchor: tdWritten.anchor,
      digest: tdWritten.projected.review.digest,
      target: 'open_task',
    })
    assert.equal(tdOpenTask.openTaskId, 't-rel-42')
    const tdOpenPr = await tdService.handle(0, 202, {
      action: 'botLink',
      anchor: tdWritten.anchor,
      digest: tdWritten.projected.review.digest,
      target: 'deliverable:0',
    })
    assert.equal(tdOpenPr.openUrl, 'https://github.com/org/app/pull/42')
    const tdOpenDoc = await tdService.handle(0, 203, {
      action: 'botLink',
      anchor: tdWritten.anchor,
      digest: tdWritten.projected.review.digest,
      target: 'deliverable:1',
    })
    assert.equal(tdOpenDoc.openArtifactId, 'art-doc-7')
    await assert.rejects(
      () =>
        tdService.handle(0, 204, {
          action: 'botLink',
          anchor: tdWritten.anchor,
          digest: tdWritten.projected.review.digest,
          target: 'deliverable:2',
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        tdService.handle(0, 205, {
          action: 'botLink',
          anchor: tdWritten.anchor,
          digest: tdWritten.projected.review.digest,
          target: 'deliverable:3',
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    const tdSave = await tdService.handle(0, 206, {
      action: 'botLink',
      anchor: tdWritten.anchor,
      digest: tdWritten.projected.review.digest,
      target: 'save_workflow',
    })
    assert.deepEqual(tdCalls.at(-1), ['tasks.saveWorkflow', { taskId: 't-rel-42' }])
    assert.deepEqual(tdSave.savedWorkflow, {
      id: 'wf-saved-1',
      name: 'Release helper',
      usable: true,
    })
    const tdPub = await tdService.handle(0, 207, {
      action: 'botLink',
      anchor: tdWritten.anchor,
      digest: tdWritten.projected.review.digest,
      target: 'publish_workflow',
    })
    assert.deepEqual(tdCalls.at(-1), ['tasks.publishWorkflow', { taskId: 't-rel-42' }])
    assert.equal(tdPub.publishAsked, true)

    const tdPlain = register({
      kind: 'task_delivery',
      id: 'td-2',
      taskId: 't-plain-9',
      title: 'Run checks',
      status: 'done',
      steps: 1,
      durationMs: 12_000,
      deliverables: [],
      written: null,
      after: null,
    })
    assert.deepEqual(
      tdPlain.projected.review.botLinks?.map((l) => l.key),
      ['open_task'],
    )
    await assert.rejects(
      () =>
        tdService.handle(0, 208, {
          action: 'botLink',
          anchor: tdPlain.anchor,
          digest: tdPlain.projected.review.digest,
          target: 'save_workflow',
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await tdService.close()

    await botService.close()
  }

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
  const [{ module: reviewMod }, { module: entriesMod }, { module: rpcMod }, { module: diagMod }] =
    await Promise.all([
      runnerImport(path.join(import.meta.dirname, 'live-review.ts'), opts),
      runnerImport(path.join(import.meta.dirname, 'review-entries.ts'), opts),
      runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
      runnerImport(path.join(import.meta.dirname, 'live-diagnostics.ts'), opts),
    ])
  await verifyLiveReview(
    reviewMod.ReviewService,
    entriesMod.projectReviewEntry,
    rpcMod.PortRequestError,
    diagMod.LiveDiagnostics,
  )
  console.log('Live review checks passed.')
}
