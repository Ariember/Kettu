// Run alone with `node native/desktop/preview/live-commands.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-command-canary-7731'
const SECRET_PATH =
  '/Users/private/Library/Application Support/Kettu/marketplace/commands/review.md'
const PLUGIN_ID = 'p0123456789ab'

export async function verifyLiveCommands(CommandsService, PreviewError, PortRequestError) {
  const calls = []
  const emitted = []

  const sessionsByRow = new Map([[0, 'sess-alpha']])
  const summaries = new Map([
    [
      'sess-alpha',
      {
        id: 'sess-alpha',
        agentId: 'claude-code',
        archivedAt: null,
      },
    ],
    [
      'sess-beta',
      {
        id: 'sess-beta',
        agentId: 'codex',
        archivedAt: null,
      },
    ],
    [
      'sess-archived',
      {
        id: 'sess-archived',
        agentId: 'claude-code',
        archivedAt: 1_700_000_000_000,
      },
    ],
    [
      'sess-fake',
      {
        id: 'sess-fake',
        agentId: 'fake-agent',
        archivedAt: null,
      },
    ],
  ])

  let replicaViews = new Map([
    [
      0,
      {
        id: 'sess-alpha',
        agentId: 'claude-code',
        projectPath: '/private/repo',
        acpSessionId: 'acp-secret',
        status: 'ready',
        title: 'Alpha',
        config: [],
        commands: [
          {
            name: 'compact',
            description: 'Compact conversation history',
            secretToken: SECRET,
          },
          {
            name: 'compact',
            description: 'Duplicate entry must be ignored',
          },
          {
            name: 'review',
            description: 'Agent native review',
          },
          {
            name: 'security-audit',
            description: 'Run security checklist',
            inputHint: '<scope>',
            kind: 'skill',
          },
        ],
      },
    ],
  ])

  let failCommandsList = false
  let malformedCommandsList = null
  let failSnapshot = false
  let switchRowDuringCommandsList = null

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, structuredClone(params)])
        switch (method) {
          case 'commands.list':
            if (switchRowDuringCommandsList) {
              const fn = switchRowDuringCommandsList
              switchRowDuringCommandsList = null
              fn()
            }
            if (failCommandsList) {
              throw new PortRequestError({ code: 'busy', message: `host busy ${SECRET}` })
            }
            if (malformedCommandsList === 'envelope') return { commands: 'invalid' }
            if (malformedCommandsList === 'item') return { commands: [{ name: 'bad/name' }] }
            return {
              commands: [
                {
                  name: 'review',
                  description: 'My custom review checklist',
                  inputHint: '[files]',
                  origin: { kind: 'user' },
                  file: SECRET_PATH,
                  extraSecret: SECRET,
                },
                {
                  name: 'audit',
                  description: 'User audit prompt',
                  origin: { kind: 'user' },
                },
                {
                  name: 'audit',
                  description: 'Security pack audit',
                  inputHint: '<target>',
                  origin: {
                    kind: 'plugin',
                    id: PLUGIN_ID,
                    name: 'sec',
                    title: 'Security Pack',
                  },
                  file: SECRET_PATH,
                },
                {
                  name: 'deploy-check',
                  description: 'Verify release readiness',
                  origin: {
                    kind: 'plugin',
                    id: PLUGIN_ID,
                    name: 'ops',
                    title: 'Ops Kit',
                  },
                },
              ],
              commandsDir: SECRET_PATH,
              secretMeta: SECRET,
            }

          case 'sessions.snapshot':
            if (failSnapshot) {
              throw new Error(`snapshot failed ${SECRET}`)
            }
            return {
              session: {
                id: params.sessionId,
                agentId: 'codex',
                projectPath: '/private/repo',
                status: 'ready',
                commands: [
                  {
                    name: 'plan',
                    description: 'Create a step-by-step plan',
                    kind: 'command',
                  },
                ],
                secret: SECRET,
              },
              entries: [],
              seq: 1,
              older: null,
              plan: null,
            }

          default:
            throw new Error(`unexpected host method: ${method}`)
        }
      },
    },
    sessionDirectory: {
      get: (sessionId) => summaries.get(sessionId),
    },
    listed: (sessionId) => summaries.has(sessionId),
    session: (rowId) => {
      const id = sessionsByRow.get(rowId)
      if (!id) throw new PreviewError('session_not_started')
      return id
    },
    recoverySession: (rowId) => replicaViews.get(rowId),
    emit: (id, data) => {
      emitted.push({ id, data })
    },
    locale: () => 'en',
    cloud: () => false,
    profile: 'test-profile',
  }

  const service = new CommandsService(ctx)
  const assertNoLeak = (value) => {
    const serialized = JSON.stringify(value)
    assert.equal(serialized.includes(SECRET), false, 'secret leaked')
    assert.equal(serialized.includes(SECRET_PATH), false, 'path leaked')
    assert.equal(serialized.includes(PLUGIN_ID), false, 'plugin id leaked')
    assert.equal(serialized.includes('sess-alpha'), false, 'sessionId leaked')
    assert.equal(serialized.includes('acp-secret'), false, 'acpSessionId leaked')
  }

  // 1. Bound session merges Kettu + agent commands, qualifies collisions, preserves skills, no leaks.
  const listed = await service.handle(0, 1, { action: 'list' })
  assertNoLeak(listed)
  assert.equal(listed.sessionBound, true)
  assert.equal(listed.agentId, 'claude-code')
  assert.equal(listed.agentName, 'Claude Code')
  assert.equal(listed.agentState, 'loaded')
  assert.deepEqual(
    listed.commands.map((c) => [c.name, c.kind, c.sourceKind, c.sourceLabel ?? null]),
    [
      ['user:review', 'command', 'user', null],
      ['user:audit', 'command', 'user', null],
      ['sec:audit', 'command', 'plugin', 'Security Pack'],
      ['deploy-check', 'command', 'plugin', 'Ops Kit'],
      ['compact', 'command', 'agent', 'Claude Code'],
      ['review', 'command', 'agent', 'Claude Code'],
      ['security-audit', 'skill', 'agent', 'Claude Code'],
    ],
  )
  assert.equal(listed.commands[0].inputHint, '[files]')
  assert.equal(listed.commands[6].inputHint, '<scope>')

  // 2. Draft row returns Kettu commands and marks agentState='draft' without snapshot RPC.
  const draft = await service.handle(1, 2, { action: 'list' })
  assertNoLeak(draft)
  assert.equal(draft.sessionBound, false)
  assert.equal(draft.agentState, 'draft')
  assert.deepEqual(
    draft.commands.map((c) => c.name),
    ['review', 'user:audit', 'sec:audit', 'deploy-check'],
  )

  // 3. Fallback to sessions.snapshot when replica view is unavailable, and surface snapshot failures honestly.
  sessionsByRow.set(2, 'sess-beta')
  const fromSnapshot = await service.handle(2, 3, { action: 'list' })
  assertNoLeak(fromSnapshot)
  assert.equal(fromSnapshot.sessionBound, true)
  assert.equal(fromSnapshot.agentId, 'codex')
  assert.equal(fromSnapshot.agentName, 'Codex')
  assert.equal(fromSnapshot.agentState, 'loaded')
  assert.equal(
    fromSnapshot.commands.some((c) => c.name === 'plan' && c.sourceKind === 'agent'),
    true,
  )

  failSnapshot = true
  const snapshotFailed = await service.handle(2, 4, { action: 'list' })
  failSnapshot = false
  assertNoLeak(snapshotFailed)
  assert.equal(snapshotFailed.agentState, 'failed')
  assert.equal(snapshotFailed.agentError, 'snapshot_failed')
  assert.equal(snapshotFailed.commands.length, 4)

  // 4. commands.list errors and malformed responses reject cleanly (never fake empty list).
  failCommandsList = true
  await assert.rejects(
    () => service.handle(0, 5, { action: 'list' }),
    (err) => {
      assert.equal(err.code, 'session_busy')
      assert.equal(String(err).includes(SECRET), false)
      return true
    },
  )
  failCommandsList = false

  malformedCommandsList = 'envelope'
  await assert.rejects(() => service.handle(0, 6, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedCommandsList = 'item'
  await assert.rejects(() => service.handle(0, 7, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedCommandsList = null

  // 5. Switching row session mid-flight rejects with conflict.
  switchRowDuringCommandsList = () => {
    sessionsByRow.set(0, 'sess-beta')
  }
  await assert.rejects(() => service.handle(0, 8, { action: 'list' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  sessionsByRow.set(0, 'sess-alpha')

  // 6. Archived session skips snapshot; fake-agent is blocked from live commands.
  sessionsByRow.set(3, 'sess-archived')
  const archived = await service.handle(3, 9, { action: 'list' })
  assert.equal(archived.agentState, 'archived')

  sessionsByRow.set(4, 'sess-fake')
  await assert.rejects(() => service.handle(4, 10, { action: 'list' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  // 7. Strict input validation rejects bad ids, tokens, extra fields, and unsupported actions.
  await assert.rejects(() => service.handle(-1, 11, { action: 'list' }), {
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(0, 0, { action: 'list' }), { code: 'invalid_token' })
  await assert.rejects(() => service.handle(0, 12, { action: 'list', extra: true }), {
    code: 'unexpected_field',
  })
  await assert.rejects(() => service.handle(0, 13, { action: 'runCommand', command: 'rm -rf /' }), {
    code: 'unsupported_op',
  })

  // 8. Push events invalidate watched rows without leaking session ids.
  emitted.length = 0
  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'sess-alpha',
      seq: 2,
      patches: [{ op: 'session.update', changes: { title: 'Only title changed' } }],
    },
  })
  assert.equal(emitted.length, 0)

  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'sess-alpha',
      seq: 3,
      patches: [{ op: 'session.update', changes: { commands: [] } }],
    },
  })
  assert.deepEqual(emitted, [{ id: 0, data: { event: 'changed', scope: 'session' } }])
  assertNoLeak(emitted)

  emitted.length = 0
  service.receive({ type: 'plugins.changed' })
  assert.equal(emitted.length >= 2, true)
  assert.equal(
    emitted.every((entry) => entry.data.event === 'changed' && entry.data.scope === 'all'),
    true,
  )

  // 9. Verify only strictly allowlisted read-only host methods were invoked.
  const methods = new Set(calls.map(([m]) => m))
  assert.deepEqual(methods, new Set(['commands.list', 'sessions.snapshot']))

  // 10. Closed service refuses further calls.
  await service.close()
  await assert.rejects(() => service.handle(0, 14, { action: 'list' }), {
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { mkdtemp, rm, writeFile } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const { runnerImport } = await import('vite')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-commands-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { CommandsService } from ${JSON.stringify(path.join(import.meta.dirname, 'live-commands.ts'))}\n` +
        `export { PreviewError } from ${JSON.stringify(path.join(import.meta.dirname, 'protocol.ts'))}\n` +
        `export { PortRequestError } from '@shared/port-rpc'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveCommands(module.CommandsService, module.PreviewError, module.PortRequestError)
    console.log('Live commands checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
