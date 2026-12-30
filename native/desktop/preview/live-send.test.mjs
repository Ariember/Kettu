// Focused checks for LiveSends and rejectsUnarchive backed by the native Rust send-recovery kernel.
// Uses in-memory stub ports only: no network, no real profiles, no user data.
import assert from 'node:assert/strict'
import console from 'node:console'

function portError(code, message) {
  return Object.assign(new Error(message), { code })
}

export async function verifyLiveSend({ LiveSends, rejectsUnarchive, PreviewError }) {
  // 1. rejectsUnarchive classification across English, CJK and non-matching errors.
  assert.equal(rejectsUnarchive(portError('invalid_params', 'Unknown field "unarchive"')), true)
  assert.equal(rejectsUnarchive(portError('invalid_params', '`unarchive` is not supported')), true)
  assert.equal(rejectsUnarchive(portError('invalid_params', '未知字段：“unarchive')), true)
  assert.equal(rejectsUnarchive(portError('timeout', 'Unknown field "unarchive"')), false)
  assert.equal(rejectsUnarchive(portError('invalid_params', 'unarchive must be a boolean')), false)
  assert.equal(rejectsUnarchive(portError('invalid_params', 'Unknown field requestId')), false)
  assert.equal(rejectsUnarchive(new Error('Unknown field unarchive')), false)

  // 2. Local restore exclusivity, unarchive fallback, and detach cancellation.
  {
    const calls = []
    let releaseRestore
    const port = {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'sessions.prompt' && params.unarchive) {
          throw portError('invalid_params', 'Unknown field "unarchive"')
        }
        return undefined
      },
    }
    const sends = new LiveSends(port, {})
    assert.equal(sends.canSleep(), true)

    let restores = 0
    const first = sends.send(
      'sessions.prompt',
      { id: 1, text: 'hello' },
      () => '/repo',
      'sess-1',
      {},
      () => true,
      (content) => ({ sessionId: 'sess-1', content, unarchive: true }),
      async () => {
        restores += 1
        await new Promise((resolve) => {
          releaseRestore = resolve
        })
      },
    )

    // Concurrent restore-capable send on the same row fails with session_busy.
    await assert.rejects(
      () =>
        sends.send(
          'sessions.queue',
          { id: 1, text: 'second' },
          () => '/repo',
          'sess-1',
          {},
          () => true,
          (content) => ({ sessionId: 'sess-1', content, unarchive: true }),
          async () => {},
        ),
      (err) => err instanceof PreviewError && err.code === 'session_busy',
    )
    assert.equal(sends.canSleep(), false)

    // Let the first restore complete; it retries without `unarchive`.
    releaseRestore()
    await first
    assert.equal(restores, 1)
    assert.equal(calls.length, 2)
    assert.equal(calls[0][1].unarchive, true)
    assert.equal('unarchive' in calls[1][1], false)
    assert.equal(sends.canSleep(), true)

    // Detaching while restore is pending rejects with session_closed before retrying.
    calls.length = 0
    releaseRestore = undefined
    const cancelled = sends.send(
      'sessions.prompt',
      { id: 2, text: 'detach me' },
      () => '/repo',
      'sess-2',
      {},
      () => true,
      (content) => ({ sessionId: 'sess-2', content, unarchive: true }),
      async () => {
        await new Promise((resolve) => {
          releaseRestore = resolve
        })
      },
    )
    await new Promise((resolve) => setImmediate(resolve))
    sends.stopWatching(2)
    releaseRestore()
    await assert.rejects(
      () => cancelled,
      (err) => err instanceof PreviewError && err.code === 'session_closed',
    )
    assert.equal(calls.length, 1)
    assert.equal(sends.canSleep(), true)
    sends.close()
  }

  // 3. Remote prompt/queue timeout recovery, idempotency reuse, permanent errors and sleep state.
  {
    const calls = []
    let failNext = null
    let checkResponse = { sent: true }
    let attSeq = 0
    const port = {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'attachments.add') {
          return {
            id: `att-${++attSeq}`,
            name: params.source.name,
            type: 'file',
            mimeType: 'text/plain',
            size: 2,
            sent: null,
          }
        }
        if (method === 'attachments.remove') return undefined
        if (method === 'sessions.checkSend') {
          if (checkResponse instanceof Error) throw checkResponse
          return checkResponse
        }
        if (failNext === method) {
          failNext = null
          throw portError('timeout', 'Request timed out')
        }
        if (failNext === 'agent_unavailable') {
          failNext = null
          throw new PreviewError('agent_unavailable')
        }
        if (method === 'sessions.queue') return { itemId: 'q-1' }
        if (method === 'sessions.create') return { id: 'created-1' }
        return undefined
      },
    }
    const sends = new LiveSends(port, { remote: true })
    assert.equal(sends.canSleep(), true)

    // In-grace prompt confirmation succeeds without re-issuing sessions.prompt.
    failNext = 'sessions.prompt'
    checkResponse = { sent: true }
    await sends.send(
      'sessions.prompt',
      { id: 1, text: 'confirm prompt' },
      () => '/srv/repo',
      'sess-r',
      {},
      () => true,
      (content) => ({ sessionId: 'sess-r', content }),
    )
    assert.equal(calls.filter(([m]) => m === 'sessions.prompt').length, 1)
    assert.equal(calls.filter(([m]) => m === 'sessions.checkSend').length, 1)
    assert.equal(sends.canSleep(), true)

    // In-grace queue confirmation replays with the same requestId to get itemId.
    failNext = 'sessions.queue'
    const queued = await sends.send(
      'sessions.queue',
      { id: 1, text: 'confirm queue' },
      () => '/srv/repo',
      'sess-r',
      { now: false },
      () => true,
      (content) => ({ sessionId: 'sess-r', content }),
    )
    assert.deepEqual(queued, { itemId: 'q-1' })
    const queueCalls = calls.filter(([m]) => m === 'sessions.queue')
    assert.equal(queueCalls.length, 2)
    assert.equal(queueCalls[0][1].requestId, queueCalls[1][1].requestId)
    assert.equal(sends.canSleep(), true)

    // Host without checkSend keeps unanswered entry; retry reuses upload and requestId;
    // agent_unavailable on retry preserves the unanswered entry.
    checkResponse = portError('unknown_method', 'Unsupported')
    failNext = 'sessions.queue'
    const msg = {
      id: 3,
      text: 'retry me',
      attachments: [{ kind: 'copy', name: 'note.txt', data: 'aGk=' }],
    }
    await assert.rejects(
      () =>
        sends.send(
          'sessions.queue',
          msg,
          () => '/srv/repo',
          'sess-r',
          { now: false },
          () => true,
          (content) => ({ sessionId: 'sess-r', content }),
        ),
      (err) => err?.code === 'timeout',
    )
    assert.equal(sends.canSleep(), false)
    assert.equal(attSeq, 1)
    const firstReqId = calls.filter(([m]) => m === 'sessions.queue').at(-1)[1].requestId

    // stopWatching keeps unanswered entry reserved so canSleep remains false.
    sends.stopWatching(3)
    assert.equal(sends.canSleep(), false)

    // Pre-dispatch agent_unavailable on retry preserves the unanswered entry and requestId.
    failNext = 'agent_unavailable'
    await assert.rejects(
      () =>
        sends.send(
          'sessions.queue',
          msg,
          () => '/srv/repo',
          'sess-r',
          { now: false },
          () => true,
          (content) => ({ sessionId: 'sess-r', content }),
        ),
      (err) => err instanceof PreviewError && err.code === 'agent_unavailable',
    )
    assert.equal(sends.canSleep(), false)

    // Retry reuses staged attachment and requestId; subsequent fresh send allocates a new ID.
    const retried = await sends.send(
      'sessions.queue',
      msg,
      () => '/srv/repo',
      'sess-r',
      { now: false },
      () => true,
      (content) => ({ sessionId: 'sess-r', content }),
    )
    assert.deepEqual(retried, { itemId: 'q-1' })
    assert.equal(attSeq, 1)
    assert.equal(calls.filter(([m]) => m === 'sessions.queue').at(-1)[1].requestId, firstReqId)
    assert.equal(sends.canSleep(), true)

    await sends.send(
      'sessions.queue',
      msg,
      () => '/srv/repo',
      'sess-r',
      { now: false },
      () => true,
      (content) => ({ sessionId: 'sess-r', content }),
    )
    assert.notEqual(calls.filter(([m]) => m === 'sessions.queue').at(-1)[1].requestId, firstReqId)
    assert.equal(sends.canSleep(), true)

    // Unanswered entry is cleared on close(), restoring sleep eligibility.
    failNext = 'sessions.create'
    await assert.rejects(
      () =>
        sends.send(
          'sessions.create',
          { id: 4, text: 'start session' },
          () => '/srv/repo',
          'sessions.create',
          ['codex'],
          () => true,
          (prompt) => ({ agentId: 'codex', projectPath: '/srv/repo', prompt }),
        ),
      (err) => err?.code === 'timeout',
    )
    assert.equal(sends.canSleep(), false)
    sends.close()
    assert.equal(sends.canSleep(), true)
  }
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const { LiveSends, rejectsUnarchive } = await load('live-send.ts')
    const { PreviewError } = await load('protocol.ts')
    await verifyLiveSend({ LiveSends, rejectsUnarchive, PreviewError })
  })
  console.log('Live send checks passed.')
}
