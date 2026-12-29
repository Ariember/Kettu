// Run alone with `node native/desktop/preview/live-tasks.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-tasks-canary-9412'
const DRAFT_HASH = 'a1'.repeat(32)
const DRIFT_HASH = 'b2'.repeat(32)
const MISSING_VERIFY_HASH = 'c3'.repeat(32)
const UNAPPROVED_HASH = 'd4'.repeat(32)
const EMPTY_STEPS_HASH = 'e5'.repeat(32)

function makeWorkflow() {
  return {
    format: 2,
    name: 'Feature Delivery',
    shortName: 'Delivery',
    description: 'Plan, build, and review a feature.',
    locales: {
      'zh-CN': {
        name: '功能交付',
        shortName: '交付',
        steps: {
          plan: '方案设计',
          confirm: '人工确认',
          build: '实现代码',
        },
        outcomes: {
          confirm: { proceed: '继续执行', revise: '重新调整' },
        },
      },
    },
    sendBackLimit: 3,
    steps: [
      {
        id: 'plan',
        name: 'Plan',
        mode: 'review',
        by: 'agent',
        handIn: 'document',
        youReview: true,
        prompt: 'Write the implementation plan.',
        outcomes: [{ name: 'done', to: ['confirm'], end: null, limit: null }],
        hint: null,
        reviewOf: [],
        tools: { mcp: [], skills: [] },
      },
      {
        id: 'confirm',
        name: 'Confirm',
        mode: 'input',
        by: 'you',
        handIn: 'outcome',
        youReview: false,
        prompt: 'Review the direction and choose next action.',
        input: {
          placeholder: 'Add guidance…',
          required: true,
          choices: ['Ship fast', 'Add tests first'],
        },
        outcomes: [
          { name: 'proceed', to: ['build'], end: null, limit: null },
          { name: 'revise', to: ['plan'], end: null, limit: 3 },
        ],
        hint: null,
        reviewOf: [],
        tools: { mcp: [], skills: [] },
      },
      {
        id: 'build',
        name: 'Build',
        mode: 'auto',
        by: 'agent',
        handIn: 'note',
        youReview: false,
        prompt: 'Implement the approved plan.',
        outcomes: [{ name: 'done', to: [], end: 'done', limit: null }],
        hint: null,
        reviewOf: [],
        tools: { mcp: [], skills: [] },
      },
    ],
  }
}

function makeTaskView(overrides = {}) {
  return {
    id: 'task-101',
    projectPath: path.resolve('demo-repo'),
    title: 'Ship live tasks view',
    workflowId: 'wf-delivery',
    workflowName: 'Feature Delivery',
    workflowShortName: 'Delivery',
    status: 'running',
    end: null,
    steps: [
      {
        id: 'plan',
        name: 'Plan',
        mode: 'review',
        state: 'needs_you',
        rounds: 1,
        agentId: 'codex',
        sessionId: 'sess-plan-1',
        startedAt: 1_700_000_010_000,
        endedAt: null,
      },
      {
        id: 'confirm',
        name: 'Confirm',
        mode: 'input',
        state: 'not_reached',
        rounds: 0,
        agentId: null,
        sessionId: null,
        startedAt: null,
        endedAt: null,
      },
      {
        id: 'build',
        name: 'Build',
        mode: 'auto',
        state: 'not_reached',
        rounds: 0,
        agentId: null,
        sessionId: null,
        startedAt: null,
        endedAt: null,
      },
    ],
    at: 1,
    needsYou: true,
    needKinds: ['review'],
    error: false,
    running: true,
    branch: 'task/live-tasks',
    worktreePath: `/private/worktrees/${SECRET}/task-101`,
    agents: ['codex'],
    pinnedAt: null,
    archivedAt: null,
    unread: true,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_020_000,
    endedAt: null,
    text: 'Implement GPUI live tasks workbench with safe host actions.',
    workflow: makeWorkflow(),
    workflowHash: `hash-${SECRET}`,
    pins: {
      build: {
        agentId: 'claude-code',
        model: 'claude-sonnet-4-6',
        effort: 'medium',
        permissionMode: 'full_access',
      },
    },
    notes: [{ at: 1_700_000_015_000, text: 'Keep scope focused.' }],
    rounds: [
      {
        id: 'round-plan-1',
        stepId: 'plan',
        n: 1,
        state: 'reviewing',
        by: { agentId: 'codex', model: 'gpt-5.4', effort: 'high' },
        pickedBy: { kind: 'first' },
        reason: null,
        sessionId: 'sess-plan-1',
        branch: 'task/live-tasks',
        queuedAt: 1_700_000_005_000,
        startedAt: 1_700_000_010_000,
        endedAt: null,
        outcome: 'done',
        note: 'Plan is ready for review.',
        document: { artifactId: 'art-plan-1', version: 2, title: 'Implementation Plan' },
        sentBack: null,
        stuck: null,
        asking: false,
        merge: null,
      },
    ],
    waiting: [],
    arrows: [],
    needs: [{ kind: 'review', stepId: 'plan', roundId: 'round-plan-1' }],
    from: null,
    deliverables: [
      { kind: 'document', artifactId: 'art-plan-1', version: 2, title: 'Implementation Plan' },
      { kind: 'file', title: 'tasks.rs', detail: 'Draft', path: `/secret/${SECRET}/tasks.rs` },
      { kind: 'link', title: 'Safe docs', detail: 'Spec', url: 'https://example.com/spec' },
      {
        kind: 'link',
        title: 'Credentialed link',
        detail: 'Must drop',
        url: `https://user:${SECRET}@example.com/private`,
      },
      { kind: 'pull_request', url: 'https://github.com/org/repo/pull/42' },
    ],
    secretLeak: SECRET,
    token: SECRET,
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

async function verifyOverviewSteps(TasksService) {
  const task = makeTaskView({
    sendBackLimit: 5,
    edges: [
      { from: 'plan', outcome: 'accept', to: ['build', 'confirm'], taken: 1, extra: SECRET },
      { from: 'build', outcome: 'redo', to: ['plan'], back: true, taken: 2, limit: 4 },
      { from: 'unknown', outcome: 'invalid', to: ['build'] },
    ],
  })
  task.steps[0].roundSessions = [{ sessionId: 'earlier', agentId: 'codex', secret: SECRET }]
  task.rounds[0].state = 'working'
  const queued = []
  const retriggered = []
  const service = new TasksService({
    locale: () => 'en',
    port: {
      async request(method, params) {
        switch (method) {
          case 'tasks.list':
            return [task]
          case 'tasks.get':
            return task
          case 'sessions.queue':
            queued.push(params)
            return { itemId: null }
          case 'tasks.retriggerStep':
            retriggered.push(params)
            return task
          default:
            throw new Error(`Unexpected host call: ${method}`)
        }
      },
    },
  })
  const request = (data) => service.handle(0, 1, data)
  const summary = (await request({ action: 'list' })).tasks[0]
  assert.equal(summary.edges.length, 2)
  assert.equal(summary.sendBackLimit, 5)
  assert.equal(summary.edges[1].taken, 2)
  assert.equal(summary.edges[1].back, true)
  assert.deepEqual(summary.steps[0].roundSessionIds, ['earlier'])
  assert.ok(!JSON.stringify(summary).includes(SECRET))
  const detail = await request({ action: 'overviewDetail', taskId: task.id })
  const step = detail.steps.find((s) => s.id === 'plan')
  assert.equal(step.mode, 'queue')
  assert.equal(step.document.artifactId, 'art-plan-1')
  const message = {
    action: 'overviewStep',
    taskId: task.id,
    stepId: step.id,
    mode: step.mode,
    roundId: step.roundId,
    text: 'Add an example',
  }
  await request(message)
  assert.equal(queued[0].sessionId, task.rounds[0].sessionId)
  assert.ok(queued[0].requestId)
  task.rounds[0].hostId = 'remote'
  await assert.rejects(() => request(message), { code: 'conflict' })
  await assert.rejects(() => request({ ...message, mode: 'retrigger', roundId: 'old' }), {
    code: 'conflict',
  })
  assert.equal(queued.length, 1)
  assert.equal(retriggered.length, 0)
  await request({ ...message, mode: 'retrigger' })
  assert.equal(retriggered[0].stepId, 'plan')
  assert.ok(retriggered[0].requestId)
  await service.close()
}

export async function verifyLiveTasks(TasksService, PortRequestError) {
  await verifyOverviewSteps(TasksService)
  const calls = []
  const emitted = []
  let failList = false
  let locale = 'en'
  const store = new Map()
  const workflowLibrary = []
  let omitVerifyReadback = false
  let saveApprovalOverride = null

  const seed = () => {
    store.clear()
    store.set('task-101', makeTaskView())
    store.set(
      'task-fake',
      makeTaskView({
        id: 'task-fake',
        title: 'Fake agent task must be filtered',
        agents: ['fake-agent'],
      }),
    )
  }
  seed()

  const ctx = {
    locale: () => locale,
    emit(id, data) {
      emitted.push({ id, data })
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'tasks.list': {
            if (failList) throw new Error(`db failure: ${SECRET}`)
            return [...store.values()]
          }
          case 'tasks.get': {
            const task = store.get(params.taskId)
            if (!task) {
              throw makePortError(PortRequestError, {
                code: 'not_found',
                message: `Missing task ${SECRET}`,
              })
            }
            return task
          }
          case 'tasks.review': {
            const task = store.get(params.taskId)
            assert.ok(task)
            if (params.approve) {
              task.rounds[0].state = 'done'
              task.rounds.push({
                id: 'round-confirm-1',
                stepId: 'confirm',
                n: 1,
                state: 'person',
                by: null,
                pickedBy: { kind: 'person' },
                reason: null,
                sessionId: null,
                branch: null,
                queuedAt: 1_700_000_030_000,
                startedAt: null,
                endedAt: null,
                outcome: null,
                note: null,
                document: null,
                sentBack: null,
                stuck: null,
                asking: false,
                merge: null,
              })
              task.steps[0].state = 'done'
              task.steps[1].state = 'needs_you'
              task.needs = [{ kind: 'person', stepId: 'confirm', roundId: 'round-confirm-1' }]
              task.needKinds = ['person']
            } else {
              task.rounds[0].state = 'done'
              task.rounds.push({
                ...task.rounds[0],
                id: 'round-plan-2',
                n: 2,
                state: 'working',
                sentBack: {
                  stepId: 'plan',
                  roundId: 'round-plan-1',
                  outcome: null,
                  note: params.note ?? null,
                  comments: [],
                  by: 'person',
                  count: 1,
                  limit: 3,
                },
              })
              task.steps[0].state = 'running'
              task.steps[0].rounds = 2
              task.needs = []
              task.needKinds = []
              task.needsYou = false
            }
            task.updatedAt += 1000
            return task
          }
          case 'tasks.triggerInput': {
            const task = store.get(params.taskId)
            const r = task.rounds.find((x) => x.id === params.roundId)
            r.state = 'done'
            r.outcome = params.outcome
            r.userInput = {
              text: params.text ?? null,
              choice: params.choice ?? null,
              at: 1_700_000_040_000,
            }
            task.steps[1].state = 'done'
            task.steps[2].state = 'error'
            task.rounds.push({
              id: 'round-build-1',
              stepId: 'build',
              n: 1,
              state: 'stuck',
              by: { agentId: 'claude-code', model: 'claude-sonnet-4-6', effort: 'medium' },
              pickedBy: { kind: 'task_pin' },
              reason: null,
              sessionId: 'sess-build-1',
              branch: 'task/live-tasks',
              queuedAt: 1_700_000_041_000,
              startedAt: 1_700_000_042_000,
              endedAt: null,
              outcome: null,
              note: null,
              document: null,
              sentBack: null,
              stuck: { reason: 'no_report', detail: 'Agent stopped without reporting' },
              asking: false,
              merge: null,
            })
            task.needs = [
              {
                kind: 'stuck',
                stepId: 'build',
                roundId: 'round-build-1',
                reason: 'no_report',
                detail: 'Agent stopped without reporting',
              },
            ]
            task.needKinds = ['stuck']
            task.error = true
            task.updatedAt += 1000
            return task
          }
          case 'tasks.answer': {
            const task = store.get(params.taskId)
            const r = task.rounds.find((x) => x.id === params.roundId)
            r.state = 'done'
            r.outcome = params.outcome
            r.note = params.note ?? null
            task.needs = []
            task.needKinds = []
            task.needsYou = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.retry': {
            const task = store.get(params.taskId)
            const r = task.rounds.findLast((x) => x.stepId === params.stepId)
            r.state = 'working'
            r.stuck = null
            task.steps[2].state = 'running'
            task.needs = []
            task.needKinds = []
            task.error = false
            task.needsYou = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.pin': {
            const task = store.get(params.taskId)
            if (params.pick) task.pins[params.stepId] = params.pick
            else delete task.pins[params.stepId]
            task.updatedAt += 1000
            return task
          }
          case 'tasks.note': {
            const task = store.get(params.taskId)
            task.notes.push({ at: 1_700_000_050_000, text: params.text })
            task.updatedAt += 1000
            return task
          }
          case 'tasks.update': {
            const task = store.get(params.taskId)
            if (params.title !== undefined) task.title = params.title
            if (params.pinned !== undefined)
              task.pinnedAt = params.pinned ? 1_700_000_055_000 : null
            if (params.archived !== undefined)
              task.archivedAt = params.archived ? 1_700_000_056_000 : null
            if (params.unread !== undefined) task.unread = params.unread
            if (params.permissionMode !== undefined) {
              task.permission = { level: params.permissionMode, mode: params.permissionMode }
            }
            task.updatedAt += 1000
            return task
          }
          case 'tasks.cancel': {
            const task = store.get(params.taskId)
            task.status = 'cancelled'
            task.running = false
            task.needsYou = false
            task.needs = []
            task.needKinds = []
            task.endedAt = 1_700_000_060_000
            task.updatedAt += 1000
            return task
          }
          case 'tasks.delete': {
            store.delete(params.taskId)
            return undefined
          }
          case 'tasks.runLocal': {
            const task = store.get(params.taskId)
            task.needs = []
            task.needsYou = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.extendSendBackLimit': {
            const task = store.get(params.taskId)
            task.needs = []
            task.error = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.extendCircuitBreaker': {
            const task = store.get(params.taskId)
            if (task.circuitBreaker) {
              task.circuitBreaker.tripped = null
              if (params.unlimited) {
                task.circuitBreaker.maxRounds = null
                task.circuitBreaker.maxDurationMinutes = null
              } else if (params.addRounds) {
                task.circuitBreaker.maxRounds =
                  (task.circuitBreaker.maxRounds ?? 0) + params.addRounds
              } else if (params.addDurationMinutes) {
                task.circuitBreaker.maxDurationMinutes =
                  (task.circuitBreaker.maxDurationMinutes ?? 0) + params.addDurationMinutes
              }
            }
            task.needs = task.needs.filter((n) => n.kind !== 'circuit_breaker')
            task.updatedAt += 1000
            return task
          }
          case 'tasks.ignorePlanLimits': {
            const task = store.get(params.taskId)
            task.needs = []
            task.needsYou = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.setAutoPool': {
            const task = store.get(params.taskId)
            task.autoPool = params.pool
            task.updatedAt += 1000
            return task
          }
          case 'tasks.allowSharedReview': {
            const task = store.get(params.taskId)
            task.needs = []
            task.needsYou = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.publishWorkflow': {
            return undefined
          }
          case 'tasks.checkRoles': {
            return {
              missing: [
                {
                  role: 'qa-reviewer',
                  steps: [{ id: 'plan', hostId: null, host: null }],
                  roles: [{ ref: 'reviewer', title: 'Reviewer' }],
                  sameNameAgent: null,
                },
              ],
              unchecked: [],
            }
          }
          case 'tasks.completeStep': {
            const task = store.get(params.taskId)
            const r = task.rounds.find((x) => x.id === params.roundId)
            r.state = 'done'
            r.outcome = params.outcome
            r.note = params.note ?? null
            task.steps[2].state = 'done'
            task.status = 'done'
            task.running = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.retriggerStep': {
            const task = store.get(params.taskId)
            task.status = 'running'
            task.running = true
            task.rounds.push({
              ...task.rounds[0],
              id: 'round-retriggered-2',
              stepId: params.stepId,
              n: 2,
              state: 'working',
              note: params.text ?? null,
            })
            task.updatedAt += 1000
            return task
          }
          case 'tasks.clearAsking': {
            const task = store.get(params.taskId)
            const r = task.rounds.find((x) => x.id === params.roundId)
            r.asking = false
            r.awaitingUser = false
            delete r.question
            for (const step of task.steps) {
              if (step.id === r.stepId) delete step.question
            }
            task.needs = task.needs.filter((n) => n.kind !== 'asking')
            task.needKinds = task.needKinds.filter((k) => k !== 'asking' && k !== 'question')
            task.needsYou = task.needs.length > 0
            task.updatedAt += 1000
            return task
          }
          case 'tasks.reopenRound': {
            const task = store.get(params.taskId)
            const r = task.rounds.find((x) => x.id === params.roundId)
            r.state = 'working'
            r.stuck = null
            task.needs = []
            task.error = false
            task.updatedAt += 1000
            return task
          }
          case 'tasks.sessions': {
            return [
              {
                id: 'sess-plan-1',
                agentId: 'codex',
                projectPath: `/secret/${SECRET}/repo`,
                title: '01 Plan · Draft architecture',
                status: 'ready',
                permissionCount: 0,
                updatedAt: 1_700_000_015_000,
                task: { taskId: params.taskId, stepId: 'plan', roundId: 'round-plan-1' },
                error: `raw error ${SECRET}`,
              },
              {
                id: 'sess-fake-9',
                agentId: 'fake-agent',
                projectPath: `/secret/${SECRET}/repo`,
                title: 'Fake session must drop',
                status: 'ready',
                permissionCount: 0,
                updatedAt: 1_700_000_016_000,
              },
            ]
          }
          case 'sessions.snapshot': {
            const isArchived = params.sessionId === 'sess-archived-hist'
            return {
              session: {
                id: params.sessionId,
                title: isArchived ? '01 Plan · Archived history' : '02 Build · Embedded step chat',
                status: isArchived ? 'ready' : 'working',
                archivedAt: isArchived ? 1_700_000_050_000 : null,
              },
              entries: [
                {
                  kind: 'user',
                  id: 'u-1',
                  kettu: true,
                  content: [{ type: 'text', text: 'Implement step feature.' }],
                  at: 1_700_000_020_000,
                },
                {
                  kind: 'agent',
                  id: 'a-1',
                  markdown: 'Working on implementation now.',
                  attachments: [],
                  streaming: false,
                  at: 1_700_000_021_000,
                },
                {
                  kind: 'tool',
                  id: 't-1',
                  title: 'edit_file',
                  status: 'done',
                },
              ],
              seq: 3,
              older: null,
              plan: null,
            }
          }
          case 'sessions.prompt': {
            return undefined
          }
          case 'sessions.cancel': {
            return undefined
          }
          case 'workflows.list': {
            return [...workflowLibrary]
          }
          case 'tasks.saveWorkflow': {
            const task = store.get(params.taskId)
            assert.ok(task)
            const entry = {
              id: `wf-saved-${params.taskId}`,
              name: task.workflowName,
              approval: saveApprovalOverride ?? 'approved',
              enabled: true,
              workflow: task.workflow,
              hash: task.workflowHash,
              source: 'agent',
              file: `/secret/${SECRET}/wf.yaml`,
              problems: [],
              token: SECRET,
            }
            if (!omitVerifyReadback) {
              workflowLibrary.push(entry)
            }
            return entry
          }
          default:
            throw new Error(`Unexpected host call: ${method}`)
        }
      },
    },
  }

  const service = new TasksService(ctx)

  // 1. List projects summaries safely, filters fake-agent, strips secrets & worktreePath.
  const listed = await service.handle(0, 1, { action: 'list' })
  assert.equal(listed.action, 'list')
  assert.equal(listed.tasks.length, 1)
  assert.equal(listed.tasks[0].id, 'task-101')
  assert.equal(listed.tasks[0].projectName, 'demo-repo')
  assert.equal(listed.tasks[0].stepTotal, 3)
  assert.ok(!JSON.stringify(listed).includes(SECRET))

  // 2. Get projects TaskView with localized labels, strips credentialed URLs & raw paths.
  locale = 'zh-CN'
  const detail = await service.handle(0, 2, { action: 'get', taskId: 'task-101' })
  assert.equal(detail.action, 'get')
  assert.equal(detail.task.workflowName, '功能交付')
  assert.equal(detail.task.workflowSteps[0].name, '方案设计')
  assert.equal(detail.task.workflowSteps[1].outcomes[0].label, '继续执行')
  assert.equal(detail.task.deliverables.length, 4) // credentialed URL dropped
  assert.equal(detail.task.pins.build.agentId, 'claude-code')
  assert.equal('permissionMode' in detail.task.pins.build, false)
  assert.ok(!JSON.stringify(detail).includes(SECRET))

  // 3. Review validation: send-back requires non-empty note; stale roundId or wrong stepId rejected.
  await assert.rejects(
    () =>
      service.handle(0, 3, {
        action: 'review',
        taskId: 'task-101',
        stepId: 'plan',
        roundId: 'round-plan-1',
        approve: false,
        note: '   ',
      }),
    { name: 'PreviewError', code: 'empty_text' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 4, {
        action: 'review',
        taskId: 'task-101',
        stepId: 'plan',
        roundId: 'round-stale',
        approve: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'review',
        taskId: 'task-101',
        stepId: 'build',
        roundId: 'round-plan-1',
        approve: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Approve advances to human `confirm` step.
  const reviewed = await service.handle(0, 6, {
    action: 'review',
    taskId: 'task-101',
    stepId: 'plan',
    roundId: 'round-plan-1',
    approve: true,
  })
  assert.equal(reviewed.task.needs[0].kind, 'person')
  assert.equal(reviewed.task.needs[0].roundId, 'round-confirm-1')

  // 4. triggerInput validation: rejects empty required input, invalid choice, invalid outcome, stale round.
  await assert.rejects(
    () =>
      service.handle(0, 7, {
        action: 'triggerInput',
        taskId: 'task-101',
        stepId: 'confirm',
        roundId: 'round-confirm-1',
        outcome: 'proceed',
      }),
    { name: 'PreviewError', code: 'empty_text' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 8, {
        action: 'triggerInput',
        taskId: 'task-101',
        stepId: 'confirm',
        roundId: 'round-confirm-1',
        choice: 'Not in choices',
        outcome: 'proceed',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 9, {
        action: 'triggerInput',
        taskId: 'task-101',
        stepId: 'confirm',
        roundId: 'round-plan-1',
        text: 'Go ahead',
        outcome: 'proceed',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  const triggered = await service.handle(0, 10, {
    action: 'triggerInput',
    taskId: 'task-101',
    stepId: 'confirm',
    roundId: 'round-confirm-1',
    choice: 'Add tests first',
    text: 'Cover stale round guards.',
    outcome: 'proceed',
  })
  assert.equal(triggered.task.needs[0].kind, 'stuck')
  assert.equal(triggered.task.needs[0].roundId, 'round-build-1')

  // 4b. Direct `answer` action and circuit breaker guard.
  const answerTask = makeTaskView({
    id: 'task-answer',
    rounds: [
      {
        id: 'round-ans-1',
        stepId: 'confirm',
        n: 1,
        state: 'person',
        by: null,
        pickedBy: { kind: 'person' },
        reason: null,
        sessionId: null,
        branch: null,
        queuedAt: 1_700_000_030_000,
        startedAt: null,
        endedAt: null,
        outcome: null,
        note: null,
        document: null,
        sentBack: null,
        stuck: null,
        asking: false,
        merge: null,
      },
    ],
    needs: [{ kind: 'person', stepId: 'confirm', roundId: 'round-ans-1' }],
  })
  store.set('task-answer', answerTask)
  await service.handle(0, 101, { action: 'get', taskId: 'task-answer' })
  const answered = await service.handle(0, 102, {
    action: 'answer',
    taskId: 'task-answer',
    stepId: 'confirm',
    roundId: 'round-ans-1',
    outcome: 'revise',
    note: 'Tighten error copy.',
  })
  assert.equal(answered.action, 'answer')
  assert.equal(answered.task.needs.length, 0)

  const breakerTask = makeTaskView({
    id: 'task-breaker',
    circuitBreaker: {
      maxRounds: 5,
      maxDurationMinutes: null,
      tripped: {
        kind: 'max_rounds',
        at: 1_700_000_040_000,
        rounds: 5,
        elapsedMs: 60_000,
        limit: 5,
      },
      pausedMs: 0,
    },
  })
  store.set('task-breaker', breakerTask)
  await service.handle(0, 103, { action: 'get', taskId: 'task-breaker' })
  await assert.rejects(
    () =>
      service.handle(0, 104, {
        action: 'review',
        taskId: 'task-breaker',
        stepId: 'plan',
        roundId: 'round-plan-1',
        approve: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 5. Retry requires bound roundId on stuck step and blocks send_back_limit bypass.
  await assert.rejects(
    () =>
      service.handle(0, 11, {
        action: 'retry',
        taskId: 'task-101',
        stepId: 'build',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'retry',
        taskId: 'task-101',
        stepId: 'build',
        roundId: 'round-wrong',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const retried = await service.handle(0, 13, {
    action: 'retry',
    taskId: 'task-101',
    stepId: 'build',
    roundId: 'round-build-1',
    note: 'Please submit report when done.',
  })
  assert.equal(retried.task.error, false)
  assert.equal(retried.task.needs.length, 0)

  // 5b. Send-back limit stuck supports extendSendBackLimit directly.
  const limitTask = makeTaskView({
    id: 'task-limit',
    rounds: [
      {
        ...makeTaskView().rounds[0],
        id: 'round-lim-1',
        state: 'stuck',
        stuck: { reason: 'send_back_limit', detail: 'Limit reached' },
      },
    ],
    needs: [
      {
        kind: 'stuck',
        stepId: 'plan',
        roundId: 'round-lim-1',
        reason: 'send_back_limit',
        detail: 'Limit reached',
      },
    ],
  })
  store.set('task-limit', limitTask)
  await service.handle(0, 14, { action: 'get', taskId: 'task-limit' })
  const extendedLimit = await service.handle(0, 15, {
    action: 'extendSendBackLimit',
    taskId: 'task-limit',
    stepId: 'plan',
  })
  assert.equal(extendedLimit.action, 'extendSendBackLimit')
  assert.equal(extendedLimit.task.needs.length, 0)

  // 6. Pin enforces agent step only, validates permissionMode values, allows pin & clear.
  await assert.rejects(
    () =>
      service.handle(0, 16, {
        action: 'pin',
        taskId: 'task-101',
        stepId: 'confirm',
        pick: { agentId: 'codex' },
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'pin',
        taskId: 'task-101',
        stepId: 'build',
        pick: { agentId: 'codex', permissionMode: 'full_access' },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 18, {
        action: 'pin',
        taskId: 'task-101',
        stepId: 'build',
        pick: { agentId: 'fake-agent' },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const pinned = await service.handle(0, 19, {
    action: 'pin',
    taskId: 'task-101',
    stepId: 'build',
    pick: { agentId: 'codex', model: 'gpt-5.4', effort: 'high' },
  })
  assert.equal(pinned.task.pins.build.agentId, 'codex')
  assert.equal(pinned.task.pins.build.model, 'gpt-5.4')
  const unpinned = await service.handle(0, 20, {
    action: 'pin',
    taskId: 'task-101',
    stepId: 'build',
    pick: null,
  })
  assert.equal(unpinned.task.pins.build, undefined)

  // 7. Update validates upstream fields (title, pinned, archived, unread, permissionMode).
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'update',
        taskId: 'task-101',
        permissionMode: 'full_access',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const updated = await service.handle(0, 22, {
    action: 'update',
    taskId: 'task-101',
    title: 'Renamed task title',
    pinned: true,
    unread: false,
    permissionMode: 'accept-edits',
  })
  assert.equal(updated.task.title, 'Renamed task title')
  assert.equal(updated.task.pinned, true)
  assert.equal(updated.task.unread, false)
  assert.equal(updated.task.permissionLevel, 'accept-edits')

  const noted = await service.handle(0, 23, {
    action: 'note',
    taskId: 'task-101',
    text: 'Keep API surface small.',
  })
  assert.equal(noted.task.notes.length, 2)

  // 8. Cancel requires explicit confirmation and cannot cancel an ended task.
  await assert.rejects(
    () => service.handle(0, 24, { action: 'cancel', taskId: 'task-101', confirmed: false }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  const cancelled = await service.handle(0, 25, {
    action: 'cancel',
    taskId: 'task-101',
    confirmed: true,
  })
  assert.equal(cancelled.task.status, 'cancelled')
  await assert.rejects(
    () => service.handle(0, 26, { action: 'cancel', taskId: 'task-101', confirmed: true }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 8a. Delete requires explicit confirmation (matches upstream DeleteTaskDialog) and ended status.
  await assert.rejects(() => service.handle(0, 261, { action: 'delete', taskId: 'task-101' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () => service.handle(0, 262, { action: 'delete', taskId: 'task-breaker', confirmed: true }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const deletedTask = await service.handle(0, 263, {
    action: 'delete',
    taskId: 'task-101',
    confirmed: true,
  })
  assert.equal(deletedTask.action, 'delete')
  assert.equal(deletedTask.taskId, 'task-101')

  // 8a2. Circuit breaker extension, runLocal, ignorePlanLimits, setAutoPool, allowSharedReview, checkRoles.
  const extendedBreaker = await service.handle(0, 264, {
    action: 'extendCircuitBreaker',
    taskId: 'task-breaker',
    addRounds: 5,
    note: 'Allow five more rounds.',
  })
  assert.equal(extendedBreaker.action, 'extendCircuitBreaker')
  assert.equal(extendedBreaker.task.circuitBreakerTripped, false)
  assert.equal(extendedBreaker.task.circuitBreaker.maxRounds, 10)

  const localRes = await service.handle(0, 265, {
    action: 'runLocal',
    taskId: 'task-breaker',
    stepId: 'plan',
  })
  assert.equal(localRes.action, 'runLocal')

  const ignoredLimits = await service.handle(0, 266, {
    action: 'ignorePlanLimits',
    taskId: 'task-breaker',
    stepId: 'plan',
    note: 'Proceed despite limit.',
  })
  assert.equal(ignoredLimits.action, 'ignorePlanLimits')

  const poolRes = await service.handle(0, 267, {
    action: 'setAutoPool',
    taskId: 'task-breaker',
    pool: [{ agentId: 'codex', model: 'gpt-5.4' }],
  })
  assert.equal(poolRes.action, 'setAutoPool')
  assert.equal(poolRes.task.autoPool.length, 1)

  const sharedReview = await service.handle(0, 268, {
    action: 'allowSharedReview',
    taskId: 'task-breaker',
    stepId: 'plan',
  })
  assert.equal(sharedReview.action, 'allowSharedReview')

  const roleCheckRes = await service.handle(0, 269, {
    action: 'checkRoles',
    workflowId: 'wf-delivery',
  })
  assert.equal(roleCheckRes.action, 'checkRoles')
  assert.equal(roleCheckRes.missing[0].role, 'qa-reviewer')

  // 8b. Recovery, manual collab completion, retrigger, linked sessions, and blocked auto-approve.
  const collabWf = makeWorkflow()
  collabWf.steps[2].mode = 'collab'
  collabWf.steps[2].interactive = true
  const recoveryTask = makeTaskView({
    id: 'task-recovery',
    workflow: collabWf,
    rounds: [
      {
        ...makeTaskView().rounds[0],
        id: 'round-ask-1',
        stepId: 'build',
        n: 1,
        state: 'working',
        asking: true,
        sessionId: 'sess-build-ask',
      },
    ],
    needs: [
      {
        kind: 'asking',
        stepId: 'build',
        roundId: 'round-ask-1',
        sessionId: 'sess-build-ask',
      },
    ],
  })
  store.set('task-recovery', recoveryTask)
  await service.handle(0, 201, { action: 'get', taskId: 'task-recovery' })

  // Embedded step session read/prompt/cancel enforce task round ownership.
  await assert.rejects(
    () =>
      service.handle(0, 2011, {
        action: 'readStepSession',
        taskId: 'task-recovery',
        sessionId: 'sess-other-task',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  const stepSnap = await service.handle(0, 2012, {
    action: 'readStepSession',
    taskId: 'task-recovery',
    sessionId: 'sess-build-ask',
  })
  assert.equal(stepSnap.action, 'readStepSession')
  assert.equal(stepSnap.sessionId, 'sess-build-ask')
  assert.equal(stepSnap.status, 'working')
  assert.equal(stepSnap.entries.length, 3)
  assert.equal(stepSnap.entries[0].role, 'kettu')
  assert.equal(stepSnap.entries[1].role, 'assistant')
  assert.equal(stepSnap.entries[2].role, 'tool')

  const promptedSnap = await service.handle(0, 2013, {
    action: 'promptStepSession',
    taskId: 'task-recovery',
    sessionId: 'sess-build-ask',
    text: 'Please also cover edge cases.',
  })
  assert.equal(promptedSnap.action, 'promptStepSession')
  assert.ok(
    calls.some(
      ([m, p]) =>
        m === 'sessions.prompt' &&
        p?.sessionId === 'sess-build-ask' &&
        p?.content?.[0]?.text === 'Please also cover edge cases.',
    ),
  )

  const cancelledStepSess = await service.handle(0, 2014, {
    action: 'cancelStepSession',
    taskId: 'task-recovery',
    sessionId: 'sess-build-ask',
  })
  assert.equal(cancelledStepSess.action, 'cancelStepSession')
  assert.ok(calls.some(([m, p]) => m === 'sessions.cancel' && p?.sessionId === 'sess-build-ask'))

  // Archived step session is browsable read-only without unarchiving, and rejects writes.
  const archivedTask = makeTaskView({
    id: 'task-archived-step',
    rounds: [
      {
        ...makeTaskView().rounds[0],
        id: 'round-arch-1',
        stepId: 'plan',
        n: 1,
        state: 'done',
        sessionId: 'sess-archived-hist',
      },
    ],
  })
  store.set('task-archived-step', archivedTask)
  await service.handle(0, 2015, { action: 'get', taskId: 'task-archived-step' })
  const archivedSnap = await service.handle(0, 2016, {
    action: 'readStepSession',
    taskId: 'task-archived-step',
    sessionId: 'sess-archived-hist',
  })
  assert.equal(archivedSnap.archived, true)
  assert.equal(archivedSnap.entries.length, 3)

  // Archiving and restoring a task via tasks.update projects archived + archivedAt accurately.
  const archUpdated = await service.handle(0, 20161, {
    action: 'update',
    taskId: 'task-archived-step',
    archived: true,
  })
  assert.equal(archUpdated.task.archived, true)
  assert.equal(typeof archUpdated.task.archivedAt, 'number')
  const restoredUpdated = await service.handle(0, 20162, {
    action: 'update',
    taskId: 'task-archived-step',
    archived: false,
  })
  assert.equal(restoredUpdated.task.archived, false)
  assert.equal(restoredUpdated.task.archivedAt, undefined)
  await assert.rejects(
    () =>
      service.handle(0, 2017, {
        action: 'promptStepSession',
        taskId: 'task-archived-step',
        sessionId: 'sess-archived-hist',
        text: 'Must not write to archived history',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 2018, {
        action: 'cancelStepSession',
        taskId: 'task-archived-step',
        sessionId: 'sess-archived-hist',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // clearAsking requires confirmation and exact bound roundId.
  await assert.rejects(
    () =>
      service.handle(0, 202, {
        action: 'clearAsking',
        taskId: 'task-recovery',
        stepId: 'build',
        roundId: 'round-ask-1',
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 203, {
        action: 'clearAsking',
        taskId: 'task-recovery',
        stepId: 'build',
        roundId: 'round-stale',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const cleared = await service.handle(0, 204, {
    action: 'clearAsking',
    taskId: 'task-recovery',
    stepId: 'build',
    roundId: 'round-ask-1',
  })
  assert.equal(cleared.action, 'clearAsking')
  assert.equal(cleared.task.needs.length, 0)

  // reopenRound enforces round binding and send_back_limit restriction without extra confirm.
  const limitReopenTask = makeTaskView({
    id: 'task-limit-reopen',
    rounds: [
      {
        ...makeTaskView().rounds[0],
        id: 'round-lim-2',
        state: 'stuck',
        stuck: { reason: 'send_back_limit', detail: 'Limit reached' },
      },
    ],
    needs: [
      {
        kind: 'stuck',
        stepId: 'plan',
        roundId: 'round-lim-2',
        reason: 'send_back_limit',
        detail: 'Limit reached',
      },
    ],
  })
  store.set('task-limit-reopen', limitReopenTask)
  await service.handle(0, 2041, { action: 'get', taskId: 'task-limit-reopen' })
  await assert.rejects(
    () =>
      service.handle(0, 205, {
        action: 'reopenRound',
        taskId: 'task-limit-reopen',
        stepId: 'plan',
        roundId: 'round-lim-2',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  const reopened = await service.handle(0, 206, {
    action: 'reopenRound',
    taskId: 'task-recovery',
    stepId: 'build',
    roundId: 'round-ask-1',
    note: 'Resume final verification.',
  })
  assert.equal(reopened.action, 'reopenRound')

  // completeStep only runs on live collab steps directly without extra confirmation.
  await assert.rejects(
    () =>
      service.handle(0, 207, {
        action: 'completeStep',
        taskId: 'task-recovery',
        stepId: 'plan',
        roundId: 'round-ask-1',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const completed = await service.handle(0, 208, {
    action: 'completeStep',
    taskId: 'task-recovery',
    stepId: 'build',
    roundId: 'round-ask-1',
    note: 'Collab finished.',
  })
  assert.equal(completed.action, 'completeStep')
  assert.equal(completed.task.status, 'done')

  // retriggerStep runs directly without extra confirmation; still validates expectedRoundId & non-empty text.
  await assert.rejects(
    () =>
      service.handle(0, 209, {
        action: 'retriggerStep',
        taskId: 'task-recovery',
        stepId: 'build',
        expectedRoundId: 'round-wrong',
        text: 'Try again with new spec.',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 210, {
        action: 'retriggerStep',
        taskId: 'task-recovery',
        stepId: 'build',
        expectedRoundId: 'round-ask-1',
        text: '   ',
      }),
    { name: 'PreviewError', code: 'empty_text' },
  )
  const retriggered = await service.handle(0, 211, {
    action: 'retriggerStep',
    taskId: 'task-recovery',
    stepId: 'build',
    expectedRoundId: 'round-ask-1',
    text: 'Re-run build with stricter check.',
  })
  assert.equal(retriggered.action, 'retriggerStep')
  assert.equal(retriggered.task.status, 'running')

  // Linked sessions project safely and drop fake-agent and raw secrets.
  const linked = await service.handle(0, 212, { action: 'sessions', taskId: 'task-recovery' })
  assert.equal(linked.action, 'sessions')
  assert.equal(linked.sessions.length, 1)
  assert.equal(linked.sessions[0].id, 'sess-plan-1')
  assert.equal(linked.sessions[0].stepId, 'plan')
  assert.ok(!JSON.stringify(linked).includes(SECRET))

  // 8c. saveWorkflow: real eligibility, confirmation, drift protection, read-back verify, duplicate guard.
  const draftTask = makeTaskView({
    id: 'task-draft-done',
    status: 'done',
    running: false,
    needsYou: false,
    needs: [],
    needKinds: [],
    workflowId: 'draft:abcdefgh2345',
    workflowHash: DRAFT_HASH,
  })
  store.set('task-draft-done', draftTask)

  // Non-eligible running or non-draft task cannot saveWorkflow.
  await assert.rejects(
    () =>
      service.handle(0, 213, {
        action: 'saveWorkflow',
        taskId: 'task-recovery',
        expectedWorkflowHash: DRAFT_HASH,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  const draftDetail = await service.handle(0, 214, { action: 'get', taskId: 'task-draft-done' })
  assert.equal(draftDetail.task.saveWorkflow.eligible, true)
  assert.equal(draftDetail.task.saveWorkflow.workflowHash, DRAFT_HASH)
  assert.equal(draftDetail.task.saveWorkflow.saved, undefined)

  // Missing confirmation or malformed hash rejected.
  await assert.rejects(
    () =>
      service.handle(0, 215, {
        action: 'saveWorkflow',
        taskId: 'task-draft-done',
        expectedWorkflowHash: DRAFT_HASH,
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 216, {
        action: 'saveWorkflow',
        taskId: 'task-draft-done',
        expectedWorkflowHash: 'not-a-sha256',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Hash drift on host re-read blocks save without invoking tasks.saveWorkflow.
  const callsBeforeDrift = calls.filter(([m]) => m === 'tasks.saveWorkflow').length
  draftTask.workflowHash = DRIFT_HASH
  await assert.rejects(
    () =>
      service.handle(0, 217, {
        action: 'saveWorkflow',
        taskId: 'task-draft-done',
        expectedWorkflowHash: DRAFT_HASH,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.filter(([m]) => m === 'tasks.saveWorkflow').length, callsBeforeDrift)

  // Refresh with real hash, save succeeds directly without extra confirmed requirement, passes workflows.list read-back.
  draftTask.workflowHash = DRAFT_HASH
  await service.handle(0, 218, { action: 'get', taskId: 'task-draft-done' })
  const savedWf = await service.handle(0, 219, {
    action: 'saveWorkflow',
    taskId: 'task-draft-done',
    expectedWorkflowHash: DRAFT_HASH,
  })
  assert.equal(savedWf.action, 'saveWorkflow')
  assert.equal(savedWf.workflow.id, 'wf-saved-task-draft-done')
  assert.equal(savedWf.workflow.hash, DRAFT_HASH)
  assert.equal(savedWf.workflow.usable, true)
  assert.equal(savedWf.task.saveWorkflow.saved.id, 'wf-saved-task-draft-done')
  assert.equal(savedWf.task.saveWorkflow.saved.usable, true)
  assert.ok(!JSON.stringify(savedWf).includes(SECRET))
  assert.equal(
    calls.some(([m]) => m === 'tasks.start' || m === 'tasks.publishWorkflow'),
    false,
  )

  // publishWorkflow invokes tasks.publishWorkflow on eligible completed task.
  const publishedWf = await service.handle(0, 2191, {
    action: 'publishWorkflow',
    taskId: 'task-draft-done',
  })
  assert.equal(publishedWf.action, 'publishWorkflow')
  assert.equal(publishedWf.taskId, 'task-draft-done')

  // Duplicate save rejected via local cache AND after workflows.changed cache clear via host library check.
  await assert.rejects(
    () =>
      service.handle(0, 220, {
        action: 'saveWorkflow',
        taskId: 'task-draft-done',
        expectedWorkflowHash: DRAFT_HASH,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  service.receive({ type: 'workflows.changed' })
  await assert.rejects(
    () =>
      service.handle(0, 221, {
        action: 'saveWorkflow',
        taskId: 'task-draft-done',
        expectedWorkflowHash: DRAFT_HASH,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Missing entry on read-back verification fails explicitly (never fakes success).
  const unverifiedTask = makeTaskView({
    id: 'task-draft-unverified',
    status: 'done',
    running: false,
    needsYou: false,
    needs: [],
    needKinds: [],
    workflowId: 'draft:zyxwvuts7654',
    workflowHash: MISSING_VERIFY_HASH,
  })
  store.set('task-draft-unverified', unverifiedTask)
  await service.handle(0, 222, { action: 'get', taskId: 'task-draft-unverified' })
  omitVerifyReadback = true
  await assert.rejects(
    () =>
      service.handle(0, 223, {
        action: 'saveWorkflow',
        taskId: 'task-draft-unverified',
        expectedWorkflowHash: MISSING_VERIFY_HASH,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  omitVerifyReadback = false

  // Saved-but-unapproved read-back surfaces usable=false explicitly (never fakes approved/usable).
  const unapprovedTask = makeTaskView({
    id: 'task-draft-pending',
    status: 'done',
    running: false,
    needsYou: false,
    needs: [],
    needKinds: [],
    workflowId: 'draft:mnopqrst2345',
    workflowHash: UNAPPROVED_HASH,
  })
  store.set('task-draft-pending', unapprovedTask)
  await service.handle(0, 224, { action: 'get', taskId: 'task-draft-pending' })
  saveApprovalOverride = 'pending'
  const savedPending = await service.handle(0, 225, {
    action: 'saveWorkflow',
    taskId: 'task-draft-pending',
    expectedWorkflowHash: UNAPPROVED_HASH,
    confirmed: true,
  })
  saveApprovalOverride = null
  assert.equal(savedPending.workflow.approval, 'pending')
  assert.equal(savedPending.workflow.usable, false)
  assert.equal(savedPending.task.saveWorkflow.saved.usable, false)

  // Uninspectable workflow (zero steps) is blocked from saving.
  const emptyStepsWf = makeWorkflow()
  emptyStepsWf.steps = []
  const uninspectableTask = makeTaskView({
    id: 'task-draft-empty-steps',
    status: 'done',
    running: false,
    needsYou: false,
    needs: [],
    needKinds: [],
    workflowId: 'draft:qrstuvwx2345',
    workflowHash: EMPTY_STEPS_HASH,
    workflow: emptyStepsWf,
    steps: [],
  })
  store.set('task-draft-empty-steps', uninspectableTask)
  const emptyDetail = await service.handle(0, 226, {
    action: 'get',
    taskId: 'task-draft-empty-steps',
  })
  assert.equal(emptyDetail.task.saveWorkflow.eligible, false)
  await assert.rejects(
    () =>
      service.handle(0, 227, {
        action: 'saveWorkflow',
        taskId: 'task-draft-empty-steps',
        expectedWorkflowHash: EMPTY_STEPS_HASH,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 8b. Interactive workflow questions project sanitized question across summary, round, and need.
  const longQuestion = `Line 1: Which DB engine?\n${'x'.repeat(2100)}`
  const questionTask = makeTaskView({
    id: 'task-question',
    title: 'Interactive question workflow',
    needsYou: true,
    needKinds: ['question'],
    steps: [
      {
        id: 'plan',
        name: 'Plan',
        mode: 'collab',
        state: 'needs_you',
        question: '  Should we target SQLite\nor PostgreSQL?  ',
        rounds: 1,
        agentId: 'codex',
        sessionId: 'sess-q-1',
        startedAt: 1_700_000_010_000,
        endedAt: null,
      },
      {
        id: 'confirm',
        name: 'Confirm',
        mode: 'input',
        state: 'not_reached',
        question: 'bad\x00control',
        rounds: 0,
        agentId: null,
        sessionId: null,
        startedAt: null,
        endedAt: null,
      },
      {
        id: 'build',
        name: 'Build',
        mode: 'auto',
        state: 'not_reached',
        question: '   ',
        rounds: 0,
        agentId: null,
        sessionId: null,
        startedAt: null,
        endedAt: null,
      },
    ],
    rounds: [
      {
        id: 'round-q-1',
        stepId: 'plan',
        n: 1,
        state: 'working',
        by: { agentId: 'codex', model: 'gpt-5.4', effort: 'high' },
        pickedBy: { kind: 'first' },
        reason: null,
        sessionId: 'sess-q-1',
        branch: 'task/live-tasks',
        queuedAt: 1_700_000_005_000,
        startedAt: 1_700_000_010_000,
        endedAt: null,
        outcome: null,
        note: null,
        document: null,
        sentBack: null,
        stuck: null,
        asking: true,
        awaitingUser: true,
        question: longQuestion,
        merge: null,
      },
    ],
    needs: [
      {
        kind: 'asking',
        stepId: 'plan',
        roundId: 'round-q-1',
        sessionId: 'sess-q-1',
        question: '  Should we target SQLite\nor PostgreSQL?  ',
      },
    ],
  })
  store.set('task-question', questionTask)

  const listedWithQuestion = await service.handle(0, 228, { action: 'list' })
  const qSummary = listedWithQuestion.tasks.find((t) => t.id === 'task-question')
  assert.ok(qSummary)
  assert.deepEqual(qSummary.needKinds, ['question'])
  assert.equal(qSummary.steps[0].question, 'Should we target SQLite\nor PostgreSQL?')
  assert.equal('question' in qSummary.steps[1], false)
  assert.equal('question' in qSummary.steps[2], false)

  const qDetail = await service.handle(0, 229, { action: 'get', taskId: 'task-question' })
  assert.deepEqual(qDetail.task.needKinds, ['question'])
  assert.equal(qDetail.task.steps[0].question, 'Should we target SQLite\nor PostgreSQL?')
  assert.equal(qDetail.task.rounds[0].asking, true)
  assert.equal(qDetail.task.rounds[0].awaitingUser, true)
  assert.equal(qDetail.task.rounds[0].question.length, 2000)
  assert.ok(qDetail.task.rounds[0].question.startsWith('Line 1: Which DB engine?\n'))
  assert.ok(qDetail.task.rounds[0].question.endsWith('…'))
  assert.equal(qDetail.task.needs[0].kind, 'asking')
  assert.equal(qDetail.task.needs[0].question, 'Should we target SQLite\nor PostgreSQL?')

  const qCleared = await service.handle(0, 230, {
    action: 'clearAsking',
    taskId: 'task-question',
    stepId: 'plan',
    roundId: 'round-q-1',
  })
  assert.equal(qCleared.task.rounds[0].asking, false)
  assert.equal(qCleared.task.rounds[0].awaitingUser, false)
  assert.equal('question' in qCleared.task.rounds[0], false)
  assert.equal(qCleared.task.needs.length, 0)
  assert.deepEqual(qCleared.task.needKinds, [])
  store.delete('task-question')

  // 9. Host failures never return empty list and never leak secrets.
  failList = true
  await assert.rejects(
    () => service.handle(0, 27, { action: 'list' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failList = false

  // 10. Push events project cleanly, strip secrets, evict on removal, stop after close.
  emitted.length = 0
  service.receive({ type: 'task.changed', task: makeTaskView({ id: 'task-push-1' }) })
  service.receive({ type: 'task.removed', taskId: 'task-push-1' })
  assert.equal(emitted.length, 2)
  assert.equal(emitted[0].id, 0)
  assert.equal(emitted[0].data.event, 'changed')
  assert.equal(emitted[0].data.task.id, 'task-push-1')
  assert.ok(!JSON.stringify(emitted[0]).includes(SECRET))
  assert.equal(emitted[1].data.event, 'removed')
  assert.equal(emitted[1].data.taskId, 'task-push-1')

  await service.close()
  emitted.length = 0
  service.receive({ type: 'task.changed', task: makeTaskView({ id: 'task-after-close' }) })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 28, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

async function verifyAuthorizedProjectProjection(TasksService, ProjectDirectory) {
  const repoA = path.resolve('work', 'same-name')
  const repoB = path.resolve('other', 'same-name')
  const archivedRepo = path.resolve('archived', 'same-name')
  const unauthorizedRepo = path.resolve('secret', SECRET, 'same-name')

  const directory = new ProjectDirectory()
  directory.catalog([
    { path: repoA, name: 'same-name', missing: false, pinnedAt: null },
    { path: repoB, name: 'same-name', missing: false, pinnedAt: null },
    { path: archivedRepo, name: 'same-name', missing: false, archivedAt: 1_700_000_000_000 },
  ])

  const emitted = []
  const rawTasks = [
    makeTaskView({
      id: 'task-a',
      projectPath: repoA,
      title: 'Task in repo A',
      from: { sessionId: 'sess-bot-main' },
    }),
    makeTaskView({
      id: 'task-b',
      projectPath: repoB,
      title: 'Task in repo B',
      from: { sessionId: '   ' },
    }),
    makeTaskView({ id: 'task-archived', projectPath: archivedRepo, title: 'Task in archived' }),
    makeTaskView({ id: 'task-unauth', projectPath: unauthorizedRepo, title: 'Task unauthorized' }),
    makeTaskView({
      id: 'task-relative',
      projectPath: 'relative/same-name',
      title: 'Task relative',
    }),
    makeTaskView({ id: 'task-scratch', projectPath: '', title: 'Task scratch' }),
  ]

  const service = new TasksService({
    locale: () => 'en',
    projectDirectory: directory,
    emit: (id, data) => emitted.push({ id, data }),
    port: {
      async request(method) {
        if (method === 'tasks.list') return rawTasks
        throw new Error(`Unexpected host call: ${method}`)
      },
    },
  })

  const listed = await service.handle(0, 1, { action: 'list' })
  const byId = new Map(listed.tasks.map((task) => [task.id, task]))
  assert.equal(byId.get('task-a')?.projectPath, repoA)
  assert.equal(byId.get('task-a')?.fromSessionId, 'sess-bot-main')
  assert.equal(byId.get('task-b')?.projectPath, repoB)
  assert.equal('fromSessionId' in byId.get('task-b'), false)
  assert.equal('fromSessionId' in byId.get('task-archived'), false)
  assert.notEqual(byId.get('task-a')?.projectPath, byId.get('task-b')?.projectPath)
  assert.equal('projectPath' in byId.get('task-archived'), false)
  assert.equal('projectPath' in byId.get('task-unauth'), false)
  assert.equal('projectPath' in byId.get('task-relative'), false)
  assert.equal('projectPath' in byId.get('task-scratch'), false)
  assert.ok(!JSON.stringify(listed).includes(SECRET))

  // Revoking a project immediately strips its projectPath on subsequent updates and lists.
  directory.revoke(repoA)
  service.receive({
    type: 'task.changed',
    task: makeTaskView({ id: 'task-a', projectPath: repoA, title: 'Updated after revoke' }),
  })
  assert.equal(emitted.length, 1)
  assert.equal('projectPath' in emitted[0].data.task, false)

  const listedAfterRevoke = await service.handle(0, 2, { action: 'list' })
  const afterById = new Map(listedAfterRevoke.tasks.map((task) => [task.id, task]))
  assert.equal('projectPath' in afterById.get('task-a'), false)
  assert.equal(afterById.get('task-b')?.projectPath, repoB)

  await service.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: tasksMod }, { module: rpcMod }, { module: projectsMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-tasks.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-projects.ts'), opts),
  ])
  await verifyLiveTasks(tasksMod.TasksService, rpcMod.PortRequestError)
  await verifyAuthorizedProjectProjection(tasksMod.TasksService, projectsMod.ProjectDirectory)
  console.log('Live tasks checks passed.')
}
