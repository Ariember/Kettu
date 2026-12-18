import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const CANARY = 'SECRET_SWARM_CANARY_9f8a7b6c'

function baseSession(overrides = {}) {
  return {
    id: 'coord-session-1',
    projectPath: `/private/${CANARY}`,
    agentId: 'antigravity',
    title: 'Coordinator session',
    status: 'ready',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_005_000,
    turnStartedAt: null,
    suggestion: null,
    config: [],
    commands: [],
    usage: null,
    context: null,
    lastRequest: null,
    origin: 'user',
    subagent: null,
    queue: [],
    queuePaused: false,
    ...overrides,
  }
}

export function verifySwarmProtocol(protocol) {
  const { displayInfo, displaySwarm, diffThreadMessages } = protocol

  // 1. Non-swarm session omits optional swarm fields completely.
  const emptySession = baseSession({ commands: [CANARY] })
  assert.equal(displaySwarm(emptySession), undefined)
  const emptyInfo = displayInfo(emptySession)
  assert.equal('swarm' in emptyInfo, false)
  assert.equal('swarmSupported' in emptyInfo, false)
  assert.equal(JSON.stringify(emptyInfo).includes(CANARY), false)

  // 2. Slash command detection marks swarmSupported without leaking descriptions.
  const supportedInfo = displayInfo(
    baseSession({
      commands: [{ name: 'Swarm', description: CANARY }],
    }),
  )
  assert.equal(supportedInfo.swarmSupported, true)
  assert.equal('swarm' in supportedInfo, false)
  assert.equal(JSON.stringify(supportedInfo).includes(CANARY), false)

  // 3. Full snapshot projection whitelists display fields and strips IDs / secrets.
  const snapshot = {
    swarmId: CANARY,
    title: 'Auth refactor\u0000\tnow',
    status: 'active',
    createdAt: '2026-04-01T10:00:00Z',
    source: 'disk',
    extraSecret: CANARY,
    members: [
      {
        name: 'coordinator',
        conversationId: CANARY,
        sessionId: CANARY,
        role: 'coordinator',
        state: 'waiting',
        model: 'gemini-4-neon',
        workspaceMode: 'inherit',
        channels: ['general'],
        lastReadSeq: 2,
        lastPostSeq: 1,
        extra: CANARY,
      },
      {
        name: 'auditor',
        conversationId: CANARY,
        sessionId: CANARY,
        role: 'verifier',
        state: 'working',
        quotaPaused: true,
        model: 'claude-sonnet',
        workspaceMode: 'share',
        channels: ['general', 'review'],
        lastReadSeq: 2,
        lastPostSeq: 2,
        summary: 'Verify token bounds\u0007',
      },
      {
        // Invalid state should be safely dropped.
        name: 'broken',
        conversationId: CANARY,
        role: 'worker',
        state: 'unknown_state',
        model: null,
        workspaceMode: 'inherit',
        channels: [],
        lastReadSeq: 0,
        lastPostSeq: 0,
      },
    ],
    posts: [
      {
        seq: 2,
        agent: 'auditor',
        text: 'Checking edge cases\r\nLine 2\u0000',
        time: '10:18:30',
        kind: 'normal',
        channel: 'review',
        mentions: ['coordinator'],
        refs: [1, -3, 1],
        secret: CANARY,
      },
      {
        seq: 1,
        agent: 'coordinator',
        text: '@auditor check token bounds',
        time: '10:15',
        kind: 'brief',
        channel: 'general',
        mentions: ['auditor', 'auditor'],
        refs: [],
      },
    ],
    channels: ['general', 'review', 'general'],
    overview: {
      goal: 'Ship safe auth',
      doneCount: 0,
      totalCount: 1,
      secret: CANARY,
      streams: [
        {
          id: 'auditor',
          title: 'Audit token bounds',
          goal: 'Zero leaks',
          members: ['auditor'],
          doneCount: 0,
          totalCount: 1,
          status: 'active',
          secret: CANARY,
        },
      ],
    },
  }

  const activeSession = baseSession({ swarm: snapshot })
  const infoA = displayInfo(activeSession)
  assert.ok(infoA.swarm)
  assert.equal(JSON.stringify(infoA).includes(CANARY), false)
  assert.equal(infoA.swarm.title, 'Auth refactor now')
  assert.equal(infoA.swarm.status, 'active')
  assert.equal(infoA.swarm.source, 'disk')
  assert.equal(infoA.swarm.totalMembers, 2)
  assert.equal(infoA.swarm.members.length, 2)
  assert.equal(infoA.swarm.members[0].color, 'blue')
  assert.equal(infoA.swarm.members[1].color, 'purple')
  assert.equal(infoA.swarm.members[1].quotaPaused, true)
  assert.equal(infoA.swarm.members[1].summary, 'Verify token bounds')
  assert.deepEqual(
    infoA.swarm.posts.map((p) => p.seq),
    [1, 2],
  )
  assert.equal(infoA.swarm.posts[0].at, '10:15')
  assert.equal(infoA.swarm.posts[1].at, '10:18')
  assert.equal(infoA.swarm.posts[1].text, 'Checking edge cases\nLine 2')
  assert.deepEqual(infoA.swarm.posts[1].refs, [1])
  assert.deepEqual(infoA.swarm.channels, ['general', 'review'])

  // 4. Memoization: repeated streaming updates with the same swarm reference reuse exact object.
  const infoB = displayInfo(
    baseSession({
      updatedAt: 1_700_000_005_000,
      swarm: snapshot,
    }),
  )
  assert.equal(infoB.swarm, infoA.swarm)

  const prevSent = {
    info: infoA,
    messages: [{ kind: 'assistant', text: 'hello' }],
    running: true,
    more: false,
    queue: [],
    paused: false,
  }
  assert.equal(diffThreadMessages(prevSent, { ...prevSent, info: infoB }), null)

  // 5. Updating swarm produces an empty-tail metadata diff in diffThreadMessages.
  const updatedSnapshot = {
    ...snapshot,
    status: 'done',
    members: snapshot.members.map((m) =>
      m.name === 'auditor' ? { ...m, state: 'waiting', quotaPaused: false } : m,
    ),
  }
  const infoC = displayInfo(baseSession({ swarm: updatedSnapshot }))
  assert.notEqual(infoC.swarm, infoA.swarm)
  assert.deepEqual(diffThreadMessages(prevSent, { ...prevSent, info: infoC }), {
    from: 1,
    messages: [],
  })

  // 6. Worker-only subagent metadata projects without coordinatorSessionId.
  const workerSession = baseSession({
    origin: 'subagent',
    subagent: {
      parentId: CANARY,
      swarmMember: {
        coordinatorSessionId: CANARY,
        name: 'worker-1',
        role: 'worker',
        model: 'claude-sonnet',
        workspaceMode: 'branch',
        killed: false,
        directPromptable: true,
      },
    },
  })
  const workerInfo = displayInfo(workerSession)
  assert.ok(workerInfo.swarm?.worker)
  assert.equal(workerInfo.swarm.worker.name, 'worker-1')
  assert.equal(workerInfo.swarm.worker.workspaceMode, 'branch')
  assert.equal(workerInfo.swarm.worker.directPromptable, true)
  assert.equal(JSON.stringify(workerInfo).includes(CANARY), false)

  // 7. Strict caps bound members (48), posts (120 latest), and long multi-byte text safely.
  const manyMembers = Array.from({ length: 60 }, (_, i) => ({
    name: i === 0 ? 'coordinator' : `worker-${i}`,
    conversationId: `conv-${i}`,
    role: i === 0 ? 'coordinator' : 'worker',
    state: 'waiting',
    model: null,
    workspaceMode: 'inherit',
    channels: ['general'],
    lastReadSeq: 0,
    lastPostSeq: 0,
  }))
  const manyPosts = Array.from({ length: 150 }, (_, i) => ({
    seq: i + 1,
    agent: 'coordinator',
    text: i === 149 ? '🐾'.repeat(1500) : `Message ${i + 1}`,
    time: '12:00',
    kind: 'normal',
    channel: 'general',
    mentions: [],
    refs: [],
  }))
  const capped = displaySwarm(
    baseSession({
      swarm: {
        ...snapshot,
        members: manyMembers,
        posts: manyPosts,
      },
    }),
  )
  assert.ok(capped)
  assert.equal(capped.totalMembers, 60)
  assert.equal(capped.members.length, 48)
  assert.equal(capped.totalPosts, 150)
  assert.equal(capped.posts.length, 120)
  assert.equal(capped.posts[0].seq, 31)
  assert.equal(capped.posts[119].seq, 150)
  assert.ok(Array.from(capped.posts[119].text).length <= 1201)
  assert.match(capped.posts[119].text, /…$/)
  assert.equal(Buffer.from(capped.posts[119].text).toString('utf8'), capped.posts[119].text)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'protocol.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  verifySwarmProtocol(module)
  console.log('Swarm protocol checks passed.')
}
