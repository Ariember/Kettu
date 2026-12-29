// In-memory host only. No process, account, user settings or network access.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { mock } from 'node:test'
import { runnerImport } from 'vite'

const APP = 'computer-use.allowed-apps'
const BLOCKED = 'computer-use.blocked-apps'
const HOST = 'one'
const GEN = 42
const canary = 'private-fixture-canary'
const one = { id: 'editor.exe', name: 'Text Editor' }
const two = { id: 'com.example.Browser', name: '浏览器' }
const text = (value, n) => value.slice(0, n)

function createHost(initial) {
  const calls = []
  const state = {
    generation: GEN,
    initial: structuredClone(initial),
    apps: [one, two],
    system: 'Windows 11 x64',
    supported: true,
    tools: {
      git: { found: true, version: '2.48.1' },
      gh: { state: 'ready', account: 'fixture-user', version: '2.39.1' },
      glab: { hosts: { [canary]: { account: canary } } },
    },
    infoHook: () => {},
    gitHook: () => {},
    getHook: () => {},
    updateHook: () => {},
  }
  const part = () => ({
    ...state.initial,
    computerUse: { ...state.initial.computerUse, allowedApps: structuredClone(state.apps) },
  })
  const hub = {
    settingsPort(host) {
      return {
        generation: state.generation,
        get: async () => {
          calls.push(['settings.get', host])
          state.getHook()
          return part()
        },
        update: async (patch, expectedComputerApps) => {
          calls.push(['settings.update', host, patch, expectedComputerApps])
          state.updateHook()
          if (state.ignoreWrite !== true) {
            if (patch.computerUse.allowedApps) state.apps = patch.computerUse.allowedApps
            if (patch.computerUse.blockedApps) {
              const blocked = patch.computerUse.blockedApps
              state.initial.computerUse.blockedApps = blocked
              state.apps = state.apps.filter((a) => !blocked.some((b) => b.id === a.id))
            }
          }
          return part()
        },
      }
    },
    updatesPort(host) {
      return {
        generation: state.generation,
        info: async () => {
          calls.push(['host.info', host])
          state.infoHook()
          return {
            system: state.system,
            version: state.version,
            computerUse: state.supported,
            userDataPath: canary,
          }
        },
      }
    },
    port(host) {
      return {
        request: async (method, args) => {
          calls.push([method, host, args])
          state.gitHook()
          return state.tools
        },
      }
    },
  }
  return { hub, state, calls, part }
}

export async function verifyHostOptions() {
  const shared = path.resolve(import.meta.dirname, '../../../src/shared')
  const config = { resolve: { alias: { '@shared': shared } }, logLevel: 'silent' }
  const { module: options } = await runnerImport(
    path.join(import.meta.dirname, 'live-host-options.ts'),
    config,
  )
  const { module: settings } = await runnerImport(path.join(shared, 'settings.ts'), config)
  const { module: admin } = await runnerImport(path.join(shared, 'remote/host-admin.ts'), config)
  const initial = admin.hostSettingsPart(settings.DEFAULT_SETTINGS)
  const fixture = () => {
    const host = createHost(initial)
    const read = (section = 'permissions', part = host.part()) =>
      options.readHostOptions(host.hub, HOST, GEN, section, part, text)
    const remove = (edit, id = HOST) => options.revokeHostApp(host.hub, id, GEN, edit)
    const review = async () => {
      const [row] = await read()
      return { generation: GEN, key: APP, item: row.item, before: true, value: false }
    }
    return { ...host, read, remove, review }
  }
  const neverWrite = (calls) =>
    assert.equal(
      calls.some(([method]) => method === 'settings.update'),
      false,
    )
  const denied = { code: 'operation_restricted' }
  const stale = { code: 'session_closed' }
  const failed = { code: 'request_failed', message: 'request_failed' }

  {
    const { read, state, calls } = fixture()
    assert.deepEqual(await read('advanced'), [])
    assert.deepEqual(calls, [])
    const tools = await read('devtools')
    assert.deepEqual(tools, [
      { key: 'git.git', value: 'found', display: '2.48.1', editable: false },
      { key: 'git.gh', value: 'ready', display: 'fixture-user', editable: false },
      { key: 'terminal.shell', value: 'windows', editable: false },
    ])
    assert.deepEqual(calls, [
      ['host.info', HOST],
      ['git.tools', HOST, undefined],
    ])
    state.system = 'Linux x64'
    state.tools.gh = { state: 'signed-out', account: canary }
    state.tools.git = { found: false, version: canary }
    assert.deepEqual(await read('devtools'), [
      { key: 'git.git', value: 'missing', editable: false },
      { key: 'git.gh', value: 'signed-out', editable: false },
      { key: 'terminal.shell', value: 'login', editable: false },
    ])
    state.tools.gh = { state: 'not-installed' }
    state.initial.terminal.shellPath = 'C:\\Users\\' + canary + '\\pwsh.exe'
    const windows = await read('devtools')
    assert.equal(windows[1].value, 'not-installed')
    assert.deepEqual(windows[2], {
      key: 'terminal.shell',
      value: 'custom',
      display: 'pwsh.exe',
      editable: false,
    })
    assert(!JSON.stringify(windows).includes(canary))
    state.initial.terminal.shellPath = '/home/' + canary + '/bin/zsh'
    assert.equal((await read('devtools'))[2].display, 'zsh')
    state.tools.gh = { state: 'ready', account: 'https://user:' + canary + '@example.org' }
    state.tools.git = { found: true, version: '2.44\n' + canary }
    for (const shell of [
      'https://u:' + canary + '@example.org/program',
      '/tmp/secret=' + canary,
      'C:\\root\\' + canary + '\ncmd',
    ]) {
      state.initial.terminal.shellPath = shell
      const result = await read('devtools')
      assert.equal(result[2].value, 'unavailable')
      assert(result.every((entry) => entry.display === undefined))
      assert(!JSON.stringify(result).includes(canary))
    }
    state.gitHook = () => {
      throw new Error(canary)
    }
    assert.deepEqual(
      (await read('devtools')).slice(0, 2).map((item) => item.value),
      ['unavailable', 'unavailable'],
    )
    state.gitHook = () => {
      state.generation++
    }
    await assert.rejects(read('devtools'), stale)
    neverWrite(calls)
  }

  {
    const { read, state, calls } = fixture()
    for (const supported of [undefined, false, 'true']) {
      state.supported = supported
      assert.deepEqual(await read(), [])
    }
    state.supported = true
    assert.deepEqual(await read('permissions', {}), [])
    state.apps = []
    assert.deepEqual(await read(), [{ key: APP, editable: false, value: false }])
    state.apps = [one, one]
    await assert.rejects(read(), failed)
    state.apps = [{ ...one, token: canary }]
    await assert.rejects(read(), failed)
    state.apps = [{ ...one, id: 'https://user:' + canary + '@example.org' }]
    await assert.rejects(read(), failed)
    state.apps = [{ ...one, name: 'Bearer ' + canary }]
    const [safe] = await read()
    assert.equal(safe.label, one.id)
    assert(!JSON.stringify(safe).includes(canary))
    assert(calls.every(([method]) => method === 'host.info'))
  }

  {
    const { read, remove, calls, state } = fixture()
    const [first, second] = await read()
    assert.equal(first.key, APP)
    assert.equal(first.value, true)
    assert.equal(first.editable, true)
    assert.equal(first.label, one.name)
    assert.equal(second.display, two.id)
    assert.equal(second.label, two.name)
    assert.match(first.item, /^[a-f0-9]{32}$/)
    assert.notEqual(first.item, second.item)
    const edit = { generation: GEN, key: APP, item: first.item, before: true, value: false }
    await assert.rejects(remove({ ...edit, allowedApps: [] }), { code: 'unexpected_field' })
    for (const patch of [
      { value: true },
      { value: null },
      { before: false },
      { item: one.id },
      { generation: GEN + 1 },
      { key: 'computer-use.enabled' },
    ])
      await assert.rejects(remove({ ...edit, ...patch }), denied)
    await assert.rejects(remove(edit, 'other'), denied)
    await assert.rejects(fixture().remove(edit), denied)
    assert.deepEqual(calls, [['host.info', HOST]])
    const action = remove(edit)
    await assert.rejects(remove({ ...edit, item: second.item }), denied)
    const result = await action
    assert.deepEqual(result.computerUse.allowedApps, [two])
    assert.deepEqual(state.apps, [two])
    assert.deepEqual(calls, [
      ['host.info', HOST],
      ['host.info', HOST],
      ['settings.get', HOST],
      ['settings.update', HOST, { computerUse: { allowedApps: [two] } }, [one, two]],
    ])
    await assert.rejects(remove(edit), denied)
  }

  {
    const { hub, read, calls, state } = fixture()
    const protectedApp = { ...one, installRoot: '/opt/' + canary, publisher: canary }
    state.apps = [protectedApp, two]
    const update = (edit) => options.editHostBlockedApp(hub, HOST, GEN, edit)
    state.version = '0.1.108'
    const legacy = (await read()).find((row) => row.key === BLOCKED)
    assert.equal(legacy.editable, false)
    const add = {
      generation: GEN,
      key: BLOCKED,
      item: legacy.item,
      before: false,
      value: true,
      id: one.id.toUpperCase(),
      name: one.name,
    }
    await assert.rejects(update(add), denied)
    state.version = '0.2.0'
    delete state.initial.computerUse.blockedApps
    const unsupported = (await read()).find((row) => row.key === BLOCKED)
    assert.equal(unsupported.editable, false)
    state.initial.computerUse.blockedApps = []
    await assert.rejects(update({ ...add, item: unsupported.item }), denied)
    const rows = await read()
    assert(!JSON.stringify(rows).includes(canary))
    add.item = rows.find((row) => row.key === BLOCKED).item
    await assert.rejects(update({ ...add, blockedApps: [] }), { code: 'unexpected_field' })
    await assert.rejects(update({ ...add, item: rows[0].item }), denied)
    await assert.rejects(update({ ...add, id: 'editor#1.exe' }), { code: 'invalid_request' })
    state.initial.computerUse.blockedApps = [two]
    await assert.rejects(update(add), denied)
    neverWrite(calls)
    state.initial.computerUse.blockedApps = []
    add.item = (await read()).find((row) => row.key === BLOCKED).item
    const saved = await update(add)
    assert.deepEqual(saved.computerUse.blockedApps, [one])
    assert.deepEqual(saved.computerUse.allowedApps, [two])
    await assert.rejects(update(add), denied)
    const item = (await read()).find((row) => row.key === BLOCKED && row.value)
    assert.equal(item.display, one.id)
    const remove = { generation: GEN, key: BLOCKED, item: item.item, before: true, value: false }
    const result = await update(remove)
    assert.deepEqual(result.computerUse.blockedApps, [])
    assert.deepEqual(result.computerUse.allowedApps, [two])
  }

  for (const changed of [[two], [two, one], [one, { ...two, name: 'changed' }]]) {
    const { review, state, remove, calls } = fixture()
    const edit = await review()
    state.apps = changed
    await assert.rejects(remove(edit), denied)
    neverWrite(calls)
  }

  {
    const { review, remove, state, calls } = fixture()
    const old = await review()
    const current = await review()
    await assert.rejects(remove(old), denied)
    state.supported = false
    await assert.rejects(remove(current), denied)
    neverWrite(calls)
  }
  {
    const { review, remove, calls } = fixture()
    const edit = await review()
    const future = Date.now() + 300_001
    const now = mock.method(Date, 'now', () => future)
    try {
      await assert.rejects(remove(edit), denied)
    } finally {
      now.mock.restore()
    }
    neverWrite(calls)
  }
  for (const phase of ['before', 'infoHook', 'getHook', 'updateHook']) {
    const { review, state, remove, calls } = fixture()
    const edit = await review()
    if (phase === 'before') state.generation++
    else
      state[phase] = () => {
        state.generation++
      }
    await assert.rejects(remove(edit), stale)
    if (phase !== 'updateHook') neverWrite(calls)
  }
  for (const ignored of [true, false]) {
    const { review, state, remove, calls } = fixture()
    const edit = await review()
    if (ignored) state.ignoreWrite = true
    else
      state.updateHook = () => {
        throw new Error(canary)
      }
    await assert.rejects(remove(edit), failed)
    await assert.rejects(remove(edit), denied)
    assert.equal(calls.filter(([method]) => method === 'settings.update').length, 1)
    assert.deepEqual(state.apps, [one, two])
  }
}

if (import.meta.main) {
  await verifyHostOptions()
  console.log('Host settings option checks passed.')
}
