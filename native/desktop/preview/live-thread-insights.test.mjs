// Run alone with `node native/desktop/preview/live-thread-insights.test.mjs` or pass bundled exports.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'sk-ant-api03-insights-canary-99887766554433221100aaBB'

function makePortError(PortRequestError, code, message = code) {
  if (PortRequestError) return new PortRequestError({ code, message })
  const err = new Error(message)
  err.name = 'PortRequestError'
  err.code = code
  return err
}

export async function verifyLiveThreadInsights(
  ThreadInsightsService,
  rollupWireUsages,
  messageAnchor,
  PortRequestError,
  PreviewError,
) {
  const calls = []
  const emitted = []

  const bindings = new Map([
    [0, 'sess-root'],
    [1, 'sess-child'],
  ])
  const listed = new Set(['sess-root', 'sess-child', 'sess-archived'])
  const directory = new Map([
    [
      'sess-root',
      {
        id: 'sess-root',
        handle: 'h-root',
        agentId: 'claude-code',
        archivedAt: null,
        hostProjectPath: '/workspace/demo',
        scratch: false,
      },
    ],
    [
      'sess-child',
      {
        id: 'sess-child',
        handle: 'h-child',
        agentId: 'codex',
        archivedAt: null,
        hostProjectPath: '/workspace/demo',
        scratch: false,
      },
    ],
    [
      'sess-archived',
      {
        id: 'sess-archived',
        handle: 'h-archived',
        agentId: 'claude-code',
        archivedAt: 1_700_000_050_000,
        hostProjectPath: '/workspace/demo',
        scratch: false,
      },
    ],
    [
      'sess-fake',
      {
        id: 'sess-fake',
        handle: 'h-fake',
        agentId: 'fake',
        archivedAt: null,
        hostProjectPath: '/workspace/demo',
        scratch: false,
      },
    ],
  ])

  const byHandle = new Map([...directory.values()].map((item) => [item.handle, item]))

  let outputsCallCount = 0
  let translateCallCount = 0
  let pageWindowHandler = async () => ({
    entries: [
      {
        kind: 'user',
        id: 'u-1',
        content: [{ type: 'text', text: 'Rewritten prompt with extra context' }],
        at: 1_700_000_001_000,
        rewritten: {
          original: `Original unredacted prompt ${SECRET}`,
          by: [{ pluginId: 'ctx-helper', plugin: 'Context Helper' }],
        },
      },
      {
        kind: 'thought',
        id: 'th-1',
        markdown: `Let us inspect the token ${SECRET} safely.`,
        streaming: false,
        durationMs: 1250,
      },
      {
        kind: 'tool',
        id: 'tool-1',
        title: 'Read diff',
        toolKind: 'edit',
        status: 'completed',
        content: [
          { type: 'digest', of: 'diff', path: 'src/app.ts', size: 8192, added: 10, removed: 2 },
        ],
        locations: [{ path: 'src/app.ts', line: 42 }],
        permission: null,
        permissionResult: null,
      },
      {
        kind: 'tool',
        id: 'tool-md',
        title: 'Run build',
        toolKind: 'execute',
        status: 'completed',
        content: [{ type: 'markdown', markdown: 'Build finished cleanly' }],
        locations: [],
        permission: null,
        permissionResult: null,
      },
      {
        kind: 'tool',
        id: 'tool-ref',
        title: 'Attach artifact',
        toolKind: 'other',
        status: 'completed',
        content: [{ type: 'ref', ref: { kind: 'attachment', attachment: { name: 'report.pdf' } } }],
        locations: [],
        permission: null,
        permissionResult: null,
      },
    ],
    older: 10,
    newer: 50,
  })

  const ctx = {
    profile: 'test-profile',
    locale: () => 'zh-CN',
    cloud: () => false,
    emit(id, data) {
      emitted.push([id, data])
    },
    session(id) {
      const key = bindings.get(id)
      if (!key) throw new PreviewError('session_not_started')
      return key
    },
    listed(sessionId) {
      return listed.has(sessionId)
    },
    sessionDirectory: {
      get(sessionId) {
        return directory.get(sessionId)
      },
      handleOf(sessionId) {
        return directory.get(sessionId)?.handle
      },
      resolveHandle(handle) {
        const entry = byHandle.get(handle)
        if (!entry) return undefined
        return {
          id: entry.id,
          handle: entry.handle,
          archived: entry.archivedAt != null,
          hostProjectPath: entry.hostProjectPath,
          agentId: entry.agentId,
          scratch: entry.scratch,
        }
      },
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'sessions.pageWindow':
            return await pageWindowHandler(params)
          case 'sessions.page':
            return {
              entries: [
                {
                  kind: 'agent',
                  id: 'a-legacy',
                  markdown: 'Legacy page reply',
                  attachments: [],
                  streaming: false,
                },
              ],
              older: 0,
            }
          case 'sessions.snapshot':
            return {
              session: { id: params.sessionId, agentId: 'claude-code' },
              entries: [
                {
                  kind: 'thought',
                  id: 'th-snap',
                  markdown: 'Thinking in snapshot',
                  streaming: false,
                },
              ],
              older: 25,
            }
          case 'sessions.entry':
            if (params.entryId === 'u-1') {
              return {
                kind: 'user',
                id: 'u-1',
                content: [{ type: 'text', text: 'Rewritten prompt with extra context' }],
                at: 1_700_000_001_000,
                rewritten: {
                  original: `Original unredacted prompt ${SECRET}`,
                  by: [{ pluginId: 'ctx-helper', plugin: 'Context Helper' }],
                },
              }
            }
            if (params.entryId === 'th-1') {
              return {
                kind: 'thought',
                id: 'th-1',
                markdown: 'Raw thought text',
                streaming: false,
                durationMs: 900,
              }
            }
            return {
              kind: 'tool',
              id: params.entryId,
              title: 'Edit file',
              toolKind: 'edit',
              status: 'completed',
              description: 'Applied patch',
              rawInput: `{"token":"${SECRET}"}`,
              content: [
                {
                  type: 'diff',
                  path: 'src/app.ts',
                  oldText: '',
                  newText: '',
                  hunks: [
                    { oldStart: 1, newStart: 1, oldText: 'const a = 1', newText: 'const a = 2' },
                    { oldStart: 10, newStart: 10, oldText: 'const b = 3', newText: 'const b = 4' },
                  ],
                },
                { type: 'markdown', markdown: 'Done updating file.' },
                {
                  type: 'ref',
                  ref: { kind: 'link', uri: 'https://example.com/spec', name: 'Spec' },
                },
                {
                  type: 'ref',
                  ref: { kind: 'image', mimeType: 'image/png', data: SECRET },
                },
              ],
              locations: [{ path: 'src/app.ts', line: 12 }],
              permission: null,
              permissionResult: null,
            }
          case 'sessions.modelRequestsOverview':
            return {
              source: 'claude',
              requests: 6,
              costUsd: 0.1425,
              tokens: {
                input: 1200,
                cacheRead: 45000,
                cacheWrite: 3000,
                cacheWrite1h: 1000,
                output: 2100,
                reasoning: 600,
              },
              system: {
                kind: 'system',
                blocks: [{ preview: `System prompt with ${SECRET}`, chars: 4200 }],
                groups: [{ kind: 'mcp', name: 'github', tools: ['list_prs', 'read_issue'] }],
                toolCount: 14,
                changes: [{ at: 1_700_000_009_000, added: ['read_issue'], removed: [] }],
              },
              turns: { t1: 1, t2: 2 },
            }
          case 'sessions.outputs':
            outputsCallCount++
            return {
              artifacts: [{ id: 'art_1', title: 'Architecture Notes' }],
              references: ['https://github.com/org/repo/pull/42'],
              reply: `Completed analysis without leaking ${SECRET}.`,
              turnMs: 4320,
              plan: [
                { content: 'Inspect protocol', priority: 'high', status: 'completed' },
                { content: 'Write tests', priority: 'medium', status: 'in_progress' },
              ],
              turnStartedAt: 1_700_000_000_000,
            }
          case 'sessions.outline':
            return {
              entries: [
                {
                  pos: 0,
                  entryId: 'u-1',
                  text: 'Original prompt',
                  title: null,
                  body: 'Original prompt body',
                  at: 1_700_000_001_000,
                },
              ],
            }
          case 'sessions.outlineTitles':
            return {
              titles: [{ pos: 0, title: 'Protocol reconciliation summary' }],
            }
          case 'sessions.translateThought':
            translateCallCount++
            return {
              translation: '让我们安全地检查上下文。',
              agent: 'claude-code',
              model: 'claude-haiku-4-5',
              fallbackFrom: null,
            }
          case 'sessions.usages':
            return {
              sessions: [
                {
                  sessionId: 'sess-root',
                  usage: {
                    used: 12000,
                    size: 200000,
                    cost: { amount: 0.12, currency: 'USD', source: 'reported' },
                    tokens: {
                      total: 15000,
                      input: 1000,
                      output: 2000,
                      thought: 400,
                      cacheRead: 11000,
                      cacheWrite: 1000,
                    },
                  },
                },
                {
                  sessionId: 'sess-child',
                  usage: {
                    used: 4000,
                    size: 200000,
                    cost: { amount: 0.03, currency: 'USD', source: 'estimated', partial: true },
                    tokens: {
                      total: 5000,
                      input: 500,
                      output: 1000,
                      thought: null,
                      cacheRead: 3500,
                      cacheWrite: null,
                    },
                  },
                },
                {
                  sessionId: 'sess-archived',
                  usage: null,
                },
              ],
            }
          case 'sessions.contextEstimates':
            return {
              skills: [{ name: 'scientific-writing', tokens: 1240 }],
              mcpServers: [
                { name: 'kettu', tokens: 2450 },
                { name: 'custom', tokens: null },
              ],
            }
          default:
            throw new Error(`unexpected method ${method}`)
        }
      },
    },
  }

  const service = new ThreadInsightsService(ctx)

  // 1. Validation & security boundaries.
  await assert.rejects(() => service.handle(-1, 1, { action: 'outputs' }), {
    name: 'PreviewError',
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(0, 0, { action: 'outputs' }), {
    name: 'PreviewError',
    code: 'invalid_token',
  })
  await assert.rejects(() => service.handle(0, 1, { action: 'outputs', sessionId: 'sess-root' }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })
  await assert.rejects(() => service.handle(0, 2, { action: 'outputs', handle: 'h-fake' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await assert.rejects(
    () => service.handle(0, 3, { action: 'outlineTitles', handle: 'h-archived' }),
    { name: 'PreviewError', code: 'session_closed' },
  )
  await assert.rejects(() => service.handle(0, 4, { action: 'pageWindow', before: 50 }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  assert.equal(calls.length, 0)

  // 2. pageWindow (bounded window + legacy rewritten archive safety + thought + digested tool + redaction).
  const winRes = await service.handle(0, 10, {
    action: 'pageWindow',
    before: 50,
    from: 10,
    alignTurn: true,
  })
  assert.equal(winRes.action, 'pageWindow')
  assert.equal(winRes.handle, 'h-root')
  assert.equal(winRes.older, 10)
  assert.equal(winRes.newer, 50)
  assert.equal(winRes.entries.length, 5)
  assert.equal(winRes.entries[0].entryId, 'u-1')
  assert.equal(winRes.entries[0].kind, 'user')
  assert.equal(winRes.entries[0].text, 'Rewritten prompt with extra context')
  assert.equal('rewritten' in winRes.entries[0], false)
  const serializedLegacyWinEntry = JSON.stringify(winRes.entries[0])
  assert.ok(!serializedLegacyWinEntry.includes('Original unredacted prompt'))
  assert.ok(!serializedLegacyWinEntry.includes(SECRET))
  assert.ok(!serializedLegacyWinEntry.includes('ctx-helper'))
  assert.ok(!serializedLegacyWinEntry.includes('Context Helper'))
  assert.equal(winRes.entries[1].kind, 'thought')
  assert.equal(winRes.entries[1].translatable, true)
  assert.ok(!winRes.entries[1].text.includes(SECRET))
  assert.equal(winRes.entries[2].hasDigest, true)
  assert.equal(winRes.entries[3].text, 'Build finished cleanly')
  assert.equal(winRes.entries[4].text, 'report.pdf')

  // Latest snapshot mode via pageWindow({ latest: true }).
  const latestRes = await service.handle(0, 11, { action: 'pageWindow', latest: true })
  assert.equal(latestRes.older, 25)
  assert.equal(latestRes.entries[0].entryId, 'th-snap')

  // 3. entry by opaque anchor (resolved from pageWindow cache) + redaction of rawInput.
  const toolAnchor = messageAnchor('sess-root', 'tool-1')
  const entryRes = await service.handle(0, 12, { action: 'entry', anchor: toolAnchor })
  assert.equal(entryRes.action, 'entry')
  assert.equal(entryRes.entry.entryId, 'tool-1')
  assert.equal(entryRes.entry.anchor, toolAnchor)
  assert.ok(!entryRes.entry.rawInput.includes(SECRET))
  assert.ok(!JSON.stringify(entryRes.entry).includes(SECRET))
  assert.equal(entryRes.entry.contentItems.length, 4)
  assert.equal(entryRes.entry.contentItems[0].kind, 'diff')
  assert.ok(entryRes.entry.contentItems[0].oldText.includes('const a = 1'))
  assert.ok(entryRes.entry.contentItems[0].newText.includes('const b = 4'))
  assert.equal(entryRes.entry.contentItems[1].kind, 'markdown')
  assert.equal(entryRes.entry.contentItems[1].text, 'Done updating file.')
  assert.equal(entryRes.entry.contentItems[2].kind, 'text')
  assert.equal(entryRes.entry.contentItems[2].text, 'Spec (https://example.com/spec)')
  assert.equal(entryRes.entry.contentItems[3].kind, 'text')
  assert.equal(entryRes.entry.contentItems[3].text, 'image/png')
  assert.equal(entryRes.entry.locations[0].line, 12)

  // Legacy archived user entry with `rewritten` still reads cleanly without exporting plugin metadata or raw original text.
  const userAnchor = messageAnchor('sess-root', 'u-1')
  const userEntryRes = await service.handle(0, 121, { action: 'entry', anchor: userAnchor })
  assert.equal(userEntryRes.action, 'entry')
  assert.equal(userEntryRes.entry.entryId, 'u-1')
  assert.equal(userEntryRes.entry.kind, 'user')
  assert.equal(userEntryRes.entry.text, 'Rewritten prompt with extra context')
  assert.equal('rewritten' in userEntryRes.entry, false)
  const serializedLegacyFullEntry = JSON.stringify(userEntryRes.entry)
  assert.ok(!serializedLegacyFullEntry.includes('Original unredacted prompt'))
  assert.ok(!serializedLegacyFullEntry.includes(SECRET))
  assert.ok(!serializedLegacyFullEntry.includes('ctx-helper'))
  assert.ok(!serializedLegacyFullEntry.includes('Context Helper'))

  // 4. modelRequestsOverview + redaction of system block preview.
  const overviewRes = await service.handle(0, 13, { action: 'modelRequestsOverview' })
  assert.equal(overviewRes.available, true)
  assert.equal(overviewRes.overview.requests, 6)
  assert.equal(overviewRes.overview.turnCount, 2)
  assert.equal(overviewRes.overview.tokens.cacheWrite1h, 1000)
  assert.ok(!overviewRes.overview.system.blocks[0].preview.includes(SECRET))

  // 5. outputs + cache hit + invalidation on session.summary.
  const out1 = await service.handle(0, 14, { action: 'outputs' })
  const out2 = await service.handle(0, 15, { action: 'outputs' })
  assert.equal(outputsCallCount, 1)
  assert.equal(out1.outputs.artifacts[0].title, 'Architecture Notes')
  assert.ok(!out1.outputs.reply.includes(SECRET))
  assert.deepEqual(out2.outputs, out1.outputs)

  // Archived handle allowed for outputs.
  const archivedOut = await service.handle(0, 16, { action: 'outputs', handle: 'h-archived' })
  assert.equal(archivedOut.handle, 'h-archived')

  // Live summary invalidates outputs cache and emits stale push.
  emitted.length = 0
  service.receive({
    type: 'session.summary',
    summary: { id: 'sess-root', updatedAt: 1_700_000_999_000 },
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0][0], 0)
  assert.equal(emitted[0][1].event, 'stale')
  assert.equal(emitted[0][1].handle, 'h-root')
  await service.handle(0, 17, { action: 'outputs' })
  assert.equal(outputsCallCount, 3)

  // 6. outline + outlineTitles (links pos -> anchor from outline).
  const outlineRes = await service.handle(0, 18, { action: 'outline' })
  assert.equal(outlineRes.entries.length, 1)
  const expectedU1Anchor = messageAnchor('sess-root', 'u-1')
  assert.equal(outlineRes.entries[0].anchor, expectedU1Anchor)
  const titlesRes = await service.handle(0, 19, { action: 'outlineTitles' })
  assert.equal(titlesRes.titles.length, 1)
  assert.equal(titlesRes.titles[0].anchor, expectedU1Anchor)
  assert.equal(titlesRes.titles[0].title, 'Protocol reconciliation summary')

  // 7. translateThought (explicit text, auto-cached, and omitted-text fallback via sessions.entry).
  const tr1 = await service.handle(0, 20, {
    action: 'translateThought',
    entryId: 'th-1',
    text: 'Check context carefully.',
    language: 'zh-CN',
  })
  assert.equal(tr1.cached, false)
  assert.equal(tr1.translation, '让我们安全地检查上下文。')
  assert.equal(translateCallCount, 1)

  const tr2 = await service.handle(0, 21, {
    action: 'translateThought',
    entryId: 'th-1',
    text: 'Check context carefully.',
    language: 'zh-CN',
  })
  assert.equal(tr2.cached, true)
  assert.equal(translateCallCount, 1)

  const tr3 = await service.handle(0, 22, {
    action: 'translateThought',
    anchor: messageAnchor('sess-root', 'th-1'),
  })
  assert.equal(tr3.language, 'zh-CN')
  assert.equal(translateCallCount, 2)

  // 8. usages (opaque handles only, no sessionId leak, accurate rollup).
  const usagesRes = await service.handle(0, 23, {
    action: 'usages',
    handles: ['h-root', 'h-child', 'h-archived'],
  })
  assert.equal(usagesRes.items.length, 3)
  assert.ok(!JSON.stringify(usagesRes).includes('sess-root'))
  assert.equal(usagesRes.rollup.memberCount, 3)
  assert.equal(usagesRes.rollup.tokensKnown, 2)
  assert.equal(usagesRes.rollup.tokensMissing, 1)
  assert.equal(usagesRes.rollup.tokensPartial, true)
  assert.equal(usagesRes.rollup.totalTokens, 20000)
  assert.equal(usagesRes.rollup.inputTokens, 17000)
  assert.equal(usagesRes.rollup.outputTokens, 3000)
  assert.equal(usagesRes.rollup.cacheReadTokens, 14500)
  assert.equal(usagesRes.rollup.cacheWriteTokens, 1000)
  assert.equal(usagesRes.rollup.costKnown, 2)
  assert.equal(usagesRes.rollup.costPartial, true)
  assert.deepEqual(usagesRes.rollup.costs, [{ currency: 'USD', amount: 0.15, estimated: true }])

  // Standalone rollup helper check.
  const emptyRollup = rollupWireUsages([])
  assert.equal(emptyRollup.totalTokens, null)
  assert.deepEqual(emptyRollup.costs, [])

  // 9. contextEstimates.
  const estRes = await service.handle(0, 24, { action: 'contextEstimates' })
  assert.equal(estRes.estimates.skills[0].tokens, 1240)
  assert.equal(estRes.estimates.mcpServers.length, 2)
  assert.equal(estRes.estimates.mcpServers[1].tokens, null)

  // 10. Removed sendOriginal action is rejected before reaching the host port.
  const callsBeforeSendOriginal = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 25, {
        action: 'sendOriginal',
        anchor: expectedU1Anchor,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.equal(calls.length, callsBeforeSendOriginal)

  // 11. Legacy host fallback for pageWindow when host returns duck-typed PortRequestError unknown_method.
  pageWindowHandler = async () => {
    throw makePortError(null, 'unknown_method', 'Unknown method: sessions.pageWindow')
  }
  const legacyRes = await service.handle(0, 26, {
    action: 'pageWindow',
    before: 500,
    from: 100,
  })
  assert.equal(legacyRes.entries[0].entryId, 'a-legacy')
  assert.equal(legacyRes.newer, 300)

  // Legacy host without `from` rejects with unsupported_op.
  await assert.rejects(
    () => service.handle(0, 27, { action: 'pageWindow', before: 500, entryId: 'u-1' }),
    { name: 'PreviewError', code: 'unsupported_op' },
  )

  // 12. session.patches updates anchor map + emits stale using real Patch ops; session.removed emits cleared.
  emitted.length = 0
  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'sess-root',
      seq: 1,
      patches: [
        {
          op: 'entry.add',
          entry: { kind: 'thought', id: 'th-live', markdown: 'Live thought', streaming: false },
        },
      ],
    },
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0][1].event, 'stale')
  assert.ok(emitted[0][1].kinds.includes('entries'))

  // Anchor remembered from `entry.add` resolves cleanly on subsequent `sessions.entry`.
  const liveAnchor = messageAnchor('sess-root', 'th-live')
  const liveEntryRes = await service.handle(0, 271, { action: 'entry', anchor: liveAnchor })
  assert.equal(liveEntryRes.entry.entryId, 'th-live')

  // `session.update` emits overview/context/usages staleness.
  emitted.length = 0
  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'sess-root',
      seq: 2,
      patches: [{ op: 'session.update', changes: { status: 'idle' } }],
    },
  })
  assert.equal(emitted.length, 1)
  assert.ok(emitted[0][1].kinds.includes('modelRequestsOverview'))
  assert.ok(emitted[0][1].kinds.includes('contextEstimates'))
  assert.ok(emitted[0][1].kinds.includes('usages'))

  // `thread.reset` emits entries/outline staleness.
  emitted.length = 0
  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'sess-root',
      seq: 3,
      patches: [{ op: 'thread.reset' }],
    },
  })
  assert.equal(emitted.length, 1)
  assert.ok(emitted[0][1].kinds.includes('outline'))

  emitted.length = 0
  service.receive({ type: 'session.removed', sessionId: 'sess-root' })
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0], [0, { event: 'cleared', handle: 'h-root' }])

  // 13. close() blocks further requests cleanly.
  await service.close()
  await assert.rejects(() => service.handle(0, 28, { action: 'outputs' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: insightsMod }, { module: rpcMod }, { module: protoMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-thread-insights.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
  ])
  await verifyLiveThreadInsights(
    insightsMod.ThreadInsightsService,
    insightsMod.rollupWireUsages,
    protoMod.messageAnchor,
    rpcMod.PortRequestError,
    protoMod.PreviewError,
  )
  console.log('Live thread insights checks passed.')
}
