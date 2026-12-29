// Run alone with `node native/desktop/preview/protocol.test.mjs`.
// Targeted regression tests for streaming assistant/thinking tail-append diffs.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import path from 'node:path'

function baseInfo(overrides = {}) {
  return {
    title: 'Stream',
    createdAt: 1,
    updatedAt: 2,
    turnStartedAt: 1,
    suggestion: null,
    model: null,
    effort: null,
    mode: null,
    contextPercent: null,
    contextUsed: null,
    contextSize: null,
    context: null,
    usage: null,
    plan: null,
    ...overrides,
  }
}

function snap(messages, overrides = {}) {
  return {
    info: baseInfo(),
    messages,
    running: true,
    more: false,
    queue: [],
    paused: false,
    ...overrides,
  }
}

function applyWireDiff(previous, diff) {
  const next = previous.slice(0, diff.from).map((msg) => ({ ...msg }))
  if (diff.append) {
    const { index, kind, anchor, baseBytes, text } = diff.append
    assert.ok(index < diff.from)
    assert.ok(text.length > 0)
    const target = next[index]
    assert.ok(target)
    assert.equal(target.anchor, anchor)
    if (kind === 'assistant') {
      assert.equal(target.kind, 'assistant')
      assert.equal(Buffer.byteLength(target.text, 'utf8'), baseBytes)
      target.text += text
    } else {
      assert.equal(target.kind, 'tool')
      assert.equal(target.title, 'Thinking')
      assert.equal(target.info, undefined)
      assert.equal(Buffer.byteLength(target.body, 'utf8'), baseBytes)
      target.body += text
    }
  }
  return [...next, ...diff.messages]
}

export function verifyStreamAppendProtocol({
  diffThreadMessages,
  encodeAdapterResponse,
  MessageMapper,
  ThreadWireMapper,
}) {
  const a1 = 'a'.repeat(64)
  const a2 = 'b'.repeat(64)
  const u1 = 'c'.repeat(64)
  const t1 = 'd'.repeat(64)

  // 1. Default mode (allowAppend = false) stays compatible with v1 test-host frames.
  const prevAssistant = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'assistant', anchor: a1, text: 'Hello' },
  ])
  const nextAssistant = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'assistant', anchor: a1, text: 'Hello 世界 🚀\u2028!' },
  ])
  const v1Diff = diffThreadMessages(prevAssistant, nextAssistant)
  assert.deepEqual(v1Diff, {
    from: 1,
    messages: [{ kind: 'assistant', anchor: a1, text: 'Hello 世界 🚀\u2028!' }],
  })
  assert.equal('append' in v1Diff, false)

  // 2. Live mode (allowAppend = true) emits only the UTF-8 suffix and exact baseBytes.
  const appendDiff = diffThreadMessages(prevAssistant, nextAssistant, false, true)
  assert.deepEqual(appendDiff, {
    from: 2,
    messages: [],
    append: {
      index: 1,
      kind: 'assistant',
      anchor: a1,
      baseBytes: 5,
      text: ' 世界 🚀\u2028!',
    },
  })
  assert.deepEqual(applyWireDiff(prevAssistant.messages, appendDiff), nextAssistant.messages)

  // Encoded line escapes U+2028/U+2029 and parses back with exact UTF-8 byte lengths.
  const encoded = encodeAdapterResponse({
    v: 1,
    op: 'thread',
    id: 0,
    ...appendDiff,
    info: nextAssistant.info,
    running: true,
    more: false,
    queue: [],
    paused: false,
  })
  assert.equal(encoded.includes('\u2028'), false)
  assert.equal(JSON.parse(encoded).append.text, ' 世界 🚀\u2028!')

  // 3. Thinking append + newly added trailing assistant message in the same batch.
  const prevThinking = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'tool', anchor: t1, title: 'Thinking', body: 'step 1' },
  ])
  const nextThinkingAndReply = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'tool', anchor: t1, title: 'Thinking', body: 'step 1\nstep 2' },
    { kind: 'assistant', anchor: a1, text: 'Answer' },
  ])
  const combinedDiff = diffThreadMessages(prevThinking, nextThinkingAndReply, false, true)
  assert.deepEqual(combinedDiff, {
    from: 2,
    messages: [{ kind: 'assistant', anchor: a1, text: 'Answer' }],
    append: {
      index: 1,
      kind: 'thinking',
      anchor: t1,
      baseBytes: 6,
      text: '\nstep 2',
    },
  })
  assert.deepEqual(
    applyWireDiff(prevThinking.messages, combinedDiff),
    nextThinkingAndReply.messages,
  )

  // 4. Rewritten prefix, truncation, anchor swap, and non-text diffs never use append.
  const rewritten = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'assistant', anchor: a1, text: 'HELLO world' },
  ])
  const rewrittenDiff = diffThreadMessages(prevAssistant, rewritten, false, true)
  assert.equal(rewrittenDiff.from, 1)
  assert.equal('append' in rewrittenDiff, false)
  assert.deepEqual(rewrittenDiff.messages, [rewritten.messages[1]])

  const truncated = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'assistant', anchor: a1, text: 'Hel' },
  ])
  const truncatedDiff = diffThreadMessages(prevAssistant, truncated, false, true)
  assert.equal(truncatedDiff.from, 1)
  assert.equal('append' in truncatedDiff, false)

  const anchorSwap = snap([
    { kind: 'user', anchor: u1, text: 'hi' },
    { kind: 'assistant', anchor: a2, text: 'Hello more' },
  ])
  const anchorSwapDiff = diffThreadMessages(prevAssistant, anchorSwap, false, true)
  assert.equal(anchorSwapDiff.from, 1)
  assert.equal('append' in anchorSwapDiff, false)

  // A real tool titled "Thinking" with `info` must never emit a thinking append.
  const toolBefore = snap([
    {
      kind: 'tool',
      anchor: t1,
      title: 'Thinking',
      body: 'run',
      info: { kind: 'other', status: 'in_progress', path: null, changes: [] },
    },
  ])
  const toolAfter = snap([
    {
      kind: 'tool',
      anchor: t1,
      title: 'Thinking',
      body: 'run done',
      info: { kind: 'other', status: 'completed', path: null, changes: [] },
    },
  ])
  const toolDiff = diffThreadMessages(toolBefore, toolAfter, false, true)
  assert.equal(toolDiff.from, 0)
  assert.equal('append' in toolDiff, false)

  // A progress update has no thread row, but a tool named Plan keeps its status and anchor.
  {
    const mapper = new MessageMapper(null, true)
    const plan = { kind: 'plan', id: 'p', items: [{ content: 'Review', status: 'in_progress' }] }
    const tool = {
      kind: 'tool',
      id: 't',
      title: 'Plan',
      toolKind: 'other',
      status: 'failed',
      permission: null,
      permissionResult: null,
      content: [],
      locations: [],
    }
    const info = baseInfo()
    const messages = mapper.mapThread(
      { session: { id: 'session' }, order: ['p', 't'], byId: { p: plan, t: tool } },
      info,
    )
    assert.equal(mapper.entry(plan, 'session'), null)
    assert.deepEqual(info.taskPlan, { current: true, body: '[>] Review' })
    assert.deepEqual(messages, [mapper.entry(tool, 'session')])
    assert.equal(messages[0].info.status, 'failed')
  }

  // User messages and permission cards never emit append.
  const userBefore = snap([{ kind: 'user', anchor: u1, text: 'hi' }])
  const userAfter = snap([{ kind: 'user', anchor: u1, text: 'hi there' }])
  const userDiff = diffThreadMessages(userBefore, userAfter, false, true)
  assert.equal('append' in userDiff, false)

  // A stored message and a live patch retain the same footer without leaking a device id.
  {
    const mapper = new MessageMapper(null, true)
    const user = {
      id: 'prompt',
      kind: 'user',
      content: [{ type: 'text', text: 'hi' }],
      at: 1_700_000_000_000,
      device: { id: 'private-device-id', name: 'iPad\n Pro' },
    }
    const live = mapper.entry(user, 'session')
    assert.equal(live.deviceName, 'iPad Pro')
    assert.equal(live.at, user.at)
    assert.equal(live.noEdit, true)
    assert.ok(!JSON.stringify(live).includes(user.device.id))
    const supplement = { ...user, id: 'more', steered: true, device: undefined }
    const end = { kind: 'turn_end', id: 'end', stopReason: 'cancelled', durationMs: 460 }
    const stored = mapper.mapThread({
      session: { id: 'session' },
      order: ['prompt', 'more', 'end'],
      byId: { prompt: user, more: supplement, end },
    })
    assert.deepEqual(stored[0], { ...live, turnEnd: { stopReason: 'cancelled', durationMs: 460 } })
    assert.equal(stored[1].steered, true)
    assert.equal(stored[1].turnEnd, undefined)
    for (const change of [{ at: user.at + 1 }, { deviceName: 'Phone' }, { steered: true }]) {
      const updated = { ...live, ...change }
      const diff = diffThreadMessages(snap([live]), snap([updated]), false, true)
      assert.deepEqual(diff.messages, [updated])
      assert.equal(diff.from, 0)
    }
    const invalid = mapper.entry({ ...user, at: 0.5, device: { name: '  ', id: 'x' } }, 'session')
    assert.equal(invalid.at, undefined)
    assert.equal(invalid.deviceName, undefined)
  }

  // 5. Split UTF-16 surrogate pair falls back to full replacement cleanly, then resumes append.
  const splitHigh = snap([{ kind: 'assistant', anchor: a1, text: 'hi\uD83D' }])
  const splitComplete = snap([{ kind: 'assistant', anchor: a1, text: 'hi\uD83D\uDE00' }])
  const splitMore = snap([{ kind: 'assistant', anchor: a1, text: 'hi\uD83D\uDE00!' }])
  const splitFallback = diffThreadMessages(splitHigh, splitComplete, false, true)
  assert.equal(splitFallback.from, 0)
  assert.equal('append' in splitFallback, false)
  const resumed = diffThreadMessages(splitComplete, splitMore, false, true)
  assert.deepEqual(resumed, {
    from: 1,
    messages: [],
    append: {
      index: 0,
      kind: 'assistant',
      anchor: a1,
      baseBytes: 6,
      text: '!',
    },
  })

  // 6. forceFull always replays from 0 without append.
  const full = diffThreadMessages(prevAssistant, nextAssistant, true, true)
  assert.equal(full.from, 0)
  assert.equal('append' in full, false)
  assert.deepEqual(full.messages, nextAssistant.messages)

  // 7. User entries carrying from.handoff map to bot_handoff_result review cards in live mode,
  // while ordinary user entries stay plain user messages and never resolve as review cards.
  if (ThreadWireMapper) {
    const mapper = new ThreadWireMapper(null, true)
    const plainUser = { kind: 'user', id: 'u-plain', content: [{ type: 'text', text: 'hello' }] }
    const handoffUser = {
      kind: 'user',
      id: 'u-ho-1',
      content: [{ type: 'text', text: 'Internal handoff prompt text' }],
      from: {
        sessionId: 'sess-bot-main',
        title: 'Ops Bot',
        ended: { agentName: 'Codex', stopReason: 'end_turn' },
        handoff: {
          id: 'ho-1',
          botId: 'bot-ops-1',
          name: 'Ops Bot',
          title: 'Check staging latency',
          status: 'completed',
          result: 'Latency is 42ms p95.',
          tookMs: 8_200,
          files: [{ name: 'latency.csv', path: 'reports/latency.csv', bytes: 1_536 }],
        },
      },
    }
    assert.deepEqual(mapper.entry(plainUser, 'sess-1')?.kind, 'user')
    assert.equal(mapper.review(plainUser, 'sess-1'), null)
    const mappedHandoff = mapper.entry(handoffUser, 'sess-1')
    assert.equal(mappedHandoff?.kind, 'tool')
    assert.equal(mappedHandoff?.info?.review?.kind, 'bot_handoff_result')
    assert.equal(mappedHandoff?.info?.review?.botHandoffResult?.botName, 'Ops Bot')
    assert.equal(mappedHandoff?.info?.review?.botHandoffResult?.files?.[0]?.name, 'latency.csv')
    assert.ok(!JSON.stringify(mappedHandoff).includes('bot-ops-1'))
    assert.ok(!JSON.stringify(mappedHandoff).includes('reports/latency.csv'))
    assert.deepEqual(mapper.review(handoffUser, 'sess-1'), mappedHandoff)
  }

  // Image placeholders are distinct from permissions, generic tools and completed media.
  {
    const mapper = new MessageMapper(null, true)
    const project = (overrides) =>
      mapper.entry(
        {
          kind: 'tool',
          id: 'generate',
          title: 'Generate image',
          description: 'private prompt',
          toolKind: 'other',
          status: 'in_progress',
          content: [],
          locations: [],
          permission: null,
          permissionResult: null,
          ...overrides,
        },
        'session',
      )
    const drawing = project({})
    assert.equal(drawing.info.drawing, 'drawing')
    assert.equal(drawing.info.images, undefined)
    assert.ok(!JSON.stringify(drawing).includes('private'))
    for (const [error, expected] of [
      ['content_policy', 'refused'],
      ['deadline exceeded', 'timeout'],
      ['connection was reset', 'connection'],
      ['Image generation usage limit reached', 'quota'],
      ['图片生成额度已用完 · 18:00 重置', 'quota'],
      ['unknown', 'failed'],
    ]) {
      const failure = project({
        title: '生成图片',
        status: 'failed',
        content: [{ type: 'markdown', markdown: error + ' private detail' }],
      })
      assert.equal(failure.info.drawing, expected)
      assert.ok(!JSON.stringify(failure).includes('private'))
      const diff = diffThreadMessages(snap([drawing]), snap([failure]), false, true)
      assert.deepEqual(diff.messages, [failure])
    }
    for (const other of [
      { status: 'pending' },
      { status: 'cancelled' },
      { status: 'completed' },
      { title: 'acme: generate_image' },
      { title: 'Read Generate image' },
      { toolKind: 'execute' },
      { rawInput: 'run' },
      { locations: [{ path: 'existing.png' }] },
    ]) {
      assert.equal(project(other).info.drawing, undefined)
    }
    assert.equal(project({ permissionResult: 'cancelled' }).kind, 'permission')
    const completed = project({ status: 'completed', locations: [{ path: 'result.png' }] })
    assert.equal(completed.info.generatedImages, true)
    assert.equal(completed.info.drawing, undefined)
  }

  // An MCP display hint changes the summary, never the tool kind used by plugin filters.
  {
    const mapper = new MessageMapper(null, true)
    const project = (title, rawInput, toolKind = 'execute') =>
      mapper.entry(
        {
          id: 'call',
          kind: 'tool',
          title,
          rawInput,
          toolKind,
          status: 'completed',
          content: [],
          locations: [],
          permission: null,
          permissionResult: null,
        },
        'session',
      ).info
    const memory = JSON.stringify({ id: 'gpui-windows', unrelated: 'private' })
    assert.deepEqual(project('kettu: read_memory', memory), {
      kind: 'execute',
      status: 'completed',
      mcpDisplay: { kettuTool: 'read_memory', memoryId: 'gpui-windows' },
      path: null,
      changes: [],
    })
    assert.equal(project('Run Get-Content README.md').mcpDisplay, undefined)
    assert.equal(project('kettu: read_memory', memory, 'read').kind, 'read')
    assert.deepEqual(project('mcp__other__read_memory', memory).mcpDisplay, {})
    assert.deepEqual(project('kettu: read_memory', '{"id":"a/b"}').mcpDisplay, {
      kettuTool: 'read_memory',
    })
  }

  // Git markers keep full copy targets separate from the visible transcript.
  {
    const mapper = new MessageMapper(null, true)
    const git = (event, data) =>
      mapper.entry({ kind: 'git', id: `git-${event}`, event, ...data }, 'sess-1')
    const oid = 'd5e44a9' + 'a'.repeat(33)
    const commits = git('commit', {
      commits: [
        { oid, subject: 'Adjust transitions\n  and delay' },
        { oid: 'b'.repeat(64), subject: '' },
        { oid: 'abc1234', subject: 'token=hidden' },
      ],
      more: 2,
    })
    assert.equal(commits.kind, 'tool')
    assert.equal(commits.info.review.kind, 'git')
    assert.equal(commits.info.review.gitCommitCount, 5)
    assert.deepEqual(commits.info.review.rows, [
      { label: 'd5e44a9', oid, value: 'Adjust transitions and delay', mono: true },
      { label: 'bbbbbbb', oid: 'b'.repeat(64), value: '', mono: true },
      { label: 'abc1234', value: 'token=[redacted]', mono: true },
    ])
    assert.ok(commits.body.includes('d5e44a9: Adjust transitions and delay'))
    assert.ok(!commits.body.includes(oid))
    assert.ok(!JSON.stringify(commits).includes('hidden'))
    const push = git('push', { upstream: 'origin/main', count: 3 }).info.review
    assert.equal(push.gitCommitCount, 3)
    assert.equal(push.rows[0].value, 'origin/main')
    const branch = git('branch', { branch: 'feat/transitions' }).info.review
    assert.equal(branch.rows[0].value, 'feat/transitions')
    const pr = git('pull_request', { url: 'https://example.org/org/app/pull/42?ref=private' })
    assert.equal(pr.info.review.rows[0].value, 'https://example.org/org/app/pull/42')
    assert.ok(!JSON.stringify(pr).includes('private'))
  }

  // Separator notices (backgroundEnded, restarted, runsOn) project to marker dividers.
  {
    const mapper = new MessageMapper(null, true)
    const entries = [
      { kind: 'user', id: 'u1', content: [{ type: 'text', text: 'run checks' }] },
      {
        kind: 'agent',
        id: 'a1',
        markdown: 'Waiting for background tests',
        attachments: [],
        streaming: false,
      },
      {
        kind: 'notice',
        id: 'n-bg',
        severity: 'info',
        title: '后台任务结束',
        backgroundEnded: true,
      },
      { kind: 'agent', id: 'a2', markdown: 'All passed', attachments: [], streaming: false },
      { kind: 'turn_end', id: 'e2', stopReason: 'end_turn', durationMs: 1200 },
      {
        kind: 'notice',
        id: 'n-restart',
        severity: 'info',
        title: 'Session restarted',
        description: 'Added 2 tools',
        restarted: true,
      },
      {
        kind: 'notice',
        id: 'n-provider',
        severity: 'info',
        title: 'Now runs on GLM',
        runsOn: { providerId: 'glm' },
      },
      {
        kind: 'notice',
        id: 'n-dismissed',
        severity: 'info',
        title: 'Ignored',
        backgroundEnded: true,
        dismissed: true,
      },
      {
        kind: 'notice',
        id: 'n-plain',
        severity: 'info',
        title: 'Note',
        description: 'Plain details',
      },
    ]
    const projected = mapper.mapThread({
      session: { id: 'sess-bg' },
      order: entries.map((e) => e.id),
      byId: Object.fromEntries(entries.map((e) => [e.id, e])),
    })
    assert.equal(projected.length, 7)
    assert.equal(projected[1].kind, 'assistant')
    assert.equal(projected[1].turnEnd, undefined)
    assert.deepEqual(
      { kind: projected[2].kind, text: projected[2].text, roundBreak: projected[2].roundBreak },
      { kind: 'marker', text: '后台任务结束', roundBreak: true },
    )
    assert.equal(projected[3].kind, 'assistant')
    assert.deepEqual(projected[3].turnEnd, { stopReason: 'end_turn', durationMs: 1200 })
    assert.deepEqual(
      { kind: projected[4].kind, text: projected[4].text, roundBreak: projected[4].roundBreak },
      { kind: 'marker', text: 'Session restarted \u00b7 Added 2 tools', roundBreak: undefined },
    )
    assert.deepEqual(
      { kind: projected[5].kind, text: projected[5].text, roundBreak: projected[5].roundBreak },
      { kind: 'marker', text: 'Now runs on GLM', roundBreak: undefined },
    )
    assert.deepEqual(
      { kind: projected[6].kind, text: projected[6].text },
      { kind: 'assistant', text: 'Note\n\nPlain details' },
    )
    const before = snap([{ kind: 'marker', anchor: a1, text: '后台任务结束', roundBreak: true }])
    const changed = snap([{ kind: 'marker', anchor: a1, text: '后台任务结束' }])
    const diff = diffThreadMessages(before, changed, false, true)
    assert.equal(diff.from, 0)
    assert.deepEqual(diff.messages, changed.messages)
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'protocol.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  verifyStreamAppendProtocol(module)
  console.log('Protocol stream-append checks passed.')
}
