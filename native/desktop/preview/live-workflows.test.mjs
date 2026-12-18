// Run alone with `node native/desktop/preview/live-workflows.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-workflow-canary-8842'
const EMAIL = 'private-workflow-owner@example.com'
const HOST_FILE = `/Users/private/Library/Application Support/Kettu/workflows/feature-flow-${SECRET}.yaml`

const VALID_YAML = `format: 2
name: Ship Feature
short_name: Ship
description: Plan, implement and verify a feature safely.
steps:
  - id: plan
    name: Plan
    mode: review
    output: document
    prompt: Write a short plan.
    next: implement
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement and test.
    next: done
`

const UPDATED_YAML = `format: 2
name: Ship Feature v2
short_name: Ship
description: Updated flow with manual checkpoint.
steps:
  - id: plan
    name: Plan
    mode: review
    output: document
    prompt: Write a concise plan.
    next: implement
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement changes and run tests.
    next: done
`

function makeEntry(overrides = {}) {
  return {
    id: 'feature-flow',
    source: 'user',
    name: 'Ship Feature',
    workflow: {
      format: 2,
      name: 'Ship Feature',
      shortName: 'Ship',
      description: 'Plan, implement and verify a feature safely.',
      when: 'When shipping a multi-step feature',
      locales: {},
      sendBackLimit: 3,
      maxRounds: 20,
      maxDurationMinutes: 60,
      steps: [
        {
          id: 'plan',
          name: 'Plan',
          mode: 'review',
          output: 'document',
          prompt: 'Write a short plan.',
          by: 'agent',
          handIn: 'document',
          outcomes: [{ name: 'Done', to: ['implement'], end: null, limit: null }],
          youReview: true,
          hint: 'Prefer strong reasoning',
          reviewOf: [],
          tools: { mcp: [], skills: [] },
        },
        {
          id: 'human-gate',
          name: 'Approve spec',
          mode: 'input',
          output: 'note',
          prompt: 'Confirm scope.',
          by: 'you',
          handIn: 'note',
          outcomes: [{ name: 'Approved', to: ['implement'], end: null, limit: null }],
          youReview: false,
          hint: null,
          reviewOf: [],
          tools: { mcp: [], skills: [] },
        },
        {
          id: 'implement',
          name: 'Implement',
          mode: 'auto',
          output: 'note',
          prompt: 'Implement and test.',
          by: 'agent',
          handIn: 'note',
          outcomes: [{ name: 'Done', to: [], end: 'done', limit: null }],
          youReview: false,
          hint: null,
          reviewOf: [],
          tools: { mcp: [], skills: [] },
        },
      ],
    },
    problems: [],
    approval: 'approved',
    hash: 'a'.repeat(64),
    origin: { kind: 'agent', sessionId: `sess-${SECRET}`, agentId: 'codex' },
    file: HOST_FILE,
    addedAt: 1_790_000_000_000,
    approvedAt: 1_790_000_010_000,
    changedAt: null,
    pins: {},
    enabled: true,
    customSecretField: SECRET,
    ...overrides,
  }
}

export async function verifyLiveWorkflows(WorkflowsService, PortRequestError) {
  const registeredProject = path.resolve('registered-workflows-project')
  const missingProject = path.resolve('missing-workflows-project')
  const archivedProject = path.resolve('archived-workflows-project')
  const calls = []
  const emitted = []
  let failList = false
  let failStart = null
  let malformedList = false

  const store = new Map()
  const approvedEntry = makeEntry()
  const pendingEntry = makeEntry({
    id: 'pending-flow',
    name: 'Pending Flow',
    approval: 'pending',
    approvedAt: null,
  })
  const pluginEntry = makeEntry({
    id: 'plugin-flow',
    source: 'plugin',
    name: 'Plugin Flow',
    origin: {
      kind: 'plugin',
      pluginId: 'acme-plugin',
      name: 'plugin-flow',
      plugin: 'Acme Plugin',
    },
  })
  store.set(approvedEntry.id, structuredClone(approvedEntry))
  store.set(pendingEntry.id, structuredClone(pendingEntry))
  store.set(pluginEntry.id, structuredClone(pluginEntry))

  const texts = new Map([
    [approvedEntry.id, VALID_YAML],
    [pendingEntry.id, VALID_YAML],
    [pluginEntry.id, VALID_YAML],
  ])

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
      isDefault: false,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'auth_required',
      apiKey: null,
    },
    {
      id: 'opencode',
      name: 'Disabled Agent',
      harnessId: 'opencode',
      harnessName: 'OpenCode',
      isDefault: false,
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
      isDefault: false,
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
      path: missingProject,
      name: 'Missing',
      missing: true,
      archivedAt: null,
    },
    {
      path: archivedProject,
      name: 'Archived',
      missing: false,
      archivedAt: 1_700_000_000_000,
    },
  ]

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, structuredClone(params)])
        switch (method) {
          case 'workflows.list':
            if (failList) throw new Error(`list failed: ${SECRET}`)
            if (malformedList) return { bad: true }
            return [...store.values()].map((e) => structuredClone(e))
          case 'workflows.read': {
            const entry = store.get(params.workflowId)
            if (!entry)
              throw new PortRequestError({ code: 'not_found', message: `missing ${SECRET}` })
            return {
              entry: structuredClone(entry),
              text: texts.get(params.workflowId) ?? null,
              approved: null,
            }
          }
          case 'workflows.save': {
            assert.equal('approve' in params, false, 'workflows.save must never pass approve')
            const id = params.workflowId ?? 'ship-feature'
            const existing = store.get(id)
            const next = makeEntry({
              id,
              name: id === approvedEntry.id ? 'Ship Feature v2' : 'Ship Feature',
              approval: existing?.approval === 'approved' ? 'changed' : 'pending',
              approvedAt: existing?.approvedAt ?? null,
              changedAt: existing?.approval === 'approved' ? 1_800_000_000_000 : null,
            })
            store.set(id, next)
            texts.set(id, params.text)
            return {
              entry: structuredClone(next),
              text: params.text,
              problems: [],
            }
          }
          case 'workflows.setEnabled': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            entry.enabled = params.enabled
            return structuredClone(entry)
          }
          case 'workflows.pin': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            if (params.pick === null) delete entry.pins[params.stepId]
            else entry.pins[params.stepId] = structuredClone(params.pick)
            return structuredClone(entry)
          }
          case 'tasks.start': {
            if (failStart) throw failStart
            assert.equal('ignorePlanLimits' in params, false, 'must never skip plan limits')
            assert.equal('permissionMode' in params, false, 'must never escalate permissions')
            assert.deepEqual(params.options, {})
            return {
              id: 't-0123456789ab',
              projectPath: params.projectPath,
              title: params.title ?? 'Ship Feature task',
              workflowId: params.workflowId,
              workflowName: 'Ship Feature',
              status: 'running',
              worktreePath: `/private/${SECRET}`,
              notes: [{ text: SECRET }],
              rounds: [],
            }
          }
          case 'agents.list':
            return structuredClone(rawAgents)
          case 'projects.list':
            return structuredClone(rawProjects)
          default:
            throw new Error(`unexpected host method: ${method}`)
        }
      },
    },
    locale: () => 'zh-CN',
    cloud: () => false,
    project: (raw) => {
      if (raw !== registeredProject && raw !== missingProject) {
        const err = new Error('bad project')
        err.name = 'PreviewError'
        err.code = 'invalid_path'
        throw err
      }
      return raw
    },
    emit: (id, data) => emitted.push({ id, data }),
  }

  const service = new WorkflowsService(ctx)

  // 1. list: projects safely without leaking secrets, filters disabled/fake agents & archived projects.
  const listed = await service.handle(0, 1, { action: 'list' })
  assert.equal(listed.action, 'list')
  assert.equal(listed.workflows.length, 3)
  assert.deepEqual(
    listed.agents.map((a) => a.id),
    ['codex', 'claude-code'],
  )
  assert.deepEqual(
    listed.projects.map((p) => p.path),
    [registeredProject, missingProject],
  )
  assert.ok(listed.defaultYaml.includes('format: 2'))
  const listedJson = JSON.stringify(listed)
  assert.ok(!listedJson.includes(SECRET), 'list leaked secret')
  assert.ok(!listedJson.includes(EMAIL), 'list leaked account email')
  assert.ok(!listedJson.includes(HOST_FILE), 'list leaked host file path')

  // Failure modes never return empty lists pretending success and never leak secrets.
  failList = true
  await assert.rejects(
    () => service.handle(0, 2, { action: 'list' }),
    (err) =>
      err.name === 'PreviewError' && err.code === 'request_failed' && !err.message.includes(SECRET),
  )
  failList = false

  malformedList = true
  await assert.rejects(() => service.handle(0, 3, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedList = false

  // 2. read: works for listed workflow, rejects unknown id.
  const readRes = await service.handle(0, 4, { action: 'read', workflowId: 'feature-flow' })
  assert.equal(readRes.action, 'read')
  assert.equal(readRes.workflow.id, 'feature-flow')
  assert.equal(readRes.text, VALID_YAML)
  assert.ok(!JSON.stringify(readRes).includes(SECRET))

  await assert.rejects(() => service.handle(0, 5, { action: 'read', workflowId: 'unknown-flow' }), {
    name: 'PreviewError',
    code: 'not_found',
  })

  // 3. validate: checks YAML syntax & structure locally without touching host.
  const callsBeforeValidate = calls.length
  const okVal = await service.handle(0, 6, { action: 'validate', text: VALID_YAML })
  assert.equal(okVal.valid, true)
  assert.equal(okVal.syntaxError, null)
  assert.equal(okVal.problems.length, 0)
  assert.equal(okVal.stepCount, 2)

  const badSyntax = await service.handle(0, 7, {
    action: 'validate',
    text: 'format: 2\nsteps: [unterminated',
  })
  assert.equal(badSyntax.valid, false)
  assert.ok(badSyntax.syntaxError)

  const badStruct = await service.handle(0, 8, {
    action: 'validate',
    text: 'format: 2\nname: Broken\nsteps: []\n',
  })
  assert.equal(badStruct.valid, false)
  assert.ok(badStruct.problems.length > 0)
  assert.equal(calls.length, callsBeforeValidate, 'validate must not call host')

  // 4. save: forbids approve flag, keeps draft on invalid YAML, blocks plugin edit, never self-approves.
  await assert.rejects(
    () => service.handle(0, 9, { action: 'save', text: VALID_YAML, approve: true }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  const callsBeforeBadSave = calls.length
  const badSave = await service.handle(0, 10, {
    action: 'save',
    workflowId: 'feature-flow',
    text: 'format: 2\nname: Empty\nsteps: []\n',
  })
  assert.equal(badSave.saved, false)
  assert.ok(badSave.problems.length > 0)
  assert.equal(calls.length, callsBeforeBadSave, 'invalid YAML save must not overwrite host file')

  await assert.rejects(
    () => service.handle(0, 11, { action: 'save', workflowId: 'plugin-flow', text: VALID_YAML }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  const created = await service.handle(0, 12, { action: 'save', text: VALID_YAML })
  assert.equal(created.saved, true)
  assert.equal(created.workflow.id, 'ship-feature')
  assert.equal(created.workflow.approval, 'pending')
  assert.equal(created.workflow.usable, false)
  assert.equal(created.refreshed, true)

  // 5. setEnabled & pin: enforces ownership, step type, agent availability, and no permission escalation.
  const disabled = await service.handle(0, 13, {
    action: 'setEnabled',
    workflowId: 'feature-flow',
    enabled: false,
  })
  assert.equal(disabled.workflow.enabled, false)
  assert.equal(disabled.workflow.usable, false)

  // Disabled workflow cannot be started.
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Re-enable workflow.
  const reenabled = await service.handle(0, 15, {
    action: 'setEnabled',
    workflowId: 'feature-flow',
    enabled: true,
  })
  assert.equal(reenabled.workflow.enabled, true)
  assert.equal(reenabled.workflow.usable, true)

  // Reject pinning a `by: 'you'` step or passing permissionMode in pick.
  await assert.rejects(
    () =>
      service.handle(0, 16, {
        action: 'pin',
        workflowId: 'feature-flow',
        stepId: 'human-gate',
        pick: { agentId: 'codex', model: null, effort: null },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'pin',
        workflowId: 'feature-flow',
        stepId: 'plan',
        pick: { agentId: 'codex', model: null, effort: null, permissionMode: 'full-access' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 18, {
        action: 'pin',
        workflowId: 'feature-flow',
        stepId: 'plan',
        pick: { agentId: 'claude-code', model: null, effort: null },
      }),
    { name: 'PreviewError', code: 'auth_required' },
  )

  const pinned = await service.handle(0, 19, {
    action: 'pin',
    workflowId: 'feature-flow',
    stepId: 'plan',
    pick: { agentId: 'codex', model: 'gpt-5.4', effort: 'high' },
  })
  assert.equal(pinned.workflow.steps[0].pin.agentId, 'codex')
  assert.equal(pinned.workflow.steps[0].pin.model, 'gpt-5.4')

  const unpinned = await service.handle(0, 20, {
    action: 'pin',
    workflowId: 'feature-flow',
    stepId: 'plan',
    pick: null,
  })
  assert.equal(unpinned.workflow.steps[0].pin, null)

  // 6. start: explicit confirmation, no limit/permission bypass, blocks unapproved/missing/auth_required.
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 22, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
        ignorePlanLimits: true,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 23, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
        permissionMode: 'full-access',
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 24, {
        action: 'start',
        workflowId: 'pending-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 25, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: missingProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'project_unavailable' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 26, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'claude-code',
        text: 'Build feature X',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'auth_required' },
  )

  const started = await service.handle(0, 27, {
    action: 'start',
    workflowId: 'feature-flow',
    projectPath: registeredProject,
    agentId: 'codex',
    text: 'Implement live workflows workbench',
    title: 'Workflows UI',
    confirmed: true,
  })
  assert.equal(started.action, 'start')
  assert.equal(started.taskId, 't-0123456789ab')
  assert.equal(started.workflowId, 'feature-flow')
  assert.equal(started.title, 'Workflows UI')
  assert.ok(!JSON.stringify(started).includes(SECRET), 'start response leaked secret')

  // Host error mapping on start preserves safe code without leaking secrets.
  failStart = new PortRequestError({ code: 'restricted', message: `limit hit ${SECRET}` })
  await assert.rejects(
    () =>
      service.handle(0, 28, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Another run',
        confirmed: true,
      }),
    (err) =>
      err.name === 'PreviewError' &&
      err.code === 'operation_restricted' &&
      !err.message.includes(SECRET),
  )
  failStart = null

  // Updating an approved workflow moves it to `changed` (unapproved) and blocks start.
  const edited = await service.handle(0, 29, {
    action: 'save',
    workflowId: 'feature-flow',
    text: UPDATED_YAML,
  })
  assert.equal(edited.saved, true)
  assert.equal(edited.workflow.approval, 'changed')
  assert.equal(edited.workflow.usable, false)

  await assert.rejects(
    () =>
      service.handle(0, 30, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Try running changed workflow',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 7. receive & close.
  emitted.length = 0
  service.receive({ type: 'workflows.changed' })
  service.receive({ type: 'other.event' })
  assert.deepEqual(emitted, [{ id: 0, data: { event: 'changed' } }])

  await service.close()
  emitted.length = 0
  service.receive({ type: 'workflows.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 31, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { mkdtemp, rm, writeFile } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const { runnerImport } = await import('vite')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-workflows-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { WorkflowsService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-workflows.ts'))}\n` +
        `export { PortRequestError } from '@shared/port-rpc'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveWorkflows(module.WorkflowsService, module.PortRequestError)
    console.log('Live workflows checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
