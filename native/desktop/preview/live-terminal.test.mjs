// Exercise the real TerminalManager and xterm parser without starting a shell.
// Run alone with `node native/desktop/preview/live-terminal.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, realpath, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path, { dirname } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

export async function verifyLiveTerminal(TerminalService) {
  const scratchRoot = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-term-ws-')))
  const project = path.join(scratchRoot, 'main-repo')
  const otherProject = path.join(scratchRoot, 'other-repo')
  const wtRoot = path.join(scratchRoot, 'wt-feat')
  const wtSub = path.join(wtRoot, 'packages', 'app')
  const missingWt = path.join(scratchRoot, 'wt-missing')
  const other = dirname(scratchRoot)
  await mkdir(project, { recursive: true })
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
      return (_file, _args, { cols, rows, cwd }) => {
        if (broken) throw new Error(hidden)
        const pty = {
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
  const service = new TestService({
    port: {
      async request(method, params) {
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
  })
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
  } finally {
    await service.close()
    await rm(scratchRoot, { recursive: true, force: true })
  }
  assert(ptys.at(-1).stopped)
  await assert.rejects(send(1, create), { code: 'session_closed' })
}

if (import.meta.main) {
  const { build } = await import('vite')
  const root = path.resolve(import.meta.dirname, '../../..')
  const outDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-terminal-'))
  try {
    await build({
      configFile: false,
      root,
      envDir: false,
      logLevel: 'silent',
      resolve: { alias: { '@shared': path.resolve(root, 'src/shared') } },
      ssr: { noExternal: true },
      build: {
        ssr: true,
        outDir,
        emptyOutDir: true,
        minify: false,
        rolldownOptions: {
          input: { 'live-terminal': path.join(import.meta.dirname, 'live-terminal.ts') },
          external: [/^node:/, 'node-pty'],
          output: { format: 'cjs', entryFileNames: '[name].cjs' },
        },
      },
    })
    const require = createRequire(import.meta.url)
    const { TerminalService } = require(path.join(outDir, 'live-terminal.cjs'))
    await verifyLiveTerminal(TerminalService)
    console.log('Live terminal checks passed.')
  } finally {
    await rm(outDir, { recursive: true, force: true })
  }
}
