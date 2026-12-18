// Exercise the real TerminalManager and xterm parser without starting a shell.
// Run alone with `node native/desktop/preview/live-terminal.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, realpath, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path, { dirname } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

export async function verifyLiveTerminal(TerminalService) {
  const project = await realpath(tmpdir())
  const other = dirname(project)
  const frames = []
  const ptys = []
  const bindings = new Map([
    [0, 'first'],
    [1, 'second'],
  ])
  const hidden = 'private-spawn-error'
  let broken = false
  class TestService extends TerminalService {
    async loadPty() {
      if (broken) throw new Error(hidden)
      return (_file, _args, { cols, rows, cwd }) => {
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
        assert.equal(method, 'sessions.list')
        assert([project, other].includes(params.projectPath))
        return [...bindings.values()].map((id) => ({ id, projectPath: project }))
      },
    },
    project(path) {
      assert([project, other].includes(path))
      return path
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
    await assert.rejects(send(0, { ...create, project: other }), { code: 'operation_restricted' })
    await assert.rejects(send(0, { action: 'kill', terminal, project: other }), {
      code: 'not_found',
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
    ptys[1].exit({ exitCode: 17 })
    await waitFor((f) => f.terminal === second.tab.terminal && f.exitCode === 17)
    await assert.rejects(send(1, { action: 'input', terminal: second.tab.terminal, text: 'x' }), {
      code: 'session_closed',
    })
    await send(0, create)
    service.receive({ type: 'session.removed', sessionId: 'first' })
    assert(ptys[2].stopped)
    bindings.set(2, null)
    const draft = await send(2, create)
    assert.equal(draft.session, null)
    bindings.set(2, 'promoted')
    const promoted = await send(2, { action: 'list' })
    assert.equal(promoted.session, 'promoted')
    assert.equal(promoted.tabs[0].terminal, draft.tab.terminal)
    await send(2, { action: 'input', terminal: draft.tab.terminal, text: 'q' })
    assert.deepEqual(ptys[3].input, ['q'])
    service.receive({ type: 'session.summary', summary: { id: 'promoted', archivedAt: 2 } })
    assert(ptys[3].stopped)
    bindings.set(3, 'removed-during-open')
    const opening = send(3, create)
    service.receive({ type: 'session.removed', sessionId: 'removed-during-open' })
    await assert.rejects(opening, { code: 'session_closed' })
    assert.equal(ptys.length, 4)
    await send(1, create)
    assert(!JSON.stringify(frames).includes(hidden))
  } finally {
    await service.close()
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
