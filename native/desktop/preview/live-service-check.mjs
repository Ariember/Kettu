// Real local detection only. Never open a session, send a prompt or use a supplied profile.
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { cp, mkdir, mkdtemp, readdir, realpath, rm, stat, symlink } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { writePluginProbe } from './plugin-probe.mjs'
import { buildLiveBundle } from './live-service-build.mjs'
import { initTestRepository, verifyWorkspace } from './live-workspace-check.mjs'

const launcher = join(import.meta.dirname, 'run-live.mjs')
const args = process.argv.slice(2)
if (args.length && (args.length !== 2 || args[0] !== '--package' || !args[1])) {
  throw new Error('Expected --package DIRECTORY or no arguments')
}
let step = 'build'

async function installProbe(port, root) {
  const folder = await writePluginProbe(root)
  const plan = await port.request('plugins.inspect', { source: { kind: 'local', path: folder } })
  const { id: pluginId } = await port.request('plugins.install', { token: plan.token })
  const run = () => port.request('plugins.actionRun', { pluginId, actionId: 'probe' })
  assert.deepEqual(await run(), { ok: true, notice: 'PROBE' })
  await port.request('plugins.setEnabled', { pluginId, enabled: false })
  assert.equal((await run()).ok, false)
  await port.request('plugins.setEnabled', { pluginId, enabled: true })
  assert.deepEqual(await run(), { ok: true, notice: 'PROBE' })
  return pluginId
}

async function check() {
  for (const key of Object.keys(process.env)) {
    if (key.startsWith('GIT_')) delete process.env[key]
  }
  process.env.GIT_CONFIG_NOSYSTEM = '1'
  process.env.GIT_CONFIG_GLOBAL = process.platform === 'win32' ? 'NUL' : '/dev/null'
  const bundle = await buildLiveBundle(true)
  const { startLiveService, answerDesktopCall } = await import(bundle)
  step = 'unsupported desktop calls'
  const replies = []
  const receiver = {
    browserResult: (...args) => replies.push(args),
    openBrowserResult: (...args) => replies.push(args),
    settingsResult: (...args) => replies.push(args),
    themeResult: (...args) => replies.push(args),
  }
  answerDesktopCall(receiver, { type: 'host:browser-call', callId: 11, tool: 'browser_snapshot' })
  answerDesktopCall(receiver, { type: 'host:open-browser', callId: 12 })
  answerDesktopCall(receiver, { type: 'host:settings-call', callId: 13, call: { kind: 'read' } })
  answerDesktopCall(receiver, {
    type: 'host:settings-call',
    callId: 14,
    call: { kind: 'change', patch: { appearance: { theme: 'dark' } } },
  })
  answerDesktopCall(receiver, { type: 'host:theme-call', callId: 15, call: { kind: 'list' } })
  assert.deepEqual(
    replies.map(([id]) => id),
    [11, 12, 13, 14, 15],
  )
  assert.equal(replies[0][1], undefined)
  assert.equal(replies[0][2].code, 'unavailable')
  assert.match(replies[0][2].message, /browser is unavailable/)
  assert.equal(replies[1][1], false)
  assert.deepEqual(replies[2][1], { error: 'settings_unavailable' })
  assert.deepEqual(replies[3][1], { error: 'settings_unavailable' })
  assert.deepEqual(replies[4][1], { error: 'themes_unavailable' })
  const start = () => startLiveService(() => {})
  const root = await realpath(await mkdtemp(join(tmpdir(), 'gpui-live-check-')))
  const project = join(root, 'project')
  try {
    step = 'close during build'
    const quick = spawn(process.execPath, [launcher], {
      env: { ...process.env, KETTU_GPUI_DATA_DIR: root },
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
      timeout: 30_000,
    })
    let output = 0
    quick.stdout.on('data', (data) => {
      output += data.length
    })
    const finished = once(quick, 'close')
    quick.stdin.end()
    assert.equal((await finished)[0], 0)
    assert.equal(output, 0)
    assert.deepEqual(await readdir(root), [])
    step = 'reject relative profile'
    process.env.KETTU_GPUI_DATA_DIR = 'relative'
    await assert.rejects(start, { code: 'host_start_failed' })
    await mkdir(project)
    step = 'reject redirected profile'
    const redirected = join(root, 'redirected')
    await mkdir(redirected)
    await symlink(project, join(redirected, 'Oinas'), 'junction')
    process.env.KETTU_GPUI_DATA_DIR = redirected
    await assert.rejects(start, { code: 'host_start_failed' })
    assert.deepEqual(await readdir(project), [])
    step = 'reject an unrelated existing profile'
    const other = join(root, 'other')
    const unrelated = join(other, 'Oinas')
    await mkdir(join(unrelated, 'keep'), { recursive: true })
    process.env.KETTU_GPUI_DATA_DIR = other
    await assert.rejects(start, { code: 'host_start_failed' })
    assert.deepEqual(await readdir(unrelated), ['keep'])
    step = 'reject reserved profile'
    process.env.KETTU_USER_DATA = project
    process.env.KETTU_GPUI_DATA_DIR = project
    await assert.rejects(start, { code: 'host_start_failed' })
    assert.deepEqual(await readdir(project), [])
    delete process.env.KETTU_USER_DATA
    process.env.KETTU_GPUI_DATA_DIR = root
    const legacy = join(root, 'Kettu GPUI Dev')
    await mkdir(join(legacy, 'keep'), { recursive: true })
    step = 'start'
    const service = await start()
    let pluginId
    try {
      step = 'projects'
      const { port } = service
      assert.deepEqual(await port.request('projects.list', undefined), [])
      const added = await port.request('projects.add', { path: project })
      assert.equal(added.path, project)
      step = 'open the usage database'
      const usage = await port.request('usage.total', { from: 0, to: 1 })
      assert.equal(usage.total, 0)
      step = 'install and run a desktop plugin'
      pluginId = await installProbe(port, root)
      step = 'agents.list'
      const agents = await port.request('agents.list', undefined)
      assert(!agents.some(({ id }) => id === 'fake-agent'))
      for (const agentId of ['codex', 'antigravity']) {
        step = 'agents.check ' + agentId
        assert(agents.find(({ id }) => id === agentId)?.registered)
        const checked = await port.request('agents.check', { agentId })
        const status = checked.find(({ id }) => id === agentId)
        assert(status?.registered)
        const detected = ['available', 'starting', 'ready'].includes(status.state)
        process.stderr.write(agentId + (detected ? ' detected\n' : ' unavailable\n'))
      }
    } finally {
      await Promise.all([service.close(), service.close()])
    }
    assert.deepEqual(await readdir(legacy), ['keep'])

    step = 'worker storage'
    for (const file of ['threads.db', 'usage.db']) {
      assert((await stat(join(root, 'Oinas', 'state', file))).size > 0)
    }
    step = 'second process'
    const child = spawn(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        "const {startLiveService}=await import(process.argv[1]); await startLiveService(()=>{}); process.send('ready')",
        bundle,
      ],
      { windowsHide: true, stdio: ['ignore', 'pipe', 'ignore', 'ipc'], timeout: 60_000 },
    )
    let noisy = false
    child.stdout.on('data', () => {
      noisy = true
    })
    const exited = once(child, 'close')
    try {
      const [message] = await Promise.race([once(child, 'message'), exited])
      assert.equal(message, 'ready')
      step = 'profile lock'
      await assert.rejects(start, { code: 'profile_busy' })
      if (process.platform === 'win32') {
        step = 'source build alongside the installed profile'
        const appData = process.env.APPDATA
        process.env.APPDATA = root
        delete process.env.KETTU_GPUI_DATA_DIR
        try {
          const source = await start()
          try {
            assert.deepEqual(await source.port.request('projects.list', undefined), [])
            await stat(join(root, 'Oinas Dev', 'gpui-lock.sqlite'))
          } finally {
            await source.close()
          }
        } finally {
          process.env.KETTU_GPUI_DATA_DIR = root
          if (appData === undefined) delete process.env.APPDATA
          else process.env.APPDATA = appData
        }
        await assert.rejects(start, { code: 'profile_busy' })
      }
    } finally {
      child.kill('SIGKILL')
      await exited
    }
    assert(!noisy)
    step = 'crash recovery'
    // Exercise the same bundle, locale, pipe and EOF path as the native client.
    const another = join(root, 'project-\u6587\u4ef6')
    await mkdir(another)
    step = 'prepare disposable repository'
    await initTestRepository(another)
    let executable = process.execPath
    let entry = ['--optimize-for-size', '--expose-gc', launcher]
    let cwd = root
    if (args.length) {
      step = 'standalone runtime'
      // Node resolves dependencies relative to its entry and walks up to
      // node_modules. Test a relocated copy outside this checkout.
      const destination = join(root, 'Oinas 本地版')
      const runtime = join(destination, 'runtime')
      const name = process.platform === 'win32' ? 'Oinas.exe' : 'Oinas'
      await mkdir(destination)
      await cp(resolve(args[1], name), join(destination, name))
      const cli = (arg) =>
        spawnSync(join(destination, name), [arg], {
          cwd: root,
          encoding: 'utf8',
          timeout: 10_000,
          windowsHide: true,
        })
      const version = cli('--version')
      assert.equal(version.status, 0)
      assert.match(version.stdout.trim(), /^Oinas GPUI \S+ \(standalone\)$/)
      assert.equal(cli('--test-host').status, 2)
      await cp(resolve(args[1], 'runtime'), runtime, { recursive: true })
      executable = join(runtime, process.platform === 'win32' ? 'node.exe' : 'node')
      entry = [
        '--no-global-search-paths',
        '--optimize-for-size',
        '--expose-gc',
        join(runtime, 'desktop.cjs'),
      ]
      cwd = runtime
    }
    const desktop = spawn(executable, [...entry, 'zh-CN'], {
      cwd,
      env: { ...process.env, NODE_OPTIONS: undefined, NODE_PATH: undefined },
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
      timeout: 120_000,
    })
    const closed = once(desktop, 'close')
    const lines = createInterface({ input: desktop.stdout })[Symbol.asyncIterator]()
    const read = async () => JSON.parse((await lines.next()).value)
    try {
      const catalog = await read()
      assert.equal(catalog.v, 1)
      assert.equal(catalog.op, 'catalog')
      assert.deepEqual(catalog.sessions, [])
      assert.deepEqual(
        catalog.projects.map(({ path }) => path),
        [project],
      )
      step = 'private host pipe'
      desktop.stdin.write(JSON.stringify({ v: 1, op: 'addproject', id: 9, path: another }) + '\n')
      // CLI discovery and adding a project proceed independently.
      let added
      let installed
      while (!added || !installed) {
        const reply = await read()
        if (reply.op === 'project') {
          assert(!added)
          added = reply
        } else if (reply.op === 'service') {
          // The restored plugin host announces notification support during discovery.
          assert.equal(reply.service, 'market')
          assert.equal(reply.id, 0)
          assert.equal(reply.token, 0)
          assert.equal(reply.data.event, 'pluginDesktop')
          assert.equal(reply.data.op, 'noticeSupport')
          assert.equal(typeof reply.data.enabled, 'boolean')
        } else {
          assert.equal(reply.op, 'agents')
          assert.equal(new Set(reply.agents.map((a) => a.id)).size, reply.agents.length)
          if (!reply.discovering) installed = reply
        }
      }
      assert.equal(installed.v, 1)
      for (const id of ['codex', 'antigravity']) {
        assert(installed.agents.some((agent) => agent.id === id))
      }
      assert.equal(added.op, 'project')
      assert.equal(added.id, 9)
      assert.equal(added.project.path, another)
      await verifyWorkspace({
        project: another,
        projectHandle: added.project.handle,
        desktop,
        read: async () => {
          // Login and runtime state can change between workspace replies.
          for (;;) {
            const frame = await read()
            if (frame.op !== 'agents') return frame
            assert.equal(frame.discovering, undefined)
            assert.equal(frame.v, 1)
          }
        },
        step: (name) => {
          step = name
        },
      })
      step = 'clean shutdown'
    } finally {
      desktop.stdin.end()
      assert.equal((await closed)[0], 0)
    }
    assert((await lines.next()).done)
    step = 'persisted projects'
    const restarted = await start()
    try {
      step = 'run the restored plugin and uninstall it'
      const probe = { pluginId, actionId: 'probe' }
      assert.deepEqual(await restarted.port.request('plugins.actionRun', probe), {
        ok: true,
        notice: 'PROBE',
      })
      await restarted.port.request('plugins.uninstall', { pluginId })
      assert.equal((await restarted.port.request('plugins.actionRun', probe)).ok, false)
      step = 'persisted projects'
      const projects = await restarted.port.request('projects.list', undefined)
      assert.deepEqual(projects.map(({ path }) => path).sort(), [project, another].sort())
      step = 'persisted project pin'
      assert.equal(projects.find((p) => p.path === project).pinnedAt, null)
      assert.equal(typeof projects.find((p) => p.path === another).pinnedAt, 'number')
      step = 'persisted settings'
      assert.equal(restarted.runtime.settings.locale(), 'en')
      const settings = await restarted.runtime.settings.handle(0, 1, { action: 'get' })
      assert.equal(settings.terminal.fontSize, 14)
      assert.equal(settings.appearance.theme, 'dark')
    } finally {
      await restarted.close()
    }
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

try {
  await check()
  process.stderr.write('Live service checks passed.\n')
} catch {
  process.stderr.write('Live service check failed at ' + step + '.\n')
  process.exitCode = 1
}
