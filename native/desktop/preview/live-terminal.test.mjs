// Exercise the real TerminalManager and native Rust screen parser without starting a shell.
// Run alone with `node native/desktop/preview/live-terminal.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readFile, realpath, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path, { dirname } from 'node:path'
import { execPath } from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'

export async function verifyLiveTerminal(TerminalService, signInMethods) {
  const scratchRoot = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-term-ws-')))
  const project = path.join(scratchRoot, 'main-repo')
  const otherProject = path.join(scratchRoot, 'other-repo')
  const wtRoot = path.join(scratchRoot, 'wt-feat')
  const wtSub = path.join(wtRoot, 'packages', 'app')
  const missingWt = path.join(scratchRoot, 'wt-missing')
  const other = dirname(scratchRoot)
  await mkdir(path.join(project, 'packages'), { recursive: true })
  await mkdir(otherProject, { recursive: true })
  await mkdir(wtSub, { recursive: true })
  const frames = []
  const ptys = []
  const bindings = new Map([
    [0, 'first'],
    [1, 'second'],
  ])
  const rowWorkspaces = new Map([
    [0, project],
    [1, project],
  ])
  const summaries = new Map([
    ['first', { id: 'first', projectPath: project, archivedAt: null }],
    ['second', { id: 'second', projectPath: project, archivedAt: null }],
    ['promoted', { id: 'promoted', projectPath: project, archivedAt: null }],
    ['removed-during-open', { id: 'removed-during-open', projectPath: project, archivedAt: null }],
  ])
  const hidden = 'private-spawn-error'
  const login = {
    id: 'trae~testing',
    name: 'Testing',
    registered: true,
    signIn: 'required',
    authMethods: [
      { type: 'terminal', id: 'personal', name: 'Personal', command: 'traecli login --personal' },
    ],
  }
  let agentCheckCalls = 0
  let broken = false
  let delaySummary = null
  class TestService extends TerminalService {
    setBusy(terminalId, busy) {
      this.onTabInfo({
        id: terminalId,
        projectPath: project,
        sessionId: null,
        shell: 'shell',
        title: 'shell',
        name: null,
        namedBy: null,
        busy,
        exitCode: null,
        createdAt: 1,
        owner: null,
        agentAllowed: false,
        control: { kind: 'idle' },
        waiting: null,
        localUrl: null,
      })
    }

    async loadPty() {
      if (broken) throw new Error(hidden)
      return (file, _args, { cols, rows, cwd }) => {
        if (broken) throw new Error(hidden)
        const pty = {
          file,
          pid: 0,
          process: 'shell',
          cols,
          rows,
          cwd,
          input: [],
          stopped: false,
          onData(listener) {
            this.data = listener
            return { dispose() {} }
          },
          onExit(listener) {
            this.exit = listener
            return { dispose() {} }
          },
          write(text) {
            this.input.push(text)
          },
          resize(width, height) {
            this.cols = width
            this.rows = height
          },
          kill() {
            this.stopped = true
          },
          pause() {
            this.paused = true
          },
          resume() {
            this.paused = false
          },
        }
        ptys.push(pty)
        return pty
      }
    }
  }
  let selectedShell = execPath
  let officialDisabled = false
  const service = new TestService(
    {
      port: {
        async request(method, params) {
          if (method === 'agents.list') return [login]
          if (method === 'agents.check') {
            agentCheckCalls++
            return [{ ...login, signIn: 'signed-in' }]
          }
          if (method === 'projects.list') {
            return [
              {
                path: project,
                name: 'main-repo',
                missing: false,
                scripts: [{ id: 'dev', name: 'Dev', command: 'pnpm dev', icon: 'play' }],
              },
            ]
          }
          if (method === 'agentProviders.get') return { officialDisabled }
          assert.equal(method, 'sessions.summary')
          if (delaySummary) {
            const wait = delaySummary
            delaySummary = null
            await wait
          }
          return { summary: summaries.get(params.sessionId) ?? null }
        },
      },
      project() {
        assert.fail('TerminalService must use ctx.workspace, never ctx.project')
      },
      workspace(id, candidate) {
        const expected = rowWorkspaces.get(id)
        if (!expected || candidate !== expected) {
          throw new Error(hidden)
        }
        return expected
      },
      session(id) {
        return bindings.get(id)
      },
      emit(id, data) {
        frames.push({ id, ...data })
      },
    },
    () => selectedShell,
  )
  let token = 0
  const send = (id, data) => service.handle(id, ++token, { project, ...data })
  const create = { action: 'create', cols: 60, rows: 8 }
  async function waitFor(predicate) {
    for (let i = 0; i < 200; ++i) {
      const frame = frames.find(predicate)
      if (frame) return frame
      await delay(10)
    }
    assert.fail('Missing terminal update')
  }
  try {
    assert.deepEqual((await send(0, { action: 'list' })).tabs, [])
    for (const bad of [
      { action: 'terminals.create' },
      { ...create, command: 'echo unexpected' },
      { ...create, env: {} },
      { ...create, sessionId: 'second' },
      { ...create, cols: 0 },
      { ...create, rows: 1.5 },
      { ...create, rows: 10000 },
    ])
      await assert.rejects(send(0, bad), { code: 'invalid_request' })
    assert.equal(ptys.length, 0)
    const {
      tab: { terminal },
    } = await send(0, create)
    const first = ptys[0]
    assert.equal(first.file, execPath)
    selectedShell = null
    assert.equal(first.cwd, project)
    assert.deepEqual(first.input, [])
    await assert.rejects(send(0, { ...create, project: other }), { code: 'request_failed' })
    await assert.rejects(send(0, { action: 'kill', terminal, project: other }), {
      code: 'request_failed',
    })
    await assert.rejects(send(0, { action: 'rename', terminal, name: 'x'.repeat(41) }), {
      code: 'invalid_request',
    })
    await assert.rejects(send(0, { action: 'input', terminal, text: 'x', extra: 1 }), {
      code: 'invalid_request',
    })
    await send(0, { action: 'rename', terminal, name: '项目' })
    assert.equal((await send(0, { action: 'list' })).tabs[0].name, '项目')
    assert.deepEqual((await send(1, { action: 'list' })).tabs, [])
    for (const action of ['input', 'resize', 'kill', 'scroll', 'search', 'rename']) {
      await assert.rejects(send(1, { action, terminal }), { code: 'not_found' })
    }
    for (const text of ['', '\ud800', '中'.repeat(24000)]) {
      await assert.rejects(send(0, { action: 'input', terminal, text }), {
        code: 'invalid_request',
      })
    }
    await send(0, { action: 'input', terminal, text: 'echo 你好\r' })
    assert.deepEqual(first.input, ['echo 你好\r'])
    first.data('\x1b[31m你好\x1b[0m\r\nprogress 1\rprogress 2\x1b[6n')
    const screen = await waitFor((f) => f.lines?.includes('progress 2'))
    assert.equal(screen.id, 0)
    assert.equal(screen.session, 'first')
    assert.equal(screen.lines[0], '你好')
    assert.deepEqual(screen.runs[0].slice(0, 4), [0, 0, 6, 1])
    assert(first.input.some((text) => text.startsWith('\x1b[') && /^\d+;\d+R$/.test(text.slice(2))))
    first.data(
      '\r\n\x1b[38;2;12;34;56mRGB\x1b[0m\r\n-----BEGIN PRIVATE KEY-----\r\nmasked-body\r\n-----END PRIVATE KEY-----\r\nok',
    )
    const rgb = await waitFor((f) => f.lines?.includes('ok'))
    assert(rgb.runs.some((run) => run[3] === 0x0c2238 + 256))
    assert(!JSON.stringify(frames).includes('masked-body'))
    await send(0, { action: 'resize', terminal, cols: 24, rows: 5 })
    assert.deepEqual([first.cols, first.rows], [24, 5])
    first.data('\r\ntoken=private-value-' + 'z'.repeat(15) + '\r\nend')
    await waitFor((f) => f.lines?.includes('end'))
    assert(!JSON.stringify(frames).includes('private-value'))
    first.data('\r\ntoken=' + 'secret-fragment-'.repeat(9) + '\r\nwrapped')
    await waitFor((f) => f.lines?.includes('wrapped'))
    assert(!JSON.stringify(frames).includes('secret-fragment'))
    first.data('\r\n' + 'test\r\n'.repeat(18000) + 'tail')
    await waitFor((f) => f.lines?.includes('tail'))
    assert.equal(first.paused, false)
    await send(0, { action: 'scroll', terminal, lines: -3 })
    await waitFor((f) => f.top < f.base)
    await send(0, { action: 'scroll', terminal, lines: 3 })
    await waitFor((f) => f.top === f.base)
    // Search validation rejects malformed inputs and never leaks redacted secrets.
    for (const bad of [
      { action: 'search', terminal, query: 123 },
      { action: 'search', terminal, query: 'x'.repeat(257) },
      { action: 'search', terminal, query: 'x'.repeat(129), regex: true },
      { action: 'search', terminal, query: 'a', caseSensitive: 'yes' },
      { action: 'search', terminal, query: 'a', regex: 1 },
      { action: 'search', terminal, query: 'a', direction: 'sideways' },
      { action: 'search', terminal, query: 'a', extra: true },
    ])
      await assert.rejects(send(0, bad), { code: 'invalid_request' })
    // Redacted secrets in scrollback must never match search queries.
    const secretHit = await send(0, { action: 'search', terminal, query: 'masked-body' })
    assert.deepEqual(
      { total: secretHit.total, current: secretHit.current, invalidRegex: secretHit.invalidRegex },
      { total: 0, current: 0, invalidRegex: false },
    )
    const tokenHit = await send(0, { action: 'search', terminal, query: 'secret-fragment' })
    assert.equal(tokenHit.total, 0)
    // Invalid regex reports invalidRegex without throwing.
    const badRegex = await send(0, { action: 'search', terminal, query: '[unclosed', regex: true })
    assert.equal(badRegex.invalidRegex, true)
    assert.equal(badRegex.total, 0)
    assert.equal(badRegex.current, 0)
    // Full-buffer search locates matches in scrollback, steps prev/next, and emits viewport highlights.
    first.data('\r\nneedle-alpha\r\n' + 'filler\r\n'.repeat(30) + 'Needle-BETA\r\n')
    await waitFor((f) => f.lines?.some((l) => l.includes('Needle-BETA')))
    frames.length = 0
    const found = await send(0, { action: 'search', terminal, query: 'needle' })
    assert.equal(found.total, 2)
    assert.equal(found.current, 2)
    assert.equal(found.invalidRegex, false)
    const hitFrame = await waitFor(
      (f) => f.search?.total === 2 && f.search?.current === 2 && f.search?.highlights?.length > 0,
    )
    assert(hitFrame.search.highlights.some((h) => h[3] === true))
    // Stepping backward jumps into scrollback to reveal the earlier match.
    frames.length = 0
    const prev = await send(0, { action: 'search', terminal, query: 'needle', direction: 'prev' })
    assert.equal(prev.total, 2)
    assert.equal(prev.current, 1)
    const scrolledFrame = await waitFor(
      (f) =>
        f.search?.current === 1 &&
        f.top < f.base &&
        f.lines?.some((l) => l.includes('needle-alpha')) &&
        f.search?.highlights?.some((h) => h[3] === true),
    )
    assert(scrolledFrame.lines.some((l) => l.includes('needle-alpha')))
    // Stepping forward wraps back to the later match.
    frames.length = 0
    const next = await send(0, { action: 'search', terminal, query: 'needle', direction: 'next' })
    assert.equal(next.total, 2)
    assert.equal(next.current, 2)
    await waitFor(
      (f) =>
        f.search?.current === 2 &&
        f.lines?.some((l) => l.includes('Needle-BETA')) &&
        f.search?.highlights?.some((h) => h[3] === true),
    )
    // Live output refreshes search totals automatically while preserving the active search.
    frames.length = 0
    first.data('needle-gamma\r\n')
    await waitFor((f) => f.search?.total === 3)
    // Case-sensitive search narrows to the exact lowercase hits.
    const cased = await send(0, {
      action: 'search',
      terminal,
      query: 'needle',
      caseSensitive: true,
    })
    assert.equal(cased.total, 2)
    assert.equal(cased.current, 2)
    // Clearing search removes active highlights from subsequent screen frames.
    frames.length = 0
    const cleared = await send(0, { action: 'search', terminal, query: '' })
    assert.equal(cleared.total, 0)
    assert.equal(cleared.current, 0)
    assert.equal(cleared.truncated, false)
    assert.equal(cleared.truncatedReason, null)
    await waitFor((f) => f.action === 'screen' && f.search === undefined)
    // Valid regex search matches redacted output only and never matches masked secrets.
    const regexOk = await send(0, {
      action: 'search',
      terminal,
      query: 'needle-(alpha|gamma)',
      regex: true,
    })
    assert.equal(regexOk.total, 2)
    assert.equal(regexOk.invalidRegex, false)
    assert.equal(regexOk.truncated, false)
    assert.equal(regexOk.truncatedReason, null)
    const regexSecret = await send(0, {
      action: 'search',
      terminal,
      query: 'masked-body|secret-fragment',
      regex: true,
    })
    assert.equal(regexSecret.total, 0)
    assert.equal(regexSecret.truncated, false)
    // Match cap explicitly flags truncation instead of appearing complete.
    const cappedPlain = await send(0, { action: 'search', terminal, query: 'test' })
    assert.equal(cappedPlain.total, 1500)
    assert.equal(cappedPlain.truncated, true)
    assert.equal(cappedPlain.truncatedReason, 'matches')
    const cappedRegex = await send(0, { action: 'search', terminal, query: 'test', regex: true })
    assert.equal(cappedRegex.total, 1500)
    assert.equal(cappedRegex.truncated, true)
    assert.equal(cappedRegex.truncatedReason, 'matches')
    // Catastrophic backtracking regex is interrupted by vm timeout and explicitly reports timeout.
    await send(0, { action: 'search', terminal, query: '' })
    await send(0, { action: 'scroll', terminal, lines: 10000 })
    first.data('\r\n' + 'a'.repeat(38) + '!\r\n')
    await waitFor((f) => f.lines?.some((l) => l.includes('!')))
    frames.length = 0
    const started = Date.now()
    const redos = await send(0, { action: 'search', terminal, query: '(a+)+$', regex: true })
    assert(Date.now() - started < 1500, 'ReDoS regex blocked the event loop')
    assert.equal(redos.invalidRegex, false)
    assert.equal(redos.truncated, true)
    assert.equal(redos.truncatedReason, 'timeout')
    await waitFor((f) => f.search?.truncated === true && f.search?.truncatedReason === 'timeout')
    // Ultra-long soft-wrapped logical lines flag line truncation rather than plain "no results".
    await send(0, { action: 'search', terminal, query: '' })
    first.data('\r\n' + 'q'.repeat(9000) + 'TAIL_AFTER_CAP\r\nAFTER_LONG\r\n')
    await send(0, { action: 'scroll', terminal, lines: 10000 })
    await waitFor((f) => f.lines?.some((l) => l.includes('AFTER_LONG')))
    const longMiss = await send(0, { action: 'search', terminal, query: 'TAIL_AFTER_CAP' })
    assert.equal(longMiss.total, 0)
    assert.equal(longMiss.truncated, true)
    assert.equal(longMiss.truncatedReason, 'line')
    const longRegexMiss = await send(0, {
      action: 'search',
      terminal,
      query: 'TAIL_AFTER_CAP',
      regex: true,
    })
    assert.equal(longRegexMiss.total, 0)
    assert.equal(longRegexMiss.truncated, true)
    assert.equal(longRegexMiss.truncatedReason, 'line')
    const jsLiteral = await send(0, {
      action: 'search',
      terminal,
      query: 'process\\.exit\\(1\\)',
      regex: true,
    })
    assert.equal(jsLiteral.invalidRegex, false)
    await send(0, { action: 'search', terminal, query: '' })
    await send(0, { action: 'kill', terminal })
    assert(first.stopped)
    assert.deepEqual((await send(0, { action: 'list' })).tabs, [])
    await assert.rejects(send(0, { action: 'input', terminal, text: 'x' }), { code: 'not_found' })
    broken = true
    await assert.rejects(send(0, create), { code: 'create_failed', message: 'create_failed' })
    broken = false
    const second = await send(1, create)
    assert.notEqual(ptys[1].file, execPath)
    await send(1, { action: 'rename', terminal: second.tab.terminal, name: 'runner' })
    // Active (non-exited) terminal must NEVER be restarted.
    const ptysBeforeActiveRestart = ptys.length
    await assert.rejects(send(1, { action: 'restart', terminal: second.tab.terminal }), {
      code: 'operation_restricted',
    })
    assert.equal(ptys.length, ptysBeforeActiveRestart)
    // Extra fields on restart are strictly rejected.
    await assert.rejects(
      send(1, { action: 'restart', terminal: second.tab.terminal, command: 'echo nope' }),
      { code: 'invalid_request' },
    )
    ptys[1].data('stale-before-restart\r\n')
    await waitFor(
      (f) =>
        f.terminal === second.tab.terminal &&
        f.lines?.some((l) => l.includes('stale-before-restart')),
    )
    ptys[1].exit({ exitCode: 17 })
    await waitFor((f) => f.terminal === second.tab.terminal && f.exitCode === 17)
    await assert.rejects(send(1, { action: 'input', terminal: second.tab.terminal, text: 'x' }), {
      code: 'session_closed',
    })
    // Cross-row restart is rejected.
    await assert.rejects(send(0, { action: 'restart', terminal: second.tab.terminal }), {
      code: 'not_found',
    })
    // Restart failure preserves the exited tab and recovers cleanly for retry.
    broken = true
    await assert.rejects(send(1, { action: 'restart', terminal: second.tab.terminal }), {
      code: 'create_failed',
    })
    broken = false
    assert.equal((await send(1, { action: 'list' })).tabs[0].exitCode, 17)
    // Concurrent duplicate restart on the same exited tab is rejected while first completes.
    let releaseRestart
    delaySummary = new Promise((resolve) => {
      releaseRestart = resolve
    })
    selectedShell = execPath
    const firstRestart = send(1, { action: 'restart', terminal: second.tab.terminal })
    await assert.rejects(send(1, { action: 'restart', terminal: second.tab.terminal }), {
      code: 'operation_restricted',
    })
    frames.length = 0
    releaseRestart()
    const restarted = await firstRestart
    assert.equal(restarted.tab.terminal, second.tab.terminal)
    assert.equal(restarted.tab.name, 'runner')
    assert.equal(restarted.tab.exitCode, null)
    const restartedPty = ptys.at(-1)
    assert.equal(restartedPty.file, execPath)
    selectedShell = null
    assert.equal(restartedPty.cwd, project)
    assert.deepEqual(restartedPty.input, [])
    const clearedScreen = await waitFor(
      (f) => f.action === 'screen' && f.terminal === second.tab.terminal && f.exitCode === null,
    )
    assert.equal(
      clearedScreen.lines.some((l) => l.includes('stale-before-restart')),
      false,
    )
    await send(1, { action: 'input', terminal: second.tab.terminal, text: 'after-restart\r' })
    assert.deepEqual(restartedPty.input, ['after-restart\r'])
    await send(1, { action: 'kill', terminal: second.tab.terminal })
    assert.equal(restartedPty.stopped, true)
    await send(0, create)
    service.receive({ type: 'session.removed', sessionId: 'first' })
    assert(ptys[3].stopped)
    bindings.set(2, null)
    rowWorkspaces.set(2, project)
    const draft = await send(2, create)
    assert.equal(draft.session, null)
    bindings.set(2, 'promoted')
    const promoted = await send(2, { action: 'list' })
    assert.equal(promoted.session, 'promoted')
    assert.equal(promoted.tabs[0].terminal, draft.tab.terminal)
    await send(2, { action: 'input', terminal: draft.tab.terminal, text: 'q' })
    assert.deepEqual(ptys[4].input, ['q'])
    service.receive({
      type: 'session.summary',
      summary: { id: 'promoted', projectPath: project, archivedAt: 2 },
    })
    assert(ptys[4].stopped)
    bindings.set(3, 'removed-during-open')
    rowWorkspaces.set(3, project)
    const opening = send(3, create)
    service.receive({ type: 'session.removed', sessionId: 'removed-during-open' })
    await assert.rejects(opening, { code: 'session_closed' })
    assert.equal(ptys.length, 5)

    // W16: worktree session uses active workspace (cwd ?? path) distinct from base projectPath.
    bindings.set(4, 'wt-ready')
    rowWorkspaces.set(4, wtSub)
    summaries.set('wt-ready', {
      id: 'wt-ready',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/w16', state: 'ready' },
    })
    // Main repo path must be rejected and never silently downgraded for a worktree session.
    await assert.rejects(send(4, { ...create, project }), { code: 'request_failed' })
    const wtCreated = await send(4, { ...create, project: wtSub })
    const wtPty = ptys.at(-1)
    assert.equal(wtPty.cwd, wtSub)
    assert.equal(wtCreated.project, wtSub)
    await send(4, {
      action: 'input',
      terminal: wtCreated.tab.terminal,
      project: wtSub,
      text: 'pwd\r',
    })
    assert.deepEqual(wtPty.input, ['pwd\r'])
    await assert.rejects(
      send(4, { action: 'input', terminal: wtCreated.tab.terminal, project, text: 'no\r' }),
      { code: 'request_failed' },
    )
    // projects.changed keeping base project alive must NOT kill worktree terminals.
    service.receive({
      type: 'projects.changed',
      projects: [{ path: project, archivedAt: null, missing: false }],
    })
    assert.equal(wtPty.stopped, false)
    // Unready/corrupted/scratch/relative-cwd summaries are rejected via shared sessionWorkspaceFolder.
    for (const [sid, extra] of [
      [
        'wt-creating',
        { worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/a', state: 'creating' } },
      ],
      ['wt-setup', { worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/b', state: 'setup' } }],
      [
        'wt-failed',
        { worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/c', state: 'setup-failed' } },
      ],
      [
        'wt-missing',
        { worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/d', state: 'missing' } },
      ],
      ['wt-corrupt', { worktree: { path: '', branch: '', state: 'ready' } }],
      [
        'wt-rel-cwd',
        { worktree: { path: wtRoot, cwd: 'packages/app', branch: 'feat/e', state: 'ready' } },
      ],
      ['scratch-session', { scratch: true }],
    ]) {
      bindings.set(5, sid)
      rowWorkspaces.set(5, wtSub)
      summaries.set(sid, { id: sid, projectPath: project, archivedAt: null, ...extra })
      await assert.rejects(send(5, { ...create, project: wtSub }), { code: 'operation_restricted' })
    }
    // Missing worktree directory on disk fails TerminalManager validation without downgrading to main repo.
    bindings.set(5, 'wt-gone-disk')
    rowWorkspaces.set(5, missingWt)
    summaries.set('wt-gone-disk', {
      id: 'wt-gone-disk',
      projectPath: project,
      archivedAt: null,
      worktree: { path: missingWt, branch: 'feat/missing', state: 'ready' },
    })
    await assert.rejects(send(5, { ...create, project: missingWt }), { code: 'create_failed' })

    // Draft in main repo promoted into a worktree session preserves the running main-repo PTY
    // in background (never kills it, never exposes it in worktree) and allows same-project reclaim.
    bindings.set(6, null)
    rowWorkspaces.set(6, project)
    const draftMain = await send(6, { ...create, project })
    const draftMainPty = ptys.at(-1)
    bindings.set(6, 'promoted-wt')
    rowWorkspaces.set(6, wtSub)
    summaries.set('promoted-wt', {
      id: 'promoted-wt',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/promoted', state: 'ready' },
    })
    frames.length = 0
    const promotedWtList = await send(6, { action: 'list', project: wtSub })
    assert.deepEqual(promotedWtList.tabs, [])
    assert.equal(promotedWtList.preservedDraftCount, 1)
    assert.equal(promotedWtList.reclaimedCount, 0)
    assert.equal(draftMainPty.stopped, false)
    // Output on the parked main-repo PTY must never leak frames to the promoted worktree row.
    draftMainPty.data('background-still-alive\r\n')
    await delay(40)
    assert.equal(
      frames.some((f) => f.id === 6 && f.terminal === draftMain.tab.terminal),
      false,
    )
    // Worktree row cannot operate on or kill the parked main-repo PTY.
    for (const action of ['input', 'resize', 'scroll', 'search', 'rename', 'kill']) {
      await assert.rejects(
        send(6, {
          action,
          terminal: draftMain.tab.terminal,
          project: wtSub,
          ...(action === 'input' ? { text: 'ls\r' } : {}),
          ...(action === 'resize' ? { cols: 40, rows: 10 } : {}),
          ...(action === 'scroll' ? { lines: -1 } : {}),
          ...(action === 'search' ? { query: 'bg' } : {}),
          ...(action === 'rename' ? { name: 'nope' } : {}),
        }),
        { code: 'not_found' },
      )
    }
    assert.equal(draftMainPty.stopped, false)
    // A local draft in a different project cannot steal main-repo's parked PTY.
    bindings.set(9, null)
    rowWorkspaces.set(9, otherProject)
    const otherDraftList = await send(9, { action: 'list', project: otherProject })
    assert.deepEqual(otherDraftList.tabs, [])
    assert.equal(otherDraftList.reclaimedCount, 0)
    // Two concurrent local drafts in main-repo race to reclaim: exactly one wins, zero cross-wire.
    bindings.set(10, null)
    rowWorkspaces.set(10, project)
    bindings.set(11, null)
    rowWorkspaces.set(11, project)
    frames.length = 0
    const [reclaimA, reclaimB] = await Promise.all([
      send(10, { action: 'list', project }),
      send(11, { action: 'list', project }),
    ])
    assert.equal(reclaimA.reclaimedCount + reclaimB.reclaimedCount, 1)
    const winnerId = reclaimA.reclaimedCount === 1 ? 10 : 11
    const loserId = winnerId === 10 ? 11 : 10
    const winnerList = winnerId === 10 ? reclaimA : reclaimB
    const loserList = loserId === 10 ? reclaimA : reclaimB
    assert.equal(winnerList.tabs.length, 1)
    assert.equal(winnerList.tabs[0].terminal, draftMain.tab.terminal)
    assert.deepEqual(loserList.tabs, [])
    // Reclaimed terminal preserves output produced while parked and accepts input on its new row.
    await waitFor(
      (f) =>
        f.id === winnerId &&
        f.terminal === draftMain.tab.terminal &&
        f.lines?.some((l) => l.includes('background-still-alive')),
    )
    await send(winnerId, {
      action: 'input',
      terminal: draftMain.tab.terminal,
      project,
      text: 'ok\r',
    })
    assert.deepEqual(draftMainPty.input, ['ok\r'])
    // Another simultaneous active draft in main-repo cannot steal the active reclaimed tab.
    const loserAgain = await send(loserId, { action: 'list', project })
    assert.deepEqual(loserAgain.tabs, [])
    assert.equal(loserAgain.reclaimedCount, 0)
    // Worktree row sees preservedDraftCount drop back to 0 once reclaimed.
    assert.equal((await send(6, { action: 'list', project: wtSub })).preservedDraftCount, 0)
    // Explicit close cleanly stops the reclaimed tab.
    await send(winnerId, { action: 'kill', terminal: draftMain.tab.terminal, project })
    assert.equal(draftMainPty.stopped, true)

    // Draft promoted to worktree BEFORE calling list in worktree can be reclaimed immediately
    // by a new local draft in the same project.
    bindings.set(12, null)
    rowWorkspaces.set(12, project)
    const earlyDraft = await send(12, { ...create, project })
    const earlyDraftPty = ptys.at(-1)
    bindings.set(12, 'promoted-wt-no-list')
    rowWorkspaces.set(12, wtSub)
    summaries.set('promoted-wt-no-list', {
      id: 'promoted-wt-no-list',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/no-list', state: 'ready' },
    })
    bindings.set(13, null)
    rowWorkspaces.set(13, project)
    const earlyReclaim = await send(13, { action: 'list', project })
    assert.equal(earlyReclaim.reclaimedCount, 1)
    assert.equal(earlyReclaim.tabs[0].terminal, earlyDraft.tab.terminal)
    assert.equal(earlyDraftPty.stopped, false)
    const afterReclaimWt = await send(12, { action: 'list', project: wtSub })
    assert.deepEqual(afterReclaimWt.tabs, [])
    assert.equal(afterReclaimWt.preservedDraftCount, 0)
    await send(13, { action: 'kill', terminal: earlyDraft.tab.terminal, project })
    assert.equal(earlyDraftPty.stopped, true)

    // Draft promoted to a NON-worktree session in the SAME main-repo must NOT be stolen by
    // another local draft before the promoted session lists and adopts it.
    bindings.set(14, null)
    rowWorkspaces.set(14, project)
    const sameDirDraft = await send(14, { ...create, project })
    const sameDirPty = ptys.at(-1)
    bindings.set(14, 'promoted-same-dir')
    summaries.set('promoted-same-dir', {
      id: 'promoted-same-dir',
      projectPath: project,
      archivedAt: null,
    })
    bindings.set(15, null)
    rowWorkspaces.set(15, project)
    const noSteal = await send(15, { action: 'list', project })
    assert.deepEqual(noSteal.tabs, [])
    assert.equal(noSteal.reclaimedCount, 0)
    const adoptedSameDir = await send(14, { action: 'list', project })
    assert.equal(adoptedSameDir.tabs.length, 1)
    assert.equal(adoptedSameDir.tabs[0].terminal, sameDirDraft.tab.terminal)
    await send(14, { action: 'kill', terminal: sameDirDraft.tab.terminal, project })
    assert.equal(sameDirPty.stopped, true)

    // Detached draft PTY that exits while parked is automatically disposed to avoid leaks.
    bindings.set(16, null)
    rowWorkspaces.set(16, project)
    const exitingDraft = await send(16, { ...create, project })
    const exitingPty = ptys.at(-1)
    bindings.set(16, 'promoted-wt-exit')
    rowWorkspaces.set(16, wtSub)
    summaries.set('promoted-wt-exit', {
      id: 'promoted-wt-exit',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/exit', state: 'ready' },
    })
    exitingPty.exit({ exitCode: 0 })
    assert.deepEqual((await send(15, { action: 'list', project })).tabs, [])
    assert.equal((await send(16, { action: 'list', project: wtSub })).preservedDraftCount, 0)
    await assert.rejects(
      send(15, { action: 'input', terminal: exitingDraft.tab.terminal, project, text: 'x' }),
      { code: 'not_found' },
    )

    // Parked main-repo draft is cleaned up when its base project is removed/archived.
    bindings.set(17, null)
    rowWorkspaces.set(17, project)
    const projectDropDraft = await send(17, { ...create, project })
    const projectDropPty = ptys.at(-1)
    bindings.set(17, 'promoted-wt-proj-drop')
    rowWorkspaces.set(17, wtSub)
    summaries.set('promoted-wt-proj-drop', {
      id: 'promoted-wt-proj-drop',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/drop', state: 'ready' },
    })
    assert.equal((await send(17, { action: 'list', project: wtSub })).preservedDraftCount, 1)
    assert.equal(projectDropPty.stopped, false)
    assert(projectDropDraft.tab.terminal)

    // Worktree becoming unready via session.summary stops running tabs and emits removed.
    frames.length = 0
    service.receive({
      type: 'session.summary',
      summary: {
        id: 'wt-ready',
        projectPath: project,
        archivedAt: null,
        worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/w16', state: 'setup-failed' },
      },
    })
    assert.equal(wtPty.stopped, true)
    assert(
      frames.some(
        (f) => f.id === 4 && f.action === 'removed' && f.terminal === wtCreated.tab.terminal,
      ),
    )

    // Existing tab can still be killed for cleanup if workspace becomes unready before summary event arrives.
    summaries.set('wt-ready', {
      id: 'wt-ready',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/w16', state: 'ready' },
    })
    const wtCleanup = await send(4, { ...create, project: wtSub })
    const wtCleanupPty = ptys.at(-1)
    rowWorkspaces.delete(4)
    await assert.rejects(
      send(4, { action: 'input', terminal: wtCleanup.tab.terminal, project: wtSub, text: 'x' }),
      { code: 'request_failed' },
    )
    await send(4, { action: 'kill', terminal: wtCleanup.tab.terminal, project: wtSub })
    assert.equal(wtCleanupPty.stopped, true)

    // Delayed sessions.summary reply rejected when row switches workspace mid-flight.
    bindings.set(7, 'wt-race')
    rowWorkspaces.set(7, wtSub)
    summaries.set('wt-race', {
      id: 'wt-race',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/race', state: 'ready' },
    })
    let releaseSummary
    delaySummary = new Promise((resolve) => {
      releaseSummary = resolve
    })
    const racingCreate = send(7, { ...create, project: wtSub })
    rowWorkspaces.set(7, project)
    releaseSummary()
    await assert.rejects(racingCreate, { code: 'session_closed' })

    // Removing the owning base project via projects.changed stops both worktree and parked draft terminals.
    rowWorkspaces.set(4, wtSub)
    const wtBaseDrop = await send(4, { ...create, project: wtSub })
    const wtBaseDropPty = ptys.at(-1)
    // Normal worktree tab becoming busy does NOT increment detached background busyCount.
    frames.length = 0
    service.setBusy(wtBaseDrop.tab.terminal, true)
    assert.equal(
      frames.some((f) => f.action === 'background'),
      false,
    )
    // Busy parked draft emits sanitized { action: 'background', busyCount } without paths/commands,
    // updates on idle/busy transitions, clears on reclaim, exit, and project removal.
    service.setBusy(projectDropDraft.tab.terminal, true)
    const bgUp = frames.find((f) => f.action === 'background' && f.busyCount === 1)
    assert(bgUp, 'Expected background busyCount=1 for parked busy draft')
    assert.deepEqual(Object.keys(bgUp).sort(), ['action', 'busyCount', 'id'])
    assert.equal(bgUp.id, 0)
    frames.length = 0
    service.setBusy(projectDropDraft.tab.terminal, false)
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 0))
    frames.length = 0
    service.setBusy(projectDropDraft.tab.terminal, true)
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 1))
    // Reclaiming a busy parked draft drops background busyCount back to 0 (now owned by active draft panel).
    bindings.set(18, null)
    rowWorkspaces.set(18, project)
    frames.length = 0
    const reclaimedBusy = await send(18, { action: 'list', project })
    assert.equal(reclaimedBusy.reclaimedCount, 1)
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 0))
    // Promoting row 18 to a worktree notifies background busyCount=1 immediately via session.summary
    // even before the worktree calls list(), and natural exit clears it back to 0.
    bindings.set(18, 'promoted-wt-busy')
    rowWorkspaces.set(18, wtSub)
    const promotedBusySummary = {
      id: 'promoted-wt-busy',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/busy', state: 'ready' },
    }
    summaries.set('promoted-wt-busy', promotedBusySummary)
    frames.length = 0
    service.receive({ type: 'session.summary', summary: promotedBusySummary })
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 1))
    frames.length = 0
    projectDropPty.exit({ exitCode: 0 })
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 0))

    // Another busy parked draft is cleared when its base project is removed via projects.changed.
    bindings.set(19, null)
    rowWorkspaces.set(19, project)
    const dropBusyDraft = await send(19, { ...create, project })
    const dropBusyPty = ptys.at(-1)
    service.setBusy(dropBusyDraft.tab.terminal, true)
    bindings.set(19, 'promoted-wt-drop-busy')
    rowWorkspaces.set(19, wtSub)
    summaries.set('promoted-wt-drop-busy', {
      id: 'promoted-wt-drop-busy',
      projectPath: project,
      archivedAt: null,
      worktree: { path: wtRoot, cwd: wtSub, branch: 'feat/drop-busy', state: 'ready' },
    })
    frames.length = 0
    await send(19, { action: 'list', project: wtSub })
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 1))
    frames.length = 0
    service.receive({ type: 'projects.changed', projects: [] })
    assert.equal(wtBaseDropPty.stopped, true)
    assert.equal(dropBusyPty.stopped, true)
    assert(frames.some((f) => f.action === 'background' && f.busyCount === 0))
    assert(frames.some((f) => f.terminal === wtBaseDrop.tab.terminal && f.action === 'removed'))
    assert.equal(
      frames.some((f) => f.terminal === dropBusyDraft.tab.terminal && f.action === 'removed'),
      false,
    )

    // W21-T restart security: archived session, unready worktree, deleted cwd, and closing race.
    const ephemeralWt = path.join(scratchRoot, 'wt-ephemeral')
    await mkdir(ephemeralWt, { recursive: true })
    bindings.set(20, 'wt-restart-guard')
    rowWorkspaces.set(20, ephemeralWt)
    summaries.set('wt-restart-guard', {
      id: 'wt-restart-guard',
      projectPath: project,
      archivedAt: null,
      worktree: { path: ephemeralWt, branch: 'feat/restart', state: 'ready' },
    })
    const guardTab = await send(20, { ...create, project: ephemeralWt })
    const guardPty = ptys.at(-1)
    guardPty.exit({ exitCode: 2 })
    await waitFor((f) => f.terminal === guardTab.tab.terminal && f.exitCode === 2)
    // Archived session in host summary rejects restart without spawning a PTY.
    const countBeforeGuard = ptys.length
    summaries.set('wt-restart-guard', {
      id: 'wt-restart-guard',
      projectPath: project,
      archivedAt: 99,
      worktree: { path: ephemeralWt, branch: 'feat/restart', state: 'ready' },
    })
    await assert.rejects(
      send(20, { action: 'restart', terminal: guardTab.tab.terminal, project: ephemeralWt }),
      { code: 'operation_restricted' },
    )
    // Unready worktree in host summary rejects restart without falling back to main repo.
    summaries.set('wt-restart-guard', {
      id: 'wt-restart-guard',
      projectPath: project,
      archivedAt: null,
      worktree: { path: ephemeralWt, branch: 'feat/restart', state: 'setup-failed' },
    })
    await assert.rejects(
      send(20, { action: 'restart', terminal: guardTab.tab.terminal, project: ephemeralWt }),
      { code: 'operation_restricted' },
    )
    // Deleted exact cwd on disk fails ProjectRegistry verification before spawning.
    summaries.set('wt-restart-guard', {
      id: 'wt-restart-guard',
      projectPath: project,
      archivedAt: null,
      worktree: { path: ephemeralWt, branch: 'feat/restart', state: 'ready' },
    })
    await rm(ephemeralWt, { recursive: true, force: true })
    await assert.rejects(
      send(20, { action: 'restart', terminal: guardTab.tab.terminal, project: ephemeralWt }),
      { code: 'create_failed' },
    )
    assert.equal(ptys.length, countBeforeGuard)
    // Recreating dir and simulating session.removed mid-restart aborts cleanly with session_closed.
    await mkdir(ephemeralWt, { recursive: true })
    let releaseRaceRestart
    delaySummary = new Promise((resolve) => {
      releaseRaceRestart = resolve
    })
    const racingRestart = send(20, {
      action: 'restart',
      terminal: guardTab.tab.terminal,
      project: ephemeralWt,
    })
    service.receive({ type: 'session.removed', sessionId: 'wt-restart-guard' })
    releaseRaceRestart()
    await assert.rejects(racingRestart, { code: 'session_closed' })
    assert.equal(ptys.length, countBeforeGuard)

    await send(1, create)
    assert(!JSON.stringify(frames).includes(hidden))

    const selected = {
      agentId: login.id,
      key: signInMethods(login)[0].key,
      confirmed: true,
    }
    const beforeLogin = ptys.length
    for (const signIn of [
      { ...selected, command: 'echo forged' },
      { ...selected, confirmed: false },
      { ...selected, key: '0'.repeat(64) },
      { ...selected, agentId: 'trae~other' },
    ]) {
      await assert.rejects(send(1, { ...create, signIn }), { code: 'create_failed' })
    }
    login.authMethods[0].command = 'traecli login --from-app'
    await assert.rejects(send(1, { ...create, signIn: selected }), { code: 'create_failed' })
    assert.equal(ptys.length, beforeLogin)
    const fresh = { ...selected, key: signInMethods(login)[0].key }
    officialDisabled = true
    await assert.rejects(send(1, { ...create, signIn: fresh }), { code: 'create_failed' })
    assert.equal(ptys.length, beforeLogin)
    officialDisabled = false

    // list returns sanitized project scripts and visible subfolders.
    const metaList = await send(1, { action: 'list' })
    assert.deepEqual(metaList.scripts, [
      { id: 'dev', name: 'Dev', command: 'pnpm dev', icon: 'play' },
    ])
    assert.deepEqual(metaList.folders, ['packages'])

    // Home-folder terminals.signIn works with no project workspace and pushes signInStatus on exit.
    frames.length = 0
    const checksBefore = agentCheckCalls
    const homeSignInRes = await service.handle(1, ++token, {
      action: 'signIn',
      project: '__kettu_home_sign_in__',
      cols: 80,
      rows: 24,
      signIn: fresh,
    })
    assert.equal(homeSignInRes.action, 'signIn')
    assert.equal(homeSignInRes.project, '__kettu_home_sign_in__')
    assert.equal(homeSignInRes.agentId, 'trae~testing')
    assert.equal(homeSignInRes.tab.signIn, true)
    assert(
      frames.some(
        (f) =>
          f.action === 'signInStatus' &&
          f.terminal === homeSignInRes.tab.terminal &&
          f.phase === 'running',
      ),
    )
    const homePty = ptys.at(-1)
    homePty.data('$ ')
    for (let i = 0; i < 200 && homePty.input.length === 0; i++) await delay(10)
    assert.equal(homePty.input.join('').trim(), 'traecli login --from-app')
    homePty.exit({ exitCode: 0 })
    const checkedStatus = await waitFor(
      (f) =>
        f.action === 'signInStatus' &&
        f.terminal === homeSignInRes.tab.terminal &&
        f.phase === 'checked',
    )
    assert.equal(checkedStatus.state, 'signed-in')
    assert(agentCheckCalls > checksBefore)
    await service.handle(1, ++token, {
      action: 'kill',
      project: '__kettu_home_sign_in__',
      terminal: homeSignInRes.tab.terminal,
    })

    const loginTab = await send(1, { ...create, signIn: fresh })
    assert.equal(ptys.length, beforeLogin + 2)
    const pty = ptys.at(-1)
    pty.data('$ ')
    for (let i = 0; i < 200 && pty.input.length === 0; i++) await delay(10)
    assert.equal(pty.input.join('').trim(), 'traecli login --from-app')
    assert(!JSON.stringify(loginTab).includes('traecli login'))
  } finally {
    await service.close()
    await rm(scratchRoot, { recursive: true, force: true })
  }
  assert(ptys.at(-1).stopped)
  await assert.rejects(send(1, create), { code: 'session_closed' })

  await verifyLiveTerminalAgentFlow(TerminalService)
  await verifyLiveTerminalMultiFolder(TerminalService)
}

async function verifyLiveTerminalMultiFolder(TerminalService) {
  const scratchRoot = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-term-multi-')))
  const project = path.join(scratchRoot, 'main-app')
  const discoveredApi = path.join(project, 'packages', 'api')
  const addedLib = path.join(scratchRoot, 'shared-lib')
  const missingAdded = path.join(scratchRoot, 'missing-lib')
  const externalWorktree = path.join(scratchRoot, 'wt-branch')
  await mkdir(discoveredApi, { recursive: true })
  await mkdir(addedLib, { recursive: true })
  await mkdir(externalWorktree, { recursive: true })

  const frames = []
  const ptys = []
  let projectsList = [
    {
      path: project,
      name: 'main-app',
      missing: false,
      folders: [project, addedLib, missingAdded],
      missingFolders: [missingAdded],
      repositories: [
        { path: project, name: 'main-app', source: 'root', git: true },
        { path: discoveredApi, name: 'api', source: 'discovered', git: true },
        {
          path: path.join(project, 'gone'),
          name: 'gone',
          source: 'discovered',
          git: true,
          missing: true,
        },
      ],
      scripts: [{ id: 'dev', name: 'Dev', command: 'pnpm dev', icon: 'play' }],
    },
  ]

  const bindings = new Map([
    [0, 'sess-multi'],
    [1, 'sess-wt'],
  ])
  const rowWorkspaces = new Map([
    [0, project],
    [1, externalWorktree],
  ])
  const summaries = new Map([
    ['sess-multi', { id: 'sess-multi', projectPath: project, archivedAt: null }],
    [
      'sess-wt',
      {
        id: 'sess-wt',
        projectPath: project,
        archivedAt: null,
        worktree: { path: externalWorktree, branch: 'feat/x', state: 'ready' },
      },
    ],
  ])

  class FakeMultiTerminalService extends TerminalService {
    async loadPty() {
      return (file, _args, { cols, rows, cwd }) => {
        const pty = {
          file,
          pid: 0,
          process: 'shell',
          cols,
          rows,
          cwd,
          input: [],
          stopped: false,
          onData(listener) {
            this.data = listener
            return { dispose() {} }
          },
          onExit(listener) {
            this.exit = listener
            return { dispose() {} }
          },
          write(text) {
            this.input.push(text)
          },
          resize(nextCols, nextRows) {
            this.cols = nextCols
            this.rows = nextRows
          },
          kill() {
            this.stopped = true
          },
        }
        ptys.push(pty)
        return pty
      }
    }
  }

  let projectsListCalls = 0
  let projectsListFail = null
  const service = new FakeMultiTerminalService({
    port: {
      async request(method, params) {
        if (method === 'projects.list') {
          projectsListCalls += 1
          if (projectsListFail) throw projectsListFail
          return projectsList
        }
        if (method === 'sessions.summary') {
          return { summary: summaries.get(params.sessionId) ?? null }
        }
        throw new Error(`unexpected port request: ${method}`)
      },
    },
    projectDirectory: {
      get(targetPath) {
        return projectsList.find((p) => p.path === targetPath)
      },
    },
    project: (candidate) => candidate,
    workspace(id, candidate) {
      const expected = rowWorkspaces.get(id)
      if (!expected || candidate !== expected) throw new Error('workspace mismatch')
      return expected
    },
    session(id) {
      return bindings.get(id) ?? null
    },
    emit(id, data) {
      frames.push({ id, ...data })
    },
  })

  let tok = 0
  try {
    // 1. Multi-folder + discovered sub-repo project reuses projectDirectory (zero projects.list RPC)
    //    and exposes grouped folderOptions (skipping missing).
    const listed = await service.handle(0, ++tok, { action: 'list', project })
    assert.equal(projectsListCalls, 0)
    assert.deepEqual(listed.folders, ['packages'])
    assert.equal(listed.folderOptions.length, 3)
    const [rootOpt, apiOpt, addedOpt] = listed.folderOptions
    assert.equal(rootOpt.source, 'root')
    assert.equal(rootOpt.isCurrent, true)
    assert.equal(apiOpt.source, 'discovered')
    assert.equal(apiOpt.name, 'api')
    assert.equal(apiOpt.hint, 'packages/api')
    assert.equal(apiOpt.isCurrent, false)
    assert.equal(addedOpt.source, 'added')
    assert.equal(addedOpt.name, 'shared-lib')
    assert.equal(addedOpt.isCurrent, false)

    // 2. Creating with discovered repo folderKey launches PTY inside packages/api.
    const apiTab = await service.handle(0, ++tok, {
      action: 'create',
      project,
      cols: 80,
      rows: 24,
      folderKey: apiOpt.key,
    })
    assert.equal(ptys.at(-1).cwd, discoveredApi)

    // 3. Creating with added folderKey launches PTY inside external addedLib while staying in the panel.
    const addedTab = await service.handle(0, ++tok, {
      action: 'create',
      project,
      cols: 80,
      rows: 24,
      folderKey: addedOpt.key,
    })
    const addedPty = ptys.at(-1)
    assert.equal(addedPty.cwd, addedLib)

    // Restarting the added-folder terminal re-validates its added cwdRoot cleanly.
    addedPty.exit({ exitCode: 0 })
    const restarted = await service.handle(0, ++tok, {
      action: 'restart',
      project,
      terminal: addedTab.tab.terminal,
    })
    assert.equal(restarted.tab.terminal, addedTab.tab.terminal)
    assert.equal(ptys.at(-1).cwd, addedLib)

    // Invalid / conflicting / forged folderKey requests are rejected.
    await assert.rejects(
      service.handle(0, ++tok, {
        action: 'create',
        project,
        cols: 80,
        rows: 24,
        folderKey: 'not-hex',
      }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      service.handle(0, ++tok, {
        action: 'create',
        project,
        cols: 80,
        rows: 24,
        folder: 'packages',
        folderKey: apiOpt.key,
      }),
      { code: 'invalid_request' },
    )
    // Cache-miss projects.list error propagates instead of silently masking as empty.
    const permErr = new Error('forbidden')
    permErr.code = 'forbidden'
    projectsListFail = permErr
    await assert.rejects(
      service.handle(0, ++tok, {
        action: 'create',
        project,
        cols: 80,
        rows: 24,
        folderKey: 'deadbeefdeadbeef',
      }),
      { code: 'operation_restricted' },
    )
    projectsListFail = null

    await assert.rejects(
      service.handle(0, ++tok, {
        action: 'create',
        project,
        cols: 80,
        rows: 24,
        folderKey: 'deadbeefdeadbeef',
      }),
      { code: 'create_failed' },
    )

    // 4. Linked worktree outside project roots stays strictly single-root (`folderOptions: []`).
    const wtList = await service.handle(1, ++tok, { action: 'list', project: externalWorktree })
    assert.deepEqual(wtList.folderOptions, [])

    // 5. projects.changed removing addedLib closes added-folder terminal and pushes updated folderOptions.
    frames.length = 0
    projectsList = [
      {
        path: project,
        name: 'main-app',
        missing: false,
        folders: [project],
        repositories: [
          { path: project, name: 'main-app', source: 'root', git: true },
          { path: discoveredApi, name: 'api', source: 'discovered', git: true },
        ],
        scripts: [{ id: 'dev', name: 'Dev', command: 'pnpm dev', icon: 'play' }],
      },
    ]
    service.receive({ type: 'projects.changed', projects: projectsList })
    assert(
      frames.some(
        (f) => f.id === 0 && f.action === 'removed' && f.terminal === addedTab.tab.terminal,
      ),
      'removing an added folder must stop terminals opened in it',
    )
    assert(
      !frames.some(
        (f) => f.id === 0 && f.action === 'removed' && f.terminal === apiTab.tab.terminal,
      ),
      'terminals in remaining project folders must stay open',
    )
    const pushedFolders = frames.find((f) => f.id === 0 && f.action === 'folders')
    assert(pushedFolders, 'projects.changed should push updated folderOptions')
    assert.equal(pushedFolders.folderOptions.length, 2)
  } finally {
    await service.close()
    await rm(scratchRoot, { recursive: true, force: true })
  }
}

async function verifyLiveTerminalAgentFlow(TerminalService) {
  const scratchRoot = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-term-agent-')))
  const project = path.join(scratchRoot, 'repo')
  const otherProject = path.join(scratchRoot, 'other')
  await mkdir(project, { recursive: true })
  await mkdir(otherProject, { recursive: true })

  const frames = []
  const ptys = []
  const bindings = new Map([
    [0, 'sess-a'],
    [1, 'sess-b'],
    [2, null],
  ])
  const rowWorkspaces = new Map([
    [0, project],
    [1, project],
    [2, project],
  ])
  const terminalRows = new Map([
    ['sess-a', 0],
    ['sess-b', 1],
  ])
  const summaries = new Map([
    ['sess-a', { id: 'sess-a', projectPath: project, archivedAt: null }],
    ['sess-b', { id: 'sess-b', projectPath: project, archivedAt: null }],
  ])
  let allowedReply = new Map()
  let replyHookEnabled = true
  let rowHookEnabled = true
  let nextPtyInit = null
  let delaySummary = null
  let notifyOutcome = true
  let runCommandHook = null
  let revokeCalls = []
  let fakeNow = 10_000

  class AgentTestService extends TerminalService {
    setBusy(terminalId, busy) {
      this.onTabInfo({
        id: terminalId,
        projectPath: project,
        sessionId: 'sess-b',
        shell: 'shell',
        title: 'shell',
        name: null,
        namedBy: null,
        busy,
        exitCode: null,
        createdAt: 1,
        owner: null,
        agentAllowed: false,
        control: { kind: 'idle' },
        waiting: null,
        localUrl: null,
      })
    }

    now() {
      return fakeNow
    }

    async loadPty() {
      return (file, _args, { cols, rows, cwd }) => {
        const pty = {
          pid: 0,
          process: path.basename(file),
          cols,
          rows,
          cwd,
          input: [],
          stopped: false,
          paused: false,
          onData(listener) {
            this.data = listener
            const init = nextPtyInit
            nextPtyInit = null
            if (init) init(this)
            return { dispose() {} }
          },
          onExit(listener) {
            this.exit = listener
            return { dispose() {} }
          },
          write(text) {
            this.input.push(text)
          },
          resize(width, height) {
            this.cols = width
            this.rows = height
          },
          kill() {
            this.stopped = true
          },
          pause() {
            this.paused = true
          },
          resume() {
            this.paused = false
          },
        }
        ptys.push(pty)
        return pty
      }
    }
  }

  let service
  const ctx = {
    port: {
      async request(method, params) {
        if (method === 'sessions.summary') {
          if (delaySummary) {
            const wait = delaySummary
            delaySummary = null
            await wait
          }
          return { summary: summaries.get(params.sessionId) ?? null }
        }
        if (method === 'sessions.runCommand') {
          if (runCommandHook) return await runCommandHook(params)
          const answer = await service.agentCall({
            kind: 'reply',
            sessionId: params.sessionId,
            agentId: 'codex',
            folder: summaries.get(params.sessionId)?.projectPath ?? project,
            command: params.command,
            fromDevice: false,
          })
          if ('error' in answer) {
            const err = new Error('reply_failed')
            err.code = answer.error.code
            throw err
          }
          return {
            terminalId: answer.result.terminal.id,
            notified: params.notify ? notifyOutcome : false,
          }
        }
        if (method === 'sessions.runProjectScript') {
          const answer = await service.agentCall({
            kind: 'script',
            sessionId: params.sessionId,
            folder: summaries.get(params.sessionId)?.projectPath ?? project,
            command: `npm run ${params.scriptId}`,
            name: params.scriptId,
            fromDevice: false,
          })
          if ('error' in answer) {
            const err = new Error('script_failed')
            err.code = answer.error.code
            throw err
          }
          return { terminalId: answer.result.terminal.id }
        }
        if (method === 'terminals.revokeAccess') {
          revokeCalls.push(params)
          const answer = await service.agentCall({
            kind: 'allow',
            sessionId: params.sessionId,
            terminalId: params.terminalId,
            allowed: false,
          })
          if ('error' in answer) throw new Error('revoke_failed')
          return undefined
        }
        assert.fail(`Unexpected host request: ${method}`)
      },
    },
    project() {
      assert.fail('TerminalService must use ctx.workspace, never ctx.project')
    },
    workspace(id, candidate) {
      const expected = rowWorkspaces.get(id)
      if (!expected || candidate !== expected) throw new Error('bad_workspace')
      return expected
    },
    session(id) {
      return bindings.get(id) ?? null
    },
    get terminalRow() {
      return rowHookEnabled ? (sessionId) => terminalRows.get(sessionId) : undefined
    },
    get replyCommand() {
      return replyHookEnabled
        ? (id, anchor, command) => allowedReply.get(`${id}:${anchor}`) === command
        : undefined
    },
    emit(id, data) {
      frames.push({ id, ...data })
    },
  }

  // Ensure ctx.session throws the real PreviewError semantics via draft check:
  // row 2 returns null via live-terminal's PreviewError catch only if instanceof PreviewError,
  // so test unstarted draft via a separate service check where session() throws PreviewError from handle().
  service = new AgentTestService(ctx)
  let token = 0
  const send = (id, data) => service.handle(id, ++token, { project, ...data })

  async function waitFor(predicate) {
    for (let i = 0; i < 250; ++i) {
      const frame = frames.find(predicate)
      if (frame) return frame
      await delay(10)
    }
    assert.fail('Missing expected terminal frame')
  }

  try {
    // 1. UI must NEVER expose generic agentCall, script, allow, asking, or turnEnded actions.
    for (const badAction of ['agentCall', 'script', 'allow', 'asking', 'turnEnded']) {
      await assert.rejects(send(0, { action: badAction }), { code: 'invalid_request' })
    }
    await assert.rejects(send(0, { action: 'runProjectScript' }), { code: 'invalid_request' })

    // 1b. Unstarted draft row (session === null) rejects runReply, runProjectScript, takeOver, handBack, revokeAccess.
    const draftTab = await send(2, { action: 'create', cols: 80, rows: 24 })
    allowedReply.set('2:draft-msg', 'echo hi')
    await assert.rejects(
      send(2, {
        action: 'runReply',
        anchor: 'draft-msg',
        command: 'echo hi',
        notify: true,
      }),
      { code: 'session_not_started' },
    )
    await assert.rejects(send(2, { action: 'runProjectScript', scriptId: 'dev' }), {
      code: 'session_not_started',
    })
    for (const action of ['takeOver', 'handBack', 'revokeAccess']) {
      await assert.rejects(send(2, { action, terminal: draftTab.tab.terminal }), {
        code: 'session_not_started',
      })
    }
    await send(2, { action: 'kill', terminal: draftTab.tab.terminal })

    // 2. agentCall rejects when terminalRow callback is absent or unbound, spawning 0 PTYs.
    const ptysBeforeBlocked = ptys.length
    rowHookEnabled = false
    const noHookAns = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-a',
      agentId: 'codex',
      folder: project,
      command: 'echo blocked',
    })
    assert('error' in noHookAns && noHookAns.error.code === 'not_found')
    assert.equal(ptys.length, ptysBeforeBlocked)
    rowHookEnabled = true

    const unboundAns = await service.agentCall({
      kind: 'list',
      sessionId: 'sess-unknown',
    })
    assert('error' in unboundAns && unboundAns.error.code === 'not_found')

    const wrongFolderAns = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-a',
      agentId: 'codex',
      folder: otherProject,
      command: 'echo blocked',
    })
    assert('error' in wrongFolderAns && wrongFolderAns.error.code === 'restricted')
    assert.equal(ptys.length, ptysBeforeBlocked)

    // 3. MCP run emits token=0 { action: 'opened' }, replays initial output without ack,
    //    and streams subsequent output with flow-control ack.
    frames.length = 0
    nextPtyInit = (pty) => {
      // Emit pre-attach boot banner synchronously during spawn.
      pty.data('boot-replay-line\r\n')
    }
    const runAns = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-a',
      agentId: 'codex',
      folder: project,
      command: 'echo secret-cmd-never-in-tab-name',
    })
    assert('result' in runAns && runAns.result.kind === 'terminal')
    const agentTermId = runAns.result.terminal.id
    const agentPty = ptys.at(-1)

    const openedFrame = frames.find((f) => f.action === 'opened' && f.tab?.terminal === agentTermId)
    assert(openedFrame, 'Expected opened event for new MCP terminal')
    assert.equal(openedFrame.id, 0)
    assert.equal(openedFrame.project, project)
    assert.equal(openedFrame.session, 'sess-a')
    assert.equal(openedFrame.tab.opener, 'agent')
    assert.equal(openedFrame.tab.agentAllowed, false)
    assert.equal(openedFrame.tab.agentAsks, false)
    assert.equal(openedFrame.tab.control, 'agent')
    assert.equal(openedFrame.tab.waitingPassword, false)
    assert(!openedFrame.tab.name.includes('secret-cmd-never-in-tab-name'))

    // Initial replay reached native screen without requiring ack; subsequent burst exercises ack/resume.
    const replayScreen = await waitFor(
      (f) =>
        f.action === 'screen' &&
        f.terminal === agentTermId &&
        f.lines?.includes('boot-replay-line'),
    )
    assert.equal(replayScreen.opener, 'agent')
    assert.equal(replayScreen.control, 'agent')

    agentPty.data('streamed-chunk\r\n' + 'flow\r\n'.repeat(18_000) + 'flow-tail\r\n')
    await waitFor(
      (f) => f.action === 'screen' && f.terminal === agentTermId && f.lines?.includes('flow-tail'),
    )
    assert.equal(agentPty.paused, false)

    // 4. Exclusive agent control blocks UI input, allows Ctrl+C, and allows password typing.
    const inputsBefore = agentPty.input.length
    await assert.rejects(send(0, { action: 'input', terminal: agentTermId, text: 'rm -rf\r' }), {
      code: 'operation_restricted',
    })
    assert.equal(agentPty.input.length, inputsBefore)
    await send(0, { action: 'input', terminal: agentTermId, text: '\x03' })
    assert.equal(agentPty.input.at(-1), '\x03')

    // When waitingPassword is true during exclusive agent control, user password input is allowed.
    if (process.platform === 'win32') {
      frames.length = 0
      agentPty.data('Password: ')
      const pwFrame = await waitFor(
        (f) => f.action === 'screen' && f.terminal === agentTermId && f.waitingPassword === true,
      )
      assert.equal(pwFrame.control, 'agent')
      assert.equal(pwFrame.waitingPassword, true)
      await send(0, { action: 'input', terminal: agentTermId, text: 's3cret\r' })
      assert.equal(agentPty.input.at(-1), 's3cret\r')
      agentPty.data('\r\n')
      await waitFor(
        (f) => f.action === 'screen' && f.terminal === agentTermId && f.waitingPassword === false,
      )
    }

    // 5. takeOver -> UI input works, agent read returns held, agent input waits without deadlocking handBack.
    const taken = await send(0, { action: 'takeOver', terminal: agentTermId })
    assert.equal(taken.action, 'takeOver')
    assert.equal(taken.session, 'sess-a')
    assert.equal(taken.terminal, agentTermId)
    assert.equal(taken.tab.control, 'you')

    await send(0, { action: 'input', terminal: agentTermId, text: 'manual-fix\r' })
    assert.equal(agentPty.input.at(-1), 'manual-fix\r')

    const heldRead = await service.agentCall({
      kind: 'read',
      sessionId: 'sess-a',
      terminalId: agentTermId,
      lines: 20,
    })
    assert('result' in heldRead && heldRead.result.kind === 'held')

    // Start an agent input call while user holds control, then handBack to unblock it (no deadlock!).
    const blockedInputPromise = service.agentCall({
      kind: 'input',
      sessionId: 'sess-a',
      terminalId: agentTermId,
      text: 'resumed-by-agent',
      enter: true,
    })
    await delay(30)
    const handed = await send(0, { action: 'handBack', terminal: agentTermId })
    assert.equal(handed.action, 'handBack')
    assert.equal(handed.tab.control, 'agent')
    const unblockedInput = await blockedInputPromise
    assert('result' in unblockedInput && unblockedInput.result.kind === 'terminal')
    assert.equal(agentPty.input.at(-1), 'resumed-by-agent\r')

    // Double handBack while control is 'agent' fails with conflict (never simulates success).
    await assert.rejects(send(0, { action: 'handBack', terminal: agentTermId }), {
      code: 'conflict',
    })

    // 6. turnEnded releases control back to idle and restores UI input.
    frames.length = 0
    service.turnEnded('sess-a')
    const idleScreen = await waitFor(
      (f) => f.action === 'screen' && f.terminal === agentTermId && f.control === 'idle',
    )
    assert.equal(idleScreen.control, 'idle')
    await assert.rejects(send(0, { action: 'takeOver', terminal: agentTermId }), {
      code: 'conflict',
    })
    await send(0, { action: 'input', terminal: agentTermId, text: 'after-turn\r' })
    assert.equal(agentPty.input.at(-1), 'after-turn\r')

    // 7. User terminal permission flow: ask -> asking -> allow -> revokeAccess (round-trip, no deadlock).
    const userCreated = await send(0, { action: 'create', cols: 80, rows: 24 })
    const userTermId = userCreated.tab.terminal
    assert.equal(userCreated.tab.opener, 'user')
    assert.equal(userCreated.tab.agentAllowed, false)
    assert.equal(userCreated.tab.agentAsks, false)
    assert.equal(userCreated.tab.control, 'idle')
    assert.equal(userCreated.tab.waitingPassword, false)

    // Cross-session list/read on sess-b cannot see sess-a's terminals.
    const listB = await service.agentCall({ kind: 'list', sessionId: 'sess-b' })
    assert('result' in listB && listB.result.kind === 'list' && listB.result.terminals.length === 0)
    const crossRead = await service.agentCall({
      kind: 'read',
      sessionId: 'sess-b',
      terminalId: userTermId,
      lines: 20,
    })
    assert('error' in crossRead && crossRead.error.code === 'not_found')

    const askRead = await service.agentCall({
      kind: 'read',
      sessionId: 'sess-a',
      terminalId: userTermId,
      lines: 20,
    })
    assert('result' in askRead && askRead.result.kind === 'ask')

    frames.length = 0
    const askingAns = await service.agentCall({
      kind: 'asking',
      sessionId: 'sess-a',
      terminalId: userTermId,
      asking: true,
    })
    assert('result' in askingAns && askingAns.result.kind === 'terminal')
    await waitFor((f) => f.action === 'screen' && f.terminal === userTermId && f.agentAsks === true)

    const allowAns = await service.agentCall({
      kind: 'allow',
      sessionId: 'sess-a',
      terminalId: userTermId,
      allowed: true,
    })
    assert(
      'result' in allowAns &&
        allowAns.result.kind === 'terminal' &&
        allowAns.result.terminal.usable === true,
    )

    const agentInputOnUser = await service.agentCall({
      kind: 'input',
      sessionId: 'sess-a',
      terminalId: userTermId,
      text: 'allowed-cmd',
      enter: true,
    })
    assert('result' in agentInputOnUser && agentInputOnUser.result.kind === 'terminal')

    // revokeAccess on an agent-opened tab is rejected.
    await assert.rejects(send(0, { action: 'revokeAccess', terminal: agentTermId }), {
      code: 'operation_restricted',
    })

    // revokeAccess on the user-opened tab calls terminals.revokeAccess -> allow(false) -> clears agentAllowed & control.
    revokeCalls = []
    const revoked = await send(0, { action: 'revokeAccess', terminal: userTermId })
    assert.equal(revoked.action, 'revokeAccess')
    assert.equal(revoked.terminal, userTermId)
    assert.equal(revoked.tab.agentAllowed, false)
    assert.equal(revoked.tab.agentAsks, false)
    assert.equal(revoked.tab.control, 'idle')
    assert.deepEqual(revokeCalls, [{ sessionId: 'sess-a', terminalId: userTermId }])

    // Agent rename on user-named or unallowed tab asks unless asked:true.
    const askRename = await service.agentCall({
      kind: 'rename',
      sessionId: 'sess-a',
      terminalId: userTermId,
      name: 'agent-label',
      asked: false,
    })
    assert('result' in askRename && askRename.result.kind === 'ask')
    const okRename = await service.agentCall({
      kind: 'rename',
      sessionId: 'sess-a',
      terminalId: userTermId,
      name: 'agent-label',
      asked: true,
    })
    assert(
      'result' in okRename &&
        okRename.result.kind === 'terminal' &&
        okRename.result.terminal.name === 'agent-label',
    )

    // 8. runReply + agentCall(reply) strict validation, single-use grant, multiline bracketed paste.
    // Direct agentCall(reply) without an active confirmed runReply MUST be rejected.
    const unsolicitedReply = await service.agentCall({
      kind: 'reply',
      sessionId: 'sess-a',
      agentId: 'codex',
      folder: project,
      command: 'echo forged',
      fromDevice: false,
    })
    assert('error' in unsolicitedReply && unsolicitedReply.error.code === 'restricted')

    // Reject explicit confirmed:false, bad notify, unsafe command, missing replyCommand, false replyCommand.
    allowedReply.set('0:msg-1', 'echo hello')
    for (const bad of [
      {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo hello',
        notify: true,
        confirmed: false,
      },
      {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo hello',
        notify: true,
        confirmed: 'yes',
      },
      {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo hello',
        notify: 'yes',
      },
      {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo\u202ehello',
        notify: true,
      },
      {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo\rhello',
        notify: true,
      },
      {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo hello',
        notify: true,
        extra: 1,
      },
    ]) {
      await assert.rejects(send(0, bad), { code: 'invalid_request' })
    }
    replyHookEnabled = false
    await assert.rejects(
      send(0, {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo hello',
        notify: true,
        confirmed: true,
      }),
      { code: 'operation_restricted' },
    )
    replyHookEnabled = true
    await assert.rejects(
      send(0, {
        action: 'runReply',
        anchor: 'msg-1',
        command: 'echo tampered',
        notify: true,
        confirmed: true,
      }),
      { code: 'conflict' },
    )

    // Stale replyCommand changing while sessions.summary is awaiting rejects before sessions.runCommand!
    let releaseReplySummary
    delaySummary = new Promise((resolve) => {
      releaseReplySummary = resolve
    })
    const staleReply = send(0, {
      action: 'runReply',
      anchor: 'msg-1',
      command: 'echo hello',
      notify: true,
      confirmed: true,
    })
    allowedReply.delete('0:msg-1')
    releaseReplySummary()
    await assert.rejects(staleReply, { code: 'conflict' })

    // fromDevice: true in agentCall(reply) is ALWAYS rejected even during active runReply.
    allowedReply.set('0:msg-dev', 'echo from-dev')
    runCommandHook = async (params) => {
      const ans = await service.agentCall({
        kind: 'reply',
        sessionId: params.sessionId,
        agentId: 'codex',
        folder: project,
        command: params.command,
        fromDevice: true,
      })
      assert('error' in ans && ans.error.code === 'restricted')
      throw new Error('rejected_remote')
    }
    await assert.rejects(
      send(0, {
        action: 'runReply',
        anchor: 'msg-dev',
        command: 'echo from-dev',
        notify: true,
        confirmed: true,
      }),
      { code: 'request_failed' },
    )
    runCommandHook = null

    // Valid multiline runReply with CRLF + trailing newline + notify:false uses bracketed paste.
    allowedReply.set('0:msg-multi', 'echo line-1\necho line-2')
    nextPtyInit = (pty) => {
      setTimeout(() => pty.data('$ \x1b[?2004h'), 5)
    }
    const multiReply = await send(0, {
      action: 'runReply',
      anchor: 'msg-multi',
      command: 'echo line-1\r\necho line-2\r\n',
      notify: false,
      confirmed: true,
    })
    assert.equal(multiReply.action, 'runReply')
    assert.equal(multiReply.project, project)
    assert.equal(multiReply.session, 'sess-a')
    assert.equal(multiReply.notified, false)
    assert.equal(multiReply.tab.opener, 'reply')
    assert.equal(multiReply.tab.control, 'idle')
    const multiPty = ptys.at(-1)
    if (/^(?:pwsh(?:-preview)?|powershell)(?:\.exe)?$/i.test(multiPty.process)) {
      const scriptLine = multiPty.input.find((chunk) =>
        /^\. \(\[scriptblock\]::Create\([^\r\n]*\r$/.test(chunk),
      )
      assert(scriptLine, 'Expected PowerShell scriptblock wrapper for multiline runReply')
      const blockPath = /-LiteralPath '([^']+)'/.exec(scriptLine)?.[1]
      assert(blockPath, 'Expected temp block file path in PowerShell scriptblock')
      assert.equal(await readFile(blockPath, 'utf8'), 'echo line-1\necho line-2')
    } else {
      assert(
        multiPty.input.some((chunk) => chunk === '\x1b[200~echo line-1\recho line-2\x1b[201~\r'),
      )
    }

    // Single-line direct runReply (without extra confirmed flag) returns notified:true and allows immediate user typing.
    allowedReply.set('0:msg-one', 'echo single')
    nextPtyInit = (pty) => {
      setTimeout(() => pty.data('$ '), 5)
    }
    notifyOutcome = true
    const oneReply = await send(0, {
      action: 'runReply',
      anchor: 'msg-one',
      command: 'echo single\n',
      notify: true,
    })
    assert.equal(oneReply.notified, true)
    assert.equal(oneReply.tab.opener, 'reply')
    assert.equal(oneReply.tab.ownerAgentId, 'codex')
    assert.equal(oneReply.tab.control, 'idle')
    await send(0, { action: 'input', terminal: oneReply.tab.terminal, text: 'y\r' })

    // 8b. Put-in-terminal (create with command { text, run: false }), clear, runProjectScript, and closeAll.
    await assert.rejects(
      send(0, {
        action: 'create',
        cols: 80,
        rows: 24,
        command: { text: 'echo nope', run: true },
      }),
      { code: 'invalid_request' },
    )
    nextPtyInit = (pty) => {
      setTimeout(() => pty.data('$ '), 5)
    }
    const putTab = await send(0, {
      action: 'create',
      cols: 80,
      rows: 24,
      command: { text: 'echo draft-only', run: false },
    })
    const putPty = ptys.at(-1)
    for (
      let i = 0;
      i < 80 && !putPty.input.some((chunk) => chunk.includes('echo draft-only'));
      i++
    ) {
      await delay(10)
    }
    assert(putPty.input.some((chunk) => chunk.includes('echo draft-only') && !chunk.endsWith('\r')))
    putPty.data('\r\nbefore-clear\r\n')
    await waitFor(
      (f) =>
        f.action === 'screen' &&
        f.terminal === putTab.tab.terminal &&
        f.lines?.some((l) => l.includes('before-clear')),
    )
    frames.length = 0
    await send(0, { action: 'clear', terminal: putTab.tab.terminal })
    const clearedScreen = await waitFor(
      (f) =>
        f.action === 'screen' &&
        f.terminal === putTab.tab.terminal &&
        !f.lines?.some((l) => l.includes('before-clear')),
    )
    assert(!clearedScreen.lines.some((l) => l.includes('before-clear')))

    nextPtyInit = (pty) => {
      setTimeout(() => pty.data('$ '), 5)
    }
    const uiScript = await send(0, { action: 'runProjectScript', scriptId: 'dev' })
    assert.equal(uiScript.action, 'runProjectScript')
    assert.equal(uiScript.tab.opener, 'user')

    const closedBatch = await send(0, {
      action: 'closeAll',
      terminals: [putTab.tab.terminal, uiScript.tab.terminal],
    })
    assert.equal(closedBatch.action, 'closeAll')
    assert.deepEqual(
      [...closedBatch.closed].sort(),
      [putTab.tab.terminal, uiScript.tab.terminal].sort(),
    )

    // 9. script call: rejects fromDevice:true, accepts trusted local fromDevice:false and emits opened.
    const badScript = await service.agentCall({
      kind: 'script',
      sessionId: 'sess-a',
      folder: project,
      command: 'echo hi',
      name: 'dev',
      fromDevice: true,
    })
    assert('error' in badScript && badScript.error.code === 'restricted')

    frames.length = 0
    nextPtyInit = (pty) => {
      setTimeout(() => pty.data('$ '), 5)
    }
    const okScript = await service.agentCall({
      kind: 'script',
      sessionId: 'sess-a',
      folder: project,
      command: 'echo script-ok',
      name: 'dev',
      fromDevice: false,
    })
    assert('result' in okScript && okScript.result.kind === 'terminal')
    assert(
      frames.some(
        (f) =>
          f.action === 'opened' &&
          f.tab?.terminal === okScript.result.terminal.id &&
          f.tab?.opener === 'user',
      ),
    )

    // 10. wait reads output cleanly (never leaking prior password/takeover input);
    //     stop(close: false) writes Ctrl+C; stop(close: true) removes tab.
    fakeNow += 6_000
    agentPty.data('wait-visible-output\r\n')
    const readAns = await service.agentCall({
      kind: 'read',
      sessionId: 'sess-a',
      terminalId: agentTermId,
      lines: 20,
    })
    assert('result' in readAns && readAns.result.kind === 'output')
    assert(readAns.result.output.includes('wait-visible-output'))
    assert(!readAns.result.output.includes('s3cret'))

    const waitPromise = service.agentCall({
      kind: 'wait',
      sessionId: 'sess-a',
      terminalId: agentTermId,
      lines: 20,
    })
    fakeNow += 3_500
    const waitAns = await waitPromise
    assert('result' in waitAns && waitAns.result.kind === 'output')
    assert(waitAns.result.output.includes('wait-visible-output'))

    // Idle completed agent terminal is reused on subsequent run without opening a second tab.
    agentPty.data('$ ')
    for (let i = 0; i < 100 && !agentPty.input.some((chunk) => chunk.includes('secret-cmd')); ++i) {
      await delay(10)
    }
    service.onTabInfo({
      id: agentTermId,
      projectPath: project,
      sessionId: 'sess-a',
      shell: 'shell',
      title: 'shell',
      name: null,
      namedBy: null,
      busy: true,
      exitCode: null,
      createdAt: 1,
      owner: { agentId: 'codex', sessionId: 'sess-a' },
      agentAllowed: false,
      control: { kind: 'idle' },
      waiting: null,
      localUrl: null,
    })
    service.onTabInfo({
      id: agentTermId,
      projectPath: project,
      sessionId: 'sess-a',
      shell: 'shell',
      title: 'shell',
      name: null,
      namedBy: null,
      busy: false,
      exitCode: null,
      createdAt: 1,
      owner: { agentId: 'codex', sessionId: 'sess-a' },
      agentAllowed: false,
      control: { kind: 'idle' },
      waiting: null,
      localUrl: null,
    })
    const ptysBeforeReuse = ptys.length
    const reusedRun = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-a',
      agentId: 'codex',
      folder: project,
      command: 'echo reused-run',
    })
    assert('result' in reusedRun && reusedRun.result.kind === 'terminal')
    assert.equal(reusedRun.result.terminal.id, agentTermId)
    assert.equal(reusedRun.result.reused, true)
    assert.equal(ptys.length, ptysBeforeReuse)

    const stopInterrupt = await service.agentCall({
      kind: 'stop',
      sessionId: 'sess-a',
      terminalId: agentTermId,
      close: false,
    })
    assert('result' in stopInterrupt && stopInterrupt.result.kind === 'terminal')
    assert.equal(agentPty.input.at(-1), '\x03')

    frames.length = 0
    const stopClose = await service.agentCall({
      kind: 'stop',
      sessionId: 'sess-a',
      terminalId: agentTermId,
      close: true,
    })
    assert('result' in stopClose && stopClose.result.kind === 'closed')
    assert.equal(agentPty.stopped, true)
    assert(frames.some((f) => f.action === 'removed' && f.terminal === agentTermId))

    // 11. Session agent terminal limit (6) cannot be bypassed by concurrent runs, and LRU evicts exited/idle tabs.
    const openedAgents = []
    for (let i = 0; i < 6; i++) {
      const res = await service.agentCall({
        kind: 'run',
        sessionId: 'sess-b',
        agentId: 'codex',
        folder: project,
        command: `echo job-${i}`,
      })
      assert('result' in res && res.result.kind === 'terminal')
      openedAgents.push({ id: res.result.terminal.id, pty: ptys.at(-1) })
    }
    // All 6 are active/non-idle: 7th MUST be rejected instead of bypassing MAX_SESSION_AGENT_TERMINALS.
    const seventh = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-b',
      agentId: 'codex',
      folder: project,
      command: 'echo over-limit',
    })
    assert('error' in seventh && seventh.error.code === 'failed')

    // Once the oldest agent tab exits, LRU evicts it cleanly and admits a new one.
    openedAgents[0].pty.exit({ exitCode: 0 })
    frames.length = 0
    const afterEvict = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-b',
      agentId: 'codex',
      folder: project,
      command: 'echo after-evict',
    })
    assert('result' in afterEvict && afterEvict.result.kind === 'terminal')
    assert(frames.some((f) => f.action === 'removed' && f.terminal === openedAgents[0].id))

    // 12. session.removed during an in-flight reply aborts immediately without leaking PTY.
    allowedReply.set('1:msg-abort', 'echo a\necho b')
    const ptyCountBeforeAbort = ptys.length
    const abortingReply = send(1, {
      action: 'runReply',
      anchor: 'msg-abort',
      command: 'echo a\necho b',
      notify: false,
      confirmed: true,
    })
    await delay(25)
    service.receive({ type: 'session.removed', sessionId: 'sess-b' })
    await assert.rejects(abortingReply)
    assert(ptys.length > ptyCountBeforeAbort)
    assert.equal(ptys.at(-1).stopped, true)

    // 13. busyTerminals reports live busy tabs for update idle checks and fails closed after close().
    const busyTab = await service.agentCall({
      kind: 'run',
      sessionId: 'sess-a',
      agentId: 'codex',
      folder: project,
      command: 'echo idle-check',
    })
    assert('result' in busyTab && busyTab.result.kind === 'terminal')
    const busyTabId = busyTab.result.terminal.id
    const idleCheck = await service.busyTerminals(500)
    assert.equal(idleCheck.ok, true)
    assert.equal(idleCheck.items.length, 0)
    service.setBusy(busyTabId, true)
    const busyCheck = await service.busyTerminals(500)
    assert.equal(busyCheck.ok, true)
    assert(busyCheck.items.some((item) => item.id === busyTabId))
    service.setBusy(busyTabId, false)
    const afterIdleCheck = await service.busyTerminals(500)
    assert.equal(afterIdleCheck.ok, true)
    assert.equal(afterIdleCheck.items.length, 0)
  } finally {
    await service.close()
    await rm(scratchRoot, { recursive: true, force: true })
  }

  // After close(), agentCall cleanly returns unavailable and busyTerminals fails closed.
  const closedAns = await service.agentCall({ kind: 'list', sessionId: 'sess-a' })
  assert('error' in closedAns && closedAns.error.code === 'unavailable')
  const closedBusy = await service.busyTerminals(500)
  assert.deepEqual(closedBusy, { ok: false, items: [] })
}

if (import.meta.main) {
  const { build } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const root = path.resolve(import.meta.dirname, '../../..')
  const outDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-terminal-'))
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
            'live-terminal': path.join(import.meta.dirname, 'live-terminal.ts'),
            'live-agent-signin': path.join(import.meta.dirname, 'live-agent-signin.ts'),
          },
          external: [/^node:/],
          output: { format: 'cjs', entryFileNames: '[name].cjs' },
        },
      },
    })
    const require = createRequire(import.meta.url)
    const { TerminalService } = require(path.join(outDir, 'live-terminal.cjs'))
    const { signInMethods } = require(path.join(outDir, 'live-agent-signin.cjs'))
    await verifyLiveTerminal(TerminalService, signInMethods)
    console.log('Live terminal checks passed.')
  } finally {
    await rm(outDir, { recursive: true, force: true })
  }
}
