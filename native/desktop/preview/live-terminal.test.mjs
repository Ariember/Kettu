// Exercise the real TerminalManager and xterm parser without starting a shell.
import assert from 'node:assert/strict'
import { realpath } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname } from 'node:path'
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
    for (const action of ['input', 'resize', 'kill', 'scroll', 'rename']) {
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
