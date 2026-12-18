// Run alone with `node native/desktop/preview/live-workflows.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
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
description: Updated flow with new MCP tool and removed review gate.
steps:
  - id: plan
    name: Plan
    mode: auto
    output: document
    prompt: Write a concise plan automatically.
    next: implement
    options:
      tools:
        mcp:
          - github
        skills:
          - release-check
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement changes and run tests.
    next: done
`

function sha256(text) {
  return createHash('sha256').update(text, 'utf8').digest('hex')
}

function makeEntry(overrides = {}) {
  const text = overrides._text ?? VALID_YAML
  const entry = {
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
    hash: sha256(text),
    origin: null,
    file: HOST_FILE,
    addedAt: 1_790_000_000_000,
    approvedAt: 1_790_000_010_000,
    changedAt: null,
    pins: {},
    enabled: true,
    customSecretField: SECRET,
    ...overrides,
  }
  delete entry._text
  return entry
}

export async function verifyLiveWorkflows(
  WorkflowsService,
  PortRequestError,
  MAX_REVIEW_YAML_BYTES = 64 * 1024,
) {
  const registeredProject = path.resolve('registered-workflows-project')
  const missingProject = path.resolve('missing-workflows-project')
  const archivedProject = path.resolve('archived-workflows-project')
  const calls = []
  const emitted = []
  let failList = false
  let failAgents = false
  let blockAgents = true
  let blockProjects = true
  let failStart = null
  let malformedList = false
  let readOverride = null

  const store = new Map()
  const approvedSnapshots = new Map()

  const approvedEntry = makeEntry()
  const pendingEntry = makeEntry({
    id: 'pending-flow',
    name: 'Pending Flow',
    approval: 'pending',
    approvedAt: null,
  })
  const agentOriginEntry = makeEntry({
    id: 'agent-flow',
    source: 'agent',
    name: 'Agent Drafted Flow',
    approval: 'pending',
    approvedAt: null,
    origin: { kind: 'agent', sessionId: `sess-${SECRET}`, agentId: 'codex' },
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
  store.set(agentOriginEntry.id, structuredClone(agentOriginEntry))
  store.set(pluginEntry.id, structuredClone(pluginEntry))

  const texts = new Map([
    [approvedEntry.id, VALID_YAML],
    [pendingEntry.id, VALID_YAML],
    [agentOriginEntry.id, VALID_YAML],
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

  let nextCreateSeq = 1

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
            if (readOverride) {
              const out = readOverride(params.workflowId)
              if (out) return out
            }
            const entry = store.get(params.workflowId)
            if (!entry) {
              throw new PortRequestError({ code: 'not_found', message: `missing ${SECRET}` })
            }
            return {
              entry: structuredClone(entry),
              text: texts.get(params.workflowId) ?? null,
              approved: approvedSnapshots.get(params.workflowId)
                ? structuredClone(approvedSnapshots.get(params.workflowId))
                : null,
            }
          }
          case 'workflows.save': {
            assert.equal('approve' in params, false, 'workflows.save must never pass approve')
            const id =
              params.workflowId ??
              (nextCreateSeq++ === 1 ? 'ship-feature' : `ship-feature-${nextCreateSeq}`)
            const existing = store.get(id)
            if (existing?.approval === 'approved') {
              approvedSnapshots.set(id, {
                hash: existing.hash,
                text: texts.get(id) ?? null,
                workflow: structuredClone(existing.workflow),
                approvedAt: existing.approvedAt,
                changedAt: 1_800_000_000_000,
              })
            }
            const isChanged = existing?.approval === 'approved'
            const nextWorkflow = isChanged
              ? {
                  ...structuredClone(existing.workflow),
                  name: 'Ship Feature v2',
                  steps: [
                    {
                      ...structuredClone(existing.workflow.steps[0]),
                      mode: 'auto',
                      youReview: false,
                      prompt: 'Write a concise plan automatically.',
                      tools: { mcp: ['github'], skills: ['release-check'] },
                    },
                    structuredClone(existing.workflow.steps[2]),
                  ],
                }
              : structuredClone(approvedEntry.workflow)
            const next = makeEntry({
              id,
              source: 'user',
              origin: null,
              name: isChanged ? 'Ship Feature v2' : 'Ship Feature',
              workflow: nextWorkflow,
              approval: isChanged ? 'changed' : 'pending',
              hash: sha256(params.text),
              approvedAt: existing?.approvedAt ?? null,
              changedAt: isChanged ? 1_800_000_000_000 : null,
              _text: params.text,
            })
            store.set(id, next)
            texts.set(id, params.text)
            return {
              entry: structuredClone(next),
              text: params.text,
              problems: [],
            }
          }
          case 'workflows.approve': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            if (entry.hash !== params.hash) {
              throw new PortRequestError({ code: 'conflict', message: `changed ${SECRET}` })
            }
            entry.approval = 'approved'
            entry.approvedAt = 1_800_000_100_000
            entry.changedAt = null
            approvedSnapshots.delete(params.workflowId)
            return structuredClone(entry)
          }
          case 'workflows.remove': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            store.delete(params.workflowId)
            texts.delete(params.workflowId)
            approvedSnapshots.delete(params.workflowId)
            return undefined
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
            if (blockAgents) return new Promise(() => {})
            if (failAgents) throw new Error(`agents failed: ${SECRET}`)
            return structuredClone(rawAgents)
          case 'projects.list':
            if (blockProjects) return new Promise(() => {})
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

  // 1. list: returns immediately while agents.list/projects.list are blocked (cold-start decoupled),
  // projects safely without leaking secrets, marks user-authored removable only.
  const listed = await service.handle(0, 1, { action: 'list' })
  assert.equal(listed.action, 'list')
  assert.equal(listed.workflows.length, 4)
  assert.equal('agents' in listed, false, 'list must not wait on or bundle agents')
  assert.equal('projects' in listed, false, 'list must not wait on or bundle projects')
  assert.equal(
    calls.some(([m]) => m === 'agents.list' || m === 'projects.list'),
    false,
    'list must never call agents.list or projects.list',
  )
  assert.equal(listed.workflows.find((w) => w.id === 'feature-flow').removable, true)
  assert.equal(listed.workflows.find((w) => w.id === 'agent-flow').removable, false)
  assert.equal(listed.workflows.find((w) => w.id === 'plugin-flow').removable, false)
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

  // 2. read: returns full reviewable YAML, verified SHA-256 hash, and structured summary.
  const readRes = await service.handle(0, 4, { action: 'read', workflowId: 'feature-flow' })
  assert.equal(readRes.action, 'read')
  assert.equal(readRes.workflow.id, 'feature-flow')
  assert.equal(readRes.text, VALID_YAML)
  assert.equal(readRes.reviewable, true)
  assert.equal(readRes.reviewHash, sha256(VALID_YAML))
  assert.equal(readRes.reviewBlockedReason, null)
  assert.equal(readRes.reviewSummary.agentStepCount, 2)
  assert.equal(readRes.reviewSummary.humanGateCount, 2)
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

  // 5. approve: strict hash binding, confirmation, truncation/mismatch/expiry rejection, then valid approval -> start.
  // Cannot approve before reading (showing full YAML) to user.
  await assert.rejects(
    () =>
      service.handle(0, 13, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: sha256(VALID_YAML),
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // Rejects missing confirmation and invalid hash syntax.
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: sha256(VALID_YAML),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: 'not-a-sha256',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Oversized YAML (> MAX_REVIEW_YAML_BYTES) is marked truncated and blocks approval.
  const hugeYaml = `${VALID_YAML}\n# ${'x'.repeat(MAX_REVIEW_YAML_BYTES + 64)}\n`
  readOverride = (id) =>
    id === 'ship-feature'
      ? {
          entry: makeEntry({ id, approval: 'pending', hash: sha256(hugeYaml), _text: hugeYaml }),
          text: hugeYaml,
          approved: null,
        }
      : null
  const truncatedRead = await service.handle(0, 16, { action: 'read', workflowId: 'ship-feature' })
  assert.equal(truncatedRead.reviewable, false)
  assert.equal(truncatedRead.reviewHash, null)
  assert.equal(truncatedRead.text, null)
  assert.equal(truncatedRead.reviewBlockedReason, 'truncated')
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: sha256(hugeYaml),
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Mismatched hash between host entry.hash and YAML text blocks approval.
  readOverride = (id) =>
    id === 'ship-feature'
      ? {
          entry: makeEntry({ id, approval: 'pending', hash: 'b'.repeat(64) }),
          text: VALID_YAML,
          approved: null,
        }
      : null
  const badHashRead = await service.handle(0, 18, { action: 'read', workflowId: 'ship-feature' })
  assert.equal(badHashRead.reviewable, false)
  assert.equal(badHashRead.reviewHash, null)
  assert.equal(badHashRead.reviewBlockedReason, 'hash_mismatch')
  readOverride = null

  // Read full valid YAML, then simulate host file change before approve -> conflict without calling workflows.approve!
  const pendingRead = await service.handle(0, 19, { action: 'read', workflowId: 'ship-feature' })
  assert.equal(pendingRead.reviewable, true)
  const shownHash = pendingRead.reviewHash
  assert.equal(shownHash, sha256(VALID_YAML))

  // Simulate push event expiring the shown review receipt.
  service.receive({ type: 'workflows.changed' })
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: shownHash,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-read, then mutate file on host behind the scenes before approve -> conflict, no workflows.approve call.
  const freshRead = await service.handle(0, 21, { action: 'read', workflowId: 'ship-feature' })
  const callsBeforeStaleApprove = calls.length
  const storedShip = store.get('ship-feature')
  storedShip.hash = sha256(UPDATED_YAML)
  texts.set('ship-feature', UPDATED_YAML)
  await assert.rejects(
    () =>
      service.handle(0, 22, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: freshRead.reviewHash,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(
    calls.slice(callsBeforeStaleApprove).some(([m]) => m === 'workflows.approve'),
    false,
    'stale hash must be rejected before calling workflows.approve',
  )

  // Re-read updated YAML, approve with matching hash and explicit confirmation -> succeeds and becomes usable!
  const updatedRead = await service.handle(0, 23, { action: 'read', workflowId: 'ship-feature' })
  assert.equal(updatedRead.reviewable, true)
  const approveRes = await service.handle(0, 24, {
    action: 'approve',
    workflowId: 'ship-feature',
    hash: updatedRead.reviewHash,
    confirmed: true,
  })
  assert.equal(approveRes.action, 'approve')
  assert.equal(approveRes.workflow.approval, 'approved')
  assert.equal(approveRes.workflow.usable, true)
  assert.equal(approveRes.refreshed, true)

  // 5b. save/approve above completed with ZERO calls to blocked agents.list or projects.list!
  assert.equal(
    calls.some(([m]) => m === 'agents.list' || m === 'projects.list'),
    false,
    'list/read/save/approve must stay decoupled from agents.list and projects.list',
  )

  // 5c. options: lazy agent & project probe; surfaces failures without fake defaults, filters secrets on success.
  blockAgents = false
  blockProjects = false
  failAgents = true
  await assert.rejects(
    () => service.handle(0, 240, { action: 'options' }),
    (err) =>
      err.name === 'PreviewError' && err.code === 'request_failed' && !err.message.includes(SECRET),
  )
  failAgents = false

  const optsRes = await service.handle(0, 241, { action: 'options' })
  assert.equal(optsRes.action, 'options')
  assert.deepEqual(
    optsRes.agents.map((a) => a.id),
    ['codex', 'claude-code'],
  )
  assert.deepEqual(
    optsRes.projects.map((p) => p.path),
    [registeredProject, missingProject],
  )
  const optsJson = JSON.stringify(optsRes)
  assert.ok(!optsJson.includes(SECRET), 'options leaked secret')
  assert.ok(!optsJson.includes(EMAIL), 'options leaked account email')

  // 6. setEnabled, pin, and start checks.
  const disabled = await service.handle(0, 25, {
    action: 'setEnabled',
    workflowId: 'feature-flow',
    enabled: false,
  })
  assert.equal(disabled.workflow.enabled, false)
  assert.equal(disabled.workflow.usable, false)

  await assert.rejects(
    () =>
      service.handle(0, 26, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  const reenabled = await service.handle(0, 27, {
    action: 'setEnabled',
    workflowId: 'feature-flow',
    enabled: true,
  })
  assert.equal(reenabled.workflow.enabled, true)
  assert.equal(reenabled.workflow.usable, true)

  await assert.rejects(
    () =>
      service.handle(0, 28, {
        action: 'pin',
        workflowId: 'feature-flow',
        stepId: 'human-gate',
        pick: { agentId: 'codex', model: null, effort: null },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 29, {
        action: 'pin',
        workflowId: 'feature-flow',
        stepId: 'plan',
        pick: { agentId: 'codex', model: null, effort: null, permissionMode: 'full-access' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  const pinned = await service.handle(0, 30, {
    action: 'pin',
    workflowId: 'feature-flow',
    stepId: 'plan',
    pick: { agentId: 'codex', model: 'gpt-5.4', effort: 'high' },
  })
  assert.equal(pinned.workflow.steps[0].pin.agentId, 'codex')

  const unpinned = await service.handle(0, 31, {
    action: 'pin',
    workflowId: 'feature-flow',
    stepId: 'plan',
    pick: null,
  })
  assert.equal(unpinned.workflow.steps[0].pin, null)

  // Start requires confirmation, blocks limit/permission bypass, blocks unapproved.
  await assert.rejects(
    () =>
      service.handle(0, 32, {
        action: 'start',
        workflowId: 'ship-feature',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 33, {
        action: 'start',
        workflowId: 'ship-feature',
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
      service.handle(0, 34, {
        action: 'start',
        workflowId: 'pending-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Newly created -> reviewed -> approved workflow starts cleanly with confirmation!
  const started = await service.handle(0, 35, {
    action: 'start',
    workflowId: 'ship-feature',
    projectPath: registeredProject,
    agentId: 'codex',
    text: 'Implement live workflows approval closure',
    title: 'Workflows UI',
    confirmed: true,
  })
  assert.equal(started.action, 'start')
  assert.equal(started.taskId, 't-0123456789ab')
  assert.equal(started.workflowId, 'ship-feature')
  assert.ok(!JSON.stringify(started).includes(SECRET), 'start response leaked secret')

  // Host error mapping on start preserves safe code without leaking secrets.
  failStart = new PortRequestError({ code: 'restricted', message: `limit hit ${SECRET}` })
  await assert.rejects(
    () =>
      service.handle(0, 36, {
        action: 'start',
        workflowId: 'ship-feature',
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

  // 7. Editing an approved workflow moves it to `changed`, surfaces security diff in `read`, blocks start until re-approved.
  const edited = await service.handle(0, 37, {
    action: 'save',
    workflowId: 'feature-flow',
    text: UPDATED_YAML,
  })
  assert.equal(edited.saved, true)
  assert.equal(edited.workflow.approval, 'changed')
  assert.equal(edited.workflow.usable, false)

  const changedRead = await service.handle(0, 38, { action: 'read', workflowId: 'feature-flow' })
  assert.equal(changedRead.reviewable, true)
  assert.equal(changedRead.reviewSummary.changed, true)
  assert.equal(changedRead.reviewSummary.hasBaseline, true)
  assert.ok(changedRead.reviewSummary.riskFlags.includes('new_tools'))
  assert.ok(changedRead.reviewSummary.riskFlags.includes('review_gate_removed'))
  assert.deepEqual(changedRead.reviewSummary.toolsAddedMcp, ['github'])
  assert.deepEqual(changedRead.reviewSummary.toolsAddedSkills, ['release-check'])
  assert.deepEqual(changedRead.reviewSummary.stepsRemoved, ['human-gate'])

  await assert.rejects(
    () =>
      service.handle(0, 39, {
        action: 'start',
        workflowId: 'feature-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Try running changed workflow',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 8. duplicate & remove: also complete while agents.list/projects.list are blocked!
  blockAgents = true
  blockProjects = true
  const callsBeforeDup = calls.length
  const dupRes = await service.handle(0, 40, { action: 'duplicate', workflowId: 'plugin-flow' })
  assert.equal(dupRes.action, 'duplicate')
  assert.equal(dupRes.workflow.source, 'user')
  assert.equal(dupRes.workflow.removable, true)
  assert.equal(dupRes.workflow.approval, 'pending')
  assert.equal(dupRes.workflow.usable, false)
  assert.ok(dupRes.text.includes('（副本）'))

  // 9. remove: requires confirmation and strictly allows ONLY user-authored workflows.
  await assert.rejects(
    () => service.handle(0, 41, { action: 'remove', workflowId: dupRes.workflow.id }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () => service.handle(0, 42, { action: 'remove', workflowId: 'plugin-flow', confirmed: true }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () => service.handle(0, 43, { action: 'remove', workflowId: 'agent-flow', confirmed: true }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  const removed = await service.handle(0, 44, {
    action: 'remove',
    workflowId: dupRes.workflow.id,
    confirmed: true,
  })
  assert.equal(removed.action, 'remove')
  assert.equal(removed.workflowId, dupRes.workflow.id)
  assert.equal(removed.refreshed, true)
  await assert.rejects(
    () => service.handle(0, 45, { action: 'read', workflowId: dupRes.workflow.id }),
    { name: 'PreviewError', code: 'not_found' },
  )
  assert.equal(
    calls.slice(callsBeforeDup).some(([m]) => m === 'agents.list' || m === 'projects.list'),
    false,
    'duplicate and remove must not block on agents.list or projects.list',
  )
  blockAgents = false
  blockProjects = false

  // 10. receive & close.
  emitted.length = 0
  service.receive({ type: 'workflows.changed' })
  service.receive({ type: 'other.event' })
  assert.deepEqual(emitted, [{ id: 0, data: { event: 'changed' } }])

  await service.close()
  emitted.length = 0
  service.receive({ type: 'workflows.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 46, { action: 'list' }), {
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
      `export { WorkflowsService, MAX_REVIEW_YAML_BYTES } from ${JSON.stringify(path.join(import.meta.dirname, 'live-workflows.ts'))}\n` +
        `export { PortRequestError } from '@shared/port-rpc'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveWorkflows(
      module.WorkflowsService,
      module.PortRequestError,
      module.MAX_REVIEW_YAML_BYTES,
    )
    console.log('Live workflows checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
