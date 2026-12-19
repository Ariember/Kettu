// Opt-in real service smoke check, called only with an owned, temporary project.
// Assertions use fixed labels: never print account details or PTY output.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { promisify } from 'node:util'

export async function initTestRepository(project) {
  // Don't inherit an outer repository's index, hooks or signing configuration.
  const run = (...args) => promisify(execFile)('git', args, { cwd: project, windowsHide: true })
  await run('init', '-b', 'main')
  await run('config', 'user.name', 'Desktop test')
  await run('config', 'user.email', 'desktop@example.invalid')
  await run('config', 'core.hooksPath', '.git/no-hooks')
  await run('config', 'commit.gpgSign', 'false')
  await run('config', 'core.autocrlf', 'false')
  await writeFile(join(project, 'README.md'), 'hello\n')
  await run('add', '--', 'README.md')
  await run('commit', '-m', 'Initial document')
  await run('branch', 'second')
}

export async function verifyWorkspace({ project, projectHandle, desktop, read, step }) {
  let token = 0
  const events = []
  async function call(service, data, expectedError, id = 9) {
    const req = { v: 1, op: 'service', service, id, token: ++token, data }
    desktop.stdin.write(JSON.stringify(req) + '\n')
    for (;;) {
      const frame = await read()
      assert.equal(frame.op, 'service')
      if (frame.token === 0) {
        events.push(frame)
        continue
      }
      assert.equal(frame.token, req.token)
      assert.equal(frame.service, service)
      assert.equal(frame.id, id)
      assert.equal(frame.error, expectedError)
      return frame.data
    }
  }
  const file = (action, params, error) => call('files', { project, action, ...params }, error)
  const git = (action, params) => call('git', { project, action, ...params })
  const term = (action, params) => call('terminal', { project, action, ...params })
  step('pin, unpin and re-pin the new project')
  assert.ok(projectHandle)
  for (const pinned of [true, false, true]) {
    const change = await call(
      'projects',
      { action: 'pin', handle: projectHandle, pinned },
      undefined,
      0,
    )
    assert.equal(change.project.path, project)
    assert.equal(change.project.handle, projectHandle)
    if (pinned) assert.equal(typeof change.project.pinnedAt, 'number')
    else assert.equal(change.project.pinnedAt, null)
  }
  step('settings read and write')
  const settings = await call('settings', { action: 'get' })
  assert.equal(settings.usage.fromComputer, false)
  const saved = await call('settings', {
    action: 'patch',
    patch: {
      appearance: { theme: 'dark' },
      terminal: { fontSize: 14 },
      general: { language: 'en' },
    },
  })
  assert.equal(saved.appearance.theme, 'dark')
  assert.equal(saved.terminal.fontSize, 14)
  step('account status')
  const account = await call('account', { action: 'status' })
  assert.equal(account.account.state, 'signed-out')
  assert(!JSON.stringify(account).includes('refreshToken'))
  step('remote access preferences and explicit start')
  const hosting = (data, error) => call('hosting', data, error, 0)
  const idle = await hosting({ action: 'status' })
  assert.equal(idle.enabled, false)
  assert.ok(idle.relay.pools.some((pool) => pool.slot === 'community' && pool.enabled))
  await hosting({ action: 'start' }, 'invalid_request')
  const configure = (field, value, slot) =>
    hosting({ action: 'configure', confirmed: true, field, value, ...(slot ? { slot } : {}) })
  // Exercise the bundled entry point without exposing a network listener or using an account.
  await configure('direct', false)
  await configure('pool', false, 'community')
  const named = await configure('name', 'Test workstation')
  assert.equal(named.enabled, false)
  assert.equal(named.name, 'Test workstation')
  assert.ok(named.relay.pools.every((pool) => !pool.enabled))
  const started = await hosting({ action: 'start', confirmed: true })
  assert.equal(started.enabled, true)
  assert.equal(started.state, 'off')
  assert.deepEqual(started.addresses, [])
  await hosting({ action: 'invite' }, 'host_start_failed')
  assert.equal((await hosting({ action: 'stop' })).enabled, false)
  step('usage totals')
  const today = await call('settings', { action: 'today' })
  assert.equal(today.total, 0)
  const summary = await call('usage', { action: 'load', range: '7', scope: 'kettu', firstDay: 1 })
  assert.equal(summary.status.unavailable, false)
  assert.deepEqual(summary.summary.days, [])
  step('project files')
  assert((await file('list')).paths.includes('README.md'))
  const path = 'README.md'
  const opened = await file('read', { path })
  assert.equal(opened.text, 'hello\n')
  assert(opened.version)
  const text = 'hello GPUI 文件\n'
  const written = await file('write', { path, version: opened.version, text })
  assert.notEqual(written.version, opened.version)
  await file('write', { path, version: opened.version, text: 'stale' }, 'conflict')
  assert.equal(await readFile(join(project, path), 'utf8'), text)
  await file('read', { path: '../outside' }, 'invalid_path')
  step('file create rename delete')
  await file('create', { path: 'notes', kind: 'folder' })
  await file('create', { path: 'notes/one.md', kind: 'file' })
  await file('rename', { from: 'notes/one.md', to: 'notes/two.md' })
  assert((await file('list')).paths.includes('notes/two.md'))
  const confirm = await file('prepareDelete', { path: 'notes/two.md' })
  await file('delete', { path: 'notes/two.md', nonce: confirm.nonce, permanently: true })
  assert(!(await file('list')).paths.includes('notes/two.md'))
  step('Git working tree')
  const status = await git('status')
  assert.equal(status.kind, 'repo')
  assert.equal(status.branch, 'main')
  assert(status.files.some((f) => f.path === path))
  const version = token
  step('Git file diff')
  const diff = await git('diff', { version, path, oid: null })
  assert.equal(diff.kind, 'text')
  assert(diff.rows.some((row) => row[2] === text.trim()))
  step('Git commit')
  await git('status')
  const commit = await git('commit', {
    version: token,
    paths: [path],
    message: 'Update document',
    confirmed: true,
  })
  assert.equal(commit.kind, 'done')
  const { stdout } = await promisify(execFile)('git', ['show', 'HEAD:README.md'], {
    cwd: project,
    windowsHide: true,
  })
  assert.equal(stdout, text)
  step('Git branches')
  const clean = await git('status')
  const head = token
  assert.equal(clean.files.length, 0)
  const details = await git('details', { version: head, oid: clean.oid })
  assert.equal(details.subject, 'Update document')
  assert(details.files.some((f) => f.path === path))
  assert((await git('branches', { version: head })).branches.some((b) => b.name === 'second'))
  step('Git switch')
  const switched = await git('switch', { version: head, branch: 'second', confirmed: true })
  assert.equal(switched.kind, 'done')
  assert.equal((await git('status')).branch, 'second')
  assert.equal(await readFile(join(project, path), 'utf8'), 'hello\n')
  step('Git composer workspace')
  const ws = await git('workspace')
  assert.equal(ws.kind, 'repo')
  assert.equal(ws.branch, 'second')
  assert.equal(typeof ws.oid, 'string')
  assert.equal(ws.branchTemplate, 'kettu/{slug}')
  const wsBranches = await git('workspaceBranches')
  assert(wsBranches.branches.some((b) => b.name === 'main'))
  assert(wsBranches.branches.some((b) => b.name === 'second' && b.current))
  const wsSwitch = await git('workspaceSwitch', { branch: 'main', create: false })
  assert.equal(wsSwitch.ok, true)
  assert.equal(wsSwitch.branch, 'main')
  const wsTpl = await git('workspaceTemplate', { branchTemplate: 'dev/{slug}' })
  assert.equal(wsTpl.branchTemplate, 'dev/{slug}')
  assert.equal((await git('workspace')).branchTemplate, 'dev/{slug}')
  step('terminal create')
  const created = await term('create', { cols: 80, rows: 18 })
  const terminal = created.tab.terminal
  assert(terminal)
  try {
    step('terminal resize and input')
    await term('resize', { terminal, cols: 92, rows: 20 })
    await term('input', { terminal, text: 'echo GPUI_PTY_OK > terminal-check.txt\r' })
    step('terminal working directory')
    const output = join(project, 'terminal-check.txt')
    let ok = false
    for (let i = 0; i < 150; i++) {
      const bytes = await readFile(output).catch((error) => {
        if (error.code !== 'ENOENT') throw error
      })
      if (bytes?.toString().replaceAll('\0', '').includes('GPUI_PTY_OK')) {
        ok = true
        break
      }
      await delay(100)
    }
    assert(ok)
    step('terminal output')
    await term('input', { terminal, text: 'echo GPUI_SCREEN_OK\r' })
    for (let i = 0; i < 60; i++) {
      await delay(80)
      await term('list')
      if (
        events.some(
          (e) =>
            e.service === 'terminal' &&
            e.data.lines?.some((line) => line.trim() === 'GPUI_SCREEN_OK'),
        )
      )
        break
    }
    assert(
      events.some(
        (e) =>
          e.service === 'terminal' &&
          e.data.lines?.some((line) => line.trim() === 'GPUI_SCREEN_OK'),
      ),
    )
  } finally {
    await term('kill', { terminal })
  }
  assert.deepEqual((await term('list')).tabs, [])
  assert(events.some((e) => e.service === 'files' && e.data.event === 'changed'))
}
