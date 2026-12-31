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
  store.set(approvedEntry.id, structuredClone(approvedEntry))
  store.set(pendingEntry.id, structuredClone(pendingEntry))
  store.set(agentOriginEntry.id, structuredClone(agentOriginEntry))

  const texts = new Map([
    [approvedEntry.id, VALID_YAML],
    [pendingEntry.id, VALID_YAML],
    [agentOriginEntry.id, VALID_YAML],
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
            const isChanged = existing?.approval === 'approved' && params.approve !== true
            const nextWorkflow =
              existing?.approval === 'approved'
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
            const approval =
              params.approve === true ? 'approved' : isChanged ? 'changed' : 'pending'
            const next = makeEntry({
              id,
              source: 'user',
              origin: null,
              name: existing?.approval === 'approved' ? 'Ship Feature v2' : 'Ship Feature',
              workflow: nextWorkflow,
              approval,
              hash: sha256(params.text),
              approvedAt:
                params.approve === true ? 1_800_000_050_000 : (existing?.approvedAt ?? null),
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
          case 'workflows.add': {
            const addedId = params.kind === 'url' ? 'url-flow' : 'file-flow'
            const addedText = params.kind === 'file' ? params.text : VALID_YAML
            const added = makeEntry({
              id: addedId,
              source: params.kind === 'url' ? 'github' : 'user',
              origin: params.kind === 'url' ? { kind: 'github', url: params.url } : null,
              name: params.kind === 'url' ? 'URL Flow' : 'File Flow',
              approval: 'pending',
              approvedAt: null,
              hash: sha256(addedText),
              _text: addedText,
            })
            store.set(addedId, added)
            texts.set(addedId, addedText)
            return structuredClone(added)
          }
          case 'workflows.plan': {
            return {
              yaml: VALID_YAML,
              workflow: structuredClone(approvedEntry.workflow),
              summary: 'Generated two-step plan and implement workflow.',
              problems: [],
            }
          }
          case 'workflows.cancelPlan': {
            return { cancelled: true }
          }
          case 'workflows.update': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            return { entry: structuredClone(entry), changed: false }
          }
          case 'workflows.approve': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            const pendingMatch = entry.pending && entry.pending.hash === params.hash
            if (entry.hash !== params.hash && !pendingMatch) {
              throw new PortRequestError({ code: 'conflict', message: `changed ${SECRET}` })
            }
            let replacedCopy
            if (pendingMatch) {
              replacedCopy = 'copy-prev-01'
              entry.hash = params.hash
              delete entry.pending
            }
            entry.approval = 'approved'
            entry.approvedAt = 1_800_000_100_000
            entry.changedAt = null
            approvedSnapshots.delete(params.workflowId)
            return {
              ...structuredClone(entry),
              ...(replacedCopy ? { replacedCopy } : {}),
            }
          }
          case 'workflows.keepMine': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            delete entry.pending
            entry.kept = { version: '2.0.0' }
            return structuredClone(entry)
          }
          case 'workflows.undoApprove': {
            const entry = store.get(params.workflowId)
            if (!entry) throw new PortRequestError({ code: 'not_found', message: 'not found' })
            assert.equal(params.copyId, 'copy-prev-01')
            entry.edited = true
            return structuredClone(entry)
          }
          case 'workflows.suggestions': {
            return [
              {
                id: 'wfs-abcdefgh2345',
                sessionId: params.sessionId,
                purpose: 'start',
                source: { kind: 'library', workflowId: 'feature-flow' },
                workflow: structuredClone(approvedEntry.workflow),
                hash: sha256(VALID_YAML),
                approves: false,
                task: 'Ship dark mode toggle',
                title: 'Dark mode',
                agentId: 'codex',
                tools: [
                  {
                    kind: 'mcp',
                    ref: 'github',
                    title: 'GitHub',
                    description: 'PR tools',
                    server: null,
                    skill: null,
                    setup: 'none',
                  },
                ],
                facts: { pastMs: 45_000, runs: 3, worktree: true },
                answer: { kind: 'waiting' },
                createdAt: 1_800_000_200_000,
              },
            ]
          }
          case 'workflows.suggestionFile': {
            return { text: VALID_YAML }
          }
          case 'workflows.answerSuggestion': {
            return {
              id: params.id,
              sessionId: 'sess-live-1',
              purpose: 'start',
              source: { kind: 'library', workflowId: 'feature-flow' },
              workflow: structuredClone(approvedEntry.workflow),
              hash: sha256(VALID_YAML),
              approves: false,
              task: 'Ship dark mode toggle',
              title: 'Dark mode',
              agentId: 'codex',
              tools: [],
              facts: { pastMs: 45_000, runs: 3, worktree: true },
              answer:
                params.answer === 'start'
                  ? { kind: 'started', taskId: 't-0123456789ab', items: [] }
                  : { kind: 'declined' },
              createdAt: 1_800_000_200_000,
            }
          }
          case 'tasks.checkRoles': {
            return {
              missing: [
                {
                  role: 'reviewer',
                  steps: [{ id: 'plan', hostId: null, host: null }],
                  roles: [{ ref: 'code-reviewer', title: 'Code Reviewer' }],
                  sameNameAgent: null,
                },
              ],
              unchecked: [],
            }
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
          case 'market.communityWorkflow': {
            if (params.id === 'broken-listing') {
              return { version: '1.0.0', workflow: null, problem: 'Invalid YAML in package' }
            }
            return {
              version: '2.1.0',
              workflow: structuredClone(approvedEntry.workflow),
              problem: null,
            }
          }
          case 'market.communityInstalled':
            return {
              standings: {
                'listing-release-1': {
                  state: 'listed',
                  current: '2.1.0',
                  versions: ['2.0.0', '2.1.0'],
                },
                'taken-down-listing': {
                  state: 'taken-down',
                },
                'unlisted-listing': {
                  state: 'unlisted',
                  current: '3.0.0',
                  versions: ['3.0.0'],
                },
                'unknown-standing-listing': {
                  state: 'unknown',
                  error: 'timeout',
                },
              },
            }
          case 'market.addCommunityWorkflow': {
            const addedId = 'community-release'
            const isApprove = params.approve === true
            const commEntry = {
              id: addedId,
              name: 'Community Release',
              file: `/private/${SECRET}/community-release.yaml`,
              source: 'user',
              origin: {
                kind: 'community',
                listingId: params.id,
                handle: 'kettu',
                version: '2.1.0',
              },
              workflow: structuredClone(approvedEntry.workflow),
              problems: [],
              hash: sha256(VALID_YAML),
              approval: isApprove ? 'approved' : 'pending',
              enabled: true,
              pins: {},
              pending:
                !isApprove && store.has(addedId)
                  ? {
                      hash: sha256(UPDATED_YAML),
                      version: '2.1.0',
                      at: 1_800_000_400_000,
                      edited: false,
                      keepable: false,
                    }
                  : undefined,
            }
            store.set(addedId, commEntry)
            texts.set(addedId, VALID_YAML)
            return structuredClone(commEntry)
          }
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
  assert.equal(listed.workflows.length, 3)
  assert.equal('agents' in listed, false, 'list must not wait on or bundle agents')
  assert.equal('projects' in listed, false, 'list must not wait on or bundle projects')
  assert.equal(
    calls.some(([m]) => m === 'agents.list' || m === 'projects.list'),
    false,
    'list must never call agents.list or projects.list',
  )
  assert.equal(listed.workflows.find((w) => w.id === 'feature-flow').removable, true)
  assert.equal(listed.workflows.find((w) => w.id === 'agent-flow').removable, true)
  assert.equal('pluginName' in listed.workflows[0], false)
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

  // Legacy external plugin workflows fail closed on both list and read; legacy built-in
  // read-only workflows remain protected from edits and removal.
  for (const [id, entry] of [
    [
      'legacy-plugin-flow',
      makeEntry({
        id: 'legacy-plugin-flow',
        source: 'plugin',
        origin: { kind: 'plugin', pluginName: 'legacy-pack' },
      }),
    ],
    [
      'legacy-plugin-origin',
      makeEntry({
        id: 'legacy-plugin-origin',
        source: 'user',
        origin: { kind: 'plugin', pluginName: 'legacy-pack' },
      }),
    ],
  ]) {
    store.set(id, entry)
    texts.set(id, VALID_YAML)
    try {
      await assert.rejects(() => service.handle(0, 301, { action: 'list' }), {
        name: 'PreviewError',
        code: 'request_failed',
      })
      await assert.rejects(() => service.handle(0, 302, { action: 'read', workflowId: id }), {
        name: 'PreviewError',
        code: 'request_failed',
      })
    } finally {
      store.delete(id)
      texts.delete(id)
    }
  }

  store.set(
    'builtin-official-flow',
    makeEntry({
      id: 'builtin-official-flow',
      source: 'official',
      approval: 'official',
      origin: null,
    }),
  )
  texts.set('builtin-official-flow', VALID_YAML)
  try {
    const withOfficial = await service.handle(0, 303, { action: 'list' })
    const officialItem = withOfficial.workflows.find((w) => w.id === 'builtin-official-flow')
    assert.ok(officialItem)
    assert.equal(officialItem.readOnly, true)
    assert.equal(officialItem.removable, false)
    assert.equal('pluginName' in officialItem, false)
    await assert.rejects(
      () =>
        service.handle(0, 304, {
          action: 'save',
          workflowId: 'builtin-official-flow',
          text: VALID_YAML,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        service.handle(0, 305, {
          action: 'remove',
          workflowId: 'builtin-official-flow',
          confirmed: true,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
  } finally {
    store.delete('builtin-official-flow')
    texts.delete('builtin-official-flow')
  }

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

  // 4. save: supports upstream approve flag, keeps draft on invalid YAML, blocks read-only edit.
  const callsBeforeBadSave = calls.length
  const badSave = await service.handle(0, 10, {
    action: 'save',
    workflowId: 'feature-flow',
    text: 'format: 2\nname: Empty\nsteps: []\n',
  })
  assert.equal(badSave.saved, false)
  assert.ok(badSave.problems.length > 0)
  assert.equal(calls.length, callsBeforeBadSave, 'invalid YAML save must not overwrite host file')

  const created = await service.handle(0, 12, { action: 'save', text: VALID_YAML })
  assert.equal(created.saved, true)
  assert.equal(created.workflow.id, 'ship-feature')
  assert.equal(created.workflow.approval, 'pending')
  assert.equal(created.workflow.usable, false)
  assert.equal(created.refreshed, true)

  // 5. approve: delegates exact hash verification to host (matching upstream), rejects invalid hash
  // or explicit confirmed: false, and never blocks on unrelated `workflows.changed` events.
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: sha256(VALID_YAML),
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: 'not-a-sha256',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Oversized YAML (> WORKFLOW_FILE_BYTES) is marked truncated in `read` preview.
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

  // Mismatched hash between host entry.hash and YAML text marks read unreviewable.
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

  // Read full valid YAML; an unrelated `workflows.changed` event must NOT cause false conflict when
  // the workflow's own hash still matches on the host, while mutating the file on host DOES conflict.
  const pendingRead = await service.handle(0, 19, { action: 'read', workflowId: 'ship-feature' })
  assert.equal(pendingRead.reviewable, true)
  const shownHash = pendingRead.reviewHash
  assert.equal(shownHash, sha256(VALID_YAML))

  const storedShip = store.get('ship-feature')
  storedShip.hash = sha256(UPDATED_YAML)
  texts.set('ship-feature', UPDATED_YAML)
  await assert.rejects(
    () =>
      service.handle(0, 22, {
        action: 'approve',
        workflowId: 'ship-feature',
        hash: shownHash,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-read updated YAML, fire an unrelated `workflows.changed` push, then approve directly by hash!
  const updatedRead = await service.handle(0, 23, { action: 'read', workflowId: 'ship-feature' })
  assert.equal(updatedRead.reviewable, true)
  service.receive({ type: 'workflows.changed' })
  const approveRes = await service.handle(0, 24, {
    action: 'approve',
    workflowId: 'ship-feature',
    hash: updatedRead.reviewHash,
  })
  assert.equal(approveRes.action, 'approve')
  assert.equal(approveRes.workflow.approval, 'approved')
  assert.equal(approveRes.workflow.usable, true)
  assert.equal(approveRes.replacedCopy, null)
  assert.equal(approveRes.refreshed, true)

  // Approving an already-approved workflow with matching hash succeeds idempotently (no forced re-review).
  const idempotentApprove = await service.handle(0, 249, {
    action: 'approve',
    workflowId: 'ship-feature',
    hash: updatedRead.reviewHash,
  })
  assert.equal(idempotentApprove.workflow.approval, 'approved')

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
        pick: { agentId: 'codex', model: null, effort: null, permissionMode: 'invalid-mode' },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  const pinned = await service.handle(0, 30, {
    action: 'pin',
    workflowId: 'feature-flow',
    stepId: 'plan',
    pick: { agentId: 'codex', model: 'gpt-5.4', effort: 'high', permissionMode: 'accept-edits' },
  })
  assert.equal(pinned.workflow.steps[0].pin.agentId, 'codex')
  assert.equal(pinned.workflow.steps[0].pin.permissionMode, 'accept-edits')

  const unpinned = await service.handle(0, 31, {
    action: 'pin',
    workflowId: 'feature-flow',
    stepId: 'plan',
    pick: null,
  })
  assert.equal(unpinned.workflow.steps[0].pin, null)

  // Start runs directly without extra confirmed requirement, supports upstream options, blocks unapproved.
  await assert.rejects(
    () =>
      service.handle(0, 32, {
        action: 'start',
        workflowId: 'ship-feature',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 34, {
        action: 'start',
        workflowId: 'pending-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Build feature X',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Newly created -> reviewed -> approved workflow starts cleanly directly!
  const started = await service.handle(0, 35, {
    action: 'start',
    workflowId: 'ship-feature',
    projectPath: registeredProject,
    agentId: 'codex',
    text: 'Implement live workflows approval closure',
    title: 'Workflows UI',
    permissionMode: 'accept-edits',
    stepModel: { mode: 'auto' },
    ignorePlanLimits: true,
    rolesChecked: true,
    worktree: false,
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
  const dupRes = await service.handle(0, 40, { action: 'duplicate', workflowId: 'feature-flow' })
  assert.equal(dupRes.action, 'duplicate')
  assert.equal(dupRes.workflow.source, 'user')
  assert.equal(dupRes.workflow.removable, true)
  assert.equal(dupRes.workflow.approval, 'approved')
  assert.equal(dupRes.workflow.usable, true)
  assert.ok(dupRes.text.includes('（副本）'))

  // 9. remove: rejects explicit confirmed: false, allows omitting confirmed (for undo toast).
  await assert.rejects(
    () =>
      service.handle(0, 41, {
        action: 'remove',
        workflowId: dupRes.workflow.id,
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const removedAgent = await service.handle(0, 43, {
    action: 'remove',
    workflowId: 'agent-flow',
  })
  assert.equal(removedAgent.action, 'remove')
  assert.equal(removedAgent.workflowId, 'agent-flow')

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

  // 9a. Out-of-band workflow (e.g. just installed via market `add.installWorkflow` before `list`)
  // must work directly on read/approve/setEnabled/start/remove without artificial `requireListedWorkflow` errors.
  const freshSvc = new WorkflowsService(ctx)
  const outOfBand = makeEntry({
    id: 'market-added-flow',
    source: 'github',
    origin: { kind: 'github', url: 'https://github.com/org/repo/blob/main/flow.yaml' },
    name: 'Market Added Flow',
    approval: 'pending',
    approvedAt: null,
    hash: sha256(VALID_YAML),
    _text: VALID_YAML,
  })
  store.set(outOfBand.id, outOfBand)
  texts.set(outOfBand.id, VALID_YAML)
  const oobRead = await freshSvc.handle(0, 46, { action: 'read', workflowId: outOfBand.id })
  assert.equal(oobRead.workflow.id, outOfBand.id)
  assert.equal(oobRead.workflow.hash, sha256(VALID_YAML))
  const oobApproved = await freshSvc.handle(0, 47, {
    action: 'approve',
    workflowId: outOfBand.id,
    hash: oobRead.reviewHash,
  })
  assert.equal(oobApproved.workflow.approval, 'approved')
  const oobStarted = await freshSvc.handle(0, 48, {
    action: 'start',
    workflowId: outOfBand.id,
    projectPath: registeredProject,
    agentId: 'codex',
    text: 'Run freshly installed workflow',
  })
  assert.equal(oobStarted.workflowId, outOfBand.id)
  const oobRemoved = await freshSvc.handle(0, 49, {
    action: 'remove',
    workflowId: outOfBand.id,
  })
  assert.equal(oobRemoved.workflowId, outOfBand.id)
  await freshSvc.close()

  // 9a2. `available` (not yet `ready`) agent state projects as selectable, not `unavailable`.
  rawAgents.push({
    id: 'pi',
    name: 'Pi',
    harnessId: 'pi',
    state: 'available',
    signIn: 'signed-in',
    disabled: false,
    hidden: false,
    registered: true,
  })
  const optsWithAvailable = await service.handle(0, 491, { action: 'options' })
  const piOpt = optsWithAvailable.agents.find((a) => a.id === 'pi')
  assert.equal(piOpt?.state, 'available')
  rawAgents.pop()

  // 9b. Upstream workflows.add (URL + file), plan/cancelPlan, pending version approve/undoApprove/keepMine,
  // checkRoles, suggestions/suggestionFile/answerSuggestion.
  await assert.rejects(
    () =>
      service.handle(0, 50, {
        action: 'add',
        kind: 'url',
        url: `https://user:${SECRET}@example.com/a.yaml`,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () => service.handle(0, 51, { action: 'add', kind: 'file', name: 'bad.txt', text: VALID_YAML }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const addedUrl = await service.handle(0, 52, {
    action: 'add',
    kind: 'url',
    url: 'https://github.com/org/repo/blob/main/flow.yaml',
  })
  assert.equal(addedUrl.action, 'add')
  assert.equal(addedUrl.workflow.id, 'url-flow')

  const addedFile = await service.handle(0, 53, {
    action: 'add',
    kind: 'file',
    name: 'release.yaml',
    text: VALID_YAML,
  })
  assert.equal(addedFile.action, 'add')
  assert.equal(addedFile.workflow.id, 'file-flow')

  const planRes = await service.handle(0, 54, {
    action: 'plan',
    planId: 'wfplan-1',
    prompt: 'Build and test a feature',
    prefs: { addReview: true, allowParallel: false },
    projectPath: registeredProject,
    agentId: 'codex',
  })
  assert.equal(planRes.action, 'plan')
  assert.equal(planRes.valid, true)
  assert.equal(planRes.planId, 'wfplan-1')

  const cancelPlanRes = await service.handle(0, 55, {
    action: 'cancelPlan',
    planId: 'wfplan-1',
  })
  assert.equal(cancelPlanRes.action, 'cancelPlan')
  assert.equal(cancelPlanRes.cancelled, true)

  // Pending version read -> approve (with replacedCopy) -> undoApprove, and keepMine.
  const pendingHash = sha256(UPDATED_YAML)
  const shipEntry = store.get('ship-feature')
  shipEntry.pending = {
    hash: pendingHash,
    version: '2.0.0',
    at: 1_800_000_300_000,
    edited: true,
    keepable: true,
  }
  readOverride = (id) =>
    id === 'ship-feature'
      ? {
          entry: structuredClone(shipEntry),
          text: texts.get(id),
          approved: null,
          pending: {
            ...shipEntry.pending,
            text: UPDATED_YAML,
            workflow: structuredClone(shipEntry.workflow),
            problems: [],
          },
        }
      : null
  const withPendingRead = await service.handle(0, 56, {
    action: 'read',
    workflowId: 'ship-feature',
  })
  assert.equal(withPendingRead.pending.reviewable, true)
  assert.equal(withPendingRead.pending.hash, pendingHash)
  assert.equal(withPendingRead.pending.keepable, true)

  const approvedPending = await service.handle(0, 57, {
    action: 'approve',
    workflowId: 'ship-feature',
    hash: pendingHash,
  })
  assert.equal(approvedPending.action, 'approve')
  assert.equal(approvedPending.replacedCopy, 'copy-prev-01')
  readOverride = null

  const undone = await service.handle(0, 58, {
    action: 'undoApprove',
    workflowId: 'ship-feature',
    copyId: 'copy-prev-01',
  })
  assert.equal(undone.action, 'undoApprove')
  assert.equal(undone.workflow.edited, true)

  const kept = await service.handle(0, 59, {
    action: 'keepMine',
    workflowId: 'ship-feature',
    hash: pendingHash,
  })
  assert.equal(kept.action, 'keepMine')
  assert.equal(kept.workflow.kept, true)

  const roleCheck = await service.handle(0, 60, {
    action: 'checkRoles',
    workflowId: 'ship-feature',
  })
  assert.equal(roleCheck.action, 'checkRoles')
  assert.equal(roleCheck.missing.length, 1)
  assert.equal(roleCheck.missing[0].role, 'reviewer')

  const suggs = await service.handle(0, 61, {
    action: 'suggestions',
    sessionId: 'sess-live-1',
  })
  assert.equal(suggs.action, 'suggestions')
  assert.equal(suggs.suggestions.length, 1)
  assert.equal(suggs.suggestions[0].id, 'wfs-abcdefgh2345')

  const suggFile = await service.handle(0, 62, {
    action: 'suggestionFile',
    id: 'wfs-abcdefgh2345',
  })
  assert.equal(suggFile.action, 'suggestionFile')
  assert.equal(suggFile.text, VALID_YAML)

  const answeredSugg = await service.handle(0, 63, {
    action: 'answerSuggestion',
    id: 'wfs-abcdefgh2345',
    answer: 'start',
    permissionMode: 'inherit',
  })
  assert.equal(answeredSugg.action, 'answerSuggestion')
  assert.equal(answeredSugg.suggestion.startedTaskId, 't-0123456789ab')

  // 9c. Community workflow detail, install (approve: true), and upgrade (never auto-approved).
  const commPreview = await service.handle(0, 64, {
    action: 'communityWorkflow',
    id: 'listing-release-1',
  })
  assert.equal(commPreview.action, 'communityWorkflow')
  assert.equal(commPreview.version, '2.1.0')
  assert.equal(commPreview.problem, null)
  assert.equal(commPreview.workflow.stepCount, approvedEntry.workflow.steps.length)
  assert.equal(commPreview.installedWorkflowId, null)

  const brokenComm = await service.handle(0, 65, {
    action: 'communityWorkflow',
    id: 'broken-listing',
  })
  assert.equal(brokenComm.workflow, null)
  assert.equal(brokenComm.problem, 'Invalid YAML in package')

  const commInstalled = await service.handle(0, 66, {
    action: 'addCommunityWorkflow',
    id: 'listing-release-1',
    approve: true,
  })
  assert.equal(commInstalled.action, 'addCommunityWorkflow')
  assert.equal(commInstalled.workflow.id, 'community-release')
  assert.equal(commInstalled.workflow.approval, 'approved')
  assert.equal(commInstalled.workflow.communityListingId, 'listing-release-1')
  assert.equal(commInstalled.workflow.communityHandle, 'kettu')
  assert.equal(commInstalled.workflow.communityVersion, '2.1.0')

  // Upgrading a community workflow strictly omits approve so the new version awaits comparison.
  calls.length = 0
  const commUpgrade = await service.handle(0, 67, {
    action: 'addCommunityWorkflow',
    id: 'listing-release-1',
    approve: true,
    update: true,
  })
  const addCommCall = calls.find(([m]) => m === 'market.addCommunityWorkflow')
  assert.equal(addCommCall[1].approve, undefined)
  assert.equal(commUpgrade.update, true)
  assert.equal(commUpgrade.workflow.pending.version, '2.1.0')

  // Re-reading communityWorkflow now reports the installed library workflow ID.
  const commPreviewInstalled = await service.handle(0, 68, {
    action: 'communityWorkflow',
    id: 'listing-release-1',
  })
  assert.equal(commPreviewInstalled.installedWorkflowId, 'community-release')
  assert.equal(commPreviewInstalled.installedVersion, '2.1.0')
  assert.equal(commPreviewInstalled.takenDown, false)

  // Taken-down, unlisted, and unknown standings match CommunityStanding union semantics.
  const commTakenDown = await service.handle(0, 69, {
    action: 'communityWorkflow',
    id: 'taken-down-listing',
  })
  assert.equal(commTakenDown.takenDown, true)
  assert.equal(commTakenDown.version, '2.1.0')

  const commUnlisted = await service.handle(0, 70, {
    action: 'communityWorkflow',
    id: 'unlisted-listing',
  })
  assert.equal(commUnlisted.takenDown, false)
  assert.equal(commUnlisted.version, '3.0.0')

  const commUnknown = await service.handle(0, 71, {
    action: 'communityWorkflow',
    id: 'unknown-standing-listing',
  })
  assert.equal(commUnknown.takenDown, false)
  assert.equal(commUnknown.version, '2.1.0')

  // 9c. Validate returns steps + format, and editAst supports lossless addStep / addParallelSplit / moveStep / removeStep.
  const valSteps = await service.handle(0, 90, { action: 'validate', text: VALID_YAML })
  assert.equal(valSteps.valid, true)
  assert.equal(valSteps.format, 2)
  assert.equal(valSteps.steps.length, 2)

  const addedStep = await service.handle(0, 91, {
    action: 'editAst',
    text: VALID_YAML,
    op: 'addStep',
    stepId: 'plan',
    mode: 'collab',
    name: 'Review with human',
  })
  assert.equal(addedStep.action, 'editAst')
  assert.equal(addedStep.changed, true)
  assert.equal(addedStep.valid, true)
  assert.equal(addedStep.stepCount, 3)
  assert.ok(addedStep.selectedStepId)

  const splitStep = await service.handle(0, 92, {
    action: 'editAst',
    text: addedStep.text,
    op: 'addParallelSplit',
    stepId: 'plan',
  })
  assert.equal(splitStep.action, 'editAst')
  assert.equal(splitStep.changed, true)
  assert.equal(splitStep.stepCount, 4)

  const movedStep = await service.handle(0, 93, {
    action: 'editAst',
    text: addedStep.text,
    op: 'moveStep',
    stepId: addedStep.selectedStepId,
    direction: 1,
  })
  assert.equal(movedStep.action, 'editAst')
  assert.equal(movedStep.stepCount, 3)

  const removedStep = await service.handle(0, 94, {
    action: 'editAst',
    text: addedStep.text,
    op: 'removeStep',
    stepId: addedStep.selectedStepId,
  })
  assert.equal(removedStep.action, 'editAst')
  assert.equal(removedStep.changed, true)
  assert.equal(removedStep.stepCount, 2)
  assert.ok(Array.isArray(removedStep.astSteps) && removedStep.astSteps.length === 2)
  assert.equal(removedStep.astMeta?.name, 'Ship Feature')

  const patchedStep = await service.handle(0, 95, {
    action: 'editAst',
    text: removedStep.text,
    op: 'patchStep',
    stepId: 'plan',
    stepPatch: {
      name: 'Design Spec',
      mode: 'collab',
      output: 'document',
      prompt: 'Draft the detailed spec with the user.',
      role: 'architect',
      host: 'mac-mini',
      hint: 'reasoning',
      youReview: true,
      tools: { mcp: ['github'], skills: ['spec-check'] },
    },
  })
  assert.equal(patchedStep.action, 'editAst')
  assert.equal(patchedStep.changed, true)
  assert.equal(patchedStep.selectedStepId, 'plan')
  const planAst = patchedStep.astSteps.find((s) => s.id === 'plan')
  assert.equal(planAst?.name, 'Design Spec')
  assert.equal(planAst?.mode, 'collab')
  assert.equal(planAst?.output, 'document')
  assert.equal(planAst?.role, 'architect')
  assert.equal(planAst?.host, 'mac-mini')
  assert.deepEqual(planAst?.tools, { mcp: ['github'], skills: ['spec-check'] })

  const patchedMeta = await service.handle(0, 96, {
    action: 'editAst',
    text: patchedStep.text,
    op: 'patchMeta',
    metaPatch: {
      name: 'Spec & Build',
      description: 'Updated description',
      when: 'For large features',
      sendBackLimit: 4,
      maxRounds: 15,
      maxDurationMinutes: 45,
    },
  })
  assert.equal(patchedMeta.action, 'editAst')
  assert.equal(patchedMeta.changed, true)
  assert.equal(patchedMeta.astMeta?.name, 'Spec & Build')
  assert.equal(patchedMeta.astMeta?.sendBackLimit, 4)
  assert.equal(patchedMeta.astMeta?.maxRounds, 15)

  const connected = await service.handle(0, 97, {
    action: 'editAst',
    text: patchedMeta.text,
    op: 'connectSteps',
    stepId: 'implement',
    targetNodeId: 'plan',
  })
  assert.equal(connected.action, 'editAst')
  assert.equal(connected.changed, true)
  const implAst = connected.astSteps.find((s) => s.id === 'implement')
  assert.ok(implAst?.outcomes.some((o) => o.to.includes('plan')))

  // 10. receive & close.
  emitted.length = 0
  service.receive({ type: 'workflows.changed' })
  service.receive({
    type: 'workflows.suggestion',
    suggestion: {
      id: 'wfs-abcdefgh2345',
      sessionId: 'sess-live-1',
      purpose: 'start',
      source: { kind: 'library', workflowId: 'feature-flow' },
      workflow: structuredClone(approvedEntry.workflow),
      hash: sha256(VALID_YAML),
      approves: false,
      task: 'Push suggestion',
      title: null,
      agentId: 'codex',
      tools: [],
      facts: { pastMs: null, runs: 0, worktree: null },
      answer: { kind: 'waiting' },
      createdAt: 1_800_000_200_000,
    },
  })
  service.receive({ type: 'other.event' })
  assert.equal(emitted.length, 2)
  assert.deepEqual(emitted[0], { id: 0, data: { event: 'changed' } })
  assert.equal(emitted[1].data.event, 'suggestion')
  assert.equal(emitted[1].data.suggestion.id, 'wfs-abcdefgh2345')

  await service.close()
  emitted.length = 0
  service.receive({ type: 'workflows.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 46, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 12. Composer workflow launch parity: options models/autoPool/prepare, step host/reviewOf,
  // checkRoles with stepRoles/stepOverrides, start with draftModel/draftOptions/draftMode/worktree/from.
  const launchCalls = []
  let readFirstFails = false
  let optionsProvisional = true
  const launchService = new WorkflowsService({
    port: {
      async request(method, params) {
        launchCalls.push([method, params])
        switch (method) {
          case 'workflows.list':
            return [
              {
                id: 'review-flow',
                name: 'Review Flow',
                file: `/private/${SECRET}/review-flow.yaml`,
                source: 'user',
                workflow: {
                  format: 2,
                  name: 'Review Flow',
                  shortName: 'Review',
                  description: 'Build then review',
                  steps: [
                    {
                      id: 'build',
                      name: 'Build',
                      by: 'agent',
                      mode: 'auto',
                      handIn: 'document',
                      youReview: false,
                      role: 'builder',
                      host: 'mac-studio',
                      outcomes: [{ name: 'Done', to: ['review'], end: null }],
                    },
                    {
                      id: 'review',
                      name: 'Review',
                      by: 'agent',
                      mode: 'review',
                      handIn: 'document',
                      youReview: true,
                      role: 'reviewer',
                      reviewOf: ['build'],
                      outcomes: [{ name: 'Approved', to: [], end: 'done' }],
                    },
                  ],
                },
                problems: [],
                hash: sha256(VALID_YAML),
                approval: 'approved',
                enabled: true,
                pins: {},
              },
            ]
          case 'workflows.read':
            return {
              entry: {
                id: 'review-flow',
                name: 'Review Flow',
                file: `/private/${SECRET}/review-flow.yaml`,
                source: 'user',
                workflow: {
                  format: 2,
                  name: 'Review Flow',
                  shortName: 'Review',
                  description: 'Build then review',
                  steps: [
                    {
                      id: 'build',
                      name: 'Build',
                      by: 'agent',
                      mode: 'auto',
                      handIn: 'document',
                      youReview: false,
                      role: 'builder',
                      host: 'mac-studio',
                      outcomes: [{ name: 'Done', to: ['review'], end: null }],
                    },
                    {
                      id: 'review',
                      name: 'Review',
                      by: 'agent',
                      mode: 'review',
                      handIn: 'document',
                      youReview: true,
                      role: 'reviewer',
                      reviewOf: ['build'],
                      outcomes: [{ name: 'Approved', to: [], end: 'done' }],
                    },
                  ],
                },
                problems: [],
                hash: sha256(VALID_YAML),
                approval: 'approved',
                enabled: true,
                pins: {},
              },
              text: VALID_YAML,
            }
          case 'agents.list':
            return [
              {
                id: 'codex',
                name: 'Codex',
                harnessId: 'codex',
                state: 'ready',
                signIn: 'signed-in',
                account: { kind: 'subscription', label: EMAIL },
              },
              {
                id: 'claude-code',
                name: 'Claude Code',
                harnessId: 'claude-code',
                state: 'ready',
                signIn: 'signed-in',
                account: { kind: 'api_key', label: SECRET },
              },
            ]
          case 'projects.list':
            return [{ path: registeredProject, name: 'Repo', missing: false }]
          case 'agents.options':
            return [
              {
                agentId: 'codex',
                provisional: optionsProvisional,
                config: [
                  {
                    id: 'model',
                    name: 'Model',
                    category: 'model',
                    type: 'select',
                    value: 'gpt-5.4',
                    choices: [
                      { value: 'gpt-5.4', name: 'GPT-5.4' },
                      { value: 'o3', name: 'o3' },
                    ],
                  },
                  {
                    id: 'thought_level',
                    name: 'Effort',
                    category: 'thought_level',
                    type: 'select',
                    value: 'high',
                    choices: [
                      { value: 'medium', name: 'Medium' },
                      { value: 'high', name: 'High' },
                    ],
                  },
                ],
                levels: {},
                remembered: {},
              },
            ]
          case 'agents.readFirstOptions':
            if (readFirstFails) throw new Error(`probe failed ${SECRET}`)
            optionsProvisional = false
            return undefined
          case 'providers.list':
            return []
          case 'agentProviders.listAll':
            return {}
          case 'workflows.settings':
            return {
              suggest: true,
              agents: [
                { agentId: 'codex', allowed: true, byDefault: true },
                { agentId: 'claude-code', allowed: false, byDefault: false },
              ],
              autoModelPool: [{ agentId: 'codex', model: 'gpt-5.4' }],
            }
          case 'tasks.checkRoles':
            return {
              missing: [
                {
                  role: 'reviewer',
                  steps: [{ id: 'review', hostId: 'host-remote-1', host: 'Mac Studio' }],
                  roles: [{ ref: 'code-reviewer', title: 'Code Reviewer' }],
                  sameNameAgent: 'codex',
                },
              ],
              unchecked: [],
            }
          case 'tasks.start':
            return {
              id: 't-launch998877',
              projectPath: params.projectPath,
              title: 'Launch test',
              workflowId: params.workflowId,
              status: 'running',
            }
          default:
            throw new Error(`unexpected launch method: ${method}`)
        }
      },
    },
    locale: () => 'en',
    cloud: () => false,
    project: (raw) => {
      if (raw !== registeredProject) {
        const err = new Error('bad project')
        err.name = 'PreviewError'
        err.code = 'invalid_path'
        throw err
      }
      return raw
    },
    draftOptions: (rowId) =>
      rowId === 3
        ? {
            draftSettings: (model) => ({
              agentId: 'codex',
              revision: 'rev-1',
              controls: [
                {
                  kind: 'effort',
                  option: { id: 'thought_level', name: 'Effort', type: 'select', choices: [] },
                  picked: model === 'o3' ? 'high' : 'medium',
                },
                {
                  kind: 'collaboration',
                  option: { id: 'collaboration_mode', type: 'select' },
                  picked: 'plan',
                },
              ],
              pick() {},
            }),
          }
        : undefined,
    emit() {},
  })

  // Step host & reviewOf projection
  const listLaunch = await launchService.handle(3, 1, { action: 'list' })
  assert.equal(listLaunch.workflows[0].steps[0].host, 'mac-studio')
  assert.deepEqual(listLaunch.workflows[0].steps[1].reviewOf, ['build'])

  // Options includes real models, efforts, allowedForAuto, autoModelPool, and never leaks secrets
  const optInitial = await launchService.handle(3, 2, { action: 'options' })
  const codexOpt = optInitial.agents.find((a) => a.id === 'codex')
  const claudeOpt = optInitial.agents.find((a) => a.id === 'claude-code')
  assert.equal(codexOpt.allowedForAuto, true)
  assert.equal(codexOpt.needsRead, true)
  assert.ok(codexOpt.models.some((m) => m.id === 'gpt-5.4'))
  assert.equal(claudeOpt.allowedForAuto, false)
  assert.deepEqual(optInitial.autoModelPool, [{ agentId: 'codex', model: 'gpt-5.4' }])
  assert.ok(!JSON.stringify(optInitial).includes(SECRET))
  assert.ok(!JSON.stringify(optInitial).includes(EMAIL))

  // Prepare failure surfaces readFailed without crashing
  readFirstFails = true
  const optPrepFail = await launchService.handle(3, 3, {
    action: 'options',
    prepare: ['codex'],
  })
  assert.equal(optPrepFail.agents.find((a) => a.id === 'codex').readFailed, true)

  // Prepare success clears needsRead and readFailed
  readFirstFails = false
  const optPrepOk = await launchService.handle(3, 4, {
    action: 'options',
    prepare: ['codex'],
  })
  assert.equal(optPrepOk.agents.find((a) => a.id === 'codex').needsRead, false)
  assert.equal(optPrepOk.agents.find((a) => a.id === 'codex').readFailed, undefined)

  // checkRoles forwards stepRoles + stepOverrides and returns roles & hostId
  const roleRes = await launchService.handle(3, 5, {
    action: 'checkRoles',
    workflowId: 'review-flow',
    stepRoles: { build: 'code-reviewer', review: null },
    stepOverrides: {
      build: { agentId: 'codex', model: 'o3', effort: 'high', host: 'mac-studio' },
    },
  })
  assert.equal(roleRes.missing[0].roles[0].ref, 'code-reviewer')
  assert.equal(roleRes.missing[0].steps[0].hostId, 'host-remote-1')
  assert.equal(roleRes.missing[0].sameNameAgent, 'codex')

  // Rejects invalid worktree shape `{ kind: 'new' }`
  await assert.rejects(
    () =>
      launchService.handle(3, 6, {
        action: 'start',
        workflowId: 'review-flow',
        projectPath: registeredProject,
        agentId: 'codex',
        text: 'Run flow',
        worktree: { kind: 'new' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  // Valid start with draftModel + draftOptions(id) + draftMode + worktree {} + stepModel auto pool + stepOverrides + stepRoles + from
  const startRes = await launchService.handle(3, 7, {
    action: 'start',
    workflowId: 'review-flow',
    projectPath: registeredProject,
    agentId: 'codex',
    autoAgent: true,
    text: 'Build and review carefully',
    draftModel: 'o3',
    draftMode: 'workspace-write',
    stepModel: { mode: 'auto', pool: [{ agentId: 'codex', model: 'o3' }] },
    stepOverrides: {
      build: {
        agentId: 'codex',
        model: 'o3',
        effort: 'high',
        permissionMode: 'accept-edits',
      },
    },
    stepRoles: { review: 'code-reviewer' },
    maxRounds: 8,
    maxDurationMinutes: 45,
    rolesChecked: true,
    worktree: { base: 'main', branch: 'feat/workflow-check' },
    from: { sessionId: 'sess-origin-1' },
  })
  assert.equal(startRes.taskId, 't-launch998877')
  const startCall = launchCalls.filter(([m]) => m === 'tasks.start').at(-1)[1]
  assert.equal(startCall.options.model, 'o3')
  assert.equal(startCall.options.thought_level, 'high')
  assert.equal(startCall.options.mode, 'workspace-write')
  assert.ok(!('collaboration_mode' in startCall.options))
  assert.deepEqual(startCall.stepModel, {
    mode: 'auto',
    pool: [{ agentId: 'codex', model: 'o3' }],
  })
  assert.equal(startCall.autoAgent, true)
  assert.deepEqual(startCall.stepRoles, { review: 'code-reviewer' })
  assert.equal(startCall.stepOverrides.build.permissionMode, 'accept-edits')
  assert.deepEqual(startCall.worktree, { base: 'main', branch: 'feat/workflow-check' })
  assert.deepEqual(startCall.from, { sessionId: 'sess-origin-1' })

  // Explicit worktree: false and worktree: {} both accepted and forwarded verbatim
  await launchService.handle(3, 8, {
    action: 'start',
    workflowId: 'review-flow',
    projectPath: registeredProject,
    agentId: 'codex',
    text: 'Run without worktree',
    worktree: false,
  })
  assert.equal(launchCalls.filter(([m]) => m === 'tasks.start').at(-1)[1].worktree, false)

  await launchService.handle(3, 9, {
    action: 'start',
    workflowId: 'review-flow',
    projectPath: registeredProject,
    agentId: 'codex',
    text: 'Run with default new worktree',
    worktree: {},
  })
  assert.deepEqual(launchCalls.filter(([m]) => m === 'tasks.start').at(-1)[1].worktree, {})
  await launchService.close()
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
