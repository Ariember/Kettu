// Focused end-to-end verification for all 17 sessions.* management controls,
// restart pre-flight inspection, live controlState patches, strict validation,
// secret/path redaction, and compatibility with previewReturned/dismissReturned.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

function makePortError(PortError, code, message) {
  if (PortError) return new PortError({ code, message })
  const error = new Error(message)
  error.name = 'PortRequestError'
  error.code = code
  return error
}

export async function verifyLiveSessionControls(LiveClient, PortError) {
  const secret = 'private-control-secret-901'
  const projectPath = path.resolve('controls-project')
  const saved = {
    id: 'saved',
    title: 'Main session',
    agentId: 'codex',
    status: 'ready',
    projectPath,
    origin: 'user',
    createdAt: 10,
    updatedAt: 20,
    pinnedAt: null,
    archivedAt: null,
    permissionCount: 0,
    parentId: null,
    prs: [
      {
        url: 'https://github.com/acme/repo/pull/42',
        owner: 'acme',
        repo: 'repo',
        number: 42,
        state: 'open',
        failing: false,
      },
    ],
    lastTurn: {
      reason: 'limit',
      endedAt: 20,
      continuesAt: 1_800_000_000_000,
    },
    acpSessionId: secret,
    error: secret,
  }
  const child = {
    ...saved,
    id: 'child-1',
    title: 'Done worker',
    parentId: 'saved',
    prs: undefined,
    lastTurn: null,
  }
  const archived = {
    ...saved,
    id: 'archived-1',
    title: 'Old archived',
    archivedAt: 50,
    prs: undefined,
    lastTurn: null,
  }
  const records = [saved, child, archived]
  const calls = []
  const frames = []
  let duringCommandList
  let runningWorkPayload = { sessions: [] }
  let runningWorkError = null
  let returnedQueue = [
    {
      sessionId: 'saved',
      content: [
        { type: 'text', text: 'Returned line 1' },
        { type: 'image', data: secret, mimeType: 'image/png' },
      ],
    },
    {
      sessionId: null,
      content: [{ type: 'text', text: 'Draft returned' }],
    },
    {
      sessionId: 'unknown-session',
      content: [{ type: 'text', text: secret }],
    },
  ]
  let snapshotSession = {
    ...saved,
    restart: 'waiting',
    restartHint: true,
    mcpChanged: ['github', 'linear'],
    projectConfigSkipped: {
      folder: `/private/${secret}`,
      settings: true,
      mcpCount: 2,
      instructions: false,
      files: ['.claude/settings.json', '.mcp.json'],
    },
    provider: { providerId: 'openrouter', model: 'gpt-5', protocol: 'responses' },
    pendingProvider: {
      provider: { providerId: 'anthropic-custom', model: 'claude-sonnet-4', protocol: 'anthropic' },
      sameProtocol: false,
    },
  }
  let snapshotEntries = [
    {
      id: 'hook-1',
      kind: 'project_hooks',
      decision: null,
      hooks: [{ event: 'PreToolUse', target: 'Bash' }],
    },
    {
      id: 'notice-1',
      kind: 'notice',
      severity: 'error',
      cause: 'turn_failed',
      dismissed: false,
      title: 'Rate limit reached',
    },
    {
      id: 'user-after',
      kind: 'user',
      content: [{ type: 'text', text: 'Continue' }],
    },
  ]

  const port = {
    async request(method, data) {
      calls.push([method, data])
      switch (method) {
        case 'projects.list':
          return [{ name: 'Controls', path: projectPath, missing: false }]
        case 'agents.list':
          return [
            {
              id: 'codex',
              name: 'Codex',
              harnessId: 'codex',
              harnessName: 'Codex',
              state: 'ready',
              registered: true,
              disabled: false,
              hidden: false,
            },
            {
              id: 'claude-code',
              name: 'Claude Code',
              harnessId: 'claude-code',
              harnessName: 'Claude Code',
              state: 'available',
              signIn: 'required',
              registered: true,
              disabled: false,
              hidden: false,
            },
            {
              id: 'fake-agent',
              name: 'Fake',
              harnessId: 'fake-agent',
              harnessName: 'Fake',
              state: 'ready',
              registered: true,
            },
          ]
        case 'sessions.list':
          return records.filter((row) => row.archivedAt === null).map((row) => ({ ...row }))
        case 'sessions.listArchived':
          return {
            items: [{ summary: { ...archived } }],
            nextCursor: null,
          }
        case 'sessions.snapshot':
          return { session: { ...snapshotSession }, entries: snapshotEntries }
        case 'sessions.runningWork':
          if (runningWorkError) throw runningWorkError
          return runningWorkPayload
        case 'sessions.archiveCompletedSubsessions':
          return {
            archived: [{ id: 'child-1', title: 'Done worker', internal: secret }],
            skipped: [{ id: 'child-2', title: 'Busy worker', reason: 'running', extra: secret }],
          }
        case 'sessions.dismissReference':
        case 'sessions.reportDrafts':
        case 'sessions.removeEmpty':
        case 'sessions.cancelContinue':
        case 'sessions.dismissNotice':
        case 'sessions.restart':
        case 'sessions.cancelRestart':
        case 'sessions.dismissRestartHint':
        case 'sessions.refreshModels':
        case 'sessions.applyMcp':
        case 'sessions.answerProjectHooks':
          return
        case 'sessions.countInactive':
          return { count: 4, debug: secret }
        case 'sessions.takeReturned': {
          const picked = returnedQueue.filter((item) => {
            if (!data || !('sessionId' in data)) return true
            return item.sessionId === data.sessionId
          })
          return picked
        }
        case 'sessions.setProvider':
          return {
            applied: data.sameProtocol ? 'in-place' : 'next-turn',
            pending: !data.sameProtocol,
            provider: data.provider,
            secretField: secret,
          }
        case 'sessions.allowProjectConfig':
          return { reloaded: true, pending: false, folder: secret }
        case 'sessions.trustGeminiFolder':
          return {
            folder: `/Users/${secret}/project`,
            reloaded: true,
            pending: false,
            modeApplied: Boolean(data.optionId),
          }
        case 'sessions.prepare':
          return {
            ...saved,
            id: data.replace ? 'prep-2' : 'prep-1',
            agentId: data.agentId,
            projectPath: data.projectPath ?? path.resolve('scratch-prep'),
            scratch: data.projectPath === null,
            status: 'ready',
            prepared: {
              openedAt: data.replace ? 200 : 100,
              config: [
                {
                  id: 'model',
                  name: 'Model',
                  category: 'model',
                  type: 'select',
                  value: 'gpt-5',
                  options: [
                    { value: 'gpt-5', name: 'GPT-5' },
                    { value: 'gpt-5-mini', name: 'GPT-5 mini' },
                  ],
                },
              ],
              commands: [{ name: 'help', description: 'Help', privateData: secret }],
              notices: [{ optionId: 'model', message: 'Ready' }],
            },
          }
        case 'commands.list':
          duringCommandList?.()
          return {
            commands: [{ name: 'help', description: 'Custom help', origin: { kind: 'user' } }],
          }
        case 'agents.check':
          return [
            {
              id: 'codex',
              name: 'Codex',
              harnessId: 'codex',
              harnessName: 'Codex',
              state: 'ready',
              registered: true,
              disabled: false,
              hidden: false,
            },
          ]
        case 'agents.readOptions':
        case 'agents.readFirstOptions':
          return
        case 'agents.options':
        case 'providers.list':
          return []
        case 'agentProviders.get':
          return { officialDisabled: false, bindings: [] }
        case 'sessions.create':
          if (data.prompt?.[0]?.text === 'fail-create') {
            throw makePortError(PortError, 'conflict', 'create failed')
          }
          return {
            ...saved,
            id: data.preparedId ?? 'created-fresh',
            title: 'Created from prepared',
            agentId: data.agentId,
            projectPath: data.projectPath ?? path.resolve('scratch-created'),
            scratch: data.projectPath === null,
            createdAt: 123,
            updatedAt: 123,
            prs: undefined,
            lastTurn: null,
          }
        case 'sessions.open':
          return {
            session: {
              ...saved,
              id: data.sessionId,
              config: [],
              queue: [],
              queuePaused: false,
              usage: null,
            },
            entries: [],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
          return
        case 'sessions.setConfigOption':
        case 'sessions.discard':
        case 'sessions.attachEarly':
        case 'sessions.close':
          return
        case 'sessions.dispatchRemote':
          return {
            delegationId: 'rdel-1',
            summary: {
              ...saved,
              id: data.targetHostId === null ? 'local-dispatched-1' : 'remote-dispatched-1',
              title: data.taskText,
              agentId: data.targetAgentId,
              projectPath: data.targetProjectPath ?? path.resolve('scratch-dispatch'),
              scratch: data.targetProjectPath === null,
              createdAt: 99,
              updatedAt: 99,
              prs: undefined,
              lastTurn: null,
            },
            internalSecret: secret,
          }
        default:
          throw makePortError(PortError, 'unknown_method', `Unexpected ${method}`)
      }
    },
  }

  const client = new LiveClient(
    port,
    (frame) => {
      assert(
        !JSON.stringify(frame).includes(secret),
        `Leaked secret in frame: ${JSON.stringify(frame)}`,
      )
      frames.push(frame)
    },
    {
      profile: '',
      settings: {
        remember: async () => {},
        locale: () => 'en',
        snapshot: () => ({}),
        onExternalChange: () => () => {},
      },
      agentsReady: () => Promise.resolve(),
    },
  )

  await client.start()
  const catalog = frames.shift()
  assert.equal(catalog.op, 'catalog')
  const savedHandle = catalog.sessions.find((row) => row.id === 'saved')?.handle
  const childHandle = catalog.sessions.find((row) => row.id === 'child-1')?.handle
  assert.ok(savedHandle && childHandle)

  let token = 0
  const invoke = async (data, id = 1, service = 'sessions') => {
    const current = ++token
    client.processLine(JSON.stringify({ v: 1, id, op: 'service', service, token: current, data }))
    await client.drain()
    const index = frames.findIndex((f) => f.op === 'service' && f.token === current)
    assert.notEqual(index, -1)
    return frames.splice(index, 1)[0]
  }

  // 1. readControlState (non-destructive snapshot projection)
  const readReply = await invoke({ action: 'readControlState', handle: savedHandle })
  assert.equal(readReply.data.action, 'readControlState')
  assert.equal(readReply.data.state.restart, 'waiting')
  assert.equal(readReply.data.state.restartHint, true)
  assert.deepEqual(readReply.data.state.mcpChanged, ['github', 'linear'])
  assert.deepEqual(readReply.data.state.projectConfigSkipped, {
    settings: true,
    mcpCount: 2,
    instructions: false,
    files: ['.claude/settings.json', '.mcp.json'],
  })
  assert.equal(readReply.data.state.continueAt, 1_800_000_000_000)
  assert.equal(readReply.data.state.pendingHooks.length, 1)
  assert.equal(readReply.data.state.pendingHooks[0].entryId, 'hook-1')
  assert.equal(readReply.data.state.notices.length, 1)
  assert.equal(readReply.data.state.notices[0].entryId, 'notice-1')

  // 2. archiveCompletedSubsessions (resolves excludeHandles -> host sessionIds)
  const archSub = await invoke({
    action: 'archiveCompletedSubsessions',
    handle: savedHandle,
    includeFailed: true,
    excludeHandles: [childHandle],
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.archiveCompletedSubsessions',
    { sessionId: 'saved', includeFailed: true, excludeIds: ['child-1'] },
  ])
  assert.deepEqual(archSub.data, {
    action: 'archiveCompletedSubsessions',
    handle: savedHandle,
    archived: [{ id: 'child-1', title: 'Done worker' }],
    skipped: [{ id: 'child-2', title: 'Busy worker', reason: 'running' }],
  })

  // 3. dismissReference (canonicalizes GitHub URL, rejects non-GitHub URL)
  const badRef = await invoke({
    action: 'dismissReference',
    handle: savedHandle,
    url: 'https://example.com/not-github',
  })
  assert.equal(badRef.error, 'invalid_request')
  const okRef = await invoke({
    action: 'dismissReference',
    handle: savedHandle,
    url: 'https://github.com/acme/repo/pull/42#discussion_r1',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.dismissReference',
    { sessionId: 'saved', url: 'https://github.com/acme/repo/pull/42' },
  ])
  assert.equal(okRef.data.url, 'https://github.com/acme/repo/pull/42')

  // 4. reportDrafts & 5. removeEmpty (dedupes & skips unknown handles)
  const reported = await invoke(
    { action: 'reportDrafts', handles: [savedHandle, savedHandle, 'missing-handle'] },
    0,
  )
  assert.deepEqual(calls.at(-1), ['sessions.reportDrafts', { sessionIds: ['saved'] }])
  assert.deepEqual(reported.data, { action: 'reportDrafts', count: 1 })

  const removedEmpty = await invoke(
    { action: 'removeEmpty', keepHandles: [savedHandle, childHandle] },
    0,
  )
  assert.deepEqual(calls.at(-1), ['sessions.removeEmpty', { keep: ['saved', 'child-1'] }])
  assert.deepEqual(removedEmpty.data, { action: 'removeEmpty', kept: 2 })

  // 6. countInactive (only allows IDLE_ARCHIVE_DAYS)
  assert.equal((await invoke({ action: 'countInactive', days: 5 }, 0)).error, 'invalid_request')
  const inactive = await invoke({ action: 'countInactive', days: 30 }, 0)
  assert.deepEqual(calls.at(-1), ['sessions.countInactive', { days: 30 }])
  assert.deepEqual(inactive.data, { action: 'countInactive', days: 30, count: 4 })

  // 7. takeReturned (all, draft, session — redacts private attachments & unknown sessions)
  const takenAll = await invoke({ action: 'takeReturned', scope: 'all' }, 0)
  assert.deepEqual(calls.at(-1), ['sessions.takeReturned', {}])
  assert.deepEqual(takenAll.data, {
    action: 'takeReturned',
    scope: 'all',
    messages: [
      { handle: savedHandle, text: 'Returned line 1', hasAttachments: true },
      { handle: null, text: 'Draft returned', hasAttachments: false },
    ],
  })
  const takenDraft = await invoke({ action: 'takeReturned', scope: 'draft' }, 0)
  assert.deepEqual(calls.at(-1), ['sessions.takeReturned', { sessionId: null }])
  assert.equal(takenDraft.data.messages.length, 1)
  const takenSession = await invoke({
    action: 'takeReturned',
    scope: 'session',
    handle: savedHandle,
  })
  assert.deepEqual(calls.at(-1), ['sessions.takeReturned', { sessionId: 'saved' }])
  assert.equal(takenSession.data.messages.length, 1)
  assert.equal(
    (await invoke({ action: 'takeReturned', scope: 'session' })).error,
    'invalid_request',
  )

  // 8. cancelContinue & 9. dismissNotice
  const cancelledContinue = await invoke({ action: 'cancelContinue', handle: savedHandle })
  assert.deepEqual(calls.at(-1), ['sessions.cancelContinue', { sessionId: 'saved' }])
  assert.equal(cancelledContinue.data.action, 'cancelContinue')

  const dismissedNotice = await invoke({
    action: 'dismissNotice',
    handle: savedHandle,
    entryId: 'notice-1',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.dismissNotice',
    { sessionId: 'saved', entryId: 'notice-1' },
  ])
  assert.equal(dismissedNotice.data.entryId, 'notice-1')

  // 10. inspectRestart + 11. restart + 12. cancelRestart + 13. dismissRestartHint
  runningWorkPayload = {
    sessions: [
      {
        sessionId: 'saved',
        turn: true,
        waiting: 1,
        commands: ['npm test'],
        tasks: ['watcher'],
        subagents: [],
        scheduled: 1,
        unnamed: false,
      },
    ],
  }
  const inspected = await invoke({ action: 'inspectRestart', handle: savedHandle })
  assert.deepEqual(inspected.data, {
    action: 'inspectRestart',
    handle: savedHandle,
    turn: true,
    waiting: 1,
    tasks: 3,
    unverified: false,
  })
  runningWorkError = new Error(secret)
  const inspectedFail = await invoke({ action: 'inspectRestart', handle: savedHandle })
  assert.equal(inspectedFail.data.unverified, true)
  runningWorkError = null

  const restarted = await invoke({ action: 'restart', handle: savedHandle, when: 'afterTurn' })
  assert.deepEqual(calls.at(-1), ['sessions.restart', { sessionId: 'saved', when: 'afterTurn' }])
  assert.equal(restarted.data.when, 'afterTurn')

  assert.equal(
    (await invoke({ action: 'cancelRestart', handle: savedHandle })).data.action,
    'cancelRestart',
  )
  assert.deepEqual(calls.at(-1), ['sessions.cancelRestart', { sessionId: 'saved' }])

  assert.equal(
    (await invoke({ action: 'dismissRestartHint', handle: savedHandle })).data.action,
    'dismissRestartHint',
  )
  assert.deepEqual(calls.at(-1), ['sessions.dismissRestartHint', { sessionId: 'saved' }])

  // 14. refreshModels & 15. applyMcp
  assert.equal(
    (await invoke({ action: 'refreshModels', handle: savedHandle })).data.action,
    'refreshModels',
  )
  assert.deepEqual(calls.at(-1), ['sessions.refreshModels', { sessionId: 'saved' }])

  assert.equal((await invoke({ action: 'applyMcp', handle: savedHandle })).data.action, 'applyMcp')
  assert.deepEqual(calls.at(-1), ['sessions.applyMcp', { sessionId: 'saved' }])

  // 16. setProvider (valid object, null clear, and invalid rejection)
  assert.equal(
    (
      await invoke({
        action: 'setProvider',
        handle: savedHandle,
        provider: { providerId: 'bad id!', model: 'm' },
      })
    ).error,
    'invalid_request',
  )
  const switched = await invoke({
    action: 'setProvider',
    handle: savedHandle,
    provider: { providerId: 'openrouter', model: 'gpt-5', protocol: 'responses' },
    sameProtocol: false,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.setProvider',
    {
      sessionId: 'saved',
      provider: { providerId: 'openrouter', model: 'gpt-5', protocol: 'responses' },
      sameProtocol: false,
    },
  ])
  assert.deepEqual(switched.data, {
    action: 'setProvider',
    handle: savedHandle,
    applied: 'next-turn',
    pending: true,
    provider: { providerId: 'openrouter', model: 'gpt-5', protocol: 'responses' },
  })
  const clearedProvider = await invoke({
    action: 'setProvider',
    handle: savedHandle,
    provider: null,
    sameProtocol: true,
  })
  assert.equal(clearedProvider.data.provider, null)
  assert.equal(clearedProvider.data.applied, 'in-place')

  // 17. answerProjectHooks, 18. allowProjectConfig, 19. trustGeminiFolder
  assert.equal(
    (
      await invoke({
        action: 'answerProjectHooks',
        handle: savedHandle,
        entryId: 'hook-1',
        decision: 'invalid',
      })
    ).error,
    'invalid_request',
  )
  const hooksAnswered = await invoke({
    action: 'answerProjectHooks',
    handle: savedHandle,
    entryId: 'hook-1',
    decision: 'all',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.answerProjectHooks',
    { sessionId: 'saved', entryId: 'hook-1', decision: 'all' },
  ])
  assert.equal(hooksAnswered.data.decision, 'all')

  const allowedCfg = await invoke({ action: 'allowProjectConfig', handle: savedHandle })
  assert.deepEqual(calls.at(-1), ['sessions.allowProjectConfig', { sessionId: 'saved' }])
  assert.deepEqual(allowedCfg.data, {
    action: 'allowProjectConfig',
    handle: savedHandle,
    reloaded: true,
    pending: false,
  })

  // trustGeminiFolder rejects half-specified optionId/value
  assert.equal(
    (
      await invoke({
        action: 'trustGeminiFolder',
        handle: savedHandle,
        optionId: 'mode',
      })
    ).error,
    'invalid_request',
  )
  const trusted = await invoke({
    action: 'trustGeminiFolder',
    handle: savedHandle,
    optionId: 'mode',
    value: 'yolo',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.trustGeminiFolder',
    { sessionId: 'saved', optionId: 'mode', value: 'yolo' },
  ])
  assert.deepEqual(trusted.data, {
    action: 'trustGeminiFolder',
    handle: savedHandle,
    reloaded: true,
    pending: false,
    modeApplied: true,
  })

  // Archived handles are restricted for active session mutations.
  const archivedPage = await invoke({ action: 'list', page: 0 }, 0)
  const archivedHandle = archivedPage.data.sessions[0].handle
  assert.equal(
    (await invoke({ action: 'restart', handle: archivedHandle, when: 'now' })).error,
    'operation_restricted',
  )
  assert.equal(
    (await invoke({ action: 'refreshModels', handle: 'nonexistent-handle' })).error,
    'not_found',
  )

  // Live session.patches pushes sanitized controlPatch events without leaking host internals.
  client.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'saved',
      seq: 2,
      patches: [
        {
          op: 'session.update',
          changes: {
            restart: 'running',
            restartHint: false,
            mcpChanged: ['docs'],
            projectConfigSkipped: null,
          },
        },
      ],
    },
  })
  const patchFrame = frames.find(
    (f) => f.op === 'service' && f.token === 0 && f.data?.event === 'controlPatch',
  )
  assert.ok(patchFrame)
  assert.deepEqual(patchFrame.data, {
    event: 'controlPatch',
    handle: savedHandle,
    restart: 'running',
    restartHint: false,
    mcpChanged: ['docs'],
    projectConfigSkipped: null,
  })

  // Enterprise lifecycle RPCs over LiveClient: prepare / setPreparedOption / discard /
  // attachEarly / listDispatchTargets / dispatchRemote / inspectClose / closeSession.
  const prep = await invoke({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  assert.equal(prep.data.action, 'prepare')
  assert.equal(prep.data.prepared.agentId, 'codex')
  assert.equal(prep.data.prepared.commandCount, 1)
  const prepHandle = prep.data.prepared.preparedHandle
  assert.ok(prepHandle)

  // The unbound draft uses only the current prepared command list, even across late updates.
  const draftCommands = (commandsHandle, id = 9) =>
    invoke({ action: 'list', commandsHandle }, id, 'commands')
  const initial = prep.data.prepared.commandsHandle
  assert.ok(initial && initial !== prepHandle)
  const draft = await draftCommands(initial)
  assert.equal(draft.data.sessionBound, false)
  assert.equal(draft.data.agentState, 'loaded')
  assert.equal(draft.data.agentId, 'codex')
  assert.deepEqual(
    draft.data.commands.map((c) => c.name),
    ['user:help', 'help'],
  )
  assert.equal((await draftCommands(prepHandle)).error, 'conflict')
  assert.equal((await draftCommands('')).error, 'invalid_request')
  const updatePrepared = (commands, patch = {}) => {
    client.receive({
      type: 'session.summary',
      summary: {
        ...saved,
        id: 'prep-1',
        prepared: { openedAt: patch.id ? 150 : 100, commands, config: [], notices: [] },
        ...patch,
      },
    })
  }
  const latestPrepared = () =>
    frames.findLast((frame) => frame.data?.event === 'preparedChanged').data.prepared
  updatePrepared([{ name: 'help', description: 'Help' }])
  assert.equal(latestPrepared().commandsHandle, initial)
  updatePrepared([], { id: 'other-project', projectPath: path.resolve('other-project') })
  updatePrepared([], { id: 'other-parent', parentId: 'parent' })
  updatePrepared([], { projectPath: path.resolve('other-project') })
  assert.equal(latestPrepared().commandsHandle, initial)
  const skill = { name: 'review', description: 'Review', kind: 'skill', privateData: secret }
  duringCommandList = () => updatePrepared([skill])
  assert.equal((await draftCommands(initial)).error, 'conflict')
  duringCommandList = undefined
  const updated = latestPrepared()
  assert.equal(updated.preparedHandle, prepHandle)
  assert.equal(updated.commandCount, 1)
  assert.notEqual(updated.commandsHandle, initial)
  assert.equal((await draftCommands(initial)).error, 'conflict')
  assert.deepEqual(
    (await draftCommands(updated.commandsHandle)).data.commands.map((c) => [c.name, c.kind]),
    [
      ['help', 'command'],
      ['review', 'skill'],
    ],
  )
  updatePrepared([skill, { name: 'btw' }, { name: 'bad/name' }])
  const latest = latestPrepared().commandsHandle
  assert.deepEqual(
    (await draftCommands(latest)).data.commands.map((c) => c.name),
    ['help', 'review'],
  )
  updatePrepared('malformed')
  const failed = (await draftCommands(latestPrepared().commandsHandle)).data
  assert.equal(failed.agentState, 'failed')
  assert.deepEqual(
    failed.commands.map((c) => c.name),
    ['help'],
  )

  const setOpt = await invoke(
    {
      action: 'setPreparedOption',
      preparedHandle: prepHandle,
      optionId: 'model',
      value: 'gpt-5-mini',
    },
    0,
  )
  assert.equal(setOpt.data.action, 'setPreparedOption')
  assert.deepEqual(calls.at(-1), [
    'sessions.setConfigOption',
    { sessionId: 'prep-1', optionId: 'model', value: 'gpt-5-mini' },
  ])

  // The host can replace the session on a settings change without an explicit prepare request.
  updatePrepared([skill], { id: 'prep-after-settings' })
  const replacement = latestPrepared()
  assert.notEqual(replacement.preparedHandle, prepHandle)
  assert.notEqual(replacement.commandsHandle, latest)
  updatePrepared([])
  assert.equal(latestPrepared().commandsHandle, replacement.commandsHandle)
  const disc = await invoke({ action: 'discard', preparedHandle: replacement.preparedHandle }, 0)
  assert.deepEqual(disc.data, { action: 'discard', discarded: true })
  assert.deepEqual(calls.at(-1), ['sessions.discard', { sessionId: 'prep-after-settings' }])
  assert.equal((await draftCommands(replacement.commandsHandle)).error, 'conflict')

  const attach1 = await invoke({ action: 'attachEarly', handle: savedHandle })
  assert.deepEqual(attach1.data, {
    action: 'attachEarly',
    handle: savedHandle,
    attached: true,
    throttled: false,
  })
  const attach2 = await invoke({ action: 'attachEarly', handle: savedHandle })
  assert.deepEqual(attach2.data, {
    action: 'attachEarly',
    handle: savedHandle,
    attached: false,
    throttled: true,
  })
  const attachForced = await invoke({ action: 'attachEarly', handle: savedHandle, force: true })
  assert.equal(attachForced.data.attached, true)

  const targets = await invoke({ action: 'listDispatchTargets', handle: savedHandle })
  assert.equal(targets.data.projects.length, 1)
  assert.equal(targets.data.agents.length, 2)
  assert.equal(targets.data.agents[0].id, 'codex')
  assert.equal(targets.data.agents[1].state, 'needs_sign_in')

  const localDispatch = await invoke({
    action: 'dispatchRemote',
    handle: savedHandle,
    targetHostId: null,
    targetProjectPath: projectPath,
    targetAgentId: 'codex',
    taskText: 'Fix unit tests',
    mode: 'full-access',
    worktree: true,
  })
  assert.equal(localDispatch.data.action, 'dispatchRemote')
  assert.equal(localDispatch.data.delegationId, 'rdel-1')
  assert.ok(localDispatch.data.targetSessionHandle)
  assert.equal(localDispatch.data.session.id, 'local-dispatched-1')

  const remoteDispatch = await invoke({
    action: 'dispatchRemote',
    handle: savedHandle,
    targetHostId: 'paired-host-1',
    targetHostName: 'Work Mac',
    targetHostPlatform: 'darwin',
    targetProjectPath: '/remote/repo',
    targetAgentId: 'claude-code',
    taskText: 'Run remote benchmark',
  })
  assert.equal(remoteDispatch.data.targetHostId, 'paired-host-1')
  assert.equal(remoteDispatch.data.targetSessionHandle, null)
  assert.equal('session' in remoteDispatch.data, false)

  const inspClose = await invoke({ action: 'inspectClose', handle: savedHandle })
  assert.equal(inspClose.data.action, 'inspectClose')
  assert.equal(inspClose.data.turn, true)
  const closed = await invoke({ action: 'closeSession', handle: savedHandle })
  assert.deepEqual(closed.data, { action: 'closeSession', handle: savedHandle })
  assert.deepEqual(calls.at(-1), ['sessions.close', { sessionId: 'saved' }])

  // End-to-end LiveClient prepared-session adoption on `op: 'create'`:
  // 1) Prepare + checkagent + create adopts `preparedId: 'prep-1'` without discarding.
  await client.loadAgents()
  const toAdopt = await invoke({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  client.processLine(
    JSON.stringify({
      v: 1,
      id: 9,
      op: 'checkagent',
      project: projectPath,
      agent: 'codex',
      token: 1,
    }),
  )
  await client.drain()
  const discardsBeforeAdopt = calls.filter(([m]) => m === 'sessions.discard').length
  client.processLine(
    JSON.stringify({
      v: 1,
      id: 9,
      op: 'create',
      epoch: 1,
      project: projectPath,
      agent: 'codex',
      text: 'adopt-me',
    }),
  )
  await client.drain()
  const adoptedCreate = calls.findLast(([m]) => m === 'sessions.create')
  assert.ok(adoptedCreate)
  assert.equal(adoptedCreate[1].preparedId, 'prep-1')
  assert.equal(calls.filter(([m]) => m === 'sessions.discard').length, discardsBeforeAdopt)
  assert.equal((await draftCommands(toAdopt.data.prepared.commandsHandle)).error, 'conflict')
  assert.equal((await draftCommands(toAdopt.data.prepared.commandsHandle, 10)).error, 'conflict')

  // 2) Failed `sessions.create` must discard the claimed prepared session cleanly.
  await invoke({ action: 'prepare', agentId: 'codex', projectPath, replace: true }, 0)
  client.processLine(
    JSON.stringify({
      v: 1,
      id: 10,
      op: 'checkagent',
      project: projectPath,
      agent: 'codex',
      token: 2,
    }),
  )
  await client.drain()
  client.processLine(
    JSON.stringify({
      v: 1,
      id: 10,
      op: 'create',
      epoch: 2,
      project: projectPath,
      agent: 'codex',
      text: 'fail-create',
    }),
  )
  await client.drain()
  assert.deepEqual(calls.at(-1), ['sessions.discard', { sessionId: 'prep-2' }])

  await client.close()
}

export async function verifySessionsServiceDirectly(SessionDirectory, SessionsService, PortError) {
  const secret = 'private-direct-secret-777'
  const projectPath = path.resolve('controls-direct-project')
  const saved = {
    id: 'saved',
    title: 'Main session',
    agentId: 'codex',
    status: 'ready',
    projectPath,
    origin: 'user',
    createdAt: 10,
    updatedAt: 20,
    pinnedAt: null,
    archivedAt: null,
    permissionCount: 0,
    parentId: null,
    prs: [
      {
        url: 'https://github.com/acme/repo/pull/42',
        owner: 'acme',
        repo: 'repo',
        number: 42,
        state: 'open',
        failing: false,
      },
    ],
    lastTurn: {
      reason: 'limit',
      endedAt: 20,
      continuesAt: 1_800_000_000_000,
    },
    acpSessionId: secret,
    error: secret,
  }
  const child = {
    ...saved,
    id: 'child-1',
    title: 'Done worker',
    parentId: 'saved',
    prs: undefined,
    lastTurn: null,
  }
  const archived = { ...saved, id: 'archived-1', archivedAt: 50, prs: undefined, lastTurn: null }
  const calls = []
  const emitted = []
  let runningWorkPayload = { sessions: [] }
  let runningWorkError = null
  const returnedQueue = [
    {
      sessionId: 'saved',
      content: [
        { type: 'text', text: 'Returned line 1' },
        { type: 'image', data: secret, mimeType: 'image/png' },
      ],
    },
    { sessionId: null, content: [{ type: 'text', text: 'Draft returned' }] },
    { sessionId: 'unknown-session', content: [{ type: 'text', text: secret }] },
  ]
  const snapshotSession = {
    ...saved,
    restart: 'waiting',
    restartHint: true,
    mcpChanged: ['github', 'linear'],
    projectConfigSkipped: {
      folder: `/private/${secret}`,
      settings: true,
      mcpCount: 2,
      instructions: false,
      files: ['.claude/settings.json', '.mcp.json'],
    },
    provider: { providerId: 'openrouter', model: 'gpt-5', protocol: 'responses' },
    pendingProvider: {
      provider: { providerId: 'anthropic-custom', model: 'claude-sonnet-4', protocol: 'anthropic' },
      sameProtocol: false,
    },
  }
  const snapshotEntries = [
    {
      id: 'hook-1',
      kind: 'project_hooks',
      decision: null,
      hooks: [{ event: 'PreToolUse', target: 'Bash' }],
    },
    {
      id: 'notice-1',
      kind: 'notice',
      severity: 'error',
      cause: 'turn_failed',
      dismissed: false,
      title: 'Rate limit reached',
    },
    {
      id: 'user-after',
      kind: 'user',
      content: [{ type: 'text', text: 'Continue' }],
    },
  ]

  const port = {
    async request(method, data) {
      calls.push([method, data])
      switch (method) {
        case 'sessions.snapshot':
          return { session: { ...snapshotSession }, entries: snapshotEntries }
        case 'sessions.runningWork':
          if (runningWorkError) throw runningWorkError
          return runningWorkPayload
        case 'sessions.archiveCompletedSubsessions':
          return {
            archived: [{ id: 'child-1', title: 'Done worker', internal: secret }],
            skipped: [{ id: 'child-2', title: 'Busy worker', reason: 'running', extra: secret }],
          }
        case 'sessions.dismissReference':
        case 'sessions.reportDrafts':
        case 'sessions.removeEmpty':
        case 'sessions.planContinue':
        case 'sessions.retry':
        case 'sessions.cancelContinue':
        case 'sessions.dismissNotice':
        case 'sessions.restart':
        case 'sessions.cancelRestart':
        case 'sessions.dismissRestartHint':
        case 'sessions.refreshModels':
        case 'sessions.applyMcp':
        case 'sessions.answerProjectHooks':
          return
        case 'sessions.countInactive':
          return { count: 4, debug: secret }
        case 'sessions.takeReturned':
          return returnedQueue.filter((item) => {
            if (!data || !('sessionId' in data)) return true
            return item.sessionId === data.sessionId
          })
        case 'sessions.setProvider':
          return {
            applied: data.sameProtocol ? 'in-place' : 'next-turn',
            pending: !data.sameProtocol,
            provider: data.provider,
            secretField: secret,
          }
        case 'sessions.allowProjectConfig':
          return { reloaded: true, pending: false, folder: secret }
        case 'sessions.trustGeminiFolder':
          return {
            folder: `/Users/${secret}/project`,
            reloaded: true,
            pending: false,
            modeApplied: Boolean(data.optionId),
          }
        case 'projects.list':
          return [
            { name: 'Controls Project', path: projectPath, missing: false },
            {
              name: 'Archived',
              path: path.resolve('archived-proj'),
              missing: false,
              archivedAt: 1,
            },
          ]
        case 'agents.list':
          return [
            {
              id: 'codex',
              name: 'Codex',
              harnessId: 'codex',
              harnessName: 'Codex',
              state: 'ready',
              registered: true,
            },
            {
              id: 'fake-agent',
              name: 'Fake',
              harnessId: 'fake-agent',
              harnessName: 'Fake',
              state: 'ready',
              registered: true,
            },
          ]
        case 'sessions.prepare':
          if (data.replace) service.receive({ type: 'session.removed', sessionId: 'prep-direct-1' })
          return {
            ...saved,
            id: data.replace ? 'prep-direct-2' : 'prep-direct-1',
            agentId: data.agentId,
            projectPath: data.projectPath ?? path.resolve('scratch-direct'),
            scratch: data.projectPath === null,
            status: 'ready',
            prepared: {
              openedAt: data.replace ? 200 : 100,
              config: [
                {
                  id: 'model',
                  name: 'Model',
                  category: 'model',
                  type: 'select',
                  value: 'gpt-5',
                  options: [{ value: 'gpt-5', name: 'GPT-5' }],
                },
              ],
              commands: [{ name: 'compact', description: 'Compact' }],
              notices: [],
            },
          }
        case 'sessions.setConfigOption':
        case 'sessions.discard':
        case 'sessions.attachEarly':
          return
        case 'sessions.close':
          if (data.sessionId === 'child-1') {
            throw makePortError(PortError, 'restricted', 'subagent closes with parent')
          }
          return
        case 'sessions.dispatchRemote':
          return {
            delegationId: 'rdel-direct-1',
            summary: {
              ...saved,
              id: data.targetHostId === null ? 'local-direct-1' : 'remote-direct-1',
              title: data.taskText,
              agentId: data.targetAgentId,
              projectPath: data.targetProjectPath ?? path.resolve('scratch-dispatch'),
              scratch: data.targetProjectPath === null,
              createdAt: 101,
              updatedAt: 101,
              prs: undefined,
              lastTurn: null,
            },
            secretField: secret,
          }
        default:
          throw makePortError(PortError, 'unknown_method', `Unexpected ${method}`)
      }
    },
  }

  const directory = new SessionDirectory(() => false)
  const savedTracked = directory.track(saved)
  const childTracked = directory.track(child)
  const archivedTracked = directory.track(archived)
  const savedHandle = savedTracked.handle
  const childHandle = childTracked.handle
  const archivedHandle = archivedTracked.handle

  const service = new SessionsService({
    profile: '',
    port,
    sessionDirectory: directory,
    session: (id) => (id === 1 ? 'saved' : 'other'),
    limitContext: () => ({
      loaded: true,
      candidates: [
        { id: 'codex', name: 'Codex', state: 'ready', startable: true, limits: [] },
        {
          id: 'claude-code',
          name: 'Claude Code',
          state: 'ready',
          startable: true,
          limits: [],
          config: [
            {
              id: 'model',
              category: 'model',
              type: 'select',
              value: 'sonnet',
              choices: [{ value: 'sonnet', name: 'Sonnet' }],
            },
          ],
        },
      ],
      settings: {
        general: {},
        atLimit: { codex: { mode: 'swap', to: [{ agent: 'claude-code', model: 'sonnet' }] } },
      },
    }),
    locale: () => 'en',
    project: (p) => {
      if (p !== projectPath) throw new Error('invalid_path')
      return p
    },
    emit: (id, data) => {
      assert(!JSON.stringify(data).includes(secret))
      emitted.push({ id, data })
    },
    restoredProject: async () => undefined,
  })

  const run = async (data, id = 1) => {
    const out = await service.handle(id, 1, data)
    assert(!JSON.stringify(out).includes(secret))
    return out
  }
  const expectErr = async (data, code, id = 1) => {
    await assert.rejects(
      () => service.handle(id, 1, data),
      (err) => err?.code === code,
    )
  }

  // Feed initial summary so references are cached.
  service.receive({ type: 'session.summary', summary: saved })
  assert.equal(emitted.at(-1).data.event, 'controlPatch')
  assert.deepEqual(emitted.at(-1).data.references, [
    { url: 'https://github.com/acme/repo/pull/42', label: 'acme/repo#42' },
  ])
  // Unchanged summary must not emit duplicate controlPatch.
  const countBefore = emitted.length
  service.receive({ type: 'session.summary', summary: { ...saved, title: 'Renamed' } })
  assert.equal(emitted.length, countBefore)

  const read = await run({ action: 'readControlState', handle: savedHandle })
  assert.equal(read.state.restart, 'waiting')
  assert.equal(read.state.restartHint, true)
  assert.deepEqual(read.state.mcpChanged, ['github', 'linear'])
  assert.equal(read.state.continueAt, 1_800_000_000_000)
  assert.equal(read.state.pendingHooks[0].entryId, 'hook-1')
  assert.equal(read.state.notices[0].entryId, 'notice-1')
  assert.equal(read.state.references[0].label, 'acme/repo#42')

  assert.equal(read.state.limitNotice, null)
  const { provider, pendingProvider } = snapshotSession
  snapshotSession.provider = null
  snapshotSession.pendingProvider = null
  const resetsAt = Date.now() + 100_000
  const lastTurn = {
    reason: 'limit',
    endedAt: 42,
    continuesAt: resetsAt,
    continuesBy: 'claude-code',
    limit: { window: 'five_hour', account: 'Work', label: 'Five hours', resetsAt },
  }
  const changeLimit = (turn) =>
    service.receive({ type: 'session.summary', summary: { ...saved, lastTurn: turn } })
  changeLimit(lastTurn)
  const limitView = await run({ action: 'readControlState', handle: savedHandle })
  const notice = limitView.state.limitNotice
  assert.equal(notice.kind, 'stopped')
  assert.equal(notice.next, 'Claude Code')
  assert.equal(notice.continuesAt, resetsAt)
  assert.equal(notice.canSwitch, true)
  assert.equal(notice.backup.id, 'claude-code')
  const action = {
    action: 'limitAction',
    handle: savedHandle,
    at: 42,
    agent: 'codex',
    choice: 'cancel',
  }
  await expectErr({ ...action, at: 43 }, 'conflict')
  await expectErr({ ...action, choice: 'backup', backup: 'invented' }, 'conflict')
  await expectErr(
    { ...action, choice: 'backup', backup: 'claude-code', options: {} },
    'unexpected_field',
  )
  await expectErr(action, 'conflict', 2)
  await run(action)
  assert.deepEqual(calls.at(-1), ['sessions.cancelContinue', { sessionId: 'saved' }])
  changeLimit({ ...lastTurn, continuesAt: null, continuePaused: { reason: 'cold_cache' } })
  const paused = emitted.findLast(({ data }) => data.limitNotice)?.data.limitNotice
  assert.equal(paused.coldCache, true)
  assert.equal(paused.next, undefined)
  await run({ ...action, choice: 'plan' })
  assert.deepEqual(calls.at(-1), ['sessions.planContinue', { sessionId: 'saved' }])
  await run({ ...action, choice: 'backup', backup: 'claude-code' })
  assert.equal(calls.at(-1)[0], 'sessions.retry')
  assert.equal(calls.at(-1)[1].switchAgent.agentId, 'claude-code')
  assert.equal(calls.at(-1)[1].switchAgent.options.model, 'sonnet')
  changeLimit({
    ...lastTurn,
    continuesAt: null,
    limit: { ...lastTurn.limit, resetsAt: Date.now() - 1000 },
  })
  assert.equal(emitted.at(-1).data.limitNotice.resetPassed, true)
  await run({ ...action, choice: 'retry' })
  assert.deepEqual(calls.at(-1), ['sessions.retry', { sessionId: 'saved' }])
  changeLimit({ reason: 'completed', endedAt: 43 })
  assert.equal(emitted.at(-1).data.limitNotice, null)
  await expectErr({ ...action, choice: 'retry' }, 'conflict')
  snapshotSession.provider = provider
  snapshotSession.pendingProvider = pendingProvider
  changeLimit(saved.lastTurn)
  await run({ action: 'readControlState', handle: savedHandle })

  const arch = await run({
    action: 'archiveCompletedSubsessions',
    handle: savedHandle,
    includeFailed: true,
    excludeHandles: [childHandle],
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.archiveCompletedSubsessions',
    { sessionId: 'saved', includeFailed: true, excludeIds: ['child-1'] },
  ])
  assert.equal(arch.archived[0].id, 'child-1')
  assert.equal(arch.skipped[0].reason, 'running')

  await expectErr(
    { action: 'dismissReference', handle: savedHandle, url: 'https://example.com/nope' },
    'invalid_request',
  )
  const ref = await run({
    action: 'dismissReference',
    handle: savedHandle,
    url: 'https://github.com/acme/repo/pull/42#issuecomment-1',
  })
  assert.equal(ref.url, 'https://github.com/acme/repo/pull/42')

  assert.deepEqual(
    await run({ action: 'reportDrafts', handles: [savedHandle, savedHandle, 'missing'] }, 0),
    { action: 'reportDrafts', count: 1 },
  )
  assert.deepEqual(calls.at(-1), ['sessions.reportDrafts', { sessionIds: ['saved'] }])

  assert.deepEqual(
    await run({ action: 'removeEmpty', keepHandles: [savedHandle, childHandle] }, 0),
    { action: 'removeEmpty', kept: 2 },
  )
  assert.deepEqual(calls.at(-1), ['sessions.removeEmpty', { keep: ['saved', 'child-1'] }])

  await expectErr({ action: 'countInactive', days: 5 }, 'invalid_request', 0)
  assert.deepEqual(await run({ action: 'countInactive', days: 30 }, 0), {
    action: 'countInactive',
    days: 30,
    count: 4,
  })

  const takenAll = await run({ action: 'takeReturned', scope: 'all' }, 0)
  assert.deepEqual(takenAll.messages, [
    { handle: savedHandle, text: 'Returned line 1', hasAttachments: true },
    { handle: null, text: 'Draft returned', hasAttachments: false },
  ])
  assert.equal((await run({ action: 'takeReturned', scope: 'draft' }, 0)).messages.length, 1)
  assert.equal(
    (await run({ action: 'takeReturned', scope: 'session', handle: savedHandle })).messages.length,
    1,
  )
  // Attachment refs in returned messages are preserved and sanitized for host restoration.
  returnedQueue.push({
    sessionId: 'saved',
    content: [
      { type: 'text', text: 'With screenshot' },
      {
        type: 'ref',
        ref: {
          kind: 'attachment',
          attachment: {
            id: 'att-ret-1',
            type: 'image',
            name: 'shot.png',
            mimeType: 'image/png',
            size: 512,
            thumb: 'data:image/png;base64,iVBORw0KGgo=',
            sent: null,
          },
        },
      },
    ],
  })
  const takenWithAtt = await run({ action: 'takeReturned', scope: 'session', handle: savedHandle })
  assert.deepEqual(takenWithAtt.messages.at(-1), {
    handle: savedHandle,
    text: 'With screenshot',
    hasAttachments: true,
    attachments: [
      {
        id: 'att-ret-1',
        type: 'image',
        name: 'shot.png',
        mimeType: 'image/png',
        size: 512,
        thumb: 'data:image/png;base64,iVBORw0KGgo=',
      },
    ],
  })
  returnedQueue.pop()
  await expectErr({ action: 'takeReturned', scope: 'session' }, 'invalid_request')

  assert.equal(
    (await run({ action: 'cancelContinue', handle: savedHandle })).action,
    'cancelContinue',
  )
  assert.equal(
    (await run({ action: 'dismissNotice', handle: savedHandle, entryId: 'notice-1' })).entryId,
    'notice-1',
  )

  runningWorkPayload = {
    sessions: [
      {
        sessionId: 'saved',
        turn: true,
        waiting: 1,
        commands: ['npm test'],
        tasks: ['watcher'],
        subagents: [],
        scheduled: 1,
        unnamed: false,
      },
    ],
  }
  assert.deepEqual(await run({ action: 'inspectRestart', handle: savedHandle }), {
    action: 'inspectRestart',
    handle: savedHandle,
    turn: true,
    waiting: 1,
    tasks: 3,
    unverified: false,
  })
  runningWorkError = new Error(secret)
  assert.equal((await run({ action: 'inspectRestart', handle: savedHandle })).unverified, true)
  runningWorkError = null

  assert.equal((await run({ action: 'restart', handle: savedHandle, when: 'now' })).when, 'now')
  assert.equal(
    (await run({ action: 'cancelRestart', handle: savedHandle })).action,
    'cancelRestart',
  )
  assert.equal(
    (await run({ action: 'dismissRestartHint', handle: savedHandle })).action,
    'dismissRestartHint',
  )
  assert.equal(
    (await run({ action: 'refreshModels', handle: savedHandle })).action,
    'refreshModels',
  )
  assert.equal((await run({ action: 'applyMcp', handle: savedHandle })).action, 'applyMcp')

  await expectErr(
    { action: 'setProvider', handle: savedHandle, provider: { providerId: 'bad id!', model: 'm' } },
    'invalid_request',
  )
  const switched = await run({
    action: 'setProvider',
    handle: savedHandle,
    provider: { providerId: 'openrouter', model: 'gpt-5', protocol: 'responses' },
    sameProtocol: false,
  })
  assert.equal(switched.applied, 'next-turn')
  assert.equal(switched.pending, true)
  assert.equal(
    (await run({ action: 'setProvider', handle: savedHandle, provider: null, sameProtocol: true }))
      .provider,
    null,
  )

  await expectErr(
    { action: 'answerProjectHooks', handle: savedHandle, entryId: 'hook-1', decision: 'nope' },
    'invalid_request',
  )
  assert.equal(
    (
      await run({
        action: 'answerProjectHooks',
        handle: savedHandle,
        entryId: 'hook-1',
        decision: 'use',
      })
    ).decision,
    'use',
  )
  assert.equal((await run({ action: 'allowProjectConfig', handle: savedHandle })).reloaded, true)

  await expectErr(
    { action: 'trustGeminiFolder', handle: savedHandle, optionId: 'mode' },
    'invalid_request',
  )
  const trusted = await run({
    action: 'trustGeminiFolder',
    handle: savedHandle,
    optionId: 'mode',
    value: 'yolo',
  })
  assert.equal(trusted.reloaded, true)
  assert.equal(trusted.modeApplied, true)

  await expectErr(
    { action: 'restart', handle: archivedHandle, when: 'now' },
    'operation_restricted',
  )
  await expectErr({ action: 'refreshModels', handle: 'missing' }, 'not_found')

  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'saved',
      seq: 2,
      patches: [
        {
          op: 'session.update',
          changes: {
            restart: 'running',
            restartHint: false,
            mcpChanged: ['docs'],
            projectConfigSkipped: null,
          },
        },
      ],
    },
  })
  assert.deepEqual(emitted.at(-1).data, {
    event: 'controlPatch',
    handle: savedHandle,
    restart: 'running',
    restartHint: false,
    mcpChanged: ['docs'],
    projectConfigSkipped: null,
  })

  // Enterprise lifecycle direct verification + create adapter checks.
  const beforeResume = calls.length
  const draft = {
    agentId: 'codex',
    projectPath,
    sessionId: 'not-an-agent-session',
    preparedHandle: 'bc5ecad0-4fb7-41dd-8689-44b90c8d5b18',
    commandsHandle: '05500285-643e-49ee-8a8b-6bf9aec85307',
    openedAt: 100,
    options: [{ id: 'model', name: 'Model', value: 'original', choiceCount: 2 }],
    optionOverrides: { model: 'original' },
  }
  service.restorePrepared(draft)
  const held = await run({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  assert.equal(held.reused, true)
  assert.equal(held.prepared.commandsHandle, draft.commandsHandle)
  assert.equal(service.claimPreparedForCreate({ agentId: 'codex', projectPath }), null)
  await run(
    {
      action: 'setPreparedOption',
      preparedHandle: draft.preparedHandle,
      optionId: 'model',
      value: 'chosen',
    },
    0,
  )
  const source = directory.preparedSource()
  assert.equal(
    source.nativeOptions({ agentId: 'codex', projectPath }).optionOverrides.model,
    'chosen',
  )
  assert.equal(source.nativeOptions({ agentId: 'codex', projectPath: null }), undefined)
  assert.equal(source.sleepNative().options[0].value, 'chosen')
  await service.settlePreparedAfterCreate({ agentId: 'codex', projectPath }, 'newly-created', null)
  assert.equal(source.sleepNative(), undefined)
  assert.equal(calls.length, beforeResume)
  const prep = await run({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  assert.equal(prep.prepared.agentId, 'codex')
  const prepReuse = await run({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  assert.equal(prepReuse.reused, true)
  assert.equal(prepReuse.prepared.preparedHandle, prep.prepared.preparedHandle)

  // Live prepared update + unexpected exit event.
  service.receive({
    type: 'session.summary',
    summary: {
      ...saved,
      id: 'prep-direct-1',
      status: 'ready',
      prepared: { openedAt: 150, config: [], commands: [], notices: [] },
    },
  })
  assert.equal(emitted.at(-1).data.event, 'preparedChanged')
  assert.equal(emitted.at(-1).data.prepared.preparedHandle, prep.prepared.preparedHandle)
  service.receive({ type: 'session.removed', sessionId: 'prep-direct-1' })
  assert.deepEqual(emitted.at(-1).data, {
    event: 'preparedChanged',
    prepared: null,
    exited: true,
  })

  // Prepare again and verify create-adapter claim/attach/settle (adopt + mismatch discard).
  await run({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  assert.equal(
    service.claimPreparedForCreate({
      agentId: 'codex',
      projectPath,
      worktree: { base: 'HEAD' },
    }),
    null,
  )
  const claimed = service.claimPreparedForCreate({ agentId: 'codex', projectPath })
  assert.equal(claimed, 'prep-direct-1')
  // Adopted: must NOT discard.
  const callsBeforeAdopt = calls.length
  await service.settlePreparedAfterCreate(
    { agentId: 'codex', projectPath },
    'prep-direct-1',
    claimed,
  )
  assert.equal(calls.length, callsBeforeAdopt)

  // Prepare + replace, then failed create must discard the claimed prepared session.
  const beforeExit = await run({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  const afterExit = await run(
    { action: 'prepare', agentId: 'codex', projectPath, replace: true },
    0,
  )
  assert.notEqual(beforeExit.prepared.commandsHandle, afterExit.prepared.commandsHandle)
  const claimed2 = service.claimPreparedForCreate({ agentId: 'codex', projectPath })
  assert.equal(claimed2, 'prep-direct-2')
  await service.settlePreparedAfterCreate({ agentId: 'codex', projectPath }, null, claimed2)
  assert.deepEqual(calls.at(-1), ['sessions.discard', { sessionId: 'prep-direct-2' }])

  // attachEarly + listDispatchTargets + dispatchRemote + closeSession.
  const a1 = await run({ action: 'attachEarly', handle: savedHandle })
  assert.equal(a1.attached, true)
  const a2 = await run({ action: 'attachEarly', handle: savedHandle })
  assert.equal(a2.throttled, true)

  const dt = await run({ action: 'listDispatchTargets', handle: savedHandle })
  assert.equal(dt.projects.length, 1)
  assert.equal(dt.agents.length, 1)

  const drLocal = await run({
    action: 'dispatchRemote',
    handle: savedHandle,
    targetHostId: null,
    targetProjectPath: projectPath,
    targetAgentId: 'codex',
    taskText: 'Local delegate task',
  })
  assert.ok(drLocal.targetSessionHandle)
  assert.equal(directory.get('local-direct-1')?.handle, drLocal.targetSessionHandle)

  const drRemote = await run({
    action: 'dispatchRemote',
    handle: savedHandle,
    targetHostId: 'remote-mac',
    targetProjectPath: '/remote/work',
    targetAgentId: 'codex',
    taskText: 'Remote delegate task',
  })
  assert.equal(drRemote.targetSessionHandle, null)
  assert.equal(directory.get('remote-direct-1'), undefined)

  await expectErr(
    {
      action: 'dispatchRemote',
      handle: savedHandle,
      targetHostId: null,
      targetProjectPath: projectPath,
      targetAgentId: 'codex',
      taskText: '   ',
    },
    'invalid_request',
  )

  await expectErr({ action: 'closeSession', handle: childHandle }, 'operation_restricted')
  assert.deepEqual(await run({ action: 'closeSession', handle: savedHandle }), {
    action: 'closeSession',
    handle: savedHandle,
  })

  // Closing the service auto-discards any remaining held prepared session.
  await run({ action: 'prepare', agentId: 'codex', projectPath }, 0)
  await service.close()
  assert.deepEqual(calls.at(-1), ['sessions.discard', { sessionId: 'prep-direct-1' }])
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const options = {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: sessions }, { module: rpc }, { module: adapter }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-sessions.ts'), options),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), options),
    runnerImport(path.join(import.meta.dirname, 'live-sessions-create-adapter.ts'), options),
  ])
  assert.deepEqual(adapter.attachPreparedId({ agentId: 'codex' }, null), { agentId: 'codex' })
  assert.deepEqual(adapter.attachPreparedId({ agentId: 'codex' }, 'prep-9'), {
    agentId: 'codex',
    preparedId: 'prep-9',
  })
  await verifySessionsServiceDirectly(
    sessions.SessionDirectory,
    sessions.SessionsService,
    rpc.PortRequestError,
  )
  console.log('Live session controls checks passed.')
}
