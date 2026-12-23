// Run alone with `node native/desktop/preview/live-routines.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-routine-canary-4419'
const EMAIL = 'private-owner@example.com'
const BACKUP_DIR = '/Users/private/Library/Application Support/Kettu/backups'
const BACKUP_FILE = 'routines-2026-12-19.corrupt.json'
const EXTRA_ROOT = path.resolve('private-read-root')

function makeRun(overrides = {}) {
  return {
    id: 'run-01',
    routineId: 'r-0123456789ab',
    trigger: 'manual',
    scheduledFor: null,
    count: 1,
    status: 'succeeded',
    reason: null,
    sessionId: 'sess-01',
    startedAt: 1_800_000_000_000,
    endedAt: 1_800_000_045_000,
    workingMs: 45_000,
    stopReason: 'end_turn',
    error: null,
    output: '## Checked 3 PRs\nEverything looks green.',
    usage: { input: 100, output: 50 },
    changedFiles: ['src/app.ts'],
    seen: false,
    ...overrides,
  }
}

export async function verifyLiveRoutines(RoutinesService, PortRequestError) {
  const registeredProject = path.resolve('registered-routines-project')
  const archivedProject = path.resolve('archived-routines-project')
  const calls = []
  const emitted = []
  let failList = false
  let failAgents = false
  let failProjects = false
  let failRuns = false
  let malformedMode = null
  let failRunNow = null

  const store = new Map()
  const initialRoutine = {
    id: 'r-0123456789ab',
    name: 'Morning triage',
    prompt: 'Summarize open issues.',
    agentId: 'codex',
    projectPath: registeredProject,
    readRoots: [EXTRA_ROOT],
    botId: 'bot-alpha',
    inheritBotAgent: true,
    options: [{ id: 'model', value: 'gpt-5.4' }],
    trigger: {
      kind: 'schedule',
      schedule: { kind: 'weekly', days: [1, 2, 3, 4, 5], time: '09:00', timeZone: 'UTC' },
    },
    scope: { level: 'read', web: true },
    permissionMode: 'accept-edits',
    allowSubsessions: false,
    timeLimitMinutes: 60,
    keptRunSessions: 100,
    enabled: true,
    createdAt: 1_790_000_000_000,
    updatedAt: 1_790_000_000_000,
    checkedThrough: 1_790_000_000_000,
    state: 'on',
    nextRunAt: 1_900_000_000_000,
    pause: null,
    activeRun: null,
    lastRun: makeRun({
      error: { message: `Internal ${SECRET}`, detail: `stack ${SECRET}` },
      status: 'failed',
    }),
    unseen: { failed: 1, ended: 0 },
    runs: 3,
    sessions: 2,
    customHostField: { preserved: true, secret: SECRET },
  }
  store.set(initialRoutine.id, structuredClone(initialRoutine))

  const rawAgents = [
    {
      id: 'codex',
      name: 'Codex',
      harnessId: 'codex',
      harnessName: 'Codex',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'ready',
      account: { kind: 'account', label: 'Plus', email: EMAIL },
      apiKey: { set: true, providers: false },
    },
    {
      id: 'claude-code',
      name: 'Claude Code',
      harnessId: 'claude-code',
      harnessName: 'Claude Code',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'unchecked',
      apiKey: null,
    },
    {
      id: 'opencode',
      name: 'Disabled Agent',
      harnessId: 'opencode',
      harnessName: 'OpenCode',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: true,
      state: 'ready',
      apiKey: null,
    },
    {
      id: 'fake-agent',
      name: 'Fake',
      harnessId: 'fake-agent',
      harnessName: 'Fake',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'ready',
      apiKey: null,
    },
  ]

  const rawProjects = [
    {
      path: registeredProject,
      name: 'Kettu',
      missing: false,
      archivedAt: null,
      scripts: [SECRET],
      folders: [SECRET],
    },
    {
      path: archivedProject,
      name: 'Old',
      missing: false,
      archivedAt: 1_700_000_000_000,
    },
  ]

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, structuredClone(params)])
        switch (method) {
          case 'routines.list':
            if (failList) throw new Error(`db failed: ${SECRET}`)
            if (malformedMode === 'list-shape') return { routines: 'bad' }
            if (malformedMode === 'list-item') return { routines: [{ id: 'bad' }], problem: null }
            return {
              routines: [...store.values()].map((r) => structuredClone(r)),
              problem: { reason: 'corrupt', backup: `${BACKUP_DIR}/${BACKUP_FILE}` },
              timeZone: 'UTC',
            }
          case 'agents.list':
            if (failAgents) throw new Error(`agents failed: ${SECRET}`)
            if (malformedMode === 'agents-shape') return { not: 'array' }
            return structuredClone(rawAgents)
          case 'projects.list':
            if (failProjects) throw new Error(`projects failed: ${SECRET}`)
            if (malformedMode === 'projects-shape') return 'not-array'
            return structuredClone(rawProjects)
          case 'routines.runs':
            if (failRuns) throw new Error(`runs failed: ${SECRET}`)
            if (malformedMode === 'runs-shape') return { runs: 'bad', older: null }
            if (malformedMode === 'runs-owner') {
              return {
                runs: [makeRun({ id: 'run-foreign', routineId: 'r-fedcba987654' })],
                older: null,
              }
            }
            return {
              runs: [
                {
                  ...makeRun({
                    id: 'run-02',
                    routineId: params.routineId,
                    status: 'failed',
                    error: { message: `boom ${SECRET}`, detail: SECRET },
                    output: '# Report\nFirst line summary',
                  }),
                  session: {
                    id: 'sess-01',
                    title: 'Morning run session',
                    projectPath: registeredProject,
                    secretToken: SECRET,
                  },
                },
              ],
              older: 1_799_000_000_000,
            }
          case 'routines.create': {
            const created = {
              ...structuredClone(params),
              id: 'r-fedcba987654',
              name: params.name.trim() || params.prompt.slice(0, 60),
              enabled: true,
              createdAt: 1_800_000_100_000,
              updatedAt: 1_800_000_100_000,
              checkedThrough: 1_800_000_100_000,
              state: 'on',
              nextRunAt: 1_900_000_100_000,
              pause: null,
              activeRun: null,
              lastRun: null,
              unseen: { failed: 0, ended: 0 },
              runs: 0,
              sessions: 0,
            }
            store.set(created.id, created)
            return structuredClone(created)
          }
          case 'routines.update': {
            const existing = store.get(params.routineId)
            if (!existing) throw new PortRequestError({ code: 'not_found', message: 'missing' })
            const next = {
              ...existing,
              ...params.changes,
              state: params.changes.enabled === false ? 'off' : existing.state,
              updatedAt: existing.updatedAt + 1000,
            }
            store.set(params.routineId, next)
            return structuredClone(next)
          }
          case 'routines.delete': {
            if (!store.has(params.routineId))
              throw new PortRequestError({ code: 'not_found', message: 'missing' })
            store.delete(params.routineId)
            return
          }
          case 'routines.runNow': {
            if (failRunNow) throw failRunNow
            const existing = store.get(params.routineId)
            if (!existing) throw new PortRequestError({ code: 'not_found', message: 'missing' })
            const run = makeRun({
              id: 'run-live-1',
              routineId: params.routineId,
              status: 'running',
              endedAt: null,
              output: null,
            })
            existing.activeRun = run
            return structuredClone(run)
          }
          case 'routines.cancelRun': {
            for (const r of store.values()) {
              if (r.activeRun?.id === params.runId) r.activeRun = null
            }
            return
          }
          case 'routines.markSeen': {
            const existing = store.get(params.routineId)
            if (existing) existing.unseen = { failed: 0, ended: 0 }
            return
          }
          case 'routines.answerChange': {
            return
          }
          case 'sessions.snapshot': {
            return {
              session: {
                id: params.sessionId,
                title: 'Archived routine run',
                status: 'ready',
                archivedAt: 1_899_999_999_000,
              },
              entries: [
                {
                  kind: 'user',
                  id: 'ru-1',
                  kettu: true,
                  content: [{ type: 'text', text: 'Run nightly checks' }],
                  at: 1_899_999_000_000,
                },
                {
                  kind: 'agent',
                  id: 'ra-1',
                  markdown: 'All 12 checks passed.',
                  attachments: [],
                  streaming: false,
                  at: 1_899_999_005_000,
                },
              ],
              seq: 2,
              older: null,
              plan: null,
            }
          }
          default:
            throw new Error(`Unexpected host method: ${method}`)
        }
      },
    },
    project(p) {
      if (p === registeredProject) return registeredProject
      const err = new Error('project_unavailable')
      err.name = 'PreviewError'
      err.code = 'project_unavailable'
      throw err
    },
    session() {
      throw new Error('RoutinesService must not require a bound session')
    },
    emit(id, data) {
      const text = JSON.stringify(data)
      assert.ok(!text.includes(SECRET), 'Emitted event leaked secret')
      assert.ok(!text.includes(EMAIL), 'Emitted event leaked email')
      assert.ok(!text.includes(EXTRA_ROOT), 'Emitted event leaked readRoots path')
      emitted.push({ id, data })
    },
  }

  const service = new RoutinesService(ctx)

  const validDraft = {
    name: 'Nightly audit',
    prompt: 'Check dependencies and summarize findings.',
    agentId: 'codex',
    projectPath: registeredProject,
    schedule: { kind: 'weekly', days: [1, 3, 5], time: '09:00' },
    scope: { level: 'read', web: false },
    allowSubsessions: false,
    timeLimitMinutes: 60,
    keptRunSessions: 100,
  }

  // 1. Strict whitelist validation & unlisted target rejection BEFORE listing.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'routines.list' }, 'unsupported_op'],
    [{ action: 'list', extra: 1 }, 'unexpected_field'],
    [{ action: 'runs', routineId: 'bad-id' }, 'invalid_request'],
    [{ action: 'runs', routineId: initialRoutine.id, before: -1 }, 'invalid_request'],
    [{ action: 'runs', routineId: initialRoutine.id }, 'not_found'],
    [{ action: 'toggle', routineId: initialRoutine.id, enabled: false }, 'not_found'],
    [{ action: 'update', routineId: initialRoutine.id, changes: { name: 'X' } }, 'not_found'],
    [{ action: 'runNow', routineId: initialRoutine.id, confirmed: true }, 'not_found'],
    [{ action: 'delete', routineId: initialRoutine.id, confirmed: true }, 'not_found'],
    [{ action: 'cancelRun', routineId: initialRoutine.id, runId: 'run-01' }, 'not_found'],
    [{ action: 'markSeen', routineId: initialRoutine.id }, 'not_found'],
    [{ action: 'runNow', routineId: initialRoutine.id }, 'not_found'],
    [{ action: 'runNow', routineId: initialRoutine.id, confirmed: false }, 'invalid_request'],
    [{ action: 'delete', routineId: initialRoutine.id }, 'invalid_request'],
    [{ action: 'delete', routineId: initialRoutine.id, confirmed: false }, 'invalid_request'],
    [{ action: 'update', routineId: initialRoutine.id, changes: {} }, 'invalid_request'],
    [
      { action: 'update', routineId: initialRoutine.id, changes: { botId: 'bot-alpha' } },
      'not_found',
    ],
    [{ action: 'update', routineId: initialRoutine.id, changes: { botId: 42 } }, 'invalid_request'],
    [
      { action: 'update', routineId: initialRoutine.id, changes: { unknownField: true } },
      'unexpected_field',
    ],
    [
      { action: 'update', routineId: initialRoutine.id, changes: { readRoots: ['relative/dir'] } },
      'invalid_request',
    ],
    [{ action: 'create', draft: { ...validDraft, prompt: '   ' } }, 'invalid_request'],
    [{ action: 'create', draft: { ...validDraft, agentId: 'fake-agent' } }, 'agent_unavailable'],
    [
      { action: 'create', draft: { ...validDraft, projectPath: '/unregistered/folder' } },
      'project_unavailable',
    ],
    [{ action: 'create', draft: { ...validDraft, timeLimitMinutes: 45 } }, 'invalid_request'],
    [{ action: 'create', draft: { ...validDraft, keptRunSessions: 20 } }, 'invalid_request'],
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
    assert.equal(calls.length, before, `Invalid/unlisted call hit host: ${JSON.stringify(bad)}`)
  }

  // Schedule semantic validation rejects before host.
  for (const badSchedule of [
    { kind: 'once', at: '2020-01-01T09:00', timeZone: 'UTC' },
    { kind: 'cron', expression: '* * * * *', timeZone: 'UTC' },
    { kind: 'cron', expression: 'invalid cron', timeZone: 'UTC' },
  ]) {
    const before = calls.length
    await assert.rejects(
      () =>
        service.handle(0, 2, { action: 'create', draft: { ...validDraft, schedule: badSchedule } }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    assert.equal(calls.length, before)
  }

  // 2. Query failures and malformed shapes NEVER degrade silently to [].
  for (const setup of [
    () => (failList = true),
    () => (failAgents = true),
    () => (failProjects = true),
    () => (malformedMode = 'list-shape'),
    () => (malformedMode = 'list-item'),
    () => (malformedMode = 'agents-shape'),
    () => (malformedMode = 'projects-shape'),
  ]) {
    failList = failAgents = failProjects = false
    malformedMode = null
    setup()
    await assert.rejects(
      () => service.handle(0, 3, { action: 'list' }),
      (err) => {
        assert.equal(err.name, 'PreviewError')
        assert.equal(err.code, 'request_failed')
        assert.ok(!err.message.includes(SECRET))
        return true
      },
    )
  }
  failList = failAgents = failProjects = false
  malformedMode = null

  // Disabled agent rejected via agents.list without calling routines.create.
  calls.length = 0
  await assert.rejects(
    () => service.handle(0, 4, { action: 'create', draft: { ...validDraft, agentId: 'opencode' } }),
    { name: 'PreviewError', code: 'agent_unavailable' },
  )
  assert.equal(
    calls.some(([m]) => m === 'routines.create'),
    false,
  )

  // 3. Valid list round-trip strips secrets & filters excluded records.
  calls.length = 0
  const listRes = await service.handle(2, 5, { action: 'list' })
  const listJson = JSON.stringify(listRes)
  assert.ok(!listJson.includes(SECRET))
  assert.ok(!listJson.includes(EMAIL))
  assert.ok(!listJson.includes(BACKUP_DIR))
  assert.ok(!listJson.includes(EXTRA_ROOT))
  assert.ok(!listJson.includes('fake-agent'))
  assert.ok(!listJson.includes('opencode'))
  assert.ok(!listJson.includes(archivedProject))
  assert.equal(listRes.action, 'list')
  assert.equal(listRes.timeZone, 'UTC')
  assert.deepEqual(listRes.problem, { reason: 'corrupt', backupName: BACKUP_FILE })
  assert.equal(listRes.agents.length, 2)
  assert.equal(listRes.projects.length, 1)
  assert.equal(listRes.routines.length, 1)
  assert.equal(listRes.routines[0].readRootsCount, 1)
  assert.equal(listRes.routines[0].optionsCount, 1)

  // 4. Runs failures & malformed/foreign-owner responses reject instead of returning [].
  for (const setup of [
    () => (failRuns = true),
    () => (malformedMode = 'runs-shape'),
    () => (malformedMode = 'runs-owner'),
  ]) {
    failRuns = false
    malformedMode = null
    setup()
    await assert.rejects(
      () => service.handle(2, 6, { action: 'runs', routineId: initialRoutine.id }),
      {
        name: 'PreviewError',
        code: 'request_failed',
      },
    )
  }
  failRuns = false
  malformedMode = null

  const runsRes = await service.handle(2, 7, {
    action: 'runs',
    routineId: initialRoutine.id,
    before: 1_800_000_000_000,
  })
  assert.ok(!JSON.stringify(runsRes).includes(SECRET))
  assert.equal(runsRes.runs.length, 1)
  assert.equal(runsRes.runs[0].hasError, true)
  assert.equal(runsRes.runs[0].summary, 'Report')
  assert.equal(runsRes.older, 1_799_000_000_000)

  // 5. Partial update preserves unknown & advanced host fields and refreshes list.
  calls.length = 0
  const updateRes = await service.handle(2, 8, {
    action: 'update',
    routineId: initialRoutine.id,
    changes: { name: 'Updated triage', prompt: 'Summarize urgent PRs only.' },
  })
  const updateCall = calls.find(([m]) => m === 'routines.update')
  assert.deepEqual(Object.keys(updateCall[1].changes).sort(), ['name', 'prompt'])
  assert.equal(updateRes.refreshed, true)
  const storedAfterUpdate = store.get(initialRoutine.id)
  assert.deepEqual(storedAfterUpdate.readRoots, [EXTRA_ROOT])
  assert.equal(storedAfterUpdate.botId, 'bot-alpha')
  assert.equal(storedAfterUpdate.inheritBotAgent, true)
  assert.equal(storedAfterUpdate.permissionMode, 'accept-edits')
  assert.deepEqual(storedAfterUpdate.options, [{ id: 'model', value: 'gpt-5.4' }])
  assert.deepEqual(storedAfterUpdate.customHostField, { preserved: true, secret: SECRET })

  for (const changes of [
    { botId: 'bot-beta', inheritBotAgent: true },
    { botId: null, inheritBotAgent: false },
    { botId: 'bot-alpha', inheritBotAgent: true },
  ]) {
    calls.length = 0
    await service.handle(2, 88, { action: 'update', routineId: initialRoutine.id, changes })
    assert.deepEqual(calls.find(([m]) => m === 'routines.update')[1].changes, changes)
    assert.equal(store.get(initialRoutine.id).botId, changes.botId)
    assert.equal(store.get(initialRoutine.id).inheritBotAgent, changes.inheritBotAgent)
  }

  // 6. Create with post-write refresh failure surfaces refreshed: false + refreshError explicitly.
  failList = true
  const createRes = await service.handle(2, 9, {
    action: 'create',
    draft: { ...validDraft, projectPath: null },
  })
  failList = false
  assert.equal(createRes.action, 'create')
  assert.equal(createRes.routine.id, 'r-fedcba987654')
  assert.equal(createRes.refreshed, false)
  assert.equal(createRes.refreshError, 'request_failed')

  // 7. Toggle, direct runNow (no extra confirmation required), and strict cancelRun ownership checks.
  const toggleRes = await service.handle(2, 10, {
    action: 'toggle',
    routineId: initialRoutine.id,
    enabled: false,
  })
  assert.equal(toggleRes.routine.enabled, false)
  assert.equal(toggleRes.refreshed, true)

  const runRes = await service.handle(2, 11, {
    action: 'runNow',
    routineId: initialRoutine.id,
  })
  assert.equal(runRes.run.id, 'run-live-1')
  assert.equal(runRes.refreshed, true)

  // reportPolicy, permissionMode, readRoots & inheritBotAgent update + answerChange work cleanly.
  const policyRes = await service.handle(2, 111, {
    action: 'update',
    routineId: initialRoutine.id,
    changes: {
      reportPolicy: 'on_error',
      permissionMode: 'auto',
      readRoots: [EXTRA_ROOT],
      inheritBotAgent: false,
    },
  })
  assert.equal(policyRes.routine.reportPolicy, 'on_error')
  assert.equal(policyRes.routine.permissionMode, 'auto')
  assert.deepEqual(policyRes.routine.readRoots, [EXTRA_ROOT])
  assert.equal(policyRes.routine.inheritBotAgent, false)

  const ansChangeRes = await service.handle(2, 112, {
    action: 'answerChange',
    sessionId: 'sess-01',
    entryId: 'entry-01',
    decision: 'confirm',
  })
  assert.equal(ansChangeRes.action, 'answerChange')
  assert.equal(ansChangeRes.decision, 'confirm')

  // cancelRun MUST reject mismatched routineId/runId or arbitrary runId without calling host.
  const beforeCancelBad = calls.length
  await assert.rejects(
    () =>
      service.handle(2, 12, {
        action: 'cancelRun',
        routineId: createRes.routine.id,
        runId: 'run-live-1',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      service.handle(2, 13, {
        action: 'cancelRun',
        routineId: initialRoutine.id,
        runId: 'arbitrary-run-id',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  assert.equal(calls.length, beforeCancelBad)

  const cancelRes = await service.handle(2, 14, {
    action: 'cancelRun',
    routineId: initialRoutine.id,
    runId: 'run-live-1',
  })
  assert.equal(cancelRes.action, 'cancelRun')
  assert.equal(cancelRes.refreshed, true)

  // Busy error on runNow maps cleanly without leaking secrets.
  failRunNow = new PortRequestError({ code: 'busy', message: `already running ${SECRET}` })
  await assert.rejects(
    () =>
      service.handle(2, 15, { action: 'runNow', routineId: initialRoutine.id, confirmed: true }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'session_busy')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failRunNow = null

  // 8. markSeen, markAllSeen, botId detach update & delete (confirmed: true), plus post-delete rejection.
  const seenRes = await service.handle(2, 16, {
    action: 'markSeen',
    routineId: initialRoutine.id,
  })
  assert.equal(seenRes.routines.find((r) => r.id === initialRoutine.id).unseen.failed, 0)

  store.get(initialRoutine.id).unseen = { failed: 1, ended: 2 }
  const seenAllRes = await service.handle(2, 161, {
    action: 'markAllSeen',
    routineIds: [initialRoutine.id, createRes.routine.id],
  })
  assert.equal(seenAllRes.action, 'markAllSeen')
  assert.equal(seenAllRes.routines.find((r) => r.id === initialRoutine.id).unseen.failed, 0)
  assert.equal(seenAllRes.routines.find((r) => r.id === initialRoutine.id).unseen.ended, 0)
  await assert.rejects(() => service.handle(2, 162, { action: 'markAllSeen', routineIds: [] }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })

  const detachBotRes = await service.handle(2, 163, {
    action: 'update',
    routineId: initialRoutine.id,
    changes: { botId: null, inheritBotAgent: false },
  })
  assert.equal(detachBotRes.routine.botId, null)
  assert.equal(detachBotRes.routine.inheritBotAgent, false)

  // 8a. Read-only archived run session history enforces routine ownership and never unarchives.
  const runsBeforeHist = await service.handle(2, 165, {
    action: 'runs',
    routineId: initialRoutine.id,
  })
  const firstRunSid = runsBeforeHist.runs[0].sessionId
  assert.ok(firstRunSid)
  await assert.rejects(
    () =>
      service.handle(2, 166, {
        action: 'readRunSession',
        routineId: initialRoutine.id,
        sessionId: 'sess-unowned-999',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  const histRes = await service.handle(2, 167, {
    action: 'readRunSession',
    routineId: initialRoutine.id,
    sessionId: firstRunSid,
  })
  assert.equal(histRes.action, 'readRunSession')
  assert.equal(histRes.archived, true)
  assert.equal(histRes.entries.length, 2)
  assert.equal(histRes.entries[1].role, 'assistant')

  const delRes = await service.handle(2, 17, {
    action: 'delete',
    routineId: createRes.routine.id,
    confirmed: true,
  })
  assert.equal(delRes.routines.length, 1)
  await assert.rejects(
    () =>
      service.handle(2, 18, {
        action: 'delete',
        routineId: createRes.routine.id,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 8b. Real empty routines list succeeds as [] (distinct from query failures).
  store.clear()
  const emptyRes = await service.handle(2, 18, { action: 'list' })
  assert.deepEqual(emptyRes.routines, [])
  assert.equal(emptyRes.agents.length, 2)
  assert.equal(emptyRes.projects.length, 1)
  store.set(initialRoutine.id, structuredClone(initialRoutine))

  // 9. Push events sanitize payloads and stop after close().
  emitted.length = 0
  service.receive({ type: 'routine.changed', routine: store.get(initialRoutine.id) })
  service.receive({
    type: 'routine.run',
    run: makeRun({ error: { message: SECRET, detail: SECRET } }),
  })
  service.receive({ type: 'routine.removed', routineId: initialRoutine.id })
  service.receive({ type: 'routine.removed', routineId: 'invalid-id' })
  assert.deepEqual(
    emitted.map((e) => e.data.event),
    ['changed', 'run', 'removed'],
  )

  await service.close()
  emitted.length = 0
  service.receive({ type: 'routine.removed', routineId: initialRoutine.id })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 19, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { mkdtemp, rm, writeFile } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const { runnerImport } = await import('vite')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-routines-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { RoutinesService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-routines.ts'))}\n` +
        `export { PortRequestError } from '@shared/port-rpc'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveRoutines(module.RoutinesService, module.PortRequestError)
    console.log('Live routines checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
