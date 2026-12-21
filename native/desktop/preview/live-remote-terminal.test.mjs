// Isolated mock verification for `native/desktop/preview/live-remote-terminal.ts`.
// Run standalone with `node native/desktop/preview/live-remote-terminal.test.mjs`.
// Uses only in-memory mocks: never spawns local PTYs, touches local disk, or opens network sockets.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

function makeRemoteInfo(overrides = {}) {
  return {
    id: 'rt-1',
    projectPath: '/remote/repo',
    sessionId: 'sess-1',
    shell: 'zsh',
    title: 'zsh',
    name: null,
    namedBy: null,
    busy: false,
    exitCode: null,
    createdAt: 100,
    owner: null,
    agentAllowed: false,
    control: { kind: 'idle' },
    waiting: null,
    localUrl: null,
    ...overrides,
  }
}

function makeMockPort(options = {}) {
  let isAllowed = options.allowed ?? true
  const eventListeners = new Set()
  const allowedListeners = new Set()
  const calls = []
  let handlers = { ...(options.handlers ?? {}) }
  return {
    calls,
    get eventListenerCount() {
      return eventListeners.size
    },
    get allowedListenerCount() {
      return allowedListeners.size
    },
    setHandlers(next) {
      handlers = { ...handlers, ...next }
    },
    setAllowed(next, notify = true) {
      isAllowed = next
      if (notify) {
        for (const listener of [...allowedListeners]) listener(next)
      }
    },
    emitEvent(event) {
      for (const listener of [...eventListeners]) listener(event)
    },
    port: {
      allowed: () => isAllowed,
      onAllowedChange(listener) {
        allowedListeners.add(listener)
        return () => {
          allowedListeners.delete(listener)
        }
      },
      onEvent(listener) {
        eventListeners.add(listener)
        return () => {
          eventListeners.delete(listener)
        }
      },
      async request(method, params) {
        calls.push({ method, params })
        const handler = handlers[method]
        if (!handler) throw new Error(`unexpected mock RPC: ${method}`)
        return handler(params)
      },
    },
  }
}

function makeMockContext({ bindings, workspaces, summaries, frames, hiddenError = 'SECRET_LEAK' }) {
  return {
    port: {
      async request(method, params) {
        assert.equal(method, 'sessions.summary')
        return { summary: summaries.get(params.sessionId) ?? null }
      },
    },
    project() {
      assert.fail('RemoteTerminalService must use ctx.workspace, never ctx.project')
    },
    workspace(id, candidate) {
      const expected = workspaces.get(id)
      if (!expected || candidate !== expected) {
        throw new Error(hiddenError)
      }
      return expected
    },
    session(id) {
      if (!bindings.has(id)) {
        const err = new Error('session_not_started')
        err.code = 'session_not_started'
        err.name = 'PreviewError'
        throw err
      }
      return bindings.get(id)
    },
    emit(id, data) {
      frames.push({ id, ...data })
    },
  }
}

async function waitFor(frames, predicate, label = 'expected terminal frame') {
  for (let i = 0; i < 200; i++) {
    const found = frames.find(predicate)
    if (found) return found
    await delay(10)
  }
  assert.fail(`Timed out waiting for ${label}`)
}

export async function verifyLiveRemoteTerminal(
  RemoteTerminalService,
  { PortRequestError, PreviewError },
) {
  const hidden = 'PRIVATE_HOST_PATH_AND_TOKEN_12345'

  // 1. Permission absent initially: zero RPCs on construct, handle immediately rejects with operation_restricted.
  {
    const frames = []
    const mock = makeMockPort({ allowed: false })
    const ctx = makeMockContext({
      bindings: new Map([[0, 'sess-1']]),
      workspaces: new Map([[0, '/remote/repo']]),
      summaries: new Map([
        ['sess-1', { id: 'sess-1', projectPath: '/remote/repo', archivedAt: null }],
      ]),
      frames,
      hiddenError: hidden,
    })
    // Use real PreviewError for draft session check when needed.
    const service = new RemoteTerminalService(ctx, mock.port)
    assert.equal(mock.calls.length, 0)
    await assert.rejects(service.handle(0, 1, { action: 'list', project: '/remote/repo' }), {
      code: 'operation_restricted',
    })
    await assert.rejects(
      service.handle(0, 2, { action: 'create', project: '/remote/repo', cols: 80, rows: 24 }),
      { code: 'operation_restricted' },
    )
    assert.equal(mock.calls.length, 0)
    assert.equal(frames.length, 0)
    // Enabling permission never triggers automatic list/attach/replay.
    mock.setAllowed(true)
    await delay(30)
    assert.equal(mock.calls.length, 0)
    assert.equal(frames.length, 0)
    await service.close()
    assert.equal(mock.eventListenerCount, 0)
    assert.equal(mock.allowedListenerCount, 0)
  }

  // 2. Explicit list/create, filtering out agent-owned & other session/project, attach+replay+data+ack,
  //    input/resize/scroll/search/restart/kill, redaction, and no ANSI->local/input echo.
  {
    const frames = []
    const remoteTabs = new Map()
    const userTab = makeRemoteInfo({
      id: 'user-existing',
      projectPath: '/remote/repo',
      sessionId: 'sess-1',
      name: 'dev-shell',
      createdAt: 10,
    })
    const agentTab = makeRemoteInfo({
      id: 'agent-owned',
      projectPath: '/remote/repo',
      sessionId: 'sess-1',
      owner: { agentId: 'claude', sessionId: 'sess-1' },
      createdAt: 11,
    })
    const otherSessionTab = makeRemoteInfo({
      id: 'other-session',
      projectPath: '/remote/repo',
      sessionId: 'sess-2',
      createdAt: 12,
    })
    const draftTab = makeRemoteInfo({
      id: 'draft-tab',
      projectPath: '/remote/repo',
      sessionId: null,
      createdAt: 13,
    })
    const otherProjectTab = makeRemoteInfo({
      id: 'other-project',
      projectPath: '/remote/other',
      sessionId: 'sess-1',
      createdAt: 14,
    })
    for (const t of [userTab, agentTab, otherSessionTab, draftTab, otherProjectTab]) {
      remoteTabs.set(t.id, t)
    }
    const replays = new Map([['user-existing', 'replay-line-1\r\n']])
    const inputs = []
    const resizes = []
    const acks = []
    const detaches = []
    const kills = []
    let createSeq = 0

    const mock = makeMockPort({
      allowed: true,
      handlers: {
        'terminals.list': ({ projectPath }) => {
          assert.equal(projectPath, '/remote/repo')
          return [...remoteTabs.values()]
        },
        'terminals.attach': ({ id }) => {
          assert.notEqual(id, 'agent-owned', 'must never attach agent-owned terminal')
          return { replay: replays.get(id) ?? '', cols: 60, rows: 8 }
        },
        'terminals.create': (params) => {
          assert.equal(params.projectPath, '/remote/repo')
          assert.equal('command' in params, false, 'must never pass command to terminals.create')
          const id = `created-${++createSeq}`
          const info = makeRemoteInfo({
            id,
            projectPath: params.projectPath,
            sessionId: params.sessionId ?? null,
            shell: 'bash',
            title: 'bash',
            createdAt: 100 + createSeq,
          })
          remoteTabs.set(id, info)
          replays.set(id, 'welcome-prompt$ ')
          return info
        },
        'terminals.input': ({ id, data }) => {
          inputs.push({ id, data })
        },
        'terminals.resize': ({ id, cols, rows }) => {
          resizes.push({ id, cols, rows })
        },
        'terminals.ack': ({ id, chars }) => {
          acks.push({ id, chars })
        },
        'terminals.restart': ({ id }) => {
          const prev = remoteTabs.get(id)
          assert.ok(prev)
          const restarted = { ...prev, exitCode: null, busy: false }
          remoteTabs.set(id, restarted)
          return restarted
        },
        'terminals.kill': ({ id }) => {
          kills.push(id)
          remoteTabs.delete(id)
        },
        'terminals.detach': ({ id }) => {
          detaches.push(id)
        },
      },
    })

    const bindings = new Map([
      [0, 'sess-1'],
      [1, 'sess-2'],
    ])
    const workspaces = new Map([
      [0, '/remote/repo'],
      [1, '/remote/repo'],
    ])
    const summaries = new Map([
      ['sess-1', { id: 'sess-1', projectPath: '/remote/repo', archivedAt: null }],
      ['sess-2', { id: 'sess-2', projectPath: '/remote/repo', archivedAt: null }],
    ])
    const ctx = {
      ...makeMockContext({ bindings, workspaces, summaries, frames, hiddenError: hidden }),
      session(id) {
        if (!bindings.has(id)) throw new PreviewError('session_not_started')
        return bindings.get(id)
      },
    }
    const service = new RemoteTerminalService(ctx, mock.port)
    let tok = 0
    const send = (id, data) => service.handle(id, ++tok, { project: '/remote/repo', ...data })

    try {
      // Explicit list filters strictly to current project+session user-owned tab.
      const listed = await send(0, { action: 'list' })
      assert.equal(listed.tabs.length, 1)
      assert.equal(listed.tabs[0].terminal, 'user-existing')
      assert.equal(listed.tabs[0].name, 'dev-shell')
      assert.equal(listed.tabs[0].cols, 60)
      assert.equal(listed.tabs[0].rows, 8)

      // Replay frame arrives, and replay chars are NOT acked.
      const replayFrame = await waitFor(
        frames,
        (f) =>
          f.action === 'screen' &&
          f.terminal === 'user-existing' &&
          f.lines.includes('replay-line-1'),
        'initial replay frame',
      )
      assert.equal(replayFrame.session, 'sess-1')
      assert.equal(acks.length, 0, 'attach replay characters must not be acknowledged')

      // Forbidden & unsupported actions fail explicitly without calling remote RPC.
      const callsBefore = mock.calls.length
      await assert.rejects(send(0, { action: 'takeOver', terminal: 'user-existing' }), {
        code: 'operation_restricted',
      })
      await assert.rejects(send(0, { action: 'handBack', terminal: 'user-existing' }), {
        code: 'operation_restricted',
      })
      await assert.rejects(send(0, { action: 'rename', terminal: 'user-existing', name: 'x' }), {
        code: 'unsupported_op',
      })
      await assert.rejects(
        send(0, { action: 'create', cols: 80, rows: 24, command: { text: 'id', run: true } }),
        { code: 'invalid_request' },
      )
      await assert.rejects(send(0, { action: 'input', terminal: 'agent-owned', text: 'ls\r' }), {
        code: 'not_found',
      })
      await assert.rejects(send(0, { action: 'kill', terminal: 'agent-owned' }), {
        code: 'not_found',
      })
      await assert.rejects(send(1, { action: 'input', terminal: 'user-existing', text: 'x' }), {
        code: 'not_found',
      })
      assert.equal(mock.calls.length, callsBefore)

      // Streaming terminal.data renders, redacts secrets, acks live chars, and never bounces DSR/OSC as input.
      const chunk =
        'hello \x1b[6n\x1b]0;malicious-title\x07world\r\n' +
        '-----BEGIN PRIVATE KEY-----\r\nsecret-key-body\r\n-----END PRIVATE KEY-----\r\n' +
        'token=ghp_supersecretvalue1234567890\r\n' +
        'needle-hit\r\n'
      mock.emitEvent({ type: 'terminal.data', id: 'user-existing', data: chunk })
      await waitFor(
        frames,
        (f) =>
          f.action === 'screen' && f.terminal === 'user-existing' && f.lines.includes('needle-hit'),
        'live data screen frame',
      )
      assert.equal(inputs.length, 0, 'ANSI DSR/OSC must never emit remote terminals.input')
      assert.equal(JSON.stringify(frames).includes('secret-key-body'), false)
      assert.equal(JSON.stringify(frames).includes('ghp_supersecretvalue1234567890'), false)
      assert.equal(
        acks.reduce((sum, a) => sum + a.chars, 0),
        chunk.length,
        'live data characters must be acknowledged',
      )

      // Search finds non-secret text and never matches redacted secrets.
      const secretSearch = await send(0, {
        action: 'search',
        terminal: 'user-existing',
        query: 'secret-key-body',
      })
      assert.equal(secretSearch.total, 0)
      const okSearch = await send(0, {
        action: 'search',
        terminal: 'user-existing',
        query: 'needle-hit',
      })
      assert.equal(okSearch.total, 1)
      assert.equal(okSearch.current, 1)

      // Input, resize, scroll.
      await send(0, { action: 'input', terminal: 'user-existing', text: 'pwd\r' })
      assert.deepEqual(inputs, [{ id: 'user-existing', data: 'pwd\r' }])
      await send(0, { action: 'resize', terminal: 'user-existing', cols: 100, rows: 30 })
      assert.deepEqual(resizes, [{ id: 'user-existing', cols: 100, rows: 30 }])
      await send(0, { action: 'scroll', terminal: 'user-existing', lines: -2 })

      // terminal.replay resets screen without acknowledging replay chars.
      const ackCountBeforeReplay = acks.length
      mock.emitEvent({
        type: 'terminal.replay',
        id: 'user-existing',
        replay: 'fresh-catchup-screen\r\n',
      })
      await waitFor(
        frames,
        (f) =>
          f.action === 'screen' &&
          f.terminal === 'user-existing' &&
          f.lines.includes('fresh-catchup-screen'),
        'replay catch-up screen',
      )
      assert.equal(acks.length, ackCountBeforeReplay, 'terminal.replay must not be acknowledged')

      // Restart only allowed once exited.
      await assert.rejects(send(0, { action: 'restart', terminal: 'user-existing' }), {
        code: 'operation_restricted',
      })
      mock.emitEvent({
        type: 'terminal.info',
        info: { ...userTab, exitCode: 0, busy: false },
      })
      await waitFor(
        frames,
        (f) => f.action === 'screen' && f.terminal === 'user-existing' && f.exitCode === 0,
        'exited info frame',
      )
      const restarted = await send(0, { action: 'restart', terminal: 'user-existing' })
      assert.equal(restarted.tab.exitCode, null)

      // Explicit create works end-to-end and attaches initial replay.
      const created = await send(0, { action: 'create', cols: 80, rows: 20 })
      assert.equal(created.tab.terminal, 'created-1')
      await waitFor(
        frames,
        (f) =>
          f.action === 'screen' &&
          f.terminal === 'created-1' &&
          f.lines.some((line) => line.includes('welcome-prompt$')),
        'created tab screen',
      )

      // Explicit kill removes only the targeted user tab.
      await send(0, { action: 'kill', terminal: 'created-1' })
      assert.deepEqual(kills, ['created-1'])
      await assert.rejects(send(0, { action: 'input', terminal: 'created-1', text: 'x' }), {
        code: 'not_found',
      })

      // close() detaches remaining live tab without killing remote shell.
      await service.close()
      assert.deepEqual(detaches, ['user-existing'])
      assert.deepEqual(kills, ['created-1'])
      await assert.rejects(send(0, { action: 'list' }), { code: 'session_closed' })
    } finally {
      await service.close()
    }
  }

  // 3. Revocation (onAllowedChange(false)) & observed refusal (terminal_not_allowed):
  //    emits `removed` for open tabs and `restricted` for ALL previously bound ctx.ids (even with empty tabs),
  //    seals input immediately, never kills remote shells, and does not auto-replay on re-allow.
  {
    const frames = []
    const kills = []
    let createdCount = 0
    const mock = makeMockPort({
      allowed: true,
      handlers: {
        'terminals.list': () => [],
        'terminals.create': (params) =>
          makeRemoteInfo({
            id: `tab-${++createdCount}`,
            projectPath: params.projectPath,
            sessionId: params.sessionId ?? null,
          }),
        'terminals.attach': () => ({ replay: 'ready\r\n' }),
        'terminals.input': () => {},
        'terminals.ack': () => {},
        'terminals.kill': ({ id }) => {
          kills.push(id)
        },
        'terminals.detach': () => {},
      },
    })
    const bindings = new Map([[0, 'sess-empty']])
    const workspaces = new Map([
      [0, '/remote/repo'],
      [1, '/remote/repo'],
    ])
    const summaries = new Map([
      ['sess-empty', { id: 'sess-empty', projectPath: '/remote/repo', archivedAt: null }],
    ])
    const ctx = {
      ...makeMockContext({ bindings, workspaces, summaries, frames, hiddenError: hidden }),
      session(id) {
        if (!bindings.has(id)) throw new PreviewError('session_not_started')
        return bindings.get(id)
      },
    }
    const service = new RemoteTerminalService(ctx, mock.port)
    let tok = 0
    const send = (id, data) => service.handle(id, ++tok, { project: '/remote/repo', ...data })

    try {
      // Row 0 binds with EMPTY tabs; Row 1 (draft, session=null) creates 1 tab.
      const emptyList = await send(0, { action: 'list' })
      assert.deepEqual(emptyList.tabs, [])
      const draftCreate = await send(1, { action: 'create', cols: 80, rows: 24 })
      assert.equal(draftCreate.tab.terminal, 'tab-1')

      frames.length = 0
      const callsBeforeRevoke = mock.calls.length

      // Revoke permission -> drops tab-1, emits removed for tab-1, emits restricted on BOTH row 0 and row 1!
      mock.setAllowed(false)

      assert.deepEqual(
        frames.filter((f) => f.action === 'removed'),
        [{ id: 1, action: 'removed', project: '/remote/repo', session: null, terminal: 'tab-1' }],
      )
      const restricted = frames.filter((f) => f.action === 'restricted').sort((a, b) => a.id - b.id)
      assert.deepEqual(restricted, [
        { id: 0, action: 'restricted', project: '/remote/repo', session: 'sess-empty' },
        { id: 1, action: 'restricted', project: '/remote/repo', session: null },
      ])
      assert.equal(kills.length, 0, 'revocation must never kill live remote shells')
      assert.equal(mock.calls.length, callsBeforeRevoke, 'revocation must not send new RPCs')

      // Late data after revocation is ignored (no screen frames, no acks).
      frames.length = 0
      mock.emitEvent({ type: 'terminal.data', id: 'tab-1', data: 'late-output\r\n' })
      await delay(30)
      assert.equal(frames.length, 0)
      assert.equal(mock.calls.length, callsBeforeRevoke)

      // Handle rejects immediately while restricted.
      await assert.rejects(send(1, { action: 'input', terminal: 'tab-1', text: 'x' }), {
        code: 'operation_restricted',
      })
      assert.equal(mock.calls.length, callsBeforeRevoke)

      // Re-granting permission does NOT auto-replay; user must explicitly open again.
      mock.setAllowed(true)
      await delay(30)
      assert.equal(mock.calls.length, callsBeforeRevoke)

      // Explicit list + observed refusal (`terminal_not_allowed`) even while allowed() still says true.
      await send(0, { action: 'list' })
      frames.length = 0
      mock.setHandlers({
        'terminals.create': () => {
          throw new PortRequestError({
            code: 'terminal_not_allowed',
            message: `Denied for ${hidden}`,
          })
        },
      })
      await assert.rejects(send(0, { action: 'create', cols: 80, rows: 24 }), {
        code: 'operation_restricted',
      })
      assert.equal(JSON.stringify(frames).includes(hidden), false)
      assert.ok(
        frames.some(
          (f) =>
            f.id === 0 &&
            f.action === 'restricted' &&
            f.project === '/remote/repo' &&
            f.session === 'sess-empty',
        ),
        'observed terminal_not_allowed refusal must emit restricted to previously bound ctx.id',
      )
      // Further calls stay sealed until permission is explicitly re-granted.
      const callsAfterRefusal = mock.calls.length
      await assert.rejects(send(0, { action: 'list' }), { code: 'operation_restricted' })
      assert.equal(mock.calls.length, callsAfterRefusal)
    } finally {
      await service.close()
    }
  }

  // 4. Cross-platform remote Windows paths + worktree verification + session.removed cleanup (detach, no kill).
  {
    const frames = []
    const detaches = []
    const kills = []
    const winWorktree = 'C:\\Worktrees\\feat-branch'
    const mock = makeMockPort({
      allowed: true,
      handlers: {
        'terminals.list': ({ projectPath }) => {
          assert.equal(projectPath, winWorktree)
          return [
            makeRemoteInfo({
              id: 'win-wt-tab',
              projectPath: 'c:\\worktrees\\feat-branch',
              sessionId: 'sess-win',
            }),
            makeRemoteInfo({
              id: 'win-main-tab',
              projectPath: 'C:\\Repo',
              sessionId: 'sess-win',
            }),
          ]
        },
        'terminals.attach': () => ({ replay: 'PS C:\\Worktrees\\feat-branch> ' }),
        'terminals.detach': ({ id }) => {
          detaches.push(id)
        },
        'terminals.kill': ({ id }) => {
          kills.push(id)
        },
      },
    })
    const bindings = new Map([[0, 'sess-win']])
    const workspaces = new Map([[0, winWorktree]])
    const summaries = new Map([
      [
        'sess-win',
        {
          id: 'sess-win',
          projectPath: 'C:\\Repo',
          archivedAt: null,
          worktree: { path: winWorktree, branch: 'feat-branch', state: 'ready' },
        },
      ],
    ])
    const ctx = {
      ...makeMockContext({ bindings, workspaces, summaries, frames, hiddenError: hidden }),
      session(id) {
        if (!bindings.has(id)) throw new PreviewError('session_not_started')
        return bindings.get(id)
      },
    }
    const service = new RemoteTerminalService(ctx, mock.port)
    try {
      const listed = await service.handle(0, 1, { action: 'list', project: winWorktree })
      assert.equal(listed.tabs.length, 1)
      assert.equal(listed.tabs[0].terminal, 'win-wt-tab')

      // session.removed detaches locally and emits removed without calling terminals.kill.
      service.receive({ type: 'session.removed', sessionId: 'sess-win' })
      assert.ok(
        frames.some(
          (f) =>
            f.id === 0 &&
            f.action === 'removed' &&
            f.project === winWorktree &&
            f.session === 'sess-win' &&
            f.terminal === 'win-wt-tab',
        ),
      )
      assert.deepEqual(detaches, ['win-wt-tab'])
      assert.deepEqual(kills, [])
    } finally {
      await service.close()
    }
  }
}

if (import.meta.main) {
  const { build } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const root = path.resolve(import.meta.dirname, '../../..')
  const outDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-remote-terminal-'))
  try {
    await build({
      configFile: false,
      root,
      envDir: false,
      logLevel: 'silent',
      define: await testKernelDefines(),
      resolve: { alias: { '@shared': path.resolve(root, 'src/shared') } },
      ssr: { noExternal: true },
      build: {
        ssr: true,
        outDir,
        emptyOutDir: true,
        minify: false,
        rolldownOptions: {
          input: {
            'live-remote-terminal': path.join(import.meta.dirname, 'live-remote-terminal.ts'),
            protocol: path.join(import.meta.dirname, 'protocol.ts'),
            'port-rpc': path.resolve(root, 'src/shared/port-rpc.ts'),
          },
          external: [/^node:/],
          output: { format: 'cjs', entryFileNames: '[name].cjs' },
        },
      },
    })
    const require = createRequire(import.meta.url)
    const { RemoteTerminalService } = require(path.join(outDir, 'live-remote-terminal.cjs'))
    const { PreviewError } = require(path.join(outDir, 'protocol.cjs'))
    const { PortRequestError } = require(path.join(outDir, 'port-rpc.cjs'))
    await verifyLiveRemoteTerminal(RemoteTerminalService, { PortRequestError, PreviewError })
    console.log('Live remote terminal checks passed.')
  } finally {
    await rm(outDir, { recursive: true, force: true })
  }
}
